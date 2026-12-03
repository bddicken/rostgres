/*-------------------------------------------------------------------------
 *
 * hash_xlog.rs
 *	  WAL replay logic for hash index.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/access/hash/hash_xlog.rs
 *
 * Ported from hash_xlog.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(hash_redo(_));
pg_check_decl!(hash_mask(_, _));

/* hashm_spares[i] and hashm_mapp[i], through a pointer as the C reads them */
#[inline(always)]
unsafe fn spares(metap: HashMetaPage) -> *mut uint32 {
    (&raw mut (*metap).hashm_spares).cast::<uint32>()
}

#[inline(always)]
unsafe fn mapp(metap: HashMetaPage) -> *mut BlockNumber {
    (&raw mut (*metap).hashm_mapp).cast::<BlockNumber>()
}

/*
 * replay a hash index meta page
 */
unsafe fn hash_xlog_init_meta_page(record: *mut XLogReaderState) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let page: Page;
    let metabuf: Buffer;

    let xlrec: *mut xl_hash_init_meta_page = XLogRecGetData(record) as *mut xl_hash_init_meta_page;

    /* create the index' metapage */
    metabuf = XLogInitBufferForRedo(record, 0);
    Assert!(BufferIsValid(metabuf));
    _hash_init_metabuffer(
        metabuf,
        (*xlrec).num_tuples,
        (*xlrec).procid,
        (*xlrec).ffactor,
        true,
    );
    page = BufferGetPage(metabuf);
    PageSetLSN(page, lsn);
    MarkBufferDirty(metabuf);
    XLogFlushBufferForRedoIfInit(record, 0, metabuf);

    /* all done */
    UnlockReleaseBuffer(metabuf);
}

/*
 * replay a hash index bitmap page
 */
unsafe fn hash_xlog_init_bitmap_page(record: *mut XLogReaderState) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let bitmapbuf: Buffer;
    let mut metabuf: Buffer = 0; /* uninitialized in the C */
    let page: Page;
    let metap: HashMetaPage;
    let num_buckets: uint32;

    let xlrec: *mut xl_hash_init_bitmap_page =
        XLogRecGetData(record) as *mut xl_hash_init_bitmap_page;

    /*
     * Initialize bitmap page
     */
    bitmapbuf = XLogInitBufferForRedo(record, 0);
    _hash_initbitmapbuffer(bitmapbuf, (*xlrec).bmsize, true);
    PageSetLSN(BufferGetPage(bitmapbuf), lsn);
    MarkBufferDirty(bitmapbuf);
    XLogFlushBufferForRedoIfInit(record, 0, bitmapbuf);
    UnlockReleaseBuffer(bitmapbuf);

    /* add the new bitmap page to the metapage's list of bitmaps */
    if XLogReadBufferForRedo(record, 1, &raw mut metabuf) == BLK_NEEDS_REDO {
        /*
         * Note: in normal operation, we'd update the metapage while still
         * holding lock on the bitmap page.  But during replay it's not
         * necessary to hold that lock, since nobody can see it yet; the
         * creating transaction hasn't yet committed.
         */
        page = BufferGetPage(metabuf);
        metap = HashPageGetMeta(page);

        num_buckets = (*metap).hashm_maxbucket.wrapping_add(1);
        *mapp(metap).add((*metap).hashm_nmaps as usize) = num_buckets.wrapping_add(1);
        (*metap).hashm_nmaps = (*metap).hashm_nmaps.wrapping_add(1);

        PageSetLSN(page, lsn);
        MarkBufferDirty(metabuf);
        XLogFlushBufferForRedoIfInit(record, 1, metabuf);
    }
    if BufferIsValid(metabuf) {
        UnlockReleaseBuffer(metabuf);
    }
}

/*
 * replay a hash index insert without split
 */
unsafe fn hash_xlog_insert(record: *mut XLogReaderState) {
    pg_func!(hash_xlog_insert);
    let metap: HashMetaPage;
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xlrec: *mut xl_hash_insert = XLogRecGetData(record) as *mut xl_hash_insert;
    let mut buffer: Buffer = 0; /* uninitialized in the C */
    let mut page: Page;

    if XLogReadBufferForRedo(record, 0, &raw mut buffer) == BLK_NEEDS_REDO {
        let mut datalen: Size = 0;
        let datapos: *mut c_char = XLogRecGetBlockData(record, 0, &raw mut datalen);

        page = BufferGetPage(buffer);

        if PageAddItem(page, datapos, datalen, (*xlrec).offnum, false, false) == InvalidOffsetNumber
        {
            elog!(PANIC, "hash_xlog_insert: failed to add item");
        }

        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }

    if XLogReadBufferForRedo(record, 1, &raw mut buffer) == BLK_NEEDS_REDO {
        /*
         * Note: in normal operation, we'd update the metapage while still
         * holding lock on the page we inserted into.  But during replay it's
         * not necessary to hold that lock, since no other index updates can
         * be happening concurrently.
         */
        page = BufferGetPage(buffer);
        metap = HashPageGetMeta(page);
        (*metap).hashm_ntuples += 1.0;

        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }
}

/*
 * replay addition of overflow page for hash index
 */
