/*-------------------------------------------------------------------------
 *
 * extended_stats_funcs.rs
 *	  Functions for manipulating extended statistics.
 *
 * This file includes the set of facilities required to support the direct
 * manipulations of extended statistics objects.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/statistics/extended_stats_funcs.rs
 *
 * Ported from extended_stats_funcs.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{CStr, c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, strlen, strncmp};
use pg_sys::*;

pg_check_decl!(pg_restore_extended_stats(_));
pg_check_decl!(pg_clear_extended_stats(_));

/*
 * Index of the arguments for the SQL functions.
 */
/* enum extended_stats_argnum */
const RELSCHEMA_ARG: c_int = 0;
const RELNAME_ARG: c_int = 1;
const STATSCHEMA_ARG: c_int = 2;
const STATNAME_ARG: c_int = 3;
const INHERITED_ARG: c_int = 4;
const NDISTINCT_ARG: c_int = 5;
const DEPENDENCIES_ARG: c_int = 6;
const MOST_COMMON_VALS_ARG: c_int = 7;
const MOST_COMMON_FREQS_ARG: c_int = 8;
const MOST_COMMON_BASE_FREQS_ARG: c_int = 9;
const EXPRESSIONS_ARG: c_int = 10;
const NUM_EXTENDED_STATS_ARGS: c_int = 11;

/*
 * The argument names and type OIDs of the arguments for the SQL
 * functions.
 *
 * Not const in the C: its address goes to the stat_utils.c functions as a
 * plain pointer.  The designated initializer [NUM_EXTENDED_STATS_ARGS] = {0}
 * makes the array one element longer than the argument list.
 */
static mut extarginfo: [StatsArgInfo; NUM_EXTENDED_STATS_ARGS as usize + 1] = [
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
    /* [STATSCHEMA_ARG] */
    StatsArgInfo {
        argname: c"statistics_schemaname".as_ptr(),
        argtype: TEXTOID as Oid,
    },
    /* [STATNAME_ARG] */
    StatsArgInfo {
        argname: c"statistics_name".as_ptr(),
        argtype: TEXTOID as Oid,
    },
    /* [INHERITED_ARG] */
    StatsArgInfo {
        argname: c"inherited".as_ptr(),
        argtype: BOOLOID as Oid,
    },
    /* [NDISTINCT_ARG] */
    StatsArgInfo {
        argname: c"n_distinct".as_ptr(),
        argtype: PG_NDISTINCTOID as Oid,
    },
    /* [DEPENDENCIES_ARG] */
    StatsArgInfo {
        argname: c"dependencies".as_ptr(),
        argtype: PG_DEPENDENCIESOID as Oid,
    },
    /* [MOST_COMMON_VALS_ARG] */
    StatsArgInfo {
        argname: c"most_common_vals".as_ptr(),
        argtype: TEXTARRAYOID as Oid,
    },
    /* [MOST_COMMON_FREQS_ARG] */
    StatsArgInfo {
        argname: c"most_common_freqs".as_ptr(),
        argtype: FLOAT8ARRAYOID as Oid,
    },
    /* [MOST_COMMON_BASE_FREQS_ARG] */
    StatsArgInfo {
        argname: c"most_common_base_freqs".as_ptr(),
        argtype: FLOAT8ARRAYOID as Oid,
    },
    /* [EXPRESSIONS_ARG] */
    StatsArgInfo {
        argname: c"exprs".as_ptr(),
        argtype: JSONBOID as Oid,
    },
    /* [NUM_EXTENDED_STATS_ARGS] = {0} */
    StatsArgInfo {
        argname: core::ptr::null(),
        argtype: 0,
    },
];

/* extarginfo, as the C passes it */
#[inline(always)]
unsafe fn extarginfo_ptr() -> *mut StatsArgInfo {
    (&raw mut extarginfo).cast::<StatsArgInfo>()
}

/* extarginfo[i].argname; every use names an argument of the enum */
#[inline(always)]
unsafe fn extarginfo_argname(i: c_int) -> *const c_char {
    (*extarginfo_ptr().offset(i as isize)).argname
}

/*
 * An index of the elements of a stxdexpr Datum, which repeat for each
 * expression in the extended statistics object.
 */
/* enum extended_stats_exprs_element */
const NULL_FRAC_ELEM: c_int = 0;
const AVG_WIDTH_ELEM: c_int = 1;
const N_DISTINCT_ELEM: c_int = 2;
const MOST_COMMON_VALS_ELEM: c_int = 3;
const MOST_COMMON_FREQS_ELEM: c_int = 4;
const HISTOGRAM_BOUNDS_ELEM: c_int = 5;
const CORRELATION_ELEM: c_int = 6;
const MOST_COMMON_ELEMS_ELEM: c_int = 7;
const MOST_COMMON_ELEM_FREQS_ELEM: c_int = 8;
const ELEM_COUNT_HISTOGRAM_ELEM: c_int = 9;
const RANGE_LENGTH_HISTOGRAM_ELEM: c_int = 10;
const RANGE_EMPTY_FRAC_ELEM: c_int = 11;
const RANGE_BOUNDS_HISTOGRAM_ELEM: c_int = 12;
const NUM_ATTRIBUTE_STATS_ELEMS: c_int = 13;

/*
 * The argument names of the repeating arguments for stxdexpr.
 */
static extexprargname: [&CStr; NUM_ATTRIBUTE_STATS_ELEMS as usize] = [
    c"null_frac",
    c"avg_width",
    c"n_distinct",
    c"most_common_vals",
    c"most_common_freqs",
    c"histogram_bounds",
    c"correlation",
    c"most_common_elems",
    c"most_common_elem_freqs",
    c"elem_count_histogram",
    c"range_length_histogram",
    c"range_empty_frac",
    c"range_bounds_histogram",
];

/* extexprargname[i]; every use is an element of the enum or bounded by NUM_ATTRIBUTE_STATS_ELEMS */
#[inline(always)]
fn extexprargname_at(i: c_int) -> *const c_char {
    extexprargname[i as usize].as_ptr()
}

/*
 * Track the extended statistics kinds expected for a pg_statistic_ext
 * tuple.
 */
#[repr(C)]
struct StakindFlags {
    ndistinct: bool,
    dependencies: bool,
    mcv: bool,
    expressions: bool,
}

/* sizeof and offsetof from the C (compiled against the 19.0 headers) */
const _: () = assert!(size_of::<StakindFlags>() == 4);
const _: () = assert!(offset_of!(StakindFlags, ndistinct) == 0);
const _: () = assert!(offset_of!(StakindFlags, dependencies) == 1);
const _: () = assert!(offset_of!(StakindFlags, mcv) == 2);
const _: () = assert!(offset_of!(StakindFlags, expressions) == 3);

/* &stxkeys->values[i] */
#[inline(always)]
unsafe fn int2vector_values(v: *mut int2vector, i: isize) -> *mut int16 {
    (&raw mut (*v).values).cast::<int16>().offset(i)
}

/*
 * Fetch a pg_statistic_ext row by name and namespace OID.
 */
