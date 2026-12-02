/*-------------------------------------------------------------------------
 * attribute_stats.rs
 *
 *	  PostgreSQL relation attribute statistics manipulation.
 *
 * Code supporting the direct import of relation attribute statistics, similar
 * to what is done by the ANALYZE command.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *       src/backend/statistics/attribute_stats.rs
 *
 * Ported from attribute_stats.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_short, c_void};
use core::mem::MaybeUninit;
use core::ptr::{null, null_mut};

use pg_sys::*;

pg_check_decl!(pg_clear_attribute_stats(_));
pg_check_decl!(pg_restore_attribute_stats(_));
pg_check_decl!(import_attribute_statistics(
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
pg_check_decl!(delete_attribute_statistics(_, _, _));

/*
 * Positional argument numbers, names, and types for
 * attribute_statistics_update() and pg_restore_attribute_stats().
 */

/* enum attribute_stats_argnum */
const ATTRELSCHEMA_ARG: c_int = 0;
const ATTRELNAME_ARG: c_int = 1;
const ATTNAME_ARG: c_int = 2;
const ATTNUM_ARG: c_int = 3;
const INHERITED_ARG: c_int = 4;
const NULL_FRAC_ARG: c_int = 5;
const AVG_WIDTH_ARG: c_int = 6;
const N_DISTINCT_ARG: c_int = 7;
const MOST_COMMON_VALS_ARG: c_int = 8;
const MOST_COMMON_FREQS_ARG: c_int = 9;
const HISTOGRAM_BOUNDS_ARG: c_int = 10;
const CORRELATION_ARG: c_int = 11;
const MOST_COMMON_ELEMS_ARG: c_int = 12;
const MOST_COMMON_ELEM_FREQS_ARG: c_int = 13;
const ELEM_COUNT_HISTOGRAM_ARG: c_int = 14;
const RANGE_LENGTH_HISTOGRAM_ARG: c_int = 15;
const RANGE_EMPTY_FRAC_ARG: c_int = 16;
const RANGE_BOUNDS_HISTOGRAM_ARG: c_int = 17;
const NUM_ATTRIBUTE_STATS_ARGS: c_int = 18;

static mut attarginfo: [StatsArgInfo; NUM_ATTRIBUTE_STATS_ARGS as usize + 1] = [
    /* [ATTRELSCHEMA_ARG] */
    StatsArgInfo {
        argname: c"schemaname".as_ptr(),
        argtype: TEXTOID as Oid,
    },
    /* [ATTRELNAME_ARG] */
    StatsArgInfo {
        argname: c"relname".as_ptr(),
        argtype: TEXTOID as Oid,
    },
    /* [ATTNAME_ARG] */
    StatsArgInfo {
        argname: c"attname".as_ptr(),
        argtype: TEXTOID as Oid,
    },
    /* [ATTNUM_ARG] */
    StatsArgInfo {
        argname: c"attnum".as_ptr(),
        argtype: INT2OID as Oid,
    },
    /* [INHERITED_ARG] */
    StatsArgInfo {
        argname: c"inherited".as_ptr(),
        argtype: BOOLOID as Oid,
    },
    /* [NULL_FRAC_ARG] */
    StatsArgInfo {
        argname: c"null_frac".as_ptr(),
        argtype: FLOAT4OID as Oid,
    },
    /* [AVG_WIDTH_ARG] */
    StatsArgInfo {
        argname: c"avg_width".as_ptr(),
        argtype: INT4OID as Oid,
    },
    /* [N_DISTINCT_ARG] */
    StatsArgInfo {
        argname: c"n_distinct".as_ptr(),
        argtype: FLOAT4OID as Oid,
    },
    /* [MOST_COMMON_VALS_ARG] */
    StatsArgInfo {
        argname: c"most_common_vals".as_ptr(),
        argtype: TEXTOID as Oid,
    },
    /* [MOST_COMMON_FREQS_ARG] */
    StatsArgInfo {
        argname: c"most_common_freqs".as_ptr(),
        argtype: FLOAT4ARRAYOID as Oid,
    },
    /* [HISTOGRAM_BOUNDS_ARG] */
    StatsArgInfo {
        argname: c"histogram_bounds".as_ptr(),
        argtype: TEXTOID as Oid,
    },
    /* [CORRELATION_ARG] */
    StatsArgInfo {
        argname: c"correlation".as_ptr(),
        argtype: FLOAT4OID as Oid,
    },
    /* [MOST_COMMON_ELEMS_ARG] */
    StatsArgInfo {
        argname: c"most_common_elems".as_ptr(),
        argtype: TEXTOID as Oid,
    },
    /* [MOST_COMMON_ELEM_FREQS_ARG] */
    StatsArgInfo {
        argname: c"most_common_elem_freqs".as_ptr(),
        argtype: FLOAT4ARRAYOID as Oid,
    },
    /* [ELEM_COUNT_HISTOGRAM_ARG] */
    StatsArgInfo {
        argname: c"elem_count_histogram".as_ptr(),
        argtype: FLOAT4ARRAYOID as Oid,
    },
    /* [RANGE_LENGTH_HISTOGRAM_ARG] */
    StatsArgInfo {
        argname: c"range_length_histogram".as_ptr(),
        argtype: TEXTOID as Oid,
    },
    /* [RANGE_EMPTY_FRAC_ARG] */
    StatsArgInfo {
        argname: c"range_empty_frac".as_ptr(),
        argtype: FLOAT4OID as Oid,
    },
    /* [RANGE_BOUNDS_HISTOGRAM_ARG] */
    StatsArgInfo {
        argname: c"range_bounds_histogram".as_ptr(),
        argtype: TEXTOID as Oid,
    },
    /* [NUM_ATTRIBUTE_STATS_ARGS] = {0} */
    StatsArgInfo {
        argname: null(),
        argtype: 0,
    },
];

