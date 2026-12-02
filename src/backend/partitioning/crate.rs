//! src/backend/partitioning: partition bounds, descriptors and pruning.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod partbounds;
pub mod partdesc;
pub mod partprune;
