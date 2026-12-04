//! Twins of the macros and inline functions in src/include/access/nbtree.h.
//!
//! Constants whose C definition has a cast, `sizeof` or `offsetof`
//! (`BTMaxItemSize`, `BTMaxItemSizeNoHeapTid`, `MaxTIDsPerBTreePage`,
//! `P_HIKEY`, `P_FIRSTKEY`) are blocklisted in build.rs and defined here
//! with their C types.  Every other constant of the header is a plain int
//! literal (or an int expression of such literals, or `BUFFER_LOCK_SHARE`
//! and `BUFFER_LOCK_EXCLUSIVE`, enumeration constants, which have type int
//! in C) and comes from bindgen as an `i32`, which is its C type.
//!
//! The page macros read the special space and the page contents through raw
//! pointers only: these pages live in shared buffers.

use core::ffi::*;

use crate::*;

/// `#define BTPageGetOpaque(page) ((BTPageOpaque) PageGetSpecialPointer(page))`
#[inline(always)]
pub unsafe fn BTPageGetOpaque(page: Page) -> BTPageOpaque {
    PageGetSpecialPointer(page) as BTPageOpaque
}

/// ```c
/// #define BTPageGetMeta(p) \
///     ((BTMetaPageData *) PageGetContents(p))
/// ```
#[inline(always)]
pub unsafe fn BTPageGetMeta(p: Page) -> *mut BTMetaPageData {
    PageGetContents(p) as *mut BTMetaPageData
}

/// Maximum size of a btree index entry, including its tuple header.
///
/// ```c
/// #define BTMaxItemSize \
///     (MAXALIGN_DOWN((BLCKSZ - \
///                     MAXALIGN(SizeOfPageHeaderData + 3*sizeof(ItemIdData)) - \
///                     MAXALIGN(sizeof(BTPageOpaqueData))) / 3) - \
///                     MAXALIGN(sizeof(ItemPointerData)))
/// ```
///
/// `BLCKSZ - MAXALIGN(...)` is computed in uintptr_t (MAXALIGN's type), and
/// so is the rest: a size_t.  Blocklisted.
pub const BTMaxItemSize: usize = MAXALIGN_DOWN(
    (BLCKSZ as usize
        - MAXALIGN(SizeOfPageHeaderData + 3 * size_of::<ItemIdData>())
        - MAXALIGN(size_of::<BTPageOpaqueData>()))
        / 3,
) - MAXALIGN(size_of::<ItemPointerData>());

/// ```c
/// #define BTMaxItemSizeNoHeapTid \
///     MAXALIGN_DOWN((BLCKSZ - \
///                    MAXALIGN(SizeOfPageHeaderData + 3*sizeof(ItemIdData)) - \
///                    MAXALIGN(sizeof(BTPageOpaqueData))) / 3)
/// ```
///
/// A size_t (uintptr_t).  Blocklisted.
pub const BTMaxItemSizeNoHeapTid: usize = MAXALIGN_DOWN(
    (BLCKSZ as usize
        - MAXALIGN(SizeOfPageHeaderData + 3 * size_of::<ItemIdData>())
        - MAXALIGN(size_of::<BTPageOpaqueData>()))
        / 3,
);

/// ```c
/// #define MaxTIDsPerBTreePage \
///     (int) ((BLCKSZ - SizeOfPageHeaderData - sizeof(BTPageOpaqueData)) / \
///            sizeof(ItemPointerData))
/// ```
///
/// Computed in size_t, cast to int.  Blocklisted.
pub const MaxTIDsPerBTreePage: c_int =
    ((BLCKSZ as usize - SizeOfPageHeaderData - size_of::<BTPageOpaqueData>())
        / size_of::<ItemPointerData>()) as c_int;

/// `#define P_LEFTMOST(opaque) ((opaque)->btpo_prev == P_NONE)`
///
/// An int 0/1 in C; P_NONE (int 0) is converted to BlockNumber for the test.
#[inline(always)]
pub unsafe fn P_LEFTMOST(opaque: BTPageOpaque) -> c_int {
    ((*opaque).btpo_prev == P_NONE as BlockNumber) as c_int
}

