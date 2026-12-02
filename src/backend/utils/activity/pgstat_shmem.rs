/* -------------------------------------------------------------------------
 *
 * pgstat_shmem.rs
 *	  Storage of stats entries in shared memory
 *
 * Copyright (c) 2001-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/utils/activity/pgstat_shmem.rs
 *
 * Ported from pgstat_shmem.c.
 * -------------------------------------------------------------------------
 */

/*
 * The arrays of PgStat_ShmemControl (entry_counts[], custom_data[]) are
 * indexed with a stats kind, without a bounds check in the C.  Each such
 * access goes through a pointer, as the C's indexing does, instead of
 * Rust's indexing, which would panic where the C reads or writes past the
 * array.
 */

use core::ffi::*;
use core::mem::MaybeUninit;
use core::ptr::null_mut;

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(pgstat_attach_shmem());
pg_check_decl!(pgstat_detach_shmem());
pg_check_decl!(pgstat_init_entry(_, _));
pg_check_decl!(pgstat_get_entry_ref(_, _, _, _, _));
pg_check_decl!(pgstat_lock_entry(_, _));
pg_check_decl!(pgstat_lock_entry_shared(_, _));
pg_check_decl!(pgstat_unlock_entry(_));
pg_check_decl!(pgstat_get_entry_ref_locked(_, _, _, _));
pg_check_decl!(pgstat_request_entry_refs_gc());
pg_check_decl!(pgstat_drop_entry(_, _, _, _));
pg_check_decl!(pgstat_drop_matching_entries(_, _));
pg_check_decl!(pgstat_drop_all_entries());
pg_check_decl!(pgstat_reset_entry(_, _, _, _));
pg_check_decl!(pgstat_reset_matching_entries(_, _, _));
pg_check_decl!(pgstat_reset_entries_of_kind(_, _));

const PGSTAT_ENTRY_REF_HASH_SIZE: uint32 = 128;

/* hash table entry for finding the PgStat_EntryRef for a key */
#[repr(C)]
struct PgStat_EntryRefHashEntry {
    key: PgStat_HashKey,             /* hash key */
    status: c_char,                  /* for simplehash use */
    entry_ref: *mut PgStat_EntryRef, /* */
}

/* the C's layout: sizeof 32, offsets 0, 16, 24 (LP64) */
const _: () = assert!(size_of::<PgStat_EntryRefHashEntry>() == 32);
const _: () = assert!(core::mem::offset_of!(PgStat_EntryRefHashEntry, key) == 0);
const _: () = assert!(core::mem::offset_of!(PgStat_EntryRefHashEntry, status) == 16);
const _: () = assert!(core::mem::offset_of!(PgStat_EntryRefHashEntry, entry_ref) == 24);

/*
 * for references to shared statistics entries
 *
 * #define SH_PREFIX pgstat_entry_ref_hash
 * #define SH_ELEMENT_TYPE PgStat_EntryRefHashEntry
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
struct pgstat_entry_ref_hash;

impl SimpleHash for pgstat_entry_ref_hash {
    type SH_ELEMENT_TYPE = PgStat_EntryRefHashEntry;
    type SH_KEY_TYPE = PgStat_HashKey;

    const SH_STORE_HASH: bool = false;

    const SH_COMPUTE_SIZE_NAME: &'static CStr = c"pgstat_entry_ref_hash_compute_size";
    const SH_INSERT_HASH_INTERNAL_NAME: &'static CStr =
        c"pgstat_entry_ref_hash_insert_hash_internal";

    unsafe fn SH_KEY(a: *mut PgStat_EntryRefHashEntry) -> *mut PgStat_HashKey {
        &raw mut (*a).key
    }

    unsafe fn SH_STATUS_MEMBER(a: *mut PgStat_EntryRefHashEntry) -> *mut c_char {
        &raw mut (*a).status
    }

    unsafe fn SH_HASH_KEY(_tb: *mut pgstat_entry_ref_hash_hash, key: PgStat_HashKey) -> uint32 {
        pgstat_hash_hash_key(
            (&raw const key).cast::<c_void>(),
            size_of::<PgStat_HashKey>(),
            null_mut(),
        )
    }

    unsafe fn SH_EQUAL(
        _tb: *mut pgstat_entry_ref_hash_hash,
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

    /* SH_STORE_HASH is not defined: never called */
    unsafe fn SH_GET_HASH(
        _tb: *mut pgstat_entry_ref_hash_hash,
        _a: *mut PgStat_EntryRefHashEntry,
    ) -> *mut uint32 {
        null_mut()
    }
}

type pgstat_entry_ref_hash_hash = SH_TYPE<pgstat_entry_ref_hash>;
type pgstat_entry_ref_hash_iterator = SH_ITERATOR;

/* the functions of the template that this file calls, by their C names */
unsafe fn pgstat_entry_ref_hash_create(
    ctx: MemoryContext,
    nelements: uint32,
    private_data: *mut c_void,
) -> *mut pgstat_entry_ref_hash_hash {
    SH_CREATE(ctx, nelements, private_data)
}

unsafe fn pgstat_entry_ref_hash_destroy(tb: *mut pgstat_entry_ref_hash_hash) {
    SH_DESTROY(tb)
}

unsafe fn pgstat_entry_ref_hash_insert(
    tb: *mut pgstat_entry_ref_hash_hash,
    key: PgStat_HashKey,
    found: *mut bool,
) -> *mut PgStat_EntryRefHashEntry {
    SH_INSERT(tb, key, found)
}

unsafe fn pgstat_entry_ref_hash_lookup(
    tb: *mut pgstat_entry_ref_hash_hash,
    key: PgStat_HashKey,
) -> *mut PgStat_EntryRefHashEntry {
    SH_LOOKUP(tb, key)
}

unsafe fn pgstat_entry_ref_hash_delete(
    tb: *mut pgstat_entry_ref_hash_hash,
    key: PgStat_HashKey,
) -> bool {
    SH_DELETE(tb, key)
}

unsafe fn pgstat_entry_ref_hash_start_iterate(
    tb: *mut pgstat_entry_ref_hash_hash,
    iter: *mut pgstat_entry_ref_hash_iterator,
) {
    SH_START_ITERATE(tb, iter)
}

