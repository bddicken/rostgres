/*-------------------------------------------------------------------------
 *
 * ginutil.rs
 *	  Utility routines for the Postgres inverted index access method.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *			src/backend/access/gin/ginutil.rs
 *
 * Ported from ginutil.c.
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(ginhandler(_));
pg_check_decl!(initGinState(_, _));
pg_check_decl!(gintuple_get_attrnum(_, _));
pg_check_decl!(gintuple_get_key(_, _, _));
pg_check_decl!(GinNewBuffer(_));
pg_check_decl!(GinInitPage(_, _, _));
pg_check_decl!(GinInitBuffer(_, _));
pg_check_decl!(GinInitMetabuffer(_));
pg_check_decl!(ginExtractEntries(_, _, _, _, _, _));
pg_check_decl!(ginoptions(_, _));
pg_check_decl!(ginGetStats(_, _));
pg_check_decl!(ginUpdateStats(_, _, _));
pg_check_decl!(ginbuildphasename(_));

/*
 * GIN handler function: return IndexAmRoutine with access method parameters
 * and callbacks.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginhandler(_fcinfo: FunctionCallInfo) -> Datum {
    static amroutine: IndexAmRoutine = IndexAmRoutine {
        type_: T_IndexAmRoutine,
        amstrategies: 0,
        amsupport: GINNProcs as uint16,
        amoptsprocnum: GIN_OPTIONS_PROC as uint16,
        amcanorder: false,
        amcanorderbyop: false,
        amcanhash: false,
        amconsistentequality: false,
        amconsistentordering: false,
        amcanbackward: false,
        amcanunique: false,
        amcanmulticol: true,
        amoptionalkey: true,
        amsearcharray: false,
        amsearchnulls: false,
        amstorage: true,
        amclusterable: false,
        ampredlocks: true,
        amcanparallel: false,
        amcanbuildparallel: true,
        amcaninclude: false,
        amusemaintenanceworkmem: true,
        amsummarizing: false,
        amparallelvacuumoptions: (VACUUM_OPTION_PARALLEL_BULKDEL | VACUUM_OPTION_PARALLEL_CLEANUP)
            as uint8,
        amkeytype: InvalidOid,

        ambuild: Some(ginbuild),
        ambuildempty: Some(ginbuildempty),
        aminsert: Some(gininsert),
        aminsertcleanup: None,
        ambulkdelete: Some(ginbulkdelete),
        amvacuumcleanup: Some(ginvacuumcleanup),
        amcanreturn: None,
        amcostestimate: Some(gincostestimate),
        amgettreeheight: None,
        amoptions: Some(ginoptions),
        amproperty: None,
        ambuildphasename: Some(ginbuildphasename),
        amvalidate: Some(ginvalidate),
        amadjustmembers: Some(ginadjustmembers),
        ambeginscan: Some(ginbeginscan),
        amrescan: Some(ginrescan),
        amgettuple: None,
        amgetbitmap: Some(gingetbitmap),
        amendscan: Some(ginendscan),
        ammarkpos: None,
        amrestrpos: None,
        amestimateparallelscan: None,
        aminitparallelscan: None,
        amparallelrescan: None,
        /* not named in the C's initializer: zero, as there */
        amtranslatestrategy: None,
        amtranslatecmptype: None,
    };

    PointerGetDatum(&raw const amroutine)
}

