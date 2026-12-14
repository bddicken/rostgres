/*-------------------------------------------------------------------------
 *
 * portalmem.rs
 *	  backend portal memory management
 *
 * Portals are objects representing the execution state of a query.
 * This module provides memory management services for portals, but it
 * doesn't actually run the executor for them.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/mmgr/portalmem.rs
 *
 * Ported from portalmem.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(EnablePortalManager());
pg_check_decl!(GetPortalByName(_));
pg_check_decl!(PortalGetPrimaryStmt(_));
pg_check_decl!(CreatePortal(_, _, _));
pg_check_decl!(CreateNewPortal());
pg_check_decl!(PortalDefineQuery(_, _, _, _, _, _));
pg_check_decl!(PortalCreateHoldStore(_));
pg_check_decl!(PinPortal(_));
pg_check_decl!(UnpinPortal(_));
pg_check_decl!(MarkPortalActive(_));
pg_check_decl!(MarkPortalDone(_));
pg_check_decl!(MarkPortalFailed(_));
pg_check_decl!(PortalDrop(_, _));
pg_check_decl!(PortalHashTableDeleteAll());
pg_check_decl!(DropQueryEnvPortals(_));
pg_check_decl!(PreCommit_Portals(_));
pg_check_decl!(AtAbort_Portals());
pg_check_decl!(AtCleanup_Portals());
pg_check_decl!(PortalErrorCleanup());
pg_check_decl!(AtSubCommit_Portals(_, _, _, _));
pg_check_decl!(AtSubAbort_Portals(_, _, _, _));
pg_check_decl!(AtSubCleanup_Portals(_));
pg_check_decl!(pg_cursor(_));
pg_check_decl!(ThereAreNoReadyPortals());
pg_check_decl!(HoldPinnedPortals());
pg_check_decl!(ForgetPortalSnapshots());

/*
 * Estimate of the maximum number of open portals a user would have,
 * used in initially sizing the PortalHashTable in EnablePortalManager().
 * Since the hash table can expand, there's no need to make this overly
 * generous, and keeping it small avoids unnecessary overhead in the
 * hash_seq_search() calls executed during transaction end.
 */
const PORTALS_PER_USER: c_int = 16;

/* ----------------
 *		Global state
 * ----------------
 */

const MAX_PORTALNAME_LEN: c_int = NAMEDATALEN;

#[repr(C)]
struct PortalHashEnt {
    portalname: [c_char; MAX_PORTALNAME_LEN as usize],
    portal: Portal,
}

/* The C's layout: 64 bytes of name, then the 8-byte pointer. */
const _: () = assert!(size_of::<PortalHashEnt>() == 72);
const _: () = assert!(offset_of!(PortalHashEnt, portal) == 64);

static mut PortalHashTable: *mut HTAB = null_mut();

/*
 * PERF: the portal of the empty name (the unnamed portal of the extended
 * protocol) while it is in PortalHashTable, else NULL.  Set and cleared by
 * the only two places that add to or remove from the table, so a lookup of
 * the empty name finds in it exactly what 19.0's hash_search(HASH_FIND)
 * finds, which has no other effect.  Every Bind and Execute looks the
 * unnamed portal up, and each lookup hashes and compares the name.
 */
static mut UnnamedPortal: Portal = null_mut();

/*
 * The C's PortalHashTableLookup(NAME, PORTAL) macro.  PORTAL is assigned to,
 * so it is passed by address.
 */
unsafe fn PortalHashTableLookup(NAME: *const c_char, PORTAL: *mut Portal) {
    let hentry: *mut PortalHashEnt;

    if *NAME == 0 {
        *PORTAL = UnnamedPortal;
        return;
    }

    hentry = hash_search(
        PortalHashTable,
        NAME as *const c_void,
        HASH_FIND,
        null_mut(),
    ) as *mut PortalHashEnt;
    if !hentry.is_null() {
        *PORTAL = (*hentry).portal;
    } else {
        *PORTAL = null_mut();
    }
}

/*
 * The C's PortalHashTableInsert(PORTAL, NAME) macro.  Its only use is in
 * CreatePortal, the function its elog reports.
 */
unsafe fn PortalHashTableInsert(PORTAL: Portal, NAME: *const c_char) {
    pg_func!(CreatePortal);
    let hentry: *mut PortalHashEnt;
    let mut found: bool = false;

    hentry = hash_search(
        PortalHashTable,
        NAME as *const c_void,
        HASH_ENTER,
        &raw mut found,
    ) as *mut PortalHashEnt;
    if found {
        elog!(ERROR, "duplicate portal name");
    }
    (*hentry).portal = PORTAL;
    /* To avoid duplicate storage, make PORTAL->name point to htab entry */
    (*PORTAL).name = (&raw mut (*hentry).portalname) as *const c_char;
    if *NAME == 0 {
        UnnamedPortal = PORTAL;
    }
}

/*
 * The C's PortalHashTableDelete(PORTAL) macro.  Its only use is in
 * PortalDrop, the function its elog reports.
 */
unsafe fn PortalHashTableDelete(PORTAL: Portal) {
    pg_func!(PortalDrop);
    let hentry: *mut PortalHashEnt;

    if *(*PORTAL).name == 0 {
        UnnamedPortal = null_mut();
    }
    hentry = hash_search(
        PortalHashTable,
        (*PORTAL).name as *const c_void,
        HASH_REMOVE,
        null_mut(),
    ) as *mut PortalHashEnt;
    if hentry.is_null() {
        elog!(WARNING, "trying to delete portal name that does not exist");
    }
}

static mut TopPortalContext: MemoryContext = null_mut();

/* ----------------------------------------------------------------
 *				   public portal interface functions
 * ----------------------------------------------------------------
 */

