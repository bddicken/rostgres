/*-------------------------------------------------------------------------
 *
 * hashpage.rs
 *	  Hash table page management code for the Postgres hash access method
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/hash/hashpage.rs
 *
 * NOTES
 *	  Postgres hash pages look like ordinary relation pages.  The opaque
 *	  data at high addresses includes information about the page including
 *	  whether a page is an overflow page or a true bucket, the bucket
 *	  number, and the block numbers of the preceding and following pages
 *	  in the same bucket.
 *
 *	  The first page in a hash relation, page zero, is special -- it stores
 *	  information describing the hash table; it is referred to as the
 *	  "meta page." Pages one and higher store the actual data.
 *
 *	  There are also bitmap pages, which are not manipulated here;
 *	  see hashovfl.c.
 *
 * Ported from hashpage.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(_hash_getbuf(_, _, _, _));
pg_check_decl!(_hash_getbuf_with_condlock_cleanup(_, _, _));
pg_check_decl!(_hash_getinitbuf(_, _));
pg_check_decl!(_hash_initbuf(_, _, _, _, _));
pg_check_decl!(_hash_getnewbuf(_, _, _));
pg_check_decl!(_hash_getbuf_with_strategy(_, _, _, _, _));
pg_check_decl!(_hash_relbuf(_, _));
pg_check_decl!(_hash_dropbuf(_, _));
pg_check_decl!(_hash_dropscanbuf(_, _));
pg_check_decl!(_hash_init(_, _, _));
pg_check_decl!(_hash_init_metabuffer(_, _, _, _, _));
pg_check_decl!(_hash_pageinit(_, _));
pg_check_decl!(_hash_expandtable(_, _));
pg_check_decl!(_hash_finish_split(_, _, _, _, _, _, _));
pg_check_decl!(_hash_getcachedmetap(_, _, _));
pg_check_decl!(_hash_getbucketbuf_from_hashkey(_, _, _, _));

/*
 *	_hash_getbuf() -- Get a buffer by block number for read or write.
 *
 *		'access' must be HASH_READ, HASH_WRITE, or HASH_NOLOCK.
 *		'flags' is a bitwise OR of the allowed page types.
 *
 *		This must be used only to fetch pages that are expected to be valid
 *		already.  _hash_checkpage() is applied using the given flags.
 *
 *		When this routine returns, the appropriate lock is set on the
 *		requested buffer and its reference count has been incremented
 *		(ie, the buffer is "locked and pinned").
 *
 *		P_NEW is disallowed because this routine can only be used
 *		to access pages that are known to be before the filesystem EOF.
 *		Extending the index should be done with _hash_getnewbuf.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_getbuf(
    rel: Relation,
    blkno: BlockNumber,
    access: c_int,
    flags: c_int,
) -> Buffer {
    pg_func!(_hash_getbuf);
    let buf: Buffer;

    if blkno == P_NEW {
        elog!(ERROR, "hash AM does not use P_NEW");
    }

    buf = ReadBuffer(rel, blkno);

    if access != HASH_NOLOCK {
        LockBuffer(buf, access as BufferLockMode);
    }

    /* ref count and lock type are correct */

    _hash_checkpage(rel, buf, flags);

    buf
}

/*
 * _hash_getbuf_with_condlock_cleanup() -- Try to get a buffer for cleanup.
 *
 *		We read the page and try to acquire a cleanup lock.  If we get it,
 *		we return the buffer; otherwise, we return InvalidBuffer.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_getbuf_with_condlock_cleanup(
    rel: Relation,
    blkno: BlockNumber,
    flags: c_int,
) -> Buffer {
    pg_func!(_hash_getbuf_with_condlock_cleanup);
    let buf: Buffer;

    if blkno == P_NEW {
        elog!(ERROR, "hash AM does not use P_NEW");
    }

    buf = ReadBuffer(rel, blkno);

    if !ConditionalLockBufferForCleanup(buf) {
        ReleaseBuffer(buf);
        return InvalidBuffer as Buffer;
    }

    /* ref count and lock type are correct */

    _hash_checkpage(rel, buf, flags);

    buf
}

/*
 *	_hash_getinitbuf() -- Get and initialize a buffer by block number.
 *
 *		This must be used only to fetch pages that are known to be before
 *		the index's filesystem EOF, but are to be filled from scratch.
 *		_hash_pageinit() is applied automatically.  Otherwise it has
 *		effects similar to _hash_getbuf() with access = HASH_WRITE.
 *
 *		When this routine returns, a write lock is set on the
 *		requested buffer and its reference count has been incremented
 *		(ie, the buffer is "locked and pinned").
 *
 *		P_NEW is disallowed because this routine can only be used
 *		to access pages that are known to be before the filesystem EOF.
 *		Extending the index should be done with _hash_getnewbuf.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_getinitbuf(rel: Relation, blkno: BlockNumber) -> Buffer {
    pg_func!(_hash_getinitbuf);
    let buf: Buffer;

    if blkno == P_NEW {
        elog!(ERROR, "hash AM does not use P_NEW");
    }

    buf = ReadBufferExtended(rel, MAIN_FORKNUM, blkno, RBM_ZERO_AND_LOCK, null_mut());

    /* ref count and lock type are correct */

    /* initialize the page */
    _hash_pageinit(BufferGetPage(buf), BufferGetPageSize(buf));

    buf
}

/*
 *	_hash_initbuf() -- Get and initialize a buffer by bucket number.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_initbuf(
    buf: Buffer,
    max_bucket: uint32,
    num_bucket: uint32,
    flag: uint32,
    initpage: bool,
) {
    let pageopaque: HashPageOpaque;
    let page: Page;

    page = BufferGetPage(buf);

    /* initialize the page */
    if initpage {
        _hash_pageinit(page, BufferGetPageSize(buf));
    }

    pageopaque = HashPageGetOpaque(page);

    /*
     * Set hasho_prevblkno with current hashm_maxbucket. This value will be
     * used to validate cached HashMetaPageData. See
     * _hash_getbucketbuf_from_hashkey().
     */
    (*pageopaque).hasho_prevblkno = max_bucket;
    (*pageopaque).hasho_nextblkno = InvalidBlockNumber;
    (*pageopaque).hasho_bucket = num_bucket;
    (*pageopaque).hasho_flag = flag as uint16;
    (*pageopaque).hasho_page_id = HASHO_PAGE_ID as uint16;
}

/*
 *	_hash_getnewbuf() -- Get a new page at the end of the index.
 *
 *		This has the same API as _hash_getinitbuf, except that we are adding
 *		a page to the index, and hence expect the page to be past the
 *		logical EOF.  (However, we have to support the case where it isn't,
 *		since a prior try might have crashed after extending the filesystem
 *		EOF but before updating the metapage to reflect the added page.)
 *
 *		It is caller's responsibility to ensure that only one process can
 *		extend the index at a time.  In practice, this function is called
 *		only while holding write lock on the metapage, because adding a page
 *		is always associated with an update of metapage data.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_getnewbuf(
    rel: Relation,
    blkno: BlockNumber,
    forkNum: ForkNumber,
) -> Buffer {
    pg_func!(_hash_getnewbuf);
    let nblocks: BlockNumber = RelationGetNumberOfBlocksInFork(rel, forkNum);
    let buf: Buffer;

    if blkno == P_NEW {
        elog!(ERROR, "hash AM does not use P_NEW");
    }
    if blkno > nblocks {
        elog!(
            ERROR,
            "access to noncontiguous page in hash index \"%s\"",
            RelationGetRelationName(rel)
        );
    }

    /* smgr insists we explicitly extend the relation */
    if blkno == nblocks {
        buf = ExtendBufferedRel(
            BMR_REL(rel),
            forkNum,
            null_mut(),
            EB_LOCK_FIRST | EB_SKIP_EXTENSION_LOCK,
        );
        if BufferGetBlockNumber(buf) != blkno {
            elog!(
                ERROR,
                "unexpected hash relation size: %u, should be %u",
                BufferGetBlockNumber(buf),
                blkno
            );
        }
    } else {
        buf = ReadBufferExtended(rel, forkNum, blkno, RBM_ZERO_AND_LOCK, null_mut());
    }

    /* ref count and lock type are correct */

    /* initialize the page */
    _hash_pageinit(BufferGetPage(buf), BufferGetPageSize(buf));

    buf
}

