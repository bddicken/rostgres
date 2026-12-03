/*-------------------------------------------------------------------------
 *
 * hash.rs
 *	  Implementation of Margo Seltzer's Hashing package for postgres.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/hash/hash.rs
 *
 * NOTES
 *	  This file contains only the public interface routines.
 *
 * Ported from hash.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_void};
use core::mem::{MaybeUninit, align_of, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(hashhandler(_));
pg_check_decl!(hashbuild(_, _, _));
pg_check_decl!(hashbuildempty(_));
pg_check_decl!(hashinsert(_, _, _, _, _, _, _, _));
pg_check_decl!(hashgettuple(_, _));
pg_check_decl!(hashgetbitmap(_, _));
pg_check_decl!(hashbeginscan(_, _, _));
pg_check_decl!(hashrescan(_, _, _, _, _));
pg_check_decl!(hashendscan(_));
pg_check_decl!(hashbulkdelete(_, _, _, _));
pg_check_decl!(hashvacuumcleanup(_, _));
pg_check_decl!(hashbucketcleanup(_, _, _, _, _, _, _, _, _, _, _, _, _));
pg_check_decl!(hashtranslatestrategy(_, _));
pg_check_decl!(hashtranslatecmptype(_, _));

/* Working state for hashbuild and its callback */
#[repr(C)]
struct HashBuildState {
    spool: *mut HSpool, /* NULL if not using spooling */
    indtuples: f64,     /* # tuples accepted into index */
    heapRel: Relation,  /* heap relation descriptor */
}

/* sizeof and offsetof from the C, compiled against the oracle's headers */
const _: () = assert!(size_of::<HashBuildState>() == 24);
const _: () = assert!(align_of::<HashBuildState>() == 8);
const _: () = assert!(offset_of!(HashBuildState, spool) == 0);
const _: () = assert!(offset_of!(HashBuildState, indtuples) == 8);
const _: () = assert!(offset_of!(HashBuildState, heapRel) == 16);

/* Working state for streaming reads in hashbulkdelete */
#[repr(C)]
struct HashBulkDeleteStreamPrivate {
    metap: HashMetaPage, /* cached metapage for BUCKET_TO_BLKNO */
    next_bucket: Bucket, /* next bucket to prefetch */
    max_bucket: Bucket,  /* stop when next_bucket > max_bucket */
}

const _: () = assert!(size_of::<HashBulkDeleteStreamPrivate>() == 16);
const _: () = assert!(align_of::<HashBulkDeleteStreamPrivate>() == 8);
const _: () = assert!(offset_of!(HashBulkDeleteStreamPrivate, metap) == 0);
const _: () = assert!(offset_of!(HashBulkDeleteStreamPrivate, next_bucket) == 8);
const _: () = assert!(offset_of!(HashBulkDeleteStreamPrivate, max_bucket) == 12);

/* static const IndexAmRoutine amroutine in hashhandler() */
static hashhandler_amroutine: IndexAmRoutine = IndexAmRoutine {
    type_: T_IndexAmRoutine,
    amstrategies: HTMaxStrategyNumber as uint16,
    amsupport: HASHNProcs as uint16,
    amoptsprocnum: HASHOPTIONS_PROC as uint16,
    amcanorder: false,
    amcanorderbyop: false,
    amcanhash: true,
    amconsistentequality: true,
    amconsistentordering: false,
    amcanbackward: true,
    amcanunique: false,
    amcanmulticol: false,
    amoptionalkey: false,
    amsearcharray: false,
    amsearchnulls: false,
    amstorage: false,
    amclusterable: false,
    ampredlocks: true,
    amcanparallel: false,
    amcanbuildparallel: false,
    amcaninclude: false,
    amusemaintenanceworkmem: false,
    amsummarizing: false,
    amparallelvacuumoptions: VACUUM_OPTION_PARALLEL_BULKDEL as uint8,
    amkeytype: INT4OID as Oid,

    ambuild: Some(hashbuild),
    ambuildempty: Some(hashbuildempty),
    aminsert: Some(hashinsert),
    aminsertcleanup: None,
    ambulkdelete: Some(hashbulkdelete),
    amvacuumcleanup: Some(hashvacuumcleanup),
    amcanreturn: None,
    amcostestimate: Some(hashcostestimate),
    amgettreeheight: None,
    amoptions: Some(hashoptions),
    amproperty: None,
    ambuildphasename: None,
    amvalidate: Some(hashvalidate),
    amadjustmembers: Some(hashadjustmembers),
    ambeginscan: Some(hashbeginscan),
    amrescan: Some(hashrescan),
    amgettuple: Some(hashgettuple),
    amgetbitmap: Some(hashgetbitmap),
    amendscan: Some(hashendscan),
    ammarkpos: None,
    amrestrpos: None,
    amestimateparallelscan: None,
    aminitparallelscan: None,
    amparallelrescan: None,
    amtranslatestrategy: Some(hashtranslatestrategy),
    amtranslatecmptype: Some(hashtranslatecmptype),
};

