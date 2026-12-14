/*-------------------------------------------------------------------------
 *
 * portalcmds.rs
 *	  Utility commands affecting portals (that is, SQL cursor commands)
 *
 * Note: see also tcop/pquery.c, which implements portal operations for
 * the FE/BE protocol.  This module uses pquery.c for some operations.
 * And both modules depend on utils/mmgr/portalmem.c, which controls
 * storage management for portals (but doesn't run any queries in them).
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/portalcmds.rs
 *
 * Ported from portalcmds.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_char;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(PerformCursorOpen(_, _, _, _));
pg_check_decl!(PerformPortalFetch(_, _, _));
pg_check_decl!(PerformPortalClose(_));
pg_check_decl!(PortalCleanup(_));
pg_check_decl!(PersistHoldablePortal(_));

/*
 * PerformCursorOpen
 *		Execute SQL DECLARE CURSOR command.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PerformCursorOpen(
    pstate: *mut ParseState,
    cstmt: *mut DeclareCursorStmt,
    mut params: ParamListInfo,
    isTopLevel: bool,
) {
    pg_func!(PerformCursorOpen);

    let mut query: *mut Query = castNode::<Query, Node>(T_Query, (*cstmt).query);
    let mut jstate: *mut JumbleState = null_mut();
    let rewritten: *mut List;
    let mut plan: *mut PlannedStmt;
    let portal: Portal;
    let oldContext: MemoryContext;
    let queryString: *mut c_char;

    /*
     * Disallow empty-string cursor name (conflicts with protocol-level
     * unnamed portal).
     */
    if (*cstmt).portalname.is_null() || *(*cstmt).portalname.offset(0) == b'\0' as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_CURSOR_NAME),
            errmsg!("invalid cursor name: must not be empty")
        );
    }

    /*
     * If this is a non-holdable cursor, we require that this statement has
     * been executed inside a transaction block (or else, it would have no
     * user-visible effect).
     */
    if (*cstmt).options & CURSOR_OPT_HOLD == 0 {
        RequireTransactionBlock(isTopLevel, c"DECLARE CURSOR".as_ptr());
    } else if InSecurityRestrictedOperation() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("cannot create a cursor WITH HOLD within security-restricted operation")
        );
    }

    /* Query contained by DeclareCursor needs to be jumbled if requested */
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
    rewritten = QueryRewrite(query);

    /* SELECT should never rewrite to more or less than one query */
    if list_length(rewritten) != 1 {
        elog!(ERROR, "non-SELECT statement in DECLARE CURSOR");
    }

    query = linitial_node::<Query>(T_Query, rewritten);

    if (*query).commandType != CMD_SELECT {
        elog!(ERROR, "non-SELECT statement in DECLARE CURSOR");
    }

    /* Plan the query, applying the specified options */
    plan = pg_plan_query(
        query,
        (*pstate).p_sourcetext,
        (*cstmt).options,
        params,
        null_mut(),
    );

    /*
     * Create a portal and copy the plan and query string into its memory.
     */
    portal = CreatePortal((*cstmt).portalname, false, false);

    oldContext = MemoryContextSwitchTo((*portal).portalContext);

    plan = copyObject(plan);

    queryString = pstrdup((*pstate).p_sourcetext);

    PortalDefineQuery(
        portal,
        null_mut(),
        queryString,
        CMDTAG_SELECT, /* cursor's query is always a SELECT */
        list_make1(plan),
        null_mut(),
    );

    /*----------
     * Also copy the outer portal's parameter list into the inner portal's
     * memory context.  We want to pass down the parameter values in case we
     * had a command like
     *		DECLARE c CURSOR FOR SELECT ... WHERE foo = $1
     * This will have been parsed using the outer parameter set and the
     * parameter value needs to be preserved for use when the cursor is
     * executed.
     *----------
     */
    params = copyParamList(params);

    MemoryContextSwitchTo(oldContext);

    /*
     * Set up options for portal.
     *
     * If the user didn't specify a SCROLL type, allow or disallow scrolling
     * based on whether it would require any additional runtime overhead to do
     * so.  Also, we disallow scrolling for FOR UPDATE cursors.
     */
    (*portal).cursorOptions = (*cstmt).options;
    if (*portal).cursorOptions & (CURSOR_OPT_SCROLL | CURSOR_OPT_NO_SCROLL) == 0 {
        if (*plan).rowMarks == NIL && ExecSupportsBackwardScan((*plan).planTree) {
            (*portal).cursorOptions |= CURSOR_OPT_SCROLL;
        } else {
            (*portal).cursorOptions |= CURSOR_OPT_NO_SCROLL;
        }
    }

    /*
     * Start execution, inserting parameters if any.
     */
    PortalStart(portal, params, 0, GetActiveSnapshot());

    Assert!((*portal).strategy == PORTAL_ONE_SELECT);

    /*
     * We're done; the query won't actually be run until PerformPortalFetch is
     * called.
     */
}

