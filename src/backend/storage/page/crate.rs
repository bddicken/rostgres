//! src/backend/storage/page: the page layout.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod bufpage;
pub mod checksum;
pub mod itemptr;
