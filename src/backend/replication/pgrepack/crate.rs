//! The loadable module `pgrepack` (the logical decoding output plugin of
//! REPACK (CONCURRENTLY)), ported from C.
//!
//! A static library that Meson links into the module `pgrepack`, with the
//! exports listed in exports.txt (port/RULES.md, section 12).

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

pub mod pgrepack;
