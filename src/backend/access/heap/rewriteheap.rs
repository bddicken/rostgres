/*-------------------------------------------------------------------------
 *
 * rewriteheap.rs
 *	  Support functions to rewrite tables.
 *
 * These functions provide a facility to completely rewrite a heap, while
 * preserving visibility information and update chains.
 *
 * INTERFACE
 *
 * The caller is responsible for creating the new heap, all catalog
 * changes, supplying the tuples to be written to the new heap, and
 * rebuilding indexes.  The caller must hold AccessExclusiveLock on the
 * target table, because we assume no one else is writing into it.
 *
 * To use the facility:
 *
 * begin_heap_rewrite
 * while (fetch next tuple)
 * {
 *	   if (tuple is dead)
 *		   rewrite_heap_dead_tuple
 *	   else
 *	   {
 *		   // do any transformations here if required
 *		   rewrite_heap_tuple
 *	   }
 * }
 * end_heap_rewrite
 *
 * The contents of the new relation shouldn't be relied on until after
 * end_heap_rewrite is called.
 *
 *
 * IMPLEMENTATION
 *
 * This would be a fairly trivial affair, except that we need to maintain
 * the ctid chains that link versions of an updated tuple together.
 * Since the newly stored tuples will have tids different from the original
 * ones, if we just copied t_ctid fields to the new table the links would
 * be wrong.  When we are required to copy a (presumably recently-dead or
 * delete-in-progress) tuple whose ctid doesn't point to itself, we have
 * to substitute the correct ctid instead.
 *
 * For each ctid reference from A -> B, we might encounter either A first
 * or B first.  (Note that a tuple in the middle of a chain is both A and B
 * of different pairs.)
 *
 * If we encounter A first, we'll store the tuple in the unresolved_tups
 * hash table. When we later encounter B, we remove A from the hash table,
 * fix the ctid to point to the new location of B, and insert both A and B
 * to the new heap.
 *
 * If we encounter B first, we can insert B to the new heap right away.
 * We then add an entry to the old_new_tid_map hash table showing B's
 * original tid (in the old heap) and new tid (in the new heap).
 * When we later encounter A, we get the new location of B from the table,
 * and can write A immediately with the correct ctid.
 *
 * Entries in the hash tables can be removed as soon as the later tuple
 * is encountered.  That helps to keep the memory usage down.  At the end,
 * both tables are usually empty; we should have encountered both A and B
 * of each pair.  However, it's possible for A to be RECENTLY_DEAD and B
 * entirely DEAD according to HeapTupleSatisfiesVacuum, because the test
 * for deadness using OldestXmin is not exact.  In such a case we might
 * encounter B first, and skip it, and find A later.  Then A would be added
 * to unresolved_tups, and stay there until end of the rewrite.  Since
 * this case is very unusual, we don't worry about the memory usage.
 *
 * Using in-memory hash tables means that we use some memory for each live
 * update chain in the table, from the time we find one end of the
 * reference until we find the other end.  That shouldn't be a problem in
 * practice, but if you do something like an UPDATE without a where-clause
 * on a large table, and then run CLUSTER in the same transaction, you
 * could run out of memory.  It doesn't seem worthwhile to add support for
 * spill-to-disk, as there shouldn't be that many RECENTLY_DEAD tuples in a
 * table under normal circumstances.  Furthermore, in the typical scenario
 * of CLUSTERing on an unchanging key column, we'll see all the versions
 * of a given tuple together anyway, and so the peak memory usage is only
 * proportional to the number of RECENTLY_DEAD versions of a single row, not
 * in the whole table.  Note that if we do fail halfway through a CLUSTER,
 * the old table is still valid, so failure is not catastrophic.
 *
 * We can't use the normal heap_insert function to insert into the new
 * heap, because heap_insert overwrites the visibility information.
 * We use a special-purpose raw_heap_insert function instead, which
 * is optimized for bulk inserting a lot of tuples, knowing that we have
 * exclusive access to the heap.  raw_heap_insert builds new pages in
 * local storage.  When a page is full, or at the end of the process,
 * we insert it to WAL as a single record and then write it to disk with
 * the bulk smgr writer.  Note, however, that any data sent to the new
 * heap's TOAST table will go through the normal bufmgr.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994-5, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/access/heap/rewriteheap.rs
 *
 * Ported from rewriteheap.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, size_of_val};
use core::ptr::null_mut;

use pg_sys::libc::{ENOSPC, errno, memcpy, memset, sscanf, strcmp, strncmp};
use pg_sys::*;

pg_check_decl!(begin_heap_rewrite(_, _, _, _, _));
pg_check_decl!(end_heap_rewrite(_));
pg_check_decl!(rewrite_heap_tuple(_, _, _));
pg_check_decl!(rewrite_heap_dead_tuple(_, _));
pg_check_decl!(heap_xlog_logical_rewrite(_));
pg_check_decl!(CheckPointLogicalRewriteHeap());

/*
 * The C pastes PG_LOGICAL_MAPPINGS_DIR's "%s/" in front of
 * LOGICAL_REWRITE_FORMAT for the two snprintf() calls below; the format is
 * written out in full and checked against the constant here.
 * LSN_FORMAT_ARGS(lsn) is written out as its two arguments,
 * `(uint32) (lsn >> 32)` and `(uint32) lsn`.
 */
const _: () = assert!(matches!(
    LOGICAL_REWRITE_FORMAT.to_bytes(),
    b"map-%x-%x-%X_%X-%x-%x"
));

/*
 * State associated with a rewrite operation. This is opaque to the user
 * of the rewrite facility.
 */
#[repr(C)]
struct RewriteStateData {
    rs_old_rel: Relation,              /* source heap */
    rs_new_rel: Relation,              /* destination heap */
    rs_bulkstate: *mut BulkWriteState, /* writer for the destination */
    rs_buffer: BulkWriteBuffer,        /* page currently being built */
    rs_blockno: BlockNumber,           /* block where page will go */
    rs_logical_rewrite: bool,          /* do we need to do logical rewriting */
    rs_oldest_xmin: TransactionId,     /* oldest xmin used by caller to determine
                                        * tuple visibility */
    rs_freeze_xid: TransactionId, /* Xid that will be used as freeze cutoff
                                   * point */
    rs_logical_xmin: TransactionId, /* Xid that will be used as cutoff point
                                     * for logical rewrites */
    rs_cutoff_multi: MultiXactId, /* MultiXactId that will be used as cutoff
                                   * point for multixacts */
    rs_cxt: MemoryContext,          /* for hash tables and entries and tuples in
                                     * them */
    rs_begin_lsn: XLogRecPtr, /* XLogInsertLsn when starting the rewrite */
    rs_unresolved_tups: *mut HTAB, /* unmatched A tuples */
    rs_old_new_tid_map: *mut HTAB, /* unmatched B tuples */
    rs_logical_mappings: *mut HTAB, /* logical remapping files */
    rs_num_rewrite_mappings: uint32, /* # in memory mappings */
}

/* the C's RewriteState is a pointer to this struct */
type RewriteState = *mut RewriteStateData;

/*
 * The lookup keys for the hash tables are tuple TID and xmin (we must check
 * both to avoid false matches from dead tuples).  Beware that there is
 * probably some padding space in this struct; it must be zeroed out for
 * correct hashtable operation.
 */
