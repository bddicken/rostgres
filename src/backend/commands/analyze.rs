/*-------------------------------------------------------------------------
 *
 * analyze.rs
 *	  the Postgres statistics generator
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/analyze.rs
 *
 * Ported from analyze.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_long, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::cconv::{double_to_int_as_c, double_to_int64_as_c};
use pg_sys::libc::{ceil, floor, memmove, memset, rint, sqrt, strlen};
use pg_sys::*;

pg_check_decl!(analyze_rel(_, _, _, _, _, _));
pg_check_decl!(attribute_is_analyzable(_, _, _, _));
pg_check_decl!(build_statistic_tuple(_, _, _, _, _, _));
pg_check_decl!(std_typanalyze(_));

/* Per-index data for ANALYZE */
#[repr(C)]
struct AnlIndexData {
    indexInfo: *mut IndexInfo,            /* BuildIndexInfo result */
    tupleFract: f64,                      /* fraction of rows for partial index */
    vacattrstats: *mut *mut VacAttrStats, /* index attrs to analyze */
    attr_cnt: c_int,
}

/* size and offsets of AnlIndexData, as the C compiler lays it out */
const _: () = {
    assert!(size_of::<AnlIndexData>() == 32);
    assert!(offset_of!(AnlIndexData, indexInfo) == 0);
    assert!(offset_of!(AnlIndexData, tupleFract) == 8);
    assert!(offset_of!(AnlIndexData, vacattrstats) == 16);
    assert!(offset_of!(AnlIndexData, attr_cnt) == 24);
};

/* Default statistics target (GUC parameter) */
#[unsafe(no_mangle)]
pub static mut default_statistics_target: c_int = 100;

/* the variable has the type commands/vacuum.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::default_statistics_target,
            &raw mut default_statistics_target,
        ];
    }
};

/* A few variables that don't seem worth passing around as parameters */
static mut anl_context: MemoryContext = null_mut();
static mut vac_strategy: BufferAccessStrategy = null_mut();

/*
 *	analyze_rel() -- analyze one relation
 *
 * relid identifies the relation to analyze.  If relation is supplied, use
 * the name therein for reporting any failure to open/lock the rel; do not
 * use it once we've successfully opened the rel, since it might be stale.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn analyze_rel(
    relid: Oid,
    relation: *mut RangeVar,
    params: *const VacuumParams,
    va_cols: *mut List,
    in_outer_xact: bool,
    bstrategy: BufferAccessStrategy,
) {
    pg_func!(analyze_rel);
    let onerel: Relation;
    let elevel: c_int;
    let mut acquirefunc: AcquireSampleRowsFunc = None;
    let mut relpages: BlockNumber = 0;
    let mut stats_imported: bool = false;

    /* Select logging level */
    if ((*params).options & VACOPT_VERBOSE as uint32) != 0 {
        elevel = INFO;
    } else {
        elevel = DEBUG2;
    }

    /* Set up static variables */
    vac_strategy = bstrategy;

    /*
     * Check for user-requested abort.
     */
    CHECK_FOR_INTERRUPTS();

    /*
     * Open the relation, getting ShareUpdateExclusiveLock to ensure that two
     * ANALYZEs don't run on it concurrently.  (This also locks out a
     * concurrent VACUUM, which doesn't matter much at the moment but might
     * matter if we ever try to accumulate stats on dead tuples.) If the rel
     * has been dropped since we last saw it, we don't need to process it.
     *
     * Make sure to generate only logs for ANALYZE in this case.
     */
    /* ~(VACOPT_VACUUM) is an int, converted to the bits32 of options */
    onerel = vacuum_open_relation(
        relid,
        relation,
        (*params).options & !(VACOPT_VACUUM as uint32),
        (*params).log_analyze_min_duration >= 0,
        ShareUpdateExclusiveLock as LOCKMODE,
    );

    /* leave if relation could not be opened or locked */
    if onerel.is_null() {
        return;
    }

    /*
     * Check if relation needs to be skipped based on privileges.  This check
     * happens also when building the relation list to analyze for a manual
     * operation, and needs to be done additionally here as ANALYZE could
     * happen across multiple transactions where privileges could have changed
     * in-between.  Make sure to generate only logs for ANALYZE in this case.
     */
    if !vacuum_is_permitted_for_relation(
        RelationGetRelid(onerel),
        (*onerel).rd_rel,
        (*params).options & !(VACOPT_VACUUM as uint32),
    ) {
        relation_close(onerel, ShareUpdateExclusiveLock as LOCKMODE);
        return;
    }

    /*
     * Silently ignore tables that are temp tables of other backends ---
     * trying to analyze these is rather pointless, since their contents are
     * probably not up-to-date on disk.  (We don't throw a warning here; it
     * would just lead to chatter during a database-wide ANALYZE.)
     */
    if RELATION_IS_OTHER_TEMP(onerel) {
        relation_close(onerel, ShareUpdateExclusiveLock as LOCKMODE);
        return;
    }

    /*
     * We can ANALYZE any table except pg_statistic. See update_attstats
     */
    if RelationGetRelid(onerel) == StatisticRelationId as Oid {
        relation_close(onerel, ShareUpdateExclusiveLock as LOCKMODE);
        return;
    }

    /*
     * Check the given list of columns
     */
    if !va_cols.is_null() {
        validate_va_cols_list(onerel, va_cols);
    }

    /*
     * Initialize progress reporting before setup for regular/foreign tables.
     * (For the former, the time spent on it would be negligible, but for the
     * latter, if FDWs support statistics import or analysis, they'd do some
     * work that needs the remote access, so the time might be
     * non-negligible.)
     */
    pgstat_progress_start_command(PROGRESS_COMMAND_ANALYZE, RelationGetRelid(onerel));
    if AmAutoVacuumWorkerProcess() {
        pgstat_progress_update_param(
            PROGRESS_ANALYZE_STARTED_BY as c_int,
            PROGRESS_ANALYZE_STARTED_BY_AUTOVACUUM as int64,
        );
    } else {
        pgstat_progress_update_param(
            PROGRESS_ANALYZE_STARTED_BY as c_int,
            PROGRESS_ANALYZE_STARTED_BY_MANUAL as int64,
        );
    }

    /* the C's "goto out" leaves this block */
    'out: {
        /*
         * Check that it's of an analyzable relkind, and set up appropriately.
         */
        if (*(*onerel).rd_rel).relkind == RELKIND_RELATION as c_char
            || (*(*onerel).rd_rel).relkind == RELKIND_MATVIEW as c_char
        {
            /* Regular table, so we'll use the regular row acquisition function */
            acquirefunc = Some(acquire_sample_rows);
            /* Also get regular table's size */
            relpages = RelationGetNumberOfBlocks(onerel);
        } else if (*(*onerel).rd_rel).relkind == RELKIND_FOREIGN_TABLE as c_char {
            /*
             * For a foreign table, call the FDW's hook functions to see whether
             * it supports statistics import or analysis.
             */
            let fdwroutine: *mut FdwRoutine;

            fdwroutine = GetFdwRoutineForRelation(onerel, false);

            if (*fdwroutine).ImportForeignStatistics.is_some() {
                /* filled in by GetUserIdAndSecContext */
                let mut save_userid: Oid = 0;
                let mut save_sec_context: c_int = 0;
                let save_nestlevel: c_int;

                /*
                 * Switch to the table owner's userid, as in the sampling path.
                 * Also lock down security-restricted operations and arrange to
                 * make GUC variable changes local to this command.
                 */
                GetUserIdAndSecContext(&raw mut save_userid, &raw mut save_sec_context);
                SetUserIdAndSecContext(
                    (*(*onerel).rd_rel).relowner,
                    save_sec_context | SECURITY_RESTRICTED_OPERATION as c_int,
                );
                save_nestlevel = NewGUCNestLevel();
                RestrictSearchPath();

                stats_imported = (*fdwroutine).ImportForeignStatistics.unwrap_unchecked()(
                    onerel, va_cols, elevel,
                );

                AtEOXact_GUC(false, save_nestlevel);
                SetUserIdAndSecContext(save_userid, save_sec_context);
            }

            if !stats_imported {
                let mut ok: bool = false;

                if (*fdwroutine).AnalyzeForeignTable.is_some() {
                    ok = (*fdwroutine).AnalyzeForeignTable.unwrap_unchecked()(
                        onerel,
                        &raw mut acquirefunc,
                        &raw mut relpages,
                    );
                }

                if !ok {
                    ereport!(
                        WARNING,
                        errmsg!(
                            "skipping \"%s\" --- cannot analyze this foreign table",
                            RelationGetRelationName(onerel)
                        )
                    );
                    relation_close(onerel, ShareUpdateExclusiveLock as LOCKMODE);
                    break 'out;
                }
            }
        } else if (*(*onerel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
            /*
             * For partitioned tables, we want to do the recursive ANALYZE below.
             */
        } else {
            /* No need for a WARNING if we already complained during VACUUM */
            if ((*params).options & VACOPT_VACUUM as uint32) == 0 {
                ereport!(
                    WARNING,
                    errmsg!(
                        "skipping \"%s\" --- cannot analyze non-tables or special system tables",
                        RelationGetRelationName(onerel)
                    )
                );
            }
            relation_close(onerel, ShareUpdateExclusiveLock as LOCKMODE);
            break 'out;
        }

        /*
         * Do the normal non-recursive ANALYZE.  We can skip this for partitioned
         * tables, which don't contain any rows, and foreign tables that
         * successfully imported statistics.
         */
        if ((*(*onerel).rd_rel).relkind != RELKIND_PARTITIONED_TABLE as c_char) && !stats_imported {
            do_analyze_rel(
                onerel,
                params,
                va_cols,
                acquirefunc,
                relpages,
                false,
                in_outer_xact,
                elevel,
            );
        }

        /*
         * If there are child tables, do recursive ANALYZE.
         */
        if (*(*onerel).rd_rel).relhassubclass {
            do_analyze_rel(
                onerel,
                params,
                va_cols,
                acquirefunc,
                relpages,
                true,
                in_outer_xact,
                elevel,
            );
        }

        /*
         * Close source relation now, but keep lock so that no one deletes it
         * before we commit.  (If someone did, they'd fail to clean up the entries
         * we made in pg_statistic.  Also, releasing the lock before commit would
         * expose us to concurrent-update failures in update_attstats.)
         */
        relation_close(onerel, NoLock as LOCKMODE);
    }

    /* out: */
    pgstat_progress_end_command();
}

/*
 *	do_analyze_rel() -- analyze one relation, recursively or not
 *
 * Note that "acquirefunc" is only relevant for the non-inherited case.
 * For the inherited case, acquire_inherited_sample_rows() determines the
 * appropriate acquirefunc for each child table.
 */
