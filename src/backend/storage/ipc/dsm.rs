/*-------------------------------------------------------------------------
 *
 * dsm.c
 *	  manage dynamic shared memory segments
 *
 * This file provides a set of services to make programming with dynamic
 * shared memory segments more convenient.  Unlike the low-level
 * facilities provided by dsm_impl.h and dsm_impl.c, mappings and segments
 * created using this module will be cleaned up automatically.  Mappings
 * will be removed when the resource owner under which they were created
 * is cleaned up, unless dsm_pin_mapping() is used, in which case they
 * have session lifespan.  Segments will be removed when there are no
 * remaining mappings, or at postmaster shutdown in any case.  After a
 * hard postmaster crash, remaining segments will be removed, if they
 * still exist, at the next postmaster startup.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/storage/ipc/dsm.c
 *
 * Ported from dsm.c.
 *
 * #ifdef EXEC_BACKEND is the cfg of the same name (src/pg_sys/config_cfgs.rs).
 *
 *-------------------------------------------------------------------------
 */

/* size % FPM_PAGE_SIZE > 0 is written as the C writes it */
#![allow(clippy::manual_is_multiple_of)]

use core::ffi::*;
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{strlen, strncmp};
use pg_sys::*;

pg_check_decl!(dsm_postmaster_startup(_));
pg_check_decl!(dsm_cleanup_using_control_segment(_));
#[cfg(EXEC_BACKEND)]
pg_check_decl!(dsm_set_control_handle(_));
pg_check_decl!(dsm_create(_, _));
pg_check_decl!(dsm_attach(_));
pg_check_decl!(dsm_backend_shutdown());
pg_check_decl!(dsm_detach_all());
pg_check_decl!(dsm_detach(_));
pg_check_decl!(dsm_pin_mapping(_));
pg_check_decl!(dsm_unpin_mapping(_));
pg_check_decl!(dsm_pin_segment(_));
pg_check_decl!(dsm_unpin_segment(_));
pg_check_decl!(dsm_find_mapping(_));
pg_check_decl!(dsm_segment_address(_));
pg_check_decl!(dsm_segment_map_length(_));
pg_check_decl!(dsm_segment_handle(_));
pg_check_decl!(on_dsm_detach(_, _, _));
pg_check_decl!(cancel_on_dsm_detach(_, _, _));
pg_check_decl!(reset_on_dsm_detach());

const PG_DYNSHMEM_CONTROL_MAGIC: uint32 = 0x9a503d32;

const PG_DYNSHMEM_FIXED_SLOTS: c_int = 64;
const PG_DYNSHMEM_SLOTS_PER_BACKEND: c_int = 5;

const INVALID_CONTROL_SLOT: uint32 = -1i32 as uint32;

/* Backend-local tracking for on-detach callbacks. */
#[repr(C)]
struct dsm_segment_detach_callback {
    function: on_dsm_detach_callback,
    arg: Datum,
    node: slist_node,
}

const _: () = assert!(size_of::<dsm_segment_detach_callback>() == 24);
const _: () = assert!(offset_of!(dsm_segment_detach_callback, function) == 0);
const _: () = assert!(offset_of!(dsm_segment_detach_callback, arg) == 8);
const _: () = assert!(offset_of!(dsm_segment_detach_callback, node) == 16);

/*
 * Backend-local state for a dynamic shared memory segment.
 *
 * storage/dsm.h only declares the struct; this definition shadows the opaque
 * pg_sys::dsm_segment, which the exported functions take and return.
 */
#[repr(C)]
struct dsm_segment {
    node: dlist_node,            /* List link in dsm_segment_list. */
    resowner: ResourceOwner,     /* Resource owner. */
    handle: dsm_handle,          /* Segment name. */
    control_slot: uint32,        /* Slot in control segment. */
    impl_private: *mut c_void,   /* Implementation-specific private data. */
    mapped_address: *mut c_void, /* Mapping address, or NULL if unmapped. */
    mapped_size: Size,           /* Size of our mapping. */
    on_detach: slist_head,       /* On-detach callbacks. */
}

const _: () = assert!(size_of::<dsm_segment>() == 64);
const _: () = assert!(offset_of!(dsm_segment, node) == 0);
const _: () = assert!(offset_of!(dsm_segment, resowner) == 16);
const _: () = assert!(offset_of!(dsm_segment, handle) == 24);
const _: () = assert!(offset_of!(dsm_segment, control_slot) == 28);
const _: () = assert!(offset_of!(dsm_segment, impl_private) == 32);
const _: () = assert!(offset_of!(dsm_segment, mapped_address) == 40);
const _: () = assert!(offset_of!(dsm_segment, mapped_size) == 48);
const _: () = assert!(offset_of!(dsm_segment, on_detach) == 56);

/* Shared-memory state for a dynamic shared memory segment. */
#[repr(C)]
struct dsm_control_item {
    handle: dsm_handle,
    refcnt: uint32, /* 2+ = active, 1 = moribund, 0 = gone */
    first_page: usize,
    npages: usize,
    impl_private_pm_handle: *mut c_void, /* only needed on Windows */
    pinned: bool,
}

const _: () = assert!(size_of::<dsm_control_item>() == 40);
const _: () = assert!(offset_of!(dsm_control_item, handle) == 0);
const _: () = assert!(offset_of!(dsm_control_item, refcnt) == 4);
const _: () = assert!(offset_of!(dsm_control_item, first_page) == 8);
const _: () = assert!(offset_of!(dsm_control_item, npages) == 16);
const _: () = assert!(offset_of!(dsm_control_item, impl_private_pm_handle) == 24);
const _: () = assert!(offset_of!(dsm_control_item, pinned) == 32);

/* Layout of the dynamic shared memory control segment. */
#[repr(C)]
struct dsm_control_header {
    magic: uint32,
    nitems: uint32,
    maxitems: uint32,
    item: [dsm_control_item; 0], /* FLEXIBLE_ARRAY_MEMBER */
}

const _: () = assert!(size_of::<dsm_control_header>() == 16);
const _: () = assert!(offset_of!(dsm_control_header, magic) == 0);
const _: () = assert!(offset_of!(dsm_control_header, nitems) == 4);
const _: () = assert!(offset_of!(dsm_control_header, maxitems) == 8);
const _: () = assert!(offset_of!(dsm_control_header, item) == 16);

/* &control->item[i], without a bounds check, as in the C. */
#[inline(always)]
unsafe fn control_item(control: *mut dsm_control_header, i: uint32) -> *mut dsm_control_item {
    (&raw mut (*control).item as *mut dsm_control_item).wrapping_add(i as usize)
}

/*
 * static void dsm_cleanup_for_mmap(void);
 * static void dsm_postmaster_shutdown(int code, Datum arg);
 * static dsm_segment *dsm_create_descriptor(void);
 * static bool dsm_control_segment_sane(dsm_control_header *control,
 *                                      Size mapped_size);
 * static uint64 dsm_control_bytes_needed(uint32 nitems);
 * static inline dsm_handle make_main_region_dsm_handle(int slot);
 * static inline bool is_main_region_dsm_handle(dsm_handle handle);
 */

/* Has this backend initialized the dynamic shared memory system yet? */
static mut dsm_init_done: bool = false;

