/*-------------------------------------------------------------------------
 *
 * origin.rs
 *	  Logical replication progress tracking support.
 *
 * Copyright (c) 2013-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/replication/logical/origin.rs
 *
 * Ported from origin.c.
 *
 * NOTES
 *
 * This file provides the following:
 * * An infrastructure to name nodes in a replication setup
 * * A facility to efficiently store and persist replication progress in an
 *	 efficient and durable manner.
 *
 * Replication origin consists of a descriptive, user defined, external
 * name and a short, thus space efficient, internal 2 byte one. This split
 * exists because replication origin have to be stored in WAL and shared
 * memory and long descriptors would be inefficient.  For now only use 2 bytes
 * for the internal id of a replication origin as it seems unlikely that there
 * soon will be more than 65k nodes in one replication setup; and using only
 * two bytes allow us to be more space efficient.
 *
 * Replication progress is tracked in a shared memory table
 * (ReplicationState) that's dumped to disk every checkpoint. Entries
 * ('slots') in this table are identified by the internal id. That's the case
 * because it allows to increase replication progress during crash
 * recovery. To allow doing so we store the original LSN (from the originating
 * system) of a transaction in the commit record. That allows to recover the
 * precise replayed state after crash recovery; without requiring synchronous
 * commits. Allowing logical replication to use asynchronous commit is
 * generally good for performance, but especially important as it allows a
 * single threaded replay process to keep up with a source that has multiple
 * backends generating changes concurrently.  For efficiency and simplicity
 * reasons a backend can setup one replication origin that's from then used as
 * the source of changes produced by the backend, until reset again.
 *
 * This infrastructure is intended to be used in cooperation with logical
 * decoding. When replaying from a remote system the configured origin is
 * provided to output plugins, allowing prevention of replication loops and
 * other filtering.
 *
 * There are several levels of locking at work:
 *
 * * To create and drop replication origins an exclusive lock on
 *	 pg_replication_slot is required for the duration. That allows us to
 *	 safely and conflict free assign new origins using a dirty snapshot.
 *
 * * When creating an in-memory replication progress slot the ReplicationOrigin
 *	 LWLock has to be held exclusively; when iterating over the replication
 *	 progress a shared lock has to be held, the same when advancing the
 *	 replication progress of an individual backend that has not setup as the
 *	 session's replication origin.
 *
 * * When manipulating or looking at the remote_lsn and local_lsn fields of a
 *	 replication progress slot that slot's lwlock has to be held. That's
 *	 primarily because we do not assume 8 byte writes (the LSN) is atomic on
 *	 all our platforms, but it also simplifies memory ordering concerns
 *	 between the remote and local lsn. We use a lwlock instead of a spinlock
 *	 so it's less harmful to hold the lock over a WAL write
 *	 (cf. AdvanceReplicationProgress).
 *
 * Port notes.
 *
 * The C leaves the xl_replorigin_set of replorigin_advance() uninitialized
 * on its stack and registers all of it, so its five padding bytes (offsets
 * 11 to 15, after force) reach the WAL record with whatever the stack held.
 * The port zeroes the struct first (RULES.md, section 9).  The
 * xl_replorigin_drop of replorigin_state_clear() has no padding.  The
 * ReplicationStateOnDisk written by CheckPointReplicationOrigin() is zeroed
 * by the C itself, so its six padding bytes (offsets 2 to 7) are zero in
 * the file in both.
 *
 * ---------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, offset_of, size_of, zeroed};
use core::ptr::null_mut;

#[cfg(ENFORCE_REGRESSION_TEST_NAME_RESTRICTIONS)]
use pg_sys::libc::strncmp;
use pg_sys::libc::{ENOENT, ENOSPC, errno, memcpy, memset, strlen};
use pg_sys::*;

pg_check_decl!(replorigin_by_name(_, _));
pg_check_decl!(replorigin_create(_));
pg_check_decl!(replorigin_drop_by_name(_, _, _));
pg_check_decl!(replorigin_by_oid(_, _, _));
pg_check_decl!(CheckPointReplicationOrigin());
pg_check_decl!(StartupReplicationOrigin());
pg_check_decl!(replorigin_redo(_));
pg_check_decl!(replorigin_advance(_, _, _, _, _));
pg_check_decl!(replorigin_get_progress(_, _));
pg_check_decl!(replorigin_session_setup(_, _));
pg_check_decl!(replorigin_session_reset());
pg_check_decl!(replorigin_session_advance(_, _));
pg_check_decl!(replorigin_session_get_progress(_));
pg_check_decl!(replorigin_xact_clear(_));
pg_check_decl!(pg_replication_origin_create(_));
pg_check_decl!(pg_replication_origin_drop(_));
pg_check_decl!(pg_replication_origin_oid(_));
pg_check_decl!(pg_replication_origin_session_setup(_));
pg_check_decl!(pg_replication_origin_session_reset(_));
pg_check_decl!(pg_replication_origin_session_is_setup(_));
pg_check_decl!(pg_replication_origin_session_progress(_));
pg_check_decl!(pg_replication_origin_xact_setup(_));
pg_check_decl!(pg_replication_origin_xact_reset(_));
pg_check_decl!(pg_replication_origin_advance(_));
pg_check_decl!(pg_replication_origin_progress(_));
pg_check_decl!(pg_show_replication_origin_status(_));

/* paths for replication origin checkpoint files */
/* #define PG_REPLORIGIN_CHECKPOINT_FILENAME PG_LOGICAL_DIR "/replorigin_checkpoint" */
const PG_REPLORIGIN_CHECKPOINT_FILENAME: &CStr = c"pg_logical/replorigin_checkpoint";
/* #define PG_REPLORIGIN_CHECKPOINT_TMPFILE PG_REPLORIGIN_CHECKPOINT_FILENAME ".tmp" */
const PG_REPLORIGIN_CHECKPOINT_TMPFILE: &CStr = c"pg_logical/replorigin_checkpoint.tmp";

/* the PG_LOGICAL_DIR pasted into the two paths above */
const _: () = assert!(matches!(PG_LOGICAL_DIR.to_bytes(), b"pg_logical"));

/* GUC variables */
#[unsafe(no_mangle)]
pub static mut max_active_replication_origins: c_int = 10;

/* max_active_replication_origins has the type replication/origin.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::max_active_replication_origins,
            &raw mut max_active_replication_origins,
        ];
    }
};

/*
 * Replay progress of a single remote node.
 */
#[repr(C)]
struct ReplicationState {
    /*
     * Local identifier for the remote node.
     */
    roident: ReplOriginId,

    /*
     * Location of the latest commit from the remote side.
     */
    remote_lsn: XLogRecPtr,

    /*
     * Remember the local lsn of the commit record so we can XLogFlush() to it
     * during a checkpoint so we know the commit record actually is safe on
     * disk.
     */
    local_lsn: XLogRecPtr,

    /*
     * PID of backend that's acquired slot, or 0 if none.
     */
    acquired_by: c_int,

    /* Count of processes that are currently using this origin. */
    refcount: c_int,

    /*
     * Condition variable that's signaled when acquired_by changes.
     */
    origin_cv: ConditionVariable,

    /*
     * Lock protecting remote_lsn and local_lsn.
     */
    lock: LWLock,
}

/* sizes and offsets of the C's struct, from a C program built against the headers */
const _: () = {
    assert!(size_of::<ReplicationState>() == 64);
    assert!(offset_of!(ReplicationState, roident) == 0);
    assert!(offset_of!(ReplicationState, remote_lsn) == 8);
    assert!(offset_of!(ReplicationState, local_lsn) == 16);
    assert!(offset_of!(ReplicationState, acquired_by) == 24);
    assert!(offset_of!(ReplicationState, refcount) == 28);
    assert!(offset_of!(ReplicationState, origin_cv) == 32);
    assert!(offset_of!(ReplicationState, lock) == 44);
};

/*
 * On disk version of ReplicationState.
 */