unsafe fn get_pg_statistic_ext(
    pg_stext: Relation,
    nspoid: Oid,
    stxname: *const c_char,
) -> HeapTuple {
    let mut key: [MaybeUninit<ScanKeyData>; 2] = [MaybeUninit::uninit(), MaybeUninit::uninit()];
    let scan: SysScanDesc;
    let tup: HeapTuple;
    let mut stxoid: Oid = InvalidOid;

    ScanKeyInit(
        key[0].as_mut_ptr(),
        Anum_pg_statistic_ext_stxname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        CStringGetDatum(stxname),
    );
    ScanKeyInit(
        key[1].as_mut_ptr(),
        Anum_pg_statistic_ext_stxnamespace as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(nspoid),
    );

    /*
     * Try to find matching pg_statistic_ext row.
     */
    scan = systable_beginscan(
        pg_stext,
        StatisticExtNameIndexId as Oid,
        true,
        null_mut(),
        2,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    /* Lookup is based on a unique index, so we get either 0 or 1 tuple. */
    tup = systable_getnext(scan);

    if HeapTupleIsValid(tup) {
        stxoid = (*(GETSTRUCT(tup) as Form_pg_statistic_ext)).oid;
    }

    systable_endscan(scan);

    if !OidIsValid(stxoid) {
        return null_mut();
    }

    SearchSysCacheCopy1(STATEXTOID, ObjectIdGetDatum(stxoid))
}

/*
 * Decode the stxkind column so that we know which stats types to expect,
 * returning a StakindFlags set depending on the stats kinds expected by
 * a pg_statistic_ext tuple.
 */
unsafe fn expand_stxkind(tup: HeapTuple, enabled: *mut StakindFlags) {
    pg_func!(expand_stxkind);
    let datum: Datum;
    let arr: *mut ArrayType;
    let kinds: *mut c_char;

    datum = SysCacheGetAttrNotNull(STATEXTOID, tup, Anum_pg_statistic_ext_stxkind as AttrNumber);
    arr = DatumGetArrayTypeP(datum);
    if ARR_NDIM(arr) != 1 || ARR_HASNULL(arr) || ARR_ELEMTYPE(arr) != CHAROID as Oid {
        elog!(ERROR, "stxkind is not a one-dimensional char array");
    }

    kinds = ARR_DATA_PTR(arr) as *mut c_char;

    let mut i: c_int = 0;
    while i < *ARR_DIMS(arr).offset(0) {
        /*
         * The C switches on the char promoted to int; as u8 the comparison
         * with each character constant has the same outcome.
         */
        match *kinds.offset(i as isize) as u8 {
            STATS_EXT_NDISTINCT => {
                (*enabled).ndistinct = true;
            }
            STATS_EXT_DEPENDENCIES => {
                (*enabled).dependencies = true;
            }
            STATS_EXT_MCV => {
                (*enabled).mcv = true;
            }
            STATS_EXT_EXPRESSIONS => {
                (*enabled).expressions = true;
            }
            _ => {
                elog!(
                    ERROR,
                    "incorrect stxkind %c found",
                    *kinds.offset(i as isize) as c_int
                );
            }
        }
        i += 1;
    }
}

/*
 * Perform the actual storage of a pg_statistic_ext_data tuple.
 */
unsafe fn upsert_pg_statistic_ext_data(
    values: *const Datum,
    nulls: *const bool,
    replaces: *const bool,
) {
    let pg_stextdata: Relation;
    let stxdtup: HeapTuple;
    let newtup: HeapTuple;

    pg_stextdata = table_open(
        StatisticExtDataRelationId as Oid,
        RowExclusiveLock as LOCKMODE,
    );

    stxdtup = SearchSysCache2(
        STATEXTDATASTXOID,
        *values.offset((Anum_pg_statistic_ext_data_stxoid - 1) as isize),
        *values.offset((Anum_pg_statistic_ext_data_stxdinherit - 1) as isize),
    );

    if HeapTupleIsValid(stxdtup) {
        newtup = heap_modify_tuple(
            stxdtup,
            RelationGetDescr(pg_stextdata),
            values,
            nulls,
            replaces,
        );
        CatalogTupleUpdate(pg_stextdata, &raw const (*newtup).t_self, newtup);
        ReleaseSysCache(stxdtup);
    } else {
        newtup = heap_form_tuple(RelationGetDescr(pg_stextdata), values, nulls);
        CatalogTupleInsert(pg_stextdata, newtup);
    }

    heap_freetuple(newtup);

    CommandCounterIncrement();

    table_close(pg_stextdata, RowExclusiveLock as LOCKMODE);
}

/*
 * Insert or update an extended statistics object.
 *
 * Major errors, such as the table not existing or permission errors, are
 * reported as ERRORs.  There are a couple of paths that generate a WARNING,
 * like when the statistics object or its schema do not exist, a conversion
 * failure on one statistic kind, or when other statistic kinds may still
 * be updated.
 */
unsafe fn extended_statistics_update(fcinfo: FunctionCallInfo) -> bool {
    pg_func!(extended_statistics_update);
    let relnspname: *mut c_char;
    let relname: *mut c_char;
    let nspoid: Oid;
    let nspname: *mut c_char;
    let stxname: *mut c_char;
    let inherited: bool;
    let mut pg_stext: Relation = null_mut();
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
    let mut targetrel: Relation = null_mut();
    let mut tup: HeapTuple = null_mut();

    let mut enabled: StakindFlags = StakindFlags {
        ndistinct: false,
        dependencies: false,
        mcv: false,
        expressions: false,
    };
    let mut has: StakindFlags = StakindFlags {
        ndistinct: false,
        dependencies: false,
        mcv: false,
        expressions: false,
    };

    let stxform: Form_pg_statistic_ext;

    let mut values: [Datum; Natts_pg_statistic_ext_data as usize] =
        [0; Natts_pg_statistic_ext_data as usize];
    let mut nulls: [bool; Natts_pg_statistic_ext_data as usize] =
        [false; Natts_pg_statistic_ext_data as usize];
    let mut replaces: [bool; Natts_pg_statistic_ext_data as usize] =
        [false; Natts_pg_statistic_ext_data as usize];
    let mut success: bool = true;
    let exprdatum: Datum;
    let mut isnull: bool = false;
    let mut exprs: *mut List = NIL;
    let numattnums: c_int;
    let mut numexprs: c_int = 0;
    let numattrs: c_int;

    /* arrays of type info, if we need them */
    let mut atttypids: *mut Oid = null_mut();
    let mut atttypmods: *mut int32 = null_mut();
    let mut atttypcolls: *mut Oid = null_mut();
    let relid: Oid;
    let mut locked_table: Oid = InvalidOid;

    /*
     * Fill out the StakindFlags "has" structure based on which parameters
     * were provided to the function.
     *
     * The MCV stats composite value is an array of record type, but this is
     * externally represented as three arrays that must be interleaved into
     * the array of records (pg_stats_ext stores four arrays,
     * most_common_val_nulls is built from the contents of most_common_vals).
     * Therefore, none of the three array values is meaningful unless the
     * other two are also present and in sync in terms of array length.
     */
    has.mcv = !PG_ARGISNULL(fcinfo, MOST_COMMON_VALS_ARG as usize)
        && !PG_ARGISNULL(fcinfo, MOST_COMMON_FREQS_ARG as usize)
        && !PG_ARGISNULL(fcinfo, MOST_COMMON_BASE_FREQS_ARG as usize);
    has.ndistinct = !PG_ARGISNULL(fcinfo, NDISTINCT_ARG as usize);
    has.dependencies = !PG_ARGISNULL(fcinfo, DEPENDENCIES_ARG as usize);
    has.expressions = !PG_ARGISNULL(fcinfo, EXPRESSIONS_ARG as usize);

    if RecoveryInProgress() {
        ereport!(
            WARNING,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("recovery is in progress"),
            errhint!("Statistics cannot be modified during recovery.")
        );
        return false;
    }

    /* relation arguments */
    stats_check_required_arg(fcinfo, extarginfo_ptr(), RELSCHEMA_ARG);
    relnspname = TextDatumGetCString(PG_GETARG_DATUM(fcinfo, RELSCHEMA_ARG as usize));
    stats_check_required_arg(fcinfo, extarginfo_ptr(), RELNAME_ARG);
    relname = TextDatumGetCString(PG_GETARG_DATUM(fcinfo, RELNAME_ARG as usize));

    /* extended statistics arguments */
    stats_check_required_arg(fcinfo, extarginfo_ptr(), STATSCHEMA_ARG);
    nspname = TextDatumGetCString(PG_GETARG_DATUM(fcinfo, STATSCHEMA_ARG as usize));
    stats_check_required_arg(fcinfo, extarginfo_ptr(), STATNAME_ARG);
    stxname = TextDatumGetCString(PG_GETARG_DATUM(fcinfo, STATNAME_ARG as usize));
    stats_check_required_arg(fcinfo, extarginfo_ptr(), INHERITED_ARG);
    inherited = PG_GETARG_BOOL(fcinfo, INHERITED_ARG as usize);

    /*
     * First open the relation where we expect to find the statistics.  This
     * is similar to relation and attribute statistics, so as ACL checks are
     * done before any locks are taken, even before any attempts related to
     * the extended stats object.
     */
    relid = RangeVarGetRelidExtended(
        makeRangeVar(relnspname, relname, -1),
        ShareUpdateExclusiveLock as LOCKMODE,
        0,
        Some(RangeVarCallbackForStats),
        &raw mut locked_table as *mut c_void,
    );

    /*
     * Parsing the MCV and expression inputs below can run user-defined code
     * (such as a domain's CHECK constraint) that alters a column's type
     * within our own transaction, which our lock does not prevent.  Hold the
     * relation open so that such a reentrant ALTER TABLE is rejected by
     * CheckTableNotInUse().  NoLock is fine here as we already hold
     * ShareUpdateExclusiveLock on it.
     */
    targetrel = relation_open(relid, NoLock as LOCKMODE);

    'cleanup: {
        nspoid = get_namespace_oid(nspname, true);
        if nspoid == InvalidOid {
            ereport!(
                WARNING,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!("could not find schema \"%s\"", nspname)
            );
            success = false;
            break 'cleanup;
        }

        pg_stext = table_open(StatisticExtRelationId as Oid, RowExclusiveLock as LOCKMODE);
        tup = get_pg_statistic_ext(pg_stext, nspoid, stxname);

        if !HeapTupleIsValid(tup) {
            ereport!(
                WARNING,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!(
                    "could not find extended statistics object \"%s.%s\"",
                    nspname,
                    stxname
                )
            );
            success = false;
            break 'cleanup;
        }

        stxform = GETSTRUCT(tup) as Form_pg_statistic_ext;

        /*
         * The relation tracked by the stats object has to match with the relation
         * we have already locked.
         */
        if (*stxform).stxrelid != relid {
            ereport!(
                WARNING,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "could not restore extended statistics object \"%s.%s\": incorrect relation \"%s.%s\" specified",
                    nspname,
                    stxname,
                    relnspname,
                    relname
                )
            );

            success = false;
            break 'cleanup;
        }

        /* Find out what extended statistics kinds we should expect. */
        expand_stxkind(tup, &raw mut enabled);
        numattnums = (*stxform).stxkeys.dim1;

        /* decode expression (if any) */
        exprdatum = SysCacheGetAttr(
            STATEXTOID,
            tup,
            Anum_pg_statistic_ext_stxexprs as AttrNumber,
            &raw mut isnull,
        );
        if !isnull {
            let s: *mut c_char;

            s = TextDatumGetCString(exprdatum);
            exprs = stringToNode(s) as *mut List;
            pfree(s as *mut c_void);

            /*
             * Run the expressions through eval_const_expressions().  This is not
             * just an optimization, but is necessary, because the planner will be
             * comparing them to similarly-processed qual clauses, and may fail to
             * detect valid matches without this.
             *
             * We must not use canonicalize_qual(), however, since these are not
             * qual expressions.
             */
            exprs = eval_const_expressions(null_mut(), exprs as *mut Node) as *mut List;

            /* May as well fix opfuncids too */
            fix_opfuncids(exprs as *mut Node);

            /* Compute the number of expression, for input validation. */
            numexprs = list_length(exprs);
        }

        numattrs = numattnums + numexprs;

        /*
         * If the object cannot support ndistinct, we should not have data for it.
         */
        if has.ndistinct && !enabled.ndistinct {
            ereport!(
                WARNING,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "cannot specify parameter \"%s\"",
                    extarginfo_argname(NDISTINCT_ARG)
                ),
                errhint!(
                    "Extended statistics object \"%s.%s\" does not support statistics of this type.",
                    nspname,
                    stxname
                )
            );

            has.ndistinct = false;
            success = false;
        }

        /*
         * If the object cannot support dependencies, we should not have data for
         * it.
         */
        if has.dependencies && !enabled.dependencies {
            ereport!(
                WARNING,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "cannot specify parameter \"%s\"",
                    extarginfo_argname(DEPENDENCIES_ARG)
                ),
                errhint!(
                    "Extended statistics object \"%s.%s\" does not support statistics of this type.",
                    nspname,
                    stxname
                )
            );
            has.dependencies = false;
            success = false;
        }

        /*
         * If the object cannot hold an MCV value, but any of the MCV parameters
         * are set, then issue a WARNING and ensure that we do not try to load MCV
         * stats later.  In pg_stats_ext, most_common_val_nulls, most_common_freqs
         * and most_common_base_freqs are NULL if most_common_vals is NULL.
         */
        if !enabled.mcv {
            if !PG_ARGISNULL(fcinfo, MOST_COMMON_VALS_ARG as usize)
                || !PG_ARGISNULL(fcinfo, MOST_COMMON_FREQS_ARG as usize)
                || !PG_ARGISNULL(fcinfo, MOST_COMMON_BASE_FREQS_ARG as usize)
            {
                ereport!(
                    WARNING,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "cannot specify parameters \"%s\", \"%s\", or \"%s\"",
                        extarginfo_argname(MOST_COMMON_VALS_ARG),
                        extarginfo_argname(MOST_COMMON_FREQS_ARG),
                        extarginfo_argname(MOST_COMMON_BASE_FREQS_ARG)
                    ),
                    errhint!(
                        "Extended statistics object \"%s.%s\" does not support statistics of this type.",
                        nspname,
                        stxname
                    )
                );

                has.mcv = false;
                success = false;
            }
        } else if !has.mcv {
            /*
             * If we do not have all of the MCV arrays set while the extended
             * statistics object expects something, something is wrong.  This
             * issues a WARNING if a partial input has been provided.
             */
            if !PG_ARGISNULL(fcinfo, MOST_COMMON_VALS_ARG as usize)
                || !PG_ARGISNULL(fcinfo, MOST_COMMON_FREQS_ARG as usize)
                || !PG_ARGISNULL(fcinfo, MOST_COMMON_BASE_FREQS_ARG as usize)
            {
                ereport!(
                    WARNING,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "could not use \"%s\", \"%s\", and \"%s\": missing one or more parameters",
                        extarginfo_argname(MOST_COMMON_VALS_ARG),
                        extarginfo_argname(MOST_COMMON_FREQS_ARG),
                        extarginfo_argname(MOST_COMMON_BASE_FREQS_ARG)
                    )
                );
                success = false;
            }
        }

        /*
         * If the object cannot support expressions, we should not have data for
         * them.
         */
        if has.expressions && !enabled.expressions {
            ereport!(
                WARNING,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "cannot specify parameter \"%s\"",
                    extarginfo_argname(EXPRESSIONS_ARG)
                ),
                errhint!(
                    "Extended statistics object \"%s.%s\" does not support statistics of this type.",
                    nspname,
                    stxname
                )
            );

            has.expressions = false;
            success = false;
        }

        /*
         * Either of these statistic types requires that we supply a semi-filled
         * VacAttrStatsP array.
         *
         * It is not possible to use the existing lookup_var_attr_stats() and
         * examine_attribute() because these functions will skip attributes where
         * attstattarget is 0, and we may have statistics data to import for those
         * attributes.
         */
        if has.mcv || has.expressions {
            atttypids = palloc0_array::<Oid>(numattrs as Size);
            atttypmods = palloc0_array::<int32>(numattrs as Size);
            atttypcolls = palloc0_array::<Oid>(numattrs as Size);

            /*
             * The leading stxkeys are attribute numbers up through numattnums.
             * These keys must be in ascending AttrNumber order, but we do not
             * rely on that.
             */
            let mut i: c_int = 0;
            while i < numattnums {
                let attnum: AttrNumber =
                    *int2vector_values(&raw mut (*stxform).stxkeys, i as isize);
                let atup: HeapTuple =
                    SearchSysCache2(ATTNUM, ObjectIdGetDatum(relid), Int16GetDatum(attnum));

                let attr: Form_pg_attribute;

                /* Attribute not found */
                if !HeapTupleIsValid(atup) {
                    elog!(
                        ERROR,
                        "stxkeys references nonexistent attnum %d",
                        attnum as c_int
                    );
                }

                attr = GETSTRUCT(atup) as Form_pg_attribute;

                if (*attr).attisdropped {
                    elog!(
                        ERROR,
                        "stxkeys references dropped attnum %d",
                        attnum as c_int
                    );
                }

                *atttypids.offset(i as isize) = (*attr).atttypid;
                *atttypmods.offset(i as isize) = (*attr).atttypmod;
                *atttypcolls.offset(i as isize) = (*attr).attcollation;
                ReleaseSysCache(atup);
                i += 1;
            }

            /*
             * After all the positive number attnums in stxkeys come the negative
             * numbers (if any) which represent expressions in the order that they
             * appear in stxdexpr.  Because the expressions are always
             * monotonically decreasing from -1, there is no point in looking at
             * the values in stxkeys, it's enough to know how many of them there
             * are.
             */
            let mut i: c_int = numattnums;
            while i < numattrs {
                let expr: *mut Node = list_nth(exprs, i - numattnums) as *mut Node;

                *atttypids.offset(i as isize) = exprType(expr);
                *atttypmods.offset(i as isize) = exprTypmod(expr);
                *atttypcolls.offset(i as isize) = exprCollation(expr);
                i += 1;
            }
        }

        /*
         * Populate the pg_statistic_ext_data result tuple.
         */

        /* Primary Key: cannot be NULL or replaced. */
        values[(Anum_pg_statistic_ext_data_stxoid - 1) as usize] = ObjectIdGetDatum((*stxform).oid);
        nulls[(Anum_pg_statistic_ext_data_stxoid - 1) as usize] = false;
        values[(Anum_pg_statistic_ext_data_stxdinherit - 1) as usize] = BoolGetDatum(inherited);
        nulls[(Anum_pg_statistic_ext_data_stxdinherit - 1) as usize] = false;

        /* All unspecified parameters will be left unmodified */
        nulls[(Anum_pg_statistic_ext_data_stxdndistinct - 1) as usize] = true;
        nulls[(Anum_pg_statistic_ext_data_stxddependencies - 1) as usize] = true;
        nulls[(Anum_pg_statistic_ext_data_stxdmcv - 1) as usize] = true;
        nulls[(Anum_pg_statistic_ext_data_stxdexpr - 1) as usize] = true;

        /*
         * For each stats kind, deserialize the data at hand and perform a round
         * of validation.  The resulting tuple is filled with a set of updated
         * values.
         */

        if has.ndistinct {
            let ndistinct_datum: Datum = PG_GETARG_DATUM(fcinfo, NDISTINCT_ARG as usize);
            let data: *mut bytea = DatumGetByteaPP(ndistinct_datum);
            let ndistinct: *mut MVNDistinct = statext_ndistinct_deserialize(data);

            if statext_ndistinct_validate(
                ndistinct,
                &raw const (*stxform).stxkeys,
                numexprs,
                WARNING as c_int,
            ) {
                values[(Anum_pg_statistic_ext_data_stxdndistinct - 1) as usize] = ndistinct_datum;
                nulls[(Anum_pg_statistic_ext_data_stxdndistinct - 1) as usize] = false;
                replaces[(Anum_pg_statistic_ext_data_stxdndistinct - 1) as usize] = true;
            } else {
                success = false;
            }

            statext_ndistinct_free(ndistinct);
        }

        if has.dependencies {
            let dependencies_datum: Datum = PG_GETARG_DATUM(fcinfo, DEPENDENCIES_ARG as usize);
            let data: *mut bytea = DatumGetByteaPP(dependencies_datum);
            let dependencies: *mut MVDependencies = statext_dependencies_deserialize(data);

            if statext_dependencies_validate(
                dependencies,
                &raw const (*stxform).stxkeys,
                numexprs,
                WARNING as c_int,
            ) {
                values[(Anum_pg_statistic_ext_data_stxddependencies - 1) as usize] =
                    dependencies_datum;
                nulls[(Anum_pg_statistic_ext_data_stxddependencies - 1) as usize] = false;
                replaces[(Anum_pg_statistic_ext_data_stxddependencies - 1) as usize] = true;
            } else {
                success = false;
            }

            statext_dependencies_free(dependencies);
        }

        if has.mcv {
            let datum: Datum;
            let mut val_ok: bool = false;

            datum = import_mcv(
                PG_GETARG_ARRAYTYPE_P(fcinfo, MOST_COMMON_VALS_ARG as usize),
                PG_GETARG_ARRAYTYPE_P(fcinfo, MOST_COMMON_FREQS_ARG as usize),
                PG_GETARG_ARRAYTYPE_P(fcinfo, MOST_COMMON_BASE_FREQS_ARG as usize),
                atttypids,
                atttypmods,
                atttypcolls,
                numattrs,
                &raw mut val_ok,
            );

            if val_ok {
                Assert!(datum != 0 as Datum);
                values[(Anum_pg_statistic_ext_data_stxdmcv - 1) as usize] = datum;
                nulls[(Anum_pg_statistic_ext_data_stxdmcv - 1) as usize] = false;
                replaces[(Anum_pg_statistic_ext_data_stxdmcv - 1) as usize] = true;
            } else {
                success = false;
            }
        }

        if has.expressions {
            let datum: Datum;
            let pgsd: Relation;
            let mut ok: bool = false;

            pgsd = table_open(StatisticRelationId as Oid, RowExclusiveLock as LOCKMODE);

            /*
             * Generate the expressions array.
             *
             * The atttypids, atttypmods, and atttypcolls arrays have all the
             * regular attributes listed first, so we can pass those arrays with a
             * start point after the last regular attribute.  There are numexprs
             * elements remaining.
             */
            datum = import_expressions(
                pgsd,
                numexprs,
                atttypids.offset(numattnums as isize),
                atttypmods.offset(numattnums as isize),
                atttypcolls.offset(numattnums as isize),
                PG_GETARG_JSONB_P(fcinfo, EXPRESSIONS_ARG as usize),
                &raw mut ok,
            );

            table_close(pgsd, RowExclusiveLock as LOCKMODE);

            if ok {
                Assert!(datum != 0 as Datum);
                values[(Anum_pg_statistic_ext_data_stxdexpr - 1) as usize] = datum;
                replaces[(Anum_pg_statistic_ext_data_stxdexpr - 1) as usize] = true;
                nulls[(Anum_pg_statistic_ext_data_stxdexpr - 1) as usize] = false;
            } else {
                success = false;
            }
        }

        /*
         * The user-defined code run while parsing the inputs above can also drop
         * the statistics object itself, which holding the relation open does not
         * prevent.  The object must not go away in the middle of restoring its
         * statistics, so error out, which also rolls back the drop.
         */
        if !SearchSysCacheExists1(STATEXTOID, ObjectIdGetDatum((*stxform).oid)) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!(
                    "could not restore extended statistics object \"%s.%s\": it was dropped during the import",
                    nspname,
                    stxname
                )
            );
        }

        upsert_pg_statistic_ext_data(values.as_ptr(), nulls.as_ptr(), replaces.as_ptr());
    }

    /* cleanup: */
    relation_close(targetrel, NoLock as LOCKMODE);
    if HeapTupleIsValid(tup) {
        heap_freetuple(tup);
    }
    if !pg_stext.is_null() {
        table_close(pg_stext, RowExclusiveLock as LOCKMODE);
    }
    if !atttypids.is_null() {
        pfree(atttypids as *mut c_void);
    }
    if !atttypmods.is_null() {
        pfree(atttypmods as *mut c_void);
    }
    if !atttypcolls.is_null() {
        pfree(atttypcolls as *mut c_void);
    }
    success
}

