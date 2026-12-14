/*-------------------------------------------------------------------------
 *
 * parse_oper.rs
 *		handle operator things for parser
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/parser/parse_oper.rs
 *
 * Ported from parse_oper.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(LookupOperName(_, _, _, _, _, _));
pg_check_decl!(LookupOperWithArgs(_, _));
pg_check_decl!(get_sort_group_operators(_, _, _, _, _, _, _, _));
pg_check_decl!(oprid(_));
pg_check_decl!(oprfuncid(_));
pg_check_decl!(oper(_, _, _, _, _, _));
pg_check_decl!(compatible_oper(_, _, _, _, _, _));
pg_check_decl!(compatible_oper_opid(_, _, _, _));
pg_check_decl!(left_oper(_, _, _, _, _));
pg_check_decl!(op_signature_string(_, _, _));
pg_check_decl!(make_op(_, _, _, _, _, _));
pg_check_decl!(make_scalar_array_op(_, _, _, _, _, _));

/*
 * The lookup key for the operator lookaside hash table.  Unused bits must be
 * zeroes to ensure hashing works consistently --- in particular, oprname
 * must be zero-padded and any unused entries in search_path must be zero.
 *
 * search_path contains the actual search_path with which the entry was
 * derived (minus temp namespace if any), or else the single specified
 * schema OID if we are looking up an explicitly-qualified operator name.
 *
 * search_path has to be fixed-length since the hashtable code insists on
 * fixed-size keys.  If your search path is longer than that, we just punt
 * and don't cache anything.
 */

/* If your search_path is longer than this, sucks to be you ... */
const MAX_CACHED_PATH_LEN: c_int = 16;

#[repr(C)]
struct OprCacheKey {
    oprname: [c_char; NAMEDATALEN as usize],
    left_arg: Oid,  /* Left input OID, or 0 if prefix op */
    right_arg: Oid, /* Right input OID */
    search_path: [Oid; MAX_CACHED_PATH_LEN as usize],
}

#[repr(C)]
struct OprCacheEntry {
    /* the hash lookup key MUST BE FIRST */
    key: OprCacheKey,

    opr_oid: Oid, /* OID of the resolved operator */
}

/*
 * The C's layouts (sizeof/offsetof compiled against the oracle's headers).
 * The key is hashed as bytes (HASH_BLOBS), and has no padding.
 */
const _: () = assert!(size_of::<OprCacheKey>() == 136);
const _: () = assert!(offset_of!(OprCacheKey, oprname) == 0);
const _: () = assert!(offset_of!(OprCacheKey, left_arg) == 64);
const _: () = assert!(offset_of!(OprCacheKey, right_arg) == 68);
const _: () = assert!(offset_of!(OprCacheKey, search_path) == 72);
const _: () = assert!(size_of::<OprCacheEntry>() == 140);
const _: () = assert!(offset_of!(OprCacheEntry, key) == 0);
const _: () = assert!(offset_of!(OprCacheEntry, opr_oid) == 136);

/*
 * LookupOperName
 *		Given a possibly-qualified operator name and exact input datatypes,
 *		look up the operator.
 *
 * Pass oprleft = InvalidOid for a prefix op.
 *
 * If the operator name is not schema-qualified, it is sought in the current
 * namespace search path.
 *
 * If the operator is not found, we return InvalidOid if noError is true,
 * else raise an error.  pstate and location are used only to report the
 * error position; pass NULL/-1 if not available.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LookupOperName(
    pstate: *mut ParseState,
    opername: *mut List,
    oprleft: Oid,
    oprright: Oid,
    noError: bool,
    location: c_int,
) -> Oid {
    pg_func!(LookupOperName);
    let result: Oid;

    result = OpernameGetOprid(opername, oprleft, oprright);
    if OidIsValid(result) {
        return result;
    }

    /* we don't use op_error here because only an exact match is wanted */
    if !noError {
        if !OidIsValid(oprright) {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("postfix operators are not supported"),
                parser_errposition(pstate, location)
            );
        }

        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!(
                "operator does not exist: %s",
                op_signature_string(opername, oprleft, oprright)
            ),
            parser_errposition(pstate, location)
        );
    }

    InvalidOid
}