/*
 * Hash handler function: return IndexAmRoutine with access method parameters
 * and callbacks.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashhandler(fcinfo: FunctionCallInfo) -> Datum {
    let _ = fcinfo;
    PointerGetDatum(&raw const hashhandler_amroutine)
}

/*
 *	hashbuild() -- build a new hash index.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashbuild(
    heap: Relation,
    index: Relation,
    indexInfo: *mut IndexInfo,
) -> *mut IndexBuildResult {
    pg_func!(hashbuild);
    let result: *mut IndexBuildResult;
    let mut relpages: BlockNumber = 0; /* uninitialized in the C */
    let mut reltuples: f64 = 0.0; /* uninitialized in the C */
    let mut allvisfrac: f64 = 0.0; /* uninitialized in the C */
    let num_buckets: uint32;
    let mut sort_threshold: Size;
    let mut buildstate = MaybeUninit::<HashBuildState>::uninit();
    let bs = buildstate.as_mut_ptr();

    /*
     * We expect to be called exactly once for any index relation. If that's
     * not the case, big trouble's what we have.
     */
    if RelationGetNumberOfBlocks(index) != 0 {
        elog!(
            ERROR,
            "index \"%s\" already contains data",
            RelationGetRelationName(index)
        );
    }

    /* Estimate the number of rows currently present in the table */
    estimate_rel_size(
        heap,
        null_mut(),
        &raw mut relpages,
        &raw mut reltuples,
        &raw mut allvisfrac,
    );

    /* Initialize the hash index metadata page and initial buckets */
    num_buckets = _hash_init(index, reltuples, MAIN_FORKNUM);

    /*
     * If we just insert the tuples into the index in scan order, then
     * (assuming their hash codes are pretty random) there will be no locality
     * of access to the index, and if the index is bigger than available RAM
     * then we'll thrash horribly.  To prevent that scenario, we can sort the
     * tuples by (expected) bucket number.  However, such a sort is useless
     * overhead when the index does fit in RAM.  We choose to sort if the
     * initial index size exceeds maintenance_work_mem, or the number of
     * buffers usable for the index, whichever is less.  (Limiting by the
     * number of buffers should reduce thrashing between PG buffers and kernel
     * buffers, which seems useful even if no physical I/O results.  Limiting
     * by maintenance_work_mem is useful to allow easy testing of the sort
     * code path, and may be useful to DBAs as an additional control knob.)
     *
     * NOTE: this test will need adjustment if a bucket is ever different from
     * one page.  Also, "initial index size" accounting does not include the
     * metapage, nor the first bitmap page.
     *
     * (maintenance_work_mem, an int of at most MAX_KILOBYTES, is converted
     * to size_t and multiplied there; the product cannot wrap.  Min()
     * compares in size_t, NBuffers and NLocBuffer converted.)
     */
    sort_threshold = (maintenance_work_mem as Size).wrapping_mul(1024 as Size) / BLCKSZ as Size;
    if (*(*index).rd_rel).relpersistence != RELPERSISTENCE_TEMP as core::ffi::c_char {
        sort_threshold = Min(sort_threshold, NBuffers as Size);
    } else {
        sort_threshold = Min(sort_threshold, NLocBuffer as Size);
    }

    if num_buckets as Size >= sort_threshold {
        (*bs).spool = _h_spoolinit(heap, index, num_buckets);
    } else {
        (*bs).spool = null_mut();
    }

    /* prepare to build the index */
    (*bs).indtuples = 0 as f64;
    (*bs).heapRel = heap;

    /* do the heap scan */
    reltuples = table_index_build_scan(
        heap,
        index,
        indexInfo,
        true,
        true,
        Some(hashbuildCallback),
        bs as *mut c_void,
        null_mut(),
    );
    /* indtuples counts tuples: a whole number, in range of int64 */
    pgstat_progress_update_param(PROGRESS_CREATEIDX_TUPLES_TOTAL, (*bs).indtuples as int64);

    if !(*bs).spool.is_null() {
        /* sort the tuples and insert them into the index */
        _h_indexbuild((*bs).spool, (*bs).heapRel);
        _h_spooldestroy((*bs).spool);
    }

    /*
     * Return statistics
     */
    result = palloc_object::<IndexBuildResult>();

    (*result).heap_tuples = reltuples;
    (*result).index_tuples = (*bs).indtuples;

    result
}

/*
 *	hashbuildempty() -- build an empty hash index in the initialization fork
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashbuildempty(index: Relation) {
    _hash_init(index, 0 as f64, INIT_FORKNUM);
}

/*
 * Per-tuple callback for table_index_build_scan
 */
