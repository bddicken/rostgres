//! The behavior suite: scenario tests run against two servers and compared
//! statement by statement.
//!
//! A test is a `.sql` file (see script.rs and compat/behavior/README.md).
//! For each test and each of the two servers the runner makes a fresh
//! cluster, sends the test's statements one at a time over the wire
//! protocol, and keeps every message the server answers with.  Then it
//! compares, step by step:
//!
//! 1. the answers to the test's statements;
//! 2. the answers to the state probe (compat/behavior/probe.sql), run when
//!    the test is over: where every row of every table physically is, and
//!    the contents of the system catalogs;
//! 3. the output of pg_dump.
//!
//! There are no expected-output files.  The first server (the oracle) says
//! what is right, and the test only says which of its statements it means to
//! fail (`--@ error`), so that a test broken by a typo does not pass by
//! failing the same way on both servers.

mod client;
mod cluster;
mod scram;
mod script;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io::{Read, Write as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use client::{Conn, End};
use cluster::Cluster;
use script::{Action, Portal, Protocol, Script, Statement, Step};

use crate::trace;

/// Send every plain statement of every test this way instead.
#[derive(Clone, Copy, PartialEq)]
enum Forced {
    No,
    Extended,
    Binary,
}

pub struct Options {
    /// Install prefix of the reference server.
    a: PathBuf,
    /// Install prefix of the server under test.
    b: PathBuf,
    /// Install prefix whose pg_dump is used against both servers.
    client: PathBuf,
    /// The suite directory: `tests/`, `probe.sql` and included files.
    suite: PathBuf,
    /// Where clusters and sockets go.  Must be short.
    work: Option<PathBuf>,
    /// Where the transcripts of failed tests are written.
    out: PathBuf,
    jobs: usize,
    forced: Forced,
    /// Extra postgresql.conf lines for the second server only: a way to
    /// make it differ on purpose, to see the suite notice.
    conf_b: Vec<String>,
    /// Extra postgresql.conf lines and initdb arguments for both servers:
    /// the same tests under other settings.  Given directly or by the name
    /// of a variant in the suite's `variants` file.
    conf: Vec<String>,
    initdb: Vec<String>,
    variant: Option<String>,
    restore: bool,
    keep: bool,
    step_timeout: Duration,
    dump: bool,
    max_report: usize,
    /// Write each server's time per test to this file (TSV).
    timings: Option<PathBuf>,
    /// Write each server's time per step to this file (TSV).
    step_timings: Option<PathBuf>,
    /// Run the two servers of a test one after the other instead of at the
    /// same time, so that neither slows the other down: for timing.
    sides_in_turn: bool,
    tests: Vec<String>,
}

pub const USAGE: &str =
    "compat behavior --a PREFIX --b PREFIX --suite DIR [--client PREFIX] [--out DIR]
      [--work DIR] [--jobs N] [--protocol simple|extended|binary] [--variant NAME]
      [--conf 'name = value']... [--initdb ARG]... [--conf-b 'name = value']... [--no-restore]
      [--step-timeout SECONDS] [--max-report N] [--no-dump] [--keep]
      [--timings FILE] [--step-timings FILE] [--sides-in-turn] [TEST...]";

impl Options {
    pub fn parse(args: &[String]) -> Result<Options, String> {
        let mut a = None;
        let mut b = None;
        let mut client = None;
        let mut suite = None;
        let mut out = None;
        let mut options = Options {
            a: PathBuf::new(),
            b: PathBuf::new(),
            client: PathBuf::new(),
            suite: PathBuf::new(),
            work: None,
            out: PathBuf::new(),
            jobs: thread::available_parallelism()
                .map(|n| n.get() / 2)
                .unwrap_or(1)
                .clamp(1, 8),
            forced: Forced::No,
            conf_b: Vec::new(),
            conf: Vec::new(),
            initdb: Vec::new(),
            variant: None,
            restore: true,
            keep: false,
            step_timeout: Duration::from_secs(120),
            dump: true,
            max_report: 3,
            timings: None,
            step_timings: None,
            sides_in_turn: false,
            tests: Vec::new(),
        };
        let mut it = args.iter();
        while let Some(arg) = it.next() {
            let mut value = || {
                it.next()
                    .cloned()
                    .ok_or_else(|| format!("{arg} needs a value"))
            };
            let number = |v: String| {
                v.parse::<usize>()
                    .map_err(|_| format!("{arg}: '{v}' is not a number"))
            };
            match arg.as_str() {
                "--a" => a = Some(PathBuf::from(value()?)),
                "--b" => b = Some(PathBuf::from(value()?)),
                "--client" => client = Some(PathBuf::from(value()?)),
                "--suite" => suite = Some(PathBuf::from(value()?)),
                "--out" => out = Some(PathBuf::from(value()?)),
                "--work" => options.work = Some(PathBuf::from(value()?)),
                "--jobs" => options.jobs = number(value()?)?.max(1),
                "--protocol" => {
                    options.forced = match value()?.as_str() {
                        "simple" => Forced::No,
                        "extended" => Forced::Extended,
                        "binary" => Forced::Binary,
                        other => return Err(format!("--protocol: unknown mode '{other}'")),
                    }
                }
                "--conf-b" => options.conf_b.push(value()?),
                "--conf" => options.conf.push(value()?),
                "--initdb" => options.initdb.push(value()?),
                "--variant" => options.variant = Some(value()?),
                "--no-restore" => options.restore = false,
                "--step-timeout" => {
                    options.step_timeout = Duration::from_secs(number(value()?)? as u64)
                }
                "--max-report" => options.max_report = number(value()?)?,
                "--no-dump" => options.dump = false,
                "--keep" => options.keep = true,
                "--timings" => options.timings = Some(PathBuf::from(value()?)),
                "--sides-in-turn" => options.sides_in_turn = true,
                "--step-timings" => options.step_timings = Some(PathBuf::from(value()?)),
                flag if flag.starts_with('-') => return Err(format!("unknown option {flag}")),
                test => options.tests.push(test.to_owned()),
            }
        }
        options.a = a.ok_or("--a is required")?;
        options.b = b.ok_or("--b is required")?;
        options.suite = suite.ok_or("--suite is required")?;
        options.client = client.unwrap_or_else(|| options.a.clone());
        options.out = out.unwrap_or_else(|| PathBuf::from("target/behavior"));
        options.apply_variant()?;
        Ok(options)
    }
}

impl Options {
    /// Add the settings of the variant named by `--variant`, from the
    /// suite's `variants` file: sections `[name]` holding lines
    /// `conf name = value` and `initdb --argument`.
    fn apply_variant(&mut self) -> Result<(), String> {
        let Some(name) = self.variant.clone() else {
            return Ok(());
        };
        let path = self.suite.join("variants");
        let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut names = Vec::new();
        let mut inside = false;
        for line in text.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(section) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                inside = section == name;
                names.push(section.to_owned());
            } else if let Some(setting) = line.strip_prefix("conf ") {
                if inside {
                    self.conf.push(setting.trim().to_owned());
                }
            } else if let Some(argument) = line.strip_prefix("initdb ") {
                if inside {
                    self.initdb.push(argument.trim().to_owned());
                }
            } else {
                return Err(format!("{}: cannot read line: {line}", path.display()));
            }
        }
        if !names.contains(&name) {
            return Err(format!(
                "no variant '{name}' in {}; there are: {}",
                path.display(),
                names.join(", ")
            ));
        }
        self.out = self.out.join(&name);
        Ok(())
    }

    /// Whether a test's `--@ error` marks are checked against the reference
    /// server.  They describe the default run; another protocol or other
    /// settings may legitimately change which statements fail, and then the
    /// run only compares the two servers.
    fn marks_checked(&self) -> bool {
        self.forced == Forced::No && self.conf.is_empty() && self.initdb.is_empty()
    }
}

/// What one server did in one step, as text: one line per protocol message.
#[derive(Default)]
struct Output {
    lines: Vec<String>,
    /// SQLSTATEs of the errors the step's own statements raised, each with
    /// the number of the statement in the step (0 unless it is a pipeline).
    errors: Vec<(usize, String)>,
    /// How long the step took, in seconds.
    seconds: f64,
}

/// One server's run of a whole test.
#[derive(Default)]
struct SideRun {
    outputs: Vec<Output>,
    /// Why the run stopped early, if it did.
    aborted: Option<String>,
    alarms: Vec<String>,
    log: String,
    time: SideTime,
}

/// Where one server's run of a test spent its time, in seconds.
#[derive(Default, Clone, Copy)]
struct SideTime {
    /// Copying the template cluster and starting the server.
    setup: f64,
    /// The test's own steps.
    script: f64,
    /// The closing steps: the state probe, pg_dump, and the restore.
    closing: f64,
    /// Shutting the server down.
    stop: f64,
}

