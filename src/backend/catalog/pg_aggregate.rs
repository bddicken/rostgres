/*-------------------------------------------------------------------------
 *
 * pg_aggregate.rs
 *	  routines to support manipulation of the pg_aggregate relation
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/catalog/pg_aggregate.rs
 *
 * Ported from pg_aggregate.c.
 *
 * Port notes.
 *
 * The C's forward declaration of lookup_agg_function has no counterpart.
 * The C's conditional errdetail in "cannot change routine kind" (a chain
 * of ?: ending in 0) is an if/else chain giving errdetail!'s value or 0.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_ulong, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcmp, memcpy};
use pg_sys::*;

pg_check_decl!(AggregateCreate(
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
    _,
    _,
    _,
    _,
    _,
    _,
    _
));

/*
 * AggregateCreate
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AggregateCreate(
    aggName: *const c_char,
    aggNamespace: Oid,
    replace: bool,
    aggKind: c_char,
    numArgs: c_int,
    numDirectArgs: c_int,
    parameterTypes: *mut oidvector,
    allParameterTypes: Datum,
    parameterModes: Datum,
    parameterNames: Datum,
    parameterDefaults: *mut List,
    variadicArgType: Oid,
    aggtransfnName: *mut List,
    aggfinalfnName: *mut List,
    aggcombinefnName: *mut List,
    aggserialfnName: *mut List,
    aggdeserialfnName: *mut List,
    aggmtransfnName: *mut List,
    aggminvtransfnName: *mut List,
    aggmfinalfnName: *mut List,
    finalfnExtraArgs: bool,
    mfinalfnExtraArgs: bool,
    finalfnModify: c_char,
    mfinalfnModify: c_char,
    aggsortopName: *mut List,
    aggsupportfuncName: *mut List,
    aggTransType: Oid,
    aggTransSpace: int32,
    aggmTransType: Oid,
    aggmTransSpace: int32,
    agginitval: *const c_char,
    aggminitval: *const c_char,
    proparallel: c_char,
) -> ObjectAddress {
    pg_func!(AggregateCreate);
    let aggdesc: Relation;
    let mut tup: HeapTuple;
    let oldtup: HeapTuple;
    /* uninitialized in the C; the loop below sets every element */
    let mut nulls: [bool; Natts_pg_aggregate as usize] = [false; Natts_pg_aggregate as usize];
    let mut values: [Datum; Natts_pg_aggregate as usize] = [0; Natts_pg_aggregate as usize];
    let mut replaces: [bool; Natts_pg_aggregate as usize] = [false; Natts_pg_aggregate as usize];
    let mut proc_: Form_pg_proc;
    let transfn: Oid;
    let mut finalfn: Oid = InvalidOid; /* can be omitted */
    let mut combinefn: Oid = InvalidOid; /* can be omitted */
    let mut serialfn: Oid = InvalidOid; /* can be omitted */
    let mut deserialfn: Oid = InvalidOid; /* can be omitted */
    let mut mtransfn: Oid = InvalidOid; /* can be omitted */
    let mut minvtransfn: Oid = InvalidOid; /* can be omitted */
    let mut mfinalfn: Oid = InvalidOid; /* can be omitted */
    let mut sortop: Oid = InvalidOid; /* can be omitted */
    let mut supportfn: Oid = InvalidOid; /* can be omitted */
    let aggArgTypes: *mut Oid = (&raw mut (*parameterTypes).values).cast::<Oid>();
    let mut mtransIsStrict: bool = false;
    let mut rettype: Oid = 0;
    let mut finaltype: Oid = 0;
    /* uninitialized in the C; filled in before each use */
    let mut fnArgs: [Oid; FUNC_MAX_ARGS as usize] = [0; FUNC_MAX_ARGS as usize];
    let nargs_transfn: c_int;
    let mut nargs_finalfn: c_int;
    let procOid: Oid;
    let tupDesc: TupleDesc;
    let mut detailmsg: *mut c_char;
    let mut i: c_int;
    let myself: ObjectAddress;
    let mut referenced = MaybeUninit::<ObjectAddress>::uninit();
    let addrs: *mut ObjectAddresses;
    let mut aclresult: AclResult;

    /* sanity checks (caller should have caught these) */
    if aggName.is_null() {
        elog!(ERROR, "no aggregate name supplied");
    }

    if aggtransfnName.is_null() {
        elog!(ERROR, "aggregate must have a transition function");
    }

    if numDirectArgs < 0 || numDirectArgs > numArgs {
        elog!(ERROR, "incorrect number of direct arguments for aggregate");
    }

    /*
     * Aggregates can have at most FUNC_MAX_ARGS-1 args, else the transfn
     * and/or finalfn will be unrepresentable in pg_proc.  We must check now
     * to protect fixed-size arrays here and possibly in called functions.
     */
    if numArgs < 0 || numArgs > FUNC_MAX_ARGS - 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_TOO_MANY_ARGUMENTS),
            errmsg_plural!(
                "aggregates cannot have more than %d argument",
                "aggregates cannot have more than %d arguments",
                (FUNC_MAX_ARGS - 1) as c_ulong,
                FUNC_MAX_ARGS - 1
            )
        );
    }

    /*
     * If transtype is polymorphic, must have polymorphic argument also; else
     * we will have no way to deduce the actual transtype.
     */
    detailmsg = check_valid_polymorphic_signature(aggTransType, aggArgTypes, numArgs);
    if !detailmsg.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
            errmsg!("cannot determine transition data type"),
            errdetail_internal!("%s", detailmsg)
        );
    }

    /*
     * Likewise for moving-aggregate transtype, if any
     */
    if OidIsValid(aggmTransType) {
        detailmsg = check_valid_polymorphic_signature(aggmTransType, aggArgTypes, numArgs);
        if !detailmsg.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!("cannot determine transition data type"),
                errdetail_internal!("%s", detailmsg)
            );
        }
    }

    /*
     * An ordered-set aggregate that is VARIADIC must be VARIADIC ANY.  In
     * principle we could support regular variadic types, but it would make
     * things much more complicated because we'd have to assemble the correct
     * subsets of arguments into array values.  Since no standard aggregates
     * have use for such a case, we aren't bothering for now.
     */
    if AGGKIND_IS_ORDERED_SET(aggKind)
        && OidIsValid(variadicArgType)
        && variadicArgType != ANYOID as Oid
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("a variadic ordered-set aggregate must use VARIADIC type ANY")
        );
    }

    /*
     * If it's a hypothetical-set aggregate, there must be at least as many
     * direct arguments as aggregated ones, and the last N direct arguments
     * must match the aggregated ones in type.  (We have to check this again
     * when the aggregate is called, in case ANY is involved, but it makes
     * sense to reject the aggregate definition now if the declared arg types
     * don't match up.)  It's unconditionally OK if numDirectArgs == numArgs,
     * indicating that the grammar merged identical VARIADIC entries from both
     * lists.  Otherwise, if the agg is VARIADIC, then we had VARIADIC only on
     * the aggregated side, which is not OK.  Otherwise, insist on the last N
     * parameter types on each side matching exactly.
     */
    if aggKind == AGGKIND_HYPOTHETICAL as c_char && numDirectArgs < numArgs {
        let numAggregatedArgs: c_int = numArgs - numDirectArgs;

        if OidIsValid(variadicArgType)
            || numDirectArgs < numAggregatedArgs
            || memcmp(
                aggArgTypes.offset((numDirectArgs - numAggregatedArgs) as isize) as *const c_void,
                aggArgTypes.offset(numDirectArgs as isize) as *const c_void,
                (numAggregatedArgs as usize).wrapping_mul(size_of::<Oid>()),
            ) != 0
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!(
                    "a hypothetical-set aggregate must have direct arguments matching its aggregated arguments"
                )
            );
        }
    }

    /*
     * Find the transfn.  For ordinary aggs, it takes the transtype plus all
     * aggregate arguments.  For ordered-set aggs, it takes the transtype plus
     * all aggregated args, but not direct args.  However, we have to treat
     * specially the case where a trailing VARIADIC item is considered to
     * cover both direct and aggregated args.
     */
    if AGGKIND_IS_ORDERED_SET(aggKind) {
        if numDirectArgs < numArgs {
            nargs_transfn = numArgs - numDirectArgs + 1;
        } else {
            /* special case with VARIADIC last arg */
            Assert!(variadicArgType != InvalidOid);
            nargs_transfn = 2;
        }
        fnArgs[0] = aggTransType;
        memcpy(
            fnArgs.as_mut_ptr().add(1) as *mut c_void,
            aggArgTypes.offset((numArgs - (nargs_transfn - 1)) as isize) as *const c_void,
            ((nargs_transfn - 1) as usize).wrapping_mul(size_of::<Oid>()),
        );
    } else {
        nargs_transfn = numArgs + 1;
        fnArgs[0] = aggTransType;
        memcpy(
            fnArgs.as_mut_ptr().add(1) as *mut c_void,
            aggArgTypes as *const c_void,
            (numArgs as usize).wrapping_mul(size_of::<Oid>()),
        );
    }
    transfn = lookup_agg_function(
        aggtransfnName,
        nargs_transfn,
        fnArgs.as_mut_ptr(),
        variadicArgType,
        &raw mut rettype,
    );

    /*
     * Return type of transfn (possibly after refinement by
     * enforce_generic_type_consistency, if transtype isn't polymorphic) must
     * exactly match declared transtype.
     *
     * In the non-polymorphic-transtype case, it might be okay to allow a
     * rettype that's binary-coercible to transtype, but I'm not quite
     * convinced that it's either safe or useful.  When transtype is
     * polymorphic we *must* demand exact equality.
     */
    if rettype != aggTransType {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!(
                "return type of transition function %s is not %s",
                NameListToString(aggtransfnName),
                format_type_be(aggTransType)
            )
        );
    }

    tup = SearchSysCache1(PROCOID, ObjectIdGetDatum(transfn));
    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for function %u", transfn);
    }
    proc_ = GETSTRUCT(tup) as Form_pg_proc;

    /*
     * If the transfn is strict and the initval is NULL, make sure first input
     * type and transtype are the same (or at least binary-compatible), so
     * that it's OK to use the first input value as the initial transValue.
     */
    if (*proc_).proisstrict && agginitval.is_null() {
        if numArgs < 1 || !IsBinaryCoercible(*aggArgTypes.add(0), aggTransType) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!(
                    "must not omit initial value when transition function is strict and transition type is not compatible with input type"
                )
            );
        }
    }

    ReleaseSysCache(tup);

    /* handle moving-aggregate transfn, if supplied */
    if !aggmtransfnName.is_null() {
        /*
         * The arguments are the same as for the regular transfn, except that
         * the transition data type might be different.  So re-use the fnArgs
         * values set up above, except for that one.
         */
        Assert!(OidIsValid(aggmTransType));
        fnArgs[0] = aggmTransType;

        mtransfn = lookup_agg_function(
            aggmtransfnName,
            nargs_transfn,
            fnArgs.as_mut_ptr(),
            variadicArgType,
            &raw mut rettype,
        );

        /* As above, return type must exactly match declared mtranstype. */
        if rettype != aggmTransType {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "return type of transition function %s is not %s",
                    NameListToString(aggmtransfnName),
                    format_type_be(aggmTransType)
                )
            );
        }

        tup = SearchSysCache1(PROCOID, ObjectIdGetDatum(mtransfn));
        if !HeapTupleIsValid(tup) {
            elog!(ERROR, "cache lookup failed for function %u", mtransfn);
        }
        proc_ = GETSTRUCT(tup) as Form_pg_proc;

        /*
         * If the mtransfn is strict and the minitval is NULL, check first
         * input type and mtranstype are binary-compatible.
         */
        if (*proc_).proisstrict && aggminitval.is_null() {
            if numArgs < 1 || !IsBinaryCoercible(*aggArgTypes.add(0), aggmTransType) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                    errmsg!(
                        "must not omit initial value when transition function is strict and transition type is not compatible with input type"
                    )
                );
            }
        }

        /* Remember if mtransfn is strict; we may need this below */
        mtransIsStrict = (*proc_).proisstrict;

        ReleaseSysCache(tup);
    }

    /* handle minvtransfn, if supplied */
    if !aggminvtransfnName.is_null() {
        /*
         * This must have the same number of arguments with the same types as
         * the forward transition function, so just re-use the fnArgs data.
         */
        Assert!(!aggmtransfnName.is_null());

        minvtransfn = lookup_agg_function(
            aggminvtransfnName,
            nargs_transfn,
            fnArgs.as_mut_ptr(),
            variadicArgType,
            &raw mut rettype,
        );

        /* As above, return type must exactly match declared mtranstype. */
        if rettype != aggmTransType {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "return type of inverse transition function %s is not %s",
                    NameListToString(aggminvtransfnName),
                    format_type_be(aggmTransType)
                )
            );
        }

        tup = SearchSysCache1(PROCOID, ObjectIdGetDatum(minvtransfn));
        if !HeapTupleIsValid(tup) {
            elog!(ERROR, "cache lookup failed for function %u", minvtransfn);
        }
        proc_ = GETSTRUCT(tup) as Form_pg_proc;

        /*
         * We require the strictness settings of the forward and inverse
         * transition functions to agree.  This saves having to handle
         * assorted special cases at execution time.
         */
        if (*proc_).proisstrict != mtransIsStrict {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!(
                    "strictness of aggregate's forward and inverse transition functions must match"
                )
            );
        }

        ReleaseSysCache(tup);
    }

    /* handle finalfn, if supplied */
    if !aggfinalfnName.is_null() {
        /*
         * If finalfnExtraArgs is specified, the transfn takes the transtype
         * plus all args; otherwise, it just takes the transtype plus any
         * direct args.  (Non-direct args are useless at runtime, and are
         * actually passed as NULLs, but we may need them in the function
         * signature to allow resolution of a polymorphic agg's result type.)
         */
        let mut ffnVariadicArgType: Oid = variadicArgType;

        fnArgs[0] = aggTransType;
        memcpy(
            fnArgs.as_mut_ptr().add(1) as *mut c_void,
            aggArgTypes as *const c_void,
            (numArgs as usize).wrapping_mul(size_of::<Oid>()),
        );
        if finalfnExtraArgs {
            nargs_finalfn = numArgs + 1;
        } else {
            nargs_finalfn = numDirectArgs + 1;
            if numDirectArgs < numArgs {
                /* variadic argument doesn't affect finalfn */
                ffnVariadicArgType = InvalidOid;
            }
        }

        finalfn = lookup_agg_function(
            aggfinalfnName,
            nargs_finalfn,
            fnArgs.as_mut_ptr(),
            ffnVariadicArgType,
            &raw mut finaltype,
        );

        /*
         * When finalfnExtraArgs is specified, the finalfn will certainly be
         * passed at least one null argument, so complain if it's strict.
         * Nothing bad would happen at runtime (you'd just get a null result),
         * but it's surely not what the user wants, so let's complain now.
         */
        if finalfnExtraArgs && func_strict(finalfn) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!("final function with extra arguments must not be declared STRICT")
            );
        }
    } else {
        /*
         * If no finalfn, aggregate result type is type of the state value
         */
        finaltype = aggTransType;
    }
    Assert!(OidIsValid(finaltype));

    /* handle the combinefn, if supplied */
    if !aggcombinefnName.is_null() {
        let mut combineType: Oid = 0;

        /*
         * Combine function must have 2 arguments, each of which is the trans
         * type.  VARIADIC doesn't affect it.
         */
        fnArgs[0] = aggTransType;
        fnArgs[1] = aggTransType;

        combinefn = lookup_agg_function(
            aggcombinefnName,
            2,
            fnArgs.as_mut_ptr(),
            InvalidOid,
            &raw mut combineType,
        );

        /* Ensure the return type matches the aggregate's trans type */
        if combineType != aggTransType {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "return type of combine function %s is not %s",
                    NameListToString(aggcombinefnName),
                    format_type_be(aggTransType)
                )
            );
        }

        /*
         * A combine function to combine INTERNAL states must accept nulls and
         * ensure that the returned state is in the correct memory context. We
         * cannot directly check the latter, but we can check the former.
         */
        if aggTransType == INTERNALOID as Oid && func_strict(combinefn) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!(
                    "combine function with transition type %s must not be declared STRICT",
                    format_type_be(aggTransType)
                )
            );
        }
    }

    /*
     * Validate the serialization function, if present.
     */
    if !aggserialfnName.is_null() {
        /* signature is always serialize(internal) returns bytea */
        fnArgs[0] = INTERNALOID as Oid;

        serialfn = lookup_agg_function(
            aggserialfnName,
            1,
            fnArgs.as_mut_ptr(),
            InvalidOid,
            &raw mut rettype,
        );

        if rettype != BYTEAOID as Oid {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "return type of serialization function %s is not %s",
                    NameListToString(aggserialfnName),
                    format_type_be(BYTEAOID as Oid)
                )
            );
        }
    }

    /*
     * Validate the deserialization function, if present.
     */
    if !aggdeserialfnName.is_null() {
        /* signature is always deserialize(bytea, internal) returns internal */
        fnArgs[0] = BYTEAOID as Oid;
        fnArgs[1] = INTERNALOID as Oid; /* dummy argument for type safety */

        deserialfn = lookup_agg_function(
            aggdeserialfnName,
            2,
            fnArgs.as_mut_ptr(),
            InvalidOid,
            &raw mut rettype,
        );

        if rettype != INTERNALOID as Oid {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "return type of deserialization function %s is not %s",
                    NameListToString(aggdeserialfnName),
                    format_type_be(INTERNALOID as Oid)
                )
            );
        }
    }

    /*
     * If finaltype (i.e. aggregate return type) is polymorphic, inputs must
     * be polymorphic also, else parser will fail to deduce result type.
     * (Note: given the previous test on transtype and inputs, this cannot
     * happen, unless someone has snuck a finalfn definition into the catalogs
     * that itself violates the rule against polymorphic result with no
     * polymorphic input.)
     */
    detailmsg = check_valid_polymorphic_signature(finaltype, aggArgTypes, numArgs);
    if !detailmsg.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!("cannot determine result data type"),
            errdetail_internal!("%s", detailmsg)
        );
    }

    /*
     * Also, the return type can't be INTERNAL unless there's at least one
     * INTERNAL argument.  This is the same type-safety restriction we enforce
     * for regular functions, but at the level of aggregates.  We must test
     * this explicitly because we allow INTERNAL as the transtype.
     */
    detailmsg = check_valid_internal_signature(finaltype, aggArgTypes, numArgs);
    if !detailmsg.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
            errmsg!("unsafe use of pseudo-type \"internal\""),
            errdetail_internal!("%s", detailmsg)
        );
    }

    /*
     * If a moving-aggregate implementation is supplied, look up its finalfn
     * if any, and check that the implied aggregate result type matches the
     * plain implementation.
     */
    if OidIsValid(aggmTransType) {
        /* handle finalfn, if supplied */
        if !aggmfinalfnName.is_null() {
            /*
             * The arguments are figured the same way as for the regular
             * finalfn, but using aggmTransType and mfinalfnExtraArgs.
             */
            let mut ffnVariadicArgType: Oid = variadicArgType;

            fnArgs[0] = aggmTransType;
            memcpy(
                fnArgs.as_mut_ptr().add(1) as *mut c_void,
                aggArgTypes as *const c_void,
                (numArgs as usize).wrapping_mul(size_of::<Oid>()),
            );
            if mfinalfnExtraArgs {
                nargs_finalfn = numArgs + 1;
            } else {
                nargs_finalfn = numDirectArgs + 1;
                if numDirectArgs < numArgs {
                    /* variadic argument doesn't affect finalfn */
                    ffnVariadicArgType = InvalidOid;
                }
            }

            mfinalfn = lookup_agg_function(
                aggmfinalfnName,
                nargs_finalfn,
                fnArgs.as_mut_ptr(),
                ffnVariadicArgType,
                &raw mut rettype,
            );

            /* As above, check strictness if mfinalfnExtraArgs is given */
            if mfinalfnExtraArgs && func_strict(mfinalfn) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                    errmsg!("final function with extra arguments must not be declared STRICT")
                );
            }
        } else {
            /*
             * If no finalfn, aggregate result type is type of the state value
             */
            rettype = aggmTransType;
        }
        Assert!(OidIsValid(rettype));
        if rettype != finaltype {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!(
                    "moving-aggregate implementation returns type %s, but plain implementation returns type %s",
                    format_type_be(rettype),
                    format_type_be(finaltype)
                )
            );
        }
    }

    /* handle sortop, if supplied */
    if !aggsortopName.is_null() {
        if numArgs != 1 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!("sort operator can only be specified for single-argument aggregates")
            );
        }
        sortop = LookupOperName(
            null_mut(),
            aggsortopName,
            *aggArgTypes.add(0),
            *aggArgTypes.add(0),
            false,
            -1,
        );
    }

    /*
     * Validate the planner support function, if present.
     */
    if !aggsupportfuncName.is_null() {
        /* signature is always support(internal) returns internal */
        fnArgs[0] = INTERNALOID as Oid;

        supportfn = lookup_agg_function(
            aggsupportfuncName,
            1,
            fnArgs.as_mut_ptr(),
            InvalidOid,
            &raw mut rettype,
        );

        if rettype != INTERNALOID as Oid {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "return type of support function %s is not %s",
                    NameListToString(aggsupportfuncName),
                    format_type_be(INTERNALOID as Oid)
                )
            );
        }

        /*
         * Specifying a support function requires superuser, same as in CREATE
         * FUNCTION.
         */
        if !superuser() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!("must be superuser to specify a support function")
            );
        }
    }

    /*
     * permission checks on used types
     */
    i = 0;
    while i < numArgs {
        aclresult = object_aclcheck(
            TypeRelationId as Oid,
            *aggArgTypes.offset(i as isize),
            GetUserId(),
            ACL_USAGE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error_type(aclresult, *aggArgTypes.offset(i as isize));
        }
        i += 1;
    }

    aclresult = object_aclcheck(
        TypeRelationId as Oid,
        aggTransType,
        GetUserId(),
        ACL_USAGE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error_type(aclresult, aggTransType);
    }

    if OidIsValid(aggmTransType) {
        aclresult = object_aclcheck(
            TypeRelationId as Oid,
            aggmTransType,
            GetUserId(),
            ACL_USAGE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error_type(aclresult, aggmTransType);
        }
    }

    aclresult = object_aclcheck(
        TypeRelationId as Oid,
        finaltype,
        GetUserId(),
        ACL_USAGE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error_type(aclresult, finaltype);
    }

    /*
     * Everything looks okay.  Try to create the pg_proc entry for the
     * aggregate.  (This could fail if there's already a conflicting entry.)
     */

    myself = ProcedureCreate(
        aggName,
        aggNamespace,
        replace,                     /* maybe replacement */
        false,                       /* doesn't return a set */
        finaltype,                   /* returnType */
        GetUserId(),                 /* proowner */
        INTERNALlanguageId as Oid,   /* languageObjectId */
        InvalidOid,                  /* no validator */
        c"aggregate_dummy".as_ptr(), /* placeholder (no such proc) */
        null_mut(),                  /* probin */
        null_mut(),                  /* prosqlbody */
        PROKIND_AGGREGATE as c_char,
        false, /* security invoker (currently not
                * definable for agg) */
        false, /* isLeakProof */
        false, /* isStrict (not needed for agg) */
        PROVOLATILE_IMMUTABLE as c_char, /* volatility (not needed
                * for agg) */
        proparallel,
        parameterTypes,                        /* paramTypes */
        allParameterTypes,                     /* allParamTypes */
        parameterModes,                        /* parameterModes */
        parameterNames,                        /* parameterNames */
        parameterDefaults,                     /* parameterDefaults */
        PointerGetDatum::<c_void>(null_mut()), /* trftypes */
        NIL,                                   /* trfoids */
        PointerGetDatum::<c_void>(null_mut()), /* proconfig */
        supportfn,                             /* prosupport */
        1 as float4,                           /* procost */
        0 as float4,                           /* prorows */
    );
    procOid = myself.objectId;

    /*
     * Okay to create the pg_aggregate entry.
     */
    aggdesc = table_open(AggregateRelationId as Oid, RowExclusiveLock as LOCKMODE);
    tupDesc = (*aggdesc).rd_att;

    /* initialize nulls and values */
    i = 0;
    while i < Natts_pg_aggregate {
        nulls[i as usize] = false;
        values[i as usize] = 0 as Datum;
        replaces[i as usize] = true;
        i += 1;
    }
    values[(Anum_pg_aggregate_aggfnoid - 1) as usize] = ObjectIdGetDatum(procOid);
    values[(Anum_pg_aggregate_aggkind - 1) as usize] = CharGetDatum(aggKind);
    values[(Anum_pg_aggregate_aggnumdirectargs - 1) as usize] =
        Int16GetDatum(numDirectArgs as int16);
    values[(Anum_pg_aggregate_aggtransfn - 1) as usize] = ObjectIdGetDatum(transfn);
    values[(Anum_pg_aggregate_aggfinalfn - 1) as usize] = ObjectIdGetDatum(finalfn);
    values[(Anum_pg_aggregate_aggcombinefn - 1) as usize] = ObjectIdGetDatum(combinefn);
    values[(Anum_pg_aggregate_aggserialfn - 1) as usize] = ObjectIdGetDatum(serialfn);
    values[(Anum_pg_aggregate_aggdeserialfn - 1) as usize] = ObjectIdGetDatum(deserialfn);
    values[(Anum_pg_aggregate_aggmtransfn - 1) as usize] = ObjectIdGetDatum(mtransfn);
    values[(Anum_pg_aggregate_aggminvtransfn - 1) as usize] = ObjectIdGetDatum(minvtransfn);
    values[(Anum_pg_aggregate_aggmfinalfn - 1) as usize] = ObjectIdGetDatum(mfinalfn);
    values[(Anum_pg_aggregate_aggfinalextra - 1) as usize] = BoolGetDatum(finalfnExtraArgs);
    values[(Anum_pg_aggregate_aggmfinalextra - 1) as usize] = BoolGetDatum(mfinalfnExtraArgs);
    values[(Anum_pg_aggregate_aggfinalmodify - 1) as usize] = CharGetDatum(finalfnModify);
    values[(Anum_pg_aggregate_aggmfinalmodify - 1) as usize] = CharGetDatum(mfinalfnModify);
    values[(Anum_pg_aggregate_aggsortop - 1) as usize] = ObjectIdGetDatum(sortop);
    values[(Anum_pg_aggregate_aggtranstype - 1) as usize] = ObjectIdGetDatum(aggTransType);
    values[(Anum_pg_aggregate_aggtransspace - 1) as usize] = Int32GetDatum(aggTransSpace);
    values[(Anum_pg_aggregate_aggmtranstype - 1) as usize] = ObjectIdGetDatum(aggmTransType);
    values[(Anum_pg_aggregate_aggmtransspace - 1) as usize] = Int32GetDatum(aggmTransSpace);
    if !agginitval.is_null() {
        values[(Anum_pg_aggregate_agginitval - 1) as usize] = CStringGetTextDatum(agginitval);
    } else {
        nulls[(Anum_pg_aggregate_agginitval - 1) as usize] = true;
    }
    if !aggminitval.is_null() {
        values[(Anum_pg_aggregate_aggminitval - 1) as usize] = CStringGetTextDatum(aggminitval);
    } else {
        nulls[(Anum_pg_aggregate_aggminitval - 1) as usize] = true;
    }

    if replace {
        oldtup = SearchSysCache1(AGGFNOID, ObjectIdGetDatum(procOid));
    } else {
        oldtup = null_mut();
    }

    if HeapTupleIsValid(oldtup) {
        let oldagg: Form_pg_aggregate = GETSTRUCT(oldtup) as Form_pg_aggregate;

        /*
         * If we're replacing an existing entry, we need to validate that
         * we're not changing anything that would break callers. Specifically
         * we must not change aggkind or aggnumdirectargs, which affect how an
         * aggregate call is treated in parse analysis.
         */
        if aggKind != (*oldagg).aggkind {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("cannot change routine kind"),
                if (*oldagg).aggkind == AGGKIND_NORMAL as c_char {
                    errdetail!("\"%s\" is an ordinary aggregate function.", aggName)
                } else if (*oldagg).aggkind == AGGKIND_ORDERED_SET as c_char {
                    errdetail!("\"%s\" is an ordered-set aggregate.", aggName)
                } else if (*oldagg).aggkind == AGGKIND_HYPOTHETICAL as c_char {
                    errdetail!("\"%s\" is a hypothetical-set aggregate.", aggName)
                } else {
                    0
                }
            );
        }
        if numDirectArgs != (*oldagg).aggnumdirectargs as c_int {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!("cannot change number of direct arguments of an aggregate function")
            );
        }

        replaces[(Anum_pg_aggregate_aggfnoid - 1) as usize] = false;
        replaces[(Anum_pg_aggregate_aggkind - 1) as usize] = false;
        replaces[(Anum_pg_aggregate_aggnumdirectargs - 1) as usize] = false;

        tup = heap_modify_tuple(
            oldtup,
            tupDesc,
            values.as_ptr(),
            nulls.as_ptr(),
            replaces.as_ptr(),
        );
        CatalogTupleUpdate(aggdesc, &raw mut (*tup).t_self, tup);
        ReleaseSysCache(oldtup);
    } else {
        tup = heap_form_tuple(tupDesc, values.as_ptr(), nulls.as_ptr());
        CatalogTupleInsert(aggdesc, tup);
    }

    table_close(aggdesc, RowExclusiveLock as LOCKMODE);

    /*
     * Create dependencies for the aggregate (above and beyond those already
     * made by ProcedureCreate).  Note: we don't need an explicit dependency
     * on aggTransType since we depend on it indirectly through transfn.
     * Likewise for aggmTransType using the mtransfn, if it exists.
     *
     * If we're replacing an existing definition, ProcedureCreate deleted all
     * our existing dependencies, so we have to do the same things here either
     * way.
     */

    addrs = new_object_addresses();

    /* Depends on transition function */
    ObjectAddressSet(referenced.as_mut_ptr(), ProcedureRelationId as Oid, transfn);
    add_exact_object_address(referenced.as_ptr(), addrs);

    /* Depends on final function, if any */
    if OidIsValid(finalfn) {
        ObjectAddressSet(referenced.as_mut_ptr(), ProcedureRelationId as Oid, finalfn);
        add_exact_object_address(referenced.as_ptr(), addrs);
    }

    /* Depends on combine function, if any */
    if OidIsValid(combinefn) {
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            ProcedureRelationId as Oid,
            combinefn,
        );
        add_exact_object_address(referenced.as_ptr(), addrs);
    }

    /* Depends on serialization function, if any */
    if OidIsValid(serialfn) {
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            ProcedureRelationId as Oid,
            serialfn,
        );
        add_exact_object_address(referenced.as_ptr(), addrs);
    }

    /* Depends on deserialization function, if any */
    if OidIsValid(deserialfn) {
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            ProcedureRelationId as Oid,
            deserialfn,
        );
        add_exact_object_address(referenced.as_ptr(), addrs);
    }

    /* Depends on forward transition function, if any */
    if OidIsValid(mtransfn) {
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            ProcedureRelationId as Oid,
            mtransfn,
        );
        add_exact_object_address(referenced.as_ptr(), addrs);
    }

    /* Depends on inverse transition function, if any */
    if OidIsValid(minvtransfn) {
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            ProcedureRelationId as Oid,
            minvtransfn,
        );
        add_exact_object_address(referenced.as_ptr(), addrs);
    }

    /* Depends on final function, if any */
    if OidIsValid(mfinalfn) {
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            ProcedureRelationId as Oid,
            mfinalfn,
        );
        add_exact_object_address(referenced.as_ptr(), addrs);
    }

    /* Depends on sort operator, if any */
    if OidIsValid(sortop) {
        ObjectAddressSet(referenced.as_mut_ptr(), OperatorRelationId as Oid, sortop);
        add_exact_object_address(referenced.as_ptr(), addrs);
    }

    record_object_address_dependencies(&raw const myself, addrs, DEPENDENCY_NORMAL);
    free_object_addresses(addrs);
    myself
}

