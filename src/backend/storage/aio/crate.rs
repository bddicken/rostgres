//! src/backend/storage/aio: asynchronous I/O.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod aio;
pub mod aio_callback;
pub mod aio_funcs;
pub mod aio_init;
pub mod aio_io;
pub mod aio_target;
/* empty without IOMETHOD_IO_URING_ENABLED, as the C is */
#[cfg(all(USE_LIBURING, not(EXEC_BACKEND)))]
pub mod method_io_uring;
pub mod method_sync;
pub mod method_worker;
pub mod read_stream;