/* Preallocated DSM space in the main shared memory region. */
static mut dsm_main_space_begin: *mut c_void = null_mut();
static mut dsm_main_space_size: usize = 0;

/*
 * static void dsm_main_space_request(void *arg);
 * static void dsm_main_space_init(void *arg);
 */

#[unsafe(no_mangle)]
pub static dsm_shmem_callbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(dsm_main_space_request),
    init_fn: Some(dsm_main_space_init),
    attach_fn: None,
    opaque_arg: null_mut(),
};

/* dsm_shmem_callbacks has the type storage/subsystems.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::dsm_shmem_callbacks,
            &raw const dsm_shmem_callbacks,
        ];
    }
};

/*
 * List of dynamic shared memory segments used by this backend.
 *
 * At process exit time, we must decrement the reference count of each
 * segment we have attached; this list makes it possible to find all such
 * segments.
 *
 * This list should always be empty in the postmaster.  We could probably
 * allow the postmaster to map dynamic shared memory segments before it
 * begins to start child processes, provided that each process adjusted
 * the reference counts for those segments in the control segment at
 * startup time, but there's no obvious need for such a facility, which
 * would also be complex to handle in the EXEC_BACKEND case.  Once the
 * postmaster has begun spawning children, there's an additional problem:
 * each new mapping would require an update to the control segment,
 * which requires locking, in which the postmaster must not be involved.
 */
static mut dsm_segment_list: dlist_head = unsafe { DLIST_STATIC_INIT(&raw mut dsm_segment_list) };

/*
 * Control segment information.
 *
 * Unlike ordinary shared memory segments, the control segment is not
 * reference counted; instead, it lasts for the postmaster's entire
 * life cycle.  For simplicity, it doesn't have a dsm_segment object either.
 */
static mut dsm_control_handle: dsm_handle = 0;
static mut dsm_control: *mut dsm_control_header = null_mut();
static mut dsm_control_mapped_size: Size = 0;
static mut dsm_control_impl_private: *mut c_void = null_mut();

/*
 * ResourceOwner callbacks to hold DSM segments
 *
 * static void ResOwnerReleaseDSM(Datum res);
 * static char *ResOwnerPrintDSM(Datum res);
 */

static dsm_resowner_desc: ResourceOwnerDesc = ResourceOwnerDesc {
    name: c"dynamic shared memory segment".as_ptr(),
    release_phase: RESOURCE_RELEASE_BEFORE_LOCKS,
    release_priority: RELEASE_PRIO_DSMS as ResourceReleasePriority,
    ReleaseResource: Some(ResOwnerReleaseDSM),
    DebugPrint: Some(ResOwnerPrintDSM),
};

/* Convenience wrappers over ResourceOwnerRemember/Forget */
#[inline]
unsafe fn ResourceOwnerRememberDSM(owner: ResourceOwner, seg: *mut dsm_segment) {
    ResourceOwnerRemember(owner, PointerGetDatum(seg), &raw const dsm_resowner_desc);
}
#[inline]
unsafe fn ResourceOwnerForgetDSM(owner: ResourceOwner, seg: *mut dsm_segment) {
    ResourceOwnerForget(owner, PointerGetDatum(seg), &raw const dsm_resowner_desc);
}

/*
 * Start up the dynamic shared memory system.
 *
 * This is called just once during each cluster lifetime, at postmaster
 * startup time.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsm_postmaster_startup(shim: *mut PGShmemHeader) {
    pg_func!(dsm_postmaster_startup);
    let mut dsm_control_address: *mut c_void = null_mut();
    let maxitems: uint32;
    let segsize: Size;

    Assert!(!IsUnderPostmaster);

    /*
     * If we're using the mmap implementations, clean up any leftovers.
     * Cleanup isn't needed on Windows, and happens earlier in startup for
     * POSIX and System V shared memory, via a direct call to
     * dsm_cleanup_using_control_segment.
     */
    if dynamic_shared_memory_type == DSM_IMPL_MMAP {
        dsm_cleanup_for_mmap();
    }

    /* Determine size for new control segment. */
    maxitems = PG_DYNSHMEM_FIXED_SLOTS
        .wrapping_add(PG_DYNSHMEM_SLOTS_PER_BACKEND.wrapping_mul(MaxBackends))
        as uint32;
    elog!(
        DEBUG2,
        "dynamic shared memory system will support %u segments",
        maxitems
    );
    segsize = dsm_control_bytes_needed(maxitems) as Size;

    /*
     * Loop until we find an unused identifier for the new control segment. We
     * sometimes use DSM_HANDLE_INVALID as a sentinel value indicating "no
     * control segment", so avoid generating that value for a real handle.
     */
    loop {
        Assert!(dsm_control_address.is_null());
        Assert!(dsm_control_mapped_size == 0);
        /* Use even numbers only */
        dsm_control_handle = pg_prng_uint32(&raw mut pg_global_prng_state) << 1;
        if dsm_control_handle == DSM_HANDLE_INVALID {
            continue;
        }
        if dsm_impl_op(
            DSM_OP_CREATE,
            dsm_control_handle,
            segsize,
            &raw mut dsm_control_impl_private,
            &raw mut dsm_control_address,
            &raw mut dsm_control_mapped_size,
            ERROR,
        ) {
            break;
        }
    }
    dsm_control = dsm_control_address as *mut dsm_control_header;
    on_shmem_exit(Some(dsm_postmaster_shutdown), PointerGetDatum(shim));
    elog!(
        DEBUG2,
        "created dynamic shared memory control segment %u (%zu bytes)",
        dsm_control_handle,
        segsize
    );
    (*shim).dsm_control = dsm_control_handle;

    /* Initialize control segment. */
    (*dsm_control).magic = PG_DYNSHMEM_CONTROL_MAGIC;
    (*dsm_control).nitems = 0;
    (*dsm_control).maxitems = maxitems;
}