/*
 * Consistency checks to ensure that other mcvlist arrays are in alignment
 * with the mcv array.
 */
unsafe fn check_mcvlist_array(
    arr: *const ArrayType,
    argindex: c_int,
    required_ndims: c_int,
    mcv_length: c_int,
) -> bool {
    pg_func!(check_mcvlist_array);
    if ARR_NDIM(arr) != required_ndims {
        ereport!(
            WARNING,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "could not parse array \"%s\": incorrect number of dimensions (%d required)",
                extarginfo_argname(argindex),
                required_ndims
            )
        );
        return false;
    }

    if array_contains_nulls(arr) {
        ereport!(
            WARNING,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "could not parse array \"%s\": NULL value found",
                extarginfo_argname(argindex)
            )
        );
        return false;
    }

    if *ARR_DIMS(arr).offset(0) != mcv_length {
        ereport!(
            WARNING,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "could not parse array \"%s\": incorrect number of elements (same as \"%s\" required)",
                extarginfo_argname(argindex),
                extarginfo_argname(MOST_COMMON_VALS_ARG)
            )
        );
        return false;
    }

    true
}

/*
 * Create the stxdmcv datum from the equal-sized arrays of most common values,
 * their null flags, and the frequency and base frequency associated with
 * each value.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn import_mcv(
    mcv_arr: *const ArrayType,
    freqs_arr: *const ArrayType,
    base_freqs_arr: *const ArrayType,
    atttypids: *mut Oid,
    atttypmods: *mut int32,
    atttypcolls: *mut Oid,
    numattrs: c_int,
    ok: *mut bool,
) -> Datum {
    pg_func!(import_mcv);
    let nitems: c_int;
    let mut mcv_elems: *mut Datum = null_mut(); /* uninitialized in the C */
    let mut mcv_nulls: *mut bool = null_mut(); /* uninitialized in the C */
    let mut check_nummcv: c_int = 0; /* uninitialized in the C */
    let mut mcv: Datum = 0 as Datum;

    *ok = false;

    'mcv_error: {
        /*
         * mcv_arr is an array of arrays.  Each inner array must have the same
         * number of elements "numattrs".
         */
        if ARR_NDIM(mcv_arr) != 2 {
            ereport!(
                WARNING,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "could not parse array \"%s\": incorrect number of dimensions (%d required)",
                    extarginfo_argname(MOST_COMMON_VALS_ARG),
                    2
                )
            );
            break 'mcv_error;
        }

        if *ARR_DIMS(mcv_arr).offset(1) != numattrs {
            ereport!(
                WARNING,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "could not parse array \"%s\": found %d attributes but expected %d",
                    extarginfo_argname(MOST_COMMON_VALS_ARG),
                    *ARR_DIMS(mcv_arr).offset(1),
                    numattrs
                )
            );
            break 'mcv_error;
        }

        /*
         * "most_common_freqs" and "most_common_base_freqs" arrays must be of the
         * same length, one-dimension and cannot contain NULLs.  We use mcv_arr as
         * the reference array for determining their length.
         */
        nitems = *ARR_DIMS(mcv_arr).offset(0);

        /*
         * Reject a MCV list larger than what statext_mcv_deserialize() is able to
         * accept.
         */
        if nitems > STATS_MCVLIST_MAX_ITEMS {
            ereport!(
                WARNING,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "could not parse array \"%s\": number of items (%d) exceeds maximum (%d)",
                    extarginfo_argname(MOST_COMMON_VALS_ARG),
                    nitems,
                    STATS_MCVLIST_MAX_ITEMS
                )
            );
            break 'mcv_error;
        }

        if !check_mcvlist_array(freqs_arr, MOST_COMMON_FREQS_ARG, 1, nitems)
            || !check_mcvlist_array(base_freqs_arr, MOST_COMMON_BASE_FREQS_ARG, 1, nitems)
        {
            /* inconsistent input arrays found */
            break 'mcv_error;
        }

        /*
         * This part builds the contents for "most_common_val_nulls", based on the
         * values from "most_common_vals".
         */
        deconstruct_array_builtin(
            mcv_arr,
            TEXTOID as Oid,
            &raw mut mcv_elems,
            &raw mut mcv_nulls,
            &raw mut check_nummcv,
        );

        mcv = statext_mcv_import(
            WARNING as c_int,
            numattrs,
            atttypids,
            atttypmods,
            atttypcolls,
            nitems,
            mcv_elems,
            mcv_nulls,
            ARR_DATA_PTR(freqs_arr) as *mut float8,
            ARR_DATA_PTR(base_freqs_arr) as *mut float8,
        );

        *ok = mcv != 0 as Datum;
    }

    /* mcv_error: */
    mcv
}

