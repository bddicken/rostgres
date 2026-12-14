/*-------------------------------------------------------------------------
 *
 * tuplesortvariants.rs
 *	  Implementation of tuple sorting variants.
 *
 * This module handles the sorting of heap tuples, index tuples, or single
 * Datums.  The implementation is based on the generalized tuple sorting
 * facility given in tuplesort.c.  Support other kinds of sortable objects
 * could be easily added here, another module, or even an extension.
 *
 *
 * Copyright (c) 2022-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/utils/sort/tuplesortvariants.rs
 *
 * Ported from tuplesortvariants.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{offset_of, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

use crate::tuplesort::{
    apply_sort_comparator_fast, ssup_datum_int32_cmp, ssup_datum_signed_cmp,
    ssup_datum_unsigned_cmp, tuplesort_gettuple_fast, tuplesort_puttuple_fast,
};

pg_check_decl!(tuplesort_begin_heap(_, _, _, _, _, _, _, _, _));
pg_check_decl!(tuplesort_begin_cluster(_, _, _, _, _));
pg_check_decl!(tuplesort_begin_index_btree(_, _, _, _, _, _, _));
pg_check_decl!(tuplesort_begin_index_hash(_, _, _, _, _, _, _, _));
pg_check_decl!(tuplesort_begin_index_gist(_, _, _, _, _));
pg_check_decl!(tuplesort_begin_index_brin(_, _, _));
pg_check_decl!(tuplesort_begin_index_gin(_, _, _, _, _));
pg_check_decl!(tuplesort_begin_datum(_, _, _, _, _, _, _));
pg_check_decl!(tuplesort_puttupleslot(_, _));
pg_check_decl!(tuplesort_putheaptuple(_, _));
pg_check_decl!(tuplesort_putindextuplevalues(_, _, _, _, _));
pg_check_decl!(tuplesort_putbrintuple(_, _, _));
pg_check_decl!(tuplesort_putgintuple(_, _, _));
pg_check_decl!(tuplesort_putdatum(_, _, _));
pg_check_decl!(tuplesort_gettupleslot(_, _, _, _, _));
pg_check_decl!(tuplesort_getheaptuple(_, _));
pg_check_decl!(tuplesort_getindextuple(_, _));
pg_check_decl!(tuplesort_getbrintuple(_, _, _));
pg_check_decl!(tuplesort_getgintuple(_, _, _));
pg_check_decl!(tuplesort_getdatum(_, _, _, _, _, _));

/*
 * sort-type codes for sort__start probes
 *
 * #define HEAP_SORT		0
 * #define INDEX_SORT		1
 * #define DATUM_SORT		2
 * #define CLUSTER_SORT	3
 *
 * They are used only as arguments of TRACE_POSTGRESQL_SORT_START(), which
 * (as every probe in a build without dtrace) expands to "do {} while (0)"
 * and evaluates none of its arguments.  The probes are kept below as
 * comments, in place.
 */

/*
 * Data structure pointed by "TuplesortPublic.arg" for the CLUSTER case.  Set by
 * the tuplesort_begin_cluster.
 */
#[repr(C)]
struct TuplesortClusterArg {
    tupDesc: TupleDesc,

    indexInfo: *mut IndexInfo, /* info about index being used for reference */
    estate: *mut EState,       /* for evaluating index expressions */
}

/*
 * Data structure pointed by "TuplesortPublic.arg" for the IndexTuple case.
 * Set by tuplesort_begin_index_xxx and used only by the IndexTuple routines.
 */
#[repr(C)]
struct TuplesortIndexArg {
    heapRel: Relation,  /* table the index is being built on */
    indexRel: Relation, /* index being built */
}

/*
 * Data structure pointed by "TuplesortPublic.arg" for the index_btree subcase.
 */
#[repr(C)]
struct TuplesortIndexBTreeArg {
    index: TuplesortIndexArg,

    enforceUnique: bool,          /* complain if we find duplicate tuples */
    uniqueNullsNotDistinct: bool, /* unique constraint null treatment */
}

/*
 * Data structure pointed by "TuplesortPublic.arg" for the index_hash subcase.
 */
#[repr(C)]
struct TuplesortIndexHashArg {
    index: TuplesortIndexArg,

    high_mask: uint32, /* masks for sortable part of hash code */
    low_mask: uint32,
    max_buckets: uint32,
}

/*
 * Data structure pointed by "TuplesortPublic.arg" for the Datum case.
 * Set by tuplesort_begin_datum and used only by the DatumTuple routines.
 */
#[repr(C)]
struct TuplesortDatumArg {
    /* the datatype oid of Datum's to be sorted */
    datumType: Oid,
    /* we need typelen in order to know how to copy the Datums. */
    datumTypeLen: c_int,
}

/*
 * Computing BrinTuple size with only the tuple is difficult, so we want to track
 * the length referenced by the SortTuple. That's what BrinSortTuple is meant
 * to do - it's essentially a BrinTuple prefixed by its length.
 */
#[repr(C)]
struct BrinSortTuple {
    tuplen: Size,
    tuple: BrinTuple,
}

/* Size of the BrinSortTuple, given length of the BrinTuple. */
/* #define BRINSORTTUPLE_SIZE(len)		(offsetof(BrinSortTuple, tuple) + (len)) */
#[inline(always)]
fn BRINSORTTUPLE_SIZE(len: Size) -> Size {
    offset_of!(BrinSortTuple, tuple).wrapping_add(len)
}

