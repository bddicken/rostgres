/*-------------------------------------------------------------------------
 *
 * nbtsearch.rs
 *	  Search code for postgres btrees.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/access/nbtree/nbtsearch.rs
 *
 * Ported from nbtsearch.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

use crate::nbtpage::_bt_relandgetbuf_ext;

pg_check_decl!(_bt_search(_, _, _, _, _, _));
pg_check_decl!(_bt_binsrch_insert(_, _));
pg_check_decl!(_bt_compare(_, _, _, _));
pg_check_decl!(_bt_first(_, _));
pg_check_decl!(_bt_next(_, _));
pg_check_decl!(_bt_get_endpoint(_, _, _));

/*
 * static inline void _bt_drop_lock_and_maybe_pin(Relation rel, BTScanOpaque so);
 * static Buffer _bt_moveright(Relation rel, Relation heaprel, BTScanInsert key,
 *							Buffer buf, bool forupdate, BTStack stack,
 *							int access);
 * static OffsetNumber _bt_binsrch(Relation rel, BTScanInsert key, Buffer buf);
 * static int	_bt_binsrch_posting(BTScanInsert key, Page page,
 *								OffsetNumber offnum);
 * static inline void _bt_returnitem(IndexScanDesc scan, BTScanOpaque so);
 * static bool _bt_steppage(IndexScanDesc scan, ScanDirection dir);
 * static bool _bt_readfirstpage(IndexScanDesc scan, OffsetNumber offnum,
 *							  ScanDirection dir);
 * static bool _bt_readnextpage(IndexScanDesc scan, BlockNumber blkno,
 *							 BlockNumber lastcurrblkno, ScanDirection dir,
 *							 bool seized);
 * static Buffer _bt_lock_and_validate_left(Relation rel, BlockNumber *blkno,
 *										 BlockNumber lastcurrblkno);
 * static bool _bt_endpoint(IndexScanDesc scan, ScanDirection dir);
 */

/*
 *	_bt_drop_lock_and_maybe_pin()
 *
 * Unlock so->currPos.buf.  If scan is so->dropPin, drop the pin, too.
 * Dropping the pin prevents VACUUM from blocking on acquiring a cleanup lock.
 */
#[inline(always)]
unsafe fn _bt_drop_lock_and_maybe_pin(rel: Relation, so: BTScanOpaque) {
    if !(*so).dropPin {
        /* Just drop the lock (not the pin) */
        _bt_unlockbuf(rel, (*so).currPos.buf);
        return;
    }

    /*
     * Drop both the lock and the pin.
     *
     * Have to set so->currPos.lsn so that _bt_killitems has a way to detect
     * when concurrent heap TID recycling by VACUUM might have taken place.
     */
    (*so).currPos.lsn = BufferGetLSNAtomic((*so).currPos.buf);
    _bt_relbuf(rel, (*so).currPos.buf);
    (*so).currPos.buf = InvalidBuffer;
}

/*
 *	_bt_search() -- Search the tree for a particular scankey,
 *		or more precisely for the first leaf page it could be on.
 *
 * The passed scankey is an insertion-type scankey (see nbtree/README),
 * but it can omit the rightmost column(s) of the index.
 *
 * If returnstack is true, return value is a stack of parent-page pointers
 * (i.e. there is no entry for the leaf level/page).  If returnstack is false,
 * we just return NULL.  This scheme allows callers that don't need a descent
 * stack to avoid palloc churn.
 *
 * When we return, *bufP is set to the address of the leaf-page buffer, which
 * is locked and pinned.  No locks are held on the parent pages, however!
 *
 * The returned buffer is locked according to access parameter.  Additionally,
 * access = BT_WRITE will allow an empty root page to be created and returned.
 * When access = BT_READ, an empty index will result in *bufP being set to
 * InvalidBuffer.  Also, in BT_WRITE mode, any incomplete splits encountered
 * during the search will be finished.
 *
 * heaprel must be provided by callers that pass access = BT_WRITE, since we
 * might need to allocate a new root page for caller -- see _bt_allocbuf.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _bt_search(
    rel: Relation,
    heaprel: Relation,
    key: BTScanInsert,
    bufP: *mut Buffer,
    access: c_int,
    returnstack: bool,
) -> BTStack {
    let mut stack_in: BTStack = null_mut();
    let mut page_access: c_int = BT_READ;

    /* heaprel must be set whenever _bt_allocbuf is reachable */
    Assert!(access == BT_READ || access == BT_WRITE);
    Assert!(access == BT_READ || !heaprel.is_null());

    /* Get the root page to start with */
    *bufP = _bt_getroot(rel, heaprel, access);

    /* If index is empty and access = BT_READ, no root page is created. */
    if !BufferIsValid(*bufP) {
        return null_mut();
    }

    /* Loop iterates once per level descended in the tree */
    loop {
        let page: Page;
        let opaque: BTPageOpaque;
        let offnum: OffsetNumber;
        let itemid: ItemId;
        let itup: IndexTuple;
        let child: BlockNumber;
        let new_stack: BTStack;

        /*
         * Race -- the page we just grabbed may have split since we read its
         * downlink in its parent page (or the metapage).  If it has, we may
         * need to move right to its new sibling.  Do that.
         *
         * In write-mode, allow _bt_moveright to finish any incomplete splits
         * along the way.  Strictly speaking, we'd only need to finish an
         * incomplete split on the leaf page we're about to insert to, not on
         * any of the upper levels (internal pages with incomplete splits are
         * also taken care of in _bt_getstackbuf).  But this is a good
         * opportunity to finish splits of internal pages too.
         */
        *bufP = _bt_moveright(
            rel,
            heaprel,
            key,
            *bufP,
            access == BT_WRITE,
            stack_in,
            page_access,
        );

        /* if this is a leaf page, we're done */
        page = BufferGetPage(*bufP);
        opaque = BTPageGetOpaque(page);
        if P_ISLEAF(opaque) != 0 {
            break;
        }

        /*
         * Find the appropriate pivot tuple on this page.  Its downlink points
         * to the child page that we're about to descend to.
         */
        offnum = _bt_binsrch(rel, key, *bufP);
        itemid = PageGetItemId(page, offnum);
        itup = PageGetItem(page, itemid) as IndexTuple;
        Assert!(BTreeTupleIsPivot(itup) || !(*key).heapkeyspace);
        child = BTreeTupleGetDownLink(itup);

        /*
         * We need to save the location of the pivot tuple we chose in a new
         * stack entry for this page/level.  If caller ends up splitting a
         * page one level down, it usually ends up inserting a new pivot
         * tuple/downlink immediately after the location recorded here.
         */
        if returnstack {
            new_stack = palloc_object::<BTStackData>();
            (*new_stack).bts_blkno = BufferGetBlockNumber(*bufP);
            (*new_stack).bts_offset = offnum;
            (*new_stack).bts_parent = stack_in;
            stack_in = new_stack;
        }

        /*
         * Page level 1 is lowest non-leaf page level prior to leaves.  So, if
         * we're on the level 1 and asked to lock leaf page in write mode,
         * then lock next page in write mode, because it must be a leaf.
         */
        if (*opaque).btpo_level == 1 && access == BT_WRITE {
            page_access = BT_WRITE;
        }

        /*
         * drop the read lock on the page, then acquire one on its child
         *
         * PERF: 19.0 calls _bt_relandgetbuf.  This is the same call, plus a
         * prefetch of the child page when the child is a leaf page and the
         * search only reads (see _bt_relandgetbuf_ext).  Inserts are left
         * as they were: their leaf page is most often one that was just
         * used, and the hints then cost more than they save.
         */
        *bufP = _bt_relandgetbuf_ext(
            rel,
            *bufP,
            child,
            page_access,
            (*opaque).btpo_level == 1 && access == BT_READ,
        );

        /* okay, all set to move down a level */
    }

    /*
     * If we're asked to lock leaf in write mode, but didn't manage to, then
     * relock.  This should only happen when the root page is a leaf page (and
     * the only page in the index other than the metapage).
     */
    if access == BT_WRITE && page_access == BT_READ {
        /* trade in our read lock for a write lock */
        _bt_unlockbuf(rel, *bufP);
        _bt_lockbuf(rel, *bufP, BT_WRITE);

        /*
         * Race -- the leaf page may have split after we dropped the read lock
         * but before we acquired a write lock.  If it has, we may need to
         * move right to its new sibling.  Do that.
         */
        *bufP = _bt_moveright(rel, heaprel, key, *bufP, true, stack_in, BT_WRITE);
    }

    stack_in
}

/*
 *	_bt_moveright() -- move right in the btree if necessary.
 *
 * When we follow a pointer to reach a page, it is possible that
 * the page has changed in the meanwhile.  If this happens, we're
 * guaranteed that the page has "split right" -- that is, that any
 * data that appeared on the page originally is either on the page
 * or strictly to the right of it.
 *
 * This routine decides whether or not we need to move right in the
 * tree by examining the high key entry on the page.  If that entry is
 * strictly less than the scankey, or <= the scankey in the
 * key.nextkey=true case, then we followed the wrong link and we need
 * to move right.
 *
 * The passed insertion-type scankey can omit the rightmost column(s) of the
 * index. (see nbtree/README)
 *
 * When key.nextkey is false (the usual case), we are looking for the first
 * item >= key.  When key.nextkey is true, we are looking for the first item
 * strictly greater than key.
 *
 * If forupdate is true, we will attempt to finish any incomplete splits
 * that we encounter.  This is required when locking a target page for an
 * insertion, because we don't allow inserting on a page before the split is
 * completed.  'heaprel' and 'stack' are only used if forupdate is true.
 *
 * On entry, we have the buffer pinned and a lock of the type specified by
 * 'access'.  If we move right, we release the buffer and lock and acquire
 * the same on the right sibling.  Return value is the buffer we stop at.
 */
unsafe fn _bt_moveright(
    rel: Relation,
    heaprel: Relation,
    key: BTScanInsert,
    mut buf: Buffer,
    forupdate: bool,
    stack: BTStack,
    access: c_int,
) -> Buffer {
    pg_func!(_bt_moveright);
    let mut page: Page;
    let mut opaque: BTPageOpaque;
    let cmpval: int32;

    Assert!(!forupdate || !heaprel.is_null());

    /*
     * When nextkey = false (normal case): if the scan key that brought us to
     * this page is > the high key stored on the page, then the page has split
     * and we need to move right.  (pg_upgrade'd !heapkeyspace indexes could
     * have some duplicates to the right as well as the left, but that's
     * something that's only ever dealt with on the leaf level, after
     * _bt_search has found an initial leaf page.)
     *
     * When nextkey = true: move right if the scan key is >= page's high key.
     * (Note that key.scantid cannot be set in this case.)
     *
     * The page could even have split more than once, so scan as far as
     * needed.
     *
     * We also have to move right if we followed a link that brought us to a
     * dead page.
     */
    cmpval = if (*key).nextkey { 0 } else { 1 };

    loop {
        page = BufferGetPage(buf);
        opaque = BTPageGetOpaque(page);

        if P_RIGHTMOST(opaque) != 0 {
            break;
        }

        /*
         * Finish any incomplete splits we encounter along the way.
         */
        if forupdate && P_INCOMPLETE_SPLIT(opaque) != 0 {
            let blkno: BlockNumber = BufferGetBlockNumber(buf);

            /* upgrade our lock if necessary */
            if access == BT_READ {
                _bt_unlockbuf(rel, buf);
                _bt_lockbuf(rel, buf, BT_WRITE);
            }

            if P_INCOMPLETE_SPLIT(opaque) != 0 {
                _bt_finish_split(rel, heaprel, buf, stack);
            } else {
                _bt_relbuf(rel, buf);
            }

            /* re-acquire the lock in the right mode, and re-check */
            buf = _bt_getbuf(rel, blkno, access);
            continue;
        }

        /* PERF: _bt_compare in the C; see _bt_compare_inline */
        if P_IGNORE(opaque) != 0 || _bt_compare_inline(rel, key, page, P_HIKEY) >= cmpval {
            /* step right one page */
            buf = _bt_relandgetbuf(rel, buf, (*opaque).btpo_next, access);
            continue;
        } else {
            break;
        }
    }

    if P_IGNORE(opaque) != 0 {
        elog!(
            ERROR,
            "fell off the end of index \"%s\"",
            RelationGetRelationName(rel)
        );
    }

    buf
}