#[repr(C)]
struct ReplicationStateOnDisk {
    roident: ReplOriginId,
    remote_lsn: XLogRecPtr,
}

const _: () = {
    assert!(size_of::<ReplicationStateOnDisk>() == 16);
    assert!(offset_of!(ReplicationStateOnDisk, roident) == 0);
    assert!(offset_of!(ReplicationStateOnDisk, remote_lsn) == 8);
};

#[repr(C)]
struct ReplicationStateCtl {
    /* Tranche to use for per-origin LWLocks */
    tranche_id: c_int,
    /* Array of length max_active_replication_origins */
    states: [ReplicationState; 0],
}

const _: () = {
    assert!(size_of::<ReplicationStateCtl>() == 8);
    assert!(offset_of!(ReplicationStateCtl, tranche_id) == 0);
    assert!(offset_of!(ReplicationStateCtl, states) == 8);
};

/* Global variable for per-transaction replication origin state */
#[unsafe(no_mangle)]
pub static mut replorigin_xact_state: ReplOriginXactState = ReplOriginXactState {
    origin: InvalidReplOriginId as ReplOriginId, /* assumed identity */
    origin_lsn: InvalidXLogRecPtr as XLogRecPtr,
    origin_timestamp: 0,
};

/* replorigin_xact_state has the type replication/origin.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut ReplOriginXactState; 2] = [
            &raw mut pg_sys::replorigin_xact_state,
            &raw mut replorigin_xact_state,
        ];
    }
};

/*
 * Base address into a shared memory array of replication states of size
 * max_active_replication_origins.
 */
static mut replication_states: *mut ReplicationState = null_mut();

/*
 * static void ReplicationOriginShmemRequest(void *arg);
 * static void ReplicationOriginShmemInit(void *arg);
 * static void ReplicationOriginShmemAttach(void *arg);
 */

#[unsafe(no_mangle)]
pub static ReplicationOriginShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(ReplicationOriginShmemRequest),
    init_fn: Some(ReplicationOriginShmemInit),
    attach_fn: Some(ReplicationOriginShmemAttach),
    opaque_arg: null_mut(),
};

/* ReplicationOriginShmemCallbacks has the type storage/subsystems.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::ReplicationOriginShmemCallbacks,
            &raw const ReplicationOriginShmemCallbacks,
        ];
    }
};

/*
 * Actual shared memory block (replication_states[] is now part of this).
 */
static mut replication_states_ctl: *mut ReplicationStateCtl = null_mut();

/*
 * We keep a pointer to this backend's ReplicationState to avoid having to
 * search the replication_states array in replorigin_session_advance for each
 * remote commit.  (Ownership of a backend's own entry can only be changed by
 * that backend.)
 */
static mut session_replication_state: *mut ReplicationState = null_mut();

/* Magic for on disk files. */
/* #define REPLICATION_STATE_MAGIC ((uint32) 0x1257DADE) */
const REPLICATION_STATE_MAGIC: uint32 = 0x1257DADE;

/* &replication_states[i] */
#[inline(always)]
unsafe fn replication_state_at(i: c_int) -> *mut ReplicationState {
    replication_states.offset(i as isize)
}

unsafe fn replorigin_check_prerequisites(check_origins: bool, recoveryOK: bool) {
    pg_func!(replorigin_check_prerequisites);
    if check_origins && max_active_replication_origins == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "cannot query or manipulate replication origin when \"max_active_replication_origins\" is 0"
            )
        );
    }

    if !recoveryOK && RecoveryInProgress() {
        ereport!(
            ERROR,
            errcode(ERRCODE_READ_ONLY_SQL_TRANSACTION),
            errmsg!("cannot manipulate replication origins during recovery")
        );
    }
}

/*
 * IsReservedOriginName
 *		True iff name is either "none" or "any".
 */
unsafe fn IsReservedOriginName(name: *const c_char) -> bool {
    (pg_strcasecmp(name, LOGICALREP_ORIGIN_NONE.as_ptr()) == 0)
        || (pg_strcasecmp(name, LOGICALREP_ORIGIN_ANY.as_ptr()) == 0)
}

/* ---------------------------------------------------------------------------
 * Functions for working with replication origins themselves.
 * ---------------------------------------------------------------------------
 */

/*
 * Check for a persistent replication origin identified by name.
 *
 * Returns InvalidOid if the node isn't known yet and missing_ok is true.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn replorigin_by_name(
    roname: *const c_char,
    missing_ok: bool,
) -> ReplOriginId {
    pg_func!(replorigin_by_name);
    let ident: Form_pg_replication_origin;
    let mut roident: Oid = InvalidOid;
    let tuple: HeapTuple;
    let roname_d: Datum;

    roname_d = CStringGetTextDatum(roname);

    tuple = SearchSysCache1(REPLORIGNAME as c_int, roname_d);
    if HeapTupleIsValid(tuple) {
        ident = GETSTRUCT(tuple) as Form_pg_replication_origin;
        roident = (*ident).roident;
        ReleaseSysCache(tuple);
    } else if !missing_ok {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("replication origin \"%s\" does not exist", roname)
        );
    }

    /* (the Oid is converted to the ReplOriginId result) */
    roident as ReplOriginId
}

/*
 * Create a replication origin.
 *
 * Needs to be called in a transaction.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn replorigin_create(roname: *const c_char) -> ReplOriginId {
    pg_func!(replorigin_create);
    let mut roident: Oid;
    let mut tuple: HeapTuple = null_mut();
    let rel: Relation;
    let roname_d: Datum;
    /* uninitialized in the C; InitDirtySnapshot sets the fields it reads */
    let mut SnapshotDirty: SnapshotData = zeroed();
    let mut scan: SysScanDesc;
    let mut key: MaybeUninit<ScanKeyData> = MaybeUninit::uninit();

    /*
     * To avoid needing a TOAST table for pg_replication_origin, we limit
     * replication origin names to 512 bytes.  This should be more than enough
     * for all practical use.
     */
    /* (the int is converted to size_t for the comparison) */
    if strlen(roname) > MAX_RONAME_LEN as usize {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("replication origin name is too long"),
            errdetail!(
                "Replication origin names must be no longer than %d bytes.",
                MAX_RONAME_LEN
            )
        );
    }

    roname_d = CStringGetTextDatum(roname);

    Assert!(IsTransactionState());

    /*
     * We need the numeric replication origin to be 16bit wide, so we cannot
     * rely on the normal oid allocation. Instead we simply scan
     * pg_replication_origin for the first unused id. That's not particularly
     * efficient, but this should be a fairly infrequent operation - we can
     * easily spend a bit more code on this when it turns out it needs to be
     * faster.
     *
     * We handle concurrency by taking an exclusive lock (allowing reads!)
     * over the table for the duration of the search. Because we use a "dirty
     * snapshot" we can read rows that other in-progress sessions have
     * written, even though they would be invisible with normal snapshots. Due
     * to the exclusive lock there's no danger that new rows can appear while
     * we're checking.
     */
    InitDirtySnapshot(&raw mut SnapshotDirty);

    rel = table_open(ReplicationOriginRelationId as Oid, ExclusiveLock);

    /*
     * We want to be able to access pg_replication_origin without setting up a
     * snapshot.  To make that safe, it needs to not have a TOAST table, since
     * TOASTed data cannot be fetched without a snapshot.  As of this writing,
     * its only varlena column is roname, which we limit to 512 bytes to avoid
     * needing out-of-line storage.  If you add a TOAST table to this catalog,
     * be sure to set up a snapshot everywhere it might be needed.  For more
     * information, see https://postgr.es/m/ZvMSUPOqUU-VNADN%40nathan.
     */
    Assert!(!OidIsValid((*(*rel).rd_rel).reltoastrelid));

    /* (the int PG_UINT16_MAX is converted to Oid for the comparison) */
    roident = InvalidOid + 1;
    while roident < PG_UINT16_MAX as Oid {
        /* uninitialized in the C; both are set before use */
        let mut nulls: [bool; Natts_pg_replication_origin as usize] =
            [false; Natts_pg_replication_origin as usize];
        let mut values: [Datum; Natts_pg_replication_origin as usize] =
            [0; Natts_pg_replication_origin as usize];
        let collides: bool;

        CHECK_FOR_INTERRUPTS();

        ScanKeyInit(
            key.as_mut_ptr(),
            Anum_pg_replication_origin_roident as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(roident),
        );

        scan = systable_beginscan(
            rel,
            ReplicationOriginIdentIndex as Oid,
            true, /* indexOK */
            &raw mut SnapshotDirty,
            1,
            key.as_mut_ptr(),
        );

        collides = HeapTupleIsValid(systable_getnext(scan));

        systable_endscan(scan);

        if !collides {
            /*
             * Ok, found an unused roident, insert the new row and do a CCI,
             * so our callers can look it up if they want to.
             */
            memset(
                nulls.as_mut_ptr().cast::<c_void>(),
                0,
                size_of::<[bool; Natts_pg_replication_origin as usize]>(),
            );

            values[(Anum_pg_replication_origin_roident - 1) as usize] = ObjectIdGetDatum(roident);
            values[(Anum_pg_replication_origin_roname - 1) as usize] = roname_d;

            tuple = heap_form_tuple(
                RelationGetDescr(rel),
                values.as_mut_ptr(),
                nulls.as_mut_ptr(),
            );
            CatalogTupleInsert(rel, tuple);
            CommandCounterIncrement();
            break;
        }
        roident += 1;
    }

    /* now release lock again,	*/
    table_close(rel, ExclusiveLock);

    if tuple.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("could not find free replication origin ID")
        );
    }

    heap_freetuple(tuple);
    /* (the Oid is converted to the ReplOriginId result) */
    roident as ReplOriginId
}

