//! src/backend/parser: parse analysis.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod analyze;
pub mod parse_agg;
pub mod parse_clause;
pub mod parse_func;
pub mod parse_target;
