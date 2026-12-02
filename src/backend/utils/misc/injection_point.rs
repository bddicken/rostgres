/*-------------------------------------------------------------------------
 *
 * injection_point.rs
 *	  Routines to control and run injection points in the code.
 *
 * Injection points can be used to run arbitrary code by attaching callbacks
 * that would be executed in place of the named injection point.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/misc/injection_point.rs
 *
 * Ported from injection_point.c.
 *
 *-------------------------------------------------------------------------
 */

#[allow(unused_imports)]
use core::ffi::{c_char, c_int, c_uint, c_void};
#[allow(unused_imports)]
use core::mem::{MaybeUninit, size_of, transmute};
#[allow(unused_imports)]
use core::ptr::null_mut;

#[allow(unused_imports)]
use pg_sys::libc::{memcmp, memcpy, memset, strcmp, strlen};
use pg_sys::*;

pg_check_decl!(InjectionPointAttach(_, _, _, _, _));
pg_check_decl!(InjectionPointDetach(_));
pg_check_decl!(InjectionPointLoad(_));
pg_check_decl!(InjectionPointRun(_, _));
pg_check_decl!(InjectionPointCached(_, _));
pg_check_decl!(IsInjectionPointAttached(_));
pg_check_decl!(InjectionPointList());

/* #ifdef USE_INJECTION_POINTS */

/* Field sizes */
#[cfg(USE_INJECTION_POINTS)]
const INJ_NAME_MAXLEN: c_int = 64;
#[cfg(USE_INJECTION_POINTS)]
const INJ_LIB_MAXLEN: c_int = 128;
#[cfg(USE_INJECTION_POINTS)]
const INJ_FUNC_MAXLEN: c_int = 128;
#[cfg(USE_INJECTION_POINTS)]
const INJ_PRIVATE_MAXLEN: c_int = 1024;

/* Single injection point stored in shared memory */
#[cfg(USE_INJECTION_POINTS)]
#[repr(C)]
struct InjectionPointEntry {
    /*
     * Because injection points need to be usable without LWLocks, we use a
     * generation counter on each entry to allow safe, lock-free reading.
     *
     * To read an entry, first read the current 'generation' value.  If it's
     * even, then the slot is currently unused, and odd means it's in use.
     * When reading the other fields, beware that they may change while
     * reading them, if the entry is released and reused!  After reading the
     * other fields, read 'generation' again: if its value hasn't changed, you
     * can be certain that the other fields you read are valid.  Otherwise,
     * the slot was concurrently recycled, and you should ignore it.
     *
     * When adding an entry, you must store all the other fields first, and
     * then update the generation number, with an appropriate memory barrier
     * in between. In addition to that protocol, you must also hold
     * InjectionPointLock, to prevent two backends from modifying the array at
     * the same time.
     */
    generation: pg_atomic_uint64,

    name: [c_char; INJ_NAME_MAXLEN as usize], /* point name */
    library: [c_char; INJ_LIB_MAXLEN as usize], /* library */
    function: [c_char; INJ_FUNC_MAXLEN as usize], /* function */

    /*
     * Opaque data area that modules can use to pass some custom data to
     * callbacks, registered when attached.
     */
    private_data: [c_char; INJ_PRIVATE_MAXLEN as usize],
}

#[cfg(USE_INJECTION_POINTS)]
const MAX_INJECTION_POINTS: c_int = 128;

/*
 * Shared memory array of active injection points.
 *
 * 'max_inuse' is the highest index currently in use, plus one.  It's just an
 * optimization to avoid scanning through the whole entry, in the common case
 * that there are no injection points, or only a few.
 */
#[cfg(USE_INJECTION_POINTS)]
#[repr(C)]
struct InjectionPointsCtl {
    max_inuse: pg_atomic_uint32,
    entries: [InjectionPointEntry; MAX_INJECTION_POINTS as usize],
}

/*
 * NON_EXEC_STATIC InjectionPointsCtl *ActiveInjectionPoints;
 *
 * c.h: NON_EXEC_STATIC is empty under EXEC_BACKEND (the variable is global,
 * and utils/injection_point.h declares it), and "static" otherwise.
 */