/*
 * Positional argument numbers, names, and types for
 * pg_clear_attribute_stats().
 */

/* enum clear_attribute_stats_argnum */
const C_ATTRELSCHEMA_ARG: c_int = 0;
const C_ATTRELNAME_ARG: c_int = 1;
const C_ATTNAME_ARG: c_int = 2;
const C_INHERITED_ARG: c_int = 3;
const C_NUM_ATTRIBUTE_STATS_ARGS: c_int = 4;

static mut cleararginfo: [StatsArgInfo; C_NUM_ATTRIBUTE_STATS_ARGS as usize + 1] = [
    /* [C_ATTRELSCHEMA_ARG] */
    StatsArgInfo {
        argname: c"schemaname".as_ptr(),
        argtype: TEXTOID as Oid,
    },
    /* [C_ATTRELNAME_ARG] */
    StatsArgInfo {
        argname: c"relname".as_ptr(),
        argtype: TEXTOID as Oid,
    },
    /* [C_ATTNAME_ARG] */
    StatsArgInfo {
        argname: c"attname".as_ptr(),
        argtype: TEXTOID as Oid,
    },
    /* [C_INHERITED_ARG] */
    StatsArgInfo {
        argname: c"inherited".as_ptr(),
        argtype: BOOLOID as Oid,
    },
    /* [C_NUM_ATTRIBUTE_STATS_ARGS] = {0} */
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
 * Insert or Update Attribute Statistics
 *
 * See pg_statistic.h for an explanation of how each statistic kind is
 * stored. Custom statistics kinds are not supported.
 *
 * Depending on the statistics kind, we need to derive information from the
 * attribute for which we're storing the stats. For instance, the MCVs are
 * stored as an anyarray, and the representation of the array needs to store
 * the correct element type, which must be derived from the attribute.
 *
 * Major errors, such as the table not existing, the attribute not existing,
 * or a permissions failure are always reported at ERROR. Other errors, such
 * as a conversion failure on one statistic kind, are reported as a WARNING
 * and other statistic kinds may still be updated.
 */
unsafe fn attribute_statistics_update(fcinfo: FunctionCallInfo) -> bool {
    pg_func!(attribute_statistics_update);
    let nspname: *mut c_char;
    let relname: *mut c_char;
    let reloid: Oid;
    let attname: *mut c_char;
    let attnum: AttrNumber;
    let inherited: bool;
    let mut locked_table: Oid = InvalidOid;

    stats_check_required_arg(
        fcinfo,
        &raw mut attarginfo as *mut StatsArgInfo,
        ATTRELSCHEMA_ARG,
    );
    stats_check_required_arg(
        fcinfo,
        &raw mut attarginfo as *mut StatsArgInfo,
        ATTRELNAME_ARG,
    );

    nspname = TextDatumGetCString(PG_GETARG_DATUM(fcinfo, ATTRELSCHEMA_ARG as usize));
    relname = TextDatumGetCString(PG_GETARG_DATUM(fcinfo, ATTRELNAME_ARG as usize));

    if RecoveryInProgress() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("recovery is in progress"),
            errhint!("Statistics cannot be modified during recovery.")
        );
    }

    /* lock before looking up attribute */
    reloid = RangeVarGetRelidExtended(
        makeRangeVar(nspname, relname, -1),
        ShareUpdateExclusiveLock,
        0,
        Some(RangeVarCallbackForStats),
        &raw mut locked_table as *mut c_void,
    );

    /* user can specify either attname or attnum, but not both */
    if !PG_ARGISNULL(fcinfo, ATTNAME_ARG as usize) {
        if !PG_ARGISNULL(fcinfo, ATTNUM_ARG as usize) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "cannot specify both \"%s\" and \"%s\"",
                    c"attname".as_ptr(),
                    c"attnum".as_ptr()
                )
            );
        }
        attname = TextDatumGetCString(PG_GETARG_DATUM(fcinfo, ATTNAME_ARG as usize));
        attnum = get_attnum(reloid, attname);
        /* note that this test covers attisdropped cases too: */
        if attnum as c_int == InvalidAttrNumber {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                errmsg!(
                    "column \"%s\" of relation \"%s\" does not exist",
                    attname,
                    relname
                )
            );
        }
    } else if !PG_ARGISNULL(fcinfo, ATTNUM_ARG as usize) {
        attnum = PG_GETARG_INT16(fcinfo, ATTNUM_ARG as usize);
        attname = get_attname(reloid, attnum, true);
        /* annoyingly, get_attname doesn't check attisdropped */
        if attname.is_null() || !SearchSysCacheExistsAttName(reloid, attname) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                errmsg!(
                    "column %d of relation \"%s\" does not exist",
                    attnum as c_int,
                    relname
                )
            );
        }
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "must specify either \"%s\" or \"%s\"",
                c"attname".as_ptr(),
                c"attnum".as_ptr()
            )
        );
        /* attname = NULL; attnum = 0; keep compiler quiet */
    }

    if attnum < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot modify statistics on system column \"%s\"", attname)
        );
    }

    stats_check_required_arg(
        fcinfo,
        &raw mut attarginfo as *mut StatsArgInfo,
        INHERITED_ARG,
    );
    inherited = PG_GETARG_BOOL(fcinfo, INHERITED_ARG as usize);

    attribute_statistics_update_internal(reloid, attname, attnum, inherited, fcinfo)
}