/*
 * LookupOperWithArgs
 *		Like LookupOperName, but the argument types are specified by
 *		a ObjectWithArgs node.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LookupOperWithArgs(oper: *mut ObjectWithArgs, noError: bool) -> Oid {
    let oprleft: *mut TypeName;
    let oprright: *mut TypeName;
    let leftoid: Oid;
    let rightoid: Oid;

    Assert!(list_length((*oper).objargs) == 2);
    oprleft = linitial_node::<TypeName>(T_TypeName, (*oper).objargs);
    oprright = lsecond_node::<TypeName>(T_TypeName, (*oper).objargs);

    if oprleft.is_null() {
        leftoid = InvalidOid;
    } else {
        leftoid = LookupTypeNameOid(null_mut(), oprleft, noError);
    }

    if oprright.is_null() {
        rightoid = InvalidOid;
    } else {
        rightoid = LookupTypeNameOid(null_mut(), oprright, noError);
    }

    LookupOperName(null_mut(), (*oper).objname, leftoid, rightoid, noError, -1)
}

/*
 * get_sort_group_operators - get default sorting/grouping operators for type
 *
 * We fetch the "<", "=", and ">" operators all at once to reduce lookup
 * overhead (knowing that most callers will be interested in at least two).
 * However, a given datatype might have only an "=" operator, if it is
 * hashable but not sortable.  (Other combinations of present and missing
 * operators shouldn't happen, unless the system catalogs are messed up.)
 *
 * If an operator is missing and the corresponding needXX flag is true,
 * throw a standard error message, else return InvalidOid.
 *
 * In addition to the operator OIDs themselves, this function can identify
 * whether the "=" operator is hashable.
 *
 * Callers can pass NULL pointers for any results they don't care to get.
 *
 * Note: the results are guaranteed to be exact or binary-compatible matches,
 * since most callers are not prepared to cope with adding any run-time type
 * coercion steps.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_sort_group_operators(
    argtype: Oid,
    needLT: bool,
    needEQ: bool,
    needGT: bool,
    ltOpr: *mut Oid,
    eqOpr: *mut Oid,
    gtOpr: *mut Oid,
    isHashable: *mut bool,
) {
    pg_func!(get_sort_group_operators);
    let typentry: *mut TypeCacheEntry;
    let cache_flags: c_int;
    let lt_opr: Oid;
    let eq_opr: Oid;
    let gt_opr: Oid;
    let hashable: bool;

    /*
     * Look up the operators using the type cache.
     *
     * Note: the search algorithm used by typcache.c ensures that the results
     * are consistent, ie all from matching opclasses.
     */
    if !isHashable.is_null() {
        cache_flags = TYPECACHE_LT_OPR | TYPECACHE_EQ_OPR | TYPECACHE_GT_OPR | TYPECACHE_HASH_PROC;
    } else {
        cache_flags = TYPECACHE_LT_OPR | TYPECACHE_EQ_OPR | TYPECACHE_GT_OPR;
    }

    typentry = lookup_type_cache(argtype, cache_flags);
    lt_opr = (*typentry).lt_opr;
    eq_opr = (*typentry).eq_opr;
    gt_opr = (*typentry).gt_opr;
    hashable = OidIsValid((*typentry).hash_proc);

    /* Report errors if needed */
    if (needLT && !OidIsValid(lt_opr)) || (needGT && !OidIsValid(gt_opr)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!(
                "could not identify an ordering operator for type %s",
                format_type_be(argtype)
            ),
            errhint!("Use an explicit ordering operator or modify the query.")
        );
    }
    if needEQ && !OidIsValid(eq_opr) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!(
                "could not identify an equality operator for type %s",
                format_type_be(argtype)
            )
        );
    }

    /* Return results as needed */
    if !ltOpr.is_null() {
        *ltOpr = lt_opr;
    }
    if !eqOpr.is_null() {
        *eqOpr = eq_opr;
    }
    if !gtOpr.is_null() {
        *gtOpr = gt_opr;
    }
    if !isHashable.is_null() {
        *isHashable = hashable;
    }
}

/* given operator tuple, return the operator OID */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oprid(op: Operator) -> Oid {
    (*(GETSTRUCT(op) as Form_pg_operator)).oid
}

/* given operator tuple, return the underlying function's OID */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oprfuncid(op: Operator) -> Oid {
    let pgopform: Form_pg_operator = GETSTRUCT(op) as Form_pg_operator;

    (*pgopform).oprcode
}

/*
 * binary_oper_exact()
 * Check for an "exact" match to the specified operand types.
 *
 * If one operand is an unknown literal, assume it should be taken to be
 * the same type as the other operand for this purpose.  Also, consider
 * the possibility that the other operand is a domain type that needs to
 * be reduced to its base type to find an "exact" match.
 */
unsafe fn binary_oper_exact(opname: *mut List, mut arg1: Oid, mut arg2: Oid) -> Oid {
    let mut result: Oid;
    let mut was_unknown: bool = false;

    /* Unspecified type for one of the arguments? then use the other */
    if (arg1 == UNKNOWNOID as Oid) && (arg2 != InvalidOid) {
        arg1 = arg2;
        was_unknown = true;
    } else if (arg2 == UNKNOWNOID as Oid) && (arg1 != InvalidOid) {
        arg2 = arg1;
        was_unknown = true;
    }

    result = OpernameGetOprid(opname, arg1, arg2);
    if OidIsValid(result) {
        return result;
    }

    if was_unknown {
        /* arg1 and arg2 are the same here, need only look at arg1 */
        let basetype: Oid = getBaseType(arg1);

        if basetype != arg1 {
            result = OpernameGetOprid(opname, basetype, basetype);
            if OidIsValid(result) {
                return result;
            }
        }
    }

    InvalidOid
}

/*
 * oper_select_candidate()
 *		Given the input argtype array and one or more candidates
 *		for the operator, attempt to resolve the conflict.
 *
 * Returns FUNCDETAIL_NOTFOUND, FUNCDETAIL_MULTIPLE, or FUNCDETAIL_NORMAL.
 * In the success case the Oid of the best candidate is stored in *operOid.
 *
 * Note that the caller has already determined that there is no candidate
 * exactly matching the input argtype(s).  Incompatible candidates are not yet
 * pruned away, however.
 */
