/*-------------------------------------------------------------------------
 *
 * lockfuncs.rs
 *		Functions for SQL access to various lock-manager capabilities.
 *
 * Copyright (c) 2002-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *		src/backend/utils/adt/lockfuncs.rs
 *
 * Ported from lockfuncs.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of, size_of_val};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(pg_lock_status(_));
pg_check_decl!(pg_blocking_pids(_));
pg_check_decl!(pg_safe_snapshot_blocking_pids(_));
pg_check_decl!(pg_advisory_lock_int8(_));
pg_check_decl!(pg_advisory_xact_lock_int8(_));
pg_check_decl!(pg_advisory_lock_shared_int8(_));
pg_check_decl!(pg_advisory_xact_lock_shared_int8(_));
pg_check_decl!(pg_try_advisory_lock_int8(_));
pg_check_decl!(pg_try_advisory_xact_lock_int8(_));
pg_check_decl!(pg_try_advisory_lock_shared_int8(_));
pg_check_decl!(pg_try_advisory_xact_lock_shared_int8(_));
pg_check_decl!(pg_advisory_unlock_int8(_));
pg_check_decl!(pg_advisory_unlock_shared_int8(_));
pg_check_decl!(pg_advisory_lock_int4(_));
pg_check_decl!(pg_advisory_xact_lock_int4(_));
pg_check_decl!(pg_advisory_lock_shared_int4(_));
pg_check_decl!(pg_advisory_xact_lock_shared_int4(_));
pg_check_decl!(pg_try_advisory_lock_int4(_));
pg_check_decl!(pg_try_advisory_xact_lock_int4(_));
pg_check_decl!(pg_try_advisory_lock_shared_int4(_));
pg_check_decl!(pg_try_advisory_xact_lock_shared_int4(_));
pg_check_decl!(pg_advisory_unlock_int4(_));
pg_check_decl!(pg_advisory_unlock_shared_int4(_));
pg_check_decl!(pg_advisory_unlock_all(_));

/*
 * The C's tables are arrays of pointers to string literals.  A Rust static
 * must be Sync, which an array of raw pointers is not by default; each
 * pointer here points to a string literal and nothing writes through it.
 * The wrapper is transparent, so the exported table has the layout of the
 * C array.
 */
#[repr(transparent)]
pub struct ConstNames<const N: usize>([*const c_char; N]);

unsafe impl<const N: usize> Sync for ConstNames<N> {}

/*
 * This must match enum LockTagType!  Also, be sure to document any changes
 * in the docs for the pg_locks view and update the WaitEventLOCK section in
 * src/backend/utils/activity/wait_event_names.txt.
 */
#[unsafe(no_mangle)]
pub static LockTagTypeNames: ConstNames<12> = ConstNames([
    c"relation".as_ptr(),
    c"extend".as_ptr(),
    c"frozenid".as_ptr(),
    c"page".as_ptr(),
    c"tuple".as_ptr(),
    c"transactionid".as_ptr(),
    c"virtualxid".as_ptr(),
    c"spectoken".as_ptr(),
    c"object".as_ptr(),
    c"userlock".as_ptr(),
    c"advisory".as_ptr(),
    c"applytransaction".as_ptr(),
]);

const _: () = assert!(
    LockTagTypeNames.0.len() == (LOCKTAG_LAST_TYPE + 1) as usize,
    "array length mismatch"
);

/*
 * The header declares `extern const char *const LockTagTypeNames[];`.  The
 * element type of the export must be the one bindgen gives that declaration.
 */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: *const [*const c_char; 0] = &raw const pg_sys::LockTagTypeNames;
        let _: *const [*const c_char; 12] = &raw const LockTagTypeNames.0;
    }
};

/* This must match enum PredicateLockTargetType (predicate_internals.h) */
static PredicateLockTagTypeNames: ConstNames<3> =
    ConstNames([c"relation".as_ptr(), c"page".as_ptr(), c"tuple".as_ptr()]);

const _: () = assert!(
    PredicateLockTagTypeNames.0.len() == (PREDLOCKTAG_TUPLE + 1) as usize,
    "array length mismatch"
);

/* Working status for pg_lock_status */
#[repr(C)]
struct PG_Lock_Status {
    lockData: *mut LockData,              /* state data from lmgr */
    currIdx: c_int,                       /* current PROCLOCK index */
    predLockData: *mut PredicateLockData, /* state data for pred locks */
    predLockIdx: c_int,                   /* current index for pred lock */
}

/* Number of columns in pg_locks output */
const NUM_LOCK_STATUS_COLUMNS: c_int = 16;

/*
 * VXIDGetDatum - Construct a text representation of a VXID
 *
 * This is currently only used in pg_lock_status, so we put it here.
 */
unsafe fn VXIDGetDatum(procNumber: ProcNumber, lxid: LocalTransactionId) -> Datum {
    /*
     * The representation is "<procNumber>/<lxid>", decimal and unsigned
     * decimal respectively.  Note that elog.c also knows how to format a
     * vxid.
     */
    let mut vxidstr: [c_char; 32] = [0; 32];

    snprintf!(
        vxidstr.as_mut_ptr(),
        size_of_val(&vxidstr),
        "%d/%u",
        procNumber,
        lxid
    );

    CStringGetTextDatum(vxidstr.as_ptr())
}

