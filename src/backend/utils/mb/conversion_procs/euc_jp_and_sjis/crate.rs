//! The loadable module `euc_jp_and_sjis` (EUC_JP and SJIS), ported from C.
//!
//! A static library that Meson links into the module `euc_jp_and_sjis`, with the
//! exports listed in exports.txt (port/RULES.md, section 12).

#![no_std]

pg_sys::pg_panic_handler!();

pub mod euc_jp_and_sjis;
