/*-------------------------------------------------------------------------
 *
 * lsyscache.rs
 *	  Convenience routines for common queries in the system catalog cache.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/cache/lsyscache.rs
 *
 * Ported from lsyscache.c.
 *
 * NOTES
 *	  Eventually, the index information should go through here, too.
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::size_of;
use core::ptr::{null, null_mut};

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(op_in_opfamily(_, _));
pg_check_decl!(get_op_opfamily_strategy(_, _));
pg_check_decl!(get_op_opfamily_sortfamily(_, _));
pg_check_decl!(get_op_opfamily_properties(_, _, _, _, _, _));
pg_check_decl!(get_opfamily_member(_, _, _, _));
pg_check_decl!(get_opfamily_member_for_cmptype(_, _, _, _));
pg_check_decl!(get_ordering_op_properties(_, _, _, _));
pg_check_decl!(get_equality_op_for_ordering_op(_, _));
pg_check_decl!(get_ordering_op_for_equality_op(_, _));
pg_check_decl!(get_mergejoin_opfamilies(_));
pg_check_decl!(get_compatible_hash_operators(_, _, _));
pg_check_decl!(get_op_hash_functions(_, _, _));
pg_check_decl!(get_op_hash_functions_ext(_, _, _, _));
pg_check_decl!(get_op_index_interpretation(_));
pg_check_decl!(equality_ops_are_compatible(_, _));
pg_check_decl!(comparison_ops_are_compatible(_, _));
pg_check_decl!(collations_agree_on_equality(_, _));
pg_check_decl!(op_is_safe_index_member(_));
pg_check_decl!(get_opfamily_proc(_, _, _, _));
pg_check_decl!(get_attname(_, _, _));
pg_check_decl!(get_attnum(_, _));
pg_check_decl!(get_attgenerated(_, _));
pg_check_decl!(get_atttype(_, _));
pg_check_decl!(get_atttypetypmodcoll(_, _, _, _, _));
pg_check_decl!(get_attoptions(_, _));
pg_check_decl!(get_cast_oid(_, _, _));
pg_check_decl!(get_collation_name(_));
pg_check_decl!(get_collation_isdeterministic(_));
pg_check_decl!(get_constraint_name(_));
pg_check_decl!(get_constraint_index(_));
pg_check_decl!(get_constraint_type(_));
pg_check_decl!(get_database_name(_));
pg_check_decl!(get_language_name(_, _));
pg_check_decl!(get_opclass_family(_));
pg_check_decl!(get_opclass_input_type(_));
pg_check_decl!(get_opclass_opfamily_and_input_type(_, _, _));
pg_check_decl!(get_opclass_method(_));
pg_check_decl!(get_opfamily_method(_));
pg_check_decl!(get_opfamily_name(_, _));
pg_check_decl!(get_opcode(_));
pg_check_decl!(get_opname(_));
pg_check_decl!(get_op_rettype(_));
pg_check_decl!(op_input_types(_, _, _));
pg_check_decl!(op_mergejoinable(_, _));
pg_check_decl!(op_hashjoinable(_, _));
pg_check_decl!(op_strict(_));
pg_check_decl!(op_volatile(_));
pg_check_decl!(get_commutator(_));
pg_check_decl!(get_negator(_));
pg_check_decl!(get_oprrest(_));
pg_check_decl!(get_oprjoin(_));
pg_check_decl!(get_func_name(_));
pg_check_decl!(get_func_namespace(_));
pg_check_decl!(get_func_rettype(_));
pg_check_decl!(get_func_nargs(_));
pg_check_decl!(get_func_signature(_, _, _));
pg_check_decl!(get_func_variadictype(_));
pg_check_decl!(get_func_retset(_));
pg_check_decl!(func_strict(_));
pg_check_decl!(func_volatile(_));
pg_check_decl!(func_parallel(_));
pg_check_decl!(get_func_prokind(_));
pg_check_decl!(get_func_leakproof(_));
pg_check_decl!(get_func_support(_));
pg_check_decl!(get_relname_relid(_, _));
pg_check_decl!(get_rel_name(_));
pg_check_decl!(get_rel_namespace(_));
pg_check_decl!(get_rel_type_id(_));
pg_check_decl!(get_rel_relkind(_));
pg_check_decl!(get_rel_relispartition(_));
pg_check_decl!(get_rel_tablespace(_));
pg_check_decl!(get_rel_persistence(_));
pg_check_decl!(get_rel_relam(_));
pg_check_decl!(get_transform_fromsql(_, _, _));
pg_check_decl!(get_transform_tosql(_, _, _));
pg_check_decl!(get_typisdefined(_));
pg_check_decl!(get_typlen(_));
pg_check_decl!(get_typbyval(_));
pg_check_decl!(get_typlenbyval(_, _, _));
pg_check_decl!(get_typlenbyvalalign(_, _, _, _));
pg_check_decl!(getTypeIOParam(_));
pg_check_decl!(get_type_io_data(_, _, _, _, _, _, _, _));
pg_check_decl!(get_typstorage(_));
pg_check_decl!(get_typdefault(_));
pg_check_decl!(getBaseType(_));
pg_check_decl!(getBaseTypeAndTypmod(_, _));
pg_check_decl!(get_typavgwidth(_, _));
pg_check_decl!(get_typtype(_));
pg_check_decl!(type_is_rowtype(_));
pg_check_decl!(type_is_enum(_));
pg_check_decl!(type_is_range(_));
pg_check_decl!(type_is_multirange(_));
pg_check_decl!(get_type_category_preferred(_, _, _));
pg_check_decl!(get_typ_typrelid(_));
pg_check_decl!(get_element_type(_));
pg_check_decl!(get_array_type(_));
pg_check_decl!(get_promoted_array_type(_));
pg_check_decl!(get_base_element_type(_));
pg_check_decl!(getTypeInputInfo(_, _, _));
pg_check_decl!(getTypeOutputInfo(_, _, _));
pg_check_decl!(getTypeBinaryInputInfo(_, _, _));
pg_check_decl!(getTypeBinaryOutputInfo(_, _, _));
pg_check_decl!(get_typmodin(_));
pg_check_decl!(get_typcollation(_));
pg_check_decl!(type_is_collatable(_));
pg_check_decl!(get_typsubscript(_, _));
pg_check_decl!(getSubscriptingRoutines(_, _));
pg_check_decl!(get_attavgwidth(_, _));
pg_check_decl!(get_attstatsslot(_, _, _, _, _));
pg_check_decl!(free_attstatsslot(_));
pg_check_decl!(get_namespace_name(_));
pg_check_decl!(get_namespace_name_or_temp(_));
pg_check_decl!(get_qualified_objname(_, _));
pg_check_decl!(get_range_subtype(_));
pg_check_decl!(get_range_collation(_));
pg_check_decl!(get_range_multirange(_));
pg_check_decl!(get_multirange_range(_));
pg_check_decl!(get_index_column_opclass(_, _));
pg_check_decl!(get_index_isreplident(_));
pg_check_decl!(get_index_isvalid(_));
pg_check_decl!(get_index_isclustered(_));
pg_check_decl!(get_publication_oid(_, _));
pg_check_decl!(get_publication_name(_, _));
pg_check_decl!(get_subscription_oid(_, _));
pg_check_decl!(get_subscription_name(_, _));

/* Hook for plugins to get control in get_attavgwidth() */
#[unsafe(no_mangle)]
pub static mut get_attavgwidth_hook: get_attavgwidth_hook_type = None;

/* the hook variable has the type utils/lsyscache.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut get_attavgwidth_hook_type; 2] = [
            &raw mut pg_sys::get_attavgwidth_hook,
            &raw mut get_attavgwidth_hook,
        ];
    }
};

/* &catlist->members[i]->tuple, through the flexible array member */
#[inline(always)]
unsafe fn catlist_member_tuple(catlist: *mut CatCList, i: c_int) -> HeapTuple {
    &raw mut (**(&raw mut (*catlist).members)
        .cast::<*mut CatCTup>()
        .offset(i as isize))
    .tuple
}

/*				---------- AMOP CACHES ----------						 */

/*
 * op_in_opfamily
 *
 *		Return t iff operator 'opno' is in operator family 'opfamily'.
 *
 * This function only considers search operators, not ordering operators.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn op_in_opfamily(opno: Oid, opfamily: Oid) -> bool {
    SearchSysCacheExists3(
        AMOPOPID,
        ObjectIdGetDatum(opno),
        CharGetDatum(AMOP_SEARCH as c_char),
        ObjectIdGetDatum(opfamily),
    )
}

/*
 * get_op_opfamily_strategy
 *
 *		Get the operator's strategy number within the specified opfamily,
 *		or 0 if it's not a member of the opfamily.
 *
 * This function only considers search operators, not ordering operators.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_op_opfamily_strategy(opno: Oid, opfamily: Oid) -> c_int {
    let tp: HeapTuple;
    let amop_tup: Form_pg_amop;
    let result: c_int;

    tp = SearchSysCache3(
        AMOPOPID,
        ObjectIdGetDatum(opno),
        CharGetDatum(AMOP_SEARCH as c_char),
        ObjectIdGetDatum(opfamily),
    );
    if !HeapTupleIsValid(tp) {
        return 0;
    }
    amop_tup = GETSTRUCT(tp) as Form_pg_amop;
    result = (*amop_tup).amopstrategy as c_int;
    ReleaseSysCache(tp);
    result
}

/*
 * get_op_opfamily_sortfamily
 *
 *		If the operator is an ordering operator within the specified opfamily,
 *		return its amopsortfamily OID; else return InvalidOid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_op_opfamily_sortfamily(opno: Oid, opfamily: Oid) -> Oid {
    let tp: HeapTuple;
    let amop_tup: Form_pg_amop;
    let result: Oid;

    tp = SearchSysCache3(
        AMOPOPID,
        ObjectIdGetDatum(opno),
        CharGetDatum(AMOP_ORDER as c_char),
        ObjectIdGetDatum(opfamily),
    );
    if !HeapTupleIsValid(tp) {
        return InvalidOid;
    }
    amop_tup = GETSTRUCT(tp) as Form_pg_amop;
    result = (*amop_tup).amopsortfamily;
    ReleaseSysCache(tp);
    result
}

/*
 * get_op_opfamily_properties
 *
 *		Get the operator's strategy number and declared input data types
 *		within the specified opfamily.
 *
 * Caller should already have verified that opno is a member of opfamily,
 * therefore we raise an error if the tuple is not found.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_op_opfamily_properties(
    opno: Oid,
    opfamily: Oid,
    ordering_op: bool,
    strategy: *mut c_int,
    lefttype: *mut Oid,
    righttype: *mut Oid,
) {
    pg_func!(get_op_opfamily_properties);
    let tp: HeapTuple;
    let amop_tup: Form_pg_amop;

    /* PERF: the memo below, when it has the row */
    memo_check_pid();
    let e: *mut AmopMemo = (&raw mut AMOP_MEMO)
        .cast::<AmopMemo>()
        .add((opno ^ opfamily) as usize % AMOP_MEMO_SIZE);
    if (*e).generation == AMOP_MEMO_GEN
        && (*e).opno == opno
        && (*e).opfamily == opfamily
        && (*e).ordering_op == ordering_op
    {
        *strategy = (*e).strategy;
        *lefttype = (*e).lefttype;
        *righttype = (*e).righttype;
        return;
    }
    let generation: u64 = AMOP_MEMO_GEN;

    tp = SearchSysCache3(
        AMOPOPID,
        ObjectIdGetDatum(opno),
        CharGetDatum((if ordering_op { AMOP_ORDER } else { AMOP_SEARCH }) as c_char),
        ObjectIdGetDatum(opfamily),
    );
    if !HeapTupleIsValid(tp) {
        elog!(
            ERROR,
            "operator %u is not a member of opfamily %u",
            opno,
            opfamily
        );
    }
    amop_tup = GETSTRUCT(tp) as Form_pg_amop;
    *strategy = (*amop_tup).amopstrategy as c_int;
    *lefttype = (*amop_tup).amoplefttype;
    *righttype = (*amop_tup).amoprighttype;
    if AMOP_MEMO_GEN == generation {
        *e = AmopMemo {
            generation,
            opno,
            opfamily,
            ordering_op,
            strategy: *strategy,
            lefttype: *lefttype,
            righttype: *righttype,
        };
    }
    ReleaseSysCache(tp);
}

/*
 * PERF: memos of catalog fields read on every execution of a statement.
 *
 * Executing a prepared statement looks up the same few pg_type rows (the
 * parameter's input function, the result column's output function and
 * storage, the result tuple descriptor) and the same pg_amop row (the index
 * qualifier's strategy) every time.  19.0 searches the catalog cache for
 * each, which costs about 200 instructions a time: hash the key, walk the
 * bucket, take a reference and register it with the resource owner, then
 * release it.  These memos keep the few fields copied out of the last rows
 * found, indexed by key.
 *
 * A memo never answers for a row the catalog cache would not answer for
 * from memory: it is filled only from a row the catalog cache returned, and
 * it is emptied whenever the catalog cache drops or invalidates any entry
 * of the cache it copies (CatCacheInvalidate() and ResetCatalogCache() call
 * catcache_memo_invalidate()).  So a lookup that the memo answers is one
 * that 19.0 answers from the catalog cache, without reading the catalog,
 * taking a lock or processing invalidation messages; the result, and every
 * statistics counter, is the same.  Lookups that fail, or find a row the
 * caller rejects (a shell type, say), take 19.0's path, error included.  A
 * row found while an invalidation was being processed (during the search,
 * for a catalog cache miss) is used but not kept.
 *
 * The memos are process-local; the generation counters below say which
 * entries are current, and an entry from a parent process (the postmaster
 * forks children) is never current in the child.
 */
#[derive(Clone, Copy)]
struct TypeMemo {
    generation: u64,
    oid: Oid,
    typlen: int16,
    typbyval: bool,
    typalign: c_char,
    typstorage: c_char,
    typtype: c_char,
    typisdefined: bool,
    typcollation: Oid,
    typbasetype: Oid,
    typtypmod: int32,
    typinput: Oid,
    typoutput: Oid,
    typelem: Oid,
}

const TYPE_MEMO_SIZE: usize = 64;

static mut TYPE_MEMO: [TypeMemo; TYPE_MEMO_SIZE] = [TypeMemo {
    generation: 0,
    oid: InvalidOid,
    typlen: 0,
    typbyval: false,
    typalign: 0,
    typstorage: 0,
    typtype: 0,
    typisdefined: false,
    typcollation: InvalidOid,
    typbasetype: InvalidOid,
    typtypmod: 0,
    typinput: InvalidOid,
    typoutput: InvalidOid,
    typelem: InvalidOid,
}; TYPE_MEMO_SIZE];

/* holds a row found while invalidations were processed: never current */
static mut TYPE_MEMO_SCRATCH: TypeMemo = TypeMemo {
    generation: 0,
    oid: InvalidOid,
    typlen: 0,
    typbyval: false,
    typalign: 0,
    typstorage: 0,
    typtype: 0,
    typisdefined: false,
    typcollation: InvalidOid,
    typbasetype: InvalidOid,
    typtypmod: 0,
    typinput: InvalidOid,
    typoutput: InvalidOid,
    typelem: InvalidOid,
};

#[derive(Clone, Copy)]
struct AmopMemo {
    generation: u64,
    opno: Oid,
    opfamily: Oid,
    ordering_op: bool,
    strategy: c_int,
    lefttype: Oid,
    righttype: Oid,
}

const AMOP_MEMO_SIZE: usize = 16;

static mut AMOP_MEMO: [AmopMemo; AMOP_MEMO_SIZE] = [AmopMemo {
    generation: 0,
    opno: InvalidOid,
    opfamily: InvalidOid,
    ordering_op: false,
    strategy: 0,
    lefttype: InvalidOid,
    righttype: InvalidOid,
}; AMOP_MEMO_SIZE];

/* current generations; entries with another generation are empty */
static mut TYPE_MEMO_GEN: u64 = 1;
static mut AMOP_MEMO_GEN: u64 = 1;
/* the process the current generations belong to */
static mut MEMO_PID: c_int = 0;

/*
 * Called by the catalog cache whenever it invalidates or resets entries of
 * cache cacheId.
 */
pub unsafe fn catcache_memo_invalidate(cacheId: c_int) {
    if cacheId == TYPEOID as c_int {
        TYPE_MEMO_GEN += 1;
    } else if cacheId == AMOPOPID as c_int {
        AMOP_MEMO_GEN += 1;
    }
}

#[inline(always)]
unsafe fn memo_check_pid() {
    if MEMO_PID != MyProcPid {
        MEMO_PID = MyProcPid;
        TYPE_MEMO_GEN += 1;
        AMOP_MEMO_GEN += 1;
    }
}

