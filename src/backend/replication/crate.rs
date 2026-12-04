//! src/backend/replication: physical replication: WAL sender and receiver, slots, synchronous replication.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod slot;
pub mod slotfuncs;
pub mod syncrep;
pub mod walreceiver;
pub mod walreceiverfuncs;
pub mod walsender;
