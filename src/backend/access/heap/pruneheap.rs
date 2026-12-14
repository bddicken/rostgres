/*-------------------------------------------------------------------------
 *
 * pruneheap.rs
 *	  heap page pruning and HOT-chain management code
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/heap/pruneheap.rs
 *
 * Ported from pruneheap.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{MaybeUninit, align_of, offset_of, size_of};

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(heap_page_prune_opt(_, _, _, _));
pg_check_decl!(heap_page_prune_and_freeze(_, _, _, _, _));
pg_check_decl!(heap_page_prune_execute(_, _, _, _, _, _, _, _));
pg_check_decl!(heap_get_root_tuples(_, _));
pg_check_decl!(log_heap_prune_and_freeze(
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _
));

/* MaxHeapTuplesPerPage (an int) as an array length */
const MAX_HEAP_TUPLES: usize = MaxHeapTuplesPerPage as usize;

/* Working data for heap_page_prune_and_freeze() and subroutines */
#[repr(C)]
struct PruneState {
    /*-------------------------------------------------------
     * Arguments passed to heap_page_prune_and_freeze()
     *-------------------------------------------------------
     */
    /* tuple visibility test, initialized for the relation */
    vistest: *mut GlobalVisState,
    /* whether or not dead items can be set LP_UNUSED during pruning */
    mark_unused_now: bool,
    /* whether to attempt freezing tuples */
    attempt_freeze: bool,
    /* whether to attempt setting the VM */
    attempt_set_vm: bool,
    cutoffs: *mut VacuumCutoffs,
    relation: Relation,

    /*
     * Keep the buffer, block, and page handy so that helpers needing to
     * access them don't need to make repeated calls to BufferGetBlockNumber()
     * and BufferGetPage().
     */
    block: BlockNumber,
    buffer: Buffer,
    page: Page,

    /*-------------------------------------------------------
     * Fields describing what to do to the page
     *-------------------------------------------------------
     */
    new_prune_xid: TransactionId, /* new prune hint value */
    latest_xid_removed: TransactionId,
    nredirected: c_int, /* numbers of entries in arrays below */
    ndead: c_int,
    nunused: c_int,
    nfrozen: c_int,
    /* arrays that accumulate indexes of items to be changed */
    redirected: [OffsetNumber; MAX_HEAP_TUPLES * 2],
    nowdead: [OffsetNumber; MAX_HEAP_TUPLES],
    nowunused: [OffsetNumber; MAX_HEAP_TUPLES],
    frozen: [HeapTupleFreeze; MAX_HEAP_TUPLES],

    /*
     * set_all_visible and set_all_frozen indicate if the all-visible and
     * all-frozen bits in the visibility map can be set for this page after
     * pruning. They are only tracked when the caller requests VM updates
     * (attempt_set_vm); otherwise they remain false throughout.
     *
     * NOTE: set_all_visible and set_all_frozen initially don't include
     * LP_DEAD items. That's convenient for heap_page_prune_and_freeze() to
     * use them to decide whether to opportunistically freeze the page or not.
     * The set_all_visible and set_all_frozen values ultimately used to set
     * the VM are adjusted to include LP_DEAD items after we determine whether
     * or not to opportunistically freeze.
     */
    set_all_visible: bool,
    set_all_frozen: bool,

    /*-------------------------------------------------------
     * Working state for HOT chain processing
     *-------------------------------------------------------
     */

    /*
     * 'root_items' contains offsets of all LP_REDIRECT line pointers and
     * normal non-HOT tuples.  They can be stand-alone items or the first item
     * in a HOT chain.  'heaponly_items' contains heap-only tuples which can
     * only be removed as part of a HOT chain.
     */
    nroot_items: c_int,
    root_items: [OffsetNumber; MAX_HEAP_TUPLES],
    nheaponly_items: c_int,
    heaponly_items: [OffsetNumber; MAX_HEAP_TUPLES],

    /*
     * processed[offnum] is true if item at offnum has been processed.
     *
     * This needs to be MaxHeapTuplesPerPage + 1 long as FirstOffsetNumber is
     * 1. Otherwise every access would need to subtract 1.
     */
    processed: [bool; MAX_HEAP_TUPLES + 1],

    /*
     * Tuple visibility is only computed once for each tuple, for correctness
     * and efficiency reasons; see comment in heap_page_prune_and_freeze() for
     * details.  This is of type int8[], instead of HTSV_Result[], so we can
     * use -1 to indicate no visibility has been computed, e.g. for LP_DEAD
     * items.
     *
     * This needs to be MaxHeapTuplesPerPage + 1 long as FirstOffsetNumber is
     * 1. Otherwise every access would need to subtract 1.
     */
    htsv: [int8; MAX_HEAP_TUPLES + 1],

    /*-------------------------------------------------------
     * Working state for freezing
     *-------------------------------------------------------
     */
    pagefrz: HeapPageFreeze,

    /*-------------------------------------------------------
     * Working state for visibility map processing
     *-------------------------------------------------------
     */

    /*
     * Caller must provide a pinned vmbuffer corresponding to the heap block
     * passed to heap_page_prune_and_freeze(). We will fix any corruption
     * found in the VM and set the VM if the page is all-visible/all-frozen.
     */
    vmbuffer: Buffer,

    /*
     * The state of the VM bits at the beginning of pruning and the state they
     * will be in at the end.
     */
    old_vmbits: uint8,
    new_vmbits: uint8,

    /* The newest xmin of live tuples on the page */
    newest_live_xid: TransactionId,

    /*-------------------------------------------------------
     * Information about what was done
     *
     * These fields are not used by pruning itself for the most part, but are
     * used to collect information about what was pruned and what state the
     * page is in after pruning, for the benefit of the caller.  They are
     * copied to the caller's PruneFreezeResult at the end.
     * -------------------------------------------------------
     */
    ndeleted: c_int, /* Number of tuples deleted from the page */

    /* Number of live and recently dead tuples, after pruning */
    live_tuples: c_int,
    recently_dead_tuples: c_int,

    /* Whether or not the page makes rel truncation unsafe */
    hastup: bool,

    /*
     * LP_DEAD items on the page after pruning.  Includes existing LP_DEAD
     * items
     */
    lpdead_items: c_int,            /* number of items in the array */
    deadoffsets: *mut OffsetNumber, /* points directly to presult->deadoffsets */
}

/* layout from the C compiler (sizeof, _Alignof and offsetof of PruneState) */
const _: () = assert!(size_of::<PruneState>() == 7720);
const _: () = assert!(align_of::<PruneState>() == 8);
const _: () = assert!(offset_of!(PruneState, vistest) == 0);
const _: () = assert!(offset_of!(PruneState, mark_unused_now) == 8);
const _: () = assert!(offset_of!(PruneState, attempt_freeze) == 9);
const _: () = assert!(offset_of!(PruneState, attempt_set_vm) == 10);
const _: () = assert!(offset_of!(PruneState, cutoffs) == 16);
const _: () = assert!(offset_of!(PruneState, relation) == 24);
const _: () = assert!(offset_of!(PruneState, block) == 32);
const _: () = assert!(offset_of!(PruneState, buffer) == 36);
const _: () = assert!(offset_of!(PruneState, page) == 40);
const _: () = assert!(offset_of!(PruneState, new_prune_xid) == 48);
const _: () = assert!(offset_of!(PruneState, latest_xid_removed) == 52);
const _: () = assert!(offset_of!(PruneState, nredirected) == 56);
const _: () = assert!(offset_of!(PruneState, ndead) == 60);
const _: () = assert!(offset_of!(PruneState, nunused) == 64);
const _: () = assert!(offset_of!(PruneState, nfrozen) == 68);
const _: () = assert!(offset_of!(PruneState, redirected) == 72);
const _: () = assert!(offset_of!(PruneState, nowdead) == 1236);
const _: () = assert!(offset_of!(PruneState, nowunused) == 1818);
const _: () = assert!(offset_of!(PruneState, frozen) == 2400);
const _: () = assert!(offset_of!(PruneState, set_all_visible) == 5892);
const _: () = assert!(offset_of!(PruneState, set_all_frozen) == 5893);
const _: () = assert!(offset_of!(PruneState, nroot_items) == 5896);
const _: () = assert!(offset_of!(PruneState, root_items) == 5900);
const _: () = assert!(offset_of!(PruneState, nheaponly_items) == 6484);
const _: () = assert!(offset_of!(PruneState, heaponly_items) == 6488);
const _: () = assert!(offset_of!(PruneState, processed) == 7070);
const _: () = assert!(offset_of!(PruneState, htsv) == 7362);
const _: () = assert!(offset_of!(PruneState, pagefrz) == 7656);
const _: () = assert!(offset_of!(PruneState, vmbuffer) == 7680);
const _: () = assert!(offset_of!(PruneState, old_vmbits) == 7684);
const _: () = assert!(offset_of!(PruneState, new_vmbits) == 7685);
const _: () = assert!(offset_of!(PruneState, newest_live_xid) == 7688);
const _: () = assert!(offset_of!(PruneState, ndeleted) == 7692);
const _: () = assert!(offset_of!(PruneState, live_tuples) == 7696);
const _: () = assert!(offset_of!(PruneState, recently_dead_tuples) == 7700);
const _: () = assert!(offset_of!(PruneState, hastup) == 7704);
const _: () = assert!(offset_of!(PruneState, lpdead_items) == 7708);
const _: () = assert!(offset_of!(PruneState, deadoffsets) == 7712);

/*
 * Type of visibility map corruption detected on a heap page and its
 * associated VM page. Passed to heap_page_fix_vm_corruption() so the caller
 * can specify what it found rather than having the function rederive the
 * corruption from page state.
 *
 * A C enum whose values are all nonnegative: unsigned int.
 */
type VMCorruptionType = c_uint;
/* VM bits are set but the heap page-level PD_ALL_VISIBLE flag is not */
const VM_CORRUPT_MISSING_PAGE_HINT: VMCorruptionType = 0;
/* LP_DEAD line pointers found on a page marked all-visible */
const VM_CORRUPT_LPDEAD: VMCorruptionType = 1;
/* Tuple not visible to all transactions on a page marked all-visible */
const VM_CORRUPT_TUPLE_VISIBILITY: VMCorruptionType = 2;

/*
 * Element offnum of one of PruneState's arrays (processed[], htsv[],
 * root_items[], ...), reached through a pointer: the C indexes the array
 * directly; every index is bounded by the page's line pointer count or by
 * an Assert of the C, as noted at each use.
 */
#[inline(always)]
unsafe fn elem<T, const N: usize>(arr: *mut [T; N], i: usize) -> *mut T {
    (arr as *mut T).add(i)
}

/*
 * Optionally prune and repair fragmentation in the specified page.
 *
 * This is an opportunistic function.  It will perform housekeeping
 * only if the page heuristically looks like a candidate for pruning and we
 * can acquire buffer cleanup lock without blocking.
 *
 * Note: this is called quite often.  It's important that it fall out quickly
 * if there's not any use in pruning.
 *
 * Caller must have pin on the buffer, and must *not* have a lock on it.
 *
 * This function may pin *vmbuffer. It's passed by reference so the caller can
 * reuse the pin across calls, avoiding repeated pin/unpin cycles. If we find
 * VM corruption during pruning, we will fix it. Caller is responsible for
 * unpinning *vmbuffer.
 *
 * rel_read_only is true if we determined at plan time that the query does not
 * modify the relation. It is counterproductive to set the VM if the query
 * will immediately clear it.
 *
 * As noted in ScanRelIsReadOnly(), INSERT ... SELECT from the same table will
 * report the scan relation as read-only. This is usually harmless in
 * practice. It is useful to set scanned pages all-visible that won't be
 * inserted into. Pages it does insert to will rarely meet the criteria for
 * pruning, and those that do are likely to contain in-progress inserts which
 * make the page not fully all-visible.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_page_prune_opt(
    relation: Relation,
    buffer: Buffer,
    vmbuffer: *mut Buffer,
    rel_read_only: bool,
) {
    let page: Page = BufferGetPage(buffer);
    let prune_xid: TransactionId;
    let vistest: *mut GlobalVisState;
    let mut minfree: Size;

    /*
     * We can't write WAL in recovery mode, so there's no point trying to
     * clean the page. The primary will likely issue a cleaning WAL record
     * soon anyway, so this is no particular loss.
     */
    if RecoveryInProgress() {
        return;
    }

    /*
     * First check whether there's any chance there's something to prune,
     * determining the appropriate horizon is a waste if there's no prune_xid
     * (i.e. no updates/deletes left potentially dead tuples around and no
     * inserts inserted new tuples that may be visible to all).
     */
    prune_xid = PageGetPruneXid(page);
    if !TransactionIdIsValid(prune_xid) {
        return;
    }

    /*
     * Check whether prune_xid indicates that there may be dead rows that can
     * be cleaned up.
     */
    vistest = GlobalVisTestFor(relation);

    if !GlobalVisTestIsRemovableXid(vistest, prune_xid, true) {
        return;
    }

    /*
     * We prune when a previous UPDATE failed to find enough space on the page
     * for a new tuple version, or when free space falls below the relation's
     * fill-factor target (but not less than 10%).
     *
     * Checking free space here is questionable since we aren't holding any
     * lock on the buffer; in the worst case we could get a bogus answer. It's
     * unlikely to be *seriously* wrong, though, since reading either pd_lower
     * or pd_upper is probably atomic.  Avoiding taking a lock seems more
     * important than sometimes getting a wrong answer in what is after all
     * just a heuristic estimate.
     */
    minfree = RelationGetTargetPageFreeSpace(relation, HEAP_DEFAULT_FILLFACTOR) as Size;
    /* Max(size_t, int): the int is converted to size_t */
    minfree = Max(minfree, (BLCKSZ / 10) as Size);

    if PageIsFull(page) || PageGetHeapFreeSpace(page) < minfree {
        let mut record_free_space: bool = false;
        let mut freespace: Size = 0;

        /*
         * Pin the VM page before taking the heap cleanup lock. This may
         * occasionally lead to an unnecessary pin when the buffer is
         * contended, but the same VM page covers many heap pages, so there is
         * a good chance for the work to be reusable.
         */
        visibilitymap_pin(relation, BufferGetBlockNumber(buffer), vmbuffer);

        /* OK, try to get exclusive buffer lock */
        if !ConditionalLockBufferForCleanup(buffer) {
            return;
        }

        /*
         * Now that we have buffer lock, get accurate information about the
         * page's free space, and recheck the heuristic about whether to
         * prune.
         */
        if PageIsFull(page) || PageGetHeapFreeSpace(page) < minfree {
            let mut dummy_off_loc: OffsetNumber = 0;
            let mut presult: PruneFreezeResult = core::mem::zeroed(); /* uninitialized in the C */
            let mut params: PruneFreezeParams = core::mem::zeroed(); /* uninitialized in the C */

            params.relation = relation;
            params.buffer = buffer;
            params.vmbuffer = *vmbuffer;
            params.reason = PRUNE_ON_ACCESS;
            params.vistest = vistest;
            params.cutoffs = core::ptr::null_mut();

            /*
             * We don't pass the HEAP_PAGE_PRUNE_MARK_UNUSED_NOW option
             * regardless of whether or not the relation has indexes, since we
             * cannot safely determine that during on-access pruning with the
             * current implementation.
             */
            params.options = HEAP_PAGE_PRUNE_ALLOW_FAST_PATH;
            if rel_read_only {
                params.options |= HEAP_PAGE_PRUNE_SET_VM;
            }

            heap_page_prune_and_freeze(
                &raw mut params,
                &raw mut presult,
                &raw mut dummy_off_loc,
                core::ptr::null_mut(),
                core::ptr::null_mut(),
            );

            /*
             * Report the number of tuples reclaimed to pgstats.  This is
             * presult.ndeleted minus the number of newly-LP_DEAD-set items.
             *
             * We derive the number of dead tuples like this to avoid totally
             * forgetting about items that were set to LP_DEAD, since they
             * still need to be cleaned up by VACUUM.  We only want to count
             * heap-only tuples that just became LP_UNUSED in our report,
             * which don't.
             *
             * VACUUM doesn't have to compensate in the same way when it
             * tracks ndeleted, since it will set the same LP_DEAD items to
             * LP_UNUSED separately.
             */
            if presult.ndeleted > presult.nnewlpdead {
                pgstat_update_heap_dead_tuples(
                    relation,
                    presult.ndeleted.wrapping_sub(presult.nnewlpdead),
                );
            }

            /*
             * If this prune newly set the page all-visible, VACUUM may later
             * skip the page and not update the free space map (FSM) for it.
             * Keep the FSM from going stale by recording it now. We do not
             * want to update the freespace map otherwise, to reserve
             * freespace on this page for HOT updates.
             */
            if presult.newly_all_visible {
                record_free_space = true;
                freespace = PageGetHeapFreeSpace(page);
            }
        }

        /* And release buffer lock */
        LockBuffer(buffer, BUFFER_LOCK_UNLOCK);

        /*
         * RecordPageWithFreeSpace() only dirties the FSM when the recorded
         * free-space category actually changes. Note that vacuum will still
         * do FreeSpaceMapVacuum() for ranges of pages that are skipped, so we
         * don't have to worry about that here.
         */
        if record_free_space {
            RecordPageWithFreeSpace(relation, BufferGetBlockNumber(buffer), freespace);
        }
    }
}

