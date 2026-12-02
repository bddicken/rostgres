/*-------------------------------------------------------------------------
 *
 * explain.rs
 *	  Explain query execution plans
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994-5, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/commands/explain.rs
 *
 * Ported from explain.c.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::{c_char, c_double, c_int, c_void};
use core::mem::MaybeUninit;
use core::ptr::{null, null_mut};

use pg_sys::libc::{memcpy, memset, strcmp};
use pg_sys::*;

pg_check_decl!(ExplainQuery(_, _, _, _));
pg_check_decl!(ExplainResultDesc(_));
pg_check_decl!(standard_ExplainOneQuery(_, _, _, _, _, _, _));
pg_check_decl!(ExplainOneUtility(_, _, _, _, _));
pg_check_decl!(ExplainOnePlan(_, _, _, _, _, _, _, _, _));
pg_check_decl!(ExplainPrintPlan(_, _));
pg_check_decl!(ExplainPrintTriggers(_, _));
pg_check_decl!(ExplainPrintJITSummary(_, _));
pg_check_decl!(ExplainQueryText(_, _));
pg_check_decl!(ExplainQueryParameters(_, _, _));

/* Hook for plugins to get control in ExplainOneQuery() */
#[unsafe(no_mangle)]
pub static mut ExplainOneQuery_hook: ExplainOneQuery_hook_type = None;

/* Hook for plugins to get control in explain_get_index_name() */
#[unsafe(no_mangle)]
pub static mut explain_get_index_name_hook: explain_get_index_name_hook_type = None;

/* per-plan and per-node hooks for plugins to print additional info */
#[unsafe(no_mangle)]
pub static mut explain_per_plan_hook: explain_per_plan_hook_type = None;
#[unsafe(no_mangle)]
pub static mut explain_per_node_hook: explain_per_node_hook_type = None;

/* the hook variables have the types commands/explain.h declares for them */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut ExplainOneQuery_hook_type; 2] = [
            &raw mut pg_sys::ExplainOneQuery_hook,
            &raw mut ExplainOneQuery_hook,
        ];
        let _: [*mut explain_get_index_name_hook_type; 2] = [
            &raw mut pg_sys::explain_get_index_name_hook,
            &raw mut explain_get_index_name_hook,
        ];
        let _: [*mut explain_per_plan_hook_type; 2] = [
            &raw mut pg_sys::explain_per_plan_hook,
            &raw mut explain_per_plan_hook,
        ];
        let _: [*mut explain_per_node_hook_type; 2] = [
            &raw mut pg_sys::explain_per_node_hook,
            &raw mut explain_per_node_hook,
        ];
    }
};

/*
 * Various places within need to convert bytes to kilobytes.  Round these up
 * to the next whole kilobyte.
 */
/* #define BYTES_TO_KILOBYTES(b) (((b) + 1023) / 1024) */
#[inline(always)]
fn BYTES_TO_KILOBYTES<T: BytesToKilobytes>(b: T) -> T {
    b.bytes_to_kilobytes()
}

/*
 * The macro is applied to uint64, int64 and size_t operands: the constants
 * are ints, converted to the operand's type, so the sum and the quotient are
 * computed in it (wrapping as the C does: -fwrapv for int64, modulo 2^64 for
 * the unsigned types).  Signed division truncates toward zero, as in C.
 */
trait BytesToKilobytes: Copy {
    fn bytes_to_kilobytes(self) -> Self;
}

impl BytesToKilobytes for uint64 {
    #[inline(always)]
    fn bytes_to_kilobytes(self) -> uint64 {
        self.wrapping_add(1023) / 1024
    }
}

impl BytesToKilobytes for int64 {
    #[inline(always)]
    fn bytes_to_kilobytes(self) -> int64 {
        self.wrapping_add(1023) / 1024
    }
}

impl BytesToKilobytes for usize {
    #[inline(always)]
    fn bytes_to_kilobytes(self) -> usize {
        self.wrapping_add(1023) / 1024
    }
}

/*
 * ExplainQuery -
 *	  execute an EXPLAIN command
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExplainQuery(
    pstate: *mut ParseState,
    stmt: *mut ExplainStmt,
    params: ParamListInfo,
    dest: *mut DestReceiver,
) {
    let es: *mut ExplainState = NewExplainState();
    let tstate: *mut TupOutputState;
    let mut jstate: *mut JumbleState = null_mut();
    let query: *mut Query;
    let rewritten: *mut List;

    /* Configure the ExplainState based on the provided options */
    ParseExplainOptionList(es, (*stmt).options, pstate);

    /* Extract the query and, if enabled, jumble it */
    query = castNode::<Query, Node>(T_Query, (*stmt).query);
    if IsQueryIdEnabled() {
        jstate = JumbleQuery(query);
    }

    if (&raw const post_parse_analyze_hook).read().is_some() {
        (&raw const post_parse_analyze_hook)
            .read()
            .unwrap_unchecked()(pstate, query, jstate);
    }

    /*
     * Parse analysis was done already, but we still have to run the rule
     * rewriter.  We do not do AcquireRewriteLocks: we assume the query either
     * came straight from the parser, or suitable locks were acquired by
     * plancache.c.
     */
    rewritten = QueryRewrite(castNode::<Query, Node>(T_Query, (*stmt).query));

    /* emit opening boilerplate */
    ExplainBeginOutput(es);

    if rewritten == NIL {
        /*
         * In the case of an INSTEAD NOTHING, tell at least that.  But in
         * non-text format, the output is delimited, so this isn't necessary.
         */
        if (*es).format == EXPLAIN_FORMAT_TEXT {
            appendStringInfoString((*es).str_, c"Query rewrites to nothing\n".as_ptr());
        }
    } else {
        let mut l: *mut ListCell;

        /* Explain every plan */
        foreach!(l, rewritten, {
            ExplainOneQuery(
                lfirst_node::<Query>(T_Query, l),
                CURSOR_OPT_PARALLEL_OK,
                null_mut(),
                es,
                pstate,
                params,
            );

            /* Separate plans with an appropriate separator */
            if !lnext(rewritten, l).is_null() {
                ExplainSeparatePlans(es);
            }
        });
    }

    /* emit closing boilerplate */
    ExplainEndOutput(es);
    Assert!((*es).indent == 0);

    /* output tuples */
    tstate = begin_tup_output_tupdesc(dest, ExplainResultDesc(stmt), &raw const TTSOpsVirtual);
    if (*es).format == EXPLAIN_FORMAT_TEXT {
        do_text_output_multiline(tstate, (*(*es).str_).data);
    } else {
        do_text_output_oneline(tstate, (*(*es).str_).data);
    }
    end_tup_output(tstate);

    pfree((*(*es).str_).data as *mut c_void);
}

/*
 * ExplainResultDesc -
 *	  construct the result tupledesc for an EXPLAIN
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExplainResultDesc(stmt: *mut ExplainStmt) -> TupleDesc {
    let tupdesc: TupleDesc;
    let mut lc: *mut ListCell;
    let mut result_type: Oid = TEXTOID as Oid;

    /* Check for XML format option */
    foreach!(lc, (*stmt).options, {
        let opt: *mut DefElem = *lfirst(lc) as *mut DefElem;

        if strcmp((*opt).defname, c"format".as_ptr()) == 0 {
            let p: *mut c_char = defGetString(opt);

            if strcmp(p, c"xml".as_ptr()) == 0 {
                result_type = XMLOID as Oid;
            } else if strcmp(p, c"json".as_ptr()) == 0 {
                result_type = JSONOID as Oid;
            } else {
                result_type = TEXTOID as Oid;
            }
            /* don't "break", as ExplainQuery will use the last value */
        }
    });

    /* Need a tuple descriptor representing a single TEXT or XML column */
    tupdesc = CreateTemplateTupleDesc(1);
    TupleDescInitEntry(
        tupdesc,
        1 as AttrNumber,
        c"QUERY PLAN".as_ptr(),
        result_type,
        -1,
        0,
    );
    TupleDescFinalize(tupdesc);
    tupdesc
}

/*
 * ExplainOneQuery -
 *	  print out the execution plan for one Query
 *
 * "into" is NULL unless we are explaining the contents of a CreateTableAsStmt.
 */
unsafe fn ExplainOneQuery(
    query: *mut Query,
    cursorOptions: c_int,
    into: *mut IntoClause,
    es: *mut ExplainState,
    pstate: *mut ParseState,
    params: ParamListInfo,
) {
    /* planner will not cope with utility statements */
    if (*query).commandType == CMD_UTILITY {
        ExplainOneUtility((*query).utilityStmt, into, es, pstate, params);
        return;
    }

    /* if an advisor plugin is present, let it manage things */
    if (&raw const ExplainOneQuery_hook).read().is_some() {
        (&raw const ExplainOneQuery_hook).read().unwrap_unchecked()(
            query,
            cursorOptions,
            into,
            es,
            (*pstate).p_sourcetext,
            params,
            (*pstate).p_queryEnv,
        );
    } else {
        standard_ExplainOneQuery(
            query,
            cursorOptions,
            into,
            es,
            (*pstate).p_sourcetext,
            params,
            (*pstate).p_queryEnv,
        );
    }
}

/*
 * standard_ExplainOneQuery -
 *	  print out the execution plan for one Query, without calling a hook.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn standard_ExplainOneQuery(
    query: *mut Query,
    cursorOptions: c_int,
    into: *mut IntoClause,
    es: *mut ExplainState,
    queryString: *const c_char,
    params: ParamListInfo,
    queryEnv: *mut QueryEnvironment,
) {
    let plan: *mut PlannedStmt;
    let mut planstart = MaybeUninit::<instr_time>::uninit();
    let mut planduration = MaybeUninit::<instr_time>::uninit();
    /* uninitialized in the C; set only when es->buffers */
    let mut bufusage_start: BufferUsage = core::mem::zeroed();
    let mut bufusage = MaybeUninit::<BufferUsage>::uninit();
    let mut mem_counters = MaybeUninit::<MemoryContextCounters>::uninit();
    let mut planner_ctx: MemoryContext = null_mut();
    let mut saved_ctx: MemoryContext = null_mut();

    if (*es).memory {
        /*
         * Create a new memory context to measure planner's memory consumption
         * accurately.  Note that if the planner were to be modified to use a
         * different memory context type, here we would be changing that to
         * AllocSet, which might be undesirable.  However, we don't have a way
         * to create a context of the same type as another, so we pray and
         * hope that this is OK.
         */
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

    /* plan the query */
    plan = pg_plan_query(query, queryString, cursorOptions, params, es);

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

    /* run it (if needed) and produce output */
    ExplainOnePlan(
        plan,
        into,
        es,
        queryString,
        params,
        queryEnv,
        planduration.as_ptr(),
        if (*es).buffers {
            bufusage.as_ptr()
        } else {
            null()
        },
        if (*es).memory {
            mem_counters.as_ptr()
        } else {
            null()
        },
    );
}

/*
 * ExplainOneUtility -
 *	  print out the execution plan for one utility statement
 *	  (In general, utility statements don't have plans, but there are some
 *	  we treat as special cases)
 *
 * "into" is NULL unless we are explaining the contents of a CreateTableAsStmt.
 *
 * This is exported because it's called back from prepare.c in the
 * EXPLAIN EXECUTE case.  In that case, we'll be dealing with a statement
 * that's in the plan cache, so we have to ensure we don't modify it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExplainOneUtility(
    utilityStmt: *mut Node,
    into: *mut IntoClause,
    es: *mut ExplainState,
    pstate: *mut ParseState,
    params: ParamListInfo,
) {
    pg_func!(ExplainOneUtility);

    if utilityStmt.is_null() {
        return;
    }

    if IsA(utilityStmt, T_CreateTableAsStmt) {
        /*
         * We have to rewrite the contained SELECT and then pass it back to
         * ExplainOneQuery.  Copy to be safe in the EXPLAIN EXECUTE case.
         */
        let ctas: *mut CreateTableAsStmt = utilityStmt as *mut CreateTableAsStmt;
        let ctas_query: *mut Query;
        let rewritten: *mut List;
        let mut jstate: *mut JumbleState = null_mut();

        /*
         * Check if the relation exists or not.  This is done at this stage to
         * avoid query planning or execution.
         */
        if CreateTableAsRelExists(ctas) {
            if (*ctas).objtype == OBJECT_TABLE {
                ExplainDummyGroup(c"CREATE TABLE AS".as_ptr(), null(), es);
            } else if (*ctas).objtype == OBJECT_MATVIEW {
                ExplainDummyGroup(c"CREATE MATERIALIZED VIEW".as_ptr(), null(), es);
            } else {
                elog!(
                    ERROR,
                    "unexpected object type: %d",
                    (*ctas).objtype as c_int
                );
            }
            return;
        }

        ctas_query = castNode::<Query, Node>(T_Query, copyObject((*ctas).query));
        if IsQueryIdEnabled() {
            jstate = JumbleQuery(ctas_query);
        }
        if (&raw const post_parse_analyze_hook).read().is_some() {
            (&raw const post_parse_analyze_hook)
                .read()
                .unwrap_unchecked()(pstate, ctas_query, jstate);
        }
        rewritten = QueryRewrite(ctas_query);
        Assert!(list_length(rewritten) == 1);
        ExplainOneQuery(
            linitial_node::<Query>(T_Query, rewritten),
            CURSOR_OPT_PARALLEL_OK,
            (*ctas).into,
            es,
            pstate,
            params,
        );
    } else if IsA(utilityStmt, T_DeclareCursorStmt) {
        /*
         * Likewise for DECLARE CURSOR.
         *
         * Notice that if you say EXPLAIN ANALYZE DECLARE CURSOR then we'll
         * actually run the query.  This is different from pre-8.3 behavior
         * but seems more useful than not running the query.  No cursor will
         * be created, however.
         */
        let dcs: *mut DeclareCursorStmt = utilityStmt as *mut DeclareCursorStmt;
        let dcs_query: *mut Query;
        let rewritten: *mut List;
        let mut jstate: *mut JumbleState = null_mut();

        dcs_query = castNode::<Query, Node>(T_Query, copyObject((*dcs).query));
        if IsQueryIdEnabled() {
            jstate = JumbleQuery(dcs_query);
        }
        if (&raw const post_parse_analyze_hook).read().is_some() {
            (&raw const post_parse_analyze_hook)
                .read()
                .unwrap_unchecked()(pstate, dcs_query, jstate);
        }

        rewritten = QueryRewrite(dcs_query);
        Assert!(list_length(rewritten) == 1);
        ExplainOneQuery(
            linitial_node::<Query>(T_Query, rewritten),
            (*dcs).options,
            null_mut(),
            es,
            pstate,
            params,
        );
    } else if IsA(utilityStmt, T_ExecuteStmt) {
        ExplainExecuteQuery(utilityStmt as *mut ExecuteStmt, into, es, pstate, params);
    } else if IsA(utilityStmt, T_NotifyStmt) {
        if (*es).format == EXPLAIN_FORMAT_TEXT {
            appendStringInfoString((*es).str_, c"NOTIFY\n".as_ptr());
        } else {
            ExplainDummyGroup(c"Notify".as_ptr(), null(), es);
        }
    } else if (*es).format == EXPLAIN_FORMAT_TEXT {
        appendStringInfoString(
            (*es).str_,
            c"Utility statements have no plan structure\n".as_ptr(),
        );
    } else {
        ExplainDummyGroup(c"Utility Statement".as_ptr(), null(), es);
    }
}

/*
 * ExplainOnePlan -
 *		given a planned query, execute it if needed, and then print
 *		EXPLAIN output
 *
 * "into" is NULL unless we are explaining the contents of a CreateTableAsStmt,
 * in which case executing the query should result in creating that table.
 *
 * This is exported because it's called back from prepare.c in the
 * EXPLAIN EXECUTE case, and because an index advisor plugin would need
 * to call it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExplainOnePlan(
    plannedstmt: *mut PlannedStmt,
    into: *mut IntoClause,
    es: *mut ExplainState,
    queryString: *const c_char,
    params: ParamListInfo,
    queryEnv: *mut QueryEnvironment,
    planduration: *const instr_time,
    bufusage: *const BufferUsage,
    mem_counters: *const MemoryContextCounters,
) {
    let dest: *mut DestReceiver;
    let queryDesc: *mut QueryDesc;
    let mut starttime = MaybeUninit::<instr_time>::uninit();
    let mut totaltime: c_double = 0 as c_double;
    let mut eflags: c_int;
    let mut instrument_option: c_int = 0;
    let mut serializeMetrics: SerializeMetrics = core::mem::zeroed();

    Assert!((*plannedstmt).commandType != CMD_UTILITY);

    if (*es).analyze && (*es).timing {
        instrument_option |= INSTRUMENT_TIMER as c_int;
    } else if (*es).analyze {
        instrument_option |= INSTRUMENT_ROWS as c_int;
    }

    if (*es).buffers {
        instrument_option |= INSTRUMENT_BUFFERS as c_int;
    }
    if (*es).wal {
        instrument_option |= INSTRUMENT_WAL as c_int;
    }
    if (*es).io {
        instrument_option |= INSTRUMENT_IO as c_int;
    }

    /*
     * We always collect timing for the entire statement, even when node-level
     * timing is off, so we don't look at es->timing here.  (We could skip
     * this if !es->summary, but it's hardly worth the complication.)
     */
    INSTR_TIME_SET_CURRENT(starttime.as_mut_ptr());

    /*
     * Use a snapshot with an updated command ID to ensure this query sees
     * results of any previously executed queries.
     */
    PushCopiedSnapshot(GetActiveSnapshot());
    UpdateActiveSnapshotCommandId();

    /*
     * We discard the output if we have no use for it.  If we're explaining
     * CREATE TABLE AS, we'd better use the appropriate tuple receiver, while
     * the SERIALIZE option requires its own tuple receiver.  (If you specify
     * SERIALIZE while explaining CREATE TABLE AS, you'll see zeroes for the
     * results, which is appropriate since no data would have gone to the
     * client.)
     */
    if !into.is_null() {
        dest = CreateIntoRelDestReceiver(into);
    } else if (*es).serialize != EXPLAIN_SERIALIZE_NONE {
        dest = CreateExplainSerializeDestReceiver(es);
    } else {
        dest = None_Receiver;
    }

    /* Create a QueryDesc for the query */
    queryDesc = CreateQueryDesc(
        plannedstmt,
        queryString,
        GetActiveSnapshot(),
        InvalidSnapshot,
        dest,
        params,
        queryEnv,
        instrument_option,
    );

    /* Select execution options */
    if (*es).analyze {
        eflags = 0; /* default run-to-completion flags */
    } else {
        eflags = EXEC_FLAG_EXPLAIN_ONLY;
    }
    if (*es).generic {
        eflags |= EXEC_FLAG_EXPLAIN_GENERIC;
    }
    if !into.is_null() {
        eflags |= GetIntoRelEFlags(into);
    }

    /* call ExecutorStart to prepare the plan for execution */
    ExecutorStart(queryDesc, eflags);

    /* Execute the plan for statistics if asked for */
    if (*es).analyze {
        let dir: ScanDirection;

        /* EXPLAIN ANALYZE CREATE TABLE AS WITH NO DATA is weird */
        if !into.is_null() && (*into).skipData {
            dir = NoMovementScanDirection;
        } else {
            dir = ForwardScanDirection;
        }

        /* run the plan */
        ExecutorRun(queryDesc, dir, 0);

        /* run cleanup too */
        ExecutorFinish(queryDesc);

        /* We can't run ExecutorEnd 'till we're done printing the stats... */
        totaltime += elapsed_time(starttime.as_mut_ptr());
    }

    /* grab serialization metrics before we destroy the DestReceiver */
    if (*es).serialize != EXPLAIN_SERIALIZE_NONE {
        serializeMetrics = GetSerializationMetrics(dest);
    }

    /* call the DestReceiver's destroy method even during explain */
    (*dest).rDestroy.unwrap_unchecked()(dest);

    ExplainOpenGroup(c"Query".as_ptr(), null(), true, es);

    /* Create textual dump of plan tree */
    ExplainPrintPlan(es, queryDesc);

    /* Show buffer and/or memory usage in planning */
    if peek_buffer_usage(es, bufusage) || !mem_counters.is_null() {
        ExplainOpenGroup(c"Planning".as_ptr(), c"Planning".as_ptr(), true, es);

        if (*es).format == EXPLAIN_FORMAT_TEXT {
            ExplainIndentText(es);
            appendStringInfoString((*es).str_, c"Planning:\n".as_ptr());
            (*es).indent = (*es).indent.wrapping_add(1);
        }

        if !bufusage.is_null() {
            show_buffer_usage(es, bufusage);
        }

        if !mem_counters.is_null() {
            show_memory_counters(es, mem_counters);
        }

        if (*es).format == EXPLAIN_FORMAT_TEXT {
            (*es).indent = (*es).indent.wrapping_sub(1);
        }

        ExplainCloseGroup(c"Planning".as_ptr(), c"Planning".as_ptr(), true, es);
    }

    if (*es).summary && !planduration.is_null() {
        let plantime: c_double = INSTR_TIME_GET_DOUBLE(*planduration);

        ExplainPropertyFloat(
            c"Planning Time".as_ptr(),
            c"ms".as_ptr(),
            1000.0 * plantime,
            3,
            es,
        );
    }

    /* Print info about runtime of triggers */
    if (*es).analyze {
        ExplainPrintTriggers(es, queryDesc);
    }

    /*
     * Print info about JITing. Tied to es->costs because we don't want to
     * display this in regression tests, as it'd cause output differences
     * depending on build options.  Might want to separate that out from COSTS
     * at a later stage.
     */
    if (*es).costs {
        ExplainPrintJITSummary(es, queryDesc);
    }

    /* Print info about serialization of output */
    if (*es).serialize != EXPLAIN_SERIALIZE_NONE {
        ExplainPrintSerialize(es, &raw mut serializeMetrics);
    }

    /* Allow plugins to print additional information */
    if (&raw const explain_per_plan_hook).read().is_some() {
        (&raw const explain_per_plan_hook).read().unwrap_unchecked()(
            plannedstmt,
            into,
            es,
            queryString,
            params,
            queryEnv,
        );
    }

    /*
     * Close down the query and free resources.  Include time for this in the
     * total execution time (although it should be pretty minimal).
     */
    INSTR_TIME_SET_CURRENT(starttime.as_mut_ptr());

    ExecutorEnd(queryDesc);

    FreeQueryDesc(queryDesc);

    PopActiveSnapshot();

    /* We need a CCI just in case query expanded to multiple plans */
    if (*es).analyze {
        CommandCounterIncrement();
    }

    totaltime += elapsed_time(starttime.as_mut_ptr());

    /*
     * We only report execution time if we actually ran the query (that is,
     * the user specified ANALYZE), and if summary reporting is enabled (the
     * user can set SUMMARY OFF to not have the timing information included in
     * the output).  By default, ANALYZE sets SUMMARY to true.
     */
    if (*es).summary && (*es).analyze {
        ExplainPropertyFloat(
            c"Execution Time".as_ptr(),
            c"ms".as_ptr(),
            1000.0 * totaltime,
            3,
            es,
        );
    }

    ExplainCloseGroup(c"Query".as_ptr(), null(), true, es);
}

/*
 * ExplainPrintSettings -
 *    Print summary of modified settings affecting query planning.
 */
unsafe fn ExplainPrintSettings(es: *mut ExplainState) {
    let mut num: c_int = 0;
    let gucs: *mut *mut config_generic;

    /* bail out if information about settings not requested */
    if !(*es).settings {
        return;
    }

    /* request an array of relevant settings */
    gucs = get_explain_guc_options(&raw mut num);

    if (*es).format != EXPLAIN_FORMAT_TEXT {
        ExplainOpenGroup(c"Settings".as_ptr(), c"Settings".as_ptr(), true, es);

        let mut i: c_int = 0;
        while i < num {
            let setting: *mut c_char;
            let conf: *mut config_generic = *gucs.offset(i as isize);

            setting = GetConfigOptionByName((*conf).name, null_mut(), true);

            ExplainPropertyText((*conf).name, setting, es);
            i += 1;
        }

        ExplainCloseGroup(c"Settings".as_ptr(), c"Settings".as_ptr(), true, es);
    } else {
        let mut str = MaybeUninit::<StringInfoData>::uninit();

        /* In TEXT mode, print nothing if there are no options */
        if num <= 0 {
            return;
        }

        initStringInfo(str.as_mut_ptr());

        let mut i: c_int = 0;
        while i < num {
            let setting: *mut c_char;
            let conf: *mut config_generic = *gucs.offset(i as isize);

            if i > 0 {
                appendStringInfoString(str.as_mut_ptr(), c", ".as_ptr());
            }

            setting = GetConfigOptionByName((*conf).name, null_mut(), true);

            if !setting.is_null() {
                appendStringInfo!(str.as_mut_ptr(), "%s = '%s'", (*conf).name, setting);
            } else {
                appendStringInfo!(str.as_mut_ptr(), "%s = NULL", (*conf).name);
            }
            i += 1;
        }

        ExplainPropertyText(c"Settings".as_ptr(), (*str.as_ptr()).data, es);
    }
}

/*
 * ExplainPrintPlan -
 *	  convert a QueryDesc's plan tree to text and append it to es->str
 *
 * The caller should have set up the options fields of *es, as well as
 * initializing the output buffer es->str.  Also, output formatting state
 * such as the indent level is assumed valid.  Plan-tree-specific fields
 * in *es are initialized here.
 *
 * NB: will not work on utility statements
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExplainPrintPlan(es: *mut ExplainState, queryDesc: *mut QueryDesc) {
    let mut rels_used: *mut Bitmapset = null_mut();
    let mut ps: *mut PlanState;
    let mut lc: *mut ListCell;

    /* Set up ExplainState fields associated with this plan tree */
    Assert!(!(*queryDesc).plannedstmt.is_null());
    (*es).pstmt = (*queryDesc).plannedstmt;
    (*es).rtable = (*(*queryDesc).plannedstmt).rtable;
    ExplainPreScanNode((*queryDesc).planstate, &raw mut rels_used);
    (*es).rtable_names = select_rtable_names_for_explain((*es).rtable, rels_used);
    (*es).deparse_cxt = deparse_context_for_plan_tree((*queryDesc).plannedstmt, (*es).rtable_names);
    (*es).printed_subplans = null_mut();
    (*es).rtable_size = list_length((*es).rtable);
    foreach!(lc, (*es).rtable, {
        let rte: *mut RangeTblEntry = lfirst_node::<RangeTblEntry>(T_RangeTblEntry, lc);

        if (*rte).rtekind == RTE_GROUP {
            (*es).rtable_size = (*es).rtable_size.wrapping_sub(1);
            break;
        }
    });

    /*
     * Sometimes we mark a Gather node as "invisible", which means that it's
     * not to be displayed in EXPLAIN output.  The purpose of this is to allow
     * running regression tests with debug_parallel_query=regress to get the
     * same results as running the same tests with debug_parallel_query=off.
     * Such marking is currently only supported on a Gather at the top of the
     * plan.  We skip that node, and we must also hide per-worker detail data
     * further down in the plan tree.
     */
    ps = (*queryDesc).planstate;
    if IsA(ps, T_GatherState) && (*((*ps).plan as *mut Gather)).invisible {
        ps = outerPlanState(ps);
        (*es).hide_workers = true;
    }
    ExplainNode(ps, NIL, null(), null(), es);

    /*
     * If requested, include information about GUC parameters with values that
     * don't match the built-in defaults.
     */
    ExplainPrintSettings(es);

    /*
     * COMPUTE_QUERY_ID_REGRESS means COMPUTE_QUERY_ID_AUTO, but we don't show
     * the queryid in any of the EXPLAIN plans to keep stable the results
     * generated by regression test suites.
     */
    if (*es).verbose
        && (*(*queryDesc).plannedstmt).queryId != 0 as int64
        && compute_query_id != COMPUTE_QUERY_ID_REGRESS as c_int
    {
        ExplainPropertyInteger(
            c"Query Identifier".as_ptr(),
            null(),
            (*(*queryDesc).plannedstmt).queryId,
            es,
        );
    }
}