/*
 *	_hash_getbuf_with_strategy() -- Get a buffer with nondefault strategy.
 *
 *		This is identical to _hash_getbuf() but also allows a buffer access
 *		strategy to be specified.  We use this for VACUUM operations.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_getbuf_with_strategy(
    rel: Relation,
    blkno: BlockNumber,
    access: c_int,
    flags: c_int,
    bstrategy: BufferAccessStrategy,
) -> Buffer {
    pg_func!(_hash_getbuf_with_strategy);
    let buf: Buffer;

    if blkno == P_NEW {
        elog!(ERROR, "hash AM does not use P_NEW");
    }

    buf = ReadBufferExtended(rel, MAIN_FORKNUM, blkno, RBM_NORMAL, bstrategy);

    if access != HASH_NOLOCK {
        LockBuffer(buf, access as BufferLockMode);
    }

    /* ref count and lock type are correct */

    _hash_checkpage(rel, buf, flags);

    buf
}

/*
 *	_hash_relbuf() -- release a locked buffer.
 *
 * Lock and pin (refcount) are both dropped.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_relbuf(rel: Relation, buf: Buffer) {
    let _ = rel;
    UnlockReleaseBuffer(buf);
}

/*
 *	_hash_dropbuf() -- release an unlocked buffer.
 *
 * This is used to unpin a buffer on which we hold no lock.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_dropbuf(rel: Relation, buf: Buffer) {
    let _ = rel;
    ReleaseBuffer(buf);
}

/*
 *	_hash_dropscanbuf() -- release buffers used in scan.
 *
 * This routine unpins the buffers used during scan on which we
 * hold no lock.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_dropscanbuf(rel: Relation, so: HashScanOpaque) {
    /* release pin we hold on primary bucket page */
    if BufferIsValid((*so).hashso_bucket_buf) && (*so).hashso_bucket_buf != (*so).currPos.buf {
        _hash_dropbuf(rel, (*so).hashso_bucket_buf);
    }
    (*so).hashso_bucket_buf = InvalidBuffer as Buffer;

    /* release pin we hold on primary bucket page  of bucket being split */
    if BufferIsValid((*so).hashso_split_bucket_buf)
        && (*so).hashso_split_bucket_buf != (*so).currPos.buf
    {
        _hash_dropbuf(rel, (*so).hashso_split_bucket_buf);
    }
    (*so).hashso_split_bucket_buf = InvalidBuffer as Buffer;

    /* release any pin we still hold */
    if BufferIsValid((*so).currPos.buf) {
        _hash_dropbuf(rel, (*so).currPos.buf);
    }
    (*so).currPos.buf = InvalidBuffer as Buffer;

    /* reset split scan */
    (*so).hashso_buc_populated = false;
    (*so).hashso_buc_split = false;
}

/*
 *	_hash_init() -- Initialize the metadata page of a hash index,
 *				the initial buckets, and the initial bitmap page.
 *
 * The initial number of buckets is dependent on num_tuples, an estimate
 * of the number of tuples to be loaded into the index initially.  The
 * chosen number of buckets is returned.
 *
 * We are fairly cavalier about locking here, since we know that no one else
 * could be accessing this index.  In particular the rule about not holding
 * multiple buffer locks is ignored.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_init(rel: Relation, num_tuples: f64, forkNum: ForkNumber) -> uint32 {
    pg_func!(_hash_init);
    let metabuf: Buffer;
    let mut buf: Buffer;
    let bitmapbuf: Buffer;
    let pg: Page;
    let metap: HashMetaPage;
    let procid: RegProcedure;
    let data_width: int32;
    let item_width: int32;
    let mut ffactor: int32;
    let num_buckets: uint32;
    let mut i: uint32;
    let use_wal: bool;

    /* safety check */
    if RelationGetNumberOfBlocksInFork(rel, forkNum) != 0 {
        elog!(
            ERROR,
            "cannot initialize non-empty hash index \"%s\"",
            RelationGetRelationName(rel)
        );
    }

    /*
     * WAL log creation of pages if the relation is persistent, or this is the
     * init fork.  Init forks for unlogged relations always need to be WAL
     * logged.
     */
    use_wal = RelationNeedsWAL(rel) || forkNum == INIT_FORKNUM;

    /*
     * Determine the target fill factor (in tuples per bucket) for this index.
     * The idea is to make the fill factor correspond to pages about as full
     * as the user-settable fillfactor parameter says.  We can compute it
     * exactly since the index datatype (i.e. uint32 hash key) is fixed-width.
     */
    data_width = size_of::<uint32>() as int32;
    item_width = (MAXALIGN(size_of::<IndexTupleData>())
        + MAXALIGN(data_width as usize)
        + size_of::<ItemIdData>()) as int32; /* include the line pointer */
    ffactor = HashGetTargetPageUsage(rel) / item_width;
    /* keep to a sane range */
    if ffactor < 10 {
        ffactor = 10;
    }

    procid = index_getprocid(rel, 1, HASHSTANDARD_PROC as uint16);

    /*
     * We initialize the metapage, the first N bucket pages, and the first
     * bitmap page in sequence, using _hash_getnewbuf to cause smgrextend()
     * calls to occur.  This ensures that the smgr level has the right idea of
     * the physical index length.
     *
     * Critical section not required, because on error the creation of the
     * whole relation will be rolled back.
     */
    metabuf = _hash_getnewbuf(rel, HASH_METAPAGE as BlockNumber, forkNum);
    _hash_init_metabuffer(metabuf, num_tuples, procid, ffactor as uint16, false);
    MarkBufferDirty(metabuf);

    pg = BufferGetPage(metabuf);
    metap = HashPageGetMeta(pg);

    /* XLOG stuff */
    if use_wal {
        let mut xlrec = MaybeUninit::<xl_hash_init_meta_page>::uninit();
        let recptr: XLogRecPtr;

        (*xlrec.as_mut_ptr()).num_tuples = num_tuples;
        (*xlrec.as_mut_ptr()).procid = (*metap).hashm_procid;
        (*xlrec.as_mut_ptr()).ffactor = (*metap).hashm_ffactor;

        XLogBeginInsert();
        XLogRegisterData(
            xlrec.as_ptr() as *const c_void,
            SizeOfHashInitMetaPage as uint32,
        );
        XLogRegisterBuffer(0, metabuf, (REGBUF_WILL_INIT | REGBUF_STANDARD) as uint8);

        recptr = XLogInsert(RM_HASH_ID as RmgrId, XLOG_HASH_INIT_META_PAGE as uint8);

        PageSetLSN(BufferGetPage(metabuf), recptr);
    }

    num_buckets = (*metap).hashm_maxbucket.wrapping_add(1);

    /*
     * Release buffer lock on the metapage while we initialize buckets.
     * Otherwise, we'll be in interrupt holdoff and the CHECK_FOR_INTERRUPTS
     * won't accomplish anything.  It's a bad idea to hold buffer locks for
     * long intervals in any case, since that can block the bgwriter.
     */
    LockBuffer(metabuf, BUFFER_LOCK_UNLOCK);

    /*
     * Initialize and WAL Log the first N buckets
     */
    i = 0;
    while i < num_buckets {
        let blkno: BlockNumber;

        /* Allow interrupts, in case N is huge */
        CHECK_FOR_INTERRUPTS();

        blkno = BUCKET_TO_BLKNO(metap, i);
        buf = _hash_getnewbuf(rel, blkno, forkNum);
        _hash_initbuf(
            buf,
            (*metap).hashm_maxbucket,
            i,
            LH_BUCKET_PAGE as uint32,
            false,
        );
        MarkBufferDirty(buf);

        if use_wal {
            log_newpage(
                &raw mut (*rel).rd_locator,
                forkNum,
                blkno,
                BufferGetPage(buf),
                true,
            );
        }
        _hash_relbuf(rel, buf);
        i += 1;
    }

    /* Now reacquire buffer lock on metapage */
    LockBuffer(metabuf, BUFFER_LOCK_EXCLUSIVE);

    /*
     * Initialize bitmap page
     */
    bitmapbuf = _hash_getnewbuf(rel, num_buckets.wrapping_add(1), forkNum);
    _hash_initbitmapbuffer(bitmapbuf, (*metap).hashm_bmsize, false);
    MarkBufferDirty(bitmapbuf);

    /* add the new bitmap page to the metapage's list of bitmaps */
    /* metapage already has a write lock */
    if (*metap).hashm_nmaps >= HASH_MAX_BITMAPS as uint32 {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "out of overflow pages in hash index \"%s\"",
                RelationGetRelationName(rel)
            )
        );
    }

    *(&raw mut (*metap).hashm_mapp)
        .cast::<BlockNumber>()
        .add((*metap).hashm_nmaps as usize) = num_buckets.wrapping_add(1);

    (*metap).hashm_nmaps = (*metap).hashm_nmaps.wrapping_add(1);
    MarkBufferDirty(metabuf);

    /* XLOG stuff */
    if use_wal {
        let mut xlrec = MaybeUninit::<xl_hash_init_bitmap_page>::uninit();
        let recptr: XLogRecPtr;

        (*xlrec.as_mut_ptr()).bmsize = (*metap).hashm_bmsize;

        XLogBeginInsert();
        XLogRegisterData(
            xlrec.as_ptr() as *const c_void,
            SizeOfHashInitBitmapPage as uint32,
        );
        XLogRegisterBuffer(0, bitmapbuf, REGBUF_WILL_INIT as uint8);

        /*
         * This is safe only because nobody else can be modifying the index at
         * this stage; it's only visible to the transaction that is creating
         * it.
         */
        XLogRegisterBuffer(1, metabuf, REGBUF_STANDARD as uint8);

        recptr = XLogInsert(RM_HASH_ID as RmgrId, XLOG_HASH_INIT_BITMAP_PAGE as uint8);

        PageSetLSN(BufferGetPage(bitmapbuf), recptr);
        PageSetLSN(BufferGetPage(metabuf), recptr);
    }

    /* all done */
    _hash_relbuf(rel, bitmapbuf);
    _hash_relbuf(rel, metabuf);

    num_buckets
}

