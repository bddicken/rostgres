//! src/backend/utils/mmgr: memory contexts and portals.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod alignedalloc;
pub mod bump;
pub mod slab;
