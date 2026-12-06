//! The loadable module `latin2_and_win1250` (LATIN2 and WIN1250), ported
//! from C.
//!
//! A static library that Meson links into the module `latin2_and_win1250`,
//! with the exports listed in exports.txt (port/RULES.md, section 12).

#![no_std]

pg_sys::pg_panic_handler!();

pub mod latin2_and_win1250;