#[cfg(USE_INJECTION_POINTS)]
#[cfg_attr(EXEC_BACKEND, unsafe(no_mangle))]
static mut ActiveInjectionPoints: *mut InjectionPointsCtl = null_mut();

/*
 * Backend local cache of injection callbacks already loaded, stored in
 * TopMemoryContext.
 */
#[cfg(USE_INJECTION_POINTS)]
#[repr(C)]
struct InjectionPointCacheEntry {
    name: [c_char; INJ_NAME_MAXLEN as usize],
    private_data: [c_char; INJ_PRIVATE_MAXLEN as usize],
    callback: InjectionPointCallback,

    /*
     * Shmem slot and copy of its generation number when this cache entry was
     * created.  They can be used to validate if the cached entry is still
     * valid.
     */
    slot_idx: c_int,
    generation: uint64,
}

#[cfg(USE_INJECTION_POINTS)]
static mut InjectionPointCache: *mut HTAB = null_mut();

/*
 * static void InjectionPointShmemRequest(void *arg);
 * static void InjectionPointShmemInit(void *arg);
 *
 * Forward declarations, which Rust does not need.
 */

/*
 * injection_point_cache_add
 *
 * Add an injection point to the local cache.
 */
#[cfg(USE_INJECTION_POINTS)]
unsafe fn injection_point_cache_add(
    name: *const c_char,
    slot_idx: c_int,
    generation: uint64,
    callback: InjectionPointCallback,
    private_data: *const c_void,
) -> *mut InjectionPointCacheEntry {
    let entry: *mut InjectionPointCacheEntry;
    let mut found: bool = false;

    /* If first time, initialize */
    if InjectionPointCache.is_null() {
        /* uninitialized in the C */
        let mut hash_ctl: HASHCTL = core::mem::zeroed();

        hash_ctl.keysize = size_of::<[c_char; INJ_NAME_MAXLEN as usize]>();
        hash_ctl.entrysize = size_of::<InjectionPointCacheEntry>();
        hash_ctl.hcxt = TopMemoryContext;

        InjectionPointCache = hash_create(
            c"InjectionPoint cache hash".as_ptr(),
            MAX_INJECTION_POINTS as int64,
            &raw const hash_ctl,
            HASH_ELEM | HASH_STRINGS | HASH_CONTEXT,
        );
    }

    entry = hash_search(InjectionPointCache, name.cast(), HASH_ENTER, &raw mut found)
        .cast::<InjectionPointCacheEntry>();

    Assert!(!found);
    strlcpy(
        (&raw mut (*entry).name).cast::<c_char>(),
        name,
        size_of::<[c_char; INJ_NAME_MAXLEN as usize]>() as _,
    );
    (*entry).slot_idx = slot_idx;
    (*entry).generation = generation;
    (*entry).callback = callback;
    memcpy(
        (&raw mut (*entry).private_data).cast(),
        private_data,
        INJ_PRIVATE_MAXLEN as usize,
    );

    entry
}

/*
 * injection_point_cache_remove
 *
 * Remove entry from the local cache.  Note that this leaks a callback
 * loaded but removed later on, which should have no consequence from
 * a testing perspective.
 */
#[cfg(USE_INJECTION_POINTS)]
unsafe fn injection_point_cache_remove(name: *const c_char) {
    let mut found: bool = false; /* PG_USED_FOR_ASSERTS_ONLY */

    let _ = hash_search(
        InjectionPointCache,
        name.cast(),
        HASH_REMOVE,
        &raw mut found,
    );
    Assert!(found);
}

/*
 * injection_point_cache_load
 *
 * Load an injection point into the local cache.
 */
