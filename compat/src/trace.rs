//! Rendering protocol messages as text, one message per line.
//!
//! A recording is compared line by line, so everything a client could
//! observe has to end up in the line, and nothing that legitimately differs
//! between two runs may.  The masked fields are:
//!
//! * BackendKeyData: the process ID and cancel key.
//! * NotificationResponse: the notifying backend's process ID.
//! * ErrorResponse and NoticeResponse: the source file ('F') and line ('L')
//!   fields.  The routine ('R') field is kept.
//! * Authentication messages: the payload of SASL exchanges.
//! * Any occurrence of a string given with --mask (the per-run directory).
//!
//! compat/EXEMPTIONS.md is the authoritative list; keep the two in step.

/// Escape bytes so that any payload fits on one line.
pub fn escape(bytes: &[u8], out: &mut String) {
    for &b in bytes {
        match b {
            b'\\' => out.push_str("\\\\"),
            b'"' => out.push_str("\\\""),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            0x20..=0x7e => out.push(b as char),
            _ => {
                out.push_str("\\x");
                out.push(char::from_digit((b >> 4) as u32, 16).unwrap());
                out.push(char::from_digit((b & 0xf) as u32, 16).unwrap());
            }
        }
    }
}

fn quoted(bytes: &[u8], out: &mut String) {
    out.push('"');
    escape(bytes, out);
    out.push('"');
}

/// A cursor over a message payload.  Every accessor returns None rather
/// than panicking on a short or malformed message.
struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Reader { buf, pos: 0 }
    }

    fn u8(&mut self) -> Option<u8> {
        let v = *self.buf.get(self.pos)?;
        self.pos += 1;
        Some(v)
    }

    fn u16(&mut self) -> Option<u16> {
        let b = self.buf.get(self.pos..self.pos + 2)?;
        self.pos += 2;
        Some(u16::from_be_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Option<u32> {
        let b = self.buf.get(self.pos..self.pos + 4)?;
        self.pos += 4;
        Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn i32(&mut self) -> Option<i32> {
        self.u32().map(|v| v as i32)
    }

    fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let b = self.buf.get(self.pos..self.pos.checked_add(n)?)?;
        self.pos += n;
        Some(b)
    }

    fn cstr(&mut self) -> Option<&'a [u8]> {
        let rest = self.buf.get(self.pos..)?;
        let end = rest.iter().position(|&b| b == 0)?;
        self.pos += end + 1;
        Some(&rest[..end])
    }

    fn at_end(&self) -> bool {
        self.pos == self.buf.len()
    }
}

fn raw(kind: u8, payload: &[u8]) -> String {
    let mut s = String::new();
    escape(&[kind], &mut s);
    s.push_str(" raw ");
    quoted(payload, &mut s);
    s
}

/// The startup packet: protocol version, then name/value pairs.
pub fn render_startup(payload: &[u8]) -> (String, Option<String>) {
    let mut r = Reader::new(payload);
    let Some(version) = r.u32() else {
        return (raw(b'?', payload), None);
    };
    let mut s = format!("Startup {}.{}", version >> 16, version & 0xffff);
    let mut appname = None;
    while let Some(name) = r.cstr() {
        if name.is_empty() {
            break;
        }
        let Some(value) = r.cstr() else { break };
        s.push(' ');
        escape(name, &mut s);
        s.push('=');
        quoted(value, &mut s);
        if name == b"application_name" {
            appname = Some(String::from_utf8_lossy(value).into_owned());
        }
    }
    (s, appname)
}

/// A message sent by the client.
pub fn render_frontend(kind: u8, payload: &[u8]) -> String {
    let mut r = Reader::new(payload);
    let rendered = match kind {
        b'Q' => r.cstr().map(|q| {
            let mut s = String::from("Query ");
            quoted(q, &mut s);
            s
        }),
        b'S' if payload.is_empty() => Some(String::from("Sync")),
        b'X' if payload.is_empty() => Some(String::from("Terminate")),
        b'H' if payload.is_empty() => Some(String::from("Flush")),
        b'c' if payload.is_empty() => Some(String::from("CopyDone")),
        b'd' => {
            let mut s = String::from("CopyData ");
            quoted(payload, &mut s);
            Some(s)
        }
        /* password or SASL response: may carry a nonce */
        b'p' => Some(format!("PasswordMessage <{} bytes>", payload.len())),
        _ => None,
    };
    rendered.unwrap_or_else(|| raw(kind, payload))
}

