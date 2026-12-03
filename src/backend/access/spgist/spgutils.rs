/*-------------------------------------------------------------------------
 *
 * spgutils.rs
 *	  various support functions for SP-GiST
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *			src/backend/access/spgist/spgutils.rs
 *
 * Ported from spgutils.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_ushort, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(spghandler(_));
pg_check_decl!(spgGetCache(_));
pg_check_decl!(getSpGistTupleDesc(_, _));
pg_check_decl!(initSpGistState(_, _));
pg_check_decl!(SpGistNewBuffer(_));
pg_check_decl!(SpGistUpdateMetaPage(_));
pg_check_decl!(SpGistGetBuffer(_, _, _, _));
pg_check_decl!(SpGistSetLastUsedPage(_, _));
pg_check_decl!(SpGistInitPage(_, _));
pg_check_decl!(SpGistInitBuffer(_, _));
pg_check_decl!(SpGistInitMetapage(_));
pg_check_decl!(spgoptions(_, _));
pg_check_decl!(SpGistGetInnerTypeSize(_, _));
pg_check_decl!(SpGistGetLeafTupleSize(_, _, _));
pg_check_decl!(spgFormLeafTuple(_, _, _, _));
pg_check_decl!(spgFormNodeTuple(_, _, _));
pg_check_decl!(spgFormInnerTuple(_, _, _, _, _));
pg_check_decl!(spgFormDeadTuple(_, _, _, _));
pg_check_decl!(spgDeformLeafTuple(_, _, _, _, _));
pg_check_decl!(spgExtractNodeLabels(_, _));
pg_check_decl!(SpGistPageAddNewItem(_, _, _, _, _, _));
pg_check_decl!(spgproperty(_, _, _, _, _, _));

/*
 * SP-GiST handler function: return IndexAmRoutine with access method parameters
 * and callbacks.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spghandler(_fcinfo: FunctionCallInfo) -> Datum {
    static amroutine: IndexAmRoutine = IndexAmRoutine {
        type_: T_IndexAmRoutine,
        amstrategies: 0,
        amsupport: SPGISTNProc as uint16,
        amoptsprocnum: SPGIST_OPTIONS_PROC as uint16,
        amcanorder: false,
        amcanorderbyop: true,
        amcanhash: false,
        amconsistentequality: false,
        amconsistentordering: false,
        amcanbackward: false,
        amcanunique: false,
        amcanmulticol: false,
        amoptionalkey: true,
        amsearcharray: false,
        amsearchnulls: true,
        amstorage: true,
        amclusterable: false,
        ampredlocks: false,
        amcanparallel: false,
        amcanbuildparallel: false,
        amcaninclude: true,
        amusemaintenanceworkmem: false,
        amsummarizing: false,
        amparallelvacuumoptions: (VACUUM_OPTION_PARALLEL_BULKDEL
            | VACUUM_OPTION_PARALLEL_COND_CLEANUP) as uint8,
        amkeytype: InvalidOid,

        ambuild: Some(spgbuild),
        ambuildempty: Some(spgbuildempty),
        aminsert: Some(spginsert),
        aminsertcleanup: None,
        ambulkdelete: Some(spgbulkdelete),
        amvacuumcleanup: Some(spgvacuumcleanup),
        amcanreturn: Some(spgcanreturn),
        amcostestimate: Some(spgcostestimate),
        amgettreeheight: None,
        amoptions: Some(spgoptions),
        amproperty: Some(spgproperty),
        ambuildphasename: None,
        amvalidate: Some(spgvalidate),
        amadjustmembers: Some(spgadjustmembers),
        ambeginscan: Some(spgbeginscan),
        amrescan: Some(spgrescan),
        amgettuple: Some(spggettuple),
        amgetbitmap: Some(spggetbitmap),
        amendscan: Some(spgendscan),
        ammarkpos: None,
        amrestrpos: None,
        amestimateparallelscan: None,
        aminitparallelscan: None,
        amparallelrescan: None,
        amtranslatestrategy: None,
        amtranslatecmptype: None,
    };

    PointerGetDatum(&raw const amroutine)
}

/*
 * GetIndexInputType
 *		Determine the nominal input data type for an index column
 *
 * We define the "nominal" input type as the associated opclass's opcintype,
 * or if that is a polymorphic type, the base type of the heap column or
 * expression that is the index's input.  The reason for preferring the
 * opcintype is that non-polymorphic opclasses probably don't want to hear
 * about binary-compatible input types.  For instance, if a text opclass
 * is being used with a varchar heap column, we want to report "text" not
 * "varchar".  Likewise, opclasses don't want to hear about domain types,
 * so if we do consult the actual input type, we make sure to flatten domains.
 *
 * At some point maybe this should go somewhere else, but it's not clear
 * if any other index AMs have a use for it.
 */
unsafe fn GetIndexInputType(index: Relation, indexcol: AttrNumber) -> Oid {
    pg_func!(GetIndexInputType);
    let opcintype: Oid;
    let heapcol: AttrNumber;
    let indexprs: *mut List;
    let mut indexpr_item: *mut ListCell;

    Assert!(!(*index).rd_index.is_null());
    Assert!(indexcol > 0 && indexcol <= (*(*index).rd_index).indnkeyatts);
    opcintype = *(*index)
        .rd_opcintype
        .offset((indexcol as c_int - 1) as isize);
    if !IsPolymorphicType(opcintype) {
        return opcintype;
    }
    /* index->rd_index->indkey.values[indexcol - 1], a flexible array member */
    heapcol = *(&raw const (*(*index).rd_index).indkey.values)
        .cast::<int16>()
        .offset((indexcol as c_int - 1) as isize);
    if heapcol as c_int != 0
    /* Simple index column? */
    {
        return getBaseType(get_atttype((*(*index).rd_index).indrelid, heapcol));
    }

    /*
     * If the index expressions are already cached, skip calling
     * RelationGetIndexExpressions, as it will make a copy which is overkill.
     * We're not going to modify the trees, and we're not going to do anything
     * that would invalidate the relcache entry before we're done.
     */
    if !(*index).rd_indexprs.is_null() {
        indexprs = (*index).rd_indexprs;
    } else {
        indexprs = RelationGetIndexExpressions(index);
    }
    indexpr_item = list_head(indexprs);
    let mut i: c_int = 1;
    while i <= (*(*index).rd_index).indnkeyatts as c_int {
        if *(&raw const (*(*index).rd_index).indkey.values)
            .cast::<int16>()
            .offset((i - 1) as isize) as c_int
            == 0
        {
            /* expression column */
            if indexpr_item.is_null() {
                elog!(ERROR, "wrong number of index expressions");
            }
            if i == indexcol as c_int {
                return getBaseType(exprType(*lfirst(indexpr_item) as *mut Node));
            }
            indexpr_item = lnext(indexprs, indexpr_item);
        }
        i += 1;
    }
    elog!(ERROR, "wrong number of index expressions");
    /* return InvalidOid; keep compiler quiet: elog(ERROR) does not return */
}

