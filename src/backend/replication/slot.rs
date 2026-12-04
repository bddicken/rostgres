/*-------------------------------------------------------------------------
 *
 * slot.rs
 *	   Replication slot management.
 *
 *
 * Copyright (c) 2012-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/replication/slot.rs
 *
 * Ported from slot.c.
 *
 * NOTES
 *
 * Replication slots are used to keep state about replication streams
 * originating from this cluster.  Their primary purpose is to prevent the
 * premature removal of WAL or of old tuple versions in a manner that would
 * interfere with replication; they are also useful for monitoring purposes.
 * Slots need to be permanent (to allow restarts), crash-safe, and allocatable
 * on standbys (to support cascading setups).  The requirement that slots be
 * usable on standbys precludes storing them in the system catalogs.
 *
 * Each replication slot gets its own directory inside the directory
 * $PGDATA / PG_REPLSLOT_DIR.  Inside that directory the state file will
 * contain the slot's own data.  Additional data can be stored alongside that
 * file if required.  While the server is running, the state data is also
 * cached in memory for efficiency.
 *
 * ReplicationSlotAllocationLock must be taken in exclusive mode to allocate
 * or free a slot. ReplicationSlotControlLock must be taken in shared mode
 * to iterate over the slots, and in exclusive mode to change the in_use flag
 * of a slot.  The remaining data in each slot is protected by its mutex.
 *
 * Port notes.
 *
 * The C's `&ReplicationSlotCtl->replication_slots[i]` indexes past the
 * one-element array the header declares; the port computes the same address
 * from the array's first element (replication_slot() below).
 *
 * Wherever the C copies a ReplicationSlotPersistentData with memcpy() (the
 * state file image and its restore), the port calls memcpy() too, so that
 * the struct's padding bytes travel as the C's do; a Rust struct assignment
 * need not copy them.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{offset_of, size_of, zeroed};
use core::ptr::{null_mut, read_volatile, write_volatile};

use pg_sys::libc::{ENOENT, ENOSPC, S_ISDIR, errno, memcpy, memset, strcmp, strcpy, strlen};
use pg_sys::*;

pg_check_decl!(ReplicationSlotInitialize());
pg_check_decl!(ReplicationSlotValidateName(_, _, _));
pg_check_decl!(ReplicationSlotValidateNameInternal(_, _, _, _, _));
pg_check_decl!(ReplicationSlotCreate(_, _, _, _, _, _, _));
pg_check_decl!(SearchNamedReplicationSlot(_, _));
pg_check_decl!(ReplicationSlotIndex(_));
pg_check_decl!(ReplicationSlotName(_, _));
pg_check_decl!(ReplicationSlotAcquire(_, _, _));
pg_check_decl!(ReplicationSlotRelease());
pg_check_decl!(ReplicationSlotCleanup(_));
pg_check_decl!(ReplicationSlotDrop(_, _));
pg_check_decl!(ReplicationSlotAlter(_, _, _));
pg_check_decl!(ReplicationSlotDropAcquired(_));
pg_check_decl!(ReplicationSlotSave());
pg_check_decl!(ReplicationSlotMarkDirty());
pg_check_decl!(ReplicationSlotPersist());
pg_check_decl!(ReplicationSlotsComputeRequiredXmin(_));
pg_check_decl!(ReplicationSlotsComputeRequiredLSN());
pg_check_decl!(ReplicationSlotsComputeLogicalRestartLSN());
pg_check_decl!(ReplicationSlotsCountDBSlots(_, _, _));
pg_check_decl!(ReplicationSlotsDropDBSlots(_));
pg_check_decl!(CheckLogicalSlotExists());
pg_check_decl!(CheckSlotRequirements(_));
pg_check_decl!(CheckSlotPermissions());
pg_check_decl!(ReplicationSlotReserveWal());
pg_check_decl!(InvalidateObsoleteReplicationSlots(_, _, _, _));
pg_check_decl!(CheckPointReplicationSlots(_));
pg_check_decl!(StartupReplicationSlots());
pg_check_decl!(GetSlotInvalidationCause(_));
pg_check_decl!(GetSlotInvalidationCauseName(_));
pg_check_decl!(check_synchronized_standby_slots(_, _, _));
pg_check_decl!(assign_synchronized_standby_slots(_, _));
pg_check_decl!(SlotExistsInSyncStandbySlots(_));
pg_check_decl!(StandbySlotsHaveCaughtup(_, _));
pg_check_decl!(WaitForStandbyConfirmation(_));

/*
 * Replication slot on-disk data structure.
 */
#[repr(C)]
struct ReplicationSlotOnDisk {
    /* first part of this struct needs to be version independent */

    /* data not covered by checksum */
    magic: uint32,
    checksum: pg_crc32c,

    /* data covered by checksum */
    version: uint32,
    length: uint32,

    /*
     * The actual data in the slot that follows can differ based on the above
     * 'version'.
     */
    slotdata: ReplicationSlotPersistentData,
}

/*
 * The C's layout (64-bit), from a program compiled against 19.0's headers:
 * 200 bytes, aligned to 8; slotdata's padding bytes are at 108..112 and
 * 195..200 of the file image.
 */
const _: () = assert!(
    size_of::<ReplicationSlotOnDisk>() == 200
        && align_of::<ReplicationSlotOnDisk>() == 8
        && offset_of!(ReplicationSlotOnDisk, magic) == 0
        && offset_of!(ReplicationSlotOnDisk, checksum) == 4
        && offset_of!(ReplicationSlotOnDisk, version) == 8
        && offset_of!(ReplicationSlotOnDisk, length) == 12
        && offset_of!(ReplicationSlotOnDisk, slotdata) == 16
        && size_of::<ReplicationSlotPersistentData>() == 184
);

/*
 * Struct for the configuration of synchronized_standby_slots.
 *
 * Note: this must be a flat representation that can be held in a single chunk
 * of guc_malloc'd memory, so that it can be stored as the "extra" data for the
 * synchronized_standby_slots GUC.
 */
#[repr(C)]
struct SyncStandbySlotsConfigData {
    /* Number of slot names in the slot_names[] */
    nslotnames: c_int,

    /*
     * slot_names contains 'nslotnames' consecutive null-terminated C strings.
     */
    slot_names: [c_char; 0],
}

/* the C's layout, as above */
const _: () = assert!(
    size_of::<SyncStandbySlotsConfigData>() == 4
        && align_of::<SyncStandbySlotsConfigData>() == 4
        && offset_of!(SyncStandbySlotsConfigData, slot_names) == 4
);

/*
 * Lookup table for slot invalidation causes.
 */
#[repr(C)]
struct SlotInvalidationCauseMap {
    cause: ReplicationSlotInvalidationCause,
    cause_name: *const c_char,
}

/* the C's layout, as above */
const _: () = assert!(
    size_of::<SlotInvalidationCauseMap>() == 16
        && offset_of!(SlotInvalidationCauseMap, cause) == 0
        && offset_of!(SlotInvalidationCauseMap, cause_name) == 8
);

/* the table is read-only; its pointers are to string literals */
unsafe impl Sync for SlotInvalidationCauseMap {}

static SlotInvalidationCauses: [SlotInvalidationCauseMap; 5] = [
    SlotInvalidationCauseMap {
        cause: RS_INVAL_NONE,
        cause_name: c"none".as_ptr(),
    },
    SlotInvalidationCauseMap {
        cause: RS_INVAL_WAL_REMOVED,
        cause_name: c"wal_removed".as_ptr(),
    },
    SlotInvalidationCauseMap {
        cause: RS_INVAL_HORIZON,
        cause_name: c"rows_removed".as_ptr(),
    },
    SlotInvalidationCauseMap {
        cause: RS_INVAL_WAL_LEVEL,
        cause_name: c"wal_level_insufficient".as_ptr(),
    },
    SlotInvalidationCauseMap {
        cause: RS_INVAL_IDLE_TIMEOUT,
        cause_name: c"idle_timeout".as_ptr(),
    },
];

/*
 * Ensure that the lookup table is up-to-date with the enums defined in
 * ReplicationSlotInvalidationCause.
 */
const _: () = assert!(
    SlotInvalidationCauses.len() == (RS_INVAL_MAX_CAUSES + 1) as usize,
    "array length mismatch"
);

/* size of version independent data */
/* #define ReplicationSlotOnDiskConstantSize offsetof(ReplicationSlotOnDisk, slotdata) */
const ReplicationSlotOnDiskConstantSize: usize = offset_of!(ReplicationSlotOnDisk, slotdata);
/* size of the part of the slot not covered by the checksum */
/* #define ReplicationSlotOnDiskNotChecksummedSize offsetof(ReplicationSlotOnDisk, version) */
const ReplicationSlotOnDiskNotChecksummedSize: usize = offset_of!(ReplicationSlotOnDisk, version);
/* size of the part covered by the checksum */
/*
 * #define ReplicationSlotOnDiskChecksummedSize \
 *     sizeof(ReplicationSlotOnDisk) - ReplicationSlotOnDiskNotChecksummedSize
 */
const ReplicationSlotOnDiskChecksummedSize: usize =
    size_of::<ReplicationSlotOnDisk>() - ReplicationSlotOnDiskNotChecksummedSize;
/* size of the slot data that is version dependent */
/*
 * #define ReplicationSlotOnDiskV2Size \
 *     sizeof(ReplicationSlotOnDisk) - ReplicationSlotOnDiskConstantSize
 */
const ReplicationSlotOnDiskV2Size: usize =
    size_of::<ReplicationSlotOnDisk>() - ReplicationSlotOnDiskConstantSize;

const SLOT_MAGIC: c_int = 0x1051CA1; /* format identifier */
const SLOT_VERSION: c_int = 5; /* version for new files */

/* sizeof(PG_REPLSLOT_DIR), the literal with its terminating NUL */
const SIZEOF_PG_REPLSLOT_DIR: usize = PG_REPLSLOT_DIR.to_bytes_with_nul().len();
const _: () = assert!(SIZEOF_PG_REPLSLOT_DIR == 12);

/* Control array for replication slot management */
#[unsafe(no_mangle)]
pub static mut ReplicationSlotCtl: *mut ReplicationSlotCtlData = null_mut();

/*
 * static void ReplicationSlotsShmemRequest(void *arg);
 * static void ReplicationSlotsShmemInit(void *arg);
 */

#[unsafe(no_mangle)]
pub static ReplicationSlotsShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(ReplicationSlotsShmemRequest),
    init_fn: Some(ReplicationSlotsShmemInit),
    attach_fn: None,
    opaque_arg: null_mut(),
};

/* My backend's replication slot in the shared memory array */
#[unsafe(no_mangle)]
pub static mut MyReplicationSlot: *mut ReplicationSlot = null_mut();

/* GUC variables */
/* the maximum number of replication slots */
#[unsafe(no_mangle)]
pub static mut max_replication_slots: c_int = 10;
/* the maximum number of slots for REPACK */
#[unsafe(no_mangle)]
pub static mut max_repack_replication_slots: c_int = 5;

/*
 * Invalidate replication slots that have remained idle longer than this
 * duration; '0' disables it.
 */
#[unsafe(no_mangle)]
pub static mut idle_replication_slot_timeout_secs: c_int = 0;

/*
 * This GUC lists streaming replication standby server slot names that
 * logical WAL sender processes will wait for.
 */
#[unsafe(no_mangle)]
pub static mut synchronized_standby_slots: *mut c_char = null_mut();

/* the exported variables have the types replication/slot.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut *mut ReplicationSlotCtlData; 2] = [
            &raw mut pg_sys::ReplicationSlotCtl,
            &raw mut ReplicationSlotCtl,
        ];
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::ReplicationSlotsShmemCallbacks,
            &raw const ReplicationSlotsShmemCallbacks,
        ];
        let _: [*mut *mut ReplicationSlot; 2] = [
            &raw mut pg_sys::MyReplicationSlot,
            &raw mut MyReplicationSlot,
        ];
        let _: [*mut c_int; 6] = [
            &raw mut pg_sys::max_replication_slots,
            &raw mut max_replication_slots,
            &raw mut pg_sys::max_repack_replication_slots,
            &raw mut max_repack_replication_slots,
            &raw mut pg_sys::idle_replication_slot_timeout_secs,
            &raw mut idle_replication_slot_timeout_secs,
        ];
        let _: [*mut *mut c_char; 2] = [
            &raw mut pg_sys::synchronized_standby_slots,
            &raw mut synchronized_standby_slots,
        ];
    }
};

/* This is the parsed and cached configuration for synchronized_standby_slots */
static mut synchronized_standby_slots_config: *mut SyncStandbySlotsConfigData = null_mut();

/*
 * Oldest LSN that has been confirmed to be flushed to the standbys
 * corresponding to the physical slots specified in the synchronized_standby_slots GUC.
 */
static mut ss_oldest_flush_lsn: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;

/*
 * static void ReplicationSlotShmemExit(int code, Datum arg);
 * static bool IsSlotForConflictCheck(const char *name);
 * static void ReplicationSlotDropPtr(ReplicationSlot *slot);
 */

/* internal persistency functions */
/*
 * static void RestoreSlotFromDisk(const char *name);
 * static void CreateSlotOnDisk(ReplicationSlot *slot);
 * static void SaveSlotToPath(ReplicationSlot *slot, const char *dir, int elevel);
 */

/// `&ReplicationSlotCtl->replication_slots[i]`
#[inline(always)]
unsafe fn replication_slot(i: c_int) -> *mut ReplicationSlot {
    (&raw mut (*ReplicationSlotCtl).replication_slots)
        .cast::<ReplicationSlot>()
        .offset(i as isize)
}

/*
 * Register shared memory space needed for replication slots.
 */
#[allow(unused_variables)]
unsafe extern "C" fn ReplicationSlotsShmemRequest(arg: *mut c_void) {
    let mut size: Size;

    if max_replication_slots + max_repack_replication_slots == 0 {
        return;
    }

    size = offset_of!(ReplicationSlotCtlData, replication_slots);
    /* (the int sum is converted to the Size parameter) */
    size = add_size(
        size,
        mul_size(
            (max_replication_slots + max_repack_replication_slots) as Size,
            size_of::<ReplicationSlot>(),
        ),
    );
    /* (the Size is converted to the ssize_t field) */
    ShmemRequestStruct!(
        name: c"ReplicationSlot Ctl".as_ptr(),
        size: size as isize,
        ptr: (&raw mut ReplicationSlotCtl).cast::<*mut c_void>(),
    );
}

/*
 * Initialize shared memory for replication slots.
 */
#[allow(unused_variables)]
unsafe extern "C" fn ReplicationSlotsShmemInit(arg: *mut c_void) {
    let mut i: c_int = 0;
    while i < max_replication_slots + max_repack_replication_slots {
        let slot: *mut ReplicationSlot = replication_slot(i);

        /* everything else is zeroed by the memset above */
        (*slot).active_proc = INVALID_PROC_NUMBER;
        SpinLockInit(&raw mut (*slot).mutex);
        LWLockInitialize(
            &raw mut (*slot).io_in_progress_lock,
            LWTRANCHE_REPLICATION_SLOT_IO as c_int,
        );
        ConditionVariableInit(&raw mut (*slot).active_cv);
        i += 1;
    }
}

/*
 * Register the callback for replication slot cleanup and releasing.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReplicationSlotInitialize() {
    before_shmem_exit(Some(ReplicationSlotShmemExit), 0 as Datum);
}

/*
 * Release and cleanup replication slots.
 */
#[allow(unused_variables)]
unsafe extern "C" fn ReplicationSlotShmemExit(code: c_int, arg: Datum) {
    /* Make sure active replication slots are released */
    if !MyReplicationSlot.is_null() {
        ReplicationSlotRelease();
    }

    /* Also cleanup all the temporary slots. */
    ReplicationSlotCleanup(false);
}

