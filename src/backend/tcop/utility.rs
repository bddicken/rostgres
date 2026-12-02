/*-------------------------------------------------------------------------
 *
 * utility.rs
 *	  Contains functions which control the execution of the POSTGRES utility
 *	  commands.  At one time acted as an interface between the Lisp and C
 *	  systems.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/tcop/utility.rs
 *
 * Ported from utility.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::ptr::{null, null_mut};

use pg_sys::libc::strcmp;
use pg_sys::*;

pg_check_decl!(CommandIsReadOnly(_));
pg_check_decl!(PreventCommandIfReadOnly(_));
pg_check_decl!(PreventCommandIfParallelMode(_));
pg_check_decl!(PreventCommandDuringRecovery(_));
pg_check_decl!(ProcessUtility(_, _, _, _, _, _, _, _));
pg_check_decl!(standard_ProcessUtility(_, _, _, _, _, _, _, _));
pg_check_decl!(ProcessUtilityForAlterTable(_, _));
pg_check_decl!(UtilityReturnsTuples(_));
pg_check_decl!(UtilityTupleDescriptor(_));
pg_check_decl!(UtilityContainsQuery(_));
pg_check_decl!(CreateCommandTag(_));
pg_check_decl!(GetCommandLogLevel(_));

/* Hook for plugins to get control in ProcessUtility() */
#[unsafe(no_mangle)]
pub static mut ProcessUtility_hook: ProcessUtility_hook_type = None;

/* the hook variable has the type tcop/utility.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut ProcessUtility_hook_type; 2] = [
            &raw mut pg_sys::ProcessUtility_hook,
            &raw mut ProcessUtility_hook,
        ];
    }
};

/* local function declarations */
/* (ClassifyUtilityCommandAsReadOnly, ProcessUtilitySlow, ExecDropStmt:
 * private functions below) */

/*
 * CommandIsReadOnly: is an executable query read-only?
 *
 * This is a much stricter test than we apply for XactReadOnly mode;
 * the query must be *in truth* read-only, because the caller wishes
 * not to do CommandCounterIncrement for it.
 *
 * Note: currently no need to support raw or analyzed queries here
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CommandIsReadOnly(pstmt: *mut PlannedStmt) -> bool {
    pg_func!(CommandIsReadOnly);

    Assert!(IsA(pstmt, T_PlannedStmt));
    match (*pstmt).commandType {
        CMD_SELECT => {
            if (*pstmt).rowMarks != NIL {
                return false; /* SELECT FOR [KEY] UPDATE/SHARE */
            } else if (*pstmt).hasModifyingCTE {
                return false; /* data-modifying CTE */
            } else {
                return true;
            }
        }
        CMD_UPDATE | CMD_INSERT | CMD_DELETE | CMD_MERGE => {
            return false;
        }
        CMD_UTILITY => {
            /* For now, treat all utility commands as read/write */
            return false;
        }
        _ => {
            elog!(
                WARNING,
                "unrecognized commandType: %d",
                (*pstmt).commandType as c_int
            );
        }
    }
    false
}

/*
 * Determine the degree to which a utility command is read only.
 *
 * Note the definitions of the relevant flags in src/include/tcop/utility.h.
 */
unsafe fn ClassifyUtilityCommandAsReadOnly(parsetree: *mut Node) -> c_int {
    pg_func!(ClassifyUtilityCommandAsReadOnly);

    match nodeTag(parsetree) {
        T_AlterCollationStmt
        | T_AlterDatabaseRefreshCollStmt
        | T_AlterDatabaseSetStmt
        | T_AlterDatabaseStmt
        | T_AlterDefaultPrivilegesStmt
        | T_AlterDomainStmt
        | T_AlterEnumStmt
        | T_AlterEventTrigStmt
        | T_AlterExtensionContentsStmt
        | T_AlterExtensionStmt
        | T_AlterFdwStmt
        | T_AlterForeignServerStmt
        | T_AlterFunctionStmt
        | T_AlterObjectDependsStmt
        | T_AlterObjectSchemaStmt
        | T_AlterOpFamilyStmt
        | T_AlterOperatorStmt
        | T_AlterOwnerStmt
        | T_AlterPolicyStmt
        | T_AlterPublicationStmt
        | T_AlterRoleSetStmt
        | T_AlterRoleStmt
        | T_AlterSeqStmt
        | T_AlterStatsStmt
        | T_AlterSubscriptionStmt
        | T_AlterTSConfigurationStmt
        | T_AlterTSDictionaryStmt
        | T_AlterTableMoveAllStmt
        | T_AlterTableSpaceOptionsStmt
        | T_AlterTableStmt
        | T_AlterTypeStmt
        | T_AlterUserMappingStmt
        | T_CommentStmt
        | T_CompositeTypeStmt
        | T_CreateAmStmt
        | T_CreateCastStmt
        | T_CreateConversionStmt
        | T_CreateDomainStmt
        | T_CreateEnumStmt
        | T_CreateEventTrigStmt
        | T_CreateExtensionStmt
        | T_CreateFdwStmt
        | T_CreateForeignServerStmt
        | T_CreateForeignTableStmt
        | T_CreateFunctionStmt
        | T_CreateOpClassStmt
        | T_CreateOpFamilyStmt
        | T_CreatePLangStmt
        | T_CreatePolicyStmt
        | T_CreatePublicationStmt
        | T_CreateRangeStmt
        | T_CreateRoleStmt
        | T_CreateSchemaStmt
        | T_CreateSeqStmt
        | T_CreateStatsStmt
        | T_CreateStmt
        | T_CreateSubscriptionStmt
        | T_CreateTableAsStmt
        | T_CreateTableSpaceStmt
        | T_CreateTransformStmt
        | T_CreateTrigStmt
        | T_CreateUserMappingStmt
        | T_CreatedbStmt
        | T_DefineStmt
        | T_DropOwnedStmt
        | T_DropRoleStmt
        | T_DropStmt
        | T_DropSubscriptionStmt
        | T_DropTableSpaceStmt
        | T_DropUserMappingStmt
        | T_DropdbStmt
        | T_GrantRoleStmt
        | T_GrantStmt
        | T_ImportForeignSchemaStmt
        | T_IndexStmt
        | T_ReassignOwnedStmt
        | T_RefreshMatViewStmt
        | T_RenameStmt
        | T_RuleStmt
        | T_SecLabelStmt
        | T_TruncateStmt
        | T_ViewStmt => {
            /* DDL is not read-only, and neither is TRUNCATE. */
            COMMAND_IS_NOT_READ_ONLY
        }

        T_AlterSystemStmt => {
            /*
             * Surprisingly, ALTER SYSTEM meets all our definitions of
             * read-only: it changes nothing that affects the output of
             * pg_dump, it doesn't write WAL or imperil the application of
             * future WAL, and it doesn't depend on any state that needs
             * to be synchronized with parallel workers.
             *
             * So, despite the fact that it writes to a file, it's read
             * only!
             */
            COMMAND_IS_STRICTLY_READ_ONLY
        }

        T_CallStmt | T_DoStmt => {
            /*
             * Commands inside the DO block or the called procedure might
             * not be read only, but they'll be checked separately when we
             * try to execute them.  Here we only need to worry about the
             * DO or CALL command itself.
             */
            COMMAND_IS_STRICTLY_READ_ONLY
        }

        T_CheckPointStmt => {
            /*
             * You might think that this should not be permitted in
             * recovery, but we interpret a CHECKPOINT command during
             * recovery as a request for a restartpoint instead. We allow
             * this since it can be a useful way of reducing switchover
             * time when using various forms of replication.
             */
            COMMAND_IS_STRICTLY_READ_ONLY
        }

        T_ClosePortalStmt | T_ConstraintsSetStmt | T_DeallocateStmt | T_DeclareCursorStmt
        | T_DiscardStmt | T_ExecuteStmt | T_FetchStmt | T_LoadStmt | T_PrepareStmt
        | T_UnlistenStmt | T_VariableSetStmt | T_WaitStmt => {
            /*
             * These modify only backend-local state, so they're OK to run
             * in a read-only transaction or on a standby. However, they
             * are disallowed in parallel mode, because they either rely
             * upon or modify backend-local state that might not be
             * synchronized among cooperating backends.
             */
            COMMAND_OK_IN_RECOVERY | COMMAND_OK_IN_READ_ONLY_TXN
        }

        T_ReindexStmt | T_VacuumStmt | T_RepackStmt => {
            /*
             * These commands write WAL, so they're not strictly
             * read-only, and running them in parallel workers isn't
             * supported.
             *
             * However, they don't change the database state in a way that
             * would affect pg_dump output, so it's fine to run them in a
             * read-only transaction. (REPACK/CLUSTER might change the
             * order of rows on disk, which could affect the ordering of
             * pg_dump output, but that's not semantically significant.)
             */
            COMMAND_OK_IN_READ_ONLY_TXN
        }

        T_CopyStmt => {
            let stmt: *mut CopyStmt = parsetree as *mut CopyStmt;

            /*
             * You might think that COPY FROM is not at all read only, but
             * it's OK to copy into a temporary table, because that
             * wouldn't change the output of pg_dump.  If the target table
             * turns out to be non-temporary, DoCopy itself will call
             * PreventCommandIfReadOnly.
             */
            if (*stmt).is_from {
                COMMAND_OK_IN_READ_ONLY_TXN
            } else {
                COMMAND_IS_STRICTLY_READ_ONLY
            }
        }

        T_ExplainStmt | T_VariableShowStmt => {
            /*
             * These commands don't modify any data and are safe to run in
             * a parallel worker.
             */
            COMMAND_IS_STRICTLY_READ_ONLY
        }

        T_ListenStmt | T_NotifyStmt => {
            /*
             * NOTIFY requires an XID assignment, so it can't be permitted
             * on a standby. Perhaps LISTEN could, since without NOTIFY it
             * would be OK to just do nothing, at least until promotion,
             * but we currently prohibit it lest the user get the wrong
             * idea.
             *
             * (We do allow T_UnlistenStmt on a standby, though, because
             * it's a no-op.)
             */
            COMMAND_OK_IN_READ_ONLY_TXN
        }

        T_LockStmt => {
            let stmt: *mut LockStmt = parsetree as *mut LockStmt;

            /*
             * Only weaker locker modes are allowed during recovery. The
             * restrictions here must match those in
             * LockAcquireExtended().
             */
            if (*stmt).mode > RowExclusiveLock {
                COMMAND_OK_IN_READ_ONLY_TXN
            } else {
                COMMAND_IS_STRICTLY_READ_ONLY
            }
        }

        T_TransactionStmt => {
            let stmt: *mut TransactionStmt = parsetree as *mut TransactionStmt;

            /*
             * PREPARE, COMMIT PREPARED, and ROLLBACK PREPARED all write
             * WAL, so they're not read-only in the strict sense; but the
             * first and third do not change pg_dump output, so they're OK
             * in a read-only transactions.
             *
             * We also consider COMMIT PREPARED to be OK in a read-only
             * transaction environment, by way of exception.
             */
            match (*stmt).kind {
                TRANS_STMT_BEGIN
                | TRANS_STMT_START
                | TRANS_STMT_COMMIT
                | TRANS_STMT_ROLLBACK
                | TRANS_STMT_SAVEPOINT
                | TRANS_STMT_RELEASE
                | TRANS_STMT_ROLLBACK_TO => {
                    return COMMAND_IS_STRICTLY_READ_ONLY;
                }

                TRANS_STMT_PREPARE | TRANS_STMT_COMMIT_PREPARED | TRANS_STMT_ROLLBACK_PREPARED => {
                    return COMMAND_OK_IN_READ_ONLY_TXN;
                }

                /* the C's switch has no default: other values fall out of it */
                _ => {}
            }
            elog!(
                ERROR,
                "unrecognized TransactionStmtKind: %d",
                (*stmt).kind as c_int
            )
            /* (the C's "return 0" after elog(ERROR) is unreachable) */
        }

        _ => {
            elog!(
                ERROR,
                "unrecognized node type: %d",
                nodeTag(parsetree) as c_int
            )
            /* (the C's "return 0" after elog(ERROR) is unreachable) */
        }
    }
}

/*
 * PreventCommandIfReadOnly: throw error if XactReadOnly
 *
 * This is useful partly to ensure consistency of the error message wording;
 * some callers have checked XactReadOnly for themselves.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PreventCommandIfReadOnly(cmdname: *const c_char) {
    pg_func!(PreventCommandIfReadOnly);

    if XactReadOnly {
        ereport!(
            ERROR,
            errcode(ERRCODE_READ_ONLY_SQL_TRANSACTION),
            /* translator: %s is name of a SQL command, eg CREATE */
            errmsg!("cannot execute %s in a read-only transaction", cmdname)
        );
    }
}

/*
 * PreventCommandIfParallelMode: throw error if current (sub)transaction is
 * in parallel mode.
 *
 * This is useful partly to ensure consistency of the error message wording;
 * some callers have checked IsInParallelMode() for themselves.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PreventCommandIfParallelMode(cmdname: *const c_char) {
    pg_func!(PreventCommandIfParallelMode);

    if IsInParallelMode() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TRANSACTION_STATE),
            /* translator: %s is name of a SQL command, eg CREATE */
            errmsg!("cannot execute %s during a parallel operation", cmdname)
        );
    }
}

/*
 * PreventCommandDuringRecovery: throw error if RecoveryInProgress
 *
 * The majority of operations that are unsafe in a Hot Standby
 * will be rejected by XactReadOnly tests.  However there are a few
 * commands that are allowed in "read-only" xacts but cannot be allowed
 * in Hot Standby mode.  Those commands should call this function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PreventCommandDuringRecovery(cmdname: *const c_char) {
    pg_func!(PreventCommandDuringRecovery);

    if RecoveryInProgress() {
        ereport!(
            ERROR,
            errcode(ERRCODE_READ_ONLY_SQL_TRANSACTION),
            /* translator: %s is name of a SQL command, eg CREATE */
            errmsg!("cannot execute %s during recovery", cmdname)
        );
    }
}