/*
 *	_hash_init_metabuffer() -- Initialize the metadata page of a hash index.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_init_metabuffer(
    buf: Buffer,
    num_tuples: f64,
    procid: RegProcedure,
    ffactor: uint16,
    initpage: bool,
) {
    let metap: HashMetaPage;
    let pageopaque: HashPageOpaque;
    let page: Page;
    let dnumbuckets: f64;
    let num_buckets: uint32;
    let spare_index: uint32;
    let lshift: uint32;

    /*
     * Choose the number of initial bucket pages to match the fill factor
     * given the estimated number of tuples.  We round up the result to the
     * total number of buckets which has to be allocated before using its
     * hashm_spares element. However always force at least 2 bucket pages. The
     * upper limit is determined by considerations explained in
     * _hash_expandtable().
     */
    dnumbuckets = num_tuples / ffactor as f64;
    if dnumbuckets <= 2.0 {
        num_buckets = 2;
    } else if dnumbuckets >= 0x40000000 as f64 {
        num_buckets = 0x40000000;
    } else {
        /* dnumbuckets is in (2, 2^30) here, so the conversion is exact */
        num_buckets = _hash_get_totalbuckets(_hash_spareindex(dnumbuckets as uint32));
    }

    spare_index = _hash_spareindex(num_buckets);
    Assert!(spare_index < HASH_MAX_SPLITPOINTS as uint32);

    page = BufferGetPage(buf);
    if initpage {
        _hash_pageinit(page, BufferGetPageSize(buf));
    }

    pageopaque = HashPageGetOpaque(page);
    (*pageopaque).hasho_prevblkno = InvalidBlockNumber;
    (*pageopaque).hasho_nextblkno = InvalidBlockNumber;
    (*pageopaque).hasho_bucket = InvalidBucket;
    (*pageopaque).hasho_flag = LH_META_PAGE as uint16;
    (*pageopaque).hasho_page_id = HASHO_PAGE_ID as uint16;

    metap = HashPageGetMeta(page);

    (*metap).hashm_magic = HASH_MAGIC as uint32;
    (*metap).hashm_version = HASH_VERSION as uint32;
    (*metap).hashm_ntuples = 0 as f64;
    (*metap).hashm_nmaps = 0;
    (*metap).hashm_ffactor = ffactor;
    (*metap).hashm_bsize = HashGetMaxBitmapSize(page) as uint16;

    /* find largest bitmap array size that will fit in page size */
    lshift = pg_leftmost_one_pos32((*metap).hashm_bsize as uint32) as uint32;
    Assert!(lshift > 0);
    /* lshift is at most 15 (hashm_bsize is a uint16) */
    (*metap).hashm_bmsize = ((1 as c_int) << lshift) as uint16;
    (*metap).hashm_bmshift = lshift.wrapping_add(BYTE_TO_BIT as uint32) as uint16;
    Assert!(((1 as c_int) << BMPG_SHIFT(metap)) == (BMPG_MASK(metap) + 1));

    /*
     * Label the index with its primary hash support function's OID.  This is
     * pretty useless for normal operation (in fact, hashm_procid is not used
     * anywhere), but it might be handy for forensic purposes so we keep it.
     */
    (*metap).hashm_procid = procid;

    /*
     * We initialize the index with N buckets, 0 .. N-1, occupying physical
     * blocks 1 to N.  The first freespace bitmap page is in block N+1.
     */
    (*metap).hashm_maxbucket = num_buckets.wrapping_sub(1);

    /*
     * Set highmask as next immediate ((2 ^ x) - 1), which should be
     * sufficient to cover num_buckets.
     */
    (*metap).hashm_highmask = pg_nextpower2_32(num_buckets.wrapping_add(1)).wrapping_sub(1);
    (*metap).hashm_lowmask = (*metap).hashm_highmask >> 1;

    MemSet(
        (&raw mut (*metap).hashm_spares).cast::<uint32>(),
        0,
        size_of::<[uint32; HASH_MAX_SPLITPOINTS as usize]>(),
    );
    MemSet(
        (&raw mut (*metap).hashm_mapp).cast::<BlockNumber>(),
        0,
        size_of::<[BlockNumber; HASH_MAX_BITMAPS as usize]>(),
    );

    /* Set up mapping for one spare page after the initial splitpoints */
    *(&raw mut (*metap).hashm_spares)
        .cast::<uint32>()
        .add(spare_index as usize) = 1;
    (*metap).hashm_ovflpoint = spare_index;
    (*metap).hashm_firstfree = 0;

    /*
     * Set pd_lower just past the end of the metadata.  This is essential,
     * because without doing so, metadata will be lost if xlog.c compresses
     * the page.
     */
    (*(page as PageHeader)).pd_lower = (metap as *mut c_char)
        .add(size_of::<HashMetaPageData>())
        .offset_from(page as *mut c_char) as LocationIndex;
}

