/*-------------------------------------------------------------------------
 *
 * lock.rs
 *	  POSTGRES primary lock mechanism
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/storage/lmgr/lock.rs
 *
 * NOTES
 *	  A lock table is a shared memory hash table.  When
 *	  a process tries to acquire a lock of a type that conflicts
 *	  with existing locks, it is put to sleep using the routines
 *	  in storage/lmgr/proc.c.
 *
 *	  For the most part, this code should be invoked via lmgr.c
 *	  or another lock-management module, not directly.
 *
 *	Interface:
 *
 *	LockManagerShmemInit(), GetLocksMethodTable(), GetLockTagsMethodTable(),
 *	LockAcquire(), LockRelease(), LockReleaseAll(),
 *	LockCheckConflicts(), GrantLock()
 *
 * Ported from lock.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * Notes on the port.
 *
 * Indexing.  The C indexes LockMethods[], the conflict table, the lock mode
 * names, the LOCK's requested[] and granted[] arrays, the PGPROC's
 * fpLockBits[] and fpRelId[] arrays, FastPathLocalUseCounts[] and the
 * strong-lock counts without a bounds check; so does the port, through raw
 * pointers (lock_method(), elem(), fp_local_use_count() and
 * strong_lock_count() below, and .add()/.offset() on the PGPROC's arrays).
 *
 * Volatile.  FastPathStrongRelationLocks is a pointer to volatile in the C:
 * every read and write of a count[] element is a read_volatile or a
 * write_volatile, inside and outside the spinlock; the spinlock itself goes
 * through the SpinLock twins, which take its address.
 *
 * Counts.  The lock and proclock counts (nRequested, requested[], nGranted,
 * granted[]), the LOCALLOCK's nLocks and its owners' nLocks, the strong-lock
 * counts and the fast-path use counts are values in shared or long-lived
 * memory; their increments and decrements wrap, as the C's int arithmetic
 * does under -fwrapv.
 *
 * LOCK_DEBUG is a developer-only option no supported build defines; its
 * code is under cfg(LOCK_DEBUG).  The LOCK_PRINT and PROCLOCK_PRINT macros
 * expand to nothing without it, as the C's ((void) 0) does: their arguments
 * are not evaluated.  CHECK_DEADLOCK_RISK likewise.
 *
 * The TRACE_POSTGRESQL_LOCK_WAIT_* probes expand to nothing unless Postgres
 * is built with dtrace, which no supported build of this tree is; they stay
 * as comments.
 */

use core::ffi::*;
use core::mem::{offset_of, size_of, zeroed};
use core::ptr::{null, null_mut, read_volatile, write_volatile};

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(InitLockManagerAccess());
pg_check_decl!(GetLocksMethodTable(_));
pg_check_decl!(GetLockTagsMethodTable(_));
pg_check_decl!(LockTagHashCode(_));
pg_check_decl!(DoLockModesConflict(_, _));
pg_check_decl!(LockHeldByMe(_, _, _));
pg_check_decl!(GetAnyGrantedHeavyweightLock(_));
#[cfg(USE_ASSERT_CHECKING)]
pg_check_decl!(GetLockMethodLocalHash());
pg_check_decl!(LockHasWaiters(_, _, _));
pg_check_decl!(LockAcquire(_, _, _, _));
pg_check_decl!(LockAcquireExtended(_, _, _, _, _, _, _));
pg_check_decl!(LockCheckConflicts(_, _, _, _));
pg_check_decl!(GrantLock(_, _, _));
pg_check_decl!(AbortStrongLockAcquire());
pg_check_decl!(GrantAwaitedLock());
pg_check_decl!(GetAwaitedLock());
pg_check_decl!(ResetAwaitedLock());
pg_check_decl!(MarkLockClear(_));
pg_check_decl!(RemoveFromWaitQueue(_, _));
pg_check_decl!(LockRelease(_, _, _));
pg_check_decl!(LockReleaseAll(_, _));
pg_check_decl!(LockReleaseSession(_));
pg_check_decl!(LockReleaseCurrentOwner(_, _));
pg_check_decl!(LockReassignCurrentOwner(_, _));
pg_check_decl!(GetLockConflicts(_, _, _));
pg_check_decl!(AtPrepare_Locks());
pg_check_decl!(PostPrepare_Locks(_));
pg_check_decl!(GetLockStatusData());
pg_check_decl!(GetBlockerStatusData(_));
pg_check_decl!(GetRunningTransactionLocks(_));
pg_check_decl!(GetLockmodeName(_, _));
pg_check_decl!(lock_twophase_recover(_, _, _, _));
pg_check_decl!(lock_twophase_standby_recover(_, _, _, _));
pg_check_decl!(lock_twophase_postcommit(_, _, _, _));
pg_check_decl!(lock_twophase_postabort(_, _, _, _));
pg_check_decl!(VirtualXactLockTableInsert(_));
pg_check_decl!(VirtualXactLockTableCleanup());
pg_check_decl!(VirtualXactLock(_, _));
pg_check_decl!(LockWaiterCount(_));

/* GUC variables */
#[unsafe(no_mangle)]
pub static mut max_locks_per_xact: c_int = 0; /* used to set the lock table size */
#[unsafe(no_mangle)]
pub static mut log_lock_failures: bool = false;

/* the exported variables have the types storage/lock.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const c_int; 2] = [
            &raw const pg_sys::max_locks_per_xact,
            &raw const max_locks_per_xact,
        ];
        let _: [*const bool; 2] = [
            &raw const pg_sys::log_lock_failures,
            &raw const log_lock_failures,
        ];
        let _: [*const c_int; 2] = [
            &raw const pg_sys::FastPathLockGroupsPerBackend,
            &raw const FastPathLockGroupsPerBackend,
        ];
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::LockManagerShmemCallbacks,
            &raw const LockManagerShmemCallbacks,
        ];
    }
};

/*
 * #define NLOCKENTS() \
 *	mul_size(max_locks_per_xact, add_size(MaxBackends, max_prepared_xacts))
 *
 * The int operands are converted to Size, the type of the functions'
 * parameters.
 */
#[inline(always)]
unsafe fn NLOCKENTS() -> Size {
    mul_size(
        max_locks_per_xact as Size,
        add_size(MaxBackends as Size, max_prepared_xacts as Size),
    )
}

/*
 * Data structures defining the semantics of the standard lock methods.
 *
 * The conflict table defines the semantics of the various lock modes.
 */
static LockConflicts: [LOCKMASK; 9] = [
    0,
    /* AccessShareLock */
    LOCKBIT_ON(AccessExclusiveLock),
    /* RowShareLock */
    LOCKBIT_ON(ExclusiveLock) | LOCKBIT_ON(AccessExclusiveLock),
    /* RowExclusiveLock */
    LOCKBIT_ON(ShareLock)
        | LOCKBIT_ON(ShareRowExclusiveLock)
        | LOCKBIT_ON(ExclusiveLock)
        | LOCKBIT_ON(AccessExclusiveLock),
    /* ShareUpdateExclusiveLock */
    LOCKBIT_ON(ShareUpdateExclusiveLock)
        | LOCKBIT_ON(ShareLock)
        | LOCKBIT_ON(ShareRowExclusiveLock)
        | LOCKBIT_ON(ExclusiveLock)
        | LOCKBIT_ON(AccessExclusiveLock),
    /* ShareLock */
    LOCKBIT_ON(RowExclusiveLock)
        | LOCKBIT_ON(ShareUpdateExclusiveLock)
        | LOCKBIT_ON(ShareRowExclusiveLock)
        | LOCKBIT_ON(ExclusiveLock)
        | LOCKBIT_ON(AccessExclusiveLock),
    /* ShareRowExclusiveLock */
    LOCKBIT_ON(RowExclusiveLock)
        | LOCKBIT_ON(ShareUpdateExclusiveLock)
        | LOCKBIT_ON(ShareLock)
        | LOCKBIT_ON(ShareRowExclusiveLock)
        | LOCKBIT_ON(ExclusiveLock)
        | LOCKBIT_ON(AccessExclusiveLock),
    /* ExclusiveLock */
    LOCKBIT_ON(RowShareLock)
        | LOCKBIT_ON(RowExclusiveLock)
        | LOCKBIT_ON(ShareUpdateExclusiveLock)
        | LOCKBIT_ON(ShareLock)
        | LOCKBIT_ON(ShareRowExclusiveLock)
        | LOCKBIT_ON(ExclusiveLock)
        | LOCKBIT_ON(AccessExclusiveLock),
    /* AccessExclusiveLock */
    LOCKBIT_ON(AccessShareLock)
        | LOCKBIT_ON(RowShareLock)
        | LOCKBIT_ON(RowExclusiveLock)
        | LOCKBIT_ON(ShareUpdateExclusiveLock)
        | LOCKBIT_ON(ShareLock)
        | LOCKBIT_ON(ShareRowExclusiveLock)
        | LOCKBIT_ON(ExclusiveLock)
        | LOCKBIT_ON(AccessExclusiveLock),
];

/*
 * The C's tables are static const objects holding pointers.  A Rust static
 * must be Sync, which neither an array of raw pointers nor a struct holding
 * them is; nothing ever writes to them.  The wrappers are transparent, so
 * the objects have the C's layout.
 */
#[repr(transparent)]
struct ConstNames([*const c_char; 9]);
unsafe impl Sync for ConstNames {}

#[repr(transparent)]
struct ConstLockMethodData(LockMethodData);
unsafe impl Sync for ConstLockMethodData {}

#[repr(transparent)]
struct ConstLockMethods([LockMethod; 3]);
unsafe impl Sync for ConstLockMethods {}

/* Names of lock modes, for debug printouts */
static lock_mode_names: ConstNames = ConstNames([
    c"INVALID".as_ptr(),
    c"AccessShareLock".as_ptr(),
    c"RowShareLock".as_ptr(),
    c"RowExclusiveLock".as_ptr(),
    c"ShareUpdateExclusiveLock".as_ptr(),
    c"ShareLock".as_ptr(),
    c"ShareRowExclusiveLock".as_ptr(),
    c"ExclusiveLock".as_ptr(),
    c"AccessExclusiveLock".as_ptr(),
]);

#[cfg(not(LOCK_DEBUG))]
static mut Dummy_trace: bool = false;

static default_lockmethod: ConstLockMethodData = ConstLockMethodData(LockMethodData {
    numLockModes: MaxLockMode,
    conflictTab: LockConflicts.as_ptr(),
    lockModeNames: lock_mode_names.0.as_ptr(),
    #[cfg(LOCK_DEBUG)]
    trace_flag: &raw const Trace_locks,
    #[cfg(not(LOCK_DEBUG))]
    trace_flag: &raw const Dummy_trace,
});

static user_lockmethod: ConstLockMethodData = ConstLockMethodData(LockMethodData {
    numLockModes: MaxLockMode,
    conflictTab: LockConflicts.as_ptr(),
    lockModeNames: lock_mode_names.0.as_ptr(),
    #[cfg(LOCK_DEBUG)]
    trace_flag: &raw const Trace_userlocks,
    #[cfg(not(LOCK_DEBUG))]
    trace_flag: &raw const Dummy_trace,
});

/*
 * map from lock method id to the lock table data structures
 */
static LockMethods: ConstLockMethods = ConstLockMethods([
    null(),
    &raw const default_lockmethod.0,
    &raw const user_lockmethod.0,
]);

/* the entries above are in the order of the lock methods' numbers */
const _: () = assert!(DEFAULT_LOCKMETHOD == 1 && USER_LOCKMETHOD == 2);

/* lengthof(LockMethods), a size_t */
const LockMethods_length: usize = 3;

/* LockMethods[lockmethodid], indexed without a bounds check, as in the C */
#[inline(always)]
unsafe fn lock_method(lockmethodid: usize) -> LockMethod {
    *LockMethods.0.as_ptr().add(lockmethodid)
}

/*
 * &a[i] for an int array reached through a raw pointer (lock->requested[],
 * lock->granted[], a local array), without a bounds check, as the C indexes.
 */
#[inline(always)]
unsafe fn elem<const N: usize>(a: *mut [c_int; N], i: isize) -> *mut c_int {
    a.cast::<c_int>().offset(i)
}

/* Record that's written to 2PC state file when a lock is persisted */
#[repr(C)]
#[derive(Copy, Clone)]
struct TwoPhaseLockRecord {
    locktag: LOCKTAG,
    lockmode: LOCKMODE,
}

/* the layout of the C's struct (checked against the C with sizeof/offsetof) */
const _: () = assert!(size_of::<TwoPhaseLockRecord>() == 20);
const _: () = assert!(offset_of!(TwoPhaseLockRecord, locktag) == 0);
const _: () = assert!(offset_of!(TwoPhaseLockRecord, lockmode) == 16);

/*
 * Count of the number of fast path lock slots we believe to be used.  This
 * might be higher than the real number if another backend has transferred
 * our locks to the primary lock table, but it can never be lower than the
 * real value, since only we can acquire locks on our own behalf.
 *
 * XXX Allocate a static array of the maximum size. We could use a pointer
 * and then allocate just the right size to save a couple kB, but then we
 * would have to initialize that, while for the static array that happens
 * automatically. Doesn't seem worth the extra complexity.
 */
static mut FastPathLocalUseCounts: [c_int; FP_LOCK_GROUPS_PER_BACKEND_MAX as usize] =
    [0; FP_LOCK_GROUPS_PER_BACKEND_MAX as usize];

/* &FastPathLocalUseCounts[group], without a bounds check, as in the C */
#[inline(always)]
unsafe fn fp_local_use_count(group: usize) -> *mut c_int {
    (&raw mut FastPathLocalUseCounts).cast::<c_int>().add(group)
}

/*
 * Flag to indicate if the relation extension lock is held by this backend.
 * This flag is used to ensure that while holding the relation extension lock
 * we don't try to acquire a heavyweight lock on any other object.  This
 * restriction implies that the relation extension lock won't ever participate
 * in the deadlock cycle because we can never wait for any other heavyweight
 * lock after acquiring this lock.
 *
 * Such a restriction is okay for relation extension locks as unlike other
 * heavyweight locks these are not held till the transaction end.  These are
 * taken for a short duration to extend a particular relation and then
 * released.
 */
#[allow(unused)] /* PG_USED_FOR_ASSERTS_ONLY */
static mut IsRelationExtensionLockHeld: bool = false;

/*
 * Number of fast-path locks per backend - size of the arrays in PGPROC.
 * This is set only once during start, before initializing shared memory,
 * and remains constant after that.
 *
 * We set the limit based on max_locks_per_transaction GUC, because that's
 * the best information about expected number of locks per backend we have.
 * See InitializeFastPathLocks() for details.
 */
#[unsafe(no_mangle)]
pub static mut FastPathLockGroupsPerBackend: c_int = 0;

/*
 * Macros to calculate the fast-path group and index for a relation.
 *
 * The formula is a simple hash function, designed to spread the OIDs a bit,
 * so that even contiguous values end up in different groups. In most cases
 * there will be gaps anyway, but the multiplication should help a bit.
 *
 * The selected constant (49157) is a prime not too close to 2^k, and it's
 * small enough to not cause overflows (in 64-bit).
 *
 * We can assume that FastPathLockGroupsPerBackend is a power-of-two per
 * InitializeFastPathLocks().
 */
/*
 * #define FAST_PATH_REL_GROUP(rel) \
 *	(((uint64) (rel) * 49157) & (FastPathLockGroupsPerBackend - 1))
 *
 * A uint64: the int (FastPathLockGroupsPerBackend - 1) is converted to
 * uint64.  Every caller passes an Oid.  The product is below 2^48.
 */
#[inline(always)]
unsafe fn FAST_PATH_REL_GROUP(rel: Oid) -> uint64 {
    ((rel as uint64) * 49157) & (FastPathLockGroupsPerBackend.wrapping_sub(1) as uint64)
}

/*
 * Given the group/slot indexes, calculate the slot index in the whole array
 * of fast-path lock slots.
 */
/*
 * #define FAST_PATH_SLOT(group, index) \
 *	(AssertMacro((uint32) (group) < FastPathLockGroupsPerBackend), \
 *	 AssertMacro((uint32) (index) < FP_LOCK_SLOTS_PER_GROUP), \
 *	 ((group) * FP_LOCK_SLOTS_PER_GROUP + (index)))
 *
 * Every caller passes a uint32 group; the index is a uint32 or an int below
 * FP_LOCK_SLOTS_PER_GROUP, converted to uint32 by the C's addition.  The
 * result is a uint32, below FastPathLockSlotsPerBackend().
 */
#[inline(always)]
unsafe fn FAST_PATH_SLOT(group: uint32, index: uint32) -> uint32 {
    Assert!(group < FastPathLockGroupsPerBackend as uint32);
    Assert!(index < FP_LOCK_SLOTS_PER_GROUP as uint32);
    group * FP_LOCK_SLOTS_PER_GROUP as uint32 + index
}

/*
 * Given a slot index (into the whole per-backend array), calculated using
 * the FAST_PATH_SLOT macro, split it into group and index (in the group).
 */
/*
 * #define FAST_PATH_GROUP(index)	\
 *	(AssertMacro((uint32) (index) < FastPathLockSlotsPerBackend()), \
 *	 ((index) / FP_LOCK_SLOTS_PER_GROUP))
 */
#[inline(always)]
unsafe fn FAST_PATH_GROUP(index: uint32) -> uint32 {
    Assert!(index < FastPathLockSlotsPerBackend() as uint32);
    index / FP_LOCK_SLOTS_PER_GROUP as uint32
}

/*
 * #define FAST_PATH_INDEX(index)	\
 *	(AssertMacro((uint32) (index) < FastPathLockSlotsPerBackend()), \
 *	 ((index) % FP_LOCK_SLOTS_PER_GROUP))
 */
#[inline(always)]
unsafe fn FAST_PATH_INDEX(index: uint32) -> uint32 {
    Assert!(index < FastPathLockSlotsPerBackend() as uint32);
    index % FP_LOCK_SLOTS_PER_GROUP as uint32
}

/* Macros for manipulating proc->fpLockBits */
const FAST_PATH_BITS_PER_SLOT: c_int = 3;
const FAST_PATH_LOCKNUMBER_OFFSET: c_int = 1;
/* #define FAST_PATH_MASK ((1 << FAST_PATH_BITS_PER_SLOT) - 1), an int */
const FAST_PATH_MASK: c_int = (1 << FAST_PATH_BITS_PER_SLOT) - 1;

/*
 * #define FAST_PATH_BITS(proc, n)			(proc)->fpLockBits[FAST_PATH_GROUP(n)]
 *
 * Used as an lvalue: the twin returns the element's address.
 */
#[inline(always)]
unsafe fn FAST_PATH_BITS(proc: *mut PGPROC, n: uint32) -> *mut uint64 {
    (*proc).fpLockBits.add(FAST_PATH_GROUP(n) as usize)
}

/*
 * #define FAST_PATH_GET_BITS(proc, n) \
 *	((FAST_PATH_BITS(proc, n) >> (FAST_PATH_BITS_PER_SLOT * FAST_PATH_INDEX(n))) & FAST_PATH_MASK)
 *
 * A uint64: the shift count (int times uint32) is a uint32 below 48, and
 * the int mask is converted to uint64.
 */
#[inline(always)]
unsafe fn FAST_PATH_GET_BITS(proc: *mut PGPROC, n: uint32) -> uint64 {
    (*FAST_PATH_BITS(proc, n) >> (FAST_PATH_BITS_PER_SLOT as uint32 * FAST_PATH_INDEX(n)))
        & FAST_PATH_MASK as uint64
}

/*
 * The lock mode argument of FAST_PATH_BIT_POSITION() is a LOCKMODE (an int)
 * at most call sites and a uint32 in FastPathTransferRelationLocks(); the
 * macro's assertions compare it in its own type, and its arithmetic gives
 * the same uint32 either way.
 */
trait FastPathLockNumber: Copy {
    /* (l) >= FAST_PATH_LOCKNUMBER_OFFSET */
    fn ge_offset(self) -> bool;
    /* (l) < FAST_PATH_BITS_PER_SLOT+FAST_PATH_LOCKNUMBER_OFFSET */
    fn lt_limit(self) -> bool;
    /* (l) - FAST_PATH_LOCKNUMBER_OFFSET, converted to uint32 for the addition */
    fn minus_offset(self) -> uint32;
}

impl FastPathLockNumber for c_int {
    #[inline(always)]
    fn ge_offset(self) -> bool {
        self >= FAST_PATH_LOCKNUMBER_OFFSET
    }
    #[inline(always)]
    fn lt_limit(self) -> bool {
        self < FAST_PATH_BITS_PER_SLOT + FAST_PATH_LOCKNUMBER_OFFSET
    }
    #[inline(always)]
    fn minus_offset(self) -> uint32 {
        self.wrapping_sub(FAST_PATH_LOCKNUMBER_OFFSET) as uint32
    }
}

impl FastPathLockNumber for uint32 {
    #[inline(always)]
    fn ge_offset(self) -> bool {
        self >= FAST_PATH_LOCKNUMBER_OFFSET as uint32
    }
    #[inline(always)]
    fn lt_limit(self) -> bool {
        self < (FAST_PATH_BITS_PER_SLOT + FAST_PATH_LOCKNUMBER_OFFSET) as uint32
    }
    #[inline(always)]
    fn minus_offset(self) -> uint32 {
        self.wrapping_sub(FAST_PATH_LOCKNUMBER_OFFSET as uint32)
    }
}

/*
 * #define FAST_PATH_BIT_POSITION(n, l) \
 *	(AssertMacro((l) >= FAST_PATH_LOCKNUMBER_OFFSET), \
 *	 AssertMacro((l) < FAST_PATH_BITS_PER_SLOT+FAST_PATH_LOCKNUMBER_OFFSET), \
 *	 AssertMacro((n) < FastPathLockSlotsPerBackend()), \
 *	 ((l) - FAST_PATH_LOCKNUMBER_OFFSET + FAST_PATH_BITS_PER_SLOT * (FAST_PATH_INDEX(n))))
 *
 * A uint32, below 48 for the lock modes the assertions allow.
 */
#[inline(always)]
unsafe fn FAST_PATH_BIT_POSITION<L: FastPathLockNumber>(n: uint32, l: L) -> uint32 {
    Assert!(l.ge_offset());
    Assert!(l.lt_limit());
    Assert!(n < FastPathLockSlotsPerBackend() as uint32);
    l.minus_offset()
        .wrapping_add(FAST_PATH_BITS_PER_SLOT as uint32 * FAST_PATH_INDEX(n))
}

/*
 * #define FAST_PATH_SET_LOCKMODE(proc, n, l) \
 *	 FAST_PATH_BITS(proc, n) |= UINT64CONST(1) << FAST_PATH_BIT_POSITION(n, l)
 */
#[inline(always)]
unsafe fn FAST_PATH_SET_LOCKMODE<L: FastPathLockNumber>(proc: *mut PGPROC, n: uint32, l: L) {
    *FAST_PATH_BITS(proc, n) |= (1 as uint64) << FAST_PATH_BIT_POSITION(n, l);
}

/*
 * #define FAST_PATH_CLEAR_LOCKMODE(proc, n, l) \
 *	 FAST_PATH_BITS(proc, n) &= ~(UINT64CONST(1) << FAST_PATH_BIT_POSITION(n, l))
 */
#[inline(always)]
unsafe fn FAST_PATH_CLEAR_LOCKMODE<L: FastPathLockNumber>(proc: *mut PGPROC, n: uint32, l: L) {
    *FAST_PATH_BITS(proc, n) &= !((1 as uint64) << FAST_PATH_BIT_POSITION(n, l));
}

/*
 * #define FAST_PATH_CHECK_LOCKMODE(proc, n, l) \
 *	 (FAST_PATH_BITS(proc, n) & (UINT64CONST(1) << FAST_PATH_BIT_POSITION(n, l)))
 *
 * A uint64, which every caller tests for being nonzero.
 */
#[inline(always)]
unsafe fn FAST_PATH_CHECK_LOCKMODE<L: FastPathLockNumber>(
    proc: *mut PGPROC,
    n: uint32,
    l: L,
) -> uint64 {
    *FAST_PATH_BITS(proc, n) & ((1 as uint64) << FAST_PATH_BIT_POSITION(n, l))
}

/*
 * The fast-path lock mechanism is concerned only with relation locks on
 * unshared relations by backends bound to a database.  The fast-path
 * mechanism exists mostly to accelerate acquisition and release of locks
 * that rarely conflict.  Because ShareUpdateExclusiveLock is
 * self-conflicting, it can't use the fast-path mechanism; but it also does
 * not conflict with any of the locks that do, so we can ignore it completely.
 */
/*
 * #define EligibleForRelationFastPath(locktag, mode) \
 *	((locktag)->locktag_lockmethodid == DEFAULT_LOCKMETHOD && \
 *	(locktag)->locktag_type == LOCKTAG_RELATION && \
 *	(locktag)->locktag_field1 == MyDatabaseId && \
 *	MyDatabaseId != InvalidOid && \
 *	(mode) < ShareUpdateExclusiveLock)
 */
#[inline(always)]
unsafe fn EligibleForRelationFastPath(locktag: *const LOCKTAG, mode: LOCKMODE) -> bool {
    (*locktag).locktag_lockmethodid as c_int == DEFAULT_LOCKMETHOD
        && (*locktag).locktag_type as LockTagType == LOCKTAG_RELATION
        && (*locktag).locktag_field1 == MyDatabaseId
        && MyDatabaseId != InvalidOid
        && mode < ShareUpdateExclusiveLock
}

/*
 * #define ConflictsWithRelationFastPath(locktag, mode) \
 *	((locktag)->locktag_lockmethodid == DEFAULT_LOCKMETHOD && \
 *	(locktag)->locktag_type == LOCKTAG_RELATION && \
 *	(locktag)->locktag_field1 != InvalidOid && \
 *	(mode) > ShareUpdateExclusiveLock)
 */
#[inline(always)]
unsafe fn ConflictsWithRelationFastPath(locktag: *const LOCKTAG, mode: LOCKMODE) -> bool {
    (*locktag).locktag_lockmethodid as c_int == DEFAULT_LOCKMETHOD
        && (*locktag).locktag_type as LockTagType == LOCKTAG_RELATION
        && (*locktag).locktag_field1 != InvalidOid
        && mode > ShareUpdateExclusiveLock
}

/*
 * static bool FastPathGrantRelationLock(Oid relid, LOCKMODE lockmode);
 * static bool FastPathUnGrantRelationLock(Oid relid, LOCKMODE lockmode);
 * static bool FastPathTransferRelationLocks(LockMethod lockMethodTable,
 *										  const LOCKTAG *locktag, uint32 hashcode);
 * static PROCLOCK *FastPathGetRelationLockEntry(LOCALLOCK *locallock);
 */

/*
 * To make the fast-path lock mechanism work, we must have some way of
 * preventing the use of the fast-path when a conflicting lock might be present.
 * We partition* the locktag space into FAST_PATH_STRONG_LOCK_HASH_PARTITIONS,
 * and maintain an integer count of the number of "strong" lockers
 * in each partition.  When any "strong" lockers are present (which is
 * hopefully not very often), the fast-path mechanism can't be used, and we
 * must fall back to the slower method of pushing matching locks directly
 * into the main lock tables.
 *
 * The deadlock detector does not know anything about the fast path mechanism,
 * so any locks that might be involved in a deadlock must be transferred from
 * the fast-path queues to the main lock table.
 */

const FAST_PATH_STRONG_LOCK_HASH_BITS: c_int = 10;
/* #define FAST_PATH_STRONG_LOCK_HASH_PARTITIONS (1 << FAST_PATH_STRONG_LOCK_HASH_BITS), an int */
const FAST_PATH_STRONG_LOCK_HASH_PARTITIONS: c_int = 1 << FAST_PATH_STRONG_LOCK_HASH_BITS;

