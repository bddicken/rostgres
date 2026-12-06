//! src/backend/replication/logical: logical decoding and logical replication.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod applyparallelworker;
pub mod conflict;
pub mod decode;
pub mod launcher;
pub mod logical;
pub mod logicalctl;
pub mod logicalfuncs;
pub mod message;
pub mod origin;
pub mod proto;
pub mod relation;
pub mod reorderbuffer;
pub mod sequencesync;
pub mod slotsync;
pub mod snapbuild;
pub mod syncutils;
pub mod tablesync;
pub mod worker;
