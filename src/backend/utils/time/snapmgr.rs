/*-------------------------------------------------------------------------
 *
 * snapmgr.rs
 *		PostgreSQL snapshot manager
 *
 * The following functions return an MVCC snapshot that can be used in tuple
 * visibility checks:
 *
 * - GetTransactionSnapshot
 * - GetLatestSnapshot
 * - GetCatalogSnapshot
 * - GetNonHistoricCatalogSnapshot
 *
 * Each of these functions returns a reference to a statically allocated
 * snapshot.  The statically allocated snapshot is subject to change on any
 * snapshot-related function call, and should not be used directly.  Instead,
 * call PushActiveSnapshot() or RegisterSnapshot() to create a longer-lived
 * copy and use that.
 *
 * We keep track of snapshots in two ways: those "registered" by resowner.c,
 * and the "active snapshot" stack.  All snapshots in either of them live in
 * persistent memory.  When a snapshot is no longer in any of these lists
 * (tracked by separate refcounts on each snapshot), its memory can be freed.
 *
 * In addition to the above-mentioned MVCC snapshots, there are some special
 * snapshots like SnapshotSelf, SnapshotAny, and "dirty" snapshots.  They can
 * only be used in limited contexts and cannot be registered or pushed to the
 * active stack.
 *
 * ActiveSnapshot stack
 * --------------------
 *
 * Most visibility checks use the current "active snapshot" returned by
 * GetActiveSnapshot().  When running normal queries, the active snapshot is
 * set when query execution begins based on the transaction isolation level.
 *
 * The active snapshot is tracked in a stack so that the currently active one
 * is at the top of the stack.  It mirrors the process call stack: whenever we
 * recurse or switch context to fetch rows from a different portal for
 * example, the appropriate snapshot is pushed to become the active snapshot,
 * and popped on return.  Once upon a time, ActiveSnapshot was just a global
 * variable that was saved and restored similar to CurrentMemoryContext, but
 * nowadays it's managed as a separate data structure so that we can keep
 * track of which snapshots are in use and reset MyProc->xmin when there is no
 * active snapshot.
 *
 * However, there are a couple of exceptions where the active snapshot stack
 * does not strictly mirror the call stack:
 *
 * - VACUUM and a few other utility commands manage their own transactions,
 *   which take their own snapshots.  They are called with an active snapshot
 *   set, like most utility commands, but they pop the active snapshot that
 *   was pushed by the caller.  PortalRunUtility knows about the possibility
 *   that the snapshot it pushed is no longer active on return.
 *
 * - When COMMIT or ROLLBACK is executed within a procedure or DO-block, the
 *   active snapshot stack is destroyed, and re-established later when
 *   subsequent statements in the procedure are executed.  There are many
 *   limitations on when in-procedure COMMIT/ROLLBACK is allowed; one such
 *   limitation is that all the snapshots on the active snapshot stack are
 *   known to portals that are being executed, which makes it safe to reset
 *   the stack.  See EnsurePortalSnapshotExists().
 *
 * Registered snapshots
 * --------------------
 *
 * In addition to snapshots pushed to the active snapshot stack, a snapshot
 * can be registered with a resource owner.
 *
 * The FirstXactSnapshot, if any, is treated a bit specially: we increment its
 * regd_count and list it in RegisteredSnapshots, but this reference is not
 * tracked by a resource owner. We used to use the TopTransactionResourceOwner
 * to track this snapshot reference, but that introduces logical circularity
 * and thus makes it impossible to clean up in a sane fashion.  It's better to
 * handle this reference as an internally-tracked registration, so that this
 * module is entirely lower-level than ResourceOwners.
 *
 * Likewise, any snapshots that have been exported by pg_export_snapshot
 * have regd_count = 1 and are listed in RegisteredSnapshots, but are not
 * tracked by any resource owner.
 *
 * Likewise, the CatalogSnapshot is listed in RegisteredSnapshots when it
 * is valid, but is not tracked by any resource owner.
 *
 * The same is true for historic snapshots used during logical decoding,
 * their lifetime is managed separately (as they live longer than one xact.c
 * transaction).
 *
 * These arrangements let us reset MyProc->xmin when there are no snapshots
 * referenced by this transaction, and advance it when the one with oldest
 * Xmin is no longer referenced.  For simplicity however, only registered
 * snapshots not active snapshots participate in tracking which one is oldest;
 * we don't try to change MyProc->xmin except when the active-snapshot
 * stack is empty.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/time/snapmgr.rs
 *
 * Ported from snapmgr.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{CStr, c_char, c_int, c_uint, c_ulong, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, size_of_val};
use core::ptr::null_mut;

use pg_sys::libc::{
    ENOENT, errno, memcpy, memset, sscanf, strchr, strcmp, strlen, strncmp, strspn,
};
use pg_sys::*;

pg_check_decl!(GetTransactionSnapshot());
pg_check_decl!(GetLatestSnapshot());
pg_check_decl!(GetCatalogSnapshot(_));
pg_check_decl!(GetNonHistoricCatalogSnapshot(_));
pg_check_decl!(InvalidateCatalogSnapshot());
pg_check_decl!(InvalidateCatalogSnapshotConditionally());
pg_check_decl!(SnapshotSetCommandId(_));
pg_check_decl!(PushActiveSnapshot(_));
pg_check_decl!(PushActiveSnapshotWithLevel(_, _));
pg_check_decl!(PushCopiedSnapshot(_));
pg_check_decl!(UpdateActiveSnapshotCommandId());
pg_check_decl!(PopActiveSnapshot());
pg_check_decl!(GetActiveSnapshot());
pg_check_decl!(ActiveSnapshotSet());
pg_check_decl!(RegisterSnapshot(_));
pg_check_decl!(RegisterSnapshotOnOwner(_, _));
pg_check_decl!(UnregisterSnapshot(_));
pg_check_decl!(UnregisterSnapshotFromOwner(_, _));
pg_check_decl!(AtSubCommit_Snapshot(_));
pg_check_decl!(AtSubAbort_Snapshot(_));
pg_check_decl!(AtEOXact_Snapshot(_, _));
pg_check_decl!(ExportSnapshot(_));
pg_check_decl!(pg_export_snapshot(_));
pg_check_decl!(ImportSnapshot(_));
pg_check_decl!(XactHasExportedSnapshots());
pg_check_decl!(DeleteAllExportedSnapshotFiles());
pg_check_decl!(ThereAreNoPriorRegisteredSnapshots());
pg_check_decl!(HaveRegisteredOrActiveSnapshot());
pg_check_decl!(SetupHistoricSnapshot(_, _));
pg_check_decl!(TeardownHistoricSnapshot(_));
pg_check_decl!(HistoricSnapshotActive());
pg_check_decl!(HistoricSnapshotGetTupleCids());
pg_check_decl!(EstimateSnapshotSpace(_));
pg_check_decl!(SerializeSnapshot(_, _));
pg_check_decl!(RestoreSnapshot(_));
pg_check_decl!(RestoreTransactionSnapshot(_, _));
pg_check_decl!(XidInMVCCSnapshot(_, _));

/*
 * `{SNAPSHOT_xxx}`: a SnapshotData whose first member, snapshot_type, is
 * given and whose other members (and padding) are zero, as C initializes a
 * static struct from a shorter initializer list.
 */
const fn snapshot_initializer(snapshot_type: SnapshotType) -> SnapshotData {
    /* SAFETY: SnapshotData is plain data; all-zero bytes are a valid value */
    let mut snapshot: SnapshotData = unsafe { core::mem::zeroed() };

    snapshot.snapshot_type = snapshot_type;
    snapshot
}

/*
 * CurrentSnapshot points to the only snapshot taken in transaction-snapshot
 * mode, and to the latest one taken in a read-committed transaction.
 * SecondarySnapshot is a snapshot that's always up-to-date as of the current
 * instant, even in transaction-snapshot mode.  It should only be used for
 * special-purpose code (say, RI checking.)  CatalogSnapshot points to an
 * MVCC snapshot intended to be used for catalog scans; we must invalidate it
 * whenever a system catalog change occurs.
 *
 * These SnapshotData structs are static to simplify memory allocation
 * (see the hack in GetSnapshotData to avoid repeated malloc/free).
 */
static mut CurrentSnapshotData: SnapshotData = snapshot_initializer(SNAPSHOT_MVCC);
static mut SecondarySnapshotData: SnapshotData = snapshot_initializer(SNAPSHOT_MVCC);
static mut CatalogSnapshotData: SnapshotData = snapshot_initializer(SNAPSHOT_MVCC);
#[unsafe(no_mangle)]
pub static mut SnapshotSelfData: SnapshotData = snapshot_initializer(SNAPSHOT_SELF);
#[unsafe(no_mangle)]
pub static mut SnapshotAnyData: SnapshotData = snapshot_initializer(SNAPSHOT_ANY);
#[unsafe(no_mangle)]
pub static mut SnapshotToastData: SnapshotData = snapshot_initializer(SNAPSHOT_TOAST);

/* Pointers to valid snapshots */
static mut CurrentSnapshot: Snapshot = null_mut();
static mut SecondarySnapshot: Snapshot = null_mut();
static mut CatalogSnapshot: Snapshot = null_mut();
static mut HistoricSnapshot: Snapshot = null_mut();

/*
 * These are updated by GetSnapshotData.  We initialize them this way
 * for the convenience of TransactionIdIsInProgress: even in bootstrap
 * mode, we don't want it to say that BootstrapTransactionId is in progress.
 */
#[unsafe(no_mangle)]
pub static mut TransactionXmin: TransactionId = FirstNormalTransactionId;
#[unsafe(no_mangle)]
pub static mut RecentXmin: TransactionId = FirstNormalTransactionId;

/* (table, ctid) => (cmin, cmax) mapping during timetravel */
static mut HistoricTupleCidHash: *mut HTAB = null_mut();

/*
 * Elements of the active snapshot stack.
 *
 * Each element here accounts for exactly one active_count on SnapshotData.
 *
 * NB: the code assumes that elements in this list are in non-increasing
 * order of as_level; also, the list must be NULL-terminated.
 */
#[repr(C)]
struct ActiveSnapshotElt {
    as_snap: Snapshot,
    as_level: c_int,
    as_next: *mut ActiveSnapshotElt,
}