/*
 * #define FastPathStrongLockHashPartition(hashcode) \
 *	((hashcode) % FAST_PATH_STRONG_LOCK_HASH_PARTITIONS)
 *
 * Every caller passes a uint32 hash code; the int divisor is converted to
 * uint32, and the result is a uint32.
 */
#[inline(always)]
fn FastPathStrongLockHashPartition(hashcode: uint32) -> uint32 {
    hashcode % FAST_PATH_STRONG_LOCK_HASH_PARTITIONS as uint32
}

#[repr(C)]
struct FastPathStrongRelationLockData {
    mutex: slock_t,
    count: [uint32; FAST_PATH_STRONG_LOCK_HASH_PARTITIONS as usize],
}

/* the layout of the C's struct (checked against the C with sizeof/offsetof) */
const _: () = assert!(size_of::<FastPathStrongRelationLockData>() == 4100);
const _: () = assert!(offset_of!(FastPathStrongRelationLockData, mutex) == 0);
const _: () = assert!(offset_of!(FastPathStrongRelationLockData, count) == 4);

/* volatile in the C: see the notes at the top of the file */
static mut FastPathStrongRelationLocks: *mut FastPathStrongRelationLockData = null_mut();

/*
 * &FastPathStrongRelationLocks->count[fasthashcode], without a bounds check,
 * as in the C; the element is read and written with read_volatile and
 * write_volatile.
 */
#[inline(always)]
unsafe fn strong_lock_count(fasthashcode: uint32) -> *mut uint32 {
    (&raw mut (*FastPathStrongRelationLocks).count)
        .cast::<uint32>()
        .add(fasthashcode as usize)
}

/*
 * static void LockManagerShmemRequest(void *arg);
 * static void LockManagerShmemInit(void *arg);
 */

#[unsafe(no_mangle)]
pub static LockManagerShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(LockManagerShmemRequest),
    init_fn: Some(LockManagerShmemInit),
    attach_fn: None,
    opaque_arg: null_mut(),
};

/*
 * Pointers to hash tables containing lock state
 *
 * The LockMethodLockHash and LockMethodProcLockHash hash tables are in
 * shared memory; LockMethodLocalHash is local to each backend.
 */
static mut LockMethodLockHash: *mut HTAB = null_mut();
static mut LockMethodProcLockHash: *mut HTAB = null_mut();
static mut LockMethodLocalHash: *mut HTAB = null_mut();

/* private state for error cleanup */
static mut StrongLockInProgress: *mut LOCALLOCK = null_mut();
static mut awaitedLock: *mut LOCALLOCK = null_mut();
static mut awaitedOwner: ResourceOwner = null_mut();

/*------
 * The following configuration options are available for lock debugging:
 *
 *	   TRACE_LOCKS		-- give a bunch of output what's going on in this file
 *	   TRACE_USERLOCKS	-- same but for user locks
 *	   TRACE_LOCK_OIDMIN-- do not trace locks for tables below this oid
 *						   (use to avoid output on system tables)
 *	   TRACE_LOCK_TABLE -- trace locks on this table (oid) unconditionally
 *	   DEBUG_DEADLOCKS	-- currently dumps locks at untimely occasions ;)
 *
 * Furthermore, but in storage/lmgr/lwlock.c:
 *	   TRACE_LWLOCKS	-- trace lightweight locks (pretty useless)
 *
 * Define LOCK_DEBUG at compile time to get all these enabled.
 * --------
 */

/*
 * storage/lock.h declares these only under LOCK_DEBUG, so an ordinary build
 * has no declaration to check them against: they have no pg_check_decl.
 */
#[cfg(LOCK_DEBUG)]
#[unsafe(no_mangle)]
pub static mut Trace_lock_oidmin: c_int = FirstNormalObjectId;
#[cfg(LOCK_DEBUG)]
#[unsafe(no_mangle)]
pub static mut Trace_locks: bool = false;
#[cfg(LOCK_DEBUG)]
#[unsafe(no_mangle)]
pub static mut Trace_userlocks: bool = false;
#[cfg(LOCK_DEBUG)]
#[unsafe(no_mangle)]
pub static mut Trace_lock_table: c_int = 0;
#[cfg(LOCK_DEBUG)]
#[unsafe(no_mangle)]
pub static mut Debug_deadlocks: bool = false;

#[cfg(LOCK_DEBUG)]
#[inline(always)]
unsafe fn LOCK_DEBUG_ENABLED(tag: *const LOCKTAG) -> bool {
    (*(*lock_method((*tag).locktag_lockmethodid as usize)).trace_flag
        && ((*tag).locktag_field2 as Oid >= Trace_lock_oidmin as Oid))
        || (Trace_lock_table != 0 && ((*tag).locktag_field2 == Trace_lock_table as uint32))
}

#[cfg(LOCK_DEBUG)]
#[inline(always)]
unsafe fn LOCK_PRINT_impl(where_: *const c_char, lock: *const LOCK, type_: LOCKMODE) {
    pg_func!(LOCK_PRINT);
    if LOCK_DEBUG_ENABLED(&raw const (*lock).tag) {
        /* the uint16 and uint8 fields and the uint32 count are promoted to int */
        elog!(
            LOG,
            "%s: lock(%p) id(%u,%u,%u,%u,%u,%u) grantMask(%x) req(%d,%d,%d,%d,%d,%d,%d)=%d grant(%d,%d,%d,%d,%d,%d,%d)=%d wait(%d) type(%s)",
            where_,
            lock as *const c_void,
            (*lock).tag.locktag_field1,
            (*lock).tag.locktag_field2,
            (*lock).tag.locktag_field3,
            (*lock).tag.locktag_field4 as c_uint,
            (*lock).tag.locktag_type as c_uint,
            (*lock).tag.locktag_lockmethodid as c_uint,
            (*lock).grantMask as c_uint,
            (*lock).requested[1],
            (*lock).requested[2],
            (*lock).requested[3],
            (*lock).requested[4],
            (*lock).requested[5],
            (*lock).requested[6],
            (*lock).requested[7],
            (*lock).nRequested,
            (*lock).granted[1],
            (*lock).granted[2],
            (*lock).granted[3],
            (*lock).granted[4],
            (*lock).granted[5],
            (*lock).granted[6],
            (*lock).granted[7],
            (*lock).nGranted,
            dclist_count(&raw const (*lock).waitProcs) as c_int,
            *(*lock_method(LOCK_LOCKMETHOD(lock) as usize))
                .lockModeNames
                .offset(type_ as isize)
        );
    }
}

#[cfg(LOCK_DEBUG)]
#[inline(always)]
unsafe fn PROCLOCK_PRINT_impl(where_: *const c_char, proclockP: *const PROCLOCK) {
    pg_func!(PROCLOCK_PRINT);
    if LOCK_DEBUG_ENABLED(&raw const (*(*proclockP).tag.myLock).tag) {
        /* the uint16 lock method is promoted to int */
        elog!(
            LOG,
            "%s: proclock(%p) lock(%p) method(%u) proc(%p) hold(%x)",
            where_,
            proclockP as *const c_void,
            (*proclockP).tag.myLock as *const c_void,
            PROCLOCK_LOCKMETHOD(proclockP) as c_uint,
            (*proclockP).tag.myProc as *const c_void,
            (*proclockP).holdMask as c_uint
        );
    }
}

/* not LOCK_DEBUG */

/*
 * #define LOCK_PRINT(where, lock, type)  ((void) 0)
 * #define PROCLOCK_PRINT(where, proclockP)  ((void) 0)
 *
 * Without LOCK_DEBUG the arguments are not evaluated, as in the C.
 */
macro_rules! LOCK_PRINT {
    ($where:expr, $lock:expr, $type:expr) => {
        #[cfg(LOCK_DEBUG)]
        LOCK_PRINT_impl($where, $lock, $type)
    };
}

macro_rules! PROCLOCK_PRINT {
    ($where:expr, $proclockP:expr) => {
        #[cfg(LOCK_DEBUG)]
        PROCLOCK_PRINT_impl($where, $proclockP)
    };
}
/* not LOCK_DEBUG */

/*
 * static uint32 proclock_hash(const void *key, Size keysize);
 * static void RemoveLocalLock(LOCALLOCK *locallock);
 * static PROCLOCK *SetupLockInTable(LockMethod lockMethodTable, PGPROC *proc,
 *								  const LOCKTAG *locktag, uint32 hashcode, LOCKMODE lockmode);
 * static void GrantLockLocal(LOCALLOCK *locallock, ResourceOwner owner);
 * static void BeginStrongLockAcquire(LOCALLOCK *locallock, uint32 fasthashcode);
 * static void FinishStrongLockAcquire(void);
 * static ProcWaitStatus WaitOnLock(LOCALLOCK *locallock, ResourceOwner owner);
 * static void waitonlock_error_callback(void *arg);
 * static void ReleaseLockIfHeld(LOCALLOCK *locallock, bool sessionLock);
 * static void LockReassignOwner(LOCALLOCK *locallock, ResourceOwner parent);
 * static bool UnGrantLock(LOCK *lock, LOCKMODE lockmode,
 *						PROCLOCK *proclock, LockMethod lockMethodTable);
 * static void CleanUpLock(LOCK *lock, PROCLOCK *proclock,
 *						LockMethod lockMethodTable, uint32 hashcode,
 *						bool wakeupNeeded);
 * static void LockRefindAndRelease(LockMethod lockMethodTable, PGPROC *proc,
 *								 LOCKTAG *locktag, LOCKMODE lockmode,
 *								 bool decrement_strong_lock_count);
 * static void GetSingleProcBlockerStatusData(PGPROC *blocked_proc,
 *										   BlockedProcsData *data);
 */

/*
 * Register the lock manager's shmem data structures.
 *
 * In addition to this, each backend must also call InitLockManagerAccess() to
 * create the locallock hash table.
 */
unsafe extern "C" fn LockManagerShmemRequest(_arg: *mut c_void) {
    let mut max_table_size: int64;

    /*
     * Compute sizes for lock hashtables.
     */
    max_table_size = NLOCKENTS() as int64;

    /*
     * Hash table for LOCK structs.  This stores per-locked-object
     * information.
     */
    ShmemRequestHash!(
        name: c"LOCK hash".as_ptr(),
        nelems: max_table_size,
        ptr: &raw mut LockMethodLockHash,
        hash_info: HASHCTL {
            keysize: size_of::<LOCKTAG>(),
            entrysize: size_of::<LOCK>(),
            num_partitions: NUM_LOCK_PARTITIONS as int64,
            ..zeroed::<HASHCTL>()
        },
        hash_flags: HASH_ELEM | HASH_BLOBS | HASH_PARTITION,
    );

    /* Assume an average of 2 holders per lock */
    max_table_size = max_table_size.wrapping_mul(2);

    ShmemRequestHash!(
        name: c"PROCLOCK hash".as_ptr(),
        nelems: max_table_size,
        ptr: &raw mut LockMethodProcLockHash,
        hash_info: HASHCTL {
            keysize: size_of::<PROCLOCKTAG>(),
            entrysize: size_of::<PROCLOCK>(),
            hash: Some(proclock_hash),
            num_partitions: NUM_LOCK_PARTITIONS as int64,
            ..zeroed::<HASHCTL>()
        },
        hash_flags: HASH_ELEM | HASH_FUNCTION | HASH_PARTITION,
    );

    /* the Size is converted to the field's ssize_t */
    ShmemRequestStruct!(
        name: c"Fast Path Strong Relation Lock Data".as_ptr(),
        size: size_of::<FastPathStrongRelationLockData>() as isize,
        ptr: (&raw mut FastPathStrongRelationLocks).cast::<*mut c_void>(),
    );
}

unsafe extern "C" fn LockManagerShmemInit(_arg: *mut c_void) {
    SpinLockInit(&raw mut (*FastPathStrongRelationLocks).mutex);
}

/*
 * Initialize the lock manager's backend-private data structures.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitLockManagerAccess() {
    /*
     * Allocate non-shared hash table for LOCALLOCK structs.  This stores lock
     * counts and resource owner information.
     */
    let mut info: HASHCTL = zeroed(); /* uninitialized in the C */

    info.keysize = size_of::<LOCALLOCKTAG>();
    info.entrysize = size_of::<LOCALLOCK>();

    LockMethodLocalHash = hash_create(
        c"LOCALLOCK hash".as_ptr(),
        16,
        &raw mut info,
        HASH_ELEM | HASH_BLOBS,
    );
}

unsafe extern "C" {
    /* utils/hash/dynahash.rs */
    fn pg_rs_hash_search_blob(
        hashp: *mut HTAB,
        keyPtr: *const c_void,
        hashvalue: uint32,
        action: HASHACTION,
        foundPtr: *mut bool,
    ) -> *mut c_void;
    fn pg_rs_hash_entry_hashvalue(entry: *mut c_void) -> uint32;
}

/*
 * PERF: hash_search(LockMethodLocalHash, key, action, foundPtr).  The table
 * is created above with HASH_BLOBS and a key that is not 4 bytes long, so
 * its hash function is tag_hash(), which is hash_bytes(key, keysize), and
 * its keys are compared with memcmp().  This computes the same hash value
 * with hash_bytes() directly, and searches with pg_rs_hash_search_blob()
 * (dynahash.rs), which does what hash_search_with_hash_value() does but
 * compares the key bytes without calling memcmp().
 */
#[inline(always)]
unsafe fn local_lock_hash_search(
    key: *const LOCALLOCKTAG,
    action: HASHACTION,
    foundPtr: *mut bool,
) -> *mut c_void {
    const _: () = assert!(size_of::<LOCALLOCKTAG>() != size_of::<uint32>());
    pg_rs_hash_search_blob(
        LockMethodLocalHash,
        key as *const c_void,
        hash_bytes(key as *const c_uchar, size_of::<LOCALLOCKTAG>() as c_int),
        action,
        foundPtr,
    )
}

/*
 * Fetch the lock method table associated with a given lock
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetLocksMethodTable(lock: *const LOCK) -> LockMethod {
    pg_func!(GetLocksMethodTable);
    let lockmethodid: LOCKMETHODID = LOCK_LOCKMETHOD(lock);

    Assert!(0 < lockmethodid && (lockmethodid as usize) < LockMethods_length);
    lock_method(lockmethodid as usize)
}

/*
 * Fetch the lock method table associated with a given locktag
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetLockTagsMethodTable(locktag: *const LOCKTAG) -> LockMethod {
    pg_func!(GetLockTagsMethodTable);
    let lockmethodid: LOCKMETHODID = (*locktag).locktag_lockmethodid as LOCKMETHODID;

    Assert!(0 < lockmethodid && (lockmethodid as usize) < LockMethods_length);
    lock_method(lockmethodid as usize)
}

/*
 * Compute the hash code associated with a LOCKTAG.
 *
 * To avoid unnecessary recomputations of the hash code, we try to do this
 * just once per function, and then pass it around as needed.  Aside from
 * passing the hashcode to hash_search_with_hash_value(), we can extract
 * the lock partition number from the hashcode.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LockTagHashCode(locktag: *const LOCKTAG) -> uint32 {
    /*
     * PERF: 19.0 calls get_hash_value(LockMethodLockHash, locktag), which
     * calls the table's hash function through a pointer.  The table is
     * created with HASH_BLOBS and a key that is not 4 bytes long, for which
     * hash_create() picks tag_hash(), which is hash_bytes(key, keysize):
     * called here directly, it gives the same value.
     */
    const _: () = assert!(size_of::<LOCKTAG>() != size_of::<uint32>());
    hash_bytes(locktag as *const c_uchar, size_of::<LOCKTAG>() as c_int)
}

/*
 * Compute the hash code associated with a PROCLOCKTAG.
 *
 * Because we want to use just one set of partition locks for both the
 * LOCK and PROCLOCK hash tables, we have to make sure that PROCLOCKs
 * fall into the same partition number as their associated LOCKs.
 * dynahash.c expects the partition number to be the low-order bits of
 * the hash code, and therefore a PROCLOCKTAG's hash code must have the
 * same low-order bits as the associated LOCKTAG's hash code.  We achieve
 * this with this specialized hash function.
 */
unsafe extern "C" fn proclock_hash(key: *const c_void, keysize: Size) -> uint32 {
    pg_func!(proclock_hash);
    let proclocktag: *const PROCLOCKTAG = key as *const PROCLOCKTAG;
    let mut lockhash: uint32;
    let procptr: Datum;

    Assert!(keysize == size_of::<PROCLOCKTAG>());

    /* Look into the associated LOCK object, and compute its hash code */
    lockhash = LockTagHashCode(&raw const (*(*proclocktag).myLock).tag);

    /*
     * To make the hash code also depend on the PGPROC, we xor the proc
     * struct's address into the hash code, left-shifted so that the
     * partition-number bits don't change.  Since this is only a hash, we
     * don't care if we lose high-order bits of the address; use an
     * intermediate variable to suppress cast-pointer-to-int warnings.
     */
    procptr = PointerGetDatum((*proclocktag).myProc);
    /* a uint32 shifted by the int 4: the high bits drop, as in the C */
    lockhash ^= DatumGetUInt32(procptr) << LOG2_NUM_LOCK_PARTITIONS;

    lockhash
}

/*
 * Compute the hash code associated with a PROCLOCKTAG, given the hashcode
 * for its underlying LOCK.
 *
 * We use this just to avoid redundant calls of LockTagHashCode().
 */
#[inline(always)]
unsafe fn ProcLockHashCode(proclocktag: *const PROCLOCKTAG, hashcode: uint32) -> uint32 {
    let mut lockhash: uint32 = hashcode;
    let procptr: Datum;

    /*
     * This must match proclock_hash()!
     */
    procptr = PointerGetDatum((*proclocktag).myProc);
    lockhash ^= DatumGetUInt32(procptr) << LOG2_NUM_LOCK_PARTITIONS;

    lockhash
}

/*
 * Given two lock modes, return whether they would conflict.
 */
#[allow(clippy::needless_bool)] /* the C's if and return */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DoLockModesConflict(mode1: LOCKMODE, mode2: LOCKMODE) -> bool {
    let lockMethodTable: LockMethod = lock_method(DEFAULT_LOCKMETHOD as usize);

    if *(*lockMethodTable).conflictTab.offset(mode1 as isize) & LOCKBIT_ON(mode2) != 0 {
        return true;
    }

    false
}

/*
 * LockHeldByMe -- test whether lock 'locktag' is held by the current
 *		transaction
 *
 * Returns true if current transaction holds a lock on 'tag' of mode
 * 'lockmode'.  If 'orstronger' is true, a stronger lockmode is also OK.
 * ("Stronger" is defined as "numerically higher", which is a bit
 * semantically dubious but is OK for the purposes we use this for.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LockHeldByMe(
    locktag: *const LOCKTAG,
    lockmode: LOCKMODE,
    orstronger: bool,
) -> bool {
    let mut localtag: LOCALLOCKTAG = zeroed(); /* uninitialized in the C */
    let locallock: *mut LOCALLOCK;

    /*
     * See if there is a LOCALLOCK entry for this lock and lockmode
     */
    MemSet(&raw mut localtag, 0, size_of::<LOCALLOCKTAG>()); /* must clear padding */
    localtag.lock = *locktag;
    localtag.mode = lockmode;

    locallock =
        local_lock_hash_search(&raw const localtag, HASH_FIND, null_mut()) as *mut LOCALLOCK;

    if !locallock.is_null() && (*locallock).nLocks > 0 {
        return true;
    }

    if orstronger {
        let mut slockmode: LOCKMODE;

        slockmode = lockmode.wrapping_add(1);
        while slockmode <= MaxLockMode {
            if LockHeldByMe(locktag, slockmode, false) {
                return true;
            }
            slockmode += 1;
        }
    }

    false
}

/*
 * GetAnyGrantedHeavyweightLock -- find some heavyweight lock this backend owns
 *
 * Returns true and stores the tag of an arbitrary granted lock in *locktag if
 * the local lock table represents any lock we own, false otherwise.  Which
 * lock is reported is unspecified when we hold several; callers use it only to
 * give the user a starting point.
 *
 * A LOCALLOCK entry can remain after an unsuccessful lock acquisition, so only
 * entries with a positive local hold count represent locks we own.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetAnyGrantedHeavyweightLock(locktag: *mut LOCKTAG) -> bool {
    let mut status: HASH_SEQ_STATUS = zeroed(); /* uninitialized in the C */
    let mut locallock: *mut LOCALLOCK;

    hash_seq_init(&raw mut status, LockMethodLocalHash);

    loop {
        locallock = hash_seq_search(&raw mut status) as *mut LOCALLOCK;
        if locallock.is_null() {
            break;
        }
        if (*locallock).nLocks > 0 {
            *locktag = (*locallock).tag.lock;
            hash_seq_term(&raw mut status);
            return true;
        }
    }

    false
}

/*
 * GetLockMethodLocalHash -- return the hash of local locks, for modules that
 *		evaluate assertions based on all locks held.
 */
#[cfg(USE_ASSERT_CHECKING)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetLockMethodLocalHash() -> *mut HTAB {
    LockMethodLocalHash
}

/*
 * LockHasWaiters -- look up 'locktag' and check if releasing this
 *		lock would wake up other processes waiting for it.
 */
#[allow(unused_variables)] /* unused in the C too */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LockHasWaiters(
    locktag: *const LOCKTAG,
    lockmode: LOCKMODE,
    sessionLock: bool,
) -> bool {
    pg_func!(LockHasWaiters);
    let lockmethodid: LOCKMETHODID = (*locktag).locktag_lockmethodid as LOCKMETHODID;
    let lockMethodTable: LockMethod;
    let mut localtag: LOCALLOCKTAG = zeroed(); /* uninitialized in the C */
    let locallock: *mut LOCALLOCK;
    let lock: *mut LOCK;
    let proclock: *mut PROCLOCK;
    let partitionLock: *mut LWLock;
    let mut hasWaiters: bool = false;

    /* the uint16 lockmethodid is promoted to int, and to size_t for lengthof */
    if lockmethodid as c_int <= 0 || lockmethodid as usize >= LockMethods_length {
        elog!(ERROR, "unrecognized lock method: %d", lockmethodid as c_int);
    }
    lockMethodTable = lock_method(lockmethodid as usize);
    if lockmode <= 0 || lockmode > (*lockMethodTable).numLockModes {
        elog!(ERROR, "unrecognized lock mode: %d", lockmode);
    }

    #[cfg(LOCK_DEBUG)]
    if LOCK_DEBUG_ENABLED(locktag) {
        elog!(
            LOG,
            "LockHasWaiters: lock [%u,%u] %s",
            (*locktag).locktag_field1,
            (*locktag).locktag_field2,
            *(*lockMethodTable).lockModeNames.offset(lockmode as isize)
        );
    }

    /*
     * Find the LOCALLOCK entry for this lock and lockmode
     */
    MemSet(&raw mut localtag, 0, size_of::<LOCALLOCKTAG>()); /* must clear padding */
    localtag.lock = *locktag;
    localtag.mode = lockmode;

    locallock =
        local_lock_hash_search(&raw const localtag, HASH_FIND, null_mut()) as *mut LOCALLOCK;

    /*
     * let the caller print its own error message, too. Do not ereport(ERROR).
     */
    if locallock.is_null() || (*locallock).nLocks <= 0 {
        elog!(
            WARNING,
            "you don't own a lock of type %s",
            *(*lockMethodTable).lockModeNames.offset(lockmode as isize)
        );
        return false;
    }

    /*
     * Check the shared lock table.
     */
    partitionLock = LockHashPartitionLock((*locallock).hashcode);

    LWLockAcquire(partitionLock, LW_SHARED);

    /*
     * We don't need to re-find the lock or proclock, since we kept their
     * addresses in the locallock table, and they couldn't have been removed
     * while we were holding a lock on them.
     */
    lock = (*locallock).lock;
    LOCK_PRINT!(c"LockHasWaiters: found".as_ptr(), lock, lockmode);
    proclock = (*locallock).proclock;
    PROCLOCK_PRINT!(c"LockHasWaiters: found".as_ptr(), proclock);

    /*
     * Double-check that we are actually holding a lock of the type we want to
     * release.
     */
    if (*proclock).holdMask & LOCKBIT_ON(lockmode) == 0 {
        PROCLOCK_PRINT!(c"LockHasWaiters: WRONGTYPE".as_ptr(), proclock);
        LWLockRelease(partitionLock);
        elog!(
            WARNING,
            "you don't own a lock of type %s",
            *(*lockMethodTable).lockModeNames.offset(lockmode as isize)
        );
        RemoveLocalLock(locallock);
        return false;
    }

    /*
     * Do the checking.
     */
    if (*(*lockMethodTable).conflictTab.offset(lockmode as isize) & (*lock).waitMask) != 0 {
        hasWaiters = true;
    }

    LWLockRelease(partitionLock);

    hasWaiters
}