/*
 * Check if key is found in the list of expression argnames.
 */
unsafe fn key_in_expr_argnames(key: *mut JsonbValue) -> bool {
    Assert!((*key).type_ == jbvString);
    let mut i: c_int = 0;
    while i < NUM_ATTRIBUTE_STATS_ELEMS {
        /* the int length converted to size_t for the comparison */
        if strlen(extexprargname_at(i)) == (*key).val.string.len as usize
            && strncmp(
                extexprargname_at(i),
                (*key).val.string.val,
                (*key).val.string.len as usize,
            ) == 0
        {
            return true;
        }
        i += 1;
    }
    false
}

/*
 * Verify that all of the keys in the object are valid argnames.
 */
unsafe fn check_all_expr_argnames_valid(cont: *mut JsonbContainer, exprnum: AttrNumber) -> bool {
    pg_func!(check_all_expr_argnames_valid);
    let mut all_keys_valid: bool = true;

    let mut jbit: *mut JsonbIterator;
    let mut jitok: JsonbIteratorToken;
    let mut jkey: JsonbValue = zeroed(); /* uninitialized in the C */

    Assert!(JsonContainerIsObject(cont));

    jbit = JsonbIteratorInit(cont);

    /* We always start off with a BEGIN OBJECT */
    jitok = JsonbIteratorNext(&raw mut jbit, &raw mut jkey, false);
    Assert!(jitok == WJB_BEGIN_OBJECT);

    loop {
        let mut jval: JsonbValue = zeroed(); /* uninitialized in the C */

        jitok = JsonbIteratorNext(&raw mut jbit, &raw mut jkey, false);

        /*
         * We have run of keys. This is the only condition where it is
         * memory-safe to break out of the loop.
         */
        if jitok == WJB_END_OBJECT {
            break;
        }

        /* We can only find keys inside an object */
        Assert!(jitok == WJB_KEY);
        Assert!(jkey.type_ == jbvString);

        /* A value must follow the key.  Skip nested containers. */
        jitok = JsonbIteratorNext(&raw mut jbit, &raw mut jval, true);
        Assert!(jitok == WJB_VALUE);

        /*
         * If we have already found an invalid key, there is no point in
         * looking for more, because additional WARNINGs are just clutter. We
         * must continue iterating over the json to ensure that we clean up
         * all allocated memory.
         */
        if !all_keys_valid {
            continue;
        }

        if !key_in_expr_argnames(&raw mut jkey) {
            ereport!(
                WARNING,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "could not import element in expression %d: invalid key name",
                    exprnum as c_int
                )
            );
            all_keys_valid = false;
        }
    }
    all_keys_valid
}