unsafe extern "C" fn hashbuildCallback(
    index: Relation,
    tid: ItemPointer,
    values: *mut Datum,
    isnull: *mut bool,
    tupleIsAlive: bool,
    state: *mut c_void,
) {
    let _ = tupleIsAlive;
    let buildstate: *mut HashBuildState = state as *mut HashBuildState;
    let mut index_values: [Datum; 1] = [0 as Datum; 1]; /* uninitialized in the C */
    let mut index_isnull: [bool; 1] = [false; 1]; /* uninitialized in the C */
    let itup: IndexTuple;

    /* convert data to a hash key; on failure, do not insert anything */
    if !_hash_convert_tuple(
        index,
        values,
        isnull,
        index_values.as_mut_ptr(),
        index_isnull.as_mut_ptr(),
    ) {
        return;
    }

    /* Either spool the tuple for sorting, or just put it into the index */
    if !(*buildstate).spool.is_null() {
        _h_spool(
            (*buildstate).spool,
            tid,
            index_values.as_ptr(),
            index_isnull.as_ptr(),
        );
    } else {
        /* form an index tuple and point it at the heap tuple */
        itup = index_form_tuple(
            RelationGetDescr(index),
            index_values.as_ptr(),
            index_isnull.as_ptr(),
        );
        (*itup).t_tid = *tid;
        _hash_doinsert(index, itup, (*buildstate).heapRel, false);
        pfree(itup as *mut c_void);
    }

    (*buildstate).indtuples += 1.0;
}

/*
 *	hashinsert() -- insert an index tuple into a hash table.
 *
 *	Hash on the heap tuple's key, form an index tuple with hash code.
 *	Find the appropriate location for the new tuple, and put it there.
 */
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn hashinsert(
    rel: Relation,
    values: *mut Datum,
    isnull: *mut bool,
    ht_ctid: ItemPointer,
    heapRel: Relation,
    checkUnique: IndexUniqueCheck,
    indexUnchanged: bool,
    indexInfo: *mut IndexInfo,
) -> bool {
    let _ = (checkUnique, indexUnchanged, indexInfo);
    let mut index_values: [Datum; 1] = [0 as Datum; 1]; /* uninitialized in the C */
    let mut index_isnull: [bool; 1] = [false; 1]; /* uninitialized in the C */
    let itup: IndexTuple;

    /* convert data to a hash key; on failure, do not insert anything */
    if !_hash_convert_tuple(
        rel,
        values,
        isnull,
        index_values.as_mut_ptr(),
        index_isnull.as_mut_ptr(),
    ) {
        return false;
    }

    /* form an index tuple and point it at the heap tuple */
    itup = index_form_tuple(
        RelationGetDescr(rel),
        index_values.as_ptr(),
        index_isnull.as_ptr(),
    );
    (*itup).t_tid = *ht_ctid;

    _hash_doinsert(rel, itup, heapRel, false);

    pfree(itup as *mut c_void);

    false
}

/*
 *	hashgettuple() -- Get the next tuple in the scan.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashgettuple(scan: IndexScanDesc, dir: ScanDirection) -> bool {
    let so: HashScanOpaque = (*scan).opaque as HashScanOpaque;
    let res: bool;

    /* Hash indexes are always lossy since we store only the hash code */
    (*scan).xs_recheck = true;

    /*
     * If we've already initialized this scan, we can just advance it in the
     * appropriate direction.  If we haven't done so yet, we call a routine to
     * get the first item in the scan.
     */
    if !HashScanPosIsValid(&raw const (*so).currPos) {
        res = _hash_first(scan, dir);
    } else {
        /*
         * Check to see if we should kill the previously-fetched tuple.
         */
        if (*scan).kill_prior_tuple {
            /*
             * Yes, so remember it for later. (We'll deal with all such tuples
             * at once right after leaving the index page or at end of scan.)
             * In case if caller reverses the indexscan direction it is quite
             * possible that the same item might get entered multiple times.
             * But, we don't detect that; instead, we just forget any excess
             * entries.
             */
            if (*so).killedItems.is_null() {
                (*so).killedItems = palloc_array::<c_int>(MaxIndexTuplesPerPage as Size);
            }

            if (*so).numKilled < MaxIndexTuplesPerPage {
                *(*so).killedItems.offset((*so).numKilled as isize) = (*so).currPos.itemIndex;
                (*so).numKilled += 1;
            }
        }

        /*
         * Now continue the scan.
         */
        res = _hash_next(scan, dir);
    }

    res
}

/*
 *	hashgetbitmap() -- get all tuples at once
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashgetbitmap(scan: IndexScanDesc, tbm: *mut TIDBitmap) -> int64 {
    let so: HashScanOpaque = (*scan).opaque as HashScanOpaque;
    let mut res: bool;
    let mut ntids: int64 = 0;
    let mut currItem: *mut HashScanPosItem;

    res = _hash_first(scan, ForwardScanDirection);

    while res {
        currItem = (&raw mut (*so).currPos.items)
            .cast::<HashScanPosItem>()
            .offset((*so).currPos.itemIndex as isize);

        /*
         * _hash_first and _hash_next handle eliminate dead index entries
         * whenever scan->ignore_killed_tuples is true.  Therefore, there's
         * nothing to do here except add the results to the TIDBitmap.
         */
        tbm_add_tuples(tbm, &raw const (*currItem).heapTid, 1, true);
        /* ntids counts heap TIDs, far below 2^63 */
        ntids += 1;

        res = _hash_next(scan, ForwardScanDirection);
    }

    ntids
}

