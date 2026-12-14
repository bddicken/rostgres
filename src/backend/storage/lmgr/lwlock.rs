/*-------------------------------------------------------------------------
*
* lwlock.rs
*	  Lightweight lock manager
*
* Lightweight locks are intended primarily to provide mutual exclusion of
* access to shared-memory data structures.  Therefore, they offer both
* exclusive and shared lock modes (to support read/write and read-only
* access to a shared object).  There are few other frammishes.  User-level
* locking should be done with the full lock manager --- which depends on
* LWLocks to protect its shared state.
*
* In addition to exclusive and shared modes, lightweight locks can be used to
* wait until a variable changes value.  The variable is initially not set
* when the lock is acquired with LWLockAcquire, i.e. it remains set to the
* value it was set to when the lock was released last, and can be updated
* without releasing the lock by calling LWLockUpdateVar.  LWLockWaitForVar
* waits for the variable to be updated, or until the lock is free.  When
* releasing the lock with LWLockReleaseClearVar() the value can be set to an
* appropriate value for a free lock.  The meaning of the variable is up to
* the caller, the lightweight lock code just assigns and compares it.
*
* Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
* Portions Copyright (c) 1994, Regents of the University of California
*
* IDENTIFICATION
*	  src/backend/storage/lmgr/lwlock.rs
*
* Ported from lwlock.c.
*
* NOTES:
*
* This used to be a pretty straight forward reader-writer lock
* implementation, in which the internal state was protected by a
* spinlock. Unfortunately the overhead of taking the spinlock proved to be
* too high for workloads/locks that were taken in shared mode very
* frequently. Often we were spinning in the (obviously exclusive) spinlock,
* while trying to acquire a shared lock that was actually free.
*
* Thus a new implementation was devised that provides wait-free shared lock
* acquisition for locks that aren't exclusively locked.
*
* The basic idea is to have a single atomic variable 'lockcount' instead of
* the formerly separate shared and exclusive counters and to use atomic
* operations to acquire the lock. That's fairly easy to do for plain
* rw-spinlocks, but a lot harder for something like LWLocks that want to wait
* in the OS.
*
* For lock acquisition we use an atomic compare-and-exchange on the lockcount
* variable. For exclusive lock we swap in a sentinel value
* (LW_VAL_EXCLUSIVE), for shared locks we count the number of holders.
*
* To release the lock we use an atomic decrement to release the lock. If the
* new value is zero (we get that atomically), we know we can/have to release
* waiters.
*
* Obviously it is important that the sentinel value for exclusive locks
* doesn't conflict with the maximum number of possible share lockers -
* luckily MAX_BACKENDS makes that easily possible.
*
*
* The attentive reader might have noticed that naively doing the above has a
* glaring race condition: We try to lock using the atomic operations and
* notice that we have to wait. Unfortunately by the time we have finished
* queuing, the former locker very well might have already finished its
* work. That's problematic because we're now stuck waiting inside the OS.

* To mitigate those races we use a two phased attempt at locking:
*	 Phase 1: Try to do it atomically, if we succeed, nice
*	 Phase 2: Add ourselves to the waitqueue of the lock
*	 Phase 3: Try to grab the lock again, if we succeed, remove ourselves from
*			  the queue
*	 Phase 4: Sleep till wake-up, goto Phase 1
*
* This protects us against the problem from above as nobody can release too
*	  quick, before we're queued, since after Phase 2 we're already queued.
* -------------------------------------------------------------------------
*/

/*
 * Port notes.
 *
 * Every atomic operation, barrier, spin-delay call and semaphore call is the
 * C's, in the C's order, through the twins of port/atomics.h,
 * storage/s_lock.h and storage/proclist.h.  PGPROC's lwWaiting and
 * lwWaitMode are plain (non-volatile, non-atomic) uint8 fields in the C, and
 * are read and written plainly here too; the loops that re-read lwWaiting
 * call PGSemaphoreLock(), an external function, before each read, as the
 * C's do.
 *
 * held_lwlocks[] and LWLockTranches->user_defined[] are addressed through
 * held_lwlock() and user_defined_at(), which compute the element's address
 * as the C does, without a bounds check.
 *
 * BuiltinTrancheNames[] is built from storage/lwlocklist.h, written out
 * below in the header's order with its comments; the C's designated
 * initializers ([id] = name) leave the gaps of the list NULL, and the
 * array's length is the largest index plus one, both as here.
 *
 * The TRACE_POSTGRESQL_LWLOCK_* probes expand, in a build without dtrace, to
 * "do {} while (0)", and their *_ENABLED() tests to (0); the probes are kept
 * as comments, in place, and their arguments (T_NAME(lock)) are not
 * evaluated, as in the C.
 *
 * LOCK_DEBUG (pg_config_manual.h) and LWLOCK_STATS (this file) are developer
 * symbols that no supported build defines; their code is under cfgs of the
 * same names.  LOCK_DEBUG changes struct LWLock and what lwlock.h and lock.h
 * declare, so it is one of pg_sys's MANUAL_CFGS and the bindings follow it.
 */

use core::ffi::*;
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{strcmp, strlen};
use pg_sys::*;

pg_check_decl!(InitLWLockAccess());
pg_check_decl!(GetNamedLWLockTranche(_));
pg_check_decl!(LWLockNewTrancheId(_));
pg_check_decl!(RequestNamedLWLockTranche(_, _));
pg_check_decl!(LWLockInitialize(_, _));
pg_check_decl!(GetLWLockIdentifier(_, _));
pg_check_decl!(LWLockAcquire(_, _));
pg_check_decl!(LWLockConditionalAcquire(_, _));
pg_check_decl!(LWLockAcquireOrWait(_, _));
pg_check_decl!(LWLockWaitForVar(_, _, _, _));
pg_check_decl!(LWLockUpdateVar(_, _, _));
pg_check_decl!(LWLockRelease(_));
pg_check_decl!(LWLockReleaseClearVar(_, _, _));
pg_check_decl!(LWLockReleaseAll());
pg_check_decl!(LWLockHeldByMe(_));
pg_check_decl!(LWLockAnyHeldByMe(_, _, _));
pg_check_decl!(LWLockHeldByMeInMode(_, _));

/* #define LW_FLAG_HAS_WAITERS			((uint32) 1 << 31) */
const LW_FLAG_HAS_WAITERS: uint32 = 1 << 31;
/* #define LW_FLAG_WAKE_IN_PROGRESS	((uint32) 1 << 30) */
const LW_FLAG_WAKE_IN_PROGRESS: uint32 = 1 << 30;
/* #define LW_FLAG_LOCKED				((uint32) 1 << 29) */
const LW_FLAG_LOCKED: uint32 = 1 << 29;
/* #define LW_FLAG_BITS				3 */
const LW_FLAG_BITS: c_int = 3;
/*
 * #define LW_FLAG_MASK				(((1<<LW_FLAG_BITS)-1)<<(32-LW_FLAG_BITS))
 *
 * An int: 7 << 29 sets the sign bit, and gcc and clang give the bit pattern
 * 0xE0000000, as a Rust shift does.  Only the static assertions below use it,
 * after the usual arithmetic conversion to unsigned int.
 */
const LW_FLAG_MASK: c_int = ((1 << LW_FLAG_BITS) - 1) << (32 - LW_FLAG_BITS);

/* assumes MAX_BACKENDS is a (power of 2) - 1, checked below */
/* #define LW_VAL_EXCLUSIVE			(MAX_BACKENDS + 1): unsigned int */
const LW_VAL_EXCLUSIVE: c_uint = MAX_BACKENDS + 1;
/* #define LW_VAL_SHARED				1: an int */
const LW_VAL_SHARED: c_int = 1;

/* already (power of 2)-1, i.e. suitable for a mask */
/* #define LW_SHARED_MASK				MAX_BACKENDS: unsigned int */
const LW_SHARED_MASK: c_uint = MAX_BACKENDS;
/* #define LW_LOCK_MASK				(MAX_BACKENDS | LW_VAL_EXCLUSIVE): unsigned int */
const LW_LOCK_MASK: c_uint = MAX_BACKENDS | LW_VAL_EXCLUSIVE;

/* the values, as the C computes them */
const _: () = assert!(LW_FLAG_HAS_WAITERS == 0x80000000);
const _: () = assert!(LW_FLAG_WAKE_IN_PROGRESS == 0x40000000);
const _: () = assert!(LW_FLAG_LOCKED == 0x20000000);
const _: () = assert!(LW_FLAG_MASK as c_uint == 0xE0000000);
const _: () = assert!(LW_VAL_EXCLUSIVE == 0x40000);
const _: () = assert!(LW_SHARED_MASK == 0x3FFFF);
const _: () = assert!(LW_LOCK_MASK == 0x7FFFF);

/* StaticAssertDecl(((MAX_BACKENDS + 1) & MAX_BACKENDS) == 0, ...) */
const _: () = assert!(
    ((MAX_BACKENDS + 1) & MAX_BACKENDS) == 0,
    "MAX_BACKENDS + 1 needs to be a power of 2"
);

/* StaticAssertDecl((MAX_BACKENDS & LW_FLAG_MASK) == 0, ...) */
const _: () = assert!(
    (MAX_BACKENDS & LW_FLAG_MASK as c_uint) == 0,
    "MAX_BACKENDS and LW_FLAG_MASK overlap"
);

/* StaticAssertDecl((LW_VAL_EXCLUSIVE & LW_FLAG_MASK) == 0, ...) */
const _: () = assert!(
    (LW_VAL_EXCLUSIVE & LW_FLAG_MASK as c_uint) == 0,
    "LW_VAL_EXCLUSIVE and LW_FLAG_MASK overlap"
);

/*
 * There are three sorts of LWLock "tranches":
 *
 * 1. The individually-named locks defined in lwlocklist.h each have their
 * own tranche.  We absorb the names of these tranches from there into
 * BuiltinTrancheNames here.
 *
 * 2. There are some predefined tranches for built-in groups of locks defined
 * in lwlocklist.h.  We absorb the names of these tranches, too.
 *
 * 3. Extensions can create new tranches, via either RequestNamedLWLockTranche
 * or LWLockNewTrancheId.  These are stored in shared memory and can be
 * accessed via LWLockTranches.
 *
 * All these names are user-visible as wait event names, so choose with care
 * ... and do not forget to update the documentation's list of wait events.
 */

/*
 * static const char *const BuiltinTrancheNames[] = {
 * #define PG_LWLOCK(id, lockname) [id] = CppAsString(lockname),
 * #define PG_LWLOCKTRANCHE(id, lockname) [LWTRANCHE_##id] = CppAsString(lockname),
 * #include "storage/lwlocklist.h"
 * #undef PG_LWLOCK
 * #undef PG_LWLOCKTRANCHE
 * };
 *
 * The expansion of storage/lwlocklist.h, as (index, name) pairs in the
 * header's order: PG_LWLOCK(id, lockname) is (id, c"lockname") and
 * PG_LWLOCKTRANCHE(id, lockname) is (LWTRANCHE_id, c"lockname").
 */