/*
 * The pg_type fields of typid, or null if the catalog cache has no such
 * type (the caller then reports the error 19.0 reports).
 */
#[inline]
unsafe fn type_memo(typid: Oid) -> *const TypeMemo {
    memo_check_pid();
    let e: *mut TypeMemo = (&raw mut TYPE_MEMO)
        .cast::<TypeMemo>()
        .add(typid as usize % TYPE_MEMO_SIZE);
    if (*e).generation == TYPE_MEMO_GEN && (*e).oid == typid {
        return e;
    }
    type_memo_fill(typid, e)
}

#[inline(never)]
unsafe fn type_memo_fill(typid: Oid, slot: *mut TypeMemo) -> *const TypeMemo {
    let generation: u64 = TYPE_MEMO_GEN;
    let tp: HeapTuple = SearchSysCache1(TYPEOID, ObjectIdGetDatum(typid));
    if !HeapTupleIsValid(tp) {
        return null();
    }
    let t: Form_pg_type = GETSTRUCT(tp) as Form_pg_type;
    let e: *mut TypeMemo = if TYPE_MEMO_GEN == generation {
        slot
    } else {
        &raw mut TYPE_MEMO_SCRATCH
    };
    *e = TypeMemo {
        generation: if TYPE_MEMO_GEN == generation {
            generation
        } else {
            0
        },
        oid: typid,
        typlen: (*t).typlen,
        typbyval: (*t).typbyval,
        typalign: (*t).typalign,
        typstorage: (*t).typstorage,
        typtype: (*t).typtype,
        typisdefined: (*t).typisdefined,
        typcollation: (*t).typcollation,
        typbasetype: (*t).typbasetype,
        typtypmod: (*t).typtypmod,
        typinput: (*t).typinput,
        typoutput: (*t).typoutput,
        typelem: (*t).typelem,
    };
    ReleaseSysCache(tp);
    e
}

/*
 * The fields TupleDescInitEntry() copies from pg_type; false if there is no
 * such type.  For tupdesc.rs, in another crate.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_rs_type_memo_tupdesc(
    typid: Oid,
    typlen: *mut int16,
    typbyval: *mut bool,
    typalign: *mut c_char,
    typstorage: *mut c_char,
    typcollation: *mut Oid,
) -> bool {
    let m: *const TypeMemo = type_memo(typid);
    if m.is_null() {
        return false;
    }
    *typlen = (*m).typlen;
    *typbyval = (*m).typbyval;
    *typalign = (*m).typalign;
    *typstorage = (*m).typstorage;
    *typcollation = (*m).typcollation;
    true
}

/*
 * get_opfamily_member
 *		Get the OID of the operator that implements the specified strategy
 *		with the specified datatypes for the specified opfamily.
 *
 * Returns InvalidOid if there is no pg_amop entry for the given keys.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_opfamily_member(
    opfamily: Oid,
    lefttype: Oid,
    righttype: Oid,
    strategy: int16,
) -> Oid {
    let tp: HeapTuple;
    let amop_tup: Form_pg_amop;
    let result: Oid;

    tp = SearchSysCache4(
        AMOPSTRATEGY,
        ObjectIdGetDatum(opfamily),
        ObjectIdGetDatum(lefttype),
        ObjectIdGetDatum(righttype),
        Int16GetDatum(strategy),
    );
    if !HeapTupleIsValid(tp) {
        return InvalidOid;
    }
    amop_tup = GETSTRUCT(tp) as Form_pg_amop;
    result = (*amop_tup).amopopr;
    ReleaseSysCache(tp);
    result
}

/*
 * get_opfamily_member_for_cmptype
 *		Get the OID of the operator that implements the specified comparison
 *		type with the specified datatypes for the specified opfamily.
 *
 * Returns InvalidOid if there is no mapping for the comparison type or no
 * pg_amop entry for the given keys.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_opfamily_member_for_cmptype(
    opfamily: Oid,
    lefttype: Oid,
    righttype: Oid,
    cmptype: CompareType,
) -> Oid {
    let opmethod: Oid;
    let strategy: StrategyNumber;

    opmethod = get_opfamily_method(opfamily);
    strategy = IndexAmTranslateCompareType(cmptype, opmethod, opfamily, true);
    if strategy == 0 {
        return InvalidOid;
    }
    get_opfamily_member(opfamily, lefttype, righttype, strategy as int16)
}

/*
 * get_opmethod_canorder
 *		Return amcanorder field for given index AM.
 *
 * To speed things up in the common cases, we're hardcoding the results from
 * the built-in index types.  Note that we also need to hardcode the negative
 * results from the built-in non-btree index types, since you'll usually get a
 * few hits for those as well.  It would be nice to organize and cache this a
 * bit differently to avoid the hardcoding.
 */
unsafe fn get_opmethod_canorder(amoid: Oid) -> bool {
    match amoid {
        a if a == BTREE_AM_OID as Oid => true,
        a if a == HASH_AM_OID as Oid
            || a == GIST_AM_OID as Oid
            || a == GIN_AM_OID as Oid
            || a == SPGIST_AM_OID as Oid
            || a == BRIN_AM_OID as Oid =>
        {
            false
        }
        _ => (*GetIndexAmRoutineByAmId(amoid, false)).amcanorder,
    }
}

/*
 * get_ordering_op_properties
 *		Given the OID of an ordering operator (a "<" or ">" operator),
 *		determine its opfamily, its declared input datatype, and its
 *		comparison type.
 *
 * Returns true if successful, false if no matching pg_amop entry exists.
 * (This indicates that the operator is not a valid ordering operator.)
 *
 * Note: the operator could be registered in multiple families, for example
 * if someone were to build a "reverse sort" opfamily.  This would result in
 * uncertainty as to whether "ORDER BY USING op" would default to NULLS FIRST
 * or NULLS LAST, as well as inefficient planning due to failure to match up
 * pathkeys that should be the same.  So we want a determinate result here.
 * Because of the way the syscache search works, we'll use the interpretation
 * associated with the opfamily with smallest OID, which is probably
 * determinate enough.  Since there is no longer any particularly good reason
 * to build reverse-sort opfamilies, it doesn't seem worth expending any
 * additional effort on ensuring consistency.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_ordering_op_properties(
    opno: Oid,
    opfamily: *mut Oid,
    opcintype: *mut Oid,
    cmptype: *mut CompareType,
) -> bool {
    let mut result: bool = false;
    let catlist: *mut CatCList;
    let mut i: c_int;

    /* ensure outputs are initialized on failure */
    *opfamily = InvalidOid;
    *opcintype = InvalidOid;
    *cmptype = COMPARE_INVALID;

    /*
     * Search pg_amop to see if the target operator is registered as the "<"
     * or ">" operator of any btree opfamily.
     */
    catlist = SearchSysCacheList1(AMOPOPID, ObjectIdGetDatum(opno));

    i = 0;
    while i < (*catlist).n_members {
        let tuple: HeapTuple = catlist_member_tuple(catlist, i);
        let aform: Form_pg_amop = GETSTRUCT(tuple) as Form_pg_amop;
        let am_cmptype: CompareType;

        /* must be ordering index */
        if !get_opmethod_canorder((*aform).amopmethod) {
            i += 1;
            continue;
        }

        am_cmptype = IndexAmTranslateStrategy(
            (*aform).amopstrategy as StrategyNumber,
            (*aform).amopmethod,
            (*aform).amopfamily,
            true,
        );

        if am_cmptype == COMPARE_LT || am_cmptype == COMPARE_GT {
            /* Found it ... should have consistent input types */
            if (*aform).amoplefttype == (*aform).amoprighttype {
                /* Found a suitable opfamily, return info */
                *opfamily = (*aform).amopfamily;
                *opcintype = (*aform).amoplefttype;
                *cmptype = am_cmptype;
                result = true;
                break;
            }
        }
        i += 1;
    }

    ReleaseSysCacheList(catlist);

    result
}

/*
 * get_equality_op_for_ordering_op
 *		Get the OID of the datatype-specific equality operator
 *		associated with an ordering operator (a "<" or ">" operator).
 *
 * If "reverse" isn't NULL, also set *reverse to false if the operator is "<",
 * true if it's ">"
 *
 * Returns InvalidOid if no matching equality operator can be found.
 * (This indicates that the operator is not a valid ordering operator.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_equality_op_for_ordering_op(opno: Oid, reverse: *mut bool) -> Oid {
    let mut result: Oid = InvalidOid;
    /* uninitialized in the C; get_ordering_op_properties() sets them */
    let mut opfamily: Oid = InvalidOid;
    let mut opcintype: Oid = InvalidOid;
    let mut cmptype: CompareType = COMPARE_INVALID;

    /* Find the operator in pg_amop */
    if get_ordering_op_properties(
        opno,
        &raw mut opfamily,
        &raw mut opcintype,
        &raw mut cmptype,
    ) {
        /* Found a suitable opfamily, get matching equality operator */
        result = get_opfamily_member_for_cmptype(opfamily, opcintype, opcintype, COMPARE_EQ);
        if !reverse.is_null() {
            *reverse = cmptype == COMPARE_GT;
        }
    }

    result
}

/*
 * get_ordering_op_for_equality_op
 *		Get the OID of a datatype-specific "less than" ordering operator
 *		associated with an equality operator.  (If there are multiple
 *		possibilities, assume any one will do.)
 *
 * This function is used when we have to sort data before unique-ifying,
 * and don't much care which sorting op is used as long as it's compatible
 * with the intended equality operator.  Since we need a sorting operator,
 * it should be single-data-type even if the given operator is cross-type.
 * The caller specifies whether to find an op for the LHS or RHS data type.
 *
 * Returns InvalidOid if no matching ordering operator can be found.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_ordering_op_for_equality_op(opno: Oid, use_lhs_type: bool) -> Oid {
    let mut result: Oid = InvalidOid;
    let catlist: *mut CatCList;
    let mut i: c_int;

    /*
     * Search pg_amop to see if the target operator is registered as the "="
     * operator of any btree opfamily.
     */
    catlist = SearchSysCacheList1(AMOPOPID, ObjectIdGetDatum(opno));

    i = 0;
    while i < (*catlist).n_members {
        let tuple: HeapTuple = catlist_member_tuple(catlist, i);
        let aform: Form_pg_amop = GETSTRUCT(tuple) as Form_pg_amop;
        let cmptype: CompareType;

        /* must be ordering index */
        if !get_opmethod_canorder((*aform).amopmethod) {
            i += 1;
            continue;
        }

        cmptype = IndexAmTranslateStrategy(
            (*aform).amopstrategy as StrategyNumber,
            (*aform).amopmethod,
            (*aform).amopfamily,
            true,
        );
        if cmptype == COMPARE_EQ {
            /* Found a suitable opfamily, get matching ordering operator */
            let typid: Oid;

            typid = if use_lhs_type {
                (*aform).amoplefttype
            } else {
                (*aform).amoprighttype
            };
            result = get_opfamily_member_for_cmptype((*aform).amopfamily, typid, typid, COMPARE_LT);
            if OidIsValid(result) {
                break;
            }
            /* failure probably shouldn't happen, but keep looking if so */
        }
        i += 1;
    }

    ReleaseSysCacheList(catlist);

    result
}

/*
 * get_mergejoin_opfamilies
 *		Given a putatively mergejoinable operator, return a list of the OIDs
 *		of the amcanorder opfamilies in which it represents equality.
 *
 * It is possible (though at present unusual) for an operator to be equality
 * in more than one opfamily, hence the result is a list.  This also lets us
 * return NIL if the operator is not found in any opfamilies.
 *
 * The planner currently uses simple equal() tests to compare the lists
 * returned by this function, which makes the list order relevant, though
 * strictly speaking it should not be.  Because of the way syscache list
 * searches are handled, in normal operation the result will be sorted by OID
 * so everything works fine.  If running with system index usage disabled,
 * the result ordering is unspecified and hence the planner might fail to
 * recognize optimization opportunities ... but that's hardly a scenario in
 * which performance is good anyway, so there's no point in expending code
 * or cycles here to guarantee the ordering in that case.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_mergejoin_opfamilies(opno: Oid) -> *mut List {
    let mut result: *mut List = NIL;
    let catlist: *mut CatCList;
    let mut i: c_int;

    /*
     * Search pg_amop to see if the target operator is registered as the "="
     * operator of any opfamily of an ordering index type.
     */
    catlist = SearchSysCacheList1(AMOPOPID, ObjectIdGetDatum(opno));

    i = 0;
    while i < (*catlist).n_members {
        let tuple: HeapTuple = catlist_member_tuple(catlist, i);
        let aform: Form_pg_amop = GETSTRUCT(tuple) as Form_pg_amop;

        /* must be ordering index equality */
        if get_opmethod_canorder((*aform).amopmethod)
            && IndexAmTranslateStrategy(
                (*aform).amopstrategy as StrategyNumber,
                (*aform).amopmethod,
                (*aform).amopfamily,
                true,
            ) == COMPARE_EQ
        {
            result = lappend_oid(result, (*aform).amopfamily);
        }
        i += 1;
    }

    ReleaseSysCacheList(catlist);

    result
}

/*
 * get_compatible_hash_operators
 *		Get the OID(s) of hash equality operator(s) compatible with the given
 *		operator, but operating on its LHS and/or RHS datatype.
 *
 * An operator for the LHS type is sought and returned into *lhs_opno if
 * lhs_opno isn't NULL.  Similarly, an operator for the RHS type is sought
 * and returned into *rhs_opno if rhs_opno isn't NULL.
 *
 * If the given operator is not cross-type, the results should be the same
 * operator, but in cross-type situations they will be different.
 *
 * Returns true if able to find the requested operator(s), false if not.
 * (This indicates that the operator should not have been marked oprcanhash.)
 *
 * Callers must beware that for container types (arrays, records, ranges)
 * this function will succeed for array_eq etc, but the hash function could
 * fail at runtime if the contained type(s) are not hashable.  If it is
 * possible that the operator is one of these, precheck with op_hashjoinable
 * or get_op_hash_functions_ext.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_compatible_hash_operators(
    opno: Oid,
    lhs_opno: *mut Oid,
    rhs_opno: *mut Oid,
) -> bool {
    let mut result: bool = false;
    let catlist: *mut CatCList;
    let mut i: c_int;

    /* Ensure output args are initialized on failure */
    if !lhs_opno.is_null() {
        *lhs_opno = InvalidOid;
    }
    if !rhs_opno.is_null() {
        *rhs_opno = InvalidOid;
    }

    /*
     * Search pg_amop to see if the target operator is registered as the "="
     * operator of any hash opfamily.  If the operator is registered in
     * multiple opfamilies, assume we can use any one.
     */
    catlist = SearchSysCacheList1(AMOPOPID, ObjectIdGetDatum(opno));

    i = 0;
    while i < (*catlist).n_members {
        let tuple: HeapTuple = catlist_member_tuple(catlist, i);
        let aform: Form_pg_amop = GETSTRUCT(tuple) as Form_pg_amop;

        if (*aform).amopmethod == HASH_AM_OID as Oid
            && (*aform).amopstrategy as c_int == HTEqualStrategyNumber
        {
            /* No extra lookup needed if given operator is single-type */
            if (*aform).amoplefttype == (*aform).amoprighttype {
                if !lhs_opno.is_null() {
                    *lhs_opno = opno;
                }
                if !rhs_opno.is_null() {
                    *rhs_opno = opno;
                }
                result = true;
                break;
            }

            /*
             * Get the matching single-type operator(s).  Failure probably
             * shouldn't happen --- it implies a bogus opfamily --- but
             * continue looking if so.
             */
            if !lhs_opno.is_null() {
                *lhs_opno = get_opfamily_member(
                    (*aform).amopfamily,
                    (*aform).amoplefttype,
                    (*aform).amoplefttype,
                    HTEqualStrategyNumber as int16,
                );
                if !OidIsValid(*lhs_opno) {
                    i += 1;
                    continue;
                }
                /* Matching LHS found, done if caller doesn't want RHS */
                if rhs_opno.is_null() {
                    result = true;
                    break;
                }
            }
            if !rhs_opno.is_null() {
                *rhs_opno = get_opfamily_member(
                    (*aform).amopfamily,
                    (*aform).amoprighttype,
                    (*aform).amoprighttype,
                    HTEqualStrategyNumber as int16,
                );
                if !OidIsValid(*rhs_opno) {
                    /* Forget any LHS operator from this opfamily */
                    if !lhs_opno.is_null() {
                        *lhs_opno = InvalidOid;
                    }
                    i += 1;
                    continue;
                }
                /* Matching RHS found, so done */
                result = true;
                break;
            }
        }
        i += 1;
    }

    ReleaseSysCacheList(catlist);

    result
}

