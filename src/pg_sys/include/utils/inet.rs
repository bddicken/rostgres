//! Twins of the macros in src/include/utils/inet.h.

use core::ffi::*;

use crate::libc::AF_INET;

/*
 * We use these values for the "family" field.
 *
 * Referencing all of the non-AF_INET types to AF_INET lets us work on
 * machines which did not have the appropriate address family (like
 * inet6 addresses when AF_INET6 wasn't present) but didn't cause a
 * dump/reload requirement.  Pre-7.4 databases used AF_INET for the family
 * type on disk.
 *
 * Both are int expressions in C.  inet.h does not include <sys/socket.h>
 * itself, so whether bindgen can evaluate them depends on what the other
 * headers in wrapper.h happen to include on the platform.  They are in
 * BLOCKLIST so that these twins are the only definitions either way.
 */

/// `#define PGSQL_AF_INET (AF_INET + 0)`
#[allow(clippy::identity_op)]
pub const PGSQL_AF_INET: c_int = AF_INET + 0;

/// `#define PGSQL_AF_INET6 (AF_INET + 1)`
pub const PGSQL_AF_INET6: c_int = AF_INET + 1;
