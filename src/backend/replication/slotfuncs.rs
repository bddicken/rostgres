/*-------------------------------------------------------------------------
 *
 * slotfuncs.rs
 *	   Support functions for replication slots
 *
 * Copyright (c) 2012-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/replication/slotfuncs.rs
 *
 *
 * Ported from slotfuncs.c.
 *-------------------------------------------------------------------------
 */

use core::ffi::{CStr, c_char, c_int};
use core::mem::{size_of_val, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::{memset, strcmp};
use pg_sys::*;

pg_check_decl!(pg_create_physical_replication_slot(_));
pg_check_decl!(pg_create_logical_replication_slot(_));
pg_check_decl!(pg_drop_replication_slot(_));
pg_check_decl!(pg_get_replication_slots(_));
pg_check_decl!(pg_replication_slot_advance(_));
pg_check_decl!(pg_copy_logical_replication_slot_a(_));
pg_check_decl!(pg_copy_logical_replication_slot_b(_));
pg_check_decl!(pg_copy_logical_replication_slot_c(_));
pg_check_decl!(pg_copy_physical_replication_slot_a(_));
pg_check_decl!(pg_copy_physical_replication_slot_b(_));
pg_check_decl!(pg_sync_replication_slots(_));

/*
 * Map SlotSyncSkipReason enum values to human-readable names.
 */
static SlotSyncSkipReasonNames: [&CStr; 5] = [
    /* [SS_SKIP_NONE] = */ c"none",
    /* [SS_SKIP_WAL_NOT_FLUSHED] = */ c"wal_not_flushed",
    /* [SS_SKIP_WAL_OR_ROWS_REMOVED] = */ c"wal_or_rows_removed",
    /* [SS_SKIP_NO_CONSISTENT_SNAPSHOT] = */ c"no_consistent_snapshot",
    /* [SS_SKIP_INVALID] = */ c"slot_invalidated",
];

/* the C's designated initializers, checked against the enum's values */
const _: () = assert!(SS_SKIP_NONE == 0);
const _: () = assert!(SS_SKIP_WAL_NOT_FLUSHED == 1);
const _: () = assert!(SS_SKIP_WAL_OR_ROWS_REMOVED == 2);
const _: () = assert!(SS_SKIP_NO_CONSISTENT_SNAPSHOT == 3);
const _: () = assert!(SS_SKIP_INVALID == 4);

/* &ReplicationSlotCtl->replication_slots[i]: a flexible array, reached through a raw pointer */
#[inline(always)]
unsafe fn replication_slot_at(i: c_int) -> *mut ReplicationSlot {
    (&raw mut (*ReplicationSlotCtl).replication_slots)
        .cast::<ReplicationSlot>()
        .offset(i as isize)
}

/*
 * Helper function for creating a new physical replication slot with
 * given arguments. Note that this function doesn't release the created
 * slot.
 *
 * If restart_lsn is a valid value, we use it without WAL reservation
 * routine. So the caller must guarantee that WAL is available.
 */
unsafe fn create_physical_replication_slot(
    name: *mut c_char,
    immediately_reserve: bool,
    temporary: bool,
    restart_lsn: XLogRecPtr,
) {
    pg_func!(create_physical_replication_slot);
    Assert!(MyReplicationSlot.is_null());

    /* acquire replication slot, this will check for conflicting names */
    ReplicationSlotCreate(
        name,
        false,
        if temporary {
            RS_TEMPORARY
        } else {
            RS_PERSISTENT
        },
        false,
        false,
        false,
        false,
    );

    if immediately_reserve {
        /* Reserve WAL as the user asked for it */
        if !XLogRecPtrIsValid(restart_lsn) {
            ReplicationSlotReserveWal();
        } else {
            (*MyReplicationSlot).data.restart_lsn = restart_lsn;
        }

        /* Write this slot to disk */
        ReplicationSlotMarkDirty();
        ReplicationSlotSave();
    }
}

/*
 * SQL function for creating a new physical (streaming replication)
 * replication slot.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_create_physical_replication_slot(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_create_physical_replication_slot);
    let name: Name = PG_GETARG_NAME(fcinfo, 0);
    let immediately_reserve: bool = PG_GETARG_BOOL(fcinfo, 1);
    let temporary: bool = PG_GETARG_BOOL(fcinfo, 2);
    /* uninitialized in the C; every element heap_form_tuple() reads is set below */
    let mut values: [Datum; 2] = [0; 2];
    let mut nulls: [bool; 2] = [false; 2];
    let mut tupdesc: TupleDesc = null_mut();
    let tuple: HeapTuple;
    let result: Datum;

    if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
        elog!(ERROR, "return type must be a row type");
    }

    CheckSlotPermissions();

    CheckSlotRequirements(false);

    create_physical_replication_slot(
        NameStr(name),
        immediately_reserve,
        temporary,
        InvalidXLogRecPtr as XLogRecPtr,
    );

    values[0] = NameGetDatum(&raw const (*MyReplicationSlot).data.name);
    nulls[0] = false;

    if immediately_reserve {
        values[1] = LSNGetDatum((*MyReplicationSlot).data.restart_lsn);
        nulls[1] = false;
    } else {
        nulls[1] = true;
    }

    tuple = heap_form_tuple(tupdesc, values.as_ptr(), nulls.as_ptr());
    result = HeapTupleGetDatum(tuple);

    ReplicationSlotRelease();

    result
}