/*
 * LockAcquire -- Check for lock conflicts, sleep if conflict found,
 *		set lock if/when no conflicts.
 *
 * Inputs:
 *	locktag: unique identifier for the lockable object
 *	lockmode: lock mode to acquire
 *	sessionLock: if true, acquire lock for session not current transaction
 *	dontWait: if true, don't wait to acquire lock
 *
 * Returns one of:
 *		LOCKACQUIRE_NOT_AVAIL		lock not available, and dontWait=true
 *		LOCKACQUIRE_OK				lock successfully acquired
 *		LOCKACQUIRE_ALREADY_HELD	incremented count for lock already held
 *		LOCKACQUIRE_ALREADY_CLEAR	incremented count for lock already clear
 *
 * In the normal case where dontWait=false and the caller doesn't need to
 * distinguish a freshly acquired lock from one already taken earlier in
 * this same transaction, there is no need to examine the return value.
 *
 * Side Effects: The lock is acquired and recorded in lock tables.
 *
 * NOTE: if we wait for the lock, there is no way to abort the wait
 * short of aborting the transaction.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LockAcquire(
    locktag: *const LOCKTAG,
    lockmode: LOCKMODE,
    sessionLock: bool,
    dontWait: bool,
) -> LockAcquireResult {
    LockAcquireExtended(
        locktag,
        lockmode,
        sessionLock,
        dontWait,
        true,
        null_mut(),
        false,
    )
}

/*
 * LockAcquireExtended - allows us to specify additional options
 *
 * reportMemoryError specifies whether a lock request that fills the lock
 * table should generate an ERROR or not.  Passing "false" allows the caller
 * to attempt to recover from lock-table-full situations, perhaps by forcibly
 * canceling other lock holders and then retrying.  Note, however, that the
 * return code for that is LOCKACQUIRE_NOT_AVAIL, so that it's unsafe to use
 * in combination with dontWait = true, as the cause of failure couldn't be
 * distinguished.
 *
 * If locallockp isn't NULL, *locallockp receives a pointer to the LOCALLOCK
 * table entry if a lock is successfully acquired, or NULL if not.
 *
 * logLockFailure indicates whether to log details when a lock acquisition
 * fails with dontWait = true.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LockAcquireExtended(
    locktag: *const LOCKTAG,
    lockmode: LOCKMODE,
    sessionLock: bool,
    dontWait: bool,
    reportMemoryError: bool,
    locallockp: *mut *mut LOCALLOCK,
    logLockFailure: bool,
) -> LockAcquireResult {
    pg_func!(LockAcquireExtended);
    let lockmethodid: LOCKMETHODID = (*locktag).locktag_lockmethodid as LOCKMETHODID;
    let lockMethodTable: LockMethod;
    let mut localtag: LOCALLOCKTAG = zeroed(); /* uninitialized in the C */
    let locallock: *mut LOCALLOCK;
    let lock: *mut LOCK;
    let proclock: *mut PROCLOCK;
    let mut found: bool = false;
    let owner: ResourceOwner;
    let hashcode: uint32;
    let partitionLock: *mut LWLock;
    let found_conflict: bool;
    let mut waitResult: ProcWaitStatus;
    let mut log_lock: bool = false;

    /* the uint16 lockmethodid is promoted to int, and to size_t for lengthof */
    if lockmethodid as c_int <= 0 || lockmethodid as usize >= LockMethods_length {
        elog!(ERROR, "unrecognized lock method: %d", lockmethodid as c_int);
    }
    lockMethodTable = lock_method(lockmethodid as usize);
    if lockmode <= 0 || lockmode > (*lockMethodTable).numLockModes {
        elog!(ERROR, "unrecognized lock mode: %d", lockmode);
    }

    if RecoveryInProgress()
        && !InRecovery
        && ((*locktag).locktag_type as LockTagType == LOCKTAG_OBJECT
            || (*locktag).locktag_type as LockTagType == LOCKTAG_RELATION)
        && lockmode > RowExclusiveLock
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "cannot acquire lock mode %s on database objects while recovery is in progress",
                *(*lockMethodTable).lockModeNames.offset(lockmode as isize)
            ),
            errhint!(
                "Only RowExclusiveLock or less can be acquired on database objects during recovery."
            )
        );
    }

    #[cfg(LOCK_DEBUG)]
    if LOCK_DEBUG_ENABLED(locktag) {
        elog!(
            LOG,
            "LockAcquire: lock [%u,%u] %s",
            (*locktag).locktag_field1,
            (*locktag).locktag_field2,
            *(*lockMethodTable).lockModeNames.offset(lockmode as isize)
        );
    }

    /* Identify owner for lock */
    if sessionLock {
        owner = null_mut();
    } else {
        owner = CurrentResourceOwner;
    }

    /*
     * Find or create a LOCALLOCK entry for this lock and lockmode
     */
    MemSet(&raw mut localtag, 0, size_of::<LOCALLOCKTAG>()); /* must clear padding */
    localtag.lock = *locktag;
    localtag.mode = lockmode;

    locallock =
        local_lock_hash_search(&raw const localtag, HASH_ENTER, &raw mut found) as *mut LOCALLOCK;

    /*
     * if it's a new locallock object, initialize it
     */
    if !found {
        (*locallock).lock = null_mut();
        (*locallock).proclock = null_mut();
        (*locallock).hashcode = LockTagHashCode(&raw const localtag.lock);
        (*locallock).nLocks = 0;
        (*locallock).holdsStrongLockCount = false;
        (*locallock).lockCleared = false;
        (*locallock).numLockOwners = 0;
        (*locallock).maxLockOwners = 8;
        (*locallock).lockOwners = null_mut(); /* in case next line fails */
        /* the int maxLockOwners is converted to size_t for the product */
        (*locallock).lockOwners = MemoryContextAlloc(
            TopMemoryContext,
            ((*locallock).maxLockOwners as Size).wrapping_mul(size_of::<LOCALLOCKOWNER>()),
        ) as *mut LOCALLOCKOWNER;
    } else {
        /* Make sure there will be room to remember the lock */
        if (*locallock).numLockOwners >= (*locallock).maxLockOwners {
            let newsize: c_int = (*locallock).maxLockOwners.wrapping_mul(2);

            /* the int newsize is converted to size_t for the product */
            (*locallock).lockOwners = repalloc(
                (*locallock).lockOwners as *mut c_void,
                (newsize as Size).wrapping_mul(size_of::<LOCALLOCKOWNER>()),
            ) as *mut LOCALLOCKOWNER;
            (*locallock).maxLockOwners = newsize;
        }
    }
    hashcode = (*locallock).hashcode;

    if !locallockp.is_null() {
        *locallockp = locallock;
    }

    /*
     * If we already hold the lock, we can just increase the count locally.
     *
     * If lockCleared is already set, caller need not worry about absorbing
     * sinval messages related to the lock's object.
     */
    if (*locallock).nLocks > 0 {
        GrantLockLocal(locallock, owner);
        if (*locallock).lockCleared {
            return LOCKACQUIRE_ALREADY_CLEAR;
        } else {
            return LOCKACQUIRE_ALREADY_HELD;
        }
    }

    /*
     * We don't acquire any other heavyweight lock while holding the relation
     * extension lock.  We do allow to acquire the same relation extension
     * lock more than once but that case won't reach here.
     */
    Assert!(!IsRelationExtensionLockHeld);

    /*
     * Prepare to emit a WAL record if acquisition of this lock needs to be
     * replayed in a standby server.
     *
     * Here we prepare to log; after lock is acquired we'll issue log record.
     * This arrangement simplifies error recovery in case the preparation step
     * fails.
     *
     * Only AccessExclusiveLocks can conflict with lock types that read-only
     * transactions can acquire in a standby server. Make sure this definition
     * matches the one in GetRunningTransactionLocks().
     */
    if lockmode >= AccessExclusiveLock
        && (*locktag).locktag_type as LockTagType == LOCKTAG_RELATION
        && !RecoveryInProgress()
        && XLogStandbyInfoActive()
    {
        LogAccessExclusiveLockPrepare();
        log_lock = true;
    }

    /*
     * Attempt to take lock via fast path, if eligible.  But if we remember
     * having filled up the fast path array, we don't attempt to make any
     * further use of it until we release some locks.  It's possible that some
     * other backend has transferred some of those locks to the shared hash
     * table, leaving space free, but it's not worth acquiring the LWLock just
     * to check.  It's also possible that we're acquiring a second or third
     * lock type on a relation we have already locked using the fast-path, but
     * for now we don't worry about that case either.
     */
    if EligibleForRelationFastPath(locktag, lockmode) {
        if *fp_local_use_count(FAST_PATH_REL_GROUP((*locktag).locktag_field2) as usize)
            < FP_LOCK_SLOTS_PER_GROUP
        {
            let fasthashcode: uint32 = FastPathStrongLockHashPartition(hashcode);
            let acquired: bool;

            /*
             * LWLockAcquire acts as a memory sequencing point, so it's safe
             * to assume that any strong locker whose increment to
             * FastPathStrongRelationLocks->counts becomes visible after we
             * test it has yet to begin to transfer fast-path locks.
             */
            LWLockAcquire(&raw mut (*MyProc).fpInfoLock, LW_EXCLUSIVE);
            if read_volatile(strong_lock_count(fasthashcode)) != 0 {
                acquired = false;
            } else {
                acquired = FastPathGrantRelationLock((*locktag).locktag_field2, lockmode);
            }
            LWLockRelease(&raw mut (*MyProc).fpInfoLock);
            if acquired {
                /*
                 * The locallock might contain stale pointers to some old
                 * shared objects; we MUST reset these to null before
                 * considering the lock to be acquired via fast-path.
                 */
                (*locallock).lock = null_mut();
                (*locallock).proclock = null_mut();
                GrantLockLocal(locallock, owner);
                return LOCKACQUIRE_OK;
            }
        } else {
            /*
             * Increment the lock statistics counter if lock could not be
             * acquired via the fast-path.
             */
            pgstat_count_lock_fastpath_exceeded((*locallock).tag.lock.locktag_type);
        }
    }

    /*
     * If this lock could potentially have been taken via the fast-path by
     * some other backend, we must (temporarily) disable further use of the
     * fast-path for this lock tag, and migrate any locks already taken via
     * this method to the main lock table.
     */
    if ConflictsWithRelationFastPath(locktag, lockmode) {
        let fasthashcode: uint32 = FastPathStrongLockHashPartition(hashcode);

        BeginStrongLockAcquire(locallock, fasthashcode);
        if !FastPathTransferRelationLocks(lockMethodTable, locktag, hashcode) {
            AbortStrongLockAcquire();
            if (*locallock).nLocks == 0 {
                RemoveLocalLock(locallock);
            }
            if !locallockp.is_null() {
                *locallockp = null_mut();
            }
            if reportMemoryError {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OUT_OF_MEMORY),
                    errmsg!("out of shared memory"),
                    errhint!(
                        "You might need to increase \"%s\".",
                        c"max_locks_per_transaction".as_ptr()
                    )
                );
            } else {
                return LOCKACQUIRE_NOT_AVAIL;
            }
        }
    }

    /*
     * We didn't find the lock in our LOCALLOCK table, and we didn't manage to
     * take it via the fast-path, either, so we've got to mess with the shared
     * lock table.
     */
    partitionLock = LockHashPartitionLock(hashcode);

    LWLockAcquire(partitionLock, LW_EXCLUSIVE);

    /*
     * Find or create lock and proclock entries with this tag
     *
     * Note: if the locallock object already existed, it might have a pointer
     * to the lock already ... but we should not assume that that pointer is
     * valid, since a lock object with zero hold and request counts can go
     * away anytime.  So we have to use SetupLockInTable() to recompute the
     * lock and proclock pointers, even if they're already set.
     */
    proclock = SetupLockInTable(lockMethodTable, MyProc, locktag, hashcode, lockmode);
    if proclock.is_null() {
        AbortStrongLockAcquire();
        LWLockRelease(partitionLock);
        if (*locallock).nLocks == 0 {
            RemoveLocalLock(locallock);
        }
        if !locallockp.is_null() {
            *locallockp = null_mut();
        }
        if reportMemoryError {
            ereport!(
                ERROR,
                errcode(ERRCODE_OUT_OF_MEMORY),
                errmsg!("out of shared memory"),
                errhint!(
                    "You might need to increase \"%s\".",
                    c"max_locks_per_transaction".as_ptr()
                )
            );
        } else {
            return LOCKACQUIRE_NOT_AVAIL;
        }
    }
    (*locallock).proclock = proclock;
    lock = (*proclock).tag.myLock;
    (*locallock).lock = lock;

    /*
     * If lock requested conflicts with locks requested by waiters, must join
     * wait queue.  Otherwise, check for conflict with already-held locks.
     * (That's last because most complex check.)
     */
    if *(*lockMethodTable).conflictTab.offset(lockmode as isize) & (*lock).waitMask != 0 {
        found_conflict = true;
    } else {
        found_conflict = LockCheckConflicts(lockMethodTable, lockmode, lock, proclock);
    }

    if !found_conflict {
        /* No conflict with held or previously requested locks */
        GrantLock(lock, proclock, lockmode);
        waitResult = PROC_WAIT_STATUS_OK;
    } else {
        /*
         * Join the lock's wait queue.  We call this even in the dontWait
         * case, because JoinWaitQueue() may discover that we can acquire the
         * lock immediately after all.
         */
        waitResult = JoinWaitQueue(locallock, lockMethodTable, dontWait);
    }

    if waitResult == PROC_WAIT_STATUS_ERROR {
        /*
         * We're not getting the lock because a deadlock was detected already
         * while trying to join the wait queue, or because we would have to
         * wait but the caller requested no blocking.
         *
         * Undo the changes to shared entries before releasing the partition
         * lock.
         */
        AbortStrongLockAcquire();

        if (*proclock).holdMask == 0 {
            let proclock_hashcode: uint32;

            proclock_hashcode = ProcLockHashCode(&raw const (*proclock).tag, hashcode);
            dlist_delete(&raw mut (*proclock).lockLink);
            dlist_delete(&raw mut (*proclock).procLink);
            if hash_search_with_hash_value(
                LockMethodProcLockHash,
                &raw const (*proclock).tag as *const c_void,
                proclock_hashcode,
                HASH_REMOVE,
                null_mut(),
            )
            .is_null()
            {
                elog!(PANIC, "proclock table corrupted");
            }
        } else {
            PROCLOCK_PRINT!(c"LockAcquire: did not join wait queue".as_ptr(), proclock);
        }
        (*lock).nRequested = (*lock).nRequested.wrapping_sub(1);
        *elem(&raw mut (*lock).requested, lockmode as isize) =
            (*elem(&raw mut (*lock).requested, lockmode as isize)).wrapping_sub(1);
        LOCK_PRINT!(
            c"LockAcquire: did not join wait queue".as_ptr(),
            lock,
            lockmode
        );
        Assert!(
            ((*lock).nRequested > 0) && (*elem(&raw mut (*lock).requested, lockmode as isize) >= 0)
        );
        Assert!((*lock).nGranted <= (*lock).nRequested);
        LWLockRelease(partitionLock);
        if (*locallock).nLocks == 0 {
            RemoveLocalLock(locallock);
        }

        if dontWait {
            /*
             * Log lock holders and waiters as a detail log message if
             * logLockFailure = true and lock acquisition fails with dontWait
             * = true
             */
            if logLockFailure {
                /* uninitialized in the C */
                let mut buf: StringInfoData = zeroed();
                let mut lock_waiters_sbuf: StringInfoData = zeroed();
                let mut lock_holders_sbuf: StringInfoData = zeroed();
                let modename: *const c_char;
                let mut lockHoldersNum: c_int = 0;

                initStringInfo(&raw mut buf);
                initStringInfo(&raw mut lock_waiters_sbuf);
                initStringInfo(&raw mut lock_holders_sbuf);

                DescribeLockTag(&raw mut buf, &raw const (*locallock).tag.lock);
                modename = GetLockmodeName(
                    (*locallock).tag.lock.locktag_lockmethodid as LOCKMETHODID,
                    lockmode,
                );

                /* Gather a list of all lock holders and waiters */
                LWLockAcquire(partitionLock, LW_SHARED);
                GetLockHoldersAndWaiters(
                    locallock,
                    &raw mut lock_holders_sbuf,
                    &raw mut lock_waiters_sbuf,
                    &raw mut lockHoldersNum,
                );
                LWLockRelease(partitionLock);

                /* the int lockHoldersNum is converted to unsigned long */
                ereport!(
                    LOG,
                    errmsg!(
                        "process %d could not obtain %s on %s",
                        MyProcPid,
                        modename,
                        buf.data
                    ),
                    errdetail_log_plural!(
                        "Process holding the lock: %s, Wait queue: %s.",
                        "Processes holding the lock: %s, Wait queue: %s.",
                        lockHoldersNum as c_ulong,
                        lock_holders_sbuf.data,
                        lock_waiters_sbuf.data
                    )
                );

                pfree(buf.data as *mut c_void);
                pfree(lock_holders_sbuf.data as *mut c_void);
                pfree(lock_waiters_sbuf.data as *mut c_void);
            }
            if !locallockp.is_null() {
                *locallockp = null_mut();
            }
            return LOCKACQUIRE_NOT_AVAIL;
        } else {
            DeadLockReport();
            /* DeadLockReport() will not return */
        }
    }

    /*
     * We are now in the lock queue, or the lock was already granted.  If
     * queued, go to sleep.
     */
    if waitResult == PROC_WAIT_STATUS_WAITING {
        Assert!(!dontWait);
        PROCLOCK_PRINT!(c"LockAcquire: sleeping on lock".as_ptr(), proclock);
        LOCK_PRINT!(c"LockAcquire: sleeping on lock".as_ptr(), lock, lockmode);
        LWLockRelease(partitionLock);

        waitResult = WaitOnLock(locallock, owner);

        /*
         * NOTE: do not do any material change of state between here and
         * return.  All required changes in locktable state must have been
         * done when the lock was granted to us --- see notes in WaitOnLock.
         */

        if waitResult == PROC_WAIT_STATUS_ERROR {
            /*
             * We failed as a result of a deadlock, see CheckDeadLock(). Quit
             * now.
             */
            Assert!(!dontWait);
            DeadLockReport();
            /* DeadLockReport() will not return */
        }
    } else {
        LWLockRelease(partitionLock);
    }
    Assert!(waitResult == PROC_WAIT_STATUS_OK);

    /* The lock was granted to us.  Update the local lock entry accordingly */
    Assert!(((*proclock).holdMask & LOCKBIT_ON(lockmode)) != 0);
    GrantLockLocal(locallock, owner);

    /*
     * Lock state is fully up-to-date now; if we error out after this, no
     * special error cleanup is required.
     */
    FinishStrongLockAcquire();

    /*
     * Emit a WAL record if acquisition of this lock needs to be replayed in a
     * standby server.
     */
    if log_lock {
        /*
         * Decode the locktag back to the original values, to avoid sending
         * lots of empty bytes with every message.  See lock.h to check how a
         * locktag is defined for LOCKTAG_RELATION
         */
        LogAccessExclusiveLock((*locktag).locktag_field1, (*locktag).locktag_field2);
    }

    LOCKACQUIRE_OK
}

/*
 * Find or create LOCK and PROCLOCK objects as needed for a new lock
 * request.
 *
 * Returns the PROCLOCK object, or NULL if we failed to create the objects
 * for lack of shared memory.
 *
 * The appropriate partition lock must be held at entry, and will be
 * held at exit.
 */
unsafe fn SetupLockInTable(
    lockMethodTable: LockMethod,
    proc: *mut PGPROC,
    locktag: *const LOCKTAG,
    hashcode: uint32,
    lockmode: LOCKMODE,
) -> *mut PROCLOCK {
    pg_func!(SetupLockInTable);
    let lock: *mut LOCK;
    let proclock: *mut PROCLOCK;
    let mut proclocktag: PROCLOCKTAG = zeroed(); /* uninitialized in the C */
    let proclock_hashcode: uint32;
    let mut found: bool = false;

    /*
     * Find or create a lock with this tag.
     */
    lock = hash_search_with_hash_value(
        LockMethodLockHash,
        locktag as *const c_void,
        hashcode,
        HASH_ENTER_NULL,
        &raw mut found,
    ) as *mut LOCK;
    if lock.is_null() {
        return null_mut();
    }

    /*
     * if it's a new lock object, initialize it
     */
    if !found {
        (*lock).grantMask = 0;
        (*lock).waitMask = 0;
        dlist_init(&raw mut (*lock).procLocks);
        dclist_init(&raw mut (*lock).waitProcs);
        (*lock).nRequested = 0;
        (*lock).nGranted = 0;
        /* the int MAX_LOCKMODES is converted to size_t for the product */
        MemSet(
            &raw mut (*lock).requested,
            0,
            size_of::<c_int>() * MAX_LOCKMODES as Size,
        );
        MemSet(
            &raw mut (*lock).granted,
            0,
            size_of::<c_int>() * MAX_LOCKMODES as Size,
        );
        LOCK_PRINT!(c"LockAcquire: new".as_ptr(), lock, lockmode);
    } else {
        LOCK_PRINT!(c"LockAcquire: found".as_ptr(), lock, lockmode);
        Assert!(
            ((*lock).nRequested >= 0)
                && (*elem(&raw mut (*lock).requested, lockmode as isize) >= 0)
        );
        Assert!(
            ((*lock).nGranted >= 0) && (*elem(&raw mut (*lock).granted, lockmode as isize) >= 0)
        );
        Assert!((*lock).nGranted <= (*lock).nRequested);
    }

    /*
     * Create the hash key for the proclock table.
     */
    proclocktag.myLock = lock;
    proclocktag.myProc = proc;

    proclock_hashcode = ProcLockHashCode(&raw const proclocktag, hashcode);

    /*
     * Find or create a proclock entry with this tag
     */
    proclock = hash_search_with_hash_value(
        LockMethodProcLockHash,
        &raw const proclocktag as *const c_void,
        proclock_hashcode,
        HASH_ENTER_NULL,
        &raw mut found,
    ) as *mut PROCLOCK;
    if proclock.is_null() {
        /* Oops, not enough shmem for the proclock */
        if (*lock).nRequested == 0 {
            /*
             * There are no other requestors of this lock, so garbage-collect
             * the lock object.  We *must* do this to avoid a permanent leak
             * of shared memory, because there won't be anything to cause
             * anyone to release the lock object later.
             */
            Assert!(dlist_is_empty(&raw const (*lock).procLocks));
            if hash_search_with_hash_value(
                LockMethodLockHash,
                &raw const (*lock).tag as *const c_void,
                hashcode,
                HASH_REMOVE,
                null_mut(),
            )
            .is_null()
            {
                elog!(PANIC, "lock table corrupted");
            }
        }
        return null_mut();
    }

    /*
     * If new, initialize the new entry
     */
    if !found {
        let partition: uint32 = LockHashPartition(hashcode);

        /*
         * It might seem unsafe to access proclock->groupLeader without a
         * lock, but it's not really.  Either we are initializing a proclock
         * on our own behalf, in which case our group leader isn't changing
         * because the group leader for a process can only ever be changed by
         * the process itself; or else we are transferring a fast-path lock to
         * the main lock table, in which case that process can't change its
         * lock group leader without first releasing all of its locks (and in
         * particular the one we are currently transferring).
         */
        (*proclock).groupLeader = if !(*proc).lockGroupLeader.is_null() {
            (*proc).lockGroupLeader
        } else {
            proc
        };
        (*proclock).holdMask = 0;
        (*proclock).releaseMask = 0;
        /* Add proclock to appropriate lists */
        dlist_push_tail(&raw mut (*lock).procLocks, &raw mut (*proclock).lockLink);
        dlist_push_tail(
            (&raw mut (*proc).myProcLocks)
                .cast::<dlist_head>()
                .add(partition as usize),
            &raw mut (*proclock).procLink,
        );
        PROCLOCK_PRINT!(c"LockAcquire: new".as_ptr(), proclock);
    } else {
        PROCLOCK_PRINT!(c"LockAcquire: found".as_ptr(), proclock);
        Assert!(((*proclock).holdMask & !(*lock).grantMask) == 0);

        #[cfg(CHECK_DEADLOCK_RISK)]
        {
            /*
             * Issue warning if we already hold a lower-level lock on this object
             * and do not hold a lock of the requested level or higher. This
             * indicates a deadlock-prone coding practice (eg, we'd have a
             * deadlock if another backend were following the same code path at
             * about the same time).
             *
             * This is not enabled by default, because it may generate log entries
             * about user-level coding practices that are in fact safe in context.
             * It can be enabled to help find system-level problems.
             *
             * XXX Doing numeric comparison on the lockmodes is a hack; it'd be
             * better to use a table.  For now, though, this works.
             */
            {
                let mut i: c_int;

                i = (*lockMethodTable).numLockModes;
                while i > 0 {
                    if (*proclock).holdMask & LOCKBIT_ON(i) != 0 {
                        if i >= lockmode {
                            break; /* safe: we have a lock >= req level */
                        }
                        elog!(
                            LOG,
                            "deadlock risk: raising lock level from %s to %s on object %u/%u/%u",
                            *(*lockMethodTable).lockModeNames.offset(i as isize),
                            *(*lockMethodTable).lockModeNames.offset(lockmode as isize),
                            (*lock).tag.locktag_field1,
                            (*lock).tag.locktag_field2,
                            (*lock).tag.locktag_field3
                        );
                        break;
                    }
                    i -= 1;
                }
            }
        } /* CHECK_DEADLOCK_RISK */
    }

    /*
     * lock->nRequested and lock->requested[] count the total number of
     * requests, whether granted or waiting, so increment those immediately.
     * The other counts don't increment till we get the lock.
     */
    (*lock).nRequested = (*lock).nRequested.wrapping_add(1);
    *elem(&raw mut (*lock).requested, lockmode as isize) =
        (*elem(&raw mut (*lock).requested, lockmode as isize)).wrapping_add(1);
    Assert!(((*lock).nRequested > 0) && (*elem(&raw mut (*lock).requested, lockmode as isize) > 0));

    /*
     * We shouldn't already hold the desired lock; else locallock table is
     * broken.
     */
    if (*proclock).holdMask & LOCKBIT_ON(lockmode) != 0 {
        elog!(
            ERROR,
            "lock %s on object %u/%u/%u is already held",
            *(*lockMethodTable).lockModeNames.offset(lockmode as isize),
            (*lock).tag.locktag_field1,
            (*lock).tag.locktag_field2,
            (*lock).tag.locktag_field3
        );
    }

    proclock
}

/*
 * Check and set/reset the flag that we hold the relation extension lock.
 *
 * It is callers responsibility that this function is called after
 * acquiring/releasing the relation extension lock.
 *
 * Pass acquired as true if lock is acquired, false otherwise.
 */
#[inline(always)]
unsafe fn CheckAndSetLockHeld(locallock: *mut LOCALLOCK, acquired: bool) {
    if ASSERT_CHECKING {
        if LOCALLOCK_LOCKTAG(locallock) == LOCKTAG_RELATION_EXTEND {
            IsRelationExtensionLockHeld = acquired;
        }
    }
}

/*
 * Subroutine to free a locallock entry
 */
unsafe fn RemoveLocalLock(locallock: *mut LOCALLOCK) {
    pg_func!(RemoveLocalLock);
    let mut i: c_int;

    i = (*locallock).numLockOwners - 1;
    while i >= 0 {
        if !(*(*locallock).lockOwners.offset(i as isize))
            .owner
            .is_null()
        {
            ResourceOwnerForgetLock(
                (*(*locallock).lockOwners.offset(i as isize)).owner,
                locallock,
            );
        }
        i -= 1;
    }
    (*locallock).numLockOwners = 0;
    if !(*locallock).lockOwners.is_null() {
        pfree((*locallock).lockOwners as *mut c_void);
    }
    (*locallock).lockOwners = null_mut();

    if (*locallock).holdsStrongLockCount {
        let fasthashcode: uint32;

        fasthashcode = FastPathStrongLockHashPartition((*locallock).hashcode);

        SpinLockAcquire(&raw mut (*FastPathStrongRelationLocks).mutex);
        Assert!(read_volatile(strong_lock_count(fasthashcode)) > 0);
        write_volatile(
            strong_lock_count(fasthashcode),
            read_volatile(strong_lock_count(fasthashcode)).wrapping_sub(1),
        );
        (*locallock).holdsStrongLockCount = false;
        SpinLockRelease(&raw mut (*FastPathStrongRelationLocks).mutex);
    }

    /*
     * PERF: hash_search(LockMethodLocalHash, &locallock->tag, HASH_REMOVE),
     * with the hash value dynahash stored in the entry when locallock was
     * entered rather than computed again from the same key.
     */
    if pg_rs_hash_search_blob(
        LockMethodLocalHash,
        &raw const (*locallock).tag as *const c_void,
        pg_rs_hash_entry_hashvalue(locallock as *mut c_void),
        HASH_REMOVE,
        null_mut(),
    )
    .is_null()
    {
        elog!(WARNING, "locallock table corrupted");
    }

    /*
     * Indicate that the lock is released for certain types of locks
     */
    CheckAndSetLockHeld(locallock, false);
}

