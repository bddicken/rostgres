//! src/backend/postmaster: the postmaster and the auxiliary processes.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod autovacuum;
pub mod auxprocess;
pub mod bgworker;
pub mod bgwriter;
pub mod checkpointer;
pub mod fork_process;
pub mod interrupt;
pub mod launch_backend;
pub mod pgarch;
pub mod pmchild;
pub mod postmaster;
pub mod startup;
pub mod syslogger;
pub mod walsummarizer;
pub mod walwriter;
