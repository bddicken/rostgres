/* ----------
 * pgstat.rs
 *	  Infrastructure for the cumulative statistics system.
 *
 * The cumulative statistics system accumulates statistics for different kinds
 * of objects. Some kinds of statistics are collected for a fixed number of
 * objects (most commonly 1), e.g., checkpointer statistics. Other kinds of
 * statistics are collected for a varying number of objects
 * (e.g. relations). See PgStat_KindInfo for a list of currently handled
 * statistics.
 *
 * Statistics are loaded from the filesystem during startup (by the startup
 * process), unless preceded by a crash, in which case all stats are
 * discarded. They are written out by the checkpointer process just before
 * shutting down (if the stats kind allows it), except when shutting down in
 * immediate mode.
 *
 * Fixed-numbered stats are stored in plain (non-dynamic) shared memory.
 *
 * Statistics for variable-numbered objects are stored in dynamic shared
 * memory and can be found via a dshash hashtable. The statistics counters are
 * not part of the dshash entry (PgStatShared_HashEntry) directly, but are
 * separately allocated (PgStatShared_HashEntry->body). The separate
 * allocation allows different kinds of statistics to be stored in the same
 * hashtable without wasting space in PgStatShared_HashEntry.
 *
 * Variable-numbered stats are addressed by PgStat_HashKey while running.  It
 * is not possible to have statistics for an object that cannot be addressed
 * that way at runtime. A wider identifier can be used when serializing to
 * disk (used for replication slot stats).
 *
 * To avoid contention on the shared hashtable, each backend has a
 * backend-local hashtable (pgStatEntryRefHash) in front of the shared
 * hashtable, containing references (PgStat_EntryRef) to shared hashtable
 * entries. The shared hashtable only needs to be accessed when no prior
 * reference is found in the local hashtable. Besides pointing to the
 * shared hashtable entry (PgStatShared_HashEntry) PgStat_EntryRef also
 * contains a pointer to the shared statistics data, as a process-local
 * address, to reduce access costs.
 *
 * The names for structs stored in shared memory are prefixed with
 * PgStatShared instead of PgStat. Each stats entry in shared memory is
 * protected by a dedicated lwlock.
 *
 * Most stats updates are first accumulated locally in each process as pending
 * entries, then later flushed to shared memory (just after commit, or by
 * idle-timeout). This practically eliminates contention on individual stats
 * entries. For most kinds of variable-numbered pending stats data is stored
 * in PgStat_EntryRef->pending. All entries with pending data are in the
 * pgStatPending list. Pending statistics updates are flushed out by
 * pgstat_report_stat().
 *
 * It is possible for external modules to define custom statistics kinds,
 * that can use the same properties as any built-in stats kinds.  Each custom
 * stats kind needs to assign a unique ID to ensure that it does not overlap
 * with other extensions.  In order to reserve a unique stats kind ID, refer
 * to https://wiki.postgresql.org/wiki/CustomCumulativeStats.
 *
 * The behavior of different kinds of statistics is determined by the kind's
 * entry in pgstat_kind_builtin_infos for all the built-in statistics kinds
 * defined, and pgstat_kind_custom_infos for custom kinds registered at
 * startup by pgstat_register_kind().  See PgStat_KindInfo for details.
 *
 * The consistency of read accesses to statistics can be configured using the
 * stats_fetch_consistency GUC (see config.sgml and monitoring.sgml for the
 * settings). When using PGSTAT_FETCH_CONSISTENCY_CACHE or
 * PGSTAT_FETCH_CONSISTENCY_SNAPSHOT statistics are stored in
 * pgStatLocal.snapshot.
 *
 * To keep things manageable, stats handling is split across several
 * files. Infrastructure pieces are in:
 * - pgstat.c - this file, to tie it all together
 * - pgstat_shmem.c - nearly everything dealing with shared memory, including
 *   the maintenance of hashtable entries
 * - pgstat_xact.c - transactional integration, including the transactional
 *   creation and dropping of stats entries
 *
 * Each statistics kind is handled in a dedicated file:
 * - pgstat_archiver.c
 * - pgstat_backend.c
 * - pgstat_bgwriter.c
 * - pgstat_checkpointer.c
 * - pgstat_database.c
 * - pgstat_function.c
 * - pgstat_io.c
 * - pgstat_lock.c
 * - pgstat_relation.c
 * - pgstat_replslot.c
 * - pgstat_slru.c
 * - pgstat_subscription.c
 * - pgstat_wal.c
 *
 * Whenever possible infrastructure files should not contain code related to
 * specific kinds of stats.
 *
 *
 * Copyright (c) 2001-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/utils/activity/pgstat.rs
 *
 * Ported from pgstat.c.
 * ----------
 */

use core::ffi::{CStr, c_char, c_int, c_long, c_uint, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::{ENOENT, errno, memcpy, memset, strlen};
use pg_sys::*;

pg_check_decl!(pgstat_restore_stats());
pg_check_decl!(pgstat_discard_stats());
pg_check_decl!(pgstat_before_server_shutdown(_, _));
pg_check_decl!(pgstat_initialize());
pg_check_decl!(pgstat_report_stat(_));
pg_check_decl!(pgstat_force_next_flush());
pg_check_decl!(pgstat_reset_counters());
pg_check_decl!(pgstat_reset(_, _, _));
pg_check_decl!(pgstat_reset_of_kind(_));
pg_check_decl!(pgstat_clear_snapshot());
pg_check_decl!(pgstat_fetch_entry(_, _, _, _));
pg_check_decl!(pgstat_get_stat_snapshot_timestamp(_));
pg_check_decl!(pgstat_have_entry(_, _, _));
pg_check_decl!(pgstat_snapshot_fixed(_));
pg_check_decl!(pgstat_prep_pending_entry(_, _, _, _));
pg_check_decl!(pgstat_fetch_pending_entry(_, _, _));
pg_check_decl!(pgstat_delete_pending_entry(_));
pg_check_decl!(pgstat_get_kind_from_str(_));
pg_check_decl!(pgstat_get_kind_info(_));
pg_check_decl!(pgstat_register_kind(_, _));
#[cfg(USE_ASSERT_CHECKING)]
pg_check_decl!(pgstat_assert_is_up());
pg_check_decl!(assign_stats_fetch_consistency(_, _));

/* ----------
 * Timer definitions.
 *
 * In milliseconds.
 * ----------
 */

/* minimum interval non-forced stats flushes.*/
const PGSTAT_MIN_INTERVAL: c_int = 1000;
/* how long until to block flushing pending stats updates */
const PGSTAT_MAX_INTERVAL: c_int = 60000;
/* when to call pgstat_report_stat() again, even when idle */
const PGSTAT_IDLE_INTERVAL: c_int = 10000;

/* ----------
 * Initial size hints for the hash tables used in statistics.
 * ----------
 */

const PGSTAT_SNAPSHOT_HASH_SIZE: c_int = 512;

/* ---------
 * Identifiers in stats file.
 * ---------
 */
const PGSTAT_FILE_ENTRY_END: c_int = b'E' as c_int; /* end of file */
const PGSTAT_FILE_ENTRY_FIXED: c_int = b'F' as c_int; /* fixed-numbered stats entry */
const PGSTAT_FILE_ENTRY_NAME: c_int = b'N' as c_int; /* stats entry identified by name */
const PGSTAT_FILE_ENTRY_HASH: c_int = b'S' as c_int; /* stats entry identified by
 * PgStat_HashKey */

/* hash table for statistics snapshots entry */
#[repr(C)]
struct PgStat_SnapshotEntry {
    key: PgStat_HashKey,
    status: c_char,    /* for simplehash use */
    data: *mut c_void, /* the stats data itself */
}

/* layout of the C struct (sizeof/offsetof, compiled against the C headers) */
const _: () = assert!(size_of::<PgStat_SnapshotEntry>() == 32);
const _: () = assert!(offset_of!(PgStat_SnapshotEntry, key) == 0);
const _: () = assert!(offset_of!(PgStat_SnapshotEntry, status) == 16);
const _: () = assert!(offset_of!(PgStat_SnapshotEntry, data) == 24);

/* ----------
 * Backend-local Hash Table Definitions
 * ----------
 */

/*
 * for stats snapshot entries
 *
 * #define SH_PREFIX pgstat_snapshot
 * #define SH_ELEMENT_TYPE PgStat_SnapshotEntry
 * #define SH_KEY_TYPE PgStat_HashKey
 * #define SH_KEY key
 * #define SH_HASH_KEY(tb, key) \
 *	pgstat_hash_hash_key(&key, sizeof(PgStat_HashKey), NULL)
 * #define SH_EQUAL(tb, a, b) \
 *	pgstat_cmp_hash_key(&a, &b, sizeof(PgStat_HashKey), NULL) == 0
 * #define SH_SCOPE static inline
 * #define SH_DEFINE
 * #define SH_DECLARE
 * #include "lib/simplehash.h"
 */
struct pgstat_snapshot;

impl SimpleHash for pgstat_snapshot {
    type SH_ELEMENT_TYPE = PgStat_SnapshotEntry;
    type SH_KEY_TYPE = PgStat_HashKey;

    /* SH_STORE_HASH is not defined */
    const SH_STORE_HASH: bool = false;

    const SH_COMPUTE_SIZE_NAME: &'static CStr = c"pgstat_snapshot_compute_size";
    const SH_INSERT_HASH_INTERNAL_NAME: &'static CStr = c"pgstat_snapshot_insert_hash_internal";

    unsafe fn SH_KEY(a: *mut PgStat_SnapshotEntry) -> *mut PgStat_HashKey {
        &raw mut (*a).key
    }

    unsafe fn SH_STATUS_MEMBER(a: *mut PgStat_SnapshotEntry) -> *mut c_char {
        &raw mut (*a).status
    }

    unsafe fn SH_HASH_KEY(_tb: *mut pgstat_snapshot_hash, key: PgStat_HashKey) -> uint32 {
        pgstat_hash_hash_key(
            (&raw const key).cast::<c_void>(),
            size_of::<PgStat_HashKey>(),
            null_mut(),
        )
    }

    unsafe fn SH_EQUAL(
        _tb: *mut pgstat_snapshot_hash,
        a: PgStat_HashKey,
        b: PgStat_HashKey,
    ) -> bool {
        pgstat_cmp_hash_key(
            (&raw const a).cast::<c_void>(),
            (&raw const b).cast::<c_void>(),
            size_of::<PgStat_HashKey>(),
            null_mut(),
        ) == 0
    }

    /* SH_GET_HASH is not defined: SH_STORE_HASH is not */
    unsafe fn SH_GET_HASH(
        _tb: *mut pgstat_snapshot_hash,
        _a: *mut PgStat_SnapshotEntry,
    ) -> *mut uint32 {
        pg_unreachable()
    }
}

/*
 * The template's table type.  pgstat_internal.h declares it as the
 * incomplete struct pgstat_snapshot_hash (PgStat_Snapshot.stats), which
 * bindgen makes an opaque type; this is its definition, as in the C.
 */
type pgstat_snapshot_hash = SH_TYPE<pgstat_snapshot>;

/* the functions of the template that this file calls, by their C names */
unsafe fn pgstat_snapshot_create(
    ctx: MemoryContext,
    nelements: uint32,
    private_data: *mut c_void,
) -> *mut pgstat_snapshot_hash {
    SH_CREATE(ctx, nelements, private_data)
}

unsafe fn pgstat_snapshot_insert(
    tb: *mut pgstat_snapshot_hash,
    key: PgStat_HashKey,
    found: *mut bool,
) -> *mut PgStat_SnapshotEntry {
    SH_INSERT(tb, key, found)
}

unsafe fn pgstat_snapshot_lookup(
    tb: *mut pgstat_snapshot_hash,
    key: PgStat_HashKey,
) -> *mut PgStat_SnapshotEntry {
    SH_LOOKUP(tb, key)
}

/* pgStatLocal.snapshot.stats, as the template's type */
#[inline(always)]
unsafe fn snapshot_stats() -> *mut pgstat_snapshot_hash {
    pgStatLocal.snapshot.stats.cast::<pgstat_snapshot_hash>()
}

/* ----------
 * Local function forward declarations
 * ----------
 *
 * static void pgstat_write_statsfile(void);
 * static void pgstat_read_statsfile(void);
 *
 * static void pgstat_init_snapshot_fixed(void);
 *
 * static void pgstat_reset_after_failure(void);
 *
 * static bool pgstat_flush_pending_entries(bool nowait);
 *
 * static void pgstat_prep_snapshot(void);
 * static void pgstat_build_snapshot(void);
 * static void pgstat_build_snapshot_fixed(PgStat_Kind kind);
 *
 * static inline bool pgstat_is_kind_valid(PgStat_Kind kind);
 */

/* sizeof(expr): the size of the type a pointer points to */
const fn size_of_pointee<T>(_: *const T) -> usize {
    size_of::<T>()
}

/* ----------
 * GUC parameters
 * ----------
 */

#[unsafe(no_mangle)]
pub static mut pgstat_track_counts: bool = false;
#[unsafe(no_mangle)]
pub static mut pgstat_fetch_consistency: c_int = PGSTAT_FETCH_CONSISTENCY_CACHE as c_int;

/* ----------
 * state shared with pgstat_*.c
 * ----------
 */

/* uninitialized in the C: a tentative definition, so zero */
#[unsafe(no_mangle)]
pub static mut pgStatLocal: PgStat_LocalState = unsafe { zeroed() };

/*
 * Track pending reports for fixed-numbered stats, used by
 * pgstat_report_stat().
 */
#[unsafe(no_mangle)]
pub static mut pgstat_report_fixed: bool = false;

/* the exported variables have the types the headers declare for them */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::pgstat_track_counts,
            &raw mut pgstat_track_counts,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::pgstat_fetch_consistency,
            &raw mut pgstat_fetch_consistency,
        ];
        let _: [*mut PgStat_LocalState; 2] = [&raw mut pg_sys::pgStatLocal, &raw mut pgStatLocal];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::pgstat_report_fixed,
            &raw mut pgstat_report_fixed,
        ];
    }
};