/// `sortopt & TUPLESORT_RANDOMACCESS ? 't' : 'f'`, an int for `%c`.
#[inline(always)]
fn random_access_char(sortopt: c_int) -> c_int {
    if (sortopt & TUPLESORT_RANDOMACCESS) != 0 {
        b't' as c_int
    } else {
        b'f' as c_int
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_begin_heap(
    tupDesc: TupleDesc,
    nkeys: c_int,
    attNums: *mut AttrNumber,
    sortOperators: *mut Oid,
    sortCollations: *mut Oid,
    nullsFirstFlags: *mut bool,
    workMem: c_int,
    coordinate: SortCoordinate,
    sortopt: c_int,
) -> *mut Tuplesortstate {
    pg_func!(tuplesort_begin_heap);
    let state: *mut Tuplesortstate = tuplesort_begin_common(workMem, coordinate, sortopt);
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let oldcontext: MemoryContext;
    let mut i: c_int;

    oldcontext = MemoryContextSwitchTo((*base).maincontext);

    Assert!(nkeys > 0);

    if trace_sort {
        elog!(
            LOG,
            "begin tuple sort: nkeys = %d, workMem = %d, randomAccess = %c",
            nkeys,
            workMem,
            random_access_char(sortopt)
        );
    }

    (*base).nKeys = nkeys;

    /*
     * TRACE_POSTGRESQL_SORT_START(HEAP_SORT,
     *                             false,	/* no unique check */
     *                             nkeys,
     *                             workMem,
     *                             sortopt & TUPLESORT_RANDOMACCESS,
     *                             PARALLEL_SORT(coordinate));
     */

    (*base).removeabbrev = Some(removeabbrev_heap);
    (*base).comparetup = Some(comparetup_heap);
    (*base).comparetup_tiebreak = Some(comparetup_heap_tiebreak);
    (*base).writetup = Some(writetup_heap);
    (*base).readtup = Some(readtup_heap);
    (*base).haveDatum1 = true;
    (*base).arg = tupDesc.cast::<c_void>(); /* assume we need not copy tupDesc */

    /* Prepare SortSupport data for each column */
    (*base).sortKeys =
        palloc0((nkeys as Size).wrapping_mul(size_of::<SortSupportData>())) as SortSupport;

    i = 0;
    while i < nkeys {
        let sortKey: SortSupport = (*base).sortKeys.offset(i as isize);

        Assert!(*attNums.offset(i as isize) != 0);
        Assert!(*sortOperators.offset(i as isize) != 0);

        (*sortKey).ssup_cxt = CurrentMemoryContext;
        (*sortKey).ssup_collation = *sortCollations.offset(i as isize);
        (*sortKey).ssup_nulls_first = *nullsFirstFlags.offset(i as isize);
        (*sortKey).ssup_attno = *attNums.offset(i as isize);
        /* Convey if abbreviation optimization is applicable in principle */
        (*sortKey).abbreviate = i == 0 && (*base).haveDatum1;

        PrepareSortSupportFromOrderingOp(*sortOperators.offset(i as isize), sortKey);
        i += 1;
    }

    /*
     * The "onlyKey" optimization cannot be used with abbreviated keys, since
     * tie-breaker comparisons may be required.  Typically, the optimization
     * is only of value to pass-by-value types anyway, whereas abbreviated
     * keys are typically only of value to pass-by-reference types.
     */
    if nkeys == 1 && (*(*base).sortKeys).abbrev_converter.is_none() {
        (*base).onlyKey = (*base).sortKeys;
    }

    MemoryContextSwitchTo(oldcontext);

    state
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_begin_cluster(
    tupDesc: TupleDesc,
    indexRel: Relation,
    workMem: c_int,
    coordinate: SortCoordinate,
    sortopt: c_int,
) -> *mut Tuplesortstate {
    pg_func!(tuplesort_begin_cluster);
    let state: *mut Tuplesortstate = tuplesort_begin_common(workMem, coordinate, sortopt);
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let indexScanKey: BTScanInsert;
    let oldcontext: MemoryContext;
    let arg: *mut TuplesortClusterArg;
    let mut i: c_int;

    Assert!((*(*indexRel).rd_rel).relam == BTREE_AM_OID as Oid);

    oldcontext = MemoryContextSwitchTo((*base).maincontext);
    arg = palloc0_object::<TuplesortClusterArg>();

    if trace_sort {
        elog!(
            LOG,
            "begin tuple sort: nkeys = %d, workMem = %d, randomAccess = %c",
            RelationGetNumberOfAttributes(indexRel) as c_int,
            workMem,
            random_access_char(sortopt)
        );
    }

    (*base).nKeys = IndexRelationGetNumberOfKeyAttributes(indexRel) as c_int;

    /*
     * TRACE_POSTGRESQL_SORT_START(CLUSTER_SORT,
     *                             false,	/* no unique check */
     *                             base->nKeys,
     *                             workMem,
     *                             sortopt & TUPLESORT_RANDOMACCESS,
     *                             PARALLEL_SORT(coordinate));
     */

    (*base).removeabbrev = Some(removeabbrev_cluster);
    (*base).comparetup = Some(comparetup_cluster);
    (*base).comparetup_tiebreak = Some(comparetup_cluster_tiebreak);
    (*base).writetup = Some(writetup_cluster);
    (*base).readtup = Some(readtup_cluster);
    (*base).freestate = Some(freestate_cluster);
    (*base).arg = arg.cast::<c_void>();

    (*arg).indexInfo = BuildIndexInfo(indexRel);

    /*
     * If we don't have a simple leading attribute, we don't currently
     * initialize datum1, so disable optimizations that require it.
     */
    #[allow(clippy::needless_bool_assign)] /* kept as the C writes it */
    if (*(*arg).indexInfo).ii_IndexAttrNumbers[0] == 0 {
        (*base).haveDatum1 = false;
    } else {
        (*base).haveDatum1 = true;
    }

    (*arg).tupDesc = tupDesc; /* assume we need not copy tupDesc */

    indexScanKey = _bt_mkscankey(indexRel, null_mut());

    if !(*(*arg).indexInfo).ii_Expressions.is_null() {
        let slot: *mut TupleTableSlot;
        let econtext: *mut ExprContext;

        /*
         * We will need to use FormIndexDatum to evaluate the index
         * expressions.  To do that, we need an EState, as well as a
         * TupleTableSlot to put the table tuples into.  The econtext's
         * scantuple has to point to that slot, too.
         */
        (*arg).estate = CreateExecutorState();
        slot = MakeSingleTupleTableSlot(tupDesc, &raw const TTSOpsHeapTuple);
        econtext = GetPerTupleExprContext((*arg).estate);
        (*econtext).ecxt_scantuple = slot;
    }

    /* Prepare SortSupport data for each column */
    (*base).sortKeys =
        palloc0(((*base).nKeys as Size).wrapping_mul(size_of::<SortSupportData>())) as SortSupport;

    i = 0;
    while i < (*base).nKeys {
        let sortKey: SortSupport = (*base).sortKeys.offset(i as isize);
        let scanKey: ScanKey = (&raw mut (*indexScanKey).scankeys)
            .cast::<ScanKeyData>()
            .offset(i as isize);
        let reverse: bool;

        (*sortKey).ssup_cxt = CurrentMemoryContext;
        (*sortKey).ssup_collation = (*scanKey).sk_collation;
        (*sortKey).ssup_nulls_first = ((*scanKey).sk_flags & SK_BT_NULLS_FIRST) != 0;
        (*sortKey).ssup_attno = (*scanKey).sk_attno;
        /* Convey if abbreviation optimization is applicable in principle */
        (*sortKey).abbreviate = i == 0 && (*base).haveDatum1;

        Assert!((*sortKey).ssup_attno != 0);

        reverse = ((*scanKey).sk_flags & SK_BT_DESC) != 0;

        PrepareSortSupportFromIndexRel(indexRel, reverse, sortKey);
        i += 1;
    }

    pfree(indexScanKey.cast::<c_void>());

    MemoryContextSwitchTo(oldcontext);

    state
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_begin_index_btree(
    heapRel: Relation,
    indexRel: Relation,
    enforceUnique: bool,
    uniqueNullsNotDistinct: bool,
    workMem: c_int,
    coordinate: SortCoordinate,
    sortopt: c_int,
) -> *mut Tuplesortstate {
    pg_func!(tuplesort_begin_index_btree);
    let state: *mut Tuplesortstate = tuplesort_begin_common(workMem, coordinate, sortopt);
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let indexScanKey: BTScanInsert;
    let arg: *mut TuplesortIndexBTreeArg;
    let oldcontext: MemoryContext;
    let mut i: c_int;

    oldcontext = MemoryContextSwitchTo((*base).maincontext);
    arg = palloc_object::<TuplesortIndexBTreeArg>();

    if trace_sort {
        elog!(
            LOG,
            "begin index sort: unique = %c, workMem = %d, randomAccess = %c",
            if enforceUnique {
                b't' as c_int
            } else {
                b'f' as c_int
            },
            workMem,
            random_access_char(sortopt)
        );
    }

    (*base).nKeys = IndexRelationGetNumberOfKeyAttributes(indexRel) as c_int;

    /*
     * TRACE_POSTGRESQL_SORT_START(INDEX_SORT,
     *                             enforceUnique,
     *                             base->nKeys,
     *                             workMem,
     *                             sortopt & TUPLESORT_RANDOMACCESS,
     *                             PARALLEL_SORT(coordinate));
     */

    (*base).removeabbrev = Some(removeabbrev_index);
    (*base).comparetup = Some(comparetup_index_btree);
    (*base).comparetup_tiebreak = Some(comparetup_index_btree_tiebreak);
    (*base).writetup = Some(writetup_index);
    (*base).readtup = Some(readtup_index);
    (*base).haveDatum1 = true;
    (*base).arg = arg.cast::<c_void>();

    (*arg).index.heapRel = heapRel;
    (*arg).index.indexRel = indexRel;
    (*arg).enforceUnique = enforceUnique;
    (*arg).uniqueNullsNotDistinct = uniqueNullsNotDistinct;

    indexScanKey = _bt_mkscankey(indexRel, null_mut());

    /* Prepare SortSupport data for each column */
    (*base).sortKeys =
        palloc0(((*base).nKeys as Size).wrapping_mul(size_of::<SortSupportData>())) as SortSupport;

    i = 0;
    while i < (*base).nKeys {
        let sortKey: SortSupport = (*base).sortKeys.offset(i as isize);
        let scanKey: ScanKey = (&raw mut (*indexScanKey).scankeys)
            .cast::<ScanKeyData>()
            .offset(i as isize);
        let reverse: bool;

        (*sortKey).ssup_cxt = CurrentMemoryContext;
        (*sortKey).ssup_collation = (*scanKey).sk_collation;
        (*sortKey).ssup_nulls_first = ((*scanKey).sk_flags & SK_BT_NULLS_FIRST) != 0;
        (*sortKey).ssup_attno = (*scanKey).sk_attno;
        /* Convey if abbreviation optimization is applicable in principle */
        (*sortKey).abbreviate = i == 0 && (*base).haveDatum1;

        Assert!((*sortKey).ssup_attno != 0);

        reverse = ((*scanKey).sk_flags & SK_BT_DESC) != 0;

        PrepareSortSupportFromIndexRel(indexRel, reverse, sortKey);
        i += 1;
    }

    pfree(indexScanKey.cast::<c_void>());

    MemoryContextSwitchTo(oldcontext);

    state
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_begin_index_hash(
    heapRel: Relation,
    indexRel: Relation,
    high_mask: uint32,
    low_mask: uint32,
    max_buckets: uint32,
    workMem: c_int,
    coordinate: SortCoordinate,
    sortopt: c_int,
) -> *mut Tuplesortstate {
    pg_func!(tuplesort_begin_index_hash);
    let state: *mut Tuplesortstate = tuplesort_begin_common(workMem, coordinate, sortopt);
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let oldcontext: MemoryContext;
    let arg: *mut TuplesortIndexHashArg;

    oldcontext = MemoryContextSwitchTo((*base).maincontext);
    arg = palloc_object::<TuplesortIndexHashArg>();

    if trace_sort {
        elog!(
            LOG,
            "begin index sort: high_mask = 0x%x, low_mask = 0x%x, max_buckets = 0x%x, workMem = %d, randomAccess = %c",
            high_mask,
            low_mask,
            max_buckets,
            workMem,
            random_access_char(sortopt)
        );
    }

    (*base).nKeys = 1; /* Only one sort column, the hash code */

    (*base).removeabbrev = Some(removeabbrev_index);
    (*base).comparetup = Some(comparetup_index_hash);
    (*base).comparetup_tiebreak = Some(comparetup_index_hash_tiebreak);
    (*base).writetup = Some(writetup_index);
    (*base).readtup = Some(readtup_index);
    (*base).haveDatum1 = true;
    (*base).arg = arg.cast::<c_void>();

    (*arg).index.heapRel = heapRel;
    (*arg).index.indexRel = indexRel;

    (*arg).high_mask = high_mask;
    (*arg).low_mask = low_mask;
    (*arg).max_buckets = max_buckets;

    MemoryContextSwitchTo(oldcontext);

    state
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_begin_index_gist(
    heapRel: Relation,
    indexRel: Relation,
    workMem: c_int,
    coordinate: SortCoordinate,
    sortopt: c_int,
) -> *mut Tuplesortstate {
    pg_func!(tuplesort_begin_index_gist);
    let state: *mut Tuplesortstate = tuplesort_begin_common(workMem, coordinate, sortopt);
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let oldcontext: MemoryContext;
    let arg: *mut TuplesortIndexBTreeArg;
    let mut i: c_int;

    oldcontext = MemoryContextSwitchTo((*base).maincontext);
    arg = palloc_object::<TuplesortIndexBTreeArg>();

    if trace_sort {
        elog!(
            LOG,
            "begin index sort: workMem = %d, randomAccess = %c",
            workMem,
            random_access_char(sortopt)
        );
    }

    (*base).nKeys = IndexRelationGetNumberOfKeyAttributes(indexRel) as c_int;

    (*base).removeabbrev = Some(removeabbrev_index);
    (*base).comparetup = Some(comparetup_index_btree);
    (*base).comparetup_tiebreak = Some(comparetup_index_btree_tiebreak);
    (*base).writetup = Some(writetup_index);
    (*base).readtup = Some(readtup_index);
    (*base).haveDatum1 = true;
    (*base).arg = arg.cast::<c_void>();

    (*arg).index.heapRel = heapRel;
    (*arg).index.indexRel = indexRel;
    (*arg).enforceUnique = false;
    (*arg).uniqueNullsNotDistinct = false;

    /* Prepare SortSupport data for each column */
    (*base).sortKeys =
        palloc0(((*base).nKeys as Size).wrapping_mul(size_of::<SortSupportData>())) as SortSupport;

    i = 0;
    while i < (*base).nKeys {
        let sortKey: SortSupport = (*base).sortKeys.offset(i as isize);

        (*sortKey).ssup_cxt = CurrentMemoryContext;
        (*sortKey).ssup_collation = *(*indexRel).rd_indcollation.offset(i as isize);
        (*sortKey).ssup_nulls_first = false;
        (*sortKey).ssup_attno = (i + 1) as AttrNumber;
        /* Convey if abbreviation optimization is applicable in principle */
        (*sortKey).abbreviate = i == 0 && (*base).haveDatum1;

        Assert!((*sortKey).ssup_attno != 0);

        /* Look for a sort support function */
        PrepareSortSupportFromGistIndexRel(indexRel, sortKey);
        i += 1;
    }

    MemoryContextSwitchTo(oldcontext);

    state
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_begin_index_brin(
    workMem: c_int,
    coordinate: SortCoordinate,
    sortopt: c_int,
) -> *mut Tuplesortstate {
    pg_func!(tuplesort_begin_index_brin);
    let state: *mut Tuplesortstate = tuplesort_begin_common(workMem, coordinate, sortopt);
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);

    if trace_sort {
        elog!(
            LOG,
            "begin index sort: workMem = %d, randomAccess = %c",
            workMem,
            random_access_char(sortopt)
        );
    }

    (*base).nKeys = 1; /* Only one sort column, the block number */

    (*base).removeabbrev = Some(removeabbrev_index_brin);
    (*base).comparetup = Some(comparetup_index_brin);
    (*base).writetup = Some(writetup_index_brin);
    (*base).readtup = Some(readtup_index_brin);
    (*base).haveDatum1 = true;
    (*base).arg = null_mut();

    state
}

#[unsafe(no_mangle)]
#[allow(unused_variables)] /* heapRel, as in the C */
pub unsafe extern "C" fn tuplesort_begin_index_gin(
    heapRel: Relation,
    indexRel: Relation,
    workMem: c_int,
    coordinate: SortCoordinate,
    sortopt: c_int,
) -> *mut Tuplesortstate {
    pg_func!(tuplesort_begin_index_gin);
    let state: *mut Tuplesortstate = tuplesort_begin_common(workMem, coordinate, sortopt);
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let oldcontext: MemoryContext;
    let mut i: c_int;
    let desc: TupleDesc = RelationGetDescr(indexRel);

    oldcontext = MemoryContextSwitchTo((*base).maincontext);

    #[cfg(TRACE_SORT)]
    if trace_sort {
        elog!(
            LOG,
            "begin index sort: workMem = %d, randomAccess = %c",
            workMem,
            random_access_char(sortopt)
        );
    }

    /*
     * Multi-column GIN indexes expand the row into a separate index entry for
     * attribute, and that's what we write into the tuplesort. But we still
     * need to initialize sortsupport for all the attributes.
     */
    (*base).nKeys = IndexRelationGetNumberOfKeyAttributes(indexRel) as c_int;

    /* Prepare SortSupport data for each column */
    (*base).sortKeys =
        palloc0(((*base).nKeys as Size).wrapping_mul(size_of::<SortSupportData>())) as SortSupport;

    i = 0;
    while i < (*base).nKeys {
        let sortKey: SortSupport = (*base).sortKeys.offset(i as isize);
        let att: Form_pg_attribute = TupleDescAttr(desc, i);
        let mut cmpFunc: Oid;

        (*sortKey).ssup_cxt = CurrentMemoryContext;
        (*sortKey).ssup_collation = *(*indexRel).rd_indcollation.offset(i as isize);
        (*sortKey).ssup_nulls_first = false;
        (*sortKey).ssup_attno = (i + 1) as AttrNumber;
        (*sortKey).abbreviate = false;

        Assert!((*sortKey).ssup_attno != 0);

        if !OidIsValid((*sortKey).ssup_collation) {
            (*sortKey).ssup_collation = DEFAULT_COLLATION_OID as Oid;
        }

        /*
         * If the compare proc isn't specified in the opclass definition, look
         * up the index key type's default btree comparator.
         */
        cmpFunc = index_getprocid(indexRel, (i + 1) as AttrNumber, GIN_COMPARE_PROC as uint16);
        if cmpFunc == InvalidOid {
            let typentry: *mut TypeCacheEntry;

            typentry = lookup_type_cache((*att).atttypid, TYPECACHE_CMP_PROC_FINFO);
            if !OidIsValid((*typentry).cmp_proc_finfo.fn_oid) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_FUNCTION),
                    errmsg!(
                        "could not identify a comparison function for type %s",
                        format_type_be((*att).atttypid)
                    )
                );
            }

            cmpFunc = (*typentry).cmp_proc_finfo.fn_oid;
        }

        PrepareSortSupportComparisonShim(cmpFunc, sortKey);
        i += 1;
    }

    (*base).removeabbrev = Some(removeabbrev_index_gin);
    (*base).comparetup = Some(comparetup_index_gin);
    (*base).writetup = Some(writetup_index_gin);
    (*base).readtup = Some(readtup_index_gin);
    (*base).haveDatum1 = false;
    (*base).arg = null_mut();

    MemoryContextSwitchTo(oldcontext);

    state
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_begin_datum(
    datumType: Oid,
    sortOperator: Oid,
    sortCollation: Oid,
    nullsFirstFlag: bool,
    workMem: c_int,
    coordinate: SortCoordinate,
    sortopt: c_int,
) -> *mut Tuplesortstate {
    pg_func!(tuplesort_begin_datum);
    let state: *mut Tuplesortstate = tuplesort_begin_common(workMem, coordinate, sortopt);
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let arg: *mut TuplesortDatumArg;
    let oldcontext: MemoryContext;
    let mut typlen: int16 = 0;
    let mut typbyval: bool = false;

    oldcontext = MemoryContextSwitchTo((*base).maincontext);
    arg = palloc_object::<TuplesortDatumArg>();

    if trace_sort {
        elog!(
            LOG,
            "begin datum sort: workMem = %d, randomAccess = %c",
            workMem,
            random_access_char(sortopt)
        );
    }

    (*base).nKeys = 1; /* always a one-column sort */

    /*
     * TRACE_POSTGRESQL_SORT_START(DATUM_SORT,
     *                             false,	/* no unique check */
     *                             1,
     *                             workMem,
     *                             sortopt & TUPLESORT_RANDOMACCESS,
     *                             PARALLEL_SORT(coordinate));
     */

    (*base).removeabbrev = Some(removeabbrev_datum);
    (*base).comparetup = Some(comparetup_datum);
    (*base).comparetup_tiebreak = Some(comparetup_datum_tiebreak);
    (*base).writetup = Some(writetup_datum);
    (*base).readtup = Some(readtup_datum);
    (*base).haveDatum1 = true;
    (*base).arg = arg.cast::<c_void>();

    (*arg).datumType = datumType;

    /* lookup necessary attributes of the datum type */
    get_typlenbyval(datumType, &raw mut typlen, &raw mut typbyval);
    (*arg).datumTypeLen = typlen as c_int;
    (*base).tuples = !typbyval;

    /* Prepare SortSupport data */
    (*base).sortKeys = palloc0_object::<SortSupportData>();

    (*(*base).sortKeys).ssup_cxt = CurrentMemoryContext;
    (*(*base).sortKeys).ssup_collation = sortCollation;
    (*(*base).sortKeys).ssup_nulls_first = nullsFirstFlag;

    /*
     * Abbreviation is possible here only for by-reference types.  In theory,
     * a pass-by-value datatype could have an abbreviated form that is cheaper
     * to compare.  In a tuple sort, we could support that, because we can
     * always extract the original datum from the tuple as needed.  Here, we
     * can't, because a datum sort only stores a single copy of the datum; the
     * "tuple" field of each SortTuple is NULL.
     */
    (*(*base).sortKeys).abbreviate = !typbyval;

    PrepareSortSupportFromOrderingOp(sortOperator, (*base).sortKeys);

    /*
     * The "onlyKey" optimization cannot be used with abbreviated keys, since
     * tie-breaker comparisons may be required.  Typically, the optimization
     * is only of value to pass-by-value types anyway, whereas abbreviated
     * keys are typically only of value to pass-by-reference types.
     */
    if (*(*base).sortKeys).abbrev_converter.is_none() {
        (*base).onlyKey = (*base).sortKeys;
    }

    MemoryContextSwitchTo(oldcontext);

    state
}

/*
 * Accept one tuple while collecting input data for sort.
 *
 * Note that the input data is always copied; the caller need not save it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_puttupleslot(
    state: *mut Tuplesortstate,
    slot: *mut TupleTableSlot,
) {
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let oldcontext: MemoryContext = MemoryContextSwitchTo((*base).tuplecontext);
    let tupDesc: TupleDesc = (*base).arg as TupleDesc;
    /* uninitialized in the C */
    let mut stup: SortTuple = zeroed();
    let tuple: MinimalTuple;
    /* uninitialized in the C */
    let mut htup: HeapTupleData = zeroed();
    let tuplen: Size;

    /* copy the tuple into sort storage */
    tuple = ExecCopySlotMinimalTuple(slot);
    stup.tuple = tuple.cast::<c_void>();
    /* set up first-column key value */
    htup.t_len = ((*tuple).t_len as Size).wrapping_add(MINIMAL_TUPLE_OFFSET) as uint32;
    htup.t_data = tuple
        .cast::<c_char>()
        .wrapping_sub(MINIMAL_TUPLE_OFFSET)
        .cast::<HeapTupleHeaderData>();
    stup.datum1 = heap_getattr(
        &raw mut htup,
        (*(*base).sortKeys).ssup_attno as c_int,
        tupDesc,
        &raw mut stup.isnull1,
    );

    /* GetMemoryChunkSpace is not supported for bump contexts */
    if TupleSortUseBumpTupleCxt((*base).sortopt) {
        tuplen = MAXALIGN((*tuple).t_len as Size);
    } else {
        tuplen = GetMemoryChunkSpace(tuple.cast::<c_void>());
    }

    tuplesort_puttuple_fast(
        state,
        &raw mut stup,
        (*(*base).sortKeys).abbrev_converter.is_some() && !stup.isnull1,
        tuplen,
    );

    MemoryContextSwitchTo(oldcontext);
}

