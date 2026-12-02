/*-------------------------------------------------------------------------
 *
 * prepare.rs
 *	  Prepareable SQL statements via PREPARE, EXECUTE and DEALLOCATE
 *
 * This module also implements storage of prepared statements that are
 * accessed via the extended FE/BE query protocol.
 *
 *
 * Copyright (c) 2002-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/commands/prepare.rs
 *
 * Ported from prepare.c.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::{c_char, c_int, c_long, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(PrepareQuery(_, _, _, _));
pg_check_decl!(ExecuteQuery(_, _, _, _, _, _));
pg_check_decl!(StorePreparedStatement(_, _, _));
pg_check_decl!(FetchPreparedStatement(_, _));
pg_check_decl!(FetchPreparedStatementResultDesc(_));
pg_check_decl!(FetchPreparedStatementTargetList(_));
pg_check_decl!(DeallocateQuery(_));
pg_check_decl!(DropPreparedStatement(_, _));
pg_check_decl!(DropAllPreparedStatements());
pg_check_decl!(ExplainExecuteQuery(_, _, _, _, _));
pg_check_decl!(pg_prepared_statement(_));

/*
 * The hash table in which prepared queries are stored. This is
 * per-backend: query plans are not shared between backends.
 * The keys for this hash table are the arguments to PREPARE and EXECUTE
 * (statement names); the entries are PreparedStatement structs.
 */
static mut prepared_queries: *mut HTAB = null_mut();

/*
 * Implements the 'PREPARE' utility statement.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PrepareQuery(
    pstate: *mut ParseState,
    stmt: *mut PrepareStmt,
    stmt_location: c_int,
    stmt_len: c_int,
) {
    pg_func!(PrepareQuery);
    let rawstmt: *mut RawStmt;
    let plansource: *mut CachedPlanSource;
    let mut argtypes: *mut Oid = null_mut();
    let mut nargs: c_int;
    let query_list: *mut List;

    /*
     * Disallow empty-string statement name (conflicts with protocol-level
     * unnamed statement).
     */
    if (*stmt).name.is_null() || *(*stmt).name == b'\0' as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PSTATEMENT_DEFINITION),
            errmsg!("invalid statement name: must not be empty")
        );
    }

    /*
     * Need to wrap the contained statement in a RawStmt node to pass it to
     * parse analysis.
     */
    rawstmt = makeNode::<RawStmt>(T_RawStmt);
    (*rawstmt).stmt = (*stmt).query;
    (*rawstmt).stmt_location = stmt_location;
    (*rawstmt).stmt_len = stmt_len;

    /*
     * Create the CachedPlanSource before we do parse analysis, since it needs
     * to see the unmodified raw parse tree.
     */
    plansource = CreateCachedPlan(
        rawstmt,
        (*pstate).p_sourcetext,
        CreateCommandTag((*stmt).query),
    );

    /* Transform list of TypeNames to array of type OIDs */
    nargs = list_length((*stmt).argtypes);

    if nargs != 0 {
        let mut i: c_int;
        let mut l: *mut ListCell;

        argtypes = palloc_array::<Oid>(nargs as Size);
        i = 0;

        foreach!(l, (*stmt).argtypes, {
            let tn: *mut TypeName = *lfirst(l) as *mut TypeName;
            let toid: Oid = typenameTypeId(pstate, tn);

            *argtypes.offset(i as isize) = toid;
            i += 1;
        });
    }

    /*
     * Analyze the statement using these parameter types (any parameters
     * passed in from above us will not be visible to it), allowing
     * information about unknown parameters to be deduced from context.
     * Rewrite the query. The result could be 0, 1, or many queries.
     */
    query_list = pg_analyze_and_rewrite_varparams(
        rawstmt,
        (*pstate).p_sourcetext,
        &raw mut argtypes,
        &raw mut nargs,
        null_mut(),
    );

    /* Finish filling in the CachedPlanSource */
    CompleteCachedPlan(
        plansource,
        query_list,
        null_mut(),
        argtypes,
        nargs,
        None,
        null_mut(),
        CURSOR_OPT_PARALLEL_OK, /* allow parallel mode */
        true,                   /* fixed result */
    );

    /*
     * Save the results.
     */
    StorePreparedStatement((*stmt).name, plansource, true);
}

