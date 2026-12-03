//! src/backend/storage/lmgr: the lock managers.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod lwlock;
pub mod proc;
