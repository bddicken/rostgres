//! Reading a behavior test: a `.sql` file split into steps.
//!
//! A test is ordinary SQL.  Each statement becomes one step and is sent to
//! the server on its own, so that every statement's answer can be compared
//! and reported separately.  Lines that start with `--@` are directives to
//! the runner; to SQL they are comments.  compat/behavior/README.md
//! describes the directives.
//!
//! Statements are split the way psql splits them: at a semicolon that is
//! outside quotes, dollar quotes, comments and parentheses, and outside the
//! `BEGIN ATOMIC ... END` body of a function.  The semicolon is not sent.
//! psql's backslash commands are not understood, with one exception: the
//! data of a `COPY ... FROM STDIN` follows the statement and ends with a
//! line holding only `\.`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// How a statement is sent.
#[derive(Clone, Debug, PartialEq)]
pub enum Protocol {
    /// One Query message.
    Simple,
    /// Parse, Describe, Bind, Describe, Execute, Sync, with these parameter
    /// values (in text format) and results in text or binary format.
    Extended {
        params: Vec<Option<String>>,
        binary: bool,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Statement {
    pub sql: String,
    /// The data that follows a `COPY ... FROM STDIN`.
    pub copy_data: Option<Vec<u8>>,
    pub protocol: Protocol,
    /// Compare the rows as a set: the test says their order is not defined.
    pub unordered: bool,
    /// What the test says the reference server does with the statement:
    /// `None`, it succeeds; `Some(None)`, it raises an error;
    /// `Some(Some(code))`, it raises the error with this SQLSTATE.
    pub error: Option<Option<String>>,
    /// Send it and go on when it either has finished or waits for a lock;
    /// a later `Action::Await` collects the answer.
    pub asynchronous: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Statement(Statement),
    /// Collect the answer to the statement that this step number sent with
    /// `--@ async`.
    Await(usize),
    /// Send a cancel request for what the session is doing.
    Cancel,
    /// Close the session and wait until its backend is gone.
    Disconnect,
    /// Close every session, stop the server in this mode, start it again:
    /// with `swap`, on the other server's binaries.
    Restart {
        mode: String,
        swap: bool,
    },
    /// Run the state probe now, in a connection of its own.
    Snapshot,
    /// End of test: close every session, then run the state probe.
    Final,
    /// End of test: compare what pg_dump writes.
    Dump,
    /// End of test: load that dump into a new database, and compare what
    /// loading it says, the state probe there, and pg_dump of it.
    Restore,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub file: String,
    pub line: usize,
    pub session: String,
    pub user: String,
    pub dbname: String,
    pub action: Action,
}

#[derive(Debug, Default)]
pub struct Script {
    pub steps: Vec<Step>,
    /// Lines for postgresql.conf, from `--@ config`.
    pub config: Vec<String>,
    /// `--@ errors unchecked`: the test does not say which of its statements
    /// fail.  For generated tests, which try inputs to see what happens.
    pub errors_unchecked: bool,
}

pub const DEFAULT_SESSION: &str = "main";
/// The connection the runner makes for the state probe.
pub const PROBE_SESSION: &str = "probe";
pub const DEFAULT_USER: &str = "postgres";
pub const DEFAULT_DBNAME: &str = "postgres";

fn is_ident_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_' || c >= 0x80
}

fn is_ident_cont(c: u8) -> bool {
    is_ident_start(c) || c.is_ascii_digit() || c == b'$'
}

struct RawStatement {
    text: String,
    line: usize,
    /// Whether a semicolon ended it (as opposed to the end of the file).
    terminated: bool,
    copy_in: bool,
}

struct Lexer<'a> {
    src: &'a [u8],
    pos: usize,
    line: usize,
}

impl<'a> Lexer<'a> {
    fn new(src: &'a str) -> Self {
        Lexer {
            src: src.as_bytes(),
            pos: 0,
            line: 1,
        }
    }

    fn peek(&self, offset: usize) -> Option<u8> {
        self.src.get(self.pos + offset).copied()
    }