/*
 * Helper function for creating a new logical replication slot with
 * given arguments. Note that this function doesn't release the created
 * slot.
 *
 * When find_startpoint is false, the slot's confirmed_flush is not set; it's
 * caller's responsibility to ensure it's set to something sensible.
 */
/* XL_ROUTINE names every field of the routine; the macro would zero the rest */
#[allow(clippy::needless_update)]
unsafe fn create_logical_replication_slot(
    name: *mut c_char,
    plugin: *mut c_char,
    temporary: bool,
    two_phase: bool,
    failover: bool,
    restart_lsn: XLogRecPtr,
    find_startpoint: bool,
) {
    pg_func!(create_logical_replication_slot);
    #[allow(unused_assignments)] /* the C's initializer */
    let mut ctx: *mut LogicalDecodingContext = null_mut();

    Assert!(MyReplicationSlot.is_null());

    /*
     * Acquire a logical decoding slot, this will check for conflicting names.
     * Initially create persistent slot as ephemeral - that allows us to
     * nicely handle errors during initialization because it'll get dropped if
     * this transaction fails. We'll make it persistent at the end. Temporary
     * slots can be created as temporary from beginning as they get dropped on
     * error as well.
     */
    ReplicationSlotCreate(
        name,
        true,
        if temporary {
            RS_TEMPORARY
        } else {
            RS_EPHEMERAL
        },
        two_phase,
        false,
        failover,
        false,
    );

    /*
     * Ensure the logical decoding is enabled before initializing the logical
     * decoding context.
     */
    EnsureLogicalDecodingEnabled();

    /*
     * Outside of recovery, holding a valid logical slot prevents logical
     * decoding from being disabled. During recovery, however, replaying a
     * status change record can disable it at any time regardless of slot
     * existence, so we cannot assert that it is still enabled here. That is
     * harmless: such a replay invalidates slots, so this slot creation fails
     * afterwards.
     */
    Assert!(RecoveryInProgress() || IsLogicalDecodingEnabled());

    /*
     * Create logical decoding context to find start point or, if we don't
     * need it, to 1) bump slot's restart_lsn and xmin 2) check plugin sanity.
     *
     * Note: when !find_startpoint this is still important, because it's at
     * this point that the output plugin is validated.
     */
    ctx = CreateInitDecodingContext(
        plugin,
        NIL,
        false, /* just catalogs is OK */
        false, /* not repack */
        restart_lsn,
        XL_ROUTINE!(
            page_read: Some(read_local_xlog_page),
            segment_open: Some(wal_segment_open),
            segment_close: Some(wal_segment_close),
        ),
        None,
        None,
        None,
    );

    /*
     * If caller needs us to determine the decoding start point, do so now.
     * This might take a while.
     */
    if find_startpoint {
        DecodingContextFindStartpoint(ctx);
    }

    /* don't need the decoding context anymore */
    FreeDecodingContext(ctx);
}

/*
 * SQL function for creating a new logical replication slot.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_create_logical_replication_slot(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_create_logical_replication_slot);
    let name: Name = PG_GETARG_NAME(fcinfo, 0);
    let plugin: Name = PG_GETARG_NAME(fcinfo, 1);
    let temporary: bool = PG_GETARG_BOOL(fcinfo, 2);
    let two_phase: bool = PG_GETARG_BOOL(fcinfo, 3);
    let failover: bool = PG_GETARG_BOOL(fcinfo, 4);
    let result: Datum;
    let mut tupdesc: TupleDesc = null_mut();
    let tuple: HeapTuple;
    /* uninitialized in the C; set below */
    let mut values: [Datum; 2] = [0; 2];
    let mut nulls: [bool; 2] = [false; 2];

    if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
        elog!(ERROR, "return type must be a row type");
    }

    CheckSlotPermissions();

    CheckLogicalDecodingRequirements(false);

    create_logical_replication_slot(
        NameStr(name),
        NameStr(plugin),
        temporary,
        two_phase,
        failover,
        InvalidXLogRecPtr as XLogRecPtr,
        true,
    );

    values[0] = NameGetDatum(&raw const (*MyReplicationSlot).data.name);
    values[1] = LSNGetDatum((*MyReplicationSlot).data.confirmed_flush);

    memset(nulls.as_mut_ptr().cast(), 0, size_of_val(&nulls));

    tuple = heap_form_tuple(tupdesc, values.as_ptr(), nulls.as_ptr());
    result = HeapTupleGetDatum(tuple);

    /* ok, slot is now fully created, mark it as persistent if needed */
    if !temporary {
        ReplicationSlotPersist();
    }
    ReplicationSlotRelease();

    result
}

