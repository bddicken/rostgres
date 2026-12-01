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