/*
 * LockCheckConflicts -- test whether requested lock conflicts
 *		with those already granted
 *
 * Returns true if conflict, false if no conflict.
 *
 * NOTES:
 *		Here's what makes this complicated: one process's locks don't
 * conflict with one another, no matter what purpose they are held for
 * (eg, session and transaction locks do not conflict).  Nor do the locks
 * of one process in a lock group conflict with those of another process in
 * the same group.  So, we must subtract off these locks when determining
 * whether the requested new lock conflicts with those already held.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LockCheckConflicts(
    lockMethodTable: LockMethod,
    lockmode: LOCKMODE,
    lock: *mut LOCK,
    proclock: *mut PROCLOCK,
) -> bool {
    pg_func!(LockCheckConflicts);
    let numLockModes: c_int = (*lockMethodTable).numLockModes;
    let myLocks: LOCKMASK;
    let conflictMask: c_int = *(*lockMethodTable).conflictTab.offset(lockmode as isize);
    /* uninitialized in the C */
    let mut conflictsRemaining: [c_int; MAX_LOCKMODES as usize] = [0; MAX_LOCKMODES as usize];
    let mut totalConflictsRemaining: c_int = 0;
    let mut proclock_iter: dlist_iter = zeroed(); /* uninitialized in the C */
    let mut i: c_int;

    /*
     * first check for global conflicts: If no locks conflict with my request,
     * then I get the lock.
     *
     * Checking for conflict: lock->grantMask represents the types of
     * currently held locks.  conflictTable[lockmode] has a bit set for each
     * type of lock that conflicts with request.   Bitwise compare tells if
     * there is a conflict.
     */
    if conflictMask & (*lock).grantMask == 0 {
        PROCLOCK_PRINT!(c"LockCheckConflicts: no conflict".as_ptr(), proclock);
        return false;
    }

    /*
     * Rats.  Something conflicts.  But it could still be my own lock, or a
     * lock held by another member of my locking group.  First, figure out how
     * many conflicts remain after subtracting out any locks I hold myself.
     */
    myLocks = (*proclock).holdMask;
    i = 1;
    while i <= numLockModes {
        if (conflictMask & LOCKBIT_ON(i)) == 0 {
            *elem(&raw mut conflictsRemaining, i as isize) = 0;
            i += 1;
            continue;
        }
        *elem(&raw mut conflictsRemaining, i as isize) =
            *elem(&raw mut (*lock).granted, i as isize);
        if myLocks & LOCKBIT_ON(i) != 0 {
            *elem(&raw mut conflictsRemaining, i as isize) =
                (*elem(&raw mut conflictsRemaining, i as isize)).wrapping_sub(1);
        }
        totalConflictsRemaining =
            totalConflictsRemaining.wrapping_add(*elem(&raw mut conflictsRemaining, i as isize));
        i += 1;
    }

    /* If no conflicts remain, we get the lock. */
    if totalConflictsRemaining == 0 {
        PROCLOCK_PRINT!(c"LockCheckConflicts: resolved (simple)".as_ptr(), proclock);
        return false;
    }

    /* If no group locking, it's definitely a conflict. */
    if (*proclock).groupLeader == MyProc && (*MyProc).lockGroupLeader.is_null() {
        Assert!((*proclock).tag.myProc == MyProc);
        PROCLOCK_PRINT!(
            c"LockCheckConflicts: conflicting (simple)".as_ptr(),
            proclock
        );
        return true;
    }

    /*
     * The relation extension lock conflict even between the group members.
     */
    if LOCK_LOCKTAG(lock) == LOCKTAG_RELATION_EXTEND {
        PROCLOCK_PRINT!(
            c"LockCheckConflicts: conflicting (group)".as_ptr(),
            proclock
        );
        return true;
    }

    /*
     * Locks held in conflicting modes by members of our own lock group are
     * not real conflicts; we can subtract those out and see if we still have
     * a conflict.  This is O(N) in the number of processes holding or
     * awaiting locks on this object.  We could improve that by making the
     * shared memory state more complex (and larger) but it doesn't seem worth
     * it.
     */
    dlist_foreach!(proclock_iter, &raw mut (*lock).procLocks, {
        let otherproclock: *mut PROCLOCK = dlist_container!(PROCLOCK, lockLink, proclock_iter.cur);

        if proclock != otherproclock
            && (*proclock).groupLeader == (*otherproclock).groupLeader
            && ((*otherproclock).holdMask & conflictMask) != 0
        {
            let intersectMask: c_int = (*otherproclock).holdMask & conflictMask;

            i = 1;
            while i <= numLockModes {
                if (intersectMask & LOCKBIT_ON(i)) != 0 {
                    if *elem(&raw mut conflictsRemaining, i as isize) <= 0 {
                        elog!(PANIC, "proclocks held do not match lock");
                    }
                    *elem(&raw mut conflictsRemaining, i as isize) =
                        (*elem(&raw mut conflictsRemaining, i as isize)).wrapping_sub(1);
                    totalConflictsRemaining = totalConflictsRemaining.wrapping_sub(1);
                }
                i += 1;
            }

            if totalConflictsRemaining == 0 {
                PROCLOCK_PRINT!(c"LockCheckConflicts: resolved (group)".as_ptr(), proclock);
                return false;
            }
        }
    });

    /* Nope, it's a real conflict. */
    PROCLOCK_PRINT!(
        c"LockCheckConflicts: conflicting (group)".as_ptr(),
        proclock
    );
    true
}

/*
 * GrantLock -- update the lock and proclock data structures to show
 *		the lock request has been granted.
 *
 * NOTE: if proc was blocked, it also needs to be removed from the wait list
 * and have its waitLock/waitProcLock fields cleared.  That's not done here.
 *
 * NOTE: the lock grant also has to be recorded in the associated LOCALLOCK
 * table entry; but since we may be awaking some other process, we can't do
 * that here; it's done by GrantLockLocal, instead.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GrantLock(lock: *mut LOCK, proclock: *mut PROCLOCK, lockmode: LOCKMODE) {
    (*lock).nGranted = (*lock).nGranted.wrapping_add(1);
    *elem(&raw mut (*lock).granted, lockmode as isize) =
        (*elem(&raw mut (*lock).granted, lockmode as isize)).wrapping_add(1);
    (*lock).grantMask |= LOCKBIT_ON(lockmode);
    if *elem(&raw mut (*lock).granted, lockmode as isize)
        == *elem(&raw mut (*lock).requested, lockmode as isize)
    {
        (*lock).waitMask &= LOCKBIT_OFF(lockmode);
    }
    (*proclock).holdMask |= LOCKBIT_ON(lockmode);
    LOCK_PRINT!(c"GrantLock".as_ptr(), lock, lockmode);
    Assert!(((*lock).nGranted > 0) && (*elem(&raw mut (*lock).granted, lockmode as isize) > 0));
    Assert!((*lock).nGranted <= (*lock).nRequested);
}

/*
 * UnGrantLock -- opposite of GrantLock.
 *
 * Updates the lock and proclock data structures to show that the lock
 * is no longer held nor requested by the current holder.
 *
 * Returns true if there were any waiters waiting on the lock that
 * should now be woken up with ProcLockWakeup.
 */
unsafe fn UnGrantLock(
    lock: *mut LOCK,
    lockmode: LOCKMODE,
    proclock: *mut PROCLOCK,
    lockMethodTable: LockMethod,
) -> bool {
    let mut wakeupNeeded: bool = false;

    Assert!(((*lock).nRequested > 0) && (*elem(&raw mut (*lock).requested, lockmode as isize) > 0));
    Assert!(((*lock).nGranted > 0) && (*elem(&raw mut (*lock).granted, lockmode as isize) > 0));
    Assert!((*lock).nGranted <= (*lock).nRequested);

    /*
     * fix the general lock stats
     */
    (*lock).nRequested = (*lock).nRequested.wrapping_sub(1);
    *elem(&raw mut (*lock).requested, lockmode as isize) =
        (*elem(&raw mut (*lock).requested, lockmode as isize)).wrapping_sub(1);
    (*lock).nGranted = (*lock).nGranted.wrapping_sub(1);
    *elem(&raw mut (*lock).granted, lockmode as isize) =
        (*elem(&raw mut (*lock).granted, lockmode as isize)).wrapping_sub(1);

    if *elem(&raw mut (*lock).granted, lockmode as isize) == 0 {
        /* change the conflict mask.  No more of this lock type. */
        (*lock).grantMask &= LOCKBIT_OFF(lockmode);
    }

    LOCK_PRINT!(c"UnGrantLock: updated".as_ptr(), lock, lockmode);

    /*
     * We need only run ProcLockWakeup if the released lock conflicts with at
     * least one of the lock types requested by waiter(s).  Otherwise whatever
     * conflict made them wait must still exist.  NOTE: before MVCC, we could
     * skip wakeup if lock->granted[lockmode] was still positive. But that's
     * not true anymore, because the remaining granted locks might belong to
     * some waiter, who could now be awakened because he doesn't conflict with
     * his own locks.
     */
    if *(*lockMethodTable).conflictTab.offset(lockmode as isize) & (*lock).waitMask != 0 {
        wakeupNeeded = true;
    }

    /*
     * Now fix the per-proclock state.
     */
    (*proclock).holdMask &= LOCKBIT_OFF(lockmode);
    PROCLOCK_PRINT!(c"UnGrantLock: updated".as_ptr(), proclock);

    wakeupNeeded
}

/*
 * CleanUpLock -- clean up after releasing a lock.  We garbage-collect the
 * proclock and lock objects if possible, and call ProcLockWakeup if there
 * are remaining requests and the caller says it's OK.  (Normally, this
 * should be called after UnGrantLock, and wakeupNeeded is the result from
 * UnGrantLock.)
 *
 * The appropriate partition lock must be held at entry, and will be
 * held at exit.
 */
unsafe fn CleanUpLock(
    lock: *mut LOCK,
    proclock: *mut PROCLOCK,
    lockMethodTable: LockMethod,
    hashcode: uint32,
    wakeupNeeded: bool,
) {
    pg_func!(CleanUpLock);

    /*
     * If this was my last hold on this lock, delete my entry in the proclock
     * table.
     */
    if (*proclock).holdMask == 0 {
        let proclock_hashcode: uint32;

        PROCLOCK_PRINT!(c"CleanUpLock: deleting".as_ptr(), proclock);
        dlist_delete(&raw mut (*proclock).lockLink);
        dlist_delete(&raw mut (*proclock).procLink);
        proclock_hashcode = ProcLockHashCode(&raw const (*proclock).tag, hashcode);
        if hash_search_with_hash_value(
            LockMethodProcLockHash,
            &raw const (*proclock).tag as *const c_void,
            proclock_hashcode,
            HASH_REMOVE,
            null_mut(),
        )
        .is_null()
        {
            elog!(PANIC, "proclock table corrupted");
        }
    }

    if (*lock).nRequested == 0 {
        /*
         * The caller just released the last lock, so garbage-collect the lock
         * object.
         */
        LOCK_PRINT!(c"CleanUpLock: deleting".as_ptr(), lock, 0);
        Assert!(dlist_is_empty(&raw const (*lock).procLocks));
        if hash_search_with_hash_value(
            LockMethodLockHash,
            &raw const (*lock).tag as *const c_void,
            hashcode,
            HASH_REMOVE,
            null_mut(),
        )
        .is_null()
        {
            elog!(PANIC, "lock table corrupted");
        }
    } else if wakeupNeeded {
        /* There are waiters on this lock, so wake them up. */
        ProcLockWakeup(lockMethodTable, lock);
    }
}

/*
 * GrantLockLocal -- update the locallock data structures to show
 *		the lock request has been granted.
 *
 * We expect that LockAcquire made sure there is room to add a new
 * ResourceOwner entry.
 */
unsafe fn GrantLockLocal(locallock: *mut LOCALLOCK, owner: ResourceOwner) {
    let lockOwners: *mut LOCALLOCKOWNER = (*locallock).lockOwners;
    let mut i: c_int;

    Assert!((*locallock).numLockOwners < (*locallock).maxLockOwners);
    /* Count the total */
    (*locallock).nLocks = (*locallock).nLocks.wrapping_add(1);
    /* Count the per-owner lock */
    i = 0;
    while i < (*locallock).numLockOwners {
        if (*lockOwners.offset(i as isize)).owner == owner {
            (*lockOwners.offset(i as isize)).nLocks =
                (*lockOwners.offset(i as isize)).nLocks.wrapping_add(1);
            return;
        }
        i += 1;
    }
    (*lockOwners.offset(i as isize)).owner = owner;
    (*lockOwners.offset(i as isize)).nLocks = 1;
    (*locallock).numLockOwners += 1;
    if !owner.is_null() {
        ResourceOwnerRememberLock(owner, locallock);
    }

    /* Indicate that the lock is acquired for certain types of locks. */
    CheckAndSetLockHeld(locallock, true);
}

/*
 * BeginStrongLockAcquire - inhibit use of fastpath for a given LOCALLOCK,
 * and arrange for error cleanup if it fails
 */
unsafe fn BeginStrongLockAcquire(locallock: *mut LOCALLOCK, fasthashcode: uint32) {
    Assert!(StrongLockInProgress.is_null());
    Assert!((*locallock).holdsStrongLockCount == false);

    /*
     * Adding to a memory location is not atomic, so we take a spinlock to
     * ensure we don't collide with someone else trying to bump the count at
     * the same time.
     *
     * XXX: It might be worth considering using an atomic fetch-and-add
     * instruction here, on architectures where that is supported.
     */

    SpinLockAcquire(&raw mut (*FastPathStrongRelationLocks).mutex);
    write_volatile(
        strong_lock_count(fasthashcode),
        read_volatile(strong_lock_count(fasthashcode)).wrapping_add(1),
    );
    (*locallock).holdsStrongLockCount = true;
    StrongLockInProgress = locallock;
    SpinLockRelease(&raw mut (*FastPathStrongRelationLocks).mutex);
}

/*
 * FinishStrongLockAcquire - cancel pending cleanup for a strong lock
 * acquisition once it's no longer needed
 */
unsafe fn FinishStrongLockAcquire() {
    StrongLockInProgress = null_mut();
}

/*
 * AbortStrongLockAcquire - undo strong lock state changes performed by
 * BeginStrongLockAcquire.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AbortStrongLockAcquire() {
    let fasthashcode: uint32;
    let locallock: *mut LOCALLOCK = StrongLockInProgress;

    if locallock.is_null() {
        return;
    }

    fasthashcode = FastPathStrongLockHashPartition((*locallock).hashcode);
    Assert!((*locallock).holdsStrongLockCount == true);
    SpinLockAcquire(&raw mut (*FastPathStrongRelationLocks).mutex);
    Assert!(read_volatile(strong_lock_count(fasthashcode)) > 0);
    write_volatile(
        strong_lock_count(fasthashcode),
        read_volatile(strong_lock_count(fasthashcode)).wrapping_sub(1),
    );
    (*locallock).holdsStrongLockCount = false;
    StrongLockInProgress = null_mut();
    SpinLockRelease(&raw mut (*FastPathStrongRelationLocks).mutex);
}

/*
 * GrantAwaitedLock -- call GrantLockLocal for the lock we are doing
 *		WaitOnLock on.
 *
 * proc.c needs this for the case where we are booted off the lock by
 * timeout, but discover that someone granted us the lock anyway.
 *
 * We could just export GrantLockLocal, but that would require including
 * resowner.h in lock.h, which creates circularity.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GrantAwaitedLock() {
    GrantLockLocal(awaitedLock, awaitedOwner);
}

/*
 * GetAwaitedLock -- Return the lock we're currently doing WaitOnLock on.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetAwaitedLock() -> *mut LOCALLOCK {
    awaitedLock
}

/*
 * ResetAwaitedLock -- Forget that we are waiting on a lock.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResetAwaitedLock() {
    awaitedLock = null_mut();
}

/*
 * MarkLockClear -- mark an acquired lock as "clear"
 *
 * This means that we know we have absorbed all sinval messages that other
 * sessions generated before we acquired this lock, and so we can confidently
 * assume we know about any catalog changes protected by this lock.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MarkLockClear(locallock: *mut LOCALLOCK) {
    pg_func!(MarkLockClear);
    Assert!((*locallock).nLocks > 0);
    (*locallock).lockCleared = true;
}

/*
 * WaitOnLock -- wait to acquire a lock
 *
 * This is a wrapper around ProcSleep, with extra tracing and bookkeeping.
 */
unsafe fn WaitOnLock(locallock: *mut LOCALLOCK, owner: ResourceOwner) -> ProcWaitStatus {
    pg_func!(WaitOnLock);
    /* uninitialized in the C; written in the PG_TRY body */
    let mut result: ProcWaitStatus = 0;
    let mut waiterrcontext: ErrorContextCallback = zeroed(); /* uninitialized in the C */

    /*
     * TRACE_POSTGRESQL_LOCK_WAIT_START(locallock->tag.lock.locktag_field1,
     *								 locallock->tag.lock.locktag_field2,
     *								 locallock->tag.lock.locktag_field3,
     *								 locallock->tag.lock.locktag_field4,
     *								 locallock->tag.lock.locktag_type,
     *								 locallock->tag.mode);
     */

    /* Setup error traceback support for ereport() */
    waiterrcontext.callback = Some(waitonlock_error_callback);
    waiterrcontext.arg = locallock as *mut c_void;
    waiterrcontext.previous = error_context_stack;
    error_context_stack = &raw mut waiterrcontext;

    /* adjust the process title to indicate that it's waiting */
    set_ps_display_suffix(c"waiting".as_ptr());

    /*
     * Record the fact that we are waiting for a lock, so that
     * LockErrorCleanup will clean up if cancel/die happens.
     */
    awaitedLock = locallock;
    awaitedOwner = owner;

    /*
     * NOTE: Think not to put any shared-state cleanup after the call to
     * ProcSleep, in either the normal or failure path.  The lock state must
     * be fully set by the lock grantor, or by CheckDeadLock if we give up
     * waiting for the lock.  This is necessary because of the possibility
     * that a cancel/die interrupt will interrupt ProcSleep after someone else
     * grants us the lock, but before we've noticed it. Hence, after granting,
     * the locktable state must fully reflect the fact that we own the lock;
     * we can't do additional work on return.
     *
     * We can and do use a PG_TRY block to try to clean up after failure, but
     * this still has a major limitation: elog(FATAL) can occur while waiting
     * (eg, a "die" interrupt), and then control won't come back here. So all
     * cleanup of essential state should happen in LockErrorCleanup, not here.
     * We can use PG_TRY to clear the "waiting" status flags, since doing that
     * is unimportant if the process exits.
     */
    let mut pg_try = PG_TRY(|| {
        result = ProcSleep(locallock);
    });
    if PG_CATCH(&mut pg_try) {
        /* In this path, awaitedLock remains set until LockErrorCleanup */

        /* reset ps display to remove the suffix */
        set_ps_display_remove_suffix();

        /* and propagate the error */
        PG_RE_THROW();
    }
    PG_END_TRY(pg_try);

    /*
     * We no longer want LockErrorCleanup to do anything.
     */
    awaitedLock = null_mut();

    /* reset ps display to remove the suffix */
    set_ps_display_remove_suffix();

    error_context_stack = waiterrcontext.previous;

    /*
     * TRACE_POSTGRESQL_LOCK_WAIT_DONE(locallock->tag.lock.locktag_field1,
     *								locallock->tag.lock.locktag_field2,
     *								locallock->tag.lock.locktag_field3,
     *								locallock->tag.lock.locktag_field4,
     *								locallock->tag.lock.locktag_type,
     *								locallock->tag.mode);
     */

    result
}

/*
 * error context callback for failures in WaitOnLock
 *
 * We report which lock was being waited on, in the same style used in
 * deadlock reports.  This helps with lock timeout errors in particular.
 */
unsafe extern "C" fn waitonlock_error_callback(arg: *mut c_void) {
    let locallock: *mut LOCALLOCK = arg as *mut LOCALLOCK;
    let tag: *const LOCKTAG = &raw const (*locallock).tag.lock;
    let mode: LOCKMODE = (*locallock).tag.mode;
    let mut locktagbuf: StringInfoData = zeroed(); /* uninitialized in the C */

    initStringInfo(&raw mut locktagbuf);
    DescribeLockTag(&raw mut locktagbuf, tag);

    errcontext!(
        "waiting for %s on %s",
        GetLockmodeName((*tag).locktag_lockmethodid as LOCKMETHODID, mode),
        locktagbuf.data
    );
}

/*
 * Remove a proc from the wait-queue it is on (caller must know it is on one).
 * This is only used when the proc has failed to get the lock, so we set its
 * waitStatus to PROC_WAIT_STATUS_ERROR.
 *
 * Appropriate partition lock must be held by caller.  Also, caller is
 * responsible for signaling the proc if needed.
 *
 * NB: this does not clean up any locallock object that may exist for the lock.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemoveFromWaitQueue(proc: *mut PGPROC, hashcode: uint32) {
    pg_func!(RemoveFromWaitQueue);
    let waitLock: *mut LOCK = (*proc).waitLock;
    let proclock: *mut PROCLOCK = (*proc).waitProcLock;
    let lockmode: LOCKMODE = (*proc).waitLockMode;
    let lockmethodid: LOCKMETHODID = LOCK_LOCKMETHOD(waitLock);

    /* Make sure proc is waiting */
    Assert!((*proc).waitStatus == PROC_WAIT_STATUS_WAITING);
    Assert!(!dlist_node_is_detached(&raw const (*proc).waitLink));
    Assert!(!waitLock.is_null());
    Assert!(!dclist_is_empty(&raw const (*waitLock).waitProcs));
    Assert!(0 < lockmethodid && (lockmethodid as usize) < LockMethods_length);

    /* Remove proc from lock's wait queue */
    dclist_delete_from_thoroughly(&raw mut (*waitLock).waitProcs, &raw mut (*proc).waitLink);

    /* Undo increments of request counts by waiting process */
    Assert!((*waitLock).nRequested > 0);
    Assert!((*waitLock).nRequested > (*(*proc).waitLock).nGranted);
    (*waitLock).nRequested = (*waitLock).nRequested.wrapping_sub(1);
    Assert!(*elem(&raw mut (*waitLock).requested, lockmode as isize) > 0);
    *elem(&raw mut (*waitLock).requested, lockmode as isize) =
        (*elem(&raw mut (*waitLock).requested, lockmode as isize)).wrapping_sub(1);
    /* don't forget to clear waitMask bit if appropriate */
    if *elem(&raw mut (*waitLock).granted, lockmode as isize)
        == *elem(&raw mut (*waitLock).requested, lockmode as isize)
    {
        (*waitLock).waitMask &= LOCKBIT_OFF(lockmode);
    }

    /* Clean up the proc's own state, and pass it the ok/fail signal */
    (*proc).waitLock = null_mut();
    (*proc).waitProcLock = null_mut();
    (*proc).waitStatus = PROC_WAIT_STATUS_ERROR;
    pg_atomic_write_u64(&raw mut (*proc).waitStart, 0);

    /*
     * Delete the proclock immediately if it represents no already-held locks.
     * (This must happen now because if the owner of the lock decides to
     * release it, and the requested/granted counts then go to zero,
     * LockRelease expects there to be no remaining proclocks.) Then see if
     * any other waiters for the lock can be woken up now.
     */
    CleanUpLock(
        waitLock,
        proclock,
        lock_method(lockmethodid as usize),
        hashcode,
        true,
    );
}

/*
 * LockRelease -- look up 'locktag' and release one 'lockmode' lock on it.
 *		Release a session lock if 'sessionLock' is true, else release a
 *		regular transaction lock.
 *
 * Side Effects: find any waiting processes that are now wakable,
 *		grant them their requested locks and awaken them.
 *		(We have to grant the lock here to avoid a race between
 *		the waking process and any new process to
 *		come along and request the lock.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LockRelease(
    locktag: *const LOCKTAG,
    lockmode: LOCKMODE,
    sessionLock: bool,
) -> bool {
    pg_func!(LockRelease);
    let lockmethodid: LOCKMETHODID = (*locktag).locktag_lockmethodid as LOCKMETHODID;
    let lockMethodTable: LockMethod;
    let mut localtag: LOCALLOCKTAG = zeroed(); /* uninitialized in the C */
    let locallock: *mut LOCALLOCK;
    let mut lock: *mut LOCK;
    let proclock: *mut PROCLOCK;
    let partitionLock: *mut LWLock;
    let wakeupNeeded: bool;

    /* the uint16 lockmethodid is promoted to int, and to size_t for lengthof */
    if lockmethodid as c_int <= 0 || lockmethodid as usize >= LockMethods_length {
        elog!(ERROR, "unrecognized lock method: %d", lockmethodid as c_int);
    }
    lockMethodTable = lock_method(lockmethodid as usize);
    if lockmode <= 0 || lockmode > (*lockMethodTable).numLockModes {
        elog!(ERROR, "unrecognized lock mode: %d", lockmode);
    }

    #[cfg(LOCK_DEBUG)]
    if LOCK_DEBUG_ENABLED(locktag) {
        elog!(
            LOG,
            "LockRelease: lock [%u,%u] %s",
            (*locktag).locktag_field1,
            (*locktag).locktag_field2,
            *(*lockMethodTable).lockModeNames.offset(lockmode as isize)
        );
    }

    /*
     * Find the LOCALLOCK entry for this lock and lockmode
     */
    MemSet(&raw mut localtag, 0, size_of::<LOCALLOCKTAG>()); /* must clear padding */
    localtag.lock = *locktag;
    localtag.mode = lockmode;

    locallock =
        local_lock_hash_search(&raw const localtag, HASH_FIND, null_mut()) as *mut LOCALLOCK;

    /*
     * let the caller print its own error message, too. Do not ereport(ERROR).
     */
    if locallock.is_null() || (*locallock).nLocks <= 0 {
        elog!(
            WARNING,
            "you don't own a lock of type %s",
            *(*lockMethodTable).lockModeNames.offset(lockmode as isize)
        );
        return false;
    }

    /*
     * Decrease the count for the resource owner.
     */
    {
        let lockOwners: *mut LOCALLOCKOWNER = (*locallock).lockOwners;
        let owner: ResourceOwner;
        let mut i: c_int;

        /* Identify owner for lock */
        if sessionLock {
            owner = null_mut();
        } else {
            owner = CurrentResourceOwner;
        }

        i = (*locallock).numLockOwners - 1;
        while i >= 0 {
            if (*lockOwners.offset(i as isize)).owner == owner {
                Assert!((*lockOwners.offset(i as isize)).nLocks > 0);
                (*lockOwners.offset(i as isize)).nLocks =
                    (*lockOwners.offset(i as isize)).nLocks.wrapping_sub(1);
                if (*lockOwners.offset(i as isize)).nLocks == 0 {
                    if !owner.is_null() {
                        ResourceOwnerForgetLock(owner, locallock);
                    }
                    /* compact out unused slot */
                    (*locallock).numLockOwners -= 1;
                    if i < (*locallock).numLockOwners {
                        *lockOwners.offset(i as isize) =
                            *lockOwners.offset((*locallock).numLockOwners as isize);
                    }
                }
                break;
            }
            i -= 1;
        }
        if i < 0 {
            /* don't release a lock belonging to another owner */
            elog!(
                WARNING,
                "you don't own a lock of type %s",
                *(*lockMethodTable).lockModeNames.offset(lockmode as isize)
            );
            return false;
        }
    }

    /*
     * Decrease the total local count.  If we're still holding the lock, we're
     * done.
     */
    (*locallock).nLocks = (*locallock).nLocks.wrapping_sub(1);

    if (*locallock).nLocks > 0 {
        return true;
    }

    /*
     * At this point we can no longer suppose we are clear of invalidation
     * messages related to this lock.  Although we'll delete the LOCALLOCK
     * object before any intentional return from this routine, it seems worth
     * the trouble to explicitly reset lockCleared right now, just in case
     * some error prevents us from deleting the LOCALLOCK.
     */
    (*locallock).lockCleared = false;

    /* Attempt fast release of any lock eligible for the fast path. */
    if EligibleForRelationFastPath(locktag, lockmode)
        && *fp_local_use_count(FAST_PATH_REL_GROUP((*locktag).locktag_field2) as usize) > 0
    {
        let released: bool;

        /*
         * We might not find the lock here, even if we originally entered it
         * here.  Another backend may have moved it to the main table.
         */
        LWLockAcquire(&raw mut (*MyProc).fpInfoLock, LW_EXCLUSIVE);
        released = FastPathUnGrantRelationLock((*locktag).locktag_field2, lockmode);
        LWLockRelease(&raw mut (*MyProc).fpInfoLock);
        if released {
            RemoveLocalLock(locallock);
            return true;
        }
    }

    /*
     * Otherwise we've got to mess with the shared lock table.
     */
    partitionLock = LockHashPartitionLock((*locallock).hashcode);

    LWLockAcquire(partitionLock, LW_EXCLUSIVE);

    /*
     * Normally, we don't need to re-find the lock or proclock, since we kept
     * their addresses in the locallock table, and they couldn't have been
     * removed while we were holding a lock on them.  But it's possible that
     * the lock was taken fast-path and has since been moved to the main hash
     * table by another backend, in which case we will need to look up the
     * objects here.  We assume the lock field is NULL if so.
     */
    lock = (*locallock).lock;
    if lock.is_null() {
        let mut proclocktag: PROCLOCKTAG = zeroed(); /* uninitialized in the C */

        Assert!(EligibleForRelationFastPath(locktag, lockmode));
        lock = hash_search_with_hash_value(
            LockMethodLockHash,
            locktag as *const c_void,
            (*locallock).hashcode,
            HASH_FIND,
            null_mut(),
        ) as *mut LOCK;
        if lock.is_null() {
            elog!(ERROR, "failed to re-find shared lock object");
        }
        (*locallock).lock = lock;

        proclocktag.myLock = lock;
        proclocktag.myProc = MyProc;
        (*locallock).proclock = hash_search(
            LockMethodProcLockHash,
            &raw const proclocktag as *const c_void,
            HASH_FIND,
            null_mut(),
        ) as *mut PROCLOCK;
        if (*locallock).proclock.is_null() {
            elog!(ERROR, "failed to re-find shared proclock object");
        }
    }
    LOCK_PRINT!(c"LockRelease: found".as_ptr(), lock, lockmode);
    proclock = (*locallock).proclock;
    PROCLOCK_PRINT!(c"LockRelease: found".as_ptr(), proclock);

    /*
     * Double-check that we are actually holding a lock of the type we want to
     * release.
     */
    if (*proclock).holdMask & LOCKBIT_ON(lockmode) == 0 {
        PROCLOCK_PRINT!(c"LockRelease: WRONGTYPE".as_ptr(), proclock);
        LWLockRelease(partitionLock);
        elog!(
            WARNING,
            "you don't own a lock of type %s",
            *(*lockMethodTable).lockModeNames.offset(lockmode as isize)
        );
        RemoveLocalLock(locallock);
        return false;
    }

    /*
     * Do the releasing.  CleanUpLock will waken any now-wakable waiters.
     */
    wakeupNeeded = UnGrantLock(lock, lockmode, proclock, lockMethodTable);

    CleanUpLock(
        lock,
        proclock,
        lockMethodTable,
        (*locallock).hashcode,
        wakeupNeeded,
    );

    LWLockRelease(partitionLock);

    RemoveLocalLock(locallock);
    true
}