/*
 * Helper function to drop a replication origin.
 */
unsafe fn replorigin_state_clear(roident: ReplOriginId, nowait: bool) {
    pg_func!(replorigin_state_clear);
    let mut i: c_int;

    /*
     * Clean up the slot state info, if there is any matching slot.
     */
    'restart: loop {
        LWLockAcquire(ReplicationOriginLock(), LW_EXCLUSIVE);

        i = 0;
        while i < max_active_replication_origins {
            let state: *mut ReplicationState = replication_state_at(i);

            if (*state).roident == roident {
                /* found our slot, is it busy? */
                if (*state).refcount > 0 {
                    let cv: *mut ConditionVariable;

                    if nowait {
                        /* (the ReplOriginId is promoted to int) */
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_OBJECT_IN_USE),
                            if (*state).acquired_by != 0 {
                                errmsg!(
                                    "could not drop replication origin with ID %d, in use by PID %d",
                                    (*state).roident as c_int,
                                    (*state).acquired_by
                                )
                            } else {
                                errmsg!(
                                    "could not drop replication origin with ID %d, in use by another process",
                                    (*state).roident as c_int
                                )
                            }
                        );
                    }

                    /*
                     * We must wait and then retry.  Since we don't know which CV
                     * to wait on until here, we can't readily use
                     * ConditionVariablePrepareToSleep (calling it here would be
                     * wrong, since we could miss the signal if we did so); just
                     * use ConditionVariableSleep directly.
                     */
                    cv = &raw mut (*state).origin_cv;

                    LWLockRelease(ReplicationOriginLock());

                    ConditionVariableSleep(cv, WAIT_EVENT_REPLICATION_ORIGIN_DROP as uint32);
                    /* goto restart; */
                    continue 'restart;
                }

                /* first make a WAL log entry */
                {
                    /* uninitialized in the C; it has no padding */
                    let mut xlrec: xl_replorigin_drop = zeroed();

                    xlrec.node_id = roident;
                    XLogBeginInsert();
                    XLogRegisterData(
                        (&raw const xlrec).cast::<c_void>(),
                        size_of::<xl_replorigin_drop>() as uint32,
                    );
                    XLogInsert(RM_REPLORIGIN_ID as RmgrId, XLOG_REPLORIGIN_DROP as uint8);
                }

                /* then clear the in-memory slot */
                (*state).roident = InvalidReplOriginId as ReplOriginId;
                (*state).remote_lsn = InvalidXLogRecPtr as XLogRecPtr;
                (*state).local_lsn = InvalidXLogRecPtr as XLogRecPtr;
                break;
            }
            i += 1;
        }
        break;
    }
    LWLockRelease(ReplicationOriginLock());
    ConditionVariableCancelSleep();
}

/*
 * Drop replication origin (by name).
 *
 * Needs to be called in a transaction.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn replorigin_drop_by_name(
    name: *const c_char,
    missing_ok: bool,
    nowait: bool,
) {
    pg_func!(replorigin_drop_by_name);
    let roident: ReplOriginId;
    let rel: Relation;
    let tuple: HeapTuple;

    Assert!(IsTransactionState());

    rel = table_open(ReplicationOriginRelationId as Oid, RowExclusiveLock);

    roident = replorigin_by_name(name, missing_ok);

    /* Lock the origin to prevent concurrent drops. */
    /* (the ReplOriginId is converted to the Oid parameter) */
    LockSharedObject(
        ReplicationOriginRelationId as Oid,
        roident as Oid,
        0,
        AccessExclusiveLock,
    );

    tuple = SearchSysCache1(REPLORIGIDENT as c_int, ObjectIdGetDatum(roident as Oid));
    if !HeapTupleIsValid(tuple) {
        if !missing_ok {
            elog!(
                ERROR,
                "cache lookup failed for replication origin with ID %d",
                roident as c_int
            );
        }

        /*
         * We don't need to retain the locks if the origin is already dropped.
         */
        UnlockSharedObject(
            ReplicationOriginRelationId as Oid,
            roident as Oid,
            0,
            AccessExclusiveLock,
        );
        table_close(rel, RowExclusiveLock);
        return;
    }

    replorigin_state_clear(roident, nowait);

    /*
     * Now, we can delete the catalog entry.
     */
    CatalogTupleDelete(rel, &raw mut (*tuple).t_self);
    ReleaseSysCache(tuple);

    CommandCounterIncrement();

    /* We keep the lock on pg_replication_origin until commit */
    table_close(rel, NoLock);
}

/*
 * Lookup replication origin via its oid and return the name.
 *
 * The external name is palloc'd in the calling context.
 *
 * Returns true if the origin is known, false otherwise.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn replorigin_by_oid(
    roident: ReplOriginId,
    missing_ok: bool,
    roname: *mut *mut c_char,
) -> bool {
    pg_func!(replorigin_by_oid);
    let tuple: HeapTuple;
    let ric: Form_pg_replication_origin;

    Assert!(OidIsValid(roident as Oid));
    Assert!(roident as c_int != InvalidReplOriginId);
    Assert!(roident as c_int != DoNotReplicateId);

    tuple = SearchSysCache1(REPLORIGIDENT as c_int, ObjectIdGetDatum(roident as Oid));

    if HeapTupleIsValid(tuple) {
        ric = GETSTRUCT(tuple) as Form_pg_replication_origin;
        *roname = text_to_cstring(&raw const (*ric).roname);
        ReleaseSysCache(tuple);

        true
    } else {
        *roname = null_mut();

        if !missing_ok {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!(
                    "replication origin with ID %d does not exist",
                    roident as c_int
                )
            );
        }

        false
    }
}

/* ---------------------------------------------------------------------------
 * Functions for handling replication progress.
 * ---------------------------------------------------------------------------
 */

#[allow(unused_variables)]
unsafe extern "C" fn ReplicationOriginShmemRequest(arg: *mut c_void) {
    let mut size: Size = 0;

    if max_active_replication_origins == 0 {
        return;
    }

    size = add_size(size, offset_of!(ReplicationStateCtl, states));
    /* (the int is converted to the Size parameter) */
    size = add_size(
        size,
        mul_size(
            max_active_replication_origins as Size,
            size_of::<ReplicationState>(),
        ),
    );
    /* (the Size is converted to the ssize_t field) */
    ShmemRequestStruct!(
        name: c"ReplicationOriginState".as_ptr(),
        size: size as isize,
        ptr: (&raw mut replication_states_ctl).cast::<*mut c_void>(),
    );
}

