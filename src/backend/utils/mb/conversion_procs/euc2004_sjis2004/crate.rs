//! The loadable module `euc2004_sjis2004` (EUC_JIS_2004, SHIFT_JIS_2004), ported
//! from C.
//!
//! A static library that Meson links into the module `euc2004_sjis2004`, with the
//! exports listed in exports.txt (port/RULES.md, section 12).

#![no_std]

pg_sys::pg_panic_handler!();

pub mod euc2004_sjis2004;