/* Fill in a SpGistTypeDesc struct with info about the specified data type */
unsafe fn fillTypeDesc(desc: *mut SpGistTypeDesc, type_: Oid) {
    pg_func!(fillTypeDesc);
    let tp: HeapTuple;
    let typtup: Form_pg_type;

    (*desc).type_ = type_;
    tp = SearchSysCache1(TYPEOID, ObjectIdGetDatum(type_));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for type %u", type_);
    }
    typtup = GETSTRUCT(tp) as Form_pg_type;
    (*desc).attlen = (*typtup).typlen;
    (*desc).attbyval = (*typtup).typbyval;
    (*desc).attalign = (*typtup).typalign;
    (*desc).attstorage = (*typtup).typstorage;
    ReleaseSysCache(tp);
}

/*
 * Fetch local cache of AM-specific info about the index, initializing it
 * if necessary
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spgGetCache(index: Relation) -> *mut SpGistCache {
    pg_func!(spgGetCache);
    let cache: *mut SpGistCache;

    if (*index).rd_amcache.is_null() {
        let atttype: Oid;
        let mut in_: MaybeUninit<spgConfigIn> = MaybeUninit::uninit();
        let procinfo: *mut FmgrInfo;

        cache = MemoryContextAllocZero((*index).rd_indexcxt, size_of::<SpGistCache>())
            as *mut SpGistCache;

        /* SPGiST must have one key column and can also have INCLUDE columns */
        Assert!(IndexRelationGetNumberOfKeyAttributes(index) == 1);
        Assert!(IndexRelationGetNumberOfAttributes(index) as c_int <= INDEX_MAX_KEYS);

        /*
         * Get the actual (well, nominal) data type of the key column.  We
         * pass this to the opclass config function so that polymorphic
         * opclasses are possible.
         */
        atttype = GetIndexInputType(index, (spgKeyColumn + 1) as AttrNumber);

        /* Call the config function to get config info for the opclass */
        (*in_.as_mut_ptr()).attType = atttype;

        procinfo = index_getprocinfo(index, 1, SPGIST_CONFIG_PROC as uint16);
        FunctionCall2Coll(
            procinfo,
            *(*index).rd_indcollation.offset(spgKeyColumn as isize),
            PointerGetDatum(in_.as_ptr()),
            PointerGetDatum(&raw mut (*cache).config),
        );

        /*
         * If leafType isn't specified, use the declared index column type,
         * which index.c will have derived from the opclass's opcintype.
         * (Although we now make spgvalidate.c warn if these aren't the same,
         * old user-defined opclasses may not set the STORAGE parameter
         * correctly, so believe leafType if it's given.)
         */
        if !OidIsValid((*cache).config.leafType) {
            (*cache).config.leafType =
                (*TupleDescAttr(RelationGetDescr(index), spgKeyColumn)).atttypid;

            /*
             * If index column type is binary-coercible to atttype (for
             * example, it's a domain over atttype), treat it as plain atttype
             * to avoid thinking we need to compress.
             */
            if (*cache).config.leafType != atttype
                && IsBinaryCoercible((*cache).config.leafType, atttype)
            {
                (*cache).config.leafType = atttype;
            }
        }

        /* Get the information we need about each relevant datatype */
        fillTypeDesc(&raw mut (*cache).attType, atttype);

        if (*cache).config.leafType != atttype {
            if !OidIsValid(index_getprocid(index, 1, SPGIST_COMPRESS_PROC as uint16)) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "compress method must be defined when leaf type is different from input type"
                    )
                );
            }

            fillTypeDesc(&raw mut (*cache).attLeafType, (*cache).config.leafType);
        } else {
            /* Save lookups in this common case */
            (*cache).attLeafType = (*cache).attType;
        }

        fillTypeDesc(&raw mut (*cache).attPrefixType, (*cache).config.prefixType);
        fillTypeDesc(&raw mut (*cache).attLabelType, (*cache).config.labelType);

        /*
         * Finally, if it's a real index (not a partitioned one), get the
         * lastUsedPages data from the metapage
         */
        if (*(*index).rd_rel).relkind != RELKIND_PARTITIONED_INDEX as c_char {
            let metabuffer: Buffer;
            let metadata: *mut SpGistMetaPageData;

            metabuffer = ReadBuffer(index, SPGIST_METAPAGE_BLKNO as BlockNumber);
            LockBuffer(metabuffer, BUFFER_LOCK_SHARE);

            metadata = SpGistPageGetMeta(BufferGetPage(metabuffer));

            if (*metadata).magicNumber != SPGIST_MAGIC_NUMBER {
                elog!(
                    ERROR,
                    "index \"%s\" is not an SP-GiST index",
                    RelationGetRelationName(index)
                );
            }

            (*cache).lastUsedPages = (*metadata).lastUsedPages;

            UnlockReleaseBuffer(metabuffer);
        }

        (*index).rd_amcache = cache as *mut c_void;
    } else {
        /* assume it's up to date */
        cache = (*index).rd_amcache as *mut SpGistCache;
    }

    cache
}

/*
 * Compute a tuple descriptor for leaf tuples or index-only-scan result tuples.
 *
 * We can use the relcache's tupdesc as-is in many cases, and it's always
 * OK so far as any INCLUDE columns are concerned.  However, the entry for
 * the key column has to match leafType in the first case or attType in the
 * second case.  While the relcache's tupdesc *should* show leafType, this
 * might not hold for legacy user-defined opclasses, since before v14 they
 * were not allowed to declare their true storage type in CREATE OPCLASS.
 * Also, attType can be different from what is in the relcache.
 *
 * This function gives back either a pointer to the relcache's tupdesc
 * if that is suitable, or a palloc'd copy that's been adjusted to match
 * the specified key column type.  We can avoid doing any catalog lookups
 * here by insisting that the caller pass an SpGistTypeDesc not just an OID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getSpGistTupleDesc(
    index: Relation,
    keyType: *mut SpGistTypeDesc,
) -> TupleDesc {
    let outTupDesc: TupleDesc;
    let att: Form_pg_attribute;

    if (*keyType).type_ == (*TupleDescAttr(RelationGetDescr(index), spgKeyColumn)).atttypid {
        outTupDesc = RelationGetDescr(index);
    } else {
        outTupDesc = CreateTupleDescCopy(RelationGetDescr(index));
        att = TupleDescAttr(outTupDesc, spgKeyColumn);
        /* It's sufficient to update the type-dependent fields of the column */
        (*att).atttypid = (*keyType).type_;
        (*att).atttypmod = -1;
        (*att).attlen = (*keyType).attlen;
        (*att).attbyval = (*keyType).attbyval;
        (*att).attalign = (*keyType).attalign;
        (*att).attstorage = (*keyType).attstorage;
        /* We shouldn't need to bother with making these valid: */
        (*att).attcompression = InvalidCompressionMethod as c_char;
        (*att).attcollation = InvalidOid;

        populate_compact_attribute(outTupDesc, spgKeyColumn);
        TupleDescFinalize(outTupDesc);
    }
    outTupDesc
}

