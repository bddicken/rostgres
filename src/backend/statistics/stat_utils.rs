/*-------------------------------------------------------------------------
 * stat_utils.rs
 *
 *	  PostgreSQL statistics manipulation utilities.
 *
 * Code supporting the direct manipulation of statistics.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *       src/backend/statistics/stat_utils.rs
 *
 * Ported from stat_utils.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(stats_check_required_arg(_, _, _));
pg_check_decl!(stats_check_arg_array(_, _, _));
pg_check_decl!(stats_check_arg_pair(_, _, _, _));
pg_check_decl!(RangeVarCallbackForStats(_, _, _, _));
pg_check_decl!(stats_fill_fcinfo_from_arg_pairs(_, _, _));
pg_check_decl!(statatt_get_type(_, _, _, _, _, _, _, _));
pg_check_decl!(statatt_get_elem_type(_, _, _));
pg_check_decl!(statatt_get_range_type(_, _));
pg_check_decl!(statatt_build_stavalues(_, _, _, _, _, _, _));
pg_check_decl!(statatt_set_slot(_, _, _, _, _, _, _, _, _, _));
pg_check_decl!(statatt_init_empty_tuple(_, _, _, _, _, _));

/* Default values assigned to new pg_statistic tuples. */
/// `#define DEFAULT_STATATT_NULL_FRAC Float4GetDatum(0.0)` /* stanullfrac */
#[inline(always)]
fn DEFAULT_STATATT_NULL_FRAC() -> Datum {
    Float4GetDatum(0.0 as float4)
}
/// `#define DEFAULT_STATATT_AVG_WIDTH Int32GetDatum(0)` /* stawidth, same as
/// unknown */
#[inline(always)]
fn DEFAULT_STATATT_AVG_WIDTH() -> Datum {
    Int32GetDatum(0)
}
/// `#define DEFAULT_STATATT_N_DISTINCT Float4GetDatum(0.0)` /* stadistinct, same
/// as unknown */
#[inline(always)]
fn DEFAULT_STATATT_N_DISTINCT() -> Datum {
    Float4GetDatum(0.0 as float4)
}

/* Address of fcinfo->args[n]. */
#[inline(always)]
unsafe fn fcinfo_arg(fcinfo: FunctionCallInfo, n: usize) -> *mut NullableDatum {
    (&raw mut (*fcinfo).args).cast::<NullableDatum>().add(n)
}

/// `arginfo[argnum].argname`
#[inline(always)]
unsafe fn argname_of(arginfo: *mut StatsArgInfo, argnum: c_int) -> *const c_char {
    (*arginfo.offset(argnum as isize)).argname
}

