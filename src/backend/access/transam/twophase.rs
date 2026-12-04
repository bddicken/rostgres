/*-------------------------------------------------------------------------
 *
 * twophase.rs
 *		Two-phase commit support functions.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *		src/backend/access/transam/twophase.rs
 *
 * Ported from twophase.c.
 *
 * NOTES
 *		Each global transaction is associated with a global transaction
 *		identifier (GID). The client assigns a GID to a postgres
 *		transaction with the PREPARE TRANSACTION command.
 *
 *		We keep all active global transactions in a shared memory array.
 *		When the PREPARE TRANSACTION command is issued, the GID is
 *		reserved for the transaction in the array. This is done before
 *		a WAL entry is made, because the reservation checks for duplicate
 *		GIDs and aborts the transaction if there already is a global
 *		transaction in prepared state with the same GID.
 *
 *		A global transaction (gxact) also has dummy PGPROC; this is what keeps
 *		the XID considered running by TransactionIdIsInProgress.  It is also
 *		convenient as a PGPROC to hook the gxact's locks to.
 *
 *		Information to recover prepared transactions in case of crash is
 *		now stored in WAL for the common case. In some cases there will be
 *		an extended period between preparing a GXACT and commit/abort, in
 *		which case we need to separately record prepared transaction data
 *		in permanent storage. This includes locking information, pending
 *		notifications etc. All that state information is written to the
 *		per-transaction state file in the pg_twophase directory.
 *		All prepared transactions will be written prior to shutdown.
 *
 *		Life track of state data is following:
 *
 *		* On PREPARE TRANSACTION backend writes state data only to the WAL and
 *		  stores pointer to the start of the WAL record in
 *		  gxact->prepare_start_lsn.
 *		* If COMMIT occurs before checkpoint then backend reads data from WAL
 *		  using prepare_start_lsn.
 *		* On checkpoint state data copied to files in pg_twophase directory and
 *		  fsynced
 *		* If COMMIT happens after checkpoint then backend reads state data from
 *		  files
 *
 *		During replay and replication, TwoPhaseState also holds information
 *		about active prepared transactions that haven't been moved to disk yet.
 *
 *		Replay of twophase records happens by the following rules:
 *
 *		* At the beginning of recovery, pg_twophase is scanned once, filling
 *		  TwoPhaseState with entries marked with gxact->inredo and
 *		  gxact->ondisk.  Two-phase file data older than the XID horizon of
 *		  the redo position are discarded.
 *		* On PREPARE redo, the transaction is added to TwoPhaseState->prepXacts.
 *		  gxact->inredo is set to true for such entries.
 *		* On Checkpoint we iterate through TwoPhaseState->prepXacts entries
 *		  that have gxact->inredo set and are behind the redo_horizon. We
 *		  save them to disk and then switch gxact->ondisk to true.
 *		* On COMMIT/ABORT we delete the entry from TwoPhaseState->prepXacts.
 *		  If gxact->ondisk is true, the corresponding entry from the disk
 *		  is additionally deleted.
 *		* RecoverPreparedTransactions(), StandbyRecoverPreparedTransactions()
 *		  and PrescanPreparedTransactions() have been modified to go through
 *		  gxact->inredo entries that have not made it to disk.
 *
 * Port notes.
 *
 * GlobalTransactionData is defined here, as in the C; twophase.h only
 * declares it, so the bindings' GlobalTransaction points to an opaque
 * struct.  The exported functions take and return the bindings' type and
 * convert it once, on entry or at the return.
 *
 * The TRACE_POSTGRESQL_TWOPHASE_CHECKPOINT_* probes, like every probe in a
 * build without dtrace, expand to "do {} while (0)"; they are kept as
 * comments, in place.
 *
 * The C leaves two structs uninitialized on its stack and copies them, with
 * their padding, into the state image that reaches WAL and the state files:
 * the TwoPhaseFileHeader of StartPrepare() (one padding byte, at offset 53,
 * between initfileinval and gidlen) and the TwoPhaseRecordOnDisk of
 * RegisterTwoPhaseRecord() (one padding byte, at offset 5, between rmid and
 * info).  The port zeroes both (RULES.md, section 9).  The MAXALIGN padding
 * after each piece of the image comes from palloc() in both, never zeroed.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::{ENOENT, ENOSPC, errno, memcpy, sscanf, strcmp, strcpy, strlen, strspn};
use pg_sys::*;

pg_check_decl!(AtAbort_Twophase());
pg_check_decl!(PostPrepare_Twophase());
pg_check_decl!(MarkAsPreparing(_, _, _, _, _));
pg_check_decl!(pg_prepared_xact(_));
pg_check_decl!(TwoPhaseGetXidByVirtualXID(_, _));
pg_check_decl!(TwoPhaseGetDummyProcNumber(_, _));
pg_check_decl!(TwoPhaseGetDummyProc(_, _));
pg_check_decl!(StartPrepare(_));
pg_check_decl!(EndPrepare(_));
pg_check_decl!(RegisterTwoPhaseRecord(_, _, _, _));
pg_check_decl!(StandbyTransactionIdIsPrepared(_));
pg_check_decl!(FinishPreparedTransaction(_, _));
pg_check_decl!(CheckPointTwoPhase(_));
pg_check_decl!(restoreTwoPhaseData());
pg_check_decl!(PrescanPreparedTransactions(_, _));
pg_check_decl!(StandbyRecoverPreparedTransactions());
pg_check_decl!(RecoverPreparedTransactions());
pg_check_decl!(PrepareRedoAdd(_, _, _, _, _));
pg_check_decl!(PrepareRedoRemove(_, _));
pg_check_decl!(LookupGXact(_, _, _));
pg_check_decl!(TwoPhaseTransactionGid(_, _, _, _));
pg_check_decl!(LookupGXactBySubid(_));
pg_check_decl!(TwoPhaseGetOldestXidInCommit());

/*
 * Directory where Two-phase commit files reside within PGDATA
 */
/* #define TWOPHASE_DIR "pg_twophase" */
const TWOPHASE_DIR: &CStr = c"pg_twophase";

/* the TWOPHASE_DIR pasted into the formats `TWOPHASE_DIR "/..."` below */
const _: () = assert!(matches!(TWOPHASE_DIR.to_bytes(), b"pg_twophase"));

/* GUC variable, can't be changed after startup */
#[unsafe(no_mangle)]
pub static mut max_prepared_xacts: c_int = 0;

/* max_prepared_xacts has the type access/twophase.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::max_prepared_xacts,
            &raw mut max_prepared_xacts,
        ];
    }
};

/*
 * This struct describes one global transaction that is in prepared state
 * or attempting to become prepared.
 *
 * The lifecycle of a global transaction is:
 *
 * 1. After checking that the requested GID is not in use, set up an entry in
 * the TwoPhaseState->prepXacts array with the correct GID and valid = false,
 * and mark it as locked by my backend.
 *
 * 2. After successfully completing prepare, set valid = true and enter the
 * referenced PGPROC into the global ProcArray.
 *
 * 3. To begin COMMIT PREPARED or ROLLBACK PREPARED, check that the entry is
 * valid and not locked, then mark the entry as locked by storing my current
 * proc number into locking_backend.  This prevents concurrent attempts to
 * commit or rollback the same prepared xact.
 *
 * 4. On completion of COMMIT PREPARED or ROLLBACK PREPARED, remove the entry
 * from the ProcArray and the TwoPhaseState->prepXacts array and return it to
 * the freelist.
 *
 * Note that if the preparing transaction fails between steps 1 and 2, the
 * entry must be removed so that the GID and the GlobalTransaction struct
 * can be reused.  See AtAbort_Twophase().
 *
 * typedef struct GlobalTransactionData *GlobalTransaction appears in
 * twophase.h
 */

#[repr(C)]
struct GlobalTransactionData {
    next: GlobalTransaction,  /* list link for free list */
    pgprocno: c_int,          /* ID of associated dummy PGPROC */
    prepared_at: TimestampTz, /* time of preparation */

    /*
     * Note that we need to keep track of two LSNs for each GXACT. We keep
     * track of the start LSN because this is the address we must use to read
     * state data back from WAL when committing a prepared GXACT. We keep
     * track of the end LSN because that is the LSN we need to wait for prior
     * to commit.
     */
    prepare_start_lsn: XLogRecPtr, /* XLOG offset of prepare record start */
    prepare_end_lsn: XLogRecPtr,   /* XLOG offset of prepare record end */
    fxid: FullTransactionId,       /* The GXACT full xid */

    owner: Oid,                      /* ID of user that executed the xact */
    locking_backend: ProcNumber,     /* backend currently working on the xact */
    valid: bool,                     /* true if PGPROC entry is in proc array */
    ondisk: bool,                    /* true if prepare state file is on disk */
    inredo: bool,                    /* true if entry was added via xlog_redo */
    gid: [c_char; GIDSIZE as usize], /* The GID assigned to the prepared xact */
}

/* typedef struct GlobalTransactionData *GlobalTransaction (twophase.h) */
type GlobalTransaction = *mut GlobalTransactionData;

/* sizes and offsets of the C's struct, from a C program built against the headers */
const _: () = {
    assert!(size_of::<GlobalTransactionData>() == 264);
    assert!(core::mem::offset_of!(GlobalTransactionData, next) == 0);
    assert!(core::mem::offset_of!(GlobalTransactionData, pgprocno) == 8);
    assert!(core::mem::offset_of!(GlobalTransactionData, prepared_at) == 16);
    assert!(core::mem::offset_of!(GlobalTransactionData, prepare_start_lsn) == 24);
    assert!(core::mem::offset_of!(GlobalTransactionData, prepare_end_lsn) == 32);
    assert!(core::mem::offset_of!(GlobalTransactionData, fxid) == 40);
    assert!(core::mem::offset_of!(GlobalTransactionData, owner) == 48);
    assert!(core::mem::offset_of!(GlobalTransactionData, locking_backend) == 52);
    assert!(core::mem::offset_of!(GlobalTransactionData, valid) == 56);
    assert!(core::mem::offset_of!(GlobalTransactionData, ondisk) == 57);
    assert!(core::mem::offset_of!(GlobalTransactionData, inredo) == 58);
    assert!(core::mem::offset_of!(GlobalTransactionData, gid) == 59);
};

/*
 * Two Phase Commit shared state.  Access to this struct is protected
 * by TwoPhaseStateLock.
 */
#[repr(C)]
struct TwoPhaseStateData {
    /* Head of linked list of free GlobalTransactionData structs */
    freeGXacts: GlobalTransaction,

    /* Number of valid prepXacts entries. */
    numPrepXacts: c_int,

    /* There are max_prepared_xacts items in this array */
    prepXacts: [GlobalTransaction; 0],
}

const _: () = {
    assert!(size_of::<TwoPhaseStateData>() == 16);
    assert!(core::mem::offset_of!(TwoPhaseStateData, freeGXacts) == 0);
    assert!(core::mem::offset_of!(TwoPhaseStateData, numPrepXacts) == 8);
    assert!(core::mem::offset_of!(TwoPhaseStateData, prepXacts) == 16);
};

static mut TwoPhaseState: *mut TwoPhaseStateData = null_mut();

/* TwoPhaseState->prepXacts: the address of the flexible array member */
#[inline(always)]
unsafe fn prepXacts() -> *mut GlobalTransaction {
    (&raw mut (*TwoPhaseState).prepXacts).cast::<GlobalTransaction>()
}

/*
 * static void TwoPhaseShmemRequest(void *arg);
 * static void TwoPhaseShmemInit(void *arg);
 */

#[unsafe(no_mangle)]
pub static TwoPhaseShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(TwoPhaseShmemRequest),
    init_fn: Some(TwoPhaseShmemInit),
    attach_fn: None,
    opaque_arg: null_mut(),
};

/* TwoPhaseShmemCallbacks has the type storage/subsystems.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::TwoPhaseShmemCallbacks,
            &raw const TwoPhaseShmemCallbacks,
        ];
    }
};

/*
 * Global transaction entry currently locked by us, if any.  Note that any
 * access to the entry pointed to by this variable must be protected by
 * TwoPhaseStateLock, though obviously the pointer itself doesn't need to be
 * (since it's just local memory).
 */
static mut MyLockedGxact: GlobalTransaction = null_mut();

static mut twophaseExitRegistered: bool = false;

/*
 * static void PrepareRedoRemoveFull(FullTransactionId fxid, bool giveWarning);
 * static void RecordTransactionCommitPrepared(TransactionId xid,
 *											int nchildren,
 *											TransactionId *children,
 *											int nrels,
 *											RelFileLocator *rels,
 *											int nstats,
 *											xl_xact_stats_item *stats,
 *											int ninvalmsgs,
 *											SharedInvalidationMessage *invalmsgs,
 *											bool initfileinval,
 *											const char *gid);
 * static void RecordTransactionAbortPrepared(TransactionId xid,
 *										   int nchildren,
 *										   TransactionId *children,
 *										   int nrels,
 *										   RelFileLocator *rels,
 *										   int nstats,
 *										   xl_xact_stats_item *stats,
 *										   const char *gid);
 * static void ProcessRecords(char *bufptr, FullTransactionId fxid,
 *						   const TwoPhaseCallback callbacks[]);
 * static void RemoveGXact(GlobalTransaction gxact);
 *
 * static void XlogReadTwoPhaseData(XLogRecPtr lsn, char **buf, int *len);
 * static char *ProcessTwoPhaseBuffer(FullTransactionId fxid,
 *								   XLogRecPtr prepare_start_lsn,
 *								   bool fromdisk, bool setParent, bool setNextXid);
 * static void MarkAsPreparingGuts(GlobalTransaction gxact, FullTransactionId fxid,
 *								const char *gid, TimestampTz prepared_at, Oid owner,
 *								Oid databaseid);
 * static void RemoveTwoPhaseFile(FullTransactionId fxid, bool giveWarning);
 * static void RecreateTwoPhaseFile(FullTransactionId fxid, void *content, int len);
 */

/*
 * Register shared memory for two-phase state.
 */
#[allow(unused_variables)]
unsafe extern "C" fn TwoPhaseShmemRequest(arg: *mut c_void) {
    let mut size: Size;

    /* Need the fixed struct, the array of pointers, and the GTD structs */
    size = core::mem::offset_of!(TwoPhaseStateData, prepXacts);
    /* (the int max_prepared_xacts is converted to the Size parameter) */
    size = add_size(
        size,
        mul_size(max_prepared_xacts as Size, size_of::<GlobalTransaction>()),
    );
    size = MAXALIGN(size);
    size = add_size(
        size,
        mul_size(
            max_prepared_xacts as Size,
            size_of::<GlobalTransactionData>(),
        ),
    );
    /* (the Size is converted to the ssize_t field) */
    ShmemRequestStruct!(
        name: c"Prepared Transaction Table".as_ptr(),
        size: size as isize,
        ptr: (&raw mut TwoPhaseState).cast::<*mut c_void>(),
    );
}

/*
 * Initialize shared memory for two-phase state.
 */
