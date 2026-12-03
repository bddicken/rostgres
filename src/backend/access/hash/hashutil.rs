/*-------------------------------------------------------------------------
 *
 * hashutil.rs
 *	  Utility code for Postgres hash implementation.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/hash/hashutil.rs
 *
 * Ported from hashutil.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::mem::{offset_of, size_of};

use pg_sys::*;

pg_check_decl!(_hash_checkqual(_, _));
pg_check_decl!(_hash_datum2hashkey(_, _));
pg_check_decl!(_hash_datum2hashkey_type(_, _, _));
pg_check_decl!(_hash_hashkey2bucket(_, _, _, _));
pg_check_decl!(_hash_spareindex(_));
pg_check_decl!(_hash_get_totalbuckets(_));
pg_check_decl!(_hash_checkpage(_, _, _));
pg_check_decl!(hashoptions(_, _));
pg_check_decl!(_hash_get_indextuple_hashkey(_));
pg_check_decl!(_hash_convert_tuple(_, _, _, _, _));
pg_check_decl!(_hash_binsearch(_, _));
pg_check_decl!(_hash_binsearch_last(_, _));
pg_check_decl!(_hash_get_oldblock_from_newbucket(_, _));
pg_check_decl!(_hash_get_newblock_from_oldbucket(_, _));
pg_check_decl!(_hash_get_newbucket_from_oldbucket(_, _, _, _));
pg_check_decl!(_hash_kill_items(_));

/*
 * #define CALC_NEW_BUCKET(old_bucket, lowmask) \
 *			old_bucket | (lowmask + 1)
 *
 * Both operands are uint32; the addition wraps as in C.
 */
#[inline(always)]
fn CALC_NEW_BUCKET(old_bucket: Bucket, lowmask: uint32) -> Bucket {
    old_bucket | lowmask.wrapping_add(1)
}

/*
 * _hash_checkqual -- does the index tuple satisfy the scan conditions?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_checkqual(scan: IndexScanDesc, itup: IndexTuple) -> bool {
    let _ = (scan, itup);
    /*
     * Currently, we can't check any of the scan conditions since we do not
     * have the original index entry value to supply to the sk_func. Always
     * return true; we expect that hashgettuple already set the recheck flag
     * to make the main indexscan code do it.
     */
    /* #ifdef NOT_USED ... #endif: the loop over the scan keys is not compiled */

    true
}

/*
 * _hash_datum2hashkey -- given a Datum, call the index's hash function
 *
 * The Datum is assumed to be of the index's column type, so we can use the
 * "primary" hash function that's tracked for us by the generic index code.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_datum2hashkey(rel: Relation, key: Datum) -> uint32 {
    let procinfo: *mut FmgrInfo;
    let collation: Oid;

    /* XXX assumes index has only one attribute */
    procinfo = index_getprocinfo(rel, 1, HASHSTANDARD_PROC as uint16);
    collation = *(*rel).rd_indcollation;

    DatumGetUInt32(FunctionCall1Coll(procinfo, collation, key))
}

/*
 * _hash_datum2hashkey_type -- given a Datum of a specified type,
 *			hash it in a fashion compatible with this index
 *
 * This is much more expensive than _hash_datum2hashkey, so use it only in
 * cross-type situations.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_datum2hashkey_type(
    rel: Relation,
    key: Datum,
    keytype: Oid,
) -> uint32 {
    pg_func!(_hash_datum2hashkey_type);
    let hash_proc: RegProcedure;
    let collation: Oid;

    /* XXX assumes index has only one attribute */
    hash_proc = get_opfamily_proc(
        *(*rel).rd_opfamily,
        keytype,
        keytype,
        HASHSTANDARD_PROC as int16,
    );
    if !RegProcedureIsValid(hash_proc) {
        elog!(
            ERROR,
            "missing support function %d(%u,%u) for index \"%s\"",
            HASHSTANDARD_PROC as c_int,
            keytype,
            keytype,
            RelationGetRelationName(rel)
        );
    }
    collation = *(*rel).rd_indcollation;

    DatumGetUInt32(OidFunctionCall1Coll(hash_proc, collation, key))
}