#[allow(clippy::too_many_arguments)]
#[allow(unused_assignments)] /* the C's starttime = 0 is overwritten */
unsafe fn do_analyze_rel(
    onerel: Relation,
    params: *const VacuumParams,
    va_cols: *mut List,
    acquirefunc: AcquireSampleRowsFunc,
    relpages: BlockNumber,
    inh: bool,
    in_outer_xact: bool,
    elevel: c_int,
) {
    pg_func!(do_analyze_rel);
    let mut attr_cnt: c_int;
    let mut tcnt: c_int;
    let mut i: c_int;
    let mut ind: c_int;
    /* filled in by vac_open_indexes on one path, set on the others */
    let mut Irel: *mut Relation = null_mut();
    let mut nindexes: c_int = 0;
    let verbose: bool;
    let instrument: bool;
    let hasindex: bool;
    let vacattrstats: *mut *mut VacAttrStats;
    let mut indexdata: *mut AnlIndexData;
    let mut targrows: c_int;
    let numrows: c_int;
    let minrows: c_int;
    /* filled in by the acquire function */
    let mut totalrows: f64 = 0.0;
    let mut totaldeadrows: f64 = 0.0;
    let rows: *mut HeapTuple;
    /* filled in by pg_rusage_init, read only when that has run */
    let mut ru0 = MaybeUninit::<PGRUsage>::uninit();
    let mut starttime: TimestampTz = 0;
    let caller_context: MemoryContext;
    /* filled in by GetUserIdAndSecContext */
    let mut save_userid: Oid = 0;
    let mut save_sec_context: c_int = 0;
    let save_nestlevel: c_int;
    let startwalusage: WalUsage = pgWalUsage;
    let startbufferusage: BufferUsage = pgBufferUsage;
    let mut bufferusage: BufferUsage = zeroed(); /* uninitialized in the C */
    let mut startreadtime: PgStat_Counter = 0;
    let mut startwritetime: PgStat_Counter = 0;

    verbose = ((*params).options & VACOPT_VERBOSE as uint32) != 0;
    instrument =
        verbose || (AmAutoVacuumWorkerProcess() && (*params).log_analyze_min_duration >= 0);
    if inh {
        ereport!(
            elevel,
            errmsg!(
                "analyzing \"%s.%s\" inheritance tree",
                get_namespace_name(RelationGetNamespace(onerel)),
                RelationGetRelationName(onerel)
            )
        );
    } else {
        ereport!(
            elevel,
            errmsg!(
                "analyzing \"%s.%s\"",
                get_namespace_name(RelationGetNamespace(onerel)),
                RelationGetRelationName(onerel)
            )
        );
    }

    /*
     * Set up a working context so that we can easily free whatever junk gets
     * created.
     */
    anl_context = AllocSetContextCreate(
        CurrentMemoryContext,
        c"Analyze",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    caller_context = MemoryContextSwitchTo(anl_context);

    /*
     * Switch to the table owner's userid, so that any index functions are run
     * as that user.  Also lock down security-restricted operations and
     * arrange to make GUC variable changes local to this command.
     */
    GetUserIdAndSecContext(&raw mut save_userid, &raw mut save_sec_context);
    SetUserIdAndSecContext(
        (*(*onerel).rd_rel).relowner,
        save_sec_context | SECURITY_RESTRICTED_OPERATION as c_int,
    );
    save_nestlevel = NewGUCNestLevel();
    RestrictSearchPath();

    /*
     * When verbose or autovacuum logging is used, initialize a resource usage
     * snapshot and optionally track I/O timing.
     */
    if instrument {
        if track_io_timing {
            startreadtime = pgStatBlockReadTime;
            startwritetime = pgStatBlockWriteTime;
        }

        pg_rusage_init(ru0.as_mut_ptr());
    }

    /* Used for instrumentation and stats report */
    starttime = GetCurrentTimestamp();

    /*
     * Determine which columns to analyze.
     */
    if !va_cols.is_null() {
        let mut le: *mut ListCell;

        /* int * size_t is computed in size_t */
        vacattrstats =
            palloc((list_length(va_cols) as Size).wrapping_mul(size_of::<*mut VacAttrStats>()))
                as *mut *mut VacAttrStats;
        tcnt = 0;
        foreach!(le, va_cols, {
            let col: *mut c_char = strVal(*lfirst(le));

            i = attnameAttNum(onerel, col, false);
            Assert!(i != InvalidAttrNumber);
            *vacattrstats.offset(tcnt as isize) = examine_attribute(onerel, i, null_mut());
            if !(*vacattrstats.offset(tcnt as isize)).is_null() {
                tcnt += 1;
            }
        });
        attr_cnt = tcnt;
    } else {
        attr_cnt = (*(*onerel).rd_att).natts;
        /* int * size_t is computed in size_t */
        vacattrstats = palloc((attr_cnt as Size).wrapping_mul(size_of::<*mut VacAttrStats>()))
            as *mut *mut VacAttrStats;
        tcnt = 0;
        i = 1;
        while i <= attr_cnt {
            *vacattrstats.offset(tcnt as isize) = examine_attribute(onerel, i, null_mut());
            if !(*vacattrstats.offset(tcnt as isize)).is_null() {
                tcnt += 1;
            }
            i += 1;
        }
        attr_cnt = tcnt;
    }

    /*
     * Open all indexes of the relation, and see if there are any analyzable
     * columns in the indexes.  We do not analyze index columns if there was
     * an explicit column list in the ANALYZE command, however.
     *
     * If we are doing a recursive scan, we don't want to touch the parent's
     * indexes at all.  If we're processing a partitioned table, we need to
     * know if there are any indexes, but we don't want to process them.
     */
    if (*(*onerel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        let idxs: *mut List = RelationGetIndexList(onerel);

        Irel = null_mut();
        nindexes = 0;
        hasindex = !idxs.is_null();
        list_free(idxs);
    } else if !inh {
        vac_open_indexes(
            onerel,
            AccessShareLock as LOCKMODE,
            &raw mut nindexes,
            &raw mut Irel,
        );
        hasindex = nindexes > 0;
    } else {
        Irel = null_mut();
        nindexes = 0;
        hasindex = false;
    }
    indexdata = null_mut();
    if nindexes > 0 {
        /* int * size_t is computed in size_t */
        indexdata = palloc0((nindexes as Size).wrapping_mul(size_of::<AnlIndexData>()))
            as *mut AnlIndexData;
        ind = 0;
        while ind < nindexes {
            let thisdata: *mut AnlIndexData = indexdata.offset(ind as isize);
            let indexInfo: *mut IndexInfo;

            indexInfo = BuildIndexInfo(*Irel.offset(ind as isize));
            (*thisdata).indexInfo = indexInfo;
            (*thisdata).tupleFract = 1.0; /* fix later if partial */
            if !(*indexInfo).ii_Expressions.is_null() && va_cols.is_null() {
                let mut indexpr_item: *mut ListCell = list_head((*indexInfo).ii_Expressions);

                /* int * size_t is computed in size_t */
                (*thisdata).vacattrstats = palloc(
                    ((*indexInfo).ii_NumIndexAttrs as Size)
                        .wrapping_mul(size_of::<*mut VacAttrStats>()),
                ) as *mut *mut VacAttrStats;
                tcnt = 0;
                i = 0;
                while i < (*indexInfo).ii_NumIndexAttrs {
                    let keycol: c_int =
                        *(*indexInfo).ii_IndexAttrNumbers.as_ptr().offset(i as isize) as c_int;

                    if keycol == 0 {
                        /* Found an index expression */
                        let indexkey: *mut Node;

                        if indexpr_item.is_null() {
                            /* shouldn't happen */
                            elog!(ERROR, "too few entries in indexprs list");
                        }
                        indexkey = *lfirst(indexpr_item) as *mut Node;
                        indexpr_item = lnext((*indexInfo).ii_Expressions, indexpr_item);
                        *(*thisdata).vacattrstats.offset(tcnt as isize) =
                            examine_attribute(*Irel.offset(ind as isize), i + 1, indexkey);
                        if !(*(*thisdata).vacattrstats.offset(tcnt as isize)).is_null() {
                            tcnt += 1;
                        }
                    }
                    i += 1;
                }
                (*thisdata).attr_cnt = tcnt;
            }
            ind += 1;
        }
    }

    /*
     * Determine how many rows we need to sample, using the worst case from
     * all analyzable columns.  We use a lower bound of 100 rows to avoid
     * possible overflow in Vitter's algorithm.  (Note: that will also be the
     * target in the corner case where there are no analyzable columns.)
     */
    targrows = 100;
    i = 0;
    while i < attr_cnt {
        if targrows < (**vacattrstats.offset(i as isize)).minrows {
            targrows = (**vacattrstats.offset(i as isize)).minrows;
        }
        i += 1;
    }
    ind = 0;
    while ind < nindexes {
        let thisdata: *mut AnlIndexData = indexdata.offset(ind as isize);

        i = 0;
        while i < (*thisdata).attr_cnt {
            if targrows < (**(*thisdata).vacattrstats.offset(i as isize)).minrows {
                targrows = (**(*thisdata).vacattrstats.offset(i as isize)).minrows;
            }
            i += 1;
        }
        ind += 1;
    }

    /*
     * Look at extended statistics objects too, as those may define custom
     * statistics target. So we may need to sample more rows and then build
     * the statistics with enough detail.
     */
    minrows = ComputeExtStatisticsRows(onerel, attr_cnt, vacattrstats);

    if targrows < minrows {
        targrows = minrows;
    }

    /*
     * Acquire the sample rows
     */
    /* int * size_t is computed in size_t */
    rows = palloc((targrows as Size).wrapping_mul(size_of::<HeapTuple>())) as *mut HeapTuple;
    pgstat_progress_update_param(
        PROGRESS_ANALYZE_PHASE as c_int,
        if inh {
            PROGRESS_ANALYZE_PHASE_ACQUIRE_SAMPLE_ROWS_INH as int64
        } else {
            PROGRESS_ANALYZE_PHASE_ACQUIRE_SAMPLE_ROWS as int64
        },
    );
    if inh {
        numrows = acquire_inherited_sample_rows(
            onerel,
            elevel,
            rows,
            targrows,
            &raw mut totalrows,
            &raw mut totaldeadrows,
        );
    } else {
        numrows = acquirefunc.unwrap_unchecked()(
            onerel,
            elevel,
            rows,
            targrows,
            &raw mut totalrows,
            &raw mut totaldeadrows,
        );
    }

    /*
     * Compute the statistics.  Temporary results during the calculations for
     * each column are stored in a child context.  The calc routines are
     * responsible to make sure that whatever they store into the VacAttrStats
     * structure is allocated in anl_context.
     */
    if numrows > 0 {
        let col_context: MemoryContext;
        let old_context: MemoryContext;

        pgstat_progress_update_param(
            PROGRESS_ANALYZE_PHASE as c_int,
            PROGRESS_ANALYZE_PHASE_COMPUTE_STATS as int64,
        );

        col_context = AllocSetContextCreate(
            anl_context,
            c"Analyze Column",
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
        old_context = MemoryContextSwitchTo(col_context);

        i = 0;
        while i < attr_cnt {
            let stats: *mut VacAttrStats = *vacattrstats.offset(i as isize);
            let aopt: *mut AttributeOpts;

            (*stats).rows = rows;
            (*stats).tupDesc = (*onerel).rd_att;
            (*stats).compute_stats.unwrap_unchecked()(
                stats,
                Some(std_fetch_func),
                numrows,
                totalrows,
            );

            /*
             * If the appropriate flavor of the n_distinct option is
             * specified, override with the corresponding value.
             */
            aopt = get_attribute_options((*onerel).rd_id, (*stats).tupattnum);
            if !aopt.is_null() {
                let n_distinct: float8;

                n_distinct = if inh {
                    (*aopt).n_distinct_inherited
                } else {
                    (*aopt).n_distinct
                };
                if n_distinct != 0.0 {
                    /* the float8 is converted to the float4 of stadistinct */
                    (*stats).stadistinct = n_distinct as float4;
                }
            }

            MemoryContextReset(col_context);
            i += 1;
        }

        if nindexes > 0 {
            compute_index_stats(
                onerel,
                totalrows,
                indexdata,
                nindexes,
                rows,
                numrows,
                col_context,
            );
        }

        MemoryContextSwitchTo(old_context);
        MemoryContextDelete(col_context);

        /*
         * Emit the completed stats rows into pg_statistic, replacing any
         * previous statistics for the target columns.  (If there are stats in
         * pg_statistic for columns we didn't process, we leave them alone.)
         */
        update_attstats(RelationGetRelid(onerel), inh, attr_cnt, vacattrstats);

        ind = 0;
        while ind < nindexes {
            let thisdata: *mut AnlIndexData = indexdata.offset(ind as isize);

            update_attstats(
                RelationGetRelid(*Irel.offset(ind as isize)),
                false,
                (*thisdata).attr_cnt,
                (*thisdata).vacattrstats,
            );
            ind += 1;
        }

        /* Build extended statistics (if there are any). */
        BuildRelationExtStatistics(
            onerel,
            inh,
            totalrows,
            numrows,
            rows,
            attr_cnt,
            vacattrstats,
        );
    }

    pgstat_progress_update_param(
        PROGRESS_ANALYZE_PHASE as c_int,
        PROGRESS_ANALYZE_PHASE_FINALIZE_ANALYZE as int64,
    );

    /*
     * Update pages/tuples stats in pg_class ... but not if we're doing
     * inherited stats.
     *
     * We assume that VACUUM hasn't set pg_class.reltuples already, even
     * during a VACUUM ANALYZE.  Although VACUUM often updates pg_class,
     * exceptions exist.  A "VACUUM (ANALYZE, INDEX_CLEANUP OFF)" command will
     * never update pg_class entries for index relations.  It's also possible
     * that an individual index's pg_class entry won't be updated during
     * VACUUM if the index AM returns NULL from its amvacuumcleanup() routine.
     */
    if !inh {
        let mut relallvisible: BlockNumber = 0;
        let mut relallfrozen: BlockNumber = 0;

        if RELKIND_HAS_STORAGE((*(*onerel).rd_rel).relkind) {
            visibilitymap_count(onerel, &raw mut relallvisible, &raw mut relallfrozen);
        }

        /*
         * Update pg_class for table relation.  CCI first, in case acquirefunc
         * updated pg_class.
         */
        CommandCounterIncrement();
        vac_update_relstats(
            onerel,
            relpages,
            totalrows,
            relallvisible,
            relallfrozen,
            hasindex,
            InvalidTransactionId,
            InvalidMultiXactId,
            null_mut(),
            null_mut(),
            in_outer_xact,
        );

        /* Same for indexes */
        ind = 0;
        while ind < nindexes {
            let thisdata: *mut AnlIndexData = indexdata.offset(ind as isize);
            let totalindexrows: f64;

            totalindexrows = ceil((*thisdata).tupleFract * totalrows);
            vac_update_relstats(
                *Irel.offset(ind as isize),
                RelationGetNumberOfBlocks(*Irel.offset(ind as isize)),
                totalindexrows,
                0,
                0,
                false,
                InvalidTransactionId,
                InvalidMultiXactId,
                null_mut(),
                null_mut(),
                in_outer_xact,
            );
            ind += 1;
        }
    } else if (*(*onerel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        /*
         * Partitioned tables don't have storage, so we don't set any fields
         * in their pg_class entries except for reltuples and relhasindex.
         */
        CommandCounterIncrement();
        /* the int -1 is converted to the BlockNumber num_pages */
        vac_update_relstats(
            onerel,
            -1i32 as BlockNumber,
            totalrows,
            0,
            0,
            hasindex,
            InvalidTransactionId,
            InvalidMultiXactId,
            null_mut(),
            null_mut(),
            in_outer_xact,
        );
    }

    /*
     * Now report ANALYZE to the cumulative stats system.  For regular tables,
     * we do it only if not doing inherited stats.  For partitioned tables, we
     * only do it for inherited stats. (We're never called for not-inherited
     * stats on partitioned tables anyway.)
     *
     * Reset the mod_since_analyze counter only if we analyzed all columns;
     * otherwise, there is still work for auto-analyze to do.
     */
    if !inh {
        /*
         * The doubles are converted to the PgStat_Counter (int64) parameters;
         * an acquire function of an FDW may return any double.
         */
        pgstat_report_analyze(
            onerel,
            double_to_int64_as_c(totalrows),
            double_to_int64_as_c(totaldeadrows),
            va_cols.is_null(),
            starttime,
        );
    } else if (*(*onerel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        pgstat_report_analyze(onerel, 0, 0, va_cols.is_null(), starttime);
    }

    /*
     * If this isn't part of VACUUM ANALYZE, let index AMs do cleanup.
     *
     * Note that most index AMs perform a no-op as a matter of policy for
     * amvacuumcleanup() when called in ANALYZE-only mode.  The only exception
     * among core index AMs is GIN/ginvacuumcleanup().
     */
    if ((*params).options & VACOPT_VACUUM as uint32) == 0 {
        ind = 0;
        while ind < nindexes {
            let stats: *mut IndexBulkDeleteResult;
            /* uninitialized in the C; report_progress is never set */
            let mut ivinfo: IndexVacuumInfo = zeroed();

            ivinfo.index = *Irel.offset(ind as isize);
            ivinfo.heaprel = onerel;
            ivinfo.analyze_only = true;
            ivinfo.is_autovacuum = AmAutoVacuumWorkerProcess();
            ivinfo.estimated_count = true;
            ivinfo.message_level = elevel;
            /* the float4 reltuples is converted to double */
            ivinfo.num_heap_tuples = (*(*onerel).rd_rel).reltuples as f64;
            ivinfo.strategy = vac_strategy;

            stats = index_vacuum_cleanup(&raw mut ivinfo, null_mut());

            if !stats.is_null() {
                pfree(stats as *mut c_void);
            }
            ind += 1;
        }
    }

    /* Done with indexes */
    vac_close_indexes(nindexes, Irel, NoLock as LOCKMODE);

    /* Log the action if appropriate */
    if instrument {
        let endtime: TimestampTz = GetCurrentTimestamp();

        if verbose
            || (*params).log_analyze_min_duration == 0
            || TimestampDifferenceExceeds(starttime, endtime, (*params).log_analyze_min_duration)
        {
            let delay_in_ms: c_long;
            let mut walusage: WalUsage = zeroed(); /* uninitialized in the C */
            let mut read_rate: f64 = 0.0;
            let mut write_rate: f64 = 0.0;
            let mut buf = MaybeUninit::<StringInfoData>::uninit();
            let total_blks_hit: int64;
            let total_blks_read: int64;
            let total_blks_dirtied: int64;

            memset(
                &raw mut bufferusage as *mut c_void,
                0,
                size_of::<BufferUsage>(),
            );
            BufferUsageAccumDiff(
                &raw mut bufferusage,
                &raw const pgBufferUsage,
                &raw const startbufferusage,
            );
            memset(&raw mut walusage as *mut c_void, 0, size_of::<WalUsage>());
            WalUsageAccumDiff(
                &raw mut walusage,
                &raw const pgWalUsage,
                &raw const startwalusage,
            );

            total_blks_hit = bufferusage
                .shared_blks_hit
                .wrapping_add(bufferusage.local_blks_hit);
            total_blks_read = bufferusage
                .shared_blks_read
                .wrapping_add(bufferusage.local_blks_read);
            total_blks_dirtied = bufferusage
                .shared_blks_dirtied
                .wrapping_add(bufferusage.local_blks_dirtied);

            /*
             * We do not expect an analyze to take > 25 days and it simplifies
             * things a bit to use TimestampDifferenceMilliseconds.
             */
            delay_in_ms = TimestampDifferenceMilliseconds(starttime, endtime);

            /*
             * Note that we are reporting these read/write rates in the same
             * manner as VACUUM does, which means that while the 'average read
             * rate' here actually corresponds to page misses and resulting
             * reads which are also picked up by track_io_timing, if enabled,
             * the 'average write rate' is actually talking about the rate of
             * pages being dirtied, not being written out, so it's typical to
             * have a non-zero 'avg write rate' while I/O timings only reports
             * reads.
             *
             * It's not clear that an ANALYZE will ever result in
             * FlushBuffer() being called, but we track and support reporting
             * on I/O write time in case that changes as it's practically free
             * to do so anyway.
             */

            if delay_in_ms > 0 {
                read_rate = BLCKSZ as f64 * total_blks_read as f64
                    / (1024 * 1024) as f64
                    / (delay_in_ms as f64 / 1000.0);
                write_rate = BLCKSZ as f64 * total_blks_dirtied as f64
                    / (1024 * 1024) as f64
                    / (delay_in_ms as f64 / 1000.0);
            }

            /*
             * We split this up so we don't emit empty I/O timing values when
             * track_io_timing isn't enabled.
             */

            initStringInfo(buf.as_mut_ptr());

            /*
             * The C chooses the format first (msgfmt) and then makes one
             * appendStringInfo() call with it; the two formats take the same
             * arguments, so the port makes the call in each branch.
             */
            if AmAutoVacuumWorkerProcess() {
                appendStringInfo!(
                    buf.as_mut_ptr(),
                    _("automatic analyze of table \"%s.%s.%s\"\n"),
                    get_database_name(MyDatabaseId),
                    get_namespace_name(RelationGetNamespace(onerel)),
                    RelationGetRelationName(onerel)
                );
            } else {
                appendStringInfo!(
                    buf.as_mut_ptr(),
                    _("finished analyzing table \"%s.%s.%s\"\n"),
                    get_database_name(MyDatabaseId),
                    get_namespace_name(RelationGetNamespace(onerel)),
                    RelationGetRelationName(onerel)
                );
            }
            if track_cost_delay_timing {
                /*
                 * We bypass the changecount mechanism because this value is
                 * only updated by the calling process.
                 */
                appendStringInfo!(
                    buf.as_mut_ptr(),
                    _("delay time: %.3f ms\n"),
                    (*MyBEEntry).st_progress_param[PROGRESS_ANALYZE_DELAY_TIME as usize] as f64
                        / 1000000.0
                );
            }
            if track_io_timing {
                let read_ms: f64 = pgStatBlockReadTime.wrapping_sub(startreadtime) as f64 / 1000.0;
                let write_ms: f64 =
                    pgStatBlockWriteTime.wrapping_sub(startwritetime) as f64 / 1000.0;

                appendStringInfo!(
                    buf.as_mut_ptr(),
                    _("I/O timings: read: %.3f ms, write: %.3f ms\n"),
                    read_ms,
                    write_ms
                );
            }
            appendStringInfo!(
                buf.as_mut_ptr(),
                _("avg read rate: %.3f MB/s, avg write rate: %.3f MB/s\n"),
                read_rate,
                write_rate
            );
            appendStringInfo!(
                buf.as_mut_ptr(),
                _("buffer usage: %lld hits, %lld reads, %lld dirtied\n"),
                total_blks_hit,
                total_blks_read,
                total_blks_dirtied
            );
            appendStringInfo!(
                buf.as_mut_ptr(),
                _(
                    "WAL usage: %lld records, %lld full page images, %llu bytes, %llu full page image bytes, %lld buffers full\n"
                ),
                walusage.wal_records,
                walusage.wal_fpi,
                walusage.wal_bytes,
                walusage.wal_fpi_bytes,
                walusage.wal_buffers_full
            );
            appendStringInfo!(
                buf.as_mut_ptr(),
                _("system usage: %s"),
                pg_rusage_show(ru0.as_ptr())
            );

            ereport!(
                if verbose { INFO } else { LOG },
                errmsg_internal!("%s", (*buf.as_ptr()).data)
            );

            pfree((*buf.as_ptr()).data as *mut c_void);
        }
    }

    /* Roll back any GUC changes executed by index functions */
    AtEOXact_GUC(false, save_nestlevel);

    /* Restore userid and security context */
    SetUserIdAndSecContext(save_userid, save_sec_context);

    /* Restore current context and release memory */
    MemoryContextSwitchTo(caller_context);
    MemoryContextDelete(anl_context);
    anl_context = null_mut();
}

/*
 * Compute statistics about indexes of a relation
 */
unsafe fn compute_index_stats(
    onerel: Relation,
    totalrows: f64,
    indexdata: *mut AnlIndexData,
    nindexes: c_int,
    rows: *mut HeapTuple,
    numrows: c_int,
    col_context: MemoryContext,
) {
    let ind_context: MemoryContext;
    let old_context: MemoryContext;
    /* filled in by FormIndexDatum; uninitialized in the C */
    let mut values: [Datum; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
    let mut isnull: [bool; INDEX_MAX_KEYS as usize] = [false; INDEX_MAX_KEYS as usize];
    let mut ind: c_int;
    let mut i: c_int;

    ind_context = AllocSetContextCreate(
        anl_context,
        c"Analyze Index",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    old_context = MemoryContextSwitchTo(ind_context);

    ind = 0;
    while ind < nindexes {
        let thisdata: *mut AnlIndexData = indexdata.offset(ind as isize);
        let indexInfo: *mut IndexInfo = (*thisdata).indexInfo;
        let attr_cnt: c_int = (*thisdata).attr_cnt;
        let slot: *mut TupleTableSlot;
        let estate: *mut EState;
        let econtext: *mut ExprContext;
        let predicate: *mut ExprState;
        let exprvals: *mut Datum;
        let exprnulls: *mut bool;
        let mut numindexrows: c_int;
        let mut tcnt: c_int;
        let mut rowno: c_int;
        let totalindexrows: f64;

        /* Ignore index if no columns to analyze and not partial */
        if attr_cnt == 0 && (*indexInfo).ii_Predicate.is_null() {
            ind += 1;
            continue;
        }

        /*
         * Need an EState for evaluation of index expressions and
         * partial-index predicates.  Create it in the per-index context to be
         * sure it gets cleaned up at the bottom of the loop.
         */
        estate = CreateExecutorState();
        econtext = GetPerTupleExprContext(estate);
        /* Need a slot to hold the current heap tuple, too */
        slot = MakeSingleTupleTableSlot(RelationGetDescr(onerel), &raw const TTSOpsHeapTuple);

        /* Arrange for econtext's scan tuple to be the tuple under test */
        (*econtext).ecxt_scantuple = slot;

        /* Set up execution state for predicate. */
        predicate = ExecPrepareQual((*indexInfo).ii_Predicate, estate);

        /* Compute and save index expression values */
        /* int * int is computed in int, then int * size_t in size_t */
        exprvals = palloc((numrows.wrapping_mul(attr_cnt) as Size).wrapping_mul(size_of::<Datum>()))
            as *mut Datum;
        exprnulls = palloc((numrows.wrapping_mul(attr_cnt) as Size).wrapping_mul(size_of::<bool>()))
            as *mut bool;
        numindexrows = 0;
        tcnt = 0;
        rowno = 0;
        while rowno < numrows {
            let heapTuple: HeapTuple = *rows.offset(rowno as isize);

            vacuum_delay_point(true);

            /*
             * Reset the per-tuple context each time, to reclaim any cruft
             * left behind by evaluating the predicate or index expressions.
             */
            ResetExprContext(econtext);

            /* Set up for predicate or expression evaluation */
            ExecStoreHeapTuple(heapTuple, slot, false);

            /* If index is partial, check predicate */
            if !predicate.is_null() {
                if !ExecQual(predicate, econtext) {
                    rowno += 1;
                    continue;
                }
            }
            numindexrows += 1;

            if attr_cnt > 0 {
                /*
                 * Evaluate the index row to compute expression values. We
                 * could do this by hand, but FormIndexDatum is convenient.
                 */
                FormIndexDatum(
                    indexInfo,
                    slot,
                    estate,
                    values.as_mut_ptr(),
                    isnull.as_mut_ptr(),
                );

                /*
                 * Save just the columns we care about.  We copy the values
                 * into ind_context from the estate's per-tuple context.
                 */
                i = 0;
                while i < attr_cnt {
                    let stats: *mut VacAttrStats = *(*thisdata).vacattrstats.offset(i as isize);
                    let attnum: c_int = (*stats).tupattnum;

                    if *isnull.as_ptr().offset(attnum.wrapping_sub(1) as isize) {
                        *exprvals.offset(tcnt as isize) = 0 as Datum;
                        *exprnulls.offset(tcnt as isize) = true;
                    } else {
                        *exprvals.offset(tcnt as isize) = datumCopy(
                            *values.as_ptr().offset(attnum.wrapping_sub(1) as isize),
                            (*(*stats).attrtype).typbyval,
                            (*(*stats).attrtype).typlen as c_int,
                        );
                        *exprnulls.offset(tcnt as isize) = false;
                    }
                    tcnt += 1;
                    i += 1;
                }
            }
            rowno += 1;
        }

        /*
         * Having counted the number of rows that pass the predicate in the
         * sample, we can estimate the total number of rows in the index.
         */
        (*thisdata).tupleFract = numindexrows as f64 / numrows as f64;
        totalindexrows = ceil((*thisdata).tupleFract * totalrows);

        /*
         * Now we can compute the statistics for the expression columns.
         */
        if numindexrows > 0 {
            MemoryContextSwitchTo(col_context);
            i = 0;
            while i < attr_cnt {
                let stats: *mut VacAttrStats = *(*thisdata).vacattrstats.offset(i as isize);

                (*stats).exprvals = exprvals.offset(i as isize);
                (*stats).exprnulls = exprnulls.offset(i as isize);
                (*stats).rowstride = attr_cnt;
                (*stats).compute_stats.unwrap_unchecked()(
                    stats,
                    Some(ind_fetch_func),
                    numindexrows,
                    totalindexrows,
                );

                MemoryContextReset(col_context);
                i += 1;
            }
        }

        /* And clean up */
        MemoryContextSwitchTo(ind_context);

        ExecDropSingleTupleTableSlot(slot);
        FreeExecutorState(estate);
        MemoryContextReset(ind_context);
        ind += 1;
    }

    MemoryContextSwitchTo(old_context);
    MemoryContextDelete(ind_context);
}

/*
 * validate_va_cols_list -- validate the columns list given to analyze_rel
 *
 * Note that system attributes are never analyzed, so we just reject them at
 * the lookup stage.  We also reject duplicate column mentions.  (We could
 * alternatively ignore duplicates, but analyzing a column twice won't work;
 * we'd end up making a conflicting update in pg_statistic.)
 */
unsafe fn validate_va_cols_list(onerel: Relation, va_cols: *mut List) {
    pg_func!(validate_va_cols_list);
    let mut unique_cols: *mut Bitmapset = null_mut();
    let mut le: *mut ListCell;

    Assert!(!va_cols.is_null());
    foreach!(le, va_cols, {
        let col: *mut c_char = strVal(*lfirst(le));
        let i: c_int = attnameAttNum(onerel, col, false);

        if i == InvalidAttrNumber {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                errmsg!(
                    "column \"%s\" of relation \"%s\" does not exist",
                    col,
                    RelationGetRelationName(onerel)
                )
            );
        }
        if bms_is_member(i, unique_cols) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_COLUMN),
                errmsg!(
                    "column \"%s\" of relation \"%s\" appears more than once",
                    col,
                    RelationGetRelationName(onerel)
                )
            );
        }
        unique_cols = bms_add_member(unique_cols, i);
    });
}

/*
 * examine_attribute -- pre-analysis of a single column
 *
 * Determine whether the column is analyzable; if so, create and initialize
 * a VacAttrStats struct for it.  If not, return NULL.
 *
 * If index_expr isn't NULL, then we're trying to analyze an expression index,
 * and index_expr is the expression tree representing the column's data.
 */
unsafe fn examine_attribute(
    onerel: Relation,
    attnum: c_int,
    index_expr: *mut Node,
) -> *mut VacAttrStats {
    pg_func!(examine_attribute);
    let attr: Form_pg_attribute = TupleDescAttr((*onerel).rd_att, attnum.wrapping_sub(1));
    /* filled in by attribute_is_analyzable when it returns true */
    let mut attstattarget: c_int = 0;
    let typtuple: HeapTuple;
    let stats: *mut VacAttrStats;
    let mut i: c_int;
    let ok: bool;

    /*
     * Check if the column is analyzable.
     */
    if !attribute_is_analyzable(onerel, attnum, attr, &raw mut attstattarget) {
        return null_mut();
    }

    /*
     * Create the VacAttrStats struct.
     */
    stats = palloc0_object::<VacAttrStats>();
    (*stats).attstattarget = attstattarget;

    /*
     * When analyzing an expression index, believe the expression tree's type
     * not the column datatype --- the latter might be the opckeytype storage
     * type of the opclass, which is not interesting for our purposes.  (Note:
     * if we did anything with non-expression index columns, we'd need to
     * figure out where to get the correct type info from, but for now that's
     * not a problem.)	It's not clear whether anyone will care about the
     * typmod, but we store that too just in case.
     */
    if !index_expr.is_null() {
        (*stats).attrtypid = exprType(index_expr);
        (*stats).attrtypmod = exprTypmod(index_expr);

        /*
         * If a collation has been specified for the index column, use that in
         * preference to anything else; but if not, fall back to whatever we
         * can get from the expression.
         */
        if OidIsValid(
            *(*onerel)
                .rd_indcollation
                .offset(attnum.wrapping_sub(1) as isize),
        ) {
            (*stats).attrcollid = *(*onerel)
                .rd_indcollation
                .offset(attnum.wrapping_sub(1) as isize);
        } else {
            (*stats).attrcollid = exprCollation(index_expr);
        }
    } else {
        (*stats).attrtypid = (*attr).atttypid;
        (*stats).attrtypmod = (*attr).atttypmod;
        (*stats).attrcollid = (*attr).attcollation;
    }

    typtuple = SearchSysCacheCopy1(TYPEOID, ObjectIdGetDatum((*stats).attrtypid));
    if !HeapTupleIsValid(typtuple) {
        elog!(ERROR, "cache lookup failed for type %u", (*stats).attrtypid);
    }
    (*stats).attrtype = GETSTRUCT(typtuple) as Form_pg_type;
    (*stats).anl_context = anl_context;
    (*stats).tupattnum = attnum;

    /*
     * The fields describing the stats->stavalues[n] element types default to
     * the type of the data being analyzed, but the type-specific typanalyze
     * function can change them if it wants to store something else.
     */
    i = 0;
    while i < STATISTIC_NUM_SLOTS as c_int {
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
 * Determine whether the column is analyzable.
 *
 * If the column is analyzable, return its attstattarget value, if asked to.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn attribute_is_analyzable(
    onerel: Relation,
    attnum: c_int,
    attr: Form_pg_attribute,
    p_attstattarget: *mut c_int,
) -> bool {
    pg_func!(attribute_is_analyzable);
    let attstattarget: c_int;
    let atttuple: HeapTuple;
    let dat: Datum;
    /* set by SysCacheGetAttr */
    let mut isnull: bool = false;

    /* Never analyze dropped columns */
    if (*attr).attisdropped {
        return false;
    }

    /* Don't analyze virtual generated columns */
    if (*attr).attgenerated == ATTRIBUTE_GENERATED_VIRTUAL as c_char {
        return false;
    }

    /*
     * Get attstattarget value.  Set to -1 if null.  (Analyze functions expect
     * -1 to mean use default_statistics_target; see for example
     * std_typanalyze.)
     */
    /* the int attnum is converted to the int16 Int16GetDatum takes */
    atttuple = SearchSysCache2(
        ATTNUM,
        ObjectIdGetDatum(RelationGetRelid(onerel)),
        Int16GetDatum(attnum as int16),
    );
    if !HeapTupleIsValid(atttuple) {
        elog!(
            ERROR,
            "cache lookup failed for attribute %d of relation %u",
            attnum,
            RelationGetRelid(onerel)
        );
    }
    dat = SysCacheGetAttr(
        ATTNUM,
        atttuple,
        Anum_pg_attribute_attstattarget as AttrNumber,
        &raw mut isnull,
    );
    attstattarget = if isnull {
        -1
    } else {
        DatumGetInt16(dat) as c_int
    };
    ReleaseSysCache(atttuple);

    /* Don't analyze column if user has specified not to */
    if attstattarget == 0 {
        return false;
    }

    if !p_attstattarget.is_null() {
        *p_attstattarget = attstattarget;
    }
    true
}

/*
 * Read stream callback returning the next BlockNumber as chosen by the
 * BlockSampling algorithm.
 */
#[allow(unused_variables)]
unsafe extern "C" fn block_sampling_read_stream_next(
    stream: *mut ReadStream,
    callback_private_data: *mut c_void,
    per_buffer_data: *mut c_void,
) -> BlockNumber {
    let bs: *mut BlockSamplerData = callback_private_data as *mut BlockSamplerData;

    if BlockSampler_HasMore(bs) {
        BlockSampler_Next(bs)
    } else {
        InvalidBlockNumber
    }
}

/*
 * acquire_sample_rows -- acquire a random sample of rows from the table
 *
 * Selected rows are returned in the caller-allocated array rows[], which
 * must have at least targrows entries.
 * The actual number of rows selected is returned as the function result.
 * We also estimate the total numbers of live and dead rows in the table,
 * and return them into *totalrows and *totaldeadrows, respectively.
 *
 * The returned list of tuples is in order by physical position in the table.
 * (We will rely on this later to derive correlation estimates.)
 *
 * As of May 2004 we use a new two-stage method:  Stage one selects up
 * to targrows random blocks (or all blocks, if there aren't so many).
 * Stage two scans these blocks and uses the Vitter algorithm to create
 * a random sample of targrows rows (or less, if there are less in the
 * sample of blocks).  The two stages are executed simultaneously: each
 * block is processed as soon as stage one returns its number and while
 * the rows are read stage two controls which ones are to be inserted
 * into the sample.
 *
 * Although every row has an equal chance of ending up in the final
 * sample, this sampling method is not perfect: not every possible
 * sample has an equal chance of being selected.  For large relations
 * the number of different blocks represented by the sample tends to be
 * too small.  We can live with that for now.  Improvements are welcome.
 *
 * An important property of this sampling method is that because we do
 * look at a statistically unbiased set of blocks, we should get
 * unbiased estimates of the average numbers of live and dead rows per
 * block.  The previous sampling method put too much credence in the row
 * density near the start of the table.
 *
 * Static in the C, but stored in an AcquireSampleRowsFunc, so it has the C
 * ABI.
 */
unsafe extern "C" fn acquire_sample_rows(
    onerel: Relation,
    elevel: c_int,
    rows: *mut HeapTuple,
    targrows: c_int,
    totalrows: *mut f64,
    totaldeadrows: *mut f64,
) -> c_int {
    pg_func!(acquire_sample_rows);
    let mut numrows: c_int = 0; /* # rows now in reservoir */
    let mut samplerows: f64 = 0.0; /* total # rows collected */
    let mut liverows: f64 = 0.0; /* # live rows seen */
    let mut deadrows: f64 = 0.0; /* # dead rows seen */
    let mut rowstoskip: f64 = -1.0; /* -1 means not set yet */
    let randseed: uint32; /* Seed for block sampler(s) */
    let totalblocks: BlockNumber;
    let mut bs: BlockSamplerData = zeroed(); /* uninitialized in the C */
    let mut rstate: ReservoirStateData = zeroed(); /* uninitialized in the C */
    let slot: *mut TupleTableSlot;
    let scan: TableScanDesc;
    let nblocks: BlockNumber;
    let mut blksdone: BlockNumber = 0;
    let stream: *mut ReadStream;

    Assert!(targrows > 0);

    totalblocks = RelationGetNumberOfBlocks(onerel);

    /* Prepare for sampling block numbers */
    randseed = pg_prng_uint32(&raw mut pg_global_prng_state);
    nblocks = BlockSampler_Init(&raw mut bs, totalblocks, targrows, randseed);

    /* Report sampling block numbers */
    pgstat_progress_update_param(PROGRESS_ANALYZE_BLOCKS_TOTAL as c_int, nblocks as int64);

    /* Prepare for sampling rows */
    reservoir_init_selection_state(&raw mut rstate, targrows);

    scan = table_beginscan_analyze(onerel);
    slot = table_slot_create(onerel, null_mut());

    /*
     * It is safe to use batching, as block_sampling_read_stream_next never
     * blocks.
     */
    stream = read_stream_begin_relation(
        READ_STREAM_MAINTENANCE as c_int | READ_STREAM_USE_BATCHING as c_int,
        vac_strategy,
        (*scan).rs_rd,
        MAIN_FORKNUM,
        Some(block_sampling_read_stream_next),
        &raw mut bs as *mut c_void,
        0,
    );

    /* Outer loop over blocks to sample */
    while table_scan_analyze_next_block(scan, stream) {
        while table_scan_analyze_next_tuple(scan, &raw mut liverows, &raw mut deadrows, slot) {
            /*
             * The first targrows sample rows are simply copied into the
             * reservoir. Then we start replacing tuples in the sample until
             * we reach the end of the relation.  This algorithm is from Jeff
             * Vitter's paper (see full citation in utils/misc/sampling.c). It
             * works by repeatedly computing the number of tuples to skip
             * before selecting a tuple, which replaces a randomly chosen
             * element of the reservoir (current set of tuples).  At all times
             * the reservoir is a true random sample of the tuples we've
             * passed over so far, so when we fall off the end of the relation
             * we're done.
             */
            if numrows < targrows {
                *rows.offset(numrows as isize) = ExecCopySlotHeapTuple(slot);
                numrows += 1;
            } else {
                /*
                 * t in Vitter's paper is the number of records already
                 * processed.  If we need to compute a new S value, we must
                 * use the not-yet-incremented value of samplerows as t.
                 */
                if rowstoskip < 0.0 {
                    rowstoskip = reservoir_get_next_S(&raw mut rstate, samplerows, targrows);
                }

                if rowstoskip <= 0.0 {
                    /*
                     * Found a suitable tuple, so save it, replacing one old
                     * tuple at random
                     */
                    /* the int targrows is converted to double for the * */
                    let k: c_int = double_to_int_as_c(
                        targrows as f64 * sampler_random_fract(&raw mut rstate.randstate),
                    );

                    Assert!(k >= 0 && k < targrows);
                    heap_freetuple(*rows.offset(k as isize));
                    *rows.offset(k as isize) = ExecCopySlotHeapTuple(slot);
                }

                rowstoskip -= 1.0;
            }

            samplerows += 1.0;
        }

        blksdone = blksdone.wrapping_add(1);
        pgstat_progress_update_param(PROGRESS_ANALYZE_BLOCKS_DONE as c_int, blksdone as int64);
        vacuum_delay_point(true);
    }

    read_stream_end(stream);

    ExecDropSingleTupleTableSlot(slot);
    table_endscan(scan);

    /*
     * If we didn't find as many tuples as we wanted then we're done. No sort
     * is needed, since they're already in order.
     *
     * Otherwise we need to sort the collected tuples by position
     * (itempointer). It's not worth worrying about corner cases where the
     * tuples are already sorted.
     */
    if numrows == targrows {
        /* the int count is converted to size_t */
        qsort_interruptible(
            rows as *mut c_void,
            numrows as usize,
            size_of::<HeapTuple>(),
            Some(compare_rows),
            null_mut(),
        );
    }

    /*
     * Estimate total numbers of live and dead rows in relation, extrapolating
     * on the assumption that the average tuple density in pages we didn't
     * scan is the same as in the pages we did scan.  Since what we scanned is
     * a random sample of the pages in the relation, this should be a good
     * assumption.
     */
    if bs.m > 0 {
        *totalrows = floor((liverows / bs.m as f64) * totalblocks as f64 + 0.5);
        *totaldeadrows = floor((deadrows / bs.m as f64) * totalblocks as f64 + 0.5);
    } else {
        *totalrows = 0.0;
        *totaldeadrows = 0.0;
    }

    /*
     * Emit some interesting relation info
     */
    ereport!(
        elevel,
        errmsg!(
            "\"%s\": scanned %d of %u pages, containing %.0f live rows and %.0f dead rows; %d rows in sample, %.0f estimated total rows",
            RelationGetRelationName(onerel),
            bs.m,
            totalblocks,
            liverows,
            deadrows,
            numrows,
            *totalrows
        )
    );

    numrows
}

/*
 * Comparator for sorting rows[] array
 */
#[allow(unused_variables)]
unsafe extern "C" fn compare_rows(a: *const c_void, b: *const c_void, arg: *mut c_void) -> c_int {
    let ha: HeapTuple = *(a as *const HeapTuple);
    let hb: HeapTuple = *(b as *const HeapTuple);
    let ba: BlockNumber = ItemPointerGetBlockNumber(&raw const (*ha).t_self);
    let oa: OffsetNumber = ItemPointerGetOffsetNumber(&raw const (*ha).t_self);
    let bb: BlockNumber = ItemPointerGetBlockNumber(&raw const (*hb).t_self);
    let ob: OffsetNumber = ItemPointerGetOffsetNumber(&raw const (*hb).t_self);

    if ba < bb {
        return -1;
    }
    if ba > bb {
        return 1;
    }
    if oa < ob {
        return -1;
    }
    if oa > ob {
        return 1;
    }
    0
}

/*
 * acquire_inherited_sample_rows -- acquire sample rows from inheritance tree
 *
 * This has the same API as acquire_sample_rows, except that rows are
 * collected from all inheritance children as well as the specified table.
 * We fail and return zero if there are no inheritance children, or if all
 * children are foreign tables that don't support ANALYZE.
 */
unsafe fn acquire_inherited_sample_rows(
    onerel: Relation,
    elevel: c_int,
    rows: *mut HeapTuple,
    targrows: c_int,
    totalrows: *mut f64,
    totaldeadrows: *mut f64,
) -> c_int {
    pg_func!(acquire_inherited_sample_rows);
    let tableOIDs: *mut List;
    let rels: *mut Relation;
    let acquirefuncs: *mut AcquireSampleRowsFunc;
    let relblocks: *mut f64;
    let mut totalblocks: f64;
    let mut numrows: c_int;
    let mut nrels: c_int;
    let mut i: c_int;
    let mut lc: *mut ListCell;
    let mut has_child: bool;

    /* Initialize output parameters to zero now, in case we exit early */
    *totalrows = 0.0;
    *totaldeadrows = 0.0;

    /*
     * Find all members of inheritance set.  We only need AccessShareLock on
     * the children.
     */
    tableOIDs = find_all_inheritors(
        RelationGetRelid(onerel),
        AccessShareLock as LOCKMODE,
        null_mut(),
    );

    /*
     * Check that there's at least one descendant, else fail.  This could
     * happen despite analyze_rel's relhassubclass check, if table once had a
     * child but no longer does.  In that case, we can clear the
     * relhassubclass field so as not to make the same mistake again later.
     * (This is safe because we hold ShareUpdateExclusiveLock.)
     */
    if list_length(tableOIDs) < 2 {
        /* CCI because we already updated the pg_class row in this command */
        CommandCounterIncrement();
        SetRelationHasSubclass(RelationGetRelid(onerel), false);
        ereport!(
            elevel,
            errmsg!(
                "skipping analyze of \"%s.%s\" inheritance tree --- this inheritance tree contains no child tables",
                get_namespace_name(RelationGetNamespace(onerel)),
                RelationGetRelationName(onerel)
            )
        );
        return 0;
    }

    /*
     * Identify acquirefuncs to use, and count blocks in all the relations.
     * The result could overflow BlockNumber, so we use double arithmetic.
     */
    /* int * size_t is computed in size_t */
    rels = palloc((list_length(tableOIDs) as Size).wrapping_mul(size_of::<Relation>()))
        as *mut Relation;
    acquirefuncs =
        palloc((list_length(tableOIDs) as Size).wrapping_mul(size_of::<AcquireSampleRowsFunc>()))
            as *mut AcquireSampleRowsFunc;
    relblocks = palloc((list_length(tableOIDs) as Size).wrapping_mul(size_of::<f64>())) as *mut f64;
    totalblocks = 0.0;
    nrels = 0;
    has_child = false;
    foreach!(lc, tableOIDs, {
        let childOID: Oid = lfirst_oid(lc);
        let childrel: Relation;
        let mut acquirefunc: AcquireSampleRowsFunc = None;
        let mut relpages: BlockNumber = 0;

        /* We already got the needed lock */
        childrel = table_open(childOID, NoLock as LOCKMODE);

        /* Ignore if temp table of another backend */
        if RELATION_IS_OTHER_TEMP(childrel) {
            /* ... but release the lock on it */
            Assert!(childrel != onerel);
            table_close(childrel, AccessShareLock as LOCKMODE);
            continue;
        }

        /* Check table type (MATVIEW can't happen, but might as well allow) */
        if (*(*childrel).rd_rel).relkind == RELKIND_RELATION as c_char
            || (*(*childrel).rd_rel).relkind == RELKIND_MATVIEW as c_char
        {
            /* Regular table, so use the regular row acquisition function */
            acquirefunc = Some(acquire_sample_rows);
            relpages = RelationGetNumberOfBlocks(childrel);
        } else if (*(*childrel).rd_rel).relkind == RELKIND_FOREIGN_TABLE as c_char {
            /*
             * For a foreign table, call the FDW's hook function to see
             * whether it supports analysis.
             */
            let fdwroutine: *mut FdwRoutine;
            let mut ok: bool = false;

            fdwroutine = GetFdwRoutineForRelation(childrel, false);

            if (*fdwroutine).AnalyzeForeignTable.is_some() {
                ok = (*fdwroutine).AnalyzeForeignTable.unwrap_unchecked()(
                    childrel,
                    &raw mut acquirefunc,
                    &raw mut relpages,
                );
            }

            if !ok {
                /* ignore, but release the lock on it */
                Assert!(childrel != onerel);
                table_close(childrel, AccessShareLock as LOCKMODE);
                continue;
            }
        } else {
            /*
             * ignore, but release the lock on it.  don't try to unlock the
             * passed-in relation
             */
            Assert!((*(*childrel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char);
            if childrel != onerel {
                table_close(childrel, AccessShareLock as LOCKMODE);
            } else {
                table_close(childrel, NoLock as LOCKMODE);
            }
            continue;
        }

        /* OK, we'll process this child */
        has_child = true;
        *rels.offset(nrels as isize) = childrel;
        *acquirefuncs.offset(nrels as isize) = acquirefunc;
        *relblocks.offset(nrels as isize) = relpages as f64;
        totalblocks += relpages as f64;
        nrels += 1;
    });

    /*
     * If we don't have at least one child table to consider, fail.  If the
     * relation is a partitioned table, it's not counted as a child table.
     */
    if !has_child {
        ereport!(
            elevel,
            errmsg!(
                "skipping analyze of \"%s.%s\" inheritance tree --- this inheritance tree contains no analyzable child tables",
                get_namespace_name(RelationGetNamespace(onerel)),
                RelationGetRelationName(onerel)
            )
        );
        return 0;
    }

    /*
     * Now sample rows from each relation, proportionally to its fraction of
     * the total block count.  (This might be less than desirable if the child
     * rels have radically different free-space percentages, but it's not
     * clear that it's worth working harder.)
     */
    pgstat_progress_update_param(PROGRESS_ANALYZE_CHILD_TABLES_TOTAL as c_int, nrels as int64);
    numrows = 0;
    i = 0;
    while i < nrels {
        let childrel: Relation = *rels.offset(i as isize);
        let acquirefunc: AcquireSampleRowsFunc = *acquirefuncs.offset(i as isize);
        let childblocks: f64 = *relblocks.offset(i as isize);

        /*
         * Report progress.  The sampling function will normally report blocks
         * done/total, but we need to reset them to 0 here, so that they don't
         * show an old value until that.
         */
        {
            let progress_index: [c_int; 3] = [
                PROGRESS_ANALYZE_CURRENT_CHILD_TABLE_RELID as c_int,
                PROGRESS_ANALYZE_BLOCKS_DONE as c_int,
                PROGRESS_ANALYZE_BLOCKS_TOTAL as c_int,
            ];
            let progress_vals: [int64; 3] = [RelationGetRelid(childrel) as int64, 0, 0];

            pgstat_progress_update_multi_param(3, progress_index.as_ptr(), progress_vals.as_ptr());
        }

        if childblocks > 0.0 {
            let mut childtargrows: c_int;

            /* the int targrows is converted to double for the * */
            childtargrows = double_to_int_as_c(rint(targrows as f64 * childblocks / totalblocks));
            /* Make sure we don't overrun due to roundoff error */
            childtargrows = Min(childtargrows, targrows.wrapping_sub(numrows));
            if childtargrows > 0 {
                let childrows: c_int;
                /* filled in by the acquire function */
                let mut trows: f64 = 0.0;
                let mut tdrows: f64 = 0.0;

                /* Fetch a random sample of the child's rows */
                childrows = acquirefunc.unwrap_unchecked()(
                    childrel,
                    elevel,
                    rows.offset(numrows as isize),
                    childtargrows,
                    &raw mut trows,
                    &raw mut tdrows,
                );

                /* We may need to convert from child's rowtype to parent's */
                if childrows > 0
                    && !equalRowTypes(RelationGetDescr(childrel), RelationGetDescr(onerel))
                {
                    let map: *mut TupleConversionMap;

                    map = convert_tuples_by_name(
                        RelationGetDescr(childrel),
                        RelationGetDescr(onerel),
                    );
                    if !map.is_null() {
                        let mut j: c_int;

                        j = 0;
                        while j < childrows {
                            let newtup: HeapTuple;

                            newtup = execute_attr_map_tuple(
                                *rows.offset(numrows.wrapping_add(j) as isize),
                                map,
                            );
                            heap_freetuple(*rows.offset(numrows.wrapping_add(j) as isize));
                            *rows.offset(numrows.wrapping_add(j) as isize) = newtup;
                            j += 1;
                        }
                        free_conversion_map(map);
                    }
                }

                /* And add to counts */
                numrows = numrows.wrapping_add(childrows);
                *totalrows += trows;
                *totaldeadrows += tdrows;
            }
        }

        /*
         * Note: we cannot release the child-table locks, since we may have
         * pointers to their TOAST tables in the sampled rows.
         */
        table_close(childrel, NoLock as LOCKMODE);
        pgstat_progress_update_param(
            PROGRESS_ANALYZE_CHILD_TABLES_DONE as c_int,
            (i + 1) as int64,
        );
        i += 1;
    }

    numrows
}

/*
 * build_statistic_tuple() -- build a pg_statistic tuple from a VacAttrStats
 *
 * relid/attnum/inh represent the primary key of the pg_statistic tuple;
 * all other fields are taken from the stats data structure.
 *
 * tupdesc must be a tuple descriptor for pg_statistic.  oldtup is the
 * existing pg_statistic tuple we intend to replace, or NULL to build
 * a new pg_statistic tuple.
 *
 * This is exported so that extended_stats.c can use it.  (In that usage,
 * the primary-key fields are meaningless.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn build_statistic_tuple(
    relid: Oid,
    attnum: c_int,
    inh: bool,
    stats: *mut VacAttrStats,
    tupdesc: TupleDesc,
    oldtup: HeapTuple,
) -> HeapTuple {
    let stup: HeapTuple;
    /* every element is set below; uninitialized in the C */
    let mut values: [Datum; Natts_pg_statistic as usize] = [0; Natts_pg_statistic as usize];
    let mut nulls: [bool; Natts_pg_statistic as usize] = [false; Natts_pg_statistic as usize];
    let mut replaces: [bool; Natts_pg_statistic as usize] = [false; Natts_pg_statistic as usize];
    let mut i: c_int;
    let mut k: c_int;

    i = 0;
    while i < Natts_pg_statistic as c_int {
        nulls[i as usize] = false;
        replaces[i as usize] = true;
        i += 1;
    }

    values[(Anum_pg_statistic_starelid - 1) as usize] = ObjectIdGetDatum(relid);
    /* the int attnum is converted to the int16 Int16GetDatum takes */
    values[(Anum_pg_statistic_staattnum - 1) as usize] = Int16GetDatum(attnum as int16);
    values[(Anum_pg_statistic_stainherit - 1) as usize] = BoolGetDatum(inh);
    values[(Anum_pg_statistic_stanullfrac - 1) as usize] = Float4GetDatum((*stats).stanullfrac);
    values[(Anum_pg_statistic_stawidth - 1) as usize] = Int32GetDatum((*stats).stawidth);
    values[(Anum_pg_statistic_stadistinct - 1) as usize] = Float4GetDatum((*stats).stadistinct);
    i = Anum_pg_statistic_stakind1 as c_int - 1;
    k = 0;
    while k < STATISTIC_NUM_SLOTS as c_int {
        values[i as usize] = Int16GetDatum((*stats).stakind[k as usize]); /* stakindN */
        i += 1;
        k += 1;
    }
    i = Anum_pg_statistic_staop1 as c_int - 1;
    k = 0;
    while k < STATISTIC_NUM_SLOTS as c_int {
        values[i as usize] = ObjectIdGetDatum((*stats).staop[k as usize]); /* staopN */
        i += 1;
        k += 1;
    }
    i = Anum_pg_statistic_stacoll1 as c_int - 1;
    k = 0;
    while k < STATISTIC_NUM_SLOTS as c_int {
        values[i as usize] = ObjectIdGetDatum((*stats).stacoll[k as usize]); /* stacollN */
        i += 1;
        k += 1;
    }
    i = Anum_pg_statistic_stanumbers1 as c_int - 1;
    k = 0;
    while k < STATISTIC_NUM_SLOTS as c_int {
        if !(*stats).stanumbers[k as usize].is_null() {
            let nnum: c_int = (*stats).numnumbers[k as usize];
            /* the int count is converted to the Size palloc_array() takes */
            let numdatums: *mut Datum = palloc_array::<Datum>(nnum as Size);
            let arry: *mut ArrayType;

            let mut n: c_int = 0;
            while n < nnum {
                *numdatums.offset(n as isize) =
                    Float4GetDatum(*(*stats).stanumbers[k as usize].offset(n as isize));
                n += 1;
            }
            arry = construct_array_builtin(numdatums, nnum, FLOAT4OID as Oid);
            values[i as usize] = PointerGetDatum(arry); /* stanumbersN */
            i += 1;
        } else {
            nulls[i as usize] = true;
            values[i as usize] = 0 as Datum;
            i += 1;
        }
        k += 1;
    }
    i = Anum_pg_statistic_stavalues1 as c_int - 1;
    k = 0;
    while k < STATISTIC_NUM_SLOTS as c_int {
        if !(*stats).stavalues[k as usize].is_null() {
            let arry: *mut ArrayType;

            /* the int16 statyplen is converted to the int elmlen */
            arry = construct_array(
                (*stats).stavalues[k as usize],
                (*stats).numvalues[k as usize],
                (*stats).statypid[k as usize],
                (*stats).statyplen[k as usize] as c_int,
                (*stats).statypbyval[k as usize],
                (*stats).statypalign[k as usize],
            );
            values[i as usize] = PointerGetDatum(arry); /* stavaluesN */
            i += 1;
        } else {
            nulls[i as usize] = true;
            values[i as usize] = 0 as Datum;
            i += 1;
        }
        k += 1;
    }

    /* Build a replacement or all-new tuple */
    if HeapTupleIsValid(oldtup) {
        stup = heap_modify_tuple(
            oldtup,
            tupdesc,
            values.as_ptr(),
            nulls.as_ptr(),
            replaces.as_ptr(),
        );
    } else {
        stup = heap_form_tuple(tupdesc, values.as_ptr(), nulls.as_ptr());
    }

    stup
}

/*
 *	update_attstats() -- update attribute statistics for one relation
 *
 *		Statistics are stored in several places: the pg_class row for the
 *		relation has stats about the whole relation, and there is a
 *		pg_statistic row for each (non-system) attribute that has ever
 *		been analyzed.  The pg_class values are updated by VACUUM, not here.
 *
 *		pg_statistic rows are just added or updated normally.  This means
 *		that pg_statistic will probably contain some deleted rows at the
 *		completion of a vacuum cycle, unless it happens to get vacuumed last.
 *
 *		To keep things simple, we punt for pg_statistic, and don't try
 *		to compute or store rows for pg_statistic itself in pg_statistic.
 *		This could possibly be made to work, but it's not worth the trouble.
 *		Note analyze_rel() has seen to it that we won't come here when
 *		vacuuming pg_statistic itself.
 *
 *		Note: there would be a race condition here if two backends could
 *		ANALYZE the same table concurrently.  Presently, we lock that out
 *		by taking a self-exclusive lock on the relation in analyze_rel().
 */
unsafe fn update_attstats(
    relid: Oid,
    inh: bool,
    natts: c_int,
    vacattrstats: *mut *mut VacAttrStats,
) {
    let sd: Relation;
    let mut attno: c_int;
    let mut indstate: CatalogIndexState = null_mut();

    if natts <= 0 {
        return; /* nothing to do */
    }

    sd = table_open(StatisticRelationId as Oid, RowExclusiveLock as LOCKMODE);

    attno = 0;
    while attno < natts {
        let stats: *mut VacAttrStats = *vacattrstats.offset(attno as isize);
        let stup: HeapTuple;
        let oldtup: HeapTuple;

        /* Ignore attr if we weren't able to collect stats */
        if !(*stats).stats_valid {
            attno += 1;
            continue;
        }

        /* Open index information when we know we need it */
        if indstate.is_null() {
            indstate = CatalogOpenIndexes(sd);
        }

        /* Is there already a pg_statistic tuple for this attribute? */
        /* the int tupattnum is converted to the int16 Int16GetDatum takes */
        oldtup = SearchSysCache3(
            STATRELATTINH,
            ObjectIdGetDatum(relid),
            Int16GetDatum((*stats).tupattnum as int16),
            BoolGetDatum(inh),
        );

        /* Build the new or replacement tuple */
        stup = build_statistic_tuple(
            relid,
            (*stats).tupattnum,
            inh,
            stats,
            RelationGetDescr(sd),
            oldtup,
        );

        if HeapTupleIsValid(oldtup) {
            /* Yes, replace it */
            ReleaseSysCache(oldtup);
            CatalogTupleUpdateWithInfo(sd, &raw const (*stup).t_self, stup, indstate);
        } else {
            /* No, insert new tuple */
            CatalogTupleInsertWithInfo(sd, stup, indstate);
        }

        heap_freetuple(stup);
        attno += 1;
    }

    if !indstate.is_null() {
        CatalogCloseIndexes(indstate);
    }
    table_close(sd, RowExclusiveLock as LOCKMODE);
}

/*
 * Standard fetch function for use by compute_stats subroutines.
 *
 * This exists to provide some insulation between compute_stats routines
 * and the actual storage of the sample data.
 *
 * Static in the C, but passed to compute_stats as an AnalyzeAttrFetchFunc,
 * so it has the C ABI.  Likewise ind_fetch_func.
 */
unsafe extern "C" fn std_fetch_func(
    stats: VacAttrStatsP,
    rownum: c_int,
    isNull: *mut bool,
) -> Datum {
    let attnum: c_int = (*stats).tupattnum;
    let tuple: HeapTuple = *(*stats).rows.offset(rownum as isize);
    let tupDesc: TupleDesc = (*stats).tupDesc;

    heap_getattr(tuple, attnum, tupDesc, isNull)
}

/*
 * Fetch function for analyzing index expressions.
 *
 * We have not bothered to construct index tuples, instead the data is
 * just in Datum arrays.
 */
unsafe extern "C" fn ind_fetch_func(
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
 * ==========================================================================
 *
 * Code below this point represents the "standard" type-specific statistics
 * analysis algorithms.  This code can be replaced on a per-data-type basis
 * by setting a nonzero value in pg_type.typanalyze.
 *
 *==========================================================================
 */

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

/* #define swapInt(a,b)	do {int _tmp; _tmp=a; a=b; b=_tmp;} while(0) */
unsafe fn swapInt(a: *mut c_int, b: *mut c_int) {
    let _tmp: c_int;
    _tmp = *a;
    *a = *b;
    *b = _tmp;
}

/* #define swapDatum(a,b)	do {Datum _tmp; _tmp=a; a=b; b=_tmp;} while(0) */
unsafe fn swapDatum(a: *mut Datum, b: *mut Datum) {
    let _tmp: Datum;
    _tmp = *a;
    *a = *b;
    *b = _tmp;
}

/*
 * Extra information used by the default analysis routines
 */
#[repr(C)]
struct ScalarMCVItem {
    count: c_int, /* # of duplicates */
    first: c_int, /* values[] index of first occurrence */
}

#[repr(C)]
struct CompareScalarsContext {
    ssup: SortSupport,
    tupnoLink: *mut c_int,
}

/* sizes and offsets of the two, as the C compiler lays them out */
const _: () = {
    assert!(size_of::<ScalarMCVItem>() == 8);
    assert!(offset_of!(ScalarMCVItem, count) == 0);
    assert!(offset_of!(ScalarMCVItem, first) == 4);
    assert!(size_of::<CompareScalarsContext>() == 16);
    assert!(offset_of!(CompareScalarsContext, ssup) == 0);
    assert!(offset_of!(CompareScalarsContext, tupnoLink) == 8);
};

/*
 * std_typanalyze -- the default type-specific typanalyze function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn std_typanalyze(stats: *mut VacAttrStats) -> bool {
    /* filled in by get_sort_group_operators */
    let mut ltopr: Oid = 0;
    let mut eqopr: Oid = 0;
    let mystats: *mut StdAnalyzeData;

    /* If the attstattarget column is negative, use the default value */
    if (*stats).attstattarget < 0 {
        (*stats).attstattarget = default_statistics_target;
    }

    /* Look for default "<" and "=" operators for column's type */
    get_sort_group_operators(
        (*stats).attrtypid,
        false,
        false,
        false,
        &raw mut ltopr,
        &raw mut eqopr,
        null_mut(),
        null_mut(),
    );

    /* Save the operator info for compute_stats routines */
    mystats = palloc_object::<StdAnalyzeData>();
    (*mystats).eqopr = eqopr;
    (*mystats).eqfunc = if OidIsValid(eqopr) {
        get_opcode(eqopr)
    } else {
        InvalidOid
    };
    (*mystats).ltopr = ltopr;
    (*stats).extra_data = mystats as *mut c_void;

    /*
     * Determine which standard statistics algorithm to use
     */
    if OidIsValid(eqopr) && OidIsValid(ltopr) {
        /* Seems to be a scalar datatype */
        (*stats).compute_stats = Some(compute_scalar_stats);
        /*--------------------
         * The following choice of minrows is based on the paper
         * "Random sampling for histogram construction: how much is enough?"
         * by Surajit Chaudhuri, Rajeev Motwani and Vivek Narasayya, in
         * Proceedings of ACM SIGMOD International Conference on Management
         * of Data, 1998, Pages 436-447.  Their Corollary 1 to Theorem 5
         * says that for table size n, histogram size k, maximum relative
         * error in bin size f, and error probability gamma, the minimum
         * random sample size is
         *		r = 4 * k * ln(2*n/gamma) / f^2
         * Taking f = 0.5, gamma = 0.01, n = 10^6 rows, we obtain
         *		r = 305.82 * k
         * Note that because of the log function, the dependence on n is
         * quite weak; even at n = 10^12, a 300*k sample gives <= 0.66
         * bin size error with probability 0.99.  So there's no real need to
         * scale for n, which is a good thing because we don't necessarily
         * know it at this point.
         *--------------------
         */
        (*stats).minrows = 300i32.wrapping_mul((*stats).attstattarget);
    } else if OidIsValid(eqopr) {
        /* We can still recognize distinct values */
        (*stats).compute_stats = Some(compute_distinct_stats);
        /* Might as well use the same minrows as above */
        (*stats).minrows = 300i32.wrapping_mul((*stats).attstattarget);
    } else {
        /* Can't do much but the trivial stuff */
        (*stats).compute_stats = Some(compute_trivial_stats);
        /* Might as well use the same minrows as above */
        (*stats).minrows = 300i32.wrapping_mul((*stats).attstattarget);
    }

    true
}

/*
 *	compute_trivial_stats() -- compute very basic column statistics
 *
 *	We use this when we cannot find a hash "=" operator for the datatype.
 *
 *	We determine the fraction of non-null rows and the average datum width.
 *
 * Static in the C, but stored in stats->compute_stats, so it has the C ABI.
 * Likewise compute_distinct_stats and compute_scalar_stats.
 */
unsafe extern "C" fn compute_trivial_stats(
    stats: VacAttrStatsP,
    fetchfunc: AnalyzeAttrFetchFunc,
    samplerows: c_int,
    #[allow(unused_variables)] totalrows: f64,
) {
    let mut i: c_int;
    let mut null_cnt: c_int = 0;
    let mut nonnull_cnt: c_int = 0;
    let mut total_width: f64 = 0.0;
    let is_varlena: bool = !(*(*stats).attrtype).typbyval && (*(*stats).attrtype).typlen == -1;
    let is_varwidth: bool = !(*(*stats).attrtype).typbyval && (*(*stats).attrtype).typlen < 0;

    i = 0;
    while i < samplerows {
        let value: Datum;
        /* set by fetchfunc */
        let mut isnull: bool = false;

        vacuum_delay_point(true);

        value = fetchfunc.unwrap_unchecked()(stats, i, &raw mut isnull);

        /* Check for null/nonnull */
        if isnull {
            null_cnt += 1;
            i += 1;
            continue;
        }
        nonnull_cnt += 1;

        /*
         * If it's a variable-width field, add up widths for average width
         * calculation.  Note that if the value is toasted, we use the toasted
         * width.  We don't bother with this calculation if it's a fixed-width
         * type.
         */
        if is_varlena {
            /* the Size is converted to double for the += */
            total_width += VARSIZE_ANY(DatumGetPointer(value)) as f64;
        } else if is_varwidth {
            /* must be cstring */
            /* size_t + int is computed in size_t, then converted to double */
            total_width += strlen(DatumGetCString(value)).wrapping_add(1) as f64;
        }
        i += 1;
    }

    /* We can only compute average width if we found some non-null values. */
    if nonnull_cnt > 0 {
        (*stats).stats_valid = true;
        /* Do the simple null-frac and width stats */
        (*stats).stanullfrac = (null_cnt as f64 / samplerows as f64) as float4;
        if is_varwidth {
            (*stats).stawidth = double_to_int_as_c(total_width / nonnull_cnt as f64);
        } else {
            (*stats).stawidth = (*(*stats).attrtype).typlen as int32;
        }
        (*stats).stadistinct = 0.0; /* "unknown" */
    } else if null_cnt > 0 {
        /* We found only nulls; assume the column is entirely null */
        (*stats).stats_valid = true;
        (*stats).stanullfrac = 1.0;
        if is_varwidth {
            (*stats).stawidth = 0; /* "unknown" */
        } else {
            (*stats).stawidth = (*(*stats).attrtype).typlen as int32;
        }
        (*stats).stadistinct = 0.0; /* "unknown" */
    }
}

/*
 *	compute_distinct_stats() -- compute column statistics including ndistinct
 *
 *	We use this when we can find only an "=" operator for the datatype.
 *
 *	We determine the fraction of non-null rows, the average width, the
 *	most common values, and the (estimated) number of distinct values.
 *
 *	The most common values are determined by brute force: we keep a list
 *	of previously seen values, ordered by number of times seen, as we scan
 *	the samples.  A newly seen value is inserted just after the last
 *	multiply-seen value, causing the bottommost (oldest) singly-seen value
 *	to drop off the list.  The accuracy of this method, and also its cost,
 *	depend mainly on the length of the list we are willing to keep.
 */
#[allow(clippy::neg_multiply)] /* the C's -1.0 * x */
unsafe extern "C" fn compute_distinct_stats(
    stats: VacAttrStatsP,
    fetchfunc: AnalyzeAttrFetchFunc,
    samplerows: c_int,
    totalrows: f64,
) {
    let mut i: c_int;
    let mut null_cnt: c_int = 0;
    let mut nonnull_cnt: c_int = 0;
    let mut toowide_cnt: c_int = 0;
    let mut total_width: f64 = 0.0;
    let is_varlena: bool = !(*(*stats).attrtype).typbyval && (*(*stats).attrtype).typlen == -1;
    let is_varwidth: bool = !(*(*stats).attrtype).typbyval && (*(*stats).attrtype).typlen < 0;
    /* filled in by fmgr_info */
    let mut f_cmpeq = MaybeUninit::<FmgrInfo>::uninit();
    #[repr(C)]
    struct TrackItem {
        value: Datum,
        count: c_int,
    }
    /* size and offsets of TrackItem, as the C compiler lays it out */
    const _: () = {
        assert!(size_of::<TrackItem>() == 16);
        assert!(offset_of!(TrackItem, value) == 0);
        assert!(offset_of!(TrackItem, count) == 8);
    };
    let track: *mut TrackItem;
    let mut track_cnt: c_int;
    let mut track_max: c_int;
    let mut num_mcv: c_int = (*stats).attstattarget;
    let mystats: *mut StdAnalyzeData = (*stats).extra_data as *mut StdAnalyzeData;

    /*
     * We track up to 2*n values for an n-element MCV list; but at least 10
     */
    track_max = 2i32.wrapping_mul(num_mcv);
    if track_max < 10 {
        track_max = 10;
    }
    /* int * size_t is computed in size_t */
    track = palloc((track_max as Size).wrapping_mul(size_of::<TrackItem>())) as *mut TrackItem;
    track_cnt = 0;

    fmgr_info((*mystats).eqfunc, f_cmpeq.as_mut_ptr());

    i = 0;
    while i < samplerows {
        let mut value: Datum;
        /* set by fetchfunc */
        let mut isnull: bool = false;
        let mut match_: bool;
        let mut firstcount1: c_int;
        let mut j: c_int;

        vacuum_delay_point(true);

        value = fetchfunc.unwrap_unchecked()(stats, i, &raw mut isnull);

        /* Check for null/nonnull */
        if isnull {
            null_cnt += 1;
            i += 1;
            continue;
        }
        nonnull_cnt += 1;

        /*
         * If it's a variable-width field, add up widths for average width
         * calculation.  Note that if the value is toasted, we use the toasted
         * width.  We don't bother with this calculation if it's a fixed-width
         * type.
         */
        if is_varlena {
            /* the Size is converted to double for the += */
            total_width += VARSIZE_ANY(DatumGetPointer(value)) as f64;

            /*
             * If the value is toasted, we want to detoast it just once to
             * avoid repeated detoastings and resultant excess memory usage
             * during the comparisons.  Also, check to see if the value is
             * excessively wide, and if so don't detoast at all --- just
             * ignore the value.
             */
            /* the int WIDTH_THRESHOLD is converted to the Size */
            if toast_raw_datum_size(value) > WIDTH_THRESHOLD as Size {
                toowide_cnt += 1;
                i += 1;
                continue;
            }
            value = PointerGetDatum(PG_DETOAST_DATUM(value));
        } else if is_varwidth {
            /* must be cstring */
            /* size_t + int is computed in size_t, then converted to double */
            total_width += strlen(DatumGetCString(value)).wrapping_add(1) as f64;
        }

        /*
         * See if the value matches anything we're already tracking.
         */
        match_ = false;
        firstcount1 = track_cnt;
        j = 0;
        while j < track_cnt {
            if DatumGetBool(FunctionCall2Coll(
                f_cmpeq.as_mut_ptr(),
                (*stats).attrcollid,
                value,
                (*track.offset(j as isize)).value,
            )) {
                match_ = true;
                break;
            }
            if j < firstcount1 && (*track.offset(j as isize)).count == 1 {
                firstcount1 = j;
            }
            j += 1;
        }

        if match_ {
            /* Found a match */
            (*track.offset(j as isize)).count += 1;
            /* This value may now need to "bubble up" in the track list */
            while j > 0
                && (*track.offset(j as isize)).count > (*track.offset((j - 1) as isize)).count
            {
                swapDatum(
                    &raw mut (*track.offset(j as isize)).value,
                    &raw mut (*track.offset((j - 1) as isize)).value,
                );
                swapInt(
                    &raw mut (*track.offset(j as isize)).count,
                    &raw mut (*track.offset((j - 1) as isize)).count,
                );
                j -= 1;
            }
        } else {
            /* No match.  Insert at head of count-1 list */
            if track_cnt < track_max {
                track_cnt += 1;
            }
            j = track_cnt - 1;
            while j > firstcount1 {
                (*track.offset(j as isize)).value = (*track.offset((j - 1) as isize)).value;
                (*track.offset(j as isize)).count = (*track.offset((j - 1) as isize)).count;
                j -= 1;
            }
            if firstcount1 < track_cnt {
                (*track.offset(firstcount1 as isize)).value = value;
                (*track.offset(firstcount1 as isize)).count = 1;
            }
        }
        i += 1;
    }

    /* We can only compute real stats if we found some non-null values. */
    if nonnull_cnt > 0 {
        let mut nmultiple: c_int;
        let mut summultiple: c_int;

        (*stats).stats_valid = true;
        /* Do the simple null-frac and width stats */
        (*stats).stanullfrac = (null_cnt as f64 / samplerows as f64) as float4;
        if is_varwidth {
            (*stats).stawidth = double_to_int_as_c(total_width / nonnull_cnt as f64);
        } else {
            (*stats).stawidth = (*(*stats).attrtype).typlen as int32;
        }

        /* Count the number of values we found multiple times */
        summultiple = 0;
        nmultiple = 0;
        while nmultiple < track_cnt {
            if (*track.offset(nmultiple as isize)).count == 1 {
                break;
            }
            summultiple = summultiple.wrapping_add((*track.offset(nmultiple as isize)).count);
            nmultiple += 1;
        }

        if nmultiple == 0 {
            /*
             * If we found no repeated non-null values, assume it's a unique
             * column; but be sure to discount for any nulls we found.
             */
            (*stats).stadistinct = (-1.0 * (1.0 - (*stats).stanullfrac as f64)) as float4;
        } else if track_cnt < track_max && toowide_cnt == 0 && nmultiple == track_cnt {
            /*
             * Our track list includes every value in the sample, and every
             * value appeared more than once.  Assume the column has just
             * these values.  (This case is meant to address columns with
             * small, fixed sets of possible values, such as boolean or enum
             * columns.  If there are any values that appear just once in the
             * sample, including too-wide values, we should assume that that's
             * not what we're dealing with.)
             */
            (*stats).stadistinct = track_cnt as float4;
        } else {
            /*----------
             * Estimate the number of distinct values using the estimator
             * proposed by Haas and Stokes in IBM Research Report RJ 10025:
             *		n*d / (n - f1 + f1*n/N)
             * where f1 is the number of distinct values that occurred
             * exactly once in our sample of n rows (from a total of N),
             * and d is the total number of distinct values in the sample.
             * This is their Duj1 estimator; the other estimators they
             * recommend are considerably more complex, and are numerically
             * very unstable when n is much smaller than N.
             *
             * In this calculation, we consider only non-nulls.  We used to
             * include rows with null values in the n and N counts, but that
             * leads to inaccurate answers in columns with many nulls, and
             * it's intuitively bogus anyway considering the desired result is
             * the number of distinct non-null values.
             *
             * We assume (not very reliably!) that all the multiply-occurring
             * values are reflected in the final track[] list, and the other
             * nonnull values all appeared but once.  (XXX this usually
             * results in a drastic overestimate of ndistinct.  Can we do
             * any better?)
             *----------
             */
            let f1: c_int = nonnull_cnt.wrapping_sub(summultiple);
            let d: c_int = f1.wrapping_add(nmultiple);
            /* the int difference is converted to double */
            let n: f64 = samplerows.wrapping_sub(null_cnt) as f64;
            let N: f64 = totalrows * (1.0 - (*stats).stanullfrac as f64);
            let mut stadistinct: f64;

            /* N == 0 shouldn't happen, but just in case ... */
            if N > 0.0 {
                stadistinct = (n * d as f64) / ((n - f1 as f64) + f1 as f64 * n / N);
            } else {
                stadistinct = 0.0;
            }

            /* Clamp to sane range in case of roundoff error */
            if stadistinct < d as f64 {
                stadistinct = d as f64;
            }
            if stadistinct > N {
                stadistinct = N;
            }
            /* And round to integer */
            (*stats).stadistinct = floor(stadistinct + 0.5) as float4;
        }

        /*
         * If we estimated the number of distinct values at more than 10% of
         * the total row count (a very arbitrary limit), then assume that
         * stadistinct should scale with the row count rather than be a fixed
         * value.
         */
        if (*stats).stadistinct as f64 > 0.1 * totalrows {
            (*stats).stadistinct = (-((*stats).stadistinct as f64 / totalrows)) as float4;
        }

        /*
         * Decide how many values are worth storing as most-common values. If
         * we are able to generate a complete MCV list (all the values in the
         * sample will fit, and we think these are all the ones in the table),
         * then do so.  Otherwise, store only those values that are
         * significantly more common than the values not in the list.
         *
         * Note: the first of these cases is meant to address columns with
         * small, fixed sets of possible values, such as boolean or enum
         * columns.  If we can *completely* represent the column population by
         * an MCV list that will fit into the stats target, then we should do
         * so and thus provide the planner with complete information.  But if
         * the MCV list is not complete, it's generally worth being more
         * selective, and not just filling it all the way up to the stats
         * target.
         */
        if track_cnt < track_max
            && toowide_cnt == 0
            && (*stats).stadistinct > 0.0
            && track_cnt <= num_mcv
        {
            /* Track list includes all values seen, and all will fit */
            num_mcv = track_cnt;
        } else {
            let mcv_counts: *mut c_int;

            /* Incomplete list; decide how many values are worth keeping */
            if num_mcv > track_cnt {
                num_mcv = track_cnt;
            }

            if num_mcv > 0 {
                /* int * size_t is computed in size_t */
                mcv_counts =
                    palloc((num_mcv as Size).wrapping_mul(size_of::<c_int>())) as *mut c_int;
                i = 0;
                while i < num_mcv {
                    *mcv_counts.offset(i as isize) = (*track.offset(i as isize)).count;
                    i += 1;
                }

                /* the float4 fields are converted to the double parameters */
                num_mcv = analyze_mcv_list(
                    mcv_counts,
                    num_mcv,
                    (*stats).stadistinct as f64,
                    (*stats).stanullfrac as f64,
                    samplerows,
                    totalrows,
                );
            }
        }

        /* Generate MCV slot entry */
        if num_mcv > 0 {
            let old_context: MemoryContext;
            let mcv_values: *mut Datum;
            let mcv_freqs: *mut float4;

            /* Must copy the target values into anl_context */
            old_context = MemoryContextSwitchTo((*stats).anl_context);
            /* int * size_t is computed in size_t */
            mcv_values = palloc((num_mcv as Size).wrapping_mul(size_of::<Datum>())) as *mut Datum;
            mcv_freqs = palloc((num_mcv as Size).wrapping_mul(size_of::<float4>())) as *mut float4;
            i = 0;
            while i < num_mcv {
                *mcv_values.offset(i as isize) = datumCopy(
                    (*track.offset(i as isize)).value,
                    (*(*stats).attrtype).typbyval,
                    (*(*stats).attrtype).typlen as c_int,
                );
                *mcv_freqs.offset(i as isize) =
                    ((*track.offset(i as isize)).count as f64 / samplerows as f64) as float4;
                i += 1;
            }
            MemoryContextSwitchTo(old_context);

            (*stats).stakind[0] = STATISTIC_KIND_MCV as int16;
            (*stats).staop[0] = (*mystats).eqopr;
            (*stats).stacoll[0] = (*stats).attrcollid;
            (*stats).stanumbers[0] = mcv_freqs;
            (*stats).numnumbers[0] = num_mcv;
            (*stats).stavalues[0] = mcv_values;
            (*stats).numvalues[0] = num_mcv;

            /*
             * Accept the defaults for stats->statypid and others. They have
             * been set before we were called (see vacuum.h)
             */
        }
    } else if null_cnt > 0 {
        /* We found only nulls; assume the column is entirely null */
        (*stats).stats_valid = true;
        (*stats).stanullfrac = 1.0;
        if is_varwidth {
            (*stats).stawidth = 0; /* "unknown" */
        } else {
            (*stats).stawidth = (*(*stats).attrtype).typlen as int32;
        }
        (*stats).stadistinct = 0.0; /* "unknown" */
    }

    /* We don't need to bother cleaning up any of our temporary palloc's */
}

/*
 *	compute_scalar_stats() -- compute column statistics
 *
 *	We use this when we can find "=" and "<" operators for the datatype.
 *
 *	We determine the fraction of non-null rows, the average width, the
 *	most common values, the (estimated) number of distinct values, the
 *	distribution histogram, and the correlation of physical to logical order.
 *
 *	The desired stats can be determined fairly easily after sorting the
 *	data values into order.
 */
#[allow(clippy::neg_multiply)] /* the C's -1.0 * x */
#[allow(unused_assignments)] /* the C's last slot_idx++ is never read */
unsafe extern "C" fn compute_scalar_stats(
    stats: VacAttrStatsP,
    fetchfunc: AnalyzeAttrFetchFunc,
    samplerows: c_int,
    totalrows: f64,
) {
    let mut i: c_int;
    let mut null_cnt: c_int = 0;
    let mut nonnull_cnt: c_int = 0;
    let mut toowide_cnt: c_int = 0;
    let mut total_width: f64 = 0.0;
    let is_varlena: bool = !(*(*stats).attrtype).typbyval && (*(*stats).attrtype).typlen == -1;
    let is_varwidth: bool = !(*(*stats).attrtype).typbyval && (*(*stats).attrtype).typlen < 0;
    let mut corr_xysum: f64;
    let mut ssup: SortSupportData = zeroed(); /* uninitialized in the C; memset below */
    let values: *mut ScalarItem;
    let mut values_cnt: c_int = 0;
    let tupnoLink: *mut c_int;
    let track: *mut ScalarMCVItem;
    let mut track_cnt: c_int = 0;
    let mut num_mcv: c_int = (*stats).attstattarget;
    let num_bins: c_int = (*stats).attstattarget;
    let mystats: *mut StdAnalyzeData = (*stats).extra_data as *mut StdAnalyzeData;

    /* int * size_t is computed in size_t */
    values = palloc((samplerows as Size).wrapping_mul(size_of::<ScalarItem>())) as *mut ScalarItem;
    tupnoLink = palloc((samplerows as Size).wrapping_mul(size_of::<c_int>())) as *mut c_int;
    track =
        palloc((num_mcv as Size).wrapping_mul(size_of::<ScalarMCVItem>())) as *mut ScalarMCVItem;

    memset(
        &raw mut ssup as *mut c_void,
        0,
        size_of::<SortSupportData>(),
    );
    ssup.ssup_cxt = CurrentMemoryContext;
    ssup.ssup_collation = (*stats).attrcollid;
    ssup.ssup_nulls_first = false;

    /*
     * For now, don't perform abbreviated key conversion, because full values
     * are required for MCV slot generation.  Supporting that optimization
     * would necessitate teaching compare_scalars() to call a tie-breaker.
     */
    ssup.abbreviate = false;

    PrepareSortSupportFromOrderingOp((*mystats).ltopr, &raw mut ssup);

    /* Initial scan to find sortable values */
    i = 0;
    while i < samplerows {
        let mut value: Datum;
        /* set by fetchfunc */
        let mut isnull: bool = false;

        vacuum_delay_point(true);

        value = fetchfunc.unwrap_unchecked()(stats, i, &raw mut isnull);

        /* Check for null/nonnull */
        if isnull {
            null_cnt += 1;
            i += 1;
            continue;
        }
        nonnull_cnt += 1;

        /*
         * If it's a variable-width field, add up widths for average width
         * calculation.  Note that if the value is toasted, we use the toasted
         * width.  We don't bother with this calculation if it's a fixed-width
         * type.
         */
        if is_varlena {
            /* the Size is converted to double for the += */
            total_width += VARSIZE_ANY(DatumGetPointer(value)) as f64;

            /*
             * If the value is toasted, we want to detoast it just once to
             * avoid repeated detoastings and resultant excess memory usage
             * during the comparisons.  Also, check to see if the value is
             * excessively wide, and if so don't detoast at all --- just
             * ignore the value.
             */
            /* the int WIDTH_THRESHOLD is converted to the Size */
            if toast_raw_datum_size(value) > WIDTH_THRESHOLD as Size {
                toowide_cnt += 1;
                i += 1;
                continue;
            }
            value = PointerGetDatum(PG_DETOAST_DATUM(value));
        } else if is_varwidth {
            /* must be cstring */
            /* size_t + int is computed in size_t, then converted to double */
            total_width += strlen(DatumGetCString(value)).wrapping_add(1) as f64;
        }

        /* Add it to the list to be sorted */
        (*values.offset(values_cnt as isize)).value = value;
        (*values.offset(values_cnt as isize)).tupno = values_cnt;
        *tupnoLink.offset(values_cnt as isize) = values_cnt;
        values_cnt += 1;
        i += 1;
    }

    /* We can only compute real stats if we found some sortable values. */
    if values_cnt > 0 {
        let mut ndistinct: c_int; /* # distinct values in sample */
        let mut nmultiple: c_int; /* # that appear multiple times */
        let mut num_hist: c_int;
        let mut dups_cnt: c_int;
        let mut slot_idx: c_int = 0;
        let mut cxt = MaybeUninit::<CompareScalarsContext>::uninit();

        /* Sort the collected values */
        (*cxt.as_mut_ptr()).ssup = &raw mut ssup;
        (*cxt.as_mut_ptr()).tupnoLink = tupnoLink;
        /* the int count is converted to size_t */
        qsort_interruptible(
            values as *mut c_void,
            values_cnt as usize,
            size_of::<ScalarItem>(),
            Some(compare_scalars),
            cxt.as_mut_ptr() as *mut c_void,
        );

        /*
         * Now scan the values in order, find the most common ones, and also
         * accumulate ordering-correlation statistics.
         *
         * To determine which are most common, we first have to count the
         * number of duplicates of each value.  The duplicates are adjacent in
         * the sorted list, so a brute-force approach is to compare successive
         * datum values until we find two that are not equal. However, that
         * requires N-1 invocations of the datum comparison routine, which are
         * completely redundant with work that was done during the sort.  (The
         * sort algorithm must at some point have compared each pair of items
         * that are adjacent in the sorted order; otherwise it could not know
         * that it's ordered the pair correctly.) We exploit this by having
         * compare_scalars remember the highest tupno index that each
         * ScalarItem has been found equal to.  At the end of the sort, a
         * ScalarItem's tupnoLink will still point to itself if and only if it
         * is the last item of its group of duplicates (since the group will
         * be ordered by tupno).
         */
        corr_xysum = 0.0;
        ndistinct = 0;
        nmultiple = 0;
        dups_cnt = 0;
        i = 0;
        while i < values_cnt {
            let tupno: c_int = (*values.offset(i as isize)).tupno;

            corr_xysum += (i as f64) * (tupno as f64);
            dups_cnt += 1;
            if *tupnoLink.offset(tupno as isize) == tupno {
                /* Reached end of duplicates of this value */
                ndistinct += 1;
                if dups_cnt > 1 {
                    nmultiple += 1;
                    if track_cnt < num_mcv
                        || dups_cnt > (*track.offset((track_cnt - 1) as isize)).count
                    {
                        /*
                         * Found a new item for the mcv list; find its
                         * position, bubbling down old items if needed. Loop
                         * invariant is that j points at an empty/ replaceable
                         * slot.
                         */
                        let mut j: c_int;

                        if track_cnt < num_mcv {
                            track_cnt += 1;
                        }
                        j = track_cnt - 1;
                        while j > 0 {
                            if dups_cnt <= (*track.offset((j - 1) as isize)).count {
                                break;
                            }
                            (*track.offset(j as isize)).count =
                                (*track.offset((j - 1) as isize)).count;
                            (*track.offset(j as isize)).first =
                                (*track.offset((j - 1) as isize)).first;
                            j -= 1;
                        }
                        (*track.offset(j as isize)).count = dups_cnt;
                        (*track.offset(j as isize)).first =
                            i.wrapping_add(1).wrapping_sub(dups_cnt);
                    }
                }
                dups_cnt = 0;
            }
            i += 1;
        }

        (*stats).stats_valid = true;
        /* Do the simple null-frac and width stats */
        (*stats).stanullfrac = (null_cnt as f64 / samplerows as f64) as float4;
        if is_varwidth {
            (*stats).stawidth = double_to_int_as_c(total_width / nonnull_cnt as f64);
        } else {
            (*stats).stawidth = (*(*stats).attrtype).typlen as int32;
        }

        if nmultiple == 0 {
            /*
             * If we found no repeated non-null values, assume it's a unique
             * column; but be sure to discount for any nulls we found.
             */
            (*stats).stadistinct = (-1.0 * (1.0 - (*stats).stanullfrac as f64)) as float4;
        } else if toowide_cnt == 0 && nmultiple == ndistinct {
            /*
             * Every value in the sample appeared more than once.  Assume the
             * column has just these values.  (This case is meant to address
             * columns with small, fixed sets of possible values, such as
             * boolean or enum columns.  If there are any values that appear
             * just once in the sample, including too-wide values, we should
             * assume that that's not what we're dealing with.)
             */
            (*stats).stadistinct = ndistinct as float4;
        } else {
            /*----------
             * Estimate the number of distinct values using the estimator
             * proposed by Haas and Stokes in IBM Research Report RJ 10025:
             *		n*d / (n - f1 + f1*n/N)
             * where f1 is the number of distinct values that occurred
             * exactly once in our sample of n rows (from a total of N),
             * and d is the total number of distinct values in the sample.
             * This is their Duj1 estimator; the other estimators they
             * recommend are considerably more complex, and are numerically
             * very unstable when n is much smaller than N.
             *
             * In this calculation, we consider only non-nulls.  We used to
             * include rows with null values in the n and N counts, but that
             * leads to inaccurate answers in columns with many nulls, and
             * it's intuitively bogus anyway considering the desired result is
             * the number of distinct non-null values.
             *
             * Overwidth values are assumed to have been distinct.
             *----------
             */
            let f1: c_int = ndistinct.wrapping_sub(nmultiple).wrapping_add(toowide_cnt);
            let d: c_int = f1.wrapping_add(nmultiple);
            /* the int difference is converted to double */
            let n: f64 = samplerows.wrapping_sub(null_cnt) as f64;
            let N: f64 = totalrows * (1.0 - (*stats).stanullfrac as f64);
            let mut stadistinct: f64;

            /* N == 0 shouldn't happen, but just in case ... */
            if N > 0.0 {
                stadistinct = (n * d as f64) / ((n - f1 as f64) + f1 as f64 * n / N);
            } else {
                stadistinct = 0.0;
            }

            /* Clamp to sane range in case of roundoff error */
            if stadistinct < d as f64 {
                stadistinct = d as f64;
            }
            if stadistinct > N {
                stadistinct = N;
            }
            /* And round to integer */
            (*stats).stadistinct = floor(stadistinct + 0.5) as float4;
        }

        /*
         * If we estimated the number of distinct values at more than 10% of
         * the total row count (a very arbitrary limit), then assume that
         * stadistinct should scale with the row count rather than be a fixed
         * value.
         */
        if (*stats).stadistinct as f64 > 0.1 * totalrows {
            (*stats).stadistinct = (-((*stats).stadistinct as f64 / totalrows)) as float4;
        }

        /*
         * Decide how many values are worth storing as most-common values. If
         * we are able to generate a complete MCV list (all the values in the
         * sample will fit, and we think these are all the ones in the table),
         * then do so.  Otherwise, store only those values that are
         * significantly more common than the values not in the list.
         *
         * Note: the first of these cases is meant to address columns with
         * small, fixed sets of possible values, such as boolean or enum
         * columns.  If we can *completely* represent the column population by
         * an MCV list that will fit into the stats target, then we should do
         * so and thus provide the planner with complete information.  But if
         * the MCV list is not complete, it's generally worth being more
         * selective, and not just filling it all the way up to the stats
         * target.
         */
        if track_cnt == ndistinct
            && toowide_cnt == 0
            && (*stats).stadistinct > 0.0
            && track_cnt <= num_mcv
        {
            /* Track list includes all values seen, and all will fit */
            num_mcv = track_cnt;
        } else {
            let mcv_counts: *mut c_int;

            /* Incomplete list; decide how many values are worth keeping */
            if num_mcv > track_cnt {
                num_mcv = track_cnt;
            }

            if num_mcv > 0 {
                /* int * size_t is computed in size_t */
                mcv_counts =
                    palloc((num_mcv as Size).wrapping_mul(size_of::<c_int>())) as *mut c_int;
                i = 0;
                while i < num_mcv {
                    *mcv_counts.offset(i as isize) = (*track.offset(i as isize)).count;
                    i += 1;
                }

                /* the float4 fields are converted to the double parameters */
                num_mcv = analyze_mcv_list(
                    mcv_counts,
                    num_mcv,
                    (*stats).stadistinct as f64,
                    (*stats).stanullfrac as f64,
                    samplerows,
                    totalrows,
                );
            }
        }

        /* Generate MCV slot entry */
        if num_mcv > 0 {
            let old_context: MemoryContext;
            let mcv_values: *mut Datum;
            let mcv_freqs: *mut float4;

            /* Must copy the target values into anl_context */
            old_context = MemoryContextSwitchTo((*stats).anl_context);
            /* int * size_t is computed in size_t */
            mcv_values = palloc((num_mcv as Size).wrapping_mul(size_of::<Datum>())) as *mut Datum;
            mcv_freqs = palloc((num_mcv as Size).wrapping_mul(size_of::<float4>())) as *mut float4;
            i = 0;
            while i < num_mcv {
                *mcv_values.offset(i as isize) = datumCopy(
                    (*values.offset((*track.offset(i as isize)).first as isize)).value,
                    (*(*stats).attrtype).typbyval,
                    (*(*stats).attrtype).typlen as c_int,
                );
                *mcv_freqs.offset(i as isize) =
                    ((*track.offset(i as isize)).count as f64 / samplerows as f64) as float4;
                i += 1;
            }
            MemoryContextSwitchTo(old_context);

            (*stats).stakind[slot_idx as usize] = STATISTIC_KIND_MCV as int16;
            (*stats).staop[slot_idx as usize] = (*mystats).eqopr;
            (*stats).stacoll[slot_idx as usize] = (*stats).attrcollid;
            (*stats).stanumbers[slot_idx as usize] = mcv_freqs;
            (*stats).numnumbers[slot_idx as usize] = num_mcv;
            (*stats).stavalues[slot_idx as usize] = mcv_values;
            (*stats).numvalues[slot_idx as usize] = num_mcv;

            /*
             * Accept the defaults for stats->statypid and others. They have
             * been set before we were called (see vacuum.h)
             */
            slot_idx += 1;
        }

        /*
         * Generate a histogram slot entry if there are at least two distinct
         * values not accounted for in the MCV list.  (This ensures the
         * histogram won't collapse to empty or a singleton.)
         */
        num_hist = ndistinct.wrapping_sub(num_mcv);
        if num_hist > num_bins {
            num_hist = num_bins.wrapping_add(1);
        }
        if num_hist >= 2 {
            let old_context: MemoryContext;
            let hist_values: *mut Datum;
            let nvals: c_int;
            let mut pos: c_int;
            let mut posfrac: c_int;
            let delta: c_int;
            let deltafrac: c_int;

            /* Sort the MCV items into position order to speed next loop */
            /* the int count is converted to size_t */
            qsort_interruptible(
                track as *mut c_void,
                num_mcv as usize,
                size_of::<ScalarMCVItem>(),
                Some(compare_mcvs),
                null_mut(),
            );

            /*
             * Collapse out the MCV items from the values[] array.
             *
             * Note we destroy the values[] array here... but we don't need it
             * for anything more.  We do, however, still need values_cnt.
             * nvals will be the number of remaining entries in values[].
             */
            if num_mcv > 0 {
                let mut src: c_int;
                let mut dest: c_int;
                let mut j: c_int;

                dest = 0;
                src = dest;
                j = 0; /* index of next interesting MCV item */
                while src < values_cnt {
                    let ncopy: c_int;

                    if j < num_mcv {
                        let first: c_int = (*track.offset(j as isize)).first;

                        if src >= first {
                            /* advance past this MCV item */
                            src = first.wrapping_add((*track.offset(j as isize)).count);
                            j += 1;
                            continue;
                        }
                        ncopy = first.wrapping_sub(src);
                    } else {
                        ncopy = values_cnt.wrapping_sub(src);
                    }
                    /* int * size_t is computed in size_t */
                    memmove(
                        values.offset(dest as isize) as *mut c_void,
                        values.offset(src as isize) as *const c_void,
                        (ncopy as Size).wrapping_mul(size_of::<ScalarItem>()),
                    );
                    src = src.wrapping_add(ncopy);
                    dest = dest.wrapping_add(ncopy);
                }
                nvals = dest;
            } else {
                nvals = values_cnt;
            }
            Assert!(nvals >= num_hist);

            /* Must copy the target values into anl_context */
            old_context = MemoryContextSwitchTo((*stats).anl_context);
            /* int * size_t is computed in size_t */
            hist_values = palloc((num_hist as Size).wrapping_mul(size_of::<Datum>())) as *mut Datum;

            /*
             * The object of this loop is to copy the first and last values[]
             * entries along with evenly-spaced values in between.  So the
             * i'th value is values[(i * (nvals - 1)) / (num_hist - 1)].  But
             * computing that subscript directly risks integer overflow when
             * the stats target is more than a couple thousand.  Instead we
             * add (nvals - 1) / (num_hist - 1) to pos at each step, tracking
             * the integral and fractional parts of the sum separately.
             */
            /* num_hist >= 2 here, so the divisor is at least 1 */
            delta = nvals.wrapping_sub(1) / num_hist.wrapping_sub(1);
            deltafrac = nvals.wrapping_sub(1) % num_hist.wrapping_sub(1);
            posfrac = 0;
            pos = posfrac;

            i = 0;
            while i < num_hist {
                *hist_values.offset(i as isize) = datumCopy(
                    (*values.offset(pos as isize)).value,
                    (*(*stats).attrtype).typbyval,
                    (*(*stats).attrtype).typlen as c_int,
                );
                pos = pos.wrapping_add(delta);
                posfrac = posfrac.wrapping_add(deltafrac);
                if posfrac >= num_hist.wrapping_sub(1) {
                    /* fractional part exceeds 1, carry to integer part */
                    pos = pos.wrapping_add(1);
                    posfrac = posfrac.wrapping_sub(num_hist.wrapping_sub(1));
                }
                i += 1;
            }

            MemoryContextSwitchTo(old_context);

            (*stats).stakind[slot_idx as usize] = STATISTIC_KIND_HISTOGRAM as int16;
            (*stats).staop[slot_idx as usize] = (*mystats).ltopr;
            (*stats).stacoll[slot_idx as usize] = (*stats).attrcollid;
            (*stats).stavalues[slot_idx as usize] = hist_values;
            (*stats).numvalues[slot_idx as usize] = num_hist;

            /*
             * Accept the defaults for stats->statypid and others. They have
             * been set before we were called (see vacuum.h)
             */
            slot_idx += 1;
        }

        /* Generate a correlation entry if there are multiple values */
        if values_cnt > 1 {
            let old_context: MemoryContext;
            let corrs: *mut float4;
            let corr_xsum: f64;
            let corr_x2sum: f64;

            /* Must copy the target values into anl_context */
            old_context = MemoryContextSwitchTo((*stats).anl_context);
            corrs = palloc_object::<float4>();
            MemoryContextSwitchTo(old_context);

            /*----------
             * Since we know the x and y value sets are both
             *		0, 1, ..., values_cnt-1
             * we have sum(x) = sum(y) =
             *		(values_cnt-1)*values_cnt / 2
             * and sum(x^2) = sum(y^2) =
             *		(values_cnt-1)*values_cnt*(2*values_cnt-1) / 6.
             *----------
             */
            corr_xsum = (values_cnt.wrapping_sub(1) as f64) * (values_cnt as f64) / 2.0;
            corr_x2sum = (values_cnt.wrapping_sub(1) as f64)
                * (values_cnt as f64)
                * (2i32.wrapping_mul(values_cnt).wrapping_sub(1) as f64)
                / 6.0;

            /* And the correlation coefficient reduces to */
            *corrs.offset(0) = ((values_cnt as f64 * corr_xysum - corr_xsum * corr_xsum)
                / (values_cnt as f64 * corr_x2sum - corr_xsum * corr_xsum))
                as float4;

            (*stats).stakind[slot_idx as usize] = STATISTIC_KIND_CORRELATION as int16;
            (*stats).staop[slot_idx as usize] = (*mystats).ltopr;
            (*stats).stacoll[slot_idx as usize] = (*stats).attrcollid;
            (*stats).stanumbers[slot_idx as usize] = corrs;
            (*stats).numnumbers[slot_idx as usize] = 1;
            slot_idx += 1;
        }
    } else if nonnull_cnt > 0 {
        /* We found some non-null values, but they were all too wide */
        Assert!(nonnull_cnt == toowide_cnt);
        (*stats).stats_valid = true;
        /* Do the simple null-frac and width stats */
        (*stats).stanullfrac = (null_cnt as f64 / samplerows as f64) as float4;
        if is_varwidth {
            (*stats).stawidth = double_to_int_as_c(total_width / nonnull_cnt as f64);
        } else {
            (*stats).stawidth = (*(*stats).attrtype).typlen as int32;
        }
        /* Assume all too-wide values are distinct, so it's a unique column */
        (*stats).stadistinct = (-1.0 * (1.0 - (*stats).stanullfrac as f64)) as float4;
    } else if null_cnt > 0 {
        /* We found only nulls; assume the column is entirely null */
        (*stats).stats_valid = true;
        (*stats).stanullfrac = 1.0;
        if is_varwidth {
            (*stats).stawidth = 0; /* "unknown" */
        } else {
            (*stats).stawidth = (*(*stats).attrtype).typlen as int32;
        }
        (*stats).stadistinct = 0.0; /* "unknown" */
    }

    /* We don't need to bother cleaning up any of our temporary palloc's */
}

/*
 * Comparator for sorting ScalarItems
 *
 * Aside from sorting the items, we update the tupnoLink[] array
 * whenever two ScalarItems are found to contain equal datums.  The array
 * is indexed by tupno; for each ScalarItem, it contains the highest
 * tupno that that item's datum has been found to be equal to.  This allows
 * us to avoid additional comparisons in compute_scalar_stats().
 */
unsafe extern "C" fn compare_scalars(
    a: *const c_void,
    b: *const c_void,
    arg: *mut c_void,
) -> c_int {
    let da: Datum = (*(a as *const ScalarItem)).value;
    let ta: c_int = (*(a as *const ScalarItem)).tupno;
    let db: Datum = (*(b as *const ScalarItem)).value;
    let tb: c_int = (*(b as *const ScalarItem)).tupno;
    let cxt: *mut CompareScalarsContext = arg as *mut CompareScalarsContext;
    let compare: c_int;

    compare = ApplySortComparator(da, false, db, false, (*cxt).ssup);
    if compare != 0 {
        return compare;
    }

    /*
     * The two datums are equal, so update cxt->tupnoLink[].
     */
    if *(*cxt).tupnoLink.offset(ta as isize) < tb {
        *(*cxt).tupnoLink.offset(ta as isize) = tb;
    }
    if *(*cxt).tupnoLink.offset(tb as isize) < ta {
        *(*cxt).tupnoLink.offset(tb as isize) = ta;
    }

    /*
     * For equal datums, sort by tupno
     */
    ta.wrapping_sub(tb)
}

/*
 * Comparator for sorting ScalarMCVItems by position
 */
#[allow(unused_variables)]
unsafe extern "C" fn compare_mcvs(a: *const c_void, b: *const c_void, arg: *mut c_void) -> c_int {
    let da: c_int = (*(a as *const ScalarMCVItem)).first;
    let db: c_int = (*(b as *const ScalarMCVItem)).first;

    da.wrapping_sub(db)
}

/*
 * Analyze the list of common values in the sample and decide how many are
 * worth storing in the table's MCV list.
 *
 * mcv_counts is assumed to be a list of the counts of the most common values
 * seen in the sample, starting with the most common.  The return value is the
 * number that are significantly more common than the values not in the list,
 * and which are therefore deemed worth storing in the table's MCV list.
 */
#[allow(clippy::manual_clamp)] /* the C's two tests; clamp() differs for NaN */
unsafe fn analyze_mcv_list(
    mcv_counts: *mut c_int,
    mut num_mcv: c_int,
    stadistinct: f64,
    stanullfrac: f64,
    samplerows: c_int,
    totalrows: f64,
) -> c_int {
    let mut ndistinct_table: f64;
    let mut sumcount: f64;
    let mut i: c_int;

    /*
     * If the entire table was sampled, keep the whole list.  This also
     * protects us against division by zero in the code below.
     */
    if samplerows as f64 == totalrows || totalrows <= 1.0 {
        return num_mcv;
    }

    /* Re-extract the estimated number of distinct nonnull values in table */
    ndistinct_table = stadistinct;
    if ndistinct_table < 0.0 {
        ndistinct_table = -ndistinct_table * totalrows;
    }

    /*
     * Exclude the least common values from the MCV list, if they are not
     * significantly more common than the estimated selectivity they would
     * have if they weren't in the list.  All non-MCV values are assumed to be
     * equally common, after taking into account the frequencies of all the
     * values in the MCV list and the number of nulls (c.f. eqsel()).
     *
     * Here sumcount tracks the total count of all but the last (least common)
     * value in the MCV list, allowing us to determine the effect of excluding
     * that value from the list.
     *
     * Note that we deliberately do this by removing values from the full
     * list, rather than starting with an empty list and adding values,
     * because the latter approach can fail to add any values if all the most
     * common values have around the same frequency and make up the majority
     * of the table, so that the overall average frequency of all values is
     * roughly the same as that of the common values.  This would lead to any
     * uncommon values being significantly overestimated.
     */
    sumcount = 0.0;
    i = 0;
    while i < num_mcv - 1 {
        sumcount += *mcv_counts.offset(i as isize) as f64;
        i += 1;
    }

    while num_mcv > 0 {
        let mut selec: f64;
        let otherdistinct: f64;
        let N: f64;
        let n: f64;
        let K: f64;
        let variance: f64;
        let stddev: f64;

        /*
         * Estimated selectivity the least common value would have if it
         * wasn't in the MCV list (c.f. eqsel()).
         */
        selec = 1.0 - sumcount / samplerows as f64 - stanullfrac;
        if selec < 0.0 {
            selec = 0.0;
        }
        if selec > 1.0 {
            selec = 1.0;
        }
        otherdistinct = ndistinct_table - (num_mcv - 1) as f64;
        if otherdistinct > 1.0 {
            selec /= otherdistinct;
        }

        /*
         * If the value is kept in the MCV list, its population frequency is
         * assumed to equal its sample frequency.  We use the lower end of a
         * textbook continuity-corrected Wald-type confidence interval to
         * determine if that is significantly more common than the non-MCV
         * frequency --- specifically we assume the population frequency is
         * highly likely to be within around 2 standard errors of the sample
         * frequency, which equates to an interval of 2 standard deviations
         * either side of the sample count, plus an additional 0.5 for the
         * continuity correction.  Since we are sampling without replacement,
         * this is a hypergeometric distribution.
         *
         * XXX: Empirically, this approach seems to work quite well, but it
         * may be worth considering more advanced techniques for estimating
         * the confidence interval of the hypergeometric distribution.
         */
        N = totalrows;
        n = samplerows as f64;
        K = N * *mcv_counts.offset((num_mcv - 1) as isize) as f64 / n;
        variance = n * K * (N - K) * (N - n) / (N * N * (N - 1.0));
        stddev = sqrt(variance);

        if *mcv_counts.offset((num_mcv - 1) as isize) as f64
            > selec * samplerows as f64 + 2.0 * stddev + 0.5
        {
            /*
             * The value is significantly more common than the non-MCV
             * selectivity would suggest.  Keep it, and all the other more
             * common values in the list.
             */
            break;
        } else {
            /* Discard this value and consider the next least common value */
            num_mcv -= 1;
            if num_mcv == 0 {
                break;
            }
            sumcount -= *mcv_counts.offset((num_mcv - 1) as isize) as f64;
        }
    }
    num_mcv
}
