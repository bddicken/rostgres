//! src/common: the server's build of the code it shares with frontend
//! programs.
//!
//! One module per ported C file, with the same base name.  Meson compiles
//! each C file of this directory three times: for the server
//! (libpgcommon_srv), for frontend programs (libpgcommon) and for shared
//! libraries (libpgcommon_shlib).  A ported file's C stays in the tree and
//! is still compiled for the two frontend variants; the server variant
//! leaves it out (common_sources_rust in src/common/meson.build) and links
//! this crate's port instead (port/DECISIONS.md, 3; port/shared-c.tsv).
//! The Rust is the server's side of each `#ifdef FRONTEND`.

#![no_std]

pub mod base64;
pub mod binaryheap;
pub mod blkreftable;
pub mod checksum_helper;
pub mod compression;
pub mod controldata_utils;
pub mod d2s;
pub mod encnames;
pub mod f2s;
pub mod file_perm;
pub mod file_utils;
pub mod hashfn;
pub mod instr_time;
pub mod jsonapi;
pub mod keywords;
pub mod kwlookup;
pub mod md5_common;
pub mod parse_manifest;
pub mod percentrepl;
pub mod pg_get_line;
pub mod pg_lzcompress;
pub mod pg_prng;
pub mod pgfnames;
pub mod psprintf;
pub mod relpath;
pub mod rmtree;
pub mod saslprep;
pub mod string;
pub mod stringinfo;
pub mod unicode_case;
pub mod unicode_category;
pub mod unicode_norm;
pub mod wchar;

// Twins of the private headers that d2s.c and f2s.c include from this
// directory ("ryu_common.h", "d2s_intrinsics.h"); added by c4.
mod d2s_intrinsics;
mod ryu_common;