/*
 * get_op_hash_functions
 *		Get the OID(s) of the standard hash support function(s) compatible with
 *		the given operator, operating on its LHS and/or RHS datatype as required.
 *
 * A function for the LHS type is sought and returned into *lhs_procno if
 * lhs_procno isn't NULL.  Similarly, a function for the RHS type is sought
 * and returned into *rhs_procno if rhs_procno isn't NULL.
 *
 * If the given operator is not cross-type, the results should be the same
 * function, but in cross-type situations they will be different.
 *
 * Returns true if able to find the requested function(s), false if not.
 * (This indicates that the operator should not have been marked oprcanhash.)
 *
 * Callers must beware that for container types (arrays, records, ranges)
 * this function will succeed for array_eq etc, but the hash function could
 * fail at runtime if the contained type(s) are not hashable.  If it is
 * possible that the operator is one of these, use get_op_hash_functions_ext
 * or precheck with op_hashjoinable.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_op_hash_functions(
    opno: Oid,
    lhs_procno: *mut RegProcedure,
    rhs_procno: *mut RegProcedure,
) -> bool {
    let mut result: bool = false;
    let catlist: *mut CatCList;
    let mut i: c_int;

    /* Ensure output args are initialized on failure */
    if !lhs_procno.is_null() {
        *lhs_procno = InvalidOid;
    }
    if !rhs_procno.is_null() {
        *rhs_procno = InvalidOid;
    }

    /*
     * Search pg_amop to see if the target operator is registered as the "="
     * operator of any hash opfamily.  If the operator is registered in
     * multiple opfamilies, assume we can use any one.
     */
    catlist = SearchSysCacheList1(AMOPOPID, ObjectIdGetDatum(opno));

    i = 0;
    while i < (*catlist).n_members {
        let tuple: HeapTuple = catlist_member_tuple(catlist, i);
        let aform: Form_pg_amop = GETSTRUCT(tuple) as Form_pg_amop;

        if (*aform).amopmethod == HASH_AM_OID as Oid
            && (*aform).amopstrategy as c_int == HTEqualStrategyNumber
        {
            /*
             * Get the matching support function(s).  Failure probably
             * shouldn't happen --- it implies a bogus opfamily --- but
             * continue looking if so.
             */
            if !lhs_procno.is_null() {
                *lhs_procno = get_opfamily_proc(
                    (*aform).amopfamily,
                    (*aform).amoplefttype,
                    (*aform).amoplefttype,
                    HASHSTANDARD_PROC as int16,
                );
                if !OidIsValid(*lhs_procno) {
                    i += 1;
                    continue;
                }
                /* Matching LHS found, done if caller doesn't want RHS */
                if rhs_procno.is_null() {
                    result = true;
                    break;
                }
                /* Only one lookup needed if given operator is single-type */
                if (*aform).amoplefttype == (*aform).amoprighttype {
                    *rhs_procno = *lhs_procno;
                    result = true;
                    break;
                }
            }
            if !rhs_procno.is_null() {
                *rhs_procno = get_opfamily_proc(
                    (*aform).amopfamily,
                    (*aform).amoprighttype,
                    (*aform).amoprighttype,
                    HASHSTANDARD_PROC as int16,
                );
                if !OidIsValid(*rhs_procno) {
                    /* Forget any LHS function from this opfamily */
                    if !lhs_procno.is_null() {
                        *lhs_procno = InvalidOid;
                    }
                    i += 1;
                    continue;
                }
                /* Matching RHS found, so done */
                result = true;
                break;
            }
        }
        i += 1;
    }

    ReleaseSysCacheList(catlist);

    result
}

/*
 * get_op_hash_functions_ext
 *		As above, but verify hashability in container-type cases.
 *
 * As with op_hashjoinable, assume the left input type is sufficient
 * to disambiguate container-type cases.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_op_hash_functions_ext(
    opno: Oid,
    inputtype: Oid,
    lhs_procno: *mut RegProcedure,
    rhs_procno: *mut RegProcedure,
) -> bool {
    let typentry: *mut TypeCacheEntry;

    /* Ensure output args are initialized on failure */
    if !lhs_procno.is_null() {
        *lhs_procno = InvalidOid;
    }
    if !rhs_procno.is_null() {
        *rhs_procno = InvalidOid;
    }

    /* As in op_hashjoinable, let the typcache handle the hard cases */
    if opno == ARRAY_EQ_OP as Oid {
        typentry = lookup_type_cache(inputtype, TYPECACHE_HASH_PROC);
        if (*typentry).hash_proc != F_HASH_ARRAY as Oid {
            return false;
        }
    } else if opno == RECORD_EQ_OP as Oid {
        typentry = lookup_type_cache(inputtype, TYPECACHE_HASH_PROC);
        if (*typentry).hash_proc != F_HASH_RECORD as Oid {
            return false;
        }
    } else if opno == RANGE_EQ_OP as Oid {
        typentry = lookup_type_cache(inputtype, TYPECACHE_HASH_PROC);
        if (*typentry).hash_proc != F_HASH_RANGE as Oid {
            return false;
        }
    } else if opno == MULTIRANGE_EQ_OP as Oid {
        typentry = lookup_type_cache(inputtype, TYPECACHE_HASH_PROC);
        if (*typentry).hash_proc != F_HASH_MULTIRANGE as Oid {
            return false;
        }
    }

    /* OK, do the normal lookup */
    get_op_hash_functions(opno, lhs_procno, rhs_procno)
}

/*
 * get_op_index_interpretation
 *		Given an operator's OID, find out which amcanorder opfamilies it belongs to,
 *		and what properties it has within each one.  The results are returned
 *		as a palloc'd list of OpIndexInterpretation structs.
 *
 * In addition to the normal btree operators, we consider a <> operator to be
 * a "member" of an opfamily if its negator is an equality operator of the
 * opfamily.  COMPARE_NE is returned as the strategy number for this case.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_op_index_interpretation(opno: Oid) -> *mut List {
    let mut result: *mut List = NIL;
    let mut thisresult: *mut OpIndexInterpretation;
    let mut catlist: *mut CatCList;
    let mut i: c_int;

    /*
     * Find all the pg_amop entries containing the operator.
     */
    catlist = SearchSysCacheList1(AMOPOPID, ObjectIdGetDatum(opno));

    i = 0;
    while i < (*catlist).n_members {
        let op_tuple: HeapTuple = catlist_member_tuple(catlist, i);
        let op_form: Form_pg_amop = GETSTRUCT(op_tuple) as Form_pg_amop;
        let cmptype: CompareType;

        /* must be ordering index */
        if !get_opmethod_canorder((*op_form).amopmethod) {
            i += 1;
            continue;
        }

        /* Get the operator's comparison type */
        cmptype = IndexAmTranslateStrategy(
            (*op_form).amopstrategy as StrategyNumber,
            (*op_form).amopmethod,
            (*op_form).amopfamily,
            true,
        );

        /* should not happen */
        if cmptype == COMPARE_INVALID {
            i += 1;
            continue;
        }

        thisresult = palloc_object::<OpIndexInterpretation>();
        (*thisresult).opfamily_id = (*op_form).amopfamily;
        (*thisresult).cmptype = cmptype;
        (*thisresult).oplefttype = (*op_form).amoplefttype;
        (*thisresult).oprighttype = (*op_form).amoprighttype;
        result = lappend(result, thisresult as *mut c_void);
        i += 1;
    }

    ReleaseSysCacheList(catlist);

    /*
     * If we didn't find any btree opfamily containing the operator, perhaps
     * it is a <> operator.  See if it has a negator that is in an opfamily.
     */
    if result == NIL {
        let op_negator: Oid = get_negator(opno);

        if OidIsValid(op_negator) {
            catlist = SearchSysCacheList1(AMOPOPID, ObjectIdGetDatum(op_negator));

            i = 0;
            while i < (*catlist).n_members {
                let op_tuple: HeapTuple = catlist_member_tuple(catlist, i);
                let op_form: Form_pg_amop = GETSTRUCT(op_tuple) as Form_pg_amop;
                let amroutine: *const IndexAmRoutine =
                    GetIndexAmRoutineByAmId((*op_form).amopmethod, false);
                let cmptype: CompareType;

                /* must be ordering index */
                if !(*amroutine).amcanorder {
                    i += 1;
                    continue;
                }

                /* Get the operator's comparison type */
                cmptype = IndexAmTranslateStrategy(
                    (*op_form).amopstrategy as StrategyNumber,
                    (*op_form).amopmethod,
                    (*op_form).amopfamily,
                    true,
                );

                /* Only consider negators that are = */
                if cmptype != COMPARE_EQ {
                    i += 1;
                    continue;
                }

                /* OK, report it as COMPARE_NE */
                thisresult = palloc_object::<OpIndexInterpretation>();
                (*thisresult).opfamily_id = (*op_form).amopfamily;
                (*thisresult).cmptype = COMPARE_NE;
                (*thisresult).oplefttype = (*op_form).amoplefttype;
                (*thisresult).oprighttype = (*op_form).amoprighttype;
                result = lappend(result, thisresult as *mut c_void);
                i += 1;
            }

            ReleaseSysCacheList(catlist);
        }
    }

    result
}

/*
 * equality_ops_are_compatible
 *		Return true if the two given operators have compatible equality
 *		semantics.
 *
 * This is trivially true if they are the same operator.  Otherwise,
 * we look to see if they both belong to an opfamily that guarantees
 * compatible semantics for equality.  Either finding allows us to assume
 * that they have compatible notions of equality.
 *
 * The typical use is to compare two equality operators (for instance the
 * cross-type operators int24eq vs int4eq), but the test is meaningful for
 * any pair of operators in a btree/hash opfamily.  Btree marks its
 * opfamilies as amconsistentequality, which guarantees that every member
 * of the family (=, <, <=, >, >=) agrees on the equivalence relation
 * defined by the family's "=".  So a non-equality operator and an
 * equality operator from the same opfamily are also "compatible" in this
 * sense.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn equality_ops_are_compatible(opno1: Oid, opno2: Oid) -> bool {
    let mut result: bool;
    let catlist: *mut CatCList;
    let mut i: c_int;

    /* Easy if they're the same operator */
    if opno1 == opno2 {
        return true;
    }

    /*
     * We search through all the pg_amop entries for opno1.
     */
    catlist = SearchSysCacheList1(AMOPOPID, ObjectIdGetDatum(opno1));

    result = false;
    i = 0;
    while i < (*catlist).n_members {
        let op_tuple: HeapTuple = catlist_member_tuple(catlist, i);
        let op_form: Form_pg_amop = GETSTRUCT(op_tuple) as Form_pg_amop;

        /*
         * op_in_opfamily() is cheaper than GetIndexAmRoutineByAmId(), so
         * check it first
         */
        if op_in_opfamily(opno2, (*op_form).amopfamily)
            && (*GetIndexAmRoutineByAmId((*op_form).amopmethod, false)).amconsistentequality
        {
            result = true;
            break;
        }
        i += 1;
    }

    ReleaseSysCacheList(catlist);

    result
}

/*
 * comparison_ops_are_compatible
 *		Return true if the two given comparison operators have compatible
 *		semantics.
 *
 * This is trivially true if they are the same operator.  Otherwise, we look
 * to see if they both belong to an opfamily that guarantees compatible
 * semantics for ordering.  (For example, for btree, '<' and '>=' ops match if
 * they belong to the same family.)
 *
 * (This is identical to equality_ops_are_compatible(), except that we check
 * amconsistentordering instead of amconsistentequality.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn comparison_ops_are_compatible(opno1: Oid, opno2: Oid) -> bool {
    let mut result: bool;
    let catlist: *mut CatCList;
    let mut i: c_int;

    /* Easy if they're the same operator */
    if opno1 == opno2 {
        return true;
    }

    /*
     * We search through all the pg_amop entries for opno1.
     */
    catlist = SearchSysCacheList1(AMOPOPID, ObjectIdGetDatum(opno1));

    result = false;
    i = 0;
    while i < (*catlist).n_members {
        let op_tuple: HeapTuple = catlist_member_tuple(catlist, i);
        let op_form: Form_pg_amop = GETSTRUCT(op_tuple) as Form_pg_amop;

        /*
         * op_in_opfamily() is cheaper than GetIndexAmRoutineByAmId(), so
         * check it first
         */
        if op_in_opfamily(opno2, (*op_form).amopfamily)
            && (*GetIndexAmRoutineByAmId((*op_form).amopmethod, false)).amconsistentordering
        {
            result = true;
            break;
        }
        i += 1;
    }

    ReleaseSysCacheList(catlist);

    result
}

/*
 * collations_agree_on_equality
 *		Return true if the two collations have equivalent notions of equality,
 *		so that a uniqueness or equality proof established under one side
 *		carries over to a comparison performed under the other side.
 *
 * Note: this is equality compatibility only.  Do NOT use this to reason
 * about ordering.
 *
 * An InvalidOid on either side denotes the absence of a collation -- that
 * side's operation is not collation-sensitive (e.g. a non-collatable column
 * type).  Absence of a collation cannot conflict with the other side's
 * collation, so we treat such pairs as agreeing on equality.  This generalizes
 * the asymmetric treatment in IndexCollMatchesExprColl().
 *
 * Otherwise the collations have equivalent equality if they match, or if both
 * are deterministic: by definition a deterministic collation treats two
 * strings as equal iff they are byte-wise equal (see CREATE COLLATION), so any
 * two deterministic collations share the same equality relation.  A mismatch
 * involving a nondeterministic collation, however, may mean the two equality
 * relations disagree, and the proof is unsound.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn collations_agree_on_equality(coll1: Oid, coll2: Oid) -> bool {
    if !OidIsValid(coll1) || !OidIsValid(coll2) {
        return true;
    }

    if coll1 == coll2 {
        return true;
    }

    if !get_collation_isdeterministic(coll1) || !get_collation_isdeterministic(coll2) {
        return false;
    }

    true
}

/*
 * op_is_safe_index_member
 *		Check if the operator is a member of a B-tree or Hash operator family.
 *
 * Membership in such an opfamily has several useful implications: the operator
 * returns non-null for non-null inputs (i.e. "null-safety", required so that
 * the operator doesn't break index integrity), and it agrees with other
 * members of the same opfamily on equality semantics.  Callers use this check
 * as a proxy for any of those properties.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn op_is_safe_index_member(opno: Oid) -> bool {
    let mut result: bool = false;
    let catlist: *mut CatCList;
    let mut i: c_int;

    /*
     * Search pg_amop to see if the target operator is registered for any
     * btree or hash opfamily.
     */
    catlist = SearchSysCacheList1(AMOPOPID, ObjectIdGetDatum(opno));

    i = 0;
    while i < (*catlist).n_members {
        let tuple: HeapTuple = catlist_member_tuple(catlist, i);
        let aform: Form_pg_amop = GETSTRUCT(tuple) as Form_pg_amop;

        /* Check if the AM is B-tree or Hash */
        if (*aform).amopmethod == BTREE_AM_OID as Oid || (*aform).amopmethod == HASH_AM_OID as Oid {
            result = true;
            break;
        }
        i += 1;
    }

    ReleaseSysCacheList(catlist);

    result
}

/*				---------- AMPROC CACHES ----------						 */

/*
 * get_opfamily_proc
 *		Get the OID of the specified support function
 *		for the specified opfamily and datatypes.
 *
 * Returns InvalidOid if there is no pg_amproc entry for the given keys.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_opfamily_proc(
    opfamily: Oid,
    lefttype: Oid,
    righttype: Oid,
    procnum: int16,
) -> Oid {
    let tp: HeapTuple;
    let amproc_tup: Form_pg_amproc;
    let result: RegProcedure;

    tp = SearchSysCache4(
        AMPROCNUM,
        ObjectIdGetDatum(opfamily),
        ObjectIdGetDatum(lefttype),
        ObjectIdGetDatum(righttype),
        Int16GetDatum(procnum),
    );
    if !HeapTupleIsValid(tp) {
        return InvalidOid;
    }
    amproc_tup = GETSTRUCT(tp) as Form_pg_amproc;
    result = (*amproc_tup).amproc;
    ReleaseSysCache(tp);
    result
}

/*				---------- ATTRIBUTE CACHES ----------					 */

