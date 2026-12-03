//! Twins of the macros in src/include/postmaster/syslogger.h.

use core::ffi::*;

use crate::*;

/// `#define PIPE_HEADER_SIZE  offsetof(PipeProtoHeader, data)`
///
/// A size_t in C (9: two nuls, a uint16, an int32 at offset 4, a uint8).
pub const PIPE_HEADER_SIZE: usize = core::mem::offset_of!(PipeProtoHeader, data);

/// `#define PIPE_MAX_PAYLOAD  ((int) (PIPE_CHUNK_SIZE - PIPE_HEADER_SIZE))`
///
/// The subtraction is done in size_t (PIPE_CHUNK_SIZE is an int converted
/// to size_t), then cast to int.
pub const PIPE_MAX_PAYLOAD: c_int = (PIPE_CHUNK_SIZE as usize - PIPE_HEADER_SIZE) as c_int;

/* the header has the same layout on every platform; PIPE_CHUNK_SIZE is
 * PIPE_BUF, 512 on macOS and 4096 on Linux */
const _: () = assert!(PIPE_HEADER_SIZE == 9);
const _: () = assert!(PIPE_MAX_PAYLOAD == PIPE_CHUNK_SIZE - 9);