    fn bump(&mut self) {
        if self.src[self.pos] == b'\n' {
            self.line += 1;
        }
        self.pos += 1;
    }

    /// The rest of the current line, without its newline, which is consumed.
    fn rest_of_line(&mut self) -> &'a str {
        let start = self.pos;
        while let Some(c) = self.peek(0) {
            if c == b'\n' {
                break;
            }
            self.pos += 1;
        }
        let end = self.pos;
        if self.peek(0).is_some() {
            self.bump();
        }
        /* cut at ASCII bytes only, so this is still valid UTF-8 */
        std::str::from_utf8(&self.src[start..end])
            .unwrap_or("")
            .trim_end_matches('\r')
    }

    /// At `/*`: skip the comment.  Comments nest, as in the server.
    fn block_comment(&mut self) -> Result<(), String> {
        let line = self.line;
        let mut depth = 0usize;
        loop {
            match (self.peek(0), self.peek(1)) {
                (Some(b'/'), Some(b'*')) => {
                    depth += 1;
                    self.bump();
                    self.bump();
                }
                (Some(b'*'), Some(b'/')) => {
                    depth -= 1;
                    self.bump();
                    self.bump();
                    if depth == 0 {
                        return Ok(());
                    }
                }
                (Some(_), _) => self.bump(),
                (None, _) => return Err(format!("line {line}: unterminated /* comment")),
            }
        }
    }

    /// At an opening quote: skip to the closing one.  A doubled quote is an
    /// escaped quote; in an `E''` string a backslash escapes the next byte.
    fn quoted(&mut self, quote: u8, backslash: bool) -> Result<(), String> {
        let line = self.line;
        self.bump();
        loop {
            match self.peek(0) {
                None => return Err(format!("line {line}: unterminated quoted string")),
                Some(b'\\') if backslash => {
                    self.bump();
                    if self.peek(0).is_some() {
                        self.bump();
                    }
                }
                Some(c) if c == quote => {
                    self.bump();
                    if self.peek(0) == Some(quote) {
                        self.bump();
                    } else {
                        return Ok(());
                    }
                }
                Some(_) => self.bump(),
            }
        }
    }

    /// At `$`: if it opens a dollar quote (`$$` or `$tag$`), skip to the end
    /// of the quoted text and return true.  Otherwise consume nothing.
    fn dollar_quote(&mut self) -> Result<bool, String> {
        let line = self.line;
        let mut end = self.pos + 1;
        if let Some(&c) = self.src.get(end) {
            if is_ident_start(c) {
                while matches!(self.src.get(end), Some(&c) if is_ident_cont(c) && c != b'$') {
                    end += 1;
                }
            }
        }
        if self.src.get(end) != Some(&b'$') {
            return Ok(false);
        }
        let tag = &self.src[self.pos..=end];
        while self.pos <= end {
            self.bump();
        }
        loop {
            if self.pos >= self.src.len() {
                return Err(format!("line {line}: unterminated dollar-quoted string"));
            }
            if self.src[self.pos..].starts_with(tag) {
                for _ in 0..tag.len() {
                    self.bump();
                }
                return Ok(true);
            }
            self.bump();
        }
    }

    /// At the first byte of a statement: read up to its semicolon.
    fn statement(&mut self) -> Result<RawStatement, String> {
        let start = self.pos;
        let line = self.line;
        let mut paren = 0usize;
        /* psql's heuristic for CREATE FUNCTION ... BEGIN ATOMIC ... END */
        let mut begin_depth = 0usize;
        let mut ident_count = 0usize;
        let mut head = [0u8; 4];
        let mut words: Vec<Vec<u8>> = Vec::new();
        let end;
        let terminated;
        loop {
            let Some(c) = self.peek(0) else {
                end = self.pos;
                terminated = false;
                break;
            };
            match c {
                b'\'' | b'"' => self.quoted(c, false)?,
                b'$' => {
                    if !self.dollar_quote()? {
                        self.bump();
                    }
                }
                b'-' if self.peek(1) == Some(b'-') => {
                    if self.src[self.pos..].starts_with(b"--@") {
                        return Err(format!(
                            "line {}: directive inside the statement that starts on line {line} (missing semicolon?)",
                            self.line
                        ));
                    }
                    while matches!(self.peek(0), Some(c) if c != b'\n') {
                        self.bump();
                    }
                }
                b'/' if self.peek(1) == Some(b'*') => self.block_comment()?,
                b'(' => {
                    paren += 1;
                    self.bump();
                }
                b')' => {
                    paren = paren.saturating_sub(1);
                    self.bump();
                }
                b';' if paren == 0 && begin_depth == 0 => {
                    end = self.pos;
                    terminated = true;
                    self.bump();
                    break;
                }
                c if c.is_ascii_digit() => {
                    while matches!(self.peek(0), Some(c) if c.is_ascii_alphanumeric() || c == b'_' || c == b'.')
                    {
                        self.bump();
                    }
                }
                c if is_ident_start(c) => {
                    let word_start = self.pos;
                    while matches!(self.peek(0), Some(c) if is_ident_cont(c)) {
                        self.bump();
                    }
                    let word = self.src[word_start..self.pos].to_ascii_lowercase();
                    if word == b"e" && self.peek(0) == Some(b'\'') {
                        self.quoted(b'\'', true)?;
                        continue;
                    }
                    if ident_count < head.len()
                        && matches!(
                            word.as_slice(),
                            b"create" | b"function" | b"procedure" | b"or" | b"replace"
                        )
                    {
                        head[ident_count] = word[0];
                    }
                    ident_count += 1;
                    let routine = head[0] == b'c'
                        && (matches!(head[1], b'f' | b'p')
                            || (head[1] == b'o'
                                && head[2] == b'r'
                                && matches!(head[3], b'f' | b'p')));
                    if routine && paren == 0 {
                        match word.as_slice() {
                            b"begin" => begin_depth += 1,
                            b"case" if begin_depth >= 1 => begin_depth += 1,
                            b"end" if begin_depth > 0 => begin_depth -= 1,
                            _ => {}
                        }
                    }
                    if paren == 0 && words.len() < 64 {
                        words.push(word);
                    }
                }
                _ => self.bump(),
            }
        }
        let text = String::from_utf8_lossy(&self.src[start..end])
            .trim_end()
            .to_owned();
        let copy_in = words.first().is_some_and(|w| w == b"copy")
            && words
                .windows(2)
                .any(|w| w[0] == b"from" && w[1] == b"stdin");
        Ok(RawStatement {
            text,
            line,
            terminated,
            copy_in,
        })
    }

    /// After a `COPY ... FROM STDIN;`: the data lines, up to `\.`.
    fn copy_data(&mut self, line: usize) -> Result<Vec<u8>, String> {
        self.rest_of_line();
        let mut data = Vec::new();
        loop {
            if self.pos >= self.src.len() {
                return Err(format!(
                    "line {line}: the data of COPY FROM STDIN must end with a line holding only \\."
                ));
            }
            let text = self.rest_of_line();
            if text == "\\." {
                return Ok(data);
            }
            data.extend_from_slice(text.as_bytes());
            data.push(b'\n');
        }
    }
}