/*
 * Helper for heap_page_prune_and_freeze() to initialize the PruneState using
 * the provided parameters.
 *
 * params, new_relfrozen_xid, new_relmin_mxid, and presult are input
 * parameters and are not modified by this function. Only prstate is modified.
 */
unsafe fn prune_freeze_setup(
    params: *mut PruneFreezeParams,
    new_relfrozen_xid: *mut TransactionId,
    new_relmin_mxid: *mut MultiXactId,
    presult: *mut PruneFreezeResult,
    prstate: *mut PruneState,
) {
    /* Copy parameters to prstate */
    (*prstate).vistest = (*params).vistest;
    (*prstate).mark_unused_now = ((*params).options & HEAP_PAGE_PRUNE_MARK_UNUSED_NOW) != 0;

    /* cutoffs must be provided if we will attempt freezing */
    Assert!(((*params).options & HEAP_PAGE_PRUNE_FREEZE) == 0 || !(*params).cutoffs.is_null());
    (*prstate).attempt_freeze = ((*params).options & HEAP_PAGE_PRUNE_FREEZE) != 0;
    (*prstate).attempt_set_vm = ((*params).options & HEAP_PAGE_PRUNE_SET_VM) != 0;
    (*prstate).cutoffs = (*params).cutoffs;
    (*prstate).relation = (*params).relation;
    (*prstate).block = BufferGetBlockNumber((*params).buffer);
    (*prstate).buffer = (*params).buffer;
    (*prstate).page = BufferGetPage((*params).buffer);

    /*
     * The caller must have pinned the VM page covering this heap block. If it
     * doesn't have the correct page pinned, visibilitymap_get_status() will
     * silently release the caller's pin and take its own, leaving the caller
     * holding a stale buffer and leaking ours.
     */
    Assert!(visibilitymap_pin_ok((*prstate).block, (*params).vmbuffer));
    (*prstate).vmbuffer = (*params).vmbuffer;
    (*prstate).new_vmbits = 0;
    (*prstate).old_vmbits = visibilitymap_get_status(
        (*prstate).relation,
        (*prstate).block,
        &raw mut (*prstate).vmbuffer,
    );

    /*
     * Our strategy is to scan the page and make lists of items to change,
     * then apply the changes within a critical section.  This keeps as much
     * logic as possible out of the critical section, and also ensures that
     * WAL replay will work the same as the normal case.
     *
     * First, initialize the new pd_prune_xid value to zero (indicating no
     * prunable tuples).  If we find any tuples which may soon become
     * prunable, we will save the lowest relevant XID in new_prune_xid. Also
     * initialize the rest of our working state.
     */
    (*prstate).new_prune_xid = InvalidTransactionId;
    (*prstate).latest_xid_removed = InvalidTransactionId;
    /* prstate->nredirected = prstate->ndead = prstate->nunused = 0; */
    (*prstate).nredirected = 0;
    (*prstate).ndead = 0;
    (*prstate).nunused = 0;
    (*prstate).nfrozen = 0;
    (*prstate).nroot_items = 0;
    (*prstate).nheaponly_items = 0;

    /* initialize page freezing working state */
    (*prstate).pagefrz.freeze_required = false;
    (*prstate).pagefrz.FreezePageConflictXid = InvalidTransactionId;
    if (*prstate).attempt_freeze {
        Assert!(!new_relfrozen_xid.is_null() && !new_relmin_mxid.is_null());
        (*prstate).pagefrz.FreezePageRelfrozenXid = *new_relfrozen_xid;
        (*prstate).pagefrz.NoFreezePageRelfrozenXid = *new_relfrozen_xid;
        (*prstate).pagefrz.FreezePageRelminMxid = *new_relmin_mxid;
        (*prstate).pagefrz.NoFreezePageRelminMxid = *new_relmin_mxid;
    } else {
        Assert!(new_relfrozen_xid.is_null() && new_relmin_mxid.is_null());
        (*prstate).pagefrz.FreezePageRelminMxid = InvalidMultiXactId;
        (*prstate).pagefrz.NoFreezePageRelminMxid = InvalidMultiXactId;
        (*prstate).pagefrz.FreezePageRelfrozenXid = InvalidTransactionId;
        (*prstate).pagefrz.NoFreezePageRelfrozenXid = InvalidTransactionId;
    }

    (*prstate).ndeleted = 0;
    (*prstate).live_tuples = 0;
    (*prstate).recently_dead_tuples = 0;
    (*prstate).hastup = false;
    (*prstate).lpdead_items = 0;

    /*
     * deadoffsets are filled in during pruning but are only used to populate
     * PruneFreezeResult->deadoffsets. To avoid needing two copies of the
     * array, just save a pointer to the result offsets array in the
     * PruneState.
     */
    (*prstate).deadoffsets = &raw mut (*presult).deadoffsets as *mut OffsetNumber;

    /*
     * We track whether the page will be all-visible/all-frozen at the end of
     * pruning and freezing. While examining tuple visibility, we'll set
     * set_all_visible to false if there are tuples on the page not visible to
     * all running and future transactions. If setting the VM is enabled for
     * this scan, we will do so if the page ends up being all-visible.
     *
     * We also keep track of the newest live XID, which is used to calculate
     * the snapshot conflict horizon for a WAL record setting the VM.
     */
    (*prstate).set_all_visible = (*prstate).attempt_set_vm;
    (*prstate).newest_live_xid = InvalidTransactionId;

    /*
     * Currently, only VACUUM performs freezing, but other callers may in the
     * future. We must initialize set_all_frozen based on whether or not the
     * caller passed HEAP_PAGE_PRUNE_FREEZE, because if they did not, we won't
     * call heap_prepare_freeze_tuple() for each tuple, and set_all_frozen
     * will never be cleared for tuples that need freezing. This would lead to
     * incorrectly setting the visibility map all-frozen for this page. We
     * can't set the page all-frozen in the VM if the caller didn't pass
     * HEAP_PAGE_PRUNE_SET_VM.
     *
     * When freezing is not required (no XIDs/MXIDs older than the freeze
     * cutoff), we may still choose to "opportunistically" freeze if doing so
     * would make the page all-frozen.
     *
     * We will not be able to freeze the whole page at the end of vacuum if
     * there are tuples present that are not visible to everyone or if there
     * are dead tuples which will not be removable. However, dead tuples that
     * will be removed by the end of vacuum should not prevent this
     * opportunistic freezing.
     *
     * Therefore, we do not clear set_all_visible and set_all_frozen when we
     * encounter LP_DEAD items. Instead, we correct them after deciding
     * whether to freeze, but before updating the VM, to avoid setting the VM
     * bits incorrectly.
     */
    (*prstate).set_all_frozen = (*prstate).attempt_freeze && (*prstate).attempt_set_vm;
}

/*
 * Helper for heap_page_prune_and_freeze(). Iterates over every tuple on the
 * page, examines its visibility information, and determines the appropriate
 * action for each tuple. All tuples are processed and classified during this
 * phase, but no modifications are made to the page until the later execution
 * stage.
 *
 * *off_loc is used for error callback and cleared before returning.
 */
unsafe fn prune_freeze_plan(prstate: *mut PruneState, off_loc: *mut OffsetNumber) {
    pg_func!(prune_freeze_plan);
    let page: Page = (*prstate).page;
    let blockno: BlockNumber = (*prstate).block;
    let maxoff: OffsetNumber = PageGetMaxOffsetNumber((*prstate).page);
    let mut offnum: OffsetNumber;
    let mut tup: HeapTupleData = core::mem::zeroed(); /* uninitialized in the C */

    tup.t_tableOid = RelationGetRelid((*prstate).relation);

    /*
     * Determine HTSV for all tuples, and queue them up for processing as HOT
     * chain roots or as heap-only items.
     *
     * Determining HTSV only once for each tuple is required for correctness,
     * to deal with cases where running HTSV twice could result in different
     * results.  For example, RECENTLY_DEAD can turn to DEAD if another
     * checked item causes GlobalVisTestIsRemovableFullXid() to update the
     * horizon, or INSERT_IN_PROGRESS can change to DEAD if the inserting
     * transaction aborts.
     *
     * It's also good for performance. Most commonly tuples within a page are
     * stored at decreasing offsets (while the items are stored at increasing
     * offsets). When processing all tuples on a page this leads to reading
     * memory at decreasing offsets within a page, with a variable stride.
     * That's hard for CPU prefetchers to deal with. Processing the items in
     * reverse order (and thus the tuples in increasing order) increases
     * prefetching efficiency significantly / decreases the number of cache
     * misses.
     */
    offnum = maxoff;
    while offnum >= FirstOffsetNumber {
        let itemid: ItemId = PageGetItemId(page, offnum);
        let htup: HeapTupleHeader;

        /*
         * Set the offset number so that we can display it along with any
         * error that occurred while processing this tuple.
         */
        *off_loc = offnum;

        /* offnum is at most maxoff, at most MaxHeapTuplesPerPage */
        *elem(&raw mut (*prstate).processed, offnum as usize) = false;
        *elem(&raw mut (*prstate).htsv, offnum as usize) = -1;

        /* Nothing to do if slot doesn't contain a tuple */
        if !ItemIdIsUsed(itemid) {
            heap_prune_record_unchanged_lp_unused(prstate, offnum);
            offnum = OffsetNumberPrev(offnum);
            continue;
        }

        if ItemIdIsDead(itemid) {
            /*
             * If the caller set mark_unused_now true, we can set dead line
             * pointers LP_UNUSED now.
             */
            if unlikely((*prstate).mark_unused_now) {
                heap_prune_record_unused(prstate, offnum, false);
            } else {
                heap_prune_record_unchanged_lp_dead(prstate, offnum);
            }
            offnum = OffsetNumberPrev(offnum);
            continue;
        }

        if ItemIdIsRedirected(itemid) {
            /* This is the start of a HOT chain */
            *elem(
                &raw mut (*prstate).root_items,
                (*prstate).nroot_items as usize,
            ) = offnum;
            (*prstate).nroot_items += 1;
            offnum = OffsetNumberPrev(offnum);
            continue;
        }

        Assert!(ItemIdIsNormal(itemid));

        /*
         * Get the tuple's visibility status and queue it up for processing.
         */
        htup = PageGetItem(page, itemid) as HeapTupleHeader;
        tup.t_data = htup;
        tup.t_len = ItemIdGetLength(itemid) as uint32;
        ItemPointerSet(&raw mut tup.t_self, blockno, offnum);

        *elem(&raw mut (*prstate).htsv, offnum as usize) =
            heap_prune_satisfies_vacuum(prstate, &raw mut tup) as int8;

        if !HeapTupleHeaderIsHeapOnly(htup) {
            *elem(
                &raw mut (*prstate).root_items,
                (*prstate).nroot_items as usize,
            ) = offnum;
            (*prstate).nroot_items += 1;
        } else {
            *elem(
                &raw mut (*prstate).heaponly_items,
                (*prstate).nheaponly_items as usize,
            ) = offnum;
            (*prstate).nheaponly_items += 1;
        }
        offnum = OffsetNumberPrev(offnum);
    }

    /*
     * Process HOT chains.
     *
     * We added the items to the array starting from 'maxoff', so by
     * processing the array in reverse order, we process the items in
     * ascending offset number order.  The order doesn't matter for
     * correctness, but some quick micro-benchmarking suggests that this is
     * faster.  (Earlier PostgreSQL versions, which scanned all the items on
     * the page instead of using the root_items array, also did it in
     * ascending offset number order.)
     */
    let mut i: c_int = (*prstate).nroot_items - 1;
    while i >= 0 {
        offnum = *elem(&raw mut (*prstate).root_items, i as usize);

        /* Ignore items already processed as part of an earlier chain */
        if *elem(&raw mut (*prstate).processed, offnum as usize) {
            i -= 1;
            continue;
        }

        /* see preceding loop */
        *off_loc = offnum;

        /* Process this item or chain of items */
        heap_prune_chain(maxoff, offnum, prstate);
        i -= 1;
    }

    /*
     * Process any heap-only tuples that were not already processed as part of
     * a HOT chain.
     */
    let mut i: c_int = (*prstate).nheaponly_items - 1;
    while i >= 0 {
        offnum = *elem(&raw mut (*prstate).heaponly_items, i as usize);

        if *elem(&raw mut (*prstate).processed, offnum as usize) {
            i -= 1;
            continue;
        }

        /* see preceding loop */
        *off_loc = offnum;

        /*
         * If the tuple is DEAD and doesn't chain to anything else, mark it
         * unused.  (If it does chain, we can only remove it as part of
         * pruning its chain.)
         *
         * We need this primarily to handle aborted HOT updates, that is,
         * XMIN_INVALID heap-only tuples.  Those might not be linked to by any
         * chain, since the parent tuple might be re-updated before any
         * pruning occurs.  So we have to be able to reap them separately from
         * chain-pruning.  (Note that HeapTupleHeaderIsHotUpdated will never
         * return true for an XMIN_INVALID tuple, so this code will work even
         * when there were sequential updates within the aborted transaction.)
         */
        /* the int8 is promoted to int and compared with the enum constant */
        if *elem(&raw mut (*prstate).htsv, offnum as usize) as c_int == HEAPTUPLE_DEAD as c_int {
            let itemid: ItemId = PageGetItemId(page, offnum);
            let htup: HeapTupleHeader = PageGetItem(page, itemid) as HeapTupleHeader;

            if likely(!HeapTupleHeaderIsHotUpdated(htup)) {
                HeapTupleHeaderAdvanceConflictHorizon(htup, &raw mut (*prstate).latest_xid_removed);
                heap_prune_record_unused(prstate, offnum, true);
            } else {
                /*
                 * This tuple should've been processed and removed as part of
                 * a HOT chain, so something's wrong.  To preserve evidence,
                 * we don't dare to remove it.  We cannot leave behind a DEAD
                 * tuple either, because that will cause VACUUM to error out.
                 * Throwing an error with a distinct error message seems like
                 * the least bad option.
                 */
                elog!(
                    ERROR,
                    "dead heap-only tuple (%u, %d) is not linked to from any HOT chain",
                    blockno,
                    offnum as c_int
                );
            }
        } else {
            heap_prune_record_unchanged_lp_normal(prstate, offnum);
        }
        i -= 1;
    }

    /* We should now have processed every tuple exactly once  */
    if ASSERT_CHECKING {
        offnum = FirstOffsetNumber;
        while offnum <= maxoff {
            *off_loc = offnum;

            Assert!(*elem(&raw mut (*prstate).processed, offnum as usize));
            offnum = OffsetNumberNext(offnum);
        }
    }

    /* Clear the offset information once we have processed the given page. */
    *off_loc = InvalidOffsetNumber;
}