/* The C's layout: pointer, int and 4 bytes of padding, pointer. */
const _: () = assert!(size_of::<ActiveSnapshotElt>() == 24);
const _: () = assert!(offset_of!(ActiveSnapshotElt, as_level) == 8);
const _: () = assert!(offset_of!(ActiveSnapshotElt, as_next) == 16);

/* Top of the stack of active snapshots */
static mut ActiveSnapshot: *mut ActiveSnapshotElt = null_mut();

/*
 * Currently registered Snapshots.  Ordered in a heap by xmin, so that we can
 * quickly find the one with lowest xmin, to advance our MyProc->xmin.
 */
static mut RegisteredSnapshots: pairingheap = pairingheap {
    ph_compare: Some(xmin_cmp),
    ph_arg: null_mut(),
    ph_root: null_mut(),
};

/* first GetTransactionSnapshot call in a transaction? */
#[unsafe(no_mangle)]
pub static mut FirstSnapshotSet: bool = false;

/*
 * Remember the serializable transaction snapshot, if any.  We cannot trust
 * FirstSnapshotSet in combination with IsolationUsesXactSnapshot(), because
 * GUC may be reset before us, changing the value of IsolationUsesXactSnapshot.
 */
static mut FirstXactSnapshot: Snapshot = null_mut();

/* Define pathname of exported-snapshot files */
const SNAPSHOT_EXPORT_DIR: &CStr = c"pg_snapshots";

/*
 * SNAPSHOT_EXPORT_DIR "/%08X-%08X-%d", SNAPSHOT_EXPORT_DIR "/%s": the C
 * pastes the string literals together.  A format string must be a literal,
 * so the pasted strings are written out at their uses, and checked against
 * SNAPSHOT_EXPORT_DIR here when the crate is compiled.
 */
const SNAPSHOT_EXPORT_PATH_FORMAT: &CStr = c"pg_snapshots/%08X-%08X-%d";
const SNAPSHOT_EXPORT_FILE_FORMAT: &CStr = c"pg_snapshots/%s";

/* Whether whole is the concatenation of a and b. */
const fn is_pasted(whole: &CStr, a: &CStr, b: &CStr) -> bool {
    let w = whole.to_bytes();
    let a = a.to_bytes();
    let b = b.to_bytes();
    let mut i = 0;

    if w.len() != a.len() + b.len() {
        return false;
    }
    while i < a.len() {
        if w[i] != a[i] {
            return false;
        }
        i += 1;
    }
    i = 0;
    while i < b.len() {
        if w[a.len() + i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

const _: () = assert!(is_pasted(
    SNAPSHOT_EXPORT_PATH_FORMAT,
    SNAPSHOT_EXPORT_DIR,
    c"/%08X-%08X-%d"
));
const _: () = assert!(is_pasted(
    SNAPSHOT_EXPORT_FILE_FORMAT,
    SNAPSHOT_EXPORT_DIR,
    c"/%s"
));

/* Structure holding info about exported snapshot. */
#[repr(C)]
struct ExportedSnapshot {
    snapfile: *mut c_char,
    snapshot: Snapshot,
}

const _: () = assert!(size_of::<ExportedSnapshot>() == 16);
const _: () = assert!(offset_of!(ExportedSnapshot, snapshot) == 8);

/* Current xact's exported snapshots (a list of ExportedSnapshot structs) */
static mut exportedSnapshots: *mut List = NIL;

/* ResourceOwner callbacks to track snapshot references */

static snapshot_resowner_desc: ResourceOwnerDesc = ResourceOwnerDesc {
    name: c"snapshot reference".as_ptr(),
    release_phase: RESOURCE_RELEASE_AFTER_LOCKS,
    release_priority: RELEASE_PRIO_SNAPSHOT_REFS as ResourceReleasePriority,
    ReleaseResource: Some(ResOwnerReleaseSnapshot),
    DebugPrint: None, /* the default message is fine */
};

/* Convenience wrappers over ResourceOwnerRemember/Forget */
#[inline(always)]
unsafe fn ResourceOwnerRememberSnapshot(owner: ResourceOwner, snap: Snapshot) {
    ResourceOwnerRemember(owner, PointerGetDatum(snap), &snapshot_resowner_desc);
}
#[inline(always)]
unsafe fn ResourceOwnerForgetSnapshot(owner: ResourceOwner, snap: Snapshot) {
    ResourceOwnerForget(owner, PointerGetDatum(snap), &snapshot_resowner_desc);
}

/*
 * Snapshot fields to be serialized.
 *
 * Only these fields need to be sent to the cooperating backend; the
 * remaining ones can (and must) be set by the receiver upon restore.
 */
#[repr(C)]
struct SerializedSnapshotData {
    xmin: TransactionId,
    xmax: TransactionId,
    xcnt: uint32,
    subxcnt: int32,
    suboverflowed: bool,
    takenDuringRecovery: bool,
    curcid: CommandId,
}

/*
 * The C's layout, which crosses to parallel workers byte for byte: four
 * 4-byte fields, two bools, 2 bytes of padding, curcid.
 */
const _: () = assert!(size_of::<SerializedSnapshotData>() == 24);
const _: () = assert!(offset_of!(SerializedSnapshotData, subxcnt) == 12);
const _: () = assert!(offset_of!(SerializedSnapshotData, suboverflowed) == 16);
const _: () = assert!(offset_of!(SerializedSnapshotData, takenDuringRecovery) == 17);
const _: () = assert!(offset_of!(SerializedSnapshotData, curcid) == 20);

/*
 * GetTransactionSnapshot
 *		Get the appropriate snapshot for a new query in a transaction.
 *
 * Note that the return value points at static storage that will be modified
 * by future calls and by CommandCounterIncrement().  Callers must call
 * RegisterSnapshot or PushActiveSnapshot on the returned snap before doing
 * any other non-trivial work that could invalidate it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetTransactionSnapshot() -> Snapshot {
    pg_func!(GetTransactionSnapshot);

    /*
     * Return historic snapshot if doing logical decoding.
     *
     * Historic snapshots are only usable for catalog access, not for
     * general-purpose queries.  The caller is responsible for ensuring that
     * the snapshot is used correctly! (PostgreSQL code never calls this
     * during logical decoding, but extensions can do it.)
     */
    if HistoricSnapshotActive() {
        /*
         * We'll never need a non-historic transaction snapshot in this
         * (sub-)transaction, so there's no need to be careful to set one up
         * for later calls to GetTransactionSnapshot().
         */
        Assert!(!FirstSnapshotSet);
        return HistoricSnapshot;
    }

    /* First call in transaction? */
    if !FirstSnapshotSet {
        /*
         * Don't allow catalog snapshot to be older than xact snapshot.  Must
         * do this first to allow the empty-heap Assert to succeed.
         */
        InvalidateCatalogSnapshot();

        Assert!(pairingheap_is_empty(&raw const RegisteredSnapshots));
        Assert!(FirstXactSnapshot.is_null());

        if IsInParallelMode() {
            elog!(
                ERROR,
                "cannot take query snapshot during a parallel operation"
            );
        }

        /*
         * In transaction-snapshot mode, the first snapshot must live until
         * end of xact regardless of what the caller does with it, so we must
         * make a copy of it rather than returning CurrentSnapshotData
         * directly.  Furthermore, if we're running in serializable mode,
         * predicate.c needs to wrap the snapshot fetch in its own processing.
         */
        if IsolationUsesXactSnapshot() {
            /* First, create the snapshot in CurrentSnapshotData */
            if IsolationIsSerializable() {
                CurrentSnapshot = GetSerializableTransactionSnapshot(&raw mut CurrentSnapshotData);
            } else {
                CurrentSnapshot = GetSnapshotData(&raw mut CurrentSnapshotData);
            }
            /* Make a saved copy */
            CurrentSnapshot = CopySnapshot(CurrentSnapshot);
            FirstXactSnapshot = CurrentSnapshot;
            /* Mark it as "registered" in FirstXactSnapshot */
            (*FirstXactSnapshot).regd_count += 1;
            pairingheap_add(
                &raw mut RegisteredSnapshots,
                &raw mut (*FirstXactSnapshot).ph_node,
            );
        } else {
            CurrentSnapshot = GetSnapshotData(&raw mut CurrentSnapshotData);
        }

        FirstSnapshotSet = true;
        return CurrentSnapshot;
    }

    if IsolationUsesXactSnapshot() {
        return CurrentSnapshot;
    }

    /* Don't allow catalog snapshot to be older than xact snapshot. */
    InvalidateCatalogSnapshot();

    CurrentSnapshot = GetSnapshotData(&raw mut CurrentSnapshotData);

    CurrentSnapshot
}

/*
 * GetLatestSnapshot
 *		Get a snapshot that is up-to-date as of the current instant,
 *		even if we are executing in transaction-snapshot mode.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetLatestSnapshot() -> Snapshot {
    pg_func!(GetLatestSnapshot);

    /*
     * We might be able to relax this, but nothing that could otherwise work
     * needs it.
     */
    if IsInParallelMode() {
        elog!(
            ERROR,
            "cannot update SecondarySnapshot during a parallel operation"
        );
    }

    /*
     * So far there are no cases requiring support for GetLatestSnapshot()
     * during logical decoding, but it wouldn't be hard to add if required.
     */
    Assert!(!HistoricSnapshotActive());

    /* If first call in transaction, go ahead and set the xact snapshot */
    if !FirstSnapshotSet {
        return GetTransactionSnapshot();
    }

    SecondarySnapshot = GetSnapshotData(&raw mut SecondarySnapshotData);

    SecondarySnapshot
}

/*
 * GetCatalogSnapshot
 *		Get a snapshot that is sufficiently up-to-date for scan of the
 *		system catalog with the specified OID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetCatalogSnapshot(relid: Oid) -> Snapshot {
    /*
     * Return historic snapshot while we're doing logical decoding, so we can
     * see the appropriate state of the catalog.
     *
     * This is the primary reason for needing to reset the system caches after
     * finishing decoding.
     */
    if HistoricSnapshotActive() {
        return HistoricSnapshot;
    }

    GetNonHistoricCatalogSnapshot(relid)
}

