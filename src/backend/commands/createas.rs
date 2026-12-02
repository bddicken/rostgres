/*-------------------------------------------------------------------------
 *
 * createas.rs
 *	  Execution of CREATE TABLE ... AS, a/k/a SELECT INTO.
 *	  Since CREATE MATERIALIZED VIEW shares syntax and most behaviors,
 *	  we implement that here, too.
 *
 * We implement this by diverting the query's normal output to a
 * specialized DestReceiver type.
 *
 * Formerly, CTAS was implemented as a variant of SELECT, which led
 * to assorted legacy behaviors that we still try to preserve, notably that
 * we must return a tuples-processed count in the QueryCompletion.  (We no
 * longer do that for CTAS ... WITH NO DATA, however.)
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/createas.rs
 *
 * Ported from createas.c.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::{null, null_mut};

use pg_sys::*;

pg_check_decl!(ExecCreateTableAs(_, _, _, _, _));
pg_check_decl!(GetIntoRelEFlags(_));
pg_check_decl!(CreateTableAsRelExists(_));
pg_check_decl!(CreateIntoRelDestReceiver(_));

#[repr(C)]
struct DR_intorel {
    pub_: DestReceiver,    /* publicly-known function pointers */
    into: *mut IntoClause, /* target relation specification */
    /* These fields are filled by intorel_startup: */
    rel: Relation,            /* relation to write to */
    reladdr: ObjectAddress,   /* address of rel, for ExecCreateTableAs */
    output_cid: CommandId,    /* cmin to insert in output tuples */
    ti_options: uint32,       /* table_tuple_insert performance options */
    bistate: BulkInsertState, /* bulk insert state */
}

/* Layout as the C compiler gives it (sizeof/offsetof against the 19.0 headers). */
const _: () = assert!(size_of::<DR_intorel>() == 88);
const _: () = assert!(offset_of!(DR_intorel, pub_) == 0);
const _: () = assert!(offset_of!(DR_intorel, into) == 40);
const _: () = assert!(offset_of!(DR_intorel, rel) == 48);
const _: () = assert!(offset_of!(DR_intorel, reladdr) == 56);
const _: () = assert!(offset_of!(DR_intorel, output_cid) == 68);
const _: () = assert!(offset_of!(DR_intorel, ti_options) == 72);
const _: () = assert!(offset_of!(DR_intorel, bistate) == 80);

/*
 * create_ctas_internal
 *
 * Internal utility used for the creation of the definition of a relation
 * created via CREATE TABLE AS or a materialized view.  Caller needs to
 * provide a list of attributes (ColumnDef nodes).
 */
unsafe fn create_ctas_internal(attrList: *mut List, into: *mut IntoClause) -> ObjectAddress {
    let create: *mut CreateStmt = makeNode::<CreateStmt>(T_CreateStmt);
    let is_matview: bool;
    let relkind: c_char;
    let toast_options: Datum;
    /* HEAP_RELOPT_NAMESPACES */
    let validnsps: [*const c_char; 2] = [c"toast".as_ptr(), null()];
    let intoRelationAddr: ObjectAddress;

    /* This code supports both CREATE TABLE AS and CREATE MATERIALIZED VIEW */
    is_matview = !(*into).viewQuery.is_null();
    relkind = if is_matview {
        RELKIND_MATVIEW as c_char
    } else {
        RELKIND_RELATION as c_char
    };

    /*
     * Create the target relation by faking up a CREATE TABLE parsetree and
     * passing it to DefineRelation.
     */
    (*create).relation = (*into).rel;
    (*create).tableElts = attrList;
    (*create).inhRelations = NIL;
    (*create).ofTypename = null_mut();
    (*create).constraints = NIL;
    (*create).options = (*into).options;
    (*create).oncommit = (*into).onCommit;
    (*create).tablespacename = (*into).tableSpaceName;
    (*create).if_not_exists = false;
    (*create).accessMethod = (*into).accessMethod;

    /*
     * Create the relation.  (This will error out if there's an existing view,
     * so we don't need more code to complain if "replace" is false.)
     */
    intoRelationAddr = DefineRelation(create, relkind, InvalidOid, null_mut(), null());

    /*
     * If necessary, create a TOAST table for the target table.  Note that
     * NewRelationCreateToastTable ends with CommandCounterIncrement(), so
     * that the TOAST table will be visible for insertion.
     */
    CommandCounterIncrement();

    /* parse and validate reloptions for the toast table */
    toast_options = transformRelOptions(
        0 as Datum,
        (*create).options,
        c"toast".as_ptr(),
        validnsps.as_ptr(),
        true,
        false,
    );

    let _ = heap_reloptions(RELKIND_TOASTVALUE as c_char, toast_options, true);

    NewRelationCreateToastTable(intoRelationAddr.objectId, toast_options);

    /* Create the "view" part of a materialized view. */
    if is_matview {
        /* StoreViewQuery scribbles on tree, so make a copy */
        let query: *mut Query = copyObject((*into).viewQuery);

        StoreViewQuery(intoRelationAddr.objectId, query, false);
        CommandCounterIncrement();
    }

    intoRelationAddr
}

