//! Twins of the macros in src/include/regex/regex.h.
//!
//! regex.h first includes the system's <regex.h> (except on Windows), then
//! `#undef`s every `REG_*` name and defines it again with Postgres's value.
//! Bindgen keeps the first definition of a macro it sees and drops later
//! ones, and the first one is the system header's, which is not allowlisted:
//! so a `REG_*` constant that the C library also defines as a macro is
//! missing from the bindings, and which ones are missing differs by C
//! library (glibc makes the error codes enumerators of `reg_errcode_t` and
//! may or may not add macros for them; macOS defines them all as macros).
//! The constants below are those the ported files use that a C library
//! defines; each is in `BLOCKLIST` in build.rs so that bindgen never emits
//! it on any platform, and each is a plain `int` in C, as written here.
//! The others (`REG_ADVANCED`, `REG_QUOTE`, `REG_EXPANDED`, `REG_NLSTOP`,
//! `REG_NLANCH`, `REG_OKAY`, `REG_PREFIX`, `REG_EXACT`, ...) are defined by
//! no supported C library and come from bindgen as plain `i32`.

use core::ffi::*;

use crate::*;

/// `#define REG_EXTENDED 000001 /* EREs */`
pub const REG_EXTENDED: c_int = 0o000001;
/// `#define REG_ICASE 000010 /* ignore case */`
pub const REG_ICASE: c_int = 0o000010;
/// `#define REG_NOSUB 000020 /* caller doesn't need subexpr match data */`
pub const REG_NOSUB: c_int = 0o000020;
/// `#define REG_NEWLINE 000300 /* newlines are line terminators */`
pub const REG_NEWLINE: c_int = 0o000300;
/// `#define REG_NOMATCH  1 /* failed to match */`
pub const REG_NOMATCH: c_int = 1;

/// `#define regoff_t pg_regoff_t`
pub type regoff_t = pg_regoff_t;
/// `#define regex_t pg_regex_t`
pub type regex_t = pg_regex_t;
/// `#define regmatch_t pg_regmatch_t`
pub type regmatch_t = pg_regmatch_t;