#[allow(unused_variables)]
unsafe extern "C" fn ReplicationOriginShmemInit(arg: *mut c_void) {
    if max_active_replication_origins == 0 {
        return;
    }

    replication_states = (&raw mut (*replication_states_ctl).states).cast::<ReplicationState>();

    /* (the enum constant is converted to the int field) */
    (*replication_states_ctl).tranche_id = LWTRANCHE_REPLICATION_ORIGIN_STATE as c_int;

    let mut i: c_int = 0;
    while i < max_active_replication_origins {
        LWLockInitialize(
            &raw mut (*replication_state_at(i)).lock,
            (*replication_states_ctl).tranche_id,
        );
        ConditionVariableInit(&raw mut (*replication_state_at(i)).origin_cv);
        i += 1;
    }
}

#[allow(unused_variables)]
unsafe extern "C" fn ReplicationOriginShmemAttach(arg: *mut c_void) {
    if max_active_replication_origins == 0 {
        return;
    }

    replication_states = (&raw mut (*replication_states_ctl).states).cast::<ReplicationState>();
}

/* ---------------------------------------------------------------------------
 * Perform a checkpoint of each replication origin's progress with respect to
 * the replayed remote_lsn. Make sure that all transactions we refer to in the
 * checkpoint (local_lsn) are actually on-disk. This might not yet be the case
 * if the transactions were originally committed asynchronously.
 *
 * We store checkpoints in the following format:
 * +-------+------------------------+------------------+-----+--------+
 * | MAGIC | ReplicationStateOnDisk | struct Replic... | ... | CRC32C | EOF
 * +-------+------------------------+------------------+-----+--------+
 *
 * So its just the magic, followed by the statically sized
 * ReplicationStateOnDisk structs. Note that the maximum number of
 * ReplicationState is determined by max_active_replication_origins.
 * ---------------------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckPointReplicationOrigin() {
    pg_func!(CheckPointReplicationOrigin);
    let tmppath: *const c_char = PG_REPLORIGIN_CHECKPOINT_TMPFILE.as_ptr();
    let path: *const c_char = PG_REPLORIGIN_CHECKPOINT_FILENAME.as_ptr();
    let tmpfd: c_int;
    let mut i: c_int;
    let magic: uint32 = REPLICATION_STATE_MAGIC;
    let mut crc: pg_crc32c = 0;

    if max_active_replication_origins == 0 {
        return;
    }

    INIT_CRC32C(&raw mut crc);

    /* make sure no old temp file is remaining */
    if unlink(tmppath) < 0 && *errno() != ENOENT {
        ereport!(
            PANIC,
            errcode_for_file_access(),
            errmsg!("could not remove file \"%s\": %m", tmppath)
        );
    }

    /*
     * no other backend can perform this at the same time; only one checkpoint
     * can happen at a time.
     */
    tmpfd = OpenTransientFile(tmppath, O_CREAT | O_EXCL | O_WRONLY | PG_BINARY);
    if tmpfd < 0 {
        ereport!(
            PANIC,
            errcode_for_file_access(),
            errmsg!("could not create file \"%s\": %m", tmppath)
        );
    }

    /* write magic */
    *errno() = 0;
    /* (the ssize_t result is converted to size_t for the comparison) */
    if (write(
        tmpfd,
        (&raw const magic).cast::<c_void>(),
        size_of::<uint32>(),
    )) as usize
        != size_of::<uint32>()
    {
        /* if write didn't set errno, assume problem is no disk space */
        if *errno() == 0 {
            *errno() = ENOSPC;
        }
        ereport!(
            PANIC,
            errcode_for_file_access(),
            errmsg!("could not write to file \"%s\": %m", tmppath)
        );
    }
    COMP_CRC32C(&raw mut crc, &raw const magic, size_of::<uint32>());

    /* prevent concurrent creations/drops */
    LWLockAcquire(ReplicationOriginLock(), LW_SHARED);

    /* write actual data */
    i = 0;
    while i < max_active_replication_origins {
        let mut disk_state: MaybeUninit<ReplicationStateOnDisk> = MaybeUninit::uninit();
        let curstate: *mut ReplicationState = replication_state_at(i);
        let local_lsn: XLogRecPtr;

        if (*curstate).roident as c_int == InvalidReplOriginId {
            i += 1;
            continue;
        }

        /* zero, to avoid uninitialized padding bytes */
        memset(
            disk_state.as_mut_ptr().cast::<c_void>(),
            0,
            size_of::<ReplicationStateOnDisk>(),
        );

        LWLockAcquire(&raw mut (*curstate).lock, LW_SHARED);

        (*disk_state.as_mut_ptr()).roident = (*curstate).roident;

        (*disk_state.as_mut_ptr()).remote_lsn = (*curstate).remote_lsn;
        local_lsn = (*curstate).local_lsn;

        LWLockRelease(&raw mut (*curstate).lock);

        /* make sure we only write out a commit that's persistent */
        XLogFlush(local_lsn);

        *errno() = 0;
        /* (the ssize_t result is converted to size_t for the comparison) */
        if (write(
            tmpfd,
            disk_state.as_ptr().cast::<c_void>(),
            size_of::<ReplicationStateOnDisk>(),
        )) as usize
            != size_of::<ReplicationStateOnDisk>()
        {
            /* if write didn't set errno, assume problem is no disk space */
            if *errno() == 0 {
                *errno() = ENOSPC;
            }
            ereport!(
                PANIC,
                errcode_for_file_access(),
                errmsg!("could not write to file \"%s\": %m", tmppath)
            );
        }

        COMP_CRC32C(
            &raw mut crc,
            disk_state.as_ptr(),
            size_of::<ReplicationStateOnDisk>(),
        );
        i += 1;
    }

    LWLockRelease(ReplicationOriginLock());

    /* write out the CRC */
    FIN_CRC32C(&raw mut crc);
    *errno() = 0;
    /* (the ssize_t result is converted to size_t for the comparison) */
    if (write(
        tmpfd,
        (&raw const crc).cast::<c_void>(),
        size_of::<pg_crc32c>(),
    )) as usize
        != size_of::<pg_crc32c>()
    {
        /* if write didn't set errno, assume problem is no disk space */
        if *errno() == 0 {
            *errno() = ENOSPC;
        }
        ereport!(
            PANIC,
            errcode_for_file_access(),
            errmsg!("could not write to file \"%s\": %m", tmppath)
        );
    }

    if CloseTransientFile(tmpfd) != 0 {
        ereport!(
            PANIC,
            errcode_for_file_access(),
            errmsg!("could not close file \"%s\": %m", tmppath)
        );
    }

    /* fsync, rename to permanent file, fsync file and directory */
    durable_rename(tmppath, path, PANIC);
}