/* Initialize SpGistState for working with the given index */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn initSpGistState(state: *mut SpGistState, index: Relation) {
    let cache: *mut SpGistCache;

    (*state).index = index;

    /* Get cached static information about index */
    cache = spgGetCache(index);

    (*state).config = (*cache).config;
    (*state).attType = (*cache).attType;
    (*state).attLeafType = (*cache).attLeafType;
    (*state).attPrefixType = (*cache).attPrefixType;
    (*state).attLabelType = (*cache).attLabelType;

    /* Ensure we have a valid descriptor for leaf tuples */
    (*state).leafTupDesc = getSpGistTupleDesc((*state).index, &raw mut (*state).attLeafType);

    /* Make workspace for constructing dead tuples */
    (*state).deadTupleStorage = palloc0(SGDTSIZE) as *mut c_char;

    /*
     * Set horizon XID to use in redirection tuples.  Use our own XID if we
     * have one, else use InvalidTransactionId.  The latter case can happen in
     * VACUUM or REINDEX CONCURRENTLY, and in neither case would it be okay to
     * force an XID to be assigned.  VACUUM won't create any redirection
     * tuples anyway, but REINDEX CONCURRENTLY can.  Fortunately, REINDEX
     * CONCURRENTLY doesn't mark the index valid until the end, so there could
     * never be any concurrent scans "in flight" to a redirection tuple it has
     * inserted.  And it locks out VACUUM until the end, too.  So it's okay
     * for VACUUM to immediately expire a redirection tuple that contains an
     * invalid xid.
     */
    (*state).redirectXid = GetTopTransactionIdIfAny();

    /* Assume we're not in an index build (spgbuild will override) */
    (*state).isBuild = false;
}

/*
 * Allocate a new page (either by recycling, or by extending the index file).
 *
 * The returned buffer is already pinned and exclusive-locked.
 * Caller is responsible for initializing the page by calling SpGistInitBuffer.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SpGistNewBuffer(index: Relation) -> Buffer {
    let mut buffer: Buffer;

    /* First, try to get a page from FSM */
    loop {
        let blkno: BlockNumber = GetFreeIndexPage(index);

        if blkno == InvalidBlockNumber {
            break; /* nothing known to FSM */
        }

        /*
         * The fixed pages shouldn't ever be listed in FSM, but just in case
         * one is, ignore it.
         */
        if SpGistBlockIsFixed(blkno) {
            continue;
        }

        buffer = ReadBuffer(index, blkno);

        /*
         * We have to guard against the possibility that someone else already
         * recycled this page; the buffer may be locked if so.
         */
        if ConditionalLockBuffer(buffer) {
            let page: Page = BufferGetPage(buffer);

            if PageIsNew(page) {
                return buffer; /* OK to use, if never initialized */
            }

            if SpGistPageIsDeleted(page) != 0 || PageIsEmpty(page) {
                return buffer; /* OK to use */
            }

            LockBuffer(buffer, BUFFER_LOCK_UNLOCK);
        }

        /* Can't use it, so release buffer and try again */
        ReleaseBuffer(buffer);
    }

    buffer = ExtendBufferedRel(BMR_REL(index), MAIN_FORKNUM, null_mut(), EB_LOCK_FIRST);

    buffer
}

/*
 * Update index metapage's lastUsedPages info from local cache, if possible
 *
 * Updating meta page isn't critical for index working, so
 * 1 use ConditionalLockBuffer to improve concurrency
 * 2 don't WAL-log metabuffer changes to decrease WAL traffic
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SpGistUpdateMetaPage(index: Relation) {
    let cache: *mut SpGistCache = (*index).rd_amcache as *mut SpGistCache;

    if !cache.is_null() {
        let metabuffer: Buffer;

        metabuffer = ReadBuffer(index, SPGIST_METAPAGE_BLKNO as BlockNumber);

        if ConditionalLockBuffer(metabuffer) {
            let metapage: Page = BufferGetPage(metabuffer);
            let metadata: *mut SpGistMetaPageData = SpGistPageGetMeta(metapage);

            (*metadata).lastUsedPages = (*cache).lastUsedPages;

            /*
             * Set pd_lower just past the end of the metadata.  This is
             * essential, because without doing so, metadata will be lost if
             * xlog.c compresses the page.  (We must do this here because
             * pre-v11 versions of PG did not set the metapage's pd_lower
             * correctly, so a pg_upgraded index might contain the wrong
             * value.)
             */
            (*(metapage as PageHeader)).pd_lower = (metadata
                .cast::<c_char>()
                .wrapping_add(size_of::<SpGistMetaPageData>())
                .offset_from(metapage as *const c_char))
                as LocationIndex;

            MarkBufferDirty(metabuffer);
            UnlockReleaseBuffer(metabuffer);
        } else {
            ReleaseBuffer(metabuffer);
        }
    }
}

/* Macro to select proper element of lastUsedPages cache depending on flags */
/* Masking flags with SPGIST_CACHED_PAGES is just for paranoia's sake */
/*
 * #define GET_LUP(c, f)  (&(c)->lastUsedPages.cachedPage[((unsigned int) (f)) % SPGIST_CACHED_PAGES])
 *
 * The index is computed in unsigned int, and is below SPGIST_CACHED_PAGES.
 */
unsafe fn GET_LUP(c: *mut SpGistCache, f: c_int) -> *mut SpGistLastUsedPage {
    (&raw mut (*c).lastUsedPages.cachedPage)
        .cast::<SpGistLastUsedPage>()
        .add(((f as c_uint) % SPGIST_CACHED_PAGES as c_uint) as usize)
}