/*
 *	_bt_binsrch() -- Do a binary search for a key on a particular page.
 *
 * On an internal (non-leaf) page, _bt_binsrch() returns the OffsetNumber
 * of the last key < given scankey, or last key <= given scankey if nextkey
 * is true.  (Since _bt_compare treats the first data key of such a page as
 * minus infinity, there will be at least one key < scankey, so the result
 * always points at one of the keys on the page.)
 *
 * On a leaf page, _bt_binsrch() returns the final result of the initial
 * positioning process that started with _bt_first's call to _bt_search.
 * We're returning a non-pivot tuple offset, so things are a little different.
 * It is possible that we'll return an offset that's either past the last
 * non-pivot slot, or (in the case of a backward scan) before the first slot.
 *
 * This procedure is not responsible for walking right, it just examines
 * the given page.  _bt_binsrch() has no lock or refcount side effects
 * on the buffer.
 */
unsafe fn _bt_binsrch(rel: Relation, key: BTScanInsert, buf: Buffer) -> OffsetNumber {
    let page: Page;
    let opaque: BTPageOpaque;
    let mut low: OffsetNumber;
    let mut high: OffsetNumber;
    let mut result: int32;
    let cmpval: int32;

    page = BufferGetPage(buf);
    opaque = BTPageGetOpaque(page);

    /* Requesting nextkey semantics while using scantid seems nonsensical */
    Assert!(!(*key).nextkey || (*key).scantid.is_null());
    /* scantid-set callers must use _bt_binsrch_insert() on leaf pages */
    Assert!(P_ISLEAF(opaque) == 0 || (*key).scantid.is_null());

    low = P_FIRSTDATAKEY(opaque) as OffsetNumber;
    high = PageGetMaxOffsetNumber(page);

    /*
     * If there are no keys on the page, return the first available slot. Note
     * this covers two cases: the page is really empty (no keys), or it
     * contains only a high key.  The latter case is possible after vacuuming.
     * This can never happen on an internal page, however, since they are
     * never empty (an internal page must have at least one child).
     */
    if unlikely(high < low) {
        return low;
    }

    /*
     * Binary search to find the first key on the page >= scan key, or first
     * key > scankey when nextkey is true.
     *
     * For nextkey=false (cmpval=1), the loop invariant is: all slots before
     * 'low' are < scan key, all slots at or after 'high' are >= scan key.
     *
     * For nextkey=true (cmpval=0), the loop invariant is: all slots before
     * 'low' are <= scan key, all slots at or after 'high' are > scan key.
     *
     * We can fall out when high == low.
     */
    high = high.wrapping_add(1); /* establish the loop invariant for high */

    cmpval = if (*key).nextkey { 0 } else { 1 }; /* select comparison value */

    let fast: BtFirstKey = bt_first_key(rel, key);

    while high > low {
        /* computed in int, the OffsetNumbers having been promoted */
        let mid: OffsetNumber =
            (low as c_int + ((high as c_int - low as c_int) / 2)) as OffsetNumber;

        /* We have low <= mid < high, so mid points at a real slot */

        result = if fast.kind != BT_FIRST_KEY_NONE {
            _bt_compare_first_key(rel, key, page, mid, fast)
        } else {
            _bt_compare_inline(rel, key, page, mid)
        };

        if result >= cmpval {
            low = (mid as c_int + 1) as OffsetNumber;
        } else {
            high = mid;
        }
    }

    /*
     * At this point we have high == low.
     *
     * On a leaf page we always return the first non-pivot tuple >= scan key
     * (resp. > scan key) for forward scan callers.  For backward scans, it's
     * always the _last_ non-pivot tuple < scan key (resp. <= scan key).
     */
    if P_ISLEAF(opaque) != 0 {
        /*
         * In the backward scan case we're supposed to locate the last
         * matching tuple on the leaf level -- not the first matching tuple
         * (the last tuple will be the first one returned by the scan).
         *
         * At this point we've located the first non-pivot tuple immediately
         * after the last matching tuple (which might just be maxoff + 1).
         * Compensate by stepping back.
         */
        if (*key).backward {
            return OffsetNumberPrev(low);
        }

        return low;
    }

    /*
     * On a non-leaf page, return the last key < scan key (resp. <= scan key).
     * There must be one if _bt_compare() is playing by the rules.
     *
     * _bt_compare() will seldom see any exactly-matching pivot tuples, since
     * a truncated -inf heap TID is usually enough to prevent it altogether.
     * Even omitted scan key entries are treated as > truncated attributes.
     *
     * However, during backward scans _bt_compare() interprets omitted scan
     * key attributes as == corresponding truncated -inf attributes instead.
     * This works just like < would work here.  Under this scheme, < strategy
     * backward scans will always directly descend to the correct leaf page.
     * In particular, they will never incur an "extra" leaf page access with a
     * scan key that happens to contain the same prefix of values as some
     * pivot tuple's untruncated prefix.  VACUUM relies on this guarantee when
     * it uses a leaf page high key to "re-find" a page undergoing deletion.
     */
    Assert!(low as c_int > P_FIRSTDATAKEY(opaque));

    OffsetNumberPrev(low)
}

/*
 *
 *	_bt_binsrch_insert() -- Cacheable, incremental leaf page binary search.
 *
 * Like _bt_binsrch(), but with support for caching the binary search
 * bounds.  Only used during insertion, and only on the leaf page that it
 * looks like caller will insert tuple on.  Exclusive-locked and pinned
 * leaf page is contained within insertstate.
 *
 * Caches the bounds fields in insertstate so that a subsequent call can
 * reuse the low and strict high bounds of original binary search.  Callers
 * that use these fields directly must be prepared for the case where low
 * and/or stricthigh are not on the same page (one or both exceed maxoff
 * for the page).  The case where there are no items on the page (high <
 * low) makes bounds invalid.
 *
 * Caller is responsible for invalidating bounds when it modifies the page
 * before calling here a second time, and for dealing with posting list
 * tuple matches (callers can use insertstate's postingoff field to
 * determine which existing heap TID will need to be replaced by a posting
 * list split).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _bt_binsrch_insert(
    rel: Relation,
    insertstate: BTInsertState,
) -> OffsetNumber {
    pg_func!(_bt_binsrch_insert);
    let key: BTScanInsert = (*insertstate).itup_key;
    let page: Page;
    let opaque: BTPageOpaque;
    let mut low: OffsetNumber;
    let mut high: OffsetNumber;
    let mut stricthigh: OffsetNumber;
    let mut result: int32;
    let cmpval: int32;

    page = BufferGetPage((*insertstate).buf);
    opaque = BTPageGetOpaque(page);

    Assert!(P_ISLEAF(opaque) != 0);
    Assert!(!(*key).nextkey);
    Assert!((*insertstate).postingoff == 0);

    if !(*insertstate).bounds_valid {
        /* Start new binary search */
        low = P_FIRSTDATAKEY(opaque) as OffsetNumber;
        high = PageGetMaxOffsetNumber(page);
    } else {
        /* Restore result of previous binary search against same page */
        low = (*insertstate).low;
        high = (*insertstate).stricthigh;
    }

    /* If there are no keys on the page, return the first available slot */
    if unlikely(high < low) {
        /* Caller can't reuse bounds */
        (*insertstate).low = InvalidOffsetNumber;
        (*insertstate).stricthigh = InvalidOffsetNumber;
        (*insertstate).bounds_valid = false;
        return low;
    }

    /*
     * PERF: 19.0 starts the binary search below at once.  On the rightmost
     * leaf page, where ascending keys are inserted, first compare the scan
     * key with the page's last item: if the scan key is greater, so is it
     * than every item of the (ordered) page, and the binary search would end
     * with low = maxoff + 1, every comparison > 0 and therefore stricthigh =
     * maxoff + 1 and postingoff untouched.  Set exactly that.  Otherwise
     * search as 19.0 does; the one extra comparison has no side effects.
     */
    if !(*insertstate).bounds_valid
        && P_RIGHTMOST(opaque) != 0
        && _bt_compare_inline(rel, key, page, high) > 0
    {
        low = OffsetNumberNext(high);
        (*insertstate).low = low;
        (*insertstate).stricthigh = low;
        (*insertstate).bounds_valid = true;
        return low;
    }

    /*
     * Binary search to find the first key on the page >= scan key. (nextkey
     * is always false when inserting).
     *
     * The loop invariant is: all slots before 'low' are < scan key, all slots
     * at or after 'high' are >= scan key.  'stricthigh' is > scan key, and is
     * maintained to save additional search effort for caller.
     *
     * We can fall out when high == low.
     */
    if !(*insertstate).bounds_valid {
        high = high.wrapping_add(1); /* establish the loop invariant for high */
    }
    stricthigh = high; /* high initially strictly higher */

    cmpval = 1; /* !nextkey comparison value */

    let fast: BtFirstKey = bt_first_key(rel, key);

    while high > low {
        /* computed in int, the OffsetNumbers having been promoted */
        let mid: OffsetNumber =
            (low as c_int + ((high as c_int - low as c_int) / 2)) as OffsetNumber;

        /* We have low <= mid < high, so mid points at a real slot */

        result = if fast.kind != BT_FIRST_KEY_NONE {
            _bt_compare_first_key(rel, key, page, mid, fast)
        } else {
            _bt_compare_inline(rel, key, page, mid)
        };

        if result >= cmpval {
            low = (mid as c_int + 1) as OffsetNumber;
        } else {
            high = mid;
            if result != 0 {
                stricthigh = high;
            }
        }

        /*
         * If tuple at offset located by binary search is a posting list whose
         * TID range overlaps with caller's scantid, perform posting list
         * binary search to set postingoff for caller.  Caller must split the
         * posting list when postingoff is set.  This should happen
         * infrequently.
         */
        if unlikely(result == 0 && !(*key).scantid.is_null()) {
            /*
             * postingoff should never be set more than once per leaf page
             * binary search.  That would mean that there are duplicate table
             * TIDs in the index, which is never okay.  Check for that here.
             */
            if (*insertstate).postingoff != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INDEX_CORRUPTED),
                    errmsg_internal!(
                        "table tid from new index tuple (%u,%u) cannot find insert offset between offsets %u and %u of block %u in index \"%s\"",
                        ItemPointerGetBlockNumber((*key).scantid),
                        ItemPointerGetOffsetNumber((*key).scantid) as c_uint,
                        low as c_uint,
                        stricthigh as c_uint,
                        BufferGetBlockNumber((*insertstate).buf),
                        RelationGetRelationName(rel)
                    )
                );
            }

            (*insertstate).postingoff = _bt_binsrch_posting(key, page, mid);
        }
    }

    /*
     * On a leaf page, a binary search always returns the first key >= scan
     * key (at least in !nextkey case), which could be the last slot + 1. This
     * is also the lower bound of cached search.
     *
     * stricthigh may also be the last slot + 1, which prevents caller from
     * using bounds directly, but is still useful to us if we're called a
     * second time with cached bounds (cached low will be < stricthigh when
     * that happens).
     */
    (*insertstate).low = low;
    (*insertstate).stricthigh = stricthigh;
    (*insertstate).bounds_valid = true;

    low
}

/*----------
 *	_bt_binsrch_posting() -- posting list binary search.
 *
 * Helper routine for _bt_binsrch_insert().
 *
 * Returns offset into posting list where caller's scantid belongs.
 *----------
 */