/*
 * _hash_hashkey2bucket -- determine which bucket the hashkey maps to.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_hashkey2bucket(
    hashkey: uint32,
    maxbucket: uint32,
    highmask: uint32,
    lowmask: uint32,
) -> Bucket {
    let mut bucket: Bucket;

    bucket = hashkey & highmask;
    if bucket > maxbucket {
        bucket &= lowmask;
    }

    bucket
}

/*
 * _hash_spareindex -- returns spare index / global splitpoint phase of the
 *					   bucket
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_spareindex(num_bucket: uint32) -> uint32 {
    let splitpoint_group: uint32;
    let mut splitpoint_phases: uint32;

    splitpoint_group = pg_ceil_log2_32(num_bucket);

    if splitpoint_group < HASH_SPLITPOINT_GROUPS_WITH_ONE_PHASE as uint32 {
        return splitpoint_group;
    }

    /* account for single-phase groups */
    splitpoint_phases = HASH_SPLITPOINT_GROUPS_WITH_ONE_PHASE as uint32;

    /*
     * account for multi-phase groups before splitpoint_group
     *
     * (uint32 throughout: splitpoint_group is at least 10 here and at most
     * 32, so neither the subtraction nor the shift can wrap.)
     */
    splitpoint_phases = splitpoint_phases.wrapping_add(
        splitpoint_group.wrapping_sub(HASH_SPLITPOINT_GROUPS_WITH_ONE_PHASE as uint32)
            << HASH_SPLITPOINT_PHASE_BITS,
    );

    /* account for phases within current group */
    splitpoint_phases = splitpoint_phases.wrapping_add(
        (num_bucket.wrapping_sub(1)
            >> splitpoint_group.wrapping_sub((HASH_SPLITPOINT_PHASE_BITS + 1) as uint32))
            & HASH_SPLITPOINT_PHASE_MASK as uint32,
    ); /* to 0-based value. */

    splitpoint_phases
}

/*
 *	_hash_get_totalbuckets -- returns total number of buckets allocated till
 *							the given splitpoint phase.
 *
 * The shifts `1 << n` are of an int, as in C.  For every phase below
 * HASH_MAX_SPLITPOINTS, n is at most 30.  For the phases 98 to 101 (which
 * no caller passes) n is 31, and `1 << 31` is INT_MIN, as compiled C gives
 * it; the `>>` of that is the arithmetic shift of clang and gcc.  Beyond, the
 * C is undefined; wrapping_shl masks the count as the x86-64 and arm64 shift
 * instructions do.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_get_totalbuckets(splitpoint_phase: uint32) -> uint32 {
    let mut splitpoint_group: uint32;
    let mut total_buckets: uint32;
    let phases_within_splitpoint_group: uint32;

    if splitpoint_phase < HASH_SPLITPOINT_GROUPS_WITH_ONE_PHASE as uint32 {
        /* splitpoint_phase < 10 */
        return ((1 as c_int) << splitpoint_phase) as uint32;
    }

    /* get splitpoint's group */
    splitpoint_group = HASH_SPLITPOINT_GROUPS_WITH_ONE_PHASE as uint32;
    splitpoint_group = splitpoint_group.wrapping_add(
        splitpoint_phase.wrapping_sub(HASH_SPLITPOINT_GROUPS_WITH_ONE_PHASE as uint32)
            >> HASH_SPLITPOINT_PHASE_BITS,
    );

    /* account for buckets before splitpoint_group */
    total_buckets = (1 as c_int).wrapping_shl(splitpoint_group.wrapping_sub(1)) as uint32;

    /* account for buckets within splitpoint_group */
    phases_within_splitpoint_group = (splitpoint_phase
        .wrapping_sub(HASH_SPLITPOINT_GROUPS_WITH_ONE_PHASE as uint32)
        & HASH_SPLITPOINT_PHASE_MASK as uint32)
        .wrapping_add(1); /* from 0-based to 1-based */
    total_buckets =
        total_buckets.wrapping_add(
            (((1 as c_int).wrapping_shl(splitpoint_group.wrapping_sub(1))
                >> HASH_SPLITPOINT_PHASE_BITS) as uint32)
                .wrapping_mul(phases_within_splitpoint_group),
        );

    total_buckets
}