/*
 * Workhorse function for attribute_statistics_update.
 */
unsafe fn attribute_statistics_update_internal(
    reloid: Oid,
    attname: *const c_char,
    attnum: AttrNumber,
    inherited: bool,
    fcinfo: FunctionCallInfo,
) -> bool {
    pg_func!(attribute_statistics_update_internal);
    let starel: Relation;
    let targetrel: Relation;
    let statup: HeapTuple;

    let mut atttypid: Oid = InvalidOid;
    /* uninitialized in the C */
    let mut atttypmod: int32 = 0;
    /* uninitialized in the C */
    let mut basetypcache: *mut TypeCacheEntry = null_mut();
    let mut atttypcoll: Oid = InvalidOid;
    let mut eq_opr: Oid = InvalidOid;
    let mut lt_opr: Oid = InvalidOid;

    let mut elemtypid: Oid = InvalidOid;
    let mut elem_eq_opr: Oid = InvalidOid;

    let mut bounds_typid: Oid = InvalidOid;

    /* filled in by fmgr_info */
    let mut array_in_fn = MaybeUninit::<FmgrInfo>::uninit();

    let mut do_mcv: bool = !PG_ARGISNULL(fcinfo, MOST_COMMON_FREQS_ARG as usize)
        && !PG_ARGISNULL(fcinfo, MOST_COMMON_VALS_ARG as usize);
    let mut do_histogram: bool = !PG_ARGISNULL(fcinfo, HISTOGRAM_BOUNDS_ARG as usize);
    let mut do_correlation: bool = !PG_ARGISNULL(fcinfo, CORRELATION_ARG as usize);
    let mut do_mcelem: bool = !PG_ARGISNULL(fcinfo, MOST_COMMON_ELEMS_ARG as usize)
        && !PG_ARGISNULL(fcinfo, MOST_COMMON_ELEM_FREQS_ARG as usize);
    let mut do_dechist: bool = !PG_ARGISNULL(fcinfo, ELEM_COUNT_HISTOGRAM_ARG as usize);
    let mut do_bounds_histogram: bool = !PG_ARGISNULL(fcinfo, RANGE_BOUNDS_HISTOGRAM_ARG as usize);
    let mut do_range_length_histogram: bool =
        !PG_ARGISNULL(fcinfo, RANGE_LENGTH_HISTOGRAM_ARG as usize)
            && !PG_ARGISNULL(fcinfo, RANGE_EMPTY_FRAC_ARG as usize);

    let mut values: [Datum; Natts_pg_statistic as usize] = [0; Natts_pg_statistic as usize];
    let mut nulls: [bool; Natts_pg_statistic as usize] = [false; Natts_pg_statistic as usize];
    let mut replaces: [bool; Natts_pg_statistic as usize] = [false; Natts_pg_statistic as usize];

    let mut result: bool = true;

    /*
     * Check argument sanity.  If some arguments are unusable, emit a WARNING
     * and skip the corresponding statistics kind, reporting back a failure.
     */

    if !stats_check_arg_array(
        fcinfo,
        &raw mut attarginfo as *mut StatsArgInfo,
        MOST_COMMON_FREQS_ARG,
    ) {
        do_mcv = false;
        result = false;
    }

    if !stats_check_arg_array(
        fcinfo,
        &raw mut attarginfo as *mut StatsArgInfo,
        MOST_COMMON_ELEM_FREQS_ARG,
    ) {
        do_mcelem = false;
        result = false;
    }
    if !stats_check_arg_array(
        fcinfo,
        &raw mut attarginfo as *mut StatsArgInfo,
        ELEM_COUNT_HISTOGRAM_ARG,
    ) {
        do_dechist = false;
        result = false;
    }

    if !stats_check_arg_pair(
        fcinfo,
        &raw mut attarginfo as *mut StatsArgInfo,
        MOST_COMMON_VALS_ARG,
        MOST_COMMON_FREQS_ARG,
    ) {
        do_mcv = false;
        result = false;
    }

    if !stats_check_arg_pair(
        fcinfo,
        &raw mut attarginfo as *mut StatsArgInfo,
        MOST_COMMON_ELEMS_ARG,
        MOST_COMMON_ELEM_FREQS_ARG,
    ) {
        do_mcelem = false;
        result = false;
    }

    if !stats_check_arg_pair(
        fcinfo,
        &raw mut attarginfo as *mut StatsArgInfo,
        RANGE_LENGTH_HISTOGRAM_ARG,
        RANGE_EMPTY_FRAC_ARG,
    ) {
        do_range_length_histogram = false;
        result = false;
    }

    /* derive information from attribute */
    statatt_get_type(
        reloid,
        attnum,
        &raw mut atttypid,
        &raw mut atttypmod,
        &raw mut basetypcache,
        &raw mut atttypcoll,
        &raw mut eq_opr,
        &raw mut lt_opr,
    );

    /* if needed, derive element type */
    if do_mcelem || do_dechist {
        if !statatt_get_elem_type(basetypcache, &raw mut elemtypid, &raw mut elem_eq_opr) {
            ereport!(
                WARNING,
                errmsg!("could not determine element type of column \"%s\"", attname),
                errdetail!(
                    "Cannot set %s or %s.",
                    c"STATISTIC_KIND_MCELEM".as_ptr(),
                    c"STATISTIC_KIND_DECHIST".as_ptr()
                )
            );
            elemtypid = InvalidOid;
            elem_eq_opr = InvalidOid;

            do_mcelem = false;
            do_dechist = false;
            result = false;
        }
    }

    /* histogram and correlation require less-than operator */
    if (do_histogram || do_correlation) && !OidIsValid(lt_opr) {
        ereport!(
            WARNING,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "could not determine less-than operator for column \"%s\"",
                attname
            ),
            errdetail!(
                "Cannot set %s or %s.",
                c"STATISTIC_KIND_HISTOGRAM".as_ptr(),
                c"STATISTIC_KIND_CORRELATION".as_ptr()
            )
        );

        do_histogram = false;
        do_correlation = false;
        result = false;
    }

    /* only range types can have range stats */
    if (do_range_length_histogram || do_bounds_histogram)
        && !statatt_get_range_type(basetypcache, &raw mut bounds_typid)
    {
        ereport!(
            WARNING,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("column \"%s\" is not a range type", attname),
            errdetail!(
                "Cannot set %s or %s.",
                c"STATISTIC_KIND_RANGE_LENGTH_HISTOGRAM".as_ptr(),
                c"STATISTIC_KIND_BOUNDS_HISTOGRAM".as_ptr()
            )
        );

        do_bounds_histogram = false;
        do_range_length_histogram = false;
        result = false;
    }

    /*
     * Parsing the input arrays below can run user-defined code (such as a
     * domain's CHECK constraint) that alters the column's type within our own
     * transaction, which our lock does not prevent.  Hold the relation open
     * so that such a reentrant ALTER TABLE is rejected by
     * CheckTableNotInUse().  NoLock is fine here as we already hold
     * ShareUpdateExclusiveLock on it.
     */
    targetrel = relation_open(reloid, NoLock);

    fmgr_info(F_ARRAY_IN as Oid, array_in_fn.as_mut_ptr());

    starel = table_open(StatisticRelationId as Oid, RowExclusiveLock);

    statup = SearchSysCache3(
        STATRELATTINH,
        ObjectIdGetDatum(reloid),
        Int16GetDatum(attnum),
        BoolGetDatum(inherited),
    );

    /* initialize from existing tuple if exists */
    if HeapTupleIsValid(statup) {
        heap_deform_tuple(
            statup,
            RelationGetDescr(starel),
            values.as_mut_ptr(),
            nulls.as_mut_ptr(),
        );
    } else {
        statatt_init_empty_tuple(
            reloid,
            attnum,
            inherited,
            values.as_mut_ptr(),
            nulls.as_mut_ptr(),
            replaces.as_mut_ptr(),
        );
    }

    /* if specified, set to argument values */
    if !PG_ARGISNULL(fcinfo, NULL_FRAC_ARG as usize) {
        values[(Anum_pg_statistic_stanullfrac - 1) as usize] =
            PG_GETARG_DATUM(fcinfo, NULL_FRAC_ARG as usize);
        replaces[(Anum_pg_statistic_stanullfrac - 1) as usize] = true;
    }
    if !PG_ARGISNULL(fcinfo, AVG_WIDTH_ARG as usize) {
        values[(Anum_pg_statistic_stawidth - 1) as usize] =
            PG_GETARG_DATUM(fcinfo, AVG_WIDTH_ARG as usize);
        replaces[(Anum_pg_statistic_stawidth - 1) as usize] = true;
    }
    if !PG_ARGISNULL(fcinfo, N_DISTINCT_ARG as usize) {
        values[(Anum_pg_statistic_stadistinct - 1) as usize] =
            PG_GETARG_DATUM(fcinfo, N_DISTINCT_ARG as usize);
        replaces[(Anum_pg_statistic_stadistinct - 1) as usize] = true;
    }

    /* STATISTIC_KIND_MCV */
    if do_mcv {
        /* uninitialized in the C; set by statatt_build_stavalues() */
        let mut converted: bool = false;
        let stanumbers: Datum = PG_GETARG_DATUM(fcinfo, MOST_COMMON_FREQS_ARG as usize);
        let stavalues: Datum = statatt_build_stavalues(
            c"most_common_vals".as_ptr(),
            array_in_fn.as_mut_ptr(),
            PG_GETARG_DATUM(fcinfo, MOST_COMMON_VALS_ARG as usize),
            atttypid,
            atttypmod,
            false,
            &raw mut converted,
        );

        if converted {
            let vals_arr: *mut ArrayType = DatumGetArrayTypeP(stavalues);
            let nums_arr: *mut ArrayType = DatumGetArrayTypeP(stanumbers);
            let nvals: c_int = *ARR_DIMS(vals_arr).offset(0);
            let nnums: c_int = *ARR_DIMS(nums_arr).offset(0);

            if nvals != nnums {
                ereport!(
                    WARNING,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "could not parse \"%s\": incorrect number of elements (same as \"%s\" required)",
                        c"most_common_vals".as_ptr(),
                        c"most_common_freqs".as_ptr()
                    )
                );
                result = false;
            } else {
                statatt_set_slot(
                    values.as_mut_ptr(),
                    nulls.as_mut_ptr(),
                    replaces.as_mut_ptr(),
                    STATISTIC_KIND_MCV as int16,
                    eq_opr,
                    atttypcoll,
                    stanumbers,
                    false,
                    stavalues,
                    false,
                );
            }
        } else {
            result = false;
        }
    }

    /* STATISTIC_KIND_HISTOGRAM */
    if do_histogram {
        let stavalues: Datum;
        let mut converted: bool = false;

        stavalues = statatt_build_stavalues(
            c"histogram_bounds".as_ptr(),
            array_in_fn.as_mut_ptr(),
            PG_GETARG_DATUM(fcinfo, HISTOGRAM_BOUNDS_ARG as usize),
            atttypid,
            atttypmod,
            false,
            &raw mut converted,
        );

        if converted {
            statatt_set_slot(
                values.as_mut_ptr(),
                nulls.as_mut_ptr(),
                replaces.as_mut_ptr(),
                STATISTIC_KIND_HISTOGRAM as int16,
                lt_opr,
                atttypcoll,
                0 as Datum,
                true,
                stavalues,
                false,
            );
        } else {
            result = false;
        }
    }

    /* STATISTIC_KIND_CORRELATION */
    if do_correlation {
        let mut elems: [Datum; 1] = [PG_GETARG_DATUM(fcinfo, CORRELATION_ARG as usize)];
        let arry: *mut ArrayType = construct_array_builtin(elems.as_mut_ptr(), 1, FLOAT4OID as Oid);
        let stanumbers: Datum = PointerGetDatum(arry);

        statatt_set_slot(
            values.as_mut_ptr(),
            nulls.as_mut_ptr(),
            replaces.as_mut_ptr(),
            STATISTIC_KIND_CORRELATION as int16,
            lt_opr,
            atttypcoll,
            stanumbers,
            false,
            0 as Datum,
            true,
        );
    }

    /* STATISTIC_KIND_MCELEM */
    if do_mcelem {
        let stanumbers: Datum = PG_GETARG_DATUM(fcinfo, MOST_COMMON_ELEM_FREQS_ARG as usize);
        let mut converted: bool = false;
        let stavalues: Datum;

        stavalues = statatt_build_stavalues(
            c"most_common_elems".as_ptr(),
            array_in_fn.as_mut_ptr(),
            PG_GETARG_DATUM(fcinfo, MOST_COMMON_ELEMS_ARG as usize),
            elemtypid,
            atttypmod,
            true,
            &raw mut converted,
        );

        if converted {
            statatt_set_slot(
                values.as_mut_ptr(),
                nulls.as_mut_ptr(),
                replaces.as_mut_ptr(),
                STATISTIC_KIND_MCELEM as int16,
                elem_eq_opr,
                atttypcoll,
                stanumbers,
                false,
                stavalues,
                false,
            );
        } else {
            result = false;
        }
    }

    /* STATISTIC_KIND_DECHIST */
    if do_dechist {
        let stanumbers: Datum = PG_GETARG_DATUM(fcinfo, ELEM_COUNT_HISTOGRAM_ARG as usize);

        statatt_set_slot(
            values.as_mut_ptr(),
            nulls.as_mut_ptr(),
            replaces.as_mut_ptr(),
            STATISTIC_KIND_DECHIST as int16,
            elem_eq_opr,
            atttypcoll,
            stanumbers,
            false,
            0 as Datum,
            true,
        );
    }

    /*
     * STATISTIC_KIND_BOUNDS_HISTOGRAM
     *
     * This stakind appears before STATISTIC_KIND_RANGE_LENGTH_HISTOGRAM even
     * though it is numerically greater, and all other stakinds appear in
     * numerical order. We duplicate this quirk for consistency.
     */
    if do_bounds_histogram {
        let mut converted: bool = false;
        let stavalues: Datum;

        Assert!(OidIsValid(bounds_typid));

        stavalues = statatt_build_stavalues(
            c"range_bounds_histogram".as_ptr(),
            array_in_fn.as_mut_ptr(),
            PG_GETARG_DATUM(fcinfo, RANGE_BOUNDS_HISTOGRAM_ARG as usize),
            bounds_typid,
            atttypmod,
            false,
            &raw mut converted,
        );

        if converted {
            statatt_set_slot(
                values.as_mut_ptr(),
                nulls.as_mut_ptr(),
                replaces.as_mut_ptr(),
                STATISTIC_KIND_BOUNDS_HISTOGRAM as int16,
                InvalidOid,
                InvalidOid,
                0 as Datum,
                true,
                stavalues,
                false,
            );
        } else {
            result = false;
        }
    }

    /* STATISTIC_KIND_RANGE_LENGTH_HISTOGRAM */
    if do_range_length_histogram {
        /* The anyarray is always a float8[] for this stakind */
        let mut elems: [Datum; 1] = [PG_GETARG_DATUM(fcinfo, RANGE_EMPTY_FRAC_ARG as usize)];
        let arry: *mut ArrayType = construct_array_builtin(elems.as_mut_ptr(), 1, FLOAT4OID as Oid);
        let stanumbers: Datum = PointerGetDatum(arry);

        let mut converted: bool = false;
        let stavalues: Datum;

        stavalues = statatt_build_stavalues(
            c"range_length_histogram".as_ptr(),
            array_in_fn.as_mut_ptr(),
            PG_GETARG_DATUM(fcinfo, RANGE_LENGTH_HISTOGRAM_ARG as usize),
            FLOAT8OID as Oid,
            0,
            true,
            &raw mut converted,
        );

        if converted {
            statatt_set_slot(
                values.as_mut_ptr(),
                nulls.as_mut_ptr(),
                replaces.as_mut_ptr(),
                STATISTIC_KIND_RANGE_LENGTH_HISTOGRAM as int16,
                Float8LessOperator as Oid,
                InvalidOid,
                stanumbers,
                false,
                stavalues,
                false,
            );
        } else {
            result = false;
        }
    }

    /*
     * The user-defined code run while parsing the arrays above can also drop
     * the column itself through a dependency (e.g. DROP DOMAIN ... CASCADE),
     * which holding the relation open does not prevent.  The column must not
     * go away in the middle of restoring its statistics, so error out, which
     * also rolls back the drop.
     */
    if !SearchSysCacheExistsAttName(reloid, attname) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_COLUMN),
            errmsg!(
                "could not restore statistics for column \"%s\": it was dropped during the import",
                attname
            )
        );
    }

    upsert_pg_statistic(
        starel,
        statup,
        values.as_ptr(),
        nulls.as_ptr(),
        replaces.as_ptr(),
    );

    if HeapTupleIsValid(statup) {
        ReleaseSysCache(statup);
    }
    table_close(starel, RowExclusiveLock);
    relation_close(targetrel, NoLock);

    result
}