/*
 * ExplainPrintTriggers -
 *	  convert a QueryDesc's trigger statistics to text and append it to
 *	  es->str
 *
 * The caller should have set up the options fields of *es, as well as
 * initializing the output buffer es->str.  Other fields in *es are
 * initialized here.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExplainPrintTriggers(es: *mut ExplainState, queryDesc: *mut QueryDesc) {
    let mut rInfo: *mut ResultRelInfo;
    let show_relname: bool;
    let resultrels: *mut List;
    let routerels: *mut List;
    let targrels: *mut List;
    let mut l: *mut ListCell;

    resultrels = (*(*queryDesc).estate).es_opened_result_relations;
    routerels = (*(*queryDesc).estate).es_tuple_routing_result_relations;
    targrels = (*(*queryDesc).estate).es_trig_target_relations;

    ExplainOpenGroup(c"Triggers".as_ptr(), c"Triggers".as_ptr(), false, es);

    show_relname = list_length(resultrels) > 1 || routerels != NIL || targrels != NIL;
    foreach!(l, resultrels, {
        rInfo = *lfirst(l) as *mut ResultRelInfo;
        report_triggers(rInfo, show_relname, es);
    });

    foreach!(l, routerels, {
        rInfo = *lfirst(l) as *mut ResultRelInfo;
        report_triggers(rInfo, show_relname, es);
    });

    foreach!(l, targrels, {
        rInfo = *lfirst(l) as *mut ResultRelInfo;
        report_triggers(rInfo, show_relname, es);
    });

    ExplainCloseGroup(c"Triggers".as_ptr(), c"Triggers".as_ptr(), false, es);
}

/*
 * ExplainPrintJITSummary -
 *    Print summarized JIT instrumentation from leader and workers
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExplainPrintJITSummary(es: *mut ExplainState, queryDesc: *mut QueryDesc) {
    let mut ji: JitInstrumentation = core::mem::zeroed();

    if (*(*queryDesc).estate).es_jit_flags & PGJIT_PERFORM == 0 {
        return;
    }

    /*
     * Work with a copy instead of modifying the leader state, since this
     * function may be called twice
     */
    if !(*(*queryDesc).estate).es_jit.is_null() {
        InstrJitAgg(&raw mut ji, &raw mut (*(*(*queryDesc).estate).es_jit).instr);
    }

    /* If this process has done JIT in parallel workers, merge stats */
    if !(*(*queryDesc).estate).es_jit_worker_instr.is_null() {
        InstrJitAgg(&raw mut ji, (*(*queryDesc).estate).es_jit_worker_instr);
    }

    ExplainPrintJIT(es, (*(*queryDesc).estate).es_jit_flags, &raw mut ji);
}

/*
 * ExplainPrintJIT -
 *	  Append information about JITing to es->str.
 */
unsafe fn ExplainPrintJIT(es: *mut ExplainState, jit_flags: c_int, ji: *mut JitInstrumentation) {
    /* uninitialized in the C; INSTR_TIME_SET_ZERO() sets it */
    let mut total_time: instr_time = core::mem::zeroed();

    /* don't print information if no JITing happened */
    if ji.is_null() || (*ji).created_functions == 0 {
        return;
    }

    /* calculate total time */
    INSTR_TIME_SET_ZERO(&raw mut total_time);
    /* don't add deform_counter, it's included in generation_counter */
    INSTR_TIME_ADD(&raw mut total_time, (*ji).generation_counter);
    INSTR_TIME_ADD(&raw mut total_time, (*ji).inlining_counter);
    INSTR_TIME_ADD(&raw mut total_time, (*ji).optimization_counter);
    INSTR_TIME_ADD(&raw mut total_time, (*ji).emission_counter);

    ExplainOpenGroup(c"JIT".as_ptr(), c"JIT".as_ptr(), true, es);

    /* for higher density, open code the text output format */
    if (*es).format == EXPLAIN_FORMAT_TEXT {
        ExplainIndentText(es);
        appendStringInfoString((*es).str_, c"JIT:\n".as_ptr());
        (*es).indent = (*es).indent.wrapping_add(1);

        ExplainPropertyInteger(
            c"Functions".as_ptr(),
            null(),
            (*ji).created_functions as int64,
            es,
        );

        ExplainIndentText(es);
        appendStringInfo!(
            (*es).str_,
            "Options: %s %s, %s %s, %s %s, %s %s\n",
            c"Inlining".as_ptr(),
            if jit_flags & PGJIT_INLINE != 0 {
                c"true".as_ptr()
            } else {
                c"false".as_ptr()
            },
            c"Optimization".as_ptr(),
            if jit_flags & PGJIT_OPT3 != 0 {
                c"true".as_ptr()
            } else {
                c"false".as_ptr()
            },
            c"Expressions".as_ptr(),
            if jit_flags & PGJIT_EXPR != 0 {
                c"true".as_ptr()
            } else {
                c"false".as_ptr()
            },
            c"Deforming".as_ptr(),
            if jit_flags & PGJIT_DEFORM != 0 {
                c"true".as_ptr()
            } else {
                c"false".as_ptr()
            }
        );

        if (*es).analyze && (*es).timing {
            ExplainIndentText(es);
            appendStringInfo!(
                (*es).str_,
                "Timing: %s %.3f ms (%s %.3f ms), %s %.3f ms, %s %.3f ms, %s %.3f ms, %s %.3f ms\n",
                c"Generation".as_ptr(),
                1000.0 * INSTR_TIME_GET_DOUBLE((*ji).generation_counter),
                c"Deform".as_ptr(),
                1000.0 * INSTR_TIME_GET_DOUBLE((*ji).deform_counter),
                c"Inlining".as_ptr(),
                1000.0 * INSTR_TIME_GET_DOUBLE((*ji).inlining_counter),
                c"Optimization".as_ptr(),
                1000.0 * INSTR_TIME_GET_DOUBLE((*ji).optimization_counter),
                c"Emission".as_ptr(),
                1000.0 * INSTR_TIME_GET_DOUBLE((*ji).emission_counter),
                c"Total".as_ptr(),
                1000.0 * INSTR_TIME_GET_DOUBLE(total_time)
            );
        }

        (*es).indent = (*es).indent.wrapping_sub(1);
    } else {
        ExplainPropertyInteger(
            c"Functions".as_ptr(),
            null(),
            (*ji).created_functions as int64,
            es,
        );

        ExplainOpenGroup(c"Options".as_ptr(), c"Options".as_ptr(), true, es);
        ExplainPropertyBool(c"Inlining".as_ptr(), jit_flags & PGJIT_INLINE != 0, es);
        ExplainPropertyBool(c"Optimization".as_ptr(), jit_flags & PGJIT_OPT3 != 0, es);
        ExplainPropertyBool(c"Expressions".as_ptr(), jit_flags & PGJIT_EXPR != 0, es);
        ExplainPropertyBool(c"Deforming".as_ptr(), jit_flags & PGJIT_DEFORM != 0, es);
        ExplainCloseGroup(c"Options".as_ptr(), c"Options".as_ptr(), true, es);

        if (*es).analyze && (*es).timing {
            ExplainOpenGroup(c"Timing".as_ptr(), c"Timing".as_ptr(), true, es);

            ExplainOpenGroup(c"Generation".as_ptr(), c"Generation".as_ptr(), true, es);
            ExplainPropertyFloat(
                c"Deform".as_ptr(),
                c"ms".as_ptr(),
                1000.0 * INSTR_TIME_GET_DOUBLE((*ji).deform_counter),
                3,
                es,
            );
            ExplainPropertyFloat(
                c"Total".as_ptr(),
                c"ms".as_ptr(),
                1000.0 * INSTR_TIME_GET_DOUBLE((*ji).generation_counter),
                3,
                es,
            );
            ExplainCloseGroup(c"Generation".as_ptr(), c"Generation".as_ptr(), true, es);

            ExplainPropertyFloat(
                c"Inlining".as_ptr(),
                c"ms".as_ptr(),
                1000.0 * INSTR_TIME_GET_DOUBLE((*ji).inlining_counter),
                3,
                es,
            );
            ExplainPropertyFloat(
                c"Optimization".as_ptr(),
                c"ms".as_ptr(),
                1000.0 * INSTR_TIME_GET_DOUBLE((*ji).optimization_counter),
                3,
                es,
            );
            ExplainPropertyFloat(
                c"Emission".as_ptr(),
                c"ms".as_ptr(),
                1000.0 * INSTR_TIME_GET_DOUBLE((*ji).emission_counter),
                3,
                es,
            );
            ExplainPropertyFloat(
                c"Total".as_ptr(),
                c"ms".as_ptr(),
                1000.0 * INSTR_TIME_GET_DOUBLE(total_time),
                3,
                es,
            );

            ExplainCloseGroup(c"Timing".as_ptr(), c"Timing".as_ptr(), true, es);
        }
    }

    ExplainCloseGroup(c"JIT".as_ptr(), c"JIT".as_ptr(), true, es);
}

/*
 * ExplainPrintSerialize -
 *	  Append information about query output volume to es->str.
 */
unsafe fn ExplainPrintSerialize(es: *mut ExplainState, metrics: *mut SerializeMetrics) {
    let format: *const c_char;

    /* We shouldn't get called for EXPLAIN_SERIALIZE_NONE */
    if (*es).serialize == EXPLAIN_SERIALIZE_TEXT {
        format = c"text".as_ptr();
    } else {
        Assert!((*es).serialize == EXPLAIN_SERIALIZE_BINARY);
        format = c"binary".as_ptr();
    }

    ExplainOpenGroup(
        c"Serialization".as_ptr(),
        c"Serialization".as_ptr(),
        true,
        es,
    );

    if (*es).format == EXPLAIN_FORMAT_TEXT {
        ExplainIndentText(es);
        if (*es).timing {
            /* "Serialization: time=%.3f ms  output=" UINT64_FORMAT "kB  format=%s\n" */
            appendStringInfo!(
                (*es).str_,
                "Serialization: time=%.3f ms  output=%llukB  format=%s\n",
                1000.0 * INSTR_TIME_GET_DOUBLE((*metrics).timeSpent),
                BYTES_TO_KILOBYTES((*metrics).bytesSent),
                format
            );
        } else {
            /* "Serialization: output=" UINT64_FORMAT "kB  format=%s\n" */
            appendStringInfo!(
                (*es).str_,
                "Serialization: output=%llukB  format=%s\n",
                BYTES_TO_KILOBYTES((*metrics).bytesSent),
                format
            );
        }

        if (*es).buffers && peek_buffer_usage(es, &raw const (*metrics).bufferUsage) {
            (*es).indent = (*es).indent.wrapping_add(1);
            show_buffer_usage(es, &raw const (*metrics).bufferUsage);
            (*es).indent = (*es).indent.wrapping_sub(1);
        }
    } else {
        if (*es).timing {
            ExplainPropertyFloat(
                c"Time".as_ptr(),
                c"ms".as_ptr(),
                1000.0 * INSTR_TIME_GET_DOUBLE((*metrics).timeSpent),
                3,
                es,
            );
        }
        ExplainPropertyUInteger(
            c"Output Volume".as_ptr(),
            c"kB".as_ptr(),
            BYTES_TO_KILOBYTES((*metrics).bytesSent),
            es,
        );
        ExplainPropertyText(c"Format".as_ptr(), format, es);
        if (*es).buffers {
            show_buffer_usage(es, &raw const (*metrics).bufferUsage);
        }
    }

    ExplainCloseGroup(
        c"Serialization".as_ptr(),
        c"Serialization".as_ptr(),
        true,
        es,
    );
}

/*
 * ExplainQueryText -
 *	  add a "Query Text" node that contains the actual text of the query
 *
 * The caller should have set up the options fields of *es, as well as
 * initializing the output buffer es->str.
 *
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExplainQueryText(es: *mut ExplainState, queryDesc: *mut QueryDesc) {
    if !(*queryDesc).sourceText.is_null() {
        ExplainPropertyText(c"Query Text".as_ptr(), (*queryDesc).sourceText, es);
    }
}

/*
 * ExplainQueryParameters -
 *	  add a "Query Parameters" node that describes the parameters of the query
 *
 * The caller should have set up the options fields of *es, as well as
 * initializing the output buffer es->str.
 *
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExplainQueryParameters(
    es: *mut ExplainState,
    params: ParamListInfo,
    maxlen: c_int,
) {
    let str: *mut c_char;

    /* This check is consistent with errdetail_params() */
    if params.is_null() || (*params).numParams <= 0 || maxlen == 0 {
        return;
    }

    str = BuildParamLogString(params, null_mut(), maxlen);
    if !str.is_null() && *str.offset(0) != b'\0' as c_char {
        ExplainPropertyText(c"Query Parameters".as_ptr(), str, es);
    }
}

/*
 * report_triggers -
 *		report execution stats for a single relation's triggers
 */
unsafe fn report_triggers(rInfo: *mut ResultRelInfo, show_relname: bool, es: *mut ExplainState) {
    let mut nt: c_int;

    if (*rInfo).ri_TrigDesc.is_null() || (*rInfo).ri_TrigInstrument.is_null() {
        return;
    }
    nt = 0;
    while nt < (*(*rInfo).ri_TrigDesc).numtriggers {
        let trig: *mut Trigger = (*(*rInfo).ri_TrigDesc).triggers.offset(nt as isize);
        let tginstr: *mut TriggerInstrumentation = (*rInfo).ri_TrigInstrument.offset(nt as isize);
        let relname: *mut c_char;
        let mut conname: *mut c_char = null_mut();

        /*
         * We ignore triggers that were never invoked; they likely aren't
         * relevant to the current query type.
         */
        if (*tginstr).firings == 0 {
            nt += 1;
            continue;
        }

        ExplainOpenGroup(c"Trigger".as_ptr(), null(), true, es);

        relname = RelationGetRelationName((*rInfo).ri_RelationDesc);
        if OidIsValid((*trig).tgconstraint) {
            conname = get_constraint_name((*trig).tgconstraint);
        }

        /*
         * In text format, we avoid printing both the trigger name and the
         * constraint name unless VERBOSE is specified.  In non-text formats
         * we just print everything.
         */
        if (*es).format == EXPLAIN_FORMAT_TEXT {
            if (*es).verbose || conname.is_null() {
                appendStringInfo!((*es).str_, "Trigger %s", (*trig).tgname);
            } else {
                appendStringInfoString((*es).str_, c"Trigger".as_ptr());
            }
            if !conname.is_null() {
                appendStringInfo!((*es).str_, " for constraint %s", conname);
            }
            if show_relname {
                appendStringInfo!((*es).str_, " on %s", relname);
            }
            if (*es).timing {
                /* ": time=%.3f calls=%" PRId64 "\n" */
                appendStringInfo!(
                    (*es).str_,
                    ": time=%.3f calls=%lld\n",
                    INSTR_TIME_GET_MILLISEC((*tginstr).instr.total),
                    (*tginstr).firings
                );
            } else {
                /* ": calls=%" PRId64 "\n" */
                appendStringInfo!((*es).str_, ": calls=%lld\n", (*tginstr).firings);
            }
        } else {
            ExplainPropertyText(c"Trigger Name".as_ptr(), (*trig).tgname, es);
            if !conname.is_null() {
                ExplainPropertyText(c"Constraint Name".as_ptr(), conname, es);
            }
            ExplainPropertyText(c"Relation".as_ptr(), relname, es);
            if (*es).timing {
                ExplainPropertyFloat(
                    c"Time".as_ptr(),
                    c"ms".as_ptr(),
                    INSTR_TIME_GET_MILLISEC((*tginstr).instr.total),
                    3,
                    es,
                );
            }
            ExplainPropertyInteger(c"Calls".as_ptr(), null(), (*tginstr).firings, es);
        }

        if !conname.is_null() {
            pfree(conname as *mut c_void);
        }

        ExplainCloseGroup(c"Trigger".as_ptr(), null(), true, es);
        nt += 1;
    }
}

/* Compute elapsed time in seconds since given timestamp */
unsafe fn elapsed_time(starttime: *mut instr_time) -> c_double {
    let mut endtime = MaybeUninit::<instr_time>::uninit();

    INSTR_TIME_SET_CURRENT(endtime.as_mut_ptr());
    INSTR_TIME_SUBTRACT(endtime.as_mut_ptr(), *starttime);
    INSTR_TIME_GET_DOUBLE(endtime.assume_init())
}

/*
 * ExplainPreScanNode -
 *	  Prescan the planstate tree to identify which RTEs are referenced
 *
 * Adds the relid of each referenced RTE to *rels_used.  The result controls
 * which RTEs are assigned aliases by select_rtable_names_for_explain.
 * This ensures that we don't confusingly assign un-suffixed aliases to RTEs
 * that never appear in the EXPLAIN output (such as inheritance parents).
 */
unsafe extern "C" fn ExplainPreScanNode(
    planstate: *mut PlanState,
    rels_used: *mut *mut Bitmapset,
) -> bool {
    let plan: *mut Plan = (*planstate).plan;

    match nodeTag(plan) {
        T_SeqScan
        | T_SampleScan
        | T_IndexScan
        | T_IndexOnlyScan
        | T_BitmapHeapScan
        | T_TidScan
        | T_TidRangeScan
        | T_SubqueryScan
        | T_FunctionScan
        | T_TableFuncScan
        | T_ValuesScan
        | T_CteScan
        | T_NamedTuplestoreScan
        | T_WorkTableScan => {
            *rels_used = bms_add_member(*rels_used, (*(plan as *mut Scan)).scanrelid as c_int);
        }
        T_ForeignScan => {
            *rels_used = bms_add_members(*rels_used, (*(plan as *mut ForeignScan)).fs_base_relids);
        }
        T_CustomScan => {
            *rels_used = bms_add_members(*rels_used, (*(plan as *mut CustomScan)).custom_relids);
        }
        T_ModifyTable => {
            *rels_used = bms_add_member(
                *rels_used,
                (*(plan as *mut ModifyTable)).nominalRelation as c_int,
            );
            if (*(plan as *mut ModifyTable)).exclRelRTI != 0 {
                *rels_used = bms_add_member(
                    *rels_used,
                    (*(plan as *mut ModifyTable)).exclRelRTI as c_int,
                );
            }
            /* Ensure Vars used in RETURNING will have refnames */
            if !(*plan).targetlist.is_null() {
                *rels_used = bms_add_member(
                    *rels_used,
                    *linitial_int((*(plan as *mut ModifyTable)).resultRelations),
                );
            }
        }
        T_Append => {
            *rels_used = bms_add_members(*rels_used, (*(plan as *mut Append)).apprelids);
        }
        T_MergeAppend => {
            *rels_used = bms_add_members(*rels_used, (*(plan as *mut MergeAppend)).apprelids);
        }
        T_Result => {
            *rels_used = bms_add_members(*rels_used, (*(plan as *mut Result)).relids);
        }
        _ => {}
    }

    planstate_tree_walker(planstate, ExplainPreScanNode, rels_used)
}

/*
 * plan_is_disabled
 *		Checks if the given plan node type was disabled during query planning.
 *		This is evident by the disabled_nodes field being higher than the sum of
 *		the disabled_nodes field from the plan's children.
 */
#[allow(clippy::needless_bool)] /* the C's if and two returns */
unsafe fn plan_is_disabled(plan: *mut Plan) -> bool {
    let mut child_disabled_nodes: c_int;

    /* The node is certainly not disabled if this is zero */
    if (*plan).disabled_nodes == 0 {
        return false;
    }

    child_disabled_nodes = 0;

    /*
     * Handle special nodes first.  Children of BitmapOrs and BitmapAnds can't
     * be disabled, so no need to handle those specifically.
     */
    if IsA(plan, T_Append) {
        let mut lc: *mut ListCell;
        let aplan: *mut Append = plan as *mut Append;

        /*
         * Sum the Append childrens' disabled_nodes.  This purposefully
         * includes any run-time pruned children.  Ignoring those could give
         * us the incorrect number of disabled nodes.
         */
        foreach!(lc, (*aplan).appendplans, {
            let subplan: *mut Plan = *lfirst(lc) as *mut Plan;

            child_disabled_nodes = child_disabled_nodes.wrapping_add((*subplan).disabled_nodes);
        });
    } else if IsA(plan, T_MergeAppend) {
        let mut lc: *mut ListCell;
        let maplan: *mut MergeAppend = plan as *mut MergeAppend;

        /*
         * Sum the MergeAppend childrens' disabled_nodes.  This purposefully
         * includes any run-time pruned children.  Ignoring those could give
         * us the incorrect number of disabled nodes.
         */
        foreach!(lc, (*maplan).mergeplans, {
            let subplan: *mut Plan = *lfirst(lc) as *mut Plan;

            child_disabled_nodes = child_disabled_nodes.wrapping_add((*subplan).disabled_nodes);
        });
    } else if IsA(plan, T_SubqueryScan) {
        child_disabled_nodes = child_disabled_nodes
            .wrapping_add((*(*(plan as *mut SubqueryScan)).subplan).disabled_nodes);
    } else if IsA(plan, T_CustomScan) {
        let mut lc: *mut ListCell;
        let cplan: *mut CustomScan = plan as *mut CustomScan;

        foreach!(lc, (*cplan).custom_plans, {
            let subplan: *mut Plan = *lfirst(lc) as *mut Plan;

            child_disabled_nodes = child_disabled_nodes.wrapping_add((*subplan).disabled_nodes);
        });
    } else {
        /*
         * Else, sum up disabled_nodes from the plan's inner and outer side.
         */
        if !outerPlan(plan).is_null() {
            child_disabled_nodes =
                child_disabled_nodes.wrapping_add((*outerPlan(plan)).disabled_nodes);
        }
        if !innerPlan(plan).is_null() {
            child_disabled_nodes =
                child_disabled_nodes.wrapping_add((*innerPlan(plan)).disabled_nodes);
        }
    }

    /*
     * It's disabled if the plan's disabled_nodes is higher than the sum of
     * its child's plan disabled_nodes.
     */
    if (*plan).disabled_nodes > child_disabled_nodes {
        return true;
    }

    false
}

/*
 * ExplainNode -
 *	  Appends a description of a plan tree to es->str
 *
 * planstate points to the executor state node for the current plan node.
 * We need to work from a PlanState node, not just a Plan node, in order to
 * get at the instrumentation data (if any) as well as the list of subplans.
 *
 * ancestors is a list of parent Plan and SubPlan nodes, most-closely-nested
 * first.  These are needed in order to interpret PARAM_EXEC Params.
 *
 * relationship describes the relationship of this plan node to its parent
 * (eg, "Outer", "Inner"); it can be null at top level.  plan_name is an
 * optional name to be attached to the node.
 *
 * In text format, es->indent is controlled in this function since we only
 * want it to change at plan-node boundaries (but a few subroutines will
 * transiently increment it).  In non-text formats, es->indent corresponds
 * to the nesting depth of logical output groups, and therefore is controlled
 * by ExplainOpenGroup/ExplainCloseGroup.
 */