unsafe fn _bt_binsrch_posting(key: BTScanInsert, page: Page, offnum: OffsetNumber) -> c_int {
    let itup: IndexTuple;
    let itemid: ItemId;
    let mut low: c_int;
    let mut high: c_int;
    let mut mid: c_int;
    let mut res: c_int;

    /*
     * If this isn't a posting tuple, then the index must be corrupt (if it is
     * an ordinary non-pivot tuple then there must be an existing tuple with a
     * heap TID that equals inserter's new heap TID/scantid).  Defensively
     * check that tuple is a posting list tuple whose posting list range
     * includes caller's scantid.
     *
     * (This is also needed because contrib/amcheck's rootdescend option needs
     * to be able to relocate a non-pivot tuple using _bt_binsrch_insert().)
     */
    itemid = PageGetItemId(page, offnum);
    itup = PageGetItem(page, itemid) as IndexTuple;
    if !BTreeTupleIsPosting(itup) {
        return 0;
    }

    Assert!((*key).heapkeyspace && (*key).allequalimage);

    /*
     * In the event that posting list tuple has LP_DEAD bit set, indicate this
     * to _bt_binsrch_insert() caller by returning -1, a sentinel value.  A
     * second call to _bt_binsrch_insert() can take place when its caller has
     * removed the dead item.
     */
    if ItemIdIsDead(itemid) {
        return -1;
    }

    /* "high" is past end of posting list for loop invariant */
    low = 0;
    high = BTreeTupleGetNPosting(itup) as c_int;
    Assert!(high >= 2);

    while high > low {
        /* 0 <= low < high <= 65535 */
        mid = low + ((high - low) / 2);
        res = ItemPointerCompare((*key).scantid, BTreeTupleGetPostingN(itup, mid));

        if res > 0 {
            low = mid + 1;
        } else if res < 0 {
            high = mid;
        } else {
            return mid;
        }
    }

    /* Exact match not found */
    low
}

/*----------
 *	_bt_compare() -- Compare insertion-type scankey to tuple on a page.
 *
 *	page/offnum: location of btree item to be compared to.
 *
 *		This routine returns:
 *			<0 if scankey < tuple at offnum;
 *			 0 if scankey == tuple at offnum;
 *			>0 if scankey > tuple at offnum.
 *
 * NULLs in the keys are treated as sortable values.  Therefore
 * "equality" does not necessarily mean that the item should be returned
 * to the caller as a matching key.  Similarly, an insertion scankey
 * with its scantid set is treated as equal to a posting tuple whose TID
 * range overlaps with their scantid.  There generally won't be a
 * matching TID in the posting tuple, which caller must handle
 * themselves (e.g., by splitting the posting list tuple).
 *
 * CRUCIAL NOTE: on a non-leaf page, the first data key is assumed to be
 * "minus infinity": this routine will always claim it is less than the
 * scankey.  The actual key value stored is explicitly truncated to 0
 * attributes (explicitly minus infinity) with version 3+ indexes, but
 * that isn't relied upon.  This allows us to implement the Lehman and
 * Yao convention that the first down-link pointer is before the first
 * key.  See backend/access/nbtree/README for details.
 *----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _bt_compare(
    rel: Relation,
    key: BTScanInsert,
    page: Page,
    offnum: OffsetNumber,
) -> int32 {
    _bt_compare_inline(rel, key, page, offnum)
}

/*
 * PERF: a binary search compares the scan key with about nine tuples per
 * page, and in most of those comparisons the first key attribute alone
 * decides.  19.0's _bt_compare (and _bt_compare_inline below) fetches it
 * with index_getattr() and calls the comparison procedure for every
 * comparison.  When the first column is int4, int8 or oid compared by its
 * own type's B-tree procedure (btint4cmp, btint8cmp, btoidcmp), the binary
 * searches instead read the value at the fixed place where index_getattr()
 * finds it in a tuple without nulls, and compare it inline, exactly as
 * those procedures do.  Whenever that comparison is not decisive (equal
 * values, a tuple with nulls, a pivot tuple with no key attributes, the
 * minus-infinity item), the full _bt_compare runs, so every result is the
 * one 19.0 computes.
 */
const BT_FIRST_KEY_NONE: u8 = 0;
const BT_FIRST_KEY_INT4: u8 = 1;
const BT_FIRST_KEY_INT8: u8 = 2;
const BT_FIRST_KEY_OID: u8 = 3;

#[derive(Clone, Copy)]
struct BtFirstKey {
    kind: u8,
    /* SK_BT_DESC: the comparison's sign is not inverted */
    desc: bool,
    arg: Datum,
}

#[inline(always)]
unsafe fn bt_first_key(rel: Relation, key: BTScanInsert) -> BtFirstKey {
    let none = BtFirstKey {
        kind: BT_FIRST_KEY_NONE,
        desc: false,
        arg: 0,
    };

    if (*key).keysz < 1 {
        return none;
    }
    let scankey: ScanKey = (&raw mut (*key).scankeys).cast::<ScanKeyData>();
    if (*scankey).sk_attno != 1 || ((*scankey).sk_flags & SK_ISNULL) != 0 {
        return none;
    }
    let att: *mut FormData_pg_attribute = TupleDescAttr(RelationGetDescr(rel), 0);
    if !(*att).attbyval {
        return none;
    }
    let kind: u8 = match ((*scankey).sk_func.fn_oid as c_int, (*att).attlen) {
        (F_BTINT4CMP, 4) => BT_FIRST_KEY_INT4,
        (F_BTINT8CMP, 8) => BT_FIRST_KEY_INT8,
        (F_BTOIDCMP, 4) => BT_FIRST_KEY_OID,
        _ => return none,
    };
    BtFirstKey {
        kind,
        desc: ((*scankey).sk_flags & SK_BT_DESC) != 0,
        arg: (*scankey).sk_argument,
    }
}

/* -1, 0 or 1 as a is less than, equal to or greater than b */
#[inline(always)]
fn bt_sign<T: Ord>(a: T, b: T) -> int32 {
    (a > b) as int32 - (a < b) as int32
}

#[inline(always)]
unsafe fn _bt_compare_first_key(
    rel: Relation,
    key: BTScanInsert,
    page: Page,
    offnum: OffsetNumber,
    fast: BtFirstKey,
) -> int32 {
    let opaque: BTPageOpaque = BTPageGetOpaque(page);

    /* the minus-infinity item: _bt_compare returns 1 before looking at it */
    if P_ISLEAF(opaque) == 0 && offnum as c_int == P_FIRSTDATAKEY(opaque) {
        return 1;
    }

    let itup: IndexTuple = PageGetItem(page, PageGetItemId(page, offnum)) as IndexTuple;

    /*
     * Without nulls, the first attribute is at IndexInfoFindDataOffset(),
     * MAXALIGN(sizeof(IndexTupleData)), which suits int4, int8 and oid
     * alignment; index_getattr() reads it there.
     */
    if !IndexTupleHasNulls(itup) && BTreeTupleGetNAtts(itup, rel) >= 1 {
        let data: *const c_char =
            (itup as *const c_char).add(MAXALIGN(size_of::<IndexTupleData>()));
        /* the procedure's result: index value against the scan key's */
        let cmp: int32 = match fast.kind {
            BT_FIRST_KEY_INT4 => bt_sign(*(data as *const int32), DatumGetInt32(fast.arg)),
            BT_FIRST_KEY_INT8 => bt_sign(*(data as *const int64), DatumGetInt64(fast.arg)),
            _ => bt_sign(*(data as *const Oid), DatumGetObjectId(fast.arg)),
        };
        if cmp != 0 {
            /* INVERT_COMPARE_RESULT unless DESC, as _bt_compare does */
            return if fast.desc { cmp } else { -cmp };
        }
    }

    _bt_compare(rel, key, page, offnum)
}

/*
 * PERF: 19.0 has only the out-of-line _bt_compare.  The binary searches
 * (_bt_binsrch, _bt_binsrch_insert) call this always-inlined copy of its
 * body instead, which saves the call and lets the compiler keep what is
 * invariant across the search (tuple descriptor, first scan key) in
 * registers.  Same code, same result.
 */
#[inline(always)]
unsafe fn _bt_compare_inline(
    rel: Relation,
    key: BTScanInsert,
    page: Page,
    offnum: OffsetNumber,
) -> int32 {
    let itupdesc: TupleDesc = RelationGetDescr(rel);
    let opaque: BTPageOpaque = BTPageGetOpaque(page);
    let itup: IndexTuple;
    let heapTid: ItemPointer;
    let mut scankey: ScanKey;
    let ncmpkey: c_int;
    let ntupatts: c_int;
    let mut result: int32;

    Assert!(_bt_check_natts(rel, (*key).heapkeyspace, page, offnum));
    Assert!((*key).keysz <= IndexRelationGetNumberOfKeyAttributes(rel) as c_int);
    Assert!((*key).heapkeyspace || (*key).scantid.is_null());

    /*
     * Force result ">" if target item is first data item on an internal page
     * --- see NOTE above.
     */
    if P_ISLEAF(opaque) == 0 && offnum as c_int == P_FIRSTDATAKEY(opaque) {
        return 1;
    }

    itup = PageGetItem(page, PageGetItemId(page, offnum)) as IndexTuple;
    ntupatts = BTreeTupleGetNAtts(itup, rel);

    /*
     * The scan key is set up with the attribute number associated with each
     * term in the key.  It is important that, if the index is multi-key, the
     * scan contain the first k key attributes, and that they be in order.  If
     * you think about how multi-key ordering works, you'll understand why
     * this is.
     *
     * We don't test for violation of this condition here, however.  The
     * initial setup for the index scan had better have gotten it right (see
     * _bt_first).
     */

    ncmpkey = Min(ntupatts, (*key).keysz);
    Assert!((*key).heapkeyspace || ncmpkey == (*key).keysz);
    Assert!(!BTreeTupleIsPosting(itup) || (*key).allequalimage);
    scankey = (&raw mut (*key).scankeys).cast::<ScanKeyData>();
    let mut i: c_int = 1;
    while i <= ncmpkey {
        let datum: Datum;
        let mut isNull: bool = false;

        datum = index_getattr(
            itup,
            (*scankey).sk_attno as c_int,
            itupdesc,
            &raw mut isNull,
        );

        if ((*scankey).sk_flags & SK_ISNULL) != 0 {
            /* key is NULL */
            if isNull {
                result = 0; /* NULL "=" NULL */
            } else if ((*scankey).sk_flags & SK_BT_NULLS_FIRST) != 0 {
                result = -1; /* NULL "<" NOT_NULL */
            } else {
                result = 1; /* NULL ">" NOT_NULL */
            }
        } else if isNull {
            /* key is NOT_NULL and item is NULL */
            if ((*scankey).sk_flags & SK_BT_NULLS_FIRST) != 0 {
                result = 1; /* NOT_NULL ">" NULL */
            } else {
                result = -1; /* NOT_NULL "<" NULL */
            }
        } else {
            /*
             * The sk_func needs to be passed the index value as left arg and
             * the sk_argument as right arg (they might be of different
             * types).  Since it is convenient for callers to think of
             * _bt_compare as comparing the scankey to the index item, we have
             * to flip the sign of the comparison result.  (Unless it's a DESC
             * column, in which case we *don't* flip the sign.)
             */
            result = _bt_call_cmp_proc(scankey, datum);

            if ((*scankey).sk_flags & SK_BT_DESC) == 0 {
                INVERT_COMPARE_RESULT(&raw mut result);
            }
        }

        /* if the keys are unequal, return the difference */
        if result != 0 {
            return result;
        }

        scankey = scankey.add(1);
        i += 1;
    }

    /*
     * All non-truncated attributes (other than heap TID) were found to be
     * equal.  Treat truncated attributes as minus infinity when scankey has a
     * key attribute value that would otherwise be compared directly.
     *
     * Note: it doesn't matter if ntupatts includes non-key attributes;
     * scankey won't, so explicitly excluding non-key attributes isn't
     * necessary.
     */
    if (*key).keysz > ntupatts {
        return 1;
    }

    /*
     * Use the heap TID attribute and scantid to try to break the tie.  The
     * rules are the same as any other key attribute -- only the
     * representation differs.
     */
    heapTid = BTreeTupleGetHeapTID(itup);
    if (*key).scantid.is_null() {
        /*
         * Forward scans have a scankey that is considered greater than a
         * truncated pivot tuple if and when the scankey has equal values for
         * attributes up to and including the least significant untruncated
         * attribute in tuple.  Even attributes that were omitted from the
         * scan key are considered greater than -inf truncated attributes.
         * (See _bt_binsrch for an explanation of our backward scan behavior.)
         *
         * For example, if an index has the minimum two attributes (single
         * user key attribute, plus heap TID attribute), and a page's high key
         * is ('foo', -inf), and scankey is ('foo', <omitted>), the search
         * will not descend to the page to the left.  The search will descend
         * right instead.  The truncated attribute in pivot tuple means that
         * all non-pivot tuples on the page to the left are strictly < 'foo',
         * so it isn't necessary to descend left.  In other words, search
         * doesn't have to descend left because it isn't interested in a match
         * that has a heap TID value of -inf.
         *
         * Note: the heap TID part of the test ensures that scankey is being
         * compared to a pivot tuple with one or more truncated -inf key
         * attributes.  The heap TID attribute is the last key attribute in
         * every index, of course, but other than that it isn't special.
         */
        if !(*key).backward && (*key).keysz == ntupatts && heapTid.is_null() && (*key).heapkeyspace
        {
            return 1;
        }

        /* All provided scankey arguments found to be equal */
        return 0;
    }

    /*
     * Treat truncated heap TID as minus infinity, since scankey has a key
     * attribute value (scantid) that would otherwise be compared directly
     */
    Assert!((*key).keysz == IndexRelationGetNumberOfKeyAttributes(rel) as c_int);
    if heapTid.is_null() {
        return 1;
    }

    /*
     * Scankey must be treated as equal to a posting list tuple if its scantid
     * value falls within the range of the posting list.  In all other cases
     * there can only be a single heap TID value, which is compared directly
     * with scantid.
     */
    Assert!(ntupatts >= IndexRelationGetNumberOfKeyAttributes(rel) as c_int);
    result = ItemPointerCompare((*key).scantid, heapTid);
    if result <= 0 || !BTreeTupleIsPosting(itup) {
        return result;
    } else {
        result = ItemPointerCompare((*key).scantid, BTreeTupleGetMaxHeapTID(itup));
        if result > 0 {
            return 1;
        }
    }

    0
}