#[allow(unused_variables)]
unsafe extern "C" fn TwoPhaseShmemInit(arg: *mut c_void) {
    let gxacts: GlobalTransaction;
    let mut i: c_int;

    (*TwoPhaseState).freeGXacts = null_mut();
    (*TwoPhaseState).numPrepXacts = 0;

    /*
     * Initialize the linked list of free GlobalTransactionData structs
     */
    /* (the int max_prepared_xacts is converted to size_t for the product) */
    gxacts = (TwoPhaseState as *mut c_char).add(MAXALIGN(
        core::mem::offset_of!(TwoPhaseStateData, prepXacts)
            .wrapping_add(size_of::<GlobalTransaction>().wrapping_mul(max_prepared_xacts as Size)),
    )) as GlobalTransaction;
    i = 0;
    while i < max_prepared_xacts {
        /* insert into linked list */
        (*gxacts.offset(i as isize)).next = (*TwoPhaseState).freeGXacts;
        (*TwoPhaseState).freeGXacts = gxacts.offset(i as isize);

        /* associate it with a PGPROC assigned by ProcGlobalShmemInit */
        /* (the ptrdiff_t is converted to the int field) */
        (*gxacts.offset(i as isize)).pgprocno =
            GetNumberFromPGProc(PreparedXactProcs.offset(i as isize)) as c_int;
        i += 1;
    }
}

/*
 * Exit hook to unlock the global transaction entry we're working on.
 */
#[allow(unused_variables)]
unsafe extern "C" fn AtProcExit_Twophase(code: c_int, arg: Datum) {
    /* same logic as abort */
    AtAbort_Twophase();
}

/*
 * Abort hook to unlock the global transaction entry we're working on.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtAbort_Twophase() {
    if MyLockedGxact.is_null() {
        return;
    }

    /*
     * What to do with the locked global transaction entry?  If we were in the
     * process of preparing the transaction, but haven't written the WAL
     * record and state file yet, the transaction must not be considered as
     * prepared.  Likewise, if we are in the process of finishing an
     * already-prepared transaction, and fail after having already written the
     * 2nd phase commit or rollback record to the WAL, the transaction should
     * not be considered as prepared anymore.  In those cases, just remove the
     * entry from shared memory.
     *
     * Otherwise, the entry must be left in place so that the transaction can
     * be finished later, so just unlock it.
     *
     * If we abort during prepare, after having written the WAL record, we
     * might not have transferred all locks and other state to the prepared
     * transaction yet.  Likewise, if we abort during commit or rollback,
     * after having written the WAL record, we might not have released all the
     * resources held by the transaction yet.  In those cases, the in-memory
     * state can be wrong, but it's too late to back out.
     */
    LWLockAcquire(TwoPhaseStateLock(), LW_EXCLUSIVE);
    if !(*MyLockedGxact).valid {
        RemoveGXact(MyLockedGxact);
    } else {
        (*MyLockedGxact).locking_backend = INVALID_PROC_NUMBER;
    }
    LWLockRelease(TwoPhaseStateLock());

    MyLockedGxact = null_mut();
}

/*
 * This is called after we have finished transferring state to the prepared
 * PGPROC entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PostPrepare_Twophase() {
    LWLockAcquire(TwoPhaseStateLock(), LW_EXCLUSIVE);
    (*MyLockedGxact).locking_backend = INVALID_PROC_NUMBER;
    LWLockRelease(TwoPhaseStateLock());

    MyLockedGxact = null_mut();
}

/*
 * MarkAsPreparing
 *		Reserve the GID for the given transaction.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MarkAsPreparing(
    fxid: FullTransactionId,
    gid: *const c_char,
    prepared_at: TimestampTz,
    owner: Oid,
    databaseid: Oid,
) -> pg_sys::GlobalTransaction {
    pg_func!(MarkAsPreparing);
    let mut gxact: GlobalTransaction;
    let mut i: c_int;

    /* (the int GIDSIZE is converted to size_t) */
    if strlen(gid) >= GIDSIZE as usize {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("transaction identifier \"%s\" is too long", gid)
        );
    }

    /* fail immediately if feature is disabled */
    if max_prepared_xacts == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("prepared transactions are disabled"),
            errhint!("Set \"max_prepared_transactions\" to a nonzero value.")
        );
    }

    /* on first call, register the exit hook */
    if !twophaseExitRegistered {
        before_shmem_exit(Some(AtProcExit_Twophase), 0);
        twophaseExitRegistered = true;
    }

    LWLockAcquire(TwoPhaseStateLock(), LW_EXCLUSIVE);

    /* Check for conflicting GID */
    i = 0;
    while i < (*TwoPhaseState).numPrepXacts {
        gxact = *prepXacts().offset(i as isize);
        if strcmp((&raw const (*gxact).gid).cast::<c_char>(), gid) == 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!("transaction identifier \"%s\" is already in use", gid)
            );
        }
        i += 1;
    }

    /* Get a free gxact from the freelist */
    if (*TwoPhaseState).freeGXacts.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("maximum number of prepared transactions reached"),
            errhint!(
                "Increase \"max_prepared_transactions\" (currently %d).",
                max_prepared_xacts
            )
        );
    }
    gxact = (*TwoPhaseState).freeGXacts;
    (*TwoPhaseState).freeGXacts = (*gxact).next;

    MarkAsPreparingGuts(gxact, fxid, gid, prepared_at, owner, databaseid);

    (*gxact).ondisk = false;

    /* And insert it into the active array */
    Assert!((*TwoPhaseState).numPrepXacts < max_prepared_xacts);
    /* TwoPhaseState->prepXacts[TwoPhaseState->numPrepXacts++] = gxact; */
    *prepXacts().offset((*TwoPhaseState).numPrepXacts as isize) = gxact;
    (*TwoPhaseState).numPrepXacts += 1;

    LWLockRelease(TwoPhaseStateLock());

    gxact.cast()
}

/*
 * MarkAsPreparingGuts
 *
 * This uses a gxact struct and puts it into the active array.
 * NOTE: this is also used when reloading a gxact after a crash; so avoid
 * assuming that we can use very much backend context.
 *
 * Note: This function should be called with appropriate locks held.
 */
unsafe fn MarkAsPreparingGuts(
    gxact: GlobalTransaction,
    fxid: FullTransactionId,
    gid: *const c_char,
    prepared_at: TimestampTz,
    owner: Oid,
    databaseid: Oid,
) {
    let proc_: *mut PGPROC;
    let mut i: c_int;
    let xid: TransactionId = XidFromFullTransactionId(fxid);

    Assert!(LWLockHeldByMeInMode(TwoPhaseStateLock(), LW_EXCLUSIVE));

    Assert!(!gxact.is_null());
    proc_ = GetPGProcByNumber((*gxact).pgprocno);

    /* Initialize the PGPROC entry */
    MemSet(proc_, 0, size_of::<PGPROC>());
    (*proc_).waitStatus = PROC_WAIT_STATUS_OK;
    if LocalTransactionIdIsValid((*MyProc).vxid.lxid) {
        /* clone VXID, for TwoPhaseGetXidByVirtualXID() to find */
        (*proc_).vxid.lxid = (*MyProc).vxid.lxid;
        (*proc_).vxid.procNumber = MyProcNumber;
    } else {
        Assert!(AmStartupProcess() || !IsPostmasterEnvironment);
        /* GetLockConflicts() uses this to specify a wait on the XID */
        (*proc_).vxid.lxid = xid;
        (*proc_).vxid.procNumber = INVALID_PROC_NUMBER;
    }
    (*proc_).xid = xid;
    Assert!((*proc_).xmin == InvalidTransactionId);
    (*proc_).delayChkptFlags = 0;
    (*proc_).statusFlags = 0;
    (*proc_).pid = 0;
    (*proc_).databaseId = databaseid;
    (*proc_).roleId = owner;
    (*proc_).tempNamespaceId = InvalidOid;
    (*proc_).backendType = B_INVALID;
    /* (the enum value is converted to the uint8 field) */
    (*proc_).lwWaiting = LW_WS_NOT_WAITING as uint8;
    (*proc_).lwWaitMode = 0;
    (*proc_).waitLock = null_mut();
    dlist_node_init(&raw mut (*proc_).waitLink);
    (*proc_).waitProcLock = null_mut();
    pg_atomic_init_u64(&raw mut (*proc_).waitStart, 0);
    i = 0;
    while i < NUM_LOCK_PARTITIONS as c_int {
        dlist_init((&raw mut (*proc_).myProcLocks[0]).offset(i as isize));
        i += 1;
    }
    /* subxid data must be filled later by GXactLoadSubxactData */
    (*proc_).subxidStatus.overflowed = false;
    (*proc_).subxidStatus.count = 0;

    (*gxact).prepared_at = prepared_at;
    (*gxact).fxid = fxid;
    (*gxact).owner = owner;
    (*gxact).locking_backend = MyProcNumber;
    (*gxact).valid = false;
    (*gxact).inredo = false;
    strcpy((&raw mut (*gxact).gid).cast::<c_char>(), gid);

    /*
     * Remember that we have this GlobalTransaction entry locked for us. If we
     * abort after this, we must release it.
     */
    MyLockedGxact = gxact;
}

/*
 * GXactLoadSubxactData
 *
 * If the transaction being persisted had any subtransactions, this must
 * be called before MarkAsPrepared() to load information into the dummy
 * PGPROC.
 */
unsafe fn GXactLoadSubxactData(
    gxact: GlobalTransaction,
    mut nsubxacts: c_int,
    children: *mut TransactionId,
) {
    let proc_: *mut PGPROC = GetPGProcByNumber((*gxact).pgprocno);

    /* We need no extra lock since the GXACT isn't valid yet */
    if nsubxacts > PGPROC_MAX_CACHED_SUBXIDS {
        (*proc_).subxidStatus.overflowed = true;
        nsubxacts = PGPROC_MAX_CACHED_SUBXIDS;
    }
    if nsubxacts > 0 {
        /* (the int nsubxacts, 1 to 64 here, is converted to size_t) */
        memcpy(
            (&raw mut (*proc_).subxids.xids).cast::<c_void>(),
            children.cast::<c_void>(),
            nsubxacts as usize * size_of::<TransactionId>(),
        );
        /* (the int, 1 to 64, is converted to the uint8 field) */
        (*proc_).subxidStatus.count = nsubxacts as uint8;
    }
}

/*
 * MarkAsPrepared
 *		Mark the GXACT as fully valid, and enter it into the global ProcArray.
 *
 * lock_held indicates whether caller already holds TwoPhaseStateLock.
 */
unsafe fn MarkAsPrepared(gxact: GlobalTransaction, lock_held: bool) {
    /* Lock here may be overkill, but I'm not convinced of that ... */
    if !lock_held {
        LWLockAcquire(TwoPhaseStateLock(), LW_EXCLUSIVE);
    }
    Assert!(!(*gxact).valid);
    (*gxact).valid = true;
    if !lock_held {
        LWLockRelease(TwoPhaseStateLock());
    }

    /*
     * Put it into the global ProcArray so TransactionIdIsInProgress considers
     * the XID as still running.
     */
    ProcArrayAdd(GetPGProcByNumber((*gxact).pgprocno));
}

/*
 * LockGXact
 *		Locate the prepared transaction and mark it busy for COMMIT or PREPARE.
 */
unsafe fn LockGXact(gid: *const c_char, user: Oid) -> GlobalTransaction {
    pg_func!(LockGXact);
    let mut i: c_int;

    /* on first call, register the exit hook */
    if !twophaseExitRegistered {
        before_shmem_exit(Some(AtProcExit_Twophase), 0);
        twophaseExitRegistered = true;
    }

    LWLockAcquire(TwoPhaseStateLock(), LW_EXCLUSIVE);

    i = 0;
    while i < (*TwoPhaseState).numPrepXacts {
        let gxact: GlobalTransaction = *prepXacts().offset(i as isize);
        let proc_: *mut PGPROC = GetPGProcByNumber((*gxact).pgprocno);

        /* Ignore not-yet-valid GIDs */
        if !(*gxact).valid {
            i += 1;
            continue;
        }
        if strcmp((&raw const (*gxact).gid).cast::<c_char>(), gid) != 0 {
            i += 1;
            continue;
        }

        /* Found it, but has someone else got it locked? */
        if (*gxact).locking_backend != INVALID_PROC_NUMBER {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!("prepared transaction with identifier \"%s\" is busy", gid)
            );
        }

        if user != (*gxact).owner && !superuser_arg(user) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!("permission denied to finish prepared transaction"),
                errhint!("Must be superuser or the user that prepared the transaction.")
            );
        }

        /*
         * Note: it probably would be possible to allow committing from
         * another database; but at the moment NOTIFY is known not to work and
         * there may be some other issues as well.  Hence disallow until
         * someone gets motivated to make it work.
         */
        if MyDatabaseId != (*proc_).databaseId {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("prepared transaction belongs to another database"),
                errhint!(
                    "Connect to the database where the transaction was prepared to finish it."
                )
            );
        }

        /* OK for me to lock it */
        (*gxact).locking_backend = MyProcNumber;
        MyLockedGxact = gxact;

        LWLockRelease(TwoPhaseStateLock());

        return gxact;
    }

    LWLockRelease(TwoPhaseStateLock());

    ereport!(
        ERROR,
        errcode(ERRCODE_UNDEFINED_OBJECT),
        errmsg!(
            "prepared transaction with identifier \"%s\" does not exist",
            gid
        )
    );

    /* NOTREACHED */
    /* return NULL; */
}

/*
 * RemoveGXact
 *		Remove the prepared transaction from the shared memory array.
 *
 * NB: caller should have already removed it from ProcArray
 */
unsafe fn RemoveGXact(gxact: GlobalTransaction) {
    pg_func!(RemoveGXact);
    let mut i: c_int;

    Assert!(LWLockHeldByMeInMode(TwoPhaseStateLock(), LW_EXCLUSIVE));

    i = 0;
    while i < (*TwoPhaseState).numPrepXacts {
        if gxact == *prepXacts().offset(i as isize) {
            /* remove from the active array */
            (*TwoPhaseState).numPrepXacts -= 1;
            *prepXacts().offset(i as isize) =
                *prepXacts().offset((*TwoPhaseState).numPrepXacts as isize);

            /* and put it back in the freelist */
            (*gxact).next = (*TwoPhaseState).freeGXacts;
            (*TwoPhaseState).freeGXacts = gxact;

            return;
        }
        i += 1;
    }

    elog!(
        ERROR,
        "failed to find %p in GlobalTransaction array",
        gxact as *mut c_void
    );
}

/*
 * Returns an array of all prepared transactions for the user-level
 * function pg_prepared_xact.
 *
 * The returned array and all its elements are copies of internal data
 * structures, to minimize the time we need to hold the TwoPhaseStateLock.
 *
 * WARNING -- we return even those transactions that are not fully prepared
 * yet.  The caller should filter them out if he doesn't want them.
 *
 * The returned array is palloc'd.
 */
unsafe fn GetPreparedTransactionList(gxacts: *mut GlobalTransaction) -> c_int {
    let array: GlobalTransaction;
    let num: c_int;
    let mut i: c_int;

    LWLockAcquire(TwoPhaseStateLock(), LW_SHARED);

    if (*TwoPhaseState).numPrepXacts == 0 {
        LWLockRelease(TwoPhaseStateLock());

        *gxacts = null_mut();
        return 0;
    }

    num = (*TwoPhaseState).numPrepXacts;
    /* (the int num is converted to the Size parameter) */
    array = palloc_array::<GlobalTransactionData>(num as Size);
    *gxacts = array;
    i = 0;
    while i < num {
        memcpy(
            array.offset(i as isize).cast::<c_void>(),
            (*prepXacts().offset(i as isize)).cast::<c_void>(),
            size_of::<GlobalTransactionData>(),
        );
        i += 1;
    }

    LWLockRelease(TwoPhaseStateLock());

    num
}