/*
 * _hash_checkpage -- sanity checks on the format of all hash pages
 *
 * If flags is not zero, it is a bitwise OR of the acceptable page types
 * (values of hasho_flag & LH_PAGE_TYPE).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_checkpage(rel: Relation, buf: Buffer, flags: c_int) {
    pg_func!(_hash_checkpage);
    let page: Page = BufferGetPage(buf);

    /*
     * ReadBuffer verifies that every newly-read page passes
     * PageHeaderIsValid, which means it either contains a reasonably sane
     * page header or is all-zero.  We have to defend against the all-zero
     * case, however.
     */
    if PageIsNew(page) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INDEX_CORRUPTED),
            errmsg!(
                "index \"%s\" contains unexpected zero page at block %u",
                RelationGetRelationName(rel),
                BufferGetBlockNumber(buf)
            ),
            errhint!("Please REINDEX it.")
        );
    }

    /*
     * Additionally check that the special area looks sane.
     */
    if PageGetSpecialSize(page) as usize != MAXALIGN(size_of::<HashPageOpaqueData>()) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INDEX_CORRUPTED),
            errmsg!(
                "index \"%s\" contains corrupted page at block %u",
                RelationGetRelationName(rel),
                BufferGetBlockNumber(buf)
            ),
            errhint!("Please REINDEX it.")
        );
    }

    if flags != 0 {
        let opaque: HashPageOpaque = HashPageGetOpaque(page);

        if ((*opaque).hasho_flag as c_int & flags) == 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INDEX_CORRUPTED),
                errmsg!(
                    "index \"%s\" contains corrupted page at block %u",
                    RelationGetRelationName(rel),
                    BufferGetBlockNumber(buf)
                ),
                errhint!("Please REINDEX it.")
            );
        }
    }

    /*
     * When checking the metapage, also verify magic number and version.
     */
    if flags == LH_META_PAGE {
        let metap: HashMetaPage = HashPageGetMeta(page);

        if (*metap).hashm_magic != HASH_MAGIC as uint32 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INDEX_CORRUPTED),
                errmsg!(
                    "index \"%s\" is not a hash index",
                    RelationGetRelationName(rel)
                )
            );
        }

        if (*metap).hashm_version != HASH_VERSION as uint32 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INDEX_CORRUPTED),
                errmsg!(
                    "index \"%s\" has wrong hash version",
                    RelationGetRelationName(rel)
                ),
                errhint!("Please REINDEX it.")
            );
        }
    }
}

/* static const relopt_parse_elt tab[] in hashoptions() */
static mut hashoptions_tab: [relopt_parse_elt; 1] = [relopt_parse_elt {
    optname: c"fillfactor".as_ptr(),
    opttype: RELOPT_TYPE_INT,
    offset: offset_of!(HashOptions, fillfactor) as c_int,
}];

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashoptions(reloptions: Datum, validate: bool) -> *mut bytea {
    let tab: *const relopt_parse_elt = (&raw const hashoptions_tab).cast::<relopt_parse_elt>();

    build_reloptions(
        reloptions,
        validate,
        RELOPT_KIND_HASH,
        size_of::<HashOptions>(),
        tab,
        /* lengthof(tab) */ 1,
    ) as *mut bytea
}

/*
 * _hash_get_indextuple_hashkey - get the hash index tuple's hash key value
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_get_indextuple_hashkey(itup: IndexTuple) -> uint32 {
    let attp: *mut c_char;

    /*
     * We assume the hash key is the first attribute and can't be null, so
     * this can be done crudely but very very cheaply ...
     */
    attp = (itup as *mut c_char).add(IndexInfoFindDataOffset((*itup).t_info));
    (attp as *const uint32).read_unaligned()
}

