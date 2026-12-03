//! Twins of the inline functions in src/include/access/itup.h.

use core::ffi::*;

use crate::*;

/// ```c
/// static inline Size
/// IndexTupleSize(const IndexTupleData *itup)
/// {
///     return (itup->t_info & INDEX_SIZE_MASK);
/// }
/// ```
///
/// t_info (unsigned short) is promoted to int for the `&`; the int result is
/// converted to Size on return.
#[inline(always)]
pub unsafe fn IndexTupleSize(itup: *const IndexTupleData) -> Size {
    ((*itup).t_info as c_int & INDEX_SIZE_MASK) as Size
}

/// ```c
/// static inline bool
/// IndexTupleHasNulls(const IndexTupleData *itup)
/// {
///     return itup->t_info & INDEX_NULL_MASK;
/// }
/// ```
#[inline(always)]
pub unsafe fn IndexTupleHasNulls(itup: *const IndexTupleData) -> bool {
    ((*itup).t_info as c_int & INDEX_NULL_MASK) != 0
}

/// Takes an infomask as argument (primarily because this needs to be usable
/// at index_form_tuple time so enough space is allocated).
///
/// ```c
/// static inline Size
/// IndexInfoFindDataOffset(unsigned short t_info)
/// {
///     if (!(t_info & INDEX_NULL_MASK))
///         return MAXALIGN(sizeof(IndexTupleData));
///     else
///         return MAXALIGN(sizeof(IndexTupleData) + sizeof(IndexAttributeBitMapData));
/// }
/// ```
#[inline(always)]
pub fn IndexInfoFindDataOffset(t_info: c_ushort) -> Size {
    if (t_info as c_int & INDEX_NULL_MASK) == 0 {
        MAXALIGN(size_of::<IndexTupleData>())
    } else {
        MAXALIGN(size_of::<IndexTupleData>() + size_of::<IndexAttributeBitMapData>())
    }
}

/// index_getattr
///
/// This gets called many times, so we macro the cacheable and NULL
/// lookups, and call nocache_index_getattr() for the rest.
///
/// ```c
/// static inline Datum
/// index_getattr(IndexTuple tup, int attnum, TupleDesc tupleDesc, bool *isnull)
/// {
///     Assert(isnull);
///     Assert(attnum > 0);
///
///     *isnull = false;
///
///     if (!IndexTupleHasNulls(tup))
///     {
///         CompactAttribute *attr = TupleDescCompactAttr(tupleDesc, attnum - 1);
///
///         if (attr->attcacheoff >= 0)
///         {
///             return fetchatt(attr,
///                             (char *) tup + IndexInfoFindDataOffset(tup->t_info) +
///                             attr->attcacheoff);
///         }
///         else
///             return nocache_index_getattr(tup, attnum, tupleDesc);
///     }
///     else
///     {
///         if (att_isnull(attnum - 1, (uint8 *) tup + sizeof(IndexTupleData)))
///         {
///             *isnull = true;
///             return (Datum) 0;
///         }
///         else
///             return nocache_index_getattr(tup, attnum, tupleDesc);
///     }
/// }
/// ```
///
/// The pointer arithmetic adds the Size offset and then the int32
/// attcacheoff, which is not negative on that path.
#[inline(always)]
pub unsafe fn index_getattr(
    tup: IndexTuple,
    attnum: c_int,
    tupleDesc: TupleDesc,
    isnull: *mut bool,
) -> Datum {
    Assert!(!isnull.is_null());
    Assert!(attnum > 0);

    *isnull = false;

    if !IndexTupleHasNulls(tup) {
        let attr: *mut CompactAttribute = TupleDescCompactAttr(tupleDesc, attnum - 1);

        if (*attr).attcacheoff >= 0 {
            fetchatt(
                attr,
                tup.cast::<c_char>()
                    .add(IndexInfoFindDataOffset((*tup).t_info))
                    .offset((*attr).attcacheoff as isize),
            )
        } else {
            nocache_index_getattr(tup, attnum, tupleDesc)
        }
    } else if att_isnull(
        attnum - 1,
        tup.cast::<uint8>().add(size_of::<IndexTupleData>()),
    ) {
        *isnull = true;
        0 as Datum
    } else {
        nocache_index_getattr(tup, attnum, tupleDesc)
    }
}

/// MaxIndexTuplesPerPage is an upper bound on the number of tuples that can
/// fit on one index page.  An index tuple must have either data or a null
/// bitmap, so we can safely assume it's at least 1 byte bigger than a bare
/// IndexTupleData struct.  We arrive at the divisor because each tuple
/// must be maxaligned, and it must have an associated line pointer.
///
/// To be index-type-independent, this does not account for any special space
/// on the page, and is thus conservative.
///
/// Note: in btree non-leaf pages, the first tuple has no key (it's implicitly
/// minus infinity), thus breaking the "at least 1 byte bigger" assumption.
/// On such a page, N tuples could take one MAXALIGN quantum less space than
/// estimated here, seemingly allowing one more tuple than estimated here.
/// But such a page always has at least MAXALIGN special space, so we're safe.
///
/// ```c
/// #define MaxIndexTuplesPerPage \
///     ((int) ((BLCKSZ - SizeOfPageHeaderData) / \
///             (MAXALIGN(sizeof(IndexTupleData) + 1) + sizeof(ItemIdData))))
/// ```
///
/// BLCKSZ (an int) is converted to size_t by the subtraction; the quotient
/// is a size_t, cast to int.
pub const MaxIndexTuplesPerPage: c_int = (((BLCKSZ as usize) - SizeOfPageHeaderData)
    / (MAXALIGN(core::mem::size_of::<IndexTupleData>() + 1) + core::mem::size_of::<ItemIdData>()))
    as c_int;

/// ```c
/// static inline bool
/// IndexTupleHasVarwidths(const IndexTupleData *itup)
/// {
///     return itup->t_info & INDEX_VAR_MASK;
/// }
/// ```
#[inline(always)]
pub unsafe fn IndexTupleHasVarwidths(itup: *const IndexTupleData) -> bool {
    ((*itup).t_info as c_int & INDEX_VAR_MASK) != 0
}