/*
 * Determine whether the control segment from the previous postmaster
 * invocation still exists.  If so, remove the dynamic shared memory
 * segments to which it refers, and then the control segment itself.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsm_cleanup_using_control_segment(old_control_handle: dsm_handle) {
    pg_func!(dsm_cleanup_using_control_segment);
    let mut mapped_address: *mut c_void = null_mut();
    let mut junk_mapped_address: *mut c_void = null_mut();
    let mut impl_private: *mut c_void = null_mut();
    let mut junk_impl_private: *mut c_void = null_mut();
    let mut mapped_size: Size = 0;
    let mut junk_mapped_size: Size = 0;
    let nitems: uint32;
    let mut i: uint32;
    let old_control: *mut dsm_control_header;

    /*
     * Try to attach the segment.  If this fails, it probably just means that
     * the operating system has been rebooted and the segment no longer
     * exists, or an unrelated process has used the same shm ID.  So just fall
     * out quietly.
     */
    if !dsm_impl_op(
        DSM_OP_ATTACH,
        old_control_handle,
        0,
        &raw mut impl_private,
        &raw mut mapped_address,
        &raw mut mapped_size,
        DEBUG1,
    ) {
        return;
    }

    /*
     * We've managed to reattach it, but the contents might not be sane. If
     * they aren't, we disregard the segment after all.
     */
    old_control = mapped_address as *mut dsm_control_header;
    if !dsm_control_segment_sane(old_control, mapped_size) {
        dsm_impl_op(
            DSM_OP_DETACH,
            old_control_handle,
            0,
            &raw mut impl_private,
            &raw mut mapped_address,
            &raw mut mapped_size,
            LOG,
        );
        return;
    }

    /*
     * OK, the control segment looks basically valid, so we can use it to get
     * a list of segments that need to be removed.
     */
    nitems = (*old_control).nitems;
    i = 0;
    while i < nitems {
        let handle: dsm_handle;
        let refcnt: uint32;

        /* If the reference count is 0, the slot is actually unused. */
        refcnt = (*control_item(old_control, i)).refcnt;
        if refcnt == 0 {
            i += 1;
            continue;
        }

        /* If it was using the main shmem area, there is nothing to do. */
        handle = (*control_item(old_control, i)).handle;
        if is_main_region_dsm_handle(handle) {
            i += 1;
            continue;
        }

        /* Log debugging information. */
        elog!(
            DEBUG2,
            "cleaning up orphaned dynamic shared memory with ID %u (reference count %u)",
            handle,
            refcnt
        );

        /* Destroy the referenced segment. */
        dsm_impl_op(
            DSM_OP_DESTROY,
            handle,
            0,
            &raw mut junk_impl_private,
            &raw mut junk_mapped_address,
            &raw mut junk_mapped_size,
            LOG,
        );
        i += 1;
    }

    /* Destroy the old control segment, too. */
    elog!(
        DEBUG2,
        "cleaning up dynamic shared memory control segment with ID %u",
        old_control_handle
    );
    dsm_impl_op(
        DSM_OP_DESTROY,
        old_control_handle,
        0,
        &raw mut impl_private,
        &raw mut mapped_address,
        &raw mut mapped_size,
        LOG,
    );
}

/*
 * When we're using the mmap shared memory implementation, "shared memory"
 * segments might even manage to survive an operating system reboot.
 * But there's no guarantee as to exactly what will survive: some segments
 * may survive, and others may not, and the contents of some may be out
 * of date.  In particular, the control segment may be out of date, so we
 * can't rely on it to figure out what to remove.  However, since we know
 * what directory contains the files we used as shared memory, we can simply
 * scan the directory and blow everything away that shouldn't be there.
 */
unsafe fn dsm_cleanup_for_mmap() {
    pg_func!(dsm_cleanup_for_mmap);
    let dir: *mut DIR;
    let mut dent: *mut dirent;

    /* Scan the directory for something with a name of the correct format. */
    dir = AllocateDir(PG_DYNSHMEM_DIR.as_ptr());

    loop {
        dent = ReadDir(dir, PG_DYNSHMEM_DIR.as_ptr());
        if dent.is_null() {
            break;
        }
        if strncmp(
            (*dent).d_name.as_ptr(),
            PG_DYNSHMEM_MMAP_FILE_PREFIX.as_ptr(),
            strlen(PG_DYNSHMEM_MMAP_FILE_PREFIX.as_ptr()),
        ) == 0
        {
            let mut buf: [c_char; DSM_CLEANUP_BUF_SIZE] = [0; DSM_CLEANUP_BUF_SIZE];

            /* PG_DYNSHMEM_DIR "/%s" */
            snprintf!(
                buf.as_mut_ptr(),
                size_of::<[c_char; DSM_CLEANUP_BUF_SIZE]>(),
                "pg_dynshmem/%s",
                (*dent).d_name.as_ptr()
            );

            elog!(DEBUG2, "removing file \"%s\"", buf.as_ptr());

            /* We found a matching file; so remove it. */
            if unlink(buf.as_ptr()) != 0 {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!("could not remove file \"%s\": %m", buf.as_ptr())
                );
            }
        }
    }

    /* Cleanup complete. */
    FreeDir(dir);
}

/* char buf[MAXPGPATH + sizeof(PG_DYNSHMEM_DIR)] in dsm_cleanup_for_mmap() */
const DSM_CLEANUP_BUF_SIZE: usize = MAXPGPATH as usize + PG_DYNSHMEM_DIR.to_bytes_with_nul().len();

/* the format "pg_dynshmem/%s" above is PG_DYNSHMEM_DIR "/%s" */
const _: () = assert!(matches!(PG_DYNSHMEM_DIR.to_bytes(), b"pg_dynshmem"));

/*
 * At shutdown time, we iterate over the control segment and remove all
 * remaining dynamic shared memory segments.  We avoid throwing errors here;
 * the postmaster is shutting down either way, and this is just non-critical
 * resource cleanup.
 */
#[allow(unused_variables)] /* code, as in the C */
unsafe extern "C" fn dsm_postmaster_shutdown(code: c_int, arg: Datum) {
    pg_func!(dsm_postmaster_shutdown);
    let nitems: uint32;
    let mut i: uint32;
    let mut dsm_control_address: *mut c_void;
    let mut junk_mapped_address: *mut c_void = null_mut();
    let mut junk_impl_private: *mut c_void = null_mut();
    let mut junk_mapped_size: Size = 0;
    let shim: *mut PGShmemHeader = DatumGetPointer(arg) as *mut PGShmemHeader;

    /*
     * If some other backend exited uncleanly, it might have corrupted the
     * control segment while it was dying.  In that case, we warn and ignore
     * the contents of the control segment.  This may end up leaving behind
     * stray shared memory segments, but there's not much we can do about that
     * if the metadata is gone.
     */
    nitems = (*dsm_control).nitems;
    if !dsm_control_segment_sane(dsm_control, dsm_control_mapped_size) {
        ereport!(
            LOG,
            errmsg!("dynamic shared memory control segment is corrupt")
        );
        return;
    }

    /* Remove any remaining segments. */
    i = 0;
    while i < nitems {
        let handle: dsm_handle;

        /* If the reference count is 0, the slot is actually unused. */
        if (*control_item(dsm_control, i)).refcnt == 0 {
            i += 1;
            continue;
        }

        handle = (*control_item(dsm_control, i)).handle;
        if is_main_region_dsm_handle(handle) {
            i += 1;
            continue;
        }

        /* Log debugging information. */
        elog!(
            DEBUG2,
            "cleaning up orphaned dynamic shared memory with ID %u",
            handle
        );

        /* Destroy the segment. */
        dsm_impl_op(
            DSM_OP_DESTROY,
            handle,
            0,
            &raw mut junk_impl_private,
            &raw mut junk_mapped_address,
            &raw mut junk_mapped_size,
            LOG,
        );
        i += 1;
    }

    /* Remove the control segment itself. */
    elog!(
        DEBUG2,
        "cleaning up dynamic shared memory control segment with ID %u",
        dsm_control_handle
    );
    dsm_control_address = dsm_control as *mut c_void;
    dsm_impl_op(
        DSM_OP_DESTROY,
        dsm_control_handle,
        0,
        &raw mut dsm_control_impl_private,
        &raw mut dsm_control_address,
        &raw mut dsm_control_mapped_size,
        LOG,
    );
    dsm_control = dsm_control_address as *mut dsm_control_header;
    (*shim).dsm_control = 0;
}