/*
 * Accept one tuple while collecting input data for sort.
 *
 * Note that the input data is always copied; the caller need not save it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_putheaptuple(state: *mut Tuplesortstate, mut tup: HeapTuple) {
    /* uninitialized in the C */
    let mut stup: SortTuple = zeroed();
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let oldcontext: MemoryContext = MemoryContextSwitchTo((*base).tuplecontext);
    let arg: *mut TuplesortClusterArg = (*base).arg as *mut TuplesortClusterArg;
    let tuplen: Size;

    /*
     * NB: No need to call heap_datum_check() here: In contrast to
     * tuplesort_puttupleslot(), tuplesort_putheaptuple() is just used with
     * tuplesort_begin_cluster(), which preserves the full HeapTupleHeader,
     * including version information, even when spilling to disk. Attribute
     * access performs the necessary checks.
     *
     * Currently, callers are not expected to supply datum tuples anyway.
     */

    /* copy the tuple into sort storage */
    tup = heap_copytuple(tup);
    stup.tuple = tup.cast::<c_void>();

    /*
     * set up first-column key value, and potentially abbreviate, if it's a
     * simple column
     */
    if (*base).haveDatum1 {
        stup.datum1 = heap_getattr(
            tup,
            (*(*arg).indexInfo).ii_IndexAttrNumbers[0] as c_int,
            (*arg).tupDesc,
            &raw mut stup.isnull1,
        );
    }

    /* GetMemoryChunkSpace is not supported for bump contexts */
    if TupleSortUseBumpTupleCxt((*base).sortopt) {
        tuplen = MAXALIGN(HEAPTUPLESIZE.wrapping_add((*tup).t_len as Size));
    } else {
        tuplen = GetMemoryChunkSpace(tup.cast::<c_void>());
    }

    tuplesort_puttuple_fast(
        state,
        &raw mut stup,
        (*base).haveDatum1 && (*(*base).sortKeys).abbrev_converter.is_some() && !stup.isnull1,
        tuplen,
    );

    MemoryContextSwitchTo(oldcontext);
}

/*
 * Collect one index tuple while collecting input data for sort, building
 * it from caller-supplied values.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_putindextuplevalues(
    state: *mut Tuplesortstate,
    rel: Relation,
    self_: *const ItemPointerData,
    values: *const Datum,
    isnull: *const bool,
) {
    /* uninitialized in the C */
    let mut stup: SortTuple = zeroed();
    let tuple: IndexTuple;
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let arg: *mut TuplesortIndexArg = (*base).arg as *mut TuplesortIndexArg;
    let tuplen: Size;

    stup.tuple =
        index_form_tuple_context(RelationGetDescr(rel), values, isnull, (*base).tuplecontext)
            .cast::<c_void>();
    tuple = stup.tuple as IndexTuple;
    (*tuple).t_tid = *self_;
    /* set up first-column key value */
    stup.datum1 = index_getattr(
        tuple,
        1,
        RelationGetDescr((*arg).indexRel),
        &raw mut stup.isnull1,
    );

    /* GetMemoryChunkSpace is not supported for bump contexts */
    if TupleSortUseBumpTupleCxt((*base).sortopt) {
        tuplen = MAXALIGN(((*tuple).t_info as c_int & INDEX_SIZE_MASK) as Size);
    } else {
        tuplen = GetMemoryChunkSpace(tuple.cast::<c_void>());
    }

    tuplesort_puttuple_fast(
        state,
        &raw mut stup,
        !(*base).sortKeys.is_null()
            && (*(*base).sortKeys).abbrev_converter.is_some()
            && !stup.isnull1,
        tuplen,
    );
}

/*
 * Collect one BRIN tuple while collecting input data for sort.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_putbrintuple(
    state: *mut Tuplesortstate,
    tuple: *mut BrinTuple,
    size: Size,
) {
    /* uninitialized in the C */
    let mut stup: SortTuple = zeroed();
    let bstup: *mut BrinSortTuple;
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let oldcontext: MemoryContext = MemoryContextSwitchTo((*base).tuplecontext);
    let tuplen: Size;

    /* allocate space for the whole BRIN sort tuple */
    bstup = palloc(BRINSORTTUPLE_SIZE(size)).cast::<BrinSortTuple>();

    (*bstup).tuplen = size;
    memcpy(
        (&raw mut (*bstup).tuple).cast::<c_void>(),
        tuple.cast::<c_void>(),
        size,
    );

    stup.tuple = bstup.cast::<c_void>();
    stup.datum1 = UInt32GetDatum((*tuple).bt_blkno);
    stup.isnull1 = false;

    /* GetMemoryChunkSpace is not supported for bump contexts */
    if TupleSortUseBumpTupleCxt((*base).sortopt) {
        tuplen = MAXALIGN(BRINSORTTUPLE_SIZE(size));
    } else {
        tuplen = GetMemoryChunkSpace(bstup.cast::<c_void>());
    }

    tuplesort_puttuple_fast(
        state,
        &raw mut stup,
        !(*base).sortKeys.is_null()
            && (*(*base).sortKeys).abbrev_converter.is_some()
            && !stup.isnull1,
        tuplen,
    );

    MemoryContextSwitchTo(oldcontext);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_putgintuple(
    state: *mut Tuplesortstate,
    tuple: *mut GinTuple,
    size: Size,
) {
    /* uninitialized in the C */
    let mut stup: SortTuple = zeroed();
    let ctup: *mut GinTuple;
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let oldcontext: MemoryContext = MemoryContextSwitchTo((*base).tuplecontext);
    let tuplen: Size;

    /* copy the GinTuple into the right memory context */
    ctup = palloc(size).cast::<GinTuple>();
    memcpy(ctup.cast::<c_void>(), tuple.cast::<c_void>(), size);

    stup.tuple = ctup.cast::<c_void>();
    stup.datum1 = 0 as Datum;
    stup.isnull1 = false;

    /* GetMemoryChunkSpace is not supported for bump contexts */
    if TupleSortUseBumpTupleCxt((*base).sortopt) {
        tuplen = MAXALIGN(size);
    } else {
        tuplen = GetMemoryChunkSpace(ctup.cast::<c_void>());
    }

    tuplesort_puttuple_fast(
        state,
        &raw mut stup,
        !(*base).sortKeys.is_null()
            && (*(*base).sortKeys).abbrev_converter.is_some()
            && !stup.isnull1,
        tuplen,
    );

    MemoryContextSwitchTo(oldcontext);
}