/*
 * Check whether the passed slot name is valid and report errors at elevel.
 *
 * See comments for ReplicationSlotValidateNameInternal().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReplicationSlotValidateName(
    name: *const c_char,
    allow_reserved_name: bool,
    elevel: c_int,
) -> bool {
    pg_func!(ReplicationSlotValidateName);
    let mut err_code: c_int = 0; /* uninitialized in the C */
    let mut err_msg: *mut c_char = null_mut();
    let mut err_hint: *mut c_char = null_mut();

    if !ReplicationSlotValidateNameInternal(
        name,
        allow_reserved_name,
        &raw mut err_code,
        &raw mut err_msg,
        &raw mut err_hint,
    ) {
        /*
         * Use errmsg_internal() and errhint_internal() instead of errmsg()
         * and errhint(), since the messages from
         * ReplicationSlotValidateNameInternal() are already translated. This
         * avoids double translation.
         */
        ereport!(
            elevel,
            errcode(err_code),
            errmsg_internal!("%s", err_msg),
            if !err_hint.is_null() {
                errhint_internal!("%s", err_hint)
            } else {
                0
            }
        );

        pfree(err_msg.cast::<c_void>());
        if !err_hint.is_null() {
            pfree(err_hint.cast::<c_void>());
        }
        return false;
    }

    true
}

/*
 * Check whether the passed slot name is valid.
 *
 * An error will be reported for a reserved replication slot name if
 * allow_reserved_name is set to false.
 *
 * Slot names may consist out of [a-z0-9_]{1,NAMEDATALEN-1} which should allow
 * the name to be used as a directory name on every supported OS.
 *
 * Returns true if the slot name is valid. Otherwise, returns false and stores
 * the error code, error message, and optional hint in err_code, err_msg, and
 * err_hint, respectively. The caller is responsible for freeing err_msg and
 * err_hint, which are palloc'd.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReplicationSlotValidateNameInternal(
    name: *const c_char,
    allow_reserved_name: bool,
    err_code: *mut c_int,
    err_msg: *mut *mut c_char,
    err_hint: *mut *mut c_char,
) -> bool {
    let mut cp: *const c_char;

    if strlen(name) == 0 {
        *err_code = ERRCODE_INVALID_NAME;
        *err_msg = psprintf!(_("replication slot name \"%s\" is too short"), name);
        *err_hint = null_mut();
        return false;
    }

    /* (the int NAMEDATALEN is converted to size_t for the comparison) */
    if strlen(name) >= NAMEDATALEN as usize {
        *err_code = ERRCODE_NAME_TOO_LONG;
        *err_msg = psprintf!(_("replication slot name \"%s\" is too long"), name);
        *err_hint = null_mut();
        return false;
    }

    cp = name;
    while *cp != 0 {
        if !((*cp >= b'a' as c_char && *cp <= b'z' as c_char)
            || (*cp >= b'0' as c_char && *cp <= b'9' as c_char)
            || (*cp == b'_' as c_char))
        {
            *err_code = ERRCODE_INVALID_NAME;
            *err_msg = psprintf!(
                _("replication slot name \"%s\" contains invalid character"),
                name
            );
            *err_hint = psprintf!(_(
                "Replication slot names may only contain lower case letters, numbers, and the underscore character."
            ));
            return false;
        }
        cp = cp.add(1);
    }

    if !allow_reserved_name && IsSlotForConflictCheck(name) {
        *err_code = ERRCODE_RESERVED_NAME;
        *err_msg = psprintf!(_("replication slot name \"%s\" is reserved"), name);
        *err_hint = psprintf!(
            _("The name \"%s\" is reserved for the conflict detection slot."),
            CONFLICT_DETECTION_SLOT.as_ptr()
        );
        return false;
    }

    true
}

/*
 * Return true if the replication slot name is "pg_conflict_detection".
 */
unsafe fn IsSlotForConflictCheck(name: *const c_char) -> bool {
    strcmp(name, CONFLICT_DETECTION_SLOT.as_ptr()) == 0
}

/*
 * Create a new replication slot and mark it as used by this backend.
 *
 * name: Name of the slot
 * db_specific: logical decoding is db specific; if the slot is going to
 *	   be used for that pass true, otherwise false.
 * two_phase: If enabled, allows decoding of prepared transactions.
 * repack: If true, use a slot from the pool for REPACK.
 * failover: If enabled, allows the slot to be synced to standbys so
 *     that logical replication can be resumed after failover.
 * synced: True if the slot is synchronized from the primary server.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReplicationSlotCreate(
    name: *const c_char,
    db_specific: bool,
    persistency: ReplicationSlotPersistency,
    two_phase: bool,
    repack: bool,
    failover: bool,
    synced: bool,
) {
    pg_func!(ReplicationSlotCreate);
    let mut slot: *mut ReplicationSlot = null_mut();
    let startpoint: c_int;
    let endpoint: c_int;

    Assert!(MyReplicationSlot.is_null());

    /*
     * The logical launcher or pg_upgrade may create or migrate an internal
     * slot, so using a reserved name is allowed in these cases.
     */
    ReplicationSlotValidateName(name, IsBinaryUpgrade || IsLogicalLauncher(), ERROR);

    if failover {
        /*
         * Do not allow users to create the failover enabled slots on the
         * standby as we do not support sync to the cascading standby.
         *
         * However, failover enabled slots can be created during slot
         * synchronization because we need to retain the same values as the
         * remote slot.
         */
        if RecoveryInProgress() && !IsSyncingReplicationSlots() {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("cannot enable failover for a replication slot created on the standby")
            );
        }

        /*
         * Do not allow users to create failover enabled temporary slots,
         * because temporary slots will not be synced to the standby.
         *
         * However, failover enabled temporary slots can be created during
         * slot synchronization. See the comments atop slotsync.c for details.
         */
        if persistency == RS_TEMPORARY && !IsSyncingReplicationSlots() {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("cannot enable failover for a temporary replication slot")
            );
        }
    }

    INJECTION_POINT(c"replication-slot-create-begin".as_ptr(), null_mut());

    /*
     * If some other backend ran this code concurrently with us, we'd likely
     * both allocate the same slot, and that would be bad.  We'd also be at
     * risk of missing a name collision.  Also, we don't want to try to create
     * a new slot while somebody's busy cleaning up an old one, because we
     * might both be monkeying with the same directory.
     */
    LWLockAcquire(ReplicationSlotAllocationLock(), LW_EXCLUSIVE);

    /*
     * Check for name collision (across the whole array), and identify an
     * allocatable slot (in the array slice specific to our current use case:
     * either general, or REPACK only).  We need to hold
     * ReplicationSlotControlLock in shared mode for this, so that nobody else
     * can change the in_use flags while we're looking at them.
     */
    LWLockAcquire(ReplicationSlotControlLock(), LW_SHARED);
    startpoint = if !repack { 0 } else { max_replication_slots };
    endpoint = max_replication_slots
        + (if repack {
            max_repack_replication_slots
        } else {
            0
        });
    let mut i: c_int = 0;
    while i < max_replication_slots + max_repack_replication_slots {
        let s: *mut ReplicationSlot = replication_slot(i);

        if (*s).in_use && strcmp(name, NameStr(&raw const (*s).data.name)) == 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!("replication slot \"%s\" already exists", name)
            );
        }

        if i >= startpoint && i < endpoint && !(*s).in_use && slot.is_null() {
            slot = s;
        }
        i += 1;
    }
    LWLockRelease(ReplicationSlotControlLock());

    /* If all slots are in use, we're out of luck. */
    if slot.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONFIGURATION_LIMIT_EXCEEDED),
            errmsg!("all replication slots are in use"),
            errhint!(
                "Free one or increase \"%s\".",
                if repack {
                    c"max_repack_replication_slots".as_ptr()
                } else {
                    c"max_replication_slots".as_ptr()
                }
            )
        );
    }

    /*
     * Since this slot is not in use, nobody should be looking at any part of
     * it other than the in_use field unless they're trying to allocate it.
     * And since we hold ReplicationSlotAllocationLock, nobody except us can
     * be doing that.  So it's safe to initialize the slot.
     */
    Assert!(!(*slot).in_use);
    Assert!((*slot).active_proc == INVALID_PROC_NUMBER);

    /* first initialize persistent data */
    memset(
        (&raw mut (*slot).data).cast::<c_void>(),
        0,
        size_of::<ReplicationSlotPersistentData>(),
    );
    namestrcpy(&raw mut (*slot).data.name, name);
    (*slot).data.database = if db_specific {
        MyDatabaseId
    } else {
        InvalidOid
    };
    (*slot).data.persistency = persistency;
    (*slot).data.two_phase = two_phase;
    (*slot).data.two_phase_at = InvalidXLogRecPtr as XLogRecPtr;
    (*slot).data.failover = failover;
    (*slot).data.synced = synced;

    /* and then data only present in shared memory */
    (*slot).just_dirtied = false;
    (*slot).dirty = false;
    (*slot).effective_xmin = InvalidTransactionId;
    (*slot).effective_catalog_xmin = InvalidTransactionId;
    (*slot).candidate_catalog_xmin = InvalidTransactionId;
    (*slot).candidate_xmin_lsn = InvalidXLogRecPtr as XLogRecPtr;
    (*slot).candidate_restart_valid = InvalidXLogRecPtr as XLogRecPtr;
    (*slot).candidate_restart_lsn = InvalidXLogRecPtr as XLogRecPtr;
    (*slot).last_saved_confirmed_flush = InvalidXLogRecPtr as XLogRecPtr;
    (*slot).last_saved_restart_lsn = InvalidXLogRecPtr as XLogRecPtr;
    (*slot).inactive_since = 0;
    (*slot).slotsync_skip_reason = SS_SKIP_NONE;

    /*
     * Create the slot on disk.  We haven't actually marked the slot allocated
     * yet, so no special cleanup is required if this errors out.
     */
    CreateSlotOnDisk(slot);

    /*
     * We need to briefly prevent any other backend from iterating over the
     * slots while we flip the in_use flag. We also need to set the active
     * flag while holding the ControlLock as otherwise a concurrent
     * ReplicationSlotAcquire() could acquire the slot as well.
     */
    LWLockAcquire(ReplicationSlotControlLock(), LW_EXCLUSIVE);

    (*slot).in_use = true;

    /* We can now mark the slot active, and that makes it our slot. */
    SpinLockAcquire(&raw mut (*slot).mutex);
    Assert!((*slot).active_proc == INVALID_PROC_NUMBER);
    (*slot).active_proc = MyProcNumber;
    SpinLockRelease(&raw mut (*slot).mutex);
    MyReplicationSlot = slot;

    LWLockRelease(ReplicationSlotControlLock());

    /*
     * Create statistics entry for the new logical slot. We don't collect any
     * stats for physical slots, so no need to create an entry for the same.
     * See ReplicationSlotDropPtr for why we need to do this before releasing
     * ReplicationSlotAllocationLock.
     */
    if SlotIsLogical(slot) {
        pgstat_create_replslot(slot);
    }

    /*
     * Now that the slot has been marked as in_use and active, it's safe to
     * let somebody else try to allocate a slot.
     */
    LWLockRelease(ReplicationSlotAllocationLock());

    /* Let everybody know we've modified this slot */
    ConditionVariableBroadcast(&raw mut (*slot).active_cv);
}

/*
 * Search for the named replication slot.
 *
 * Return the replication slot if found, otherwise NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SearchNamedReplicationSlot(
    name: *const c_char,
    need_lock: bool,
) -> *mut ReplicationSlot {
    let mut i: c_int;
    let mut slot: *mut ReplicationSlot = null_mut();

    if need_lock {
        LWLockAcquire(ReplicationSlotControlLock(), LW_SHARED);
    }

    i = 0;
    while i < max_replication_slots + max_repack_replication_slots {
        let s: *mut ReplicationSlot = replication_slot(i);

        if (*s).in_use && strcmp(name, NameStr(&raw const (*s).data.name)) == 0 {
            slot = s;
            break;
        }
        i += 1;
    }

    if need_lock {
        LWLockRelease(ReplicationSlotControlLock());
    }

    slot
}

/*
 * Return the index of the replication slot in
 * ReplicationSlotCtl->replication_slots.
 *
 * This is mainly useful to have an efficient key for storing replication slot
 * stats.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReplicationSlotIndex(slot: *mut ReplicationSlot) -> c_int {
    pg_func!(ReplicationSlotIndex);
    Assert!(
        slot >= replication_slot(0)
            && slot < replication_slot(max_replication_slots + max_repack_replication_slots)
    );

    /* (the ptrdiff_t is converted to the int result) */
    slot.offset_from(replication_slot(0)) as c_int
}

/*
 * If the slot at 'index' is unused, return false. Otherwise 'name' is set to
 * the slot's name and true is returned.
 *
 * This likely is only useful for pgstat_replslot.c during shutdown, in other
 * cases there are obvious TOCTOU issues.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReplicationSlotName(index: c_int, name: Name) -> bool {
    let slot: *mut ReplicationSlot;
    let found: bool;

    slot = replication_slot(index);

    /*
     * Ensure that the slot cannot be dropped while we copy the name. Don't
     * need the spinlock as the name of an existing slot cannot change.
     */
    LWLockAcquire(ReplicationSlotControlLock(), LW_SHARED);
    found = (*slot).in_use;
    if (*slot).in_use {
        namestrcpy(name, NameStr(&raw const (*slot).data.name));
    }
    LWLockRelease(ReplicationSlotControlLock());

    found
}

/*
 * Find a previously created slot and mark it as used by this process.
 *
 * An error is raised if nowait is true and the slot is currently in use. If
 * nowait is false, we sleep until the slot is released by the owning process.
 *
 * An error is raised if error_if_invalid is true and the slot is found to
 * be invalid. It should always be set to true, except when we are temporarily
 * acquiring the slot and don't intend to change it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReplicationSlotAcquire(
    name: *const c_char,
    nowait: bool,
    error_if_invalid: bool,
) {
    pg_func!(ReplicationSlotAcquire);
    let mut s: *mut ReplicationSlot;
    let mut active_proc: ProcNumber;
    let mut active_pid: c_int;

    Assert!(!name.is_null());

    'retry: loop {
        Assert!(MyReplicationSlot.is_null());

        LWLockAcquire(ReplicationSlotControlLock(), LW_SHARED);

        /* Check if the slot exists with the given name. */
        s = SearchNamedReplicationSlot(name, false);
        if s.is_null() || !(*s).in_use {
            LWLockRelease(ReplicationSlotControlLock());

            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!("replication slot \"%s\" does not exist", name)
            );
        }

        /*
         * Do not allow users to acquire the reserved slot. This scenario may
         * occur if the launcher that owns the slot has terminated unexpectedly
         * due to an error, and a backend process attempts to reuse the slot.
         */
        if !IsLogicalLauncher() && IsSlotForConflictCheck(name) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!("cannot acquire replication slot \"%s\"", name),
                errdetail!(
                    "The slot is reserved for conflict detection and can only be acquired by logical replication launcher."
                )
            );
        }

        /*
         * This is the slot we want; check if it's active under some other
         * process.  In single user mode, we don't need this check.
         */
        if IsUnderPostmaster {
            /*
             * Get ready to sleep on the slot in case it is active.  (We may end
             * up not sleeping, but we don't want to do this while holding the
             * spinlock.)
             */
            if !nowait {
                ConditionVariablePrepareToSleep(&raw mut (*s).active_cv);
            }

            /*
             * It is important to reset the inactive_since under spinlock here to
             * avoid race conditions with slot invalidation. See comments related
             * to inactive_since in InvalidatePossiblyObsoleteSlot.
             */
            SpinLockAcquire(&raw mut (*s).mutex);
            if (*s).active_proc == INVALID_PROC_NUMBER {
                (*s).active_proc = MyProcNumber;
            }
            active_proc = (*s).active_proc;
            ReplicationSlotSetInactiveSince(s, 0, false);
            SpinLockRelease(&raw mut (*s).mutex);
        } else {
            /* s->active_proc = active_proc = MyProcNumber; */
            active_proc = MyProcNumber;
            (*s).active_proc = active_proc;
            ReplicationSlotSetInactiveSince(s, 0, true);
        }
        active_pid = (*GetPGProcByNumber(active_proc)).pid;
        LWLockRelease(ReplicationSlotControlLock());

        /*
         * If we found the slot but it's already active in another process, we
         * wait until the owning process signals us that it's been released, or
         * error out.
         */
        if active_proc != MyProcNumber {
            if !nowait {
                /* Wait here until we get signaled, and then restart */
                ConditionVariableSleep(
                    &raw mut (*s).active_cv,
                    WAIT_EVENT_REPLICATION_SLOT_DROP as uint32,
                );
                ConditionVariableCancelSleep();
                continue 'retry;
            }

            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_IN_USE),
                errmsg!(
                    "replication slot \"%s\" is active for PID %d",
                    NameStr(&raw const (*s).data.name),
                    active_pid
                )
            );
        } else if !nowait {
            ConditionVariableCancelSleep(); /* no sleep needed after all */
        }
        break;
    }

    /* We made this slot active, so it's ours now. */
    MyReplicationSlot = s;

    /*
     * We need to check for invalidation after making the slot ours to avoid
     * the possible race condition with the checkpointer that can otherwise
     * invalidate the slot immediately after the check.
     */
    if error_if_invalid && (*s).data.invalidated != RS_INVAL_NONE {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "can no longer access replication slot \"%s\"",
                NameStr(&raw const (*s).data.name)
            ),
            errdetail!(
                "This replication slot has been invalidated due to \"%s\".",
                GetSlotInvalidationCauseName((*s).data.invalidated)
            )
        );
    }

    /* Let everybody know we've modified this slot */
    ConditionVariableBroadcast(&raw mut (*s).active_cv);

    /*
     * The call to pgstat_acquire_replslot() protects against stats for a
     * different slot, from before a restart or such, being present during
     * pgstat_report_replslot().
     */
    if SlotIsLogical(s) {
        pgstat_acquire_replslot(s);
    }

    if am_walsender {
        ereport!(
            if log_replication_commands {
                LOG
            } else {
                DEBUG1
            },
            if SlotIsLogical(s) {
                errmsg!(
                    "acquired logical replication slot \"%s\"",
                    NameStr(&raw const (*s).data.name)
                )
            } else {
                errmsg!(
                    "acquired physical replication slot \"%s\"",
                    NameStr(&raw const (*s).data.name)
                )
            }
        );
    }
}

