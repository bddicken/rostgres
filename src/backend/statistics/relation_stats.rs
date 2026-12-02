/*-------------------------------------------------------------------------
 * relation_stats.rs
 *
 *	  PostgreSQL relation statistics manipulation
 *
 * Code supporting the direct import of relation statistics, similar to
 * what is done by the ANALYZE command.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *       src/backend/statistics/relation_stats.rs
 *
 * Ported from relation_stats.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_short, c_void};
use core::ptr::{null, null_mut};

use pg_sys::libc::{isinf, isnan};
use pg_sys::*;

pg_check_decl!(pg_clear_relation_stats(_));
pg_check_decl!(pg_restore_relation_stats(_));
pg_check_decl!(import_relation_statistics(_, _, _, _, _, _));

/*
 * Positional argument numbers, names, and types for
 * relation_statistics_update().
 */

/* enum relation_stats_argnum */
const RELSCHEMA_ARG: c_int = 0;
const RELNAME_ARG: c_int = 1;
const RELPAGES_ARG: c_int = 2;
const RELTUPLES_ARG: c_int = 3;
const RELALLVISIBLE_ARG: c_int = 4;
const RELALLFROZEN_ARG: c_int = 5;
const NUM_RELATION_STATS_ARGS: c_int = 6;

static mut relarginfo: [StatsArgInfo; NUM_RELATION_STATS_ARGS as usize + 1] = [
    /* [RELSCHEMA_ARG] */
    StatsArgInfo {
        argname: c"schemaname".as_ptr(),
        argtype: TEXTOID as Oid,
    },
    /* [RELNAME_ARG] */
    StatsArgInfo {
        argname: c"relname".as_ptr(),
        argtype: TEXTOID as Oid,
    },
    /* [RELPAGES_ARG] */
    StatsArgInfo {
        argname: c"relpages".as_ptr(),
        argtype: INT4OID as Oid,
    },
    /* [RELTUPLES_ARG] */
    StatsArgInfo {
        argname: c"reltuples".as_ptr(),
        argtype: FLOAT4OID as Oid,
    },
    /* [RELALLVISIBLE_ARG] */
    StatsArgInfo {
        argname: c"relallvisible".as_ptr(),
        argtype: INT4OID as Oid,
    },
    /* [RELALLFROZEN_ARG] */
    StatsArgInfo {
        argname: c"relallfrozen".as_ptr(),
        argtype: INT4OID as Oid,
    },
    /* [NUM_RELATION_STATS_ARGS] = {0} */
    StatsArgInfo {
        argname: null(),
        argtype: 0,
    },
];

/* Address of fcinfo->args[n]. */
#[inline(always)]
unsafe fn fcinfo_arg(fcinfo: FunctionCallInfo, n: usize) -> *mut NullableDatum {
    (&raw mut (*fcinfo).args).cast::<NullableDatum>().add(n)
}

/*
 * Internal function for modifying statistics for a relation.
 */
unsafe fn relation_statistics_update(fcinfo: FunctionCallInfo) -> bool {
    pg_func!(relation_statistics_update);
    let nspname: *mut c_char;
    let relname: *mut c_char;
    let reloid: Oid;
    let mut locked_table: Oid = InvalidOid;

    stats_check_required_arg(
        fcinfo,
        &raw mut relarginfo as *mut StatsArgInfo,
        RELSCHEMA_ARG,
    );
    stats_check_required_arg(
        fcinfo,
        &raw mut relarginfo as *mut StatsArgInfo,
        RELNAME_ARG,
    );

    nspname = TextDatumGetCString(PG_GETARG_DATUM(fcinfo, RELSCHEMA_ARG as usize));
    relname = TextDatumGetCString(PG_GETARG_DATUM(fcinfo, RELNAME_ARG as usize));

    if RecoveryInProgress() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("recovery is in progress"),
            errhint!("Statistics cannot be modified during recovery.")
        );
    }

    reloid = RangeVarGetRelidExtended(
        makeRangeVar(nspname, relname, -1),
        ShareUpdateExclusiveLock,
        0,
        Some(RangeVarCallbackForStats),
        &raw mut locked_table as *mut c_void,
    );

    relation_statistics_update_internal(reloid, fcinfo)
}

/*
 * Workhorse function for relation_statistics_update.
 */
