/*-------------------------------------------------------------------------
 *
 * shmem.rs
 *	  create shared memory and initialize shared memory data structures.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/storage/ipc/shmem.rs
 *
 * Ported from shmem.c.
 *
 *-------------------------------------------------------------------------
 */
/*
 * POSTGRES processes share one or more regions of shared memory.
 * The shared memory is created by a postmaster and is inherited
 * by each backend via fork() (or, in some ports, via other OS-specific
 * methods).  The routines in this file are used for allocating and
 * binding to shared memory data structures.
 *
 * This module provides facilities to allocate fixed-size structures in shared
 * memory, for things like variables shared between all backend processes.
 * Each such structure has a string name to identify it, specified when it is
 * requested.  shmem_hash.c provides a shared hash table implementation on top
 * of that.
 *
 * Shared memory areas should usually not be allocated after postmaster
 * startup, although we do allow small allocations later for the benefit of
 * extension modules that are loaded after startup.  Despite that allowance,
 * extensions that need shared memory should be added in
 * shared_preload_libraries, because the allowance is quite small and there is
 * no guarantee that any memory is available after startup.
 *
 * Nowadays, there is also another way to allocate shared memory called
 * Dynamic Shared Memory.  See dsm.c for that facility.  One big difference
 * between traditional shared memory handled by shmem.c and dynamic shared
 * memory is that traditional shared memory areas are mapped to the same
 * address in all processes, so you can use normal pointers in shared memory
 * structs.  With Dynamic Shared Memory, you must use offsets or DSA pointers
 * instead.
 *
 * Shared memory managed by shmem.c can never be freed, once allocated.  Each
 * hash table has its own free list, so hash buckets can be reused when an
 * item is deleted.
 *
 * Usage
 * -----
 *
 * To allocate shared memory, you need to register a set of callback functions
 * which handle the lifecycle of the allocation.  In the request_fn callback,
 * call ShmemRequestStruct() with the desired name and size.  When the area is
 * later allocated or attached to, the global variable pointed to by the .ptr
 * option is set to the shared memory location of the allocation.  The init_fn
 * callback can perform additional initialization.
 *
 *	typedef struct MyShmemData {
 *		...
 *	} MyShmemData;
 *
 *	static MyShmemData *MyShmem;
 *
 *	static void my_shmem_request(void *arg);
 *	static void my_shmem_init(void *arg);
 *
 *  const ShmemCallbacks MyShmemCallbacks = {
 *		.request_fn = my_shmem_request,
 *		.init_fn = my_shmem_init,
 *	};
 *
 *	static void
 *	my_shmem_request(void *arg)
 *	{
 *		ShmemRequestStruct(.name = "My shmem area",
 *						   .size = sizeof(MyShmemData),
 *						   .ptr = (void **) &MyShmem,
 *			);
 *	}
 *
 * In builtin PostgreSQL code, add the callbacks to the list in
 * src/include/storage/subsystemlist.h.  In an add-in module, you can register
 * the callbacks by calling RegisterShmemCallbacks(&MyShmemCallbacks) in the
 * extension's _PG_init() function.
 *
 * Lifecycle
 * ---------
 *
 * Initializing shared memory happens in multiple phases.  In the first phase,
 * during postmaster startup, all the request_fn callbacks are called.  Only
 * after all the request_fn callbacks have been called and all the shmem areas
 * have been requested by the ShmemRequestStruct() calls we know how much
 * shared memory we need in total.  After that, postmaster allocates global
 * shared memory segment, and calls all the init_fn callbacks to initialize
 * all the requested shmem areas.
 *
 * In standard Unix-ish environments, individual backends do not need to
 * re-establish their local pointers into shared memory, because they inherit
 * correct values of those variables via fork() from the postmaster.  However,
 * this does not work in the EXEC_BACKEND case.  In ports using EXEC_BACKEND,
 * backend startup also calls the shmem_request callbacks to re-establish the
 * knowledge about each shared memory area, sets the pointer variables
 * (*options->ptr), and calls the attach_fn callback, if any, for additional
 * per-backend setup.
 *
 * Legacy ShmemInitStruct()/ShmemInitHash() functions
 * --------------------------------------------------
 *
 * ShmemInitStruct()/ShmemInitHash() is another way of registering shmem
 * areas.  It pre-dates the ShmemRequestStruct()/ShmemRequestHash() functions,
 * and should not be used in new code, but as of this writing it is still
 * widely used in extensions.
 *
 * To allocate a shmem area with ShmemInitStruct(), you need to separately
 * register the size needed for the area by calling RequestAddinShmemSpace()
 * from the extension's shmem_request_hook, and allocate the area by calling
 * ShmemInitStruct() from the extension's shmem_startup_hook.  There are no
 * init/attach callbacks.  Instead, the caller of ShmemInitStruct() must check
 * the return status of ShmemInitStruct() and initialize the struct if it was
 * not previously initialized.
 *
 * Calling ShmemAlloc() directly
 * -----------------------------
 *
 * There's a more low-level way of allocating shared memory too: you can call
 * ShmemAlloc() directly.  It's used to implement the higher level mechanisms,
 * and should generally not be called directly.
 */

use core::ffi::*;
use core::mem::{MaybeUninit, size_of, size_of_val, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset, strcmp};
use pg_sys::*;

pg_check_decl!(ShmemRequestStructWithOpts(_));
pg_check_decl!(ShmemRequestInternal(_, _));
pg_check_decl!(ShmemGetRequestedSize());
pg_check_decl!(ShmemInitRequested());
#[cfg(EXEC_BACKEND)]
pg_check_decl!(ShmemAttachRequested());
pg_check_decl!(InitShmemAllocator(_));
pg_check_decl!(ResetShmemAllocator());
pg_check_decl!(ShmemAlloc(_));
pg_check_decl!(ShmemAllocNoError(_));
pg_check_decl!(ShmemAddrIsValid(_));
pg_check_decl!(RegisterShmemCallbacks(_));
pg_check_decl!(ShmemCallRequestCallbacks());
pg_check_decl!(ShmemInitStruct(_, _, _));
pg_check_decl!(pg_get_shmem_allocations(_));
pg_check_decl!(pg_get_shmem_allocations_numa(_));
pg_check_decl!(pg_get_shmem_pagesize());
pg_check_decl!(pg_numa_available(_));

/* typedef struct ShmemIndexEnt ShmemIndexEnt; (defined below) */

/*
 * Registered callbacks.
 *
 * During postmaster startup, we accumulate the callbacks from all subsystems
 * in this list.
 *
 * This is in process private memory, although on Unix-like systems, we expect
 * all the registrations to happen at postmaster startup time and be inherited
 * by all the child processes via fork().
 */
static mut registered_shmem_callbacks: *mut List = null_mut();

/*
 * In the shmem request phase, all the shmem areas requested with the
 * ShmemRequest*() functions are accumulated in the 'pending_shmem_requests'
 * list.  The List, the ShmemRequest structs, and the 'options' are all
 * allocated in TopMemoryContext.
 */
#[repr(C)]
struct ShmemRequest {
    options: *mut ShmemStructOpts,
    kind: ShmemRequestKind,

    /* InitShmemIndexEntry() sets this pointer when the area is allocated */
    index_entry: *mut ShmemIndexEnt,
}

