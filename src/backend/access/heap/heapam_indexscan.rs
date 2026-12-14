/*-------------------------------------------------------------------------
 *
 * heapam_indexscan.rs
 *	  heap table plain index scan and index-only scan code
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/heap/heapam_indexscan.rs
 *
 * Ported from heapam_indexscan.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_void;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(heapam_index_fetch_begin(_, _));
pg_check_decl!(heapam_index_fetch_reset(_));
pg_check_decl!(heapam_index_fetch_end(_));
pg_check_decl!(heap_hot_search_buffer(_, _, _, _, _, _, _));
pg_check_decl!(heapam_index_fetch_tuple(_, _, _, _, _, _));

unsafe extern "C" {
    /* storage/lmgr/predicate.rs: static in the C, exported there */
    static MySerializableXact: *mut SERIALIZABLEXACT;
}

/* ------------------------------------------------------------------------
 * Index Scan Callbacks for heap AM
 * ------------------------------------------------------------------------
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn heapam_index_fetch_begin(
    rel: Relation,
    flags: uint32,
) -> *mut IndexFetchTableData {
    let hscan: *mut IndexFetchHeapData = palloc0_object::<IndexFetchHeapData>();

    (*hscan).xs_base.rel = rel;
    (*hscan).xs_base.flags = flags;
    (*hscan).xs_cbuf = InvalidBuffer;
    (*hscan).xs_blk = InvalidBlockNumber;
    (*hscan).xs_vmbuffer = InvalidBuffer;

    &raw mut (*hscan).xs_base
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn heapam_index_fetch_reset(scan: *mut IndexFetchTableData) {
    let _ = scan;
    /*
     * Resets are a no-op.
     *
     * Deliberately avoid dropping pins now held in xs_cbuf and xs_vmbuffer.
     * This saves cycles during certain tight nested loop joins (it can avoid
     * repeated pinning and unpinning of the same buffer across rescans).
     */
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn heapam_index_fetch_end(scan: *mut IndexFetchTableData) {
    let hscan: *mut IndexFetchHeapData = scan as *mut IndexFetchHeapData;

    /* drop pin if there's a pinned heap page */
    if BufferIsValid((*hscan).xs_cbuf) {
        ReleaseBuffer((*hscan).xs_cbuf);
    }

    /* drop pin if there's a pinned visibility map page */
    if BufferIsValid((*hscan).xs_vmbuffer) {
        ReleaseBuffer((*hscan).xs_vmbuffer);
    }

    pfree(hscan as *mut c_void);
}