unsafe fn pgstat_entry_ref_hash_iterate(
    tb: *mut pgstat_entry_ref_hash_hash,
    iter: *mut pgstat_entry_ref_hash_iterator,
) -> *mut PgStat_EntryRefHashEntry {
    SH_ITERATE(tb, iter)
}

/* typedef bool (*ReleaseMatchCB) (PgStat_EntryRefHashEntry *, Datum data); */
type ReleaseMatchCB = Option<unsafe fn(*mut PgStat_EntryRefHashEntry, Datum) -> bool>;

#[unsafe(no_mangle)]
pub static StatsShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(StatsShmemRequest),
    init_fn: Some(StatsShmemInit),
    attach_fn: None,
    opaque_arg: null_mut(),
};

/* StatsShmemCallbacks has the type storage/subsystems.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::StatsShmemCallbacks,
            &raw const StatsShmemCallbacks,
        ];
    }
};

/* parameter for the shared hash */
static dsh_params: dshash_parameters = dshash_parameters {
    key_size: size_of::<PgStat_HashKey>(),
    entry_size: size_of::<PgStatShared_HashEntry>(),
    compare_function: Some(pgstat_cmp_hash_key),
    hash_function: Some(pgstat_hash_hash_key),
    copy_function: Some(dshash_memcpy),
    tranche_id: LWTRANCHE_PGSTATS_HASH as c_int,
};

/*
 * Backend local references to shared stats entries. If there are pending
 * updates to a stats entry, the PgStat_EntryRef is added to the pgStatPending
 * list.
 *
 * When a stats entry is dropped each backend needs to release its reference
 * to it before the memory can be released. To trigger that
 * pgStatLocal.shmem->gc_request_count is incremented - which each backend
 * compares to their copy of pgStatSharedRefAge on a regular basis.
 */
static mut pgStatEntryRefHash: *mut pgstat_entry_ref_hash_hash = null_mut();
static mut pgStatSharedRefAge: c_int = 0; /* cache age of pgStatLocal.shmem */

/*
 * Memory contexts containing the pgStatEntryRefHash table and the
 * pgStatSharedRef entries respectively. Kept separate to make it easier to
 * track / attribute memory usage.
 */
static mut pgStatSharedRefContext: MemoryContext = null_mut();
static mut pgStatEntryRefHashContext: MemoryContext = null_mut();

/* ------------------------------------------------------------
 * Public functions called from postmaster follow
 * ------------------------------------------------------------
 */

/*
 * The size of the shared memory allocation for stats stored in the shared
 * stats hash table. This allocation will be done as part of the main shared
 * memory, rather than dynamic shared memory, allowing it to be initialized in
 * postmaster.
 */
unsafe fn pgstat_dsa_init_size() -> Size {
    let sz: Size;

    /*
     * The dshash header / initial buckets array needs to fit into "plain"
     * shared memory, but it's beneficial to not need dsm segments
     * immediately. A size of 256kB seems works well and is not
     * disproportional compared to other constant sized shared memory
     * allocations. NB: To avoid DSMs further, the user can configure
     * min_dynamic_shared_memory.
     */
    sz = 256 * 1024;
    Assert!(dsa_minimum_size() <= sz);
    MAXALIGN(sz)
}

/*
 * Compute shared memory space needed for cumulative statistics
 */
unsafe fn StatsShmemSize() -> Size {
    let mut sz: Size;

    sz = MAXALIGN(size_of::<PgStat_ShmemControl>());
    sz = add_size(sz, pgstat_dsa_init_size());

    /* Add shared memory for all the custom fixed-numbered statistics */
    let mut kind: PgStat_Kind = PGSTAT_KIND_CUSTOM_MIN as PgStat_Kind;
    while kind <= PGSTAT_KIND_CUSTOM_MAX as PgStat_Kind {
        let kind_info: *const PgStat_KindInfo = pgstat_get_kind_info(kind);

        if kind_info.is_null() {
            kind += 1;
            continue;
        }
        if !PgStat_KindInfo::fixed_amount_raw(kind_info) {
            kind += 1;
            continue;
        }

        Assert!((*kind_info).shared_size != 0);
        sz = add_size(sz, MAXALIGN((*kind_info).shared_size as usize));
        kind += 1;
    }

    sz
}

/*
 * Register shared memory area for cumulative statistics
 */
unsafe extern "C" fn StatsShmemRequest(_arg: *mut c_void) {
    ShmemRequestStruct!(
        name: c"Shared Memory Stats".as_ptr(),
        size: StatsShmemSize() as isize,
        ptr: (&raw mut pgStatLocal.shmem).cast::<*mut c_void>(),
    );
}

/*
 * Initialize cumulative statistics system during startup
 */