/*
 * Allocate and initialize a new buffer of the type and parity specified by
 * flags.  The returned buffer is already pinned and exclusive-locked.
 *
 * When requesting an inner page, if we get one with the wrong parity,
 * we just release the buffer and try again.  We will get a different page
 * because GetFreeIndexPage will have marked the page used in FSM.  The page
 * is entered in our local lastUsedPages cache, so there's some hope of
 * making use of it later in this session, but otherwise we rely on VACUUM
 * to eventually re-enter the page in FSM, making it available for recycling.
 * Note that such a page does not get marked dirty here, so unless it's used
 * fairly soon, the buffer will just get discarded and the page will remain
 * as it was on disk.
 *
 * When we return a buffer to the caller, the page is *not* entered into
 * the lastUsedPages cache; we expect the caller will do so after it's taken
 * whatever space it will use.  This is because after the caller has used up
 * some space, the page might have less space than whatever was cached already
 * so we'd rather not trash the old cache entry.
 */
unsafe fn allocNewBuffer(index: Relation, flags: c_int) -> Buffer {
    let cache: *mut SpGistCache = spgGetCache(index);
    let mut pageflags: uint16 = 0;

    if GBUF_REQ_LEAF(flags) {
        pageflags = (pageflags as c_int | SPGIST_LEAF) as uint16;
    }
    if GBUF_REQ_NULLS(flags) != 0 {
        pageflags = (pageflags as c_int | SPGIST_NULLS) as uint16;
    }

    loop {
        let buffer: Buffer;

        buffer = SpGistNewBuffer(index);
        SpGistInitBuffer(buffer, pageflags);

        if (pageflags as c_int & SPGIST_LEAF) != 0 {
            /* Leaf pages have no parity concerns, so just use it */
            return buffer;
        } else {
            let blkno: BlockNumber = BufferGetBlockNumber(buffer);
            let mut blkFlags: c_int = GBUF_INNER_PARITY(blkno) as c_int;

            if (flags & GBUF_PARITY_MASK) == blkFlags {
                /* Page has right parity, use it */
                return buffer;
            } else {
                /* Page has wrong parity, record it in cache and try again */
                if (pageflags as c_int & SPGIST_NULLS) != 0 {
                    blkFlags |= GBUF_NULLS;
                }
                /* cachedPage[blkFlags]: blkFlags is 0 to 2, or 4 to 6 */
                (*(&raw mut (*cache).lastUsedPages.cachedPage)
                    .cast::<SpGistLastUsedPage>()
                    .offset(blkFlags as isize))
                .blkno = blkno;
                (*(&raw mut (*cache).lastUsedPages.cachedPage)
                    .cast::<SpGistLastUsedPage>()
                    .offset(blkFlags as isize))
                .freeSpace = PageGetExactFreeSpace(BufferGetPage(buffer)) as c_int;
                UnlockReleaseBuffer(buffer);
            }
        }
    }
}

/*
 * Get a buffer of the type and parity specified by flags, having at least
 * as much free space as indicated by needSpace.  We use the lastUsedPages
 * cache to assign the same buffer previously requested when possible.
 * The returned buffer is already pinned and exclusive-locked.
 *
 * *isNew is set true if the page was initialized here, false if it was
 * already valid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SpGistGetBuffer(
    index: Relation,
    flags: c_int,
    mut needSpace: c_int,
    isNew: *mut bool,
) -> Buffer {
    pg_func!(SpGistGetBuffer);
    let cache: *mut SpGistCache = spgGetCache(index);
    let lup: *mut SpGistLastUsedPage;

    /* Bail out if even an empty page wouldn't meet the demand */
    /* needSpace is converted to size_t for the comparison */
    if needSpace as Size > SPGIST_PAGE_CAPACITY {
        elog!(ERROR, "desired SPGiST tuple size is too big");
    }

    /*
     * If possible, increase the space request to include relation's
     * fillfactor.  This ensures that when we add unrelated tuples to a page,
     * we try to keep 100-fillfactor% available for adding tuples that are
     * related to the ones already on it.  But fillfactor mustn't cause an
     * error for requests that would otherwise be legal.
     */
    needSpace = needSpace.wrapping_add(SpGistGetTargetPageFreeSpace(index));
    /* Min() of an int and a size_t is computed in size_t */
    needSpace = Min(needSpace as Size, SPGIST_PAGE_CAPACITY) as c_int;

    /* Get the cache entry for this flags setting */
    lup = GET_LUP(cache, flags);

    /* If we have nothing cached, just turn it over to allocNewBuffer */
    if (*lup).blkno == InvalidBlockNumber {
        *isNew = true;
        return allocNewBuffer(index, flags);
    }

    /* fixed pages should never be in cache */
    Assert!(!SpGistBlockIsFixed((*lup).blkno));

    /* If cached freeSpace isn't enough, don't bother looking at the page */
    if (*lup).freeSpace >= needSpace {
        let buffer: Buffer;
        let page: Page;

        buffer = ReadBuffer(index, (*lup).blkno);

        if !ConditionalLockBuffer(buffer) {
            /*
             * buffer is locked by another process, so return a new buffer
             */
            ReleaseBuffer(buffer);
            *isNew = true;
            return allocNewBuffer(index, flags);
        }

        page = BufferGetPage(buffer);

        if PageIsNew(page) || SpGistPageIsDeleted(page) != 0 || PageIsEmpty(page) {
            /* OK to initialize the page */
            let mut pageflags: uint16 = 0;

            if GBUF_REQ_LEAF(flags) {
                pageflags = (pageflags as c_int | SPGIST_LEAF) as uint16;
            }
            if GBUF_REQ_NULLS(flags) != 0 {
                pageflags = (pageflags as c_int | SPGIST_NULLS) as uint16;
            }
            SpGistInitBuffer(buffer, pageflags);
            /* computed in size_t, converted to int by the assignment */
            (*lup).freeSpace = PageGetExactFreeSpace(page).wrapping_sub(needSpace as Size) as c_int;
            *isNew = true;
            return buffer;
        }

        /*
         * Check that page is of right type and has enough space.  We must
         * recheck this since our cache isn't necessarily up to date.
         */
        if (if GBUF_REQ_LEAF(flags) {
            SpGistPageIsLeaf(page) != 0
        } else {
            SpGistPageIsLeaf(page) == 0
        }) && (if GBUF_REQ_NULLS(flags) != 0 {
            SpGistPageStoresNulls(page) != 0
        } else {
            SpGistPageStoresNulls(page) == 0
        }) {
            let freeSpace: c_int = PageGetExactFreeSpace(page) as c_int;

            if freeSpace >= needSpace {
                /* Success, update freespace info and return the buffer */
                (*lup).freeSpace = freeSpace.wrapping_sub(needSpace);
                *isNew = false;
                return buffer;
            }
        }

        /*
         * fallback to allocation of new buffer
         */
        UnlockReleaseBuffer(buffer);
    }

    /* No success with cache, so return a new buffer */
    *isNew = true;
    allocNewBuffer(index, flags)
}