/*
 * Simple conversion of jbvString to cstring
 */
unsafe fn jbv_string_get_cstr(jval: *mut JsonbValue) -> *mut c_char {
    let s: *mut c_char;

    Assert!((*jval).type_ == jbvString);

    /* int + 1, converted to size_t */
    s = palloc0((*jval).val.string.len.wrapping_add(1) as Size) as *mut c_char;
    memcpy(
        s as *mut c_void,
        (*jval).val.string.val as *const c_void,
        (*jval).val.string.len as usize,
    );

    s
}

/*
 * Apply a jbvString value to a safe scalar input function.
 */
unsafe fn jbv_to_infunc_datum(
    jval: *mut JsonbValue,
    func: PGFunction,
    exprnum: AttrNumber,
    argname: *const c_char,
    datum: *mut Datum,
) -> bool {
    let mut escontext: ErrorSaveContext = ErrorSaveContext {
        type_: T_ErrorSaveContext,
        error_occurred: false,
        details_wanted: true,
        error_data: null_mut(),
    };

    let s: *mut c_char = jbv_string_get_cstr(jval);
    let ok: bool;

    ok = DirectInputFunctionCallSafe(
        func,
        s,
        InvalidOid,
        -1,
        &raw mut escontext as *mut Node,
        datum,
    );

    /*
     * If we got a type import error, use the report generated and add an
     * error hint before throwing a warning.
     */
    if !ok {
        let mut hint_str: MaybeUninit<StringInfoData> = MaybeUninit::uninit();

        initStringInfo(hint_str.as_mut_ptr());
        appendStringInfo!(
            hint_str.as_mut_ptr(),
            "Element \"%s\" in expression %d could not be parsed.",
            argname,
            exprnum as c_int
        );

        (*escontext.error_data).elevel = WARNING as c_int;
        (*escontext.error_data).hint = (*hint_str.as_mut_ptr()).data;

        ThrowErrorData(escontext.error_data);
        pfree((*hint_str.as_mut_ptr()).data as *mut c_void);
    }

    pfree(s as *mut c_void);
    ok
}

/*
 * Build an array datum with element type typid from a text datum, used as
 * value of an attribute in a pg_statistic tuple.
 *
 * If an error is encountered, capture it, and reduce the elevel to WARNING.
 *
 * The array must be one-dimensional.  If "allow_empty" is true, an empty
 * array is also accepted.
 *
 * This is an adaptation of statatt_build_stavalues().
 */
#[allow(clippy::too_many_arguments)]
unsafe fn array_in_safe(
    array_in: *mut FmgrInfo,
    s: *const c_char,
    typid: Oid,
    typmod: int32,
    exprnum: AttrNumber,
    element_name: *const c_char,
    allow_empty: bool,
    ok: *mut bool,
) -> Datum {
    pg_func!(array_in_safe);
    let mut result: Datum = 0; /* uninitialized in the C */
    let ndim: c_int;

    let mut escontext: ErrorSaveContext = ErrorSaveContext {
        type_: T_ErrorSaveContext,
        error_occurred: false,
        details_wanted: true,
        error_data: null_mut(),
    };

    *ok = false;

    /*
     * If the array_in function returned an error, we will want to report that
     * ERROR as a WARNING, and add some location context to the error message.
     * Overwriting the existing hint (if any) is not ideal, and an error
     * context would only work for level >= ERROR.
     */
    if !InputFunctionCallSafe(
        array_in,
        s as *mut c_char,
        typid,
        typmod,
        &raw mut escontext as *mut Node,
        &raw mut result,
    ) {
        let mut hint_str: MaybeUninit<StringInfoData> = MaybeUninit::uninit();

        initStringInfo(hint_str.as_mut_ptr());
        appendStringInfo!(
            hint_str.as_mut_ptr(),
            "Element \"%s\" in expression %d could not be parsed.",
            element_name,
            exprnum as c_int
        );
        (*escontext.error_data).elevel = WARNING as c_int;
        (*escontext.error_data).hint = (*hint_str.as_mut_ptr()).data;
        ThrowErrorData(escontext.error_data);
        pfree((*hint_str.as_mut_ptr()).data as *mut c_void);
        return 0 as Datum;
    }

    ndim = ARR_NDIM(DatumGetArrayTypeP(result));
    if ndim != 1 && !(allow_empty && ndim == 0) {
        if allow_empty {
            ereport!(
                WARNING,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "could not import element \"%s\" in expression %d: must be an empty or one-dimensional array",
                    element_name,
                    exprnum as c_int
                )
            );
        } else {
            ereport!(
                WARNING,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "could not import element \"%s\" in expression %d: must be a one-dimensional array",
                    element_name,
                    exprnum as c_int
                )
            );
        }
        return 0 as Datum;
    }

    if array_contains_nulls(DatumGetArrayTypeP(result)) {
        ereport!(
            WARNING,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "could not import element \"%s\" in expression %d: null value found",
                element_name,
                exprnum as c_int
            )
        );
        return 0 as Datum;
    }

    *ok = true;
    result
}