/*
 * Accept one Datum while collecting input data for sort.
 *
 * If the Datum is pass-by-ref type, the value will be copied.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_putdatum(state: *mut Tuplesortstate, val: Datum, isNull: bool) {
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let oldcontext: MemoryContext = MemoryContextSwitchTo((*base).tuplecontext);
    let arg: *mut TuplesortDatumArg = (*base).arg as *mut TuplesortDatumArg;
    /* uninitialized in the C */
    let mut stup: SortTuple = zeroed();
    let tuplen: Size;

    /*
     * Pass-by-value types or null values are just stored directly in
     * stup.datum1 (and stup.tuple is not used and set to NULL).
     *
     * Non-null pass-by-reference values need to be copied into memory we
     * control, and possibly abbreviated. The copied value is pointed to by
     * stup.tuple and is treated as the canonical copy (e.g. to return via
     * tuplesort_getdatum or when writing to tape); stup.datum1 gets the
     * abbreviated value if abbreviation is happening, otherwise it's
     * identical to stup.tuple.
     */

    if isNull || !(*base).tuples {
        /*
         * Set datum1 to zeroed representation for NULLs (to be consistent,
         * and to support cheap inequality tests for NULL abbreviated keys).
         */
        stup.datum1 = if !isNull { val } else { 0 as Datum };
        stup.isnull1 = isNull;
        stup.tuple = null_mut(); /* no separate storage */
        tuplen = 0;
    } else {
        stup.isnull1 = false;
        stup.datum1 = datumCopy(val, false, (*arg).datumTypeLen);
        stup.tuple = DatumGetPointer(stup.datum1).cast::<c_void>();

        /* GetMemoryChunkSpace is not supported for bump contexts */
        if TupleSortUseBumpTupleCxt((*base).sortopt) {
            tuplen = MAXALIGN(datumGetSize(
                PointerGetDatum(stup.tuple),
                false,
                (*arg).datumTypeLen,
            ));
        } else {
            tuplen = GetMemoryChunkSpace(stup.tuple);
        }
    }

    tuplesort_puttuple_fast(
        state,
        &raw mut stup,
        (*base).tuples && (*(*base).sortKeys).abbrev_converter.is_some() && !isNull,
        tuplen,
    );

    MemoryContextSwitchTo(oldcontext);
}

/*
 * Fetch the next tuple in either forward or back direction.
 * If successful, put tuple in slot and return true; else, clear the slot
 * and return false.
 *
 * Caller may optionally be passed back abbreviated value (on true return
 * value) when abbreviation was used, which can be used to cheaply avoid
 * equality checks that might otherwise be required.  Caller can safely make a
 * determination of "non-equal tuple" based on simple binary inequality.  A
 * NULL value in leading attribute will set abbreviated value to zeroed
 * representation, which caller may rely on in abbreviated inequality check.
 *
 * If copy is true, the slot receives a tuple that's been copied into the
 * caller's memory context, so that it will stay valid regardless of future
 * manipulations of the tuplesort's state (up to and including deleting the
 * tuplesort).  If copy is false, the slot will just receive a pointer to a
 * tuple held within the tuplesort, which is more efficient, but only safe for
 * callers that are prepared to have any subsequent manipulation of the
 * tuplesort's state invalidate slot contents.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_gettupleslot(
    state: *mut Tuplesortstate,
    forward: bool,
    copy: bool,
    slot: *mut TupleTableSlot,
    abbrev: *mut Datum,
) -> bool {
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let oldcontext: MemoryContext = MemoryContextSwitchTo((*base).sortcontext);
    /* uninitialized in the C */
    let mut stup: SortTuple = zeroed();

    if !tuplesort_gettuple_fast(state, forward, &raw mut stup) {
        stup.tuple = null_mut();
    }

    MemoryContextSwitchTo(oldcontext);

    if !stup.tuple.is_null() {
        /* Record abbreviated key for caller */
        if (*(*base).sortKeys).abbrev_converter.is_some() && !abbrev.is_null() {
            *abbrev = stup.datum1;
        }

        if copy {
            stup.tuple = heap_copy_minimal_tuple(stup.tuple as MinimalTuple, 0).cast::<c_void>();
        }

        ExecStoreMinimalTuple(stup.tuple as MinimalTuple, slot, copy);
        true
    } else {
        ExecClearTuple(slot);
        false
    }
}

/*
 * Fetch the next tuple in either forward or back direction.
 * Returns NULL if no more tuples.  Returned tuple belongs to tuplesort memory
 * context, and must not be freed by caller.  Caller may not rely on tuple
 * remaining valid after any further manipulation of tuplesort.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_getheaptuple(
    state: *mut Tuplesortstate,
    forward: bool,
) -> HeapTuple {
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let oldcontext: MemoryContext = MemoryContextSwitchTo((*base).sortcontext);
    /* uninitialized in the C */
    let mut stup: SortTuple = zeroed();

    if !tuplesort_gettuple_fast(state, forward, &raw mut stup) {
        stup.tuple = null_mut();
    }

    MemoryContextSwitchTo(oldcontext);

    stup.tuple as HeapTuple
}

/*
 * Fetch the next index tuple in either forward or back direction.
 * Returns NULL if no more tuples.  Returned tuple belongs to tuplesort memory
 * context, and must not be freed by caller.  Caller may not rely on tuple
 * remaining valid after any further manipulation of tuplesort.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_getindextuple(
    state: *mut Tuplesortstate,
    forward: bool,
) -> IndexTuple {
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let oldcontext: MemoryContext = MemoryContextSwitchTo((*base).sortcontext);
    /* uninitialized in the C */
    let mut stup: SortTuple = zeroed();

    if !tuplesort_gettuple_fast(state, forward, &raw mut stup) {
        stup.tuple = null_mut();
    }

    MemoryContextSwitchTo(oldcontext);

    stup.tuple as IndexTuple
}

/*
 * Fetch the next BRIN tuple in either forward or back direction.
 * Returns NULL if no more tuples.  Returned tuple belongs to tuplesort memory
 * context, and must not be freed by caller.  Caller may not rely on tuple
 * remaining valid after any further manipulation of tuplesort.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_getbrintuple(
    state: *mut Tuplesortstate,
    len: *mut Size,
    forward: bool,
) -> *mut BrinTuple {
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let oldcontext: MemoryContext = MemoryContextSwitchTo((*base).sortcontext);
    /* uninitialized in the C */
    let mut stup: SortTuple = zeroed();
    let btup: *mut BrinSortTuple;

    if !tuplesort_gettuple_fast(state, forward, &raw mut stup) {
        stup.tuple = null_mut();
    }

    MemoryContextSwitchTo(oldcontext);

    if stup.tuple.is_null() {
        return null_mut();
    }

    btup = stup.tuple as *mut BrinSortTuple;

    *len = (*btup).tuplen;

    &raw mut (*btup).tuple
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_getgintuple(
    state: *mut Tuplesortstate,
    len: *mut Size,
    forward: bool,
) -> *mut GinTuple {
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let oldcontext: MemoryContext = MemoryContextSwitchTo((*base).sortcontext);
    /* uninitialized in the C */
    let mut stup: SortTuple = zeroed();
    let tup: *mut GinTuple;

    if !tuplesort_gettuple_fast(state, forward, &raw mut stup) {
        stup.tuple = null_mut();
    }

    MemoryContextSwitchTo(oldcontext);

    if stup.tuple.is_null() {
        return null_mut();
    }

    tup = stup.tuple as *mut GinTuple;

    *len = (*tup).tuplen as Size;

    tup
}

/*
 * Fetch the next Datum in either forward or back direction.
 * Returns false if no more datums.
 *
 * If the Datum is pass-by-ref type, the returned value is freshly palloc'd
 * in caller's context, and is now owned by the caller (this differs from
 * similar routines for other types of tuplesorts).
 *
 * Caller may optionally be passed back abbreviated value (on true return
 * value) when abbreviation was used, which can be used to cheaply avoid
 * equality checks that might otherwise be required.  Caller can safely make a
 * determination of "non-equal tuple" based on simple binary inequality.  A
 * NULL value will have a zeroed abbreviated value representation, which caller
 * may rely on in abbreviated inequality check.
 *
 * For byref Datums, if copy is true, *val is set to a copy of the Datum
 * copied into the caller's memory context, so that it will stay valid
 * regardless of future manipulations of the tuplesort's state (up to and
 * including deleting the tuplesort).  If copy is false, *val will just be
 * set to a pointer to the Datum held within the tuplesort, which is more
 * efficient, but only safe for callers that are prepared to have any
 * subsequent manipulation of the tuplesort's state invalidate slot contents.
 * For byval Datums, the value of the 'copy' parameter has no effect.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_getdatum(
    state: *mut Tuplesortstate,
    forward: bool,
    copy: bool,
    val: *mut Datum,
    isNull: *mut bool,
    abbrev: *mut Datum,
) -> bool {
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let oldcontext: MemoryContext = MemoryContextSwitchTo((*base).sortcontext);
    let arg: *mut TuplesortDatumArg = (*base).arg as *mut TuplesortDatumArg;
    /* uninitialized in the C */
    let mut stup: SortTuple = zeroed();

    if !tuplesort_gettuple_fast(state, forward, &raw mut stup) {
        MemoryContextSwitchTo(oldcontext);
        return false;
    }

    /* Ensure we copy into caller's memory context */
    MemoryContextSwitchTo(oldcontext);

    /* Record abbreviated key for caller */
    if (*(*base).sortKeys).abbrev_converter.is_some() && !abbrev.is_null() {
        *abbrev = stup.datum1;
    }

    if stup.isnull1 || !(*base).tuples {
        *val = stup.datum1;
        *isNull = stup.isnull1;
    } else {
        /* use stup.tuple because stup.datum1 may be an abbreviation */
        if copy {
            *val = datumCopy(PointerGetDatum(stup.tuple), false, (*arg).datumTypeLen);
        } else {
            *val = PointerGetDatum(stup.tuple);
        }
        *isNull = false;
    }

    true
}

/*
 * Routines specialized for HeapTuple (actually MinimalTuple) case
 */

unsafe extern "C" fn removeabbrev_heap(
    state: *mut Tuplesortstate,
    stups: *mut SortTuple,
    count: c_int,
) {
    let mut i: c_int;
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);

    i = 0;
    while i < count {
        /* uninitialized in the C */
        let mut htup: HeapTupleData = zeroed();
        let stup: *mut SortTuple = stups.offset(i as isize);

        htup.t_len = ((*((*stup).tuple as MinimalTuple)).t_len as Size)
            .wrapping_add(MINIMAL_TUPLE_OFFSET) as uint32;
        htup.t_data = (*stup)
            .tuple
            .cast::<c_char>()
            .wrapping_sub(MINIMAL_TUPLE_OFFSET)
            .cast::<HeapTupleHeaderData>();
        (*stup).datum1 = heap_getattr(
            &raw mut htup,
            (*(*base).sortKeys).ssup_attno as c_int,
            (*base).arg as TupleDesc,
            &raw mut (*stup).isnull1,
        );
        i += 1;
    }
}

#[unsafe(link_section = pg_sys::fn_address_section!("ct_heap"))]
pub(crate) unsafe extern "C" fn comparetup_heap(
    a: *const SortTuple,
    b: *const SortTuple,
    state: *mut Tuplesortstate,
) -> c_int {
    comparetup_heap_inline(a, b, state)
}

/*
 * PERF: the body of comparetup_heap(), always inlined: into the extern
 * function above, whose address the sort keeps in base.comparetup, and into
 * tuplesort.rs's qsort_tuple_heap, the instance of the sort template that
 * tuplesort.rs uses where 19.0's qsort_tuple would call comparetup_heap
 * through the pointer.  Same comparisons, same results; only the calls go.
 * apply_sort_comparator_fast is ApplySortComparator with the datum
 * comparators called directly (see there).
 */
#[inline(always)]
pub(crate) unsafe fn comparetup_heap_inline(
    a: *const SortTuple,
    b: *const SortTuple,
    state: *mut Tuplesortstate,
) -> c_int {
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let sortKey: SortSupport = (*base).sortKeys;
    let compare: int32;

    /* Compare the leading sort key */
    compare = apply_sort_comparator_fast(
        (*a).datum1,
        (*a).isnull1,
        (*b).datum1,
        (*b).isnull1,
        sortKey,
    );
    if compare != 0 {
        return compare;
    }

    /* Compare additional sort keys */
    comparetup_heap_tiebreak_inline(a, b, state)
}

#[unsafe(link_section = pg_sys::fn_address_section!("ct_heaptb"))]
pub(crate) unsafe extern "C" fn comparetup_heap_tiebreak(
    a: *const SortTuple,
    b: *const SortTuple,
    state: *mut Tuplesortstate,
) -> c_int {
    comparetup_heap_tiebreak_inline(a, b, state)
}

