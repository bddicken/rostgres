//! Twin of the data in catalog/system_fk_info.h.
//!
//! That header is generated at build time by src/backend/catalog/genbki.pl
//! and lands in the build directory's src/include/catalog/.  It defines the
//! struct SysFKRelationship, which bindgen emits, and the array
//!
//! ```c
//! static const SysFKRelationship sys_fk_relationships[] = { ... };
//! ```
//!
//! which bindgen does not, since it has internal linkage.  src/pg_sys/build.rs
//! reads the generated header and writes the same table in Rust, element by
//! element and in the same order.  Nothing here is copied by hand, so the
//! table cannot drift from the C's.

use crate::*;

/*
 * The table is a static const in the C.  A Rust static must be Sync, which
 * a struct holding raw pointers is not by default; every pointer in the
 * table points to a string literal and nothing ever writes through it.
 */
unsafe impl Sync for SysFKRelationship {}

include!(concat!(env!("OUT_DIR"), "/system_fk_info.rs"));