struct Side<'a> {
    name: char,
    prefix: &'a Path,
    /// The other server's install prefix, for `--@ restart ... swap`.
    other_prefix: &'a Path,
    template: &'a Path,
    extra_config: &'a [String],
}

/// A statement that was sent without waiting for its answer.
struct InFlight {
    /// What has arrived so far.
    msgs: Vec<client::Msg>,
    shape: Shape,
}

/// A statement of a step as `Shape` knows it: whether its rows are
/// compared as a set, and for each message it sends, the kinds of message
/// that end the answer to it.
type Answered = (bool, Vec<&'static [u8]>);

/// What a step sent, as far as reading the answer needs to know it: which
/// statement each message answers.  A pipeline sends several statements
/// and the answers come one after another.  The answer to each message a
/// statement sends ends with a message of a known kind; an error ends the
/// statement, and the server skips the rest up to the next Sync.
#[derive(Clone)]
struct Shape {
    /// The statements, in groups that a Sync ends.
    segments: Vec<Vec<Answered>>,
}

impl Shape {
    fn single(unordered: bool) -> Shape {
        Shape {
            segments: vec![vec![(unordered, Vec::new())]],
        }
    }

    fn pipeline(segments: &[Vec<(usize, Statement)>]) -> Shape {
        const PARSE: &[u8] = b"1";
        const BIND: &[u8] = b"2";
        const CLOSE: &[u8] = b"3";
        const DESCRIBE: &[u8] = b"Tn";
        const EXECUTE: &[u8] = b"CIs";
        let portal = |portal: &Portal| match portal {
            Portal::Named(_) => vec![DESCRIBE],
            _ => vec![DESCRIBE, EXECUTE],
        };
        let enders = |protocol: &Protocol| match protocol {
            Protocol::Simple => vec![],
            Protocol::Extended { portal: p, .. } => {
                [vec![PARSE, DESCRIBE, BIND], portal(p)].concat()
            }
            Protocol::Prepare { .. } => vec![PARSE, DESCRIBE],
            Protocol::Execute { portal: p, .. } => [vec![BIND], portal(p)].concat(),
            Protocol::Close { .. } => vec![CLOSE],
            Protocol::Fetch { .. } => vec![EXECUTE],
        };
        Shape {
            segments: segments
                .iter()
                .map(|segment| {
                    segment
                        .iter()
                        .map(|(_, st)| (st.unordered, enders(&st.protocol)))
                        .collect()
                })
                .collect(),
        }
    }

    fn unordered(&self) -> impl Iterator<Item = bool> + '_ {
        self.segments
            .iter()
            .flatten()
            .map(|(unordered, _)| *unordered)
    }

    /// The number of the statement that each message answers.  An error at
    /// a Sync, after the last statement before it (a deferred constraint
    /// checked at commit), counts as that statement's.
    fn owners(&self, msgs: &[client::Msg]) -> Vec<usize> {
        let total: usize = self.segments.iter().map(Vec::len).sum();
        if total <= 1 {
            return vec![0; msgs.len()];
        }
        let mut owners = Vec::with_capacity(msgs.len());
        /* the segment, the number of its first statement, the statement in
         * it, and the message of that statement */
        let (mut segment, mut base, mut k, mut m) = (0, 0, 0, 0);
        for msg in msgs {
            let statements: &[Answered] = self.segments.get(segment).map_or(&[], Vec::as_slice);
            let owner = base + k.min(statements.len().saturating_sub(1));
            owners.push(owner.min(total - 1));
            match msg.kind {
                b'Z' => {
                    base += statements.len();
                    segment += 1;
                    (k, m) = (0, 0);
                }
                b'E' => k = statements.len(),
                kind => {
                    if let Some((_, enders)) = statements.get(k) {
                        if enders.get(m).is_some_and(|e| e.contains(&kind)) {
                            m += 1;
                            if m == enders.len() {
                                (k, m) = (k + 1, 0);
                            }
                        }
                    }
                }
            }
        }
        owners
    }
}

struct Runner<'a> {
    options: &'a Options,
    side: &'a Side<'a>,
    cluster: Cluster,
    root: String,
    prefixes: [String; 2],
    sessions: BTreeMap<String, Conn>,
    in_flight: BTreeMap<String, InFlight>,
    /// The runner's own connection, for asking whether a backend waits.
    control: Option<Conn>,
    /// What pg_dump wrote, kept for the restore step.
    dumped: Vec<u8>,
    probe: &'a [Statement],
}