unsafe extern "C" fn StatsShmemInit(_arg: *mut c_void) {
    let dsa: *mut dsa_area;
    let dsh: *mut dshash_table;
    let ctl: *mut PgStat_ShmemControl = pgStatLocal.shmem;
    let mut p: *mut c_char = ctl as *mut c_char;

    /* the allocation of pgStatLocal.shmem itself */
    p = p.add(MAXALIGN(size_of::<PgStat_ShmemControl>()));

    /*
     * Create a small dsa allocation in plain shared memory. This is required
     * because postmaster cannot use dsm segments. It also provides a small
     * efficiency win.
     */
    (*ctl).raw_dsa_area = p.cast::<c_void>();
    p = p.add(pgstat_dsa_init_size());
    dsa = dsa_create_in_place(
        (*ctl).raw_dsa_area,
        pgstat_dsa_init_size(),
        LWTRANCHE_PGSTATS_DSA as c_int,
        null_mut(),
    );
    dsa_pin(dsa);

    /*
     * To ensure dshash is created in "plain" shared memory, temporarily limit
     * size of dsa to the initial size of the dsa.
     */
    dsa_set_size_limit(dsa, pgstat_dsa_init_size());

    /*
     * With the limit in place, create the dshash table. XXX: It'd be nice if
     * there were dshash_create_in_place().
     */
    dsh = dshash_create(dsa, &raw const dsh_params, null_mut());
    (*ctl).hash_handle = dshash_get_hash_table_handle(dsh);

    /* lift limit set above */
    dsa_set_size_limit(dsa, -1_i32 as usize);

    /*
     * Postmaster will never access these again, thus free the local
     * dsa/dshash references.
     */
    dshash_detach(dsh);
    dsa_detach(dsa);

    pg_atomic_init_u64(&raw mut (*ctl).gc_request_count, 1);

    /* Do the per-kind initialization */
    let mut kind: PgStat_Kind = PGSTAT_KIND_MIN as PgStat_Kind;
    while kind <= PGSTAT_KIND_MAX as PgStat_Kind {
        let kind_info: *const PgStat_KindInfo = pgstat_get_kind_info(kind);
        let ptr: *mut c_char;

        if kind_info.is_null() {
            kind += 1;
            continue;
        }

        /* initialize entry count tracking */
        if PgStat_KindInfo::track_entry_count_raw(kind_info) {
            pg_atomic_init_u64(
                (&raw mut (*ctl).entry_counts)
                    .cast::<pg_atomic_uint64>()
                    .add(kind.wrapping_sub(1) as usize),
                0,
            );
        }

        /* initialize fixed-numbered stats */
        if PgStat_KindInfo::fixed_amount_raw(kind_info) {
            if pgstat_is_kind_builtin(kind) {
                ptr = (ctl as *mut c_char).add((*kind_info).shared_ctl_off as usize);
            } else {
                let idx: c_int = kind.wrapping_sub(PGSTAT_KIND_CUSTOM_MIN as PgStat_Kind) as c_int;

                Assert!((*kind_info).shared_size != 0);
                *(&raw mut (*ctl).custom_data)
                    .cast::<*mut c_void>()
                    .offset(idx as isize) = p.cast::<c_void>();
                p = p.add(MAXALIGN((*kind_info).shared_size as usize));
                ptr = (*(&raw mut (*ctl).custom_data)
                    .cast::<*mut c_void>()
                    .offset(idx as isize))
                .cast::<c_char>();
            }

            (*kind_info).init_shmem_cb.unwrap_unchecked()(ptr.cast::<c_void>());
        }
        kind += 1;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_attach_shmem() {
    let oldcontext: MemoryContext;

    Assert!(pgStatLocal.dsa.is_null());

    /* stats shared memory persists for the backend lifetime */
    oldcontext = MemoryContextSwitchTo(TopMemoryContext);

    pgStatLocal.dsa = dsa_attach_in_place((*pgStatLocal.shmem).raw_dsa_area, null_mut());
    dsa_pin_mapping(pgStatLocal.dsa);

    pgStatLocal.shared_hash = dshash_attach(
        pgStatLocal.dsa,
        &raw const dsh_params,
        (*pgStatLocal.shmem).hash_handle,
        null_mut(),
    );

    MemoryContextSwitchTo(oldcontext);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_detach_shmem() {
    Assert!(!pgStatLocal.dsa.is_null());

    /* we shouldn't leave references to shared stats */
    pgstat_release_all_entry_refs(false);

    dshash_detach(pgStatLocal.shared_hash);
    pgStatLocal.shared_hash = null_mut();

    dsa_detach(pgStatLocal.dsa);

    /*
     * dsa_detach() does not decrement the DSA reference count as no segment
     * was provided to dsa_attach_in_place(), causing no cleanup callbacks to
     * be registered.  Hence, release it manually now.
     */
    dsa_release_in_place((*pgStatLocal.shmem).raw_dsa_area);

    pgStatLocal.dsa = null_mut();
}

/* ------------------------------------------------------------
 * Maintenance of shared memory stats entries
 * ------------------------------------------------------------
 */

/*
 * Initialize entry newly-created.
 *
 * Returns NULL in the event of an allocation failure, so as callers can
 * take cleanup actions as the entry initialized is already inserted in the
 * shared hashtable.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_init_entry(
    kind: PgStat_Kind,
    shhashent: *mut PgStatShared_HashEntry,
) -> *mut PgStatShared_Common {
    /* Create new stats entry. */
    let chunk: dsa_pointer;
    let shheader: *mut PgStatShared_Common;
    let kind_info: *const PgStat_KindInfo = pgstat_get_kind_info(kind);

    /*
     * Initialize refcount to 1, marking it as valid / not dropped. The entry
     * can't be freed before the initialization because it can't be found as
     * long as we hold the dshash partition lock. Caller needs to increase
     * further if a longer lived reference is needed.
     */
    pg_atomic_init_u32(&raw mut (*shhashent).refcount, 1);

    /*
     * Initialize "generation" to 0, as freshly created.
     */
    pg_atomic_init_u32(&raw mut (*shhashent).generation, 0);
    (*shhashent).dropped = false;

    chunk = dsa_allocate_extended(
        pgStatLocal.dsa,
        (*kind_info).shared_size as usize,
        (DSA_ALLOC_ZERO | DSA_ALLOC_NO_OOM) as c_int,
    );
    if chunk == InvalidDsaPointer {
        return null_mut();
    }

    shheader = dsa_get_address(pgStatLocal.dsa, chunk).cast::<PgStatShared_Common>();
    (*shheader).magic = 0xdeadbeef;

    /* Link the new entry from the hash entry. */
    (*shhashent).body = chunk;

    /* Increment entry count, if required. */
    if PgStat_KindInfo::track_entry_count_raw(kind_info) {
        pg_atomic_fetch_add_u64(
            (&raw mut (*pgStatLocal.shmem).entry_counts)
                .cast::<pg_atomic_uint64>()
                .add(kind.wrapping_sub(1) as usize),
            1,
        );
    }

    LWLockInitialize(&raw mut (*shheader).lock, LWTRANCHE_PGSTATS_DATA as c_int);

    shheader
}

unsafe fn pgstat_reinit_entry(
    kind: PgStat_Kind,
    shhashent: *mut PgStatShared_HashEntry,
) -> *mut PgStatShared_Common {
    let shheader: *mut PgStatShared_Common;

    shheader = dsa_get_address(pgStatLocal.dsa, (*shhashent).body).cast::<PgStatShared_Common>();

    /* mark as not dropped anymore */
    pg_atomic_fetch_add_u32(&raw mut (*shhashent).refcount, 1);

    /*
     * Increment "generation", to let any backend with local references know
     * that what they point to is outdated.
     */
    pg_atomic_fetch_add_u32(&raw mut (*shhashent).generation, 1);
    (*shhashent).dropped = false;

    /* reinitialize content */
    Assert!((*shheader).magic == 0xdeadbeef);
    memset(
        pgstat_get_entry_data(kind, shheader),
        0,
        pgstat_get_entry_len(kind),
    );

    shheader
}

unsafe fn pgstat_setup_shared_refs() {
    if likely(!pgStatEntryRefHash.is_null()) {
        return;
    }

    pgStatEntryRefHash = pgstat_entry_ref_hash_create(
        pgStatEntryRefHashContext,
        PGSTAT_ENTRY_REF_HASH_SIZE,
        null_mut(),
    );
    pgStatSharedRefAge =
        pg_atomic_read_u64(&raw mut (*pgStatLocal.shmem).gc_request_count) as c_int;
    Assert!(pgStatSharedRefAge != 0);
}

/*
 * Helper function for pgstat_get_entry_ref().
 */
unsafe fn pgstat_acquire_entry_ref(
    entry_ref: *mut PgStat_EntryRef,
    shhashent: *mut PgStatShared_HashEntry,
    shheader: *mut PgStatShared_Common,
) {
    Assert!((*shheader).magic == 0xdeadbeef);
    Assert!(pg_atomic_read_u32(&raw mut (*shhashent).refcount) > 0);

    pg_atomic_fetch_add_u32(&raw mut (*shhashent).refcount, 1);

    dshash_release_lock(pgStatLocal.shared_hash, shhashent.cast::<c_void>());

    (*entry_ref).shared_stats = shheader;
    (*entry_ref).shared_entry = shhashent;
    (*entry_ref).generation = pg_atomic_read_u32(&raw mut (*shhashent).generation);
}

/*
 * Helper function for pgstat_get_entry_ref().
 */
unsafe fn pgstat_get_entry_ref_cached(
    key: PgStat_HashKey,
    entry_ref_p: *mut *mut PgStat_EntryRef,
) -> bool {
    let mut found: bool = false;
    let cache_entry: *mut PgStat_EntryRefHashEntry;

    /*
     * We immediately insert a cache entry, because it avoids 1) multiple
     * hashtable lookups in case of a cache miss 2) having to deal with
     * out-of-memory errors after incrementing PgStatShared_Common->refcount.
     */

    cache_entry = pgstat_entry_ref_hash_insert(pgStatEntryRefHash, key, &raw mut found);

    if !found || (*cache_entry).entry_ref.is_null() {
        let entry_ref: *mut PgStat_EntryRef;

        entry_ref = MemoryContextAlloc(pgStatSharedRefContext, size_of::<PgStat_EntryRef>())
            .cast::<PgStat_EntryRef>();
        (*cache_entry).entry_ref = entry_ref;
        (*entry_ref).shared_stats = null_mut();
        (*entry_ref).shared_entry = null_mut();
        (*entry_ref).pending = null_mut();

        found = false;
    } else if (*(*cache_entry).entry_ref).shared_stats.is_null() {
        Assert!((*(*cache_entry).entry_ref).pending.is_null());
        found = false;
    } else {
        let entry_ref: *mut PgStat_EntryRef; /* PG_USED_FOR_ASSERTS_ONLY */

        entry_ref = (*cache_entry).entry_ref;
        Assert!(!(*entry_ref).shared_entry.is_null());
        Assert!(!(*entry_ref).shared_stats.is_null());

        Assert!((*(*entry_ref).shared_stats).magic == 0xdeadbeef);
        /* should have at least our reference */
        Assert!(pg_atomic_read_u32(&raw mut (*(*entry_ref).shared_entry).refcount) > 0);
    }

    *entry_ref_p = (*cache_entry).entry_ref;
    found
}

/*
 * Get a shared stats reference. If create is true, the shared stats object is
 * created if it does not exist.
 *
 * When create is true, and created_entry is non-NULL, it'll be set to true
 * if the entry is newly created, false otherwise.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_get_entry_ref(
    kind: PgStat_Kind,
    dboid: Oid,
    objid: uint64,
    create: bool,
    created_entry: *mut bool,
) -> *mut PgStat_EntryRef {
    pg_func!(pgstat_get_entry_ref);

    let mut key: PgStat_HashKey = core::mem::zeroed(); /* = {0} */
    let mut shhashent: *mut PgStatShared_HashEntry;
    #[allow(unused_assignments)] /* the C's initializer, never read */
    let mut shheader: *mut PgStatShared_Common = null_mut();
    let mut entry_ref: *mut PgStat_EntryRef = null_mut();

    key.kind = kind;
    key.dboid = dboid;
    key.objid = objid;

    /*
     * passing in created_entry only makes sense if we possibly could create
     * entry.
     */
    Assert!(create || created_entry.is_null());
    pgstat_assert_is_up();
    Assert!(!pgStatLocal.shared_hash.is_null());
    Assert!(!(*pgStatLocal.shmem).is_shutdown);

    pgstat_setup_memcxt();
    pgstat_setup_shared_refs();

    if !created_entry.is_null() {
        *created_entry = false;
    }

    /*
     * Check if other backends dropped stats that could not be deleted because
     * somebody held references to it. If so, check this backend's references.
     * This is not expected to happen often. The location of the check is a
     * bit random, but this is a relatively frequently called path, so better
     * than most.
     */
    if pgstat_need_entry_refs_gc() {
        pgstat_gc_entry_refs();
    }

    /*
     * First check the lookup cache hashtable in local memory. If we find a
     * match here we can avoid taking locks / causing contention.
     */
    if pgstat_get_entry_ref_cached(key, &raw mut entry_ref) {
        return entry_ref;
    }

    Assert!(!entry_ref.is_null());

    /*
     * Do a lookup in the hash table first - it's quite likely that the entry
     * already exists, and that way we only need a shared lock.
     */
    shhashent = dshash_find(
        pgStatLocal.shared_hash,
        (&raw const key).cast::<c_void>(),
        false,
    )
    .cast::<PgStatShared_HashEntry>();

    if create && shhashent.is_null() {
        let mut shfound: bool = false;

        /*
         * It's possible that somebody created the entry since the above
         * lookup. If so, fall through to the same path as if we'd have if it
         * already had been created before the dshash_find() calls.
         */
        shhashent = dshash_find_or_insert(
            pgStatLocal.shared_hash,
            (&raw const key).cast::<c_void>(),
            &raw mut shfound,
        )
        .cast::<PgStatShared_HashEntry>();
        if !shfound {
            shheader = pgstat_init_entry(kind, shhashent);
            if shheader.is_null() {
                /*
                 * Failed the allocation of a new entry, so clean up both the
                 * local reference and the shared hashtable before giving up.
                 * Clean the local state first, since releasing the dshash
                 * lock can process a pending interrupt.
                 */
                pgstat_release_entry_ref(key, entry_ref, false);
                dshash_delete_entry(pgStatLocal.shared_hash, shhashent.cast::<c_void>());

                ereport!(
                    ERROR,
                    errcode(ERRCODE_OUT_OF_MEMORY),
                    errmsg!("out of memory"),
                    errdetail!(
                        "Failed while allocating entry %u/%u/%llu.",
                        key.kind,
                        key.dboid,
                        key.objid
                    )
                );
            }
            pgstat_acquire_entry_ref(entry_ref, shhashent, shheader);

            if !created_entry.is_null() {
                *created_entry = true;
            }

            return entry_ref;
        }
    }

    if shhashent.is_null() {
        /*
         * If we're not creating, delete the reference again. In all
         * likelihood it's just a stats lookup - no point wasting memory for a
         * shared ref to nothing...
         */
        pgstat_release_entry_ref(key, entry_ref, false);

        null_mut()
    } else {
        /*
         * Can get here either because dshash_find() found a match, or if
         * dshash_find_or_insert() found a concurrently inserted entry.
         */

        if (*shhashent).dropped && create {
            /*
             * There are legitimate cases where the old stats entry might not
             * yet have been dropped by the time it's reused. The most obvious
             * case are replication slot stats, where a new slot can be
             * created with the same index just after dropping. But oid
             * wraparound can lead to other cases as well. We just reset the
             * stats to their plain state, while incrementing its "generation"
             * in the shared entry for any remaining local references.
             */
            shheader = pgstat_reinit_entry(kind, shhashent);
            pgstat_acquire_entry_ref(entry_ref, shhashent, shheader);

            if !created_entry.is_null() {
                *created_entry = true;
            }

            entry_ref
        } else if (*shhashent).dropped {
            dshash_release_lock(pgStatLocal.shared_hash, shhashent.cast::<c_void>());
            pgstat_release_entry_ref(key, entry_ref, false);

            null_mut()
        } else {
            shheader =
                dsa_get_address(pgStatLocal.dsa, (*shhashent).body).cast::<PgStatShared_Common>();
            pgstat_acquire_entry_ref(entry_ref, shhashent, shheader);

            entry_ref
        }
    }
}

unsafe fn pgstat_release_entry_ref(
    key: PgStat_HashKey,
    entry_ref: *mut PgStat_EntryRef,
    discard_pending: bool,
) {
    pg_func!(pgstat_release_entry_ref);

    if !entry_ref.is_null() && !(*entry_ref).pending.is_null() {
        if discard_pending {
            pgstat_delete_pending_entry(entry_ref);
        } else {
            elog!(ERROR, "releasing ref with pending data");
        }
    }

    if !entry_ref.is_null() && !(*entry_ref).shared_stats.is_null() {
        Assert!((*(*entry_ref).shared_stats).magic == 0xdeadbeef);
        Assert!((*entry_ref).pending.is_null());

        /*
         * This can't race with another backend looking up the stats entry and
         * increasing the refcount because it is not "legal" to create
         * additional references to dropped entries.
         */
        if pg_atomic_fetch_sub_u32(&raw mut (*(*entry_ref).shared_entry).refcount, 1) == 1 {
            let shent: *mut PgStatShared_HashEntry;

            /*
             * We're the last referrer.  Before we get the lock, the entry may
             * have been reinitialized, or freed and created again, so look it
             * up by key.  If it is gone, it got already dropped and freed.
             */
            shent = dshash_find(
                pgStatLocal.shared_hash,
                (&raw const key).cast::<c_void>(),
                true,
            )
            .cast::<PgStatShared_HashEntry>();

            if !shent.is_null() {
                if (*shent).dropped && pg_atomic_read_u32(&raw mut (*shent).refcount) == 0 {
                    /* Entry dropped and unreferenced, so free it. */
                    pgstat_free_entry(shent, null_mut());
                } else {
                    /* Entry reinitialized or created again, still in use. */
                    dshash_release_lock(pgStatLocal.shared_hash, shent.cast::<c_void>());
                }
            }
        }
    }

    if !pgstat_entry_ref_hash_delete(pgStatEntryRefHash, key) {
        elog!(ERROR, "entry ref vanished before deletion");
    }

    if !entry_ref.is_null() {
        pfree(entry_ref.cast::<c_void>());
    }
}

/*
 * Acquire exclusive lock on the entry.
 *
 * If nowait is true, it's just a conditional acquire, and the result
 * *must* be checked to verify success.
 * If nowait is false, waits as necessary, always returning true.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_lock_entry(entry_ref: *mut PgStat_EntryRef, nowait: bool) -> bool {
    let lock: *mut LWLock = &raw mut (*(*entry_ref).shared_stats).lock;

    if nowait {
        return LWLockConditionalAcquire(lock, LW_EXCLUSIVE);
    }

    LWLockAcquire(lock, LW_EXCLUSIVE);
    true
}

/*
 * Acquire shared lock on the entry.
 *
 * Separate from pgstat_lock_entry() as most callers will need to lock
 * exclusively.  The wait semantics are identical.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_lock_entry_shared(
    entry_ref: *mut PgStat_EntryRef,
    nowait: bool,
) -> bool {
    let lock: *mut LWLock = &raw mut (*(*entry_ref).shared_stats).lock;

    if nowait {
        return LWLockConditionalAcquire(lock, LW_SHARED);
    }

    LWLockAcquire(lock, LW_SHARED);
    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_unlock_entry(entry_ref: *mut PgStat_EntryRef) {
    LWLockRelease(&raw mut (*(*entry_ref).shared_stats).lock);
}

/*
 * Helper function to fetch and lock shared stats.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_get_entry_ref_locked(
    kind: PgStat_Kind,
    dboid: Oid,
    objid: uint64,
    nowait: bool,
) -> *mut PgStat_EntryRef {
    let entry_ref: *mut PgStat_EntryRef;

    /* find shared table stats entry corresponding to the local entry */
    entry_ref = pgstat_get_entry_ref(kind, dboid, objid, true, null_mut());

    /* lock the shared entry to protect the content, skip if failed */
    if !pgstat_lock_entry(entry_ref, nowait) {
        return null_mut();
    }

    entry_ref
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_request_entry_refs_gc() {
    pg_atomic_fetch_add_u64(&raw mut (*pgStatLocal.shmem).gc_request_count, 1);
}

unsafe fn pgstat_need_entry_refs_gc() -> bool {
    let curage: uint64;

    if pgStatEntryRefHash.is_null() {
        return false;
    }

    /* should have been initialized when creating pgStatEntryRefHash */
    Assert!(pgStatSharedRefAge != 0);

    curage = pg_atomic_read_u64(&raw mut (*pgStatLocal.shmem).gc_request_count);

    pgStatSharedRefAge as uint64 != curage
}

unsafe fn pgstat_gc_entry_refs() {
    let mut i: MaybeUninit<pgstat_entry_ref_hash_iterator> = MaybeUninit::uninit();
    let mut ent: *mut PgStat_EntryRefHashEntry;
    let curage: uint64;

    curage = pg_atomic_read_u64(&raw mut (*pgStatLocal.shmem).gc_request_count);
    Assert!(curage != 0);

    /*
     * Some entries have been dropped or reinitialized.  Invalidate cache
     * pointer to them.
     */
    pgstat_entry_ref_hash_start_iterate(pgStatEntryRefHash, i.as_mut_ptr());
    loop {
        ent = pgstat_entry_ref_hash_iterate(pgStatEntryRefHash, i.as_mut_ptr());
        if ent.is_null() {
            break;
        }
        let entry_ref: *mut PgStat_EntryRef = (*ent).entry_ref;

        Assert!(
            (*entry_ref).shared_stats.is_null() || (*(*entry_ref).shared_stats).magic == 0xdeadbeef
        );

        /* A NULL shared_entry marks a partial reference. */
        if (*entry_ref).shared_entry.is_null() {
            Assert!((*entry_ref).shared_stats.is_null());
            Assert!((*entry_ref).pending.is_null());
            pgstat_release_entry_ref((*ent).key, entry_ref, false);
            continue;
        }

        /*
         * "generation" checks for the case of entries being reinitialized,
         * and "dropped" for the case where these are..  dropped.
         */
        if !(*(*entry_ref).shared_entry).dropped
            && pg_atomic_read_u32(&raw mut (*(*entry_ref).shared_entry).generation)
                == (*entry_ref).generation
        {
            continue;
        }

        /* cannot gc shared ref that has pending data */
        if !(*entry_ref).pending.is_null() {
            continue;
        }

        pgstat_release_entry_ref((*ent).key, entry_ref, false);
    }

    pgStatSharedRefAge = curage as c_int;
}

unsafe fn pgstat_release_matching_entry_refs(
    discard_pending: bool,
    match_: ReleaseMatchCB,
    match_data: Datum,
) {
    let mut i: MaybeUninit<pgstat_entry_ref_hash_iterator> = MaybeUninit::uninit();
    let mut ent: *mut PgStat_EntryRefHashEntry;

    if pgStatEntryRefHash.is_null() {
        return;
    }

    pgstat_entry_ref_hash_start_iterate(pgStatEntryRefHash, i.as_mut_ptr());

    loop {
        ent = pgstat_entry_ref_hash_iterate(pgStatEntryRefHash, i.as_mut_ptr());
        if ent.is_null() {
            break;
        }
        Assert!(!(*ent).entry_ref.is_null());

        if match_.is_some() && !match_.unwrap_unchecked()(ent, match_data) {
            continue;
        }

        pgstat_release_entry_ref((*ent).key, (*ent).entry_ref, discard_pending);
    }
}

/*
 * Release all local references to shared stats entries.
 *
 * When a process exits it cannot do so while still holding references onto
 * stats entries, otherwise the shared stats entries could never be freed.
 */
unsafe fn pgstat_release_all_entry_refs(discard_pending: bool) {
    if pgStatEntryRefHash.is_null() {
        return;
    }

    pgstat_release_matching_entry_refs(discard_pending, None, 0 as Datum);
    Assert!((*pgStatEntryRefHash).members == 0);
    pgstat_entry_ref_hash_destroy(pgStatEntryRefHash);
    pgStatEntryRefHash = null_mut();
}

unsafe fn match_db(ent: *mut PgStat_EntryRefHashEntry, match_data: Datum) -> bool {
    let dboid: Oid = DatumGetObjectId(match_data);

    (*ent).key.dboid == dboid
}

unsafe fn pgstat_release_db_entry_refs(dboid: Oid) {
    pgstat_release_matching_entry_refs(
        /* discard pending = */ true,
        Some(match_db),
        ObjectIdGetDatum(dboid),
    );
}

/* ------------------------------------------------------------
 * Dropping and resetting of stats entries
 * ------------------------------------------------------------
 */

unsafe fn pgstat_free_entry(shent: *mut PgStatShared_HashEntry, hstat: *mut dshash_seq_status) {
    let pdsa: dsa_pointer;
    let kind: PgStat_Kind = (*shent).key.kind;

    /*
     * Fetch dsa pointer before deleting entry - that way we can free the
     * memory after releasing the lock.
     */
    pdsa = (*shent).body;

    if hstat.is_null() {
        dshash_delete_entry(pgStatLocal.shared_hash, shent.cast::<c_void>());
    } else {
        dshash_delete_current(hstat);
    }

    dsa_free(pgStatLocal.dsa, pdsa);

    /* Decrement entry count, if required. */
    if PgStat_KindInfo::track_entry_count_raw(pgstat_get_kind_info(kind)) {
        pg_atomic_sub_fetch_u64(
            (&raw mut (*pgStatLocal.shmem).entry_counts)
                .cast::<pg_atomic_uint64>()
                .add(kind.wrapping_sub(1) as usize),
            1,
        );
    }
}

/*
 * Helper for both pgstat_drop_database_and_contents() and
 * pgstat_drop_entry(). If hstat is non-null delete the shared entry using
 * dshash_delete_current(), otherwise use dshash_delete_entry(). In either
 * case the entry needs to be already locked.
 */
unsafe fn pgstat_drop_entry_internal(
    shent: *mut PgStatShared_HashEntry,
    hstat: *mut dshash_seq_status,
) -> bool {
    Assert!((*shent).body != InvalidDsaPointer);

    /* should already have released local reference */
    if !pgStatEntryRefHash.is_null() {
        Assert!(pgstat_entry_ref_hash_lookup(pgStatEntryRefHash, (*shent).key).is_null());
    }

    /*
     * Signal that the entry is dropped - this will eventually cause other
     * backends to release their references.
     */
    Assert!(!(*shent).dropped);
    (*shent).dropped = true;

    /* release refcount marking entry as not dropped */
    if pg_atomic_sub_fetch_u32(&raw mut (*shent).refcount, 1) == 0 {
        pgstat_free_entry(shent, hstat);
        true
    } else {
        if hstat.is_null() {
            dshash_release_lock(pgStatLocal.shared_hash, shent.cast::<c_void>());
        }
        false
    }
}

/*
 * Drop stats for the database and all the objects inside that database.
 */
unsafe fn pgstat_drop_database_and_contents(dboid: Oid) {
    let mut hstat: MaybeUninit<dshash_seq_status> = MaybeUninit::uninit();
    let mut p: *mut PgStatShared_HashEntry;
    let mut not_freed_count: uint64 = 0;

    Assert!(OidIsValid(dboid));

    Assert!(!pgStatLocal.shared_hash.is_null());

    /*
     * This backend might very well be the only backend holding a reference to
     * about-to-be-dropped entries. Ensure that we're not preventing it from
     * being cleaned up till later.
     *
     * Doing this separately from the dshash iteration below avoids having to
     * do so while holding a partition lock on the shared hashtable.
     */
    pgstat_release_db_entry_refs(dboid);

    /* some of the dshash entries are to be removed, take exclusive lock. */
    dshash_seq_init(hstat.as_mut_ptr(), pgStatLocal.shared_hash, true);
    loop {
        p = dshash_seq_next(hstat.as_mut_ptr()).cast::<PgStatShared_HashEntry>();
        if p.is_null() {
            break;
        }
        if (*p).dropped {
            continue;
        }

        if (*p).key.dboid != dboid {
            continue;
        }

        if !pgstat_drop_entry_internal(p, hstat.as_mut_ptr()) {
            /*
             * Even statistics for a dropped database might currently be
             * accessed (consider e.g. database stats for pg_stat_database).
             */
            not_freed_count += 1;
        }
    }
    dshash_seq_term(hstat.as_mut_ptr());

    /*
     * If some of the stats data could not be freed, signal the reference
     * holders to run garbage collection of their cached pgStatLocal.shmem.
     */
    if not_freed_count > 0 {
        pgstat_request_entry_refs_gc();
    }
}

/*
 * Drop a single stats entry.
 *
 * This routine returns false if the stats entry of the dropped object could
 * not be freed, true otherwise.
 *
 * If missing_ok is true, skip entries that have been concurrently dropped.
 *
 * The callers of this function should call pgstat_request_entry_refs_gc()
 * if the stats entry could not be freed, to ensure that this entry's memory
 * can be reclaimed later by a different backend calling
 * pgstat_gc_entry_refs().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_drop_entry(
    kind: PgStat_Kind,
    dboid: Oid,
    objid: uint64,
    missing_ok: bool,
) -> bool {
    pg_func!(pgstat_drop_entry);

    let mut key: PgStat_HashKey = core::mem::zeroed(); /* = {0} */
    let shent: *mut PgStatShared_HashEntry;
    let mut freed: bool = true;

    key.kind = kind;
    key.dboid = dboid;
    key.objid = objid;

    /* delete local reference */
    if !pgStatEntryRefHash.is_null() {
        let lohashent: *mut PgStat_EntryRefHashEntry =
            pgstat_entry_ref_hash_lookup(pgStatEntryRefHash, key);

        if !lohashent.is_null() {
            pgstat_release_entry_ref((*lohashent).key, (*lohashent).entry_ref, true);
        }
    }

    /* mark entry in shared hashtable as deleted, drop if possible */
    shent = dshash_find(
        pgStatLocal.shared_hash,
        (&raw const key).cast::<c_void>(),
        true,
    )
    .cast::<PgStatShared_HashEntry>();
    if !shent.is_null() {
        if (*shent).dropped {
            if !missing_ok {
                elog!(
                    ERROR,
                    "trying to drop stats entry already dropped: kind=%s dboid=%u objid=%llu refcount=%u generation=%u",
                    (*pgstat_get_kind_info((*shent).key.kind)).name,
                    (*shent).key.dboid,
                    (*shent).key.objid,
                    pg_atomic_read_u32(&raw mut (*shent).refcount),
                    pg_atomic_read_u32(&raw mut (*shent).generation)
                );
            }
            dshash_release_lock(pgStatLocal.shared_hash, shent.cast::<c_void>());
            return true;
        }

        freed = pgstat_drop_entry_internal(shent, null_mut());

        /*
         * Database stats contain other stats. Drop those as well when
         * dropping the database. XXX: Perhaps this should be done in a
         * slightly more principled way? But not obvious what that'd look
         * like, and so far this is the only case...
         */
        if key.kind == PGSTAT_KIND_DATABASE as PgStat_Kind {
            pgstat_drop_database_and_contents(key.dboid);
        }
    }

    freed
}