/*
 * GetNonHistoricCatalogSnapshot
 *		Get a snapshot that is sufficiently up-to-date for scan of the system
 *		catalog with the specified OID, even while historic snapshots are set
 *		up.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetNonHistoricCatalogSnapshot(relid: Oid) -> Snapshot {
    /*
     * If the caller is trying to scan a relation that has no syscache, no
     * catcache invalidations will be sent when it is updated.  For a few key
     * relations, snapshot invalidations are sent instead.  If we're trying to
     * scan a relation for which neither catcache nor snapshot invalidations
     * are sent, we must refresh the snapshot every time.
     */
    if !CatalogSnapshot.is_null()
        && !RelationInvalidatesSnapshotsOnly(relid)
        && !RelationHasSysCache(relid)
    {
        InvalidateCatalogSnapshot();
    }

    if CatalogSnapshot.is_null() {
        /* Get new snapshot. */
        CatalogSnapshot = GetSnapshotData(&raw mut CatalogSnapshotData);

        /*
         * Make sure the catalog snapshot will be accounted for in decisions
         * about advancing PGPROC->xmin.  We could apply RegisterSnapshot, but
         * that would result in making a physical copy, which is overkill; and
         * it would also create a dependency on some resource owner, which we
         * do not want for reasons explained at the head of this file. Instead
         * just shove the CatalogSnapshot into the pairing heap manually. This
         * has to be reversed in InvalidateCatalogSnapshot, of course.
         *
         * NB: it had better be impossible for this to throw error, since the
         * CatalogSnapshot pointer is already valid.
         */
        pairingheap_add(
            &raw mut RegisteredSnapshots,
            &raw mut (*CatalogSnapshot).ph_node,
        );
    }

    CatalogSnapshot
}

/*
 * InvalidateCatalogSnapshot
 *		Mark the current catalog snapshot, if any, as invalid
 *
 * We could change this API to allow the caller to provide more fine-grained
 * invalidation details, so that a change to relation A wouldn't prevent us
 * from using our cached snapshot to scan relation B, but so far there's no
 * evidence that the CPU cycles we spent tracking such fine details would be
 * well-spent.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InvalidateCatalogSnapshot() {
    if !CatalogSnapshot.is_null() {
        pairingheap_remove(
            &raw mut RegisteredSnapshots,
            &raw mut (*CatalogSnapshot).ph_node,
        );
        CatalogSnapshot = null_mut();
        SnapshotResetXmin();
        INJECTION_POINT(c"invalidate-catalog-snapshot-end".as_ptr(), null_mut());
    }
}

/*
 * InvalidateCatalogSnapshotConditionally
 *		Drop catalog snapshot if it's the only one we have
 *
 * This is called when we are about to wait for client input, so we don't
 * want to continue holding the catalog snapshot if it might mean that the
 * global xmin horizon can't advance.  However, if there are other snapshots
 * still active or registered, the catalog snapshot isn't likely to be the
 * oldest one, so we might as well keep it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InvalidateCatalogSnapshotConditionally() {
    if !CatalogSnapshot.is_null()
        && ActiveSnapshot.is_null()
        && pairingheap_is_singular(&raw const RegisteredSnapshots)
    {
        InvalidateCatalogSnapshot();
    }
}

/*
 * SnapshotSetCommandId
 *		Propagate CommandCounterIncrement into the static snapshots, if set
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SnapshotSetCommandId(curcid: CommandId) {
    if !FirstSnapshotSet {
        return;
    }

    if !CurrentSnapshot.is_null() {
        (*CurrentSnapshot).curcid = curcid;
    }
    if !SecondarySnapshot.is_null() {
        (*SecondarySnapshot).curcid = curcid;
    }
    /* Should we do the same with CatalogSnapshot? */
}

/*
 * SetTransactionSnapshot
 *		Set the transaction's snapshot from an imported MVCC snapshot.
 *
 * Note that this is very closely tied to GetTransactionSnapshot --- it
 * must take care of all the same considerations as the first-snapshot case
 * in GetTransactionSnapshot.
 */
unsafe fn SetTransactionSnapshot(
    sourcesnap: Snapshot,
    sourcevxid: *mut VirtualTransactionId,
    sourcepid: c_int,
    sourceproc: *mut PGPROC,
) {
    pg_func!(SetTransactionSnapshot);

    /* Caller should have checked this already */
    Assert!(!FirstSnapshotSet);

    /* Better do this to ensure following Assert succeeds. */
    InvalidateCatalogSnapshot();

    Assert!(pairingheap_is_empty(&raw const RegisteredSnapshots));
    Assert!(FirstXactSnapshot.is_null());
    Assert!(!HistoricSnapshotActive());

    /*
     * Even though we are not going to use the snapshot it computes, we must
     * call GetSnapshotData, for two reasons: (1) to be sure that
     * CurrentSnapshotData's XID arrays have been allocated, and (2) to update
     * the state for GlobalVis*.
     */
    CurrentSnapshot = GetSnapshotData(&raw mut CurrentSnapshotData);

    /*
     * Now copy appropriate fields from the source snapshot.
     */
    (*CurrentSnapshot).xmin = (*sourcesnap).xmin;
    (*CurrentSnapshot).xmax = (*sourcesnap).xmax;
    (*CurrentSnapshot).xcnt = (*sourcesnap).xcnt;
    Assert!((*sourcesnap).xcnt <= GetMaxSnapshotXidCount() as uint32);
    if (*sourcesnap).xcnt > 0 {
        memcpy(
            (*CurrentSnapshot).xip as *mut c_void,
            (*sourcesnap).xip as *const c_void,
            ((*sourcesnap).xcnt as Size).wrapping_mul(size_of::<TransactionId>()),
        );
    }
    (*CurrentSnapshot).subxcnt = (*sourcesnap).subxcnt;
    Assert!((*sourcesnap).subxcnt <= GetMaxSnapshotSubxidCount());
    if (*sourcesnap).subxcnt > 0 {
        memcpy(
            (*CurrentSnapshot).subxip as *mut c_void,
            (*sourcesnap).subxip as *const c_void,
            ((*sourcesnap).subxcnt as Size).wrapping_mul(size_of::<TransactionId>()),
        );
    }
    (*CurrentSnapshot).suboverflowed = (*sourcesnap).suboverflowed;
    (*CurrentSnapshot).takenDuringRecovery = (*sourcesnap).takenDuringRecovery;
    /* NB: curcid should NOT be copied, it's a local matter */

    (*CurrentSnapshot).snapXactCompletionCount = 0;

    /*
     * Now we have to fix what GetSnapshotData did with MyProc->xmin and
     * TransactionXmin.  There is a race condition: to make sure we are not
     * causing the global xmin to go backwards, we have to test that the
     * source transaction is still running, and that has to be done
     * atomically. So let procarray.c do it.
     *
     * Note: in serializable mode, predicate.c will do this a second time. It
     * doesn't seem worth contorting the logic here to avoid two calls,
     * especially since it's not clear that predicate.c *must* do this.
     */
    if !sourceproc.is_null() {
        if !ProcArrayInstallRestoredXmin((*CurrentSnapshot).xmin, sourceproc) {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!("could not import the requested snapshot"),
                errdetail!("The source transaction is not running anymore.")
            );
        }
    } else if !ProcArrayInstallImportedXmin((*CurrentSnapshot).xmin, sourcevxid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("could not import the requested snapshot"),
            errdetail!(
                "The source process with PID %d is not running anymore.",
                sourcepid
            )
        );
    }

    /*
     * In transaction-snapshot mode, the first snapshot must live until end of
     * xact, so we must make a copy of it.  Furthermore, if we're running in
     * serializable mode, predicate.c needs to do its own processing.
     */
    if IsolationUsesXactSnapshot() {
        if IsolationIsSerializable() {
            SetSerializableTransactionSnapshot(CurrentSnapshot, sourcevxid, sourcepid);
        }
        /* Make a saved copy */
        CurrentSnapshot = CopySnapshot(CurrentSnapshot);
        FirstXactSnapshot = CurrentSnapshot;
        /* Mark it as "registered" in FirstXactSnapshot */
        (*FirstXactSnapshot).regd_count += 1;
        pairingheap_add(
            &raw mut RegisteredSnapshots,
            &raw mut (*FirstXactSnapshot).ph_node,
        );
    }

    FirstSnapshotSet = true;
}

/*
 * CopySnapshot
 *		Copy the given snapshot.
 *
 * The copy is palloc'd in TopTransactionContext and has initial refcounts set
 * to 0.  The returned snapshot has the copied flag set.
 */
unsafe fn CopySnapshot(snapshot: Snapshot) -> Snapshot {
    let newsnap: Snapshot;
    let subxipoff: Size;
    let mut size: Size;

    Assert!(snapshot != InvalidSnapshot);

    /* We allocate any XID arrays needed in the same palloc block. */
    subxipoff = size_of::<SnapshotData>()
        .wrapping_add(((*snapshot).xcnt as Size).wrapping_mul(size_of::<TransactionId>()));
    size = subxipoff;
    if (*snapshot).subxcnt > 0 {
        size = size
            .wrapping_add(((*snapshot).subxcnt as Size).wrapping_mul(size_of::<TransactionId>()));
    }

    newsnap = MemoryContextAlloc(TopTransactionContext, size) as Snapshot;
    memcpy(
        newsnap as *mut c_void,
        snapshot as *const c_void,
        size_of::<SnapshotData>(),
    );

    (*newsnap).regd_count = 0;
    (*newsnap).active_count = 0;
    (*newsnap).copied = true;
    (*newsnap).snapXactCompletionCount = 0;

    /* setup XID array */
    if (*snapshot).xcnt > 0 {
        (*newsnap).xip = newsnap.add(1) as *mut TransactionId;
        memcpy(
            (*newsnap).xip as *mut c_void,
            (*snapshot).xip as *const c_void,
            ((*snapshot).xcnt as Size).wrapping_mul(size_of::<TransactionId>()),
        );
    } else {
        (*newsnap).xip = null_mut();
    }

    /*
     * Setup subXID array. Don't bother to copy it if it had overflowed,
     * though, because it's not used anywhere in that case. Except if it's a
     * snapshot taken during recovery; all the top-level XIDs are in subxip as
     * well in that case, so we mustn't lose them.
     */
    if (*snapshot).subxcnt > 0 && (!(*snapshot).suboverflowed || (*snapshot).takenDuringRecovery) {
        (*newsnap).subxip = (newsnap as *mut c_char).add(subxipoff) as *mut TransactionId;
        memcpy(
            (*newsnap).subxip as *mut c_void,
            (*snapshot).subxip as *const c_void,
            ((*snapshot).subxcnt as Size).wrapping_mul(size_of::<TransactionId>()),
        );
    } else {
        (*newsnap).subxip = null_mut();
    }

    newsnap
}

