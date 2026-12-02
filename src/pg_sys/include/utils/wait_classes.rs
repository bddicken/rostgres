//! Twins of the macros in src/include/utils/wait_classes.h.
//!
//! Each constant has a `U` suffix, so its C type is unsigned int; bindgen
//! would make it an i32.

use crate::*;

/// `#define PG_WAIT_LWLOCK 0x01000000U`
pub const PG_WAIT_LWLOCK: uint32 = 0x01000000;
/// `#define PG_WAIT_LOCK 0x03000000U`
pub const PG_WAIT_LOCK: uint32 = 0x03000000;
/// `#define PG_WAIT_BUFFER 0x04000000U`
pub const PG_WAIT_BUFFER: uint32 = 0x04000000;
/// `#define PG_WAIT_ACTIVITY 0x05000000U`
pub const PG_WAIT_ACTIVITY: uint32 = 0x05000000;
/// `#define PG_WAIT_CLIENT 0x06000000U`
pub const PG_WAIT_CLIENT: uint32 = 0x06000000;
/// `#define PG_WAIT_EXTENSION 0x07000000U`
pub const PG_WAIT_EXTENSION: uint32 = 0x07000000;
/// `#define PG_WAIT_IPC 0x08000000U`
pub const PG_WAIT_IPC: uint32 = 0x08000000;
/// `#define PG_WAIT_TIMEOUT 0x09000000U`
pub const PG_WAIT_TIMEOUT: uint32 = 0x09000000;
/// `#define PG_WAIT_IO 0x0A000000U`
pub const PG_WAIT_IO: uint32 = 0x0A000000;
/// `#define PG_WAIT_INJECTIONPOINT 0x0B000000U`
pub const PG_WAIT_INJECTIONPOINT: uint32 = 0x0B000000;