/*
 * Recover replication replay status from checkpoint data saved earlier by
 * CheckPointReplicationOrigin.
 *
 * This only needs to be called at startup and *not* during every checkpoint
 * read during recovery (e.g. in HS or PITR from a base backup) afterwards. All
 * state thereafter can be recovered by looking at commit records.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StartupReplicationOrigin() {
    pg_func!(StartupReplicationOrigin);
    let path: *const c_char = PG_REPLORIGIN_CHECKPOINT_FILENAME.as_ptr();
    let fd: c_int;
    let mut readBytes: c_int;
    let mut magic: uint32 = REPLICATION_STATE_MAGIC;
    let mut last_state: c_int = 0;
    /* uninitialized in the C; set before the loop is left */
    let mut file_crc: pg_crc32c = 0;
    let mut crc: pg_crc32c = 0;

    /* don't want to overwrite already existing state */
    /* #ifdef USE_ASSERT_CHECKING */
    if ASSERT_CHECKING {
        static mut already_started: bool = false;

        Assert!(!already_started);
        already_started = true;
    }
    /* #endif */

    if max_active_replication_origins == 0 {
        return;
    }

    INIT_CRC32C(&raw mut crc);

    elog!(DEBUG2, "starting up replication origin progress state");

    fd = OpenTransientFile(path, O_RDONLY | PG_BINARY);

    /*
     * might have had max_active_replication_origins == 0 last run, or we just
     * brought up a standby.
     */
    if fd < 0 && *errno() == ENOENT {
        return;
    } else if fd < 0 {
        ereport!(
            PANIC,
            errcode_for_file_access(),
            errmsg!("could not open file \"%s\": %m", path)
        );
    }

    /* verify magic, that is written even if nothing was active */
    /* (the ssize_t result is converted to int) */
    readBytes = read(fd, (&raw mut magic).cast::<c_void>(), size_of::<uint32>()) as c_int;
    /* (the int is converted to size_t for the comparison) */
    if readBytes as usize != size_of::<uint32>() {
        if readBytes < 0 {
            ereport!(
                PANIC,
                errcode_for_file_access(),
                errmsg!("could not read file \"%s\": %m", path)
            );
        } else {
            ereport!(
                PANIC,
                errcode(ERRCODE_DATA_CORRUPTED),
                errmsg!(
                    "could not read file \"%s\": read %d of %zu",
                    path,
                    readBytes,
                    size_of::<uint32>()
                )
            );
        }
    }
    COMP_CRC32C(&raw mut crc, &raw const magic, size_of::<uint32>());

    if magic != REPLICATION_STATE_MAGIC {
        ereport!(
            PANIC,
            errmsg!(
                "replication checkpoint has wrong magic %u instead of %u",
                magic,
                REPLICATION_STATE_MAGIC
            )
        );
    }

    /* we can skip locking here, no other access is possible */

    /* recover individual states, until there are no more to be found */
    loop {
        let mut disk_state: MaybeUninit<ReplicationStateOnDisk> = MaybeUninit::uninit();

        /* (the ssize_t result is converted to int) */
        readBytes = read(
            fd,
            disk_state.as_mut_ptr().cast::<c_void>(),
            size_of::<ReplicationStateOnDisk>(),
        ) as c_int;

        if readBytes < 0 {
            ereport!(
                PANIC,
                errcode_for_file_access(),
                errmsg!("could not read file \"%s\": %m", path)
            );
        }

        /* no further data */
        /* (the int is converted to size_t for the comparison) */
        if readBytes as usize == size_of::<pg_crc32c>() {
            memcpy(
                (&raw mut file_crc).cast::<c_void>(),
                disk_state.as_ptr().cast::<c_void>(),
                size_of::<pg_crc32c>(),
            );
            break;
        }

        /* (the int is converted to size_t for the comparison) */
        if readBytes as usize != size_of::<ReplicationStateOnDisk>() {
            ereport!(
                PANIC,
                errcode_for_file_access(),
                errmsg!(
                    "could not read file \"%s\": read %d of %zu",
                    path,
                    readBytes,
                    size_of::<ReplicationStateOnDisk>()
                )
            );
        }

        COMP_CRC32C(
            &raw mut crc,
            disk_state.as_ptr(),
            size_of::<ReplicationStateOnDisk>(),
        );

        if last_state == max_active_replication_origins {
            ereport!(
                PANIC,
                errcode(ERRCODE_CONFIGURATION_LIMIT_EXCEEDED),
                errmsg!(
                    "could not find free replication state, increase \"max_active_replication_origins\""
                )
            );
        }

        /* copy data to shared memory */
        (*replication_state_at(last_state)).roident = (*disk_state.as_ptr()).roident;
        (*replication_state_at(last_state)).remote_lsn = (*disk_state.as_ptr()).remote_lsn;
        /* (bounded: last_state < max_active_replication_origins here) */
        last_state += 1;

        /* (the ReplOriginId is promoted to int) */
        ereport!(
            LOG,
            errmsg!(
                "recovered replication state of node %d to %X/%08X",
                (*disk_state.as_ptr()).roident as c_int,
                /* LSN_FORMAT_ARGS(disk_state.remote_lsn) */
                ((*disk_state.as_ptr()).remote_lsn >> 32) as uint32,
                (*disk_state.as_ptr()).remote_lsn as uint32
            )
        );
    }

    /* now check checksum */
    FIN_CRC32C(&raw mut crc);
    if file_crc != crc {
        ereport!(
            PANIC,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!(
                "replication slot checkpoint has wrong checksum %u, expected %u",
                crc,
                file_crc
            )
        );
    }

    if CloseTransientFile(fd) != 0 {
        ereport!(
            PANIC,
            errcode_for_file_access(),
            errmsg!("could not close file \"%s\": %m", path)
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn replorigin_redo(record: *mut XLogReaderState) {
    pg_func!(replorigin_redo);
    /* (the int result of the & is converted to uint8) */
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;

    match info as c_int {
        XLOG_REPLORIGIN_SET => {
            let xlrec: *mut xl_replorigin_set = XLogRecGetData(record) as *mut xl_replorigin_set;

            replorigin_advance(
                (*xlrec).node_id,
                (*xlrec).remote_lsn,
                (*record).EndRecPtr,
                (*xlrec).force, /* backward */
                false,          /* WAL log */
            );
        }
        XLOG_REPLORIGIN_DROP => {
            let xlrec: *mut xl_replorigin_drop;
            let mut i: c_int;

            xlrec = XLogRecGetData(record) as *mut xl_replorigin_drop;

            i = 0;
            while i < max_active_replication_origins {
                let state: *mut ReplicationState = replication_state_at(i);

                /* found our slot */
                if (*state).roident == (*xlrec).node_id {
                    /* reset entry */
                    (*state).roident = InvalidReplOriginId as ReplOriginId;
                    (*state).remote_lsn = InvalidXLogRecPtr as XLogRecPtr;
                    (*state).local_lsn = InvalidXLogRecPtr as XLogRecPtr;
                    break;
                }
                i += 1;
            }
        }
        _ => {
            elog!(PANIC, "replorigin_redo: unknown op code %u", info as c_uint);
        }
    }
}

/*
 * Tell the replication origin progress machinery that a commit from 'node'
 * that originated at the LSN remote_commit on the remote node was replayed
 * successfully and that we don't need to do so again. In combination with
 * setting up replorigin_xact_state {.origin_lsn, .origin_timestamp}
 * that ensures we won't lose knowledge about that after a crash if the
 * transaction had a persistent effect (think of asynchronous commits).
 *
 * local_commit needs to be a local LSN of the commit so that we can make sure
 * upon a checkpoint that enough WAL has been persisted to disk.
 *
 * Needs to be called with a RowExclusiveLock on pg_replication_origin,
 * unless running in recovery.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn replorigin_advance(
    node: ReplOriginId,
    remote_commit: XLogRecPtr,
    local_commit: XLogRecPtr,
    go_backward: bool,
    wal_log: bool,
) {
    pg_func!(replorigin_advance);
    let mut i: c_int;
    let mut replication_state: *mut ReplicationState = null_mut();
    let mut free_state: *mut ReplicationState = null_mut();

    Assert!(node as c_int != InvalidReplOriginId);

    /* we don't track DoNotReplicateId */
    if node as c_int == DoNotReplicateId {
        return;
    }

    /*
     * XXX: For the case where this is called by WAL replay, it'd be more
     * efficient to restore into a backend local hashtable and only dump into
     * shmem after recovery is finished. Let's wait with implementing that
     * till it's shown to be a measurable expense
     */

    /* Lock exclusively, as we may have to create a new table entry. */
    LWLockAcquire(ReplicationOriginLock(), LW_EXCLUSIVE);

    /*
     * Search for either an existing slot for the origin, or a free one we can
     * use.
     */
    i = 0;
    while i < max_active_replication_origins {
        let curstate: *mut ReplicationState = replication_state_at(i);

        /* remember where to insert if necessary */
        if (*curstate).roident as c_int == InvalidReplOriginId && free_state.is_null() {
            free_state = curstate;
            i += 1;
            continue;
        }

        /* not our slot */
        if (*curstate).roident != node {
            i += 1;
            continue;
        }

        /* ok, found slot */
        replication_state = curstate;

        LWLockAcquire(&raw mut (*replication_state).lock, LW_EXCLUSIVE);

        /* Make sure it's not used by somebody else */
        if (*replication_state).refcount > 0 {
            /* (the ReplOriginId is promoted to int) */
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_IN_USE),
                if (*replication_state).acquired_by != 0 {
                    errmsg!(
                        "replication origin with ID %d is already active for PID %d",
                        (*replication_state).roident as c_int,
                        (*replication_state).acquired_by
                    )
                } else {
                    errmsg!(
                        "replication origin with ID %d is already active in another process",
                        (*replication_state).roident as c_int
                    )
                }
            );
        }

        break;
    }

    if replication_state.is_null() && free_state.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONFIGURATION_LIMIT_EXCEEDED),
            errmsg!(
                "could not find free replication state slot for replication origin with ID %d",
                node as c_int
            ),
            errhint!("Increase \"max_active_replication_origins\" and try again.")
        );
    }

    if replication_state.is_null() {
        /* initialize new slot */
        LWLockAcquire(&raw mut (*free_state).lock, LW_EXCLUSIVE);
        replication_state = free_state;
        Assert!(!XLogRecPtrIsValid((*replication_state).remote_lsn));
        Assert!(!XLogRecPtrIsValid((*replication_state).local_lsn));
        (*replication_state).roident = node;
    }

    Assert!((*replication_state).roident as c_int != InvalidReplOriginId);

    /*
     * If somebody "forcefully" sets this slot, WAL log it, so it's durable
     * and the standby gets the message. Primarily this will be called during
     * WAL replay (of commit records) where no WAL logging is necessary.
     */
    if wal_log {
        /* uninitialized in the C; zeroed so its padding is deterministic */
        let mut xlrec: xl_replorigin_set = zeroed();

        xlrec.remote_lsn = remote_commit;
        xlrec.node_id = node;
        xlrec.force = go_backward;

        XLogBeginInsert();
        XLogRegisterData(
            (&raw const xlrec).cast::<c_void>(),
            size_of::<xl_replorigin_set>() as uint32,
        );

        XLogInsert(RM_REPLORIGIN_ID as RmgrId, XLOG_REPLORIGIN_SET as uint8);
    }

    /*
     * Due to - harmless - race conditions during a checkpoint we could see
     * values here that are older than the ones we already have in memory. We
     * could also see older values for prepared transactions when the prepare
     * is sent at a later point of time along with commit prepared and there
     * are other transactions commits between prepare and commit prepared. See
     * ReorderBufferFinishPrepared. Don't overwrite those.
     */
    if go_backward || (*replication_state).remote_lsn < remote_commit {
        (*replication_state).remote_lsn = remote_commit;
    }
    if XLogRecPtrIsValid(local_commit)
        && (go_backward || (*replication_state).local_lsn < local_commit)
    {
        (*replication_state).local_lsn = local_commit;
    }
    LWLockRelease(&raw mut (*replication_state).lock);

    /*
     * Release *after* changing the LSNs, slot isn't acquired and thus could
     * otherwise be dropped anytime.
     */
    LWLockRelease(ReplicationOriginLock());
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn replorigin_get_progress(node: ReplOriginId, flush: bool) -> XLogRecPtr {
    let mut i: c_int;
    let mut local_lsn: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
    let mut remote_lsn: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;

    /* prevent slots from being concurrently dropped */
    LWLockAcquire(ReplicationOriginLock(), LW_SHARED);

    i = 0;
    while i < max_active_replication_origins {
        let state: *mut ReplicationState;

        state = replication_state_at(i);

        if (*state).roident == node {
            LWLockAcquire(&raw mut (*state).lock, LW_SHARED);

            remote_lsn = (*state).remote_lsn;
            local_lsn = (*state).local_lsn;

            LWLockRelease(&raw mut (*state).lock);

            break;
        }
        i += 1;
    }

    LWLockRelease(ReplicationOriginLock());

    if flush && XLogRecPtrIsValid(local_lsn) {
        XLogFlush(local_lsn);
    }

    remote_lsn
}