/*
 *	heap_hot_search_buffer	- search HOT chain for tuple satisfying snapshot
 *
 * On entry, *tid is the TID of a tuple (either a simple tuple, or the root
 * of a HOT chain), and buffer is the buffer holding this tuple.  We search
 * for the first chain member satisfying the given snapshot.  If one is
 * found, we update *tid to reference that tuple's offset number, and
 * return true.  If no match, return false without modifying *tid.
 *
 * heapTuple is a caller-supplied buffer.  When a match is found, we return
 * the tuple here, in addition to updating *tid.  If no match is found, the
 * contents of this buffer on return are undefined.
 *
 * If all_dead is not NULL, we check non-visible tuples to see if they are
 * globally dead; *all_dead is set true if all members of the HOT chain
 * are vacuumable, false if not.
 *
 * Unlike heap_fetch, the caller must already have pin and (at least) share
 * lock on the buffer; it is still pinned/locked at exit.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_hot_search_buffer(
    tid: ItemPointer,
    relation: Relation,
    buffer: Buffer,
    snapshot: Snapshot,
    heapTuple: HeapTuple,
    all_dead: *mut bool,
    first_call: bool,
) -> bool {
    let page: Page = BufferGetPage(buffer);
    let mut prev_xmax: TransactionId = InvalidTransactionId;
    let blkno: BlockNumber;
    let mut offnum: OffsetNumber;
    let mut at_chain_start: bool;
    let mut valid: bool;
    let mut skip: bool;
    let mut vistest: *mut GlobalVisState = null_mut();

    /* If this is not the first call, previous call returned a (live!) tuple */
    if !all_dead.is_null() {
        *all_dead = first_call;
    }

    blkno = ItemPointerGetBlockNumber(tid);
    offnum = ItemPointerGetOffsetNumber(tid);
    at_chain_start = first_call;
    skip = !first_call;

    /* XXX: we should assert that a snapshot is pushed or registered */
    Assert!(TransactionIdIsValid(RecentXmin));
    Assert!(BufferGetBlockNumber(buffer) == blkno);

    /* Scan through possible multiple members of HOT-chain */
    loop {
        let lp: ItemId;

        /* check for bogus TID */
        if offnum < FirstOffsetNumber || offnum > PageGetMaxOffsetNumber(page) {
            break;
        }

        lp = PageGetItemId(page, offnum);

        /* check for unused, dead, or redirected items */
        if !ItemIdIsNormal(lp) {
            /* We should only see a redirect at start of chain */
            if ItemIdIsRedirected(lp) && at_chain_start {
                /* Follow the redirect */
                offnum = ItemIdGetRedirect(lp) as OffsetNumber;
                at_chain_start = false;
                continue;
            }
            /* else must be end of chain */
            break;
        }

        /*
         * Update heapTuple to point to the element of the HOT chain we're
         * currently investigating. Having t_self set correctly is important
         * because the SSI checks and the *Satisfies routine for historical
         * MVCC snapshots need the correct tid to decide about the visibility.
         */
        (*heapTuple).t_data = PageGetItem(page, lp) as HeapTupleHeader;
        (*heapTuple).t_len = ItemIdGetLength(lp) as uint32;
        (*heapTuple).t_tableOid = RelationGetRelid(relation);
        ItemPointerSet(&raw mut (*heapTuple).t_self, blkno, offnum);

        /*
         * Shouldn't see a HEAP_ONLY tuple at chain start.
         */
        if at_chain_start && HeapTupleIsHeapOnly(heapTuple) {
            break;
        }

        /*
         * The xmin should match the previous xmax value, else chain is
         * broken.
         */
        if TransactionIdIsValid(prev_xmax)
            && !TransactionIdEquals(prev_xmax, HeapTupleHeaderGetXmin((*heapTuple).t_data))
        {
            break;
        }

        /*
         * When first_call is true (and thus, skip is initially false) we'll
         * return the first tuple we find.  But on later passes, heapTuple
         * will initially be pointing to the tuple we returned last time.
         * Returning it again would be incorrect (and would loop forever), so
         * we skip it and return the next match we find.
         */
        if !skip {
            /* If it's visible per the snapshot, we must return it */
            valid = HeapTupleSatisfiesVisibility(heapTuple, snapshot, buffer);

            /*
             * PERF: HeapCheckForSerializableConflictOut() and
             * PredicateLockTID() both return at once, doing nothing, when
             * MySerializableXact is InvalidSerializableXact (no serializable
             * transaction): that is their first test (in
             * CheckForSerializableConflictOutNeeded() and
             * SerializationNeededForRead()).  The test is made here, before
             * each call, which saves the calls in the common case.
             */
            if MySerializableXact != InvalidSerializableXact {
                HeapCheckForSerializableConflictOut(valid, relation, heapTuple, buffer, snapshot);
            }

            if valid {
                ItemPointerSetOffsetNumber(tid, offnum);
                if MySerializableXact != InvalidSerializableXact {
                    PredicateLockTID(
                        relation,
                        &raw mut (*heapTuple).t_self,
                        snapshot,
                        HeapTupleHeaderGetXmin((*heapTuple).t_data),
                    );
                }
                if !all_dead.is_null() {
                    *all_dead = false;
                }
                return true;
            }
        }
        skip = false;

        /*
         * If we can't see it, maybe no one else can either.  At caller
         * request, check whether all chain members are dead to all
         * transactions.
         *
         * Note: if you change the criterion here for what is "dead", fix the
         * planner's get_actual_variable_range() function to match.
         */
        if !all_dead.is_null() && *all_dead {
            if vistest.is_null() {
                vistest = GlobalVisTestFor(relation);
            }

            if !HeapTupleIsSurelyDead(heapTuple, vistest) {
                *all_dead = false;
            }
        }

        /*
         * Check to see if HOT chain continues past this tuple; if so fetch
         * the next offnum and loop around.
         */
        if HeapTupleIsHotUpdated(heapTuple) {
            Assert!(ItemPointerGetBlockNumber(&raw const (*(*heapTuple).t_data).t_ctid) == blkno);
            offnum = ItemPointerGetOffsetNumber(&raw const (*(*heapTuple).t_data).t_ctid);
            at_chain_start = false;
            prev_xmax = HeapTupleHeaderGetUpdateXid((*heapTuple).t_data);
        } else {
            break; /* end of chain */
        }
    }

    false
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn heapam_index_fetch_tuple(
    scan: *mut IndexFetchTableData,
    tid: ItemPointer,
    snapshot: Snapshot,
    slot: *mut TupleTableSlot,
    heap_continue: *mut bool,
    all_dead: *mut bool,
) -> bool {
    let hscan: *mut IndexFetchHeapData = scan as *mut IndexFetchHeapData;
    let bslot: *mut BufferHeapTupleTableSlot = slot as *mut BufferHeapTupleTableSlot;
    let got_heap_tuple: bool;

    Assert!(TTS_IS_BUFFERTUPLE(slot));

    /* We can skip the buffer-switching logic if we're on the same page. */
    if (*hscan).xs_blk != ItemPointerGetBlockNumber(tid) {
        Assert!(!*heap_continue);

        /* Remember this buffer's block number for next time */
        (*hscan).xs_blk = ItemPointerGetBlockNumber(tid);

        if BufferIsValid((*hscan).xs_cbuf) {
            ReleaseBuffer((*hscan).xs_cbuf);
        }

        (*hscan).xs_cbuf = ReadBuffer((*hscan).xs_base.rel, (*hscan).xs_blk);

        /*
         * Prune page when it is pinned for the first time
         */
        /* the uint32 & is converted to the bool parameter */
        heap_page_prune_opt(
            (*hscan).xs_base.rel,
            (*hscan).xs_cbuf,
            &raw mut (*hscan).xs_vmbuffer,
            ((*hscan).xs_base.flags & SO_HINT_REL_READ_ONLY as uint32) != 0,
        );
    }

    Assert!(BufferGetBlockNumber((*hscan).xs_cbuf) == (*hscan).xs_blk);
    Assert!((*hscan).xs_blk == ItemPointerGetBlockNumber(tid));

    /* Obtain share-lock on the buffer so we can examine visibility */
    LockBuffer((*hscan).xs_cbuf, BUFFER_LOCK_SHARE);
    got_heap_tuple = heap_hot_search_buffer(
        tid,
        (*hscan).xs_base.rel,
        (*hscan).xs_cbuf,
        snapshot,
        &raw mut (*bslot).base.tupdata,
        all_dead,
        !*heap_continue,
    );
    (*bslot).base.tupdata.t_self = *tid;
    LockBuffer((*hscan).xs_cbuf, BUFFER_LOCK_UNLOCK);

    if got_heap_tuple {
        /*
         * Only in a non-MVCC snapshot can more than one member of the HOT
         * chain be visible.
         */
        *heap_continue = !IsMVCCLikeSnapshot(snapshot);

        (*slot).tts_tableOid = RelationGetRelid((*scan).rel);
        ExecStoreBufferHeapTuple(&raw mut (*bslot).base.tupdata, slot, (*hscan).xs_cbuf);
    } else {
        /* We've reached the end of the HOT chain. */
        *heap_continue = false;
    }

    got_heap_tuple
}