/*
 * EnablePortalManager
 *		Enables the portal management module at backend startup.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EnablePortalManager() {
    let mut ctl = MaybeUninit::<HASHCTL>::uninit();

    Assert!(TopPortalContext.is_null());

    TopPortalContext = AllocSetContextCreate(
        TopMemoryContext,
        c"TopPortalContext",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    (*ctl.as_mut_ptr()).keysize = MAX_PORTALNAME_LEN as Size;
    (*ctl.as_mut_ptr()).entrysize = size_of::<PortalHashEnt>();

    /*
     * use PORTALS_PER_USER as a guess of how many hash table entries to
     * create, initially
     */
    PortalHashTable = hash_create(
        c"Portal hash".as_ptr(),
        PORTALS_PER_USER as int64,
        ctl.as_ptr(),
        HASH_ELEM | HASH_STRINGS,
    );
}

/*
 * GetPortalByName
 *		Returns a portal given a portal name, or NULL if name not found.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetPortalByName(name: *const c_char) -> Portal {
    let mut portal: Portal = null_mut();

    if !name.is_null() {
        PortalHashTableLookup(name, &raw mut portal);
    } else {
        portal = null_mut();
    }

    portal
}

/*
 * PortalGetPrimaryStmt
 *		Get the "primary" stmt within a portal, ie, the one marked canSetTag.
 *
 * Returns NULL if no such stmt.  If multiple PlannedStmt structs within the
 * portal are marked canSetTag, returns the first one.  Neither of these
 * cases should occur in present usages of this function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PortalGetPrimaryStmt(portal: Portal) -> *mut PlannedStmt {
    let mut lc: *mut ListCell;

    foreach!(lc, (*portal).stmts, {
        let stmt: *mut PlannedStmt = lfirst_node::<PlannedStmt>(T_PlannedStmt, lc);

        if (*stmt).canSetTag {
            return stmt;
        }
    });
    null_mut()
}

/*
 * CreatePortal
 *		Returns a new portal given a name.
 *
 * allowDup: if true, automatically drop any pre-existing portal of the
 * same name (if false, an error is raised).
 *
 * dupSilent: if true, don't even emit a WARNING.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreatePortal(
    name: *const c_char,
    allowDup: bool,
    dupSilent: bool,
) -> Portal {
    pg_func!(CreatePortal);
    let mut portal: Portal;

    Assert!(!name.is_null());

    portal = GetPortalByName(name);
    if PortalIsValid(portal) {
        if !allowDup {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_CURSOR),
                errmsg!("cursor \"%s\" already exists", name)
            );
        }
        if !dupSilent {
            ereport!(
                WARNING,
                errcode(ERRCODE_DUPLICATE_CURSOR),
                errmsg!("closing existing cursor \"%s\"", name)
            );
        }
        PortalDrop(portal, false);
    }

    /* make new portal structure */
    portal = MemoryContextAllocZero(TopPortalContext, size_of::<PortalData>()) as Portal;

    /* initialize portal context; typically it won't store much */
    (*portal).portalContext = AllocSetContextCreate(
        TopPortalContext,
        c"PortalContext",
        /* ALLOCSET_SMALL_SIZES */
        ALLOCSET_SMALL_MINSIZE as Size,
        ALLOCSET_SMALL_INITSIZE as Size,
        ALLOCSET_SMALL_MAXSIZE as Size,
    );

    /* create a resource owner for the portal */
    (*portal).resowner = ResourceOwnerCreate(CurTransactionResourceOwner, c"Portal".as_ptr());

    /* initialize portal fields that don't start off zero */
    (*portal).status = PORTAL_NEW;
    (*portal).cleanup = Some(PortalCleanup);
    (*portal).createSubid = GetCurrentSubTransactionId();
    (*portal).activeSubid = (*portal).createSubid;
    (*portal).createLevel = GetCurrentTransactionNestLevel();
    (*portal).strategy = PORTAL_MULTI_QUERY;
    (*portal).cursorOptions = CURSOR_OPT_NO_SCROLL;
    (*portal).atStart = true;
    (*portal).atEnd = true; /* disallow fetches until query is set */
    (*portal).visible = true;
    (*portal).creation_time = GetCurrentStatementStartTimestamp();

    /* put portal in table (sets portal->name) */
    PortalHashTableInsert(portal, name);

    /* for named portals reuse portal->name copy */
    MemoryContextSetIdentifier(
        (*portal).portalContext,
        if *(*portal).name.add(0) != 0 {
            (*portal).name
        } else {
            c"<unnamed>".as_ptr()
        },
    );

    portal
}

/*
 * CreateNewPortal
 *		Create a new portal, assigning it a random nonconflicting name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateNewPortal() -> Portal {
    static mut unnamed_portal_count: c_uint = 0;

    /* uninitialized in the C */
    let mut portalname: [c_char; MAX_PORTALNAME_LEN as usize] = [0; MAX_PORTALNAME_LEN as usize];

    /* Select a nonconflicting name */
    loop {
        /* unsigned, so it wraps as in C */
        unnamed_portal_count = unnamed_portal_count.wrapping_add(1);
        sprintf!(
            portalname.as_mut_ptr(),
            "<unnamed portal %u>",
            unnamed_portal_count
        );
        if GetPortalByName(portalname.as_ptr()).is_null() {
            break;
        }
    }

    CreatePortal(portalname.as_ptr(), false, false)
}