impl Runner<'_> {
    /// One line per message, with what legitimately differs between two
    /// clusters spelled the same: see compat/EXEMPTIONS.md.
    fn render(&self, msg: &client::Msg) -> String {
        /* the salt of an MD5 password request is random */
        if msg.kind == b'R' && msg.payload.starts_with(&[0, 0, 0, 5]) {
            return format!("Authentication 5 <{} bytes>", msg.payload.len() - 4);
        }
        let mut line = self.mask(trace::render_backend(msg.kind, &msg.payload));
        /* a deadlock report names the processes involved */
        if matches!(msg.kind, b'E' | b'N') {
            for key in ["Process ", "process "] {
                line = mask_after(line, key, |c| c.is_ascii_digit());
            }
        }
        line
    }

    fn mask(&self, line: String) -> String {
        let mut line = line;
        for (path, name) in [
            (&self.root, "@RUN@"),
            (&self.prefixes[0], "@PREFIX@"),
            (&self.prefixes[1], "@PREFIX@"),
        ] {
            if line.contains(path.as_str()) {
                line = line.replace(path.as_str(), name);
            }
        }
        /* Attribute versions (`pg_attver=NUMBER` in pg_attribute.attoptions)
         * are WAL positions, and how much WAL a server has written by some
         * statement is not a function of the statements alone. */
        mask_after(line, "pg_attver=", |c| c.is_ascii_hexdigit() || c == '/')
    }

    fn close_all(&mut self) -> Result<(), String> {
        self.in_flight.clear();
        let control = self.control.take().map(|conn| ("runner".to_owned(), conn));
        for (name, conn) in std::mem::take(&mut self.sessions)
            .into_iter()
            .chain(control)
        {
            if !conn.close() {
                return Err(format!("session {name} did not close"));
            }
        }
        Ok(())
    }

    /// The runner's own connection, made when first needed.
    fn control(&mut self) -> Result<&mut Conn, String> {
        if self.control.is_none() {
            let (_, conn) = Conn::connect(
                &self.cluster.root,
                cluster::PORT,
                script::DEFAULT_USER,
                script::DEFAULT_DBNAME,
                None,
                "runner",
                self.options.step_timeout,
            )
            .map_err(|e| format!("cannot connect: {e}"))?;
            self.control = conn.ok();
        }
        self.control
            .as_mut()
            .ok_or_else(|| "the runner's own connection was refused".to_owned())
    }

    /// The binary form of a value of the type with this OID, from its text
    /// form: the server's own input and send functions make it, on the
    /// runner's connection, so that the test's session is not disturbed.
    /// None if that fails, as it does for input the type refuses; the
    /// parameter then goes in text format and the test's statement fails
    /// where it would have anyway.
    fn encode(&mut self, oid: u32, text: &str) -> Option<Vec<u8>> {
        fn first_column(msgs: &[client::Msg]) -> Option<Vec<u8>> {
            if msgs.iter().any(|m| m.kind == b'E') {
                return None;
            }
            let row = &msgs.iter().find(|m| m.kind == b'D')?.payload;
            let len = i32::from_be_bytes(row.get(2..6)?.try_into().ok()?);
            Some(row.get(6..6 + usize::try_from(len).ok()?)?.to_vec())
        }
        let control = self.control().ok()?;
        let (msgs, end) = control.run(
            &format!("SELECT pg_catalog.format_type({oid}, NULL)"),
            &Protocol::Simple,
            None,
        );
        let name = (end == End::Ready).then(|| first_column(&msgs)).flatten();
        let encoded = name.and_then(|name| {
            let (msgs, end) = control.run(
                &format!("SELECT $1::{}", String::from_utf8_lossy(&name)),
                &Protocol::Extended {
                    params: vec![Some(text.to_owned())],
                    binary: true,
                    portal: Portal::All,
                },
                None,
            );
            (end == End::Ready).then(|| first_column(&msgs)).flatten()
        });
        if encoded.is_none() && !matches!(self.control.as_mut().map(|c| c.alive()), Some(true)) {
            self.control = None;
        }
        encoded
    }

    /// Is this backend waiting for a lock?  Asked over the runner's own
    /// connection, which the test's sessions can see in pg_stat_activity
    /// under the application name "runner".
    fn waiting(&mut self, pid: u32) -> Result<bool, String> {
        let control = self.control()?;
        let sql = format!(
            "SELECT wait_event_type = 'Lock' OR wait_event = 'SafeSnapshot' \
             FROM pg_catalog.pg_stat_activity WHERE pid = {pid}"
        );
        let (msgs, end) = control.run(&sql, &Protocol::Simple, None);
        if end != End::Ready {
            return Err("the runner's own connection failed".into());
        }
        /* a DataRow with one column holding "t" */
        Ok(msgs
            .iter()
            .any(|m| m.kind == b'D' && m.payload.get(6) == Some(&b't')))
    }

    /// How many client connections the server has, the runner's included.
    fn backends(&mut self) -> Result<usize, String> {
        let control = self.control()?;
        let sql = "SELECT count(*) FROM pg_catalog.pg_stat_activity \
                   WHERE backend_type = 'client backend'";
        let (msgs, end) = control.run(sql, &Protocol::Simple, None);
        let count = msgs
            .iter()
            .find(|m| m.kind == b'D')
            .and_then(|m| std::str::from_utf8(m.payload.get(6..)?).ok()?.parse().ok());
        match count {
            Some(count) if end == End::Ready => Ok(count),
            _ => Err("the runner's own connection failed".into()),
        }
    }

    /// Record the complete answer to a statement, or to the statements of a
    /// pipeline.
    fn answer(
        &mut self,
        session: &str,
        mut msgs: Vec<client::Msg>,
        end: End,
        shape: &Shape,
        out: &mut Output,
    ) -> Result<(), String> {
        /* A notification from another session arrives when the signal does:
         * before this statement's answer or after it.  List them last. */
        if msgs.iter().any(|m| m.kind == b'A') {
            let ready = msgs.pop_if(|m| m.kind == b'Z');
            let (notifications, others): (Vec<_>, Vec<_>) =
                msgs.into_iter().partition(|m| m.kind == b'A');
            msgs = others;
            msgs.extend(notifications);
            msgs.extend(ready);
        }

        /* A notice that a parallel worker raised travels to the leader on
         * its own, and arrives before or after the rows the leader is
         * sending at that moment.  Put it before them. */
        for i in 0..msgs.len() {
            let from_worker = msgs[i].kind == b'N'
                && client::field(&msgs[i].payload, b'W')
                    .is_some_and(|context| context.contains("parallel worker"));
            if from_worker {
                let mut at = i;
                while at > 0 && msgs[at - 1].kind == b'D' {
                    msgs.swap(at, at - 1);
                    at -= 1;
                }
            }
        }

        let owners = shape.owners(&msgs);
        let first = out.lines.len();
        for (msg, &owner) in msgs.iter().zip(&owners) {
            if msg.kind == b'E' {
                let code = client::field(&msg.payload, b'C').unwrap_or_default();
                out.errors.push((owner, code));
            }
            out.lines.push(self.render(msg));
        }
        for (k, unordered) in shape.unordered().enumerate() {
            if !unordered {
                continue;
            }
            let at: Vec<usize> = (first..out.lines.len())
                .filter(|&i| owners[i - first] == k && out.lines[i].starts_with("DataRow "))
                .collect();
            let mut rows: Vec<String> = at.iter().map(|&i| out.lines[i].clone()).collect();
            rows.sort();
            for (&i, row) in at.iter().zip(rows) {
                out.lines[i] = row;
            }
        }
        match end {
            End::Ready => Ok(()),
            End::Closed => {
                out.lines.push("<connection closed by the server>".into());
                self.sessions.remove(session);
                Ok(())
            }
            End::Timeout => {
                out.lines.push("<no answer>".into());
                Err(format!(
                    "no answer within {} seconds",
                    self.options.step_timeout.as_secs()
                ))
            }
            End::Unsupported(what) => {
                out.lines.push(format!("<{what}>"));
                Err(format!("the test runner cannot handle: {what}"))
            }
        }
    }

    /// Connect the session unless it is connected.  False if that failed:
    /// the refusal is recorded, and the step goes no further.
    fn connected(
        &mut self,
        session: &str,
        user: &str,
        dbname: &str,
        password: Option<&str>,
        out: &mut Output,
    ) -> Result<bool, String> {
        if self.sessions.contains_key(session) {
            return Ok(true);
        }
        match password {
            None => out
                .lines
                .push(format!("<connect user={user} dbname={dbname}>")),
            Some(password) => out.lines.push(format!(
                "<connect user={user} dbname={dbname} password={password}>"
            )),
        }
        let (msgs, conn) = Conn::connect(
            &self.cluster.root,
            cluster::PORT,
            user,
            dbname,
            password,
            session,
            self.options.step_timeout,
        )
        .map_err(|e| format!("cannot connect: {e}"))?;
        out.lines.extend(msgs.iter().map(|m| self.render(m)));
        match conn {
            Ok(conn) => {
                self.sessions.insert(session.to_owned(), conn);
                Ok(true)
            }
            Err(reason) => {
                out.lines.push(format!("<{reason}>"));
                Ok(false)
            }
        }
    }

    /// How a statement is sent under `--protocol`.
    fn forced(&self, protocol: &Protocol) -> Protocol {
        let forced = self.options.forced;
        match protocol {
            Protocol::Simple if forced == Forced::No => Protocol::Simple,
            Protocol::Simple => Protocol::Extended {
                params: Vec::new(),
                binary: forced == Forced::Binary,
                portal: Portal::All,
            },
            Protocol::Extended {
                params,
                binary,
                portal,
            } => Protocol::Extended {
                params: params.clone(),
                binary: *binary || forced == Forced::Binary,
                portal: portal.clone(),
            },
            Protocol::Execute {
                name,
                params,
                binary,
                portal,
            } => Protocol::Execute {
                name: name.clone(),
                params: params.clone(),
                binary: *binary || forced == Forced::Binary,
                portal: portal.clone(),
            },
            other => other.clone(),
        }
    }

    /// Run a statement on a session, connecting first if need be.
    fn statement(
        &mut self,
        session: &str,
        user: &str,
        dbname: &str,
        password: Option<&str>,
        st: &Statement,
        out: &mut Output,
    ) -> Result<(), String> {
        if !self.connected(session, user, dbname, password, out)? {
            return Ok(());
        }
        let protocol = self.forced(&st.protocol);
        let sql = st.sql.replace("@RUN@", &self.root);
        let shape = Shape::single(st.unordered);
        if st.asynchronous {
            let conn = self.sessions.get_mut(session).expect("connected above");
            conn.start(&sql, &protocol);
            return self.wait(session, shape, out);
        }

        let mut conn = self.sessions.remove(session).expect("connected above");
        /* --protocol binary: parameters go in binary format too, where the
         * runner's connection sees the same types and the same encoding as
         * the session */
        let binary_params =
            self.options.forced == Forced::Binary && conn.utf8 && dbname == script::DEFAULT_DBNAME;
        let (msgs, end) = match &protocol {
            Protocol::Extended { params, portal, .. } if binary_params && !params.is_empty() => {
                let mut encode = |oid: u32, text: &str| self.encode(oid, text);
                conn.run_binary(&sql, params, portal, st.copy_data.as_deref(), &mut encode)
            }
            /* the types are known if this connection prepared it */
            Protocol::Execute { name, params, .. } if binary_params && !params.is_empty() => {
                let types = conn.types.get(name).cloned().unwrap_or_default();
                let mut encode = |oid: u32, text: &str| self.encode(oid, text);
                let values = client::values(params, &types, &mut encode);
                conn.start_with(&sql, &protocol, Some(values));
                let mut msgs = Vec::new();
                let end = conn.finish(&mut msgs, None);
                (msgs, end)
            }
            _ => conn.run(&sql, &protocol, st.copy_data.as_deref()),
        };
        conn.remember(&protocol, &msgs);
        self.sessions.insert(session.to_owned(), conn);
        self.answer(session, msgs, end, &shape, out)
    }

    /// Send the statements of a pipeline, connecting first if need be.
    fn pipeline(
        &mut self,
        step: &Step,
        segments: &[Vec<(usize, Statement)>],
        asynchronous: bool,
        out: &mut Output,
    ) -> Result<(), String> {
        let session = step.session.as_str();
        let password = step.password.as_deref();
        if !self.connected(session, &step.user, &step.dbname, password, out)? {
            return Ok(());
        }
        let sent: Vec<Vec<(String, Protocol)>> = segments
            .iter()
            .map(|segment| {
                segment
                    .iter()
                    .map(|(_, st)| {
                        (
                            st.sql.replace("@RUN@", &self.root),
                            self.forced(&st.protocol),
                        )
                    })
                    .collect()
            })
            .collect();
        let shape = Shape::pipeline(segments);
        let conn = self.sessions.get_mut(session).expect("connected above");
        conn.start_pipeline(&sent);
        if asynchronous {
            return self.wait(session, shape, out);
        }
        let mut msgs = Vec::new();
        let end = conn.finish(&mut msgs, None);
        self.answer(session, msgs, end, &shape, out)
    }

    /// After sending with `--@ async`: go on as soon as what was sent has
    /// either been answered or come to rest in a lock queue.  Until one of
    /// the two is the case, the next step could overtake it, and the
    /// outcome would depend on timing.
    fn wait(&mut self, session: &str, shape: Shape, out: &mut Output) -> Result<(), String> {
        let pid = self.sessions.get(session).expect("connected").pid;
        let begun = Instant::now();
        let mut msgs = Vec::new();
        loop {
            let conn = self.sessions.get_mut(session).expect("connected");
            if let Some(end) = conn.poll(&mut msgs, Duration::from_millis(5)) {
                return self.answer(session, msgs, end, &shape, out);
            }
            if self.waiting(pid)? {
                out.lines.push("<waiting>".into());
                self.in_flight
                    .insert(session.to_owned(), InFlight { msgs, shape });
                return Ok(());
            }
            if begun.elapsed() > self.options.step_timeout {
                out.lines.push("<no answer>".into());
                return Err(format!(
                    "neither an answer nor a lock wait within {} seconds",
                    self.options.step_timeout.as_secs()
                ));
            }
        }
    }

    /// The state probe, in a connection of its own to this database.
    fn snapshot(&mut self, dbname: &str, out: &mut Output) -> Result<(), String> {
        const SESSION: &str = script::PROBE_SESSION;
        let probe = self.probe;
        for st in probe {
            out.lines
                .push(format!("-- {}", st.sql.lines().next().unwrap_or("")));
            self.statement(SESSION, script::DEFAULT_USER, dbname, None, st, out)?;
        }
        if let Some(conn) = self.sessions.remove(SESSION) {
            if !conn.close() {
                return Err("the probe session did not close".into());
            }
        }
        Ok(())
    }

    /// A client program of the reference installation, pointed at this
    /// cluster.
    fn client(&self, program: &str, dbname: &str) -> std::process::Command {
        let mut command = cluster::command(&self.options.client.join("bin").join(program));
        command
            .arg("--host")
            .arg(&self.cluster.root)
            .args(["--port", &cluster::PORT.to_string()])
            .args(["--username", script::DEFAULT_USER])
            .args(["--dbname", dbname]);
        command
    }

    /// What pg_dump writes for this database, as lines to compare; the
    /// unchanged bytes are returned.
    fn dump(&mut self, dbname: &str, out: &mut Output) -> Result<Vec<u8>, String> {
        let mut pg_dump = self.client("pg_dump", dbname);
        pg_dump.args(["--restrict-key", "behavior"]);
        let result = pg_dump
            .output()
            .map_err(|e| format!("cannot run pg_dump: {e}"))?;
        for text in [&result.stdout, &result.stderr] {
            for line in String::from_utf8_lossy(text).lines() {
                out.lines.push(self.mask(line.to_owned()));
            }
        }
        if !result.status.success() {
            out.lines.push(format!("<pg_dump: {}>", result.status));
        }
        Ok(result.stdout)
    }

    /// Load the dump into a new database and look at the result three ways.
    fn restore(&mut self, out: &mut Output) -> Result<(), String> {
        const DBNAME: &str = "behavior_restored";
        let file = self.cluster.root.join("dump.sql");
        fs::write(&file, &self.dumped).map_err(|e| format!("{}: {e}", file.display()))?;
        let create = Statement {
            sql: format!("CREATE DATABASE {DBNAME} TEMPLATE template0"),
            copy_data: None,
            protocol: Protocol::Simple,
            unordered: false,
            error: None,
            asynchronous: false,
        };
        self.statement(
            script::PROBE_SESSION,
            script::DEFAULT_USER,
            script::DEFAULT_DBNAME,
            None,
            &create,
            out,
        )?;
        if let Some(conn) = self.sessions.remove(script::PROBE_SESSION) {
            if !conn.close() {
                return Err("the probe session did not close".into());
            }
        }

        out.lines.push("-- psql".into());
        let mut psql = self.client("psql", DBNAME);
        psql.args(["--no-psqlrc", "--quiet", "--file"]).arg(&file);
        /* Index builds by parallel workers leave a row count in pg_class
         * that depends on how the workers shared the table. */
        psql.env("PGOPTIONS", "-c max_parallel_maintenance_workers=0");
        let result = psql.output().map_err(|e| format!("cannot run psql: {e}"))?;
        for text in [&result.stdout, &result.stderr] {
            for line in String::from_utf8_lossy(text).lines() {
                out.lines.push(self.mask(line.to_owned()));
            }
        }
        if !result.status.success() {
            out.lines.push(format!("<psql: {}>", result.status));
        }

        /* The probe's errors here are compared but do not make the test
         * invalid: a dump that does not load is the servers' doing, and the
         * same on both. */
        let mut probed = Output::default();
        self.snapshot(DBNAME, &mut probed)?;
        out.lines.append(&mut probed.lines);
        out.lines.push("-- pg_dump".into());
        self.dump(DBNAME, out)?;
        Ok(())
    }

    /// Give these lines to the reference installation's psql, connected as
    /// the step's session would be, and record everything it prints.
    fn psql(
        &mut self,
        step: &Step,
        args: &[String],
        input: &str,
        out: &mut Output,
    ) -> Result<(), String> {
        /* psql's backend outlives psql by a moment; the next step must not
         * find it still there. */
        let before = self.backends()?;

        /* Through a shell, for one stream holding standard output and
         * standard error in the order psql wrote them. */
        let mut command = cluster::command(Path::new("/bin/sh"));
        command
            .args(["-c", "exec \"$0\" \"$@\" 2>&1"])
            .arg(self.options.client.join("bin").join("psql"))
            .args(["--no-psqlrc", "--no-password"])
            .args(["--set", "ON_ERROR_STOP=1"])
            .arg("--host")
            .arg(&self.cluster.root)
            .args(["--port", &cluster::PORT.to_string()])
            .args(["--username", &step.user])
            .args(["--dbname", &step.dbname])
            .args(args.iter().map(|arg| arg.replace("@RUN@", &self.root)));
        /* A `\c` that names no host must not find some other server, and a
         * relative path must not land in the developer's directory. */
        command
            .env("PGHOST", &self.cluster.root)
            .env("PGPORT", cluster::PORT.to_string())
            .current_dir(&self.cluster.root);
        for name in ["PSQLRC", "PAGER", "PSQL_PAGER", "COLUMNS", "LINES", "LANG"] {
            command.env_remove(name);
        }
        command.env("LC_ALL", "C").env("PSQL_HISTORY", "/dev/null");
        if let Some(password) = &step.password {
            command.env("PGPASSWORD", password);
        }
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|e| format!("cannot run psql: {e}"))?;
        let mut stdin = child.stdin.take().expect("psql's standard input is a pipe");
        let mut stdout = child.stdout.take().expect("psql's output is a pipe");
        let text = input.replace("@RUN@", &self.root);
        let timeout = self.options.step_timeout;
        let (printed, status) = thread::scope(|scope| {
            /* dropping the pipe is the end of psql's input */
            scope.spawn(move || {
                let _ = stdin.write_all(text.as_bytes());
            });
            let reader = scope.spawn(move || {
                let mut printed = Vec::new();
                let _ = stdout.read_to_end(&mut printed);
                printed
            });
            let begun = Instant::now();
            let status = loop {
                match child.try_wait() {
                    Ok(Some(status)) => break Ok(Some(status)),
                    Ok(None) if begun.elapsed() > timeout => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break Ok(None);
                    }
                    Ok(None) => thread::sleep(Duration::from_millis(2)),
                    Err(e) => break Err(format!("psql: {e}")),
                }
            };
            (reader.join().expect("psql reader"), status)
        });
        for line in String::from_utf8_lossy(&printed).lines() {
            out.lines.push(mask_psql(self.mask(line.to_owned())));
        }
        let Some(status) = status? else {
            out.lines.push("<psql did not end>".into());
            return Err(format!(
                "psql did not end within {} seconds",
                timeout.as_secs()
            ));
        };
        if !status.success() {
            out.lines.push(format!("<psql: {status}>"));
            out.errors.push((0, status.to_string()));
        }

        /* The block may have ended the runner's connection, or the server. */
        let begun = Instant::now();
        loop {
            match self.backends() {
                Ok(now) if now <= before => break,
                Ok(_) if begun.elapsed() > timeout => {
                    return Err("psql's connection did not close".into());
                }
                Ok(_) => thread::sleep(Duration::from_millis(2)),
                Err(_) => {
                    self.control = None;
                    break;
                }
            }
        }
        Ok(())
    }

    fn step(&mut self, step: &Step, out: &mut Output) -> Result<(), String> {
        match &step.action {
            Action::Psql { args, input, .. } => self.psql(step, args, input, out),
            Action::Statement(st) => {
                let password = step.password.as_deref();
                self.statement(&step.session, &step.user, &step.dbname, password, st, out)
            }
            Action::Pipeline {
                segments,
                asynchronous,
            } => self.pipeline(step, segments, *asynchronous, out),
            Action::Await(_) => {
                let Some(in_flight) = self.in_flight.remove(&step.session) else {
                    /* it did not wait: its answer is with the statement */
                    out.lines.push("<answered before>".into());
                    return Ok(());
                };
                let mut msgs = in_flight.msgs;
                let end = match self.sessions.get_mut(&step.session) {
                    Some(conn) => conn.finish(&mut msgs, None),
                    None => End::Closed,
                };
                self.answer(&step.session, msgs, end, &in_flight.shape, out)
            }
            Action::Cancel => {
                match self.sessions.get(&step.session) {
                    Some(conn) if self.in_flight.contains_key(&step.session) => {
                        conn.cancel(&self.cluster.root, cluster::PORT, self.options.step_timeout)
                            .map_err(|e| format!("cannot send the cancel request: {e}"))?;
                        out.lines.push("<cancel request sent>".into());
                    }
                    _ => out.lines.push("<nothing to cancel>".into()),
                }
                Ok(())
            }
            Action::Disconnect => match self.sessions.remove(&step.session) {
                Some(conn) => {
                    out.lines.push("<disconnected>".into());
                    if conn.close() {
                        Ok(())
                    } else {
                        Err(format!("session {} did not close", step.session))
                    }
                }
                None => {
                    out.lines.push("<not connected>".into());
                    Ok(())
                }
            },
            Action::Restart { mode, swap } => {
                if mode == "immediate" {
                    /* A crash: the sessions are not asked to leave first.
                     * Saying goodbye would roll their transactions back,
                     * and nothing would be in flight when the server dies. */
                    self.cluster.stop(mode)?;
                    self.in_flight.clear();
                    self.sessions.clear();
                    self.control = None;
                } else {
                    self.close_all()?;
                    self.cluster.stop(mode)?;
                }
                if *swap {
                    self.cluster.swap();
                }
                self.cluster.start()?;
                out.lines.push("<restarted>".into());
                Ok(())
            }
            Action::Snapshot => self.snapshot(script::DEFAULT_DBNAME, out),
            Action::Final => {
                self.close_all()?;
                self.snapshot(script::DEFAULT_DBNAME, out)
            }
            Action::Dump => {
                self.dumped = self.dump(script::DEFAULT_DBNAME, out)?;
                Ok(())
            }
            Action::Restore => self.restore(out),
        }
    }
}