/*
 * pg_lock_status - produce a view with one row per held or awaited lock mode
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_lock_status(fcinfo: FunctionCallInfo) -> Datum {
    let mut funcctx: *mut FuncCallContext;
    let mut mystatus: *mut PG_Lock_Status;
    let lockData: *mut LockData;
    let predLockData: *mut PredicateLockData;

    if SRF_IS_FIRSTCALL(fcinfo) {
        let tupdesc: TupleDesc;
        let oldcontext: MemoryContext;

        /* create a function context for cross-call persistence */
        funcctx = SRF_FIRSTCALL_INIT(fcinfo);

        /*
         * switch to memory context appropriate for multiple function calls
         */
        oldcontext = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);

        /* build tupdesc for result tuples */
        /* this had better match function's declaration in pg_proc.h */
        /* each int type OID is converted to Oid, the parameter's type */
        tupdesc = CreateTemplateTupleDesc(NUM_LOCK_STATUS_COLUMNS);
        TupleDescInitEntry(
            tupdesc,
            1 as AttrNumber,
            c"locktype".as_ptr(),
            TEXTOID as Oid,
            -1,
            0,
        );
        TupleDescInitEntry(
            tupdesc,
            2 as AttrNumber,
            c"database".as_ptr(),
            OIDOID as Oid,
            -1,
            0,
        );
        TupleDescInitEntry(
            tupdesc,
            3 as AttrNumber,
            c"relation".as_ptr(),
            OIDOID as Oid,
            -1,
            0,
        );
        TupleDescInitEntry(
            tupdesc,
            4 as AttrNumber,
            c"page".as_ptr(),
            INT4OID as Oid,
            -1,
            0,
        );
        TupleDescInitEntry(
            tupdesc,
            5 as AttrNumber,
            c"tuple".as_ptr(),
            INT2OID as Oid,
            -1,
            0,
        );
        TupleDescInitEntry(
            tupdesc,
            6 as AttrNumber,
            c"virtualxid".as_ptr(),
            TEXTOID as Oid,
            -1,
            0,
        );
        TupleDescInitEntry(
            tupdesc,
            7 as AttrNumber,
            c"transactionid".as_ptr(),
            XIDOID as Oid,
            -1,
            0,
        );
        TupleDescInitEntry(
            tupdesc,
            8 as AttrNumber,
            c"classid".as_ptr(),
            OIDOID as Oid,
            -1,
            0,
        );
        TupleDescInitEntry(
            tupdesc,
            9 as AttrNumber,
            c"objid".as_ptr(),
            OIDOID as Oid,
            -1,
            0,
        );
        TupleDescInitEntry(
            tupdesc,
            10 as AttrNumber,
            c"objsubid".as_ptr(),
            INT2OID as Oid,
            -1,
            0,
        );
        TupleDescInitEntry(
            tupdesc,
            11 as AttrNumber,
            c"virtualtransaction".as_ptr(),
            TEXTOID as Oid,
            -1,
            0,
        );
        TupleDescInitEntry(
            tupdesc,
            12 as AttrNumber,
            c"pid".as_ptr(),
            INT4OID as Oid,
            -1,
            0,
        );
        TupleDescInitEntry(
            tupdesc,
            13 as AttrNumber,
            c"mode".as_ptr(),
            TEXTOID as Oid,
            -1,
            0,
        );
        TupleDescInitEntry(
            tupdesc,
            14 as AttrNumber,
            c"granted".as_ptr(),
            BOOLOID as Oid,
            -1,
            0,
        );
        TupleDescInitEntry(
            tupdesc,
            15 as AttrNumber,
            c"fastpath".as_ptr(),
            BOOLOID as Oid,
            -1,
            0,
        );
        TupleDescInitEntry(
            tupdesc,
            16 as AttrNumber,
            c"waitstart".as_ptr(),
            TIMESTAMPTZOID as Oid,
            -1,
            0,
        );

        TupleDescFinalize(tupdesc);
        (*funcctx).tuple_desc = BlessTupleDesc(tupdesc);

        /*
         * Collect all the locking information that we will format and send
         * out as a result set.
         */
        mystatus = palloc_object::<PG_Lock_Status>();
        (*funcctx).user_fctx = mystatus as *mut c_void;

        (*mystatus).lockData = GetLockStatusData();
        (*mystatus).currIdx = 0;
        (*mystatus).predLockData = GetPredicateLockStatusData();
        (*mystatus).predLockIdx = 0;

        MemoryContextSwitchTo(oldcontext);
    }

    funcctx = SRF_PERCALL_SETUP(fcinfo);
    mystatus = (*funcctx).user_fctx as *mut PG_Lock_Status;
    lockData = (*mystatus).lockData;

    while (*mystatus).currIdx < (*lockData).nelements {
        let mut granted: bool;
        let mut mode: LOCKMODE = 0;
        let locktypename: *const c_char;
        let mut tnbuf: [c_char; 32] = [0; 32];
        let mut values: [Datum; NUM_LOCK_STATUS_COLUMNS as usize] =
            [0; NUM_LOCK_STATUS_COLUMNS as usize];
        let mut nulls: [bool; NUM_LOCK_STATUS_COLUMNS as usize] =
            [false; NUM_LOCK_STATUS_COLUMNS as usize];
        let tuple: HeapTuple;
        let result: Datum;
        let instance: *mut LockInstanceData;

        instance = (*lockData).locks.offset((*mystatus).currIdx as isize);

        /*
         * Look to see if there are any held lock modes in this PROCLOCK. If
         * so, report, and destructively modify lockData so we don't report
         * again.
         */
        granted = false;
        if (*instance).holdMask != 0 {
            mode = 0;
            while mode < MAX_LOCKMODES {
                if (*instance).holdMask & LOCKBIT_ON(mode) != 0 {
                    granted = true;
                    (*instance).holdMask &= LOCKBIT_OFF(mode);
                    break;
                }
                mode += 1;
            }
        }

        /*
         * If no (more) held modes to report, see if PROC is waiting for a
         * lock on this lock.
         */
        if !granted {
            if (*instance).waitLockMode != NoLock {
                /* Yes, so report it with proper mode */
                mode = (*instance).waitLockMode;

                /*
                 * We are now done with this PROCLOCK, so advance pointer to
                 * continue with next one on next call.
                 */
                (*mystatus).currIdx += 1;
            } else {
                /*
                 * Okay, we've displayed all the locks associated with this
                 * PROCLOCK, proceed to the next one.
                 */
                (*mystatus).currIdx += 1;
                continue;
            }
        }

        /*
         * Form tuple with appropriate data.
         */

        /* the uint8 is promoted to int for the comparison */
        if (*instance).locktag.locktag_type as c_int <= LOCKTAG_LAST_TYPE {
            locktypename = LockTagTypeNames.0[(*instance).locktag.locktag_type as usize];
        } else {
            snprintf!(
                tnbuf.as_mut_ptr(),
                size_of_val(&tnbuf),
                "unknown %d",
                (*instance).locktag.locktag_type as c_int
            );
            locktypename = tnbuf.as_ptr();
        }
        values[0] = CStringGetTextDatum(locktypename);

        match (*instance).locktag.locktag_type as LockTagType {
            LOCKTAG_RELATION | LOCKTAG_RELATION_EXTEND => {
                values[1] = ObjectIdGetDatum((*instance).locktag.locktag_field1);
                values[2] = ObjectIdGetDatum((*instance).locktag.locktag_field2);
                nulls[3] = true;
                nulls[4] = true;
                nulls[5] = true;
                nulls[6] = true;
                nulls[7] = true;
                nulls[8] = true;
                nulls[9] = true;
            }
            LOCKTAG_DATABASE_FROZEN_IDS => {
                values[1] = ObjectIdGetDatum((*instance).locktag.locktag_field1);
                nulls[2] = true;
                nulls[3] = true;
                nulls[4] = true;
                nulls[5] = true;
                nulls[6] = true;
                nulls[7] = true;
                nulls[8] = true;
                nulls[9] = true;
            }
            LOCKTAG_PAGE => {
                values[1] = ObjectIdGetDatum((*instance).locktag.locktag_field1);
                values[2] = ObjectIdGetDatum((*instance).locktag.locktag_field2);
                values[3] = UInt32GetDatum((*instance).locktag.locktag_field3);
                nulls[4] = true;
                nulls[5] = true;
                nulls[6] = true;
                nulls[7] = true;
                nulls[8] = true;
                nulls[9] = true;
            }
            LOCKTAG_TUPLE => {
                values[1] = ObjectIdGetDatum((*instance).locktag.locktag_field1);
                values[2] = ObjectIdGetDatum((*instance).locktag.locktag_field2);
                values[3] = UInt32GetDatum((*instance).locktag.locktag_field3);
                values[4] = UInt16GetDatum((*instance).locktag.locktag_field4);
                nulls[5] = true;
                nulls[6] = true;
                nulls[7] = true;
                nulls[8] = true;
                nulls[9] = true;
            }
            LOCKTAG_TRANSACTION => {
                values[6] = TransactionIdGetDatum((*instance).locktag.locktag_field1);
                nulls[1] = true;
                nulls[2] = true;
                nulls[3] = true;
                nulls[4] = true;
                nulls[5] = true;
                nulls[7] = true;
                nulls[8] = true;
                nulls[9] = true;
            }
            LOCKTAG_VIRTUALTRANSACTION => {
                /* the uint32 field1 is converted to ProcNumber, an int */
                values[5] = VXIDGetDatum(
                    (*instance).locktag.locktag_field1 as ProcNumber,
                    (*instance).locktag.locktag_field2,
                );
                nulls[1] = true;
                nulls[2] = true;
                nulls[3] = true;
                nulls[4] = true;
                nulls[6] = true;
                nulls[7] = true;
                nulls[8] = true;
                nulls[9] = true;
            }
            LOCKTAG_SPECULATIVE_TOKEN => {
                values[6] = TransactionIdGetDatum((*instance).locktag.locktag_field1);
                values[8] = ObjectIdGetDatum((*instance).locktag.locktag_field2);
                nulls[1] = true;
                nulls[2] = true;
                nulls[3] = true;
                nulls[4] = true;
                nulls[5] = true;
                nulls[7] = true;
                nulls[9] = true;
            }
            LOCKTAG_APPLY_TRANSACTION => {
                values[1] = ObjectIdGetDatum((*instance).locktag.locktag_field1);
                values[8] = ObjectIdGetDatum((*instance).locktag.locktag_field2);
                values[6] = ObjectIdGetDatum((*instance).locktag.locktag_field3);
                /* the uint16 field4 is converted to int16 */
                values[9] = Int16GetDatum((*instance).locktag.locktag_field4 as int16);
                nulls[2] = true;
                nulls[3] = true;
                nulls[4] = true;
                nulls[5] = true;
                nulls[7] = true;
            }
            /* LOCKTAG_OBJECT, LOCKTAG_USERLOCK, LOCKTAG_ADVISORY: */
            _ => {
                /* treat unknown locktags like OBJECT */
                values[1] = ObjectIdGetDatum((*instance).locktag.locktag_field1);
                values[7] = ObjectIdGetDatum((*instance).locktag.locktag_field2);
                values[8] = ObjectIdGetDatum((*instance).locktag.locktag_field3);
                /* the uint16 field4 is converted to int16 */
                values[9] = Int16GetDatum((*instance).locktag.locktag_field4 as int16);
                nulls[2] = true;
                nulls[3] = true;
                nulls[4] = true;
                nulls[5] = true;
                nulls[6] = true;
            }
        }

        values[10] = VXIDGetDatum(
            (*instance).vxid.procNumber,
            (*instance).vxid.localTransactionId,
        );
        if (*instance).pid != 0 {
            values[11] = Int32GetDatum((*instance).pid);
        } else {
            nulls[11] = true;
        }
        /* the uint8 lockmethodid is converted to LOCKMETHODID, a uint16 */
        values[12] = CStringGetTextDatum(GetLockmodeName(
            (*instance).locktag.locktag_lockmethodid as LOCKMETHODID,
            mode,
        ));
        values[13] = BoolGetDatum(granted);
        values[14] = BoolGetDatum((*instance).fastpath);
        if !granted && (*instance).waitStart != 0 {
            values[15] = TimestampTzGetDatum((*instance).waitStart);
        } else {
            nulls[15] = true;
        }

        tuple = heap_form_tuple((*funcctx).tuple_desc, values.as_ptr(), nulls.as_ptr());
        result = HeapTupleGetDatum(tuple);
        SRF_RETURN_NEXT!(fcinfo, funcctx, result);
    }

    /*
     * Have returned all regular locks. Now start on the SIREAD predicate
     * locks.
     */
    predLockData = (*mystatus).predLockData;
    if (*mystatus).predLockIdx < (*predLockData).nelements {
        let lockType: PredicateLockTargetType;

        let predTag: *mut PREDICATELOCKTARGETTAG = (*predLockData)
            .locktags
            .offset((*mystatus).predLockIdx as isize);
        let xact: *mut SERIALIZABLEXACT = (*predLockData)
            .xacts
            .offset((*mystatus).predLockIdx as isize);
        let mut values: [Datum; NUM_LOCK_STATUS_COLUMNS as usize] =
            [0; NUM_LOCK_STATUS_COLUMNS as usize];
        let mut nulls: [bool; NUM_LOCK_STATUS_COLUMNS as usize] =
            [false; NUM_LOCK_STATUS_COLUMNS as usize];
        let tuple: HeapTuple;
        let result: Datum;

        (*mystatus).predLockIdx += 1;

        /*
         * Form tuple with appropriate data.
         */

        /* lock type */
        /* the int expression is converted to the enum type */
        lockType = GET_PREDICATELOCKTARGETTAG_TYPE(*predTag) as PredicateLockTargetType;

        /* lockType is one of the three enumerators, so the index is in bounds */
        values[0] = CStringGetTextDatum(PredicateLockTagTypeNames.0[lockType as usize]);

        /* lock target */
        values[1] = ObjectIdGetDatum(GET_PREDICATELOCKTARGETTAG_DB(*predTag));
        values[2] = ObjectIdGetDatum(GET_PREDICATELOCKTARGETTAG_RELATION(*predTag));
        if lockType == PREDLOCKTAG_TUPLE {
            values[4] = UInt16GetDatum(GET_PREDICATELOCKTARGETTAG_OFFSET(*predTag));
        } else {
            nulls[4] = true;
        }
        if (lockType == PREDLOCKTAG_TUPLE) || (lockType == PREDLOCKTAG_PAGE) {
            values[3] = UInt32GetDatum(GET_PREDICATELOCKTARGETTAG_PAGE(*predTag));
        } else {
            nulls[3] = true;
        }

        /* these fields are targets for other types of locks */
        nulls[5] = true; /* virtualxid */
        nulls[6] = true; /* transactionid */
        nulls[7] = true; /* classid */
        nulls[8] = true; /* objid */
        nulls[9] = true; /* objsubid */

        /* lock holder */
        values[10] = VXIDGetDatum((*xact).vxid.procNumber, (*xact).vxid.localTransactionId);
        if (*xact).pid != 0 {
            values[11] = Int32GetDatum((*xact).pid);
        } else {
            nulls[11] = true;
        }

        /*
         * Lock mode. Currently all predicate locks are SIReadLocks, which are
         * always held (never waiting) and have no fast path
         */
        values[12] = CStringGetTextDatum(c"SIReadLock".as_ptr());
        values[13] = BoolGetDatum(true);
        values[14] = BoolGetDatum(false);
        nulls[15] = true;

        tuple = heap_form_tuple((*funcctx).tuple_desc, values.as_ptr(), nulls.as_ptr());
        result = HeapTupleGetDatum(tuple);
        SRF_RETURN_NEXT!(fcinfo, funcctx, result);
    }

    SRF_RETURN_DONE!(fcinfo, funcctx);
}