/*
 * Prepare this backend for dynamic shared memory usage.  Under EXEC_BACKEND,
 * we must reread the state file and map the control segment; in other cases,
 * we'll have inherited the postmaster's mapping and global variables.
 */
unsafe fn dsm_backend_startup() {
    pg_func!(dsm_backend_startup);

    #[cfg(EXEC_BACKEND)]
    if IsUnderPostmaster {
        let mut control_address: *mut c_void = null_mut();

        /* Attach control segment. */
        Assert!(dsm_control_handle != 0);
        dsm_impl_op(
            DSM_OP_ATTACH,
            dsm_control_handle,
            0,
            &raw mut dsm_control_impl_private,
            &raw mut control_address,
            &raw mut dsm_control_mapped_size,
            ERROR,
        );
        dsm_control = control_address as *mut dsm_control_header;
        /* If control segment doesn't look sane, something is badly wrong. */
        if !dsm_control_segment_sane(dsm_control, dsm_control_mapped_size) {
            dsm_impl_op(
                DSM_OP_DETACH,
                dsm_control_handle,
                0,
                &raw mut dsm_control_impl_private,
                &raw mut control_address,
                &raw mut dsm_control_mapped_size,
                WARNING,
            );
            ereport!(
                FATAL,
                errcode(ERRCODE_INTERNAL_ERROR),
                errmsg!("dynamic shared memory control segment is not valid")
            );
        }
    }

    dsm_init_done = true;
}

/*
 * When running under EXEC_BACKEND, we get a callback here when the main
 * shared memory segment is re-attached, so that we can record the control
 * handle retrieved from it.
 */
#[cfg(EXEC_BACKEND)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsm_set_control_handle(h: dsm_handle) {
    Assert!(dsm_control_handle == 0 && h != 0);
    dsm_control_handle = h;
}

/*
 * Reserve space in the main shared memory segment for DSM segments.
 */
#[allow(unused_variables)] /* arg, as in the C */
unsafe extern "C" fn dsm_main_space_request(arg: *mut c_void) {
    dsm_main_space_size = ((1024 * 1024) as usize).wrapping_mul(min_dynamic_shared_memory as usize);

    if dsm_main_space_size == 0 {
        return;
    }

    /* the size_t is converted to the field's ssize_t */
    ShmemRequestStruct!(
        name: c"Preallocated DSM".as_ptr(),
        size: dsm_main_space_size as isize,
        ptr: &raw mut dsm_main_space_begin,
    );
}

#[allow(unused_variables)] /* arg, as in the C */
unsafe extern "C" fn dsm_main_space_init(arg: *mut c_void) {
    let fpm: *mut FreePageManager = dsm_main_space_begin as *mut FreePageManager;
    let mut first_page: usize = 0;
    let pages: usize;

    if dsm_main_space_size == 0 {
        return;
    }

    /* Reserve space for the FreePageManager. */
    while first_page * (FPM_PAGE_SIZE as usize) < size_of::<FreePageManager>() {
        first_page += 1;
    }

    /* Initialize it and give it all the rest of the space. */
    FreePageManagerInitialize(fpm, dsm_main_space_begin as *mut c_char);
    pages = (dsm_main_space_size / FPM_PAGE_SIZE as usize).wrapping_sub(first_page);
    FreePageManagerPut(fpm, first_page, pages);
}

/*
 * Create a new dynamic shared memory segment.
 *
 * If there is a non-NULL CurrentResourceOwner, the new segment is associated
 * with it and must be detached before the resource owner releases, or a
 * warning will be logged.  If CurrentResourceOwner is NULL, the segment
 * remains attached until explicitly detached or the session ends.
 * Creating with a NULL CurrentResourceOwner is equivalent to creating
 * with a non-NULL CurrentResourceOwner and then calling dsm_pin_mapping.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsm_create(size: Size, flags: c_int) -> *mut pg_sys::dsm_segment {
    pg_func!(dsm_create);
    let seg: *mut dsm_segment;
    let mut i: uint32;
    let nitems: uint32;
    let mut npages: usize = 0;
    let mut first_page: usize = 0;
    let dsm_main_space_fpm: *mut FreePageManager = dsm_main_space_begin as *mut FreePageManager;
    let mut using_main_dsm_region: bool = false;

    /*
     * Unsafe in postmaster. It might seem pointless to allow use of dsm in
     * single user mode, but otherwise some subsystems will need dedicated
     * single user mode code paths.
     */
    Assert!(IsUnderPostmaster || !IsPostmasterEnvironment);

    if !dsm_init_done {
        dsm_backend_startup();
    }

    /* Create a new segment descriptor. */
    seg = dsm_create_descriptor();

    /*
     * Lock the control segment while we try to allocate from the main shared
     * memory area, if configured.
     */
    if !dsm_main_space_fpm.is_null() {
        npages = size / FPM_PAGE_SIZE as usize;
        if size % FPM_PAGE_SIZE as usize > 0 {
            /* npages <= SIZE_MAX / FPM_PAGE_SIZE: no overflow */
            npages += 1;
        }

        LWLockAcquire(DynamicSharedMemoryControlLock(), LW_EXCLUSIVE);
        if FreePageManagerGet(dsm_main_space_fpm, npages, &raw mut first_page) {
            /* We can carve out a piece of the main shared memory segment. */
            (*seg).mapped_address = (dsm_main_space_begin as *mut c_char)
                .wrapping_add(first_page.wrapping_mul(FPM_PAGE_SIZE as usize))
                as *mut c_void;
            (*seg).mapped_size = npages.wrapping_mul(FPM_PAGE_SIZE as usize);
            using_main_dsm_region = true;
            /* We'll choose a handle below. */
        }
    }

    if !using_main_dsm_region {
        /*
         * We need to create a new memory segment.  Loop until we find an
         * unused segment identifier.
         */
        if !dsm_main_space_fpm.is_null() {
            LWLockRelease(DynamicSharedMemoryControlLock());
        }
        loop {
            Assert!((*seg).mapped_address.is_null() && (*seg).mapped_size == 0);
            /* Use even numbers only */
            (*seg).handle = pg_prng_uint32(&raw mut pg_global_prng_state) << 1;
            if (*seg).handle == DSM_HANDLE_INVALID {
                /* Reserve sentinel */
                continue;
            }
            if dsm_impl_op(
                DSM_OP_CREATE,
                (*seg).handle,
                size,
                &raw mut (*seg).impl_private,
                &raw mut (*seg).mapped_address,
                &raw mut (*seg).mapped_size,
                ERROR,
            ) {
                break;
            }
        }
        LWLockAcquire(DynamicSharedMemoryControlLock(), LW_EXCLUSIVE);
    }

    /* Search the control segment for an unused slot. */
    nitems = (*dsm_control).nitems;
    i = 0;
    while i < nitems {
        if (*control_item(dsm_control, i)).refcnt == 0 {
            if using_main_dsm_region {
                (*seg).handle = make_main_region_dsm_handle(i as c_int);
                (*control_item(dsm_control, i)).first_page = first_page;
                (*control_item(dsm_control, i)).npages = npages;
            } else {
                Assert!(!is_main_region_dsm_handle((*seg).handle));
            }
            (*control_item(dsm_control, i)).handle = (*seg).handle;
            /* refcnt of 1 triggers destruction, so start at 2 */
            (*control_item(dsm_control, i)).refcnt = 2;
            (*control_item(dsm_control, i)).impl_private_pm_handle = null_mut();
            (*control_item(dsm_control, i)).pinned = false;
            (*seg).control_slot = i;
            LWLockRelease(DynamicSharedMemoryControlLock());
            return seg as *mut pg_sys::dsm_segment;
        }
        i += 1;
    }

    /* Verify that we can support an additional mapping. */
    if nitems >= (*dsm_control).maxitems {
        if using_main_dsm_region {
            FreePageManagerPut(dsm_main_space_fpm, first_page, npages);
        }
        LWLockRelease(DynamicSharedMemoryControlLock());
        if !using_main_dsm_region {
            dsm_impl_op(
                DSM_OP_DESTROY,
                (*seg).handle,
                0,
                &raw mut (*seg).impl_private,
                &raw mut (*seg).mapped_address,
                &raw mut (*seg).mapped_size,
                WARNING,
            );
        }
        if !(*seg).resowner.is_null() {
            ResourceOwnerForgetDSM((*seg).resowner, seg);
        }
        dlist_delete(&raw mut (*seg).node);
        pfree(seg as *mut c_void);

        if (flags & DSM_CREATE_NULL_IF_MAXSEGMENTS) != 0 {
            return null_mut();
        }
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_RESOURCES),
            errmsg!("too many dynamic shared memory segments")
        );
    }

    /* Enter the handle into a new array slot. */
    if using_main_dsm_region {
        (*seg).handle = make_main_region_dsm_handle(nitems as c_int);
        (*control_item(dsm_control, i)).first_page = first_page;
        (*control_item(dsm_control, i)).npages = npages;
    }
    (*control_item(dsm_control, nitems)).handle = (*seg).handle;
    /* refcnt of 1 triggers destruction, so start at 2 */
    (*control_item(dsm_control, nitems)).refcnt = 2;
    (*control_item(dsm_control, nitems)).impl_private_pm_handle = null_mut();
    (*control_item(dsm_control, nitems)).pinned = false;
    (*seg).control_slot = nitems;
    /* nitems < maxitems, checked above */
    (*dsm_control).nitems += 1;
    LWLockRelease(DynamicSharedMemoryControlLock());

    seg as *mut pg_sys::dsm_segment
}