/*
 * LockReleaseAll -- Release all locks of the specified lock method that
 *		are held by the current process.
 *
 * Well, not necessarily *all* locks.  The available behaviors are:
 *		allLocks == true: release all locks including session locks.
 *		allLocks == false: release all non-session locks.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LockReleaseAll(lockmethodid: LOCKMETHODID, allLocks: bool) {
    pg_func!(LockReleaseAll);
    let mut status: HASH_SEQ_STATUS = zeroed(); /* uninitialized in the C */
    let lockMethodTable: LockMethod;
    let mut i: c_int;
    let numLockModes: c_int;
    let mut locallock: *mut LOCALLOCK;
    let mut lock: *mut LOCK;
    let mut partition: c_int;
    let mut have_fast_path_lwlock: bool = false;

    /* the uint16 lockmethodid is promoted to int, and to size_t for lengthof */
    if lockmethodid as c_int <= 0 || lockmethodid as usize >= LockMethods_length {
        elog!(ERROR, "unrecognized lock method: %d", lockmethodid as c_int);
    }
    lockMethodTable = lock_method(lockmethodid as usize);

    #[cfg(LOCK_DEBUG)]
    if *(*lockMethodTable).trace_flag {
        elog!(LOG, "LockReleaseAll: lockmethod=%d", lockmethodid as c_int);
    }

    /*
     * Get rid of our fast-path VXID lock, if appropriate.  Note that this is
     * the only way that the lock we hold on our own VXID can ever get
     * released: it is always and only released when a toplevel transaction
     * ends.
     */
    if lockmethodid as c_int == DEFAULT_LOCKMETHOD {
        VirtualXactLockTableCleanup();
    }

    numLockModes = (*lockMethodTable).numLockModes;

    /*
     * First we run through the locallock table and get rid of unwanted
     * entries, then we scan the process's proclocks and get rid of those. We
     * do this separately because we may have multiple locallock entries
     * pointing to the same proclock, and we daren't end up with any dangling
     * pointers.  Fast-path locks are cleaned up during the locallock table
     * scan, though.
     */
    hash_seq_init(&raw mut status, LockMethodLocalHash);

    loop {
        locallock = hash_seq_search(&raw mut status) as *mut LOCALLOCK;
        if locallock.is_null() {
            break;
        }

        /*
         * If the LOCALLOCK entry is unused, something must've gone wrong
         * while trying to acquire this lock.  Just forget the local entry.
         */
        if (*locallock).nLocks == 0 {
            RemoveLocalLock(locallock);
            continue;
        }

        /* Ignore items that are not of the lockmethod to be removed */
        /* the uint8 and the uint16 are both promoted to int */
        if LOCALLOCK_LOCKMETHOD(locallock) as c_int != lockmethodid as c_int {
            continue;
        }

        /*
         * If we are asked to release all locks, we can just zap the entry.
         * Otherwise, must scan to see if there are session locks. We assume
         * there is at most one lockOwners entry for session locks.
         */
        if !allLocks {
            let lockOwners: *mut LOCALLOCKOWNER = (*locallock).lockOwners;

            /* If session lock is above array position 0, move it down to 0 */
            i = 0;
            while i < (*locallock).numLockOwners {
                if (*lockOwners.offset(i as isize)).owner.is_null() {
                    *lockOwners = *lockOwners.offset(i as isize);
                } else {
                    ResourceOwnerForgetLock((*lockOwners.offset(i as isize)).owner, locallock);
                }
                i += 1;
            }

            if (*locallock).numLockOwners > 0
                && (*lockOwners).owner.is_null()
                && (*lockOwners).nLocks > 0
            {
                /* Fix the locallock to show just the session locks */
                (*locallock).nLocks = (*lockOwners).nLocks;
                (*locallock).numLockOwners = 1;
                /* We aren't deleting this locallock, so done */
                continue;
            } else {
                (*locallock).numLockOwners = 0;
            }
        }

        if ASSERT_CHECKING {
            /*
             * Tuple locks are currently held only for short durations within a
             * transaction. Check that we didn't forget to release one.
             */
            if LOCALLOCK_LOCKTAG(locallock) == LOCKTAG_TUPLE && !allLocks {
                elog!(WARNING, "tuple lock held at commit");
            }
        }

        /*
         * If the lock or proclock pointers are NULL, this lock was taken via
         * the relation fast-path (and is not known to have been transferred).
         */
        if (*locallock).proclock.is_null() || (*locallock).lock.is_null() {
            let lockmode: LOCKMODE = (*locallock).tag.mode;
            let relid: Oid;

            /* Verify that a fast-path lock is what we've got. */
            if !EligibleForRelationFastPath(&raw const (*locallock).tag.lock, lockmode) {
                elog!(PANIC, "locallock table corrupted");
            }

            /*
             * If we don't currently hold the LWLock that protects our
             * fast-path data structures, we must acquire it before attempting
             * to release the lock via the fast-path.  We will continue to
             * hold the LWLock until we're done scanning the locallock table,
             * unless we hit a transferred fast-path lock.  (XXX is this
             * really such a good idea?  There could be a lot of entries ...)
             */
            if !have_fast_path_lwlock {
                LWLockAcquire(&raw mut (*MyProc).fpInfoLock, LW_EXCLUSIVE);
                have_fast_path_lwlock = true;
            }

            /* Attempt fast-path release. */
            relid = (*locallock).tag.lock.locktag_field2;
            if FastPathUnGrantRelationLock(relid, lockmode) {
                RemoveLocalLock(locallock);
                continue;
            }

            /*
             * Our lock, originally taken via the fast path, has been
             * transferred to the main lock table.  That's going to require
             * some extra work, so release our fast-path lock before starting.
             */
            LWLockRelease(&raw mut (*MyProc).fpInfoLock);
            have_fast_path_lwlock = false;

            /*
             * Now dump the lock.  We haven't got a pointer to the LOCK or
             * PROCLOCK in this case, so we have to handle this a bit
             * differently than a normal lock release.  Unfortunately, this
             * requires an extra LWLock acquire-and-release cycle on the
             * partitionLock, but hopefully it shouldn't happen often.
             */
            LockRefindAndRelease(
                lockMethodTable,
                MyProc,
                &raw mut (*locallock).tag.lock,
                lockmode,
                false,
            );
            RemoveLocalLock(locallock);
            continue;
        }

        /* Mark the proclock to show we need to release this lockmode */
        if (*locallock).nLocks > 0 {
            (*(*locallock).proclock).releaseMask |= LOCKBIT_ON((*locallock).tag.mode);
        }

        /* And remove the locallock hashtable entry */
        RemoveLocalLock(locallock);
    }

    /* Done with the fast-path data structures */
    if have_fast_path_lwlock {
        LWLockRelease(&raw mut (*MyProc).fpInfoLock);
    }

    /*
     * Now, scan each lock partition separately.
     */
    partition = 0;
    while partition < NUM_LOCK_PARTITIONS {
        let partitionLock: *mut LWLock;
        let procLocks: *mut dlist_head = (&raw mut (*MyProc).myProcLocks)
            .cast::<dlist_head>()
            .offset(partition as isize);
        let mut proclock_iter: dlist_mutable_iter = zeroed(); /* uninitialized in the C */

        partitionLock = LockHashPartitionLockByIndex(partition);

        /*
         * If the proclock list for this partition is empty, we can skip
         * acquiring the partition lock.  This optimization is trickier than
         * it looks, because another backend could be in process of adding
         * something to our proclock list due to promoting one of our
         * fast-path locks.  However, any such lock must be one that we
         * decided not to delete above, so it's okay to skip it again now;
         * we'd just decide not to delete it again.  We must, however, be
         * careful to re-fetch the list header once we've acquired the
         * partition lock, to be sure we have a valid, up-to-date pointer.
         * (There is probably no significant risk if pointer fetch/store is
         * atomic, but we don't wish to assume that.)
         *
         * XXX This argument assumes that the locallock table correctly
         * represents all of our fast-path locks.  While allLocks mode
         * guarantees to clean up all of our normal locks regardless of the
         * locallock situation, we lose that guarantee for fast-path locks.
         * This is not ideal.
         */
        if dlist_is_empty(procLocks) {
            partition += 1;
            continue; /* needn't examine this partition */
        }

        LWLockAcquire(partitionLock, LW_EXCLUSIVE);

        dlist_foreach_modify!(proclock_iter, procLocks, {
            let proclock: *mut PROCLOCK = dlist_container!(PROCLOCK, procLink, proclock_iter.cur);
            let mut wakeupNeeded: bool = false;

            Assert!((*proclock).tag.myProc == MyProc);

            lock = (*proclock).tag.myLock;

            /* Ignore items that are not of the lockmethod to be removed */
            if LOCK_LOCKMETHOD(lock) != lockmethodid {
                continue;
            }

            /*
             * In allLocks mode, force release of all locks even if locallock
             * table had problems
             */
            if allLocks {
                (*proclock).releaseMask = (*proclock).holdMask;
            } else {
                Assert!(((*proclock).releaseMask & !(*proclock).holdMask) == 0);
            }

            /*
             * Ignore items that have nothing to be released, unless they have
             * holdMask == 0 and are therefore recyclable
             */
            if (*proclock).releaseMask == 0 && (*proclock).holdMask != 0 {
                continue;
            }

            PROCLOCK_PRINT!(c"LockReleaseAll".as_ptr(), proclock);
            LOCK_PRINT!(c"LockReleaseAll".as_ptr(), lock, 0);
            Assert!((*lock).nRequested >= 0);
            Assert!((*lock).nGranted >= 0);
            Assert!((*lock).nGranted <= (*lock).nRequested);
            Assert!(((*proclock).holdMask & !(*lock).grantMask) == 0);

            /*
             * Release the previously-marked lock modes
             */
            i = 1;
            while i <= numLockModes {
                if (*proclock).releaseMask & LOCKBIT_ON(i) != 0 {
                    wakeupNeeded |= UnGrantLock(lock, i, proclock, lockMethodTable);
                }
                i += 1;
            }
            Assert!(((*lock).nRequested >= 0) && ((*lock).nGranted >= 0));
            Assert!((*lock).nGranted <= (*lock).nRequested);
            LOCK_PRINT!(c"LockReleaseAll: updated".as_ptr(), lock, 0);

            (*proclock).releaseMask = 0;

            /* CleanUpLock will wake up waiters if needed. */
            CleanUpLock(
                lock,
                proclock,
                lockMethodTable,
                LockTagHashCode(&raw const (*lock).tag),
                wakeupNeeded,
            );
        }); /* loop over PROCLOCKs within this partition */

        LWLockRelease(partitionLock);
        partition += 1;
    } /* loop over partitions */

    #[cfg(LOCK_DEBUG)]
    if *(*lockMethodTable).trace_flag {
        elog!(LOG, "LockReleaseAll done");
    }
}

/*
 * LockReleaseSession -- Release all session locks of the specified lock method
 *		that are held by the current process.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LockReleaseSession(lockmethodid: LOCKMETHODID) {
    pg_func!(LockReleaseSession);
    let mut status: HASH_SEQ_STATUS = zeroed(); /* uninitialized in the C */
    let mut locallock: *mut LOCALLOCK;

    /* the uint16 lockmethodid is promoted to int, and to size_t for lengthof */
    if lockmethodid as c_int <= 0 || lockmethodid as usize >= LockMethods_length {
        elog!(ERROR, "unrecognized lock method: %d", lockmethodid as c_int);
    }

    hash_seq_init(&raw mut status, LockMethodLocalHash);

    loop {
        locallock = hash_seq_search(&raw mut status) as *mut LOCALLOCK;
        if locallock.is_null() {
            break;
        }
        /* Ignore items that are not of the specified lock method */
        /* the uint8 and the uint16 are both promoted to int */
        if LOCALLOCK_LOCKMETHOD(locallock) as c_int != lockmethodid as c_int {
            continue;
        }

        ReleaseLockIfHeld(locallock, true);
    }
}

/*
 * LockReleaseCurrentOwner
 *		Release all locks belonging to CurrentResourceOwner
 *
 * If the caller knows what those locks are, it can pass them as an array.
 * That speeds up the call significantly, when a lot of locks are held.
 * Otherwise, pass NULL for locallocks, and we'll traverse through our hash
 * table to find them.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LockReleaseCurrentOwner(locallocks: *mut *mut LOCALLOCK, nlocks: c_int) {
    if locallocks.is_null() {
        let mut status: HASH_SEQ_STATUS = zeroed(); /* uninitialized in the C */
        let mut locallock: *mut LOCALLOCK;

        hash_seq_init(&raw mut status, LockMethodLocalHash);

        loop {
            locallock = hash_seq_search(&raw mut status) as *mut LOCALLOCK;
            if locallock.is_null() {
                break;
            }
            ReleaseLockIfHeld(locallock, false);
        }
    } else {
        let mut i: c_int;

        i = nlocks.wrapping_sub(1);
        while i >= 0 {
            ReleaseLockIfHeld(*locallocks.offset(i as isize), false);
            i -= 1;
        }
    }
}

/*
 * ReleaseLockIfHeld
 *		Release any session-level locks on this lockable object if sessionLock
 *		is true; else, release any locks held by CurrentResourceOwner.
 *
 * It is tempting to pass this a ResourceOwner pointer (or NULL for session
 * locks), but without refactoring LockRelease() we cannot support releasing
 * locks belonging to resource owners other than CurrentResourceOwner.
 * If we were to refactor, it'd be a good idea to fix it so we don't have to
 * do a hashtable lookup of the locallock, too.  However, currently this
 * function isn't used heavily enough to justify refactoring for its
 * convenience.
 */
unsafe fn ReleaseLockIfHeld(locallock: *mut LOCALLOCK, sessionLock: bool) {
    pg_func!(ReleaseLockIfHeld);
    let owner: ResourceOwner;
    let lockOwners: *mut LOCALLOCKOWNER;
    let mut i: c_int;

    /* Identify owner for lock (must match LockRelease!) */
    if sessionLock {
        owner = null_mut();
    } else {
        owner = CurrentResourceOwner;
    }

    /* Scan to see if there are any locks belonging to the target owner */
    lockOwners = (*locallock).lockOwners;
    i = (*locallock).numLockOwners - 1;
    while i >= 0 {
        if (*lockOwners.offset(i as isize)).owner == owner {
            Assert!((*lockOwners.offset(i as isize)).nLocks > 0);
            if (*lockOwners.offset(i as isize)).nLocks < (*locallock).nLocks {
                /*
                 * We will still hold this lock after forgetting this
                 * ResourceOwner.
                 */
                (*locallock).nLocks = (*locallock)
                    .nLocks
                    .wrapping_sub((*lockOwners.offset(i as isize)).nLocks);
                /* compact out unused slot */
                (*locallock).numLockOwners -= 1;
                if !owner.is_null() {
                    ResourceOwnerForgetLock(owner, locallock);
                }
                if i < (*locallock).numLockOwners {
                    *lockOwners.offset(i as isize) =
                        *lockOwners.offset((*locallock).numLockOwners as isize);
                }
            } else {
                Assert!((*lockOwners.offset(i as isize)).nLocks == (*locallock).nLocks);
                /* We want to call LockRelease just once */
                (*lockOwners.offset(i as isize)).nLocks = 1;
                (*locallock).nLocks = 1;
                if !LockRelease(
                    &raw const (*locallock).tag.lock,
                    (*locallock).tag.mode,
                    sessionLock,
                ) {
                    elog!(WARNING, "ReleaseLockIfHeld: failed??");
                }
            }
            break;
        }
        i -= 1;
    }
}

/*
 * LockReassignCurrentOwner
 *		Reassign all locks belonging to CurrentResourceOwner to belong
 *		to its parent resource owner.
 *
 * If the caller knows what those locks are, it can pass them as an array.
 * That speeds up the call significantly, when a lot of locks are held
 * (e.g pg_dump with a large schema).  Otherwise, pass NULL for locallocks,
 * and we'll traverse through our hash table to find them.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LockReassignCurrentOwner(locallocks: *mut *mut LOCALLOCK, nlocks: c_int) {
    pg_func!(LockReassignCurrentOwner);
    let parent: ResourceOwner = ResourceOwnerGetParent(CurrentResourceOwner);

    Assert!(!parent.is_null());

    if locallocks.is_null() {
        let mut status: HASH_SEQ_STATUS = zeroed(); /* uninitialized in the C */
        let mut locallock: *mut LOCALLOCK;

        hash_seq_init(&raw mut status, LockMethodLocalHash);

        loop {
            locallock = hash_seq_search(&raw mut status) as *mut LOCALLOCK;
            if locallock.is_null() {
                break;
            }
            LockReassignOwner(locallock, parent);
        }
    } else {
        let mut i: c_int;

        i = nlocks.wrapping_sub(1);
        while i >= 0 {
            LockReassignOwner(*locallocks.offset(i as isize), parent);
            i -= 1;
        }
    }
}

/*
 * Subroutine of LockReassignCurrentOwner. Reassigns a given lock belonging to
 * CurrentResourceOwner to its parent.
 */
unsafe fn LockReassignOwner(locallock: *mut LOCALLOCK, parent: ResourceOwner) {
    let lockOwners: *mut LOCALLOCKOWNER;
    let mut i: c_int;
    let mut ic: c_int = -1;
    let mut ip: c_int = -1;

    /*
     * Scan to see if there are any locks belonging to current owner or its
     * parent
     */
    lockOwners = (*locallock).lockOwners;
    i = (*locallock).numLockOwners - 1;
    while i >= 0 {
        if (*lockOwners.offset(i as isize)).owner == CurrentResourceOwner {
            ic = i;
        } else if (*lockOwners.offset(i as isize)).owner == parent {
            ip = i;
        }
        i -= 1;
    }

    if ic < 0 {
        return; /* no current locks */
    }

    if ip < 0 {
        /* Parent has no slot, so just give it the child's slot */
        (*lockOwners.offset(ic as isize)).owner = parent;
        ResourceOwnerRememberLock(parent, locallock);
    } else {
        /* Merge child's count with parent's */
        (*lockOwners.offset(ip as isize)).nLocks = (*lockOwners.offset(ip as isize))
            .nLocks
            .wrapping_add((*lockOwners.offset(ic as isize)).nLocks);
        /* compact out unused slot */
        (*locallock).numLockOwners -= 1;
        if ic < (*locallock).numLockOwners {
            *lockOwners.offset(ic as isize) =
                *lockOwners.offset((*locallock).numLockOwners as isize);
        }
    }
    ResourceOwnerForgetLock(CurrentResourceOwner, locallock);
}

/*
 * FastPathGrantRelationLock
 *		Grant lock using per-backend fast-path array, if there is space.
 */
unsafe fn FastPathGrantRelationLock(relid: Oid, lockmode: LOCKMODE) -> bool {
    pg_func!(FastPathGrantRelationLock);
    /* the int FastPathLockSlotsPerBackend() is converted to uint32 */
    let mut unused_slot: uint32 = FastPathLockSlotsPerBackend() as uint32;

    /* fast-path group the lock belongs to */
    /* the uint64 is converted to uint32 */
    let group: uint32 = FAST_PATH_REL_GROUP(relid) as uint32;

    /*
     * PERF: 19.0 scans the group's slots in order: a slot whose lock bits
     * are all zero is remembered as unused_slot (so the last such slot
     * stays remembered), and the first slot in use that holds relid gets
     * the lock mode's bit, ending the scan.  Here the group's relation OIDs
     * are compared with relid all at once (fp_relid_matches()); the first
     * matching slot in use, if any, gets the bit, and only otherwise is the
     * last slot with no bits set looked for.  Same slot, same result.  The
     * group's word of lock bits is read once: nothing else changes it
     * meanwhile, as the caller holds MyProc->fpInfoLock, which every other
     * writer takes.
     */
    let proc: *mut PGPROC = MyProc;
    let bits: uint64 = *FAST_PATH_BITS(proc, FAST_PATH_SLOT(group, 0));
    let mut matches: uint64 = fp_relid_matches(
        (*proc).fpRelId.add(FAST_PATH_SLOT(group, 0) as usize),
        relid,
    );

    /* Scan for existing entry for this relid */
    while matches != 0 {
        let i: uint32 = matches.trailing_zeros() / FP_MATCH_STRIDE;
        let f: uint32 = FAST_PATH_SLOT(group, i);

        /* FAST_PATH_GET_BITS(MyProc, f) != 0: the slot is in use */
        if (bits >> (FAST_PATH_BITS_PER_SLOT as uint32 * i)) & FAST_PATH_MASK as uint64 != 0 {
            Assert!(FAST_PATH_CHECK_LOCKMODE(proc, f, lockmode) == 0);
            FAST_PATH_SET_LOCKMODE(proc, f, lockmode);
            return true;
        }
        matches &= matches - 1;
    }

    /* the last slot with no lock bits set */
    let mut i: uint32 = FP_LOCK_SLOTS_PER_GROUP as uint32;
    while i > 0 {
        i -= 1;
        if (bits >> (FAST_PATH_BITS_PER_SLOT as uint32 * i)) & FAST_PATH_MASK as uint64 == 0 {
            unused_slot = FAST_PATH_SLOT(group, i);
            break;
        }
    }

    /* If no existing entry, use any empty slot. */
    if unused_slot < FastPathLockSlotsPerBackend() as uint32 {
        *(*proc).fpRelId.add(unused_slot as usize) = relid;
        FAST_PATH_SET_LOCKMODE(proc, unused_slot, lockmode);
        *fp_local_use_count(group as usize) = (*fp_local_use_count(group as usize)).wrapping_add(1);
        return true;
    }

    /* No existing entry, and no empty slot. */
    false
}

/*
 * The slots of a fast-path group (FP_LOCK_SLOTS_PER_GROUP relation OIDs from
 * relids on) that hold relid: one bit per slot, slot i's at bit
 * i * FP_MATCH_STRIDE, the others zero.  With vector compares on arm64 and
 * x86-64, else one slot at a time.
 */
#[cfg(target_arch = "aarch64")]
const FP_MATCH_STRIDE: uint32 = 4;
#[cfg(not(target_arch = "aarch64"))]
const FP_MATCH_STRIDE: uint32 = 1;