/*
 * CheckRestrictedOperation: throw error for hazardous command if we're
 * inside a security restriction context.
 *
 * This is needed to protect session-local state for which there is not any
 * better-defined protection mechanism, such as ownership.
 */
unsafe fn CheckRestrictedOperation(cmdname: *const c_char) {
    pg_func!(CheckRestrictedOperation);

    if InSecurityRestrictedOperation() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            /* translator: %s is name of a SQL command, eg PREPARE */
            errmsg!(
                "cannot execute %s within security-restricted operation",
                cmdname
            )
        );
    }
}

/*
 * ProcessUtility
 *		general utility function invoker
 *
 *	pstmt: PlannedStmt wrapper for the utility statement
 *	queryString: original source text of command
 *	readOnlyTree: if true, pstmt's node tree must not be modified
 *	context: identifies source of statement (toplevel client command,
 *		non-toplevel client command, subcommand of a larger utility command)
 *	params: parameters to use during execution
 *	queryEnv: environment for parse through execution (e.g., ephemeral named
 *		tables like trigger transition tables).  May be NULL.
 *	dest: where to send results
 *	qc: where to store command completion status data.  May be NULL,
 *		but if not, then caller must have initialized it.
 *
 * Caller MUST supply a queryString; it is not allowed (anymore) to pass NULL.
 * If you really don't have source text, you can pass a constant string,
 * perhaps "(query not available)".
 *
 * Note for users of ProcessUtility_hook: the same queryString may be passed
 * to multiple invocations of ProcessUtility when processing a query string
 * containing multiple semicolon-separated statements.  One should use
 * pstmt->stmt_location and pstmt->stmt_len to identify the substring
 * containing the current statement.  Keep in mind also that some utility
 * statements (e.g., CREATE SCHEMA) will recurse to ProcessUtility to process
 * sub-statements, often passing down the same queryString, stmt_location,
 * and stmt_len that were given for the whole statement.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcessUtility(
    pstmt: *mut PlannedStmt,
    queryString: *const c_char,
    readOnlyTree: bool,
    context: ProcessUtilityContext,
    params: ParamListInfo,
    queryEnv: *mut QueryEnvironment,
    dest: *mut DestReceiver,
    qc: *mut QueryCompletion,
) {
    Assert!(IsA(pstmt, T_PlannedStmt));
    Assert!((*pstmt).commandType == CMD_UTILITY);
    Assert!(!queryString.is_null()); /* required as of 8.4 */
    Assert!(qc.is_null() || (*qc).commandTag == CMDTAG_UNKNOWN);

    /*
     * We provide a function hook variable that lets loadable plugins get
     * control when ProcessUtility is called.  Such a plugin would normally
     * call standard_ProcessUtility().
     */
    if (&raw const ProcessUtility_hook).read().is_some() {
        (&raw const ProcessUtility_hook).read().unwrap_unchecked()(
            pstmt,
            queryString,
            readOnlyTree,
            context,
            params,
            queryEnv,
            dest,
            qc,
        );
    } else {
        standard_ProcessUtility(
            pstmt,
            queryString,
            readOnlyTree,
            context,
            params,
            queryEnv,
            dest,
            qc,
        );
    }
}

/*
 * standard_ProcessUtility itself deals only with utility commands for
 * which we do not provide event trigger support.  Commands that do have
 * such support are passed down to ProcessUtilitySlow, which contains the
 * necessary infrastructure for such triggers.
 *
 * This division is not just for performance: it's critical that the
 * event trigger code not be invoked when doing START TRANSACTION for
 * example, because we might need to refresh the event trigger cache,
 * which requires being in a valid transaction.
 *
 * When adding or moving utility commands, check that the documentation in
 * event-trigger.sgml is kept up to date.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn standard_ProcessUtility(
    mut pstmt: *mut PlannedStmt,
    queryString: *const c_char,
    readOnlyTree: bool,
    context: ProcessUtilityContext,
    params: ParamListInfo,
    queryEnv: *mut QueryEnvironment,
    dest: *mut DestReceiver,
    qc: *mut QueryCompletion,
) {
    pg_func!(standard_ProcessUtility);

    let parsetree: *mut Node;
    let isTopLevel: bool = context == PROCESS_UTILITY_TOPLEVEL;
    let isAtomicContext: bool = !(context == PROCESS_UTILITY_TOPLEVEL
        || context == PROCESS_UTILITY_QUERY_NONATOMIC)
        || IsTransactionBlock();
    let pstate: *mut ParseState;
    let readonly_flags: c_int;

    /* This can recurse, so check for excessive recursion */
    check_stack_depth();

    /*
     * If the given node tree is read-only, make a copy to ensure that parse
     * transformations don't damage the original tree.  This could be
     * refactored to avoid making unnecessary copies in more cases, but it's
     * not clear that it's worth a great deal of trouble over.  Statements
     * that are complex enough to be expensive to copy are exactly the ones
     * we'd need to copy, so that only marginal savings seem possible.
     */
    if readOnlyTree {
        pstmt = copyObject(pstmt);
    }
    parsetree = (*pstmt).utilityStmt;

    /* Prohibit read/write commands in read-only states. */
    readonly_flags = ClassifyUtilityCommandAsReadOnly(parsetree);
    if readonly_flags != COMMAND_IS_STRICTLY_READ_ONLY && (XactReadOnly || IsInParallelMode()) {
        let commandtag: CommandTag = CreateCommandTag(parsetree);

        if (readonly_flags & COMMAND_OK_IN_READ_ONLY_TXN) == 0 {
            PreventCommandIfReadOnly(GetCommandTagName(commandtag));
        }
        if (readonly_flags & COMMAND_OK_IN_PARALLEL_MODE) == 0 {
            PreventCommandIfParallelMode(GetCommandTagName(commandtag));
        }
        if (readonly_flags & COMMAND_OK_IN_RECOVERY) == 0 {
            PreventCommandDuringRecovery(GetCommandTagName(commandtag));
        }
    }

    pstate = make_parsestate(null_mut());
    (*pstate).p_sourcetext = queryString;
    (*pstate).p_queryEnv = queryEnv;

    match nodeTag(parsetree) {
        /*
         * ******************** transactions ********************
         */
        T_TransactionStmt => {
            let stmt: *mut TransactionStmt = parsetree as *mut TransactionStmt;

            match (*stmt).kind {
                /*
                 * START TRANSACTION, as defined by SQL99: Identical
                 * to BEGIN.  Same code for both.
                 */
                TRANS_STMT_BEGIN | TRANS_STMT_START => {
                    let mut lc: *mut ListCell;

                    BeginTransactionBlock();
                    foreach!(lc, (*stmt).options, {
                        let item: *mut DefElem = *lfirst(lc) as *mut DefElem;

                        if strcmp((*item).defname, c"transaction_isolation".as_ptr()) == 0 {
                            SetPGVariable(
                                c"transaction_isolation".as_ptr(),
                                list_make1((*item).arg),
                                true,
                            );
                        } else if strcmp((*item).defname, c"transaction_read_only".as_ptr()) == 0 {
                            SetPGVariable(
                                c"transaction_read_only".as_ptr(),
                                list_make1((*item).arg),
                                true,
                            );
                        } else if strcmp((*item).defname, c"transaction_deferrable".as_ptr()) == 0 {
                            SetPGVariable(
                                c"transaction_deferrable".as_ptr(),
                                list_make1((*item).arg),
                                true,
                            );
                        }
                    });
                }

                TRANS_STMT_COMMIT => {
                    if !EndTransactionBlock((*stmt).chain) {
                        /* report unsuccessful commit in qc */
                        if !qc.is_null() {
                            SetQueryCompletion(qc, CMDTAG_ROLLBACK, 0);
                        }
                    }
                }

                TRANS_STMT_PREPARE => {
                    if !PrepareTransactionBlock((*stmt).gid) {
                        /* report unsuccessful commit in qc */
                        if !qc.is_null() {
                            SetQueryCompletion(qc, CMDTAG_ROLLBACK, 0);
                        }
                    }
                }

                TRANS_STMT_COMMIT_PREPARED => {
                    PreventInTransactionBlock(isTopLevel, c"COMMIT PREPARED".as_ptr());
                    FinishPreparedTransaction((*stmt).gid, true);
                }

                TRANS_STMT_ROLLBACK_PREPARED => {
                    PreventInTransactionBlock(isTopLevel, c"ROLLBACK PREPARED".as_ptr());
                    FinishPreparedTransaction((*stmt).gid, false);
                }

                TRANS_STMT_ROLLBACK => {
                    UserAbortTransactionBlock((*stmt).chain);
                }

                TRANS_STMT_SAVEPOINT => {
                    RequireTransactionBlock(isTopLevel, c"SAVEPOINT".as_ptr());
                    DefineSavepoint((*stmt).savepoint_name);
                }

                TRANS_STMT_RELEASE => {
                    RequireTransactionBlock(isTopLevel, c"RELEASE SAVEPOINT".as_ptr());
                    ReleaseSavepoint((*stmt).savepoint_name);
                }

                TRANS_STMT_ROLLBACK_TO => {
                    RequireTransactionBlock(isTopLevel, c"ROLLBACK TO SAVEPOINT".as_ptr());
                    RollbackToSavepoint((*stmt).savepoint_name);

                    /*
                     * CommitTransactionCommand is in charge of
                     * re-defining the savepoint again
                     */
                }

                /* the C's switch has no default */
                _ => {}
            }
        }

        /*
         * Portal (cursor) manipulation
         */
        T_DeclareCursorStmt => {
            PerformCursorOpen(
                pstate,
                parsetree as *mut DeclareCursorStmt,
                params,
                isTopLevel,
            );
        }

        T_ClosePortalStmt => {
            let stmt: *mut ClosePortalStmt = parsetree as *mut ClosePortalStmt;

            CheckRestrictedOperation(c"CLOSE".as_ptr());
            PerformPortalClose((*stmt).portalname);
        }

        T_FetchStmt => {
            PerformPortalFetch(parsetree as *mut FetchStmt, dest, qc);
        }

        T_DoStmt => {
            ExecuteDoStmt(pstate, parsetree as *mut DoStmt, isAtomicContext);
        }

        T_CreateTableSpaceStmt => {
            /* no event triggers for global objects */
            PreventInTransactionBlock(isTopLevel, c"CREATE TABLESPACE".as_ptr());
            CreateTableSpace(parsetree as *mut CreateTableSpaceStmt);
        }

        T_DropTableSpaceStmt => {
            /* no event triggers for global objects */
            PreventInTransactionBlock(isTopLevel, c"DROP TABLESPACE".as_ptr());
            DropTableSpace(parsetree as *mut DropTableSpaceStmt);
        }

        T_AlterTableSpaceOptionsStmt => {
            /* no event triggers for global objects */
            AlterTableSpaceOptions(parsetree as *mut AlterTableSpaceOptionsStmt);
        }

        T_TruncateStmt => {
            ExecuteTruncate(parsetree as *mut TruncateStmt);
        }

        T_CopyStmt => {
            /* uninitialized in the C; DoCopy sets it */
            let mut processed: uint64 = 0;

            DoCopy(
                pstate,
                parsetree as *mut CopyStmt,
                (*pstmt).stmt_location,
                (*pstmt).stmt_len,
                &raw mut processed,
            );
            if !qc.is_null() {
                SetQueryCompletion(qc, CMDTAG_COPY, processed);
            }
        }

        T_PrepareStmt => {
            CheckRestrictedOperation(c"PREPARE".as_ptr());
            PrepareQuery(
                pstate,
                parsetree as *mut PrepareStmt,
                (*pstmt).stmt_location,
                (*pstmt).stmt_len,
            );
        }

        T_ExecuteStmt => {
            ExecuteQuery(
                pstate,
                parsetree as *mut ExecuteStmt,
                null_mut(),
                params,
                dest,
                qc,
            );
        }

        T_DeallocateStmt => {
            CheckRestrictedOperation(c"DEALLOCATE".as_ptr());
            DeallocateQuery(parsetree as *mut DeallocateStmt);
        }

        T_GrantRoleStmt => {
            /* no event triggers for global objects */
            GrantRole(pstate, parsetree as *mut GrantRoleStmt);
        }

        T_CreatedbStmt => {
            /* no event triggers for global objects */
            PreventInTransactionBlock(isTopLevel, c"CREATE DATABASE".as_ptr());
            createdb(pstate, parsetree as *mut CreatedbStmt);
        }

        T_AlterDatabaseStmt => {
            /* no event triggers for global objects */
            AlterDatabase(pstate, parsetree as *mut AlterDatabaseStmt, isTopLevel);
        }

        T_AlterDatabaseRefreshCollStmt => {
            /* no event triggers for global objects */
            AlterDatabaseRefreshColl(parsetree as *mut AlterDatabaseRefreshCollStmt);
        }

        T_AlterDatabaseSetStmt => {
            /* no event triggers for global objects */
            AlterDatabaseSet(parsetree as *mut AlterDatabaseSetStmt);
        }

        T_DropdbStmt => {
            /* no event triggers for global objects */
            PreventInTransactionBlock(isTopLevel, c"DROP DATABASE".as_ptr());
            DropDatabase(pstate, parsetree as *mut DropdbStmt);
        }

        /* Query-level asynchronous notification */
        T_NotifyStmt => {
            let stmt: *mut NotifyStmt = parsetree as *mut NotifyStmt;

            Async_Notify((*stmt).conditionname, (*stmt).payload);
        }

        T_ListenStmt => {
            let stmt: *mut ListenStmt = parsetree as *mut ListenStmt;

            CheckRestrictedOperation(c"LISTEN".as_ptr());

            /*
             * We don't allow LISTEN in background processes, as there is
             * no mechanism for them to collect NOTIFY messages, so they'd
             * just block cleanout of the async SLRU indefinitely.
             * (Authors of custom background workers could bypass this
             * restriction by calling Async_Listen directly, but then it's
             * on them to provide some mechanism to process the message
             * queue.)  Note there seems no reason to forbid UNLISTEN.
             */
            if MyBackendType != B_BACKEND {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    /* translator: %s is name of a SQL command, eg LISTEN */
                    errmsg!(
                        "cannot execute %s within a background process",
                        c"LISTEN".as_ptr()
                    )
                );
            }

            Async_Listen((*stmt).conditionname);
        }

        T_UnlistenStmt => {
            let stmt: *mut UnlistenStmt = parsetree as *mut UnlistenStmt;

            CheckRestrictedOperation(c"UNLISTEN".as_ptr());
            if !(*stmt).conditionname.is_null() {
                Async_Unlisten((*stmt).conditionname);
            } else {
                Async_UnlistenAll();
            }
        }

        T_LoadStmt => {
            let stmt: *mut LoadStmt = parsetree as *mut LoadStmt;

            closeAllVfds(); /* probably not necessary... */
            /* Allowed names are restricted if you're not superuser */
            load_file((*stmt).filename, !superuser());
        }

        T_CallStmt => {
            ExecuteCallStmt(
                castNode::<CallStmt, _>(T_CallStmt, parsetree),
                params,
                isAtomicContext,
                dest,
            );
        }

        T_VacuumStmt => {
            ExecVacuum(pstate, parsetree as *mut VacuumStmt, isTopLevel);
        }

        T_RepackStmt => {
            ExecRepack(pstate, parsetree as *mut RepackStmt, isTopLevel);
        }

        T_ExplainStmt => {
            ExplainQuery(pstate, parsetree as *mut ExplainStmt, params, dest);
        }

        T_AlterSystemStmt => {
            PreventInTransactionBlock(isTopLevel, c"ALTER SYSTEM".as_ptr());
            AlterSystemSetConfigFile(parsetree as *mut AlterSystemStmt);
        }

        T_VariableSetStmt => {
            ExecSetVariableStmt(parsetree as *mut VariableSetStmt, isTopLevel);
        }

        T_VariableShowStmt => {
            let n: *mut VariableShowStmt = parsetree as *mut VariableShowStmt;

            GetPGVariable((*n).name, dest);
        }

        T_DiscardStmt => {
            /* should we allow DISCARD PLANS? */
            CheckRestrictedOperation(c"DISCARD".as_ptr());
            DiscardCommand(parsetree as *mut DiscardStmt, isTopLevel);
        }

        T_CreateEventTrigStmt => {
            /* no event triggers on event triggers */
            CreateEventTrigger(parsetree as *mut CreateEventTrigStmt);
        }

        T_AlterEventTrigStmt => {
            /* no event triggers on event triggers */
            AlterEventTrigger(parsetree as *mut AlterEventTrigStmt);
        }

        /*
         * ******************************** ROLE statements ****
         */
        T_CreateRoleStmt => {
            /* no event triggers for global objects */
            CreateRole(pstate, parsetree as *mut CreateRoleStmt);
        }

        T_AlterRoleStmt => {
            /* no event triggers for global objects */
            AlterRole(pstate, parsetree as *mut AlterRoleStmt);
        }

        T_AlterRoleSetStmt => {
            /* no event triggers for global objects */
            AlterRoleSet(parsetree as *mut AlterRoleSetStmt);
        }

        T_DropRoleStmt => {
            /* no event triggers for global objects */
            DropRole(parsetree as *mut DropRoleStmt);
        }

        T_ReassignOwnedStmt => {
            /* no event triggers for global objects */
            ReassignOwnedObjects(parsetree as *mut ReassignOwnedStmt);
        }

        T_LockStmt => {
            /*
             * Since the lock would just get dropped immediately, LOCK TABLE
             * outside a transaction block is presumed to be user error.
             */
            RequireTransactionBlock(isTopLevel, c"LOCK TABLE".as_ptr());
            LockTableCommand(parsetree as *mut LockStmt);
        }

        T_ConstraintsSetStmt => {
            WarnNoTransactionBlock(isTopLevel, c"SET CONSTRAINTS".as_ptr());
            AfterTriggerSetState(parsetree as *mut ConstraintsSetStmt);
        }

        T_CheckPointStmt => {
            ExecCheckpoint(pstate, parsetree as *mut CheckPointStmt);
        }

        /*
         * The following statements are supported by Event Triggers only
         * in some cases, so we "fast path" them in the other cases.
         */
        T_GrantStmt => {
            let stmt: *mut GrantStmt = parsetree as *mut GrantStmt;

            if EventTriggerSupportsObjectType((*stmt).objtype) {
                ProcessUtilitySlow(
                    pstate,
                    pstmt,
                    queryString,
                    context,
                    params,
                    queryEnv,
                    dest,
                    qc,
                );
            } else {
                ExecuteGrantStmt(stmt);
            }
        }

        T_DropStmt => {
            let stmt: *mut DropStmt = parsetree as *mut DropStmt;

            if EventTriggerSupportsObjectType((*stmt).removeType) {
                ProcessUtilitySlow(
                    pstate,
                    pstmt,
                    queryString,
                    context,
                    params,
                    queryEnv,
                    dest,
                    qc,
                );
            } else {
                ExecDropStmt(stmt, isTopLevel);
            }
        }

        T_RenameStmt => {
            let stmt: *mut RenameStmt = parsetree as *mut RenameStmt;

            if EventTriggerSupportsObjectType((*stmt).renameType) {
                ProcessUtilitySlow(
                    pstate,
                    pstmt,
                    queryString,
                    context,
                    params,
                    queryEnv,
                    dest,
                    qc,
                );
            } else {
                ExecRenameStmt(stmt);
            }
        }

        T_AlterObjectDependsStmt => {
            let stmt: *mut AlterObjectDependsStmt = parsetree as *mut AlterObjectDependsStmt;

            if EventTriggerSupportsObjectType((*stmt).objectType) {
                ProcessUtilitySlow(
                    pstate,
                    pstmt,
                    queryString,
                    context,
                    params,
                    queryEnv,
                    dest,
                    qc,
                );
            } else {
                ExecAlterObjectDependsStmt(stmt, null_mut());
            }
        }

        T_AlterObjectSchemaStmt => {
            let stmt: *mut AlterObjectSchemaStmt = parsetree as *mut AlterObjectSchemaStmt;

            if EventTriggerSupportsObjectType((*stmt).objectType) {
                ProcessUtilitySlow(
                    pstate,
                    pstmt,
                    queryString,
                    context,
                    params,
                    queryEnv,
                    dest,
                    qc,
                );
            } else {
                ExecAlterObjectSchemaStmt(stmt, null_mut());
            }
        }

        T_AlterOwnerStmt => {
            let stmt: *mut AlterOwnerStmt = parsetree as *mut AlterOwnerStmt;

            if EventTriggerSupportsObjectType((*stmt).objectType) {
                ProcessUtilitySlow(
                    pstate,
                    pstmt,
                    queryString,
                    context,
                    params,
                    queryEnv,
                    dest,
                    qc,
                );
            } else {
                ExecAlterOwnerStmt(stmt);
            }
        }

        T_CommentStmt => {
            let stmt: *mut CommentStmt = parsetree as *mut CommentStmt;

            if EventTriggerSupportsObjectType((*stmt).objtype) {
                ProcessUtilitySlow(
                    pstate,
                    pstmt,
                    queryString,
                    context,
                    params,
                    queryEnv,
                    dest,
                    qc,
                );
            } else {
                CommentObject(stmt);
            }
        }

        T_SecLabelStmt => {
            let stmt: *mut SecLabelStmt = parsetree as *mut SecLabelStmt;

            if EventTriggerSupportsObjectType((*stmt).objtype) {
                ProcessUtilitySlow(
                    pstate,
                    pstmt,
                    queryString,
                    context,
                    params,
                    queryEnv,
                    dest,
                    qc,
                );
            } else {
                ExecSecLabelStmt(stmt);
            }
        }

        T_WaitStmt => {
            ExecWaitStmt(pstate, parsetree as *mut WaitStmt, isTopLevel, dest);
        }

        _ => {
            /* All other statement types have event trigger support */
            ProcessUtilitySlow(
                pstate,
                pstmt,
                queryString,
                context,
                params,
                queryEnv,
                dest,
                qc,
            );
        }
    }

    free_parsestate(pstate);

    /*
     * Make effects of commands visible, for instance so that
     * PreCommit_on_commit_actions() can see them (see for example bug
     * #15631).
     */
    CommandCounterIncrement();
}