/* Working status for pg_prepared_xact */
#[repr(C)]
struct Working_State {
    array: GlobalTransaction,
    ngxacts: c_int,
    currIdx: c_int,
}

const _: () = {
    assert!(size_of::<Working_State>() == 16);
    assert!(core::mem::offset_of!(Working_State, array) == 0);
    assert!(core::mem::offset_of!(Working_State, ngxacts) == 8);
    assert!(core::mem::offset_of!(Working_State, currIdx) == 12);
};

/*
 * pg_prepared_xact
 *		Produce a view with one row per prepared transaction.
 *
 * This function is here so we don't have to export the
 * GlobalTransactionData struct definition.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_prepared_xact(fcinfo: FunctionCallInfo) -> Datum {
    let mut funcctx: *mut FuncCallContext;
    let mut status: *mut Working_State;

    if SRF_IS_FIRSTCALL(fcinfo) {
        let tupdesc: TupleDesc;
        let oldcontext: MemoryContext;

        /* create a function context for cross-call persistence */
        funcctx = SRF_FIRSTCALL_INIT(fcinfo);

        /*
         * Switch to memory context appropriate for multiple function calls
         */
        oldcontext = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);

        /* build tupdesc for result tuples */
        /* this had better match pg_prepared_xacts view in system_views.sql */
        tupdesc = CreateTemplateTupleDesc(5);
        TupleDescInitEntry(
            tupdesc,
            1 as AttrNumber,
            c"transaction".as_ptr(),
            XIDOID as Oid,
            -1,
            0,
        );
        TupleDescInitEntry(
            tupdesc,
            2 as AttrNumber,
            c"gid".as_ptr(),
            TEXTOID as Oid,
            -1,
            0,
        );
        TupleDescInitEntry(
            tupdesc,
            3 as AttrNumber,
            c"prepared".as_ptr(),
            TIMESTAMPTZOID as Oid,
            -1,
            0,
        );
        TupleDescInitEntry(
            tupdesc,
            4 as AttrNumber,
            c"ownerid".as_ptr(),
            OIDOID as Oid,
            -1,
            0,
        );
        TupleDescInitEntry(
            tupdesc,
            5 as AttrNumber,
            c"dbid".as_ptr(),
            OIDOID as Oid,
            -1,
            0,
        );

        TupleDescFinalize(tupdesc);
        (*funcctx).tuple_desc = BlessTupleDesc(tupdesc);

        /*
         * Collect all the 2PC status information that we will format and send
         * out as a result set.
         */
        status = palloc_object::<Working_State>();
        (*funcctx).user_fctx = status.cast::<c_void>();

        (*status).ngxacts = GetPreparedTransactionList(&raw mut (*status).array);
        (*status).currIdx = 0;

        MemoryContextSwitchTo(oldcontext);
    }

    funcctx = SRF_PERCALL_SETUP(fcinfo);
    status = (*funcctx).user_fctx as *mut Working_State;

    while !(*status).array.is_null() && (*status).currIdx < (*status).ngxacts {
        /* GlobalTransaction gxact = &status->array[status->currIdx++]; */
        let gxact: GlobalTransaction = (*status).array.offset((*status).currIdx as isize);
        (*status).currIdx += 1;
        let proc_: *mut PGPROC = GetPGProcByNumber((*gxact).pgprocno);
        let mut values: [Datum; 5] = [0; 5];
        let nulls: [bool; 5] = [false; 5];
        let tuple: HeapTuple;
        let result: Datum;

        if !(*gxact).valid {
            continue;
        }

        /*
         * Form tuple with appropriate data.
         */

        values[0] = TransactionIdGetDatum((*proc_).xid);
        values[1] = CStringGetTextDatum((&raw const (*gxact).gid).cast::<c_char>());
        values[2] = TimestampTzGetDatum((*gxact).prepared_at);
        values[3] = ObjectIdGetDatum((*gxact).owner);
        values[4] = ObjectIdGetDatum((*proc_).databaseId);

        tuple = heap_form_tuple(
            (*funcctx).tuple_desc,
            values.as_mut_ptr(),
            nulls.as_ptr().cast_mut(),
        );
        result = HeapTupleGetDatum(tuple);
        SRF_RETURN_NEXT!(fcinfo, funcctx, result);
    }

    SRF_RETURN_DONE!(fcinfo, funcctx);
}

/*
 * TwoPhaseGetGXact
 *		Get the GlobalTransaction struct for a prepared transaction
 *		specified by XID
 *
 * If lock_held is set to true, TwoPhaseStateLock will not be taken, so the
 * caller had better hold it.
 */
unsafe fn TwoPhaseGetGXact(fxid: FullTransactionId, lock_held: bool) -> GlobalTransaction {
    pg_func!(TwoPhaseGetGXact);
    let mut result: GlobalTransaction = null_mut();
    let mut i: c_int;

    /* static FullTransactionId cached_fxid = {InvalidTransactionId}; */
    static mut cached_fxid: FullTransactionId = FullTransactionId {
        value: InvalidTransactionId as uint64,
    };
    static mut cached_gxact: GlobalTransaction = null_mut();

    Assert!(!lock_held || LWLockHeldByMe(TwoPhaseStateLock()));

    /*
     * During a recovery, COMMIT PREPARED, or ABORT PREPARED, we'll be called
     * repeatedly for the same XID.  We can save work with a simple cache.
     */
    if FullTransactionIdEquals(fxid, cached_fxid) {
        return cached_gxact;
    }

    if !lock_held {
        LWLockAcquire(TwoPhaseStateLock(), LW_SHARED);
    }

    i = 0;
    while i < (*TwoPhaseState).numPrepXacts {
        let gxact: GlobalTransaction = *prepXacts().offset(i as isize);

        if FullTransactionIdEquals((*gxact).fxid, fxid) {
            result = gxact;
            break;
        }
        i += 1;
    }

    if !lock_held {
        LWLockRelease(TwoPhaseStateLock());
    }

    if result.is_null() {
        /* should not happen */
        elog!(
            ERROR,
            "failed to find GlobalTransaction for xid %u",
            XidFromFullTransactionId(fxid)
        );
    }

    cached_fxid = fxid;
    cached_gxact = result;

    result
}

/*
 * TwoPhaseGetXidByVirtualXID
 *		Lookup VXID among xacts prepared since last startup.
 *
 * (This won't find recovered xacts.)  If more than one matches, return any
 * and set "have_more" to true.  To witness multiple matches, a single
 * proc number must consume 2^32 LXIDs, with no intervening database restart.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TwoPhaseGetXidByVirtualXID(
    vxid: VirtualTransactionId,
    have_more: *mut bool,
) -> TransactionId {
    let mut i: c_int;
    let mut result: TransactionId = InvalidTransactionId;

    Assert!(VirtualTransactionIdIsValid(vxid));
    LWLockAcquire(TwoPhaseStateLock(), LW_SHARED);

    i = 0;
    while i < (*TwoPhaseState).numPrepXacts {
        let gxact: GlobalTransaction = *prepXacts().offset(i as isize);
        let proc_: *mut PGPROC;
        let mut proc_vxid: VirtualTransactionId = zeroed(); /* uninitialized in the C */

        if !(*gxact).valid {
            i += 1;
            continue;
        }
        proc_ = GetPGProcByNumber((*gxact).pgprocno);
        GET_VXID_FROM_PGPROC(&raw mut proc_vxid, proc_);
        if VirtualTransactionIdEquals(vxid, proc_vxid) {
            /*
             * Startup process sets proc->vxid.procNumber to
             * INVALID_PROC_NUMBER.
             */
            Assert!(!(*gxact).inredo);

            if result != InvalidTransactionId {
                *have_more = true;
                break;
            }
            result = XidFromFullTransactionId((*gxact).fxid);
        }
        i += 1;
    }

    LWLockRelease(TwoPhaseStateLock());

    result
}

/*
 * TwoPhaseGetDummyProcNumber
 *		Get the dummy proc number for prepared transaction
 *
 * Dummy proc numbers are similar to proc numbers of real backends.  They
 * start at FIRST_PREPARED_XACT_PROC_NUMBER, and are unique across all
 * currently active real backends and prepared transactions.  If lock_held is
 * set to true, TwoPhaseStateLock will not be taken, so the caller had better
 * hold it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TwoPhaseGetDummyProcNumber(
    fxid: FullTransactionId,
    lock_held: bool,
) -> ProcNumber {
    let gxact: GlobalTransaction = TwoPhaseGetGXact(fxid, lock_held);

    (*gxact).pgprocno
}

/*
 * TwoPhaseGetDummyProc
 *		Get the PGPROC that represents a prepared transaction
 *
 * If lock_held is set to true, TwoPhaseStateLock will not be taken, so the
 * caller had better hold it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TwoPhaseGetDummyProc(
    fxid: FullTransactionId,
    lock_held: bool,
) -> *mut PGPROC {
    let gxact: GlobalTransaction = TwoPhaseGetGXact(fxid, lock_held);

    GetPGProcByNumber((*gxact).pgprocno)
}

/************************************************************************/
/* State file support													*/
/************************************************************************/

/*
 * Compute the FullTransactionId for the given TransactionId.
 *
 * This is safe if the xid has not yet reached COMMIT PREPARED or ROLLBACK
 * PREPARED.  After those commands, concurrent vac_truncate_clog() may make
 * the xid cease to qualify as allowable.  XXX Not all callers limit their
 * calls accordingly.
 */
#[inline]
unsafe fn AdjustToFullTransactionId(xid: TransactionId) -> FullTransactionId {
    Assert!(TransactionIdIsValid(xid));
    FullTransactionIdFromAllowableAt(ReadNextFullTransactionId(), xid)
}

#[inline]
unsafe fn TwoPhaseFilePath(path: *mut c_char, fxid: FullTransactionId) -> c_int {
    /* TWOPHASE_DIR "/%08X%08X" */
    snprintf!(
        path,
        MAXPGPATH as usize,
        "pg_twophase/%08X%08X",
        EpochFromFullTransactionId(fxid),
        XidFromFullTransactionId(fxid)
    )
}

/*
 * 2PC state file format:
 *
 *	1. TwoPhaseFileHeader
 *	2. TransactionId[] (subtransactions)
 *	3. RelFileLocator[] (files to be deleted at commit)
 *	4. RelFileLocator[] (files to be deleted at abort)
 *	5. SharedInvalidationMessage[] (inval messages to be sent at commit)
 *	6. TwoPhaseRecordOnDisk
 *	7. ...
 *	8. TwoPhaseRecordOnDisk (end sentinel, rmid == TWOPHASE_RM_END_ID)
 *	9. checksum (CRC-32C)
 *
 * Each segment except the final checksum is MAXALIGN'd.
 */

/*
 * Header for a 2PC state file
 */
/* #define TWOPHASE_MAGIC	0x57F94534 */
const TWOPHASE_MAGIC: c_int = 0x57F94534; /* format identifier */

/* typedef xl_xact_prepare TwoPhaseFileHeader; */
type TwoPhaseFileHeader = xl_xact_prepare;

/* the layout of the on-disk header, from a C program built against the headers */
const _: () = {
    assert!(size_of::<TwoPhaseFileHeader>() == 72);
    assert!(core::mem::offset_of!(TwoPhaseFileHeader, magic) == 0);
    assert!(core::mem::offset_of!(TwoPhaseFileHeader, total_len) == 4);
    assert!(core::mem::offset_of!(TwoPhaseFileHeader, xid) == 8);
    assert!(core::mem::offset_of!(TwoPhaseFileHeader, database) == 12);
    assert!(core::mem::offset_of!(TwoPhaseFileHeader, prepared_at) == 16);
    assert!(core::mem::offset_of!(TwoPhaseFileHeader, owner) == 24);
    assert!(core::mem::offset_of!(TwoPhaseFileHeader, nsubxacts) == 28);
    assert!(core::mem::offset_of!(TwoPhaseFileHeader, ncommitrels) == 32);
    assert!(core::mem::offset_of!(TwoPhaseFileHeader, nabortrels) == 36);
    assert!(core::mem::offset_of!(TwoPhaseFileHeader, ncommitstats) == 40);
    assert!(core::mem::offset_of!(TwoPhaseFileHeader, nabortstats) == 44);
    assert!(core::mem::offset_of!(TwoPhaseFileHeader, ninvalmsgs) == 48);
    assert!(core::mem::offset_of!(TwoPhaseFileHeader, initfileinval) == 52);
    assert!(core::mem::offset_of!(TwoPhaseFileHeader, gidlen) == 54);
    assert!(core::mem::offset_of!(TwoPhaseFileHeader, origin_lsn) == 56);
    assert!(core::mem::offset_of!(TwoPhaseFileHeader, origin_timestamp) == 64);
};

/*
 * Header for each record in a state file
 *
 * NOTE: len counts only the rmgr data, not the TwoPhaseRecordOnDisk header.
 * The rmgr data will be stored starting on a MAXALIGN boundary.
 */
#[repr(C)]
struct TwoPhaseRecordOnDisk {
    len: uint32,          /* length of rmgr data */
    rmid: TwoPhaseRmgrId, /* resource manager for this record */
    info: uint16,         /* flag bits for use by rmgr */
}

const _: () = {
    assert!(size_of::<TwoPhaseRecordOnDisk>() == 8);
    assert!(core::mem::offset_of!(TwoPhaseRecordOnDisk, len) == 0);
    assert!(core::mem::offset_of!(TwoPhaseRecordOnDisk, rmid) == 4);
    assert!(core::mem::offset_of!(TwoPhaseRecordOnDisk, info) == 6);
};

/*
 * During prepare, the state file is assembled in memory before writing it
 * to WAL and the actual state file.  We use a chain of StateFileChunk blocks
 * for that.
 */
#[repr(C)]
struct StateFileChunk {
    data: *mut c_char,
    len: uint32,
    next: *mut StateFileChunk,
}

const _: () = {
    assert!(size_of::<StateFileChunk>() == 24);
    assert!(core::mem::offset_of!(StateFileChunk, data) == 0);
    assert!(core::mem::offset_of!(StateFileChunk, len) == 8);
    assert!(core::mem::offset_of!(StateFileChunk, next) == 16);
};

#[repr(C)]
struct xllist {
    head: *mut StateFileChunk, /* first data block in the chain */
    tail: *mut StateFileChunk, /* last block in chain */
    num_chunks: uint32,
    bytes_free: uint32, /* free bytes left in tail block */
    total_len: uint32,  /* total data bytes in chain */
}

const _: () = {
    assert!(size_of::<xllist>() == 32);
    assert!(core::mem::offset_of!(xllist, head) == 0);
    assert!(core::mem::offset_of!(xllist, tail) == 8);
    assert!(core::mem::offset_of!(xllist, num_chunks) == 16);
    assert!(core::mem::offset_of!(xllist, bytes_free) == 20);
    assert!(core::mem::offset_of!(xllist, total_len) == 24);
};

static mut records: xllist = xllist {
    head: null_mut(),
    tail: null_mut(),
    num_chunks: 0,
    bytes_free: 0,
    total_len: 0,
};