/* Helper function to reset the session replication origin */
unsafe fn replorigin_session_reset_internal() {
    let cv: *mut ConditionVariable;

    Assert!(!session_replication_state.is_null());

    LWLockAcquire(ReplicationOriginLock(), LW_EXCLUSIVE);

    /* The origin must be held by at least one process at this point. */
    Assert!((*session_replication_state).refcount > 0);

    /*
     * Reset the PID only if the current session is the first to set up this
     * origin. This avoids clearing the first process's PID when any other
     * session releases the origin.
     */
    if (*session_replication_state).acquired_by == MyProcPid {
        (*session_replication_state).acquired_by = 0;
    }

    (*session_replication_state).refcount = (*session_replication_state).refcount.wrapping_sub(1);

    cv = &raw mut (*session_replication_state).origin_cv;
    session_replication_state = null_mut();

    LWLockRelease(ReplicationOriginLock());

    ConditionVariableBroadcast(cv);
}

/*
 * Tear down a (possibly) configured session replication origin during process
 * exit.
 */
#[allow(unused_variables)]
unsafe extern "C" fn ReplicationOriginExitCleanup(code: c_int, arg: Datum) {
    if session_replication_state.is_null() {
        return;
    }

    replorigin_session_reset_internal();
}

/*
 * Setup a replication origin in the shared memory struct if it doesn't
 * already exist and cache access to the specific ReplicationSlot so the
 * array doesn't have to be searched when calling
 * replorigin_session_advance().
 *
 * Normally only one such cached origin can exist per process so the cached
 * value can only be set again after the previous value is torn down with
 * replorigin_session_reset(). For this normal case pass acquired_by = 0
 * (meaning the slot is not allowed to be already acquired by another process).
 *
 * However, sometimes multiple processes can safely re-use the same origin slot
 * (for example, multiple parallel apply processes can safely use the same
 * origin, provided they maintain commit order by allowing only one process to
 * commit at a time). For this case the first process must pass acquired_by =
 * 0, and then the other processes sharing that same origin can pass
 * acquired_by = PID of the first process.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn replorigin_session_setup(node: ReplOriginId, acquired_by: c_int) {
    pg_func!(replorigin_session_setup);
    static mut registered_cleanup: bool = false;
    let mut i: c_int;
    let mut free_slot: c_int = -1;

    if !registered_cleanup {
        on_shmem_exit(Some(ReplicationOriginExitCleanup), 0 as Datum);
        registered_cleanup = true;
    }

    Assert!(max_active_replication_origins > 0);

    if !session_replication_state.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("cannot setup replication origin when one is already setup")
        );
    }

    /* Lock exclusively, as we may have to create a new table entry. */
    LWLockAcquire(ReplicationOriginLock(), LW_EXCLUSIVE);

    /*
     * Search for either an existing slot for the origin, or a free one we can
     * use.
     */
    i = 0;
    while i < max_active_replication_origins {
        let curstate: *mut ReplicationState = replication_state_at(i);

        /* remember where to insert if necessary */
        if (*curstate).roident as c_int == InvalidReplOriginId && free_slot == -1 {
            free_slot = i;
            i += 1;
            continue;
        }

        /* not our slot */
        if (*curstate).roident != node {
            i += 1;
            continue;
        }

        if acquired_by == 0 {
            /* With acquired_by == 0, we need the origin to be free */
            if (*curstate).acquired_by != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OBJECT_IN_USE),
                    errmsg!(
                        "replication origin with ID %d is already active for PID %d",
                        (*curstate).roident as c_int,
                        (*curstate).acquired_by
                    )
                );
            } else if (*curstate).refcount > 0 {
                /*
                 * The origin is in use, but PID is not recorded. This can
                 * happen if the process that originally acquired the origin
                 * exited without releasing it. To ensure correctness, other
                 * processes cannot acquire the origin until all processes
                 * currently using it have released it.
                 */
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OBJECT_IN_USE),
                    errmsg!(
                        "replication origin with ID %d is already active in another process",
                        (*curstate).roident as c_int
                    )
                );
            }
        } else {
            /*
             * With acquired_by != 0, we need the origin to be active by the
             * given PID
             */
            if (*curstate).acquired_by != acquired_by {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OBJECT_IN_USE),
                    errmsg!(
                        "replication origin with ID %d is not active for PID %d",
                        (*curstate).roident as c_int,
                        acquired_by
                    )
                );
            }

            /*
             * Here, it is okay to have refcount > 0 as more than one process
             * can safely re-use the origin.
             */
        }

        /* ok, found slot */
        session_replication_state = curstate;
        break;
    }

    if session_replication_state.is_null() {
        if acquired_by != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "cannot use PID %d for inactive replication origin with ID %d",
                    acquired_by,
                    node as c_int
                )
            );
        }

        /* initialize new slot */
        if free_slot == -1 {
            ereport!(
                ERROR,
                errcode(ERRCODE_CONFIGURATION_LIMIT_EXCEEDED),
                errmsg!(
                    "could not find free replication state slot for replication origin with ID %d",
                    node as c_int
                ),
                errhint!("Increase \"max_active_replication_origins\" and try again.")
            );
        }

        session_replication_state = replication_state_at(free_slot);
        Assert!(!XLogRecPtrIsValid((*session_replication_state).remote_lsn));
        Assert!(!XLogRecPtrIsValid((*session_replication_state).local_lsn));
        (*session_replication_state).roident = node;
    }

    Assert!((*session_replication_state).roident as c_int != InvalidReplOriginId);

    if acquired_by == 0 {
        (*session_replication_state).acquired_by = MyProcPid;
        Assert!((*session_replication_state).refcount == 0);
    } else {
        /*
         * Sanity check: the origin must already be acquired by the process
         * passed as input, and at least one process must be using it.
         */
        Assert!((*session_replication_state).acquired_by == acquired_by);
        Assert!((*session_replication_state).refcount > 0);
    }

    (*session_replication_state).refcount = (*session_replication_state).refcount.wrapping_add(1);

    LWLockRelease(ReplicationOriginLock());

    /* probably this one is pointless */
    ConditionVariableBroadcast(&raw mut (*session_replication_state).origin_cv);
}