/*
 * The "Slow" variant of ProcessUtility should only receive statements
 * supported by the event triggers facility.  Therefore, we always
 * perform the trigger support calls if the context allows it.
 */
#[allow(unused_variables)] /* dest is unused, as in the C */
#[allow(clippy::too_many_arguments)]
unsafe fn ProcessUtilitySlow(
    pstate: *mut ParseState,
    pstmt: *mut PlannedStmt,
    queryString: *const c_char,
    context: ProcessUtilityContext,
    params: ParamListInfo,
    queryEnv: *mut QueryEnvironment,
    dest: *mut DestReceiver,
    qc: *mut QueryCompletion,
) {
    pg_func!(ProcessUtilitySlow);

    let parsetree: *mut Node = (*pstmt).utilityStmt;
    let isTopLevel: bool = context == PROCESS_UTILITY_TOPLEVEL;
    let isCompleteQuery: bool = context != PROCESS_UTILITY_SUBCOMMAND;
    let needCleanup: bool;
    let mut commandCollected: bool = false;
    /* uninitialized in the C; every case that leaves it unset sets commandCollected */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let mut secondaryObject: ObjectAddress = InvalidObjectAddress;

    /* All event trigger calls are done only when isCompleteQuery is true */
    needCleanup = isCompleteQuery && EventTriggerBeginCompleteQuery();

    /*
     * PG_TRY block is to ensure we call EventTriggerEndCompleteQuery
     *
     * The body writes commandCollected, address and secondaryObject (the
     * last only through &raw mut handed to C-ABI callees); all three are
     * read only inside the body, never by the cleanup code.  The C's switch
     * leaves each case only by its final break, so it is a plain match.
     */
    let mut pg_try = PG_TRY(|| {
        if isCompleteQuery {
            EventTriggerDDLCommandStart(parsetree);
        }

        match nodeTag(parsetree) {
            /*
             * relation and attribute manipulation
             */
            T_CreateSchemaStmt => {
                CreateSchemaCommand(
                    pstate,
                    parsetree as *mut CreateSchemaStmt,
                    (*pstmt).stmt_location,
                    (*pstmt).stmt_len,
                );

                /*
                 * EventTriggerCollectSimpleCommand called by
                 * CreateSchemaCommand
                 */
                commandCollected = true;
            }

            T_CreateStmt | T_CreateForeignTableStmt => {
                let mut stmts: *mut List;
                let mut table_rv: *mut RangeVar = null_mut();

                /* Run parse analysis ... */
                stmts = transformCreateStmt(parsetree as *mut CreateStmt, queryString);

                /*
                 * ... and do it.  We can't use foreach() because we may
                 * modify the list midway through, so pick off the
                 * elements one at a time, the hard way.
                 */
                while stmts != NIL {
                    let stmt: *mut Node = *linitial(stmts) as *mut Node;

                    stmts = list_delete_first(stmts);

                    if IsA(stmt, T_CreateStmt) {
                        let cstmt: *mut CreateStmt = stmt as *mut CreateStmt;
                        let toast_options: Datum;
                        /* HEAP_RELOPT_NAMESPACES */
                        let validnsps: [*const c_char; 2] = [c"toast".as_ptr(), null()];

                        /* Remember transformed RangeVar for LIKE */
                        table_rv = (*cstmt).relation;

                        /* Create the table itself */
                        address = DefineRelation(
                            cstmt,
                            RELKIND_RELATION as c_char,
                            InvalidOid,
                            null_mut(),
                            queryString,
                        );
                        EventTriggerCollectSimpleCommand(address, secondaryObject, stmt);

                        /*
                         * Let NewRelationCreateToastTable decide if this
                         * one needs a secondary relation too.
                         */
                        CommandCounterIncrement();

                        /*
                         * parse and validate reloptions for the toast
                         * table
                         */
                        toast_options = transformRelOptions(
                            0 as Datum,
                            (*cstmt).options,
                            c"toast".as_ptr(),
                            validnsps.as_ptr(),
                            true,
                            false,
                        );
                        let _ = heap_reloptions(RELKIND_TOASTVALUE as c_char, toast_options, true);

                        NewRelationCreateToastTable(address.objectId, toast_options);
                    } else if IsA(stmt, T_CreateForeignTableStmt) {
                        let cstmt: *mut CreateForeignTableStmt =
                            stmt as *mut CreateForeignTableStmt;

                        /* Remember transformed RangeVar for LIKE */
                        table_rv = (*cstmt).base.relation;

                        /* Create the table itself */
                        address = DefineRelation(
                            &raw mut (*cstmt).base,
                            RELKIND_FOREIGN_TABLE as c_char,
                            InvalidOid,
                            null_mut(),
                            queryString,
                        );
                        CreateForeignTable(cstmt, address.objectId);
                        EventTriggerCollectSimpleCommand(address, secondaryObject, stmt);
                    } else if IsA(stmt, T_TableLikeClause) {
                        /*
                         * Do delayed processing of LIKE options.  This
                         * will result in additional sub-statements for us
                         * to process.  Those should get done before any
                         * remaining actions, so prepend them to "stmts".
                         */
                        let like: *mut TableLikeClause = stmt as *mut TableLikeClause;
                        let morestmts: *mut List;

                        Assert!(!table_rv.is_null());

                        morestmts = expandTableLikeClause(table_rv, like);
                        stmts = list_concat(morestmts, stmts);
                    } else {
                        /*
                         * Recurse for anything else.  Note the recursive
                         * call will stash the objects so created into our
                         * event trigger context.
                         */
                        let wrapper: *mut PlannedStmt;

                        wrapper = makeNode::<PlannedStmt>(T_PlannedStmt);
                        (*wrapper).commandType = CMD_UTILITY;
                        (*wrapper).canSetTag = false;
                        (*wrapper).utilityStmt = stmt;
                        (*wrapper).stmt_location = (*pstmt).stmt_location;
                        (*wrapper).stmt_len = (*pstmt).stmt_len;
                        (*wrapper).planOrigin = PLAN_STMT_INTERNAL;

                        ProcessUtility(
                            wrapper,
                            queryString,
                            false,
                            PROCESS_UTILITY_SUBCOMMAND,
                            params,
                            null_mut(),
                            None_Receiver,
                            null_mut(),
                        );
                    }

                    /* Need CCI between commands */
                    if stmts != NIL {
                        CommandCounterIncrement();
                    }
                }

                /*
                 * The multiple commands generated here are stashed
                 * individually, so disable collection below.
                 */
                commandCollected = true;
            }

            T_AlterTableStmt => {
                {
                    let atstmt: *mut AlterTableStmt = parsetree as *mut AlterTableStmt;
                    let relid: Oid;
                    let lockmode: LOCKMODE;
                    let mut cell: *mut ListCell;

                    /*
                     * Disallow ALTER TABLE .. DETACH CONCURRENTLY in a
                     * transaction block or function.  (Perhaps it could be
                     * allowed in a procedure, but don't hold your breath.)
                     */
                    foreach!(cell, (*atstmt).cmds, {
                        let cmd: *mut AlterTableCmd = *lfirst(cell) as *mut AlterTableCmd;

                        /* Disallow DETACH CONCURRENTLY in a transaction block */
                        if (*cmd).subtype == AT_DetachPartition {
                            if (*((*cmd).def as *mut PartitionCmd)).concurrent {
                                PreventInTransactionBlock(
                                    isTopLevel,
                                    c"ALTER TABLE ... DETACH CONCURRENTLY".as_ptr(),
                                );
                            }
                        }
                    });

                    /*
                     * Figure out lock mode, and acquire lock.  This also does
                     * basic permissions checks, so that we won't wait for a
                     * lock on (for example) a relation on which we have no
                     * permissions.
                     */
                    lockmode = AlterTableGetLockLevel((*atstmt).cmds);
                    relid = AlterTableLookupRelation(atstmt, lockmode);

                    if OidIsValid(relid) {
                        /* uninitialized in the C; every field is set below */
                        let mut atcontext: AlterTableUtilityContext = core::mem::zeroed();

                        /* Set up info needed for recursive callbacks ... */
                        atcontext.pstmt = pstmt;
                        atcontext.queryString = queryString;
                        atcontext.relid = relid;
                        atcontext.params = params;
                        atcontext.queryEnv = queryEnv;

                        /* ... ensure we have an event trigger context ... */
                        EventTriggerAlterTableStart(parsetree);
                        EventTriggerAlterTableRelid(relid);

                        /* ... and do it */
                        AlterTable(atstmt, lockmode, &raw mut atcontext);

                        /* done */
                        EventTriggerAlterTableEnd();
                    } else {
                        ereport!(
                            NOTICE,
                            errmsg!(
                                "relation \"%s\" does not exist, skipping",
                                (*(*atstmt).relation).relname
                            )
                        );
                    }
                }

                /* ALTER TABLE stashes commands internally */
                commandCollected = true;
            }

            T_AlterDomainStmt => {
                let stmt: *mut AlterDomainStmt = parsetree as *mut AlterDomainStmt;

                /*
                 * Some or all of these functions are recursive to cover
                 * inherited things, so permission checks are done there.
                 */
                match (*stmt).subtype {
                    AD_AlterDefault => {
                        /*
                         * Recursively alter column default for table and,
                         * if requested, for descendants
                         */
                        address = AlterDomainDefault((*stmt).typeName, (*stmt).def);
                    }
                    AD_DropNotNull => {
                        address = AlterDomainNotNull((*stmt).typeName, false);
                    }
                    AD_SetNotNull => {
                        address = AlterDomainNotNull((*stmt).typeName, true);
                    }
                    AD_AddConstraint => {
                        address = AlterDomainAddConstraint(
                            (*stmt).typeName,
                            (*stmt).def,
                            &raw mut secondaryObject,
                            false,
                        );
                    }
                    AD_DropConstraint => {
                        address = AlterDomainDropConstraint(
                            (*stmt).typeName,
                            (*stmt).name,
                            (*stmt).behavior,
                            (*stmt).missing_ok,
                        );
                    }
                    AD_ValidateConstraint => {
                        address = AlterDomainValidateConstraint((*stmt).typeName, (*stmt).name);
                    }
                    _ => {
                        /* oops */
                        elog!(
                            ERROR,
                            "unrecognized alter domain type: %d",
                            (*stmt).subtype as c_int
                        );
                    }
                }
            }

            /*
             * ************* object creation / destruction **************
             */
            T_DefineStmt => {
                let stmt: *mut DefineStmt = parsetree as *mut DefineStmt;

                match (*stmt).kind {
                    OBJECT_AGGREGATE => {
                        address = DefineAggregate(
                            pstate,
                            (*stmt).defnames,
                            (*stmt).args,
                            (*stmt).oldstyle,
                            (*stmt).definition,
                            (*stmt).replace,
                        );
                    }
                    OBJECT_OPERATOR => {
                        Assert!((*stmt).args == NIL);
                        address = DefineOperator((*stmt).defnames, (*stmt).definition);
                    }
                    OBJECT_TYPE => {
                        Assert!((*stmt).args == NIL);
                        address = DefineType(pstate, (*stmt).defnames, (*stmt).definition);
                    }
                    OBJECT_TSPARSER => {
                        Assert!((*stmt).args == NIL);
                        address = DefineTSParser((*stmt).defnames, (*stmt).definition);
                    }
                    OBJECT_TSDICTIONARY => {
                        Assert!((*stmt).args == NIL);
                        address = DefineTSDictionary((*stmt).defnames, (*stmt).definition);
                    }
                    OBJECT_TSTEMPLATE => {
                        Assert!((*stmt).args == NIL);
                        address = DefineTSTemplate((*stmt).defnames, (*stmt).definition);
                    }
                    OBJECT_TSCONFIGURATION => {
                        Assert!((*stmt).args == NIL);
                        address = DefineTSConfiguration(
                            (*stmt).defnames,
                            (*stmt).definition,
                            &raw mut secondaryObject,
                        );
                    }
                    OBJECT_COLLATION => {
                        Assert!((*stmt).args == NIL);
                        address = DefineCollation(
                            pstate,
                            (*stmt).defnames,
                            (*stmt).definition,
                            (*stmt).if_not_exists,
                        );
                    }
                    _ => {
                        elog!(
                            ERROR,
                            "unrecognized define stmt type: %d",
                            (*stmt).kind as c_int
                        );
                    }
                }
            }

            T_IndexStmt => {
                /* CREATE INDEX */
                let mut stmt: *mut IndexStmt = parsetree as *mut IndexStmt;
                let relid: Oid;
                let lockmode: LOCKMODE;
                let mut nparts: c_int = -1;
                let is_alter_table: bool;

                if (*stmt).concurrent {
                    PreventInTransactionBlock(isTopLevel, c"CREATE INDEX CONCURRENTLY".as_ptr());
                }

                /*
                 * Look up the relation OID just once, right here at the
                 * beginning, so that we don't end up repeating the name
                 * lookup later and latching onto a different relation
                 * partway through.  To avoid lock upgrade hazards, it's
                 * important that we take the strongest lock that will
                 * eventually be needed here, so the lockmode calculation
                 * needs to match what DefineIndex() does.
                 */
                lockmode = if (*stmt).concurrent {
                    ShareUpdateExclusiveLock
                } else {
                    ShareLock
                };
                relid = RangeVarGetRelidExtended(
                    (*stmt).relation,
                    lockmode,
                    0,
                    Some(RangeVarCallbackOwnsRelation),
                    null_mut(),
                );

                /*
                 * CREATE INDEX on partitioned tables (but not regular
                 * inherited tables) recurses to partitions, so we must
                 * acquire locks early to avoid deadlocks.
                 *
                 * We also take the opportunity to verify that all
                 * partitions are something we can put an index on, to
                 * avoid building some indexes only to fail later.  While
                 * at it, also count the partitions, so that DefineIndex
                 * needn't do a duplicative find_all_inheritors search.
                 */
                if (*(*stmt).relation).inh
                    && get_rel_relkind(relid) == RELKIND_PARTITIONED_TABLE as c_char
                {
                    let mut lc: *mut ListCell;
                    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
                    let mut inheritors: *mut List = NIL;

                    inheritors = find_all_inheritors(relid, lockmode, null_mut());
                    foreach!(lc, inheritors, {
                        let partrelid: Oid = lfirst_oid(lc);
                        let relkind: c_char = get_rel_relkind(partrelid);

                        if relkind != RELKIND_RELATION as c_char
                            && relkind != RELKIND_MATVIEW as c_char
                            && relkind != RELKIND_PARTITIONED_TABLE as c_char
                            && relkind != RELKIND_FOREIGN_TABLE as c_char
                        {
                            /* the char is promoted to int for %c */
                            elog!(
                                ERROR,
                                "unexpected relkind \"%c\" on partition \"%s\"",
                                relkind as c_int,
                                (*(*stmt).relation).relname
                            );
                        }

                        if relkind == RELKIND_FOREIGN_TABLE as c_char
                            && ((*stmt).unique || (*stmt).primary)
                        {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                                errmsg!(
                                    "cannot create unique index on partitioned table \"%s\"",
                                    (*(*stmt).relation).relname
                                ),
                                errdetail!(
                                    "Table \"%s\" contains partitions that are foreign tables.",
                                    (*(*stmt).relation).relname
                                )
                            );
                        }
                    });
                    /* count direct and indirect children, but not rel */
                    nparts = list_length(inheritors) - 1;
                    list_free(inheritors);
                }

                /*
                 * If the IndexStmt is already transformed, it must have
                 * come from generateClonedIndexStmt, which in current
                 * usage means it came from expandTableLikeClause rather
                 * than from original parse analysis.  And that means we
                 * must treat it like ALTER TABLE ADD INDEX, not CREATE.
                 * (This is a bit grotty, but currently it doesn't seem
                 * worth adding a separate bool field for the purpose.)
                 */
                is_alter_table = (*stmt).transformed;

                /* Run parse analysis ... */
                stmt = transformIndexStmt(relid, stmt, queryString);

                /* ... and do it */
                EventTriggerAlterTableStart(parsetree);
                address = DefineIndex(
                    pstate,
                    relid, /* OID of heap relation */
                    stmt,
                    InvalidOid, /* no predefined OID */
                    InvalidOid, /* no parent index */
                    InvalidOid, /* no parent constraint */
                    nparts,     /* # of partitions, or -1 */
                    is_alter_table,
                    true,  /* check_rights */
                    true,  /* check_not_in_use */
                    false, /* skip_build */
                    false, /* quiet */
                );

                /*
                 * Add the CREATE INDEX node itself to stash right away;
                 * if there were any commands stashed in the ALTER TABLE
                 * code, we need them to appear after this one.
                 */
                EventTriggerCollectSimpleCommand(address, secondaryObject, parsetree);
                commandCollected = true;
                EventTriggerAlterTableEnd();
            }

            T_ReindexStmt => {
                ExecReindex(pstate, parsetree as *mut ReindexStmt, isTopLevel);

                /* EventTriggerCollectSimpleCommand is called directly */
                commandCollected = true;
            }

            T_CreateExtensionStmt => {
                address = CreateExtension(pstate, parsetree as *mut CreateExtensionStmt);
            }

            T_AlterExtensionStmt => {
                address = ExecAlterExtensionStmt(pstate, parsetree as *mut AlterExtensionStmt);
            }

            T_AlterExtensionContentsStmt => {
                address = ExecAlterExtensionContentsStmt(
                    parsetree as *mut AlterExtensionContentsStmt,
                    &raw mut secondaryObject,
                );
            }

            T_CreateFdwStmt => {
                address = CreateForeignDataWrapper(pstate, parsetree as *mut CreateFdwStmt);
            }

            T_AlterFdwStmt => {
                address = AlterForeignDataWrapper(pstate, parsetree as *mut AlterFdwStmt);
            }

            T_CreateForeignServerStmt => {
                address = CreateForeignServer(parsetree as *mut CreateForeignServerStmt);
            }

            T_AlterForeignServerStmt => {
                address = AlterForeignServer(parsetree as *mut AlterForeignServerStmt);
            }

            T_CreateUserMappingStmt => {
                address = CreateUserMapping(parsetree as *mut CreateUserMappingStmt);
            }

            T_AlterUserMappingStmt => {
                address = AlterUserMapping(parsetree as *mut AlterUserMappingStmt);
            }

            T_DropUserMappingStmt => {
                RemoveUserMapping(parsetree as *mut DropUserMappingStmt);
                /* no commands stashed for DROP */
                commandCollected = true;
            }

            T_ImportForeignSchemaStmt => {
                ImportForeignSchema(parsetree as *mut ImportForeignSchemaStmt);
                /* commands are stashed inside ImportForeignSchema */
                commandCollected = true;
            }

            T_CompositeTypeStmt => {
                /* CREATE TYPE (composite) */
                let stmt: *mut CompositeTypeStmt = parsetree as *mut CompositeTypeStmt;

                address = DefineCompositeType((*stmt).typevar, (*stmt).coldeflist);
            }

            T_CreateEnumStmt => {
                /* CREATE TYPE AS ENUM */
                address = DefineEnum(parsetree as *mut CreateEnumStmt);
            }

            T_CreateRangeStmt => {
                /* CREATE TYPE AS RANGE */
                address = DefineRange(pstate, parsetree as *mut CreateRangeStmt);
            }

            T_AlterEnumStmt => {
                /* ALTER TYPE (enum) */
                address = AlterEnum(parsetree as *mut AlterEnumStmt);
            }

            T_ViewStmt => {
                /* CREATE VIEW */
                EventTriggerAlterTableStart(parsetree);
                address = DefineView(
                    parsetree as *mut ViewStmt,
                    queryString,
                    (*pstmt).stmt_location,
                    (*pstmt).stmt_len,
                );
                EventTriggerCollectSimpleCommand(address, secondaryObject, parsetree);
                /* stashed internally */
                commandCollected = true;
                EventTriggerAlterTableEnd();
            }

            T_CreateFunctionStmt => {
                /* CREATE FUNCTION */
                address = CreateFunction(pstate, parsetree as *mut CreateFunctionStmt);
            }

            T_AlterFunctionStmt => {
                /* ALTER FUNCTION */
                address = AlterFunction(pstate, parsetree as *mut AlterFunctionStmt);
            }

            T_RuleStmt => {
                /* CREATE RULE */
                address = DefineRule(parsetree as *mut RuleStmt, queryString);
            }

            T_CreateSeqStmt => {
                address = DefineSequence(pstate, parsetree as *mut CreateSeqStmt);
            }

            T_AlterSeqStmt => {
                address = AlterSequence(pstate, parsetree as *mut AlterSeqStmt);
            }

            T_CreateTableAsStmt => {
                address = ExecCreateTableAs(
                    pstate,
                    parsetree as *mut CreateTableAsStmt,
                    params,
                    queryEnv,
                    qc,
                );
            }

            T_RefreshMatViewStmt => {
                /*
                 * REFRESH CONCURRENTLY executes some DDL commands internally.
                 * Inhibit DDL command collection here to avoid those commands
                 * from showing up in the deparsed command queue.  The refresh
                 * command itself is queued, which is enough.
                 */
                EventTriggerInhibitCommandCollection();
                /*
                 * PG_TRY(2): the body writes address, which is read after
                 * PG_END_TRY(2), on the path where the body did not raise.
                 */
                let mut pg_try2 = PG_TRY(|| {
                    address =
                        ExecRefreshMatView(parsetree as *mut RefreshMatViewStmt, queryString, qc);
                });
                PG_FINALLY(&mut pg_try2);
                {
                    EventTriggerUndoInhibitCommandCollection();
                }
                PG_END_TRY(pg_try2);
            }

            T_CreateTrigStmt => {
                address = CreateTrigger(
                    parsetree as *mut CreateTrigStmt,
                    queryString,
                    InvalidOid,
                    InvalidOid,
                    InvalidOid,
                    InvalidOid,
                    InvalidOid,
                    InvalidOid,
                    null_mut(),
                    false,
                    false,
                );
            }

            T_CreatePLangStmt => {
                address = CreateProceduralLanguage(parsetree as *mut CreatePLangStmt);
            }

            T_CreateDomainStmt => {
                address = DefineDomain(pstate, parsetree as *mut CreateDomainStmt);
            }

            T_CreateConversionStmt => {
                address = CreateConversionCommand(parsetree as *mut CreateConversionStmt);
            }

            T_CreateCastStmt => {
                address = CreateCast(parsetree as *mut CreateCastStmt);
            }

            T_CreateOpClassStmt => {
                DefineOpClass(parsetree as *mut CreateOpClassStmt);
                /* command is stashed in DefineOpClass */
                commandCollected = true;
            }

            T_CreateOpFamilyStmt => {
                address = DefineOpFamily(parsetree as *mut CreateOpFamilyStmt);

                /*
                 * DefineOpFamily calls EventTriggerCollectSimpleCommand
                 * directly.
                 */
                commandCollected = true;
            }

            T_CreateTransformStmt => {
                address = CreateTransform(parsetree as *mut CreateTransformStmt);
            }

            T_AlterOpFamilyStmt => {
                AlterOpFamily(parsetree as *mut AlterOpFamilyStmt);
                /* commands are stashed in AlterOpFamily */
                commandCollected = true;
            }

            T_AlterTSDictionaryStmt => {
                address = AlterTSDictionary(parsetree as *mut AlterTSDictionaryStmt);
            }

            T_AlterTSConfigurationStmt => {
                AlterTSConfiguration(parsetree as *mut AlterTSConfigurationStmt);

                /*
                 * Commands are stashed in MakeConfigurationMapping and
                 * DropConfigurationMapping, which are called from
                 * AlterTSConfiguration
                 */
                commandCollected = true;
            }

            T_AlterTableMoveAllStmt => {
                AlterTableMoveAll(parsetree as *mut AlterTableMoveAllStmt);
                /* commands are stashed in AlterTableMoveAll */
                commandCollected = true;
            }

            T_DropStmt => {
                ExecDropStmt(parsetree as *mut DropStmt, isTopLevel);
                /* no commands stashed for DROP */
                commandCollected = true;
            }

            T_RenameStmt => {
                address = ExecRenameStmt(parsetree as *mut RenameStmt);
            }

            T_AlterObjectDependsStmt => {
                address = ExecAlterObjectDependsStmt(
                    parsetree as *mut AlterObjectDependsStmt,
                    &raw mut secondaryObject,
                );
            }

            T_AlterObjectSchemaStmt => {
                address = ExecAlterObjectSchemaStmt(
                    parsetree as *mut AlterObjectSchemaStmt,
                    &raw mut secondaryObject,
                );
            }

            T_AlterOwnerStmt => {
                address = ExecAlterOwnerStmt(parsetree as *mut AlterOwnerStmt);
            }

            T_AlterOperatorStmt => {
                address = AlterOperator(parsetree as *mut AlterOperatorStmt);
            }

            T_AlterTypeStmt => {
                address = AlterType(parsetree as *mut AlterTypeStmt);
            }

            T_CommentStmt => {
                address = CommentObject(parsetree as *mut CommentStmt);
            }

            T_GrantStmt => {
                ExecuteGrantStmt(parsetree as *mut GrantStmt);
                /* commands are stashed in ExecGrantStmt_oids */
                commandCollected = true;
            }

            T_DropOwnedStmt => {
                DropOwnedObjects(parsetree as *mut DropOwnedStmt);
                /* no commands stashed for DROP */
                commandCollected = true;
            }

            T_AlterDefaultPrivilegesStmt => {
                ExecAlterDefaultPrivilegesStmt(
                    pstate,
                    parsetree as *mut AlterDefaultPrivilegesStmt,
                );
                EventTriggerCollectAlterDefPrivs(parsetree as *mut AlterDefaultPrivilegesStmt);
                commandCollected = true;
            }

            T_CreatePolicyStmt => {
                /* CREATE POLICY */
                address = CreatePolicy(parsetree as *mut CreatePolicyStmt);
            }

            T_AlterPolicyStmt => {
                /* ALTER POLICY */
                address = AlterPolicy(parsetree as *mut AlterPolicyStmt);
            }

            T_SecLabelStmt => {
                address = ExecSecLabelStmt(parsetree as *mut SecLabelStmt);
            }

            T_CreateAmStmt => {
                address = CreateAccessMethod(parsetree as *mut CreateAmStmt);
            }

            T_CreatePublicationStmt => {
                address = CreatePublication(pstate, parsetree as *mut CreatePublicationStmt);
            }

            T_AlterPublicationStmt => {
                AlterPublication(pstate, parsetree as *mut AlterPublicationStmt);

                /*
                 * AlterPublication calls EventTriggerCollectSimpleCommand
                 * directly
                 */
                commandCollected = true;
            }

            T_CreateSubscriptionStmt => {
                address = CreateSubscription(
                    pstate,
                    parsetree as *mut CreateSubscriptionStmt,
                    isTopLevel,
                );
            }

            T_AlterSubscriptionStmt => {
                address =
                    AlterSubscription(pstate, parsetree as *mut AlterSubscriptionStmt, isTopLevel);
            }

            T_DropSubscriptionStmt => {
                DropSubscription(parsetree as *mut DropSubscriptionStmt, isTopLevel);
                /* no commands stashed for DROP */
                commandCollected = true;
            }

            T_CreateStatsStmt => {
                let relid: Oid;
                let mut stmt: *mut CreateStatsStmt = parsetree as *mut CreateStatsStmt;
                let rel: *mut RangeVar;

                /*
                 * Examine the FROM clause.  Currently, we only allow it
                 * to be a single simple table, but later we'll probably
                 * allow multiple tables and JOIN syntax.  The grammar is
                 * already prepared for that, so we have to check here
                 * that what we got is what we can support.
                 */
                if list_length((*stmt).relations) != 1 {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!("only a single relation is allowed in CREATE STATISTICS")
                    );
                }

                rel = *linitial((*stmt).relations) as *mut RangeVar;

                if !IsA(rel, T_RangeVar) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "CREATE STATISTICS only supports relation names in the FROM clause"
                        )
                    );
                }

                /*
                 * CREATE STATISTICS will influence future execution plans
                 * but does not interfere with currently executing plans.
                 * So it should be enough to take ShareUpdateExclusiveLock
                 * on relation, conflicting with ANALYZE and other DDL
                 * that sets statistical information, but not with normal
                 * queries.
                 *
                 * XXX RangeVarCallbackOwnsRelation not needed here, to
                 * keep the same behavior as before.
                 */
                relid = RangeVarGetRelid(rel, ShareUpdateExclusiveLock, false);

                /* Run parse analysis ... */
                stmt = transformStatsStmt(relid, stmt, queryString);

                address = CreateStatistics(list_make1_oid(relid), stmt, true);
            }

            T_AlterStatsStmt => {
                address = AlterStatistics(parsetree as *mut AlterStatsStmt);
            }

            T_AlterCollationStmt => {
                address = AlterCollation(parsetree as *mut AlterCollationStmt);
            }

            _ => {
                elog!(
                    ERROR,
                    "unrecognized node type: %d",
                    nodeTag(parsetree) as c_int
                );
            }
        }

        /*
         * Remember the object so that ddl_command_end event triggers have
         * access to it.
         */
        if !commandCollected {
            EventTriggerCollectSimpleCommand(address, secondaryObject, parsetree);
        }

        if isCompleteQuery {
            EventTriggerSQLDrop(parsetree);
            EventTriggerDDLCommandEnd(parsetree);
        }
    });
    PG_FINALLY(&mut pg_try);
    {
        if needCleanup {
            EventTriggerEndCompleteQuery();
        }
    }
    PG_END_TRY(pg_try);
}