unsafe fn hash_xlog_add_ovfl_page(record: *mut XLogReaderState) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xlrec: *mut xl_hash_add_ovfl_page = XLogRecGetData(record) as *mut xl_hash_add_ovfl_page;
    let mut leftbuf: Buffer = 0; /* uninitialized in the C */
    let ovflbuf: Buffer;
    let mut metabuf: Buffer = 0; /* uninitialized in the C */
    let mut leftblk: BlockNumber = 0; /* uninitialized in the C */
    let mut rightblk: BlockNumber = 0; /* uninitialized in the C */
    let mut newmapblk: BlockNumber = InvalidBlockNumber;
    let ovflpage: Page;
    let ovflopaque: HashPageOpaque;
    let num_bucket: *mut uint32;
    let mut data: *mut c_char;
    let mut datalen: Size = 0; /* PG_USED_FOR_ASSERTS_ONLY; uninitialized in the C */
    let mut new_bmpage: bool = false;

    XLogRecGetBlockTag(record, 0, null_mut(), null_mut(), &raw mut rightblk);
    XLogRecGetBlockTag(record, 1, null_mut(), null_mut(), &raw mut leftblk);

    ovflbuf = XLogInitBufferForRedo(record, 0);
    Assert!(BufferIsValid(ovflbuf));

    data = XLogRecGetBlockData(record, 0, &raw mut datalen);
    num_bucket = data as *mut uint32;
    Assert!(datalen == size_of::<uint32>());
    _hash_initbuf(
        ovflbuf,
        InvalidBlockNumber,
        *num_bucket,
        LH_OVERFLOW_PAGE as uint32,
        true,
    );
    /* update backlink */
    ovflpage = BufferGetPage(ovflbuf);
    ovflopaque = HashPageGetOpaque(ovflpage);
    (*ovflopaque).hasho_prevblkno = leftblk;

    PageSetLSN(ovflpage, lsn);
    MarkBufferDirty(ovflbuf);

    if XLogReadBufferForRedo(record, 1, &raw mut leftbuf) == BLK_NEEDS_REDO {
        let leftpage: Page;
        let leftopaque: HashPageOpaque;

        leftpage = BufferGetPage(leftbuf);
        leftopaque = HashPageGetOpaque(leftpage);
        (*leftopaque).hasho_nextblkno = rightblk;

        PageSetLSN(leftpage, lsn);
        MarkBufferDirty(leftbuf);
    }

    if BufferIsValid(leftbuf) {
        UnlockReleaseBuffer(leftbuf);
    }
    UnlockReleaseBuffer(ovflbuf);

    /*
     * Note: in normal operation, we'd update the bitmap and meta page while
     * still holding lock on the overflow pages.  But during replay it's not
     * necessary to hold those locks, since no other index updates can be
     * happening concurrently.
     */
    if XLogRecHasBlockRef(record, 2) {
        let mut mapbuffer: Buffer = 0; /* uninitialized in the C */

        if XLogReadBufferForRedo(record, 2, &raw mut mapbuffer) == BLK_NEEDS_REDO {
            let mappage: Page = BufferGetPage(mapbuffer);
            #[allow(unused_assignments)] /* the C's initializer, overwritten at once */
            let mut freep: *mut uint32 = null_mut();
            let bitmap_page_bit: *mut uint32;

            freep = HashPageGetBitmap(mappage);

            data = XLogRecGetBlockData(record, 2, &raw mut datalen);
            bitmap_page_bit = data as *mut uint32;

            SETBIT(freep, *bitmap_page_bit);

            PageSetLSN(mappage, lsn);
            MarkBufferDirty(mapbuffer);
        }
        if BufferIsValid(mapbuffer) {
            UnlockReleaseBuffer(mapbuffer);
        }
    }

    if XLogRecHasBlockRef(record, 3) {
        let newmapbuf: Buffer;

        newmapbuf = XLogInitBufferForRedo(record, 3);

        _hash_initbitmapbuffer(newmapbuf, (*xlrec).bmsize, true);

        new_bmpage = true;
        newmapblk = BufferGetBlockNumber(newmapbuf);

        MarkBufferDirty(newmapbuf);
        PageSetLSN(BufferGetPage(newmapbuf), lsn);

        UnlockReleaseBuffer(newmapbuf);
    }

    if XLogReadBufferForRedo(record, 4, &raw mut metabuf) == BLK_NEEDS_REDO {
        let metap: HashMetaPage;
        let page: Page;
        let firstfree_ovflpage: *mut uint32;

        data = XLogRecGetBlockData(record, 4, &raw mut datalen);
        firstfree_ovflpage = data as *mut uint32;

        page = BufferGetPage(metabuf);
        metap = HashPageGetMeta(page);
        (*metap).hashm_firstfree = *firstfree_ovflpage;

        if !(*xlrec).bmpage_found {
            let sp = spares(metap).add((*metap).hashm_ovflpoint as usize);
            *sp = (*sp).wrapping_add(1);

            if new_bmpage {
                Assert!(BlockNumberIsValid(newmapblk));

                *mapp(metap).add((*metap).hashm_nmaps as usize) = newmapblk;
                (*metap).hashm_nmaps = (*metap).hashm_nmaps.wrapping_add(1);
                let sp = spares(metap).add((*metap).hashm_ovflpoint as usize);
                *sp = (*sp).wrapping_add(1);
            }
        }

        PageSetLSN(page, lsn);
        MarkBufferDirty(metabuf);
    }
    if BufferIsValid(metabuf) {
        UnlockReleaseBuffer(metabuf);
    }
}

