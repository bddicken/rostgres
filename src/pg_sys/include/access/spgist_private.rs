//! Twins of the macros in src/include/access/spgist_private.h.
//!
//! The tuple headers' bit-fields (`tupstate`, `allTheSame`, `nNodes`,
//! `prefixSize`, `size`) are read and written through bindgen's raw-pointer
//! accessors (`SpGistInnerTupleData::nNodes_raw(p)` and
//! `set_nNodes_raw(p, v)`), never through a reference: these headers live
//! in shared buffers.  Each field is an `unsigned int` narrower than `int`,
//! so where the C reads one it is promoted to `int`: the port writes the
//! read `X::f_raw(p) as c_int`.  The setters keep the low bits of the value,
//! as a C assignment to the field does.

use core::ffi::*;

use crate::*;

/// ```c
/// #define SpGistGetFillFactor(relation) \
///     (AssertMacro(relation->rd_rel->relkind == RELKIND_INDEX && \
///                  relation->rd_rel->relam == SPGIST_AM_OID), \
///      (relation)->rd_options ? \
///      ((SpGistOptions *) (relation)->rd_options)->fillfactor : \
///      SPGIST_DEFAULT_FILLFACTOR)
/// ```
#[inline(always)]
pub unsafe fn SpGistGetFillFactor(relation: Relation) -> c_int {
    Assert!(
        (*(*relation).rd_rel).relkind == RELKIND_INDEX as c_char
            && (*(*relation).rd_rel).relam == SPGIST_AM_OID as Oid
    );
    if !(*relation).rd_options.is_null() {
        (*((*relation).rd_options as *mut SpGistOptions)).fillfactor
    } else {
        SPGIST_DEFAULT_FILLFACTOR
    }
}

/// ```c
/// #define SpGistGetTargetPageFreeSpace(relation) \
///     (BLCKSZ * (100 - SpGistGetFillFactor(relation)) / 100)
/// ```
///
/// Computed in int.
#[inline(always)]
pub unsafe fn SpGistGetTargetPageFreeSpace(relation: Relation) -> c_int {
    BLCKSZ.wrapping_mul(100_i32.wrapping_sub(SpGistGetFillFactor(relation))) / 100
}

/// ```c
/// #define SpGistBlockIsRoot(blkno) \
///     ((blkno) == SPGIST_ROOT_BLKNO || (blkno) == SPGIST_NULL_BLKNO)
/// ```
///
/// The int constants are converted to BlockNumber for the comparisons.
#[inline(always)]
pub fn SpGistBlockIsRoot(blkno: BlockNumber) -> bool {
    blkno == SPGIST_ROOT_BLKNO as BlockNumber || blkno == SPGIST_NULL_BLKNO as BlockNumber
}

/// ```c
/// #define SpGistBlockIsFixed(blkno) \
///     ((BlockNumber) (blkno) <= (BlockNumber) SPGIST_LAST_FIXED_BLKNO)
/// ```
#[inline(always)]
pub fn SpGistBlockIsFixed(blkno: BlockNumber) -> bool {
    blkno <= SPGIST_LAST_FIXED_BLKNO as BlockNumber
}

/// `#define SpGistPageGetOpaque(page) ((SpGistPageOpaque) PageGetSpecialPointer(page))`
#[inline(always)]
pub unsafe fn SpGistPageGetOpaque(page: Page) -> SpGistPageOpaque {
    PageGetSpecialPointer(page) as SpGistPageOpaque
}

/// `#define SpGistPageIsMeta(page) (SpGistPageGetOpaque(page)->flags & SPGIST_META)`
///
/// flags (uint16) is promoted to int; the result is an int.
#[inline(always)]
pub unsafe fn SpGistPageIsMeta(page: Page) -> c_int {
    (*SpGistPageGetOpaque(page)).flags as c_int & SPGIST_META
}

/// `#define SpGistPageIsDeleted(page) (SpGistPageGetOpaque(page)->flags & SPGIST_DELETED)`
#[inline(always)]
pub unsafe fn SpGistPageIsDeleted(page: Page) -> c_int {
    (*SpGistPageGetOpaque(page)).flags as c_int & SPGIST_DELETED
}

/// `#define SpGistPageIsLeaf(page) (SpGistPageGetOpaque(page)->flags & SPGIST_LEAF)`
#[inline(always)]
pub unsafe fn SpGistPageIsLeaf(page: Page) -> c_int {
    (*SpGistPageGetOpaque(page)).flags as c_int & SPGIST_LEAF
}

/// `#define SpGistPageStoresNulls(page) (SpGistPageGetOpaque(page)->flags & SPGIST_NULLS)`
#[inline(always)]
pub unsafe fn SpGistPageStoresNulls(page: Page) -> c_int {
    (*SpGistPageGetOpaque(page)).flags as c_int & SPGIST_NULLS
}