/*
 *	hashbeginscan() -- start a scan on a hash index
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashbeginscan(
    rel: Relation,
    nkeys: c_int,
    norderbys: c_int,
) -> IndexScanDesc {
    let scan: IndexScanDesc;
    let so: HashScanOpaque;

    /* no order by operators allowed */
    Assert!(norderbys == 0);

    scan = RelationGetIndexScan(rel, nkeys, norderbys);

    so = palloc_object::<HashScanOpaqueData>();
    HashScanPosInvalidate(&raw mut (*so).currPos);
    (*so).hashso_bucket_buf = InvalidBuffer as Buffer;
    (*so).hashso_split_bucket_buf = InvalidBuffer as Buffer;

    (*so).hashso_buc_populated = false;
    (*so).hashso_buc_split = false;

    (*so).killedItems = null_mut();
    (*so).numKilled = 0;

    (*scan).opaque = so as *mut c_void;

    scan
}

/*
 *	hashrescan() -- rescan an index relation
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashrescan(
    scan: IndexScanDesc,
    scankey: ScanKey,
    nscankeys: c_int,
    orderbys: ScanKey,
    norderbys: c_int,
) {
    let _ = (nscankeys, orderbys, norderbys);
    let so: HashScanOpaque = (*scan).opaque as HashScanOpaque;
    let rel: Relation = (*scan).indexRelation;

    if HashScanPosIsValid(&raw const (*so).currPos) {
        /* Before leaving current page, deal with any killed items */
        if (*so).numKilled > 0 {
            _hash_kill_items(scan);
        }
    }

    _hash_dropscanbuf(rel, so);

    /* set position invalid (this will cause _hash_first call) */
    HashScanPosInvalidate(&raw mut (*so).currPos);

    /* Update scan key, if a new one is given */
    if !scankey.is_null() && (*scan).numberOfKeys > 0 {
        memcpy(
            (*scan).keyData as *mut c_void,
            scankey as *const c_void,
            ((*scan).numberOfKeys as Size).wrapping_mul(size_of::<ScanKeyData>()),
        );
    }

    (*so).hashso_buc_populated = false;
    (*so).hashso_buc_split = false;
}

/*
 *	hashendscan() -- close down a scan
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashendscan(scan: IndexScanDesc) {
    let so: HashScanOpaque = (*scan).opaque as HashScanOpaque;
    let rel: Relation = (*scan).indexRelation;

    if HashScanPosIsValid(&raw const (*so).currPos) {
        /* Before leaving current page, deal with any killed items */
        if (*so).numKilled > 0 {
            _hash_kill_items(scan);
        }
    }

    _hash_dropscanbuf(rel, so);

    if !(*so).killedItems.is_null() {
        pfree((*so).killedItems as *mut c_void);
    }
    pfree(so as *mut c_void);
    (*scan).opaque = null_mut();
}

/*
 * Read stream callback for hashbulkdelete.
 *
 * Returns the block number of the primary page for the next bucket to
 * vacuum, using the BUCKET_TO_BLKNO mapping from the cached metapage.
 */
unsafe extern "C" fn hash_bulkdelete_read_stream_cb(
    stream: *mut ReadStream,
    callback_private_data: *mut c_void,
    per_buffer_data: *mut c_void,
) -> BlockNumber {
    let _ = (stream, per_buffer_data);
    let p: *mut HashBulkDeleteStreamPrivate =
        callback_private_data as *mut HashBulkDeleteStreamPrivate;
    let bucket: Bucket;

    if (*p).next_bucket > (*p).max_bucket {
        return InvalidBlockNumber;
    }

    bucket = (*p).next_bucket;
    (*p).next_bucket = (*p).next_bucket.wrapping_add(1);
    BUCKET_TO_BLKNO((*p).metap, bucket)
}