/* sizeof and offsetof of the C struct, on 64-bit platforms */
const _: () = {
    assert!(size_of::<ShmemRequest>() == 24);
    assert!(core::mem::offset_of!(ShmemRequest, options) == 0);
    assert!(core::mem::offset_of!(ShmemRequest, kind) == 8);
    assert!(core::mem::offset_of!(ShmemRequest, index_entry) == 16);
};

static mut pending_shmem_requests: *mut List = null_mut(); /* List of ShmemRequests */

/*
 * Per-process state machine, for sanity checking that we do things in the
 * right order.
 *
 * Postmaster:
 *   INITIAL -> REQUESTING -> INITIALIZING -> DONE
 *
 * Backends in EXEC_BACKEND mode:
 *   INITIAL -> REQUESTING -> ATTACHING -> DONE
 *
 * Late request:
 *   DONE -> REQUESTING -> AFTER_STARTUP_ATTACH_OR_INIT -> DONE
 */
/* enum shmem_request_state: an unsigned int, as a C enum without negative
 * values is */
type shmem_request_state = c_uint;

/* Initial state */
const SRS_INITIAL: shmem_request_state = 0;

/*
 * When we start calling the shmem_request callbacks, we enter the
 * SRS_REQUESTING phase.  All ShmemRequestStruct calls happen in this
 * state.
 */
const SRS_REQUESTING: shmem_request_state = 1;

/*
 * Postmaster has finished all shmem requests, and is now initializing the
 * shared memory segment.  init_fn callbacks are called in this state.
 */
const SRS_INITIALIZING: shmem_request_state = 2;

/*
 * A postmaster child process is starting up.  attach_fn callbacks are
 * called in this state.
 */
#[cfg_attr(not(EXEC_BACKEND), allow(dead_code))]
const SRS_ATTACHING: shmem_request_state = 3;

/* An after-startup allocation or attachment is in progress */
const SRS_AFTER_STARTUP_ATTACH_OR_INIT: shmem_request_state = 4;

/* Normal state after shmem initialization / attachment */
const SRS_DONE: shmem_request_state = 5;

static mut shmem_request_state: shmem_request_state = SRS_INITIAL;

/*
 * This is the first data structure stored in the shared memory segment, at
 * the offset that PGShmemHeader->content_offset points to.  Allocations by
 * ShmemAlloc() are carved out of the space after this.
 *
 * For the base pointer and the total size of the shmem segment, we rely on
 * the PGShmemHeader.
 */
#[repr(C)]
struct ShmemAllocatorData {
    free_offset: Size, /* offset to first free space from ShmemBase */

    /* protects 'free_offset' */
    shmem_lock: slock_t,

    index: *mut HASHHDR, /* location of ShmemIndex */
    index_size: usize,   /* size of shmem region holding ShmemIndex */
    index_lock: LWLock,  /* protects ShmemIndex */
}

/* sizeof and offsetof of the C struct (macOS arm64; the same on x86-64,
 * where slock_t is one byte and index still starts at 16) */
const _: () = {
    assert!(size_of::<ShmemAllocatorData>() == 48);
    assert!(core::mem::offset_of!(ShmemAllocatorData, free_offset) == 0);
    assert!(core::mem::offset_of!(ShmemAllocatorData, shmem_lock) == 8);
    assert!(core::mem::offset_of!(ShmemAllocatorData, index) == 16);
    assert!(core::mem::offset_of!(ShmemAllocatorData, index_size) == 24);
    assert!(core::mem::offset_of!(ShmemAllocatorData, index_lock) == 32);
};

/// `#define ShmemIndexLock (&ShmemAllocator->index_lock)`
#[inline(always)]
unsafe fn ShmemIndexLock() -> *mut LWLock {
    &raw mut (*ShmemAllocator).index_lock
}

/* static void *ShmemAllocRaw(Size size, Size alignment, Size *allocated_size); */

/* shared memory global variables */

static mut ShmemSegHdr: *mut PGShmemHeader = null_mut(); /* shared mem segment header */
static mut ShmemBase: *mut c_void = null_mut(); /* start address of shared memory */
static mut ShmemEnd: *mut c_void = null_mut(); /* end+1 address of shared memory */

static mut ShmemAllocator: *mut ShmemAllocatorData = null_mut();

/*
 * ShmemIndex is a global directory of shmem areas, itself also stored in the
 * shared memory.
 */
static mut ShmemIndex: *mut HTAB = null_mut();

/* max size of data structure string name */
/* #define SHMEM_INDEX_KEYSIZE		 (48) */
const SHMEM_INDEX_KEYSIZE: c_int = 48;

/*
 * # of additional entries to reserve in the shmem index table, for
 * allocations after postmaster startup.  (This is not a hard limit, the hash
 * table can grow larger than that if there is shared memory available)
 */
/* #define SHMEM_INDEX_ADDITIONAL_SIZE		 (128) */
const SHMEM_INDEX_ADDITIONAL_SIZE: c_int = 128;

/* this is a hash bucket in the shmem index table */
#[repr(C)]
struct ShmemIndexEnt {
    key: [c_char; SHMEM_INDEX_KEYSIZE as usize], /* string name */
    location: *mut c_void,                       /* location in shared mem */
    size: Size,                                  /* # bytes requested for the structure */
    allocated_size: Size,                        /* # bytes actually allocated */
    initialized: bool,                           /* has the init callback been run? */
}

/* sizeof and offsetof of the C struct, on 64-bit platforms */
const _: () = {
    assert!(size_of::<ShmemIndexEnt>() == 80);
    assert!(core::mem::offset_of!(ShmemIndexEnt, key) == 0);
    assert!(core::mem::offset_of!(ShmemIndexEnt, location) == 48);
    assert!(core::mem::offset_of!(ShmemIndexEnt, size) == 56);
    assert!(core::mem::offset_of!(ShmemIndexEnt, allocated_size) == 64);
    assert!(core::mem::offset_of!(ShmemIndexEnt, initialized) == 72);
};

/* To get reliable results for NUMA inquiry we need to "touch pages" once */
static mut firstNumaTouch: bool = true;

/* static void CallShmemCallbacksAfterStartup(const ShmemCallbacks *callbacks); */
/* static void ProcessShmemRequestsAfterStartup(const ShmemCallbacks *callbacks); */
/* static void InitShmemIndexEntry(ShmemRequest *request); */
/* static bool AttachShmemIndexEntry(ShmemRequest *request, bool missing_ok); */

/* Datum		pg_numa_available(PG_FUNCTION_ARGS); (fmgrprotos.h declares it too) */