unsafe fn relation_statistics_update_internal(reloid: Oid, fcinfo: FunctionCallInfo) -> bool {
    pg_func!(relation_statistics_update_internal);
    let mut relpages: BlockNumber = 0;
    let mut update_relpages: bool = false;
    let mut reltuples: float4 = 0.0;
    let mut update_reltuples: bool = false;
    let mut relallvisible: BlockNumber = 0;
    let mut update_relallvisible: bool = false;
    let mut relallfrozen: BlockNumber = 0;
    let mut update_relallfrozen: bool = false;
    let crel: Relation;
    let ctup: HeapTuple;
    let pgcform: Form_pg_class;
    let mut replaces: [c_int; 4] = [0; 4];
    let mut values: [Datum; 4] = [0; 4];
    let nulls: [bool; 4] = [false; 4];
    let mut nreplaces: c_int = 0;
    let mut result: bool = true;

    if !PG_ARGISNULL(fcinfo, RELPAGES_ARG as usize) {
        relpages = PG_GETARG_UINT32(fcinfo, RELPAGES_ARG as usize);
        update_relpages = true;
    }

    if !PG_ARGISNULL(fcinfo, RELTUPLES_ARG as usize) {
        reltuples = PG_GETARG_FLOAT4(fcinfo, RELTUPLES_ARG as usize);
        if isnan(reltuples as f64) != 0 || isinf(reltuples as f64) != 0 {
            ereport!(
                WARNING,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "argument \"%s\" must be a finite value",
                    c"reltuples".as_ptr()
                )
            );
            result = false;
        } else if (reltuples as f64) < -1.0 {
            ereport!(
                WARNING,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "argument \"%s\" must not be less than -1.0",
                    c"reltuples".as_ptr()
                )
            );
            result = false;
        } else {
            update_reltuples = true;
        }
    }

    if !PG_ARGISNULL(fcinfo, RELALLVISIBLE_ARG as usize) {
        relallvisible = PG_GETARG_UINT32(fcinfo, RELALLVISIBLE_ARG as usize);
        update_relallvisible = true;
    }

    if !PG_ARGISNULL(fcinfo, RELALLFROZEN_ARG as usize) {
        relallfrozen = PG_GETARG_UINT32(fcinfo, RELALLFROZEN_ARG as usize);
        update_relallfrozen = true;
    }

    /*
     * Take RowExclusiveLock on pg_class, consistent with
     * vac_update_relstats().
     */
    crel = table_open(RelationRelationId as Oid, RowExclusiveLock);

    ctup = SearchSysCache1(RELOID, ObjectIdGetDatum(reloid));
    if !HeapTupleIsValid(ctup) {
        elog!(ERROR, "pg_class entry for relid %u not found", reloid);
    }

    pgcform = GETSTRUCT(ctup) as Form_pg_class;

    /* nreplaces is at most 4: each of the four blocks adds one at most */
    if update_relpages && relpages != (*pgcform).relpages as BlockNumber {
        replaces[nreplaces as usize] = Anum_pg_class_relpages;
        values[nreplaces as usize] = UInt32GetDatum(relpages);
        nreplaces += 1;
    }

    if update_reltuples && reltuples != (*pgcform).reltuples {
        replaces[nreplaces as usize] = Anum_pg_class_reltuples;
        values[nreplaces as usize] = Float4GetDatum(reltuples);
        nreplaces += 1;
    }

    if update_relallvisible && relallvisible != (*pgcform).relallvisible as BlockNumber {
        replaces[nreplaces as usize] = Anum_pg_class_relallvisible;
        values[nreplaces as usize] = UInt32GetDatum(relallvisible);
        nreplaces += 1;
    }

    if update_relallfrozen && relallfrozen != (*pgcform).relallfrozen as BlockNumber {
        replaces[nreplaces as usize] = Anum_pg_class_relallfrozen;
        values[nreplaces as usize] = UInt32GetDatum(relallfrozen);
        nreplaces += 1;
    }

    if nreplaces > 0 {
        let tupdesc: TupleDesc = RelationGetDescr(crel);
        let newtup: HeapTuple;

        newtup = heap_modify_tuple_by_cols(
            ctup,
            tupdesc,
            nreplaces,
            replaces.as_ptr(),
            values.as_ptr(),
            nulls.as_ptr(),
        );
        CatalogTupleUpdate(crel, &raw mut (*newtup).t_self, newtup);
        heap_freetuple(newtup);
    }

    ReleaseSysCache(ctup);

    /* release the lock, consistent with vac_update_relstats() */
    table_close(crel, RowExclusiveLock);

    CommandCounterIncrement();

    result
}