/* PERF: the body of comparetup_heap_tiebreak(); see comparetup_heap_inline. */
#[inline(always)]
pub(crate) unsafe fn comparetup_heap_tiebreak_inline(
    a: *const SortTuple,
    b: *const SortTuple,
    state: *mut Tuplesortstate,
) -> c_int {
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let mut sortKey: SortSupport = (*base).sortKeys;
    /* uninitialized in the C */
    let mut ltup: HeapTupleData = zeroed();
    /* uninitialized in the C */
    let mut rtup: HeapTupleData = zeroed();
    let tupDesc: TupleDesc;
    let mut nkey: c_int;
    let mut compare: int32;
    let mut attno: AttrNumber;
    let mut datum1: Datum;
    let mut datum2: Datum;
    let mut isnull1: bool = false;
    let mut isnull2: bool = false;

    ltup.t_len = ((*((*a).tuple as MinimalTuple)).t_len as Size).wrapping_add(MINIMAL_TUPLE_OFFSET)
        as uint32;
    ltup.t_data = (*a)
        .tuple
        .cast::<c_char>()
        .wrapping_sub(MINIMAL_TUPLE_OFFSET)
        .cast::<HeapTupleHeaderData>();
    rtup.t_len = ((*((*b).tuple as MinimalTuple)).t_len as Size).wrapping_add(MINIMAL_TUPLE_OFFSET)
        as uint32;
    rtup.t_data = (*b)
        .tuple
        .cast::<c_char>()
        .wrapping_sub(MINIMAL_TUPLE_OFFSET)
        .cast::<HeapTupleHeaderData>();
    tupDesc = (*base).arg as TupleDesc;

    if (*sortKey).abbrev_converter.is_some() {
        attno = (*sortKey).ssup_attno;

        datum1 = heap_getattr(&raw mut ltup, attno as c_int, tupDesc, &raw mut isnull1);
        datum2 = heap_getattr(&raw mut rtup, attno as c_int, tupDesc, &raw mut isnull2);

        compare = ApplySortAbbrevFullComparator(datum1, isnull1, datum2, isnull2, sortKey);
        if compare != 0 {
            return compare;
        }
    }

    sortKey = sortKey.offset(1);
    nkey = 1;
    while nkey < (*base).nKeys {
        attno = (*sortKey).ssup_attno;

        datum1 = heap_getattr(&raw mut ltup, attno as c_int, tupDesc, &raw mut isnull1);
        datum2 = heap_getattr(&raw mut rtup, attno as c_int, tupDesc, &raw mut isnull2);

        compare = apply_sort_comparator_fast(datum1, isnull1, datum2, isnull2, sortKey);
        if compare != 0 {
            return compare;
        }
        nkey += 1;
        sortKey = sortKey.offset(1);
    }

    0
}

/*
 * PERF: comparisons for heap sorts of two or more keys whose second key is
 * at a fixed offset in the tuple, chosen once per qsort call.
 *
 * 19.0's comparetup_heap_tiebreak() builds a HeapTupleData for each of the
 * two tuples and calls heap_getattr() on them for every key after the
 * first.  heap_getattr() of a user attribute in a tuple whose header does
 * not mark it as a versioned datum, that has no NULLs and at least that
 * many attributes, and whose descriptor has an attcacheoff >= 0 for the
 * attribute, is fastgetattr()'s first branch: fetchatt() at t_data + t_hoff
 * + attcacheoff.  HeapSortPlan records the second key's attribute once;
 * heap_sort_fetch() tests those conditions on the tuple header and does
 * that fetch.  A tuple that fails the test (NULLs, a datum header, fewer
 * attributes) is compared by comparetup_heap_tiebreak() itself.  The plan
 * is only made where the leading key is not abbreviated, so
 * comparetup_heap_tiebreak() would start at the second key too.  Keys
 * after the second go through heap_getattr() as before
 * (comparetup_heap_keys_from).  Every comparison therefore returns what
 * 19.0's returns, and the sort template, unchanged, compares and swaps the
 * same elements in the same order.
 */
#[repr(C)]
pub(crate) struct HeapSortPlan {
    pub(crate) state: *mut Tuplesortstate,
    sortKeys: SortSupport,
    key2: SortSupport,
    att2: *const CompactAttribute,
    off2: isize,
    attno2: c_int,
    nKeys: c_int,
    /* HEAP_PLAN_INT8, HEAP_PLAN_INT4 or HEAP_PLAN_ANY */
    pub(crate) kind: c_int,
}

/*
 * PERF: kinds of HeapSortPlan.  HEAP_PLAN_INT8: the second key is a by-value
 * attribute of length 8 compared by ssup_datum_signed_cmp, so fetchatt()
 * returns Int64GetDatum() of the 8 bytes and the comparator compares them as
 * int64; HEAP_PLAN_INT4: length 4 and ssup_datum_int32_cmp, which compares
 * DatumGetInt32() of Int32GetDatum() of the 4 bytes, that is the int32 at
 * that address.  Those two do the same fetch and comparison inline.
 */
pub(crate) const HEAP_PLAN_ANY: c_int = 0;
pub(crate) const HEAP_PLAN_INT8: c_int = 1;
pub(crate) const HEAP_PLAN_INT4: c_int = 2;

/* PERF: fill in a HeapSortPlan; false where the plan does not apply. */
#[allow(unpredictable_function_pointer_comparisons)]
pub(crate) unsafe fn heap_sort_plan(state: *mut Tuplesortstate, plan: *mut HeapSortPlan) -> bool {
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let sortKey: SortSupport = (*base).sortKeys;
    let tupDesc: TupleDesc = (*base).arg as TupleDesc;

    if (*base).nKeys < 2 || (*sortKey).abbrev_converter.is_some() {
        return false;
    }
    let key2: SortSupport = sortKey.add(1);
    let attno: c_int = (*key2).ssup_attno as c_int;
    if attno <= 0 || attno > (*tupDesc).natts {
        return false;
    }
    let att: *mut CompactAttribute = TupleDescCompactAttr(tupDesc, attno - 1);
    if (*att).attcacheoff < 0 {
        return false;
    }

    (*plan).state = state;
    (*plan).sortKeys = sortKey;
    (*plan).key2 = key2;
    (*plan).att2 = att;
    (*plan).off2 = (*att).attcacheoff as isize;
    (*plan).attno2 = attno;
    (*plan).nKeys = (*base).nKeys;
    (*plan).kind = HEAP_PLAN_ANY;
    if (*att).attbyval {
        let comparator = (*key2).comparator;

        if (*att).attlen == 8 && comparator == Some(ssup_datum_signed_cmp) {
            (*plan).kind = HEAP_PLAN_INT8;
        } else if (*att).attlen == 4 && comparator == Some(ssup_datum_int32_cmp) {
            (*plan).kind = HEAP_PLAN_INT4;
        }
    }
    true
}

/*
 * PERF: heap_getattr() of the plan's attribute where that is fastgetattr()'s
 * cached-offset branch (see HeapSortPlan); false, with nothing fetched,
 * where heap_getattr() would do anything else.
 */
#[inline(always)]
unsafe fn heap_sort_fetch<const KIND: c_int>(
    tuple: *mut c_void,
    plan: *const HeapSortPlan,
    out: &mut Datum,
) -> bool {
    let mt: MinimalTuple = tuple as MinimalTuple;
    let infomask: c_int = (*mt).t_infomask as c_int;

    if (infomask & HEAP_HASNULL as c_int) != 0
        || (infomask & HEAP_IS_DATUM) == HEAP_IS_DATUM
        || ((*mt).t_infomask2 as c_int & HEAP_NATTS_MASK) < (*plan).attno2
    {
        return false;
    }
    /* t_data is MINIMAL_TUPLE_OFFSET before the MinimalTuple */
    let p: *const c_char = tuple
        .cast::<c_char>()
        .wrapping_sub(MINIMAL_TUPLE_OFFSET)
        .offset((*mt).t_hoff as c_int as isize)
        .offset((*plan).off2);
    *out = match KIND {
        HEAP_PLAN_INT8 => Int64GetDatum(*p.cast::<int64>()),
        HEAP_PLAN_INT4 => Int32GetDatum(*p.cast::<int32>()),
        _ => fetchatt((*plan).att2, p),
    };
    true
}

/* PERF: comparetup_heap_tiebreak() with a HeapSortPlan; see there. */
#[inline(always)]
pub(crate) unsafe fn comparetup_heap_tiebreak_plan<const KIND: c_int>(
    a: *const SortTuple,
    b: *const SortTuple,
    plan: *const HeapSortPlan,
) -> c_int {
    let mut datum1: Datum = 0;
    let mut datum2: Datum = 0;

    if heap_sort_fetch::<KIND>((*a).tuple, plan, &mut datum1)
        && heap_sort_fetch::<KIND>((*b).tuple, plan, &mut datum2)
    {
        let ssup: SortSupport = (*plan).key2;
        let mut compare: c_int = match KIND {
            HEAP_PLAN_INT8 => ssup_datum_signed_cmp(datum1, datum2, ssup),
            HEAP_PLAN_INT4 => ssup_datum_int32_cmp(datum1, datum2, ssup),
            _ => apply_sort_comparator_fast(datum1, false, datum2, false, ssup),
        };
        if KIND != HEAP_PLAN_ANY && (*ssup).ssup_reverse {
            INVERT_COMPARE_RESULT(&raw mut compare);
        }

        if compare != 0 || (*plan).nKeys == 2 {
            return compare;
        }
        return comparetup_heap_keys_from(a, b, (*plan).state, 2);
    }
    comparetup_heap_tiebreak(a, b, (*plan).state)
}

/* PERF: comparetup_heap() with a HeapSortPlan; see there. */
#[inline(always)]
pub(crate) unsafe fn comparetup_heap_plan<const KIND: c_int>(
    a: *const SortTuple,
    b: *const SortTuple,
    plan: *const HeapSortPlan,
) -> c_int {
    let compare: c_int = apply_sort_comparator_fast(
        (*a).datum1,
        (*a).isnull1,
        (*b).datum1,
        (*b).isnull1,
        (*plan).sortKeys,
    );
    if compare != 0 {
        return compare;
    }
    comparetup_heap_tiebreak_plan::<KIND>(a, b, plan)
}

/*
 * PERF: the key loop of comparetup_heap_tiebreak() from key number "first"
 * on, out of line: the third and later keys of a HeapSortPlan comparison.
 */
#[inline(never)]
unsafe fn comparetup_heap_keys_from(
    a: *const SortTuple,
    b: *const SortTuple,
    state: *mut Tuplesortstate,
    first: c_int,
) -> c_int {
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let mut sortKey: SortSupport = (*base).sortKeys.offset(first as isize);
    let mut ltup: HeapTupleData = zeroed();
    let mut rtup: HeapTupleData = zeroed();
    let tupDesc: TupleDesc = (*base).arg as TupleDesc;
    let mut nkey: c_int;
    let mut isnull1: bool = false;
    let mut isnull2: bool = false;

    ltup.t_len = ((*((*a).tuple as MinimalTuple)).t_len as Size).wrapping_add(MINIMAL_TUPLE_OFFSET)
        as uint32;
    ltup.t_data = (*a)
        .tuple
        .cast::<c_char>()
        .wrapping_sub(MINIMAL_TUPLE_OFFSET)
        .cast::<HeapTupleHeaderData>();
    rtup.t_len = ((*((*b).tuple as MinimalTuple)).t_len as Size).wrapping_add(MINIMAL_TUPLE_OFFSET)
        as uint32;
    rtup.t_data = (*b)
        .tuple
        .cast::<c_char>()
        .wrapping_sub(MINIMAL_TUPLE_OFFSET)
        .cast::<HeapTupleHeaderData>();

    nkey = first;
    while nkey < (*base).nKeys {
        let attno: AttrNumber = (*sortKey).ssup_attno;
        let datum1: Datum = heap_getattr(&raw mut ltup, attno as c_int, tupDesc, &raw mut isnull1);
        let datum2: Datum = heap_getattr(&raw mut rtup, attno as c_int, tupDesc, &raw mut isnull2);
        let compare: c_int = apply_sort_comparator_fast(datum1, isnull1, datum2, isnull2, sortKey);

        if compare != 0 {
            return compare;
        }
        nkey += 1;
        sortKey = sortKey.offset(1);
    }

    0
}

unsafe extern "C" fn writetup_heap(
    state: *mut Tuplesortstate,
    tape: *mut LogicalTape,
    stup: *mut SortTuple,
) {
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let tuple: MinimalTuple = (*stup).tuple as MinimalTuple;

    /* the part of the MinimalTuple we'll write: */
    let tupbody: *mut c_char = tuple.cast::<c_char>().add(MINIMAL_TUPLE_DATA_OFFSET);
    let tupbodylen: c_uint =
        ((*tuple).t_len as Size).wrapping_sub(MINIMAL_TUPLE_DATA_OFFSET) as c_uint;

    /* total on-disk footprint: */
    let tuplen: c_uint = (tupbodylen as Size).wrapping_add(size_of::<c_int>()) as c_uint;

    LogicalTapeWrite(
        tape,
        (&raw const tuplen).cast::<c_void>(),
        size_of::<c_uint>(),
    );
    LogicalTapeWrite(tape, tupbody.cast::<c_void>(), tupbodylen as Size);
    if ((*base).sortopt & TUPLESORT_RANDOMACCESS) != 0 {
        /* need trailing length word? */
        LogicalTapeWrite(
            tape,
            (&raw const tuplen).cast::<c_void>(),
            size_of::<c_uint>(),
        );
    }
}

