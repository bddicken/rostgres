//! src/backend/postmaster: the postmaster and the auxiliary processes.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod auxprocess;
pub mod bgwriter;
pub mod fork_process;
pub mod interrupt;
pub mod launch_backend;
pub mod pgarch;
pub mod pmchild;
pub mod postmaster;
pub mod startup;
pub mod syslogger;
pub mod walwriter;
