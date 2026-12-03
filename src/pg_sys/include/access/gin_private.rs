//! Twins of the macros and inline functions in src/include/access/gin_private.h.

use core::ffi::*;

use crate::*;

/// Merging the results of several gin scans compares item pointers a lot,
/// so we want this to be inlined.
///
/// ```c
/// static inline int
/// ginCompareItemPointers(const ItemPointerData *a, const ItemPointerData *b)
/// {
///     uint64     ia = (uint64) GinItemPointerGetBlockNumber(a) << 32 | GinItemPointerGetOffsetNumber(a);
///     uint64     ib = (uint64) GinItemPointerGetBlockNumber(b) << 32 | GinItemPointerGetOffsetNumber(b);
///
///     return pg_cmp_u64(ia, ib);
/// }
/// ```
#[inline(always)]
pub unsafe fn ginCompareItemPointers(
    a: *const ItemPointerData,
    b: *const ItemPointerData,
) -> c_int {
    let ia: uint64 = ((GinItemPointerGetBlockNumber(a) as uint64) << 32)
        | GinItemPointerGetOffsetNumber(a) as uint64;
    let ib: uint64 = ((GinItemPointerGetBlockNumber(b) as uint64) << 32)
        | GinItemPointerGetOffsetNumber(b) as uint64;

    pg_cmp_u64(ia, ib)
}

/// Compare two keys of the same index column
///
/// ```c
/// static inline int
/// ginCompareEntries(GinState *ginstate, OffsetNumber attnum,
///                   Datum a, GinNullCategory categorya,
///                   Datum b, GinNullCategory categoryb)
/// {
///     /* if not of same null category, sort by that first */
///     if (categorya != categoryb)
///         return (categorya < categoryb) ? -1 : 1;
///
///     /* all null items in same category are equal */
///     if (categorya != GIN_CAT_NORM_KEY)
///         return 0;
///
///     /* both not null, so safe to call the compareFn */
///     return DatumGetInt32(FunctionCall2Coll(&ginstate->compareFn[attnum - 1],
///                                            ginstate->supportCollation[attnum - 1],
///                                            a, b));
/// }
/// ```
///
/// `attnum - 1` is an int index; the arrays are reached by pointer
/// arithmetic, as in C (no bounds check).
#[inline(always)]
pub unsafe fn ginCompareEntries(
    ginstate: *mut GinState,
    attnum: OffsetNumber,
    a: Datum,
    categorya: GinNullCategory,
    b: Datum,
    categoryb: GinNullCategory,
) -> c_int {
    /* if not of same null category, sort by that first */
    if categorya != categoryb {
        return if categorya < categoryb { -1 } else { 1 };
    }

    /* all null items in same category are equal */
    if categorya as c_int != GIN_CAT_NORM_KEY {
        return 0;
    }

    /* both not null, so safe to call the compareFn */
    let i = (attnum as c_int - 1) as isize;
    DatumGetInt32(FunctionCall2Coll(
        (&raw mut (*ginstate).compareFn)
            .cast::<FmgrInfo>()
            .offset(i),
        *(&raw const (*ginstate).supportCollation)
            .cast::<Oid>()
            .offset(i),
        a,
        b,
    ))
}

/// Compare two keys of possibly different index columns
///
/// ```c
/// static inline int
/// ginCompareAttEntries(GinState *ginstate,
///                      OffsetNumber attnuma, Datum a, GinNullCategory categorya,
///                      OffsetNumber attnumb, Datum b, GinNullCategory categoryb)
/// {
///     /* attribute number is the first sort key */
///     if (attnuma != attnumb)
///         return (attnuma < attnumb) ? -1 : 1;
///
///     return ginCompareEntries(ginstate, attnuma, a, categorya, b, categoryb);
///
/// }
/// ```
#[inline(always)]
#[allow(clippy::too_many_arguments)]
pub unsafe fn ginCompareAttEntries(
    ginstate: *mut GinState,
    attnuma: OffsetNumber,
    a: Datum,
    categorya: GinNullCategory,
    attnumb: OffsetNumber,
    b: Datum,
    categoryb: GinNullCategory,
) -> c_int {
    /* attribute number is the first sort key */
    if attnuma != attnumb {
        return if attnuma < attnumb { -1 } else { 1 };
    }

    ginCompareEntries(ginstate, attnuma, a, categorya, b, categoryb)
}