/*
 * PortalDefineQuery
 *		A simple subroutine to establish a portal's query.
 *
 * Notes: as of PG 8.4, caller MUST supply a sourceText string; it is not
 * allowed anymore to pass NULL.  (If you really don't have source text,
 * you can pass a constant string, perhaps "(query not available)".)
 *
 * commandTag shall be NULL if and only if the original query string
 * (before rewriting) was an empty string.  Also, the passed commandTag must
 * be a pointer to a constant string, since it is not copied.
 *
 * If cplan is provided, then it is a cached plan containing the stmts, and
 * the caller must have done GetCachedPlan(), causing a refcount increment.
 * The refcount will be released when the portal is destroyed.
 *
 * If cplan is NULL, then it is the caller's responsibility to ensure that
 * the passed plan trees have adequate lifetime.  Typically this is done by
 * copying them into the portal's context.
 *
 * The caller is also responsible for ensuring that the passed prepStmtName
 * (if not NULL) and sourceText have adequate lifetime.
 *
 * NB: this function mustn't do much beyond storing the passed values; in
 * particular don't do anything that risks elog(ERROR).  If that were to
 * happen here before storing the cplan reference, we'd leak the plancache
 * refcount that the caller is trying to hand off to us.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PortalDefineQuery(
    portal: Portal,
    prepStmtName: *const c_char,
    sourceText: *const c_char,
    commandTag: CommandTag,
    stmts: *mut List,
    cplan: *mut CachedPlan,
) {
    Assert!(PortalIsValid(portal));
    Assert!((*portal).status == PORTAL_NEW);

    Assert!(!sourceText.is_null());
    Assert!(commandTag != CMDTAG_UNKNOWN || stmts == NIL);

    (*portal).prepStmtName = prepStmtName;
    (*portal).sourceText = sourceText;
    (*portal).commandTag = commandTag;
    SetQueryCompletion(&raw mut (*portal).qc, commandTag, 0);
    (*portal).stmts = stmts;
    (*portal).cplan = cplan;
    (*portal).status = PORTAL_DEFINED;
}

/*
 * PortalReleaseCachedPlan
 *		Release a portal's reference to its cached plan, if any.
 */
unsafe fn PortalReleaseCachedPlan(portal: Portal) {
    if !(*portal).cplan.is_null() {
        ReleaseCachedPlan((*portal).cplan, null_mut());
        (*portal).cplan = null_mut();

        /*
         * We must also clear portal->stmts which is now a dangling reference
         * to the cached plan's plan list.  This protects any code that might
         * try to examine the Portal later.
         */
        (*portal).stmts = NIL;
    }
}

/*
 * PortalCreateHoldStore
 *		Create the tuplestore for a portal.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PortalCreateHoldStore(portal: Portal) {
    let oldcxt: MemoryContext;

    Assert!((*portal).holdContext.is_null());
    Assert!((*portal).holdStore.is_null());
    Assert!((*portal).holdSnapshot.is_null());

    /*
     * Create the memory context that is used for storage of the tuple set.
     * Note this is NOT a child of the portal's portalContext.
     */
    (*portal).holdContext = AllocSetContextCreate(
        TopPortalContext,
        c"PortalHoldContext",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    /*
     * Create the tuple store, selecting cross-transaction temp files, and
     * enabling random access only if cursor requires scrolling.
     *
     * XXX: Should maintenance_work_mem be used for the portal size?
     */
    oldcxt = MemoryContextSwitchTo((*portal).holdContext);

    /* the int flag is converted to bool, the parameter's type */
    (*portal).holdStore = tuplestore_begin_heap(
        ((*portal).cursorOptions & CURSOR_OPT_SCROLL) != 0,
        true,
        work_mem,
    );

    MemoryContextSwitchTo(oldcxt);
}

/*
 * PinPortal
 *		Protect a portal from dropping.
 *
 * A pinned portal is still unpinned and dropped at transaction or
 * subtransaction abort.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PinPortal(portal: Portal) {
    pg_func!(PinPortal);
    if (*portal).portalPinned {
        elog!(ERROR, "portal already pinned");
    }

    (*portal).portalPinned = true;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn UnpinPortal(portal: Portal) {
    pg_func!(UnpinPortal);
    if !(*portal).portalPinned {
        elog!(ERROR, "portal not pinned");
    }

    (*portal).portalPinned = false;
}

/*
 * MarkPortalActive
 *		Transition a portal from READY to ACTIVE state.
 *
 * NOTE: never set portal->status = PORTAL_ACTIVE directly; call this instead.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MarkPortalActive(portal: Portal) {
    pg_func!(MarkPortalActive);
    /* For safety, this is a runtime test not just an Assert */
    if (*portal).status != PORTAL_READY {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("portal \"%s\" cannot be run", (*portal).name)
        );
    }
    /* Perform the state transition */
    (*portal).status = PORTAL_ACTIVE;
    (*portal).activeSubid = GetCurrentSubTransactionId();
}

/*
 * MarkPortalDone
 *		Transition a portal from ACTIVE to DONE state.
 *
 * NOTE: never set portal->status = PORTAL_DONE directly; call this instead.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MarkPortalDone(portal: Portal) {
    /* Perform the state transition */
    Assert!((*portal).status == PORTAL_ACTIVE);
    (*portal).status = PORTAL_DONE;

    /*
     * Allow portalcmds.c to clean up the state it knows about.  We might as
     * well do that now, since the portal can't be executed any more.
     *
     * In some cases involving execution of a ROLLBACK command in an already
     * aborted transaction, this is necessary, or we'd reach AtCleanup_Portals
     * with the cleanup hook still unexecuted.
     */
    if (*portal).cleanup.is_some() {
        (*portal).cleanup.unwrap_unchecked()(portal);
        (*portal).cleanup = None;
    }
}

/*
 * MarkPortalFailed
 *		Transition a portal into FAILED state.
 *
 * NOTE: never set portal->status = PORTAL_FAILED directly; call this instead.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MarkPortalFailed(portal: Portal) {
    /* Perform the state transition */
    Assert!((*portal).status != PORTAL_DONE);
    (*portal).status = PORTAL_FAILED;

    /*
     * Allow portalcmds.c to clean up the state it knows about.  We might as
     * well do that now, since the portal can't be executed any more.
     *
     * In some cases involving cleanup of an already aborted transaction, this
     * is necessary, or we'd reach AtCleanup_Portals with the cleanup hook
     * still unexecuted.
     */
    if (*portal).cleanup.is_some() {
        (*portal).cleanup.unwrap_unchecked()(portal);
        (*portal).cleanup = None;
    }
}