/*
 * replay allocation of page for split operation
 */
unsafe fn hash_xlog_split_allocate_page(record: *mut XLogReaderState) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xlrec: *mut xl_hash_split_allocate_page =
        XLogRecGetData(record) as *mut xl_hash_split_allocate_page;
    let mut oldbuf: Buffer = 0; /* uninitialized in the C */
    let mut newbuf: Buffer = 0; /* uninitialized in the C */
    let mut metabuf: Buffer = 0; /* uninitialized in the C */
    let action: XLogRedoAction;

    /*
     * To be consistent with normal operation, here we take cleanup locks on
     * both the old and new buckets even though there can't be any concurrent
     * inserts.
     */

    /* replay the record for old bucket */
    action = XLogReadBufferForRedoExtended(record, 0, RBM_NORMAL, true, &raw mut oldbuf);

    /*
     * Note that we still update the page even if it was restored from a full
     * page image, because the special space is not included in the image.
     */
    if action == BLK_NEEDS_REDO || action == BLK_RESTORED {
        let oldpage: Page;
        let oldopaque: HashPageOpaque;

        oldpage = BufferGetPage(oldbuf);
        oldopaque = HashPageGetOpaque(oldpage);

        (*oldopaque).hasho_flag = (*xlrec).old_bucket_flag;
        (*oldopaque).hasho_prevblkno = (*xlrec).new_bucket;

        PageSetLSN(oldpage, lsn);
        MarkBufferDirty(oldbuf);
    }

    /* replay the record for new bucket */
    XLogReadBufferForRedoExtended(record, 1, RBM_ZERO_AND_CLEANUP_LOCK, true, &raw mut newbuf);
    _hash_initbuf(
        newbuf,
        (*xlrec).new_bucket,
        (*xlrec).new_bucket,
        (*xlrec).new_bucket_flag as uint32,
        true,
    );
    MarkBufferDirty(newbuf);
    PageSetLSN(BufferGetPage(newbuf), lsn);

    /*
     * We can release the lock on old bucket early as well but doing here to
     * consistent with normal operation.
     */
    if BufferIsValid(oldbuf) {
        UnlockReleaseBuffer(oldbuf);
    }
    if BufferIsValid(newbuf) {
        UnlockReleaseBuffer(newbuf);
    }

    /*
     * Note: in normal operation, we'd update the meta page while still
     * holding lock on the old and new bucket pages.  But during replay it's
     * not necessary to hold those locks, since no other bucket splits can be
     * happening concurrently.
     */

    /* replay the record for metapage changes */
    if XLogReadBufferForRedo(record, 2, &raw mut metabuf) == BLK_NEEDS_REDO {
        let page: Page;
        let metap: HashMetaPage;
        let mut datalen: Size = 0; /* uninitialized in the C */
        let data: *mut c_char;
        let uidata: *mut uint32;
        let mut uidatacount: c_int;

        page = BufferGetPage(metabuf);
        metap = HashPageGetMeta(page);
        (*metap).hashm_maxbucket = (*xlrec).new_bucket;

        data = XLogRecGetBlockData(record, 2, &raw mut datalen);

        /*
         * This cast is ok because XLogRecGetBlockData() returns a MAXALIGNed
         * buffer.
         */
        uidata = data as *mut uint32;
        uidatacount = 0;

        if ((*xlrec).flags as c_int & XLH_SPLIT_META_UPDATE_MASKS) != 0 {
            let lowmask: uint32 = *uidata.offset(uidatacount as isize);
            uidatacount += 1;
            let highmask: uint32 = *uidata.offset(uidatacount as isize);
            uidatacount += 1;

            /* update metapage */
            (*metap).hashm_lowmask = lowmask;
            (*metap).hashm_highmask = highmask;
        }

        if ((*xlrec).flags as c_int & XLH_SPLIT_META_UPDATE_SPLITPOINT) != 0 {
            let ovflpoint: uint32 = *uidata.offset(uidatacount as isize);
            uidatacount += 1;
            let ovflpages: uint32 = *uidata.offset(uidatacount as isize);
            uidatacount += 1;
            let _ = uidatacount;

            /* update metapage */
            (*metap).hashm_ovflpoint = ovflpoint;
            *spares(metap).add(ovflpoint as usize) = ovflpages;
        }

        MarkBufferDirty(metabuf);
        PageSetLSN(BufferGetPage(metabuf), lsn);
    }

    if BufferIsValid(metabuf) {
        UnlockReleaseBuffer(metabuf);
    }
}

/*
 * replay of split operation
 */
unsafe fn hash_xlog_split_page(record: *mut XLogReaderState) {
    pg_func!(hash_xlog_split_page);
    let mut buf: Buffer = 0; /* uninitialized in the C */

    if XLogReadBufferForRedo(record, 0, &raw mut buf) != BLK_RESTORED {
        elog!(ERROR, "Hash split record did not contain a full-page image");
    }

    UnlockReleaseBuffer(buf);
}