/// `#define P_RIGHTMOST(opaque) ((opaque)->btpo_next == P_NONE)`
///
/// An int 0/1 in C.
#[inline(always)]
pub unsafe fn P_RIGHTMOST(opaque: BTPageOpaque) -> c_int {
    ((*opaque).btpo_next == P_NONE as BlockNumber) as c_int
}

/// `#define P_ISLEAF(opaque) (((opaque)->btpo_flags & BTP_LEAF) != 0)`
///
/// btpo_flags (uint16) is promoted to int; the result is an int 0/1.
#[inline(always)]
pub unsafe fn P_ISLEAF(opaque: BTPageOpaque) -> c_int {
    (((*opaque).btpo_flags as c_int & BTP_LEAF) != 0) as c_int
}

/// `#define P_ISROOT(opaque) (((opaque)->btpo_flags & BTP_ROOT) != 0)`
#[inline(always)]
pub unsafe fn P_ISROOT(opaque: BTPageOpaque) -> c_int {
    (((*opaque).btpo_flags as c_int & BTP_ROOT) != 0) as c_int
}

/// `#define P_ISDELETED(opaque) (((opaque)->btpo_flags & BTP_DELETED) != 0)`
#[inline(always)]
pub unsafe fn P_ISDELETED(opaque: BTPageOpaque) -> c_int {
    (((*opaque).btpo_flags as c_int & BTP_DELETED) != 0) as c_int
}

/// `#define P_ISMETA(opaque) (((opaque)->btpo_flags & BTP_META) != 0)`
#[inline(always)]
pub unsafe fn P_ISMETA(opaque: BTPageOpaque) -> c_int {
    (((*opaque).btpo_flags as c_int & BTP_META) != 0) as c_int
}

/// `#define P_ISHALFDEAD(opaque) (((opaque)->btpo_flags & BTP_HALF_DEAD) != 0)`
#[inline(always)]
pub unsafe fn P_ISHALFDEAD(opaque: BTPageOpaque) -> c_int {
    (((*opaque).btpo_flags as c_int & BTP_HALF_DEAD) != 0) as c_int
}

/// `#define P_IGNORE(opaque) (((opaque)->btpo_flags & (BTP_DELETED|BTP_HALF_DEAD)) != 0)`
#[inline(always)]
pub unsafe fn P_IGNORE(opaque: BTPageOpaque) -> c_int {
    (((*opaque).btpo_flags as c_int & (BTP_DELETED | BTP_HALF_DEAD)) != 0) as c_int
}

/// `#define P_HAS_GARBAGE(opaque) (((opaque)->btpo_flags & BTP_HAS_GARBAGE) != 0)`
#[inline(always)]
pub unsafe fn P_HAS_GARBAGE(opaque: BTPageOpaque) -> c_int {
    (((*opaque).btpo_flags as c_int & BTP_HAS_GARBAGE) != 0) as c_int
}

/// `#define P_INCOMPLETE_SPLIT(opaque) (((opaque)->btpo_flags & BTP_INCOMPLETE_SPLIT) != 0)`
#[inline(always)]
pub unsafe fn P_INCOMPLETE_SPLIT(opaque: BTPageOpaque) -> c_int {
    (((*opaque).btpo_flags as c_int & BTP_INCOMPLETE_SPLIT) != 0) as c_int
}

/// `#define P_HAS_FULLXID(opaque) (((opaque)->btpo_flags & BTP_HAS_FULLXID) != 0)`
#[inline(always)]
pub unsafe fn P_HAS_FULLXID(opaque: BTPageOpaque) -> c_int {
    (((*opaque).btpo_flags as c_int & BTP_HAS_FULLXID) != 0) as c_int
}