#[cfg(USE_INJECTION_POINTS)]
unsafe fn injection_point_cache_load(
    entry: *mut InjectionPointEntry,
    slot_idx: c_int,
    generation: uint64,
) -> *mut InjectionPointCacheEntry {
    pg_func!(injection_point_cache_load);
    /* uninitialized in the C; snprintf() fills it */
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let injection_callback_local: *mut c_void;

    snprintf!(
        path.as_mut_ptr(),
        MAXPGPATH as usize,
        "%s/%s%s",
        (&raw const pkglib_path).cast::<c_char>(),
        (&raw const (*entry).library).cast::<c_char>(),
        DLSUFFIX.as_ptr()
    );

    if !pg_file_exists(path.as_ptr()) {
        elog!(
            ERROR,
            "could not find library \"%s\" for injection point \"%s\"",
            path.as_ptr(),
            (&raw const (*entry).name).cast::<c_char>()
        );
    }

    injection_callback_local = load_external_function(
        path.as_ptr(),
        (&raw const (*entry).function).cast::<c_char>(),
        false,
        null_mut(),
    );

    if injection_callback_local.is_null() {
        elog!(
            ERROR,
            "could not find function \"%s\" in library \"%s\" for injection point \"%s\"",
            (&raw const (*entry).function).cast::<c_char>(),
            path.as_ptr(),
            (&raw const (*entry).name).cast::<c_char>()
        );
    }

    /* add it to the local cache */
    injection_point_cache_add(
        (&raw const (*entry).name).cast::<c_char>(),
        slot_idx,
        generation,
        /* void * converted to the function pointer type, as the C does */
        transmute::<*mut c_void, InjectionPointCallback>(injection_callback_local),
        (&raw const (*entry).private_data).cast::<c_void>(),
    )
}

/*
 * injection_point_cache_get
 *
 * Retrieve an injection point from the local cache, if any.
 */
#[cfg(USE_INJECTION_POINTS)]
unsafe fn injection_point_cache_get(name: *const c_char) -> *mut InjectionPointCacheEntry {
    let mut found: bool = false;
    let entry: *mut InjectionPointCacheEntry;

    /* no callback if no cache yet */
    if InjectionPointCache.is_null() {
        return null_mut();
    }

    entry = hash_search(InjectionPointCache, name.cast(), HASH_FIND, &raw mut found)
        .cast::<InjectionPointCacheEntry>();

    if found {
        return entry;
    }

    null_mut()
}

#[cfg(USE_INJECTION_POINTS)]
#[unsafe(no_mangle)]
pub static InjectionPointShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(InjectionPointShmemRequest),
    init_fn: Some(InjectionPointShmemInit),
    attach_fn: None,
    opaque_arg: null_mut(),
};

/* InjectionPointShmemCallbacks has the type storage/subsystems.h declares */
#[cfg(USE_INJECTION_POINTS)]
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::InjectionPointShmemCallbacks,
            &raw const InjectionPointShmemCallbacks,
        ];
    }
};

/*
 * Reserve space for the dynamic shared hash table
 */
#[cfg(USE_INJECTION_POINTS)]
unsafe extern "C" fn InjectionPointShmemRequest(_arg: *mut c_void) {
    ShmemRequestStruct!(
        name: c"InjectionPoint hash".as_ptr(),
        size: size_of::<InjectionPointsCtl>() as isize,
        ptr: (&raw mut ActiveInjectionPoints).cast::<*mut c_void>(),
    );
}

#[cfg(USE_INJECTION_POINTS)]
unsafe extern "C" fn InjectionPointShmemInit(_arg: *mut c_void) {
    pg_atomic_init_u32(&raw mut (*ActiveInjectionPoints).max_inuse, 0);
    let mut i: c_int = 0;
    while i < MAX_INJECTION_POINTS {
        pg_atomic_init_u64(
            &raw mut (*(&raw mut (*ActiveInjectionPoints).entries)
                .cast::<InjectionPointEntry>()
                .offset(i as isize))
            .generation,
            0,
        );
        i += 1;
    }
}
/* #endif  USE_INJECTION_POINTS */

/*
 * Attach a new injection point.
 */