/*
 * replay completion of split operation
 */
unsafe fn hash_xlog_split_complete(record: *mut XLogReaderState) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xlrec: *mut xl_hash_split_complete = XLogRecGetData(record) as *mut xl_hash_split_complete;
    let mut oldbuf: Buffer = 0; /* uninitialized in the C */
    let mut newbuf: Buffer = 0; /* uninitialized in the C */
    let mut action: XLogRedoAction;

    /* replay the record for old bucket */
    action = XLogReadBufferForRedo(record, 0, &raw mut oldbuf);

    /*
     * Note that we still update the page even if it was restored from a full
     * page image, because the bucket flag is not included in the image.
     */
    if action == BLK_NEEDS_REDO || action == BLK_RESTORED {
        let oldpage: Page;
        let oldopaque: HashPageOpaque;

        oldpage = BufferGetPage(oldbuf);
        oldopaque = HashPageGetOpaque(oldpage);

        (*oldopaque).hasho_flag = (*xlrec).old_bucket_flag;

        PageSetLSN(oldpage, lsn);
        MarkBufferDirty(oldbuf);
    }
    if BufferIsValid(oldbuf) {
        UnlockReleaseBuffer(oldbuf);
    }

    /* replay the record for new bucket */
    action = XLogReadBufferForRedo(record, 1, &raw mut newbuf);

    /*
     * Note that we still update the page even if it was restored from a full
     * page image, because the bucket flag is not included in the image.
     */
    if action == BLK_NEEDS_REDO || action == BLK_RESTORED {
        let newpage: Page;
        let nopaque: HashPageOpaque;

        newpage = BufferGetPage(newbuf);
        nopaque = HashPageGetOpaque(newpage);

        (*nopaque).hasho_flag = (*xlrec).new_bucket_flag;

        PageSetLSN(newpage, lsn);
        MarkBufferDirty(newbuf);
    }
    if BufferIsValid(newbuf) {
        UnlockReleaseBuffer(newbuf);
    }
}

/*
 * replay move of page contents for squeeze operation of hash index
 */
unsafe fn hash_xlog_move_page_contents(record: *mut XLogReaderState) {
    pg_func!(hash_xlog_move_page_contents);
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xldata: *mut xl_hash_move_page_contents =
        XLogRecGetData(record) as *mut xl_hash_move_page_contents;
    let mut bucketbuf: Buffer = InvalidBuffer as Buffer;
    let mut writebuf: Buffer = InvalidBuffer as Buffer;
    let mut deletebuf: Buffer = InvalidBuffer as Buffer;
    let action: XLogRedoAction;

    /*
     * Ensure we have a cleanup lock on primary bucket page before we start
     * with the actual replay operation.  This is to ensure that neither a
     * scan can start nor a scan can be already-in-progress during the replay
     * of this operation.  If we allow scans during this operation, then they
     * can miss some records or show the same record multiple times.
     */
    if (*xldata).is_prim_bucket_same_wrt {
        action = XLogReadBufferForRedoExtended(record, 1, RBM_NORMAL, true, &raw mut writebuf);
    } else {
        /*
         * we don't care for return value as the purpose of reading bucketbuf
         * is to ensure a cleanup lock on primary bucket page.
         */
        let _ = XLogReadBufferForRedoExtended(record, 0, RBM_NORMAL, true, &raw mut bucketbuf);

        action = XLogReadBufferForRedo(record, 1, &raw mut writebuf);
    }

    /* replay the record for adding entries in overflow buffer */
    if action == BLK_NEEDS_REDO {
        let writepage: Page;
        let begin: *mut c_char;
        let mut data: *mut c_char;
        let mut datalen: Size = 0; /* uninitialized in the C */
        let mut ninserted: uint16 = 0;

        data = XLogRecGetBlockData(record, 1, &raw mut datalen);
        begin = data;

        writepage = BufferGetPage(writebuf);

        if (*xldata).ntups > 0 {
            let towrite: *mut OffsetNumber = data as *mut OffsetNumber;

            data = data.add(size_of::<OffsetNumber>() * (*xldata).ntups as usize);

            while (data.offset_from(begin) as Size) < datalen {
                let itup: IndexTuple = data as IndexTuple;
                let mut itemsz: Size;
                let l: OffsetNumber;

                itemsz = IndexTupleSize(itup);
                itemsz = MAXALIGN(itemsz);

                data = data.add(itemsz);

                l = PageAddItem(
                    writepage,
                    itup,
                    itemsz,
                    *towrite.add(ninserted as usize),
                    false,
                    false,
                );
                if l == InvalidOffsetNumber {
                    elog!(
                        ERROR,
                        "hash_xlog_move_page_contents: failed to add item to hash index page, size %zu bytes",
                        itemsz
                    );
                }

                ninserted = ninserted.wrapping_add(1);
            }
        }

        /*
         * number of tuples inserted must be same as requested in REDO record.
         */
        Assert!(ninserted == (*xldata).ntups);

        PageSetLSN(writepage, lsn);
        MarkBufferDirty(writebuf);
    }

    /* replay the record for deleting entries from overflow buffer */
    if XLogReadBufferForRedo(record, 2, &raw mut deletebuf) == BLK_NEEDS_REDO {
        let page: Page;
        let ptr: *mut c_char;
        let mut len: Size = 0; /* uninitialized in the C */

        ptr = XLogRecGetBlockData(record, 2, &raw mut len);

        page = BufferGetPage(deletebuf);

        if len > 0 {
            let unused: *mut OffsetNumber;
            let unend: *mut OffsetNumber;

            unused = ptr as *mut OffsetNumber;
            unend = ptr.add(len) as *mut OffsetNumber;

            if unend.offset_from(unused) > 0 {
                PageIndexMultiDelete(page, unused, unend.offset_from(unused) as c_int);
            }
        }

        PageSetLSN(page, lsn);
        MarkBufferDirty(deletebuf);
    }

    /*
     * Replay is complete, now we can release the buffers. We release locks at
     * end of replay operation to ensure that we hold lock on primary bucket
     * page till end of operation.  We can optimize by releasing the lock on
     * write buffer as soon as the operation for same is complete, if it is
     * not same as primary bucket page, but that doesn't seem to be worth
     * complicating the code.
     */
    if BufferIsValid(deletebuf) {
        UnlockReleaseBuffer(deletebuf);
    }

    if BufferIsValid(writebuf) {
        UnlockReleaseBuffer(writebuf);
    }

    if BufferIsValid(bucketbuf) {
        UnlockReleaseBuffer(bucketbuf);
    }
}