/// ```c
/// static inline void
/// BTPageSetDeleted(Page page, FullTransactionId safexid)
/// {
///     BTPageOpaque opaque;
///     PageHeader  header;
///     BTDeletedPageData *contents;
///
///     opaque = BTPageGetOpaque(page);
///     header = ((PageHeader) page);
///
///     opaque->btpo_flags &= ~BTP_HALF_DEAD;
///     opaque->btpo_flags |= BTP_DELETED | BTP_HAS_FULLXID;
///     header->pd_lower = MAXALIGN(SizeOfPageHeaderData) +
///         sizeof(BTDeletedPageData);
///     header->pd_upper = header->pd_special;
///
///     /* Set safexid in deleted page */
///     contents = ((BTDeletedPageData *) PageGetContents(page));
///     contents->safexid = safexid;
/// }
/// ```
///
/// The flag updates are computed in int and stored back into the uint16; the
/// size_t sum is converted to LocationIndex (uint16) by the assignment.
#[inline(always)]
pub unsafe fn BTPageSetDeleted(page: Page, safexid: FullTransactionId) {
    let opaque: BTPageOpaque;
    let header: PageHeader;
    let contents: *mut BTDeletedPageData;

    opaque = BTPageGetOpaque(page);
    header = page as PageHeader;

    (*opaque).btpo_flags = ((*opaque).btpo_flags as c_int & !BTP_HALF_DEAD) as uint16;
    (*opaque).btpo_flags =
        ((*opaque).btpo_flags as c_int | (BTP_DELETED | BTP_HAS_FULLXID)) as uint16;
    (*header).pd_lower =
        (MAXALIGN(SizeOfPageHeaderData) + size_of::<BTDeletedPageData>()) as LocationIndex;
    (*header).pd_upper = (*header).pd_special;

    /* Set safexid in deleted page */
    contents = PageGetContents(page) as *mut BTDeletedPageData;
    (*contents).safexid = safexid;
}

/// ```c
/// static inline FullTransactionId
/// BTPageGetDeleteXid(Page page)
/// {
///     BTPageOpaque opaque;
///     BTDeletedPageData *contents;
///
///     /* We only expect to be called with a deleted page */
///     Assert(!PageIsNew(page));
///     opaque = BTPageGetOpaque(page);
///     Assert(P_ISDELETED(opaque));
///
///     /* pg_upgrade'd deleted page -- must be safe to recycle now */
///     if (!P_HAS_FULLXID(opaque))
///         return FirstNormalFullTransactionId;
///
///     /* Get safexid from deleted page */
///     contents = ((BTDeletedPageData *) PageGetContents(page));
///     return contents->safexid;
/// }
/// ```
#[inline(always)]
pub unsafe fn BTPageGetDeleteXid(page: Page) -> FullTransactionId {
    let opaque: BTPageOpaque;
    let contents: *mut BTDeletedPageData;

    /* We only expect to be called with a deleted page */
    Assert!(!PageIsNew(page));
    opaque = BTPageGetOpaque(page);
    Assert!(P_ISDELETED(opaque) != 0);

    /* pg_upgrade'd deleted page -- must be safe to recycle now */
    if P_HAS_FULLXID(opaque) == 0 {
        return FirstNormalFullTransactionId;
    }

    /* Get safexid from deleted page */
    contents = PageGetContents(page) as *mut BTDeletedPageData;
    (*contents).safexid
}

/// Is an existing page recyclable?
///
/// ```c
/// static inline bool
/// BTPageIsRecyclable(Page page, Relation heaprel)
/// {
///     BTPageOpaque opaque;
///
///     Assert(!PageIsNew(page));
///     Assert(heaprel != NULL);
///
///     /* Recycling okay iff page is deleted and safexid is old enough */
///     opaque = BTPageGetOpaque(page);
///     if (P_ISDELETED(opaque))
///     {
///         FullTransactionId safexid = BTPageGetDeleteXid(page);
///
///         return GlobalVisCheckRemovableFullXid(heaprel, safexid);
///     }
///
///     return false;
/// }
/// ```
#[inline(always)]
pub unsafe fn BTPageIsRecyclable(page: Page, heaprel: Relation) -> bool {
    let opaque: BTPageOpaque;

    Assert!(!PageIsNew(page));
    Assert!(!heaprel.is_null());

    /* Recycling okay iff page is deleted and safexid is old enough */
    opaque = BTPageGetOpaque(page);
    if P_ISDELETED(opaque) != 0 {
        let safexid: FullTransactionId = BTPageGetDeleteXid(page);

        /*
         * The page was deleted, but when? If it was just deleted, a scan
         * might have seen the downlink to it, and will read the page later.
         * As long as that can happen, we must keep the deleted page around as
         * a tombstone.
         *
         * For that check if the deletion XID could still be visible to
         * anyone. If not, then no scan that's still in progress could have
         * seen its downlink, and we can recycle it.
         */
        return GlobalVisCheckRemovableFullXid(heaprel, safexid);
    }

    false
}