/*
 * ProcessUtilityForAlterTable
 *		Recursive entry from ALTER TABLE
 *
 * ALTER TABLE sometimes generates subcommands such as CREATE INDEX.
 * It calls this, not the main entry point ProcessUtility, to execute
 * such subcommands.
 *
 * stmt: the utility command to execute
 * context: opaque passthrough struct with the info we need
 *
 * It's caller's responsibility to do CommandCounterIncrement after
 * calling this, if needed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcessUtilityForAlterTable(
    stmt: *mut Node,
    context: *mut AlterTableUtilityContext,
) {
    let wrapper: *mut PlannedStmt;

    /*
     * For event triggers, we must "close" the current complex-command set,
     * and start a new one afterwards; this is needed to ensure the ordering
     * of command events is consistent with the way they were executed.
     */
    EventTriggerAlterTableEnd();

    /* Create a suitable wrapper */
    wrapper = makeNode::<PlannedStmt>(T_PlannedStmt);
    (*wrapper).commandType = CMD_UTILITY;
    (*wrapper).canSetTag = false;
    (*wrapper).utilityStmt = stmt;
    (*wrapper).stmt_location = (*(*context).pstmt).stmt_location;
    (*wrapper).stmt_len = (*(*context).pstmt).stmt_len;
    (*wrapper).planOrigin = PLAN_STMT_INTERNAL;

    ProcessUtility(
        wrapper,
        (*context).queryString,
        false,
        PROCESS_UTILITY_SUBCOMMAND,
        (*context).params,
        (*context).queryEnv,
        None_Receiver,
        null_mut(),
    );

    EventTriggerAlterTableStart((*(*context).pstmt).utilityStmt);
    EventTriggerAlterTableRelid((*context).relid);
}