/*
 * SQL function for dropping a replication slot.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_drop_replication_slot(fcinfo: FunctionCallInfo) -> Datum {
    let name: Name = PG_GETARG_NAME(fcinfo, 0);

    CheckSlotPermissions();

    CheckSlotRequirements(false);

    ReplicationSlotDrop(NameStr(name), true);

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * pg_get_replication_slots - SQL SRF showing all replication slots
 * that currently exist on the database cluster.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_replication_slots(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_get_replication_slots);
    /* #define PG_GET_REPLICATION_SLOTS_COLS 21 */
    const PG_GET_REPLICATION_SLOTS_COLS: usize = 21;
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    let currlsn: XLogRecPtr;
    let mut slotno: c_int;

    /*
     * We don't require any special permission to see this function's data
     * because nothing should be sensitive. The most critical being the slot
     * name, which shouldn't contain anything particularly sensitive.
     */

    InitMaterializedSRF(fcinfo, 0);

    currlsn = GetXLogWriteRecPtr();

    LWLockAcquire(ReplicationSlotControlLock(), LW_SHARED);
    slotno = 0;
    /* (the sum of two GUCs, each at most MAX_BACKENDS) */
    while slotno < max_replication_slots.wrapping_add(max_repack_replication_slots) {
        let slot: *mut ReplicationSlot = replication_slot_at(slotno);
        let mut slot_contents: ReplicationSlot;
        /* uninitialized in the C; the memsets below set them */
        let mut values: [Datum; PG_GET_REPLICATION_SLOTS_COLS] = [0; PG_GET_REPLICATION_SLOTS_COLS];
        let mut nulls: [bool; PG_GET_REPLICATION_SLOTS_COLS] =
            [false; PG_GET_REPLICATION_SLOTS_COLS];
        let mut walstate: WALAvailability;
        let mut i: c_int;
        let cause: ReplicationSlotInvalidationCause;

        /* values[i++] and nulls[i++]: through raw pointers; i stays below 21 */
        let v: *mut Datum = values.as_mut_ptr();
        let n: *mut bool = nulls.as_mut_ptr();

        if !(*slot).in_use {
            slotno += 1;
            continue;
        }

        /* Copy slot contents while holding spinlock, then examine at leisure */
        SpinLockAcquire(&raw mut (*slot).mutex);
        slot_contents = *slot;
        SpinLockRelease(&raw mut (*slot).mutex);

        memset(v.cast(), 0, size_of_val(&values));
        memset(n.cast(), 0, size_of_val(&nulls));

        i = 0;
        *v.offset(i as isize) = NameGetDatum(&raw const slot_contents.data.name);
        i += 1;

        if slot_contents.data.database == InvalidOid {
            *n.offset(i as isize) = true;
            i += 1;
        } else {
            *v.offset(i as isize) = NameGetDatum(&raw const slot_contents.data.plugin);
            i += 1;
        }

        if slot_contents.data.database == InvalidOid {
            *v.offset(i as isize) = CStringGetTextDatum(c"physical".as_ptr());
            i += 1;
        } else {
            *v.offset(i as isize) = CStringGetTextDatum(c"logical".as_ptr());
            i += 1;
        }

        if slot_contents.data.database == InvalidOid {
            *n.offset(i as isize) = true;
            i += 1;
        } else {
            *v.offset(i as isize) = ObjectIdGetDatum(slot_contents.data.database);
            i += 1;
        }

        *v.offset(i as isize) = BoolGetDatum(slot_contents.data.persistency == RS_TEMPORARY);
        i += 1;
        *v.offset(i as isize) = BoolGetDatum(slot_contents.active_proc != INVALID_PROC_NUMBER);
        i += 1;

        if slot_contents.active_proc != INVALID_PROC_NUMBER {
            *v.offset(i as isize) =
                Int32GetDatum((*GetPGProcByNumber(slot_contents.active_proc)).pid);
            i += 1;
        } else {
            *n.offset(i as isize) = true;
            i += 1;
        }

        if slot_contents.data.xmin != InvalidTransactionId {
            *v.offset(i as isize) = TransactionIdGetDatum(slot_contents.data.xmin);
            i += 1;
        } else {
            *n.offset(i as isize) = true;
            i += 1;
        }

        if slot_contents.data.catalog_xmin != InvalidTransactionId {
            *v.offset(i as isize) = TransactionIdGetDatum(slot_contents.data.catalog_xmin);
            i += 1;
        } else {
            *n.offset(i as isize) = true;
            i += 1;
        }

        if XLogRecPtrIsValid(slot_contents.data.restart_lsn) {
            *v.offset(i as isize) = LSNGetDatum(slot_contents.data.restart_lsn);
            i += 1;
        } else {
            *n.offset(i as isize) = true;
            i += 1;
        }

        if XLogRecPtrIsValid(slot_contents.data.confirmed_flush) {
            *v.offset(i as isize) = LSNGetDatum(slot_contents.data.confirmed_flush);
            i += 1;
        } else {
            *n.offset(i as isize) = true;
            i += 1;
        }

        /*
         * If the slot has not been invalidated, test availability from
         * restart_lsn.
         */
        if slot_contents.data.invalidated != RS_INVAL_NONE {
            walstate = WALAVAIL_REMOVED;
        } else {
            walstate = GetWALAvailability(slot_contents.data.restart_lsn);
        }

        match walstate {
            WALAVAIL_INVALID_LSN => {
                *n.offset(i as isize) = true;
                i += 1;
            }

            WALAVAIL_RESERVED => {
                *v.offset(i as isize) = CStringGetTextDatum(c"reserved".as_ptr());
                i += 1;
            }

            WALAVAIL_EXTENDED => {
                *v.offset(i as isize) = CStringGetTextDatum(c"extended".as_ptr());
                i += 1;
            }

            WALAVAIL_UNRESERVED => {
                *v.offset(i as isize) = CStringGetTextDatum(c"unreserved".as_ptr());
                i += 1;
            }

            WALAVAIL_REMOVED => 'removed: {
                /*
                 * If we read the restart_lsn long enough ago, maybe that file
                 * has been removed by now.  However, the walsender could have
                 * moved forward enough that it jumped to another file after
                 * we looked.  If checkpointer signalled the process to
                 * termination, then it's definitely lost; but if a process is
                 * still alive, then "unreserved" seems more appropriate.
                 *
                 * If we do change it, save the state for safe_wal_size below.
                 */
                if XLogRecPtrIsValid(slot_contents.data.restart_lsn) {
                    let procno: ProcNumber;

                    SpinLockAcquire(&raw mut (*slot).mutex);
                    procno = (*slot).active_proc;
                    slot_contents.data.restart_lsn = (*slot).data.restart_lsn;
                    SpinLockRelease(&raw mut (*slot).mutex);
                    if procno != INVALID_PROC_NUMBER {
                        *v.offset(i as isize) = CStringGetTextDatum(c"unreserved".as_ptr());
                        i += 1;
                        walstate = WALAVAIL_UNRESERVED;
                        break 'removed;
                    }
                }
                *v.offset(i as isize) = CStringGetTextDatum(c"lost".as_ptr());
                i += 1;
            }

            /* the C's switch names every value and has no default */
            _ => {}
        }

        /*
         * safe_wal_size is only computed for slots that have not been lost,
         * and only if there's a configured maximum size.
         */
        if walstate == WALAVAIL_REMOVED || max_slot_wal_keep_size_mb < 0 {
            *n.offset(i as isize) = true;
            i += 1;
        } else {
            let mut targetSeg: XLogSegNo = 0; /* uninitialized in the C; XLByteToSeg sets it */
            let slotKeepSegs: uint64;
            let keepSegs: uint64;
            let failSeg: XLogSegNo;
            let mut failLSN: XLogRecPtr = 0; /* uninitialized in the C; set below */

            XLByteToSeg(
                slot_contents.data.restart_lsn,
                &raw mut targetSeg,
                wal_segment_size,
            );

            /* determine how many segments can be kept by slots */
            /* (the int is converted to uint64) */
            slotKeepSegs = XLogMBVarToSegs(max_slot_wal_keep_size_mb, wal_segment_size) as uint64;
            /* ditto for wal_keep_size */
            keepSegs = XLogMBVarToSegs(wal_keep_size_mb, wal_segment_size) as uint64;

            /* if currpos reaches failLSN, we lose our segment */
            failSeg = targetSeg
                .wrapping_add(Max(slotKeepSegs, keepSegs))
                .wrapping_add(1);
            XLogSegNoOffsetToRecPtr(failSeg, 0, wal_segment_size, &raw mut failLSN);

            /* (the uint64 difference is converted to int64) */
            *v.offset(i as isize) = Int64GetDatum(failLSN.wrapping_sub(currlsn) as int64);
            i += 1;
        }

        *v.offset(i as isize) = BoolGetDatum(slot_contents.data.two_phase);
        i += 1;

        if slot_contents.data.two_phase && XLogRecPtrIsValid(slot_contents.data.two_phase_at) {
            *v.offset(i as isize) = LSNGetDatum(slot_contents.data.two_phase_at);
            i += 1;
        } else {
            *n.offset(i as isize) = true;
            i += 1;
        }

        if slot_contents.inactive_since > 0 {
            *v.offset(i as isize) = TimestampTzGetDatum(slot_contents.inactive_since);
            i += 1;
        } else {
            *n.offset(i as isize) = true;
            i += 1;
        }

        cause = slot_contents.data.invalidated;

        if SlotIsPhysical(&raw const slot_contents) {
            *n.offset(i as isize) = true;
            i += 1;
        } else {
            /*
             * rows_removed and wal_level_insufficient are the only two
             * reasons for the logical slot's conflict with recovery.
             */
            if cause == RS_INVAL_HORIZON || cause == RS_INVAL_WAL_LEVEL {
                *v.offset(i as isize) = BoolGetDatum(true);
                i += 1;
            } else {
                *v.offset(i as isize) = BoolGetDatum(false);
                i += 1;
            }
        }

        if cause == RS_INVAL_NONE {
            *n.offset(i as isize) = true;
            i += 1;
        } else {
            *v.offset(i as isize) = CStringGetTextDatum(GetSlotInvalidationCauseName(cause));
            i += 1;
        }

        *v.offset(i as isize) = BoolGetDatum(slot_contents.data.failover);
        i += 1;

        *v.offset(i as isize) = BoolGetDatum(slot_contents.data.synced);
        i += 1;

        if slot_contents.slotsync_skip_reason == SS_SKIP_NONE {
            *n.offset(i as isize) = true;
            i += 1;
        } else {
            /* SlotSyncSkipReasonNames[slot_contents.slotsync_skip_reason] */
            *v.offset(i as isize) = CStringGetTextDatum(
                (*SlotSyncSkipReasonNames
                    .as_ptr()
                    .add(slot_contents.slotsync_skip_reason as usize))
                .as_ptr(),
            );
            i += 1;
        }

        Assert!(i == PG_GET_REPLICATION_SLOTS_COLS as c_int);

        tuplestore_putvalues((*rsinfo).setResult, (*rsinfo).setDesc, v, n);
        slotno += 1;
    }

    LWLockRelease(ReplicationSlotControlLock());

    0 as Datum
}