/*
 * get_attname
 *		Given the relation id and the attribute number, return the "attname"
 *		field from the attribute relation as a palloc'ed string.
 *
 * If no such attribute exists and missing_ok is true, NULL is returned;
 * otherwise a not-intended-for-user-consumption error is thrown.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_attname(
    relid: Oid,
    attnum: AttrNumber,
    missing_ok: bool,
) -> *mut c_char {
    pg_func!(get_attname);
    let tp: HeapTuple;

    tp = SearchSysCache2(ATTNUM, ObjectIdGetDatum(relid), Int16GetDatum(attnum));
    if HeapTupleIsValid(tp) {
        let att_tup: Form_pg_attribute = GETSTRUCT(tp) as Form_pg_attribute;
        let result: *mut c_char;

        result = pstrdup(NameStr(&raw const (*att_tup).attname));
        ReleaseSysCache(tp);
        return result;
    }

    if !missing_ok {
        elog!(
            ERROR,
            "cache lookup failed for attribute %d of relation %u",
            attnum as c_int,
            relid
        );
    }
    null_mut()
}

/*
 * get_attnum
 *
 *		Given the relation id and the attribute name,
 *		return the "attnum" field from the attribute relation.
 *
 *		Returns InvalidAttrNumber if the attr doesn't exist (or is dropped).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_attnum(relid: Oid, attname: *const c_char) -> AttrNumber {
    let tp: HeapTuple;

    tp = SearchSysCacheAttName(relid, attname);
    if HeapTupleIsValid(tp) {
        let att_tup: Form_pg_attribute = GETSTRUCT(tp) as Form_pg_attribute;
        let result: AttrNumber;

        result = (*att_tup).attnum;
        ReleaseSysCache(tp);
        result
    } else {
        InvalidAttrNumber as AttrNumber
    }
}

/*
 * get_attgenerated
 *
 *		Given the relation id and the attribute number,
 *		return the "attgenerated" field from the attribute relation.
 *
 *		Errors if not found.
 *
 *		Since not generated is represented by '\0', this can also be used as a
 *		Boolean test.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_attgenerated(relid: Oid, attnum: AttrNumber) -> c_char {
    pg_func!(get_attgenerated);
    let tp: HeapTuple;
    let att_tup: Form_pg_attribute;
    let result: c_char;

    tp = SearchSysCache2(ATTNUM, ObjectIdGetDatum(relid), Int16GetDatum(attnum));
    if !HeapTupleIsValid(tp) {
        elog!(
            ERROR,
            "cache lookup failed for attribute %d of relation %u",
            attnum as c_int,
            relid
        );
    }
    att_tup = GETSTRUCT(tp) as Form_pg_attribute;
    result = (*att_tup).attgenerated;
    ReleaseSysCache(tp);
    result
}

/*
 * get_atttype
 *
 *		Given the relation OID and the attribute number with the relation,
 *		return the attribute type OID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_atttype(relid: Oid, attnum: AttrNumber) -> Oid {
    let tp: HeapTuple;

    tp = SearchSysCache2(ATTNUM, ObjectIdGetDatum(relid), Int16GetDatum(attnum));
    if HeapTupleIsValid(tp) {
        let att_tup: Form_pg_attribute = GETSTRUCT(tp) as Form_pg_attribute;
        let result: Oid;

        result = (*att_tup).atttypid;
        ReleaseSysCache(tp);
        result
    } else {
        InvalidOid
    }
}

/*
 * get_atttypetypmodcoll
 *
 *		A three-fer: given the relation id and the attribute number,
 *		fetch atttypid, atttypmod, and attcollation in a single cache lookup.
 *
 * Unlike the otherwise-similar get_atttype, this routine
 * raises an error if it can't obtain the information.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_atttypetypmodcoll(
    relid: Oid,
    attnum: AttrNumber,
    typid: *mut Oid,
    typmod: *mut int32,
    collid: *mut Oid,
) {
    pg_func!(get_atttypetypmodcoll);
    let tp: HeapTuple;
    let att_tup: Form_pg_attribute;

    tp = SearchSysCache2(ATTNUM, ObjectIdGetDatum(relid), Int16GetDatum(attnum));
    if !HeapTupleIsValid(tp) {
        elog!(
            ERROR,
            "cache lookup failed for attribute %d of relation %u",
            attnum as c_int,
            relid
        );
    }
    att_tup = GETSTRUCT(tp) as Form_pg_attribute;

    *typid = (*att_tup).atttypid;
    *typmod = (*att_tup).atttypmod;
    *collid = (*att_tup).attcollation;
    ReleaseSysCache(tp);
}

/*
 * get_attoptions
 *
 *		Given the relation id and the attribute number,
 *		return the attribute options text[] datum, if any.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_attoptions(relid: Oid, attnum: int16) -> Datum {
    pg_func!(get_attoptions);
    let tuple: HeapTuple;
    let attopts: Datum;
    let result: Datum;
    /* uninitialized in the C; SysCacheGetAttr() sets it */
    let mut isnull: bool = false;

    tuple = SearchSysCache2(ATTNUM, ObjectIdGetDatum(relid), Int16GetDatum(attnum));

    if !HeapTupleIsValid(tuple) {
        elog!(
            ERROR,
            "cache lookup failed for attribute %d of relation %u",
            attnum as c_int,
            relid
        );
    }

    attopts = SysCacheGetAttr(
        ATTNAME,
        tuple,
        Anum_pg_attribute_attoptions as AttrNumber,
        &raw mut isnull,
    );

    if isnull {
        result = 0 as Datum;
    } else {
        result = datumCopy(attopts, false, -1); /* text[] */
    }

    ReleaseSysCache(tuple);

    result
}

/*				---------- PG_CAST CACHE ----------					 */

/*
 * get_cast_oid - given two type OIDs, look up a cast OID
 *
 * If missing_ok is false, throw an error if the cast is not found.  If
 * true, just return InvalidOid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_cast_oid(
    sourcetypeid: Oid,
    targettypeid: Oid,
    missing_ok: bool,
) -> Oid {
    pg_func!(get_cast_oid);
    let oid: Oid;

    oid = GetSysCacheOid2(
        CASTSOURCETARGET,
        Anum_pg_cast_oid as AttrNumber,
        ObjectIdGetDatum(sourcetypeid),
        ObjectIdGetDatum(targettypeid),
    );
    if !OidIsValid(oid) && !missing_ok {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "cast from type %s to type %s does not exist",
                format_type_be(sourcetypeid),
                format_type_be(targettypeid)
            )
        );
    }
    oid
}

/*				---------- COLLATION CACHE ----------					 */

/*
 * get_collation_name
 *		Returns the name of a given pg_collation entry.
 *
 * Returns a palloc'd copy of the string, or NULL if no such collation.
 *
 * NOTE: since collation name is not unique, be wary of code that uses this
 * for anything except preparing error messages.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_collation_name(colloid: Oid) -> *mut c_char {
    let tp: HeapTuple;

    tp = SearchSysCache1(COLLOID, ObjectIdGetDatum(colloid));
    if HeapTupleIsValid(tp) {
        let colltup: Form_pg_collation = GETSTRUCT(tp) as Form_pg_collation;
        let result: *mut c_char;

        result = pstrdup(NameStr(&raw const (*colltup).collname));
        ReleaseSysCache(tp);
        result
    } else {
        null_mut()
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_collation_isdeterministic(colloid: Oid) -> bool {
    pg_func!(get_collation_isdeterministic);
    let tp: HeapTuple;
    let colltup: Form_pg_collation;
    let result: bool;

    tp = SearchSysCache1(COLLOID, ObjectIdGetDatum(colloid));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for collation %u", colloid);
    }
    colltup = GETSTRUCT(tp) as Form_pg_collation;
    result = (*colltup).collisdeterministic;
    ReleaseSysCache(tp);
    result
}

/*				---------- CONSTRAINT CACHE ----------					 */

/*
 * get_constraint_name
 *		Returns the name of a given pg_constraint entry.
 *
 * Returns a palloc'd copy of the string, or NULL if no such constraint.
 *
 * NOTE: since constraint name is not unique, be wary of code that uses this
 * for anything except preparing error messages.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_constraint_name(conoid: Oid) -> *mut c_char {
    let tp: HeapTuple;

    tp = SearchSysCache1(CONSTROID, ObjectIdGetDatum(conoid));
    if HeapTupleIsValid(tp) {
        let contup: Form_pg_constraint = GETSTRUCT(tp) as Form_pg_constraint;
        let result: *mut c_char;

        result = pstrdup(NameStr(&raw const (*contup).conname));
        ReleaseSysCache(tp);
        result
    } else {
        null_mut()
    }
}

/*
 * get_constraint_index
 *		Given the OID of a unique, primary-key, or exclusion constraint,
 *		return the OID of the underlying index.
 *
 * Returns InvalidOid if the constraint could not be found or is of
 * the wrong type.
 *
 * The intent of this function is to return the index "owned" by the
 * specified constraint.  Therefore we must check contype, since some
 * pg_constraint entries (e.g. for foreign-key constraints) store the
 * OID of an index that is referenced but not owned by the constraint.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_constraint_index(conoid: Oid) -> Oid {
    let tp: HeapTuple;

    tp = SearchSysCache1(CONSTROID, ObjectIdGetDatum(conoid));
    if HeapTupleIsValid(tp) {
        let contup: Form_pg_constraint = GETSTRUCT(tp) as Form_pg_constraint;
        let result: Oid;

        if (*contup).contype == CONSTRAINT_UNIQUE as c_char
            || (*contup).contype == CONSTRAINT_PRIMARY as c_char
            || (*contup).contype == CONSTRAINT_EXCLUSION as c_char
        {
            result = (*contup).conindid;
        } else {
            result = InvalidOid;
        }
        ReleaseSysCache(tp);
        result
    } else {
        InvalidOid
    }
}

/*
 * get_constraint_type
 *		Return the pg_constraint.contype value for the given constraint.
 *
 * No frills.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_constraint_type(conoid: Oid) -> c_char {
    pg_func!(get_constraint_type);
    let tp: HeapTuple;
    let contype: c_char;

    tp = SearchSysCache1(CONSTROID, ObjectIdGetDatum(conoid));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for constraint %u", conoid);
    }

    contype = (*(GETSTRUCT(tp) as Form_pg_constraint)).contype;
    ReleaseSysCache(tp);

    contype
}

/*				---------- DATABASE CACHE ----------					 */

/*
 * get_database_name - given a database OID, look up the name
 *
 * Returns a palloc'd string, or NULL if no such database.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_database_name(dbid: Oid) -> *mut c_char {
    let dbtuple: HeapTuple;
    let result: *mut c_char;

    dbtuple = SearchSysCache1(DATABASEOID, ObjectIdGetDatum(dbid));
    if HeapTupleIsValid(dbtuple) {
        result = pstrdup(NameStr(
            &raw const (*(GETSTRUCT(dbtuple) as Form_pg_database)).datname,
        ));
        ReleaseSysCache(dbtuple);
    } else {
        result = null_mut();
    }

    result
}

/*				---------- LANGUAGE CACHE ----------					 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_language_name(langoid: Oid, missing_ok: bool) -> *mut c_char {
    pg_func!(get_language_name);
    let tp: HeapTuple;

    tp = SearchSysCache1(LANGOID, ObjectIdGetDatum(langoid));
    if HeapTupleIsValid(tp) {
        let lantup: Form_pg_language = GETSTRUCT(tp) as Form_pg_language;
        let result: *mut c_char;

        result = pstrdup(NameStr(&raw const (*lantup).lanname));
        ReleaseSysCache(tp);
        return result;
    }

    if !missing_ok {
        elog!(ERROR, "cache lookup failed for language %u", langoid);
    }
    null_mut()
}

/*				---------- OPCLASS CACHE ----------						 */

/*
 * get_opclass_family
 *
 *		Returns the OID of the operator family the opclass belongs to.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_opclass_family(opclass: Oid) -> Oid {
    pg_func!(get_opclass_family);
    let tp: HeapTuple;
    let cla_tup: Form_pg_opclass;
    let result: Oid;

    tp = SearchSysCache1(CLAOID, ObjectIdGetDatum(opclass));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for opclass %u", opclass);
    }
    cla_tup = GETSTRUCT(tp) as Form_pg_opclass;

    result = (*cla_tup).opcfamily;
    ReleaseSysCache(tp);
    result
}

/*
 * get_opclass_input_type
 *
 *		Returns the OID of the datatype the opclass indexes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_opclass_input_type(opclass: Oid) -> Oid {
    pg_func!(get_opclass_input_type);
    let tp: HeapTuple;
    let cla_tup: Form_pg_opclass;
    let result: Oid;

    tp = SearchSysCache1(CLAOID, ObjectIdGetDatum(opclass));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for opclass %u", opclass);
    }
    cla_tup = GETSTRUCT(tp) as Form_pg_opclass;

    result = (*cla_tup).opcintype;
    ReleaseSysCache(tp);
    result
}

/*
 * get_opclass_opfamily_and_input_type
 *
 *		Returns the OID of the operator family the opclass belongs to,
 *				the OID of the datatype the opclass indexes
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_opclass_opfamily_and_input_type(
    opclass: Oid,
    opfamily: *mut Oid,
    opcintype: *mut Oid,
) -> bool {
    let tp: HeapTuple;
    let cla_tup: Form_pg_opclass;

    tp = SearchSysCache1(CLAOID, ObjectIdGetDatum(opclass));
    if !HeapTupleIsValid(tp) {
        return false;
    }

    cla_tup = GETSTRUCT(tp) as Form_pg_opclass;

    *opfamily = (*cla_tup).opcfamily;
    *opcintype = (*cla_tup).opcintype;

    ReleaseSysCache(tp);

    true
}

/*
 * get_opclass_method
 *
 *		Returns the OID of the index access method the opclass belongs to.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_opclass_method(opclass: Oid) -> Oid {
    pg_func!(get_opclass_method);
    let tp: HeapTuple;
    let cla_tup: Form_pg_opclass;
    let result: Oid;

    tp = SearchSysCache1(CLAOID, ObjectIdGetDatum(opclass));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for opclass %u", opclass);
    }
    cla_tup = GETSTRUCT(tp) as Form_pg_opclass;

    result = (*cla_tup).opcmethod;
    ReleaseSysCache(tp);
    result
}

/*				---------- OPFAMILY CACHE ----------					 */

/*
 * get_opfamily_method
 *
 *		Returns the OID of the index access method the opfamily is for.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_opfamily_method(opfid: Oid) -> Oid {
    pg_func!(get_opfamily_method);
    let tp: HeapTuple;
    let opfform: Form_pg_opfamily;
    let result: Oid;

    tp = SearchSysCache1(OPFAMILYOID, ObjectIdGetDatum(opfid));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for operator family %u", opfid);
    }
    opfform = GETSTRUCT(tp) as Form_pg_opfamily;

    result = (*opfform).opfmethod;
    ReleaseSysCache(tp);
    result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_opfamily_name(opfid: Oid, missing_ok: bool) -> *mut c_char {
    pg_func!(get_opfamily_name);
    let tup: HeapTuple;
    let opfname: *mut c_char;
    let opfform: Form_pg_opfamily;

    tup = SearchSysCache1(OPFAMILYOID, ObjectIdGetDatum(opfid));

    if !HeapTupleIsValid(tup) {
        if !missing_ok {
            elog!(ERROR, "cache lookup failed for operator family %u", opfid);
        }
        return null_mut();
    }

    opfform = GETSTRUCT(tup) as Form_pg_opfamily;
    opfname = pstrdup(NameStr(&raw const (*opfform).opfname));

    ReleaseSysCache(tup);

    opfname
}

/*				---------- OPERATOR CACHE ----------					 */

/*
 * get_opcode
 *
 *		Returns the regproc id of the routine used to implement an
 *		operator given the operator oid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_opcode(opno: Oid) -> RegProcedure {
    let tp: HeapTuple;

    tp = SearchSysCache1(OPEROID, ObjectIdGetDatum(opno));
    if HeapTupleIsValid(tp) {
        let optup: Form_pg_operator = GETSTRUCT(tp) as Form_pg_operator;
        let result: RegProcedure;

        result = (*optup).oprcode;
        ReleaseSysCache(tp);
        result
    } else {
        InvalidOid as RegProcedure
    }
}

/*
 * get_opname
 *	  returns the name of the operator with the given opno
 *
 * Note: returns a palloc'd copy of the string, or NULL if no such operator.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_opname(opno: Oid) -> *mut c_char {
    let tp: HeapTuple;

    tp = SearchSysCache1(OPEROID, ObjectIdGetDatum(opno));
    if HeapTupleIsValid(tp) {
        let optup: Form_pg_operator = GETSTRUCT(tp) as Form_pg_operator;
        let result: *mut c_char;

        result = pstrdup(NameStr(&raw const (*optup).oprname));
        ReleaseSysCache(tp);
        result
    } else {
        null_mut()
    }
}

/*
 * get_op_rettype
 *		Given operator oid, return the operator's result type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_op_rettype(opno: Oid) -> Oid {
    let tp: HeapTuple;

    tp = SearchSysCache1(OPEROID, ObjectIdGetDatum(opno));
    if HeapTupleIsValid(tp) {
        let optup: Form_pg_operator = GETSTRUCT(tp) as Form_pg_operator;
        let result: Oid;

        result = (*optup).oprresult;
        ReleaseSysCache(tp);
        result
    } else {
        InvalidOid
    }
}

/*
 * op_input_types
 *
 *		Returns the left and right input datatypes for an operator
 *		(InvalidOid if not relevant).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn op_input_types(opno: Oid, lefttype: *mut Oid, righttype: *mut Oid) {
    pg_func!(op_input_types);
    let tp: HeapTuple;
    let optup: Form_pg_operator;

    tp = SearchSysCache1(OPEROID, ObjectIdGetDatum(opno));
    if !HeapTupleIsValid(tp) {
        /* shouldn't happen */
        elog!(ERROR, "cache lookup failed for operator %u", opno);
    }
    optup = GETSTRUCT(tp) as Form_pg_operator;
    *lefttype = (*optup).oprleft;
    *righttype = (*optup).oprright;
    ReleaseSysCache(tp);
}