#[cfg(STRESS_SORT_INT_MIN)]
const A_LESS_THAN_B: int32 = INT_MIN;
#[cfg(STRESS_SORT_INT_MIN)]
const A_GREATER_THAN_B: int32 = INT_MAX;
#[cfg(not(STRESS_SORT_INT_MIN))]
const A_LESS_THAN_B: int32 = -1;
#[cfg(not(STRESS_SORT_INT_MIN))]
const A_GREATER_THAN_B: int32 = 1;

/*
 * Call a B-tree comparison support function, index value as left argument
 * and sk_argument as right argument, and return its int32 result.
 *
 * PERF: 19.0 always calls FunctionCall2Coll(&scankey->sk_func, ...).  When
 * the support function is one of the built-in integer comparators
 * btint4cmp, btint8cmp, btint2cmp or btoidcmp (identified by fn_oid, as the
 * C identifies built-ins elsewhere), we compute here exactly the value that
 * function returns (see nbtcompare.c): those functions ignore the collation,
 * cannot fail and never return NULL, so skipping the fmgr call is not
 * visible.  fn_oid names the function proper, so both arguments have that
 * function's argument type.  Every other function, user-defined opclasses
 * included, is still called through fmgr. *
 * (fn_oid is compared as a c_int, the type of the F_* constants: the
 * conversion from Oid is one to one.)
 */
#[inline(always)]
unsafe fn _bt_call_cmp_proc(scankey: ScanKey, datum: Datum) -> int32 {
    let arg: Datum = (*scankey).sk_argument;

    match (*scankey).sk_func.fn_oid as c_int {
        F_BTINT4CMP => {
            let a: int32 = DatumGetInt32(datum);
            let b: int32 = DatumGetInt32(arg);
            if a > b {
                A_GREATER_THAN_B
            } else if a == b {
                0
            } else {
                A_LESS_THAN_B
            }
        }
        F_BTINT8CMP => {
            let a: int64 = DatumGetInt64(datum);
            let b: int64 = DatumGetInt64(arg);
            if a > b {
                A_GREATER_THAN_B
            } else if a == b {
                0
            } else {
                A_LESS_THAN_B
            }
        }
        F_BTOIDCMP => {
            let a: Oid = DatumGetObjectId(datum);
            let b: Oid = DatumGetObjectId(arg);
            if a > b {
                A_GREATER_THAN_B
            } else if a == b {
                0
            } else {
                A_LESS_THAN_B
            }
        }
        F_BTINT2CMP => {
            let a: int16 = DatumGetInt16(datum);
            let b: int16 = DatumGetInt16(arg);
            (a as int32).wrapping_sub(b as int32)
        }
        _ => DatumGetInt32(FunctionCall2Coll(
            &raw mut (*scankey).sk_func,
            (*scankey).sk_collation,
            datum,
            arg,
        )),
    }
}