/*
 * ExecuteQuery --- implement the 'EXECUTE' utility statement.
 *
 * This code also supports CREATE TABLE ... AS EXECUTE.  That case is
 * indicated by passing a non-null intoClause.  The DestReceiver is already
 * set up correctly for CREATE TABLE AS, but we still have to make a few
 * other adjustments here.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecuteQuery(
    pstate: *mut ParseState,
    stmt: *mut ExecuteStmt,
    intoClause: *mut IntoClause,
    params: ParamListInfo,
    dest: *mut DestReceiver,
    qc: *mut QueryCompletion,
) {
    pg_func!(ExecuteQuery);
    let entry: *mut PreparedStatement;
    let cplan: *mut CachedPlan;
    let plan_list: *mut List;
    let mut paramLI: ParamListInfo = null_mut();
    let mut estate: *mut EState = null_mut();
    let portal: Portal;
    let query_string: *mut c_char;
    let eflags: c_int;
    let count: c_long;

    /* Look it up in the hash table */
    entry = FetchPreparedStatement((*stmt).name, true);

    /* Shouldn't find a non-fixed-result cached plan */
    if !(*(*entry).plansource).fixed_result {
        elog!(
            ERROR,
            "EXECUTE does not support variable-result cached plans"
        );
    }

    /* Evaluate parameters, if any */
    if (*(*entry).plansource).num_params > 0 {
        /*
         * Need an EState to evaluate parameters; must not delete it till end
         * of query, in case parameters are pass-by-reference.  Note that the
         * passed-in "params" could possibly be referenced in the parameter
         * expressions.
         */
        estate = CreateExecutorState();
        (*estate).es_param_list_info = params;
        paramLI = EvaluateParams(pstate, entry, (*stmt).params, estate);
    }

    /* Create a new portal to run the query in */
    portal = CreateNewPortal();
    /* Don't display the portal in pg_cursors, it is for internal use only */
    (*portal).visible = false;

    /* Copy the plan's saved query string into the portal's memory */
    query_string =
        MemoryContextStrdup((*portal).portalContext, (*(*entry).plansource).query_string);

    /* Replan if needed, and increment plan refcount for portal */
    cplan = GetCachedPlan((*entry).plansource, paramLI, null_mut(), null_mut());
    plan_list = (*cplan).stmt_list;

    /*
     * DO NOT add any logic that could possibly throw an error between
     * GetCachedPlan and PortalDefineQuery, or you'll leak the plan refcount.
     */
    PortalDefineQuery(
        portal,
        core::ptr::null(),
        query_string,
        (*(*entry).plansource).commandTag,
        plan_list,
        cplan,
    );

    /*
     * For CREATE TABLE ... AS EXECUTE, we must verify that the prepared
     * statement is one that produces tuples.  Currently we insist that it be
     * a plain old SELECT.  In future we might consider supporting other
     * things such as INSERT ... RETURNING, but there are a couple of issues
     * to be settled first, notably how WITH NO DATA should be handled in such
     * a case (do we really want to suppress execution?) and how to pass down
     * the OID-determining eflags (PortalStart won't handle them in such a
     * case, and for that matter it's not clear the executor will either).
     *
     * For CREATE TABLE ... AS EXECUTE, we also have to ensure that the proper
     * eflags and fetch count are passed to PortalStart/PortalRun.
     */
    if !intoClause.is_null() {
        let pstmt: *mut PlannedStmt;

        if list_length(plan_list) != 1 {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("prepared statement is not a SELECT")
            );
        }
        pstmt = linitial_node::<PlannedStmt>(T_PlannedStmt, plan_list);
        if (*pstmt).commandType != CMD_SELECT {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("prepared statement is not a SELECT")
            );
        }

        /* Set appropriate eflags */
        eflags = GetIntoRelEFlags(intoClause);

        /* And tell PortalRun whether to run to completion or not */
        if (*intoClause).skipData {
            count = 0;
        } else {
            count = FETCH_ALL as c_long;
        }
    } else {
        /* Plain old EXECUTE */
        eflags = 0;
        count = FETCH_ALL as c_long;
    }

    /*
     * Run the portal as appropriate.
     */
    PortalStart(portal, paramLI, eflags, GetActiveSnapshot());

    let _ = PortalRun(portal, count, false, dest, dest, qc);

    PortalDrop(portal, false);

    if !estate.is_null() {
        FreeExecutorState(estate);
    }

    /* No need to pfree other memory, MemoryContext will be reset */
}