/// Replace what follows each occurrence of `key`, as far as `part` holds,
/// by `<masked>`.
fn mask_after(line: String, key: &str, part: fn(char) -> bool) -> String {
    if !line.contains(key) {
        return line;
    }
    let mut out = String::with_capacity(line.len());
    let mut rest = line.as_str();
    while let Some(at) = rest.find(key) {
        let (before, after) = rest.split_at(at + key.len());
        out.push_str(before);
        let tail = after.trim_start_matches(part);
        if tail.len() < after.len() {
            out.push_str("<masked>");
        }
        rest = tail;
    }
    out.push_str(rest);
    out
}

/// What psql prints that the wire comparison leaves out as well: the
/// source file and line of a report (compat/EXEMPTIONS.md; the routine
/// name stays), and the process ID of the backend that sent a notification.
fn mask_psql(line: String) -> String {
    if let Some(location) = line.strip_prefix("LOCATION:  ") {
        if let Some((routine, _)) = location.rsplit_once(", ") {
            return format!("LOCATION:  {routine}, <masked>");
        }
    }
    mask_after(line, "received from server process with PID ", |c| {
        c.is_ascii_digit()
    })
}

fn run_side(
    options: &Options,
    side: &Side,
    root: &Path,
    script: &Script,
    probe: &[Statement],
) -> SideRun {
    let mut run = SideRun::default();
    let begun = Instant::now();
    let mut config = script.config.clone();
    config.extend_from_slice(side.extra_config);
    let started = Cluster::create(
        side.prefix,
        side.other_prefix,
        side.template,
        root,
        &config,
        &script.hba,
    )
    .and_then(|mut c| {
        c.start()?;
        Ok(c)
    });
    let cluster = match started {
        Ok(cluster) => cluster,
        Err(e) => {
            run.aborted = Some(e);
            run.outputs.resize_with(script.steps.len(), Output::default);
            return run;
        }
    };
    run.time.setup = begun.elapsed().as_secs_f64();
    let mut runner = Runner {
        options,
        side,
        root: cluster.root.to_string_lossy().into_owned(),
        prefixes: [side.prefix, side.other_prefix].map(|p| p.to_string_lossy().into_owned()),
        cluster,
        sessions: BTreeMap::new(),
        in_flight: BTreeMap::new(),
        control: None,
        dumped: Vec::new(),
        probe,
    };
    for (index, step) in script.steps.iter().enumerate() {
        let mut out = Output::default();
        if run.aborted.is_none() {
            let begun = Instant::now();
            let done = runner.step(step, &mut out);
            let seconds = begun.elapsed().as_secs_f64();
            out.seconds = seconds;
            match step.action {
                Action::Final | Action::Dump | Action::Restore => run.time.closing += seconds,
                _ => run.time.script += seconds,
            }
            if let Err(e) = done {
                run.aborted = Some(format!(
                    "server {} stopped at step {} ({}:{}): {e}",
                    runner.side.name,
                    index + 1,
                    step.file,
                    step.line
                ));
            }
        } else {
            out.lines.push("<not run>".into());
        }
        run.outputs.push(out);
    }
    /* Not the synchronous close: after a failure a backend may be stuck. */
    runner.sessions.clear();
    runner.control = None;
    let stopping = Instant::now();
    let stopped = runner.cluster.stop(if run.aborted.is_some() {
        "immediate"
    } else {
        "fast"
    });
    if let (Err(e), None) = (stopped, &run.aborted) {
        run.aborted = Some(format!(
            "server {} did not shut down: {e}",
            runner.side.name
        ));
    }
    run.time.stop = stopping.elapsed().as_secs_f64();
    run.alarms = runner.cluster.alarms();
    run.log = fs::read_to_string(runner.cluster.log_path()).unwrap_or_default();
    run
}

