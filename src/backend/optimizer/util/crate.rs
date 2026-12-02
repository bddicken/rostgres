//! src/backend/optimizer/util: the planner's support routines.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod appendinfo;
pub mod clauses;
pub mod extendplan;
pub mod inherit;
pub mod joininfo;
pub mod orclauses;
pub mod paramassign;
pub mod pathnode;
pub mod placeholder;
pub mod plancat;
pub mod predtest;
pub mod relnode;
pub mod restrictinfo;
pub mod tlist;
pub mod var;
