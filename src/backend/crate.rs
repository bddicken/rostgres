//! The Rust half of the postgres binary.
//!
//! This crate has no code of its own beyond the panic handler.  It exists to
//! pull every ported subsystem crate into one static library, which
//! src/backend/meson.build links into `postgres` in full, so each
//! `#[no_mangle]` function takes the place of the C function it replaces.
//!
//! Adding a subsystem: create its crate next to the C (Cargo.toml plus
//! crate.rs), add it to the workspace in the top-level Cargo.toml, and add a
//! dependency and an `extern crate` line here.

#![no_std]

extern crate be_access_brin;
extern crate be_access_common;
extern crate be_access_gin;
extern crate be_access_gist;
extern crate be_access_hash;
extern crate be_access_heap;
extern crate be_access_index;
extern crate be_access_nbtree;
extern crate be_access_rmgrdesc;
extern crate be_access_sequence;
extern crate be_access_spgist;
extern crate be_access_table;
extern crate be_access_tablesample;
extern crate be_access_transam;
extern crate be_archive;
extern crate be_backup;
extern crate be_bootstrap;
extern crate be_catalog;
extern crate be_commands;
extern crate be_executor;
extern crate be_foreign;
extern crate be_jit;
extern crate be_lib;
extern crate be_libpq;
extern crate be_main;
extern crate be_nodes;
extern crate be_optimizer_geqo;
extern crate be_optimizer_path;
extern crate be_optimizer_plan;
extern crate be_optimizer_prep;
extern crate be_optimizer_util;
extern crate be_parser;
extern crate be_partitioning;
extern crate be_port;
extern crate be_postmaster;
extern crate be_regex;
extern crate be_replication;
extern crate be_replication_logical;
extern crate be_rewrite;
extern crate be_statistics;
extern crate be_storage_aio;
extern crate be_storage_buffer;
extern crate be_storage_file;
extern crate be_storage_freespace;
extern crate be_storage_ipc;
extern crate be_storage_large_object;
extern crate be_storage_lmgr;
extern crate be_storage_page;
extern crate be_storage_smgr;
extern crate be_storage_sync;
extern crate be_tcop;
extern crate be_timezone;
extern crate be_tsearch;
extern crate be_utils_activity;
extern crate be_utils_adt;
extern crate be_utils_cache;
extern crate be_utils_error;
extern crate be_utils_fmgr;
extern crate be_utils_hash;
extern crate be_utils_init;
extern crate be_utils_mb;
extern crate be_utils_misc;
extern crate be_utils_mmgr;
extern crate be_utils_resowner;
extern crate be_utils_sort;
extern crate be_utils_time;

use core::ffi::{c_char, c_int};
use core::fmt::Write;
use core::panic::PanicInfo;

use pg_sys::libc::{abort, getpid};
use pg_sys::write_stderr;

/// A fixed-size, always NUL-terminated buffer to format into.  Output that
/// does not fit is truncated.  Allocating is not an option here.
struct CBuf<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> CBuf<N> {
    fn new() -> Self {
        CBuf {
            buf: [0; N],
            len: 0,
        }
    }

    fn as_ptr(&self) -> *const c_char {
        self.buf.as_ptr().cast()
    }
}

impl<const N: usize> Write for CBuf<N> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for &b in s.as_bytes() {
            if self.len + 1 >= N {
                break;
            }
            /* a NUL inside the message would end it early; show it instead */
            self.buf[self.len] = if b == 0 { b'?' } else { b };
            self.len += 1;
        }
        Ok(())
    }
}

/// A Rust panic in the backend is handled like a failed Assert: report it on
/// stderr in the format ExceptionalCondition() uses and abort, which makes
/// the postmaster restart the cluster.
///
/// Panics must never unwind.  Frames between here and the nearest PG_TRY are
/// a mix of C and Rust, and error recovery is done with longjmp().
#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    let mut message = CBuf::<512>::new();
    let _ = write!(message, "{}", info.message());

    let mut file = CBuf::<256>::new();
    let mut line: c_int = 0;
    if let Some(location) = info.location() {
        let _ = file.write_str(location.file());
        line = location.line() as c_int;
    }

    unsafe {
        write_stderr(
            c"TRAP: Rust panic: \"%s\", File: \"%s\", Line: %d, PID: %d\n".as_ptr(),
            message.as_ptr(),
            file.as_ptr(),
            line,
            getpid(),
        );
        abort()
    }
}

/// The unwinding "personality" routine.
///
/// Nothing in the backend unwinds (every profile sets panic = "abort"), but
/// the precompiled core library was built with unwinding enabled and its
/// object files carry a reference to this symbol.  A normal Rust program
/// gets it from std.  This library has no std, and because it is linked into
/// postgres in whole, the reference has to resolve.  It is never called.
#[unsafe(no_mangle)]
pub extern "C" fn rust_eh_personality() {}
