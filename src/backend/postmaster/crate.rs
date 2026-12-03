//! src/backend/postmaster: the postmaster and the auxiliary processes.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod launch_backend;
pub mod syslogger;