/*
 * Release the replication slot that this backend considers to own.
 *
 * This or another backend can re-acquire the slot later.
 * Resources this slot requires will be preserved.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReplicationSlotRelease() {
    pg_func!(ReplicationSlotRelease);
    let slot: *mut ReplicationSlot = MyReplicationSlot;
    let mut slotname: *mut c_char = null_mut(); /* keep compiler quiet */
    let is_logical: bool;
    #[allow(unused_assignments)]
    let mut now: TimestampTz = 0;

    Assert!(!slot.is_null() && (*slot).active_proc != INVALID_PROC_NUMBER);

    is_logical = SlotIsLogical(slot);

    if am_walsender {
        slotname = pstrdup(NameStr(&raw const (*slot).data.name));
    }

    if (*slot).data.persistency == RS_EPHEMERAL {
        /*
         * If slot is ephemeral, we drop it upon release, and request logical
         * decoding be disabled.
         */
        ReplicationSlotDropAcquired(is_logical);
    } else {
        /*
         * If slot needed to temporarily restrain both data and catalog xmin
         * to create the catalog snapshot, remove that temporary constraint.
         * Snapshots can only be exported while the initial snapshot is still
         * acquired.
         */
        if !TransactionIdIsValid((*slot).data.xmin) && TransactionIdIsValid((*slot).effective_xmin)
        {
            SpinLockAcquire(&raw mut (*slot).mutex);
            (*slot).effective_xmin = InvalidTransactionId;
            SpinLockRelease(&raw mut (*slot).mutex);
            ReplicationSlotsComputeRequiredXmin(false);
        }

        /*
         * Set the time since the slot has become inactive. We get the current
         * time beforehand to avoid system call while holding the spinlock.
         */
        now = GetCurrentTimestamp();

        if (*slot).data.persistency == RS_PERSISTENT {
            /*
             * Mark persistent slot inactive.  We're not freeing it, just
             * disconnecting, but wake up others that may be waiting for it.
             */
            SpinLockAcquire(&raw mut (*slot).mutex);
            (*slot).active_proc = INVALID_PROC_NUMBER;
            ReplicationSlotSetInactiveSince(slot, now, false);
            SpinLockRelease(&raw mut (*slot).mutex);
            ConditionVariableBroadcast(&raw mut (*slot).active_cv);
        } else {
            ReplicationSlotSetInactiveSince(slot, now, true);
        }

        MyReplicationSlot = null_mut();
    }

    /*
     * Update statusFlags only if PROC_IN_LOGICAL_DECODING is set.  An
     * auxiliary process (checkpointer or startup process) may invalidate a
     * slot.  Auxiliary processes are not in the proc array, and pgxactoff
     * would point at something which is not its own.
     */
    /* (the uint8 statusFlags is promoted to int for the test) */
    if ((*MyProc).statusFlags as c_int & PROC_IN_LOGICAL_DECODING) != 0 {
        LWLockAcquire(ProcArrayLock(), LW_EXCLUSIVE);
        /* MyProc->statusFlags &= ~PROC_IN_LOGICAL_DECODING; */
        (*MyProc).statusFlags =
            ((*MyProc).statusFlags as c_int & !PROC_IN_LOGICAL_DECODING) as uint8;
        *(*ProcGlobal)
            .statusFlags
            .offset((*MyProc).pgxactoff as isize) = (*MyProc).statusFlags;
        LWLockRelease(ProcArrayLock());
    }

    if am_walsender {
        ereport!(
            if log_replication_commands {
                LOG
            } else {
                DEBUG1
            },
            if is_logical {
                errmsg!("released logical replication slot \"%s\"", slotname)
            } else {
                errmsg!("released physical replication slot \"%s\"", slotname)
            }
        );

        pfree(slotname.cast::<c_void>());
    }
}

/*
 * Cleanup temporary slots created in current session.
 *
 * Cleanup only synced temporary slots if 'synced_only' is true, else
 * cleanup all temporary slots.
 *
 * If it drops the last logical slot in the cluster, requests to disable
 * logical decoding.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReplicationSlotCleanup(synced_only: bool) {
    pg_func!(ReplicationSlotCleanup);
    let mut i: c_int;
    let mut found_valid_logicalslot: bool;
    let mut dropped_logical: bool = false;

    Assert!(MyReplicationSlot.is_null());

    'restart: loop {
        found_valid_logicalslot = false;
        LWLockAcquire(ReplicationSlotControlLock(), LW_SHARED);
        i = 0;
        while i < max_replication_slots + max_repack_replication_slots {
            let s: *mut ReplicationSlot = replication_slot(i);

            if !(*s).in_use {
                i += 1;
                continue;
            }

            SpinLockAcquire(&raw mut (*s).mutex);

            found_valid_logicalslot |= SlotIsLogical(s) && (*s).data.invalidated == RS_INVAL_NONE;

            if (*s).active_proc == MyProcNumber && (!synced_only || (*s).data.synced) {
                Assert!((*s).data.persistency == RS_TEMPORARY);
                SpinLockRelease(&raw mut (*s).mutex);
                LWLockRelease(ReplicationSlotControlLock()); /* avoid deadlock */

                if SlotIsLogical(s) {
                    dropped_logical = true;
                }

                ReplicationSlotDropPtr(s);

                ConditionVariableBroadcast(&raw mut (*s).active_cv);
                continue 'restart;
            } else {
                SpinLockRelease(&raw mut (*s).mutex);
            }
            i += 1;
        }
        break;
    }

    LWLockRelease(ReplicationSlotControlLock());

    if dropped_logical && !found_valid_logicalslot {
        RequestDisableLogicalDecoding();
    }
}

/*
 * Permanently drop the replication slot identified by the passed-in name.
 *
 * If this is a logical slot, request that logical decoding be disabled.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReplicationSlotDrop(name: *const c_char, nowait: bool) {
    pg_func!(ReplicationSlotDrop);
    ReplicationSlotAcquire(name, nowait, false);

    /*
     * Do not allow users to drop the slots which are currently being synced
     * from the primary to the standby.
     */
    if RecoveryInProgress() && (*MyReplicationSlot).data.synced {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("cannot drop replication slot \"%s\"", name),
            errdetail!("This replication slot is being synchronized from the primary server.")
        );
    }

    ReplicationSlotDropAcquired(SlotIsLogical(MyReplicationSlot));
}

/*
 * Change the definition of the slot identified by the specified name.
 *
 * Altering the two_phase property of a slot requires caution on the
 * client-side. Enabling it at any random point during decoding has the
 * risk that transactions prepared before this change may be skipped by
 * the decoder, leading to missing prepare records on the client. So, we
 * enable it for subscription related slots only once the initial tablesync
 * is finished. See comments atop worker.c. Disabling it is safe only when
 * there are no pending prepared transaction, otherwise, the changes of
 * already prepared transactions can be replicated again along with their
 * corresponding commit leading to duplicate data or errors.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReplicationSlotAlter(
    name: *const c_char,
    failover: *const bool,
    two_phase: *const bool,
) {
    pg_func!(ReplicationSlotAlter);
    let mut update_slot: bool = false;

    Assert!(MyReplicationSlot.is_null());
    Assert!(!failover.is_null() || !two_phase.is_null());

    ReplicationSlotAcquire(name, false, true);

    if SlotIsPhysical(MyReplicationSlot) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "cannot use %s with a physical replication slot",
                c"ALTER_REPLICATION_SLOT".as_ptr()
            )
        );
    }

    if RecoveryInProgress() {
        /*
         * Do not allow users to alter the slots which are currently being
         * synced from the primary to the standby.
         */
        if (*MyReplicationSlot).data.synced {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!("cannot alter replication slot \"%s\"", name),
                errdetail!("This replication slot is being synchronized from the primary server.")
            );
        }

        /*
         * Do not allow users to enable failover on the standby as we do not
         * support sync to the cascading standby.
         */
        if !failover.is_null() && *failover {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("cannot enable failover for a replication slot on the standby")
            );
        }
    }

    if !failover.is_null() {
        /*
         * Do not allow users to enable failover for temporary slots as we do
         * not support syncing temporary slots to the standby.
         */
        if *failover && (*MyReplicationSlot).data.persistency == RS_TEMPORARY {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("cannot enable failover for a temporary replication slot")
            );
        }

        if (*MyReplicationSlot).data.failover != *failover {
            SpinLockAcquire(&raw mut (*MyReplicationSlot).mutex);
            (*MyReplicationSlot).data.failover = *failover;
            SpinLockRelease(&raw mut (*MyReplicationSlot).mutex);

            update_slot = true;
        }
    }

    if !two_phase.is_null() && (*MyReplicationSlot).data.two_phase != *two_phase {
        SpinLockAcquire(&raw mut (*MyReplicationSlot).mutex);
        (*MyReplicationSlot).data.two_phase = *two_phase;
        SpinLockRelease(&raw mut (*MyReplicationSlot).mutex);

        update_slot = true;
    }

    if update_slot {
        ReplicationSlotMarkDirty();
        ReplicationSlotSave();
    }

    ReplicationSlotRelease();
}

/*
 * Permanently drop the currently acquired replication slot.
 *
 * If caller requests it, have checkpointer attempt to disable logical
 * decoding.  Obviously, this should only be done if the slot is logical.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReplicationSlotDropAcquired(try_disable: bool) {
    pg_func!(ReplicationSlotDropAcquired);
    let slot: *mut ReplicationSlot;

    Assert!(!MyReplicationSlot.is_null());
    slot = MyReplicationSlot;

    /* Can only disable logical decoding if slot is logical */
    Assert!(!try_disable || SlotIsLogical(slot));

    /* slot isn't acquired anymore */
    MyReplicationSlot = null_mut();

    ReplicationSlotDropPtr(slot);

    if try_disable {
        RequestDisableLogicalDecoding();
    }
}

/*
 * Permanently drop the replication slot which will be released by the point
 * this function returns.
 */
unsafe fn ReplicationSlotDropPtr(slot: *mut ReplicationSlot) {
    pg_func!(ReplicationSlotDropPtr);
    /* uninitialized in the C; sprintf() fills them */
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut tmppath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

    /*
     * If some other backend ran this code concurrently with us, we might try
     * to delete a slot with a certain name while someone else was trying to
     * create a slot with the same name.
     */
    LWLockAcquire(ReplicationSlotAllocationLock(), LW_EXCLUSIVE);

    /* Generate pathnames. */
    sprintf!(
        path.as_mut_ptr(),
        "%s/%s",
        PG_REPLSLOT_DIR.as_ptr(),
        NameStr(&raw const (*slot).data.name)
    );
    sprintf!(
        tmppath.as_mut_ptr(),
        "%s/%s.tmp",
        PG_REPLSLOT_DIR.as_ptr(),
        NameStr(&raw const (*slot).data.name)
    );

    /*
     * Rename the slot directory on disk, so that we'll no longer recognize
     * this as a valid slot.  Note that if this fails, we've got to mark the
     * slot inactive before bailing out.  If we're dropping an ephemeral or a
     * temporary slot, we better never fail hard as the caller won't expect
     * the slot to survive and this might get called during error handling.
     */
    if rename(path.as_ptr(), tmppath.as_ptr()) == 0 {
        /*
         * We need to fsync() the directory we just renamed and its parent to
         * make sure that our changes are on disk in a crash-safe fashion.  If
         * fsync() fails, we can't be sure whether the changes are on disk or
         * not.  For now, we handle that by panicking;
         * StartupReplicationSlots() will try to straighten it out after
         * restart.
         */
        START_CRIT_SECTION();
        fsync_fname(tmppath.as_ptr(), true);
        fsync_fname(PG_REPLSLOT_DIR.as_ptr(), true);
        END_CRIT_SECTION();
    } else {
        let fail_softly: bool = (*slot).data.persistency != RS_PERSISTENT;

        SpinLockAcquire(&raw mut (*slot).mutex);
        (*slot).active_proc = INVALID_PROC_NUMBER;
        SpinLockRelease(&raw mut (*slot).mutex);

        /* wake up anyone waiting on this slot */
        ConditionVariableBroadcast(&raw mut (*slot).active_cv);

        ereport!(
            if fail_softly { WARNING } else { ERROR },
            errcode_for_file_access(),
            errmsg!(
                "could not rename file \"%s\" to \"%s\": %m",
                path.as_ptr(),
                tmppath.as_ptr()
            )
        );
    }

    /*
     * The slot is definitely gone.  Lock out concurrent scans of the array
     * long enough to kill it.  It's OK to clear the active PID here without
     * grabbing the mutex because nobody else can be scanning the array here,
     * and nobody can be attached to this slot and thus access it without
     * scanning the array.
     *
     * Also wake up processes waiting for it.
     */
    LWLockAcquire(ReplicationSlotControlLock(), LW_EXCLUSIVE);
    (*slot).active_proc = INVALID_PROC_NUMBER;
    (*slot).in_use = false;
    LWLockRelease(ReplicationSlotControlLock());
    ConditionVariableBroadcast(&raw mut (*slot).active_cv);

    /*
     * Slot is dead and doesn't prevent resource removal anymore, recompute
     * limits.
     */
    ReplicationSlotsComputeRequiredXmin(false);
    ReplicationSlotsComputeRequiredLSN();

    /*
     * If removing the directory fails, the worst thing that will happen is
     * that the user won't be able to create a new slot with the same name
     * until the next server restart.  We warn about it, but that's all.
     */
    if !rmtree(tmppath.as_ptr(), true) {
        ereport!(
            WARNING,
            errmsg!("could not remove directory \"%s\"", tmppath.as_ptr())
        );
    }

    /*
     * Drop the statistics entry for the replication slot.  Do this while
     * holding ReplicationSlotAllocationLock so that we don't drop a
     * statistics entry for another slot with the same name just created in
     * another session.
     */
    if SlotIsLogical(slot) {
        pgstat_drop_replslot(slot);
    }

    /*
     * We release this at the very end, so that nobody starts trying to create
     * a slot while we're still cleaning up the detritus of the old one.
     */
    LWLockRelease(ReplicationSlotAllocationLock());
}