/*
 * _hash_convert_tuple - convert raw index data to hash key
 *
 * Inputs: values and isnull arrays for the user data column(s)
 * Outputs: values and isnull arrays for the index tuple, suitable for
 *		passing to index_form_tuple().
 *
 * Returns true if successful, false if not (because there are null values).
 * On a false result, the given data need not be indexed.
 *
 * Note: callers know that the index-column arrays are always of length 1.
 * In principle, there could be more than one input column, though we do not
 * currently support that.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_convert_tuple(
    index: Relation,
    user_values: *const Datum,
    user_isnull: *const bool,
    index_values: *mut Datum,
    index_isnull: *mut bool,
) -> bool {
    let hashkey: uint32;

    /*
     * We do not insert null values into hash indexes.  This is okay because
     * the only supported search operator is '=', and we assume it is strict.
     */
    if *user_isnull {
        return false;
    }

    hashkey = _hash_datum2hashkey(index, *user_values);
    *index_values = UInt32GetDatum(hashkey);
    *index_isnull = false;
    true
}

/*
 * _hash_binsearch - Return the offset number in the page where the
 *					 specified hash value should be sought or inserted.
 *
 * We use binary search, relying on the assumption that the existing entries
 * are ordered by hash key.
 *
 * Returns the offset of the first index entry having hashkey >= hash_value,
 * or the page's max offset plus one if hash_value is greater than all
 * existing hash keys in the page.  This is the appropriate place to start
 * a search, or to insert a new item.
 *
 * The offsets are computed in int, as in C, and stored back in OffsetNumber;
 * they stay below MaxOffsetNumber + 2.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_binsearch(page: Page, hash_value: uint32) -> OffsetNumber {
    let mut upper: OffsetNumber;
    let mut lower: OffsetNumber;

    /* Loop invariant: lower <= desired place <= upper */
    upper = (PageGetMaxOffsetNumber(page) as c_int + 1) as OffsetNumber;
    lower = FirstOffsetNumber;

    while upper > lower {
        let off: OffsetNumber;
        let itup: IndexTuple;
        let hashkey: uint32;

        off = ((upper as c_int + lower as c_int) / 2) as OffsetNumber;
        Assert!(OffsetNumberIsValid(off));

        itup = PageGetItem(page, PageGetItemId(page, off)) as IndexTuple;
        hashkey = _hash_get_indextuple_hashkey(itup);
        if hashkey < hash_value {
            lower = (off as c_int + 1) as OffsetNumber;
        } else {
            upper = off;
        }
    }

    lower
}

/*
 * _hash_binsearch_last
 *
 * Same as above, except that if there are multiple matching items in the
 * page, we return the offset of the last one instead of the first one,
 * and the possible range of outputs is 0..maxoffset not 1..maxoffset+1.
 * This is handy for starting a new page in a backwards scan.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_binsearch_last(page: Page, hash_value: uint32) -> OffsetNumber {
    let mut upper: OffsetNumber;
    let mut lower: OffsetNumber;

    /* Loop invariant: lower <= desired place <= upper */
    upper = PageGetMaxOffsetNumber(page);
    lower = (FirstOffsetNumber as c_int - 1) as OffsetNumber;

    while upper > lower {
        let itup: IndexTuple;
        let off: OffsetNumber;
        let hashkey: uint32;

        off = ((upper as c_int + lower as c_int + 1) / 2) as OffsetNumber;
        Assert!(OffsetNumberIsValid(off));

        itup = PageGetItem(page, PageGetItemId(page, off)) as IndexTuple;
        hashkey = _hash_get_indextuple_hashkey(itup);
        if hashkey > hash_value {
            upper = (off as c_int - 1) as OffsetNumber;
        } else {
            lower = off;
        }
    }

    lower
}

