//! The loadable module `utf8_and_cyrillic` (UTF8 and Cyrillic), ported from C.
//!
//! A static library that Meson links into the module `utf8_and_cyrillic`, with the
//! exports listed in exports.txt (port/RULES.md, section 12).

#![no_std]

pg_sys::pg_panic_handler!();

pub mod utf8_and_cyrillic;