/*
 *	_bt_first() -- Find the first item in a scan.
 *
 *		We need to be clever about the direction of scan, the search
 *		conditions, and the tree ordering.  We find the first item (or,
 *		if backwards scan, the last item) in the tree that satisfies the
 *		qualifications in the scan key.  On success exit, data about the
 *		matching tuple(s) on the page has been loaded into so->currPos.  We'll
 *		drop all locks and hold onto a pin on page's buffer, except during
 *		so->dropPin scans, when we drop both the lock and the pin.
 *		_bt_returnitem sets the next item to return to scan on success exit.
 *
 * If there are no matching items in the index, we return false, with no
 * pins or locks held.  so->currPos will remain invalid.
 *
 * Note that scan->keyData[], and the so->keyData[] scankey built from it,
 * are both search-type scankeys (see nbtree/README for more about this).
 * Within this routine, we build a temporary insertion-type scankey to use
 * in locating the scan start position.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _bt_first(scan: IndexScanDesc, dir: ScanDirection) -> bool {
    pg_func!(_bt_first);
    let rel: Relation = (*scan).indexRelation;
    let so: BTScanOpaque = (*scan).opaque as BTScanOpaque;
    let offnum: OffsetNumber;
    /*
     * uninitialized in the C
     *
     * PERF: left uninitialized here too (it was zeroed: over 2 kB, for every
     * primitive index scan).  Every field that is read is set below, as in
     * the C: the header fields before the descent, and scankeys[0 .. keysz),
     * the only entries _bt_compare reads.
     */
    let mut inskey_mem: MaybeUninit<BTScanInsertData> = MaybeUninit::uninit();
    let inskey: *mut BTScanInsertData = inskey_mem.as_mut_ptr();
    /* uninitialized in the C */
    let mut startKeys: [ScanKey; INDEX_MAX_KEYS as usize] = [null_mut(); INDEX_MAX_KEYS as usize];
    let mut notnullkey: MaybeUninit<ScanKeyData> = MaybeUninit::uninit();
    let mut keysz: c_int = 0;
    let mut strat_total: StrategyNumber = InvalidStrategy;
    let mut blkno: BlockNumber = InvalidBlockNumber;
    let mut lastcurrblkno: BlockNumber = 0; /* uninitialized in the C */

    Assert!(!BTScanPosIsValid(&raw mut (*so).currPos));

    /*
     * Examine the scan keys and eliminate any redundant keys; also mark the
     * keys that must be matched to continue the scan.
     */
    _bt_preprocess_keys(scan);

    /*
     * Quit now if _bt_preprocess_keys() discovered that the scan keys can
     * never be satisfied (eg, x == 1 AND x > 2).
     */
    if !(*so).qual_ok {
        Assert!(!(*so).needPrimScan);
        _bt_parallel_done(scan);
        return false;
    }

    /*
     * If this is a parallel scan, we must seize the scan.  _bt_readfirstpage
     * will likely release the parallel scan later on.
     */
    if !(*scan).parallel_scan.is_null()
        && !_bt_parallel_seize(scan, &raw mut blkno, &raw mut lastcurrblkno, true)
    {
        return false;
    }

    /*
     * Initialize the scan's arrays (if any) for the current scan direction
     * (except when they were already set to later values as part of
     * scheduling the primitive index scan that is now underway)
     */
    if (*so).numArrayKeys != 0 && !(*so).needPrimScan {
        _bt_start_array_keys(scan, dir);
    }

    if blkno != InvalidBlockNumber {
        /*
         * We anticipated calling _bt_search, but another worker bet us to it.
         * _bt_readnextpage releases the scan for us (not _bt_readfirstpage).
         */
        Assert!(!(*scan).parallel_scan.is_null());
        Assert!(!(*so).needPrimScan);
        Assert!(blkno != P_NONE as BlockNumber);

        if !_bt_readnextpage(scan, blkno, lastcurrblkno, dir, true) {
            return false;
        }

        _bt_returnitem(scan, so);
        return true;
    }

    /*
     * Count an indexscan for stats, now that we know that we'll call
     * _bt_search/_bt_endpoint below
     */
    pgstat_count_index_scan(rel);
    if !(*scan).instrument.is_null() {
        (*(*scan).instrument).nsearches = (*(*scan).instrument).nsearches.wrapping_add(1);
    }

    /*----------
     * Examine the scan keys to discover where we need to start the scan.
     * The selected scan keys (at most one per index column) are remembered by
     * storing their addresses into the local startKeys[] array.  The final
     * startKeys[] entry's strategy is set in strat_total. (Actually, there
     * are a couple of cases where we force a less/more restrictive strategy.)
     *
     * We must use the key that was marked required (in the direction opposite
     * our own scan's) during preprocessing.  Each index attribute can only
     * have one such required key.  In general, the keys that we use to find
     * an initial position when scanning forwards are the same keys that end
     * the scan on the leaf level when scanning backwards (and vice-versa).
     *
     * When the scan keys include cross-type operators, _bt_preprocess_keys
     * may not be able to eliminate redundant keys; in such cases it will
     * arbitrarily pick a usable key for each attribute (and scan direction),
     * ensuring that there is no more than one key required in each direction.
     * We stop considering further keys once we reach the first nonrequired
     * key (which must come after all required keys), so this can't affect us.
     *
     * The required keys that we use as starting boundaries have to be =, >,
     * or >= keys for a forward scan or =, <, <= keys for a backwards scan.
     * We can use keys for multiple attributes so long as the prior attributes
     * had only =, >= (resp. =, <=) keys.  These rules are very similar to the
     * rules that preprocessing used to determine which keys to mark required.
     * We cannot always use every required key as a positioning key, though.
     * Skip arrays necessitate independently applying our own rules here.
     * Skip arrays are always generally considered = array keys, but we'll
     * nevertheless treat them as inequalities at certain points of the scan.
     * When that happens, it _might_ have implications for the number of
     * required keys that we can safely use for initial positioning purposes.
     *
     * For example, a forward scan with a skip array on its leading attribute
     * (with no low_compare/high_compare) will have at least two required scan
     * keys, but we won't use any of them as boundary keys during the scan's
     * initial call here.  Our positioning key during the first call here can
     * be thought of as representing "> -infinity".  Similarly, if such a skip
     * array's low_compare is "a > 'foo'", then we position using "a > 'foo'"
     * during the scan's initial call here; a lower-order key such as "b = 42"
     * can't be used until the "a" array advances beyond MINVAL/low_compare.
     *
     * On the other hand, if such a skip array's low_compare was "a >= 'foo'",
     * then we _can_ use "a >= 'foo' AND b = 42" during the initial call here.
     * A subsequent call here might have us use "a = 'fop' AND b = 42".  Note
     * that we treat = and >= as equivalent when scanning forwards (just as we
     * treat = and <= as equivalent when scanning backwards).  We effectively
     * do the same thing (though with a distinct "a" element/value) each time.
     *
     * All keys (with the exception of SK_SEARCHNULL keys and SK_BT_SKIP
     * array keys whose array is "null_elem=true") imply a NOT NULL qualifier.
     * If the index stores nulls at the end of the index we'll be starting
     * from, and we have no boundary key for the column (which means the key
     * we deduced NOT NULL from is an inequality key that constrains the other
     * end of the index), then we cons up an explicit SK_SEARCHNOTNULL key to
     * use as a boundary key.  If we didn't do this, we might find ourselves
     * traversing a lot of null entries at the start of the scan.
     *
     * In this loop, row-comparison keys are treated the same as keys on their
     * first (leftmost) columns.  We'll add all lower-order columns of the row
     * comparison that were marked required during preprocessing below.
     *
     * _bt_advance_array_keys needs to know exactly how we'll reposition the
     * scan (should it opt to schedule another primitive index scan).  It is
     * critical that primscans only be scheduled when they'll definitely make
     * some useful progress.  _bt_advance_array_keys does this by calling
     * _bt_checkkeys routines that report whether a tuple is past the end of
     * matches for the scan's keys (given the scan's current array elements).
     * If the page's final tuple is "after the end of matches" for a scan that
     * uses the *opposite* scan direction, then it must follow that it's also
     * "before the start of matches" for the actual current scan direction.
     * It is therefore essential that all of our initial positioning rules are
     * symmetric with _bt_checkkeys's corresponding continuescan=false rule.
     * If you update anything here, _bt_checkkeys/_bt_advance_array_keys might
     * need to be kept in sync.
     *----------
     */
    if (*so).numberOfKeys > 0 {
        let mut curattr: AttrNumber;
        let mut bkey: ScanKey;
        let mut impliesNN: ScanKey;
        let mut cur: ScanKey;

        /*
         * bkey will be set to the key that preprocessing left behind as the
         * boundary key for this attribute, in this scan direction (if any)
         */
        cur = (*so).keyData;
        curattr = 1;
        bkey = null_mut();
        /* Also remember any scankey that implies a NOT NULL constraint */
        impliesNN = null_mut();

        /*
         * Loop iterates from 0 to numberOfKeys inclusive; we use the last
         * pass to handle after-last-key processing.  Actual exit from the
         * loop is at one of the "break" statements below.
         */
        let mut i: c_int = 0;
        loop {
            if i >= (*so).numberOfKeys || (*cur).sk_attno != curattr {
                /* Done looking for the curattr boundary key */
                Assert!(
                    bkey.is_null()
                        || ((*bkey).sk_attno == curattr
                            && ((*bkey).sk_flags & (SK_BT_REQFWD | SK_BT_REQBKWD)) != 0)
                );
                Assert!(
                    impliesNN.is_null()
                        || ((*impliesNN).sk_attno == curattr
                            && ((*impliesNN).sk_flags & (SK_BT_REQFWD | SK_BT_REQBKWD)) != 0)
                );

                /*
                 * If this is a scan key for a skip array whose current
                 * element is MINVAL, choose low_compare (when scanning
                 * backwards it'll be MAXVAL, and we'll choose high_compare).
                 *
                 * Note: if the array's low_compare key makes 'bkey' NULL,
                 * then we behave as if the array's first element is -inf,
                 * except when !array->null_elem implies a usable NOT NULL
                 * constraint.
                 */
                if !bkey.is_null() && ((*bkey).sk_flags & (SK_BT_MINVAL | SK_BT_MAXVAL)) != 0 {
                    /* an index into so->keyData[], which has numberOfKeys entries */
                    let ikey: c_int = bkey.offset_from((*so).keyData) as c_int;
                    let skipequalitykey: ScanKey = bkey;
                    let mut array: *mut BTArrayKeyInfo = null_mut();

                    let mut arridx: c_int = 0;
                    while arridx < (*so).numArrayKeys {
                        array = (*so).arrayKeys.offset(arridx as isize);
                        if (*array).scan_key == ikey {
                            break;
                        }
                        arridx += 1;
                    }

                    if ScanDirectionIsForward(dir) {
                        Assert!(((*skipequalitykey).sk_flags & SK_BT_MAXVAL) == 0);
                        bkey = (*array).low_compare;
                    } else {
                        Assert!(((*skipequalitykey).sk_flags & SK_BT_MINVAL) == 0);
                        bkey = (*array).high_compare;
                    }

                    Assert!(bkey.is_null() || (*bkey).sk_attno == (*skipequalitykey).sk_attno);

                    if !(*array).null_elem {
                        impliesNN = skipequalitykey;
                    } else {
                        Assert!(bkey.is_null() && impliesNN.is_null());
                    }
                }

                /*
                 * If we didn't find a usable boundary key, see if we can
                 * deduce a NOT NULL key
                 */
                if bkey.is_null()
                    && !impliesNN.is_null()
                    && (if ((*impliesNN).sk_flags & SK_BT_NULLS_FIRST) != 0 {
                        ScanDirectionIsForward(dir)
                    } else {
                        ScanDirectionIsBackward(dir)
                    })
                {
                    /* Final startKeys[] entry will be deduced NOT NULL key */
                    bkey = notnullkey.as_mut_ptr();
                    ScanKeyEntryInitialize(
                        bkey,
                        SK_SEARCHNOTNULL
                            | SK_ISNULL
                            | ((*impliesNN).sk_flags & (SK_BT_DESC | SK_BT_NULLS_FIRST)),
                        curattr,
                        (if ScanDirectionIsForward(dir) {
                            BTGreaterStrategyNumber
                        } else {
                            BTLessStrategyNumber
                        }) as StrategyNumber,
                        InvalidOid,
                        InvalidOid,
                        InvalidOid,
                        0 as Datum,
                    );
                }

                /*
                 * If preprocessing didn't leave a usable boundary key, quit;
                 * else save the boundary key pointer in startKeys[]
                 */
                if bkey.is_null() {
                    break;
                }
                /* at most one per key column: keysz < INDEX_MAX_KEYS here */
                *startKeys.as_mut_ptr().offset(keysz as isize) = bkey;
                keysz += 1;

                /*
                 * We can only consider adding more boundary keys when the one
                 * that we just chose to add uses either the = or >= strategy
                 * (during backwards scans we can only do so when the key that
                 * we just added to startKeys[] uses the = or <= strategy)
                 */
                strat_total = (*bkey).sk_strategy;
                if strat_total as c_int == BTGreaterStrategyNumber
                    || strat_total as c_int == BTLessStrategyNumber
                {
                    break;
                }

                /*
                 * If the key that we just added to startKeys[] is a skip
                 * array = key whose current element is marked NEXT or PRIOR,
                 * make strat_total > or < (and stop adding boundary keys).
                 * This can only happen with opclasses that lack skip support.
                 */
                if ((*bkey).sk_flags & (SK_BT_NEXT | SK_BT_PRIOR)) != 0 {
                    Assert!(((*bkey).sk_flags & SK_BT_SKIP) != 0);
                    Assert!(strat_total as c_int == BTEqualStrategyNumber);

                    if ScanDirectionIsForward(dir) {
                        Assert!(((*bkey).sk_flags & SK_BT_PRIOR) == 0);
                        strat_total = BTGreaterStrategyNumber as StrategyNumber;
                    } else {
                        Assert!(((*bkey).sk_flags & SK_BT_NEXT) == 0);
                        strat_total = BTLessStrategyNumber as StrategyNumber;
                    }

                    /*
                     * We're done.  We'll never find an exact = match for a
                     * NEXT or PRIOR sentinel sk_argument value.  There's no
                     * sense in trying to add more keys to startKeys[].
                     */
                    break;
                }

                /*
                 * Done if that was the last scan key output by preprocessing.
                 * Also done if we've now examined all keys marked required.
                 */
                if i >= (*so).numberOfKeys
                    || ((*cur).sk_flags & (SK_BT_REQFWD | SK_BT_REQBKWD)) == 0
                {
                    break;
                }

                /*
                 * Reset for next attr.
                 */
                Assert!((*cur).sk_attno as c_int == curattr as c_int + 1);
                curattr = (*cur).sk_attno;
                bkey = null_mut();
                impliesNN = null_mut();
            }

            /*
             * If we've located the starting boundary key for curattr, we have
             * no interest in curattr's other required key
             */
            if !bkey.is_null() {
                cur = cur.add(1);
                i += 1;
                continue;
            }

            /*
             * Is this key the starting boundary key for curattr?
             *
             * If not, does it imply a NOT NULL constraint?  (Because
             * SK_SEARCHNULL keys are always assigned BTEqualStrategyNumber,
             * *any* inequality key works for that; we need not test.)
             */
            match (*cur).sk_strategy as c_int {
                BTLessStrategyNumber | BTLessEqualStrategyNumber => {
                    if ScanDirectionIsBackward(dir) {
                        bkey = cur;
                    } else if impliesNN.is_null() {
                        impliesNN = cur;
                    }
                }
                BTEqualStrategyNumber => {
                    bkey = cur;
                }
                BTGreaterEqualStrategyNumber | BTGreaterStrategyNumber => {
                    if ScanDirectionIsForward(dir) {
                        bkey = cur;
                    } else if impliesNN.is_null() {
                        impliesNN = cur;
                    }
                }
                _ => {}
            }
            cur = cur.add(1);
            i += 1;
        }
    }

    /*
     * If we found no usable boundary keys, we have to start from one end of
     * the tree.  Walk down that edge to the first or last key, and scan from
     * there.
     *
     * Note: calls _bt_readfirstpage for us, which releases the parallel scan.
     */
    if keysz == 0 {
        return _bt_endpoint(scan, dir);
    }

    /*
     * We want to start the scan somewhere within the index.  Set up an
     * insertion scankey we can use to search for the boundary point we
     * identified above.  The insertion scankey is built using the keys
     * identified by startKeys[].  (Remaining insertion scankey fields are
     * initialized after initial-positioning scan keys are finalized.)
     */
    Assert!(keysz <= INDEX_MAX_KEYS);
    let inskey_scankeys: ScanKey = (&raw mut (*inskey).scankeys).cast::<ScanKeyData>();
    let mut i: c_int = 0;
    while i < keysz {
        let bkey: ScanKey = *startKeys.as_ptr().offset(i as isize);

        Assert!((*bkey).sk_attno as c_int == i + 1);

        if ((*bkey).sk_flags & SK_ROW_HEADER) != 0 {
            /*
             * Row comparison header: look to the first row member instead
             */
            let mut subkey: ScanKey = DatumGetPointer((*bkey).sk_argument) as ScanKey;
            let mut loosen_strat: bool = false;
            let mut tighten_strat: bool = false;

            /*
             * Cannot be a NULL in the first row member: _bt_preprocess_keys
             * would've marked the qual as unsatisfiable, preventing us from
             * ever getting this far
             */
            Assert!(((*subkey).sk_flags & SK_ROW_MEMBER) != 0);
            Assert!((*subkey).sk_attno == (*bkey).sk_attno);
            Assert!(((*subkey).sk_flags & SK_ISNULL) == 0);

            /*
             * This is either a > or >= key (during backwards scans it is
             * either < or <=) that was marked required during preprocessing.
             * Later so->keyData[] keys can't have been marked required, so
             * our row compare header key must be the final startKeys[] entry.
             */
            Assert!(((*subkey).sk_flags & (SK_BT_REQFWD | SK_BT_REQBKWD)) != 0);
            Assert!((*subkey).sk_strategy == (*bkey).sk_strategy);
            Assert!((*subkey).sk_strategy == strat_total);
            Assert!(i == keysz - 1);

            /*
             * The member scankeys are already in insertion format (ie, they
             * have sk_func = 3-way-comparison function)
             */
            memcpy(
                inskey_scankeys.offset(i as isize) as *mut c_void,
                subkey as *const c_void,
                size_of::<ScanKeyData>(),
            );

            /*
             * Now look to later row compare members.
             *
             * If there's an "index attribute gap" between two row compare
             * members, the second member won't have been marked required, and
             * so can't be used as a starting boundary key here.  The part of
             * the row comparison that we do still use has to be treated as a
             * ">=" or "<=" condition.  For example, a qual "(a, c) > (1, 42)"
             * with an omitted intervening index attribute "b" will use an
             * insertion scan key "a >= 1".  Even the first "a = 1" tuple on
             * the leaf level might satisfy the row compare qual.
             *
             * We're able to use a _more_ restrictive strategy when we reach a
             * NULL row compare member, since they're always unsatisfiable.
             * For example, a qual "(a, b, c) >= (1, NULL, 77)" will use an
             * insertion scan key "a > 1".  All tuples where "a = 1" cannot
             * possibly satisfy the row compare qual, so this is safe.
             */
            Assert!(((*subkey).sk_flags & SK_ROW_END) == 0);
            loop {
                subkey = subkey.add(1);
                Assert!(((*subkey).sk_flags & SK_ROW_MEMBER) != 0);

                if ((*subkey).sk_flags & SK_ISNULL) != 0 {
                    /*
                     * NULL member key, can only use earlier keys.
                     *
                     * We deliberately avoid checking if this key is marked
                     * required.  All earlier keys are required, and this key
                     * is unsatisfiable either way, so we can't miss anything.
                     */
                    tighten_strat = true;
                    break;
                }

                if ((*subkey).sk_flags & (SK_BT_REQFWD | SK_BT_REQBKWD)) == 0 {
                    /* nonrequired member key, can only use earlier keys */
                    loosen_strat = true;
                    break;
                }

                Assert!((*subkey).sk_attno as c_int == keysz + 1);
                Assert!((*subkey).sk_strategy == (*bkey).sk_strategy);
                Assert!(keysz < INDEX_MAX_KEYS);

                memcpy(
                    inskey_scankeys.offset(keysz as isize) as *mut c_void,
                    subkey as *const c_void,
                    size_of::<ScanKeyData>(),
                );
                /* below INDEX_MAX_KEYS: one member per key column */
                keysz += 1;

                if ((*subkey).sk_flags & SK_ROW_END) != 0 {
                    break;
                }
            }
            Assert!(!(loosen_strat && tighten_strat));
            if loosen_strat {
                /* Use less restrictive strategy (and fewer member keys) */
                match strat_total as c_int {
                    BTLessStrategyNumber => {
                        strat_total = BTLessEqualStrategyNumber as StrategyNumber;
                    }
                    BTGreaterStrategyNumber => {
                        strat_total = BTGreaterEqualStrategyNumber as StrategyNumber;
                    }
                    _ => {}
                }
            }
            if tighten_strat {
                /* Use more restrictive strategy (and fewer member keys) */
                match strat_total as c_int {
                    BTLessEqualStrategyNumber => {
                        strat_total = BTLessStrategyNumber as StrategyNumber;
                    }
                    BTGreaterEqualStrategyNumber => {
                        strat_total = BTGreaterStrategyNumber as StrategyNumber;
                    }
                    _ => {}
                }
            }

            /* Done (row compare header key is always last startKeys[] key) */
            break;
        }

        /*
         * Ordinary comparison key/search-style key.
         *
         * Transform the search-style scan key to an insertion scan key by
         * replacing the sk_func with the appropriate btree 3-way-comparison
         * function.
         *
         * If scankey operator is not a cross-type comparison, we can use the
         * cached comparison function; otherwise gotta look it up in the
         * catalogs.  (That can't lead to infinite recursion, since no
         * indexscan initiated by syscache lookup will use cross-data-type
         * operators.)
         *
         * We support the convention that sk_subtype == InvalidOid means the
         * opclass input type; this hack simplifies life for ScanKeyInit().
         */
        if (*bkey).sk_subtype == *(*rel).rd_opcintype.offset(i as isize)
            || (*bkey).sk_subtype == InvalidOid
        {
            let procinfo: *mut FmgrInfo;

            procinfo = index_getprocinfo(rel, (*bkey).sk_attno, BTORDER_PROC as uint16);
            ScanKeyEntryInitializeWithInfo(
                inskey_scankeys.offset(i as isize),
                (*bkey).sk_flags,
                (*bkey).sk_attno,
                InvalidStrategy,
                (*bkey).sk_subtype,
                (*bkey).sk_collation,
                procinfo,
                (*bkey).sk_argument,
            );
        } else {
            let cmp_proc: RegProcedure;

            cmp_proc = get_opfamily_proc(
                *(*rel).rd_opfamily.offset(i as isize),
                *(*rel).rd_opcintype.offset(i as isize),
                (*bkey).sk_subtype,
                BTORDER_PROC as int16,
            );
            if !RegProcedureIsValid(cmp_proc) {
                elog!(
                    ERROR,
                    "missing support function %d(%u,%u) for attribute %d of index \"%s\"",
                    BTORDER_PROC,
                    *(*rel).rd_opcintype.offset(i as isize),
                    (*bkey).sk_subtype,
                    (*bkey).sk_attno as c_int,
                    RelationGetRelationName(rel)
                );
            }
            ScanKeyEntryInitialize(
                inskey_scankeys.offset(i as isize),
                (*bkey).sk_flags,
                (*bkey).sk_attno,
                InvalidStrategy,
                (*bkey).sk_subtype,
                (*bkey).sk_collation,
                cmp_proc,
                (*bkey).sk_argument,
            );
        }
        i += 1;
    }

    /*----------
     * Examine the selected initial-positioning strategy to determine exactly
     * where we need to start the scan, and set flag variables to control the
     * initial descent by _bt_search (and our _bt_binsrch call for the leaf
     * page _bt_search returns).
     *----------
     */
    _bt_metaversion(
        rel,
        &raw mut (*inskey).heapkeyspace,
        &raw mut (*inskey).allequalimage,
    );
    (*inskey).anynullkeys = false; /* unused */
    (*inskey).scantid = null_mut();
    (*inskey).keysz = keysz;
    match strat_total as c_int {
        BTLessStrategyNumber => {
            (*inskey).nextkey = false;
            (*inskey).backward = true;
        }

        BTLessEqualStrategyNumber => {
            (*inskey).nextkey = true;
            (*inskey).backward = true;
        }

        BTEqualStrategyNumber => {
            /*
             * If a backward scan was specified, need to start with last equal
             * item not first one.
             */
            if ScanDirectionIsBackward(dir) {
                /*
                 * This is the same as the <= strategy
                 */
                (*inskey).nextkey = true;
                (*inskey).backward = true;
            } else {
                /*
                 * This is the same as the >= strategy
                 */
                (*inskey).nextkey = false;
                (*inskey).backward = false;
            }
        }

        BTGreaterEqualStrategyNumber => {
            /*
             * Find first item >= scankey
             */
            (*inskey).nextkey = false;
            (*inskey).backward = false;
        }

        BTGreaterStrategyNumber => {
            /*
             * Find first item > scankey
             */
            (*inskey).nextkey = true;
            (*inskey).backward = false;
        }

        _ => {
            /* can't get here, but keep compiler quiet */
            elog!(ERROR, "unrecognized strat_total: %d", strat_total as c_int);
            /* return false; -- not reached */
        }
    }

    /*
     * Use the manufactured insertion scan key to descend the tree and
     * position ourselves on the target leaf page.
     */
    Assert!(ScanDirectionIsBackward(dir) == (*inskey).backward);
    _bt_search(
        rel,
        null_mut(),
        inskey,
        &raw mut (*so).currPos.buf,
        BT_READ,
        false,
    );

    if !BufferIsValid((*so).currPos.buf) {
        Assert!(!(*so).needPrimScan);

        /*
         * We only get here if the index is completely empty. Lock relation
         * because nothing finer to lock exists.  Without a buffer lock, it's
         * possible for another transaction to insert data between
         * _bt_search() and PredicateLockRelation().  We have to try again
         * after taking the relation-level predicate lock, to close a narrow
         * window where we wouldn't scan concurrently inserted tuples, but the
         * writer wouldn't see our predicate lock.
         */
        if IsolationIsSerializable() {
            PredicateLockRelation(rel, (*scan).xs_snapshot);
            _bt_search(
                rel,
                null_mut(),
                inskey,
                &raw mut (*so).currPos.buf,
                BT_READ,
                false,
            );
        }

        if !BufferIsValid((*so).currPos.buf) {
            _bt_parallel_done(scan);
            return false;
        }
    }

    /* position to the precise item on the page */
    offnum = _bt_binsrch(rel, inskey, (*so).currPos.buf);

    /*
     * Now load data from the first page of the scan (usually the page
     * currently in so->currPos.buf).
     *
     * If (*inskey).nextkey = false and (*inskey).backward = false, offnum is
     * positioned at the first non-pivot tuple >= (*inskey).scankeys.
     *
     * If (*inskey).nextkey = false and (*inskey).backward = true, offnum is
     * positioned at the last non-pivot tuple < (*inskey).scankeys.
     *
     * If (*inskey).nextkey = true and (*inskey).backward = false, offnum is
     * positioned at the first non-pivot tuple > (*inskey).scankeys.
     *
     * If (*inskey).nextkey = true and (*inskey).backward = true, offnum is
     * positioned at the last non-pivot tuple <= (*inskey).scankeys.
     *
     * It's possible that _bt_binsrch returned an offnum that is out of bounds
     * for the page.  For example, when inskey is both < the leaf page's high
     * key and > all of its non-pivot tuples, offnum will be "maxoff + 1".
     */
    if !_bt_readfirstpage(scan, offnum, dir) {
        return false;
    }

    _bt_returnitem(scan, so);
    true
}