/*
 * PortalDrop
 *		Destroy the portal.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PortalDrop(portal: Portal, isTopCommit: bool) {
    pg_func!(PortalDrop);
    Assert!(PortalIsValid(portal));

    /*
     * Don't allow dropping a pinned portal, it's still needed by whoever
     * pinned it.
     */
    if (*portal).portalPinned {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_CURSOR_STATE),
            errmsg!("cannot drop pinned portal \"%s\"", (*portal).name)
        );
    }

    /*
     * Don't allow dropping a portal being set up.
     */
    if (*portal).status == PORTAL_NEW || (*portal).status == PORTAL_DEFINED {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_CURSOR_STATE),
            errmsg!(
                "cannot drop portal \"%s\" while it is being set up",
                (*portal).name
            )
        );
    }

    /*
     * Not sure if the PORTAL_ACTIVE case can validly happen or not...
     */
    if (*portal).status == PORTAL_ACTIVE {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_CURSOR_STATE),
            errmsg!("cannot drop active portal \"%s\"", (*portal).name)
        );
    }

    /*
     * Allow portalcmds.c to clean up the state it knows about, in particular
     * shutting down the executor if still active.  This step potentially runs
     * user-defined code so failure has to be expected.  It's the cleanup
     * hook's responsibility to not try to do that more than once, in the case
     * that failure occurs and then we come back to drop the portal again
     * during transaction abort.
     *
     * Note: in most paths of control, this will have been done already in
     * MarkPortalDone or MarkPortalFailed.  We're just making sure.
     */
    if (*portal).cleanup.is_some() {
        (*portal).cleanup.unwrap_unchecked()(portal);
        (*portal).cleanup = None;
    }

    /* There shouldn't be an active snapshot anymore, except after error */
    Assert!((*portal).portalSnapshot.is_null() || !isTopCommit);

    /*
     * Remove portal from hash table.  Because we do this here, we will not
     * come back to try to remove the portal again if there's any error in the
     * subsequent steps.  Better to leak a little memory than to get into an
     * infinite error-recovery loop.
     */
    PortalHashTableDelete(portal);

    /* drop cached plan reference, if any */
    PortalReleaseCachedPlan(portal);

    /*
     * If portal has a snapshot protecting its data, release that.  This needs
     * a little care since the registration will be attached to the portal's
     * resowner; if the portal failed, we will already have released the
     * resowner (and the snapshot) during transaction abort.
     */
    if !(*portal).holdSnapshot.is_null() {
        if !(*portal).resowner.is_null() {
            UnregisterSnapshotFromOwner((*portal).holdSnapshot, (*portal).resowner);
        }
        (*portal).holdSnapshot = null_mut();
    }

    /*
     * Release any resources still attached to the portal.  There are several
     * cases being covered here:
     *
     * Top transaction commit (indicated by isTopCommit): normally we should
     * do nothing here and let the regular end-of-transaction resource
     * releasing mechanism handle these resources too.  However, if we have a
     * FAILED portal (eg, a cursor that got an error), we'd better clean up
     * its resources to avoid resource-leakage warning messages.
     *
     * Sub transaction commit: never comes here at all, since we don't kill
     * any portals in AtSubCommit_Portals().
     *
     * Main or sub transaction abort: we will do nothing here because
     * portal->resowner was already set NULL; the resources were already
     * cleaned up in transaction abort.
     *
     * Ordinary portal drop: must release resources.  However, if the portal
     * is not FAILED then we do not release its locks.  The locks become the
     * responsibility of the transaction's ResourceOwner (since it is the
     * parent of the portal's owner) and will be released when the transaction
     * eventually ends.
     */
    if !(*portal).resowner.is_null() && (!isTopCommit || (*portal).status == PORTAL_FAILED) {
        let isCommit: bool = (*portal).status != PORTAL_FAILED;

        ResourceOwnerRelease(
            (*portal).resowner,
            RESOURCE_RELEASE_BEFORE_LOCKS,
            isCommit,
            false,
        );
        ResourceOwnerRelease((*portal).resowner, RESOURCE_RELEASE_LOCKS, isCommit, false);
        ResourceOwnerRelease(
            (*portal).resowner,
            RESOURCE_RELEASE_AFTER_LOCKS,
            isCommit,
            false,
        );
        ResourceOwnerDelete((*portal).resowner);
    }
    (*portal).resowner = null_mut();

    /*
     * Delete tuplestore if present.  We should do this even under error
     * conditions; since the tuplestore would have been using cross-
     * transaction storage, its temp files need to be explicitly deleted.
     */
    if !(*portal).holdStore.is_null() {
        let oldcontext: MemoryContext;

        oldcontext = MemoryContextSwitchTo((*portal).holdContext);
        tuplestore_end((*portal).holdStore);
        MemoryContextSwitchTo(oldcontext);
        (*portal).holdStore = null_mut();
    }

    /* delete tuplestore storage, if any */
    if !(*portal).holdContext.is_null() {
        MemoryContextDelete((*portal).holdContext);
    }

    /* release subsidiary storage */
    MemoryContextDelete((*portal).portalContext);

    /* release portal struct (it's in TopPortalContext) */
    pfree(portal as *mut c_void);
}

/*
 * Delete all declared cursors.
 *
 * Used by commands: CLOSE ALL, DISCARD ALL
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PortalHashTableDeleteAll() {
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut hentry: *mut PortalHashEnt;

    if PortalHashTable.is_null() {
        return;
    }

    hash_seq_init(status.as_mut_ptr(), PortalHashTable);
    loop {
        hentry = hash_seq_search(status.as_mut_ptr()) as *mut PortalHashEnt;
        if hentry.is_null() {
            break;
        }
        let portal: Portal = (*hentry).portal;

        /*
         * Can't close the active portal (the one running the command), or
         * portals being set up.
         */
        if (*portal).status == PORTAL_ACTIVE
            || (*portal).status == PORTAL_NEW
            || (*portal).status == PORTAL_DEFINED
        {
            continue;
        }

        PortalDrop(portal, false);

        /* Restart the iteration in case that led to other drops */
        hash_seq_term(status.as_mut_ptr());
        hash_seq_init(status.as_mut_ptr(), PortalHashTable);
    }
}