/*
 * Dispatch function for DropStmt
 */
unsafe fn ExecDropStmt(stmt: *mut DropStmt, isTopLevel: bool) {
    match (*stmt).removeType {
        OBJECT_INDEX => {
            if (*stmt).concurrent {
                PreventInTransactionBlock(isTopLevel, c"DROP INDEX CONCURRENTLY".as_ptr());
            }
            /* pg_fallthrough: the code of the next case, duplicated */
            RemoveRelations(stmt);
        }

        OBJECT_TABLE | OBJECT_SEQUENCE | OBJECT_VIEW | OBJECT_MATVIEW | OBJECT_FOREIGN_TABLE => {
            RemoveRelations(stmt);
        }
        _ => {
            RemoveObjects(stmt);
        }
    }
}

/*
 * UtilityReturnsTuples
 *		Return "true" if this utility statement will send output to the
 *		destination.
 *
 * Generally, there should be a case here for each case in ProcessUtility
 * where "dest" is passed on.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn UtilityReturnsTuples(parsetree: *mut Node) -> bool {
    match nodeTag(parsetree) {
        T_CallStmt => {
            let stmt: *mut CallStmt = parsetree as *mut CallStmt;

            (*(*stmt).funcexpr).funcresulttype == RECORDOID as Oid
        }
        T_FetchStmt => {
            let stmt: *mut FetchStmt = parsetree as *mut FetchStmt;
            let portal: Portal;

            if (*stmt).ismove {
                return false;
            }
            portal = GetPortalByName((*stmt).portalname);
            if !PortalIsValid(portal) {
                return false; /* not our business to raise error */
            }
            !(*portal).tupDesc.is_null()
        }

        T_ExecuteStmt => {
            let stmt: *mut ExecuteStmt = parsetree as *mut ExecuteStmt;
            let entry: *mut PreparedStatement;

            entry = FetchPreparedStatement((*stmt).name, false);
            if entry.is_null() {
                return false; /* not our business to raise error */
            }
            if !(*(*entry).plansource).resultDesc.is_null() {
                return true;
            }
            false
        }

        T_ExplainStmt => true,

        T_VariableShowStmt => true,

        T_WaitStmt => true,

        _ => false,
    }
}