/*
 *	_bt_next() -- Get the next item in a scan.
 *
 *		On entry, so->currPos describes the current page, which may be pinned
 *		but is not locked, and so->currPos.itemIndex identifies which item was
 *		previously returned.
 *
 *		On success exit, so->currPos is updated as needed, and _bt_returnitem
 *		sets the next item to return to the scan.  so->currPos remains valid.
 *
 *		On failure exit (no more tuples), we invalidate so->currPos.  It'll
 *		still be possible for the scan to return tuples by changing direction,
 *		though we'll need to call _bt_first anew in that other direction.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _bt_next(scan: IndexScanDesc, dir: ScanDirection) -> bool {
    let so: BTScanOpaque = (*scan).opaque as BTScanOpaque;

    Assert!(BTScanPosIsValid(&raw mut (*so).currPos));

    /*
     * Advance to next tuple on current page; or if there's no more, try to
     * step to the next page with data.
     */
    if ScanDirectionIsForward(dir) {
        /* itemIndex is an index into items[] (0 to MaxTIDsPerBTreePage) */
        (*so).currPos.itemIndex += 1;
        if (*so).currPos.itemIndex > (*so).currPos.lastItem && !_bt_steppage(scan, dir) {
            return false;
        }
    } else {
        (*so).currPos.itemIndex -= 1;
        if (*so).currPos.itemIndex < (*so).currPos.firstItem && !_bt_steppage(scan, dir) {
            return false;
        }
    }

    _bt_returnitem(scan, so);
    true
}

/*
 * Return the index item from so->currPos.items[so->currPos.itemIndex] to the
 * index scan by setting the relevant fields in caller's index scan descriptor
 */
