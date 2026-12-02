//! src/backend/optimizer/prep: planner preprocessing.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod prepagg;
pub mod prepjointree;
pub mod prepqual;
pub mod preptlist;
pub mod prepunion;