/// `#define SPGIST_MAGIC_NUMBER (0xBA0BABEE)`
///
/// A hexadecimal constant too large for int: its C type is unsigned int.
/// Bindgen gives it i64; blocklisted.
pub const SPGIST_MAGIC_NUMBER: c_uint = 0xBA0BABEE;

/// `#define SpGistPageGetMeta(p) ((SpGistMetaPageData *) PageGetContents(p))`
#[inline(always)]
pub unsafe fn SpGistPageGetMeta(p: Page) -> *mut SpGistMetaPageData {
    PageGetContents(p) as *mut SpGistMetaPageData
}

/// `#define SGITHDRSZ MAXALIGN(sizeof(SpGistInnerTupleData))`
///
/// A size_t (uintptr_t); blocklisted.
pub const SGITHDRSZ: usize = MAXALIGN(core::mem::size_of::<SpGistInnerTupleData>());

/// `#define _SGITDATA(x) (((char *) (x)) + SGITHDRSZ)`
#[inline(always)]
pub unsafe fn _SGITDATA(x: SpGistInnerTuple) -> *mut c_char {
    x.cast::<c_char>().wrapping_add(SGITHDRSZ)
}

/// `#define SGITDATAPTR(x) ((x)->prefixSize ? _SGITDATA(x) : NULL)`
#[inline(always)]
pub unsafe fn SGITDATAPTR(x: SpGistInnerTuple) -> *mut c_char {
    if SpGistInnerTupleData::prefixSize_raw(x) as c_int != 0 {
        _SGITDATA(x)
    } else {
        core::ptr::null_mut()
    }
}

/// `#define SGITNODEPTR(x) ((SpGistNodeTuple) (_SGITDATA(x) + (x)->prefixSize))`
///
/// prefixSize, a bit-field, is promoted to int.
#[inline(always)]
pub unsafe fn SGITNODEPTR(x: SpGistInnerTuple) -> SpGistNodeTuple {
    _SGITDATA(x).wrapping_offset(SpGistInnerTupleData::prefixSize_raw(x) as c_int as isize)
        as SpGistNodeTuple
}

/// `#define SGNTHDRSZ MAXALIGN(sizeof(SpGistNodeTupleData))`
///
/// A size_t (uintptr_t); blocklisted.
pub const SGNTHDRSZ: usize = MAXALIGN(core::mem::size_of::<SpGistNodeTupleData>());

/// `#define SGNTDATAPTR(x) (((char *) (x)) + SGNTHDRSZ)`
#[inline(always)]
pub unsafe fn SGNTDATAPTR(x: SpGistNodeTuple) -> *mut c_char {
    x.cast::<c_char>().wrapping_add(SGNTHDRSZ)
}

/// ```c
/// #define SGNTDATUM(x, s) ((s)->attLabelType.attbyval ? \
///                          *(Datum *) SGNTDATAPTR(x) : \
///                          PointerGetDatum(SGNTDATAPTR(x)))
/// ```
///
/// The by-value read is an unaligned read: a node tuple is maxaligned
/// wherever the C reads it this way, and the unaligned read gives the same
/// value without assuming that.
#[inline(always)]
pub unsafe fn SGNTDATUM(x: SpGistNodeTuple, s: *mut SpGistState) -> Datum {
    if (*s).attLabelType.attbyval {
        SGNTDATAPTR(x).cast::<Datum>().read_unaligned()
    } else {
        PointerGetDatum(SGNTDATAPTR(x))
    }
}

/// The C macros on `t_info` (`SGLT_GET_NEXTOFFSET` and the rest) are used
/// on leaf tuples and on dead tuples, which have `t_info` at the same
/// place.  This gives the twins the address of the field of either.
pub trait SGLTInfo {
    /// `&(x)->t_info`
    unsafe fn t_info_ptr(this: *mut Self) -> *mut uint16;
}

impl SGLTInfo for SpGistLeafTupleData {
    #[inline(always)]
    unsafe fn t_info_ptr(this: *mut Self) -> *mut uint16 {
        &raw mut (*this).t_info
    }
}

impl SGLTInfo for SpGistDeadTupleData {
    #[inline(always)]
    unsafe fn t_info_ptr(this: *mut Self) -> *mut uint16 {
        &raw mut (*this).t_info
    }
}

/// ```c
/// #define SGLT_GET_NEXTOFFSET(spgLeafTuple) \
///     ((spgLeafTuple)->t_info & 0x3FFF)
/// ```
///
/// t_info is promoted to int; the result is an int.
#[inline(always)]
pub unsafe fn SGLT_GET_NEXTOFFSET<T: SGLTInfo>(spgLeafTuple: *mut T) -> c_int {
    *T::t_info_ptr(spgLeafTuple) as c_int & 0x3FFF
}

