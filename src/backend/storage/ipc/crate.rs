//! src/backend/storage/ipc: inter-process communication: shared memory, latches, signals, the process array.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod barrier;
pub mod dsm;
pub mod dsm_impl;
pub mod dsm_registry;
pub mod ipc;
pub mod ipci;
pub mod latch;
pub mod pmsignal;
pub mod procarray;
pub mod procsignal;
pub mod shm_mq;
pub mod shm_toc;
pub mod shmem;
pub mod shmem_hash;
pub mod signalfuncs;
pub mod sinval;
pub mod sinvaladt;
pub mod standby;
pub mod waiteventset;