/*
 * Append a block of data to records data structure.
 *
 * NB: each block is padded to a MAXALIGN multiple.  This must be
 * accounted for when the file is later read!
 *
 * The data is copied, so the caller is free to modify it afterwards.
 */
unsafe fn save_state_data(data: *const c_void, len: uint32) {
    /* (the uintptr_t MAXALIGN is converted to the uint32) */
    let padlen: uint32 = MAXALIGN(len as usize) as uint32;

    if padlen > records.bytes_free {
        (*records.tail).next = palloc0_object::<StateFileChunk>();
        records.tail = (*records.tail).next;
        (*records.tail).len = 0;
        (*records.tail).next = null_mut();
        records.num_chunks = records.num_chunks.wrapping_add(1);

        /* (Max(padlen, 512): the int 512 is converted to uint32) */
        records.bytes_free = Max(padlen, 512 as uint32);
        (*records.tail).data = palloc(records.bytes_free as Size) as *mut c_char;
    }

    memcpy(
        (*records.tail)
            .data
            .add((*records.tail).len as usize)
            .cast::<c_void>(),
        data,
        len as Size,
    );
    (*records.tail).len = (*records.tail).len.wrapping_add(padlen);
    records.bytes_free = records.bytes_free.wrapping_sub(padlen);
    records.total_len = records.total_len.wrapping_add(padlen);
}

/*
 * Start preparing a state file.
 *
 * Initializes data structure and inserts the 2PC file header record.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StartPrepare(gxact: pg_sys::GlobalTransaction) {
    let gxact: GlobalTransaction = gxact.cast();
    let proc_: *mut PGPROC = GetPGProcByNumber((*gxact).pgprocno);
    let xid: TransactionId = XidFromFullTransactionId((*gxact).fxid);
    /* uninitialized in the C; zeroed so its padding is deterministic */
    let mut hdr: TwoPhaseFileHeader = zeroed();
    let mut children: *mut TransactionId = null_mut();
    let mut commitrels: *mut RelFileLocator = null_mut();
    let mut abortrels: *mut RelFileLocator = null_mut();
    let mut abortstats: *mut xl_xact_stats_item = null_mut();
    let mut commitstats: *mut xl_xact_stats_item = null_mut();
    let mut invalmsgs: *mut SharedInvalidationMessage = null_mut();

    /* Initialize linked list */
    records.head = palloc0_object::<StateFileChunk>();
    (*records.head).len = 0;
    (*records.head).next = null_mut();

    /* (Max(sizeof(TwoPhaseFileHeader), 512) is a size_t, stored in the uint32) */
    records.bytes_free = Max(size_of::<TwoPhaseFileHeader>(), 512_usize) as uint32;
    (*records.head).data = palloc(records.bytes_free as Size) as *mut c_char;

    records.tail = records.head;
    records.num_chunks = 1;

    records.total_len = 0;

    /* Create header */
    /* (the int TWOPHASE_MAGIC is converted to the uint32 field) */
    hdr.magic = TWOPHASE_MAGIC as uint32;
    hdr.total_len = 0; /* EndPrepare will fill this in */
    hdr.xid = xid;
    hdr.database = (*proc_).databaseId;
    hdr.prepared_at = (*gxact).prepared_at;
    hdr.owner = (*gxact).owner;
    hdr.nsubxacts = xactGetCommittedChildren(&raw mut children);
    hdr.ncommitrels = smgrGetPendingDeletes(true, &raw mut commitrels);
    hdr.nabortrels = smgrGetPendingDeletes(false, &raw mut abortrels);
    hdr.ncommitstats = pgstat_get_transactional_drops(true, &raw mut commitstats);
    hdr.nabortstats = pgstat_get_transactional_drops(false, &raw mut abortstats);
    hdr.ninvalmsgs =
        xactGetCommittedInvalidationMessages(&raw mut invalmsgs, &raw mut hdr.initfileinval);
    /* (the size_t sum is converted to the uint16 field) */
    hdr.gidlen = strlen((&raw const (*gxact).gid).cast::<c_char>()).wrapping_add(1) as uint16; /* Include '\0' */
    /* EndPrepare will fill the origin data, if necessary */
    hdr.origin_lsn = InvalidXLogRecPtr as XLogRecPtr;
    hdr.origin_timestamp = 0;

    /* (the size_t sizeof is converted to the uint32 parameter) */
    save_state_data(
        (&raw const hdr).cast::<c_void>(),
        size_of::<TwoPhaseFileHeader>() as uint32,
    );
    /* (the uint16 gidlen is converted to the uint32 parameter) */
    save_state_data(
        (&raw const (*gxact).gid).cast::<c_char>().cast::<c_void>(),
        hdr.gidlen as uint32,
    );

    /*
     * Add the additional info about subxacts, deletable files and cache
     * invalidation messages.
     */
    /* (each int count times a size_t sizeof is a size_t, converted to uint32) */
    if hdr.nsubxacts > 0 {
        save_state_data(
            children.cast::<c_void>(),
            (hdr.nsubxacts as Size).wrapping_mul(size_of::<TransactionId>()) as uint32,
        );
        /* While we have the child-xact data, stuff it in the gxact too */
        GXactLoadSubxactData(gxact, hdr.nsubxacts, children);
    }
    if hdr.ncommitrels > 0 {
        save_state_data(
            commitrels.cast::<c_void>(),
            (hdr.ncommitrels as Size).wrapping_mul(size_of::<RelFileLocator>()) as uint32,
        );
        pfree(commitrels.cast::<c_void>());
    }
    if hdr.nabortrels > 0 {
        save_state_data(
            abortrels.cast::<c_void>(),
            (hdr.nabortrels as Size).wrapping_mul(size_of::<RelFileLocator>()) as uint32,
        );
        pfree(abortrels.cast::<c_void>());
    }
    if hdr.ncommitstats > 0 {
        save_state_data(
            commitstats.cast::<c_void>(),
            (hdr.ncommitstats as Size).wrapping_mul(size_of::<xl_xact_stats_item>()) as uint32,
        );
        pfree(commitstats.cast::<c_void>());
    }
    if hdr.nabortstats > 0 {
        save_state_data(
            abortstats.cast::<c_void>(),
            (hdr.nabortstats as Size).wrapping_mul(size_of::<xl_xact_stats_item>()) as uint32,
        );
        pfree(abortstats.cast::<c_void>());
    }
    if hdr.ninvalmsgs > 0 {
        save_state_data(
            invalmsgs.cast::<c_void>(),
            (hdr.ninvalmsgs as Size).wrapping_mul(size_of::<SharedInvalidationMessage>()) as uint32,
        );
        pfree(invalmsgs.cast::<c_void>());
    }
}

/*
 * Finish preparing state data and writing it to WAL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EndPrepare(gxact: pg_sys::GlobalTransaction) {
    pg_func!(EndPrepare);
    let gxact: GlobalTransaction = gxact.cast();
    let hdr: *mut TwoPhaseFileHeader;
    let mut record: *mut StateFileChunk;
    let replorigin: bool;

    /* Add the end sentinel to the list of 2PC records */
    RegisterTwoPhaseRecord(TWOPHASE_RM_END_ID as TwoPhaseRmgrId, 0, null_mut(), 0);

    /* Go back and fill in total_len in the file header record */
    hdr = (*records.head).data as *mut TwoPhaseFileHeader;
    Assert!((*hdr).magic == TWOPHASE_MAGIC as uint32);
    /* (the uint32 plus the size_t sizeof is a size_t, stored in the uint32 field) */
    (*hdr).total_len = (records.total_len as Size).wrapping_add(size_of::<pg_crc32c>()) as uint32;

    /* (the uint16 origin is promoted to int for each comparison) */
    replorigin = replorigin_xact_state.origin as c_int != InvalidReplOriginId
        && replorigin_xact_state.origin as c_int != DoNotReplicateId;

    if replorigin {
        (*hdr).origin_lsn = replorigin_xact_state.origin_lsn;
        (*hdr).origin_timestamp = replorigin_xact_state.origin_timestamp;
    }

    /*
     * If the data size exceeds MaxAllocSize, we won't be able to read it in
     * ReadTwoPhaseFile. Check for that now, rather than fail in the case
     * where we write data to file and then re-read at commit time.
     */
    /* (the uint32 is converted to the Size of MaxAllocSize) */
    if (*hdr).total_len as Size > MaxAllocSize {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("two-phase state file maximum length exceeded")
        );
    }

    /*
     * Now writing 2PC state data to WAL. We let the WAL's CRC protection
     * cover us, so no need to calculate a separate CRC.
     *
     * We have to set DELAY_CHKPT_START here, too; otherwise a checkpoint
     * starting immediately after the WAL record is inserted could complete
     * without fsync'ing our state file.  (This is essentially the same kind
     * of race condition as the COMMIT-to-clog-write case that
     * RecordTransactionCommit uses DELAY_CHKPT_IN_COMMIT for; see notes
     * there.) Note that DELAY_CHKPT_IN_COMMIT is used to find transactions in
     * the critical commit section. We need to know about such transactions
     * for conflict detection in logical replication. See
     * GetOldestActiveTransactionId(true, false) and its use.
     *
     * We save the PREPARE record's location in the gxact for later use by
     * CheckPointTwoPhase.
     */
    /* (the uint32 num_chunks is converted to the int parameter) */
    XLogEnsureRecordSpace(0, records.num_chunks as c_int);

    START_CRIT_SECTION();

    Assert!(((*MyProc).delayChkptFlags & DELAY_CHKPT_START) == 0);
    (*MyProc).delayChkptFlags |= DELAY_CHKPT_START;

    XLogBeginInsert();
    record = records.head;
    while !record.is_null() {
        XLogRegisterData((*record).data as *const c_void, (*record).len);
        record = (*record).next;
    }

    /* (the int is converted to the uint8 parameter) */
    XLogSetRecordFlags(XLOG_INCLUDE_ORIGIN as uint8);

    /* (the enum and int constants are converted to the uint8 parameters) */
    (*gxact).prepare_end_lsn = XLogInsert(RM_XACT_ID as RmgrId, XLOG_XACT_PREPARE as uint8);

    if replorigin {
        /* Move LSNs forward for this replication origin */
        replorigin_session_advance(replorigin_xact_state.origin_lsn, (*gxact).prepare_end_lsn);
    }

    XLogFlush((*gxact).prepare_end_lsn);

    /* If we crash now, we have prepared: WAL replay will fix things */

    /* Store record's start location to read that later on Commit */
    (*gxact).prepare_start_lsn = ProcLastRecPtr;

    /*
     * Mark the prepared transaction as valid.  As soon as xact.c marks MyProc
     * as not running our XID (which it will do immediately after this
     * function returns), others can commit/rollback the xact.
     *
     * NB: a side effect of this is to make a dummy ProcArray entry for the
     * prepared XID.  This must happen before we clear the XID from MyProc /
     * ProcGlobal->xids[], else there is a window where the XID is not running
     * according to TransactionIdIsInProgress, and onlookers would be entitled
     * to assume the xact crashed.  Instead we have a window where the same
     * XID appears twice in ProcArray, which is OK.
     */
    MarkAsPrepared(gxact, false);

    /*
     * Now we can mark ourselves as out of the commit critical section: a
     * checkpoint starting after this will certainly see the gxact as a
     * candidate for fsyncing.
     */
    (*MyProc).delayChkptFlags &= !DELAY_CHKPT_START;

    /*
     * Remember that we have this GlobalTransaction entry locked for us.  If
     * we crash after this point, it's too late to abort, but we must unlock
     * it so that the prepared transaction can be committed or rolled back.
     */
    MyLockedGxact = gxact;

    END_CRIT_SECTION();

    /*
     * Wait for synchronous replication, if required.
     *
     * Note that at this stage we have marked the prepare, but still show as
     * running in the procarray (twice!) and continue to hold locks.
     */
    SyncRepWaitForLSN((*gxact).prepare_end_lsn, false);

    records.head = null_mut();
    records.tail = records.head;
    records.num_chunks = 0;
}

/*
 * Register a 2PC record to be written to state file.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RegisterTwoPhaseRecord(
    rmid: TwoPhaseRmgrId,
    info: uint16,
    data: *const c_void,
    len: uint32,
) {
    /* uninitialized in the C; zeroed so its padding is deterministic */
    let mut record: TwoPhaseRecordOnDisk = zeroed();

    record.rmid = rmid;
    record.info = info;
    record.len = len;
    /* (the size_t sizeof is converted to the uint32 parameter) */
    save_state_data(
        (&raw const record).cast::<c_void>(),
        size_of::<TwoPhaseRecordOnDisk>() as uint32,
    );
    if len > 0 {
        save_state_data(data, len);
    }
}

/*
 * Read and validate the state file for xid.
 *
 * If it looks OK (has a valid magic number and CRC), return the palloc'd
 * contents of the file, issuing an error when finding corrupted data.  If
 * missing_ok is true, which indicates that missing files can be safely
 * ignored, then return NULL.  This state can be reached when doing recovery
 * after discarding two-phase files from frozen epochs.
 */
unsafe fn ReadTwoPhaseFile(fxid: FullTransactionId, missing_ok: bool) -> *mut c_char {
    pg_func!(ReadTwoPhaseFile);
    /* uninitialized in the C; TwoPhaseFilePath() fills it */
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let buf: *mut c_char;
    let hdr: *mut TwoPhaseFileHeader;
    let fd: c_int;
    let mut stat: MaybeUninit<stat> = MaybeUninit::uninit();
    let crc_offset: uint32;
    let mut calc_crc: pg_crc32c = 0; /* uninitialized in the C */
    let file_crc: pg_crc32c;
    let r: c_int;

    TwoPhaseFilePath(path.as_mut_ptr(), fxid);

    fd = OpenTransientFile(path.as_ptr(), O_RDONLY | PG_BINARY);
    if fd < 0 {
        if missing_ok && *errno() == ENOENT {
            return null_mut();
        }

        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not open file \"%s\": %m", path.as_ptr())
        );
    }

    /*
     * Check file length.  We can determine a lower bound pretty easily. We
     * set an upper bound to avoid palloc() failure on a corrupt file, though
     * we can't guarantee that we won't get an out of memory error anyway,
     * even on a valid file.
     */
    if fstat(fd, stat.as_mut_ptr()) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not stat file \"%s\": %m", path.as_ptr())
        );
    }

    /* (the off_t st_size is converted to size_t for both comparisons) */
    if ((*stat.as_ptr()).st_size as Size)
        < (MAXALIGN(size_of::<TwoPhaseFileHeader>())
            + MAXALIGN(size_of::<TwoPhaseRecordOnDisk>())
            + size_of::<pg_crc32c>())
        || (*stat.as_ptr()).st_size as Size > MaxAllocSize
    {
        /* (the long long size is converted to the unsigned long n) */
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg_plural!(
                "incorrect size of file \"%s\": %lld byte",
                "incorrect size of file \"%s\": %lld bytes",
                (*stat.as_ptr()).st_size as c_longlong as c_ulong,
                path.as_ptr(),
                (*stat.as_ptr()).st_size as c_longlong
            )
        );
    }

    /* (off_t minus size_t is a size_t, stored in the uint32) */
    crc_offset = ((*stat.as_ptr()).st_size as Size).wrapping_sub(size_of::<pg_crc32c>()) as uint32;
    if crc_offset as usize != MAXALIGN(crc_offset as usize) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!(
                "incorrect alignment of CRC offset for file \"%s\"",
                path.as_ptr()
            )
        );
    }

    /*
     * OK, slurp in the file.
     */
    buf = palloc((*stat.as_ptr()).st_size as Size) as *mut c_char;

    pgstat_report_wait_start(WAIT_EVENT_TWOPHASE_FILE_READ as uint32);
    /* (the ssize_t result is stored in the int) */
    r = read(fd, buf.cast::<c_void>(), (*stat.as_ptr()).st_size as usize) as c_int;
    /* (the int is converted to off_t for the comparison) */
    if r as off_t != (*stat.as_ptr()).st_size {
        if r < 0 {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not read file \"%s\": %m", path.as_ptr())
            );
        } else {
            ereport!(
                ERROR,
                errmsg!(
                    "could not read file \"%s\": read %d of %lld",
                    path.as_ptr(),
                    r,
                    (*stat.as_ptr()).st_size as c_longlong
                )
            );
        }
    }

    pgstat_report_wait_end();

    if CloseTransientFile(fd) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not close file \"%s\": %m", path.as_ptr())
        );
    }

    hdr = buf as *mut TwoPhaseFileHeader;
    if (*hdr).magic != TWOPHASE_MAGIC as uint32 {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!("invalid magic number stored in file \"%s\"", path.as_ptr())
        );
    }

    /* (the uint32 is converted to off_t for the comparison) */
    if (*hdr).total_len as off_t != (*stat.as_ptr()).st_size {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!("invalid size stored in file \"%s\"", path.as_ptr())
        );
    }

    INIT_CRC32C(&raw mut calc_crc);
    COMP_CRC32C(&raw mut calc_crc, buf, crc_offset as usize);
    FIN_CRC32C(&raw mut calc_crc);

    file_crc = *(buf.add(crc_offset as usize) as *mut pg_crc32c);

    if !EQ_CRC32C(calc_crc, file_crc) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!(
                "calculated CRC checksum does not match value stored in file \"%s\"",
                path.as_ptr()
            )
        );
    }

    buf
}

