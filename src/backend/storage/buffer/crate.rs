//! src/backend/storage/buffer: the shared and local buffer managers.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod buf_init;
pub mod buf_table;
pub mod bufmgr;
pub mod freelist;
pub mod localbuf;