/*
 * Ensure that a given argument is not null.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn stats_check_required_arg(
    fcinfo: FunctionCallInfo,
    arginfo: *mut StatsArgInfo,
    argnum: c_int,
) {
    pg_func!(stats_check_required_arg);
    if PG_ARGISNULL(fcinfo, argnum as usize) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "argument \"%s\" must not be null",
                argname_of(arginfo, argnum)
            )
        );
    }
}

/*
 * Check that argument is either NULL or a one dimensional array with no
 * NULLs.
 *
 * If a problem is found, emit a WARNING, and return false. Otherwise return
 * true.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn stats_check_arg_array(
    fcinfo: FunctionCallInfo,
    arginfo: *mut StatsArgInfo,
    argnum: c_int,
) -> bool {
    pg_func!(stats_check_arg_array);
    let arr: *mut ArrayType;

    if PG_ARGISNULL(fcinfo, argnum as usize) {
        return true;
    }

    arr = DatumGetArrayTypeP(PG_GETARG_DATUM(fcinfo, argnum as usize));

    if ARR_NDIM(arr) != 1 {
        ereport!(
            WARNING,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "argument \"%s\" must be a non-empty one-dimensional array",
                argname_of(arginfo, argnum)
            )
        );
        return false;
    }

    if array_contains_nulls(arr) {
        ereport!(
            WARNING,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "argument \"%s\" array must not contain null values",
                argname_of(arginfo, argnum)
            )
        );
        return false;
    }

    true
}

/*
 * Enforce parameter pairs that must be specified together (or not at all) for
 * a particular stakind, such as most_common_vals and most_common_freqs for
 * STATISTIC_KIND_MCV.
 *
 * If a problem is found, emit a WARNING, and return false. Otherwise return
 * true.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn stats_check_arg_pair(
    fcinfo: FunctionCallInfo,
    arginfo: *mut StatsArgInfo,
    argnum1: c_int,
    argnum2: c_int,
) -> bool {
    pg_func!(stats_check_arg_pair);
    if PG_ARGISNULL(fcinfo, argnum1 as usize) && PG_ARGISNULL(fcinfo, argnum2 as usize) {
        return true;
    }

    if PG_ARGISNULL(fcinfo, argnum1 as usize) || PG_ARGISNULL(fcinfo, argnum2 as usize) {
        let nullarg: c_int = if PG_ARGISNULL(fcinfo, argnum1 as usize) {
            argnum1
        } else {
            argnum2
        };
        let otherarg: c_int = if PG_ARGISNULL(fcinfo, argnum1 as usize) {
            argnum2
        } else {
            argnum1
        };

        ereport!(
            WARNING,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "argument \"%s\" must be specified when argument \"%s\" is specified",
                argname_of(arginfo, nullarg),
                argname_of(arginfo, otherarg)
            )
        );

        return false;
    }

    true
}

/*
 * A role has privileges to set statistics on the relation if any of the
 * following are true:
 *   - the role owns the current database and the relation is not shared
 *   - the role has the MAINTAIN privilege on the relation
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RangeVarCallbackForStats(
    relation: *const RangeVar,
    relId: Oid,
    oldRelId: Oid,
    arg: *mut c_void,
) {
    pg_func!(RangeVarCallbackForStats);
    let locked_oid: *mut Oid = arg as *mut Oid;
    let mut table_oid: Oid = relId;
    let tuple: HeapTuple;
    let form: Form_pg_class;
    let relkind: c_char;

    /*
     * If we previously locked some other index's heap, and the name we're
     * looking up no longer refers to that relation, release the now-useless
     * lock.
     */
    if relId != oldRelId && OidIsValid(*locked_oid) {
        UnlockRelationOid(*locked_oid, ShareUpdateExclusiveLock);
        *locked_oid = InvalidOid;
    }

    /* If the relation does not exist, there's nothing more to do. */
    if !OidIsValid(relId) {
        return;
    }

    /* If the relation does exist, check whether it's an index. */
    relkind = get_rel_relkind(relId);
    if relkind == RELKIND_INDEX as c_char || relkind == RELKIND_PARTITIONED_INDEX as c_char {
        table_oid = IndexGetRelation(relId, false);
    }

    /*
     * If retrying yields the same OID, there are a couple of extremely
     * unlikely scenarios we need to handle.
     */
    if relId == oldRelId {
        /*
         * If a previous lookup found an index, but the current lookup did
         * not, the index was dropped and the OID was reused for something
         * else between lookups.  In theory, we could simply drop our lock on
         * the index's parent table and proceed, but in the interest of
         * avoiding complexity, we just error.
         */
        if table_oid == relId && OidIsValid(*locked_oid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!("index \"%s\" was concurrently dropped", (*relation).relname)
            );
        }

        /*
         * If the current lookup found an index but a previous lookup either
         * did not find an index or found one with a different parent
         * relation, the relation was dropped and the OID was reused for an
         * index between lookups.  RangeVarGetRelidExtended() will have
         * already locked the index at this point, so we can't just lock the
         * newly discovered parent table OID without risking deadlock.  As
         * above, we just error in this case.
         */
        if table_oid != relId && table_oid != *locked_oid {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!("index \"%s\" was concurrently created", (*relation).relname)
            );
        }
    }

    tuple = SearchSysCache1(RELOID, ObjectIdGetDatum(table_oid));
    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "cache lookup failed for OID %u", table_oid);
    }
    form = GETSTRUCT(tuple) as Form_pg_class;

    /* the relkinds that can be used with ANALYZE */
    match (*form).relkind as u8 {
        RELKIND_RELATION | RELKIND_MATVIEW | RELKIND_FOREIGN_TABLE | RELKIND_PARTITIONED_TABLE => {}
        _ => {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!(
                    "cannot modify statistics for relation \"%s\"",
                    NameStr(&raw const (*form).relname)
                ),
                errdetail_relkind_not_supported((*form).relkind)
            );
        }
    }

    if (*form).relisshared {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot modify statistics for shared relation")
        );
    }

    /* Check permissions */
    if !object_ownercheck(DatabaseRelationId as Oid, MyDatabaseId, GetUserId()) {
        let aclresult: AclResult =
            pg_class_aclcheck(table_oid, GetUserId(), ACL_MAINTAIN as AclMode);

        if aclresult != ACLCHECK_OK {
            aclcheck_error(
                aclresult,
                get_relkind_objtype((*form).relkind),
                NameStr(&raw const (*form).relname),
            );
        }
    }

    ReleaseSysCache(tuple);

    /* Lock heap before index to avoid deadlock. */
    if relId != oldRelId && table_oid != relId {
        LockRelationOid(table_oid, ShareUpdateExclusiveLock);
        *locked_oid = table_oid;
    }
}

