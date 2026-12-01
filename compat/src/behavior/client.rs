//! A small PostgreSQL client that speaks the wire protocol directly and
//! keeps every message the server sends.
//!
//! It does what the tests need and no more: a Unix socket, protocol 3.0,
//! `trust` authentication, the simple and the extended query protocol, and
//! COPY in both directions.

use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use super::script::Protocol;

pub struct Msg {
    pub kind: u8,
    pub payload: Vec<u8>,
}

/// How the exchange for one statement ended.
#[derive(Debug, PartialEq)]
pub enum End {
    /// ReadyForQuery: the server waits for the next statement.
    Ready,
    /// The server closed the connection.
    Closed,
    /// Nothing arrived within the time allowed.
    Timeout,
    /// Something this client does not handle.
    Unsupported(String),
}

pub struct Conn {
    reader: BufReader<UnixStream>,
    /// The backend's process ID and cancel key, from BackendKeyData.
    pub pid: u32,
    key: Vec<u8>,
    /// Whether the statement being answered went by the extended protocol.
    extended: bool,
    /// Whether the session's client_encoding is still UTF8, as it is at
    /// the start; the server reports every change.
    pub utf8: bool,
}

fn put(buf: &mut Vec<u8>, kind: u8, body: &[u8]) {
    buf.push(kind);
    buf.extend_from_slice(&((body.len() + 4) as u32).to_be_bytes());
    buf.extend_from_slice(body);
}

fn cstr(buf: &mut Vec<u8>, s: &str) {
    buf.extend_from_slice(s.as_bytes());
    buf.push(0);
}

fn classify(e: &io::Error) -> End {
    match e.kind() {
        ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset | ErrorKind::BrokenPipe => {
            End::Closed
        }
        ErrorKind::WouldBlock | ErrorKind::TimedOut => End::Timeout,
        _ => End::Unsupported(e.to_string()),
    }
}

/// The value of one field of an ErrorResponse or NoticeResponse.
pub fn field(payload: &[u8], code: u8) -> Option<String> {
    let mut rest = payload;
    while let Some((&c, tail)) = rest.split_first() {
        if c == 0 {
            break;
        }
        let end = tail.iter().position(|&b| b == 0)?;
        if c == code {
            return Some(String::from_utf8_lossy(&tail[..end]).into_owned());
        }
        rest = &tail[end + 1..];
    }
    None
}

impl Conn {
    /// Connect and read the server's greeting.  The messages are returned
    /// whether or not the server accepted the connection; the connection is
    /// returned only if it did.
    pub fn connect(
        dir: &Path,
        port: u16,
        user: &str,
        dbname: &str,
        application_name: &str,
        timeout: Duration,
    ) -> io::Result<(Vec<Msg>, Option<Conn>)> {
        let mut stream = UnixStream::connect(dir.join(format!(".s.PGSQL.{port}")))?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;

        let mut body = Vec::new();
        body.extend_from_slice(&196608u32.to_be_bytes());
        for (name, value) in [
            ("user", user),
            ("database", dbname),
            ("application_name", application_name),
            ("client_encoding", "UTF8"),
        ] {
            cstr(&mut body, name);
            cstr(&mut body, value);
        }
        body.push(0);
        let mut packet = ((body.len() + 4) as u32).to_be_bytes().to_vec();
        packet.extend_from_slice(&body);
        stream.write_all(&packet)?;

        let mut conn = Conn {
            reader: BufReader::new(stream),
            pid: 0,
            key: Vec::new(),
            extended: false,
            utf8: true,
        };
        let mut msgs = Vec::new();
        loop {
            match conn.read() {
                Ok(msg) => {
                    let kind = msg.kind;
                    if kind == b'R' && msg.payload != [0, 0, 0, 0] {
                        return Err(io::Error::other(
                            "the server asks for a password; the tests need trust authentication",
                        ));
                    }
                    if kind == b'K' && msg.payload.len() >= 4 {
                        let (pid, key) = msg.payload.split_at(4);
                        conn.pid = u32::from_be_bytes([pid[0], pid[1], pid[2], pid[3]]);
                        conn.key = key.to_vec();
                    }
                    msgs.push(msg);
                    if kind == b'Z' {
                        return Ok((msgs, Some(conn)));
                    }
                }
                Err(End::Closed) => return Ok((msgs, None)),
                Err(End::Timeout) => {
                    return Err(io::Error::new(
                        ErrorKind::TimedOut,
                        "no answer to the startup packet",
                    ));
                }
                Err(End::Unsupported(e)) => return Err(io::Error::other(e)),
                Err(End::Ready) => unreachable!(),
            }
        }
    }

    fn read(&mut self) -> Result<Msg, End> {
        let mut head = [0u8; 5];
        self.reader
            .read_exact(&mut head)
            .map_err(|e| classify(&e))?;
        let len = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
        if len < 4 {
            return Err(End::Unsupported(format!("message with length {len}")));
        }
        let mut payload = vec![0u8; len - 4];
        self.reader
            .read_exact(&mut payload)
            .map_err(|e| classify(&e))?;
        if head[0] == b'S' {
            if let Some(value) = payload.strip_prefix(b"client_encoding\0") {
                self.utf8 = value == b"UTF8\0";
            }
        }
        Ok(Msg {
            kind: head[0],
            payload,
        })
    }

