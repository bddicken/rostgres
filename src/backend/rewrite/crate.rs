//! src/backend/rewrite: the query rewriter.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod rewriteDefine;
pub mod rewriteHandler;
pub mod rewriteManip;
pub mod rewriteRemove;
pub mod rewriteSearchCycle;
pub mod rewriteSupport;
pub mod rowsecurity;