/*
 * create_ctas_nodata
 *
 * Create CTAS or materialized view when WITH NO DATA is used, starting from
 * the targetlist of the SELECT or view definition.
 */
unsafe fn create_ctas_nodata(tlist: *mut List, into: *mut IntoClause) -> ObjectAddress {
    pg_func!(create_ctas_nodata);
    let mut attrList: *mut List;
    let mut t: *mut ListCell;
    let mut lc: *mut ListCell;

    /*
     * Build list of ColumnDefs from non-junk elements of the tlist.  If a
     * column name list was specified in CREATE TABLE AS, override the column
     * names in the query.  (Too few column names are OK, too many are not.)
     */
    attrList = NIL;
    lc = list_head((*into).colNames);
    foreach!(t, tlist, {
        let tle: *mut TargetEntry = *lfirst(t) as *mut TargetEntry;

        if !(*tle).resjunk {
            let col: *mut ColumnDef;
            let colname: *mut c_char;

            if !lc.is_null() {
                colname = strVal(*lfirst(lc));
                lc = lnext((*into).colNames, lc);
            } else {
                colname = (*tle).resname;
            }

            col = makeColumnDef(
                colname,
                exprType((*tle).expr as *mut Node),
                exprTypmod((*tle).expr as *mut Node),
                exprCollation((*tle).expr as *mut Node),
            );

            /*
             * It's possible that the column is of a collatable type but the
             * collation could not be resolved, so double-check.  (We must
             * check this here because DefineRelation would adopt the type's
             * default collation rather than complaining.)
             */
            if !OidIsValid((*col).collOid) && type_is_collatable((*(*col).typeName).typeOid) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INDETERMINATE_COLLATION),
                    errmsg!(
                        "no collation was derived for column \"%s\" with collatable type %s",
                        (*col).colname,
                        format_type_be((*(*col).typeName).typeOid)
                    ),
                    errhint!("Use the COLLATE clause to set the collation explicitly.")
                );
            }

            attrList = lappend(attrList, col as *mut c_void);
        }
    });

    if !lc.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("too many column names were specified")
        );
    }

    /* Create the relation definition using the ColumnDef list */
    create_ctas_internal(attrList, into)
}