/*
 * Update lastUsedPages cache when done modifying a page.
 *
 * We update the appropriate cache entry if it already contained this page
 * (its freeSpace is likely obsolete), or if this page has more space than
 * whatever we had cached.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SpGistSetLastUsedPage(index: Relation, buffer: Buffer) {
    let cache: *mut SpGistCache = spgGetCache(index);
    let lup: *mut SpGistLastUsedPage;
    let freeSpace: c_int;
    let page: Page = BufferGetPage(buffer);
    let blkno: BlockNumber = BufferGetBlockNumber(buffer);
    let mut flags: c_int;

    /* Never enter fixed pages (root pages) in cache, though */
    if SpGistBlockIsFixed(blkno) {
        return;
    }

    if SpGistPageIsLeaf(page) != 0 {
        flags = GBUF_LEAF;
    } else {
        flags = GBUF_INNER_PARITY(blkno) as c_int;
    }
    if SpGistPageStoresNulls(page) != 0 {
        flags |= GBUF_NULLS;
    }

    lup = GET_LUP(cache, flags);

    freeSpace = PageGetExactFreeSpace(page) as c_int;
    if (*lup).blkno == InvalidBlockNumber || (*lup).blkno == blkno || (*lup).freeSpace < freeSpace {
        (*lup).blkno = blkno;
        (*lup).freeSpace = freeSpace;
    }
}

/*
 * Initialize an SPGiST page to empty, with specified flags
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SpGistInitPage(page: Page, f: uint16) {
    let opaque: SpGistPageOpaque;

    PageInit(page, BLCKSZ as Size, size_of::<SpGistPageOpaqueData>());
    opaque = SpGistPageGetOpaque(page);
    (*opaque).flags = f;
    (*opaque).spgist_page_id = SPGIST_PAGE_ID as uint16;
}

/*
 * Initialize a buffer's page to empty, with specified flags
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SpGistInitBuffer(b: Buffer, f: uint16) {
    Assert!(BufferGetPageSize(b) == BLCKSZ as Size);
    SpGistInitPage(BufferGetPage(b), f);
}

/*
 * Initialize metadata page
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SpGistInitMetapage(page: Page) {
    let metadata: *mut SpGistMetaPageData;
    let mut i: c_int;

    SpGistInitPage(page, SPGIST_META as uint16);
    metadata = SpGistPageGetMeta(page);
    memset(metadata as *mut c_void, 0, size_of::<SpGistMetaPageData>());
    (*metadata).magicNumber = SPGIST_MAGIC_NUMBER;

    /* initialize last-used-page cache to empty */
    i = 0;
    while i < SPGIST_CACHED_PAGES {
        (*(&raw mut (*metadata).lastUsedPages.cachedPage)
            .cast::<SpGistLastUsedPage>()
            .offset(i as isize))
        .blkno = InvalidBlockNumber;
        i += 1;
    }

    /*
     * Set pd_lower just past the end of the metadata.  This is essential,
     * because without doing so, metadata will be lost if xlog.c compresses
     * the page.
     */
    (*(page as PageHeader)).pd_lower = (metadata
        .cast::<c_char>()
        .wrapping_add(size_of::<SpGistMetaPageData>())
        .offset_from(page as *const c_char))
        as LocationIndex;
}

/* static const relopt_parse_elt tab[]: a table of pointers, made shareable */
#[repr(transparent)]
struct relopt_parse_tab([relopt_parse_elt; 1]);

unsafe impl Sync for relopt_parse_tab {}

/*
 * reloptions processing for SPGiST
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spgoptions(reloptions: Datum, validate: bool) -> *mut bytea {
    static tab: relopt_parse_tab = relopt_parse_tab([relopt_parse_elt {
        optname: c"fillfactor".as_ptr(),
        opttype: RELOPT_TYPE_INT,
        offset: offset_of!(SpGistOptions, fillfactor) as c_int,
    }]);

    build_reloptions(
        reloptions,
        validate,
        RELOPT_KIND_SPGIST,
        size_of::<SpGistOptions>(),
        tab.0.as_ptr(),
        /* lengthof(tab) */
        tab.0.len() as c_int,
    ) as *mut bytea
}

/*
 * Get the space needed to store a non-null datum of the indicated type
 * in an inner tuple (that is, as a prefix or node label).
 * Note the result is already rounded up to a MAXALIGN boundary.
 * Here we follow the convention that pass-by-val types are just stored
 * in their Datum representation (compare memcpyInnerDatum).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SpGistGetInnerTypeSize(att: *mut SpGistTypeDesc, datum: Datum) -> c_uint {
    let size: c_uint;

    if (*att).attbyval {
        size = size_of::<Datum>() as c_uint;
    } else if (*att).attlen > 0 {
        size = (*att).attlen as c_uint;
    } else {
        size = VARSIZE_ANY(DatumGetPointer(datum)) as c_uint;
    }

    /* computed in uintptr_t, converted to unsigned int on return */
    MAXALIGN(size as usize) as c_uint
}

/*
 * Copy the given non-null datum to *target, in the inner-tuple case
 */
unsafe fn memcpyInnerDatum(target: *mut c_void, att: *mut SpGistTypeDesc, datum: Datum) {
    let size: c_uint;

    if (*att).attbyval {
        memcpy(
            target,
            (&raw const datum).cast::<c_void>(),
            size_of::<Datum>(),
        );
    } else {
        /* the conditional expression has type size_t */
        size = (if (*att).attlen > 0 {
            (*att).attlen as Size
        } else {
            VARSIZE_ANY(DatumGetPointer(datum))
        }) as c_uint;
        memcpy(
            target,
            DatumGetPointer(datum) as *const c_void,
            size as Size,
        );
    }
}

/*
 * Compute space required for a leaf tuple holding the given data.
 *
 * This must match the size-calculation portion of spgFormLeafTuple.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SpGistGetLeafTupleSize(
    tupleDescriptor: TupleDesc,
    datums: *const Datum,
    isnulls: *const bool,
) -> Size {
    let mut size: Size;
    let data_size: Size;
    let mut needs_null_mask: bool = false;
    let natts: c_int = (*tupleDescriptor).natts;

    /*
     * Decide whether we need a nulls bitmask.
     *
     * If there is only a key attribute (natts == 1), never use a bitmask, for
     * compatibility with the pre-v14 layout of leaf tuples.  Otherwise, we
     * need one if any attribute is null.
     */
    if natts > 1 {
        let mut i: c_int = 0;
        while i < natts {
            if *isnulls.offset(i as isize) {
                needs_null_mask = true;
                break;
            }
            i += 1;
        }
    }

    /*
     * Calculate size of the data part; same as for heap tuples.
     */
    data_size = heap_compute_data_size(tupleDescriptor, datums, isnulls);

    /*
     * Compute total size.
     */
    size = SGLTHDRSZ(needs_null_mask);
    size = size.wrapping_add(data_size);
    size = MAXALIGN(size);

    /*
     * Ensure that we can replace the tuple with a dead tuple later. This test
     * is unnecessary when there are any non-null attributes, but be safe.
     */
    if size < SGDTSIZE {
        size = SGDTSIZE;
    }

    size
}

