/*-------------------------------------------------------------------------
 *
 * execGrouping.rs
 *	  executor utility routines for grouping, hashing, and aggregation
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/executor/execGrouping.rs
 *
 * Ported from execGrouping.c.
 *
 * Port notes.
 *
 * The C instantiates lib/simplehash.h for the tuple hash table (prefix
 * "tuplehash", SH_SCOPE extern).  Its Rust form is the template in pg_sys
 * (include/lib/simplehash.rs), instantiated below on the type `tuplehash`.
 * execnodes.h declares the same table with SH_DECLARE, so the bindings have
 * the C's table type (pg_sys::tuplehash_hash, held in
 * TupleHashTableData.hashtab), its iterator type and the `tuplehash_*`
 * functions; this file defines and exports those functions, each taking the
 * bindings' types and converting the table pointer once to the template's
 * table type, SH_TYPE<tuplehash>, whose layout is checked against the
 * bindings' below.  The element's status member is a uint32, so the
 * instantiation reads and writes it with SH_GET_STATUS and SH_SET_STATUS.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case, non_upper_case_globals, non_camel_case_types)]

use core::ffi::*;
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{SIZE_MAX, isnan};
use pg_sys::*;

pg_check_decl!(tuplehash_create(_, _, _));
pg_check_decl!(tuplehash_destroy(_));
pg_check_decl!(tuplehash_reset(_));
pg_check_decl!(tuplehash_grow(_, _));
pg_check_decl!(tuplehash_insert(_, _, _));
pg_check_decl!(tuplehash_insert_hash(_, _, _, _));
pg_check_decl!(tuplehash_lookup(_, _));
pg_check_decl!(tuplehash_lookup_hash(_, _, _));
pg_check_decl!(tuplehash_delete(_, _));
pg_check_decl!(tuplehash_delete_item(_, _));
pg_check_decl!(tuplehash_start_iterate(_, _));
pg_check_decl!(tuplehash_start_iterate_at(_, _, _));
pg_check_decl!(tuplehash_iterate(_, _));
pg_check_decl!(tuplehash_estimate_space(_));
pg_check_decl!(tuplehash_stat(_));
pg_check_decl!(execTuplesMatchPrepare(_, _, _, _, _, _));
pg_check_decl!(execTuplesHashPrepare(_, _, _, _));
pg_check_decl!(BuildTupleHashTable(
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
pg_check_decl!(ResetTupleHashTable(_));
pg_check_decl!(EstimateTupleHashTableSpace(_, _, _));
pg_check_decl!(LookupTupleHashEntry(_, _, _, _));
pg_check_decl!(TupleHashTableHash(_, _));
pg_check_decl!(LookupTupleHashEntryHash(_, _, _, _));
pg_check_decl!(FindTupleHashEntry(_, _, _, _));

/*
 * Define parameters for tuple hash table code generation. The interface is
 * *also* declared in execnodes.h (to generate the types, which are externally
 * visible).
 *
 * #define SH_PREFIX tuplehash
 * #define SH_ELEMENT_TYPE TupleHashEntryData
 * #define SH_KEY_TYPE MinimalTuple
 * #define SH_KEY firstTuple
 * #define SH_HASH_KEY(tb, key) TupleHashTableHash_internal(tb, key)
 * #define SH_EQUAL(tb, a, b) TupleHashTableMatch(tb, a, b) == 0
 * #define SH_SCOPE extern
 * #define SH_STORE_HASH
 * #define SH_GET_HASH(tb, a) a->hash
 * #define SH_DEFINE
 * #include "lib/simplehash.h"
 *
 * SH_FILLFACTOR, SH_GROW_MAX_DIB, SH_GROW_MAX_MOVE and
 * SH_GROW_MIN_FILLFACTOR are not defined: the trait's defaults are the
 * header's.
 */
struct tuplehash;

impl SimpleHash for tuplehash {
    type SH_ELEMENT_TYPE = TupleHashEntryData;
    type SH_KEY_TYPE = MinimalTuple;

    const SH_STORE_HASH: bool = true;

    const SH_COMPUTE_SIZE_NAME: &'static CStr = c"tuplehash_compute_size";
    const SH_INSERT_HASH_INTERNAL_NAME: &'static CStr = c"tuplehash_insert_hash_internal";
    const SH_STAT_NAME: &'static CStr = c"tuplehash_stat";