const BUILTIN_TRANCHE_ENTRIES: &[(usize, &CStr)] = &[
    /*
     * Some commonly-used locks have predefined positions within MainLWLockArray;
     * these are defined here.  If you add a lock, add it to the end to avoid
     * renumbering the existing locks; if you remove a lock, consider leaving a gap
     * in the numbering sequence for the benefit of DTrace and other external
     * debugging scripts.  Also, do not forget to update the section
     * WaitEventLWLock of src/backend/utils/activity/wait_event_names.txt.
     *
     * Note that the names here don't include the Lock suffix, to appease the
     * C preprocessor; it's added elsewhere.
     */

    /* 0 is available; was formerly BufFreelistLock */
    /* 1 was ShmemIndex */
    (2, c"OidGen"),
    (3, c"XidGen"),
    (4, c"ProcArray"),
    (5, c"SInvalRead"),
    (6, c"SInvalWrite"),
    (7, c"WALBufMapping"),
    (8, c"WALWrite"),
    (9, c"ControlFile"),
    /* 10 was CheckpointLock */
    /* 11 was XactSLRULock */
    /* 12 was SubtransSLRULock */
    (13, c"MultiXactGen"),
    /* 14 was MultiXactOffsetSLRULock */
    /* 15 was MultiXactMemberSLRULock */
    (16, c"RelCacheInit"),
    (17, c"CheckpointerComm"),
    (18, c"TwoPhaseState"),
    (19, c"TablespaceCreate"),
    (20, c"BtreeVacuum"),
    (21, c"AddinShmemInit"),
    (22, c"Autovacuum"),
    (23, c"AutovacuumSchedule"),
    (24, c"SyncScan"),
    (25, c"RelationMapping"),
    /* 26 was NotifySLRULock */
    (27, c"NotifyQueue"),
    (28, c"SerializableXactHash"),
    (29, c"SerializableFinishedList"),
    (30, c"SerializablePredicateList"),
    /* 31 was SerialSLRULock */
    (32, c"SyncRep"),
    (33, c"BackgroundWorker"),
    (34, c"DynamicSharedMemoryControl"),
    (35, c"AutoFile"),
    (36, c"ReplicationSlotAllocation"),
    (37, c"ReplicationSlotControl"),
    /* 38 was CommitTsSLRULock */
    (39, c"CommitTs"),
    (40, c"ReplicationOrigin"),
    (41, c"MultiXactTruncation"),
    /* 42 was OldSnapshotTimeMapLock */
    (43, c"LogicalRepWorker"),
    (44, c"XactTruncation"),
    /* 45 was XactTruncationLock until removal of BackendRandomLock */
    (46, c"WrapLimitsVacuum"),
    (47, c"NotifyQueueTail"),
    (48, c"WaitEventCustom"),
    (49, c"WALSummarizer"),
    (50, c"DSMRegistry"),
    (51, c"InjectionPoint"),
    (52, c"SerialControl"),
    (53, c"AioWorkerSubmissionQueue"),
    (54, c"WaitLSN"),
    (55, c"LogicalDecodingControl"),
    (57, c"AioWorkerControl"),
    /*
     * There also exist several built-in LWLock tranches.  As with the predefined
     * LWLocks, be sure to update the WaitEventLWLock section of
     * src/backend/utils/activity/wait_event_names.txt when modifying this list.
     *
     * Note that the IDs here (the first value) don't include the LWTRANCHE_
     * prefix.  It's added elsewhere.
     */
    (LWTRANCHE_XACT_BUFFER as usize, c"XactBuffer"),
    (LWTRANCHE_COMMITTS_BUFFER as usize, c"CommitTsBuffer"),
    (LWTRANCHE_SUBTRANS_BUFFER as usize, c"SubtransBuffer"),
    (
        LWTRANCHE_MULTIXACTOFFSET_BUFFER as usize,
        c"MultiXactOffsetBuffer",
    ),
    (
        LWTRANCHE_MULTIXACTMEMBER_BUFFER as usize,
        c"MultiXactMemberBuffer",
    ),
    (LWTRANCHE_NOTIFY_BUFFER as usize, c"NotifyBuffer"),
    (LWTRANCHE_NOTIFY_CHANNEL_HASH as usize, c"NotifyChannelHash"),
    (LWTRANCHE_SERIAL_BUFFER as usize, c"SerialBuffer"),
    (LWTRANCHE_WAL_INSERT as usize, c"WALInsert"),
    (
        LWTRANCHE_REPLICATION_ORIGIN_STATE as usize,
        c"ReplicationOriginState",
    ),
    (LWTRANCHE_REPLICATION_SLOT_IO as usize, c"ReplicationSlotIO"),
    (LWTRANCHE_LOCK_FASTPATH as usize, c"LockFastPath"),
    (LWTRANCHE_BUFFER_MAPPING as usize, c"BufferMapping"),
    (LWTRANCHE_LOCK_MANAGER as usize, c"LockManager"),
    (
        LWTRANCHE_PREDICATE_LOCK_MANAGER as usize,
        c"PredicateLockManager",
    ),
    (LWTRANCHE_PARALLEL_HASH_JOIN as usize, c"ParallelHashJoin"),
    (LWTRANCHE_PARALLEL_BTREE_SCAN as usize, c"ParallelBtreeScan"),
    (LWTRANCHE_PARALLEL_QUERY_DSA as usize, c"ParallelQueryDSA"),
    (LWTRANCHE_PER_SESSION_DSA as usize, c"PerSessionDSA"),
    (
        LWTRANCHE_PER_SESSION_RECORD_TYPE as usize,
        c"PerSessionRecordType",
    ),
    (
        LWTRANCHE_PER_SESSION_RECORD_TYPMOD as usize,
        c"PerSessionRecordTypmod",
    ),
    (LWTRANCHE_SHARED_TUPLESTORE as usize, c"SharedTupleStore"),
    (LWTRANCHE_SHARED_TIDBITMAP as usize, c"SharedTidBitmap"),
    (LWTRANCHE_PARALLEL_APPEND as usize, c"ParallelAppend"),
    (
        LWTRANCHE_PER_XACT_PREDICATE_LIST as usize,
        c"PerXactPredicateList",
    ),
    (LWTRANCHE_PGSTATS_DSA as usize, c"PgStatsDSA"),
    (LWTRANCHE_PGSTATS_HASH as usize, c"PgStatsHash"),
    (LWTRANCHE_PGSTATS_DATA as usize, c"PgStatsData"),
    (LWTRANCHE_LAUNCHER_DSA as usize, c"LogicalRepLauncherDSA"),
    (LWTRANCHE_LAUNCHER_HASH as usize, c"LogicalRepLauncherHash"),
    (LWTRANCHE_DSM_REGISTRY_DSA as usize, c"DSMRegistryDSA"),
    (LWTRANCHE_DSM_REGISTRY_HASH as usize, c"DSMRegistryHash"),
    (LWTRANCHE_COMMITTS_SLRU as usize, c"CommitTsSLRU"),
    (
        LWTRANCHE_MULTIXACTOFFSET_SLRU as usize,
        c"MultiXactOffsetSLRU",
    ),
    (
        LWTRANCHE_MULTIXACTMEMBER_SLRU as usize,
        c"MultiXactMemberSLRU",
    ),
    (LWTRANCHE_NOTIFY_SLRU as usize, c"NotifySLRU"),
    (LWTRANCHE_SERIAL_SLRU as usize, c"SerialSLRU"),
    (LWTRANCHE_SUBTRANS_SLRU as usize, c"SubtransSLRU"),
    (LWTRANCHE_XACT_SLRU as usize, c"XactSLRU"),
    (LWTRANCHE_PARALLEL_VACUUM_DSA as usize, c"ParallelVacuumDSA"),
    (
        LWTRANCHE_AIO_URING_COMPLETION as usize,
        c"AioUringCompletion",
    ),
    (LWTRANCHE_SHMEM_INDEX as usize, c"ShmemIndex"),
];

/*
 * BuiltinTrancheNames[] itself: the C's array of `const char *const`, as long
 * as its largest designated index plus one, the entries not named NULL.
 */
const BUILTIN_TRANCHE_NAMES_LEN: usize = {
    let mut len: usize = 0;
    let mut i: usize = 0;
    while i < BUILTIN_TRANCHE_ENTRIES.len() {
        if BUILTIN_TRANCHE_ENTRIES[i].0 + 1 > len {
            len = BUILTIN_TRANCHE_ENTRIES[i].0 + 1;
        }
        i += 1;
    }
    len
};

#[repr(transparent)]
struct BuiltinTrancheNamesArray([*const c_char; BUILTIN_TRANCHE_NAMES_LEN]);

/* the array is never written, as the C's `const char *const` one */
unsafe impl Sync for BuiltinTrancheNamesArray {}

static BuiltinTrancheNames: BuiltinTrancheNamesArray = {
    let mut names: [*const c_char; BUILTIN_TRANCHE_NAMES_LEN] =
        [core::ptr::null(); BUILTIN_TRANCHE_NAMES_LEN];
    let mut i: usize = 0;
    while i < BUILTIN_TRANCHE_ENTRIES.len() {
        /* a designated index given twice is a compile-time error here */
        assert!(names[BUILTIN_TRANCHE_ENTRIES[i].0].is_null());
        names[BUILTIN_TRANCHE_ENTRIES[i].0] = BUILTIN_TRANCHE_ENTRIES[i].1.as_ptr();
        i += 1;
    }
    BuiltinTrancheNamesArray(names)
};

/* StaticAssertDecl(lengthof(BuiltinTrancheNames) == LWTRANCHE_FIRST_USER_DEFINED, ...) */
const _: () = assert!(
    BUILTIN_TRANCHE_NAMES_LEN == LWTRANCHE_FIRST_USER_DEFINED as usize,
    "missing entries in BuiltinTrancheNames[]"
);

/* Main array of LWLocks in shared memory */
#[unsafe(no_mangle)]
pub static mut MainLWLockArray: *mut LWLockPadded = null_mut();

/* MainLWLockArray has the type storage/lwlock.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut *mut LWLockPadded; 2] =
            [&raw mut pg_sys::MainLWLockArray, &raw mut MainLWLockArray];
    }
};

/*
 * We use this structure to keep track of locked LWLocks for release
 * during error recovery.  Normally, only a few will be held at once, but
 * occasionally the number can be much higher.
 */
/* #define MAX_SIMUL_LWLOCKS	200 */
const MAX_SIMUL_LWLOCKS: c_int = 200;

/* struct representing the LWLocks we're holding */
#[repr(C)]
#[derive(Copy, Clone)]
struct LWLockHandle {
    lock: *mut LWLock,
    mode: LWLockMode,
}

/* the layout of the C's struct (sizeof/offsetof compiled against the oracle's headers) */
const _: () = assert!(size_of::<LWLockHandle>() == 16);
const _: () = assert!(offset_of!(LWLockHandle, lock) == 0);
const _: () = assert!(offset_of!(LWLockHandle, mode) == 8);

static mut num_held_lwlocks: c_int = 0;
static mut held_lwlocks: [LWLockHandle; MAX_SIMUL_LWLOCKS as usize] = [LWLockHandle {
    lock: null_mut(),
    mode: 0,
};
    MAX_SIMUL_LWLOCKS as usize];

/* &held_lwlocks[i], computed as the C indexes it */
#[inline(always)]
unsafe fn held_lwlock(i: c_int) -> *mut LWLockHandle {
    (&raw mut held_lwlocks)
        .cast::<LWLockHandle>()
        .offset(i as isize)
}

/* Maximum number of LWLock tranches that can be assigned by extensions */
/* #define MAX_USER_DEFINED_TRANCHES 256 */
const MAX_USER_DEFINED_TRANCHES: c_int = 256;

/*
 * Shared memory structure holding user-defined tranches.
 *
 * The C's anonymous struct type of the user_defined[] elements is
 * LWLockTrancheShmemData_user_defined here.
 */
#[repr(C)]
struct LWLockTrancheShmemData_user_defined {
    name: [c_char; NAMEDATALEN as usize],

    /*
     * Index of the tranche's locks in MainLWLockArray if this tranche was
     * allocated with RequestNamedLWLockTranche(), or -1 if the tranche
     * was allocated with LWLockNewTrancheId()
     */
    main_array_idx: c_int,
}

#[repr(C)]
struct LWLockTrancheShmemData {
    /* This is indexed by tranche ID minus LWTRANCHE_FIRST_USER_DEFINED */
    user_defined: [LWLockTrancheShmemData_user_defined; MAX_USER_DEFINED_TRANCHES as usize],

    num_user_defined: c_int, /* 'user_defined' entries in use */

    lock: slock_t, /* protects the above */
}

/* the layout of the C's struct (sizeof/offsetof compiled against the oracle's headers) */
const _: () = assert!(size_of::<LWLockTrancheShmemData_user_defined>() == 68);
const _: () = assert!(offset_of!(LWLockTrancheShmemData_user_defined, name) == 0);
const _: () = assert!(offset_of!(LWLockTrancheShmemData_user_defined, main_array_idx) == 64);
const _: () = assert!(size_of::<LWLockTrancheShmemData>() == 17416);
const _: () = assert!(offset_of!(LWLockTrancheShmemData, user_defined) == 0);
const _: () = assert!(offset_of!(LWLockTrancheShmemData, num_user_defined) == 17408);
const _: () = assert!(offset_of!(LWLockTrancheShmemData, lock) == 17412);

static mut LWLockTranches: *mut LWLockTrancheShmemData = null_mut();

/* &LWLockTranches->user_defined[idx], computed as the C indexes it */
#[inline(always)]
unsafe fn user_defined_at(idx: c_int) -> *mut LWLockTrancheShmemData_user_defined {
    (&raw mut (*LWLockTranches).user_defined)
        .cast::<LWLockTrancheShmemData_user_defined>()
        .offset(idx as isize)
}

/* backend-local copy of LWLockTranches->num_user_defined */
static mut LocalNumUserDefinedTranches: c_int = 0;

/*
 * NamedLWLockTrancheRequests is a list of tranches requested with
 * RequestNamedLWLockTranche().  It is only valid in the postmaster; after
 * startup the tranches are tracked in LWLockTranches in shared memory.
 */
#[repr(C)]
struct NamedLWLockTrancheRequest {
    tranche_name: [c_char; NAMEDATALEN as usize],
    num_lwlocks: c_int,
}