/*
 * Scan through the shared hashtable of stats, dropping statistics if
 * approved by the optional do_drop() function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_drop_matching_entries(
    do_drop: Option<unsafe extern "C" fn(*mut PgStatShared_HashEntry, Datum) -> bool>,
    match_data: Datum,
) {
    let mut hstat: MaybeUninit<dshash_seq_status> = MaybeUninit::uninit();
    let mut ps: *mut PgStatShared_HashEntry;
    let mut not_freed_count: uint64 = 0;

    /* entries are removed, take an exclusive lock */
    dshash_seq_init(hstat.as_mut_ptr(), pgStatLocal.shared_hash, true);
    loop {
        ps = dshash_seq_next(hstat.as_mut_ptr()).cast::<PgStatShared_HashEntry>();
        if ps.is_null() {
            break;
        }
        if (*ps).dropped {
            continue;
        }

        if do_drop.is_some() && !do_drop.unwrap_unchecked()(ps, match_data) {
            continue;
        }

        /* delete local reference */
        if !pgStatEntryRefHash.is_null() {
            let lohashent: *mut PgStat_EntryRefHashEntry =
                pgstat_entry_ref_hash_lookup(pgStatEntryRefHash, (*ps).key);

            if !lohashent.is_null() {
                pgstat_release_entry_ref((*lohashent).key, (*lohashent).entry_ref, true);
            }
        }

        if !pgstat_drop_entry_internal(ps, hstat.as_mut_ptr()) {
            not_freed_count += 1;
        }
    }
    dshash_seq_term(hstat.as_mut_ptr());

    if not_freed_count > 0 {
        pgstat_request_entry_refs_gc();
    }
}

