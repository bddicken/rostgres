//! Twins of the macros in src/include/access/gist.h.

use core::ffi::*;

use crate::*;

/// `#define GistPageGetOpaque(page) ( (GISTPageOpaque) PageGetSpecialPointer(page) )`
#[inline(always)]
pub unsafe fn GistPageGetOpaque(page: Page) -> GISTPageOpaque {
    PageGetSpecialPointer(page) as GISTPageOpaque
}

/// `#define GistPageIsLeaf(page) ( GistPageGetOpaque(page)->flags & F_LEAF)`
///
/// The result is an int: flags is a uint16, promoted to int before the mask
/// (`#define F_LEAF (1 << 0)`, an int) is applied.
#[inline(always)]
pub unsafe fn GistPageIsLeaf(page: Page) -> c_int {
    (*GistPageGetOpaque(page)).flags as c_int & F_LEAF
}

/// `#define GIST_LEAF(entry) (GistPageIsLeaf((entry)->page))`
#[inline(always)]
pub unsafe fn GIST_LEAF(entry: *const GISTENTRY) -> c_int {
    GistPageIsLeaf((*entry).page)
}

/// macro to initialize a GISTENTRY
///
/// ```c
/// #define gistentryinit(e, k, r, pg, o, l) \
///     do { (e).key = (k); (e).rel = (r); (e).page = (pg); \
///          (e).offset = (o); (e).leafkey = (l); } while (0)
/// ```
///
/// The C macro takes the entry as an lvalue; the twin takes its address.
#[inline(always)]
pub unsafe fn gistentryinit(
    e: *mut GISTENTRY,
    k: Datum,
    r: Relation,
    pg: Page,
    o: OffsetNumber,
    l: bool,
) {
    (*e).key = k;
    (*e).rel = r;
    (*e).page = pg;
    (*e).offset = o;
    (*e).leafkey = l;
}

/// Maximum size of index tuple which can be stored on a GiST page.
///
/// ```c
/// #define GISTMaxIndexTupleSize    \
///     MAXALIGN_DOWN((BLCKSZ - SizeOfPageHeaderData - sizeof(GISTPageOpaqueData)) / \
///                   4 - sizeof(ItemIdData))
/// ```
///
/// BLCKSZ (an int) is converted to size_t for the subtraction of
/// SizeOfPageHeaderData; the result is a uintptr_t from MAXALIGN_DOWN.
pub const GISTMaxIndexTupleSize: usize = MAXALIGN_DOWN(
    ((BLCKSZ as usize) - SizeOfPageHeaderData - size_of::<GISTPageOpaqueData>()) / 4
        - size_of::<ItemIdData>(),
);

/// `#define GISTMaxIndexKeySize (GISTMaxIndexTupleSize - MAXALIGN(sizeof(IndexTupleData)))`
pub const GISTMaxIndexKeySize: usize =
    GISTMaxIndexTupleSize - MAXALIGN(size_of::<IndexTupleData>());

/// `#define GistPageIsDeleted(page) ( GistPageGetOpaque(page)->flags & F_DELETED)`
///
/// The result is an int (flags promoted to int).
#[inline(always)]
pub unsafe fn GistPageIsDeleted(page: Page) -> c_int {
    (*GistPageGetOpaque(page)).flags as c_int & F_DELETED
}

/// `#define GistPageHasGarbage(page) ( GistPageGetOpaque(page)->flags & F_HAS_GARBAGE)`
#[inline(always)]
pub unsafe fn GistPageHasGarbage(page: Page) -> c_int {
    (*GistPageGetOpaque(page)).flags as c_int & F_HAS_GARBAGE
}

/// `#define GistMarkPageHasGarbage(page) ( GistPageGetOpaque(page)->flags |= F_HAS_GARBAGE)`
///
/// The compound assignment computes in int and stores the low 16 bits.
#[inline(always)]
pub unsafe fn GistMarkPageHasGarbage(page: Page) {
    let opaque = GistPageGetOpaque(page);
    (*opaque).flags = ((*opaque).flags as c_int | F_HAS_GARBAGE) as uint16;
}

/// `#define GistClearPageHasGarbage(page) ( GistPageGetOpaque(page)->flags &= ~F_HAS_GARBAGE)`
#[inline(always)]
pub unsafe fn GistClearPageHasGarbage(page: Page) {
    let opaque = GistPageGetOpaque(page);
    (*opaque).flags = ((*opaque).flags as c_int & !F_HAS_GARBAGE) as uint16;
}