    unsafe fn SH_KEY(a: *mut TupleHashEntryData) -> *mut MinimalTuple {
        &raw mut (*a).firstTuple
    }

    /*
     * The status member is a uint32.  The C compares it with the SH_STATUS
     * constants in unsigned int and assigns them to it; the conversion to
     * int here gives the same result of each comparison for every value.
     */
    unsafe fn SH_GET_STATUS(a: *mut TupleHashEntryData) -> c_int {
        (*a).status as c_int
    }

    unsafe fn SH_SET_STATUS(a: *mut TupleHashEntryData, status: SH_STATUS) {
        (*a).status = status as uint32;
    }

    unsafe fn SH_HASH_KEY(tb: *mut SH_TYPE<tuplehash>, key: MinimalTuple) -> uint32 {
        TupleHashTableHash_internal(tb.cast::<tuplehash_hash>(), key)
    }

    unsafe fn SH_EQUAL(tb: *mut SH_TYPE<tuplehash>, a: MinimalTuple, b: MinimalTuple) -> bool {
        TupleHashTableMatch(tb.cast::<tuplehash_hash>(), a, b) == 0
    }

    unsafe fn SH_GET_HASH(_tb: *mut SH_TYPE<tuplehash>, a: *mut TupleHashEntryData) -> *mut uint32 {
        &raw mut (*a).hash
    }
}

/*
 * The template's table and iterator types for this instantiation must have
 * the layout of the C's, as execnodes.h declares them (the bindings'
 * tuplehash_hash and tuplehash_iterator).
 */
const _: () = {
    assert!(size_of::<SH_TYPE<tuplehash>>() == size_of::<tuplehash_hash>());
    assert!(offset_of!(SH_TYPE<tuplehash>, size) == offset_of!(tuplehash_hash, size));
    assert!(offset_of!(SH_TYPE<tuplehash>, members) == offset_of!(tuplehash_hash, members));
    assert!(offset_of!(SH_TYPE<tuplehash>, sizemask) == offset_of!(tuplehash_hash, sizemask));
    assert!(
        offset_of!(SH_TYPE<tuplehash>, grow_threshold)
            == offset_of!(tuplehash_hash, grow_threshold)
    );
    assert!(offset_of!(SH_TYPE<tuplehash>, data) == offset_of!(tuplehash_hash, data));
    assert!(offset_of!(SH_TYPE<tuplehash>, ctx) == offset_of!(tuplehash_hash, ctx));
    assert!(
        offset_of!(SH_TYPE<tuplehash>, private_data) == offset_of!(tuplehash_hash, private_data)
    );
    assert!(size_of::<SH_ITERATOR>() == size_of::<tuplehash_iterator>());
    assert!(offset_of!(SH_ITERATOR, cur) == offset_of!(tuplehash_iterator, cur));
    assert!(offset_of!(SH_ITERATOR, end) == offset_of!(tuplehash_iterator, end));
    assert!(offset_of!(SH_ITERATOR, done) == offset_of!(tuplehash_iterator, done));
};

