//! src/backend/port: the platform's semaphores and shared memory.
//!
//! One module per ported C file, with the same base name.  meson.build
//! there compiles sysv_sema.c only where USE_SYSV_SEMAPHORES is defined,
//! posix_sema.c only where USE_UNNAMED_POSIX_SEMAPHORES or
//! USE_NAMED_POSIX_SEMAPHORES is, and sysv_shmem.c only where
//! USE_SYSV_SHARED_MEMORY is; the modules are selected the same way, by the
//! cfgs of those pg_config.h symbols.

#![no_std]

#[cfg(any(USE_UNNAMED_POSIX_SEMAPHORES, USE_NAMED_POSIX_SEMAPHORES))]
pub mod posix_sema;
#[cfg(USE_SYSV_SEMAPHORES)]
pub mod sysv_sema;
#[cfg(USE_SYSV_SHARED_MEMORY)]
pub mod sysv_shmem;