/*
 * initGinState: fill in an empty GinState struct to describe the index
 *
 * Note: assorted subsidiary data is allocated in the CurrentMemoryContext.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn initGinState(state: *mut GinState, index: Relation) {
    pg_func!(initGinState);
    let origTupdesc: TupleDesc = RelationGetDescr(index);
    let mut i: c_int;

    MemSet(state, 0, size_of::<GinState>());

    (*state).index = index;
    (*state).oneCol = (*origTupdesc).natts == 1;
    (*state).origTupdesc = origTupdesc;

    i = 0;
    while i < (*origTupdesc).natts {
        let attr: Form_pg_attribute = TupleDescAttr(origTupdesc, i);
        /* &state->tupdesc[i] and the other per-column array elements */
        let tupdesc_i: *mut TupleDesc = (&raw mut (*state).tupdesc)
            .cast::<TupleDesc>()
            .add(i as usize);
        let compareFn_i: *mut FmgrInfo = (&raw mut (*state).compareFn)
            .cast::<FmgrInfo>()
            .add(i as usize);
        let extractValueFn_i: *mut FmgrInfo = (&raw mut (*state).extractValueFn)
            .cast::<FmgrInfo>()
            .add(i as usize);
        let extractQueryFn_i: *mut FmgrInfo = (&raw mut (*state).extractQueryFn)
            .cast::<FmgrInfo>()
            .add(i as usize);
        let consistentFn_i: *mut FmgrInfo = (&raw mut (*state).consistentFn)
            .cast::<FmgrInfo>()
            .add(i as usize);
        let triConsistentFn_i: *mut FmgrInfo = (&raw mut (*state).triConsistentFn)
            .cast::<FmgrInfo>()
            .add(i as usize);
        let comparePartialFn_i: *mut FmgrInfo = (&raw mut (*state).comparePartialFn)
            .cast::<FmgrInfo>()
            .add(i as usize);
        let canPartialMatch_i: *mut bool = (&raw mut (*state).canPartialMatch)
            .cast::<bool>()
            .add(i as usize);
        let supportCollation_i: *mut Oid = (&raw mut (*state).supportCollation)
            .cast::<Oid>()
            .add(i as usize);

        if (*state).oneCol {
            *tupdesc_i = (*state).origTupdesc;
        } else {
            *tupdesc_i = CreateTemplateTupleDesc(2);

            TupleDescInitEntry(
                *tupdesc_i,
                1 as AttrNumber,
                null_mut(),
                INT2OID as Oid,
                -1,
                0,
            );
            TupleDescInitEntry(
                *tupdesc_i,
                2 as AttrNumber,
                null_mut(),
                (*attr).atttypid,
                (*attr).atttypmod,
                (*attr).attndims as c_int,
            );
            TupleDescInitEntryCollation(*tupdesc_i, 2 as AttrNumber, (*attr).attcollation);
            TupleDescFinalize(*tupdesc_i);
        }

        /*
         * If the compare proc isn't specified in the opclass definition, look
         * up the index key type's default btree comparator.
         */
        if index_getprocid(index, (i + 1) as AttrNumber, GIN_COMPARE_PROC as uint16) != InvalidOid {
            fmgr_info_copy(
                compareFn_i,
                index_getprocinfo(index, (i + 1) as AttrNumber, GIN_COMPARE_PROC as uint16),
                CurrentMemoryContext,
            );
        } else {
            let typentry: *mut TypeCacheEntry;

            typentry = lookup_type_cache((*attr).atttypid, TYPECACHE_CMP_PROC_FINFO);
            if !OidIsValid((*typentry).cmp_proc_finfo.fn_oid) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_FUNCTION),
                    errmsg!(
                        "could not identify a comparison function for type %s",
                        format_type_be((*attr).atttypid)
                    )
                );
            }
            fmgr_info_copy(
                compareFn_i,
                &raw mut (*typentry).cmp_proc_finfo,
                CurrentMemoryContext,
            );
        }

        /* Opclass must always provide extract procs */
        fmgr_info_copy(
            extractValueFn_i,
            index_getprocinfo(
                index,
                (i + 1) as AttrNumber,
                GIN_EXTRACTVALUE_PROC as uint16,
            ),
            CurrentMemoryContext,
        );
        fmgr_info_copy(
            extractQueryFn_i,
            index_getprocinfo(
                index,
                (i + 1) as AttrNumber,
                GIN_EXTRACTQUERY_PROC as uint16,
            ),
            CurrentMemoryContext,
        );

        /*
         * Check opclass capability to do tri-state or binary logic consistent
         * check.
         */
        if index_getprocid(
            index,
            (i + 1) as AttrNumber,
            GIN_TRICONSISTENT_PROC as uint16,
        ) != InvalidOid
        {
            fmgr_info_copy(
                triConsistentFn_i,
                index_getprocinfo(
                    index,
                    (i + 1) as AttrNumber,
                    GIN_TRICONSISTENT_PROC as uint16,
                ),
                CurrentMemoryContext,
            );
        }

        if index_getprocid(index, (i + 1) as AttrNumber, GIN_CONSISTENT_PROC as uint16)
            != InvalidOid
        {
            fmgr_info_copy(
                consistentFn_i,
                index_getprocinfo(index, (i + 1) as AttrNumber, GIN_CONSISTENT_PROC as uint16),
                CurrentMemoryContext,
            );
        }

        if (*consistentFn_i).fn_oid == InvalidOid && (*triConsistentFn_i).fn_oid == InvalidOid {
            elog!(
                ERROR,
                "missing GIN support function (%d or %d) for attribute %d of index \"%s\"",
                GIN_CONSISTENT_PROC,
                GIN_TRICONSISTENT_PROC,
                i + 1,
                RelationGetRelationName(index)
            );
        }

        /*
         * Check opclass capability to do partial match.
         */
        if index_getprocid(
            index,
            (i + 1) as AttrNumber,
            GIN_COMPARE_PARTIAL_PROC as uint16,
        ) != InvalidOid
        {
            fmgr_info_copy(
                comparePartialFn_i,
                index_getprocinfo(
                    index,
                    (i + 1) as AttrNumber,
                    GIN_COMPARE_PARTIAL_PROC as uint16,
                ),
                CurrentMemoryContext,
            );
            *canPartialMatch_i = true;
        } else {
            *canPartialMatch_i = false;
        }

        /*
         * If the index column has a specified collation, we should honor that
         * while doing comparisons.  However, we may have a collatable storage
         * type for a noncollatable indexed data type (for instance, hstore
         * uses text index entries).  If there's no index collation then
         * specify default collation in case the support functions need
         * collation.  This is harmless if the support functions don't care
         * about collation, so we just do it unconditionally.  (We could
         * alternatively call get_typcollation, but that seems like expensive
         * overkill --- there aren't going to be any cases where a GIN storage
         * type has a nondefault collation.)
         */
        if OidIsValid(*(*index).rd_indcollation.add(i as usize)) {
            *supportCollation_i = *(*index).rd_indcollation.add(i as usize);
        } else {
            *supportCollation_i = DEFAULT_COLLATION_OID as Oid;
        }
        i += 1;
    }
}