/*
 * The functions of the template, with SH_SCOPE extern: each takes and
 * returns the bindings' types, as execnodes.h declares them.
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplehash_create(
    ctx: MemoryContext,
    nelements: uint32,
    private_data: *mut c_void,
) -> *mut tuplehash_hash {
    SH_CREATE::<tuplehash>(ctx, nelements, private_data).cast::<tuplehash_hash>()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplehash_destroy(tb: *mut tuplehash_hash) {
    SH_DESTROY::<tuplehash>(tb.cast::<SH_TYPE<tuplehash>>())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplehash_reset(tb: *mut tuplehash_hash) {
    SH_RESET::<tuplehash>(tb.cast::<SH_TYPE<tuplehash>>())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplehash_grow(tb: *mut tuplehash_hash, newsize: uint64) {
    SH_GROW::<tuplehash>(tb.cast::<SH_TYPE<tuplehash>>(), newsize)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplehash_insert(
    tb: *mut tuplehash_hash,
    key: MinimalTuple,
    found: *mut bool,
) -> *mut TupleHashEntryData {
    SH_INSERT::<tuplehash>(tb.cast::<SH_TYPE<tuplehash>>(), key, found)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplehash_insert_hash(
    tb: *mut tuplehash_hash,
    key: MinimalTuple,
    hash: uint32,
    found: *mut bool,
) -> *mut TupleHashEntryData {
    SH_INSERT_HASH::<tuplehash>(tb.cast::<SH_TYPE<tuplehash>>(), key, hash, found)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplehash_lookup(
    tb: *mut tuplehash_hash,
    key: MinimalTuple,
) -> *mut TupleHashEntryData {
    SH_LOOKUP::<tuplehash>(tb.cast::<SH_TYPE<tuplehash>>(), key)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplehash_lookup_hash(
    tb: *mut tuplehash_hash,
    key: MinimalTuple,
    hash: uint32,
) -> *mut TupleHashEntryData {
    SH_LOOKUP_HASH::<tuplehash>(tb.cast::<SH_TYPE<tuplehash>>(), key, hash)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplehash_delete(tb: *mut tuplehash_hash, key: MinimalTuple) -> bool {
    SH_DELETE::<tuplehash>(tb.cast::<SH_TYPE<tuplehash>>(), key)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplehash_delete_item(
    tb: *mut tuplehash_hash,
    entry: *mut TupleHashEntryData,
) {
    SH_DELETE_ITEM::<tuplehash>(tb.cast::<SH_TYPE<tuplehash>>(), entry)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplehash_start_iterate(
    tb: *mut tuplehash_hash,
    iter: *mut tuplehash_iterator,
) {
    SH_START_ITERATE::<tuplehash>(tb.cast::<SH_TYPE<tuplehash>>(), iter.cast::<SH_ITERATOR>())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplehash_start_iterate_at(
    tb: *mut tuplehash_hash,
    iter: *mut tuplehash_iterator,
    at: uint32,
) {
    SH_START_ITERATE_AT::<tuplehash>(
        tb.cast::<SH_TYPE<tuplehash>>(),
        iter.cast::<SH_ITERATOR>(),
        at,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplehash_iterate(
    tb: *mut tuplehash_hash,
    iter: *mut tuplehash_iterator,
) -> *mut TupleHashEntryData {
    SH_ITERATE::<tuplehash>(tb.cast::<SH_TYPE<tuplehash>>(), iter.cast::<SH_ITERATOR>())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplehash_estimate_space(nentries: f64) -> usize {
    SH_ESTIMATE_SPACE::<tuplehash>(nentries)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplehash_stat(tb: *mut tuplehash_hash) {
    SH_STAT::<tuplehash>(tb.cast::<SH_TYPE<tuplehash>>())
}

/*****************************************************************************
 *		Utility routines for grouping tuples together
 *****************************************************************************/

/*
 * execTuplesMatchPrepare
 *		Build expression that can be evaluated using ExecQual(), returning
 *		whether an ExprContext's inner/outer tuples are NOT DISTINCT
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn execTuplesMatchPrepare(
    desc: TupleDesc,
    numCols: c_int,
    keyColIdx: *const AttrNumber,
    eqOperators: *const Oid,
    collations: *const Oid,
    parent: *mut PlanState,
) -> *mut ExprState {
    let eqFunctions: *mut Oid;
    let mut i: c_int;
    let expr: *mut ExprState;

    if numCols == 0 {
        return null_mut();
    }

    eqFunctions = palloc((numCols as Size).wrapping_mul(size_of::<Oid>())).cast::<Oid>();

    /* lookup equality functions */
    i = 0;
    while i < numCols {
        *eqFunctions.add(i as usize) = get_opcode(*eqOperators.add(i as usize));
        i += 1;
    }

    /* build actual expression */
    expr = ExecBuildGroupingEqual(
        desc,
        desc,
        null_mut(),
        null_mut(),
        numCols,
        keyColIdx,
        eqFunctions,
        collations,
        parent,
    );

    expr
}