/*
 * replay squeeze page operation of hash index
 */
unsafe fn hash_xlog_squeeze_page(record: *mut XLogReaderState) {
    pg_func!(hash_xlog_squeeze_page);
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xldata: *mut xl_hash_squeeze_page = XLogRecGetData(record) as *mut xl_hash_squeeze_page;
    let mut bucketbuf: Buffer = InvalidBuffer as Buffer;
    let mut writebuf: Buffer = InvalidBuffer as Buffer;
    let mut ovflbuf: Buffer = 0; /* uninitialized in the C */
    let mut prevbuf: Buffer = InvalidBuffer as Buffer;
    let mut mapbuf: Buffer = 0; /* uninitialized in the C */
    let action: XLogRedoAction;

    /*
     * Ensure we have a cleanup lock on primary bucket page before we start
     * with the actual replay operation.  This is to ensure that neither a
     * scan can start nor a scan can be already-in-progress during the replay
     * of this operation.  If we allow scans during this operation, then they
     * can miss some records or show the same record multiple times.
     */
    if (*xldata).is_prim_bucket_same_wrt {
        action = XLogReadBufferForRedoExtended(record, 1, RBM_NORMAL, true, &raw mut writebuf);
    } else {
        /*
         * we don't care for return value as the purpose of reading bucketbuf
         * is to ensure a cleanup lock on primary bucket page.
         */
        let _ = XLogReadBufferForRedoExtended(record, 0, RBM_NORMAL, true, &raw mut bucketbuf);

        if (*xldata).ntups > 0 || (*xldata).is_prev_bucket_same_wrt {
            action = XLogReadBufferForRedo(record, 1, &raw mut writebuf);
        } else {
            action = BLK_NOTFOUND;
        }
    }

    /* replay the record for adding entries in overflow buffer */
    if action == BLK_NEEDS_REDO {
        let writepage: Page;
        let begin: *mut c_char;
        let mut data: *mut c_char;
        let mut datalen: Size = 0; /* uninitialized in the C */
        let mut ninserted: uint16 = 0;
        let mut mod_wbuf: bool = false;

        data = XLogRecGetBlockData(record, 1, &raw mut datalen);
        begin = data;

        writepage = BufferGetPage(writebuf);

        if (*xldata).ntups > 0 {
            let towrite: *mut OffsetNumber = data as *mut OffsetNumber;

            data = data.add(size_of::<OffsetNumber>() * (*xldata).ntups as usize);

            while (data.offset_from(begin) as Size) < datalen {
                let itup: IndexTuple = data as IndexTuple;
                let mut itemsz: Size;
                let l: OffsetNumber;

                itemsz = IndexTupleSize(itup);
                itemsz = MAXALIGN(itemsz);

                data = data.add(itemsz);

                l = PageAddItem(
                    writepage,
                    itup,
                    itemsz,
                    *towrite.add(ninserted as usize),
                    false,
                    false,
                );
                if l == InvalidOffsetNumber {
                    elog!(
                        ERROR,
                        "hash_xlog_squeeze_page: failed to add item to hash index page, size %zu bytes",
                        itemsz
                    );
                }

                ninserted = ninserted.wrapping_add(1);
            }

            mod_wbuf = true;
        } else {
            /*
             * Ensure that the required flags are set when there are no
             * tuples.  See _hash_freeovflpage().
             */
            Assert!((*xldata).is_prim_bucket_same_wrt || (*xldata).is_prev_bucket_same_wrt);
        }

        /*
         * number of tuples inserted must be same as requested in REDO record.
         */
        Assert!(ninserted == (*xldata).ntups);

        /*
         * if the page on which are adding tuples is a page previous to freed
         * overflow page, then update its nextblkno.
         */
        if (*xldata).is_prev_bucket_same_wrt {
            let writeopaque: HashPageOpaque = HashPageGetOpaque(writepage);

            (*writeopaque).hasho_nextblkno = (*xldata).nextblkno;
            mod_wbuf = true;
        }

        /* Set LSN and mark writebuf dirty iff it is modified */
        if mod_wbuf {
            PageSetLSN(writepage, lsn);
            MarkBufferDirty(writebuf);
        }
    }

    /* replay the record for initializing overflow buffer */
    if XLogReadBufferForRedo(record, 2, &raw mut ovflbuf) == BLK_NEEDS_REDO {
        let ovflpage: Page;
        let ovflopaque: HashPageOpaque;

        ovflpage = BufferGetPage(ovflbuf);

        _hash_pageinit(ovflpage, BufferGetPageSize(ovflbuf));

        ovflopaque = HashPageGetOpaque(ovflpage);

        (*ovflopaque).hasho_prevblkno = InvalidBlockNumber;
        (*ovflopaque).hasho_nextblkno = InvalidBlockNumber;
        (*ovflopaque).hasho_bucket = InvalidBucket;
        (*ovflopaque).hasho_flag = LH_UNUSED_PAGE as uint16;
        (*ovflopaque).hasho_page_id = HASHO_PAGE_ID as uint16;

        PageSetLSN(ovflpage, lsn);
        MarkBufferDirty(ovflbuf);
    }
    if BufferIsValid(ovflbuf) {
        UnlockReleaseBuffer(ovflbuf);
    }

    /* replay the record for page previous to the freed overflow page */
    if !(*xldata).is_prev_bucket_same_wrt
        && XLogReadBufferForRedo(record, 3, &raw mut prevbuf) == BLK_NEEDS_REDO
    {
        let prevpage: Page = BufferGetPage(prevbuf);
        let prevopaque: HashPageOpaque = HashPageGetOpaque(prevpage);

        (*prevopaque).hasho_nextblkno = (*xldata).nextblkno;

        PageSetLSN(prevpage, lsn);
        MarkBufferDirty(prevbuf);
    }
    if BufferIsValid(prevbuf) {
        UnlockReleaseBuffer(prevbuf);
    }

    /* replay the record for page next to the freed overflow page */
    if XLogRecHasBlockRef(record, 4) {
        let mut nextbuf: Buffer = 0; /* uninitialized in the C */

        if XLogReadBufferForRedo(record, 4, &raw mut nextbuf) == BLK_NEEDS_REDO {
            let nextpage: Page = BufferGetPage(nextbuf);
            let nextopaque: HashPageOpaque = HashPageGetOpaque(nextpage);

            (*nextopaque).hasho_prevblkno = (*xldata).prevblkno;

            PageSetLSN(nextpage, lsn);
            MarkBufferDirty(nextbuf);
        }
        if BufferIsValid(nextbuf) {
            UnlockReleaseBuffer(nextbuf);
        }
    }

    if BufferIsValid(writebuf) {
        UnlockReleaseBuffer(writebuf);
    }

    if BufferIsValid(bucketbuf) {
        UnlockReleaseBuffer(bucketbuf);
    }

    /*
     * Note: in normal operation, we'd update the bitmap and meta page while
     * still holding lock on the primary bucket page and overflow pages.  But
     * during replay it's not necessary to hold those locks, since no other
     * index updates can be happening concurrently.
     */
    /* replay the record for bitmap page */
    if XLogReadBufferForRedo(record, 5, &raw mut mapbuf) == BLK_NEEDS_REDO {
        let mappage: Page = BufferGetPage(mapbuf);
        #[allow(unused_assignments)] /* the C's initializer, overwritten at once */
        let mut freep: *mut uint32 = null_mut();
        let data: *mut c_char;
        let bitmap_page_bit: *mut uint32;
        let mut datalen: Size = 0; /* uninitialized in the C */

        freep = HashPageGetBitmap(mappage);

        data = XLogRecGetBlockData(record, 5, &raw mut datalen);
        bitmap_page_bit = data as *mut uint32;

        CLRBIT(freep, *bitmap_page_bit);

        PageSetLSN(mappage, lsn);
        MarkBufferDirty(mapbuf);
    }
    if BufferIsValid(mapbuf) {
        UnlockReleaseBuffer(mapbuf);
    }

    /* replay the record for meta page */
    if XLogRecHasBlockRef(record, 6) {
        let mut metabuf: Buffer = 0; /* uninitialized in the C */

        if XLogReadBufferForRedo(record, 6, &raw mut metabuf) == BLK_NEEDS_REDO {
            let metap: HashMetaPage;
            let page: Page;
            let data: *mut c_char;
            let firstfree_ovflpage: *mut uint32;
            let mut datalen: Size = 0; /* uninitialized in the C */

            data = XLogRecGetBlockData(record, 6, &raw mut datalen);
            firstfree_ovflpage = data as *mut uint32;

            page = BufferGetPage(metabuf);
            metap = HashPageGetMeta(page);
            (*metap).hashm_firstfree = *firstfree_ovflpage;

            PageSetLSN(page, lsn);
            MarkBufferDirty(metabuf);
        }
        if BufferIsValid(metabuf) {
            UnlockReleaseBuffer(metabuf);
        }
    }
}