/*
 *	ShmemRequestStruct() --- request a named shared memory area
 *
 * Subsystems call this to register their shared memory needs.  This is
 * usually done early in postmaster startup, before the shared memory segment
 * has been created, so that the size can be included in the estimate for
 * total amount of shared memory needed.  We set aside a small amount of
 * memory for allocations that happen later, for the benefit of non-preloaded
 * extensions, but that should not be relied upon.
 *
 * This does not yet allocate the memory, but merely registers the need for
 * it.  The actual allocation happens later in the postmaster startup
 * sequence.
 *
 * This must be called from a shmem_request callback function, registered with
 * RegisterShmemCallbacks().  This enforces a coding pattern that works the
 * same in normal Unix systems and with EXEC_BACKEND.  On Unix systems, the
 * shmem_request callbacks are called once, early in postmaster startup, and
 * the child processes inherit the struct descriptors and any other
 * per-process state from the postmaster.  In EXEC_BACKEND mode, shmem_request
 * callbacks are *also* called in each backend, at backend startup, to
 * re-establish the struct descriptors.  By calling the same function in both
 * cases, we ensure that all the shmem areas are registered the same way in
 * all processes.
 *
 * 'options' defines the name and size of the area, and any other optional
 * features.  Leave unused options as zeros.  The options are copied to
 * longer-lived memory, so it doesn't need to live after the
 * ShmemRequestStruct() call and can point to a local variable in the calling
 * function.  The 'name' must point to a long-lived string though, only the
 * pointer to it is copied.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ShmemRequestStructWithOpts(options: *const ShmemStructOpts) {
    let options_copy: *mut ShmemStructOpts;

    options_copy =
        MemoryContextAlloc(TopMemoryContext, size_of::<ShmemStructOpts>()) as *mut ShmemStructOpts;
    memcpy(
        options_copy as *mut c_void,
        options as *const c_void,
        size_of::<ShmemStructOpts>(),
    );

    ShmemRequestInternal(options_copy, SHMEM_KIND_STRUCT);
}

/*
 * Internal workhorse of ShmemRequestStruct() and ShmemRequestHash().
 *
 * Note: Unlike in the public ShmemRequestStruct() and ShmemRequestHash()
 * functions, 'options' is *not* copied.  It must be allocated in
 * TopMemoryContext by the caller, and will be freed after the init/attach
 * callbacks have been called.  This allows ShmemRequestHash() to pass a
 * pointer to the extended ShmemHashOpts struct instead.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ShmemRequestInternal(
    options: *mut ShmemStructOpts,
    kind: ShmemRequestKind,
) {
    pg_func!(ShmemRequestInternal);
    let oldcontext: MemoryContext;
    let request: *mut ShmemRequest;

    /* Check that we're in the right state */
    if shmem_request_state != SRS_REQUESTING {
        elog!(
            ERROR,
            "ShmemRequestStruct can only be called from a shmem_request callback"
        );
    }

    /* Check the options */
    if (*options).name.is_null() {
        elog!(ERROR, "shared memory request is missing 'name' option");
    }

    if (*options).size == SHMEM_ATTACH_UNKNOWN_SIZE as isize {
        if ShmemIndex.is_null() {
            elog!(
                ERROR,
                "SHMEM_ATTACH_UNKNOWN_SIZE cannot be used during startup"
            );
        }
    } else if (*options).size <= 0 {
        elog!(
            ERROR,
            "invalid size %zd for shared memory request for \"%s\"",
            (*options).size,
            (*options).name
        );
    }

    if (*options).alignment != 0
        && pg_nextpower2_size_t((*options).alignment) != (*options).alignment
    {
        elog!(
            ERROR,
            "invalid alignment %zu for shared memory request for \"%s\"",
            (*options).alignment,
            (*options).name
        );
    }

    /* Check that it's not already registered in this process */
    foreach_ptr!(
        ShmemRequest,
        existing,
        existing__state,
        pending_shmem_requests,
        {
            if strcmp((*(*existing).options).name, (*options).name) == 0 {
                ereport!(
                    ERROR,
                    errmsg!(
                        "shared memory struct \"%s\" is already registered",
                        (*options).name
                    )
                );
            }
        }
    );

    /* Request looks valid, remember it */
    oldcontext = MemoryContextSwitchTo(TopMemoryContext);
    request = palloc_object::<ShmemRequest>();
    (*request).options = options;
    (*request).kind = kind;
    (*request).index_entry = null_mut();
    pending_shmem_requests = lappend(pending_shmem_requests, request as *mut c_void);
    MemoryContextSwitchTo(oldcontext);
}

/*
 *	ShmemGetRequestedSize() --- estimate the total size of all registered shared
 *                              memory structures.
 *
 * This is called at postmaster startup, before the shared memory segment has
 * been created.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ShmemGetRequestedSize() -> usize {
    let mut size: usize;

    /* memory needed for the ShmemIndex */
    /* (int arithmetic, then converted to int64 for the call) */
    size = hash_estimate_size(
        list_length(pending_shmem_requests).wrapping_add(SHMEM_INDEX_ADDITIONAL_SIZE) as int64,
        size_of::<ShmemIndexEnt>(),
    );
    size = CACHELINEALIGN(size);

    /* memory needed for all the requested areas */
    foreach_ptr!(
        ShmemRequest,
        request,
        request__state,
        pending_shmem_requests,
        {
            let mut alignment: usize = (*(*request).options).alignment;

            /* pad the start address for alignment like ShmemAllocRaw() does */
            if alignment < PG_CACHE_LINE_SIZE as usize {
                alignment = PG_CACHE_LINE_SIZE as usize;
            }
            size = TYPEALIGN(alignment, size);

            /* (ssize_t converted to Size for the call) */
            size = add_size(size, (*(*request).options).size as Size);
        }
    );

    size
}

/*
 *	ShmemInitRequested() --- allocate and initialize requested shared memory
 *                            structures.
 *
 * This is called once at postmaster startup, after the shared memory segment
 * has been created.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ShmemInitRequested() {
    /* should be called only by the postmaster or a standalone backend */
    Assert!(!IsUnderPostmaster);
    Assert!(shmem_request_state == SRS_INITIALIZING);

    /*
     * Initialize the ShmemIndex entries and perform basic initialization of
     * all the requested memory areas.  There are no concurrent processes yet,
     * so no need for locking.
     */
    foreach_ptr!(
        ShmemRequest,
        request,
        request__state,
        pending_shmem_requests,
        {
            InitShmemIndexEntry(request);
        }
    );

    /*
     * Call the subsystem-specific init callbacks to finish initialization of
     * all the areas.
     */
    foreach_ptr!(
        ShmemCallbacks,
        callbacks,
        callbacks__state,
        registered_shmem_callbacks,
        {
            if (*callbacks).init_fn.is_some() {
                (*callbacks).init_fn.unwrap_unchecked()((*callbacks).opaque_arg);
            }
        }
    );

    /* Now we can mark all the areas as initialized and free the requests */
    foreach_ptr!(
        ShmemRequest,
        request,
        request__state,
        pending_shmem_requests,
        {
            (*(*request).index_entry).initialized = true;
            pfree((*request).options as *mut c_void);
        }
    );
    list_free_deep(pending_shmem_requests);
    pending_shmem_requests = NIL;

    shmem_request_state = SRS_DONE;
}

/*
 * Re-establish process private state related to shmem areas.
 *
 * This is called at backend startup in EXEC_BACKEND mode, in every backend.
 */
#[cfg(EXEC_BACKEND)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ShmemAttachRequested() {
    let mut lc: *mut ListCell;

    /* Must be initializing a (non-standalone) backend */
    Assert!(IsUnderPostmaster);
    Assert!(!(*ShmemAllocator).index.is_null());
    Assert!(shmem_request_state == SRS_REQUESTING);
    shmem_request_state = SRS_ATTACHING;

    LWLockAcquire(ShmemIndexLock(), LW_SHARED);

    /*
     * Attach to all the requested memory areas.
     */
    foreach_ptr!(
        ShmemRequest,
        request,
        request__state,
        pending_shmem_requests,
        {
            AttachShmemIndexEntry(request, false);
            pfree((*request).options as *mut c_void);
        }
    );
    list_free_deep(pending_shmem_requests);
    pending_shmem_requests = NIL;

    /* Call attach callbacks */
    foreach!(lc, registered_shmem_callbacks, {
        let callbacks: *const ShmemCallbacks = *lfirst(lc) as *const ShmemCallbacks;

        if (*callbacks).attach_fn.is_some() {
            (*callbacks).attach_fn.unwrap_unchecked()((*callbacks).opaque_arg);
        }
    });

    LWLockRelease(ShmemIndexLock());

    shmem_request_state = SRS_DONE;
}