/*
 * Reads 2PC data from xlog. During checkpoint this data will be moved to
 * twophase files and ReadTwoPhaseFile should be used instead.
 *
 * Note clearly that this function can access WAL during normal operation,
 * similarly to the way WALSender or Logical Decoding would do.
 */
/* XL_ROUTINE names every field of the routine; the macro would zero the rest */
#[allow(clippy::needless_update)]
unsafe fn XlogReadTwoPhaseData(lsn: XLogRecPtr, buf: *mut *mut c_char, len: *mut c_int) {
    pg_func!(XlogReadTwoPhaseData);
    let record: *mut XLogRecord;
    let xlogreader: *mut XLogReaderState;
    let mut errormsg: *mut c_char = null_mut(); /* uninitialized in the C */

    xlogreader = XLogReaderAllocate(
        wal_segment_size,
        null_mut(),
        XL_ROUTINE!(
            page_read: Some(read_local_xlog_page),
            segment_open: Some(wal_segment_open),
            segment_close: Some(wal_segment_close),
        ),
        null_mut(),
    );
    if xlogreader.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of memory"),
            errdetail!("Failed while allocating a WAL reading processor.")
        );
    }

    XLogBeginRead(xlogreader, lsn);
    record = XLogReadRecord(xlogreader, &raw mut errormsg);

    if record.is_null() {
        if !errormsg.is_null() {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!(
                    "could not read two-phase state from WAL at %X/%08X: %s",
                    /* LSN_FORMAT_ARGS(lsn) */
                    (lsn >> 32) as uint32,
                    lsn as uint32,
                    errormsg
                )
            );
        } else {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!(
                    "could not read two-phase state from WAL at %X/%08X",
                    /* LSN_FORMAT_ARGS(lsn) */
                    (lsn >> 32) as uint32,
                    lsn as uint32
                )
            );
        }
    }

    /* (the uint8 rmid and info are promoted to int for the comparisons) */
    if XLogRecGetRmid(xlogreader) as c_int != RM_XACT_ID as c_int
        || (XLogRecGetInfo(xlogreader) as c_int & XLOG_XACT_OPMASK) != XLOG_XACT_PREPARE
    {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!(
                "expected two-phase state data is not present in WAL at %X/%08X",
                /* LSN_FORMAT_ARGS(lsn) */
                (lsn >> 32) as uint32,
                lsn as uint32
            )
        );
    }

    if !len.is_null() {
        /* (the uint32 is stored in the int) */
        *len = XLogRecGetDataLen(xlogreader) as c_int;
    }

    /* (the uint32 length is converted to the Size parameter) */
    *buf = palloc_array::<c_char>(XLogRecGetDataLen(xlogreader) as Size);
    /* (sizeof(char) * uint32 is a size_t) */
    memcpy(
        (*buf).cast::<c_void>(),
        XLogRecGetData(xlogreader).cast::<c_void>(),
        size_of::<c_char>().wrapping_mul(XLogRecGetDataLen(xlogreader) as Size),
    );

    XLogReaderFree(xlogreader);
}

/*
 * Confirms an xid is prepared, during recovery
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StandbyTransactionIdIsPrepared(xid: TransactionId) -> bool {
    let buf: *mut c_char;
    let hdr: *mut TwoPhaseFileHeader;
    let result: bool;
    let fxid: FullTransactionId;

    Assert!(TransactionIdIsValid(xid));

    if max_prepared_xacts <= 0 {
        return false; /* nothing to do */
    }

    /* Read and validate file */
    fxid = AdjustToFullTransactionId(xid);
    buf = ReadTwoPhaseFile(fxid, true);
    if buf.is_null() {
        return false;
    }

    /* Check header also */
    hdr = buf as *mut TwoPhaseFileHeader;
    result = TransactionIdEquals((*hdr).xid, xid);
    pfree(buf.cast::<c_void>());

    result
}

/*
 * FinishPreparedTransaction: execute COMMIT PREPARED or ROLLBACK PREPARED
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FinishPreparedTransaction(gid: *const c_char, isCommit: bool) {
    let gxact: GlobalTransaction;
    let proc_: *mut PGPROC;
    let fxid: FullTransactionId;
    let xid: TransactionId;
    let ondisk: bool;
    let mut buf: *mut c_char = null_mut(); /* uninitialized in the C */
    let mut bufptr: *mut c_char;
    let hdr: *mut TwoPhaseFileHeader;
    let latestXid: TransactionId;
    let children: *mut TransactionId;
    let commitrels: *mut RelFileLocator;
    let abortrels: *mut RelFileLocator;
    let delrels: *mut RelFileLocator;
    let ndelrels: c_int;
    let commitstats: *mut xl_xact_stats_item;
    let abortstats: *mut xl_xact_stats_item;
    let invalmsgs: *mut SharedInvalidationMessage;

    /*
     * Validate the GID, and lock the GXACT to ensure that two backends do not
     * try to commit the same GID at once.
     */
    gxact = LockGXact(gid, GetUserId());
    proc_ = GetPGProcByNumber((*gxact).pgprocno);
    fxid = (*gxact).fxid;
    xid = XidFromFullTransactionId(fxid);

    /*
     * Read and validate 2PC state data. State data will typically be stored
     * in WAL files if the LSN is after the last checkpoint record, or moved
     * to disk if for some reason they have lived for a long time.
     */
    if (*gxact).ondisk {
        buf = ReadTwoPhaseFile(fxid, false);
    } else {
        XlogReadTwoPhaseData((*gxact).prepare_start_lsn, &raw mut buf, null_mut());
    }

    /*
     * Disassemble the header area
     */
    /* (each int32 count is converted to size_t for its product with the sizeof) */
    hdr = buf as *mut TwoPhaseFileHeader;
    Assert!(TransactionIdEquals((*hdr).xid, xid));
    bufptr = buf.add(MAXALIGN(size_of::<TwoPhaseFileHeader>()));
    bufptr = bufptr.add(MAXALIGN((*hdr).gidlen as usize));
    children = bufptr as *mut TransactionId;
    bufptr = bufptr.add(MAXALIGN(
        ((*hdr).nsubxacts as Size).wrapping_mul(size_of::<TransactionId>()),
    ));
    commitrels = bufptr as *mut RelFileLocator;
    bufptr = bufptr.add(MAXALIGN(
        ((*hdr).ncommitrels as Size).wrapping_mul(size_of::<RelFileLocator>()),
    ));
    abortrels = bufptr as *mut RelFileLocator;
    bufptr = bufptr.add(MAXALIGN(
        ((*hdr).nabortrels as Size).wrapping_mul(size_of::<RelFileLocator>()),
    ));
    commitstats = bufptr as *mut xl_xact_stats_item;
    bufptr = bufptr.add(MAXALIGN(
        ((*hdr).ncommitstats as Size).wrapping_mul(size_of::<xl_xact_stats_item>()),
    ));
    abortstats = bufptr as *mut xl_xact_stats_item;
    bufptr = bufptr.add(MAXALIGN(
        ((*hdr).nabortstats as Size).wrapping_mul(size_of::<xl_xact_stats_item>()),
    ));
    invalmsgs = bufptr as *mut SharedInvalidationMessage;
    bufptr = bufptr.add(MAXALIGN(
        ((*hdr).ninvalmsgs as Size).wrapping_mul(size_of::<SharedInvalidationMessage>()),
    ));

    /* compute latestXid among all children */
    latestXid = TransactionIdLatest(xid, (*hdr).nsubxacts, children);

    /* Prevent cancel/die interrupt while cleaning up */
    HOLD_INTERRUPTS();

    /*
     * The order of operations here is critical: make the XLOG entry for
     * commit or abort, then mark the transaction committed or aborted in
     * pg_xact, then remove its PGPROC from the global ProcArray (which means
     * TransactionIdIsInProgress will stop saying the prepared xact is in
     * progress), then run the post-commit or post-abort callbacks. The
     * callbacks will release the locks the transaction held.
     */
    if isCommit {
        RecordTransactionCommitPrepared(
            xid,
            (*hdr).nsubxacts,
            children,
            (*hdr).ncommitrels,
            commitrels,
            (*hdr).ncommitstats,
            commitstats,
            (*hdr).ninvalmsgs,
            invalmsgs,
            (*hdr).initfileinval,
            gid,
        );
    } else {
        RecordTransactionAbortPrepared(
            xid,
            (*hdr).nsubxacts,
            children,
            (*hdr).nabortrels,
            abortrels,
            (*hdr).nabortstats,
            abortstats,
            gid,
        );
    }

    ProcArrayRemove(proc_, latestXid);

    /*
     * In case we fail while running the callbacks, mark the gxact invalid so
     * no one else will try to commit/rollback, and so it will be recycled if
     * we fail after this point.  It is still locked by our backend so it
     * won't go away yet.
     *
     * (We assume it's safe to do this without taking TwoPhaseStateLock.)
     */
    (*gxact).valid = false;

    /*
     * We have to remove any files that were supposed to be dropped. For
     * consistency with the regular xact.c code paths, must do this before
     * releasing locks, so do it before running the callbacks.
     *
     * NB: this code knows that we couldn't be dropping any temp rels ...
     */
    if isCommit {
        delrels = commitrels;
        ndelrels = (*hdr).ncommitrels;
    } else {
        delrels = abortrels;
        ndelrels = (*hdr).nabortrels;
    }

    /* Make sure files supposed to be dropped are dropped */
    DropRelationFiles(delrels, ndelrels, false);

    if isCommit {
        pgstat_execute_transactional_drops((*hdr).ncommitstats, commitstats, false);
    } else {
        pgstat_execute_transactional_drops((*hdr).nabortstats, abortstats, false);
    }

    /*
     * Handle cache invalidation messages.
     *
     * Relcache init file invalidation requires processing both before and
     * after we send the SI messages, only when committing.  See
     * AtEOXact_Inval().
     */
    if isCommit {
        if (*hdr).initfileinval {
            RelationCacheInitFilePreInvalidate();
        }
        SendSharedInvalidMessages(invalmsgs, (*hdr).ninvalmsgs);
        if (*hdr).initfileinval {
            RelationCacheInitFilePostInvalidate();
        }
    }

    /*
     * Acquire the two-phase lock.  We want to work on the two-phase callbacks
     * while holding it to avoid potential conflicts with other transactions
     * attempting to use the same GID, so the lock is released once the shared
     * memory state is cleared.
     */
    LWLockAcquire(TwoPhaseStateLock(), LW_EXCLUSIVE);

    /* And now do the callbacks */
    if isCommit {
        ProcessRecords(
            bufptr,
            fxid,
            (&raw const twophase_postcommit_callbacks).cast::<TwoPhaseCallback>(),
        );
    } else {
        ProcessRecords(
            bufptr,
            fxid,
            (&raw const twophase_postabort_callbacks).cast::<TwoPhaseCallback>(),
        );
    }

    PredicateLockTwoPhaseFinish(fxid, isCommit);

    /*
     * Read this value while holding the two-phase lock, as the on-disk 2PC
     * file is physically removed after the lock is released.
     */
    ondisk = (*gxact).ondisk;

    /* Clear shared memory state */
    RemoveGXact(gxact);

    /*
     * Release the lock as all callbacks are called and shared memory cleanup
     * is done.
     */
    LWLockRelease(TwoPhaseStateLock());

    /* Count the prepared xact as committed or aborted */
    AtEOXact_PgStat(isCommit, false);

    /*
     * And now we can clean up any files we may have left.
     */
    if ondisk {
        RemoveTwoPhaseFile(fxid, true);
    }

    MyLockedGxact = null_mut();

    RESUME_INTERRUPTS();

    pfree(buf.cast::<c_void>());
}

/*
 * Scan 2PC state data in memory and call the indicated callbacks for each 2PC record.
 */
unsafe fn ProcessRecords(
    mut bufptr: *mut c_char,
    fxid: FullTransactionId,
    callbacks: *const TwoPhaseCallback,
) {
    loop {
        let record: *mut TwoPhaseRecordOnDisk = bufptr as *mut TwoPhaseRecordOnDisk;

        /* (the uint8 rmid is promoted to int for the comparisons) */
        Assert!((*record).rmid as c_int <= TWOPHASE_RM_MAX_ID);
        if (*record).rmid as c_int == TWOPHASE_RM_END_ID {
            break;
        }

        bufptr = bufptr.add(MAXALIGN(size_of::<TwoPhaseRecordOnDisk>()));

        if (*callbacks.add((*record).rmid as usize)).is_some() {
            (*callbacks.add((*record).rmid as usize)).unwrap_unchecked()(
                fxid,
                (*record).info,
                bufptr.cast::<c_void>(),
                (*record).len,
            );
        }

        bufptr = bufptr.add(MAXALIGN((*record).len as usize));
    }
}

/*
 * Remove the 2PC file.
 *
 * If giveWarning is false, do not complain about file-not-present;
 * this is an expected case during WAL replay.
 *
 * This routine is used at early stages at recovery where future and
 * past orphaned files are checked, hence the FullTransactionId to build
 * a complete file name fit for the removal.
 */