/*
 *	_hash_pageinit() -- Initialize a new hash index page.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_pageinit(page: Page, size: Size) {
    PageInit(page, size, size_of::<HashPageOpaqueData>());
}

/*
 * Attempt to expand the hash table by creating one new bucket.
 *
 * This will silently do nothing if we don't get cleanup lock on old or
 * new bucket.
 *
 * Complete the pending splits and remove the tuples from old bucket,
 * if there are any left over from the previous split.
 *
 * The caller must hold a pin, but no lock, on the metapage buffer.
 * The buffer is returned in the same state.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_expandtable(rel: Relation, metabuf: Buffer) {
    let mut metap: HashMetaPage;
    let mut old_bucket: Bucket;
    let mut new_bucket: Bucket;
    let spare_ndx: uint32;
    let mut start_oblkno: BlockNumber;
    let start_nblkno: BlockNumber;
    let buf_nblkno: Buffer;
    let mut buf_oblkno: Buffer;
    let mut opage: Page;
    let npage: Page;
    let mut oopaque: HashPageOpaque;
    let nopaque: HashPageOpaque;
    let mut maxbucket: uint32;
    let mut highmask: uint32;
    let mut lowmask: uint32;
    let mut metap_update_masks: bool = false;
    let mut metap_update_splitpoint: bool = false;
    let recptr: XLogRecPtr;

    'restart_expand: loop {
        /*
         * Write-lock the meta page.  It used to be necessary to acquire a
         * heavyweight lock to begin a split, but that is no longer required.
         */
        LockBuffer(metabuf, BUFFER_LOCK_EXCLUSIVE);

        _hash_checkpage(rel, metabuf, LH_META_PAGE);
        metap = HashPageGetMeta(BufferGetPage(metabuf));

        'fail: {
            /*
             * Check to see if split is still needed; someone else might have already
             * done one while we waited for the lock.
             *
             * Make sure this stays in sync with _hash_doinsert()
             */
            if (*metap).hashm_ntuples
                <= (*metap).hashm_ffactor as f64 * (*metap).hashm_maxbucket.wrapping_add(1) as f64
            {
                break 'fail;
            }

            /*
             * Can't split anymore if maxbucket has reached its maximum possible
             * value.
             *
             * Ideally we'd allow bucket numbers up to UINT_MAX-1 (no higher because
             * the calculation maxbucket+1 mustn't overflow).  Currently we restrict
             * to half that to prevent failure of pg_ceil_log2_32() and insufficient
             * space in hashm_spares[].  It's moot anyway because an index with 2^32
             * buckets would certainly overflow BlockNumber and hence
             * _hash_alloc_buckets() would fail, but if we supported buckets smaller
             * than a disk block then this would be an independent constraint.
             *
             * If you change this, see also the maximum initial number of buckets in
             * _hash_init().
             */
            if (*metap).hashm_maxbucket >= 0x7FFFFFFE as uint32 {
                break 'fail;
            }

            /*
             * Determine which bucket is to be split, and attempt to take cleanup lock
             * on the old bucket.  If we can't get the lock, give up.
             *
             * The cleanup lock protects us not only against other backends, but
             * against our own backend as well.
             *
             * The cleanup lock is mainly to protect the split from concurrent
             * inserts. See src/backend/access/hash/README, Lock Definitions for
             * further details.  Due to this locking restriction, if there is any
             * pending scan, the split will give up which is not good, but harmless.
             */
            new_bucket = (*metap).hashm_maxbucket.wrapping_add(1);

            old_bucket = new_bucket & (*metap).hashm_lowmask;

            start_oblkno = BUCKET_TO_BLKNO(metap, old_bucket);

            buf_oblkno = _hash_getbuf_with_condlock_cleanup(rel, start_oblkno, LH_BUCKET_PAGE);
            if buf_oblkno == 0 {
                break 'fail;
            }

            opage = BufferGetPage(buf_oblkno);
            oopaque = HashPageGetOpaque(opage);

            /*
             * We want to finish the split from a bucket as there is no apparent
             * benefit by not doing so and it will make the code complicated to finish
             * the split that involves multiple buckets considering the case where new
             * split also fails.  We don't need to consider the new bucket for
             * completing the split here as it is not possible that a re-split of new
             * bucket starts when there is still a pending split from old bucket.
             */
            if H_BUCKET_BEING_SPLIT(oopaque) {
                /*
                 * Copy bucket mapping info now; refer the comment in code below where
                 * we copy this information before calling _hash_splitbucket to see
                 * why this is okay.
                 */
                maxbucket = (*metap).hashm_maxbucket;
                highmask = (*metap).hashm_highmask;
                lowmask = (*metap).hashm_lowmask;

                /*
                 * Release the lock on metapage and old_bucket, before completing the
                 * split.
                 */
                LockBuffer(metabuf, BUFFER_LOCK_UNLOCK);
                LockBuffer(buf_oblkno, BUFFER_LOCK_UNLOCK);

                _hash_finish_split(
                    rel, metabuf, buf_oblkno, old_bucket, maxbucket, highmask, lowmask,
                );

                /* release the pin on old buffer and retry for expand. */
                _hash_dropbuf(rel, buf_oblkno);

                continue 'restart_expand;
            }

            /*
             * Clean the tuples remained from the previous split.  This operation
             * requires cleanup lock and we already have one on the old bucket, so
             * let's do it. We also don't want to allow further splits from the bucket
             * till the garbage of previous split is cleaned.  This has two
             * advantages; first, it helps in avoiding the bloat due to garbage and
             * second is, during cleanup of bucket, we are always sure that the
             * garbage tuples belong to most recently split bucket.  On the contrary,
             * if we allow cleanup of bucket after meta page is updated to indicate
             * the new split and before the actual split, the cleanup operation won't
             * be able to decide whether the tuple has been moved to the newly created
             * bucket and ended up deleting such tuples.
             */
            if H_NEEDS_SPLIT_CLEANUP(oopaque) {
                /*
                 * Copy bucket mapping info now; refer to the comment in code below
                 * where we copy this information before calling _hash_splitbucket to
                 * see why this is okay.
                 */
                maxbucket = (*metap).hashm_maxbucket;
                highmask = (*metap).hashm_highmask;
                lowmask = (*metap).hashm_lowmask;

                /* Release the metapage lock. */
                LockBuffer(metabuf, BUFFER_LOCK_UNLOCK);

                hashbucketcleanup(
                    rel,
                    old_bucket,
                    buf_oblkno,
                    start_oblkno,
                    null_mut(),
                    maxbucket,
                    highmask,
                    lowmask,
                    null_mut(),
                    null_mut(),
                    true,
                    None,
                    null_mut(),
                );

                _hash_dropbuf(rel, buf_oblkno);

                continue 'restart_expand;
            }

            /*
             * There shouldn't be any active scan on new bucket.
             *
             * Note: it is safe to compute the new bucket's blkno here, even though we
             * may still need to update the BUCKET_TO_BLKNO mapping.  This is because
             * the current value of hashm_spares[hashm_ovflpoint] correctly shows
             * where we are going to put a new splitpoint's worth of buckets.
             */
            start_nblkno = BUCKET_TO_BLKNO(metap, new_bucket);

            /*
             * If the split point is increasing we need to allocate a new batch of
             * bucket pages.
             */
            spare_ndx = _hash_spareindex(new_bucket.wrapping_add(1));
            if spare_ndx > (*metap).hashm_ovflpoint {
                let buckets_to_add: uint32;

                Assert!(spare_ndx == (*metap).hashm_ovflpoint.wrapping_add(1));

                /*
                 * We treat allocation of buckets as a separate WAL-logged action.
                 * Even if we fail after this operation, won't leak bucket pages;
                 * rather, the next split will consume this space. In any case, even
                 * without failure we don't use all the space in one split operation.
                 */
                buckets_to_add = _hash_get_totalbuckets(spare_ndx).wrapping_sub(new_bucket);
                if !_hash_alloc_buckets(rel, start_nblkno, buckets_to_add) {
                    /* can't split due to BlockNumber overflow */
                    _hash_relbuf(rel, buf_oblkno);
                    break 'fail;
                }
            }

            /*
             * Physically allocate the new bucket's primary page.  We want to do this
             * before changing the metapage's mapping info, in case we can't get the
             * disk space.
             *
             * XXX It doesn't make sense to call _hash_getnewbuf first, zeroing the
             * buffer, and then only afterwards check whether we have a cleanup lock.
             * However, since no scan can be accessing the buffer yet, any concurrent
             * accesses will just be from processes like the bgwriter or checkpointer
             * which don't care about its contents, so it doesn't really matter.
             */
            buf_nblkno = _hash_getnewbuf(rel, start_nblkno, MAIN_FORKNUM);
            if !IsBufferCleanupOK(buf_nblkno) {
                _hash_relbuf(rel, buf_oblkno);
                _hash_relbuf(rel, buf_nblkno);
                break 'fail;
            }

            /*
             * Since we are scribbling on the pages in the shared buffers, establish a
             * critical section.  Any failure in this next code leaves us with a big
             * problem: the metapage is effectively corrupt but could get written back
             * to disk.
             */
            START_CRIT_SECTION();

            /*
             * Okay to proceed with split.  Update the metapage bucket mapping info.
             */
            (*metap).hashm_maxbucket = new_bucket;

            if new_bucket > (*metap).hashm_highmask {
                /* Starting a new doubling */
                (*metap).hashm_lowmask = (*metap).hashm_highmask;
                (*metap).hashm_highmask = new_bucket | (*metap).hashm_lowmask;
                metap_update_masks = true;
            }

            /*
             * If the split point is increasing we need to adjust the hashm_spares[]
             * array and hashm_ovflpoint so that future overflow pages will be created
             * beyond this new batch of bucket pages.
             */
            if spare_ndx > (*metap).hashm_ovflpoint {
                let spares: *mut uint32 = (&raw mut (*metap).hashm_spares).cast::<uint32>();

                *spares.add(spare_ndx as usize) = *spares.add((*metap).hashm_ovflpoint as usize);
                (*metap).hashm_ovflpoint = spare_ndx;
                metap_update_splitpoint = true;
            }

            MarkBufferDirty(metabuf);

            /*
             * Copy bucket mapping info now; this saves re-accessing the meta page
             * inside _hash_splitbucket's inner loop.  Note that once we drop the
             * split lock, other splits could begin, so these values might be out of
             * date before _hash_splitbucket finishes.  That's okay, since all it
             * needs is to tell which of these two buckets to map hashkeys into.
             */
            maxbucket = (*metap).hashm_maxbucket;
            highmask = (*metap).hashm_highmask;
            lowmask = (*metap).hashm_lowmask;

            opage = BufferGetPage(buf_oblkno);
            oopaque = HashPageGetOpaque(opage);

            /*
             * Mark the old bucket to indicate that split is in progress.  (At
             * operation end, we will clear the split-in-progress flag.)  Also, for a
             * primary bucket page, hasho_prevblkno stores the number of buckets that
             * existed as of the last split, so we must update that value here.
             */
            (*oopaque).hasho_flag =
                ((*oopaque).hasho_flag as c_int | LH_BUCKET_BEING_SPLIT) as uint16;
            (*oopaque).hasho_prevblkno = maxbucket;

            MarkBufferDirty(buf_oblkno);

            npage = BufferGetPage(buf_nblkno);

            /*
             * initialize the new bucket's primary page and mark it to indicate that
             * split is in progress.
             */
            nopaque = HashPageGetOpaque(npage);
            (*nopaque).hasho_prevblkno = maxbucket;
            (*nopaque).hasho_nextblkno = InvalidBlockNumber;
            (*nopaque).hasho_bucket = new_bucket;
            (*nopaque).hasho_flag = (LH_BUCKET_PAGE | LH_BUCKET_BEING_POPULATED) as uint16;
            (*nopaque).hasho_page_id = HASHO_PAGE_ID as uint16;

            MarkBufferDirty(buf_nblkno);

            /* XLOG stuff */
            if RelationNeedsWAL(rel) {
                let mut xlrec = MaybeUninit::<xl_hash_split_allocate_page>::uninit();
                let x = xlrec.as_mut_ptr();

                (*x).new_bucket = maxbucket;
                (*x).old_bucket_flag = (*oopaque).hasho_flag;
                (*x).new_bucket_flag = (*nopaque).hasho_flag;
                (*x).flags = 0;

                XLogBeginInsert();

                XLogRegisterBuffer(0, buf_oblkno, REGBUF_STANDARD as uint8);
                XLogRegisterBuffer(1, buf_nblkno, REGBUF_WILL_INIT as uint8);
                XLogRegisterBuffer(2, metabuf, REGBUF_STANDARD as uint8);

                if metap_update_masks {
                    (*x).flags = ((*x).flags as c_int | XLH_SPLIT_META_UPDATE_MASKS) as uint8;
                    XLogRegisterBufData(
                        2,
                        (&raw const (*metap).hashm_lowmask) as *const c_void,
                        size_of::<uint32>() as uint32,
                    );
                    XLogRegisterBufData(
                        2,
                        (&raw const (*metap).hashm_highmask) as *const c_void,
                        size_of::<uint32>() as uint32,
                    );
                }

                if metap_update_splitpoint {
                    (*x).flags = ((*x).flags as c_int | XLH_SPLIT_META_UPDATE_SPLITPOINT) as uint8;
                    XLogRegisterBufData(
                        2,
                        (&raw const (*metap).hashm_ovflpoint) as *const c_void,
                        size_of::<uint32>() as uint32,
                    );
                    XLogRegisterBufData(
                        2,
                        (&raw const (*metap).hashm_spares)
                            .cast::<uint32>()
                            .add((*metap).hashm_ovflpoint as usize)
                            as *const c_void,
                        size_of::<uint32>() as uint32,
                    );
                }

                XLogRegisterData(x as *const c_void, SizeOfHashSplitAllocPage as uint32);

                recptr = XLogInsert(RM_HASH_ID as RmgrId, XLOG_HASH_SPLIT_ALLOCATE_PAGE as uint8);
            } else {
                recptr = XLogGetFakeLSN(rel);
            }

            PageSetLSN(BufferGetPage(buf_oblkno), recptr);
            PageSetLSN(BufferGetPage(buf_nblkno), recptr);
            PageSetLSN(BufferGetPage(metabuf), recptr);

            END_CRIT_SECTION();

            /* drop lock, but keep pin */
            LockBuffer(metabuf, BUFFER_LOCK_UNLOCK);

            /* Relocate records to the new bucket */
            _hash_splitbucket(
                rel,
                metabuf,
                old_bucket,
                new_bucket,
                buf_oblkno,
                buf_nblkno,
                null_mut(),
                maxbucket,
                highmask,
                lowmask,
            );

            /* all done, now release the pins on primary buckets. */
            _hash_dropbuf(rel, buf_oblkno);
            _hash_dropbuf(rel, buf_nblkno);

            return;
        }

        /* Here if decide not to split or fail to acquire old bucket lock */
        /* fail: */

        /* We didn't write the metapage, so just drop lock */
        LockBuffer(metabuf, BUFFER_LOCK_UNLOCK);
        return;
    }
}