/*
 * EvaluateParams: evaluate a list of parameters.
 *
 * pstate: parse state
 * pstmt: statement we are getting parameters for.
 * params: list of given parameter expressions (raw parser output!)
 * estate: executor state to use.
 *
 * Returns a filled-in ParamListInfo -- this can later be passed to
 * CreateQueryDesc(), which allows the executor to make use of the parameters
 * during query execution.
 */
unsafe fn EvaluateParams(
    pstate: *mut ParseState,
    pstmt: *mut PreparedStatement,
    mut params: *mut List,
    estate: *mut EState,
) -> ParamListInfo {
    pg_func!(EvaluateParams);
    let param_types: *mut Oid = (*(*pstmt).plansource).param_types;
    let num_params: c_int = (*(*pstmt).plansource).num_params;
    let nparams: c_int = list_length(params);
    let paramLI: ParamListInfo;
    let exprstates: *mut List;
    let mut l: *mut ListCell;
    let mut i: c_int;

    if nparams != num_params {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!(
                "wrong number of parameters for prepared statement \"%s\"",
                (&raw const (*pstmt).stmt_name) as *const c_char
            ),
            errdetail!("Expected %d parameters but got %d.", num_params, nparams)
        );
    }

    /* Quick exit if no parameters */
    if num_params == 0 {
        return null_mut();
    }

    /*
     * We have to run parse analysis for the expressions.  Since the parser is
     * not cool about scribbling on its input, copy first.
     */
    params = copyObject(params);

    i = 0;
    foreach!(l, params, {
        let mut expr: *mut Node = *lfirst(l) as *mut Node;
        let expected_type_id: Oid = *param_types.offset(i as isize);
        let given_type_id: Oid;

        expr = transformExpr(pstate, expr, EXPR_KIND_EXECUTE_PARAMETER);

        given_type_id = exprType(expr);

        expr = coerce_to_target_type(
            pstate,
            expr,
            given_type_id,
            expected_type_id,
            -1,
            COERCION_ASSIGNMENT,
            COERCE_IMPLICIT_CAST,
            -1,
        );

        if expr.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "parameter $%d of type %s cannot be coerced to the expected type %s",
                    i + 1,
                    format_type_be(given_type_id),
                    format_type_be(expected_type_id)
                ),
                errhint!("You will need to rewrite or cast the expression."),
                parser_errposition(pstate, exprLocation(*lfirst(l) as *const Node))
            );
        }

        /* Take care of collations in the finished expression. */
        assign_expr_collations(pstate, expr);

        *lfirst(l) = expr as *mut c_void;
        i += 1;
    });

    /* Prepare the expressions for execution */
    exprstates = ExecPrepareExprList(params, estate);

    paramLI = makeParamList(num_params);

    i = 0;
    foreach!(l, exprstates, {
        let n: *mut ExprState = *lfirst(l) as *mut ExprState;
        let prm: *mut ParamExternData = (&raw mut (*paramLI).params)
            .cast::<ParamExternData>()
            .offset(i as isize);

        (*prm).ptype = *param_types.offset(i as isize);
        (*prm).pflags = PARAM_FLAG_CONST as uint16;
        (*prm).value =
            ExecEvalExprSwitchContext(n, GetPerTupleExprContext(estate), &raw mut (*prm).isnull);

        i += 1;
    });

    paramLI
}

/*
 * Initialize query hash table upon first use.
 */
unsafe fn InitQueryHashTable() {
    let mut hash_ctl = MaybeUninit::<HASHCTL>::uninit();

    (*hash_ctl.as_mut_ptr()).keysize = NAMEDATALEN as Size;
    (*hash_ctl.as_mut_ptr()).entrysize = size_of::<PreparedStatement>();

    prepared_queries = hash_create(
        c"Prepared Queries".as_ptr(),
        32,
        hash_ctl.as_ptr(),
        HASH_ELEM | HASH_STRINGS,
    );
}

/*
 * Store all the data pertaining to a query in the hash table using
 * the specified key.  The passed CachedPlanSource should be "unsaved"
 * in case we get an error here; we'll save it once we've created the hash
 * table entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StorePreparedStatement(
    stmt_name: *const c_char,
    plansource: *mut CachedPlanSource,
    from_sql: bool,
) {
    pg_func!(StorePreparedStatement);
    let entry: *mut PreparedStatement;
    let cur_ts: TimestampTz = GetCurrentStatementStartTimestamp();
    /* uninitialized in the C; hash_search() sets it */
    let mut found: bool = false;

    /* Initialize the hash table, if necessary */
    if prepared_queries.is_null() {
        InitQueryHashTable();
    }

    /* Add entry to hash table */
    entry = hash_search(
        prepared_queries,
        stmt_name as *const c_void,
        HASH_ENTER,
        &raw mut found,
    ) as *mut PreparedStatement;

    /* Shouldn't get a duplicate entry */
    if found {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_PSTATEMENT),
            errmsg!("prepared statement \"%s\" already exists", stmt_name)
        );
    }

    /* Fill in the hash table entry */
    (*entry).plansource = plansource;
    (*entry).from_sql = from_sql;
    (*entry).prepare_time = cur_ts;

    /* Now it's safe to move the CachedPlanSource to permanent memory */
    SaveCachedPlan(plansource);
}