/*
 * Helper function for advancing our physical replication slot forward.
 *
 * The LSN position to move to is compared simply to the slot's restart_lsn,
 * knowing that any position older than that would be removed by successive
 * checkpoints.
 */
unsafe fn pg_physical_replication_slot_advance(moveto: XLogRecPtr) -> XLogRecPtr {
    pg_func!(pg_physical_replication_slot_advance);
    let startlsn: XLogRecPtr = (*MyReplicationSlot).data.restart_lsn;
    let mut retlsn: XLogRecPtr = startlsn;

    Assert!(XLogRecPtrIsValid(moveto));

    if startlsn < moveto {
        SpinLockAcquire(&raw mut (*MyReplicationSlot).mutex);
        (*MyReplicationSlot).data.restart_lsn = moveto;
        SpinLockRelease(&raw mut (*MyReplicationSlot).mutex);
        retlsn = moveto;

        /*
         * Dirty the slot so as it is written out at the next checkpoint. Note
         * that the LSN position advanced may still be lost in the event of a
         * crash, but this makes the data consistent after a clean shutdown.
         */
        ReplicationSlotMarkDirty();

        /*
         * Wake up logical walsenders holding logical failover slots after
         * updating the restart_lsn of the physical slot.
         */
        PhysicalWakeupLogicalWalSnd();
    }

    retlsn
}