/*
 * FreeSnapshot
 *		Free the memory associated with a snapshot.
 */
unsafe fn FreeSnapshot(snapshot: Snapshot) {
    Assert!((*snapshot).regd_count == 0);
    Assert!((*snapshot).active_count == 0);
    Assert!((*snapshot).copied);

    pfree(snapshot as *mut c_void);
}

/*
 * PushActiveSnapshot
 *		Set the given snapshot as the current active snapshot
 *
 * If the passed snapshot is a statically-allocated one, or it is possibly
 * subject to a future command counter update, create a new long-lived copy
 * with active refcount=1.  Otherwise, only increment the refcount.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PushActiveSnapshot(snapshot: Snapshot) {
    PushActiveSnapshotWithLevel(snapshot, GetCurrentTransactionNestLevel());
}

/*
 * PushActiveSnapshotWithLevel
 *		Set the given snapshot as the current active snapshot
 *
 * Same as PushActiveSnapshot except that caller can specify the
 * transaction nesting level that "owns" the snapshot.  This level
 * must not be deeper than the current top of the snapshot stack.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PushActiveSnapshotWithLevel(snapshot: Snapshot, snap_level: c_int) {
    let newactive: *mut ActiveSnapshotElt;

    Assert!(snapshot != InvalidSnapshot);
    Assert!(ActiveSnapshot.is_null() || snap_level >= (*ActiveSnapshot).as_level);

    newactive = MemoryContextAlloc(TopTransactionContext, size_of::<ActiveSnapshotElt>())
        as *mut ActiveSnapshotElt;

    /*
     * Checking SecondarySnapshot is probably useless here, but it seems
     * better to be sure.
     */
    if snapshot == CurrentSnapshot || snapshot == SecondarySnapshot || !(*snapshot).copied {
        (*newactive).as_snap = CopySnapshot(snapshot);
    } else {
        (*newactive).as_snap = snapshot;
    }

    (*newactive).as_next = ActiveSnapshot;
    (*newactive).as_level = snap_level;

    (*(*newactive).as_snap).active_count += 1;

    ActiveSnapshot = newactive;
}

/*
 * PushCopiedSnapshot
 *		As above, except forcibly copy the presented snapshot.
 *
 * This should be used when the ActiveSnapshot has to be modifiable, for
 * example if the caller intends to call UpdateActiveSnapshotCommandId.
 * The new snapshot will be released when popped from the stack.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PushCopiedSnapshot(snapshot: Snapshot) {
    PushActiveSnapshot(CopySnapshot(snapshot));
}

/*
 * UpdateActiveSnapshotCommandId
 *
 * Update the current CID of the active snapshot.  This can only be applied
 * to a snapshot that is not referenced elsewhere.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn UpdateActiveSnapshotCommandId() {
    pg_func!(UpdateActiveSnapshotCommandId);
    let save_curcid: CommandId;
    let curcid: CommandId;

    Assert!(!ActiveSnapshot.is_null());
    Assert!((*(*ActiveSnapshot).as_snap).active_count == 1);
    Assert!((*(*ActiveSnapshot).as_snap).regd_count == 0);

    /*
     * Don't allow modification of the active snapshot during parallel
     * operation.  We share the snapshot to worker backends at the beginning
     * of parallel operation, so any change to the snapshot can lead to
     * inconsistencies.  We have other defenses against
     * CommandCounterIncrement, but there are a few places that call this
     * directly, so we put an additional guard here.
     */
    save_curcid = (*(*ActiveSnapshot).as_snap).curcid;
    curcid = GetCurrentCommandId(false);
    if IsInParallelMode() && save_curcid != curcid {
        elog!(
            ERROR,
            "cannot modify commandid in active snapshot during a parallel operation"
        );
    }
    (*(*ActiveSnapshot).as_snap).curcid = curcid;
}

/*
 * PopActiveSnapshot
 *
 * Remove the topmost snapshot from the active snapshot stack, decrementing the
 * reference count, and free it if this was the last reference.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PopActiveSnapshot() {
    let newstack: *mut ActiveSnapshotElt;

    newstack = (*ActiveSnapshot).as_next;

    Assert!((*(*ActiveSnapshot).as_snap).active_count > 0);

    (*(*ActiveSnapshot).as_snap).active_count -= 1;

    if (*(*ActiveSnapshot).as_snap).active_count == 0
        && (*(*ActiveSnapshot).as_snap).regd_count == 0
    {
        FreeSnapshot((*ActiveSnapshot).as_snap);
    }

    pfree(ActiveSnapshot as *mut c_void);
    ActiveSnapshot = newstack;

    SnapshotResetXmin();
}

/*
 * GetActiveSnapshot
 *		Return the topmost snapshot in the Active stack.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetActiveSnapshot() -> Snapshot {
    Assert!(!ActiveSnapshot.is_null());

    (*ActiveSnapshot).as_snap
}

/*
 * ActiveSnapshotSet
 *		Return whether there is at least one snapshot in the Active stack
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ActiveSnapshotSet() -> bool {
    !ActiveSnapshot.is_null()
}

/*
 * RegisterSnapshot
 *		Register a snapshot as being in use by the current resource owner
 *
 * If InvalidSnapshot is passed, it is not registered.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RegisterSnapshot(snapshot: Snapshot) -> Snapshot {
    if snapshot == InvalidSnapshot {
        return InvalidSnapshot;
    }

    RegisterSnapshotOnOwner(snapshot, CurrentResourceOwner)
}

/*
 * RegisterSnapshotOnOwner
 *		As above, but use the specified resource owner
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RegisterSnapshotOnOwner(
    snapshot: Snapshot,
    owner: ResourceOwner,
) -> Snapshot {
    let snap: Snapshot;

    if snapshot == InvalidSnapshot {
        return InvalidSnapshot;
    }

    /* Static snapshot?  Create a persistent copy */
    snap = if (*snapshot).copied {
        snapshot
    } else {
        CopySnapshot(snapshot)
    };

    /* and tell resowner.c about it */
    ResourceOwnerEnlarge(owner);
    (*snap).regd_count += 1;
    ResourceOwnerRememberSnapshot(owner, snap);

    if (*snap).regd_count == 1 {
        pairingheap_add(&raw mut RegisteredSnapshots, &raw mut (*snap).ph_node);
    }

    snap
}

/*
 * UnregisterSnapshot
 *
 * Decrement the reference count of a snapshot, remove the corresponding
 * reference from CurrentResourceOwner, and free the snapshot if no more
 * references remain.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn UnregisterSnapshot(snapshot: Snapshot) {
    if snapshot.is_null() {
        return;
    }

    UnregisterSnapshotFromOwner(snapshot, CurrentResourceOwner);
}

/*
 * UnregisterSnapshotFromOwner
 *		As above, but use the specified resource owner
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn UnregisterSnapshotFromOwner(snapshot: Snapshot, owner: ResourceOwner) {
    if snapshot.is_null() {
        return;
    }

    ResourceOwnerForgetSnapshot(owner, snapshot);
    UnregisterSnapshotNoOwner(snapshot);
}

unsafe fn UnregisterSnapshotNoOwner(snapshot: Snapshot) {
    Assert!((*snapshot).regd_count > 0);
    Assert!(!pairingheap_is_empty(&raw const RegisteredSnapshots));

    (*snapshot).regd_count -= 1;
    if (*snapshot).regd_count == 0 {
        pairingheap_remove(&raw mut RegisteredSnapshots, &raw mut (*snapshot).ph_node);
    }

    if (*snapshot).regd_count == 0 && (*snapshot).active_count == 0 {
        FreeSnapshot(snapshot);
        SnapshotResetXmin();
    }
}

/*
 * Comparison function for RegisteredSnapshots heap.  Snapshots are ordered
 * by xmin, so that the snapshot with smallest xmin is at the top.
 */
unsafe extern "C" fn xmin_cmp(
    a: *const pairingheap_node,
    b: *const pairingheap_node,
    _arg: *mut c_void,
) -> c_int {
    let asnap: *const SnapshotData = pairingheap_const_container!(SnapshotData, ph_node, a);
    let bsnap: *const SnapshotData = pairingheap_const_container!(SnapshotData, ph_node, b);

    if TransactionIdPrecedes((*asnap).xmin, (*bsnap).xmin) {
        1
    } else if TransactionIdFollows((*asnap).xmin, (*bsnap).xmin) {
        -1
    } else {
        0
    }
}

/*
 * SnapshotResetXmin
 *
 * If there are no more snapshots, we can reset our PGPROC->xmin to
 * InvalidTransactionId. Note we can do this without locking because we assume
 * that storing an Xid is atomic.
 *
 * Even if there are some remaining snapshots, we may be able to advance our
 * PGPROC->xmin to some degree.  This typically happens when a portal is
 * dropped.  For efficiency, we only consider recomputing PGPROC->xmin when
 * the active snapshot stack is empty; this allows us not to need to track
 * which active snapshot is oldest.
 */
unsafe fn SnapshotResetXmin() {
    let minSnapshot: Snapshot;

    if !ActiveSnapshot.is_null() {
        return;
    }

    if pairingheap_is_empty(&raw const RegisteredSnapshots) {
        /* MyProc->xmin = TransactionXmin = InvalidTransactionId; */
        TransactionXmin = InvalidTransactionId;
        (*MyProc).xmin = TransactionXmin;
        return;
    }

    minSnapshot = pairingheap_container!(
        SnapshotData,
        ph_node,
        pairingheap_first(&raw mut RegisteredSnapshots)
    );

    if TransactionIdPrecedes((*MyProc).xmin, (*minSnapshot).xmin) {
        /* MyProc->xmin = TransactionXmin = minSnapshot->xmin; */
        TransactionXmin = (*minSnapshot).xmin;
        (*MyProc).xmin = TransactionXmin;
    }
}

/*
 * AtSubCommit_Snapshot
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtSubCommit_Snapshot(level: c_int) {
    let mut active: *mut ActiveSnapshotElt;

    /*
     * Relabel the active snapshots set in this subtransaction as though they
     * are owned by the parent subxact.
     */
    active = ActiveSnapshot;
    while !active.is_null() {
        if (*active).as_level < level {
            break;
        }
        (*active).as_level = level - 1;
        active = (*active).as_next;
    }
}