/*
 * Construct a leaf tuple containing the given heap TID and datum values
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spgFormLeafTuple(
    state: *mut SpGistState,
    heapPtr: *const ItemPointerData,
    datums: *const Datum,
    isnulls: *const bool,
) -> SpGistLeafTuple {
    let tup: SpGistLeafTuple;
    let tupleDescriptor: TupleDesc = (*state).leafTupDesc;
    let mut size: Size;
    let hoff: Size;
    let data_size: Size;
    let mut needs_null_mask: bool = false;
    let natts: c_int = (*tupleDescriptor).natts;
    let tp: *mut c_char; /* ptr to tuple data */
    let mut tupmask: uint16 = 0; /* unused heap_fill_tuple output */

    /*
     * Decide whether we need a nulls bitmask.
     *
     * If there is only a key attribute (natts == 1), never use a bitmask, for
     * compatibility with the pre-v14 layout of leaf tuples.  Otherwise, we
     * need one if any attribute is null.
     */
    if natts > 1 {
        let mut i: c_int = 0;
        while i < natts {
            if *isnulls.offset(i as isize) {
                needs_null_mask = true;
                break;
            }
            i += 1;
        }
    }

    /*
     * Calculate size of the data part; same as for heap tuples.
     */
    data_size = heap_compute_data_size(tupleDescriptor, datums, isnulls);

    /*
     * Compute total size.
     */
    hoff = SGLTHDRSZ(needs_null_mask);
    size = hoff.wrapping_add(data_size);
    size = MAXALIGN(size);

    /*
     * Ensure that we can replace the tuple with a dead tuple later. This test
     * is unnecessary when there are any non-null attributes, but be safe.
     */
    if size < SGDTSIZE {
        size = SGDTSIZE;
    }

    /* OK, form the tuple */
    tup = palloc0(size) as SpGistLeafTuple;

    /* tup->size = size: converted to unsigned int, then to the 30-bit field */
    SpGistLeafTupleData::set_size_raw(tup, size as c_uint);
    SGLT_SET_NEXTOFFSET(tup, InvalidOffsetNumber as c_int);
    (*tup).heapPtr = *heapPtr;

    tp = tup.cast::<c_char>().wrapping_add(hoff);

    if needs_null_mask {
        let bp: *mut uint8; /* ptr to null bitmap in tuple */

        /* Set nullmask presence bit in SpGistLeafTuple header */
        SGLT_SET_HASNULLMASK(tup, true);
        /* Fill the data area and null mask */
        bp = tup
            .cast::<c_char>()
            .wrapping_add(size_of::<SpGistLeafTupleData>()) as *mut uint8;
        heap_fill_tuple(
            tupleDescriptor,
            datums,
            isnulls,
            tp,
            data_size,
            &raw mut tupmask,
            bp,
        );
    } else if natts > 1 || !*isnulls.offset(spgKeyColumn as isize) {
        /* Fill data area only */
        heap_fill_tuple(
            tupleDescriptor,
            datums,
            isnulls,
            tp,
            data_size,
            &raw mut tupmask,
            null_mut::<uint8>(),
        );
    }
    /* otherwise we have no data, nor a bitmap, to fill */

    tup
}

/*
 * Construct a node (to go into an inner tuple) containing the given label
 *
 * Note that the node's downlink is just set invalid here.  Caller will fill
 * it in later.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spgFormNodeTuple(
    state: *mut SpGistState,
    label: Datum,
    isnull: bool,
) -> SpGistNodeTuple {
    pg_func!(spgFormNodeTuple);
    let tup: SpGistNodeTuple;
    let mut size: c_uint;
    let mut infomask: c_ushort = 0;

    /* compute space needed (note result is already maxaligned) */
    size = SGNTHDRSZ as c_uint;
    if !isnull {
        size = size.wrapping_add(SpGistGetInnerTypeSize(
            &raw mut (*state).attLabelType,
            label,
        ));
    }

    /*
     * Here we make sure that the size will fit in the field reserved for it
     * in t_info.
     */
    if (size & INDEX_SIZE_MASK as c_uint) != size {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "index row requires %zu bytes, maximum size is %zu",
                size as Size,
                INDEX_SIZE_MASK as Size
            )
        );
    }

    tup = palloc0(size as Size) as SpGistNodeTuple;

    if isnull {
        infomask = (infomask as c_int | INDEX_NULL_MASK) as c_ushort;
    }
    /* we don't bother setting the INDEX_VAR_MASK bit */
    /* computed in unsigned int, converted back to unsigned short */
    infomask = (infomask as c_uint | size) as c_ushort;
    (*tup).t_info = infomask;

    /* The TID field will be filled in later */
    ItemPointerSetInvalid(&raw mut (*tup).t_tid);

    if !isnull {
        memcpyInnerDatum(
            SGNTDATAPTR(tup) as *mut c_void,
            &raw mut (*state).attLabelType,
            label,
        );
    }

    tup
}