/// `#define P_HIKEY ((OffsetNumber) 1)`; blocklisted.
pub const P_HIKEY: OffsetNumber = 1;

/// `#define P_FIRSTKEY ((OffsetNumber) 2)`; blocklisted.
pub const P_FIRSTKEY: OffsetNumber = 2;

/// `#define P_FIRSTDATAKEY(opaque) (P_RIGHTMOST(opaque) ? P_HIKEY : P_FIRSTKEY)`
///
/// Both arms are OffsetNumber (unsigned short), and the usual arithmetic
/// conversions of `?:` promote them: the C expression is an int.  Callers
/// that store it in an OffsetNumber write the conversion.
#[inline(always)]
pub unsafe fn P_FIRSTDATAKEY(opaque: BTPageOpaque) -> c_int {
    if P_RIGHTMOST(opaque) != 0 {
        P_HIKEY as c_int
    } else {
        P_FIRSTKEY as c_int
    }
}

/* StaticAssertDecl(BT_OFFSET_MASK >= INDEX_MAX_KEYS, ...) */
const _: () = assert!(
    BT_OFFSET_MASK >= INDEX_MAX_KEYS,
    "BT_OFFSET_MASK can't fit INDEX_MAX_KEYS"
);

/// Note: BTreeTupleIsPivot() can have false negatives (but not false
/// positives) when used with !heapkeyspace indexes
///
/// ```c
/// static inline bool
/// BTreeTupleIsPivot(IndexTuple itup)
/// {
///     if ((itup->t_info & INDEX_ALT_TID_MASK) == 0)
///         return false;
///     /* absence of BT_IS_POSTING in offset number indicates pivot tuple */
///     if ((ItemPointerGetOffsetNumberNoCheck(&itup->t_tid) & BT_IS_POSTING) != 0)
///         return false;
///
///     return true;
/// }
/// ```
#[inline(always)]
pub unsafe fn BTreeTupleIsPivot(itup: IndexTuple) -> bool {
    if ((*itup).t_info as c_int & INDEX_ALT_TID_MASK) == 0 {
        return false;
    }
    /* absence of BT_IS_POSTING in offset number indicates pivot tuple */
    if (ItemPointerGetOffsetNumberNoCheck(&raw const (*itup).t_tid) as c_int & BT_IS_POSTING) != 0 {
        return false;
    }

    true
}

/// ```c
/// static inline bool
/// BTreeTupleIsPosting(IndexTuple itup)
/// {
///     if ((itup->t_info & INDEX_ALT_TID_MASK) == 0)
///         return false;
///     /* presence of BT_IS_POSTING in offset number indicates posting tuple */
///     if ((ItemPointerGetOffsetNumberNoCheck(&itup->t_tid) & BT_IS_POSTING) == 0)
///         return false;
///
///     return true;
/// }
/// ```
#[inline(always)]
pub unsafe fn BTreeTupleIsPosting(itup: IndexTuple) -> bool {
    if ((*itup).t_info as c_int & INDEX_ALT_TID_MASK) == 0 {
        return false;
    }
    /* presence of BT_IS_POSTING in offset number indicates posting tuple */
    if (ItemPointerGetOffsetNumberNoCheck(&raw const (*itup).t_tid) as c_int & BT_IS_POSTING) == 0 {
        return false;
    }

    true
}

