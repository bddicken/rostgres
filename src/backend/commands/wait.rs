/*-------------------------------------------------------------------------
 *
 * wait.rs
 *	  Implements WAIT, which allows waiting for events such as
 *	  time passing or LSN having been replayed, flushed, or written.
 *
 * Portions Copyright (c) 2025-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/commands/wait.rs
 *
 * Ported from wait.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::mem::MaybeUninit;
use core::ptr::null;

use pg_sys::libc::strcmp;
use pg_sys::*;

pg_check_decl!(ExecWaitStmt(_, _, _, _));
pg_check_decl!(WaitStmtResultDesc(_));

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecWaitStmt(
    pstate: *mut ParseState,
    stmt: *mut WaitStmt,
    isTopLevel: bool,
    dest: *mut DestReceiver,
) {
    pg_func!(ExecWaitStmt);

    let lsn: XLogRecPtr;
    let mut timeout: c_int = 0;
    let waitLSNResult: WaitLSNResult;
    let mut lsnType: WaitLSNType = WAIT_LSN_TYPE_STANDBY_REPLAY; /* default */
    /* "throw" is a reserved word in Rust */
    let mut throw_: bool = true;
    let tupdesc: TupleDesc;
    let tstate: *mut TupOutputState;
    let mut result: *const c_char = c"<unset>".as_ptr();
    let mut timeout_specified: bool = false;
    let mut no_throw_specified: bool = false;
    let mut mode_specified: bool = false;

    /*
     * WAIT must not be run as a non-top-level statement (e.g., inside a
     * function, procedure, or DO block). Forbid this case upfront.
     */
    if !isTopLevel {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "%s can only be executed as a top-level statement",
                c"WAIT".as_ptr()
            ),
            errdetail!("WAIT cannot be used within a function, procedure, or DO block.")
        );
    }

    /* Parse and validate the mandatory LSN */
    lsn = DatumGetLSN(DirectFunctionCall1(
        pg_lsn_in,
        CStringGetDatum((*stmt).lsn_literal),
    ));

    foreach_node!(DefElem, T_DefElem, defel, defel__state, (*stmt).options, {
        if strcmp((*defel).defname, c"mode".as_ptr()) == 0 {
            let mode_str: *mut c_char;

            if mode_specified {
                errorConflictingDefElem(defel, pstate);
            }
            mode_specified = true;

            mode_str = defGetString(defel);

            if pg_strcasecmp(mode_str, c"standby_replay".as_ptr()) == 0 {
                lsnType = WAIT_LSN_TYPE_STANDBY_REPLAY;
            } else if pg_strcasecmp(mode_str, c"standby_write".as_ptr()) == 0 {
                lsnType = WAIT_LSN_TYPE_STANDBY_WRITE;
            } else if pg_strcasecmp(mode_str, c"standby_flush".as_ptr()) == 0 {
                lsnType = WAIT_LSN_TYPE_STANDBY_FLUSH;
            } else if pg_strcasecmp(mode_str, c"primary_flush".as_ptr()) == 0 {
                lsnType = WAIT_LSN_TYPE_PRIMARY_FLUSH;
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "unrecognized value for %s option \"%s\": \"%s\"",
                        c"WAIT".as_ptr(),
                        (*defel).defname,
                        mode_str
                    ),
                    parser_errposition(pstate, (*defel).location)
                );
            }
        } else if strcmp((*defel).defname, c"timeout".as_ptr()) == 0 {
            let timeout_str: *mut c_char;
            /* uninitialized in the C; parse_int sets it */
            let mut hintmsg: *const c_char = null();

            if timeout_specified {
                errorConflictingDefElem(defel, pstate);
            }
            timeout_specified = true;

            timeout_str = defGetString(defel);

            /* GUC_UNIT_MS is an int, the flags parameter's type */
            if !parse_int(
                timeout_str,
                &raw mut timeout,
                GUC_UNIT_MS as c_int,
                &raw mut hintmsg,
            ) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("invalid timeout value: \"%s\"", timeout_str),
                    if !hintmsg.is_null() {
                        errhint!("%s", gettext(hintmsg))
                    } else {
                        0
                    },
                    parser_errposition(pstate, (*defel).location)
                );
            }

            if timeout < 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("timeout cannot be negative"),
                    parser_errposition(pstate, (*defel).location)
                );
            }
        } else if strcmp((*defel).defname, c"no_throw".as_ptr()) == 0 {
            if no_throw_specified {
                errorConflictingDefElem(defel, pstate);
            }

            no_throw_specified = true;

            throw_ = !defGetBoolean(defel);
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("option \"%s\" not recognized", (*defel).defname),
                parser_errposition(pstate, (*defel).location)
            );
        }
    });

    /*
     * We are going to wait for the LSN.  We should first care that we don't
     * hold a snapshot and correspondingly our MyProc->xmin is invalid.
     * Otherwise, our snapshot could prevent the replay of WAL records
     * implying a kind of self-deadlock.  This is the reason why WAIT is a
     * command, not a procedure or function.
     *
     * Non-top-level contexts are rejected above, but be defensive and pop any
     * active snapshot if one is present.  PortalRunUtility() can tolerate
     * utility commands that remove the active snapshot.
     */
    if ActiveSnapshotSet() {
        PopActiveSnapshot();
    }

    /*
     * At second, invalidate a catalog snapshot if any.  And we should be done
     * with the preparation.
     */
    InvalidateCatalogSnapshot();

    /* Give up if there is still an active or registered snapshot. */
    if HaveRegisteredOrActiveSnapshot() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("WAIT cannot be executed while the current transaction holds a snapshot"),
            if IsolationUsesXactSnapshot() {
                errdetail!(
                    "This transaction runs at an isolation level higher than READ COMMITTED, so it holds a snapshot from its first query until it ends."
                )
            } else {
                0
            }
        );
    }

    /*
     * As the result we should hold no snapshot, and correspondingly our xmin
     * should be unset.
     */
    Assert!((*MyProc).xmin == InvalidTransactionId);

    /*
     * Validate that the requested mode matches the current server state.
     * Primary modes can only be used on a primary.
     */
    if lsnType == WAIT_LSN_TYPE_PRIMARY_FLUSH {
        if RecoveryInProgress() {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!("recovery is in progress"),
                errhint!(
                    "Waiting for primary_flush can only be done on a primary server. Use standby_flush mode on a standby server."
                )
            );
        }
    }

    /*
     * Conservatively reject an unsatisfied standby LSN wait while this
     * backend holds a granted heavyweight lock.  Recovery may need one of
     * those locks, directly or through another backend, before replay can
     * advance far enough to satisfy our wait.  This can create a cycle: we
     * wait for recovery, while recovery waits for us to release the lock.
     *
     * However, we do not register our dependency on WAL progress as a lock
     * wait, so the deadlock detector cannot see the complete cycle. With
     * unlimited recovery-conflict delays and no other timeout or
     * cancellation, the cycle can persist indefinitely.
     *
     * Write and flush waits can also depend on startup.  Without an active
     * receiver, their replay floor can be their only source of progress, so
     * holding a lock needed by replay can create the same cycle.
     *
     * Streaming can initially provide independent progress, but reception can
     * stop before the target is reached.  Restarting reception requires
     * startup, and stalled replay prevents further advancement of
     * restartpoints used to recycle old WAL, so continued reception can
     * exhaust available space.  An active receiver at the start of the wait
     * therefore does not guarantee that the wait can finish while replay
     * remains blocked.
     *
     * Apply the restriction to all standby modes, including some write and
     * flush waits that an active receiver could satisfy while locks remain
     * held.  Requests whose target is observed as already reached are exempt
     * from this restriction.
     */
    if (lsnType == WAIT_LSN_TYPE_STANDBY_REPLAY
        || lsnType == WAIT_LSN_TYPE_STANDBY_WRITE
        || lsnType == WAIT_LSN_TYPE_STANDBY_FLUSH)
        && RecoveryInProgress()
        && lsn > GetCurrentLSNForWaitType(lsnType)
    {
        let mut locktag = MaybeUninit::<LOCKTAG>::uninit();

        if GetAnyGrantedHeavyweightLock(locktag.as_mut_ptr()) {
            let mut locktagbuf = MaybeUninit::<StringInfoData>::uninit();

            initStringInfo(locktagbuf.as_mut_ptr());
            DescribeLockTag(locktagbuf.as_mut_ptr(), locktag.as_ptr());

            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!("cannot wait for a standby LSN while holding locks"),
                errdetail!(
                    "This session holds a lock on %s, which could make recovery wait for this session while this session waits for recovery.",
                    (*locktagbuf.as_ptr()).data
                ),
                errhint!("Release the locks, or execute WAIT before acquiring them.")
            );
        }
    }

    /* Now wait for the LSN */
    waitLSNResult = WaitForLSN(lsnType, lsn, timeout);

    /*
     * Process the result of WaitForLSN().  Throw appropriate error if needed.
     */
    match waitLSNResult {
        WAIT_LSN_RESULT_SUCCESS => {
            /* Nothing to do on success */
            result = c"success".as_ptr();
        }

        WAIT_LSN_RESULT_TIMEOUT => {
            if throw_ {
                let currentLSN: XLogRecPtr = GetCurrentLSNForWaitType(lsnType);

                match lsnType {
                    WAIT_LSN_TYPE_STANDBY_REPLAY => {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_QUERY_CANCELED),
                            errmsg!(
                                "timed out while waiting for target LSN %X/%08X to be replayed; current standby_replay LSN %X/%08X",
                                /* LSN_FORMAT_ARGS(lsn) */
                                (lsn >> 32) as uint32,
                                lsn as uint32,
                                /* LSN_FORMAT_ARGS(currentLSN) */
                                (currentLSN >> 32) as uint32,
                                currentLSN as uint32
                            )
                        );
                    }

                    WAIT_LSN_TYPE_STANDBY_WRITE => {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_QUERY_CANCELED),
                            errmsg!(
                                "timed out while waiting for target LSN %X/%08X to be written; current standby_write LSN %X/%08X",
                                /* LSN_FORMAT_ARGS(lsn) */
                                (lsn >> 32) as uint32,
                                lsn as uint32,
                                /* LSN_FORMAT_ARGS(currentLSN) */
                                (currentLSN >> 32) as uint32,
                                currentLSN as uint32
                            )
                        );
                    }

                    WAIT_LSN_TYPE_STANDBY_FLUSH => {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_QUERY_CANCELED),
                            errmsg!(
                                "timed out while waiting for target LSN %X/%08X to be flushed; current standby_flush LSN %X/%08X",
                                /* LSN_FORMAT_ARGS(lsn) */
                                (lsn >> 32) as uint32,
                                lsn as uint32,
                                /* LSN_FORMAT_ARGS(currentLSN) */
                                (currentLSN >> 32) as uint32,
                                currentLSN as uint32
                            )
                        );
                    }

                    WAIT_LSN_TYPE_PRIMARY_FLUSH => {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_QUERY_CANCELED),
                            errmsg!(
                                "timed out while waiting for target LSN %X/%08X to be flushed; current primary_flush LSN %X/%08X",
                                /* LSN_FORMAT_ARGS(lsn) */
                                (lsn >> 32) as uint32,
                                lsn as uint32,
                                /* LSN_FORMAT_ARGS(currentLSN) */
                                (currentLSN >> 32) as uint32,
                                currentLSN as uint32
                            )
                        );
                    }

                    _ => {
                        elog!(ERROR, "unexpected wait LSN type %d", lsnType as c_int);
                    }
                }
            } else {
                result = c"timeout".as_ptr();
            }
        }

        WAIT_LSN_RESULT_NOT_IN_RECOVERY => {
            if throw_ {
                if PromoteIsTriggered() {
                    let currentLSN: XLogRecPtr = GetCurrentLSNForWaitType(lsnType);

                    match lsnType {
                        WAIT_LSN_TYPE_STANDBY_REPLAY => {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                                errmsg!("recovery is not in progress"),
                                errdetail!(
                                    "Recovery ended before target LSN %X/%08X was replayed; last standby_replay LSN %X/%08X.",
                                    /* LSN_FORMAT_ARGS(lsn) */
                                    (lsn >> 32) as uint32,
                                    lsn as uint32,
                                    /* LSN_FORMAT_ARGS(currentLSN) */
                                    (currentLSN >> 32) as uint32,
                                    currentLSN as uint32
                                )
                            );
                        }

                        WAIT_LSN_TYPE_STANDBY_WRITE => {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                                errmsg!("recovery is not in progress"),
                                errdetail!(
                                    "Recovery ended before target LSN %X/%08X was written; last standby_write LSN %X/%08X.",
                                    /* LSN_FORMAT_ARGS(lsn) */
                                    (lsn >> 32) as uint32,
                                    lsn as uint32,
                                    /* LSN_FORMAT_ARGS(currentLSN) */
                                    (currentLSN >> 32) as uint32,
                                    currentLSN as uint32
                                )
                            );
                        }

                        WAIT_LSN_TYPE_STANDBY_FLUSH => {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                                errmsg!("recovery is not in progress"),
                                errdetail!(
                                    "Recovery ended before target LSN %X/%08X was flushed; last standby_flush LSN %X/%08X.",
                                    /* LSN_FORMAT_ARGS(lsn) */
                                    (lsn >> 32) as uint32,
                                    lsn as uint32,
                                    /* LSN_FORMAT_ARGS(currentLSN) */
                                    (currentLSN >> 32) as uint32,
                                    currentLSN as uint32
                                )
                            );
                        }

                        _ => {
                            elog!(ERROR, "unexpected wait LSN type %d", lsnType as c_int);
                        }
                    }
                } else {
                    match lsnType {
                        WAIT_LSN_TYPE_STANDBY_REPLAY => {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                                errmsg!("recovery is not in progress"),
                                errhint!(
                                    "Waiting for the %s LSN can only be executed during recovery.",
                                    c"standby_replay".as_ptr()
                                )
                            );
                        }

                        WAIT_LSN_TYPE_STANDBY_WRITE => {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                                errmsg!("recovery is not in progress"),
                                errhint!(
                                    "Waiting for the %s LSN can only be executed during recovery.",
                                    c"standby_write".as_ptr()
                                )
                            );
                        }

                        WAIT_LSN_TYPE_STANDBY_FLUSH => {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                                errmsg!("recovery is not in progress"),
                                errhint!(
                                    "Waiting for the %s LSN can only be executed during recovery.",
                                    c"standby_flush".as_ptr()
                                )
                            );
                        }

                        _ => {
                            elog!(ERROR, "unexpected wait LSN type %d", lsnType as c_int);
                        }
                    }
                }
            } else {
                result = c"not in recovery".as_ptr();
            }
        }

        _ => {}
    }

    /* need a tuple descriptor representing a single TEXT column */
    tupdesc = WaitStmtResultDesc(stmt);

    /* prepare for projection of tuples */
    tstate = begin_tup_output_tupdesc(dest, tupdesc, &raw const TTSOpsVirtual);

    /* Send it */
    do_text_output_oneline(tstate, result);

    end_tup_output(tstate);
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn WaitStmtResultDesc(stmt: *mut WaitStmt) -> TupleDesc {
    let tupdesc: TupleDesc;

    /*
     * Need a tuple descriptor representing a single TEXT column.
     *
     * We use TupleDescInitBuiltinEntry instead of TupleDescInitEntry to avoid
     * syscache access. This is important because WaitStmtResultDesc may be
     * called after snapshots have been released, and we must not re-establish
     * a catalog snapshot which could cause recovery conflicts on a standby.
     */
    tupdesc = CreateTemplateTupleDesc(1);
    TupleDescInitBuiltinEntry(
        tupdesc,
        1 as AttrNumber,
        c"status".as_ptr(),
        TEXTOID as Oid,
        -1,
        0,
    );
    TupleDescFinalize(tupdesc);
    tupdesc
}