/*
 * Insert requested shmem area into the shared memory index and initialize it.
 *
 * Note that this only does performs basic initialization depending on
 * ShmemRequestKind, like setting the global pointer variable to the area for
 * SHMEM_KIND_STRUCT or setting up the backend-private HTAB control struct.
 * This does *not* call the subsystem-specific init callbacks.  That's done
 * later after all the shmem areas have been initialized or attached to.
 */
unsafe fn InitShmemIndexEntry(request: *mut ShmemRequest) {
    pg_func!(InitShmemIndexEntry);
    let name: *const c_char = (*(*request).options).name;
    let index_entry: *mut ShmemIndexEnt;
    let mut found: bool = false;
    let mut allocated_size: usize = 0;
    let structPtr: *mut c_void;

    /* Size must be known at this point. */
    Assert!((*(*request).options).size != SHMEM_ATTACH_UNKNOWN_SIZE as isize);

    /* look it up in the shmem index */
    index_entry = hash_search(
        ShmemIndex,
        name as *const c_void,
        HASH_ENTER_NULL,
        &raw mut found,
    ) as *mut ShmemIndexEnt;
    if found {
        elog!(
            ERROR,
            "shared memory struct \"%s\" is already initialized",
            name
        );
    }
    if index_entry.is_null() {
        /* tried to add it to the hash table, but there was no space */
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!(
                "could not create ShmemIndex entry for data structure \"%s\"",
                name
            )
        );
    }

    /*
     * We inserted the entry to the shared memory index.  Allocate requested
     * amount of shared memory for it, and initialize the index entry.
     */
    /* (the ssize_t size is converted to Size for the call) */
    structPtr = ShmemAllocRaw(
        (*(*request).options).size as Size,
        (*(*request).options).alignment,
        &raw mut allocated_size,
    );
    if structPtr.is_null() {
        /* out of memory; remove the failed ShmemIndex entry */
        hash_search(ShmemIndex, name as *const c_void, HASH_REMOVE, null_mut());
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!(
                "not enough shared memory for data structure \"%s\" (%zd bytes requested)",
                name,
                (*(*request).options).size
            )
        );
    }
    /* (ssize_t to Size, as the C's assignment converts it) */
    (*index_entry).size = (*(*request).options).size as Size;
    (*index_entry).allocated_size = allocated_size;
    (*index_entry).location = structPtr;

    /*
     * The area is considered fully initialized only after the subsystem's
     * init callback has been called.  For now, perform only basic
     * initialization based on the kind of shmem area it is.
     */
    (*index_entry).initialized = false;
    match (*request).kind {
        SHMEM_KIND_STRUCT => {
            if !(*(*request).options).ptr.is_null() {
                *(*(*request).options).ptr = (*index_entry).location;
            }
        }
        SHMEM_KIND_HASH => {
            shmem_hash_init(structPtr, (*request).options);
        }
        SHMEM_KIND_SLRU => {
            shmem_slru_init(structPtr, (*request).options);
        }
        /* the C's switch has no default: nothing happens */
        _ => {}
    }

    /* return the pointer to the entry to the caller */
    (*request).index_entry = index_entry;
}

/*
 * Look up a named shmem area in the shared memory index and attach to it.
 *
 * Note that this only performs the basic attachment actions depending on
 * ShmemRequestKind, like setting the global pointer variable to the area for
 * SHMEM_KIND_STRUCT or setting up the backend-private HTAB control struct.
 * This does *not* call the subsystem-specific attach callbacks.  That's done
 * later after all the shmem areas have been initialized or attached to.
 */
unsafe fn AttachShmemIndexEntry(request: *mut ShmemRequest, missing_ok: bool) -> bool {
    pg_func!(AttachShmemIndexEntry);
    let name: *const c_char = (*(*request).options).name;
    let index_entry: *mut ShmemIndexEnt;

    /* Look it up in the shmem index */
    index_entry =
        hash_search(ShmemIndex, name as *const c_void, HASH_FIND, null_mut()) as *mut ShmemIndexEnt;
    if index_entry.is_null() {
        if !missing_ok {
            ereport!(
                ERROR,
                errmsg!(
                    "could not find ShmemIndex entry for data structure \"%s\"",
                    (*(*request).options).name
                )
            );
        }
        return false;
    }

    /*
     * If it was previously allocated but not fully initialized, error out.
     * There is currently no way of retrying or cleaning up an uninitialized
     * entry, it just lingers until the server is shut down.  But this can
     * only happen when allocating areas after postmaster startup, and it's
     * unlikely that you could successfully retry anyway.  The most likely
     * reason for failed initialization is that you are out of shared memory
     * and retrying won't help with that.
     */
    if !(*index_entry).initialized {
        ereport!(
            ERROR,
            errmsg!(
                "cannot attach to shared memory struct \"%s\" because it was not fully initialized",
                (*(*request).options).name
            )
        );
    }

    /* Check that the size in the index matches the request */
    /* (Size against ssize_t: compared as Size, the usual arithmetic
     * conversions; ssize_t against the int -1 as ssize_t) */
    if (*index_entry).size != (*(*request).options).size as Size
        && (*(*request).options).size != SHMEM_ATTACH_UNKNOWN_SIZE as isize
    {
        ereport!(
            ERROR,
            errmsg!(
                "shared memory struct \"%s\" was created with different size: existing %zu, requested %zd",
                name,
                (*index_entry).size,
                (*(*request).options).size
            )
        );
    }

    /*
     * Re-establish the caller's pointer variable, or do other actions to
     * attach depending on the kind of shmem area it is.
     */
    match (*request).kind {
        SHMEM_KIND_STRUCT => {
            if !(*(*request).options).ptr.is_null() {
                *(*(*request).options).ptr = (*index_entry).location;
            }
        }
        SHMEM_KIND_HASH => {
            shmem_hash_attach((*index_entry).location, (*request).options);
        }
        SHMEM_KIND_SLRU => {
            shmem_slru_attach((*index_entry).location, (*request).options);
        }
        /* the C's switch has no default: nothing happens */
        _ => {}
    }

    (*request).index_entry = index_entry;

    true
}