/*
 * Find the argument number for the given argument name, returning -1 if not
 * found.
 */
unsafe fn get_arg_by_name(argname: *const c_char, arginfo: *mut StatsArgInfo) -> c_int {
    pg_func!(get_arg_by_name);
    let mut argnum: c_int;

    argnum = 0;
    while !argname_of(arginfo, argnum).is_null() {
        if pg_strcasecmp(argname, argname_of(arginfo, argnum)) == 0 {
            return argnum;
        }
        argnum += 1;
    }

    ereport!(
        WARNING,
        errmsg!("unrecognized argument name: \"%s\"", argname)
    );

    -1
}

/*
 * Ensure that a given argument matched the expected type.
 */
unsafe fn stats_check_arg_type(argname: *const c_char, argtype: Oid, expectedtype: Oid) -> bool {
    pg_func!(stats_check_arg_type);
    if argtype != expectedtype {
        ereport!(
            WARNING,
            errmsg!(
                "argument \"%s\" has type %s, expected type %s",
                argname,
                format_type_be(argtype),
                format_type_be(expectedtype)
            )
        );
        return false;
    }

    true
}

/*
 * Check if attribute of an index is an expression, then retrieve the
 * expression if is it the case.
 *
 * If the attnum specified is known to be an expression, then we must
 * walk the list attributes up to the specified attnum to get the right
 * expression.
 */
unsafe fn statatt_get_index_expr(rel: Relation, attnum: c_int) -> *mut Node {
    pg_func!(statatt_get_index_expr);
    let index_exprs: *mut List;
    let mut indexpr_item: *mut ListCell;

    /* relation is not an index */
    if (*(*rel).rd_rel).relkind != RELKIND_INDEX as c_char
        && (*(*rel).rd_rel).relkind != RELKIND_PARTITIONED_INDEX as c_char
    {
        return null_mut();
    }

    index_exprs = RelationGetIndexExpressions(rel);

    /* index has no expressions to give */
    if index_exprs == NIL {
        return null_mut();
    }

    /*
     * The index's attnum points directly to a relation attnum, hence it is
     * not an expression attribute.
     */
    if *(&raw const (*(*rel).rd_index).indkey.values)
        .cast::<int16>()
        .offset((attnum - 1) as isize)
        != 0
    {
        return null_mut();
    }

    indexpr_item = list_head((*rel).rd_indexprs);

    let mut i: c_int = 0;
    while i < attnum - 1 {
        if *(&raw const (*(*rel).rd_index).indkey.values)
            .cast::<int16>()
            .offset(i as isize)
            == 0
        {
            indexpr_item = lnext((*rel).rd_indexprs, indexpr_item);
        }
        i += 1;
    }

    if indexpr_item.is_null() {
        /* shouldn't happen */
        elog!(ERROR, "too few entries in indexprs list");
    }

    *lfirst(indexpr_item) as *mut Node
}

