//! Database clusters for the tests: one per test and per server, each a
//! copy of a template that `initdb` made once.
//!
//! A cluster of its own makes a test hermetic.  Object IDs, transaction IDs
//! and the physical placement of rows depend only on the statements of that
//! one test, so they can be compared between the two servers; tests can run
//! in parallel; and a test may restart or crash its server.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

/// Every cluster listens on this port number.  It is only part of the name
/// of the Unix socket, and each cluster has its own socket directory.
pub const PORT: u16 = 5432;

/// Settings that every test cluster gets.  Anything that would make two runs
/// of the same statements differ is pinned here.
const BASE_CONFIG: &str = "
# compat behavior suite
listen_addresses = ''
fsync = off
# Vacuum and analyze must happen where the test says, not when a timer does.
autovacuum = off
# initdb picks these two by probing; say them outright.
max_connections = 40
shared_buffers = 128MB
# initdb takes these from the machine.
timezone = 'UTC'
log_timezone = 'UTC'
datestyle = 'iso, mdy'
log_line_prefix = '%m [%p] %q%a '
";

/// Client and server programs must not pick up the developer's settings.
const ENVIRONMENT: &[&str] = &[
    "PGHOST",
    "PGPORT",
    "PGUSER",
    "PGDATABASE",
    "PGPASSWORD",
    "PGSERVICE",
    "PGOPTIONS",
    "PGTZ",
    "PGDATESTYLE",
    "PGCLIENTENCODING",
    "PGAPPNAME",
    "PGDATA",
    "PGSSLMODE",
];

pub fn command(program: &Path) -> Command {
    let mut command = Command::new(program);
    for name in ENVIRONMENT {
        command.env_remove(name);
    }
    command.stdin(Stdio::null());
    command
}