/* the layout of the C's struct (sizeof/offsetof compiled against the oracle's headers) */
const _: () = assert!(size_of::<NamedLWLockTrancheRequest>() == 68);
const _: () = assert!(offset_of!(NamedLWLockTrancheRequest, tranche_name) == 0);
const _: () = assert!(offset_of!(NamedLWLockTrancheRequest, num_lwlocks) == 64);

static mut NamedLWLockTrancheRequests: *mut List = null_mut(); /* NIL */

/* Size of MainLWLockArray.  Only valid in postmaster. */
static mut num_main_array_locks: c_int = 0;

/*
 * static void LWLockShmemRequest(void *arg);
 * static void LWLockShmemInit(void *arg);
 */

#[unsafe(no_mangle)]
pub static LWLockCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(LWLockShmemRequest),
    init_fn: Some(LWLockShmemInit),
    attach_fn: None,
    opaque_arg: null_mut(),
};

/* LWLockCallbacks has the type storage/subsystems.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::LWLockCallbacks,
            &raw const LWLockCallbacks,
        ];
    }
};

/*
 * static inline void LWLockReportWaitStart(LWLock *lock);
 * static inline void LWLockReportWaitEnd(void);
 * static const char *GetLWTrancheName(uint16 trancheId);
 */

/*
 * #define T_NAME(lock) \
 *	GetLWTrancheName((lock)->tranche)
 */
#[allow(dead_code)]
#[inline(always)]
unsafe fn T_NAME(lock: *mut LWLock) -> *const c_char {
    GetLWTrancheName((*lock).tranche)
}

#[cfg(LWLOCK_STATS)]
#[repr(C)]
#[derive(Copy, Clone)]
struct lwlock_stats_key {
    tranche: c_int,
    instance: *mut c_void,
}

#[cfg(LWLOCK_STATS)]
#[repr(C)]
#[derive(Copy, Clone)]
struct lwlock_stats {
    key: lwlock_stats_key,
    sh_acquire_count: c_int,
    ex_acquire_count: c_int,
    block_count: c_int,
    dequeue_self_count: c_int,
    spin_delay_count: c_int,
}

/* the layout of the C's structs (sizeof/offsetof compiled against the oracle's headers) */
#[cfg(LWLOCK_STATS)]
const _: () = {
    assert!(size_of::<lwlock_stats_key>() == 16);
    assert!(offset_of!(lwlock_stats_key, tranche) == 0);
    assert!(offset_of!(lwlock_stats_key, instance) == 8);
    assert!(size_of::<lwlock_stats>() == 40);
    assert!(offset_of!(lwlock_stats, key) == 0);
    assert!(offset_of!(lwlock_stats, sh_acquire_count) == 16);
    assert!(offset_of!(lwlock_stats, ex_acquire_count) == 20);
    assert!(offset_of!(lwlock_stats, block_count) == 24);
    assert!(offset_of!(lwlock_stats, dequeue_self_count) == 28);
    assert!(offset_of!(lwlock_stats, spin_delay_count) == 32);
};

#[cfg(LWLOCK_STATS)]
static mut lwlock_stats_htab: *mut HTAB = null_mut();
#[cfg(LWLOCK_STATS)]
static mut lwlock_stats_dummy: lwlock_stats = lwlock_stats {
    key: lwlock_stats_key {
        tranche: 0,
        instance: null_mut(),
    },
    sh_acquire_count: 0,
    ex_acquire_count: 0,
    block_count: 0,
    dequeue_self_count: 0,
    spin_delay_count: 0,
};

#[cfg(LOCK_DEBUG)]
#[unsafe(no_mangle)]
pub static mut Trace_lwlocks: bool = false;

/* Trace_lwlocks has the type storage/lwlock.h declares */
#[cfg(LOCK_DEBUG)]
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut bool; 2] = [&raw mut pg_sys::Trace_lwlocks, &raw mut Trace_lwlocks];
    }
};

#[cfg(LOCK_DEBUG)]
#[inline(always)]
unsafe fn PRINT_LWDEBUG(where_: *const c_char, lock: *mut LWLock, mode: LWLockMode) {
    pg_func!(PRINT_LWDEBUG);
    let _ = mode;
    /* hide statement & context here, otherwise the log is just too verbose */
    if Trace_lwlocks {
        let state: uint32 = pg_atomic_read_u32(&raw mut (*lock).state);

        /* the C passes the int results of != to %u; the casts are the C's implicit ones */
        ereport!(
            LOG,
            errhidestmt(true),
            errhidecontext(true),
            errmsg_internal!(
                "%d: %s(%s %p): excl %u shared %u haswaiters %u waiters %u waking %d",
                MyProcPid,
                where_,
                T_NAME(lock),
                lock as *mut c_void,
                ((state & LW_VAL_EXCLUSIVE) != 0) as c_int as c_uint,
                state & LW_SHARED_MASK,
                ((state & LW_FLAG_HAS_WAITERS) != 0) as c_int as c_uint,
                pg_atomic_read_u32(&raw mut (*lock).nwaiters),
                ((state & LW_FLAG_WAKE_IN_PROGRESS) != 0) as c_int
            )
        );
    }
}

#[cfg(LOCK_DEBUG)]
#[inline(always)]
unsafe fn LOG_LWDEBUG(where_: *const c_char, lock: *mut LWLock, msg: *const c_char) {
    pg_func!(LOG_LWDEBUG);
    /* hide statement & context here, otherwise the log is just too verbose */
    if Trace_lwlocks {
        ereport!(
            LOG,
            errhidestmt(true),
            errhidecontext(true),
            errmsg_internal!(
                "%s(%s %p): %s",
                where_,
                T_NAME(lock),
                lock as *mut c_void,
                msg
            )
        );
    }
}

/* not LOCK_DEBUG */
/* #define PRINT_LWDEBUG(a,b,c) ((void)0) */
#[cfg(not(LOCK_DEBUG))]
#[inline(always)]
unsafe fn PRINT_LWDEBUG(_a: *const c_char, _b: *mut LWLock, _c: LWLockMode) {}

/* #define LOG_LWDEBUG(a,b,c) ((void)0) */
#[cfg(not(LOCK_DEBUG))]
#[inline(always)]
unsafe fn LOG_LWDEBUG(_a: *const c_char, _b: *mut LWLock, _c: *const c_char) {}
/* LOCK_DEBUG */

/*
 * static void init_lwlock_stats(void);
 * static void print_lwlock_stats(int code, Datum arg);
 * static lwlock_stats * get_lwlock_stats_entry(LWLock *lock);
 */

#[cfg(LWLOCK_STATS)]
unsafe fn init_lwlock_stats() {
    let mut ctl: MaybeUninit<HASHCTL> = MaybeUninit::uninit();
    static mut lwlock_stats_cxt: MemoryContext = null_mut();
    static mut exit_registered: bool = false;

    if !lwlock_stats_cxt.is_null() {
        MemoryContextDelete(lwlock_stats_cxt);
    }

    /*
     * The LWLock stats will be updated within a critical section, which
     * requires allocating new hash entries. Allocations within a critical
     * section are normally not allowed because running out of memory would
     * lead to a PANIC, but LWLOCK_STATS is debugging code that's not normally
     * turned on in production, so that's an acceptable risk. The hash entries
     * are small, so the risk of running out of memory is minimal in practice.
     */
    lwlock_stats_cxt = AllocSetContextCreate(
        TopMemoryContext,
        c"LWLock stats",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    MemoryContextAllowInCriticalSection(lwlock_stats_cxt, true);

    (*ctl.as_mut_ptr()).keysize = size_of::<lwlock_stats_key>();
    (*ctl.as_mut_ptr()).entrysize = size_of::<lwlock_stats>();
    (*ctl.as_mut_ptr()).hcxt = lwlock_stats_cxt;
    lwlock_stats_htab = hash_create(
        c"lwlock stats".as_ptr(),
        16384,
        ctl.as_mut_ptr(),
        HASH_ELEM | HASH_BLOBS | HASH_CONTEXT,
    );
    if !exit_registered {
        on_shmem_exit(Some(print_lwlock_stats), 0 as Datum);
        exit_registered = true;
    }
}

#[cfg(LWLOCK_STATS)]
unsafe extern "C" fn print_lwlock_stats(code: c_int, arg: Datum) {
    let _ = (code, arg);
    let mut scan: MaybeUninit<HASH_SEQ_STATUS> = MaybeUninit::uninit();
    let mut lwstats: *mut lwlock_stats;

    hash_seq_init(scan.as_mut_ptr(), lwlock_stats_htab);

    /* Grab an LWLock to keep different backends from mixing reports */
    LWLockAcquire(&raw mut (*MainLWLockArray.offset(0)).lock, LW_EXCLUSIVE);

    loop {
        lwstats = hash_seq_search(scan.as_mut_ptr()) as *mut lwlock_stats;
        if lwstats.is_null() {
            break;
        }
        /* the C passes the int counters to %u; the casts are the C's implicit ones */
        fprintf!(
            pg_sys::libc::stderr,
            "PID %d lwlock %s %p: shacq %u exacq %u blk %u spindelay %u dequeue self %u\n",
            MyProcPid,
            GetLWTrancheName((*lwstats).key.tranche as uint16),
            (*lwstats).key.instance,
            (*lwstats).sh_acquire_count as c_uint,
            (*lwstats).ex_acquire_count as c_uint,
            (*lwstats).block_count as c_uint,
            (*lwstats).spin_delay_count as c_uint,
            (*lwstats).dequeue_self_count as c_uint
        );
    }

    LWLockRelease(&raw mut (*MainLWLockArray.offset(0)).lock);
}

#[cfg(LWLOCK_STATS)]
unsafe fn get_lwlock_stats_entry(lock: *mut LWLock) -> *mut lwlock_stats {
    let mut key: MaybeUninit<lwlock_stats_key> = MaybeUninit::uninit();
    let lwstats: *mut lwlock_stats;
    let mut found: bool = false;

    /*
     * During shared memory initialization, the hash table doesn't exist yet.
     * Stats of that phase aren't very interesting, so just collect operations
     * on all locks in a single dummy entry.
     */
    if lwlock_stats_htab.is_null() {
        return &raw mut lwlock_stats_dummy;
    }

    /* Fetch or create the entry. */
    MemSet(key.as_mut_ptr(), 0, size_of::<lwlock_stats_key>());
    (*key.as_mut_ptr()).tranche = (*lock).tranche as c_int;
    (*key.as_mut_ptr()).instance = lock as *mut c_void;
    lwstats = hash_search(
        lwlock_stats_htab,
        key.as_ptr() as *const c_void,
        HASH_ENTER,
        &raw mut found,
    ) as *mut lwlock_stats;
    if !found {
        (*lwstats).sh_acquire_count = 0;
        (*lwstats).ex_acquire_count = 0;
        (*lwstats).block_count = 0;
        (*lwstats).dequeue_self_count = 0;
        (*lwstats).spin_delay_count = 0;
    }
    lwstats
}
/* LWLOCK_STATS */

/*
 * Compute number of LWLocks required by user-defined tranches requested with
 * RequestNamedLWLockTranche().  These will be allocated in the main array.
 */
unsafe fn NumLWLocksForNamedTranches() -> c_int {
    let mut numLocks: c_int = 0;

    foreach_ptr!(
        NamedLWLockTrancheRequest,
        request,
        request__state,
        NamedLWLockTrancheRequests,
        {
            numLocks = numLocks.wrapping_add((*request).num_lwlocks);
        }
    );

    numLocks
}

/*
 * Request shmem space for user-defined tranches and the main LWLock array.
 */
unsafe extern "C" fn LWLockShmemRequest(_arg: *mut c_void) {
    let size: usize;

    /* Space for user-defined tranches */
    /* the size_t is converted to the field's ssize_t */
    ShmemRequestStruct!(
        name: c"LWLock tranches".as_ptr(),
        size: size_of::<LWLockTrancheShmemData>() as isize,
        ptr: (&raw mut LWLockTranches).cast::<*mut c_void>(),
    );

    /* Space for the LWLock array */
    if !IsUnderPostmaster {
        num_main_array_locks = NUM_FIXED_LWLOCKS.wrapping_add(NumLWLocksForNamedTranches());
        size = (num_main_array_locks as usize).wrapping_mul(size_of::<LWLockPadded>());
    } else {
        size = SHMEM_ATTACH_UNKNOWN_SIZE as usize;
    }

    /* the size_t is converted to the field's ssize_t */
    ShmemRequestStruct!(
        name: c"Main LWLock array".as_ptr(),
        size: size as isize,
        ptr: (&raw mut MainLWLockArray).cast::<*mut c_void>(),
    );
}

/*
 * Initialize shmem space for user-defined tranches and the main LWLock array.
 */
unsafe extern "C" fn LWLockShmemInit(_arg: *mut c_void) {
    let mut pos: c_int;

    /* Initialize the dynamic-allocation counter for tranches */
    (*LWLockTranches).num_user_defined = 0;

    SpinLockInit(&raw mut (*LWLockTranches).lock);

    /*
     * Allocate and initialize all LWLocks in the main array.  It includes all
     * LWLocks for built-in tranches and those requested with
     * RequestNamedLWLockTranche().
     */
    pos = 0;

    /*
     * pos counts the locks initialized, up to num_main_array_locks, the
     * number LWLockShmemRequest() allocated: a plain + is bounded by it.
     */

    /* Initialize all individual LWLocks in main array */
    let mut id: c_int = 0;
    while id < NUM_INDIVIDUAL_LWLOCKS {
        LWLockInitialize(&raw mut (*MainLWLockArray.offset(pos as isize)).lock, id);
        pos += 1;
        id += 1;
    }

    /* Initialize buffer mapping LWLocks in main array */
    Assert!(pos == BUFFER_MAPPING_LWLOCK_OFFSET);
    let mut i: c_int = 0;
    while i < NUM_BUFFER_PARTITIONS {
        LWLockInitialize(
            &raw mut (*MainLWLockArray.offset(pos as isize)).lock,
            LWTRANCHE_BUFFER_MAPPING as c_int,
        );
        pos += 1;
        i += 1;
    }

    /* Initialize lmgrs' LWLocks in main array */
    Assert!(pos == LOCK_MANAGER_LWLOCK_OFFSET);
    let mut i: c_int = 0;
    while i < NUM_LOCK_PARTITIONS {
        LWLockInitialize(
            &raw mut (*MainLWLockArray.offset(pos as isize)).lock,
            LWTRANCHE_LOCK_MANAGER as c_int,
        );
        pos += 1;
        i += 1;
    }

    /* Initialize predicate lmgrs' LWLocks in main array */
    Assert!(pos == PREDICATELOCK_MANAGER_LWLOCK_OFFSET);
    let mut i: c_int = 0;
    while i < NUM_PREDICATELOCK_PARTITIONS {
        LWLockInitialize(
            &raw mut (*MainLWLockArray.offset(pos as isize)).lock,
            LWTRANCHE_PREDICATE_LOCK_MANAGER as c_int,
        );
        pos += 1;
        i += 1;
    }

    /*
     * Copy the info about any user-defined tranches into shared memory (so
     * that other processes can see it), and initialize the requested LWLocks.
     */
    Assert!(pos == NUM_FIXED_LWLOCKS);
    foreach_ptr!(
        NamedLWLockTrancheRequest,
        request,
        request__state,
        NamedLWLockTrancheRequests,
        {
            /*
             * At most MAX_USER_DEFINED_TRANCHES requests are accepted
             * (RequestNamedLWLockTranche()), so the increment is bounded.
             */
            let idx: c_int = (*LWLockTranches).num_user_defined;
            (*LWLockTranches).num_user_defined += 1;

            strlcpy(
                (&raw mut (*user_defined_at(idx)).name).cast::<c_char>(),
                (&raw const (*request).tranche_name).cast::<c_char>(),
                NAMEDATALEN as _,
            );
            (*user_defined_at(idx)).main_array_idx = pos;

            let mut i: c_int = 0;
            while i < (*request).num_lwlocks {
                LWLockInitialize(
                    &raw mut (*MainLWLockArray.offset(pos as isize)).lock,
                    LWTRANCHE_FIRST_USER_DEFINED as c_int + idx,
                );
                pos += 1;
                i += 1;
            }
        }
    );

    /* Cross-check that we agree on the total size with LWLockShmemRequest() */
    Assert!(pos == num_main_array_locks);
}

/*
 * InitLWLockAccess - initialize backend-local state needed to hold LWLocks
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitLWLockAccess() {
    #[cfg(LWLOCK_STATS)]
    init_lwlock_stats();
}

/*
 * GetNamedLWLockTranche - returns the base address of LWLock from the
 *		specified tranche.
 *
 * Caller needs to retrieve the requested number of LWLocks starting from
 * the base lock address returned by this API.  This can be used for
 * tranches that are requested by using RequestNamedLWLockTranche() API.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetNamedLWLockTranche(tranche_name: *const c_char) -> *mut LWLockPadded {
    pg_func!(GetNamedLWLockTranche);

    SpinLockAcquire(&raw mut (*LWLockTranches).lock);
    LocalNumUserDefinedTranches = (*LWLockTranches).num_user_defined;
    SpinLockRelease(&raw mut (*LWLockTranches).lock);

    /*
     * Obtain the position of base address of LWLock belonging to requested
     * tranche_name in MainLWLockArray.  LWLocks for user-defined tranches
     * requested with RequestNamedLWLockTranche() are placed in
     * MainLWLockArray after fixed locks.
     */
    let mut i: c_int = 0;
    while i < LocalNumUserDefinedTranches {
        if strcmp(
            (&raw const (*user_defined_at(i)).name).cast::<c_char>(),
            tranche_name,
        ) == 0
        {
            let lock_pos: c_int = (*user_defined_at(i)).main_array_idx;

            /*
             * GetNamedLWLockTranche() should only be used for locks requested
             * with RequestNamedLWLockTranche(), not those allocated with
             * LWLockNewTrancheId().
             */
            if lock_pos == -1 {
                elog!(
                    ERROR,
                    "requested tranche was not registered with RequestNamedLWLockTranche()"
                );
            }
            return MainLWLockArray.offset(lock_pos as isize);
        }
        i += 1;
    }

    elog!(ERROR, "requested tranche is not registered");

    /* just to keep compiler quiet */
    /* return NULL; */
}