/*
 * Translate variadic argument pairs from 'pairs_fcinfo' into a
 * 'positional_fcinfo' appropriate for calling relation_statistics_update() or
 * attribute_statistics_update() with positional arguments.
 *
 * Caller should have already initialized positional_fcinfo with a size
 * appropriate for calling the intended positional function, and arginfo
 * should also match the intended positional function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn stats_fill_fcinfo_from_arg_pairs(
    pairs_fcinfo: FunctionCallInfo,
    positional_fcinfo: FunctionCallInfo,
    arginfo: *mut StatsArgInfo,
) -> bool {
    pg_func!(stats_fill_fcinfo_from_arg_pairs);
    let mut args: *mut Datum = null_mut();
    let mut argnulls: *mut bool = null_mut();
    let mut types: *mut Oid = null_mut();
    let nargs: c_int;
    let mut result: bool = true;

    /* clear positional args */
    let mut i: c_int = 0;
    while !argname_of(arginfo, i).is_null() {
        (*fcinfo_arg(positional_fcinfo, i as usize)).value = 0 as Datum;
        (*fcinfo_arg(positional_fcinfo, i as usize)).isnull = true;
        i += 1;
    }

    nargs = extract_variadic_args(
        pairs_fcinfo,
        0,
        true,
        &raw mut args,
        &raw mut types,
        &raw mut argnulls,
    );

    if nargs % 2 != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("variadic arguments must be name/value pairs"),
            errhint!(
                "Provide an even number of variadic arguments that can be divided into pairs."
            )
        );
    }

    /*
     * For each argument name/value pair, find corresponding positional
     * argument for the argument name, and assign the argument value to
     * positional_fcinfo.
     */
    let mut i: c_int = 0;
    while i < nargs {
        let argnum: c_int;
        let argname: *mut c_char;

        if *argnulls.offset(i as isize) {
            ereport!(
                ERROR,
                errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
                errmsg!("name at variadic position %d is null", i + 1)
            );
        }

        if *types.offset(i as isize) != TEXTOID as Oid {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "name at variadic position %d has type %s, expected type %s",
                    i + 1,
                    format_type_be(*types.offset(i as isize)),
                    format_type_be(TEXTOID as Oid)
                )
            );
        }

        if *argnulls.offset((i + 1) as isize) {
            i += 2;
            continue;
        }

        argname = TextDatumGetCString(*args.offset(i as isize));

        /*
         * The 'version' argument is a special case, not handled by arginfo
         * because it's not a valid positional argument.
         *
         * For now, 'version' is accepted but ignored. In the future it can be
         * used to interpret older statistics properly.
         */
        if pg_strcasecmp(argname, c"version".as_ptr()) == 0 {
            i += 2;
            continue;
        }

        argnum = get_arg_by_name(argname, arginfo);

        if argnum < 0
            || !stats_check_arg_type(
                argname,
                *types.offset((i + 1) as isize),
                (*arginfo.offset(argnum as isize)).argtype,
            )
        {
            result = false;
            i += 2;
            continue;
        }

        (*fcinfo_arg(positional_fcinfo, argnum as usize)).value = *args.offset((i + 1) as isize);
        (*fcinfo_arg(positional_fcinfo, argnum as usize)).isnull = false;
        i += 2;
    }

    result
}

/*
 * Derive type information from a relation attribute.
 *
 * This is needed for setting most slot statistics for all data types.
 *
 * This duplicates the logic in examine_attribute() but it will not skip the
 * attribute if the attstattarget is 0.
 *
 * *atttypid and *atttypmod describe the type as declared.  *basetypcache is
 * the cache entry of the base type behind any domain.
 *
 * This information, retrieved from pg_attribute and pg_type with some
 * specific handling for index expressions, is a prerequisite to calling
 * any of the other statatt_*() functions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn statatt_get_type(
    reloid: Oid,
    attnum: AttrNumber,
    atttypid: *mut Oid,
    atttypmod: *mut int32,
    basetypcache: *mut *mut TypeCacheEntry,
    atttypcoll: *mut Oid,
    eq_opr: *mut Oid,
    lt_opr: *mut Oid,
) {
    pg_func!(statatt_get_type);
    let rel: Relation = relation_open(reloid, AccessShareLock);
    let attr: Form_pg_attribute;
    let atup: HeapTuple;
    let expr: *mut Node;

    atup = SearchSysCache2(ATTNUM, ObjectIdGetDatum(reloid), Int16GetDatum(attnum));

    /* Attribute not found */
    if !HeapTupleIsValid(atup) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_COLUMN),
            errmsg!(
                "column %d of relation \"%s\" does not exist",
                attnum as c_int,
                RelationGetRelationName(rel)
            )
        );
    }

    attr = GETSTRUCT(atup) as Form_pg_attribute;

    if (*attr).attisdropped {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_COLUMN),
            errmsg!(
                "column %d of relation \"%s\" does not exist",
                attnum as c_int,
                RelationGetRelationName(rel)
            )
        );
    }

    expr = statatt_get_index_expr(rel, (*attr).attnum as c_int);

    /*
     * When analyzing an expression index, believe the expression tree's type
     * not the column datatype --- the latter might be the opckeytype storage
     * type of the opclass, which is not interesting for our purposes.  This
     * mimics the behavior of examine_attribute().
     */
    if expr.is_null() {
        *atttypid = (*attr).atttypid;
        *atttypmod = (*attr).atttypmod;
        *atttypcoll = (*attr).attcollation;
    } else {
        *atttypid = exprType(expr);
        *atttypmod = exprTypmod(expr);

        if OidIsValid((*attr).attcollation) {
            *atttypcoll = (*attr).attcollation;
        } else {
            *atttypcoll = exprCollation(expr);
        }
    }
    ReleaseSysCache(atup);

    /* finds the right operators even if atttypid is a domain */
    *basetypcache = lookup_type_cache(
        *atttypid,
        TYPECACHE_LT_OPR | TYPECACHE_EQ_OPR | TYPECACHE_DOMAIN_BASE_INFO,
    );
    if OidIsValid((**basetypcache).domainBaseType) {
        *basetypcache = lookup_type_cache(
            (**basetypcache).domainBaseType,
            TYPECACHE_LT_OPR | TYPECACHE_EQ_OPR,
        );
    }

    *eq_opr = (**basetypcache).eq_opr;
    *lt_opr = (**basetypcache).lt_opr;

    /*
     * Special case: collation for tsvector is DEFAULT_COLLATION_OID. See
     * compute_tsvector_stats().
     */
    if (**basetypcache).type_id == TSVECTOROID as Oid {
        *atttypcoll = DEFAULT_COLLATION_OID as Oid;
    }

    relation_close(rel, NoLock);
}

