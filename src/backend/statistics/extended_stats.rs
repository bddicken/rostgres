/*-------------------------------------------------------------------------
 *
 * extended_stats.rs
 *	  POSTGRES extended statistics
 *
 * Generic code supporting statistics objects created via CREATE STATISTICS.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/statistics/extended_stats.rs
 *
 * Ported from extended_stats.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(BuildRelationExtStatistics(_, _, _, _, _, _, _));
pg_check_decl!(HasRelationExtStatistics(_));
pg_check_decl!(ComputeExtStatisticsRows(_, _, _));
pg_check_decl!(statext_is_kind_built(_, _));
pg_check_decl!(multi_sort_init(_));
pg_check_decl!(multi_sort_add_dimension(_, _, _, _));
pg_check_decl!(multi_sort_compare(_, _, _));
pg_check_decl!(multi_sort_compare_dim(_, _, _, _));
pg_check_decl!(multi_sort_compare_dims(_, _, _, _, _));
pg_check_decl!(compare_scalars_simple(_, _, _));
pg_check_decl!(compare_datums_simple(_, _, _));
pg_check_decl!(build_attnums_array(_, _, _));
pg_check_decl!(build_sorted_items(_, _, _, _, _));
pg_check_decl!(has_stats_of_kind(_, _));
pg_check_decl!(choose_best_statistics(_, _, _, _, _, _));
pg_check_decl!(statext_clauselist_selectivity(_, _, _, _, _, _, _, _));
pg_check_decl!(examine_opclause_args(_, _, _, _));
pg_check_decl!(statext_expressions_load(_, _, _));

/*
 * To avoid consuming too much memory during analysis and/or too much space
 * in the resulting pg_statistic rows, we ignore varlena datums that are wider
 * than WIDTH_THRESHOLD (after detoasting!).  This is legitimate for MCV
 * and distinct-value calculations since a wide value is unlikely to be
 * duplicated at all, much less be a most-common value.  For the same reason,
 * ignoring wide values will not affect our estimates of histogram bin
 * boundaries very much.
 */
const WIDTH_THRESHOLD: c_int = 1024;

/*
 * Used internally to refer to an individual statistics object, i.e.,
 * a pg_statistic_ext entry.
 */
#[repr(C)]
struct StatExtEntry {
    statOid: Oid,            /* OID of pg_statistic_ext entry */
    schema: *mut c_char,     /* statistics object's schema */
    name: *mut c_char,       /* statistics object's name */
    columns: *mut Bitmapset, /* attribute numbers covered by the object */
    types: *mut List,        /* 'char' list of enabled statistics kinds */
    stattarget: c_int,       /* statistics target (-1 for default) */
    exprs: *mut List,        /* expressions */
}

/* sizeof and offsetof from the C (compiled against the 19.0 headers) */
const _: () = assert!(size_of::<StatExtEntry>() == 56);
const _: () = assert!(offset_of!(StatExtEntry, statOid) == 0);
const _: () = assert!(offset_of!(StatExtEntry, schema) == 8);
const _: () = assert!(offset_of!(StatExtEntry, name) == 16);
const _: () = assert!(offset_of!(StatExtEntry, columns) == 24);
const _: () = assert!(offset_of!(StatExtEntry, types) == 32);
const _: () = assert!(offset_of!(StatExtEntry, stattarget) == 40);
const _: () = assert!(offset_of!(StatExtEntry, exprs) == 48);

/* Information needed to analyze a single simple expression. */
#[repr(C)]
struct AnlExprData {
    expr: *mut Node,                /* expression to analyze */
    vacattrstat: *mut VacAttrStats, /* statistics attrs to analyze */
}

/* sizeof and offsetof from the C (compiled against the 19.0 headers) */
const _: () = assert!(size_of::<AnlExprData>() == 16);
const _: () = assert!(offset_of!(AnlExprData, expr) == 0);
const _: () = assert!(offset_of!(AnlExprData, vacattrstat) == 8);

/* &mss->ssup[i] */
#[inline(always)]
unsafe fn mss_ssup(mss: MultiSortSupport, i: isize) -> SortSupport {
    (&raw mut (*mss).ssup).cast::<SortSupportData>().offset(i)
}

/* &stxkeys->values[i] */
#[inline(always)]
unsafe fn int2vector_values(v: *mut int2vector, i: isize) -> *mut int16 {
    (&raw mut (*v).values).cast::<int16>().offset(i)
}

#[inline(always)]
unsafe fn report_ext_stats_not_computed(onerel: Relation, stat: *mut StatExtEntry) {
    pg_func!(report_ext_stats_not_computed);
    if !AmAutoVacuumWorkerProcess() {
        ereport!(
            WARNING,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "statistics object \"%s.%s\" could not be computed for relation \"%s.%s\"",
                (*stat).schema,
                (*stat).name,
                get_namespace_name((*(*onerel).rd_rel).relnamespace),
                RelationGetRelationName(onerel)
            ),
            errtable(onerel)
        );
    }
}

/*
 * Compute requested extended stats, using the rows sampled for the plain
 * (single-column) stats.
 *
 * This fetches a list of stats types from pg_statistic_ext, computes the
 * requested stats, and serializes them back into the catalog.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BuildRelationExtStatistics(
    onerel: Relation,
    inh: bool,
    totalrows: f64,
    numrows: c_int,
    rows: *mut HeapTuple,
    natts: c_int,
    vacattrstats: *mut *mut VacAttrStats,
) {
    pg_func!(BuildRelationExtStatistics);
    let pg_stext: Relation;
    let mut lc: *mut ListCell;
    let statslist: *mut List;
    let cxt: MemoryContext;
    let oldcxt: MemoryContext;
    let mut ext_cnt: int64;

    /* Do nothing if there are no columns to analyze. */
    if natts == 0 {
        return;
    }

    /* the list of stats has to be allocated outside the memory context */
    pg_stext = table_open(StatisticExtRelationId as Oid, RowExclusiveLock as LOCKMODE);
    statslist = fetch_statentries_for_relation(pg_stext, onerel);

    /* memory context for building each statistics object */
    cxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"BuildRelationExtStatistics",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    oldcxt = MemoryContextSwitchTo(cxt);

    /* report this phase */
    if !statslist.is_null() {
        let index: [c_int; 2] = [PROGRESS_ANALYZE_PHASE, PROGRESS_ANALYZE_EXT_STATS_TOTAL];
        let val: [int64; 2] = [
            PROGRESS_ANALYZE_PHASE_COMPUTE_EXT_STATS as int64,
            list_length(statslist) as int64,
        ];

        pgstat_progress_update_multi_param(2, index.as_ptr(), val.as_ptr());
    }

    ext_cnt = 0;
    foreach!(lc, statslist, {
        let stat: *mut StatExtEntry = *lfirst(lc) as *mut StatExtEntry;
        let mut ndistinct: *mut MVNDistinct = null_mut();
        let mut dependencies: *mut MVDependencies = null_mut();
        let mut mcv: *mut MCVList = null_mut();
        let mut exprstats: Datum = 0 as Datum;
        let stats: *mut *mut VacAttrStats;
        let mut lc2: *mut ListCell;
        let stattarget: c_int;
        let mut data: *mut StatsBuildData;

        /*
         * Check if we can build these stats based on the column analyzed. If
         * not, report this fact (except in autovacuum) and move on.
         */
        stats = lookup_var_attr_stats((*stat).columns, (*stat).exprs, natts, vacattrstats);
        if stats.is_null() {
            report_ext_stats_not_computed(onerel, stat);
            continue;
        }

        /* compute statistics target for this statistics object */
        stattarget =
            statext_compute_stattarget((*stat).stattarget, bms_num_members((*stat).columns), stats);

        /*
         * Don't rebuild statistics objects with statistics target set to 0
         * (we just leave the existing values around, just like we do for
         * regular per-column statistics).
         */
        if stattarget == 0 {
            continue;
        }

        /* evaluate expressions (if the statistics object has any) */
        data = make_build_data(onerel, stat, numrows, rows, stats, stattarget);
        if data.is_null() {
            report_ext_stats_not_computed(onerel, stat);
            continue;
        }

        /* compute statistic of each requested type */
        foreach!(lc2, (*stat).types, {
            let t: c_char = *lfirst_int(lc2) as c_char;

            /* a char compared with a character constant, both as int */
            if t as c_int == STATS_EXT_NDISTINCT as c_int {
                ndistinct = statext_ndistinct_build(totalrows, data);
            } else if t as c_int == STATS_EXT_DEPENDENCIES as c_int {
                dependencies = statext_dependencies_build(data);
            } else if t as c_int == STATS_EXT_MCV as c_int {
                mcv = statext_mcv_build(data, totalrows, stattarget);
            } else if t as c_int == STATS_EXT_EXPRESSIONS as c_int {
                let exprdata: *mut AnlExprData;
                let nexprs: c_int;

                /* should not happen, thanks to checks when defining stats */
                if (*stat).exprs.is_null() {
                    elog!(
                        ERROR,
                        "requested expression stats, but there are no expressions"
                    );
                }

                exprdata = build_expr_data((*stat).exprs, stattarget);
                if exprdata.is_null() {
                    report_ext_stats_not_computed(onerel, stat);
                    data = null_mut();
                    break;
                }
                nexprs = list_length((*stat).exprs);

                compute_expr_stats(onerel, exprdata, nexprs, rows, numrows);

                exprstats = serialize_expr_stats(exprdata, nexprs);
            }
        });

        if data.is_null() {
            continue;
        }

        /* store the statistics in the catalog */
        statext_store(
            (*stat).statOid,
            inh,
            ndistinct,
            dependencies,
            mcv,
            exprstats,
            stats,
        );

        /* for reporting progress */
        ext_cnt += 1;
        pgstat_progress_update_param(PROGRESS_ANALYZE_EXT_STATS_COMPUTED, ext_cnt);

        /* free the data used for building this statistics object */
        MemoryContextReset(cxt);
    });

    MemoryContextSwitchTo(oldcxt);
    MemoryContextDelete(cxt);

    list_free(statslist);

    table_close(pg_stext, RowExclusiveLock as LOCKMODE);
}

/*
 * Test if the given relation has extended statistics objects.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn HasRelationExtStatistics(onerel: Relation) -> bool {
    let pg_statext: Relation;
    let scan: SysScanDesc;
    let mut skey: MaybeUninit<ScanKeyData> = MaybeUninit::uninit();
    let found: bool;

    pg_statext = table_open(StatisticExtRelationId as Oid, RowExclusiveLock as LOCKMODE);

    /*
     * Prepare to scan pg_statistic_ext for entries having stxrelid = this
     * rel.
     */
    ScanKeyInit(
        skey.as_mut_ptr(),
        Anum_pg_statistic_ext_stxrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationGetRelid(onerel)),
    );

    scan = systable_beginscan(
        pg_statext,
        StatisticExtRelidIndexId as Oid,
        true,
        null_mut(),
        1,
        skey.as_mut_ptr(),
    );

    found = HeapTupleIsValid(systable_getnext(scan));

    systable_endscan(scan);

    table_close(pg_statext, RowExclusiveLock as LOCKMODE);

    found
}