/*
 * Bulk deletion of all index entries pointing to a set of heap tuples.
 * The set of target tuples is specified via a callback routine that tells
 * whether any given heap tuple (identified by ItemPointer) is being deleted.
 *
 * This function also deletes the tuples that are moved by split to other
 * bucket.
 *
 * Result: a palloc'd struct containing statistical info for VACUUM displays.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashbulkdelete(
    info: *mut IndexVacuumInfo,
    mut stats: *mut IndexBulkDeleteResult,
    callback: IndexBulkDeleteCallback,
    callback_state: *mut c_void,
) -> *mut IndexBulkDeleteResult {
    let rel: Relation = (*info).index;
    let mut tuples_removed: f64;
    let mut num_index_tuples: f64;
    let orig_ntuples: f64;
    let orig_maxbucket: Bucket;
    let mut cur_maxbucket: Bucket;
    let mut cur_bucket: Bucket;
    let mut metabuf: Buffer = InvalidBuffer as Buffer;
    let mut metap: HashMetaPage;
    let mut cachedmetap: HashMetaPage;
    let mut stream_private = MaybeUninit::<HashBulkDeleteStreamPrivate>::uninit();
    let sp = stream_private.as_mut_ptr();
    #[allow(unused_assignments)] /* the C's initializer, overwritten before every read */
    let mut stream: *mut ReadStream = null_mut();
    let recptr: XLogRecPtr;

    tuples_removed = 0 as f64;
    num_index_tuples = 0 as f64;

    /*
     * Set up the streaming read before fetching the cached metapage as read
     * stream initialization may process relcache invalidation messages,
     * invalidating the cached metapage.  It is safe to use batchmode as
     * hash_bulkdelete_read_stream_cb takes no locks.
     */
    stream = read_stream_begin_relation(
        READ_STREAM_MAINTENANCE | READ_STREAM_USE_BATCHING,
        (*info).strategy,
        rel,
        MAIN_FORKNUM,
        Some(hash_bulkdelete_read_stream_cb),
        sp as *mut c_void,
        0,
    );

    /*
     * We need a copy of the metapage so that we can use its hashm_spares[]
     * values to compute bucket page addresses, but a cached copy should be
     * good enough.  (If not, we'll detect that further down and refresh the
     * cache as necessary.)
     */
    cachedmetap = _hash_getcachedmetap(rel, &raw mut metabuf, false);
    Assert!(!cachedmetap.is_null());

    orig_maxbucket = (*cachedmetap).hashm_maxbucket;
    orig_ntuples = (*cachedmetap).hashm_ntuples;

    /* Scan the buckets that we know exist */
    cur_bucket = 0;
    cur_maxbucket = orig_maxbucket;

    /* Set up streaming read for primary bucket pages */
    (*sp).metap = cachedmetap;
    (*sp).next_bucket = cur_bucket;
    (*sp).max_bucket = cur_maxbucket;

    loop {
        /* bucket_loop: */
        while cur_bucket <= cur_maxbucket {
            let bucket_blkno: BlockNumber;
            let blkno: BlockNumber;
            let bucket_buf: Buffer;
            let buf: Buffer;
            let bucket_opaque: HashPageOpaque;
            let page: Page;
            let mut split_cleanup: bool = false;

            /* call vacuum_delay_point while not holding any buffer lock */
            vacuum_delay_point(false);

            /* Get address of bucket's start page */
            bucket_blkno = BUCKET_TO_BLKNO(cachedmetap, cur_bucket);

            blkno = bucket_blkno;

            /*
             * We need to acquire a cleanup lock on the primary bucket page to out
             * wait concurrent scans before deleting the dead tuples.
             */
            buf = read_stream_next_buffer(stream, null_mut());
            Assert!(BufferIsValid(buf));
            LockBufferForCleanup(buf);
            _hash_checkpage(rel, buf, LH_BUCKET_PAGE);

            page = BufferGetPage(buf);
            bucket_opaque = HashPageGetOpaque(page);

            /*
             * If the bucket contains tuples that are moved by split, then we need
             * to delete such tuples.  We can't delete such tuples if the split
             * operation on bucket is not finished as those are needed by scans.
             */
            if !H_BUCKET_BEING_SPLIT(bucket_opaque) && H_NEEDS_SPLIT_CLEANUP(bucket_opaque) {
                split_cleanup = true;

                /*
                 * This bucket might have been split since we last held a lock on
                 * the metapage.  If so, hashm_maxbucket, hashm_highmask and
                 * hashm_lowmask might be old enough to cause us to fail to remove
                 * tuples left behind by the most recent split.  To prevent that,
                 * now that the primary page of the target bucket has been locked
                 * (and thus can't be further split), check whether we need to
                 * update our cached metapage data.
                 */
                Assert!((*bucket_opaque).hasho_prevblkno != InvalidBlockNumber);
                if (*bucket_opaque).hasho_prevblkno > (*cachedmetap).hashm_maxbucket {
                    cachedmetap = _hash_getcachedmetap(rel, &raw mut metabuf, true);
                    Assert!(!cachedmetap.is_null());

                    /*
                     * Reset stream with updated metadata for remaining buckets.
                     * The BUCKET_TO_BLKNO mapping depends on hashm_spares[],
                     * which may have changed.
                     */
                    (*sp).metap = cachedmetap;
                    (*sp).next_bucket = cur_bucket.wrapping_add(1);
                    (*sp).max_bucket = cur_maxbucket;
                    read_stream_reset(stream);
                }
            }

            bucket_buf = buf;

            hashbucketcleanup(
                rel,
                cur_bucket,
                bucket_buf,
                blkno,
                (*info).strategy,
                (*cachedmetap).hashm_maxbucket,
                (*cachedmetap).hashm_highmask,
                (*cachedmetap).hashm_lowmask,
                &raw mut tuples_removed,
                &raw mut num_index_tuples,
                split_cleanup,
                callback,
                callback_state,
            );

            _hash_dropbuf(rel, bucket_buf);

            /* Advance to next bucket */
            cur_bucket = cur_bucket.wrapping_add(1);
        }

        if BufferIsInvalid(metabuf) {
            metabuf = _hash_getbuf(rel, HASH_METAPAGE as BlockNumber, HASH_NOLOCK, LH_META_PAGE);
        }

        /* Write-lock metapage and check for split since we started */
        LockBuffer(metabuf, BUFFER_LOCK_EXCLUSIVE);
        metap = HashPageGetMeta(BufferGetPage(metabuf));

        if cur_maxbucket != (*metap).hashm_maxbucket {
            /* There's been a split, so process the additional bucket(s) */
            LockBuffer(metabuf, BUFFER_LOCK_UNLOCK);
            cachedmetap = _hash_getcachedmetap(rel, &raw mut metabuf, true);
            Assert!(!cachedmetap.is_null());
            cur_maxbucket = (*cachedmetap).hashm_maxbucket;

            /* Reset stream to process additional buckets from split */
            (*sp).metap = cachedmetap;
            (*sp).next_bucket = cur_bucket;
            (*sp).max_bucket = cur_maxbucket;
            read_stream_reset(stream);
            continue; /* goto bucket_loop */
        }
        break;
    }

    /* Stream should be exhausted since we processed all buckets */
    Assert!(read_stream_next_buffer(stream, null_mut()) == InvalidBuffer as Buffer);
    read_stream_end(stream);

    /* Okay, we're really done.  Update tuple count in metapage. */
    START_CRIT_SECTION();

    if orig_maxbucket == (*metap).hashm_maxbucket && orig_ntuples == (*metap).hashm_ntuples {
        /*
         * No one has split or inserted anything since start of scan, so
         * believe our count as gospel.
         */
        (*metap).hashm_ntuples = num_index_tuples;
    } else {
        /*
         * Otherwise, our count is untrustworthy since we may have
         * double-scanned tuples in split buckets.  Proceed by dead-reckoning.
         * (Note: we still return estimated_count = false, because using this
         * count is better than not updating reltuples at all.)
         */
        if (*metap).hashm_ntuples > tuples_removed {
            (*metap).hashm_ntuples -= tuples_removed;
        } else {
            (*metap).hashm_ntuples = 0 as f64;
        }
        num_index_tuples = (*metap).hashm_ntuples;
    }

    MarkBufferDirty(metabuf);

    /* XLOG stuff */
    if RelationNeedsWAL(rel) {
        let mut xlrec = MaybeUninit::<xl_hash_update_meta_page>::uninit();

        (*xlrec.as_mut_ptr()).ntuples = (*metap).hashm_ntuples;

        XLogBeginInsert();
        XLogRegisterData(
            xlrec.as_ptr() as *const c_void,
            SizeOfHashUpdateMetaPage as uint32,
        );

        XLogRegisterBuffer(0, metabuf, REGBUF_STANDARD as uint8);

        recptr = XLogInsert(RM_HASH_ID as RmgrId, XLOG_HASH_UPDATE_META_PAGE as uint8);
    } else {
        recptr = XLogGetFakeLSN(rel);
    }

    PageSetLSN(BufferGetPage(metabuf), recptr);

    END_CRIT_SECTION();

    _hash_relbuf(rel, metabuf);

    /* return statistics */
    if stats.is_null() {
        stats = palloc0_object::<IndexBulkDeleteResult>();
    }
    (*stats).estimated_count = false;
    (*stats).num_index_tuples = num_index_tuples;
    (*stats).tuples_removed += tuples_removed;
    /* hashvacuumcleanup will fill in num_pages */

    stats
}