/*
 * PerformPortalFetch
 *		Execute SQL FETCH or MOVE command.
 *
 *	stmt: parsetree node for command
 *	dest: where to send results
 *	qc: where to store a command completion status data.
 *
 * qc may be NULL if caller doesn't want status data.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PerformPortalFetch(
    stmt: *mut FetchStmt,
    mut dest: *mut DestReceiver,
    qc: *mut QueryCompletion,
) {
    pg_func!(PerformPortalFetch);

    let portal: Portal;
    let nprocessed: uint64;

    /*
     * Disallow empty-string cursor name (conflicts with protocol-level
     * unnamed portal).
     */
    if (*stmt).portalname.is_null() || *(*stmt).portalname.offset(0) == b'\0' as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_CURSOR_NAME),
            errmsg!("invalid cursor name: must not be empty")
        );
    }

    /* get the portal from the portal name */
    portal = GetPortalByName((*stmt).portalname);
    if !PortalIsValid(portal) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_CURSOR),
            errmsg!("cursor \"%s\" does not exist", (*stmt).portalname)
        );
        /* return; keep compiler happy */
    }

    /* Adjust dest if needed.  MOVE wants destination DestNone */
    if (*stmt).ismove {
        dest = None_Receiver;
    }

    /* Do it */
    nprocessed = PortalRunFetch(portal, (*stmt).direction, (*stmt).howMany, dest);

    /* Return command status if wanted */
    if !qc.is_null() {
        SetQueryCompletion(
            qc,
            if (*stmt).ismove {
                CMDTAG_MOVE
            } else {
                CMDTAG_FETCH
            },
            nprocessed,
        );
    }
}

/*
 * PerformPortalClose
 *		Close a cursor.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PerformPortalClose(name: *const c_char) {
    pg_func!(PerformPortalClose);

    let portal: Portal;

    /* NULL means CLOSE ALL */
    if name.is_null() {
        PortalHashTableDeleteAll();
        return;
    }

    /*
     * Disallow empty-string cursor name (conflicts with protocol-level
     * unnamed portal).
     */
    if *name.offset(0) == b'\0' as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_CURSOR_NAME),
            errmsg!("invalid cursor name: must not be empty")
        );
    }

    /*
     * get the portal from the portal name
     */
    portal = GetPortalByName(name);
    if !PortalIsValid(portal) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_CURSOR),
            errmsg!("cursor \"%s\" does not exist", name)
        );
        /* return; keep compiler happy */
    }

    /*
     * Note: PortalCleanup is called as a side-effect, if not already done.
     */
    PortalDrop(portal, false);
}

/*
 * PortalCleanup
 *
 * Clean up a portal when it's dropped.  This is the standard cleanup hook
 * for portals.
 *
 * Note: if portal->status is PORTAL_FAILED, we are probably being called
 * during error abort, and must be careful to avoid doing anything that
 * is likely to fail again.
 */