/*
 * Derive element type information from the base type of an attribute.  This
 * information is needed when the given type is one that contains elements of
 * other types.
 *
 * The type cache entry should be derived from a previous call to
 * statatt_get_type().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn statatt_get_elem_type(
    basetypcache: *mut TypeCacheEntry,
    elemtypid: *mut Oid,
    elem_eq_opr: *mut Oid,
) -> bool {
    let elemtypcache: *mut TypeCacheEntry;

    if (*basetypcache).type_id == TSVECTOROID as Oid {
        /*
         * Special case: element type for tsvector is text. See
         * compute_tsvector_stats().
         */
        *elemtypid = TEXTOID as Oid;
    } else {
        /* find the underlying element type */
        *elemtypid = get_element_type((*basetypcache).type_id);
    }

    if !OidIsValid(*elemtypid) {
        return false;
    }

    /* finds the right operator even if elemtypid is a domain */
    elemtypcache = lookup_type_cache(*elemtypid, TYPECACHE_EQ_OPR);
    if !OidIsValid((*elemtypcache).eq_opr) {
        return false;
    }

    *elem_eq_opr = (*elemtypcache).eq_opr;

    true
}

/*
 * Derive the range type to use from the attribute type, returning false if
 * the attribute cannot have range statistics at all.
 *
 * For a multirange type, we step down to its range type, because
 * compute_range_stats() stores range bounds even when analyzing a multirange
 * column (see also range_typanalyze() and multirange_typanalyze()).
 *
 * The type cache entry should be derived from a previous call to
 * statatt_get_type(), so that any domain has already been looked through.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn statatt_get_range_type(
    basetypcache: *mut TypeCacheEntry,
    rangetypid: *mut Oid,
) -> bool {
    if (*basetypcache).typtype == TYPTYPE_MULTIRANGE as c_char {
        *rangetypid = get_multirange_range((*basetypcache).type_id);
    } else if (*basetypcache).typtype == TYPTYPE_RANGE as c_char {
        *rangetypid = (*basetypcache).type_id;
    } else {
        *rangetypid = InvalidOid;
        return false;
    }

    true
}

/*
 * Build an array with element type typid from a text datum, used as
 * value of an attribute in a tuple to-be-inserted into pg_statistic.
 *
 * The typid and typmod should be derived from a previous call to
 * statatt_get_type().
 *
 * If an error is encountered, capture it and throw a WARNING, with "ok" set
 * to false.  If the resulting array contains NULLs, raise a WARNING and
 * set "ok" to false.  When the operation succeeds, set "ok" to true.
 *
 * The array must be one-dimensional.  If "allow_empty" is true, an empty
 * array is also accepted.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn statatt_build_stavalues(
    staname: *const c_char,
    array_in: *mut FmgrInfo,
    d: Datum,
    typid: Oid,
    typmod: int32,
    allow_empty: bool,
    ok: *mut bool,
) -> Datum {
    pg_func!(statatt_build_stavalues);
    let ndim: c_int;

    let s: *mut c_char;
    let mut result: Datum = 0;
    /* {T_ErrorSaveContext}: the other members are zero-initialized */
    let mut escontext: ErrorSaveContext = ErrorSaveContext {
        type_: T_ErrorSaveContext,
        error_occurred: false,
        details_wanted: false,
        error_data: null_mut(),
    };

    escontext.details_wanted = true;

    s = TextDatumGetCString(d);

    if !InputFunctionCallSafe(
        array_in,
        s,
        typid,
        typmod,
        &raw mut escontext as *mut Node,
        &raw mut result,
    ) {
        pfree(s as *mut c_void);
        (*escontext.error_data).elevel = WARNING;
        ThrowErrorData(escontext.error_data);
        *ok = false;
        return 0 as Datum;
    }

    pfree(s as *mut c_void);

    ndim = ARR_NDIM(DatumGetArrayTypeP(result));
    if ndim != 1 && !(allow_empty && ndim == 0) {
        if allow_empty {
            ereport!(
                WARNING,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("\"%s\" must be an empty or one-dimensional array", staname)
            );
        } else {
            ereport!(
                WARNING,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("\"%s\" must be a one-dimensional array", staname)
            );
        }
        *ok = false;
        return 0 as Datum;
    }

    if array_contains_nulls(DatumGetArrayTypeP(result)) {
        ereport!(
            WARNING,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("\"%s\" array must not contain null values", staname)
        );
        *ok = false;
        return 0 as Datum;
    }

    *ok = true;

    result
}