/*
 * ComputeExtStatisticsRows
 *		Compute number of rows required by extended statistics on a table.
 *
 * Computes number of rows we need to sample to build extended statistics on a
 * table. This only looks at statistics we can actually build - for example
 * when analyzing only some of the columns, this will skip statistics objects
 * that would require additional columns.
 *
 * See statext_compute_stattarget for details about how we compute the
 * statistics target for a statistics object (from the object target,
 * attribute targets and default statistics target).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ComputeExtStatisticsRows(
    onerel: Relation,
    natts: c_int,
    vacattrstats: *mut *mut VacAttrStats,
) -> c_int {
    let pg_stext: Relation;
    let mut lc: *mut ListCell;
    let lstats: *mut List;
    let cxt: MemoryContext;
    let oldcxt: MemoryContext;
    let mut result: c_int = 0;

    /* If there are no columns to analyze, just return 0. */
    if natts == 0 {
        return 0;
    }

    cxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"ComputeExtStatisticsRows",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    oldcxt = MemoryContextSwitchTo(cxt);

    pg_stext = table_open(StatisticExtRelationId as Oid, RowExclusiveLock as LOCKMODE);
    lstats = fetch_statentries_for_relation(pg_stext, onerel);

    foreach!(lc, lstats, {
        let stat: *mut StatExtEntry = *lfirst(lc) as *mut StatExtEntry;
        let stattarget: c_int;
        let stats: *mut *mut VacAttrStats;
        let nattrs: c_int = bms_num_members((*stat).columns);

        /*
         * Check if we can build this statistics object based on the columns
         * analyzed. If not, ignore it (don't report anything, we'll do that
         * during the actual build BuildRelationExtStatistics).
         */
        stats = lookup_var_attr_stats((*stat).columns, (*stat).exprs, natts, vacattrstats);

        if stats.is_null() {
            continue;
        }

        /*
         * Compute statistics target, based on what's set for the statistic
         * object itself, and for its attributes.
         */
        stattarget = statext_compute_stattarget((*stat).stattarget, nattrs, stats);

        /* Use the largest value for all statistics objects. */
        if stattarget > result {
            result = stattarget;
        }
    });

    table_close(pg_stext, RowExclusiveLock as LOCKMODE);

    MemoryContextSwitchTo(oldcxt);
    MemoryContextDelete(cxt);

    /* compute sample size based on the statistics target */
    300i32.wrapping_mul(result)
}

/*
 * statext_compute_stattarget
 *		compute statistics target for an extended statistic
 *
 * When computing target for extended statistics objects, we consider three
 * places where the target may be set - the statistics object itself,
 * attributes the statistics object is defined on, and then the default
 * statistics target.
 *
 * First we look at what's set for the statistics object itself, using the
 * ALTER STATISTICS ... SET STATISTICS command. If we find a valid value
 * there (i.e. not -1) we're done. Otherwise we look at targets set for any
 * of the attributes the statistic is defined on, and if there are columns
 * with defined target, we use the maximum value. We do this mostly for
 * backwards compatibility, because this is what we did before having
 * statistics target for extended statistics.
 *
 * And finally, if we still don't have a statistics target, we use the value
 * set in default_statistics_target.
 */
unsafe fn statext_compute_stattarget(
    mut stattarget: c_int,
    nattrs: c_int,
    stats: *mut *mut VacAttrStats,
) -> c_int {
    let mut i: c_int;

    /*
     * If there's statistics target set for the statistics object, use it. It
     * may be set to 0 which disables building of that statistic.
     */
    if stattarget >= 0 {
        return stattarget;
    }

    /*
     * The target for the statistics object is set to -1, in which case we
     * look at the maximum target set for any of the attributes the object is
     * defined on.
     */
    i = 0;
    while i < nattrs {
        /* keep the maximum statistics target */
        if (**stats.offset(i as isize)).attstattarget > stattarget {
            stattarget = (**stats.offset(i as isize)).attstattarget;
        }
        i += 1;
    }

    /*
     * If the value is still negative (so neither the statistics object nor
     * any of the columns have custom statistics target set), use the global
     * default target.
     */
    if stattarget < 0 {
        stattarget = default_statistics_target;
    }

    /* As this point we should have a valid statistics target. */
    Assert!((stattarget >= 0) && (stattarget <= MAX_STATISTICS_TARGET));

    stattarget
}

/*
 * statext_is_kind_built
 *		Is this stat kind built in the given pg_statistic_ext_data tuple?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn statext_is_kind_built(htup: HeapTuple, type_: c_char) -> bool {
    pg_func!(statext_is_kind_built);
    let attnum: AttrNumber;

    /*
     * The C switches on the char promoted to int; as u8 the comparison with
     * each character constant has the same outcome.
     */
    match type_ as u8 {
        STATS_EXT_NDISTINCT => {
            attnum = Anum_pg_statistic_ext_data_stxdndistinct as AttrNumber;
        }

        STATS_EXT_DEPENDENCIES => {
            attnum = Anum_pg_statistic_ext_data_stxddependencies as AttrNumber;
        }

        STATS_EXT_MCV => {
            attnum = Anum_pg_statistic_ext_data_stxdmcv as AttrNumber;
        }

        STATS_EXT_EXPRESSIONS => {
            attnum = Anum_pg_statistic_ext_data_stxdexpr as AttrNumber;
        }

        _ => {
            elog!(
                ERROR,
                "unexpected statistics type requested: %d",
                type_ as c_int
            );
        }
    }

    !heap_attisnull(htup, attnum as c_int, null_mut())
}

/*
 * Return a list (of StatExtEntry) of statistics objects for the given relation.
 */
unsafe fn fetch_statentries_for_relation(pg_statext: Relation, rel: Relation) -> *mut List {
    pg_func!(fetch_statentries_for_relation);
    let scan: SysScanDesc;
    let mut skey: MaybeUninit<ScanKeyData> = MaybeUninit::uninit();
    let mut htup: HeapTuple;
    let mut result: *mut List = NIL;
    let relid: Oid = RelationGetRelid(rel);

    /*
     * Prepare to scan pg_statistic_ext for entries having stxrelid = this
     * rel.
     */
    ScanKeyInit(
        skey.as_mut_ptr(),
        Anum_pg_statistic_ext_stxrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(relid),
    );

    scan = systable_beginscan(
        pg_statext,
        StatisticExtRelidIndexId as Oid,
        true,
        null_mut(),
        1,
        skey.as_mut_ptr(),
    );

    loop {
        htup = systable_getnext(scan);
        if !HeapTupleIsValid(htup) {
            break;
        }

        let entry: *mut StatExtEntry;
        let mut datum: Datum;
        let mut isnull: bool = false;
        let mut i: c_int;
        let arr: *mut ArrayType;
        let enabled: *mut c_char;
        let staForm: Form_pg_statistic_ext;
        let mut exprs: *mut List = NIL;

        entry = palloc0_object::<StatExtEntry>();
        staForm = GETSTRUCT(htup) as Form_pg_statistic_ext;
        (*entry).statOid = (*staForm).oid;
        (*entry).schema = get_namespace_name((*staForm).stxnamespace);
        (*entry).name = pstrdup(NameStr(&raw const (*staForm).stxname));
        i = 0;
        while i < (*staForm).stxkeys.dim1 {
            (*entry).columns = bms_add_member(
                (*entry).columns,
                *int2vector_values(&raw mut (*staForm).stxkeys, i as isize) as c_int,
            );
            i += 1;
        }

        datum = SysCacheGetAttr(
            STATEXTOID,
            htup,
            Anum_pg_statistic_ext_stxstattarget as AttrNumber,
            &raw mut isnull,
        );
        (*entry).stattarget = if isnull {
            -1
        } else {
            DatumGetInt16(datum) as c_int
        };

        /* decode the stxkind char array into a list of chars */
        datum = SysCacheGetAttrNotNull(
            STATEXTOID,
            htup,
            Anum_pg_statistic_ext_stxkind as AttrNumber,
        );
        arr = DatumGetArrayTypeP(datum);
        if ARR_NDIM(arr) != 1 || ARR_HASNULL(arr) || ARR_ELEMTYPE(arr) != CHAROID as Oid {
            elog!(ERROR, "stxkind is not a 1-D char array");
        }
        enabled = ARR_DATA_PTR(arr) as *mut c_char;
        i = 0;
        while i < *ARR_DIMS(arr).offset(0) {
            Assert!(
                (*enabled.offset(i as isize) as c_int == STATS_EXT_NDISTINCT as c_int)
                    || (*enabled.offset(i as isize) as c_int == STATS_EXT_DEPENDENCIES as c_int)
                    || (*enabled.offset(i as isize) as c_int == STATS_EXT_MCV as c_int)
                    || (*enabled.offset(i as isize) as c_int == STATS_EXT_EXPRESSIONS as c_int)
            );
            (*entry).types = lappend_int((*entry).types, *enabled.offset(i as isize) as c_int);
            i += 1;
        }

        /* decode expression (if any) */
        datum = SysCacheGetAttr(
            STATEXTOID,
            htup,
            Anum_pg_statistic_ext_stxexprs as AttrNumber,
            &raw mut isnull,
        );

        if !isnull {
            let exprsString: *mut c_char;

            exprsString = TextDatumGetCString(datum);
            exprs = stringToNode(exprsString) as *mut List;

            pfree(exprsString as *mut c_void);

            /* Expand virtual generated columns in the expressions */
            exprs = expand_generated_columns_in_expr(exprs as *mut Node, rel, 1) as *mut List;

            /*
             * Run the expressions through eval_const_expressions. This is not
             * just an optimization, but is necessary, because the planner
             * will be comparing them to similarly-processed qual clauses, and
             * may fail to detect valid matches without this.  We must not use
             * canonicalize_qual, however, since these aren't qual
             * expressions.
             */
            exprs = eval_const_expressions(null_mut(), exprs as *mut Node) as *mut List;

            /* May as well fix opfuncids too */
            fix_opfuncids(exprs as *mut Node);
        }

        (*entry).exprs = exprs;

        result = lappend(result, entry as *mut c_void);
    }

    systable_endscan(scan);

    result
}

/*
 * examine_attribute -- pre-analysis of a single column
 *
 * Determine whether the column is analyzable; if so, create and initialize
 * a VacAttrStats struct for it.  If not, return NULL.
 */
unsafe fn examine_attribute(expr: *mut Node) -> *mut VacAttrStats {
    pg_func!(examine_attribute);
    let typtuple: HeapTuple;
    let stats: *mut VacAttrStats;
    let mut i: c_int;
    let ok: bool;

    /*
     * Create the VacAttrStats struct.
     */
    stats = palloc0_object::<VacAttrStats>();
    (*stats).attstattarget = -1;

    /*
     * When analyzing an expression, believe the expression tree's type not
     * the column datatype --- the latter might be the opckeytype storage type
     * of the opclass, which is not interesting for our purposes.  (Note: if
     * we did anything with non-expression statistics columns, we'd need to
     * figure out where to get the correct type info from, but for now that's
     * not a problem.)	It's not clear whether anyone will care about the
     * typmod, but we store that too just in case.
     */
    (*stats).attrtypid = exprType(expr);
    (*stats).attrtypmod = exprTypmod(expr);
    (*stats).attrcollid = exprCollation(expr);

    typtuple = SearchSysCacheCopy1(TYPEOID, ObjectIdGetDatum((*stats).attrtypid));
    if !HeapTupleIsValid(typtuple) {
        elog!(ERROR, "cache lookup failed for type %u", (*stats).attrtypid);
    }
    (*stats).attrtype = GETSTRUCT(typtuple) as Form_pg_type;

    /*
     * We don't actually analyze individual attributes, so no need to set the
     * memory context.
     */
    (*stats).anl_context = null_mut();
    (*stats).tupattnum = InvalidAttrNumber as c_int;

    /*
     * The fields describing the stats->stavalues[n] element types default to
     * the type of the data being analyzed, but the type-specific typanalyze
     * function can change them if it wants to store something else.
     */
    i = 0;
    while i < STATISTIC_NUM_SLOTS {
        /* i < STATISTIC_NUM_SLOTS, the arrays' length */
        (*stats).statypid[i as usize] = (*stats).attrtypid;
        (*stats).statyplen[i as usize] = (*(*stats).attrtype).typlen;
        (*stats).statypbyval[i as usize] = (*(*stats).attrtype).typbyval;
        (*stats).statypalign[i as usize] = (*(*stats).attrtype).typalign;
        i += 1;
    }

    /*
     * Call the type-specific typanalyze function.  If none is specified, use
     * std_typanalyze().
     */
    if OidIsValid((*(*stats).attrtype).typanalyze) {
        ok = DatumGetBool(OidFunctionCall1(
            (*(*stats).attrtype).typanalyze,
            PointerGetDatum(stats),
        ));
    } else {
        ok = std_typanalyze(stats);
    }

    if !ok || (*stats).compute_stats.is_none() || (*stats).minrows <= 0 {
        heap_freetuple(typtuple);
        pfree(stats as *mut c_void);
        return null_mut();
    }

    stats
}

