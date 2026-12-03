/*-------------------------------------------------------------------------
 *
 * amapi.rs
 *	  Support routines for API for Postgres index access methods.
 *
 * Copyright (c) 2015-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/index/amapi.rs
 *
 * Ported from amapi.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint};

use pg_sys::*;

pg_check_decl!(GetIndexAmRoutine(_));
pg_check_decl!(GetIndexAmRoutineByAmId(_, _));
pg_check_decl!(IndexAmTranslateStrategy(_, _, _, _));
pg_check_decl!(IndexAmTranslateCompareType(_, _, _, _));
pg_check_decl!(amvalidate(_));

/*
 * GetIndexAmRoutine - call the specified access method handler routine to get
 * its IndexAmRoutine struct, which we expect to be statically allocated.
 *
 * Note that if the amhandler function is built-in, this will not involve
 * any catalog access.  It's therefore safe to use this while bootstrapping
 * indexes for the system catalogs.  relcache.c relies on that.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetIndexAmRoutine(amhandler: Oid) -> *const IndexAmRoutine {
    pg_func!(GetIndexAmRoutine);
    let datum: Datum;
    let routine: *const IndexAmRoutine;

    datum = OidFunctionCall0(amhandler);
    routine = DatumGetPointer(datum) as *const IndexAmRoutine;

    if routine.is_null() || !IsA(routine, T_IndexAmRoutine) {
        elog!(
            ERROR,
            "index access method handler function %u did not return an IndexAmRoutine struct",
            amhandler
        );
    }

    /* Assert that all required callbacks are present. */
    Assert!((*routine).ambuild.is_some());
    Assert!((*routine).ambuildempty.is_some());
    Assert!((*routine).aminsert.is_some());
    Assert!((*routine).ambulkdelete.is_some());
    Assert!((*routine).amvacuumcleanup.is_some());
    Assert!((*routine).amcostestimate.is_some());
    Assert!((*routine).amoptions.is_some());
    Assert!((*routine).amvalidate.is_some());
    Assert!((*routine).ambeginscan.is_some());
    Assert!((*routine).amrescan.is_some());
    Assert!((*routine).amendscan.is_some());

    routine
}

/*
 * GetIndexAmRoutineByAmId - look up the handler of the index access method
 * with the given OID, and get its IndexAmRoutine struct.
 *
 * If the given OID isn't a valid index access method, returns NULL if
 * noerror is true, else throws error.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetIndexAmRoutineByAmId(
    amoid: Oid,
    noerror: bool,
) -> *const IndexAmRoutine {
    pg_func!(GetIndexAmRoutineByAmId);
    let tuple: HeapTuple;
    let amform: Form_pg_am;
    let amhandler: regproc;

    /* Get handler function OID for the access method */
    tuple = SearchSysCache1(AMOID, ObjectIdGetDatum(amoid));
    if !HeapTupleIsValid(tuple) {
        if noerror {
            return core::ptr::null();
        }
        elog!(ERROR, "cache lookup failed for access method %u", amoid);
    }
    amform = GETSTRUCT(tuple) as Form_pg_am;

    /* Check if it's an index access method as opposed to some other AM */
    if (*amform).amtype != AMTYPE_INDEX as c_char {
        if noerror {
            ReleaseSysCache(tuple);
            return core::ptr::null();
        }
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "access method \"%s\" is not of type %s",
                NameStr(&raw mut (*amform).amname),
                c"INDEX".as_ptr()
            )
        );
    }

    amhandler = (*amform).amhandler;

    /* Complain if handler OID is invalid */
    if !RegProcedureIsValid(amhandler) {
        if noerror {
            ReleaseSysCache(tuple);
            return core::ptr::null();
        }
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "index access method \"%s\" does not have a handler",
                NameStr(&raw mut (*amform).amname)
            )
        );
    }

    ReleaseSysCache(tuple);

    /* And finally, call the handler function to get the API struct. */
    GetIndexAmRoutine(amhandler)
}

/*
 * IndexAmTranslateStrategy - given an access method and strategy, get the
 * corresponding compare type.
 *
 * If missing_ok is false, throw an error if no compare type is found.  If
 * true, just return COMPARE_INVALID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn IndexAmTranslateStrategy(
    strategy: StrategyNumber,
    amoid: Oid,
    opfamily: Oid,
    missing_ok: bool,
) -> CompareType {
    pg_func!(IndexAmTranslateStrategy);
    let result: CompareType;
    let amroutine: *const IndexAmRoutine;

    /* shortcut for common case */
    /* StrategyNumber (uint16) is promoted to int against the int constant */
    if amoid == BTREE_AM_OID as Oid
        && (strategy > InvalidStrategy && strategy as c_int <= BTMaxStrategyNumber as c_int)
    {
        return strategy as CompareType;
    }

    amroutine = GetIndexAmRoutineByAmId(amoid, false);
    if (*amroutine).amtranslatestrategy.is_some() {
        result = (*amroutine).amtranslatestrategy.unwrap_unchecked()(strategy, opfamily);
    } else {
        result = COMPARE_INVALID;
    }

    if !missing_ok && result == COMPARE_INVALID {
        elog!(
            ERROR,
            "could not translate strategy number %d for index AM %u",
            strategy as c_int,
            amoid
        );
    }

    result
}

/*
 * IndexAmTranslateCompareType - given an access method and compare type, get
 * the corresponding strategy number.
 *
 * If missing_ok is false, throw an error if no strategy is found correlating
 * to the given cmptype.  If true, just return InvalidStrategy.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn IndexAmTranslateCompareType(
    cmptype: CompareType,
    amoid: Oid,
    opfamily: Oid,
    missing_ok: bool,
) -> StrategyNumber {
    pg_func!(IndexAmTranslateCompareType);
    let result: StrategyNumber;
    let amroutine: *const IndexAmRoutine;

    /* shortcut for common case */
    if amoid == BTREE_AM_OID as Oid && (cmptype > COMPARE_INVALID && cmptype <= COMPARE_GT) {
        return cmptype as StrategyNumber;
    }

    amroutine = GetIndexAmRoutineByAmId(amoid, false);
    if (*amroutine).amtranslatecmptype.is_some() {
        result = (*amroutine).amtranslatecmptype.unwrap_unchecked()(cmptype, opfamily);
    } else {
        result = InvalidStrategy;
    }

    if !missing_ok && result == InvalidStrategy {
        elog!(
            ERROR,
            "could not translate compare type %u for index AM %u",
            cmptype as c_uint,
            amoid
        );
    }

    result
}

/*
 * Ask appropriate access method to validate the specified opclass.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn amvalidate(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(amvalidate);
    let opclassoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: bool;
    let classtup: HeapTuple;
    let classform: Form_pg_opclass;
    let amoid: Oid;
    let amroutine: *const IndexAmRoutine;

    classtup = SearchSysCache1(CLAOID, ObjectIdGetDatum(opclassoid));
    if !HeapTupleIsValid(classtup) {
        elog!(
            ERROR,
            "cache lookup failed for operator class %u",
            opclassoid
        );
    }
    classform = GETSTRUCT(classtup) as Form_pg_opclass;

    amoid = (*classform).opcmethod;

    ReleaseSysCache(classtup);

    amroutine = GetIndexAmRoutineByAmId(amoid, false);

    if (*amroutine).amvalidate.is_none() {
        elog!(
            ERROR,
            "function amvalidate is not defined for index access method %u",
            amoid
        );
    }

    result = (*amroutine).amvalidate.unwrap_unchecked()(opclassoid);

    BoolGetDatum(result)
}