/*
 * Create a pg_statistic tuple from an expression JSONB container.
 *
 * The pg_statistic tuple is pre-populated with acceptable defaults, therefore
 * even if there is an issue with all of the keys in the container, we can
 * still return a legit tuple datum.
 *
 * Set pg_statistic_ok to true if all of the values found in the container
 * were imported without issue.  pg_statistic_ok is switched to "true" once
 * the full pg_statistic tuple has been built and validated.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn import_pg_statistic(
    pgsd: Relation,
    cont: *mut JsonbContainer,
    exprnum: AttrNumber,
    array_in_fn: *mut FmgrInfo,
    typid: Oid,
    typmod: int32,
    mut typcoll: Oid,
    pg_statistic_ok: *mut bool,
) -> Datum {
    pg_func!(import_pg_statistic);
    let argname: *const c_char = extarginfo_argname(EXPRESSIONS_ARG);
    let mut basetypcache: *mut TypeCacheEntry;
    /* uninitialized in the C; filled by statatt_init_empty_tuple */
    let mut values: [Datum; Natts_pg_statistic as usize] = [0; Natts_pg_statistic as usize];
    let mut nulls: [bool; Natts_pg_statistic as usize] = [false; Natts_pg_statistic as usize];
    let mut replaces: [bool; Natts_pg_statistic as usize] = [false; Natts_pg_statistic as usize];
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
    let mut pgstup: HeapTuple = null_mut();
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
    let mut pgstdat: Datum = 0 as Datum;
    let mut elemtypid: Oid = InvalidOid;
    let mut elemeqopr: Oid = InvalidOid;
    let mut rtypid: Oid = InvalidOid;
    let mut found: [bool; NUM_ATTRIBUTE_STATS_ELEMS as usize] =
        [false; NUM_ATTRIBUTE_STATS_ELEMS as usize];
    let mut val: [JsonbValue; NUM_ATTRIBUTE_STATS_ELEMS as usize] =
        [zeroed(); NUM_ATTRIBUTE_STATS_ELEMS as usize];

    /* &val[i]; every use is an element of the enum */
    let val_base: *mut JsonbValue = (&raw mut val).cast::<JsonbValue>();
    let valp = |i: c_int| -> *mut JsonbValue { val_base.offset(i as isize) };

    /* Assume the worst by default. */
    *pg_statistic_ok = false;

    'pg_statistic_error: {
        if !JsonContainerIsObject(cont) {
            ereport!(
                WARNING,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "could not parse \"%s\": invalid element in expression %d",
                    argname,
                    exprnum as c_int
                )
            );
            break 'pg_statistic_error;
        }

        /*
         * Loop through all keys that we need to look up.  If any value found is
         * neither a string nor a NULL, there is not much we can do, so just give
         * on the entire tuple for this expression.
         */
        let mut i: c_int = 0;
        while i < NUM_ATTRIBUTE_STATS_ELEMS {
            let s: *const c_char = extexprargname_at(i);
            let len: c_int = strlen(s) as c_int;

            if getKeyJsonValueFromContainer(cont, s, len, valp(i)).is_null() {
                i += 1;
                continue;
            }

            /* i < NUM_ATTRIBUTE_STATS_ELEMS, the arrays' length */
            match (*valp(i)).type_ {
                jbvString => {
                    found[i as usize] = true;
                }

                jbvNull => {}

                _ => {
                    ereport!(
                        WARNING,
                        errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                        errmsg!(
                            "could not parse \"%s\": invalid element in expression %d",
                            argname,
                            exprnum as c_int
                        ),
                        errhint!("Value of element \"%s\" must be a null or a string.", s)
                    );
                    break 'pg_statistic_error;
                }
            }
            i += 1;
        }

        /* Look for invalid keys */
        if !check_all_expr_argnames_valid(cont, exprnum) {
            break 'pg_statistic_error;
        }

        /*
         * There are three arg pairs, MCV+MCF, MCEV+MCEF, and RLH+REF.  Both
         * values must either be found or not be found.  Any disagreement is a
         * warning.  Once we have ruled out disagreeing pairs, we can use either
         * found flag as a proxy for the other.
         */
        if found[MOST_COMMON_VALS_ELEM as usize] != found[MOST_COMMON_FREQS_ELEM as usize] {
            ereport!(
                WARNING,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "could not parse \"%s\": invalid element in expression %d",
                    argname,
                    exprnum as c_int
                ),
                errhint!(
                    "\"%s\" and \"%s\" must be both either strings or nulls.",
                    extexprargname_at(MOST_COMMON_VALS_ELEM),
                    extexprargname_at(MOST_COMMON_FREQS_ELEM)
                )
            );
            break 'pg_statistic_error;
        }
        if found[MOST_COMMON_ELEMS_ELEM as usize] != found[MOST_COMMON_ELEM_FREQS_ELEM as usize] {
            ereport!(
                WARNING,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "could not parse \"%s\": invalid element in expression %d",
                    argname,
                    exprnum as c_int
                ),
                errhint!(
                    "\"%s\" and \"%s\" must be both either strings or nulls.",
                    extexprargname_at(MOST_COMMON_ELEMS_ELEM),
                    extexprargname_at(MOST_COMMON_ELEM_FREQS_ELEM)
                )
            );
            break 'pg_statistic_error;
        }

        if found[RANGE_LENGTH_HISTOGRAM_ELEM as usize] != found[RANGE_EMPTY_FRAC_ELEM as usize] {
            ereport!(
                WARNING,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "could not parse \"%s\": invalid element in expression %d",
                    argname,
                    exprnum as c_int
                ),
                errhint!(
                    "\"%s\" and \"%s\" must be both either strings or nulls.",
                    extexprargname_at(RANGE_LENGTH_HISTOGRAM_ELEM),
                    extexprargname_at(RANGE_EMPTY_FRAC_ELEM)
                )
            );
            break 'pg_statistic_error;
        }

        /* This finds the right operators even if atttypid is a domain */
        basetypcache = lookup_type_cache(
            typid,
            TYPECACHE_LT_OPR | TYPECACHE_EQ_OPR | TYPECACHE_DOMAIN_BASE_INFO,
        );
        if OidIsValid((*basetypcache).domainBaseType) {
            basetypcache = lookup_type_cache(
                (*basetypcache).domainBaseType,
                TYPECACHE_LT_OPR | TYPECACHE_EQ_OPR,
            );
        }

        statatt_init_empty_tuple(
            InvalidOid,
            InvalidAttrNumber as int16,
            false,
            values.as_mut_ptr(),
            nulls.as_mut_ptr(),
            replaces.as_mut_ptr(),
        );

        /*
         * Special case: collation for tsvector is DEFAULT_COLLATION_OID. See
         * compute_tsvector_stats().
         */
        if (*basetypcache).type_id == TSVECTOROID as Oid {
            typcoll = DEFAULT_COLLATION_OID as Oid;
        }

        /*
         * We only need to fetch element type and eq operator if we have a stat of
         * type MCELEM or DECHIST, otherwise the values are unnecessary and not
         * meaningful.
         */
        if found[MOST_COMMON_ELEMS_ELEM as usize] || found[ELEM_COUNT_HISTOGRAM_ELEM as usize] {
            if !statatt_get_elem_type(basetypcache, &raw mut elemtypid, &raw mut elemeqopr) {
                ereport!(
                    WARNING,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "could not parse \"%s\": invalid element type in expression %d",
                        argname,
                        exprnum as c_int
                    )
                );
                break 'pg_statistic_error;
            }
        }

        /*
         * These three fields can only be set if dealing with a range or
         * multi-range type.
         */
        if found[RANGE_LENGTH_HISTOGRAM_ELEM as usize]
            || found[RANGE_EMPTY_FRAC_ELEM as usize]
            || found[RANGE_BOUNDS_HISTOGRAM_ELEM as usize]
        {
            if !statatt_get_range_type(basetypcache, &raw mut rtypid) {
                ereport!(
                    WARNING,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "could not parse \"%s\": invalid data in expression %d",
                        argname,
                        exprnum as c_int
                    ),
                    errhint!(
                        "\"%s\", \"%s\", and \"%s\" can only be set for a range type.",
                        extexprargname_at(RANGE_LENGTH_HISTOGRAM_ELEM),
                        extexprargname_at(RANGE_EMPTY_FRAC_ELEM),
                        extexprargname_at(RANGE_BOUNDS_HISTOGRAM_ELEM)
                    )
                );
                break 'pg_statistic_error;
            }
        }

        /* null_frac */
        if found[NULL_FRAC_ELEM as usize] {
            let mut datum: Datum = 0; /* uninitialized in the C */

            if jbv_to_infunc_datum(
                valp(NULL_FRAC_ELEM),
                Some(float4in),
                exprnum,
                extexprargname_at(NULL_FRAC_ELEM),
                &raw mut datum,
            ) {
                values[(Anum_pg_statistic_stanullfrac - 1) as usize] = datum;
            } else {
                break 'pg_statistic_error;
            }
        }

        /* avg_width */
        if found[AVG_WIDTH_ELEM as usize] {
            let mut datum: Datum = 0; /* uninitialized in the C */

            if jbv_to_infunc_datum(
                valp(AVG_WIDTH_ELEM),
                Some(int4in),
                exprnum,
                extexprargname_at(AVG_WIDTH_ELEM),
                &raw mut datum,
            ) {
                values[(Anum_pg_statistic_stawidth - 1) as usize] = datum;
            } else {
                break 'pg_statistic_error;
            }
        }

        /* n_distinct */
        if found[N_DISTINCT_ELEM as usize] {
            let mut datum: Datum = 0; /* uninitialized in the C */

            if jbv_to_infunc_datum(
                valp(N_DISTINCT_ELEM),
                Some(float4in),
                exprnum,
                extexprargname_at(N_DISTINCT_ELEM),
                &raw mut datum,
            ) {
                values[(Anum_pg_statistic_stadistinct - 1) as usize] = datum;
            } else {
                break 'pg_statistic_error;
            }
        }

        /*
         * The STAKIND statistics are the same as the ones found in attribute
         * stats.  However, these are all derived from json strings, whereas the
         * ones derived for attribute stats are a mix of datatypes.  This limits
         * the opportunities for code sharing between the two.
         *
         * Some statistic kinds have both a stanumbers and a stavalues components.
         * In those cases, both values must either be NOT NULL or both NULL, and
         * if they aren't then we need to reject that stakind completely.
         * Currently we go a step further and reject the expression array
         * completely.
         */

        if found[MOST_COMMON_VALS_ELEM as usize] {
            let stavalues: Datum;
            let stanumbers: Datum;
            let mut val_ok: bool = false;
            let mut num_ok: bool = false;
            let mut s: *mut c_char;

            s = jbv_string_get_cstr(valp(MOST_COMMON_VALS_ELEM));
            stavalues = array_in_safe(
                array_in_fn,
                s,
                typid,
                typmod,
                exprnum,
                extexprargname_at(MOST_COMMON_VALS_ELEM),
                false,
                &raw mut val_ok,
            );

            pfree(s as *mut c_void);

            s = jbv_string_get_cstr(valp(MOST_COMMON_FREQS_ELEM));
            stanumbers = array_in_safe(
                array_in_fn,
                s,
                FLOAT4OID as Oid,
                -1,
                exprnum,
                extexprargname_at(MOST_COMMON_FREQS_ELEM),
                false,
                &raw mut num_ok,
            );
            pfree(s as *mut c_void);

            /* Only set the slot if both datums have been built */
            if val_ok && num_ok {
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
                    break 'pg_statistic_error;
                }

                statatt_set_slot(
                    values.as_mut_ptr(),
                    nulls.as_mut_ptr(),
                    replaces.as_mut_ptr(),
                    STATISTIC_KIND_MCV as int16,
                    (*basetypcache).eq_opr,
                    typcoll,
                    stanumbers,
                    false,
                    stavalues,
                    false,
                );
            } else {
                break 'pg_statistic_error;
            }
        }

        /* STATISTIC_KIND_HISTOGRAM */
        if found[HISTOGRAM_BOUNDS_ELEM as usize] {
            let stavalues: Datum;
            let mut val_ok: bool = false;
            let s: *mut c_char = jbv_string_get_cstr(valp(HISTOGRAM_BOUNDS_ELEM));

            stavalues = array_in_safe(
                array_in_fn,
                s,
                typid,
                typmod,
                exprnum,
                extexprargname_at(HISTOGRAM_BOUNDS_ELEM),
                false,
                &raw mut val_ok,
            );
            pfree(s as *mut c_void);

            if val_ok {
                statatt_set_slot(
                    values.as_mut_ptr(),
                    nulls.as_mut_ptr(),
                    replaces.as_mut_ptr(),
                    STATISTIC_KIND_HISTOGRAM as int16,
                    (*basetypcache).lt_opr,
                    typcoll,
                    0 as Datum,
                    true,
                    stavalues,
                    false,
                );
            } else {
                break 'pg_statistic_error;
            }
        }

        /* STATISTIC_KIND_CORRELATION */
        if found[CORRELATION_ELEM as usize] {
            let mut corr: [Datum; 1] = [0 as Datum];

            if jbv_to_infunc_datum(
                valp(CORRELATION_ELEM),
                Some(float4in),
                exprnum,
                extexprargname_at(CORRELATION_ELEM),
                corr.as_mut_ptr(),
            ) {
                let arry: *mut ArrayType =
                    construct_array_builtin(corr.as_mut_ptr(), 1, FLOAT4OID as Oid);
                let stanumbers: Datum = PointerGetDatum(arry);

                statatt_set_slot(
                    values.as_mut_ptr(),
                    nulls.as_mut_ptr(),
                    replaces.as_mut_ptr(),
                    STATISTIC_KIND_CORRELATION as int16,
                    (*basetypcache).lt_opr,
                    typcoll,
                    stanumbers,
                    false,
                    0 as Datum,
                    true,
                );
            } else {
                break 'pg_statistic_error;
            }
        }

        /* STATISTIC_KIND_MCELEM */
        if found[MOST_COMMON_ELEMS_ELEM as usize] {
            let stavalues: Datum;
            let stanumbers: Datum;
            let mut val_ok: bool = false;
            let mut num_ok: bool = false;
            let mut s: *mut c_char;

            s = jbv_string_get_cstr(valp(MOST_COMMON_ELEMS_ELEM));
            stavalues = array_in_safe(
                array_in_fn,
                s,
                elemtypid,
                typmod,
                exprnum,
                extexprargname_at(MOST_COMMON_ELEMS_ELEM),
                true,
                &raw mut val_ok,
            );
            pfree(s as *mut c_void);

            s = jbv_string_get_cstr(valp(MOST_COMMON_ELEM_FREQS_ELEM));
            stanumbers = array_in_safe(
                array_in_fn,
                s,
                FLOAT4OID as Oid,
                -1,
                exprnum,
                extexprargname_at(MOST_COMMON_ELEM_FREQS_ELEM),
                false,
                &raw mut num_ok,
            );
            pfree(s as *mut c_void);

            /* Only set the slot if both datums have been built */
            if val_ok && num_ok {
                statatt_set_slot(
                    values.as_mut_ptr(),
                    nulls.as_mut_ptr(),
                    replaces.as_mut_ptr(),
                    STATISTIC_KIND_MCELEM as int16,
                    elemeqopr,
                    typcoll,
                    stanumbers,
                    false,
                    stavalues,
                    false,
                );
            } else {
                break 'pg_statistic_error;
            }
        }

        /* STATISTIC_KIND_DECHIST */
        if found[ELEM_COUNT_HISTOGRAM_ELEM as usize] {
            let stanumbers: Datum;
            let mut num_ok: bool = false;
            let s: *mut c_char;

            s = jbv_string_get_cstr(valp(ELEM_COUNT_HISTOGRAM_ELEM));
            stanumbers = array_in_safe(
                array_in_fn,
                s,
                FLOAT4OID as Oid,
                -1,
                exprnum,
                extexprargname_at(ELEM_COUNT_HISTOGRAM_ELEM),
                false,
                &raw mut num_ok,
            );
            pfree(s as *mut c_void);

            if num_ok {
                statatt_set_slot(
                    values.as_mut_ptr(),
                    nulls.as_mut_ptr(),
                    replaces.as_mut_ptr(),
                    STATISTIC_KIND_DECHIST as int16,
                    elemeqopr,
                    typcoll,
                    stanumbers,
                    false,
                    0 as Datum,
                    true,
                );
            } else {
                break 'pg_statistic_error;
            }
        }

        /*
         * STATISTIC_KIND_BOUNDS_HISTOGRAM
         *
         * This stakind appears before STATISTIC_KIND_RANGE_LENGTH_HISTOGRAM even
         * though it is numerically greater, and all other stakinds appear in
         * numerical order.
         */
        if found[RANGE_BOUNDS_HISTOGRAM_ELEM as usize] {
            let stavalues: Datum;
            let mut val_ok: bool = false;
            let s: *mut c_char;

            Assert!(OidIsValid(rtypid));

            s = jbv_string_get_cstr(valp(RANGE_BOUNDS_HISTOGRAM_ELEM));

            stavalues = array_in_safe(
                array_in_fn,
                s,
                rtypid,
                typmod,
                exprnum,
                extexprargname_at(RANGE_BOUNDS_HISTOGRAM_ELEM),
                false,
                &raw mut val_ok,
            );

            if val_ok {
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
                break 'pg_statistic_error;
            }
        }

        /* STATISTIC_KIND_RANGE_LENGTH_HISTOGRAM */
        if found[RANGE_LENGTH_HISTOGRAM_ELEM as usize] {
            let mut empty_frac: [Datum; 1] = [0 as Datum];
            let stavalues: Datum;
            let stanumbers: Datum;
            let mut val_ok: bool = false;
            let s: *mut c_char;

            if jbv_to_infunc_datum(
                valp(RANGE_EMPTY_FRAC_ELEM),
                Some(float4in),
                exprnum,
                extexprargname_at(RANGE_EMPTY_FRAC_ELEM),
                empty_frac.as_mut_ptr(),
            ) {
                let arry: *mut ArrayType =
                    construct_array_builtin(empty_frac.as_mut_ptr(), 1, FLOAT4OID as Oid);

                stanumbers = PointerGetDatum(arry);
            } else {
                break 'pg_statistic_error;
            }

            s = jbv_string_get_cstr(valp(RANGE_LENGTH_HISTOGRAM_ELEM));
            stavalues = array_in_safe(
                array_in_fn,
                s,
                FLOAT8OID as Oid,
                -1,
                exprnum,
                extexprargname_at(RANGE_LENGTH_HISTOGRAM_ELEM),
                true,
                &raw mut val_ok,
            );

            if val_ok {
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
                break 'pg_statistic_error;
            }
        }

        pgstup = heap_form_tuple(RelationGetDescr(pgsd), values.as_ptr(), nulls.as_ptr());
        pgstdat = heap_copy_tuple_as_datum(pgstup, RelationGetDescr(pgsd));

        heap_freetuple(pgstup);

        *pg_statistic_ok = true;

        return pgstdat;
    }

    /* pg_statistic_error: */
    0 as Datum
}