#[unsafe(no_mangle)]
#[cfg_attr(not(USE_INJECTION_POINTS), allow(unused_variables))]
#[allow(clippy::manual_is_multiple_of)] /* the C's % */
pub unsafe extern "C" fn InjectionPointAttach(
    name: *const c_char,
    library: *const c_char,
    function: *const c_char,
    private_data: *const c_void,
    private_data_size: c_int,
) {
    pg_func!(InjectionPointAttach);

    #[cfg(USE_INJECTION_POINTS)]
    {
        let mut entry: *mut InjectionPointEntry;
        let mut generation: uint64;
        let max_inuse: uint32;
        let mut free_idx: c_int;

        if strlen(name) >= INJ_NAME_MAXLEN as usize {
            elog!(
                ERROR,
                "injection point name %s too long (maximum of %u characters)",
                name,
                (INJ_NAME_MAXLEN - 1) as c_uint
            );
        }
        if strlen(library) >= INJ_LIB_MAXLEN as usize {
            elog!(
                ERROR,
                "injection point library %s too long (maximum of %u characters)",
                library,
                (INJ_LIB_MAXLEN - 1) as c_uint
            );
        }
        if strlen(function) >= INJ_FUNC_MAXLEN as usize {
            elog!(
                ERROR,
                "injection point function %s too long (maximum of %u characters)",
                function,
                (INJ_FUNC_MAXLEN - 1) as c_uint
            );
        }
        if private_data_size > INJ_PRIVATE_MAXLEN {
            elog!(
                ERROR,
                "injection point data too long (maximum of %u bytes)",
                INJ_PRIVATE_MAXLEN as c_uint
            );
        }

        /*
         * Allocate and register a new injection point.  A new point should not
         * exist.  For testing purposes this should be fine.
         */
        LWLockAcquire(InjectionPointLock(), LW_EXCLUSIVE);
        max_inuse = pg_atomic_read_u32(&raw mut (*ActiveInjectionPoints).max_inuse);
        free_idx = -1;

        let mut idx: c_int = 0;
        while (idx as uint32) < max_inuse {
            entry = (&raw mut (*ActiveInjectionPoints).entries)
                .cast::<InjectionPointEntry>()
                .offset(idx as isize);
            generation = pg_atomic_read_u64(&raw mut (*entry).generation);
            if generation % 2 == 0 {
                /*
                 * Found a free slot where we can add the new entry, but keep
                 * going so that we will find out if the entry already exists.
                 */
                if free_idx == -1 {
                    free_idx = idx;
                }
            } else if strcmp((&raw const (*entry).name).cast::<c_char>(), name) == 0 {
                elog!(ERROR, "injection point \"%s\" already defined", name);
            }
            idx += 1;
        }
        if free_idx == -1 {
            if max_inuse == MAX_INJECTION_POINTS as uint32 {
                elog!(ERROR, "too many injection points");
            }
            free_idx = max_inuse as c_int;
        }
        entry = (&raw mut (*ActiveInjectionPoints).entries)
            .cast::<InjectionPointEntry>()
            .offset(free_idx as isize);
        generation = pg_atomic_read_u64(&raw mut (*entry).generation);
        Assert!(generation % 2 == 0);

        /* Save the entry */
        strlcpy(
            (&raw mut (*entry).name).cast::<c_char>(),
            name,
            size_of::<[c_char; INJ_NAME_MAXLEN as usize]>() as _,
        );
        strlcpy(
            (&raw mut (*entry).library).cast::<c_char>(),
            library,
            size_of::<[c_char; INJ_LIB_MAXLEN as usize]>() as _,
        );
        strlcpy(
            (&raw mut (*entry).function).cast::<c_char>(),
            function,
            size_of::<[c_char; INJ_FUNC_MAXLEN as usize]>() as _,
        );
        memset(
            (&raw mut (*entry).private_data).cast(),
            0,
            INJ_PRIVATE_MAXLEN as usize,
        );
        if !private_data.is_null() {
            memcpy(
                (&raw mut (*entry).private_data).cast(),
                private_data,
                private_data_size as usize,
            );
        }

        pg_write_barrier();
        pg_atomic_write_u64(&raw mut (*entry).generation, generation.wrapping_add(1));

        if (free_idx + 1) as uint32 > max_inuse {
            pg_atomic_write_u32(
                &raw mut (*ActiveInjectionPoints).max_inuse,
                (free_idx + 1) as uint32,
            );
        }

        LWLockRelease(InjectionPointLock());
    }
    #[cfg(not(USE_INJECTION_POINTS))]
    {
        elog!(ERROR, "injection points are not supported by this build");
    }
}