/*
 * Extract attribute (column) number of stored entry from GIN tuple
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gintuple_get_attrnum(
    ginstate: *mut GinState,
    tuple: IndexTuple,
) -> OffsetNumber {
    let colN: OffsetNumber;

    if (*ginstate).oneCol {
        /* column number is not stored explicitly */
        colN = FirstOffsetNumber;
    } else {
        let res: Datum;
        let mut isnull: bool = false;

        /*
         * First attribute is always int16, so we can safely use any tuple
         * descriptor to obtain first attribute of tuple
         */
        res = index_getattr(
            tuple,
            FirstOffsetNumber as c_int,
            *(&raw const (*ginstate).tupdesc).cast::<TupleDesc>(),
            &raw mut isnull,
        );
        Assert!(!isnull);

        colN = DatumGetUInt16(res);
        Assert!(colN >= FirstOffsetNumber && colN as c_int <= (*(*ginstate).origTupdesc).natts);
    }

    colN
}

/*
 * Extract stored datum (and possible null category) from GIN tuple
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gintuple_get_key(
    ginstate: *mut GinState,
    tuple: IndexTuple,
    category: *mut GinNullCategory,
) -> Datum {
    let res: Datum;
    let mut isnull: bool = false;

    if (*ginstate).oneCol {
        /*
         * Single column index doesn't store attribute numbers in tuples
         */
        res = index_getattr(
            tuple,
            FirstOffsetNumber as c_int,
            (*ginstate).origTupdesc,
            &raw mut isnull,
        );
    } else {
        /*
         * Since the datum type depends on which index column it's from, we
         * must be careful to use the right tuple descriptor here.
         */
        let colN: OffsetNumber = gintuple_get_attrnum(ginstate, tuple);

        res = index_getattr(
            tuple,
            OffsetNumberNext(FirstOffsetNumber) as c_int,
            *(&raw const (*ginstate).tupdesc)
                .cast::<TupleDesc>()
                .offset((colN as c_int - 1) as isize),
            &raw mut isnull,
        );
    }

    if isnull {
        *category = GinGetNullCategory(tuple, ginstate);
    } else {
        *category = GIN_CAT_NORM_KEY as GinNullCategory;
    }

    res
}