/*
 * pg_blocking_pids - produce an array of the PIDs blocking given PID
 *
 * The reported PIDs are those that hold a lock conflicting with blocked_pid's
 * current request (hard block), or are requesting such a lock and are ahead
 * of blocked_pid in the lock's wait queue (soft block).
 *
 * In parallel-query cases, we report all PIDs blocking any member of the
 * given PID's lock group, and the reported PIDs are those of the blocking
 * PIDs' lock group leaders.  This allows callers to compare the result to
 * lists of clients' pg_backend_pid() results even during a parallel query.
 *
 * Parallel query makes it possible for there to be duplicate PIDs in the
 * result (either because multiple waiters are blocked by same PID, or
 * because multiple blockers have same group leader PID).  We do not bother
 * to eliminate such duplicates from the result.
 *
 * We need not consider predicate locks here, since those don't block anything.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_blocking_pids(fcinfo: FunctionCallInfo) -> Datum {
    let blocked_pid: c_int = PG_GETARG_INT32(fcinfo, 0);
    let arrayelems: *mut Datum;
    let mut narrayelems: c_int;
    let lockData: *mut BlockedProcsData; /* state data from lmgr */
    let mut i: c_int;
    let mut j: c_int;

    /* Collect a snapshot of lock manager state */
    lockData = GetBlockerStatusData(blocked_pid);

    /* We can't need more output entries than there are reported PROCLOCKs */
    /* int * size_t is computed in size_t */
    arrayelems =
        palloc(((*lockData).nlocks as Size).wrapping_mul(size_of::<Datum>())) as *mut Datum;
    narrayelems = 0;

    /* For each blocked proc in the lock group ... */
    i = 0;
    while i < (*lockData).nprocs {
        let bproc: *mut BlockedProcData = (*lockData).procs.offset(i as isize);
        let instances: *mut LockInstanceData =
            (*lockData).locks.offset((*bproc).first_lock as isize);
        let preceding_waiters: *mut c_int = (*lockData)
            .waiter_pids
            .offset((*bproc).first_waiter as isize);
        let mut blocked_instance: *mut LockInstanceData;
        let lockMethodTable: LockMethod;
        let conflictMask: c_int;

        /*
         * Locate the blocked proc's own entry in the LockInstanceData array.
         * There should be exactly one matching entry.
         */
        blocked_instance = null_mut();
        j = 0;
        while j < (*bproc).num_locks {
            let instance: *mut LockInstanceData = instances.offset(j as isize);

            if (*instance).pid == (*bproc).pid {
                Assert!(blocked_instance.is_null());
                blocked_instance = instance;
            }
            j += 1;
        }
        Assert!(!blocked_instance.is_null());

        lockMethodTable = GetLockTagsMethodTable(&raw const (*blocked_instance).locktag);
        conflictMask = *(*lockMethodTable)
            .conflictTab
            .offset((*blocked_instance).waitLockMode as isize);

        /* Now scan the PROCLOCK data for conflicting procs */
        j = 0;
        while j < (*bproc).num_locks {
            let instance: *mut LockInstanceData = instances.offset(j as isize);

            /* A proc never blocks itself, so ignore that entry */
            if instance == blocked_instance {
                j += 1;
                continue;
            }

            /*
             * Members of the same lock group don't block each other, either,
             * except on relation extension locks (see LockCheckConflicts()).
             */
            /* the uint8 is promoted to int, as is the enumerator */
            if (*instance).leaderPid == (*blocked_instance).leaderPid
                && (*blocked_instance).locktag.locktag_type as c_int
                    != LOCKTAG_RELATION_EXTEND as c_int
            {
                j += 1;
                continue;
            }

            if conflictMask & (*instance).holdMask != 0 {
                /* hard block: blocked by lock already held by this entry */
            } else if (*instance).waitLockMode != NoLock
                && (conflictMask & LOCKBIT_ON((*instance).waitLockMode)) != 0
            {
                /* conflict in lock requests; who's in front in wait queue? */
                let mut ahead: bool = false;
                let mut k: c_int;

                k = 0;
                while k < (*bproc).num_waiters {
                    if *preceding_waiters.offset(k as isize) == (*instance).pid {
                        /* soft block: this entry is ahead of blocked proc */
                        ahead = true;
                        break;
                    }
                    k += 1;
                }
                if !ahead {
                    j += 1;
                    continue; /* not blocked by this entry */
                }
            } else {
                /* not blocked by this entry */
                j += 1;
                continue;
            }

            /* blocked by this entry, so emit a record */
            *arrayelems.offset(narrayelems as isize) = Int32GetDatum((*instance).leaderPid);
            narrayelems += 1;
            j += 1;
        }
        i += 1;
    }

    /* Assert we didn't overrun arrayelems[] */
    Assert!(narrayelems <= (*lockData).nlocks);

    /* PG_RETURN_ARRAYTYPE_P() */
    PointerGetDatum(construct_array_builtin(
        arrayelems,
        narrayelems,
        INT4OID as Oid,
    ))
}