/*
 * Serialize the currently acquired slot's state from memory to disk, thereby
 * guaranteeing the current state will survive a crash.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReplicationSlotSave() {
    pg_func!(ReplicationSlotSave);
    /* uninitialized in the C; sprintf() fills it */
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

    Assert!(!MyReplicationSlot.is_null());

    sprintf!(
        path.as_mut_ptr(),
        "%s/%s",
        PG_REPLSLOT_DIR.as_ptr(),
        NameStr(&raw const (*MyReplicationSlot).data.name)
    );
    SaveSlotToPath(MyReplicationSlot, path.as_ptr(), ERROR);
}

/*
 * Signal that it would be useful if the currently acquired slot would be
 * flushed out to disk.
 *
 * Note that the actual flush to disk can be delayed for a long time, if
 * required for correctness explicitly do a ReplicationSlotSave().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReplicationSlotMarkDirty() {
    pg_func!(ReplicationSlotMarkDirty);
    let slot: *mut ReplicationSlot = MyReplicationSlot;

    Assert!(!MyReplicationSlot.is_null());

    SpinLockAcquire(&raw mut (*slot).mutex);
    (*MyReplicationSlot).just_dirtied = true;
    (*MyReplicationSlot).dirty = true;
    SpinLockRelease(&raw mut (*slot).mutex);
}

/*
 * Convert a slot that's marked as RS_EPHEMERAL or RS_TEMPORARY to a
 * RS_PERSISTENT slot, guaranteeing it will be there after an eventual crash.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReplicationSlotPersist() {
    pg_func!(ReplicationSlotPersist);
    let slot: *mut ReplicationSlot = MyReplicationSlot;

    Assert!(!slot.is_null());
    Assert!((*slot).data.persistency != RS_PERSISTENT);

    SpinLockAcquire(&raw mut (*slot).mutex);
    (*slot).data.persistency = RS_PERSISTENT;
    SpinLockRelease(&raw mut (*slot).mutex);

    ReplicationSlotMarkDirty();
    ReplicationSlotSave();
}

/*
 * Compute the oldest xmin across all slots and store it in the ProcArray.
 *
 * If already_locked is true, both the ReplicationSlotControlLock and the
 * ProcArrayLock have already been acquired exclusively. It is crucial that the
 * caller first acquires the ReplicationSlotControlLock, followed by the
 * ProcArrayLock, to prevent any undetectable deadlocks since this function
 * acquires them in that order.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReplicationSlotsComputeRequiredXmin(already_locked: bool) {
    pg_func!(ReplicationSlotsComputeRequiredXmin);
    let mut i: c_int;
    let mut agg_xmin: TransactionId = InvalidTransactionId;
    let mut agg_catalog_xmin: TransactionId = InvalidTransactionId;

    Assert!(!ReplicationSlotCtl.is_null());
    Assert!(
        !already_locked
            || (LWLockHeldByMeInMode(ReplicationSlotControlLock(), LW_EXCLUSIVE)
                && LWLockHeldByMeInMode(ProcArrayLock(), LW_EXCLUSIVE))
    );

    /*
     * Hold the ReplicationSlotControlLock until after updating the slot xmin
     * values, so no backend updates the initial xmin for newly created slot
     * concurrently. A shared lock is used here to minimize lock contention,
     * especially when many slots exist and advancements occur frequently.
     * This is safe since an exclusive lock is taken during initial slot xmin
     * update in slot creation.
     *
     * One might think that we can hold the ProcArrayLock exclusively and
     * update the slot xmin values, but it could increase lock contention on
     * the ProcArrayLock, which is not great since this function can be called
     * at non-negligible frequency.
     *
     * Concurrent invocation of this function may cause the computed slot xmin
     * to regress. However, this is harmless because tuples prior to the most
     * recent xmin are no longer useful once advancement occurs (see
     * LogicalConfirmReceivedLocation where the slot's xmin value is flushed
     * before updating the effective_xmin). Thus, such regression merely
     * prevents VACUUM from prematurely removing tuples without causing the
     * early deletion of required data.
     */
    if !already_locked {
        LWLockAcquire(ReplicationSlotControlLock(), LW_SHARED);
    }

    i = 0;
    while i < max_replication_slots + max_repack_replication_slots {
        let s: *mut ReplicationSlot = replication_slot(i);
        let effective_xmin: TransactionId;
        let effective_catalog_xmin: TransactionId;
        let invalidated: bool;

        if !(*s).in_use {
            i += 1;
            continue;
        }

        SpinLockAcquire(&raw mut (*s).mutex);
        effective_xmin = (*s).effective_xmin;
        effective_catalog_xmin = (*s).effective_catalog_xmin;
        invalidated = (*s).data.invalidated != RS_INVAL_NONE;
        SpinLockRelease(&raw mut (*s).mutex);

        /* invalidated slots need not apply */
        if invalidated {
            i += 1;
            continue;
        }

        /* check the data xmin */
        if TransactionIdIsValid(effective_xmin)
            && (!TransactionIdIsValid(agg_xmin) || TransactionIdPrecedes(effective_xmin, agg_xmin))
        {
            agg_xmin = effective_xmin;
        }

        /* check the catalog xmin */
        if TransactionIdIsValid(effective_catalog_xmin)
            && (!TransactionIdIsValid(agg_catalog_xmin)
                || TransactionIdPrecedes(effective_catalog_xmin, agg_catalog_xmin))
        {
            agg_catalog_xmin = effective_catalog_xmin;
        }
        i += 1;
    }

    ProcArraySetReplicationSlotXmin(agg_xmin, agg_catalog_xmin, already_locked);

    if !already_locked {
        LWLockRelease(ReplicationSlotControlLock());
    }
}

/*
 * Compute the oldest restart LSN across all slots and inform xlog module.
 *
 * Note: while max_slot_wal_keep_size is theoretically relevant for this
 * purpose, we don't try to account for that, because this module doesn't
 * know what to compare against.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReplicationSlotsComputeRequiredLSN() {
    pg_func!(ReplicationSlotsComputeRequiredLSN);
    let mut i: c_int;
    let mut min_required: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;

    Assert!(!ReplicationSlotCtl.is_null());

    LWLockAcquire(ReplicationSlotControlLock(), LW_SHARED);
    i = 0;
    while i < max_replication_slots + max_repack_replication_slots {
        let s: *mut ReplicationSlot = replication_slot(i);
        let mut restart_lsn: XLogRecPtr;
        let last_saved_restart_lsn: XLogRecPtr;
        let invalidated: bool;
        let persistency: ReplicationSlotPersistency;

        if !(*s).in_use {
            i += 1;
            continue;
        }

        SpinLockAcquire(&raw mut (*s).mutex);
        persistency = (*s).data.persistency;
        restart_lsn = (*s).data.restart_lsn;
        invalidated = (*s).data.invalidated != RS_INVAL_NONE;
        last_saved_restart_lsn = (*s).last_saved_restart_lsn;
        SpinLockRelease(&raw mut (*s).mutex);

        /* invalidated slots need not apply */
        if invalidated {
            i += 1;
            continue;
        }

        /*
         * For persistent slot use last_saved_restart_lsn to compute the
         * oldest LSN for removal of WAL segments.  The segments between
         * last_saved_restart_lsn and restart_lsn might be needed by a
         * persistent slot in the case of database crash.  Non-persistent
         * slots can't survive the database crash, so we don't care about
         * last_saved_restart_lsn for them.
         */
        if persistency == RS_PERSISTENT {
            if XLogRecPtrIsValid(last_saved_restart_lsn) && restart_lsn > last_saved_restart_lsn {
                restart_lsn = last_saved_restart_lsn;
            }
        }

        if XLogRecPtrIsValid(restart_lsn)
            && (!XLogRecPtrIsValid(min_required) || restart_lsn < min_required)
        {
            min_required = restart_lsn;
        }
        i += 1;
    }
    LWLockRelease(ReplicationSlotControlLock());

    XLogSetReplicationSlotMinimumLSN(min_required);
}

/*
 * Compute the oldest WAL LSN required by *logical* decoding slots..
 *
 * Returns InvalidXLogRecPtr if logical decoding is disabled or no logical
 * slots exist.
 *
 * NB: this returns a value >= ReplicationSlotsComputeRequiredLSN(), since it
 * ignores physical replication slots.
 *
 * The results aren't required frequently, so we don't maintain a precomputed
 * value like we do for ComputeRequiredLSN() and ComputeRequiredXmin().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReplicationSlotsComputeLogicalRestartLSN() -> XLogRecPtr {
    let mut result: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
    let mut i: c_int;

    if max_replication_slots + max_repack_replication_slots <= 0 {
        return InvalidXLogRecPtr as XLogRecPtr;
    }

    LWLockAcquire(ReplicationSlotControlLock(), LW_SHARED);

    i = 0;
    while i < max_replication_slots + max_repack_replication_slots {
        let s: *mut ReplicationSlot;
        let mut restart_lsn: XLogRecPtr;
        let last_saved_restart_lsn: XLogRecPtr;
        let invalidated: bool;
        let persistency: ReplicationSlotPersistency;

        s = replication_slot(i);

        /* cannot change while ReplicationSlotCtlLock is held */
        if !(*s).in_use {
            i += 1;
            continue;
        }

        /* we're only interested in logical slots */
        if !SlotIsLogical(s) {
            i += 1;
            continue;
        }

        /* read once, it's ok if it increases while we're checking */
        SpinLockAcquire(&raw mut (*s).mutex);
        persistency = (*s).data.persistency;
        restart_lsn = (*s).data.restart_lsn;
        invalidated = (*s).data.invalidated != RS_INVAL_NONE;
        last_saved_restart_lsn = (*s).last_saved_restart_lsn;
        SpinLockRelease(&raw mut (*s).mutex);

        /* invalidated slots need not apply */
        if invalidated {
            i += 1;
            continue;
        }

        /*
         * For persistent slot use last_saved_restart_lsn to compute the
         * oldest LSN for removal of WAL segments.  The segments between
         * last_saved_restart_lsn and restart_lsn might be needed by a
         * persistent slot in the case of database crash.  Non-persistent
         * slots can't survive the database crash, so we don't care about
         * last_saved_restart_lsn for them.
         */
        if persistency == RS_PERSISTENT {
            if XLogRecPtrIsValid(last_saved_restart_lsn) && restart_lsn > last_saved_restart_lsn {
                restart_lsn = last_saved_restart_lsn;
            }
        }

        if !XLogRecPtrIsValid(restart_lsn) {
            i += 1;
            continue;
        }

        if !XLogRecPtrIsValid(result) || restart_lsn < result {
            result = restart_lsn;
        }
        i += 1;
    }

    LWLockRelease(ReplicationSlotControlLock());

    result
}

/*
 * ReplicationSlotsCountDBSlots -- count the number of slots that refer to the
 * passed database oid.
 *
 * Returns true if there are any slots referencing the database. *nslots will
 * be set to the absolute number of slots in the database, *nactive to ones
 * currently active.
 */
#[unsafe(no_mangle)]
#[allow(clippy::needless_bool)] /* the C's if/return true; return false */
pub unsafe extern "C" fn ReplicationSlotsCountDBSlots(
    dboid: Oid,
    nslots: *mut c_int,
    nactive: *mut c_int,
) -> bool {
    let mut i: c_int;

    /* *nslots = *nactive = 0; */
    *nactive = 0;
    *nslots = *nactive;

    if max_replication_slots + max_repack_replication_slots <= 0 {
        return false;
    }

    LWLockAcquire(ReplicationSlotControlLock(), LW_SHARED);
    i = 0;
    while i < max_replication_slots + max_repack_replication_slots {
        let s: *mut ReplicationSlot;

        s = replication_slot(i);

        /* cannot change while ReplicationSlotCtlLock is held */
        if !(*s).in_use {
            i += 1;
            continue;
        }

        /* only logical slots are database specific, skip */
        if !SlotIsLogical(s) {
            i += 1;
            continue;
        }

        /* not our database, skip */
        if (*s).data.database != dboid {
            i += 1;
            continue;
        }

        /* NB: intentionally counting invalidated slots */

        /* count slots with spinlock held */
        SpinLockAcquire(&raw mut (*s).mutex);
        *nslots += 1;
        if (*s).active_proc != INVALID_PROC_NUMBER {
            *nactive += 1;
        }
        SpinLockRelease(&raw mut (*s).mutex);
        i += 1;
    }
    LWLockRelease(ReplicationSlotControlLock());

    if *nslots > 0 {
        return true;
    }
    false
}

/*
 * ReplicationSlotsDropDBSlots -- Drop all db-specific slots relating to the
 * passed database oid. The caller should hold an exclusive lock on the
 * pg_database oid for the database to prevent creation of new slots on the db
 * or replay from existing slots.
 *
 * Another session that concurrently acquires an existing slot on the target DB
 * (most likely to drop it) may cause this function to ERROR. If that happens
 * it may have dropped some but not all slots.
 *
 * This routine isn't as efficient as it could be - but we don't drop
 * databases often, especially databases with lots of slots.
 *
 * If the last logical slot in the cluster is dropped, request to disable
 * logical decoding.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReplicationSlotsDropDBSlots(dboid: Oid) {
    pg_func!(ReplicationSlotsDropDBSlots);
    let mut i: c_int;
    let mut found_valid_logicalslot: bool;
    let mut dropped: bool = false;

    if max_replication_slots + max_repack_replication_slots <= 0 {
        return;
    }

    'restart: loop {
        found_valid_logicalslot = false;
        LWLockAcquire(ReplicationSlotControlLock(), LW_SHARED);
        i = 0;
        while i < max_replication_slots + max_repack_replication_slots {
            let s: *mut ReplicationSlot;
            let slotname: *mut c_char;
            let active_proc: ProcNumber;

            s = replication_slot(i);

            /* cannot change while ReplicationSlotCtlLock is held */
            if !(*s).in_use {
                i += 1;
                continue;
            }

            /* only logical slots are database specific, skip */
            if !SlotIsLogical(s) {
                i += 1;
                continue;
            }

            /*
             * Check logical slots on other databases too so we can disable
             * logical decoding only if no slots in the cluster.
             */
            SpinLockAcquire(&raw mut (*s).mutex);
            found_valid_logicalslot |= (*s).data.invalidated == RS_INVAL_NONE;
            SpinLockRelease(&raw mut (*s).mutex);

            /* not our database, skip */
            if (*s).data.database != dboid {
                i += 1;
                continue;
            }

            /* NB: intentionally including invalidated slots to drop */

            /* acquire slot, so ReplicationSlotDropAcquired can be reused  */
            SpinLockAcquire(&raw mut (*s).mutex);
            /* can't change while ReplicationSlotControlLock is held */
            slotname = NameStr(&raw const (*s).data.name);
            active_proc = (*s).active_proc;
            if active_proc == INVALID_PROC_NUMBER {
                MyReplicationSlot = s;
                (*s).active_proc = MyProcNumber;
            }
            SpinLockRelease(&raw mut (*s).mutex);

            /*
             * Even though we hold an exclusive lock on the database object a
             * logical slot for that DB can still be active, e.g. if it's
             * concurrently being dropped by a backend connected to another DB.
             *
             * That's fairly unlikely in practice, so we'll just bail out.
             *
             * The slot sync worker holds a shared lock on the database before
             * operating on synced logical slots to avoid conflict with the drop
             * happening here. The persistent synced slots are thus safe but there
             * is a possibility that the slot sync worker has created a temporary
             * slot (which stays active even on release) and we are trying to drop
             * that here. In practice, the chances of hitting this scenario are
             * less as during slot synchronization, the temporary slot is
             * immediately converted to persistent and thus is safe due to the
             * shared lock taken on the database. So, we'll just bail out in such
             * a case.
             *
             * XXX: We can consider shutting down the slot sync worker before
             * trying to drop synced temporary slots here.
             */
            if active_proc != INVALID_PROC_NUMBER {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OBJECT_IN_USE),
                    errmsg!(
                        "replication slot \"%s\" is active for PID %d",
                        slotname,
                        (*GetPGProcByNumber(active_proc)).pid
                    )
                );
            }

            /*
             * To avoid duplicating ReplicationSlotDropAcquired() and to avoid
             * holding ReplicationSlotControlLock over filesystem operations,
             * release ReplicationSlotControlLock and use
             * ReplicationSlotDropAcquired.
             *
             * As that means the set of slots could change, restart scan from the
             * beginning each time we release the lock.
             */
            LWLockRelease(ReplicationSlotControlLock());
            ReplicationSlotDropAcquired(false);
            dropped = true;
            continue 'restart;
        }
        break;
    }
    LWLockRelease(ReplicationSlotControlLock());

    if dropped && !found_valid_logicalslot {
        RequestDisableLogicalDecoding();
    }
}