/*
 * Decide whether to proceed with freezing according to the freeze plans
 * prepared for the current heap buffer. If freezing is chosen, this function
 * performs several pre-freeze checks.
 *
 * The values of do_prune, do_hint_prune, and did_tuple_hint_fpi must be
 * determined before calling this function.
 *
 * prstate is both an input and output parameter.
 *
 * Returns true if we should apply the freeze plans and freeze tuples on the
 * page, and false otherwise.
 */
unsafe fn heap_page_will_freeze(
    did_tuple_hint_fpi: bool,
    do_prune: bool,
    do_hint_prune: bool,
    prstate: *mut PruneState,
) -> bool {
    let mut do_freeze: bool = false;

    /*
     * If the caller specified we should not attempt to freeze any tuples,
     * validate that everything is in the right state and return.
     */
    if !(*prstate).attempt_freeze {
        Assert!(!(*prstate).set_all_frozen && (*prstate).nfrozen == 0);
        return false;
    }

    if (*prstate).pagefrz.freeze_required {
        /*
         * heap_prepare_freeze_tuple indicated that at least one XID/MXID from
         * before FreezeLimit/MultiXactCutoff is present.  Must freeze to
         * advance relfrozenxid/relminmxid.
         */
        do_freeze = true;
    } else {
        /*
         * Opportunistically freeze the page if we are generating an FPI
         * anyway and if doing so means that we can set the page all-frozen
         * afterwards (might not happen until VACUUM's final heap pass).
         *
         * XXX: Previously, we knew if pruning emitted an FPI by checking
         * pgWalUsage.wal_fpi before and after pruning.  Once the freeze and
         * prune records were combined, this heuristic couldn't be used
         * anymore.  The opportunistic freeze heuristic must be improved;
         * however, for now, try to approximate the old logic.
         */
        if (*prstate).set_all_frozen && (*prstate).nfrozen > 0 {
            Assert!((*prstate).set_all_visible);

            /*
             * Freezing would make the page all-frozen.  Have already emitted
             * an FPI or will do so anyway?
             */
            if RelationNeedsWAL((*prstate).relation) {
                if did_tuple_hint_fpi {
                    do_freeze = true;
                } else if do_prune {
                    if XLogCheckBufferNeedsBackup((*prstate).buffer) {
                        do_freeze = true;
                    }
                } else if do_hint_prune {
                    if XLogHintBitIsNeeded() && XLogCheckBufferNeedsBackup((*prstate).buffer) {
                        do_freeze = true;
                    }
                }
            }
        }
    }

    if do_freeze {
        /*
         * Validate the tuples we will be freezing before entering the
         * critical section.
         */
        heap_pre_freeze_checks(
            (*prstate).buffer,
            &raw mut (*prstate).frozen as *mut HeapTupleFreeze,
            (*prstate).nfrozen,
        );
        Assert!(TransactionIdPrecedes(
            (*prstate).pagefrz.FreezePageConflictXid,
            (*(*prstate).cutoffs).OldestXmin
        ));
    } else if (*prstate).nfrozen > 0 {
        /*
         * The page contained some tuples that were not already frozen, and we
         * chose not to freeze them now.  The page won't be all-frozen then.
         */
        Assert!(!(*prstate).pagefrz.freeze_required);

        (*prstate).set_all_frozen = false;
        (*prstate).nfrozen = 0; /* avoid miscounts in instrumentation */
    } else {
        /*
         * We have no freeze plans to execute.  The page might already be
         * all-frozen (perhaps only following pruning), though.  Such pages
         * can be marked all-frozen in the VM by our caller, even though none
         * of its tuples were newly frozen here.
         */
    }

    do_freeze
}

/*
 * Emit a warning about and fix visibility map corruption on the given page.
 *
 * The caller specifies the type of corruption it has already detected via
 * corruption_type, so that we can emit the appropriate warning. All cases
 * result in the VM bits being cleared; corruption types where PD_ALL_VISIBLE
 * is incorrectly set also clear PD_ALL_VISIBLE.
 *
 * Must be called while holding an exclusive lock on the heap buffer. Dead
 * items and not all-visible tuples must have been discovered under that same
 * lock. Although we do not hold a lock on the VM buffer, it is pinned, and
 * the heap buffer is exclusively locked, ensuring that no other backend can
 * update the VM bits corresponding to this heap page.
 *
 * This function makes changes to the VM and, potentially, the heap page, but
 * it does not need to be done in a critical section.
 */
unsafe fn heap_page_fix_vm_corruption(
    prstate: *mut PruneState,
    offnum: OffsetNumber,
    corruption_type: VMCorruptionType,
) {
    pg_func!(heap_page_fix_vm_corruption);
    let relname: *const c_char = RelationGetRelationName((*prstate).relation);
    let mut do_clear_vm: bool = false;
    let mut do_clear_heap: bool = false;

    Assert!(BufferIsLockedByMeInMode(
        (*prstate).buffer,
        BUFFER_LOCK_EXCLUSIVE
    ));

    match corruption_type {
        VM_CORRUPT_LPDEAD => {
            ereport!(
                WARNING,
                errcode(ERRCODE_DATA_CORRUPTED),
                errmsg!("dead line pointer found on page marked all-visible"),
                /* offnum is promoted to int and printed with %u */
                errcontext!(
                    "relation \"%s\", page %u, tuple %u",
                    relname,
                    (*prstate).block,
                    offnum as c_int as c_uint
                )
            );
            do_clear_vm = true;
            do_clear_heap = true;
        }

        VM_CORRUPT_TUPLE_VISIBILITY => {
            /*
             * A HEAPTUPLE_LIVE tuple on an all-visible page can appear to not
             * be visible to everyone when
             * GetOldestNonRemovableTransactionId() returns a conservative
             * value that's older than the real safe xmin. That is not
             * corruption -- the PD_ALL_VISIBLE flag is still correct.
             *
             * However, dead tuple versions, in-progress inserts, and
             * in-progress deletes should never appear on a page marked
             * all-visible. That indicates real corruption. PD_ALL_VISIBLE
             * should have been cleared by the DML operation that deleted or
             * inserted the tuple.
             */
            ereport!(
                WARNING,
                errcode(ERRCODE_DATA_CORRUPTED),
                errmsg!("tuple not visible to all transactions found on page marked all-visible"),
                /* offnum is promoted to int and printed with %u */
                errcontext!(
                    "relation \"%s\", page %u, tuple %u",
                    relname,
                    (*prstate).block,
                    offnum as c_int as c_uint
                )
            );
            do_clear_vm = true;
            do_clear_heap = true;
        }

        VM_CORRUPT_MISSING_PAGE_HINT => {
            /*
             * As of PostgreSQL 9.2, the visibility map bit should never be
             * set if the page-level bit is clear. However, for vacuum, it's
             * possible that the bit got cleared after
             * heap_vac_scan_next_block() was called, so we must recheck now
             * that we have the buffer lock before concluding that the VM is
             * corrupt.
             */
            Assert!(!PageIsAllVisible((*prstate).page));
            Assert!(((*prstate).old_vmbits as c_int & VISIBILITYMAP_VALID_BITS) != 0);
            ereport!(
                WARNING,
                errcode(ERRCODE_DATA_CORRUPTED),
                errmsg!("page is not marked all-visible but visibility map bit is set"),
                errcontext!("relation \"%s\", page %u", relname, (*prstate).block)
            );
            do_clear_vm = true;
        }

        /* the C's switch has no default: every caller passes one of the three */
        _ => {}
    }

    Assert!(do_clear_heap || do_clear_vm);

    /* Avoid marking the buffer dirty if PD_ALL_VISIBLE is already clear */
    if do_clear_heap {
        Assert!(PageIsAllVisible((*prstate).page));
        PageClearAllVisible((*prstate).page);
        MarkBufferDirtyHint((*prstate).buffer, true);
    }

    if do_clear_vm {
        LockBuffer((*prstate).vmbuffer, BUFFER_LOCK_EXCLUSIVE);
        /* This VM clear is not WAL-logged, so its return value is not needed. */
        let _ = visibilitymap_clear(
            (*prstate).relation,
            (*prstate).block,
            (*prstate).vmbuffer,
            VISIBILITYMAP_VALID_BITS as uint8,
        );
        LockBuffer((*prstate).vmbuffer, BUFFER_LOCK_UNLOCK);
        (*prstate).old_vmbits = 0;
    }
}

/*
 * Decide whether to set the visibility map bits (all-visible and all-frozen)
 * for the current page using information from the PruneState and VM.
 *
 * This function does not actually set the VM bits or page-level visibility
 * hint, PD_ALL_VISIBLE.
 *
 * This should be called only after do_freeze has been decided (and do_prune
 * has been set), as these factor into our heuristic-based decision.
 *
 * Returns true if one or both VM bits should be set and false otherwise.
 */
unsafe fn heap_page_will_set_vm(
    prstate: *mut PruneState,
    reason: PruneReason,
    do_prune: bool,
    do_freeze: bool,
) -> bool {
    if !(*prstate).attempt_set_vm {
        return false;
    }

    if !(*prstate).set_all_visible {
        return false;
    }

    /*
     * If this is an on-access call and we're not actually pruning or
     * freezing, consider whether setting the VM would cost us an additional
     * heap page FPI. If the relation isn't WAL-logged, or if hint bits are
     * not WAL-logged, setting the VM won't include a heap page FPI (the
     * latter passes REGBUF_NO_IMAGE for the heap page), apart from a page
     * that has never been WAL-logged, which we don't bother about here.
     */
    if reason == PRUNE_ON_ACCESS
        && !do_prune
        && !do_freeze
        && RelationNeedsWAL((*prstate).relation)
        && XLogHintBitIsNeeded()
    {
        /*
         * Because the page is known to be all-visible, we will clear
         * pd_prune_xid regardless of whether we actually set the page
         * all-visible in the VM. That clear is a hint update which is not
         * WAL-logged, other than an FPI for torn-page protection, so in some
         * cases we want to avoid setting the VM if doing so would cost us a
         * heap page FPI that clearing pd_prune_xid wouldn't have.
         *
         * Since hint bits are WAL-logged, if the buffer is clean, clearing
         * pd_prune_xid will already emit a heap page FPI if one is needed, so
         * there's no reason to avoid setting the VM.
         *
         * However, if the heap buffer is already dirty, clearing pd_prune_xid
         * will never emit an FPI. So avoid setting the VM if the page hasn't
         * been WAL-logged since the current checkpoint began, as the record
         * setting the VM would then include a heap page FPI.
         */
        if BufferIsDirty((*prstate).buffer) && XLogCheckBufferNeedsBackup((*prstate).buffer) {
            /* prstate->set_all_visible = prstate->set_all_frozen = false; */
            (*prstate).set_all_visible = false;
            (*prstate).set_all_frozen = false;
            return false;
        }
    }

    (*prstate).new_vmbits = VISIBILITYMAP_ALL_VISIBLE as uint8;

    if (*prstate).set_all_frozen {
        (*prstate).new_vmbits =
            ((*prstate).new_vmbits as c_int | VISIBILITYMAP_ALL_FROZEN) as uint8;
    }

    if (*prstate).new_vmbits == (*prstate).old_vmbits {
        (*prstate).new_vmbits = 0;
        return false;
    }

    true
}

