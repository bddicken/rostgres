//! A recording proxy for the PostgreSQL wire protocol over Unix sockets.
//!
//! Each client connection gets two threads, one per direction.  Each reads
//! whole protocol messages, relays them unchanged, and appends a rendered
//! line to that direction's log.  The two directions are logged separately
//! because their relative order depends on timing whenever a client sends
//! several messages before reading (pipelining), and a recording must not.
//!
//! When a connection ends its logs are written to
//!     <out>/<application_name>.<n>.fe    messages from the client
//!     <out>/<application_name>.<n>.be    messages from the server
//! where n counts connections with that application name, in the order
//! their startup packets arrived.  Recordings are therefore only comparable
//! for workloads that open their connections in a deterministic order.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::trace;

const SSL_REQUEST: u32 = 80877103;
const GSSENC_REQUEST: u32 = 80877104;
const CANCEL_REQUEST: u32 = 80877102;

/// Larger than any message the regression tests send; a guard against
/// treating garbage as a length.
const MAX_MESSAGE: usize = 1 << 30;

struct Shared {
    out: PathBuf,
    masks: Vec<String>,
    /// connections seen so far per application name
    names: Mutex<HashMap<String, usize>>,
    active: AtomicUsize,
}

pub fn run(listen: &str, server: &str, port: u16, out: &str, masks: Vec<String>) -> io::Result<()> {
    let listen_path = Path::new(listen).join(format!(".s.PGSQL.{port}"));
    let server_path = Path::new(server).join(format!(".s.PGSQL.{port}"));
    fs::create_dir_all(out)?;
    let _ = fs::remove_file(&listen_path);
    let listener = UnixListener::bind(&listen_path)?;
    listener.set_nonblocking(true)?;

    let shared = Arc::new(Shared {
        out: PathBuf::from(out),
        masks,
        names: Mutex::new(HashMap::new()),
        active: AtomicUsize::new(0),
    });
    let stop_file = Path::new(out).join("stop");

    loop {
        match listener.accept() {
            Ok((client, _)) => {
                client.set_nonblocking(false)?;
                let upstream = UnixStream::connect(&server_path)?;
                shared.active.fetch_add(1, Ordering::SeqCst);
                let shared = Arc::clone(&shared);
                thread::spawn(move || {
                    if let Err(e) = handle(client, upstream, &shared) {
                        eprintln!("compat proxy: connection: {e}");
                    }
                    shared.active.fetch_sub(1, Ordering::SeqCst);
                });
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                if stop_file.exists() && shared.active.load(Ordering::SeqCst) == 0 {
                    break;
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(e),
        }
    }

    let _ = fs::remove_file(&listen_path);
    let _ = fs::remove_file(&stop_file);
    Ok(())
}

/// Read exactly `buf.len()` bytes.  Ok(false) means the peer closed the
/// connection cleanly before the first byte.
fn read_full(stream: &mut UnixStream, buf: &mut [u8]) -> io::Result<bool> {
    let mut filled = 0;
    while filled < buf.len() {
        match stream.read(&mut buf[filled..]) {
            Ok(0) if filled == 0 => return Ok(false),
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

/// Read the 4-byte length word that follows, and the body it describes.
/// Returns the length word as received plus the body.
fn read_body(stream: &mut UnixStream) -> io::Result<Option<([u8; 4], Vec<u8>)>> {
    let mut len = [0u8; 4];
    if !read_full(stream, &mut len)? {
        return Ok(None);
    }
    let n = u32::from_be_bytes(len) as usize;
    if !(4..=MAX_MESSAGE).contains(&n) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("implausible message length {n}"),
        ));
    }
    let mut body = vec![0u8; n - 4];
    if !body.is_empty() && !read_full(stream, &mut body)? {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(Some((len, body)))
}

/// Pick the file name stem for a connection: its application name, made
/// safe for a file name, plus a sequence number.
fn assign_name(shared: &Shared, appname: Option<&str>) -> String {
    let base: String = appname
        .unwrap_or("unnamed")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut names = shared.names.lock().unwrap();
    let n = names.entry(base.clone()).or_insert(0);
    *n += 1;
    format!("{base}.{n}")
}

fn handle(client: UnixStream, upstream: UnixStream, shared: &Arc<Shared>) -> io::Result<()> {
    /*
     * How many single-byte, unframed replies the server still owes.  It
     * answers an SSLRequest or GSSENCRequest with one byte.  The frontend
     * thread bumps this before relaying such a request, so the backend
     * thread always sees it in time.
     */
    let unframed_replies = Arc::new(AtomicUsize::new(0));

    let mut client_read = client.try_clone()?;
    let mut upstream_write = upstream.try_clone()?;
    let owed = Arc::clone(&unframed_replies);
    let masks = shared.masks.clone();
    let fe_shared = Arc::clone(shared);
    let frontend = thread::spawn(move || -> io::Result<(Vec<String>, Option<String>)> {
        let mut log = Vec::new();
        /* file name stem, assigned when the startup packet arrives */
        let mut stem = None;
        let mut started = false;

        /* startup phase: packets have a length but no type byte */
        while !started {
            let Some((len, body)) = read_body(&mut client_read)? else {
                let _ = upstream_write.shutdown(Shutdown::Write);
                return Ok((log, stem));
            };
            let code = if body.len() >= 4 {
                u32::from_be_bytes([body[0], body[1], body[2], body[3]])
            } else {
                0
            };
            match code {
                SSL_REQUEST | GSSENC_REQUEST => {
                    owed.fetch_add(1, Ordering::SeqCst);
                    log.push(String::from(if code == SSL_REQUEST {
                        "SSLRequest"
                    } else {
                        "GSSENCRequest"
                    }));
                }
                CANCEL_REQUEST => {
                    log.push(String::from("CancelRequest <masked>"));
                    stem = Some(assign_name(&fe_shared, Some("cancel")));
                    started = true;
                }
                _ => {
                    let (line, name) = trace::render_startup(&body);
                    log.push(trace::apply_masks(line, &masks));
                    stem = Some(assign_name(&fe_shared, name.as_deref()));
                    started = true;
                }
            }
            upstream_write.write_all(&len)?;
            upstream_write.write_all(&body)?;
        }

        /* regular phase: type byte, length, body */
        loop {
            let mut kind = [0u8; 1];
            if !read_full(&mut client_read, &mut kind)? {
                break;
            }
            let Some((len, body)) = read_body(&mut client_read)? else {
                return Err(io::ErrorKind::UnexpectedEof.into());
            };
            log.push(trace::apply_masks(
                trace::render_frontend(kind[0], &body),
                &masks,
            ));
            upstream_write.write_all(&kind)?;
            upstream_write.write_all(&len)?;
            upstream_write.write_all(&body)?;
        }
        let _ = upstream_write.shutdown(Shutdown::Write);
        Ok((log, stem))
    });

    let mut upstream_read = upstream;
    let mut client_write = client;
    let masks = &shared.masks;
    let mut be_log = Vec::new();
    let backend_result: io::Result<()> = (|| {
        loop {
            let mut kind = [0u8; 1];
            if !read_full(&mut upstream_read, &mut kind)? {
                break;
            }
            if unframed_replies
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok()
            {
                let mut line = String::from("unframed ");
                trace::escape(&kind, &mut line);
                be_log.push(line);
                client_write.write_all(&kind)?;
                continue;
            }
            let Some((len, body)) = read_body(&mut upstream_read)? else {
                return Err(io::ErrorKind::UnexpectedEof.into());
            };
            be_log.push(trace::apply_masks(
                trace::render_backend(kind[0], &body),
                masks,
            ));
            client_write.write_all(&kind)?;
            client_write.write_all(&len)?;
            client_write.write_all(&body)?;
        }
        Ok(())
    })();
    let _ = client_write.shutdown(Shutdown::Write);

    /*
     * If relaying to the client failed, the client is gone; make sure the
     * frontend thread's read returns too.
     */
    if backend_result.is_err() {
        let _ = client_write.shutdown(Shutdown::Both);
        let _ = upstream_read.shutdown(Shutdown::Both);
    }

    let (fe_log, stem) = match frontend.join() {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            be_log.push(format!("proxy: frontend relay failed: {e}"));
            (Vec::new(), None)
        }
        Err(_) => (Vec::new(), None),
    };
    /* a connection that never sent a startup packet */
    let stem = stem.unwrap_or_else(|| assign_name(shared, None));

    write_log(&shared.out.join(format!("{stem}.fe")), &fe_log)?;
    write_log(&shared.out.join(format!("{stem}.be")), &be_log)?;
    backend_result
}

fn write_log(path: &Path, lines: &[String]) -> io::Result<()> {
    let mut text = String::with_capacity(lines.iter().map(|l| l.len() + 1).sum());
    for line in lines {
        text.push_str(line);
        text.push('\n');
    }
    fs::write(path, text)
}