/*
 * replay delete operation of hash index
 */
unsafe fn hash_xlog_delete(record: *mut XLogReaderState) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xldata: *mut xl_hash_delete = XLogRecGetData(record) as *mut xl_hash_delete;
    let mut bucketbuf: Buffer = InvalidBuffer as Buffer;
    let mut deletebuf: Buffer = 0; /* uninitialized in the C */
    let page: Page;
    let action: XLogRedoAction;

    /*
     * Ensure we have a cleanup lock on primary bucket page before we start
     * with the actual replay operation.  This is to ensure that neither a
     * scan can start nor a scan can be already-in-progress during the replay
     * of this operation.  If we allow scans during this operation, then they
     * can miss some records or show the same record multiple times.
     */
    if (*xldata).is_primary_bucket_page {
        action = XLogReadBufferForRedoExtended(record, 1, RBM_NORMAL, true, &raw mut deletebuf);
    } else {
        /*
         * we don't care for return value as the purpose of reading bucketbuf
         * is to ensure a cleanup lock on primary bucket page.
         */
        let _ = XLogReadBufferForRedoExtended(record, 0, RBM_NORMAL, true, &raw mut bucketbuf);

        action = XLogReadBufferForRedo(record, 1, &raw mut deletebuf);
    }

    /* replay the record for deleting entries in bucket page */
    if action == BLK_NEEDS_REDO {
        let ptr: *mut c_char;
        let mut len: Size = 0; /* uninitialized in the C */

        ptr = XLogRecGetBlockData(record, 1, &raw mut len);

        page = BufferGetPage(deletebuf);

        if len > 0 {
            let unused: *mut OffsetNumber;
            let unend: *mut OffsetNumber;

            unused = ptr as *mut OffsetNumber;
            unend = ptr.add(len) as *mut OffsetNumber;

            if unend.offset_from(unused) > 0 {
                PageIndexMultiDelete(page, unused, unend.offset_from(unused) as c_int);
            }
        }

        /*
         * Mark the page as not containing any LP_DEAD items only if
         * clear_dead_marking flag is set to true. See comments in
         * hashbucketcleanup() for details.
         */
        if (*xldata).clear_dead_marking {
            let pageopaque: HashPageOpaque;

            pageopaque = HashPageGetOpaque(page);
            (*pageopaque).hasho_flag =
                ((*pageopaque).hasho_flag as c_int & !LH_PAGE_HAS_DEAD_TUPLES) as uint16;
        }

        PageSetLSN(page, lsn);
        MarkBufferDirty(deletebuf);
    }
    if BufferIsValid(deletebuf) {
        UnlockReleaseBuffer(deletebuf);
    }

    if BufferIsValid(bucketbuf) {
        UnlockReleaseBuffer(bucketbuf);
    }
}