/*
 * If the page is already all-frozen, or already all-visible and freezing
 * won't be attempted, there is no remaining work and we can use the fast path
 * to avoid the expensive overhead of heap_page_prune_and_freeze().
 *
 * This can happen when the page has a stale prune hint, or if VACUUM is
 * scanning an already all-frozen page due to SKIP_PAGES_THRESHOLD.
 *
 * The caller must already have examined the visibility map and saved the
 * status of the page's VM bits in prstate->old_vmbits. Caller must hold a
 * content lock on the heap page since it will examine line pointers.
 *
 * Before calling prune_freeze_fast_path(), the caller should first
 * check for and fix any discrepancy between the page-level visibility hint
 * and the visibility map. Otherwise, the fast path will always prevent us
 * from getting them in sync. Note that if there are tuples on the page that
 * are not visible to all but the VM is incorrectly marked
 * all-visible/all-frozen, we will not get the chance to fix that corruption
 * when using the fast path.
 */
unsafe fn prune_freeze_fast_path(prstate: *mut PruneState, presult: *mut PruneFreezeResult) {
    let maxoff: OffsetNumber = PageGetMaxOffsetNumber((*prstate).page);
    let page: Page = (*prstate).page;

    Assert!(
        ((*prstate).old_vmbits as c_int & VISIBILITYMAP_ALL_FROZEN) != 0
            || (((*prstate).old_vmbits as c_int & VISIBILITYMAP_ALL_VISIBLE) != 0
                && !(*prstate).attempt_freeze)
    );

    /* We'll fill in presult for the caller */
    memset(presult as *mut c_void, 0, size_of::<PruneFreezeResult>());

    /* Clear any stale prune hint */
    if TransactionIdIsValid(PageGetPruneXid(page)) {
        PageClearPrunable(page);
        MarkBufferDirtyHint((*prstate).buffer, true);
    }

    if PageIsEmpty(page) {
        return;
    }

    /*
     * Since the page is all-visible, a count of the normal ItemIds on the
     * page should be sufficient for vacuum's live tuple count.
     */
    let mut off: OffsetNumber = FirstOffsetNumber;
    while off <= maxoff {
        let lp: ItemId = PageGetItemId(page, off);

        if !ItemIdIsUsed(lp) {
            off = OffsetNumberNext(off);
            continue;
        }

        (*presult).hastup = true;

        if ItemIdIsNormal(lp) {
            /* at most maxoff */
            (*prstate).live_tuples += 1;
        }
        off = OffsetNumberNext(off);
    }

    (*presult).live_tuples = (*prstate).live_tuples;
}

/*
 * Prune and repair fragmentation and potentially freeze tuples on the
 * specified page. If the page's visibility status has changed, update it in
 * the VM.
 *
 * Caller must have pin and buffer cleanup lock on the page.  Note that we
 * don't update the FSM information for page on caller's behalf.  Caller might
 * also need to account for a reduction in the length of the line pointer
 * array following array truncation by us.
 *
 * params contains the input parameters used to control freezing and pruning
 * behavior. See the definition of PruneFreezeParams for more on what each
 * parameter does.
 *
 * If the HEAP_PAGE_PRUNE_FREEZE option is set in params, we will freeze
 * tuples if it's required in order to advance relfrozenxid / relminmxid, or
 * if it's considered advantageous for overall system performance to do so
 * now.  The 'params.cutoffs', 'presult', 'new_relfrozen_xid' and
 * 'new_relmin_mxid' arguments are required when freezing.
 *
 * A vmbuffer corresponding to the heap page is also passed and if the page is
 * found to be all-visible/all-frozen, we will set it in the VM.
 *
 * presult contains output parameters needed by callers, such as the number of
 * tuples removed and the offsets of dead items on the page after pruning.
 * heap_page_prune_and_freeze() is responsible for initializing it.  Required
 * by all callers.
 *
 * off_loc is the offset location required by the caller to use in error
 * callback.
 *
 * new_relfrozen_xid and new_relmin_mxid must be provided by the caller if the
 * HEAP_PAGE_PRUNE_FREEZE option is set in params.  On entry, they contain the
 * oldest XID and multi-XID seen on the relation so far.  They will be updated
 * with the oldest values present on the page after pruning.  After processing
 * the whole relation, VACUUM can use these values as the new
 * relfrozenxid/relminmxid for the relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_page_prune_and_freeze(
    params: *mut PruneFreezeParams,
    presult: *mut PruneFreezeResult,
    off_loc: *mut OffsetNumber,
    new_relfrozen_xid: *mut TransactionId,
    new_relmin_mxid: *mut MultiXactId,
) {
    /*
     * PERF: uninitialized, as in the C; zeroing it cost a 7 kB memset on
     * every call.  As in 19.0, prune_freeze_setup() writes every scalar
     * field, the arrays are read only below the counts kept with them, and
     * prune_freeze_plan() sets processed[] and htsv[] for every item on the
     * page before reading them.
     */
    let mut prstate_buf: MaybeUninit<PruneState> = MaybeUninit::uninit();
    let prstate: *mut PruneState = prstate_buf.as_mut_ptr();
    let do_freeze: bool;
    let do_prune: bool;
    let do_hint_prune: bool;
    let do_set_vm: bool;
    let did_tuple_hint_fpi: bool;
    let fpi_before: int64 = pgWalUsage.wal_fpi;
    let mut conflict_xid: TransactionId;

    /* Initialize prstate */
    prune_freeze_setup(params, new_relfrozen_xid, new_relmin_mxid, presult, prstate);

    /*
     * If the VM is set but PD_ALL_VISIBLE is clear, fix that corruption
     * before pruning and freezing so that the page and VM start out in a
     * consistent state.
     */
    if ((*prstate).old_vmbits as c_int & VISIBILITYMAP_VALID_BITS) != 0
        && !PageIsAllVisible((*prstate).page)
    {
        heap_page_fix_vm_corruption(prstate, InvalidOffsetNumber, VM_CORRUPT_MISSING_PAGE_HINT);
    }

    /*
     * If the page is already all-frozen, or already all-visible when freezing
     * is not being attempted, take the fast path, skipping pruning and
     * freezing code entirely. This must be done after fixing any discrepancy
     * between the page-level visibility hint and the VM, since that may have
     * cleared old_vmbits.
     */
    if ((*params).options & HEAP_PAGE_PRUNE_ALLOW_FAST_PATH) != 0
        && (((*prstate).old_vmbits as c_int & VISIBILITYMAP_ALL_FROZEN) != 0
            || (((*prstate).old_vmbits as c_int & VISIBILITYMAP_ALL_VISIBLE) != 0
                && !(*prstate).attempt_freeze))
    {
        prune_freeze_fast_path(prstate, presult);
        return;
    }

    /*
     * Examine all line pointers and tuple visibility information to determine
     * which line pointers should change state and which tuples may be frozen.
     * Prepare queue of state changes to later be executed in a critical
     * section.
     */
    prune_freeze_plan(prstate, off_loc);

    /*
     * After processing all the live tuples on the page, if the newest xmin
     * amongst them may be considered running by any snapshot, the page cannot
     * be all-visible. This should be done before determining whether or not
     * to opportunistically freeze.
     */
    if (*prstate).set_all_visible
        && TransactionIdIsNormal((*prstate).newest_live_xid)
        && GlobalVisTestXidConsideredRunning((*prstate).vistest, (*prstate).newest_live_xid, true)
    {
        /* (*prstate).set_all_visible = (*prstate).set_all_frozen = false; */
        (*prstate).set_all_visible = false;
        (*prstate).set_all_frozen = false;
    }

    /*
     * If checksums are enabled, calling heap_prune_satisfies_vacuum() while
     * checking tuple visibility information in prune_freeze_plan() may have
     * caused an FPI to be emitted.
     */
    did_tuple_hint_fpi = fpi_before != pgWalUsage.wal_fpi;

    do_prune = (*prstate).nredirected > 0 || (*prstate).ndead > 0 || (*prstate).nunused > 0;

    /*
     * Even if we don't prune anything, if we found a new value for the
     * pd_prune_xid field or the page was marked full, we will update the hint
     * bit.
     */
    do_hint_prune =
        PageGetPruneXid((*prstate).page) != (*prstate).new_prune_xid || PageIsFull((*prstate).page);

    /*
     * Decide if we want to go ahead with freezing according to the freeze
     * plans we prepared, or not.
     */
    do_freeze = heap_page_will_freeze(did_tuple_hint_fpi, do_prune, do_hint_prune, prstate);

    /*
     * While scanning the line pointers, we did not clear
     * set_all_visible/set_all_frozen when encountering LP_DEAD items because
     * we wanted the decision whether or not to freeze the page to be
     * unaffected by the short-term presence of LP_DEAD items.  These LP_DEAD
     * items are effectively assumed to be LP_UNUSED items in the making.  It
     * doesn't matter which vacuum heap pass (initial pass or final pass) ends
     * up setting the page all-frozen, as long as the ongoing VACUUM does it.
     *
     * Now that we finished determining whether or not to freeze the page,
     * update set_all_visible and set_all_frozen so that they reflect the true
     * state of the page for setting PD_ALL_VISIBLE and VM bits.
     */
    if (*prstate).lpdead_items > 0 {
        /* (*prstate).set_all_visible = (*prstate).set_all_frozen = false; */
        (*prstate).set_all_visible = false;
        (*prstate).set_all_frozen = false;
    }

    Assert!(!(*prstate).set_all_frozen || (*prstate).set_all_visible);
    Assert!(!(*prstate).set_all_visible || (*prstate).attempt_set_vm);
    Assert!(!(*prstate).set_all_visible || ((*prstate).lpdead_items == 0));

    do_set_vm = heap_page_will_set_vm(prstate, (*params).reason, do_prune, do_freeze);

    /*
     * new_vmbits should be 0 regardless of whether or not the page is
     * all-visible if we do not intend to set the VM.
     */
    Assert!(do_set_vm || (*prstate).new_vmbits == 0);

    /*
     * The snapshot conflict horizon for the whole record is the most
     * conservative (newest) horizon required by any change in the record.
     */
    conflict_xid = InvalidTransactionId;
    if do_set_vm {
        conflict_xid = (*prstate).newest_live_xid;
    }
    if do_freeze && TransactionIdFollows((*prstate).pagefrz.FreezePageConflictXid, conflict_xid) {
        conflict_xid = (*prstate).pagefrz.FreezePageConflictXid;
    }
    if do_prune && TransactionIdFollows((*prstate).latest_xid_removed, conflict_xid) {
        conflict_xid = (*prstate).latest_xid_removed;
    }

    /* Lock vmbuffer before entering a critical section */
    if do_set_vm {
        LockBuffer((*prstate).vmbuffer, BUFFER_LOCK_EXCLUSIVE);
    }

    /* Any error while applying the changes is critical */
    START_CRIT_SECTION();

    if do_hint_prune {
        /*
         * Update the page's pd_prune_xid field to either zero, or the lowest
         * XID of any soon-prunable tuple.
         */
        (*((*prstate).page as PageHeader)).pd_prune_xid = (*prstate).new_prune_xid;

        /*
         * Also clear the "page is full" flag, since there's no point in
         * repeating the prune/defrag process until something else happens to
         * the page.
         */
        PageClearFull((*prstate).page);

        /*
         * If that's all we had to do to the page, this is a non-WAL-logged
         * hint. If we are going to freeze or prune the page or set
         * PD_ALL_VISIBLE, we will mark the buffer dirty below.
         *
         * Setting PD_ALL_VISIBLE is fully WAL-logged because it is forbidden
         * for the VM to be set and PD_ALL_VISIBLE to be clear.
         */
        if !do_freeze && !do_prune && !do_set_vm {
            MarkBufferDirtyHint((*prstate).buffer, true);
        }
    }

    if do_prune || do_freeze || do_set_vm {
        /* Apply the planned item changes and repair page fragmentation. */
        if do_prune {
            heap_page_prune_execute(
                (*prstate).buffer,
                false,
                &raw mut (*prstate).redirected as *mut OffsetNumber,
                (*prstate).nredirected,
                &raw mut (*prstate).nowdead as *mut OffsetNumber,
                (*prstate).ndead,
                &raw mut (*prstate).nowunused as *mut OffsetNumber,
                (*prstate).nunused,
            );
        }

        if do_freeze {
            heap_freeze_prepared_tuples(
                (*prstate).buffer,
                &raw mut (*prstate).frozen as *mut HeapTupleFreeze,
                (*prstate).nfrozen,
            );
        }

        /* Set the visibility map and page visibility hint */
        if do_set_vm {
            /*
             * While it is valid for PD_ALL_VISIBLE to be set when the
             * corresponding VM bit is clear, we strongly prefer to keep them
             * in sync.
             *
             * The heap buffer must be marked dirty before adding it to the
             * WAL chain when setting the VM. We don't worry about
             * unnecessarily dirtying the heap buffer if PD_ALL_VISIBLE is
             * already set, though. It is extremely rare to have a clean heap
             * buffer with PD_ALL_VISIBLE already set and the VM bits clear,
             * so there is no point in optimizing it.
             */
            PageSetAllVisible((*prstate).page);
            PageClearPrunable((*prstate).page);
            let _ = visibilitymap_set(
                (*prstate).block,
                (*prstate).vmbuffer,
                (*prstate).new_vmbits,
                (*(*prstate).relation).rd_locator,
            );
        }

        MarkBufferDirty((*prstate).buffer);

        /*
         * Emit a WAL XLOG_HEAP2_PRUNE* record showing what we did
         */
        if RelationNeedsWAL((*prstate).relation) {
            log_heap_prune_and_freeze(
                (*prstate).relation,
                (*prstate).buffer,
                if do_set_vm {
                    (*prstate).vmbuffer
                } else {
                    InvalidBuffer
                },
                if do_set_vm { (*prstate).new_vmbits } else { 0 },
                conflict_xid,
                do_prune, /* cleanup lock */
                (*params).reason,
                &raw mut (*prstate).frozen as *mut HeapTupleFreeze,
                (*prstate).nfrozen,
                &raw mut (*prstate).redirected as *mut OffsetNumber,
                (*prstate).nredirected,
                &raw mut (*prstate).nowdead as *mut OffsetNumber,
                (*prstate).ndead,
                &raw mut (*prstate).nowunused as *mut OffsetNumber,
                (*prstate).nunused,
            );
        }
    }

    END_CRIT_SECTION();

    if do_set_vm {
        LockBuffer((*prstate).vmbuffer, BUFFER_LOCK_UNLOCK);
    }

    /*
     * During its second pass over the heap, VACUUM calls
     * heap_page_would_be_all_visible() to determine whether a page is
     * all-visible and all-frozen. The logic here is similar. After completing
     * pruning and freezing, use an assertion to verify that our results
     * remain consistent with heap_page_would_be_all_visible(). It's also a
     * valuable cross-check of the page state after pruning and freezing.
     */
    /* heap_page_is_all_visible() is declared only in assert-enabled builds */
    #[cfg(USE_ASSERT_CHECKING)]
    if (*prstate).set_all_visible {
        let mut debug_cutoff: TransactionId = 0;
        let mut debug_all_frozen: bool = false;

        Assert!((*prstate).lpdead_items == 0);

        Assert!(heap_page_is_all_visible(
            (*prstate).relation,
            (*prstate).buffer,
            (*prstate).vistest,
            &raw mut debug_all_frozen,
            &raw mut debug_cutoff,
            off_loc
        ));

        Assert!(!TransactionIdIsValid(debug_cutoff) || debug_cutoff == (*prstate).newest_live_xid);

        /*
         * It's possible the page is composed entirely of frozen tuples but is
         * not set all-frozen in the VM and did not pass
         * HEAP_PAGE_PRUNE_FREEZE. In this case, it's possible
         * heap_page_is_all_visible() finds the page completely frozen, even
         * though (*prstate).set_all_frozen is false.
         */
        Assert!(!(*prstate).set_all_frozen || debug_all_frozen);
    }

    /* Copy information back for caller */
    (*presult).ndeleted = (*prstate).ndeleted;
    (*presult).nnewlpdead = (*prstate).ndead;
    (*presult).nfrozen = (*prstate).nfrozen;
    (*presult).live_tuples = (*prstate).live_tuples;
    (*presult).recently_dead_tuples = (*prstate).recently_dead_tuples;
    (*presult).hastup = (*prstate).hastup;

    (*presult).lpdead_items = (*prstate).lpdead_items;
    /* the presult->deadoffsets array was already filled in */

    (*presult).newly_all_visible = false;
    (*presult).newly_all_frozen = false;
    (*presult).newly_all_visible_frozen = false;
    if do_set_vm {
        if ((*prstate).old_vmbits as c_int & VISIBILITYMAP_ALL_VISIBLE) == 0 {
            (*presult).newly_all_visible = true;
            if (*prstate).set_all_frozen {
                (*presult).newly_all_visible_frozen = true;
            }
        } else if ((*prstate).old_vmbits as c_int & VISIBILITYMAP_ALL_FROZEN) == 0
            && (*prstate).set_all_frozen
        {
            (*presult).newly_all_frozen = true;
        }
    }

    if (*prstate).attempt_freeze {
        if (*presult).nfrozen > 0 {
            *new_relfrozen_xid = (*prstate).pagefrz.FreezePageRelfrozenXid;
            *new_relmin_mxid = (*prstate).pagefrz.FreezePageRelminMxid;
        } else {
            *new_relfrozen_xid = (*prstate).pagefrz.NoFreezePageRelfrozenXid;
            *new_relmin_mxid = (*prstate).pagefrz.NoFreezePageRelminMxid;
        }
    }
}