/*
 * execTuplesHashPrepare
 *		Look up the equality and hashing functions needed for a TupleHashTable.
 *
 * This is similar to execTuplesMatchPrepare, but we also need to find the
 * hash functions associated with the equality operators.  *eqFunctions and
 * *hashFunctions receive the palloc'd result arrays.
 *
 * Note: we expect that the given operators are not cross-type comparisons.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn execTuplesHashPrepare(
    numCols: c_int,
    eqOperators: *const Oid,
    eqFuncOids: *mut *mut Oid,
    hashFunctions: *mut *mut FmgrInfo,
) {
    pg_func!(execTuplesHashPrepare);
    let mut i: c_int;

    *eqFuncOids = palloc((numCols as Size).wrapping_mul(size_of::<Oid>())).cast::<Oid>();
    *hashFunctions =
        palloc((numCols as Size).wrapping_mul(size_of::<FmgrInfo>())).cast::<FmgrInfo>();

    i = 0;
    while i < numCols {
        let eq_opr: Oid = *eqOperators.add(i as usize);
        let eq_function: Oid;
        let mut left_hash_function: Oid = 0;
        let mut right_hash_function: Oid = 0;

        eq_function = get_opcode(eq_opr);
        if !get_op_hash_functions(
            eq_opr,
            &raw mut left_hash_function,
            &raw mut right_hash_function,
        ) {
            elog!(
                ERROR,
                "could not find hash function for hash operator %u",
                eq_opr
            );
        }
        /* We're not supporting cross-type cases here */
        Assert!(left_hash_function == right_hash_function);
        *(*eqFuncOids).add(i as usize) = eq_function;
        fmgr_info(right_hash_function, (*hashFunctions).add(i as usize));
        i += 1;
    }
}

/*****************************************************************************
 *		Utility routines for all-in-memory hash tables
 *
 * These routines build hash tables for grouping tuples together (eg, for
 * hash aggregation).  There is one entry for each not-distinct set of tuples
 * presented.
 *****************************************************************************/