#[repr(C)]
struct TidHashKey {
    xmin: TransactionId,  /* tuple xmin */
    tid: ItemPointerData, /* tuple location in old heap */
}

/*
 * Entry structures for the hash tables
 */
#[repr(C)]
struct UnresolvedTupData {
    key: TidHashKey,          /* expected xmin/old location of B tuple */
    old_tid: ItemPointerData, /* A's location in the old heap */
    tuple: HeapTuple,         /* A's tuple contents */
}

type UnresolvedTup = *mut UnresolvedTupData;

#[repr(C)]
struct OldToNewMappingData {
    key: TidHashKey,          /* actual xmin/old location of B tuple */
    new_tid: ItemPointerData, /* where we put it in the new heap */
}

type OldToNewMapping = *mut OldToNewMappingData;

/*
 * In-Memory data for an xid that might need logical remapping entries
 * to be logged.
 */
#[repr(C)]
struct RewriteMappingFile {
    xid: TransactionId,                 /* xid that might need to see the row */
    vfd: c_int,                         /* fd of mappings file */
    off: off_t,                         /* how far have we written yet */
    mappings: dclist_head,              /* list of in-memory mappings */
    path: [c_char; MAXPGPATH as usize], /* path, for error messages */
}

/*
 * A single In-Memory logical rewrite mapping, hanging off
 * RewriteMappingFile->mappings.
 */
#[repr(C)]
struct RewriteMappingDataEntry {
    map: LogicalRewriteMappingData, /* map between old and new location of the
                                     * tuple */
    node: dlist_node,
}

/*
 * Sizes and offsets of the structs above and of the two from the headers
 * that are written to files and WAL, as the C compiler lays them out
 * (printed by a C program built against the oracle's headers, arm64 macOS;
 * the same on every LP64 platform).
 */
const _: () = {
    assert!(size_of::<RewriteStateData>() == 104);
    assert!(offset_of!(RewriteStateData, rs_old_rel) == 0);
    assert!(offset_of!(RewriteStateData, rs_new_rel) == 8);
    assert!(offset_of!(RewriteStateData, rs_bulkstate) == 16);
    assert!(offset_of!(RewriteStateData, rs_buffer) == 24);
    assert!(offset_of!(RewriteStateData, rs_blockno) == 32);
    assert!(offset_of!(RewriteStateData, rs_logical_rewrite) == 36);
    assert!(offset_of!(RewriteStateData, rs_oldest_xmin) == 40);
    assert!(offset_of!(RewriteStateData, rs_freeze_xid) == 44);
    assert!(offset_of!(RewriteStateData, rs_logical_xmin) == 48);
    assert!(offset_of!(RewriteStateData, rs_cutoff_multi) == 52);
    assert!(offset_of!(RewriteStateData, rs_cxt) == 56);
    assert!(offset_of!(RewriteStateData, rs_begin_lsn) == 64);
    assert!(offset_of!(RewriteStateData, rs_unresolved_tups) == 72);
    assert!(offset_of!(RewriteStateData, rs_old_new_tid_map) == 80);
    assert!(offset_of!(RewriteStateData, rs_logical_mappings) == 88);
    assert!(offset_of!(RewriteStateData, rs_num_rewrite_mappings) == 96);

    assert!(size_of::<TidHashKey>() == 12);
    assert!(offset_of!(TidHashKey, xmin) == 0);
    assert!(offset_of!(TidHashKey, tid) == 4);

    assert!(size_of::<UnresolvedTupData>() == 32);
    assert!(offset_of!(UnresolvedTupData, key) == 0);
    assert!(offset_of!(UnresolvedTupData, old_tid) == 12);
    assert!(offset_of!(UnresolvedTupData, tuple) == 24);

    assert!(size_of::<OldToNewMappingData>() == 20);
    assert!(offset_of!(OldToNewMappingData, key) == 0);
    assert!(offset_of!(OldToNewMappingData, new_tid) == 12);

    assert!(size_of::<RewriteMappingFile>() == 1064);
    assert!(offset_of!(RewriteMappingFile, xid) == 0);
    assert!(offset_of!(RewriteMappingFile, vfd) == 4);
    assert!(offset_of!(RewriteMappingFile, off) == 8);
    assert!(offset_of!(RewriteMappingFile, mappings) == 16);
    assert!(offset_of!(RewriteMappingFile, path) == 40);

    assert!(size_of::<RewriteMappingDataEntry>() == 56);
    assert!(offset_of!(RewriteMappingDataEntry, map) == 0);
    assert!(offset_of!(RewriteMappingDataEntry, node) == 40);

    assert!(size_of::<LogicalRewriteMappingData>() == 36);
    assert!(size_of::<xl_heap_rewrite_mapping>() == 40);
    assert!(offset_of!(xl_heap_rewrite_mapping, mapped_xid) == 0);
    assert!(offset_of!(xl_heap_rewrite_mapping, mapped_db) == 4);
    assert!(offset_of!(xl_heap_rewrite_mapping, mapped_rel) == 8);
    assert!(offset_of!(xl_heap_rewrite_mapping, offset) == 16);
    assert!(offset_of!(xl_heap_rewrite_mapping, num_mappings) == 24);
    assert!(offset_of!(xl_heap_rewrite_mapping, start_lsn) == 32);
};

/* prototypes for internal functions */
/* static void raw_heap_insert(RewriteState state, HeapTuple tup); */

/* internal logical remapping prototypes */
/* static void logical_begin_heap_rewrite(RewriteState state); */
/* static void logical_rewrite_heap_tuple(RewriteState state, ItemPointerData old_tid, HeapTuple new_tuple); */
/* static void logical_end_heap_rewrite(RewriteState state); */

/*
 * Begin a rewrite of a table
 *
 * old_heap		old, locked heap relation tuples will be read from
 * new_heap		new, locked heap relation to insert tuples to
 * oldest_xmin	xid used by the caller to determine which tuples are dead
 * freeze_xid	xid before which tuples will be frozen
 * cutoff_multi	multixact before which multis will be removed
 *
 * Returns an opaque RewriteState, allocated in current memory context,
 * to be used in subsequent calls to the other functions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn begin_heap_rewrite(
    old_heap: Relation,
    new_heap: Relation,
    oldest_xmin: TransactionId,
    freeze_xid: TransactionId,
    cutoff_multi: MultiXactId,
) -> pg_sys::RewriteState {
    let state: RewriteState;
    let rw_cxt: MemoryContext;
    let old_cxt: MemoryContext;
    let mut hash_ctl = MaybeUninit::<HASHCTL>::uninit();

    /*
     * To ease cleanup, make a separate context that will contain the
     * RewriteState struct itself plus all subsidiary data.
     */
    rw_cxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"Table rewrite",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    old_cxt = MemoryContextSwitchTo(rw_cxt);

    /* Create and fill in the state struct */
    state = palloc0_object::<RewriteStateData>();

    (*state).rs_old_rel = old_heap;
    (*state).rs_new_rel = new_heap;
    (*state).rs_buffer = null_mut();
    /* new_heap needn't be empty, just locked */
    (*state).rs_blockno = RelationGetNumberOfBlocks(new_heap);
    (*state).rs_oldest_xmin = oldest_xmin;
    (*state).rs_freeze_xid = freeze_xid;
    (*state).rs_cutoff_multi = cutoff_multi;
    (*state).rs_cxt = rw_cxt;
    (*state).rs_bulkstate = smgr_bulk_start_rel(new_heap, MAIN_FORKNUM);

    /* Initialize hash tables used to track update chains */
    (*hash_ctl.as_mut_ptr()).keysize = size_of::<TidHashKey>();
    (*hash_ctl.as_mut_ptr()).entrysize = size_of::<UnresolvedTupData>();
    (*hash_ctl.as_mut_ptr()).hcxt = (*state).rs_cxt;

    (*state).rs_unresolved_tups = hash_create(
        c"Rewrite / Unresolved ctids".as_ptr(),
        128, /* arbitrary initial size */
        hash_ctl.as_ptr(),
        HASH_ELEM | HASH_BLOBS | HASH_CONTEXT,
    );

    (*hash_ctl.as_mut_ptr()).entrysize = size_of::<OldToNewMappingData>();

    (*state).rs_old_new_tid_map = hash_create(
        c"Rewrite / Old to new tid map".as_ptr(),
        128, /* arbitrary initial size */
        hash_ctl.as_ptr(),
        HASH_ELEM | HASH_BLOBS | HASH_CONTEXT,
    );

    MemoryContextSwitchTo(old_cxt);

    logical_begin_heap_rewrite(state);

    state as pg_sys::RewriteState
}