/* ----------
 * Local data
 *
 * NB: There should be only variables related to stats infrastructure here,
 * not for specific kinds of stats.
 * ----------
 */

/*
 * Memory contexts containing the pgStatEntryRefHash table, the
 * pgStatSharedRef entries, and pending data respectively. Mostly to make it
 * easier to track / attribute memory usage.
 */

static mut pgStatPendingContext: MemoryContext = null_mut();

/*
 * Backend local list of PgStat_EntryRef with unflushed pending stats.
 *
 * Newly pending entries should only ever be added to the end of the list,
 * otherwise pgstat_flush_pending_entries() might not see them immediately.
 *
 * DLIST_STATIC_INIT(pgStatPending): {{&(name).head, &(name).head}}
 */
static mut pgStatPending: dlist_head = dlist_head {
    head: dlist_node {
        prev: unsafe { &raw mut pgStatPending.head },
        next: unsafe { &raw mut pgStatPending.head },
    },
};

/*
 * Force the next stats flush to happen regardless of
 * PGSTAT_MIN_INTERVAL. Useful in test scripts.
 */
static mut pgStatForceNextFlush: bool = false;

/*
 * Force-clear existing snapshot before next use when stats_fetch_consistency
 * is changed.
 */
static mut force_stats_snapshot_clear: bool = false;

/*
 * For assertions that check pgstat is not used before initialization / after
 * shutdown.
 */
#[cfg(USE_ASSERT_CHECKING)]
static mut pgstat_is_initialized: bool = false;
#[cfg(USE_ASSERT_CHECKING)]
static mut pgstat_is_shutdown: bool = false;

/*
 * The bit-fields fixed_amount, accessed_across_databases, write_to_file and
 * track_entry_count of PgStat_KindInfo, as bindgen lays them out (bits 0 to
 * 3 of the first byte, counted from the low bit on little-endian targets and
 * from the high bit on big-endian ones).  bindgen's own constructor
 * (new_bitfield_1) cannot be called in a static's initializer; the
 * assertions below check this one against bindgen's getter for every
 * combination of values.
 */
const fn kind_info_bitfield(
    fixed_amount: bool,
    accessed_across_databases: bool,
    write_to_file: bool,
    track_entry_count: bool,
) -> __BindgenBitfieldUnit<[u8; 1]> {
    let bits: [bool; 4] = [
        fixed_amount,
        accessed_across_databases,
        write_to_file,
        track_entry_count,
    ];
    let mut byte: u8 = 0;
    let mut i: usize = 0;
    while i < 4 {
        if bits[i] {
            let bit_index = if cfg!(target_endian = "big") {
                7 - i
            } else {
                i
            };
            byte |= 1 << bit_index;
        }
        i += 1;
    }
    __BindgenBitfieldUnit::new([byte])
}

const _: () = {
    let mut v: usize = 0;
    while v < 16 {
        let (a, b, c, d) = (v & 1 != 0, v & 2 != 0, v & 4 != 0, v & 8 != 0);
        let u = kind_info_bitfield(a, b, c, d);
        assert!((u.get_const::<0, 1>() != 0) == a);
        assert!((u.get_const::<1, 1>() != 0) == b);
        assert!((u.get_const::<2, 1>() != 0) == c);
        assert!((u.get_const::<3, 1>() != 0) == d);
        v += 1;
    }
};

/* sizeof(((T *) 0)->field) */
macro_rules! sizeof_field {
    ($t:ty, $f:ident) => {{
        let m = MaybeUninit::<$t>::uninit();
        size_of_pointee(unsafe { &raw const (*m.as_ptr()).$f })
    }};
}

/*
 * A designated initializer of PgStat_KindInfo leaves the fields it does not
 * name zero (false, 0 or NULL).
 */
const KIND_INFO_ZERO: PgStat_KindInfo = unsafe { zeroed() };

/*
 * The table is a static const in the C.  A Rust static must be Sync, which
 * a struct holding raw pointers is not; nothing ever writes to it.
 */
#[repr(transparent)]
struct PgStat_KindInfos([PgStat_KindInfo; PGSTAT_KIND_BUILTIN_SIZE as usize]);
unsafe impl Sync for PgStat_KindInfos {}

/* the entries below are in the order of the kinds' numbers */
const _: () = {
    assert!(PGSTAT_KIND_INVALID == 0);
    assert!(PGSTAT_KIND_DATABASE == 1);
    assert!(PGSTAT_KIND_RELATION == 2);
    assert!(PGSTAT_KIND_FUNCTION == 3);
    assert!(PGSTAT_KIND_REPLSLOT == 4);
    assert!(PGSTAT_KIND_SUBSCRIPTION == 5);
    assert!(PGSTAT_KIND_BACKEND == 6);
    assert!(PGSTAT_KIND_ARCHIVER == 7);
    assert!(PGSTAT_KIND_BGWRITER == 8);
    assert!(PGSTAT_KIND_CHECKPOINTER == 9);
    assert!(PGSTAT_KIND_IO == 10);
    assert!(PGSTAT_KIND_LOCK == 11);
    assert!(PGSTAT_KIND_SLRU == 12);
    assert!(PGSTAT_KIND_WAL == 13);
    assert!(PGSTAT_KIND_BUILTIN_SIZE == 14);
};

/*
 * The different kinds of built-in statistics.
 *
 * If reasonably possible, handling specific to one kind of stats should go
 * through this abstraction, rather than making more of pgstat.c aware.
 *
 * See comments for struct PgStat_KindInfo for details about the individual
 * fields.
 *
 * XXX: It'd be nicer to define this outside of this file. But there doesn't
 * seem to be a great way of doing that, given the split across multiple
 * files.
 */