/*
 * examine_expression -- pre-analysis of a single expression
 *
 * Determine whether the expression is analyzable; if so, create and initialize
 * a VacAttrStats struct for it.  If not, return NULL.
 */
unsafe fn examine_expression(expr: *mut Node, stattarget: c_int) -> *mut VacAttrStats {
    pg_func!(examine_expression);
    let typtuple: HeapTuple;
    let stats: *mut VacAttrStats;
    let mut i: c_int;
    let ok: bool;

    Assert!(!expr.is_null());

    /*
     * Create the VacAttrStats struct.
     */
    stats = palloc0_object::<VacAttrStats>();

    /*
     * We can't have statistics target specified for the expression, so we
     * could use either the default_statistics_target, or the target computed
     * for the extended statistics. The second option seems more reasonable.
     */
    (*stats).attstattarget = stattarget;

    /*
     * When analyzing an expression, believe the expression tree's type.
     */
    (*stats).attrtypid = exprType(expr);
    (*stats).attrtypmod = exprTypmod(expr);

    /*
     * We don't allow collation to be specified in CREATE STATISTICS, so we
     * have to use the collation specified for the expression. It's possible
     * to specify the collation in the expression "(col COLLATE "en_US")" in
     * which case exprCollation() does the right thing.
     */
    (*stats).attrcollid = exprCollation(expr);

    typtuple = SearchSysCacheCopy1(TYPEOID, ObjectIdGetDatum((*stats).attrtypid));
    if !HeapTupleIsValid(typtuple) {
        elog!(ERROR, "cache lookup failed for type %u", (*stats).attrtypid);
    }

    (*stats).attrtype = GETSTRUCT(typtuple) as Form_pg_type;
    (*stats).anl_context = CurrentMemoryContext; /* XXX should be using
     * something else? */
    (*stats).tupattnum = InvalidAttrNumber as c_int;

    /*
     * The fields describing the stats->stavalues[n] element types default to
     * the type of the data being analyzed, but the type-specific typanalyze
     * function can change them if it wants to store something else.
     */
    i = 0;
    while i < STATISTIC_NUM_SLOTS {
        /* i < STATISTIC_NUM_SLOTS, the arrays' length */
        (*stats).statypid[i as usize] = (*stats).attrtypid;
        (*stats).statyplen[i as usize] = (*(*stats).attrtype).typlen;
        (*stats).statypbyval[i as usize] = (*(*stats).attrtype).typbyval;
        (*stats).statypalign[i as usize] = (*(*stats).attrtype).typalign;
        i += 1;
    }

    /*
     * Call the type-specific typanalyze function.  If none is specified, use
     * std_typanalyze().
     */
    if OidIsValid((*(*stats).attrtype).typanalyze) {
        ok = DatumGetBool(OidFunctionCall1(
            (*(*stats).attrtype).typanalyze,
            PointerGetDatum(stats),
        ));
    } else {
        ok = std_typanalyze(stats);
    }

    if !ok || (*stats).compute_stats.is_none() || (*stats).minrows <= 0 {
        heap_freetuple(typtuple);
        pfree(stats as *mut c_void);
        return null_mut();
    }

    stats
}

/*
 * Using 'vacatts' of size 'nvacatts' as input data, return a newly-built
 * VacAttrStats array which includes only the items corresponding to
 * attributes indicated by 'attrs'.  If we don't have all of the per-column
 * stats available to compute the extended stats, then we return NULL to
 * indicate to the caller that the stats should not be built.
 */
unsafe fn lookup_var_attr_stats(
    attrs: *mut Bitmapset,
    exprs: *mut List,
    nvacatts: c_int,
    vacatts: *mut *mut VacAttrStats,
) -> *mut *mut VacAttrStats {
    let mut i: c_int = 0;
    let mut x: c_int = -1;
    let natts: c_int;
    let stats: *mut *mut VacAttrStats;
    let mut lc: *mut ListCell;

    natts = bms_num_members(attrs) + list_length(exprs);

    stats = palloc((natts as Size).wrapping_mul(size_of::<*mut VacAttrStats>()))
        as *mut *mut VacAttrStats;

    /* lookup VacAttrStats info for the requested columns (same attnum) */
    loop {
        x = bms_next_member(attrs, x);
        if x < 0 {
            break;
        }

        let mut j: c_int;

        *stats.offset(i as isize) = null_mut();
        j = 0;
        while j < nvacatts {
            if x == (**vacatts.offset(j as isize)).tupattnum {
                *stats.offset(i as isize) = *vacatts.offset(j as isize);
                break;
            }
            j += 1;
        }

        if (*stats.offset(i as isize)).is_null() {
            /*
             * Looks like stats were not gathered for one of the columns
             * required. We'll be unable to build the extended stats without
             * this column.
             */
            pfree(stats as *mut c_void);
            return null_mut();
        }

        i += 1;
    }

    /* also add info for expressions */
    foreach!(lc, exprs, {
        let expr: *mut Node = *lfirst(lc) as *mut Node;

        *stats.offset(i as isize) = examine_attribute(expr);

        /*
         * If the expression has been found as non-analyzable, give up.  We
         * will not be able to build extended stats with it.
         */
        if (*stats.offset(i as isize)).is_null() {
            pfree(stats as *mut c_void);
            return null_mut();
        }

        /*
         * XXX We need tuple descriptor later, and we just grab it from
         * stats[0]->tupDesc (see e.g. statext_mcv_build). But as coded
         * examine_attribute does not set that, so just grab it from the first
         * vacatts element.
         */
        (**stats.offset(i as isize)).tupDesc = (**vacatts.offset(0)).tupDesc;

        i += 1;
    });

    stats
}

/*
 * statext_store
 *	Serializes the statistics and stores them into the pg_statistic_ext_data
 *	tuple.
 */
unsafe fn statext_store(
    statOid: Oid,
    inh: bool,
    ndistinct: *mut MVNDistinct,
    dependencies: *mut MVDependencies,
    mcv: *mut MCVList,
    exprs: Datum,
    stats: *mut *mut VacAttrStats,
) {
    let pg_stextdata: Relation;
    let stup: HeapTuple;
    /* uninitialized in the C; set by the memsets below */
    let mut values: [Datum; Natts_pg_statistic_ext_data as usize] =
        [0; Natts_pg_statistic_ext_data as usize];
    let mut nulls: [bool; Natts_pg_statistic_ext_data as usize] =
        [false; Natts_pg_statistic_ext_data as usize];

    pg_stextdata = table_open(
        StatisticExtDataRelationId as Oid,
        RowExclusiveLock as LOCKMODE,
    );

    memset(
        nulls.as_mut_ptr() as *mut c_void,
        true as c_int,
        size_of::<[bool; Natts_pg_statistic_ext_data as usize]>(),
    );
    memset(
        values.as_mut_ptr() as *mut c_void,
        0,
        size_of::<[Datum; Natts_pg_statistic_ext_data as usize]>(),
    );

    /* basic info */
    values[(Anum_pg_statistic_ext_data_stxoid - 1) as usize] = ObjectIdGetDatum(statOid);
    nulls[(Anum_pg_statistic_ext_data_stxoid - 1) as usize] = false;

    values[(Anum_pg_statistic_ext_data_stxdinherit - 1) as usize] = BoolGetDatum(inh);
    nulls[(Anum_pg_statistic_ext_data_stxdinherit - 1) as usize] = false;

    /*
     * Construct a new pg_statistic_ext_data tuple, replacing the calculated
     * stats.
     */
    if !ndistinct.is_null() {
        let data: *mut bytea = statext_ndistinct_serialize(ndistinct);

        nulls[(Anum_pg_statistic_ext_data_stxdndistinct - 1) as usize] = data.is_null();
        values[(Anum_pg_statistic_ext_data_stxdndistinct - 1) as usize] = PointerGetDatum(data);
    }

    if !dependencies.is_null() {
        let data: *mut bytea = statext_dependencies_serialize(dependencies);

        nulls[(Anum_pg_statistic_ext_data_stxddependencies - 1) as usize] = data.is_null();
        values[(Anum_pg_statistic_ext_data_stxddependencies - 1) as usize] = PointerGetDatum(data);
    }
    if !mcv.is_null() {
        let data: *mut bytea = statext_mcv_serialize(mcv, stats);

        nulls[(Anum_pg_statistic_ext_data_stxdmcv - 1) as usize] = data.is_null();
        values[(Anum_pg_statistic_ext_data_stxdmcv - 1) as usize] = PointerGetDatum(data);
    }
    if exprs != 0 as Datum {
        nulls[(Anum_pg_statistic_ext_data_stxdexpr - 1) as usize] = false;
        values[(Anum_pg_statistic_ext_data_stxdexpr - 1) as usize] = exprs;
    }

    /*
     * Delete the old tuple if it exists, and insert a new one. It's easier
     * than trying to update or insert, based on various conditions.
     */
    RemoveStatisticsDataById(statOid, inh);

    /* form and insert a new tuple */
    stup = heap_form_tuple(
        RelationGetDescr(pg_stextdata),
        values.as_ptr(),
        nulls.as_ptr(),
    );
    CatalogTupleInsert(pg_stextdata, stup);

    heap_freetuple(stup);

    table_close(pg_stextdata, RowExclusiveLock as LOCKMODE);
}

/* initialize multi-dimensional sort */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multi_sort_init(ndims: c_int) -> MultiSortSupport {
    let mss: MultiSortSupport;

    Assert!(ndims >= 2);

    mss = palloc0(
        offset_of!(MultiSortSupportData, ssup)
            .wrapping_add(size_of::<SortSupportData>().wrapping_mul(ndims as Size)),
    ) as MultiSortSupport;

    (*mss).ndims = ndims;

    mss
}

/*
 * Prepare sort support info using the given sort operator and collation
 * at the position 'sortdim'
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multi_sort_add_dimension(
    mss: MultiSortSupport,
    sortdim: c_int,
    oper: Oid,
    collation: Oid,
) {
    let ssup: SortSupport = mss_ssup(mss, sortdim as isize);

    (*ssup).ssup_cxt = CurrentMemoryContext;
    (*ssup).ssup_collation = collation;
    (*ssup).ssup_nulls_first = false;

    PrepareSortSupportFromOrderingOp(oper, ssup);
}

/* compare all the dimensions in the selected order */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multi_sort_compare(
    a: *const c_void,
    b: *const c_void,
    arg: *mut c_void,
) -> c_int {
    let mss: MultiSortSupport = arg as MultiSortSupport;
    let ia: *const SortItem = a as *const SortItem;
    let ib: *const SortItem = b as *const SortItem;
    let mut i: c_int;

    i = 0;
    while i < (*mss).ndims {
        let compare: c_int;

        compare = ApplySortComparator(
            *(*ia).values.offset(i as isize),
            *(*ia).isnull.offset(i as isize),
            *(*ib).values.offset(i as isize),
            *(*ib).isnull.offset(i as isize),
            mss_ssup(mss, i as isize),
        );

        if compare != 0 {
            return compare;
        }
        i += 1;
    }

    /* equal by default */
    0
}

