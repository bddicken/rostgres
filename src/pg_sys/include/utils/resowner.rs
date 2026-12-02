//! Additions for src/include/utils/resowner.h.

use crate::*;

/// A ResourceOwnerDesc is defined by each kind of resource as a
/// `static const` in its C file, and the resource owner keeps pointers to
/// it.  In Rust a `static` must be `Sync`; the struct holds a pointer to the
/// name string and function pointers, all of them constant, and the server
/// is single-threaded, so sharing it is sound.
unsafe impl Sync for ResourceOwnerDesc {}