/*
 * op_mergejoinable
 *
 * Returns true if the operator is potentially mergejoinable.  (The planner
 * will fail to find any mergejoin plans unless there are suitable btree
 * opfamily entries for this operator and associated sortops.  The pg_operator
 * flag is just a hint to tell the planner whether to bother looking.)
 *
 * In some cases (currently only array_eq and record_eq), mergejoinability
 * depends on the specific input data type the operator is invoked for, so
 * that must be passed as well. We currently assume that only one input's type
 * is needed to check this --- by convention, pass the left input's data type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn op_mergejoinable(opno: Oid, inputtype: Oid) -> bool {
    let mut result: bool = false;
    let tp: HeapTuple;
    let typentry: *mut TypeCacheEntry;

    /*
     * For array_eq or record_eq, we can sort if the element or field types
     * are all sortable.  We could implement all the checks for that here, but
     * the typcache already does that and caches the results too, so let's
     * rely on the typcache.  We do not need similar special cases for ranges
     * or multiranges, because their subtypes are required to be sortable.
     */
    if opno == ARRAY_EQ_OP as Oid {
        typentry = lookup_type_cache(inputtype, TYPECACHE_CMP_PROC);
        if (*typentry).cmp_proc == F_BTARRAYCMP as Oid {
            result = true;
        }
    } else if opno == RECORD_EQ_OP as Oid {
        typentry = lookup_type_cache(inputtype, TYPECACHE_CMP_PROC);
        if (*typentry).cmp_proc == F_BTRECORDCMP as Oid {
            result = true;
        }
    } else {
        /* For all other operators, rely on pg_operator.oprcanmerge */
        tp = SearchSysCache1(OPEROID, ObjectIdGetDatum(opno));
        if HeapTupleIsValid(tp) {
            let optup: Form_pg_operator = GETSTRUCT(tp) as Form_pg_operator;

            result = (*optup).oprcanmerge;
            ReleaseSysCache(tp);
        }
    }
    result
}

/*
 * op_hashjoinable
 *
 * Returns true if the operator is hashjoinable.  (There must be a suitable
 * hash opfamily entry for this operator if it is so marked.)
 *
 * In some cases (currently array_eq, record_eq, range_eq, multirange_eq),
 * hashjoinability depends on the specific input data type the operator is
 * invoked for, so that must be passed as well.  We currently assume that only
 * one input's type is needed to check this --- by convention, pass the left
 * input's data type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn op_hashjoinable(opno: Oid, inputtype: Oid) -> bool {
    let mut result: bool = false;
    let tp: HeapTuple;
    let typentry: *mut TypeCacheEntry;

    /* As in op_mergejoinable, let the typcache handle the hard cases */
    if opno == ARRAY_EQ_OP as Oid {
        typentry = lookup_type_cache(inputtype, TYPECACHE_HASH_PROC);
        if (*typentry).hash_proc == F_HASH_ARRAY as Oid {
            result = true;
        }
    } else if opno == RECORD_EQ_OP as Oid {
        typentry = lookup_type_cache(inputtype, TYPECACHE_HASH_PROC);
        if (*typentry).hash_proc == F_HASH_RECORD as Oid {
            result = true;
        }
    } else if opno == RANGE_EQ_OP as Oid {
        typentry = lookup_type_cache(inputtype, TYPECACHE_HASH_PROC);
        if (*typentry).hash_proc == F_HASH_RANGE as Oid {
            result = true;
        }
    } else if opno == MULTIRANGE_EQ_OP as Oid {
        typentry = lookup_type_cache(inputtype, TYPECACHE_HASH_PROC);
        if (*typentry).hash_proc == F_HASH_MULTIRANGE as Oid {
            result = true;
        }
    } else {
        /* For all other operators, rely on pg_operator.oprcanhash */
        tp = SearchSysCache1(OPEROID, ObjectIdGetDatum(opno));
        if HeapTupleIsValid(tp) {
            let optup: Form_pg_operator = GETSTRUCT(tp) as Form_pg_operator;

            result = (*optup).oprcanhash;
            ReleaseSysCache(tp);
        }
    }
    result
}

/*
 * op_strict
 *
 * Get the proisstrict flag for the operator's underlying function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn op_strict(opno: Oid) -> bool {
    pg_func!(op_strict);
    let funcid: RegProcedure = get_opcode(opno);

    if funcid == InvalidOid as RegProcedure {
        elog!(ERROR, "operator %u does not exist", opno);
    }

    func_strict(funcid as Oid)
}

/*
 * op_volatile
 *
 * Get the provolatile flag for the operator's underlying function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn op_volatile(opno: Oid) -> c_char {
    pg_func!(op_volatile);
    let funcid: RegProcedure = get_opcode(opno);

    if funcid == InvalidOid as RegProcedure {
        elog!(ERROR, "operator %u does not exist", opno);
    }

    func_volatile(funcid as Oid)
}

/*
 * get_commutator
 *
 *		Returns the corresponding commutator of an operator.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_commutator(opno: Oid) -> Oid {
    let tp: HeapTuple;

    tp = SearchSysCache1(OPEROID, ObjectIdGetDatum(opno));
    if HeapTupleIsValid(tp) {
        let optup: Form_pg_operator = GETSTRUCT(tp) as Form_pg_operator;
        let result: Oid;

        result = (*optup).oprcom;
        ReleaseSysCache(tp);
        result
    } else {
        InvalidOid
    }
}

/*
 * get_negator
 *
 *		Returns the corresponding negator of an operator.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_negator(opno: Oid) -> Oid {
    let tp: HeapTuple;

    tp = SearchSysCache1(OPEROID, ObjectIdGetDatum(opno));
    if HeapTupleIsValid(tp) {
        let optup: Form_pg_operator = GETSTRUCT(tp) as Form_pg_operator;
        let result: Oid;

        result = (*optup).oprnegate;
        ReleaseSysCache(tp);
        result
    } else {
        InvalidOid
    }
}

/*
 * get_oprrest
 *
 *		Returns procedure id for computing selectivity of an operator.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_oprrest(opno: Oid) -> RegProcedure {
    let tp: HeapTuple;

    tp = SearchSysCache1(OPEROID, ObjectIdGetDatum(opno));
    if HeapTupleIsValid(tp) {
        let optup: Form_pg_operator = GETSTRUCT(tp) as Form_pg_operator;
        let result: RegProcedure;

        result = (*optup).oprrest;
        ReleaseSysCache(tp);
        result
    } else {
        InvalidOid as RegProcedure
    }
}

/*
 * get_oprjoin
 *
 *		Returns procedure id for computing selectivity of a join.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_oprjoin(opno: Oid) -> RegProcedure {
    let tp: HeapTuple;

    tp = SearchSysCache1(OPEROID, ObjectIdGetDatum(opno));
    if HeapTupleIsValid(tp) {
        let optup: Form_pg_operator = GETSTRUCT(tp) as Form_pg_operator;
        let result: RegProcedure;

        result = (*optup).oprjoin;
        ReleaseSysCache(tp);
        result
    } else {
        InvalidOid as RegProcedure
    }
}

/*				---------- FUNCTION CACHE ----------					 */

/*
 * get_func_name
 *	  returns the name of the function with the given funcid
 *
 * Note: returns a palloc'd copy of the string, or NULL if no such function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_func_name(funcid: Oid) -> *mut c_char {
    let tp: HeapTuple;

    tp = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcid));
    if HeapTupleIsValid(tp) {
        let functup: Form_pg_proc = GETSTRUCT(tp) as Form_pg_proc;
        let result: *mut c_char;

        result = pstrdup(NameStr(&raw const (*functup).proname));
        ReleaseSysCache(tp);
        result
    } else {
        null_mut()
    }
}

/*
 * get_func_namespace
 *
 *		Returns the pg_namespace OID associated with a given function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_func_namespace(funcid: Oid) -> Oid {
    let tp: HeapTuple;

    tp = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcid));
    if HeapTupleIsValid(tp) {
        let functup: Form_pg_proc = GETSTRUCT(tp) as Form_pg_proc;
        let result: Oid;

        result = (*functup).pronamespace;
        ReleaseSysCache(tp);
        result
    } else {
        InvalidOid
    }
}

/*
 * get_func_rettype
 *		Given procedure id, return the function's result type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_func_rettype(funcid: Oid) -> Oid {
    pg_func!(get_func_rettype);
    let tp: HeapTuple;
    let result: Oid;

    tp = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcid));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for function %u", funcid);
    }

    result = (*(GETSTRUCT(tp) as Form_pg_proc)).prorettype;
    ReleaseSysCache(tp);
    result
}

/*
 * get_func_nargs
 *		Given procedure id, return the number of arguments.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_func_nargs(funcid: Oid) -> c_int {
    pg_func!(get_func_nargs);
    let tp: HeapTuple;
    let result: c_int;

    tp = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcid));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for function %u", funcid);
    }

    result = (*(GETSTRUCT(tp) as Form_pg_proc)).pronargs as c_int;
    ReleaseSysCache(tp);
    result
}

/*
 * get_func_signature
 *		Given procedure id, return the function's argument and result types.
 *		(The return value is the result type.)
 *
 * The arguments are returned as a palloc'd array.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_func_signature(
    funcid: Oid,
    argtypes: *mut *mut Oid,
    nargs: *mut c_int,
) -> Oid {
    pg_func!(get_func_signature);
    let tp: HeapTuple;
    let procstruct: Form_pg_proc;
    let result: Oid;

    tp = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcid));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for function %u", funcid);
    }

    procstruct = GETSTRUCT(tp) as Form_pg_proc;

    result = (*procstruct).prorettype;
    *nargs = (*procstruct).pronargs as c_int;
    Assert!(*nargs == (*procstruct).proargtypes.dim1);
    *argtypes = palloc((*nargs as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;
    memcpy(
        *argtypes as *mut c_void,
        (&raw const (*procstruct).proargtypes.values) as *const c_void,
        (*nargs as Size).wrapping_mul(size_of::<Oid>()),
    );

    ReleaseSysCache(tp);
    result
}

/*
 * get_func_variadictype
 *		Given procedure id, return the function's provariadic field.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_func_variadictype(funcid: Oid) -> Oid {
    pg_func!(get_func_variadictype);
    let tp: HeapTuple;
    let result: Oid;

    tp = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcid));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for function %u", funcid);
    }

    result = (*(GETSTRUCT(tp) as Form_pg_proc)).provariadic;
    ReleaseSysCache(tp);
    result
}

/*
 * get_func_retset
 *		Given procedure id, return the function's proretset flag.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_func_retset(funcid: Oid) -> bool {
    pg_func!(get_func_retset);
    let tp: HeapTuple;
    let result: bool;

    tp = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcid));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for function %u", funcid);
    }

    result = (*(GETSTRUCT(tp) as Form_pg_proc)).proretset;
    ReleaseSysCache(tp);
    result
}

/*
 * func_strict
 *		Given procedure id, return the function's proisstrict flag.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn func_strict(funcid: Oid) -> bool {
    pg_func!(func_strict);
    let tp: HeapTuple;
    let result: bool;

    tp = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcid));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for function %u", funcid);
    }

    result = (*(GETSTRUCT(tp) as Form_pg_proc)).proisstrict;
    ReleaseSysCache(tp);
    result
}

/*
 * func_volatile
 *		Given procedure id, return the function's provolatile flag.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn func_volatile(funcid: Oid) -> c_char {
    pg_func!(func_volatile);
    let tp: HeapTuple;
    let result: c_char;

    tp = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcid));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for function %u", funcid);
    }

    result = (*(GETSTRUCT(tp) as Form_pg_proc)).provolatile;
    ReleaseSysCache(tp);
    result
}

/*
 * func_parallel
 *		Given procedure id, return the function's proparallel flag.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn func_parallel(funcid: Oid) -> c_char {
    pg_func!(func_parallel);
    let tp: HeapTuple;
    let result: c_char;

    tp = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcid));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for function %u", funcid);
    }

    result = (*(GETSTRUCT(tp) as Form_pg_proc)).proparallel;
    ReleaseSysCache(tp);
    result
}

/*
 * get_func_prokind
 *	   Given procedure id, return the routine kind.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_func_prokind(funcid: Oid) -> c_char {
    pg_func!(get_func_prokind);
    let tp: HeapTuple;
    let result: c_char;

    tp = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcid));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for function %u", funcid);
    }

    result = (*(GETSTRUCT(tp) as Form_pg_proc)).prokind;
    ReleaseSysCache(tp);
    result
}

/*
 * get_func_leakproof
 *	   Given procedure id, return the function's leakproof field.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_func_leakproof(funcid: Oid) -> bool {
    pg_func!(get_func_leakproof);
    let tp: HeapTuple;
    let result: bool;

    tp = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcid));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for function %u", funcid);
    }

    result = (*(GETSTRUCT(tp) as Form_pg_proc)).proleakproof;
    ReleaseSysCache(tp);
    result
}

/*
 * get_func_support
 *
 *		Returns the support function OID associated with a given function,
 *		or InvalidOid if there is none.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_func_support(funcid: Oid) -> RegProcedure {
    let tp: HeapTuple;

    tp = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcid));
    if HeapTupleIsValid(tp) {
        let functup: Form_pg_proc = GETSTRUCT(tp) as Form_pg_proc;
        let result: RegProcedure;

        result = (*functup).prosupport;
        ReleaseSysCache(tp);
        result
    } else {
        InvalidOid as RegProcedure
    }
}

/*				---------- RELATION CACHE ----------					 */

/*
 * get_relname_relid
 *		Given name and namespace of a relation, look up the OID.
 *
 * Returns InvalidOid if there is no such relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_relname_relid(relname: *const c_char, relnamespace: Oid) -> Oid {
    GetSysCacheOid2(
        RELNAMENSP,
        Anum_pg_class_oid as AttrNumber,
        PointerGetDatum(relname),
        ObjectIdGetDatum(relnamespace),
    )
}

/*
 * get_relnatts
 *
 *		Returns the number of attributes for a given relation.
 */
#[cfg(NOT_USED)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_relnatts(relid: Oid) -> c_int {
    let tp: HeapTuple;

    tp = SearchSysCache1(RELOID, ObjectIdGetDatum(relid));
    if HeapTupleIsValid(tp) {
        let reltup: Form_pg_class = GETSTRUCT(tp) as Form_pg_class;
        let result: c_int;

        result = (*reltup).relnatts as c_int;
        ReleaseSysCache(tp);
        result
    } else {
        InvalidAttrNumber
    }
}