/*
 * End a rewrite.
 *
 * state and any other resources are freed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn end_heap_rewrite(state: pg_sys::RewriteState) {
    let state: RewriteState = state as RewriteState;
    let mut seq_status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut unresolved: UnresolvedTup;

    /*
     * Write any remaining tuples in the UnresolvedTups table. If we have any
     * left, they should in fact be dead, but let's err on the safe side.
     */
    hash_seq_init(seq_status.as_mut_ptr(), (*state).rs_unresolved_tups);

    loop {
        unresolved = hash_seq_search(seq_status.as_mut_ptr()) as UnresolvedTup;
        if unresolved.is_null() {
            break;
        }
        ItemPointerSetInvalid(&raw mut (*(*(*unresolved).tuple).t_data).t_ctid);
        raw_heap_insert(state, (*unresolved).tuple);
    }

    /* Write the last page, if any */
    if !(*state).rs_buffer.is_null() {
        smgr_bulk_write(
            (*state).rs_bulkstate,
            (*state).rs_blockno,
            (*state).rs_buffer,
            true,
        );
        (*state).rs_buffer = null_mut();
    }

    smgr_bulk_finish((*state).rs_bulkstate);

    logical_end_heap_rewrite(state);

    /* Deleting the context frees everything */
    MemoryContextDelete((*state).rs_cxt);
}

/*
 * Add a tuple to the new heap.
 *
 * Visibility information is copied from the original tuple, except that
 * we "freeze" very-old tuples.  Note that since we scribble on new_tuple,
 * it had better be temp storage not a pointer to the original tuple.
 *
 * state		opaque state as returned by begin_heap_rewrite
 * old_tuple	original tuple in the old heap
 * new_tuple	new, rewritten tuple to be inserted to new heap
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rewrite_heap_tuple(
    state: pg_sys::RewriteState,
    old_tuple: HeapTuple,
    mut new_tuple: HeapTuple,
) {
    let state: RewriteState = state as RewriteState;
    let old_cxt: MemoryContext;
    let mut old_tid: ItemPointerData;
    /* uninitialized in the C; memset below before each use */
    let mut hashkey: TidHashKey = core::mem::zeroed();
    let mut found: bool = false;
    let mut free_new: bool;

    old_cxt = MemoryContextSwitchTo((*state).rs_cxt);

    /*
     * Copy the original tuple's visibility information into new_tuple.
     *
     * XXX we might later need to copy some t_infomask2 bits, too? Right now,
     * we intentionally clear the HOT status bits.
     */
    memcpy(
        (&raw mut (*(*new_tuple).t_data).t_choice.t_heap) as *mut c_void,
        (&raw const (*(*old_tuple).t_data).t_choice.t_heap) as *const c_void,
        size_of::<HeapTupleFields>(),
    );

    /* each computed in int, truncated to the uint16 */
    (*(*new_tuple).t_data).t_infomask =
        ((*(*new_tuple).t_data).t_infomask as c_int & !HEAP_XACT_MASK) as uint16;
    (*(*new_tuple).t_data).t_infomask2 =
        ((*(*new_tuple).t_data).t_infomask2 as c_int & !HEAP2_XACT_MASK) as uint16;
    (*(*new_tuple).t_data).t_infomask = ((*(*new_tuple).t_data).t_infomask as c_int
        | ((*(*old_tuple).t_data).t_infomask as c_int & HEAP_XACT_MASK))
        as uint16;

    /*
     * While we have our hands on the tuple, we may as well freeze any
     * eligible xmin or xmax, so that future VACUUM effort can be saved.
     */
    heap_freeze_tuple(
        (*new_tuple).t_data,
        (*(*(*state).rs_old_rel).rd_rel).relfrozenxid,
        (*(*(*state).rs_old_rel).rd_rel).relminmxid,
        (*state).rs_freeze_xid,
        (*state).rs_cutoff_multi,
    );

    /*
     * Invalid ctid means that ctid should point to the tuple itself. We'll
     * override it later if the tuple is part of an update chain.
     */
    ItemPointerSetInvalid(&raw mut (*(*new_tuple).t_data).t_ctid);

    /*
     * If the tuple has been updated, check the old-to-new mapping hash table.
     *
     * Note that this check relies on the HeapTupleSatisfiesVacuum() in
     * heapam_relation_copy_for_cluster() to have set hint bits.
     *
     * TimescaleDB passes a freshly formed tuple as the old tuple, after
     * copying the visibility information of an on-disk tuple into it. Its
     * t_ctid then still holds the datum version, which, like the marker of a
     * tuple moved to another partition, doesn't point to a newer version.
     */
    /* the OffsetNumber is promoted to int for the comparison */
    if !(((*(*old_tuple).t_data).t_infomask as c_int & HEAP_XMAX_INVALID) != 0
        || HeapTupleHeaderIsOnlyLocked((*old_tuple).t_data))
        && !HeapTupleHeaderIndicatesMovedPartitions((*old_tuple).t_data)
        && ItemPointerGetOffsetNumberNoCheck(&raw const (*(*old_tuple).t_data).t_ctid) as c_int
            != VersionedDatumOffsetNumber
        && !ItemPointerEquals(
            &raw const (*old_tuple).t_self,
            &raw const (*(*old_tuple).t_data).t_ctid,
        )
    {
        let mapping: OldToNewMapping;

        memset(
            (&raw mut hashkey) as *mut c_void,
            0,
            size_of::<TidHashKey>(),
        );
        hashkey.xmin = HeapTupleHeaderGetUpdateXid((*old_tuple).t_data);
        hashkey.tid = (*(*old_tuple).t_data).t_ctid;

        mapping = hash_search(
            (*state).rs_old_new_tid_map,
            (&raw const hashkey) as *const c_void,
            HASH_FIND,
            null_mut(),
        ) as OldToNewMapping;

        if !mapping.is_null() {
            /*
             * We've already copied the tuple that t_ctid points to, so we can
             * set the ctid of this tuple to point to the new location, and
             * insert it right away.
             */
            (*(*new_tuple).t_data).t_ctid = (*mapping).new_tid;

            /* We don't need the mapping entry anymore */
            hash_search(
                (*state).rs_old_new_tid_map,
                (&raw const hashkey) as *const c_void,
                HASH_REMOVE,
                &raw mut found,
            );
            Assert!(found);
        } else {
            /*
             * We haven't seen the tuple t_ctid points to yet. Stash this
             * tuple into unresolved_tups to be written later.
             */
            let unresolved: UnresolvedTup;

            unresolved = hash_search(
                (*state).rs_unresolved_tups,
                (&raw const hashkey) as *const c_void,
                HASH_ENTER,
                &raw mut found,
            ) as UnresolvedTup;
            Assert!(!found);

            (*unresolved).old_tid = (*old_tuple).t_self;
            (*unresolved).tuple = heap_copytuple(new_tuple);

            /*
             * We can't do anything more now, since we don't know where the
             * tuple will be written.
             */
            MemoryContextSwitchTo(old_cxt);
            return;
        }
    }

    /*
     * Now we will write the tuple, and then check to see if it is the B tuple
     * in any new or known pair.  When we resolve a known pair, we will be
     * able to write that pair's A tuple, and then we have to check if it
     * resolves some other pair.  Hence, we need a loop here.
     */
    old_tid = (*old_tuple).t_self;
    free_new = false;

    loop {
        let new_tid: ItemPointerData;

        /* Insert the tuple and find out where it's put in new_heap */
        raw_heap_insert(state, new_tuple);
        new_tid = (*new_tuple).t_self;

        logical_rewrite_heap_tuple(state, old_tid, new_tuple);

        /*
         * If the tuple is the updated version of a row, and the prior version
         * wouldn't be DEAD yet, then we need to either resolve the prior
         * version (if it's waiting in rs_unresolved_tups), or make an entry
         * in rs_old_new_tid_map (so we can resolve it when we do see it). The
         * previous tuple's xmax would equal this one's xmin, so it's
         * RECENTLY_DEAD if and only if the xmin is not before OldestXmin.
         */
        if ((*(*new_tuple).t_data).t_infomask as c_int & HEAP_UPDATED) != 0
            && !TransactionIdPrecedes(
                HeapTupleHeaderGetXmin((*new_tuple).t_data),
                (*state).rs_oldest_xmin,
            )
        {
            /*
             * Okay, this is B in an update pair.  See if we've seen A.
             */
            let unresolved: UnresolvedTup;

            memset(
                (&raw mut hashkey) as *mut c_void,
                0,
                size_of::<TidHashKey>(),
            );
            hashkey.xmin = HeapTupleHeaderGetXmin((*new_tuple).t_data);
            hashkey.tid = old_tid;

            unresolved = hash_search(
                (*state).rs_unresolved_tups,
                (&raw const hashkey) as *const c_void,
                HASH_FIND,
                null_mut(),
            ) as UnresolvedTup;

            if !unresolved.is_null() {
                /*
                 * We have seen and memorized the previous tuple already. Now
                 * that we know where we inserted the tuple its t_ctid points
                 * to, fix its t_ctid and insert it to the new heap.
                 */
                if free_new {
                    heap_freetuple(new_tuple);
                }
                new_tuple = (*unresolved).tuple;
                free_new = true;
                old_tid = (*unresolved).old_tid;
                (*(*new_tuple).t_data).t_ctid = new_tid;

                /*
                 * We don't need the hash entry anymore, but don't free its
                 * tuple just yet.
                 */
                hash_search(
                    (*state).rs_unresolved_tups,
                    (&raw const hashkey) as *const c_void,
                    HASH_REMOVE,
                    &raw mut found,
                );
                Assert!(found);

                /* loop back to insert the previous tuple in the chain */
                continue;
            } else {
                /*
                 * Remember the new tid of this tuple. We'll use it to set the
                 * ctid when we find the previous tuple in the chain.
                 */
                let mapping: OldToNewMapping;

                mapping = hash_search(
                    (*state).rs_old_new_tid_map,
                    (&raw const hashkey) as *const c_void,
                    HASH_ENTER,
                    &raw mut found,
                ) as OldToNewMapping;
                Assert!(!found);

                (*mapping).new_tid = new_tid;
            }
        }

        /* Done with this (chain of) tuples, for now */
        if free_new {
            heap_freetuple(new_tuple);
        }
        break;
    }

    MemoryContextSwitchTo(old_cxt);
}