/*
 * Attach a dynamic shared memory segment.
 *
 * See comments for dsm_segment_handle() for an explanation of how this
 * is intended to be used.
 *
 * This function will return NULL if the segment isn't known to the system.
 * This can happen if we're asked to attach the segment, but then everyone
 * else detaches it (causing it to be destroyed) before we get around to
 * attaching it.
 *
 * If there is a non-NULL CurrentResourceOwner, the attached segment is
 * associated with it and must be detached before the resource owner releases,
 * or a warning will be logged.  Otherwise the segment remains attached until
 * explicitly detached or the session ends.  See the note atop dsm_create().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsm_attach(h: dsm_handle) -> *mut pg_sys::dsm_segment {
    pg_func!(dsm_attach);
    let mut seg: *mut dsm_segment;
    let mut iter: dlist_iter = dlist_iter {
        cur: null_mut(),
        end: null_mut(),
    };
    let mut i: uint32;
    let nitems: uint32;

    /* Unsafe in postmaster (and pointless in a stand-alone backend). */
    Assert!(IsUnderPostmaster);

    if !dsm_init_done {
        dsm_backend_startup();
    }

    /*
     * Since this is just a debugging cross-check, we could leave it out
     * altogether, or include it only in assert-enabled builds.  But since the
     * list of attached segments should normally be very short, let's include
     * it always for right now.
     *
     * If you're hitting this error, you probably want to attempt to find an
     * existing mapping via dsm_find_mapping() before calling dsm_attach() to
     * create a new one.
     */
    dlist_foreach!(iter, &raw mut dsm_segment_list, {
        seg = dlist_container!(dsm_segment, node, iter.cur);
        if (*seg).handle == h {
            elog!(ERROR, "can't attach the same segment more than once");
        }
    });

    /* Create a new segment descriptor. */
    seg = dsm_create_descriptor();
    (*seg).handle = h;

    /* Bump reference count for this segment in shared memory. */
    LWLockAcquire(DynamicSharedMemoryControlLock(), LW_EXCLUSIVE);
    nitems = (*dsm_control).nitems;
    i = 0;
    while i < nitems {
        /*
         * If the reference count is 0, the slot is actually unused.  If the
         * reference count is 1, the slot is still in use, but the segment is
         * in the process of going away; even if the handle matches, another
         * slot may already have started using the same handle value by
         * coincidence so we have to keep searching.
         */
        if (*control_item(dsm_control, i)).refcnt <= 1 {
            i += 1;
            continue;
        }

        /* If the handle doesn't match, it's not the slot we want. */
        if (*control_item(dsm_control, i)).handle != (*seg).handle {
            i += 1;
            continue;
        }

        /* Otherwise we've found a match. */
        (*control_item(dsm_control, i)).refcnt =
            (*control_item(dsm_control, i)).refcnt.wrapping_add(1);
        (*seg).control_slot = i;
        if is_main_region_dsm_handle((*seg).handle) {
            (*seg).mapped_address = (dsm_main_space_begin as *mut c_char).wrapping_add(
                (*control_item(dsm_control, i))
                    .first_page
                    .wrapping_mul(FPM_PAGE_SIZE as usize),
            ) as *mut c_void;
            (*seg).mapped_size = (*control_item(dsm_control, i))
                .npages
                .wrapping_mul(FPM_PAGE_SIZE as usize);
        }
        break;
    }
    LWLockRelease(DynamicSharedMemoryControlLock());

    /*
     * If we didn't find the handle we're looking for in the control segment,
     * it probably means that everyone else who had it mapped, including the
     * original creator, died before we got to this point. It's up to the
     * caller to decide what to do about that.
     */
    if (*seg).control_slot == INVALID_CONTROL_SLOT {
        dsm_detach(seg as *mut pg_sys::dsm_segment);
        return null_mut();
    }

    /* Here's where we actually try to map the segment. */
    if !is_main_region_dsm_handle((*seg).handle) {
        dsm_impl_op(
            DSM_OP_ATTACH,
            (*seg).handle,
            0,
            &raw mut (*seg).impl_private,
            &raw mut (*seg).mapped_address,
            &raw mut (*seg).mapped_size,
            ERROR,
        );
    }

    seg as *mut pg_sys::dsm_segment
}