fn run(mut command: Command, what: &str) -> Result<(), String> {
    let output = command
        .output()
        .map_err(|e| format!("{what}: cannot run {:?}: {e}", command.get_program()))?;
    if output.status.success() {
        return Ok(());
    }
    Err(format!(
        "{what} failed ({}):\n{}{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    ))
}

fn append(path: &Path, text: &str) -> Result<(), String> {
    OpenOptions::new()
        .append(true)
        .open(path)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// Make the template data directory for the server installed at `prefix`.
/// `extra` are further arguments for `initdb`, from a variant.
pub fn make_template(prefix: &Path, dir: &Path, extra: &[String]) -> Result<(), String> {
    let mut initdb = command(&prefix.join("bin/initdb"));
    initdb.arg("-D").arg(dir).args([
        "--username=postgres",
        "--auth=trust",
        "--encoding=UTF8",
        "--locale=C",
        "--lc-messages=C",
        "--no-sync",
        "--no-instructions",
    ]);
    initdb.args(extra);
    run(initdb, "initdb")?;
    append(&dir.join("postgresql.conf"), BASE_CONFIG)
}

pub struct Cluster {
    /// Holds the data directory (`data`), the socket and the server log.
    /// In test input and output it is spelled `@RUN@`.
    pub root: PathBuf,
    prefix: PathBuf,
    /// The other server's install prefix; see `swap`.
    other: PathBuf,
    child: Option<Child>,
}

impl Cluster {
    /// Copy the template to `root/data` and add the test's settings and
    /// pg_hba.conf lines.
    pub fn create(
        prefix: &Path,
        other: &Path,
        template: &Path,
        root: &Path,
        config: &[String],
        hba: &[String],
    ) -> Result<Cluster, String> {
        fs::create_dir_all(root).map_err(|e| format!("{}: {e}", root.display()))?;
        let data = root.join("data");
        /* A copy-on-write clone where the file system has them. */
        let fast = if cfg!(target_os = "macos") {
            "-Rc"
        } else {
            "--reflink=auto"
        };
        let copy = |flag: &str| {
            let mut cp = command(Path::new("cp"));
            cp.arg("-R").arg(flag).arg(template).arg(&data);
            run(cp, "copying the template cluster")
        };
        if copy(fast).is_err() {
            let _ = fs::remove_dir_all(&data);
            copy("-R")?;
        }
        let mut text = format!("unix_socket_directories = '{}'\n", root.display());
        for line in config {
            text.push_str(line);
            text.push('\n');
        }
        append(&data.join("postgresql.conf"), &text)?;
        if !hba.is_empty() {
            /* The test's lines go first, so that they are the ones that
             * match; but first of all one for the runner's own connections
             * (the state probe, pg_dump), whatever the test's say. */
            let path = data.join("pg_hba.conf");
            let initdb =
                fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let mut text = String::from(
                "# compat behavior suite: the runner's own line, then the test's (--@ hba)\nlocal all postgres trust\n",
            );
            for line in hba {
                text.push_str(line);
                text.push('\n');
            }
            text.push_str(&initdb);
            fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        Ok(Cluster {
            root: root.to_owned(),
            prefix: prefix.to_owned(),
            other: other.to_owned(),
            child: None,
        })
    }

    /// From the next start on, run the other server's programs on this data
    /// directory.  The server must be stopped.
    pub fn swap(&mut self) {
        std::mem::swap(&mut self.prefix, &mut self.other);
    }

    pub fn log_path(&self) -> PathBuf {
        self.root.join("server.log")
    }

    fn log_tail(&self) -> String {
        let text = fs::read_to_string(self.log_path()).unwrap_or_default();
        let lines: Vec<&str> = text.lines().collect();
        lines[lines.len().saturating_sub(15)..].join("\n")
    }

    /// Lines of the server log that report a crash or a failed assertion.
    pub fn alarms(&self) -> Vec<String> {
        fs::read_to_string(self.log_path())
            .unwrap_or_default()
            .lines()
            .filter(|l| {
                l.contains("TRAP: ")
                    || l.contains("PANIC: ")
                    || l.contains("was terminated by signal")
            })
            .map(str::to_owned)
            .collect()
    }

    /// Start the server and wait until it accepts connections.
    pub fn start(&mut self) -> Result<(), String> {
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.log_path())
            .map_err(|e| format!("{}: {e}", self.log_path().display()))?;
        let log2: File = log.try_clone().map_err(|e| e.to_string())?;
        let data = self.root.join("data");
        let mut postgres = command(&self.prefix.join("bin/postgres"));
        postgres.arg("-D").arg(&data).stdout(log).stderr(log2);
        let mut child = postgres
            .spawn()
            .map_err(|e| format!("cannot start {:?}: {e}", postgres.get_program()))?;

        /* What pg_ctl does: postmaster.pid says when the server is ready. */
        let pid = child.id().to_string();
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            if let Ok(text) = fs::read_to_string(data.join("postmaster.pid")) {
                let lines: Vec<&str> = text.lines().collect();
                if lines.first().map(|l| l.trim()) == Some(pid.as_str())
                    && lines.get(7).map(|l| l.trim()) == Some("ready")
                {
                    break;
                }
            }
            if let Ok(Some(status)) = child.try_wait() {
                return Err(format!(
                    "the server did not start ({status}):\n{}",
                    self.log_tail()
                ));
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "the server was not ready after two minutes:\n{}",
                    self.log_tail()
                ));
            }
            sleep(Duration::from_millis(10));
        }
        self.child = Some(child);
        Ok(())
    }

    /// Stop the server: `smart`, `fast` or `immediate`, as for pg_ctl.
    pub fn stop(&mut self, mode: &str) -> Result<(), String> {
        let Some(mut child) = self.child.take() else {
            return Ok(());
        };
        let mut pg_ctl = command(&self.prefix.join("bin/pg_ctl"));
        pg_ctl
            .arg("-D")
            .arg(self.root.join("data"))
            .args(["-m", mode, "-w", "-t", "120", "stop"]);
        let stopped = run(pg_ctl, "pg_ctl stop");
        if stopped.is_err() {
            let _ = child.kill();
        }
        let _ = child.wait();
        stopped
    }
}

impl Drop for Cluster {
    fn drop(&mut self) {
        let _ = self.stop("immediate");
    }
}