/*
 * Drop portals dependent on the given queryEnv.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DropQueryEnvPortals(queryEnv: *mut QueryEnvironment) {
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut hentry: *mut PortalHashEnt;

    if PortalHashTable.is_null() {
        return;
    }

    hash_seq_init(status.as_mut_ptr(), PortalHashTable);
    loop {
        hentry = hash_seq_search(status.as_mut_ptr()) as *mut PortalHashEnt;
        if hentry.is_null() {
            break;
        }
        let portal: Portal = (*hentry).portal;

        if (*portal).queryEnv != queryEnv {
            continue;
        }

        /*
         * It's safe to unpin and close, because any reference preserved past
         * SPI_finish() must be by name, not a raw pointer.
         */
        (*portal).portalPinned = false;

        PortalDrop(portal, false);

        /* Restart the iteration in case that led to other drops */
        hash_seq_term(status.as_mut_ptr());
        hash_seq_init(status.as_mut_ptr(), PortalHashTable);
    }
}

/*
 * "Hold" a portal.  Prepare it for access by later transactions.
 */
unsafe fn HoldPortal(portal: Portal) {
    /*
     * Note that PersistHoldablePortal() must release all resources used by
     * the portal that are local to the creating transaction.
     */
    PortalCreateHoldStore(portal);
    PersistHoldablePortal(portal);

    /* drop cached plan reference, if any */
    PortalReleaseCachedPlan(portal);

    /*
     * Any resources belonging to the portal will be released in the upcoming
     * transaction-wide cleanup; the portal will no longer have its own
     * resources.
     */
    (*portal).resowner = null_mut();

    /*
     * Having successfully exported the holdable cursor, mark it as not
     * belonging to this transaction.
     */
    (*portal).createSubid = InvalidSubTransactionId;
    (*portal).activeSubid = InvalidSubTransactionId;
    (*portal).createLevel = 0;
}

/*
 * Pre-commit processing for portals.
 *
 * Holdable cursors created in this transaction need to be converted to
 * materialized form, since we are going to close down the executor and
 * release locks.  Non-holdable portals created in this transaction are
 * simply removed.  Portals remaining from prior transactions should be
 * left untouched.
 *
 * Returns true if any portals changed state (possibly causing user-defined
 * code to be run), false if not.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PreCommit_Portals(isPrepare: bool) -> bool {
    pg_func!(PreCommit_Portals);
    let mut result: bool = false;
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut hentry: *mut PortalHashEnt;

    /*
     * PERF: 19.0 scans the hash table here, also when it is empty, which it
     * is at the second call from CommitTransaction's loop and after the
     * drop of the last portal below.  A scan of an empty table finds
     * nothing, and its hash_seq_init and hash_seq_term register and
     * unregister the scan, which leaves nothing behind: the same result
     * without it.
     */
    if hash_get_num_entries(PortalHashTable) == 0 {
        return false;
    }

    hash_seq_init(status.as_mut_ptr(), PortalHashTable);

    loop {
        hentry = hash_seq_search(status.as_mut_ptr()) as *mut PortalHashEnt;
        if hentry.is_null() {
            break;
        }
        let portal: Portal = (*hentry).portal;

        /*
         * There should be no pinned portals anymore. Complain if someone
         * leaked one. Auto-held portals are allowed; we assume that whoever
         * pinned them is managing them.
         */
        if (*portal).portalPinned && !(*portal).autoHeld {
            elog!(ERROR, "cannot commit while a portal is pinned");
        }

        /*
         * Do not touch active portals --- this can only happen in the case of
         * a multi-transaction utility command, such as VACUUM, or a commit in
         * a procedure.
         *
         * Note however that any resource owner attached to such a portal is
         * still going to go away, so don't leave a dangling pointer.  Also
         * unregister any snapshots held by the portal, mainly to avoid
         * snapshot leak warnings from ResourceOwnerRelease().
         */
        if (*portal).status == PORTAL_ACTIVE {
            if !(*portal).holdSnapshot.is_null() {
                if !(*portal).resowner.is_null() {
                    UnregisterSnapshotFromOwner((*portal).holdSnapshot, (*portal).resowner);
                }
                (*portal).holdSnapshot = null_mut();
            }
            (*portal).resowner = null_mut();
            /* Clear portalSnapshot too, for cleanliness */
            (*portal).portalSnapshot = null_mut();
            continue;
        }

        /* Is it a holdable portal created in the current xact? */
        if ((*portal).cursorOptions & CURSOR_OPT_HOLD) != 0
            && (*portal).createSubid != InvalidSubTransactionId
            && (*portal).status == PORTAL_READY
        {
            /*
             * We are exiting the transaction that created a holdable cursor.
             * Instead of dropping the portal, prepare it for access by later
             * transactions.
             *
             * However, if this is PREPARE TRANSACTION rather than COMMIT,
             * refuse PREPARE, because the semantics seem pretty unclear.
             */
            if isPrepare {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("cannot PREPARE a transaction that has created a cursor WITH HOLD")
                );
            }

            HoldPortal(portal);

            /* Report we changed state */
            result = true;
        } else if (*portal).createSubid == InvalidSubTransactionId {
            /*
             * Do nothing to cursors held over from a previous transaction
             * (including ones we just froze in a previous cycle of this loop)
             */
            continue;
        } else {
            /* Zap all non-holdable portals */
            PortalDrop(portal, true);

            /* Report we changed state */
            result = true;
        }

        /*
         * After either freezing or dropping a portal, we have to restart the
         * iteration, because we could have invoked user-defined code that
         * caused a drop of the next portal in the hash chain.
         */
        hash_seq_term(status.as_mut_ptr());
        /* PERF: as above, an empty table needs no new scan */
        if hash_get_num_entries(PortalHashTable) == 0 {
            break;
        }
        hash_seq_init(status.as_mut_ptr(), PortalHashTable);
    }

    result
}

