//! Twin of the macro of src/interfaces/libpq/pqexpbuffer.h that
//! libpqwalreceiver.c uses.

use pg_sys::libpq_fe::*;

/// Same, but for use when using a static or local PQExpBufferData struct.
/// For that, a null-pointer test is useless and may draw compiler warnings.
///
/// `#define PQExpBufferDataBroken(buf) ((buf).maxlen == 0)`
///
/// The twin takes the struct's address; the C compares a `size_t` with 0.
#[inline(always)]
pub unsafe fn PQExpBufferDataBroken(buf: *const PQExpBufferData) -> bool {
    (*buf).maxlen == 0
}
