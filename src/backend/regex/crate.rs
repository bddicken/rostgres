//! src/backend/regex: the regular expression library.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod rege_dfa;
pub mod regerror;
pub mod regexec;
pub mod regexport;
pub mod regfree;
pub mod regprefix;