/*
 * Detach an existing injection point.
 *
 * Returns true if the injection point was detached, false otherwise.
 */
#[unsafe(no_mangle)]
#[cfg_attr(not(USE_INJECTION_POINTS), allow(unused_variables))]
#[allow(clippy::manual_is_multiple_of)] /* the C's % */
pub unsafe extern "C" fn InjectionPointDetach(name: *const c_char) -> bool {
    pg_func!(InjectionPointDetach);

    #[cfg(USE_INJECTION_POINTS)]
    {
        let mut found: bool = false;
        let mut idx: c_int;
        let max_inuse: c_int;

        LWLockAcquire(InjectionPointLock(), LW_EXCLUSIVE);

        /* Find it in the shmem array, and mark the slot as unused */
        max_inuse = pg_atomic_read_u32(&raw mut (*ActiveInjectionPoints).max_inuse) as c_int;
        idx = max_inuse - 1;
        while idx >= 0 {
            let entry: *mut InjectionPointEntry = (&raw mut (*ActiveInjectionPoints).entries)
                .cast::<InjectionPointEntry>()
                .offset(idx as isize);
            let generation: uint64;

            generation = pg_atomic_read_u64(&raw mut (*entry).generation);
            if generation % 2 == 0 {
                idx -= 1;
                continue; /* empty slot */
            }

            if strcmp((&raw const (*entry).name).cast::<c_char>(), name) == 0 {
                Assert!(!found);
                found = true;
                pg_atomic_write_u64(&raw mut (*entry).generation, generation.wrapping_add(1));
                break;
            }
            idx -= 1;
        }

        /* If we just removed the highest-numbered entry, update 'max_inuse' */
        if found && idx == max_inuse - 1 {
            while idx >= 0 {
                let entry: *mut InjectionPointEntry = (&raw mut (*ActiveInjectionPoints).entries)
                    .cast::<InjectionPointEntry>()
                    .offset(idx as isize);
                let generation: uint64;

                generation = pg_atomic_read_u64(&raw mut (*entry).generation);
                if generation % 2 != 0 {
                    break;
                }
                idx -= 1;
            }
            pg_atomic_write_u32(
                &raw mut (*ActiveInjectionPoints).max_inuse,
                (idx + 1) as uint32,
            );
        }
        LWLockRelease(InjectionPointLock());

        found
    }
    #[cfg(not(USE_INJECTION_POINTS))]
    {
        elog!(ERROR, "Injection points are not supported by this build");
        /* return true;  silence compiler */
    }
}

/*
 * Common workhorse of InjectionPointRun() and InjectionPointLoad()
 *
 * Checks if an injection point exists in shared memory, and update
 * the local cache entry accordingly.
 */