/*
 *	InitShmemAllocator() --- set up basic pointers to shared memory.
 *
 * Called at postmaster or stand-alone backend startup, to initialize the
 * allocator's data structure in the shared memory segment.  In EXEC_BACKEND,
 * this is also called at backend startup, to set up pointers to the
 * already-initialized data structure.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitShmemAllocator(seghdr: *mut PGShmemHeader) {
    pg_func!(InitShmemAllocator);
    let offset: Size;
    let hash_nelems: int64;
    let mut info: HASHCTL = zeroed(); /* uninitialized in the C */
    let hash_flags: c_int;

    #[cfg(not(EXEC_BACKEND))]
    Assert!(!IsUnderPostmaster);
    Assert!(!seghdr.is_null());

    if IsUnderPostmaster {
        Assert!(shmem_request_state == SRS_INITIAL);
    } else {
        Assert!(shmem_request_state == SRS_REQUESTING);
        shmem_request_state = SRS_INITIALIZING;
    }

    /*
     * We assume the pointer and offset are MAXALIGN.  Not a hard requirement,
     * but it's true today and keeps the math below simpler.
     */
    Assert!(seghdr as usize == MAXALIGN(seghdr as usize));
    Assert!((*seghdr).content_offset == MAXALIGN((*seghdr).content_offset));

    /*
     * Allocations after this point should go through ShmemAlloc, which
     * expects to allocate everything on cache line boundaries.  Make sure the
     * first allocation begins on a cache line boundary.
     */
    /* (Size arithmetic, which wraps as the C's unsigned addition does) */
    offset = CACHELINEALIGN(
        (*seghdr)
            .content_offset
            .wrapping_add(size_of::<ShmemAllocatorData>()),
    );
    if offset > (*seghdr).totalsize {
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of shared memory (%zu bytes requested)", offset)
        );
    }

    /*
     * In postmaster or stand-alone backend, initialize the shared memory
     * allocator so that we can allocate shared memory for ShmemIndex using
     * ShmemAlloc().  In a regular backend just set up the pointers required
     * by ShmemAlloc().
     */
    ShmemAllocator =
        (seghdr as *mut c_char).wrapping_add((*seghdr).content_offset) as *mut ShmemAllocatorData;
    if !IsUnderPostmaster {
        SpinLockInit(&raw mut (*ShmemAllocator).shmem_lock);
        (*ShmemAllocator).free_offset = offset;
        LWLockInitialize(
            &raw mut (*ShmemAllocator).index_lock,
            LWTRANCHE_SHMEM_INDEX as c_int,
        );
    }

    ShmemSegHdr = seghdr;
    ShmemBase = seghdr as *mut c_void;
    ShmemEnd = (ShmemBase as *mut c_char).wrapping_add((*seghdr).totalsize) as *mut c_void;

    /*
     * Create (or attach to) the shared memory index of shmem areas.
     *
     * This is the same initialization as ShmemInitHash() does, but we cannot
     * use ShmemInitHash() here because it relies on ShmemIndex being already
     * initialized.
     */
    /* (int arithmetic, converted to int64 on assignment) */
    hash_nelems =
        list_length(pending_shmem_requests).wrapping_add(SHMEM_INDEX_ADDITIONAL_SIZE) as int64;

    info.keysize = SHMEM_INDEX_KEYSIZE as Size;
    info.entrysize = size_of::<ShmemIndexEnt>();
    hash_flags = HASH_ELEM | HASH_STRINGS | HASH_FIXED_SIZE;

    if !IsUnderPostmaster {
        (*ShmemAllocator).index_size = hash_estimate_size(hash_nelems, info.entrysize);
        (*ShmemAllocator).index = ShmemAlloc((*ShmemAllocator).index_size) as *mut HASHHDR;
    }
    ShmemIndex = shmem_hash_create(
        (*ShmemAllocator).index as *mut c_void,
        (*ShmemAllocator).index_size,
        IsUnderPostmaster,
        c"ShmemIndex".as_ptr(),
        hash_nelems,
        &raw mut info,
        hash_flags,
    );
    Assert!(!ShmemIndex.is_null());

    /*
     * Add an entry for ShmemIndex itself into ShmemIndex, so that it's
     * visible in the pg_shmem_allocations view
     */
    if !IsUnderPostmaster {
        let mut found: bool = false;
        let result: *mut ShmemIndexEnt = hash_search(
            ShmemIndex,
            c"ShmemIndex".as_ptr() as *const c_void,
            HASH_ENTER,
            &raw mut found,
        ) as *mut ShmemIndexEnt;

        Assert!(!found);
        (*result).size = (*ShmemAllocator).index_size;
        (*result).allocated_size = (*ShmemAllocator).index_size;
        (*result).location = (*ShmemAllocator).index as *mut c_void;
        (*result).initialized = true;
    }
}

/*
 * Reset state on postmaster crash restart.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResetShmemAllocator() {
    Assert!(!IsUnderPostmaster);
    ShmemAllocator = null_mut();
    ShmemIndex = null_mut();
    shmem_request_state = SRS_INITIAL;

    pending_shmem_requests = NIL;

    /*
     * Note that we don't clear the registered callbacks.  We will need to
     * call them again as we restart
     */
}

/*
 * ShmemAlloc -- allocate max-aligned chunk from shared memory
 *
 * Throws error if request cannot be satisfied.
 *
 * Assumes ShmemSegHdr is initialized.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ShmemAlloc(size: Size) -> *mut c_void {
    pg_func!(ShmemAlloc);
    let newSpace: *mut c_void;
    let mut allocated_size: Size = 0;

    newSpace = ShmemAllocRaw(size, 0, &raw mut allocated_size);
    if newSpace.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of shared memory (%zu bytes requested)", size)
        );
    }
    newSpace
}

/*
 * ShmemAllocNoError -- allocate max-aligned chunk from shared memory
 *
 * As ShmemAlloc, but returns NULL if out of space, rather than erroring.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ShmemAllocNoError(size: Size) -> *mut c_void {
    let mut allocated_size: Size = 0;

    ShmemAllocRaw(size, 0, &raw mut allocated_size)
}

/*
 * ShmemAllocRaw -- allocate align chunk and return allocated size
 *
 * Also sets *allocated_size to the number of bytes allocated, which will
 * be equal to the number requested plus any padding we choose to add.
 *
 * Returns NULL in case space can not be allocated.
 */
unsafe fn ShmemAllocRaw(size: Size, mut alignment: Size, allocated_size: *mut Size) -> *mut c_void {
    let rawStart: Size;
    let newStart: Size;
    let mut newFree: Size = 0; /* uninitialized in the C; pg_add_size_overflow() sets it */
    let newSpace: *mut c_void;

    /*
     * Ensure all space is adequately aligned.  We used to only MAXALIGN this
     * space but experience has proved that on modern systems that is not good
     * enough.  Many parts of the system are very sensitive to critical data
     * structures getting split across cache line boundaries.  To avoid that,
     * attempt to align the beginning of the allocation to a cache line
     * boundary.  The calling code will still need to be careful about how it
     * uses the allocated space - e.g. by padding each element in an array of
     * structures out to a power-of-two size - but without this, even that
     * won't be sufficient.
     */
    if alignment < PG_CACHE_LINE_SIZE as Size {
        alignment = PG_CACHE_LINE_SIZE as Size;
    }

    Assert!(!ShmemSegHdr.is_null());

    SpinLockAcquire(&raw mut (*ShmemAllocator).shmem_lock);

    rawStart = (*ShmemAllocator).free_offset;
    newStart = TYPEALIGN(alignment, rawStart);

    /*
     * newFree = newStart + size, which is the start of the remaining space
     * after the allocation.  If it exceeds the shmem segment size, we don't
     * have enough space available.
     */
    if !pg_add_size_overflow(newStart, size, &raw mut newFree)
        && newFree <= (*ShmemSegHdr).totalsize
    {
        newSpace = (ShmemBase as *mut c_char).wrapping_add(newStart) as *mut c_void;
        (*ShmemAllocator).free_offset = newFree;
    } else {
        newSpace = null_mut();
    }

    SpinLockRelease(&raw mut (*ShmemAllocator).shmem_lock);

    /* note this assert is okay with newSpace == NULL */
    Assert!(newSpace as usize == TYPEALIGN(alignment, newSpace as usize));

    /* (Size subtraction, which wraps as the C's does when newFree wrapped) */
    *allocated_size = newFree.wrapping_sub(rawStart);
    newSpace
}