/*
 * _hash_alloc_buckets -- allocate a new splitpoint's worth of bucket pages
 *
 * This does not need to initialize the new bucket pages; we'll do that as
 * each one is used by _hash_expandtable().  But we have to extend the logical
 * EOF to the end of the splitpoint; this keeps smgr's idea of the EOF in
 * sync with ours, so that we don't get complaints from smgr.
 *
 * We do this by writing a page of zeroes at the end of the splitpoint range.
 * We expect that the filesystem will ensure that the intervening pages read
 * as zeroes too.  On many filesystems this "hole" will not be allocated
 * immediately, which means that the index file may end up more fragmented
 * than if we forced it all to be allocated now; but since we don't scan
 * hash indexes sequentially anyway, that probably doesn't matter.
 *
 * XXX It's annoying that this code is executed with the metapage lock held.
 * We need to interlock against _hash_addovflpage() adding a new overflow page
 * concurrently, but it'd likely be better to use LockRelationForExtension
 * for the purpose.  OTOH, adding a splitpoint is a very infrequent operation,
 * so it may not be worth worrying about.
 *
 * Returns true if successful, or false if allocation failed due to
 * BlockNumber overflow.
 */
unsafe fn _hash_alloc_buckets(rel: Relation, firstblock: BlockNumber, nblocks: uint32) -> bool {
    let lastblock: BlockNumber;
    let mut zerobuf = MaybeUninit::<PGIOAlignedBlock>::uninit();
    let page: Page;
    let ovflopaque: HashPageOpaque;

    lastblock = firstblock.wrapping_add(nblocks).wrapping_sub(1);

    /*
     * Check for overflow in block number calculation; if so, we cannot extend
     * the index anymore.
     */
    if lastblock < firstblock || lastblock == InvalidBlockNumber {
        return false;
    }

    page = (&raw mut (*zerobuf.as_mut_ptr()).data) as Page;

    /*
     * Initialize the page.  Just zeroing the page won't work; see
     * _hash_freeovflpage for similar usage.  We take care to make the special
     * space valid for the benefit of tools such as pageinspect.
     */
    _hash_pageinit(page, BLCKSZ as Size);

    ovflopaque = HashPageGetOpaque(page);

    (*ovflopaque).hasho_prevblkno = InvalidBlockNumber;
    (*ovflopaque).hasho_nextblkno = InvalidBlockNumber;
    (*ovflopaque).hasho_bucket = InvalidBucket;
    (*ovflopaque).hasho_flag = LH_UNUSED_PAGE as uint16;
    (*ovflopaque).hasho_page_id = HASHO_PAGE_ID as uint16;

    if RelationNeedsWAL(rel) {
        log_newpage(
            &raw mut (*rel).rd_locator,
            MAIN_FORKNUM,
            lastblock,
            page,
            true,
        );
    }

    PageSetChecksum(page, lastblock);
    smgrextend(
        RelationGetSmgr(rel),
        MAIN_FORKNUM,
        lastblock,
        page as *const c_void,
        false,
    );

    true
}