unsafe fn oper_select_candidate(
    nargs: c_int,
    input_typeids: *mut Oid,
    mut candidates: FuncCandidateList,
    operOid: *mut Oid, /* output argument */
) -> FuncDetailCode {
    let ncandidates: c_int;

    /*
     * Delete any candidates that cannot actually accept the given input
     * types, whether directly or by coercion.
     */
    ncandidates = func_match_argtypes(nargs, input_typeids, candidates, &raw mut candidates);

    /* Done if no candidate or only one candidate survives */
    if ncandidates == 0 {
        *operOid = InvalidOid;
        return FUNCDETAIL_NOTFOUND;
    }
    if ncandidates == 1 {
        *operOid = (*candidates).oid;
        return FUNCDETAIL_NORMAL;
    }

    /*
     * Use the same heuristics as for ambiguous functions to resolve the
     * conflict.
     */
    candidates = func_select_candidate(nargs, input_typeids, candidates);

    if !candidates.is_null() {
        *operOid = (*candidates).oid;
        return FUNCDETAIL_NORMAL;
    }

    *operOid = InvalidOid;
    FUNCDETAIL_MULTIPLE /* failed to select a best candidate */
}

/*
 * oper() -- search for a binary operator
 * Given operator name, types of arg1 and arg2, return oper struct.
 *
 * IMPORTANT: the returned operator (if any) is only promised to be
 * coercion-compatible with the input datatypes.  Do not use this if
 * you need an exact- or binary-compatible match; see compatible_oper.
 *
 * If no matching operator found, return NULL if noError is true,
 * raise an error if it is false.  pstate and location are used only to report
 * the error position; pass NULL/-1 if not available.
 *
 * NOTE: on success, the returned object is a syscache entry.  The caller
 * must ReleaseSysCache() the entry when done with it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oper(
    pstate: *mut ParseState,
    opname: *mut List,
    ltypeId: Oid,
    rtypeId: Oid,
    noError: bool,
    location: c_int,
) -> Operator {
    let mut key = MaybeUninit::<OprCacheKey>::uninit();
    let key_ok: bool;

    /*
     * Try to find the mapping in the lookaside cache.
     */
    key_ok = make_oper_cache_key(pstate, key.as_mut_ptr(), opname, ltypeId, rtypeId, location);

    oper_keyed(
        pstate,
        opname,
        ltypeId,
        rtypeId,
        noError,
        location,
        key_ok,
        key.as_mut_ptr(),
    )
}

/*
 * PERF: the body of oper() after the cache key is made, so that make_op()
 * can make the key once and call this when its own fast path does not
 * apply.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn oper_keyed(
    pstate: *mut ParseState,
    opname: *mut List,
    mut ltypeId: Oid,
    mut rtypeId: Oid,
    noError: bool,
    location: c_int,
    key_ok: bool,
    key: *mut OprCacheKey,
) -> Operator {
    let mut operOid: Oid;
    let mut fgc_flags: c_int = 0;
    let mut fdresult: FuncDetailCode = FUNCDETAIL_NOTFOUND;
    let mut tup: HeapTuple = null_mut();

    if key_ok {
        operOid = find_oper_cache_entry(key);
        if OidIsValid(operOid) {
            tup = SearchSysCache1(OPEROID, ObjectIdGetDatum(operOid));
            if HeapTupleIsValid(tup) {
                return tup as Operator;
            }
        }
    }

    /*
     * First try for an "exact" match.
     */
    operOid = binary_oper_exact(opname, ltypeId, rtypeId);
    if !OidIsValid(operOid) {
        /*
         * Otherwise, search for the most suitable candidate.
         */
        let clist: FuncCandidateList;

        /* Get binary operators of given name */
        clist = OpernameGetCandidates(opname, b'b' as c_char, false, &raw mut fgc_flags);

        /* No operators found? Then fail... */
        if !clist.is_null() {
            /*
             * Unspecified type for one of the arguments? then use the other
             * (XXX this is probably dead code?)
             */
            let mut inputOids: [Oid; 2] = [0; 2]; /* uninitialized in the C */

            if rtypeId == InvalidOid {
                rtypeId = ltypeId;
            } else if ltypeId == InvalidOid {
                ltypeId = rtypeId;
            }
            inputOids[0] = ltypeId;
            inputOids[1] = rtypeId;
            fdresult = oper_select_candidate(2, inputOids.as_mut_ptr(), clist, &raw mut operOid);
        }
    }

    if OidIsValid(operOid) {
        tup = SearchSysCache1(OPEROID, ObjectIdGetDatum(operOid));
    }

    if HeapTupleIsValid(tup) {
        if key_ok {
            make_oper_cache_entry(key, operOid);
        }
    } else if !noError {
        op_error(
            pstate, opname, ltypeId, rtypeId, fdresult, fgc_flags, location,
        );
    }

    tup as Operator
}