#[inline(always)]
unsafe fn fp_relid_matches(relids: *const Oid, relid: Oid) -> uint64 {
    const _: () = assert!(FP_LOCK_SLOTS_PER_GROUP == 16);

    #[cfg(target_arch = "aarch64")]
    {
        use core::arch::aarch64::*;

        let k = vdupq_n_u32(relid);
        let m0 = vceqq_u32(vld1q_u32(relids), k);
        let m1 = vceqq_u32(vld1q_u32(relids.add(4)), k);
        let m2 = vceqq_u32(vld1q_u32(relids.add(8)), k);
        let m3 = vceqq_u32(vld1q_u32(relids.add(12)), k);
        /* one byte per slot, 0xff where equal */
        let b = vcombine_u8(
            vmovn_u16(vcombine_u16(vmovn_u32(m0), vmovn_u32(m1))),
            vmovn_u16(vcombine_u16(vmovn_u32(m2), vmovn_u32(m3))),
        );
        /* one nibble per slot */
        let n = vshrn_n_u16::<4>(vreinterpretq_u16_u8(b));

        vget_lane_u64::<0>(vreinterpret_u64_u8(n)) & 0x1111_1111_1111_1111
    }
    #[cfg(target_arch = "x86_64")]
    {
        use core::arch::x86_64::*;

        let k = _mm_set1_epi32(relid as i32);
        let p = relids.cast::<__m128i>();
        let m0 = _mm_cmpeq_epi32(_mm_loadu_si128(p), k);
        let m1 = _mm_cmpeq_epi32(_mm_loadu_si128(p.add(1)), k);
        let m2 = _mm_cmpeq_epi32(_mm_loadu_si128(p.add(2)), k);
        let m3 = _mm_cmpeq_epi32(_mm_loadu_si128(p.add(3)), k);
        let b = _mm_packs_epi16(_mm_packs_epi32(m0, m1), _mm_packs_epi32(m2, m3));

        _mm_movemask_epi8(b) as uint16 as uint64
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    {
        let mut m: uint64 = 0;
        let mut i: usize = 0;

        while i < FP_LOCK_SLOTS_PER_GROUP as usize {
            m |= ((*relids.add(i) == relid) as uint64) << i;
            i += 1;
        }
        m
    }
}

/*
 * FastPathUnGrantRelationLock
 *		Release fast-path lock, if present.  Update backend-private local
 *		use count, while we're at it.
 */
unsafe fn FastPathUnGrantRelationLock(relid: Oid, lockmode: LOCKMODE) -> bool {
    pg_func!(FastPathUnGrantRelationLock);
    let mut result: bool = false;

    /* fast-path group the lock belongs to */
    /* the uint64 is converted to uint32 */
    let group: uint32 = FAST_PATH_REL_GROUP(relid) as uint32;

    /*
     * PERF: 19.0 scans every slot of the group, clears the lock mode's bit
     * in each slot that holds relid and has it, and counts the slots with
     * any lock bit set, each after its own bit was cleared.  Here the slots
     * that hold relid are found all at once (fp_relid_matches()), their bits
     * are cleared in a copy of the group's word, which is stored back once,
     * and the slots in use are counted from that word; as clearing a bit of
     * one slot changes no other slot, the count is the same.  Nothing else
     * reads or changes the word meanwhile, as the caller holds
     * MyProc->fpInfoLock, which every other reader and writer takes.
     */
    const _: () = assert!(FP_LOCK_SLOTS_PER_GROUP == 16 && FAST_PATH_BITS_PER_SLOT == 3);
    let proc: *mut PGPROC = MyProc;
    let word: *mut uint64 = FAST_PATH_BITS(proc, FAST_PATH_SLOT(group, 0));
    let mut bits: uint64 = *word;
    let mut matches: uint64 = fp_relid_matches(
        (*proc).fpRelId.add(FAST_PATH_SLOT(group, 0) as usize),
        relid,
    );

    while matches != 0 {
        let i: uint32 = matches.trailing_zeros() / FP_MATCH_STRIDE;
        let f: uint32 = FAST_PATH_SLOT(group, i);
        /* FAST_PATH_CHECK_LOCKMODE() and FAST_PATH_CLEAR_LOCKMODE() */
        let bit: uint64 = (1 as uint64) << FAST_PATH_BIT_POSITION(f, lockmode);

        if bits & bit != 0 {
            Assert!(!result);
            bits &= !bit;
            result = true;
            /* we continue iterating so as to update FastPathLocalUseCount */
        }
        matches &= matches - 1;
    }
    *word = bits;

    /* one bit per slot whose three bits are not all zero; 16 slots, 48 bits */
    let any: uint64 = (bits | (bits >> 1) | (bits >> 2)) & 0o1111_1111_1111_1111;
    *fp_local_use_count(group as usize) = any.count_ones() as c_int;
    result
}

/*
 * FastPathTransferRelationLocks
 *		Transfer locks matching the given lock tag from per-backend fast-path
 *		arrays to the shared hash table.
 *
 * Returns true if successful, false if ran out of shared memory.
 */
unsafe fn FastPathTransferRelationLocks(
    lockMethodTable: LockMethod,
    locktag: *const LOCKTAG,
    hashcode: uint32,
) -> bool {
    pg_func!(FastPathTransferRelationLocks);
    let partitionLock: *mut LWLock = LockHashPartitionLock(hashcode);
    let relid: Oid = (*locktag).locktag_field2;
    let mut i: uint32;

    /* fast-path group the lock belongs to */
    /* the uint64 is converted to uint32 */
    let group: uint32 = FAST_PATH_REL_GROUP(relid) as uint32;

    /*
     * Every PGPROC that can potentially hold a fast-path lock is present in
     * ProcGlobal->allProcs.  Prepared transactions are not, but any
     * outstanding fast-path locks held by prepared transactions are
     * transferred to the main lock table.
     */
    i = 0;
    while i < (*ProcGlobal).allProcCount {
        /* GetPGProcByNumber() indexes with the uint32 i, below allProcCount */
        let proc: *mut PGPROC = GetPGProcByNumber(i as ProcNumber);
        let mut j: uint32;

        LWLockAcquire(&raw mut (*proc).fpInfoLock, LW_EXCLUSIVE);

        /*
         * If the target backend isn't referencing the same database as the
         * lock, then we needn't examine the individual relation IDs at all;
         * none of them can be relevant.
         *
         * proc->databaseId is set at backend startup time and never changes
         * thereafter, so it might be safe to perform this test before
         * acquiring &proc->fpInfoLock.  In particular, it's certainly safe to
         * assume that if the target backend holds any fast-path locks, it
         * must have performed a memory-fencing operation (in particular, an
         * LWLock acquisition) since setting proc->databaseId.  However, it's
         * less clear that our backend is certain to have performed a memory
         * fencing operation since the other backend set proc->databaseId.  So
         * for now, we test it after acquiring the LWLock just to be safe.
         *
         * Also skip groups without any registered fast-path locks.
         */
        if (*proc).databaseId != (*locktag).locktag_field1
            || *(*proc).fpLockBits.add(group as usize) == 0
        {
            LWLockRelease(&raw mut (*proc).fpInfoLock);
            i += 1;
            continue;
        }

        j = 0;
        while j < FP_LOCK_SLOTS_PER_GROUP as uint32 {
            let mut lockmode: uint32;

            /* index into the whole per-backend array */
            let f: uint32 = FAST_PATH_SLOT(group, j);

            /* Look for an allocated slot matching the given relid. */
            if relid != *(*proc).fpRelId.add(f as usize) || FAST_PATH_GET_BITS(proc, f) == 0 {
                j += 1;
                continue;
            }

            /* Find or create lock object. */
            LWLockAcquire(partitionLock, LW_EXCLUSIVE);
            lockmode = FAST_PATH_LOCKNUMBER_OFFSET as uint32;
            while lockmode < (FAST_PATH_LOCKNUMBER_OFFSET + FAST_PATH_BITS_PER_SLOT) as uint32 {
                let proclock: *mut PROCLOCK;

                if FAST_PATH_CHECK_LOCKMODE(proc, f, lockmode) == 0 {
                    lockmode += 1;
                    continue;
                }
                /* the uint32 lockmode is converted to the LOCKMODE parameters */
                proclock = SetupLockInTable(
                    lockMethodTable,
                    proc,
                    locktag,
                    hashcode,
                    lockmode as LOCKMODE,
                );
                if proclock.is_null() {
                    LWLockRelease(partitionLock);
                    LWLockRelease(&raw mut (*proc).fpInfoLock);
                    return false;
                }
                GrantLock((*proclock).tag.myLock, proclock, lockmode as LOCKMODE);
                FAST_PATH_CLEAR_LOCKMODE(proc, f, lockmode);
                lockmode += 1;
            }
            LWLockRelease(partitionLock);

            /* No need to examine remaining slots. */
            break;
        }
        LWLockRelease(&raw mut (*proc).fpInfoLock);
        i += 1;
    }
    true
}

/*
 * FastPathGetRelationLockEntry
 *		Return the PROCLOCK for a lock originally taken via the fast-path,
 *		transferring it to the primary lock table if necessary.
 *
 * Note: caller takes care of updating the locallock object.
 */
unsafe fn FastPathGetRelationLockEntry(locallock: *mut LOCALLOCK) -> *mut PROCLOCK {
    pg_func!(FastPathGetRelationLockEntry);
    let lockMethodTable: LockMethod = lock_method(DEFAULT_LOCKMETHOD as usize);
    let locktag: *mut LOCKTAG = &raw mut (*locallock).tag.lock;
    let mut proclock: *mut PROCLOCK = null_mut();
    let partitionLock: *mut LWLock = LockHashPartitionLock((*locallock).hashcode);
    let relid: Oid = (*locktag).locktag_field2;
    let mut i: uint32;
    let group: uint32;

    /* fast-path group the lock belongs to */
    /* the uint64 is converted to uint32 */
    group = FAST_PATH_REL_GROUP(relid) as uint32;

    LWLockAcquire(&raw mut (*MyProc).fpInfoLock, LW_EXCLUSIVE);

    i = 0;
    while i < FP_LOCK_SLOTS_PER_GROUP as uint32 {
        let lockmode: uint32;

        /* index into the whole per-backend array */
        let f: uint32 = FAST_PATH_SLOT(group, i);

        /* Look for an allocated slot matching the given relid. */
        if relid != *(*MyProc).fpRelId.add(f as usize) || FAST_PATH_GET_BITS(MyProc, f) == 0 {
            i += 1;
            continue;
        }

        /* If we don't have a lock of the given mode, forget it! */
        /* the LOCKMODE is converted to uint32 */
        lockmode = (*locallock).tag.mode as uint32;
        if FAST_PATH_CHECK_LOCKMODE(MyProc, f, lockmode) == 0 {
            break;
        }

        /* Find or create lock object. */
        LWLockAcquire(partitionLock, LW_EXCLUSIVE);

        /* the uint32 lockmode is converted to the LOCKMODE parameters */
        proclock = SetupLockInTable(
            lockMethodTable,
            MyProc,
            locktag,
            (*locallock).hashcode,
            lockmode as LOCKMODE,
        );
        if proclock.is_null() {
            LWLockRelease(partitionLock);
            LWLockRelease(&raw mut (*MyProc).fpInfoLock);
            ereport!(
                ERROR,
                errcode(ERRCODE_OUT_OF_MEMORY),
                errmsg!("out of shared memory"),
                errhint!(
                    "You might need to increase \"%s\".",
                    c"max_locks_per_transaction".as_ptr()
                )
            );
        }
        GrantLock((*proclock).tag.myLock, proclock, lockmode as LOCKMODE);
        FAST_PATH_CLEAR_LOCKMODE(MyProc, f, lockmode);

        LWLockRelease(partitionLock);

        /* No need to examine remaining slots. */
        break;
    }

    LWLockRelease(&raw mut (*MyProc).fpInfoLock);

    /* Lock may have already been transferred by some other backend. */
    if proclock.is_null() {
        let lock: *mut LOCK;
        let mut proclocktag: PROCLOCKTAG = zeroed(); /* uninitialized in the C */
        let proclock_hashcode: uint32;

        LWLockAcquire(partitionLock, LW_SHARED);

        lock = hash_search_with_hash_value(
            LockMethodLockHash,
            locktag as *const c_void,
            (*locallock).hashcode,
            HASH_FIND,
            null_mut(),
        ) as *mut LOCK;
        if lock.is_null() {
            elog!(ERROR, "failed to re-find shared lock object");
        }

        proclocktag.myLock = lock;
        proclocktag.myProc = MyProc;

        proclock_hashcode = ProcLockHashCode(&raw const proclocktag, (*locallock).hashcode);
        proclock = hash_search_with_hash_value(
            LockMethodProcLockHash,
            &raw const proclocktag as *const c_void,
            proclock_hashcode,
            HASH_FIND,
            null_mut(),
        ) as *mut PROCLOCK;
        if proclock.is_null() {
            elog!(ERROR, "failed to re-find shared proclock object");
        }
        LWLockRelease(partitionLock);
    }

    proclock
}

/*
 * GetLockConflicts
 *		Get an array of VirtualTransactionIds of xacts currently holding locks
 *		that would conflict with the specified lock/lockmode.
 *		xacts merely awaiting such a lock are NOT reported.
 *
 * The result array is palloc'd and is terminated with an invalid VXID.
 * *countp, if not null, is updated to the number of items set.
 *
 * Of course, the result could be out of date by the time it's returned, so
 * use of this function has to be thought about carefully.  Similarly, a
 * PGPROC with no "lxid" will be considered non-conflicting regardless of any
 * lock it holds.  Existing callers don't care about a locker after that
 * locker's pg_xact updates complete.  CommitTransaction() clears "lxid" after
 * pg_xact updates and before releasing locks.
 *
 * Note we never include the current xact's vxid in the result array,
 * since an xact never blocks itself.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetLockConflicts(
    locktag: *const LOCKTAG,
    lockmode: LOCKMODE,
    countp: *mut c_int,
) -> *mut VirtualTransactionId {
    pg_func!(GetLockConflicts);
    static mut vxids: *mut VirtualTransactionId = null_mut();
    let lockmethodid: LOCKMETHODID = (*locktag).locktag_lockmethodid as LOCKMETHODID;
    let lockMethodTable: LockMethod;
    let lock: *mut LOCK;
    let conflictMask: LOCKMASK;
    let mut proclock_iter: dlist_iter = zeroed(); /* uninitialized in the C */
    let mut proclock: *mut PROCLOCK;
    let hashcode: uint32;
    let partitionLock: *mut LWLock;
    let mut count: c_int = 0;
    let fast_count: c_int;

    /* the uint16 lockmethodid is promoted to int, and to size_t for lengthof */
    if lockmethodid as c_int <= 0 || lockmethodid as usize >= LockMethods_length {
        elog!(ERROR, "unrecognized lock method: %d", lockmethodid as c_int);
    }
    lockMethodTable = lock_method(lockmethodid as usize);
    if lockmode <= 0 || lockmode > (*lockMethodTable).numLockModes {
        elog!(ERROR, "unrecognized lock mode: %d", lockmode);
    }

    /*
     * Allocate memory to store results, and fill with InvalidVXID.  We only
     * need enough space for MaxBackends + max_prepared_xacts + a terminator.
     * InHotStandby allocate once in TopMemoryContext.
     */
    if InHotStandby() {
        if vxids.is_null() {
            /* the int count is converted to size_t for the product */
            vxids = MemoryContextAlloc(
                TopMemoryContext,
                size_of::<VirtualTransactionId>().wrapping_mul(
                    MaxBackends.wrapping_add(max_prepared_xacts).wrapping_add(1) as Size,
                ),
            ) as *mut VirtualTransactionId;
        }
    } else {
        /* the int count is converted to size_t */
        vxids = palloc0_array::<VirtualTransactionId>(
            MaxBackends.wrapping_add(max_prepared_xacts).wrapping_add(1) as Size,
        );
    }

    /* Compute hash code and partition lock, and look up conflicting modes. */
    hashcode = LockTagHashCode(locktag);
    partitionLock = LockHashPartitionLock(hashcode);
    conflictMask = *(*lockMethodTable).conflictTab.offset(lockmode as isize);

    /*
     * Fast path locks might not have been entered in the primary lock table.
     * If the lock we're dealing with could conflict with such a lock, we must
     * examine each backend's fast-path array for conflicts.
     */
    if ConflictsWithRelationFastPath(locktag, lockmode) {
        let mut i: c_int;
        let relid: Oid = (*locktag).locktag_field2;
        let mut vxid: VirtualTransactionId = zeroed(); /* uninitialized in the C */

        /* fast-path group the lock belongs to */
        /* the uint64 is converted to uint32 */
        let group: uint32 = FAST_PATH_REL_GROUP(relid) as uint32;

        /*
         * Iterate over relevant PGPROCs.  Anything held by a prepared
         * transaction will have been transferred to the primary lock table,
         * so we need not worry about those.  This is all a bit fuzzy, because
         * new locks could be taken after we've visited a particular
         * partition, but the callers had better be prepared to deal with that
         * anyway, since the locks could equally well be taken between the
         * time we return the value and the time the caller does something
         * with it.
         */
        i = 0;
        /* the int i is converted to uint32 for the comparison */
        while (i as uint32) < (*ProcGlobal).allProcCount {
            let proc: *mut PGPROC = GetPGProcByNumber(i);
            let mut j: uint32;

            /* A backend never blocks itself */
            if proc == MyProc {
                i += 1;
                continue;
            }

            LWLockAcquire(&raw mut (*proc).fpInfoLock, LW_SHARED);

            /*
             * If the target backend isn't referencing the same database as
             * the lock, then we needn't examine the individual relation IDs
             * at all; none of them can be relevant.
             *
             * See FastPathTransferRelationLocks() for discussion of why we do
             * this test after acquiring the lock.
             *
             * Also skip groups without any registered fast-path locks.
             */
            if (*proc).databaseId != (*locktag).locktag_field1
                || *(*proc).fpLockBits.add(group as usize) == 0
            {
                LWLockRelease(&raw mut (*proc).fpInfoLock);
                i += 1;
                continue;
            }

            j = 0;
            while j < FP_LOCK_SLOTS_PER_GROUP as uint32 {
                let mut lockmask: uint32;

                /* index into the whole per-backend array */
                let f: uint32 = FAST_PATH_SLOT(group, j);

                /* Look for an allocated slot matching the given relid. */
                if relid != *(*proc).fpRelId.add(f as usize) {
                    j += 1;
                    continue;
                }
                /* the uint64 is converted to uint32 */
                lockmask = FAST_PATH_GET_BITS(proc, f) as uint32;
                if lockmask == 0 {
                    j += 1;
                    continue;
                }
                lockmask <<= FAST_PATH_LOCKNUMBER_OFFSET;

                /*
                 * There can only be one entry per relation, so if we found it
                 * and it doesn't conflict, we can skip the rest of the slots.
                 */
                /* the int conflictMask is converted to uint32 */
                if (lockmask & conflictMask as uint32) == 0 {
                    break;
                }

                /* Conflict! */
                GET_VXID_FROM_PGPROC(&raw mut vxid, proc);

                if VirtualTransactionIdIsValid(vxid) {
                    *vxids.offset(count as isize) = vxid;
                    count += 1;
                }
                /* else, xact already committed or aborted */

                /* No need to examine remaining slots. */
                break;
            }

            LWLockRelease(&raw mut (*proc).fpInfoLock);
            i += 1;
        }
    }

    /* Remember how many fast-path conflicts we found. */
    fast_count = count;

    /*
     * Look up the lock object matching the tag.
     */
    LWLockAcquire(partitionLock, LW_SHARED);

    lock = hash_search_with_hash_value(
        LockMethodLockHash,
        locktag as *const c_void,
        hashcode,
        HASH_FIND,
        null_mut(),
    ) as *mut LOCK;
    if lock.is_null() {
        /*
         * If the lock object doesn't exist, there is nothing holding a lock
         * on this lockable object.
         */
        LWLockRelease(partitionLock);
        (*vxids.offset(count as isize)).procNumber = INVALID_PROC_NUMBER as ProcNumber;
        (*vxids.offset(count as isize)).localTransactionId =
            InvalidLocalTransactionId as LocalTransactionId;
        if !countp.is_null() {
            *countp = count;
        }
        return vxids;
    }

    /*
     * Examine each existing holder (or awaiter) of the lock.
     */
    dlist_foreach!(proclock_iter, &raw mut (*lock).procLocks, {
        proclock = dlist_container!(PROCLOCK, lockLink, proclock_iter.cur);

        if conflictMask & (*proclock).holdMask != 0 {
            let proc: *mut PGPROC = (*proclock).tag.myProc;

            /* A backend never blocks itself */
            if proc != MyProc {
                let mut vxid: VirtualTransactionId = zeroed(); /* uninitialized in the C */

                GET_VXID_FROM_PGPROC(&raw mut vxid, proc);

                if VirtualTransactionIdIsValid(vxid) {
                    let mut i: c_int;

                    /* Avoid duplicate entries. */
                    i = 0;
                    while i < fast_count {
                        if VirtualTransactionIdEquals(*vxids.offset(i as isize), vxid) {
                            break;
                        }
                        i += 1;
                    }
                    if i >= fast_count {
                        *vxids.offset(count as isize) = vxid;
                        count += 1;
                    }
                }
                /* else, xact already committed or aborted */
            }
        }
    });

    LWLockRelease(partitionLock);

    if count > MaxBackends.wrapping_add(max_prepared_xacts) {
        /* should never happen */
        elog!(PANIC, "too many conflicting locks found");
    }

    (*vxids.offset(count as isize)).procNumber = INVALID_PROC_NUMBER as ProcNumber;
    (*vxids.offset(count as isize)).localTransactionId =
        InvalidLocalTransactionId as LocalTransactionId;
    if !countp.is_null() {
        *countp = count;
    }
    vxids
}

/*
 * Find a lock in the shared lock table and release it.  It is the caller's
 * responsibility to verify that this is a sane thing to do.  (For example, it
 * would be bad to release a lock here if there might still be a LOCALLOCK
 * object with pointers to it.)
 *
 * We currently use this in two situations: first, to release locks held by
 * prepared transactions on commit (see lock_twophase_postcommit); and second,
 * to release locks taken via the fast-path, transferred to the main hash
 * table, and then released (see LockReleaseAll).
 */
unsafe fn LockRefindAndRelease(
    lockMethodTable: LockMethod,
    proc: *mut PGPROC,
    locktag: *mut LOCKTAG,
    lockmode: LOCKMODE,
    decrement_strong_lock_count: bool,
) {
    pg_func!(LockRefindAndRelease);
    let lock: *mut LOCK;
    let proclock: *mut PROCLOCK;
    let mut proclocktag: PROCLOCKTAG = zeroed(); /* uninitialized in the C */
    let hashcode: uint32;
    let proclock_hashcode: uint32;
    let partitionLock: *mut LWLock;
    let wakeupNeeded: bool;

    hashcode = LockTagHashCode(locktag);
    partitionLock = LockHashPartitionLock(hashcode);

    LWLockAcquire(partitionLock, LW_EXCLUSIVE);

    /*
     * Re-find the lock object (it had better be there).
     */
    lock = hash_search_with_hash_value(
        LockMethodLockHash,
        locktag as *const c_void,
        hashcode,
        HASH_FIND,
        null_mut(),
    ) as *mut LOCK;
    if lock.is_null() {
        elog!(PANIC, "failed to re-find shared lock object");
    }

    /*
     * Re-find the proclock object (ditto).
     */
    proclocktag.myLock = lock;
    proclocktag.myProc = proc;

    proclock_hashcode = ProcLockHashCode(&raw const proclocktag, hashcode);

    proclock = hash_search_with_hash_value(
        LockMethodProcLockHash,
        &raw const proclocktag as *const c_void,
        proclock_hashcode,
        HASH_FIND,
        null_mut(),
    ) as *mut PROCLOCK;
    if proclock.is_null() {
        elog!(PANIC, "failed to re-find shared proclock object");
    }

    /*
     * Double-check that we are actually holding a lock of the type we want to
     * release.
     */
    if (*proclock).holdMask & LOCKBIT_ON(lockmode) == 0 {
        PROCLOCK_PRINT!(c"lock_twophase_postcommit: WRONGTYPE".as_ptr(), proclock);
        LWLockRelease(partitionLock);
        elog!(
            WARNING,
            "you don't own a lock of type %s",
            *(*lockMethodTable).lockModeNames.offset(lockmode as isize)
        );
        return;
    }

    /*
     * Do the releasing.  CleanUpLock will waken any now-wakable waiters.
     */
    wakeupNeeded = UnGrantLock(lock, lockmode, proclock, lockMethodTable);

    CleanUpLock(lock, proclock, lockMethodTable, hashcode, wakeupNeeded);

    LWLockRelease(partitionLock);

    /*
     * Decrement strong lock count.  This logic is needed only for 2PC.
     */
    if decrement_strong_lock_count && ConflictsWithRelationFastPath(locktag, lockmode) {
        let fasthashcode: uint32 = FastPathStrongLockHashPartition(hashcode);

        SpinLockAcquire(&raw mut (*FastPathStrongRelationLocks).mutex);
        Assert!(read_volatile(strong_lock_count(fasthashcode)) > 0);
        write_volatile(
            strong_lock_count(fasthashcode),
            read_volatile(strong_lock_count(fasthashcode)).wrapping_sub(1),
        );
        SpinLockRelease(&raw mut (*FastPathStrongRelationLocks).mutex);
    }
}

/*
 * CheckForSessionAndXactLocks
 *		Check to see if transaction holds both session-level and xact-level
 *		locks on the same object; if so, throw an error.
 *
 * If we have both session- and transaction-level locks on the same object,
 * PREPARE TRANSACTION must fail.  This should never happen with regular
 * locks, since we only take those at session level in some special operations
 * like VACUUM.  It's possible to hit this with advisory locks, though.
 *
 * It would be nice if we could keep the session hold and give away the
 * transactional hold to the prepared xact.  However, that would require two
 * PROCLOCK objects, and we cannot be sure that another PROCLOCK will be
 * available when it comes time for PostPrepare_Locks to do the deed.
 * So for now, we error out while we can still do so safely.
 *
 * Since the LOCALLOCK table stores a separate entry for each lockmode,
 * we can't implement this check by examining LOCALLOCK entries in isolation.
 * We must build a transient hashtable that is indexed by locktag only.
 */
unsafe fn CheckForSessionAndXactLocks() {
    pg_func!(CheckForSessionAndXactLocks);

    #[repr(C)]
    struct PerLockTagEntry {
        lock: LOCKTAG,  /* identifies the lockable object */
        sessLock: bool, /* is any lockmode held at session level? */
        xactLock: bool, /* is any lockmode held at xact level? */
    }

    /* the layout of the C's struct (checked against the C with sizeof/offsetof) */
    const _: () = assert!(size_of::<PerLockTagEntry>() == 20);
    const _: () = assert!(offset_of!(PerLockTagEntry, lock) == 0);
    const _: () = assert!(offset_of!(PerLockTagEntry, sessLock) == 16);
    const _: () = assert!(offset_of!(PerLockTagEntry, xactLock) == 17);

    let mut hash_ctl: HASHCTL = zeroed(); /* uninitialized in the C */
    let lockhtab: *mut HTAB;
    let mut status: HASH_SEQ_STATUS = zeroed(); /* uninitialized in the C */
    let mut locallock: *mut LOCALLOCK;

    /* Create a local hash table keyed by LOCKTAG only */
    hash_ctl.keysize = size_of::<LOCKTAG>();
    hash_ctl.entrysize = size_of::<PerLockTagEntry>();
    hash_ctl.hcxt = CurrentMemoryContext;

    lockhtab = hash_create(
        c"CheckForSessionAndXactLocks table".as_ptr(),
        256, /* arbitrary initial size */
        &raw mut hash_ctl,
        HASH_ELEM | HASH_BLOBS | HASH_CONTEXT,
    );

    /* Scan local lock table to find entries for each LOCKTAG */
    hash_seq_init(&raw mut status, LockMethodLocalHash);

    loop {
        locallock = hash_seq_search(&raw mut status) as *mut LOCALLOCK;
        if locallock.is_null() {
            break;
        }
        let lockOwners: *mut LOCALLOCKOWNER = (*locallock).lockOwners;
        let hentry: *mut PerLockTagEntry;
        let mut found: bool = false;
        let mut i: c_int;

        /*
         * Ignore VXID locks.  We don't want those to be held by prepared
         * transactions, since they aren't meaningful after a restart.
         */
        if (*locallock).tag.lock.locktag_type as LockTagType == LOCKTAG_VIRTUALTRANSACTION {
            continue;
        }

        /* Ignore it if we don't actually hold the lock */
        if (*locallock).nLocks <= 0 {
            continue;
        }

        /* Otherwise, find or make an entry in lockhtab */
        hentry = hash_search(
            lockhtab,
            &raw const (*locallock).tag.lock as *const c_void,
            HASH_ENTER,
            &raw mut found,
        ) as *mut PerLockTagEntry;
        if !found {
            /* initialize, if newly created */
            (*hentry).xactLock = false;
            (*hentry).sessLock = (*hentry).xactLock;
        }

        /* Scan to see if we hold lock at session or xact level or both */
        i = (*locallock).numLockOwners - 1;
        while i >= 0 {
            if (*lockOwners.offset(i as isize)).owner.is_null() {
                (*hentry).sessLock = true;
            } else {
                (*hentry).xactLock = true;
            }
            i -= 1;
        }

        /*
         * We can throw error immediately when we see both types of locks; no
         * need to wait around to see if there are more violations.
         */
        if (*hentry).sessLock && (*hentry).xactLock {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "cannot PREPARE while holding both session-level and transaction-level locks on the same object"
                )
            );
        }
    }

    /* Success, so clean up */
    hash_destroy(lockhtab);
}

/*
 * AtPrepare_Locks
 *		Do the preparatory work for a PREPARE: make 2PC state file records
 *		for all locks currently held.
 *
 * Session-level locks are ignored, as are VXID locks.
 *
 * For the most part, we don't need to touch shared memory for this ---
 * all the necessary state information is in the locallock table.
 * Fast-path locks are an exception, however: we move any such locks to
 * the main table before allowing PREPARE TRANSACTION to succeed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtPrepare_Locks() {
    pg_func!(AtPrepare_Locks);
    let mut status: HASH_SEQ_STATUS = zeroed(); /* uninitialized in the C */
    let mut locallock: *mut LOCALLOCK;

    /* First, verify there aren't locks of both xact and session level */
    CheckForSessionAndXactLocks();

    /* Now do the per-locallock cleanup work */
    hash_seq_init(&raw mut status, LockMethodLocalHash);

    loop {
        locallock = hash_seq_search(&raw mut status) as *mut LOCALLOCK;
        if locallock.is_null() {
            break;
        }
        let mut record: TwoPhaseLockRecord = zeroed(); /* uninitialized in the C */
        let lockOwners: *mut LOCALLOCKOWNER = (*locallock).lockOwners;
        let mut haveSessionLock: bool;
        let mut haveXactLock: bool;
        let mut i: c_int;

        /*
         * Ignore VXID locks.  We don't want those to be held by prepared
         * transactions, since they aren't meaningful after a restart.
         */
        if (*locallock).tag.lock.locktag_type as LockTagType == LOCKTAG_VIRTUALTRANSACTION {
            continue;
        }

        /* Ignore it if we don't actually hold the lock */
        if (*locallock).nLocks <= 0 {
            continue;
        }

        /* Scan to see whether we hold it at session or transaction level */
        haveXactLock = false;
        haveSessionLock = haveXactLock;
        i = (*locallock).numLockOwners - 1;
        while i >= 0 {
            if (*lockOwners.offset(i as isize)).owner.is_null() {
                haveSessionLock = true;
            } else {
                haveXactLock = true;
            }
            i -= 1;
        }

        /* Ignore it if we have only session lock */
        if !haveXactLock {
            continue;
        }

        /* This can't happen, because we already checked it */
        if haveSessionLock {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "cannot PREPARE while holding both session-level and transaction-level locks on the same object"
                )
            );
        }

        /*
         * If the local lock was taken via the fast-path, we need to move it
         * to the primary lock table, or just get a pointer to the existing
         * primary lock table entry if by chance it's already been
         * transferred.
         */
        if (*locallock).proclock.is_null() {
            (*locallock).proclock = FastPathGetRelationLockEntry(locallock);
            (*locallock).lock = (*(*locallock).proclock).tag.myLock;
        }

        /*
         * Arrange to not release any strong lock count held by this lock
         * entry.  We must retain the count until the prepared transaction is
         * committed or rolled back.
         */
        (*locallock).holdsStrongLockCount = false;

        /*
         * Create a 2PC record.
         */
        memcpy(
            &raw mut record.locktag as *mut c_void,
            &raw const (*locallock).tag.lock as *const c_void,
            size_of::<LOCKTAG>() as _,
        );
        record.lockmode = (*locallock).tag.mode;

        /* the int TWOPHASE_RM_LOCK_ID and the size_t size are converted */
        RegisterTwoPhaseRecord(
            TWOPHASE_RM_LOCK_ID as TwoPhaseRmgrId,
            0,
            &raw const record as *const c_void,
            size_of::<TwoPhaseLockRecord>() as uint32,
        );
    }
}

