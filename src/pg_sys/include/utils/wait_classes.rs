//! Twins of the macros in src/include/utils/wait_classes.h.
//!
//! Each is a hexadecimal constant with a U suffix, an unsigned int in C,
//! which bindgen would make an i32; their names are in BLOCKLIST in
//! build.rs.

use core::ffi::*;

/// `#define PG_WAIT_EXTENSION 0x07000000U`
pub const PG_WAIT_EXTENSION: c_uint = 0x07000000;

/// `#define PG_WAIT_INJECTIONPOINT 0x0B000000U`
pub const PG_WAIT_INJECTIONPOINT: c_uint = 0x0B000000;