/*
 * Lookup an existing query in the hash table. If the query does not
 * actually exist, throw ereport(ERROR) or return NULL per second parameter.
 *
 * Note: this does not force the referenced plancache entry to be valid,
 * since not all callers care.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FetchPreparedStatement(
    stmt_name: *const c_char,
    throwError: bool,
) -> *mut PreparedStatement {
    pg_func!(FetchPreparedStatement);
    let entry: *mut PreparedStatement;

    /*
     * If the hash table hasn't been initialized, it can't be storing
     * anything, therefore it couldn't possibly store our plan.
     */
    if !prepared_queries.is_null() {
        entry = hash_search(
            prepared_queries,
            stmt_name as *const c_void,
            HASH_FIND,
            null_mut(),
        ) as *mut PreparedStatement;
    } else {
        entry = null_mut();
    }

    if entry.is_null() && throwError {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_PSTATEMENT),
            errmsg!("prepared statement \"%s\" does not exist", stmt_name)
        );
    }

    entry
}

/*
 * Given a prepared statement, determine the result tupledesc it will
 * produce.  Returns NULL if the execution will not return tuples.
 *
 * Note: the result is created or copied into current memory context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FetchPreparedStatementResultDesc(
    stmt: *mut PreparedStatement,
) -> TupleDesc {
    /*
     * Since we don't allow prepared statements' result tupdescs to change,
     * there's no need to worry about revalidating the cached plan here.
     */
    Assert!((*(*stmt).plansource).fixed_result);
    if !(*(*stmt).plansource).resultDesc.is_null() {
        CreateTupleDescCopy((*(*stmt).plansource).resultDesc)
    } else {
        null_mut()
    }
}

/*
 * Given a prepared statement that returns tuples, extract the query
 * targetlist.  Returns NIL if the statement doesn't have a determinable
 * targetlist.
 *
 * Note: this is pretty ugly, but since it's only used in corner cases like
 * Describe Statement on an EXECUTE command, we don't worry too much about
 * efficiency.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FetchPreparedStatementTargetList(
    stmt: *mut PreparedStatement,
) -> *mut List {
    let tlist: *mut List;

    /* Get the plan's primary targetlist */
    tlist = CachedPlanGetTargetList((*stmt).plansource, null_mut());

    /* Copy into caller's context in case plan gets invalidated */
    copyObject(tlist)
}

/*
 * Implements the 'DEALLOCATE' utility statement: deletes the
 * specified plan from storage.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DeallocateQuery(stmt: *mut DeallocateStmt) {
    if !(*stmt).name.is_null() {
        DropPreparedStatement((*stmt).name, true);
    } else {
        DropAllPreparedStatements();
    }
}

/*
 * Internal version of DEALLOCATE
 *
 * If showError is false, dropping a nonexistent statement is a no-op.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DropPreparedStatement(stmt_name: *const c_char, showError: bool) {
    let entry: *mut PreparedStatement;

    /* Find the query's hash table entry; raise error if wanted */
    entry = FetchPreparedStatement(stmt_name, showError);

    if !entry.is_null() {
        /* Release the plancache entry */
        DropCachedPlan((*entry).plansource);

        /* Now we can remove the hash table entry */
        hash_search(
            prepared_queries,
            (&raw const (*entry).stmt_name) as *const c_void,
            HASH_REMOVE,
            null_mut(),
        );
    }
}

/*
 * Drop all cached statements.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DropAllPreparedStatements() {
    let mut seq = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut entry: *mut PreparedStatement;

    /* nothing cached */
    if prepared_queries.is_null() {
        return;
    }

    /* walk over cache */
    hash_seq_init(seq.as_mut_ptr(), prepared_queries);
    loop {
        entry = hash_seq_search(seq.as_mut_ptr()) as *mut PreparedStatement;
        if entry.is_null() {
            break;
        }

        /* Release the plancache entry */
        DropCachedPlan((*entry).plansource);

        /* Now we can remove the hash table entry */
        hash_search(
            prepared_queries,
            (&raw const (*entry).stmt_name) as *const c_void,
            HASH_REMOVE,
            null_mut(),
        );
    }
}