/*
 * AtSubAbort_Snapshot
 *		Clean up snapshots after a subtransaction abort
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtSubAbort_Snapshot(level: c_int) {
    /* Forget the active snapshots set by this subtransaction */
    while !ActiveSnapshot.is_null() && (*ActiveSnapshot).as_level >= level {
        let next: *mut ActiveSnapshotElt;

        next = (*ActiveSnapshot).as_next;

        /*
         * Decrement the snapshot's active count.  If it's still registered or
         * marked as active by an outer subtransaction, we can't free it yet.
         */
        Assert!((*(*ActiveSnapshot).as_snap).active_count >= 1);
        (*(*ActiveSnapshot).as_snap).active_count -= 1;

        if (*(*ActiveSnapshot).as_snap).active_count == 0
            && (*(*ActiveSnapshot).as_snap).regd_count == 0
        {
            FreeSnapshot((*ActiveSnapshot).as_snap);
        }

        /* and free the stack element */
        pfree(ActiveSnapshot as *mut c_void);

        ActiveSnapshot = next;
    }

    SnapshotResetXmin();
}

/*
 * AtEOXact_Snapshot
 *		Snapshot manager's cleanup function for end of transaction
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOXact_Snapshot(isCommit: bool, resetXmin: bool) {
    pg_func!(AtEOXact_Snapshot);

    /*
     * In transaction-snapshot mode we must release our privately-managed
     * reference to the transaction snapshot.  We must remove it from
     * RegisteredSnapshots to keep the check below happy.  But we don't bother
     * to do FreeSnapshot, for two reasons: the memory will go away with
     * TopTransactionContext anyway, and if someone has left the snapshot
     * stacked as active, we don't want the code below to be chasing through a
     * dangling pointer.
     */
    if !FirstXactSnapshot.is_null() {
        Assert!((*FirstXactSnapshot).regd_count > 0);
        Assert!(!pairingheap_is_empty(&raw const RegisteredSnapshots));
        pairingheap_remove(
            &raw mut RegisteredSnapshots,
            &raw mut (*FirstXactSnapshot).ph_node,
        );
    }
    FirstXactSnapshot = null_mut();

    /*
     * If we exported any snapshots, clean them up.
     */
    if exportedSnapshots != NIL {
        let mut lc: *mut ListCell;

        /*
         * Get rid of the files.  Unlink failure is only a WARNING because (1)
         * it's too late to abort the transaction, and (2) leaving a leaked
         * file around has little real consequence anyway.
         *
         * We also need to remove the snapshots from RegisteredSnapshots to
         * prevent a warning below.
         *
         * As with the FirstXactSnapshot, we don't need to free resources of
         * the snapshot itself as it will go away with the memory context.
         */
        foreach!(lc, exportedSnapshots, {
            let esnap: *mut ExportedSnapshot = *lfirst(lc) as *mut ExportedSnapshot;

            if unlink((*esnap).snapfile) != 0 {
                elog!(
                    WARNING,
                    "could not unlink file \"%s\": %m",
                    (*esnap).snapfile
                );
            }

            pairingheap_remove(
                &raw mut RegisteredSnapshots,
                &raw mut (*(*esnap).snapshot).ph_node,
            );
        });

        exportedSnapshots = NIL;
    }

    /* Drop catalog snapshot if any */
    InvalidateCatalogSnapshot();

    /* On commit, complain about leftover snapshots */
    if isCommit {
        let mut active: *mut ActiveSnapshotElt;

        if !pairingheap_is_empty(&raw const RegisteredSnapshots) {
            elog!(WARNING, "registered snapshots seem to remain after cleanup");
        }

        /* complain about unpopped active snapshots */
        active = ActiveSnapshot;
        while !active.is_null() {
            elog!(WARNING, "snapshot %p still active", active);
            active = (*active).as_next;
        }
    }

    /*
     * And reset our state.  We don't need to free the memory explicitly --
     * it'll go away with TopTransactionContext.
     */
    ActiveSnapshot = null_mut();
    pairingheap_reset(&raw mut RegisteredSnapshots);

    CurrentSnapshot = null_mut();
    SecondarySnapshot = null_mut();

    FirstSnapshotSet = false;

    /*
     * During normal commit processing, we call ProcArrayEndTransaction() to
     * reset the MyProc->xmin. That call happens prior to the call to
     * AtEOXact_Snapshot(), so we need not touch xmin here at all.
     */
    if resetXmin {
        SnapshotResetXmin();
    }

    Assert!(resetXmin || (*MyProc).xmin == 0);
}

/*
 * ExportSnapshot
 *		Export the snapshot to a file so that other backends can import it.
 *		Returns the token (the file name) that can be used to import this
 *		snapshot.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExportSnapshot(mut snapshot: Snapshot) -> *mut c_char {
    pg_func!(ExportSnapshot);
    let topXid: TransactionId;
    let mut children: *mut TransactionId = null_mut();
    let esnap: *mut ExportedSnapshot;
    let mut nsubxids: c_int;
    let nchildren: c_int;
    let addTopXid: c_int;
    let suboverflowed: bool;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let f: *mut FILE;
    let mut i: c_int;
    let oldcxt: MemoryContext;
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut pathtmp: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

    /*
     * It's tempting to call RequireTransactionBlock here, since it's not very
     * useful to export a snapshot that will disappear immediately afterwards.
     * However, we haven't got enough information to do that, since we don't
     * know if we're at top level or not.  For example, we could be inside a
     * plpgsql function that is going to fire off other transactions via
     * dblink.  Rather than disallow perfectly legitimate usages, don't make a
     * check.
     *
     * Also note that we don't make any restriction on the transaction's
     * isolation level; however, importers must check the level if they are
     * serializable.
     */

    /*
     * Get our transaction ID if there is one, to include in the snapshot.
     */
    topXid = GetTopTransactionIdIfAny();

    /*
     * We cannot export a snapshot from a subtransaction because there's no
     * easy way for importers to verify that the same subtransaction is still
     * running.
     */
    if IsSubTransaction() {
        ereport!(
            ERROR,
            errcode(ERRCODE_ACTIVE_SQL_TRANSACTION),
            errmsg!("cannot export a snapshot from a subtransaction")
        );
    }

    /*
     * We do however allow previous committed subtransactions to exist.
     * Importers of the snapshot must see them as still running, so get their
     * XIDs to add them to the snapshot.
     */
    nchildren = xactGetCommittedChildren(&raw mut children);

    /*
     * We export a recovery snapshot's subxip whole (see below), so refuse an
     * export that no importer will accept.  This rare edge case only happens
     * when a snapshot taken during recovery is imported after its standby is
     * promoted, the importing transaction subcommits many subtransactions,
     * and then attempts to export the same snapshot a second time.
     */
    if (*snapshot).takenDuringRecovery
        && (*snapshot).subxcnt.wrapping_add(nchildren) > GetMaxSnapshotSubxidCount()
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg_plural!(
                "cannot export snapshot with %d running transaction ID",
                "cannot export snapshot with %d running transaction IDs",
                (*snapshot).subxcnt.wrapping_add(nchildren) as c_ulong,
                (*snapshot).subxcnt.wrapping_add(nchildren)
            ),
            /*
             * The singular and plural strings below are identical in English but
             * could differ in translations.
             */
            errdetail_plural!(
                "A snapshot taken during recovery is exported with every transaction ID that it treats as running, and at most %d can be stored.",
                "A snapshot taken during recovery is exported with every transaction ID that it treats as running, and at most %d can be stored.",
                GetMaxSnapshotSubxidCount() as c_ulong,
                GetMaxSnapshotSubxidCount()
            )
        );
    }

    /*
     * Generate file path for the snapshot.  We start numbering of snapshots
     * inside the transaction from 1.
     */
    /* SNAPSHOT_EXPORT_PATH_FORMAT */
    snprintf!(
        path.as_mut_ptr(),
        size_of_val(&path),
        "pg_snapshots/%08X-%08X-%d",
        (*MyProc).vxid.procNumber as c_uint,
        (*MyProc).vxid.lxid,
        list_length(exportedSnapshots).wrapping_add(1)
    );

    /*
     * Copy the snapshot into TopTransactionContext, add it to the
     * exportedSnapshots list, and mark it pseudo-registered.  We do this to
     * ensure that the snapshot's xmin is honored for the rest of the
     * transaction.
     */
    snapshot = CopySnapshot(snapshot);

    oldcxt = MemoryContextSwitchTo(TopTransactionContext);
    esnap = palloc_object::<ExportedSnapshot>();
    (*esnap).snapfile = pstrdup(path.as_ptr());
    (*esnap).snapshot = snapshot;
    exportedSnapshots = lappend(exportedSnapshots, esnap as *mut c_void);
    MemoryContextSwitchTo(oldcxt);

    (*snapshot).regd_count += 1;
    pairingheap_add(&raw mut RegisteredSnapshots, &raw mut (*snapshot).ph_node);

    /*
     * Fill buf with a text serialization of the snapshot, plus identification
     * data about this transaction.  The format expected by ImportSnapshot is
     * pretty rigid: each line must be fieldname:value.
     */
    initStringInfo(buf.as_mut_ptr());

    appendStringInfo!(
        buf.as_mut_ptr(),
        "vxid:%d/%u\n",
        (*MyProc).vxid.procNumber,
        (*MyProc).vxid.lxid
    );
    appendStringInfo!(buf.as_mut_ptr(), "pid:%d\n", MyProcPid);
    appendStringInfo!(buf.as_mut_ptr(), "dbid:%u\n", MyDatabaseId);
    appendStringInfo!(buf.as_mut_ptr(), "iso:%d\n", XactIsoLevel);
    appendStringInfo!(buf.as_mut_ptr(), "ro:%d\n", XactReadOnly as c_int);

    appendStringInfo!(buf.as_mut_ptr(), "xmin:%u\n", (*snapshot).xmin);
    appendStringInfo!(buf.as_mut_ptr(), "xmax:%u\n", (*snapshot).xmax);

    /*
     * We must include our own top transaction ID in the top-xid data, since
     * by definition we will still be running when the importing transaction
     * adopts the snapshot, but GetSnapshotData never includes our own XID in
     * the snapshot.  (There must, therefore, be enough room to add it.)
     *
     * However, it could be that our topXid is after the xmax, in which case
     * we shouldn't include it because xip[] members are expected to be before
     * xmax.  (We need not make the same check for subxip[] members, see
     * snapshot.h.)
     */
    addTopXid = if TransactionIdIsValid(topXid) && TransactionIdPrecedes(topXid, (*snapshot).xmax) {
        1
    } else {
        0
    };
    appendStringInfo!(
        buf.as_mut_ptr(),
        "xcnt:%d\n",
        (*snapshot).xcnt.wrapping_add(addTopXid as uint32) as c_int
    );
    i = 0;
    while (i as uint32) < (*snapshot).xcnt {
        appendStringInfo!(
            buf.as_mut_ptr(),
            "xip:%u\n",
            *(*snapshot).xip.add(i as usize)
        );
        i += 1;
    }
    if addTopXid != 0 {
        appendStringInfo!(buf.as_mut_ptr(), "xip:%u\n", topXid);
    }

    /*
     * Similarly, we add our subcommitted child XIDs to the subxid data.
     *
     * Report overflow when the snapshot overflowed, and also when our subxids
     * won't fit in what a snapshot can hold.  For a snapshot taken outside
     * recovery, claiming overflow is always safe, since it just makes
     * importers fall back on pg_subtrans.
     */
    nsubxids = (*snapshot).subxcnt.wrapping_add(nchildren);
    suboverflowed = (*snapshot).suboverflowed || nsubxids > GetMaxSnapshotSubxidCount();

    /*
     * Ignore the subxid array if it has overflowed, unless the snapshot was
     * taken during recovery - in that case, top-level XIDs are in subxip as
     * well, and we mustn't lose them.
     */
    if suboverflowed && !(*snapshot).takenDuringRecovery {
        nsubxids = 0;
    }

    appendStringInfo!(buf.as_mut_ptr(), "sof:%u\n", suboverflowed as c_uint);
    appendStringInfo!(buf.as_mut_ptr(), "sxcnt:%d\n", nsubxids);
    if nsubxids > 0 {
        i = 0;
        while i < (*snapshot).subxcnt {
            appendStringInfo!(
                buf.as_mut_ptr(),
                "sxp:%u\n",
                *(*snapshot).subxip.add(i as usize)
            );
            i += 1;
        }
        i = 0;
        while i < nchildren {
            appendStringInfo!(buf.as_mut_ptr(), "sxp:%u\n", *children.add(i as usize));
            i += 1;
        }
    }
    appendStringInfo!(
        buf.as_mut_ptr(),
        "rec:%u\n",
        (*snapshot).takenDuringRecovery as c_uint
    );

    /*
     * Now write the text representation into a file.  We first write to a
     * ".tmp" filename, and rename to final filename if no error.  This
     * ensures that no other backend can read an incomplete file
     * (ImportSnapshot won't allow it because of its valid-characters check).
     */
    snprintf!(
        pathtmp.as_mut_ptr(),
        size_of_val(&pathtmp),
        "%s.tmp",
        path.as_ptr()
    );
    f = AllocateFile(pathtmp.as_ptr(), PG_BINARY_W.as_ptr());
    if f.is_null() {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not create file \"%s\": %m", pathtmp.as_ptr())
        );
    }

    if fwrite(
        (*buf.as_ptr()).data as *const c_void,
        (*buf.as_ptr()).len as _,
        1,
        f,
    ) != 1
    {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not write to file \"%s\": %m", pathtmp.as_ptr())
        );
    }

    /* no fsync() since file need not survive a system crash */

    if FreeFile(f) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not write to file \"%s\": %m", pathtmp.as_ptr())
        );
    }

    /*
     * Now that we have written everything into a .tmp file, rename the file
     * to remove the .tmp suffix.
     */
    if rename(pathtmp.as_ptr(), path.as_ptr()) < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!(
                "could not rename file \"%s\" to \"%s\": %m",
                pathtmp.as_ptr(),
                path.as_ptr()
            )
        );
    }

    /*
     * The basename of the file is what we return from pg_export_snapshot().
     * It's already in path in a textual format and we know that the path
     * starts with SNAPSHOT_EXPORT_DIR.  Skip over the prefix and the slash
     * and pstrdup it so as not to return the address of a local variable.
     */
    pstrdup(
        path.as_ptr()
            .add(strlen(SNAPSHOT_EXPORT_DIR.as_ptr()))
            .add(1),
    )
}