/*
 * replay split cleanup flag operation for primary bucket page.
 */
unsafe fn hash_xlog_split_cleanup(record: *mut XLogReaderState) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let mut buffer: Buffer = 0; /* uninitialized in the C */
    let page: Page;

    if XLogReadBufferForRedo(record, 0, &raw mut buffer) == BLK_NEEDS_REDO {
        let bucket_opaque: HashPageOpaque;

        page = BufferGetPage(buffer);

        bucket_opaque = HashPageGetOpaque(page);
        (*bucket_opaque).hasho_flag =
            ((*bucket_opaque).hasho_flag as c_int & !LH_BUCKET_NEEDS_SPLIT_CLEANUP) as uint16;
        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }
}

/*
 * replay for update meta page
 */
unsafe fn hash_xlog_update_meta_page(record: *mut XLogReaderState) {
    let metap: HashMetaPage;
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xldata: *mut xl_hash_update_meta_page =
        XLogRecGetData(record) as *mut xl_hash_update_meta_page;
    let mut metabuf: Buffer = 0; /* uninitialized in the C */
    let page: Page;

    if XLogReadBufferForRedo(record, 0, &raw mut metabuf) == BLK_NEEDS_REDO {
        page = BufferGetPage(metabuf);
        metap = HashPageGetMeta(page);

        (*metap).hashm_ntuples = (*xldata).ntuples;

        PageSetLSN(page, lsn);
        MarkBufferDirty(metabuf);
    }
    if BufferIsValid(metabuf) {
        UnlockReleaseBuffer(metabuf);
    }
}

/*
 * replay delete operation in hash index to remove
 * tuples marked as DEAD during index tuple insertion.
 */