/*
 * Implements the 'EXPLAIN EXECUTE' utility statement.
 *
 * "into" is NULL unless we are doing EXPLAIN CREATE TABLE AS EXECUTE,
 * in which case executing the query should result in creating that table.
 *
 * Note: the passed-in pstate's queryString is that of the EXPLAIN EXECUTE,
 * not the original PREPARE; we get the latter string from the plancache.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExplainExecuteQuery(
    execstmt: *mut ExecuteStmt,
    into: *mut IntoClause,
    es: *mut ExplainState,
    pstate: *mut ParseState,
    params: ParamListInfo,
) {
    pg_func!(ExplainExecuteQuery);
    let entry: *mut PreparedStatement;
    let query_string: *const c_char;
    let cplan: *mut CachedPlan;
    let plan_list: *mut List;
    let mut p: *mut ListCell;
    let mut paramLI: ParamListInfo = null_mut();
    let mut estate: *mut EState = null_mut();
    let mut planstart = MaybeUninit::<instr_time>::uninit();
    let mut planduration = MaybeUninit::<instr_time>::uninit();
    /* uninitialized in the C; set only when es->buffers */
    let mut bufusage_start: BufferUsage = core::mem::zeroed();
    let mut bufusage = MaybeUninit::<BufferUsage>::uninit();
    let mut mem_counters = MaybeUninit::<MemoryContextCounters>::uninit();
    let mut planner_ctx: MemoryContext = null_mut();
    let mut saved_ctx: MemoryContext = null_mut();

    if (*es).memory {
        /* See ExplainOneQuery about this */
        Assert!(IsA(CurrentMemoryContext, T_AllocSetContext));
        planner_ctx = AllocSetContextCreate(
            CurrentMemoryContext,
            c"explain analyze planner context",
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
        saved_ctx = MemoryContextSwitchTo(planner_ctx);
    }

    if (*es).buffers {
        bufusage_start = pgBufferUsage;
    }
    INSTR_TIME_SET_CURRENT(planstart.as_mut_ptr());

    /* Look it up in the hash table */
    entry = FetchPreparedStatement((*execstmt).name, true);

    /* Shouldn't find a non-fixed-result cached plan */
    if !(*(*entry).plansource).fixed_result {
        elog!(
            ERROR,
            "EXPLAIN EXECUTE does not support variable-result cached plans"
        );
    }

    query_string = (*(*entry).plansource).query_string;

    /* Evaluate parameters, if any */
    if (*(*entry).plansource).num_params != 0 {
        let pstate_params: *mut ParseState;

        pstate_params = make_parsestate(null_mut());
        (*pstate_params).p_sourcetext = (*pstate).p_sourcetext;

        /*
         * Need an EState to evaluate parameters; must not delete it till end
         * of query, in case parameters are pass-by-reference.  Note that the
         * passed-in "params" could possibly be referenced in the parameter
         * expressions.
         */
        estate = CreateExecutorState();
        (*estate).es_param_list_info = params;

        paramLI = EvaluateParams(pstate_params, entry, (*execstmt).params, estate);
    }

    /* Replan if needed, and acquire a transient refcount */
    cplan = GetCachedPlan(
        (*entry).plansource,
        paramLI,
        CurrentResourceOwner,
        (*pstate).p_queryEnv,
    );

    INSTR_TIME_SET_CURRENT(planduration.as_mut_ptr());
    INSTR_TIME_SUBTRACT(planduration.as_mut_ptr(), planstart.assume_init());

    if (*es).memory {
        MemoryContextSwitchTo(saved_ctx);
        MemoryContextMemConsumed(planner_ctx, mem_counters.as_mut_ptr());
    }

    /* calc differences of buffer counters. */
    if (*es).buffers {
        memset(
            bufusage.as_mut_ptr() as *mut c_void,
            0,
            size_of::<BufferUsage>(),
        );
        BufferUsageAccumDiff(
            bufusage.as_mut_ptr(),
            &raw const pgBufferUsage,
            &raw const bufusage_start,
        );
    }

    plan_list = (*cplan).stmt_list;

    /* Explain each query */
    foreach!(p, plan_list, {
        let pstmt: *mut PlannedStmt = lfirst_node::<PlannedStmt>(T_PlannedStmt, p);

        if (*pstmt).commandType != CMD_UTILITY {
            ExplainOnePlan(
                pstmt,
                into,
                es,
                query_string,
                paramLI,
                (*pstate).p_queryEnv,
                planduration.as_ptr(),
                if (*es).buffers {
                    bufusage.as_ptr()
                } else {
                    core::ptr::null()
                },
                if (*es).memory {
                    mem_counters.as_ptr()
                } else {
                    core::ptr::null()
                },
            );
        } else {
            ExplainOneUtility((*pstmt).utilityStmt, into, es, pstate, paramLI);
        }

        /* No need for CommandCounterIncrement, as ExplainOnePlan did it */

        /* Separate plans with an appropriate separator */
        if !lnext(plan_list, p).is_null() {
            ExplainSeparatePlans(es);
        }
    });

    if !estate.is_null() {
        FreeExecutorState(estate);
    }

    ReleaseCachedPlan(cplan, CurrentResourceOwner);
}