/*
 * Construct an empty TupleHashTable
 *
 *	parent: PlanState node that will own this hash table
 *	inputDesc: tuple descriptor for input tuples
 *	inputOps: slot ops for input tuples, or NULL if unknown or not fixed
 *	numCols: number of columns to be compared (length of next 4 arrays)
 *	keyColIdx: indexes of tuple columns to compare
 *	eqfuncoids: OIDs of equality comparison functions to use
 *	hashfunctions: FmgrInfos of datatype-specific hashing functions to use
 *	collations: collations to use in comparisons
 *	nelements: initial estimate of hashtable size
 *	additionalsize: size of data that may be stored along with the hash entry
 *	metacxt: memory context for long-lived data and the simplehash table
 *	tuplescxt: memory context in which to store the hashed tuples themselves
 *	tempcxt: short-lived context for evaluation hash and comparison functions
 *	use_variable_hash_iv: if true, adjust hash IV per-parallel-worker
 *
 * The hashfunctions array may be made with execTuplesHashPrepare().  Note they
 * are not cross-type functions, but expect to see the table datatype(s)
 * on both sides.
 *
 * Note that the keyColIdx, hashfunctions, and collations arrays must be
 * allocated in storage that will live as long as the hashtable does.
 *
 * The metacxt and tuplescxt are separate because it's usually desirable for
 * tuplescxt to be a BumpContext to avoid memory wastage, while metacxt must
 * support pfree in case the simplehash table needs to be enlarged.  (We could
 * simplify the API of TupleHashTables by managing the tuplescxt internally.
 * But that would be disadvantageous to nodeAgg.c and nodeSubplan.c, which use
 * a single tuplescxt for multiple TupleHashTables that are reset together.)
 *
 * LookupTupleHashEntry, FindTupleHashEntry, and related functions may leak
 * memory in the tempcxt.  It is caller's responsibility to reset that context
 * reasonably often, typically once per tuple.  (We do it that way, rather
 * than managing an extra context within the hashtable, because in many cases
 * the caller can specify a tempcxt that it needs to reset per-tuple anyway.)
 *
 * We don't currently provide DestroyTupleHashTable functionality; the hash
 * table will be cleaned up at destruction of the metacxt.  (Some callers
 * bother to delete the tuplescxt explicitly, though it'd be sufficient to
 * ensure it's a child of the metacxt.)  There's not much point in working
 * harder than this so long as the expression-evaluation infrastructure
 * behaves similarly.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BuildTupleHashTable(
    parent: *mut PlanState,
    inputDesc: TupleDesc,
    inputOps: *const TupleTableSlotOps,
    numCols: c_int,
    keyColIdx: *mut AttrNumber,
    eqfuncoids: *const Oid,
    hashfunctions: *mut FmgrInfo,
    collations: *mut Oid,
    nelements: f64,
    mut additionalsize: Size,
    metacxt: MemoryContext,
    tuplescxt: MemoryContext,
    tempcxt: MemoryContext,
    use_variable_hash_iv: bool,
) -> TupleHashTable {
    let hashtable: TupleHashTable;
    let mut nbuckets: uint32;
    let oldcontext: MemoryContext;
    let mut hash_iv: uint32 = 0;

    /*
     * tuplehash_create requires a uint32 element count, so we had better
     * clamp the given nelements to fit in that.  We'd also better do
     * something sane when faced with a zero or NaN estimate.  There are
     * various reasons why the planner might not be able to provide a good
     * estimate here; for example, recursive CTEs don't base their estimate on
     * anything reliable and can yield some rather large estimates.  Here we
     * cap nbuckets to hash_mem to help prevent insane memory allocations. The
     * hash table can still grow when the bucket count is insufficient. That
     * will make the query a little slower, but that's better than outright
     * failing due to OOM if we were to request an insane bucket count.
     * Queries being slightly slower with smaller work_mem values is also
     * aligned to user expectations.  We purposefully don't include the tuple
     * width in this calculation, as that would make the cap depend on planner
     * estimates for the tuple width, which could also be unreliable.
     */
    if isnan(nelements) != 0 || nelements <= 0.0 {
        nbuckets = 1;
    } else {
        let entrysize: usize;
        let hash_mem_limit: usize;

        /* below PG_UINT32_MAX and above zero: in range for the conversion */
        if nelements >= PG_UINT32_MAX as f64 {
            nbuckets = PG_UINT32_MAX;
        } else {
            nbuckets = nelements as uint32;
        }

        entrysize = size_of::<TupleHashEntryData>().wrapping_add(additionalsize);
        /* entrysize is at least sizeof(TupleHashEntryData), never zero */
        hash_mem_limit = get_hash_memory_limit() / entrysize;
        if nbuckets as usize > hash_mem_limit {
            nbuckets = hash_mem_limit as uint32;
        }
    }

    /* tuplescxt must be separate, else ResetTupleHashTable breaks things */
    Assert!(metacxt != tuplescxt);

    /* ensure additionalsize is maxalign'ed */
    additionalsize = MAXALIGN(additionalsize);

    oldcontext = MemoryContextSwitchTo(metacxt);

    hashtable = palloc_object::<TupleHashTableData>();

    (*hashtable).numCols = numCols;
    (*hashtable).keyColIdx = keyColIdx;
    (*hashtable).tab_collations = collations;
    (*hashtable).tuplescxt = tuplescxt;
    (*hashtable).tempcxt = tempcxt;
    (*hashtable).additionalsize = additionalsize;
    (*hashtable).tableslot = null_mut(); /* will be made on first lookup */
    (*hashtable).inputslot = null_mut();
    (*hashtable).in_hash_expr = null_mut();
    (*hashtable).cur_eq_func = null_mut();

    /*
     * If parallelism is in use, even if the leader backend is performing the
     * scan itself, we don't want to create the hashtable exactly the same way
     * in all workers. As hashtables are iterated over in keyspace-order,
     * doing so in all processes in the same way is likely to lead to
     * "unbalanced" hashtables when the table size initially is
     * underestimated.
     */
    if use_variable_hash_iv {
        hash_iv = murmurhash32(ParallelWorkerNumber as uint32);
    }

    (*hashtable).hashtab = tuplehash_create(metacxt, nbuckets, hashtable.cast::<c_void>());

    /*
     * We copy the input tuple descriptor just for safety --- we assume all
     * input tuples will have equivalent descriptors.
     */
    (*hashtable).tableslot = MakeSingleTupleTableSlot(
        CreateTupleDescCopy(inputDesc),
        &raw const TTSOpsMinimalTuple,
    );

    /* build hash ExprState for all columns */
    (*hashtable).tab_hash_expr = ExecBuildHash32FromAttrs(
        inputDesc,
        inputOps,
        hashfunctions,
        collations,
        numCols,
        keyColIdx,
        parent,
        hash_iv,
    );

    /* build comparator for all columns */
    (*hashtable).tab_eq_func = ExecBuildGroupingEqual(
        inputDesc,
        inputDesc,
        inputOps,
        &raw const TTSOpsMinimalTuple,
        numCols,
        keyColIdx,
        eqfuncoids,
        collations,
        parent,
    );

    /*
     * While not pretty, it's ok to not shut down this context, but instead
     * rely on the containing memory context being reset, as
     * ExecBuildGroupingEqual() only builds a very simple expression calling
     * functions (i.e. nothing that'd employ RegisterExprContextCallback()).
     */
    (*hashtable).exprcontext = CreateStandaloneExprContext();

    MemoryContextSwitchTo(oldcontext);

    hashtable
}