unsafe fn ExplainNode(
    planstate: *mut PlanState,
    mut ancestors: *mut List,
    relationship: *const c_char,
    plan_name: *const c_char,
    es: *mut ExplainState,
) {
    let plan: *mut Plan = (*planstate).plan;
    let mut pname: *const c_char; /* node type name for text output */
    let sname: *const c_char; /* node type name for non-text output */
    let mut strategy: *const c_char = null();
    let mut partialmode: *const c_char = null();
    let mut operation: *const c_char = null();
    let mut custom_name: *const c_char = null();
    let save_workers_state: *mut ExplainWorkersState = (*es).workers_state;
    let save_indent: c_int = (*es).indent;
    let haschildren: bool;
    let isdisabled: bool;

    /*
     * Prepare per-worker output buffers, if needed.  We'll append the data in
     * these to the main output string further down.
     */
    if !(*planstate).worker_instrument.is_null() && (*es).analyze && !(*es).hide_workers {
        (*es).workers_state =
            ExplainCreateWorkersState((*(*planstate).worker_instrument).num_workers);
    } else {
        (*es).workers_state = null_mut();
    }

    /* Identify plan node type, and print generic details */
    match nodeTag(plan) {
        T_Result => {
            sname = c"Result".as_ptr();
            pname = sname;
        }
        T_ProjectSet => {
            sname = c"ProjectSet".as_ptr();
            pname = sname;
        }
        T_ModifyTable => {
            sname = c"ModifyTable".as_ptr();
            match (*(plan as *mut ModifyTable)).operation {
                CMD_INSERT => {
                    operation = c"Insert".as_ptr();
                    pname = operation;
                }
                CMD_UPDATE => {
                    operation = c"Update".as_ptr();
                    pname = operation;
                }
                CMD_DELETE => {
                    operation = c"Delete".as_ptr();
                    pname = operation;
                }
                CMD_MERGE => {
                    operation = c"Merge".as_ptr();
                    pname = operation;
                }
                _ => {
                    pname = c"???".as_ptr();
                }
            }
        }
        T_Append => {
            sname = c"Append".as_ptr();
            pname = sname;
        }
        T_MergeAppend => {
            sname = c"Merge Append".as_ptr();
            pname = sname;
        }
        T_RecursiveUnion => {
            sname = c"Recursive Union".as_ptr();
            pname = sname;
        }
        T_BitmapAnd => {
            sname = c"BitmapAnd".as_ptr();
            pname = sname;
        }
        T_BitmapOr => {
            sname = c"BitmapOr".as_ptr();
            pname = sname;
        }
        T_NestLoop => {
            sname = c"Nested Loop".as_ptr();
            pname = sname;
        }
        T_MergeJoin => {
            pname = c"Merge".as_ptr(); /* "Join" gets added by jointype switch */
            sname = c"Merge Join".as_ptr();
        }
        T_HashJoin => {
            pname = c"Hash".as_ptr(); /* "Join" gets added by jointype switch */
            sname = c"Hash Join".as_ptr();
        }
        T_SeqScan => {
            sname = c"Seq Scan".as_ptr();
            pname = sname;
        }
        T_SampleScan => {
            sname = c"Sample Scan".as_ptr();
            pname = sname;
        }
        T_Gather => {
            sname = c"Gather".as_ptr();
            pname = sname;
        }
        T_GatherMerge => {
            sname = c"Gather Merge".as_ptr();
            pname = sname;
        }
        T_IndexScan => {
            sname = c"Index Scan".as_ptr();
            pname = sname;
        }
        T_IndexOnlyScan => {
            sname = c"Index Only Scan".as_ptr();
            pname = sname;
        }
        T_BitmapIndexScan => {
            sname = c"Bitmap Index Scan".as_ptr();
            pname = sname;
        }
        T_BitmapHeapScan => {
            sname = c"Bitmap Heap Scan".as_ptr();
            pname = sname;
        }
        T_TidScan => {
            sname = c"Tid Scan".as_ptr();
            pname = sname;
        }
        T_TidRangeScan => {
            sname = c"Tid Range Scan".as_ptr();
            pname = sname;
        }
        T_SubqueryScan => {
            sname = c"Subquery Scan".as_ptr();
            pname = sname;
        }
        T_FunctionScan => {
            sname = c"Function Scan".as_ptr();
            pname = sname;
        }
        T_TableFuncScan => {
            sname = c"Table Function Scan".as_ptr();
            pname = sname;
        }
        T_ValuesScan => {
            sname = c"Values Scan".as_ptr();
            pname = sname;
        }
        T_CteScan => {
            sname = c"CTE Scan".as_ptr();
            pname = sname;
        }
        T_NamedTuplestoreScan => {
            sname = c"Named Tuplestore Scan".as_ptr();
            pname = sname;
        }
        T_WorkTableScan => {
            sname = c"WorkTable Scan".as_ptr();
            pname = sname;
        }
        T_ForeignScan => {
            sname = c"Foreign Scan".as_ptr();
            match (*(plan as *mut ForeignScan)).operation {
                CMD_SELECT => {
                    pname = c"Foreign Scan".as_ptr();
                    operation = c"Select".as_ptr();
                }
                CMD_INSERT => {
                    pname = c"Foreign Insert".as_ptr();
                    operation = c"Insert".as_ptr();
                }
                CMD_UPDATE => {
                    pname = c"Foreign Update".as_ptr();
                    operation = c"Update".as_ptr();
                }
                CMD_DELETE => {
                    pname = c"Foreign Delete".as_ptr();
                    operation = c"Delete".as_ptr();
                }
                _ => {
                    pname = c"???".as_ptr();
                }
            }
        }
        T_CustomScan => {
            sname = c"Custom Scan".as_ptr();
            custom_name = (*(*(plan as *mut CustomScan)).methods).CustomName;
            if !custom_name.is_null() {
                pname = psprintf!("Custom Scan (%s)", custom_name);
            } else {
                pname = sname;
            }
        }
        T_Material => {
            sname = c"Materialize".as_ptr();
            pname = sname;
        }
        T_Memoize => {
            sname = c"Memoize".as_ptr();
            pname = sname;
        }
        T_Sort => {
            sname = c"Sort".as_ptr();
            pname = sname;
        }
        T_IncrementalSort => {
            sname = c"Incremental Sort".as_ptr();
            pname = sname;
        }
        T_Group => {
            sname = c"Group".as_ptr();
            pname = sname;
        }
        T_Agg => {
            let agg: *mut Agg = plan as *mut Agg;

            sname = c"Aggregate".as_ptr();
            match (*agg).aggstrategy {
                AGG_PLAIN => {
                    pname = c"Aggregate".as_ptr();
                    strategy = c"Plain".as_ptr();
                }
                AGG_SORTED => {
                    pname = c"GroupAggregate".as_ptr();
                    strategy = c"Sorted".as_ptr();
                }
                AGG_HASHED => {
                    pname = c"HashAggregate".as_ptr();
                    strategy = c"Hashed".as_ptr();
                }
                AGG_MIXED => {
                    pname = c"MixedAggregate".as_ptr();
                    strategy = c"Mixed".as_ptr();
                }
                _ => {
                    pname = c"Aggregate ???".as_ptr();
                    strategy = c"???".as_ptr();
                }
            }

            if DO_AGGSPLIT_SKIPFINAL((*agg).aggsplit) {
                partialmode = c"Partial".as_ptr();
                pname = psprintf!("%s %s", partialmode, pname);
            } else if DO_AGGSPLIT_COMBINE((*agg).aggsplit) {
                partialmode = c"Finalize".as_ptr();
                pname = psprintf!("%s %s", partialmode, pname);
            } else {
                partialmode = c"Simple".as_ptr();
            }
        }
        T_WindowAgg => {
            sname = c"WindowAgg".as_ptr();
            pname = sname;
        }
        T_Unique => {
            sname = c"Unique".as_ptr();
            pname = sname;
        }
        T_SetOp => {
            sname = c"SetOp".as_ptr();
            match (*(plan as *mut SetOp)).strategy {
                SETOP_SORTED => {
                    pname = c"SetOp".as_ptr();
                    strategy = c"Sorted".as_ptr();
                }
                SETOP_HASHED => {
                    pname = c"HashSetOp".as_ptr();
                    strategy = c"Hashed".as_ptr();
                }
                _ => {
                    pname = c"SetOp ???".as_ptr();
                    strategy = c"???".as_ptr();
                }
            }
        }
        T_LockRows => {
            sname = c"LockRows".as_ptr();
            pname = sname;
        }
        T_Limit => {
            sname = c"Limit".as_ptr();
            pname = sname;
        }
        T_Hash => {
            sname = c"Hash".as_ptr();
            pname = sname;
        }
        _ => {
            sname = c"???".as_ptr();
            pname = sname;
        }
    }

    ExplainOpenGroup(
        c"Plan".as_ptr(),
        if !relationship.is_null() {
            null()
        } else {
            c"Plan".as_ptr()
        },
        true,
        es,
    );

    if (*es).format == EXPLAIN_FORMAT_TEXT {
        if !plan_name.is_null() {
            ExplainIndentText(es);
            appendStringInfo!((*es).str_, "%s\n", plan_name);
            (*es).indent = (*es).indent.wrapping_add(1);
        }
        if (*es).indent != 0 {
            ExplainIndentText(es);
            appendStringInfoString((*es).str_, c"->  ".as_ptr());
            (*es).indent = (*es).indent.wrapping_add(2);
        }
        if (*plan).parallel_aware {
            appendStringInfoString((*es).str_, c"Parallel ".as_ptr());
        }
        if (*plan).async_capable {
            appendStringInfoString((*es).str_, c"Async ".as_ptr());
        }
        appendStringInfoString((*es).str_, pname);
        (*es).indent = (*es).indent.wrapping_add(1);
    } else {
        ExplainPropertyText(c"Node Type".as_ptr(), sname, es);
        if !strategy.is_null() {
            ExplainPropertyText(c"Strategy".as_ptr(), strategy, es);
        }
        if !partialmode.is_null() {
            ExplainPropertyText(c"Partial Mode".as_ptr(), partialmode, es);
        }
        if !operation.is_null() {
            ExplainPropertyText(c"Operation".as_ptr(), operation, es);
        }
        if !relationship.is_null() {
            ExplainPropertyText(c"Parent Relationship".as_ptr(), relationship, es);
        }
        if !plan_name.is_null() {
            ExplainPropertyText(c"Subplan Name".as_ptr(), plan_name, es);
        }
        if !custom_name.is_null() {
            ExplainPropertyText(c"Custom Plan Provider".as_ptr(), custom_name, es);
        }
        ExplainPropertyBool(c"Parallel Aware".as_ptr(), (*plan).parallel_aware, es);
        ExplainPropertyBool(c"Async Capable".as_ptr(), (*plan).async_capable, es);
    }

    match nodeTag(plan) {
        T_SeqScan | T_SampleScan | T_BitmapHeapScan | T_TidScan | T_TidRangeScan
        | T_SubqueryScan | T_FunctionScan | T_TableFuncScan | T_ValuesScan | T_CteScan
        | T_WorkTableScan => {
            ExplainScanTarget(plan as *mut Scan, es);
        }
        T_ForeignScan | T_CustomScan => {
            if (*(plan as *mut Scan)).scanrelid > 0 {
                ExplainScanTarget(plan as *mut Scan, es);
            }
        }
        T_IndexScan => {
            let indexscan: *mut IndexScan = plan as *mut IndexScan;

            ExplainIndexScanDetails((*indexscan).indexid, (*indexscan).indexorderdir, es);
            ExplainScanTarget(indexscan as *mut Scan, es);
        }
        T_IndexOnlyScan => {
            let indexonlyscan: *mut IndexOnlyScan = plan as *mut IndexOnlyScan;

            ExplainIndexScanDetails((*indexonlyscan).indexid, (*indexonlyscan).indexorderdir, es);
            ExplainScanTarget(indexonlyscan as *mut Scan, es);
        }
        T_BitmapIndexScan => {
            let bitmapindexscan: *mut BitmapIndexScan = plan as *mut BitmapIndexScan;
            let indexname: *const c_char = explain_get_index_name((*bitmapindexscan).indexid);

            if (*es).format == EXPLAIN_FORMAT_TEXT {
                appendStringInfo!((*es).str_, " on %s", quote_identifier(indexname));
            } else {
                ExplainPropertyText(c"Index Name".as_ptr(), indexname, es);
            }
        }
        T_ModifyTable => {
            ExplainModifyTarget(plan as *mut ModifyTable, es);
        }
        T_NestLoop | T_MergeJoin | T_HashJoin => {
            let jointype: *const c_char;

            match (*(plan as *mut Join)).jointype {
                JOIN_INNER => {
                    jointype = c"Inner".as_ptr();
                }
                JOIN_LEFT => {
                    jointype = c"Left".as_ptr();
                }
                JOIN_FULL => {
                    jointype = c"Full".as_ptr();
                }
                JOIN_RIGHT => {
                    jointype = c"Right".as_ptr();
                }
                JOIN_SEMI => {
                    jointype = c"Semi".as_ptr();
                }
                JOIN_ANTI => {
                    jointype = c"Anti".as_ptr();
                }
                JOIN_RIGHT_SEMI => {
                    jointype = c"Right Semi".as_ptr();
                }
                JOIN_RIGHT_ANTI => {
                    jointype = c"Right Anti".as_ptr();
                }
                _ => {
                    jointype = c"???".as_ptr();
                }
            }
            if (*es).format == EXPLAIN_FORMAT_TEXT {
                /*
                 * For historical reasons, the join type is interpolated
                 * into the node type name...
                 */
                if (*(plan as *mut Join)).jointype != JOIN_INNER {
                    appendStringInfo!((*es).str_, " %s Join", jointype);
                } else if !IsA(plan, T_NestLoop) {
                    appendStringInfoString((*es).str_, c" Join".as_ptr());
                }
            } else {
                ExplainPropertyText(c"Join Type".as_ptr(), jointype, es);
            }
        }
        T_SetOp => {
            let setopcmd: *const c_char;

            match (*(plan as *mut SetOp)).cmd {
                SETOPCMD_INTERSECT => {
                    setopcmd = c"Intersect".as_ptr();
                }
                SETOPCMD_INTERSECT_ALL => {
                    setopcmd = c"Intersect All".as_ptr();
                }
                SETOPCMD_EXCEPT => {
                    setopcmd = c"Except".as_ptr();
                }
                SETOPCMD_EXCEPT_ALL => {
                    setopcmd = c"Except All".as_ptr();
                }
                _ => {
                    setopcmd = c"???".as_ptr();
                }
            }
            if (*es).format == EXPLAIN_FORMAT_TEXT {
                appendStringInfo!((*es).str_, " %s", setopcmd);
            } else {
                ExplainPropertyText(c"Command".as_ptr(), setopcmd, es);
            }
        }
        _ => {}
    }

    if (*es).costs {
        if (*es).format == EXPLAIN_FORMAT_TEXT {
            appendStringInfo!(
                (*es).str_,
                "  (cost=%.2f..%.2f rows=%.0f width=%d)",
                (*plan).startup_cost,
                (*plan).total_cost,
                (*plan).plan_rows,
                (*plan).plan_width
            );
        } else {
            ExplainPropertyFloat(
                c"Startup Cost".as_ptr(),
                null(),
                (*plan).startup_cost,
                2,
                es,
            );
            ExplainPropertyFloat(c"Total Cost".as_ptr(), null(), (*plan).total_cost, 2, es);
            ExplainPropertyFloat(c"Plan Rows".as_ptr(), null(), (*plan).plan_rows, 0, es);
            ExplainPropertyInteger(
                c"Plan Width".as_ptr(),
                null(),
                (*plan).plan_width as int64,
                es,
            );
        }
    }

    /*
     * We have to forcibly clean up the instrumentation state because we
     * haven't done ExecutorEnd yet.  This is pretty grotty ...
     *
     * Note: contrib/auto_explain could cause instrumentation to be set up
     * even though we didn't ask for it here.  Be careful not to print any
     * instrumentation results the user didn't ask for.  But we do the
     * InstrEndLoop call anyway, if possible, to reduce the number of cases
     * auto_explain has to contend with.
     */
    if !(*planstate).instrument.is_null() {
        InstrEndLoop((*planstate).instrument);
    }

    if (*es).analyze
        && !(*planstate).instrument.is_null()
        && (*(*planstate).instrument).nloops > 0 as c_double
    {
        let instr: *mut NodeInstrumentation = (*planstate).instrument;
        let nloops: c_double = (*instr).nloops;
        let startup_ms: c_double = INSTR_TIME_GET_MILLISEC((*instr).startup) / nloops;
        let total_ms: c_double = INSTR_TIME_GET_MILLISEC((*instr).instr.total) / nloops;
        let rows: c_double = (*instr).ntuples / nloops;

        if (*es).format == EXPLAIN_FORMAT_TEXT {
            appendStringInfoString((*es).str_, c" (actual ".as_ptr());

            if (*es).timing {
                appendStringInfo!((*es).str_, "time=%.3f..%.3f ", startup_ms, total_ms);
            }

            appendStringInfo!((*es).str_, "rows=%.2f loops=%.0f)", rows, nloops);
        } else {
            if (*es).timing {
                ExplainPropertyFloat(
                    c"Actual Startup Time".as_ptr(),
                    c"ms".as_ptr(),
                    startup_ms,
                    3,
                    es,
                );
                ExplainPropertyFloat(
                    c"Actual Total Time".as_ptr(),
                    c"ms".as_ptr(),
                    total_ms,
                    3,
                    es,
                );
            }
            ExplainPropertyFloat(c"Actual Rows".as_ptr(), null(), rows, 2, es);
            ExplainPropertyFloat(c"Actual Loops".as_ptr(), null(), nloops, 0, es);
        }
    } else if (*es).analyze {
        if (*es).format == EXPLAIN_FORMAT_TEXT {
            appendStringInfoString((*es).str_, c" (never executed)".as_ptr());
        } else {
            if (*es).timing {
                ExplainPropertyFloat(c"Actual Startup Time".as_ptr(), c"ms".as_ptr(), 0.0, 3, es);
                ExplainPropertyFloat(c"Actual Total Time".as_ptr(), c"ms".as_ptr(), 0.0, 3, es);
            }
            ExplainPropertyFloat(c"Actual Rows".as_ptr(), null(), 0.0, 0, es);
            ExplainPropertyFloat(c"Actual Loops".as_ptr(), null(), 0.0, 0, es);
        }
    }

    /* in text format, first line ends here */
    if (*es).format == EXPLAIN_FORMAT_TEXT {
        appendStringInfoChar((*es).str_, b'\n' as c_char);
    }

    isdisabled = plan_is_disabled(plan);
    if (*es).format != EXPLAIN_FORMAT_TEXT || isdisabled {
        ExplainPropertyBool(c"Disabled".as_ptr(), isdisabled, es);
    }

    /* prepare per-worker general execution details */
    if !(*es).workers_state.is_null() && (*es).verbose {
        let w: *mut WorkerNodeInstrumentation = (*planstate).worker_instrument;

        let mut n: c_int = 0;
        while n < (*w).num_workers {
            let instrument: *mut NodeInstrumentation =
                (&raw mut (*w).instrument as *mut NodeInstrumentation).offset(n as isize);
            let nloops: c_double = (*instrument).nloops;
            let startup_ms: c_double;
            let total_ms: c_double;
            let rows: c_double;

            if nloops <= 0 as c_double {
                n += 1;
                continue;
            }
            startup_ms = INSTR_TIME_GET_MILLISEC((*instrument).startup) / nloops;
            total_ms = INSTR_TIME_GET_MILLISEC((*instrument).instr.total) / nloops;
            rows = (*instrument).ntuples / nloops;

            ExplainOpenWorker(n, es);

            if (*es).format == EXPLAIN_FORMAT_TEXT {
                ExplainIndentText(es);
                appendStringInfoString((*es).str_, c"actual ".as_ptr());
                if (*es).timing {
                    appendStringInfo!((*es).str_, "time=%.3f..%.3f ", startup_ms, total_ms);
                }

                appendStringInfo!((*es).str_, "rows=%.2f loops=%.0f\n", rows, nloops);
            } else {
                if (*es).timing {
                    ExplainPropertyFloat(
                        c"Actual Startup Time".as_ptr(),
                        c"ms".as_ptr(),
                        startup_ms,
                        3,
                        es,
                    );
                    ExplainPropertyFloat(
                        c"Actual Total Time".as_ptr(),
                        c"ms".as_ptr(),
                        total_ms,
                        3,
                        es,
                    );
                }

                ExplainPropertyFloat(c"Actual Rows".as_ptr(), null(), rows, 2, es);
                ExplainPropertyFloat(c"Actual Loops".as_ptr(), null(), nloops, 0, es);
            }

            ExplainCloseWorker(n, es);
            n += 1;
        }
    }

    /* target list */
    if (*es).verbose {
        show_plan_tlist(planstate, ancestors, es);
    }

    /* unique join */
    match nodeTag(plan) {
        T_NestLoop | T_MergeJoin | T_HashJoin => {
            /* try not to be too chatty about this in text mode */
            if (*es).format != EXPLAIN_FORMAT_TEXT
                || ((*es).verbose && (*(plan as *mut Join)).inner_unique)
            {
                ExplainPropertyBool(
                    c"Inner Unique".as_ptr(),
                    (*(plan as *mut Join)).inner_unique,
                    es,
                );
            }
        }
        _ => {}
    }

    /* quals, sort keys, etc */
    match nodeTag(plan) {
        T_IndexScan => {
            show_scan_qual(
                (*(plan as *mut IndexScan)).indexqualorig,
                c"Index Cond".as_ptr(),
                planstate,
                ancestors,
                es,
            );
            if !(*(plan as *mut IndexScan)).indexqualorig.is_null() {
                show_instrumentation_count(
                    c"Rows Removed by Index Recheck".as_ptr(),
                    2,
                    planstate,
                    es,
                );
            }
            show_scan_qual(
                (*(plan as *mut IndexScan)).indexorderbyorig,
                c"Order By".as_ptr(),
                planstate,
                ancestors,
                es,
            );
            show_scan_qual((*plan).qual, c"Filter".as_ptr(), planstate, ancestors, es);
            if !(*plan).qual.is_null() {
                show_instrumentation_count(c"Rows Removed by Filter".as_ptr(), 1, planstate, es);
            }
            show_indexsearches_info(planstate, es);
        }
        T_IndexOnlyScan => {
            show_scan_qual(
                (*(plan as *mut IndexOnlyScan)).indexqual,
                c"Index Cond".as_ptr(),
                planstate,
                ancestors,
                es,
            );
            if !(*(plan as *mut IndexOnlyScan)).recheckqual.is_null() {
                show_instrumentation_count(
                    c"Rows Removed by Index Recheck".as_ptr(),
                    2,
                    planstate,
                    es,
                );
            }
            show_scan_qual(
                (*(plan as *mut IndexOnlyScan)).indexorderby,
                c"Order By".as_ptr(),
                planstate,
                ancestors,
                es,
            );
            show_scan_qual((*plan).qual, c"Filter".as_ptr(), planstate, ancestors, es);
            if !(*plan).qual.is_null() {
                show_instrumentation_count(c"Rows Removed by Filter".as_ptr(), 1, planstate, es);
            }
            if (*es).analyze {
                ExplainPropertyFloat(
                    c"Heap Fetches".as_ptr(),
                    null(),
                    (*(*planstate).instrument).ntuples2,
                    0,
                    es,
                );
            }
            show_indexsearches_info(planstate, es);
        }
        T_BitmapIndexScan => {
            show_scan_qual(
                (*(plan as *mut BitmapIndexScan)).indexqualorig,
                c"Index Cond".as_ptr(),
                planstate,
                ancestors,
                es,
            );
            show_indexsearches_info(planstate, es);
        }
        T_BitmapHeapScan => {
            show_scan_qual(
                (*(plan as *mut BitmapHeapScan)).bitmapqualorig,
                c"Recheck Cond".as_ptr(),
                planstate,
                ancestors,
                es,
            );
            if !(*(plan as *mut BitmapHeapScan)).bitmapqualorig.is_null() {
                show_instrumentation_count(
                    c"Rows Removed by Index Recheck".as_ptr(),
                    2,
                    planstate,
                    es,
                );
            }
            show_scan_qual((*plan).qual, c"Filter".as_ptr(), planstate, ancestors, es);
            if !(*plan).qual.is_null() {
                show_instrumentation_count(c"Rows Removed by Filter".as_ptr(), 1, planstate, es);
            }
            show_tidbitmap_info(planstate as *mut BitmapHeapScanState, es);
            show_scan_io_usage(planstate as *mut ScanState, es);
        }
        /*
         * The C's T_SampleScan case falls through to the T_SeqScan group;
         * here it is one or-pattern, with SampleScan's own call first under
         * a test of the tag.
         */
        T_SampleScan
        | T_SeqScan
        | T_ValuesScan
        | T_CteScan
        | T_NamedTuplestoreScan
        | T_WorkTableScan
        | T_SubqueryScan => {
            if nodeTag(plan) == T_SampleScan {
                show_tablesample(
                    (*(plan as *mut SampleScan)).tablesample,
                    planstate,
                    ancestors,
                    es,
                );
                /* fall through to print additional fields the same as SeqScan */
            }
            show_scan_qual((*plan).qual, c"Filter".as_ptr(), planstate, ancestors, es);
            if !(*plan).qual.is_null() {
                show_instrumentation_count(c"Rows Removed by Filter".as_ptr(), 1, planstate, es);
            }
            if IsA(plan, T_CteScan) {
                show_ctescan_info(
                    castNode::<CteScanState, PlanState>(T_CteScanState, planstate),
                    es,
                );
            }
            show_scan_io_usage(planstate as *mut ScanState, es);
        }
        T_Gather => {
            let gather: *mut Gather = plan as *mut Gather;

            show_scan_qual((*plan).qual, c"Filter".as_ptr(), planstate, ancestors, es);
            if !(*plan).qual.is_null() {
                show_instrumentation_count(c"Rows Removed by Filter".as_ptr(), 1, planstate, es);
            }
            ExplainPropertyInteger(
                c"Workers Planned".as_ptr(),
                null(),
                (*gather).num_workers as int64,
                es,
            );

            if (*es).analyze {
                let nworkers: c_int;

                nworkers = (*(planstate as *mut GatherState)).nworkers_launched;
                ExplainPropertyInteger(c"Workers Launched".as_ptr(), null(), nworkers as int64, es);
            }

            if (*gather).single_copy || (*es).format != EXPLAIN_FORMAT_TEXT {
                ExplainPropertyBool(c"Single Copy".as_ptr(), (*gather).single_copy, es);
            }
        }
        T_GatherMerge => {
            let gm: *mut GatherMerge = plan as *mut GatherMerge;

            show_scan_qual((*plan).qual, c"Filter".as_ptr(), planstate, ancestors, es);
            if !(*plan).qual.is_null() {
                show_instrumentation_count(c"Rows Removed by Filter".as_ptr(), 1, planstate, es);
            }
            ExplainPropertyInteger(
                c"Workers Planned".as_ptr(),
                null(),
                (*gm).num_workers as int64,
                es,
            );

            if (*es).analyze {
                let nworkers: c_int;

                nworkers = (*(planstate as *mut GatherMergeState)).nworkers_launched;
                ExplainPropertyInteger(c"Workers Launched".as_ptr(), null(), nworkers as int64, es);
            }
        }
        T_FunctionScan => {
            if (*es).verbose {
                let mut fexprs: *mut List = NIL;
                let mut lc: *mut ListCell;

                foreach!(lc, (*(plan as *mut FunctionScan)).functions, {
                    let rtfunc: *mut RangeTblFunction = *lfirst(lc) as *mut RangeTblFunction;

                    fexprs = lappend(fexprs, (*rtfunc).funcexpr as *mut c_void);
                });
                /* We rely on show_expression to insert commas as needed */
                show_expression(
                    fexprs as *mut Node,
                    c"Function Call".as_ptr(),
                    planstate,
                    ancestors,
                    (*es).verbose,
                    es,
                );
            }
            show_scan_qual((*plan).qual, c"Filter".as_ptr(), planstate, ancestors, es);
            if !(*plan).qual.is_null() {
                show_instrumentation_count(c"Rows Removed by Filter".as_ptr(), 1, planstate, es);
            }
        }
        T_TableFuncScan => {
            if (*es).verbose {
                let tablefunc: *mut TableFunc = (*(plan as *mut TableFuncScan)).tablefunc;

                show_expression(
                    tablefunc as *mut Node,
                    c"Table Function Call".as_ptr(),
                    planstate,
                    ancestors,
                    (*es).verbose,
                    es,
                );
            }
            show_scan_qual((*plan).qual, c"Filter".as_ptr(), planstate, ancestors, es);
            if !(*plan).qual.is_null() {
                show_instrumentation_count(c"Rows Removed by Filter".as_ptr(), 1, planstate, es);
            }
            show_table_func_scan_info(
                castNode::<TableFuncScanState, PlanState>(T_TableFuncScanState, planstate),
                es,
            );
        }
        T_TidScan => {
            /*
             * The tidquals list has OR semantics, so be sure to show it
             * as an OR condition.
             */
            let mut tidquals: *mut List = (*(plan as *mut TidScan)).tidquals;

            if list_length(tidquals) > 1 {
                tidquals = list_make1(make_orclause(tidquals));
            }
            show_scan_qual(tidquals, c"TID Cond".as_ptr(), planstate, ancestors, es);
            show_scan_qual((*plan).qual, c"Filter".as_ptr(), planstate, ancestors, es);
            if !(*plan).qual.is_null() {
                show_instrumentation_count(c"Rows Removed by Filter".as_ptr(), 1, planstate, es);
            }
        }
        T_TidRangeScan => {
            /*
             * The tidrangequals list has AND semantics, so be sure to
             * show it as an AND condition.
             */
            let mut tidquals: *mut List = (*(plan as *mut TidRangeScan)).tidrangequals;

            if list_length(tidquals) > 1 {
                tidquals = list_make1(make_andclause(tidquals));
            }
            show_scan_qual(tidquals, c"TID Cond".as_ptr(), planstate, ancestors, es);
            show_scan_qual((*plan).qual, c"Filter".as_ptr(), planstate, ancestors, es);
            if !(*plan).qual.is_null() {
                show_instrumentation_count(c"Rows Removed by Filter".as_ptr(), 1, planstate, es);
            }
            show_scan_io_usage(planstate as *mut ScanState, es);
        }
        T_ForeignScan => {
            show_scan_qual((*plan).qual, c"Filter".as_ptr(), planstate, ancestors, es);
            if !(*plan).qual.is_null() {
                show_instrumentation_count(c"Rows Removed by Filter".as_ptr(), 1, planstate, es);
            }
            show_foreignscan_info(planstate as *mut ForeignScanState, es);
        }
        T_CustomScan => {
            let css: *mut CustomScanState = planstate as *mut CustomScanState;

            show_scan_qual((*plan).qual, c"Filter".as_ptr(), planstate, ancestors, es);
            if !(*plan).qual.is_null() {
                show_instrumentation_count(c"Rows Removed by Filter".as_ptr(), 1, planstate, es);
            }
            if (*(*css).methods).ExplainCustomScan.is_some() {
                (*(*css).methods).ExplainCustomScan.unwrap_unchecked()(css, ancestors, es);
            }
        }
        T_NestLoop => {
            show_upper_qual(
                (*(plan as *mut NestLoop)).join.joinqual,
                c"Join Filter".as_ptr(),
                planstate,
                ancestors,
                es,
            );
            if !(*(plan as *mut NestLoop)).join.joinqual.is_null() {
                show_instrumentation_count(
                    c"Rows Removed by Join Filter".as_ptr(),
                    1,
                    planstate,
                    es,
                );
            }
            show_upper_qual((*plan).qual, c"Filter".as_ptr(), planstate, ancestors, es);
            if !(*plan).qual.is_null() {
                show_instrumentation_count(c"Rows Removed by Filter".as_ptr(), 2, planstate, es);
            }
        }
        T_MergeJoin => {
            show_upper_qual(
                (*(plan as *mut MergeJoin)).mergeclauses,
                c"Merge Cond".as_ptr(),
                planstate,
                ancestors,
                es,
            );
            show_upper_qual(
                (*(plan as *mut MergeJoin)).join.joinqual,
                c"Join Filter".as_ptr(),
                planstate,
                ancestors,
                es,
            );
            if !(*(plan as *mut MergeJoin)).join.joinqual.is_null() {
                show_instrumentation_count(
                    c"Rows Removed by Join Filter".as_ptr(),
                    1,
                    planstate,
                    es,
                );
            }
            show_upper_qual((*plan).qual, c"Filter".as_ptr(), planstate, ancestors, es);
            if !(*plan).qual.is_null() {
                show_instrumentation_count(c"Rows Removed by Filter".as_ptr(), 2, planstate, es);
            }
        }
        T_HashJoin => {
            show_upper_qual(
                (*(plan as *mut HashJoin)).hashclauses,
                c"Hash Cond".as_ptr(),
                planstate,
                ancestors,
                es,
            );
            show_upper_qual(
                (*(plan as *mut HashJoin)).join.joinqual,
                c"Join Filter".as_ptr(),
                planstate,
                ancestors,
                es,
            );
            if !(*(plan as *mut HashJoin)).join.joinqual.is_null() {
                show_instrumentation_count(
                    c"Rows Removed by Join Filter".as_ptr(),
                    1,
                    planstate,
                    es,
                );
            }
            show_upper_qual((*plan).qual, c"Filter".as_ptr(), planstate, ancestors, es);
            if !(*plan).qual.is_null() {
                show_instrumentation_count(c"Rows Removed by Filter".as_ptr(), 2, planstate, es);
            }
        }
        T_Agg => {
            show_agg_keys(
                castNode::<AggState, PlanState>(T_AggState, planstate),
                ancestors,
                es,
            );
            show_upper_qual((*plan).qual, c"Filter".as_ptr(), planstate, ancestors, es);
            show_hashagg_info(planstate as *mut AggState, es);
            if !(*plan).qual.is_null() {
                show_instrumentation_count(c"Rows Removed by Filter".as_ptr(), 1, planstate, es);
            }
        }
        T_WindowAgg => {
            show_window_def(
                castNode::<WindowAggState, PlanState>(T_WindowAggState, planstate),
                ancestors,
                es,
            );
            show_upper_qual(
                (*(plan as *mut WindowAgg)).runConditionOrig,
                c"Run Condition".as_ptr(),
                planstate,
                ancestors,
                es,
            );
            show_upper_qual((*plan).qual, c"Filter".as_ptr(), planstate, ancestors, es);
            if !(*plan).qual.is_null() {
                show_instrumentation_count(c"Rows Removed by Filter".as_ptr(), 1, planstate, es);
            }
            show_windowagg_info(
                castNode::<WindowAggState, PlanState>(T_WindowAggState, planstate),
                es,
            );
        }
        T_Group => {
            show_group_keys(
                castNode::<GroupState, PlanState>(T_GroupState, planstate),
                ancestors,
                es,
            );
            show_upper_qual((*plan).qual, c"Filter".as_ptr(), planstate, ancestors, es);
            if !(*plan).qual.is_null() {
                show_instrumentation_count(c"Rows Removed by Filter".as_ptr(), 1, planstate, es);
            }
        }
        T_Sort => {
            show_sort_keys(
                castNode::<SortState, PlanState>(T_SortState, planstate),
                ancestors,
                es,
            );
            show_sort_info(castNode::<SortState, PlanState>(T_SortState, planstate), es);
        }
        T_IncrementalSort => {
            show_incremental_sort_keys(
                castNode::<IncrementalSortState, PlanState>(T_IncrementalSortState, planstate),
                ancestors,
                es,
            );
            show_incremental_sort_info(
                castNode::<IncrementalSortState, PlanState>(T_IncrementalSortState, planstate),
                es,
            );
        }
        T_MergeAppend => {
            show_merge_append_keys(
                castNode::<MergeAppendState, PlanState>(T_MergeAppendState, planstate),
                ancestors,
                es,
            );
        }
        T_Result => {
            show_result_replacement_info(castNode::<Result, Plan>(T_Result, plan), es);
            show_upper_qual(
                (*(plan as *mut Result)).resconstantqual as *mut List,
                c"One-Time Filter".as_ptr(),
                planstate,
                ancestors,
                es,
            );
            show_upper_qual((*plan).qual, c"Filter".as_ptr(), planstate, ancestors, es);
            if !(*plan).qual.is_null() {
                show_instrumentation_count(c"Rows Removed by Filter".as_ptr(), 1, planstate, es);
            }
        }
        T_ModifyTable => {
            show_modifytable_info(
                castNode::<ModifyTableState, PlanState>(T_ModifyTableState, planstate),
                ancestors,
                es,
            );
        }
        T_Hash => {
            show_hash_info(castNode::<HashState, PlanState>(T_HashState, planstate), es);
        }
        T_Material => {
            show_material_info(
                castNode::<MaterialState, PlanState>(T_MaterialState, planstate),
                es,
            );
        }
        T_Memoize => {
            show_memoize_info(
                castNode::<MemoizeState, PlanState>(T_MemoizeState, planstate),
                ancestors,
                es,
            );
        }
        T_RecursiveUnion => {
            show_recursive_union_info(
                castNode::<RecursiveUnionState, PlanState>(T_RecursiveUnionState, planstate),
                es,
            );
        }
        _ => {}
    }

    /*
     * Prepare per-worker JIT instrumentation.  As with the overall JIT
     * summary, this is printed only if printing costs is enabled.
     */
    if !(*es).workers_state.is_null() && (*es).costs && (*es).verbose {
        let w: *mut SharedJitInstrumentation = (*planstate).worker_jit_instrument;

        if !w.is_null() {
            let mut n: c_int = 0;
            while n < (*w).num_workers {
                ExplainOpenWorker(n, es);
                ExplainPrintJIT(
                    es,
                    (*(*planstate).state).es_jit_flags,
                    (&raw mut (*w).jit_instr as *mut JitInstrumentation).offset(n as isize),
                );
                ExplainCloseWorker(n, es);
                n += 1;
            }
        }
    }

    /* Show buffer/WAL usage */
    if (*es).buffers && !(*planstate).instrument.is_null() {
        show_buffer_usage(es, &raw const (*(*planstate).instrument).instr.bufusage);
    }
    if (*es).wal && !(*planstate).instrument.is_null() {
        show_wal_usage(es, &raw const (*(*planstate).instrument).instr.walusage);
    }

    /* Prepare per-worker buffer/WAL usage */
    if !(*es).workers_state.is_null() && ((*es).buffers || (*es).wal) && (*es).verbose {
        let w: *mut WorkerNodeInstrumentation = (*planstate).worker_instrument;

        let mut n: c_int = 0;
        while n < (*w).num_workers {
            let instrument: *mut NodeInstrumentation =
                (&raw mut (*w).instrument as *mut NodeInstrumentation).offset(n as isize);
            let nloops: c_double = (*instrument).nloops;

            if nloops <= 0 as c_double {
                n += 1;
                continue;
            }

            ExplainOpenWorker(n, es);
            if (*es).buffers {
                show_buffer_usage(es, &raw const (*instrument).instr.bufusage);
            }
            if (*es).wal {
                show_wal_usage(es, &raw const (*instrument).instr.walusage);
            }
            ExplainCloseWorker(n, es);
            n += 1;
        }
    }

    /* Show per-worker details for this plan node, then pop that stack */
    if !(*es).workers_state.is_null() {
        ExplainFlushWorkersState(es);
    }
    (*es).workers_state = save_workers_state;

    /* Allow plugins to print additional information */
    if (&raw const explain_per_node_hook).read().is_some() {
        (&raw const explain_per_node_hook).read().unwrap_unchecked()(
            planstate,
            ancestors,
            relationship,
            plan_name,
            es,
        );
    }

    /*
     * If partition pruning was done during executor initialization, the
     * number of child plans we'll display below will be less than the number
     * of subplans that was specified in the plan.  To make this a bit less
     * mysterious, emit an indication that this happened.  Note that this
     * field is emitted now because we want it to be a property of the parent
     * node; it *cannot* be emitted within the Plans sub-node we'll open next.
     */
    match nodeTag(plan) {
        T_Append => {
            ExplainMissingMembers(
                (*(planstate as *mut AppendState)).as_nplans,
                list_length((*(plan as *mut Append)).appendplans),
                es,
            );
        }
        T_MergeAppend => {
            ExplainMissingMembers(
                (*(planstate as *mut MergeAppendState)).ms_nplans,
                list_length((*(plan as *mut MergeAppend)).mergeplans),
                es,
            );
        }
        _ => {}
    }

    /* Get ready to display the child plans */
    haschildren = !(*planstate).initPlan.is_null()
        || !outerPlanState(planstate).is_null()
        || !innerPlanState(planstate).is_null()
        || IsA(plan, T_Append)
        || IsA(plan, T_MergeAppend)
        || IsA(plan, T_BitmapAnd)
        || IsA(plan, T_BitmapOr)
        || IsA(plan, T_SubqueryScan)
        || (IsA(planstate, T_CustomScanState)
            && (*(planstate as *mut CustomScanState)).custom_ps != NIL)
        || !(*planstate).subPlan.is_null();
    if haschildren {
        ExplainOpenGroup(c"Plans".as_ptr(), c"Plans".as_ptr(), false, es);
        /* Pass current Plan as head of ancestors list for children */
        ancestors = lcons(plan as *mut c_void, ancestors);
    }

    /* initPlan-s */
    if !(*planstate).initPlan.is_null() {
        ExplainSubPlans((*planstate).initPlan, ancestors, c"InitPlan".as_ptr(), es);
    }

    /* lefttree */
    if !outerPlanState(planstate).is_null() {
        ExplainNode(
            outerPlanState(planstate),
            ancestors,
            c"Outer".as_ptr(),
            null(),
            es,
        );
    }

    /* righttree */
    if !innerPlanState(planstate).is_null() {
        ExplainNode(
            innerPlanState(planstate),
            ancestors,
            c"Inner".as_ptr(),
            null(),
            es,
        );
    }

    /* special child plans */
    match nodeTag(plan) {
        T_Append => {
            ExplainMemberNodes(
                (*(planstate as *mut AppendState)).appendplans,
                (*(planstate as *mut AppendState)).as_nplans,
                ancestors,
                es,
            );
        }
        T_MergeAppend => {
            ExplainMemberNodes(
                (*(planstate as *mut MergeAppendState)).mergeplans,
                (*(planstate as *mut MergeAppendState)).ms_nplans,
                ancestors,
                es,
            );
        }
        T_BitmapAnd => {
            ExplainMemberNodes(
                (*(planstate as *mut BitmapAndState)).bitmapplans,
                (*(planstate as *mut BitmapAndState)).nplans,
                ancestors,
                es,
            );
        }
        T_BitmapOr => {
            ExplainMemberNodes(
                (*(planstate as *mut BitmapOrState)).bitmapplans,
                (*(planstate as *mut BitmapOrState)).nplans,
                ancestors,
                es,
            );
        }
        T_SubqueryScan => {
            ExplainNode(
                (*(planstate as *mut SubqueryScanState)).subplan,
                ancestors,
                c"Subquery".as_ptr(),
                null(),
                es,
            );
        }
        T_CustomScan => {
            ExplainCustomChildren(planstate as *mut CustomScanState, ancestors, es);
        }
        _ => {}
    }

    /* subPlan-s */
    if !(*planstate).subPlan.is_null() {
        ExplainSubPlans((*planstate).subPlan, ancestors, c"SubPlan".as_ptr(), es);
    }

    /* end of child plans */
    if haschildren {
        #[allow(unused_assignments)] /* the C assigns it too, and reads it no more */
        {
            ancestors = list_delete_first(ancestors);
        }
        ExplainCloseGroup(c"Plans".as_ptr(), c"Plans".as_ptr(), false, es);
    }

    /* in text format, undo whatever indentation we added */
    if (*es).format == EXPLAIN_FORMAT_TEXT {
        (*es).indent = save_indent;
    }

    ExplainCloseGroup(
        c"Plan".as_ptr(),
        if !relationship.is_null() {
            null()
        } else {
            c"Plan".as_ptr()
        },
        true,
        es,
    );
}