/*
 * Returns true if there is at least one in-use valid logical replication slot.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckLogicalSlotExists() -> bool {
    let mut found: bool = false;

    if max_replication_slots + max_repack_replication_slots <= 0 {
        return false;
    }

    LWLockAcquire(ReplicationSlotControlLock(), LW_SHARED);
    let mut i: c_int = 0;
    while i < max_replication_slots + max_repack_replication_slots {
        let s: *mut ReplicationSlot;
        let invalidated: bool;

        s = replication_slot(i);

        /* cannot change while ReplicationSlotCtlLock is held */
        if !(*s).in_use {
            i += 1;
            continue;
        }

        if SlotIsPhysical(s) {
            i += 1;
            continue;
        }

        SpinLockAcquire(&raw mut (*s).mutex);
        invalidated = (*s).data.invalidated != RS_INVAL_NONE;
        SpinLockRelease(&raw mut (*s).mutex);

        if invalidated {
            i += 1;
            continue;
        }

        found = true;
        break;
    }
    LWLockRelease(ReplicationSlotControlLock());

    found
}

/*
 * Check whether the server's configuration supports using replication
 * slots.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckSlotRequirements(repack: bool) {
    pg_func!(CheckSlotRequirements);
    /*
     * NB: Adding a new requirement likely means that RestoreSlotFromDisk()
     * needs the same check.
     */

    if !repack && max_replication_slots == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "replication slots can only be used if \"%s\" > 0",
                c"max_replication_slots".as_ptr()
            )
        );
    }

    if repack && max_repack_replication_slots == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "REPACK can only be used if \"%s\" > 0",
                c"max_repack_replication_slots".as_ptr()
            )
        );
    }

    /* (the WalLevel constant is converted to int for the comparison) */
    if wal_level < WAL_LEVEL_REPLICA as c_int {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("replication slots can only be used if \"wal_level\" >= \"replica\"")
        );
    }
}

/*
 * Check whether the user has privilege to use replication slots.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckSlotPermissions() {
    pg_func!(CheckSlotPermissions);
    if !has_rolreplication(GetUserId()) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("permission denied to use replication slots"),
            errdetail!(
                "Only roles with the %s attribute may use replication slots.",
                c"REPLICATION".as_ptr()
            )
        );
    }
}

/*
 * Reserve WAL for the currently active slot.
 *
 * Compute and set restart_lsn in a manner that's appropriate for the type of
 * the slot and concurrency safe.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReplicationSlotReserveWal() {
    pg_func!(ReplicationSlotReserveWal);
    let slot: *mut ReplicationSlot = MyReplicationSlot;
    let mut segno: XLogSegNo = 0; /* uninitialized in the C */
    let restart_lsn: XLogRecPtr;

    Assert!(!slot.is_null());
    Assert!(!XLogRecPtrIsValid((*slot).data.restart_lsn));
    Assert!(!XLogRecPtrIsValid((*slot).last_saved_restart_lsn));

    /*
     * The replication slot mechanism is used to prevent the removal of
     * required WAL.
     *
     * Acquire an exclusive lock to prevent the checkpoint process from
     * concurrently computing the minimum slot LSN (see
     * CheckPointReplicationSlots). This ensures that the WAL reserved for
     * replication cannot be removed during a checkpoint.
     *
     * The mechanism is reliable because if WAL reservation occurs first, the
     * checkpoint must wait for the restart_lsn update before determining the
     * minimum non-removable LSN. On the other hand, if the checkpoint happens
     * first, subsequent WAL reservations will select positions at or beyond
     * the redo pointer of that checkpoint.
     */
    LWLockAcquire(ReplicationSlotAllocationLock(), LW_EXCLUSIVE);

    /*
     * For logical slots log a standby snapshot and start logical decoding at
     * exactly that position. That allows the slot to start up more quickly.
     * But on a standby we cannot do WAL writes, so just use the replay
     * pointer; effectively, an attempt to create a logical slot on standby
     * will cause it to wait for an xl_running_xact record to be logged
     * independently on the primary, so that a snapshot can be built using the
     * record.
     *
     * None of this is needed (or indeed helpful) for physical slots as
     * they'll start replay at the last logged checkpoint anyway. Instead,
     * return the location of the last redo LSN, where a base backup has to
     * start replay at.
     */
    if SlotIsPhysical(slot) {
        restart_lsn = GetRedoRecPtr();
    } else if RecoveryInProgress() {
        restart_lsn = GetXLogReplayRecPtr(null_mut());
    } else {
        restart_lsn = GetXLogInsertRecPtr();
    }

    SpinLockAcquire(&raw mut (*slot).mutex);
    (*slot).data.restart_lsn = restart_lsn;
    SpinLockRelease(&raw mut (*slot).mutex);

    /* prevent WAL removal as fast as possible */
    ReplicationSlotsComputeRequiredLSN();

    /* Checkpoint shouldn't remove the required WAL. */
    XLByteToSeg((*slot).data.restart_lsn, &raw mut segno, wal_segment_size);
    if XLogGetLastRemovedSegno() >= segno {
        elog!(
            ERROR,
            "WAL required by replication slot %s has been removed concurrently",
            NameStr(&raw const (*slot).data.name)
        );
    }

    LWLockRelease(ReplicationSlotAllocationLock());

    if !RecoveryInProgress() && SlotIsLogical(slot) {
        let flushptr: XLogRecPtr;

        /* make sure we have enough information to start */
        flushptr = LogStandbySnapshot();

        /* and make sure it's fsynced to disk */
        XLogFlush(flushptr);
    }
}

/*
 * Report that replication slot needs to be invalidated
 */
#[allow(clippy::too_many_arguments)]
unsafe fn ReportSlotInvalidation(
    cause: ReplicationSlotInvalidationCause,
    terminating: bool,
    pid: c_int,
    slotname: NameData,
    restart_lsn: XLogRecPtr,
    oldestLSN: XLogRecPtr,
    snapshotConflictHorizon: TransactionId,
    slot_idle_seconds: c_long,
) {
    pg_func!(ReportSlotInvalidation);
    let mut err_detail: StringInfoData = zeroed(); /* uninitialized in the C */
    let mut err_hint: StringInfoData = zeroed(); /* uninitialized in the C */

    initStringInfo(&raw mut err_detail);
    initStringInfo(&raw mut err_hint);

    match cause {
        RS_INVAL_WAL_REMOVED => {
            let ex: uint64 = oldestLSN.wrapping_sub(restart_lsn);

            /* LSN_FORMAT_ARGS(restart_lsn) */
            appendStringInfo!(
                &raw mut err_detail,
                ngettext(
                    "The slot's restart_lsn %X/%08X exceeds the limit by %llu byte.",
                    "The slot's restart_lsn %X/%08X exceeds the limit by %llu bytes.",
                    ex as c_ulong
                ),
                (restart_lsn >> 32) as uint32,
                restart_lsn as uint32,
                ex
            );
            /* translator: %s is a GUC variable name */
            appendStringInfo!(
                &raw mut err_hint,
                _("You might need to increase \"%s\"."),
                c"max_slot_wal_keep_size".as_ptr()
            );
        }
        RS_INVAL_HORIZON => {
            appendStringInfo!(
                &raw mut err_detail,
                _("The slot conflicted with xid horizon %u."),
                snapshotConflictHorizon
            );
        }

        RS_INVAL_WAL_LEVEL => {
            appendStringInfoString(
                &raw mut err_detail,
                gettext(c"Logical decoding on standby requires the primary server to either set \"wal_level\" >= \"logical\" or have at least one logical slot when \"wal_level\" = \"replica\".".as_ptr()),
            );
        }

        RS_INVAL_IDLE_TIMEOUT => {
            /* translator: %s is a GUC variable name */
            appendStringInfo!(
                &raw mut err_detail,
                _("The slot's idle time of %lds exceeds the configured \"%s\" duration of %ds."),
                slot_idle_seconds,
                c"idle_replication_slot_timeout".as_ptr(),
                idle_replication_slot_timeout_secs
            );
            /* translator: %s is a GUC variable name */
            appendStringInfo!(
                &raw mut err_hint,
                _("You might need to increase \"%s\"."),
                c"idle_replication_slot_timeout".as_ptr()
            );
        }
        RS_INVAL_NONE => pg_unreachable(),
        /* the C's switch has no default: any other value does nothing */
        _ => {}
    }

    ereport!(
        LOG,
        if terminating {
            errmsg!(
                "terminating process %d to release replication slot \"%s\"",
                pid,
                NameStr(&raw const slotname)
            )
        } else {
            errmsg!(
                "invalidating obsolete replication slot \"%s\"",
                NameStr(&raw const slotname)
            )
        },
        errdetail_internal!("%s", err_detail.data),
        if err_hint.len != 0 {
            errhint!("%s", err_hint.data)
        } else {
            0
        }
    );

    pfree(err_detail.data.cast::<c_void>());
    pfree(err_hint.data.cast::<c_void>());
}

/*
 * Can we invalidate an idle replication slot?
 *
 * Idle timeout invalidation is allowed only when:
 *
 * 1. Idle timeout is set
 * 2. Slot has reserved WAL
 * 3. Slot is inactive
 * 4. The slot is not being synced from the primary while the server is in
 *	  recovery. This is because synced slots are always considered to be
 *	  inactive because they don't perform logical decoding to produce changes.
 */
#[inline]
unsafe fn CanInvalidateIdleSlot(s: *mut ReplicationSlot) -> bool {
    idle_replication_slot_timeout_secs != 0
        && XLogRecPtrIsValid((*s).data.restart_lsn)
        && (*s).inactive_since > 0
        && !(RecoveryInProgress() && (*s).data.synced)
}

/*
 * DetermineSlotInvalidationCause - Determine the cause for which a slot
 * becomes invalid among the given possible causes.
 *
 * This function sequentially checks all possible invalidation causes and
 * returns the first one for which the slot is eligible for invalidation.
 */
#[allow(unused_variables)]
#[allow(clippy::if_same_then_else)] /* the C's two horizon tests, kept apart */
unsafe fn DetermineSlotInvalidationCause(
    possible_causes: uint32,
    s: *mut ReplicationSlot,
    oldestLSN: XLogRecPtr,
    dboid: Oid,
    snapshotConflictHorizon: TransactionId,
    inactive_since: *mut TimestampTz,
    now: TimestampTz,
) -> ReplicationSlotInvalidationCause {
    pg_func!(DetermineSlotInvalidationCause);
    Assert!(possible_causes != RS_INVAL_NONE);

    if (possible_causes & RS_INVAL_WAL_REMOVED) != 0 {
        let restart_lsn: XLogRecPtr = (*s).data.restart_lsn;

        if XLogRecPtrIsValid(restart_lsn) && restart_lsn < oldestLSN {
            return RS_INVAL_WAL_REMOVED;
        }
    }

    if (possible_causes & RS_INVAL_HORIZON) != 0 {
        /* invalid DB oid signals a shared relation */
        if SlotIsLogical(s) && (dboid == InvalidOid || dboid == (*s).data.database) {
            let effective_xmin: TransactionId = (*s).effective_xmin;
            let catalog_effective_xmin: TransactionId = (*s).effective_catalog_xmin;

            if TransactionIdIsValid(effective_xmin)
                && TransactionIdPrecedesOrEquals(effective_xmin, snapshotConflictHorizon)
            {
                return RS_INVAL_HORIZON;
            } else if TransactionIdIsValid(catalog_effective_xmin)
                && TransactionIdPrecedesOrEquals(catalog_effective_xmin, snapshotConflictHorizon)
            {
                return RS_INVAL_HORIZON;
            }
        }
    }

    if (possible_causes & RS_INVAL_WAL_LEVEL) != 0 {
        if SlotIsLogical(s) {
            return RS_INVAL_WAL_LEVEL;
        }
    }

    if (possible_causes & RS_INVAL_IDLE_TIMEOUT) != 0 {
        Assert!(now > 0);

        if CanInvalidateIdleSlot(s) {
            /*
             * Simulate the invalidation due to idle_timeout to test the
             * timeout behavior promptly, without waiting for it to trigger
             * naturally.
             */
            #[cfg(USE_INJECTION_POINTS)]
            {
                if IS_INJECTION_POINT_ATTACHED(c"slot-timeout-inval".as_ptr()) {
                    *inactive_since = 0; /* since the beginning of time */
                    return RS_INVAL_IDLE_TIMEOUT;
                }
            }

            /*
             * Check if the slot needs to be invalidated due to
             * idle_replication_slot_timeout GUC.
             */
            if TimestampDifferenceExceedsSeconds(
                (*s).inactive_since,
                now,
                idle_replication_slot_timeout_secs,
            ) {
                *inactive_since = (*s).inactive_since;
                return RS_INVAL_IDLE_TIMEOUT;
            }
        }
    }

    RS_INVAL_NONE
}

/*
 * Helper for InvalidateObsoleteReplicationSlots
 *
 * Acquires the given slot and mark it invalid, if necessary and possible.
 *
 * Returns true if the slot was invalidated.
 *
 * Set *released_lock_out if ReplicationSlotControlLock was released in the
 * interim (and in that case we're not holding the lock at return, otherwise
 * we are).
 *
 * This is inherently racy, because we release the LWLock
 * for syscalls, so caller must restart if we return true.
 */