/*
 * compatible_oper()
 *	given an opname and input datatypes, find a compatible binary operator
 *
 *	This is tighter than oper() because it will not return an operator that
 *	requires coercion of the input datatypes (but binary-compatible operators
 *	are accepted).  Otherwise, the semantics are the same.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compatible_oper(
    pstate: *mut ParseState,
    op: *mut List,
    arg1: Oid,
    arg2: Oid,
    noError: bool,
    location: c_int,
) -> Operator {
    pg_func!(compatible_oper);
    let optup: Operator;
    let opform: Form_pg_operator;

    /* oper() will find the best available match */
    optup = oper(pstate, op, arg1, arg2, noError, location);
    if optup.is_null() {
        return null_mut() as Operator; /* must be noError case */
    }

    /* but is it good enough? */
    opform = GETSTRUCT(optup) as Form_pg_operator;
    if IsBinaryCoercible(arg1, (*opform).oprleft) && IsBinaryCoercible(arg2, (*opform).oprright) {
        return optup;
    }

    /* nope... */
    ReleaseSysCache(optup);

    if !noError {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!(
                "operator requires run-time type coercion: %s",
                op_signature_string(op, arg1, arg2)
            ),
            parser_errposition(pstate, location)
        );
    }

    null_mut() as Operator
}

/*
 * compatible_oper_opid() -- get OID of a binary operator
 *
 * This is a convenience routine that extracts only the operator OID
 * from the result of compatible_oper().  InvalidOid is returned if the
 * lookup fails and noError is true.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compatible_oper_opid(
    op: *mut List,
    arg1: Oid,
    arg2: Oid,
    noError: bool,
) -> Oid {
    let optup: Operator;
    let result: Oid;

    optup = compatible_oper(null_mut(), op, arg1, arg2, noError, -1);
    if !optup.is_null() {
        result = oprid(optup);
        ReleaseSysCache(optup);
        return result;
    }
    InvalidOid
}

/*
 * left_oper() -- search for a unary left operator (prefix operator)
 * Given operator name and type of arg, return oper struct.
 *
 * IMPORTANT: the returned operator (if any) is only promised to be
 * coercion-compatible with the input datatype.  Do not use this if
 * you need an exact- or binary-compatible match.
 *
 * If no matching operator found, return NULL if noError is true,
 * raise an error if it is false.  pstate and location are used only to report
 * the error position; pass NULL/-1 if not available.
 *
 * NOTE: on success, the returned object is a syscache entry.  The caller
 * must ReleaseSysCache() the entry when done with it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn left_oper(
    pstate: *mut ParseState,
    op: *mut List,
    mut arg: Oid,
    noError: bool,
    location: c_int,
) -> Operator {
    let mut operOid: Oid;
    let mut key = MaybeUninit::<OprCacheKey>::uninit();
    let key_ok: bool;
    let mut fgc_flags: c_int = 0;
    let mut fdresult: FuncDetailCode = FUNCDETAIL_NOTFOUND;
    let mut tup: HeapTuple = null_mut();

    /*
     * Try to find the mapping in the lookaside cache.
     */
    key_ok = make_oper_cache_key(pstate, key.as_mut_ptr(), op, InvalidOid, arg, location);

    if key_ok {
        operOid = find_oper_cache_entry(key.as_mut_ptr());
        if OidIsValid(operOid) {
            tup = SearchSysCache1(OPEROID, ObjectIdGetDatum(operOid));
            if HeapTupleIsValid(tup) {
                return tup as Operator;
            }
        }
    }

    /*
     * First try for an "exact" match.
     */
    operOid = OpernameGetOprid(op, InvalidOid, arg);
    if !OidIsValid(operOid) {
        /*
         * Otherwise, search for the most suitable candidate.
         */
        let clist: FuncCandidateList;

        /* Get prefix operators of given name */
        clist = OpernameGetCandidates(op, b'l' as c_char, false, &raw mut fgc_flags);

        /* No operators found? Then fail... */
        if !clist.is_null() {
            /*
             * The returned list has args in the form (0, oprright). Move the
             * useful data into args[0] to keep oper_select_candidate simple.
             * XXX we are assuming here that we may scribble on the list!
             */
            let mut clisti: FuncCandidateList;

            clisti = clist;
            while !clisti.is_null() {
                *(*clisti).args.as_mut_ptr().add(0) = *(*clisti).args.as_ptr().add(1);
                clisti = (*clisti).next;
            }

            /*
             * We must run oper_select_candidate even if only one candidate,
             * otherwise we may falsely return a non-type-compatible operator.
             */
            fdresult = oper_select_candidate(1, &raw mut arg, clist, &raw mut operOid);
        }
    }

    if OidIsValid(operOid) {
        tup = SearchSysCache1(OPEROID, ObjectIdGetDatum(operOid));
    }

    if HeapTupleIsValid(tup) {
        if key_ok {
            make_oper_cache_entry(key.as_mut_ptr(), operOid);
        }
    } else if !noError {
        op_error(pstate, op, InvalidOid, arg, fdresult, fgc_flags, location);
    }

    tup as Operator
}

