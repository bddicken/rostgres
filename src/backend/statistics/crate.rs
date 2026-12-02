//! src/backend/statistics: extended and imported statistics.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod attribute_stats;
pub mod dependencies;
pub mod extended_stats;
pub mod extended_stats_funcs;
pub mod mcv;
pub mod mvdistinct;
pub mod relation_stats;
pub mod stat_utils;
