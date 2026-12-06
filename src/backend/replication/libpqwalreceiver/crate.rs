//! The loadable module `libpqwalreceiver` (the libpq side of the
//! walreceiver, of logical replication workers and of slot
//! synchronization), ported from C.
//!
//! A static library that Meson links into the module `libpqwalreceiver`,
//! with libpq, and with the exports listed in exports.txt (port/RULES.md,
//! section 12).  libpq's declarations are pg_sys::libpq_fe's.  The static
//! inline functions of libpq/libpq-be-fe.h and libpq/libpq-be-fe-helpers.h,
//! and the macro of pqexpbuffer.h the file uses, have their twins here,
//! under include/, at the paths of their headers: they call libpq, which
//! only a module links, and in C each module that includes the headers
//! gets its own copy of them.

#![no_std]

pg_sys::pg_panic_handler!();

/// The unwinding "personality" routine, as src/backend/crate.rs defines it:
/// what the module keeps of the precompiled core library (the panic
/// functions that Rust's checks call) refers to it, and it must be the
/// module's own (port/RULES.md, section 12, "The Rust runtime in a
/// module").  exports.txt does not list it; it is never called; where
/// nothing refers to it, the linker drops it.
#[unsafe(no_mangle)]
pub extern "C" fn rust_eh_personality() {}

mod include {
    pub mod libpq {
        /* libpq/libpq-be-fe.h */
        pub mod libpq_be_fe;
        /* libpq/libpq-be-fe-helpers.h */
        pub mod libpq_be_fe_helpers;
    }
    /* pqexpbuffer.h (src/interfaces/libpq) */
    pub mod pqexpbuffer;
}

pub mod libpqwalreceiver;