/*
 * op_signature_string
 *		Build a string representing an operator name, including arg type(s).
 *		The result is something like "integer + integer".
 *
 * This is typically used in the construction of operator-not-found error
 * messages.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn op_signature_string(op: *mut List, arg1: Oid, arg2: Oid) -> *const c_char {
    let mut argbuf = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(argbuf.as_mut_ptr());

    if OidIsValid(arg1) {
        appendStringInfo!(argbuf.as_mut_ptr(), "%s ", format_type_be(arg1));
    }

    appendStringInfoString(argbuf.as_mut_ptr(), NameListToString(op));

    appendStringInfo!(argbuf.as_mut_ptr(), " %s", format_type_be(arg2));

    (*argbuf.as_mut_ptr()).data /* return palloc'd string buffer */
}

/*
 * op_error - utility routine to complain about an unresolvable operator
 */
unsafe fn op_error(
    pstate: *mut ParseState,
    op: *mut List,
    arg1: Oid,
    arg2: Oid,
    fdresult: FuncDetailCode,
    fgc_flags: c_int,
    location: c_int,
) {
    pg_func!(op_error);
    if fdresult == FUNCDETAIL_MULTIPLE {
        ereport!(
            ERROR,
            errcode(ERRCODE_AMBIGUOUS_FUNCTION),
            errmsg!(
                "operator is not unique: %s",
                op_signature_string(op, arg1, arg2)
            ),
            errdetail!("Could not choose a best candidate operator."),
            errhint!("You might need to add explicit type casts."),
            parser_errposition(pstate, location)
        );
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!(
                "operator does not exist: %s",
                op_signature_string(op, arg1, arg2)
            ),
            oper_lookup_failure_details(fgc_flags, arg1 == 0 || arg2 == 0),
            parser_errposition(pstate, location)
        );
    }
}

/*
 * Interpret the fgc_flags and issue a suitable detail or hint message.
 */
unsafe fn oper_lookup_failure_details(fgc_flags: c_int, is_unary_op: bool) -> c_int {
    /*
     * If not FGC_NAME_VISIBLE, we shouldn't raise the question of whether the
     * arguments are wrong.  If the operator name was not schema-qualified,
     * it's helpful to distinguish between doesn't-exist-anywhere and
     * not-in-search-path; but if it was, there's really nothing to add to the
     * basic "operator does not exist" message.
     *
     * Note: we passed missing_ok = false to OpernameGetCandidates, so there's
     * no need to consider FGC_SCHEMA_EXISTS here: we'd have already thrown an
     * error if an explicitly-given schema doesn't exist.
     */
    if (fgc_flags & FGC_NAME_VISIBLE) == 0 {
        if (fgc_flags & FGC_SCHEMA_GIVEN) != 0 {
            return 0; /* schema-qualified name */
        } else if (fgc_flags & FGC_NAME_EXISTS) == 0 {
            return errdetail!("There is no operator of that name.");
        } else {
            return errdetail!(
                "An operator of that name exists, but it is not in the search_path."
            );
        }
    }

    /*
     * Otherwise, the problem must be incorrect argument type(s).
     */
    if is_unary_op {
        let _ = errdetail!("No operator of that name accepts the given argument type.");
        errhint!("You might need to add an explicit type cast.")
    } else {
        let _ = errdetail!("No operator of that name accepts the given argument types.");
        errhint!("You might need to add explicit type casts.")
    }
}