/// ```c
/// #define SGLT_GET_HASNULLMASK(spgLeafTuple) \
///     (((spgLeafTuple)->t_info & 0x8000) ? true : false)
/// ```
#[inline(always)]
pub unsafe fn SGLT_GET_HASNULLMASK<T: SGLTInfo>(spgLeafTuple: *mut T) -> bool {
    /* `? true : false` on the int: the comparison with zero */
    (*T::t_info_ptr(spgLeafTuple) as c_int & 0x8000) != 0
}

/// ```c
/// #define SGLT_SET_NEXTOFFSET(spgLeafTuple, offsetNumber) \
///     ((spgLeafTuple)->t_info = \
///      ((spgLeafTuple)->t_info & 0xC000) | ((offsetNumber) & 0x3FFF))
/// ```
///
/// Computed in int (the caller writes the promotion of offsetNumber) and
/// converted to uint16 by the assignment.
#[inline(always)]
pub unsafe fn SGLT_SET_NEXTOFFSET<T: SGLTInfo>(spgLeafTuple: *mut T, offsetNumber: c_int) {
    let t_info: *mut uint16 = T::t_info_ptr(spgLeafTuple);
    *t_info = ((*t_info as c_int & 0xC000) | (offsetNumber & 0x3FFF)) as uint16;
}

/// ```c
/// #define SGLT_SET_HASNULLMASK(spgLeafTuple, hasnulls) \
///     ((spgLeafTuple)->t_info = \
///      ((spgLeafTuple)->t_info & 0x7FFF) | ((hasnulls) ? 0x8000 : 0))
/// ```
#[inline(always)]
pub unsafe fn SGLT_SET_HASNULLMASK<T: SGLTInfo>(spgLeafTuple: *mut T, hasnulls: bool) {
    let t_info: *mut uint16 = T::t_info_ptr(spgLeafTuple);
    *t_info = ((*t_info as c_int & 0x7FFF) | (if hasnulls { 0x8000 } else { 0 })) as uint16;
}

/// ```c
/// #define SGLTHDRSZ(hasnulls) \
///     ((hasnulls) ? MAXALIGN(sizeof(SpGistLeafTupleData) + \
///                            sizeof(IndexAttributeBitMapData)) : \
///      MAXALIGN(sizeof(SpGistLeafTupleData)))
/// ```
#[inline(always)]
pub fn SGLTHDRSZ(hasnulls: bool) -> usize {
    if hasnulls {
        MAXALIGN(
            core::mem::size_of::<SpGistLeafTupleData>()
                + core::mem::size_of::<IndexAttributeBitMapData>(),
        )
    } else {
        MAXALIGN(core::mem::size_of::<SpGistLeafTupleData>())
    }
}

/// `#define SGDTSIZE MAXALIGN(sizeof(SpGistDeadTupleData))`
///
/// A size_t (uintptr_t); blocklisted.
pub const SGDTSIZE: usize = MAXALIGN(core::mem::size_of::<SpGistDeadTupleData>());

/// ```c
/// #define SPGIST_PAGE_CAPACITY  \
///     MAXALIGN_DOWN(BLCKSZ - \
///                   SizeOfPageHeaderData - \
///                   MAXALIGN(sizeof(SpGistPageOpaqueData)))
/// ```
///
/// BLCKSZ (int) is converted to size_t for the subtraction; the result is
/// a size_t (uintptr_t).  Blocklisted.
pub const SPGIST_PAGE_CAPACITY: usize = MAXALIGN_DOWN(
    BLCKSZ as usize - SizeOfPageHeaderData - MAXALIGN(core::mem::size_of::<SpGistPageOpaqueData>()),
);

/// `#define GBUF_INNER_PARITY(x) ((x) % 3)`
///
/// The callers pass a BlockNumber; computed in that type.
#[inline(always)]
pub fn GBUF_INNER_PARITY(x: BlockNumber) -> BlockNumber {
    x % 3
}

/// `#define GBUF_REQ_LEAF(flags) (((flags) & GBUF_PARITY_MASK) == GBUF_LEAF)`
#[inline(always)]
pub fn GBUF_REQ_LEAF(flags: c_int) -> bool {
    (flags & GBUF_PARITY_MASK) == GBUF_LEAF
}

/// `#define GBUF_REQ_NULLS(flags) ((flags) & GBUF_NULLS)`
///
/// An int, nonzero when the flag is set.
#[inline(always)]
pub fn GBUF_REQ_NULLS(flags: c_int) -> c_int {
    flags & GBUF_NULLS
}

