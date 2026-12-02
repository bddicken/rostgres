//! Twin of catalog/schemapg.h: the Schema_pg_xxx macros for use by
//! relcache.c.
//!
//! That header is generated at build time by src/backend/catalog/genbki.pl
//! and lands in the build directory's src/include/catalog/.  Each of its
//! macros expands to the initializer elements of a FormData_pg_attribute
//! array, one per column of a catalog that relcache.c needs a hardcoded
//! tuple descriptor for:
//!
//! ```c
//! #define Schema_pg_proc \
//! { 1255, {"oid"}, 26, 4, 1, -1, 0, true, 'i', 'p', '\0', true, ... }, \
//! ...
//! ```
//!
//! src/pg_sys/build.rs reads the generated header and writes each macro as
//! `pub const Schema_pg_xxx: [FormData_pg_attribute; N]`, element by element
//! and in the same order, so no attribute is copied by hand.

use crate::*;

/// The value of attname in the initializer, `{"name"}`: the name's bytes,
/// the rest of the NameData zero, as C initializes a char array from a
/// shorter string literal.
const fn schemapg_name(name: &core::ffi::CStr) -> NameData {
    let bytes = name.to_bytes();
    let mut data = [0 as core::ffi::c_char; NAMEDATALEN as usize];
    let mut i = 0;
    while i < bytes.len() {
        data[i] = bytes[i] as core::ffi::c_char;
        i += 1;
    }
    NameData { data }
}

include!(concat!(env!("OUT_DIR"), "/schemapg.rs"));