/*
 * Perform visibility checks for heap pruning.
 */
unsafe fn heap_prune_satisfies_vacuum(prstate: *mut PruneState, tup: HeapTuple) -> HTSV_Result {
    let res: HTSV_Result;
    let mut dead_after: TransactionId = 0;

    res = HeapTupleSatisfiesVacuumHorizon(tup, (*prstate).buffer, &raw mut dead_after);

    if res != HEAPTUPLE_RECENTLY_DEAD {
        return res;
    }

    /*
     * For VACUUM, we must be sure to prune tuples with xmax older than
     * OldestXmin -- a visibility cutoff determined at the beginning of
     * vacuuming the relation. OldestXmin is used for freezing determination
     * and we cannot freeze dead tuples' xmaxes.
     */
    if !(*prstate).cutoffs.is_null()
        && TransactionIdIsValid((*(*prstate).cutoffs).OldestXmin)
        && NormalTransactionIdPrecedes(dead_after, (*(*prstate).cutoffs).OldestXmin)
    {
        return HEAPTUPLE_DEAD;
    }

    /*
     * Determine whether or not the tuple is considered dead when compared
     * with the provided GlobalVisState. On-access pruning does not provide
     * VacuumCutoffs. And for vacuum, even if the tuple's xmax is not older
     * than OldestXmin, GlobalVisTestIsRemovableXid() could find the row dead
     * if the GlobalVisState has been updated since the beginning of vacuuming
     * the relation.
     */
    if GlobalVisTestIsRemovableXid((*prstate).vistest, dead_after, true) {
        return HEAPTUPLE_DEAD;
    }

    res
}

/*
 * Pruning calculates tuple visibility once and saves the results in an array
 * of int8.  See PruneState.htsv for details.  This helper function is meant
 * to guard against examining visibility status array members which have not
 * yet been computed.
 */
#[inline]
unsafe fn htsv_get_valid_status(status: c_int) -> HTSV_Result {
    Assert!(status >= HEAPTUPLE_DEAD as c_int && status <= HEAPTUPLE_DELETE_IN_PROGRESS as c_int);
    status as HTSV_Result
}

/*
 * Prune specified line pointer or a HOT chain originating at line pointer.
 *
 * Tuple visibility information is provided in prstate->htsv.
 *
 * If the item is an index-referenced tuple (i.e. not a heap-only tuple),
 * the HOT chain is pruned by removing all DEAD tuples at the start of the HOT
 * chain.  We also prune any RECENTLY_DEAD tuples preceding a DEAD tuple.
 * This is OK because a RECENTLY_DEAD tuple preceding a DEAD tuple is really
 * DEAD, our visibility test is just too coarse to detect it.
 *
 * Pruning must never leave behind a DEAD tuple that still has tuple storage.
 * VACUUM isn't prepared to deal with that case.
 *
 * The root line pointer is redirected to the tuple immediately after the
 * latest DEAD tuple.  If all tuples in the chain are DEAD, the root line
 * pointer is marked LP_DEAD.  (This includes the case of a DEAD simple
 * tuple, which we treat as a chain of length 1.)
 *
 * We don't actually change the page here. We just add entries to the arrays in
 * prstate showing the changes to be made.  Items to be redirected are added
 * to the redirected[] array (two entries per redirection); items to be set to
 * LP_DEAD state are added to nowdead[]; and items to be set to LP_UNUSED
 * state are added to nowunused[].  We perform bookkeeping of live tuples,
 * visibility etc. based on what the page will look like after the changes
 * applied.  All that bookkeeping is performed in the heap_prune_record_*()
 * subroutines.  The division of labor is that heap_prune_chain() decides the
 * fate of each tuple, ie. whether it's going to be removed, redirected or
 * left unchanged, and the heap_prune_record_*() subroutines update PruneState
 * based on that outcome.
 */
unsafe fn heap_prune_chain(
    maxoff: OffsetNumber,
    rootoffnum: OffsetNumber,
    prstate: *mut PruneState,
) {
    pg_func!(heap_prune_chain);
    let mut priorXmax: TransactionId = InvalidTransactionId;
    let rootlp: ItemId;
    let mut offnum: OffsetNumber;
    let mut chainitems: MaybeUninit<[OffsetNumber; MAX_HEAP_TUPLES]> = MaybeUninit::uninit();
    let chainitems_p: *mut OffsetNumber = chainitems.as_mut_ptr() as *mut OffsetNumber;
    let page: Page = (*prstate).page;

    /*
     * After traversing the HOT chain, ndeadchain is the index in chainitems
     * of the first live successor after the last dead item.
     */
    let mut ndeadchain: c_int = 0;
    let mut nchain: c_int = 0;

    rootlp = PageGetItemId(page, rootoffnum);

    /* Start from the root tuple */
    offnum = rootoffnum;

    /*
     * The block below ends where the C's label process_chain is: each
     * "goto process_chain" is a break out of it.
     */
    'process_chain: {
        /* while not end of the chain */
        loop {
            let htup: HeapTupleHeader;
            let lp: ItemId;

            /* Sanity check (pure paranoia) */
            if offnum < FirstOffsetNumber {
                break;
            }

            /*
             * An offset past the end of page's line pointer array is possible
             * when the array was truncated (original item must have been unused)
             */
            if offnum > maxoff {
                break;
            }

            /* If item is already processed, stop --- it must not be same chain */
            /* offnum is at least FirstOffsetNumber and at most maxoff */
            if *elem(&raw mut (*prstate).processed, offnum as usize) {
                break;
            }

            lp = PageGetItemId(page, offnum);

            /*
             * Unused item obviously isn't part of the chain. Likewise, a dead
             * line pointer can't be part of the chain.  Both of those cases were
             * already marked as processed.
             */
            Assert!(ItemIdIsUsed(lp));
            Assert!(!ItemIdIsDead(lp));

            /*
             * If we are looking at the redirected root line pointer, jump to the
             * first normal tuple in the chain.  If we find a redirect somewhere
             * else, stop --- it must not be same chain.
             */
            if ItemIdIsRedirected(lp) {
                if nchain > 0 {
                    break; /* not at start of chain */
                }
                *chainitems_p.add(nchain as usize) = offnum;
                nchain += 1;
                offnum = ItemIdGetRedirect(rootlp) as OffsetNumber;
                continue;
            }

            Assert!(ItemIdIsNormal(lp));

            htup = PageGetItem(page, lp) as HeapTupleHeader;

            /*
             * Check the tuple XMIN against prior XMAX, if any
             */
            if TransactionIdIsValid(priorXmax)
                && !TransactionIdEquals(HeapTupleHeaderGetXmin(htup), priorXmax)
            {
                break;
            }

            /*
             * OK, this tuple is indeed a member of the chain.
             */
            /* a chain has at most one member per line pointer */
            *chainitems_p.add(nchain as usize) = offnum;
            nchain += 1;

            match htsv_get_valid_status(*elem(&raw mut (*prstate).htsv, offnum as usize) as c_int) {
                HEAPTUPLE_DEAD => {
                    /* Remember the last DEAD tuple seen */
                    ndeadchain = nchain;
                    HeapTupleHeaderAdvanceConflictHorizon(
                        htup,
                        &raw mut (*prstate).latest_xid_removed,
                    );
                    /* Advance to next chain member */
                }

                HEAPTUPLE_RECENTLY_DEAD => {
                    /*
                     * We don't need to advance the conflict horizon for
                     * RECENTLY_DEAD tuples, even if we are removing them.  This
                     * is because we only remove RECENTLY_DEAD tuples if they
                     * precede a DEAD tuple, and the DEAD tuple must have been
                     * inserted by a newer transaction than the RECENTLY_DEAD
                     * tuple by virtue of being later in the chain.  We will have
                     * advanced the conflict horizon for the DEAD tuple.
                     */

                    /*
                     * Advance past RECENTLY_DEAD tuples just in case there's a
                     * DEAD one after them.  We have to make sure that we don't
                     * miss any DEAD tuples, since DEAD tuples that still have
                     * tuple storage after pruning will confuse VACUUM.
                     */
                }

                HEAPTUPLE_DELETE_IN_PROGRESS | HEAPTUPLE_LIVE | HEAPTUPLE_INSERT_IN_PROGRESS => {
                    break 'process_chain;
                }

                _ => {
                    elog!(ERROR, "unexpected HeapTupleSatisfiesVacuum result");
                    /* goto process_chain; (not reached) */
                }
            }

            /*
             * If the tuple is not HOT-updated, then we are at the end of this
             * HOT-update chain.
             */
            if !HeapTupleHeaderIsHotUpdated(htup) {
                break 'process_chain;
            }

            /* HOT implies it can't have moved to different partition */
            Assert!(!HeapTupleHeaderIndicatesMovedPartitions(htup));

            /*
             * Advance to next chain member.
             */
            Assert!(ItemPointerGetBlockNumber(&raw const (*htup).t_ctid) == (*prstate).block);
            offnum = ItemPointerGetOffsetNumber(&raw const (*htup).t_ctid);
            priorXmax = HeapTupleHeaderGetUpdateXid(htup);
        }

        if ItemIdIsRedirected(rootlp) && nchain < 2 {
            /*
             * We found a redirect item that doesn't point to a valid follow-on
             * item.  This can happen if the loop in heap_page_prune_and_freeze()
             * caused us to visit the dead successor of a redirect item before
             * visiting the redirect item.  We can clean up by setting the
             * redirect item to LP_DEAD state or LP_UNUSED if the caller
             * indicated.
             */
            heap_prune_record_dead_or_unused(prstate, rootoffnum, false);
            return;
        }
    }

    /* process_chain: */

    if ndeadchain == 0 {
        /*
         * No DEAD tuple was found, so the chain is entirely composed of
         * normal, unchanged tuples.  Leave it alone.
         */
        let mut i: c_int = 0;

        if ItemIdIsRedirected(rootlp) {
            heap_prune_record_unchanged_lp_redirect(prstate, rootoffnum);
            i += 1;
        }
        while i < nchain {
            heap_prune_record_unchanged_lp_normal(prstate, *chainitems_p.add(i as usize));
            i += 1;
        }
    } else if ndeadchain == nchain {
        /*
         * The entire chain is dead.  Mark the root line pointer LP_DEAD, and
         * fully remove the other tuples in the chain.
         */
        heap_prune_record_dead_or_unused(prstate, rootoffnum, ItemIdIsNormal(rootlp));
        let mut i: c_int = 1;
        while i < nchain {
            heap_prune_record_unused(prstate, *chainitems_p.add(i as usize), true);
            i += 1;
        }
    } else {
        /*
         * We found a DEAD tuple in the chain.  Redirect the root line pointer
         * to the first non-DEAD tuple, and mark as unused each intermediate
         * item that we are able to remove from the chain.
         */
        heap_prune_record_redirect(
            prstate,
            rootoffnum,
            *chainitems_p.add(ndeadchain as usize),
            ItemIdIsNormal(rootlp),
        );
        let mut i: c_int = 1;
        while i < ndeadchain {
            heap_prune_record_unused(prstate, *chainitems_p.add(i as usize), true);
            i += 1;
        }

        /* the rest of tuples in the chain are normal, unchanged tuples */
        let mut i: c_int = ndeadchain;
        while i < nchain {
            heap_prune_record_unchanged_lp_normal(prstate, *chainitems_p.add(i as usize));
            i += 1;
        }
    }
}