static pgstat_kind_builtin_infos: PgStat_KindInfos = PgStat_KindInfos([
    /* [PGSTAT_KIND_INVALID]: not named in the C's initializer, so zero */
    KIND_INFO_ZERO,
    /* stats kinds for variable-numbered objects */

    /* [PGSTAT_KIND_DATABASE] */
    PgStat_KindInfo {
        name: c"database".as_ptr(),

        _bitfield_1: kind_info_bitfield(
            /* fixed_amount */ false,
            /* accessed_across_databases */
            /* so pg_stat_database entries can be seen in all databases */
            true, /* write_to_file */ true, /* track_entry_count */ false,
        ),

        shared_size: size_of::<PgStatShared_Database>() as uint32,
        shared_data_off: offset_of!(PgStatShared_Database, stats) as uint32,
        shared_data_len: sizeof_field!(PgStatShared_Database, stats) as uint32,
        pending_size: size_of::<PgStat_StatDBEntry>() as uint32,

        flush_pending_cb: Some(pgstat_database_flush_cb),
        reset_timestamp_cb: Some(pgstat_database_reset_timestamp_cb),
        ..KIND_INFO_ZERO
    },
    /* [PGSTAT_KIND_RELATION] */
    PgStat_KindInfo {
        name: c"relation".as_ptr(),

        _bitfield_1: kind_info_bitfield(
            /* fixed_amount */ false, /* accessed_across_databases */ false,
            /* write_to_file */ true, /* track_entry_count */ false,
        ),

        shared_size: size_of::<PgStatShared_Relation>() as uint32,
        shared_data_off: offset_of!(PgStatShared_Relation, stats) as uint32,
        shared_data_len: sizeof_field!(PgStatShared_Relation, stats) as uint32,
        pending_size: size_of::<PgStat_TableStatus>() as uint32,

        flush_pending_cb: Some(pgstat_relation_flush_cb),
        delete_pending_cb: Some(pgstat_relation_delete_pending_cb),
        reset_timestamp_cb: Some(pgstat_relation_reset_timestamp_cb),
        ..KIND_INFO_ZERO
    },
    /* [PGSTAT_KIND_FUNCTION] */
    PgStat_KindInfo {
        name: c"function".as_ptr(),

        _bitfield_1: kind_info_bitfield(
            /* fixed_amount */ false, /* accessed_across_databases */ false,
            /* write_to_file */ true, /* track_entry_count */ false,
        ),

        shared_size: size_of::<PgStatShared_Function>() as uint32,
        shared_data_off: offset_of!(PgStatShared_Function, stats) as uint32,
        shared_data_len: sizeof_field!(PgStatShared_Function, stats) as uint32,
        pending_size: size_of::<PgStat_FunctionCounts>() as uint32,

        flush_pending_cb: Some(pgstat_function_flush_cb),
        reset_timestamp_cb: Some(pgstat_function_reset_timestamp_cb),
        ..KIND_INFO_ZERO
    },
    /* [PGSTAT_KIND_REPLSLOT] */
    PgStat_KindInfo {
        name: c"replslot".as_ptr(),

        _bitfield_1: kind_info_bitfield(
            /* fixed_amount */ false, /* accessed_across_databases */ true,
            /* write_to_file */ true, /* track_entry_count */ false,
        ),

        shared_size: size_of::<PgStatShared_ReplSlot>() as uint32,
        shared_data_off: offset_of!(PgStatShared_ReplSlot, stats) as uint32,
        shared_data_len: sizeof_field!(PgStatShared_ReplSlot, stats) as uint32,

        reset_timestamp_cb: Some(pgstat_replslot_reset_timestamp_cb),
        to_serialized_name: Some(pgstat_replslot_to_serialized_name_cb),
        from_serialized_name: Some(pgstat_replslot_from_serialized_name_cb),
        ..KIND_INFO_ZERO
    },
    /* [PGSTAT_KIND_SUBSCRIPTION] */
    PgStat_KindInfo {
        name: c"subscription".as_ptr(),

        _bitfield_1: kind_info_bitfield(
            /* fixed_amount */ false,
            /* accessed_across_databases */
            /* so pg_stat_subscription_stats entries can be seen in all databases */
            true, /* write_to_file */ true, /* track_entry_count */ false,
        ),

        shared_size: size_of::<PgStatShared_Subscription>() as uint32,
        shared_data_off: offset_of!(PgStatShared_Subscription, stats) as uint32,
        shared_data_len: sizeof_field!(PgStatShared_Subscription, stats) as uint32,
        pending_size: size_of::<PgStat_BackendSubEntry>() as uint32,

        flush_pending_cb: Some(pgstat_subscription_flush_cb),
        reset_timestamp_cb: Some(pgstat_subscription_reset_timestamp_cb),
        ..KIND_INFO_ZERO
    },
    /* [PGSTAT_KIND_BACKEND] */
    PgStat_KindInfo {
        name: c"backend".as_ptr(),

        _bitfield_1: kind_info_bitfield(
            /* fixed_amount */ false, /* accessed_across_databases */ true,
            /* write_to_file */ false, /* track_entry_count */ false,
        ),

        shared_size: size_of::<PgStatShared_Backend>() as uint32,
        shared_data_off: offset_of!(PgStatShared_Backend, stats) as uint32,
        shared_data_len: sizeof_field!(PgStatShared_Backend, stats) as uint32,

        flush_static_cb: Some(pgstat_backend_flush_cb),
        reset_timestamp_cb: Some(pgstat_backend_reset_timestamp_cb),
        ..KIND_INFO_ZERO
    },
    /* stats for fixed-numbered (mostly 1) objects */

    /* [PGSTAT_KIND_ARCHIVER] */
    PgStat_KindInfo {
        name: c"archiver".as_ptr(),

        _bitfield_1: kind_info_bitfield(
            /* fixed_amount */ true, /* accessed_across_databases */ false,
            /* write_to_file */ true, /* track_entry_count */ false,
        ),

        snapshot_ctl_off: offset_of!(PgStat_Snapshot, archiver) as uint32,
        shared_ctl_off: offset_of!(PgStat_ShmemControl, archiver) as uint32,
        shared_data_off: offset_of!(PgStatShared_Archiver, stats) as uint32,
        shared_data_len: sizeof_field!(PgStatShared_Archiver, stats) as uint32,

        init_shmem_cb: Some(pgstat_archiver_init_shmem_cb),
        reset_all_cb: Some(pgstat_archiver_reset_all_cb),
        snapshot_cb: Some(pgstat_archiver_snapshot_cb),
        ..KIND_INFO_ZERO
    },
    /* [PGSTAT_KIND_BGWRITER] */
    PgStat_KindInfo {
        name: c"bgwriter".as_ptr(),

        _bitfield_1: kind_info_bitfield(
            /* fixed_amount */ true, /* accessed_across_databases */ false,
            /* write_to_file */ true, /* track_entry_count */ false,
        ),

        snapshot_ctl_off: offset_of!(PgStat_Snapshot, bgwriter) as uint32,
        shared_ctl_off: offset_of!(PgStat_ShmemControl, bgwriter) as uint32,
        shared_data_off: offset_of!(PgStatShared_BgWriter, stats) as uint32,
        shared_data_len: sizeof_field!(PgStatShared_BgWriter, stats) as uint32,

        init_shmem_cb: Some(pgstat_bgwriter_init_shmem_cb),
        reset_all_cb: Some(pgstat_bgwriter_reset_all_cb),
        snapshot_cb: Some(pgstat_bgwriter_snapshot_cb),
        ..KIND_INFO_ZERO
    },
    /* [PGSTAT_KIND_CHECKPOINTER] */
    PgStat_KindInfo {
        name: c"checkpointer".as_ptr(),

        _bitfield_1: kind_info_bitfield(
            /* fixed_amount */ true, /* accessed_across_databases */ false,
            /* write_to_file */ true, /* track_entry_count */ false,
        ),

        snapshot_ctl_off: offset_of!(PgStat_Snapshot, checkpointer) as uint32,
        shared_ctl_off: offset_of!(PgStat_ShmemControl, checkpointer) as uint32,
        shared_data_off: offset_of!(PgStatShared_Checkpointer, stats) as uint32,
        shared_data_len: sizeof_field!(PgStatShared_Checkpointer, stats) as uint32,

        init_shmem_cb: Some(pgstat_checkpointer_init_shmem_cb),
        reset_all_cb: Some(pgstat_checkpointer_reset_all_cb),
        snapshot_cb: Some(pgstat_checkpointer_snapshot_cb),
        ..KIND_INFO_ZERO
    },
    /* [PGSTAT_KIND_IO] */
    PgStat_KindInfo {
        name: c"io".as_ptr(),

        _bitfield_1: kind_info_bitfield(
            /* fixed_amount */ true, /* accessed_across_databases */ false,
            /* write_to_file */ true, /* track_entry_count */ false,
        ),

        snapshot_ctl_off: offset_of!(PgStat_Snapshot, io) as uint32,
        shared_ctl_off: offset_of!(PgStat_ShmemControl, io) as uint32,
        shared_data_off: offset_of!(PgStatShared_IO, stats) as uint32,
        shared_data_len: sizeof_field!(PgStatShared_IO, stats) as uint32,

        flush_static_cb: Some(pgstat_io_flush_cb),
        init_shmem_cb: Some(pgstat_io_init_shmem_cb),
        reset_all_cb: Some(pgstat_io_reset_all_cb),
        snapshot_cb: Some(pgstat_io_snapshot_cb),
        ..KIND_INFO_ZERO
    },
    /* [PGSTAT_KIND_LOCK] */
    PgStat_KindInfo {
        name: c"lock".as_ptr(),

        _bitfield_1: kind_info_bitfield(
            /* fixed_amount */ true, /* accessed_across_databases */ false,
            /* write_to_file */ true, /* track_entry_count */ false,
        ),

        snapshot_ctl_off: offset_of!(PgStat_Snapshot, lock) as uint32,
        shared_ctl_off: offset_of!(PgStat_ShmemControl, lock) as uint32,
        shared_data_off: offset_of!(PgStatShared_Lock, stats) as uint32,
        shared_data_len: sizeof_field!(PgStatShared_Lock, stats) as uint32,

        flush_static_cb: Some(pgstat_lock_flush_cb),
        init_shmem_cb: Some(pgstat_lock_init_shmem_cb),
        reset_all_cb: Some(pgstat_lock_reset_all_cb),
        snapshot_cb: Some(pgstat_lock_snapshot_cb),
        ..KIND_INFO_ZERO
    },
    /* [PGSTAT_KIND_SLRU] */
    PgStat_KindInfo {
        name: c"slru".as_ptr(),

        _bitfield_1: kind_info_bitfield(
            /* fixed_amount */ true, /* accessed_across_databases */ false,
            /* write_to_file */ true, /* track_entry_count */ false,
        ),

        snapshot_ctl_off: offset_of!(PgStat_Snapshot, slru) as uint32,
        shared_ctl_off: offset_of!(PgStat_ShmemControl, slru) as uint32,
        shared_data_off: offset_of!(PgStatShared_SLRU, stats) as uint32,
        shared_data_len: sizeof_field!(PgStatShared_SLRU, stats) as uint32,

        flush_static_cb: Some(pgstat_slru_flush_cb),
        init_shmem_cb: Some(pgstat_slru_init_shmem_cb),
        reset_all_cb: Some(pgstat_slru_reset_all_cb),
        snapshot_cb: Some(pgstat_slru_snapshot_cb),
        ..KIND_INFO_ZERO
    },
    /* [PGSTAT_KIND_WAL] */
    PgStat_KindInfo {
        name: c"wal".as_ptr(),

        _bitfield_1: kind_info_bitfield(
            /* fixed_amount */ true, /* accessed_across_databases */ false,
            /* write_to_file */ true, /* track_entry_count */ false,
        ),

        snapshot_ctl_off: offset_of!(PgStat_Snapshot, wal) as uint32,
        shared_ctl_off: offset_of!(PgStat_ShmemControl, wal) as uint32,
        shared_data_off: offset_of!(PgStatShared_Wal, stats) as uint32,
        shared_data_len: sizeof_field!(PgStatShared_Wal, stats) as uint32,

        init_backend_cb: Some(pgstat_wal_init_backend_cb),
        flush_static_cb: Some(pgstat_wal_flush_cb),
        init_shmem_cb: Some(pgstat_wal_init_shmem_cb),
        reset_all_cb: Some(pgstat_wal_reset_all_cb),
        snapshot_cb: Some(pgstat_wal_snapshot_cb),
        ..KIND_INFO_ZERO
    },
]);

/*
 * Information about custom statistics kinds.
 *
 * These are saved in a different array than the built-in kinds to save
 * in clarity with the initializations.
 *
 * Indexed by PGSTAT_KIND_CUSTOM_MIN, of size PGSTAT_KIND_CUSTOM_SIZE.
 */
static mut pgstat_kind_custom_infos: *mut *const PgStat_KindInfo = null_mut();

/* the kind loops' bounds, int constants converted to PgStat_Kind (uint32) */
const KIND_MIN: PgStat_Kind = PGSTAT_KIND_MIN as PgStat_Kind;
const KIND_MAX: PgStat_Kind = PGSTAT_KIND_MAX as PgStat_Kind;
const KIND_CUSTOM_MIN: PgStat_Kind = PGSTAT_KIND_CUSTOM_MIN as PgStat_Kind;
const KIND_CUSTOM_MAX: PgStat_Kind = PGSTAT_KIND_CUSTOM_MAX as PgStat_Kind;

/* the bit-fields of a PgStat_KindInfo, read through bindgen's raw getters */
#[inline(always)]
unsafe fn fixed_amount(kind_info: *const PgStat_KindInfo) -> bool {
    PgStat_KindInfo::fixed_amount_raw(kind_info)
}

#[inline(always)]
unsafe fn accessed_across_databases(kind_info: *const PgStat_KindInfo) -> bool {
    PgStat_KindInfo::accessed_across_databases_raw(kind_info)
}

#[inline(always)]
unsafe fn write_to_file(kind_info: *const PgStat_KindInfo) -> bool {
    PgStat_KindInfo::write_to_file_raw(kind_info)
}

#[inline(always)]
unsafe fn track_entry_count(kind_info: *const PgStat_KindInfo) -> bool {
    PgStat_KindInfo::track_entry_count_raw(kind_info)
}

/* ------------------------------------------------------------
 * Functions managing the state of the stats system for all backends.
 * ------------------------------------------------------------
 */

/*
 * Read on-disk stats into memory at server start.
 *
 * Should only be called by the startup process or in single user mode.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_restore_stats() {
    pgstat_read_statsfile();
}

/*
 * Remove the stats file.  This is currently used only if WAL recovery is
 * needed after a crash.
 *
 * Should only be called by the startup process or in single user mode.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_discard_stats() {
    pg_func!(pgstat_discard_stats);

    let ret: c_int;

    /* NB: this needs to be done even in single user mode */

    /* First, cleanup the main pgstats file */
    ret = unlink(PGSTAT_STAT_PERMANENT_FILENAME.as_ptr());
    if ret != 0 {
        if *errno() == ENOENT {
            elog!(
                DEBUG2,
                "didn't need to unlink permanent stats file \"%s\" - didn't exist",
                PGSTAT_STAT_PERMANENT_FILENAME.as_ptr()
            );
        } else {
            ereport!(
                LOG,
                errcode_for_file_access(),
                errmsg!(
                    "could not unlink permanent statistics file \"%s\": %m",
                    PGSTAT_STAT_PERMANENT_FILENAME.as_ptr()
                )
            );
        }
    } else {
        ereport!(
            DEBUG2,
            errcode_for_file_access(),
            errmsg_internal!(
                "unlinked permanent statistics file \"%s\"",
                PGSTAT_STAT_PERMANENT_FILENAME.as_ptr()
            )
        );
    }

    /* Finish callbacks, if required */
    let mut kind: PgStat_Kind = KIND_MIN;
    while kind <= KIND_MAX {
        let kind_info: *const PgStat_KindInfo = pgstat_get_kind_info(kind);

        if !kind_info.is_null() && (*kind_info).finish.is_some() {
            (*kind_info).finish.unwrap_unchecked()(STATS_DISCARD);
        }
        kind += 1;
    }

    /*
     * Reset stats contents. This will set reset timestamps of fixed-numbered
     * stats to the current time (no variable stats exist).
     */
    pgstat_reset_after_failure();
}

