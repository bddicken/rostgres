//! src/backend/access/spgist: space-partitioned GiST indexes (SP-GiST).
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod spginsert;
pub mod spgkdtreeproc;
pub mod spgproc;
pub mod spgquadtreeproc;
pub mod spgtextproc;
pub mod spgutils;
pub mod spgvalidate;
pub mod spgxlog;