/*
 * Reset contents of the hashtable to be empty, preserving all the non-content
 * state.
 *
 * Note: in usages where several TupleHashTables share a tuplescxt, all must
 * be reset together, as the first one's reset call will destroy all their
 * data.  The additional reset calls for the rest will redundantly reset the
 * tuplescxt.  But because of mcxt.c's isReset flag, that's cheap enough that
 * we need not avoid it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResetTupleHashTable(hashtable: TupleHashTable) {
    tuplehash_reset((*hashtable).hashtab);
    MemoryContextReset((*hashtable).tuplescxt);
}

/*
 * Estimate the amount of space needed for a TupleHashTable with nentries
 * entries, if the tuples have average data width tupleWidth and the caller
 * requires additionalsize extra space per entry.
 *
 * Return SIZE_MAX if it'd overflow size_t.
 *
 * nentries is "double" because this is meant for use by the planner,
 * which typically works with double rowcount estimates.  So we'd need to
 * clamp to integer somewhere and that might as well be here.  We do expect
 * the value not to be NaN or negative, else the result will be garbage.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EstimateTupleHashTableSpace(
    nentries: f64,
    tupleWidth: Size,
    additionalsize: Size,
) -> Size {
    let sh_space: Size;
    let tuples_space: f64;

    /* First estimate the space needed for the simplehash table */
    sh_space = tuplehash_estimate_space(nentries);

    /* Give up if that's already too big */
    #[allow(clippy::absurd_extreme_comparisons)]
    if sh_space >= SIZE_MAX {
        return sh_space;
    }

    /*
     * Compute space needed for hashed tuples with additional data.  nentries
     * must be somewhat sane, so it should be safe to compute this product.
     *
     * We assume that the hashed tuples will be kept in a BumpContext so that
     * there is not additional per-tuple overhead.
     *
     * (Note that this is only accurate if MEMORY_CONTEXT_CHECKING is off,
     * else bump.c will add a MemoryChunk header to each tuple.  However, it
     * seems undesirable for debug builds to make different planning choices
     * than production builds, so we assume the production behavior always.)
     */
    tuples_space = nentries
        * (MAXALIGN(SizeofMinimalTupleHeader)
            .wrapping_add(MAXALIGN(tupleWidth))
            .wrapping_add(MAXALIGN(additionalsize))) as f64;

    /*
     * Check for size_t overflow.  This coding is trickier than it may appear,
     * because on 64-bit machines SIZE_MAX cannot be represented exactly as a
     * double.  We must cast it explicitly to suppress compiler warnings about
     * an inexact conversion, and we must trust that any double value that
     * compares strictly less than "(double) SIZE_MAX" will cast to a
     * representable size_t value.
     */
    if sh_space as f64 + tuples_space >= SIZE_MAX as f64 {
        return SIZE_MAX;
    }

    /* We don't bother estimating size of the miscellaneous overhead data */
    (sh_space as f64 + tuples_space) as Size
}