unsafe fn RemoveTwoPhaseFile(fxid: FullTransactionId, giveWarning: bool) {
    pg_func!(RemoveTwoPhaseFile);
    /* uninitialized in the C; TwoPhaseFilePath() fills it */
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

    TwoPhaseFilePath(path.as_mut_ptr(), fxid);
    if unlink(path.as_ptr()) != 0 {
        if *errno() != ENOENT || giveWarning {
            ereport!(
                WARNING,
                errcode_for_file_access(),
                errmsg!("could not remove file \"%s\": %m", path.as_ptr())
            );
        }
    }
}

/*
 * Recreates a state file. This is used in WAL replay and during
 * checkpoint creation.
 *
 * Note: content and len don't include CRC.
 */
unsafe fn RecreateTwoPhaseFile(fxid: FullTransactionId, content: *mut c_void, len: c_int) {
    pg_func!(RecreateTwoPhaseFile);
    /* uninitialized in the C; TwoPhaseFilePath() and snprintf() fill them */
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut tmppath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut statefile_crc: pg_crc32c = 0; /* uninitialized in the C */
    let fd: c_int;

    /* Recompute CRC */
    INIT_CRC32C(&raw mut statefile_crc);
    /* (the int len is converted to the size_t parameter) */
    COMP_CRC32C(&raw mut statefile_crc, content, len as usize);
    FIN_CRC32C(&raw mut statefile_crc);

    TwoPhaseFilePath(path.as_mut_ptr(), fxid);

    /* Write to a temp file and rename it into place */
    snprintf!(
        tmppath.as_mut_ptr(),
        size_of::<[c_char; MAXPGPATH as usize]>(),
        "%s.tmp",
        path.as_ptr()
    );

    fd = OpenTransientFile(tmppath.as_ptr(), O_CREAT | O_TRUNC | O_WRONLY | PG_BINARY);
    if fd < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not recreate file \"%s\": %m", tmppath.as_ptr())
        );
    }

    /* Write content and CRC */
    *errno() = 0;
    pgstat_report_wait_start(WAIT_EVENT_TWOPHASE_FILE_WRITE as uint32);
    /* (the int len is converted to size_t for the call and to ssize_t for the comparison) */
    if write(fd, content, len as usize) != len as isize {
        /* if write didn't set errno, assume problem is no disk space */
        if *errno() == 0 {
            *errno() = ENOSPC;
        }
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not write file \"%s\": %m", tmppath.as_ptr())
        );
    }
    /* (the ssize_t result is converted to size_t for the comparison) */
    if write(
        fd,
        (&raw const statefile_crc).cast::<c_void>(),
        size_of::<pg_crc32c>(),
    ) as usize
        != size_of::<pg_crc32c>()
    {
        /* if write didn't set errno, assume problem is no disk space */
        if *errno() == 0 {
            *errno() = ENOSPC;
        }
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not write file \"%s\": %m", tmppath.as_ptr())
        );
    }
    pgstat_report_wait_end();

    /*
     * We must fsync the file because the end-of-replay checkpoint will not do
     * so, there being no GXACT in shared memory yet to tell it to.
     */
    pgstat_report_wait_start(WAIT_EVENT_TWOPHASE_FILE_SYNC as uint32);
    if pg_fsync(fd) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not fsync file \"%s\": %m", tmppath.as_ptr())
        );
    }
    pgstat_report_wait_end();

    if CloseTransientFile(fd) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not close file \"%s\": %m", tmppath.as_ptr())
        );
    }

    /*
     * No durable_rename(), as CheckPointTwoPhase() fsyncs the parent
     * directory.
     */
    if rename(tmppath.as_ptr(), path.as_ptr()) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!(
                "could not rename file \"%s\" to \"%s\": %m",
                tmppath.as_ptr(),
                path.as_ptr()
            )
        );
    }
}

/*
 * CheckPointTwoPhase -- handle 2PC component of checkpointing.
 *
 * We must fsync the state file of any GXACT that is valid or has been
 * generated during redo and has a PREPARE LSN <= the checkpoint's redo
 * horizon.  (If the gxact isn't valid yet, has not been generated in
 * redo, or has a later LSN, this checkpoint is not responsible for
 * fsyncing it.)
 *
 * This is deliberately run as late as possible in the checkpoint sequence,
 * because GXACTs ordinarily have short lifespans, and so it is quite
 * possible that GXACTs that were valid at checkpoint start will no longer
 * exist if we wait a little bit. With typical checkpoint settings this
 * will be about 3 minutes for an online checkpoint, so as a result we
 * expect that there will be no GXACTs that need to be copied to disk.
 *
 * If a GXACT remains valid across multiple checkpoints, it will already
 * be on disk so we don't bother to repeat that write.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckPointTwoPhase(redo_horizon: XLogRecPtr) {
    pg_func!(CheckPointTwoPhase);
    let mut i: c_int;
    let mut serialized_xacts: c_int = 0;

    if max_prepared_xacts <= 0 {
        return; /* nothing to do */
    }

    /* TRACE_POSTGRESQL_TWOPHASE_CHECKPOINT_START(); */

    /*
     * We are expecting there to be zero GXACTs that need to be copied to
     * disk, so we perform all I/O while holding TwoPhaseStateLock for
     * simplicity. This prevents any new xacts from preparing while this
     * occurs, which shouldn't be a problem since the presence of long-lived
     * prepared xacts indicates the transaction manager isn't active.
     *
     * It's also possible to move I/O out of the lock, but on every error we
     * should check whether somebody committed our transaction in different
     * backend. Let's leave this optimization for future, if somebody will
     * spot that this place cause bottleneck.
     *
     * Note that it isn't possible for there to be a GXACT with a
     * prepare_end_lsn set prior to the last checkpoint yet is marked invalid,
     * because of the efforts with delayChkptFlags.
     */
    LWLockAcquire(TwoPhaseStateLock(), LW_SHARED);
    i = 0;
    while i < (*TwoPhaseState).numPrepXacts {
        /*
         * Note that we are using gxact not PGPROC so this works in recovery
         * also
         */
        let gxact: GlobalTransaction = *prepXacts().offset(i as isize);

        if ((*gxact).valid || (*gxact).inredo)
            && !(*gxact).ondisk
            && (*gxact).prepare_end_lsn <= redo_horizon
        {
            let mut buf: *mut c_char = null_mut(); /* uninitialized in the C */
            let mut len: c_int = 0; /* uninitialized in the C */

            XlogReadTwoPhaseData((*gxact).prepare_start_lsn, &raw mut buf, &raw mut len);
            RecreateTwoPhaseFile((*gxact).fxid, buf.cast::<c_void>(), len);
            (*gxact).ondisk = true;
            (*gxact).prepare_start_lsn = InvalidXLogRecPtr as XLogRecPtr;
            (*gxact).prepare_end_lsn = InvalidXLogRecPtr as XLogRecPtr;
            pfree(buf.cast::<c_void>());
            /* (bounded by numPrepXacts) */
            serialized_xacts += 1;
        }
        i += 1;
    }
    LWLockRelease(TwoPhaseStateLock());

    /*
     * Flush unconditionally the parent directory to make any information
     * durable on disk.  Two-phase files could have been removed and those
     * removals need to be made persistent as well as any files newly created
     * previously since the last checkpoint.
     */
    fsync_fname(TWOPHASE_DIR.as_ptr(), true);

    /* TRACE_POSTGRESQL_TWOPHASE_CHECKPOINT_DONE(); */

    if log_checkpoints && serialized_xacts > 0 {
        /* (the int is converted to the unsigned long n, and passed for %u) */
        ereport!(
            LOG,
            errmsg_plural!(
                "%u two-phase state file was written for a long-running prepared transaction",
                "%u two-phase state files were written for long-running prepared transactions",
                serialized_xacts as c_ulong,
                serialized_xacts as c_uint
            )
        );
    }
}

/*
 * restoreTwoPhaseData
 *
 * Scan pg_twophase and fill TwoPhaseState depending on the on-disk data.
 * This is called once at the beginning of recovery, saving any extra
 * lookups in the future.  Two-phase files that are newer than the
 * minimum XID horizon are discarded on the way.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn restoreTwoPhaseData() {
    pg_func!(restoreTwoPhaseData);
    let cldir: *mut DIR;
    let mut clde: *mut dirent;

    LWLockAcquire(TwoPhaseStateLock(), LW_EXCLUSIVE);
    cldir = AllocateDir(TWOPHASE_DIR.as_ptr());
    loop {
        clde = ReadDir(cldir, TWOPHASE_DIR.as_ptr());
        if clde.is_null() {
            break;
        }
        /* Ignore temp files created by RecreateTwoPhaseFile(). */
        if pg_str_endswith((*clde).d_name.as_ptr(), c".tmp".as_ptr()) {
            /* uninitialized in the C; snprintf() fills it */
            let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

            /* TWOPHASE_DIR "/%s" */
            snprintf!(
                path.as_mut_ptr(),
                MAXPGPATH as usize,
                "pg_twophase/%s",
                (*clde).d_name.as_ptr()
            );
            if unlink(path.as_ptr()) < 0 {
                ereport!(
                    WARNING,
                    errcode_for_file_access(),
                    errmsg!("could not remove file \"%s\": %m", path.as_ptr())
                );
            }
            continue;
        }

        if strlen((*clde).d_name.as_ptr()) == 16
            && strspn((*clde).d_name.as_ptr(), c"0123456789ABCDEF".as_ptr()) == 16
        {
            let fxid: FullTransactionId;
            let buf: *mut c_char;

            fxid = FullTransactionIdFromU64(strtou64((*clde).d_name.as_ptr(), null_mut(), 16));

            buf = ProcessTwoPhaseBuffer(fxid, InvalidXLogRecPtr as XLogRecPtr, true, false, false);
            if buf.is_null() {
                continue;
            }

            PrepareRedoAdd(
                fxid,
                buf,
                InvalidXLogRecPtr as XLogRecPtr,
                InvalidXLogRecPtr as XLogRecPtr,
                InvalidReplOriginId as ReplOriginId,
            );
        }
    }
    LWLockRelease(TwoPhaseStateLock());
    FreeDir(cldir);
}

/*
 * PrescanPreparedTransactions
 *
 * Scan the shared memory entries of TwoPhaseState and determine the range
 * of valid XIDs present.  This is run during database startup, after we
 * have completed reading WAL.  TransamVariables->nextXid has been set to
 * one more than the highest XID for which evidence exists in WAL.
 *
 * We throw away any prepared xacts with main XID beyond nextXid --- if any
 * are present, it suggests that the DBA has done a PITR recovery to an
 * earlier point in time without cleaning out pg_twophase.  We dare not
 * try to recover such prepared xacts since they likely depend on database
 * state that doesn't exist now.
 *
 * However, we will advance nextXid beyond any subxact XIDs belonging to
 * valid prepared xacts.  We need to do this since subxact commit doesn't
 * write a WAL entry, and so there might be no evidence in WAL of those
 * subxact XIDs.
 *
 * On corrupted two-phase files, fail immediately.  Keeping around broken
 * entries and let replay continue causes harm on the system, and a new
 * backup should be rolled in.
 *
 * Our other responsibility is to determine and return the oldest valid XID
 * among the prepared xacts (if none, return TransamVariables->nextXid).
 * This is needed to synchronize pg_subtrans startup properly.
 *
 * If xids_p and nxids_p are not NULL, pointer to a palloc'd array of all
 * top-level xids is stored in *xids_p. The number of entries in the array
 * is returned in *nxids_p.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PrescanPreparedTransactions(
    xids_p: *mut *mut TransactionId,
    nxids_p: *mut c_int,
) -> TransactionId {
    let nextXid: FullTransactionId = (*TransamVariables).nextXid;
    let origNextXid: TransactionId = XidFromFullTransactionId(nextXid);
    let mut result: TransactionId = origNextXid;
    let mut xids: *mut TransactionId = null_mut();
    let mut nxids: c_int = 0;
    let mut allocsize: c_int = 0;
    let mut i: c_int;

    LWLockAcquire(TwoPhaseStateLock(), LW_EXCLUSIVE);
    i = 0;
    while i < (*TwoPhaseState).numPrepXacts {
        let xid: TransactionId;
        let buf: *mut c_char;
        let gxact: GlobalTransaction = *prepXacts().offset(i as isize);

        Assert!((*gxact).inredo);

        buf = ProcessTwoPhaseBuffer(
            (*gxact).fxid,
            (*gxact).prepare_start_lsn,
            (*gxact).ondisk,
            false,
            true,
        );

        if buf.is_null() {
            i += 1;
            continue;
        }

        /*
         * OK, we think this file is valid.  Incorporate xid into the
         * running-minimum result.
         */
        xid = XidFromFullTransactionId((*gxact).fxid);
        if TransactionIdPrecedes(xid, result) {
            result = xid;
        }

        if !xids_p.is_null() {
            if nxids == allocsize {
                if nxids == 0 {
                    allocsize = 10;
                    /* (the int is converted to size_t for the product) */
                    xids = palloc((allocsize as Size).wrapping_mul(size_of::<TransactionId>()))
                        as *mut TransactionId;
                } else {
                    allocsize = allocsize.wrapping_mul(2);
                    xids = repalloc(
                        xids.cast::<c_void>(),
                        (allocsize as Size).wrapping_mul(size_of::<TransactionId>()),
                    ) as *mut TransactionId;
                }
            }
            /* xids[nxids++] = xid; (nxids is bounded by numPrepXacts) */
            *xids.offset(nxids as isize) = xid;
            nxids += 1;
        }

        pfree(buf.cast::<c_void>());
        i += 1;
    }
    LWLockRelease(TwoPhaseStateLock());

    if !xids_p.is_null() {
        *xids_p = xids;
        *nxids_p = nxids;
    }

    result
}