/*
 * Abort processing for portals.
 *
 * At this point we run the cleanup hook if present, but we can't release the
 * portal's memory until the cleanup call.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtAbort_Portals() {
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut hentry: *mut PortalHashEnt;

    hash_seq_init(status.as_mut_ptr(), PortalHashTable);

    loop {
        hentry = hash_seq_search(status.as_mut_ptr()) as *mut PortalHashEnt;
        if hentry.is_null() {
            break;
        }
        let portal: Portal = (*hentry).portal;

        /*
         * When elog(FATAL) is progress, we need to set the active portal to
         * failed, so that PortalCleanup() doesn't run the executor shutdown.
         */
        if (*portal).status == PORTAL_ACTIVE && shmem_exit_inprogress {
            MarkPortalFailed(portal);
        }

        /*
         * Do nothing else to cursors held over from a previous transaction.
         */
        if (*portal).createSubid == InvalidSubTransactionId {
            continue;
        }

        /*
         * Do nothing to auto-held cursors.  This is similar to the case of a
         * cursor from a previous transaction, but it could also be that the
         * cursor was auto-held in this transaction, so it wants to live on.
         */
        if (*portal).autoHeld {
            continue;
        }

        /*
         * If it was created in the current transaction, we can't do normal
         * shutdown on a READY portal either; it might refer to objects
         * created in the failed transaction.  See comments in
         * AtSubAbort_Portals.
         *
         * A portal that was still being set up is also failed here, so that
         * PortalDrop() accepts it later.
         */
        if (*portal).status == PORTAL_NEW
            || (*portal).status == PORTAL_DEFINED
            || (*portal).status == PORTAL_READY
        {
            MarkPortalFailed(portal);
        }

        /*
         * Allow portalcmds.c to clean up the state it knows about, if we
         * haven't already.
         */
        if (*portal).cleanup.is_some() {
            (*portal).cleanup.unwrap_unchecked()(portal);
            (*portal).cleanup = None;
        }

        /* drop cached plan reference, if any */
        PortalReleaseCachedPlan(portal);

        /*
         * Any resources belonging to the portal will be released in the
         * upcoming transaction-wide cleanup; they will be gone before we run
         * PortalDrop.
         */
        (*portal).resowner = null_mut();

        /*
         * Although we can't delete the portal data structure proper, we can
         * release any memory in subsidiary contexts, such as executor state.
         * The cleanup hook was the last thing that might have needed data
         * there.  But leave active portals alone.
         */
        if (*portal).status != PORTAL_ACTIVE {
            MemoryContextDeleteChildren((*portal).portalContext);
        }
    }
}

/*
 * Post-abort cleanup for portals.
 *
 * Delete all portals not held over from prior transactions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtCleanup_Portals() {
    pg_func!(AtCleanup_Portals);
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut hentry: *mut PortalHashEnt;

    hash_seq_init(status.as_mut_ptr(), PortalHashTable);

    loop {
        hentry = hash_seq_search(status.as_mut_ptr()) as *mut PortalHashEnt;
        if hentry.is_null() {
            break;
        }
        let portal: Portal = (*hentry).portal;

        /*
         * Do not touch active portals --- this can only happen in the case of
         * a multi-transaction command.
         */
        if (*portal).status == PORTAL_ACTIVE {
            continue;
        }

        /*
         * Do nothing to cursors held over from a previous transaction or
         * auto-held ones.
         */
        if (*portal).createSubid == InvalidSubTransactionId || (*portal).autoHeld {
            Assert!((*portal).status != PORTAL_ACTIVE);
            Assert!((*portal).resowner.is_null());
            continue;
        }

        /*
         * If a portal is still pinned, forcibly unpin it. PortalDrop will not
         * let us drop the portal otherwise. Whoever pinned the portal was
         * interrupted by the abort too and won't try to use it anymore.
         */
        if (*portal).portalPinned {
            (*portal).portalPinned = false;
        }

        /*
         * We had better not call any user-defined code during cleanup, so if
         * the cleanup hook hasn't been run yet, too bad; we'll just skip it.
         */
        if (*portal).cleanup.is_some() {
            elog!(
                WARNING,
                "skipping cleanup for portal \"%s\"",
                (*portal).name
            );
            (*portal).cleanup = None;
        }

        /* Zap it. */
        PortalDrop(portal, false);
    }
}

/*
 * Portal-related cleanup when we return to the main loop on error.
 *
 * This is different from the cleanup at transaction abort.  Auto-held portals
 * are cleaned up on error but not on transaction abort.
 *
 * If an error happened while a portal was being set up and the transaction
 * is already aborted, whoever was setting up the portal is gone, so mark it
 * as droppable.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PortalErrorCleanup() {
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut hentry: *mut PortalHashEnt;

    hash_seq_init(status.as_mut_ptr(), PortalHashTable);

    loop {
        hentry = hash_seq_search(status.as_mut_ptr()) as *mut PortalHashEnt;
        if hentry.is_null() {
            break;
        }
        let portal: Portal = (*hentry).portal;

        if (*portal).autoHeld {
            (*portal).portalPinned = false;
            PortalDrop(portal, false);
        } else if (*portal).status == PORTAL_NEW || (*portal).status == PORTAL_DEFINED {
            (*portal).portalPinned = false;
            MarkPortalFailed(portal);
        }
    }
}

/*
 * Pre-subcommit processing for portals.
 *
 * Reassign portals created or used in the current subtransaction to the
 * parent subtransaction.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtSubCommit_Portals(
    mySubid: SubTransactionId,
    parentSubid: SubTransactionId,
    parentLevel: c_int,
    parentXactOwner: ResourceOwner,
) {
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut hentry: *mut PortalHashEnt;

    hash_seq_init(status.as_mut_ptr(), PortalHashTable);

    loop {
        hentry = hash_seq_search(status.as_mut_ptr()) as *mut PortalHashEnt;
        if hentry.is_null() {
            break;
        }
        let portal: Portal = (*hentry).portal;

        if (*portal).createSubid == mySubid {
            (*portal).createSubid = parentSubid;
            (*portal).createLevel = parentLevel;
            if !(*portal).resowner.is_null() {
                ResourceOwnerNewParent((*portal).resowner, parentXactOwner);
            }
        }
        if (*portal).activeSubid == mySubid {
            (*portal).activeSubid = parentSubid;
        }
    }
}

/*
 * Subtransaction abort handling for portals.
 *
 * Deactivate portals created or used during the failed subtransaction.
 * Note that per AtSubCommit_Portals, this will catch portals created/used
 * in descendants of the subtransaction too.
 *
 * We don't destroy any portals here; that's done in AtSubCleanup_Portals.
 */