/* compare selected dimension */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multi_sort_compare_dim(
    dim: c_int,
    a: *const SortItem,
    b: *const SortItem,
    mss: MultiSortSupport,
) -> c_int {
    ApplySortComparator(
        *(*a).values.offset(dim as isize),
        *(*a).isnull.offset(dim as isize),
        *(*b).values.offset(dim as isize),
        *(*b).isnull.offset(dim as isize),
        mss_ssup(mss, dim as isize),
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn multi_sort_compare_dims(
    start: c_int,
    end: c_int,
    a: *const SortItem,
    b: *const SortItem,
    mss: MultiSortSupport,
) -> c_int {
    let mut dim: c_int;

    dim = start;
    while dim <= end {
        let r: c_int = ApplySortComparator(
            *(*a).values.offset(dim as isize),
            *(*a).isnull.offset(dim as isize),
            *(*b).values.offset(dim as isize),
            *(*b).isnull.offset(dim as isize),
            mss_ssup(mss, dim as isize),
        );

        if r != 0 {
            return r;
        }
        dim += 1;
    }

    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn compare_scalars_simple(
    a: *const c_void,
    b: *const c_void,
    arg: *mut c_void,
) -> c_int {
    compare_datums_simple(
        *(a as *const Datum),
        *(b as *const Datum),
        arg as SortSupport,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn compare_datums_simple(a: Datum, b: Datum, ssup: SortSupport) -> c_int {
    ApplySortComparator(a, false, b, false, ssup)
}

/*
 * build_attnums_array
 *		Transforms a bitmap into an array of AttrNumber values.
 *
 * This is used for extended statistics only, so all the attributes must be
 * user-defined. That means offsetting by FirstLowInvalidHeapAttributeNumber
 * is not necessary here (and when querying the bitmap).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn build_attnums_array(
    attrs: *mut Bitmapset,
    nexprs: c_int,
    numattrs: *mut c_int,
) -> *mut AttrNumber {
    let mut i: c_int;
    let mut j: c_int;
    let attnums: *mut AttrNumber;
    let num: c_int = bms_num_members(attrs);

    if !numattrs.is_null() {
        *numattrs = num;
    }

    /* build attnums from the bitmapset */
    attnums = palloc_array::<AttrNumber>(num as Size);
    i = 0;
    j = -1;
    loop {
        j = bms_next_member(attrs, j);
        if j < 0 {
            break;
        }

        let attnum: c_int = j.wrapping_sub(nexprs);

        /*
         * Make sure the bitmap contains only user-defined attributes. As
         * bitmaps can't contain negative values, this can be violated in two
         * ways. Firstly, the bitmap might contain 0 as a member, and secondly
         * the integer value might be larger than MaxAttrNumber.
         */
        Assert!(AttributeNumberIsValid(attnum));
        Assert!(attnum <= MaxAttrNumber);
        Assert!(attnum >= (-nexprs));

        *attnums.offset(i as isize) = attnum as AttrNumber;
        i += 1;

        /* protect against overflows */
        Assert!(i <= num);
    }

    attnums
}

/*
 * build_sorted_items
 *		build a sorted array of SortItem with values from rows
 *
 * Note: All the memory is allocated in a single chunk, so that the caller
 * can simply pfree the return value to release all of it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn build_sorted_items(
    data: *mut StatsBuildData,
    nitems: *mut c_int,
    mss: MultiSortSupport,
    numattrs: c_int,
    attnums: *mut AttrNumber,
) -> *mut SortItem {
    let mut i: c_int;
    let mut j: c_int;
    let mut nrows: c_int;
    let nvalues: c_int = (*data).numrows.wrapping_mul(numattrs);
    let len: Size;
    let items: *mut SortItem;
    let values: *mut Datum;
    let isnull: *mut bool;
    let mut ptr: *mut c_char;
    let typlen: *mut c_int;

    /* Compute the total amount of memory we need (both items and values). */
    len = MAXALIGN(((*data).numrows as Size).wrapping_mul(size_of::<SortItem>()))
        .wrapping_add((nvalues as Size).wrapping_mul(size_of::<Datum>() + size_of::<bool>()));

    /* Allocate the memory and split it into the pieces. */
    ptr = palloc0(len) as *mut c_char;

    /* items to sort */
    items = ptr as *mut SortItem;
    /* MAXALIGN ensures that the following Datums are suitably aligned */
    ptr = ptr.add(MAXALIGN(((*data).numrows as Size) * size_of::<SortItem>()));

    /* values and null flags */
    values = ptr as *mut Datum;
    ptr = ptr.add((nvalues as Size) * size_of::<Datum>());

    isnull = ptr as *mut bool;
    ptr = ptr.add((nvalues as Size) * size_of::<bool>());

    /* make sure we consumed the whole buffer exactly */
    Assert!(ptr.offset_from(items as *mut c_char) as Size == len);

    /* fix the pointers to Datum and bool arrays */
    nrows = 0;
    i = 0;
    while i < (*data).numrows {
        (*items.offset(nrows as isize)).values =
            values.offset(nrows.wrapping_mul(numattrs) as isize);
        (*items.offset(nrows as isize)).isnull =
            isnull.offset(nrows.wrapping_mul(numattrs) as isize);

        nrows += 1;
        i += 1;
    }

    /* build a local cache of typlen for all attributes */
    typlen = palloc_array::<c_int>((*data).nattnums as Size);
    i = 0;
    while i < (*data).nattnums {
        *typlen.offset(i as isize) =
            get_typlen((**(*data).stats.offset(i as isize)).attrtypid) as c_int;
        i += 1;
    }

    nrows = 0;
    i = 0;
    while i < (*data).numrows {
        let mut toowide: bool = false;

        /* load the values/null flags from sample rows */
        j = 0;
        while j < numattrs {
            let mut value: Datum;
            let isnull: bool;
            let attlen: c_int;
            let attnum: AttrNumber = *attnums.offset(j as isize);

            let mut idx: c_int;

            /* match attnum to the pre-calculated data */
            idx = 0;
            while idx < (*data).nattnums {
                if attnum == *(*data).attnums.offset(idx as isize) {
                    break;
                }
                idx += 1;
            }

            Assert!(idx < (*data).nattnums);

            value = *(*(*data).values.offset(idx as isize)).offset(i as isize);
            isnull = *(*(*data).nulls.offset(idx as isize)).offset(i as isize);
            attlen = *typlen.offset(idx as isize);

            /*
             * If this is a varlena value, check if it's too wide and if yes
             * then skip the whole item. Otherwise detoast the value.
             *
             * XXX It may happen that we've already detoasted some preceding
             * values for the current item. We don't bother to cleanup those
             * on the assumption that those are small (below WIDTH_THRESHOLD)
             * and will be discarded at the end of analyze.
             */
            if (!isnull) && (attlen == -1) {
                if toast_raw_datum_size(value) > WIDTH_THRESHOLD as Size {
                    toowide = true;
                    break;
                }

                value = PointerGetDatum(PG_DETOAST_DATUM(value));
            }

            *(*items.offset(nrows as isize)).values.offset(j as isize) = value;
            *(*items.offset(nrows as isize)).isnull.offset(j as isize) = isnull;
            j += 1;
        }

        if toowide {
            i += 1;
            continue;
        }

        nrows += 1;
        i += 1;
    }

    /* store the actual number of items (ignoring the too-wide ones) */
    *nitems = nrows;

    /* all items were too wide */
    if nrows == 0 {
        /* everything is allocated as a single chunk */
        pfree(items as *mut c_void);
        return null_mut();
    }

    /* do the sort, using the multi-sort */
    qsort_interruptible(
        items as *mut c_void,
        nrows as usize,
        size_of::<SortItem>(),
        Some(multi_sort_compare),
        mss as *mut c_void,
    );

    items
}

/*
 * has_stats_of_kind
 *		Check whether the list contains statistic of a given kind
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_stats_of_kind(stats: *mut List, requiredkind: c_char) -> bool {
    let mut l: *mut ListCell;

    foreach!(l, stats, {
        let stat: *mut StatisticExtInfo = *lfirst(l) as *mut StatisticExtInfo;

        if (*stat).kind == requiredkind {
            return true;
        }
    });

    false
}

/*
 * stat_find_expression
 *		Search for an expression in statistics object's list of expressions.
 *
 * Returns the index of the expression in the statistics object's list of
 * expressions, or -1 if not found.
 */
unsafe fn stat_find_expression(stat: *mut StatisticExtInfo, expr: *mut Node) -> c_int {
    let mut lc: *mut ListCell;
    let mut idx: c_int;

    idx = 0;
    foreach!(lc, (*stat).exprs, {
        let stat_expr: *mut Node = *lfirst(lc) as *mut Node;

        if equal(stat_expr as *const c_void, expr as *const c_void) {
            return idx;
        }
        idx += 1;
    });

    /* Expression not found */
    -1
}

/*
 * stat_covers_expressions
 * 		Test whether a statistics object covers all expressions in a list.
 *
 * Returns true if all expressions are covered.  If expr_idxs is non-NULL, it
 * is populated with the indexes of the expressions found.
 */
unsafe fn stat_covers_expressions(
    stat: *mut StatisticExtInfo,
    exprs: *mut List,
    expr_idxs: *mut *mut Bitmapset,
) -> bool {
    let mut lc: *mut ListCell;

    foreach!(lc, exprs, {
        let expr: *mut Node = *lfirst(lc) as *mut Node;
        let expr_idx: c_int;

        expr_idx = stat_find_expression(stat, expr);
        if expr_idx == -1 {
            return false;
        }

        if !expr_idxs.is_null() {
            *expr_idxs = bms_add_member(*expr_idxs, expr_idx);
        }
    });

    /* If we reach here, all expressions are covered */
    true
}

/*
 * choose_best_statistics
 *		Look for and return statistics with the specified 'requiredkind' which
 *		have keys that match at least two of the given attnums.  Return NULL if
 *		there's no match.
 *
 * The current selection criteria is very simple - we choose the statistics
 * object referencing the most attributes in covered (and still unestimated
 * clauses), breaking ties in favor of objects with fewer keys overall.
 *
 * The clause_attnums is an array of bitmaps, storing attnums for individual
 * clauses. A NULL element means the clause is either incompatible or already
 * estimated.
 *
 * XXX If multiple statistics objects tie on both criteria, then which object
 * is chosen depends on the order that they appear in the stats list. Perhaps
 * further tiebreakers are needed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn choose_best_statistics(
    stats: *mut List,
    requiredkind: c_char,
    inh: bool,
    clause_attnums: *mut *mut Bitmapset,
    clause_exprs: *mut *mut List,
    nclauses: c_int,
) -> *mut StatisticExtInfo {
    let mut lc: *mut ListCell;
    let mut best_match: *mut StatisticExtInfo = null_mut();
    let mut best_num_matched: c_int = 2; /* goal #1: maximize */
    let mut best_match_keys: c_int = STATS_MAX_DIMENSIONS + 1; /* goal #2: minimize */

    foreach!(lc, stats, {
        let mut i: c_int;
        let info: *mut StatisticExtInfo = *lfirst(lc) as *mut StatisticExtInfo;
        let mut matched_attnums: *mut Bitmapset = null_mut();
        let mut matched_exprs: *mut Bitmapset = null_mut();
        let num_matched: c_int;
        let numkeys: c_int;

        /* skip statistics that are not of the correct type */
        if (*info).kind != requiredkind {
            continue;
        }

        /* skip statistics with mismatching inheritance flag */
        if (*info).inherit != inh {
            continue;
        }

        /*
         * Collect attributes and expressions in remaining (unestimated)
         * clauses fully covered by this statistic object.
         *
         * We know already estimated clauses have both clause_attnums and
         * clause_exprs set to NULL. We leave the pointers NULL if already
         * estimated, or we reset them to NULL after estimating the clause.
         */
        i = 0;
        while i < nclauses {
            let mut expr_idxs: *mut Bitmapset = null_mut();

            /* ignore incompatible/estimated clauses */
            if (*clause_attnums.offset(i as isize)).is_null()
                && (*clause_exprs.offset(i as isize)).is_null()
            {
                i += 1;
                continue;
            }

            /* ignore clauses that are not covered by this object */
            if !bms_is_subset(*clause_attnums.offset(i as isize), (*info).keys)
                || !stat_covers_expressions(
                    info,
                    *clause_exprs.offset(i as isize),
                    &raw mut expr_idxs,
                )
            {
                i += 1;
                continue;
            }

            /* record attnums and indexes of expressions covered */
            matched_attnums = bms_add_members(matched_attnums, *clause_attnums.offset(i as isize));
            matched_exprs = bms_add_members(matched_exprs, expr_idxs);
            i += 1;
        }

        num_matched = bms_num_members(matched_attnums) + bms_num_members(matched_exprs);

        bms_free(matched_attnums);
        bms_free(matched_exprs);

        /*
         * save the actual number of keys in the stats so that we can choose
         * the narrowest stats with the most matching keys.
         */
        numkeys = bms_num_members((*info).keys) + list_length((*info).exprs);

        /*
         * Use this object when it increases the number of matched attributes
         * and expressions or when it matches the same number of attributes
         * and expressions but these stats have fewer keys than any previous
         * match.
         */
        if num_matched > best_num_matched
            || (num_matched == best_num_matched && numkeys < best_match_keys)
        {
            best_match = info;
            best_num_matched = num_matched;
            best_match_keys = numkeys;
        }
    });

    best_match
}

/*
 * statext_is_compatible_clause_internal
 *		Determines if the clause is compatible with MCV lists.
 *
 * To be compatible, the given clause must be a combination of supported
 * clauses built from Vars or sub-expressions (where a sub-expression is
 * something that exactly matches an expression found in statistics objects).
 * This function recursively examines the clause and extracts any
 * sub-expressions that will need to be matched against statistics.
 *
 * Currently, we only support the following types of clauses:
 *
 * (a) OpExprs of the form (Var/Expr op Const), or (Const op Var/Expr), where
 * the op is one of ("=", "<", ">", ">=", "<=")
 *
 * (b) (Var/Expr IS [NOT] NULL)
 *
 * (c) combinations using AND/OR/NOT
 *
 * (d) ScalarArrayOpExprs of the form (Var/Expr op ANY (Const)) or
 * (Var/Expr op ALL (Const))
 *
 * In the future, the range of supported clauses may be expanded to more
 * complex cases, for example (Var op Var).
 *
 * Arguments:
 * clause: (sub)clause to be inspected (bare clause, not a RestrictInfo)
 * relid: rel that all Vars in clause must belong to
 * *attnums: input/output parameter collecting attribute numbers of all
 *		mentioned Vars.  Note that we do not offset the attribute numbers,
 *		so we can't cope with system columns.
 * *exprs: input/output parameter collecting primitive subclauses within
 *		the clause tree
 * *leakproof: input/output parameter recording the leakproofness of the
 *		clause tree.  This should be true initially, and will be set to false
 *		if any operator function used in an OpExpr is not leakproof.
 *
 * Returns false if there is something we definitively can't handle.
 * On true return, we can proceed to match the *exprs against statistics.
 */
#[allow(clippy::only_used_in_recursion)] /* root, as in the C */
unsafe fn statext_is_compatible_clause_internal(
    root: *mut PlannerInfo,
    mut clause: *mut Node,
    relid: Index,
    attnums: *mut *mut Bitmapset,
    exprs: *mut *mut List,
    leakproof: *mut bool,
) -> bool {
    /* Look inside any binary-compatible relabeling (as in examine_variable) */
    if IsA(clause, T_RelabelType) {
        clause = (*(clause as *mut RelabelType)).arg as *mut Node;
    }

    /* plain Var references (boolean Vars or recursive checks) */
    if IsA(clause, T_Var) {
        let var: *mut Var = clause as *mut Var;

        /* Ensure var is from the correct relation */
        /* int compared with Index, as unsigned */
        if (*var).varno as Index != relid {
            return false;
        }

        /* we also better ensure the Var is from the current level */
        if (*var).varlevelsup > 0 {
            return false;
        }

        /*
         * Also reject system attributes and whole-row Vars (we don't allow
         * stats on those).
         */
        if !AttrNumberIsForUserDefinedAttr((*var).varattno) {
            return false;
        }

        /* OK, record the attnum for later permissions checks. */
        *attnums = bms_add_member(*attnums, (*var).varattno as c_int);

        return true;
    }

    /* (Var/Expr op Const) or (Const op Var/Expr) */
    if is_opclause(clause) {
        let expr: *mut OpExpr = clause as *mut OpExpr;
        let mut clause_expr: *mut Node = null_mut(); /* uninitialized in the C */

        /* Only expressions with two arguments are considered compatible. */
        if list_length((*expr).args) != 2 {
            return false;
        }

        /* Check if the expression has the right shape */
        if !examine_opclause_args((*expr).args, &raw mut clause_expr, null_mut(), null_mut()) {
            return false;
        }

        /*
         * If it's not one of the supported operators ("=", "<", ">", etc.),
         * just ignore the clause, as it's not compatible with MCV lists.
         *
         * This uses the function for estimating selectivity, not the operator
         * directly (a bit awkward, but well ...).
         */
        /* the regproc as i32, to match the F_ constants; same outcome */
        match get_oprrest((*expr).opno) as i32 {
            F_EQSEL | F_NEQSEL | F_SCALARLTSEL | F_SCALARLESEL | F_SCALARGTSEL | F_SCALARGESEL => {
                /* supported, will continue with inspection of the Var/Expr */
            }

            _ => {
                /* other estimators are considered unknown/unsupported */
                return false;
            }
        }

        /* Check if the operator is leakproof */
        if *leakproof {
            *leakproof = get_func_leakproof(get_opcode((*expr).opno));
        }

        /* Check (Var op Const) or (Const op Var) clauses by recursing. */
        if IsA(clause_expr, T_Var) {
            return statext_is_compatible_clause_internal(
                root,
                clause_expr,
                relid,
                attnums,
                exprs,
                leakproof,
            );
        }

        /* Otherwise we have (Expr op Const) or (Const op Expr). */
        *exprs = lappend(*exprs, clause_expr as *mut c_void);
        return true;
    }

    /* Var/Expr IN Array */
    if IsA(clause, T_ScalarArrayOpExpr) {
        let expr: *mut ScalarArrayOpExpr = clause as *mut ScalarArrayOpExpr;
        let mut clause_expr: *mut Node = null_mut(); /* uninitialized in the C */
        let mut expronleft: bool = false; /* uninitialized in the C */

        /* Only expressions with two arguments are considered compatible. */
        if list_length((*expr).args) != 2 {
            return false;
        }

        /* Check if the expression has the right shape (one Var, one Const) */
        if !examine_opclause_args(
            (*expr).args,
            &raw mut clause_expr,
            null_mut(),
            &raw mut expronleft,
        ) {
            return false;
        }

        /* We only support Var on left, Const on right */
        if !expronleft {
            return false;
        }

        /*
         * If it's not one of the supported operators ("=", "<", ">", etc.),
         * just ignore the clause, as it's not compatible with MCV lists.
         *
         * This uses the function for estimating selectivity, not the operator
         * directly (a bit awkward, but well ...).
         */
        /* the regproc as i32, to match the F_ constants; same outcome */
        match get_oprrest((*expr).opno) as i32 {
            F_EQSEL | F_NEQSEL | F_SCALARLTSEL | F_SCALARLESEL | F_SCALARGTSEL | F_SCALARGESEL => {
                /* supported, will continue with inspection of the Var/Expr */
            }

            _ => {
                /* other estimators are considered unknown/unsupported */
                return false;
            }
        }

        /* Check if the operator is leakproof */
        if *leakproof {
            *leakproof = get_func_leakproof(get_opcode((*expr).opno));
        }

        /* Check Var IN Array clauses by recursing. */
        if IsA(clause_expr, T_Var) {
            return statext_is_compatible_clause_internal(
                root,
                clause_expr,
                relid,
                attnums,
                exprs,
                leakproof,
            );
        }

        /* Otherwise we have Expr IN Array. */
        *exprs = lappend(*exprs, clause_expr as *mut c_void);
        return true;
    }

    /* AND/OR/NOT clause */
    if is_andclause(clause) || is_orclause(clause) || is_notclause(clause) {
        /*
         * AND/OR/NOT-clauses are supported if all sub-clauses are supported
         *
         * Perhaps we could improve this by handling mixed cases, when some of
         * the clauses are supported and some are not. Selectivity for the
         * supported subclauses would be computed using extended statistics,
         * and the remaining clauses would be estimated using the traditional
         * algorithm (product of selectivities).
         *
         * It however seems overly complex, and in a way we already do that
         * because if we reject the whole clause as unsupported here, it will
         * be eventually passed to clauselist_selectivity() which does exactly
         * this (split into supported/unsupported clauses etc).
         */
        let expr: *mut BoolExpr = clause as *mut BoolExpr;
        let mut lc: *mut ListCell;

        foreach!(lc, (*expr).args, {
            /*
             * If we find an incompatible clause in the arguments, treat the
             * whole clause as incompatible.
             */
            if !statext_is_compatible_clause_internal(
                root,
                *lfirst(lc) as *mut Node,
                relid,
                attnums,
                exprs,
                leakproof,
            ) {
                return false;
            }
        });

        return true;
    }

    /* Var/Expr IS NULL */
    if IsA(clause, T_NullTest) {
        let nt: *mut NullTest = clause as *mut NullTest;

        /* Check Var IS NULL clauses by recursing. */
        if IsA((*nt).arg, T_Var) {
            return statext_is_compatible_clause_internal(
                root,
                (*nt).arg as *mut Node,
                relid,
                attnums,
                exprs,
                leakproof,
            );
        }

        /* Otherwise we have Expr IS NULL. */
        *exprs = lappend(*exprs, (*nt).arg as *mut c_void);
        return true;
    }

    /*
     * Treat any other expressions as bare expressions to be matched against
     * expressions in statistics objects.
     */
    *exprs = lappend(*exprs, clause as *mut c_void);
    true
}

/*
 * statext_is_compatible_clause
 *		Determines if the clause is compatible with MCV lists.
 *
 * See statext_is_compatible_clause_internal, above, for the basic rules.
 * This layer deals with RestrictInfo superstructure and applies permissions
 * checks to verify that it's okay to examine all mentioned Vars.
 *
 * Arguments:
 * clause: clause to be inspected (in RestrictInfo form)
 * relid: rel that all Vars in clause must belong to
 * *attnums: input/output parameter collecting attribute numbers of all
 *		mentioned Vars.  Note that we do not offset the attribute numbers,
 *		so we can't cope with system columns.
 * *exprs: input/output parameter collecting primitive subclauses within
 *		the clause tree
 *
 * Returns false if there is something we definitively can't handle.
 * On true return, we can proceed to match the *exprs against statistics.
 */
unsafe fn statext_is_compatible_clause(
    root: *mut PlannerInfo,
    clause: *mut Node,
    relid: Index,
    attnums: *mut *mut Bitmapset,
    exprs: *mut *mut List,
) -> bool {
    let rinfo: *mut RestrictInfo;
    let mut clause_relid: c_int = 0; /* uninitialized in the C */
    let mut leakproof: bool;

    /*
     * Special-case handling for bare BoolExpr AND clauses, because the
     * restrictinfo machinery doesn't build RestrictInfos on top of AND
     * clauses.
     */
    if is_andclause(clause) {
        let expr: *mut BoolExpr = clause as *mut BoolExpr;
        let mut lc: *mut ListCell;

        /*
         * Check that each sub-clause is compatible.  We expect these to be
         * RestrictInfos.
         */
        foreach!(lc, (*expr).args, {
            if !statext_is_compatible_clause(root, *lfirst(lc) as *mut Node, relid, attnums, exprs)
            {
                return false;
            }
        });

        return true;
    }

    /* Otherwise it must be a RestrictInfo. */
    if !IsA(clause, T_RestrictInfo) {
        return false;
    }
    rinfo = clause as *mut RestrictInfo;

    /* Pseudoconstants are not really interesting here. */
    if (*rinfo).pseudoconstant {
        return false;
    }

    /* Clauses referencing other varnos are incompatible. */
    /* int compared with Index, as unsigned */
    if !bms_get_singleton_member((*rinfo).clause_relids, &raw mut clause_relid)
        || clause_relid as Index != relid
    {
        return false;
    }

    /*
     * Check the clause, determine what attributes it references, and whether
     * it includes any non-leakproof operators.
     */
    leakproof = true;
    if !statext_is_compatible_clause_internal(
        root,
        (*rinfo).clause as *mut Node,
        relid,
        attnums,
        exprs,
        &raw mut leakproof,
    ) {
        return false;
    }

    /*
     * If the clause includes any non-leakproof operators, check that the user
     * has permission to read all required attributes, otherwise the operators
     * might reveal values from the MCV list that the user doesn't have
     * permission to see.  We require all rows to be selectable --- there must
     * be no securityQuals from security barrier views or RLS policies.  See
     * similar code in examine_variable(), examine_simple_variable(), and
     * statistic_proc_security_check().
     *
     * Note that for an inheritance child, the permission checks are performed
     * on the inheritance root parent, and whole-table select privilege on the
     * parent doesn't guarantee that the user could read all columns of the
     * child. Therefore we must check all referenced columns.
     */
    if !leakproof {
        let mut clause_attnums: *mut Bitmapset = null_mut();
        let mut attnum: c_int = -1;

        /*
         * We have to check per-column privileges.  *attnums has the attnums
         * for individual Vars we saw, but there may also be Vars within
         * subexpressions in *exprs.  We can use pull_varattnos() to extract
         * those, but there's an impedance mismatch: attnums returned by
         * pull_varattnos() are offset by FirstLowInvalidHeapAttributeNumber,
         * while attnums within *attnums aren't.  Convert *attnums to the
         * offset style so we can combine the results.
         */
        loop {
            attnum = bms_next_member(*attnums, attnum);
            if attnum < 0 {
                break;
            }
            clause_attnums =
                bms_add_member(clause_attnums, attnum - FirstLowInvalidHeapAttributeNumber);
        }

        /* Now merge attnums from *exprs into clause_attnums */
        if !(*exprs).is_null() {
            pull_varattnos(*exprs as *mut Node, relid, &raw mut clause_attnums);
        }

        /* Must have permission to read all rows from these columns */
        if !all_rows_selectable(root, relid, clause_attnums) {
            return false;
        }
    }

    /* If we reach here, the clause is OK */
    true
}

/*
 * statext_mcv_clauselist_selectivity
 *		Estimate clauses using the best multi-column statistics.
 *
 * Applies available extended (multi-column) statistics on a table. There may
 * be multiple applicable statistics (with respect to the clauses), in which
 * case we use greedy approach. In each round we select the best statistic on
 * a table (measured by the number of attributes extracted from the clauses
 * and covered by it), and compute the selectivity for the supplied clauses.
 * We repeat this process with the remaining clauses (if any), until none of
 * the available statistics can be used.
 *
 * One of the main challenges with using MCV lists is how to extrapolate the
 * estimate to the data not covered by the MCV list. To do that, we compute
 * not only the "MCV selectivity" (selectivities for MCV items matching the
 * supplied clauses), but also the following related selectivities:
 *
 * - simple selectivity:  Computed without extended statistics, i.e. as if the
 * columns/clauses were independent.
 *
 * - base selectivity:  Similar to simple selectivity, but is computed using
 * the extended statistic by adding up the base frequencies (that we compute
 * and store for each MCV item) of matching MCV items.
 *
 * - total selectivity: Selectivity covered by the whole MCV list.
 *
 * These are passed to mcv_combine_selectivities() which combines them to
 * produce a selectivity estimate that makes use of both per-column statistics
 * and the multi-column MCV statistics.
 *
 * 'estimatedclauses' is an input/output parameter.  We set bits for the
 * 0-based 'clauses' indexes we estimate for and also skip clause items that
 * already have a bit set.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn statext_mcv_clauselist_selectivity(
    root: *mut PlannerInfo,
    clauses: *mut List,
    varRelid: c_int,
    jointype: JoinType,
    sjinfo: *mut SpecialJoinInfo,
    rel: *mut RelOptInfo,
    estimatedclauses: *mut *mut Bitmapset,
    is_or: bool,
) -> Selectivity {
    let mut l: *mut ListCell;
    let list_attnums: *mut *mut Bitmapset; /* attnums extracted from the clause */
    let list_exprs: *mut *mut List; /* expressions matched to any statistic */
    let mut listidx: c_int;
    let mut sel: Selectivity = if is_or { 0.0 } else { 1.0 };
    let rte: *mut RangeTblEntry = planner_rt_fetch((*rel).relid, root);

    /* check if there's any stats that might be useful for us. */
    if !has_stats_of_kind((*rel).statlist, STATS_EXT_MCV as c_char) {
        return sel;
    }

    list_attnums = palloc_array::<*mut Bitmapset>(list_length(clauses) as Size);

    /* expressions extracted from complex expressions */
    list_exprs = palloc_array::<*mut List>(list_length(clauses) as Size);

    /*
     * Pre-process the clauses list to extract the attnums and expressions
     * seen in each item.  We need to determine if there are any clauses which
     * will be useful for selectivity estimations with extended stats.  Along
     * the way we'll record all of the attnums and expressions for each clause
     * in lists which we'll reference later so we don't need to repeat the
     * same work again.
     *
     * We also skip clauses that we already estimated using different types of
     * statistics (we treat them as incompatible).
     */
    listidx = 0;
    foreach!(l, clauses, {
        let clause: *mut Node = *lfirst(l) as *mut Node;
        let mut attnums: *mut Bitmapset = null_mut();
        let mut exprs: *mut List = NIL;

        if !bms_is_member(listidx, *estimatedclauses)
            && statext_is_compatible_clause(
                root,
                clause,
                (*rel).relid,
                &raw mut attnums,
                &raw mut exprs,
            )
        {
            *list_attnums.offset(listidx as isize) = attnums;
            *list_exprs.offset(listidx as isize) = exprs;
        } else {
            *list_attnums.offset(listidx as isize) = null_mut();
            *list_exprs.offset(listidx as isize) = NIL;
        }

        listidx += 1;
    });

    /* apply as many extended statistics as possible */
    loop {
        let stat: *mut StatisticExtInfo;
        let mut stat_clauses: *mut List;
        let mut simple_clauses: *mut Bitmapset;

        /* find the best suited statistics object for these attnums */
        stat = choose_best_statistics(
            (*rel).statlist,
            STATS_EXT_MCV as c_char,
            (*rte).inh,
            list_attnums,
            list_exprs,
            list_length(clauses),
        );

        /*
         * if no (additional) matching stats could be found then we've nothing
         * to do
         */
        if stat.is_null() {
            break;
        }

        /* Ensure choose_best_statistics produced an expected stats type. */
        Assert!((*stat).kind as c_int == STATS_EXT_MCV as c_int);

        /* now filter the clauses to be estimated using the selected MCV */
        stat_clauses = NIL;

        /* record which clauses are simple (single column or expression) */
        simple_clauses = null_mut();

        listidx = -1;
        foreach!(l, clauses, {
            /* Increment the index before we decide if to skip the clause. */
            listidx += 1;

            /*
             * Ignore clauses from which we did not extract any attnums or
             * expressions (this needs to be consistent with what we do in
             * choose_best_statistics).
             *
             * This also eliminates already estimated clauses - both those
             * estimated before and during applying extended statistics.
             *
             * XXX This check is needed because both bms_is_subset and
             * stat_covers_expressions return true for empty attnums and
             * expressions.
             */
            if (*list_attnums.offset(listidx as isize)).is_null()
                && (*list_exprs.offset(listidx as isize)).is_null()
            {
                continue;
            }

            /*
             * The clause was not estimated yet, and we've extracted either
             * attnums or expressions from it. Ignore it if it's not fully
             * covered by the chosen statistics object.
             *
             * We need to check both attributes and expressions, and reject if
             * either is not covered.
             */
            if !bms_is_subset(*list_attnums.offset(listidx as isize), (*stat).keys)
                || !stat_covers_expressions(stat, *list_exprs.offset(listidx as isize), null_mut())
            {
                continue;
            }

            /*
             * Now we know the clause is compatible (we have either attnums or
             * expressions extracted from it), and was not estimated yet.
             */

            /* record simple clauses (single column or expression) */
            if ((*list_attnums.offset(listidx as isize)).is_null()
                && list_length(*list_exprs.offset(listidx as isize)) == 1)
                || ((*list_exprs.offset(listidx as isize)).is_null()
                    && bms_membership(*list_attnums.offset(listidx as isize)) == BMS_SINGLETON)
            {
                simple_clauses = bms_add_member(simple_clauses, list_length(stat_clauses));
            }

            /* add clause to list and mark it as estimated */
            stat_clauses = lappend(stat_clauses, *lfirst(l));
            *estimatedclauses = bms_add_member(*estimatedclauses, listidx);

            /*
             * Reset the pointers, so that choose_best_statistics knows this
             * clause was estimated and does not consider it again.
             */
            bms_free(*list_attnums.offset(listidx as isize));
            *list_attnums.offset(listidx as isize) = null_mut();

            list_free(*list_exprs.offset(listidx as isize));
            *list_exprs.offset(listidx as isize) = null_mut();
        });

        if is_or {
            let mut or_matches: *mut bool = null_mut();
            let mut simple_or_sel: Selectivity = 0.0;
            let mut stat_sel: Selectivity = 0.0;
            let mcv_list: *mut MCVList;

            /* Load the MCV list stored in the statistics object */
            mcv_list = statext_mcv_load((*stat).statOid, (*rte).inh);

            /*
             * Compute the selectivity of the ORed list of clauses covered by
             * this statistics object by estimating each in turn and combining
             * them using the formula P(A OR B) = P(A) + P(B) - P(A AND B).
             * This allows us to use the multivariate MCV stats to better
             * estimate the individual terms and their overlap.
             *
             * Each time we iterate this formula, the clause "A" above is
             * equal to all the clauses processed so far, combined with "OR".
             */
            listidx = 0;
            foreach!(l, stat_clauses, {
                let clause: *mut Node = *lfirst(l) as *mut Node;
                let simple_sel: Selectivity;
                let overlap_simple_sel: Selectivity;
                let mcv_sel: Selectivity;
                let mut mcv_basesel: Selectivity = 0.0; /* uninitialized in the C */
                let mut overlap_mcvsel: Selectivity = 0.0; /* uninitialized in the C */
                let mut overlap_basesel: Selectivity = 0.0; /* uninitialized in the C */
                let mut mcv_totalsel: Selectivity = 0.0; /* uninitialized in the C */
                let clause_sel: Selectivity;
                let overlap_sel: Selectivity;

                /*
                 * "Simple" selectivity of the next clause and its overlap
                 * with any of the previous clauses.  These are our initial
                 * estimates of P(B) and P(A AND B), assuming independence of
                 * columns/clauses.
                 */
                simple_sel =
                    clause_selectivity_ext(root, clause, varRelid, jointype, sjinfo, false);

                overlap_simple_sel = simple_or_sel * simple_sel;

                /*
                 * New "simple" selectivity of all clauses seen so far,
                 * assuming independence.
                 */
                simple_or_sel += simple_sel - overlap_simple_sel;
                CLAMP_PROBABILITY(&raw mut simple_or_sel);

                /*
                 * Multi-column estimate of this clause using MCV statistics,
                 * along with base and total selectivities, and corresponding
                 * selectivities for the overlap term P(A AND B).
                 */
                mcv_sel = mcv_clause_selectivity_or(
                    root,
                    stat,
                    mcv_list,
                    clause,
                    &raw mut or_matches,
                    &raw mut mcv_basesel,
                    &raw mut overlap_mcvsel,
                    &raw mut overlap_basesel,
                    &raw mut mcv_totalsel,
                );

                /*
                 * Combine the simple and multi-column estimates.
                 *
                 * If this clause is a simple single-column clause, then we
                 * just use the simple selectivity estimate for it, since the
                 * multi-column statistics are unlikely to improve on that
                 * (and in fact could make it worse).  For the overlap, we
                 * always make use of the multi-column statistics.
                 */
                if bms_is_member(listidx, simple_clauses) {
                    clause_sel = simple_sel;
                } else {
                    clause_sel =
                        mcv_combine_selectivities(simple_sel, mcv_sel, mcv_basesel, mcv_totalsel);
                }

                overlap_sel = mcv_combine_selectivities(
                    overlap_simple_sel,
                    overlap_mcvsel,
                    overlap_basesel,
                    mcv_totalsel,
                );

                /* Factor these into the result for this statistics object */
                stat_sel += clause_sel - overlap_sel;
                CLAMP_PROBABILITY(&raw mut stat_sel);

                listidx += 1;
            });

            /*
             * Factor the result for this statistics object into the overall
             * result.  We treat the results from each separate statistics
             * object as independent of one another.
             */
            sel = sel + stat_sel - sel * stat_sel;
        } else {
            /* Implicitly-ANDed list of clauses */
            let simple_sel: Selectivity;
            let mcv_sel: Selectivity;
            let mut mcv_basesel: Selectivity = 0.0; /* uninitialized in the C */
            let mut mcv_totalsel: Selectivity = 0.0; /* uninitialized in the C */
            let stat_sel: Selectivity;

            /*
             * "Simple" selectivity, i.e. without any extended statistics,
             * essentially assuming independence of the columns/clauses.
             */
            simple_sel =
                clauselist_selectivity_ext(root, stat_clauses, varRelid, jointype, sjinfo, false);

            /*
             * Multi-column estimate using MCV statistics, along with base and
             * total selectivities.
             */
            mcv_sel = mcv_clauselist_selectivity(
                root,
                stat,
                stat_clauses,
                varRelid,
                jointype,
                sjinfo,
                rel,
                &raw mut mcv_basesel,
                &raw mut mcv_totalsel,
            );

            /* Combine the simple and multi-column estimates. */
            stat_sel = mcv_combine_selectivities(simple_sel, mcv_sel, mcv_basesel, mcv_totalsel);

            /* Factor this into the overall result */
            sel *= stat_sel;
        }
    }

    sel
}

/*
 * statext_clauselist_selectivity
 *		Estimate clauses using the best multi-column statistics.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn statext_clauselist_selectivity(
    root: *mut PlannerInfo,
    clauses: *mut List,
    varRelid: c_int,
    jointype: JoinType,
    sjinfo: *mut SpecialJoinInfo,
    rel: *mut RelOptInfo,
    estimatedclauses: *mut *mut Bitmapset,
    is_or: bool,
) -> Selectivity {
    let mut sel: Selectivity;

    /* First, try estimating clauses using a multivariate MCV list. */
    sel = statext_mcv_clauselist_selectivity(
        root,
        clauses,
        varRelid,
        jointype,
        sjinfo,
        rel,
        estimatedclauses,
        is_or,
    );

    /*
     * Functional dependencies only work for clauses connected by AND, so for
     * OR clauses we're done.
     */
    if is_or {
        return sel;
    }

    /*
     * Then, apply functional dependencies on the remaining clauses by calling
     * dependencies_clauselist_selectivity.  Pass 'estimatedclauses' so the
     * function can properly skip clauses already estimated above.
     *
     * The reasoning for applying dependencies last is that the more complex
     * stats can track more complex correlations between the attributes, and
     * so may be considered more reliable.
     *
     * For example, MCV list can give us an exact selectivity for values in
     * two columns, while functional dependencies can only provide information
     * about the overall strength of the dependency.
     */
    sel *= dependencies_clauselist_selectivity(
        root,
        clauses,
        varRelid,
        jointype,
        sjinfo,
        rel,
        estimatedclauses,
    );

    sel
}