/*
 * Scan through the shared hashtable of stats and drop all entries.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_drop_all_entries() {
    pgstat_drop_matching_entries(None, 0 as Datum);
}

unsafe fn shared_stat_reset_contents(
    kind: PgStat_Kind,
    header: *mut PgStatShared_Common,
    ts: TimestampTz,
) {
    let kind_info: *const PgStat_KindInfo = pgstat_get_kind_info(kind);

    memset(
        pgstat_get_entry_data(kind, header),
        0,
        pgstat_get_entry_len(kind),
    );

    if (*kind_info).reset_timestamp_cb.is_some() {
        (*kind_info).reset_timestamp_cb.unwrap_unchecked()(header, ts);
    }
}

/*
 * Reset one variable-numbered stats entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_reset_entry(
    kind: PgStat_Kind,
    dboid: Oid,
    objid: uint64,
    ts: TimestampTz,
) {
    let entry_ref: *mut PgStat_EntryRef;

    Assert!(!PgStat_KindInfo::fixed_amount_raw(pgstat_get_kind_info(
        kind
    )));

    entry_ref = pgstat_get_entry_ref(kind, dboid, objid, false, null_mut());
    if entry_ref.is_null() || (*(*entry_ref).shared_entry).dropped {
        return;
    }

    let _ = pgstat_lock_entry(entry_ref, false);
    shared_stat_reset_contents(kind, (*entry_ref).shared_stats, ts);
    pgstat_unlock_entry(entry_ref);
}

/*
 * Scan through the shared hashtable of stats, resetting statistics if
 * approved by the provided do_reset() function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_reset_matching_entries(
    do_reset: Option<unsafe extern "C" fn(*mut PgStatShared_HashEntry, Datum) -> bool>,
    match_data: Datum,
    ts: TimestampTz,
) {
    let mut hstat: MaybeUninit<dshash_seq_status> = MaybeUninit::uninit();
    let mut p: *mut PgStatShared_HashEntry;

    /* dshash entry is not modified, take shared lock */
    dshash_seq_init(hstat.as_mut_ptr(), pgStatLocal.shared_hash, false);
    loop {
        p = dshash_seq_next(hstat.as_mut_ptr()).cast::<PgStatShared_HashEntry>();
        if p.is_null() {
            break;
        }
        let header: *mut PgStatShared_Common;

        if (*p).dropped {
            continue;
        }

        if !do_reset.unwrap_unchecked()(p, match_data) {
            continue;
        }

        header = dsa_get_address(pgStatLocal.dsa, (*p).body).cast::<PgStatShared_Common>();

        LWLockAcquire(&raw mut (*header).lock, LW_EXCLUSIVE);

        shared_stat_reset_contents((*p).key.kind, header, ts);

        LWLockRelease(&raw mut (*header).lock);
    }
    dshash_seq_term(hstat.as_mut_ptr());
}