/// Modifiers given by directives for the statement that follows them.
#[derive(Default)]
struct Pending {
    unordered: bool,
    error: Option<Option<String>>,
    params: Option<Vec<Option<String>>>,
    extended: bool,
    binary: bool,
    asynchronous: bool,
    line: usize,
}

impl Pending {
    fn any(&self) -> bool {
        self.unordered
            || self.asynchronous
            || self.error.is_some()
            || self.params.is_some()
            || self.extended
            || self.binary
    }
}

struct Parser<'a> {
    suite: &'a Path,
    script: Script,
    session: String,
    /// user and database of each session named so far
    sessions: BTreeMap<String, (String, String)>,
    pending: Pending,
    /// Sessions with a statement sent by `--@ async` and not yet awaited,
    /// with the number of the step that sent it.
    in_flight: BTreeMap<String, usize>,
    including: Vec<PathBuf>,
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

/// The arguments of `--@ bind`: words separated by blanks.  `NULL` is a
/// null; a word in single quotes may contain blanks, and `''` in it is a
/// quote.
fn bind_arguments(text: &str) -> Result<Vec<Option<String>>, String> {
    let mut out = Vec::new();
    let mut chars = text.chars().peekable();
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        let Some(&first) = chars.peek() else {
            return Ok(out);
        };
        let mut value = String::new();
        if first == '\'' {
            chars.next();
            loop {
                match chars.next() {
                    None => return Err("unterminated quote in bind arguments".into()),
                    Some('\'') => {
                        if chars.next_if_eq(&'\'').is_some() {
                            value.push('\'');
                        } else {
                            break;
                        }
                    }
                    Some(c) => value.push(c),
                }
            }
            out.push(Some(value));
        } else {
            while let Some(c) = chars.next_if(|c| !c.is_whitespace()) {
                value.push(c);
            }
            if value.eq_ignore_ascii_case("null") {
                out.push(None);
            } else {
                out.push(Some(value));
            }
        }
    }
}