#[derive(Clone, Copy, PartialEq)]
enum Verdict {
    /// Both servers answered every step identically.
    Same,
    /// They did not.
    Different,
    /// The test or the reference run is at fault; nothing was learned
    /// about the server under test.
    Invalid,
    /// The test says it is not for the variant being run.
    Skipped,
}

struct TestResult {
    name: String,
    verdict: Verdict,
    steps: usize,
    seconds: f64,
    /// Each server's time, a then b.
    times: [SideTime; 2],
    /// Each step's place and its time on each server, for --step-timings.
    step_times: Vec<(String, f64, f64)>,
    /// The report, ready to print.
    text: String,
}

fn clip(line: &str, around: usize) -> String {
    const WIDTH: usize = 400;
    if line.len() <= WIDTH {
        return line.to_owned();
    }
    let mut start = around.saturating_sub(WIDTH / 2).min(line.len() - WIDTH);
    while !line.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = (start + WIDTH).min(line.len());
    while !line.is_char_boundary(end) {
        end += 1;
    }
    format!(
        "{}{}{}",
        if start > 0 { "... " } else { "" },
        &line[start..end],
        if end < line.len() { " ..." } else { "" }
    )
}

/// The lines of `a` and `b` as a list of edits: ' ' for a line both have,
/// '-' for one only `a` has, '+' for one only `b` has.
fn edits<'a>(a: &'a [String], b: &'a [String]) -> Vec<(char, &'a String)> {
    let head = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let tail = a[head..]
        .iter()
        .rev()
        .zip(b[head..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (mid_a, mid_b) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
    let mut out: Vec<(char, &String)> = a[..head].iter().map(|l| (' ', l)).collect();

    let (n, m) = (mid_a.len(), mid_b.len());
    if n * m <= 4_000_000 {
        /* longest common subsequence, by the textbook table */
        let mut table = vec![0u32; (n + 1) * (m + 1)];
        let at = |i: usize, j: usize| i * (m + 1) + j;
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                table[at(i, j)] = if mid_a[i] == mid_b[j] {
                    table[at(i + 1, j + 1)] + 1
                } else {
                    table[at(i + 1, j)].max(table[at(i, j + 1)])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < n && j < m {
            if mid_a[i] == mid_b[j] {
                out.push((' ', &mid_a[i]));
                i += 1;
                j += 1;
            } else if table[at(i + 1, j)] >= table[at(i, j + 1)] {
                out.push(('-', &mid_a[i]));
                i += 1;
            } else {
                out.push(('+', &mid_b[j]));
                j += 1;
            }
        }
        out.extend(mid_a[i..].iter().map(|l| ('-', l)));
        out.extend(mid_b[j..].iter().map(|l| ('+', l)));
    } else {
        out.extend(mid_a.iter().map(|l| ('-', l)));
        out.extend(mid_b.iter().map(|l| ('+', l)));
    }
    out.extend(a[a.len() - tail..].iter().map(|l| (' ', l)));
    out
}

/// What differs between two steps' lines, as a diff with a little context.
fn difference(a: &[String], b: &[String], indent: &str) -> String {
    const CONTEXT: usize = 1;
    const LIMIT: usize = 24;
    let edits = edits(a, b);
    let mut text = String::new();
    let mut shown = 0usize;
    let mut i = 0;
    while i < edits.len() {
        let run = edits[i..]
            .iter()
            .take_while(|e| (e.0 == ' ') == (edits[i].0 == ' '))
            .count();
        let block = &edits[i..i + run];
        if block[0].0 == ' ' {
            /* context: the end of the block if a change follows it, the
             * start of it if a change precedes it */
            let before = if i > 0 { CONTEXT.min(run) } else { 0 };
            let after = if i + run < edits.len() {
                CONTEXT.min(run - before)
            } else {
                0
            };
            for (_, line) in &block[..before] {
                let _ = writeln!(text, "{indent}  {}", clip(line, 0));
            }
            if run > before + after {
                let _ = writeln!(
                    text,
                    "{indent}  ... {} identical lines",
                    run - before - after
                );
            }
            for (_, line) in &block[run - after..] {
                let _ = writeln!(text, "{indent}  {}", clip(line, 0));
            }
        } else {
            /* show long lines around the place where they start to differ */
            let minus: Vec<&String> = block.iter().filter(|e| e.0 == '-').map(|e| e.1).collect();
            let plus: Vec<&String> = block.iter().filter(|e| e.0 == '+').map(|e| e.1).collect();
            let column = |k: usize| match (minus.get(k), plus.get(k)) {
                (Some(x), Some(y)) => x.bytes().zip(y.bytes()).take_while(|(p, q)| p == q).count(),
                _ => 0,
            };
            for (sign, lines) in [('-', &minus), ('+', &plus)] {
                for (k, line) in lines.iter().enumerate() {
                    if shown < LIMIT {
                        let _ = writeln!(text, "{indent}{sign} {}", clip(line, column(k)));
                    }
                    shown += 1;
                }
            }
        }
        i += run;
    }
    if shown > LIMIT {
        let _ = writeln!(
            text,
            "{indent}  ... and {} more differing lines",
            shown - LIMIT
        );
    }
    text
}

/// A statement as the transcript and the report show it.
fn describe_statement(st: &Statement) -> String {
    let mut text = st.sql.clone();
    /* a line more; the steps that directives make have no SQL */
    let mut note = |line: String| {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&line);
    };
    let binary = |binary: bool| if binary { ", binary results" } else { "" };
    let portal = |portal: &Portal| match portal {
        Portal::All => String::new(),
        Portal::Rows(rows) => format!("\n-- fetched {rows} rows at a time"),
        Portal::Named(name) => format!("\n-- bound to portal \"{name}\", not executed"),
    };
    match &st.protocol {
        Protocol::Simple => {}
        Protocol::Extended {
            params,
            binary: b,
            portal: p,
        } => note(format!(
            "-- extended protocol, parameters {params:?}{}{}",
            binary(*b),
            portal(p)
        )),
        Protocol::Prepare { name, types } if types.is_empty() => {
            note(format!("-- prepared as statement \"{name}\""))
        }
        Protocol::Prepare { name, types } => note(format!(
            "-- prepared as statement \"{name}\", parameter types {types:?}"
        )),
        Protocol::Execute {
            name,
            params,
            binary: b,
            portal: p,
        } => note(format!(
            "-- execute statement \"{name}\", parameters {params:?}{}{}",
            binary(*b),
            portal(p)
        )),
        Protocol::Close {
            portal: false,
            name,
        } => note(format!("-- close statement \"{name}\"")),
        Protocol::Close { portal: true, name } => note(format!("-- close portal \"{name}\"")),
        Protocol::Fetch { portal, rows: 0 } => note(format!("-- execute portal \"{portal}\"")),
        Protocol::Fetch { portal, rows } => note(format!(
            "-- execute portal \"{portal}\", at most {rows} rows"
        )),
    }
    if let Some(data) = &st.copy_data {
        note(format!("-- with {} bytes of COPY data", data.len()));
    }
    if st.asynchronous {
        note("-- sent without waiting for the answer".into());
    }
    text
}

/// A step as the transcript and the report show it.
fn describe(step: &Step) -> String {
    match &step.action {
        Action::Statement(st) => describe_statement(st),
        Action::Pipeline {
            segments,
            asynchronous,
        } => {
            let mut text = String::from("-- pipeline");
            for (i, segment) in segments.iter().enumerate() {
                if i > 0 {
                    text.push_str("\n-- Sync");
                }
                for (_, st) in segment {
                    text.push('\n');
                    text.push_str(&describe_statement(st));
                }
            }
            text.push_str("\n-- Sync, end of pipeline");
            if *asynchronous {
                text.push_str("\n-- sent without waiting for the answer");
            }
            text
        }
        Action::Await(of) => format!("-- the answer to step {}", of + 1),
        Action::Psql { args, input, .. } => {
            let mut text = String::from("-- psql");
            for arg in args {
                text.push(' ');
                text.push_str(arg);
            }
            text.push('\n');
            text.push_str(input.trim_end());
            text
        }
        Action::Cancel => "-- cancel request".into(),
        Action::Disconnect => "-- disconnect".into(),
        Action::Restart { mode, swap } => format!(
            "-- restart the server ({mode}){}",
            if *swap {
                ", on the other server's binaries"
            } else {
                ""
            }
        ),
        Action::Snapshot | Action::Final => "-- state probe (compat/behavior/probe.sql)".into(),
        Action::Dump => "-- pg_dump".into(),
        Action::Restore => {
            "-- the dump loaded into a new database: psql, state probe, pg_dump".into()
        }
    }
}

fn transcript(script: &Script, run: &SideRun) -> String {
    let mut text = String::new();
    for (index, (step, out)) in script.steps.iter().zip(&run.outputs).enumerate() {
        let _ = writeln!(
            text,
            "==== step {} {}:{} [{}]\n{}\n----",
            index + 1,
            step.file,
            step.line,
            step.session,
            describe(step)
        );
        for line in &out.lines {
            text.push_str(line);
            text.push('\n');
        }
        text.push('\n');
    }
    if let Some(reason) = &run.aborted {
        let _ = writeln!(text, "==== {reason}");
    }
    text
}

/// Does the reference server's answer match what the test announced?
fn announced(index: usize, steps: &[Step], outputs: &[Output]) -> Result<(), String> {
    let step = &steps[index];
    let at = |step: &Step, index: usize, line: usize| {
        format!("step {} ({}:{line})", index + 1, step.file)
    };
    /* The step that sent the statements, and the errors they raised.  The
     * answer to what was sent with `--@ async` is in two places. */
    let (sent, errors) = match &step.action {
        Action::Statement(st) if st.asynchronous => return Ok(()),
        Action::Pipeline {
            asynchronous: true, ..
        } => return Ok(()),
        Action::Statement(_) | Action::Pipeline { .. } => (index, outputs[index].errors.clone()),
        Action::Await(of) => {
            let mut errors = outputs[*of].errors.clone();
            errors.extend_from_slice(&outputs[index].errors);
            (*of, errors)
        }
        Action::Psql { fails, .. } => {
            let at = at(step, index, step.line);
            return match (fails, outputs[index].errors.first()) {
                (false, Some((_, status))) => Err(format!(
                    "{at}: psql ended with an error ({status}) on the reference server; if that is intended, put '--@ error' before '--@ psql'"
                )),
                (true, None) => Err(format!(
                    "{at} is marked '--@ error' but psql ended without one on the reference server"
                )),
                _ => Ok(()),
            };
        }
        Action::Snapshot | Action::Final | Action::Restore => {
            return match outputs[index].errors.first() {
                None => Ok(()),
                Some((_, code)) => Err(format!(
                    "{}: the state probe raised error {code} on the reference server",
                    at(step, index, step.line)
                )),
            };
        }
        _ => return Ok(()),
    };
    /* each statement, where it is, and what it should do */
    let statements: Vec<(usize, &Statement)> = match &steps[sent].action {
        Action::Statement(st) => vec![(steps[sent].line, st)],
        Action::Pipeline { segments, .. } => {
            segments.iter().flatten().map(|(l, st)| (*l, st)).collect()
        }
        _ => return Ok(()),
    };
    for (k, (line, st)) in statements.into_iter().enumerate() {
        let at = at(&steps[sent], sent, line);
        let raised = errors.iter().find(|(owner, _)| *owner == k).map(|(_, c)| c);
        match (&st.error, raised) {
            (None, None) => {}
            (None, Some(code)) => {
                return Err(format!(
                    "{at} raised error {code} on the reference server; if that is intended, put '--@ error {code}' before the statement"
                ));
            }
            (Some(_), None) => {
                return Err(format!(
                    "{at} is marked '--@ error' but succeeded on the reference server"
                ));
            }
            (Some(Some(expected)), Some(code)) if expected != code => {
                return Err(format!(
                    "{at} is marked '--@ error {expected}' but the reference server raised {code}"
                ));
            }
            (Some(_), Some(_)) => {}
        }
    }
    Ok(())
}

fn run_test(
    options: &Options,
    sides: &[Side; 2],
    work: &Path,
    index: usize,
    name: &str,
    path: &Path,
    probe: &[Statement],
) -> TestResult {
    let begun = Instant::now();
    let mut result = TestResult {
        name: name.to_owned(),
        verdict: Verdict::Invalid,
        steps: 0,
        seconds: 0.0,
        times: [SideTime::default(); 2],
        step_times: Vec::new(),
        text: String::new(),
    };
    let mut script = match script::parse(&options.suite, path, name) {
        Ok(script) => script,
        Err(e) => {
            result.text = format!("  {e}\n");
            return result;
        }
    };
    if let Some(variant) = &options.variant {
        if script.not_under.contains(variant) {
            result.verdict = Verdict::Skipped;
            return result;
        }
    }
    let last = script.steps.last().cloned();
    let mut closing = |action| {
        script.steps.push(Step {
            file: name.to_owned(),
            line: last.as_ref().map_or(1, |s| s.line),
            session: script::PROBE_SESSION.into(),
            user: script::DEFAULT_USER.into(),
            dbname: script::DEFAULT_DBNAME.into(),
            password: None,
            action,
        });
    };
    closing(Action::Final);
    if options.dump {
        closing(Action::Dump);
        if options.restore {
            closing(Action::Restore);
        }
    }
    result.steps = script.steps.len();

    let dir = work.join(format!("t{index}"));
    let side = |i: usize| run_side(options, &sides[i], &dir.join(["a", "b"][i]), &script, probe);
    let (run_a, run_b) = if !options.sides_in_turn {
        thread::scope(|scope| {
            let a = scope.spawn(|| side(0));
            let b = scope.spawn(|| side(1));
            (a.join().expect("side a"), b.join().expect("side b"))
        })
    } else if index.is_multiple_of(2) {
        /* Alternate which server goes first, so that neither is always the
         * one that meets a cold cache or a warm machine. */
        let a = side(0);
        (a, side(1))
    } else {
        let b = side(1);
        (side(0), b)
    };
    result.times = [run_a.time, run_b.time];
    if options.step_timings.is_some() {
        result.step_times = script
            .steps
            .iter()
            .zip(run_a.outputs.iter().zip(&run_b.outputs))
            .map(|(step, (a, b))| (format!("{}:{}", step.file, step.line), a.seconds, b.seconds))
            .collect();
    }

    let mut text = String::new();
    let mut invalid = Vec::new();
    if let Some(reason) = &run_a.aborted {
        invalid.push(reason.clone());
    }
    if options.marks_checked() && !script.errors_unchecked && run_a.aborted.is_none() {
        for index in 0..script.steps.len() {
            if let Err(e) = announced(index, &script.steps, &run_a.outputs) {
                invalid.push(e);
            }
        }
    }
    for line in &run_a.alarms {
        invalid.push(format!("the reference server's log says: {line}"));
    }

    let differing: Vec<usize> = (0..script.steps.len())
        .filter(|&i| run_a.outputs[i].lines != run_b.outputs[i].lines)
        .collect();
    let crashed = run_a.alarms.is_empty() && !run_b.alarms.is_empty();

    if !invalid.is_empty() {
        result.verdict = Verdict::Invalid;
        /* One mistake early in a test makes later statements fail too, so
         * the author needs to see more than the first few. */
        let limit = options.max_report.max(10);
        for reason in invalid.iter().take(limit) {
            let _ = writeln!(text, "  {reason}");
        }
        if invalid.len() > limit {
            let _ = writeln!(text, "  ... and {} more", invalid.len() - limit);
        }
    } else if differing.is_empty() && run_b.aborted.is_none() && !crashed {
        result.verdict = Verdict::Same;
    } else {
        result.verdict = Verdict::Different;
        let _ = writeln!(
            text,
            "  {} of {} steps differ",
            differing.len(),
            script.steps.len()
        );
        if let Some(reason) = &run_b.aborted {
            let _ = writeln!(text, "  {reason}");
        }
        for line in run_b.alarms.iter().take(5) {
            let _ = writeln!(text, "  server b's log says: {line}");
        }
        for &i in differing.iter().take(options.max_report) {
            let step = &script.steps[i];
            let _ = writeln!(
                text,
                "  step {}, {}:{}, session {}",
                i + 1,
                step.file,
                step.line,
                step.session
            );
            let description = describe(step);
            for line in description.lines().take(12) {
                let _ = writeln!(text, "    | {}", clip(line, 0));
            }
            if description.lines().count() > 12 {
                let _ = writeln!(text, "    | ...");
            }
            text.push_str(&difference(
                &run_a.outputs[i].lines,
                &run_b.outputs[i].lines,
                "    ",
            ));
        }
        if differing.len() > options.max_report {
            let _ = writeln!(
                text,
                "  ... and {} more steps",
                differing.len() - options.max_report
            );
        }
    }

    if result.verdict != Verdict::Same || options.keep {
        let out = options.out.join(name.trim_end_matches(".sql"));
        let written = fs::create_dir_all(&out).and_then(|()| {
            fs::write(out.join("a.out"), transcript(&script, &run_a))?;
            fs::write(out.join("b.out"), transcript(&script, &run_b))?;
            fs::write(out.join("a.server.log"), &run_a.log)?;
            fs::write(out.join("b.server.log"), &run_b.log)
        });
        match written {
            Ok(()) if result.verdict != Verdict::Same => {
                let _ = writeln!(
                    text,
                    "  full transcripts: diff {0}/a.out {0}/b.out",
                    out.display()
                );
            }
            Ok(()) => {}
            Err(e) => {
                let _ = writeln!(text, "  cannot write {}: {e}", out.display());
            }
        }
    }
    if !options.keep {
        let _ = fs::remove_dir_all(&dir);
    }
    result.text = text;
    result.seconds = begun.elapsed().as_secs_f64();
    result
}

/// The tests under `dir`, as (name relative to the tests directory, path).
fn discover(dir: &Path, relative: &str, found: &mut Vec<(String, PathBuf)>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let file_name = entry.file_name().to_string_lossy().into_owned();
        let name = if relative.is_empty() {
            file_name.clone()
        } else {
            format!("{relative}/{file_name}")
        };
        let path = entry.path();
        if path.is_dir() {
            discover(&path, &name, found)?;
        } else if file_name.ends_with(".sql") {
            found.push((name, path));
        }
    }
    Ok(())
}

/// Does a name given on the command line select this test?  It may be the
/// test, with or without `.sql`, or a directory above it.
fn selected(name: &str, wanted: &[String]) -> bool {
    wanted.is_empty()
        || wanted.iter().any(|w| {
            let w = w.trim_start_matches("tests/").trim_end_matches('/');
            name == w
                || name.strip_suffix(".sql") == Some(w)
                || name
                    .strip_prefix(w)
                    .is_some_and(|rest| rest.starts_with('/'))
        })
}

fn server_version(prefix: &Path) -> String {
    cluster::command(&prefix.join("bin/postgres"))
        .arg("--version")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_default()
}

/// Run the suite.  Ok(true) if every test ran and showed no difference.
pub fn run(options: &Options) -> Result<bool, String> {
    let begun = Instant::now();
    let mut tests = Vec::new();
    discover(&options.suite.join("tests"), "", &mut tests)?;
    tests.sort();
    tests.retain(|(name, _)| selected(name, &options.tests));
    if tests.is_empty() {
        return Err("no tests selected".into());
    }

    let probe_path = options.suite.join("probe.sql");
    let probe: Vec<Statement> = script::parse(&options.suite, &probe_path, "probe.sql")?
        .steps
        .into_iter()
        .filter_map(|step| match step.action {
            Action::Statement(st) => Some(st),
            _ => None,
        })
        .collect();

    /* The work directory holds Unix sockets, whose paths are limited to
     * about 100 bytes, and its name is masked in the output, so it has to
     * be spelled the way the server spells it. */
    let work = match &options.work {
        Some(dir) => dir.clone(),
        None => std::env::temp_dir().join(format!("oxb.{}", std::process::id())),
    };
    fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    let work = fs::canonicalize(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    if work.as_os_str().len() > 70 {
        return Err(format!(
            "work directory path is too long for a Unix socket: {}",
            work.display()
        ));
    }
    let _ = fs::remove_dir_all(&options.out);

    println!(
        "a = {} ({})",
        options.a.display(),
        server_version(&options.a)
    );
    println!(
        "b = {} ({})",
        options.b.display(),
        server_version(&options.b)
    );

    if !options.conf.is_empty() || !options.initdb.is_empty() {
        println!(
            "both with: {}",
            options
                .conf
                .iter()
                .chain(&options.initdb)
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join("; ")
        );
    }

    let templates = [work.join("template-a"), work.join("template-b")];
    let (made_a, made_b) = thread::scope(|scope| {
        let a = scope.spawn(|| cluster::make_template(&options.a, &templates[0], &options.initdb));
        let b = scope.spawn(|| cluster::make_template(&options.b, &templates[1], &options.initdb));
        (a.join().expect("initdb a"), b.join().expect("initdb b"))
    });
    made_a.map_err(|e| format!("server a: {e}"))?;
    made_b.map_err(|e| format!("server b: {e}"))?;
    let mut config_b = options.conf.clone();
    config_b.extend_from_slice(&options.conf_b);
    let sides = [
        Side {
            name: 'a',
            prefix: &options.a,
            other_prefix: &options.b,
            template: &templates[0],
            extra_config: &options.conf,
        },
        Side {
            name: 'b',
            prefix: &options.b,
            other_prefix: &options.a,
            template: &templates[1],
            extra_config: &config_b,
        },
    ];

    let mut timings = match &options.timings {
        Some(path) => {
            let mut file =
                fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
            let _ = writeln!(file, "test\tside\tsetup\tscript\tclosing\tstop\ttotal");
            Some(file)
        }
        None => None,
    };

    let mut step_timings = match &options.step_timings {
        Some(path) => {
            let mut file =
                fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
            let _ = writeln!(file, "test\tstep\tplace\ta\tb");
            Some(file)
        }
        None => None,
    };

    let width = tests.iter().map(|(name, _)| name.len()).max().unwrap_or(0);
    let next = AtomicUsize::new(0);
    let (sender, receiver) = mpsc::channel::<TestResult>();
    let mut counts = [0usize; 4];
    let mut steps = 0usize;
    thread::scope(|scope| {
        for _ in 0..options.jobs.min(tests.len()) {
            let sender = sender.clone();
            let (tests, sides, work, probe, next) = (&tests, &sides, &work, &probe, &next);
            scope.spawn(move || {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some((name, path)) = tests.get(index) else {
                        break;
                    };
                    let result = run_test(options, sides, work, index, name, path, probe);
                    if sender.send(result).is_err() {
                        break;
                    }
                }
            });
        }
        drop(sender);
        for result in receiver {
            let label = match result.verdict {
                Verdict::Same => "ok",
                Verdict::Different => "DIFFERENT",
                Verdict::Invalid => "INVALID",
                Verdict::Skipped => "skipped",
            };
            println!(
                "{label:<9} {:<width$}  {:>5} steps {:>6.1}s",
                result.name, result.steps, result.seconds
            );
            print!("{}", result.text);
            if let Some(file) = &mut timings {
                if result.verdict != Verdict::Skipped {
                    for (name, t) in ["a", "b"].iter().zip(result.times) {
                        let _ = writeln!(
                            file,
                            "{}\t{name}\t{:.4}\t{:.4}\t{:.4}\t{:.4}\t{:.4}",
                            result.name,
                            t.setup,
                            t.script,
                            t.closing,
                            t.stop,
                            t.setup + t.script + t.closing + t.stop
                        );
                    }
                }
            }
            if let Some(file) = &mut step_timings {
                for (i, (place, a, b)) in result.step_times.iter().enumerate() {
                    let _ = writeln!(file, "{}\t{}\t{place}\t{a:.6}\t{b:.6}", result.name, i + 1);
                }
            }
            counts[result.verdict as usize] += 1;
            steps += result.steps;
        }
    });

    if !options.keep {
        let _ = fs::remove_dir_all(&work);
    } else {
        println!("work directory kept: {}", work.display());
    }
    println!(
        "behavior: {} tests, {steps} steps: {} identical, {} different, {} invalid{} ({:.1}s)",
        tests.len(),
        counts[Verdict::Same as usize],
        counts[Verdict::Different as usize],
        counts[Verdict::Invalid as usize],
        match counts[Verdict::Skipped as usize] {
            0 => String::new(),
            n => format!(", {n} skipped"),
        },
        begun.elapsed().as_secs_f64()
    );
    Ok(counts[Verdict::Different as usize] == 0 && counts[Verdict::Invalid as usize] == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &[&str]) -> Vec<String> {
        text.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn difference_shows_only_what_differs() {
        let a = lines(&["h1", "h2", "h3", "x", "t1"]);
        let b = lines(&["h1", "h2", "h3", "y", "z", "t1"]);
        assert_eq!(
            difference(&a, &b, ""),
            "  ... 2 identical lines\n  h3\n- x\n+ y\n+ z\n  t1\n"
        );
        let a = lines(&["1", "2", "3", "4", "5", "6", "7"]);
        let b = lines(&["1", "two", "3", "4", "5", "6", "seven", "8"]);
        assert_eq!(
            difference(&a, &b, ""),
            "  1\n- 2\n+ two\n  3\n  ... 2 identical lines\n  6\n- 7\n+ seven\n+ 8\n"
        );
    }

    #[test]
    fn masking() {
        assert_eq!(
            mask_psql("LOCATION:  exec_stmt_raise, pl_exec.c:3911".into()),
            "LOCATION:  exec_stmt_raise, <masked>"
        );
        assert_eq!(
            mask_psql(
                "Asynchronous notification \"a, b\" received from server process with PID 4711."
                    .into()
            ),
            "Asynchronous notification \"a, b\" received from server process with PID <masked>."
        );
        assert_eq!(mask_psql(" LOCATION:  x, y".into()), " LOCATION:  x, y");
        assert_eq!(
            mask_after(
                "x {pg_attver=24963768,n_distinct=5} {pg_attver=0/17CE9B8}".into(),
                "pg_attver=",
                |c| c.is_ascii_hexdigit() || c == '/'
            ),
            "x {pg_attver=<masked>,n_distinct=5} {pg_attver=<masked>}"
        );
        assert_eq!(
            mask_after(
                "Process 123 waits; blocked by process 45. Process ids".into(),
                "rocess ",
                |c| c.is_ascii_digit()
            ),
            "Process <masked> waits; blocked by process <masked>. Process ids"
        );
    }

    #[test]
    fn pipeline_answers_are_attributed() {
        let st = |protocol| Statement {
            sql: "x".into(),
            copy_data: None,
            protocol,
            unordered: false,
            error: None,
            asynchronous: false,
        };
        let extended = || Protocol::Extended {
            params: vec![],
            binary: false,
            portal: Portal::All,
        };
        let close = Protocol::Close {
            portal: false,
            name: "q".into(),
        };
        let segments = vec![
            vec![(1, st(extended())), (2, st(close)), (3, st(extended()))],
            vec![(4, st(extended()))],
        ];
        /* the third statement fails; the fourth is answered, and then
         * the commit at the second Sync fails */
        let msgs: Vec<client::Msg> = b"1tT2TDDC31tn2nEZ1tT2TDCEZ"
            .iter()
            .map(|&kind| client::Msg {
                kind,
                payload: Vec::new(),
            })
            .collect();
        let owners = Shape::pipeline(&segments).owners(&msgs);
        let expected: Vec<usize> = [vec![0; 8], vec![1], vec![2; 7], vec![3; 9]].concat();
        assert_eq!(owners, expected);
        assert_eq!(Shape::single(false).owners(&msgs), vec![0; msgs.len()]);
    }

    #[test]
    fn selection() {
        let all: [String; 0] = [];
        assert!(selected("shop/orders.sql", &all));
        for wanted in [
            "shop",
            "shop/",
            "shop/orders",
            "shop/orders.sql",
            "tests/shop",
        ] {
            assert!(
                selected("shop/orders.sql", &[wanted.to_owned()]),
                "{wanted}"
            );
        }
        assert!(!selected("shop/orders.sql", &["sho".to_owned()]));
    }
}