/*
 * At backend shutdown time, detach any segments that are still attached.
 * (This is similar to dsm_detach_all, except that there's no reason to
 * unmap the control segment before exiting, so we don't bother.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsm_backend_shutdown() {
    while !dlist_is_empty(&raw const dsm_segment_list) {
        let seg: *mut dsm_segment;

        seg = dlist_head_element!(dsm_segment, node, &raw mut dsm_segment_list);
        dsm_detach(seg as *mut pg_sys::dsm_segment);
    }
}

/*
 * Detach all shared memory segments, including the control segments.  This
 * should be called, along with PGSharedMemoryDetach, in processes that
 * might inherit mappings but are not intended to be connected to dynamic
 * shared memory.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsm_detach_all() {
    let mut control_address: *mut c_void = dsm_control as *mut c_void;

    while !dlist_is_empty(&raw const dsm_segment_list) {
        let seg: *mut dsm_segment;

        seg = dlist_head_element!(dsm_segment, node, &raw mut dsm_segment_list);
        dsm_detach(seg as *mut pg_sys::dsm_segment);
    }

    if !control_address.is_null() {
        dsm_impl_op(
            DSM_OP_DETACH,
            dsm_control_handle,
            0,
            &raw mut dsm_control_impl_private,
            &raw mut control_address,
            &raw mut dsm_control_mapped_size,
            ERROR,
        );
    }
}

/*
 * Detach from a shared memory segment, destroying the segment if we
 * remove the last reference.
 *
 * This function should never fail.  It will often be invoked when aborting
 * a transaction, and a further error won't serve any purpose.  It's not a
 * complete disaster if we fail to unmap or destroy the segment; it means a
 * resource leak, but that doesn't necessarily preclude further operations.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsm_detach(seg: *mut pg_sys::dsm_segment) {
    let seg: *mut dsm_segment = seg as *mut dsm_segment;

    /*
     * Invoke registered callbacks.  Just in case one of those callbacks
     * throws a further error that brings us back here, pop the callback
     * before invoking it, to avoid infinite error recursion.  Don't allow
     * interrupts while running the individual callbacks in non-error code
     * paths, to avoid leaving cleanup work unfinished if we're interrupted by
     * a statement timeout or similar.
     */
    HOLD_INTERRUPTS();
    while !slist_is_empty(&raw const (*seg).on_detach) {
        let node: *mut slist_node;
        let cb: *mut dsm_segment_detach_callback;
        let function: on_dsm_detach_callback;
        let arg: Datum;

        node = slist_pop_head_node(&raw mut (*seg).on_detach);
        cb = slist_container!(dsm_segment_detach_callback, node, node);
        function = (*cb).function;
        arg = (*cb).arg;
        pfree(cb as *mut c_void);

        function.unwrap_unchecked()(seg as *mut pg_sys::dsm_segment, arg);
    }
    RESUME_INTERRUPTS();

    /*
     * Try to remove the mapping, if one exists.  Normally, there will be, but
     * maybe not, if we failed partway through a create or attach operation.
     * We remove the mapping before decrementing the reference count so that
     * the process that sees a zero reference count can be certain that no
     * remaining mappings exist.  Even if this fails, we pretend that it
     * works, because retrying is likely to fail in the same way.
     */
    if !(*seg).mapped_address.is_null() {
        if !is_main_region_dsm_handle((*seg).handle) {
            dsm_impl_op(
                DSM_OP_DETACH,
                (*seg).handle,
                0,
                &raw mut (*seg).impl_private,
                &raw mut (*seg).mapped_address,
                &raw mut (*seg).mapped_size,
                WARNING,
            );
        }
        (*seg).impl_private = null_mut();
        (*seg).mapped_address = null_mut();
        (*seg).mapped_size = 0;
    }

    /* Reduce reference count, if we previously increased it. */
    if (*seg).control_slot != INVALID_CONTROL_SLOT {
        let refcnt: uint32;
        let control_slot: uint32 = (*seg).control_slot;

        LWLockAcquire(DynamicSharedMemoryControlLock(), LW_EXCLUSIVE);
        Assert!((*control_item(dsm_control, control_slot)).handle == (*seg).handle);
        Assert!((*control_item(dsm_control, control_slot)).refcnt > 1);
        (*control_item(dsm_control, control_slot)).refcnt =
            (*control_item(dsm_control, control_slot))
                .refcnt
                .wrapping_sub(1);
        refcnt = (*control_item(dsm_control, control_slot)).refcnt;
        (*seg).control_slot = INVALID_CONTROL_SLOT;
        LWLockRelease(DynamicSharedMemoryControlLock());

        /* If new reference count is 1, try to destroy the segment. */
        if refcnt == 1 {
            /* A pinned segment should never reach 1. */
            Assert!(!(*control_item(dsm_control, control_slot)).pinned);

            /*
             * If we fail to destroy the segment here, or are killed before we
             * finish doing so, the reference count will remain at 1, which
             * will mean that nobody else can attach to the segment.  At
             * postmaster shutdown time, or when a new postmaster is started
             * after a hard kill, another attempt will be made to remove the
             * segment.
             *
             * The main case we're worried about here is being killed by a
             * signal before we can finish removing the segment.  In that
             * case, it's important to be sure that the segment still gets
             * removed. If we actually fail to remove the segment for some
             * other reason, the postmaster may not have any better luck than
             * we did.  There's not much we can do about that, though.
             */
            if is_main_region_dsm_handle((*seg).handle)
                || dsm_impl_op(
                    DSM_OP_DESTROY,
                    (*seg).handle,
                    0,
                    &raw mut (*seg).impl_private,
                    &raw mut (*seg).mapped_address,
                    &raw mut (*seg).mapped_size,
                    WARNING,
                )
            {
                LWLockAcquire(DynamicSharedMemoryControlLock(), LW_EXCLUSIVE);
                if is_main_region_dsm_handle((*seg).handle) {
                    FreePageManagerPut(
                        dsm_main_space_begin as *mut FreePageManager,
                        (*control_item(dsm_control, control_slot)).first_page,
                        (*control_item(dsm_control, control_slot)).npages,
                    );
                }
                Assert!((*control_item(dsm_control, control_slot)).handle == (*seg).handle);
                Assert!((*control_item(dsm_control, control_slot)).refcnt == 1);
                (*control_item(dsm_control, control_slot)).refcnt = 0;
                LWLockRelease(DynamicSharedMemoryControlLock());
            }
        }
    }

    /* Clean up our remaining backend-private data structures. */
    if !(*seg).resowner.is_null() {
        ResourceOwnerForgetDSM((*seg).resowner, seg);
    }
    dlist_delete(&raw mut (*seg).node);
    pfree(seg as *mut c_void);
}