/*
 * UtilityTupleDescriptor
 *		Fetch the actual output tuple descriptor for a utility statement
 *		for which UtilityReturnsTuples() previously returned "true".
 *
 * The returned descriptor is created in (or copied into) the current memory
 * context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn UtilityTupleDescriptor(parsetree: *mut Node) -> TupleDesc {
    match nodeTag(parsetree) {
        T_CallStmt => CallStmtResultDesc(parsetree as *mut CallStmt),

        T_FetchStmt => {
            let stmt: *mut FetchStmt = parsetree as *mut FetchStmt;
            let portal: Portal;

            if (*stmt).ismove {
                return null_mut();
            }
            portal = GetPortalByName((*stmt).portalname);
            if !PortalIsValid(portal) {
                return null_mut(); /* not our business to raise error */
            }
            CreateTupleDescCopy((*portal).tupDesc)
        }

        T_ExecuteStmt => {
            let stmt: *mut ExecuteStmt = parsetree as *mut ExecuteStmt;
            let entry: *mut PreparedStatement;

            entry = FetchPreparedStatement((*stmt).name, false);
            if entry.is_null() {
                return null_mut(); /* not our business to raise error */
            }
            FetchPreparedStatementResultDesc(entry)
        }

        T_ExplainStmt => ExplainResultDesc(parsetree as *mut ExplainStmt),

        T_VariableShowStmt => {
            let n: *mut VariableShowStmt = parsetree as *mut VariableShowStmt;

            GetPGVariableResultDesc((*n).name)
        }

        T_WaitStmt => WaitStmtResultDesc(parsetree as *mut WaitStmt),

        _ => null_mut(),
    }
}

/*
 * QueryReturnsTuples
 *		Return "true" if this Query will send output to the destination.
 */
#[cfg(NOT_USED)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn QueryReturnsTuples(parsetree: *mut Query) -> bool {
    match (*parsetree).commandType {
        CMD_SELECT => {
            /* returns tuples */
            return true;
        }
        CMD_INSERT | CMD_UPDATE | CMD_DELETE | CMD_MERGE => {
            /* the forms with RETURNING return tuples */
            if (*parsetree).returningList != NIL {
                return true;
            }
        }
        CMD_UTILITY => {
            return UtilityReturnsTuples((*parsetree).utilityStmt);
        }
        CMD_UNKNOWN | CMD_NOTHING => { /* probably shouldn't get here */ }
        /* the C's switch has no default */
        _ => {}
    }
    false /* default */
}

/*
 * UtilityContainsQuery
 *		Return the contained Query, or NULL if there is none
 *
 * Certain utility statements, such as EXPLAIN, contain a plannable Query.
 * This function encapsulates knowledge of exactly which ones do.
 * We assume it is invoked only on already-parse-analyzed statements
 * (else the contained parsetree isn't a Query yet).
 *
 * In some cases (currently, only EXPLAIN of CREATE TABLE AS/SELECT INTO and
 * CREATE MATERIALIZED VIEW), potentially Query-containing utility statements
 * can be nested.  This function will drill down to a non-utility Query, or
 * return NULL if none.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn UtilityContainsQuery(parsetree: *mut Node) -> *mut Query {
    let qry: *mut Query;

    match nodeTag(parsetree) {
        T_DeclareCursorStmt => {
            qry = castNode::<Query, _>(T_Query, (*(parsetree as *mut DeclareCursorStmt)).query);
            if (*qry).commandType == CMD_UTILITY {
                return UtilityContainsQuery((*qry).utilityStmt);
            }
            qry
        }

        T_ExplainStmt => {
            qry = castNode::<Query, _>(T_Query, (*(parsetree as *mut ExplainStmt)).query);
            if (*qry).commandType == CMD_UTILITY {
                return UtilityContainsQuery((*qry).utilityStmt);
            }
            qry
        }

        T_CreateTableAsStmt => {
            qry = castNode::<Query, _>(T_Query, (*(parsetree as *mut CreateTableAsStmt)).query);
            if (*qry).commandType == CMD_UTILITY {
                return UtilityContainsQuery((*qry).utilityStmt);
            }
            qry
        }

        _ => null_mut(),
    }
}

/*
 * AlterObjectTypeCommandTag
 *		helper function for CreateCommandTag
 *
 * This covers most cases where ALTER is used with an ObjectType enum.
 */
unsafe fn AlterObjectTypeCommandTag(objtype: ObjectType) -> CommandTag {
    let tag: CommandTag;

    match objtype {
        OBJECT_AGGREGATE => tag = CMDTAG_ALTER_AGGREGATE,
        OBJECT_ATTRIBUTE => tag = CMDTAG_ALTER_TYPE,
        OBJECT_CAST => tag = CMDTAG_ALTER_CAST,
        OBJECT_COLLATION => tag = CMDTAG_ALTER_COLLATION,
        OBJECT_COLUMN => tag = CMDTAG_ALTER_TABLE,
        OBJECT_CONVERSION => tag = CMDTAG_ALTER_CONVERSION,
        OBJECT_DATABASE => tag = CMDTAG_ALTER_DATABASE,
        OBJECT_DOMAIN | OBJECT_DOMCONSTRAINT => tag = CMDTAG_ALTER_DOMAIN,
        OBJECT_EXTENSION => tag = CMDTAG_ALTER_EXTENSION,
        OBJECT_FDW => tag = CMDTAG_ALTER_FOREIGN_DATA_WRAPPER,
        OBJECT_FOREIGN_SERVER => tag = CMDTAG_ALTER_SERVER,
        OBJECT_FOREIGN_TABLE => tag = CMDTAG_ALTER_FOREIGN_TABLE,
        OBJECT_FUNCTION => tag = CMDTAG_ALTER_FUNCTION,
        OBJECT_INDEX => tag = CMDTAG_ALTER_INDEX,
        OBJECT_LANGUAGE => tag = CMDTAG_ALTER_LANGUAGE,
        OBJECT_LARGEOBJECT => tag = CMDTAG_ALTER_LARGE_OBJECT,
        OBJECT_OPCLASS => tag = CMDTAG_ALTER_OPERATOR_CLASS,
        OBJECT_OPERATOR => tag = CMDTAG_ALTER_OPERATOR,
        OBJECT_OPFAMILY => tag = CMDTAG_ALTER_OPERATOR_FAMILY,
        OBJECT_POLICY => tag = CMDTAG_ALTER_POLICY,
        OBJECT_PROCEDURE => tag = CMDTAG_ALTER_PROCEDURE,
        OBJECT_ROLE => tag = CMDTAG_ALTER_ROLE,
        OBJECT_ROUTINE => tag = CMDTAG_ALTER_ROUTINE,
        OBJECT_RULE => tag = CMDTAG_ALTER_RULE,
        OBJECT_SCHEMA => tag = CMDTAG_ALTER_SCHEMA,
        OBJECT_SEQUENCE => tag = CMDTAG_ALTER_SEQUENCE,
        OBJECT_TABLE | OBJECT_TABCONSTRAINT => tag = CMDTAG_ALTER_TABLE,
        OBJECT_TABLESPACE => tag = CMDTAG_ALTER_TABLESPACE,
        OBJECT_TRIGGER => tag = CMDTAG_ALTER_TRIGGER,
        OBJECT_EVENT_TRIGGER => tag = CMDTAG_ALTER_EVENT_TRIGGER,
        OBJECT_TSCONFIGURATION => tag = CMDTAG_ALTER_TEXT_SEARCH_CONFIGURATION,
        OBJECT_TSDICTIONARY => tag = CMDTAG_ALTER_TEXT_SEARCH_DICTIONARY,
        OBJECT_TSPARSER => tag = CMDTAG_ALTER_TEXT_SEARCH_PARSER,
        OBJECT_TSTEMPLATE => tag = CMDTAG_ALTER_TEXT_SEARCH_TEMPLATE,
        OBJECT_TYPE => tag = CMDTAG_ALTER_TYPE,
        OBJECT_VIEW => tag = CMDTAG_ALTER_VIEW,
        OBJECT_MATVIEW => tag = CMDTAG_ALTER_MATERIALIZED_VIEW,
        OBJECT_PUBLICATION => tag = CMDTAG_ALTER_PUBLICATION,
        OBJECT_SUBSCRIPTION => tag = CMDTAG_ALTER_SUBSCRIPTION,
        OBJECT_STATISTIC_EXT => tag = CMDTAG_ALTER_STATISTICS,
        _ => tag = CMDTAG_UNKNOWN,
    }

    tag
}

