//! The loadable module `utf8_and_iso8859_1` (ISO8859_1 <--> UTF8), ported
//! from C.
//!
//! A static library that Meson links into the module `utf8_and_iso8859_1`, with the
//! exports listed in exports.txt (port/RULES.md, section 12).

#![no_std]

pg_sys::pg_panic_handler!();

pub mod utf8_and_iso8859_1;