/*
 * Register a dead tuple with an ongoing rewrite. Dead tuples are not
 * copied to the new table, but we still make note of them so that we
 * can release some resources earlier.
 *
 * Returns true if a tuple was removed from the unresolved_tups table.
 * This indicates that that tuple, previously thought to be "recently dead",
 * is now known really dead and won't be written to the output.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rewrite_heap_dead_tuple(
    state: pg_sys::RewriteState,
    old_tuple: HeapTuple,
) -> bool {
    let state: RewriteState = state as RewriteState;
    /*
     * If we have already seen an earlier tuple in the update chain that
     * points to this tuple, let's forget about that earlier tuple. It's in
     * fact dead as well, our simple xmax < OldestXmin test in
     * HeapTupleSatisfiesVacuum just wasn't enough to detect it. It happens
     * when xmin of a tuple is greater than xmax, which sounds
     * counter-intuitive but is perfectly valid.
     *
     * We don't bother to try to detect the situation the other way round,
     * when we encounter the dead tuple first and then the recently dead one
     * that points to it. If that happens, we'll have some unmatched entries
     * in the UnresolvedTups hash table at the end. That can happen anyway,
     * because a vacuum might have removed the dead tuple in the chain before
     * us.
     */
    let unresolved: UnresolvedTup;
    /* uninitialized in the C; memset below */
    let mut hashkey: TidHashKey = core::mem::zeroed();
    let mut found: bool = false;

    memset(
        (&raw mut hashkey) as *mut c_void,
        0,
        size_of::<TidHashKey>(),
    );
    hashkey.xmin = HeapTupleHeaderGetXmin((*old_tuple).t_data);
    hashkey.tid = (*old_tuple).t_self;

    unresolved = hash_search(
        (*state).rs_unresolved_tups,
        (&raw const hashkey) as *const c_void,
        HASH_FIND,
        null_mut(),
    ) as UnresolvedTup;

    if !unresolved.is_null() {
        /* Need to free the contained tuple as well as the hashtable entry */
        heap_freetuple((*unresolved).tuple);
        hash_search(
            (*state).rs_unresolved_tups,
            (&raw const hashkey) as *const c_void,
            HASH_REMOVE,
            &raw mut found,
        );
        Assert!(found);
        return true;
    }

    false
}

/*
 * Insert a tuple to the new relation.  This has to track heap_insert
 * and its subsidiary functions!
 *
 * t_self of the tuple is set to the new TID of the tuple. If t_ctid of the
 * tuple is invalid on entry, it's replaced with the new TID as well (in
 * the inserted data only, not in the caller's copy).
 */