unsafe extern "C" fn match_kind(p: *mut PgStatShared_HashEntry, match_data: Datum) -> bool {
    (*p).key.kind == DatumGetInt32(match_data) as uint32
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_reset_entries_of_kind(kind: PgStat_Kind, ts: TimestampTz) {
    pgstat_reset_matching_entries(Some(match_kind), Int32GetDatum(kind as int32), ts);
}

unsafe fn pgstat_setup_memcxt() {
    if unlikely(pgStatSharedRefContext.is_null()) {
        pgStatSharedRefContext = AllocSetContextCreate(
            TopMemoryContext,
            c"PgStat Shared Ref",
            /* ALLOCSET_SMALL_SIZES */
            ALLOCSET_SMALL_MINSIZE as Size,
            ALLOCSET_SMALL_INITSIZE as Size,
            ALLOCSET_SMALL_MAXSIZE as Size,
        );
    }
    if unlikely(pgStatEntryRefHashContext.is_null()) {
        pgStatEntryRefHashContext = AllocSetContextCreate(
            TopMemoryContext,
            c"PgStat Shared Ref Hash",
            /* ALLOCSET_SMALL_SIZES */
            ALLOCSET_SMALL_MINSIZE as Size,
            ALLOCSET_SMALL_INITSIZE as Size,
            ALLOCSET_SMALL_MAXSIZE as Size,
        );
    }
}