/*
 * pgstat_before_server_shutdown() needs to be called by exactly one process
 * during regular server shutdowns. Otherwise all stats will be lost.
 *
 * We currently only write out stats for proc_exit(0). We might want to change
 * that at some point... But right now pgstat_discard_stats() would be called
 * during the start after a disorderly shutdown, anyway.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_before_server_shutdown(code: c_int, _arg: Datum) {
    Assert!(!pgStatLocal.shmem.is_null());
    Assert!(!(*pgStatLocal.shmem).is_shutdown);

    /*
     * Stats should only be reported after pgstat_initialize() and before
     * pgstat_shutdown(). This is a convenient point to catch most violations
     * of this rule.
     */
    #[cfg(USE_ASSERT_CHECKING)]
    Assert!(pgstat_is_initialized && !pgstat_is_shutdown);

    /* flush out our own pending changes before writing out */
    pgstat_report_stat(true);

    /*
     * Only write out file during normal shutdown. Don't even signal that
     * we've shutdown during irregular shutdowns, because the shutdown
     * sequence isn't coordinated to ensure this backend shuts down last.
     */
    if code == 0 {
        (*pgStatLocal.shmem).is_shutdown = true;
        pgstat_write_statsfile();
    }
}

/* ------------------------------------------------------------
 * Backend initialization / shutdown functions
 * ------------------------------------------------------------
 */

/*
 * Shut down a single backend's statistics reporting at process exit.
 *
 * Flush out any remaining statistics counts.  Without this, operations
 * triggered during backend exit (such as temp table deletions) won't be
 * counted.
 */
unsafe extern "C" fn pgstat_shutdown_hook(_code: c_int, _arg: Datum) {
    #[cfg(USE_ASSERT_CHECKING)]
    Assert!(!pgstat_is_shutdown);
    Assert!(IsUnderPostmaster || !IsPostmasterEnvironment);

    /*
     * If we got as far as discovering our own database ID, we can flush out
     * what we did so far.  Otherwise, we'd be reporting an invalid database
     * ID, so forget it.  (This means that accesses to pg_database during
     * failed backend starts might never get counted.)
     */
    if OidIsValid(MyDatabaseId) {
        pgstat_report_disconnect(MyDatabaseId);
    }

    pgstat_report_stat(true);

    /* there shouldn't be any pending changes left */
    Assert!(dlist_is_empty(&raw const pgStatPending));
    dlist_init(&raw mut pgStatPending);

    /* drop the backend stats entry */
    if !pgstat_drop_entry(
        PGSTAT_KIND_BACKEND as PgStat_Kind,
        InvalidOid,
        MyProcNumber as uint64,
        false,
    ) {
        pgstat_request_entry_refs_gc();
    }

    pgstat_detach_shmem();

    #[cfg(USE_ASSERT_CHECKING)]
    {
        pgstat_is_shutdown = true;
    }
}

/*
 * Initialize pgstats state, and set up our on-proc-exit hook. Called from
 * BaseInit().
 *
 * NOTE: MyDatabaseId isn't set yet; so the shutdown hook has to be careful.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_initialize() {
    #[cfg(USE_ASSERT_CHECKING)]
    Assert!(!pgstat_is_initialized);

    pgstat_attach_shmem();

    pgstat_init_snapshot_fixed();

    /* Backend initialization callbacks */
    let mut kind: PgStat_Kind = KIND_MIN;
    while kind <= KIND_MAX {
        let kind_info: *const PgStat_KindInfo = pgstat_get_kind_info(kind);

        if kind_info.is_null() || (*kind_info).init_backend_cb.is_none() {
            kind += 1;
            continue;
        }

        (*kind_info).init_backend_cb.unwrap_unchecked()();
        kind += 1;
    }

    /* Set up a process-exit hook to clean up */
    before_shmem_exit(Some(pgstat_shutdown_hook), 0);

    #[cfg(USE_ASSERT_CHECKING)]
    {
        pgstat_is_initialized = true;
    }
}

/* ------------------------------------------------------------
 * Public functions used by backends follow
 * ------------------------------------------------------------
 */

/*
 * Must be called by processes that performs DML: tcop/postgres.c, logical
 * receiver processes, SPI worker, etc. to flush pending statistics updates to
 * shared memory.
 *
 * Unless called with 'force', pending stats updates are flushed happen once
 * per PGSTAT_MIN_INTERVAL (1000ms). When not forced, stats flushes do not
 * block on lock acquisition, except if stats updates have been pending for
 * longer than PGSTAT_MAX_INTERVAL (60000ms).
 *
 * Whenever pending stats updates remain at the end of pgstat_report_stat() a
 * suggested idle timeout is returned. Currently this is always
 * PGSTAT_IDLE_INTERVAL (10000ms). Callers can use the returned time to set up
 * a timeout after which to call pgstat_report_stat(true), but are not
 * required to do so.
 *
 * Note that this is called only when not within a transaction, so it is fair
 * to use transaction stop time as an approximation of current time.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_report_stat(mut force: bool) -> c_long {
    static mut pending_since: TimestampTz = 0;
    static mut last_flush: TimestampTz = 0;
    let mut partial_flush: bool;
    let now: TimestampTz;
    let nowait: bool;

    pgstat_assert_is_up();
    Assert!(!IsTransactionOrTransactionBlock());

    /* "absorb" the forced flush even if there's nothing to flush */
    if pgStatForceNextFlush {
        force = true;
        pgStatForceNextFlush = false;
    }

    /* Don't expend a clock check if nothing to do */
    if dlist_is_empty(&raw const pgStatPending) && !pgstat_report_fixed {
        return 0;
    }

    /*
     * There should never be stats to report once stats are shut down. Can't
     * assert that before the checks above, as there is an unconditional
     * pgstat_report_stat() call in pgstat_shutdown_hook() - which at least
     * the process that ran pgstat_before_server_shutdown() will still call.
     */
    Assert!(!(*pgStatLocal.shmem).is_shutdown);

    if force {
        /*
         * Stats reports are forced either when it's been too long since stats
         * have been reported or in processes that force stats reporting to
         * happen at specific points (including shutdown). In the former case
         * the transaction stop time might be quite old, in the latter it
         * would never get cleared.
         */
        now = GetCurrentTimestamp();
    } else {
        now = GetCurrentTransactionStopTimestamp();

        if pending_since > 0 && TimestampDifferenceExceeds(pending_since, now, PGSTAT_MAX_INTERVAL)
        {
            /* don't keep pending updates longer than PGSTAT_MAX_INTERVAL */
            force = true;
        } else if last_flush > 0
            && !TimestampDifferenceExceeds(last_flush, now, PGSTAT_MIN_INTERVAL)
        {
            /* don't flush too frequently */
            if pending_since == 0 {
                pending_since = now;
            }

            return PGSTAT_IDLE_INTERVAL as c_long;
        }
    }

    pgstat_update_dbstats(now);

    /* don't wait for lock acquisition when !force */
    nowait = !force;

    partial_flush = false;

    /* flush of variable-numbered stats tracked in pending entries list */
    partial_flush |= pgstat_flush_pending_entries(nowait);

    /* flush of other stats kinds */
    if pgstat_report_fixed {
        let mut kind: PgStat_Kind = KIND_MIN;
        while kind <= KIND_MAX {
            let kind_info: *const PgStat_KindInfo = pgstat_get_kind_info(kind);

            if kind_info.is_null() {
                kind += 1;
                continue;
            }
            if (*kind_info).flush_static_cb.is_none() {
                kind += 1;
                continue;
            }

            partial_flush |= (*kind_info).flush_static_cb.unwrap_unchecked()(nowait);
            kind += 1;
        }
    }

    last_flush = now;

    /*
     * If some of the pending stats could not be flushed due to lock
     * contention, let the caller know when to retry.
     */
    if partial_flush {
        /* force should have prevented us from getting here */
        Assert!(!force);

        /* remember since when stats have been pending */
        if pending_since == 0 {
            pending_since = now;
        }

        return PGSTAT_IDLE_INTERVAL as c_long;
    }

    pending_since = 0;
    pgstat_report_fixed = false;

    0
}

/*
 * Force locally pending stats to be flushed during the next
 * pgstat_report_stat() call. This is useful for writing tests.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_force_next_flush() {
    pgStatForceNextFlush = true;
}

/*
 * Only for use by pgstat_reset_counters()
 */
unsafe extern "C" fn match_db_entries(
    entry: *mut PgStatShared_HashEntry,
    _match_data: Datum,
) -> bool {
    (*entry).key.dboid == MyDatabaseId
}

/*
 * Reset counters for our database.
 *
 * Permission checking for this function is managed through the normal
 * GRANT system.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_reset_counters() {
    let ts: TimestampTz = GetCurrentTimestamp();

    pgstat_reset_matching_entries(Some(match_db_entries), ObjectIdGetDatum(MyDatabaseId), ts);
}

/*
 * Reset a single variable-numbered entry.
 *
 * If the stats kind is within a database, also reset the database's
 * stat_reset_timestamp.
 *
 * Permission checking for this function is managed through the normal
 * GRANT system.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_reset(kind: PgStat_Kind, dboid: Oid, objid: uint64) {
    let kind_info: *const PgStat_KindInfo = pgstat_get_kind_info(kind);
    let ts: TimestampTz = GetCurrentTimestamp();

    /* not needed atm, and doesn't make sense with the current signature */
    Assert!(!fixed_amount(pgstat_get_kind_info(kind)));

    /* reset the "single counter" */
    pgstat_reset_entry(kind, dboid, objid, ts);

    if !accessed_across_databases(kind_info) {
        pgstat_reset_database_timestamp(dboid, ts);
    }
}

/*
 * Reset stats for all entries of a kind.
 *
 * Permission checking for this function is managed through the normal
 * GRANT system.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_reset_of_kind(kind: PgStat_Kind) {
    let kind_info: *const PgStat_KindInfo = pgstat_get_kind_info(kind);
    let ts: TimestampTz = GetCurrentTimestamp();

    if fixed_amount(kind_info) {
        (*kind_info).reset_all_cb.unwrap_unchecked()(ts);
    } else {
        pgstat_reset_entries_of_kind(kind, ts);
    }
}

/* ------------------------------------------------------------
 * Fetching of stats
 * ------------------------------------------------------------
 */

