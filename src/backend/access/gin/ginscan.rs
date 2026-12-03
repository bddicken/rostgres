/*-------------------------------------------------------------------------
 *
 * ginscan.rs
 *	  routines to manage scans of inverted index relations
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *			src/backend/access/gin/ginscan.rs
 *
 * Ported from ginscan.c.
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(ginbeginscan(_, _, _));
pg_check_decl!(ginFreeScanKeys(_));
pg_check_decl!(ginNewScanKey(_));
pg_check_decl!(ginrescan(_, _, _, _, _));
pg_check_decl!(ginendscan(_));

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginbeginscan(
    rel: Relation,
    nkeys: c_int,
    norderbys: c_int,
) -> IndexScanDesc {
    let scan: IndexScanDesc;
    let so: GinScanOpaque;

    /* no order by operators allowed */
    Assert!(norderbys == 0);

    scan = RelationGetIndexScan(rel, nkeys, norderbys);

    /* allocate private workspace */
    so = palloc_object::<GinScanOpaqueData>();
    (*so).keys = null_mut();
    (*so).nkeys = 0;
    (*so).tempCtx = AllocSetContextCreate(
        CurrentMemoryContext,
        c"Gin scan temporary context",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    (*so).keyCtx = AllocSetContextCreate(
        CurrentMemoryContext,
        c"Gin scan key context",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    initGinState(&raw mut (*so).ginstate, (*scan).indexRelation);

    (*scan).opaque = so as *mut c_void;

    scan
}

/*
 * Create a new GinScanEntry, unless an equivalent one already exists,
 * in which case just return it
 */
#[allow(clippy::too_many_arguments)]
unsafe fn ginFillScanEntry(
    so: GinScanOpaque,
    attnum: OffsetNumber,
    strategy: StrategyNumber,
    searchMode: int32,
    queryKey: Datum,
    queryCategory: GinNullCategory,
    isPartialMatch: bool,
    extra_data: Pointer,
) -> GinScanEntry {
    let ginstate: *mut GinState = &raw mut (*so).ginstate;
    let scanEntry: GinScanEntry;
    let mut i: uint32;

    /*
     * Look for an existing equivalent entry.
     *
     * Entries with non-null extra_data are never considered identical, since
     * we can't know exactly what the opclass might be doing with that.
     *
     * Also, give up de-duplication once we have 100 entries.  That avoids
     * spending O(N^2) time on probably-fruitless de-duplication of large
     * search-key sets.  The threshold of 100 is arbitrary but matches
     * predtest.c's threshold for what's a large array.
     */
    if extra_data.is_null() && (*so).totalentries < 100 {
        i = 0;
        while i < (*so).totalentries {
            let prevEntry: GinScanEntry = *(*so).entries.add(i as usize);

            if (*prevEntry).extra_data.is_null()
                && (*prevEntry).isPartialMatch == isPartialMatch
                && (*prevEntry).strategy == strategy
                && (*prevEntry).searchMode == searchMode
                && (*prevEntry).attnum == attnum
                && ginCompareEntries(
                    ginstate,
                    attnum,
                    (*prevEntry).queryKey,
                    (*prevEntry).queryCategory,
                    queryKey,
                    queryCategory,
                ) == 0
            {
                /* Successful match */
                return prevEntry;
            }
            i += 1;
        }
    }

    /* Nope, create a new entry */
    scanEntry = palloc_object::<GinScanEntryData>();
    (*scanEntry).queryKey = queryKey;
    (*scanEntry).queryCategory = queryCategory;
    (*scanEntry).isPartialMatch = isPartialMatch;
    (*scanEntry).extra_data = extra_data;
    (*scanEntry).strategy = strategy;
    (*scanEntry).searchMode = searchMode;
    (*scanEntry).attnum = attnum;

    (*scanEntry).buffer = InvalidBuffer;
    ItemPointerSetMin(&raw mut (*scanEntry).curItem);
    (*scanEntry).matchBitmap = null_mut();
    (*scanEntry).matchIterator = null_mut();
    (*scanEntry).matchResult.blockno = InvalidBlockNumber;
    (*scanEntry).matchNtuples = -1;
    (*scanEntry).list = null_mut();
    (*scanEntry).nlist = 0;
    (*scanEntry).offset = InvalidOffsetNumber;
    (*scanEntry).isFinished = false;
    (*scanEntry).reduceResult = false;

    /* Add it to so's array */
    if (*so).totalentries >= (*so).allocentries {
        (*so).allocentries = (*so).allocentries.wrapping_mul(2);
        (*so).entries = repalloc_array::<GinScanEntry>((*so).entries, (*so).allocentries as Size);
    }
    /* so->entries[so->totalentries++] = scanEntry; */
    *(*so).entries.add((*so).totalentries as usize) = scanEntry;
    (*so).totalentries = (*so).totalentries.wrapping_add(1);

    scanEntry
}

/*
 * Append hidden scan entry of given category to the scan key.
 *
 * NB: this had better be called at most once per scan key, since
 * ginFillScanKey leaves room for only one hidden entry.  Currently,
 * it seems sufficiently clear that this is true that we don't bother
 * with any cross-check logic.
 */
unsafe fn ginScanKeyAddHiddenEntry(
    so: GinScanOpaque,
    key: GinScanKey,
    queryCategory: GinNullCategory,
) {
    /* int i = key->nentries++; */
    let i: c_int = (*key).nentries as c_int;
    (*key).nentries = (*key).nentries.wrapping_add(1);

    /* strategy is of no interest because this is not a partial-match item */
    *(*key).scanEntry.offset(i as isize) = ginFillScanEntry(
        so,
        (*key).attnum,
        InvalidStrategy,
        (*key).searchMode,
        0 as Datum,
        queryCategory,
        false,
        null_mut(),
    );
}

/*
 * Initialize the next GinScanKey using the output from the extractQueryFn
 */
#[allow(clippy::too_many_arguments)]
unsafe fn ginFillScanKey(
    so: GinScanOpaque,
    attnum: OffsetNumber,
    strategy: StrategyNumber,
    searchMode: int32,
    query: Datum,
    nQueryValues: uint32,
    queryValues: *mut Datum,
    queryCategories: *mut GinNullCategory,
    partial_matches: *mut bool,
    extra_data: *mut Pointer,
) {
    /* GinScanKey key = &(so->keys[so->nkeys++]); */
    let key: GinScanKey = (*so).keys.add((*so).nkeys as usize);
    (*so).nkeys = (*so).nkeys.wrapping_add(1);
    let ginstate: *mut GinState = &raw mut (*so).ginstate;
    let mut i: uint32;

    (*key).nentries = nQueryValues;
    (*key).nuserentries = nQueryValues;

    /* Allocate one extra array slot for possible "hidden" entry */
    (*key).scanEntry = palloc_array::<GinScanEntry>(nQueryValues.wrapping_add(1) as Size);
    (*key).entryRes = palloc0_array::<GinTernaryValue>(nQueryValues.wrapping_add(1) as Size);

    (*key).query = query;
    (*key).queryValues = queryValues;
    (*key).queryCategories = queryCategories;
    (*key).extra_data = extra_data;
    (*key).strategy = strategy;
    (*key).searchMode = searchMode;
    (*key).attnum = attnum;

    /*
     * Initially, scan keys of GIN_SEARCH_MODE_ALL mode are marked
     * excludeOnly.  This might get changed later.
     */
    (*key).excludeOnly = searchMode == GIN_SEARCH_MODE_ALL;

    ItemPointerSetMin(&raw mut (*key).curItem);
    (*key).curItemMatches = false;
    (*key).recheckCurItem = false;
    (*key).isFinished = false;
    (*key).nrequired = 0;
    (*key).nadditional = 0;
    (*key).requiredEntries = null_mut();
    (*key).additionalEntries = null_mut();

    ginInitConsistentFunction(ginstate, key);

    /* Set up normal scan entries using extractQueryFn's outputs */
    i = 0;
    while i < nQueryValues {
        let queryKey: Datum;
        let queryCategory: GinNullCategory;
        let isPartialMatch: bool;
        let this_extra: Pointer;

        queryKey = *queryValues.add(i as usize);
        queryCategory = *queryCategories.add(i as usize);
        isPartialMatch = if *(&raw const (*ginstate).canPartialMatch)
            .cast::<bool>()
            .offset((attnum as c_int - 1) as isize)
            && !partial_matches.is_null()
        {
            *partial_matches.add(i as usize)
        } else {
            false
        };
        this_extra = if !extra_data.is_null() {
            *extra_data.add(i as usize)
        } else {
            null_mut()
        };

        *(*key).scanEntry.add(i as usize) = ginFillScanEntry(
            so,
            attnum,
            strategy,
            searchMode,
            queryKey,
            queryCategory,
            isPartialMatch,
            this_extra,
        );
        i += 1;
    }

    /*
     * For GIN_SEARCH_MODE_INCLUDE_EMPTY and GIN_SEARCH_MODE_EVERYTHING search
     * modes, we add the "hidden" entry immediately.  GIN_SEARCH_MODE_ALL is
     * handled later, since we might be able to omit the hidden entry for it.
     */
    if searchMode == GIN_SEARCH_MODE_INCLUDE_EMPTY {
        ginScanKeyAddHiddenEntry(so, key, GIN_CAT_EMPTY_ITEM as GinNullCategory);
    } else if searchMode == GIN_SEARCH_MODE_EVERYTHING {
        ginScanKeyAddHiddenEntry(so, key, GIN_CAT_EMPTY_QUERY as GinNullCategory);
    }
}

/*
 * Release current scan keys, if any.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginFreeScanKeys(so: GinScanOpaque) {
    let mut i: uint32;

    if (*so).keys.is_null() {
        return;
    }

    i = 0;
    while i < (*so).totalentries {
        let entry: GinScanEntry = *(*so).entries.add(i as usize);

        if (*entry).buffer != InvalidBuffer {
            ReleaseBuffer((*entry).buffer);
        }
        if !(*entry).list.is_null() {
            pfree((*entry).list as *mut c_void);
        }
        if !(*entry).matchIterator.is_null() {
            tbm_end_private_iterate((*entry).matchIterator);
        }
        if !(*entry).matchBitmap.is_null() {
            tbm_free((*entry).matchBitmap);
        }
        i += 1;
    }

    MemoryContextReset((*so).keyCtx);

    (*so).keys = null_mut();
    (*so).nkeys = 0;
    (*so).entries = null_mut();
    (*so).totalentries = 0;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginNewScanKey(scan: IndexScanDesc) {
    pg_func!(ginNewScanKey);
    let scankey: ScanKey = (*scan).keyData;
    let so: GinScanOpaque = (*scan).opaque as GinScanOpaque;
    let mut i: c_int;
    let mut numExcludeOnly: c_int;
    let mut hasNullQuery: bool = false;
    let mut attrHasNormalScan: [bool; INDEX_MAX_KEYS as usize] = [false; INDEX_MAX_KEYS as usize];
    let oldCtx: MemoryContext;

    /*
     * Allocate all the scan key information in the key context. (If
     * extractQuery leaks anything there, it won't be reset until the end of
     * scan or rescan, but that's OK.)
     */
    oldCtx = MemoryContextSwitchTo((*so).keyCtx);

    /* if no scan keys provided, allocate extra EVERYTHING GinScanKey */
    (*so).keys =
        palloc((Max((*scan).numberOfKeys, 1) as Size).wrapping_mul(size_of::<GinScanKeyData>()))
            as GinScanKey;
    (*so).nkeys = 0;

    /* initialize expansible array of GinScanEntry pointers */
    (*so).totalentries = 0;
    (*so).allocentries = 32;
    (*so).entries = palloc(((*so).allocentries as Size).wrapping_mul(size_of::<GinScanEntry>()))
        as *mut GinScanEntry;

    (*so).isVoidRes = false;

    i = 0;
    while i < (*scan).numberOfKeys {
        let skey: ScanKey = scankey.offset(i as isize);
        let queryValues: *mut Datum;
        let mut nQueryValues: int32 = 0;
        let mut partial_matches: *mut bool = null_mut();
        let mut extra_data: *mut Pointer = null_mut();
        let mut nullFlags: *mut bool = null_mut();
        let categories: *mut GinNullCategory;
        let mut searchMode: int32 = GIN_SEARCH_MODE_DEFAULT;

        /*
         * We assume that GIN-indexable operators are strict, so a null query
         * argument means an unsatisfiable query.
         */
        if ((*skey).sk_flags & SK_ISNULL) != 0 {
            (*so).isVoidRes = true;
            break;
        }

        /* OK to call the extractQueryFn */
        queryValues = DatumGetPointer(FunctionCall7Coll(
            (&raw mut (*so).ginstate.extractQueryFn)
                .cast::<FmgrInfo>()
                .offset(((*skey).sk_attno as c_int - 1) as isize),
            *(&raw const (*so).ginstate.supportCollation)
                .cast::<Oid>()
                .offset(((*skey).sk_attno as c_int - 1) as isize),
            (*skey).sk_argument,
            PointerGetDatum(&raw mut nQueryValues),
            UInt16GetDatum((*skey).sk_strategy),
            PointerGetDatum(&raw mut partial_matches),
            PointerGetDatum(&raw mut extra_data),
            PointerGetDatum(&raw mut nullFlags),
            PointerGetDatum(&raw mut searchMode),
        )) as *mut Datum;

        /*
         * If bogus searchMode is returned, treat as GIN_SEARCH_MODE_ALL; note
         * in particular we don't allow extractQueryFn to select
         * GIN_SEARCH_MODE_EVERYTHING.
         */
        if searchMode < GIN_SEARCH_MODE_DEFAULT || searchMode > GIN_SEARCH_MODE_ALL {
            searchMode = GIN_SEARCH_MODE_ALL;
        }

        /* Non-default modes require the index to have placeholders */
        if searchMode != GIN_SEARCH_MODE_DEFAULT {
            hasNullQuery = true;
        }

        /*
         * In default mode, no keys means an unsatisfiable query.
         */
        if queryValues.is_null() || nQueryValues <= 0 {
            if searchMode == GIN_SEARCH_MODE_DEFAULT {
                (*so).isVoidRes = true;
                break;
            }
            nQueryValues = 0; /* ensure sane value */
        }

        /*
         * Create GinNullCategory representation.  If the extractQueryFn
         * didn't create a nullFlags array, we assume everything is non-null.
         * While at it, detect whether any null keys are present.
         */
        categories = palloc0((nQueryValues as Size).wrapping_mul(size_of::<GinNullCategory>()))
            as *mut GinNullCategory;
        if !nullFlags.is_null() {
            let mut j: int32;

            j = 0;
            while j < nQueryValues {
                if *nullFlags.add(j as usize) {
                    *categories.add(j as usize) = GIN_CAT_NULL_KEY as GinNullCategory;
                    hasNullQuery = true;
                }
                j += 1;
            }
        }

        ginFillScanKey(
            so,
            (*skey).sk_attno as OffsetNumber,
            (*skey).sk_strategy,
            searchMode,
            (*skey).sk_argument,
            nQueryValues as uint32,
            queryValues,
            categories,
            partial_matches,
            extra_data,
        );

        /* Remember if we had any non-excludeOnly keys */
        if searchMode != GIN_SEARCH_MODE_ALL {
            *(&raw mut attrHasNormalScan)
                .cast::<bool>()
                .offset(((*skey).sk_attno as c_int - 1) as isize) = true;
        }
        i += 1;
    }

    /*
     * Processing GIN_SEARCH_MODE_ALL scan keys requires us to make a second
     * pass over the scan keys.  Above we marked each such scan key as
     * excludeOnly.  If the involved column has any normal (not excludeOnly)
     * scan key as well, then we can leave it like that.  Otherwise, one
     * excludeOnly scan key must receive a GIN_CAT_EMPTY_QUERY hidden entry
     * and be set to normal (excludeOnly = false).
     */
    numExcludeOnly = 0;
    i = 0;
    while (i as uint32) < (*so).nkeys {
        let key: GinScanKey = (*so).keys.offset(i as isize);
        let normal: *mut bool = (&raw mut attrHasNormalScan)
            .cast::<bool>()
            .offset(((*key).attnum as c_int - 1) as isize);

        if (*key).searchMode != GIN_SEARCH_MODE_ALL {
            i += 1;
            continue;
        }

        if !*normal {
            (*key).excludeOnly = false;
            ginScanKeyAddHiddenEntry(so, key, GIN_CAT_EMPTY_QUERY as GinNullCategory);
            *normal = true;
        } else {
            numExcludeOnly += 1;
        }
        i += 1;
    }

    /*
     * If we left any excludeOnly scan keys as-is, move them to the end of the
     * scan key array: they must appear after normal key(s).
     */
    if numExcludeOnly > 0 {
        let tmpkeys: GinScanKey;
        let mut iNormalKey: c_int;
        let mut iExcludeOnly: c_int;

        /* We'd better have made at least one normal key */
        Assert!((numExcludeOnly as uint32) < (*so).nkeys);
        /* Make a temporary array to hold the re-ordered scan keys */
        tmpkeys =
            palloc(((*so).nkeys as Size).wrapping_mul(size_of::<GinScanKeyData>())) as GinScanKey;
        /* Re-order the keys ... */
        iNormalKey = 0;
        iExcludeOnly = ((*so).nkeys).wrapping_sub(numExcludeOnly as uint32) as c_int;
        i = 0;
        while (i as uint32) < (*so).nkeys {
            let key: GinScanKey = (*so).keys.offset(i as isize);

            if (*key).excludeOnly {
                memcpy(
                    tmpkeys.offset(iExcludeOnly as isize) as *mut c_void,
                    key as *const c_void,
                    size_of::<GinScanKeyData>(),
                );
                iExcludeOnly += 1;
            } else {
                memcpy(
                    tmpkeys.offset(iNormalKey as isize) as *mut c_void,
                    key as *const c_void,
                    size_of::<GinScanKeyData>(),
                );
                iNormalKey += 1;
            }
            i += 1;
        }
        Assert!(iNormalKey as uint32 == (*so).nkeys.wrapping_sub(numExcludeOnly as uint32));
        Assert!(iExcludeOnly as uint32 == (*so).nkeys);
        /* ... and copy them back to so->keys[] */
        memcpy(
            (*so).keys as *mut c_void,
            tmpkeys as *const c_void,
            ((*so).nkeys as Size).wrapping_mul(size_of::<GinScanKeyData>()),
        );
        pfree(tmpkeys as *mut c_void);
    }

    /*
     * If there are no regular scan keys, generate an EVERYTHING scankey to
     * drive a full-index scan.
     */
    if (*so).nkeys == 0 && !(*so).isVoidRes {
        hasNullQuery = true;
        ginFillScanKey(
            so,
            FirstOffsetNumber,
            InvalidStrategy,
            GIN_SEARCH_MODE_EVERYTHING,
            0 as Datum,
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        );
    }

    /*
     * If the index is version 0, it may be missing null and placeholder
     * entries, which would render searches for nulls and full-index scans
     * unreliable.  Throw an error if so.
     */
    if hasNullQuery && !(*so).isVoidRes {
        let mut ginStats: MaybeUninit<GinStatsData> = MaybeUninit::uninit();

        ginGetStats((*scan).indexRelation, ginStats.as_mut_ptr());
        if (*ginStats.as_ptr()).ginVersion < 1 {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("old GIN indexes do not support whole-index scans nor searches for nulls"),
                errhint!(
                    "To fix this, do REINDEX INDEX \"%s\".",
                    RelationGetRelationName((*scan).indexRelation)
                )
            );
        }
    }

    MemoryContextSwitchTo(oldCtx);

    pgstat_count_index_scan((*scan).indexRelation);
    if !(*scan).instrument.is_null() {
        (*(*scan).instrument).nsearches = (*(*scan).instrument).nsearches.wrapping_add(1);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginrescan(
    scan: IndexScanDesc,
    scankey: ScanKey,
    _nscankeys: c_int,
    _orderbys: ScanKey,
    _norderbys: c_int,
) {
    let so: GinScanOpaque = (*scan).opaque as GinScanOpaque;

    ginFreeScanKeys(so);

    if !scankey.is_null() && (*scan).numberOfKeys > 0 {
        memcpy(
            (*scan).keyData as *mut c_void,
            scankey as *const c_void,
            ((*scan).numberOfKeys as Size).wrapping_mul(size_of::<ScanKeyData>()),
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginendscan(scan: IndexScanDesc) {
    let so: GinScanOpaque = (*scan).opaque as GinScanOpaque;

    ginFreeScanKeys(so);

    MemoryContextDelete((*so).tempCtx);
    MemoryContextDelete((*so).keyCtx);

    pfree(so as *mut c_void);
}
