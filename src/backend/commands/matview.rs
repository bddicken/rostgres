/*-------------------------------------------------------------------------
 *
 * matview.rs
 *	  materialized view support
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/matview.rs
 *
 * Ported from matview.c.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(SetMatViewPopulatedState(_, _));
pg_check_decl!(ExecRefreshMatView(_, _, _));
pg_check_decl!(RefreshMatViewByOid(_, _, _, _, _, _));
pg_check_decl!(CreateTransientRelDestReceiver(_));
pg_check_decl!(MatViewIncrementalMaintenanceIsEnabled());

#[repr(C)]
struct DR_transientrel {
    pub_: DestReceiver, /* publicly-known function pointers */
    transientoid: Oid,  /* OID of new heap into which to store */
    /* These fields are filled by transientrel_startup: */
    transientrel: Relation,   /* relation to write to */
    output_cid: CommandId,    /* cmin to insert in output tuples */
    ti_options: uint32,       /* table_tuple_insert performance options */
    bistate: BulkInsertState, /* bulk insert state */
}

/* Layout as the C compiler gives it (sizeof/offsetof against the 19.0 headers). */
const _: () = assert!(size_of::<DR_transientrel>() == 72);
const _: () = assert!(offset_of!(DR_transientrel, pub_) == 0);
const _: () = assert!(offset_of!(DR_transientrel, transientoid) == 40);
const _: () = assert!(offset_of!(DR_transientrel, transientrel) == 48);
const _: () = assert!(offset_of!(DR_transientrel, output_cid) == 56);
const _: () = assert!(offset_of!(DR_transientrel, ti_options) == 60);
const _: () = assert!(offset_of!(DR_transientrel, bistate) == 64);

static mut matview_maintenance_depth: c_int = 0;

/*
 * SetMatViewPopulatedState
 *		Mark a materialized view as populated, or not.
 *
 * NOTE: caller must be holding an appropriate lock on the relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetMatViewPopulatedState(relation: Relation, newstate: bool) {
    pg_func!(SetMatViewPopulatedState);
    let pgrel: Relation;
    let tuple: HeapTuple;

    Assert!((*(*relation).rd_rel).relkind == RELKIND_MATVIEW as c_char);

    /*
     * Update relation's pg_class entry.  Crucial side-effect: other backends
     * (and this one too!) are sent SI message to make them rebuild relcache
     * entries.
     */
    pgrel = table_open(RelationRelationId as Oid, RowExclusiveLock as LOCKMODE);
    tuple = SearchSysCacheCopy1(RELOID, ObjectIdGetDatum(RelationGetRelid(relation)));
    if !HeapTupleIsValid(tuple) {
        elog!(
            ERROR,
            "cache lookup failed for relation %u",
            RelationGetRelid(relation)
        );
    }

    (*(GETSTRUCT(tuple) as Form_pg_class)).relispopulated = newstate;

    CatalogTupleUpdate(pgrel, &raw const (*tuple).t_self, tuple);

    heap_freetuple(tuple);
    table_close(pgrel, RowExclusiveLock as LOCKMODE);

    /*
     * Advance command counter to make the updated pg_class row locally
     * visible.
     */
    CommandCounterIncrement();
}

/*
 * ExecRefreshMatView -- execute a REFRESH MATERIALIZED VIEW command
 *
 * If WITH NO DATA was specified, this is effectively like a TRUNCATE;
 * otherwise it is like a TRUNCATE followed by an INSERT using the SELECT
 * statement associated with the materialized view.  The statement node's
 * skipData field shows whether the clause was used.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecRefreshMatView(
    stmt: *mut RefreshMatViewStmt,
    queryString: *const c_char,
    qc: *mut QueryCompletion,
) -> ObjectAddress {
    let matviewOid: Oid;
    let lockmode: LOCKMODE;

    /* Determine strength of lock needed. */
    lockmode = if (*stmt).concurrent {
        ExclusiveLock as LOCKMODE
    } else {
        AccessExclusiveLock as LOCKMODE
    };

    /*
     * Get a lock until end of transaction.
     */
    matviewOid = RangeVarGetRelidExtended(
        (*stmt).relation,
        lockmode,
        0,
        Some(RangeVarCallbackMaintainsTable),
        null_mut(),
    );

    RefreshMatViewByOid(
        matviewOid,
        false,
        (*stmt).skipData,
        (*stmt).concurrent,
        queryString,
        qc,
    )
}