/*
 * Show the targetlist of a plan node
 */
unsafe fn show_plan_tlist(planstate: *mut PlanState, ancestors: *mut List, es: *mut ExplainState) {
    let plan: *mut Plan = (*planstate).plan;
    let context: *mut List;
    let mut result: *mut List = NIL;
    let useprefix: bool;
    let mut lc: *mut ListCell;

    /* No work if empty tlist (this occurs eg in bitmap indexscans) */
    if (*plan).targetlist == NIL {
        return;
    }
    /* The tlist of an Append isn't real helpful, so suppress it */
    if IsA(plan, T_Append) {
        return;
    }
    /* Likewise for MergeAppend and RecursiveUnion */
    if IsA(plan, T_MergeAppend) {
        return;
    }
    if IsA(plan, T_RecursiveUnion) {
        return;
    }

    /*
     * Likewise for ForeignScan that executes a direct INSERT/UPDATE/DELETE
     *
     * Note: the tlist for a ForeignScan that executes a direct INSERT/UPDATE
     * might contain subplan output expressions that are confusing in this
     * context.  The tlist for a ForeignScan that executes a direct UPDATE/
     * DELETE always contains "junk" target columns to identify the exact row
     * to update or delete, which would be confusing in this context.  So, we
     * suppress it in all the cases.
     */
    if IsA(plan, T_ForeignScan) && (*(plan as *mut ForeignScan)).operation != CMD_SELECT {
        return;
    }

    /* Set up deparsing context */
    context = set_deparse_context_plan((*es).deparse_cxt, plan, ancestors);
    useprefix = (*es).rtable_size > 1;

    /* Deparse each result column (we now include resjunk ones) */
    foreach!(lc, (*plan).targetlist, {
        let tle: *mut TargetEntry = *lfirst(lc) as *mut TargetEntry;

        result = lappend(
            result,
            deparse_expression((*tle).expr as *mut Node, context, useprefix, false) as *mut c_void,
        );
    });

    /* Print results */
    ExplainPropertyList(c"Output".as_ptr(), result, es);
}

/*
 * Show a generic expression
 */
unsafe fn show_expression(
    node: *mut Node,
    qlabel: *const c_char,
    planstate: *mut PlanState,
    ancestors: *mut List,
    useprefix: bool,
    es: *mut ExplainState,
) {
    let context: *mut List;
    let exprstr: *mut c_char;

    /* Set up deparsing context */
    context = set_deparse_context_plan((*es).deparse_cxt, (*planstate).plan, ancestors);

    /* Deparse the expression */
    exprstr = deparse_expression(node, context, useprefix, false);

    /* And add to es->str */
    ExplainPropertyText(qlabel, exprstr, es);
}

/*
 * Show a qualifier expression (which is a List with implicit AND semantics)
 */
unsafe fn show_qual(
    qual: *mut List,
    qlabel: *const c_char,
    planstate: *mut PlanState,
    ancestors: *mut List,
    useprefix: bool,
    es: *mut ExplainState,
) {
    let node: *mut Node;

    /* No work if empty qual */
    if qual == NIL {
        return;
    }

    /* Convert AND list to explicit AND */
    node = make_ands_explicit(qual) as *mut Node;

    /* And show it */
    show_expression(node, qlabel, planstate, ancestors, useprefix, es);
}

/*
 * Show a qualifier expression for a scan plan node
 */
unsafe fn show_scan_qual(
    qual: *mut List,
    qlabel: *const c_char,
    planstate: *mut PlanState,
    ancestors: *mut List,
    es: *mut ExplainState,
) {
    let useprefix: bool;

    useprefix = IsA((*planstate).plan, T_SubqueryScan) || (*es).verbose;
    show_qual(qual, qlabel, planstate, ancestors, useprefix, es);
}

/*
 * Show a qualifier expression for an upper-level plan node
 */
unsafe fn show_upper_qual(
    qual: *mut List,
    qlabel: *const c_char,
    planstate: *mut PlanState,
    ancestors: *mut List,
    es: *mut ExplainState,
) {
    let useprefix: bool;

    useprefix = (*es).rtable_size > 1 || (*es).verbose;
    show_qual(qual, qlabel, planstate, ancestors, useprefix, es);
}

/*
 * Show the sort keys for a Sort node.
 */
unsafe fn show_sort_keys(sortstate: *mut SortState, ancestors: *mut List, es: *mut ExplainState) {
    let plan: *mut Sort = (*sortstate).ss.ps.plan as *mut Sort;

    show_sort_group_keys(
        sortstate as *mut PlanState,
        c"Sort Key".as_ptr(),
        (*plan).numCols,
        0,
        (*plan).sortColIdx,
        (*plan).sortOperators,
        (*plan).collations,
        (*plan).nullsFirst,
        ancestors,
        es,
    );
}

/*
 * Show the sort keys for an IncrementalSort node.
 */
unsafe fn show_incremental_sort_keys(
    incrsortstate: *mut IncrementalSortState,
    ancestors: *mut List,
    es: *mut ExplainState,
) {
    let plan: *mut IncrementalSort = (*incrsortstate).ss.ps.plan as *mut IncrementalSort;

    show_sort_group_keys(
        incrsortstate as *mut PlanState,
        c"Sort Key".as_ptr(),
        (*plan).sort.numCols,
        (*plan).nPresortedCols,
        (*plan).sort.sortColIdx,
        (*plan).sort.sortOperators,
        (*plan).sort.collations,
        (*plan).sort.nullsFirst,
        ancestors,
        es,
    );
}

/*
 * Likewise, for a MergeAppend node.
 */
unsafe fn show_merge_append_keys(
    mstate: *mut MergeAppendState,
    ancestors: *mut List,
    es: *mut ExplainState,
) {
    let plan: *mut MergeAppend = (*mstate).ps.plan as *mut MergeAppend;

    show_sort_group_keys(
        mstate as *mut PlanState,
        c"Sort Key".as_ptr(),
        (*plan).numCols,
        0,
        (*plan).sortColIdx,
        (*plan).sortOperators,
        (*plan).collations,
        (*plan).nullsFirst,
        ancestors,
        es,
    );
}

/*
 * Show the grouping keys for an Agg node.
 */
unsafe fn show_agg_keys(astate: *mut AggState, mut ancestors: *mut List, es: *mut ExplainState) {
    let plan: *mut Agg = (*astate).ss.ps.plan as *mut Agg;

    if (*plan).numCols > 0 || !(*plan).groupingSets.is_null() {
        /* The key columns refer to the tlist of the child plan */
        ancestors = lcons(plan as *mut c_void, ancestors);

        if !(*plan).groupingSets.is_null() {
            show_grouping_sets(outerPlanState(astate), plan, ancestors, es);
        } else {
            show_sort_group_keys(
                outerPlanState(astate),
                c"Group Key".as_ptr(),
                (*plan).numCols,
                0,
                (*plan).grpColIdx,
                null_mut(),
                null_mut(),
                null_mut(),
                ancestors,
                es,
            );
        }

        #[allow(unused_assignments)] /* the C assigns it too, and reads it no more */
        {
            ancestors = list_delete_first(ancestors);
        }
    }
}

unsafe fn show_grouping_sets(
    planstate: *mut PlanState,
    agg: *mut Agg,
    ancestors: *mut List,
    es: *mut ExplainState,
) {
    let context: *mut List;
    let useprefix: bool;
    let mut lc: *mut ListCell;

    /* Set up deparsing context */
    context = set_deparse_context_plan((*es).deparse_cxt, (*planstate).plan, ancestors);
    useprefix = (*es).rtable_size > 1 || (*es).verbose;

    ExplainOpenGroup(
        c"Grouping Sets".as_ptr(),
        c"Grouping Sets".as_ptr(),
        false,
        es,
    );

    show_grouping_set_keys(
        planstate,
        agg,
        null_mut(),
        context,
        useprefix,
        ancestors,
        es,
    );

    foreach!(lc, (*agg).chain, {
        let aggnode: *mut Agg = *lfirst(lc) as *mut Agg;
        let sortnode: *mut Sort = (*aggnode).plan.lefttree as *mut Sort;

        show_grouping_set_keys(
            planstate, aggnode, sortnode, context, useprefix, ancestors, es,
        );
    });

    ExplainCloseGroup(
        c"Grouping Sets".as_ptr(),
        c"Grouping Sets".as_ptr(),
        false,
        es,
    );
}

unsafe fn show_grouping_set_keys(
    planstate: *mut PlanState,
    aggnode: *mut Agg,
    sortnode: *mut Sort,
    context: *mut List,
    useprefix: bool,
    ancestors: *mut List,
    es: *mut ExplainState,
) {
    pg_func!(show_grouping_set_keys);
    let plan: *mut Plan = (*planstate).plan;
    let mut exprstr: *mut c_char;
    let mut lc: *mut ListCell;
    let gsets: *mut List = (*aggnode).groupingSets;
    let keycols: *mut AttrNumber = (*aggnode).grpColIdx;
    let keyname: *const c_char;
    let keysetname: *const c_char;

    if (*aggnode).aggstrategy == AGG_HASHED || (*aggnode).aggstrategy == AGG_MIXED {
        keyname = c"Hash Key".as_ptr();
        keysetname = c"Hash Keys".as_ptr();
    } else {
        keyname = c"Group Key".as_ptr();
        keysetname = c"Group Keys".as_ptr();
    }

    ExplainOpenGroup(c"Grouping Set".as_ptr(), null(), true, es);

    if !sortnode.is_null() {
        show_sort_group_keys(
            planstate,
            c"Sort Key".as_ptr(),
            (*sortnode).numCols,
            0,
            (*sortnode).sortColIdx,
            (*sortnode).sortOperators,
            (*sortnode).collations,
            (*sortnode).nullsFirst,
            ancestors,
            es,
        );
        if (*es).format == EXPLAIN_FORMAT_TEXT {
            (*es).indent = (*es).indent.wrapping_add(1);
        }
    }

    ExplainOpenGroup(keysetname, keysetname, false, es);

    foreach!(lc, gsets, {
        let mut result: *mut List = NIL;
        let mut lc2: *mut ListCell;

        foreach!(lc2, *lfirst(lc) as *mut List, {
            let i: Index = *lfirst_int(lc2) as Index;
            /* keycols[i], with i an unsigned int */
            let keyresno: AttrNumber = *keycols.add(i as usize);
            let target: *mut TargetEntry = get_tle_by_resno((*plan).targetlist, keyresno);

            if target.is_null() {
                elog!(ERROR, "no tlist entry for key %d", keyresno as c_int);
            }
            /* Deparse the expression, showing any top-level cast */
            exprstr = deparse_expression((*target).expr as *mut Node, context, useprefix, true);

            result = lappend(result, exprstr as *mut c_void);
        });

        if result.is_null() && (*es).format == EXPLAIN_FORMAT_TEXT {
            ExplainPropertyText(keyname, c"()".as_ptr(), es);
        } else {
            ExplainPropertyListNested(keyname, result, es);
        }
    });

    ExplainCloseGroup(keysetname, keysetname, false, es);

    if !sortnode.is_null() && (*es).format == EXPLAIN_FORMAT_TEXT {
        (*es).indent = (*es).indent.wrapping_sub(1);
    }

    ExplainCloseGroup(c"Grouping Set".as_ptr(), null(), true, es);
}

/*
 * Show the grouping keys for a Group node.
 */
unsafe fn show_group_keys(
    gstate: *mut GroupState,
    mut ancestors: *mut List,
    es: *mut ExplainState,
) {
    let plan: *mut Group = (*gstate).ss.ps.plan as *mut Group;

    /* The key columns refer to the tlist of the child plan */
    ancestors = lcons(plan as *mut c_void, ancestors);
    show_sort_group_keys(
        outerPlanState(gstate),
        c"Group Key".as_ptr(),
        (*plan).numCols,
        0,
        (*plan).grpColIdx,
        null_mut(),
        null_mut(),
        null_mut(),
        ancestors,
        es,
    );
    #[allow(unused_assignments)] /* the C assigns it too, and reads it no more */
    {
        ancestors = list_delete_first(ancestors);
    }
}

