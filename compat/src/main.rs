//! compat: differential compatibility testing for Oxigres.
//!
//! The same client workload is run against two servers, the oracle (a
//! pristine PostgreSQL build) and the subject (this tree).  Each run goes
//! through a recording proxy that writes down every protocol message.  The
//! two recordings must be identical apart from a short, explicit list of
//! masked fields (see trace.rs and compat/EXEMPTIONS.md).
//!
//! Subcommands:
//!
//!   compat proxy --listen DIR --server DIR --port N --out DIR [--mask STR]...
//!       Accept client connections on the Unix socket DIR/.s.PGSQL.N, relay
//!       them to the server listening on the socket of the same name in the
//!       server DIR, and record the traffic under the out DIR.  Runs until a
//!       file named "stop" appears in the out DIR and no connection is open.
//!
//!   compat compare DIR_A DIR_B [--volatile FILE] [--max-report N]
//!       Compare two recordings.  Exit status 0 if identical, 1 if not.
//!       Message positions listed in FILE are not compared.
//!
//!   compat calibrate FILE DIR DIR [DIR...]
//!       The DIRs are recordings of the same workload against the same
//!       server.  Every message position at which they differ is something
//!       that varies from run to run; add those positions to FILE.

mod compare;
mod proxy;
mod trace;

use std::process::ExitCode;

fn usage() -> ExitCode {
    eprintln!(
        "usage:\n  compat proxy --listen DIR --server DIR --port N --out DIR [--mask STR]...\n  compat compare DIR_A DIR_B [--volatile FILE] [--max-report N]\n  compat calibrate FILE DIR DIR [DIR...]"
    );
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = args.first() else {
        return usage();
    };

    match command.as_str() {
        "proxy" => {
            let mut listen = None;
            let mut server = None;
            let mut port = None;
            let mut out = None;
            let mut masks = Vec::new();
            let mut it = args[1..].iter();
            while let Some(flag) = it.next() {
                let Some(value) = it.next() else {
                    return usage();
                };
                match flag.as_str() {
                    "--listen" => listen = Some(value.clone()),
                    "--server" => server = Some(value.clone()),
                    "--port" => port = value.parse::<u16>().ok(),
                    "--out" => out = Some(value.clone()),
                    "--mask" => masks.push(value.clone()),
                    _ => return usage(),
                }
            }
            let (Some(listen), Some(server), Some(port), Some(out)) = (listen, server, port, out)
            else {
                return usage();
            };
            match proxy::run(&listen, &server, port, &out, masks) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("compat proxy: {e}");
                    ExitCode::from(2)
                }
            }
        }
        "compare" => {
            let mut dirs = Vec::new();
            let mut max_report = 20usize;
            let mut volatile = compare::Volatile::new();
            let mut it = args[1..].iter();
            while let Some(arg) = it.next() {
                if arg == "--max-report" {
                    match it.next().and_then(|v| v.parse().ok()) {
                        Some(n) => max_report = n,
                        None => return usage(),
                    }
                } else if arg == "--volatile" {
                    let Some(path) = it.next() else {
                        return usage();
                    };
                    match compare::read_volatile(path) {
                        Ok(set) => volatile = set,
                        Err(e) => {
                            eprintln!("compat compare: {e}");
                            return ExitCode::from(2);
                        }
                    }
                } else {
                    dirs.push(arg.clone());
                }
            }
            if dirs.len() != 2 {
                return usage();
            }
            match compare::run(&dirs[0], &dirs[1], &volatile, max_report) {
                Ok(true) => ExitCode::SUCCESS,
                Ok(false) => ExitCode::from(1),
                Err(e) => {
                    eprintln!("compat compare: {e}");
                    ExitCode::from(2)
                }
            }
        }
        "calibrate" => {
            /* compat calibrate FILE DIR DIR [DIR...] */
            if args.len() < 4 {
                return usage();
            }
            let file = &args[1];
            let result = (|| {
                let mut volatile = if std::path::Path::new(file).exists() {
                    compare::read_volatile(file)?
                } else {
                    compare::Volatile::new()
                };
                let added = compare::calibrate(&args[2..], &mut volatile)?;
                compare::write_volatile(file, &volatile)?;
                Ok::<_, std::io::Error>((added, volatile.len()))
            })();
            match result {
                Ok((added, total)) => {
                    println!("{file}: {added} positions added, {total} in total");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("compat calibrate: {e}");
                    ExitCode::from(2)
                }
            }
        }
        _ => usage(),
    }
}
