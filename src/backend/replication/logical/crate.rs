//! src/backend/replication/logical: logical decoding and logical replication.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod logicalfuncs;
pub mod message;
pub mod proto;