/* parentXactOwner is unused, as in the C */
#[allow(unused_variables)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtSubAbort_Portals(
    mySubid: SubTransactionId,
    parentSubid: SubTransactionId,
    myXactOwner: ResourceOwner,
    parentXactOwner: ResourceOwner,
) {
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut hentry: *mut PortalHashEnt;

    hash_seq_init(status.as_mut_ptr(), PortalHashTable);

    loop {
        hentry = hash_seq_search(status.as_mut_ptr()) as *mut PortalHashEnt;
        if hentry.is_null() {
            break;
        }
        let portal: Portal = (*hentry).portal;

        /* Was it created in this subtransaction? */
        if (*portal).createSubid != mySubid {
            /* No, but maybe it was used in this subtransaction? */
            if (*portal).activeSubid == mySubid {
                /* Maintain activeSubid until the portal is removed */
                (*portal).activeSubid = parentSubid;

                /*
                 * A MarkPortalActive() caller ran an upper-level portal in
                 * this subtransaction and left the portal ACTIVE.  This can't
                 * happen, but force the portal into FAILED state for the same
                 * reasons discussed below.
                 *
                 * We assume we can get away without forcing upper-level READY
                 * portals to fail, even if they were run and then suspended.
                 * In theory a suspended upper-level portal could have
                 * acquired some references to objects that are about to be
                 * destroyed, but there should be sufficient defenses against
                 * such cases: the portal's original query cannot contain such
                 * references, and any references within, say, cached plans of
                 * PL/pgSQL functions are not from active queries and should
                 * be protected by revalidation logic.
                 */
                if (*portal).status == PORTAL_ACTIVE {
                    MarkPortalFailed(portal);
                }

                /*
                 * Also, if we failed it during the current subtransaction
                 * (either just above, or earlier), reattach its resource
                 * owner to the current subtransaction's resource owner, so
                 * that any resources it still holds will be released while
                 * cleaning up this subtransaction.  This prevents some corner
                 * cases wherein we might get Asserts or worse while cleaning
                 * up objects created during the current subtransaction
                 * (because they're still referenced within this portal).
                 */
                if (*portal).status == PORTAL_FAILED && !(*portal).resowner.is_null() {
                    ResourceOwnerNewParent((*portal).resowner, myXactOwner);
                    (*portal).resowner = null_mut();
                }
            }
            /* Done if it wasn't created in this subtransaction */
            continue;
        }

        /*
         * Force any live portals of my own subtransaction into FAILED state.
         * We have to do this because they might refer to objects created or
         * changed in the failed subtransaction, leading to crashes within
         * ExecutorEnd when portalcmds.c tries to close down the portal.
         * Currently, every MarkPortalActive() caller ensures it updates the
         * portal status again before relinquishing control, so ACTIVE can't
         * happen here.  If it does happen, dispose the portal like existing
         * MarkPortalActive() callers would.
         */
        if (*portal).status == PORTAL_NEW
            || (*portal).status == PORTAL_DEFINED
            || (*portal).status == PORTAL_READY
            || (*portal).status == PORTAL_ACTIVE
        {
            MarkPortalFailed(portal);
        }

        /*
         * Allow portalcmds.c to clean up the state it knows about, if we
         * haven't already.
         */
        if (*portal).cleanup.is_some() {
            (*portal).cleanup.unwrap_unchecked()(portal);
            (*portal).cleanup = None;
        }

        /* drop cached plan reference, if any */
        PortalReleaseCachedPlan(portal);

        /*
         * Any resources belonging to the portal will be released in the
         * upcoming transaction-wide cleanup; they will be gone before we run
         * PortalDrop.
         */
        (*portal).resowner = null_mut();

        /*
         * Although we can't delete the portal data structure proper, we can
         * release any memory in subsidiary contexts, such as executor state.
         * The cleanup hook was the last thing that might have needed data
         * there.
         */
        MemoryContextDeleteChildren((*portal).portalContext);
    }
}

/*
 * Post-subabort cleanup for portals.
 *
 * Drop all portals created in the failed subtransaction (but note that
 * we will not drop any that were reassigned to the parent above).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtSubCleanup_Portals(mySubid: SubTransactionId) {
    pg_func!(AtSubCleanup_Portals);
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut hentry: *mut PortalHashEnt;

    hash_seq_init(status.as_mut_ptr(), PortalHashTable);

    loop {
        hentry = hash_seq_search(status.as_mut_ptr()) as *mut PortalHashEnt;
        if hentry.is_null() {
            break;
        }
        let portal: Portal = (*hentry).portal;

        if (*portal).createSubid != mySubid {
            continue;
        }

        /*
         * If a portal is still pinned, forcibly unpin it. PortalDrop will not
         * let us drop the portal otherwise. Whoever pinned the portal was
         * interrupted by the abort too and won't try to use it anymore.
         */
        if (*portal).portalPinned {
            (*portal).portalPinned = false;
        }

        /*
         * We had better not call any user-defined code during cleanup, so if
         * the cleanup hook hasn't been run yet, too bad; we'll just skip it.
         */
        if (*portal).cleanup.is_some() {
            elog!(
                WARNING,
                "skipping cleanup for portal \"%s\"",
                (*portal).name
            );
            (*portal).cleanup = None;
        }

        /* Zap it. */
        PortalDrop(portal, false);
    }
}