/// ```c
/// static inline void
/// BTreeTupleSetPosting(IndexTuple itup, uint16 nhtids, int postingoffset)
/// {
///     Assert(nhtids > 1);
///     Assert((nhtids & BT_STATUS_OFFSET_MASK) == 0);
///     Assert((size_t) postingoffset == MAXALIGN(postingoffset));
///     Assert(postingoffset < INDEX_SIZE_MASK);
///     Assert(!BTreeTupleIsPivot(itup));
///
///     itup->t_info |= INDEX_ALT_TID_MASK;
///     ItemPointerSetOffsetNumber(&itup->t_tid, (nhtids | BT_IS_POSTING));
///     ItemPointerSetBlockNumber(&itup->t_tid, postingoffset);
/// }
/// ```
///
/// `nhtids | BT_IS_POSTING` is an int, converted to OffsetNumber by the
/// call; `postingoffset` is converted to BlockNumber.
#[inline(always)]
pub unsafe fn BTreeTupleSetPosting(itup: IndexTuple, nhtids: uint16, postingoffset: c_int) {
    Assert!(nhtids > 1);
    Assert!((nhtids as c_int & BT_STATUS_OFFSET_MASK) == 0);
    Assert!(postingoffset as usize == MAXALIGN(postingoffset as usize));
    Assert!(postingoffset < INDEX_SIZE_MASK);
    Assert!(!BTreeTupleIsPivot(itup));

    (*itup).t_info = ((*itup).t_info as c_int | INDEX_ALT_TID_MASK) as c_ushort;
    ItemPointerSetOffsetNumber(
        &raw mut (*itup).t_tid,
        (nhtids as c_int | BT_IS_POSTING) as OffsetNumber,
    );
    ItemPointerSetBlockNumber(&raw mut (*itup).t_tid, postingoffset as BlockNumber);
}

/// ```c
/// static inline uint16
/// BTreeTupleGetNPosting(IndexTuple posting)
/// {
///     OffsetNumber existing;
///
///     Assert(BTreeTupleIsPosting(posting));
///
///     existing = ItemPointerGetOffsetNumberNoCheck(&posting->t_tid);
///     return (existing & BT_OFFSET_MASK);
/// }
/// ```
#[inline(always)]
pub unsafe fn BTreeTupleGetNPosting(posting: IndexTuple) -> uint16 {
    let existing: OffsetNumber;

    Assert!(BTreeTupleIsPosting(posting));

    existing = ItemPointerGetOffsetNumberNoCheck(&raw const (*posting).t_tid);
    (existing as c_int & BT_OFFSET_MASK) as uint16
}

/// ```c
/// static inline uint32
/// BTreeTupleGetPostingOffset(IndexTuple posting)
/// {
///     Assert(BTreeTupleIsPosting(posting));
///
///     return ItemPointerGetBlockNumberNoCheck(&posting->t_tid);
/// }
/// ```
#[inline(always)]
pub unsafe fn BTreeTupleGetPostingOffset(posting: IndexTuple) -> uint32 {
    Assert!(BTreeTupleIsPosting(posting));

    ItemPointerGetBlockNumberNoCheck(&raw const (*posting).t_tid)
}

/// ```c
/// static inline ItemPointer
/// BTreeTupleGetPosting(IndexTuple posting)
/// {
///     return (ItemPointer) ((char *) posting +
///                           BTreeTupleGetPostingOffset(posting));
/// }
/// ```
#[inline(always)]
pub unsafe fn BTreeTupleGetPosting(posting: IndexTuple) -> ItemPointer {
    (posting as *mut c_char).wrapping_add(BTreeTupleGetPostingOffset(posting) as usize)
        as ItemPointer
}

/// ```c
/// static inline ItemPointer
/// BTreeTupleGetPostingN(IndexTuple posting, int n)
/// {
///     return BTreeTupleGetPosting(posting) + n;
/// }
/// ```
#[inline(always)]
pub unsafe fn BTreeTupleGetPostingN(posting: IndexTuple, n: c_int) -> ItemPointer {
    BTreeTupleGetPosting(posting).wrapping_offset(n as isize)
}

/// Get/set downlink block number in pivot tuple.
///
/// ```c
/// static inline BlockNumber
/// BTreeTupleGetDownLink(IndexTuple pivot)
/// {
///     return ItemPointerGetBlockNumberNoCheck(&pivot->t_tid);
/// }
/// ```
#[inline(always)]
pub unsafe fn BTreeTupleGetDownLink(pivot: IndexTuple) -> BlockNumber {
    ItemPointerGetBlockNumberNoCheck(&raw const (*pivot).t_tid)
}

/// ```c
/// static inline void
/// BTreeTupleSetDownLink(IndexTuple pivot, BlockNumber blkno)
/// {
///     ItemPointerSetBlockNumber(&pivot->t_tid, blkno);
/// }
/// ```
#[inline(always)]
pub unsafe fn BTreeTupleSetDownLink(pivot: IndexTuple, blkno: BlockNumber) {
    ItemPointerSetBlockNumber(&raw mut (*pivot).t_tid, blkno);
}