/*
 * examine_opclause_args
 *		Split an operator expression's arguments into Expr and Const parts.
 *
 * Attempts to match the arguments to either (Expr op Const) or (Const op
 * Expr), possibly with a RelabelType on top. When the expression matches this
 * form, returns true, otherwise returns false.
 *
 * Optionally returns pointers to the extracted Expr/Const nodes, when passed
 * non-null pointers (exprp, cstp and expronleftp). The expronleftp flag
 * specifies on which side of the operator we found the expression node.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn examine_opclause_args(
    args: *mut List,
    exprp: *mut *mut Node,
    cstp: *mut *mut Const,
    expronleftp: *mut bool,
) -> bool {
    let expr: *mut Node;
    let cst: *mut Const;
    let expronleft: bool;
    let mut leftop: *mut Node;
    let mut rightop: *mut Node;

    /* enforced by statext_is_compatible_clause_internal */
    Assert!(list_length(args) == 2);

    leftop = *linitial(args) as *mut Node;
    rightop = *lsecond(args) as *mut Node;

    /* strip RelabelType from either side of the expression */
    if IsA(leftop, T_RelabelType) {
        leftop = (*(leftop as *mut RelabelType)).arg as *mut Node;
    }

    if IsA(rightop, T_RelabelType) {
        rightop = (*(rightop as *mut RelabelType)).arg as *mut Node;
    }

    if IsA(rightop, T_Const) {
        expr = leftop;
        cst = rightop as *mut Const;
        expronleft = true;
    } else if IsA(leftop, T_Const) {
        expr = rightop;
        cst = leftop as *mut Const;
        expronleft = false;
    } else {
        return false;
    }

    /* return pointers to the extracted parts if requested */
    if !exprp.is_null() {
        *exprp = expr;
    }

    if !cstp.is_null() {
        *cstp = cst;
    }

    if !expronleftp.is_null() {
        *expronleftp = expronleft;
    }

    true
}