/*
 * lookup_agg_function
 * common code for finding aggregate support functions
 *
 * fnName: possibly-schema-qualified function name
 * nargs, input_types: expected function argument types
 * variadicArgType: type of variadic argument if any, else InvalidOid
 *
 * Returns OID of function, and stores its return type into *rettype
 *
 * NB: must not scribble on input_types[], as we may re-use those
 */
unsafe fn lookup_agg_function(
    fnName: *mut List,
    nargs: c_int,
    input_types: *mut Oid,
    variadicArgType: Oid,
    rettype: *mut Oid,
) -> Oid {
    pg_func!(lookup_agg_function);
    let mut fnOid: Oid = 0;
    let mut retset: bool = false;
    let mut nvargs: c_int = 0;
    let mut vatype: Oid = 0;
    let mut true_oid_array: *mut Oid = null_mut();
    let fdresult: FuncDetailCode;
    let mut fgc_flags: c_int = 0;
    let aclresult: AclResult;
    let mut i: c_int;

    /*
     * func_get_detail looks up the function in the catalogs, does
     * disambiguation for polymorphic functions, handles inheritance, and
     * returns the funcid and type and set or singleton status of the
     * function's return value.  it also returns the true argument types to
     * the function.
     */
    fdresult = func_get_detail(
        fnName,
        NIL,
        NIL,
        nargs,
        input_types,
        false,
        false,
        false,
        &raw mut fgc_flags,
        &raw mut fnOid,
        rettype,
        &raw mut retset,
        &raw mut nvargs,
        &raw mut vatype,
        &raw mut true_oid_array,
        null_mut(),
    );

    /* only valid case is a normal function not returning a set */
    if fdresult != FUNCDETAIL_NORMAL || !OidIsValid(fnOid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!(
                "function %s does not exist",
                func_signature_string(fnName, nargs, NIL, input_types)
            )
        );
    }
    if retset {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!(
                "function %s returns a set",
                func_signature_string(fnName, nargs, NIL, input_types)
            )
        );
    }

    /*
     * If the agg is declared to take VARIADIC ANY, the underlying functions
     * had better be declared that way too, else they may receive too many
     * parameters; but func_get_detail would have been happy with plain ANY.
     * (Probably nothing very bad would happen, but it wouldn't work as the
     * user expects.)  Other combinations should work without any special
     * pushups, given that we told func_get_detail not to expand VARIADIC.
     */
    if variadicArgType == ANYOID as Oid && vatype != ANYOID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!(
                "function %s must accept VARIADIC ANY to be used in this aggregate",
                func_signature_string(fnName, nargs, NIL, input_types)
            )
        );
    }

    /*
     * If there are any polymorphic types involved, enforce consistency, and
     * possibly refine the result type.  It's OK if the result is still
     * polymorphic at this point, though.
     */
    *rettype = enforce_generic_type_consistency(input_types, true_oid_array, nargs, *rettype, true);

    /*
     * func_get_detail will find functions requiring run-time argument type
     * coercion, but nodeAgg.c isn't prepared to deal with that
     */
    i = 0;
    while i < nargs {
        if !IsBinaryCoercible(
            *input_types.offset(i as isize),
            *true_oid_array.offset(i as isize),
        ) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "function %s requires run-time type coercion",
                    func_signature_string(fnName, nargs, NIL, true_oid_array)
                )
            );
        }
        i += 1;
    }

    /* Check aggregate creator has permission to call the function */
    aclresult = object_aclcheck(
        ProcedureRelationId as Oid,
        fnOid,
        GetUserId(),
        ACL_EXECUTE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_FUNCTION, get_func_name(fnOid));
    }

    fnOid
}