/*
 * StandbyRecoverPreparedTransactions
 *
 * Scan the shared memory entries of TwoPhaseState and setup all the required
 * information to allow standby queries to treat prepared transactions as still
 * active.
 *
 * This is never called at the end of recovery - we use
 * RecoverPreparedTransactions() at that point.
 *
 * This updates pg_subtrans, so that any subtransactions will be correctly
 * seen as in-progress in snapshots taken during recovery.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StandbyRecoverPreparedTransactions() {
    let mut i: c_int;

    LWLockAcquire(TwoPhaseStateLock(), LW_EXCLUSIVE);
    i = 0;
    while i < (*TwoPhaseState).numPrepXacts {
        let buf: *mut c_char;
        let gxact: GlobalTransaction = *prepXacts().offset(i as isize);

        Assert!((*gxact).inredo);

        buf = ProcessTwoPhaseBuffer(
            (*gxact).fxid,
            (*gxact).prepare_start_lsn,
            (*gxact).ondisk,
            true,
            false,
        );
        if !buf.is_null() {
            pfree(buf.cast::<c_void>());
        }
        i += 1;
    }
    LWLockRelease(TwoPhaseStateLock());
}

/*
 * RecoverPreparedTransactions
 *
 * Scan the shared memory entries of TwoPhaseState and reload the state for
 * each prepared transaction (reacquire locks, etc).
 *
 * This is run at the end of recovery, but before we allow backends to write
 * WAL.
 *
 * At the end of recovery the way we take snapshots will change. We now need
 * to mark all running transactions with their full SubTransSetParent() info
 * to allow normal snapshots to work correctly if snapshots overflow.
 * We do this here because by definition prepared transactions are the only
 * type of write transaction still running, so this is necessary and
 * complete.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RecoverPreparedTransactions() {
    pg_func!(RecoverPreparedTransactions);
    let mut i: c_int;

    LWLockAcquire(TwoPhaseStateLock(), LW_EXCLUSIVE);
    i = 0;
    while i < (*TwoPhaseState).numPrepXacts {
        let buf: *mut c_char;
        let gxact: GlobalTransaction = *prepXacts().offset(i as isize);
        let fxid: FullTransactionId = (*gxact).fxid;
        let mut bufptr: *mut c_char;
        let hdr: *mut TwoPhaseFileHeader;
        let subxids: *mut TransactionId;
        let gid: *const c_char;

        /*
         * Reconstruct subtrans state for the transaction --- needed because
         * pg_subtrans is not preserved over a restart.  Note that we are
         * linking all the subtransactions directly to the top-level XID;
         * there may originally have been a more complex hierarchy, but
         * there's no need to restore that exactly. It's possible that
         * SubTransSetParent has been set before, if the prepared transaction
         * generated xid assignment records.
         */
        buf = ProcessTwoPhaseBuffer(
            (*gxact).fxid,
            (*gxact).prepare_start_lsn,
            (*gxact).ondisk,
            true,
            false,
        );
        if buf.is_null() {
            i += 1;
            continue;
        }

        ereport!(
            LOG,
            errmsg!(
                "recovering prepared transaction %u of epoch %u from shared memory",
                XidFromFullTransactionId((*gxact).fxid),
                EpochFromFullTransactionId((*gxact).fxid)
            )
        );

        /* (each int32 count is converted to size_t for its product with the sizeof) */
        hdr = buf as *mut TwoPhaseFileHeader;
        Assert!(TransactionIdEquals(
            (*hdr).xid,
            XidFromFullTransactionId((*gxact).fxid)
        ));
        bufptr = buf.add(MAXALIGN(size_of::<TwoPhaseFileHeader>()));
        gid = bufptr as *const c_char;
        bufptr = bufptr.add(MAXALIGN((*hdr).gidlen as usize));
        subxids = bufptr as *mut TransactionId;
        bufptr = bufptr.add(MAXALIGN(
            ((*hdr).nsubxacts as Size).wrapping_mul(size_of::<TransactionId>()),
        ));
        bufptr = bufptr.add(MAXALIGN(
            ((*hdr).ncommitrels as Size).wrapping_mul(size_of::<RelFileLocator>()),
        ));
        bufptr = bufptr.add(MAXALIGN(
            ((*hdr).nabortrels as Size).wrapping_mul(size_of::<RelFileLocator>()),
        ));
        bufptr = bufptr.add(MAXALIGN(
            ((*hdr).ncommitstats as Size).wrapping_mul(size_of::<xl_xact_stats_item>()),
        ));
        bufptr = bufptr.add(MAXALIGN(
            ((*hdr).nabortstats as Size).wrapping_mul(size_of::<xl_xact_stats_item>()),
        ));
        bufptr = bufptr.add(MAXALIGN(
            ((*hdr).ninvalmsgs as Size).wrapping_mul(size_of::<SharedInvalidationMessage>()),
        ));

        /*
         * Recreate its GXACT and dummy PGPROC. But, check whether it was
         * added in redo and already has a shmem entry for it.
         */
        MarkAsPreparingGuts(
            gxact,
            (*gxact).fxid,
            gid,
            (*hdr).prepared_at,
            (*hdr).owner,
            (*hdr).database,
        );

        /* recovered, so reset the flag for entries generated by redo */
        (*gxact).inredo = false;

        GXactLoadSubxactData(gxact, (*hdr).nsubxacts, subxids);
        MarkAsPrepared(gxact, true);

        LWLockRelease(TwoPhaseStateLock());

        /*
         * Recover other state (notably locks) using resource managers.
         */
        ProcessRecords(
            bufptr,
            fxid,
            (&raw const twophase_recover_callbacks).cast::<TwoPhaseCallback>(),
        );

        /*
         * Release locks held by the standby process after we process each
         * prepared transaction. As a result, we don't need too many
         * additional locks at any one time.
         */
        if InHotStandby() {
            StandbyReleaseLockTree((*hdr).xid, (*hdr).nsubxacts, subxids);
        }

        /*
         * We're done with recovering this transaction. Clear MyLockedGxact,
         * like we do in PrepareTransaction() during normal operation.
         */
        PostPrepare_Twophase();

        pfree(buf.cast::<c_void>());

        LWLockAcquire(TwoPhaseStateLock(), LW_EXCLUSIVE);
        i += 1;
    }

    LWLockRelease(TwoPhaseStateLock());
}

/*
 * ProcessTwoPhaseBuffer
 *
 * Given a FullTransactionId, read it either from disk or read it directly
 * via shmem xlog record pointer using the provided "prepare_start_lsn".
 *
 * If setParent is true, set up subtransaction parent linkages.
 *
 * If setNextXid is true, set TransamVariables->nextXid to the newest
 * value scanned.
 */
unsafe fn ProcessTwoPhaseBuffer(
    fxid: FullTransactionId,
    prepare_start_lsn: XLogRecPtr,
    fromdisk: bool,
    setParent: bool,
    setNextXid: bool,
) -> *mut c_char {
    pg_func!(ProcessTwoPhaseBuffer);
    let nextXid: FullTransactionId = (*TransamVariables).nextXid;
    let subxids: *mut TransactionId;
    let mut buf: *mut c_char = null_mut(); /* uninitialized in the C */
    let hdr: *mut TwoPhaseFileHeader;
    let mut i: c_int;

    Assert!(LWLockHeldByMeInMode(TwoPhaseStateLock(), LW_EXCLUSIVE));

    if !fromdisk {
        Assert!(XLogRecPtrIsValid(prepare_start_lsn));
    }

    /* Already processed? */
    if TransactionIdDidCommit(XidFromFullTransactionId(fxid))
        || TransactionIdDidAbort(XidFromFullTransactionId(fxid))
    {
        if fromdisk {
            ereport!(
                WARNING,
                errmsg!(
                    "removing stale two-phase state file for transaction %u of epoch %u",
                    XidFromFullTransactionId(fxid),
                    EpochFromFullTransactionId(fxid)
                )
            );
            RemoveTwoPhaseFile(fxid, true);
        } else {
            ereport!(
                WARNING,
                errmsg!(
                    "removing stale two-phase state from memory for transaction %u of epoch %u",
                    XidFromFullTransactionId(fxid),
                    EpochFromFullTransactionId(fxid)
                )
            );
            PrepareRedoRemoveFull(fxid, true);
        }
        return null_mut();
    }

    /* Reject XID if too new */
    if FullTransactionIdFollowsOrEquals(fxid, nextXid) {
        if fromdisk {
            ereport!(
                WARNING,
                errmsg!(
                    "removing future two-phase state file for transaction %u of epoch %u",
                    XidFromFullTransactionId(fxid),
                    EpochFromFullTransactionId(fxid)
                )
            );
            RemoveTwoPhaseFile(fxid, true);
        } else {
            ereport!(
                WARNING,
                errmsg!(
                    "removing future two-phase state from memory for transaction %u of epoch %u",
                    XidFromFullTransactionId(fxid),
                    EpochFromFullTransactionId(fxid)
                )
            );
            PrepareRedoRemoveFull(fxid, true);
        }
        return null_mut();
    }

    if fromdisk {
        /* Read and validate file */
        buf = ReadTwoPhaseFile(fxid, false);
    } else {
        /* Read xlog data */
        XlogReadTwoPhaseData(prepare_start_lsn, &raw mut buf, null_mut());
    }

    /* Deconstruct header */
    hdr = buf as *mut TwoPhaseFileHeader;
    if !TransactionIdEquals((*hdr).xid, XidFromFullTransactionId(fxid)) {
        if fromdisk {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATA_CORRUPTED),
                errmsg!(
                    "corrupted two-phase state file for transaction %u of epoch %u",
                    XidFromFullTransactionId(fxid),
                    EpochFromFullTransactionId(fxid)
                )
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATA_CORRUPTED),
                errmsg!(
                    "corrupted two-phase state in memory for transaction %u of epoch %u",
                    XidFromFullTransactionId(fxid),
                    EpochFromFullTransactionId(fxid)
                )
            );
        }
    }

    /*
     * Examine subtransaction XIDs ... they should all follow main XID, and
     * they may force us to advance nextXid.
     */
    subxids = buf
        .add(MAXALIGN(size_of::<TwoPhaseFileHeader>()))
        .add(MAXALIGN((*hdr).gidlen as usize)) as *mut TransactionId;
    i = 0;
    while i < (*hdr).nsubxacts {
        let subxid: TransactionId = *subxids.offset(i as isize);

        Assert!(TransactionIdFollows(subxid, XidFromFullTransactionId(fxid)));

        /* update nextXid if needed */
        if setNextXid {
            AdvanceNextFullTransactionIdPastXid(subxid);
        }

        if setParent {
            SubTransSetParent(subxid, XidFromFullTransactionId(fxid));
        }
        i += 1;
    }

    buf
}

/*
 *	RecordTransactionCommitPrepared
 *
 * This is basically the same as RecordTransactionCommit (q.v. if you change
 * this function): in particular, we must set DELAY_CHKPT_IN_COMMIT to avoid a
 * race condition.
 *
 * We know the transaction made at least one XLOG entry (its PREPARE),
 * so it is never possible to optimize out the commit record.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn RecordTransactionCommitPrepared(
    xid: TransactionId,
    nchildren: c_int,
    children: *mut TransactionId,
    nrels: c_int,
    rels: *mut RelFileLocator,
    nstats: c_int,
    stats: *mut xl_xact_stats_item,
    ninvalmsgs: c_int,
    invalmsgs: *mut SharedInvalidationMessage,
    initfileinval: bool,
    gid: *const c_char,
) {
    let recptr: XLogRecPtr;
    let committs: TimestampTz;
    let replorigin: bool;

    /*
     * Are we using the replication origins feature?  Or, in other words, are
     * we replaying remote actions?
     */
    /* (the uint16 origin is promoted to int for each comparison) */
    replorigin = replorigin_xact_state.origin as c_int != InvalidReplOriginId
        && replorigin_xact_state.origin as c_int != DoNotReplicateId;

    /* Load the injection point before entering the critical section */
    INJECTION_POINT_LOAD(c"commit-after-delay-checkpoint".as_ptr());

    START_CRIT_SECTION();

    /* See notes in RecordTransactionCommit */
    Assert!(((*MyProc).delayChkptFlags & DELAY_CHKPT_IN_COMMIT) == 0);
    (*MyProc).delayChkptFlags |= DELAY_CHKPT_IN_COMMIT;

    INJECTION_POINT_CACHED(c"commit-after-delay-checkpoint".as_ptr(), null_mut());

    /*
     * Ensures the DELAY_CHKPT_IN_COMMIT flag write is globally visible before
     * commit time is written.
     */
    pg_write_barrier();

    /*
     * Note it is important to set committs value after marking ourselves as
     * in the commit critical section (DELAY_CHKPT_IN_COMMIT). This is because
     * we want to ensure all transactions that have acquired commit timestamp
     * are finished before we allow the logical replication client to advance
     * its xid which is used to hold back dead rows for conflict detection.
     * See comments atop worker.c.
     */
    committs = GetCurrentTimestamp();

    /*
     * Emit the XLOG commit record. Note that we mark 2PC commits as
     * potentially having AccessExclusiveLocks since we don't know whether or
     * not they do.
     */
    recptr = XactLogCommitRecord(
        committs,
        nchildren,
        children,
        nrels,
        rels,
        nstats,
        stats,
        ninvalmsgs,
        invalmsgs,
        initfileinval,
        /* (the int | unsigned int is an unsigned int, converted to the int parameter) */
        (MyXactFlags as c_uint | XACT_FLAGS_ACQUIREDACCESSEXCLUSIVELOCK) as c_int,
        xid,
        gid,
    );

    if replorigin {
        /* Move LSNs forward for this replication origin */
        replorigin_session_advance(replorigin_xact_state.origin_lsn, XactLastRecEnd);
    }

    /*
     * Record commit timestamp.  The value comes from plain commit timestamp
     * if replorigin is not enabled, or replorigin already set a value for us
     * in replorigin_xact_state.origin_timestamp otherwise.
     *
     * We don't need to WAL-log anything here, as the commit record written
     * above already contains the data.
     */
    if !replorigin || replorigin_xact_state.origin_timestamp == 0 {
        replorigin_xact_state.origin_timestamp = committs;
    }

    TransactionTreeSetCommitTsData(
        xid,
        nchildren,
        children,
        replorigin_xact_state.origin_timestamp,
        replorigin_xact_state.origin,
    );

    /*
     * We don't currently try to sleep before flush here ... nor is there any
     * support for async commit of a prepared xact (the very idea is probably
     * a contradiction)
     */

    /* Flush XLOG to disk */
    XLogFlush(recptr);

    /* Mark the transaction committed in pg_xact */
    TransactionIdCommitTree(xid, nchildren, children);

    /* Checkpoint can proceed now */
    (*MyProc).delayChkptFlags &= !DELAY_CHKPT_IN_COMMIT;

    END_CRIT_SECTION();

    /*
     * Wait for synchronous replication, if required.
     *
     * Note that at this stage we have marked clog, but still show as running
     * in the procarray and continue to hold locks.
     */
    SyncRepWaitForLSN(recptr, true);
}

/*
 *	RecordTransactionAbortPrepared
 *
 * This is basically the same as RecordTransactionAbort.
 *
 * We know the transaction made at least one XLOG entry (its PREPARE),
 * so it is never possible to optimize out the abort record.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn RecordTransactionAbortPrepared(
    xid: TransactionId,
    nchildren: c_int,
    children: *mut TransactionId,
    nrels: c_int,
    rels: *mut RelFileLocator,
    nstats: c_int,
    stats: *mut xl_xact_stats_item,
    gid: *const c_char,
) {
    pg_func!(RecordTransactionAbortPrepared);
    let recptr: XLogRecPtr;
    let replorigin: bool;

    /*
     * Are we using the replication origins feature?  Or, in other words, are
     * we replaying remote actions?
     */
    /* (the uint16 origin is promoted to int for each comparison) */
    replorigin = replorigin_xact_state.origin as c_int != InvalidReplOriginId
        && replorigin_xact_state.origin as c_int != DoNotReplicateId;

    /*
     * Catch the scenario where we aborted partway through
     * RecordTransactionCommitPrepared ...
     */
    if TransactionIdDidCommit(xid) {
        elog!(
            PANIC,
            "cannot abort transaction %u, it was already committed",
            xid
        );
    }

    START_CRIT_SECTION();

    /*
     * We have to set DELAY_CHKPT_START here, too; otherwise a checkpoint
     * starting immediately after the WAL record is inserted could complete
     * without flushing our pg_xact update, while the 2PC state file is on
     * disk.  The abort record would not be replayed after a crash and the
     * transaction would be recovered as prepared.  (This is essentially the
     * same kind of race condition as the COMMIT-to-clog-write case that
     * RecordTransactionCommit uses DELAY_CHKPT_IN_COMMIT for; see notes
     * there.)
     */
    Assert!(((*MyProc).delayChkptFlags & DELAY_CHKPT_START) == 0);
    (*MyProc).delayChkptFlags |= DELAY_CHKPT_START;

    /*
     * Emit the XLOG commit record. Note that we mark 2PC aborts as
     * potentially having AccessExclusiveLocks since we don't know whether or
     * not they do.
     */
    recptr = XactLogAbortRecord(
        GetCurrentTimestamp(),
        nchildren,
        children,
        nrels,
        rels,
        nstats,
        stats,
        /* (the int | unsigned int is an unsigned int, converted to the int parameter) */
        (MyXactFlags as c_uint | XACT_FLAGS_ACQUIREDACCESSEXCLUSIVELOCK) as c_int,
        xid,
        gid,
    );

    if replorigin {
        /* Move LSNs forward for this replication origin */
        replorigin_session_advance(replorigin_xact_state.origin_lsn, XactLastRecEnd);
    }

    /* Always flush, since we're about to remove the 2PC state file */
    XLogFlush(recptr);

    /* Mark the transaction aborted in clog */
    TransactionIdAbortTree(xid, nchildren, children);

    /* Checkpoint can proceed now */
    (*MyProc).delayChkptFlags &= !DELAY_CHKPT_START;

    END_CRIT_SECTION();

    /*
     * Wait for synchronous replication, if required.
     *
     * Note that at this stage we have marked clog, but still show as running
     * in the procarray and continue to hold locks.
     */
    SyncRepWaitForLSN(recptr, false);
}

