//! src/backend/utils/activity: the cumulative statistics system and wait events.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod backend_progress;
pub mod backend_status;
pub mod pgstat;
pub mod pgstat_archiver;
pub mod pgstat_backend;
pub mod pgstat_bgwriter;
pub mod pgstat_checkpointer;
pub mod pgstat_database;
pub mod pgstat_function;
pub mod pgstat_io;
pub mod pgstat_lock;
pub mod pgstat_relation;
pub mod pgstat_replslot;
pub mod pgstat_shmem;
pub mod pgstat_slru;
pub mod pgstat_subscription;
pub mod pgstat_wal;
pub mod pgstat_xact;
pub mod wait_event;
pub mod wait_event_funcs;