/* its address is compared: a section of its own (port/RULES.md, section 3) */
#[allow(unpredictable_function_pointer_comparisons)]
#[unsafe(no_mangle)]
#[unsafe(link_section = pg_sys::fn_address_section!("portcln"))]
pub unsafe extern "C" fn PortalCleanup(portal: Portal) {
    let queryDesc: *mut QueryDesc;

    /*
     * sanity checks
     */
    Assert!(PortalIsValid(portal));
    Assert!((*portal).cleanup == Some(PortalCleanup as unsafe extern "C" fn(Portal)));

    /*
     * Shut down executor, if still running.  We skip this during error abort,
     * since other mechanisms will take care of releasing executor resources,
     * and we can't be sure that ExecutorEnd itself wouldn't fail.
     */
    queryDesc = (*portal).queryDesc;
    if !queryDesc.is_null() {
        /*
         * Reset the queryDesc before anything else.  This prevents us from
         * trying to shut down the executor twice, in case of an error below.
         * The transaction abort mechanisms will take care of resource cleanup
         * in such a case.
         */
        (*portal).queryDesc = null_mut();

        if (*portal).status != PORTAL_FAILED {
            let saveResourceOwner: ResourceOwner;

            /* We must make the portal's resource owner current */
            saveResourceOwner = CurrentResourceOwner;
            if !(*portal).resowner.is_null() {
                CurrentResourceOwner = (*portal).resowner;
            }

            ExecutorFinish(queryDesc);
            ExecutorEnd(queryDesc);
            FreeQueryDesc(queryDesc);

            CurrentResourceOwner = saveResourceOwner;
        }
    }
}