/*
 * pg_safe_snapshot_blocking_pids - produce an array of the PIDs blocking
 * given PID from getting a safe snapshot
 *
 * XXX this does not consider parallel-query cases; not clear how big a
 * problem that is in practice
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_safe_snapshot_blocking_pids(fcinfo: FunctionCallInfo) -> Datum {
    let blocked_pid: c_int = PG_GETARG_INT32(fcinfo, 0);
    let blockers: *mut c_int;
    let num_blockers: c_int;
    let blocker_datums: *mut Datum;

    /* A buffer big enough for any possible blocker list without truncation */
    /* int * size_t is computed in size_t */
    blockers = palloc((MaxBackends as Size).wrapping_mul(size_of::<c_int>())) as *mut c_int;

    /* Collect a snapshot of processes waited for by GetSafeSnapshot */
    num_blockers = GetSafeSnapshotBlockingPids(blocked_pid, blockers, MaxBackends);

    /* Convert int array to Datum array */
    if num_blockers > 0 {
        let mut i: c_int;

        /* int * size_t is computed in size_t */
        blocker_datums =
            palloc((num_blockers as Size).wrapping_mul(size_of::<Datum>())) as *mut Datum;
        i = 0;
        while i < num_blockers {
            *blocker_datums.offset(i as isize) = Int32GetDatum(*blockers.offset(i as isize));
            i += 1;
        }
    } else {
        blocker_datums = null_mut();
    }

    /* PG_RETURN_ARRAYTYPE_P() */
    PointerGetDatum(construct_array_builtin(
        blocker_datums,
        num_blockers,
        INT4OID as Oid,
    ))
}

