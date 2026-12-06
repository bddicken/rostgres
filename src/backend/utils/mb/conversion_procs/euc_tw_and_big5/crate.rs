//! The loadable module `euc_tw_and_big5` (EUC_TW and BIG5), ported from C.
//!
//! A static library that Meson links into the module `euc_tw_and_big5`, with the
//! exports listed in exports.txt (port/RULES.md, section 12).

#![no_std]

pg_sys::pg_panic_handler!();

pub mod big5;
pub mod euc_tw_and_big5;
