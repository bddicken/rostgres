//! Twins of the macros and inline functions in src/include/utils/date.h.

use crate::*;

/*
 * Infinity and minus infinity must be the max and min values of DateADT.
 */

/// `#define DATEVAL_NOBEGIN ((DateADT) PG_INT32_MIN)`
pub const DATEVAL_NOBEGIN: DateADT = PG_INT32_MIN as DateADT;
/// `#define DATEVAL_NOEND ((DateADT) PG_INT32_MAX)`
pub const DATEVAL_NOEND: DateADT = PG_INT32_MAX as DateADT;

/// `#define DATE_IS_NOBEGIN(j) ((j) == DATEVAL_NOBEGIN)`
#[inline(always)]
pub fn DATE_IS_NOBEGIN(j: DateADT) -> bool {
    j == DATEVAL_NOBEGIN
}

/// `#define DATE_IS_NOEND(j) ((j) == DATEVAL_NOEND)`
#[inline(always)]
pub fn DATE_IS_NOEND(j: DateADT) -> bool {
    j == DATEVAL_NOEND
}

/*
 * Functions for fmgr-callable functions.
 *
 * For TimeADT, we make use of the same support routines as for int64.
 * Therefore TimeADT is pass-by-reference if and only if int64 is!
 */

/// ```c
/// static inline DateADT
/// DatumGetDateADT(Datum X)
/// ```
#[inline(always)]
pub fn DatumGetDateADT(X: Datum) -> DateADT {
    DatumGetInt32(X) as DateADT
}

/// ```c
/// static inline Datum
/// DateADTGetDatum(DateADT X)
/// ```
#[inline(always)]
pub fn DateADTGetDatum(X: DateADT) -> Datum {
    Int32GetDatum(X)
}

/// `#define PG_GETARG_DATEADT(n) DatumGetDateADT(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_DATEADT(fcinfo: FunctionCallInfo, n: usize) -> DateADT {
    DatumGetDateADT(PG_GETARG_DATUM(fcinfo, n))
}