/*
 * Reset replay state previously setup in this session.
 *
 * This function may only be called if an origin was setup with
 * replorigin_session_setup().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn replorigin_session_reset() {
    pg_func!(replorigin_session_reset);
    Assert!(max_active_replication_origins != 0);

    if session_replication_state.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("no replication origin is configured")
        );
    }

    /*
     * Restrict explicit resetting of the replication origin if it was first
     * acquired by this process and others are still using it. While the
     * system handles this safely (as happens if the first session exits
     * without calling reset), it is best to avoid doing so.
     */
    if (*session_replication_state).acquired_by == MyProcPid
        && (*session_replication_state).refcount > 1
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "cannot reset replication origin with ID %d because it is still in use by other processes",
                (*session_replication_state).roident as c_int
            ),
            errdetail!(
                "This session is the first process for this replication origin, and other processes are currently sharing it."
            ),
            errhint!("Reset the replication origin in all other processes before retrying.")
        );
    }

    replorigin_session_reset_internal();
}

/*
 * Do the same work replorigin_advance() does, just on the session's
 * configured origin.
 *
 * This is noticeably cheaper than using replorigin_advance().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn replorigin_session_advance(
    remote_commit: XLogRecPtr,
    local_commit: XLogRecPtr,
) {
    Assert!(!session_replication_state.is_null());
    Assert!((*session_replication_state).roident as c_int != InvalidReplOriginId);

    LWLockAcquire(&raw mut (*session_replication_state).lock, LW_EXCLUSIVE);
    if (*session_replication_state).local_lsn < local_commit {
        (*session_replication_state).local_lsn = local_commit;
    }
    if (*session_replication_state).remote_lsn < remote_commit {
        (*session_replication_state).remote_lsn = remote_commit;
    }
    LWLockRelease(&raw mut (*session_replication_state).lock);
}

/*
 * Ask the machinery about the point up to which we successfully replayed
 * changes from an already setup replication origin.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn replorigin_session_get_progress(flush: bool) -> XLogRecPtr {
    let remote_lsn: XLogRecPtr;
    let local_lsn: XLogRecPtr;

    Assert!(!session_replication_state.is_null());

    LWLockAcquire(&raw mut (*session_replication_state).lock, LW_SHARED);
    remote_lsn = (*session_replication_state).remote_lsn;
    local_lsn = (*session_replication_state).local_lsn;
    LWLockRelease(&raw mut (*session_replication_state).lock);

    if flush && XLogRecPtrIsValid(local_lsn) {
        XLogFlush(local_lsn);
    }

    remote_lsn
}

/*
 * Clear the per-transaction replication origin state.
 *
 * replorigin_xact_state.origin is also cleared if clear_origin is set.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn replorigin_xact_clear(clear_origin: bool) {
    replorigin_xact_state.origin_lsn = InvalidXLogRecPtr as XLogRecPtr;
    replorigin_xact_state.origin_timestamp = 0;
    if clear_origin {
        replorigin_xact_state.origin = InvalidReplOriginId as ReplOriginId;
    }
}

/* ---------------------------------------------------------------------------
 * SQL functions for working with replication origin.
 *
 * These mostly should be fairly short wrappers around more generic functions.
 * ---------------------------------------------------------------------------
 */

/*
 * Create replication origin for the passed in name, and return the assigned
 * oid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_replication_origin_create(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_replication_origin_create);
    let name: *mut c_char;
    let roident: ReplOriginId;

    replorigin_check_prerequisites(false, false);

    name = text_to_cstring(DatumGetPointer(PG_GETARG_DATUM(fcinfo, 0)) as *mut text);

    /*
     * Replication origins "any and "none" are reserved for system options.
     * The origins "pg_xxx" are reserved for internal use.
     */
    if IsReservedName(name) || IsReservedOriginName(name) {
        ereport!(
            ERROR,
            errcode(ERRCODE_RESERVED_NAME),
            errmsg!("replication origin name \"%s\" is reserved", name),
            errdetail!(
                "Origin names \"%s\", \"%s\", and names starting with \"pg_\" are reserved.",
                LOGICALREP_ORIGIN_ANY.as_ptr(),
                LOGICALREP_ORIGIN_NONE.as_ptr()
            )
        );
    }

    /*
     * If built with appropriate switch, whine when regression-testing
     * conventions for replication origin names are violated.
     */
    #[cfg(ENFORCE_REGRESSION_TEST_NAME_RESTRICTIONS)]
    if strncmp(name, c"regress_".as_ptr(), 8) != 0 {
        elog!(
            WARNING,
            "replication origins created by regression test cases should have names starting with \"regress_\""
        );
    }

    roident = replorigin_create(name);

    pfree(name.cast::<c_void>());

    /* PG_RETURN_OID(roident) */
    ObjectIdGetDatum(roident as Oid)
}

/*
 * Drop replication origin.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_replication_origin_drop(fcinfo: FunctionCallInfo) -> Datum {
    let name: *mut c_char;

    replorigin_check_prerequisites(false, false);

    name = text_to_cstring(DatumGetPointer(PG_GETARG_DATUM(fcinfo, 0)) as *mut text);

    replorigin_drop_by_name(name, false, true);

    pfree(name.cast::<c_void>());

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * Return oid of a replication origin.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_replication_origin_oid(fcinfo: FunctionCallInfo) -> Datum {
    let name: *mut c_char;
    let roident: ReplOriginId;

    replorigin_check_prerequisites(false, false);

    name = text_to_cstring(DatumGetPointer(PG_GETARG_DATUM(fcinfo, 0)) as *mut text);
    roident = replorigin_by_name(name, true);

    pfree(name.cast::<c_void>());

    if OidIsValid(roident as Oid) {
        /* PG_RETURN_OID(roident) */
        return ObjectIdGetDatum(roident as Oid);
    }
    PG_RETURN_NULL!(fcinfo);
}