/*
 * _hash_splitbucket -- split 'obucket' into 'obucket' and 'nbucket'
 *
 * This routine is used to partition the tuples between old and new bucket and
 * is used to finish the incomplete split operations.  To finish the previously
 * interrupted split operation, the caller needs to fill htab.  If htab is set,
 * then we skip the movement of tuples that exists in htab, otherwise NULL
 * value of htab indicates movement of all the tuples that belong to the new
 * bucket.
 *
 * We are splitting a bucket that consists of a base bucket page and zero
 * or more overflow (bucket chain) pages.  We must relocate tuples that
 * belong in the new bucket.
 *
 * The caller must hold cleanup locks on both buckets to ensure that
 * no one else is trying to access them (see README).
 *
 * The caller must hold a pin, but no lock, on the metapage buffer.
 * The buffer is returned in the same state.  (The metapage is only
 * touched if it becomes necessary to add or remove overflow pages.)
 *
 * Split needs to retain pin on primary bucket pages of both old and new
 * buckets till end of operation.  This is to prevent vacuum from starting
 * while a split is in progress.
 *
 * In addition, the caller must have created the new bucket's base page,
 * which is passed in buffer nbuf, pinned and write-locked.  The lock will be
 * released here and pin must be released by the caller.  (The API is set up
 * this way because we must do _hash_getnewbuf() before releasing the metapage
 * write lock.  So instead of passing the new bucket's start block number, we
 * pass an actual buffer.)
 *
 * The arrays itup_offsets and itups are written through pointers: nitups
 * stays below the number of tuples that fit on one page, which is at most
 * MaxIndexTuplesPerPage.
 */