/*
 * Compute statistics about expressions of a relation.
 */
unsafe fn compute_expr_stats(
    onerel: Relation,
    exprdata: *mut AnlExprData,
    nexprs: c_int,
    rows: *mut HeapTuple,
    numrows: c_int,
) {
    let expr_context: MemoryContext;
    let old_context: MemoryContext;
    let mut ind: c_int;
    let mut i: c_int;

    expr_context = AllocSetContextCreate(
        CurrentMemoryContext,
        c"Analyze Expression",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    old_context = MemoryContextSwitchTo(expr_context);

    ind = 0;
    while ind < nexprs {
        let thisdata: *mut AnlExprData = exprdata.offset(ind as isize);
        let stats: *mut VacAttrStats = (*thisdata).vacattrstat;
        let expr: *mut Node = (*thisdata).expr;
        let slot: *mut TupleTableSlot;
        let estate: *mut EState;
        let econtext: *mut ExprContext;
        let exprvals: *mut Datum;
        let exprnulls: *mut bool;
        let exprstate: *mut ExprState;
        let mut tcnt: c_int;

        /* Are we still in the main context? */
        Assert!(CurrentMemoryContext == expr_context);

        /*
         * Need an EState for evaluation of expressions.  Create it in the
         * per-expression context to be sure it gets cleaned up at the bottom
         * of the loop.
         */
        estate = CreateExecutorState();
        econtext = GetPerTupleExprContext(estate);

        /* Set up expression evaluation state */
        exprstate = ExecPrepareExpr(expr as *mut Expr, estate);

        /* Need a slot to hold the current heap tuple, too */
        slot = MakeSingleTupleTableSlot(RelationGetDescr(onerel), &raw const TTSOpsHeapTuple);

        /* Arrange for econtext's scan tuple to be the tuple under test */
        (*econtext).ecxt_scantuple = slot;

        /* Compute and save expression values */
        exprvals = palloc((numrows as Size).wrapping_mul(size_of::<Datum>())) as *mut Datum;
        exprnulls = palloc((numrows as Size).wrapping_mul(size_of::<bool>())) as *mut bool;

        tcnt = 0;
        i = 0;
        while i < numrows {
            let datum: Datum;
            let mut isnull: bool = false;

            /*
             * Reset the per-tuple context each time, to reclaim any cruft
             * left behind by evaluating the statistics expressions.
             */
            ResetExprContext(econtext);

            /* Set up for expression evaluation */
            ExecStoreHeapTuple(*rows.offset(i as isize), slot, false);

            /*
             * Evaluate the expression. We do this in the per-tuple context so
             * as not to leak memory, and then copy the result into the
             * context created at the beginning of this function.
             */
            datum = ExecEvalExprSwitchContext(
                exprstate,
                GetPerTupleExprContext(estate),
                &raw mut isnull,
            );
            if isnull {
                *exprvals.offset(tcnt as isize) = 0 as Datum;
                *exprnulls.offset(tcnt as isize) = true;
            } else {
                /* Make sure we copy the data into the context. */
                Assert!(CurrentMemoryContext == expr_context);

                *exprvals.offset(tcnt as isize) = datumCopy(
                    datum,
                    (*(*stats).attrtype).typbyval,
                    (*(*stats).attrtype).typlen as c_int,
                );
                *exprnulls.offset(tcnt as isize) = false;
            }

            tcnt += 1;
            i += 1;
        }

        /*
         * Now we can compute the statistics for the expression columns.
         *
         * XXX Unlike compute_index_stats we don't need to switch and reset
         * memory contexts here, because we're only computing stats for a
         * single expression (and not iterating over many indexes), so we just
         * do it in expr_context. Note that compute_stats copies the result
         * into stats->anl_context, so it does not disappear.
         */
        if tcnt > 0 {
            let aopt: *mut AttributeOpts =
                get_attribute_options((*onerel).rd_id, (*stats).tupattnum);

            (*stats).exprvals = exprvals;
            (*stats).exprnulls = exprnulls;
            (*stats).rowstride = 1;
            (*stats).compute_stats.unwrap_unchecked()(
                stats,
                Some(expr_fetch_func),
                tcnt,
                tcnt as f64,
            );

            /*
             * If the n_distinct option is specified, it overrides the above
             * computation.
             */
            if !aopt.is_null() && (*aopt).n_distinct != 0.0 {
                (*stats).stadistinct = (*aopt).n_distinct as float4;
            }
        }

        /* And clean up */
        MemoryContextSwitchTo(expr_context);

        ExecDropSingleTupleTableSlot(slot);
        FreeExecutorState(estate);
        MemoryContextReset(expr_context);
        ind += 1;
    }

    MemoryContextSwitchTo(old_context);
    MemoryContextDelete(expr_context);
}

/*
 * Fetch function for analyzing statistics object expressions.
 *
 * We have not bothered to construct tuples from the data, instead the data
 * is just in Datum arrays.
 *
 * Static in the C, but passed to compute_stats as a C function pointer, so
 * it has the C ABI.
 */
unsafe extern "C" fn expr_fetch_func(
    stats: VacAttrStatsP,
    rownum: c_int,
    isNull: *mut bool,
) -> Datum {
    let i: c_int;

    /* exprvals and exprnulls are already offset for proper column */
    i = rownum.wrapping_mul((*stats).rowstride);
    *isNull = *(*stats).exprnulls.offset(i as isize);
    *(*stats).exprvals.offset(i as isize)
}

/*
 * Build analyze data for a list of expressions. As this is not tied
 * directly to a relation (table or index), we have to fake some of
 * the fields in examine_expression().
 */
unsafe fn build_expr_data(exprs: *mut List, stattarget: c_int) -> *mut AnlExprData {
    let mut idx: c_int;
    let nexprs: c_int = list_length(exprs);
    let exprdata: *mut AnlExprData;
    let mut lc: *mut ListCell;

    exprdata = palloc0((nexprs as Size).wrapping_mul(size_of::<AnlExprData>())) as *mut AnlExprData;

    idx = 0;
    foreach!(lc, exprs, {
        let expr: *mut Node = *lfirst(lc) as *mut Node;
        let thisdata: *mut AnlExprData = exprdata.offset(idx as isize);

        (*thisdata).expr = expr;
        (*thisdata).vacattrstat = examine_expression(expr, stattarget);
        if (*thisdata).vacattrstat.is_null() {
            pfree(exprdata as *mut c_void);
            return null_mut();
        }
        idx += 1;
    });

    exprdata
}

/* form an array of pg_statistic rows, one per expression */
unsafe fn serialize_expr_stats(exprdata: *mut AnlExprData, nexprs: c_int) -> Datum {
    pg_func!(serialize_expr_stats);
    let mut exprno: c_int;
    let typOid: Oid;
    let sd: Relation;
    let mut astate: *mut ArrayBuildState = null_mut();

    sd = table_open(StatisticRelationId as Oid, RowExclusiveLock as LOCKMODE);

    /* lookup OID of composite type for pg_statistic */
    typOid = get_rel_type_id(StatisticRelationId as Oid);
    if !OidIsValid(typOid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "relation \"%s\" does not have a composite type",
                c"pg_statistic".as_ptr()
            )
        );
    }

    exprno = 0;
    while exprno < nexprs {
        let stats: *mut VacAttrStats = (*exprdata.offset(exprno as isize)).vacattrstat;
        let stup: HeapTuple;

        if !(*stats).stats_valid {
            astate = accumArrayResult(astate, 0 as Datum, true, typOid, CurrentMemoryContext);
            exprno += 1;
            continue;
        }

        stup = build_statistic_tuple(
            InvalidOid,
            InvalidAttrNumber as c_int,
            false,
            stats,
            RelationGetDescr(sd),
            null_mut(),
        );

        astate = accumArrayResult(
            astate,
            heap_copy_tuple_as_datum(stup, RelationGetDescr(sd)),
            false,
            typOid,
            CurrentMemoryContext,
        );
        exprno += 1;
    }

    table_close(sd, RowExclusiveLock as LOCKMODE);

    makeArrayResult(astate, CurrentMemoryContext)
}