/*
 * pg_export_snapshot
 *		SQL-callable wrapper for ExportSnapshot.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_export_snapshot(_fcinfo: FunctionCallInfo) -> Datum {
    let snapshotName: *mut c_char;

    snapshotName = ExportSnapshot(GetActiveSnapshot());
    PointerGetDatum(cstring_to_text(snapshotName))
}

/*
 * Parsing subroutines for ImportSnapshot: parse a line with the given
 * prefix followed by a value, and advance *s to the next line.  The
 * filename is provided for use in error messages.
 */
unsafe fn parseIntFromText(
    prefix: *const c_char,
    s: *mut *mut c_char,
    filename: *const c_char,
) -> c_int {
    pg_func!(parseIntFromText);
    let mut ptr: *mut c_char = *s;
    let prefixlen: c_int = strlen(prefix) as c_int;
    let mut val: c_int = 0;

    if strncmp(ptr, prefix, prefixlen as usize) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("invalid snapshot data in file \"%s\"", filename)
        );
    }
    ptr = ptr.offset(prefixlen as isize);
    if sscanf(ptr, c"%d".as_ptr(), &raw mut val) != 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("invalid snapshot data in file \"%s\"", filename)
        );
    }
    ptr = strchr(ptr, b'\n' as c_int);
    if ptr.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("invalid snapshot data in file \"%s\"", filename)
        );
    }
    *s = ptr.add(1);
    val
}

unsafe fn parseXidFromText(
    prefix: *const c_char,
    s: *mut *mut c_char,
    filename: *const c_char,
) -> TransactionId {
    pg_func!(parseXidFromText);
    let mut ptr: *mut c_char = *s;
    let prefixlen: c_int = strlen(prefix) as c_int;
    let mut val: TransactionId = 0;

    if strncmp(ptr, prefix, prefixlen as usize) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("invalid snapshot data in file \"%s\"", filename)
        );
    }
    ptr = ptr.offset(prefixlen as isize);
    if sscanf(ptr, c"%u".as_ptr(), &raw mut val) != 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("invalid snapshot data in file \"%s\"", filename)
        );
    }
    ptr = strchr(ptr, b'\n' as c_int);
    if ptr.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("invalid snapshot data in file \"%s\"", filename)
        );
    }
    *s = ptr.add(1);
    val
}

unsafe fn parseVxidFromText(
    prefix: *const c_char,
    s: *mut *mut c_char,
    filename: *const c_char,
    vxid: *mut VirtualTransactionId,
) {
    pg_func!(parseVxidFromText);
    let mut ptr: *mut c_char = *s;
    let prefixlen: c_int = strlen(prefix) as c_int;

    if strncmp(ptr, prefix, prefixlen as usize) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("invalid snapshot data in file \"%s\"", filename)
        );
    }
    ptr = ptr.offset(prefixlen as isize);
    if sscanf(
        ptr,
        c"%d/%u".as_ptr(),
        &raw mut (*vxid).procNumber,
        &raw mut (*vxid).localTransactionId,
    ) != 2
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("invalid snapshot data in file \"%s\"", filename)
        );
    }
    ptr = strchr(ptr, b'\n' as c_int);
    if ptr.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("invalid snapshot data in file \"%s\"", filename)
        );
    }
    *s = ptr.add(1);
}

