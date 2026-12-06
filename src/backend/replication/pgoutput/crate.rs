//! The loadable module `pgoutput` (the logical replication output plugin), ported from C.
//!
//! A static library that Meson links into the module `pgoutput`, with the
//! exports listed in exports.txt (port/RULES.md, section 12).

#![no_std]

pg_sys::pg_panic_handler!();

pub mod pgoutput;

/// The unwinding "personality" routine (port/RULES.md, section 12).
///
/// Nothing unwinds (every profile sets panic = "abort"), but the precompiled
/// core library was built with unwinding enabled, and on Linux the core code
/// that a cassert build keeps in this module (the panic path of the debug
/// checks in inlined pg_sys code) refers to this symbol from its unwind
/// tables.  Without a definition here it would be left for the server to
/// resolve, and only this tree's postgres defines it.  It is never called;
/// the export list hides it.
#[unsafe(no_mangle)]
pub extern "C" fn rust_eh_personality() {}
