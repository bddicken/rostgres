//! Twins of the functions in utils/pgstat_wait_event.c.
//!
//! That file is generated at build time by
//! src/backend/utils/activity/generate-wait_event_types.pl from
//! wait_event_names.txt, and lands in the build directory's
//! src/include/utils/.  utils/activity/wait_event.c #includes it, so its
//! functions are static functions of wait_event.c: one per wait event
//! class (pgstat_get_wait_activity, pgstat_get_wait_buffer, ...), each a
//! switch from the class's enum constants (wait_event_types.h, which bindgen
//! translates) to the event names.  src/pg_sys/build.rs reads the generated
//! file and writes the same functions in Rust, case by case and in the same
//! order.  Nothing here is copied by hand, so the names cannot drift from the
//! C's.

use core::ffi::*;

use crate::*;

include!(concat!(env!("OUT_DIR"), "/pgstat_wait_event.rs"));