/*
 * ImportSnapshot
 *		Import a previously exported snapshot.  The argument should be a
 *		filename in SNAPSHOT_EXPORT_DIR.  Load the snapshot from that file.
 *		This is called by "SET TRANSACTION SNAPSHOT 'foo'".
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ImportSnapshot(idstr: *const c_char) {
    pg_func!(ImportSnapshot);
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let f: *mut FILE;
    let mut stat_buf = MaybeUninit::<stat>::uninit();
    let mut filebuf: *mut c_char;
    let mut xcnt: c_int;
    let mut i: c_int;
    let mut src_vxid = MaybeUninit::<VirtualTransactionId>::uninit();
    let src_pid: c_int;
    let src_dbid: Oid;
    let src_isolevel: c_int;
    let src_readonly: bool;
    /* uninitialized in the C */
    let mut snapshot: SnapshotData = core::mem::zeroed();

    /*
     * Must be at top level of a fresh transaction.  Note in particular that
     * we check we haven't acquired an XID --- if we have, it's conceivable
     * that the snapshot would show it as not running, making for very screwy
     * behavior.
     */
    if FirstSnapshotSet || GetTopTransactionIdIfAny() != InvalidTransactionId || IsSubTransaction()
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_ACTIVE_SQL_TRANSACTION),
            errmsg!("SET TRANSACTION SNAPSHOT must be called before any query")
        );
    }

    /*
     * If we are in read committed mode then the next query would execute with
     * a new snapshot thus making this function call quite useless.
     */
    if !IsolationUsesXactSnapshot() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "a snapshot-importing transaction must have isolation level SERIALIZABLE or REPEATABLE READ"
            )
        );
    }

    /*
     * Verify the identifier: only 0-9, A-F and hyphens are allowed.  We do
     * this mainly to prevent reading arbitrary files.
     */
    if strspn(idstr, c"0123456789ABCDEF-".as_ptr()) != strlen(idstr) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid snapshot identifier: \"%s\"", idstr)
        );
    }

    /* OK, read the file */
    /* SNAPSHOT_EXPORT_FILE_FORMAT */
    snprintf!(
        path.as_mut_ptr(),
        MAXPGPATH as usize,
        "pg_snapshots/%s",
        idstr
    );

    f = AllocateFile(path.as_ptr(), PG_BINARY_R.as_ptr());
    if f.is_null() {
        /*
         * If file is missing while identifier has a correct format, avoid
         * system errors.
         */
        if *errno() == ENOENT {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!("snapshot \"%s\" does not exist", idstr)
            );
        } else {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not open file \"%s\" for reading: %m", path.as_ptr())
            );
        }
    }

    /* get the size of the file so that we know how much memory we need */
    if fstat(fileno(f), stat_buf.as_mut_ptr()) != 0 {
        elog!(ERROR, "could not stat file \"%s\": %m", path.as_ptr());
    }

    /* and read the file into a palloc'd string */
    filebuf = palloc(((*stat_buf.as_ptr()).st_size.wrapping_add(1)) as Size) as *mut c_char;
    if fread(
        filebuf as *mut c_void,
        (*stat_buf.as_ptr()).st_size as _,
        1,
        f,
    ) != 1
    {
        elog!(ERROR, "could not read file \"%s\": %m", path.as_ptr());
    }

    *filebuf.offset((*stat_buf.as_ptr()).st_size as isize) = b'\0' as c_char;

    FreeFile(f);

    /*
     * Construct a snapshot struct by parsing the file content.
     */
    memset(
        &raw mut snapshot as *mut c_void,
        0,
        size_of::<SnapshotData>(),
    );

    parseVxidFromText(
        c"vxid:".as_ptr(),
        &raw mut filebuf,
        path.as_ptr(),
        src_vxid.as_mut_ptr(),
    );
    src_pid = parseIntFromText(c"pid:".as_ptr(), &raw mut filebuf, path.as_ptr());
    /* we abuse parseXidFromText a bit here ... */
    src_dbid = parseXidFromText(c"dbid:".as_ptr(), &raw mut filebuf, path.as_ptr());
    src_isolevel = parseIntFromText(c"iso:".as_ptr(), &raw mut filebuf, path.as_ptr());
    src_readonly = parseIntFromText(c"ro:".as_ptr(), &raw mut filebuf, path.as_ptr()) != 0;

    snapshot.snapshot_type = SNAPSHOT_MVCC;

    snapshot.xmin = parseXidFromText(c"xmin:".as_ptr(), &raw mut filebuf, path.as_ptr());
    snapshot.xmax = parseXidFromText(c"xmax:".as_ptr(), &raw mut filebuf, path.as_ptr());

    xcnt = parseIntFromText(c"xcnt:".as_ptr(), &raw mut filebuf, path.as_ptr());
    snapshot.xcnt = xcnt as uint32;

    /* sanity-check the xid count before palloc */
    if xcnt < 0 || xcnt > GetMaxSnapshotXidCount() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("invalid snapshot data in file \"%s\"", path.as_ptr())
        );
    }

    snapshot.xip =
        palloc((xcnt as Size).wrapping_mul(size_of::<TransactionId>())) as *mut TransactionId;
    i = 0;
    while i < xcnt {
        *snapshot.xip.add(i as usize) =
            parseXidFromText(c"xip:".as_ptr(), &raw mut filebuf, path.as_ptr());
        i += 1;
    }

    snapshot.suboverflowed =
        parseIntFromText(c"sof:".as_ptr(), &raw mut filebuf, path.as_ptr()) != 0;
    xcnt = parseIntFromText(c"sxcnt:".as_ptr(), &raw mut filebuf, path.as_ptr());
    snapshot.subxcnt = xcnt;
    snapshot.subxip = null_mut();

    if snapshot.subxcnt != 0 {
        /* sanity-check the xid count before palloc */
        if xcnt < 0 || xcnt > GetMaxSnapshotSubxidCount() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("invalid snapshot data in file \"%s\"", path.as_ptr())
            );
        }

        snapshot.subxip =
            palloc((xcnt as Size).wrapping_mul(size_of::<TransactionId>())) as *mut TransactionId;
        i = 0;
        while i < xcnt {
            *snapshot.subxip.add(i as usize) =
                parseXidFromText(c"sxp:".as_ptr(), &raw mut filebuf, path.as_ptr());
            i += 1;
        }
    }

    snapshot.takenDuringRecovery =
        parseIntFromText(c"rec:".as_ptr(), &raw mut filebuf, path.as_ptr()) != 0;

    /*
     * Do some additional sanity checking, just to protect ourselves.  We
     * don't trouble to check the array elements, just the most critical
     * fields.
     */
    if !VirtualTransactionIdIsValid(*src_vxid.as_ptr())
        || !OidIsValid(src_dbid)
        || !TransactionIdIsNormal(snapshot.xmin)
        || !TransactionIdIsNormal(snapshot.xmax)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("invalid snapshot data in file \"%s\"", path.as_ptr())
        );
    }

    /*
     * If we're serializable, the source transaction must be too, otherwise
     * predicate.c has problems (SxactGlobalXmin could go backwards).  Also, a
     * non-read-only transaction can't adopt a snapshot from a read-only
     * transaction, as predicate.c handles the cases very differently.
     */
    if IsolationIsSerializable() {
        if src_isolevel != XACT_SERIALIZABLE {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "a serializable transaction cannot import a snapshot from a non-serializable transaction"
                )
            );
        }
        if src_readonly && !XactReadOnly {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "a non-read-only serializable transaction cannot import a snapshot from a read-only transaction"
                )
            );
        }
    }

    /*
     * We cannot import a snapshot that was taken in a different database,
     * because vacuum calculates OldestXmin on a per-database basis; so the
     * source transaction's xmin doesn't protect us from data loss.  This
     * restriction could be removed if the source transaction were to mark its
     * xmin as being globally applicable.  But that would require some
     * additional syntax, since that has to be known when the snapshot is
     * initially taken.  (See pgsql-hackers discussion of 2011-10-21.)
     */
    if src_dbid != MyDatabaseId {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot import a snapshot from a different database")
        );
    }

    /* OK, install the snapshot */
    SetTransactionSnapshot(
        &raw mut snapshot,
        src_vxid.as_mut_ptr(),
        src_pid,
        null_mut(),
    );
}

/*
 * XactHasExportedSnapshots
 *		Test whether current transaction has exported any snapshots.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XactHasExportedSnapshots() -> bool {
    exportedSnapshots != NIL
}

/*
 * DeleteAllExportedSnapshotFiles
 *		Clean up any files that have been left behind by a crashed backend
 *		that had exported snapshots before it died.
 *
 * This should be called during database startup or crash recovery.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DeleteAllExportedSnapshotFiles() {
    pg_func!(DeleteAllExportedSnapshotFiles);
    let mut buf: [c_char; MAXPGPATH as usize + SNAPSHOT_EXPORT_DIR.to_bytes_with_nul().len()] =
        [0; MAXPGPATH as usize + SNAPSHOT_EXPORT_DIR.to_bytes_with_nul().len()];
    let s_dir: *mut DIR;
    let mut s_de: *mut dirent;

    /*
     * Problems in reading the directory, or unlinking files, are reported at
     * LOG level.  Since we're running in the startup process, ERROR level
     * would prevent database start, and it's not important enough for that.
     */
    s_dir = AllocateDir(SNAPSHOT_EXPORT_DIR.as_ptr());

    loop {
        s_de = ReadDirExtended(s_dir, SNAPSHOT_EXPORT_DIR.as_ptr(), LOG);
        if s_de.is_null() {
            break;
        }

        if strcmp((&raw const (*s_de).d_name).cast::<c_char>(), c".".as_ptr()) == 0
            || strcmp((&raw const (*s_de).d_name).cast::<c_char>(), c"..".as_ptr()) == 0
        {
            continue;
        }

        /* SNAPSHOT_EXPORT_FILE_FORMAT */
        snprintf!(
            buf.as_mut_ptr(),
            size_of_val(&buf),
            "pg_snapshots/%s",
            (&raw const (*s_de).d_name).cast::<c_char>()
        );

        if unlink(buf.as_ptr()) != 0 {
            ereport!(
                LOG,
                errcode_for_file_access(),
                errmsg!("could not remove file \"%s\": %m", buf.as_ptr())
            );
        }
    }

    FreeDir(s_dir);
}

/*
 * ThereAreNoPriorRegisteredSnapshots
 *		Is the registered snapshot count less than or equal to one?
 *
 * Don't use this to settle important decisions.  While zero registrations and
 * no ActiveSnapshot would confirm a certain idleness, the system makes no
 * guarantees about the significance of one registered snapshot.
 */
#[allow(clippy::needless_bool)] /* the C's if (...) return true; return false; */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ThereAreNoPriorRegisteredSnapshots() -> bool {
    if pairingheap_is_empty(&raw const RegisteredSnapshots)
        || pairingheap_is_singular(&raw const RegisteredSnapshots)
    {
        return true;
    }

    false
}

/*
 * HaveRegisteredOrActiveSnapshot
 *		Is there any registered or active snapshot?
 *
 * NB: Unless pushed or active, the cached catalog snapshot will not cause
 * this function to return true. That allows this function to be used in
 * checks enforcing a longer-lived snapshot.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn HaveRegisteredOrActiveSnapshot() -> bool {
    if !ActiveSnapshot.is_null() {
        return true;
    }

    /*
     * The catalog snapshot is in RegisteredSnapshots when valid, but can be
     * removed at any time due to invalidation processing. If explicitly
     * registered more than one snapshot has to be in RegisteredSnapshots.
     */
    if !CatalogSnapshot.is_null() && pairingheap_is_singular(&raw const RegisteredSnapshots) {
        return false;
    }

    !pairingheap_is_empty(&raw const RegisteredSnapshots)
}

/*
 * Setup a snapshot that replaces normal catalog snapshots that allows catalog
 * access to behave just like it did at a certain point in the past.
 *
 * Needed for logical decoding.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetupHistoricSnapshot(historic_snapshot: Snapshot, tuplecids: *mut HTAB) {
    Assert!(!historic_snapshot.is_null());

    /* setup the timetravel snapshot */
    HistoricSnapshot = historic_snapshot;

    /* setup (cmin, cmax) lookup hash */
    HistoricTupleCidHash = tuplecids;
}