/*
 * Loads pg_statistic record from expression statistics for expression
 * identified by the supplied index.
 *
 * Returns the pg_statistic record found, or NULL if there is no statistics
 * data to use.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn statext_expressions_load(stxoid: Oid, inh: bool, idx: c_int) -> HeapTuple {
    pg_func!(statext_expressions_load);
    let mut isnull: bool = false;
    let value: Datum;
    let htup: HeapTuple;
    let eah: *mut ExpandedArrayHeader;
    let td: HeapTupleHeader;
    let mut tmptup: MaybeUninit<HeapTupleData> = MaybeUninit::uninit();
    let tup: HeapTuple;

    htup = SearchSysCache2(
        STATEXTDATASTXOID,
        ObjectIdGetDatum(stxoid),
        BoolGetDatum(inh),
    );
    if !HeapTupleIsValid(htup) {
        elog!(
            ERROR,
            "cache lookup failed for statistics object %u",
            stxoid
        );
    }

    value = SysCacheGetAttr(
        STATEXTDATASTXOID,
        htup,
        Anum_pg_statistic_ext_data_stxdexpr as AttrNumber,
        &raw mut isnull,
    );
    if isnull {
        elog!(
            ERROR,
            "requested statistics kind \"%c\" is not yet built for statistics object %u",
            STATS_EXT_EXPRESSIONS as c_int,
            stxoid
        );
    }

    eah = DatumGetExpandedArray(value);

    deconstruct_expanded_array(eah);

    if !(*eah).dnulls.is_null() && *(*eah).dnulls.offset(idx as isize) {
        /* No data found for this expression, give up. */
        ReleaseSysCache(htup);
        return null_mut();
    }

    td = DatumGetHeapTupleHeader(*(*eah).dvalues.offset(idx as isize));

    /* Build a temporary HeapTuple control structure */
    let t: *mut HeapTupleData = tmptup.as_mut_ptr();
    (*t).t_len = HeapTupleHeaderGetDatumLength(td);
    ItemPointerSetInvalid(&raw mut (*t).t_self);
    (*t).t_tableOid = InvalidOid;
    (*t).t_data = td;

    tup = heap_copytuple(t);

    ReleaseSysCache(htup);

    tup
}