#[cfg(USE_INJECTION_POINTS)]
#[allow(unused_assignments)]
#[allow(clippy::manual_is_multiple_of)] /* the C's % */
unsafe fn InjectionPointCacheRefresh(name: *const c_char) -> *mut InjectionPointCacheEntry {
    let max_inuse: uint32;
    let namelen: c_int;
    let mut local_copy: MaybeUninit<InjectionPointEntry> = MaybeUninit::uninit();
    let mut cached: *mut InjectionPointCacheEntry;

    /*
     * First read the number of in-use slots.  More entries can be added or
     * existing ones can be removed while we're reading them.  If the entry
     * we're looking for is concurrently added or removed, we might or might
     * not see it.  That's OK.
     */
    max_inuse = pg_atomic_read_u32(&raw mut (*ActiveInjectionPoints).max_inuse);
    if max_inuse == 0 {
        if !InjectionPointCache.is_null() {
            hash_destroy(InjectionPointCache);
            InjectionPointCache = null_mut();
        }
        return null_mut();
    }

    /*
     * If we have this entry in the local cache already, check if the cached
     * entry is still valid.
     */
    cached = injection_point_cache_get(name);
    if !cached.is_null() {
        let idx: c_int = (*cached).slot_idx;
        let entry: *mut InjectionPointEntry = (&raw mut (*ActiveInjectionPoints).entries)
            .cast::<InjectionPointEntry>()
            .offset(idx as isize);

        if pg_atomic_read_u64(&raw mut (*entry).generation) == (*cached).generation {
            /* still good */
            return cached;
        }
        injection_point_cache_remove(name);
        cached = null_mut();
    }

    /*
     * Search the shared memory array.
     *
     * It's possible that the entry we're looking for is concurrently detached
     * or attached.  Or detached *and* re-attached, to the same slot or a
     * different slot.  Detach and re-attach is not an atomic operation, so
     * it's OK for us to return the old value, NULL, or the new value in such
     * cases.
     */
    namelen = strlen(name) as c_int;
    let mut idx: c_int = 0;
    while (idx as uint32) < max_inuse {
        let entry: *mut InjectionPointEntry = (&raw mut (*ActiveInjectionPoints).entries)
            .cast::<InjectionPointEntry>()
            .offset(idx as isize);
        let generation: uint64;

        /*
         * Read the generation number so that we can detect concurrent
         * modifications.  The read barrier ensures that the generation number
         * is loaded before any of the other fields.
         */
        generation = pg_atomic_read_u64(&raw mut (*entry).generation);
        if generation % 2 == 0 {
            idx += 1;
            continue; /* empty slot */
        }
        pg_read_barrier();

        /* Is this the injection point we're looking for? */
        if memcmp(
            (&raw const (*entry).name).cast(),
            name.cast(),
            namelen.wrapping_add(1) as usize,
        ) != 0
        {
            idx += 1;
            continue;
        }

        /*
         * The entry can change at any time, if the injection point is
         * concurrently detached.  Copy it to local memory, and re-check the
         * generation.  If the generation hasn't changed, we know our local
         * copy is coherent.
         */
        memcpy(
            local_copy.as_mut_ptr().cast(),
            entry.cast(),
            size_of::<InjectionPointEntry>(),
        );

        pg_read_barrier();
        if pg_atomic_read_u64(&raw mut (*entry).generation) != generation {
            /*
             * The entry was concurrently detached.
             *
             * Continue the search, because if the generation number changed,
             * we cannot trust the result of the name comparison we did above.
             * It's theoretically possible that it falsely matched a mixed-up
             * state of the old and new name, if the slot was recycled with a
             * different name.
             */
            idx += 1;
            continue;
        }

        /* Success! Load it into the cache and return it */
        return injection_point_cache_load(local_copy.as_mut_ptr(), idx, generation);
    }
    null_mut()
}

/*
 * Load an injection point into the local cache.
 *
 * This is useful to be able to load an injection point before running it,
 * especially if the injection point is called in a code path where memory
 * allocations cannot happen, like critical sections.
 */
#[unsafe(no_mangle)]
#[cfg_attr(not(USE_INJECTION_POINTS), allow(unused_variables))]
pub unsafe extern "C" fn InjectionPointLoad(name: *const c_char) {
    pg_func!(InjectionPointLoad);

    #[cfg(USE_INJECTION_POINTS)]
    {
        InjectionPointCacheRefresh(name);
    }
    #[cfg(not(USE_INJECTION_POINTS))]
    {
        elog!(ERROR, "Injection points are not supported by this build");
    }
}

/*
 * Execute an injection point, if defined.
 */