fn render_fields(prefix: &str, payload: &[u8]) -> Option<String> {
    let mut r = Reader::new(payload);
    let mut s = String::from(prefix);
    loop {
        let code = r.u8()?;
        if code == 0 {
            break;
        }
        let value = r.cstr()?;
        /* source file and line differ between a C file and its port */
        if code == b'F' || code == b'L' {
            continue;
        }
        s.push(' ');
        escape(&[code], &mut s);
        s.push('=');
        quoted(value, &mut s);
    }
    r.at_end().then_some(s)
}

fn render_row_description(payload: &[u8]) -> Option<String> {
    let mut r = Reader::new(payload);
    let n = r.u16()?;
    let mut s = format!("RowDescription {n}");
    for _ in 0..n {
        let name = r.cstr()?;
        let table = r.u32()?;
        let attnum = r.u16()?;
        let typoid = r.u32()?;
        let typlen = r.u16()? as i16;
        let typmod = r.i32()?;
        let format = r.u16()?;
        s.push_str(" [");
        quoted(name, &mut s);
        s.push_str(&format!(
            " table={table} col={attnum} type={typoid} len={typlen} mod={typmod} fmt={format}]"
        ));
    }
    r.at_end().then_some(s)
}

fn render_data_row(payload: &[u8]) -> Option<String> {
    let mut r = Reader::new(payload);
    let n = r.u16()?;
    let mut s = format!("DataRow {n}");
    for _ in 0..n {
        let len = r.i32()?;
        s.push(' ');
        if len < 0 {
            s.push_str("NULL");
        } else {
            quoted(r.bytes(len as usize)?, &mut s);
        }
    }
    r.at_end().then_some(s)
}

/// A message sent by the server.
pub fn render_backend(kind: u8, payload: &[u8]) -> String {
    let mut r = Reader::new(payload);
    let rendered = match kind {
        b'T' => render_row_description(payload),
        b'D' => render_data_row(payload),
        b'C' => r.cstr().map(|tag| {
            let mut s = String::from("CommandComplete ");
            quoted(tag, &mut s);
            s
        }),
        b'Z' => r.u8().map(|status| {
            let mut s = String::from("ReadyForQuery ");
            escape(&[status], &mut s);
            s
        }),
        b'E' => render_fields("ErrorResponse", payload),
        b'N' => render_fields("NoticeResponse", payload),
        b'S' => (|| {
            let name = r.cstr()?;
            let value = r.cstr()?;
            let mut s = String::from("ParameterStatus ");
            escape(name, &mut s);
            s.push('=');
            quoted(value, &mut s);
            Some(s)
        })(),
        b'K' => Some(String::from("BackendKeyData <masked>")),
        b'A' => (|| {
            let _pid = r.u32()?;
            let channel = r.cstr()?;
            let extra = r.cstr()?;
            let mut s = String::from("NotificationResponse pid=<masked> ");
            quoted(channel, &mut s);
            s.push(' ');
            quoted(extra, &mut s);
            Some(s)
        })(),
        b'R' => r.u32().map(|code| match code {
            /* SASLContinue and SASLFinal carry nonces and proofs */
            11 | 12 => format!("Authentication {code} <{} bytes>", payload.len() - 4),
            _ => {
                let mut s = format!("Authentication {code} ");
                quoted(&payload[4..], &mut s);
                s
            }
        }),
        b't' => (|| {
            let n = r.u16()?;
            let mut s = format!("ParameterDescription {n}");
            for _ in 0..n {
                s.push_str(&format!(" {}", r.u32()?));
            }
            r.at_end().then_some(s)
        })(),
        b'I' if payload.is_empty() => Some(String::from("EmptyQueryResponse")),
        b'1' if payload.is_empty() => Some(String::from("ParseComplete")),
        b'2' if payload.is_empty() => Some(String::from("BindComplete")),
        b'3' if payload.is_empty() => Some(String::from("CloseComplete")),
        b'n' if payload.is_empty() => Some(String::from("NoData")),
        b's' if payload.is_empty() => Some(String::from("PortalSuspended")),
        b'c' if payload.is_empty() => Some(String::from("CopyDone")),
        b'd' => {
            let mut s = String::from("CopyData ");
            quoted(payload, &mut s);
            Some(s)
        }
        _ => None,
    };
    rendered.unwrap_or_else(|| raw(kind, payload))
}

/// Replace every occurrence of each mask string.  Masks are per-run
/// directory names, which show up in file paths inside messages.
pub fn apply_masks(line: String, masks: &[String]) -> String {
    let mut line = line;
    for mask in masks {
        if !mask.is_empty() && line.contains(mask.as_str()) {
            line = line.replace(mask.as_str(), "@RUN@");
        }
    }
    line
}