#[allow(clippy::too_many_arguments)]
#[allow(unused_assignments)] /* the C assigns nopaque twice where it is not read */
unsafe fn _hash_splitbucket(
    rel: Relation,
    metabuf: Buffer,
    obucket: Bucket,
    nbucket: Bucket,
    mut obuf: Buffer,
    mut nbuf: Buffer,
    htab: *mut HTAB,
    maxbucket: uint32,
    highmask: uint32,
    lowmask: uint32,
) {
    let bucket_obuf: Buffer;
    let bucket_nbuf: Buffer;
    let mut opage: Page;
    let mut npage: Page;
    let mut oopaque: HashPageOpaque;
    let mut nopaque: HashPageOpaque;
    /* uninitialized in the C */
    let mut itup_offsets: [OffsetNumber; MaxIndexTuplesPerPage as usize] =
        [0; MaxIndexTuplesPerPage as usize];
    /* uninitialized in the C */
    let mut itups: [IndexTuple; MaxIndexTuplesPerPage as usize] =
        [null_mut(); MaxIndexTuplesPerPage as usize];
    let mut all_tups_size: Size = 0;
    let mut i: c_int;
    let mut nitups: uint16 = 0;
    let recptr: XLogRecPtr;

    bucket_obuf = obuf;
    opage = BufferGetPage(obuf);
    oopaque = HashPageGetOpaque(opage);

    bucket_nbuf = nbuf;
    npage = BufferGetPage(nbuf);
    nopaque = HashPageGetOpaque(npage);

    /* Copy the predicate locks from old bucket to new bucket. */
    PredicateLockPageSplit(
        rel,
        BufferGetBlockNumber(bucket_obuf),
        BufferGetBlockNumber(bucket_nbuf),
    );

    INJECTION_POINT(c"hash-split-before-relocation".as_ptr(), null_mut());

    /*
     * Partition the tuples in the old bucket between the old bucket and the
     * new bucket, advancing along the old bucket's overflow bucket chain and
     * adding overflow pages to the new bucket as needed.  Outer loop iterates
     * once per page in old bucket.
     */
    loop {
        let oblkno: BlockNumber;
        let mut ooffnum: OffsetNumber;
        let omaxoffnum: OffsetNumber;

        /* Scan each tuple in old page */
        omaxoffnum = PageGetMaxOffsetNumber(opage);
        ooffnum = FirstOffsetNumber;
        while ooffnum <= omaxoffnum {
            let itup: IndexTuple;
            let mut itemsz: Size;
            let bucket: Bucket;
            let mut found: bool = false;

            /* skip dead tuples */
            if ItemIdIsDead(PageGetItemId(opage, ooffnum)) {
                ooffnum = OffsetNumberNext(ooffnum);
                continue;
            }

            /*
             * Before inserting a tuple, probe the hash table containing TIDs
             * of tuples belonging to new bucket, if we find a match, then
             * skip that tuple, else fetch the item's hash key (conveniently
             * stored in the item) and determine which bucket it now belongs
             * in.
             */
            itup = PageGetItem(opage, PageGetItemId(opage, ooffnum)) as IndexTuple;

            if !htab.is_null() {
                let _ = hash_search(
                    htab,
                    (&raw const (*itup).t_tid) as *const c_void,
                    HASH_FIND,
                    &raw mut found,
                );
            }

            if found {
                ooffnum = OffsetNumberNext(ooffnum);
                continue;
            }

            bucket = _hash_hashkey2bucket(
                _hash_get_indextuple_hashkey(itup),
                maxbucket,
                highmask,
                lowmask,
            );

            if bucket == nbucket {
                let new_itup: IndexTuple;

                /*
                 * make a copy of index tuple as we have to scribble on it.
                 */
                new_itup = CopyIndexTuple(itup);

                /*
                 * mark the index tuple as moved by split, such tuples are
                 * skipped by scan if there is split in progress for a bucket.
                 */
                (*new_itup).t_info =
                    ((*new_itup).t_info as c_int | INDEX_MOVED_BY_SPLIT_MASK) as uint16;

                /*
                 * insert the tuple into the new bucket.  if it doesn't fit on
                 * the current page in the new bucket, we must allocate a new
                 * overflow page and place the tuple on that page instead.
                 */
                itemsz = IndexTupleSize(new_itup);
                itemsz = MAXALIGN(itemsz);

                if PageGetFreeSpaceForMultipleTuples(npage, nitups as c_int + 1)
                    < all_tups_size.wrapping_add(itemsz)
                {
                    /*
                     * Change the shared buffer state in critical section,
                     * otherwise any error could make it unrecoverable.
                     */
                    START_CRIT_SECTION();

                    _hash_pgaddmultitup(
                        rel,
                        nbuf,
                        itups.as_mut_ptr(),
                        itup_offsets.as_mut_ptr(),
                        nitups,
                    );
                    MarkBufferDirty(nbuf);
                    /* log the split operation before releasing the lock */
                    log_split_page(rel, nbuf);

                    END_CRIT_SECTION();

                    /* drop lock, but keep pin */
                    LockBuffer(nbuf, BUFFER_LOCK_UNLOCK);

                    /* be tidy */
                    i = 0;
                    while i < nitups as c_int {
                        pfree(*itups.as_ptr().add(i as usize) as *mut c_void);
                        i += 1;
                    }
                    nitups = 0;
                    all_tups_size = 0;

                    /* chain to a new overflow page */
                    nbuf = _hash_addovflpage(rel, metabuf, nbuf, nbuf == bucket_nbuf);
                    npage = BufferGetPage(nbuf);
                    nopaque = HashPageGetOpaque(npage);
                }

                *itups.as_mut_ptr().add(nitups as usize) = new_itup;
                nitups += 1;
                all_tups_size = all_tups_size.wrapping_add(itemsz);
            } else {
                /*
                 * the tuple stays on this page, so nothing to do.
                 */
                Assert!(bucket == obucket);
            }
            ooffnum = OffsetNumberNext(ooffnum);
        }

        oblkno = (*oopaque).hasho_nextblkno;

        /* retain the pin on the old primary bucket */
        if obuf == bucket_obuf {
            LockBuffer(obuf, BUFFER_LOCK_UNLOCK);
        } else {
            _hash_relbuf(rel, obuf);
        }

        /* Exit loop if no more overflow pages in old bucket */
        if !BlockNumberIsValid(oblkno) {
            /*
             * Change the shared buffer state in critical section, otherwise
             * any error could make it unrecoverable.
             */
            START_CRIT_SECTION();

            _hash_pgaddmultitup(
                rel,
                nbuf,
                itups.as_mut_ptr(),
                itup_offsets.as_mut_ptr(),
                nitups,
            );
            MarkBufferDirty(nbuf);
            /* log the split operation before releasing the lock */
            log_split_page(rel, nbuf);

            END_CRIT_SECTION();

            if nbuf == bucket_nbuf {
                LockBuffer(nbuf, BUFFER_LOCK_UNLOCK);
            } else {
                _hash_relbuf(rel, nbuf);
            }

            /* be tidy */
            i = 0;
            while i < nitups as c_int {
                pfree(*itups.as_ptr().add(i as usize) as *mut c_void);
                i += 1;
            }
            break;
        }

        /* Else, advance to next old page */
        obuf = _hash_getbuf(rel, oblkno, HASH_READ, LH_OVERFLOW_PAGE);
        opage = BufferGetPage(obuf);
        oopaque = HashPageGetOpaque(opage);
    }

    /*
     * We're at the end of the old bucket chain, so we're done partitioning
     * the tuples.  Mark the old and new buckets to indicate split is
     * finished.
     *
     * To avoid deadlocks due to locking order of buckets, first lock the old
     * bucket and then the new bucket.
     */
    LockBuffer(bucket_obuf, BUFFER_LOCK_EXCLUSIVE);
    opage = BufferGetPage(bucket_obuf);
    oopaque = HashPageGetOpaque(opage);

    LockBuffer(bucket_nbuf, BUFFER_LOCK_EXCLUSIVE);
    npage = BufferGetPage(bucket_nbuf);
    nopaque = HashPageGetOpaque(npage);

    START_CRIT_SECTION();

    (*oopaque).hasho_flag = ((*oopaque).hasho_flag as c_int & !LH_BUCKET_BEING_SPLIT) as uint16;
    (*nopaque).hasho_flag = ((*nopaque).hasho_flag as c_int & !LH_BUCKET_BEING_POPULATED) as uint16;

    /*
     * After the split is finished, mark the old bucket to indicate that it
     * contains deletable tuples.  We will clear split-cleanup flag after
     * deleting such tuples either at the end of split or at the next split
     * from old bucket or at the time of vacuum.
     */
    (*oopaque).hasho_flag =
        ((*oopaque).hasho_flag as c_int | LH_BUCKET_NEEDS_SPLIT_CLEANUP) as uint16;

    /*
     * now write the buffers, here we don't release the locks as caller is
     * responsible to release locks.
     */
    MarkBufferDirty(bucket_obuf);
    MarkBufferDirty(bucket_nbuf);

    if RelationNeedsWAL(rel) {
        let mut xlrec = MaybeUninit::<xl_hash_split_complete>::uninit();

        (*xlrec.as_mut_ptr()).old_bucket_flag = (*oopaque).hasho_flag;
        (*xlrec.as_mut_ptr()).new_bucket_flag = (*nopaque).hasho_flag;

        XLogBeginInsert();

        XLogRegisterData(
            xlrec.as_ptr() as *const c_void,
            SizeOfHashSplitComplete as uint32,
        );

        XLogRegisterBuffer(0, bucket_obuf, REGBUF_STANDARD as uint8);
        XLogRegisterBuffer(1, bucket_nbuf, REGBUF_STANDARD as uint8);

        recptr = XLogInsert(RM_HASH_ID as RmgrId, XLOG_HASH_SPLIT_COMPLETE as uint8);
    } else {
        recptr = XLogGetFakeLSN(rel);
    }

    PageSetLSN(BufferGetPage(bucket_obuf), recptr);
    PageSetLSN(BufferGetPage(bucket_nbuf), recptr);

    END_CRIT_SECTION();

    /*
     * If possible, clean up the old bucket.  We might not be able to do this
     * if someone else has a pin on it, but if not then we can go ahead.  This
     * isn't absolutely necessary, but it reduces bloat; if we don't do it
     * now, VACUUM will do it eventually, but maybe not until new overflow
     * pages have been allocated.  Note that there's no need to clean up the
     * new bucket.
     */
    if IsBufferCleanupOK(bucket_obuf) {
        LockBuffer(bucket_nbuf, BUFFER_LOCK_UNLOCK);
        hashbucketcleanup(
            rel,
            obucket,
            bucket_obuf,
            BufferGetBlockNumber(bucket_obuf),
            null_mut(),
            maxbucket,
            highmask,
            lowmask,
            null_mut(),
            null_mut(),
            true,
            None,
            null_mut(),
        );
    } else {
        LockBuffer(bucket_nbuf, BUFFER_LOCK_UNLOCK);
        LockBuffer(bucket_obuf, BUFFER_LOCK_UNLOCK);
    }
}

/*
 *	_hash_finish_split() -- Finish the previously interrupted split operation
 *
 * To complete the split operation, we form the hash table of TIDs in new
 * bucket which is then used by split operation to skip tuples that are
 * already moved before the split operation was previously interrupted.
 *
 * The caller must hold a pin, but no lock, on the metapage and old bucket's
 * primary page buffer.  The buffers are returned in the same state.  (The
 * metapage is only touched if it becomes necessary to add or remove overflow
 * pages.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_finish_split(
    rel: Relation,
    metabuf: Buffer,
    obuf: Buffer,
    obucket: Bucket,
    maxbucket: uint32,
    highmask: uint32,
    lowmask: uint32,
) {
    let mut hash_ctl = MaybeUninit::<HASHCTL>::uninit();
    let tidhtab: *mut HTAB;
    let mut bucket_nbuf: Buffer = InvalidBuffer as Buffer;
    let mut nbuf: Buffer;
    let mut npage: Page;
    let mut nblkno: BlockNumber;
    let bucket_nblkno: BlockNumber;
    let mut npageopaque: HashPageOpaque;
    let nbucket: Bucket;
    let mut found: bool = false; /* uninitialized in the C */

    /* Initialize hash tables used to track TIDs */
    (*hash_ctl.as_mut_ptr()).keysize = size_of::<ItemPointerData>();
    (*hash_ctl.as_mut_ptr()).entrysize = size_of::<ItemPointerData>();
    (*hash_ctl.as_mut_ptr()).hcxt = CurrentMemoryContext;

    tidhtab = hash_create(
        c"bucket ctids".as_ptr(),
        256, /* arbitrary initial size */
        hash_ctl.as_ptr(),
        HASH_ELEM | HASH_BLOBS | HASH_CONTEXT,
    );

    nblkno = _hash_get_newblock_from_oldbucket(rel, obucket);
    bucket_nblkno = nblkno;

    /*
     * Scan the new bucket and build hash table of TIDs
     */
    loop {
        let mut noffnum: OffsetNumber;
        let nmaxoffnum: OffsetNumber;

        nbuf = _hash_getbuf(rel, nblkno, HASH_READ, LH_BUCKET_PAGE | LH_OVERFLOW_PAGE);

        /* remember the primary bucket buffer to acquire cleanup lock on it. */
        if nblkno == bucket_nblkno {
            bucket_nbuf = nbuf;
        }

        npage = BufferGetPage(nbuf);
        npageopaque = HashPageGetOpaque(npage);

        /* Scan each tuple in new page */
        nmaxoffnum = PageGetMaxOffsetNumber(npage);
        noffnum = FirstOffsetNumber;
        while noffnum <= nmaxoffnum {
            let itup: IndexTuple;

            /* Fetch the item's TID and insert it in hash table. */
            itup = PageGetItem(npage, PageGetItemId(npage, noffnum)) as IndexTuple;

            let _ = hash_search(
                tidhtab,
                (&raw const (*itup).t_tid) as *const c_void,
                HASH_ENTER,
                &raw mut found,
            );

            Assert!(!found);
            noffnum = OffsetNumberNext(noffnum);
        }

        nblkno = (*npageopaque).hasho_nextblkno;

        /*
         * release our write lock without modifying buffer and ensure to
         * retain the pin on primary bucket.
         */
        if nbuf == bucket_nbuf {
            LockBuffer(nbuf, BUFFER_LOCK_UNLOCK);
        } else {
            _hash_relbuf(rel, nbuf);
        }

        /* Exit loop if no more overflow pages in new bucket */
        if !BlockNumberIsValid(nblkno) {
            break;
        }
    }

    /*
     * Conditionally get the cleanup lock on old and new buckets to perform
     * the split operation.  If we don't get the cleanup locks, silently give
     * up and next insertion on old bucket will try again to complete the
     * split.
     */
    if !ConditionalLockBufferForCleanup(obuf) {
        _hash_dropbuf(rel, bucket_nbuf);
        hash_destroy(tidhtab);
        return;
    }
    if !ConditionalLockBufferForCleanup(bucket_nbuf) {
        LockBuffer(obuf, BUFFER_LOCK_UNLOCK);
        _hash_dropbuf(rel, bucket_nbuf);
        hash_destroy(tidhtab);
        return;
    }

    npage = BufferGetPage(bucket_nbuf);
    npageopaque = HashPageGetOpaque(npage);
    nbucket = (*npageopaque).hasho_bucket;

    INJECTION_POINT(c"hash-finish-incomplete-split".as_ptr(), null_mut());

    _hash_splitbucket(
        rel,
        metabuf,
        obucket,
        nbucket,
        obuf,
        bucket_nbuf,
        tidhtab,
        maxbucket,
        highmask,
        lowmask,
    );

    _hash_dropbuf(rel, bucket_nbuf);
    hash_destroy(tidhtab);
}