/*
 * RefreshMatViewByOid -- refresh materialized view by OID
 *
 * This refreshes the materialized view by creating a new table and swapping
 * the relfilenumbers of the new table and the old materialized view, so the OID
 * of the original materialized view is preserved. Thus we do not lose GRANT
 * nor references to this materialized view.
 *
 * If skipData is true, this is effectively like a TRUNCATE; otherwise it is
 * like a TRUNCATE followed by an INSERT using the SELECT statement associated
 * with the materialized view.
 *
 * Indexes are rebuilt too, via REINDEX. Since we are effectively bulk-loading
 * the new heap, it's better to create the indexes afterwards than to fill them
 * incrementally while we load.
 *
 * The matview's "populated" state is changed based on whether the contents
 * reflect the result set of the materialized view's query.
 *
 * This is also used to populate the materialized view created by CREATE
 * MATERIALIZED VIEW command.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RefreshMatViewByOid(
    matviewOid: Oid,
    is_create: bool,
    skipData: bool,
    concurrent: bool,
    queryString: *const c_char,
    qc: *mut QueryCompletion,
) -> ObjectAddress {
    pg_func!(RefreshMatViewByOid);
    let matviewRel: Relation;
    let rule: *mut RewriteRule;
    let actions: *mut List;
    let dataQuery: *mut Query;
    let tableSpace: Oid;
    let relowner: Oid;
    let OIDNewHeap: Oid;
    let mut processed: uint64 = 0;
    let relpersistence: c_char;
    /* uninitialized in the C; GetUserIdAndSecContext() sets both */
    let mut save_userid: Oid = InvalidOid;
    let mut save_sec_context: c_int = 0;
    let save_nestlevel: c_int;
    let mut address = MaybeUninit::<ObjectAddress>::uninit();

    matviewRel = table_open(matviewOid, NoLock as LOCKMODE);
    relowner = (*(*matviewRel).rd_rel).relowner;

    /*
     * Switch to the owner's userid, so that any functions are run as that
     * user.  Also lock down security-restricted operations and arrange to
     * make GUC variable changes local to this command.
     */
    GetUserIdAndSecContext(&raw mut save_userid, &raw mut save_sec_context);
    SetUserIdAndSecContext(relowner, save_sec_context | SECURITY_RESTRICTED_OPERATION);
    save_nestlevel = NewGUCNestLevel();
    RestrictSearchPath();

    /* Make sure it is a materialized view. */
    if (*(*matviewRel).rd_rel).relkind != RELKIND_MATVIEW as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "\"%s\" is not a materialized view",
                RelationGetRelationName(matviewRel)
            )
        );
    }

    /* Check that CONCURRENTLY is not specified if not populated. */
    if concurrent && !RelationIsPopulated(matviewRel) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("CONCURRENTLY cannot be used when the materialized view is not populated")
        );
    }

    /* Check that conflicting options have not been specified. */
    if concurrent && skipData {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!(
                "%s options %s and %s cannot be used together",
                c"REFRESH".as_ptr(),
                c"CONCURRENTLY".as_ptr(),
                c"WITH NO DATA".as_ptr()
            )
        );
    }

    /*
     * Check that everything is correct for a refresh. Problems at this point
     * are internal errors, so elog is sufficient.
     */
    if !(*(*matviewRel).rd_rel).relhasrules || (*(*matviewRel).rd_rules).numLocks < 1 {
        elog!(
            ERROR,
            "materialized view \"%s\" is missing rewrite information",
            RelationGetRelationName(matviewRel)
        );
    }

    if (*(*matviewRel).rd_rules).numLocks > 1 {
        elog!(
            ERROR,
            "materialized view \"%s\" has too many rules",
            RelationGetRelationName(matviewRel)
        );
    }

    rule = *(*(*matviewRel).rd_rules).rules;
    if (*rule).event != CMD_SELECT || !(*rule).isInstead {
        elog!(
            ERROR,
            "the rule for materialized view \"%s\" is not a SELECT INSTEAD OF rule",
            RelationGetRelationName(matviewRel)
        );
    }

    actions = (*rule).actions;
    if list_length(actions) != 1 {
        elog!(
            ERROR,
            "the rule for materialized view \"%s\" is not a single action",
            RelationGetRelationName(matviewRel)
        );
    }

    /*
     * Check that there is a unique index with no WHERE clause on one or more
     * columns of the materialized view if CONCURRENTLY is specified.
     */
    if concurrent {
        let indexoidlist: *mut List = RelationGetIndexList(matviewRel);
        let mut indexoidscan: *mut ListCell;
        let mut hasUniqueIndex: bool = false;

        Assert!(!is_create);

        foreach!(indexoidscan, indexoidlist, {
            let indexoid: Oid = lfirst_oid(indexoidscan);
            let indexRel: Relation;

            indexRel = index_open(indexoid, AccessShareLock as LOCKMODE);
            hasUniqueIndex = is_usable_unique_index(indexRel);
            index_close(indexRel, AccessShareLock as LOCKMODE);
            if hasUniqueIndex {
                break;
            }
        });

        list_free(indexoidlist);

        if !hasUniqueIndex {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "cannot refresh materialized view \"%s\" concurrently",
                    quote_qualified_identifier(
                        get_namespace_name(RelationGetNamespace(matviewRel)),
                        RelationGetRelationName(matviewRel)
                    )
                ),
                errhint!(
                    "Create a unique index with no WHERE clause on one or more columns of the materialized view."
                )
            );
        }
    }

    /*
     * The stored query was rewritten at the time of the MV definition, but
     * has not been scribbled on by the planner.
     */
    dataQuery = linitial_node::<Query>(T_Query, actions);

    /*
     * Check for active uses of the relation in the current transaction, such
     * as open scans.
     *
     * NB: We count on this to protect us against problems with refreshing the
     * data using TABLE_INSERT_FROZEN.
     */
    CheckTableNotInUse(
        matviewRel,
        if is_create {
            c"CREATE MATERIALIZED VIEW".as_ptr()
        } else {
            c"REFRESH MATERIALIZED VIEW".as_ptr()
        },
    );

    /*
     * Tentatively mark the matview as populated or not (this will roll back
     * if we fail later).
     */
    SetMatViewPopulatedState(matviewRel, !skipData);

    /* Concurrent refresh builds new data in temp tablespace, and does diff. */
    if concurrent {
        tableSpace = GetDefaultTablespace(RELPERSISTENCE_TEMP as c_char, false);
        relpersistence = RELPERSISTENCE_TEMP as c_char;
    } else {
        tableSpace = (*(*matviewRel).rd_rel).reltablespace;
        relpersistence = (*(*matviewRel).rd_rel).relpersistence;
    }

    /*
     * Create the transient table that will receive the regenerated data. Lock
     * it against access by any other process until commit (by which time it
     * will be gone).
     */
    OIDNewHeap = make_new_heap(
        matviewOid,
        tableSpace,
        (*(*matviewRel).rd_rel).relam,
        relpersistence,
        ExclusiveLock as LOCKMODE,
    );
    Assert!(CheckRelationOidLockedByMe(
        OIDNewHeap,
        AccessExclusiveLock as LOCKMODE,
        false
    ));

    /* Generate the data, if wanted. */
    if !skipData {
        let dest: *mut DestReceiver;

        dest = CreateTransientRelDestReceiver(OIDNewHeap);
        processed = refresh_matview_datafill(dest, dataQuery, queryString, is_create);
    }

    /* Make the matview match the newly generated data. */
    if concurrent {
        let old_depth: c_int = matview_maintenance_depth;

        let mut pg_try = PG_TRY(|| {
            refresh_by_match_merge(matviewOid, OIDNewHeap, relowner, save_sec_context);
        });
        if PG_CATCH(&mut pg_try) {
            matview_maintenance_depth = old_depth;
            PG_RE_THROW();
        }
        PG_END_TRY(pg_try);
        Assert!(matview_maintenance_depth == old_depth);
    } else {
        refresh_by_heap_swap(matviewOid, OIDNewHeap, relpersistence);

        /*
         * Inform cumulative stats system about our activity: basically, we
         * truncated the matview and inserted some new data.  (The concurrent
         * code path above doesn't need to worry about this because the
         * inserts and deletes it issues get counted by lower-level code.)
         */
        pgstat_count_truncate(matviewRel);
        if !skipData {
            pgstat_count_heap_insert(matviewRel, processed as PgStat_Counter);
        }
    }

    table_close(matviewRel, NoLock as LOCKMODE);

    /* Roll back any GUC changes */
    AtEOXact_GUC(false, save_nestlevel);

    /* Restore userid and security context */
    SetUserIdAndSecContext(save_userid, save_sec_context);

    ObjectAddressSet(address.as_mut_ptr(), RelationRelationId as Oid, matviewOid);

    /*
     * Save the rowcount so that pg_stat_statements can track the total number
     * of rows processed by REFRESH MATERIALIZED VIEW command. Note that we
     * still don't display the rowcount in the command completion tag output,
     * i.e., the display_rowcount flag of CMDTAG_REFRESH_MATERIALIZED_VIEW
     * command tag is left false in cmdtaglist.h. Otherwise, the change of
     * completion tag output might break applications using it.
     *
     * When called from CREATE MATERIALIZED VIEW command, the rowcount is
     * displayed with the command tag CMDTAG_SELECT.
     */
    if !qc.is_null() {
        SetQueryCompletion(
            qc,
            if is_create {
                CMDTAG_SELECT
            } else {
                CMDTAG_REFRESH_MATERIALIZED_VIEW
            },
            processed,
        );
    }

    address.assume_init()
}