    /// Send, ignoring failure: if the server has gone away, the read that
    /// follows finds whatever it said last and then the end of the stream.
    fn send(&mut self, buf: &[u8]) {
        let _ = self.reader.get_mut().write_all(buf);
    }

    /// Send one statement, without reading the answer.
    pub fn start(&mut self, sql: &str, protocol: &Protocol) {
        let mut out = Vec::new();
        self.extended = match protocol {
            Protocol::Simple => {
                let mut body = Vec::new();
                cstr(&mut body, sql);
                put(&mut out, b'Q', &body);
                false
            }
            Protocol::Extended { params, binary } => {
                /* Parse: unnamed statement, parameter types left to the server */
                let mut body = vec![0];
                cstr(&mut body, sql);
                body.extend_from_slice(&0u16.to_be_bytes());
                put(&mut out, b'P', &body);
                /* Describe the statement: parameter types and row shape */
                put(&mut out, b'D', b"S\0");
                /* Bind: unnamed portal, text parameters, one result format */
                let mut body = vec![0, 0];
                body.extend_from_slice(&0u16.to_be_bytes());
                body.extend_from_slice(&(params.len() as u16).to_be_bytes());
                for param in params {
                    match param {
                        None => body.extend_from_slice(&(-1i32).to_be_bytes()),
                        Some(value) => {
                            body.extend_from_slice(&(value.len() as i32).to_be_bytes());
                            body.extend_from_slice(value.as_bytes());
                        }
                    }
                }
                body.extend_from_slice(&1u16.to_be_bytes());
                body.extend_from_slice(&u16::from(*binary).to_be_bytes());
                put(&mut out, b'B', &body);
                put(&mut out, b'D', b"P\0");
                /* Execute: unnamed portal, no row limit */
                put(&mut out, b'E', &[0, 0, 0, 0, 0]);
                put(&mut out, b'S', &[]);
                true
            }
        };
        self.send(&out);
    }

    /// Act on a message of the answer.  Returns how the exchange ended, if
    /// this message ends it.
    fn react(&mut self, kind: u8, copy: Option<&[u8]>) -> Option<End> {
        match kind {
            b'Z' => Some(End::Ready),
            /* CopyInResponse: the server waits for the data */
            b'G' => {
                let mut out = Vec::new();
                match copy {
                    Some(data) => {
                        for chunk in data.chunks(32 * 1024) {
                            put(&mut out, b'd', chunk);
                        }
                        put(&mut out, b'c', &[]);
                    }
                    None => {
                        let mut body = Vec::new();
                        cstr(&mut body, "the test gives no data for this COPY");
                        put(&mut out, b'f', &body);
                    }
                }
                /* the Sync sent before was ignored during the copy */
                if self.extended {
                    put(&mut out, b'S', &[]);
                }
                self.send(&out);
                None
            }
            b'W' => Some(End::Unsupported("CopyBothResponse".into())),
            _ => None,
        }
    }

    /// Read the rest of the answer, up to ReadyForQuery, adding to `msgs`.
    /// `copy` is the data to supply if the statement turns out to be a COPY
    /// FROM STDIN.
    pub fn finish(&mut self, msgs: &mut Vec<Msg>, copy: Option<&[u8]>) -> End {
        loop {
            let msg = match self.read() {
                Ok(msg) => msg,
                Err(end) => return end,
            };
            let kind = msg.kind;
            msgs.push(msg);
            if let Some(end) = self.react(kind, copy) {
                return end;
            }
        }
    }