unsafe extern "C" fn readtup_heap(
    state: *mut Tuplesortstate,
    stup: *mut SortTuple,
    tape: *mut LogicalTape,
    len: c_uint,
) {
    pg_func!(readtup_heap);
    let tupbodylen: c_uint = (len as Size).wrapping_sub(size_of::<c_int>()) as c_uint;
    let mut tuplen: c_uint = (tupbodylen as Size).wrapping_add(MINIMAL_TUPLE_DATA_OFFSET) as c_uint;
    let tuple: MinimalTuple = tuplesort_readtup_alloc(state, tuplen as Size) as MinimalTuple;
    let tupbody: *mut c_char = tuple.cast::<c_char>().add(MINIMAL_TUPLE_DATA_OFFSET);
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    /* uninitialized in the C */
    let mut htup: HeapTupleData = zeroed();

    /* read in the tuple proper */
    (*tuple).t_len = tuplen;
    LogicalTapeReadExact!(tape, tupbody, tupbodylen as usize);
    if ((*base).sortopt & TUPLESORT_RANDOMACCESS) != 0 {
        /* need trailing length word? */
        LogicalTapeReadExact!(tape, &raw mut tuplen, size_of::<c_uint>());
    }
    (*stup).tuple = tuple.cast::<c_void>();
    /* set up first-column key value */
    htup.t_len = ((*tuple).t_len as Size).wrapping_add(MINIMAL_TUPLE_OFFSET) as uint32;
    htup.t_data = tuple
        .cast::<c_char>()
        .wrapping_sub(MINIMAL_TUPLE_OFFSET)
        .cast::<HeapTupleHeaderData>();
    (*stup).datum1 = heap_getattr(
        &raw mut htup,
        (*(*base).sortKeys).ssup_attno as c_int,
        (*base).arg as TupleDesc,
        &raw mut (*stup).isnull1,
    );
}

/*
 * Routines specialized for the CLUSTER case (HeapTuple data, with
 * comparisons per a btree index definition)
 */

unsafe extern "C" fn removeabbrev_cluster(
    state: *mut Tuplesortstate,
    stups: *mut SortTuple,
    count: c_int,
) {
    let mut i: c_int;
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let arg: *mut TuplesortClusterArg = (*base).arg as *mut TuplesortClusterArg;

    i = 0;
    while i < count {
        let tup: HeapTuple;
        let stup: *mut SortTuple = stups.offset(i as isize);

        tup = (*stup).tuple as HeapTuple;
        (*stup).datum1 = heap_getattr(
            tup,
            (*(*arg).indexInfo).ii_IndexAttrNumbers[0] as c_int,
            (*arg).tupDesc,
            &raw mut (*stup).isnull1,
        );
        i += 1;
    }
}

unsafe extern "C" fn comparetup_cluster(
    a: *const SortTuple,
    b: *const SortTuple,
    state: *mut Tuplesortstate,
) -> c_int {
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let sortKey: SortSupport = (*base).sortKeys;
    let compare: int32;

    /* Compare the leading sort key, if it's simple */
    if (*base).haveDatum1 {
        compare = ApplySortComparator(
            (*a).datum1,
            (*a).isnull1,
            (*b).datum1,
            (*b).isnull1,
            sortKey,
        );
        if compare != 0 {
            return compare;
        }
    }

    comparetup_cluster_tiebreak(a, b, state)
}

