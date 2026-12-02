//! Twins of the macros of src/backend/parser/gramparse.h.

use crate::*;

/// ```c
/// #define pg_yyget_extra(yyscanner) (*((base_yy_extra_type **) (yyscanner)))
/// ```
///
/// The twin is the macro read as a value.
#[inline(always)]
pub unsafe fn pg_yyget_extra(yyscanner: core_yyscan_t) -> *mut base_yy_extra_type {
    *(yyscanner as *mut *mut base_yy_extra_type)
}