/*
 * Common code to show sort/group keys, which are represented in plan nodes
 * as arrays of targetlist indexes.  If it's a sort key rather than a group
 * key, also pass sort operators/collations/nullsFirst arrays.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn show_sort_group_keys(
    planstate: *mut PlanState,
    qlabel: *const c_char,
    nkeys: c_int,
    nPresortedKeys: c_int,
    keycols: *mut AttrNumber,
    sortOperators: *mut Oid,
    collations: *mut Oid,
    nullsFirst: *mut bool,
    ancestors: *mut List,
    es: *mut ExplainState,
) {
    pg_func!(show_sort_group_keys);
    let plan: *mut Plan = (*planstate).plan;
    let context: *mut List;
    let mut result: *mut List = NIL;
    let mut resultPresorted: *mut List = NIL;
    let mut sortkeybuf = MaybeUninit::<StringInfoData>::uninit();
    let useprefix: bool;
    let mut keyno: c_int;

    if nkeys <= 0 {
        return;
    }

    initStringInfo(sortkeybuf.as_mut_ptr());

    /* Set up deparsing context */
    context = set_deparse_context_plan((*es).deparse_cxt, plan, ancestors);
    useprefix = (*es).rtable_size > 1 || (*es).verbose;

    keyno = 0;
    while keyno < nkeys {
        /* find key expression in tlist */
        let keyresno: AttrNumber = *keycols.offset(keyno as isize);
        let target: *mut TargetEntry = get_tle_by_resno((*plan).targetlist, keyresno);
        let exprstr: *mut c_char;

        if target.is_null() {
            elog!(ERROR, "no tlist entry for key %d", keyresno as c_int);
        }
        /* Deparse the expression, showing any top-level cast */
        exprstr = deparse_expression((*target).expr as *mut Node, context, useprefix, true);
        resetStringInfo(sortkeybuf.as_mut_ptr());
        appendStringInfoString(sortkeybuf.as_mut_ptr(), exprstr);
        /* Append sort order information, if relevant */
        if !sortOperators.is_null() {
            show_sortorder_options(
                sortkeybuf.as_mut_ptr(),
                (*target).expr as *mut Node,
                *sortOperators.offset(keyno as isize),
                *collations.offset(keyno as isize),
                *nullsFirst.offset(keyno as isize),
            );
        }
        /* Emit one property-list item per sort key */
        result = lappend(result, pstrdup((*sortkeybuf.as_ptr()).data) as *mut c_void);
        if keyno < nPresortedKeys {
            resultPresorted = lappend(resultPresorted, exprstr as *mut c_void);
        }
        keyno += 1;
    }

    ExplainPropertyList(qlabel, result, es);
    if nPresortedKeys > 0 {
        ExplainPropertyList(c"Presorted Key".as_ptr(), resultPresorted, es);
    }
}

/*
 * Append nondefault characteristics of the sort ordering of a column to buf
 * (collation, direction, NULLS FIRST/LAST)
 */
unsafe fn show_sortorder_options(
    buf: StringInfo,
    sortexpr: *mut Node,
    sortOperator: Oid,
    collation: Oid,
    nullsFirst: bool,
) {
    pg_func!(show_sortorder_options);
    let sortcoltype: Oid = exprType(sortexpr);
    let mut reverse: bool = false;
    let typentry: *mut TypeCacheEntry;

    typentry = lookup_type_cache(sortcoltype, TYPECACHE_LT_OPR | TYPECACHE_GT_OPR);

    /*
     * Print COLLATE if it's not default for the column's type.  There are
     * some cases where this is redundant, eg if expression is a column whose
     * declared collation is that collation, but it's hard to distinguish that
     * here (and arguably, printing COLLATE explicitly is a good idea anyway
     * in such cases).
     */
    if OidIsValid(collation) && collation != get_typcollation(sortcoltype) {
        let collname: *mut c_char = get_collation_name(collation);

        if collname.is_null() {
            elog!(ERROR, "cache lookup failed for collation %u", collation);
        }
        appendStringInfo!(buf, " COLLATE %s", quote_identifier(collname));
    }

    /* Print direction if not ASC, or USING if non-default sort operator */
    if sortOperator == (*typentry).gt_opr {
        appendStringInfoString(buf, c" DESC".as_ptr());
        reverse = true;
    } else if sortOperator != (*typentry).lt_opr {
        let opname: *mut c_char = get_opname(sortOperator);

        if opname.is_null() {
            elog!(ERROR, "cache lookup failed for operator %u", sortOperator);
        }
        appendStringInfo!(buf, " USING %s", opname);
        /* Determine whether operator would be considered ASC or DESC */
        /* (void) */
        get_equality_op_for_ordering_op(sortOperator, &raw mut reverse);
    }

    /* Add NULLS FIRST/LAST only if it wouldn't be default */
    if nullsFirst && !reverse {
        appendStringInfoString(buf, c" NULLS FIRST".as_ptr());
    } else if !nullsFirst && reverse {
        appendStringInfoString(buf, c" NULLS LAST".as_ptr());
    }
}

/*
 * Show the window definition for a WindowAgg node.
 */
unsafe fn show_window_def(
    planstate: *mut WindowAggState,
    mut ancestors: *mut List,
    es: *mut ExplainState,
) {
    let wagg: *mut WindowAgg = (*planstate).ss.ps.plan as *mut WindowAgg;
    let mut wbuf = MaybeUninit::<StringInfoData>::uninit();
    let mut needspace: bool = false;

    initStringInfo(wbuf.as_mut_ptr());
    appendStringInfo!(
        wbuf.as_mut_ptr(),
        "%s AS (",
        quote_identifier((*wagg).winname)
    );

    /* The key columns refer to the tlist of the child plan */
    ancestors = lcons(wagg as *mut c_void, ancestors);
    if (*wagg).partNumCols > 0 {
        appendStringInfoString(wbuf.as_mut_ptr(), c"PARTITION BY ".as_ptr());
        show_window_keys(
            wbuf.as_mut_ptr(),
            outerPlanState(planstate),
            (*wagg).partNumCols,
            (*wagg).partColIdx,
            ancestors,
            es,
        );
        needspace = true;
    }
    if (*wagg).ordNumCols > 0 {
        if needspace {
            appendStringInfoChar(wbuf.as_mut_ptr(), b' ' as c_char);
        }
        appendStringInfoString(wbuf.as_mut_ptr(), c"ORDER BY ".as_ptr());
        show_window_keys(
            wbuf.as_mut_ptr(),
            outerPlanState(planstate),
            (*wagg).ordNumCols,
            (*wagg).ordColIdx,
            ancestors,
            es,
        );
        needspace = true;
    }
    ancestors = list_delete_first(ancestors);
    if ((*wagg).frameOptions & FRAMEOPTION_NONDEFAULT) != 0 {
        let context: *mut List;
        let useprefix: bool;
        let framestr: *mut c_char;

        /* Set up deparsing context for possible frame expressions */
        context = set_deparse_context_plan((*es).deparse_cxt, wagg as *mut Plan, ancestors);
        useprefix = (*es).rtable_size > 1 || (*es).verbose;
        framestr = get_window_frame_options_for_explain(
            (*wagg).frameOptions,
            (*wagg).startOffset,
            (*wagg).endOffset,
            context,
            useprefix,
        );
        if needspace {
            appendStringInfoChar(wbuf.as_mut_ptr(), b' ' as c_char);
        }
        appendStringInfoString(wbuf.as_mut_ptr(), framestr);
        pfree(framestr as *mut c_void);
    }
    appendStringInfoChar(wbuf.as_mut_ptr(), b')' as c_char);
    ExplainPropertyText(c"Window".as_ptr(), (*wbuf.as_ptr()).data, es);
    pfree((*wbuf.as_ptr()).data as *mut c_void);
}

/*
 * Append the keys of a window's PARTITION BY or ORDER BY clause to buf.
 * We can't use show_sort_group_keys for this because that's too opinionated
 * about how the result will be displayed.
 * Note that the "planstate" node should be the WindowAgg's child.
 */
unsafe fn show_window_keys(
    buf: StringInfo,
    planstate: *mut PlanState,
    nkeys: c_int,
    keycols: *mut AttrNumber,
    ancestors: *mut List,
    es: *mut ExplainState,
) {
    pg_func!(show_window_keys);
    let plan: *mut Plan = (*planstate).plan;
    let context: *mut List;
    let useprefix: bool;

    /* Set up deparsing context */
    context = set_deparse_context_plan((*es).deparse_cxt, plan, ancestors);
    useprefix = (*es).rtable_size > 1 || (*es).verbose;

    let mut keyno: c_int = 0;
    while keyno < nkeys {
        /* find key expression in tlist */
        let keyresno: AttrNumber = *keycols.offset(keyno as isize);
        let target: *mut TargetEntry = get_tle_by_resno((*plan).targetlist, keyresno);
        let exprstr: *mut c_char;

        if target.is_null() {
            elog!(ERROR, "no tlist entry for key %d", keyresno as c_int);
        }
        /* Deparse the expression, showing any top-level cast */
        exprstr = deparse_expression((*target).expr as *mut Node, context, useprefix, true);
        if keyno > 0 {
            appendStringInfoString(buf, c", ".as_ptr());
        }
        appendStringInfoString(buf, exprstr);
        pfree(exprstr as *mut c_void);

        /*
         * We don't attempt to provide sort order information because
         * WindowAgg carries equality operators not comparison operators;
         * compare show_agg_keys.
         */
        keyno += 1;
    }
}

/*
 * Show information on storage method and maximum memory/disk space used.
 */
unsafe fn show_storage_info(
    maxStorageType: *mut c_char,
    maxSpaceUsed: int64,
    es: *mut ExplainState,
) {
    /* BYTES_TO_KILOBYTES of an int64: computed in int64 */
    let maxSpaceUsedKB: int64 = BYTES_TO_KILOBYTES(maxSpaceUsed);

    if (*es).format != EXPLAIN_FORMAT_TEXT {
        ExplainPropertyText(c"Storage".as_ptr(), maxStorageType, es);
        ExplainPropertyInteger(
            c"Maximum Storage".as_ptr(),
            c"kB".as_ptr(),
            maxSpaceUsedKB,
            es,
        );
    } else {
        ExplainIndentText(es);
        /* "Storage: %s  Maximum Storage: " INT64_FORMAT "kB\n" */
        appendStringInfo!(
            (*es).str_,
            "Storage: %s  Maximum Storage: %lldkB\n",
            maxStorageType,
            maxSpaceUsedKB
        );
    }
}

/*
 * Show TABLESAMPLE properties
 */
unsafe fn show_tablesample(
    tsc: *mut TableSampleClause,
    planstate: *mut PlanState,
    ancestors: *mut List,
    es: *mut ExplainState,
) {
    let context: *mut List;
    let useprefix: bool;
    let method_name: *mut c_char;
    let mut params: *mut List = NIL;
    let repeatable: *mut c_char;
    let mut lc: *mut ListCell;

    /* Set up deparsing context */
    context = set_deparse_context_plan((*es).deparse_cxt, (*planstate).plan, ancestors);
    useprefix = (*es).rtable_size > 1;

    /* Get the tablesample method name */
    method_name = get_func_name((*tsc).tsmhandler);

    /* Deparse parameter expressions */
    foreach!(lc, (*tsc).args, {
        let arg: *mut Node = *lfirst(lc) as *mut Node;

        params = lappend(
            params,
            deparse_expression(arg, context, useprefix, false) as *mut c_void,
        );
    });
    if !(*tsc).repeatable.is_null() {
        repeatable = deparse_expression((*tsc).repeatable as *mut Node, context, useprefix, false);
    } else {
        repeatable = null_mut();
    }

    /* Print results */
    if (*es).format == EXPLAIN_FORMAT_TEXT {
        let mut first: bool = true;

        ExplainIndentText(es);
        appendStringInfo!((*es).str_, "Sampling: %s (", method_name);
        foreach!(lc, params, {
            if !first {
                appendStringInfoString((*es).str_, c", ".as_ptr());
            }
            appendStringInfoString((*es).str_, *lfirst(lc) as *const c_char);
            first = false;
        });
        appendStringInfoChar((*es).str_, b')' as c_char);
        if !repeatable.is_null() {
            appendStringInfo!((*es).str_, " REPEATABLE (%s)", repeatable);
        }
        appendStringInfoChar((*es).str_, b'\n' as c_char);
    } else {
        ExplainPropertyText(c"Sampling Method".as_ptr(), method_name, es);
        ExplainPropertyList(c"Sampling Parameters".as_ptr(), params, es);
        if !repeatable.is_null() {
            ExplainPropertyText(c"Repeatable Seed".as_ptr(), repeatable, es);
        }
    }
}

/*
 * If it's EXPLAIN ANALYZE, show tuplesort stats for a sort node
 */
unsafe fn show_sort_info(sortstate: *mut SortState, es: *mut ExplainState) {
    if !(*es).analyze {
        return;
    }

    if (*sortstate).sort_Done && !(*sortstate).tuplesortstate.is_null() {
        let state: *mut Tuplesortstate = (*sortstate).tuplesortstate as *mut Tuplesortstate;
        let mut stats = MaybeUninit::<TuplesortInstrumentation>::uninit();
        let sortMethod: *const c_char;
        let spaceType: *const c_char;
        let spaceUsed: int64;

        tuplesort_get_stats(state, stats.as_mut_ptr());
        sortMethod = tuplesort_method_name((*stats.as_ptr()).sortMethod);
        spaceType = tuplesort_space_type_name((*stats.as_ptr()).spaceType);
        spaceUsed = (*stats.as_ptr()).spaceUsed;

        if (*es).format == EXPLAIN_FORMAT_TEXT {
            ExplainIndentText(es);
            /* "Sort Method: %s  %s: " INT64_FORMAT "kB\n" */
            appendStringInfo!(
                (*es).str_,
                "Sort Method: %s  %s: %lldkB\n",
                sortMethod,
                spaceType,
                spaceUsed
            );
        } else {
            ExplainPropertyText(c"Sort Method".as_ptr(), sortMethod, es);
            ExplainPropertyInteger(c"Sort Space Used".as_ptr(), c"kB".as_ptr(), spaceUsed, es);
            ExplainPropertyText(c"Sort Space Type".as_ptr(), spaceType, es);
        }
    }

    /*
     * You might think we should just skip this stanza entirely when
     * es->hide_workers is true, but then we'd get no sort-method output at
     * all.  We have to make it look like worker 0's data is top-level data.
     * This is easily done by just skipping the OpenWorker/CloseWorker calls.
     * Currently, we don't worry about the possibility that there are multiple
     * workers in such a case; if there are, duplicate output fields will be
     * emitted.
     */
    if !(*sortstate).shared_info.is_null() {
        let mut n: c_int;

        n = 0;
        while n < (*(*sortstate).shared_info).num_workers {
            let sinstrument: *mut TuplesortInstrumentation;
            let sortMethod: *const c_char;
            let spaceType: *const c_char;
            let spaceUsed: int64;

            /* &sortstate->shared_info->sinstrument[n], through the flexible array member */
            sinstrument = (&raw mut (*(*sortstate).shared_info).sinstrument)
                .cast::<TuplesortInstrumentation>()
                .offset(n as isize);
            if (*sinstrument).sortMethod == SORT_TYPE_STILL_IN_PROGRESS {
                n += 1;
                continue; /* ignore any unfilled slots */
            }
            sortMethod = tuplesort_method_name((*sinstrument).sortMethod);
            spaceType = tuplesort_space_type_name((*sinstrument).spaceType);
            spaceUsed = (*sinstrument).spaceUsed;

            if !(*es).workers_state.is_null() {
                ExplainOpenWorker(n, es);
            }

            if (*es).format == EXPLAIN_FORMAT_TEXT {
                ExplainIndentText(es);
                /* "Sort Method: %s  %s: " INT64_FORMAT "kB\n" */
                appendStringInfo!(
                    (*es).str_,
                    "Sort Method: %s  %s: %lldkB\n",
                    sortMethod,
                    spaceType,
                    spaceUsed
                );
            } else {
                ExplainPropertyText(c"Sort Method".as_ptr(), sortMethod, es);
                ExplainPropertyInteger(c"Sort Space Used".as_ptr(), c"kB".as_ptr(), spaceUsed, es);
                ExplainPropertyText(c"Sort Space Type".as_ptr(), spaceType, es);
            }

            if !(*es).workers_state.is_null() {
                ExplainCloseWorker(n, es);
            }
            n += 1;
        }
    }
}

/*
 * Incremental sort nodes sort in (a potentially very large number of) batches,
 * so EXPLAIN ANALYZE needs to roll up the tuplesort stats from each batch into
 * an intelligible summary.
 *
 * This function is used for both a non-parallel node and each worker in a
 * parallel incremental sort node.
 */
unsafe fn show_incremental_sort_group_info(
    groupInfo: *mut IncrementalSortGroupInfo,
    groupLabel: *const c_char,
    indent: bool,
    es: *mut ExplainState,
) {
    let mut methodCell: *mut ListCell;
    let mut methodNames: *mut List = NIL;

    /* Generate a list of sort methods used across all groups. */
    let mut bit: c_int = 0;
    while bit < NUM_TUPLESORTMETHODS {
        /* (1 << bit): an int, converted to the enum's type */
        let sortMethod: TuplesortMethod = (1 << bit) as TuplesortMethod;

        if ((*groupInfo).sortMethods & sortMethod) != 0 {
            let methodName: *const c_char = tuplesort_method_name(sortMethod);

            /* unconstify(char *, methodName) */
            methodNames = lappend(methodNames, methodName as *mut c_char as *mut c_void);
        }
        bit += 1;
    }

    if (*es).format == EXPLAIN_FORMAT_TEXT {
        if indent {
            appendStringInfoSpaces((*es).str_, (*es).indent.wrapping_mul(2));
        }
        /* "%s Groups: " INT64_FORMAT "  Sort Method" */
        appendStringInfo!(
            (*es).str_,
            "%s Groups: %lld  Sort Method",
            groupLabel,
            (*groupInfo).groupCount
        );
        /* plural/singular based on methodNames size */
        if list_length(methodNames) > 1 {
            appendStringInfoString((*es).str_, c"s: ".as_ptr());
        } else {
            appendStringInfoString((*es).str_, c": ".as_ptr());
        }
        foreach!(methodCell, methodNames, methodCell__state, {
            appendStringInfoString((*es).str_, (*methodCell).ptr_value as *mut c_char);
            if foreach_current_index!(methodCell__state) < list_length(methodNames).wrapping_sub(1)
            {
                appendStringInfoString((*es).str_, c", ".as_ptr());
            }
        });

        if (*groupInfo).maxMemorySpaceUsed > 0 {
            /* groupCount > 0 at every call: the callers test it */
            let avgSpace: int64 = (*groupInfo)
                .totalMemorySpaceUsed
                .wrapping_div((*groupInfo).groupCount);
            let spaceTypeName: *const c_char;

            spaceTypeName = tuplesort_space_type_name(SORT_SPACE_TYPE_MEMORY);
            /* "  Average %s: " INT64_FORMAT "kB  Peak %s: " INT64_FORMAT "kB" */
            appendStringInfo!(
                (*es).str_,
                "  Average %s: %lldkB  Peak %s: %lldkB",
                spaceTypeName,
                avgSpace,
                spaceTypeName,
                (*groupInfo).maxMemorySpaceUsed
            );
        }

        if (*groupInfo).maxDiskSpaceUsed > 0 {
            /* groupCount > 0 at every call: the callers test it */
            let avgSpace: int64 = (*groupInfo)
                .totalDiskSpaceUsed
                .wrapping_div((*groupInfo).groupCount);

            let spaceTypeName: *const c_char;

            spaceTypeName = tuplesort_space_type_name(SORT_SPACE_TYPE_DISK);
            /* "  Average %s: " INT64_FORMAT "kB  Peak %s: " INT64_FORMAT "kB" */
            appendStringInfo!(
                (*es).str_,
                "  Average %s: %lldkB  Peak %s: %lldkB",
                spaceTypeName,
                avgSpace,
                spaceTypeName,
                (*groupInfo).maxDiskSpaceUsed
            );
        }
    } else {
        let mut groupName = MaybeUninit::<StringInfoData>::uninit();

        initStringInfo(groupName.as_mut_ptr());
        appendStringInfo!(groupName.as_mut_ptr(), "%s Groups", groupLabel);
        ExplainOpenGroup(
            c"Incremental Sort Groups".as_ptr(),
            (*groupName.as_ptr()).data,
            true,
            es,
        );
        ExplainPropertyInteger(c"Group Count".as_ptr(), null(), (*groupInfo).groupCount, es);

        ExplainPropertyList(c"Sort Methods Used".as_ptr(), methodNames, es);

        if (*groupInfo).maxMemorySpaceUsed > 0 {
            /* groupCount > 0 at every call: the callers test it */
            let avgSpace: int64 = (*groupInfo)
                .totalMemorySpaceUsed
                .wrapping_div((*groupInfo).groupCount);
            let spaceTypeName: *const c_char;
            let mut memoryName = MaybeUninit::<StringInfoData>::uninit();

            spaceTypeName = tuplesort_space_type_name(SORT_SPACE_TYPE_MEMORY);
            initStringInfo(memoryName.as_mut_ptr());
            appendStringInfo!(memoryName.as_mut_ptr(), "Sort Space %s", spaceTypeName);
            ExplainOpenGroup(
                c"Sort Space".as_ptr(),
                (*memoryName.as_ptr()).data,
                true,
                es,
            );

            ExplainPropertyInteger(
                c"Average Sort Space Used".as_ptr(),
                c"kB".as_ptr(),
                avgSpace,
                es,
            );
            ExplainPropertyInteger(
                c"Peak Sort Space Used".as_ptr(),
                c"kB".as_ptr(),
                (*groupInfo).maxMemorySpaceUsed,
                es,
            );

            ExplainCloseGroup(
                c"Sort Space".as_ptr(),
                (*memoryName.as_ptr()).data,
                true,
                es,
            );
        }
        if (*groupInfo).maxDiskSpaceUsed > 0 {
            /* groupCount > 0 at every call: the callers test it */
            let avgSpace: int64 = (*groupInfo)
                .totalDiskSpaceUsed
                .wrapping_div((*groupInfo).groupCount);
            let spaceTypeName: *const c_char;
            let mut diskName = MaybeUninit::<StringInfoData>::uninit();

            spaceTypeName = tuplesort_space_type_name(SORT_SPACE_TYPE_DISK);
            initStringInfo(diskName.as_mut_ptr());
            appendStringInfo!(diskName.as_mut_ptr(), "Sort Space %s", spaceTypeName);
            ExplainOpenGroup(c"Sort Space".as_ptr(), (*diskName.as_ptr()).data, true, es);

            ExplainPropertyInteger(
                c"Average Sort Space Used".as_ptr(),
                c"kB".as_ptr(),
                avgSpace,
                es,
            );
            ExplainPropertyInteger(
                c"Peak Sort Space Used".as_ptr(),
                c"kB".as_ptr(),
                (*groupInfo).maxDiskSpaceUsed,
                es,
            );

            ExplainCloseGroup(c"Sort Space".as_ptr(), (*diskName.as_ptr()).data, true, es);
        }

        ExplainCloseGroup(
            c"Incremental Sort Groups".as_ptr(),
            (*groupName.as_ptr()).data,
            true,
            es,
        );
    }
}

/*
 * If it's EXPLAIN ANALYZE, show tuplesort stats for an incremental sort node
 */
unsafe fn show_incremental_sort_info(
    incrsortstate: *mut IncrementalSortState,
    es: *mut ExplainState,
) {
    let mut fullsortGroupInfo: *mut IncrementalSortGroupInfo;
    let mut prefixsortGroupInfo: *mut IncrementalSortGroupInfo;

    fullsortGroupInfo = &raw mut (*incrsortstate).incsort_info.fullsortGroupInfo;

    if !(*es).analyze {
        return;
    }

    /*
     * Since we never have any prefix groups unless we've first sorted a full
     * groups and transitioned modes (copying the tuples into a prefix group),
     * we don't need to do anything if there were 0 full groups.
     *
     * We still have to continue after this block if there are no full groups,
     * though, since it's possible that we have workers that did real work
     * even if the leader didn't participate.
     */
    if (*fullsortGroupInfo).groupCount > 0 {
        show_incremental_sort_group_info(fullsortGroupInfo, c"Full-sort".as_ptr(), true, es);
        prefixsortGroupInfo = &raw mut (*incrsortstate).incsort_info.prefixsortGroupInfo;
        if (*prefixsortGroupInfo).groupCount > 0 {
            if (*es).format == EXPLAIN_FORMAT_TEXT {
                appendStringInfoChar((*es).str_, b'\n' as c_char);
            }
            show_incremental_sort_group_info(prefixsortGroupInfo, c"Pre-sorted".as_ptr(), true, es);
        }
        if (*es).format == EXPLAIN_FORMAT_TEXT {
            appendStringInfoChar((*es).str_, b'\n' as c_char);
        }
    }

    if !(*incrsortstate).shared_info.is_null() {
        let mut n: c_int;
        let mut indent_first_line: bool;

        n = 0;
        while n < (*(*incrsortstate).shared_info).num_workers {
            /* &incrsortstate->shared_info->sinfo[n], through the flexible array member */
            let incsort_info: *mut IncrementalSortInfo = (&raw mut (*(*incrsortstate).shared_info)
                .sinfo)
                .cast::<IncrementalSortInfo>()
                .offset(n as isize);

            /*
             * If a worker hasn't processed any sort groups at all, then
             * exclude it from output since it either didn't launch or didn't
             * contribute anything meaningful.
             */
            fullsortGroupInfo = &raw mut (*incsort_info).fullsortGroupInfo;

            /*
             * Since we never have any prefix groups unless we've first sorted
             * a full groups and transitioned modes (copying the tuples into a
             * prefix group), we don't need to do anything if there were 0
             * full groups.
             */
            if (*fullsortGroupInfo).groupCount == 0 {
                n += 1;
                continue;
            }

            if !(*es).workers_state.is_null() {
                ExplainOpenWorker(n, es);
            }

            indent_first_line = (*es).workers_state.is_null() || (*es).verbose;
            show_incremental_sort_group_info(
                fullsortGroupInfo,
                c"Full-sort".as_ptr(),
                indent_first_line,
                es,
            );
            prefixsortGroupInfo = &raw mut (*incsort_info).prefixsortGroupInfo;
            if (*prefixsortGroupInfo).groupCount > 0 {
                if (*es).format == EXPLAIN_FORMAT_TEXT {
                    appendStringInfoChar((*es).str_, b'\n' as c_char);
                }
                show_incremental_sort_group_info(
                    prefixsortGroupInfo,
                    c"Pre-sorted".as_ptr(),
                    true,
                    es,
                );
            }
            if (*es).format == EXPLAIN_FORMAT_TEXT {
                appendStringInfoChar((*es).str_, b'\n' as c_char);
            }

            if !(*es).workers_state.is_null() {
                ExplainCloseWorker(n, es);
            }
            n += 1;
        }
    }
}

/*
 * Show information on hash buckets/batches.
 */