/*
 * Allocate a new tranche ID with the provided name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LWLockNewTrancheId(name: *const c_char) -> c_int {
    pg_func!(LWLockNewTrancheId);
    let idx: c_int;

    if name.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_NAME),
            errmsg!("tranche name cannot be NULL")
        );
    }

    if strlen(name) >= NAMEDATALEN as usize {
        ereport!(
            ERROR,
            errcode(ERRCODE_NAME_TOO_LONG),
            errmsg!("tranche name too long"),
            errdetail!(
                "LWLock tranche names must be no longer than %d bytes.",
                NAMEDATALEN - 1
            )
        );
    }

    /* The counter and the tranche names are protected by the spinlock */
    SpinLockAcquire(&raw mut (*LWLockTranches).lock);

    if (*LWLockTranches).num_user_defined >= MAX_USER_DEFINED_TRANCHES {
        SpinLockRelease(&raw mut (*LWLockTranches).lock);
        ereport!(
            ERROR,
            errmsg!("maximum number of tranches already registered"),
            errdetail!(
                "No more than %d tranches may be registered.",
                MAX_USER_DEFINED_TRANCHES
            )
        );
    }

    /* Allocate an entry in the user_defined array */
    /* (below MAX_USER_DEFINED_TRANCHES, checked above: the increment is bounded) */
    idx = (*LWLockTranches).num_user_defined;
    (*LWLockTranches).num_user_defined += 1;

    /* update our local copy while we're at it */
    LocalNumUserDefinedTranches = (*LWLockTranches).num_user_defined;

    /* Initialize it */
    strlcpy(
        (&raw mut (*user_defined_at(idx)).name).cast::<c_char>(),
        name,
        NAMEDATALEN as _,
    );

    /* the locks are not in the main array */
    (*user_defined_at(idx)).main_array_idx = -1;

    SpinLockRelease(&raw mut (*LWLockTranches).lock);

    LWTRANCHE_FIRST_USER_DEFINED as c_int + idx
}

/*
 * RequestNamedLWLockTranche
 *		Request that extra LWLocks be allocated during postmaster
 *		startup.
 *
 * This may only be called via the shmem_request_hook of a library that is
 * loaded into the postmaster via shared_preload_libraries.  Calls from
 * elsewhere will fail.
 *
 * The tranche name will be user-visible as a wait event name, so try to
 * use a name that fits the style for those.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RequestNamedLWLockTranche(
    tranche_name: *const c_char,
    num_lwlocks: c_int,
) {
    pg_func!(RequestNamedLWLockTranche);
    let request: *mut NamedLWLockTrancheRequest;
    let oldcontext: MemoryContext;

    if !process_shmem_requests_in_progress {
        elog!(
            FATAL,
            "cannot request additional LWLocks outside shmem_request_hook"
        );
    }

    if tranche_name.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_NAME),
            errmsg!("tranche name cannot be NULL")
        );
    }

    if strlen(tranche_name) >= NAMEDATALEN as usize {
        ereport!(
            ERROR,
            errcode(ERRCODE_NAME_TOO_LONG),
            errmsg!("tranche name too long"),
            errdetail!(
                "LWLock tranche names must be no longer than %d bytes.",
                NAMEDATALEN - 1
            )
        );
    }

    if list_length(NamedLWLockTrancheRequests) >= MAX_USER_DEFINED_TRANCHES {
        ereport!(
            ERROR,
            errmsg!("maximum number of tranches already registered"),
            errdetail!(
                "No more than %d tranches may be registered.",
                MAX_USER_DEFINED_TRANCHES
            )
        );
    }

    /* Check that the name isn't already in use */
    foreach_ptr!(
        NamedLWLockTrancheRequest,
        existing,
        existing__state,
        NamedLWLockTrancheRequests,
        {
            if strcmp(
                (&raw const (*existing).tranche_name).cast::<c_char>(),
                tranche_name,
            ) == 0
            {
                elog!(
                    ERROR,
                    "requested tranche \"%s\" is already registered",
                    tranche_name
                );
            }
        }
    );

    if IsPostmasterEnvironment {
        oldcontext = MemoryContextSwitchTo(PostmasterContext);
    } else {
        oldcontext = MemoryContextSwitchTo(TopMemoryContext);
    }

    request = palloc0(size_of::<NamedLWLockTrancheRequest>()) as *mut NamedLWLockTrancheRequest;
    strlcpy(
        (&raw mut (*request).tranche_name).cast::<c_char>(),
        tranche_name,
        NAMEDATALEN as _,
    );
    (*request).num_lwlocks = num_lwlocks;
    NamedLWLockTrancheRequests = lappend(NamedLWLockTrancheRequests, request as *mut c_void);

    MemoryContextSwitchTo(oldcontext);
}

/*
 * LWLockInitialize - initialize a new lwlock; it's initially unlocked
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LWLockInitialize(lock: *mut LWLock, tranche_id: c_int) {
    /* verify the tranche_id is valid */
    /* (the int is converted to the uint16 parameter) */
    let _ = GetLWTrancheName(tranche_id as uint16);

    pg_atomic_init_u32(&raw mut (*lock).state, 0);
    #[cfg(LOCK_DEBUG)]
    pg_atomic_init_u32(&raw mut (*lock).nwaiters, 0);
    (*lock).tranche = tranche_id as uint16;
    proclist_init(&raw mut (*lock).waiters);
}

/*
 * Report start of wait event for light-weight locks.
 *
 * This function will be used by all the light-weight lock calls which
 * needs to wait to acquire the lock.  This function distinguishes wait
 * event based on tranche and lock id.
 */
#[inline(always)]
unsafe fn LWLockReportWaitStart(lock: *mut LWLock) {
    pgstat_report_wait_start(PG_WAIT_LWLOCK | (*lock).tranche as uint32);
}

/*
 * Report end of wait event for light-weight locks.
 */
#[inline(always)]
unsafe fn LWLockReportWaitEnd() {
    pgstat_report_wait_end();
}

/*
 * Return the name of an LWLock tranche.
 */
unsafe fn GetLWTrancheName(trancheId: uint16) -> *const c_char {
    pg_func!(GetLWTrancheName);
    let idx: c_int;

    /* Built-in tranche or individual LWLock? */
    if (trancheId as c_int) < LWTRANCHE_FIRST_USER_DEFINED as c_int {
        /* BuiltinTrancheNames[trancheId]: below its length, tested just above */
        return *(&raw const BuiltinTrancheNames.0)
            .cast::<*const c_char>()
            .add(trancheId as usize);
    }

    /*
     * It's an extension tranche, so look in LWLockTranches->user_defined.
     */
    /* (trancheId is at least LWTRANCHE_FIRST_USER_DEFINED here: no wrap) */
    idx = trancheId as c_int - LWTRANCHE_FIRST_USER_DEFINED as c_int;

    /*
     * We only ever add new entries to LWLockTranches->user_defined, so most
     * lookups can avoid taking the spinlock as long as the backend-local
     * counter (LocalNumUserDefinedTranches) is greater than the requested
     * tranche ID.  Else, we need to first update the backend-local counter
     * with the spinlock held before attempting the lookup again.  In
     * practice, the latter case is probably rare.
     */
    if idx >= LocalNumUserDefinedTranches {
        SpinLockAcquire(&raw mut (*LWLockTranches).lock);
        LocalNumUserDefinedTranches = (*LWLockTranches).num_user_defined;
        SpinLockRelease(&raw mut (*LWLockTranches).lock);

        if idx >= LocalNumUserDefinedTranches {
            /* the uint16 is promoted to int for %d */
            elog!(ERROR, "tranche %d is not registered", trancheId as c_int);
        }
    }

    (&raw const (*user_defined_at(idx)).name).cast::<c_char>()
}