/*
 * get_rel_name
 *		Returns the name of a given relation.
 *
 * Returns a palloc'd copy of the string, or NULL if no such relation.
 *
 * NOTE: since relation name is not unique, be wary of code that uses this
 * for anything except preparing error messages.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_rel_name(relid: Oid) -> *mut c_char {
    let tp: HeapTuple;

    tp = SearchSysCache1(RELOID, ObjectIdGetDatum(relid));
    if HeapTupleIsValid(tp) {
        let reltup: Form_pg_class = GETSTRUCT(tp) as Form_pg_class;
        let result: *mut c_char;

        result = pstrdup(NameStr(&raw const (*reltup).relname));
        ReleaseSysCache(tp);
        result
    } else {
        null_mut()
    }
}

/*
 * get_rel_namespace
 *
 *		Returns the pg_namespace OID associated with a given relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_rel_namespace(relid: Oid) -> Oid {
    let tp: HeapTuple;

    tp = SearchSysCache1(RELOID, ObjectIdGetDatum(relid));
    if HeapTupleIsValid(tp) {
        let reltup: Form_pg_class = GETSTRUCT(tp) as Form_pg_class;
        let result: Oid;

        result = (*reltup).relnamespace;
        ReleaseSysCache(tp);
        result
    } else {
        InvalidOid
    }
}

/*
 * get_rel_type_id
 *
 *		Returns the pg_type OID associated with a given relation.
 *
 * Note: not all pg_class entries have associated pg_type OIDs; so be
 * careful to check for InvalidOid result.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_rel_type_id(relid: Oid) -> Oid {
    let tp: HeapTuple;

    tp = SearchSysCache1(RELOID, ObjectIdGetDatum(relid));
    if HeapTupleIsValid(tp) {
        let reltup: Form_pg_class = GETSTRUCT(tp) as Form_pg_class;
        let result: Oid;

        result = (*reltup).reltype;
        ReleaseSysCache(tp);
        result
    } else {
        InvalidOid
    }
}

/*
 * get_rel_relkind
 *
 *		Returns the relkind associated with a given relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_rel_relkind(relid: Oid) -> c_char {
    let tp: HeapTuple;

    tp = SearchSysCache1(RELOID, ObjectIdGetDatum(relid));
    if HeapTupleIsValid(tp) {
        let reltup: Form_pg_class = GETSTRUCT(tp) as Form_pg_class;
        let result: c_char;

        result = (*reltup).relkind;
        ReleaseSysCache(tp);
        result
    } else {
        b'\0' as c_char
    }
}

/*
 * get_rel_relispartition
 *
 *		Returns the relispartition flag associated with a given relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_rel_relispartition(relid: Oid) -> bool {
    let tp: HeapTuple;

    tp = SearchSysCache1(RELOID, ObjectIdGetDatum(relid));
    if HeapTupleIsValid(tp) {
        let reltup: Form_pg_class = GETSTRUCT(tp) as Form_pg_class;
        let result: bool;

        result = (*reltup).relispartition;
        ReleaseSysCache(tp);
        result
    } else {
        false
    }
}

/*
 * get_rel_tablespace
 *
 *		Returns the pg_tablespace OID associated with a given relation.
 *
 * Note: InvalidOid might mean either that we couldn't find the relation,
 * or that it is in the database's default tablespace.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_rel_tablespace(relid: Oid) -> Oid {
    let tp: HeapTuple;

    tp = SearchSysCache1(RELOID, ObjectIdGetDatum(relid));
    if HeapTupleIsValid(tp) {
        let reltup: Form_pg_class = GETSTRUCT(tp) as Form_pg_class;
        let result: Oid;

        result = (*reltup).reltablespace;
        ReleaseSysCache(tp);
        result
    } else {
        InvalidOid
    }
}

/*
 * get_rel_persistence
 *
 *		Returns the relpersistence associated with a given relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_rel_persistence(relid: Oid) -> c_char {
    pg_func!(get_rel_persistence);
    let tp: HeapTuple;
    let reltup: Form_pg_class;
    let result: c_char;

    tp = SearchSysCache1(RELOID, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for relation %u", relid);
    }
    reltup = GETSTRUCT(tp) as Form_pg_class;
    result = (*reltup).relpersistence;
    ReleaseSysCache(tp);

    result
}

/*
 * get_rel_relam
 *
 *		Returns the relam associated with a given relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_rel_relam(relid: Oid) -> Oid {
    pg_func!(get_rel_relam);
    let tp: HeapTuple;
    let reltup: Form_pg_class;
    let result: Oid;

    tp = SearchSysCache1(RELOID, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for relation %u", relid);
    }
    reltup = GETSTRUCT(tp) as Form_pg_class;
    result = (*reltup).relam;
    ReleaseSysCache(tp);

    result
}

/*				---------- TRANSFORM CACHE ----------						 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_transform_fromsql(
    typid: Oid,
    langid: Oid,
    trftypes: *mut List,
) -> Oid {
    let tup: HeapTuple;

    if !list_member_oid(trftypes, typid) {
        return InvalidOid;
    }

    tup = SearchSysCache2(
        TRFTYPELANG,
        ObjectIdGetDatum(typid),
        ObjectIdGetDatum(langid),
    );
    if HeapTupleIsValid(tup) {
        let funcid: Oid;

        funcid = (*(GETSTRUCT(tup) as Form_pg_transform)).trffromsql;
        ReleaseSysCache(tup);
        funcid
    } else {
        InvalidOid
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_transform_tosql(typid: Oid, langid: Oid, trftypes: *mut List) -> Oid {
    let tup: HeapTuple;

    if !list_member_oid(trftypes, typid) {
        return InvalidOid;
    }

    tup = SearchSysCache2(
        TRFTYPELANG,
        ObjectIdGetDatum(typid),
        ObjectIdGetDatum(langid),
    );
    if HeapTupleIsValid(tup) {
        let funcid: Oid;

        funcid = (*(GETSTRUCT(tup) as Form_pg_transform)).trftosql;
        ReleaseSysCache(tup);
        funcid
    } else {
        InvalidOid
    }
}

/*				---------- TYPE CACHE ----------						 */

/*
 * get_typisdefined
 *
 *		Given the type OID, determine whether the type is defined
 *		(if not, it's only a shell).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_typisdefined(typid: Oid) -> bool {
    let tp: HeapTuple;

    tp = SearchSysCache1(TYPEOID, ObjectIdGetDatum(typid));
    if HeapTupleIsValid(tp) {
        let typtup: Form_pg_type = GETSTRUCT(tp) as Form_pg_type;
        let result: bool;

        result = (*typtup).typisdefined;
        ReleaseSysCache(tp);
        result
    } else {
        false
    }
}

/*
 * get_typlen
 *
 *		Given the type OID, return the length of the type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_typlen(typid: Oid) -> int16 {
    /* PERF: through the memo; the same fallback when there is no such type */
    let m: *const TypeMemo = type_memo(typid);
    if !m.is_null() { (*m).typlen } else { 0 }
}

/*
 * get_typbyval
 *
 *		Given the type OID, determine whether the type is returned by value or
 *		not.  Returns true if by value, false if by reference.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_typbyval(typid: Oid) -> bool {
    /* PERF: through the memo; the same fallback when there is no such type */
    let m: *const TypeMemo = type_memo(typid);
    if !m.is_null() { (*m).typbyval } else { false }
}

/*
 * get_typlenbyval
 *
 *		A two-fer: given the type OID, return both typlen and typbyval.
 *
 *		Since both pieces of info are needed to know how to copy a Datum,
 *		many places need both.  Might as well get them with one cache lookup
 *		instead of two.  Also, this routine raises an error instead of
 *		returning a bogus value when given a bad type OID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_typlenbyval(typid: Oid, typlen: *mut int16, typbyval: *mut bool) {
    pg_func!(get_typlenbyval);

    /* PERF: through the memo */
    let m: *const TypeMemo = type_memo(typid);
    if m.is_null() {
        elog!(ERROR, "cache lookup failed for type %u", typid);
    }
    *typlen = (*m).typlen;
    *typbyval = (*m).typbyval;
}

/*
 * get_typlenbyvalalign
 *
 *		A three-fer: given the type OID, return typlen, typbyval, typalign.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_typlenbyvalalign(
    typid: Oid,
    typlen: *mut int16,
    typbyval: *mut bool,
    typalign: *mut c_char,
) {
    pg_func!(get_typlenbyvalalign);

    /* PERF: through the memo */
    let m: *const TypeMemo = type_memo(typid);
    if m.is_null() {
        elog!(ERROR, "cache lookup failed for type %u", typid);
    }
    *typlen = (*m).typlen;
    *typbyval = (*m).typbyval;
    *typalign = (*m).typalign;
}

/*
 * getTypeIOParam
 *		Given a pg_type row, select the type OID to pass to I/O functions
 *
 * Formerly, all I/O functions were passed pg_type.typelem as their second
 * parameter, but we now have a more complex rule about what to pass.
 * This knowledge is intended to be centralized here --- direct references
 * to typelem elsewhere in the code are wrong, if they are associated with
 * I/O calls and not with actual subscripting operations!  (But see
 * bootstrap.c's boot_get_type_io_data() if you need to change this.)
 *
 * As of PostgreSQL 8.1, output functions receive only the value itself
 * and not any auxiliary parameters, so the name of this routine is now
 * a bit of a misnomer ... it should be getTypeInputParam.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getTypeIOParam(typeTuple: HeapTuple) -> Oid {
    let typeStruct: Form_pg_type = GETSTRUCT(typeTuple) as Form_pg_type;

    /*
     * Array types get their typelem as parameter; everybody else gets their
     * own type OID as parameter.
     */
    if OidIsValid((*typeStruct).typelem) {
        (*typeStruct).typelem
    } else {
        (*typeStruct).oid
    }
}

/*
 * get_type_io_data
 *
 *		A six-fer:	given the type OID, return typlen, typbyval, typalign,
 *					typdelim, typioparam, and IO function OID. The IO function
 *					returned is controlled by IOFuncSelector
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_type_io_data(
    typid: Oid,
    which_func: IOFuncSelector,
    typlen: *mut int16,
    typbyval: *mut bool,
    typalign: *mut c_char,
    typdelim: *mut c_char,
    typioparam: *mut Oid,
    func: *mut Oid,
) {
    pg_func!(get_type_io_data);
    let typeTuple: HeapTuple;
    let typeStruct: Form_pg_type;

    /*
     * In bootstrap mode, pass it off to bootstrap.c.  This hack allows us to
     * use array_in and array_out during bootstrap.
     */
    if IsBootstrapProcessingMode() {
        /* uninitialized in the C; boot_get_type_io_data() sets them */
        let mut typinput: Oid = InvalidOid;
        let mut typoutput: Oid = InvalidOid;
        let mut typcollation: Oid = InvalidOid;

        boot_get_type_io_data(
            typid,
            typlen,
            typbyval,
            typalign,
            typdelim,
            typioparam,
            &raw mut typinput,
            &raw mut typoutput,
            &raw mut typcollation,
        );
        match which_func {
            IOFunc_input => {
                *func = typinput;
            }
            IOFunc_output => {
                *func = typoutput;
            }
            _ => {
                elog!(ERROR, "binary I/O not supported during bootstrap");
            }
        }
        return;
    }

    typeTuple = SearchSysCache1(TYPEOID, ObjectIdGetDatum(typid));
    if !HeapTupleIsValid(typeTuple) {
        elog!(ERROR, "cache lookup failed for type %u", typid);
    }
    typeStruct = GETSTRUCT(typeTuple) as Form_pg_type;

    *typlen = (*typeStruct).typlen;
    *typbyval = (*typeStruct).typbyval;
    *typalign = (*typeStruct).typalign;
    *typdelim = (*typeStruct).typdelim;
    *typioparam = getTypeIOParam(typeTuple);
    match which_func {
        IOFunc_input => {
            *func = (*typeStruct).typinput;
        }
        IOFunc_output => {
            *func = (*typeStruct).typoutput;
        }
        IOFunc_receive => {
            *func = (*typeStruct).typreceive;
        }
        IOFunc_send => {
            *func = (*typeStruct).typsend;
        }
        /* the C switch has no default: any other value does nothing */
        _ => {}
    }
    ReleaseSysCache(typeTuple);
}

#[cfg(NOT_USED)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_typalign(typid: Oid) -> c_char {
    let tp: HeapTuple;

    tp = SearchSysCache1(TYPEOID, ObjectIdGetDatum(typid));
    if HeapTupleIsValid(tp) {
        let typtup: Form_pg_type = GETSTRUCT(tp) as Form_pg_type;
        let result: c_char;

        result = (*typtup).typalign;
        ReleaseSysCache(tp);
        result
    } else {
        TYPALIGN_INT as c_char
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_typstorage(typid: Oid) -> c_char {
    /* PERF: through the memo; the same fallback when there is no such type */
    let m: *const TypeMemo = type_memo(typid);
    if !m.is_null() {
        (*m).typstorage
    } else {
        TYPSTORAGE_PLAIN as c_char
    }
}

/*
 * get_typdefault
 *	  Given a type OID, return the type's default value, if any.
 *
 *	  The result is a palloc'd expression node tree, or NULL if there
 *	  is no defined default for the datatype.
 *
 * NB: caller should be prepared to coerce result to correct datatype;
 * the returned expression tree might produce something of the wrong type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_typdefault(typid: Oid) -> *mut Node {
    pg_func!(get_typdefault);
    let typeTuple: HeapTuple;
    let type_: Form_pg_type;
    let mut datum: Datum;
    /* uninitialized in the C; SysCacheGetAttr() sets it */
    let mut isNull: bool = false;
    let expr: *mut Node;

    typeTuple = SearchSysCache1(TYPEOID, ObjectIdGetDatum(typid));
    if !HeapTupleIsValid(typeTuple) {
        elog!(ERROR, "cache lookup failed for type %u", typid);
    }
    type_ = GETSTRUCT(typeTuple) as Form_pg_type;

    /*
     * typdefault and typdefaultbin are potentially null, so don't try to
     * access 'em as struct fields. Must do it the hard way with
     * SysCacheGetAttr.
     */
    datum = SysCacheGetAttr(
        TYPEOID,
        typeTuple,
        Anum_pg_type_typdefaultbin as AttrNumber,
        &raw mut isNull,
    );

    if !isNull {
        /* We have an expression default */
        expr = stringToNode(TextDatumGetCString(datum)) as *mut Node;
    } else {
        /* Perhaps we have a plain literal default */
        datum = SysCacheGetAttr(
            TYPEOID,
            typeTuple,
            Anum_pg_type_typdefault as AttrNumber,
            &raw mut isNull,
        );

        if !isNull {
            let strDefaultVal: *mut c_char;

            /* Convert text datum to C string */
            strDefaultVal = TextDatumGetCString(datum);
            /* Convert C string to a value of the given type */
            datum = OidInputFunctionCall(
                (*type_).typinput,
                strDefaultVal,
                getTypeIOParam(typeTuple),
                -1,
            );
            /* Build a Const node containing the value */
            expr = makeConst(
                typid,
                -1,
                (*type_).typcollation,
                (*type_).typlen as c_int,
                datum,
                false,
                (*type_).typbyval,
            ) as *mut Node;
            pfree(strDefaultVal as *mut c_void);
        } else {
            /* No default */
            expr = null_mut();
        }
    }

    ReleaseSysCache(typeTuple);

    expr
}

/*
 * getBaseType
 *		If the given type is a domain, return its base type;
 *		otherwise return the type's own OID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getBaseType(typid: Oid) -> Oid {
    let mut typmod: int32 = -1;

    getBaseTypeAndTypmod(typid, &raw mut typmod)
}

/*
 * getBaseTypeAndTypmod
 *		If the given type is a domain, return its base type and typmod;
 *		otherwise return the type's own OID, and leave *typmod unchanged.
 *
 * Note that the "applied typmod" should be -1 for every domain level
 * above the bottommost; therefore, if the passed-in typid is indeed
 * a domain, *typmod should be -1.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getBaseTypeAndTypmod(mut typid: Oid, typmod: *mut int32) -> Oid {
    pg_func!(getBaseTypeAndTypmod);
    /*
     * We loop to find the bottom base type in a stack of domains.
     */
    loop {
        /* PERF: through the memo */
        let m: *const TypeMemo = type_memo(typid);
        if m.is_null() {
            elog!(ERROR, "cache lookup failed for type %u", typid);
        }
        if (*m).typtype != TYPTYPE_DOMAIN as c_char {
            /* Not a domain, so done */
            break;
        }

        Assert!(*typmod == -1);
        typid = (*m).typbasetype;
        *typmod = (*m).typtypmod;
    }

    typid
}

/*
 * get_typavgwidth
 *
 *	  Given a type OID and a typmod value (pass -1 if typmod is unknown),
 *	  estimate the average width of values of the type.  This is used by
 *	  the planner, which doesn't require absolutely correct results;
 *	  it's OK (and expected) to guess if we don't know for sure.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_typavgwidth(typid: Oid, typmod: int32) -> int32 {
    let typlen: c_int = get_typlen(typid) as c_int;
    let maxwidth: int32;

    /*
     * Easy if it's a fixed-width type
     */
    if typlen > 0 {
        return typlen;
    }

    /*
     * type_maximum_size knows the encoding of typmod for some datatypes;
     * don't duplicate that knowledge here.
     */
    maxwidth = type_maximum_size(typid, typmod);
    if maxwidth > 0 {
        /*
         * For BPCHAR, the max width is also the only width.  Otherwise we
         * need to guess about the typical data width given the max. A sliding
         * scale for percentage of max width seems reasonable.
         */
        if typid == BPCHAROID as Oid {
            return maxwidth;
        }
        if maxwidth <= 32 {
            return maxwidth; /* assume full width */
        }
        if maxwidth < 1000 {
            return 32 + (maxwidth - 32) / 2; /* assume 50% */
        }

        /*
         * Beyond 1000, assume we're looking at something like
         * "varchar(10000)" where the limit isn't actually reached often, and
         * use a fixed estimate.
         */
        return 32 + (1000 - 32) / 2;
    }

    /*
     * Oops, we have no idea ... wild guess time.
     */
    32
}