/*
 * Upsert the pg_statistic record.
 */
unsafe fn upsert_pg_statistic(
    starel: Relation,
    oldtup: HeapTuple,
    values: *const Datum,
    nulls: *const bool,
    replaces: *const bool,
) {
    let newtup: HeapTuple;

    if HeapTupleIsValid(oldtup) {
        newtup = heap_modify_tuple(oldtup, RelationGetDescr(starel), values, nulls, replaces);
        CatalogTupleUpdate(starel, &raw mut (*newtup).t_self, newtup);
    } else {
        newtup = heap_form_tuple(RelationGetDescr(starel), values, nulls);
        CatalogTupleInsert(starel, newtup);
    }

    heap_freetuple(newtup);

    CommandCounterIncrement();
}

/*
 * Delete pg_statistic record.
 */
unsafe fn delete_pg_statistic(reloid: Oid, attnum: AttrNumber, stainherit: bool) -> bool {
    let sd: Relation = table_open(StatisticRelationId as Oid, RowExclusiveLock);
    let oldtup: HeapTuple;
    let mut result: bool = false;

    /* Is there already a pg_statistic tuple for this attribute? */
    oldtup = SearchSysCache3(
        STATRELATTINH,
        ObjectIdGetDatum(reloid),
        Int16GetDatum(attnum),
        BoolGetDatum(stainherit),
    );

    if HeapTupleIsValid(oldtup) {
        CatalogTupleDelete(sd, &raw mut (*oldtup).t_self);
        ReleaseSysCache(oldtup);
        result = true;
    }

    table_close(sd, RowExclusiveLock);

    CommandCounterIncrement();

    result
}