unsafe fn show_hash_info(hashstate: *mut HashState, es: *mut ExplainState) {
    let mut hinstrument: HashInstrumentation = core::mem::zeroed(); /* = {0} */

    /*
     * Collect stats from the local process, even when it's a parallel query.
     * In a parallel query, the leader process may or may not have run the
     * hash join, and even if it did it may not have built a hash table due to
     * timing (if it started late it might have seen no tuples in the outer
     * relation and skipped building the hash table).  Therefore we have to be
     * prepared to get instrumentation data from all participants.
     */
    if !(*hashstate).hinstrument.is_null() {
        memcpy(
            &raw mut hinstrument as *mut c_void,
            (*hashstate).hinstrument as *const c_void,
            size_of::<HashInstrumentation>(),
        );
    }

    /*
     * Merge results from workers.  In the parallel-oblivious case, the
     * results from all participants should be identical, except where
     * participants didn't run the join at all so have no data.  In the
     * parallel-aware case, we need to consider all the results.  Each worker
     * may have seen a different subset of batches and we want to report the
     * highest memory usage across all batches.  We take the maxima of other
     * values too, for the same reasons as in ExecHashAccumInstrumentation.
     */
    if !(*hashstate).shared_info.is_null() {
        let shared_info: *mut SharedHashInfo = (*hashstate).shared_info;
        let mut i: c_int;

        i = 0;
        while i < (*shared_info).num_workers {
            /* &shared_info->hinstrument[i], through the flexible array member */
            let worker_hi: *mut HashInstrumentation = (&raw mut (*shared_info).hinstrument)
                .cast::<HashInstrumentation>()
                .offset(i as isize);

            hinstrument.nbuckets = Max(hinstrument.nbuckets, (*worker_hi).nbuckets);
            hinstrument.nbuckets_original = Max(
                hinstrument.nbuckets_original,
                (*worker_hi).nbuckets_original,
            );
            hinstrument.nbatch = Max(hinstrument.nbatch, (*worker_hi).nbatch);
            hinstrument.nbatch_original =
                Max(hinstrument.nbatch_original, (*worker_hi).nbatch_original);
            hinstrument.space_peak = Max(hinstrument.space_peak, (*worker_hi).space_peak);
            i += 1;
        }
    }

    if hinstrument.nbatch > 0 {
        /* BYTES_TO_KILOBYTES of a Size: computed in size_t, then converted to uint64 */
        let spacePeakKb: uint64 = BYTES_TO_KILOBYTES(hinstrument.space_peak) as uint64;

        if (*es).format != EXPLAIN_FORMAT_TEXT {
            ExplainPropertyInteger(
                c"Hash Buckets".as_ptr(),
                null(),
                hinstrument.nbuckets as int64,
                es,
            );
            ExplainPropertyInteger(
                c"Original Hash Buckets".as_ptr(),
                null(),
                hinstrument.nbuckets_original as int64,
                es,
            );
            ExplainPropertyInteger(
                c"Hash Batches".as_ptr(),
                null(),
                hinstrument.nbatch as int64,
                es,
            );
            ExplainPropertyInteger(
                c"Original Hash Batches".as_ptr(),
                null(),
                hinstrument.nbatch_original as int64,
                es,
            );
            ExplainPropertyUInteger(
                c"Peak Memory Usage".as_ptr(),
                c"kB".as_ptr(),
                spacePeakKb,
                es,
            );
        } else if hinstrument.nbatch_original != hinstrument.nbatch
            || hinstrument.nbuckets_original != hinstrument.nbuckets
        {
            ExplainIndentText(es);
            /* "Buckets: %d (originally %d)  Batches: %d (originally %d)  Memory Usage: " UINT64_FORMAT "kB\n" */
            appendStringInfo!(
                (*es).str_,
                "Buckets: %d (originally %d)  Batches: %d (originally %d)  Memory Usage: %llukB\n",
                hinstrument.nbuckets,
                hinstrument.nbuckets_original,
                hinstrument.nbatch,
                hinstrument.nbatch_original,
                spacePeakKb
            );
        } else {
            ExplainIndentText(es);
            /* "Buckets: %d  Batches: %d  Memory Usage: " UINT64_FORMAT "kB\n" */
            appendStringInfo!(
                (*es).str_,
                "Buckets: %d  Batches: %d  Memory Usage: %llukB\n",
                hinstrument.nbuckets,
                hinstrument.nbatch,
                spacePeakKb
            );
        }
    }
}

/*
 * Show information on material node, storage method and maximum memory/disk
 * space used.
 */
unsafe fn show_material_info(mstate: *mut MaterialState, es: *mut ExplainState) {
    let mut maxStorageType: *mut c_char = null_mut(); /* set by tuplestore_get_stats */
    let mut maxSpaceUsed: int64 = 0; /* set by tuplestore_get_stats */

    let tupstore: *mut Tuplestorestate = (*mstate).tuplestorestate;

    /*
     * Nothing to show if ANALYZE option wasn't used or if execution didn't
     * get as far as creating the tuplestore.
     */
    if !(*es).analyze || tupstore.is_null() {
        return;
    }

    tuplestore_get_stats(tupstore, &raw mut maxStorageType, &raw mut maxSpaceUsed);
    show_storage_info(maxStorageType, maxSpaceUsed, es);
}

/*
 * Show information on WindowAgg node, storage method and maximum memory/disk
 * space used.
 */
unsafe fn show_windowagg_info(winstate: *mut WindowAggState, es: *mut ExplainState) {
    let mut maxStorageType: *mut c_char = null_mut(); /* set by tuplestore_get_stats */
    let mut maxSpaceUsed: int64 = 0; /* set by tuplestore_get_stats */

    let tupstore: *mut Tuplestorestate = (*winstate).buffer;

    /*
     * Nothing to show if ANALYZE option wasn't used or if execution didn't
     * get as far as creating the tuplestore.
     */
    if !(*es).analyze || tupstore.is_null() {
        return;
    }

    tuplestore_get_stats(tupstore, &raw mut maxStorageType, &raw mut maxSpaceUsed);
    show_storage_info(maxStorageType, maxSpaceUsed, es);
}

/*
 * Show information on CTE Scan node, storage method and maximum memory/disk
 * space used.
 */
unsafe fn show_ctescan_info(ctescanstate: *mut CteScanState, es: *mut ExplainState) {
    let mut maxStorageType: *mut c_char = null_mut(); /* set by tuplestore_get_stats */
    let mut maxSpaceUsed: int64 = 0; /* set by tuplestore_get_stats */

    let tupstore: *mut Tuplestorestate = (*(*ctescanstate).leader).cte_table;

    if !(*es).analyze || tupstore.is_null() {
        return;
    }

    tuplestore_get_stats(tupstore, &raw mut maxStorageType, &raw mut maxSpaceUsed);
    show_storage_info(maxStorageType, maxSpaceUsed, es);
}

/*
 * Show information on Table Function Scan node, storage method and maximum
 * memory/disk space used.
 */
unsafe fn show_table_func_scan_info(tscanstate: *mut TableFuncScanState, es: *mut ExplainState) {
    let mut maxStorageType: *mut c_char = null_mut(); /* set by tuplestore_get_stats */
    let mut maxSpaceUsed: int64 = 0; /* set by tuplestore_get_stats */

    let tupstore: *mut Tuplestorestate = (*tscanstate).tupstore;

    if !(*es).analyze || tupstore.is_null() {
        return;
    }

    tuplestore_get_stats(tupstore, &raw mut maxStorageType, &raw mut maxSpaceUsed);
    show_storage_info(maxStorageType, maxSpaceUsed, es);
}

/*
 * Show information on Recursive Union node, storage method and maximum
 * memory/disk space used.
 */
unsafe fn show_recursive_union_info(rstate: *mut RecursiveUnionState, es: *mut ExplainState) {
    let mut maxStorageType: *mut c_char = null_mut(); /* set by tuplestore_get_stats */
    let mut tempStorageType: *mut c_char = null_mut(); /* set by tuplestore_get_stats */
    let mut maxSpaceUsed: int64 = 0; /* set by tuplestore_get_stats */
    let mut tempSpaceUsed: int64 = 0; /* set by tuplestore_get_stats */

    if !(*es).analyze {
        return;
    }

    /*
     * Recursive union node uses two tuplestores.  We employ the storage type
     * from one of them which consumed more memory/disk than the other.  The
     * storage size is sum of the two.
     */
    tuplestore_get_stats(
        (*rstate).working_table,
        &raw mut tempStorageType,
        &raw mut tempSpaceUsed,
    );
    tuplestore_get_stats(
        (*rstate).intermediate_table,
        &raw mut maxStorageType,
        &raw mut maxSpaceUsed,
    );

    if tempSpaceUsed > maxSpaceUsed {
        maxStorageType = tempStorageType;
    }

    maxSpaceUsed = maxSpaceUsed.wrapping_add(tempSpaceUsed);
    show_storage_info(maxStorageType, maxSpaceUsed, es);
}

/*
 * Show information on memoize hits/misses/evictions and memory usage.
 */
unsafe fn show_memoize_info(
    mstate: *mut MemoizeState,
    ancestors: *mut List,
    es: *mut ExplainState,
) {
    let plan: *mut Plan = (*(mstate as *mut PlanState)).plan;
    let mplan: *mut Memoize = plan as *mut Memoize;
    let mut lc: *mut ListCell;
    let context: *mut List;
    let mut keystr = MaybeUninit::<StringInfoData>::uninit();
    let mut separator: *mut c_char = c"".as_ptr() as *mut c_char;
    let useprefix: bool;
    let mut memPeakKb: int64;

    initStringInfo(keystr.as_mut_ptr());

    /*
     * It's hard to imagine having a memoize node with fewer than 2 RTEs, but
     * let's just keep the same useprefix logic as elsewhere in this file.
     */
    useprefix = (*es).rtable_size > 1 || (*es).verbose;

    /* Set up deparsing context */
    context = set_deparse_context_plan((*es).deparse_cxt, plan, ancestors);

    foreach!(lc, (*mplan).param_exprs, {
        let expr: *mut Node = *lfirst(lc) as *mut Node;

        appendStringInfoString(keystr.as_mut_ptr(), separator);

        appendStringInfoString(
            keystr.as_mut_ptr(),
            deparse_expression(expr, context, useprefix, false),
        );
        separator = c", ".as_ptr() as *mut c_char;
    });

    ExplainPropertyText(c"Cache Key".as_ptr(), (*keystr.as_ptr()).data, es);
    ExplainPropertyText(
        c"Cache Mode".as_ptr(),
        if (*mstate).binary_mode {
            c"binary".as_ptr()
        } else {
            c"logical".as_ptr()
        },
        es,
    );

    pfree((*keystr.as_ptr()).data as *mut c_void);

    if (*es).costs {
        if (*es).format == EXPLAIN_FORMAT_TEXT {
            ExplainIndentText(es);
            appendStringInfo!(
                (*es).str_,
                "Estimates: capacity=%u distinct keys=%.0f lookups=%.0f hit percent=%.2f%%\n",
                (*mplan).est_entries,
                (*mplan).est_unique_keys,
                (*mplan).est_calls,
                (*mplan).est_hit_ratio * 100.0
            );
        } else {
            ExplainPropertyUInteger(
                c"Estimated Capacity".as_ptr(),
                null(),
                (*mplan).est_entries as uint64,
                es,
            );
            ExplainPropertyFloat(
                c"Estimated Distinct Lookup Keys".as_ptr(),
                null(),
                (*mplan).est_unique_keys,
                0,
                es,
            );
            ExplainPropertyFloat(
                c"Estimated Lookups".as_ptr(),
                null(),
                (*mplan).est_calls,
                0,
                es,
            );
            ExplainPropertyFloat(
                c"Estimated Hit Percent".as_ptr(),
                null(),
                (*mplan).est_hit_ratio * 100.0,
                2,
                es,
            );
        }
    }

    if !(*es).analyze {
        return;
    }

    if (*mstate).stats.cache_misses > 0 {
        /*
         * mem_peak is only set when we freed memory, so we must use mem_used
         * when mem_peak is 0.
         */
        /* BYTES_TO_KILOBYTES of a uint64: computed in uint64, then converted to int64 */
        if (*mstate).stats.mem_peak > 0 {
            memPeakKb = BYTES_TO_KILOBYTES((*mstate).stats.mem_peak) as int64;
        } else {
            memPeakKb = BYTES_TO_KILOBYTES((*mstate).mem_used) as int64;
        }

        if (*es).format != EXPLAIN_FORMAT_TEXT {
            ExplainPropertyInteger(
                c"Cache Hits".as_ptr(),
                null(),
                (*mstate).stats.cache_hits as int64,
                es,
            );
            ExplainPropertyInteger(
                c"Cache Misses".as_ptr(),
                null(),
                (*mstate).stats.cache_misses as int64,
                es,
            );
            ExplainPropertyInteger(
                c"Cache Evictions".as_ptr(),
                null(),
                (*mstate).stats.cache_evictions as int64,
                es,
            );
            ExplainPropertyInteger(
                c"Cache Overflows".as_ptr(),
                null(),
                (*mstate).stats.cache_overflows as int64,
                es,
            );
            ExplainPropertyInteger(c"Peak Memory Usage".as_ptr(), c"kB".as_ptr(), memPeakKb, es);
        } else {
            ExplainIndentText(es);
            /* "Hits: " UINT64_FORMAT "  Misses: " UINT64_FORMAT "  Evictions: " UINT64_FORMAT "  Overflows: " UINT64_FORMAT "  Memory Usage: " INT64_FORMAT "kB\n" */
            appendStringInfo!(
                (*es).str_,
                "Hits: %llu  Misses: %llu  Evictions: %llu  Overflows: %llu  Memory Usage: %lldkB\n",
                (*mstate).stats.cache_hits,
                (*mstate).stats.cache_misses,
                (*mstate).stats.cache_evictions,
                (*mstate).stats.cache_overflows,
                memPeakKb
            );
        }
    }

    if (*mstate).shared_info.is_null() {
        return;
    }

    /* Show details from parallel workers */
    let mut n: c_int = 0;
    while n < (*(*mstate).shared_info).num_workers {
        let si: *mut MemoizeInstrumentation;

        /* &mstate->shared_info->sinstrument[n], through the flexible array member */
        si = (&raw mut (*(*mstate).shared_info).sinstrument)
            .cast::<MemoizeInstrumentation>()
            .offset(n as isize);

        /*
         * Skip workers that didn't do any work.  We needn't bother checking
         * for cache hits as a miss will always occur before a cache hit.
         */
        if (*si).cache_misses == 0 {
            n += 1;
            continue;
        }

        if !(*es).workers_state.is_null() {
            ExplainOpenWorker(n, es);
        }

        /*
         * Since the worker's MemoizeState.mem_used field is unavailable to
         * us, ExecEndMemoize will have set the
         * MemoizeInstrumentation.mem_peak field for us.  No need to do the
         * zero checks like we did for the serial case above.
         */
        /* BYTES_TO_KILOBYTES of a uint64: computed in uint64, then converted to int64 */
        memPeakKb = BYTES_TO_KILOBYTES((*si).mem_peak) as int64;

        if (*es).format == EXPLAIN_FORMAT_TEXT {
            ExplainIndentText(es);
            /* "Hits: " UINT64_FORMAT "  Misses: " UINT64_FORMAT "  Evictions: " UINT64_FORMAT "  Overflows: " UINT64_FORMAT "  Memory Usage: " INT64_FORMAT "kB\n" */
            appendStringInfo!(
                (*es).str_,
                "Hits: %llu  Misses: %llu  Evictions: %llu  Overflows: %llu  Memory Usage: %lldkB\n",
                (*si).cache_hits,
                (*si).cache_misses,
                (*si).cache_evictions,
                (*si).cache_overflows,
                memPeakKb
            );
        } else {
            ExplainPropertyInteger(
                c"Cache Hits".as_ptr(),
                null(),
                (*si).cache_hits as int64,
                es,
            );
            ExplainPropertyInteger(
                c"Cache Misses".as_ptr(),
                null(),
                (*si).cache_misses as int64,
                es,
            );
            ExplainPropertyInteger(
                c"Cache Evictions".as_ptr(),
                null(),
                (*si).cache_evictions as int64,
                es,
            );
            ExplainPropertyInteger(
                c"Cache Overflows".as_ptr(),
                null(),
                (*si).cache_overflows as int64,
                es,
            );
            ExplainPropertyInteger(c"Peak Memory Usage".as_ptr(), c"kB".as_ptr(), memPeakKb, es);
        }

        if !(*es).workers_state.is_null() {
            ExplainCloseWorker(n, es);
        }
        n += 1;
    }
}

/*
 * Show information on hash aggregate memory usage and batches.
 */
unsafe fn show_hashagg_info(aggstate: *mut AggState, es: *mut ExplainState) {
    let agg: *mut Agg = (*aggstate).ss.ps.plan as *mut Agg;
    /* BYTES_TO_KILOBYTES of a Size: computed in size_t, then converted to int64 */
    let mut memPeakKb: int64 = BYTES_TO_KILOBYTES((*aggstate).hash_mem_peak) as int64;

    if (*agg).aggstrategy != AGG_HASHED && (*agg).aggstrategy != AGG_MIXED {
        return;
    }

    if (*es).format != EXPLAIN_FORMAT_TEXT {
        if (*es).costs {
            ExplainPropertyInteger(
                c"Planned Partitions".as_ptr(),
                null(),
                (*aggstate).hash_planned_partitions as int64,
                es,
            );
        }

        /*
         * During parallel query the leader may have not helped out.  We
         * detect this by checking how much memory it used.  If we find it
         * didn't do any work then we don't show its properties.
         */
        if (*es).analyze && (*aggstate).hash_mem_peak > 0 {
            ExplainPropertyInteger(
                c"HashAgg Batches".as_ptr(),
                null(),
                (*aggstate).hash_batches_used as int64,
                es,
            );
            ExplainPropertyInteger(c"Peak Memory Usage".as_ptr(), c"kB".as_ptr(), memPeakKb, es);
            ExplainPropertyInteger(
                c"Disk Usage".as_ptr(),
                c"kB".as_ptr(),
                (*aggstate).hash_disk_used as int64,
                es,
            );
        }
    } else {
        let mut gotone: bool = false;

        if (*es).costs && (*aggstate).hash_planned_partitions > 0 {
            ExplainIndentText(es);
            appendStringInfo!(
                (*es).str_,
                "Planned Partitions: %d",
                (*aggstate).hash_planned_partitions
            );
            gotone = true;
        }

        /*
         * During parallel query the leader may have not helped out.  We
         * detect this by checking how much memory it used.  If we find it
         * didn't do any work then we don't show its properties.
         */
        if (*es).analyze && (*aggstate).hash_mem_peak > 0 {
            if !gotone {
                ExplainIndentText(es);
            } else {
                appendStringInfoSpaces((*es).str_, 2);
            }

            /* "Batches: %d  Memory Usage: " INT64_FORMAT "kB" */
            appendStringInfo!(
                (*es).str_,
                "Batches: %d  Memory Usage: %lldkB",
                (*aggstate).hash_batches_used,
                memPeakKb
            );
            gotone = true;

            /* Only display disk usage if we spilled to disk */
            if (*aggstate).hash_batches_used > 1 {
                /* "  Disk Usage: " UINT64_FORMAT "kB" */
                appendStringInfo!(
                    (*es).str_,
                    "  Disk Usage: %llukB",
                    (*aggstate).hash_disk_used
                );
            }
        }

        if gotone {
            appendStringInfoChar((*es).str_, b'\n' as c_char);
        }
    }

    /* Display stats for each parallel worker */
    if (*es).analyze && !(*aggstate).shared_info.is_null() {
        let mut n: c_int = 0;
        while n < (*(*aggstate).shared_info).num_workers {
            let sinstrument: *mut AggregateInstrumentation;
            let hash_disk_used: uint64;
            let hash_batches_used: c_int;

            /* &aggstate->shared_info->sinstrument[n], through the flexible array member */
            sinstrument = (&raw mut (*(*aggstate).shared_info).sinstrument)
                .cast::<AggregateInstrumentation>()
                .offset(n as isize);
            /* Skip workers that didn't do anything */
            if (*sinstrument).hash_mem_peak == 0 {
                n += 1;
                continue;
            }
            hash_disk_used = (*sinstrument).hash_disk_used;
            hash_batches_used = (*sinstrument).hash_batches_used;
            /* BYTES_TO_KILOBYTES of a Size: computed in size_t, then converted to int64 */
            memPeakKb = BYTES_TO_KILOBYTES((*sinstrument).hash_mem_peak) as int64;

            if !(*es).workers_state.is_null() {
                ExplainOpenWorker(n, es);
            }

            if (*es).format == EXPLAIN_FORMAT_TEXT {
                ExplainIndentText(es);

                /* "Batches: %d  Memory Usage: " INT64_FORMAT "kB" */
                appendStringInfo!(
                    (*es).str_,
                    "Batches: %d  Memory Usage: %lldkB",
                    hash_batches_used,
                    memPeakKb
                );

                /* Only display disk usage if we spilled to disk */
                if hash_batches_used > 1 {
                    /* "  Disk Usage: " UINT64_FORMAT "kB" */
                    appendStringInfo!((*es).str_, "  Disk Usage: %llukB", hash_disk_used);
                }
                appendStringInfoChar((*es).str_, b'\n' as c_char);
            } else {
                ExplainPropertyInteger(
                    c"HashAgg Batches".as_ptr(),
                    null(),
                    hash_batches_used as int64,
                    es,
                );
                ExplainPropertyInteger(
                    c"Peak Memory Usage".as_ptr(),
                    c"kB".as_ptr(),
                    memPeakKb,
                    es,
                );
                ExplainPropertyInteger(
                    c"Disk Usage".as_ptr(),
                    c"kB".as_ptr(),
                    hash_disk_used as int64,
                    es,
                );
            }

            if !(*es).workers_state.is_null() {
                ExplainCloseWorker(n, es);
            }
            n += 1;
        }
    }
}

/*
 * Show the total number of index searches for a
 * IndexScan/IndexOnlyScan/BitmapIndexScan node
 */
unsafe fn show_indexsearches_info(planstate: *mut PlanState, es: *mut ExplainState) {
    let plan: *mut Plan = (*planstate).plan;
    let mut SharedInfo: *mut SharedIndexScanInstrumentation = null_mut();
    let mut nsearches: uint64 = 0;

    if !(*es).analyze {
        return;
    }

    /* Initialize counters with stats from the local process first */
    match nodeTag(plan) {
        T_IndexScan => {
            let indexstate: *mut IndexScanState = planstate as *mut IndexScanState;

            nsearches = (*(*indexstate).iss_Instrument).nsearches;
            SharedInfo = (*indexstate).iss_SharedInfo;
        }
        T_IndexOnlyScan => {
            let indexstate: *mut IndexOnlyScanState = planstate as *mut IndexOnlyScanState;

            nsearches = (*(*indexstate).ioss_Instrument).nsearches;
            SharedInfo = (*indexstate).ioss_SharedInfo;
        }
        T_BitmapIndexScan => {
            let indexstate: *mut BitmapIndexScanState = planstate as *mut BitmapIndexScanState;

            nsearches = (*(*indexstate).biss_Instrument).nsearches;
            SharedInfo = (*indexstate).biss_SharedInfo;
        }
        _ => {}
    }

    /* Next get the sum of the counters set within each and every process */
    if !SharedInfo.is_null() {
        let mut i: c_int = 0;
        while i < (*SharedInfo).num_workers {
            /* &SharedInfo->winstrument[i], through the flexible array member */
            let winstrument: *mut IndexScanInstrumentation = (&raw mut (*SharedInfo).winstrument)
                .cast::<IndexScanInstrumentation>()
                .offset(i as isize);

            nsearches = nsearches.wrapping_add((*winstrument).nsearches);
            i += 1;
        }
    }

    ExplainPropertyUInteger(c"Index Searches".as_ptr(), null(), nsearches, es);
}

/*
 * Show exact/lossy pages for a BitmapHeapScan node
 */
unsafe fn show_tidbitmap_info(planstate: *mut BitmapHeapScanState, es: *mut ExplainState) {
    if !(*es).analyze {
        return;
    }

    if (*es).format != EXPLAIN_FORMAT_TEXT {
        ExplainPropertyUInteger(
            c"Exact Heap Blocks".as_ptr(),
            null(),
            (*planstate).stats.exact_pages,
            es,
        );
        ExplainPropertyUInteger(
            c"Lossy Heap Blocks".as_ptr(),
            null(),
            (*planstate).stats.lossy_pages,
            es,
        );
    } else {
        if (*planstate).stats.exact_pages > 0 || (*planstate).stats.lossy_pages > 0 {
            ExplainIndentText(es);
            appendStringInfoString((*es).str_, c"Heap Blocks:".as_ptr());
            if (*planstate).stats.exact_pages > 0 {
                /* " exact=" UINT64_FORMAT */
                appendStringInfo!((*es).str_, " exact=%llu", (*planstate).stats.exact_pages);
            }
            if (*planstate).stats.lossy_pages > 0 {
                /* " lossy=" UINT64_FORMAT */
                appendStringInfo!((*es).str_, " lossy=%llu", (*planstate).stats.lossy_pages);
            }
            appendStringInfoChar((*es).str_, b'\n' as c_char);
        }
    }

    /* Display stats for each parallel worker */
    if !(*planstate).sinstrument.is_null() {
        let mut n: c_int = 0;
        while n < (*(*planstate).sinstrument).num_workers {
            /* &planstate->sinstrument->sinstrument[n], through the flexible array member */
            let si: *mut BitmapHeapScanInstrumentation = (&raw mut (*(*planstate).sinstrument)
                .sinstrument)
                .cast::<BitmapHeapScanInstrumentation>()
                .offset(n as isize);

            if (*si).exact_pages == 0 && (*si).lossy_pages == 0 {
                n += 1;
                continue;
            }

            if !(*es).workers_state.is_null() {
                ExplainOpenWorker(n, es);
            }

            if (*es).format == EXPLAIN_FORMAT_TEXT {
                ExplainIndentText(es);
                appendStringInfoString((*es).str_, c"Heap Blocks:".as_ptr());
                if (*si).exact_pages > 0 {
                    /* " exact=" UINT64_FORMAT */
                    appendStringInfo!((*es).str_, " exact=%llu", (*si).exact_pages);
                }
                if (*si).lossy_pages > 0 {
                    /* " lossy=" UINT64_FORMAT */
                    appendStringInfo!((*es).str_, " lossy=%llu", (*si).lossy_pages);
                }
                appendStringInfoChar((*es).str_, b'\n' as c_char);
            } else {
                ExplainPropertyUInteger(
                    c"Exact Heap Blocks".as_ptr(),
                    null(),
                    (*si).exact_pages,
                    es,
                );
                ExplainPropertyUInteger(
                    c"Lossy Heap Blocks".as_ptr(),
                    null(),
                    (*si).lossy_pages,
                    es,
                );
            }

            if !(*es).workers_state.is_null() {
                ExplainCloseWorker(n, es);
            }
            n += 1;
        }
    }
}

/*
 * Print I/O stats - prefetching and I/O performed
 *
 * This prints two types of stats - "prefetch" about the prefetching done by
 * ReadStream, and "I/O" issued by the stream. The prefetch stats are based
 * on buffers pulled from the stream (even if no I/O is needed). The I/O
 * information is related to I/O requests issued by the stream.
 *
 * The prefetch stats are printed if any buffer was pulled from the stream.
 * For the I/O stats it depend on the output format. In non-text formats the
 * information is printed if prefetch stats were printed. In text format it
 * gets printed only if there were any I/O requests.
 */