#[inline(always)]
unsafe fn _bt_returnitem(scan: IndexScanDesc, so: BTScanOpaque) {
    let currItem: *mut BTScanPosItem = (&raw mut (*so).currPos.items)
        .cast::<BTScanPosItem>()
        .offset((*so).currPos.itemIndex as isize);

    /* Most recent _bt_readpage must have succeeded */
    Assert!(BTScanPosIsValid(&raw mut (*so).currPos));
    Assert!((*so).currPos.itemIndex >= (*so).currPos.firstItem);
    Assert!((*so).currPos.itemIndex <= (*so).currPos.lastItem);

    /* Return next item, per amgettuple contract */
    (*scan).xs_heaptid = (*currItem).heapTid;
    if !(*so).currTuples.is_null() {
        (*scan).xs_itup = (*so)
            .currTuples
            .wrapping_add((*currItem).tupleOffset as usize) as IndexTuple;
    }
}

/*
 *	_bt_steppage() -- Step to next page containing valid data for scan
 *
 * Wrapper on _bt_readnextpage that performs final steps for the current page.
 *
 * On entry, so->currPos must be valid.  Its buffer will be pinned, though
 * never locked. (Actually, when so->dropPin there won't even be a pin held,
 * though so->currPos.currPage must still be set to a valid block number.)
 */
unsafe fn _bt_steppage(scan: IndexScanDesc, dir: ScanDirection) -> bool {
    let so: BTScanOpaque = (*scan).opaque as BTScanOpaque;
    let blkno: BlockNumber;
    let lastcurrblkno: BlockNumber;

    Assert!(BTScanPosIsValid(&raw mut (*so).currPos));

    /* Before leaving current page, deal with any killed items */
    if (*so).numKilled > 0 {
        _bt_killitems(scan);
    }

    /*
     * Before we modify currPos, make a copy of the page data if there was a
     * mark position that needs it.
     */
    if (*so).markItemIndex >= 0 {
        /* bump pin on current buffer for assignment to mark buffer */
        if BTScanPosIsPinned(&raw mut (*so).currPos) {
            IncrBufferRefCount((*so).currPos.buf);
        }
        /*
         * offsetof(BTScanPosData, items[1]) + so->currPos.lastItem *
         * sizeof(BTScanPosItem): lastItem, an int, is converted to size_t
         */
        memcpy(
            (&raw mut (*so).markPos) as *mut c_void,
            (&raw const (*so).currPos) as *const c_void,
            (offset_of!(BTScanPosData, items) + size_of::<BTScanPosItem>()).wrapping_add(
                ((*so).currPos.lastItem as usize).wrapping_mul(size_of::<BTScanPosItem>()),
            ),
        );
        if !(*so).markTuples.is_null() {
            memcpy(
                (*so).markTuples as *mut c_void,
                (*so).currTuples as *const c_void,
                (*so).currPos.nextTupleOffset as usize,
            );
        }
        (*so).markPos.itemIndex = (*so).markItemIndex;
        (*so).markItemIndex = -1;

        /*
         * If we're just about to start the next primitive index scan
         * (possible with a scan that has arrays keys, and needs to skip to
         * continue in the current scan direction), moreLeft/moreRight only
         * indicate the end of the current primitive index scan.  They must
         * never be taken to indicate that the top-level index scan has ended
         * (that would be wrong).
         *
         * We could handle this case by treating the current array keys as
         * markPos state.  But depending on the current array state like this
         * would add complexity.  Instead, we just unset markPos's copy of
         * moreRight or moreLeft (whichever might be affected), while making
         * btrestrpos reset the scan's arrays to their initial scan positions.
         * In effect, btrestrpos leaves advancing the arrays up to the first
         * _bt_readpage call (that takes place after it has restored markPos).
         */
        if (*so).needPrimScan {
            if ScanDirectionIsForward((*so).currPos.dir) {
                (*so).markPos.moreRight = true;
            } else {
                (*so).markPos.moreLeft = true;
            }
        }

        /* mark/restore not supported by parallel scans */
        Assert!((*scan).parallel_scan.is_null());
    }

    BTScanPosUnpinIfPinned(&raw mut (*so).currPos);

    /* Walk to the next page with data */
    if ScanDirectionIsForward(dir) {
        blkno = (*so).currPos.nextPage;
    } else {
        blkno = (*so).currPos.prevPage;
    }
    lastcurrblkno = (*so).currPos.currPage;

    /*
     * Cancel primitive index scans that were scheduled when the call to
     * _bt_readpage for currPos happened to use the opposite direction to the
     * one that we're stepping in now.  (It's okay to leave the scan's array
     * keys as-is, since the next _bt_readpage will advance them.)
     */
    if (*so).currPos.dir != dir {
        (*so).needPrimScan = false;
    }

    _bt_readnextpage(scan, blkno, lastcurrblkno, dir, false)
}

/*
 *	_bt_readfirstpage() -- Read first page containing valid data for _bt_first
 *
 * _bt_first caller passes us an offnum returned by _bt_binsrch, which might
 * be an out of bounds offnum such as "maxoff + 1" in certain corner cases.
 * When we're passed an offnum past the end of the page, we might still manage
 * to stop the scan on this page by calling _bt_checkkeys against the high
 * key.  See _bt_readpage for full details.
 *
 * On entry, so->currPos must be pinned and locked (so offnum stays valid).
 * Parallel scan callers must have seized the scan before calling here.
 *
 * On exit, we'll have updated so->currPos and retained locks and pins
 * according to the same rules as those laid out for _bt_readnextpage exit.
 * Like _bt_readnextpage, our return value indicates if there are any matching
 * records in the given direction.
 *
 * We always release the scan for a parallel scan caller, regardless of
 * success or failure; we'll call _bt_parallel_release as soon as possible.
 */
unsafe fn _bt_readfirstpage(scan: IndexScanDesc, offnum: OffsetNumber, dir: ScanDirection) -> bool {
    let so: BTScanOpaque = (*scan).opaque as BTScanOpaque;

    (*so).numKilled = 0; /* just paranoia */
    (*so).markItemIndex = -1; /* ditto */

    /* Initialize so->currPos for the first page (page in so->currPos.buf) */
    if (*so).needPrimScan {
        Assert!((*so).numArrayKeys != 0);

        (*so).currPos.moreLeft = true;
        (*so).currPos.moreRight = true;
        (*so).needPrimScan = false;
    } else if ScanDirectionIsForward(dir) {
        (*so).currPos.moreLeft = false;
        (*so).currPos.moreRight = true;
    } else {
        (*so).currPos.moreLeft = true;
        (*so).currPos.moreRight = false;
    }

    /*
     * Attempt to load matching tuples from the first page.
     *
     * Note that _bt_readpage will finish initializing the so->currPos fields.
     * _bt_readpage also releases parallel scan (even when it returns false).
     */
    if _bt_readpage(scan, dir, offnum, true) {
        let rel: Relation = (*scan).indexRelation;

        /*
         * _bt_readpage succeeded.  Drop the lock (and maybe the pin) on
         * so->currPos.buf in preparation for btgettuple returning tuples.
         */
        Assert!(BTScanPosIsPinned(&raw mut (*so).currPos));
        _bt_drop_lock_and_maybe_pin(rel, so);
        return true;
    }

    /* There's no actually-matching data on the page in so->currPos.buf */
    _bt_unlockbuf((*scan).indexRelation, (*so).currPos.buf);

    /* Call _bt_readnextpage using its _bt_steppage wrapper function */
    if !_bt_steppage(scan, dir) {
        return false;
    }

    /* _bt_readpage for a later page (now in so->currPos) succeeded */
    true
}

/*
 *	_bt_readnextpage() -- Read next page containing valid data for _bt_next
 *
 * Caller's blkno is the next interesting page's link, taken from either the
 * previously-saved right link or left link.  lastcurrblkno is the page that
 * was current at the point where the blkno link was saved, which we use to
 * reason about concurrent page splits/page deletions during backwards scans.
 * In the common case where seized=false, blkno is either so->currPos.nextPage
 * or so->currPos.prevPage, and lastcurrblkno is so->currPos.currPage.
 *
 * On entry, so->currPos shouldn't be locked by caller.  so->currPos.buf must
 * be InvalidBuffer/unpinned as needed by caller (note that lastcurrblkno
 * won't need to be read again in almost all cases).  Parallel scan callers
 * that seized the scan before calling here should pass seized=true; such a
 * caller's blkno and lastcurrblkno arguments come from the seized scan.
 * seized=false callers just pass us the blkno/lastcurrblkno taken from their
 * so->currPos, which (along with so->currPos itself) can be used to end the
 * scan.  A seized=false caller's blkno can never be assumed to be the page
 * that must be read next during a parallel scan, though.  We must figure that
 * part out for ourselves by seizing the scan (the correct page to read might
 * already be beyond the seized=false caller's blkno during a parallel scan,
 * unless blkno/so->currPos.nextPage/so->currPos.prevPage is already P_NONE,
 * or unless so->currPos.moreRight/so->currPos.moreLeft is already unset).
 *
 * On success exit, so->currPos is updated to contain data from the next
 * interesting page, and we return true.  We hold a pin on the buffer on
 * success exit (except during so->dropPin index scans, when we drop the pin
 * eagerly to avoid blocking VACUUM).
 *
 * If there are no more matching records in the given direction, we invalidate
 * so->currPos (while ensuring it retains no locks or pins), and return false.
 *
 * We always release the scan for a parallel scan caller, regardless of
 * success or failure; we'll call _bt_parallel_release as soon as possible.
 */
unsafe fn _bt_readnextpage(
    scan: IndexScanDesc,
    mut blkno: BlockNumber,
    mut lastcurrblkno: BlockNumber,
    dir: ScanDirection,
    mut seized: bool,
) -> bool {
    let rel: Relation = (*scan).indexRelation;
    let so: BTScanOpaque = (*scan).opaque as BTScanOpaque;

    Assert!((*so).currPos.currPage == lastcurrblkno || seized);
    Assert!(!(blkno == P_NONE as BlockNumber && seized));
    Assert!(!BTScanPosIsPinned(&raw mut (*so).currPos));

    /*
     * Remember that the scan already read lastcurrblkno, a page to the left
     * of blkno (or remember reading a page to the right, for backwards scans)
     */
    if ScanDirectionIsForward(dir) {
        (*so).currPos.moreLeft = true;
    } else {
        (*so).currPos.moreRight = true;
    }

    loop {
        let page: Page;
        let opaque: BTPageOpaque;

        if blkno == P_NONE as BlockNumber
            || (if ScanDirectionIsForward(dir) {
                !(*so).currPos.moreRight
            } else {
                !(*so).currPos.moreLeft
            })
        {
            /*
             * most recent _bt_readpage call (for lastcurrblkno) ended scan,
             * or lastcurrblkno is a half-dead leftmost page (not read by
             * _bt_readpage, so so->currPos doesn't describe it)
             */
            Assert!((*so).currPos.currPage == lastcurrblkno || blkno == P_NONE as BlockNumber);
            Assert!(!seized);
            BTScanPosInvalidate(&raw mut (*so).currPos);
            _bt_parallel_done(scan); /* iff !so->needPrimScan */
            return false;
        }

        Assert!(!(*so).needPrimScan);

        /* parallel scan must never actually visit so->currPos blkno */
        if !seized
            && !(*scan).parallel_scan.is_null()
            && !_bt_parallel_seize(scan, &raw mut blkno, &raw mut lastcurrblkno, false)
        {
            /* whole scan is now done (or another primitive scan required) */
            BTScanPosInvalidate(&raw mut (*so).currPos);
            return false;
        }

        if ScanDirectionIsForward(dir) {
            /* read blkno, but check for interrupts first */
            CHECK_FOR_INTERRUPTS();
            (*so).currPos.buf = _bt_getbuf(rel, blkno, BT_READ);
        } else {
            /* read blkno, avoiding race (also checks for interrupts) */
            (*so).currPos.buf = _bt_lock_and_validate_left(rel, &raw mut blkno, lastcurrblkno);
            if (*so).currPos.buf == InvalidBuffer {
                /* must have been a concurrent deletion of leftmost page */
                BTScanPosInvalidate(&raw mut (*so).currPos);
                _bt_parallel_done(scan);
                return false;
            }
        }

        page = BufferGetPage((*so).currPos.buf);
        opaque = BTPageGetOpaque(page);
        lastcurrblkno = blkno;
        if likely(P_IGNORE(opaque) == 0) {
            /* see if there are any matches on this page */
            if ScanDirectionIsForward(dir) {
                /* note that this will clear moreRight if we can stop */
                if _bt_readpage(scan, dir, P_FIRSTDATAKEY(opaque) as OffsetNumber, seized) {
                    break;
                }
                blkno = (*so).currPos.nextPage;
            } else {
                /* note that this will clear moreLeft if we can stop */
                if _bt_readpage(scan, dir, PageGetMaxOffsetNumber(page), seized) {
                    break;
                }
                blkno = (*so).currPos.prevPage;
            }
        } else {
            /* _bt_readpage not called, so do all this for ourselves */
            if ScanDirectionIsForward(dir) {
                blkno = (*opaque).btpo_next;
            } else {
                blkno = (*opaque).btpo_prev;
            }
            if !(*scan).parallel_scan.is_null() {
                _bt_parallel_release(scan, blkno, lastcurrblkno);
            }
        }

        /* no matching tuples on this page */
        _bt_relbuf(rel, (*so).currPos.buf);
        seized = false; /* released by _bt_readpage (or by us) */
    }

    /*
     * _bt_readpage succeeded.  Drop the lock (and maybe the pin) on
     * so->currPos.buf in preparation for btgettuple returning tuples.
     */
    Assert!((*so).currPos.currPage == blkno);
    Assert!(BTScanPosIsPinned(&raw mut (*so).currPos));
    _bt_drop_lock_and_maybe_pin(rel, so);

    true
}