/*
 * ShmemAddrIsValid -- test if an address refers to shared memory
 *
 * Returns true if the pointer points within the shared memory segment.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ShmemAddrIsValid(addr: *const c_void) -> bool {
    (addr >= ShmemBase as *const c_void) && (addr < ShmemEnd as *const c_void)
}

/*
 * Register callbacks that define a shared memory area (or multiple areas).
 *
 * The system will call the callbacks at different stages of postmaster or
 * backend startup, to allocate and initialize the area.
 *
 * This is normally called early during postmaster startup, but if the
 * SHMEM_CALLBACKS_ALLOW_AFTER_STARTUP is set, this can also be used after
 * startup, although after startup there's no guarantee that there's enough
 * shared memory available.  When called after startup, this immediately calls
 * the right callbacks depending on whether another backend had already
 * initialized the area.
 *
 * Note: In EXEC_BACKEND mode, this needs to be called in every backend
 * process.  That's needed because we cannot pass down the callback function
 * pointers from the postmaster process, because different processes may have
 * loaded libraries to different addresses.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RegisterShmemCallbacks(callbacks: *const ShmemCallbacks) {
    pg_func!(RegisterShmemCallbacks);
    if shmem_request_state == SRS_DONE {
        /*
         * After-startup initialization or attachment.  Call the appropriate
         * callbacks immediately.
         *
         * This is not allowed from the postmaster, because the postmaster
         * cannot acquire locks.
         */
        if ((*callbacks).flags & SHMEM_CALLBACKS_ALLOW_AFTER_STARTUP) == 0 {
            elog!(ERROR, "cannot request shared memory at this time");
        }
        Assert!(IsUnderPostmaster || !IsPostmasterEnvironment);

        CallShmemCallbacksAfterStartup(callbacks);
    } else if shmem_request_state == SRS_INITIAL {
        /* Remember the callbacks for later */
        registered_shmem_callbacks = lappend(registered_shmem_callbacks, callbacks as *mut c_void);
    } else {
        elog!(ERROR, "cannot request shared memory at this time");
    }
}

/*
 * Register a shmem area (or multiple areas) after startup.
 */
unsafe fn CallShmemCallbacksAfterStartup(callbacks: *const ShmemCallbacks) {
    Assert!(shmem_request_state == SRS_DONE);
    Assert!(pending_shmem_requests == NIL);

    /* the body changes only file statics, no locals */
    let mut pg_try = PG_TRY(|| {
        shmem_request_state = SRS_REQUESTING;

        /*
         * Call the request callback first.  The callback makes
         * ShmemRequest*() calls for each shmem area, adding them to
         * pending_shmem_requests.
         */
        if (*callbacks).request_fn.is_some() {
            (*callbacks).request_fn.unwrap_unchecked()((*callbacks).opaque_arg);
        }

        /* Process all the requests */
        shmem_request_state = SRS_AFTER_STARTUP_ATTACH_OR_INIT;
        if pending_shmem_requests != NIL {
            ProcessShmemRequestsAfterStartup(callbacks);
        }
    });
    PG_FINALLY(&mut pg_try);
    {
        foreach_ptr!(
            ShmemRequest,
            request,
            request__state,
            pending_shmem_requests,
            {
                pfree((*request).options as *mut c_void);
            }
        );
        list_free_deep(pending_shmem_requests);
        pending_shmem_requests = NIL;

        shmem_request_state = SRS_DONE;
    }
    PG_END_TRY(pg_try);
}

unsafe fn ProcessShmemRequestsAfterStartup(callbacks: *const ShmemCallbacks) {
    pg_func!(ProcessShmemRequestsAfterStartup);
    let mut found_any: bool;
    let mut notfound_any: bool;

    /* There should be some requests to process */
    Assert!(pending_shmem_requests != NIL);

    /* Caller manages the global state variable */
    Assert!(shmem_request_state == SRS_AFTER_STARTUP_ATTACH_OR_INIT);

    /*
     * Hold ShmemIndexLock while we allocate all the shmem entries and run all
     * the initializers.
     */
    LWLockAcquire(ShmemIndexLock(), LW_EXCLUSIVE);

    /*
     * Check if the requested shared memory areas have already been
     * initialized.  We assume all the areas requested by the request callback
     * to form a coherent unit such that they're all already initialized or
     * none.  Otherwise it would be ambiguous which callback, init or attach,
     * to callback afterwards.
     */
    notfound_any = false;
    found_any = notfound_any;
    foreach_ptr!(
        ShmemRequest,
        request,
        request__state,
        pending_shmem_requests,
        {
            let index_entry: *mut ShmemIndexEnt;

            index_entry = hash_search(
                ShmemIndex,
                (*(*request).options).name as *const c_void,
                HASH_FIND,
                null_mut(),
            ) as *mut ShmemIndexEnt;
            if !index_entry.is_null() {
                /*
                 * Check for a half-initialized area.  (See also similar check in
                 * AttachShmemIndexEntry())
                 */
                if !(*index_entry).initialized {
                    ereport!(
                        ERROR,
                        errmsg!(
                            "cannot attach to shared memory struct \"%s\" because it was not fully initialized",
                            (*(*request).options).name
                        )
                    );
                }
                found_any = true;
            } else {
                if (*(*request).options).size == SHMEM_ATTACH_UNKNOWN_SIZE as isize {
                    ereport!(
                        ERROR,
                        errmsg!(
                            "cannot attach to shared memory struct \"%s\" because it does not exist",
                            (*(*request).options).name
                        ),
                        errdetail!(
                            "SHMEM_ATTACH_UNKNOWN_SIZE can only be used to attach to an existing shared memory structure."
                        )
                    );
                }
                notfound_any = true;
            }
        }
    );
    if found_any && notfound_any {
        elog!(
            ERROR,
            "some of the requested shmem areas have already been initialized"
        );
    }

    /*
     * Allocate or attach all the shmem areas requested by the request_fn
     * callback.
     */
    foreach_ptr!(
        ShmemRequest,
        request,
        request__state,
        pending_shmem_requests,
        {
            if found_any {
                AttachShmemIndexEntry(request, false);
            } else {
                InitShmemIndexEntry(request);
            }
        }
    );

    /* Finish by calling the appropriate subsystem-specific callback */
    if found_any {
        if (*callbacks).attach_fn.is_some() {
            (*callbacks).attach_fn.unwrap_unchecked()((*callbacks).opaque_arg);
        }
    } else {
        if (*callbacks).init_fn.is_some() {
            (*callbacks).init_fn.unwrap_unchecked()((*callbacks).opaque_arg);
        }
    }

    foreach_ptr!(
        ShmemRequest,
        request,
        request__state,
        pending_shmem_requests,
        {
            (*(*request).index_entry).initialized = true;
        }
    );

    LWLockRelease(ShmemIndexLock());
}

