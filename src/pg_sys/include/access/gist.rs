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