/*
 * This set returning function reads all the prepared statements and
 * returns a set of (name, statement, prepare_time, param_types, from_sql,
 * generic_plans, custom_plans).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_prepared_statement(fcinfo: FunctionCallInfo) -> Datum {
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;

    /*
     * We put all the tuples into a tuplestore in one scan of the hashtable.
     * This avoids any issue of the hashtable possibly changing between calls.
     */
    InitMaterializedSRF(fcinfo, 0);

    /* hash table might be uninitialized */
    if !prepared_queries.is_null() {
        let mut hash_seq = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
        let mut prep_stmt: *mut PreparedStatement;

        hash_seq_init(hash_seq.as_mut_ptr(), prepared_queries);
        loop {
            prep_stmt = hash_seq_search(hash_seq.as_mut_ptr()) as *mut PreparedStatement;
            if prep_stmt.is_null() {
                break;
            }

            let result_desc: TupleDesc;
            /* uninitialized in the C */
            let mut values: [Datum; 8] = [0; 8];
            let mut nulls: [bool; 8] = [false; 8]; /* = {0} */

            result_desc = (*(*prep_stmt).plansource).resultDesc;

            values[0] = CStringGetTextDatum((&raw const (*prep_stmt).stmt_name) as *const c_char);
            values[1] = CStringGetTextDatum((*(*prep_stmt).plansource).query_string);
            values[2] = TimestampTzGetDatum((*prep_stmt).prepare_time);
            values[3] = build_regtype_array(
                (*(*prep_stmt).plansource).param_types,
                (*(*prep_stmt).plansource).num_params,
            );
            if !result_desc.is_null() {
                let result_types: *mut Oid;

                result_types = palloc_array::<Oid>((*result_desc).natts as Size);
                let mut i: c_int = 0;
                while i < (*result_desc).natts {
                    *result_types.offset(i as isize) = (*TupleDescAttr(result_desc, i)).atttypid;
                    i += 1;
                }
                values[4] = build_regtype_array(result_types, (*result_desc).natts);
            } else {
                /* no result descriptor (for example, DML statement) */
                nulls[4] = true;
            }
            values[5] = BoolGetDatum((*prep_stmt).from_sql);
            values[6] = Int64GetDatumFast((*(*prep_stmt).plansource).num_generic_plans);
            values[7] = Int64GetDatumFast((*(*prep_stmt).plansource).num_custom_plans);

            tuplestore_putvalues(
                (*rsinfo).setResult,
                (*rsinfo).setDesc,
                values.as_ptr(),
                nulls.as_ptr(),
            );
        }
    }

    0 as Datum
}

/*
 * This utility function takes a C array of Oids, and returns a Datum
 * pointing to a one-dimensional Postgres array of regtypes. An empty
 * array is returned as a zero-element array, not NULL.
 */
unsafe fn build_regtype_array(param_types: *mut Oid, num_params: c_int) -> Datum {
    let tmp_ary: *mut Datum;
    let result: *mut ArrayType;
    let mut i: c_int;

    tmp_ary = palloc_array::<Datum>(num_params as Size);

    i = 0;
    while i < num_params {
        *tmp_ary.offset(i as isize) = ObjectIdGetDatum(*param_types.offset(i as isize));
        i += 1;
    }

    result = construct_array_builtin(tmp_ary, num_params, REGTYPEOID as Oid);
    PointerGetDatum(result as *const c_void)
}