unsafe fn InvalidatePossiblyObsoleteSlot(
    possible_causes: uint32,
    s: *mut ReplicationSlot,
    oldestLSN: XLogRecPtr,
    dboid: Oid,
    snapshotConflictHorizon: TransactionId,
    released_lock_out: *mut bool,
) -> bool {
    pg_func!(InvalidatePossiblyObsoleteSlot);
    let mut last_signaled_pid: c_int = 0;
    let mut released_lock: bool = false;
    let mut invalidated: bool = false;
    let mut inactive_since: TimestampTz = 0;

    loop {
        let restart_lsn: XLogRecPtr;
        let slotname: NameData;
        let active_proc: ProcNumber;
        let mut active_pid: c_int = 0;
        let mut invalidation_cause: ReplicationSlotInvalidationCause = RS_INVAL_NONE;
        let mut now: TimestampTz = 0;
        let mut slot_idle_secs: c_long = 0;

        Assert!(LWLockHeldByMeInMode(
            ReplicationSlotControlLock(),
            LW_SHARED
        ));

        if !(*s).in_use {
            if released_lock {
                LWLockRelease(ReplicationSlotControlLock());
            }
            break;
        }

        if (possible_causes & RS_INVAL_IDLE_TIMEOUT) != 0 {
            /*
             * Assign the current time here to avoid system call overhead
             * while holding the spinlock in subsequent code.
             */
            now = GetCurrentTimestamp();
        }

        /*
         * Check if the slot needs to be invalidated. If it needs to be
         * invalidated, and is not currently acquired, acquire it and mark it
         * as having been invalidated.  We do this with the spinlock held to
         * avoid race conditions -- for example the restart_lsn could move
         * forward, or the slot could be dropped.
         */
        SpinLockAcquire(&raw mut (*s).mutex);

        restart_lsn = (*s).data.restart_lsn;

        /* we do nothing if the slot is already invalid */
        if (*s).data.invalidated == RS_INVAL_NONE {
            invalidation_cause = DetermineSlotInvalidationCause(
                possible_causes,
                s,
                oldestLSN,
                dboid,
                snapshotConflictHorizon,
                &raw mut inactive_since,
                now,
            );
        }

        /* if there's no invalidation, we're done */
        if invalidation_cause == RS_INVAL_NONE {
            SpinLockRelease(&raw mut (*s).mutex);
            if released_lock {
                LWLockRelease(ReplicationSlotControlLock());
            }
            break;
        }

        slotname = (*s).data.name;
        active_proc = (*s).active_proc;

        /*
         * If the slot can be acquired, do so and mark it invalidated
         * immediately.  Otherwise we'll signal the owning process, below, and
         * retry.
         *
         * Note: Unlike other slot attributes, slot's inactive_since can't be
         * changed until the acquired slot is released or the owning process
         * is terminated. So, the inactive slot can only be invalidated
         * immediately without being terminated.
         */
        if active_proc == INVALID_PROC_NUMBER {
            MyReplicationSlot = s;
            (*s).active_proc = MyProcNumber;
            (*s).data.invalidated = invalidation_cause;

            /*
             * XXX: We should consider not overwriting restart_lsn and instead
             * just rely on .invalidated.
             */
            if invalidation_cause == RS_INVAL_WAL_REMOVED {
                (*s).data.restart_lsn = InvalidXLogRecPtr as XLogRecPtr;
                (*s).last_saved_restart_lsn = InvalidXLogRecPtr as XLogRecPtr;
            }

            /* Let caller know */
            invalidated = true;
        } else {
            active_pid = (*GetPGProcByNumber(active_proc)).pid;
            Assert!(active_pid != 0);
        }

        SpinLockRelease(&raw mut (*s).mutex);

        /*
         * Calculate the idle time duration of the slot if slot is marked
         * invalidated with RS_INVAL_IDLE_TIMEOUT.
         */
        if invalidation_cause == RS_INVAL_IDLE_TIMEOUT {
            let mut slot_idle_usecs: c_int = 0; /* uninitialized in the C */

            TimestampDifference(
                inactive_since,
                now,
                &raw mut slot_idle_secs,
                &raw mut slot_idle_usecs,
            );
        }

        if active_proc != INVALID_PROC_NUMBER {
            /*
             * Prepare the sleep on the slot's condition variable before
             * releasing the lock, to close a possible race condition if the
             * slot is released before the sleep below.
             */
            ConditionVariablePrepareToSleep(&raw mut (*s).active_cv);

            LWLockRelease(ReplicationSlotControlLock());
            released_lock = true;

            /*
             * Signal to terminate the process that owns the slot, if we
             * haven't already signalled it.  (Avoidance of repeated
             * signalling is the only reason for there to be a loop in this
             * routine; otherwise we could rely on caller's restart loop.)
             *
             * There is the race condition that other process may own the slot
             * after its current owner process is terminated and before this
             * process owns it. To handle that, we signal only if the PID of
             * the owning process has changed from the previous time. (This
             * logic assumes that the same PID is not reused very quickly.)
             */
            if last_signaled_pid != active_pid {
                ReportSlotInvalidation(
                    invalidation_cause,
                    true,
                    active_pid,
                    slotname,
                    restart_lsn,
                    oldestLSN,
                    snapshotConflictHorizon,
                    slot_idle_secs,
                );

                if MyBackendType == B_STARTUP {
                    let _ = SignalRecoveryConflict(
                        GetPGProcByNumber(active_proc),
                        active_pid as pid_t,
                        RECOVERY_CONFLICT_LOGICALSLOT,
                    );
                } else {
                    let _ = kill(active_pid as pid_t, SIGTERM);
                }

                last_signaled_pid = active_pid;
            }

            /* Wait until the slot is released. */
            ConditionVariableSleep(
                &raw mut (*s).active_cv,
                WAIT_EVENT_REPLICATION_SLOT_DROP as uint32,
            );

            /*
             * Re-acquire lock and start over; we expect to invalidate the
             * slot next time (unless another process acquires the slot in the
             * meantime).
             *
             * Note: It is possible for a slot to advance its restart_lsn or
             * xmin values sufficiently between when we release the mutex and
             * when we recheck, moving from a conflicting state to a non
             * conflicting state.  This is intentional and safe: if the slot
             * has caught up while we're busy here, the resources we were
             * concerned about (WAL segments or tuples) have not yet been
             * removed, and there's no reason to invalidate the slot.
             */
            LWLockAcquire(ReplicationSlotControlLock(), LW_SHARED);
            continue;
        } else {
            /*
             * We hold the slot now and have already invalidated it; flush it
             * to ensure that state persists.
             *
             * Don't want to hold ReplicationSlotControlLock across file
             * system operations, so release it now but be sure to tell caller
             * to restart from scratch.
             */
            LWLockRelease(ReplicationSlotControlLock());
            released_lock = true;

            /* Make sure the invalidated state persists across server restart */
            ReplicationSlotMarkDirty();
            ReplicationSlotSave();
            ReplicationSlotRelease();

            ReportSlotInvalidation(
                invalidation_cause,
                false,
                active_pid,
                slotname,
                restart_lsn,
                oldestLSN,
                snapshotConflictHorizon,
                slot_idle_secs,
            );

            /* done with this slot for now */
            break;
        }
    }

    Assert!(released_lock == !LWLockHeldByMe(ReplicationSlotControlLock()));

    *released_lock_out = released_lock;
    invalidated
}

/*
 * Invalidate slots that require resources about to be removed.
 *
 * Returns true when any slot have got invalidated.
 *
 * Whether a slot needs to be invalidated depends on the invalidation cause.
 * A slot is invalidated if it:
 * - RS_INVAL_WAL_REMOVED: requires a LSN older than the given segment
 * - RS_INVAL_HORIZON: requires a snapshot <= the given horizon in the given
 *   db; dboid may be InvalidOid for shared relations
 * - RS_INVAL_WAL_LEVEL: is a logical slot and effective_wal_level is not
 *   logical.
 * - RS_INVAL_IDLE_TIMEOUT: has been idle longer than the configured
 *   "idle_replication_slot_timeout" duration.
 *
 * Note: This function attempts to invalidate the slot for multiple possible
 * causes in a single pass, minimizing redundant iterations. The "cause"
 * parameter can be a MASK representing one or more of the defined causes.
 *
 * If it invalidates the last logical slot in the cluster, it requests to
 * disable logical decoding.
 *
 * NB - this runs as part of checkpoint, so avoid raising errors if possible.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InvalidateObsoleteReplicationSlots(
    possible_causes: uint32,
    oldestSegno: XLogSegNo,
    dboid: Oid,
    snapshotConflictHorizon: TransactionId,
) -> bool {
    pg_func!(InvalidateObsoleteReplicationSlots);
    let mut oldestLSN: XLogRecPtr = 0; /* uninitialized in the C */
    let mut invalidated: bool = false;
    let mut invalidated_logical: bool = false;
    let mut found_valid_logicalslot: bool;

    Assert!(
        (possible_causes & RS_INVAL_HORIZON) == 0 || TransactionIdIsValid(snapshotConflictHorizon)
    );
    Assert!((possible_causes & RS_INVAL_WAL_REMOVED) == 0 || oldestSegno > 0);
    Assert!(possible_causes != RS_INVAL_NONE);

    if max_replication_slots == 0 && max_repack_replication_slots == 0 {
        return invalidated;
    }

    XLogSegNoOffsetToRecPtr(oldestSegno, 0, wal_segment_size, &raw mut oldestLSN);

    'restart: loop {
        found_valid_logicalslot = false;
        LWLockAcquire(ReplicationSlotControlLock(), LW_SHARED);
        let mut i: c_int = 0;
        while i < max_replication_slots + max_repack_replication_slots {
            let s: *mut ReplicationSlot = replication_slot(i);
            let mut released_lock: bool = false;

            if !(*s).in_use {
                i += 1;
                continue;
            }

            /* Prevent invalidation of logical slots during binary upgrade */
            if SlotIsLogical(s) && IsBinaryUpgrade {
                SpinLockAcquire(&raw mut (*s).mutex);
                found_valid_logicalslot |= (*s).data.invalidated == RS_INVAL_NONE;
                SpinLockRelease(&raw mut (*s).mutex);

                i += 1;
                continue;
            }

            if InvalidatePossiblyObsoleteSlot(
                possible_causes,
                s,
                oldestLSN,
                dboid,
                snapshotConflictHorizon,
                &raw mut released_lock,
            ) {
                Assert!(released_lock);

                /* Remember we have invalidated a physical or logical slot */
                invalidated = true;

                /*
                 * Additionally, remember we have invalidated a logical slot as we
                 * can request disabling logical decoding later.
                 */
                if SlotIsLogical(s) {
                    invalidated_logical = true;
                }
            } else {
                /*
                 * We need to check if the slot is invalidated here since
                 * InvalidatePossiblyObsoleteSlot() returns false also if the slot
                 * is already invalidated.
                 */
                SpinLockAcquire(&raw mut (*s).mutex);
                found_valid_logicalslot |=
                    SlotIsLogical(s) && ((*s).data.invalidated == RS_INVAL_NONE);
                SpinLockRelease(&raw mut (*s).mutex);
            }

            /* if the lock was released, start from scratch */
            if released_lock {
                continue 'restart;
            }
            i += 1;
        }
        break;
    }
    LWLockRelease(ReplicationSlotControlLock());

    /*
     * If any slots have been invalidated, recalculate the resource limits.
     */
    if invalidated {
        ReplicationSlotsComputeRequiredXmin(false);
        ReplicationSlotsComputeRequiredLSN();
    }

    /*
     * Request the checkpointer to disable logical decoding if no valid
     * logical slots remain. If called by the checkpointer during a
     * checkpoint, only the request is initiated; actual deactivation is
     * deferred until after the checkpoint completes.
     */
    if invalidated_logical && !found_valid_logicalslot {
        RequestDisableLogicalDecoding();
    }

    invalidated
}

/*
 * Flush all replication slots to disk.
 *
 * It is convenient to flush dirty replication slots at the time of checkpoint.
 * Additionally, in case of a shutdown checkpoint, we also identify the slots
 * for which the confirmed_flush LSN has been updated since the last time it
 * was saved and flush them.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckPointReplicationSlots(is_shutdown: bool) {
    pg_func!(CheckPointReplicationSlots);
    let mut i: c_int;
    let mut last_saved_restart_lsn_updated: bool = false;

    elog!(DEBUG1, "performing replication slot checkpoint");

    /*
     * Prevent any slot from being created/dropped while we're active. As we
     * explicitly do *not* want to block iterating over replication_slots or
     * acquiring a slot we cannot take the control lock - but that's OK,
     * because holding ReplicationSlotAllocationLock is strictly stronger, and
     * enough to guarantee that nobody can change the in_use bits on us.
     *
     * Additionally, acquiring the Allocation lock is necessary to serialize
     * the slot flush process with concurrent slot WAL reservation. This
     * ensures that the WAL position being reserved is either flushed to disk
     * or is beyond or equal to the redo pointer of the current checkpoint
     * (See ReplicationSlotReserveWal for details).
     */
    LWLockAcquire(ReplicationSlotAllocationLock(), LW_SHARED);

    i = 0;
    while i < max_replication_slots + max_repack_replication_slots {
        let s: *mut ReplicationSlot = replication_slot(i);
        /* uninitialized in the C; sprintf() fills it */
        let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

        if !(*s).in_use {
            i += 1;
            continue;
        }

        /* save the slot to disk, locking is handled in SaveSlotToPath() */
        sprintf!(
            path.as_mut_ptr(),
            "%s/%s",
            PG_REPLSLOT_DIR.as_ptr(),
            NameStr(&raw const (*s).data.name)
        );

        /*
         * Slot's data is not flushed each time the confirmed_flush LSN is
         * updated as that could lead to frequent writes.  However, we decide
         * to force a flush of all logical slot's data at the time of shutdown
         * if the confirmed_flush LSN is changed since we last flushed it to
         * disk.  This helps in avoiding an unnecessary retreat of the
         * confirmed_flush LSN after restart.
         */
        if is_shutdown && SlotIsLogical(s) {
            SpinLockAcquire(&raw mut (*s).mutex);

            if (*s).data.invalidated == RS_INVAL_NONE
                && (*s).data.confirmed_flush > (*s).last_saved_confirmed_flush
            {
                (*s).just_dirtied = true;
                (*s).dirty = true;
            }
            SpinLockRelease(&raw mut (*s).mutex);
        }

        /*
         * Track if we're going to update slot's last_saved_restart_lsn. We
         * need this to know if we need to recompute the required LSN.
         */
        if (*s).last_saved_restart_lsn != (*s).data.restart_lsn {
            last_saved_restart_lsn_updated = true;
        }

        SaveSlotToPath(s, path.as_ptr(), LOG);
        i += 1;
    }
    LWLockRelease(ReplicationSlotAllocationLock());

    /*
     * Recompute the required LSN if SaveSlotToPath() updated
     * last_saved_restart_lsn for any slot.
     */
    if last_saved_restart_lsn_updated {
        ReplicationSlotsComputeRequiredLSN();
    }
}

/*
 * Load all replication slots from disk into memory at server startup. This
 * needs to be run before we start crash recovery.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StartupReplicationSlots() {
    pg_func!(StartupReplicationSlots);
    let replication_dir: *mut DIR;
    let mut replication_de: *mut dirent;

    elog!(DEBUG1, "starting up replication slots");

    /* restore all slots by iterating over all on-disk entries */
    replication_dir = AllocateDir(PG_REPLSLOT_DIR.as_ptr());
    loop {
        replication_de = ReadDir(replication_dir, PG_REPLSLOT_DIR.as_ptr());
        if replication_de.is_null() {
            break;
        }
        /* uninitialized in the C; snprintf() fills it */
        let mut path: [c_char; MAXPGPATH as usize + SIZEOF_PG_REPLSLOT_DIR] =
            [0; MAXPGPATH as usize + SIZEOF_PG_REPLSLOT_DIR];
        let de_type: PGFileType;

        if strcmp((*replication_de).d_name.as_ptr(), c".".as_ptr()) == 0
            || strcmp((*replication_de).d_name.as_ptr(), c"..".as_ptr()) == 0
        {
            continue;
        }

        snprintf!(
            path.as_mut_ptr(),
            size_of::<[c_char; MAXPGPATH as usize + SIZEOF_PG_REPLSLOT_DIR]>(),
            "%s/%s",
            PG_REPLSLOT_DIR.as_ptr(),
            (*replication_de).d_name.as_ptr()
        );
        de_type = get_dirent_type(path.as_ptr(), replication_de, false, DEBUG1);

        /* we're only creating directories here, skip if it's not our's */
        if de_type != PGFILETYPE_ERROR && de_type != PGFILETYPE_DIR {
            continue;
        }

        /* we crashed while a slot was being setup or deleted, clean up */
        if pg_str_endswith((*replication_de).d_name.as_ptr(), c".tmp".as_ptr()) {
            if !rmtree(path.as_ptr(), true) {
                ereport!(
                    WARNING,
                    errmsg!("could not remove directory \"%s\"", path.as_ptr())
                );
                continue;
            }
            fsync_fname(PG_REPLSLOT_DIR.as_ptr(), true);
            continue;
        }

        /* looks like a slot in a normal state, restore */
        RestoreSlotFromDisk((*replication_de).d_name.as_ptr());
    }
    FreeDir(replication_dir);

    /* currently no slots exist, we're done. */
    if max_replication_slots + max_repack_replication_slots <= 0 {
        return;
    }

    /* Now that we have recovered all the data, compute replication xmin */
    ReplicationSlotsComputeRequiredXmin(false);
    ReplicationSlotsComputeRequiredLSN();
}

/* ----
 * Manipulation of on-disk state of replication slots
 *
 * NB: none of the routines below should take any notice whether a slot is the
 * current one or not, that's all handled a layer above.
 * ----
 */