/*
 * CreateCommandTag
 *		utility to get a CommandTag for the command operation,
 *		given either a raw (un-analyzed) parsetree, an analyzed Query,
 *		or a PlannedStmt.
 *
 * This must handle all command types, but since the vast majority
 * of 'em are utility commands, it seems sensible to keep it here.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateCommandTag(parsetree: *mut Node) -> CommandTag {
    pg_func!(CreateCommandTag);

    let tag: CommandTag;

    match nodeTag(parsetree) {
        /* recurse if we're given a RawStmt */
        T_RawStmt => tag = CreateCommandTag((*(parsetree as *mut RawStmt)).stmt),

        /* raw plannable queries */
        T_InsertStmt => tag = CMDTAG_INSERT,

        T_DeleteStmt => tag = CMDTAG_DELETE,

        T_UpdateStmt => tag = CMDTAG_UPDATE,

        T_MergeStmt => tag = CMDTAG_MERGE,

        T_SelectStmt => tag = CMDTAG_SELECT,

        T_PLAssignStmt => tag = CMDTAG_SELECT,

        /* utility statements --- same whether raw or cooked */
        T_TransactionStmt => {
            let stmt: *mut TransactionStmt = parsetree as *mut TransactionStmt;

            match (*stmt).kind {
                TRANS_STMT_BEGIN => tag = CMDTAG_BEGIN,

                TRANS_STMT_START => tag = CMDTAG_START_TRANSACTION,

                TRANS_STMT_COMMIT => tag = CMDTAG_COMMIT,

                TRANS_STMT_ROLLBACK | TRANS_STMT_ROLLBACK_TO => tag = CMDTAG_ROLLBACK,

                TRANS_STMT_SAVEPOINT => tag = CMDTAG_SAVEPOINT,

                TRANS_STMT_RELEASE => tag = CMDTAG_RELEASE,

                TRANS_STMT_PREPARE => tag = CMDTAG_PREPARE_TRANSACTION,

                TRANS_STMT_COMMIT_PREPARED => tag = CMDTAG_COMMIT_PREPARED,

                TRANS_STMT_ROLLBACK_PREPARED => tag = CMDTAG_ROLLBACK_PREPARED,

                _ => tag = CMDTAG_UNKNOWN,
            }
        }

        T_DeclareCursorStmt => tag = CMDTAG_DECLARE_CURSOR,

        T_ClosePortalStmt => {
            let stmt: *mut ClosePortalStmt = parsetree as *mut ClosePortalStmt;

            if (*stmt).portalname.is_null() {
                tag = CMDTAG_CLOSE_CURSOR_ALL;
            } else {
                tag = CMDTAG_CLOSE_CURSOR;
            }
        }

        T_FetchStmt => {
            let stmt: *mut FetchStmt = parsetree as *mut FetchStmt;

            tag = if (*stmt).ismove {
                CMDTAG_MOVE
            } else {
                CMDTAG_FETCH
            };
        }

        T_CreateDomainStmt => tag = CMDTAG_CREATE_DOMAIN,

        T_CreateSchemaStmt => tag = CMDTAG_CREATE_SCHEMA,

        T_CreateStmt => tag = CMDTAG_CREATE_TABLE,

        T_CreateTableSpaceStmt => tag = CMDTAG_CREATE_TABLESPACE,

        T_DropTableSpaceStmt => tag = CMDTAG_DROP_TABLESPACE,

        T_AlterTableSpaceOptionsStmt => tag = CMDTAG_ALTER_TABLESPACE,

        T_CreateExtensionStmt => tag = CMDTAG_CREATE_EXTENSION,

        T_AlterExtensionStmt => tag = CMDTAG_ALTER_EXTENSION,

        T_AlterExtensionContentsStmt => tag = CMDTAG_ALTER_EXTENSION,

        T_CreateFdwStmt => tag = CMDTAG_CREATE_FOREIGN_DATA_WRAPPER,

        T_AlterFdwStmt => tag = CMDTAG_ALTER_FOREIGN_DATA_WRAPPER,

        T_CreateForeignServerStmt => tag = CMDTAG_CREATE_SERVER,

        T_AlterForeignServerStmt => tag = CMDTAG_ALTER_SERVER,

        T_CreateUserMappingStmt => tag = CMDTAG_CREATE_USER_MAPPING,

        T_AlterUserMappingStmt => tag = CMDTAG_ALTER_USER_MAPPING,

        T_DropUserMappingStmt => tag = CMDTAG_DROP_USER_MAPPING,

        T_CreateForeignTableStmt => tag = CMDTAG_CREATE_FOREIGN_TABLE,

        T_ImportForeignSchemaStmt => tag = CMDTAG_IMPORT_FOREIGN_SCHEMA,

        T_DropStmt => match (*(parsetree as *mut DropStmt)).removeType {
            OBJECT_TABLE => tag = CMDTAG_DROP_TABLE,
            OBJECT_SEQUENCE => tag = CMDTAG_DROP_SEQUENCE,
            OBJECT_VIEW => tag = CMDTAG_DROP_VIEW,
            OBJECT_MATVIEW => tag = CMDTAG_DROP_MATERIALIZED_VIEW,
            OBJECT_INDEX => tag = CMDTAG_DROP_INDEX,
            OBJECT_TYPE => tag = CMDTAG_DROP_TYPE,
            OBJECT_DOMAIN => tag = CMDTAG_DROP_DOMAIN,
            OBJECT_COLLATION => tag = CMDTAG_DROP_COLLATION,
            OBJECT_CONVERSION => tag = CMDTAG_DROP_CONVERSION,
            OBJECT_SCHEMA => tag = CMDTAG_DROP_SCHEMA,
            OBJECT_TSPARSER => tag = CMDTAG_DROP_TEXT_SEARCH_PARSER,
            OBJECT_TSDICTIONARY => tag = CMDTAG_DROP_TEXT_SEARCH_DICTIONARY,
            OBJECT_TSTEMPLATE => tag = CMDTAG_DROP_TEXT_SEARCH_TEMPLATE,
            OBJECT_TSCONFIGURATION => tag = CMDTAG_DROP_TEXT_SEARCH_CONFIGURATION,
            OBJECT_FOREIGN_TABLE => tag = CMDTAG_DROP_FOREIGN_TABLE,
            OBJECT_EXTENSION => tag = CMDTAG_DROP_EXTENSION,
            OBJECT_FUNCTION => tag = CMDTAG_DROP_FUNCTION,
            OBJECT_PROCEDURE => tag = CMDTAG_DROP_PROCEDURE,
            OBJECT_ROUTINE => tag = CMDTAG_DROP_ROUTINE,
            OBJECT_AGGREGATE => tag = CMDTAG_DROP_AGGREGATE,
            OBJECT_OPERATOR => tag = CMDTAG_DROP_OPERATOR,
            OBJECT_LANGUAGE => tag = CMDTAG_DROP_LANGUAGE,
            OBJECT_CAST => tag = CMDTAG_DROP_CAST,
            OBJECT_TRIGGER => tag = CMDTAG_DROP_TRIGGER,
            OBJECT_EVENT_TRIGGER => tag = CMDTAG_DROP_EVENT_TRIGGER,
            OBJECT_RULE => tag = CMDTAG_DROP_RULE,
            OBJECT_FDW => tag = CMDTAG_DROP_FOREIGN_DATA_WRAPPER,
            OBJECT_FOREIGN_SERVER => tag = CMDTAG_DROP_SERVER,
            OBJECT_OPCLASS => tag = CMDTAG_DROP_OPERATOR_CLASS,
            OBJECT_OPFAMILY => tag = CMDTAG_DROP_OPERATOR_FAMILY,
            OBJECT_POLICY => tag = CMDTAG_DROP_POLICY,
            OBJECT_TRANSFORM => tag = CMDTAG_DROP_TRANSFORM,
            OBJECT_ACCESS_METHOD => tag = CMDTAG_DROP_ACCESS_METHOD,
            OBJECT_PUBLICATION => tag = CMDTAG_DROP_PUBLICATION,
            OBJECT_STATISTIC_EXT => tag = CMDTAG_DROP_STATISTICS,
            _ => tag = CMDTAG_UNKNOWN,
        },

        T_TruncateStmt => tag = CMDTAG_TRUNCATE_TABLE,

        T_CommentStmt => tag = CMDTAG_COMMENT,

        T_SecLabelStmt => tag = CMDTAG_SECURITY_LABEL,

        T_CopyStmt => tag = CMDTAG_COPY,

        T_RenameStmt => {
            /*
             * When the column is renamed, the command tag is created from its
             * relation type
             */
            tag = AlterObjectTypeCommandTag(
                if (*(parsetree as *mut RenameStmt)).renameType == OBJECT_COLUMN {
                    (*(parsetree as *mut RenameStmt)).relationType
                } else {
                    (*(parsetree as *mut RenameStmt)).renameType
                },
            );
        }

        T_AlterObjectDependsStmt => {
            tag =
                AlterObjectTypeCommandTag((*(parsetree as *mut AlterObjectDependsStmt)).objectType)
        }

        T_AlterObjectSchemaStmt => {
            tag = AlterObjectTypeCommandTag((*(parsetree as *mut AlterObjectSchemaStmt)).objectType)
        }

        T_AlterOwnerStmt => {
            tag = AlterObjectTypeCommandTag((*(parsetree as *mut AlterOwnerStmt)).objectType)
        }

        T_AlterTableMoveAllStmt => {
            tag = AlterObjectTypeCommandTag((*(parsetree as *mut AlterTableMoveAllStmt)).objtype)
        }

        T_AlterTableStmt => {
            tag = AlterObjectTypeCommandTag((*(parsetree as *mut AlterTableStmt)).objtype)
        }

        T_AlterDomainStmt => tag = CMDTAG_ALTER_DOMAIN,

        T_AlterFunctionStmt => match (*(parsetree as *mut AlterFunctionStmt)).objtype {
            OBJECT_FUNCTION => tag = CMDTAG_ALTER_FUNCTION,
            OBJECT_PROCEDURE => tag = CMDTAG_ALTER_PROCEDURE,
            OBJECT_ROUTINE => tag = CMDTAG_ALTER_ROUTINE,
            _ => tag = CMDTAG_UNKNOWN,
        },

        T_GrantStmt => {
            let stmt: *mut GrantStmt = parsetree as *mut GrantStmt;

            tag = if (*stmt).is_grant {
                CMDTAG_GRANT
            } else {
                CMDTAG_REVOKE
            };
        }

        T_GrantRoleStmt => {
            let stmt: *mut GrantRoleStmt = parsetree as *mut GrantRoleStmt;

            tag = if (*stmt).is_grant {
                CMDTAG_GRANT_ROLE
            } else {
                CMDTAG_REVOKE_ROLE
            };
        }

        T_AlterDefaultPrivilegesStmt => tag = CMDTAG_ALTER_DEFAULT_PRIVILEGES,

        T_DefineStmt => match (*(parsetree as *mut DefineStmt)).kind {
            OBJECT_AGGREGATE => tag = CMDTAG_CREATE_AGGREGATE,
            OBJECT_OPERATOR => tag = CMDTAG_CREATE_OPERATOR,
            OBJECT_TYPE => tag = CMDTAG_CREATE_TYPE,
            OBJECT_TSPARSER => tag = CMDTAG_CREATE_TEXT_SEARCH_PARSER,
            OBJECT_TSDICTIONARY => tag = CMDTAG_CREATE_TEXT_SEARCH_DICTIONARY,
            OBJECT_TSTEMPLATE => tag = CMDTAG_CREATE_TEXT_SEARCH_TEMPLATE,
            OBJECT_TSCONFIGURATION => tag = CMDTAG_CREATE_TEXT_SEARCH_CONFIGURATION,
            OBJECT_COLLATION => tag = CMDTAG_CREATE_COLLATION,
            OBJECT_ACCESS_METHOD => tag = CMDTAG_CREATE_ACCESS_METHOD,
            _ => tag = CMDTAG_UNKNOWN,
        },

        T_CompositeTypeStmt => tag = CMDTAG_CREATE_TYPE,

        T_CreateEnumStmt => tag = CMDTAG_CREATE_TYPE,

        T_CreateRangeStmt => tag = CMDTAG_CREATE_TYPE,

        T_AlterEnumStmt => tag = CMDTAG_ALTER_TYPE,

        T_ViewStmt => tag = CMDTAG_CREATE_VIEW,

        T_CreateFunctionStmt => {
            if (*(parsetree as *mut CreateFunctionStmt)).is_procedure {
                tag = CMDTAG_CREATE_PROCEDURE;
            } else {
                tag = CMDTAG_CREATE_FUNCTION;
            }
        }

        T_IndexStmt => tag = CMDTAG_CREATE_INDEX,

        T_RuleStmt => tag = CMDTAG_CREATE_RULE,

        T_CreateSeqStmt => tag = CMDTAG_CREATE_SEQUENCE,

        T_AlterSeqStmt => tag = CMDTAG_ALTER_SEQUENCE,

        T_DoStmt => tag = CMDTAG_DO,

        T_CreatedbStmt => tag = CMDTAG_CREATE_DATABASE,

        T_AlterDatabaseStmt | T_AlterDatabaseRefreshCollStmt | T_AlterDatabaseSetStmt => {
            tag = CMDTAG_ALTER_DATABASE
        }

        T_DropdbStmt => tag = CMDTAG_DROP_DATABASE,

        T_NotifyStmt => tag = CMDTAG_NOTIFY,

        T_ListenStmt => tag = CMDTAG_LISTEN,

        T_UnlistenStmt => tag = CMDTAG_UNLISTEN,

        T_LoadStmt => tag = CMDTAG_LOAD,

        T_CallStmt => tag = CMDTAG_CALL,

        T_VacuumStmt => {
            if (*(parsetree as *mut VacuumStmt)).is_vacuumcmd {
                tag = CMDTAG_VACUUM;
            } else {
                tag = CMDTAG_ANALYZE;
            }
        }

        T_RepackStmt => {
            if (*(parsetree as *mut RepackStmt)).command == REPACK_COMMAND_CLUSTER {
                tag = CMDTAG_CLUSTER;
            } else {
                tag = CMDTAG_REPACK;
            }
        }

        T_ExplainStmt => tag = CMDTAG_EXPLAIN,

        T_CreateTableAsStmt => match (*(parsetree as *mut CreateTableAsStmt)).objtype {
            OBJECT_TABLE => {
                if (*(parsetree as *mut CreateTableAsStmt)).is_select_into {
                    tag = CMDTAG_SELECT_INTO;
                } else {
                    tag = CMDTAG_CREATE_TABLE_AS;
                }
            }
            OBJECT_MATVIEW => tag = CMDTAG_CREATE_MATERIALIZED_VIEW,
            _ => tag = CMDTAG_UNKNOWN,
        },

        T_RefreshMatViewStmt => tag = CMDTAG_REFRESH_MATERIALIZED_VIEW,

        T_AlterSystemStmt => tag = CMDTAG_ALTER_SYSTEM,

        T_VariableSetStmt => match (*(parsetree as *mut VariableSetStmt)).kind {
            VAR_SET_VALUE | VAR_SET_CURRENT | VAR_SET_DEFAULT | VAR_SET_MULTI => tag = CMDTAG_SET,
            VAR_RESET | VAR_RESET_ALL => tag = CMDTAG_RESET,
            _ => tag = CMDTAG_UNKNOWN,
        },

        T_VariableShowStmt => tag = CMDTAG_SHOW,

        T_DiscardStmt => match (*(parsetree as *mut DiscardStmt)).target {
            DISCARD_ALL => tag = CMDTAG_DISCARD_ALL,
            DISCARD_PLANS => tag = CMDTAG_DISCARD_PLANS,
            DISCARD_TEMP => tag = CMDTAG_DISCARD_TEMP,
            DISCARD_SEQUENCES => tag = CMDTAG_DISCARD_SEQUENCES,
            _ => tag = CMDTAG_UNKNOWN,
        },

        T_CreateTransformStmt => tag = CMDTAG_CREATE_TRANSFORM,

        T_CreateTrigStmt => tag = CMDTAG_CREATE_TRIGGER,

        T_CreateEventTrigStmt => tag = CMDTAG_CREATE_EVENT_TRIGGER,

        T_AlterEventTrigStmt => tag = CMDTAG_ALTER_EVENT_TRIGGER,

        T_CreatePLangStmt => tag = CMDTAG_CREATE_LANGUAGE,

        T_CreateRoleStmt => tag = CMDTAG_CREATE_ROLE,

        T_AlterRoleStmt => tag = CMDTAG_ALTER_ROLE,

        T_AlterRoleSetStmt => tag = CMDTAG_ALTER_ROLE,

        T_DropRoleStmt => tag = CMDTAG_DROP_ROLE,

        T_DropOwnedStmt => tag = CMDTAG_DROP_OWNED,

        T_ReassignOwnedStmt => tag = CMDTAG_REASSIGN_OWNED,

        T_LockStmt => tag = CMDTAG_LOCK_TABLE,

        T_ConstraintsSetStmt => tag = CMDTAG_SET_CONSTRAINTS,

        T_CheckPointStmt => tag = CMDTAG_CHECKPOINT,

        T_ReindexStmt => tag = CMDTAG_REINDEX,

        T_CreateConversionStmt => tag = CMDTAG_CREATE_CONVERSION,

        T_CreateCastStmt => tag = CMDTAG_CREATE_CAST,

        T_CreateOpClassStmt => tag = CMDTAG_CREATE_OPERATOR_CLASS,

        T_CreateOpFamilyStmt => tag = CMDTAG_CREATE_OPERATOR_FAMILY,

        T_AlterOpFamilyStmt => tag = CMDTAG_ALTER_OPERATOR_FAMILY,

        T_AlterOperatorStmt => tag = CMDTAG_ALTER_OPERATOR,

        T_AlterTypeStmt => tag = CMDTAG_ALTER_TYPE,

        T_AlterTSDictionaryStmt => tag = CMDTAG_ALTER_TEXT_SEARCH_DICTIONARY,

        T_AlterTSConfigurationStmt => tag = CMDTAG_ALTER_TEXT_SEARCH_CONFIGURATION,

        T_CreatePolicyStmt => tag = CMDTAG_CREATE_POLICY,

        T_AlterPolicyStmt => tag = CMDTAG_ALTER_POLICY,

        T_CreateAmStmt => tag = CMDTAG_CREATE_ACCESS_METHOD,

        T_CreatePublicationStmt => tag = CMDTAG_CREATE_PUBLICATION,

        T_AlterPublicationStmt => tag = CMDTAG_ALTER_PUBLICATION,

        T_CreateSubscriptionStmt => tag = CMDTAG_CREATE_SUBSCRIPTION,

        T_AlterSubscriptionStmt => tag = CMDTAG_ALTER_SUBSCRIPTION,

        T_DropSubscriptionStmt => tag = CMDTAG_DROP_SUBSCRIPTION,

        T_AlterCollationStmt => tag = CMDTAG_ALTER_COLLATION,

        T_PrepareStmt => tag = CMDTAG_PREPARE,

        T_ExecuteStmt => tag = CMDTAG_EXECUTE,

        T_CreateStatsStmt => tag = CMDTAG_CREATE_STATISTICS,

        T_AlterStatsStmt => tag = CMDTAG_ALTER_STATISTICS,

        T_DeallocateStmt => {
            let stmt: *mut DeallocateStmt = parsetree as *mut DeallocateStmt;

            if (*stmt).name.is_null() {
                tag = CMDTAG_DEALLOCATE_ALL;
            } else {
                tag = CMDTAG_DEALLOCATE;
            }
        }

        T_WaitStmt => tag = CMDTAG_WAIT,

        /* already-planned queries */
        T_PlannedStmt => {
            let stmt: *mut PlannedStmt = parsetree as *mut PlannedStmt;

            match (*stmt).commandType {
                CMD_SELECT => {
                    /*
                     * We take a little extra care here so that the result
                     * will be useful for complaints about read-only
                     * statements
                     */
                    if (*stmt).rowMarks != NIL {
                        /* not 100% but probably close enough */
                        match (*(*linitial((*stmt).rowMarks) as *mut PlanRowMark)).strength {
                            LCS_FORKEYSHARE => tag = CMDTAG_SELECT_FOR_KEY_SHARE,
                            LCS_FORSHARE => tag = CMDTAG_SELECT_FOR_SHARE,
                            LCS_FORNOKEYUPDATE => tag = CMDTAG_SELECT_FOR_NO_KEY_UPDATE,
                            LCS_FORUPDATE => tag = CMDTAG_SELECT_FOR_UPDATE,
                            _ => tag = CMDTAG_SELECT,
                        }
                    } else {
                        tag = CMDTAG_SELECT;
                    }
                }
                CMD_UPDATE => tag = CMDTAG_UPDATE,
                CMD_INSERT => tag = CMDTAG_INSERT,
                CMD_DELETE => tag = CMDTAG_DELETE,
                CMD_MERGE => tag = CMDTAG_MERGE,
                CMD_UTILITY => tag = CreateCommandTag((*stmt).utilityStmt),
                _ => {
                    elog!(
                        WARNING,
                        "unrecognized commandType: %d",
                        (*stmt).commandType as c_int
                    );
                    tag = CMDTAG_UNKNOWN;
                }
            }
        }

        /* parsed-and-rewritten-but-not-planned queries */
        T_Query => {
            let stmt: *mut Query = parsetree as *mut Query;

            match (*stmt).commandType {
                CMD_SELECT => {
                    /*
                     * We take a little extra care here so that the result
                     * will be useful for complaints about read-only
                     * statements
                     */
                    if (*stmt).rowMarks != NIL {
                        /* not 100% but probably close enough */
                        match (*(*linitial((*stmt).rowMarks) as *mut RowMarkClause)).strength {
                            LCS_FORKEYSHARE => tag = CMDTAG_SELECT_FOR_KEY_SHARE,
                            LCS_FORSHARE => tag = CMDTAG_SELECT_FOR_SHARE,
                            LCS_FORNOKEYUPDATE => tag = CMDTAG_SELECT_FOR_NO_KEY_UPDATE,
                            LCS_FORUPDATE => tag = CMDTAG_SELECT_FOR_UPDATE,
                            _ => tag = CMDTAG_UNKNOWN,
                        }
                    } else {
                        tag = CMDTAG_SELECT;
                    }
                }
                CMD_UPDATE => tag = CMDTAG_UPDATE,
                CMD_INSERT => tag = CMDTAG_INSERT,
                CMD_DELETE => tag = CMDTAG_DELETE,
                CMD_MERGE => tag = CMDTAG_MERGE,
                CMD_UTILITY => tag = CreateCommandTag((*stmt).utilityStmt),
                _ => {
                    elog!(
                        WARNING,
                        "unrecognized commandType: %d",
                        (*stmt).commandType as c_int
                    );
                    tag = CMDTAG_UNKNOWN;
                }
            }
        }

        _ => {
            elog!(
                WARNING,
                "unrecognized node type: %d",
                nodeTag(parsetree) as c_int
            );
            tag = CMDTAG_UNKNOWN;
        }
    }

    tag
}