/*
 * Allocate a new page (either by recycling, or by extending the index file)
 * The returned buffer is already pinned and exclusive-locked
 * Caller is responsible for initializing the page by calling GinInitBuffer
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GinNewBuffer(index: Relation) -> Buffer {
    let mut buffer: Buffer;

    /* First, try to get a page from FSM */
    loop {
        let blkno: BlockNumber = GetFreeIndexPage(index);

        if blkno == InvalidBlockNumber {
            break;
        }

        buffer = ReadBuffer(index, blkno);

        /*
         * We have to guard against the possibility that someone else already
         * recycled this page; the buffer may be locked if so.
         */
        if ConditionalLockBuffer(buffer) {
            if GinPageIsRecyclable(BufferGetPage(buffer)) {
                return buffer; /* OK to use */
            }

            LockBuffer(buffer, GIN_UNLOCK as BufferLockMode);
        }

        /* Can't use it, so release buffer and try again */
        ReleaseBuffer(buffer);
    }

    /* Must extend the file */
    buffer = ExtendBufferedRel(
        BMR_REL(index),
        MAIN_FORKNUM,
        null_mut(),
        EB_LOCK_FIRST as uint32,
    );

    buffer
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn GinInitPage(page: Page, f: uint32, pageSize: Size) {
    let opaque: GinPageOpaque;

    PageInit(page, pageSize, size_of::<GinPageOpaqueData>());

    opaque = GinPageGetOpaque(page);
    (*opaque).flags = f as uint16;
    (*opaque).rightlink = InvalidBlockNumber;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn GinInitBuffer(b: Buffer, f: uint32) {
    GinInitPage(BufferGetPage(b), f, BufferGetPageSize(b));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn GinInitMetabuffer(b: Buffer) {
    let metadata: *mut GinMetaPageData;
    let page: Page = BufferGetPage(b);

    GinInitPage(page, GIN_META as uint32, BufferGetPageSize(b));

    metadata = GinPageGetMeta(page);

    /* metadata->head = metadata->tail = InvalidBlockNumber; */
    (*metadata).tail = InvalidBlockNumber;
    (*metadata).head = (*metadata).tail;
    (*metadata).tailFreeSize = 0;
    (*metadata).nPendingPages = 0;
    (*metadata).nPendingHeapTuples = 0;
    (*metadata).nTotalPages = 0;
    (*metadata).nEntryPages = 0;
    (*metadata).nDataPages = 0;
    (*metadata).nEntries = 0;
    (*metadata).ginVersion = GIN_CURRENT_VERSION;

    /*
     * Set pd_lower just past the end of the metadata.  This is essential,
     * because without doing so, metadata will be lost if xlog.c compresses
     * the page.
     */
    (*(page as PageHeader)).pd_lower = (metadata as *mut c_char)
        .add(size_of::<GinMetaPageData>())
        .offset_from(page as *mut c_char) as uint16;
}

/*
 * Support for sorting key datums and detecting duplicates in
 * ginExtractEntries
 */
#[repr(C)]
struct cmpEntriesArg {
    cmpDatumFunc: *mut FmgrInfo,
    collation: Oid,
    haveDups: bool,
}

/* sizeof and offsets from the C (layout.c against the oracle's headers) */
const _: () = {
    assert!(size_of::<cmpEntriesArg>() == 16);
    assert!(offset_of!(cmpEntriesArg, cmpDatumFunc) == 0);
    assert!(offset_of!(cmpEntriesArg, collation) == 8);
    assert!(offset_of!(cmpEntriesArg, haveDups) == 12);
};

unsafe extern "C" fn cmpEntries(a: *const c_void, b: *const c_void, arg: *mut c_void) -> c_int {
    let aa: *const Datum = a as *const Datum;
    let bb: *const Datum = b as *const Datum;
    let data: *mut cmpEntriesArg = arg as *mut cmpEntriesArg;
    let res: c_int;

    res = DatumGetInt32(FunctionCall2Coll(
        (*data).cmpDatumFunc,
        (*data).collation,
        *aa,
        *bb,
    ));

    /*
     * Detect if we have any duplicates.  If there are equal keys, qsort must
     * compare them at some point, else it wouldn't know whether one should go
     * before or after the other.
     */
    if res == 0 {
        (*data).haveDups = true;
    }

    res
}

/*
 * #define ST_SORT qsort_arg_entries
 * #define ST_ELEMENT_TYPE Datum
 * #define ST_COMPARE_ARG_TYPE cmpEntriesArg
 * #define ST_COMPARE(a, b, arg) cmpEntries(a, b, arg)
 * #define ST_SCOPE static
 * #define ST_DEFINE
 * #define ST_DECLARE
 * #include "lib/sort_template.h"
 */
st_sort! {
    ST_SORT = qsort_arg_entries;
    ST_ELEMENT_TYPE = Datum;
    ST_COMPARE_ARG_TYPE = cmpEntriesArg;
    ST_COMPARE(a, b, arg) = cmpEntries(a as *const c_void, b as *const c_void, arg as *mut c_void);
    ST_SCOPE = static;
    ST_DEFINE;
    ST_DECLARE;
}

/*
 * Extract the index key values from an indexable item
 *
 * The resulting key values are sorted, and any duplicates are removed.
 * This avoids generating redundant index entries.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginExtractEntries(
    ginstate: *mut GinState,
    attnum: OffsetNumber,
    value: Datum,
    isNull: bool,
    nentries_p: *mut int32,
    categories_p: *mut *mut GinNullCategory,
) -> *mut Datum {
    let mut entries: *mut Datum;
    let mut nullFlags: *mut bool;
    let categories: *mut GinNullCategory;
    let mut hasNull: bool;
    let mut nentries: int32;

    /*
     * We don't call the extractValueFn on a null item.  Instead generate a
     * placeholder.
     */
    if isNull {
        *nentries_p = 1;
        entries = palloc_object::<Datum>();
        *entries = 0 as Datum;
        *categories_p = palloc_object::<GinNullCategory>();
        **categories_p = GIN_CAT_NULL_ITEM as GinNullCategory;
        return entries;
    }

    /* OK, call the opclass's extractValueFn */
    nullFlags = null_mut(); /* in case extractValue doesn't set it */
    nentries = 0;
    entries = DatumGetPointer(FunctionCall3Coll(
        (&raw mut (*ginstate).extractValueFn)
            .cast::<FmgrInfo>()
            .offset((attnum as c_int - 1) as isize),
        *(&raw const (*ginstate).supportCollation)
            .cast::<Oid>()
            .offset((attnum as c_int - 1) as isize),
        value,
        PointerGetDatum(&raw mut nentries),
        PointerGetDatum(&raw mut nullFlags),
    )) as *mut Datum;

    /*
     * Generate a placeholder if the item contained no keys.
     */
    if entries.is_null() || nentries <= 0 {
        *nentries_p = 1;
        entries = palloc_object::<Datum>();
        *entries = 0 as Datum;
        *categories_p = palloc_object::<GinNullCategory>();
        **categories_p = GIN_CAT_EMPTY_ITEM as GinNullCategory;
        return entries;
    }

    /*
     * Scan the items for any NULLs.  All NULLs are considered equal, so we
     * just need to check and remember if there are any.  We remove them from
     * the array here, and after deduplication, put back one NULL entry to
     * represent them all.
     */
    hasNull = false;
    if !nullFlags.is_null() {
        let mut numNonNulls: int32 = 0;

        let mut i: int32 = 0;
        while i < nentries {
            if *nullFlags.add(i as usize) {
                hasNull = true;
            } else {
                *entries.add(numNonNulls as usize) = *entries.add(i as usize);
                numNonNulls += 1;
            }
            i += 1;
        }
        nentries = numNonNulls;
    }

    /*
     * If there's more than one key, sort and unique-ify.
     *
     * XXX Using qsort here is notationally painful, and the overhead is
     * pretty bad too.  For small numbers of keys it'd likely be better to use
     * a simple insertion sort.
     */
    if nentries > 1 {
        let mut arg: MaybeUninit<cmpEntriesArg> = MaybeUninit::uninit();
        let argp: *mut cmpEntriesArg = arg.as_mut_ptr();

        (*argp).cmpDatumFunc = (&raw mut (*ginstate).compareFn)
            .cast::<FmgrInfo>()
            .offset((attnum as c_int - 1) as isize);
        (*argp).collation = *(&raw const (*ginstate).supportCollation)
            .cast::<Oid>()
            .offset((attnum as c_int - 1) as isize);
        (*argp).haveDups = false;

        qsort_arg_entries(entries, nentries as usize, argp);

        if (*argp).haveDups {
            nentries = qunique_arg(
                entries,
                nentries as usize,
                size_of::<Datum>(),
                cmpEntries,
                argp,
            ) as int32;
        }
    }

    /*
     * Create GinNullCategory representation.
     */
    {
        /* palloc0 sets all entries to GIN_CAT_NORM_KEY */
        const _: () = assert!(GIN_CAT_NORM_KEY == 0, "Assuming GIN_CAT_NORM_KEY == 0");
        categories =
            palloc0_array::<GinNullCategory>(
                nentries.wrapping_add(if hasNull { 1 } else { 0 }) as Size
            );
    }

    /* Put back a NULL entry, if there were any */
    if hasNull {
        *entries.add(nentries as usize) = 0 as Datum;
        *categories.add(nentries as usize) = GIN_CAT_NULL_KEY as GinNullCategory;
        nentries += 1;
    }

    *nentries_p = nentries;
    *categories_p = categories;
    entries
}

/* static const relopt_parse_elt tab[]: a table of pointers, made shareable */
#[repr(transparent)]
struct relopt_parse_tab([relopt_parse_elt; 2]);

unsafe impl Sync for relopt_parse_tab {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginoptions(reloptions: Datum, validate: bool) -> *mut bytea {
    static tab: relopt_parse_tab = relopt_parse_tab([
        relopt_parse_elt {
            optname: c"fastupdate".as_ptr(),
            opttype: RELOPT_TYPE_BOOL,
            offset: offset_of!(GinOptions, useFastUpdate) as c_int,
        },
        relopt_parse_elt {
            optname: c"gin_pending_list_limit".as_ptr(),
            opttype: RELOPT_TYPE_INT,
            offset: offset_of!(GinOptions, pendingListCleanupSize) as c_int,
        },
    ]);

    build_reloptions(
        reloptions,
        validate,
        RELOPT_KIND_GIN,
        size_of::<GinOptions>(),
        tab.0.as_ptr(),
        /* lengthof(tab) */
        tab.0.len() as c_int,
    ) as *mut bytea
}

/*
 * Fetch index's statistical data into *stats
 *
 * Note: in the result, nPendingPages can be trusted to be up-to-date,
 * as can ginVersion; but the other fields are as of the last VACUUM.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginGetStats(index: Relation, stats: *mut GinStatsData) {
    let metabuffer: Buffer;
    let metapage: Page;
    let metadata: *mut GinMetaPageData;

    metabuffer = ReadBuffer(index, GIN_METAPAGE_BLKNO as BlockNumber);
    LockBuffer(metabuffer, GIN_SHARE as BufferLockMode);
    metapage = BufferGetPage(metabuffer);
    metadata = GinPageGetMeta(metapage);

    (*stats).nPendingPages = (*metadata).nPendingPages;
    (*stats).nTotalPages = (*metadata).nTotalPages;
    (*stats).nEntryPages = (*metadata).nEntryPages;
    (*stats).nDataPages = (*metadata).nDataPages;
    (*stats).nEntries = (*metadata).nEntries;
    (*stats).ginVersion = (*metadata).ginVersion;

    UnlockReleaseBuffer(metabuffer);
}

/*
 * Write the given statistics to the index's metapage
 *
 * Note: nPendingPages and ginVersion are *not* copied over
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginUpdateStats(
    index: Relation,
    stats: *const GinStatsData,
    is_build: bool,
) {
    let metabuffer: Buffer;
    let metapage: Page;
    let metadata: *mut GinMetaPageData;

    metabuffer = ReadBuffer(index, GIN_METAPAGE_BLKNO as BlockNumber);
    LockBuffer(metabuffer, GIN_EXCLUSIVE as BufferLockMode);
    metapage = BufferGetPage(metabuffer);
    metadata = GinPageGetMeta(metapage);

    START_CRIT_SECTION();

    (*metadata).nTotalPages = (*stats).nTotalPages;
    (*metadata).nEntryPages = (*stats).nEntryPages;
    (*metadata).nDataPages = (*stats).nDataPages;
    (*metadata).nEntries = (*stats).nEntries;

    /*
     * Set pd_lower just past the end of the metadata.  This is essential,
     * because without doing so, metadata will be lost if xlog.c compresses
     * the page.  (We must do this here because pre-v11 versions of PG did not
     * set the metapage's pd_lower correctly, so a pg_upgraded index might
     * contain the wrong value.)
     */
    (*(metapage as PageHeader)).pd_lower = (metadata as *mut c_char)
        .add(size_of::<GinMetaPageData>())
        .offset_from(metapage as *mut c_char) as uint16;

    MarkBufferDirty(metabuffer);

    if RelationNeedsWAL(index) && !is_build {
        let recptr: XLogRecPtr;
        /*
         * uninitialized in the C: its padding bytes reach the WAL record.
         * Zeroed here so that they are deterministic.
         */
        let mut data: MaybeUninit<ginxlogUpdateMeta> = MaybeUninit::zeroed();
        let datap: *mut ginxlogUpdateMeta = data.as_mut_ptr();

        (*datap).locator = (*index).rd_locator;
        (*datap).ntuples = 0;
        /* data.newRightlink = data.prevTail = InvalidBlockNumber; */
        (*datap).prevTail = InvalidBlockNumber;
        (*datap).newRightlink = (*datap).prevTail;
        memcpy(
            (&raw mut (*datap).metadata) as *mut c_void,
            metadata as *const c_void,
            size_of::<GinMetaPageData>(),
        );

        XLogBeginInsert();
        XLogRegisterData(
            datap as *const c_void,
            size_of::<ginxlogUpdateMeta>() as uint32,
        );
        XLogRegisterBuffer(0, metabuffer, (REGBUF_WILL_INIT | REGBUF_STANDARD) as uint8);

        recptr = XLogInsert(RM_GIN_ID as RmgrId, XLOG_GIN_UPDATE_META_PAGE as uint8);
        PageSetLSN(metapage, recptr);
    }

    END_CRIT_SECTION();

    UnlockReleaseBuffer(metabuffer);
}

/*
 *	ginbuildphasename() -- Return name of index build phase.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginbuildphasename(phasenum: int64) -> *mut c_char {
    match phasenum {
        x if x == PROGRESS_CREATEIDX_SUBPHASE_INITIALIZE as int64 => {
            c"initializing".as_ptr() as *mut c_char
        }
        x if x == PROGRESS_GIN_PHASE_INDEXBUILD_TABLESCAN as int64 => {
            c"scanning table".as_ptr() as *mut c_char
        }
        x if x == PROGRESS_GIN_PHASE_PERFORMSORT_1 as int64 => {
            c"sorting tuples (workers)".as_ptr() as *mut c_char
        }
        x if x == PROGRESS_GIN_PHASE_MERGE_1 as int64 => {
            c"merging tuples (workers)".as_ptr() as *mut c_char
        }
        x if x == PROGRESS_GIN_PHASE_PERFORMSORT_2 as int64 => {
            c"sorting tuples".as_ptr() as *mut c_char
        }
        x if x == PROGRESS_GIN_PHASE_MERGE_2 as int64 => c"merging tuples".as_ptr() as *mut c_char,
        _ => null_mut(),
    }
}