/*
 * Find or create a hashtable entry for the tuple group containing the
 * given tuple.  The tuple must be the same type as the hashtable entries.
 *
 * If isnew is NULL, we do not create new entries; we return NULL if no
 * match is found.
 *
 * If hash is not NULL, we set it to the calculated hash value. This allows
 * callers access to the hash value even if no entry is returned.
 *
 * If isnew isn't NULL, then a new entry is created if no existing entry
 * matches.  On return, *isnew is true if the entry is newly created,
 * false if it existed already.  The additional data in the new entry has
 * been zeroed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LookupTupleHashEntry(
    hashtable: TupleHashTable,
    slot: *mut TupleTableSlot,
    isnew: *mut bool,
    hash: *mut uint32,
) -> TupleHashEntry {
    let entry: TupleHashEntry;
    let oldContext: MemoryContext;
    let local_hash: uint32;

    /* Need to run the hash functions in short-lived context */
    oldContext = MemoryContextSwitchTo((*hashtable).tempcxt);

    /* set up data needed by hash and match functions */
    (*hashtable).inputslot = slot;
    (*hashtable).in_hash_expr = (*hashtable).tab_hash_expr;
    (*hashtable).cur_eq_func = (*hashtable).tab_eq_func;

    local_hash = TupleHashTableHash_internal((*hashtable).hashtab, null_mut());
    entry = LookupTupleHashEntry_internal(hashtable, slot, isnew, local_hash);

    if !hash.is_null() {
        *hash = local_hash;
    }

    Assert!(entry.is_null() || (*entry).hash == local_hash);

    MemoryContextSwitchTo(oldContext);

    entry
}

/*
 * Compute the hash value for a tuple
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TupleHashTableHash(
    hashtable: TupleHashTable,
    slot: *mut TupleTableSlot,
) -> uint32 {
    let oldContext: MemoryContext;
    let hash: uint32;

    (*hashtable).inputslot = slot;
    (*hashtable).in_hash_expr = (*hashtable).tab_hash_expr;

    /* Need to run the hash functions in short-lived context */
    oldContext = MemoryContextSwitchTo((*hashtable).tempcxt);

    hash = TupleHashTableHash_internal((*hashtable).hashtab, null_mut());

    MemoryContextSwitchTo(oldContext);

    hash
}

/*
 * A variant of LookupTupleHashEntry for callers that have already computed
 * the hash value.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LookupTupleHashEntryHash(
    hashtable: TupleHashTable,
    slot: *mut TupleTableSlot,
    isnew: *mut bool,
    hash: uint32,
) -> TupleHashEntry {
    let entry: TupleHashEntry;
    let oldContext: MemoryContext;

    /* Need to run the hash functions in short-lived context */
    oldContext = MemoryContextSwitchTo((*hashtable).tempcxt);

    /* set up data needed by hash and match functions */
    (*hashtable).inputslot = slot;
    (*hashtable).in_hash_expr = (*hashtable).tab_hash_expr;
    (*hashtable).cur_eq_func = (*hashtable).tab_eq_func;

    entry = LookupTupleHashEntry_internal(hashtable, slot, isnew, hash);
    Assert!(entry.is_null() || (*entry).hash == hash);

    MemoryContextSwitchTo(oldContext);

    entry
}

/*
 * Search for a hashtable entry matching the given tuple.  No entry is
 * created if there's not a match.  This is similar to the non-creating
 * case of LookupTupleHashEntry, except that it supports cross-type
 * comparisons, in which the given tuple is not of the same type as the
 * table entries.  The caller must provide the hash ExprState to use for
 * the input tuple, as well as the equality ExprState, since these may be
 * different from the table's internal functions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FindTupleHashEntry(
    hashtable: TupleHashTable,
    slot: *mut TupleTableSlot,
    eqcomp: *mut ExprState,
    hashexpr: *mut ExprState,
) -> TupleHashEntry {
    let entry: TupleHashEntry;
    let oldContext: MemoryContext;
    let key: MinimalTuple;

    /* Need to run the hash functions in short-lived context */
    oldContext = MemoryContextSwitchTo((*hashtable).tempcxt);

    /* Set up data needed by hash and match functions */
    (*hashtable).inputslot = slot;
    (*hashtable).in_hash_expr = hashexpr;
    (*hashtable).cur_eq_func = eqcomp;

    /* Search the hash table */
    key = null_mut(); /* flag to reference inputslot */
    entry = tuplehash_lookup((*hashtable).hashtab, key);
    MemoryContextSwitchTo(oldContext);

    entry
}

/*
 * If tuple is NULL, use the input slot instead. This convention avoids the
 * need to materialize virtual input tuples unless they actually need to get
 * copied into the table.
 *
 * Also, the caller must select an appropriate memory context for running
 * the hash functions.
 */