/*
 * Return an identifier for an LWLock based on the wait class and event.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetLWLockIdentifier(classId: uint32, eventId: uint16) -> *const c_char {
    Assert!(classId == PG_WAIT_LWLOCK);
    /* The event IDs are just tranche numbers. */
    GetLWTrancheName(eventId)
}

/*
 * Internal function that tries to atomically acquire the lwlock in the passed
 * in mode.
 *
 * This function will not block waiting for a lock to become free - that's the
 * caller's job.
 *
 * Returns true if the lock isn't free and we need to wait.
 */
#[inline(always)]
unsafe fn LWLockAttemptLock(lock: *mut LWLock, mode: LWLockMode) -> bool {
    let mut old_state: uint32;

    Assert!(mode == LW_EXCLUSIVE || mode == LW_SHARED);

    /*
     * Read once outside the loop, later iterations will get the newer value
     * via compare & exchange.
     */
    old_state = pg_atomic_read_u32(&raw mut (*lock).state);

    /* loop until we've determined whether we could acquire the lock or not */
    loop {
        let mut desired_state: uint32;
        let lock_free: bool;

        desired_state = old_state;

        /*
         * The additions are in uint32 (the int LW_VAL_SHARED is converted),
         * which wraps in C; a free lock leaves room for either.
         */
        if mode == LW_EXCLUSIVE {
            lock_free = (old_state & LW_LOCK_MASK) == 0;
            if lock_free {
                desired_state = desired_state.wrapping_add(LW_VAL_EXCLUSIVE);
            }
        } else {
            lock_free = (old_state & LW_VAL_EXCLUSIVE) == 0;
            if lock_free {
                desired_state = desired_state.wrapping_add(LW_VAL_SHARED as uint32);
            }
        }

        /*
         * Attempt to swap in the state we are expecting. If we didn't see
         * lock to be free, that's just the old value. If we saw it as free,
         * we'll attempt to mark it acquired. The reason that we always swap
         * in the value is that this doubles as a memory barrier. We could try
         * to be smarter and only swap in values if we saw the lock as free,
         * but benchmark haven't shown it as beneficial so far.
         *
         * Retry if the value changed since we last looked at it.
         */
        if pg_atomic_compare_exchange_u32(&raw mut (*lock).state, &raw mut old_state, desired_state)
        {
            if lock_free {
                /* Great! Got the lock. */
                #[cfg(LOCK_DEBUG)]
                if mode == LW_EXCLUSIVE {
                    (*lock).owner = MyProc;
                }
                return false;
            } else {
                return true; /* somebody else has the lock */
            }
        }
    }
    /* pg_unreachable(); */
}

/*
 * Lock the LWLock's wait list against concurrent activity.
 *
 * NB: even though the wait list is locked, non-conflicting lock operations
 * may still happen concurrently.
 *
 * Time spent holding mutex should be short!
 */
unsafe fn LWLockWaitListLock(lock: *mut LWLock) {
    let mut old_state: uint32;
    #[cfg(LWLOCK_STATS)]
    let lwstats: *mut lwlock_stats;
    #[cfg(LWLOCK_STATS)]
    let mut delays: uint32 = 0;

    #[cfg(LWLOCK_STATS)]
    {
        lwstats = get_lwlock_stats_entry(lock);
    }

    loop {
        /*
         * Always try once to acquire the lock directly, without setting up
         * the spin-delay infrastructure. The work necessary for that shows up
         * in profiles and is rarely necessary.
         */
        old_state = pg_atomic_fetch_or_u32(&raw mut (*lock).state, LW_FLAG_LOCKED);
        if likely((old_state & LW_FLAG_LOCKED) == 0) {
            break; /* got lock */
        }

        /* and then spin without atomic operations until lock is released */
        {
            let mut delayStatus: MaybeUninit<SpinDelayStatus> = MaybeUninit::uninit();

            /*
             * init_local_spin_delay(&delayStatus): init_spin_delay(status,
             * __FILE__, __LINE__, __func__), the C's file as a Meson build
             * directory directly under the source root names it, the line
             * of the macro in lwlock.c and this function's name.
             */
            init_spin_delay(
                delayStatus.as_mut_ptr(),
                c"../src/backend/storage/lmgr/lwlock.c".as_ptr(),
                860,
                c"LWLockWaitListLock".as_ptr(),
            );

            while (old_state & LW_FLAG_LOCKED) != 0 {
                perform_spin_delay(delayStatus.as_mut_ptr());
                old_state = pg_atomic_read_u32(&raw mut (*lock).state);
            }
            #[cfg(LWLOCK_STATS)]
            {
                /* the int is converted to uint32; a debugging counter, which wraps in C */
                delays = delays.wrapping_add((*delayStatus.as_mut_ptr()).delays as uint32);
            }
            finish_spin_delay(delayStatus.as_mut_ptr());
        }

        /*
         * Retry. The lock might obviously already be re-acquired by the time
         * we're attempting to get it again.
         */
    }

    #[cfg(LWLOCK_STATS)]
    {
        /* int += uint32 is computed in uint32 and converted back; it wraps in C */
        (*lwstats).spin_delay_count =
            ((*lwstats).spin_delay_count as uint32).wrapping_add(delays) as c_int;
    }
}

/*
 * Unlock the LWLock's wait list.
 *
 * Note that it can be more efficient to manipulate flags and release the
 * locks in a single atomic operation.
 */
unsafe fn LWLockWaitListUnlock(lock: *mut LWLock) {
    let old_state: uint32; /* PG_USED_FOR_ASSERTS_ONLY */

    old_state = pg_atomic_fetch_and_u32(&raw mut (*lock).state, !LW_FLAG_LOCKED);

    Assert!((old_state & LW_FLAG_LOCKED) != 0);
    let _ = old_state;
}

/*
 * Wakeup all the lockers that currently have a chance to acquire the lock.
 */
#[inline(never)]
unsafe fn LWLockWakeup(lock: *mut LWLock) {
    let mut new_wake_in_progress: bool = false;
    let mut wokeup_somebody: bool = false;
    let mut wakeup: MaybeUninit<proclist_head> = MaybeUninit::uninit();
    let mut iter: proclist_mutable_iter = proclist_mutable_iter { cur: 0, next: 0 };

    proclist_init(wakeup.as_mut_ptr());

    /* lock wait list while collecting backends to wake up */
    LWLockWaitListLock(lock);

    proclist_foreach_modify!(iter, &raw mut (*lock).waiters, lwWaitLink, {
        let waiter: *mut PGPROC = GetPGProcByNumber(iter.cur);

        if wokeup_somebody && (*waiter).lwWaitMode as LWLockMode == LW_EXCLUSIVE {
            continue;
        }

        proclist_delete!(&raw mut (*lock).waiters, iter.cur, lwWaitLink);
        proclist_push_tail!(wakeup.as_mut_ptr(), iter.cur, lwWaitLink);

        if (*waiter).lwWaitMode as LWLockMode != LW_WAIT_UNTIL_FREE {
            /*
             * Prevent additional wakeups until retryer gets to run. Backends
             * that are just waiting for the lock to become free don't retry
             * automatically.
             */
            new_wake_in_progress = true;

            /*
             * Don't wakeup (further) exclusive locks.
             */
            wokeup_somebody = true;
        }

        /*
         * Signal that the process isn't on the wait list anymore. This allows
         * LWLockDequeueSelf() to remove itself of the waitlist with a
         * proclist_delete(), rather than having to check if it has been
         * removed from the list.
         */
        Assert!((*waiter).lwWaiting as LWLockWaitState == LW_WS_WAITING);
        (*waiter).lwWaiting = LW_WS_PENDING_WAKEUP as uint8;

        /*
         * Once we've woken up an exclusive lock, there's no point in waking
         * up anybody else.
         */
        if (*waiter).lwWaitMode as LWLockMode == LW_EXCLUSIVE {
            break;
        }
    });

    Assert!(
        proclist_is_empty(wakeup.as_ptr())
            || (pg_atomic_read_u32(&raw mut (*lock).state) & LW_FLAG_HAS_WAITERS) != 0
    );

    /* unset required flags, and release lock, in one fell swoop */
    {
        let mut old_state: uint32;
        let mut desired_state: uint32;

        old_state = pg_atomic_read_u32(&raw mut (*lock).state);
        loop {
            desired_state = old_state;

            /* compute desired flags */

            if new_wake_in_progress {
                desired_state |= LW_FLAG_WAKE_IN_PROGRESS;
            } else {
                desired_state &= !LW_FLAG_WAKE_IN_PROGRESS;
            }

            if proclist_is_empty(&raw const (*lock).waiters) {
                desired_state &= !LW_FLAG_HAS_WAITERS;
            }

            desired_state &= !LW_FLAG_LOCKED; /* release lock */

            if pg_atomic_compare_exchange_u32(
                &raw mut (*lock).state,
                &raw mut old_state,
                desired_state,
            ) {
                break;
            }
        }
    }

    /* Awaken any waiters I removed from the queue. */
    proclist_foreach_modify!(iter, wakeup.as_mut_ptr(), lwWaitLink, {
        let waiter: *mut PGPROC = GetPGProcByNumber(iter.cur);

        LOG_LWDEBUG(c"LWLockRelease".as_ptr(), lock, c"release waiter".as_ptr());
        proclist_delete!(wakeup.as_mut_ptr(), iter.cur, lwWaitLink);

        /*
         * Guarantee that lwWaiting being unset only becomes visible once the
         * unlink from the link has completed. Otherwise the target backend
         * could be woken up for other reason and enqueue for a new lock - if
         * that happens before the list unlink happens, the list would end up
         * being corrupted.
         *
         * The barrier pairs with the LWLockWaitListLock() when enqueuing for
         * another lock.
         */
        pg_write_barrier();
        (*waiter).lwWaiting = LW_WS_NOT_WAITING as uint8;
        PGSemaphoreUnlock((*waiter).sem);
    });
}

/*
 * Add ourselves to the end of the queue.
 *
 * NB: Mode can be LW_WAIT_UNTIL_FREE here!
 */
unsafe fn LWLockQueueSelf(lock: *mut LWLock, mode: LWLockMode) {
    pg_func!(LWLockQueueSelf);

    /*
     * If we don't have a PGPROC structure, there's no way to wait. This
     * should never occur, since MyProc should only be null during shared
     * memory initialization.
     */
    if MyProc.is_null() {
        elog!(PANIC, "cannot wait without a PGPROC structure");
    }

    if (*MyProc).lwWaiting as LWLockWaitState != LW_WS_NOT_WAITING {
        elog!(PANIC, "queueing for lock while waiting on another one");
    }

    LWLockWaitListLock(lock);

    /* setting the flag is protected by the spinlock */
    pg_atomic_fetch_or_u32(&raw mut (*lock).state, LW_FLAG_HAS_WAITERS);

    (*MyProc).lwWaiting = LW_WS_WAITING as uint8;
    (*MyProc).lwWaitMode = mode as uint8;

    /* LW_WAIT_UNTIL_FREE waiters are always at the front of the queue */
    if mode == LW_WAIT_UNTIL_FREE {
        proclist_push_head!(&raw mut (*lock).waiters, MyProcNumber, lwWaitLink);
    } else {
        proclist_push_tail!(&raw mut (*lock).waiters, MyProcNumber, lwWaitLink);
    }

    /* Can release the mutex now */
    LWLockWaitListUnlock(lock);

    #[cfg(LOCK_DEBUG)]
    pg_atomic_fetch_add_u32(&raw mut (*lock).nwaiters, 1);
}

/*
 * Remove ourselves from the waitlist.
 *
 * This is used if we queued ourselves because we thought we needed to sleep
 * but, after further checking, we discovered that we don't actually need to
 * do so.
 */