unsafe fn hash_xlog_vacuum_one_page(record: *mut XLogReaderState) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xldata: *mut xl_hash_vacuum_one_page;
    let mut buffer: Buffer = 0; /* uninitialized in the C */
    let mut metabuf: Buffer = 0; /* uninitialized in the C */
    let page: Page;
    let action: XLogRedoAction;
    let pageopaque: HashPageOpaque;
    let toDelete: *mut OffsetNumber;

    xldata = XLogRecGetData(record) as *mut xl_hash_vacuum_one_page;
    toDelete = (&raw mut (*xldata).offsets).cast::<OffsetNumber>();

    /*
     * If we have any conflict processing to do, it must happen before we
     * update the page.
     *
     * Hash index records that are marked as LP_DEAD and being removed during
     * hash index tuple insertion can conflict with standby queries. You might
     * think that vacuum records would conflict as well, but we've handled
     * that already.  XLOG_HEAP2_PRUNE_VACUUM_SCAN records provide the highest
     * xid cleaned by the vacuum of the heap and so we can resolve any
     * conflicts just once when that arrives.  After that we know that no
     * conflicts exist from individual hash index vacuum records on that
     * index.
     */
    if InHotStandby() {
        let mut rlocator = MaybeUninit::<RelFileLocator>::uninit();

        XLogRecGetBlockTag(record, 0, rlocator.as_mut_ptr(), null_mut(), null_mut());
        ResolveRecoveryConflictWithSnapshot(
            (*xldata).snapshotConflictHorizon,
            (*xldata).isCatalogRel,
            rlocator.assume_init(),
        );
    }

    action = XLogReadBufferForRedoExtended(record, 0, RBM_NORMAL, true, &raw mut buffer);

    if action == BLK_NEEDS_REDO {
        page = BufferGetPage(buffer);

        PageIndexMultiDelete(page, toDelete, (*xldata).ntuples as c_int);

        /*
         * Mark the page as not containing any LP_DEAD items. See comments in
         * _hash_vacuum_one_page() for details.
         */
        pageopaque = HashPageGetOpaque(page);
        (*pageopaque).hasho_flag =
            ((*pageopaque).hasho_flag as c_int & !LH_PAGE_HAS_DEAD_TUPLES) as uint16;

        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }

    if XLogReadBufferForRedo(record, 1, &raw mut metabuf) == BLK_NEEDS_REDO {
        let metapage: Page;
        let metap: HashMetaPage;

        metapage = BufferGetPage(metabuf);
        metap = HashPageGetMeta(metapage);

        (*metap).hashm_ntuples -= (*xldata).ntuples as f64;

        PageSetLSN(metapage, lsn);
        MarkBufferDirty(metabuf);
    }
    if BufferIsValid(metabuf) {
        UnlockReleaseBuffer(metabuf);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_redo(record: *mut XLogReaderState) {
    pg_func!(hash_redo);
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;

    match info as c_int {
        XLOG_HASH_INIT_META_PAGE => hash_xlog_init_meta_page(record),
        XLOG_HASH_INIT_BITMAP_PAGE => hash_xlog_init_bitmap_page(record),
        XLOG_HASH_INSERT => hash_xlog_insert(record),
        XLOG_HASH_ADD_OVFL_PAGE => hash_xlog_add_ovfl_page(record),
        XLOG_HASH_SPLIT_ALLOCATE_PAGE => hash_xlog_split_allocate_page(record),
        XLOG_HASH_SPLIT_PAGE => hash_xlog_split_page(record),
        XLOG_HASH_SPLIT_COMPLETE => hash_xlog_split_complete(record),
        XLOG_HASH_MOVE_PAGE_CONTENTS => hash_xlog_move_page_contents(record),
        XLOG_HASH_SQUEEZE_PAGE => hash_xlog_squeeze_page(record),
        XLOG_HASH_DELETE => hash_xlog_delete(record),
        XLOG_HASH_SPLIT_CLEANUP => hash_xlog_split_cleanup(record),
        XLOG_HASH_UPDATE_META_PAGE => hash_xlog_update_meta_page(record),
        XLOG_HASH_VACUUM_ONE_PAGE => hash_xlog_vacuum_one_page(record),
        _ => {
            elog!(PANIC, "hash_redo: unknown op code %u", info as c_uint);
        }
    }
}

/*
 * Mask a hash page before performing consistency checks on it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_mask(pagedata: *mut c_char, blkno: BlockNumber) {
    let _ = blkno;
    let page: Page = pagedata as Page;
    let opaque: HashPageOpaque;
    let pagetype: c_int;

    mask_page_lsn_and_checksum(page);

    mask_page_hint_bits(page);
    mask_unused_space(page);

    opaque = HashPageGetOpaque(page);

    pagetype = (*opaque).hasho_flag as c_int & LH_PAGE_TYPE;
    if pagetype == LH_UNUSED_PAGE {
        /*
         * Mask everything on a UNUSED page.
         */
        mask_page_content(page);
    } else if pagetype == LH_BUCKET_PAGE || pagetype == LH_OVERFLOW_PAGE {
        /*
         * In hash bucket and overflow pages, it is possible to modify the
         * LP_FLAGS without emitting any WAL record. Hence, mask the line
         * pointer flags. See hashgettuple(), _hash_kill_items() for details.
         */
        mask_lp_flags(page);
    }

    /*
     * It is possible that the hint bit LH_PAGE_HAS_DEAD_TUPLES may remain
     * unlogged. So, mask it. See _hash_kill_items() for details.
     */
    (*opaque).hasho_flag = ((*opaque).hasho_flag as c_int & !LH_PAGE_HAS_DEAD_TUPLES) as uint16;
}
