//! src/backend/storage/ipc: inter-process communication: shared memory, latches, signals, the process array.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod ipci;
pub mod shm_toc;
pub mod shmem_hash;
pub mod signalfuncs;
pub mod sinval;