unsafe fn LWLockDequeueSelf(lock: *mut LWLock) {
    let on_waitlist: bool;

    #[cfg(LWLOCK_STATS)]
    {
        let lwstats: *mut lwlock_stats;

        lwstats = get_lwlock_stats_entry(lock);

        /* a debugging counter, which wraps in C */
        (*lwstats).dequeue_self_count = (*lwstats).dequeue_self_count.wrapping_add(1);
    }

    LWLockWaitListLock(lock);

    /*
     * Remove ourselves from the waitlist, unless we've already been removed.
     * The removal happens with the wait list lock held, so there's no race in
     * this check.
     */
    on_waitlist = (*MyProc).lwWaiting as LWLockWaitState == LW_WS_WAITING;
    if on_waitlist {
        proclist_delete!(&raw mut (*lock).waiters, MyProcNumber, lwWaitLink);
    }

    if proclist_is_empty(&raw const (*lock).waiters)
        && (pg_atomic_read_u32(&raw mut (*lock).state) & LW_FLAG_HAS_WAITERS) != 0
    {
        pg_atomic_fetch_and_u32(&raw mut (*lock).state, !LW_FLAG_HAS_WAITERS);
    }

    /* XXX: combine with fetch_and above? */
    LWLockWaitListUnlock(lock);

    /* clear waiting state again, nice for debugging */
    if on_waitlist {
        (*MyProc).lwWaiting = LW_WS_NOT_WAITING as uint8;
    } else {
        let mut extraWaits: c_int = 0;

        /*
         * Somebody else dequeued us and has or will wake us up. Deal with the
         * superfluous absorption of a wakeup.
         */

        /*
         * Clear LW_FLAG_WAKE_IN_PROGRESS if somebody woke us before we
         * removed ourselves - they'll have set it.
         */
        pg_atomic_fetch_and_u32(&raw mut (*lock).state, !LW_FLAG_WAKE_IN_PROGRESS);

        /*
         * Now wait for the scheduled wakeup, otherwise our ->lwWaiting would
         * get reset at some inconvenient point later. Most of the time this
         * will immediately return.
         */
        loop {
            PGSemaphoreLock((*MyProc).sem);
            if (*MyProc).lwWaiting as LWLockWaitState == LW_WS_NOT_WAITING {
                break;
            }
            /* a count of wakeups, which -fwrapv would wrap */
            extraWaits = extraWaits.wrapping_add(1);
        }

        /*
         * Fix the process wait semaphore's count for any absorbed wakeups.
         */
        /* while (extraWaits-- > 0); extraWaits is not read after the loop */
        while extraWaits > 0 {
            extraWaits -= 1;
            PGSemaphoreUnlock((*MyProc).sem);
        }
    }

    #[cfg(LOCK_DEBUG)]
    {
        /* not waiting anymore */
        let nwaiters: uint32 /* PG_USED_FOR_ASSERTS_ONLY */ =
            pg_atomic_fetch_sub_u32(&raw mut (*lock).nwaiters, 1);

        Assert!(nwaiters < MAX_BACKENDS);
        let _ = nwaiters;
    }
}

/*
 * LWLockAcquire - acquire a lightweight lock in the specified mode
 *
 * If the lock is not available, sleep until it is.  Returns true if the lock
 * was available immediately, false if we had to sleep.
 *
 * Side effect: cancel/die interrupts are held off until lock release.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LWLockAcquire(lock: *mut LWLock, mode: LWLockMode) -> bool {
    /*
     * PERF: the uncontended case without a stack frame.  19.0 runs one body
     * for every case: the check of num_held_lwlocks, HOLD_INTERRUPTS(), a
     * first LWLockAttemptLock(), and on success the entry in held_lwlocks.
     * This does the very same steps in the same order; only when the first
     * attempt says the lock must be waited for does it go on, in
     * LWLockAcquireSlow(), from the step where 19.0's loop goes on (queue
     * ourselves, attempt again, sleep), so the waits, wait events and the
     * order of atomic operations on the lock are 19.0's.  Builds with
     * LWLOCK_STATS or LOCK_DEBUG, which count and log every acquisition,
     * always take the full path.
     */
    #[cfg(not(any(LWLOCK_STATS, LOCK_DEBUG)))]
    {
        Assert!(mode == LW_SHARED || mode == LW_EXCLUSIVE);
        Assert!(!(MyProc.is_null() && IsUnderPostmaster));

        if likely(num_held_lwlocks < MAX_SIMUL_LWLOCKS) {
            HOLD_INTERRUPTS();

            if likely(!LWLockAttemptLock(lock, mode)) {
                let n: c_int = num_held_lwlocks;

                (*held_lwlock(n)).lock = lock;
                (*held_lwlock(n)).mode = mode;
                num_held_lwlocks = n + 1;
                return true;
            }
            return LWLockAcquireSlow(lock, mode, true);
        }
    }
    LWLockAcquireSlow(lock, mode, false)
}

/*
 * The rest of LWLockAcquire(): all of it when attempted is false; when it
 * is true, the caller has done everything up to and including a first
 * LWLockAttemptLock() that failed, and this goes on from there.
 */
#[cold]
#[inline(never)]
unsafe fn LWLockAcquireSlow(lock: *mut LWLock, mode: LWLockMode, attempted: bool) -> bool {
    pg_func!(LWLockAcquire);
    let proc: *mut PGPROC = MyProc;
    let mut result: bool = true;
    let mut extraWaits: c_int = 0;
    let mut first_attempt_done: bool = attempted;
    #[cfg(LWLOCK_STATS)]
    let lwstats: *mut lwlock_stats;

    #[cfg(LWLOCK_STATS)]
    {
        lwstats = get_lwlock_stats_entry(lock);
    }

    Assert!(mode == LW_SHARED || mode == LW_EXCLUSIVE);

    PRINT_LWDEBUG(c"LWLockAcquire".as_ptr(), lock, mode);

    #[cfg(LWLOCK_STATS)]
    {
        /* Count lock acquisition attempts */
        /* (debugging counters, which wrap in C) */
        if mode == LW_EXCLUSIVE {
            (*lwstats).ex_acquire_count = (*lwstats).ex_acquire_count.wrapping_add(1);
        } else {
            (*lwstats).sh_acquire_count = (*lwstats).sh_acquire_count.wrapping_add(1);
        }
    }
    /* LWLOCK_STATS */

    /*
     * We can't wait if we haven't got a PGPROC.  This should only occur
     * during bootstrap or shared memory initialization.  Put an Assert here
     * to catch unsafe coding practices.
     */
    Assert!(!(proc.is_null() && IsUnderPostmaster));

    if !attempted {
        /* Ensure we will have room to remember the lock */
        if num_held_lwlocks >= MAX_SIMUL_LWLOCKS {
            elog!(ERROR, "too many LWLocks taken");
        }

        /*
         * Lock out cancel/die interrupts until we exit the code section
         * protected by the LWLock.  This ensures that interrupts will not
         * interfere with manipulations of data structures in shared memory.
         */
        HOLD_INTERRUPTS();
    }

    /*
     * Loop here to try to acquire lock after each time we are signaled by
     * LWLockRelease.
     *
     * NOTE: it might seem better to have LWLockRelease actually grant us the
     * lock, rather than retrying and possibly having to go back to sleep. But
     * in practice that is no good because it means a process swap for every
     * lock acquisition when two or more processes are contending for the same
     * lock.  Since LWLocks are normally used to protect not-very-long
     * sections of computation, a process needs to be able to acquire and
     * release the same lock many times during a single CPU time slice, even
     * in the presence of contention.  The efficiency of being able to do that
     * outweighs the inefficiency of sometimes wasting a process dispatch
     * cycle because the lock is not free when a released waiter finally gets
     * to run.  See pgsql-hackers archives for 29-Dec-01.
     */
    loop {
        let mut mustwait: bool;

        /*
         * Try to grab the lock the first time, we're not in the waitqueue
         * yet/anymore.  (Already done, and failed, by LWLockAcquire() the
         * first time round when first_attempt_done is set.)
         */
        if !first_attempt_done {
            mustwait = LWLockAttemptLock(lock, mode);

            if !mustwait {
                LOG_LWDEBUG(
                    c"LWLockAcquire".as_ptr(),
                    lock,
                    c"immediately acquired lock".as_ptr(),
                );
                break; /* got the lock */
            }
        }
        first_attempt_done = false;

        /*
         * Ok, at this point we couldn't grab the lock on the first try. We
         * cannot simply queue ourselves to the end of the list and wait to be
         * woken up because by now the lock could long have been released.
         * Instead add us to the queue and try to grab the lock again. If we
         * succeed we need to revert the queuing and be happy, otherwise we
         * recheck the lock. If we still couldn't grab it, we know that the
         * other locker will see our queue entries when releasing since they
         * existed before we checked for the lock.
         */

        /* add to the queue */
        LWLockQueueSelf(lock, mode);

        /* we're now guaranteed to be woken up if necessary */
        mustwait = LWLockAttemptLock(lock, mode);

        /* ok, grabbed the lock the second time round, need to undo queueing */
        if !mustwait {
            LOG_LWDEBUG(
                c"LWLockAcquire".as_ptr(),
                lock,
                c"acquired, undoing queue".as_ptr(),
            );

            LWLockDequeueSelf(lock);
            break;
        }

        /*
         * Wait until awakened.
         *
         * It is possible that we get awakened for a reason other than being
         * signaled by LWLockRelease.  If so, loop back and wait again.  Once
         * we've gotten the LWLock, re-increment the sema by the number of
         * additional signals received.
         */
        LOG_LWDEBUG(c"LWLockAcquire".as_ptr(), lock, c"waiting".as_ptr());

        #[cfg(LWLOCK_STATS)]
        {
            (*lwstats).block_count = (*lwstats).block_count.wrapping_add(1);
        }

        LWLockReportWaitStart(lock);
        /*
         * if (TRACE_POSTGRESQL_LWLOCK_WAIT_START_ENABLED())
         *     TRACE_POSTGRESQL_LWLOCK_WAIT_START(T_NAME(lock), mode);
         */

        loop {
            PGSemaphoreLock((*proc).sem);
            if (*proc).lwWaiting as LWLockWaitState == LW_WS_NOT_WAITING {
                break;
            }
            /* a count of wakeups, which -fwrapv would wrap */
            extraWaits = extraWaits.wrapping_add(1);
        }

        /* Retrying, allow LWLockRelease to release waiters again. */
        pg_atomic_fetch_and_u32(&raw mut (*lock).state, !LW_FLAG_WAKE_IN_PROGRESS);

        #[cfg(LOCK_DEBUG)]
        {
            /* not waiting anymore */
            let nwaiters: uint32 /* PG_USED_FOR_ASSERTS_ONLY */ =
                pg_atomic_fetch_sub_u32(&raw mut (*lock).nwaiters, 1);

            Assert!(nwaiters < MAX_BACKENDS);
            let _ = nwaiters;
        }

        /*
         * if (TRACE_POSTGRESQL_LWLOCK_WAIT_DONE_ENABLED())
         *     TRACE_POSTGRESQL_LWLOCK_WAIT_DONE(T_NAME(lock), mode);
         */
        LWLockReportWaitEnd();

        LOG_LWDEBUG(c"LWLockAcquire".as_ptr(), lock, c"awakened".as_ptr());

        /* Now loop back and try to acquire lock again. */
        result = false;
    }

    /*
     * if (TRACE_POSTGRESQL_LWLOCK_ACQUIRE_ENABLED())
     *     TRACE_POSTGRESQL_LWLOCK_ACQUIRE(T_NAME(lock), mode);
     */

    /* Add lock to list of locks held by this backend */
    /* (below MAX_SIMUL_LWLOCKS, checked above: the increment is bounded) */
    (*held_lwlock(num_held_lwlocks)).lock = lock;
    (*held_lwlock(num_held_lwlocks)).mode = mode;
    num_held_lwlocks += 1;

    /*
     * Fix the process wait semaphore's count for any absorbed wakeups.
     */
    /* while (extraWaits-- > 0); extraWaits is not read after the loop */
    while extraWaits > 0 {
        extraWaits -= 1;
        PGSemaphoreUnlock((*proc).sem);
    }

    result
}