/*
 * Construct an inner tuple containing the given prefix and node array
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spgFormInnerTuple(
    state: *mut SpGistState,
    hasPrefix: bool,
    prefix: Datum,
    nNodes: c_int,
    nodes: *mut SpGistNodeTuple,
) -> SpGistInnerTuple {
    pg_func!(spgFormInnerTuple);
    let tup: SpGistInnerTuple;
    let mut size: c_uint;
    let prefixSize: c_uint;
    let mut i: c_int;
    let mut ptr: *mut c_char;

    /* Compute size needed */
    if hasPrefix {
        prefixSize = SpGistGetInnerTypeSize(&raw mut (*state).attPrefixType, prefix);
    } else {
        prefixSize = 0;
    }

    /* computed in size_t, converted to unsigned int by the assignment */
    size = SGITHDRSZ.wrapping_add(prefixSize as Size) as c_uint;

    /* Note: we rely on node tuple sizes to be maxaligned already */
    i = 0;
    while i < nNodes {
        size = (size as Size).wrapping_add(IndexTupleSize(*nodes.offset(i as isize))) as c_uint;
        i += 1;
    }

    /*
     * Ensure that we can replace the tuple with a dead tuple later.  This
     * test is unnecessary given current tuple layouts, but let's be safe.
     */
    if (size as Size) < SGDTSIZE {
        size = SGDTSIZE as c_uint;
    }

    /*
     * Inner tuple should be small enough to fit on a page
     */
    if size as Size > SPGIST_PAGE_CAPACITY - size_of::<ItemIdData>() {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "SP-GiST inner tuple size %zu exceeds maximum %zu",
                size as Size,
                SPGIST_PAGE_CAPACITY - size_of::<ItemIdData>()
            ),
            errhint!("Values larger than a buffer page cannot be indexed.")
        );
    }

    /*
     * Check for overflow of header fields --- probably can't fail if the
     * above succeeded, but let's be paranoid
     */
    if size > SGITMAXSIZE as c_uint
        || prefixSize > SGITMAXPREFIXSIZE as c_uint
        || nNodes > SGITMAXNNODES
    {
        elog!(ERROR, "SPGiST inner tuple header field is too small");
    }

    /* OK, form the tuple */
    tup = palloc0(size as Size) as SpGistInnerTuple;

    SpGistInnerTupleData::set_nNodes_raw(tup, nNodes as c_uint);
    SpGistInnerTupleData::set_prefixSize_raw(tup, prefixSize);
    (*tup).size = size as uint16;

    if hasPrefix {
        memcpyInnerDatum(
            SGITDATAPTR(tup) as *mut c_void,
            &raw mut (*state).attPrefixType,
            prefix,
        );
    }

    ptr = SGITNODEPTR(tup) as *mut c_char;

    i = 0;
    while i < nNodes {
        let node: SpGistNodeTuple = *nodes.offset(i as isize);

        memcpy(
            ptr as *mut c_void,
            node as *const c_void,
            IndexTupleSize(node),
        );
        ptr = ptr.wrapping_add(IndexTupleSize(node));
        i += 1;
    }

    tup
}

/*
 * Construct a "dead" tuple to replace a tuple being deleted.
 *
 * The state can be SPGIST_REDIRECT, SPGIST_DEAD, or SPGIST_PLACEHOLDER.
 * For a REDIRECT tuple, a pointer (blkno+offset) must be supplied, and
 * the xid field is filled in automatically.
 *
 * This is called in critical sections, so we don't use palloc; the tuple
 * is built in preallocated storage.  It should be copied before another
 * call with different parameters can occur.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spgFormDeadTuple(
    state: *mut SpGistState,
    tupstate: c_int,
    blkno: BlockNumber,
    offnum: OffsetNumber,
) -> SpGistDeadTuple {
    let tuple: SpGistDeadTuple = (*state).deadTupleStorage as SpGistDeadTuple;

    SpGistDeadTupleData::set_tupstate_raw(tuple, tupstate as c_uint);
    SpGistDeadTupleData::set_size_raw(tuple, SGDTSIZE as c_uint);
    SGLT_SET_NEXTOFFSET(tuple, InvalidOffsetNumber as c_int);

    if tupstate == SPGIST_REDIRECT {
        ItemPointerSet(&raw mut (*tuple).pointer, blkno, offnum);
        (*tuple).xid = (*state).redirectXid;
    } else {
        ItemPointerSetInvalid(&raw mut (*tuple).pointer);
        (*tuple).xid = InvalidTransactionId;
    }

    tuple
}

/*
 * Convert an SPGiST leaf tuple into Datum/isnull arrays.
 *
 * The caller must allocate sufficient storage for the output arrays.
 * (INDEX_MAX_KEYS entries should be enough.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spgDeformLeafTuple(
    tup: SpGistLeafTuple,
    tupleDescriptor: TupleDesc,
    datums: *mut Datum,
    isnulls: *mut bool,
    keyColumnIsNull: bool,
) {
    let hasNullsMask: bool = SGLT_GET_HASNULLMASK(tup);
    let tp: *mut c_char; /* ptr to tuple data */
    let bp: *mut uint8; /* ptr to null bitmap in tuple */

    if keyColumnIsNull && (*tupleDescriptor).natts == 1 {
        /*
         * Trivial case: there is only the key attribute and we're in a nulls
         * tree.  The hasNullsMask bit in the tuple header should not be set
         * (and thus we can't use index_deform_tuple_internal), but
         * nonetheless the result is NULL.
         *
         * Note: currently this is dead code, because noplace calls this when
         * there is only the key attribute.  But we should cover the case.
         */
        Assert!(!hasNullsMask);

        *datums.offset(spgKeyColumn as isize) = 0 as Datum;
        *isnulls.offset(spgKeyColumn as isize) = true;
        return;
    }

    tp = tup.cast::<c_char>().wrapping_add(SGLTHDRSZ(hasNullsMask));
    bp = tup
        .cast::<c_char>()
        .wrapping_add(size_of::<SpGistLeafTupleData>()) as *mut uint8;

    index_deform_tuple_internal(
        tupleDescriptor,
        datums,
        isnulls,
        tp,
        bp,
        hasNullsMask as c_int,
    );

    /*
     * Key column isnull value from the tuple should be consistent with
     * keyColumnIsNull flag from the caller.
     */
    Assert!(keyColumnIsNull == *isnulls.offset(spgKeyColumn as isize));
}

/*
 * Extract the label datums of the nodes within innerTuple
 *
 * Returns NULL if label datums are NULLs
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spgExtractNodeLabels(
    state: *mut SpGistState,
    innerTuple: SpGistInnerTuple,
) -> *mut Datum {
    pg_func!(spgExtractNodeLabels);
    let nodeLabels: *mut Datum;
    let mut i: c_int;
    let mut node: SpGistNodeTuple;

    /* Either all the labels must be NULL, or none. */
    node = SGITNODEPTR(innerTuple);
    if IndexTupleHasNulls(node) {
        /* SGITITERATE(innerTuple, i, node) */
        i = 0;
        node = SGITNODEPTR(innerTuple);
        while i < SpGistInnerTupleData::nNodes_raw(innerTuple) as c_int {
            if !IndexTupleHasNulls(node) {
                elog!(
                    ERROR,
                    "some but not all node labels are null in SPGiST inner tuple"
                );
            }
            i += 1;
            node = node.cast::<c_char>().wrapping_add(IndexTupleSize(node)) as SpGistNodeTuple;
        }
        /* They're all null, so just return NULL */
        null_mut()
    } else {
        nodeLabels =
            palloc_array::<Datum>(SpGistInnerTupleData::nNodes_raw(innerTuple) as c_int as Size);
        /* SGITITERATE(innerTuple, i, node) */
        i = 0;
        node = SGITNODEPTR(innerTuple);
        while i < SpGistInnerTupleData::nNodes_raw(innerTuple) as c_int {
            if IndexTupleHasNulls(node) {
                elog!(
                    ERROR,
                    "some but not all node labels are null in SPGiST inner tuple"
                );
            }
            *nodeLabels.offset(i as isize) = SGNTDATUM(node, state);
            i += 1;
            node = node.cast::<c_char>().wrapping_add(IndexTupleSize(node)) as SpGistNodeTuple;
        }
        nodeLabels
    }
}