/*
 * ExecCreateTableAs -- execute a CREATE TABLE AS command
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecCreateTableAs(
    pstate: *mut ParseState,
    stmt: *mut CreateTableAsStmt,
    params: ParamListInfo,
    queryEnv: *mut QueryEnvironment,
    qc: *mut QueryCompletion,
) -> ObjectAddress {
    pg_func!(ExecCreateTableAs);
    let mut query: *mut Query = castNode::<Query, Node>(T_Query, (*stmt).query);
    let into: *mut IntoClause = (*stmt).into;
    let mut jstate: *mut JumbleState = null_mut();
    let is_matview: bool = !(*into).viewQuery.is_null();
    let mut do_refresh: bool = false;
    let dest: *mut DestReceiver;
    let address: ObjectAddress;

    /* Check if the relation exists or not */
    if CreateTableAsRelExists(stmt) {
        return InvalidObjectAddress;
    }

    /*
     * Create the tuple receiver object and insert info it will need
     */
    dest = CreateIntoRelDestReceiver(into);

    /* Query contained by CTAS needs to be jumbled if requested */
    if IsQueryIdEnabled() {
        jstate = JumbleQuery(query);
    }

    if (&raw const post_parse_analyze_hook).read().is_some() {
        (&raw const post_parse_analyze_hook)
            .read()
            .unwrap_unchecked()(pstate, query, jstate);
    }

    /*
     * The contained Query could be a SELECT, or an EXECUTE utility command.
     * If the latter, we just pass it off to ExecuteQuery.
     */
    if (*query).commandType == CMD_UTILITY && IsA((*query).utilityStmt, T_ExecuteStmt) {
        let estmt: *mut ExecuteStmt =
            castNode::<ExecuteStmt, Node>(T_ExecuteStmt, (*query).utilityStmt);

        Assert!(!is_matview); /* excluded by syntax */
        ExecuteQuery(pstate, estmt, into, params, dest, qc);

        /* get object address that intorel_startup saved for us */
        address = (*(dest as *mut DR_intorel)).reladdr;

        return address;
    }
    Assert!((*query).commandType == CMD_SELECT);

    /*
     * For materialized views, always skip data during table creation, and use
     * REFRESH instead (see below).
     */
    if is_matview {
        do_refresh = !(*into).skipData;
        (*into).skipData = true;
    }

    if (*into).skipData {
        /*
         * If WITH NO DATA was specified, do not go through the rewriter,
         * planner and executor.  Just define the relation using a code path
         * similar to CREATE VIEW.  This avoids dump/restore problems stemming
         * from running the planner before all dependencies are set up.
         */
        address = create_ctas_nodata((*query).targetList, into);

        /*
         * For materialized views, reuse the REFRESH logic, which locks down
         * security-restricted operations and restricts the search_path.  This
         * reduces the chance that a subsequent refresh will fail.
         */
        if do_refresh {
            RefreshMatViewByOid(
                address.objectId,
                true,
                false,
                false,
                (*pstate).p_sourcetext,
                qc,
            );
        }
    } else {
        let rewritten: *mut List;
        let plan: *mut PlannedStmt;
        let queryDesc: *mut QueryDesc;

        Assert!(!is_matview);

        /*
         * Parse analysis was done already, but we still have to run the rule
         * rewriter.  We do not do AcquireRewriteLocks: we assume the query
         * either came straight from the parser, or suitable locks were
         * acquired by plancache.c.
         */
        rewritten = QueryRewrite(query);

        /* SELECT should never rewrite to more or less than one SELECT query */
        if list_length(rewritten) != 1 {
            elog!(
                ERROR,
                "unexpected rewrite result for CREATE TABLE AS SELECT"
            );
        }
        query = linitial_node::<Query>(T_Query, rewritten);
        Assert!((*query).commandType == CMD_SELECT);

        /* plan the query */
        plan = pg_plan_query(
            query,
            (*pstate).p_sourcetext,
            CURSOR_OPT_PARALLEL_OK,
            params,
            null_mut(),
        );

        /*
         * Use a snapshot with an updated command ID to ensure this query sees
         * results of any previously executed queries.  (This could only
         * matter if the planner executed an allegedly-stable function that
         * changed the database contents, but let's do it anyway to be
         * parallel to the EXPLAIN code path.)
         */
        PushCopiedSnapshot(GetActiveSnapshot());
        UpdateActiveSnapshotCommandId();

        /* Create a QueryDesc, redirecting output to our tuple receiver */
        queryDesc = CreateQueryDesc(
            plan,
            (*pstate).p_sourcetext,
            GetActiveSnapshot(),
            InvalidSnapshot,
            dest,
            params,
            queryEnv,
            0,
        );

        /* call ExecutorStart to prepare the plan for execution */
        ExecutorStart(queryDesc, GetIntoRelEFlags(into));

        /* run the plan to completion */
        ExecutorRun(queryDesc, ForwardScanDirection, 0);

        /* save the rowcount if we're given a qc to fill */
        if !qc.is_null() {
            SetQueryCompletion(qc, CMDTAG_SELECT, (*(*queryDesc).estate).es_processed);
        }

        /* get object address that intorel_startup saved for us */
        address = (*(dest as *mut DR_intorel)).reladdr;

        /* and clean up */
        ExecutorFinish(queryDesc);
        ExecutorEnd(queryDesc);

        FreeQueryDesc(queryDesc);

        PopActiveSnapshot();
    }

    address
}

