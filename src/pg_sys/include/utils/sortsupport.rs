//! Twins of the inline functions in src/include/utils/sortsupport.h.

use core::ffi::*;

use crate::*;

/// Apply a sort comparator function and return a 3-way comparison result.
/// This takes care of handling reverse-sort and NULLs-ordering properly.
///
/// ```c
/// static inline int
/// ApplySortComparator(Datum datum1, bool isNull1,
///                     Datum datum2, bool isNull2,
///                     SortSupport ssup)
/// {
///     int         compare;
///
///     if (isNull1)
///     {
///         if (isNull2)
///             compare = 0;        /* NULL "=" NULL */
///         else if (ssup->ssup_nulls_first)
///             compare = -1;       /* NULL "<" NOT_NULL */
///         else
///             compare = 1;        /* NULL ">" NOT_NULL */
///     }
///     else if (isNull2)
///     {
///         if (ssup->ssup_nulls_first)
///             compare = 1;        /* NOT_NULL ">" NULL */
///         else
///             compare = -1;       /* NOT_NULL "<" NULL */
///     }
///     else
///     {
///         compare = ssup->comparator(datum1, datum2, ssup);
///         if (ssup->ssup_reverse)
///             INVERT_COMPARE_RESULT(compare);
///     }
///
///     return compare;
/// }
/// ```
#[inline(always)]
pub unsafe fn ApplySortComparator(
    datum1: Datum,
    isNull1: bool,
    datum2: Datum,
    isNull2: bool,
    ssup: SortSupport,
) -> c_int {
    let mut compare: c_int;

    if isNull1 {
        if isNull2 {
            compare = 0; /* NULL "=" NULL */
        } else if (*ssup).ssup_nulls_first {
            compare = -1; /* NULL "<" NOT_NULL */
        } else {
            compare = 1; /* NULL ">" NOT_NULL */
        }
    } else if isNull2 {
        if (*ssup).ssup_nulls_first {
            compare = 1; /* NOT_NULL ">" NULL */
        } else {
            compare = -1; /* NOT_NULL "<" NULL */
        }
    } else {
        compare = (*ssup).comparator.unwrap_unchecked()(datum1, datum2, ssup);
        if (*ssup).ssup_reverse {
            INVERT_COMPARE_RESULT(&raw mut compare);
        }
    }

    compare
}

/// Apply a sort comparator function and return a 3-way comparison using full,
/// authoritative comparator.  This takes care of handling reverse-sort and
/// NULLs-ordering properly.
///
/// ```c
/// static inline int
/// ApplySortAbbrevFullComparator(Datum datum1, bool isNull1,
///                               Datum datum2, bool isNull2,
///                               SortSupport ssup)
/// {
///     int         compare;
///
///     if (isNull1)
///     {
///         if (isNull2)
///             compare = 0;        /* NULL "=" NULL */
///         else if (ssup->ssup_nulls_first)
///             compare = -1;       /* NULL "<" NOT_NULL */
///         else
///             compare = 1;        /* NULL ">" NOT_NULL */
///     }
///     else if (isNull2)
///     {
///         if (ssup->ssup_nulls_first)
///             compare = 1;        /* NOT_NULL ">" NULL */
///         else
///             compare = -1;       /* NOT_NULL "<" NULL */
///     }
///     else
///     {
///         compare = ssup->abbrev_full_comparator(datum1, datum2, ssup);
///         if (ssup->ssup_reverse)
///             INVERT_COMPARE_RESULT(compare);
///     }
///
///     return compare;
/// }
/// ```
#[inline(always)]
pub unsafe fn ApplySortAbbrevFullComparator(
    datum1: Datum,
    isNull1: bool,
    datum2: Datum,
    isNull2: bool,
    ssup: SortSupport,
) -> c_int {
    let mut compare: c_int;

    if isNull1 {
        if isNull2 {
            compare = 0; /* NULL "=" NULL */
        } else if (*ssup).ssup_nulls_first {
            compare = -1; /* NULL "<" NOT_NULL */
        } else {
            compare = 1; /* NULL ">" NOT_NULL */
        }
    } else if isNull2 {
        if (*ssup).ssup_nulls_first {
            compare = 1; /* NOT_NULL ">" NULL */
        } else {
            compare = -1; /* NOT_NULL "<" NULL */
        }
    } else {
        compare = (*ssup).abbrev_full_comparator.unwrap_unchecked()(datum1, datum2, ssup);
        if (*ssup).ssup_reverse {
            INVERT_COMPARE_RESULT(&raw mut compare);
        }
    }

    compare
}