/*
 * PostPrepare_Locks
 *		Clean up after successful PREPARE
 *
 * Here, we want to transfer ownership of our locks to a dummy PGPROC
 * that's now associated with the prepared transaction, and we want to
 * clean out the corresponding entries in the LOCALLOCK table.
 *
 * Note: by removing the LOCALLOCK entries, we are leaving dangling
 * pointers in the transaction's resource owner.  This is OK at the
 * moment since resowner.c doesn't try to free locks retail at a toplevel
 * transaction commit or abort.  We could alternatively zero out nLocks
 * and leave the LOCALLOCK entries to be garbage-collected by LockReleaseAll,
 * but that probably costs more cycles.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PostPrepare_Locks(fxid: FullTransactionId) {
    pg_func!(PostPrepare_Locks);
    let newproc: *mut PGPROC = TwoPhaseGetDummyProc(fxid, false);
    let mut status: HASH_SEQ_STATUS = zeroed(); /* uninitialized in the C */
    let mut locallock: *mut LOCALLOCK;
    let mut lock: *mut LOCK;
    let mut proclock: *mut PROCLOCK;
    let mut proclocktag: PROCLOCKTAG = zeroed(); /* uninitialized in the C */
    let mut partition: c_int;

    /* Can't prepare a lock group follower. */
    Assert!((*MyProc).lockGroupLeader.is_null() || (*MyProc).lockGroupLeader == MyProc);

    /* This is a critical section: any error means big trouble */
    START_CRIT_SECTION();

    /*
     * First we run through the locallock table and get rid of unwanted
     * entries, then we scan the process's proclocks and transfer them to the
     * target proc.
     *
     * We do this separately because we may have multiple locallock entries
     * pointing to the same proclock, and we daren't end up with any dangling
     * pointers.
     */
    hash_seq_init(&raw mut status, LockMethodLocalHash);

    loop {
        locallock = hash_seq_search(&raw mut status) as *mut LOCALLOCK;
        if locallock.is_null() {
            break;
        }
        let lockOwners: *mut LOCALLOCKOWNER = (*locallock).lockOwners;
        let mut haveSessionLock: bool;
        let mut haveXactLock: bool;
        let mut i: c_int;

        if (*locallock).proclock.is_null() || (*locallock).lock.is_null() {
            /*
             * We must've run out of shared memory while trying to set up this
             * lock.  Just forget the local entry.
             */
            Assert!((*locallock).nLocks == 0);
            RemoveLocalLock(locallock);
            continue;
        }

        /* Ignore VXID locks */
        if (*locallock).tag.lock.locktag_type as LockTagType == LOCKTAG_VIRTUALTRANSACTION {
            continue;
        }

        /* Scan to see whether we hold it at session or transaction level */
        haveXactLock = false;
        haveSessionLock = haveXactLock;
        i = (*locallock).numLockOwners - 1;
        while i >= 0 {
            if (*lockOwners.offset(i as isize)).owner.is_null() {
                haveSessionLock = true;
            } else {
                haveXactLock = true;
            }
            i -= 1;
        }

        /* Ignore it if we have only session lock */
        if !haveXactLock {
            continue;
        }

        /* This can't happen, because we already checked it */
        if haveSessionLock {
            ereport!(
                PANIC,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "cannot PREPARE while holding both session-level and transaction-level locks on the same object"
                )
            );
        }

        /* Mark the proclock to show we need to release this lockmode */
        if (*locallock).nLocks > 0 {
            (*(*locallock).proclock).releaseMask |= LOCKBIT_ON((*locallock).tag.mode);
        }

        /* And remove the locallock hashtable entry */
        RemoveLocalLock(locallock);
    }

    /*
     * Now, scan each lock partition separately.
     */
    partition = 0;
    while partition < NUM_LOCK_PARTITIONS {
        let partitionLock: *mut LWLock;
        let procLocks: *mut dlist_head = (&raw mut (*MyProc).myProcLocks)
            .cast::<dlist_head>()
            .offset(partition as isize);
        let mut proclock_iter: dlist_mutable_iter = zeroed(); /* uninitialized in the C */

        partitionLock = LockHashPartitionLockByIndex(partition);

        /*
         * If the proclock list for this partition is empty, we can skip
         * acquiring the partition lock.  This optimization is safer than the
         * situation in LockReleaseAll, because we got rid of any fast-path
         * locks during AtPrepare_Locks, so there cannot be any case where
         * another backend is adding something to our lists now.  For safety,
         * though, we code this the same way as in LockReleaseAll.
         */
        if dlist_is_empty(procLocks) {
            partition += 1;
            continue; /* needn't examine this partition */
        }

        LWLockAcquire(partitionLock, LW_EXCLUSIVE);

        dlist_foreach_modify!(proclock_iter, procLocks, {
            proclock = dlist_container!(PROCLOCK, procLink, proclock_iter.cur);

            Assert!((*proclock).tag.myProc == MyProc);

            lock = (*proclock).tag.myLock;

            /* Ignore VXID locks */
            if (*lock).tag.locktag_type as LockTagType == LOCKTAG_VIRTUALTRANSACTION {
                continue;
            }

            PROCLOCK_PRINT!(c"PostPrepare_Locks".as_ptr(), proclock);
            LOCK_PRINT!(c"PostPrepare_Locks".as_ptr(), lock, 0);
            Assert!((*lock).nRequested >= 0);
            Assert!((*lock).nGranted >= 0);
            Assert!((*lock).nGranted <= (*lock).nRequested);
            Assert!(((*proclock).holdMask & !(*lock).grantMask) == 0);

            /* Ignore it if nothing to release (must be a session lock) */
            if (*proclock).releaseMask == 0 {
                continue;
            }

            /* Else we should be releasing all locks */
            if (*proclock).releaseMask != (*proclock).holdMask {
                elog!(PANIC, "we seem to have dropped a bit somewhere");
            }

            /*
             * We cannot simply modify proclock->tag.myProc to reassign
             * ownership of the lock, because that's part of the hash key and
             * the proclock would then be in the wrong hash chain.  Instead
             * use hash_update_hash_key.  (We used to create a new hash entry,
             * but that risks out-of-memory failure if other processes are
             * busy making proclocks too.)	We must unlink the proclock from
             * our procLink chain and put it into the new proc's chain, too.
             *
             * Note: the updated proclock hash key will still belong to the
             * same hash partition, cf proclock_hash().  So the partition lock
             * we already hold is sufficient for this.
             */
            dlist_delete(&raw mut (*proclock).procLink);

            /*
             * Create the new hash key for the proclock.
             */
            proclocktag.myLock = lock;
            proclocktag.myProc = newproc;

            /*
             * Update groupLeader pointer to point to the new proc.  (We'd
             * better not be a member of somebody else's lock group!)
             */
            Assert!((*proclock).groupLeader == (*proclock).tag.myProc);
            (*proclock).groupLeader = newproc;

            /*
             * Update the proclock.  We should not find any existing entry for
             * the same hash key, since there can be only one entry for any
             * given lock with my own proc.
             */
            if !hash_update_hash_key(
                LockMethodProcLockHash,
                proclock as *mut c_void,
                &raw const proclocktag as *const c_void,
            ) {
                elog!(
                    PANIC,
                    "duplicate entry found while reassigning a prepared transaction's locks"
                );
            }

            /* Re-link into the new proc's proclock list */
            dlist_push_tail(
                (&raw mut (*newproc).myProcLocks)
                    .cast::<dlist_head>()
                    .offset(partition as isize),
                &raw mut (*proclock).procLink,
            );

            PROCLOCK_PRINT!(c"PostPrepare_Locks: updated".as_ptr(), proclock);
        }); /* loop over PROCLOCKs within this partition */

        LWLockRelease(partitionLock);
        partition += 1;
    } /* loop over partitions */

    END_CRIT_SECTION();
}

/*
 * GetLockStatusData - Return a summary of the lock manager's internal
 * status, for use in a user-level reporting function.
 *
 * The return data consists of an array of LockInstanceData objects,
 * which are a lightly abstracted version of the PROCLOCK data structures,
 * i.e. there is one entry for each unique lock and interested PGPROC.
 * It is the caller's responsibility to match up related items (such as
 * references to the same lockable object or PGPROC) if wanted.
 *
 * The design goal is to hold the LWLocks for as short a time as possible;
 * thus, this function simply makes a copy of the necessary data and releases
 * the locks, allowing the caller to contemplate and format the data for as
 * long as it pleases.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetLockStatusData() -> *mut LockData {
    pg_func!(GetLockStatusData);
    let data: *mut LockData;
    let mut proclock: *mut PROCLOCK;
    let mut seqstat: HASH_SEQ_STATUS = zeroed(); /* uninitialized in the C */
    let mut els: c_int;
    let mut el: c_int;
    let mut i: c_int;

    data = palloc_object::<LockData>();

    /* Guess how much space we'll need. */
    els = MaxBackends;
    el = 0;
    /* the int els is converted to size_t */
    (*data).locks = palloc_array::<LockInstanceData>(els as Size);

    /*
     * First, we iterate through the per-backend fast-path arrays, locking
     * them one at a time.  This might produce an inconsistent picture of the
     * system state, but taking all of those LWLocks at the same time seems
     * impractical (in particular, note MAX_SIMUL_LWLOCKS).  It shouldn't
     * matter too much, because none of these locks can be involved in lock
     * conflicts anyway - anything that might must be present in the main lock
     * table.  (For the same reason, we don't sweat about making leaderPid
     * completely valid.  We cannot safely dereference another backend's
     * lockGroupLeader field without holding all lock partition locks, and
     * it's not worth that.)
     */
    i = 0;
    /* the int i is converted to uint32 for the comparison */
    while (i as uint32) < (*ProcGlobal).allProcCount {
        let proc: *mut PGPROC = GetPGProcByNumber(i);

        /* Skip backends with pid=0, as they don't hold fast-path locks */
        if (*proc).pid == 0 {
            i += 1;
            continue;
        }

        LWLockAcquire(&raw mut (*proc).fpInfoLock, LW_SHARED);

        let mut g: uint32 = 0;
        /* the int FastPathLockGroupsPerBackend is converted to uint32 */
        while g < FastPathLockGroupsPerBackend as uint32 {
            /* Skip groups without registered fast-path locks */
            if *(*proc).fpLockBits.add(g as usize) == 0 {
                g += 1;
                continue;
            }

            let mut j: c_int = 0;
            while j < FP_LOCK_SLOTS_PER_GROUP {
                let instance: *mut LockInstanceData;
                /* the int j is converted to uint32 */
                let f: uint32 = FAST_PATH_SLOT(g, j as uint32);
                /* the uint64 is converted to uint32 */
                let lockbits: uint32 = FAST_PATH_GET_BITS(proc, f) as uint32;

                /* Skip unallocated slots */
                if lockbits == 0 {
                    j += 1;
                    continue;
                }

                if el >= els {
                    els = els.wrapping_add(MaxBackends);
                    /* the int els is converted to size_t for the product */
                    (*data).locks = repalloc(
                        (*data).locks as *mut c_void,
                        size_of::<LockInstanceData>().wrapping_mul(els as Size),
                    ) as *mut LockInstanceData;
                }

                instance = (*data).locks.offset(el as isize);
                SET_LOCKTAG_RELATION(
                    &raw mut (*instance).locktag,
                    (*proc).databaseId,
                    *(*proc).fpRelId.add(f as usize),
                );
                /* the uint32 is converted to the int LOCKMASK */
                (*instance).holdMask = (lockbits << FAST_PATH_LOCKNUMBER_OFFSET) as LOCKMASK;
                (*instance).waitLockMode = NoLock;
                (*instance).vxid.procNumber = (*proc).vxid.procNumber;
                (*instance).vxid.localTransactionId = (*proc).vxid.lxid;
                (*instance).pid = (*proc).pid;
                (*instance).leaderPid = (*proc).pid;
                (*instance).fastpath = true;

                /*
                 * Successfully taking fast path lock means there were no
                 * conflicting locks.
                 */
                (*instance).waitStart = 0;

                el += 1;
                j += 1;
            }
            g += 1;
        }

        if (*proc).fpVXIDLock {
            let mut vxid: VirtualTransactionId = zeroed(); /* uninitialized in the C */
            let instance: *mut LockInstanceData;

            if el >= els {
                els = els.wrapping_add(MaxBackends);
                /* the int els is converted to size_t for the product */
                (*data).locks = repalloc(
                    (*data).locks as *mut c_void,
                    size_of::<LockInstanceData>().wrapping_mul(els as Size),
                ) as *mut LockInstanceData;
            }

            vxid.procNumber = (*proc).vxid.procNumber;
            vxid.localTransactionId = (*proc).fpLocalTransactionId;

            instance = (*data).locks.offset(el as isize);
            SET_LOCKTAG_VIRTUALTRANSACTION(&raw mut (*instance).locktag, vxid);
            (*instance).holdMask = LOCKBIT_ON(ExclusiveLock);
            (*instance).waitLockMode = NoLock;
            (*instance).vxid.procNumber = (*proc).vxid.procNumber;
            (*instance).vxid.localTransactionId = (*proc).vxid.lxid;
            (*instance).pid = (*proc).pid;
            (*instance).leaderPid = (*proc).pid;
            (*instance).fastpath = true;
            (*instance).waitStart = 0;

            el += 1;
        }

        LWLockRelease(&raw mut (*proc).fpInfoLock);
        i += 1;
    }

    /*
     * Next, acquire lock on the entire shared lock data structure.  We do
     * this so that, at least for locks in the primary lock table, the state
     * will be self-consistent.
     *
     * Since this is a read-only operation, we take shared instead of
     * exclusive lock.  There's not a whole lot of point to this, because all
     * the normal operations require exclusive lock, but it doesn't hurt
     * anything either. It will at least allow two backends to do
     * GetLockStatusData in parallel.
     *
     * Must grab LWLocks in partition-number order to avoid LWLock deadlock.
     */
    i = 0;
    while i < NUM_LOCK_PARTITIONS {
        LWLockAcquire(LockHashPartitionLockByIndex(i), LW_SHARED);
        i += 1;
    }

    /* Now we can safely count the number of proclocks */
    /* computed in int64, and converted to the int field */
    (*data).nelements =
        (el as int64).wrapping_add(hash_get_num_entries(LockMethodProcLockHash)) as c_int;
    if (*data).nelements > els {
        els = (*data).nelements;
        /* the int els is converted to size_t for the product */
        (*data).locks = repalloc(
            (*data).locks as *mut c_void,
            size_of::<LockInstanceData>().wrapping_mul(els as Size),
        ) as *mut LockInstanceData;
    }

    /* Now scan the tables to copy the data */
    hash_seq_init(&raw mut seqstat, LockMethodProcLockHash);

    loop {
        proclock = hash_seq_search(&raw mut seqstat) as *mut PROCLOCK;
        if proclock.is_null() {
            break;
        }
        let proc: *mut PGPROC = (*proclock).tag.myProc;
        let lock: *mut LOCK = (*proclock).tag.myLock;
        let instance: *mut LockInstanceData = (*data).locks.offset(el as isize);

        memcpy(
            &raw mut (*instance).locktag as *mut c_void,
            &raw const (*lock).tag as *const c_void,
            size_of::<LOCKTAG>() as _,
        );
        (*instance).holdMask = (*proclock).holdMask;
        if (*proc).waitLock == (*proclock).tag.myLock {
            (*instance).waitLockMode = (*proc).waitLockMode;
        } else {
            (*instance).waitLockMode = NoLock;
        }
        (*instance).vxid.procNumber = (*proc).vxid.procNumber;
        (*instance).vxid.localTransactionId = (*proc).vxid.lxid;
        (*instance).pid = (*proc).pid;
        (*instance).leaderPid = (*(*proclock).groupLeader).pid;
        (*instance).fastpath = false;
        (*instance).waitStart = pg_atomic_read_u64(&raw mut (*proc).waitStart) as TimestampTz;

        el += 1;
    }

    /*
     * And release locks.  We do this in reverse order for two reasons: (1)
     * Anyone else who needs more than one of the locks will be trying to lock
     * them in increasing order; we don't want to release the other process
     * until it can get all the locks it needs. (2) This avoids O(N^2)
     * behavior inside LWLockRelease.
     */
    i = NUM_LOCK_PARTITIONS;
    loop {
        i -= 1;
        if i < 0 {
            break;
        }
        LWLockRelease(LockHashPartitionLockByIndex(i));
    }

    Assert!(el == (*data).nelements);

    data
}

/*
 * GetBlockerStatusData - Return a summary of the lock manager's state
 * concerning locks that are blocking the specified PID or any member of
 * the PID's lock group, for use in a user-level reporting function.
 *
 * For each PID within the lock group that is awaiting some heavyweight lock,
 * the return data includes an array of LockInstanceData objects, which are
 * the same data structure used by GetLockStatusData; but unlike that function,
 * this one reports only the PROCLOCKs associated with the lock that that PID
 * is blocked on.  (Hence, all the locktags should be the same for any one
 * blocked PID.)  In addition, we return an array of the PIDs of those backends
 * that are ahead of the blocked PID in the lock's wait queue.  These can be
 * compared with the PIDs in the LockInstanceData objects to determine which
 * waiters are ahead of or behind the blocked PID in the queue.
 *
 * If blocked_pid isn't a valid backend PID or nothing in its lock group is
 * waiting on any heavyweight lock, return empty arrays.
 *
 * The design goal is to hold the LWLocks for as short a time as possible;
 * thus, this function simply makes a copy of the necessary data and releases
 * the locks, allowing the caller to contemplate and format the data for as
 * long as it pleases.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetBlockerStatusData(blocked_pid: c_int) -> *mut BlockedProcsData {
    pg_func!(GetBlockerStatusData);
    let data: *mut BlockedProcsData;
    let proc: *mut PGPROC;
    let mut i: c_int;

    data = palloc_object::<BlockedProcsData>();

    /*
     * Guess how much space we'll need, and preallocate.  Most of the time
     * this will avoid needing to do repalloc while holding the LWLocks.  (We
     * assume, but check with an Assert, that MaxBackends is enough entries
     * for the procs[] array; the other two could need enlargement, though.)
     */
    (*data).npids = 0;
    (*data).nlocks = (*data).npids;
    (*data).nprocs = (*data).nlocks;
    (*data).maxpids = MaxBackends;
    (*data).maxlocks = (*data).maxpids;
    (*data).maxprocs = (*data).maxlocks;
    /* the int counts are converted to size_t */
    (*data).procs = palloc_array::<BlockedProcData>((*data).maxprocs as Size);
    (*data).locks = palloc_array::<LockInstanceData>((*data).maxlocks as Size);
    (*data).waiter_pids = palloc_array::<c_int>((*data).maxpids as Size);

    /*
     * In order to search the ProcArray for blocked_pid and assume that that
     * entry won't immediately disappear under us, we must hold ProcArrayLock.
     * In addition, to examine the lock grouping fields of any other backend,
     * we must hold all the hash partition locks.  (Only one of those locks is
     * actually relevant for any one lock group, but we can't know which one
     * ahead of time.)	It's fairly annoying to hold all those locks
     * throughout this, but it's no worse than GetLockStatusData(), and it
     * does have the advantage that we're guaranteed to return a
     * self-consistent instantaneous state.
     */
    LWLockAcquire(ProcArrayLock(), LW_SHARED);

    proc = BackendPidGetProcWithLock(blocked_pid);

    /* Nothing to do if it's gone */
    if !proc.is_null() {
        /*
         * Acquire lock on the entire shared lock data structure.  See notes
         * in GetLockStatusData().
         */
        i = 0;
        while i < NUM_LOCK_PARTITIONS {
            LWLockAcquire(LockHashPartitionLockByIndex(i), LW_SHARED);
            i += 1;
        }

        if (*proc).lockGroupLeader.is_null() {
            /* Easy case, proc is not a lock group member */
            GetSingleProcBlockerStatusData(proc, data);
        } else {
            /* Examine all procs in proc's lock group */
            let mut iter: dlist_iter = zeroed(); /* uninitialized in the C */

            dlist_foreach!(
                iter,
                &raw mut (*(*proc).lockGroupLeader).lockGroupMembers,
                {
                    let memberProc: *mut PGPROC;

                    memberProc = dlist_container!(PGPROC, lockGroupLink, iter.cur);
                    GetSingleProcBlockerStatusData(memberProc, data);
                }
            );
        }

        /*
         * And release locks.  See notes in GetLockStatusData().
         */
        i = NUM_LOCK_PARTITIONS;
        loop {
            i -= 1;
            if i < 0 {
                break;
            }
            LWLockRelease(LockHashPartitionLockByIndex(i));
        }

        Assert!((*data).nprocs <= (*data).maxprocs);
    }

    LWLockRelease(ProcArrayLock());

    data
}

/* Accumulate data about one possibly-blocked proc for GetBlockerStatusData */
unsafe fn GetSingleProcBlockerStatusData(blocked_proc: *mut PGPROC, data: *mut BlockedProcsData) {
    let theLock: *mut LOCK = (*blocked_proc).waitLock;
    let bproc: *mut BlockedProcData;
    let mut proclock_iter: dlist_iter = zeroed(); /* uninitialized in the C */
    let mut proc_iter: dlist_iter = zeroed(); /* uninitialized in the C */
    let waitQueue: *mut dclist_head;
    let queue_size: c_int;

    /* Nothing to do if this proc is not blocked */
    if theLock.is_null() {
        return;
    }

    /* Set up a procs[] element */
    bproc = (*data).procs.offset((*data).nprocs as isize);
    (*data).nprocs = (*data).nprocs.wrapping_add(1);
    (*bproc).pid = (*blocked_proc).pid;
    (*bproc).first_lock = (*data).nlocks;
    (*bproc).first_waiter = (*data).npids;

    /*
     * We may ignore the proc's fast-path arrays, since nothing in those could
     * be related to a contended lock.
     */

    /* Collect all PROCLOCKs associated with theLock */
    dlist_foreach!(proclock_iter, &raw mut (*theLock).procLocks, {
        let proclock: *mut PROCLOCK = dlist_container!(PROCLOCK, lockLink, proclock_iter.cur);
        let proc: *mut PGPROC = (*proclock).tag.myProc;
        let lock: *mut LOCK = (*proclock).tag.myLock;
        let instance: *mut LockInstanceData;

        if (*data).nlocks >= (*data).maxlocks {
            (*data).maxlocks = (*data).maxlocks.wrapping_add(MaxBackends);
            /* the int maxlocks is converted to size_t for the product */
            (*data).locks = repalloc(
                (*data).locks as *mut c_void,
                size_of::<LockInstanceData>().wrapping_mul((*data).maxlocks as Size),
            ) as *mut LockInstanceData;
        }

        instance = (*data).locks.offset((*data).nlocks as isize);
        memcpy(
            &raw mut (*instance).locktag as *mut c_void,
            &raw const (*lock).tag as *const c_void,
            size_of::<LOCKTAG>() as _,
        );
        (*instance).holdMask = (*proclock).holdMask;
        if (*proc).waitLock == lock {
            (*instance).waitLockMode = (*proc).waitLockMode;
        } else {
            (*instance).waitLockMode = NoLock;
        }
        (*instance).vxid.procNumber = (*proc).vxid.procNumber;
        (*instance).vxid.localTransactionId = (*proc).vxid.lxid;
        (*instance).pid = (*proc).pid;
        (*instance).leaderPid = (*(*proclock).groupLeader).pid;
        (*instance).fastpath = false;
        (*data).nlocks = (*data).nlocks.wrapping_add(1);
    });

    /* Enlarge waiter_pids[] if it's too small to hold all wait queue PIDs */
    waitQueue = &raw mut (*theLock).waitProcs;
    /* the uint32 count is converted to int */
    queue_size = dclist_count(waitQueue) as c_int;

    if queue_size > (*data).maxpids.wrapping_sub((*data).npids) {
        (*data).maxpids = Max(
            (*data).maxpids.wrapping_add(MaxBackends),
            (*data).npids.wrapping_add(queue_size),
        );
        /* the int maxpids is converted to size_t for the product */
        (*data).waiter_pids = repalloc(
            (*data).waiter_pids as *mut c_void,
            size_of::<c_int>().wrapping_mul((*data).maxpids as Size),
        ) as *mut c_int;
    }

    /* Collect PIDs from the lock's wait queue, stopping at blocked_proc */
    dclist_foreach!(proc_iter, waitQueue, {
        let queued_proc: *mut PGPROC = dlist_container!(PGPROC, waitLink, proc_iter.cur);

        if queued_proc == blocked_proc {
            break;
        }
        *(*data).waiter_pids.offset((*data).npids as isize) = (*queued_proc).pid;
        (*data).npids = (*data).npids.wrapping_add(1);
    });

    (*bproc).num_locks = (*data).nlocks.wrapping_sub((*bproc).first_lock);
    (*bproc).num_waiters = (*data).npids.wrapping_sub((*bproc).first_waiter);
}