/*
 * Call all shmem request callbacks.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ShmemCallRequestCallbacks() {
    let mut lc: *mut ListCell;

    Assert!(shmem_request_state == SRS_INITIAL);
    shmem_request_state = SRS_REQUESTING;

    foreach!(lc, registered_shmem_callbacks, {
        let callbacks: *const ShmemCallbacks = *lfirst(lc) as *const ShmemCallbacks;

        if (*callbacks).request_fn.is_some() {
            (*callbacks).request_fn.unwrap_unchecked()((*callbacks).opaque_arg);
        }
    });
}

/*
 * ShmemInitStruct -- Create/attach to a structure in shared memory.
 *
 *		This is called during initialization to find or allocate
 *		a data structure in shared memory.  If no other process
 *		has created the structure, this routine allocates space
 *		for it.  If it exists already, a pointer to the existing
 *		structure is returned.
 *
 *	Returns: pointer to the object.  *foundPtr is set true if the object was
 *		already in the shmem index (hence, already initialized).
 *
 * Note: This is a legacy interface, kept for backwards compatibility with
 * extensions.  Use ShmemRequestStruct() in new code!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ShmemInitStruct(
    name: *const c_char,
    size: Size,
    foundPtr: *mut bool,
) -> *mut c_void {
    let mut ptr: *mut c_void = null_mut();
    /* the designated initializer: the fields it does not name are zero;
     * the Size is converted to ssize_t */
    let mut options: ShmemStructOpts = ShmemStructOpts {
        name,
        size: size as isize,
        ptr: &raw mut ptr,
        ..zeroed()
    };
    /* {&options, SHMEM_KIND_STRUCT}: index_entry is zero */
    let mut request: ShmemRequest = ShmemRequest {
        options: &raw mut options,
        kind: SHMEM_KIND_STRUCT,
        index_entry: null_mut(),
    };

    Assert!(
        shmem_request_state == SRS_DONE
            || shmem_request_state == SRS_INITIALIZING
            || shmem_request_state == SRS_REQUESTING
    );

    LWLockAcquire(ShmemIndexLock(), LW_EXCLUSIVE);

    /* Look up the existing entry if any */
    *foundPtr = AttachShmemIndexEntry(&raw mut request, true);

    /* Initialize it if not found */
    if !*foundPtr {
        InitShmemIndexEntry(&raw mut request);
        /* no additional initialization needed */
        (*request.index_entry).initialized = true;
    }

    LWLockRelease(ShmemIndexLock());

    Assert!(!ptr.is_null());
    ptr
}

/* SQL SRF showing allocated shared memory */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_shmem_allocations(fcinfo: FunctionCallInfo) -> Datum {
    /* #define PG_GET_SHMEM_SIZES_COLS 4 */
    const PG_GET_SHMEM_SIZES_COLS: usize = 4;
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    let mut hstat: MaybeUninit<HASH_SEQ_STATUS> = MaybeUninit::uninit();
    let mut ent: *mut ShmemIndexEnt;
    let mut named_allocated: Size = 0;
    let mut values: [Datum; PG_GET_SHMEM_SIZES_COLS] = [0; PG_GET_SHMEM_SIZES_COLS]; /* uninitialized in the C */
    let mut nulls: [bool; PG_GET_SHMEM_SIZES_COLS] = [false; PG_GET_SHMEM_SIZES_COLS]; /* uninitialized in the C */

    InitMaterializedSRF(fcinfo, 0);

    LWLockAcquire(ShmemIndexLock(), LW_SHARED);

    hash_seq_init(hstat.as_mut_ptr(), ShmemIndex);

    /* output all allocated entries */
    memset(nulls.as_mut_ptr() as *mut c_void, 0, size_of_val(&nulls));
    loop {
        ent = hash_seq_search(hstat.as_mut_ptr()) as *mut ShmemIndexEnt;
        if ent.is_null() {
            break;
        }
        values[0] = CStringGetTextDatum((&raw const (*ent).key) as *const c_char);
        /* (char *) ent->location - (char *) ShmemSegHdr: a ptrdiff_t, the
         * difference of the two addresses */
        values[1] =
            Int64GetDatum(((*ent).location as isize).wrapping_sub(ShmemSegHdr as isize) as int64);
        values[2] = Int64GetDatum((*ent).size as int64);
        values[3] = Int64GetDatum((*ent).allocated_size as int64);
        named_allocated = named_allocated.wrapping_add((*ent).allocated_size);

        tuplestore_putvalues(
            (*rsinfo).setResult,
            (*rsinfo).setDesc,
            values.as_ptr(),
            nulls.as_ptr(),
        );
    }

    /* output shared memory allocated but not counted via the shmem index */
    values[0] = CStringGetTextDatum(c"<anonymous>".as_ptr());
    nulls[1] = true;
    values[2] = Int64GetDatum((*ShmemAllocator).free_offset.wrapping_sub(named_allocated) as int64);
    values[3] = values[2];
    tuplestore_putvalues(
        (*rsinfo).setResult,
        (*rsinfo).setDesc,
        values.as_ptr(),
        nulls.as_ptr(),
    );

    /* output as-of-yet unused shared memory */
    nulls[0] = true;
    values[1] = Int64GetDatum((*ShmemAllocator).free_offset as int64);
    nulls[1] = false;
    values[2] = Int64GetDatum(
        (*ShmemSegHdr)
            .totalsize
            .wrapping_sub((*ShmemAllocator).free_offset) as int64,
    );
    values[3] = values[2];
    tuplestore_putvalues(
        (*rsinfo).setResult,
        (*rsinfo).setDesc,
        values.as_ptr(),
        nulls.as_ptr(),
    );

    LWLockRelease(ShmemIndexLock());

    0 as Datum
}