/*
 * make_op()
 *		Operator expression construction.
 *
 * Transform operator expression ensuring type compatibility.
 * This is where some type conversion happens.
 *
 * last_srf should be a copy of pstate->p_last_srf from just before we
 * started transforming the operator's arguments; this is used for nested-SRF
 * detection.  If the caller will throw an error anyway for a set-returning
 * expression, it's okay to cheat and just pass pstate->p_last_srf.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_op(
    pstate: *mut ParseState,
    opname: *mut List,
    ltree: *mut Node,
    rtree: *mut Node,
    last_srf: *mut Node,
    location: c_int,
) -> *mut Expr {
    pg_func!(make_op);
    let ltypeId: Oid;
    let rtypeId: Oid;
    let mut tup: Operator = null_mut();
    let mut opno: Oid = InvalidOid;
    let mut oprcode: RegProcedure = InvalidOid;
    let mut oprleft: Oid = InvalidOid;
    let mut oprright: Oid = InvalidOid;
    let mut oprresult: Oid = InvalidOid;
    /* uninitialized in the C */
    let mut actual_arg_types: [Oid; 2] = [0; 2];
    /* uninitialized in the C */
    let mut declared_arg_types: [Oid; 2] = [0; 2];
    let nargs: c_int;
    let args: *mut List;
    let rettype: Oid;
    let result: *mut OpExpr;

    /* Check it's not a postfix operator */
    if rtree.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("postfix operators are not supported")
        );
    }

    /* Select the operator */
    if ltree.is_null() {
        /* prefix operator */
        rtypeId = exprType(rtree);
        ltypeId = InvalidOid;
        tup = left_oper(pstate, opname, rtypeId, false, location);
    } else {
        /* otherwise, binary operator */
        ltypeId = exprType(ltree);
        rtypeId = exprType(rtree);

        /*
         * PERF: oper(), except that when the lookaside cache knows the
         * operator, its pg_operator fields come from the memo of lsyscache.rs
         * (which holds what the catalog cache would return) instead of a
         * catalog cache tuple pinned until the end of this function.  The
         * fields used below are the same; the cache key is made once either
         * way.
         */
        let mut key = MaybeUninit::<OprCacheKey>::uninit();
        let key_ok: bool =
            make_oper_cache_key(pstate, key.as_mut_ptr(), opname, ltypeId, rtypeId, location);
        let mut fast: bool = false;

        if key_ok {
            let operOid: Oid = find_oper_cache_entry(key.as_mut_ptr());

            if OidIsValid(operOid)
                && pg_rs_oper_memo(
                    operOid,
                    &raw mut oprcode,
                    &raw mut oprleft,
                    &raw mut oprright,
                    &raw mut oprresult,
                )
            {
                opno = operOid;
                fast = true;
            }
        }
        if !fast {
            tup = oper_keyed(
                pstate,
                opname,
                ltypeId,
                rtypeId,
                false,
                location,
                key_ok,
                key.as_mut_ptr(),
            );
        }
    }

    if !tup.is_null() {
        let opform: Form_pg_operator = GETSTRUCT(tup) as Form_pg_operator;

        opno = oprid(tup);
        oprcode = (*opform).oprcode;
        oprleft = (*opform).oprleft;
        oprright = (*opform).oprright;
        oprresult = (*opform).oprresult;
    }

    /* Check it's not a shell */
    if !RegProcedureIsValid(oprcode) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!(
                "operator is only a shell: %s",
                op_signature_string(opname, oprleft, oprright)
            ),
            parser_errposition(pstate, location)
        );
    }

    /* Do typecasting and build the expression tree */
    if ltree.is_null() {
        /* prefix operator */
        args = list_make1(rtree);
        actual_arg_types[0] = rtypeId;
        declared_arg_types[0] = oprright;
        nargs = 1;
    } else {
        /* otherwise, binary operator */
        args = list_make2(ltree, rtree);
        actual_arg_types[0] = ltypeId;
        actual_arg_types[1] = rtypeId;
        declared_arg_types[0] = oprleft;
        declared_arg_types[1] = oprright;
        nargs = 2;
    }

    /*
     * enforce consistency with polymorphic argument and return types,
     * possibly adjusting return type or declared_arg_types (which will be
     * used as the cast destination by make_fn_arguments)
     */
    rettype = enforce_generic_type_consistency(
        actual_arg_types.as_ptr(),
        declared_arg_types.as_mut_ptr(),
        nargs,
        oprresult,
        false,
    );

    /*
     * Reject any attempt to call a function that takes or returns type
     * internal from SQL.  This is just like the check in ParseFuncOrColumn,
     * but for operator syntax.  (Despite that, we say "function" in the error
     * messages; doesn't seem worth having two sets of translatable strings.)
     */
    let mut i: c_int = 0;
    while i < nargs {
        if declared_arg_types[i as usize] == INTERNALOID as Oid {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "functions accepting type \"%s\" cannot be called explicitly",
                    c"internal".as_ptr()
                ),
                parser_errposition(pstate, location)
            );
        }
        i += 1;
    }
    if rettype == INTERNALOID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "functions returning type \"%s\" cannot be called explicitly",
                c"internal".as_ptr()
            ),
            parser_errposition(pstate, location)
        );
    }

    /* perform the necessary typecasting of arguments */
    make_fn_arguments(
        pstate,
        args,
        actual_arg_types.as_mut_ptr(),
        declared_arg_types.as_mut_ptr(),
    );

    /* and build the expression node */
    result = makeNode::<OpExpr>(T_OpExpr);
    (*result).opno = opno;
    (*result).opfuncid = oprcode;
    (*result).opresulttype = rettype;
    (*result).opretset = get_func_retset(oprcode);
    /* opcollid and inputcollid will be set by parse_collate.c */
    (*result).args = args;
    (*result).location = location;

    /* if it returns a set, check that's OK */
    if (*result).opretset {
        check_srf_call_placement(pstate, last_srf, location);
        /* ... and remember it for error checks at higher levels */
        (*pstate).p_last_srf = result as *mut Node;
    }

    if !tup.is_null() {
        ReleaseSysCache(tup);
    }

    result as *mut Expr
}