/*
 * GetIntoRelEFlags --- compute executor flags needed for CREATE TABLE AS
 *
 * This is exported because EXPLAIN and PREPARE need it too.  (Note: those
 * callers still need to deal explicitly with the skipData flag; since they
 * use different methods for suppressing execution, it doesn't seem worth
 * trying to encapsulate that part.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetIntoRelEFlags(intoClause: *mut IntoClause) -> c_int {
    let mut flags: c_int = 0;

    if (*intoClause).skipData {
        flags |= EXEC_FLAG_WITH_NO_DATA;
    }

    flags
}

/*
 * CreateTableAsRelExists --- check existence of relation for CreateTableAsStmt
 *
 * Utility wrapper checking if the relation pending for creation in this
 * CreateTableAsStmt query already exists or not.  Returns true if the
 * relation exists, otherwise false.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateTableAsRelExists(ctas: *mut CreateTableAsStmt) -> bool {
    pg_func!(CreateTableAsRelExists);
    let nspid: Oid;
    let oldrelid: Oid;
    let mut address = MaybeUninit::<ObjectAddress>::uninit();
    let into: *mut IntoClause = (*ctas).into;

    nspid = RangeVarGetCreationNamespace((*into).rel);

    oldrelid = get_relname_relid((*(*into).rel).relname, nspid);
    if OidIsValid(oldrelid) {
        if !(*ctas).if_not_exists {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_TABLE),
                errmsg!("relation \"%s\" already exists", (*(*into).rel).relname)
            );
        }

        /*
         * The relation exists and IF NOT EXISTS has been specified.
         *
         * If we are in an extension script, insist that the pre-existing
         * object be a member of the extension, to avoid security risks.
         */
        ObjectAddressSet(address.as_mut_ptr(), RelationRelationId as Oid, oldrelid);
        checkMembershipInCurrentExtension(address.as_ptr());

        /* OK to skip */
        ereport!(
            NOTICE,
            errcode(ERRCODE_DUPLICATE_TABLE),
            errmsg!(
                "relation \"%s\" already exists, skipping",
                (*(*into).rel).relname
            )
        );
        return true;
    }

    /* Relation does not exist, it can be created */
    false
}

/*
 * CreateIntoRelDestReceiver -- create a suitable DestReceiver object
 *
 * intoClause will be NULL if called from CreateDestReceiver(), in which
 * case it has to be provided later.  However, it is convenient to allow
 * self->into to be filled in immediately for other callers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateIntoRelDestReceiver(
    intoClause: *mut IntoClause,
) -> *mut DestReceiver {
    let self_: *mut DR_intorel = palloc0_object::<DR_intorel>();

    (*self_).pub_.receiveSlot = Some(intorel_receive);
    (*self_).pub_.rStartup = Some(intorel_startup);
    (*self_).pub_.rShutdown = Some(intorel_shutdown);
    (*self_).pub_.rDestroy = Some(intorel_destroy);
    (*self_).pub_.mydest = DestIntoRel;
    (*self_).into = intoClause;
    /* other private fields will be set during intorel_startup */

    self_ as *mut DestReceiver
}

/*
 * intorel_startup --- executor startup
 */