/*
 * Setup a replication origin for this session.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_replication_origin_session_setup(fcinfo: FunctionCallInfo) -> Datum {
    let name: *mut c_char;
    let origin: ReplOriginId;
    let pid: c_int;

    replorigin_check_prerequisites(true, false);

    name = text_to_cstring(DatumGetPointer(PG_GETARG_DATUM(fcinfo, 0)) as *mut text);
    origin = replorigin_by_name(name, false);
    pid = PG_GETARG_INT32(fcinfo, 1);
    replorigin_session_setup(origin, pid);

    replorigin_xact_state.origin = origin;

    pfree(name.cast::<c_void>());

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * Reset previously setup origin in this session
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn pg_replication_origin_session_reset(fcinfo: FunctionCallInfo) -> Datum {
    replorigin_check_prerequisites(true, false);

    replorigin_session_reset();

    replorigin_xact_clear(true);

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * Has a replication origin been setup for this session.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn pg_replication_origin_session_is_setup(fcinfo: FunctionCallInfo) -> Datum {
    replorigin_check_prerequisites(false, false);

    /* PG_RETURN_BOOL(...) */
    BoolGetDatum(replorigin_xact_state.origin as c_int != InvalidReplOriginId)
}

/*
 * Return the replication progress for origin setup in the current session.
 *
 * If 'flush' is set to true it is ensured that the returned value corresponds
 * to a local transaction that has been flushed. This is useful if asynchronous
 * commits are used when replaying replicated transactions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_replication_origin_session_progress(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_replication_origin_session_progress);
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
    let mut remote_lsn: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
    let flush: bool = PG_GETARG_BOOL(fcinfo, 0);

    replorigin_check_prerequisites(true, false);

    if session_replication_state.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("no replication origin is configured")
        );
    }

    remote_lsn = replorigin_session_get_progress(flush);

    if !XLogRecPtrIsValid(remote_lsn) {
        PG_RETURN_NULL!(fcinfo);
    }

    /* PG_RETURN_LSN(remote_lsn) */
    LSNGetDatum(remote_lsn)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_replication_origin_xact_setup(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_replication_origin_xact_setup);
    let location: XLogRecPtr = PG_GETARG_LSN(fcinfo, 0);

    replorigin_check_prerequisites(true, false);

    if session_replication_state.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("no replication origin is configured")
        );
    }

    replorigin_xact_state.origin_lsn = location;
    replorigin_xact_state.origin_timestamp = PG_GETARG_TIMESTAMPTZ(fcinfo, 1);

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn pg_replication_origin_xact_reset(fcinfo: FunctionCallInfo) -> Datum {
    replorigin_check_prerequisites(true, false);

    /* Do not clear the session origin */
    replorigin_xact_clear(false);

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_replication_origin_advance(fcinfo: FunctionCallInfo) -> Datum {
    let name: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let remote_commit: XLogRecPtr = PG_GETARG_LSN(fcinfo, 1);
    let node: ReplOriginId;

    replorigin_check_prerequisites(true, false);

    /* lock to prevent the replication origin from vanishing */
    LockRelationOid(ReplicationOriginRelationId as Oid, RowExclusiveLock);

    node = replorigin_by_name(text_to_cstring(name), false);

    /*
     * Can't sensibly pass a local commit to be flushed at checkpoint - this
     * xact hasn't committed yet. This is why this function should be used to
     * set up the initial replication state, but not for replay.
     */
    replorigin_advance(
        node,
        remote_commit,
        InvalidXLogRecPtr as XLogRecPtr,
        true, /* go backward */
        true, /* WAL log */
    );

    UnlockRelationOid(ReplicationOriginRelationId as Oid, RowExclusiveLock);

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * Return the replication progress for an individual replication origin.
 *
 * If 'flush' is set to true it is ensured that the returned value corresponds
 * to a local transaction that has been flushed. This is useful if asynchronous
 * commits are used when replaying replicated transactions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_replication_origin_progress(fcinfo: FunctionCallInfo) -> Datum {
    let name: *mut c_char;
    let flush: bool;
    let roident: ReplOriginId;
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
    let mut remote_lsn: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;

    replorigin_check_prerequisites(true, true);

    name = text_to_cstring(DatumGetPointer(PG_GETARG_DATUM(fcinfo, 0)) as *mut text);
    flush = PG_GETARG_BOOL(fcinfo, 1);

    roident = replorigin_by_name(name, false);
    Assert!(OidIsValid(roident as Oid));

    remote_lsn = replorigin_get_progress(roident, flush);

    if !XLogRecPtrIsValid(remote_lsn) {
        PG_RETURN_NULL!(fcinfo);
    }

    /* PG_RETURN_LSN(remote_lsn) */
    LSNGetDatum(remote_lsn)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_show_replication_origin_status(fcinfo: FunctionCallInfo) -> Datum {
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    let mut i: c_int;
    /* #define REPLICATION_ORIGIN_PROGRESS_COLS 4 */
    const REPLICATION_ORIGIN_PROGRESS_COLS: usize = 4;

    /* we want to return 0 rows if slot is set to zero */
    replorigin_check_prerequisites(false, true);

    InitMaterializedSRF(fcinfo, 0);

    /* prevent slots from being concurrently dropped */
    LWLockAcquire(ReplicationOriginLock(), LW_SHARED);

    /*
     * Iterate through all possible replication_states, display if they are
     * filled. Note that we do not take any locks, so slightly corrupted/out
     * of date values are a possibility.
     */
    i = 0;
    while i < max_active_replication_origins {
        let state: *mut ReplicationState;
        /* uninitialized in the C; both are memset below before use */
        let mut values: [Datum; REPLICATION_ORIGIN_PROGRESS_COLS] =
            [0; REPLICATION_ORIGIN_PROGRESS_COLS];
        let mut nulls: [bool; REPLICATION_ORIGIN_PROGRESS_COLS] =
            [false; REPLICATION_ORIGIN_PROGRESS_COLS];
        let mut roname: *mut c_char = null_mut();

        state = replication_state_at(i);

        /* unused slot, nothing to display */
        if (*state).roident as c_int == InvalidReplOriginId {
            i += 1;
            continue;
        }

        memset(
            values.as_mut_ptr().cast::<c_void>(),
            0,
            size_of::<[Datum; REPLICATION_ORIGIN_PROGRESS_COLS]>(),
        );
        memset(
            nulls.as_mut_ptr().cast::<c_void>(),
            1,
            size_of::<[bool; REPLICATION_ORIGIN_PROGRESS_COLS]>(),
        );

        values[0] = ObjectIdGetDatum((*state).roident as Oid);
        nulls[0] = false;

        /*
         * We're not preventing the origin to be dropped concurrently, so
         * silently accept that it might be gone.
         */
        if replorigin_by_oid((*state).roident, true, &raw mut roname) {
            values[1] = CStringGetTextDatum(roname);
            nulls[1] = false;
        }

        LWLockAcquire(&raw mut (*state).lock, LW_SHARED);

        values[2] = LSNGetDatum((*state).remote_lsn);
        nulls[2] = false;

        values[3] = LSNGetDatum((*state).local_lsn);
        nulls[3] = false;

        LWLockRelease(&raw mut (*state).lock);

        tuplestore_putvalues(
            (*rsinfo).setResult,
            (*rsinfo).setDesc,
            values.as_mut_ptr(),
            nulls.as_mut_ptr(),
        );
        i += 1;
    }

    LWLockRelease(ReplicationOriginLock());

    /* #undef REPLICATION_ORIGIN_PROGRESS_COLS */

    0 as Datum
}
