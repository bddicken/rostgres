//! A small PostgreSQL client that speaks the wire protocol directly and
//! keeps every message the server sends.
//!
//! It does what the tests need and no more: a Unix socket, protocol 3.0,
//! `trust`, cleartext password and SCRAM-SHA-256 authentication, the simple
//! and the extended query protocol (named statements and portals, fetching
//! in pieces, pipelines), and COPY in both directions.

use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, SystemTime};

use super::scram::{self, Scram};
use super::script::{Portal, Protocol};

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

/// A parameter value as Bind sends it: its format (0 text, 1 binary) and
/// its bytes, or None for a null.
pub type Value = (u16, Option<Vec<u8>>);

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
    /// ReadyForQuery messages still to come for what was sent: one per Sync.
    syncs: usize,
    /// While the unnamed portal is fetched in pieces, the size of a piece:
    /// each PortalSuspended is answered with the next Execute, and the end
    /// of the portal with the Sync.
    fetching: u32,
    /// The parameter types of the statements prepared on this connection,
    /// by name, for sending their parameters in binary.
    pub types: BTreeMap<String, Vec<u32>>,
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

/// Parse: a statement, named or not, with parameter types (0: inferred).
fn parse(out: &mut Vec<u8>, name: &str, sql: &str, types: &[u32]) {
    let mut body = Vec::new();
    cstr(&mut body, name);
    cstr(&mut body, sql);
    body.extend_from_slice(&(types.len() as u16).to_be_bytes());
    for oid in types {
        body.extend_from_slice(&oid.to_be_bytes());
    }
    put(out, b'P', &body);
}

/// Describe or Close (`kind`) a statement (`what` = S) or a portal (P).
fn name_message(out: &mut Vec<u8>, kind: u8, what: u8, name: &str) {
    let mut body = vec![what];
    cstr(&mut body, name);
    put(out, kind, &body);
}

/// Bind a statement to a portal, with results all in text or all in binary.
fn bind(out: &mut Vec<u8>, portal: &str, statement: &str, values: &[Value], binary: bool) {
    let mut body = Vec::new();
    cstr(&mut body, portal);
    cstr(&mut body, statement);
    /* no format codes means all text */
    if values.iter().all(|(format, _)| *format == 0) {
        body.extend_from_slice(&0u16.to_be_bytes());
    } else {
        body.extend_from_slice(&(values.len() as u16).to_be_bytes());
        for (format, _) in values {
            body.extend_from_slice(&format.to_be_bytes());
        }
    }
    body.extend_from_slice(&(values.len() as u16).to_be_bytes());
    for (_, value) in values {
        match value {
            None => body.extend_from_slice(&(-1i32).to_be_bytes()),
            Some(bytes) => {
                body.extend_from_slice(&(bytes.len() as i32).to_be_bytes());
                body.extend_from_slice(bytes);
            }
        }
    }
    body.extend_from_slice(&1u16.to_be_bytes());
    body.extend_from_slice(&u16::from(binary).to_be_bytes());
    put(out, b'B', &body);
}

/// Execute a portal, at most `rows` rows of it (0: all).
fn execute(out: &mut Vec<u8>, portal: &str, rows: u32) {
    let mut body = Vec::new();
    cstr(&mut body, portal);
    body.extend_from_slice(&rows.to_be_bytes());
    put(out, b'E', &body);
}

/// Parameter values in text format.
fn text_values(params: &[Option<String>]) -> Vec<Value> {
    params
        .iter()
        .map(|p| (0, p.as_ref().map(|v| v.clone().into_bytes())))
        .collect()
}

/// Parameter values in binary format where `encode` can supply the bytes
/// for the type the server expects (given by OID), and in text format where
/// it cannot.
pub fn values(
    params: &[Option<String>],
    types: &[u32],
    encode: &mut dyn FnMut(u32, &str) -> Option<Vec<u8>>,
) -> Vec<Value> {
    params
        .iter()
        .enumerate()
        .map(|(i, param)| match param {
            None => (0, None),
            Some(text) => match types.get(i).and_then(|&oid| encode(oid, text)) {
                Some(bytes) => (1, Some(bytes)),
                None => (0, Some(text.clone().into_bytes())),
            },
        })
        .collect()
}

/// The OIDs in a ParameterDescription.
pub fn parameter_types(payload: &[u8]) -> Vec<u32> {
    payload
        .get(2..)
        .unwrap_or(&[])
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| u32::from_be_bytes(*b))
        .collect()
}

