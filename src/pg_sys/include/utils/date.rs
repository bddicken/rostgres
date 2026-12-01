//! Twins of the macros and inline functions in src/include/utils/date.h.

use crate::*;

/*
 * Infinity and minus infinity must be the max and min values of DateADT.
 */

/// `#define DATEVAL_NOBEGIN ((DateADT) PG_INT32_MIN)`
pub const DATEVAL_NOBEGIN: DateADT = PG_INT32_MIN as DateADT;
/// `#define DATEVAL_NOEND ((DateADT) PG_INT32_MAX)`
pub const DATEVAL_NOEND: DateADT = PG_INT32_MAX as DateADT;

/// `#define DATE_NOBEGIN(j) ((j) = DATEVAL_NOBEGIN)`
///
/// The macro assigns to its argument, so the twin takes a pointer to it.
#[inline(always)]
pub unsafe fn DATE_NOBEGIN(j: *mut DateADT) {
    *j = DATEVAL_NOBEGIN;
}

/// `#define DATE_IS_NOBEGIN(j) ((j) == DATEVAL_NOBEGIN)`
#[inline(always)]
pub fn DATE_IS_NOBEGIN(j: DateADT) -> bool {
    j == DATEVAL_NOBEGIN
}

/// `#define DATE_NOEND(j) ((j) = DATEVAL_NOEND)`
///
/// The macro assigns to its argument, so the twin takes a pointer to it.
#[inline(always)]
pub unsafe fn DATE_NOEND(j: *mut DateADT) {
    *j = DATEVAL_NOEND;
}

/// `#define DATE_IS_NOEND(j) ((j) == DATEVAL_NOEND)`
#[inline(always)]
pub fn DATE_IS_NOEND(j: DateADT) -> bool {
    j == DATEVAL_NOEND
}

/// `#define DATE_NOT_FINITE(j) (DATE_IS_NOBEGIN(j) || DATE_IS_NOEND(j))`
#[inline(always)]
pub fn DATE_NOT_FINITE(j: DateADT) -> bool {
    DATE_IS_NOBEGIN(j) || DATE_IS_NOEND(j)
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
/// static inline TimeADT
/// DatumGetTimeADT(Datum X)
/// {
///     return (TimeADT) DatumGetInt64(X);
/// }
/// ```
#[inline(always)]
pub fn DatumGetTimeADT(X: Datum) -> TimeADT {
    DatumGetInt64(X) as TimeADT
}

/// ```c
/// static inline TimeTzADT *
/// DatumGetTimeTzADTP(Datum X)
/// {
///     return (TimeTzADT *) DatumGetPointer(X);
/// }
/// ```
#[inline(always)]
pub fn DatumGetTimeTzADTP(X: Datum) -> *mut TimeTzADT {
    DatumGetPointer(X) as *mut TimeTzADT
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

/// ```c
/// static inline Datum
/// TimeADTGetDatum(TimeADT X)
/// {
///     return Int64GetDatum(X);
/// }
/// ```
#[inline(always)]
pub fn TimeADTGetDatum(X: TimeADT) -> Datum {
    Int64GetDatum(X)
}

/// ```c
/// static inline Datum
/// TimeTzADTPGetDatum(const TimeTzADT *X)
/// {
///     return PointerGetDatum(X);
/// }
/// ```
#[inline(always)]
pub fn TimeTzADTPGetDatum(X: *const TimeTzADT) -> Datum {
    PointerGetDatum(X)
}

/// `#define PG_GETARG_TIMEADT(n) DatumGetTimeADT(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_TIMEADT(fcinfo: FunctionCallInfo, n: usize) -> TimeADT {
    DatumGetTimeADT(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define PG_GETARG_TIMETZADT_P(n) DatumGetTimeTzADTP(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_TIMETZADT_P(fcinfo: FunctionCallInfo, n: usize) -> *mut TimeTzADT {
    DatumGetTimeTzADTP(PG_GETARG_DATUM(fcinfo, n))
}