/// `#define GistFollowRight(page) ( GistPageGetOpaque(page)->flags & F_FOLLOW_RIGHT)`
#[inline(always)]
pub unsafe fn GistFollowRight(page: Page) -> c_int {
    (*GistPageGetOpaque(page)).flags as c_int & F_FOLLOW_RIGHT
}

/// `#define GistMarkFollowRight(page) ( GistPageGetOpaque(page)->flags |= F_FOLLOW_RIGHT)`
#[inline(always)]
pub unsafe fn GistMarkFollowRight(page: Page) {
    let opaque = GistPageGetOpaque(page);
    (*opaque).flags = ((*opaque).flags as c_int | F_FOLLOW_RIGHT) as uint16;
}

/// `#define GistClearFollowRight(page) ( GistPageGetOpaque(page)->flags &= ~F_FOLLOW_RIGHT)`
#[inline(always)]
pub unsafe fn GistClearFollowRight(page: Page) {
    let opaque = GistPageGetOpaque(page);
    (*opaque).flags = ((*opaque).flags as c_int & !F_FOLLOW_RIGHT) as uint16;
}

/// `#define GistPageGetNSN(page) ( PageXLogRecPtrGet(&GistPageGetOpaque(page)->nsn))`
#[inline(always)]
pub unsafe fn GistPageGetNSN(page: Page) -> XLogRecPtr {
    PageXLogRecPtrGet(&raw const (*GistPageGetOpaque(page)).nsn)
}

/// `#define GistPageSetNSN(page, val) ( PageXLogRecPtrSet(&GistPageGetOpaque(page)->nsn, val))`
#[inline(always)]
pub unsafe fn GistPageSetNSN(page: Page, val: XLogRecPtr) {
    PageXLogRecPtrSet(&raw mut (*GistPageGetOpaque(page)).nsn, val)
}

/// ```c
/// static inline void
/// GistPageSetDeleted(Page page, FullTransactionId deletexid)
/// {
///     Assert(PageIsEmpty(page));
///
///     GistPageGetOpaque(page)->flags |= F_DELETED;
///     ((PageHeader) page)->pd_lower = MAXALIGN(SizeOfPageHeaderData) + sizeof(GISTDeletedPageContents);
///
///     ((GISTDeletedPageContents *) PageGetContents(page))->deleteXid = deletexid;
/// }
/// ```
///
/// The size_t sum is stored in pd_lower (a uint16 LocationIndex).
#[inline(always)]
pub unsafe fn GistPageSetDeleted(page: Page, deletexid: FullTransactionId) {
    Assert!(PageIsEmpty(page));

    let opaque = GistPageGetOpaque(page);
    (*opaque).flags = ((*opaque).flags as c_int | F_DELETED) as uint16;
    (*(page as PageHeader)).pd_lower =
        (MAXALIGN(SizeOfPageHeaderData) + size_of::<GISTDeletedPageContents>()) as LocationIndex;

    (*(PageGetContents(page) as *mut GISTDeletedPageContents)).deleteXid = deletexid;
}

/// ```c
/// static inline FullTransactionId
/// GistPageGetDeleteXid(Page page)
/// {
///     Assert(GistPageIsDeleted(page));
///
///     /* Is the deleteXid field present? */
///     if (((PageHeader) page)->pd_lower >= MAXALIGN(SizeOfPageHeaderData) +
///         offsetof(GISTDeletedPageContents, deleteXid) + sizeof(FullTransactionId))
///     {
///         return ((GISTDeletedPageContents *) PageGetContents(page))->deleteXid;
///     }
///     else
///         return FullTransactionIdFromEpochAndXid(0, FirstNormalTransactionId);
/// }
/// ```
///
/// pd_lower (uint16) is converted to size_t for the comparison.
#[inline(always)]
pub unsafe fn GistPageGetDeleteXid(page: Page) -> FullTransactionId {
    Assert!(GistPageIsDeleted(page) != 0);

    /* Is the deleteXid field present? */
    if (*(page as PageHeader)).pd_lower as usize
        >= MAXALIGN(SizeOfPageHeaderData)
            + core::mem::offset_of!(GISTDeletedPageContents, deleteXid)
            + size_of::<FullTransactionId>()
    {
        (*(PageGetContents(page) as *mut GISTDeletedPageContents)).deleteXid
    } else {
        FullTransactionIdFromEpochAndXid(0, FirstNormalTransactionId)
    }
}

/// `#define GEVHDRSZ (offsetof(GistEntryVector, vector))` (a size_t)
pub const GEVHDRSZ: usize = core::mem::offset_of!(GistEntryVector, vector);

/// `#define GistBuildLSN ((XLogRecPtr) 1)`
pub const GistBuildLSN: XLogRecPtr = 1;