/*
 * Evaluate the expressions, so that we can use the results to build
 * all the requested statistics types. This matters especially for
 * expensive expressions, of course.
 *
 * Returns NULL if an expression cannot be analyzed.
 */
unsafe fn make_build_data(
    rel: Relation,
    stat: *mut StatExtEntry,
    numrows: c_int,
    rows: *mut HeapTuple,
    stats: *mut *mut VacAttrStats,
    stattarget: c_int,
) -> *mut StatsBuildData {
    /* evaluated expressions */
    let result: *mut StatsBuildData;
    let mut ptr: *mut c_char;
    let mut len: Size;

    let mut i: c_int;
    let mut k: c_int;
    let mut idx: c_int;
    let slot: *mut TupleTableSlot;
    let estate: *mut EState;
    let econtext: *mut ExprContext;
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
    let mut exprstates: *mut List = NIL;
    let nkeys: c_int = bms_num_members((*stat).columns) + list_length((*stat).exprs);
    let mut lc: *mut ListCell;

    /* allocate everything as a single chunk, so we can free it easily */
    len = MAXALIGN(size_of::<StatsBuildData>());
    len += MAXALIGN(size_of::<AttrNumber>() * nkeys as Size); /* attnums */
    len += MAXALIGN(size_of::<*mut VacAttrStats>() * nkeys as Size); /* stats */

    /* values */
    len += MAXALIGN(size_of::<*mut Datum>() * nkeys as Size);
    len = len.wrapping_add(
        (nkeys as Size).wrapping_mul(MAXALIGN(size_of::<Datum>().wrapping_mul(numrows as Size))),
    );

    /* nulls */
    len += MAXALIGN(size_of::<*mut bool>() * nkeys as Size);
    len = len.wrapping_add(
        (nkeys as Size).wrapping_mul(MAXALIGN(size_of::<bool>().wrapping_mul(numrows as Size))),
    );

    ptr = palloc(len) as *mut c_char;

    /* set the pointers */
    result = ptr as *mut StatsBuildData;
    ptr = ptr.add(MAXALIGN(size_of::<StatsBuildData>()));

    /* attnums */
    (*result).attnums = ptr as *mut AttrNumber;
    ptr = ptr.add(MAXALIGN(size_of::<AttrNumber>() * nkeys as Size));

    /* stats */
    (*result).stats = ptr as *mut *mut VacAttrStats;
    ptr = ptr.add(MAXALIGN(size_of::<*mut VacAttrStats>() * nkeys as Size));

    /* values */
    (*result).values = ptr as *mut *mut Datum;
    ptr = ptr.add(MAXALIGN(size_of::<*mut Datum>() * nkeys as Size));

    /* nulls */
    (*result).nulls = ptr as *mut *mut bool;
    ptr = ptr.add(MAXALIGN(size_of::<*mut bool>() * nkeys as Size));

    i = 0;
    while i < nkeys {
        *(*result).values.offset(i as isize) = ptr as *mut Datum;
        ptr = ptr.add(MAXALIGN(size_of::<Datum>() * numrows as Size));

        *(*result).nulls.offset(i as isize) = ptr as *mut bool;
        ptr = ptr.add(MAXALIGN(size_of::<bool>() * numrows as Size));
        i += 1;
    }

    Assert!(ptr.offset_from(result as *mut c_char) as Size == len);

    /* we have it allocated, so let's fill the values */
    (*result).nattnums = nkeys;
    (*result).numrows = numrows;

    /* fill the attribute info - first attributes, then expressions */
    idx = 0;
    k = -1;
    loop {
        k = bms_next_member((*stat).columns, k);
        if k < 0 {
            break;
        }
        *(*result).attnums.offset(idx as isize) = k as AttrNumber;
        *(*result).stats.offset(idx as isize) = *stats.offset(idx as isize);

        idx += 1;
    }

    k = -1;
    foreach!(lc, (*stat).exprs, {
        let expr: *mut Node = *lfirst(lc) as *mut Node;

        *(*result).attnums.offset(idx as isize) = k as AttrNumber;
        *(*result).stats.offset(idx as isize) = examine_expression(expr, stattarget);

        if (*(*result).stats.offset(idx as isize)).is_null() {
            pfree(result as *mut c_void);
            return null_mut();
        }

        idx += 1;
        k -= 1;
    });

    /* first extract values for all the regular attributes */
    i = 0;
    while i < numrows {
        idx = 0;
        k = -1;
        loop {
            k = bms_next_member((*stat).columns, k);
            if k < 0 {
                break;
            }
            *(*(*result).values.offset(idx as isize)).offset(i as isize) = heap_getattr(
                *rows.offset(i as isize),
                k,
                (**(*result).stats.offset(idx as isize)).tupDesc,
                (*(*result).nulls.offset(idx as isize)).offset(i as isize),
            );

            idx += 1;
        }
        i += 1;
    }

    /* Need an EState for evaluation expressions. */
    estate = CreateExecutorState();
    econtext = GetPerTupleExprContext(estate);

    /* Need a slot to hold the current heap tuple, too */
    slot = MakeSingleTupleTableSlot(RelationGetDescr(rel), &raw const TTSOpsHeapTuple);

    /* Arrange for econtext's scan tuple to be the tuple under test */
    (*econtext).ecxt_scantuple = slot;

    /* Set up expression evaluation state */
    exprstates = ExecPrepareExprList((*stat).exprs, estate);

    i = 0;
    while i < numrows {
        /*
         * Reset the per-tuple context each time, to reclaim any cruft left
         * behind by evaluating the statistics object expressions.
         */
        ResetExprContext(econtext);

        /* Set up for expression evaluation */
        ExecStoreHeapTuple(*rows.offset(i as isize), slot, false);

        idx = bms_num_members((*stat).columns);
        foreach!(lc, exprstates, {
            let datum: Datum;
            let mut isnull: bool = false;
            let exprstate: *mut ExprState = *lfirst(lc) as *mut ExprState;

            /*
             * XXX This probably leaks memory. Maybe we should use
             * ExecEvalExprSwitchContext but then we need to copy the result
             * somewhere else.
             */
            datum = ExecEvalExpr(exprstate, GetPerTupleExprContext(estate), &raw mut isnull);
            if isnull {
                *(*(*result).values.offset(idx as isize)).offset(i as isize) = 0 as Datum;
                *(*(*result).nulls.offset(idx as isize)).offset(i as isize) = true;
            } else {
                *(*(*result).values.offset(idx as isize)).offset(i as isize) = datum;
                *(*(*result).nulls.offset(idx as isize)).offset(i as isize) = false;
            }

            idx += 1;
        });
        i += 1;
    }

    ExecDropSingleTupleTableSlot(slot);
    FreeExecutorState(estate);

    result
}