/*
 * Advance our logical replication slot forward. See
 * LogicalSlotAdvanceAndCheckSnapState for details.
 */
unsafe fn pg_logical_replication_slot_advance(moveto: XLogRecPtr) -> XLogRecPtr {
    LogicalSlotAdvanceAndCheckSnapState(moveto, null_mut())
}

/*
 * SQL function for moving the position in a replication slot.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_replication_slot_advance(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_replication_slot_advance);
    let slotname: Name = PG_GETARG_NAME(fcinfo, 0);
    let mut moveto: XLogRecPtr = PG_GETARG_LSN(fcinfo, 1);
    let endlsn: XLogRecPtr;
    let minlsn: XLogRecPtr;
    let mut tupdesc: TupleDesc = null_mut();
    /* uninitialized in the C; set below */
    let mut values: [Datum; 2] = [0; 2];
    let mut nulls: [bool; 2] = [false; 2];
    let tuple: HeapTuple;
    let result: Datum;

    Assert!(MyReplicationSlot.is_null());

    CheckSlotPermissions();

    if !XLogRecPtrIsValid(moveto) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid target WAL LSN")
        );
    }

    /* Build a tuple descriptor for our result type */
    if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
        elog!(ERROR, "return type must be a row type");
    }

    /*
     * We can't move slot past what's been flushed/replayed so clamp the
     * target position accordingly.
     */
    /*
     * Min(x, y) is ((x) < (y) ? (x) : (y)): the C calls GetFlushRecPtr() or
     * GetXLogReplayRecPtr() a second time when it returns the second operand,
     * and so does the port.
     */
    if !RecoveryInProgress() {
        moveto = if moveto < GetFlushRecPtr(null_mut()) {
            moveto
        } else {
            GetFlushRecPtr(null_mut())
        };
    } else {
        moveto = if moveto < GetXLogReplayRecPtr(null_mut()) {
            moveto
        } else {
            GetXLogReplayRecPtr(null_mut())
        };
    }

    /* Acquire the slot so we "own" it */
    ReplicationSlotAcquire(NameStr(slotname), true, true);

    /* A slot whose restart_lsn has never been reserved cannot be advanced */
    if !XLogRecPtrIsValid((*MyReplicationSlot).data.restart_lsn) {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "replication slot \"%s\" cannot be advanced",
                NameStr(slotname)
            ),
            errdetail!("This slot has never previously reserved WAL, or it has been invalidated.")
        );
    }

    /*
     * Check if the slot is not moving backwards.  Physical slots rely simply
     * on restart_lsn as a minimum point, while logical slots have confirmed
     * consumption up to confirmed_flush, meaning that in both cases data
     * older than that is not available anymore.
     */
    if OidIsValid((*MyReplicationSlot).data.database) {
        minlsn = (*MyReplicationSlot).data.confirmed_flush;
    } else {
        minlsn = (*MyReplicationSlot).data.restart_lsn;
    }

    if moveto < minlsn {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "cannot advance replication slot to %X/%08X, minimum is %X/%08X",
                /* LSN_FORMAT_ARGS(moveto) */
                (moveto >> 32) as uint32,
                moveto as uint32,
                /* LSN_FORMAT_ARGS(minlsn) */
                (minlsn >> 32) as uint32,
                minlsn as uint32
            )
        );
    }

    /* Do the actual slot update, depending on the slot type */
    if OidIsValid((*MyReplicationSlot).data.database) {
        endlsn = pg_logical_replication_slot_advance(moveto);
    } else {
        endlsn = pg_physical_replication_slot_advance(moveto);
    }

    values[0] = NameGetDatum(&raw const (*MyReplicationSlot).data.name);
    nulls[0] = false;

    /*
     * Recompute the minimum LSN and xmin across all slots to adjust with the
     * advancing potentially done.
     */
    ReplicationSlotsComputeRequiredXmin(false);
    ReplicationSlotsComputeRequiredLSN();

    ReplicationSlotRelease();

    /* Return the reached position. */
    values[1] = LSNGetDatum(endlsn);
    nulls[1] = false;

    tuple = heap_form_tuple(tupdesc, values.as_ptr(), nulls.as_ptr());
    result = HeapTupleGetDatum(tuple);

    result
}