#[unsafe(no_mangle)]
#[cfg_attr(not(USE_INJECTION_POINTS), allow(unused_variables))]
pub unsafe extern "C" fn InjectionPointRun(name: *const c_char, arg: *mut c_void) {
    pg_func!(InjectionPointRun);

    #[cfg(USE_INJECTION_POINTS)]
    {
        let cache_entry: *mut InjectionPointCacheEntry;

        cache_entry = InjectionPointCacheRefresh(name);
        if !cache_entry.is_null() {
            (*cache_entry).callback.unwrap_unchecked()(
                name,
                (&raw const (*cache_entry).private_data).cast::<c_void>(),
                arg,
            );
        }
    }
    #[cfg(not(USE_INJECTION_POINTS))]
    {
        elog!(ERROR, "Injection points are not supported by this build");
    }
}

/*
 * Execute an injection point directly from the cache, if defined.
 */
#[unsafe(no_mangle)]
#[cfg_attr(not(USE_INJECTION_POINTS), allow(unused_variables))]
pub unsafe extern "C" fn InjectionPointCached(name: *const c_char, arg: *mut c_void) {
    pg_func!(InjectionPointCached);

    #[cfg(USE_INJECTION_POINTS)]
    {
        let cache_entry: *mut InjectionPointCacheEntry;

        cache_entry = injection_point_cache_get(name);
        if !cache_entry.is_null() {
            (*cache_entry).callback.unwrap_unchecked()(
                name,
                (&raw const (*cache_entry).private_data).cast::<c_void>(),
                arg,
            );
        }
    }
    #[cfg(not(USE_INJECTION_POINTS))]
    {
        elog!(ERROR, "Injection points are not supported by this build");
    }
}

/*
 * Test if an injection point is defined.
 */
#[unsafe(no_mangle)]
#[cfg_attr(not(USE_INJECTION_POINTS), allow(unused_variables))]
pub unsafe extern "C" fn IsInjectionPointAttached(name: *const c_char) -> bool {
    pg_func!(IsInjectionPointAttached);

    #[cfg(USE_INJECTION_POINTS)]
    {
        !InjectionPointCacheRefresh(name).is_null()
    }
    #[cfg(not(USE_INJECTION_POINTS))]
    {
        elog!(ERROR, "Injection points are not supported by this build");
        /* return false;  silence compiler */
    }
}

/*
 * Retrieve a list of all the injection points currently attached.
 *
 * This list is palloc'd in the current memory context.
 */
#[unsafe(no_mangle)]
#[allow(clippy::manual_is_multiple_of)] /* the C's % */
pub unsafe extern "C" fn InjectionPointList() -> *mut List {
    pg_func!(InjectionPointList);

    #[cfg(USE_INJECTION_POINTS)]
    {
        let mut inj_points: *mut List = NIL;
        let max_inuse: uint32;

        LWLockAcquire(InjectionPointLock(), LW_SHARED);

        max_inuse = pg_atomic_read_u32(&raw mut (*ActiveInjectionPoints).max_inuse);

        let mut idx: uint32 = 0;
        while idx < max_inuse {
            let entry: *mut InjectionPointEntry;
            let inj_point: *mut InjectionPointData;
            let generation: uint64;

            entry = (&raw mut (*ActiveInjectionPoints).entries)
                .cast::<InjectionPointEntry>()
                .offset(idx as isize);
            generation = pg_atomic_read_u64(&raw mut (*entry).generation);

            /* skip free slots */
            if generation % 2 == 0 {
                idx += 1;
                continue;
            }

            inj_point = palloc0_object::<InjectionPointData>();
            (*inj_point).name = pstrdup((&raw const (*entry).name).cast::<c_char>());
            (*inj_point).library = pstrdup((&raw const (*entry).library).cast::<c_char>());
            (*inj_point).function = pstrdup((&raw const (*entry).function).cast::<c_char>());
            inj_points = lappend(inj_points, inj_point.cast());
            idx += 1;
        }

        LWLockRelease(InjectionPointLock());

        inj_points
    }
    #[cfg(not(USE_INJECTION_POINTS))]
    {
        elog!(ERROR, "Injection points are not supported by this build");
        /* return NIL;  keep compiler quiet */
    }
}