unsafe fn raw_heap_insert(state: RewriteState, tup: HeapTuple) {
    pg_func!(raw_heap_insert);
    let mut page: Page;
    let pageFreeSpace: Size;
    let saveFreeSpace: Size;
    let len: Size;
    let newoff: OffsetNumber;
    let heaptup: HeapTuple;

    /* should never get here with a datum tuple */
    Assert!(!HeapTupleHeaderIsDatum((*tup).t_data));

    /*
     * If the new tuple is too big for storage or contains already toasted
     * out-of-line attributes from some other relation, invoke the toaster.
     *
     * Note: below this point, heaptup is the data we actually intend to store
     * into the relation; tup is the caller's original untoasted data.
     */
    if (*(*(*state).rs_new_rel).rd_rel).relkind == RELKIND_TOASTVALUE as c_char {
        /* toast table entries should never be recursively toasted */
        Assert!(!HeapTupleHasExternal(tup));
        heaptup = tup;
    } else if HeapTupleHasExternal(tup) || (*tup).t_len as Size > TOAST_TUPLE_THRESHOLD {
        /* the int flags are converted to the uint32 */
        let mut options: uint32 = HEAP_INSERT_SKIP_FSM as uint32;

        /*
         * While rewriting the heap for REPACK, make sure data for the TOAST
         * table are not logically decoded.  The main heap is WAL-logged as
         * XLOG FPI records, which are not logically decoded.
         */
        options |= HEAP_INSERT_NO_LOGICAL as uint32;

        heaptup = heap_toast_insert_or_update((*state).rs_new_rel, tup, null_mut(), options);
    } else {
        heaptup = tup;
    }

    len = MAXALIGN((*heaptup).t_len as Size); /* be conservative */

    /*
     * If we're gonna fail for oversize tuple, do it right away
     */
    if len > MaxHeapTupleSize {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "row is too big: size %zu, maximum size %zu",
                len,
                MaxHeapTupleSize
            )
        );
    }

    /* Compute desired extra freespace due to fillfactor option */
    /* the int result is converted to Size */
    saveFreeSpace =
        RelationGetTargetPageFreeSpace((*state).rs_new_rel, HEAP_DEFAULT_FILLFACTOR) as Size;

    /* Now we can check to see if there's enough free space already. */
    page = (*state).rs_buffer as Page;
    if !page.is_null() {
        pageFreeSpace = PageGetHeapFreeSpace(page);

        if len.wrapping_add(saveFreeSpace) > pageFreeSpace {
            /*
             * Doesn't fit, so write out the existing page.  It always
             * contains a tuple.  Hence, unlike RelationGetBufferForTuple(),
             * enforce saveFreeSpace unconditionally.
             */
            smgr_bulk_write(
                (*state).rs_bulkstate,
                (*state).rs_blockno,
                (*state).rs_buffer,
                true,
            );
            (*state).rs_buffer = null_mut();
            page = null_mut();
            (*state).rs_blockno = (*state).rs_blockno.wrapping_add(1);
        }
    }

    if page.is_null() {
        /* Initialize a new empty page */
        (*state).rs_buffer = smgr_bulk_get_buf((*state).rs_bulkstate);
        page = (*state).rs_buffer as Page;
        PageInit(page, BLCKSZ as Size, 0);
    }

    /* And now we can insert the tuple into the page */
    newoff = PageAddItem(
        page,
        (*heaptup).t_data,
        (*heaptup).t_len as Size,
        InvalidOffsetNumber,
        false,
        true,
    );
    if newoff == InvalidOffsetNumber {
        elog!(ERROR, "failed to add tuple");
    }

    /* Update caller's t_self to the actual position where it was stored */
    ItemPointerSet(&raw mut (*tup).t_self, (*state).rs_blockno, newoff);

    /*
     * Insert the correct position into CTID of the stored tuple, too, if the
     * caller didn't supply a valid CTID.
     */
    if !ItemPointerIsValid(&raw const (*(*tup).t_data).t_ctid) {
        let newitemid: ItemId;
        let onpage_tup: HeapTupleHeader;

        newitemid = PageGetItemId(page, newoff);
        onpage_tup = PageGetItem(page, newitemid) as HeapTupleHeader;

        (*onpage_tup).t_ctid = (*tup).t_self;
    }

    /* If heaptup is a private copy, release it. */
    if heaptup != tup {
        heap_freetuple(heaptup);
    }
}

/* ------------------------------------------------------------------------
 * Logical rewrite support
 *
 * When doing logical decoding - which relies on using cmin/cmax of catalog
 * tuples, via xl_heap_new_cid records - heap rewrites have to log enough
 * information to allow the decoding backend to update its internal mapping
 * of (relfilelocator,ctid) => (cmin, cmax) to be correct for the rewritten heap.
 *
 * For that, every time we find a tuple that's been modified in a catalog
 * relation within the xmin horizon of any decoding slot, we log a mapping
 * from the old to the new location.
 *
 * To deal with rewrites that abort the filename of a mapping file contains
 * the xid of the transaction performing the rewrite, which then can be
 * checked before being read in.
 *
 * For efficiency we don't immediately spill every single map mapping for a
 * row to disk but only do so in batches when we've collected several of them
 * in memory or when end_heap_rewrite() has been called.
 *
 * Crash-Safety: This module diverts from the usual patterns of doing WAL
 * since it cannot rely on checkpoint flushing out all buffers and thus
 * waiting for exclusive locks on buffers. Usually the XLogInsert() covering
 * buffer modifications is performed while the buffer(s) that are being
 * modified are exclusively locked guaranteeing that both the WAL record and
 * the modified heap are on either side of the checkpoint. But since the
 * mapping files we log aren't in shared_buffers that interlock doesn't work.
 *
 * Instead we simply write the mapping files out to disk, *before* the
 * XLogInsert() is performed. That guarantees that either the XLogInsert() is
 * inserted after the checkpoint's redo pointer or that the checkpoint (via
 * CheckPointLogicalRewriteHeap()) has flushed the (partial) mapping file to
 * disk. That leaves the tail end that has not yet been flushed open to
 * corruption, which is solved by including the current offset in the
 * xl_heap_rewrite_mapping records and truncating the mapping file to it
 * during replay. Every time a rewrite is finished all generated mapping files
 * are synced to disk.
 *
 * Note that if we were only concerned about crash safety we wouldn't have to
 * deal with WAL logging at all - an fsync() at the end of a rewrite would be
 * sufficient for crash safety. Any mapping that hasn't been safely flushed to
 * disk has to be by an aborted (explicitly or via a crash) transaction and is
 * ignored by virtue of the xid in its name being subject to a
 * TransactionDidCommit() check. But we want to support having standbys via
 * physical replication, both for availability and to do logical decoding
 * there.
 * ------------------------------------------------------------------------
 */

/*
 * Do preparations for logging logical mappings during a rewrite if
 * necessary. If we detect that we don't need to log anything we'll prevent
 * any further action by the various logical rewrite functions.
 */
unsafe fn logical_begin_heap_rewrite(state: RewriteState) {
    let mut hash_ctl = MaybeUninit::<HASHCTL>::uninit();
    let mut logical_xmin: TransactionId = 0; /* uninitialized in the C */

    /*
     * We only need to persist these mappings if the rewritten table can be
     * accessed during logical decoding, if not, we can skip doing any
     * additional work.
     */
    (*state).rs_logical_rewrite = RelationIsAccessibleInLogicalDecoding((*state).rs_old_rel);

    if !(*state).rs_logical_rewrite {
        return;
    }

    ProcArrayGetReplicationSlotXmin(null_mut(), &raw mut logical_xmin);

    /*
     * If there are no logical slots in progress we don't need to do anything,
     * there cannot be any remappings for relevant rows yet. The relation's
     * lock protects us against races.
     */
    if logical_xmin == InvalidTransactionId {
        (*state).rs_logical_rewrite = false;
        return;
    }

    (*state).rs_logical_xmin = logical_xmin;
    (*state).rs_begin_lsn = GetXLogInsertRecPtr();
    (*state).rs_num_rewrite_mappings = 0;

    (*hash_ctl.as_mut_ptr()).keysize = size_of::<TransactionId>();
    (*hash_ctl.as_mut_ptr()).entrysize = size_of::<RewriteMappingFile>();
    (*hash_ctl.as_mut_ptr()).hcxt = (*state).rs_cxt;

    (*state).rs_logical_mappings = hash_create(
        c"Logical rewrite mapping".as_ptr(),
        128, /* arbitrary initial size */
        hash_ctl.as_ptr(),
        HASH_ELEM | HASH_BLOBS | HASH_CONTEXT,
    );
}