/*
 * Helper function of copying a replication slot.
 */
unsafe fn copy_replication_slot(fcinfo: FunctionCallInfo, logical_slot: bool) -> Datum {
    pg_func!(copy_replication_slot);
    let src_name: Name = PG_GETARG_NAME(fcinfo, 0);
    let dst_name: Name = PG_GETARG_NAME(fcinfo, 1);
    let mut src: *mut ReplicationSlot = null_mut();
    /* uninitialized in the C; set under the spinlock before any read */
    let mut first_slot_contents: ReplicationSlot = zeroed();
    #[allow(unused_assignments)]
    let mut second_slot_contents: ReplicationSlot = zeroed();
    let src_restart_lsn: XLogRecPtr;
    let src_islogical: bool;
    let mut temporary: bool;
    let mut plugin: *mut c_char;
    /* uninitialized in the C; set below */
    let mut values: [Datum; 2] = [0; 2];
    let mut nulls: [bool; 2] = [false; 2];
    let result: Datum;
    let mut tupdesc: TupleDesc = null_mut();
    let tuple: HeapTuple;

    if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
        elog!(ERROR, "return type must be a row type");
    }

    CheckSlotPermissions();

    if logical_slot {
        CheckLogicalDecodingRequirements(false);
    } else {
        CheckSlotRequirements(false);
    }

    LWLockAcquire(ReplicationSlotControlLock(), LW_SHARED);

    /*
     * We need to prevent the source slot's reserved WAL from being removed,
     * but we don't want to lock that slot for very long, and it can advance
     * in the meantime.  So obtain the source slot's data, and create a new
     * slot using its restart_lsn.  Afterwards we lock the source slot again
     * and verify that the data we copied (name, type) has not changed
     * incompatibly.  No inconvenient WAL removal can occur once the new slot
     * is created -- but since WAL removal could have occurred before we
     * managed to create the new slot, we advance the new slot's restart_lsn
     * to the source slot's updated restart_lsn the second time we lock it.
     */
    {
        let mut i: c_int = 0;
        /* (the sum of two GUCs, each at most MAX_BACKENDS) */
        while i < max_replication_slots.wrapping_add(max_repack_replication_slots) {
            let s: *mut ReplicationSlot = replication_slot_at(i);

            if (*s).in_use && strcmp(NameStr(&raw const (*s).data.name), NameStr(src_name)) == 0 {
                /* Copy the slot contents while holding spinlock */
                SpinLockAcquire(&raw mut (*s).mutex);
                first_slot_contents = *s;
                SpinLockRelease(&raw mut (*s).mutex);
                src = s;
                break;
            }
            i += 1;
        }
    }

    LWLockRelease(ReplicationSlotControlLock());

    if src.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("replication slot \"%s\" does not exist", NameStr(src_name))
        );
    }

    src_islogical = SlotIsLogical(&raw const first_slot_contents);
    src_restart_lsn = first_slot_contents.data.restart_lsn;
    temporary = first_slot_contents.data.persistency == RS_TEMPORARY;
    plugin = if logical_slot {
        NameStr(&raw const first_slot_contents.data.plugin)
    } else {
        null_mut()
    };

    /* Check type of replication slot */
    if src_islogical != logical_slot {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            if src_islogical {
                errmsg!(
                    "cannot copy physical replication slot \"%s\" as a logical replication slot",
                    NameStr(src_name)
                )
            } else {
                errmsg!(
                    "cannot copy logical replication slot \"%s\" as a physical replication slot",
                    NameStr(src_name)
                )
            }
        );
    }

    /* Copying non-reserved slot doesn't make sense */
    if !XLogRecPtrIsValid(src_restart_lsn) {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("cannot copy a replication slot that doesn't reserve WAL")
        );
    }

    /* Cannot copy an invalidated replication slot */
    if first_slot_contents.data.invalidated != RS_INVAL_NONE {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "cannot copy invalidated replication slot \"%s\"",
                NameStr(src_name)
            )
        );
    }

    /* Overwrite params from optional arguments */
    /* (the short nargs is promoted to int) */
    if PG_NARGS(fcinfo) as c_int >= 3 {
        temporary = PG_GETARG_BOOL(fcinfo, 2);
    }
    if PG_NARGS(fcinfo) as c_int >= 4 {
        Assert!(logical_slot);
        plugin = NameStr(PG_GETARG_NAME(fcinfo, 3));
    }

    /* Create new slot and acquire it */
    if logical_slot {
        /*
         * We must not try to read WAL, since we haven't reserved it yet --
         * hence pass find_startpoint false.  confirmed_flush will be set
         * below, by copying from the source slot.
         *
         * We don't copy the failover option to prevent potential issues with
         * slot synchronization. For instance, if a slot was synchronized to
         * the standby, then dropped on the primary, and immediately recreated
         * by copying from another existing slot with much earlier restart_lsn
         * and confirmed_flush_lsn, the slot synchronization would only
         * observe the LSN of the same slot moving backward. As slot
         * synchronization does not copy the restart_lsn and
         * confirmed_flush_lsn backward (see update_local_synced_slot() for
         * details), if a failover happens before the primary's slot catches
         * up, logical replication cannot continue using the synchronized slot
         * on the promoted standby because the slot retains the restart_lsn
         * and confirmed_flush_lsn that are much later than expected.
         */
        create_logical_replication_slot(
            NameStr(dst_name),
            plugin,
            temporary,
            false,
            false,
            src_restart_lsn,
            false,
        );
    } else {
        create_physical_replication_slot(NameStr(dst_name), true, temporary, src_restart_lsn);
    }

    /*
     * Update the destination slot to current values of the source slot;
     * recheck that the source slot is still the one we saw previously.
     */
    {
        let copy_effective_xmin: TransactionId;
        let copy_effective_catalog_xmin: TransactionId;
        let copy_xmin: TransactionId;
        let copy_catalog_xmin: TransactionId;
        let copy_restart_lsn: XLogRecPtr;
        let copy_confirmed_flush: XLogRecPtr;
        let copy_islogical: bool;
        let copy_name: *mut c_char;

        /* Copy data of source slot again */
        SpinLockAcquire(&raw mut (*src).mutex);
        second_slot_contents = *src;
        SpinLockRelease(&raw mut (*src).mutex);

        copy_effective_xmin = second_slot_contents.effective_xmin;
        copy_effective_catalog_xmin = second_slot_contents.effective_catalog_xmin;

        copy_xmin = second_slot_contents.data.xmin;
        copy_catalog_xmin = second_slot_contents.data.catalog_xmin;
        copy_restart_lsn = second_slot_contents.data.restart_lsn;
        copy_confirmed_flush = second_slot_contents.data.confirmed_flush;

        /* for existence check */
        copy_name = NameStr(&raw const second_slot_contents.data.name);
        copy_islogical = SlotIsLogical(&raw const second_slot_contents);

        /*
         * Check if the source slot still exists and is valid. We regard it as
         * invalid if the type of replication slot or name has been changed,
         * or the restart_lsn either is invalid or has gone backward. (The
         * restart_lsn could go backwards if the source slot is dropped and
         * copied from an older slot during installation.)
         *
         * Since erroring out will release and drop the destination slot we
         * don't need to release it here.
         */
        if copy_restart_lsn < src_restart_lsn
            || src_islogical != copy_islogical
            || strcmp(copy_name, NameStr(src_name)) != 0
        {
            ereport!(
                ERROR,
                errmsg!("could not copy replication slot \"%s\"", NameStr(src_name)),
                errdetail!(
                    "The source replication slot was modified incompatibly during the copy operation."
                )
            );
        }

        /* The source slot must have a consistent snapshot */
        if src_islogical && !XLogRecPtrIsValid(copy_confirmed_flush) {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "cannot copy unfinished logical replication slot \"%s\"",
                    NameStr(src_name)
                ),
                errhint!("Retry when the source replication slot's confirmed_flush_lsn is valid.")
            );
        }

        /*
         * Copying an invalid slot doesn't make sense. Note that the source
         * slot can become invalid after we create the new slot and copy the
         * data of source slot. This is possible because the operations in
         * InvalidateObsoleteReplicationSlots() are not serialized with this
         * function. Even though we can't detect such a case here, the copied
         * slot will become invalid in the next checkpoint cycle.
         */
        if second_slot_contents.data.invalidated != RS_INVAL_NONE {
            ereport!(
                ERROR,
                errmsg!("cannot copy replication slot \"%s\"", NameStr(src_name)),
                errdetail!(
                    "The source replication slot was invalidated during the copy operation."
                )
            );
        }

        /* Install copied values again */
        SpinLockAcquire(&raw mut (*MyReplicationSlot).mutex);
        (*MyReplicationSlot).effective_xmin = copy_effective_xmin;
        (*MyReplicationSlot).effective_catalog_xmin = copy_effective_catalog_xmin;

        (*MyReplicationSlot).data.xmin = copy_xmin;
        (*MyReplicationSlot).data.catalog_xmin = copy_catalog_xmin;
        (*MyReplicationSlot).data.restart_lsn = copy_restart_lsn;
        (*MyReplicationSlot).data.confirmed_flush = copy_confirmed_flush;
        SpinLockRelease(&raw mut (*MyReplicationSlot).mutex);

        ReplicationSlotMarkDirty();
        ReplicationSlotsComputeRequiredXmin(false);
        ReplicationSlotsComputeRequiredLSN();
        ReplicationSlotSave();

        /* #ifdef USE_ASSERT_CHECKING */
        if ASSERT_CHECKING {
            /* Check that the restart_lsn is available */
            {
                let mut segno: XLogSegNo = 0; /* uninitialized in the C; XLByteToSeg sets it */

                XLByteToSeg(copy_restart_lsn, &raw mut segno, wal_segment_size);
                Assert!(XLogGetLastRemovedSegno() < segno);
            }
        }
        /* #endif */
    }

    /* target slot fully created, mark as persistent if needed */
    if logical_slot && !temporary {
        ReplicationSlotPersist();
    }

    /* All done.  Set up the return values */
    values[0] = NameGetDatum(dst_name);
    nulls[0] = false;
    if XLogRecPtrIsValid((*MyReplicationSlot).data.confirmed_flush) {
        values[1] = LSNGetDatum((*MyReplicationSlot).data.confirmed_flush);
        nulls[1] = false;
    } else {
        nulls[1] = true;
    }

    tuple = heap_form_tuple(tupdesc, values.as_ptr(), nulls.as_ptr());
    result = HeapTupleGetDatum(tuple);

    ReplicationSlotRelease();

    result
}