unsafe fn print_io_usage(es: *mut ExplainState, stats: *mut IOStats) {
    /* don't print prefetch stats if there's nothing to report */
    if (*stats).prefetch_count > 0 {
        if (*es).format == EXPLAIN_FORMAT_TEXT {
            /* prefetch distance info */
            ExplainIndentText(es);
            appendStringInfo!(
                (*es).str_,
                "Prefetch: avg=%.2f max=%d capacity=%d\n",
                (*stats).distance_sum as c_double * 1.0 / (*stats).prefetch_count as c_double,
                (*stats).distance_max as c_int,
                (*stats).distance_capacity as c_int
            );

            /* prefetch I/O info (only if there were actual I/Os) */
            if (*stats).io_count > 0 {
                ExplainIndentText(es);
                /* "I/O: count=%" PRIu64 " waits=%" PRIu64 " size=%.2f in-progress=%.2f\n" */
                appendStringInfo!(
                    (*es).str_,
                    "I/O: count=%llu waits=%llu size=%.2f in-progress=%.2f\n",
                    (*stats).io_count,
                    (*stats).wait_count,
                    (*stats).io_nblocks as c_double * 1.0 / (*stats).io_count as c_double,
                    (*stats).io_in_progress as c_double * 1.0 / (*stats).io_count as c_double
                );
            }
        } else {
            ExplainPropertyFloat(
                c"Average Prefetch Distance".as_ptr(),
                null(),
                (*stats).distance_sum as c_double * 1.0 / (*stats).prefetch_count as c_double,
                3,
                es,
            );
            ExplainPropertyInteger(
                c"Max Prefetch Distance".as_ptr(),
                null(),
                (*stats).distance_max as int64,
                es,
            );
            ExplainPropertyInteger(
                c"Prefetch Capacity".as_ptr(),
                null(),
                (*stats).distance_capacity as int64,
                es,
            );

            ExplainPropertyUInteger(c"I/O Count".as_ptr(), null(), (*stats).io_count, es);
            ExplainPropertyUInteger(c"I/O Waits".as_ptr(), null(), (*stats).wait_count, es);
            /* Max(1, stats->io_count): the int 1 is converted to uint64 */
            ExplainPropertyFloat(
                c"Average I/O Size".as_ptr(),
                null(),
                (*stats).io_nblocks as c_double * 1.0
                    / Max(1 as uint64, (*stats).io_count) as c_double,
                3,
                es,
            );
            ExplainPropertyFloat(
                c"Average I/Os In Progress".as_ptr(),
                null(),
                (*stats).io_in_progress as c_double * 1.0
                    / Max(1 as uint64, (*stats).io_count) as c_double,
                3,
                es,
            );
        }
    }
}

/*
 * Show information about prefetch and I/O in a scan node.
 */
unsafe fn show_scan_io_usage(planstate: *mut ScanState, es: *mut ExplainState) {
    let plan: *mut Plan = (*planstate).ps.plan;
    let mut stats: IOStats = core::mem::zeroed(); /* = {0} */

    if !(*es).io {
        return;
    }

    /*
     * Initialize counters with stats from the local process first.
     *
     * The scan descriptor may not exist, e.g. if the scan did not start, or
     * because of debug_parallel_query=regress. We still want to collect data
     * from workers.
     */
    if !(*planstate).ss_currentScanDesc.is_null()
        && !(*(*planstate).ss_currentScanDesc).rs_instrument.is_null()
    {
        stats = (*(*(*planstate).ss_currentScanDesc).rs_instrument).io;
    }

    /*
     * Accumulate data from parallel workers (if any).
     */
    match nodeTag(plan) {
        T_BitmapHeapScan => {
            let sinstrument: *mut SharedBitmapHeapInstrumentation =
                (*(planstate as *mut BitmapHeapScanState)).sinstrument;

            if !sinstrument.is_null() {
                let mut i: c_int = 0;
                while i < (*sinstrument).num_workers {
                    /* &sinstrument->sinstrument[i], through the flexible array member */
                    let winstrument: *mut BitmapHeapScanInstrumentation = (&raw mut (*sinstrument)
                        .sinstrument)
                        .cast::<BitmapHeapScanInstrumentation>()
                        .offset(i as isize);

                    AccumulateIOStats(&raw mut stats, &raw mut (*winstrument).stats.io);

                    if (*es).workers_state.is_null() {
                        i += 1;
                        continue;
                    }

                    ExplainOpenWorker(i, es);
                    print_io_usage(es, &raw mut (*winstrument).stats.io);
                    ExplainCloseWorker(i, es);
                    i += 1;
                }
            }
        }
        T_SeqScan => {
            let sinstrument: *mut SharedSeqScanInstrumentation =
                (*(planstate as *mut SeqScanState)).sinstrument;

            if !sinstrument.is_null() {
                let mut i: c_int = 0;
                while i < (*sinstrument).num_workers {
                    /* &sinstrument->sinstrument[i], through the flexible array member */
                    let winstrument: *mut SeqScanInstrumentation = (&raw mut (*sinstrument)
                        .sinstrument)
                        .cast::<SeqScanInstrumentation>()
                        .offset(i as isize);

                    AccumulateIOStats(&raw mut stats, &raw mut (*winstrument).stats.io);

                    if (*es).workers_state.is_null() {
                        i += 1;
                        continue;
                    }

                    ExplainOpenWorker(i, es);
                    print_io_usage(es, &raw mut (*winstrument).stats.io);
                    ExplainCloseWorker(i, es);
                    i += 1;
                }
            }
        }
        T_TidRangeScan => {
            let sinstrument: *mut SharedTidRangeScanInstrumentation =
                (*(planstate as *mut TidRangeScanState)).trss_sinstrument;

            if !sinstrument.is_null() {
                let mut i: c_int = 0;
                while i < (*sinstrument).num_workers {
                    /* &sinstrument->sinstrument[i], through the flexible array member */
                    let winstrument: *mut TidRangeScanInstrumentation = (&raw mut (*sinstrument)
                        .sinstrument)
                        .cast::<TidRangeScanInstrumentation>()
                        .offset(i as isize);

                    AccumulateIOStats(&raw mut stats, &raw mut (*winstrument).stats.io);

                    if (*es).workers_state.is_null() {
                        i += 1;
                        continue;
                    }

                    ExplainOpenWorker(i, es);
                    print_io_usage(es, &raw mut (*winstrument).stats.io);
                    ExplainCloseWorker(i, es);
                    i += 1;
                }
            }
        }
        _ => {
            /* ignore other plans */
            return;
        }
    }

    print_io_usage(es, &raw mut stats);
}

/*
 * If it's EXPLAIN ANALYZE, show instrumentation information for a plan node
 *
 * "which" identifies which instrumentation counter to print
 */
unsafe fn show_instrumentation_count(
    qlabel: *const c_char,
    which: c_int,
    planstate: *mut PlanState,
    es: *mut ExplainState,
) {
    let nfiltered: c_double;
    let nloops: c_double;

    if !(*es).analyze || (*planstate).instrument.is_null() {
        return;
    }

    if which == 2 {
        nfiltered = (*(*planstate).instrument).nfiltered2;
    } else {
        nfiltered = (*(*planstate).instrument).nfiltered1;
    }
    nloops = (*(*planstate).instrument).nloops;

    /* In text mode, suppress zero counts; they're not interesting enough */
    if nfiltered > 0 as c_double || (*es).format != EXPLAIN_FORMAT_TEXT {
        if nloops > 0 as c_double {
            ExplainPropertyFloat(qlabel, null(), nfiltered / nloops, 0, es);
        } else {
            ExplainPropertyFloat(qlabel, null(), 0.0, 0, es);
        }
    }
}

/*
 * Show extra information for a ForeignScan node.
 */
unsafe fn show_foreignscan_info(fsstate: *mut ForeignScanState, es: *mut ExplainState) {
    let fdwroutine: *mut FdwRoutine = (*fsstate).fdwroutine;

    /* Let the FDW emit whatever fields it wants */
    if (*((*fsstate).ss.ps.plan as *mut ForeignScan)).operation != CMD_SELECT {
        if (*fdwroutine).ExplainDirectModify.is_some() {
            (*fdwroutine).ExplainDirectModify.unwrap_unchecked()(fsstate, es);
        }
    } else {
        if (*fdwroutine).ExplainForeignScan.is_some() {
            (*fdwroutine).ExplainForeignScan.unwrap_unchecked()(fsstate, es);
        }
    }
}

/*
 * Fetch the name of an index in an EXPLAIN
 *
 * We allow plugins to get control here so that plans involving hypothetical
 * indexes can be explained.
 *
 * Note: names returned by this function should be "raw"; the caller will
 * apply quoting if needed.  Formerly the convention was to do quoting here,
 * but we don't want that in non-text output formats.
 */
unsafe fn explain_get_index_name(indexId: Oid) -> *const c_char {
    pg_func!(explain_get_index_name);
    let mut result: *const c_char;

    if (&raw const explain_get_index_name_hook).read().is_some() {
        result = (&raw const explain_get_index_name_hook)
            .read()
            .unwrap_unchecked()(indexId);
    } else {
        result = null();
    }
    if result.is_null() {
        /* default behavior: look it up in the catalogs */
        result = get_rel_name(indexId);
        if result.is_null() {
            elog!(ERROR, "cache lookup failed for index %u", indexId);
        }
    }
    result
}

/*
 * Return whether show_buffer_usage would have anything to print, if given
 * the same 'usage' data.  Note that when the format is anything other than
 * text, we print even if the counters are all zeroes.
 */
unsafe fn peek_buffer_usage(es: *mut ExplainState, usage: *const BufferUsage) -> bool {
    let has_shared: bool;
    let has_local: bool;
    let has_temp: bool;
    let has_shared_timing: bool;
    let has_local_timing: bool;
    let has_temp_timing: bool;

    if usage.is_null() {
        return false;
    }

    if (*es).format != EXPLAIN_FORMAT_TEXT {
        return true;
    }

    has_shared = (*usage).shared_blks_hit > 0
        || (*usage).shared_blks_read > 0
        || (*usage).shared_blks_dirtied > 0
        || (*usage).shared_blks_written > 0;
    has_local = (*usage).local_blks_hit > 0
        || (*usage).local_blks_read > 0
        || (*usage).local_blks_dirtied > 0
        || (*usage).local_blks_written > 0;
    has_temp = (*usage).temp_blks_read > 0 || (*usage).temp_blks_written > 0;
    has_shared_timing = !INSTR_TIME_IS_ZERO((*usage).shared_blk_read_time)
        || !INSTR_TIME_IS_ZERO((*usage).shared_blk_write_time);
    has_local_timing = !INSTR_TIME_IS_ZERO((*usage).local_blk_read_time)
        || !INSTR_TIME_IS_ZERO((*usage).local_blk_write_time);
    has_temp_timing = !INSTR_TIME_IS_ZERO((*usage).temp_blk_read_time)
        || !INSTR_TIME_IS_ZERO((*usage).temp_blk_write_time);

    has_shared || has_local || has_temp || has_shared_timing || has_local_timing || has_temp_timing
}

/*
 * Show buffer usage details.  This better be sync with peek_buffer_usage.
 */
unsafe fn show_buffer_usage(es: *mut ExplainState, usage: *const BufferUsage) {
    if (*es).format == EXPLAIN_FORMAT_TEXT {
        let has_shared: bool = (*usage).shared_blks_hit > 0
            || (*usage).shared_blks_read > 0
            || (*usage).shared_blks_dirtied > 0
            || (*usage).shared_blks_written > 0;
        let has_local: bool = (*usage).local_blks_hit > 0
            || (*usage).local_blks_read > 0
            || (*usage).local_blks_dirtied > 0
            || (*usage).local_blks_written > 0;
        let has_temp: bool = (*usage).temp_blks_read > 0 || (*usage).temp_blks_written > 0;
        let has_shared_timing: bool = !INSTR_TIME_IS_ZERO((*usage).shared_blk_read_time)
            || !INSTR_TIME_IS_ZERO((*usage).shared_blk_write_time);
        let has_local_timing: bool = !INSTR_TIME_IS_ZERO((*usage).local_blk_read_time)
            || !INSTR_TIME_IS_ZERO((*usage).local_blk_write_time);
        let has_temp_timing: bool = !INSTR_TIME_IS_ZERO((*usage).temp_blk_read_time)
            || !INSTR_TIME_IS_ZERO((*usage).temp_blk_write_time);

        /* Show only positive counter values. */
        if has_shared || has_local || has_temp {
            ExplainIndentText(es);
            appendStringInfoString((*es).str_, c"Buffers:".as_ptr());

            if has_shared {
                appendStringInfoString((*es).str_, c" shared".as_ptr());
                if (*usage).shared_blks_hit > 0 {
                    /* " hit=%" PRId64 */
                    appendStringInfo!((*es).str_, " hit=%lld", (*usage).shared_blks_hit);
                }
                if (*usage).shared_blks_read > 0 {
                    /* " read=%" PRId64 */
                    appendStringInfo!((*es).str_, " read=%lld", (*usage).shared_blks_read);
                }
                if (*usage).shared_blks_dirtied > 0 {
                    /* " dirtied=%" PRId64 */
                    appendStringInfo!((*es).str_, " dirtied=%lld", (*usage).shared_blks_dirtied);
                }
                if (*usage).shared_blks_written > 0 {
                    /* " written=%" PRId64 */
                    appendStringInfo!((*es).str_, " written=%lld", (*usage).shared_blks_written);
                }
                if has_local || has_temp {
                    appendStringInfoChar((*es).str_, b',' as c_char);
                }
            }
            if has_local {
                appendStringInfoString((*es).str_, c" local".as_ptr());
                if (*usage).local_blks_hit > 0 {
                    /* " hit=%" PRId64 */
                    appendStringInfo!((*es).str_, " hit=%lld", (*usage).local_blks_hit);
                }
                if (*usage).local_blks_read > 0 {
                    /* " read=%" PRId64 */
                    appendStringInfo!((*es).str_, " read=%lld", (*usage).local_blks_read);
                }
                if (*usage).local_blks_dirtied > 0 {
                    /* " dirtied=%" PRId64 */
                    appendStringInfo!((*es).str_, " dirtied=%lld", (*usage).local_blks_dirtied);
                }
                if (*usage).local_blks_written > 0 {
                    /* " written=%" PRId64 */
                    appendStringInfo!((*es).str_, " written=%lld", (*usage).local_blks_written);
                }
                if has_temp {
                    appendStringInfoChar((*es).str_, b',' as c_char);
                }
            }
            if has_temp {
                appendStringInfoString((*es).str_, c" temp".as_ptr());
                if (*usage).temp_blks_read > 0 {
                    /* " read=%" PRId64 */
                    appendStringInfo!((*es).str_, " read=%lld", (*usage).temp_blks_read);
                }
                if (*usage).temp_blks_written > 0 {
                    /* " written=%" PRId64 */
                    appendStringInfo!((*es).str_, " written=%lld", (*usage).temp_blks_written);
                }
            }
            appendStringInfoChar((*es).str_, b'\n' as c_char);
        }

        /* As above, show only positive counter values. */
        if has_shared_timing || has_local_timing || has_temp_timing {
            ExplainIndentText(es);
            appendStringInfoString((*es).str_, c"I/O Timings:".as_ptr());

            if has_shared_timing {
                appendStringInfoString((*es).str_, c" shared".as_ptr());
                if !INSTR_TIME_IS_ZERO((*usage).shared_blk_read_time) {
                    appendStringInfo!(
                        (*es).str_,
                        " read=%0.3f",
                        INSTR_TIME_GET_MILLISEC((*usage).shared_blk_read_time)
                    );
                }
                if !INSTR_TIME_IS_ZERO((*usage).shared_blk_write_time) {
                    appendStringInfo!(
                        (*es).str_,
                        " write=%0.3f",
                        INSTR_TIME_GET_MILLISEC((*usage).shared_blk_write_time)
                    );
                }
                if has_local_timing || has_temp_timing {
                    appendStringInfoChar((*es).str_, b',' as c_char);
                }
            }
            if has_local_timing {
                appendStringInfoString((*es).str_, c" local".as_ptr());
                if !INSTR_TIME_IS_ZERO((*usage).local_blk_read_time) {
                    appendStringInfo!(
                        (*es).str_,
                        " read=%0.3f",
                        INSTR_TIME_GET_MILLISEC((*usage).local_blk_read_time)
                    );
                }
                if !INSTR_TIME_IS_ZERO((*usage).local_blk_write_time) {
                    appendStringInfo!(
                        (*es).str_,
                        " write=%0.3f",
                        INSTR_TIME_GET_MILLISEC((*usage).local_blk_write_time)
                    );
                }
                if has_temp_timing {
                    appendStringInfoChar((*es).str_, b',' as c_char);
                }
            }
            if has_temp_timing {
                appendStringInfoString((*es).str_, c" temp".as_ptr());
                if !INSTR_TIME_IS_ZERO((*usage).temp_blk_read_time) {
                    appendStringInfo!(
                        (*es).str_,
                        " read=%0.3f",
                        INSTR_TIME_GET_MILLISEC((*usage).temp_blk_read_time)
                    );
                }
                if !INSTR_TIME_IS_ZERO((*usage).temp_blk_write_time) {
                    appendStringInfo!(
                        (*es).str_,
                        " write=%0.3f",
                        INSTR_TIME_GET_MILLISEC((*usage).temp_blk_write_time)
                    );
                }
            }
            appendStringInfoChar((*es).str_, b'\n' as c_char);
        }
    } else {
        ExplainPropertyInteger(
            c"Shared Hit Blocks".as_ptr(),
            null(),
            (*usage).shared_blks_hit,
            es,
        );
        ExplainPropertyInteger(
            c"Shared Read Blocks".as_ptr(),
            null(),
            (*usage).shared_blks_read,
            es,
        );
        ExplainPropertyInteger(
            c"Shared Dirtied Blocks".as_ptr(),
            null(),
            (*usage).shared_blks_dirtied,
            es,
        );
        ExplainPropertyInteger(
            c"Shared Written Blocks".as_ptr(),
            null(),
            (*usage).shared_blks_written,
            es,
        );
        ExplainPropertyInteger(
            c"Local Hit Blocks".as_ptr(),
            null(),
            (*usage).local_blks_hit,
            es,
        );
        ExplainPropertyInteger(
            c"Local Read Blocks".as_ptr(),
            null(),
            (*usage).local_blks_read,
            es,
        );
        ExplainPropertyInteger(
            c"Local Dirtied Blocks".as_ptr(),
            null(),
            (*usage).local_blks_dirtied,
            es,
        );
        ExplainPropertyInteger(
            c"Local Written Blocks".as_ptr(),
            null(),
            (*usage).local_blks_written,
            es,
        );
        ExplainPropertyInteger(
            c"Temp Read Blocks".as_ptr(),
            null(),
            (*usage).temp_blks_read,
            es,
        );
        ExplainPropertyInteger(
            c"Temp Written Blocks".as_ptr(),
            null(),
            (*usage).temp_blks_written,
            es,
        );
        if track_io_timing {
            ExplainPropertyFloat(
                c"Shared I/O Read Time".as_ptr(),
                c"ms".as_ptr(),
                INSTR_TIME_GET_MILLISEC((*usage).shared_blk_read_time),
                3,
                es,
            );
            ExplainPropertyFloat(
                c"Shared I/O Write Time".as_ptr(),
                c"ms".as_ptr(),
                INSTR_TIME_GET_MILLISEC((*usage).shared_blk_write_time),
                3,
                es,
            );
            ExplainPropertyFloat(
                c"Local I/O Read Time".as_ptr(),
                c"ms".as_ptr(),
                INSTR_TIME_GET_MILLISEC((*usage).local_blk_read_time),
                3,
                es,
            );
            ExplainPropertyFloat(
                c"Local I/O Write Time".as_ptr(),
                c"ms".as_ptr(),
                INSTR_TIME_GET_MILLISEC((*usage).local_blk_write_time),
                3,
                es,
            );
            ExplainPropertyFloat(
                c"Temp I/O Read Time".as_ptr(),
                c"ms".as_ptr(),
                INSTR_TIME_GET_MILLISEC((*usage).temp_blk_read_time),
                3,
                es,
            );
            ExplainPropertyFloat(
                c"Temp I/O Write Time".as_ptr(),
                c"ms".as_ptr(),
                INSTR_TIME_GET_MILLISEC((*usage).temp_blk_write_time),
                3,
                es,
            );
        }
    }
}

/*
 * Show WAL usage details.
 */
unsafe fn show_wal_usage(es: *mut ExplainState, usage: *const WalUsage) {
    if (*es).format == EXPLAIN_FORMAT_TEXT {
        /* Show only positive counter values. */
        if ((*usage).wal_records > 0)
            || ((*usage).wal_fpi > 0)
            || ((*usage).wal_bytes > 0)
            || ((*usage).wal_buffers_full > 0)
            || ((*usage).wal_fpi_bytes > 0)
        {
            ExplainIndentText(es);
            appendStringInfoString((*es).str_, c"WAL:".as_ptr());

            if (*usage).wal_records > 0 {
                /* " records=%" PRId64 */
                appendStringInfo!((*es).str_, " records=%lld", (*usage).wal_records);
            }
            if (*usage).wal_fpi > 0 {
                /* " fpi=%" PRId64 */
                appendStringInfo!((*es).str_, " fpi=%lld", (*usage).wal_fpi);
            }
            if (*usage).wal_bytes > 0 {
                /* " bytes=%" PRIu64 */
                appendStringInfo!((*es).str_, " bytes=%llu", (*usage).wal_bytes);
            }
            if (*usage).wal_fpi_bytes > 0 {
                /* " fpi bytes=%" PRIu64 */
                appendStringInfo!((*es).str_, " fpi bytes=%llu", (*usage).wal_fpi_bytes);
            }
            if (*usage).wal_buffers_full > 0 {
                /* " buffers full=%" PRId64 */
                appendStringInfo!((*es).str_, " buffers full=%lld", (*usage).wal_buffers_full);
            }
            appendStringInfoChar((*es).str_, b'\n' as c_char);
        }
    } else {
        ExplainPropertyInteger(c"WAL Records".as_ptr(), null(), (*usage).wal_records, es);
        ExplainPropertyInteger(c"WAL FPI".as_ptr(), null(), (*usage).wal_fpi, es);
        ExplainPropertyUInteger(c"WAL Bytes".as_ptr(), null(), (*usage).wal_bytes, es);
        ExplainPropertyUInteger(
            c"WAL FPI Bytes".as_ptr(),
            null(),
            (*usage).wal_fpi_bytes,
            es,
        );
        ExplainPropertyInteger(
            c"WAL Buffers Full".as_ptr(),
            null(),
            (*usage).wal_buffers_full,
            es,
        );
    }
}

/*
 * Show memory usage details.
 */
unsafe fn show_memory_counters(es: *mut ExplainState, mem_counters: *const MemoryContextCounters) {
    /* BYTES_TO_KILOBYTES of a Size difference: computed in size_t, then converted to int64 */
    let memUsedkB: int64 = BYTES_TO_KILOBYTES(
        (*mem_counters)
            .totalspace
            .wrapping_sub((*mem_counters).freespace),
    ) as int64;
    /* BYTES_TO_KILOBYTES of a Size: computed in size_t, then converted to int64 */
    let memAllocatedkB: int64 = BYTES_TO_KILOBYTES((*mem_counters).totalspace) as int64;

    if (*es).format == EXPLAIN_FORMAT_TEXT {
        ExplainIndentText(es);
        /* "Memory: used=" INT64_FORMAT "kB  allocated=" INT64_FORMAT "kB" */
        appendStringInfo!(
            (*es).str_,
            "Memory: used=%lldkB  allocated=%lldkB",
            memUsedkB,
            memAllocatedkB
        );
        appendStringInfoChar((*es).str_, b'\n' as c_char);
    } else {
        ExplainPropertyInteger(c"Memory Used".as_ptr(), c"kB".as_ptr(), memUsedkB, es);
        ExplainPropertyInteger(
            c"Memory Allocated".as_ptr(),
            c"kB".as_ptr(),
            memAllocatedkB,
            es,
        );
    }
}

/*
 * Add some additional details about an IndexScan or IndexOnlyScan
 */
unsafe fn ExplainIndexScanDetails(
    indexid: Oid,
    indexorderdir: ScanDirection,
    es: *mut ExplainState,
) {
    let indexname: *const c_char = explain_get_index_name(indexid);

    if (*es).format == EXPLAIN_FORMAT_TEXT {
        if ScanDirectionIsBackward(indexorderdir) {
            appendStringInfoString((*es).str_, c" Backward".as_ptr());
        }
        appendStringInfo!((*es).str_, " using %s", quote_identifier(indexname));
    } else {
        let scandir: *const c_char;

        match indexorderdir {
            BackwardScanDirection => {
                scandir = c"Backward".as_ptr();
            }
            ForwardScanDirection => {
                scandir = c"Forward".as_ptr();
            }
            _ => {
                scandir = c"???".as_ptr();
            }
        }
        ExplainPropertyText(c"Scan Direction".as_ptr(), scandir, es);
        ExplainPropertyText(c"Index Name".as_ptr(), indexname, es);
    }
}

/*
 * Show the target of a Scan node
 */
unsafe fn ExplainScanTarget(plan: *mut Scan, es: *mut ExplainState) {
    ExplainTargetRel(plan as *mut Plan, (*plan).scanrelid, es);
}

/*
 * Show the target of a ModifyTable node
 *
 * Here we show the nominal target (ie, the relation that was named in the
 * original query).  If the actual target(s) is/are different, we'll show them
 * in show_modifytable_info().
 */
unsafe fn ExplainModifyTarget(plan: *mut ModifyTable, es: *mut ExplainState) {
    ExplainTargetRel(plan as *mut Plan, (*plan).nominalRelation, es);
}

/*
 * Show the target relation of a scan or modify node
 */