/*
 * make_scalar_array_op()
 *		Build expression tree for "scalar op ANY/ALL (array)" construct.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_scalar_array_op(
    pstate: *mut ParseState,
    opname: *mut List,
    useOr: bool,
    ltree: *mut Node,
    rtree: *mut Node,
    location: c_int,
) -> *mut Expr {
    pg_func!(make_scalar_array_op);
    let ltypeId: Oid;
    let rtypeId: Oid;
    let atypeId: Oid;
    let res_atypeId: Oid;
    let tup: Operator;
    let opform: Form_pg_operator;
    /* uninitialized in the C */
    let mut actual_arg_types: [Oid; 2] = [0; 2];
    /* uninitialized in the C */
    let mut declared_arg_types: [Oid; 2] = [0; 2];
    let args: *mut List;
    let rettype: Oid;
    let result: *mut ScalarArrayOpExpr;

    ltypeId = exprType(ltree);
    atypeId = exprType(rtree);

    /*
     * The right-hand input of the operator will be the element type of the
     * array.  However, if we currently have just an untyped literal on the
     * right, stay with that and hope we can resolve the operator.
     */
    if atypeId == UNKNOWNOID as Oid {
        rtypeId = UNKNOWNOID as Oid;
    } else {
        rtypeId = get_base_element_type(atypeId);
        if !OidIsValid(rtypeId) {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("op ANY/ALL (array) requires array on right side"),
                parser_errposition(pstate, location)
            );
        }
    }

    /* Now resolve the operator */
    tup = oper(pstate, opname, ltypeId, rtypeId, false, location);
    opform = GETSTRUCT(tup) as Form_pg_operator;

    /* Check it's not a shell */
    if !RegProcedureIsValid((*opform).oprcode) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!(
                "operator is only a shell: %s",
                op_signature_string(opname, (*opform).oprleft, (*opform).oprright)
            ),
            parser_errposition(pstate, location)
        );
    }

    args = list_make2(ltree, rtree);
    actual_arg_types[0] = ltypeId;
    actual_arg_types[1] = rtypeId;
    declared_arg_types[0] = (*opform).oprleft;
    declared_arg_types[1] = (*opform).oprright;

    /*
     * enforce consistency with polymorphic argument and return types,
     * possibly adjusting return type or declared_arg_types (which will be
     * used as the cast destination by make_fn_arguments)
     */
    rettype = enforce_generic_type_consistency(
        actual_arg_types.as_ptr(),
        declared_arg_types.as_mut_ptr(),
        2,
        (*opform).oprresult,
        false,
    );

    /*
     * Check that operator result is boolean
     */
    if rettype != BOOLOID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("op ANY/ALL (array) requires operator to yield boolean"),
            parser_errposition(pstate, location)
        );
    }
    if get_func_retset((*opform).oprcode) {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("op ANY/ALL (array) requires operator not to return a set"),
            parser_errposition(pstate, location)
        );
    }

    /*
     * Now switch back to the array type on the right, arranging for any
     * needed cast to be applied.  Beware of polymorphic operators here;
     * enforce_generic_type_consistency may or may not have replaced a
     * polymorphic type with a real one.
     */
    if IsPolymorphicType(declared_arg_types[1]) {
        /* assume the actual array type is OK */
        res_atypeId = atypeId;
    } else {
        res_atypeId = get_array_type(declared_arg_types[1]);
        if !OidIsValid(res_atypeId) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!(
                    "could not find array type for data type %s",
                    format_type_be(declared_arg_types[1])
                ),
                parser_errposition(pstate, location)
            );
        }
    }
    actual_arg_types[1] = atypeId;
    declared_arg_types[1] = res_atypeId;

    /* perform the necessary typecasting of arguments */
    make_fn_arguments(
        pstate,
        args,
        actual_arg_types.as_mut_ptr(),
        declared_arg_types.as_mut_ptr(),
    );

    /* and build the expression node */
    result = makeNode::<ScalarArrayOpExpr>(T_ScalarArrayOpExpr);
    (*result).opno = oprid(tup);
    (*result).opfuncid = (*opform).oprcode;
    (*result).hashfuncid = InvalidOid;
    (*result).negfuncid = InvalidOid;
    (*result).useOr = useOr;
    /* inputcollid will be set by parse_collate.c */
    (*result).args = args;
    (*result).location = location;

    ReleaseSysCache(tup);

    result as *mut Expr
}

/*
 * Lookaside cache to speed operator lookup.  Possibly this should be in
 * a separate module under utils/cache/ ?
 *
 * The idea here is that the mapping from operator name and given argument
 * types is constant for a given search path (or single specified schema OID)
 * so long as the contents of pg_operator and pg_cast don't change.  And that
 * mapping is pretty expensive to compute, especially for ambiguous operators;
 * this is mainly because there are a *lot* of instances of popular operator
 * names such as "=", and we have to check each one to see which is the
 * best match.  So once we have identified the correct mapping, we save it
 * in a cache that need only be flushed on pg_operator or pg_cast change.
 * (pg_cast must be considered because changes in the set of implicit casts
 * affect the set of applicable operators for any given input datatype.)
 *
 * XXX in principle, ALTER TABLE ... INHERIT could affect the mapping as
 * well, but we disregard that since there's no convenient way to find out
 * about it, and it seems a pretty far-fetched corner-case anyway.
 *
 * Note: at some point it might be worth doing a similar cache for function
 * lookups.  However, the potential gain is a lot less since (a) function
 * names are generally not overloaded as heavily as operator names, and
 * (b) we'd have to flush on pg_proc updates, which are probably a good
 * deal more common than pg_operator updates.
 */

/* The operator cache hashtable */
static mut OprCacheHash: *mut HTAB = null_mut();

/*
 * make_oper_cache_key
 *		Fill the lookup key struct given operator name and arg types.
 *
 * Returns true if successful, false if the search_path overflowed
 * (hence no caching is possible).
 *
 * pstate/location are used only to report the error position; pass NULL/-1
 * if not available.
 */