/* Find all available cursors */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_cursor(fcinfo: FunctionCallInfo) -> Datum {
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    let mut hash_seq = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut hentry: *mut PortalHashEnt;

    /*
     * We put all the tuples into a tuplestore in one scan of the hashtable.
     * This avoids any issue of the hashtable possibly changing between calls.
     */
    InitMaterializedSRF(fcinfo, 0);

    hash_seq_init(hash_seq.as_mut_ptr(), PortalHashTable);
    loop {
        hentry = hash_seq_search(hash_seq.as_mut_ptr()) as *mut PortalHashEnt;
        if hentry.is_null() {
            break;
        }
        let portal: Portal = (*hentry).portal;
        /* uninitialized in the C */
        let mut values: [Datum; 6] = [0; 6];
        let nulls: [bool; 6] = [false; 6];

        /* report only "visible" entries */
        if !(*portal).visible {
            continue;
        }
        /* also ignore it if PortalDefineQuery hasn't been called yet */
        if (*portal).sourceText.is_null() {
            continue;
        }

        values[0] = CStringGetTextDatum((*portal).name);
        values[1] = CStringGetTextDatum((*portal).sourceText);
        /* each int flag is converted to bool, BoolGetDatum's parameter */
        values[2] = BoolGetDatum(((*portal).cursorOptions & CURSOR_OPT_HOLD) != 0);
        values[3] = BoolGetDatum(((*portal).cursorOptions & CURSOR_OPT_BINARY) != 0);
        values[4] = BoolGetDatum(((*portal).cursorOptions & CURSOR_OPT_SCROLL) != 0);
        values[5] = TimestampTzGetDatum((*portal).creation_time);

        tuplestore_putvalues(
            (*rsinfo).setResult,
            (*rsinfo).setDesc,
            values.as_ptr(),
            nulls.as_ptr(),
        );
    }

    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ThereAreNoReadyPortals() -> bool {
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut hentry: *mut PortalHashEnt;

    hash_seq_init(status.as_mut_ptr(), PortalHashTable);

    loop {
        hentry = hash_seq_search(status.as_mut_ptr()) as *mut PortalHashEnt;
        if hentry.is_null() {
            break;
        }
        let portal: Portal = (*hentry).portal;

        if (*portal).status == PORTAL_READY {
            return false;
        }
    }

    true
}

/*
 * Hold all pinned portals.
 *
 * When initiating a COMMIT or ROLLBACK inside a procedure, this must be
 * called to protect internally-generated cursors from being dropped during
 * the transaction shutdown.  Currently, SPI calls this automatically; PLs
 * that initiate COMMIT or ROLLBACK some other way are on the hook to do it
 * themselves.  (Note that we couldn't do this in, say, AtAbort_Portals
 * because we need to run user-defined code while persisting a portal.
 * It's too late to do that once transaction abort has started.)
 *
 * We protect such portals by converting them to held cursors.  We mark them
 * as "auto-held" so that exception exit knows to clean them up.  (In normal,
 * non-exception code paths, the PL needs to clean such portals itself, since
 * transaction end won't do it anymore; but that should be normal practice
 * anyway.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn HoldPinnedPortals() {
    pg_func!(HoldPinnedPortals);
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut hentry: *mut PortalHashEnt;

    hash_seq_init(status.as_mut_ptr(), PortalHashTable);

    loop {
        hentry = hash_seq_search(status.as_mut_ptr()) as *mut PortalHashEnt;
        if hentry.is_null() {
            break;
        }
        let portal: Portal = (*hentry).portal;

        if (*portal).portalPinned && !(*portal).autoHeld {
            /*
             * Doing transaction control, especially abort, inside a cursor
             * loop that is not read-only, for example using UPDATE ...
             * RETURNING, has weird semantics issues.  Also, this
             * implementation wouldn't work, because such portals cannot be
             * held.  (The core grammar enforces that only SELECT statements
             * can drive a cursor, but for example PL/pgSQL does not restrict
             * it.)
             */
            if (*portal).strategy != PORTAL_ONE_SELECT {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                    errmsg!(
                        "cannot perform transaction commands inside a cursor loop that is not read-only"
                    )
                );
            }

            /* Verify it's in a suitable state to be held */
            if (*portal).status != PORTAL_READY {
                elog!(ERROR, "pinned portal is not ready to be auto-held");
            }

            HoldPortal(portal);
            (*portal).autoHeld = true;
        }
    }
}

/*
 * Drop the outer active snapshots for all portals, so that no snapshots
 * remain active.
 *
 * Like HoldPinnedPortals, this must be called when initiating a COMMIT or
 * ROLLBACK inside a procedure.  This has to be separate from that since it
 * should not be run until we're done with steps that are likely to fail.
 *
 * It's tempting to fold this into PreCommit_Portals, but to do so, we'd
 * need to clean up snapshot management in VACUUM and perhaps other places.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ForgetPortalSnapshots() {
    pg_func!(ForgetPortalSnapshots);
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut hentry: *mut PortalHashEnt;
    let mut numPortalSnaps: c_int = 0;
    let mut numActiveSnaps: c_int = 0;

    /* First, scan PortalHashTable and clear portalSnapshot fields */
    hash_seq_init(status.as_mut_ptr(), PortalHashTable);

    loop {
        hentry = hash_seq_search(status.as_mut_ptr()) as *mut PortalHashEnt;
        if hentry.is_null() {
            break;
        }
        let portal: Portal = (*hentry).portal;

        if !(*portal).portalSnapshot.is_null() {
            (*portal).portalSnapshot = null_mut();
            numPortalSnaps += 1;
        }
        /* portal->holdSnapshot will be cleaned up in PreCommit_Portals */
    }

    /*
     * Now, pop all the active snapshots, which should be just those that were
     * portal snapshots.  Ideally we'd drive this directly off the portal
     * scan, but there's no good way to visit the portals in the correct
     * order.  So just cross-check after the fact.
     */
    while ActiveSnapshotSet() {
        PopActiveSnapshot();
        numActiveSnaps += 1;
    }

    if numPortalSnaps != numActiveSnaps {
        elog!(
            ERROR,
            "portal snapshots (%d) did not account for all active snapshots (%d)",
            numPortalSnaps,
            numActiveSnaps
        );
    }
}