/*
 * Delete statistics for the given attribute.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_clear_attribute_stats(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_clear_attribute_stats);
    let nspname: *mut c_char;
    let relname: *mut c_char;
    let reloid: Oid;
    let attname: *mut c_char;
    let attnum: AttrNumber;
    let inherited: bool;
    let mut locked_table: Oid = InvalidOid;

    stats_check_required_arg(
        fcinfo,
        &raw mut cleararginfo as *mut StatsArgInfo,
        C_ATTRELSCHEMA_ARG,
    );
    stats_check_required_arg(
        fcinfo,
        &raw mut cleararginfo as *mut StatsArgInfo,
        C_ATTRELNAME_ARG,
    );
    stats_check_required_arg(
        fcinfo,
        &raw mut cleararginfo as *mut StatsArgInfo,
        C_ATTNAME_ARG,
    );
    stats_check_required_arg(
        fcinfo,
        &raw mut cleararginfo as *mut StatsArgInfo,
        C_INHERITED_ARG,
    );

    nspname = TextDatumGetCString(PG_GETARG_DATUM(fcinfo, C_ATTRELSCHEMA_ARG as usize));
    relname = TextDatumGetCString(PG_GETARG_DATUM(fcinfo, C_ATTRELNAME_ARG as usize));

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

    attname = TextDatumGetCString(PG_GETARG_DATUM(fcinfo, C_ATTNAME_ARG as usize));
    attnum = get_attnum(reloid, attname);

    if attnum < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot clear statistics on system column \"%s\"", attname)
        );
    }

    if attnum as c_int == InvalidAttrNumber {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_COLUMN),
            errmsg!(
                "column \"%s\" of relation \"%s\" does not exist",
                attname,
                get_rel_name(reloid)
            )
        );
    }

    inherited = PG_GETARG_BOOL(fcinfo, C_INHERITED_ARG as usize);

    delete_pg_statistic(reloid, attnum, inherited);
    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * Import statistics for a given relation attribute.
 *
 * Inserts or replaces a row in pg_statistic for the given relation and
 * attribute name or number. It takes input parameters that correspond to
 * columns in the view pg_stats.
 *
 * Parameters are given in a pseudo named-attribute style: they must be
 * pairs of parameter names (as text) and values (of appropriate types).
 * We do that, rather than using regular named-parameter notation, so
 * that we can add or change parameters without fear of breaking
 * carelessly-written calls.
 *
 * Parameters null_frac, avg_width, and n_distinct all correspond to NOT NULL
 * columns in pg_statistic. The remaining parameters all belong to a specific
 * stakind. Some stakinds require multiple parameters, which must be specified
 * together (or neither specified).
 *
 * Parameters are only superficially validated. Omitting a parameter or
 * passing NULL leaves the statistic unchanged.
 *
 * Parameters corresponding to ANYARRAY columns are instead passed in as text
 * values, which is a valid input string for an array of the type or element
 * type of the attribute. Any error generated by the array_in() function will
 * in turn fail the function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_restore_attribute_stats(fcinfo: FunctionCallInfo) -> Datum {
    LOCAL_FCINFO!(positional_fcinfo, NUM_ATTRIBUTE_STATS_ARGS);
    let mut result: bool = true;

    InitFunctionCallInfoData(
        positional_fcinfo,
        null_mut(),
        NUM_ATTRIBUTE_STATS_ARGS as c_short,
        InvalidOid,
        null_mut(),
        null_mut(),
    );

    if !stats_fill_fcinfo_from_arg_pairs(
        fcinfo,
        positional_fcinfo,
        &raw mut attarginfo as *mut StatsArgInfo,
    ) {
        result = false;
    }

    if !attribute_statistics_update(positional_fcinfo) {
        result = false;
    }

    BoolGetDatum(result)
}

/*
 * Import attribute statistics from NullableDatum inputs for all statistical
 * values.
 *
 * For now, the 'version' argument is ignored. In the future it can be used
 * to interpret older statistics properly.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables, clippy::too_many_arguments)]
pub unsafe extern "C" fn import_attribute_statistics(
    rel: Relation,
    attnum: AttrNumber,
    inherited: bool,
    version: *const NullableDatum,
    null_frac: *const NullableDatum,
    avg_width: *const NullableDatum,
    n_distinct: *const NullableDatum,
    most_common_vals: *const NullableDatum,
    most_common_freqs: *const NullableDatum,
    histogram_bounds: *const NullableDatum,
    correlation: *const NullableDatum,
    most_common_elems: *const NullableDatum,
    most_common_elem_freqs: *const NullableDatum,
    elem_count_histogram: *const NullableDatum,
    range_length_histogram: *const NullableDatum,
    range_empty_frac: *const NullableDatum,
    range_bounds_histogram: *const NullableDatum,
) -> bool {
    pg_func!(import_attribute_statistics);
    LOCAL_FCINFO!(newfcinfo, NUM_ATTRIBUTE_STATS_ARGS);
    let reloid: Oid = RelationGetRelid(rel);
    let relname: *mut c_char = RelationGetRelationName(rel);
    let attname: *mut c_char = get_attname(reloid, attnum, true);

    Assert!(!null_frac.is_null());
    Assert!(!avg_width.is_null());
    Assert!(!n_distinct.is_null());
    Assert!(!most_common_vals.is_null());
    Assert!(!most_common_freqs.is_null());
    Assert!(!histogram_bounds.is_null());
    Assert!(!correlation.is_null());
    Assert!(!most_common_elems.is_null());
    Assert!(!most_common_elem_freqs.is_null());
    Assert!(!elem_count_histogram.is_null());
    Assert!(!range_length_histogram.is_null());
    Assert!(!range_empty_frac.is_null());
    Assert!(!range_bounds_histogram.is_null());

    /* annoyingly, get_attname doesn't check attisdropped */
    if attname.is_null() || !SearchSysCacheExistsAttName(reloid, attname) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_COLUMN),
            errmsg!(
                "column %d of relation \"%s\" does not exist",
                attnum as c_int,
                relname
            )
        );
    }

    InitFunctionCallInfoData(
        newfcinfo,
        null_mut(),
        NUM_ATTRIBUTE_STATS_ARGS as c_short,
        InvalidOid,
        null_mut(),
        null_mut(),
    );

    (*fcinfo_arg(newfcinfo, ATTRELSCHEMA_ARG as usize)).value =
        CStringGetTextDatum(get_namespace_name(RelationGetNamespace(rel)));
    (*fcinfo_arg(newfcinfo, ATTRELSCHEMA_ARG as usize)).isnull = false;
    (*fcinfo_arg(newfcinfo, ATTRELNAME_ARG as usize)).value = CStringGetTextDatum(relname);
    (*fcinfo_arg(newfcinfo, ATTRELNAME_ARG as usize)).isnull = false;
    (*fcinfo_arg(newfcinfo, ATTNAME_ARG as usize)).value = CStringGetTextDatum(attname);
    (*fcinfo_arg(newfcinfo, ATTNAME_ARG as usize)).isnull = false;
    (*fcinfo_arg(newfcinfo, ATTNUM_ARG as usize)).value = Int16GetDatum(attnum);
    (*fcinfo_arg(newfcinfo, ATTNUM_ARG as usize)).isnull = false;
    (*fcinfo_arg(newfcinfo, INHERITED_ARG as usize)).value = BoolGetDatum(inherited);
    (*fcinfo_arg(newfcinfo, INHERITED_ARG as usize)).isnull = false;

    *fcinfo_arg(newfcinfo, NULL_FRAC_ARG as usize) = *null_frac;
    *fcinfo_arg(newfcinfo, AVG_WIDTH_ARG as usize) = *avg_width;
    *fcinfo_arg(newfcinfo, N_DISTINCT_ARG as usize) = *n_distinct;
    *fcinfo_arg(newfcinfo, MOST_COMMON_VALS_ARG as usize) = *most_common_vals;
    *fcinfo_arg(newfcinfo, MOST_COMMON_FREQS_ARG as usize) = *most_common_freqs;
    *fcinfo_arg(newfcinfo, HISTOGRAM_BOUNDS_ARG as usize) = *histogram_bounds;
    *fcinfo_arg(newfcinfo, CORRELATION_ARG as usize) = *correlation;
    *fcinfo_arg(newfcinfo, MOST_COMMON_ELEMS_ARG as usize) = *most_common_elems;
    *fcinfo_arg(newfcinfo, MOST_COMMON_ELEM_FREQS_ARG as usize) = *most_common_elem_freqs;
    *fcinfo_arg(newfcinfo, ELEM_COUNT_HISTOGRAM_ARG as usize) = *elem_count_histogram;
    *fcinfo_arg(newfcinfo, RANGE_LENGTH_HISTOGRAM_ARG as usize) = *range_length_histogram;
    *fcinfo_arg(newfcinfo, RANGE_EMPTY_FRAC_ARG as usize) = *range_empty_frac;
    *fcinfo_arg(newfcinfo, RANGE_BOUNDS_HISTOGRAM_ARG as usize) = *range_bounds_histogram;

    attribute_statistics_update_internal(reloid, attname, attnum, inherited, newfcinfo)
}

/*
 * Delete attribute statistics.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn delete_attribute_statistics(
    rel: Relation,
    attnum: AttrNumber,
    inherited: bool,
) -> bool {
    delete_pg_statistic(RelationGetRelid(rel), attnum, inherited)
}
