//! Twin of the data in utils/wait_event_funcs_data.c.
//!
//! That file is generated at build time by
//! src/backend/utils/activity/generate-wait_event_types.pl and lands in the
//! build directory's src/include/utils/.  It is not a header: it holds the
//! elements of the array waitEventData[] in wait_event_funcs.c, which
//! #includes it inside the array's initializer, so bindgen never sees them.
//! src/pg_sys/build.rs reads the generated file and writes the same
//! elements in Rust, in the same order.  Nothing here is copied by hand, so
//! the table cannot drift from the C's.

use core::ffi::CStr;

include!(concat!(env!("OUT_DIR"), "/wait_event_funcs_data.rs"));