/// A client nonce for SCRAM.  Anything unforeseeable does, and the
/// transcript masks it; its length is fixed, because the length of the
/// server's answer, which is recorded, depends on it.
fn nonce() -> String {
    let seed = format!("{:?} {}", SystemTime::now(), std::process::id());
    scram::base64(&scram::sha256(seed.as_bytes())[..18])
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
    /// Connect, log in, and read the server's greeting.  The messages are
    /// returned whether or not the server accepted the connection; the
    /// connection is returned only if it did, and otherwise what to record
    /// instead: "connection refused" if the server ended it, or why the
    /// client gave up.
    pub fn connect(
        dir: &Path,
        port: u16,
        user: &str,
        dbname: &str,
        password: Option<&str>,
        application_name: &str,
        timeout: Duration,
    ) -> io::Result<(Vec<Msg>, Result<Conn, String>)> {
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
            syncs: 0,
            fetching: 0,
            types: BTreeMap::new(),
        };
        let mut msgs = Vec::new();
        let mut scram = None;
        loop {
            match conn.read() {
                Ok(msg) => {
                    let kind = msg.kind;
                    if kind == b'R' {
                        let answered = conn.authenticate(&msg.payload, password, &mut scram);
                        msgs.push(msg);
                        if let Err(reason) = answered {
                            /* hang up, as libpq does */
                            return Ok((msgs, Err(reason)));
                        }
                        continue;
                    }
                    if kind == b'K' && msg.payload.len() >= 4 {
                        let (pid, key) = msg.payload.split_at(4);
                        conn.pid = u32::from_be_bytes([pid[0], pid[1], pid[2], pid[3]]);
                        conn.key = key.to_vec();
                    }
                    msgs.push(msg);
                    if kind == b'Z' {
                        return Ok((msgs, Ok(conn)));
                    }
                }
                Err(End::Closed) => return Ok((msgs, Err("connection refused".into()))),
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

    /// Answer an authentication request.  Err says why the client gives up
    /// instead.
    fn authenticate(
        &mut self,
        payload: &[u8],
        password: Option<&str>,
        scram: &mut Option<Scram>,
    ) -> Result<(), String> {
        let Some((code, data)) = payload.split_first_chunk::<4>() else {
            return Err("a malformed authentication request".into());
        };
        let no_password = || "the server asks for a password, and the session has none".to_owned();
        let mut out = Vec::new();
        match u32::from_be_bytes(*code) {
            0 => return Ok(()),
            /* cleartext */
            3 => {
                let mut body = Vec::new();
                cstr(&mut body, password.ok_or_else(no_password)?);
                put(&mut out, b'p', &body);
            }
            5 => {
                return Err(
                    "the server asks for an MD5 password, which the runner does not support".into(),
                );
            }
            /* SASL: the mechanisms the server offers */
            10 => {
                let offered = data
                    .split(|&b| b == 0)
                    .take_while(|m| !m.is_empty())
                    .any(|m| m == b"SCRAM-SHA-256");
                if !offered {
                    return Err("the server offers no SASL mechanism the runner supports".into());
                }
                let state = Scram::new("", password.ok_or_else(no_password)?, &nonce());
                let first = state.first();
                let mut body = Vec::new();
                cstr(&mut body, "SCRAM-SHA-256");
                body.extend_from_slice(&(first.len() as i32).to_be_bytes());
                body.extend_from_slice(first.as_bytes());
                put(&mut out, b'p', &body);
                *scram = Some(state);
            }
            11 => {
                let state = scram.as_mut().ok_or("SASLContinue before SASL")?;
                let last = state.last(&String::from_utf8_lossy(data))?;
                put(&mut out, b'p', last.as_bytes());
            }
            12 => {
                let state = scram.as_ref().ok_or("SASLFinal before SASL")?;
                return state.verify(&String::from_utf8_lossy(data));
            }
            code => {
                return Err(format!(
                    "the server asks for authentication of type {code}, which the runner does not support"
                ));
            }
        }
        self.send(&out);
        Ok(())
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

    /// After a Bind to `portal`: Describe the portal and execute it as
    /// asked.  Fetching in pieces ends with a Flush, not a Sync: a Sync
    /// would close the portal unless a transaction block is open.
    fn run_portal(&mut self, out: &mut Vec<u8>, portal: &Portal) {
        name_message(out, b'D', b'P', portal.name());
        match portal {
            Portal::All => execute(out, "", 0),
            Portal::Rows(rows) => {
                execute(out, "", *rows);
                put(out, b'H', &[]);
                self.fetching = *rows;
            }
            Portal::Named(_) => {}
        }
    }

    /// Append the messages that send one statement, without the Sync.
    /// `values` are the parameters already encoded, if they are.
    fn messages(
        &mut self,
        out: &mut Vec<u8>,
        sql: &str,
        protocol: &Protocol,
        values: Option<Vec<Value>>,
    ) {
        match protocol {
            Protocol::Simple => {
                let mut body = Vec::new();
                cstr(&mut body, sql);
                put(out, b'Q', &body);
            }
            /* the unnamed statement, parameter types left to the server */
            Protocol::Extended {
                params,
                binary,
                portal,
            } => {
                parse(out, "", sql, &[]);
                name_message(out, b'D', b'S', "");
                let values = values.unwrap_or_else(|| text_values(params));
                bind(out, portal.name(), "", &values, *binary);
                self.run_portal(out, portal);
            }
            Protocol::Prepare { name, types } => {
                parse(out, name, sql, types);
                name_message(out, b'D', b'S', name);
            }
            Protocol::Execute {
                name,
                params,
                binary,
                portal,
            } => {
                let values = values.unwrap_or_else(|| text_values(params));
                bind(out, portal.name(), name, &values, *binary);
                self.run_portal(out, portal);
            }
            Protocol::Close { portal, name } => {
                name_message(out, b'C', if *portal { b'P' } else { b'S' }, name);
            }
            Protocol::Fetch { portal, rows } => execute(out, portal, *rows),
        }
    }

    /// Send one statement, without reading the answer.
    pub fn start(&mut self, sql: &str, protocol: &Protocol) {
        self.start_with(sql, protocol, None);
    }

    /// Send one statement whose parameters are already encoded.
    pub fn start_with(&mut self, sql: &str, protocol: &Protocol, values: Option<Vec<Value>>) {
        let mut out = Vec::new();
        self.syncs = 1;
        self.fetching = 0;
        self.extended = *protocol != Protocol::Simple;
        self.messages(&mut out, sql, protocol, values);
        if self.extended && self.fetching == 0 {
            put(&mut out, b'S', &[]);
        }
        self.send(&out);
    }

    /// Send groups of statements back to back, each group followed by a
    /// Sync, without reading any answer in between.
    pub fn start_pipeline(&mut self, segments: &[Vec<(String, Protocol)>]) {
        let mut out = Vec::new();
        self.syncs = segments.len();
        self.fetching = 0;
        self.extended = true;
        for segment in segments {
            for (sql, protocol) in segment {
                self.messages(&mut out, sql, protocol, None);
            }
            put(&mut out, b'S', &[]);
        }
        self.send(&out);
    }

    /// Act on a message of the answer.  Returns how the exchange ended, if
    /// this message ends it.
    fn react(&mut self, kind: u8, copy: Option<&[u8]>) -> Option<End> {
        match kind {
            b'Z' => {
                self.syncs = self.syncs.saturating_sub(1);
                (self.syncs == 0).then_some(End::Ready)
            }
            /* fetching in pieces: the next piece, or the end */
            b's' if self.fetching > 0 => {
                let mut out = Vec::new();
                execute(&mut out, "", self.fetching);
                put(&mut out, b'H', &[]);
                self.send(&out);
                None
            }
            b'C' | b'I' | b'E' if self.fetching > 0 => {
                self.fetching = 0;
                let mut out = Vec::new();
                put(&mut out, b'S', &[]);
                self.send(&out);
                None
            }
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

    /// Read the rest of the answer, up to the last ReadyForQuery, adding to
    /// `msgs`.  `copy` is the data to supply if the statement turns out to
    /// be a COPY FROM STDIN.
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
        portal: &Portal,
        copy: Option<&[u8]>,
        encode: &mut dyn FnMut(u32, &str) -> Option<Vec<u8>>,
    ) -> (Vec<Msg>, End) {
        self.extended = true;
        self.syncs = 1;
        self.fetching = 0;
        let mut out = Vec::new();
        parse(&mut out, "", sql, &[]);
        name_message(&mut out, b'D', b'S', "");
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
                types = parameter_types(&msg.payload);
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
            let values = values(params, &types, encode);
            bind(&mut out, portal.name(), "", &values, true);
            self.run_portal(&mut out, portal);
        }
        if self.fetching == 0 {
            put(&mut out, b'S', &[]);
        }
        self.send(&out);
        let end = self.finish(&mut msgs, copy);
        (msgs, end)
    }

    /// Keep the parameter types of a statement this connection prepared, or
    /// forget them when it is closed.
    pub fn remember(&mut self, protocol: &Protocol, answer: &[Msg]) {
        match protocol {
            Protocol::Prepare { name, .. } if !answer.iter().any(|m| m.kind == b'E') => {
                if let Some(description) = answer.iter().find(|m| m.kind == b't') {
                    let types = parameter_types(&description.payload);
                    self.types.insert(name.clone(), types);
                }
            }
            Protocol::Close {
                portal: false,
                name,
            } => {
                self.types.remove(name);
            }
            _ => {}
        }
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