/*
 * Clear statistics for a given pg_class entry; that is, set back to initial
 * stats for a newly-created table.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_clear_relation_stats(fcinfo: FunctionCallInfo) -> Datum {
    LOCAL_FCINFO!(newfcinfo, 6);

    InitFunctionCallInfoData(newfcinfo, null_mut(), 6, InvalidOid, null_mut(), null_mut());

    (*fcinfo_arg(newfcinfo, 0)).value = PG_GETARG_DATUM(fcinfo, 0);
    (*fcinfo_arg(newfcinfo, 0)).isnull = PG_ARGISNULL(fcinfo, 0);
    (*fcinfo_arg(newfcinfo, 1)).value = PG_GETARG_DATUM(fcinfo, 1);
    (*fcinfo_arg(newfcinfo, 1)).isnull = PG_ARGISNULL(fcinfo, 1);
    (*fcinfo_arg(newfcinfo, 2)).value = UInt32GetDatum(0);
    (*fcinfo_arg(newfcinfo, 2)).isnull = false;
    (*fcinfo_arg(newfcinfo, 3)).value = Float4GetDatum(-1.0);
    (*fcinfo_arg(newfcinfo, 3)).isnull = false;
    (*fcinfo_arg(newfcinfo, 4)).value = UInt32GetDatum(0);
    (*fcinfo_arg(newfcinfo, 4)).isnull = false;
    (*fcinfo_arg(newfcinfo, 5)).value = UInt32GetDatum(0);
    (*fcinfo_arg(newfcinfo, 5)).isnull = false;

    relation_statistics_update(newfcinfo);
    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_restore_relation_stats(fcinfo: FunctionCallInfo) -> Datum {
    LOCAL_FCINFO!(positional_fcinfo, NUM_RELATION_STATS_ARGS);
    let mut result: bool = true;

    InitFunctionCallInfoData(
        positional_fcinfo,
        null_mut(),
        NUM_RELATION_STATS_ARGS as c_short,
        InvalidOid,
        null_mut(),
        null_mut(),
    );

    if !stats_fill_fcinfo_from_arg_pairs(
        fcinfo,
        positional_fcinfo,
        &raw mut relarginfo as *mut StatsArgInfo,
    ) {
        result = false;
    }

    if !relation_statistics_update(positional_fcinfo) {
        result = false;
    }

    BoolGetDatum(result)
}

/*
 * Import relation statistics from NullableDatum inputs for all statistical
 * values.
 *
 * For now, the 'version' argument is ignored. In the future it can be used
 * to interpret older statistics properly.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn import_relation_statistics(
    rel: Relation,
    version: *const NullableDatum,
    relpages: *const NullableDatum,
    reltuples: *const NullableDatum,
    relallvisible: *const NullableDatum,
    relallfrozen: *const NullableDatum,
) -> bool {
    LOCAL_FCINFO!(newfcinfo, NUM_RELATION_STATS_ARGS);

    Assert!(!relpages.is_null());
    Assert!(!reltuples.is_null());
    Assert!(!relallvisible.is_null());
    Assert!(!relallfrozen.is_null());

    InitFunctionCallInfoData(
        newfcinfo,
        null_mut(),
        NUM_RELATION_STATS_ARGS as c_short,
        InvalidOid,
        null_mut(),
        null_mut(),
    );

    (*fcinfo_arg(newfcinfo, RELSCHEMA_ARG as usize)).value =
        CStringGetTextDatum(get_namespace_name(RelationGetNamespace(rel)));
    (*fcinfo_arg(newfcinfo, RELSCHEMA_ARG as usize)).isnull = false;
    (*fcinfo_arg(newfcinfo, RELNAME_ARG as usize)).value =
        CStringGetTextDatum(RelationGetRelationName(rel));
    (*fcinfo_arg(newfcinfo, RELNAME_ARG as usize)).isnull = false;

    *fcinfo_arg(newfcinfo, RELPAGES_ARG as usize) = *relpages;
    *fcinfo_arg(newfcinfo, RELTUPLES_ARG as usize) = *reltuples;
    *fcinfo_arg(newfcinfo, RELALLVISIBLE_ARG as usize) = *relallvisible;
    *fcinfo_arg(newfcinfo, RELALLFROZEN_ARG as usize) = *relallfrozen;

    relation_statistics_update_internal(RelationGetRelid(rel), newfcinfo)
}
