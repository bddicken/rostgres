//! Twins of the macros in src/include/utils/jsonfuncs.h.

use core::ptr::null_mut;

use crate::*;

/// ```c
/// #define pg_parse_json_or_ereport(lex, sem) \
///     (void) pg_parse_json_or_errsave(lex, sem, NULL)
/// ```
#[inline(always)]
pub unsafe fn pg_parse_json_or_ereport(lex: *mut JsonLexContext, sem: *const JsonSemAction) {
    let _ = pg_parse_json_or_errsave(lex, sem, null_mut());
}
