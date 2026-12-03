//! src/backend/storage/smgr: the storage managers.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod bulk_write;
pub mod md;
pub mod smgr;