/*
 * PrepareRedoAdd
 *
 * Store pointers to the start/end of the WAL record along with the xid in
 * a gxact entry in shared memory TwoPhaseState structure.  If caller
 * specifies InvalidXLogRecPtr as WAL location to fetch the two-phase
 * data, the entry is marked as located on disk.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PrepareRedoAdd(
    mut fxid: FullTransactionId,
    buf: *mut c_char,
    start_lsn: XLogRecPtr,
    end_lsn: XLogRecPtr,
    origin_id: ReplOriginId,
) {
    pg_func!(PrepareRedoAdd);
    let hdr: *mut TwoPhaseFileHeader = buf as *mut TwoPhaseFileHeader;
    let bufptr: *mut c_char;
    let gid: *const c_char;
    let gxact: GlobalTransaction;

    Assert!(LWLockHeldByMeInMode(TwoPhaseStateLock(), LW_EXCLUSIVE));
    Assert!(RecoveryInProgress());

    if !FullTransactionIdIsValid(fxid) {
        Assert!(InRecovery);
        fxid = FullTransactionIdFromAllowableAt((*TransamVariables).nextXid, (*hdr).xid);
    }

    bufptr = buf.add(MAXALIGN(size_of::<TwoPhaseFileHeader>()));
    gid = bufptr as *const c_char;

    /*
     * Reserve the GID for the given transaction in the redo code path.
     *
     * This creates a gxact struct and puts it into the active array.
     *
     * In redo, this struct is mainly used to track PREPARE/COMMIT entries in
     * shared memory. Hence, we only fill up the bare minimum contents here.
     * The gxact also gets marked with gxact->inredo set to true to indicate
     * that it got added in the redo phase
     */

    /*
     * In the event of a crash while a checkpoint was running, it may be
     * possible that some two-phase data found its way to disk while its
     * corresponding record needs to be replayed in the follow-up recovery. As
     * the 2PC data was on disk, it has already been restored at the beginning
     * of recovery with restoreTwoPhaseData(), so skip this record to avoid
     * duplicates in TwoPhaseState.  If a consistent state has been reached,
     * the record is added to TwoPhaseState and it should have no
     * corresponding file in pg_twophase.
     */
    if XLogRecPtrIsValid(start_lsn) {
        /* uninitialized in the C; TwoPhaseFilePath() fills it */
        let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

        Assert!(InRecovery);
        TwoPhaseFilePath(path.as_mut_ptr(), fxid);

        if access(path.as_ptr(), F_OK) == 0 {
            ereport!(
                if reachedConsistency { ERROR } else { WARNING },
                errmsg!(
                    "could not recover two-phase state file for transaction %u",
                    (*hdr).xid
                ),
                errdetail!(
                    "Two-phase state file has been found in WAL record %X/%08X, but this transaction has already been restored from disk.",
                    /* LSN_FORMAT_ARGS(start_lsn) */
                    (start_lsn >> 32) as uint32,
                    start_lsn as uint32
                )
            );
            return;
        }

        if *errno() != ENOENT {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not access file \"%s\": %m", path.as_ptr())
            );
        }
    }

    /* Get a free gxact from the freelist */
    if (*TwoPhaseState).freeGXacts.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("maximum number of prepared transactions reached"),
            errhint!(
                "Increase \"max_prepared_transactions\" (currently %d).",
                max_prepared_xacts
            )
        );
    }
    gxact = (*TwoPhaseState).freeGXacts;
    (*TwoPhaseState).freeGXacts = (*gxact).next;

    (*gxact).prepared_at = (*hdr).prepared_at;
    (*gxact).prepare_start_lsn = start_lsn;
    (*gxact).prepare_end_lsn = end_lsn;
    (*gxact).fxid = fxid;
    (*gxact).owner = (*hdr).owner;
    (*gxact).locking_backend = INVALID_PROC_NUMBER;
    (*gxact).valid = false;
    (*gxact).ondisk = !XLogRecPtrIsValid(start_lsn);
    (*gxact).inredo = true; /* yes, added in redo */
    strcpy((&raw mut (*gxact).gid).cast::<c_char>(), gid);

    /* And insert it into the active array */
    Assert!((*TwoPhaseState).numPrepXacts < max_prepared_xacts);
    /* TwoPhaseState->prepXacts[TwoPhaseState->numPrepXacts++] = gxact; */
    *prepXacts().offset((*TwoPhaseState).numPrepXacts as isize) = gxact;
    (*TwoPhaseState).numPrepXacts += 1;

    /* (the uint16 origin_id is promoted to int for the comparison) */
    if origin_id as c_int != InvalidReplOriginId {
        /* recover apply progress */
        replorigin_advance(
            origin_id,
            (*hdr).origin_lsn,
            end_lsn,
            false, /* backward */
            false, /* WAL */
        );
    }

    elog!(
        DEBUG2,
        "added 2PC data in shared memory for transaction %u of epoch %u",
        XidFromFullTransactionId((*gxact).fxid),
        EpochFromFullTransactionId((*gxact).fxid)
    );
}

/*
 * PrepareRedoRemoveFull
 *
 * Remove the corresponding gxact entry from TwoPhaseState. Also remove
 * the 2PC file if a prepared transaction was saved via an earlier checkpoint.
 *
 * Caller must hold TwoPhaseStateLock in exclusive mode, because TwoPhaseState
 * is updated.
 */
unsafe fn PrepareRedoRemoveFull(fxid: FullTransactionId, giveWarning: bool) {
    pg_func!(PrepareRedoRemoveFull);
    let mut gxact: GlobalTransaction = null_mut();
    let mut i: c_int;
    let mut found: bool = false;

    Assert!(LWLockHeldByMeInMode(TwoPhaseStateLock(), LW_EXCLUSIVE));
    Assert!(RecoveryInProgress());

    i = 0;
    while i < (*TwoPhaseState).numPrepXacts {
        gxact = *prepXacts().offset(i as isize);

        if FullTransactionIdEquals((*gxact).fxid, fxid) {
            Assert!((*gxact).inredo);
            found = true;
            break;
        }
        i += 1;
    }

    /*
     * Just leave if there is nothing, this is expected during WAL replay.
     */
    if !found {
        return;
    }

    /*
     * And now we can clean up any files we may have left.
     */
    elog!(
        DEBUG2,
        "removing 2PC data for transaction %u of epoch %u ",
        XidFromFullTransactionId(fxid),
        EpochFromFullTransactionId(fxid)
    );

    if (*gxact).ondisk {
        RemoveTwoPhaseFile(fxid, giveWarning);
    }

    RemoveGXact(gxact);
}

/*
 * Wrapper of PrepareRedoRemoveFull(), for TransactionIds.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PrepareRedoRemove(xid: TransactionId, giveWarning: bool) {
    let fxid: FullTransactionId =
        FullTransactionIdFromAllowableAt((*TransamVariables).nextXid, xid);

    PrepareRedoRemoveFull(fxid, giveWarning);
}

/*
 * LookupGXact
 *		Check if the prepared transaction with the given GID, lsn and timestamp
 *		exists.
 *
 * Note that we always compare with the LSN where prepare ends because that is
 * what is stored as origin_lsn in the 2PC file.
 *
 * This function is primarily used to check if the prepared transaction
 * received from the upstream (remote node) already exists. Checking only GID
 * is not sufficient because a different prepared xact with the same GID can
 * exist on the same node. So, we are ensuring to match origin_lsn and
 * origin_timestamp of prepared xact to avoid the possibility of a match of
 * prepared xact from two different nodes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LookupGXact(
    gid: *const c_char,
    prepare_end_lsn: XLogRecPtr,
    origin_prepare_timestamp: TimestampTz,
) -> bool {
    let mut i: c_int;
    let mut found: bool = false;

    LWLockAcquire(TwoPhaseStateLock(), LW_SHARED);
    i = 0;
    while i < (*TwoPhaseState).numPrepXacts {
        let gxact: GlobalTransaction = *prepXacts().offset(i as isize);

        /* Ignore not-yet-valid GIDs. */
        if (*gxact).valid && strcmp((&raw const (*gxact).gid).cast::<c_char>(), gid) == 0 {
            let mut buf: *mut c_char = null_mut(); /* uninitialized in the C */
            let hdr: *mut TwoPhaseFileHeader;

            /*
             * We are not expecting collisions of GXACTs (same gid) between
             * publisher and subscribers, so we perform all I/O while holding
             * TwoPhaseStateLock for simplicity.
             *
             * To move the I/O out of the lock, we need to ensure that no
             * other backend commits the prepared xact in the meantime. We can
             * do this optimization if we encounter many collisions in GID
             * between publisher and subscriber.
             */
            if (*gxact).ondisk {
                buf = ReadTwoPhaseFile((*gxact).fxid, false);
            } else {
                Assert!((*gxact).prepare_start_lsn != 0);
                XlogReadTwoPhaseData((*gxact).prepare_start_lsn, &raw mut buf, null_mut());
            }

            hdr = buf as *mut TwoPhaseFileHeader;

            if (*hdr).origin_lsn == prepare_end_lsn
                && (*hdr).origin_timestamp == origin_prepare_timestamp
            {
                found = true;
                pfree(buf.cast::<c_void>());
                break;
            }

            pfree(buf.cast::<c_void>());
        }
        i += 1;
    }
    LWLockRelease(TwoPhaseStateLock());
    found
}

/*
 * TwoPhaseTransactionGid
 *		Form the prepared transaction GID for two_phase transactions.
 *
 * Return the GID in the supplied buffer.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TwoPhaseTransactionGid(
    subid: Oid,
    xid: TransactionId,
    gid_res: *mut c_char,
    szgid: c_int,
) {
    pg_func!(TwoPhaseTransactionGid);
    Assert!(OidIsValid(subid));

    if !TransactionIdIsValid(xid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg_internal!("invalid two-phase transaction ID")
        );
    }

    /* (the int szgid is converted to the size_t parameter) */
    snprintf!(gid_res, szgid as usize, "pg_gid_%u_%u", subid, xid);
}

/*
 * IsTwoPhaseTransactionGidForSubid
 *		Check whether the given GID (as formed by TwoPhaseTransactionGid) is
 *		for the specified 'subid'.
 */
unsafe fn IsTwoPhaseTransactionGidForSubid(subid: Oid, gid: *mut c_char) -> bool {
    let ret: c_int;
    let mut subid_from_gid: Oid = 0; /* uninitialized in the C; sscanf() may fill it */
    let mut xid_from_gid: TransactionId = 0; /* uninitialized in the C; sscanf() may fill it */
    /* uninitialized in the C; TwoPhaseTransactionGid() fills it */
    let mut gid_tmp: [c_char; GIDSIZE as usize] = [0; GIDSIZE as usize];

    /* Extract the subid and xid from the given GID */
    ret = sscanf(
        gid,
        c"pg_gid_%u_%u".as_ptr(),
        &raw mut subid_from_gid,
        &raw mut xid_from_gid,
    );

    /*
     * Check that the given GID has expected format, and at least the subid
     * matches.
     */
    if ret != 2 || subid != subid_from_gid {
        return false;
    }

    /*
     * Reconstruct a temporary GID based on the subid and xid extracted from
     * the given GID and check whether the temporary GID and the given GID
     * match.
     */
    /* (the size_t sizeof is converted to the int parameter) */
    TwoPhaseTransactionGid(
        subid,
        xid_from_gid,
        gid_tmp.as_mut_ptr(),
        size_of::<[c_char; GIDSIZE as usize]>() as c_int,
    );

    strcmp(gid, gid_tmp.as_ptr()) == 0
}

/*
 * LookupGXactBySubid
 *		Check if the prepared transaction done by apply worker exists.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LookupGXactBySubid(subid: Oid) -> bool {
    let mut found: bool = false;

    LWLockAcquire(TwoPhaseStateLock(), LW_SHARED);
    let mut i: c_int = 0;
    while i < (*TwoPhaseState).numPrepXacts {
        let gxact: GlobalTransaction = *prepXacts().offset(i as isize);

        /* Ignore not-yet-valid GIDs. */
        if (*gxact).valid
            && IsTwoPhaseTransactionGidForSubid(subid, (&raw mut (*gxact).gid).cast::<c_char>())
        {
            found = true;
            break;
        }
        i += 1;
    }
    LWLockRelease(TwoPhaseStateLock());

    found
}

/*
 * TwoPhaseGetOldestXidInCommit
 *		Return the oldest transaction ID from prepared transactions that are
 *		currently in the commit critical section.
 *
 * This function only considers transactions in the currently connected
 * database. If no matching transactions are found, it returns
 * InvalidTransactionId.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TwoPhaseGetOldestXidInCommit() -> TransactionId {
    let mut oldestRunningXid: TransactionId = InvalidTransactionId;

    LWLockAcquire(TwoPhaseStateLock(), LW_SHARED);

    let mut i: c_int = 0;
    while i < (*TwoPhaseState).numPrepXacts {
        let gxact: GlobalTransaction = *prepXacts().offset(i as isize);
        let commitproc: *mut PGPROC;
        let xid: TransactionId;

        if !(*gxact).valid {
            i += 1;
            continue;
        }

        if (*gxact).locking_backend == INVALID_PROC_NUMBER {
            i += 1;
            continue;
        }

        /*
         * Get the backend that is handling the transaction. It's safe to
         * access this backend while holding TwoPhaseStateLock, as the backend
         * can only be destroyed after either removing or unlocking the
         * current global transaction, both of which require an exclusive
         * TwoPhaseStateLock.
         */
        commitproc = GetPGProcByNumber((*gxact).locking_backend);

        if MyDatabaseId != (*commitproc).databaseId {
            i += 1;
            continue;
        }

        if ((*commitproc).delayChkptFlags & DELAY_CHKPT_IN_COMMIT) == 0 {
            i += 1;
            continue;
        }

        xid = XidFromFullTransactionId((*gxact).fxid);

        if !TransactionIdIsValid(oldestRunningXid) || TransactionIdPrecedes(xid, oldestRunningXid) {
            oldestRunningXid = xid;
        }
        i += 1;
    }

    LWLockRelease(TwoPhaseStateLock());

    oldestRunningXid
}
