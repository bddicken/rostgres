//! Twins of the macros in storage/lwlocknames.h.
//!
//! That header is generated at build time from src/include/storage/lwlocklist.h
//! by src/backend/storage/lmgr/generate-lwlocknames.pl, and lands in the build
//! directory's src/include/storage/.  Each `PG_LWLOCK(id, name)` line of
//! lwlocklist.h becomes
//!
//! ```c
//! #define nameLock (&MainLWLockArray[id].lock)
//! ```
//!
//! The twins are generated too: src/pg_sys/build.rs reads the generated
//! header and writes one function per lock, returning that address.  Nothing
//! here is copied by hand, so the numbers cannot drift from the C's.

use crate::*;

include!(concat!(env!("OUT_DIR"), "/lwlocknames.rs"));
