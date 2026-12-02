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
//! The constants below are every one of Postgres's that macOS's <regex.h>
//! or glibc's defines (the two sets are the same); each is in `BLOCKLIST`
//! in build.rs so that bindgen never emits it on any platform, and each is
//! a plain `int` in C, as written here.
//! The others (`REG_ADVANCED`, `REG_QUOTE`, `REG_EXPANDED`, `REG_NLSTOP`,
//! `REG_NLANCH`, `REG_OKAY`, `REG_PREFIX`, `REG_EXACT`, ...) are defined by
//! no supported C library and come from bindgen as plain `i32`.

use core::ffi::*;

use crate::*;

/// `#define REG_BASIC 000000 /* BREs (convenience) */`
pub const REG_BASIC: c_int = 0o000000;
/// `#define REG_EXTENDED 000001 /* EREs */`
pub const REG_EXTENDED: c_int = 0o000001;
/// `#define REG_ICASE 000010 /* ignore case */`
pub const REG_ICASE: c_int = 0o000010;
/// `#define REG_NOSUB 000020 /* caller doesn't need subexpr match data */`
pub const REG_NOSUB: c_int = 0o000020;
/// `#define REG_NOSPEC REG_QUOTE /* historical synonym */`
pub const REG_NOSPEC: c_int = REG_QUOTE;
/// `#define REG_NEWLINE 000300 /* newlines are line terminators */`
pub const REG_NEWLINE: c_int = 0o000300;
/// `#define REG_PEND 000400 /* ugh -- backward-compatibility hack */`
pub const REG_PEND: c_int = 0o000400;
/// `#define REG_DUMP 004000 /* none of your business :-) */`
pub const REG_DUMP: c_int = 0o004000;
/// `#define REG_NOTBOL 0001 /* BOS is not BOL */`
pub const REG_NOTBOL: c_int = 0o0001;
/// `#define REG_NOTEOL 0002 /* EOS is not EOL */`
pub const REG_NOTEOL: c_int = 0o0002;
/// `#define REG_STARTEND 0004 /* backward compatibility kludge */`
pub const REG_STARTEND: c_int = 0o0004;
/// `#define REG_NOMATCH  1 /* failed to match */`
pub const REG_NOMATCH: c_int = 1;
/// `#define REG_BADPAT 2 /* invalid regexp */`
pub const REG_BADPAT: c_int = 2;
/// `#define REG_ECOLLATE 3 /* invalid collating element */`
pub const REG_ECOLLATE: c_int = 3;
/// `#define REG_ECTYPE 4 /* invalid character class */`
pub const REG_ECTYPE: c_int = 4;
/// `#define REG_EESCAPE 5 /* invalid escape \\ sequence */`
pub const REG_EESCAPE: c_int = 5;
/// `#define REG_ESUBREG 6 /* invalid backreference number */`
pub const REG_ESUBREG: c_int = 6;
/// `#define REG_EBRACK 7 /* brackets [] not balanced */`
pub const REG_EBRACK: c_int = 7;
/// `#define REG_EPAREN 8 /* parentheses () not balanced */`
pub const REG_EPAREN: c_int = 8;
/// `#define REG_EBRACE 9 /* braces {} not balanced */`
pub const REG_EBRACE: c_int = 9;
/// `#define REG_BADBR 10 /* invalid repetition count(s) */`
pub const REG_BADBR: c_int = 10;
/// `#define REG_ERANGE 11 /* invalid character range */`
pub const REG_ERANGE: c_int = 11;
/// `#define REG_ESPACE 12 /* out of memory */`
pub const REG_ESPACE: c_int = 12;
/// `#define REG_BADRPT 13 /* quantifier operand invalid */`
pub const REG_BADRPT: c_int = 13;
/// `#define REG_ASSERT 15 /* "can't happen" -- you found a bug */`
pub const REG_ASSERT: c_int = 15;
/// `#define REG_INVARG 16 /* invalid argument to regex function */`
pub const REG_INVARG: c_int = 16;
/// `#define REG_ATOI 101 /* convert error-code name to number */`
pub const REG_ATOI: c_int = 101;
/// `#define REG_ITOA 102 /* convert error-code number to name */`
pub const REG_ITOA: c_int = 102;

/// `#define regoff_t pg_regoff_t`
pub type regoff_t = pg_regoff_t;
/// `#define regex_t pg_regex_t`
pub type regex_t = pg_regex_t;
/// `#define regmatch_t pg_regmatch_t`
pub type regmatch_t = pg_regmatch_t;