    /// Is there something to read?  Waits up to `wait` for it.
    fn readable(&mut self, wait: Duration) -> bool {
        if !self.reader.buffer().is_empty() {
            return true;
        }
        let before = self.reader.get_ref().read_timeout().ok().flatten();
        let _ = self.reader.get_ref().set_read_timeout(Some(wait));
        let filled = self.reader.fill_buf().map(|_| ());
        let _ = self.reader.get_ref().set_read_timeout(before);
        match filled {
            /* data, or the end of the stream, which the next read reports */
            Ok(()) => true,
            Err(e) => !matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut),
        }
    }

    /// Read as much of the answer as has arrived, adding to `msgs`, waiting
    /// at most `wait` for more.  Returns how the exchange ended if it has.
    pub fn poll(&mut self, msgs: &mut Vec<Msg>, wait: Duration) -> Option<End> {
        while self.readable(wait) {
            let msg = match self.read() {
                Ok(msg) => msg,
                Err(end) => return Some(end),
            };
            let kind = msg.kind;
            msgs.push(msg);
            if let Some(end) = self.react(kind, None) {
                return Some(end);
            }
        }
        None
    }

    /// Run one statement and collect everything the server sends up to
    /// ReadyForQuery.
    pub fn run(&mut self, sql: &str, protocol: &Protocol, copy: Option<&[u8]>) -> (Vec<Msg>, End) {
        self.start(sql, protocol);
        let mut msgs = Vec::new();
        let end = self.finish(&mut msgs, copy);
        (msgs, end)
    }

    /// Run one statement by the extended protocol, sending each parameter in
    /// binary format where `encode` can supply the bytes for the type the
    /// server expects (given by OID), and in text format where it cannot.
    /// The messages exchanged are the same as in `run`, in two flights: the
    /// statement has to be described before its parameters can be encoded.
    pub fn run_binary(
        &mut self,
        sql: &str,
        params: &[Option<String>],
        copy: Option<&[u8]>,
        encode: &mut dyn FnMut(u32, &str) -> Option<Vec<u8>>,
    ) -> (Vec<Msg>, End) {
        self.extended = true;
        let mut out = Vec::new();
        let mut body = vec![0];
        cstr(&mut body, sql);
        body.extend_from_slice(&0u16.to_be_bytes());
        put(&mut out, b'P', &body);
        put(&mut out, b'D', b"S\0");
        put(&mut out, b'H', &[]);
        self.send(&out);

        /* ParseComplete, ParameterDescription, then RowDescription or
         * NoData; or an error, after which the server waits for Sync */
        let mut msgs = Vec::new();
        let mut types: Vec<u32> = Vec::new();
        let mut failed = false;
        loop {
            let msg = match self.read() {
                Ok(msg) => msg,
                Err(end) => return (msgs, end),
            };
            let kind = msg.kind;
            if kind == b't' {
                types = msg
                    .payload
                    .get(2..)
                    .unwrap_or(&[])
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|b| u32::from_be_bytes(*b))
                    .collect();
            }
            msgs.push(msg);
            match kind {
                b'E' => {
                    failed = true;
                    break;
                }
                b'T' | b'n' => break,
                _ => {}
            }
        }

        let mut out = Vec::new();
        if !failed {
            let values: Vec<(u16, Option<Vec<u8>>)> = params
                .iter()
                .enumerate()
                .map(|(i, param)| match param {
                    None => (0, None),
                    Some(text) => match types.get(i).and_then(|&oid| encode(oid, text)) {
                        Some(bytes) => (1, Some(bytes)),
                        None => (0, Some(text.clone().into_bytes())),
                    },
                })
                .collect();
            let mut body = vec![0, 0];
            body.extend_from_slice(&(values.len() as u16).to_be_bytes());
            for (format, _) in &values {
                body.extend_from_slice(&format.to_be_bytes());
            }
            body.extend_from_slice(&(values.len() as u16).to_be_bytes());
            for (_, value) in &values {
                match value {
                    None => body.extend_from_slice(&(-1i32).to_be_bytes()),
                    Some(bytes) => {
                        body.extend_from_slice(&(bytes.len() as i32).to_be_bytes());
                        body.extend_from_slice(bytes);
                    }
                }
            }
            body.extend_from_slice(&1u16.to_be_bytes());
            body.extend_from_slice(&1u16.to_be_bytes());
            put(&mut out, b'B', &body);
            put(&mut out, b'D', b"P\0");
            put(&mut out, b'E', &[0, 0, 0, 0, 0]);
        }
        put(&mut out, b'S', &[]);
        self.send(&out);
        let end = self.finish(&mut msgs, copy);
        (msgs, end)
    }

    /// Ask the server, over a connection made for the purpose, to cancel
    /// what this connection's backend is doing.  Returns when the server has
    /// dealt with the request.
    pub fn cancel(&self, dir: &Path, port: u16, timeout: Duration) -> io::Result<()> {
        let mut stream = UnixStream::connect(dir.join(format!(".s.PGSQL.{port}")))?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        let mut packet = ((12 + self.key.len()) as u32).to_be_bytes().to_vec();
        packet.extend_from_slice(&80877102u32.to_be_bytes());
        packet.extend_from_slice(&self.pid.to_be_bytes());
        packet.extend_from_slice(&self.key);
        stream.write_all(&packet)?;
        let mut rest = Vec::new();
        stream.read_to_end(&mut rest)?;
        Ok(())
    }

    /// Whether the server is still there: a statement that does nothing
    /// gets its answer.
    pub fn alive(&mut self) -> bool {
        self.run("", &Protocol::Simple, None).1 == End::Ready
    }

    /// Say goodbye and wait until the server closes the connection.  A
    /// backend leaves its socket open until the process exits, so after this
    /// returns true its transaction is rolled back, its locks are released
    /// and its temporary tables are gone.
    pub fn close(mut self) -> bool {
        let mut out = Vec::new();
        put(&mut out, b'X', &[]);
        self.send(&out);
        loop {
            match self.read() {
                Ok(_) => {}
                Err(End::Closed) => return true,
                Err(_) => return false,
            }
        }
    }
}