unsafe fn ExplainTargetRel(plan: *mut Plan, rti: Index, es: *mut ExplainState) {
    pg_func!(ExplainTargetRel);
    let mut objectname: *mut c_char = null_mut();
    let mut namespace: *mut c_char = null_mut();
    let mut objecttag: *const c_char = null();
    let rte: *mut RangeTblEntry;
    let mut refname: *mut c_char;

    /*
     * rt_fetch(rti, es->rtable): the macro computes (rti)-1 in unsigned int
     * and list_nth takes it as an int; the twin's int arithmetic gives the
     * same bits.
     */
    rte = rt_fetch(rti as c_int, (*es).rtable);
    /* rti - 1: computed in unsigned int, converted to list_nth's int */
    refname = list_nth((*es).rtable_names, rti.wrapping_sub(1) as c_int) as *mut c_char;
    if refname.is_null() {
        refname = (*(*rte).eref).aliasname;
    }

    match nodeTag(plan) {
        T_SeqScan | T_SampleScan | T_IndexScan | T_IndexOnlyScan | T_BitmapHeapScan | T_TidScan
        | T_TidRangeScan | T_ForeignScan | T_CustomScan | T_ModifyTable => {
            /* Assert it's on a real relation */
            Assert!((*rte).rtekind == RTE_RELATION);
            objectname = get_rel_name((*rte).relid);
            if (*es).verbose {
                namespace = get_namespace_name_or_temp(get_rel_namespace((*rte).relid));
            }
            objecttag = c"Relation Name".as_ptr();
        }
        T_FunctionScan => {
            let fscan: *mut FunctionScan = plan as *mut FunctionScan;

            /* Assert it's on a RangeFunction */
            Assert!((*rte).rtekind == RTE_FUNCTION);

            /*
             * If the expression is still a function call of a single
             * function, we can get the real name of the function.
             * Otherwise, punt.  (Even if it was a single function call
             * originally, the optimizer could have simplified it away.)
             */
            if list_length((*fscan).functions) == 1 {
                let rtfunc: *mut RangeTblFunction =
                    *linitial((*fscan).functions) as *mut RangeTblFunction;

                if IsA((*rtfunc).funcexpr, T_FuncExpr) {
                    let funcexpr: *mut FuncExpr = (*rtfunc).funcexpr as *mut FuncExpr;
                    let funcid: Oid = (*funcexpr).funcid;

                    objectname = get_func_name(funcid);
                    if (*es).verbose {
                        namespace = get_namespace_name_or_temp(get_func_namespace(funcid));
                    }
                }
            }
            objecttag = c"Function Name".as_ptr();
        }
        T_TableFuncScan => {
            let tablefunc: *mut TableFunc = (*(plan as *mut TableFuncScan)).tablefunc;

            Assert!((*rte).rtekind == RTE_TABLEFUNC);
            match (*tablefunc).functype {
                TFT_XMLTABLE => {
                    objectname = c"xmltable".as_ptr() as *mut c_char;
                }
                TFT_JSON_TABLE => {
                    objectname = c"json_table".as_ptr() as *mut c_char;
                }
                _ => {
                    elog!(
                        ERROR,
                        "invalid TableFunc type %d",
                        (*tablefunc).functype as c_int
                    );
                }
            }
            objecttag = c"Table Function Name".as_ptr();
        }
        T_ValuesScan => {
            Assert!((*rte).rtekind == RTE_VALUES);
        }
        T_CteScan => {
            /* Assert it's on a non-self-reference CTE */
            Assert!((*rte).rtekind == RTE_CTE);
            Assert!(!(*rte).self_reference);
            objectname = (*rte).ctename;
            objecttag = c"CTE Name".as_ptr();
        }
        T_NamedTuplestoreScan => {
            Assert!((*rte).rtekind == RTE_NAMEDTUPLESTORE);
            objectname = (*rte).enrname;
            objecttag = c"Tuplestore Name".as_ptr();
        }
        T_WorkTableScan => {
            /* Assert it's on a self-reference CTE */
            Assert!((*rte).rtekind == RTE_CTE);
            Assert!((*rte).self_reference);
            objectname = (*rte).ctename;
            objecttag = c"CTE Name".as_ptr();
        }
        _ => {}
    }

    if (*es).format == EXPLAIN_FORMAT_TEXT {
        appendStringInfoString((*es).str_, c" on".as_ptr());
        if !namespace.is_null() {
            appendStringInfo!(
                (*es).str_,
                " %s.%s",
                quote_identifier(namespace),
                quote_identifier(objectname)
            );
        } else if !objectname.is_null() {
            appendStringInfo!((*es).str_, " %s", quote_identifier(objectname));
        }
        if objectname.is_null() || strcmp(refname, objectname) != 0 {
            appendStringInfo!((*es).str_, " %s", quote_identifier(refname));
        }
    } else {
        if !objecttag.is_null() && !objectname.is_null() {
            ExplainPropertyText(objecttag, objectname, es);
        }
        if !namespace.is_null() {
            ExplainPropertyText(c"Schema".as_ptr(), namespace, es);
        }
        ExplainPropertyText(c"Alias".as_ptr(), refname, es);
    }
}

/*
 * Show extra information for a ModifyTable node
 *
 * We have three objectives here.  First, if there's more than one target
 * table or it's different from the nominal target, identify the actual
 * target(s).  Second, give FDWs a chance to display extra info about foreign
 * targets.  Third, show information about ON CONFLICT.
 */
unsafe fn show_modifytable_info(
    mtstate: *mut ModifyTableState,
    ancestors: *mut List,
    es: *mut ExplainState,
) {
    let node: *mut ModifyTable = (*mtstate).ps.plan as *mut ModifyTable;
    let operation: *const c_char;
    let foperation: *const c_char;
    let labeltargets: bool;
    let mut j: c_int;
    let mut idxNames: *mut List = NIL;
    let mut lst: *mut ListCell;

    match (*node).operation {
        CMD_INSERT => {
            operation = c"Insert".as_ptr();
            foperation = c"Foreign Insert".as_ptr();
        }
        CMD_UPDATE => {
            operation = c"Update".as_ptr();
            foperation = c"Foreign Update".as_ptr();
        }
        CMD_DELETE => {
            operation = c"Delete".as_ptr();
            foperation = c"Foreign Delete".as_ptr();
        }
        CMD_MERGE => {
            operation = c"Merge".as_ptr();
            /* XXX unsupported for now, but avoid compiler noise */
            foperation = c"Foreign Merge".as_ptr();
        }
        _ => {
            operation = c"???".as_ptr();
            foperation = c"Foreign ???".as_ptr();
        }
    }

    /*
     * Should we explicitly label target relations?
     *
     * If there's only one target relation, do not list it if it's the
     * relation named in the query, or if it has been pruned.  (Normally
     * mtstate->resultRelInfo doesn't include pruned relations, but a single
     * pruned target relation may be present, if all other target relations
     * have been pruned.  See ExecInitModifyTable().)
     */
    labeltargets = (*mtstate).mt_nrels > 1
        || ((*mtstate).mt_nrels == 1
            && (*(*mtstate).resultRelInfo).ri_RangeTableIndex != (*node).nominalRelation
            && bms_is_member(
                (*(*mtstate).resultRelInfo).ri_RangeTableIndex as c_int,
                (*(*mtstate).ps.state).es_unpruned_relids,
            ));

    if labeltargets {
        ExplainOpenGroup(
            c"Target Tables".as_ptr(),
            c"Target Tables".as_ptr(),
            false,
            es,
        );
    }

    j = 0;
    while j < (*mtstate).mt_nrels {
        let resultRelInfo: *mut ResultRelInfo = (*mtstate).resultRelInfo.offset(j as isize);
        let fdwroutine: *mut FdwRoutine = (*resultRelInfo).ri_FdwRoutine;

        if labeltargets {
            /* Open a group for this target */
            ExplainOpenGroup(c"Target Table".as_ptr(), null(), true, es);

            /*
             * In text mode, decorate each target with operation type, so that
             * ExplainTargetRel's output of " on foo" will read nicely.
             */
            if (*es).format == EXPLAIN_FORMAT_TEXT {
                ExplainIndentText(es);
                appendStringInfoString(
                    (*es).str_,
                    if !fdwroutine.is_null() {
                        foperation
                    } else {
                        operation
                    },
                );
            }

            /* Identify target */
            ExplainTargetRel(node as *mut Plan, (*resultRelInfo).ri_RangeTableIndex, es);

            if (*es).format == EXPLAIN_FORMAT_TEXT {
                appendStringInfoChar((*es).str_, b'\n' as c_char);
                (*es).indent = (*es).indent.wrapping_add(1);
            }
        }

        /* Give FDW a chance if needed */
        if !(*resultRelInfo).ri_usesFdwDirectModify
            && !fdwroutine.is_null()
            && (*fdwroutine).ExplainForeignModify.is_some()
        {
            let fdw_private: *mut List = list_nth((*mtstate).mt_fdwPrivLists, j) as *mut List;

            (*fdwroutine).ExplainForeignModify.unwrap_unchecked()(
                mtstate,
                resultRelInfo,
                fdw_private,
                j,
                es,
            );
        }

        if labeltargets {
            /* Undo the indentation we added in text format */
            if (*es).format == EXPLAIN_FORMAT_TEXT {
                (*es).indent = (*es).indent.wrapping_sub(1);
            }

            /* Close the group */
            ExplainCloseGroup(c"Target Table".as_ptr(), null(), true, es);
        }
        j += 1;
    }

    /* Gather names of ON CONFLICT arbiter indexes */
    foreach!(lst, (*node).arbiterIndexes, {
        let indexname: *mut c_char = get_rel_name(lfirst_oid(lst));

        idxNames = lappend(idxNames, indexname as *mut c_void);
    });

    if (*node).onConflictAction != ONCONFLICT_NONE {
        let mut resolution: *const c_char = null();

        if (*node).onConflictAction == ONCONFLICT_NOTHING {
            resolution = c"NOTHING".as_ptr();
        } else if (*node).onConflictAction == ONCONFLICT_UPDATE {
            resolution = c"UPDATE".as_ptr();
        } else {
            Assert!((*node).onConflictAction == ONCONFLICT_SELECT);
            match (*node).onConflictLockStrength {
                LCS_NONE => {
                    resolution = c"SELECT".as_ptr();
                }
                LCS_FORKEYSHARE => {
                    resolution = c"SELECT FOR KEY SHARE".as_ptr();
                }
                LCS_FORSHARE => {
                    resolution = c"SELECT FOR SHARE".as_ptr();
                }
                LCS_FORNOKEYUPDATE => {
                    resolution = c"SELECT FOR NO KEY UPDATE".as_ptr();
                }
                LCS_FORUPDATE => {
                    resolution = c"SELECT FOR UPDATE".as_ptr();
                }
                /* the C's switch has no default: resolution stays NULL */
                _ => {}
            }
        }

        ExplainPropertyText(c"Conflict Resolution".as_ptr(), resolution, es);

        /*
         * Don't display arbiter indexes at all when DO NOTHING variant
         * implicitly ignores all conflicts
         */
        if !idxNames.is_null() {
            ExplainPropertyList(c"Conflict Arbiter Indexes".as_ptr(), idxNames, es);
        }

        /* ON CONFLICT DO SELECT/UPDATE WHERE qual is specially displayed */
        if !(*node).onConflictWhere.is_null() {
            show_upper_qual(
                (*node).onConflictWhere as *mut List,
                c"Conflict Filter".as_ptr(),
                &raw mut (*mtstate).ps,
                ancestors,
                es,
            );
            show_instrumentation_count(
                c"Rows Removed by Conflict Filter".as_ptr(),
                1,
                &raw mut (*mtstate).ps,
                es,
            );
        }

        /* EXPLAIN ANALYZE display of actual outcome for each tuple proposed */
        if (*es).analyze && !(*mtstate).ps.instrument.is_null() {
            let total: c_double;
            let insert_path: c_double;
            let other_path: c_double;

            InstrEndLoop((*outerPlanState(mtstate)).instrument);

            /* count the number of source rows */
            total = (*(*outerPlanState(mtstate)).instrument).ntuples;
            other_path = (*(*mtstate).ps.instrument).ntuples2;
            insert_path = total - other_path;

            ExplainPropertyFloat(c"Tuples Inserted".as_ptr(), null(), insert_path, 0, es);
            ExplainPropertyFloat(c"Conflicting Tuples".as_ptr(), null(), other_path, 0, es);
        }
    } else if (*node).operation == CMD_MERGE {
        /* EXPLAIN ANALYZE display of tuples processed */
        if (*es).analyze && !(*mtstate).ps.instrument.is_null() {
            let total: c_double;
            let insert_path: c_double;
            let update_path: c_double;
            let delete_path: c_double;
            let skipped_path: c_double;

            InstrEndLoop((*outerPlanState(mtstate)).instrument);

            /* count the number of source rows */
            total = (*(*outerPlanState(mtstate)).instrument).ntuples;
            insert_path = (*mtstate).mt_merge_inserted;
            update_path = (*mtstate).mt_merge_updated;
            delete_path = (*mtstate).mt_merge_deleted;
            skipped_path = total - insert_path - update_path - delete_path;
            Assert!(skipped_path >= 0 as c_double);

            if (*es).format == EXPLAIN_FORMAT_TEXT {
                if total > 0 as c_double {
                    ExplainIndentText(es);
                    appendStringInfoString((*es).str_, c"Tuples:".as_ptr());
                    if insert_path > 0 as c_double {
                        appendStringInfo!((*es).str_, " inserted=%.0f", insert_path);
                    }
                    if update_path > 0 as c_double {
                        appendStringInfo!((*es).str_, " updated=%.0f", update_path);
                    }
                    if delete_path > 0 as c_double {
                        appendStringInfo!((*es).str_, " deleted=%.0f", delete_path);
                    }
                    if skipped_path > 0 as c_double {
                        appendStringInfo!((*es).str_, " skipped=%.0f", skipped_path);
                    }
                    appendStringInfoChar((*es).str_, b'\n' as c_char);
                }
            } else {
                ExplainPropertyFloat(c"Tuples Inserted".as_ptr(), null(), insert_path, 0, es);
                ExplainPropertyFloat(c"Tuples Updated".as_ptr(), null(), update_path, 0, es);
                ExplainPropertyFloat(c"Tuples Deleted".as_ptr(), null(), delete_path, 0, es);
                ExplainPropertyFloat(c"Tuples Skipped".as_ptr(), null(), skipped_path, 0, es);
            }
        }
    }

    if labeltargets {
        ExplainCloseGroup(
            c"Target Tables".as_ptr(),
            c"Target Tables".as_ptr(),
            false,
            es,
        );
    }
}

/*
 * Explain what a "Result" node replaced.
 */
unsafe fn show_result_replacement_info(result: *mut Result, es: *mut ExplainState) {
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let mut nrels: c_int = 0;
    let mut rti: c_int = -1;
    let mut found_non_result: bool = false;
    let mut replacement_type: *mut c_char = c"???".as_ptr() as *mut c_char;

    /* If the Result node has a subplan, it didn't replace anything. */
    if !(*result).plan.lefttree.is_null() {
        return;
    }

    /* Gating result nodes should have a subplan, and we don't. */
    Assert!((*result).result_type != RESULT_TYPE_GATING);

    match (*result).result_type {
        RESULT_TYPE_GATING => {
            replacement_type = c"Gating".as_ptr() as *mut c_char;
        }
        RESULT_TYPE_SCAN => {
            replacement_type = c"Scan".as_ptr() as *mut c_char;
        }
        RESULT_TYPE_JOIN => {
            replacement_type = c"Join".as_ptr() as *mut c_char;
        }
        RESULT_TYPE_UPPER => {
            /* a small white lie */
            replacement_type = c"Aggregate".as_ptr() as *mut c_char;
        }
        RESULT_TYPE_MINMAX => {
            replacement_type = c"MinMaxAggregate".as_ptr() as *mut c_char;
        }
        /* the C's switch has no default: replacement_type stays "???" */
        _ => {}
    }

    /*
     * Build up a comma-separated list of user-facing names for the range
     * table entries in the relids set.
     */
    initStringInfo(buf.as_mut_ptr());
    loop {
        rti = bms_next_member((*result).relids, rti);
        if rti < 0 {
            break;
        }
        let rte: *mut RangeTblEntry = rt_fetch(rti, (*es).rtable);
        let mut refname: *mut c_char;

        /*
         * add_outer_joins_to_relids will add join RTIs to the relids set of a
         * join; if that join is then replaced with a Result node, we may see
         * such RTIs here. But we want to completely ignore those here,
         * because "a LEFT JOIN b ON whatever" is a join between a and b, not
         * a join between a, b, and an unnamed join.
         */
        if (*rte).rtekind == RTE_JOIN {
            continue;
        }

        /* Count the number of rels that aren't ignored completely. */
        nrels += 1;

        /* Work out what reference name to use and add it to the string. */
        refname = list_nth((*es).rtable_names, rti.wrapping_sub(1)) as *mut c_char;
        if refname.is_null() {
            refname = (*(*rte).eref).aliasname;
        }
        if (*buf.as_ptr()).len > 0 {
            appendStringInfoString(buf.as_mut_ptr(), c", ".as_ptr());
        }
        appendStringInfoString(buf.as_mut_ptr(), refname);

        /* Keep track of whether we see anything other than RTE_RESULT. */
        if (*rte).rtekind != RTE_RESULT {
            found_non_result = true;
        }
    }

    /*
     * If this Result node is because of a single RTE that is RTE_RESULT, it
     * is not really replacing anything at all, because there's no other
     * method for implementing a scan of such an RTE, so we don't display the
     * Replaces line in such cases.
     */
    if nrels <= 1 && !found_non_result && (*result).result_type == RESULT_TYPE_SCAN {
        return;
    }

    /* Say what we replaced, with list of rels if available. */
    if (*buf.as_ptr()).len == 0 {
        ExplainPropertyText(c"Replaces".as_ptr(), replacement_type, es);
    } else {
        let s: *mut c_char = psprintf!("%s on %s", replacement_type, (*buf.as_ptr()).data);

        ExplainPropertyText(c"Replaces".as_ptr(), s, es);
    }
}

/*
 * Explain the constituent plans of an Append, MergeAppend,
 * BitmapAnd, or BitmapOr node.
 *
 * The ancestors list should already contain the immediate parent of these
 * plans.
 */
unsafe fn ExplainMemberNodes(
    planstates: *mut *mut PlanState,
    nplans: c_int,
    ancestors: *mut List,
    es: *mut ExplainState,
) {
    let mut j: c_int;

    j = 0;
    while j < nplans {
        ExplainNode(
            *planstates.offset(j as isize),
            ancestors,
            c"Member".as_ptr(),
            null(),
            es,
        );
        j += 1;
    }
}

/*
 * Report about any pruned subnodes of an Append or MergeAppend node.
 *
 * nplans indicates the number of live subplans.
 * nchildren indicates the original number of subnodes in the Plan;
 * some of these may have been pruned by the run-time pruning code.
 */
unsafe fn ExplainMissingMembers(nplans: c_int, nchildren: c_int, es: *mut ExplainState) {
    if nplans < nchildren || (*es).format != EXPLAIN_FORMAT_TEXT {
        ExplainPropertyInteger(
            c"Subplans Removed".as_ptr(),
            null(),
            nchildren.wrapping_sub(nplans) as int64,
            es,
        );
    }
}

/*
 * Explain a list of SubPlans (or initPlans, which also use SubPlan nodes).
 *
 * The ancestors list should already contain the immediate parent of these
 * SubPlans.
 */
unsafe fn ExplainSubPlans(
    plans: *mut List,
    mut ancestors: *mut List,
    relationship: *const c_char,
    es: *mut ExplainState,
) {
    let mut lst: *mut ListCell;

    foreach!(lst, plans, {
        let sps: *mut SubPlanState = *lfirst(lst) as *mut SubPlanState;
        let sp: *mut SubPlan = (*sps).subplan;
        let cooked_plan_name: *mut c_char;

        /*
         * There can be multiple SubPlan nodes referencing the same physical
         * subplan (same plan_id, which is its index in PlannedStmt.subplans).
         * We should print a subplan only once, so track which ones we already
         * printed.  This state must be global across the plan tree, since the
         * duplicate nodes could be in different plan nodes, eg both a bitmap
         * indexscan's indexqual and its parent heapscan's recheck qual.  (We
         * do not worry too much about which plan node we show the subplan as
         * attached to in such cases.)
         */
        if bms_is_member((*sp).plan_id, (*es).printed_subplans) {
            continue;
        }
        (*es).printed_subplans = bms_add_member((*es).printed_subplans, (*sp).plan_id);

        /*
         * Treat the SubPlan node as an ancestor of the plan node(s) within
         * it, so that ruleutils.c can find the referents of subplan
         * parameters.
         */
        ancestors = lcons(sp as *mut c_void, ancestors);

        /*
         * The plan has a name like exists_1 or rowcompare_2, but here we want
         * to prefix that with CTE, InitPlan, or SubPlan, as appropriate, for
         * display purposes.
         */
        if (*sp).subLinkType == CTE_SUBLINK {
            cooked_plan_name = psprintf!("CTE %s", (*sp).plan_name);
        } else if (*sp).isInitPlan {
            cooked_plan_name = psprintf!("InitPlan %s", (*sp).plan_name);
        } else {
            cooked_plan_name = psprintf!("SubPlan %s", (*sp).plan_name);
        }

        ExplainNode(
            (*sps).planstate,
            ancestors,
            relationship,
            cooked_plan_name,
            es,
        );

        ancestors = list_delete_first(ancestors);
    });
}

/*
 * Explain a list of children of a CustomScan.
 */
unsafe fn ExplainCustomChildren(
    css: *mut CustomScanState,
    ancestors: *mut List,
    es: *mut ExplainState,
) {
    let mut cell: *mut ListCell;
    let label: *const c_char = if list_length((*css).custom_ps) != 1 {
        c"children".as_ptr()
    } else {
        c"child".as_ptr()
    };

    foreach!(cell, (*css).custom_ps, {
        ExplainNode(
            *lfirst(cell) as *mut PlanState,
            ancestors,
            label,
            null(),
            es,
        );
    });
}

/*
 * Create a per-plan-node workspace for collecting per-worker data.
 *
 * Output related to each worker will be temporarily "set aside" into a
 * separate buffer, which we'll merge into the main output stream once
 * we've processed all data for the plan node.  This makes it feasible to
 * generate a coherent sub-group of fields for each worker, even though the
 * code that produces the fields is in several different places in this file.
 * Formatting of such a set-aside field group is managed by
 * ExplainOpenSetAsideGroup and ExplainSaveGroup/ExplainRestoreGroup.
 */
unsafe fn ExplainCreateWorkersState(num_workers: c_int) -> *mut ExplainWorkersState {
    let wstate: *mut ExplainWorkersState;

    wstate = palloc_object::<ExplainWorkersState>();
    (*wstate).num_workers = num_workers;
    /* num_workers * sizeof(...): the int is converted to size_t */
    (*wstate).worker_inited =
        palloc0((num_workers as Size).wrapping_mul(size_of::<bool>())) as *mut bool;
    (*wstate).worker_str = palloc0((num_workers as Size).wrapping_mul(size_of::<StringInfoData>()))
        as *mut StringInfoData;
    (*wstate).worker_state_save =
        palloc((num_workers as Size).wrapping_mul(size_of::<c_int>())) as *mut c_int;
    wstate
}

/*
 * Begin or resume output into the set-aside group for worker N.
 */
unsafe fn ExplainOpenWorker(n: c_int, es: *mut ExplainState) {
    let wstate: *mut ExplainWorkersState = (*es).workers_state;

    Assert!(!wstate.is_null());
    Assert!(n >= 0 && n < (*wstate).num_workers);

    /* Save prior output buffer pointer */
    (*wstate).prev_str = (*es).str_;

    if !*(*wstate).worker_inited.offset(n as isize) {
        /* First time through, so create the buffer for this worker */
        initStringInfo((*wstate).worker_str.offset(n as isize));
        (*es).str_ = (*wstate).worker_str.offset(n as isize);

        /*
         * Push suitable initial formatting state for this worker's field
         * group.  We allow one extra logical nesting level, since this group
         * will eventually be wrapped in an outer "Workers" group.
         */
        ExplainOpenSetAsideGroup(c"Worker".as_ptr(), null(), true, 2, es);

        /*
         * In non-TEXT formats we always emit a "Worker Number" field, even if
         * there's no other data for this worker.
         */
        if (*es).format != EXPLAIN_FORMAT_TEXT {
            ExplainPropertyInteger(c"Worker Number".as_ptr(), null(), n as int64, es);
        }

        *(*wstate).worker_inited.offset(n as isize) = true;
    } else {
        /* Resuming output for a worker we've already emitted some data for */
        (*es).str_ = (*wstate).worker_str.offset(n as isize);

        /* Restore formatting state saved by last ExplainCloseWorker() */
        ExplainRestoreGroup(es, 2, (*wstate).worker_state_save.offset(n as isize));
    }

    /*
     * In TEXT format, prefix the first output line for this worker with
     * "Worker N:".  Then, any additional lines should be indented one more
     * stop than the "Worker N" line is.
     */
    if (*es).format == EXPLAIN_FORMAT_TEXT {
        if (*(*es).str_).len == 0 {
            ExplainIndentText(es);
            appendStringInfo!((*es).str_, "Worker %d:  ", n);
        }

        (*es).indent = (*es).indent.wrapping_add(1);
    }
}

/*
 * End output for worker N --- must pair with previous ExplainOpenWorker call
 */
unsafe fn ExplainCloseWorker(n: c_int, es: *mut ExplainState) {
    let wstate: *mut ExplainWorkersState = (*es).workers_state;

    Assert!(!wstate.is_null());
    Assert!(n >= 0 && n < (*wstate).num_workers);
    Assert!(*(*wstate).worker_inited.offset(n as isize));

    /*
     * Save formatting state in case we do another ExplainOpenWorker(), then
     * pop the formatting stack.
     */
    ExplainSaveGroup(es, 2, (*wstate).worker_state_save.offset(n as isize));

    /*
     * In TEXT format, if we didn't actually produce any output line(s) then
     * truncate off the partial line emitted by ExplainOpenWorker.  (This is
     * to avoid bogus output if, say, show_buffer_usage chooses not to print
     * anything for the worker.)  Also fix up the indent level.
     */
    if (*es).format == EXPLAIN_FORMAT_TEXT {
        while (*(*es).str_).len > 0
            && *(*(*es).str_)
                .data
                .offset((*(*es).str_).len.wrapping_sub(1) as isize)
                != b'\n' as c_char
        {
            /* es->str->data[--(es->str->len)] = '\0'; */
            (*(*es).str_).len = (*(*es).str_).len.wrapping_sub(1);
            *(*(*es).str_).data.offset((*(*es).str_).len as isize) = b'\0' as c_char;
        }

        (*es).indent = (*es).indent.wrapping_sub(1);
    }

    /* Restore prior output buffer pointer */
    (*es).str_ = (*wstate).prev_str;
}

/*
 * Print per-worker info for current node, then free the ExplainWorkersState.
 */
unsafe fn ExplainFlushWorkersState(es: *mut ExplainState) {
    let wstate: *mut ExplainWorkersState = (*es).workers_state;

    ExplainOpenGroup(c"Workers".as_ptr(), c"Workers".as_ptr(), false, es);
    let mut i: c_int = 0;
    while i < (*wstate).num_workers {
        if *(*wstate).worker_inited.offset(i as isize) {
            /* This must match previous ExplainOpenSetAsideGroup call */
            ExplainOpenGroup(c"Worker".as_ptr(), null(), true, es);
            appendStringInfoString((*es).str_, (*(*wstate).worker_str.offset(i as isize)).data);
            ExplainCloseGroup(c"Worker".as_ptr(), null(), true, es);

            pfree((*(*wstate).worker_str.offset(i as isize)).data as *mut c_void);
        }
        i += 1;
    }
    ExplainCloseGroup(c"Workers".as_ptr(), c"Workers".as_ptr(), false, es);

    pfree((*wstate).worker_inited as *mut c_void);
    pfree((*wstate).worker_str as *mut c_void);
    pfree((*wstate).worker_state_save as *mut c_void);
    pfree(wstate as *mut c_void);
}
