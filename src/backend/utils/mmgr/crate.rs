//! src/backend/utils/mmgr: memory contexts and portals.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod alignedalloc;
pub mod aset;
pub mod bump;
pub mod dsa;
pub mod freepage;
pub mod generation;
pub mod mcxt;
pub mod portalmem;
pub mod slab;