/*
 * Create the stxdexpr datum, which is an array of pg_statistic rows with all
 * of the object identification fields left at defaults, using the json array
 * of objects/nulls referenced against the datatypes for the expressions.
 *
 * The exprs_is_perfect will be set to true if all pg_statistic rows were
 * imported cleanly.  If any of them experienced a problem (and thus were
 * set as if they were null), then the expression is kept but exprs_is_perfect
 * will be marked as false.
 *
 * This datum is needed to fill out a complete pg_statistic_ext_data tuple.
 */
unsafe fn import_expressions(
    pgsd: Relation,
    numexprs: c_int,
    atttypids: *mut Oid,
    atttypmods: *mut int32,
    atttypcolls: *mut Oid,
    exprs_jsonb: *mut Jsonb,
    exprs_is_perfect: *mut bool,
) -> Datum {
    pg_func!(import_expressions);
    let argname: *const c_char = extarginfo_argname(EXPRESSIONS_ARG);
    let pgstypoid: Oid = get_rel_type_id(StatisticRelationId as Oid);
    let mut astate: *mut ArrayBuildState = null_mut();
    let mut result: Datum = 0 as Datum;
    let mut num_import_ok: c_int = 0;
    let root: *mut JsonbContainer;
    let num_root_elements: c_int;

    let mut array_in_fn: MaybeUninit<FmgrInfo> = MaybeUninit::uninit();

    *exprs_is_perfect = false;

    'exprs_error: {
        /* Json schema must be [{expr},...] */
        if !JB_ROOT_IS_ARRAY(exprs_jsonb) {
            ereport!(
                WARNING,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("could not parse \"%s\": root-level array required", argname)
            );
            break 'exprs_error;
        }

        root = &raw mut (*exprs_jsonb).root;

        /*
         * The number of elements in the array must match the number of
         * expressions in the stats object definition.
         */
        num_root_elements = JsonContainerSize(root) as c_int;
        if numexprs != num_root_elements {
            ereport!(
                WARNING,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "could not parse \"%s\": incorrect number of elements (%d required)",
                    argname,
                    numexprs
                )
            );
            break 'exprs_error;
        }

        fmgr_info(F_ARRAY_IN as Oid, array_in_fn.as_mut_ptr());

        /*
         * Iterate over each expected expression object in the array.  Some of
         * them could be null.  If the element is a completely wrong data type,
         * give a WARNING and then treat the element like a NULL element in the
         * result array.
         *
         * Each expression *MUST* have a value appended in the result pg_statistic
         * array.
         */
        let mut i: c_int = 0;
        while i < numexprs {
            let mut pgstdat: Datum = 0 as Datum;
            let mut isnull: bool = false;
            let exprattnum: AttrNumber = (-1 - i) as AttrNumber;

            let elem: *mut JsonbValue = getIthJsonbValueFromContainer(root, i as uint32);

            match (*elem).type_ {
                jbvBinary => {
                    let mut sta_ok: bool = false;

                    /* a real stats object */
                    pgstdat = import_pg_statistic(
                        pgsd,
                        (*elem).val.binary.data,
                        exprattnum,
                        array_in_fn.as_mut_ptr(),
                        *atttypids.offset(i as isize),
                        *atttypmods.offset(i as isize),
                        *atttypcolls.offset(i as isize),
                        &raw mut sta_ok,
                    );

                    /*
                     * If some incorrect data has been found, assign NULL for
                     * this expression as a mean to give up.
                     */
                    if sta_ok {
                        num_import_ok += 1;
                    } else {
                        isnull = true;
                        pgstdat = 0 as Datum;
                    }
                }

                jbvNull => {
                    /* NULL placeholder for invalid data, still fine */
                    isnull = true;
                    num_import_ok += 1;
                }

                _ => {
                    /* cannot possibly be valid */
                    ereport!(
                        WARNING,
                        errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                        errmsg!(
                            "could not parse \"%s\": invalid element in expression %d",
                            argname,
                            exprattnum as c_int
                        )
                    );
                    break 'exprs_error;
                }
            }

            astate = accumArrayResult(astate, pgstdat, isnull, pgstypoid, CurrentMemoryContext);
            i += 1;
        }

        /*
         * The expressions datum is perfect *if and only if* all of the
         * pg_statistic elements were also ok, for a number of elements equal to
         * the number of expressions.  Anything else means a failure in restoring
         * the data of this statistics object.
         */
        *exprs_is_perfect = num_import_ok == numexprs;

        if !astate.is_null() {
            result = makeArrayResult(astate, CurrentMemoryContext);
        }

        return result;
    }

    /* exprs_error: */
    if !astate.is_null() {
        pfree(astate as *mut c_void);
    }
    0 as Datum
}