/*
 * Keep a dynamic shared memory mapping until end of session.
 *
 * By default, mappings are owned by the current resource owner, which
 * typically means they stick around for the duration of the current query
 * only.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsm_pin_mapping(seg: *mut pg_sys::dsm_segment) {
    let seg: *mut dsm_segment = seg as *mut dsm_segment;

    if !(*seg).resowner.is_null() {
        ResourceOwnerForgetDSM((*seg).resowner, seg);
        (*seg).resowner = null_mut();
    }
}

/*
 * Arrange to remove a dynamic shared memory mapping at cleanup time.
 *
 * dsm_pin_mapping() can be used to preserve a mapping for the entire
 * lifetime of a process; this function reverses that decision, making
 * the segment owned by the current resource owner.  This may be useful
 * just before performing some operation that will invalidate the segment
 * for future use by this backend.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsm_unpin_mapping(seg: *mut pg_sys::dsm_segment) {
    let seg: *mut dsm_segment = seg as *mut dsm_segment;

    Assert!((*seg).resowner.is_null());
    ResourceOwnerEnlarge(CurrentResourceOwner);
    (*seg).resowner = CurrentResourceOwner;
    ResourceOwnerRememberDSM((*seg).resowner, seg);
}

/*
 * Keep a dynamic shared memory segment until postmaster shutdown, or until
 * dsm_unpin_segment is called.
 *
 * This function should not be called more than once per segment, unless the
 * segment is explicitly unpinned with dsm_unpin_segment in between calls.
 *
 * Note that this function does not arrange for the current process to
 * keep the segment mapped indefinitely; if that behavior is desired,
 * dsm_pin_mapping() should be used from each process that needs to
 * retain the mapping.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsm_pin_segment(seg: *mut pg_sys::dsm_segment) {
    pg_func!(dsm_pin_segment);
    let seg: *mut dsm_segment = seg as *mut dsm_segment;
    let mut handle: *mut c_void = null_mut();

    /*
     * Bump reference count for this segment in shared memory. This will
     * ensure that even if there is no session which is attached to this
     * segment, it will remain until postmaster shutdown or an explicit call
     * to unpin.
     */
    LWLockAcquire(DynamicSharedMemoryControlLock(), LW_EXCLUSIVE);
    if (*control_item(dsm_control, (*seg).control_slot)).pinned {
        elog!(ERROR, "cannot pin a segment that is already pinned");
    }
    if !is_main_region_dsm_handle((*seg).handle) {
        dsm_impl_pin_segment((*seg).handle, (*seg).impl_private, &raw mut handle);
    }
    (*control_item(dsm_control, (*seg).control_slot)).pinned = true;
    (*control_item(dsm_control, (*seg).control_slot)).refcnt =
        (*control_item(dsm_control, (*seg).control_slot))
            .refcnt
            .wrapping_add(1);
    (*control_item(dsm_control, (*seg).control_slot)).impl_private_pm_handle = handle;
    LWLockRelease(DynamicSharedMemoryControlLock());
}

/*
 * Unpin a dynamic shared memory segment that was previously pinned with
 * dsm_pin_segment.  This function should not be called unless dsm_pin_segment
 * was previously called for this segment.
 *
 * The argument is a dsm_handle rather than a dsm_segment in case you want
 * to unpin a segment to which you haven't attached.  This turns out to be
 * useful if, for example, a reference to one shared memory segment is stored
 * within another shared memory segment.  You might want to unpin the
 * referenced segment before destroying the referencing segment.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsm_unpin_segment(handle: dsm_handle) {
    pg_func!(dsm_unpin_segment);
    let mut control_slot: uint32 = INVALID_CONTROL_SLOT;
    let mut destroy: bool = false;
    let mut i: uint32;

    /* Find the control slot for the given handle. */
    LWLockAcquire(DynamicSharedMemoryControlLock(), LW_EXCLUSIVE);
    i = 0;
    while i < (*dsm_control).nitems {
        /* Skip unused slots and segments that are concurrently going away. */
        if (*control_item(dsm_control, i)).refcnt <= 1 {
            i += 1;
            continue;
        }

        /* If we've found our handle, we can stop searching. */
        if (*control_item(dsm_control, i)).handle == handle {
            control_slot = i;
            break;
        }
        i += 1;
    }

    /*
     * We should definitely have found the slot, and it should not already be
     * in the process of going away, because this function should only be
     * called on a segment which is pinned.
     */
    if control_slot == INVALID_CONTROL_SLOT {
        elog!(ERROR, "cannot unpin unknown segment handle");
    }
    if !(*control_item(dsm_control, control_slot)).pinned {
        elog!(ERROR, "cannot unpin a segment that is not pinned");
    }
    Assert!((*control_item(dsm_control, control_slot)).refcnt > 1);

    /*
     * Allow implementation-specific code to run.  We have to do this before
     * releasing the lock, because impl_private_pm_handle may get modified by
     * dsm_impl_unpin_segment.
     */
    if !is_main_region_dsm_handle(handle) {
        dsm_impl_unpin_segment(
            handle,
            &raw mut (*control_item(dsm_control, control_slot)).impl_private_pm_handle,
        );
    }

    /* Note that 1 means no references (0 means unused slot). */
    (*control_item(dsm_control, control_slot)).refcnt = (*control_item(dsm_control, control_slot))
        .refcnt
        .wrapping_sub(1);
    if (*control_item(dsm_control, control_slot)).refcnt == 1 {
        destroy = true;
    }
    (*control_item(dsm_control, control_slot)).pinned = false;

    /* Now we can release the lock. */
    LWLockRelease(DynamicSharedMemoryControlLock());

    /* Clean up resources if that was the last reference. */
    if destroy {
        let mut junk_impl_private: *mut c_void = null_mut();
        let mut junk_mapped_address: *mut c_void = null_mut();
        let mut junk_mapped_size: Size = 0;

        /*
         * For an explanation of how error handling works in this case, see
         * comments in dsm_detach.  Note that if we reach this point, the
         * current process certainly does not have the segment mapped, because
         * if it did, the reference count would have still been greater than 1
         * even after releasing the reference count held by the pin.  The fact
         * that there can't be a dsm_segment for this handle makes it OK to
         * pass the mapped size, mapped address, and private data as NULL
         * here.
         */
        if is_main_region_dsm_handle(handle)
            || dsm_impl_op(
                DSM_OP_DESTROY,
                handle,
                0,
                &raw mut junk_impl_private,
                &raw mut junk_mapped_address,
                &raw mut junk_mapped_size,
                WARNING,
            )
        {
            LWLockAcquire(DynamicSharedMemoryControlLock(), LW_EXCLUSIVE);
            if is_main_region_dsm_handle(handle) {
                FreePageManagerPut(
                    dsm_main_space_begin as *mut FreePageManager,
                    (*control_item(dsm_control, control_slot)).first_page,
                    (*control_item(dsm_control, control_slot)).npages,
                );
            }
            Assert!((*control_item(dsm_control, control_slot)).handle == handle);
            Assert!((*control_item(dsm_control, control_slot)).refcnt == 1);
            (*control_item(dsm_control, control_slot)).refcnt = 0;
            LWLockRelease(DynamicSharedMemoryControlLock());
        }
    }
}