/*
 * Add a new item to the page, replacing a PLACEHOLDER item if possible.
 * Return the location it's inserted at, or InvalidOffsetNumber on failure.
 *
 * If startOffset isn't NULL, we start searching for placeholders at
 * *startOffset, and update that to the next place to search.  This is just
 * an optimization for repeated insertions.
 *
 * If errorOK is false, we throw error when there's not enough room,
 * rather than returning InvalidOffsetNumber.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SpGistPageAddNewItem(
    _state: *mut SpGistState,
    page: Page,
    item: *const c_void,
    size: Size,
    startOffset: *mut OffsetNumber,
    errorOK: bool,
) -> OffsetNumber {
    pg_func!(SpGistPageAddNewItem);
    let opaque: SpGistPageOpaque = SpGistPageGetOpaque(page);
    let mut i: OffsetNumber;
    let maxoff: OffsetNumber;
    let mut offnum: OffsetNumber;

    if (*opaque).nPlaceholder as c_int > 0
        && PageGetExactFreeSpace(page).wrapping_add(SGDTSIZE) >= MAXALIGN(size)
    {
        /* Try to replace a placeholder */
        maxoff = PageGetMaxOffsetNumber(page);
        offnum = InvalidOffsetNumber;

        loop {
            if !startOffset.is_null() && *startOffset != InvalidOffsetNumber {
                i = *startOffset;
            } else {
                i = FirstOffsetNumber;
            }
            /* i runs up to maxoff, a count of line pointers on one page */
            while i <= maxoff {
                let it: SpGistDeadTuple =
                    PageGetItem(page, PageGetItemId(page, i)) as SpGistDeadTuple;

                if SpGistDeadTupleData::tupstate_raw(it) as c_int == SPGIST_PLACEHOLDER {
                    offnum = i;
                    break;
                }
                i += 1;
            }

            /* Done if we found a placeholder */
            if offnum != InvalidOffsetNumber {
                break;
            }

            if !startOffset.is_null() && *startOffset != InvalidOffsetNumber {
                /* Hint was no good, re-search from beginning */
                *startOffset = InvalidOffsetNumber;
                continue;
            }

            /* Hmm, no placeholder found? */
            (*opaque).nPlaceholder = 0;
            break;
        }

        if offnum != InvalidOffsetNumber {
            /* Replace the placeholder tuple */
            PageIndexTupleDelete(page, offnum);

            offnum = PageAddItem(page, item, size, offnum, false, false);

            /*
             * We should not have failed given the size check at the top of
             * the function, but test anyway.  If we did fail, we must PANIC
             * because we've already deleted the placeholder tuple, and
             * there's no other way to keep the damage from getting to disk.
             */
            if offnum != InvalidOffsetNumber {
                Assert!((*opaque).nPlaceholder as c_int > 0);
                (*opaque).nPlaceholder = (*opaque).nPlaceholder.wrapping_sub(1);
                if !startOffset.is_null() {
                    /* computed in int, converted to OffsetNumber */
                    *startOffset = (offnum as c_int + 1) as OffsetNumber;
                }
            } else {
                elog!(
                    PANIC,
                    "failed to add item of size %zu to SPGiST index page",
                    size
                );
            }

            return offnum;
        }
    }

    /* No luck in replacing a placeholder, so just add it to the page */
    offnum = PageAddItem(page, item, size, InvalidOffsetNumber, false, false);

    if offnum == InvalidOffsetNumber && !errorOK {
        elog!(
            ERROR,
            "failed to add item of size %zu to SPGiST index page",
            size
        );
    }

    offnum
}

/*
 *	spgproperty() -- Check boolean properties of indexes.
 *
 * This is optional for most AMs, but is required for SP-GiST because the core
 * property code doesn't support AMPROP_DISTANCE_ORDERABLE.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spgproperty(
    index_oid: Oid,
    attno: c_int,
    prop: IndexAMProperty,
    _propname: *const c_char,
    res: *mut bool,
    isnull: *mut bool,
) -> bool {
    let opclass: Oid;
    let mut opfamily: Oid = InvalidOid;
    let mut opcintype: Oid = InvalidOid;
    let catlist: *mut CatCList;
    let mut i: c_int;

    /* Only answer column-level inquiries */
    if attno == 0 {
        return false;
    }

    match prop {
        AMPROP_DISTANCE_ORDERABLE => {}
        _ => return false,
    }

    /*
     * Currently, SP-GiST distance-ordered scans require that there be a
     * distance operator in the opclass with the default types. So we assume
     * that if such an operator exists, then there's a reason for it.
     */

    /* First we need to know the column's opclass. */
    opclass = get_index_column_opclass(index_oid, attno);
    if !OidIsValid(opclass) {
        *isnull = true;
        return true;
    }

    /* Now look up the opclass family and input datatype. */
    if !get_opclass_opfamily_and_input_type(opclass, &raw mut opfamily, &raw mut opcintype) {
        *isnull = true;
        return true;
    }

    /* And now we can check whether the operator is provided. */
    catlist = SearchSysCacheList1(AMOPSTRATEGY, ObjectIdGetDatum(opfamily));

    *res = false;

    i = 0;
    while i < (*catlist).n_members {
        /* &catlist->members[i]->tuple, through the flexible array member */
        let amoptup: HeapTuple = &raw mut (**(&raw mut (*catlist).members)
            .cast::<*mut CatCTup>()
            .offset(i as isize))
        .tuple;
        let amopform: Form_pg_amop = GETSTRUCT(amoptup) as Form_pg_amop;

        if (*amopform).amoppurpose == AMOP_ORDER as c_char
            && ((*amopform).amoplefttype == opcintype || (*amopform).amoprighttype == opcintype)
            && opfamily_can_sort_type(
                (*amopform).amopsortfamily,
                get_op_rettype((*amopform).amopopr),
            )
        {
            *res = true;
            break;
        }
        i += 1;
    }

    ReleaseSysCacheList(catlist);

    *isnull = false;

    true
}