/*
 * Discard any data collected in the current transaction.  Any subsequent
 * request will cause new snapshots to be read.
 *
 * This is also invoked during transaction commit or abort to discard
 * the no-longer-wanted snapshot.  Updates of stats_fetch_consistency can
 * cause this routine to be called.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_clear_snapshot() {
    pgstat_assert_is_up();

    memset(
        (&raw mut pgStatLocal.snapshot.fixed_valid).cast::<c_void>(),
        0,
        size_of_pointee(&raw const pgStatLocal.snapshot.fixed_valid) as _,
    );
    memset(
        (&raw mut pgStatLocal.snapshot.custom_valid).cast::<c_void>(),
        0,
        size_of_pointee(&raw const pgStatLocal.snapshot.custom_valid) as _,
    );
    pgStatLocal.snapshot.stats = null_mut();
    pgStatLocal.snapshot.mode = PGSTAT_FETCH_CONSISTENCY_NONE;

    /* Release memory, if any was allocated */
    if !pgStatLocal.snapshot.context.is_null() {
        MemoryContextDelete(pgStatLocal.snapshot.context);

        /* Reset variables */
        pgStatLocal.snapshot.context = null_mut();
    }

    /*
     * Historically the backend_status.c facilities lived in this file, and
     * were reset with the same function. For now keep it that way, and
     * forward the reset request.
     */
    pgstat_clear_backend_activity_snapshot();

    /* Reset this flag, as it may be possible that a cleanup was forced. */
    force_stats_snapshot_clear = false;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_fetch_entry(
    kind: PgStat_Kind,
    dboid: Oid,
    objid: uint64,
    may_free: *mut bool,
) -> *mut c_void {
    let mut key: PgStat_HashKey = zeroed(); /* = {0} */
    let entry_ref: *mut PgStat_EntryRef;
    let stats_data: *mut c_void;
    let kind_info: *const PgStat_KindInfo = pgstat_get_kind_info(kind);

    /* should be called from backends */
    Assert!(IsUnderPostmaster || !IsPostmasterEnvironment);
    Assert!(!fixed_amount(kind_info));

    /*
     * Initialize *may_free to false.  We'll change it to true later if we end
     * up allocating the result in the caller's context and not caching it.
     */
    if !may_free.is_null() {
        *may_free = false;
    }

    pgstat_prep_snapshot();

    key.kind = kind;
    key.dboid = dboid;
    key.objid = objid;

    /* if we need to build a full snapshot, do so */
    if pgstat_fetch_consistency == PGSTAT_FETCH_CONSISTENCY_SNAPSHOT as c_int {
        pgstat_build_snapshot();
    }

    /* if caching is desired, look up in cache */
    if pgstat_fetch_consistency > PGSTAT_FETCH_CONSISTENCY_NONE as c_int {
        /* the C's initializer, never read */
        #[allow(unused_assignments)]
        let mut entry: *mut PgStat_SnapshotEntry = null_mut();

        entry = pgstat_snapshot_lookup(snapshot_stats(), key);

        if !entry.is_null() {
            return (*entry).data;
        }

        /*
         * If we built a full snapshot and the key is not in
         * pgStatLocal.snapshot.stats, there are no matching stats.
         */
        if pgstat_fetch_consistency == PGSTAT_FETCH_CONSISTENCY_SNAPSHOT as c_int {
            return null_mut();
        }
    }

    pgStatLocal.snapshot.mode = pgstat_fetch_consistency as PgStat_FetchConsistency;

    entry_ref = pgstat_get_entry_ref(kind, dboid, objid, false, null_mut());

    if entry_ref.is_null() || (*(*entry_ref).shared_entry).dropped {
        /* create empty entry when using PGSTAT_FETCH_CONSISTENCY_CACHE */
        if pgstat_fetch_consistency == PGSTAT_FETCH_CONSISTENCY_CACHE as c_int {
            /* the C's initializer, never read */
            #[allow(unused_assignments)]
            let mut entry: *mut PgStat_SnapshotEntry = null_mut();
            let mut found: bool = false;

            entry = pgstat_snapshot_insert(snapshot_stats(), key, &raw mut found);
            Assert!(!found);
            (*entry).data = null_mut();
        }
        return null_mut();
    }

    /*
     * Allocate in caller's context for PGSTAT_FETCH_CONSISTENCY_NONE,
     * otherwise we could quickly end up with a fair bit of memory used due to
     * repeated accesses.
     */
    if pgstat_fetch_consistency == PGSTAT_FETCH_CONSISTENCY_NONE as c_int {
        stats_data = palloc((*kind_info).shared_data_len as Size);

        /*
         * Since we allocated the result in the caller's context and aren't
         * caching it, the caller can safely pfree() it.
         */
        if !may_free.is_null() {
            *may_free = true;
        }
    } else {
        stats_data = MemoryContextAlloc(
            pgStatLocal.snapshot.context,
            (*kind_info).shared_data_len as Size,
        );
    }

    let _ = pgstat_lock_entry_shared(entry_ref, false);
    memcpy(
        stats_data,
        pgstat_get_entry_data(kind, (*entry_ref).shared_stats),
        (*kind_info).shared_data_len as _,
    );
    pgstat_unlock_entry(entry_ref);

    if pgstat_fetch_consistency > PGSTAT_FETCH_CONSISTENCY_NONE as c_int {
        /* the C's initializer, never read */
        #[allow(unused_assignments)]
        let mut entry: *mut PgStat_SnapshotEntry = null_mut();
        let mut found: bool = false;

        entry = pgstat_snapshot_insert(snapshot_stats(), key, &raw mut found);
        (*entry).data = stats_data;
    }

    stats_data
}

/*
 * If a stats snapshot has been taken, return the timestamp at which that was
 * done, and set *have_snapshot to true. Otherwise *have_snapshot is set to
 * false.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_get_stat_snapshot_timestamp(
    have_snapshot: *mut bool,
) -> TimestampTz {
    if force_stats_snapshot_clear {
        pgstat_clear_snapshot();
    }

    if pgStatLocal.snapshot.mode == PGSTAT_FETCH_CONSISTENCY_SNAPSHOT {
        *have_snapshot = true;
        return pgStatLocal.snapshot.snapshot_timestamp;
    }

    *have_snapshot = false;

    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_have_entry(kind: PgStat_Kind, dboid: Oid, objid: uint64) -> bool {
    /* fixed-numbered stats always exist */
    if fixed_amount(pgstat_get_kind_info(kind)) {
        return true;
    }

    !pgstat_get_entry_ref(kind, dboid, objid, false, null_mut()).is_null()
}

/*
 * Ensure snapshot for fixed-numbered 'kind' exists.
 *
 * Typically used by the pgstat_fetch_* functions for a kind of stats, before
 * massaging the data into the desired format.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_snapshot_fixed(kind: PgStat_Kind) {
    Assert!(pgstat_is_kind_valid(kind));
    Assert!(fixed_amount(pgstat_get_kind_info(kind)));

    if force_stats_snapshot_clear {
        pgstat_clear_snapshot();
    }

    if pgstat_fetch_consistency == PGSTAT_FETCH_CONSISTENCY_SNAPSHOT as c_int {
        pgstat_build_snapshot();
    } else {
        pgstat_build_snapshot_fixed(kind);
    }

    /* kind is a built-in kind (below 14) or a custom one (24 to 32) here */
    if pgstat_is_kind_builtin(kind) {
        Assert!(pgStatLocal.snapshot.fixed_valid[kind as usize]);
    } else if pgstat_is_kind_custom(kind) {
        Assert!(pgStatLocal.snapshot.custom_valid[(kind - KIND_CUSTOM_MIN) as usize]);
    }
}

unsafe fn pgstat_init_snapshot_fixed() {
    /*
     * Initialize fixed-numbered statistics data in snapshots, only for custom
     * stats kinds.
     */
    let mut kind: PgStat_Kind = KIND_CUSTOM_MIN;
    while kind <= KIND_CUSTOM_MAX {
        let kind_info: *const PgStat_KindInfo = pgstat_get_kind_info(kind);

        if kind_info.is_null() || !fixed_amount(kind_info) {
            kind += 1;
            continue;
        }

        /* kind - PGSTAT_KIND_CUSTOM_MIN is below PGSTAT_KIND_CUSTOM_SIZE */
        pgStatLocal.snapshot.custom_data[(kind - KIND_CUSTOM_MIN) as usize] =
            MemoryContextAlloc(TopMemoryContext, (*kind_info).shared_data_len as Size);
        kind += 1;
    }
}

unsafe fn pgstat_prep_snapshot() {
    if force_stats_snapshot_clear {
        pgstat_clear_snapshot();
    }

    if pgstat_fetch_consistency == PGSTAT_FETCH_CONSISTENCY_NONE as c_int
        || !pgStatLocal.snapshot.stats.is_null()
    {
        return;
    }

    if pgStatLocal.snapshot.context.is_null() {
        pgStatLocal.snapshot.context = AllocSetContextCreate(
            TopMemoryContext,
            c"PgStat Snapshot",
            /* ALLOCSET_SMALL_SIZES */
            ALLOCSET_SMALL_MINSIZE as Size,
            ALLOCSET_SMALL_INITSIZE as Size,
            ALLOCSET_SMALL_MAXSIZE as Size,
        );
    }

    pgStatLocal.snapshot.stats = pgstat_snapshot_create(
        pgStatLocal.snapshot.context,
        PGSTAT_SNAPSHOT_HASH_SIZE as uint32,
        null_mut(),
    )
    .cast::<pg_sys::pgstat_snapshot_hash>();
}

unsafe fn pgstat_build_snapshot() {
    let mut hstat: dshash_seq_status = zeroed(); /* uninitialized in the C */
    let mut p: *mut PgStatShared_HashEntry;

    /* should only be called when we need a snapshot */
    Assert!(pgstat_fetch_consistency == PGSTAT_FETCH_CONSISTENCY_SNAPSHOT as c_int);

    /* snapshot already built */
    if pgStatLocal.snapshot.mode == PGSTAT_FETCH_CONSISTENCY_SNAPSHOT {
        return;
    }

    pgstat_prep_snapshot();

    Assert!((*snapshot_stats()).members == 0);

    pgStatLocal.snapshot.snapshot_timestamp = GetCurrentTimestamp();

    /*
     * Snapshot all variable stats.
     */
    dshash_seq_init(&raw mut hstat, pgStatLocal.shared_hash, false);
    loop {
        p = dshash_seq_next(&raw mut hstat).cast::<PgStatShared_HashEntry>();
        if p.is_null() {
            break;
        }

        let kind: PgStat_Kind = (*p).key.kind;
        let kind_info: *const PgStat_KindInfo = pgstat_get_kind_info(kind);
        let mut found: bool = false;
        let entry: *mut PgStat_SnapshotEntry;
        let stats_data: *mut PgStatShared_Common;

        /*
         * Check if the stats object should be included in the snapshot.
         * Unless the stats kind can be accessed from all databases (e.g.,
         * database stats themselves), we only include stats for the current
         * database or objects not associated with a database (e.g. shared
         * relations).
         */
        if (*p).key.dboid != MyDatabaseId
            && (*p).key.dboid != InvalidOid
            && !accessed_across_databases(kind_info)
        {
            continue;
        }

        if (*p).dropped {
            continue;
        }

        Assert!(pg_atomic_read_u32(&raw mut (*p).refcount) > 0);

        stats_data = dsa_get_address(pgStatLocal.dsa, (*p).body).cast::<PgStatShared_Common>();
        Assert!(!stats_data.is_null());

        entry = pgstat_snapshot_insert(snapshot_stats(), (*p).key, &raw mut found);
        Assert!(!found);

        (*entry).data =
            MemoryContextAlloc(pgStatLocal.snapshot.context, pgstat_get_entry_len(kind));

        /*
         * Acquire the LWLock directly instead of using
         * pg_stat_lock_entry_shared() which requires a reference.
         */
        LWLockAcquire(&raw mut (*stats_data).lock, LW_SHARED);
        memcpy(
            (*entry).data,
            pgstat_get_entry_data(kind, stats_data),
            pgstat_get_entry_len(kind) as _,
        );
        LWLockRelease(&raw mut (*stats_data).lock);
    }
    dshash_seq_term(&raw mut hstat);

    /*
     * Build snapshot of all fixed-numbered stats.
     */
    let mut kind: PgStat_Kind = KIND_MIN;
    while kind <= KIND_MAX {
        let kind_info: *const PgStat_KindInfo = pgstat_get_kind_info(kind);

        if kind_info.is_null() {
            kind += 1;
            continue;
        }
        if !fixed_amount(kind_info) {
            Assert!((*kind_info).snapshot_cb.is_none());
            kind += 1;
            continue;
        }

        pgstat_build_snapshot_fixed(kind);
        kind += 1;
    }

    pgStatLocal.snapshot.mode = PGSTAT_FETCH_CONSISTENCY_SNAPSHOT;
}