/*
 * SQL SRF showing NUMA memory nodes for allocated shared memory
 *
 * Compared to pg_get_shmem_allocations(), this function does not return
 * information about shared anonymous allocations and unused shared memory.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_shmem_allocations_numa(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_get_shmem_allocations_numa);
    /* #define PG_GET_SHMEM_NUMA_SIZES_COLS 3 */
    const PG_GET_SHMEM_NUMA_SIZES_COLS: usize = 3;
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    let mut hstat: MaybeUninit<HASH_SEQ_STATUS> = MaybeUninit::uninit();
    let mut ent: *mut ShmemIndexEnt;
    let mut values: [Datum; PG_GET_SHMEM_NUMA_SIZES_COLS] = [0; PG_GET_SHMEM_NUMA_SIZES_COLS]; /* uninitialized in the C */
    let mut nulls: [bool; PG_GET_SHMEM_NUMA_SIZES_COLS] = [false; PG_GET_SHMEM_NUMA_SIZES_COLS]; /* uninitialized in the C */
    let os_page_size: Size;
    let page_ptrs: *mut *mut c_void;
    let pages_status: *mut c_int;
    let shm_total_page_count: uint64;
    let mut shm_ent_page_count: uint64;
    let max_nodes: uint64;
    let nodes: *mut Size;

    if pg_numa_init() == -1 {
        elog!(
            ERROR,
            "libnuma initialization failed or NUMA is not supported on this platform"
        );
    }

    InitMaterializedSRF(fcinfo, 0);

    /* (the int is converted to uint64, sign-extended) */
    max_nodes = pg_numa_get_max_node() as uint64;
    /* (uint64 arithmetic) */
    nodes = palloc_array::<Size>(max_nodes.wrapping_add(2) as Size);

    /*
     * Shared memory allocations can vary in size and may not align with OS
     * memory page boundaries, while NUMA queries work on pages.
     *
     * To correctly map each allocation to NUMA nodes, we need to: 1.
     * Determine the OS memory page size. 2. Align each allocation's start/end
     * addresses to page boundaries. 3. Query NUMA node information for all
     * pages spanning the allocation.
     */
    os_page_size = pg_get_shmem_pagesize();

    /*
     * Allocate memory for page pointers and status based on total shared
     * memory size. This simplified approach allocates enough space for all
     * pages in shared memory rather than calculating the exact requirements
     * for each segment.
     *
     * Add 1, because we don't know how exactly the segments align to OS
     * pages, so the allocation might use one more memory page. In practice
     * this is not very likely, and moreover we have more entries, each of
     * them using only fraction of the total pages.
     */
    /* (Size arithmetic; os_page_size is a page size, never 0) */
    shm_total_page_count = ((*ShmemSegHdr).totalsize / os_page_size).wrapping_add(1) as uint64;
    page_ptrs = palloc0_array::<*mut c_void>(shm_total_page_count as Size);
    pages_status = palloc_array::<c_int>(shm_total_page_count as Size);

    if firstNumaTouch {
        elog!(
            DEBUG1,
            "NUMA: page-faulting shared memory segments for proper NUMA readouts"
        );
    }

    LWLockAcquire(ShmemIndexLock(), LW_SHARED);

    hash_seq_init(hstat.as_mut_ptr(), ShmemIndex);

    /* output all allocated entries */
    loop {
        ent = hash_seq_search(hstat.as_mut_ptr()) as *mut ShmemIndexEnt;
        if ent.is_null() {
            break;
        }
        let mut i: c_int;
        let startptr: *mut c_char;
        let endptr: *mut c_char;
        let total_len: Size;

        /*
         * Calculate the range of OS pages used by this segment. The segment
         * may start / end half-way through a page, we want to count these
         * pages too. So we align the start/end pointers down/up, and then
         * calculate the number of pages from that.
         */
        startptr = TYPEALIGN_DOWN(os_page_size, (*ent).location as usize) as *mut c_char;
        /* ((char *) ent->location + ent->allocated_size, as a uintptr_t) */
        endptr = TYPEALIGN(
            os_page_size,
            ((*ent).location as usize).wrapping_add((*ent).allocated_size),
        ) as *mut c_char;
        /* (a ptrdiff_t, converted to Size) */
        total_len = (endptr as usize).wrapping_sub(startptr as usize);

        shm_ent_page_count = (total_len / os_page_size) as uint64;

        /*
         * If we ever get 0xff (-1) back from kernel inquiry, then we probably
         * have a bug in mapping buffers to OS pages.
         */
        memset(
            pages_status as *mut c_void,
            0xff,
            size_of::<c_int>().wrapping_mul(shm_ent_page_count as usize),
        );

        /*
         * Setup page_ptrs[] with pointers to all OS pages for this segment,
         * and get the NUMA status using pg_numa_query_pages.
         *
         * In order to get reliable results we also need to touch memory
         * pages, so that inquiry about NUMA memory node doesn't return -2
         * (ENOENT, which indicates unmapped/unallocated pages).
         */
        /* (i is compared as a uint64, the usual arithmetic conversions) */
        i = 0;
        while (i as uint64) < shm_ent_page_count {
            /* (i * os_page_size computed in Size) */
            *page_ptrs.offset(i as isize) =
                startptr.wrapping_add((i as Size).wrapping_mul(os_page_size)) as *mut c_void;

            if firstNumaTouch {
                pg_numa_touch_mem_if_required(*page_ptrs.offset(i as isize));
            }

            CHECK_FOR_INTERRUPTS();
            i += 1;
        }

        if pg_numa_query_pages(0, shm_ent_page_count as c_ulong, page_ptrs, pages_status) == -1 {
            elog!(ERROR, "failed NUMA pages inquiry status: %m");
        }

        /* Count number of NUMA nodes used for this shared memory entry */
        memset(
            nodes as *mut c_void,
            0,
            (size_of::<Size>() as uint64).wrapping_mul(max_nodes.wrapping_add(2)) as usize,
        );

        i = 0;
        while (i as uint64) < shm_ent_page_count {
            let s: c_int = *pages_status.offset(i as isize);

            /* Ensure we are adding only valid index to the array */
            /* (s is compared with max_nodes as a uint64) */
            if s >= 0 && (s as uint64) <= max_nodes {
                /* valid NUMA node */
                *nodes.offset(s as isize) = (*nodes.offset(s as isize)).wrapping_add(1);
                i += 1;
                continue;
            } else if s == -2 {
                /* -2 means ENOENT (e.g. page was moved to swap) */
                *nodes.add(max_nodes.wrapping_add(1) as usize) =
                    (*nodes.add(max_nodes.wrapping_add(1) as usize)).wrapping_add(1);
                i += 1;
                continue;
            }

            elog!(
                ERROR,
                "invalid NUMA node id outside of allowed range [0, %llu]: %d",
                max_nodes,
                s
            );
        }

        /* no NULLs for regular nodes */
        memset(nulls.as_mut_ptr() as *mut c_void, 0, size_of_val(&nulls));

        /*
         * Add one entry for each NUMA node, including those without allocated
         * memory for this segment.
         */
        i = 0;
        while (i as uint64) <= max_nodes {
            values[0] = CStringGetTextDatum((&raw const (*ent).key) as *const c_char);
            values[1] = Int32GetDatum(i);
            values[2] =
                Int64GetDatum((*nodes.offset(i as isize)).wrapping_mul(os_page_size) as int64);

            tuplestore_putvalues(
                (*rsinfo).setResult,
                (*rsinfo).setDesc,
                values.as_ptr(),
                nulls.as_ptr(),
            );
            i += 1;
        }

        /* The last entry is used for pages without a NUMA node. */
        nulls[1] = true;
        values[0] = CStringGetTextDatum((&raw const (*ent).key) as *const c_char);
        values[2] = Int64GetDatum(
            (*nodes.add(max_nodes.wrapping_add(1) as usize)).wrapping_mul(os_page_size) as int64,
        );

        tuplestore_putvalues(
            (*rsinfo).setResult,
            (*rsinfo).setDesc,
            values.as_ptr(),
            nulls.as_ptr(),
        );
    }

    LWLockRelease(ShmemIndexLock());
    firstNumaTouch = false;

    0 as Datum
}

/*
 * Determine the memory page size used for the shared memory segment.
 *
 * If the shared segment was allocated using huge pages, returns the size of
 * a huge page. Otherwise returns the size of regular memory page.
 *
 * This should be used only after shared memory has been initialized.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_shmem_pagesize() -> Size {
    let mut os_page_size: Size;
    #[cfg(windows)]
    {
        let mut sysinfo: SYSTEM_INFO = zeroed(); /* uninitialized in the C */

        GetSystemInfo(&raw mut sysinfo);
        os_page_size = sysinfo.dwPageSize as Size;
    }
    #[cfg(not(windows))]
    {
        /* (the long is converted to Size) */
        os_page_size = sysconf(pg_sys::libc::_SC_PAGESIZE) as Size;
    }

    Assert!(huge_pages_status != HUGE_PAGES_UNKNOWN as c_int);

    if huge_pages_status == HUGE_PAGES_ON as c_int {
        GetHugePageSize(&raw mut os_page_size, null_mut());
    }

    os_page_size
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn pg_numa_available(fcinfo: FunctionCallInfo) -> Datum {
    BoolGetDatum(pg_numa_init() != -1)
}