/*
 * Post-VACUUM cleanup.
 *
 * Result: a palloc'd struct containing statistical info for VACUUM displays.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashvacuumcleanup(
    info: *mut IndexVacuumInfo,
    stats: *mut IndexBulkDeleteResult,
) -> *mut IndexBulkDeleteResult {
    let rel: Relation = (*info).index;
    let num_pages: BlockNumber;

    /* If hashbulkdelete wasn't called, return NULL signifying no change */
    /* Note: this covers the analyze_only case too */
    if stats.is_null() {
        return null_mut();
    }

    /* update statistics */
    num_pages = RelationGetNumberOfBlocks(rel);
    (*stats).num_pages = num_pages;

    stats
}

/*
 * Helper function to perform deletion of index entries from a bucket.
 *
 * This function expects that the caller has acquired a cleanup lock on the
 * primary bucket page, and will return with a write lock again held on the
 * primary bucket page.  The lock won't necessarily be held continuously,
 * though, because we'll release it when visiting overflow pages.
 *
 * There can't be any concurrent scans in progress when we first enter this
 * function because of the cleanup lock we hold on the primary bucket page,
 * but as soon as we release that lock, there might be.  If those scans got
 * ahead of our cleanup scan, they might see a tuple before we kill it and
 * wake up only after VACUUM has completed and the TID has been recycled for
 * an unrelated tuple.  To avoid that calamity, we prevent scans from passing
 * our cleanup scan by locking the next page in the bucket chain before
 * releasing the lock on the previous page.  (This type of lock chaining is not
 * ideal, so we might want to look for a better solution at some point.)
 *
 * We need to retain a pin on the primary bucket to ensure that no concurrent
 * split can start.
 *
 * deletable[] is written through a pointer: ndeletable counts line pointers
 * of one page, at most MaxOffsetNumber.
 */
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
#[allow(clippy::needless_bool_assign)] /* the C's if (blkno == bucket_blkno) retain_pin = true; else retain_pin = false; */
pub unsafe extern "C" fn hashbucketcleanup(
    rel: Relation,
    cur_bucket: Bucket,
    bucket_buf: Buffer,
    bucket_blkno: BlockNumber,
    bstrategy: BufferAccessStrategy,
    maxbucket: uint32,
    highmask: uint32,
    lowmask: uint32,
    tuples_removed: *mut f64,
    num_index_tuples: *mut f64,
    split_cleanup: bool,
    callback: IndexBulkDeleteCallback,
    callback_state: *mut c_void,
) {
    let mut blkno: BlockNumber;
    let mut buf: Buffer;
    let mut new_bucket: Bucket = InvalidBucket; /* PG_USED_FOR_ASSERTS_ONLY */
    let mut bucket_dirty: bool = false;
    let mut recptr: XLogRecPtr;

    blkno = bucket_blkno;
    buf = bucket_buf;

    if split_cleanup {
        new_bucket = _hash_get_newbucket_from_oldbucket(rel, cur_bucket, lowmask, maxbucket);
    }
    let _ = new_bucket;

    /* Scan each page in bucket */
    loop {
        let opaque: HashPageOpaque;
        let mut offno: OffsetNumber;
        let maxoffno: OffsetNumber;
        let next_buf: Buffer;
        let page: Page;
        /* uninitialized in the C */
        let mut deletable: [OffsetNumber; MaxOffsetNumber as usize] = [0; MaxOffsetNumber as usize];
        let mut ndeletable: c_int = 0;
        let retain_pin: bool;
        let mut clear_dead_marking: bool = false;

        page = BufferGetPage(buf);
        opaque = HashPageGetOpaque(page);

        /* Scan each tuple in page */
        maxoffno = PageGetMaxOffsetNumber(page);
        offno = FirstOffsetNumber;
        while offno <= maxoffno {
            let htup: ItemPointer;
            let itup: IndexTuple;
            let bucket: Bucket;
            let mut kill_tuple: bool = false;

            itup = PageGetItem(page, PageGetItemId(page, offno)) as IndexTuple;
            htup = &raw mut (*itup).t_tid;

            /*
             * To remove the dead tuples, we strictly want to rely on results
             * of callback function.  refer btvacuumpage for detailed reason.
             */
            if callback.is_some() && callback.unwrap_unchecked()(htup, callback_state) {
                kill_tuple = true;
                if !tuples_removed.is_null() {
                    *tuples_removed += 1.0;
                }
            } else if split_cleanup {
                /* delete the tuples that are moved by split. */
                bucket = _hash_hashkey2bucket(
                    _hash_get_indextuple_hashkey(itup),
                    maxbucket,
                    highmask,
                    lowmask,
                );
                /* mark the item for deletion */
                if bucket != cur_bucket {
                    /*
                     * We expect tuples to either belong to current bucket or
                     * new_bucket.  This is ensured because we don't allow
                     * further splits from bucket that contains garbage. See
                     * comments in _hash_expandtable.
                     */
                    Assert!(bucket == new_bucket);
                    kill_tuple = true;
                }
            }

            if kill_tuple {
                /* mark the item for deletion */
                *deletable.as_mut_ptr().add(ndeletable as usize) = offno;
                ndeletable += 1;
            } else {
                /* we're keeping it, so count it */
                if !num_index_tuples.is_null() {
                    *num_index_tuples += 1.0;
                }
            }
            offno = OffsetNumberNext(offno);
        }

        /* retain the pin on primary bucket page till end of bucket scan */
        if blkno == bucket_blkno {
            retain_pin = true;
        } else {
            retain_pin = false;
        }

        blkno = (*opaque).hasho_nextblkno;

        /*
         * Apply deletions, advance to next page and write page if needed.
         */
        if ndeletable > 0 {
            /* No ereport(ERROR) until changes are logged */
            START_CRIT_SECTION();

            PageIndexMultiDelete(page, deletable.as_mut_ptr(), ndeletable);
            bucket_dirty = true;

            /*
             * Let us mark the page as clean if vacuum removes the DEAD tuples
             * from an index page. We do this by clearing
             * LH_PAGE_HAS_DEAD_TUPLES flag.
             */
            if !tuples_removed.is_null() && *tuples_removed > 0 as f64 && H_HAS_DEAD_TUPLES(opaque)
            {
                (*opaque).hasho_flag =
                    ((*opaque).hasho_flag as c_int & !LH_PAGE_HAS_DEAD_TUPLES) as uint16;
                clear_dead_marking = true;
            }

            MarkBufferDirty(buf);

            /* XLOG stuff */
            if RelationNeedsWAL(rel) {
                let mut xlrec = MaybeUninit::<xl_hash_delete>::uninit();
                let x = xlrec.as_mut_ptr();

                (*x).clear_dead_marking = clear_dead_marking;
                (*x).is_primary_bucket_page = buf == bucket_buf;

                XLogBeginInsert();
                XLogRegisterData(x as *const c_void, SizeOfHashDelete as uint32);

                /*
                 * bucket buffer was not changed, but still needs to be
                 * registered to ensure that we can acquire a cleanup lock on
                 * it during replay.
                 */
                if !(*x).is_primary_bucket_page {
                    let flags: uint8 =
                        (REGBUF_STANDARD | REGBUF_NO_IMAGE | REGBUF_NO_CHANGE) as uint8;

                    XLogRegisterBuffer(0, bucket_buf, flags);
                }

                XLogRegisterBuffer(1, buf, REGBUF_STANDARD as uint8);
                XLogRegisterBufData(
                    1,
                    deletable.as_ptr() as *const c_void,
                    (ndeletable as usize).wrapping_mul(size_of::<OffsetNumber>()) as uint32,
                );

                recptr = XLogInsert(RM_HASH_ID as RmgrId, XLOG_HASH_DELETE as uint8);
            } else {
                recptr = XLogGetFakeLSN(rel);
            }

            PageSetLSN(BufferGetPage(buf), recptr);

            END_CRIT_SECTION();
        }

        /* bail out if there are no more pages to scan. */
        if !BlockNumberIsValid(blkno) {
            break;
        }

        next_buf = _hash_getbuf_with_strategy(rel, blkno, HASH_WRITE, LH_OVERFLOW_PAGE, bstrategy);

        /*
         * release the lock on previous page after acquiring the lock on next
         * page
         */
        if retain_pin {
            LockBuffer(buf, BUFFER_LOCK_UNLOCK);
        } else {
            _hash_relbuf(rel, buf);
        }

        buf = next_buf;
    }

    /*
     * lock the bucket page to clear the garbage flag and squeeze the bucket.
     * if the current buffer is same as bucket buffer, then we already have
     * lock on bucket page.
     */
    if buf != bucket_buf {
        _hash_relbuf(rel, buf);
        LockBuffer(bucket_buf, BUFFER_LOCK_EXCLUSIVE);
    }

    /*
     * Clear the garbage flag from bucket after deleting the tuples that are
     * moved by split.  We purposefully clear the flag before squeeze bucket,
     * so that after restart, vacuum shouldn't again try to delete the moved
     * by split tuples.
     */
    if split_cleanup {
        let bucket_opaque: HashPageOpaque;
        let page: Page;

        page = BufferGetPage(bucket_buf);
        bucket_opaque = HashPageGetOpaque(page);

        /* No ereport(ERROR) until changes are logged */
        START_CRIT_SECTION();

        (*bucket_opaque).hasho_flag =
            ((*bucket_opaque).hasho_flag as c_int & !LH_BUCKET_NEEDS_SPLIT_CLEANUP) as uint16;
        MarkBufferDirty(bucket_buf);

        /* XLOG stuff */
        if RelationNeedsWAL(rel) {
            XLogBeginInsert();
            XLogRegisterBuffer(0, bucket_buf, REGBUF_STANDARD as uint8);

            recptr = XLogInsert(RM_HASH_ID as RmgrId, XLOG_HASH_SPLIT_CLEANUP as uint8);
        } else {
            recptr = XLogGetFakeLSN(rel);
        }

        PageSetLSN(page, recptr);

        END_CRIT_SECTION();
    }

    /*
     * If we have deleted anything, try to compact free space.  For squeezing
     * the bucket, we must have a cleanup lock, else it can impact the
     * ordering of tuples for a scan that has started before it.
     */
    if bucket_dirty && IsBufferCleanupOK(bucket_buf) {
        _hash_squeezebucket(rel, cur_bucket, bucket_blkno, bucket_buf, bstrategy);
    } else {
        LockBuffer(bucket_buf, BUFFER_LOCK_UNLOCK);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashtranslatestrategy(
    strategy: StrategyNumber,
    opfamily: Oid,
) -> CompareType {
    let _ = opfamily;
    if strategy as c_int == HTEqualStrategyNumber {
        return COMPARE_EQ;
    }
    COMPARE_INVALID
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashtranslatecmptype(
    cmptype: CompareType,
    opfamily: Oid,
) -> StrategyNumber {
    let _ = opfamily;
    if cmptype == COMPARE_EQ {
        return HTEqualStrategyNumber as StrategyNumber;
    }
    InvalidStrategy
}