/*
 * get_typtype
 *
 *		Given the type OID, find if it is a basic type, a complex type, etc.
 *		It returns the null char if the cache lookup fails...
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_typtype(typid: Oid) -> c_char {
    /* PERF: through the memo; the same fallback when there is no such type */
    let m: *const TypeMemo = type_memo(typid);
    if !m.is_null() {
        (*m).typtype
    } else {
        b'\0' as c_char
    }
}

/*
 * type_is_rowtype
 *
 *		Convenience function to determine whether a type OID represents
 *		a "rowtype" type --- either RECORD or a named composite type
 *		(including a domain over a named composite type).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn type_is_rowtype(typid: Oid) -> bool {
    if typid == RECORDOID as Oid {
        return true; /* easy case */
    }
    match get_typtype(typid) {
        t if t == TYPTYPE_COMPOSITE as c_char => {
            return true;
        }
        t if t == TYPTYPE_DOMAIN as c_char => {
            if get_typtype(getBaseType(typid)) == TYPTYPE_COMPOSITE as c_char {
                return true;
            }
        }
        _ => {}
    }
    false
}

/*
 * type_is_enum
 *	  Returns true if the given type is an enum type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn type_is_enum(typid: Oid) -> bool {
    get_typtype(typid) == TYPTYPE_ENUM as c_char
}

/*
 * type_is_range
 *	  Returns true if the given type is a range type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn type_is_range(typid: Oid) -> bool {
    get_typtype(typid) == TYPTYPE_RANGE as c_char
}

/*
 * type_is_multirange
 *	  Returns true if the given type is a multirange type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn type_is_multirange(typid: Oid) -> bool {
    get_typtype(typid) == TYPTYPE_MULTIRANGE as c_char
}

/*
 * get_type_category_preferred
 *
 *		Given the type OID, fetch its category and preferred-type status.
 *		Throws error on failure.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_type_category_preferred(
    typid: Oid,
    typcategory: *mut c_char,
    typispreferred: *mut bool,
) {
    pg_func!(get_type_category_preferred);
    let tp: HeapTuple;
    let typtup: Form_pg_type;

    tp = SearchSysCache1(TYPEOID, ObjectIdGetDatum(typid));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for type %u", typid);
    }
    typtup = GETSTRUCT(tp) as Form_pg_type;
    *typcategory = (*typtup).typcategory;
    *typispreferred = (*typtup).typispreferred;
    ReleaseSysCache(tp);
}

/*
 * get_typ_typrelid
 *
 *		Given the type OID, get the typrelid (InvalidOid if not a complex
 *		type).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_typ_typrelid(typid: Oid) -> Oid {
    let tp: HeapTuple;

    tp = SearchSysCache1(TYPEOID, ObjectIdGetDatum(typid));
    if HeapTupleIsValid(tp) {
        let typtup: Form_pg_type = GETSTRUCT(tp) as Form_pg_type;
        let result: Oid;

        result = (*typtup).typrelid;
        ReleaseSysCache(tp);
        result
    } else {
        InvalidOid
    }
}

/*
 * get_element_type
 *
 *		Given the type OID, get the typelem (InvalidOid if not an array type).
 *
 * NB: this only succeeds for "true" arrays having array_subscript_handler
 * as typsubscript.  For other types, InvalidOid is returned independently
 * of whether they have typelem or typsubscript set.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_element_type(typid: Oid) -> Oid {
    let tp: HeapTuple;

    tp = SearchSysCache1(TYPEOID, ObjectIdGetDatum(typid));
    if HeapTupleIsValid(tp) {
        let typtup: Form_pg_type = GETSTRUCT(tp) as Form_pg_type;
        let result: Oid;

        if IsTrueArrayType(typtup) {
            result = (*typtup).typelem;
        } else {
            result = InvalidOid;
        }
        ReleaseSysCache(tp);
        result
    } else {
        InvalidOid
    }
}

/*
 * get_array_type
 *
 *		Given the type OID, get the corresponding "true" array type.
 *		Returns InvalidOid if no array type can be found.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_array_type(typid: Oid) -> Oid {
    let tp: HeapTuple;
    let mut result: Oid = InvalidOid;

    tp = SearchSysCache1(TYPEOID, ObjectIdGetDatum(typid));
    if HeapTupleIsValid(tp) {
        result = (*(GETSTRUCT(tp) as Form_pg_type)).typarray;
        ReleaseSysCache(tp);
    }
    result
}

/*
 * get_promoted_array_type
 *
 *		The "promoted" type is what you'd get from an ARRAY(SELECT ...)
 *		construct, that is, either the corresponding "true" array type
 *		if the input is a scalar type that has such an array type,
 *		or the same type if the input is already a "true" array type.
 *		Returns InvalidOid if neither rule is satisfied.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_promoted_array_type(typid: Oid) -> Oid {
    let array_type: Oid = get_array_type(typid);

    if OidIsValid(array_type) {
        return array_type;
    }
    if OidIsValid(get_element_type(typid)) {
        return typid;
    }
    InvalidOid
}

/*
 * get_base_element_type
 *		Given the type OID, get the typelem, looking "through" any domain
 *		to its underlying array type.
 *
 * This is equivalent to get_element_type(getBaseType(typid)), but avoids
 * an extra cache lookup.  Note that it fails to provide any information
 * about the typmod of the array.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_base_element_type(mut typid: Oid) -> Oid {
    /*
     * We loop to find the bottom base type in a stack of domains.
     */
    loop {
        let tup: HeapTuple;
        let typTup: Form_pg_type;

        tup = SearchSysCache1(TYPEOID, ObjectIdGetDatum(typid));
        if !HeapTupleIsValid(tup) {
            break;
        }
        typTup = GETSTRUCT(tup) as Form_pg_type;
        if (*typTup).typtype != TYPTYPE_DOMAIN as c_char {
            /* Not a domain, so stop descending */
            let result: Oid;

            /* This test must match get_element_type */
            if IsTrueArrayType(typTup) {
                result = (*typTup).typelem;
            } else {
                result = InvalidOid;
            }
            ReleaseSysCache(tup);
            return result;
        }

        typid = (*typTup).typbasetype;
        ReleaseSysCache(tup);
    }

    /* Like get_element_type, silently return InvalidOid for bogus input */
    InvalidOid
}

/*
 * getTypeInputInfo
 *
 *		Get info needed for converting values of a type to internal form
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getTypeInputInfo(type_: Oid, typInput: *mut Oid, typIOParam: *mut Oid) {
    pg_func!(getTypeInputInfo);
    let typeTuple: HeapTuple;
    let pt: Form_pg_type;

    /* PERF: the memo, unless 19.0 reports an error here */
    let m: *const TypeMemo = type_memo(type_);
    if m.is_null() {
        elog!(ERROR, "cache lookup failed for type %u", type_);
    }
    if (*m).typisdefined && OidIsValid((*m).typinput) {
        *typInput = (*m).typinput;
        /* getTypeIOParam(): typelem if valid, else the type's own OID */
        *typIOParam = if OidIsValid((*m).typelem) {
            (*m).typelem
        } else {
            type_
        };
        return;
    }

    typeTuple = SearchSysCache1(TYPEOID, ObjectIdGetDatum(type_));
    if !HeapTupleIsValid(typeTuple) {
        elog!(ERROR, "cache lookup failed for type %u", type_);
    }
    pt = GETSTRUCT(typeTuple) as Form_pg_type;

    if !(*pt).typisdefined {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("type %s is only a shell", format_type_be(type_))
        );
    }
    if !OidIsValid((*pt).typinput) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!(
                "no input function available for type %s",
                format_type_be(type_)
            )
        );
    }

    *typInput = (*pt).typinput;
    *typIOParam = getTypeIOParam(typeTuple);

    ReleaseSysCache(typeTuple);
}

/*
 * getTypeOutputInfo
 *
 *		Get info needed for printing values of a type
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getTypeOutputInfo(
    type_: Oid,
    typOutput: *mut Oid,
    typIsVarlena: *mut bool,
) {
    pg_func!(getTypeOutputInfo);
    let typeTuple: HeapTuple;
    let pt: Form_pg_type;

    /* PERF: the memo, unless 19.0 reports an error here */
    let m: *const TypeMemo = type_memo(type_);
    if m.is_null() {
        elog!(ERROR, "cache lookup failed for type %u", type_);
    }
    if (*m).typisdefined && OidIsValid((*m).typoutput) {
        *typOutput = (*m).typoutput;
        *typIsVarlena = (!(*m).typbyval) && ((*m).typlen == -1);
        return;
    }

    typeTuple = SearchSysCache1(TYPEOID, ObjectIdGetDatum(type_));
    if !HeapTupleIsValid(typeTuple) {
        elog!(ERROR, "cache lookup failed for type %u", type_);
    }
    pt = GETSTRUCT(typeTuple) as Form_pg_type;

    if !(*pt).typisdefined {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("type %s is only a shell", format_type_be(type_))
        );
    }
    if !OidIsValid((*pt).typoutput) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!(
                "no output function available for type %s",
                format_type_be(type_)
            )
        );
    }

    *typOutput = (*pt).typoutput;
    *typIsVarlena = (!(*pt).typbyval) && ((*pt).typlen == -1);

    ReleaseSysCache(typeTuple);
}

/*
 * getTypeBinaryInputInfo
 *
 *		Get info needed for binary input of values of a type
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getTypeBinaryInputInfo(
    type_: Oid,
    typReceive: *mut Oid,
    typIOParam: *mut Oid,
) {
    pg_func!(getTypeBinaryInputInfo);
    let typeTuple: HeapTuple;
    let pt: Form_pg_type;

    typeTuple = SearchSysCache1(TYPEOID, ObjectIdGetDatum(type_));
    if !HeapTupleIsValid(typeTuple) {
        elog!(ERROR, "cache lookup failed for type %u", type_);
    }
    pt = GETSTRUCT(typeTuple) as Form_pg_type;

    if !(*pt).typisdefined {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("type %s is only a shell", format_type_be(type_))
        );
    }
    if !OidIsValid((*pt).typreceive) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!(
                "no binary input function available for type %s",
                format_type_be(type_)
            )
        );
    }

    *typReceive = (*pt).typreceive;
    *typIOParam = getTypeIOParam(typeTuple);

    ReleaseSysCache(typeTuple);
}

/*
 * getTypeBinaryOutputInfo
 *
 *		Get info needed for binary output of values of a type
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getTypeBinaryOutputInfo(
    type_: Oid,
    typSend: *mut Oid,
    typIsVarlena: *mut bool,
) {
    pg_func!(getTypeBinaryOutputInfo);
    let typeTuple: HeapTuple;
    let pt: Form_pg_type;

    typeTuple = SearchSysCache1(TYPEOID, ObjectIdGetDatum(type_));
    if !HeapTupleIsValid(typeTuple) {
        elog!(ERROR, "cache lookup failed for type %u", type_);
    }
    pt = GETSTRUCT(typeTuple) as Form_pg_type;

    if !(*pt).typisdefined {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("type %s is only a shell", format_type_be(type_))
        );
    }
    if !OidIsValid((*pt).typsend) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!(
                "no binary output function available for type %s",
                format_type_be(type_)
            )
        );
    }

    *typSend = (*pt).typsend;
    *typIsVarlena = (!(*pt).typbyval) && ((*pt).typlen == -1);

    ReleaseSysCache(typeTuple);
}

/*
 * get_typmodin
 *
 *		Given the type OID, return the type's typmodin procedure, if any.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_typmodin(typid: Oid) -> Oid {
    let tp: HeapTuple;

    tp = SearchSysCache1(TYPEOID, ObjectIdGetDatum(typid));
    if HeapTupleIsValid(tp) {
        let typtup: Form_pg_type = GETSTRUCT(tp) as Form_pg_type;
        let result: Oid;

        result = (*typtup).typmodin;
        ReleaseSysCache(tp);
        result
    } else {
        InvalidOid
    }
}

/*
 * get_typmodout
 *
 *		Given the type OID, return the type's typmodout procedure, if any.
 */
#[cfg(NOT_USED)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_typmodout(typid: Oid) -> Oid {
    let tp: HeapTuple;

    tp = SearchSysCache1(TYPEOID, ObjectIdGetDatum(typid));
    if HeapTupleIsValid(tp) {
        let typtup: Form_pg_type = GETSTRUCT(tp) as Form_pg_type;
        let result: Oid;

        result = (*typtup).typmodout;
        ReleaseSysCache(tp);
        result
    } else {
        InvalidOid
    }
}
/* NOT_USED */

/*
 * get_typcollation
 *
 *		Given the type OID, return the type's typcollation attribute.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_typcollation(typid: Oid) -> Oid {
    /* PERF: through the memo; the same fallback when there is no such type */
    let m: *const TypeMemo = type_memo(typid);
    if !m.is_null() {
        (*m).typcollation
    } else {
        InvalidOid
    }
}

/*
 * type_is_collatable
 *
 *		Return whether the type cares about collations
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn type_is_collatable(typid: Oid) -> bool {
    OidIsValid(get_typcollation(typid))
}

/*
 * get_typsubscript
 *
 *		Given the type OID, return the type's subscripting handler's OID,
 *		if it has one.
 *
 * If typelemp isn't NULL, we also store the type's typelem value there.
 * This saves some callers an extra catalog lookup.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_typsubscript(typid: Oid, typelemp: *mut Oid) -> RegProcedure {
    let tp: HeapTuple;

    tp = SearchSysCache1(TYPEOID, ObjectIdGetDatum(typid));
    if HeapTupleIsValid(tp) {
        let typform: Form_pg_type = GETSTRUCT(tp) as Form_pg_type;
        let handler: RegProcedure = (*typform).typsubscript;

        if !typelemp.is_null() {
            *typelemp = (*typform).typelem;
        }
        ReleaseSysCache(tp);
        handler
    } else {
        if !typelemp.is_null() {
            *typelemp = InvalidOid;
        }
        InvalidOid
    }
}

/*
 * getSubscriptingRoutines
 *
 *		Given the type OID, fetch the type's subscripting methods struct.
 *		Return NULL if type is not subscriptable.
 *
 * If typelemp isn't NULL, we also store the type's typelem value there.
 * This saves some callers an extra catalog lookup.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getSubscriptingRoutines(
    typid: Oid,
    typelemp: *mut Oid,
) -> *const SubscriptRoutines {
    let typsubscript: RegProcedure = get_typsubscript(typid, typelemp);

    if !OidIsValid(typsubscript) {
        return null();
    }

    DatumGetPointer(OidFunctionCall0(typsubscript)) as *const SubscriptRoutines
}

/*				---------- STATISTICS CACHE ----------					 */