/*
 * Find and update the slot of a stakind, or use the first empty slot.
 *
 * Core statistics types expect the stakind value to be one of the
 * STATISTIC_KIND_* constants defined in pg_statistic.h, but types defined
 * by extensions are not restricted to those values.
 *
 * In the case of core statistics, the required staop is determined by the
 * stakind given and will either be a hardcoded oid, or the eq/lt operator
 * derived from statatt_get_type().  Likewise, types defined by extensions
 * have no such restriction.
 *
 * The stacoll value should be either the atttypcoll derived from
 * statatt_get_type(), or a hardcoded value required by that particular
 * stakind.
 *
 * The value/null pairs for stanumbers and stavalues should be calculated
 * based on the stakind, using statatt_build_stavalues() or constructed arrays.
 */
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn statatt_set_slot(
    values: *mut Datum,
    nulls: *mut bool,
    replaces: *mut bool,
    stakind: int16,
    staop: Oid,
    stacoll: Oid,
    stanumbers: Datum,
    stanumbers_isnull: bool,
    stavalues: Datum,
    stavalues_isnull: bool,
) {
    pg_func!(statatt_set_slot);
    let mut slotidx: c_int;
    let mut first_empty: c_int = -1;
    let mut stakind_attnum: AttrNumber;
    let staop_attnum: AttrNumber;
    let stacoll_attnum: AttrNumber;

    /* find existing slot with given stakind */
    slotidx = 0;
    while slotidx < STATISTIC_NUM_SLOTS {
        stakind_attnum = (Anum_pg_statistic_stakind1 - 1 + slotidx) as AttrNumber;

        if first_empty < 0 && DatumGetInt16(*values.offset(stakind_attnum as isize)) == 0 {
            first_empty = slotidx;
        }
        if DatumGetInt16(*values.offset(stakind_attnum as isize)) == stakind {
            break;
        }
        slotidx += 1;
    }

    if slotidx >= STATISTIC_NUM_SLOTS && first_empty >= 0 {
        slotidx = first_empty;
    }

    if slotidx >= STATISTIC_NUM_SLOTS {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "maximum number of statistics slots exceeded: %d",
                slotidx + 1
            )
        );
    }

    stakind_attnum = (Anum_pg_statistic_stakind1 - 1 + slotidx) as AttrNumber;
    staop_attnum = (Anum_pg_statistic_staop1 - 1 + slotidx) as AttrNumber;
    stacoll_attnum = (Anum_pg_statistic_stacoll1 - 1 + slotidx) as AttrNumber;

    if DatumGetInt16(*values.offset(stakind_attnum as isize)) != stakind {
        *values.offset(stakind_attnum as isize) = Int16GetDatum(stakind);
        *replaces.offset(stakind_attnum as isize) = true;
    }
    if DatumGetObjectId(*values.offset(staop_attnum as isize)) != staop {
        *values.offset(staop_attnum as isize) = ObjectIdGetDatum(staop);
        *replaces.offset(staop_attnum as isize) = true;
    }
    if DatumGetObjectId(*values.offset(stacoll_attnum as isize)) != stacoll {
        *values.offset(stacoll_attnum as isize) = ObjectIdGetDatum(stacoll);
        *replaces.offset(stacoll_attnum as isize) = true;
    }
    if !stanumbers_isnull {
        *values.offset((Anum_pg_statistic_stanumbers1 - 1 + slotidx) as isize) = stanumbers;
        *nulls.offset((Anum_pg_statistic_stanumbers1 - 1 + slotidx) as isize) = false;
        *replaces.offset((Anum_pg_statistic_stanumbers1 - 1 + slotidx) as isize) = true;
    }
    if !stavalues_isnull {
        *values.offset((Anum_pg_statistic_stavalues1 - 1 + slotidx) as isize) = stavalues;
        *nulls.offset((Anum_pg_statistic_stavalues1 - 1 + slotidx) as isize) = false;
        *replaces.offset((Anum_pg_statistic_stavalues1 - 1 + slotidx) as isize) = true;
    }
}