/*
 * refresh_matview_datafill
 *
 * Execute the given query, sending result rows to "dest" (which will
 * insert them into the target matview).
 *
 * Returns number of rows inserted.
 */
unsafe fn refresh_matview_datafill(
    dest: *mut DestReceiver,
    mut query: *mut Query,
    queryString: *const c_char,
    is_create: bool,
) -> uint64 {
    pg_func!(refresh_matview_datafill);
    let rewritten: *mut List;
    let plan: *mut PlannedStmt;
    let queryDesc: *mut QueryDesc;
    let copied_query: *mut Query;
    let processed: uint64;

    /* Lock and rewrite, using a copy to preserve the original query. */
    copied_query = copyObject(query);
    AcquireRewriteLocks(copied_query, true, false);
    rewritten = QueryRewrite(copied_query);

    /* SELECT should never rewrite to more or less than one SELECT query */
    if list_length(rewritten) != 1 {
        elog!(
            ERROR,
            "unexpected rewrite result for %s",
            if is_create {
                c"CREATE MATERIALIZED VIEW ".as_ptr()
            } else {
                c"REFRESH MATERIALIZED VIEW".as_ptr()
            }
        );
    }
    query = *linitial(rewritten) as *mut Query;

    /* Check for user-requested abort. */
    CHECK_FOR_INTERRUPTS();

    /* Plan the query which will generate data for the refresh. */
    plan = pg_plan_query(
        query,
        queryString,
        CURSOR_OPT_PARALLEL_OK,
        null_mut(),
        null_mut(),
    );

    /*
     * Use a snapshot with an updated command ID to ensure this query sees
     * results of any previously executed queries.  (This could only matter if
     * the planner executed an allegedly-stable function that changed the
     * database contents, but let's do it anyway to be safe.)
     */
    PushCopiedSnapshot(GetActiveSnapshot());
    UpdateActiveSnapshotCommandId();

    /* Create a QueryDesc, redirecting output to our tuple receiver */
    queryDesc = CreateQueryDesc(
        plan,
        queryString,
        GetActiveSnapshot(),
        InvalidSnapshot,
        dest,
        null_mut(),
        null_mut(),
        0,
    );

    /* call ExecutorStart to prepare the plan for execution */
    ExecutorStart(queryDesc, 0);

    /* run the plan */
    ExecutorRun(queryDesc, ForwardScanDirection, 0);

    processed = (*(*queryDesc).estate).es_processed;

    /* and clean up */
    ExecutorFinish(queryDesc);
    ExecutorEnd(queryDesc);

    FreeQueryDesc(queryDesc);

    PopActiveSnapshot();

    processed
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateTransientRelDestReceiver(transientoid: Oid) -> *mut DestReceiver {
    let self_: *mut DR_transientrel = palloc0_object::<DR_transientrel>();

    (*self_).pub_.receiveSlot = Some(transientrel_receive);
    (*self_).pub_.rStartup = Some(transientrel_startup);
    (*self_).pub_.rShutdown = Some(transientrel_shutdown);
    (*self_).pub_.rDestroy = Some(transientrel_destroy);
    (*self_).pub_.mydest = DestTransientRel;
    (*self_).transientoid = transientoid;

    self_ as *mut DestReceiver
}

/*
 * transientrel_startup --- executor startup
 */
#[allow(unused_variables)]
unsafe extern "C" fn transientrel_startup(
    self_: *mut DestReceiver,
    operation: c_int,
    typeinfo: TupleDesc,
) {
    let myState: *mut DR_transientrel = self_ as *mut DR_transientrel;
    let transientrel: Relation;

    transientrel = table_open((*myState).transientoid, NoLock as LOCKMODE);

    /*
     * Fill private fields of myState for use by later routines
     */
    (*myState).transientrel = transientrel;
    (*myState).output_cid = GetCurrentCommandId(true);
    (*myState).ti_options = (TABLE_INSERT_SKIP_FSM | TABLE_INSERT_FROZEN) as uint32;
    (*myState).bistate = GetBulkInsertState();

    /*
     * Valid smgr_targblock implies something already wrote to the relation.
     * This may be harmless, but this function hasn't planned for it.
     */
    Assert!(RelationGetTargetBlock(transientrel) == InvalidBlockNumber);
}

/*
 * transientrel_receive --- receive one tuple
 */
unsafe extern "C" fn transientrel_receive(
    slot: *mut TupleTableSlot,
    self_: *mut DestReceiver,
) -> bool {
    let myState: *mut DR_transientrel = self_ as *mut DR_transientrel;

    /*
     * Note that the input slot might not be of the type of the target
     * relation. That's supported by table_tuple_insert(), but slightly less
     * efficient than inserting with the right slot - but the alternative
     * would be to copy into a slot of the right type, which would not be
     * cheap either. This also doesn't allow accessing per-AM data (say a
     * tuple's xmin), but since we don't do that here...
     */

    table_tuple_insert(
        (*myState).transientrel,
        slot,
        (*myState).output_cid,
        (*myState).ti_options,
        (*myState).bistate,
    );

    /* We know this is a newly created relation, so there are no indexes */

    true
}

/*
 * transientrel_shutdown --- executor end
 */
unsafe extern "C" fn transientrel_shutdown(self_: *mut DestReceiver) {
    let myState: *mut DR_transientrel = self_ as *mut DR_transientrel;

    FreeBulkInsertState((*myState).bistate);

    table_finish_bulk_insert((*myState).transientrel, (*myState).ti_options);

    /* close transientrel, but keep lock until commit */
    table_close((*myState).transientrel, NoLock as LOCKMODE);
    (*myState).transientrel = null_mut();
}

/*
 * transientrel_destroy --- release DestReceiver object
 */
unsafe extern "C" fn transientrel_destroy(self_: *mut DestReceiver) {
    pfree(self_ as *mut c_void);
}

/*
 * refresh_by_match_merge
 *
 * Refresh a materialized view with transactional semantics, while allowing
 * concurrent reads.
 *
 * This is called after a new version of the data has been created in a
 * temporary table.  It performs a full outer join against the old version of
 * the data, producing "diff" results.  This join cannot work if there are any
 * duplicated rows in either the old or new versions, in the sense that every
 * column would compare as equal between the two rows.  It does work correctly
 * in the face of rows which have at least one NULL value, with all non-NULL
 * columns equal.  The behavior of NULLs on equality tests and on UNIQUE
 * indexes turns out to be quite convenient here; the tests we need to make
 * are consistent with default behavior.  If there is at least one UNIQUE
 * index on the materialized view, we have exactly the guarantee we need.
 *
 * The temporary table used to hold the diff results contains just the TID of
 * the old record (if matched) and the ROW from the new table as a single
 * column of complex record type (if matched).
 *
 * Once we have the diff table, we perform set-based DELETE and INSERT
 * operations against the materialized view, and discard both temporary
 * tables.
 *
 * Everything from the generation of the new data to applying the differences
 * takes place under cover of an ExclusiveLock, since it seems as though we
 * would want to prohibit not only concurrent REFRESH operations, but also
 * incremental maintenance.  It also doesn't seem reasonable or safe to allow
 * SELECT FOR UPDATE or SELECT FOR SHARE on rows being updated or deleted by
 * this command.
 */
unsafe fn refresh_by_match_merge(
    matviewOid: Oid,
    tempOid: Oid,
    relowner: Oid,
    save_sec_context: c_int,
) {
    pg_func!(refresh_by_match_merge);
    let mut querybuf = MaybeUninit::<StringInfoData>::uninit();
    let matviewRel: Relation;
    let tempRel: Relation;
    let matviewname: *mut c_char;
    let tempname: *mut c_char;
    let diffname: *mut c_char;
    let temprelname: *mut c_char;
    let diffrelname: *mut c_char;
    let nsp: *mut c_char;
    let tupdesc: TupleDesc;
    let mut foundUniqueIndex: bool;
    let indexoidlist: *mut List;
    let mut indexoidscan: *mut ListCell;
    let relnatts: int16;
    let opUsedForQual: *mut Oid;

    initStringInfo(querybuf.as_mut_ptr());
    matviewRel = table_open(matviewOid, NoLock as LOCKMODE);
    matviewname = quote_qualified_identifier(
        get_namespace_name(RelationGetNamespace(matviewRel)),
        RelationGetRelationName(matviewRel),
    );
    tempRel = table_open(tempOid, NoLock as LOCKMODE);

    /*
     * Build qualified names of the temporary table and the diff table.  The
     * only difference between them is the "_2" suffix on the diff table name.
     */
    nsp = get_namespace_name(RelationGetNamespace(tempRel));
    temprelname = RelationGetRelationName(tempRel);
    diffrelname = psprintf!("%s_2", temprelname);

    tempname = quote_qualified_identifier(nsp, temprelname);
    diffname = quote_qualified_identifier(nsp, diffrelname);

    relnatts = RelationGetNumberOfAttributes(matviewRel);

    /* Open SPI context. */
    SPI_connect();

    /* Analyze the temp table with the new contents. */
    appendStringInfo!(querybuf.as_mut_ptr(), "ANALYZE %s", tempname);
    if SPI_exec((*querybuf.as_ptr()).data, 0) != SPI_OK_UTILITY {
        elog!(ERROR, "SPI_exec failed: %s", (*querybuf.as_ptr()).data);
    }

    /*
     * We need to ensure that there are not duplicate rows without NULLs in
     * the new data set before we can count on the "diff" results.  Check for
     * that in a way that allows showing the first duplicated row found.  Even
     * after we pass this test, a unique index on the materialized view may
     * find a duplicate key problem.
     *
     * Note: here and below, we use "tablename.*::tablerowtype" as a hack to
     * keep ".*" from being expanded into multiple columns in a SELECT list.
     * Compare ruleutils.c's get_variable().
     */
    resetStringInfo(querybuf.as_mut_ptr());
    appendStringInfo!(
        querybuf.as_mut_ptr(),
        "SELECT newdata.*::%s FROM %s newdata \
         WHERE newdata.* IS NOT NULL AND EXISTS \
         (SELECT 1 FROM %s newdata2 WHERE newdata2.* IS NOT NULL \
         AND newdata2.* OPERATOR(pg_catalog.*=) newdata.* \
         AND newdata2.ctid OPERATOR(pg_catalog.<>) \
         newdata.ctid)",
        tempname,
        tempname,
        tempname
    );
    if SPI_execute((*querybuf.as_ptr()).data, false, 1) != SPI_OK_SELECT {
        elog!(ERROR, "SPI_exec failed: %s", (*querybuf.as_ptr()).data);
    }
    if SPI_processed > 0 {
        /*
         * Note that this ereport() is returning data to the user.  Generally,
         * we would want to make sure that the user has been granted access to
         * this data.  However, REFRESH MAT VIEW is only able to be run by the
         * owner of the mat view (or a superuser) and therefore there is no
         * need to check for access to data in the mat view.
         */
        ereport!(
            ERROR,
            errcode(ERRCODE_CARDINALITY_VIOLATION),
            errmsg!(
                "new data for materialized view \"%s\" contains duplicate rows without any null columns",
                RelationGetRelationName(matviewRel)
            ),
            errdetail!(
                "Row: %s",
                SPI_getvalue(*(*SPI_tuptable).vals, (*SPI_tuptable).tupdesc, 1)
            )
        );
    }

    /*
     * Create the temporary "diff" table.
     *
     * Temporarily switch out of the SECURITY_RESTRICTED_OPERATION context,
     * because you cannot create temp tables in SRO context.  For extra
     * paranoia, add the composite type column only after switching back to
     * SRO context.
     */
    SetUserIdAndSecContext(relowner, save_sec_context | SECURITY_LOCAL_USERID_CHANGE);
    resetStringInfo(querybuf.as_mut_ptr());
    appendStringInfo!(
        querybuf.as_mut_ptr(),
        "CREATE TEMP TABLE %s (tid pg_catalog.tid)",
        diffname
    );
    if SPI_exec((*querybuf.as_ptr()).data, 0) != SPI_OK_UTILITY {
        elog!(ERROR, "SPI_exec failed: %s", (*querybuf.as_ptr()).data);
    }
    SetUserIdAndSecContext(relowner, save_sec_context | SECURITY_RESTRICTED_OPERATION);
    resetStringInfo(querybuf.as_mut_ptr());
    appendStringInfo!(
        querybuf.as_mut_ptr(),
        "ALTER TABLE %s ADD COLUMN newdata %s",
        diffname,
        tempname
    );
    if SPI_exec((*querybuf.as_ptr()).data, 0) != SPI_OK_UTILITY {
        elog!(ERROR, "SPI_exec failed: %s", (*querybuf.as_ptr()).data);
    }

    /* Start building the query for populating the diff table. */
    resetStringInfo(querybuf.as_mut_ptr());
    appendStringInfo!(
        querybuf.as_mut_ptr(),
        "INSERT INTO %s \
         SELECT mv.ctid AS tid, newdata.*::%s AS newdata \
         FROM %s mv FULL JOIN %s newdata ON (",
        diffname,
        tempname,
        matviewname,
        tempname
    );

    /*
     * Get the list of index OIDs for the table from the relcache, and look up
     * each one in the pg_index syscache.  We will test for equality on all
     * columns present in all unique indexes which only reference columns and
     * include all rows.
     */
    tupdesc = (*matviewRel).rd_att;
    opUsedForQual = palloc0_array::<Oid>(relnatts as Size);
    foundUniqueIndex = false;

    indexoidlist = RelationGetIndexList(matviewRel);

    foreach!(indexoidscan, indexoidlist, {
        let indexoid: Oid = lfirst_oid(indexoidscan);
        let indexRel: Relation;

        indexRel = index_open(indexoid, RowExclusiveLock as LOCKMODE);
        if is_usable_unique_index(indexRel) {
            let indexStruct: Form_pg_index = (*indexRel).rd_index;
            let indnkeyatts: c_int = (*indexStruct).indnkeyatts as c_int;
            let indclass: *mut oidvector;
            let indclassDatum: Datum;
            let mut i: c_int;

            /* Must get indclass the hard way. */
            indclassDatum = SysCacheGetAttrNotNull(
                INDEXRELID,
                (*indexRel).rd_indextuple,
                Anum_pg_index_indclass as AttrNumber,
            );
            indclass = DatumGetPointer(indclassDatum) as *mut oidvector;

            /* Add quals for all columns from this index. */
            i = 0;
            while i < indnkeyatts {
                let attnum: c_int = *(&raw const (*indexStruct).indkey.values)
                    .cast::<int16>()
                    .offset(i as isize) as c_int;
                let opclass: Oid = *(&raw const (*indclass).values)
                    .cast::<Oid>()
                    .offset(i as isize);
                let attr: Form_pg_attribute = TupleDescAttr(tupdesc, attnum.wrapping_sub(1));
                let attrtype: Oid = (*attr).atttypid;
                let cla_ht: HeapTuple;
                let cla_tup: Form_pg_opclass;
                let opfamily: Oid;
                let opcintype: Oid;
                let op: Oid;
                let leftop: *const c_char;
                let rightop: *const c_char;

                /*
                 * Identify the equality operator associated with this index
                 * column.  First we need to look up the column's opclass.
                 */
                cla_ht = SearchSysCache1(CLAOID, ObjectIdGetDatum(opclass));
                if !HeapTupleIsValid(cla_ht) {
                    elog!(ERROR, "cache lookup failed for opclass %u", opclass);
                }
                cla_tup = GETSTRUCT(cla_ht) as Form_pg_opclass;
                opfamily = (*cla_tup).opcfamily;
                opcintype = (*cla_tup).opcintype;
                ReleaseSysCache(cla_ht);

                op = get_opfamily_member_for_cmptype(opfamily, opcintype, opcintype, COMPARE_EQ);
                if !OidIsValid(op) {
                    elog!(
                        ERROR,
                        "missing equality operator for (%u,%u) in opfamily %u",
                        opcintype,
                        opcintype,
                        opfamily
                    );
                }

                /*
                 * If we find the same column with the same equality semantics
                 * in more than one index, we only need to emit the equality
                 * clause once.
                 *
                 * Since we only remember the last equality operator, this
                 * code could be fooled into emitting duplicate clauses given
                 * multiple indexes with several different opclasses ... but
                 * that's so unlikely it doesn't seem worth spending extra
                 * code to avoid.
                 */
                if *opUsedForQual.offset(attnum.wrapping_sub(1) as isize) == op {
                    i += 1;
                    continue;
                }
                *opUsedForQual.offset(attnum.wrapping_sub(1) as isize) = op;

                /*
                 * Actually add the qual, ANDed with any others.
                 */
                if foundUniqueIndex {
                    appendStringInfoString(querybuf.as_mut_ptr(), c" AND ".as_ptr());
                }

                leftop = quote_qualified_identifier(
                    c"newdata".as_ptr(),
                    NameStr(&raw const (*attr).attname),
                );
                rightop =
                    quote_qualified_identifier(c"mv".as_ptr(), NameStr(&raw const (*attr).attname));

                generate_operator_clause(
                    querybuf.as_mut_ptr(),
                    leftop,
                    attrtype,
                    op,
                    rightop,
                    attrtype,
                );

                foundUniqueIndex = true;
                i += 1;
            }
        }

        /* Keep the locks, since we're about to run DML which needs them. */
        index_close(indexRel, NoLock as LOCKMODE);
    });

    list_free(indexoidlist);

    /*
     * There must be at least one usable unique index on the matview.
     *
     * ExecRefreshMatView() checks that after taking the exclusive lock on the
     * matview. So at least one unique index is guaranteed to exist here
     * because the lock is still being held.  (One known exception is if a
     * function called as part of refreshing the matview drops the index.
     * That's a pretty silly thing to do.)
     */
    if !foundUniqueIndex {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "could not find suitable unique index on materialized view \"%s\"",
                RelationGetRelationName(matviewRel)
            )
        );
    }

    appendStringInfoString(
        querybuf.as_mut_ptr(),
        c" AND newdata.* OPERATOR(pg_catalog.*=) mv.*) \
          WHERE newdata.* IS NULL OR mv.* IS NULL \
          ORDER BY tid"
            .as_ptr(),
    );

    /* Populate the temporary "diff" table. */
    if SPI_exec((*querybuf.as_ptr()).data, 0) != SPI_OK_INSERT {
        elog!(ERROR, "SPI_exec failed: %s", (*querybuf.as_ptr()).data);
    }

    /*
     * We have no further use for data from the "full-data" temp table, but we
     * must keep it around because its type is referenced from the diff table.
     */

    /* Analyze the diff table. */
    resetStringInfo(querybuf.as_mut_ptr());
    appendStringInfo!(querybuf.as_mut_ptr(), "ANALYZE %s", diffname);
    if SPI_exec((*querybuf.as_ptr()).data, 0) != SPI_OK_UTILITY {
        elog!(ERROR, "SPI_exec failed: %s", (*querybuf.as_ptr()).data);
    }

    OpenMatViewIncrementalMaintenance();

    /* Deletes must come before inserts; do them first. */
    resetStringInfo(querybuf.as_mut_ptr());
    appendStringInfo!(
        querybuf.as_mut_ptr(),
        "DELETE FROM %s mv WHERE ctid OPERATOR(pg_catalog.=) ANY \
         (SELECT diff.tid FROM %s diff \
         WHERE diff.tid IS NOT NULL \
         AND diff.newdata IS NULL)",
        matviewname,
        diffname
    );
    if SPI_exec((*querybuf.as_ptr()).data, 0) != SPI_OK_DELETE {
        elog!(ERROR, "SPI_exec failed: %s", (*querybuf.as_ptr()).data);
    }

    /* Inserts go last. */
    resetStringInfo(querybuf.as_mut_ptr());
    appendStringInfo!(
        querybuf.as_mut_ptr(),
        "INSERT INTO %s SELECT (diff.newdata).* \
         FROM %s diff WHERE tid IS NULL",
        matviewname,
        diffname
    );
    if SPI_exec((*querybuf.as_ptr()).data, 0) != SPI_OK_INSERT {
        elog!(ERROR, "SPI_exec failed: %s", (*querybuf.as_ptr()).data);
    }

    /* We're done maintaining the materialized view. */
    CloseMatViewIncrementalMaintenance();
    table_close(tempRel, NoLock as LOCKMODE);
    table_close(matviewRel, NoLock as LOCKMODE);

    /* Clean up temp tables. */
    resetStringInfo(querybuf.as_mut_ptr());
    appendStringInfo!(
        querybuf.as_mut_ptr(),
        "DROP TABLE %s, %s",
        diffname,
        tempname
    );
    if SPI_exec((*querybuf.as_ptr()).data, 0) != SPI_OK_UTILITY {
        elog!(ERROR, "SPI_exec failed: %s", (*querybuf.as_ptr()).data);
    }

    /* Close SPI context. */
    if SPI_finish() != SPI_OK_FINISH {
        elog!(ERROR, "SPI_finish failed");
    }
}

