//! src/backend/regex: the regular expression library.
//!
//! One module per ported C file, with the same base name.  regcomp.c and
//! the six files it #includes are one translation unit in C: one module
//! each here (regcomp, regc_lex, regc_color, regc_nfa, regc_cvec,
//! regc_pg_locale, regc_locale), whose statics are pub(crate) and imported
//! by name across the modules; see the port notes in regcomp.rs.

#![no_std]

pub mod regc_color;
pub mod regc_cvec;
pub mod regc_lex;
pub mod regc_locale;
pub mod regc_nfa;
pub mod regc_pg_locale;
pub mod regcomp;
pub mod rege_dfa;
pub mod regerror;
pub mod regexec;
pub mod regexport;
pub mod regfree;
pub mod regprefix;