/*
 * Find an existing mapping for a shared memory segment, if there is one.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsm_find_mapping(handle: dsm_handle) -> *mut pg_sys::dsm_segment {
    let mut iter: dlist_iter = dlist_iter {
        cur: null_mut(),
        end: null_mut(),
    };
    let mut seg: *mut dsm_segment;

    dlist_foreach!(iter, &raw mut dsm_segment_list, {
        seg = dlist_container!(dsm_segment, node, iter.cur);
        if (*seg).handle == handle {
            return seg as *mut pg_sys::dsm_segment;
        }
    });

    null_mut()
}

/*
 * Get the address at which a dynamic shared memory segment is mapped.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsm_segment_address(seg: *mut pg_sys::dsm_segment) -> *mut c_void {
    let seg: *mut dsm_segment = seg as *mut dsm_segment;

    Assert!(!(*seg).mapped_address.is_null());
    (*seg).mapped_address
}

/*
 * Get the size of a mapping.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsm_segment_map_length(seg: *mut pg_sys::dsm_segment) -> Size {
    let seg: *mut dsm_segment = seg as *mut dsm_segment;

    Assert!(!(*seg).mapped_address.is_null());
    (*seg).mapped_size
}

/*
 * Get a handle for a mapping.
 *
 * To establish communication via dynamic shared memory between two backends,
 * one of them should first call dsm_create() to establish a new shared
 * memory mapping.  That process should then call dsm_segment_handle() to
 * obtain a handle for the mapping, and pass that handle to the
 * coordinating backend via some means (e.g. bgw_main_arg, or via the
 * main shared memory segment).  The recipient, once in possession of the
 * handle, should call dsm_attach().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsm_segment_handle(seg: *mut pg_sys::dsm_segment) -> dsm_handle {
    let seg: *mut dsm_segment = seg as *mut dsm_segment;

    (*seg).handle
}

/*
 * Register an on-detach callback for a dynamic shared memory segment.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn on_dsm_detach(
    seg: *mut pg_sys::dsm_segment,
    function: on_dsm_detach_callback,
    arg: Datum,
) {
    let seg: *mut dsm_segment = seg as *mut dsm_segment;
    let cb: *mut dsm_segment_detach_callback;

    cb = MemoryContextAlloc(TopMemoryContext, size_of::<dsm_segment_detach_callback>())
        as *mut dsm_segment_detach_callback;
    (*cb).function = function;
    (*cb).arg = arg;
    slist_push_head(&raw mut (*seg).on_detach, &raw mut (*cb).node);
}

/*
 * Unregister an on-detach callback for a dynamic shared memory segment.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cancel_on_dsm_detach(
    seg: *mut pg_sys::dsm_segment,
    function: on_dsm_detach_callback,
    arg: Datum,
) {
    let seg: *mut dsm_segment = seg as *mut dsm_segment;
    let mut iter: slist_mutable_iter = slist_mutable_iter {
        cur: null_mut(),
        next: null_mut(),
        prev: null_mut(),
    };

    slist_foreach_modify!(iter, &raw mut (*seg).on_detach, {
        let cb: *mut dsm_segment_detach_callback;

        cb = slist_container!(dsm_segment_detach_callback, node, iter.cur);
        /* the C compares the two function pointers, as here */
        #[allow(unpredictable_function_pointer_comparisons)]
        let same_function: bool = (*cb).function == function;
        if same_function && (*cb).arg == arg {
            slist_delete_current(&raw mut iter);
            pfree(cb as *mut c_void);
            break;
        }
    });
}

/*
 * Discard all registered on-detach callbacks without executing them.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn reset_on_dsm_detach() {
    let mut iter: dlist_iter = dlist_iter {
        cur: null_mut(),
        end: null_mut(),
    };

    dlist_foreach!(iter, &raw mut dsm_segment_list, {
        let seg: *mut dsm_segment = dlist_container!(dsm_segment, node, iter.cur);

        /* Throw away explicit on-detach actions one by one. */
        while !slist_is_empty(&raw const (*seg).on_detach) {
            let node: *mut slist_node;
            let cb: *mut dsm_segment_detach_callback;

            node = slist_pop_head_node(&raw mut (*seg).on_detach);
            cb = slist_container!(dsm_segment_detach_callback, node, node);
            pfree(cb as *mut c_void);
        }

        /*
         * Decrementing the reference count is a sort of implicit on-detach
         * action; make sure we don't do that, either.
         */
        (*seg).control_slot = INVALID_CONTROL_SLOT;
    });
}

/*
 * Create a segment descriptor.
 */
unsafe fn dsm_create_descriptor() -> *mut dsm_segment {
    let seg: *mut dsm_segment;

    if !CurrentResourceOwner.is_null() {
        ResourceOwnerEnlarge(CurrentResourceOwner);
    }

    seg = MemoryContextAlloc(TopMemoryContext, size_of::<dsm_segment>()) as *mut dsm_segment;
    dlist_push_head(&raw mut dsm_segment_list, &raw mut (*seg).node);

    /* seg->handle must be initialized by the caller */
    (*seg).control_slot = INVALID_CONTROL_SLOT;
    (*seg).impl_private = null_mut();
    (*seg).mapped_address = null_mut();
    (*seg).mapped_size = 0;

    (*seg).resowner = CurrentResourceOwner;
    if !CurrentResourceOwner.is_null() {
        ResourceOwnerRememberDSM(CurrentResourceOwner, seg);
    }

    slist_init(&raw mut (*seg).on_detach);

    seg
}

/*
 * Sanity check a control segment.
 *
 * The goal here isn't to detect everything that could possibly be wrong with
 * the control segment; there's not enough information for that.  Rather, the
 * goal is to make sure that someone can iterate over the items in the segment
 * without overrunning the end of the mapping and crashing.  We also check
 * the magic number since, if that's messed up, this may not even be one of
 * our segments at all.
 */
unsafe fn dsm_control_segment_sane(control: *mut dsm_control_header, mapped_size: Size) -> bool {
    if mapped_size < offset_of!(dsm_control_header, item) {
        return false; /* Mapped size too short to read header. */
    }
    if (*control).magic != PG_DYNSHMEM_CONTROL_MAGIC {
        return false; /* Magic number doesn't match. */
    }
    if dsm_control_bytes_needed((*control).maxitems) > mapped_size as uint64 {
        return false; /* Max item count won't fit in map. */
    }
    if (*control).nitems > (*control).maxitems {
        return false; /* Overfull. */
    }
    true
}

/*
 * Compute the number of control-segment bytes needed to store a given
 * number of items.
 */
fn dsm_control_bytes_needed(nitems: uint32) -> uint64 {
    /* at most 16 + 40 * 0xFFFFFFFF: no overflow */
    offset_of!(dsm_control_header, item) as uint64
        + size_of::<dsm_control_item>() as uint64 * nitems as uint64
}

#[inline]
unsafe fn make_main_region_dsm_handle(slot: c_int) -> dsm_handle {
    let mut handle: dsm_handle;

    /*
     * We need to create a handle that doesn't collide with any existing extra
     * segment created by dsm_impl_op(), so we'll make it odd.  It also
     * mustn't collide with any other main area pseudo-segment, so we'll
     * include the slot number in some of the bits.  We also want to make an
     * effort to avoid newly created and recently destroyed handles from being
     * confused, so we'll make the rest of the bits random.
     */
    handle = 1;
    handle |= (slot << 1) as dsm_handle;
    handle |= pg_prng_uint32(&raw mut pg_global_prng_state)
        << (pg_leftmost_one_pos32((*dsm_control).maxitems) + 1);
    handle
}

#[inline]
fn is_main_region_dsm_handle(handle: dsm_handle) -> bool {
    (handle & 1) != 0
}

/* ResourceOwner callbacks */

unsafe extern "C" fn ResOwnerReleaseDSM(res: Datum) {
    let seg: *mut dsm_segment = DatumGetPointer(res) as *mut dsm_segment;

    (*seg).resowner = null_mut();
    dsm_detach(seg as *mut pg_sys::dsm_segment);
}
unsafe extern "C" fn ResOwnerPrintDSM(res: Datum) -> *mut c_char {
    let seg: *mut dsm_segment = DatumGetPointer(res) as *mut dsm_segment;

    psprintf!(
        "dynamic shared memory segment %u",
        dsm_segment_handle(seg as *mut pg_sys::dsm_segment)
    )
}