unsafe fn pgstat_build_snapshot_fixed(kind: PgStat_Kind) {
    let kind_info: *const PgStat_KindInfo = pgstat_get_kind_info(kind);
    let idx: c_int;
    let valid: *mut bool;

    /* Position in fixed_valid or custom_valid */
    if pgstat_is_kind_builtin(kind) {
        idx = kind as c_int;
        valid = (&raw mut pgStatLocal.snapshot.fixed_valid).cast::<bool>();
    } else {
        idx = kind.wrapping_sub(KIND_CUSTOM_MIN) as c_int;
        valid = (&raw mut pgStatLocal.snapshot.custom_valid).cast::<bool>();
    }

    Assert!(fixed_amount(kind_info));
    Assert!((*kind_info).snapshot_cb.is_some());

    if pgstat_fetch_consistency == PGSTAT_FETCH_CONSISTENCY_NONE as c_int {
        /* rebuild every time */
        *valid.offset(idx as isize) = false;
    } else if *valid.offset(idx as isize) {
        /* in snapshot mode we shouldn't get called again */
        Assert!(pgstat_fetch_consistency == PGSTAT_FETCH_CONSISTENCY_CACHE as c_int);
        return;
    }

    Assert!(!*valid.offset(idx as isize));

    (*kind_info).snapshot_cb.unwrap_unchecked()();

    Assert!(!*valid.offset(idx as isize));
    *valid.offset(idx as isize) = true;
}

/* ------------------------------------------------------------
 * Backend-local pending stats infrastructure
 * ------------------------------------------------------------
 */

/*
 * Returns the appropriate PgStat_EntryRef, preparing it to receive pending
 * stats if not already done.
 *
 * If created_entry is non-NULL, it'll be set to true if the entry is newly
 * created, false otherwise.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_prep_pending_entry(
    kind: PgStat_Kind,
    dboid: Oid,
    objid: uint64,
    created_entry: *mut bool,
) -> *mut PgStat_EntryRef {
    let entry_ref: *mut PgStat_EntryRef;

    /* need to be able to flush out */
    Assert!((*pgstat_get_kind_info(kind)).flush_pending_cb.is_some());

    if unlikely(pgStatPendingContext.is_null()) {
        pgStatPendingContext = AllocSetContextCreate(
            TopMemoryContext,
            c"PgStat Pending",
            /* ALLOCSET_SMALL_SIZES */
            ALLOCSET_SMALL_MINSIZE as Size,
            ALLOCSET_SMALL_INITSIZE as Size,
            ALLOCSET_SMALL_MAXSIZE as Size,
        );
    }

    entry_ref = pgstat_get_entry_ref(kind, dboid, objid, true, created_entry);

    if (*entry_ref).pending.is_null() {
        let entrysize: usize = (*pgstat_get_kind_info(kind)).pending_size as usize;

        Assert!(entrysize != usize::MAX); /* (size_t) -1 */

        (*entry_ref).pending = MemoryContextAllocZero(pgStatPendingContext, entrysize);
        dlist_push_tail(&raw mut pgStatPending, &raw mut (*entry_ref).pending_node);
    }

    entry_ref
}

/*
 * Return an existing stats entry, or NULL.
 *
 * This should only be used for helper function for pgstatfuncs.c - outside of
 * that it shouldn't be needed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_fetch_pending_entry(
    kind: PgStat_Kind,
    dboid: Oid,
    objid: uint64,
) -> *mut PgStat_EntryRef {
    let entry_ref: *mut PgStat_EntryRef;

    entry_ref = pgstat_get_entry_ref(kind, dboid, objid, false, null_mut());

    if entry_ref.is_null() || (*entry_ref).pending.is_null() {
        return null_mut();
    }

    entry_ref
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_delete_pending_entry(entry_ref: *mut PgStat_EntryRef) {
    let kind: PgStat_Kind = (*(*entry_ref).shared_entry).key.kind;
    let kind_info: *const PgStat_KindInfo = pgstat_get_kind_info(kind);
    let pending_data: *mut c_void = (*entry_ref).pending;

    Assert!(!pending_data.is_null());
    /* !fixed_amount stats should be handled explicitly */
    Assert!(!fixed_amount(pgstat_get_kind_info(kind)));

    if (*kind_info).delete_pending_cb.is_some() {
        (*kind_info).delete_pending_cb.unwrap_unchecked()(entry_ref);
    }

    pfree(pending_data);
    (*entry_ref).pending = null_mut();

    dlist_delete(&raw mut (*entry_ref).pending_node);
}

/*
 * Flush out pending variable-numbered stats.
 */
unsafe fn pgstat_flush_pending_entries(nowait: bool) -> bool {
    let mut have_pending: bool = false;
    let mut cur: *mut dlist_node = null_mut();

    /*
     * Need to be a bit careful iterating over the list of pending entries.
     * Processing a pending entry may queue further pending entries to the end
     * of the list that we want to process, so a simple iteration won't do.
     * Further complicating matters is that we want to delete the current
     * entry in each iteration from the list if we flushed successfully.
     *
     * So we just keep track of the next pointer in each loop iteration.
     */
    if !dlist_is_empty(&raw const pgStatPending) {
        cur = dlist_head_node(&raw mut pgStatPending);
    }

    while !cur.is_null() {
        let entry_ref: *mut PgStat_EntryRef = dlist_container!(PgStat_EntryRef, pending_node, cur);
        let key: PgStat_HashKey = (*(*entry_ref).shared_entry).key;
        let kind: PgStat_Kind = key.kind;
        let kind_info: *const PgStat_KindInfo = pgstat_get_kind_info(kind);
        let did_flush: bool;
        let next: *mut dlist_node;

        Assert!(!fixed_amount(kind_info));
        Assert!((*kind_info).flush_pending_cb.is_some());

        /* flush the stats, if possible */
        did_flush = (*kind_info).flush_pending_cb.unwrap_unchecked()(entry_ref, nowait);

        Assert!(did_flush || nowait);

        /* determine next entry, before deleting the pending entry */
        if dlist_has_next(&raw const pgStatPending, cur) {
            next = dlist_next_node(&raw mut pgStatPending, cur);
        } else {
            next = null_mut();
        }

        /* if successfully flushed, remove entry */
        if did_flush {
            pgstat_delete_pending_entry(entry_ref);
        } else {
            have_pending = true;
        }

        cur = next;
    }

    Assert!(dlist_is_empty(&raw const pgStatPending) == !have_pending);

    have_pending
}

/* ------------------------------------------------------------
 * Helper / infrastructure functions
 * ------------------------------------------------------------
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_get_kind_from_str(kind_str: *mut c_char) -> PgStat_Kind {
    pg_func!(pgstat_get_kind_from_str);

    let mut kind: PgStat_Kind = PGSTAT_KIND_BUILTIN_MIN as PgStat_Kind;
    while kind <= PGSTAT_KIND_BUILTIN_MAX as PgStat_Kind {
        if pg_strcasecmp(kind_str, (*builtin_info(kind)).name) == 0 {
            return kind;
        }
        kind += 1;
    }

    /* Check the custom set of cumulative stats */
    if !pgstat_kind_custom_infos.is_null() {
        let mut kind: PgStat_Kind = KIND_CUSTOM_MIN;
        while kind <= KIND_CUSTOM_MAX {
            let idx: uint32 = kind - KIND_CUSTOM_MIN;

            if !(*pgstat_kind_custom_infos.add(idx as usize)).is_null()
                && pg_strcasecmp(
                    kind_str,
                    (**pgstat_kind_custom_infos.add(idx as usize)).name,
                ) == 0
            {
                return kind;
            }
            kind += 1;
        }
    }

    ereport!(
        ERROR,
        errcode(ERRCODE_INVALID_PARAMETER_VALUE),
        errmsg!("invalid statistics kind: \"%s\"", kind_str)
    );
    /* return PGSTAT_KIND_INVALID;	avoid compiler warnings */
}

#[inline(always)]
fn pgstat_is_kind_valid(kind: PgStat_Kind) -> bool {
    pgstat_is_kind_builtin(kind) || pgstat_is_kind_custom(kind)
}

/* &pgstat_kind_builtin_infos[kind], for a kind no greater than PGSTAT_KIND_BUILTIN_MAX */
#[inline(always)]
unsafe fn builtin_info(kind: PgStat_Kind) -> *const PgStat_KindInfo {
    pgstat_kind_builtin_infos.0.as_ptr().add(kind as usize)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_get_kind_info(kind: PgStat_Kind) -> *const PgStat_KindInfo {
    if pgstat_is_kind_builtin(kind) {
        return builtin_info(kind);
    }

    if pgstat_is_kind_custom(kind) {
        let idx: uint32 = kind - KIND_CUSTOM_MIN;

        if pgstat_kind_custom_infos.is_null()
            || (*pgstat_kind_custom_infos.add(idx as usize)).is_null()
        {
            return core::ptr::null();
        }
        return *pgstat_kind_custom_infos.add(idx as usize);
    }

    core::ptr::null()
}

/*
 * Register a new stats kind.
 *
 * PgStat_Kinds must be globally unique across all extensions. Refer
 * to https://wiki.postgresql.org/wiki/CustomCumulativeStats to reserve a
 * unique ID for your extension, to avoid conflicts with other extension
 * developers. During development, use PGSTAT_KIND_EXPERIMENTAL to avoid
 * needlessly reserving a new ID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_register_kind(
    kind: PgStat_Kind,
    kind_info: *const PgStat_KindInfo,
) {
    pg_func!(pgstat_register_kind);

    let idx: uint32 = kind.wrapping_sub(KIND_CUSTOM_MIN);

    if (*kind_info).name.is_null() || strlen((*kind_info).name) == 0 {
        ereport!(
            ERROR,
            errmsg!("custom cumulative statistics name is invalid"),
            errhint!("Provide a non-empty name for the custom cumulative statistics.")
        );
    }

    if !pgstat_is_kind_custom(kind) {
        ereport!(
            ERROR,
            errmsg!("custom cumulative statistics ID %u is out of range", kind),
            errhint!(
                "Provide a custom cumulative statistics ID between %u and %u.",
                PGSTAT_KIND_CUSTOM_MIN as c_uint,
                PGSTAT_KIND_CUSTOM_MAX as c_uint
            )
        );
    }

    if !process_shared_preload_libraries_in_progress {
        ereport!(
            ERROR,
            errmsg!(
                "failed to register custom cumulative statistics \"%s\" with ID %u",
                (*kind_info).name,
                kind
            ),
            errdetail!(
                "Custom cumulative statistics must be registered while initializing modules in \"shared_preload_libraries\"."
            )
        );
    }

    /*
     * Check some data for fixed-numbered stats.
     */
    if fixed_amount(kind_info) {
        if (*kind_info).shared_size == 0 {
            ereport!(
                ERROR,
                errmsg!("custom cumulative statistics property is invalid"),
                errhint!(
                    "Custom cumulative statistics require a shared memory size for fixed-numbered objects."
                )
            );
        }
        if track_entry_count(kind_info) {
            ereport!(
                ERROR,
                errmsg!("custom cumulative statistics property is invalid"),
                errhint!(
                    "Custom cumulative statistics cannot use entry count tracking for fixed-numbered objects."
                )
            );
        }
    }

    /*
     * If pgstat_kind_custom_infos is not available yet, allocate it.
     */
    if pgstat_kind_custom_infos.is_null() {
        pgstat_kind_custom_infos = MemoryContextAllocZero(
            TopMemoryContext,
            size_of::<*const PgStat_KindInfo>() * PGSTAT_KIND_CUSTOM_SIZE as usize,
        )
        .cast::<*const PgStat_KindInfo>();
    }

    if !(*pgstat_kind_custom_infos.add(idx as usize)).is_null()
        && !(**pgstat_kind_custom_infos.add(idx as usize))
            .name
            .is_null()
    {
        ereport!(
            ERROR,
            errmsg!(
                "failed to register custom cumulative statistics \"%s\" with ID %u",
                (*kind_info).name,
                kind
            ),
            errdetail!(
                "Custom cumulative statistics \"%s\" already registered with the same ID.",
                (**pgstat_kind_custom_infos.add(idx as usize)).name
            )
        );
    }

    /* check for existing custom stats with the same name */
    let mut existing_kind: PgStat_Kind = KIND_CUSTOM_MIN;
    while existing_kind <= KIND_CUSTOM_MAX {
        let existing_idx: uint32 = existing_kind - KIND_CUSTOM_MIN;

        if (*pgstat_kind_custom_infos.add(existing_idx as usize)).is_null() {
            existing_kind += 1;
            continue;
        }
        if pg_strcasecmp(
            (**pgstat_kind_custom_infos.add(existing_idx as usize)).name,
            (*kind_info).name,
        ) == 0
        {
            ereport!(
                ERROR,
                errmsg!(
                    "failed to register custom cumulative statistics \"%s\" with ID %u",
                    (*kind_info).name,
                    kind
                ),
                errdetail!(
                    "Existing cumulative statistics with ID %u has the same name.",
                    existing_kind
                )
            );
        }
        existing_kind += 1;
    }

    /* Register it */
    *pgstat_kind_custom_infos.add(idx as usize) = kind_info;
    ereport!(
        LOG,
        errmsg!(
            "registered custom cumulative statistics \"%s\" with ID %u",
            (*kind_info).name,
            kind
        )
    );
}