/*
 * Functions for manipulating advisory locks
 *
 * We make use of the locktag fields as follows:
 *
 *	field1: MyDatabaseId ... ensures locks are local to each database
 *	field2: first of 2 int4 keys, or high-order half of an int8 key
 *	field3: second of 2 int4 keys, or low-order half of an int8 key
 *	field4: 1 if using an int8 key, 2 if using 2 int4 keys
 */

/*
 * #define SET_LOCKTAG_INT64(tag, key64) \
 *	SET_LOCKTAG_ADVISORY(tag, \
 *						 MyDatabaseId, \
 *						 (uint32) ((key64) >> 32), \
 *						 (uint32) (key64), \
 *						 1)
 *
 * The macro assigns to the fields of the lvalue tag; this takes its address.
 * key64 is always an int64: the shift is arithmetic and both halves are
 * truncated to uint32.  The int 1 is converted to the uint16 field4.
 */
#[inline(always)]
unsafe fn SET_LOCKTAG_INT64(tag: *mut LOCKTAG, key64: int64) {
    SET_LOCKTAG_ADVISORY(
        tag,
        MyDatabaseId,
        (key64 >> 32) as uint32,
        key64 as uint32,
        1,
    );
}

/*
 * #define SET_LOCKTAG_INT32(tag, key1, key2) \
 *	SET_LOCKTAG_ADVISORY(tag, MyDatabaseId, key1, key2, 2)
 *
 * key1 and key2 are always int32s, converted to the uint32 fields by the
 * assignments.  The int 2 is converted to the uint16 field4.
 */