/*
 * Make catalog snapshots behave normally again.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TeardownHistoricSnapshot(_is_error: bool) {
    HistoricSnapshot = null_mut();
    HistoricTupleCidHash = null_mut();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn HistoricSnapshotActive() -> bool {
    !HistoricSnapshot.is_null()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn HistoricSnapshotGetTupleCids() -> *mut HTAB {
    Assert!(HistoricSnapshotActive());
    HistoricTupleCidHash
}

/*
 * EstimateSnapshotSpace
 *		Returns the size needed to store the given snapshot.
 *
 * We are exporting only required fields from the Snapshot, stored in
 * SerializedSnapshotData.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EstimateSnapshotSpace(snapshot: Snapshot) -> Size {
    let mut size: Size;

    Assert!(snapshot != InvalidSnapshot);
    Assert!((*snapshot).snapshot_type == SNAPSHOT_MVCC);

    /* We allocate any XID arrays needed in the same palloc block. */
    size = add_size(
        size_of::<SerializedSnapshotData>(),
        mul_size((*snapshot).xcnt as Size, size_of::<TransactionId>()),
    );
    if (*snapshot).subxcnt > 0 && (!(*snapshot).suboverflowed || (*snapshot).takenDuringRecovery) {
        size = add_size(
            size,
            mul_size((*snapshot).subxcnt as Size, size_of::<TransactionId>()),
        );
    }

    size
}

/*
 * SerializeSnapshot
 *		Dumps the serialized snapshot (extracted from given snapshot) onto the
 *		memory location at start_address.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SerializeSnapshot(snapshot: Snapshot, start_address: *mut c_char) {
    /* = {0}: every byte, padding included, is zero */
    let mut serialized_snapshot = MaybeUninit::<SerializedSnapshotData>::zeroed();
    let ss: *mut SerializedSnapshotData = serialized_snapshot.as_mut_ptr();

    Assert!((*snapshot).subxcnt >= 0);

    /* Copy all required fields */
    (*ss).xmin = (*snapshot).xmin;
    (*ss).xmax = (*snapshot).xmax;
    (*ss).xcnt = (*snapshot).xcnt;
    (*ss).subxcnt = (*snapshot).subxcnt;
    (*ss).suboverflowed = (*snapshot).suboverflowed;
    (*ss).takenDuringRecovery = (*snapshot).takenDuringRecovery;
    (*ss).curcid = (*snapshot).curcid;

    /*
     * Ignore the SubXID array if it has overflowed, unless the snapshot was
     * taken during recovery - in that case, top-level XIDs are in subxip as
     * well, and we mustn't lose them.
     */
    if (*ss).suboverflowed && !(*snapshot).takenDuringRecovery {
        (*ss).subxcnt = 0;
    }

    /* Copy struct to possibly-unaligned buffer */
    memcpy(
        start_address as *mut c_void,
        ss as *const c_void,
        size_of::<SerializedSnapshotData>(),
    );

    /* Copy XID array */
    if (*snapshot).xcnt > 0 {
        memcpy(
            start_address.add(size_of::<SerializedSnapshotData>()) as *mut c_void,
            (*snapshot).xip as *const c_void,
            ((*snapshot).xcnt as Size).wrapping_mul(size_of::<TransactionId>()),
        );
    }

    /*
     * Copy SubXID array. Don't bother to copy it if it had overflowed,
     * though, because it's not used anywhere in that case. Except if it's a
     * snapshot taken during recovery; all the top-level XIDs are in subxip as
     * well in that case, so we mustn't lose them.
     */
    if (*ss).subxcnt > 0 {
        let subxipoff: Size = size_of::<SerializedSnapshotData>()
            .wrapping_add(((*snapshot).xcnt as Size).wrapping_mul(size_of::<TransactionId>()));

        memcpy(
            start_address.add(subxipoff) as *mut c_void,
            (*snapshot).subxip as *const c_void,
            ((*snapshot).subxcnt as Size).wrapping_mul(size_of::<TransactionId>()),
        );
    }
}

/*
 * RestoreSnapshot
 *		Restore a serialized snapshot from the specified address.
 *
 * The copy is palloc'd in TopTransactionContext and has initial refcounts set
 * to 0.  The returned snapshot has the copied flag set.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RestoreSnapshot(start_address: *mut c_char) -> Snapshot {
    let mut serialized_snapshot = MaybeUninit::<SerializedSnapshotData>::uninit();
    let ss: *mut SerializedSnapshotData = serialized_snapshot.as_mut_ptr();
    let size: Size;
    let snapshot: Snapshot;
    let serialized_xids: *mut TransactionId;

    memcpy(
        ss as *mut c_void,
        start_address as *const c_void,
        size_of::<SerializedSnapshotData>(),
    );
    serialized_xids = start_address.add(size_of::<SerializedSnapshotData>()) as *mut TransactionId;

    /* We allocate any XID arrays needed in the same palloc block. */
    size = size_of::<SnapshotData>()
        .wrapping_add(((*ss).xcnt as Size).wrapping_mul(size_of::<TransactionId>()))
        .wrapping_add(((*ss).subxcnt as Size).wrapping_mul(size_of::<TransactionId>()));

    /* Copy all required fields */
    snapshot = MemoryContextAlloc(TopTransactionContext, size) as Snapshot;
    (*snapshot).snapshot_type = SNAPSHOT_MVCC;
    (*snapshot).xmin = (*ss).xmin;
    (*snapshot).xmax = (*ss).xmax;
    (*snapshot).xip = null_mut();
    (*snapshot).xcnt = (*ss).xcnt;
    (*snapshot).subxip = null_mut();
    (*snapshot).subxcnt = (*ss).subxcnt;
    (*snapshot).suboverflowed = (*ss).suboverflowed;
    (*snapshot).takenDuringRecovery = (*ss).takenDuringRecovery;
    (*snapshot).curcid = (*ss).curcid;
    (*snapshot).snapXactCompletionCount = 0;

    /* Copy XIDs, if present. */
    if (*ss).xcnt > 0 {
        (*snapshot).xip = snapshot.add(1) as *mut TransactionId;
        memcpy(
            (*snapshot).xip as *mut c_void,
            serialized_xids as *const c_void,
            ((*ss).xcnt as Size).wrapping_mul(size_of::<TransactionId>()),
        );
    }

    /* Copy SubXIDs, if present. */
    if (*ss).subxcnt > 0 {
        (*snapshot).subxip = (snapshot.add(1) as *mut TransactionId).add((*ss).xcnt as usize);
        memcpy(
            (*snapshot).subxip as *mut c_void,
            serialized_xids.add((*ss).xcnt as usize) as *const c_void,
            ((*ss).subxcnt as Size).wrapping_mul(size_of::<TransactionId>()),
        );
    }

    /* Set the copied flag so that the caller will set refcounts correctly. */
    (*snapshot).regd_count = 0;
    (*snapshot).active_count = 0;
    (*snapshot).copied = true;

    snapshot
}

/*
 * Install a restored snapshot as the transaction snapshot.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RestoreTransactionSnapshot(
    snapshot: Snapshot,
    source_pgproc: *mut PGPROC,
) {
    SetTransactionSnapshot(snapshot, null_mut(), InvalidPid, source_pgproc);
}

/*
 * XidInMVCCSnapshot
 *		Is the given XID still-in-progress according to the snapshot?
 *
 * Note: GetSnapshotData never stores either top xid or subxids of our own
 * backend into a snapshot, so these xids will not be reported as "running"
 * by this function.  This is OK for current uses, because we always check
 * TransactionIdIsCurrentTransactionId first, except when it's known the
 * XID could not be ours anyway.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XidInMVCCSnapshot(mut xid: TransactionId, snapshot: Snapshot) -> bool {
    /*
     * Make a quick range check to eliminate most XIDs without looking at the
     * xip arrays.  Note that this is OK even if we convert a subxact XID to
     * its parent below, because a subxact with XID < xmin has surely also got
     * a parent with XID < xmin, while one with XID >= xmax must belong to a
     * parent that was not yet committed at the time of this snapshot.
     */

    /* Any xid < xmin is not in-progress */
    if TransactionIdPrecedes(xid, (*snapshot).xmin) {
        return false;
    }
    /* Any xid >= xmax is in-progress */
    if TransactionIdFollowsOrEquals(xid, (*snapshot).xmax) {
        return true;
    }

    /*
     * Snapshot information is stored slightly differently in snapshots taken
     * during recovery.
     */
    if !(*snapshot).takenDuringRecovery {
        /*
         * If the snapshot contains full subxact data, the fastest way to
         * check things is just to compare the given XID against both subxact
         * XIDs and top-level XIDs.  If the snapshot overflowed, we have to
         * use pg_subtrans to convert a subxact XID to its parent XID, but
         * then we need only look at top-level XIDs not subxacts.
         */
        if !(*snapshot).suboverflowed {
            /* we have full data, so search subxip */
            if pg_lfind32(xid, (*snapshot).subxip, (*snapshot).subxcnt as uint32) {
                return true;
            }

            /* not there, fall through to search xip[] */
        } else {
            /*
             * Snapshot overflowed, so convert xid to top-level.  This is safe
             * because we eliminated too-old XIDs above.
             */
            xid = SubTransGetTopmostTransaction(xid);

            /*
             * If xid was indeed a subxact, we might now have an xid < xmin,
             * so recheck to avoid an array scan.  No point in rechecking
             * xmax.
             */
            if TransactionIdPrecedes(xid, (*snapshot).xmin) {
                return false;
            }
        }

        if pg_lfind32(xid, (*snapshot).xip, (*snapshot).xcnt) {
            return true;
        }
    } else {
        /*
         * In recovery we store all xids in the subxip array because it is by
         * far the bigger array, and we mostly don't know which xids are
         * top-level and which are subxacts. The xip array is empty.
         *
         * We start by searching subtrans, if we overflowed.
         */
        if (*snapshot).suboverflowed {
            /*
             * Snapshot overflowed, so convert xid to top-level.  This is safe
             * because we eliminated too-old XIDs above.
             */
            xid = SubTransGetTopmostTransaction(xid);

            /*
             * If xid was indeed a subxact, we might now have an xid < xmin,
             * so recheck to avoid an array scan.  No point in rechecking
             * xmax.
             */
            if TransactionIdPrecedes(xid, (*snapshot).xmin) {
                return false;
            }
        }

        /*
         * We now have either a top-level xid higher than xmin or an
         * indeterminate xid. We don't know whether it's top level or subxact
         * but it doesn't matter. If it's present, the xid is visible.
         */
        if pg_lfind32(xid, (*snapshot).subxip, (*snapshot).subxcnt as uint32) {
            return true;
        }
    }

    false
}

/* ResourceOwner callbacks */

unsafe extern "C" fn ResOwnerReleaseSnapshot(res: Datum) {
    UnregisterSnapshotNoOwner(DatumGetPointer(res) as Snapshot);
}
