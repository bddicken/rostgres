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

pub mod encnames;
pub mod jsonapi;
pub mod parse_manifest;
pub mod percentrepl;
pub mod saslprep;
pub mod wchar;