/*
 *	_hash_get_oldblock_from_newbucket() -- get the block number of a bucket
 *			from which current (new) bucket is being split.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_get_oldblock_from_newbucket(
    rel: Relation,
    new_bucket: Bucket,
) -> BlockNumber {
    let old_bucket: Bucket;
    let mask: uint32;
    let metabuf: Buffer;
    let metap: HashMetaPage;
    let blkno: BlockNumber;

    /*
     * To get the old bucket from the current bucket, we need a mask to modulo
     * into lower half of table.  This mask is stored in meta page as
     * hashm_lowmask, but here we can't rely on the same, because we need a
     * value of lowmask that was prevalent at the time when bucket split was
     * started.  Masking the most significant bit of new bucket would give us
     * old bucket.
     *
     * (pg_leftmost_one_pos32() is 0 to 31, so the shift is defined and the
     * subtraction from a power of 2 cannot wrap.)
     */
    mask = ((1 as uint32) << pg_leftmost_one_pos32(new_bucket)).wrapping_sub(1);
    old_bucket = new_bucket & mask;

    metabuf = _hash_getbuf(rel, HASH_METAPAGE as BlockNumber, HASH_READ, LH_META_PAGE);
    metap = HashPageGetMeta(BufferGetPage(metabuf));

    blkno = BUCKET_TO_BLKNO(metap, old_bucket);

    _hash_relbuf(rel, metabuf);

    blkno
}