/*
 * PersistHoldablePortal
 *
 * Prepare the specified Portal for access outside of the current
 * transaction. When this function returns, all future accesses to the
 * portal must be done via the Tuplestore (not by invoking the
 * executor).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PersistHoldablePortal(portal: Portal) {
    pg_func!(PersistHoldablePortal);

    let queryDesc: *mut QueryDesc = (*portal).queryDesc;
    let saveActivePortal: Portal;
    let saveResourceOwner: ResourceOwner;
    let savePortalContext: MemoryContext;
    let oldcxt: MemoryContext;

    /*
     * If we're preserving a holdable portal, we had better be inside the
     * transaction that originally created it.
     */
    Assert!((*portal).createSubid != InvalidSubTransactionId);
    Assert!(!queryDesc.is_null());

    /*
     * Caller must have created the tuplestore already ... but not a snapshot.
     */
    Assert!(!(*portal).holdContext.is_null());
    Assert!(!(*portal).holdStore.is_null());
    Assert!((*portal).holdSnapshot.is_null());

    /*
     * Before closing down the executor, we must copy the tupdesc into
     * long-term memory, since it was created in executor memory.
     */
    oldcxt = MemoryContextSwitchTo((*portal).holdContext);

    (*portal).tupDesc = CreateTupleDescCopy((*portal).tupDesc);

    MemoryContextSwitchTo(oldcxt);

    /*
     * Check for improper portal use, and mark portal active.
     */
    MarkPortalActive(portal);

    /*
     * Set up global portal context pointers.
     */
    saveActivePortal = ActivePortal;
    saveResourceOwner = CurrentResourceOwner;
    savePortalContext = PortalContext;
    let mut pg_try = PG_TRY(|| {
        let mut direction: ScanDirection = ForwardScanDirection;

        ActivePortal = portal;
        if !(*portal).resowner.is_null() {
            CurrentResourceOwner = (*portal).resowner;
        }
        PortalContext = (*portal).portalContext;

        MemoryContextSwitchTo(PortalContext);

        PushActiveSnapshot((*queryDesc).snapshot);

        /*
         * If the portal is marked scrollable, we need to store the entire
         * result set in the tuplestore, so that subsequent backward FETCHs
         * can be processed.  Otherwise, store only the not-yet-fetched rows.
         * (The latter is not only more efficient, but avoids semantic
         * problems if the query's output isn't stable.)
         *
         * In the no-scroll case, tuple indexes in the tuplestore will not
         * match the cursor's nominal position (portalPos).  Currently this
         * causes no difficulty because we only navigate in the tuplestore by
         * relative position, except for the tuplestore_skiptuples call below
         * and the tuplestore_rescan call in DoPortalRewind, both of which are
         * disabled for no-scroll cursors.  But someday we might need to track
         * the offset between the holdStore and the cursor's nominal position
         * explicitly.
         */
        if (*portal).cursorOptions & CURSOR_OPT_SCROLL != 0 {
            ExecutorRewind(queryDesc);
        } else {
            /*
             * If we already reached end-of-query, set the direction to
             * NoMovement to avoid trying to fetch any tuples.  (This check
             * exists because not all plan node types are robust about being
             * called again if they've already returned NULL once.)  We'll
             * still set up an empty tuplestore, though, to keep this from
             * being a special case later.
             */
            if (*portal).atEnd {
                direction = NoMovementScanDirection;
            }
        }

        /*
         * Change the destination to output to the tuplestore.  Note we tell
         * the tuplestore receiver to detoast all data passed through it; this
         * makes it safe to not keep a snapshot associated with the data.
         */
        (*queryDesc).dest = CreateDestReceiver(DestTuplestore);
        SetTuplestoreDestReceiverParams(
            (*queryDesc).dest,
            (*portal).holdStore,
            (*portal).holdContext,
            true,
            null_mut(),
            null_mut(),
        );

        /* Fetch the result set into the tuplestore */
        ExecutorRun(queryDesc, direction, 0);

        (*(*queryDesc).dest).rDestroy.unwrap_unchecked()((*queryDesc).dest);
        (*queryDesc).dest = null_mut();

        /*
         * Now shut down the inner executor.
         */
        (*portal).queryDesc = null_mut(); /* prevent double shutdown */
        ExecutorFinish(queryDesc);
        ExecutorEnd(queryDesc);
        FreeQueryDesc(queryDesc);

        /*
         * Set the position in the result set.
         */
        MemoryContextSwitchTo((*portal).holdContext);

        if (*portal).atEnd {
            /*
             * Just force the tuplestore forward to its end.  The size of the
             * skip request here is arbitrary.
             */
            while tuplestore_skiptuples((*portal).holdStore, 1000000, true) { /* continue */ }
        } else {
            tuplestore_rescan((*portal).holdStore);

            /*
             * In the no-scroll case, the start of the tuplestore is exactly
             * where we want to be, so no repositioning is wanted.
             */
            if (*portal).cursorOptions & CURSOR_OPT_SCROLL != 0 {
                if !tuplestore_skiptuples((*portal).holdStore, (*portal).portalPos as int64, true) {
                    elog!(ERROR, "unexpected end of tuple stream");
                }
            }
        }
    });
    if PG_CATCH(&mut pg_try) {
        /* Uncaught error while executing portal: mark it dead */
        MarkPortalFailed(portal);

        /* Restore global vars and propagate error */
        ActivePortal = saveActivePortal;
        CurrentResourceOwner = saveResourceOwner;
        PortalContext = savePortalContext;

        PG_RE_THROW();
    }
    PG_END_TRY(pg_try);

    MemoryContextSwitchTo(oldcxt);

    /* Mark portal not active */
    (*portal).status = PORTAL_READY;

    ActivePortal = saveActivePortal;
    CurrentResourceOwner = saveResourceOwner;
    PortalContext = savePortalContext;

    PopActiveSnapshot();

    /*
     * We can now release any subsidiary memory of the portal's context; we'll
     * never use it again.  The executor already dropped its context, but this
     * will clean up anything that glommed onto the portal's context via
     * PortalContext.
     */
    MemoryContextDeleteChildren((*portal).portalContext);
}