/*
 * Flush all logical in-memory mappings to disk, but don't fsync them yet.
 */
unsafe fn logical_heap_rewrite_flush_mappings(state: RewriteState) {
    pg_func!(logical_heap_rewrite_flush_mappings);
    let mut seq_status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut src: *mut RewriteMappingFile;
    /* uninitialized in the C; dclist_foreach_modify sets every field */
    let mut iter: dlist_mutable_iter = core::mem::zeroed();

    Assert!((*state).rs_logical_rewrite);

    /* no logical rewrite in progress, no need to iterate over mappings */
    if (*state).rs_num_rewrite_mappings == 0 {
        return;
    }

    elog!(
        DEBUG1,
        "flushing %u logical rewrite mapping entries",
        (*state).rs_num_rewrite_mappings
    );

    hash_seq_init(seq_status.as_mut_ptr(), (*state).rs_logical_mappings);
    loop {
        src = hash_seq_search(seq_status.as_mut_ptr()) as *mut RewriteMappingFile;
        if src.is_null() {
            break;
        }
        let mut waldata: *mut c_char;
        let waldata_start: *mut c_char;
        /*
         * Uninitialized in the C and written field by field: its two padding
         * holes (bytes 12 to 15 and 28 to 31) would reach the WAL record with
         * whatever the stack held.
         */
        /* uninitialized in the C; zeroed so its padding is deterministic */
        let mut xlrec = MaybeUninit::<xl_heap_rewrite_mapping>::zeroed();
        let dboid: Oid;
        let len: uint32;
        let written: c_int;
        let num_mappings: uint32 = dclist_count(&raw const (*src).mappings);

        /* this file hasn't got any new mappings */
        if num_mappings == 0 {
            continue;
        }

        if (*(*(*state).rs_old_rel).rd_rel).relisshared {
            dboid = InvalidOid;
        } else {
            dboid = MyDatabaseId;
        }

        (*xlrec.as_mut_ptr()).num_mappings = num_mappings;
        (*xlrec.as_mut_ptr()).mapped_rel = RelationGetRelid((*state).rs_old_rel);
        (*xlrec.as_mut_ptr()).mapped_xid = (*src).xid;
        (*xlrec.as_mut_ptr()).mapped_db = dboid;
        (*xlrec.as_mut_ptr()).offset = (*src).off;
        (*xlrec.as_mut_ptr()).start_lsn = (*state).rs_begin_lsn;

        /* write all mappings consecutively */
        /* computed in size_t, converted to the uint32 */
        len = (num_mappings as Size).wrapping_mul(size_of::<LogicalRewriteMappingData>()) as uint32;
        waldata_start = palloc(len as Size) as *mut c_char;
        waldata = waldata_start;

        /*
         * collect data we need to write out, but don't modify ondisk data yet
         */
        dclist_foreach_modify!(iter, &raw mut (*src).mappings, {
            let pmap: *mut RewriteMappingDataEntry;

            pmap = dclist_container!(RewriteMappingDataEntry, node, iter.cur);

            memcpy(
                waldata as *mut c_void,
                (&raw const (*pmap).map) as *const c_void,
                size_of::<LogicalRewriteMappingData>(),
            );
            waldata = waldata.add(size_of::<LogicalRewriteMappingData>());

            /* remove from the list and free */
            dclist_delete_from(&raw mut (*src).mappings, &raw mut (*pmap).node);
            pfree(pmap as *mut c_void);

            /* update bookkeeping */
            (*state).rs_num_rewrite_mappings = (*state).rs_num_rewrite_mappings.wrapping_sub(1);
        });

        Assert!(dclist_count(&raw const (*src).mappings) == 0);
        Assert!(waldata == waldata_start.add(len as usize));

        /*
         * Note that we deviate from the usual WAL coding practices here,
         * check the above "Logical rewrite support" comment for reasoning.
         */
        /* FileWrite's ssize_t result is converted to the int */
        written = FileWrite(
            (*src).vfd,
            waldata_start as *const c_void,
            len as usize,
            (*src).off,
            WAIT_EVENT_LOGICAL_REWRITE_WRITE as uint32,
        ) as c_int;
        /* the int is converted to unsigned for the comparison */
        if written as uint32 != len {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                /* the C passes the uint32 len to %d */
                errmsg!(
                    "could not write to file \"%s\", wrote %d of %d: %m",
                    (*src).path.as_ptr(),
                    written,
                    len as c_int
                )
            );
        }
        (*src).off = (*src).off.wrapping_add(len as off_t);

        XLogBeginInsert();
        XLogRegisterData(
            xlrec.as_ptr() as *const c_void,
            size_of::<xl_heap_rewrite_mapping>() as uint32,
        );
        XLogRegisterData(waldata_start as *const c_void, len);

        /* write xlog record */
        XLogInsert(RM_HEAP2_ID as RmgrId, XLOG_HEAP2_REWRITE as uint8);

        pfree(waldata_start as *mut c_void);
    }
    Assert!((*state).rs_num_rewrite_mappings == 0);
}

/*
 * Logical remapping part of end_heap_rewrite().
 */
unsafe fn logical_end_heap_rewrite(state: RewriteState) {
    pg_func!(logical_end_heap_rewrite);
    let mut seq_status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut src: *mut RewriteMappingFile;

    /* done, no logical rewrite in progress */
    if !(*state).rs_logical_rewrite {
        return;
    }

    /* writeout remaining in-memory entries */
    if (*state).rs_num_rewrite_mappings > 0 {
        logical_heap_rewrite_flush_mappings(state);
    }

    /* Iterate over all mappings we have written and fsync the files. */
    hash_seq_init(seq_status.as_mut_ptr(), (*state).rs_logical_mappings);
    loop {
        src = hash_seq_search(seq_status.as_mut_ptr()) as *mut RewriteMappingFile;
        if src.is_null() {
            break;
        }
        if FileSync((*src).vfd, WAIT_EVENT_LOGICAL_REWRITE_SYNC as uint32) != 0 {
            ereport!(
                data_sync_elevel(ERROR),
                errcode_for_file_access(),
                errmsg!("could not fsync file \"%s\": %m", (*src).path.as_ptr())
            );
        }
        FileClose((*src).vfd);
    }
    /* memory context cleanup will deal with the rest */
}

/*
 * Log a single (old->new) mapping for 'xid'.
 */