/*
 *	_hash_get_newblock_from_oldbucket() -- get the block number of a bucket
 *			that will be generated after split from old bucket.
 *
 * This is used to find the new bucket from old bucket based on current table
 * half.  It is mainly required to finish the incomplete splits where we are
 * sure that not more than one bucket could have split in progress from old
 * bucket.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_get_newblock_from_oldbucket(
    rel: Relation,
    old_bucket: Bucket,
) -> BlockNumber {
    let new_bucket: Bucket;
    let metabuf: Buffer;
    let metap: HashMetaPage;
    let blkno: BlockNumber;

    metabuf = _hash_getbuf(rel, HASH_METAPAGE as BlockNumber, HASH_READ, LH_META_PAGE);
    metap = HashPageGetMeta(BufferGetPage(metabuf));

    new_bucket = _hash_get_newbucket_from_oldbucket(
        rel,
        old_bucket,
        (*metap).hashm_lowmask,
        (*metap).hashm_maxbucket,
    );
    blkno = BUCKET_TO_BLKNO(metap, new_bucket);

    _hash_relbuf(rel, metabuf);

    blkno
}

/*
 *	_hash_get_newbucket_from_oldbucket() -- get the new bucket that will be
 *			generated after split from current (old) bucket.
 *
 * This is used to find the new bucket from old bucket.  New bucket can be
 * obtained by OR'ing old bucket with most significant bit of current table
 * half (lowmask passed in this function can be used to identify msb of
 * current table half).  There could be multiple buckets that could have
 * been split from current bucket.  We need the first such bucket that exists.
 * Caller must ensure that no more than one split has happened from old
 * bucket.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_get_newbucket_from_oldbucket(
    rel: Relation,
    old_bucket: Bucket,
    mut lowmask: uint32,
    maxbucket: uint32,
) -> Bucket {
    let _ = rel;
    let mut new_bucket: Bucket;

    new_bucket = CALC_NEW_BUCKET(old_bucket, lowmask);
    if new_bucket > maxbucket {
        lowmask >>= 1;
        new_bucket = CALC_NEW_BUCKET(old_bucket, lowmask);
    }

    new_bucket
}

/*
 * _hash_kill_items - set LP_DEAD state for items an indexscan caller has
 * told us were killed.
 *
 * scan->opaque, referenced locally through so, contains information about the
 * current page and killed tuples thereon (generally, this should only be
 * called if so->numKilled > 0).
 *
 * The caller does not have a lock on the page and may or may not have the
 * page pinned in a buffer.  Note that read-lock is sufficient for setting
 * LP_DEAD status (which is only a hint).
 *
 * The caller must have pin on bucket buffer, but may or may not have pin
 * on overflow buffer, as indicated by HashScanPosIsPinned(so->currPos).
 *
 * We match items by heap TID before assuming they are the right ones to
 * delete.
 *
 * There are never any scans active in a bucket at the time VACUUM begins,
 * because VACUUM takes a cleanup lock on the primary bucket page and scans
 * hold a pin.  A scan can begin after VACUUM leaves the primary bucket page
 * but before it finishes the entire bucket, but it can never pass VACUUM,
 * because VACUUM always locks the next page before releasing the lock on
 * the previous one.  Therefore, we don't have to worry about accidentally
 * killing a TID that has been reused for an unrelated tuple.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _hash_kill_items(scan: IndexScanDesc) {
    let so: HashScanOpaque = (*scan).opaque as HashScanOpaque;
    let rel: Relation = (*scan).indexRelation;
    let blkno: BlockNumber;
    let buf: Buffer;
    let page: Page;
    let opaque: HashPageOpaque;
    let mut offnum: OffsetNumber;
    let maxoff: OffsetNumber;
    let numKilled: c_int = (*so).numKilled;
    let mut i: c_int;
    let mut killedsomething: bool = false;
    let mut havePin: bool = false;

    Assert!((*so).numKilled > 0);
    Assert!(!(*so).killedItems.is_null());
    Assert!(HashScanPosIsValid(&raw const (*so).currPos));

    /*
     * Always reset the scan state, so we don't look for same items on other
     * pages.
     */
    (*so).numKilled = 0;

    blkno = (*so).currPos.currPage;
    if HashScanPosIsPinned(&raw const (*so).currPos) {
        /*
         * We already have pin on this buffer, so, all we need to do is
         * acquire lock on it.
         */
        havePin = true;
        buf = (*so).currPos.buf;
        LockBuffer(buf, BUFFER_LOCK_SHARE);
    } else {
        buf = _hash_getbuf(rel, blkno, HASH_READ, LH_OVERFLOW_PAGE);
    }

    page = BufferGetPage(buf);
    opaque = HashPageGetOpaque(page);
    maxoff = PageGetMaxOffsetNumber(page);

    'unlock_page: {
        i = 0;
        while i < numKilled {
            let itemIndex: c_int = *(*so).killedItems.offset(i as isize);
            let currItem: *mut HashScanPosItem = (&raw mut (*so).currPos.items)
                .cast::<HashScanPosItem>()
                .offset(itemIndex as isize);

            offnum = (*currItem).indexOffset;

            Assert!(itemIndex >= (*so).currPos.firstItem && itemIndex <= (*so).currPos.lastItem);

            while offnum <= maxoff {
                let iid: ItemId = PageGetItemId(page, offnum);
                let ituple: IndexTuple = PageGetItem(page, iid) as IndexTuple;

                if ItemPointerEquals(&raw const (*ituple).t_tid, &raw const (*currItem).heapTid) {
                    if !killedsomething {
                        /*
                         * Use the hint bit infrastructure to check if we can
                         * update the page while just holding a share lock. If we
                         * are not allowed, there's no point continuing.
                         */
                        if !BufferBeginSetHintBits(buf) {
                            break 'unlock_page;
                        }
                    }

                    /* found the item */
                    ItemIdMarkDead(iid);
                    killedsomething = true;
                    break; /* out of inner search loop */
                }
                offnum = OffsetNumberNext(offnum);
            }
            i += 1;
        }

        /*
         * Since this can be redone later if needed, mark as dirty hint. Whenever
         * we mark anything LP_DEAD, we also set the page's
         * LH_PAGE_HAS_DEAD_TUPLES flag, which is likewise just a hint.
         */
        if killedsomething {
            (*opaque).hasho_flag =
                ((*opaque).hasho_flag as c_int | LH_PAGE_HAS_DEAD_TUPLES) as uint16;
            BufferFinishSetHintBits(buf, true, true);
        }
    }

    /* unlock_page: */
    if havePin {
        LockBuffer((*so).currPos.buf, BUFFER_LOCK_UNLOCK);
    } else {
        _hash_relbuf(rel, buf);
    }
}