unsafe fn make_oper_cache_key(
    pstate: *mut ParseState,
    key: *mut OprCacheKey,
    opname: *mut List,
    ltypeId: Oid,
    rtypeId: Oid,
    location: c_int,
) -> bool {
    let mut schemaname: *mut c_char = null_mut();
    let mut opername: *mut c_char = null_mut();

    /* deconstruct the name list */
    DeconstructQualifiedName(opname, &raw mut schemaname, &raw mut opername);

    /* ensure zero-fill for stable hashing */
    MemSet(key, 0, size_of::<OprCacheKey>());

    /* save operator name and input types into key */
    strlcpy(
        (&raw mut (*key).oprname) as *mut c_char,
        opername,
        NAMEDATALEN as _,
    );
    (*key).left_arg = ltypeId;
    (*key).right_arg = rtypeId;

    if !schemaname.is_null() {
        let mut pcbstate = MaybeUninit::<ParseCallbackState>::uninit();

        /* search only in exact schema given */
        setup_parser_errposition_callback(pcbstate.as_mut_ptr(), pstate, location);
        (*key).search_path[0] = LookupExplicitNamespace(schemaname, false);
        cancel_parser_errposition_callback(pcbstate.as_mut_ptr());
    } else {
        /* get the active search path */
        if fetch_search_path_array(
            (&raw mut (*key).search_path) as *mut Oid,
            MAX_CACHED_PATH_LEN,
        ) > MAX_CACHED_PATH_LEN
        {
            return false; /* oops, didn't fit */
        }
    }

    true
}

/*
 * find_oper_cache_entry
 *
 * Look for a cache entry matching the given key.  If found, return the
 * contained operator OID, else return InvalidOid.
 */
unsafe fn find_oper_cache_entry(key: *mut OprCacheKey) -> Oid {
    let oprentry: *mut OprCacheEntry;

    if OprCacheHash.is_null() {
        /* First time through: initialize the hash table */
        let mut ctl = MaybeUninit::<HASHCTL>::uninit();

        (*ctl.as_mut_ptr()).keysize = size_of::<OprCacheKey>();
        (*ctl.as_mut_ptr()).entrysize = size_of::<OprCacheEntry>();
        OprCacheHash = hash_create(
            c"Operator lookup cache".as_ptr(),
            256,
            ctl.as_ptr(),
            HASH_ELEM | HASH_BLOBS,
        );

        /* Arrange to flush cache on pg_operator and pg_cast changes */
        CacheRegisterSyscacheCallback(OPERNAMENSP, Some(InvalidateOprCacheCallBack), 0 as Datum);
        CacheRegisterSyscacheCallback(
            CASTSOURCETARGET,
            Some(InvalidateOprCacheCallBack),
            0 as Datum,
        );
    }

    /* Look for an existing entry */
    oprentry =
        hash_search(OprCacheHash, key as *const _, HASH_FIND, null_mut()) as *mut OprCacheEntry;
    if oprentry.is_null() {
        return InvalidOid;
    }

    (*oprentry).opr_oid
}

/*
 * make_oper_cache_entry
 *
 * Insert a cache entry for the given key.
 */
unsafe fn make_oper_cache_entry(key: *mut OprCacheKey, opr_oid: Oid) {
    let oprentry: *mut OprCacheEntry;

    Assert!(!OprCacheHash.is_null());

    oprentry =
        hash_search(OprCacheHash, key as *const _, HASH_ENTER, null_mut()) as *mut OprCacheEntry;
    (*oprentry).opr_oid = opr_oid;
}

/*
 * Callback for pg_operator and pg_cast inval events
 *
 * A static function, but registered with CacheRegisterSyscacheCallback() as
 * a C function pointer (SyscacheCallbackFunction), so it has the C ABI.
 */
#[allow(unused_variables)] /* arg, cacheid and hashvalue are unused, as in the C */
unsafe extern "C" fn InvalidateOprCacheCallBack(
    arg: Datum,
    cacheid: SysCacheIdentifier,
    hashvalue: uint32,
) {
    pg_func!(InvalidateOprCacheCallBack);
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut hentry: *mut OprCacheEntry;

    Assert!(!OprCacheHash.is_null());

    /* Currently we just flush all entries; hard to be smarter ... */
    hash_seq_init(status.as_mut_ptr(), OprCacheHash);

    loop {
        hentry = hash_seq_search(status.as_mut_ptr()) as *mut OprCacheEntry;
        if hentry.is_null() {
            break;
        }
        if hash_search(
            OprCacheHash,
            (&raw mut (*hentry).key) as *const _,
            HASH_REMOVE,
            null_mut(),
        )
        .is_null()
        {
            elog!(ERROR, "hash table corrupted");
        }
    }
}

unsafe extern "C" {
    /* utils/cache/lsyscache.rs */
    fn pg_rs_oper_memo(
        opno: Oid,
        oprcode: *mut RegProcedure,
        oprleft: *mut Oid,
        oprright: *mut Oid,
        oprresult: *mut Oid,
    ) -> bool;
}