/*
 * LWLockConditionalAcquire - acquire a lightweight lock in the specified mode
 *
 * If the lock is not available, return false with no side-effects.
 *
 * If successful, cancel/die interrupts are held off until lock release.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LWLockConditionalAcquire(lock: *mut LWLock, mode: LWLockMode) -> bool {
    pg_func!(LWLockConditionalAcquire);
    let mustwait: bool;

    Assert!(mode == LW_SHARED || mode == LW_EXCLUSIVE);

    PRINT_LWDEBUG(c"LWLockConditionalAcquire".as_ptr(), lock, mode);

    /* Ensure we will have room to remember the lock */
    if num_held_lwlocks >= MAX_SIMUL_LWLOCKS {
        elog!(ERROR, "too many LWLocks taken");
    }

    /*
     * Lock out cancel/die interrupts until we exit the code section protected
     * by the LWLock.  This ensures that interrupts will not interfere with
     * manipulations of data structures in shared memory.
     */
    HOLD_INTERRUPTS();

    /* Check for the lock */
    mustwait = LWLockAttemptLock(lock, mode);

    if mustwait {
        /* Failed to get lock, so release interrupt holdoff */
        RESUME_INTERRUPTS();

        LOG_LWDEBUG(
            c"LWLockConditionalAcquire".as_ptr(),
            lock,
            c"failed".as_ptr(),
        );
        /*
         * if (TRACE_POSTGRESQL_LWLOCK_CONDACQUIRE_FAIL_ENABLED())
         *     TRACE_POSTGRESQL_LWLOCK_CONDACQUIRE_FAIL(T_NAME(lock), mode);
         */
    } else {
        /* Add lock to list of locks held by this backend */
        /* (below MAX_SIMUL_LWLOCKS, checked above: the increment is bounded) */
        (*held_lwlock(num_held_lwlocks)).lock = lock;
        (*held_lwlock(num_held_lwlocks)).mode = mode;
        num_held_lwlocks += 1;
        /*
         * if (TRACE_POSTGRESQL_LWLOCK_CONDACQUIRE_ENABLED())
         *     TRACE_POSTGRESQL_LWLOCK_CONDACQUIRE(T_NAME(lock), mode);
         */
    }
    !mustwait
}

/*
 * LWLockAcquireOrWait - Acquire lock, or wait until it's free
 *
 * The semantics of this function are a bit funky.  If the lock is currently
 * free, it is acquired in the given mode, and the function returns true.  If
 * the lock isn't immediately free, the function waits until it is released
 * and returns false, but does not acquire the lock.
 *
 * This is currently used for WALWriteLock: when a backend flushes the WAL,
 * holding WALWriteLock, it can flush the commit records of many other
 * backends as a side-effect.  Those other backends need to wait until the
 * flush finishes, but don't need to acquire the lock anymore.  They can just
 * wake up, observe that their records have already been flushed, and return.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LWLockAcquireOrWait(lock: *mut LWLock, mode: LWLockMode) -> bool {
    pg_func!(LWLockAcquireOrWait);
    let proc: *mut PGPROC = MyProc;
    let mut mustwait: bool;
    let mut extraWaits: c_int = 0;
    #[cfg(LWLOCK_STATS)]
    let lwstats: *mut lwlock_stats;

    #[cfg(LWLOCK_STATS)]
    {
        lwstats = get_lwlock_stats_entry(lock);
    }

    Assert!(mode == LW_SHARED || mode == LW_EXCLUSIVE);

    PRINT_LWDEBUG(c"LWLockAcquireOrWait".as_ptr(), lock, mode);

    /* Ensure we will have room to remember the lock */
    if num_held_lwlocks >= MAX_SIMUL_LWLOCKS {
        elog!(ERROR, "too many LWLocks taken");
    }

    /*
     * Lock out cancel/die interrupts until we exit the code section protected
     * by the LWLock.  This ensures that interrupts will not interfere with
     * manipulations of data structures in shared memory.
     */
    HOLD_INTERRUPTS();

    /*
     * NB: We're using nearly the same twice-in-a-row lock acquisition
     * protocol as LWLockAcquire(). Check its comments for details.
     */
    mustwait = LWLockAttemptLock(lock, mode);

    if mustwait {
        LWLockQueueSelf(lock, LW_WAIT_UNTIL_FREE);

        mustwait = LWLockAttemptLock(lock, mode);

        if mustwait {
            /*
             * Wait until awakened.  Like in LWLockAcquire, be prepared for
             * bogus wakeups.
             */
            LOG_LWDEBUG(c"LWLockAcquireOrWait".as_ptr(), lock, c"waiting".as_ptr());

            #[cfg(LWLOCK_STATS)]
            {
                (*lwstats).block_count = (*lwstats).block_count.wrapping_add(1);
            }

            LWLockReportWaitStart(lock);
            /*
             * if (TRACE_POSTGRESQL_LWLOCK_WAIT_START_ENABLED())
             *     TRACE_POSTGRESQL_LWLOCK_WAIT_START(T_NAME(lock), mode);
             */

            loop {
                PGSemaphoreLock((*proc).sem);
                if (*proc).lwWaiting as LWLockWaitState == LW_WS_NOT_WAITING {
                    break;
                }
                /* a count of wakeups, which -fwrapv would wrap */
                extraWaits = extraWaits.wrapping_add(1);
            }

            #[cfg(LOCK_DEBUG)]
            {
                /* not waiting anymore */
                let nwaiters: uint32 /* PG_USED_FOR_ASSERTS_ONLY */ =
                    pg_atomic_fetch_sub_u32(&raw mut (*lock).nwaiters, 1);

                Assert!(nwaiters < MAX_BACKENDS);
                let _ = nwaiters;
            }
            /*
             * if (TRACE_POSTGRESQL_LWLOCK_WAIT_DONE_ENABLED())
             *     TRACE_POSTGRESQL_LWLOCK_WAIT_DONE(T_NAME(lock), mode);
             */
            LWLockReportWaitEnd();

            LOG_LWDEBUG(c"LWLockAcquireOrWait".as_ptr(), lock, c"awakened".as_ptr());
        } else {
            LOG_LWDEBUG(
                c"LWLockAcquireOrWait".as_ptr(),
                lock,
                c"acquired, undoing queue".as_ptr(),
            );

            /*
             * Got lock in the second attempt, undo queueing. We need to treat
             * this as having successfully acquired the lock, otherwise we'd
             * not necessarily wake up people we've prevented from acquiring
             * the lock.
             */
            LWLockDequeueSelf(lock);
        }
    }

    /*
     * Fix the process wait semaphore's count for any absorbed wakeups.
     */
    /* while (extraWaits-- > 0); extraWaits is not read after the loop */
    while extraWaits > 0 {
        extraWaits -= 1;
        PGSemaphoreUnlock((*proc).sem);
    }

    if mustwait {
        /* Failed to get lock, so release interrupt holdoff */
        RESUME_INTERRUPTS();
        LOG_LWDEBUG(c"LWLockAcquireOrWait".as_ptr(), lock, c"failed".as_ptr());
        /*
         * if (TRACE_POSTGRESQL_LWLOCK_ACQUIRE_OR_WAIT_FAIL_ENABLED())
         *     TRACE_POSTGRESQL_LWLOCK_ACQUIRE_OR_WAIT_FAIL(T_NAME(lock), mode);
         */
    } else {
        LOG_LWDEBUG(c"LWLockAcquireOrWait".as_ptr(), lock, c"succeeded".as_ptr());
        /* Add lock to list of locks held by this backend */
        /* (below MAX_SIMUL_LWLOCKS, checked above: the increment is bounded) */
        (*held_lwlock(num_held_lwlocks)).lock = lock;
        (*held_lwlock(num_held_lwlocks)).mode = mode;
        num_held_lwlocks += 1;
        /*
         * if (TRACE_POSTGRESQL_LWLOCK_ACQUIRE_OR_WAIT_ENABLED())
         *     TRACE_POSTGRESQL_LWLOCK_ACQUIRE_OR_WAIT(T_NAME(lock), mode);
         */
    }

    !mustwait
}

/*
 * Does the lwlock in its current state need to wait for the variable value to
 * change?
 *
 * If we don't need to wait, and it's because the value of the variable has
 * changed, store the current value in newval.
 *
 * *result is set to true if the lock was free, and false otherwise.
 */
unsafe fn LWLockConflictsWithVar(
    lock: *mut LWLock,
    valptr: *mut pg_atomic_uint64,
    oldval: uint64,
    newval: *mut uint64,
    result: *mut bool,
) -> bool {
    let mut mustwait: bool;
    let value: uint64;

    /*
     * Test first to see if it the slot is free right now.
     *
     * XXX: the unique caller of this routine, WaitXLogInsertionsToFinish()
     * via LWLockWaitForVar(), uses an implied barrier with a spinlock before
     * this, so we don't need a memory barrier here as far as the current
     * usage is concerned.  But that might not be safe in general.
     */
    mustwait = (pg_atomic_read_u32(&raw mut (*lock).state) & LW_VAL_EXCLUSIVE) != 0;

    if !mustwait {
        *result = true;
        return false;
    }

    *result = false;

    /*
     * Reading this value atomically is safe even on platforms where uint64
     * cannot be read without observing a torn value.
     */
    value = pg_atomic_read_u64(valptr);

    if value != oldval {
        mustwait = false;
        *newval = value;
    } else {
        mustwait = true;
    }

    mustwait
}

/*
 * LWLockWaitForVar - Wait until lock is free, or a variable is updated.
 *
 * If the lock is held and *valptr equals oldval, waits until the lock is
 * either freed, or the lock holder updates *valptr by calling
 * LWLockUpdateVar.  If the lock is free on exit (immediately or after
 * waiting), returns true.  If the lock is still held, but *valptr no longer
 * matches oldval, returns false and sets *newval to the current value in
 * *valptr.
 *
 * Note: this function ignores shared lock holders; if the lock is held
 * in shared mode, returns 'true'.
 *
 * Be aware that LWLockConflictsWithVar() does not include a memory barrier,
 * hence the caller of this function may want to rely on an explicit barrier or
 * an implied barrier via spinlock or LWLock to avoid memory ordering issues.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LWLockWaitForVar(
    lock: *mut LWLock,
    valptr: *mut pg_atomic_uint64,
    oldval: uint64,
    newval: *mut uint64,
) -> bool {
    let proc: *mut PGPROC = MyProc;
    let mut extraWaits: c_int = 0;
    let mut result: bool = false;
    #[cfg(LWLOCK_STATS)]
    let lwstats: *mut lwlock_stats;

    #[cfg(LWLOCK_STATS)]
    {
        lwstats = get_lwlock_stats_entry(lock);
    }

    PRINT_LWDEBUG(c"LWLockWaitForVar".as_ptr(), lock, LW_WAIT_UNTIL_FREE);

    /*
     * Lock out cancel/die interrupts while we sleep on the lock.  There is no
     * cleanup mechanism to remove us from the wait queue if we got
     * interrupted.
     */
    HOLD_INTERRUPTS();

    /*
     * Loop here to check the lock's status after each time we are signaled.
     */
    loop {
        let mut mustwait: bool;

        mustwait = LWLockConflictsWithVar(lock, valptr, oldval, newval, &raw mut result);

        if !mustwait {
            break; /* the lock was free or value didn't match */
        }

        /*
         * Add myself to wait queue. Note that this is racy, somebody else
         * could wakeup before we're finished queuing. NB: We're using nearly
         * the same twice-in-a-row lock acquisition protocol as
         * LWLockAcquire(). Check its comments for details. The only
         * difference is that we also have to check the variable's values when
         * checking the state of the lock.
         */
        LWLockQueueSelf(lock, LW_WAIT_UNTIL_FREE);

        /*
         * Clear LW_FLAG_WAKE_IN_PROGRESS flag, to make sure we get woken up
         * as soon as the lock is released.
         */
        pg_atomic_fetch_and_u32(&raw mut (*lock).state, !LW_FLAG_WAKE_IN_PROGRESS);

        /*
         * We're now guaranteed to be woken up if necessary. Recheck the lock
         * and variables state.
         */
        mustwait = LWLockConflictsWithVar(lock, valptr, oldval, newval, &raw mut result);

        /* Ok, no conflict after we queued ourselves. Undo queueing. */
        if !mustwait {
            LOG_LWDEBUG(
                c"LWLockWaitForVar".as_ptr(),
                lock,
                c"free, undoing queue".as_ptr(),
            );

            LWLockDequeueSelf(lock);
            break;
        }

        /*
         * Wait until awakened.
         *
         * It is possible that we get awakened for a reason other than being
         * signaled by LWLockRelease.  If so, loop back and wait again.  Once
         * we've gotten the LWLock, re-increment the sema by the number of
         * additional signals received.
         */
        LOG_LWDEBUG(c"LWLockWaitForVar".as_ptr(), lock, c"waiting".as_ptr());

        #[cfg(LWLOCK_STATS)]
        {
            (*lwstats).block_count = (*lwstats).block_count.wrapping_add(1);
        }

        LWLockReportWaitStart(lock);
        /*
         * if (TRACE_POSTGRESQL_LWLOCK_WAIT_START_ENABLED())
         *     TRACE_POSTGRESQL_LWLOCK_WAIT_START(T_NAME(lock), LW_EXCLUSIVE);
         */

        loop {
            PGSemaphoreLock((*proc).sem);
            if (*proc).lwWaiting as LWLockWaitState == LW_WS_NOT_WAITING {
                break;
            }
            /* a count of wakeups, which -fwrapv would wrap */
            extraWaits = extraWaits.wrapping_add(1);
        }

        #[cfg(LOCK_DEBUG)]
        {
            /* not waiting anymore */
            let nwaiters: uint32 /* PG_USED_FOR_ASSERTS_ONLY */ =
                pg_atomic_fetch_sub_u32(&raw mut (*lock).nwaiters, 1);

            Assert!(nwaiters < MAX_BACKENDS);
            let _ = nwaiters;
        }

        /*
         * if (TRACE_POSTGRESQL_LWLOCK_WAIT_DONE_ENABLED())
         *     TRACE_POSTGRESQL_LWLOCK_WAIT_DONE(T_NAME(lock), LW_EXCLUSIVE);
         */
        LWLockReportWaitEnd();

        LOG_LWDEBUG(c"LWLockWaitForVar".as_ptr(), lock, c"awakened".as_ptr());

        /* Now loop back and check the status of the lock again. */
    }

    /*
     * Fix the process wait semaphore's count for any absorbed wakeups.
     */
    /* while (extraWaits-- > 0); extraWaits is not read after the loop */
    while extraWaits > 0 {
        extraWaits -= 1;
        PGSemaphoreUnlock((*proc).sem);
    }

    /*
     * Now okay to allow cancel/die interrupts.
     */
    RESUME_INTERRUPTS();

    result
}