/// Get number of attributes within tuple.
///
/// ```c
/// #define BTreeTupleGetNAtts(itup, rel)   \
///     ( \
///         (BTreeTupleIsPivot(itup)) ? \
///         ( \
///             ItemPointerGetOffsetNumberNoCheck(&(itup)->t_tid) & BT_OFFSET_MASK \
///         ) \
///         : \
///         IndexRelationGetNumberOfAttributes(rel) \
///     )
/// ```
///
/// The first arm is an int, the second an int16: the expression is an int.
#[inline(always)]
pub unsafe fn BTreeTupleGetNAtts(itup: IndexTuple, rel: Relation) -> c_int {
    if BTreeTupleIsPivot(itup) {
        ItemPointerGetOffsetNumberNoCheck(&raw const (*itup).t_tid) as c_int & BT_OFFSET_MASK
    } else {
        IndexRelationGetNumberOfAttributes(rel) as c_int
    }
}

/// Set number of key attributes in tuple.
///
/// ```c
/// static inline void
/// BTreeTupleSetNAtts(IndexTuple itup, uint16 nkeyatts, bool heaptid)
/// {
///     Assert(nkeyatts <= INDEX_MAX_KEYS);
///     Assert((nkeyatts & BT_STATUS_OFFSET_MASK) == 0);
///     Assert(!heaptid || nkeyatts > 0);
///     Assert(!BTreeTupleIsPivot(itup) || nkeyatts == 0);
///
///     itup->t_info |= INDEX_ALT_TID_MASK;
///
///     if (heaptid)
///         nkeyatts |= BT_PIVOT_HEAP_TID_ATTR;
///
///     /* BT_IS_POSTING bit is deliberately unset here */
///     ItemPointerSetOffsetNumber(&itup->t_tid, nkeyatts);
///     Assert(BTreeTupleIsPivot(itup));
/// }
/// ```
#[inline(always)]
pub unsafe fn BTreeTupleSetNAtts(itup: IndexTuple, mut nkeyatts: uint16, heaptid: bool) {
    Assert!(nkeyatts as c_int <= INDEX_MAX_KEYS);
    Assert!((nkeyatts as c_int & BT_STATUS_OFFSET_MASK) == 0);
    Assert!(!heaptid || nkeyatts > 0);
    Assert!(!BTreeTupleIsPivot(itup) || nkeyatts == 0);

    (*itup).t_info = ((*itup).t_info as c_int | INDEX_ALT_TID_MASK) as c_ushort;

    if heaptid {
        nkeyatts = (nkeyatts as c_int | BT_PIVOT_HEAP_TID_ATTR) as uint16;
    }

    /* BT_IS_POSTING bit is deliberately unset here */
    ItemPointerSetOffsetNumber(&raw mut (*itup).t_tid, nkeyatts);
    Assert!(BTreeTupleIsPivot(itup));
}

/// Get/set leaf page's "top parent" link from its high key.  Used during
/// page deletion.
///
/// ```c
/// static inline BlockNumber
/// BTreeTupleGetTopParent(IndexTuple leafhikey)
/// {
///     return ItemPointerGetBlockNumberNoCheck(&leafhikey->t_tid);
/// }
/// ```
#[inline(always)]
pub unsafe fn BTreeTupleGetTopParent(leafhikey: IndexTuple) -> BlockNumber {
    ItemPointerGetBlockNumberNoCheck(&raw const (*leafhikey).t_tid)
}

/// ```c
/// static inline void
/// BTreeTupleSetTopParent(IndexTuple leafhikey, BlockNumber blkno)
/// {
///     ItemPointerSetBlockNumber(&leafhikey->t_tid, blkno);
///     BTreeTupleSetNAtts(leafhikey, 0, false);
/// }
/// ```
#[inline(always)]
pub unsafe fn BTreeTupleSetTopParent(leafhikey: IndexTuple, blkno: BlockNumber) {
    ItemPointerSetBlockNumber(&raw mut (*leafhikey).t_tid, blkno);
    BTreeTupleSetNAtts(leafhikey, 0, false);
}

