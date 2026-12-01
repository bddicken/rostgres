//! Twins of the macros and inline functions in
//! src/include/tsearch/ts_utils.h.

use core::ffi::*;
use core::mem::size_of;

use crate::*;

/// phrase operator begins with '<'
///
/// ```c
/// #define ISOPERATOR(x) (*(x) == '!' || \
///                        *(x) == '&' || \
///                        *(x) == '|' || \
///                        *(x) == '(' || \
///                        *(x) == ')' || \
///                        *(x) == '<')
/// ```
///
/// The char and each character constant are both promoted to int; all the
/// constants are ASCII, so comparing as char is the same.
#[inline(always)]
pub unsafe fn ISOPERATOR(x: *const c_char) -> bool {
    *x == b'!' as c_char
        || *x == b'&' as c_char
        || *x == b'|' as c_char
        || *x == b'(' as c_char
        || *x == b')' as c_char
        || *x == b'<' as c_char
}

/// `#define TSQS_SIGLEN (sizeof(TSQuerySign)*BITS_PER_BYTE)`
///
/// BITS_PER_BYTE is an int; multiplied by a size_t, the product is a size_t.
pub const TSQS_SIGLEN: usize = size_of::<TSQuerySign>() * BITS_PER_BYTE as usize;

#[inline(always)]
pub fn TSQuerySignGetDatum(X: TSQuerySign) -> Datum {
    Int64GetDatum(X as int64)
}

#[inline(always)]
pub fn DatumGetTSQuerySign(X: Datum) -> TSQuerySign {
    DatumGetInt64(X) as TSQuerySign
}

/// `#define PG_GETARG_TSQUERYSIGN(n) DatumGetTSQuerySign(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_TSQUERYSIGN(fcinfo: FunctionCallInfo, n: usize) -> TSQuerySign {
    DatumGetTSQuerySign(PG_GETARG_DATUM(fcinfo, n))
}
