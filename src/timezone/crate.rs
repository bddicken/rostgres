//! src/timezone: the time zone library's backend files.
//!
//! One module per ported C file, with the same base name.  The first crate
//! outside src/backend: the directory's C is linked into the backend
//! (timezone_sources in src/timezone/meson.build, added to postgres in
//! src/backend/meson.build), so its ports are part of the backend's
//! static library.  localtime.c stays C for now (initdb compiles it too),
//! and zic.c is a program of its own.

#![no_std]

pub mod pgtz;
pub mod strftime;