/* Record lowest soon-prunable XID */
unsafe fn heap_prune_record_prunable(
    prstate: *mut PruneState,
    xid: TransactionId,
    offnum: OffsetNumber,
) {
    /*
     * This should exactly match the PageSetPrunable macro.  We can't store
     * directly into the page header yet, so we update working state.
     */
    Assert!(TransactionIdIsNormal(xid));
    if !TransactionIdIsValid((*prstate).new_prune_xid)
        || TransactionIdPrecedes(xid, (*prstate).new_prune_xid)
    {
        (*prstate).new_prune_xid = xid;
    }

    /*
     * It's incorrect for a page to be marked all-visible if it contains
     * prunable items.
     */
    if PageIsAllVisible((*prstate).page) {
        heap_page_fix_vm_corruption(prstate, offnum, VM_CORRUPT_TUPLE_VISIBILITY);
    }
}

/* Record line pointer to be redirected */
unsafe fn heap_prune_record_redirect(
    prstate: *mut PruneState,
    offnum: OffsetNumber,
    rdoffnum: OffsetNumber,
    was_normal: bool,
) {
    Assert!(!*elem(&raw mut (*prstate).processed, offnum as usize));
    *elem(&raw mut (*prstate).processed, offnum as usize) = true;

    /*
     * Do not mark the redirect target here.  It needs to be counted
     * separately as an unchanged tuple.
     */

    Assert!((*prstate).nredirected < MaxHeapTuplesPerPage);
    *elem(
        &raw mut (*prstate).redirected,
        ((*prstate).nredirected * 2) as usize,
    ) = offnum;
    *elem(
        &raw mut (*prstate).redirected,
        ((*prstate).nredirected * 2 + 1) as usize,
    ) = rdoffnum;

    (*prstate).nredirected += 1;

    /*
     * If the root entry had been a normal tuple, we are deleting it, so count
     * it in the result.  But changing a redirect (even to DEAD state) doesn't
     * count.
     */
    if was_normal {
        (*prstate).ndeleted += 1;
    }

    (*prstate).hastup = true;
}

/* Record line pointer to be marked dead */
unsafe fn heap_prune_record_dead(prstate: *mut PruneState, offnum: OffsetNumber, was_normal: bool) {
    Assert!(!*elem(&raw mut (*prstate).processed, offnum as usize));
    *elem(&raw mut (*prstate).processed, offnum as usize) = true;

    Assert!((*prstate).ndead < MaxHeapTuplesPerPage);
    *elem(&raw mut (*prstate).nowdead, (*prstate).ndead as usize) = offnum;
    (*prstate).ndead += 1;

    /*
     * Deliberately delay unsetting set_all_visible and set_all_frozen until
     * later during pruning. Removable dead tuples shouldn't preclude freezing
     * the page.
     */

    /* Record the dead offset for vacuum */
    /* at most one entry per line pointer: lpdead_items < MaxHeapTuplesPerPage */
    *(*prstate).deadoffsets.add((*prstate).lpdead_items as usize) = offnum;
    (*prstate).lpdead_items += 1;

    /*
     * If the root entry had been a normal tuple, we are deleting it, so count
     * it in the result.  But changing a redirect (even to DEAD state) doesn't
     * count.
     */
    if was_normal {
        (*prstate).ndeleted += 1;
    }
}

/*
 * Depending on whether or not the caller set mark_unused_now to true, record that a
 * line pointer should be marked LP_DEAD or LP_UNUSED. There are other cases in
 * which we will mark line pointers LP_UNUSED, but we will not mark line
 * pointers LP_DEAD if mark_unused_now is true.
 */
unsafe fn heap_prune_record_dead_or_unused(
    prstate: *mut PruneState,
    offnum: OffsetNumber,
    was_normal: bool,
) {
    /*
     * If the caller set mark_unused_now to true, we can remove dead tuples
     * during pruning instead of marking their line pointers dead. Set this
     * tuple's line pointer LP_UNUSED. We hint that this option is less
     * likely.
     */
    if unlikely((*prstate).mark_unused_now) {
        heap_prune_record_unused(prstate, offnum, was_normal);
    } else {
        heap_prune_record_dead(prstate, offnum, was_normal);
    }

    /*
     * It's incorrect for the page to be set all-visible if it contains dead
     * items. Fix that on the heap page and check the VM for corruption as
     * well. Do that here rather than in heap_prune_record_dead() so we also
     * cover tuples that are directly marked LP_UNUSED via mark_unused_now.
     */
    if PageIsAllVisible((*prstate).page) {
        heap_page_fix_vm_corruption(prstate, offnum, VM_CORRUPT_LPDEAD);
    }
}

/* Record line pointer to be marked unused */
unsafe fn heap_prune_record_unused(
    prstate: *mut PruneState,
    offnum: OffsetNumber,
    was_normal: bool,
) {
    Assert!(!*elem(&raw mut (*prstate).processed, offnum as usize));
    *elem(&raw mut (*prstate).processed, offnum as usize) = true;

    Assert!((*prstate).nunused < MaxHeapTuplesPerPage);
    *elem(&raw mut (*prstate).nowunused, (*prstate).nunused as usize) = offnum;
    (*prstate).nunused += 1;

    /*
     * If the root entry had been a normal tuple, we are deleting it, so count
     * it in the result.  But changing a redirect (even to DEAD state) doesn't
     * count.
     */
    if was_normal {
        (*prstate).ndeleted += 1;
    }
}

/*
 * Record an unused line pointer that is left unchanged.
 */
unsafe fn heap_prune_record_unchanged_lp_unused(prstate: *mut PruneState, offnum: OffsetNumber) {
    Assert!(!*elem(&raw mut (*prstate).processed, offnum as usize));
    *elem(&raw mut (*prstate).processed, offnum as usize) = true;
}

/*
 * Record line pointer that is left unchanged.  We consider freezing it, and
 * update bookkeeping of tuple counts and page visibility.
 */
unsafe fn heap_prune_record_unchanged_lp_normal(prstate: *mut PruneState, offnum: OffsetNumber) {
    pg_func!(heap_prune_record_unchanged_lp_normal);
    let htup: HeapTupleHeader;
    let xmin: TransactionId;
    let page: Page = (*prstate).page;

    Assert!(!*elem(&raw mut (*prstate).processed, offnum as usize));
    *elem(&raw mut (*prstate).processed, offnum as usize) = true;

    (*prstate).hastup = true; /* the page is not empty */

    /*
     * The criteria for counting a tuple as live in this block need to match
     * what analyze.c's acquire_sample_rows() does, otherwise VACUUM and
     * ANALYZE may produce wildly different reltuples values, e.g. when there
     * are many recently-dead tuples.
     *
     * The logic here is a bit simpler than acquire_sample_rows(), as VACUUM
     * can't run inside a transaction block, which makes some cases impossible
     * (e.g. in-progress insert from the same transaction).
     *
     * HEAPTUPLE_DEAD are handled by the other heap_prune_record_*()
     * subroutines.  They don't count dead items like acquire_sample_rows()
     * does, because we assume that all dead items will become LP_UNUSED
     * before VACUUM finishes.  This difference is only superficial.  VACUUM
     * effectively agrees with ANALYZE about DEAD items, in the end.  VACUUM
     * won't remember LP_DEAD items, but only because they're not supposed to
     * be left behind when it is done. (Cases where we bypass index vacuuming
     * will violate this optimistic assumption, but the overall impact of that
     * should be negligible.)
     */
    htup = PageGetItem(page, PageGetItemId(page, offnum)) as HeapTupleHeader;

    /*
     * The C switches on the int8, promoted to int, with the enum's int
     * constants as labels.  Converting it to HTSV_Result (unsigned int) maps
     * each of those values to the same label, and -1 to none of them.
     */
    match *elem(&raw mut (*prstate).htsv, offnum as usize) as HTSV_Result {
        HEAPTUPLE_LIVE => {
            /*
             * Count it as live.  Not only is this natural, but it's also what
             * acquire_sample_rows() does.
             */
            (*prstate).live_tuples += 1;

            /*
             * Is the tuple definitely visible to all transactions?
             *
             * NB: Like with per-tuple hint bits, we can't set the
             * PD_ALL_VISIBLE flag if the inserter committed asynchronously.
             * See SetHintBits for more info.  Check that the tuple is hinted
             * xmin-committed because of that.
             */
            'case: {
                if !HeapTupleHeaderXminCommitted(htup) {
                    (*prstate).set_all_visible = false;
                    (*prstate).set_all_frozen = false;
                    break 'case;
                }

                /*
                 * The inserter definitely committed. But we don't know if it is
                 * old enough that everyone sees it as committed. Later, after
                 * processing all the tuples on the page, we'll check if there is
                 * any snapshot that still considers the newest xid on the page to
                 * be running. If so, we don't consider the page all-visible.
                 */
                xmin = HeapTupleHeaderGetXmin(htup);

                /* Track newest xmin on page. */
                if TransactionIdFollows(xmin, (*prstate).newest_live_xid)
                    && TransactionIdIsNormal(xmin)
                {
                    (*prstate).newest_live_xid = xmin;
                }
            }
        }

        HEAPTUPLE_RECENTLY_DEAD => {
            (*prstate).recently_dead_tuples += 1;
            (*prstate).set_all_visible = false;
            (*prstate).set_all_frozen = false;

            /*
             * This tuple will soon become DEAD.  Update the hint field so
             * that the page is reconsidered for pruning in future.
             */
            heap_prune_record_prunable(prstate, HeapTupleHeaderGetUpdateXid(htup), offnum);
        }

        HEAPTUPLE_INSERT_IN_PROGRESS => {
            /*
             * We do not count these rows as live, because we expect the
             * inserting transaction to update the counters at commit, and we
             * assume that will happen only after we report our results.  This
             * assumption is a bit shaky, but it is what acquire_sample_rows()
             * does, so be consistent.
             */
            (*prstate).set_all_visible = false;
            (*prstate).set_all_frozen = false;

            /*
             * Though there is nothing "prunable" on the page, we maintain
             * pd_prune_xid for inserts so that we have the opportunity to
             * mark them all-visible during the next round of pruning.
             */
            heap_prune_record_prunable(prstate, HeapTupleHeaderGetXmin(htup), offnum);
        }

        HEAPTUPLE_DELETE_IN_PROGRESS => {
            /*
             * This an expected case during concurrent vacuum.  Count such
             * rows as live.  As above, we assume the deleting transaction
             * will commit and update the counters after we report.
             */
            (*prstate).live_tuples += 1;
            (*prstate).set_all_visible = false;
            (*prstate).set_all_frozen = false;

            /*
             * This tuple may soon become DEAD.  Update the hint field so that
             * the page is reconsidered for pruning in future.
             */
            heap_prune_record_prunable(prstate, HeapTupleHeaderGetUpdateXid(htup), offnum);
        }

        _ => {
            /*
             * DEAD tuples should've been passed to heap_prune_record_dead()
             * or heap_prune_record_unused() instead.
             */
            elog!(
                ERROR,
                "unexpected HeapTupleSatisfiesVacuum result %d",
                *elem(&raw mut (*prstate).htsv, offnum as usize) as c_int
            );
        }
    }

    /* Consider freezing any normal tuples which will not be removed */
    if (*prstate).attempt_freeze {
        let mut totally_frozen: bool = false;

        /* nfrozen is at most the number of line pointers */
        if heap_prepare_freeze_tuple(
            htup,
            (*prstate).cutoffs,
            &raw mut (*prstate).pagefrz,
            elem(&raw mut (*prstate).frozen, (*prstate).nfrozen as usize),
            &raw mut totally_frozen,
        ) {
            /* Save prepared freeze plan for later */
            (*elem(&raw mut (*prstate).frozen, (*prstate).nfrozen as usize)).offset = offnum;
            (*prstate).nfrozen += 1;
        }

        /*
         * If any tuple isn't either totally frozen already or eligible to
         * become totally frozen (according to its freeze plan), then the page
         * definitely cannot be set all-frozen in the visibility map later on.
         */
        if !totally_frozen {
            (*prstate).set_all_frozen = false;
        }
    }
}

/*
 * Record line pointer that was already LP_DEAD and is left unchanged.
 */
unsafe fn heap_prune_record_unchanged_lp_dead(prstate: *mut PruneState, offnum: OffsetNumber) {
    Assert!(!*elem(&raw mut (*prstate).processed, offnum as usize));
    *elem(&raw mut (*prstate).processed, offnum as usize) = true;

    /*
     * Deliberately don't set hastup for LP_DEAD items.  We make the soft
     * assumption that any LP_DEAD items encountered here will become
     * LP_UNUSED later on, before count_nondeletable_pages is reached.  If we
     * don't make this assumption then rel truncation will only happen every
     * other VACUUM, at most.  Besides, VACUUM must treat
     * hastup/nonempty_pages as provisional no matter how LP_DEAD items are
     * handled (handled here, or handled later on).
     *
     * Similarly, don't unset set_all_visible and set_all_frozen until later,
     * at the end of heap_page_prune_and_freeze().  This will allow us to
     * attempt to freeze the page after pruning.  As long as we unset it
     * before updating the visibility map, this will be correct.
     */

    /* Record the dead offset for vacuum */
    /* at most one entry per line pointer: lpdead_items < MaxHeapTuplesPerPage */
    *(*prstate).deadoffsets.add((*prstate).lpdead_items as usize) = offnum;
    (*prstate).lpdead_items += 1;

    /*
     * It's incorrect for a page to be marked all-visible if it contains dead
     * items.
     */
    if PageIsAllVisible((*prstate).page) {
        heap_page_fix_vm_corruption(prstate, offnum, VM_CORRUPT_LPDEAD);
    }
}