unsafe fn TupleHashTableHash_internal(tb: *mut tuplehash_hash, tuple: MinimalTuple) -> uint32 {
    let hashtable: TupleHashTable = (*tb).private_data as TupleHashTable;
    let hashkey: uint32;
    let slot: *mut TupleTableSlot;
    let mut isnull: bool = false;

    if tuple.is_null() {
        /* Process the current input tuple for the table */
        (*(*hashtable).exprcontext).ecxt_innertuple = (*hashtable).inputslot;
        hashkey = DatumGetUInt32(ExecEvalExpr(
            (*hashtable).in_hash_expr,
            (*hashtable).exprcontext,
            &raw mut isnull,
        ));
    } else {
        /*
         * Process a tuple already stored in the table.
         *
         * (this case never actually occurs due to the way simplehash.h is
         * used, as the hash-value is stored in the entries)
         */
        /* slot = hashtable->exprcontext->ecxt_innertuple = hashtable->tableslot; */
        slot = (*hashtable).tableslot;
        (*(*hashtable).exprcontext).ecxt_innertuple = slot;
        ExecStoreMinimalTuple(tuple, slot, false);
        hashkey = DatumGetUInt32(ExecEvalExpr(
            (*hashtable).tab_hash_expr,
            (*hashtable).exprcontext,
            &raw mut isnull,
        ));
    }

    /*
     * The hashing done above, even with an initial value, doesn't tend to
     * result in good hash perturbation.  Running the value produced above
     * through murmurhash32 leads to near perfect hash perturbation.
     */
    murmurhash32(hashkey)
}

/*
 * Does the work of LookupTupleHashEntry and LookupTupleHashEntryHash. Useful
 * so that we can avoid switching the memory context multiple times for
 * LookupTupleHashEntry.
 *
 * NB: This function may or may not change the memory context. Caller is
 * expected to change it back.
 */
#[inline(always)]
unsafe fn LookupTupleHashEntry_internal(
    hashtable: TupleHashTable,
    slot: *mut TupleTableSlot,
    isnew: *mut bool,
    hash: uint32,
) -> TupleHashEntry {
    let entry: *mut TupleHashEntryData;
    let mut found: bool = false;
    let key: MinimalTuple;

    key = null_mut(); /* flag to reference inputslot */

    if !isnew.is_null() {
        entry = tuplehash_insert_hash((*hashtable).hashtab, key, hash, &raw mut found);

        if found {
            /* found pre-existing entry */
            *isnew = false;
        } else {
            /* created new entry */
            *isnew = true;

            MemoryContextSwitchTo((*hashtable).tuplescxt);

            /*
             * Copy the first tuple into the tuples context, and request
             * additionalsize extra bytes before the allocation.
             *
             * The caller can get a pointer to the additional data with
             * TupleHashEntryGetAdditional(), and store arbitrary data there.
             * Placing both the tuple and additional data in the same
             * allocation avoids the need to store an extra pointer in
             * TupleHashEntryData or allocate an additional chunk.
             */
            (*entry).firstTuple = ExecCopySlotMinimalTupleExtra(slot, (*hashtable).additionalsize);
        }
    } else {
        entry = tuplehash_lookup_hash((*hashtable).hashtab, key, hash);
    }

    entry
}

/*
 * See whether two tuples (presumably of the same hash value) match
 */
unsafe fn TupleHashTableMatch(
    tb: *mut tuplehash_hash,
    tuple1: MinimalTuple,
    tuple2: MinimalTuple,
) -> c_int {
    let slot1: *mut TupleTableSlot;
    let slot2: *mut TupleTableSlot;
    let hashtable: TupleHashTable = (*tb).private_data as TupleHashTable;
    let econtext: *mut ExprContext = (*hashtable).exprcontext;

    /*
     * We assume that simplehash.h will only ever call us with the first
     * argument being an actual table entry, and the second argument being
     * LookupTupleHashEntry's dummy TupleHashEntryData.  The other direction
     * could be supported too, but is not currently required.
     */
    Assert!(!tuple1.is_null());
    slot1 = (*hashtable).tableslot;
    ExecStoreMinimalTuple(tuple1, slot1, false);
    Assert!(tuple2.is_null());
    slot2 = (*hashtable).inputslot;

    /* For crosstype comparisons, the inputslot must be first */
    (*econtext).ecxt_innertuple = slot2;
    (*econtext).ecxt_outertuple = slot1;
    (!ExecQualAndReset((*hashtable).cur_eq_func, econtext)) as c_int
}