#[allow(unused_variables)]
unsafe extern "C" fn intorel_startup(
    self_: *mut DestReceiver,
    operation: c_int,
    typeinfo: TupleDesc,
) {
    pg_func!(intorel_startup);
    let myState: *mut DR_intorel = self_ as *mut DR_intorel;
    let into: *mut IntoClause = (*myState).into;
    let is_matview: bool;
    let mut attrList: *mut List;
    let intoRelationAddr: ObjectAddress;
    let intoRelationDesc: Relation;
    let mut lc: *mut ListCell;
    let mut attnum: c_int;

    Assert!(!into.is_null()); /* else somebody forgot to set it */

    /* This code supports both CREATE TABLE AS and CREATE MATERIALIZED VIEW */
    is_matview = !(*into).viewQuery.is_null();

    /*
     * Build column definitions using "pre-cooked" type and collation info. If
     * a column name list was specified in CREATE TABLE AS, override the
     * column names derived from the query.  (Too few column names are OK, too
     * many are not.)
     */
    attrList = NIL;
    lc = list_head((*into).colNames);
    attnum = 0;
    while attnum < (*typeinfo).natts {
        let attribute: Form_pg_attribute = TupleDescAttr(typeinfo, attnum);
        let col: *mut ColumnDef;
        let colname: *mut c_char;

        if !lc.is_null() {
            colname = strVal(*lfirst(lc));
            lc = lnext((*into).colNames, lc);
        } else {
            colname = NameStr(&raw const (*attribute).attname);
        }

        col = makeColumnDef(
            colname,
            (*attribute).atttypid,
            (*attribute).atttypmod,
            (*attribute).attcollation,
        );

        /*
         * It's possible that the column is of a collatable type but the
         * collation could not be resolved, so double-check.  (We must check
         * this here because DefineRelation would adopt the type's default
         * collation rather than complaining.)
         */
        if !OidIsValid((*col).collOid) && type_is_collatable((*(*col).typeName).typeOid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INDETERMINATE_COLLATION),
                errmsg!(
                    "no collation was derived for column \"%s\" with collatable type %s",
                    (*col).colname,
                    format_type_be((*(*col).typeName).typeOid)
                ),
                errhint!("Use the COLLATE clause to set the collation explicitly.")
            );
        }

        attrList = lappend(attrList, col as *mut c_void);
        attnum += 1;
    }

    if !lc.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("too many column names were specified")
        );
    }

    /*
     * Actually create the target table
     */
    intoRelationAddr = create_ctas_internal(attrList, into);

    /*
     * Finally we can open the target table
     */
    intoRelationDesc = table_open(intoRelationAddr.objectId, AccessExclusiveLock as LOCKMODE);

    /*
     * Make sure the constructed table does not have RLS enabled.
     *
     * check_enable_rls() will ereport(ERROR) itself if the user has requested
     * something invalid, and otherwise will return RLS_ENABLED if RLS should
     * be enabled here.  We don't actually support that currently, so throw
     * our own ereport(ERROR) if that happens.
     */
    if check_enable_rls(intoRelationAddr.objectId, InvalidOid, false) == RLS_ENABLED as c_int {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("policies not yet implemented for this command")
        );
    }

    /*
     * Tentatively mark the target as populated, if it's a matview and we're
     * going to fill it; otherwise, no change needed.
     */
    if is_matview && !(*into).skipData {
        SetMatViewPopulatedState(intoRelationDesc, true);
    }

    /*
     * Fill private fields of myState for use by later routines
     */
    (*myState).rel = intoRelationDesc;
    (*myState).reladdr = intoRelationAddr;
    (*myState).output_cid = GetCurrentCommandId(true);
    (*myState).ti_options = TABLE_INSERT_SKIP_FSM as uint32;

    /*
     * If WITH NO DATA is specified, there is no need to set up the state for
     * bulk inserts as there are no tuples to insert.
     */
    if !(*into).skipData {
        (*myState).bistate = GetBulkInsertState();
    } else {
        (*myState).bistate = null_mut();
    }

    /*
     * Valid smgr_targblock implies something already wrote to the relation.
     * This may be harmless, but this function hasn't planned for it.
     */
    Assert!(RelationGetTargetBlock(intoRelationDesc) == InvalidBlockNumber);
}

/*
 * intorel_receive --- receive one tuple
 */
unsafe extern "C" fn intorel_receive(slot: *mut TupleTableSlot, self_: *mut DestReceiver) -> bool {
    let myState: *mut DR_intorel = self_ as *mut DR_intorel;

    /* Nothing to insert if WITH NO DATA is specified. */
    if !(*(*myState).into).skipData {
        /*
         * Note that the input slot might not be of the type of the target
         * relation. That's supported by table_tuple_insert(), but slightly
         * less efficient than inserting with the right slot - but the
         * alternative would be to copy into a slot of the right type, which
         * would not be cheap either. This also doesn't allow accessing per-AM
         * data (say a tuple's xmin), but since we don't do that here...
         */
        table_tuple_insert(
            (*myState).rel,
            slot,
            (*myState).output_cid,
            (*myState).ti_options,
            (*myState).bistate,
        );
    }

    /* We know this is a newly created relation, so there are no indexes */

    true
}

/*
 * intorel_shutdown --- executor end
 */
unsafe extern "C" fn intorel_shutdown(self_: *mut DestReceiver) {
    let myState: *mut DR_intorel = self_ as *mut DR_intorel;
    let into: *mut IntoClause = (*myState).into;

    if !(*into).skipData {
        FreeBulkInsertState((*myState).bistate);
        table_finish_bulk_insert((*myState).rel, (*myState).ti_options);
    }

    /* close rel, but keep lock until commit */
    table_close((*myState).rel, NoLock as LOCKMODE);
    (*myState).rel = null_mut();
}

/*
 * intorel_destroy --- release DestReceiver object
 */
unsafe extern "C" fn intorel_destroy(self_: *mut DestReceiver) {
    pfree(self_ as *mut c_void);
}