/*
 * Remove an existing pg_statistic_ext_data row for a given pg_statistic_ext
 * row and "inherited" pair.
 */
unsafe fn delete_pg_statistic_ext_data(stxoid: Oid, inherited: bool) -> bool {
    let sed: Relation = table_open(
        StatisticExtDataRelationId as Oid,
        RowExclusiveLock as LOCKMODE,
    );
    let oldtup: HeapTuple;
    let mut result: bool = false;

    /* Is there already a pg_statistic_ext_data tuple for this attribute? */
    oldtup = SearchSysCache2(
        STATEXTDATASTXOID,
        ObjectIdGetDatum(stxoid),
        BoolGetDatum(inherited),
    );

    if HeapTupleIsValid(oldtup) {
        CatalogTupleDelete(sed, &raw const (*oldtup).t_self);
        ReleaseSysCache(oldtup);
        result = true;
    }

    table_close(sed, RowExclusiveLock as LOCKMODE);

    CommandCounterIncrement();

    result
}

/*
 * Restore (insert or replace) statistics for the given statistics object.
 *
 * This function accepts variadic arguments in key-value pairs, which are
 * given to stats_fill_fcinfo_from_arg_pairs to be mapped into positional
 * arguments.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_restore_extended_stats(fcinfo: FunctionCallInfo) -> Datum {
    LOCAL_FCINFO!(positional_fcinfo, NUM_EXTENDED_STATS_ARGS);
    let mut result: bool = true;

    InitFunctionCallInfoData(
        positional_fcinfo,
        null_mut(),
        NUM_EXTENDED_STATS_ARGS as i16,
        InvalidOid,
        null_mut(),
        null_mut(),
    );

    if !stats_fill_fcinfo_from_arg_pairs(fcinfo, positional_fcinfo, extarginfo_ptr()) {
        result = false;
    }

    if !extended_statistics_update(positional_fcinfo) {
        result = false;
    }

    BoolGetDatum(result)
}

/*
 * Delete statistics for the given statistics object.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_clear_extended_stats(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_clear_extended_stats);
    let relnspname: *mut c_char;
    let relname: *mut c_char;
    let nspname: *mut c_char;
    let nspoid: Oid;
    let relid: Oid;
    let stxname: *mut c_char;
    let inherited: bool;
    let pg_stext: Relation;
    let tup: HeapTuple;
    let stxform: Form_pg_statistic_ext;
    let mut locked_table: Oid = InvalidOid;

    /* relation arguments */
    stats_check_required_arg(fcinfo, extarginfo_ptr(), RELSCHEMA_ARG);
    relnspname = TextDatumGetCString(PG_GETARG_DATUM(fcinfo, RELSCHEMA_ARG as usize));
    stats_check_required_arg(fcinfo, extarginfo_ptr(), RELNAME_ARG);
    relname = TextDatumGetCString(PG_GETARG_DATUM(fcinfo, RELNAME_ARG as usize));

    /* extended statistics arguments */
    stats_check_required_arg(fcinfo, extarginfo_ptr(), STATSCHEMA_ARG);
    nspname = TextDatumGetCString(PG_GETARG_DATUM(fcinfo, STATSCHEMA_ARG as usize));
    stats_check_required_arg(fcinfo, extarginfo_ptr(), STATNAME_ARG);
    stxname = TextDatumGetCString(PG_GETARG_DATUM(fcinfo, STATNAME_ARG as usize));
    stats_check_required_arg(fcinfo, extarginfo_ptr(), INHERITED_ARG);
    inherited = PG_GETARG_BOOL(fcinfo, INHERITED_ARG as usize);

    if RecoveryInProgress() {
        ereport!(
            WARNING,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("recovery is in progress"),
            errhint!("Statistics cannot be modified during recovery.")
        );
        return 0 as Datum;
    }

    /*
     * First open the relation where we expect to find the statistics.  This
     * is similar to relation and attribute statistics, so as ACL checks are
     * done before any locks are taken, even before any attempts related to
     * the extended stats object.
     */
    relid = RangeVarGetRelidExtended(
        makeRangeVar(relnspname, relname, -1),
        ShareUpdateExclusiveLock as LOCKMODE,
        0,
        Some(RangeVarCallbackForStats),
        &raw mut locked_table as *mut c_void,
    );

    /* Now check if the namespace of the stats object exists. */
    nspoid = get_namespace_oid(nspname, true);
    if nspoid == InvalidOid {
        ereport!(
            WARNING,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("could not find schema \"%s\"", nspname)
        );
        return 0 as Datum;
    }

    pg_stext = table_open(StatisticExtRelationId as Oid, RowExclusiveLock as LOCKMODE);
    tup = get_pg_statistic_ext(pg_stext, nspoid, stxname);

    if !HeapTupleIsValid(tup) {
        table_close(pg_stext, RowExclusiveLock as LOCKMODE);
        ereport!(
            WARNING,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "could not find extended statistics object \"%s.%s\"",
                nspname,
                stxname
            )
        );
        return 0 as Datum;
    }

    stxform = GETSTRUCT(tup) as Form_pg_statistic_ext;

    /*
     * This should be consistent, based on the lock taken on the table when we
     * started.
     */
    if (*stxform).stxrelid != relid {
        heap_freetuple(tup);
        table_close(pg_stext, RowExclusiveLock as LOCKMODE);
        ereport!(
            WARNING,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "could not clear extended statistics object \"%s.%s\": incorrect relation \"%s.%s\" specified",
                get_namespace_name(nspoid),
                stxname,
                relnspname,
                relname
            )
        );
        return 0 as Datum;
    }

    delete_pg_statistic_ext_data((*stxform).oid, inherited);
    heap_freetuple(tup);

    table_close(pg_stext, RowExclusiveLock as LOCKMODE);

    0 as Datum
}