/*
 * Record LP_REDIRECT that is left unchanged.
 */
unsafe fn heap_prune_record_unchanged_lp_redirect(prstate: *mut PruneState, offnum: OffsetNumber) {
    /*
     * A redirect line pointer doesn't count as a live tuple.
     *
     * If we leave a redirect line pointer in place, there will be another
     * tuple on the page that it points to.  We will do the bookkeeping for
     * that separately.  So we have nothing to do here, except remember that
     * we processed this item.
     */
    Assert!(!*elem(&raw mut (*prstate).processed, offnum as usize));
    *elem(&raw mut (*prstate).processed, offnum as usize) = true;
}

/*
 * Perform the actual page changes needed by heap_page_prune_and_freeze().
 *
 * If 'lp_truncate_only' is set, we are merely marking LP_DEAD line pointers
 * as unused, not redirecting or removing anything else.  The
 * PageRepairFragmentation() call is skipped in that case.
 *
 * If 'lp_truncate_only' is not set, the caller must hold a cleanup lock on
 * the buffer.  If it is set, an ordinary exclusive lock suffices.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_page_prune_execute(
    buffer: Buffer,
    lp_truncate_only: bool,
    redirected: *mut OffsetNumber,
    nredirected: c_int,
    nowdead: *mut OffsetNumber,
    ndead: c_int,
    nowunused: *mut OffsetNumber,
    nunused: c_int,
) {
    let page: Page = BufferGetPage(buffer);
    let mut offnum: *mut OffsetNumber;
    let mut htup: HeapTupleHeader; /* PG_USED_FOR_ASSERTS_ONLY */

    /* Shouldn't be called unless there's something to do */
    Assert!(nredirected > 0 || ndead > 0 || nunused > 0);

    /* If 'lp_truncate_only', we can only remove already-dead line pointers */
    Assert!(!lp_truncate_only || (nredirected == 0 && ndead == 0));

    /* Update all redirected line pointers */
    offnum = redirected;
    let mut i: c_int = 0;
    while i < nredirected {
        let fromoff: OffsetNumber = *offnum;
        offnum = offnum.add(1);
        let tooff: OffsetNumber = *offnum;
        offnum = offnum.add(1);
        let fromlp: ItemId = PageGetItemId(page, fromoff);
        let tolp: ItemId; /* PG_USED_FOR_ASSERTS_ONLY */

        if ASSERT_CHECKING {
            /*
             * Any existing item that we set as an LP_REDIRECT (any 'from' item)
             * must be the first item from a HOT chain.  If the item has tuple
             * storage then it can't be a heap-only tuple.  Otherwise we are just
             * maintaining an existing LP_REDIRECT from an existing HOT chain that
             * has been pruned at least once before now.
             */
            if !ItemIdIsRedirected(fromlp) {
                Assert!(ItemIdHasStorage(fromlp) && ItemIdIsNormal(fromlp));

                htup = PageGetItem(page, fromlp) as HeapTupleHeader;
                Assert!(!HeapTupleHeaderIsHeapOnly(htup));
            } else {
                /* We shouldn't need to redundantly set the redirect */
                Assert!(ItemIdGetRedirect(fromlp) != tooff as c_int);
            }

            /*
             * The item that we're about to set as an LP_REDIRECT (the 'from'
             * item) will point to an existing item (the 'to' item) that is
             * already a heap-only tuple.  There can be at most one LP_REDIRECT
             * item per HOT chain.
             *
             * We need to keep around an LP_REDIRECT item (after original
             * non-heap-only root tuple gets pruned away) so that it's always
             * possible for VACUUM to easily figure out what TID to delete from
             * indexes when an entire HOT chain becomes dead.  A heap-only tuple
             * can never become LP_DEAD; an LP_REDIRECT item or a regular heap
             * tuple can.
             *
             * This check may miss problems, e.g. the target of a redirect could
             * be marked as unused subsequently. The page_verify_redirects() check
             * below will catch such problems.
             */
            tolp = PageGetItemId(page, tooff);
            Assert!(ItemIdHasStorage(tolp) && ItemIdIsNormal(tolp));
            htup = PageGetItem(page, tolp) as HeapTupleHeader;
            Assert!(HeapTupleHeaderIsHeapOnly(htup));
        }

        ItemIdSetRedirect(fromlp, tooff as c_uint);
        i += 1;
    }

    /* Update all now-dead line pointers */
    offnum = nowdead;
    let mut i: c_int = 0;
    while i < ndead {
        let off: OffsetNumber = *offnum;
        offnum = offnum.add(1);
        let lp: ItemId = PageGetItemId(page, off);

        if ASSERT_CHECKING {
            /*
             * An LP_DEAD line pointer must be left behind when the original item
             * (which is dead to everybody) could still be referenced by a TID in
             * an index.  This should never be necessary with any individual
             * heap-only tuple item, though. (It's not clear how much of a problem
             * that would be, but there is no reason to allow it.)
             */
            if ItemIdHasStorage(lp) {
                Assert!(ItemIdIsNormal(lp));
                htup = PageGetItem(page, lp) as HeapTupleHeader;
                Assert!(!HeapTupleHeaderIsHeapOnly(htup));
            } else {
                /* Whole HOT chain becomes dead */
                Assert!(ItemIdIsRedirected(lp));
            }
        }

        ItemIdSetDead(lp);
        i += 1;
    }

    /* Update all now-unused line pointers */
    offnum = nowunused;
    let mut i: c_int = 0;
    while i < nunused {
        let off: OffsetNumber = *offnum;
        offnum = offnum.add(1);
        let lp: ItemId = PageGetItemId(page, off);

        if ASSERT_CHECKING {
            if lp_truncate_only {
                /* Setting LP_DEAD to LP_UNUSED in vacuum's second pass */
                Assert!(ItemIdIsDead(lp) && !ItemIdHasStorage(lp));
            } else {
                /*
                 * When heap_page_prune_and_freeze() was called, mark_unused_now
                 * may have been passed as true, which allows would-be LP_DEAD
                 * items to be made LP_UNUSED instead.  This is only possible if
                 * the relation has no indexes.  If there are any dead items, then
                 * mark_unused_now was not true and every item being marked
                 * LP_UNUSED must refer to a heap-only tuple.
                 */
                if ndead > 0 {
                    Assert!(ItemIdHasStorage(lp) && ItemIdIsNormal(lp));
                    htup = PageGetItem(page, lp) as HeapTupleHeader;
                    Assert!(HeapTupleHeaderIsHeapOnly(htup));
                } else {
                    Assert!(ItemIdIsUsed(lp));
                }
            }
        }

        ItemIdSetUnused(lp);
        i += 1;
    }

    if lp_truncate_only {
        PageTruncateLinePointerArray(page);
    } else {
        /*
         * Finally, repair any fragmentation, and update the page's hint bit
         * about whether it has free pointers.
         */
        PageRepairFragmentation(page);

        /*
         * Now that the page has been modified, assert that redirect items
         * still point to valid targets.
         */
        page_verify_redirects(page);
    }
}

/*
 * If built with assertions, verify that all LP_REDIRECT items point to a
 * valid item.
 *
 * One way that bugs related to HOT pruning show is redirect items pointing to
 * removed tuples. It's not trivial to reliably check that marking an item
 * unused will not orphan a redirect item during heap_prune_chain() /
 * heap_page_prune_execute(), so we additionally check the whole page after
 * pruning. Without this check such bugs would typically only cause asserts
 * later, potentially well after the corruption has been introduced.
 *
 * Also check comments in heap_page_prune_execute()'s redirection loop.
 */
unsafe fn page_verify_redirects(page: Page) {
    if ASSERT_CHECKING {
        let mut offnum: OffsetNumber;
        let maxoff: OffsetNumber;

        maxoff = PageGetMaxOffsetNumber(page);
        offnum = FirstOffsetNumber;
        while offnum <= maxoff {
            let itemid: ItemId = PageGetItemId(page, offnum);
            let targoff: OffsetNumber;
            let targitem: ItemId;
            let htup: HeapTupleHeader;

            if !ItemIdIsRedirected(itemid) {
                offnum = OffsetNumberNext(offnum);
                continue;
            }

            targoff = ItemIdGetRedirect(itemid) as OffsetNumber;
            targitem = PageGetItemId(page, targoff);

            Assert!(ItemIdIsUsed(targitem));
            Assert!(ItemIdIsNormal(targitem));
            Assert!(ItemIdHasStorage(targitem));
            htup = PageGetItem(page, targitem) as HeapTupleHeader;
            Assert!(HeapTupleHeaderIsHeapOnly(htup));
            offnum = OffsetNumberNext(offnum);
        }
    }
}

/*
 * For all items in this page, find their respective root line pointers.
 * If item k is part of a HOT-chain with root at item j, then we set
 * root_offsets[k - 1] = j.
 *
 * The passed-in root_offsets array must have MaxHeapTuplesPerPage entries.
 * Unused entries are filled with InvalidOffsetNumber (zero).
 *
 * The function must be called with at least share lock on the buffer, to
 * prevent concurrent prune operations.
 *
 * Note: The information collected here is valid only as long as the caller
 * holds a pin on the buffer. Once pin is released, a tuple might be pruned
 * and reused by a completely unrelated tuple.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_get_root_tuples(page: Page, root_offsets: *mut OffsetNumber) {
    let mut offnum: OffsetNumber;
    let maxoff: OffsetNumber;

    /* MaxHeapTuplesPerPage * sizeof(OffsetNumber): int * size_t, a constant */
    MemSet(
        root_offsets,
        InvalidOffsetNumber as c_int,
        MAX_HEAP_TUPLES * size_of::<OffsetNumber>(),
    );

    maxoff = PageGetMaxOffsetNumber(page);
    offnum = FirstOffsetNumber;
    while offnum <= maxoff {
        let mut lp: ItemId = PageGetItemId(page, offnum);
        let mut htup: HeapTupleHeader;
        let mut nextoffnum: OffsetNumber;
        let mut priorXmax: TransactionId;

        /* skip unused and dead items */
        if !ItemIdIsUsed(lp) || ItemIdIsDead(lp) {
            offnum = OffsetNumberNext(offnum);
            continue;
        }

        if ItemIdIsNormal(lp) {
            htup = PageGetItem(page, lp) as HeapTupleHeader;

            /*
             * Check if this tuple is part of a HOT-chain rooted at some other
             * tuple. If so, skip it for now; we'll process it when we find
             * its root.
             */
            if HeapTupleHeaderIsHeapOnly(htup) {
                offnum = OffsetNumberNext(offnum);
                continue;
            }

            /*
             * This is either a plain tuple or the root of a HOT-chain.
             * Remember it in the mapping.
             */
            /* offnum - 1 is computed in int; offnum is at least 1 */
            *root_offsets.add((offnum as c_int - 1) as usize) = offnum;

            /* If it's not the start of a HOT-chain, we're done with it */
            if !HeapTupleHeaderIsHotUpdated(htup) {
                offnum = OffsetNumberNext(offnum);
                continue;
            }

            /* Set up to scan the HOT-chain */
            nextoffnum = ItemPointerGetOffsetNumber(&raw const (*htup).t_ctid);
            priorXmax = HeapTupleHeaderGetUpdateXid(htup);
        } else {
            /* Must be a redirect item. We do not set its root_offsets entry */
            Assert!(ItemIdIsRedirected(lp));
            /* Set up to scan the HOT-chain */
            nextoffnum = ItemIdGetRedirect(lp) as OffsetNumber;
            priorXmax = InvalidTransactionId;
        }

        /*
         * Now follow the HOT-chain and collect other tuples in the chain.
         *
         * Note: Even though this is a nested loop, the complexity of the
         * function is O(N) because a tuple in the page should be visited not
         * more than twice, once in the outer loop and once in HOT-chain
         * chases.
         */
        loop {
            /* Sanity check (pure paranoia) */
            if nextoffnum < FirstOffsetNumber {
                break;
            }

            /*
             * An offset past the end of page's line pointer array is possible
             * when the array was truncated
             */
            if nextoffnum > maxoff {
                break;
            }

            lp = PageGetItemId(page, nextoffnum);

            /* Check for broken chains */
            if !ItemIdIsNormal(lp) {
                break;
            }

            htup = PageGetItem(page, lp) as HeapTupleHeader;

            if TransactionIdIsValid(priorXmax)
                && !TransactionIdEquals(priorXmax, HeapTupleHeaderGetXmin(htup))
            {
                break;
            }

            /* Remember the root line pointer for this item */
            /* nextoffnum - 1 is computed in int; nextoffnum is at least 1 */
            *root_offsets.add((nextoffnum as c_int - 1) as usize) = offnum;

            /* Advance to next chain member, if any */
            if !HeapTupleHeaderIsHotUpdated(htup) {
                break;
            }

            /* HOT implies it can't have moved to different partition */
            Assert!(!HeapTupleHeaderIndicatesMovedPartitions(htup));

            nextoffnum = ItemPointerGetOffsetNumber(&raw const (*htup).t_ctid);
            priorXmax = HeapTupleHeaderGetUpdateXid(htup);
        }
        offnum = OffsetNumberNext(offnum);
    }
}

/*
 * Compare fields that describe actions required to freeze tuple with caller's
 * open plan.  If everything matches then the frz tuple plan is equivalent to
 * caller's plan.
 */
#[inline]
unsafe fn heap_log_freeze_eq(plan: *mut xlhp_freeze_plan, frz: *mut HeapTupleFreeze) -> bool {
    if (*plan).xmax == (*frz).xmax
        && (*plan).t_infomask2 == (*frz).t_infomask2
        && (*plan).t_infomask == (*frz).t_infomask
        && (*plan).frzflags == (*frz).frzflags
    {
        return true;
    }

    /* Caller must call heap_log_freeze_new_plan again for frz */
    false
}

