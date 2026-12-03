//! src/backend/access/brin: block range indexes (BRIN).
//!
//! One module per ported C file, with the same base name.

#![no_std]
pub mod brin;
pub mod brin_bloom;
pub mod brin_inclusion;
pub mod brin_minmax;
pub mod brin_minmax_multi;
pub mod brin_pageops;
pub mod brin_revmap;
pub mod brin_tuple;
pub mod brin_validate;
pub mod brin_xlog;