/*
 * Returns a list of currently held AccessExclusiveLocks, for use by
 * LogStandbySnapshot().  The result is a palloc'd array,
 * with the number of elements returned into *nlocks.
 *
 * XXX This currently takes a lock on all partitions of the lock table,
 * but it's possible to do better.  By reference counting locks and storing
 * the value in the ProcArray entry for each backend we could tell if any
 * locks need recording without having to acquire the partition locks and
 * scan the lock table.  Whether that's worth the additional overhead
 * is pretty dubious though.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetRunningTransactionLocks(nlocks: *mut c_int) -> *mut xl_standby_lock {
    pg_func!(GetRunningTransactionLocks);
    let accessExclusiveLocks: *mut xl_standby_lock;
    let mut proclock: *mut PROCLOCK;
    let mut seqstat: HASH_SEQ_STATUS = zeroed(); /* uninitialized in the C */
    let mut i: c_int;
    let mut index: c_int;
    let els: c_int;

    /*
     * Acquire lock on the entire shared lock data structure.
     *
     * Must grab LWLocks in partition-number order to avoid LWLock deadlock.
     */
    i = 0;
    while i < NUM_LOCK_PARTITIONS {
        LWLockAcquire(LockHashPartitionLockByIndex(i), LW_SHARED);
        i += 1;
    }

    /* Now we can safely count the number of proclocks */
    /* the int64 is converted to int */
    els = hash_get_num_entries(LockMethodProcLockHash) as c_int;

    /*
     * Allocating enough space for all locks in the lock table is overkill,
     * but it's more convenient and faster than having to enlarge the array.
     */
    /* the int els is converted to size_t for the product */
    accessExclusiveLocks =
        palloc((els as Size).wrapping_mul(size_of::<xl_standby_lock>())) as *mut xl_standby_lock;

    /* Now scan the tables to copy the data */
    hash_seq_init(&raw mut seqstat, LockMethodProcLockHash);

    /*
     * If lock is a currently granted AccessExclusiveLock then it will have
     * just one proclock holder, so locks are never accessed twice in this
     * particular case. Don't copy this code for use elsewhere because in the
     * general case this will give you duplicate locks when looking at
     * non-exclusive lock types.
     */
    index = 0;
    loop {
        proclock = hash_seq_search(&raw mut seqstat) as *mut PROCLOCK;
        if proclock.is_null() {
            break;
        }
        /* make sure this definition matches the one used in LockAcquire */
        if ((*proclock).holdMask & LOCKBIT_ON(AccessExclusiveLock)) != 0
            && (*(*proclock).tag.myLock).tag.locktag_type as LockTagType == LOCKTAG_RELATION
        {
            let proc: *mut PGPROC = (*proclock).tag.myProc;
            let lock: *mut LOCK = (*proclock).tag.myLock;
            let xid: TransactionId = (*proc).xid;

            /*
             * Don't record locks for transactions if we know they have
             * already issued their WAL record for commit but not yet released
             * lock. It is still possible that we see locks held by already
             * complete transactions, if they haven't yet zeroed their xids.
             */
            if !TransactionIdIsValid(xid) {
                continue;
            }

            (*accessExclusiveLocks.offset(index as isize)).xid = xid;
            (*accessExclusiveLocks.offset(index as isize)).dbOid = (*lock).tag.locktag_field1;
            (*accessExclusiveLocks.offset(index as isize)).relOid = (*lock).tag.locktag_field2;

            index += 1;
        }
    }

    Assert!(index <= els);

    /*
     * And release locks.  We do this in reverse order for two reasons: (1)
     * Anyone else who needs more than one of the locks will be trying to lock
     * them in increasing order; we don't want to release the other process
     * until it can get all the locks it needs. (2) This avoids O(N^2)
     * behavior inside LWLockRelease.
     */
    i = NUM_LOCK_PARTITIONS;
    loop {
        i -= 1;
        if i < 0 {
            break;
        }
        LWLockRelease(LockHashPartitionLockByIndex(i));
    }

    *nlocks = index;
    accessExclusiveLocks
}

/* Provide the textual name of any lock mode */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetLockmodeName(
    lockmethodid: LOCKMETHODID,
    mode: LOCKMODE,
) -> *const c_char {
    pg_func!(GetLockmodeName);
    Assert!(lockmethodid > 0 && (lockmethodid as usize) < LockMethods_length);
    Assert!(mode > 0 && mode <= (*lock_method(lockmethodid as usize)).numLockModes);
    *(*lock_method(lockmethodid as usize))
        .lockModeNames
        .offset(mode as isize)
}

/*
 * Dump all locks in the given proc's myProcLocks lists.
 *
 * Caller is responsible for having acquired appropriate LWLocks.
 */
#[cfg(LOCK_DEBUG)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DumpLocks(proc: *mut PGPROC) {
    pg_func!(DumpLocks);
    let mut i: c_int;

    if proc.is_null() {
        return;
    }

    if !(*proc).waitLock.is_null() {
        LOCK_PRINT!(c"DumpLocks: waiting on".as_ptr(), (*proc).waitLock, 0);
    }

    i = 0;
    while i < NUM_LOCK_PARTITIONS {
        let procLocks: *mut dlist_head = (&raw mut (*proc).myProcLocks)
            .cast::<dlist_head>()
            .offset(i as isize);
        let mut iter: dlist_iter = zeroed(); /* uninitialized in the C */

        dlist_foreach!(iter, procLocks, {
            let proclock: *mut PROCLOCK = dlist_container!(PROCLOCK, procLink, iter.cur);
            let lock: *mut LOCK = (*proclock).tag.myLock;

            Assert!((*proclock).tag.myProc == proc);
            PROCLOCK_PRINT!(c"DumpLocks".as_ptr(), proclock);
            LOCK_PRINT!(c"DumpLocks".as_ptr(), lock, 0);
        });
        i += 1;
    }
}

/*
 * Dump all lmgr locks.
 *
 * Caller is responsible for having acquired appropriate LWLocks.
 */
#[cfg(LOCK_DEBUG)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DumpAllLocks() {
    pg_func!(DumpAllLocks);
    let proc: *mut PGPROC;
    let mut proclock: *mut PROCLOCK;
    let mut lock: *mut LOCK;
    let mut status: HASH_SEQ_STATUS = zeroed(); /* uninitialized in the C */

    proc = MyProc;

    if !proc.is_null() && !(*proc).waitLock.is_null() {
        LOCK_PRINT!(c"DumpAllLocks: waiting on".as_ptr(), (*proc).waitLock, 0);
    }

    hash_seq_init(&raw mut status, LockMethodProcLockHash);

    loop {
        proclock = hash_seq_search(&raw mut status) as *mut PROCLOCK;
        if proclock.is_null() {
            break;
        }
        PROCLOCK_PRINT!(c"DumpAllLocks".as_ptr(), proclock);

        lock = (*proclock).tag.myLock;
        if !lock.is_null() {
            LOCK_PRINT!(c"DumpAllLocks".as_ptr(), lock, 0);
        } else {
            elog!(LOG, "DumpAllLocks: proclock->tag.myLock = NULL");
        }
    }
}
/* LOCK_DEBUG */

/*
 * LOCK 2PC resource manager's routines
 */

/*
 * Re-acquire a lock belonging to a transaction that was prepared.
 *
 * Because this function is run at db startup, re-acquiring the locks should
 * never conflict with running transactions because there are none.  We
 * assume that the lock state represented by the stored 2PC files is legal.
 *
 * When switching from Hot Standby mode to normal operation, the locks will
 * be already held by the startup process. The locks are acquired for the new
 * procs without checking for conflicts, so we don't get a conflict between the
 * startup process and the dummy procs, even though we will momentarily have
 * a situation where two procs are holding the same AccessExclusiveLock,
 * which isn't normally possible because the conflict. If we're in standby
 * mode, but a recovery snapshot hasn't been established yet, it's possible
 * that some but not all of the locks are already held by the startup process.
 *
 * This approach is simple, but also a bit dangerous, because if there isn't
 * enough shared memory to acquire the locks, an error will be thrown, which
 * is promoted to FATAL and recovery will abort, bringing down postmaster.
 * A safer approach would be to transfer the locks like we do in
 * AtPrepare_Locks, but then again, in hot standby mode it's possible for
 * read-only backends to use up all the shared lock memory anyway, so that
 * replaying the WAL record that needs to acquire a lock will throw an error
 * and PANIC anyway.
 */
#[allow(unused_variables)] /* unused in the C too */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lock_twophase_recover(
    fxid: FullTransactionId,
    info: uint16,
    recdata: *mut c_void,
    len: uint32,
) {
    pg_func!(lock_twophase_recover);
    let rec: *mut TwoPhaseLockRecord = recdata as *mut TwoPhaseLockRecord;
    let proc: *mut PGPROC = TwoPhaseGetDummyProc(fxid, false);
    let locktag: *mut LOCKTAG;
    let lockmode: LOCKMODE;
    let lockmethodid: LOCKMETHODID;
    let lock: *mut LOCK;
    let proclock: *mut PROCLOCK;
    let mut proclocktag: PROCLOCKTAG = zeroed(); /* uninitialized in the C */
    let mut found: bool = false;
    let hashcode: uint32;
    let proclock_hashcode: uint32;
    let partition: c_int;
    let partitionLock: *mut LWLock;
    let lockMethodTable: LockMethod;

    Assert!(len as usize == size_of::<TwoPhaseLockRecord>());
    locktag = &raw mut (*rec).locktag;
    lockmode = (*rec).lockmode;
    lockmethodid = (*locktag).locktag_lockmethodid as LOCKMETHODID;

    /* the uint16 lockmethodid is promoted to int, and to size_t for lengthof */
    if lockmethodid as c_int <= 0 || lockmethodid as usize >= LockMethods_length {
        elog!(ERROR, "unrecognized lock method: %d", lockmethodid as c_int);
    }
    lockMethodTable = lock_method(lockmethodid as usize);

    hashcode = LockTagHashCode(locktag);
    /* the uint32 is converted to int */
    partition = LockHashPartition(hashcode) as c_int;
    partitionLock = LockHashPartitionLock(hashcode);

    LWLockAcquire(partitionLock, LW_EXCLUSIVE);

    /*
     * Find or create a lock with this tag.
     */
    lock = hash_search_with_hash_value(
        LockMethodLockHash,
        locktag as *const c_void,
        hashcode,
        HASH_ENTER_NULL,
        &raw mut found,
    ) as *mut LOCK;
    if lock.is_null() {
        LWLockRelease(partitionLock);
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of shared memory"),
            errhint!(
                "You might need to increase \"%s\".",
                c"max_locks_per_transaction".as_ptr()
            )
        );
    }

    /*
     * if it's a new lock object, initialize it
     */
    if !found {
        (*lock).grantMask = 0;
        (*lock).waitMask = 0;
        dlist_init(&raw mut (*lock).procLocks);
        dclist_init(&raw mut (*lock).waitProcs);
        (*lock).nRequested = 0;
        (*lock).nGranted = 0;
        /* the int MAX_LOCKMODES is converted to size_t for the product */
        MemSet(
            &raw mut (*lock).requested,
            0,
            size_of::<c_int>() * MAX_LOCKMODES as Size,
        );
        MemSet(
            &raw mut (*lock).granted,
            0,
            size_of::<c_int>() * MAX_LOCKMODES as Size,
        );
        LOCK_PRINT!(c"lock_twophase_recover: new".as_ptr(), lock, lockmode);
    } else {
        LOCK_PRINT!(c"lock_twophase_recover: found".as_ptr(), lock, lockmode);
        Assert!(
            ((*lock).nRequested >= 0)
                && (*elem(&raw mut (*lock).requested, lockmode as isize) >= 0)
        );
        Assert!(
            ((*lock).nGranted >= 0) && (*elem(&raw mut (*lock).granted, lockmode as isize) >= 0)
        );
        Assert!((*lock).nGranted <= (*lock).nRequested);
    }

    /*
     * Create the hash key for the proclock table.
     */
    proclocktag.myLock = lock;
    proclocktag.myProc = proc;

    proclock_hashcode = ProcLockHashCode(&raw const proclocktag, hashcode);

    /*
     * Find or create a proclock entry with this tag
     */
    proclock = hash_search_with_hash_value(
        LockMethodProcLockHash,
        &raw const proclocktag as *const c_void,
        proclock_hashcode,
        HASH_ENTER_NULL,
        &raw mut found,
    ) as *mut PROCLOCK;
    if proclock.is_null() {
        /* Oops, not enough shmem for the proclock */
        if (*lock).nRequested == 0 {
            /*
             * There are no other requestors of this lock, so garbage-collect
             * the lock object.  We *must* do this to avoid a permanent leak
             * of shared memory, because there won't be anything to cause
             * anyone to release the lock object later.
             */
            Assert!(dlist_is_empty(&raw const (*lock).procLocks));
            if hash_search_with_hash_value(
                LockMethodLockHash,
                &raw const (*lock).tag as *const c_void,
                hashcode,
                HASH_REMOVE,
                null_mut(),
            )
            .is_null()
            {
                elog!(PANIC, "lock table corrupted");
            }
        }
        LWLockRelease(partitionLock);
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of shared memory"),
            errhint!(
                "You might need to increase \"%s\".",
                c"max_locks_per_transaction".as_ptr()
            )
        );
    }

    /*
     * If new, initialize the new entry
     */
    if !found {
        Assert!((*proc).lockGroupLeader.is_null());
        (*proclock).groupLeader = proc;
        (*proclock).holdMask = 0;
        (*proclock).releaseMask = 0;
        /* Add proclock to appropriate lists */
        dlist_push_tail(&raw mut (*lock).procLocks, &raw mut (*proclock).lockLink);
        dlist_push_tail(
            (&raw mut (*proc).myProcLocks)
                .cast::<dlist_head>()
                .offset(partition as isize),
            &raw mut (*proclock).procLink,
        );
        PROCLOCK_PRINT!(c"lock_twophase_recover: new".as_ptr(), proclock);
    } else {
        PROCLOCK_PRINT!(c"lock_twophase_recover: found".as_ptr(), proclock);
        Assert!(((*proclock).holdMask & !(*lock).grantMask) == 0);
    }

    /*
     * lock->nRequested and lock->requested[] count the total number of
     * requests, whether granted or waiting, so increment those immediately.
     */
    (*lock).nRequested = (*lock).nRequested.wrapping_add(1);
    *elem(&raw mut (*lock).requested, lockmode as isize) =
        (*elem(&raw mut (*lock).requested, lockmode as isize)).wrapping_add(1);
    Assert!(((*lock).nRequested > 0) && (*elem(&raw mut (*lock).requested, lockmode as isize) > 0));

    /*
     * We shouldn't already hold the desired lock.
     */
    if (*proclock).holdMask & LOCKBIT_ON(lockmode) != 0 {
        elog!(
            ERROR,
            "lock %s on object %u/%u/%u is already held",
            *(*lockMethodTable).lockModeNames.offset(lockmode as isize),
            (*lock).tag.locktag_field1,
            (*lock).tag.locktag_field2,
            (*lock).tag.locktag_field3
        );
    }

    /*
     * We ignore any possible conflicts and just grant ourselves the lock. Not
     * only because we don't bother, but also to avoid deadlocks when
     * switching from standby to normal mode. See function comment.
     */
    GrantLock(lock, proclock, lockmode);

    /*
     * Bump strong lock count, to make sure any fast-path lock requests won't
     * be granted without consulting the primary lock table.
     */
    if ConflictsWithRelationFastPath(&raw const (*lock).tag, lockmode) {
        let fasthashcode: uint32 = FastPathStrongLockHashPartition(hashcode);

        SpinLockAcquire(&raw mut (*FastPathStrongRelationLocks).mutex);
        write_volatile(
            strong_lock_count(fasthashcode),
            read_volatile(strong_lock_count(fasthashcode)).wrapping_add(1),
        );
        SpinLockRelease(&raw mut (*FastPathStrongRelationLocks).mutex);
    }

    LWLockRelease(partitionLock);
}

/*
 * Re-acquire a lock belonging to a transaction that was prepared, when
 * starting up into hot standby mode.
 */
#[allow(unused_variables)] /* unused in the C too */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lock_twophase_standby_recover(
    fxid: FullTransactionId,
    info: uint16,
    recdata: *mut c_void,
    len: uint32,
) {
    pg_func!(lock_twophase_standby_recover);
    let rec: *mut TwoPhaseLockRecord = recdata as *mut TwoPhaseLockRecord;
    let locktag: *mut LOCKTAG;
    let lockmode: LOCKMODE;
    let lockmethodid: LOCKMETHODID;

    Assert!(len as usize == size_of::<TwoPhaseLockRecord>());
    locktag = &raw mut (*rec).locktag;
    lockmode = (*rec).lockmode;
    lockmethodid = (*locktag).locktag_lockmethodid as LOCKMETHODID;

    /* the uint16 lockmethodid is promoted to int, and to size_t for lengthof */
    if lockmethodid as c_int <= 0 || lockmethodid as usize >= LockMethods_length {
        elog!(ERROR, "unrecognized lock method: %d", lockmethodid as c_int);
    }

    if lockmode == AccessExclusiveLock && (*locktag).locktag_type as LockTagType == LOCKTAG_RELATION
    {
        StandbyAcquireAccessExclusiveLock(
            XidFromFullTransactionId(fxid),
            (*locktag).locktag_field1, /* dboid */
            (*locktag).locktag_field2, /* reloid */
        );
    }
}

/*
 * 2PC processing routine for COMMIT PREPARED case.
 *
 * Find and release the lock indicated by the 2PC record.
 */
#[allow(unused_variables)] /* unused in the C too */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lock_twophase_postcommit(
    fxid: FullTransactionId,
    info: uint16,
    recdata: *mut c_void,
    len: uint32,
) {
    pg_func!(lock_twophase_postcommit);
    let rec: *mut TwoPhaseLockRecord = recdata as *mut TwoPhaseLockRecord;
    let proc: *mut PGPROC = TwoPhaseGetDummyProc(fxid, true);
    let locktag: *mut LOCKTAG;
    let lockmethodid: LOCKMETHODID;
    let lockMethodTable: LockMethod;

    Assert!(len as usize == size_of::<TwoPhaseLockRecord>());
    locktag = &raw mut (*rec).locktag;
    lockmethodid = (*locktag).locktag_lockmethodid as LOCKMETHODID;

    /* the uint16 lockmethodid is promoted to int, and to size_t for lengthof */
    if lockmethodid as c_int <= 0 || lockmethodid as usize >= LockMethods_length {
        elog!(ERROR, "unrecognized lock method: %d", lockmethodid as c_int);
    }
    lockMethodTable = lock_method(lockmethodid as usize);

    LockRefindAndRelease(lockMethodTable, proc, locktag, (*rec).lockmode, true);
}

/*
 * 2PC processing routine for ROLLBACK PREPARED case.
 *
 * This is actually just the same as the COMMIT case.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lock_twophase_postabort(
    fxid: FullTransactionId,
    info: uint16,
    recdata: *mut c_void,
    len: uint32,
) {
    lock_twophase_postcommit(fxid, info, recdata, len);
}

/*
 *		VirtualXactLockTableInsert
 *
 *		Take vxid lock via the fast-path.  There can't be any pre-existing
 *		lockers, as we haven't advertised this vxid via the ProcArray yet.
 *
 *		Since MyProc->fpLocalTransactionId will normally contain the same data
 *		as MyProc->vxid.lxid, you might wonder if we really need both.  The
 *		difference is that MyProc->vxid.lxid is set and cleared unlocked, and
 *		examined by procarray.c, while fpLocalTransactionId is protected by
 *		fpInfoLock and is used only by the locking subsystem.  Doing it this
 *		way makes it easier to verify that there are no funny race conditions.
 *
 *		We don't bother recording this lock in the local lock table, since it's
 *		only ever released at the end of a transaction.  Instead,
 *		LockReleaseAll() calls VirtualXactLockTableCleanup().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn VirtualXactLockTableInsert(vxid: VirtualTransactionId) {
    pg_func!(VirtualXactLockTableInsert);
    Assert!(VirtualTransactionIdIsValid(vxid));

    LWLockAcquire(&raw mut (*MyProc).fpInfoLock, LW_EXCLUSIVE);

    Assert!((*MyProc).vxid.procNumber == vxid.procNumber);
    Assert!((*MyProc).fpLocalTransactionId == InvalidLocalTransactionId as LocalTransactionId);
    Assert!((*MyProc).fpVXIDLock == false);

    (*MyProc).fpVXIDLock = true;
    (*MyProc).fpLocalTransactionId = vxid.localTransactionId;

    LWLockRelease(&raw mut (*MyProc).fpInfoLock);
}

/*
 *		VirtualXactLockTableCleanup
 *
 *		Check whether a VXID lock has been materialized; if so, release it,
 *		unblocking waiters.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn VirtualXactLockTableCleanup() {
    pg_func!(VirtualXactLockTableCleanup);
    let fastpath: bool;
    let lxid: LocalTransactionId;

    Assert!((*MyProc).vxid.procNumber != INVALID_PROC_NUMBER as ProcNumber);

    /*
     * Clean up shared memory state.
     */
    LWLockAcquire(&raw mut (*MyProc).fpInfoLock, LW_EXCLUSIVE);

    fastpath = (*MyProc).fpVXIDLock;
    lxid = (*MyProc).fpLocalTransactionId;
    (*MyProc).fpVXIDLock = false;
    (*MyProc).fpLocalTransactionId = InvalidLocalTransactionId as LocalTransactionId;

    LWLockRelease(&raw mut (*MyProc).fpInfoLock);

    /*
     * If fpVXIDLock has been cleared without touching fpLocalTransactionId,
     * that means someone transferred the lock to the main lock table.
     */
    if !fastpath && LocalTransactionIdIsValid(lxid) {
        let mut vxid: VirtualTransactionId = zeroed(); /* uninitialized in the C */
        let mut locktag: LOCKTAG = zeroed(); /* uninitialized in the C */

        vxid.procNumber = MyProcNumber;
        vxid.localTransactionId = lxid;
        SET_LOCKTAG_VIRTUALTRANSACTION(&raw mut locktag, vxid);

        LockRefindAndRelease(
            lock_method(DEFAULT_LOCKMETHOD as usize),
            MyProc,
            &raw mut locktag,
            ExclusiveLock,
            false,
        );
    }
}

/*
 *		XactLockForVirtualXact
 *
 * If TransactionIdIsValid(xid), this is essentially XactLockTableWait(xid,
 * NULL, NULL, XLTW_None) or ConditionalXactLockTableWait(xid).  Unlike those
 * functions, it assumes "xid" is never a subtransaction and that "xid" is
 * prepared, committed, or aborted.
 *
 * If !TransactionIdIsValid(xid), this locks every prepared XID having been
 * known as "vxid" before its PREPARE TRANSACTION.
 */
unsafe fn XactLockForVirtualXact(
    vxid: VirtualTransactionId,
    mut xid: TransactionId,
    wait: bool,
) -> bool {
    pg_func!(XactLockForVirtualXact);
    let mut more: bool = false;

    /* There is no point to wait for 2PCs if you have no 2PCs. */
    if max_prepared_xacts == 0 {
        return true;
    }

    loop {
        let lar: LockAcquireResult;
        let mut tag: LOCKTAG = zeroed(); /* uninitialized in the C */

        /* Clear state from previous iterations. */
        if more {
            xid = InvalidTransactionId;
            more = false;
        }

        /* If we have no xid, try to find one. */
        if !TransactionIdIsValid(xid) {
            xid = TwoPhaseGetXidByVirtualXID(vxid, &raw mut more);
        }
        if !TransactionIdIsValid(xid) {
            Assert!(!more);
            return true;
        }

        /* Check or wait for XID completion. */
        SET_LOCKTAG_TRANSACTION(&raw mut tag, xid);
        lar = LockAcquire(&raw const tag, ShareLock, false, !wait);
        if lar == LOCKACQUIRE_NOT_AVAIL {
            return false;
        }
        LockRelease(&raw const tag, ShareLock, false);

        if !more {
            break;
        }
    }

    true
}

/*
 *		VirtualXactLock
 *
 * If wait = true, wait as long as the given VXID or any XID acquired by the
 * same transaction is still running.  Then, return true.
 *
 * If wait = false, just check whether that VXID or one of those XIDs is still
 * running, and return true or false.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn VirtualXactLock(vxid: VirtualTransactionId, wait: bool) -> bool {
    pg_func!(VirtualXactLock);
    let mut tag: LOCKTAG = zeroed(); /* uninitialized in the C */
    let proc: *mut PGPROC;
    #[allow(unused_assignments)] /* the C's initializer is never read */
    let mut xid: TransactionId = InvalidTransactionId;

    Assert!(VirtualTransactionIdIsValid(vxid));

    if VirtualTransactionIdIsRecoveredPreparedXact(vxid) {
        /* no vxid lock; localTransactionId is a normal, locked XID */
        return XactLockForVirtualXact(vxid, vxid.localTransactionId, wait);
    }

    SET_LOCKTAG_VIRTUALTRANSACTION(&raw mut tag, vxid);

    /*
     * If a lock table entry must be made, this is the PGPROC on whose behalf
     * it must be done.  Note that the transaction might end or the PGPROC
     * might be reassigned to a new backend before we get around to examining
     * it, but it doesn't matter.  If we find upon examination that the
     * relevant lxid is no longer running here, that's enough to prove that
     * it's no longer running anywhere.
     */
    proc = ProcNumberGetProc(vxid.procNumber);
    if proc.is_null() {
        return XactLockForVirtualXact(vxid, InvalidTransactionId, wait);
    }

    /*
     * We must acquire this lock before checking the procNumber and lxid
     * against the ones we're waiting for.  The target backend will only set
     * or clear lxid while holding this lock.
     */
    LWLockAcquire(&raw mut (*proc).fpInfoLock, LW_EXCLUSIVE);

    if (*proc).vxid.procNumber != vxid.procNumber
        || (*proc).fpLocalTransactionId != vxid.localTransactionId
    {
        /* VXID ended */
        LWLockRelease(&raw mut (*proc).fpInfoLock);
        return XactLockForVirtualXact(vxid, InvalidTransactionId, wait);
    }

    /*
     * If we aren't asked to wait, there's no need to set up a lock table
     * entry.  The transaction is still in progress, so just return false.
     */
    if !wait {
        LWLockRelease(&raw mut (*proc).fpInfoLock);
        return false;
    }

    /*
     * OK, we're going to need to sleep on the VXID.  But first, we must set
     * up the primary lock table entry, if needed (ie, convert the proc's
     * fast-path lock on its VXID to a regular lock).
     */
    if (*proc).fpVXIDLock {
        let proclock: *mut PROCLOCK;
        let hashcode: uint32;
        let partitionLock: *mut LWLock;

        hashcode = LockTagHashCode(&raw const tag);

        partitionLock = LockHashPartitionLock(hashcode);
        LWLockAcquire(partitionLock, LW_EXCLUSIVE);

        proclock = SetupLockInTable(
            lock_method(DEFAULT_LOCKMETHOD as usize),
            proc,
            &raw const tag,
            hashcode,
            ExclusiveLock,
        );
        if proclock.is_null() {
            LWLockRelease(partitionLock);
            LWLockRelease(&raw mut (*proc).fpInfoLock);
            ereport!(
                ERROR,
                errcode(ERRCODE_OUT_OF_MEMORY),
                errmsg!("out of shared memory"),
                errhint!(
                    "You might need to increase \"%s\".",
                    c"max_locks_per_transaction".as_ptr()
                )
            );
        }
        GrantLock((*proclock).tag.myLock, proclock, ExclusiveLock);

        LWLockRelease(partitionLock);

        (*proc).fpVXIDLock = false;
    }

    /*
     * If the proc has an XID now, we'll avoid a TwoPhaseGetXidByVirtualXID()
     * search.  The proc might have assigned this XID but not yet locked it,
     * in which case the proc will lock this XID before releasing the VXID.
     * The fpInfoLock critical section excludes VirtualXactLockTableCleanup(),
     * so we won't save an XID of a different VXID.  It doesn't matter whether
     * we save this before or after setting up the primary lock table entry.
     */
    xid = (*proc).xid;

    /* Done with proc->fpLockBits */
    LWLockRelease(&raw mut (*proc).fpInfoLock);

    /* Time to wait. */
    let _ = LockAcquire(&raw const tag, ShareLock, false, false);

    LockRelease(&raw const tag, ShareLock, false);
    XactLockForVirtualXact(vxid, xid, wait)
}

/*
 * LockWaiterCount
 *
 * Find the number of lock requester on this locktag
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LockWaiterCount(locktag: *const LOCKTAG) -> c_int {
    pg_func!(LockWaiterCount);
    let lockmethodid: LOCKMETHODID = (*locktag).locktag_lockmethodid as LOCKMETHODID;
    let lock: *mut LOCK;
    let mut found: bool = false;
    let hashcode: uint32;
    let partitionLock: *mut LWLock;
    let mut waiters: c_int = 0;

    /* the uint16 lockmethodid is promoted to int, and to size_t for lengthof */
    if lockmethodid as c_int <= 0 || lockmethodid as usize >= LockMethods_length {
        elog!(ERROR, "unrecognized lock method: %d", lockmethodid as c_int);
    }

    hashcode = LockTagHashCode(locktag);
    partitionLock = LockHashPartitionLock(hashcode);
    LWLockAcquire(partitionLock, LW_EXCLUSIVE);

    lock = hash_search_with_hash_value(
        LockMethodLockHash,
        locktag as *const c_void,
        hashcode,
        HASH_FIND,
        &raw mut found,
    ) as *mut LOCK;
    if found {
        Assert!(!lock.is_null());
        waiters = (*lock).nRequested;
    }
    LWLockRelease(partitionLock);

    waiters
}