/*
 * Comparator used to deduplicate the freeze plans used in WAL records.
 */
unsafe extern "C" fn heap_log_freeze_cmp(arg1: *const c_void, arg2: *const c_void) -> c_int {
    let frz1: *const HeapTupleFreeze = arg1 as *const HeapTupleFreeze;
    let frz2: *const HeapTupleFreeze = arg2 as *const HeapTupleFreeze;

    if (*frz1).xmax < (*frz2).xmax {
        return -1;
    } else if (*frz1).xmax > (*frz2).xmax {
        return 1;
    }

    if (*frz1).t_infomask2 < (*frz2).t_infomask2 {
        return -1;
    } else if (*frz1).t_infomask2 > (*frz2).t_infomask2 {
        return 1;
    }

    if (*frz1).t_infomask < (*frz2).t_infomask {
        return -1;
    } else if (*frz1).t_infomask > (*frz2).t_infomask {
        return 1;
    }

    if (*frz1).frzflags < (*frz2).frzflags {
        return -1;
    } else if (*frz1).frzflags > (*frz2).frzflags {
        return 1;
    }

    /*
     * heap_log_freeze_eq would consider these tuple-wise plans to be equal.
     * (So the tuples will share a single canonical freeze plan.)
     *
     * We tiebreak on page offset number to keep each freeze plan's page
     * offset number array individually sorted. (Unnecessary, but be tidy.)
     */
    if (*frz1).offset < (*frz2).offset {
        return -1;
    } else if (*frz1).offset > (*frz2).offset {
        return 1;
    }

    Assert!(false);
    0
}

/*
 * Start new plan initialized using tuple-level actions.  At least one tuple
 * will have steps required to freeze described by caller's plan during REDO.
 */
#[inline]
unsafe fn heap_log_freeze_new_plan(plan: *mut xlhp_freeze_plan, frz: *mut HeapTupleFreeze) {
    (*plan).xmax = (*frz).xmax;
    (*plan).t_infomask2 = (*frz).t_infomask2;
    (*plan).t_infomask = (*frz).t_infomask;
    (*plan).frzflags = (*frz).frzflags;
    (*plan).ntuples = 1; /* for now */
}

/*
 * Deduplicate tuple-based freeze plans so that each distinct set of
 * processing steps is only stored once in the WAL record.
 * Called during original execution of freezing (for logged relations).
 *
 * Return value is number of plans set in *plans_out for caller.  Also writes
 * an array of offset numbers into *offsets_out output argument for caller
 * (actually there is one array per freeze plan, but that's not of immediate
 * concern to our caller).
 */
unsafe fn heap_log_freeze_plan(
    tuples: *mut HeapTupleFreeze,
    ntuples: c_int,
    mut plans_out: *mut xlhp_freeze_plan,
    offsets_out: *mut OffsetNumber,
) -> c_int {
    let mut nplans: c_int = 0;

    /* Sort tuple-based freeze plans in the order required to deduplicate */
    qsort(
        tuples,
        ntuples as usize,
        size_of::<HeapTupleFreeze>(),
        heap_log_freeze_cmp,
    );

    let mut i: c_int = 0;
    while i < ntuples {
        let frz: *mut HeapTupleFreeze = tuples.add(i as usize);

        if i == 0 {
            /* New canonical freeze plan starting with first tup */
            heap_log_freeze_new_plan(plans_out, frz);
            nplans += 1;
        } else if heap_log_freeze_eq(plans_out, frz) {
            /* tup matches open canonical plan -- include tup in it */
            Assert!(*offsets_out.add((i - 1) as usize) < (*frz).offset);
            /* at most ntuples, at most MaxHeapTuplesPerPage */
            (*plans_out).ntuples += 1;
        } else {
            /* Tup doesn't match current plan -- done with it now */
            plans_out = plans_out.add(1);

            /* New canonical freeze plan starting with this tup */
            heap_log_freeze_new_plan(plans_out, frz);
            nplans += 1;
        }

        /*
         * Save page offset number in dedicated buffer in passing.
         *
         * REDO routine relies on the record's offset numbers array grouping
         * offset numbers by freeze plan.  The sort order within each grouping
         * is ascending offset number order, just to keep things tidy.
         */
        *offsets_out.add(i as usize) = (*frz).offset;
        i += 1;
    }

    Assert!(nplans > 0 && nplans <= ntuples);

    nplans
}

/*
 * Write an XLOG_HEAP2_PRUNE* WAL record
 *
 * This is used for several different page maintenance operations:
 *
 * - Page pruning, in VACUUM's 1st pass or on access: Some items are
 *   redirected, some marked dead, and some removed altogether.
 *
 * - Freezing: Items are marked as 'frozen'.
 *
 * - Vacuum, 2nd pass: Items that are already LP_DEAD are marked as unused.
 *
 * They have enough commonalities that we use a single WAL record for them
 * all.
 *
 * If replaying the record requires a cleanup lock, pass cleanup_lock = true.
 * Replaying 'redirected' or 'dead' items always requires a cleanup lock, but
 * replaying 'unused' items depends on whether they were all previously marked
 * as dead.
 *
 * If the VM is being updated, vmflags will contain the bits to set. In this
 * case, vmbuffer should already have been updated and marked dirty and should
 * still be pinned and locked.
 *
 * Note: This function scribbles on the 'frozen' array.
 *
 * Note: This is called in a critical section, so careful what you do here.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn log_heap_prune_and_freeze(
    relation: Relation,
    buffer: Buffer,
    vmbuffer: Buffer,
    vmflags: uint8,
    conflict_xid: TransactionId,
    cleanup_lock: bool,
    reason: PruneReason,
    frozen: *mut HeapTupleFreeze,
    nfrozen: c_int,
    redirected: *mut OffsetNumber,
    nredirected: c_int,
    dead: *mut OffsetNumber,
    ndead: c_int,
    unused: *mut OffsetNumber,
    nunused: c_int,
) {
    pg_func!(log_heap_prune_and_freeze);
    let mut xlrec: xl_heap_prune = core::mem::zeroed(); /* uninitialized in the C */
    let recptr: XLogRecPtr;
    let info: uint8;
    let mut regbuf_flags_heap: uint8;

    let heap_page: Page = BufferGetPage(buffer);

    /* The following local variables hold data registered in the WAL record: */
    /* uninitialized in the C; zeroed so its padding is deterministic */
    let mut plans: [xlhp_freeze_plan; MAX_HEAP_TUPLES] = core::mem::zeroed();
    /* uninitialized in the C; zeroed so its padding is deterministic */
    let mut freeze_plans: xlhp_freeze_plans = core::mem::zeroed();
    let mut redirect_items: xlhp_prune_items = core::mem::zeroed(); /* uninitialized in the C */
    let mut dead_items: xlhp_prune_items = core::mem::zeroed(); /* uninitialized in the C */
    let mut unused_items: xlhp_prune_items = core::mem::zeroed(); /* uninitialized in the C */
    let mut frz_offsets: MaybeUninit<[OffsetNumber; MAX_HEAP_TUPLES]> = MaybeUninit::uninit();
    let do_prune: bool = nredirected > 0 || ndead > 0 || nunused > 0;
    let do_set_vm: bool = (vmflags as c_int & VISIBILITYMAP_VALID_BITS) != 0;
    let mut heap_fpi_allowed: bool = true;

    Assert!((vmflags as c_int & VISIBILITYMAP_VALID_BITS) == vmflags as c_int);

    xlrec.flags = 0;
    regbuf_flags_heap = REGBUF_STANDARD as uint8;

    /*
     * We can avoid an FPI of the heap page if the only modification we are
     * making to it is to set PD_ALL_VISIBLE and checksums/wal_log_hints are
     * disabled.
     *
     * However, if the page has never been WAL-logged (LSN is invalid), we
     * must force an FPI regardless.  This can happen when another backend
     * extends the heap, initializes the page, and then fails before WAL-
     * logging it.  Since heap extension is not WAL-logged, recovery might try
     * to replay our record and find that the page isn't initialized, which
     * would cause a PANIC.
     */
    if !XLogRecPtrIsValid(PageGetLSN(heap_page)) {
        regbuf_flags_heap = (regbuf_flags_heap as c_int | REGBUF_FORCE_IMAGE) as uint8;
    } else if !do_prune && nfrozen == 0 && (!do_set_vm || !XLogHintBitIsNeeded()) {
        regbuf_flags_heap = (regbuf_flags_heap as c_int | REGBUF_NO_IMAGE) as uint8;
        heap_fpi_allowed = false;
    }

    /*
     * Prepare data for the buffer.  The arrays are not actually in the
     * buffer, but we pretend that they are.  When XLogInsert stores a full
     * page image, the arrays can be omitted.
     */
    XLogBeginInsert();
    XLogRegisterBuffer(0, buffer, regbuf_flags_heap);

    if do_set_vm {
        XLogRegisterBuffer(1, vmbuffer, 0);
    }

    if nfrozen > 0 {
        let nplans: c_int;

        xlrec.flags = (xlrec.flags as c_int | XLHP_HAS_FREEZE_PLANS) as uint16;

        /*
         * Prepare deduplicated representation for use in the WAL record. This
         * destructively sorts frozen tuples array in-place.
         */
        nplans = heap_log_freeze_plan(
            frozen,
            nfrozen,
            &raw mut plans as *mut xlhp_freeze_plan,
            frz_offsets.as_mut_ptr() as *mut OffsetNumber,
        );

        freeze_plans.nplans = nplans as uint16;
        XLogRegisterBufData(
            0,
            &raw const freeze_plans as *const c_void,
            offset_of!(xlhp_freeze_plans, plans) as uint32,
        );
        XLogRegisterBufData(
            0,
            &raw const plans as *const c_void,
            size_of::<xlhp_freeze_plan>().wrapping_mul(nplans as Size) as uint32,
        );
    }
    if nredirected > 0 {
        xlrec.flags = (xlrec.flags as c_int | XLHP_HAS_REDIRECTIONS) as uint16;

        redirect_items.ntargets = nredirected as uint16;
        XLogRegisterBufData(
            0,
            &raw const redirect_items as *const c_void,
            offset_of!(xlhp_prune_items, data) as uint32,
        );
        XLogRegisterBufData(
            0,
            redirected as *const c_void,
            size_of::<[OffsetNumber; 2]>().wrapping_mul(nredirected as Size) as uint32,
        );
    }
    if ndead > 0 {
        xlrec.flags = (xlrec.flags as c_int | XLHP_HAS_DEAD_ITEMS) as uint16;

        dead_items.ntargets = ndead as uint16;
        XLogRegisterBufData(
            0,
            &raw const dead_items as *const c_void,
            offset_of!(xlhp_prune_items, data) as uint32,
        );
        XLogRegisterBufData(
            0,
            dead as *const c_void,
            size_of::<OffsetNumber>().wrapping_mul(ndead as Size) as uint32,
        );
    }
    if nunused > 0 {
        xlrec.flags = (xlrec.flags as c_int | XLHP_HAS_NOW_UNUSED_ITEMS) as uint16;

        unused_items.ntargets = nunused as uint16;
        XLogRegisterBufData(
            0,
            &raw const unused_items as *const c_void,
            offset_of!(xlhp_prune_items, data) as uint32,
        );
        XLogRegisterBufData(
            0,
            unused as *const c_void,
            size_of::<OffsetNumber>().wrapping_mul(nunused as Size) as uint32,
        );
    }
    if nfrozen > 0 {
        XLogRegisterBufData(
            0,
            frz_offsets.as_ptr() as *const c_void,
            size_of::<OffsetNumber>().wrapping_mul(nfrozen as Size) as uint32,
        );
    }

    /*
     * Prepare the main xl_heap_prune record.  We already set the XLHP_HAS_*
     * flag above.
     */
    if (vmflags as c_int & VISIBILITYMAP_ALL_VISIBLE) != 0 {
        xlrec.flags = (xlrec.flags as c_int | XLHP_VM_ALL_VISIBLE) as uint16;
        if (vmflags as c_int & VISIBILITYMAP_ALL_FROZEN) != 0 {
            xlrec.flags = (xlrec.flags as c_int | XLHP_VM_ALL_FROZEN) as uint16;
        }
    }
    if RelationIsAccessibleInLogicalDecoding(relation) {
        xlrec.flags = (xlrec.flags as c_int | XLHP_IS_CATALOG_REL) as uint16;
    }
    if TransactionIdIsValid(conflict_xid) {
        xlrec.flags = (xlrec.flags as c_int | XLHP_HAS_CONFLICT_HORIZON) as uint16;
    }
    if cleanup_lock {
        xlrec.flags = (xlrec.flags as c_int | XLHP_CLEANUP_LOCK) as uint16;
    } else {
        Assert!(nredirected == 0 && ndead == 0);
        /* also, any items in 'unused' must've been LP_DEAD previously */
    }
    XLogRegisterData(&raw const xlrec as *const c_void, SizeOfHeapPrune as uint32);
    if TransactionIdIsValid(conflict_xid) {
        XLogRegisterData(
            &raw const conflict_xid as *const c_void,
            size_of::<TransactionId>() as uint32,
        );
    }

    match reason {
        PRUNE_ON_ACCESS => {
            info = XLOG_HEAP2_PRUNE_ON_ACCESS as uint8;
        }
        PRUNE_VACUUM_SCAN => {
            info = XLOG_HEAP2_PRUNE_VACUUM_SCAN as uint8;
        }
        PRUNE_VACUUM_CLEANUP => {
            info = XLOG_HEAP2_PRUNE_VACUUM_CLEANUP as uint8;
        }
        _ => {
            elog!(ERROR, "unrecognized prune reason: %d", reason as c_int);
        }
    }
    recptr = XLogInsert(RM_HEAP2_ID as RmgrId, info);

    if do_set_vm {
        Assert!(BufferIsDirty(vmbuffer));
        PageSetLSN(BufferGetPage(vmbuffer), recptr);
    }

    /*
     * If we explicitly skip an FPI, we must not stamp the heap page with this
     * record's LSN. Recovery skips records <= the stamped LSN, so this could
     * lead to skipping an earlier FPI needed to repair a torn page.
     */
    if heap_fpi_allowed {
        Assert!(BufferIsDirty(buffer));
        PageSetLSN(heap_page, recptr);
    }
}
