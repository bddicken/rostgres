//! src/backend/access/heap: the heap table access method.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod heapam;
pub mod heapam_handler;
pub mod heapam_indexscan;
pub mod heapam_visibility;
pub mod heapam_xlog;
pub mod heaptoast;
pub mod hio;
pub mod pruneheap;
pub mod rewriteheap;
pub mod vacuumlazy;
pub mod visibilitymap;