/* The wrappers below are all to appease opr_sanity */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_copy_logical_replication_slot_a(fcinfo: FunctionCallInfo) -> Datum {
    copy_replication_slot(fcinfo, true)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_copy_logical_replication_slot_b(fcinfo: FunctionCallInfo) -> Datum {
    copy_replication_slot(fcinfo, true)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_copy_logical_replication_slot_c(fcinfo: FunctionCallInfo) -> Datum {
    copy_replication_slot(fcinfo, true)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_copy_physical_replication_slot_a(fcinfo: FunctionCallInfo) -> Datum {
    copy_replication_slot(fcinfo, false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_copy_physical_replication_slot_b(fcinfo: FunctionCallInfo) -> Datum {
    copy_replication_slot(fcinfo, false)
}

/*
 * Synchronize failover enabled replication slots to a standby server
 * from the primary server.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* fcinfo is unused, as in the C */
pub unsafe extern "C" fn pg_sync_replication_slots(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_sync_replication_slots);
    let wrconn: *mut WalReceiverConn;
    let mut err: *mut c_char = null_mut(); /* uninitialized in the C; walrcv_connect sets it */
    let mut app_name = core::mem::MaybeUninit::<StringInfoData>::uninit();
    let app_name_p: StringInfo = app_name.as_mut_ptr();

    CheckSlotPermissions();

    if !RecoveryInProgress() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("replication slots can only be synchronized to a standby server")
        );
    }

    ValidateSlotSyncParams(ERROR as c_int);

    /* Load the libpq-specific functions */
    load_file(c"libpqwalreceiver".as_ptr(), false);

    let _ = CheckAndGetDbnameFromConninfo();

    initStringInfo(app_name_p);
    if *cluster_name != 0 {
        appendStringInfo!(app_name_p, "%s_slotsync", cluster_name);
    } else {
        appendStringInfoString(app_name_p, c"slotsync".as_ptr());
    }

    /* Connect to the primary server. */
    wrconn = walrcv_connect(
        PrimaryConnInfo,
        false,
        false,
        false,
        (*app_name_p).data,
        &raw mut err,
    );

    if wrconn.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONNECTION_FAILURE),
            errmsg!(
                "synchronization worker \"%s\" could not connect to the primary server: %s",
                (*app_name_p).data,
                err
            )
        );
    }

    pfree((*app_name_p).data.cast());

    SyncReplicationSlots(wrconn);

    walrcv_disconnect(wrconn);

    /* PG_RETURN_VOID() */
    0 as Datum
}