unsafe fn logical_rewrite_log_mapping(
    state: RewriteState,
    xid: TransactionId,
    map: *mut LogicalRewriteMappingData,
) {
    pg_func!(logical_rewrite_log_mapping);
    let src: *mut RewriteMappingFile;
    let pmap: *mut RewriteMappingDataEntry;
    let relid: Oid;
    let mut found: bool = false;

    relid = RelationGetRelid((*state).rs_old_rel);

    /* look for existing mappings for this 'mapped' xid */
    src = hash_search(
        (*state).rs_logical_mappings,
        (&raw const xid) as *const c_void,
        HASH_ENTER,
        &raw mut found,
    ) as *mut RewriteMappingFile;

    /*
     * We haven't yet had the need to map anything for this xid, create
     * per-xid data structures.
     */
    if !found {
        let mut path = MaybeUninit::<[c_char; MAXPGPATH as usize]>::uninit();
        let dboid: Oid;

        if (*(*(*state).rs_old_rel).rd_rel).relisshared {
            dboid = InvalidOid;
        } else {
            dboid = MyDatabaseId;
        }

        /* "%s/" LOGICAL_REWRITE_FORMAT; LSN_FORMAT_ARGS(state->rs_begin_lsn) */
        snprintf!(
            path.as_mut_ptr() as *mut c_char,
            MAXPGPATH as usize,
            "%s/map-%x-%x-%X_%X-%x-%x",
            PG_LOGICAL_MAPPINGS_DIR.as_ptr(),
            dboid,
            relid,
            ((*state).rs_begin_lsn >> 32) as uint32,
            (*state).rs_begin_lsn as uint32,
            xid,
            GetCurrentTransactionId()
        );

        dclist_init(&raw mut (*src).mappings);
        (*src).off = 0;
        memcpy(
            (*src).path.as_mut_ptr() as *mut c_void,
            path.as_ptr() as *const c_void,
            size_of_val(&path),
        );
        (*src).vfd = PathNameOpenFile(
            path.as_ptr() as *const c_char,
            O_CREAT | O_EXCL | O_WRONLY | PG_BINARY,
        );
        if (*src).vfd < 0 {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!(
                    "could not create file \"%s\": %m",
                    path.as_ptr() as *const c_char
                )
            );
        }
    }

    pmap = MemoryContextAlloc((*state).rs_cxt, size_of::<RewriteMappingDataEntry>())
        as *mut RewriteMappingDataEntry;
    memcpy(
        (&raw mut (*pmap).map) as *mut c_void,
        map as *const c_void,
        size_of::<LogicalRewriteMappingData>(),
    );
    dclist_push_tail(&raw mut (*src).mappings, &raw mut (*pmap).node);
    (*state).rs_num_rewrite_mappings = (*state).rs_num_rewrite_mappings.wrapping_add(1);

    /*
     * Write out buffer every time we've too many in-memory entries across all
     * mapping files.
     */
    if (*state).rs_num_rewrite_mappings >= 1000
    /* arbitrary number */
    {
        logical_heap_rewrite_flush_mappings(state);
    }
}

/*
 * Perform logical remapping for a tuple that's mapped from old_tid to
 * new_tuple->t_self by rewrite_heap_tuple() if necessary for the tuple.
 */
unsafe fn logical_rewrite_heap_tuple(
    state: RewriteState,
    old_tid: ItemPointerData,
    new_tuple: HeapTuple,
) {
    let new_tid: ItemPointerData = (*new_tuple).t_self;
    let cutoff: TransactionId = (*state).rs_logical_xmin;
    let xmin: TransactionId;
    let xmax: TransactionId;
    let mut do_log_xmin: bool = false;
    let mut do_log_xmax: bool = false;
    let mut map = MaybeUninit::<LogicalRewriteMappingData>::uninit();

    /* no logical rewrite in progress, we don't need to log anything */
    if !(*state).rs_logical_rewrite {
        return;
    }

    xmin = HeapTupleHeaderGetXmin((*new_tuple).t_data);
    /* use *GetUpdateXid to correctly deal with multixacts */
    xmax = HeapTupleHeaderGetUpdateXid((*new_tuple).t_data);

    /*
     * Log the mapping iff the tuple has been created recently.
     */
    if TransactionIdIsNormal(xmin) && !TransactionIdPrecedes(xmin, cutoff) {
        do_log_xmin = true;
    }

    if !TransactionIdIsNormal(xmax) {
        /*
         * no xmax is set, can't have any permanent ones, so this check is
         * sufficient
         */
    } else if HEAP_XMAX_IS_LOCKED_ONLY((*(*new_tuple).t_data).t_infomask) {
        /* only locked, we don't care */
    } else if !TransactionIdPrecedes(xmax, cutoff) {
        /* tuple has been deleted recently, log */
        do_log_xmax = true;
    }

    /* if neither needs to be logged, we're done */
    if !do_log_xmin && !do_log_xmax {
        return;
    }

    /* fill out mapping information */
    (*map.as_mut_ptr()).old_locator = (*(*state).rs_old_rel).rd_locator;
    (*map.as_mut_ptr()).old_tid = old_tid;
    (*map.as_mut_ptr()).new_locator = (*(*state).rs_new_rel).rd_locator;
    (*map.as_mut_ptr()).new_tid = new_tid;

    /* ---
     * Now persist the mapping for the individual xids that are affected. We
     * need to log for both xmin and xmax if they aren't the same transaction
     * since the mapping files are per "affected" xid.
     * We don't muster all that much effort detecting whether xmin and xmax
     * are actually the same transaction, we just check whether the xid is the
     * same disregarding subtransactions. Logging too much is relatively
     * harmless and we could never do the check fully since subtransaction
     * data is thrown away during restarts.
     * ---
     */
    if do_log_xmin {
        logical_rewrite_log_mapping(state, xmin, map.as_mut_ptr());
    }
    /* separately log mapping for xmax unless it'd be redundant */
    if do_log_xmax && !TransactionIdEquals(xmin, xmax) {
        logical_rewrite_log_mapping(state, xmax, map.as_mut_ptr());
    }
}