/// Get tiebreaker heap TID attribute, if any.
///
/// This returns the first/lowest heap TID in the case of a posting list
/// tuple.
///
/// ```c
/// static inline ItemPointer
/// BTreeTupleGetHeapTID(IndexTuple itup)
/// {
///     if (BTreeTupleIsPivot(itup))
///     {
///         /* Pivot tuple heap TID representation? */
///         if ((ItemPointerGetOffsetNumberNoCheck(&itup->t_tid) &
///              BT_PIVOT_HEAP_TID_ATTR) != 0)
///             return (ItemPointer) ((char *) itup + IndexTupleSize(itup) -
///                                   sizeof(ItemPointerData));
///
///         /* Heap TID attribute was truncated */
///         return NULL;
///     }
///     else if (BTreeTupleIsPosting(itup))
///         return BTreeTupleGetPosting(itup);
///
///     return &itup->t_tid;
/// }
/// ```
#[inline(always)]
pub unsafe fn BTreeTupleGetHeapTID(itup: IndexTuple) -> ItemPointer {
    if BTreeTupleIsPivot(itup) {
        /* Pivot tuple heap TID representation? */
        if (ItemPointerGetOffsetNumberNoCheck(&raw const (*itup).t_tid) as c_int
            & BT_PIVOT_HEAP_TID_ATTR)
            != 0
        {
            return (itup as *mut c_char)
                .wrapping_add(IndexTupleSize(itup))
                .wrapping_sub(size_of::<ItemPointerData>()) as ItemPointer;
        }

        /* Heap TID attribute was truncated */
        return core::ptr::null_mut();
    } else if BTreeTupleIsPosting(itup) {
        return BTreeTupleGetPosting(itup);
    }

    &raw mut (*itup).t_tid
}

/// Get maximum heap TID attribute, which could be the only TID in the case
/// of a non-pivot tuple that does not have a posting list.
///
/// ```c
/// static inline ItemPointer
/// BTreeTupleGetMaxHeapTID(IndexTuple itup)
/// {
///     Assert(!BTreeTupleIsPivot(itup));
///
///     if (BTreeTupleIsPosting(itup))
///     {
///         uint16      nposting = BTreeTupleGetNPosting(itup);
///
///         return BTreeTupleGetPostingN(itup, nposting - 1);
///     }
///
///     return &itup->t_tid;
/// }
/// ```
///
/// `nposting - 1` is computed in int.
#[inline(always)]
pub unsafe fn BTreeTupleGetMaxHeapTID(itup: IndexTuple) -> ItemPointer {
    Assert!(!BTreeTupleIsPivot(itup));

    if BTreeTupleIsPosting(itup) {
        let nposting: uint16 = BTreeTupleGetNPosting(itup);

        return BTreeTupleGetPostingN(itup, (nposting as c_int).wrapping_sub(1));
    }

    &raw mut (*itup).t_tid
}

/// `#define BTCommuteStrategyNumber(strat) (BTMaxStrategyNumber + 1 - (strat))`
///
/// Callers pass a StrategyNumber (uint16), which is promoted to int: the
/// expression is an int.  The caller writes the conversion of `strat`.
#[inline(always)]
pub fn BTCommuteStrategyNumber(strat: c_int) -> c_int {
    (BTMaxStrategyNumber + 1).wrapping_sub(strat)
}

/// ```c
/// #define BTScanPosIsPinned(scanpos) \
/// ( \
///     AssertMacro(BlockNumberIsValid((scanpos).currPage) || \
///                 !BufferIsValid((scanpos).buf)), \
///     BufferIsValid((scanpos).buf) \
/// )
/// ```
///
/// The C takes the struct as an lvalue; the twin takes its address.
#[inline(always)]
pub unsafe fn BTScanPosIsPinned(scanpos: BTScanPos) -> bool {
    Assert!(BlockNumberIsValid((*scanpos).currPage) || !BufferIsValid((*scanpos).buf));
    BufferIsValid((*scanpos).buf)
}

/// ```c
/// #define BTScanPosUnpin(scanpos) \
///     do { \
///         ReleaseBuffer((scanpos).buf); \
///         (scanpos).buf = InvalidBuffer; \
///     } while (0)
/// ```
#[inline(always)]
pub unsafe fn BTScanPosUnpin(scanpos: BTScanPos) {
    ReleaseBuffer((*scanpos).buf);
    (*scanpos).buf = InvalidBuffer;
}