unsafe extern "C" fn comparetup_cluster_tiebreak(
    a: *const SortTuple,
    b: *const SortTuple,
    state: *mut Tuplesortstate,
) -> c_int {
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let arg: *mut TuplesortClusterArg = (*base).arg as *mut TuplesortClusterArg;
    let mut sortKey: SortSupport = (*base).sortKeys;
    let ltup: HeapTuple;
    let rtup: HeapTuple;
    let tupDesc: TupleDesc;
    let mut nkey: c_int;
    let mut compare: int32 = 0;
    let mut datum1: Datum;
    let mut datum2: Datum;
    let mut isnull1: bool = false;
    let mut isnull2: bool = false;

    ltup = (*a).tuple as HeapTuple;
    rtup = (*b).tuple as HeapTuple;
    tupDesc = (*arg).tupDesc;

    /* Compare the leading sort key, if it's simple */
    if (*base).haveDatum1 {
        if (*sortKey).abbrev_converter.is_some() {
            let leading: AttrNumber = (*(*arg).indexInfo).ii_IndexAttrNumbers[0];

            datum1 = heap_getattr(ltup, leading as c_int, tupDesc, &raw mut isnull1);
            datum2 = heap_getattr(rtup, leading as c_int, tupDesc, &raw mut isnull2);

            compare = ApplySortAbbrevFullComparator(datum1, isnull1, datum2, isnull2, sortKey);
        }
        if compare != 0 || (*base).nKeys == 1 {
            return compare;
        }
        /* Compare additional columns the hard way */
        sortKey = sortKey.offset(1);
        nkey = 1;
    } else {
        /* Must compare all keys the hard way */
        nkey = 0;
    }

    if (*(*arg).indexInfo).ii_Expressions.is_null() {
        /* If not expression index, just compare the proper heap attrs */

        while nkey < (*base).nKeys {
            let attno: AttrNumber = *(&raw const (*(*arg).indexInfo).ii_IndexAttrNumbers)
                .cast::<AttrNumber>()
                .offset(nkey as isize);

            datum1 = heap_getattr(ltup, attno as c_int, tupDesc, &raw mut isnull1);
            datum2 = heap_getattr(rtup, attno as c_int, tupDesc, &raw mut isnull2);

            compare = ApplySortComparator(datum1, isnull1, datum2, isnull2, sortKey);
            if compare != 0 {
                return compare;
            }
            nkey += 1;
            sortKey = sortKey.offset(1);
        }
    } else {
        /*
         * In the expression index case, compute the whole index tuple and
         * then compare values.  It would perhaps be faster to compute only as
         * many columns as we need to compare, but that would require
         * duplicating all the logic in FormIndexDatum.
         */
        /* uninitialized in the C */
        let mut l_index_values: [Datum; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
        /* uninitialized in the C */
        let mut l_index_isnull: [bool; INDEX_MAX_KEYS as usize] = [false; INDEX_MAX_KEYS as usize];
        /* uninitialized in the C */
        let mut r_index_values: [Datum; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
        /* uninitialized in the C */
        let mut r_index_isnull: [bool; INDEX_MAX_KEYS as usize] = [false; INDEX_MAX_KEYS as usize];
        let ecxt_scantuple: *mut TupleTableSlot;

        /* Reset context each time to prevent memory leakage */
        ResetPerTupleExprContext((*arg).estate);

        ecxt_scantuple = (*GetPerTupleExprContext((*arg).estate)).ecxt_scantuple;

        ExecStoreHeapTuple(ltup, ecxt_scantuple, false);
        FormIndexDatum(
            (*arg).indexInfo,
            ecxt_scantuple,
            (*arg).estate,
            (&raw mut l_index_values).cast::<Datum>(),
            (&raw mut l_index_isnull).cast::<bool>(),
        );

        ExecStoreHeapTuple(rtup, ecxt_scantuple, false);
        FormIndexDatum(
            (*arg).indexInfo,
            ecxt_scantuple,
            (*arg).estate,
            (&raw mut r_index_values).cast::<Datum>(),
            (&raw mut r_index_isnull).cast::<bool>(),
        );

        while nkey < (*base).nKeys {
            compare = ApplySortComparator(
                *(&raw const l_index_values)
                    .cast::<Datum>()
                    .offset(nkey as isize),
                *(&raw const l_index_isnull)
                    .cast::<bool>()
                    .offset(nkey as isize),
                *(&raw const r_index_values)
                    .cast::<Datum>()
                    .offset(nkey as isize),
                *(&raw const r_index_isnull)
                    .cast::<bool>()
                    .offset(nkey as isize),
                sortKey,
            );
            if compare != 0 {
                return compare;
            }
            nkey += 1;
            sortKey = sortKey.offset(1);
        }
    }

    0
}

unsafe extern "C" fn writetup_cluster(
    state: *mut Tuplesortstate,
    tape: *mut LogicalTape,
    stup: *mut SortTuple,
) {
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let tuple: HeapTuple = (*stup).tuple as HeapTuple;
    let tuplen: c_uint = ((*tuple).t_len as Size)
        .wrapping_add(size_of::<ItemPointerData>())
        .wrapping_add(size_of::<c_int>()) as c_uint;

    /* We need to store t_self, but not other fields of HeapTupleData */
    LogicalTapeWrite(
        tape,
        (&raw const tuplen).cast::<c_void>(),
        size_of::<c_uint>(),
    );
    LogicalTapeWrite(
        tape,
        (&raw const (*tuple).t_self).cast::<c_void>(),
        size_of::<ItemPointerData>(),
    );
    LogicalTapeWrite(
        tape,
        (*tuple).t_data.cast::<c_void>(),
        (*tuple).t_len as Size,
    );
    if ((*base).sortopt & TUPLESORT_RANDOMACCESS) != 0 {
        /* need trailing length word? */
        LogicalTapeWrite(
            tape,
            (&raw const tuplen).cast::<c_void>(),
            size_of::<c_uint>(),
        );
    }
}

unsafe extern "C" fn readtup_cluster(
    state: *mut Tuplesortstate,
    stup: *mut SortTuple,
    tape: *mut LogicalTape,
    mut tuplen: c_uint,
) {
    pg_func!(readtup_cluster);
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let arg: *mut TuplesortClusterArg = (*base).arg as *mut TuplesortClusterArg;
    let t_len: c_uint = (tuplen as Size)
        .wrapping_sub(size_of::<ItemPointerData>())
        .wrapping_sub(size_of::<c_int>()) as c_uint;
    let tuple: HeapTuple =
        tuplesort_readtup_alloc(state, (t_len as Size).wrapping_add(HEAPTUPLESIZE)) as HeapTuple;

    /* Reconstruct the HeapTupleData header */
    (*tuple).t_data = tuple
        .cast::<c_char>()
        .add(HEAPTUPLESIZE)
        .cast::<HeapTupleHeaderData>();
    (*tuple).t_len = t_len;
    LogicalTapeReadExact!(tape, &raw mut (*tuple).t_self, size_of::<ItemPointerData>());
    /* We don't currently bother to reconstruct t_tableOid */
    (*tuple).t_tableOid = InvalidOid;
    /* Read in the tuple body */
    LogicalTapeReadExact!(tape, (*tuple).t_data, (*tuple).t_len as usize);
    if ((*base).sortopt & TUPLESORT_RANDOMACCESS) != 0 {
        /* need trailing length word? */
        LogicalTapeReadExact!(tape, &raw mut tuplen, size_of::<c_uint>());
    }
    (*stup).tuple = tuple.cast::<c_void>();
    /* set up first-column key value, if it's a simple column */
    if (*base).haveDatum1 {
        (*stup).datum1 = heap_getattr(
            tuple,
            (*(*arg).indexInfo).ii_IndexAttrNumbers[0] as c_int,
            (*arg).tupDesc,
            &raw mut (*stup).isnull1,
        );
    }
}

unsafe extern "C" fn freestate_cluster(state: *mut Tuplesortstate) {
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let arg: *mut TuplesortClusterArg = (*base).arg as *mut TuplesortClusterArg;

    /* Free any execution state created for CLUSTER case */
    if !(*arg).estate.is_null() {
        let econtext: *mut ExprContext = GetPerTupleExprContext((*arg).estate);

        ExecDropSingleTupleTableSlot((*econtext).ecxt_scantuple);
        FreeExecutorState((*arg).estate);
    }
}

/*
 * Routines specialized for IndexTuple case
 *
 * The btree and hash cases require separate comparison functions, but the
 * IndexTuple representation is the same so the copy/write/read support
 * functions can be shared.
 */

unsafe extern "C" fn removeabbrev_index(
    state: *mut Tuplesortstate,
    stups: *mut SortTuple,
    count: c_int,
) {
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let arg: *mut TuplesortIndexArg = (*base).arg as *mut TuplesortIndexArg;
    let mut i: c_int;

    i = 0;
    while i < count {
        let tuple: IndexTuple;
        let stup: *mut SortTuple = stups.offset(i as isize);

        tuple = (*stup).tuple as IndexTuple;
        (*stup).datum1 = index_getattr(
            tuple,
            1,
            RelationGetDescr((*arg).indexRel),
            &raw mut (*stup).isnull1,
        );
        i += 1;
    }
}

#[unsafe(link_section = pg_sys::fn_address_section!("ct_btree"))]
pub(crate) unsafe extern "C" fn comparetup_index_btree(
    a: *const SortTuple,
    b: *const SortTuple,
    state: *mut Tuplesortstate,
) -> c_int {
    comparetup_index_btree_inline(a, b, state)
}

/* PERF: the body of comparetup_index_btree(); see comparetup_heap_inline. */
#[inline(always)]
pub(crate) unsafe fn comparetup_index_btree_inline(
    a: *const SortTuple,
    b: *const SortTuple,
    state: *mut Tuplesortstate,
) -> c_int {
    /*
     * This is similar to comparetup_heap(), but expects index tuples.  There
     * is also special handling for enforcing uniqueness, and special
     * treatment for equal keys at the end.
     */
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let sortKey: SortSupport = (*base).sortKeys;
    let compare: int32;

    /* Compare the leading sort key */
    compare = apply_sort_comparator_fast(
        (*a).datum1,
        (*a).isnull1,
        (*b).datum1,
        (*b).isnull1,
        sortKey,
    );
    if compare != 0 {
        return compare;
    }

    /* Compare additional sort keys */
    comparetup_index_btree_tiebreak(a, b, state)
}

unsafe extern "C" fn comparetup_index_btree_tiebreak(
    a: *const SortTuple,
    b: *const SortTuple,
    state: *mut Tuplesortstate,
) -> c_int {
    pg_func!(comparetup_index_btree_tiebreak);
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let arg: *mut TuplesortIndexBTreeArg = (*base).arg as *mut TuplesortIndexBTreeArg;
    let mut sortKey: SortSupport = (*base).sortKeys;
    let tuple1: IndexTuple;
    let tuple2: IndexTuple;
    let keysz: c_int;
    let tupDes: TupleDesc;
    let mut equal_hasnull: bool = false;
    let mut nkey: c_int;
    let mut compare: int32;
    let mut datum1: Datum;
    let mut datum2: Datum;
    let mut isnull1: bool = false;
    let mut isnull2: bool = false;

    tuple1 = (*a).tuple as IndexTuple;
    tuple2 = (*b).tuple as IndexTuple;
    keysz = (*base).nKeys;
    tupDes = RelationGetDescr((*arg).index.indexRel);

    if (*sortKey).abbrev_converter.is_some() {
        datum1 = index_getattr(tuple1, 1, tupDes, &raw mut isnull1);
        datum2 = index_getattr(tuple2, 1, tupDes, &raw mut isnull2);

        compare = ApplySortAbbrevFullComparator(datum1, isnull1, datum2, isnull2, sortKey);
        if compare != 0 {
            return compare;
        }
    }

    /* they are equal, so we only need to examine one null flag */
    if (*a).isnull1 {
        equal_hasnull = true;
    }

    sortKey = sortKey.offset(1);
    nkey = 2;
    while nkey <= keysz {
        datum1 = index_getattr(tuple1, nkey, tupDes, &raw mut isnull1);
        datum2 = index_getattr(tuple2, nkey, tupDes, &raw mut isnull2);

        compare = apply_sort_comparator_fast(datum1, isnull1, datum2, isnull2, sortKey);
        if compare != 0 {
            return compare; /* done when we find unequal attributes */
        }

        /* they are equal, so we only need to examine one null flag */
        if isnull1 {
            equal_hasnull = true;
        }
        nkey += 1;
        sortKey = sortKey.offset(1);
    }

    /*
     * If btree has asked us to enforce uniqueness, complain if two equal
     * tuples are detected (unless there was at least one NULL field and NULLS
     * NOT DISTINCT was not set).
     *
     * It is sufficient to make the test here, because if two tuples are equal
     * they *must* get compared at some stage of the sort --- otherwise the
     * sort algorithm wouldn't have checked whether one must appear before the
     * other.
     */
    if (*arg).enforceUnique && !(!(*arg).uniqueNullsNotDistinct && equal_hasnull) {
        /* uninitialized in the C */
        let mut values: [Datum; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
        /* uninitialized in the C */
        let mut isnull: [bool; INDEX_MAX_KEYS as usize] = [false; INDEX_MAX_KEYS as usize];
        let key_desc: *mut c_char;

        /*
         * Some rather brain-dead implementations of qsort (such as the one in
         * QNX 4) will sometimes call the comparison routine to compare a
         * value to itself, but we always use our own implementation, which
         * does not.
         */
        Assert!(tuple1 != tuple2);

        index_deform_tuple(
            tuple1,
            tupDes,
            (&raw mut values).cast::<Datum>(),
            (&raw mut isnull).cast::<bool>(),
        );

        key_desc = BuildIndexValueDescription(
            (*arg).index.indexRel,
            (&raw const values).cast::<Datum>(),
            (&raw const isnull).cast::<bool>(),
        );

        ereport!(
            ERROR,
            errcode(ERRCODE_UNIQUE_VIOLATION),
            errmsg!(
                "could not create unique index \"%s\"",
                RelationGetRelationName((*arg).index.indexRel)
            ),
            if !key_desc.is_null() {
                errdetail!("Key %s is duplicated.", key_desc)
            } else {
                errdetail!("Duplicate keys exist.")
            },
            errtableconstraint(
                (*arg).index.heapRel,
                RelationGetRelationName((*arg).index.indexRel)
            )
        );
    }

    /*
     * If key values are equal, we sort on ItemPointer.  This is required for
     * btree indexes, since heap TID is treated as an implicit last key
     * attribute in order to ensure that all keys in the index are physically
     * unique.
     */
    {
        let blk1: BlockNumber = ItemPointerGetBlockNumber(&raw const (*tuple1).t_tid);
        let blk2: BlockNumber = ItemPointerGetBlockNumber(&raw const (*tuple2).t_tid);

        if blk1 != blk2 {
            return if blk1 < blk2 { -1 } else { 1 };
        }
    }
    {
        let pos1: OffsetNumber = ItemPointerGetOffsetNumber(&raw const (*tuple1).t_tid);
        let pos2: OffsetNumber = ItemPointerGetOffsetNumber(&raw const (*tuple2).t_tid);

        if pos1 != pos2 {
            return if pos1 < pos2 { -1 } else { 1 };
        }
    }

    /* ItemPointer values should never be equal */
    Assert!(false);

    0
}

unsafe extern "C" fn comparetup_index_hash(
    a: *const SortTuple,
    b: *const SortTuple,
    state: *mut Tuplesortstate,
) -> c_int {
    let bucket1: Bucket;
    let bucket2: Bucket;
    let hash1: uint32;
    let hash2: uint32;
    let tuple1: IndexTuple;
    let tuple2: IndexTuple;
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let arg: *mut TuplesortIndexHashArg = (*base).arg as *mut TuplesortIndexHashArg;

    /*
     * Fetch hash keys and mask off bits we don't want to sort by, so that the
     * initial sort is just on the bucket number.  We know that the first
     * column of the index tuple is the hash key.
     */
    Assert!(!(*a).isnull1);
    bucket1 = _hash_hashkey2bucket(
        DatumGetUInt32((*a).datum1),
        (*arg).max_buckets,
        (*arg).high_mask,
        (*arg).low_mask,
    );
    Assert!(!(*b).isnull1);
    bucket2 = _hash_hashkey2bucket(
        DatumGetUInt32((*b).datum1),
        (*arg).max_buckets,
        (*arg).high_mask,
        (*arg).low_mask,
    );
    if bucket1 > bucket2 {
        return 1;
    } else if bucket1 < bucket2 {
        return -1;
    }

    /*
     * If bucket values are equal, sort by hash values.  This allows us to
     * insert directly onto bucket/overflow pages, where the index tuples are
     * stored in hash order to allow fast binary search within each page.
     */
    hash1 = DatumGetUInt32((*a).datum1);
    hash2 = DatumGetUInt32((*b).datum1);
    if hash1 > hash2 {
        return 1;
    } else if hash1 < hash2 {
        return -1;
    }

    /*
     * If hash values are equal, we sort on ItemPointer.  This does not affect
     * validity of the finished index, but it may be useful to have index
     * scans in physical order.
     */
    tuple1 = (*a).tuple as IndexTuple;
    tuple2 = (*b).tuple as IndexTuple;

    {
        let blk1: BlockNumber = ItemPointerGetBlockNumber(&raw const (*tuple1).t_tid);
        let blk2: BlockNumber = ItemPointerGetBlockNumber(&raw const (*tuple2).t_tid);

        if blk1 != blk2 {
            return if blk1 < blk2 { -1 } else { 1 };
        }
    }
    {
        let pos1: OffsetNumber = ItemPointerGetOffsetNumber(&raw const (*tuple1).t_tid);
        let pos2: OffsetNumber = ItemPointerGetOffsetNumber(&raw const (*tuple2).t_tid);

        if pos1 != pos2 {
            return if pos1 < pos2 { -1 } else { 1 };
        }
    }

    /* ItemPointer values should never be equal */
    Assert!(false);

    0
}

/*
 * Sorting for hash indexes only uses one sort key, so this shouldn't ever be
 * called. It's only here for consistency.
 */
#[allow(unused_variables)]
unsafe extern "C" fn comparetup_index_hash_tiebreak(
    a: *const SortTuple,
    b: *const SortTuple,
    state: *mut Tuplesortstate,
) -> c_int {
    Assert!(false);

    0
}

unsafe extern "C" fn writetup_index(
    state: *mut Tuplesortstate,
    tape: *mut LogicalTape,
    stup: *mut SortTuple,
) {
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let tuple: IndexTuple = (*stup).tuple as IndexTuple;
    let tuplen: c_uint;

    tuplen = IndexTupleSize(tuple).wrapping_add(size_of::<c_uint>()) as c_uint;
    LogicalTapeWrite(
        tape,
        (&raw const tuplen).cast::<c_void>(),
        size_of::<c_uint>(),
    );
    LogicalTapeWrite(tape, tuple.cast::<c_void>(), IndexTupleSize(tuple));
    if ((*base).sortopt & TUPLESORT_RANDOMACCESS) != 0 {
        /* need trailing length word? */
        LogicalTapeWrite(
            tape,
            (&raw const tuplen).cast::<c_void>(),
            size_of::<c_uint>(),
        );
    }
}

unsafe extern "C" fn readtup_index(
    state: *mut Tuplesortstate,
    stup: *mut SortTuple,
    tape: *mut LogicalTape,
    len: c_uint,
) {
    pg_func!(readtup_index);
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let arg: *mut TuplesortIndexArg = (*base).arg as *mut TuplesortIndexArg;
    let mut tuplen: c_uint = (len as Size).wrapping_sub(size_of::<c_uint>()) as c_uint;
    let tuple: IndexTuple = tuplesort_readtup_alloc(state, tuplen as Size) as IndexTuple;

    LogicalTapeReadExact!(tape, tuple, tuplen as usize);
    if ((*base).sortopt & TUPLESORT_RANDOMACCESS) != 0 {
        /* need trailing length word? */
        LogicalTapeReadExact!(tape, &raw mut tuplen, size_of::<c_uint>());
    }
    (*stup).tuple = tuple.cast::<c_void>();
    /* set up first-column key value */
    (*stup).datum1 = index_getattr(
        tuple,
        1,
        RelationGetDescr((*arg).indexRel),
        &raw mut (*stup).isnull1,
    );
}

/*
 * Routines specialized for BrinTuple case
 */

#[allow(unused_variables)]
unsafe extern "C" fn removeabbrev_index_brin(
    state: *mut Tuplesortstate,
    stups: *mut SortTuple,
    count: c_int,
) {
    let mut i: c_int;

    i = 0;
    while i < count {
        let tuple: *mut BrinSortTuple;
        let stup: *mut SortTuple = stups.offset(i as isize);

        tuple = (*stup).tuple as *mut BrinSortTuple;
        (*stup).datum1 = UInt32GetDatum((*tuple).tuple.bt_blkno);
        i += 1;
    }
}

unsafe extern "C" fn comparetup_index_brin(
    a: *const SortTuple,
    b: *const SortTuple,
    state: *mut Tuplesortstate,
) -> c_int {
    Assert!((*TuplesortstateGetPublic(state)).haveDatum1);

    if DatumGetUInt32((*a).datum1) > DatumGetUInt32((*b).datum1) {
        return 1;
    }

    if DatumGetUInt32((*a).datum1) < DatumGetUInt32((*b).datum1) {
        return -1;
    }

    /* silence compilers */
    0
}

unsafe extern "C" fn writetup_index_brin(
    state: *mut Tuplesortstate,
    tape: *mut LogicalTape,
    stup: *mut SortTuple,
) {
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let tuple: *mut BrinSortTuple = (*stup).tuple as *mut BrinSortTuple;
    let mut tuplen: c_uint = (*tuple).tuplen as c_uint;

    tuplen = (tuplen as Size).wrapping_add(size_of::<c_uint>()) as c_uint;
    LogicalTapeWrite(
        tape,
        (&raw const tuplen).cast::<c_void>(),
        size_of::<c_uint>(),
    );
    LogicalTapeWrite(
        tape,
        (&raw const (*tuple).tuple).cast::<c_void>(),
        (*tuple).tuplen,
    );
    if ((*base).sortopt & TUPLESORT_RANDOMACCESS) != 0 {
        /* need trailing length word? */
        LogicalTapeWrite(
            tape,
            (&raw const tuplen).cast::<c_void>(),
            size_of::<c_uint>(),
        );
    }
}

unsafe extern "C" fn readtup_index_brin(
    state: *mut Tuplesortstate,
    stup: *mut SortTuple,
    tape: *mut LogicalTape,
    len: c_uint,
) {
    pg_func!(readtup_index_brin);
    let tuple: *mut BrinSortTuple;
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let mut tuplen: c_uint = (len as Size).wrapping_sub(size_of::<c_uint>()) as c_uint;

    /*
     * Allocate space for the BRIN sort tuple, which is BrinTuple with an
     * extra length field.
     */
    tuple =
        tuplesort_readtup_alloc(state, BRINSORTTUPLE_SIZE(tuplen as Size)) as *mut BrinSortTuple;

    (*tuple).tuplen = tuplen as Size;

    LogicalTapeReadExact!(tape, &raw mut (*tuple).tuple, tuplen as usize);
    if ((*base).sortopt & TUPLESORT_RANDOMACCESS) != 0 {
        /* need trailing length word? */
        LogicalTapeReadExact!(tape, &raw mut tuplen, size_of::<c_uint>());
    }
    (*stup).tuple = tuple.cast::<c_void>();

    /* set up first-column key value, which is block number */
    (*stup).datum1 = UInt32GetDatum((*tuple).tuple.bt_blkno);
}

/*
 * Routines specialized for GIN case
 */

#[allow(unused_variables)]
unsafe extern "C" fn removeabbrev_index_gin(
    state: *mut Tuplesortstate,
    stups: *mut SortTuple,
    count: c_int,
) {
    pg_func!(removeabbrev_index_gin);
    Assert!(false);
    elog!(ERROR, "removeabbrev_index_gin not implemented");
}

unsafe extern "C" fn comparetup_index_gin(
    a: *const SortTuple,
    b: *const SortTuple,
    state: *mut Tuplesortstate,
) -> c_int {
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);

    Assert!(!(*TuplesortstateGetPublic(state)).haveDatum1);

    _gin_compare_tuples(
        (*a).tuple as *mut GinTuple,
        (*b).tuple as *mut GinTuple,
        (*base).sortKeys,
    )
}

unsafe extern "C" fn writetup_index_gin(
    state: *mut Tuplesortstate,
    tape: *mut LogicalTape,
    stup: *mut SortTuple,
) {
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let tuple: *mut GinTuple = (*stup).tuple as *mut GinTuple;
    let mut tuplen: c_uint = (*tuple).tuplen as c_uint;

    tuplen = (tuplen as Size).wrapping_add(size_of::<c_uint>()) as c_uint;
    LogicalTapeWrite(
        tape,
        (&raw const tuplen).cast::<c_void>(),
        size_of::<c_uint>(),
    );
    LogicalTapeWrite(tape, tuple.cast::<c_void>(), (*tuple).tuplen as Size);
    if ((*base).sortopt & TUPLESORT_RANDOMACCESS) != 0 {
        /* need trailing length word? */
        LogicalTapeWrite(
            tape,
            (&raw const tuplen).cast::<c_void>(),
            size_of::<c_uint>(),
        );
    }
}

unsafe extern "C" fn readtup_index_gin(
    state: *mut Tuplesortstate,
    stup: *mut SortTuple,
    tape: *mut LogicalTape,
    len: c_uint,
) {
    pg_func!(readtup_index_gin);
    let tuple: *mut GinTuple;
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let mut tuplen: c_uint = (len as Size).wrapping_sub(size_of::<c_uint>()) as c_uint;

    /*
     * Allocate space for the GIN sort tuple, which already has the proper
     * length included in the header.
     */
    tuple = tuplesort_readtup_alloc(state, tuplen as Size) as *mut GinTuple;

    (*tuple).tuplen = tuplen as c_int;

    LogicalTapeReadExact!(tape, tuple, tuplen as usize);
    if ((*base).sortopt & TUPLESORT_RANDOMACCESS) != 0 {
        /* need trailing length word? */
        LogicalTapeReadExact!(tape, &raw mut tuplen, size_of::<c_uint>());
    }
    (*stup).tuple = tuple.cast::<c_void>();

    /* no abbreviations (FIXME maybe use attrnum for this?) */
    (*stup).datum1 = 0 as Datum;
}

/*
 * Routines specialized for DatumTuple case
 */

#[allow(unused_variables)]
unsafe extern "C" fn removeabbrev_datum(
    state: *mut Tuplesortstate,
    stups: *mut SortTuple,
    count: c_int,
) {
    let mut i: c_int;

    i = 0;
    while i < count {
        let stup: *mut SortTuple = stups.offset(i as isize);

        (*stup).datum1 = PointerGetDatum((*stup).tuple);
        i += 1;
    }
}

#[unsafe(link_section = pg_sys::fn_address_section!("ct_datum"))]
pub(crate) unsafe extern "C" fn comparetup_datum(
    a: *const SortTuple,
    b: *const SortTuple,
    state: *mut Tuplesortstate,
) -> c_int {
    comparetup_datum_inline(a, b, state)
}

/* PERF: the body of comparetup_datum(); see comparetup_heap_inline. */
#[inline(always)]
pub(crate) unsafe fn comparetup_datum_inline(
    a: *const SortTuple,
    b: *const SortTuple,
    state: *mut Tuplesortstate,
) -> c_int {
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let compare: c_int;

    compare = apply_sort_comparator_fast(
        (*a).datum1,
        (*a).isnull1,
        (*b).datum1,
        (*b).isnull1,
        (*base).sortKeys,
    );
    if compare != 0 {
        return compare;
    }

    comparetup_datum_tiebreak(a, b, state)
}

/*
 * PERF: apply_sort_comparator_fast() for a leading key whose comparator is
 * ssup_datum_unsigned_cmp (always so for abbreviated keys): that branch
 * taken without testing for the other two comparators first, the same
 * value.  tuplesort.rs's qsort_tuple_fast() tests the comparator once per
 * qsort call and then runs the instances that use the two functions below.
 */
#[inline(always)]
unsafe fn apply_sort_comparator_unsigned(
    datum1: Datum,
    isNull1: bool,
    datum2: Datum,
    isNull2: bool,
    ssup: SortSupport,
) -> c_int {
    let mut compare: c_int;

    if isNull1 || isNull2 {
        return apply_sort_comparator_fast(datum1, isNull1, datum2, isNull2, ssup);
    }
    compare = ssup_datum_unsigned_cmp(datum1, datum2, ssup);
    if (*ssup).ssup_reverse {
        INVERT_COMPARE_RESULT(&raw mut compare);
    }
    compare
}

/* PERF: comparetup_datum() with an unsigned leading comparator; see above. */
#[inline(always)]
pub(crate) unsafe fn comparetup_datum_unsigned_inline(
    a: *const SortTuple,
    b: *const SortTuple,
    state: *mut Tuplesortstate,
) -> c_int {
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let compare: c_int = apply_sort_comparator_unsigned(
        (*a).datum1,
        (*a).isnull1,
        (*b).datum1,
        (*b).isnull1,
        (*base).sortKeys,
    );

    if compare != 0 {
        return compare;
    }
    comparetup_datum_tiebreak(a, b, state)
}

/* PERF: comparetup_index_btree() with an unsigned leading comparator. */
#[inline(always)]
pub(crate) unsafe fn comparetup_index_btree_unsigned_inline(
    a: *const SortTuple,
    b: *const SortTuple,
    state: *mut Tuplesortstate,
) -> c_int {
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let compare: c_int = apply_sort_comparator_unsigned(
        (*a).datum1,
        (*a).isnull1,
        (*b).datum1,
        (*b).isnull1,
        (*base).sortKeys,
    );

    if compare != 0 {
        return compare;
    }
    comparetup_index_btree_tiebreak(a, b, state)
}

unsafe extern "C" fn comparetup_datum_tiebreak(
    a: *const SortTuple,
    b: *const SortTuple,
    state: *mut Tuplesortstate,
) -> c_int {
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let mut compare: int32 = 0;

    /* if we have abbreviations, then "tuple" has the original value */
    if (*(*base).sortKeys).abbrev_converter.is_some() {
        compare = ApplySortAbbrevFullComparator(
            PointerGetDatum((*a).tuple),
            (*a).isnull1,
            PointerGetDatum((*b).tuple),
            (*b).isnull1,
            (*base).sortKeys,
        );
    }

    compare
}

unsafe extern "C" fn writetup_datum(
    state: *mut Tuplesortstate,
    tape: *mut LogicalTape,
    stup: *mut SortTuple,
) {
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let arg: *mut TuplesortDatumArg = (*base).arg as *mut TuplesortDatumArg;
    let waddr: *mut c_void;
    let tuplen: c_uint;
    let writtenlen: c_uint;

    if (*stup).isnull1 {
        waddr = null_mut();
        tuplen = 0;
    } else if !(*base).tuples {
        waddr = (&raw mut (*stup).datum1).cast::<c_void>();
        tuplen = size_of::<Datum>() as c_uint;
    } else {
        waddr = (*stup).tuple;
        tuplen = datumGetSize(PointerGetDatum((*stup).tuple), false, (*arg).datumTypeLen) as c_uint;
        Assert!(tuplen != 0);
    }

    writtenlen = (tuplen as Size).wrapping_add(size_of::<c_uint>()) as c_uint;

    LogicalTapeWrite(
        tape,
        (&raw const writtenlen).cast::<c_void>(),
        size_of::<c_uint>(),
    );
    LogicalTapeWrite(tape, waddr, tuplen as Size);
    if ((*base).sortopt & TUPLESORT_RANDOMACCESS) != 0 {
        /* need trailing length word? */
        LogicalTapeWrite(
            tape,
            (&raw const writtenlen).cast::<c_void>(),
            size_of::<c_uint>(),
        );
    }
}

unsafe extern "C" fn readtup_datum(
    state: *mut Tuplesortstate,
    stup: *mut SortTuple,
    tape: *mut LogicalTape,
    len: c_uint,
) {
    pg_func!(readtup_datum);
    let base: *mut TuplesortPublic = TuplesortstateGetPublic(state);
    let mut tuplen: c_uint = (len as Size).wrapping_sub(size_of::<c_uint>()) as c_uint;

    if tuplen == 0 {
        /* it's NULL */
        (*stup).datum1 = 0 as Datum;
        (*stup).isnull1 = true;
        (*stup).tuple = null_mut();
    } else if !(*base).tuples {
        Assert!(tuplen as Size == size_of::<Datum>());
        LogicalTapeReadExact!(tape, &raw mut (*stup).datum1, tuplen as usize);
        (*stup).isnull1 = false;
        (*stup).tuple = null_mut();
    } else {
        let raddr: *mut c_void = tuplesort_readtup_alloc(state, tuplen as Size);

        LogicalTapeReadExact!(tape, raddr, tuplen as usize);
        (*stup).datum1 = PointerGetDatum(raddr);
        (*stup).isnull1 = false;
        (*stup).tuple = raddr;
    }

    if ((*base).sortopt & TUPLESORT_RANDOMACCESS) != 0 {
        /* need trailing length word? */
        LogicalTapeReadExact!(tape, &raw mut tuplen, size_of::<c_uint>());
    }
}