impl Parser<'_> {
    fn push(&mut self, file: &str, line: usize, session: Option<&str>, action: Action) {
        let session = session.unwrap_or(&self.session).to_owned();
        let (user, dbname) = self
            .sessions
            .get(&session)
            .cloned()
            .unwrap_or_else(|| (DEFAULT_USER.into(), DEFAULT_DBNAME.into()));
        self.script.steps.push(Step {
            file: file.to_owned(),
            line,
            session,
            user,
            dbname,
            action,
        });
    }

    /// The session must not have an unanswered `--@ async` statement.
    fn idle(&self, session: &str) -> Result<(), String> {
        match self.in_flight.get(session) {
            Some(&step) => Err(format!(
                "session {session} has not collected the answer to its statement on line {}; use '--@ await {session}' first",
                self.script.steps[step].line
            )),
            None => Ok(()),
        }
    }

    fn none_in_flight(&self, what: &str) -> Result<(), String> {
        match self.in_flight.keys().next() {
            Some(session) => self
                .idle(session)
                .map_err(|e| format!("before {what}: {e}")),
            None => Ok(()),
        }
    }

    /// The session named by a directive's argument, or the current one, if
    /// it has an unanswered `--@ async` statement.
    fn waiting_session<'s>(
        &'s self,
        name: &str,
        rest: &'s str,
    ) -> Result<(&'s str, usize), String> {
        let session = if rest.is_empty() {
            self.session.as_str()
        } else {
            rest
        };
        match self.in_flight.get(session) {
            Some(&step) => Ok((session, step)),
            None => Err(format!(
                "{name}: session {session} has no statement sent with '--@ async'"
            )),
        }
    }

    fn no_pending(&self, what: &str) -> Result<(), String> {
        if self.pending.any() {
            return Err(format!(
                "the directive on line {} applies to the next statement, but '{what}' follows it",
                self.pending.line
            ));
        }
        Ok(())
    }

    fn directive(&mut self, file: &str, line: usize, text: &str) -> Result<(), String> {
        let (name, rest) = match text.split_once(char::is_whitespace) {
            Some((name, rest)) => (name, rest.trim()),
            None => (text, ""),
        };
        let no_arguments = || {
            if rest.is_empty() {
                Ok(())
            } else {
                Err(format!("'{name}' takes no arguments"))
            }
        };
        match name {
            "include" => {
                self.no_pending(name)?;
                if rest.is_empty() {
                    return Err("include needs a path, relative to the suite directory".into());
                }
                let session = self.session.clone();
                self.file(&self.suite.join(rest), rest)?;
                self.session = session;
            }
            "config" => {
                if !rest.contains('=') {
                    return Err("config needs 'name = value'".into());
                }
                self.script.config.push(rest.to_owned());
            }
            "errors" => {
                if rest != "unchecked" {
                    return Err("the only form is 'errors unchecked'".into());
                }
                self.script.errors_unchecked = true;
            }
            "session" => {
                self.no_pending(name)?;
                let mut words = rest.split_whitespace();
                let session = words.next().unwrap_or("");
                if !valid_name(session) {
                    return Err("session needs a name made of letters, digits and _".into());
                }
                if session == PROBE_SESSION {
                    return Err(format!(
                        "the session name '{PROBE_SESSION}' is the runner's"
                    ));
                }
                let mut identity = self
                    .sessions
                    .get(session)
                    .cloned()
                    .unwrap_or_else(|| (DEFAULT_USER.into(), DEFAULT_DBNAME.into()));
                for word in words {
                    match word.split_once('=') {
                        Some(("user", v)) if !v.is_empty() => identity.0 = v.to_owned(),
                        Some(("dbname", v)) if !v.is_empty() => identity.1 = v.to_owned(),
                        _ => {
                            return Err(format!(
                                "session option '{word}': expected user=NAME or dbname=NAME"
                            ));
                        }
                    }
                }
                self.sessions.insert(session.to_owned(), identity);
                self.session = session.to_owned();
            }
            "disconnect" => {
                self.no_pending(name)?;
                if !rest.is_empty() && !valid_name(rest) {
                    return Err("disconnect takes one session name".into());
                }
                let session = (!rest.is_empty()).then_some(rest);
                self.idle(session.unwrap_or(&self.session))?;
                self.push(file, line, session, Action::Disconnect);
            }
            "restart" => {
                self.no_pending(name)?;
                self.none_in_flight("a restart")?;
                let mut mode = "fast";
                let mut swap = false;
                for word in rest.split_whitespace() {
                    match word {
                        "smart" | "fast" | "immediate" => mode = word,
                        "swap" => swap = true,
                        _ => return Err("restart takes smart, fast or immediate, and swap".into()),
                    }
                }
                let action = Action::Restart {
                    mode: mode.to_owned(),
                    swap,
                };
                self.push(file, line, None, action);
            }
            "async" => {
                no_arguments()?;
                self.pending.asynchronous = true;
                self.pending.line = line;
            }
            "await" => {
                self.no_pending(name)?;
                let (session, step) = self.waiting_session(name, rest)?;
                let session = session.to_owned();
                self.in_flight.remove(&session);
                self.push(file, line, Some(&session), Action::Await(step));
            }
            "cancel" => {
                self.no_pending(name)?;
                let (session, _) = self.waiting_session(name, rest)?;
                let session = session.to_owned();
                self.push(file, line, Some(&session), Action::Cancel);
            }
            "snapshot" => {
                self.no_pending(name)?;
                no_arguments()?;
                self.push(file, line, None, Action::Snapshot);
            }
            "unordered" => {
                no_arguments()?;
                self.pending.unordered = true;
                self.pending.line = line;
            }
            "error" => {
                if !rest.is_empty()
                    && !(rest.len() == 5 && rest.bytes().all(|c| c.is_ascii_alphanumeric()))
                {
                    return Err("error takes an optional five-character SQLSTATE".into());
                }
                self.pending.error = Some((!rest.is_empty()).then(|| rest.to_owned()));
                self.pending.line = line;
            }
            "bind" => {
                self.pending.params = Some(bind_arguments(rest)?);
                self.pending.line = line;
            }
            "extended" => {
                no_arguments()?;
                self.pending.extended = true;
                self.pending.line = line;
            }
            "binary" => {
                no_arguments()?;
                self.pending.binary = true;
                self.pending.line = line;
            }
            _ => return Err(format!("unknown directive '{name}'")),
        }
        Ok(())
    }

    fn file(&mut self, path: &Path, shown: &str) -> Result<(), String> {
        if self.including.iter().any(|p| p == path) {
            return Err(format!("{shown} includes itself"));
        }
        let text = fs::read_to_string(path).map_err(|e| format!("{shown}: {e}"))?;
        self.including.push(path.to_owned());
        let mut lexer = Lexer::new(&text);
        let located = |line: usize, e: String| format!("{shown}:{line}: {e}");
        loop {
            while matches!(lexer.peek(0), Some(c) if c.is_ascii_whitespace()) {
                lexer.bump();
            }
            let Some(c) = lexer.peek(0) else { break };
            let line = lexer.line;
            match c {
                b'-' if lexer.peek(1) == Some(b'-') => {
                    let comment = lexer.rest_of_line();
                    if let Some(directive) = comment.strip_prefix("--@") {
                        self.directive(shown, line, directive.trim())
                            .map_err(|e| located(line, e))?;
                    }
                }
                b'/' if lexer.peek(1) == Some(b'*') => {
                    lexer.block_comment().map_err(|e| format!("{shown}: {e}"))?;
                }
                b'\\' => {
                    return Err(located(
                        line,
                        "psql backslash commands are not supported".into(),
                    ));
                }
                b';' => lexer.bump(),
                _ => {
                    let raw = lexer.statement().map_err(|e| format!("{shown}: {e}"))?;
                    let copy_data = if raw.copy_in {
                        if !raw.terminated {
                            return Err(located(raw.line, "COPY FROM STDIN without data".into()));
                        }
                        Some(
                            lexer
                                .copy_data(raw.line)
                                .map_err(|e| format!("{shown}: {e}"))?,
                        )
                    } else {
                        None
                    };
                    self.idle(&self.session).map_err(|e| located(raw.line, e))?;
                    let pending = std::mem::take(&mut self.pending);
                    if pending.asynchronous {
                        if copy_data.is_some() {
                            return Err(located(
                                raw.line,
                                "COPY FROM STDIN cannot be sent with --@ async".into(),
                            ));
                        }
                        self.in_flight
                            .insert(self.session.clone(), self.script.steps.len());
                    }
                    let protocol = if pending.params.is_some() || pending.extended || pending.binary
                    {
                        Protocol::Extended {
                            params: pending.params.unwrap_or_default(),
                            binary: pending.binary,
                        }
                    } else {
                        Protocol::Simple
                    };
                    self.push(
                        shown,
                        raw.line,
                        None,
                        Action::Statement(Statement {
                            sql: raw.text,
                            copy_data,
                            protocol,
                            unordered: pending.unordered,
                            error: pending.error,
                            asynchronous: pending.asynchronous,
                        }),
                    );
                }
            }
        }
        self.including.pop();
        Ok(())
    }
}

