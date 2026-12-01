//! Twins of the macros in src/include/utils/builtins.h.

use core::ffi::*;

use crate::*;

/// `#define CStringGetTextDatum(s) PointerGetDatum(cstring_to_text(s))`
#[inline(always)]
pub unsafe fn CStringGetTextDatum(s: *const c_char) -> Datum {
    PointerGetDatum(cstring_to_text(s))
}

/// `#define TextDatumGetCString(d) text_to_cstring((text *) DatumGetPointer(d))`
#[inline(always)]
pub unsafe fn TextDatumGetCString(d: Datum) -> *mut c_char {
    text_to_cstring(DatumGetPointer(d) as *mut text)
}
