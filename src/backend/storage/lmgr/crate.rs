//! src/backend/storage/lmgr: the lock managers.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod condition_variable;
pub mod deadlock;
pub mod lmgr;
pub mod lock;
pub mod lwlock;
pub mod predicate;
pub mod proc;
pub mod s_lock;