/// Read the test at `path`.  `shown` is the name used in messages, and
/// `suite` the directory that `--@ include` paths are relative to.
pub fn parse(suite: &Path, path: &Path, shown: &str) -> Result<Script, String> {
    let mut parser = Parser {
        suite,
        script: Script::default(),
        session: DEFAULT_SESSION.into(),
        sessions: BTreeMap::new(),
        pending: Pending::default(),
        in_flight: BTreeMap::new(),
        including: Vec::new(),
    };
    parser.file(path, shown)?;
    parser.no_pending("the end of the file")?;
    parser.none_in_flight("the end of the file")?;
    Ok(parser.script)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_text(text: &str) -> Result<Script, String> {
        let dir = std::env::temp_dir().join(format!(
            "compat-script-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.sql");
        fs::write(&path, text).unwrap();
        let result = parse(&dir, &path, "t.sql");
        fs::remove_dir_all(&dir).unwrap();
        result
    }

    fn statements(text: &str) -> Vec<String> {
        parse_text(text)
            .unwrap()
            .steps
            .into_iter()
            .filter_map(|s| match s.action {
                Action::Statement(st) => Some(st.sql),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn splits_at_top_level_semicolons() {
        assert_eq!(
            statements("select 1; select ';' , \"a;b\", (select 2;);\n-- c;\nselect 3"),
            ["select 1", "select ';' , \"a;b\", (select 2;)", "select 3"]
        );
    }

    #[test]
    fn quotes_and_comments() {
        assert_eq!(
            statements("select 'it''s;', E'a\\';b', $$x;y$$, $t$ $$;$t$ /* ; /* ; */ ; */ -- ;\n;"),
            ["select 'it''s;', E'a\\';b', $$x;y$$, $t$ $$;$t$ /* ; /* ; */ ; */ -- ;"]
        );
        assert_eq!(statements("select $1, a$b$c; select 2;").len(), 2);
    }

    #[test]
    fn begin_atomic_bodies() {
        let sql = "create function f() returns int begin atomic select 1; select case when true then 2 end; end";
        assert_eq!(statements(&format!("{sql}; select 1;")), [sql, "select 1"]);
        assert_eq!(statements("begin; select 1; end;").len(), 3);
    }

    #[test]
    fn copy_data_follows_the_statement() {
        let script = parse_text("copy t (a, b) from stdin;\n1\tx\n2\t;\n\\.\nselect 1;\n").unwrap();
        assert_eq!(script.steps.len(), 2);
        let Action::Statement(st) = &script.steps[0].action else {
            panic!()
        };
        assert_eq!(st.copy_data.as_deref(), Some(&b"1\tx\n2\t;\n"[..]));
        assert_eq!(script.steps[1].line, 5);
    }

    #[test]
    fn directives() {
        let script = parse_text(
            "--@ config work_mem = '1MB'\n--@ session s2 user=alice\n--@ error 23505\n--@ bind 1 NULL 'a ''b'\ninsert into t values ($1, $2, $3);\n--@ restart immediate\n--@ session main\nselect 1;\n",
        )
        .unwrap();
        assert_eq!(script.config, ["work_mem = '1MB'"]);
        assert_eq!(script.steps.len(), 3);
        assert_eq!(script.steps[0].session, "s2");
        assert_eq!(script.steps[0].user, "alice");
        let Action::Statement(st) = &script.steps[0].action else {
            panic!()
        };
        assert_eq!(st.error, Some(Some("23505".into())));
        assert_eq!(
            st.protocol,
            Protocol::Extended {
                params: vec![Some("1".into()), None, Some("a 'b".into())],
                binary: false
            }
        );
        assert_eq!(
            script.steps[1].action,
            Action::Restart {
                mode: "immediate".into(),
                swap: false
            }
        );
        assert_eq!(script.steps[2].session, "main");
        assert_eq!(script.steps[2].user, "postgres");
    }

    #[test]
    fn statements_in_flight() {
        let script = parse_text(
            "begin;\n--@ session b\n--@ error 40P01\n--@ async\nupdate t set x = 1;\n--@ session main\ncommit;\n--@ cancel b\n--@ await b\n--@ restart immediate swap\n",
        )
        .unwrap();
        let actions: Vec<&Action> = script.steps.iter().map(|s| &s.action).collect();
        assert!(matches!(actions[1], Action::Statement(st) if st.asynchronous));
        assert_eq!(actions[3], &Action::Cancel);
        assert_eq!(actions[4], &Action::Await(1));
        assert_eq!(script.steps[4].session, "b");
        assert_eq!(
            actions[5],
            &Action::Restart {
                mode: "immediate".into(),
                swap: true
            }
        );
        /* the answer must be collected before the session is used again */
        assert!(parse_text("--@ async\nselect 1;\nselect 2;\n").is_err());
        assert!(parse_text("--@ async\nselect 1;\n").is_err());
        assert!(parse_text("--@ async\nselect 1;\n--@ restart\n").is_err());
        assert!(parse_text("--@ await\n").is_err());
        assert!(parse_text("select 1;\n--@ cancel main\n").is_err());
    }

    #[test]
    fn mistakes_are_reported() {
        assert!(parse_text("select 1\n--@ unordered\nselect 2;").is_err());
        assert!(parse_text("--@ unordered\n").is_err());
        assert!(parse_text("\\d foo\n").is_err());
        assert!(parse_text("select 'abc;\n").is_err());
        assert!(parse_text("--@ frobnicate\n").is_err());
        assert!(parse_text("copy t from stdin;\n1\n").is_err());
    }
}