#[inline(always)]
unsafe fn SET_LOCKTAG_INT32(tag: *mut LOCKTAG, key1: int32, key2: int32) {
    SET_LOCKTAG_ADVISORY(tag, MyDatabaseId, key1 as uint32, key2 as uint32, 2);
}

/*
 * pg_advisory_lock(int8) - acquire exclusive lock on an int8 key
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_advisory_lock_int8(fcinfo: FunctionCallInfo) -> Datum {
    let key: int64 = PG_GETARG_INT64(fcinfo, 0);
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_INT64(tag.as_mut_ptr(), key);

    let _ = LockAcquire(tag.as_ptr(), ExclusiveLock, true, false);

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * pg_advisory_xact_lock(int8) - acquire xact scoped
 * exclusive lock on an int8 key
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_advisory_xact_lock_int8(fcinfo: FunctionCallInfo) -> Datum {
    let key: int64 = PG_GETARG_INT64(fcinfo, 0);
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_INT64(tag.as_mut_ptr(), key);

    let _ = LockAcquire(tag.as_ptr(), ExclusiveLock, false, false);

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * pg_advisory_lock_shared(int8) - acquire share lock on an int8 key
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_advisory_lock_shared_int8(fcinfo: FunctionCallInfo) -> Datum {
    let key: int64 = PG_GETARG_INT64(fcinfo, 0);
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_INT64(tag.as_mut_ptr(), key);

    let _ = LockAcquire(tag.as_ptr(), ShareLock, true, false);

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * pg_advisory_xact_lock_shared(int8) - acquire xact scoped
 * share lock on an int8 key
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_advisory_xact_lock_shared_int8(fcinfo: FunctionCallInfo) -> Datum {
    let key: int64 = PG_GETARG_INT64(fcinfo, 0);
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_INT64(tag.as_mut_ptr(), key);

    let _ = LockAcquire(tag.as_ptr(), ShareLock, false, false);

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * pg_try_advisory_lock(int8) - acquire exclusive lock on an int8 key, no wait
 *
 * Returns true if successful, false if lock not available
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_try_advisory_lock_int8(fcinfo: FunctionCallInfo) -> Datum {
    let key: int64 = PG_GETARG_INT64(fcinfo, 0);
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();
    let res: LockAcquireResult;

    SET_LOCKTAG_INT64(tag.as_mut_ptr(), key);

    res = LockAcquire(tag.as_ptr(), ExclusiveLock, true, true);

    BoolGetDatum(res != LOCKACQUIRE_NOT_AVAIL)
}

/*
 * pg_try_advisory_xact_lock(int8) - acquire xact scoped
 * exclusive lock on an int8 key, no wait
 *
 * Returns true if successful, false if lock not available
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_try_advisory_xact_lock_int8(fcinfo: FunctionCallInfo) -> Datum {
    let key: int64 = PG_GETARG_INT64(fcinfo, 0);
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();
    let res: LockAcquireResult;

    SET_LOCKTAG_INT64(tag.as_mut_ptr(), key);

    res = LockAcquire(tag.as_ptr(), ExclusiveLock, false, true);

    BoolGetDatum(res != LOCKACQUIRE_NOT_AVAIL)
}

/*
 * pg_try_advisory_lock_shared(int8) - acquire share lock on an int8 key, no wait
 *
 * Returns true if successful, false if lock not available
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_try_advisory_lock_shared_int8(fcinfo: FunctionCallInfo) -> Datum {
    let key: int64 = PG_GETARG_INT64(fcinfo, 0);
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();
    let res: LockAcquireResult;

    SET_LOCKTAG_INT64(tag.as_mut_ptr(), key);

    res = LockAcquire(tag.as_ptr(), ShareLock, true, true);

    BoolGetDatum(res != LOCKACQUIRE_NOT_AVAIL)
}

/*
 * pg_try_advisory_xact_lock_shared(int8) - acquire xact scoped
 * share lock on an int8 key, no wait
 *
 * Returns true if successful, false if lock not available
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_try_advisory_xact_lock_shared_int8(fcinfo: FunctionCallInfo) -> Datum {
    let key: int64 = PG_GETARG_INT64(fcinfo, 0);
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();
    let res: LockAcquireResult;

    SET_LOCKTAG_INT64(tag.as_mut_ptr(), key);

    res = LockAcquire(tag.as_ptr(), ShareLock, false, true);

    BoolGetDatum(res != LOCKACQUIRE_NOT_AVAIL)
}

/*
 * pg_advisory_unlock(int8) - release exclusive lock on an int8 key
 *
 * Returns true if successful, false if lock was not held
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_advisory_unlock_int8(fcinfo: FunctionCallInfo) -> Datum {
    let key: int64 = PG_GETARG_INT64(fcinfo, 0);
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();
    let res: bool;

    SET_LOCKTAG_INT64(tag.as_mut_ptr(), key);

    res = LockRelease(tag.as_ptr(), ExclusiveLock, true);

    BoolGetDatum(res)
}

/*
 * pg_advisory_unlock_shared(int8) - release share lock on an int8 key
 *
 * Returns true if successful, false if lock was not held
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_advisory_unlock_shared_int8(fcinfo: FunctionCallInfo) -> Datum {
    let key: int64 = PG_GETARG_INT64(fcinfo, 0);
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();
    let res: bool;

    SET_LOCKTAG_INT64(tag.as_mut_ptr(), key);

    res = LockRelease(tag.as_ptr(), ShareLock, true);

    BoolGetDatum(res)
}

/*
 * pg_advisory_lock(int4, int4) - acquire exclusive lock on 2 int4 keys
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_advisory_lock_int4(fcinfo: FunctionCallInfo) -> Datum {
    let key1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let key2: int32 = PG_GETARG_INT32(fcinfo, 1);
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_INT32(tag.as_mut_ptr(), key1, key2);

    let _ = LockAcquire(tag.as_ptr(), ExclusiveLock, true, false);

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * pg_advisory_xact_lock(int4, int4) - acquire xact scoped
 * exclusive lock on 2 int4 keys
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_advisory_xact_lock_int4(fcinfo: FunctionCallInfo) -> Datum {
    let key1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let key2: int32 = PG_GETARG_INT32(fcinfo, 1);
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_INT32(tag.as_mut_ptr(), key1, key2);

    let _ = LockAcquire(tag.as_ptr(), ExclusiveLock, false, false);

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * pg_advisory_lock_shared(int4, int4) - acquire share lock on 2 int4 keys
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_advisory_lock_shared_int4(fcinfo: FunctionCallInfo) -> Datum {
    let key1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let key2: int32 = PG_GETARG_INT32(fcinfo, 1);
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_INT32(tag.as_mut_ptr(), key1, key2);

    let _ = LockAcquire(tag.as_ptr(), ShareLock, true, false);

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * pg_advisory_xact_lock_shared(int4, int4) - acquire xact scoped
 * share lock on 2 int4 keys
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_advisory_xact_lock_shared_int4(fcinfo: FunctionCallInfo) -> Datum {
    let key1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let key2: int32 = PG_GETARG_INT32(fcinfo, 1);
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_INT32(tag.as_mut_ptr(), key1, key2);

    let _ = LockAcquire(tag.as_ptr(), ShareLock, false, false);

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * pg_try_advisory_lock(int4, int4) - acquire exclusive lock on 2 int4 keys, no wait
 *
 * Returns true if successful, false if lock not available
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_try_advisory_lock_int4(fcinfo: FunctionCallInfo) -> Datum {
    let key1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let key2: int32 = PG_GETARG_INT32(fcinfo, 1);
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();
    let res: LockAcquireResult;

    SET_LOCKTAG_INT32(tag.as_mut_ptr(), key1, key2);

    res = LockAcquire(tag.as_ptr(), ExclusiveLock, true, true);

    BoolGetDatum(res != LOCKACQUIRE_NOT_AVAIL)
}

/*
 * pg_try_advisory_xact_lock(int4, int4) - acquire xact scoped
 * exclusive lock on 2 int4 keys, no wait
 *
 * Returns true if successful, false if lock not available
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_try_advisory_xact_lock_int4(fcinfo: FunctionCallInfo) -> Datum {
    let key1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let key2: int32 = PG_GETARG_INT32(fcinfo, 1);
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();
    let res: LockAcquireResult;

    SET_LOCKTAG_INT32(tag.as_mut_ptr(), key1, key2);

    res = LockAcquire(tag.as_ptr(), ExclusiveLock, false, true);

    BoolGetDatum(res != LOCKACQUIRE_NOT_AVAIL)
}

/*
 * pg_try_advisory_lock_shared(int4, int4) - acquire share lock on 2 int4 keys, no wait
 *
 * Returns true if successful, false if lock not available
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_try_advisory_lock_shared_int4(fcinfo: FunctionCallInfo) -> Datum {
    let key1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let key2: int32 = PG_GETARG_INT32(fcinfo, 1);
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();
    let res: LockAcquireResult;

    SET_LOCKTAG_INT32(tag.as_mut_ptr(), key1, key2);

    res = LockAcquire(tag.as_ptr(), ShareLock, true, true);

    BoolGetDatum(res != LOCKACQUIRE_NOT_AVAIL)
}

/*
 * pg_try_advisory_xact_lock_shared(int4, int4) - acquire xact scoped
 * share lock on 2 int4 keys, no wait
 *
 * Returns true if successful, false if lock not available
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_try_advisory_xact_lock_shared_int4(fcinfo: FunctionCallInfo) -> Datum {
    let key1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let key2: int32 = PG_GETARG_INT32(fcinfo, 1);
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();
    let res: LockAcquireResult;

    SET_LOCKTAG_INT32(tag.as_mut_ptr(), key1, key2);

    res = LockAcquire(tag.as_ptr(), ShareLock, false, true);

    BoolGetDatum(res != LOCKACQUIRE_NOT_AVAIL)
}

/*
 * pg_advisory_unlock(int4, int4) - release exclusive lock on 2 int4 keys
 *
 * Returns true if successful, false if lock was not held
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_advisory_unlock_int4(fcinfo: FunctionCallInfo) -> Datum {
    let key1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let key2: int32 = PG_GETARG_INT32(fcinfo, 1);
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();
    let res: bool;

    SET_LOCKTAG_INT32(tag.as_mut_ptr(), key1, key2);

    res = LockRelease(tag.as_ptr(), ExclusiveLock, true);

    BoolGetDatum(res)
}

/*
 * pg_advisory_unlock_shared(int4, int4) - release share lock on 2 int4 keys
 *
 * Returns true if successful, false if lock was not held
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_advisory_unlock_shared_int4(fcinfo: FunctionCallInfo) -> Datum {
    let key1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let key2: int32 = PG_GETARG_INT32(fcinfo, 1);
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();
    let res: bool;

    SET_LOCKTAG_INT32(tag.as_mut_ptr(), key1, key2);

    res = LockRelease(tag.as_ptr(), ShareLock, true);

    BoolGetDatum(res)
}

/*
 * pg_advisory_unlock_all() - release all advisory locks
 */
#[allow(unused_variables)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_advisory_unlock_all(fcinfo: FunctionCallInfo) -> Datum {
    /* the int USER_LOCKMETHOD is converted to LOCKMETHODID, a uint16 */
    LockReleaseSession(USER_LOCKMETHOD as LOCKMETHODID);

    /* PG_RETURN_VOID() */
    0 as Datum
}