/*
 * Swap the physical files of the target and transient tables, then rebuild
 * the target's indexes and throw away the transient table.  Security context
 * swapping is handled by the called function, so it is not needed here.
 */
unsafe fn refresh_by_heap_swap(matviewOid: Oid, OIDNewHeap: Oid, relpersistence: c_char) {
    finish_heap_swap(
        matviewOid,
        OIDNewHeap,
        false,
        false,
        true,
        true,
        true, /* reindex */
        RecentXmin,
        ReadNextMultiXactId(),
        relpersistence,
    );
}

/*
 * Check whether specified index is usable for match merge.
 */
unsafe fn is_usable_unique_index(indexRel: Relation) -> bool {
    let indexStruct: Form_pg_index = (*indexRel).rd_index;

    /*
     * Must be unique, valid, immediate, non-partial, and be defined over
     * plain user columns (not expressions).
     */
    if (*indexStruct).indisunique
        && (*indexStruct).indimmediate
        && (*indexStruct).indisvalid
        && RelationGetIndexPredicate(indexRel) == NIL
        && (*indexStruct).indnatts > 0
    {
        /*
         * The point of groveling through the index columns individually is to
         * reject both index expressions and system columns.  Currently,
         * matviews couldn't have OID columns so there's no way to create an
         * index on a system column; but maybe someday that wouldn't be true,
         * so let's be safe.
         */
        let numatts: c_int = (*indexStruct).indnatts as c_int;
        let mut i: c_int;

        i = 0;
        while i < numatts {
            let attnum: c_int = *(&raw const (*indexStruct).indkey.values)
                .cast::<int16>()
                .offset(i as isize) as c_int;

            if attnum <= 0 {
                return false;
            }
            i += 1;
        }
        return true;
    }
    false
}

/*
 * This should be used to test whether the backend is in a context where it is
 * OK to allow DML statements to modify materialized views.  We only want to
 * allow that for internal code driven by the materialized view definition,
 * not for arbitrary user-supplied code.
 *
 * While the function names reflect the fact that their main intended use is
 * incremental maintenance of materialized views (in response to changes to
 * the data in referenced relations), they are initially used to allow REFRESH
 * without blocking concurrent reads.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MatViewIncrementalMaintenanceIsEnabled() -> bool {
    matview_maintenance_depth > 0
}

unsafe fn OpenMatViewIncrementalMaintenance() {
    matview_maintenance_depth = matview_maintenance_depth.wrapping_add(1);
}

unsafe fn CloseMatViewIncrementalMaintenance() {
    matview_maintenance_depth = matview_maintenance_depth.wrapping_sub(1);
    Assert!(matview_maintenance_depth >= 0);
}