unsafe fn CreateSlotOnDisk(slot: *mut ReplicationSlot) {
    pg_func!(CreateSlotOnDisk);
    /* uninitialized in the C; sprintf() fills them */
    let mut tmppath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut st: stat = zeroed(); /* uninitialized in the C; stat() fills it */

    /*
     * No need to take out the io_in_progress_lock, nobody else can see this
     * slot yet, so nobody else will write. We're reusing SaveSlotToPath which
     * takes out the lock, if we'd take the lock here, we'd deadlock.
     */

    sprintf!(
        path.as_mut_ptr(),
        "%s/%s",
        PG_REPLSLOT_DIR.as_ptr(),
        NameStr(&raw const (*slot).data.name)
    );
    sprintf!(
        tmppath.as_mut_ptr(),
        "%s/%s.tmp",
        PG_REPLSLOT_DIR.as_ptr(),
        NameStr(&raw const (*slot).data.name)
    );

    /*
     * It's just barely possible that some previous effort to create or drop a
     * slot with this name left a temp directory lying around. If that seems
     * to be the case, try to remove it.  If the rmtree() fails, we'll error
     * out at the MakePGDirectory() below, so we don't bother checking
     * success.
     */
    if stat(tmppath.as_ptr(), &raw mut st) == 0 && S_ISDIR(st.st_mode) != 0 {
        rmtree(tmppath.as_ptr(), true);
    }

    /* Create and fsync the temporary slot directory. */
    if MakePGDirectory(tmppath.as_ptr()) < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not create directory \"%s\": %m", tmppath.as_ptr())
        );
    }
    fsync_fname(tmppath.as_ptr(), true);

    /* Write the actual state file. */
    (*slot).dirty = true; /* signal that we really need to write */
    SaveSlotToPath(slot, tmppath.as_ptr(), ERROR);

    /* Rename the directory into place. */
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

    /*
     * If we'd now fail - really unlikely - we wouldn't know whether this slot
     * would persist after an OS crash or not - so, force a restart. The
     * restart would try to fsync this again till it works.
     */
    START_CRIT_SECTION();

    fsync_fname(path.as_ptr(), true);
    fsync_fname(PG_REPLSLOT_DIR.as_ptr(), true);

    END_CRIT_SECTION();
}

/*
 * Shared functionality between saving and creating a replication slot.
 */
unsafe fn SaveSlotToPath(slot: *mut ReplicationSlot, dir: *const c_char, elevel: c_int) {
    pg_func!(SaveSlotToPath);
    /* uninitialized in the C; sprintf() fills them */
    let mut tmppath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let fd: c_int;
    /* uninitialized in the C, which memsets it below before any use */
    let mut cp: ReplicationSlotOnDisk = zeroed();
    let was_dirty: bool;

    /* first check whether there's something to write out */
    SpinLockAcquire(&raw mut (*slot).mutex);
    was_dirty = (*slot).dirty;
    (*slot).just_dirtied = false;
    SpinLockRelease(&raw mut (*slot).mutex);

    /* and don't do anything if there's nothing to write */
    if !was_dirty {
        return;
    }

    LWLockAcquire(&raw mut (*slot).io_in_progress_lock, LW_EXCLUSIVE);

    /* silence valgrind :( */
    memset(
        (&raw mut cp).cast::<c_void>(),
        0,
        size_of::<ReplicationSlotOnDisk>(),
    );

    sprintf!(tmppath.as_mut_ptr(), "%s/state.tmp", dir);
    sprintf!(path.as_mut_ptr(), "%s/state", dir);

    fd = OpenTransientFile(tmppath.as_ptr(), O_CREAT | O_EXCL | O_WRONLY | PG_BINARY);
    if fd < 0 {
        /*
         * If not an ERROR, then release the lock before returning.  In case
         * of an ERROR, the error recovery path automatically releases the
         * lock, but no harm in explicitly releasing even in that case.  Note
         * that LWLockRelease() could affect errno.
         */
        let save_errno: c_int = *errno();

        LWLockRelease(&raw mut (*slot).io_in_progress_lock);
        *errno() = save_errno;
        ereport!(
            elevel,
            errcode_for_file_access(),
            errmsg!("could not create file \"%s\": %m", tmppath.as_ptr())
        );
        return;
    }

    cp.magic = SLOT_MAGIC as uint32;
    INIT_CRC32C(&raw mut cp.checksum);
    cp.version = SLOT_VERSION as uint32;
    cp.length = ReplicationSlotOnDiskV2Size as uint32;

    SpinLockAcquire(&raw mut (*slot).mutex);

    memcpy(
        (&raw mut cp.slotdata).cast::<c_void>(),
        (&raw const (*slot).data).cast::<c_void>(),
        size_of::<ReplicationSlotPersistentData>(),
    );

    SpinLockRelease(&raw mut (*slot).mutex);

    COMP_CRC32C(
        &raw mut cp.checksum,
        (&raw const cp)
            .cast::<c_char>()
            .add(ReplicationSlotOnDiskNotChecksummedSize),
        ReplicationSlotOnDiskChecksummedSize,
    );
    FIN_CRC32C(&raw mut cp.checksum);

    *errno() = 0;
    pgstat_report_wait_start(WAIT_EVENT_REPLICATION_SLOT_WRITE as uint32);
    /* (the ssize_t result is converted to size_t for the comparison) */
    if write(
        fd,
        (&raw const cp).cast::<c_void>(),
        size_of::<ReplicationSlotOnDisk>(),
    ) as usize
        != size_of::<ReplicationSlotOnDisk>()
    {
        let save_errno: c_int = *errno();

        pgstat_report_wait_end();
        CloseTransientFile(fd);
        unlink(tmppath.as_ptr());
        LWLockRelease(&raw mut (*slot).io_in_progress_lock);

        /* if write didn't set errno, assume problem is no disk space */
        *errno() = if save_errno != 0 { save_errno } else { ENOSPC };
        ereport!(
            elevel,
            errcode_for_file_access(),
            errmsg!("could not write to file \"%s\": %m", tmppath.as_ptr())
        );
        return;
    }
    pgstat_report_wait_end();

    /* fsync the temporary file */
    pgstat_report_wait_start(WAIT_EVENT_REPLICATION_SLOT_SYNC as uint32);
    if pg_fsync(fd) != 0 {
        let save_errno: c_int = *errno();

        pgstat_report_wait_end();
        CloseTransientFile(fd);
        unlink(tmppath.as_ptr());
        LWLockRelease(&raw mut (*slot).io_in_progress_lock);

        *errno() = save_errno;
        ereport!(
            elevel,
            errcode_for_file_access(),
            errmsg!("could not fsync file \"%s\": %m", tmppath.as_ptr())
        );
        return;
    }
    pgstat_report_wait_end();

    if CloseTransientFile(fd) != 0 {
        let save_errno: c_int = *errno();

        unlink(tmppath.as_ptr());
        LWLockRelease(&raw mut (*slot).io_in_progress_lock);

        *errno() = save_errno;
        ereport!(
            elevel,
            errcode_for_file_access(),
            errmsg!("could not close file \"%s\": %m", tmppath.as_ptr())
        );
        return;
    }

    /* rename to permanent file, fsync file and directory */
    if rename(tmppath.as_ptr(), path.as_ptr()) != 0 {
        let save_errno: c_int = *errno();

        unlink(tmppath.as_ptr());
        LWLockRelease(&raw mut (*slot).io_in_progress_lock);

        *errno() = save_errno;
        ereport!(
            elevel,
            errcode_for_file_access(),
            errmsg!(
                "could not rename file \"%s\" to \"%s\": %m",
                tmppath.as_ptr(),
                path.as_ptr()
            )
        );
        return;
    }

    /*
     * Check CreateSlotOnDisk() for the reasoning of using a critical section.
     */
    START_CRIT_SECTION();

    fsync_fname(path.as_ptr(), false);
    fsync_fname(dir, true);
    fsync_fname(PG_REPLSLOT_DIR.as_ptr(), true);

    END_CRIT_SECTION();

    /*
     * Successfully wrote, unset dirty bit, unless somebody dirtied again
     * already and remember the confirmed_flush LSN value.
     */
    SpinLockAcquire(&raw mut (*slot).mutex);
    if !(*slot).just_dirtied {
        (*slot).dirty = false;
    }
    (*slot).last_saved_confirmed_flush = cp.slotdata.confirmed_flush;
    (*slot).last_saved_restart_lsn = cp.slotdata.restart_lsn;
    SpinLockRelease(&raw mut (*slot).mutex);

    LWLockRelease(&raw mut (*slot).io_in_progress_lock);
}

/*
 * Load a single slot from disk into memory.
 */
unsafe fn RestoreSlotFromDisk(name: *const c_char) {
    pg_func!(RestoreSlotFromDisk);
    /* uninitialized in the C; the reads below fill it */
    let mut cp: ReplicationSlotOnDisk = zeroed();
    let mut i: c_int;
    /* uninitialized in the C; sprintf() fills them */
    let mut slotdir: [c_char; MAXPGPATH as usize + SIZEOF_PG_REPLSLOT_DIR] =
        [0; MAXPGPATH as usize + SIZEOF_PG_REPLSLOT_DIR];
    let mut path: [c_char; MAXPGPATH as usize + SIZEOF_PG_REPLSLOT_DIR + 10] =
        [0; MAXPGPATH as usize + SIZEOF_PG_REPLSLOT_DIR + 10];
    let fd: c_int;
    let mut restored: bool = false;
    let mut readBytes: c_int;
    let mut checksum: pg_crc32c = 0; /* uninitialized in the C */
    let mut now: TimestampTz = 0;

    /* no need to lock here, no concurrent access allowed yet */

    /* delete temp file if it exists */
    sprintf!(
        slotdir.as_mut_ptr(),
        "%s/%s",
        PG_REPLSLOT_DIR.as_ptr(),
        name
    );
    sprintf!(path.as_mut_ptr(), "%s/state.tmp", slotdir.as_ptr());
    if unlink(path.as_ptr()) < 0 && *errno() != ENOENT {
        ereport!(
            PANIC,
            errcode_for_file_access(),
            errmsg!("could not remove file \"%s\": %m", path.as_ptr())
        );
    }

    sprintf!(path.as_mut_ptr(), "%s/state", slotdir.as_ptr());

    elog!(
        DEBUG1,
        "restoring replication slot from \"%s\"",
        path.as_ptr()
    );

    /* on some operating systems fsyncing a file requires O_RDWR */
    fd = OpenTransientFile(path.as_ptr(), O_RDWR | PG_BINARY);

    /*
     * We do not need to handle this as we are rename()ing the directory into
     * place only after we fsync()ed the state file.
     */
    if fd < 0 {
        ereport!(
            PANIC,
            errcode_for_file_access(),
            errmsg!("could not open file \"%s\": %m", path.as_ptr())
        );
    }

    /*
     * Sync state file before we're reading from it. We might have crashed
     * while it wasn't synced yet and we shouldn't continue on that basis.
     */
    pgstat_report_wait_start(WAIT_EVENT_REPLICATION_SLOT_RESTORE_SYNC as uint32);
    if pg_fsync(fd) != 0 {
        ereport!(
            PANIC,
            errcode_for_file_access(),
            errmsg!("could not fsync file \"%s\": %m", path.as_ptr())
        );
    }
    pgstat_report_wait_end();

    /* Also sync the parent directory */
    START_CRIT_SECTION();
    fsync_fname(slotdir.as_ptr(), true);
    END_CRIT_SECTION();

    /* read part of statefile that's guaranteed to be version independent */
    pgstat_report_wait_start(WAIT_EVENT_REPLICATION_SLOT_READ as uint32);
    /* (the ssize_t result is converted to the int readBytes) */
    readBytes = read(
        fd,
        (&raw mut cp).cast::<c_void>(),
        ReplicationSlotOnDiskConstantSize,
    ) as c_int;
    pgstat_report_wait_end();
    /* (the int readBytes is converted to size_t for the comparison) */
    if readBytes as usize != ReplicationSlotOnDiskConstantSize {
        if readBytes < 0 {
            ereport!(
                PANIC,
                errcode_for_file_access(),
                errmsg!("could not read file \"%s\": %m", path.as_ptr())
            );
        } else {
            ereport!(
                PANIC,
                errcode(ERRCODE_DATA_CORRUPTED),
                errmsg!(
                    "could not read file \"%s\": read %d of %zu",
                    path.as_ptr(),
                    readBytes,
                    ReplicationSlotOnDiskConstantSize as Size
                )
            );
        }
    }

    /* verify magic */
    /* (the int SLOT_MAGIC is converted to uint32 for the comparison) */
    if cp.magic != SLOT_MAGIC as uint32 {
        ereport!(
            PANIC,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!(
                "replication slot file \"%s\" has wrong magic number: %u instead of %u",
                path.as_ptr(),
                cp.magic,
                SLOT_MAGIC as c_uint
            )
        );
    }

    /* verify version */
    if cp.version != SLOT_VERSION as uint32 {
        ereport!(
            PANIC,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!(
                "replication slot file \"%s\" has unsupported version %u",
                path.as_ptr(),
                cp.version
            )
        );
    }

    /* boundary check on length */
    /* (the uint32 length is converted to size_t for the comparison) */
    if cp.length as usize != ReplicationSlotOnDiskV2Size {
        ereport!(
            PANIC,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!(
                "replication slot file \"%s\" has corrupted length %u",
                path.as_ptr(),
                cp.length
            )
        );
    }

    /* Now that we know the size, read the entire file */
    pgstat_report_wait_start(WAIT_EVENT_REPLICATION_SLOT_READ as uint32);
    readBytes = read(
        fd,
        (&raw mut cp)
            .cast::<c_char>()
            .add(ReplicationSlotOnDiskConstantSize)
            .cast::<c_void>(),
        cp.length as usize,
    ) as c_int;
    pgstat_report_wait_end();
    /* (the int readBytes is converted to uint32 for the comparison) */
    if readBytes as uint32 != cp.length {
        if readBytes < 0 {
            ereport!(
                PANIC,
                errcode_for_file_access(),
                errmsg!("could not read file \"%s\": %m", path.as_ptr())
            );
        } else {
            ereport!(
                PANIC,
                errcode(ERRCODE_DATA_CORRUPTED),
                errmsg!(
                    "could not read file \"%s\": read %d of %zu",
                    path.as_ptr(),
                    readBytes,
                    cp.length as Size
                )
            );
        }
    }

    if CloseTransientFile(fd) != 0 {
        ereport!(
            PANIC,
            errcode_for_file_access(),
            errmsg!("could not close file \"%s\": %m", path.as_ptr())
        );
    }

    /* now verify the CRC */
    INIT_CRC32C(&raw mut checksum);
    COMP_CRC32C(
        &raw mut checksum,
        (&raw const cp)
            .cast::<c_char>()
            .add(ReplicationSlotOnDiskNotChecksummedSize),
        ReplicationSlotOnDiskChecksummedSize,
    );
    FIN_CRC32C(&raw mut checksum);

    if !EQ_CRC32C(checksum, cp.checksum) {
        ereport!(
            PANIC,
            errmsg!(
                "checksum mismatch for replication slot file \"%s\": is %u, should be %u",
                path.as_ptr(),
                checksum,
                cp.checksum
            )
        );
    }

    /*
     * If we crashed with an ephemeral slot active, don't restore but delete
     * it.
     */
    if cp.slotdata.persistency != RS_PERSISTENT {
        if !rmtree(slotdir.as_ptr(), true) {
            ereport!(
                WARNING,
                errmsg!("could not remove directory \"%s\"", slotdir.as_ptr())
            );
        }
        fsync_fname(PG_REPLSLOT_DIR.as_ptr(), true);
        return;
    }

    /*
     * Verify that requirements for the specific slot type are met. That's
     * important because if these aren't met we're not guaranteed to retain
     * all the necessary resources for the slot.
     *
     * NB: We have to do so *after* the above checks for ephemeral slots,
     * because otherwise a slot that shouldn't exist anymore could prevent
     * restarts.
     *
     * NB: Changing the requirements here also requires adapting
     * CheckSlotRequirements() and CheckLogicalDecodingRequirements().
     */
    if cp.slotdata.database != InvalidOid {
        /* (the WalLevel constant is converted to int for the comparison) */
        if wal_level < WAL_LEVEL_REPLICA as c_int {
            ereport!(
                FATAL,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "logical replication slot \"%s\" exists, but \"wal_level\" < \"replica\"",
                    NameStr(&raw const cp.slotdata.name)
                ),
                errhint!("Change \"wal_level\" to be \"replica\" or higher.")
            );
        }

        /*
         * In standby mode, the hot standby must be enabled. This check is
         * necessary to ensure logical slots are invalidated when they become
         * incompatible due to insufficient wal_level. Otherwise, if the
         * primary reduces effective_wal_level < logical while hot standby is
         * disabled, primary disable logical decoding while hot standby is
         * disabled, logical slots would remain valid even after promotion.
         */
        if StandbyMode && !EnableHotStandby {
            ereport!(
                FATAL,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "logical replication slot \"%s\" exists on the standby, but \"hot_standby\" = \"off\"",
                    NameStr(&raw const cp.slotdata.name)
                ),
                errhint!("Change \"hot_standby\" to be \"on\".")
            );
        }
    } else if wal_level < WAL_LEVEL_REPLICA as c_int {
        ereport!(
            FATAL,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "physical replication slot \"%s\" exists, but \"wal_level\" < \"replica\"",
                NameStr(&raw const cp.slotdata.name)
            ),
            errhint!("Change \"wal_level\" to be \"replica\" or higher.")
        );
    }

    /*
     * Nothing can be active yet, don't lock anything.  Note we iterate up to
     * max_replication_slots instead of adding max_repack_replication_slots as
     * in all other places, because we must enforce the GUC value in case
     * there were more slots before the shutdown than what it is set up to
     * now.
     */
    i = 0;
    while i < max_replication_slots {
        let slot: *mut ReplicationSlot;

        slot = replication_slot(i);

        if (*slot).in_use {
            i += 1;
            continue;
        }

        /* restore the entire set of persistent data */
        memcpy(
            (&raw mut (*slot).data).cast::<c_void>(),
            (&raw const cp.slotdata).cast::<c_void>(),
            size_of::<ReplicationSlotPersistentData>(),
        );

        /* initialize in memory state */
        (*slot).effective_xmin = cp.slotdata.xmin;
        (*slot).effective_catalog_xmin = cp.slotdata.catalog_xmin;
        (*slot).last_saved_confirmed_flush = cp.slotdata.confirmed_flush;
        (*slot).last_saved_restart_lsn = cp.slotdata.restart_lsn;

        (*slot).candidate_catalog_xmin = InvalidTransactionId;
        (*slot).candidate_xmin_lsn = InvalidXLogRecPtr as XLogRecPtr;
        (*slot).candidate_restart_lsn = InvalidXLogRecPtr as XLogRecPtr;
        (*slot).candidate_restart_valid = InvalidXLogRecPtr as XLogRecPtr;

        (*slot).in_use = true;
        (*slot).active_proc = INVALID_PROC_NUMBER;

        /*
         * Set the time since the slot has become inactive after loading the
         * slot from the disk into memory. Whoever acquires the slot i.e.
         * makes the slot active will reset it. Use the same inactive_since
         * time for all the slots.
         */
        if now == 0 {
            now = GetCurrentTimestamp();
        }

        ReplicationSlotSetInactiveSince(slot, now, false);

        restored = true;
        break;
    }

    if !restored {
        ereport!(
            FATAL,
            errmsg!("too many replication slots active before shutdown"),
            errhint!("Increase \"max_replication_slots\" and try again.")
        );
    }
}

