//! src/backend/access/spgist: space-partitioned GiST indexes (SP-GiST).
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod spgdoinsert;
pub mod spginsert;
pub mod spgkdtreeproc;
pub mod spgproc;
pub mod spgquadtreeproc;
pub mod spgscan;
pub mod spgtextproc;
pub mod spgutils;
pub mod spgvacuum;
pub mod spgvalidate;
pub mod spgxlog;