/*
 * _bt_lock_and_validate_left() -- lock caller's left sibling blkno,
 * recovering from concurrent page splits/page deletions when necessary
 *
 * Called during backwards scans, to deal with their unique concurrency rules.
 *
 * blkno points to the block number of the page that we expect to move the
 * scan to.  We'll successfully move the scan there when we find that its
 * right sibling link still points to lastcurrblkno (the page we just read).
 * Otherwise, we have to figure out which page is the correct one for the scan
 * to now read the hard way, reasoning about concurrent splits and deletions.
 * See nbtree/README.
 *
 * On return, we have both a pin and a read lock on the returned page, whose
 * block number will be set in *blkno.  Returns InvalidBuffer if there is no
 * page to the left (no lock or pin is held in that case).
 *
 * It is possible for the returned leaf page to be half-dead; caller must
 * check that condition and step left again when required.
 */
unsafe fn _bt_lock_and_validate_left(
    rel: Relation,
    blkno: *mut BlockNumber,
    mut lastcurrblkno: BlockNumber,
) -> Buffer {
    pg_func!(_bt_lock_and_validate_left);
    let mut origblkno: BlockNumber = *blkno; /* detects circular links */

    loop {
        let mut buf: Buffer;
        let mut page: Page;
        let mut opaque: BTPageOpaque;
        let mut tries: c_int;

        /* check for interrupts while we're not holding any buffer lock */
        CHECK_FOR_INTERRUPTS();
        buf = _bt_getbuf(rel, *blkno, BT_READ);
        page = BufferGetPage(buf);
        opaque = BTPageGetOpaque(page);

        /*
         * If this isn't the page we want, walk right till we find what we
         * want --- but go no more than four hops (an arbitrary limit). If we
         * don't find the correct page by then, the most likely bet is that
         * lastcurrblkno got deleted and isn't in the sibling chain at all
         * anymore, not that its left sibling got split more than four times.
         *
         * Note that it is correct to test P_ISDELETED not P_IGNORE here,
         * because half-dead pages are still in the sibling chain.
         */
        tries = 0;
        loop {
            if likely(P_ISDELETED(opaque) == 0 && (*opaque).btpo_next == lastcurrblkno) {
                /* Found desired page, return it */
                return buf;
            }
            /* the C's "++tries > 4", evaluated only when not rightmost */
            if P_RIGHTMOST(opaque) != 0 || {
                tries += 1;
                tries > 4
            } {
                break;
            }
            /* step right */
            *blkno = (*opaque).btpo_next;
            buf = _bt_relandgetbuf(rel, buf, *blkno, BT_READ);
            page = BufferGetPage(buf);
            opaque = BTPageGetOpaque(page);
        }

        /*
         * Return to the original page (usually the page most recently read by
         * _bt_readpage, which is passed by caller as lastcurrblkno) to see
         * what's up with its prev sibling link
         */
        buf = _bt_relandgetbuf(rel, buf, lastcurrblkno, BT_READ);
        page = BufferGetPage(buf);
        opaque = BTPageGetOpaque(page);
        if P_ISDELETED(opaque) != 0 {
            /*
             * It was deleted.  Move right to first nondeleted page (there
             * must be one); that is the page that has acquired the deleted
             * one's keyspace, so stepping left from it will take us where we
             * want to be.
             */
            loop {
                if P_RIGHTMOST(opaque) != 0 {
                    elog!(
                        ERROR,
                        "fell off the end of index \"%s\"",
                        RelationGetRelationName(rel)
                    );
                }
                lastcurrblkno = (*opaque).btpo_next;
                buf = _bt_relandgetbuf(rel, buf, lastcurrblkno, BT_READ);
                page = BufferGetPage(buf);
                opaque = BTPageGetOpaque(page);
                if P_ISDELETED(opaque) == 0 {
                    break;
                }
            }
        } else {
            /*
             * Original lastcurrblkno wasn't deleted; the explanation had
             * better be that the page to the left got split or deleted.
             * Without this check, we risk going into an infinite loop.
             */
            if (*opaque).btpo_prev == origblkno {
                elog!(
                    ERROR,
                    "could not find left sibling of block %u in index \"%s\"",
                    lastcurrblkno,
                    RelationGetRelationName(rel)
                );
            }
            /* Okay to try again, since left sibling link changed */
        }

        /*
         * Original lastcurrblkno from caller was concurrently deleted (could
         * also have been a great many concurrent left sibling page splits).
         * Found a non-deleted page that should now act as our lastcurrblkno.
         */
        if P_LEFTMOST(opaque) != 0 {
            /* New lastcurrblkno has no left sibling (concurrently deleted) */
            _bt_relbuf(rel, buf);
            break;
        }

        /* Start from scratch with new lastcurrblkno's blkno/prev link */
        origblkno = (*opaque).btpo_prev;
        *blkno = origblkno;
        _bt_relbuf(rel, buf);
    }

    InvalidBuffer
}

/*
 * _bt_get_endpoint() -- Find the first or last page on a given tree level
 *
 * If the index is empty, we will return InvalidBuffer; any other failure
 * condition causes ereport().  We will not return a dead page.
 *
 * The returned buffer is pinned and read-locked.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _bt_get_endpoint(rel: Relation, level: uint32, rightmost: bool) -> Buffer {
    pg_func!(_bt_get_endpoint);
    let mut buf: Buffer;
    let mut page: Page;
    let mut opaque: BTPageOpaque;
    let mut offnum: OffsetNumber;
    let mut blkno: BlockNumber;
    let mut itup: IndexTuple;

    /*
     * If we are looking for a leaf page, okay to descend from fast root;
     * otherwise better descend from true root.  (There is no point in being
     * smarter about intermediate levels.)
     */
    if level == 0 {
        buf = _bt_getroot(rel, null_mut(), BT_READ);
    } else {
        buf = _bt_gettrueroot(rel);
    }

    if !BufferIsValid(buf) {
        return InvalidBuffer;
    }

    page = BufferGetPage(buf);
    opaque = BTPageGetOpaque(page);

    loop {
        /*
         * If we landed on a deleted page, step right to find a live page
         * (there must be one).  Also, if we want the rightmost page, step
         * right if needed to get to it (this could happen if the page split
         * since we obtained a pointer to it).
         */
        while P_IGNORE(opaque) != 0 || (rightmost && P_RIGHTMOST(opaque) == 0) {
            blkno = (*opaque).btpo_next;
            if blkno == P_NONE as BlockNumber {
                elog!(
                    ERROR,
                    "fell off the end of index \"%s\"",
                    RelationGetRelationName(rel)
                );
            }
            buf = _bt_relandgetbuf(rel, buf, blkno, BT_READ);
            page = BufferGetPage(buf);
            opaque = BTPageGetOpaque(page);
        }

        /* Done? */
        if (*opaque).btpo_level == level {
            break;
        }
        if (*opaque).btpo_level < level {
            ereport!(
                ERROR,
                errcode(ERRCODE_INDEX_CORRUPTED),
                errmsg_internal!(
                    "btree level %u not found in index \"%s\"",
                    level,
                    RelationGetRelationName(rel)
                )
            );
        }

        /* Descend to leftmost or rightmost child page */
        if rightmost {
            offnum = PageGetMaxOffsetNumber(page);
        } else {
            offnum = P_FIRSTDATAKEY(opaque) as OffsetNumber;
        }

        if offnum < 1 || offnum > PageGetMaxOffsetNumber(page) {
            elog!(PANIC, "offnum out of range");
        }

        itup = PageGetItem(page, PageGetItemId(page, offnum)) as IndexTuple;
        blkno = BTreeTupleGetDownLink(itup);

        buf = _bt_relandgetbuf(rel, buf, blkno, BT_READ);
        page = BufferGetPage(buf);
        opaque = BTPageGetOpaque(page);
    }

    buf
}

/*
 *	_bt_endpoint() -- Find the first or last page in the index, and scan
 * from there to the first key satisfying all the quals.
 *
 * This is used by _bt_first() to set up a scan when we've determined
 * that the scan must start at the beginning or end of the index (for
 * a forward or backward scan respectively).
 *
 * Parallel scan callers must have seized the scan before calling here.
 * Exit conditions are the same as for _bt_first().
 */
unsafe fn _bt_endpoint(scan: IndexScanDesc, dir: ScanDirection) -> bool {
    pg_func!(_bt_endpoint);
    let rel: Relation = (*scan).indexRelation;
    let so: BTScanOpaque = (*scan).opaque as BTScanOpaque;
    let page: Page;
    let opaque: BTPageOpaque;
    let start: OffsetNumber;

    Assert!(!BTScanPosIsValid(&raw mut (*so).currPos));
    Assert!(!(*so).needPrimScan);

    /*
     * Scan down to the leftmost or rightmost leaf page.  This is a simplified
     * version of _bt_search().
     */
    (*so).currPos.buf = _bt_get_endpoint(rel, 0, ScanDirectionIsBackward(dir));

    if !BufferIsValid((*so).currPos.buf) {
        /*
         * Empty index. Lock the whole relation using the approach explained
         * at the same point in the _bt_first path.
         */
        if IsolationIsSerializable() {
            PredicateLockRelation(rel, (*scan).xs_snapshot);
            (*so).currPos.buf = _bt_get_endpoint(rel, 0, ScanDirectionIsBackward(dir));
        }

        if !BufferIsValid((*so).currPos.buf) {
            _bt_parallel_done(scan);
            return false;
        }
    }

    page = BufferGetPage((*so).currPos.buf);
    opaque = BTPageGetOpaque(page);
    Assert!(P_ISLEAF(opaque) != 0);

    if ScanDirectionIsForward(dir) {
        /* There could be dead pages to the left, so not this: */
        /* Assert(P_LEFTMOST(opaque)); */

        start = P_FIRSTDATAKEY(opaque) as OffsetNumber;
    } else if ScanDirectionIsBackward(dir) {
        Assert!(P_RIGHTMOST(opaque) != 0);

        start = PageGetMaxOffsetNumber(page);
    } else {
        elog!(ERROR, "invalid scan direction: %d", dir as c_int);
        /* start = 0;  keep compiler quiet -- not reached */
    }

    /*
     * Now load data from the first page of the scan.
     */
    if !_bt_readfirstpage(scan, start, dir) {
        return false;
    }

    _bt_returnitem(scan, so);
    true
}