/*
 * Maps an invalidation reason for a replication slot to
 * ReplicationSlotInvalidationCause.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetSlotInvalidationCause(
    cause_name: *const c_char,
) -> ReplicationSlotInvalidationCause {
    pg_func!(GetSlotInvalidationCause);
    Assert!(!cause_name.is_null());

    /* Search lookup table for the cause having this name */
    let mut i: c_int = 0;
    while i <= RS_INVAL_MAX_CAUSES {
        if strcmp(SlotInvalidationCauses[i as usize].cause_name, cause_name) == 0 {
            return SlotInvalidationCauses[i as usize].cause;
        }
        i += 1;
    }

    Assert!(false);
    RS_INVAL_NONE /* to keep compiler quiet */
}

/*
 * Maps a ReplicationSlotInvalidationCause to the invalidation
 * reason for a replication slot.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetSlotInvalidationCauseName(
    cause: ReplicationSlotInvalidationCause,
) -> *const c_char {
    pg_func!(GetSlotInvalidationCauseName);
    /* Search lookup table for the name of this cause */
    let mut i: c_int = 0;
    while i <= RS_INVAL_MAX_CAUSES {
        if SlotInvalidationCauses[i as usize].cause == cause {
            return SlotInvalidationCauses[i as usize].cause_name;
        }
        i += 1;
    }

    Assert!(false);
    c"none".as_ptr() /* to keep compiler quiet */
}

/*
 * A helper function to validate slots specified in GUC synchronized_standby_slots.
 *
 * The rawname will be parsed, and the result will be saved into *elemlist.
 */
unsafe fn validate_sync_standby_slots(rawname: *mut c_char, elemlist: *mut *mut List) -> bool {
    /* Verify syntax and parse string into a list of identifiers */
    if !SplitIdentifierString(rawname, b',' as c_char, elemlist) {
        GUC_check_errdetail!("List syntax is invalid.");
        return false;
    }

    /* Iterate the list to validate each slot name */
    foreach_ptr!(c_char, name, name__state, *elemlist, {
        let mut err_code: c_int = 0; /* uninitialized in the C */
        let mut err_msg: *mut c_char = null_mut();
        let mut err_hint: *mut c_char = null_mut();

        if !ReplicationSlotValidateNameInternal(
            name,
            false,
            &raw mut err_code,
            &raw mut err_msg,
            &raw mut err_hint,
        ) {
            GUC_check_errcode(err_code);
            GUC_check_errdetail!("%s", err_msg);
            if !err_hint.is_null() {
                GUC_check_errhint!("%s", err_hint);
            }
            return false;
        }
    });

    true
}

/*
 * GUC check_hook for synchronized_standby_slots
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_synchronized_standby_slots(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    let rawname: *mut c_char;
    let mut ptr: *mut c_char;
    let mut elemlist: *mut List = null_mut(); /* uninitialized in the C */
    let mut size: c_int;
    let ok: bool;
    let config: *mut SyncStandbySlotsConfigData;

    if *(*newval) == b'\0' as c_char {
        return true;
    }

    /* Need a modifiable copy of the GUC string */
    rawname = pstrdup(*newval);

    /* Now verify if the specified slots exist and have correct type */
    ok = validate_sync_standby_slots(rawname, &raw mut elemlist);

    if !ok || elemlist.is_null() {
        pfree(rawname.cast::<c_void>());
        list_free(elemlist);
        return ok;
    }

    /* Compute the size required for the SyncStandbySlotsConfigData struct */
    /* (the size_t offsetof is converted to the int size) */
    size = offset_of!(SyncStandbySlotsConfigData, slot_names) as c_int;
    foreach_ptr!(c_char, slot_name, slot_name__state, elemlist, {
        /* size += strlen(slot_name) + 1; computed in size_t, stored as int */
        size = (size as usize).wrapping_add(strlen(slot_name).wrapping_add(1)) as c_int;
    });

    /* GUC extra value must be guc_malloc'd, not palloc'd */
    /* (the int size is converted to the size_t parameter) */
    config = guc_malloc(LOG, size as usize).cast::<SyncStandbySlotsConfigData>();
    if config.is_null() {
        return false;
    }

    /* Transform the data into SyncStandbySlotsConfigData */
    (*config).nslotnames = list_length(elemlist);

    ptr = (&raw mut (*config).slot_names).cast::<c_char>();
    foreach_ptr!(c_char, slot_name, slot_name__state, elemlist, {
        strcpy(ptr, slot_name);
        ptr = ptr.add(strlen(slot_name).wrapping_add(1));
    });

    *extra = config.cast::<c_void>();

    pfree(rawname.cast::<c_void>());
    list_free(elemlist);
    true
}

/*
 * GUC assign_hook for synchronized_standby_slots
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn assign_synchronized_standby_slots(
    newval: *const c_char,
    extra: *mut c_void,
) {
    /*
     * The standby slots may have changed, so we must recompute the oldest
     * LSN.
     */
    ss_oldest_flush_lsn = InvalidXLogRecPtr as XLogRecPtr;

    synchronized_standby_slots_config = extra.cast::<SyncStandbySlotsConfigData>();
}

/*
 * Check if the passed slot_name is specified in the synchronized_standby_slots GUC.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SlotExistsInSyncStandbySlots(slot_name: *const c_char) -> bool {
    let mut standby_slot_name: *const c_char;

    /* Return false if there is no value in synchronized_standby_slots */
    if synchronized_standby_slots_config.is_null() {
        return false;
    }

    /*
     * XXX: We are not expecting this list to be long so a linear search
     * shouldn't hurt but if that turns out not to be true then we can cache
     * this information for each WalSender as well.
     */
    standby_slot_name =
        (&raw const (*synchronized_standby_slots_config).slot_names).cast::<c_char>();
    let mut i: c_int = 0;
    while i < (*synchronized_standby_slots_config).nslotnames {
        if strcmp(standby_slot_name, slot_name) == 0 {
            return true;
        }

        standby_slot_name = standby_slot_name.add(strlen(standby_slot_name).wrapping_add(1));
        i += 1;
    }

    false
}

/*
 * Return true if the slots specified in synchronized_standby_slots have caught up to
 * the given WAL location, false otherwise.
 *
 * The elevel parameter specifies the error level used for logging messages
 * related to slots that do not exist, are invalidated, or are inactive.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StandbySlotsHaveCaughtup(wait_for_lsn: XLogRecPtr, elevel: c_int) -> bool {
    pg_func!(StandbySlotsHaveCaughtup);
    let mut name: *const c_char;
    let mut caught_up_slot_num: c_int = 0;
    let mut min_restart_lsn: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;

    /*
     * Don't need to wait for the standbys to catch up if there is no value in
     * synchronized_standby_slots.
     */
    if synchronized_standby_slots_config.is_null() {
        return true;
    }

    /*
     * Don't need to wait for the standbys to catch up if we are on a standby
     * server, since we do not support syncing slots to cascading standbys.
     */
    if RecoveryInProgress() {
        return true;
    }

    /*
     * Don't need to wait for the standbys to catch up if they are already
     * beyond the specified WAL location.
     */
    if XLogRecPtrIsValid(ss_oldest_flush_lsn) && ss_oldest_flush_lsn >= wait_for_lsn {
        return true;
    }

    /*
     * To prevent concurrent slot dropping and creation while filtering the
     * slots, take the ReplicationSlotControlLock outside of the loop.
     */
    LWLockAcquire(ReplicationSlotControlLock(), LW_SHARED);

    name = (&raw const (*synchronized_standby_slots_config).slot_names).cast::<c_char>();
    let mut i: c_int = 0;
    while i < (*synchronized_standby_slots_config).nslotnames {
        let restart_lsn: XLogRecPtr;
        let invalidated: bool;
        let inactive: bool;
        let slot: *mut ReplicationSlot;

        slot = SearchNamedReplicationSlot(name, false);

        /*
         * If a slot name provided in synchronized_standby_slots does not
         * exist, report a message and exit the loop.
         */
        if slot.is_null() {
            ereport!(
                elevel,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "replication slot \"%s\" specified in parameter \"%s\" does not exist",
                    name,
                    c"synchronized_standby_slots".as_ptr()
                ),
                errdetail!(
                    "Logical replication is waiting on the standby associated with replication slot \"%s\".",
                    name
                ),
                errhint!(
                    "Create the replication slot \"%s\" or amend parameter \"%s\".",
                    name,
                    c"synchronized_standby_slots".as_ptr()
                )
            );
            break;
        }

        /* Same as above: if a slot is not physical, exit the loop. */
        if SlotIsLogical(slot) {
            ereport!(
                elevel,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "cannot specify logical replication slot \"%s\" in parameter \"%s\"",
                    name,
                    c"synchronized_standby_slots".as_ptr()
                ),
                errdetail!(
                    "Logical replication is waiting for correction on replication slot \"%s\".",
                    name
                ),
                errhint!(
                    "Remove the logical replication slot \"%s\" from parameter \"%s\".",
                    name,
                    c"synchronized_standby_slots".as_ptr()
                )
            );
            break;
        }

        SpinLockAcquire(&raw mut (*slot).mutex);
        restart_lsn = (*slot).data.restart_lsn;
        invalidated = (*slot).data.invalidated != RS_INVAL_NONE;
        inactive = (*slot).active_proc == INVALID_PROC_NUMBER;
        SpinLockRelease(&raw mut (*slot).mutex);

        if invalidated {
            /* Specified physical slot has been invalidated */
            ereport!(
                elevel,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "physical replication slot \"%s\" specified in parameter \"%s\" has been invalidated",
                    name,
                    c"synchronized_standby_slots".as_ptr()
                ),
                errdetail!(
                    "Logical replication is waiting on the standby associated with replication slot \"%s\".",
                    name
                ),
                errhint!(
                    "Drop and recreate the replication slot \"%s\", or amend parameter \"%s\".",
                    name,
                    c"synchronized_standby_slots".as_ptr()
                )
            );
            break;
        }

        if !XLogRecPtrIsValid(restart_lsn) || restart_lsn < wait_for_lsn {
            /* Log a message if no active_pid for this physical slot */
            if inactive {
                ereport!(
                    elevel,
                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                    errmsg!(
                        "replication slot \"%s\" specified in parameter \"%s\" does not have active_pid",
                        name,
                        c"synchronized_standby_slots".as_ptr()
                    ),
                    errdetail!(
                        "Logical replication is waiting on the standby associated with replication slot \"%s\".",
                        name
                    ),
                    errhint!(
                        "Start the standby associated with the replication slot \"%s\", or amend parameter \"%s\".",
                        name,
                        c"synchronized_standby_slots".as_ptr()
                    )
                );
            }

            /* Continue if the current slot hasn't caught up. */
            break;
        }

        Assert!(restart_lsn >= wait_for_lsn);

        if !XLogRecPtrIsValid(min_restart_lsn) || min_restart_lsn > restart_lsn {
            min_restart_lsn = restart_lsn;
        }

        caught_up_slot_num += 1;

        name = name.add(strlen(name).wrapping_add(1));
        i += 1;
    }

    LWLockRelease(ReplicationSlotControlLock());

    /*
     * Return false if not all the standbys have caught up to the specified
     * WAL location.
     */
    if caught_up_slot_num != (*synchronized_standby_slots_config).nslotnames {
        return false;
    }

    /* The ss_oldest_flush_lsn must not retreat. */
    Assert!(!XLogRecPtrIsValid(ss_oldest_flush_lsn) || min_restart_lsn >= ss_oldest_flush_lsn);

    ss_oldest_flush_lsn = min_restart_lsn;

    true
}

/*
 * Wait for physical standbys to confirm receiving the given lsn.
 *
 * Used by logical decoding SQL functions. It waits for physical standbys
 * corresponding to the physical slots specified in the synchronized_standby_slots GUC.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WaitForStandbyConfirmation(wait_for_lsn: XLogRecPtr) {
    /*
     * Don't need to wait for the standby to catch up if the current acquired
     * slot is not a logical failover slot, or there is no value in
     * synchronized_standby_slots.
     */
    if !(*MyReplicationSlot).data.failover || synchronized_standby_slots_config.is_null() {
        return;
    }

    ConditionVariablePrepareToSleep(&raw mut (*WalSndCtl).wal_confirm_rcv_cv);

    loop {
        CHECK_FOR_INTERRUPTS();

        /* ConfigReloadPending is volatile sig_atomic_t in the C */
        if read_volatile(&raw const ConfigReloadPending) != 0 {
            write_volatile(&raw mut ConfigReloadPending, false as sig_atomic_t);
            ProcessConfigFile(PGC_SIGHUP);
        }

        /* Exit if done waiting for every slot. */
        if StandbySlotsHaveCaughtup(wait_for_lsn, WARNING) {
            break;
        }

        /*
         * Wait for the slots in the synchronized_standby_slots to catch up,
         * but use a timeout (1s) so we can also check if the
         * synchronized_standby_slots has been changed.
         */
        ConditionVariableTimedSleep(
            &raw mut (*WalSndCtl).wal_confirm_rcv_cv,
            1000,
            WAIT_EVENT_WAIT_FOR_STANDBY_CONFIRMATION as uint32,
        );
    }

    ConditionVariableCancelSleep();
}