/*
 * get_attavgwidth
 *
 *	  Given the table and attribute number of a column, get the average
 *	  width of entries in the column.  Return zero if no data available.
 *
 * Currently this is only consulted for individual tables, not for inheritance
 * trees, so we don't need an "inh" parameter.
 *
 * Calling a hook at this point looks somewhat strange, but is required
 * because the optimizer calls this function without any other way for
 * plug-ins to control the result.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_attavgwidth(relid: Oid, attnum: AttrNumber) -> int32 {
    let tp: HeapTuple;
    let mut stawidth: int32;

    if let Some(hook) = get_attavgwidth_hook {
        stawidth = hook(relid, attnum);
        if stawidth > 0 {
            return stawidth;
        }
    }
    tp = SearchSysCache3(
        STATRELATTINH,
        ObjectIdGetDatum(relid),
        Int16GetDatum(attnum),
        BoolGetDatum(false),
    );
    if HeapTupleIsValid(tp) {
        stawidth = (*(GETSTRUCT(tp) as Form_pg_statistic)).stawidth;
        ReleaseSysCache(tp);
        if stawidth > 0 {
            return stawidth;
        }
    }
    0
}

/*
 * get_attstatsslot
 *
 *		Extract the contents of a "slot" of a pg_statistic tuple.
 *		Returns true if requested slot type was found, else false.
 *
 * Unlike other routines in this file, this takes a pointer to an
 * already-looked-up tuple in the pg_statistic cache.  We do this since
 * most callers will want to extract more than one value from the cache
 * entry, and we don't want to repeat the cache lookup unnecessarily.
 * Also, this API allows this routine to be used with statistics tuples
 * that have been provided by a stats hook and didn't really come from
 * pg_statistic.
 *
 * sslot: pointer to output area (typically, a local variable in the caller).
 * statstuple: pg_statistic tuple to be examined.
 * reqkind: STAKIND code for desired statistics slot kind.
 * reqop: STAOP value wanted, or InvalidOid if don't care.
 * flags: bitmask of ATTSTATSSLOT_VALUES and/or ATTSTATSSLOT_NUMBERS.
 *
 * If a matching slot is found, true is returned, and *sslot is filled thus:
 * staop: receives the actual STAOP value.
 * stacoll: receives the actual STACOLL value.
 * valuetype: receives actual datatype of the elements of stavalues.
 * values: receives pointer to an array of the slot's stavalues.
 * nvalues: receives number of stavalues.
 * numbers: receives pointer to an array of the slot's stanumbers (as float4).
 * nnumbers: receives number of stanumbers.
 *
 * valuetype/values/nvalues are InvalidOid/NULL/0 if ATTSTATSSLOT_VALUES
 * wasn't specified.  Likewise, numbers/nnumbers are NULL/0 if
 * ATTSTATSSLOT_NUMBERS wasn't specified.
 *
 * If no matching slot is found, false is returned, and *sslot is zeroed.
 *
 * Note that the current API doesn't allow for searching for a slot with
 * a particular collation.  If we ever actually support recording more than
 * one collation, we'll have to extend the API, but for now simple is good.
 *
 * The data referred to by the fields of sslot is locally palloc'd and
 * is independent of the original pg_statistic tuple.  When the caller
 * is done with it, call free_attstatsslot to release the palloc'd data.
 *
 * If it's desirable to call free_attstatsslot when get_attstatsslot might
 * not have been called, memset'ing sslot to zeroes will allow that.
 *
 * Passing flags=0 can be useful to quickly check if the requested slot type
 * exists.  In this case no arrays are extracted, so free_attstatsslot need
 * not be called.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_attstatsslot(
    sslot: *mut AttStatsSlot,
    statstuple: HeapTuple,
    reqkind: c_int,
    reqop: Oid,
    flags: c_int,
) -> bool {
    pg_func!(get_attstatsslot);
    let stats: Form_pg_statistic = GETSTRUCT(statstuple) as Form_pg_statistic;
    let mut i: c_int;
    let mut val: Datum;
    let mut statarray: *mut ArrayType;
    let arrayelemtype: Oid;
    let narrayelem: c_int;
    let typeTuple: HeapTuple;
    let typeForm: Form_pg_type;

    /* initialize *sslot properly */
    memset(sslot as *mut c_void, 0, size_of::<AttStatsSlot>());

    i = 0;
    while i < STATISTIC_NUM_SLOTS {
        if *(&raw const (*stats).stakind1).offset(i as isize) as c_int == reqkind
            && (reqop == InvalidOid || *(&raw const (*stats).staop1).offset(i as isize) == reqop)
        {
            break;
        }
        i += 1;
    }
    if i >= STATISTIC_NUM_SLOTS {
        return false; /* not there */
    }

    (*sslot).staop = *(&raw const (*stats).staop1).offset(i as isize);
    (*sslot).stacoll = *(&raw const (*stats).stacoll1).offset(i as isize);

    if (flags & ATTSTATSSLOT_VALUES) != 0 {
        val = SysCacheGetAttrNotNull(
            STATRELATTINH,
            statstuple,
            (Anum_pg_statistic_stavalues1 + i) as AttrNumber,
        );

        /*
         * Detoast the array if needed, and in any case make a copy that's
         * under control of this AttStatsSlot.
         */
        statarray = DatumGetArrayTypePCopy(val);

        /*
         * Extract the actual array element type, and pass it back in case the
         * caller needs it.
         */
        arrayelemtype = ARR_ELEMTYPE(statarray);
        (*sslot).valuetype = arrayelemtype;

        /* Need info about element type */
        typeTuple = SearchSysCache1(TYPEOID, ObjectIdGetDatum(arrayelemtype));
        if !HeapTupleIsValid(typeTuple) {
            elog!(ERROR, "cache lookup failed for type %u", arrayelemtype);
        }
        typeForm = GETSTRUCT(typeTuple) as Form_pg_type;

        /* Deconstruct array into Datum elements; NULLs not expected */
        deconstruct_array(
            statarray,
            arrayelemtype,
            (*typeForm).typlen as c_int,
            (*typeForm).typbyval,
            (*typeForm).typalign,
            &raw mut (*sslot).values,
            null_mut(),
            &raw mut (*sslot).nvalues,
        );

        /*
         * If the element type is pass-by-reference, we now have a bunch of
         * Datums that are pointers into the statarray, so we need to keep
         * that until free_attstatsslot.  Otherwise, all the useful info is in
         * sslot->values[], so we can free the array object immediately.
         */
        if !(*typeForm).typbyval {
            (*sslot).values_arr = statarray as *mut c_void;
        } else {
            pfree(statarray as *mut c_void);
        }

        ReleaseSysCache(typeTuple);
    }

    if (flags & ATTSTATSSLOT_NUMBERS) != 0 {
        val = SysCacheGetAttrNotNull(
            STATRELATTINH,
            statstuple,
            (Anum_pg_statistic_stanumbers1 + i) as AttrNumber,
        );

        /*
         * Detoast the array if needed, and in any case make a copy that's
         * under control of this AttStatsSlot.
         */
        statarray = DatumGetArrayTypePCopy(val);

        /*
         * We expect the array to be a 1-D float4 array; verify that. We don't
         * need to use deconstruct_array() since the array data is just going
         * to look like a C array of float4 values.
         */
        narrayelem = *ARR_DIMS(statarray);
        if ARR_NDIM(statarray) != 1
            || narrayelem <= 0
            || ARR_HASNULL(statarray)
            || ARR_ELEMTYPE(statarray) != FLOAT4OID as Oid
        {
            elog!(ERROR, "stanumbers is not a 1-D float4 array");
        }

        /* Give caller a pointer directly into the statarray */
        (*sslot).numbers = ARR_DATA_PTR(statarray) as *mut float4;
        (*sslot).nnumbers = narrayelem;

        /* We'll free the statarray in free_attstatsslot */
        (*sslot).numbers_arr = statarray as *mut c_void;
    }

    true
}

/*
 * free_attstatsslot
 *		Free data allocated by get_attstatsslot
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn free_attstatsslot(sslot: *mut AttStatsSlot) {
    /* The values[] array was separately palloc'd by deconstruct_array */
    if !(*sslot).values.is_null() {
        pfree((*sslot).values as *mut c_void);
    }
    /* The numbers[] array points into numbers_arr, do not pfree it */
    /* Free the detoasted array objects, if any */
    if !(*sslot).values_arr.is_null() {
        pfree((*sslot).values_arr);
    }
    if !(*sslot).numbers_arr.is_null() {
        pfree((*sslot).numbers_arr);
    }
}

/*				---------- PG_NAMESPACE CACHE ----------				 */

/*
 * get_namespace_name
 *		Returns the name of a given namespace
 *
 * Returns a palloc'd copy of the string, or NULL if no such namespace.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_namespace_name(nspid: Oid) -> *mut c_char {
    let tp: HeapTuple;

    tp = SearchSysCache1(NAMESPACEOID, ObjectIdGetDatum(nspid));
    if HeapTupleIsValid(tp) {
        let nsptup: Form_pg_namespace = GETSTRUCT(tp) as Form_pg_namespace;
        let result: *mut c_char;

        result = pstrdup(NameStr(&raw const (*nsptup).nspname));
        ReleaseSysCache(tp);
        result
    } else {
        null_mut()
    }
}

/*
 * get_namespace_name_or_temp
 *		As above, but if it is this backend's temporary namespace, return
 *		"pg_temp" instead.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_namespace_name_or_temp(nspid: Oid) -> *mut c_char {
    if isTempNamespace(nspid) {
        pstrdup(c"pg_temp".as_ptr())
    } else {
        get_namespace_name(nspid)
    }
}

/*
 * get_qualified_objname
 *		Returns a palloc'd string containing the schema-qualified name of the
 *		object for the given namespace ID and object name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_qualified_objname(nspid: Oid, objname: *mut c_char) -> *mut c_char {
    pg_func!(get_qualified_objname);
    let nspname: *mut c_char;
    let result: *mut c_char;

    nspname = get_namespace_name_or_temp(nspid);
    if nspname.is_null() {
        elog!(ERROR, "cache lookup failed for namespace %u", nspid);
    }

    result = quote_qualified_identifier(nspname, objname);

    result
}

/*				---------- PG_RANGE CACHES ----------				 */

/*
 * get_range_subtype
 *		Returns the subtype of a given range type
 *
 * Returns InvalidOid if the type is not a range type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_range_subtype(rangeOid: Oid) -> Oid {
    let tp: HeapTuple;

    tp = SearchSysCache1(RANGETYPE, ObjectIdGetDatum(rangeOid));
    if HeapTupleIsValid(tp) {
        let rngtup: Form_pg_range = GETSTRUCT(tp) as Form_pg_range;
        let result: Oid;

        result = (*rngtup).rngsubtype;
        ReleaseSysCache(tp);
        result
    } else {
        InvalidOid
    }
}

/*
 * get_range_collation
 *		Returns the collation of a given range type
 *
 * Returns InvalidOid if the type is not a range type,
 * or if its subtype is not collatable.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_range_collation(rangeOid: Oid) -> Oid {
    let tp: HeapTuple;

    tp = SearchSysCache1(RANGETYPE, ObjectIdGetDatum(rangeOid));
    if HeapTupleIsValid(tp) {
        let rngtup: Form_pg_range = GETSTRUCT(tp) as Form_pg_range;
        let result: Oid;

        result = (*rngtup).rngcollation;
        ReleaseSysCache(tp);
        result
    } else {
        InvalidOid
    }
}

/*
 * get_range_multirange
 *		Returns the multirange type of a given range type
 *
 * Returns InvalidOid if the type is not a range type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_range_multirange(rangeOid: Oid) -> Oid {
    let tp: HeapTuple;

    tp = SearchSysCache1(RANGETYPE, ObjectIdGetDatum(rangeOid));
    if HeapTupleIsValid(tp) {
        let rngtup: Form_pg_range = GETSTRUCT(tp) as Form_pg_range;
        let result: Oid;

        result = (*rngtup).rngmultitypid;
        ReleaseSysCache(tp);
        result
    } else {
        InvalidOid
    }
}

/*
 * get_multirange_range
 *		Returns the range type of a given multirange
 *
 * Returns InvalidOid if the type is not a multirange.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_multirange_range(multirangeOid: Oid) -> Oid {
    let tp: HeapTuple;

    tp = SearchSysCache1(RANGEMULTIRANGE, ObjectIdGetDatum(multirangeOid));
    if HeapTupleIsValid(tp) {
        let rngtup: Form_pg_range = GETSTRUCT(tp) as Form_pg_range;
        let result: Oid;

        result = (*rngtup).rngtypid;
        ReleaseSysCache(tp);
        result
    } else {
        InvalidOid
    }
}

/*				---------- PG_INDEX CACHE ----------				 */

/*
 * get_index_column_opclass
 *
 *		Given the index OID and column number,
 *		return opclass of the index column
 *			or InvalidOid if the index was not found
 *				or column is non-key one.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_index_column_opclass(index_oid: Oid, attno: c_int) -> Oid {
    let tuple: HeapTuple;
    let rd_index: Form_pg_index;
    let datum: Datum;
    let indclass: *mut oidvector;
    let opclass: Oid;

    /* First we need to know the column's opclass. */

    tuple = SearchSysCache1(INDEXRELID, ObjectIdGetDatum(index_oid));
    if !HeapTupleIsValid(tuple) {
        return InvalidOid;
    }

    rd_index = GETSTRUCT(tuple) as Form_pg_index;

    /* caller is supposed to guarantee this */
    Assert!(attno > 0 && attno <= (*rd_index).indnatts as c_int);

    /* Non-key attributes don't have an opclass */
    if attno > (*rd_index).indnkeyatts as c_int {
        ReleaseSysCache(tuple);
        return InvalidOid;
    }

    datum = SysCacheGetAttrNotNull(INDEXRELID, tuple, Anum_pg_index_indclass as AttrNumber);
    indclass = DatumGetPointer(datum) as *mut oidvector;

    Assert!(attno <= (*indclass).dim1);
    opclass = *(&raw const (*indclass).values)
        .cast::<Oid>()
        .offset((attno - 1) as isize);

    ReleaseSysCache(tuple);

    opclass
}

/*
 * get_index_isreplident
 *
 *		Given the index OID, return pg_index.indisreplident.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_index_isreplident(index_oid: Oid) -> bool {
    let tuple: HeapTuple;
    let rd_index: Form_pg_index;
    let result: bool;

    tuple = SearchSysCache1(INDEXRELID, ObjectIdGetDatum(index_oid));
    if !HeapTupleIsValid(tuple) {
        return false;
    }

    rd_index = GETSTRUCT(tuple) as Form_pg_index;
    result = (*rd_index).indisreplident;
    ReleaseSysCache(tuple);

    result
}

/*
 * get_index_isvalid
 *
 *		Given the index OID, return pg_index.indisvalid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_index_isvalid(index_oid: Oid) -> bool {
    pg_func!(get_index_isvalid);
    let isvalid: bool;
    let tuple: HeapTuple;
    let rd_index: Form_pg_index;

    tuple = SearchSysCache1(INDEXRELID, ObjectIdGetDatum(index_oid));
    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "cache lookup failed for index %u", index_oid);
    }

    rd_index = GETSTRUCT(tuple) as Form_pg_index;
    isvalid = (*rd_index).indisvalid;
    ReleaseSysCache(tuple);

    isvalid
}

/*
 * get_index_isclustered
 *
 *		Given the index OID, return pg_index.indisclustered.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_index_isclustered(index_oid: Oid) -> bool {
    pg_func!(get_index_isclustered);
    let isclustered: bool;
    let tuple: HeapTuple;
    let rd_index: Form_pg_index;

    tuple = SearchSysCache1(INDEXRELID, ObjectIdGetDatum(index_oid));
    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "cache lookup failed for index %u", index_oid);
    }

    rd_index = GETSTRUCT(tuple) as Form_pg_index;
    isclustered = (*rd_index).indisclustered;
    ReleaseSysCache(tuple);

    isclustered
}

/*
 * get_publication_oid - given a publication name, look up the OID
 *
 * If missing_ok is false, throw an error if name not found.  If true, just
 * return InvalidOid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_publication_oid(pubname: *const c_char, missing_ok: bool) -> Oid {
    pg_func!(get_publication_oid);
    let oid: Oid;

    oid = GetSysCacheOid1(
        PUBLICATIONNAME,
        Anum_pg_publication_oid as AttrNumber,
        CStringGetDatum(pubname),
    );
    if !OidIsValid(oid) && !missing_ok {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("publication \"%s\" does not exist", pubname)
        );
    }
    oid
}

/*
 * get_publication_name - given a publication Oid, look up the name
 *
 * If missing_ok is false, throw an error if name not found.  If true, just
 * return NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_publication_name(pubid: Oid, missing_ok: bool) -> *mut c_char {
    pg_func!(get_publication_name);
    let tup: HeapTuple;
    let pubname: *mut c_char;
    let pubform: Form_pg_publication;

    tup = SearchSysCache1(PUBLICATIONOID, ObjectIdGetDatum(pubid));

    if !HeapTupleIsValid(tup) {
        if !missing_ok {
            elog!(ERROR, "cache lookup failed for publication %u", pubid);
        }
        return null_mut();
    }

    pubform = GETSTRUCT(tup) as Form_pg_publication;
    pubname = pstrdup(NameStr(&raw const (*pubform).pubname));

    ReleaseSysCache(tup);

    pubname
}

/*
 * get_subscription_oid - given a subscription name, look up the OID
 *
 * If missing_ok is false, throw an error if name not found.  If true, just
 * return InvalidOid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_subscription_oid(subname: *const c_char, missing_ok: bool) -> Oid {
    pg_func!(get_subscription_oid);
    let oid: Oid;

    oid = GetSysCacheOid2(
        SUBSCRIPTIONNAME,
        Anum_pg_subscription_oid as AttrNumber,
        ObjectIdGetDatum(MyDatabaseId),
        CStringGetDatum(subname),
    );
    if !OidIsValid(oid) && !missing_ok {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("subscription \"%s\" does not exist", subname)
        );
    }
    oid
}

/*
 * get_subscription_name - given a subscription OID, look up the name
 *
 * If missing_ok is false, throw an error if name not found.  If true, just
 * return NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_subscription_name(subid: Oid, missing_ok: bool) -> *mut c_char {
    pg_func!(get_subscription_name);
    let tup: HeapTuple;
    let subname: *mut c_char;
    let subform: Form_pg_subscription;

    tup = SearchSysCache1(SUBSCRIPTIONOID, ObjectIdGetDatum(subid));

    if !HeapTupleIsValid(tup) {
        if !missing_ok {
            elog!(ERROR, "cache lookup failed for subscription %u", subid);
        }
        return null_mut();
    }

    subform = GETSTRUCT(tup) as Form_pg_subscription;
    subname = pstrdup(NameStr(&raw const (*subform).subname));

    ReleaseSysCache(tup);

    subname
}
