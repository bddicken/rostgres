//! src/timezone: the time zone library's backend files.
//!
//! One module per ported C file, with the same base name.  The first crate
//! outside src/backend: the directory's C is linked into the backend
//! (timezone_sources in src/timezone/meson.build, added to postgres in
//! src/backend/meson.build), so its ports are part of the backend's
//! static library.  localtime.c is ported too; its C file stays for initdb,
//! which compiles it (port/DECISIONS.md, 3).  zic.c is a program of its own.

#![no_std]

pub mod localtime;
pub mod pgtz;
pub mod strftime;
