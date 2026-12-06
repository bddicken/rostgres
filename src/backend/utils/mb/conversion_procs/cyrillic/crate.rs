//! The loadable module `cyrillic` (KOI8R, WIN1251, WIN866 and ISO_8859_5), ported
//! from C.
//!
//! A static library that Meson links into the module `cyrillic`, with the
//! exports listed in exports.txt (port/RULES.md, section 12).

#![no_std]

pg_sys::pg_panic_handler!();

pub mod cyrillic;