/*
 * Stats should only be reported after pgstat_initialize() and before
 * pgstat_shutdown(). This check is put in a few central places to catch
 * violations of this rule more easily.
 */
#[cfg(USE_ASSERT_CHECKING)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_assert_is_up() {
    Assert!(pgstat_is_initialized && !pgstat_is_shutdown);
}

/* ------------------------------------------------------------
 * reading and writing of on-disk stats file
 * ------------------------------------------------------------
 */

/* #define write_chunk_s(fpout, ptr) write_chunk(fpout, ptr, sizeof(*ptr)) */
#[inline(always)]
unsafe fn write_chunk_s<T>(fpout: *mut FILE, ptr: *mut T) {
    write_chunk(fpout, ptr.cast::<c_void>(), size_of::<T>());
}

/* #define read_chunk_s(fpin, ptr) read_chunk(fpin, ptr, sizeof(*ptr)) */
#[inline(always)]
unsafe fn read_chunk_s<T>(fpin: *mut FILE, ptr: *mut T) -> bool {
    read_chunk(fpin, ptr.cast::<c_void>(), size_of::<T>())
}

/* helpers for pgstat_write_statsfile() */
unsafe fn write_chunk(fpout: *mut FILE, ptr: *mut c_void, len: usize) {
    let rc: c_int;

    rc = fwrite(ptr, len as _, 1, fpout) as c_int;

    /* we'll check for errors with ferror once at the end */
    let _ = rc;
}

/*
 * This function is called in the last process that is accessing the shared
 * stats so locking is not required.
 */
unsafe fn pgstat_write_statsfile() {
    pg_func!(pgstat_write_statsfile);

    let fpout: *mut FILE;
    let mut format_id: int32;
    let tmpfile: *const c_char = PGSTAT_STAT_PERMANENT_TMPFILE.as_ptr();
    let statfile: *const c_char = PGSTAT_STAT_PERMANENT_FILENAME.as_ptr();
    let mut hstat: dshash_seq_status = zeroed(); /* uninitialized in the C */
    let mut ps: *mut PgStatShared_HashEntry;
    let mut status: PgStat_StatsFileOp = STATS_WRITE;

    pgstat_assert_is_up();

    /* should be called only by the checkpointer or single user mode */
    Assert!(!IsUnderPostmaster || MyBackendType == B_CHECKPOINTER);

    /* we're shutting down, so it's ok to just override this */
    pgstat_fetch_consistency = PGSTAT_FETCH_CONSISTENCY_NONE as c_int;

    elog!(DEBUG2, "writing stats file \"%s\"", statfile);

    /*
     * Open the statistics temp file to write out the current values.
     */
    fpout = AllocateFile(tmpfile, PG_BINARY_W.as_ptr());
    if fpout.is_null() {
        ereport!(
            LOG,
            errcode_for_file_access(),
            errmsg!(
                "could not open temporary statistics file \"%s\": %m",
                tmpfile
            )
        );
        return;
    }

    /*
     * Write the file header --- currently just a format ID.
     */
    format_id = PGSTAT_FILE_FORMAT_ID;
    write_chunk_s(fpout, &raw mut format_id);

    /* Write various stats structs for fixed number of objects */
    let mut kind: PgStat_Kind = KIND_MIN;
    while kind <= KIND_MAX {
        let ptr: *mut c_char;
        let info: *const PgStat_KindInfo = pgstat_get_kind_info(kind);

        if info.is_null() || !fixed_amount(info) {
            kind += 1;
            continue;
        }

        if pgstat_is_kind_builtin(kind) {
            Assert!((*info).snapshot_ctl_off != 0);
        }

        /* skip if no need to write to file */
        if !write_to_file(info) {
            kind += 1;
            continue;
        }

        pgstat_build_snapshot_fixed(kind);
        if pgstat_is_kind_builtin(kind) {
            ptr = (&raw mut pgStatLocal.snapshot)
                .cast::<c_char>()
                .add((*info).snapshot_ctl_off as usize);
        } else {
            /* kind - PGSTAT_KIND_CUSTOM_MIN is below PGSTAT_KIND_CUSTOM_SIZE */
            ptr = pgStatLocal.snapshot.custom_data[(kind - KIND_CUSTOM_MIN) as usize]
                .cast::<c_char>();
        }

        fputc(PGSTAT_FILE_ENTRY_FIXED, fpout);
        write_chunk_s(fpout, &raw mut kind);
        write_chunk(
            fpout,
            ptr.cast::<c_void>(),
            (*info).shared_data_len as usize,
        );
        kind += 1;
    }

    /*
     * Walk through the stats entries
     */
    dshash_seq_init(&raw mut hstat, pgStatLocal.shared_hash, false);
    loop {
        ps = dshash_seq_next(&raw mut hstat).cast::<PgStatShared_HashEntry>();
        if ps.is_null() {
            break;
        }

        let shstats: *mut PgStatShared_Common;
        /* the C's initializer, never read */
        #[allow(unused_assignments)]
        let mut kind_info: *const PgStat_KindInfo = core::ptr::null();

        CHECK_FOR_INTERRUPTS();

        /*
         * We should not see any "dropped" entries when writing the stats
         * file, as all backends and auxiliary processes should have cleaned
         * up their references before they terminated.
         *
         * However, since we are already shutting down, it is not worth
         * crashing the server over any potential cleanup issues, so we simply
         * skip such entries if encountered.
         */
        Assert!(!(*ps).dropped);
        if (*ps).dropped {
            continue;
        }

        /*
         * This discards data related to custom stats kinds that are unknown
         * to this process.
         */
        if !pgstat_is_kind_valid((*ps).key.kind) {
            elog!(
                WARNING,
                "found unknown stats entry %u/%u/%llu",
                (*ps).key.kind,
                (*ps).key.dboid,
                (*ps).key.objid
            );
            continue;
        }

        shstats = dsa_get_address(pgStatLocal.dsa, (*ps).body).cast::<PgStatShared_Common>();

        kind_info = pgstat_get_kind_info((*ps).key.kind);

        /* if not dropped the valid-entry refcount should exist */
        Assert!(pg_atomic_read_u32(&raw mut (*ps).refcount) > 0);

        /* skip if no need to write to file */
        if !write_to_file(kind_info) {
            continue;
        }

        if (*kind_info).to_serialized_name.is_none() {
            /* normal stats entry, identified by PgStat_HashKey */
            fputc(PGSTAT_FILE_ENTRY_HASH, fpout);
            write_chunk_s(fpout, &raw mut (*ps).key);
        } else {
            /* stats entry identified by name on disk (e.g. slots) */
            let mut name: MaybeUninit<NameData> = MaybeUninit::uninit();

            (*kind_info).to_serialized_name.unwrap_unchecked()(
                &raw const (*ps).key,
                shstats,
                name.as_mut_ptr(),
            );

            fputc(PGSTAT_FILE_ENTRY_NAME, fpout);
            write_chunk_s(fpout, &raw mut (*ps).key.kind);
            write_chunk_s(fpout, name.as_mut_ptr());
        }

        /* Write except the header part of the entry */
        write_chunk(
            fpout,
            pgstat_get_entry_data((*ps).key.kind, shstats),
            pgstat_get_entry_len((*ps).key.kind),
        );

        /* Write more data for the entry, if required */
        if (*kind_info).to_serialized_data.is_some()
            && !(*kind_info).to_serialized_data.unwrap_unchecked()(
                &raw const (*ps).key,
                shstats,
                fpout,
            )
        {
            status = STATS_DISCARD;
            break;
        }
    }
    dshash_seq_term(&raw mut hstat);

    /*
     * No more output to be done. Close the temp file and replace the old
     * pgstat.stat with it.  The ferror() check replaces testing for error
     * after each individual fputc or fwrite (in write_chunk()) above.
     */
    fputc(PGSTAT_FILE_ENTRY_END, fpout);

    if status == STATS_DISCARD {
        /*
         * A to_serialized_data callback failed.  DEBUG2 because the callback
         * already logged the reason.
         */
        elog!(
            DEBUG2,
            "discarding temporary statistics file \"%s\"",
            tmpfile
        );
        FreeFile(fpout);
        unlink(tmpfile);
    } else if ferror(fpout) != 0 {
        ereport!(
            LOG,
            errcode_for_file_access(),
            errmsg!(
                "could not write temporary statistics file \"%s\": %m",
                tmpfile
            )
        );
        FreeFile(fpout);
        unlink(tmpfile);
        status = STATS_DISCARD;
    } else if FreeFile(fpout) < 0 {
        ereport!(
            LOG,
            errcode_for_file_access(),
            errmsg!(
                "could not close temporary statistics file \"%s\": %m",
                tmpfile
            )
        );
        unlink(tmpfile);
        status = STATS_DISCARD;
    } else if durable_rename(tmpfile, statfile, LOG as c_int) < 0 {
        /* durable_rename already emitted log message */
        unlink(tmpfile);
        status = STATS_DISCARD;
    }

    /* Finish callbacks, if required */
    let mut kind: PgStat_Kind = KIND_MIN;
    while kind <= KIND_MAX {
        let kind_info: *const PgStat_KindInfo = pgstat_get_kind_info(kind);

        if !kind_info.is_null() && (*kind_info).finish.is_some() {
            (*kind_info).finish.unwrap_unchecked()(status);
        }
        kind += 1;
    }
}

/* helpers for pgstat_read_statsfile() */
unsafe fn read_chunk(fpin: *mut FILE, ptr: *mut c_void, len: usize) -> bool {
    fread(ptr, 1, len as _, fpin) as usize == len
}

/*
 * Reads in existing statistics file into memory.
 *
 * This function is called in the only process that is accessing the shared
 * stats so locking is not required.
 */