/*
 * GetCommandLogLevel
 *		utility to get the minimum log_statement level for a command,
 *		given either a raw (un-analyzed) parsetree, an analyzed Query,
 *		or a PlannedStmt.
 *
 * This must handle all command types, but since the vast majority
 * of 'em are utility commands, it seems sensible to keep it here.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetCommandLogLevel(parsetree: *mut Node) -> LogStmtLevel {
    pg_func!(GetCommandLogLevel);

    let lev: LogStmtLevel;

    match nodeTag(parsetree) {
        /* recurse if we're given a RawStmt */
        T_RawStmt => lev = GetCommandLogLevel((*(parsetree as *mut RawStmt)).stmt),

        /* raw plannable queries */
        T_InsertStmt | T_DeleteStmt | T_UpdateStmt | T_MergeStmt => lev = LOGSTMT_MOD,

        T_SelectStmt => {
            if !(*(parsetree as *mut SelectStmt)).intoClause.is_null() {
                lev = LOGSTMT_DDL; /* SELECT INTO */
            } else {
                lev = LOGSTMT_ALL;
            }
        }

        T_PLAssignStmt => lev = LOGSTMT_ALL,

        /* utility statements --- same whether raw or cooked */
        T_TransactionStmt => lev = LOGSTMT_ALL,

        T_DeclareCursorStmt => lev = LOGSTMT_ALL,

        T_ClosePortalStmt => lev = LOGSTMT_ALL,

        T_FetchStmt => lev = LOGSTMT_ALL,

        T_CreateSchemaStmt => lev = LOGSTMT_DDL,

        T_CreateStmt | T_CreateForeignTableStmt => lev = LOGSTMT_DDL,

        T_CreateTableSpaceStmt | T_DropTableSpaceStmt | T_AlterTableSpaceOptionsStmt => {
            lev = LOGSTMT_DDL
        }

        T_CreateExtensionStmt | T_AlterExtensionStmt | T_AlterExtensionContentsStmt => {
            lev = LOGSTMT_DDL
        }

        T_CreateFdwStmt
        | T_AlterFdwStmt
        | T_CreateForeignServerStmt
        | T_AlterForeignServerStmt
        | T_CreateUserMappingStmt
        | T_AlterUserMappingStmt
        | T_DropUserMappingStmt
        | T_ImportForeignSchemaStmt => lev = LOGSTMT_DDL,

        T_DropStmt => lev = LOGSTMT_DDL,

        T_TruncateStmt => lev = LOGSTMT_MOD,

        T_CommentStmt => lev = LOGSTMT_DDL,

        T_SecLabelStmt => lev = LOGSTMT_DDL,

        T_CopyStmt => {
            if (*(parsetree as *mut CopyStmt)).is_from {
                lev = LOGSTMT_MOD;
            } else {
                lev = LOGSTMT_ALL;
            }
        }

        T_PrepareStmt => {
            let stmt: *mut PrepareStmt = parsetree as *mut PrepareStmt;

            /* Look through a PREPARE to the contained stmt */
            lev = GetCommandLogLevel((*stmt).query);
        }

        T_ExecuteStmt => {
            let stmt: *mut ExecuteStmt = parsetree as *mut ExecuteStmt;
            let ps: *mut PreparedStatement;

            /* Look through an EXECUTE to the referenced stmt */
            ps = FetchPreparedStatement((*stmt).name, false);
            if !ps.is_null() && !(*(*ps).plansource).raw_parse_tree.is_null() {
                lev = GetCommandLogLevel((*(*(*ps).plansource).raw_parse_tree).stmt);
            } else {
                lev = LOGSTMT_ALL;
            }
        }

        T_DeallocateStmt => lev = LOGSTMT_ALL,

        T_RenameStmt => lev = LOGSTMT_DDL,

        T_AlterObjectDependsStmt => lev = LOGSTMT_DDL,

        T_AlterObjectSchemaStmt => lev = LOGSTMT_DDL,

        T_AlterOwnerStmt => lev = LOGSTMT_DDL,

        T_AlterOperatorStmt => lev = LOGSTMT_DDL,

        T_AlterTypeStmt => lev = LOGSTMT_DDL,

        T_AlterTableMoveAllStmt | T_AlterTableStmt => lev = LOGSTMT_DDL,

        T_AlterDomainStmt => lev = LOGSTMT_DDL,

        T_GrantStmt => lev = LOGSTMT_DDL,

        T_GrantRoleStmt => lev = LOGSTMT_DDL,

        T_AlterDefaultPrivilegesStmt => lev = LOGSTMT_DDL,

        T_DefineStmt => lev = LOGSTMT_DDL,

        T_CompositeTypeStmt => lev = LOGSTMT_DDL,

        T_CreateEnumStmt => lev = LOGSTMT_DDL,

        T_CreateRangeStmt => lev = LOGSTMT_DDL,

        T_AlterEnumStmt => lev = LOGSTMT_DDL,

        T_ViewStmt => lev = LOGSTMT_DDL,

        T_CreateFunctionStmt => lev = LOGSTMT_DDL,

        T_AlterFunctionStmt => lev = LOGSTMT_DDL,

        T_IndexStmt => lev = LOGSTMT_DDL,

        T_RuleStmt => lev = LOGSTMT_DDL,

        T_CreateSeqStmt => lev = LOGSTMT_DDL,

        T_AlterSeqStmt => lev = LOGSTMT_DDL,

        T_DoStmt => lev = LOGSTMT_ALL,

        T_CreatedbStmt => lev = LOGSTMT_DDL,

        T_AlterDatabaseStmt | T_AlterDatabaseRefreshCollStmt | T_AlterDatabaseSetStmt => {
            lev = LOGSTMT_DDL
        }

        T_DropdbStmt => lev = LOGSTMT_DDL,

        T_NotifyStmt => lev = LOGSTMT_ALL,

        T_ListenStmt => lev = LOGSTMT_ALL,

        T_UnlistenStmt => lev = LOGSTMT_ALL,

        T_LoadStmt => lev = LOGSTMT_ALL,

        T_CallStmt => lev = LOGSTMT_ALL,

        T_RepackStmt => lev = LOGSTMT_DDL,

        T_VacuumStmt => lev = LOGSTMT_ALL,

        T_ExplainStmt => {
            let stmt: *mut ExplainStmt = parsetree as *mut ExplainStmt;
            let mut analyze: bool = false;
            let mut lc: *mut ListCell;

            /* Look through an EXPLAIN ANALYZE to the contained stmt */
            foreach!(lc, (*stmt).options, {
                let opt: *mut DefElem = *lfirst(lc) as *mut DefElem;

                if strcmp((*opt).defname, c"analyze".as_ptr()) == 0 {
                    analyze = defGetBoolean(opt);
                }
                /* don't "break", as explain.c will use the last value */
            });
            if analyze {
                return GetCommandLogLevel((*stmt).query);
            }

            /* Plain EXPLAIN isn't so interesting */
            lev = LOGSTMT_ALL;
        }

        T_CreateTableAsStmt => lev = LOGSTMT_DDL,

        T_RefreshMatViewStmt => lev = LOGSTMT_DDL,

        T_AlterSystemStmt => lev = LOGSTMT_DDL,

        T_VariableSetStmt => lev = LOGSTMT_ALL,

        T_VariableShowStmt => lev = LOGSTMT_ALL,

        T_DiscardStmt => lev = LOGSTMT_ALL,

        T_CreateTrigStmt => lev = LOGSTMT_DDL,

        T_CreateEventTrigStmt => lev = LOGSTMT_DDL,

        T_AlterEventTrigStmt => lev = LOGSTMT_DDL,

        T_CreatePLangStmt => lev = LOGSTMT_DDL,

        T_CreateDomainStmt => lev = LOGSTMT_DDL,

        T_CreateRoleStmt => lev = LOGSTMT_DDL,

        T_AlterRoleStmt => lev = LOGSTMT_DDL,

        T_AlterRoleSetStmt => lev = LOGSTMT_DDL,

        T_DropRoleStmt => lev = LOGSTMT_DDL,

        T_DropOwnedStmt => lev = LOGSTMT_DDL,

        T_ReassignOwnedStmt => lev = LOGSTMT_DDL,

        T_LockStmt => lev = LOGSTMT_ALL,

        T_ConstraintsSetStmt => lev = LOGSTMT_ALL,

        T_CheckPointStmt => lev = LOGSTMT_ALL,

        T_ReindexStmt => lev = LOGSTMT_ALL, /* should this be DDL? */

        T_CreateConversionStmt => lev = LOGSTMT_DDL,

        T_CreateCastStmt => lev = LOGSTMT_DDL,

        T_CreateOpClassStmt => lev = LOGSTMT_DDL,

        T_CreateOpFamilyStmt => lev = LOGSTMT_DDL,

        T_CreateTransformStmt => lev = LOGSTMT_DDL,

        T_AlterOpFamilyStmt => lev = LOGSTMT_DDL,

        T_CreatePolicyStmt => lev = LOGSTMT_DDL,

        T_AlterPolicyStmt => lev = LOGSTMT_DDL,

        T_AlterTSDictionaryStmt => lev = LOGSTMT_DDL,

        T_AlterTSConfigurationStmt => lev = LOGSTMT_DDL,

        T_CreateAmStmt => lev = LOGSTMT_DDL,

        T_CreatePublicationStmt => lev = LOGSTMT_DDL,

        T_AlterPublicationStmt => lev = LOGSTMT_DDL,

        T_CreateSubscriptionStmt => lev = LOGSTMT_DDL,

        T_AlterSubscriptionStmt => lev = LOGSTMT_DDL,

        T_DropSubscriptionStmt => lev = LOGSTMT_DDL,

        T_CreateStatsStmt => lev = LOGSTMT_DDL,

        T_AlterStatsStmt => lev = LOGSTMT_DDL,

        T_AlterCollationStmt => lev = LOGSTMT_DDL,

        T_WaitStmt => lev = LOGSTMT_ALL,

        /* already-planned queries */
        T_PlannedStmt => {
            let stmt: *mut PlannedStmt = parsetree as *mut PlannedStmt;

            match (*stmt).commandType {
                CMD_SELECT => lev = LOGSTMT_ALL,

                CMD_UPDATE | CMD_INSERT | CMD_DELETE | CMD_MERGE => lev = LOGSTMT_MOD,

                CMD_UTILITY => lev = GetCommandLogLevel((*stmt).utilityStmt),

                _ => {
                    elog!(
                        WARNING,
                        "unrecognized commandType: %d",
                        (*stmt).commandType as c_int
                    );
                    lev = LOGSTMT_ALL;
                }
            }
        }

        /* parsed-and-rewritten-but-not-planned queries */
        T_Query => {
            let stmt: *mut Query = parsetree as *mut Query;

            match (*stmt).commandType {
                CMD_SELECT => lev = LOGSTMT_ALL,

                CMD_UPDATE | CMD_INSERT | CMD_DELETE | CMD_MERGE => lev = LOGSTMT_MOD,

                CMD_UTILITY => lev = GetCommandLogLevel((*stmt).utilityStmt),

                _ => {
                    elog!(
                        WARNING,
                        "unrecognized commandType: %d",
                        (*stmt).commandType as c_int
                    );
                    lev = LOGSTMT_ALL;
                }
            }
        }

        _ => {
            elog!(
                WARNING,
                "unrecognized node type: %d",
                nodeTag(parsetree) as c_int
            );
            lev = LOGSTMT_ALL;
        }
    }

    lev
}