/*
 * Initialize values and nulls for a new pg_statistic tuple.
 *
 * The caller is responsible for allocating the arrays where the results are
 * stored, which should be of size Natts_pg_statistic.
 *
 * When using this routine for a tuple inserted into pg_statistic, reloid,
 * attnum and inherited flags should all be set.
 *
 * When using this routine for a tuple that is an element of a stxdexpr
 * array inserted into pg_statistic_ext_data, reloid, attnum and inherited
 * should be respectively set to InvalidOid, InvalidAttrNumber and false.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn statatt_init_empty_tuple(
    reloid: Oid,
    attnum: int16,
    inherited: bool,
    values: *mut Datum,
    nulls: *mut bool,
    replaces: *mut bool,
) {
    memset(
        nulls as *mut c_void,
        true as c_int,
        size_of::<bool>().wrapping_mul(Natts_pg_statistic as usize),
    );
    memset(
        replaces as *mut c_void,
        true as c_int,
        size_of::<bool>().wrapping_mul(Natts_pg_statistic as usize),
    );

    /* This must initialize non-NULL attributes */
    *values.offset((Anum_pg_statistic_starelid - 1) as isize) = ObjectIdGetDatum(reloid);
    *nulls.offset((Anum_pg_statistic_starelid - 1) as isize) = false;
    *values.offset((Anum_pg_statistic_staattnum - 1) as isize) = Int16GetDatum(attnum);
    *nulls.offset((Anum_pg_statistic_staattnum - 1) as isize) = false;
    *values.offset((Anum_pg_statistic_stainherit - 1) as isize) = BoolGetDatum(inherited);
    *nulls.offset((Anum_pg_statistic_stainherit - 1) as isize) = false;

    *values.offset((Anum_pg_statistic_stanullfrac - 1) as isize) = DEFAULT_STATATT_NULL_FRAC();
    *nulls.offset((Anum_pg_statistic_stanullfrac - 1) as isize) = false;
    *values.offset((Anum_pg_statistic_stawidth - 1) as isize) = DEFAULT_STATATT_AVG_WIDTH();
    *nulls.offset((Anum_pg_statistic_stawidth - 1) as isize) = false;
    *values.offset((Anum_pg_statistic_stadistinct - 1) as isize) = DEFAULT_STATATT_N_DISTINCT();
    *nulls.offset((Anum_pg_statistic_stadistinct - 1) as isize) = false;

    /* initialize stakind, staop, and stacoll slots */
    let mut slotnum: c_int = 0;
    while slotnum < STATISTIC_NUM_SLOTS {
        *values.offset((Anum_pg_statistic_stakind1 + slotnum - 1) as isize) = 0 as Datum;
        *nulls.offset((Anum_pg_statistic_stakind1 + slotnum - 1) as isize) = false;
        *values.offset((Anum_pg_statistic_staop1 + slotnum - 1) as isize) =
            ObjectIdGetDatum(InvalidOid);
        *nulls.offset((Anum_pg_statistic_staop1 + slotnum - 1) as isize) = false;
        *values.offset((Anum_pg_statistic_stacoll1 + slotnum - 1) as isize) =
            ObjectIdGetDatum(InvalidOid);
        *nulls.offset((Anum_pg_statistic_stacoll1 + slotnum - 1) as isize) = false;
        slotnum += 1;
    }
}
