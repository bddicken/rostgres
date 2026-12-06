//! src/backend/utils/sort: sorting, tuple stores and their support.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod logtape;
pub mod qsort_interruptible;
pub mod sharedtuplestore;
pub mod sortsupport;
pub mod tuplesort;
pub mod tuplesortvariants;
pub mod tuplestore;