/// ```c
/// #define BTScanPosUnpinIfPinned(scanpos) \
///     do { \
///         if (BTScanPosIsPinned(scanpos)) \
///             BTScanPosUnpin(scanpos); \
///     } while (0)
/// ```
#[inline(always)]
pub unsafe fn BTScanPosUnpinIfPinned(scanpos: BTScanPos) {
    if BTScanPosIsPinned(scanpos) {
        BTScanPosUnpin(scanpos);
    }
}

/// ```c
/// #define BTScanPosIsValid(scanpos) \
/// ( \
///     AssertMacro(BlockNumberIsValid((scanpos).currPage) || \
///                 !BufferIsValid((scanpos).buf)), \
///     BlockNumberIsValid((scanpos).currPage) \
/// )
/// ```
#[inline(always)]
pub unsafe fn BTScanPosIsValid(scanpos: BTScanPos) -> bool {
    Assert!(BlockNumberIsValid((*scanpos).currPage) || !BufferIsValid((*scanpos).buf));
    BlockNumberIsValid((*scanpos).currPage)
}

/// ```c
/// #define BTScanPosInvalidate(scanpos) \
///     do { \
///         (scanpos).buf = InvalidBuffer; \
///         (scanpos).currPage = InvalidBlockNumber; \
///     } while (0)
/// ```
#[inline(always)]
pub unsafe fn BTScanPosInvalidate(scanpos: BTScanPos) {
    (*scanpos).buf = InvalidBuffer;
    (*scanpos).currPage = InvalidBlockNumber;
}

/// ```c
/// #define BTGetFillFactor(relation) \
///     (AssertMacro(relation->rd_rel->relkind == RELKIND_INDEX && \
///                  relation->rd_rel->relam == BTREE_AM_OID), \
///      (relation)->rd_options ? \
///      ((BTOptions *) (relation)->rd_options)->fillfactor : \
///      BTREE_DEFAULT_FILLFACTOR)
/// ```
#[inline(always)]
pub unsafe fn BTGetFillFactor(relation: Relation) -> c_int {
    Assert!(
        (*(*relation).rd_rel).relkind == RELKIND_INDEX as c_char
            && (*(*relation).rd_rel).relam == BTREE_AM_OID as Oid
    );
    if !(*relation).rd_options.is_null() {
        (*((*relation).rd_options as *mut BTOptions)).fillfactor
    } else {
        BTREE_DEFAULT_FILLFACTOR
    }
}

/// ```c
/// #define BTGetTargetPageFreeSpace(relation) \
///     (BLCKSZ * (100 - BTGetFillFactor(relation)) / 100)
/// ```
///
/// Computed in int.
#[inline(always)]
pub unsafe fn BTGetTargetPageFreeSpace(relation: Relation) -> c_int {
    BLCKSZ.wrapping_mul(100_i32.wrapping_sub(BTGetFillFactor(relation))) / 100
}

/// ```c
/// #define BTGetDeduplicateItems(relation) \
///     (AssertMacro(relation->rd_rel->relkind == RELKIND_INDEX && \
///                  relation->rd_rel->relam == BTREE_AM_OID), \
///     ((relation)->rd_options ? \
///      ((BTOptions *) (relation)->rd_options)->deduplicate_items : true))
/// ```
///
/// The arms are a bool and `true` (`<stdbool.h>`'s int 1): the usual
/// arithmetic conversions make the expression an int 0/1.
#[inline(always)]
pub unsafe fn BTGetDeduplicateItems(relation: Relation) -> c_int {
    Assert!(
        (*(*relation).rd_rel).relkind == RELKIND_INDEX as c_char
            && (*(*relation).rd_rel).relam == BTREE_AM_OID as Oid
    );
    if !(*relation).rd_options.is_null() {
        (*((*relation).rd_options as *mut BTOptions)).deduplicate_items as c_int
    } else {
        true as c_int
    }
}

/*
 * The values nbtree.h's sized constants have in C at the default block size
 * (checked against the oracle's headers).
 */
const _: () = assert!(BLCKSZ != 8192 || BTMaxItemSize == 2704);
const _: () = assert!(BLCKSZ != 8192 || BTMaxItemSizeNoHeapTid == 2712);
const _: () = assert!(BLCKSZ != 8192 || MaxTIDsPerBTreePage == 1358);