/*
 * LWLockUpdateVar - Update a variable and wake up waiters atomically
 *
 * Sets *valptr to 'val', and wakes up all processes waiting for us with
 * LWLockWaitForVar().  It first sets the value atomically and then wakes up
 * waiting processes so that any process calling LWLockWaitForVar() on the same
 * lock is guaranteed to see the new value, and act accordingly.
 *
 * The caller must be holding the lock in exclusive mode.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LWLockUpdateVar(
    lock: *mut LWLock,
    valptr: *mut pg_atomic_uint64,
    val: uint64,
) {
    let mut wakeup: MaybeUninit<proclist_head> = MaybeUninit::uninit();
    let mut iter: proclist_mutable_iter = proclist_mutable_iter { cur: 0, next: 0 };

    PRINT_LWDEBUG(c"LWLockUpdateVar".as_ptr(), lock, LW_EXCLUSIVE);

    /*
     * Note that pg_atomic_exchange_u64 is a full barrier, so we're guaranteed
     * that the variable is updated before waking up waiters.
     */
    pg_atomic_exchange_u64(valptr, val);

    proclist_init(wakeup.as_mut_ptr());

    LWLockWaitListLock(lock);

    Assert!((pg_atomic_read_u32(&raw mut (*lock).state) & LW_VAL_EXCLUSIVE) != 0);

    /*
     * See if there are any LW_WAIT_UNTIL_FREE waiters that need to be woken
     * up. They are always in the front of the queue.
     */
    proclist_foreach_modify!(iter, &raw mut (*lock).waiters, lwWaitLink, {
        let waiter: *mut PGPROC = GetPGProcByNumber(iter.cur);

        if (*waiter).lwWaitMode as LWLockMode != LW_WAIT_UNTIL_FREE {
            break;
        }

        proclist_delete!(&raw mut (*lock).waiters, iter.cur, lwWaitLink);
        proclist_push_tail!(wakeup.as_mut_ptr(), iter.cur, lwWaitLink);

        /* see LWLockWakeup() */
        Assert!((*waiter).lwWaiting as LWLockWaitState == LW_WS_WAITING);
        (*waiter).lwWaiting = LW_WS_PENDING_WAKEUP as uint8;
    });

    /* We are done updating shared state of the lock itself. */
    LWLockWaitListUnlock(lock);

    /*
     * Awaken any waiters I removed from the queue.
     */
    proclist_foreach_modify!(iter, wakeup.as_mut_ptr(), lwWaitLink, {
        let waiter: *mut PGPROC = GetPGProcByNumber(iter.cur);

        proclist_delete!(wakeup.as_mut_ptr(), iter.cur, lwWaitLink);
        /* check comment in LWLockWakeup() about this barrier */
        pg_write_barrier();
        (*waiter).lwWaiting = LW_WS_NOT_WAITING as uint8;
        PGSemaphoreUnlock((*waiter).sem);
    });
}

/*
 * LWLockRelease - release a previously acquired lock
 *
 * NB: This will leave lock->owner pointing to the current backend (if
 * LOCK_DEBUG is set). This is somewhat intentional, as it makes it easier to
 * debug cases of missing wakeups during lock release.
 */
/* check_waiters is set in an if/else, as in the C */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LWLockRelease(lock: *mut LWLock) {
    /*
     * PERF: the release of the most recently acquired lock without a stack
     * frame.  19.0 searches held_lwlocks backwards from the last entry, which
     * is the one found here, so nothing is moved down; the rest is 19.0's:
     * the same atomic subtraction, the same test for waiters to wake (done
     * by LWLockWakeup(), out of line), then RESUME_INTERRUPTS().  Any other
     * position, and builds with LOCK_DEBUG, take the full path.
     */
    #[cfg(not(LOCK_DEBUG))]
    {
        let n: c_int = num_held_lwlocks - 1;

        if likely(n >= 0 && (*held_lwlock(n)).lock == lock) {
            let mode: LWLockMode = (*held_lwlock(n)).mode;
            let oldstate: uint32;

            num_held_lwlocks = n;

            /* (the unsigned LW_VAL_EXCLUSIVE is converted to the int32 parameter) */
            if mode == LW_EXCLUSIVE {
                oldstate =
                    pg_atomic_sub_fetch_u32(&raw mut (*lock).state, LW_VAL_EXCLUSIVE as int32);
            } else {
                oldstate = pg_atomic_sub_fetch_u32(&raw mut (*lock).state, LW_VAL_SHARED);
            }

            /* nobody else can have that kind of lock */
            Assert!((oldstate & LW_VAL_EXCLUSIVE) == 0);

            if unlikely(
                (oldstate & LW_FLAG_HAS_WAITERS) != 0
                    && (oldstate & LW_FLAG_WAKE_IN_PROGRESS) == 0
                    && (oldstate & LW_LOCK_MASK) == 0,
            ) {
                LWLockWakeup(lock);
            }

            RESUME_INTERRUPTS();
            return;
        }
    }
    LWLockReleaseSlow(lock);
}

/* LWLockRelease() of a lock that is not the most recently acquired one */
#[allow(clippy::needless_bool_assign)]
#[cold]
#[inline(never)]
unsafe fn LWLockReleaseSlow(lock: *mut LWLock) {
    pg_func!(LWLockRelease);
    let mode: LWLockMode;
    let oldstate: uint32;
    let check_waiters: bool;
    let mut i: c_int;

    /*
     * Remove lock from list of locks held.  Usually, but not always, it will
     * be the latest-acquired lock; so search array backwards.
     */
    /* for (i = num_held_lwlocks; --i >= 0;) */
    i = num_held_lwlocks;
    loop {
        i -= 1;
        if !(i >= 0) {
            break;
        }
        if lock == (*held_lwlock(i)).lock {
            break;
        }
    }

    if i < 0 {
        elog!(ERROR, "lock %s is not held", T_NAME(lock));
    }

    mode = (*held_lwlock(i)).mode;

    num_held_lwlocks -= 1;
    while i < num_held_lwlocks {
        *held_lwlock(i) = *held_lwlock(i + 1);
        i += 1;
    }

    PRINT_LWDEBUG(c"LWLockRelease".as_ptr(), lock, mode);

    /*
     * Release my hold on lock, after that it can immediately be acquired by
     * others, even if we still have to wakeup other waiters.
     */
    /* (the unsigned LW_VAL_EXCLUSIVE is converted to the int32 parameter) */
    if mode == LW_EXCLUSIVE {
        oldstate = pg_atomic_sub_fetch_u32(&raw mut (*lock).state, LW_VAL_EXCLUSIVE as int32);
    } else {
        oldstate = pg_atomic_sub_fetch_u32(&raw mut (*lock).state, LW_VAL_SHARED);
    }

    /* nobody else can have that kind of lock */
    Assert!((oldstate & LW_VAL_EXCLUSIVE) == 0);

    /*
     * if (TRACE_POSTGRESQL_LWLOCK_RELEASE_ENABLED())
     *     TRACE_POSTGRESQL_LWLOCK_RELEASE(T_NAME(lock));
     */

    /*
     * Check if we're still waiting for backends to get scheduled, if so,
     * don't wake them up again.
     */
    if (oldstate & LW_FLAG_HAS_WAITERS) != 0
        && (oldstate & LW_FLAG_WAKE_IN_PROGRESS) == 0
        && (oldstate & LW_LOCK_MASK) == 0
    {
        check_waiters = true;
    } else {
        check_waiters = false;
    }

    /*
     * As waking up waiters requires the spinlock to be acquired, only do so
     * if necessary.
     */
    if check_waiters {
        /* XXX: remove before commit? */
        LOG_LWDEBUG(
            c"LWLockRelease".as_ptr(),
            lock,
            c"releasing waiters".as_ptr(),
        );
        LWLockWakeup(lock);
    }

    /*
     * Now okay to allow cancel/die interrupts.
     */
    RESUME_INTERRUPTS();
}

/*
 * LWLockReleaseClearVar - release a previously acquired lock, reset variable
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LWLockReleaseClearVar(
    lock: *mut LWLock,
    valptr: *mut pg_atomic_uint64,
    val: uint64,
) {
    /*
     * Note that pg_atomic_exchange_u64 is a full barrier, so we're guaranteed
     * that the variable is updated before releasing the lock.
     */
    pg_atomic_exchange_u64(valptr, val);

    LWLockRelease(lock);
}

/*
 * LWLockReleaseAll - release all currently-held locks
 *
 * Used to clean up after ereport(ERROR). An important difference between this
 * function and retail LWLockRelease calls is that InterruptHoldoffCount is
 * unchanged by this operation.  This is necessary since InterruptHoldoffCount
 * has been set to an appropriate level earlier in error recovery. We could
 * decrement it below zero if we allow it to drop for each released lock!
 *
 * Note that this function must be safe to call even before the LWLock
 * subsystem has been initialized (e.g., during early startup failures).
 * In that case, num_held_lwlocks will be 0 and we do nothing.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LWLockReleaseAll() {
    while num_held_lwlocks > 0 {
        HOLD_INTERRUPTS(); /* match the upcoming RESUME_INTERRUPTS */

        LWLockRelease((*held_lwlock(num_held_lwlocks - 1)).lock);
    }

    Assert!(num_held_lwlocks == 0);
}

/*
 * LWLockHeldByMe - test whether my process holds a lock in any mode
 *
 * This is meant as debug support only.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LWLockHeldByMe(lock: *mut LWLock) -> bool {
    let mut i: c_int;

    i = 0;
    while i < num_held_lwlocks {
        if (*held_lwlock(i)).lock == lock {
            return true;
        }
        i += 1;
    }
    false
}

/*
 * LWLockAnyHeldByMe - test whether my process holds any of an array of locks
 *
 * This is meant as debug support only.
 */
/* the C's `% stride == 0`, kept as it stands */
#[allow(clippy::manual_is_multiple_of)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LWLockAnyHeldByMe(
    lock: *mut LWLock,
    nlocks: c_int,
    stride: usize,
) -> bool {
    let mut held_lock_addr: *mut c_char;
    let begin: *mut c_char;
    let end: *mut c_char;
    let mut i: c_int;

    begin = lock as *mut c_char;
    /* nlocks * stride is computed in size_t, the int converted */
    end = begin.wrapping_add((nlocks as usize).wrapping_mul(stride));
    i = 0;
    while i < num_held_lwlocks {
        held_lock_addr = (*held_lwlock(i)).lock as *mut c_char;
        /*
         * The ptrdiff_t is converted to size_t for the %; it is not negative
         * here.  stride cannot be 0 here: end would equal begin, and the
         * range test above would have failed.
         */
        if held_lock_addr >= begin
            && held_lock_addr < end
            && (held_lock_addr.offset_from(begin) as usize) % stride == 0
        {
            return true;
        }
        i += 1;
    }
    false
}

/*
 * LWLockHeldByMeInMode - test whether my process holds a lock in given mode
 *
 * This is meant as debug support only.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LWLockHeldByMeInMode(lock: *mut LWLock, mode: LWLockMode) -> bool {
    let mut i: c_int;

    i = 0;
    while i < num_held_lwlocks {
        if (*held_lwlock(i)).lock == lock && (*held_lwlock(i)).mode == mode {
            return true;
        }
        i += 1;
    }
    false
}