/*
 * Replay XLOG_HEAP2_REWRITE records
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_xlog_logical_rewrite(r: *mut XLogReaderState) {
    pg_func!(heap_xlog_logical_rewrite);
    let mut path = MaybeUninit::<[c_char; MAXPGPATH as usize]>::uninit();
    let fd: c_int;
    let xlrec: *mut xl_heap_rewrite_mapping;
    let len: uint32;
    let data: *mut c_char;

    xlrec = XLogRecGetData(r) as *mut xl_heap_rewrite_mapping;

    /* "%s/" LOGICAL_REWRITE_FORMAT; LSN_FORMAT_ARGS(xlrec->start_lsn) */
    snprintf!(
        path.as_mut_ptr() as *mut c_char,
        MAXPGPATH as usize,
        "%s/map-%x-%x-%X_%X-%x-%x",
        PG_LOGICAL_MAPPINGS_DIR.as_ptr(),
        (*xlrec).mapped_db,
        (*xlrec).mapped_rel,
        ((*xlrec).start_lsn >> 32) as uint32,
        (*xlrec).start_lsn as uint32,
        (*xlrec).mapped_xid,
        XLogRecGetXid(r)
    );

    fd = OpenTransientFile(
        path.as_ptr() as *const c_char,
        O_CREAT | O_WRONLY | PG_BINARY,
    );
    if fd < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!(
                "could not create file \"%s\": %m",
                path.as_ptr() as *const c_char
            )
        );
    }

    /*
     * Truncate all data that's not guaranteed to have been safely fsynced (by
     * previous record or by the last checkpoint).
     */
    pgstat_report_wait_start(WAIT_EVENT_LOGICAL_REWRITE_TRUNCATE as uint32);
    if ftruncate(fd, (*xlrec).offset) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!(
                "could not truncate file \"%s\" to %u: %m",
                path.as_ptr() as *const c_char,
                (*xlrec).offset as uint32
            )
        );
    }
    pgstat_report_wait_end();

    data = XLogRecGetData(r).add(size_of::<xl_heap_rewrite_mapping>());

    /* computed in size_t, converted to the uint32 */
    len = ((*xlrec).num_mappings as Size).wrapping_mul(size_of::<LogicalRewriteMappingData>())
        as uint32;

    /* write out tail end of mapping file (again) */
    *errno() = 0;
    pgstat_report_wait_start(WAIT_EVENT_LOGICAL_REWRITE_MAPPING_WRITE as uint32);
    /* len (uint32) is converted to the ssize_t result's type */
    if pg_pwrite(fd, data as *const c_void, len as usize, (*xlrec).offset) != len as isize {
        /* if write didn't set errno, assume problem is no disk space */
        if *errno() == 0 {
            *errno() = ENOSPC;
        }
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!(
                "could not write to file \"%s\": %m",
                path.as_ptr() as *const c_char
            )
        );
    }
    pgstat_report_wait_end();

    /*
     * Now fsync all previously written data. We could improve things and only
     * do this for the last write to a file, but the required bookkeeping
     * doesn't seem worth the trouble.
     */
    pgstat_report_wait_start(WAIT_EVENT_LOGICAL_REWRITE_MAPPING_SYNC as uint32);
    if pg_fsync(fd) != 0 {
        ereport!(
            data_sync_elevel(ERROR),
            errcode_for_file_access(),
            errmsg!(
                "could not fsync file \"%s\": %m",
                path.as_ptr() as *const c_char
            )
        );
    }
    pgstat_report_wait_end();

    if CloseTransientFile(fd) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!(
                "could not close file \"%s\": %m",
                path.as_ptr() as *const c_char
            )
        );
    }
}

/* ---
 * Perform a checkpoint for logical rewrite mappings
 *
 * This serves two tasks:
 * 1) Remove all mappings not needed anymore based on the logical restart LSN
 * 2) Flush all remaining mappings to disk, so that replay after a checkpoint
 *	  only has to deal with the parts of a mapping that have been written out
 *	  after the checkpoint started.
 * ---
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckPointLogicalRewriteHeap() {
    pg_func!(CheckPointLogicalRewriteHeap);
    let mut cutoff: XLogRecPtr;
    let redo: XLogRecPtr;
    let mappings_dir: *mut DIR;
    let mut mapping_de: *mut dirent;
    /* char path[MAXPGPATH + sizeof(PG_LOGICAL_MAPPINGS_DIR)]; */
    let mut path = MaybeUninit::<
        [c_char; MAXPGPATH as usize + PG_LOGICAL_MAPPINGS_DIR.to_bytes_with_nul().len()],
    >::uninit();

    /*
     * We start of with a minimum of the last redo pointer. No new decoding
     * slot will start before that, so that's a safe upper bound for removal.
     */
    redo = GetRedoRecPtr();

    /* now check for the restart ptrs from existing slots */
    cutoff = ReplicationSlotsComputeLogicalRestartLSN();

    /* don't start earlier than the restart lsn */
    if XLogRecPtrIsValid(cutoff) && redo < cutoff {
        cutoff = redo;
    }

    mappings_dir = AllocateDir(PG_LOGICAL_MAPPINGS_DIR.as_ptr());
    loop {
        mapping_de = ReadDir(mappings_dir, PG_LOGICAL_MAPPINGS_DIR.as_ptr());
        if mapping_de.is_null() {
            break;
        }
        /* uninitialized in the C; sscanf() fills them in */
        let mut dboid: Oid = 0;
        let mut relid: Oid = 0;
        let lsn: XLogRecPtr;
        let mut rewrite_xid: TransactionId = 0;
        let mut create_xid: TransactionId = 0;
        let mut hi: uint32 = 0;
        let mut lo: uint32 = 0;
        let de_type: PGFileType;

        if strcmp((*mapping_de).d_name.as_ptr(), c".".as_ptr()) == 0
            || strcmp((*mapping_de).d_name.as_ptr(), c"..".as_ptr()) == 0
        {
            continue;
        }

        snprintf!(
            path.as_mut_ptr() as *mut c_char,
            size_of_val(&path),
            "%s/%s",
            PG_LOGICAL_MAPPINGS_DIR.as_ptr(),
            (*mapping_de).d_name.as_ptr()
        );
        de_type = get_dirent_type(path.as_ptr() as *const c_char, mapping_de, false, DEBUG1);

        if de_type != PGFILETYPE_ERROR && de_type != PGFILETYPE_REG {
            continue;
        }

        /* Skip over files that cannot be ours. */
        if strncmp((*mapping_de).d_name.as_ptr(), c"map-".as_ptr(), 4) != 0 {
            continue;
        }

        if sscanf(
            (*mapping_de).d_name.as_ptr(),
            LOGICAL_REWRITE_FORMAT.as_ptr(),
            &raw mut dboid,
            &raw mut relid,
            &raw mut hi,
            &raw mut lo,
            &raw mut rewrite_xid,
            &raw mut create_xid,
        ) != 6
        {
            elog!(
                ERROR,
                "could not parse filename \"%s\"",
                (*mapping_de).d_name.as_ptr()
            );
        }

        lsn = ((hi as uint64) << 32) | lo as uint64;

        if lsn < cutoff || !XLogRecPtrIsValid(cutoff) {
            elog!(
                DEBUG1,
                "removing logical rewrite file \"%s\"",
                path.as_ptr() as *const c_char
            );
            if unlink(path.as_ptr() as *const c_char) < 0 {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!(
                        "could not remove file \"%s\": %m",
                        path.as_ptr() as *const c_char
                    )
                );
            }
        } else {
            /* on some operating systems fsyncing a file requires O_RDWR */
            let fd: c_int = OpenTransientFile(path.as_ptr() as *const c_char, O_RDWR | PG_BINARY);

            /*
             * The file cannot vanish due to concurrency since this function
             * is the only one removing logical mappings and only one
             * checkpoint can be in progress at a time.
             */
            if fd < 0 {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!(
                        "could not open file \"%s\": %m",
                        path.as_ptr() as *const c_char
                    )
                );
            }

            /*
             * We could try to avoid fsyncing files that either haven't
             * changed or have only been created since the checkpoint's start,
             * but it's currently not deemed worth the effort.
             */
            pgstat_report_wait_start(WAIT_EVENT_LOGICAL_REWRITE_CHECKPOINT_SYNC as uint32);
            if pg_fsync(fd) != 0 {
                ereport!(
                    data_sync_elevel(ERROR),
                    errcode_for_file_access(),
                    errmsg!(
                        "could not fsync file \"%s\": %m",
                        path.as_ptr() as *const c_char
                    )
                );
            }
            pgstat_report_wait_end();

            if CloseTransientFile(fd) != 0 {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!(
                        "could not close file \"%s\": %m",
                        path.as_ptr() as *const c_char
                    )
                );
            }
        }
    }
    FreeDir(mappings_dir);

    /* persist directory entries to disk */
    fsync_fname(PG_LOGICAL_MAPPINGS_DIR.as_ptr(), true);
}