/*
 *	log_split_page() -- Log the split operation
 *
 *	We log the split operation when the new page in new bucket gets full,
 *	so we log the entire page.
 *
 *	'buf' must be locked by the caller which is also responsible for unlocking
 *	it.
 */
unsafe fn log_split_page(rel: Relation, buf: Buffer) {
    let recptr: XLogRecPtr;

    if RelationNeedsWAL(rel) {
        XLogBeginInsert();

        XLogRegisterBuffer(0, buf, (REGBUF_FORCE_IMAGE | REGBUF_STANDARD) as uint8);

        recptr = XLogInsert(RM_HASH_ID as RmgrId, XLOG_HASH_SPLIT_PAGE as uint8);
    } else {
        recptr = XLogGetFakeLSN(rel);
    }

    PageSetLSN(BufferGetPage(buf), recptr);
}

/*
 *	_hash_getcachedmetap() -- Returns cached metapage data.
 *
 *	If metabuf is not InvalidBuffer, caller must hold a pin, but no lock, on
 *	the metapage.  If not set, we'll set it before returning if we have to
 *	refresh the cache, and return with a pin but no lock on it; caller is
 *	responsible for releasing the pin.
 *
 *	We refresh the cache if it's not initialized yet or force_refresh is true.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_getcachedmetap(
    rel: Relation,
    metabuf: *mut Buffer,
    force_refresh: bool,
) -> HashMetaPage {
    let page: Page;

    Assert!(!metabuf.is_null());
    if force_refresh || (*rel).rd_amcache.is_null() {
        let mut cache: *mut c_char = null_mut();

        /*
         * It's important that we don't set rd_amcache to an invalid value.
         * Either MemoryContextAlloc or _hash_getbuf could fail, so don't
         * install a pointer to the newly-allocated storage in the actual
         * relcache entry until both have succeeded.
         */
        if (*rel).rd_amcache.is_null() {
            cache = MemoryContextAlloc((*rel).rd_indexcxt, size_of::<HashMetaPageData>())
                as *mut c_char;
        }

        /* Read the metapage. */
        if BufferIsValid(*metabuf) {
            LockBuffer(*metabuf, BUFFER_LOCK_SHARE);
        } else {
            *metabuf = _hash_getbuf(rel, HASH_METAPAGE as BlockNumber, HASH_READ, LH_META_PAGE);
        }
        page = BufferGetPage(*metabuf);

        /* Populate the cache. */
        if (*rel).rd_amcache.is_null() {
            (*rel).rd_amcache = cache as *mut c_void;
        }
        memcpy(
            (*rel).rd_amcache,
            HashPageGetMeta(page) as *const c_void,
            size_of::<HashMetaPageData>(),
        );

        /* Release metapage lock, but keep the pin. */
        LockBuffer(*metabuf, BUFFER_LOCK_UNLOCK);
    }

    (*rel).rd_amcache as HashMetaPage
}

/*
 *	_hash_getbucketbuf_from_hashkey() -- Get the bucket's buffer for the given
 *										 hashkey.
 *
 *	Bucket pages do not move or get removed once they are allocated. This give
 *	us an opportunity to use the previously saved metapage contents to reach
 *	the target bucket buffer, instead of reading from the metapage every time.
 *	This saves one buffer access every time we want to reach the target bucket
 *	buffer, which is very helpful savings in bufmgr traffic and contention.
 *
 *	The access type parameter (HASH_READ or HASH_WRITE) indicates whether the
 *	bucket buffer has to be locked for reading or writing.
 *
 *	The out parameter cachedmetap is set with metapage contents used for
 *	hashkey to bucket buffer mapping. Some callers need this info to reach the
 *	old bucket in case of bucket split, see _hash_doinsert().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_getbucketbuf_from_hashkey(
    rel: Relation,
    hashkey: uint32,
    access: c_int,
    cachedmetap: *mut HashMetaPage,
) -> Buffer {
    let mut metap: HashMetaPage;
    let mut buf: Buffer;
    let mut metabuf: Buffer = InvalidBuffer as Buffer;
    let mut page: Page;
    let mut bucket: Bucket;
    let mut blkno: BlockNumber;
    let mut opaque: HashPageOpaque;

    /* We read from target bucket buffer, hence locking is must. */
    Assert!(access == HASH_READ || access == HASH_WRITE);

    metap = _hash_getcachedmetap(rel, &raw mut metabuf, false);
    Assert!(!metap.is_null());

    /*
     * Loop until we get a lock on the correct target bucket.
     */
    loop {
        /*
         * Compute the target bucket number, and convert to block number.
         */
        bucket = _hash_hashkey2bucket(
            hashkey,
            (*metap).hashm_maxbucket,
            (*metap).hashm_highmask,
            (*metap).hashm_lowmask,
        );

        blkno = BUCKET_TO_BLKNO(metap, bucket);

        /* Fetch the primary bucket page for the bucket */
        buf = _hash_getbuf(rel, blkno, access, LH_BUCKET_PAGE);
        page = BufferGetPage(buf);
        opaque = HashPageGetOpaque(page);
        Assert!((*opaque).hasho_bucket == bucket);
        Assert!((*opaque).hasho_prevblkno != InvalidBlockNumber);

        /*
         * If this bucket hasn't been split, we're done.
         */
        if (*opaque).hasho_prevblkno <= (*metap).hashm_maxbucket {
            break;
        }

        /* Drop lock on this buffer, update cached metapage, and retry. */
        _hash_relbuf(rel, buf);
        metap = _hash_getcachedmetap(rel, &raw mut metabuf, true);
        Assert!(!metap.is_null());
    }

    if BufferIsValid(metabuf) {
        _hash_dropbuf(rel, metabuf);
    }

    if !cachedmetap.is_null() {
        *cachedmetap = metap;
    }

    buf
}