unsafe fn pgstat_read_statsfile() {
    pg_func!(pgstat_read_statsfile);

    let fpin: *mut FILE;
    let mut format_id: int32 = 0; /* uninitialized in the C */
    let mut found: bool = false;
    let mut status: PgStat_StatsFileOp = STATS_READ;
    let statfile: *const c_char = PGSTAT_STAT_PERMANENT_FILENAME.as_ptr();
    let shmem: *mut PgStat_ShmemControl = pgStatLocal.shmem;

    /* shouldn't be called from postmaster */
    Assert!(IsUnderPostmaster || !IsPostmasterEnvironment);

    elog!(DEBUG2, "reading stats file \"%s\"", statfile);

    /*
     * The C's labels: "goto finish" is "break 'finish", "goto done" is
     * "break 'done", "goto error" is "break 'error".  The code at "error:"
     * ends with "goto done", which here is falling out of the 'done block.
     */
    'finish: {
        'done: {
            'error: {
                /*
                 * Try to open the stats file. If it doesn't exist, the backends simply
                 * returns zero for anything and statistics simply starts from scratch
                 * with empty counters.
                 *
                 * ENOENT is a possibility if stats collection was previously disabled or
                 * has not yet written the stats file for the first time.  Any other
                 * failure condition is suspicious.
                 */
                fpin = AllocateFile(statfile, PG_BINARY_R.as_ptr());
                if fpin.is_null() {
                    if *errno() != ENOENT {
                        ereport!(
                            LOG,
                            errcode_for_file_access(),
                            errmsg!("could not open statistics file \"%s\": %m", statfile)
                        );
                    }
                    pgstat_reset_after_failure();
                    status = STATS_DISCARD;
                    break 'finish;
                }

                /*
                 * Verify it's of the expected format.
                 */
                if !read_chunk_s(fpin, &raw mut format_id) {
                    elog!(WARNING, "could not read format ID");
                    break 'error;
                }

                if format_id != PGSTAT_FILE_FORMAT_ID {
                    elog!(
                        WARNING,
                        "found incorrect format ID %d (expected %d)",
                        format_id,
                        PGSTAT_FILE_FORMAT_ID
                    );
                    break 'error;
                }

                /*
                 * We found an existing statistics file. Read it and put all the stats
                 * data into place.
                 */
                loop {
                    let t: c_int = fgetc(fpin);

                    match t {
                        PGSTAT_FILE_ENTRY_FIXED => {
                            let mut kind: PgStat_Kind = 0; /* uninitialized in the C */
                            let info: *const PgStat_KindInfo;
                            let ptr: *mut c_char;

                            /* entry for fixed-numbered stats */
                            if !read_chunk_s(fpin, &raw mut kind) {
                                elog!(WARNING, "could not read stats kind for entry of type %c", t);
                                break 'error;
                            }

                            if !pgstat_is_kind_valid(kind) {
                                elog!(
                                    WARNING,
                                    "invalid stats kind %u for entry of type %c",
                                    kind,
                                    t
                                );
                                break 'error;
                            }

                            info = pgstat_get_kind_info(kind);
                            if info.is_null() {
                                elog!(
                                    WARNING,
                                    "could not find information of kind %u for entry of type %c",
                                    kind,
                                    t
                                );
                                break 'error;
                            }

                            if !fixed_amount(info) {
                                elog!(
                                    WARNING,
                                    "invalid fixed_amount in stats kind %u for entry of type %c",
                                    kind,
                                    t
                                );
                                break 'error;
                            }

                            /* Load back stats into shared memory */
                            if pgstat_is_kind_builtin(kind) {
                                ptr = shmem
                                    .cast::<c_char>()
                                    .add((*info).shared_ctl_off as usize)
                                    .add((*info).shared_data_off as usize);
                            } else {
                                let idx: c_int = (kind - KIND_CUSTOM_MIN) as c_int;

                                /* idx is below PGSTAT_KIND_CUSTOM_SIZE: kind is valid */
                                ptr = (*shmem).custom_data[idx as usize]
                                    .cast::<c_char>()
                                    .add((*info).shared_data_off as usize);
                            }

                            if !read_chunk(
                                fpin,
                                ptr.cast::<c_void>(),
                                (*info).shared_data_len as usize,
                            ) {
                                elog!(
                                    WARNING,
                                    "could not read data of stats kind %u for entry of type %c with size %u",
                                    kind,
                                    t,
                                    (*info).shared_data_len
                                );
                                break 'error;
                            }
                        }
                        PGSTAT_FILE_ENTRY_HASH | PGSTAT_FILE_ENTRY_NAME => {
                            let mut key: PgStat_HashKey = zeroed(); /* uninitialized in the C */
                            let p: *mut PgStatShared_HashEntry;
                            let header: *mut PgStatShared_Common;
                            /* the C's initializer, never read */
                            #[allow(unused_assignments)]
                            let mut kind_info: *const PgStat_KindInfo = core::ptr::null();

                            CHECK_FOR_INTERRUPTS();

                            if t == PGSTAT_FILE_ENTRY_HASH {
                                /* normal stats entry, identified by PgStat_HashKey */
                                if !read_chunk_s(fpin, &raw mut key) {
                                    elog!(WARNING, "could not read key for entry of type %c", t);
                                    break 'error;
                                }

                                if !pgstat_is_kind_valid(key.kind) {
                                    elog!(
                                        WARNING,
                                        "invalid stats kind for entry %u/%u/%llu of type %c",
                                        key.kind,
                                        key.dboid,
                                        key.objid,
                                        t
                                    );
                                    break 'error;
                                }

                                kind_info = pgstat_get_kind_info(key.kind);
                                if kind_info.is_null() {
                                    elog!(
                                        WARNING,
                                        "could not find information of kind for entry %u/%u/%llu of type %c",
                                        key.kind,
                                        key.dboid,
                                        key.objid,
                                        t
                                    );
                                    break 'error;
                                }
                            } else {
                                /* stats entry identified by name on disk (e.g. slots) */
                                let mut kind: PgStat_Kind = 0; /* uninitialized in the C */
                                let mut name: NameData = zeroed(); /* uninitialized in the C */

                                if !read_chunk_s(fpin, &raw mut kind) {
                                    elog!(
                                        WARNING,
                                        "could not read stats kind for entry of type %c",
                                        t
                                    );
                                    break 'error;
                                }
                                if !read_chunk_s(fpin, &raw mut name) {
                                    elog!(
                                        WARNING,
                                        "could not read name of stats kind %u for entry of type %c",
                                        kind,
                                        t
                                    );
                                    break 'error;
                                }
                                if !pgstat_is_kind_valid(kind) {
                                    elog!(
                                        WARNING,
                                        "invalid stats kind %u for entry of type %c",
                                        kind,
                                        t
                                    );
                                    break 'error;
                                }

                                kind_info = pgstat_get_kind_info(kind);
                                if kind_info.is_null() {
                                    elog!(
                                        WARNING,
                                        "could not find information of kind %u for entry of type %c",
                                        kind,
                                        t
                                    );
                                    break 'error;
                                }

                                if (*kind_info).from_serialized_name.is_none() {
                                    elog!(
                                        WARNING,
                                        "invalid from_serialized_name in stats kind %u for entry of type %c",
                                        kind,
                                        t
                                    );
                                    break 'error;
                                }

                                if !(*kind_info).from_serialized_name.unwrap_unchecked()(
                                    &raw const name,
                                    &raw mut key,
                                ) {
                                    /* skip over data for entry we don't care about */
                                    if fseek(
                                        fpin,
                                        pgstat_get_entry_len(kind) as c_long,
                                        SEEK_CUR as c_int,
                                    ) != 0
                                    {
                                        elog!(
                                            WARNING,
                                            "could not seek \"%s\" of stats kind %u for entry of type %c",
                                            NameStr(&raw const name),
                                            kind,
                                            t
                                        );
                                        break 'error;
                                    }

                                    continue;
                                }

                                Assert!(key.kind == kind);
                            }

                            /*
                             * This intentionally doesn't use pgstat_get_entry_ref() -
                             * putting all stats into checkpointer's
                             * pgStatEntryRefHash would be wasted effort and memory.
                             */
                            p = dshash_find_or_insert(
                                pgStatLocal.shared_hash,
                                (&raw const key).cast::<c_void>(),
                                &raw mut found,
                            )
                            .cast::<PgStatShared_HashEntry>();

                            /* don't allow duplicate entries */
                            if found {
                                dshash_release_lock(pgStatLocal.shared_hash, p.cast::<c_void>());
                                elog!(
                                    WARNING,
                                    "found duplicate stats entry %u/%u/%llu of type %c",
                                    key.kind,
                                    key.dboid,
                                    key.objid,
                                    t
                                );
                                break 'error;
                            }

                            header = pgstat_init_entry(key.kind, p);
                            dshash_release_lock(pgStatLocal.shared_hash, p.cast::<c_void>());
                            if header.is_null() {
                                /*
                                 * It would be tempting to switch this ERROR to a
                                 * WARNING, but it would mean that all the statistics
                                 * are discarded when the environment fails on OOM.
                                 */
                                elog!(
                                    ERROR,
                                    "could not allocate entry %u/%u/%llu of type %c",
                                    key.kind,
                                    key.dboid,
                                    key.objid,
                                    t
                                );
                            }

                            if !read_chunk(
                                fpin,
                                pgstat_get_entry_data(key.kind, header),
                                pgstat_get_entry_len(key.kind),
                            ) {
                                elog!(
                                    WARNING,
                                    "could not read data for entry %u/%u/%llu of type %c",
                                    key.kind,
                                    key.dboid,
                                    key.objid,
                                    t
                                );
                                break 'error;
                            }

                            /* read more data for the entry, if required */
                            if (*kind_info).from_serialized_data.is_some()
                                && !(*kind_info).from_serialized_data.unwrap_unchecked()(
                                    &raw const key,
                                    header,
                                    fpin,
                                )
                            {
                                elog!(
                                    WARNING,
                                    "could not read auxiliary data for entry %u/%u/%llu of type %c",
                                    key.kind,
                                    key.dboid,
                                    key.objid,
                                    t
                                );
                                break 'error;
                            }
                        }
                        PGSTAT_FILE_ENTRY_END => {
                            /*
                             * check that PGSTAT_FILE_ENTRY_END actually signals end of
                             * file
                             */
                            if fgetc(fpin) != EOF {
                                elog!(WARNING, "could not read end-of-file");
                                break 'error;
                            }

                            break 'done;
                        }
                        _ => {
                            elog!(WARNING, "could not read entry of type %c", t);
                            break 'error;
                        }
                    }
                }
            }

            /* error: */
            ereport!(LOG, errmsg!("corrupted statistics file \"%s\"", statfile));

            pgstat_reset_after_failure();
            status = STATS_DISCARD;

            /* goto done; */
        }

        /* done: */
        /* First, cleanup the main stats file */
        FreeFile(fpin);

        elog!(DEBUG2, "removing permanent stats file \"%s\"", statfile);
        unlink(statfile);
    }

    /* finish: */
    /* Finish callbacks, if required */
    let mut kind: PgStat_Kind = KIND_MIN;
    while kind <= KIND_MAX {
        let kind_info: *const PgStat_KindInfo = pgstat_get_kind_info(kind);

        if !kind_info.is_null() && (*kind_info).finish.is_some() {
            (*kind_info).finish.unwrap_unchecked()(status);
        }
        kind += 1;
    }
}

/*
 * Helper to reset / drop stats after a crash or after restoring stats from
 * disk failed, potentially after already loading parts.
 */
unsafe fn pgstat_reset_after_failure() {
    let ts: TimestampTz = GetCurrentTimestamp();

    /* reset fixed-numbered stats */
    let mut kind: PgStat_Kind = KIND_MIN;
    while kind <= KIND_MAX {
        let kind_info: *const PgStat_KindInfo = pgstat_get_kind_info(kind);

        if kind_info.is_null() || !fixed_amount(kind_info) {
            kind += 1;
            continue;
        }

        (*kind_info).reset_all_cb.unwrap_unchecked()(ts);
        kind += 1;
    }

    /* and drop variable-numbered ones */
    pgstat_drop_all_entries();
}

/*
 * GUC assign_hook for stats_fetch_consistency.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn assign_stats_fetch_consistency(newval: c_int, _extra: *mut c_void) {
    /*
     * Changing this value in a transaction may cause snapshot state
     * inconsistencies, so force a clear of the current snapshot on the next
     * snapshot build attempt.
     */
    if pgstat_fetch_consistency != newval {
        force_stats_snapshot_clear = true;
    }
}