/// ```c
/// #define SGITDATUM(x, s)        ((x)->prefixSize ? \
///                              ((s)->attPrefixType.attbyval ? \
///                               *(Datum *) _SGITDATA(x) : \
///                               PointerGetDatum(_SGITDATA(x))) \
///                              : (Datum) 0)
/// ```
#[inline(always)]
pub unsafe fn SGITDATUM(x: SpGistInnerTuple, s: *const SpGistState) -> Datum {
    if SpGistInnerTupleData::prefixSize_raw(x) != 0 {
        if (*s).attPrefixType.attbyval {
            *(_SGITDATA(x) as *const Datum)
        } else {
            PointerGetDatum(_SGITDATA(x))
        }
    } else {
        0 as Datum
    }
}

/// The step of
///
/// ```c
/// #define SGITITERATE(x, i, nt)    \
///     for ((i) = 0, (nt) = SGITNODEPTR(x); \
///          (i) < (x)->nNodes; \
///          (i)++, (nt) = (SpGistNodeTuple) (((char *) (nt)) + IndexTupleSize(nt)))
/// ```
///
/// The loop itself is written out at each use (`i = 0; nt = SGITNODEPTR(x);
/// while i < SGITNNODES(x) { ...; i += 1; nt = SGITNEXTNODE(nt); }`).
#[inline(always)]
pub unsafe fn SGITNEXTNODE(nt: SpGistNodeTuple) -> SpGistNodeTuple {
    (nt as *mut c_char).add(IndexTupleSize(nt)) as SpGistNodeTuple
}

/// `(x)->nNodes`, the condition of SGITITERATE: a bit-field read, an int.
#[inline(always)]
pub unsafe fn SGITNNODES(x: SpGistInnerTuple) -> c_int {
    SpGistInnerTupleData::nNodes_raw(x) as c_int
}

/// `#define SGLTDATAPTR(x) (((char *) (x)) + SGLTHDRSZ(SGLT_GET_HASNULLMASK(x)))`
#[inline(always)]
pub unsafe fn SGLTDATAPTR(x: SpGistLeafTuple) -> *mut c_char {
    (x as *mut c_char).add(SGLTHDRSZ(SGLT_GET_HASNULLMASK(x)))
}

/// ```c
/// #define SGLTDATUM(x, s)        fetch_att(SGLTDATAPTR(x), \
///                                       (s)->attLeafType.attbyval, \
///                                       (s)->attLeafType.attlen)
/// ```
#[inline(always)]
pub unsafe fn SGLTDATUM(x: SpGistLeafTuple, s: *const SpGistState) -> Datum {
    fetch_att(
        SGLTDATAPTR(x),
        (*s).attLeafType.attbyval,
        (*s).attLeafType.attlen as c_int,
    )
}

/// ```c
/// #define STORE_STATE(s, d)  \
///     do { \
///         (d).redirectXid = (s)->redirectXid; \
///         (d).isBuild = (s)->isBuild; \
///     } while(0)
/// ```
///
/// The C macro takes d as an lvalue; the twin takes its address.
#[inline(always)]
pub unsafe fn STORE_STATE(s: *const SpGistState, d: *mut spgxlogState) {
    (*d).redirectXid = (*s).redirectXid;
    (*d).isBuild = (*s).isBuild;
}

/// ```c
/// #define SizeOfSpGistSearchItem(n_distances) \
///     (offsetof(SpGistSearchItem, distances) + sizeof(double) * (n_distances))
/// ```
///
/// n_distances is an int, converted to size_t.
#[inline(always)]
pub fn SizeOfSpGistSearchItem(n_distances: c_int) -> Size {
    core::mem::offset_of!(SpGistSearchItem, distances)
        .wrapping_add(core::mem::size_of::<f64>().wrapping_mul(n_distances as Size))
}

/// ```c
/// #define SpGistPageGetFreeSpace(p, n) \
///     (PageGetExactFreeSpace(p) + \
///      Min(SpGistPageGetOpaque(p)->nPlaceholder, n) * \
///      (SGDTSIZE + sizeof(ItemIdData)))
/// ```
///
/// Min of a uint16 and an int is an int; it is converted to size_t for the
/// multiplication.  Every caller passes n = 1, so nothing can wrap.
#[inline(always)]
pub unsafe fn SpGistPageGetFreeSpace(p: Page, n: c_int) -> Size {
    PageGetExactFreeSpace(p)
        + Min((*SpGistPageGetOpaque(p)).nPlaceholder as c_int, n) as Size
            * (SGDTSIZE + core::mem::size_of::<ItemIdData>())
}
