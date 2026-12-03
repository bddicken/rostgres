/*-------------------------------------------------------------------------
 *
 * dsm_impl.c
 *	  manage dynamic shared memory segments
 *
 * This file provides low-level APIs for creating and destroying shared
 * memory segments using several different possible techniques.  We refer
 * to these segments as dynamic because they can be created, altered, and
 * destroyed at any point during the server life cycle.  This is unlike
 * the main shared memory segment, of which there is always exactly one
 * and which is always mapped at a fixed address in every PostgreSQL
 * background process.
 *
 * Because not all systems provide the same primitives in this area, nor
 * do all primitives behave the same way on all systems, we provide
 * several implementations of this facility.  Many systems implement
 * POSIX shared memory (shm_open etc.), which is well-suited to our needs
 * in this area, with the exception that shared memory identifiers live
 * in a flat system-wide namespace, raising the uncomfortable prospect of
 * name collisions with other processes (including other copies of
 * PostgreSQL) running on the same system.  Some systems only support
 * the older System V shared memory interface (shmget etc.) which is
 * also usable; however, the default allocation limits are often quite
 * small, and the namespace is even more restricted.
 *
 * We also provide an mmap-based shared memory implementation.  This may
 * be useful on systems that provide shared memory via a special-purpose
 * filesystem; by opting for this implementation, the user can even
 * control precisely where their shared memory segments are placed.  It
 * can also be used as a fallback for systems where shm_open and shmget
 * are not available or can't be used for some reason.  Of course,
 * mapping a file residing on an actual spinning disk is a fairly poor
 * approximation for shared memory because writeback may hurt performance
 * substantially, but there should be few systems where we must make do
 * with such poor tools.
 *
 * As ever, Windows requires its own implementation.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/storage/ipc/dsm_impl.c
 *
 * Ported from dsm_impl.c.
 *
 * The #ifdefs on USE_DSM_POSIX, USE_DSM_SYSV, USE_DSM_WINDOWS and
 * USE_DSM_MMAP (storage/dsm_impl.h, from WIN32 and port.h's
 * HAVE_SHM_OPEN) are cfgs of the same names, which src/pg_sys/manual_cfgs.h
 * derives by including that header; HAVE_POSIX_FALLOCATE is pg_config.h's
 * and __linux__ the compiler's (both passed on by
 * src/pg_sys/config_cfgs.rs); _WIN64 is #[cfg(target_pointer_width =
 * "64")] inside the Windows code.  pg_sys has no declarations of the
 * Windows API, so a Windows build fails to compile in the
 * #[cfg(USE_DSM_WINDOWS)] code until they are added.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
#[cfg(any(USE_DSM_POSIX, USE_DSM_SYSV, USE_DSM_MMAP))]
use core::mem::MaybeUninit;
#[cfg(any(USE_DSM_POSIX, USE_DSM_SYSV, USE_DSM_MMAP))]
use core::ptr::null_mut;

#[cfg(any(USE_DSM_POSIX, USE_DSM_SYSV, USE_DSM_MMAP))]
use pg_sys::libc::EEXIST;
#[cfg(any(USE_DSM_POSIX, USE_DSM_MMAP))]
use pg_sys::libc::MAP_FAILED;
use pg_sys::libc::errno;
#[cfg(USE_DSM_SYSV)]
use pg_sys::libc::shmid_ds;
use pg_sys::*;

pg_check_decl!(dsm_impl_op(_, _, _, _, _, _, _));
pg_check_decl!(dsm_impl_pin_segment(_, _, _));
pg_check_decl!(dsm_impl_unpin_segment(_, _));

/*
 * static bool dsm_impl_posix(dsm_op op, dsm_handle handle, Size request_size,
 *                            void **impl_private, void **mapped_address,
 *                            Size *mapped_size, int elevel);
 * static int  dsm_impl_posix_resize(int fd, off_t size);
 * static bool dsm_impl_sysv(...);
 * static bool dsm_impl_windows(...);
 * static bool dsm_impl_mmap(...);
 * static int  errcode_for_dynamic_shared_memory(void);
 */

/*
 * const struct config_enum_entry dynamic_shared_memory_options[]: a Rust
 * static must be Sync, which config_enum_entry (it holds a raw pointer) is
 * not; every name points to a string literal and nothing writes through it.
 */
#[repr(transparent)]
pub struct ConfigEnumEntries<const N: usize>([config_enum_entry; N]);

unsafe impl<const N: usize> Sync for ConfigEnumEntries<N> {}

/* The number of entries the #ifdefs below give, the terminator included. */
const DYNAMIC_SHARED_MEMORY_OPTIONS_LEN: usize = cfg!(USE_DSM_POSIX) as usize
    + cfg!(USE_DSM_SYSV) as usize
    + cfg!(USE_DSM_WINDOWS) as usize
    + cfg!(USE_DSM_MMAP) as usize
    + 1;

/*
 * The C's initializer, with its #ifdefs: each entry under its cfg, in the
 * C's order, then {NULL, 0, false}.  Evaluated at compile time.
 */
const fn dynamic_shared_memory_options_init()
-> [config_enum_entry; DYNAMIC_SHARED_MEMORY_OPTIONS_LEN] {
    let mut options = [config_enum_entry {
        name: core::ptr::null(),
        val: 0,
        hidden: false,
    }; DYNAMIC_SHARED_MEMORY_OPTIONS_LEN];
    #[allow(unused_mut)]
    let mut n: usize = 0;

    #[cfg(USE_DSM_POSIX)]
    {
        options[n] = config_enum_entry {
            name: c"posix".as_ptr(),
            val: DSM_IMPL_POSIX,
            hidden: false,
        };
        n += 1;
    }
    #[cfg(USE_DSM_SYSV)]
    {
        options[n] = config_enum_entry {
            name: c"sysv".as_ptr(),
            val: DSM_IMPL_SYSV,
            hidden: false,
        };
        n += 1;
    }
    #[cfg(USE_DSM_WINDOWS)]
    {
        options[n] = config_enum_entry {
            name: c"windows".as_ptr(),
            val: DSM_IMPL_WINDOWS,
            hidden: false,
        };
        n += 1;
    }
    #[cfg(USE_DSM_MMAP)]
    {
        options[n] = config_enum_entry {
            name: c"mmap".as_ptr(),
            val: DSM_IMPL_MMAP,
            hidden: false,
        };
        n += 1;
    }
    /* {NULL, 0, false} */
    assert!(n + 1 == DYNAMIC_SHARED_MEMORY_OPTIONS_LEN);
    options
}

#[unsafe(no_mangle)]
pub static dynamic_shared_memory_options: ConfigEnumEntries<DYNAMIC_SHARED_MEMORY_OPTIONS_LEN> =
    ConfigEnumEntries(dynamic_shared_memory_options_init());

/*
 * utils/guc.h declares `extern const struct config_enum_entry
 * dynamic_shared_memory_options[];`.  The element type of the export must be
 * the one bindgen gives that declaration.
 */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: *const [config_enum_entry; 0] = &raw const pg_sys::dynamic_shared_memory_options;
        let _: *const [config_enum_entry; DYNAMIC_SHARED_MEMORY_OPTIONS_LEN] =
            &raw const dynamic_shared_memory_options.0;
    }
};

/* Implementation selector. */
#[unsafe(no_mangle)]
pub static mut dynamic_shared_memory_type: c_int = DEFAULT_DYNAMIC_SHARED_MEMORY_TYPE;

/* Amount of space reserved for DSM segments in the main area. */
#[unsafe(no_mangle)]
pub static mut min_dynamic_shared_memory: c_int = 0;

/* the variables have the types storage/dsm_impl.h declares for them */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::dynamic_shared_memory_type,
            &raw mut dynamic_shared_memory_type,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::min_dynamic_shared_memory,
            &raw mut min_dynamic_shared_memory,
        ];
    }
};

/* Size of buffer to be used for zero-filling. */
#[cfg(USE_DSM_MMAP)]
const ZBUFFER_SIZE: c_int = 8192;

#[cfg(USE_DSM_WINDOWS)]
const SEGMENT_NAME_PREFIX: &CStr = c"Global/PostgreSQL";

/* PG_DYNSHMEM_DIR "/" PG_DYNSHMEM_MMAP_FILE_PREFIX "%u", written out below */
#[cfg(USE_DSM_MMAP)]
const _: () = assert!(matches!(PG_DYNSHMEM_DIR.to_bytes(), b"pg_dynshmem"));
#[cfg(USE_DSM_MMAP)]
const _: () = assert!(matches!(PG_DYNSHMEM_MMAP_FILE_PREFIX.to_bytes(), b"mmap."));

/*
 * PG_FILE_MODE_OWNER as shm_open() takes it: the macOS SDK declares
 * shm_open(const char *, int, ...), so the C passes the int as it is; glibc
 * and FreeBSD declare a mode_t parameter, to which the C converts it.
 */
#[cfg(all(USE_DSM_POSIX, target_vendor = "apple"))]
const SHM_OPEN_MODE: c_int = PG_FILE_MODE_OWNER;
#[cfg(all(USE_DSM_POSIX, not(target_vendor = "apple")))]
const SHM_OPEN_MODE: mode_t = PG_FILE_MODE_OWNER as mode_t;

/*------
 * Perform a low-level shared memory operation in a platform-specific way,
 * as dictated by the selected implementation.  Each implementation is
 * required to implement the following primitives.
 *
 * DSM_OP_CREATE.  Create a segment whose size is the request_size and
 * map it.
 *
 * DSM_OP_ATTACH.  Map the segment, whose size must be the request_size.
 *
 * DSM_OP_DETACH.  Unmap the segment.
 *
 * DSM_OP_DESTROY.  Unmap the segment, if it is mapped.  Destroy the
 * segment.
 *
 * Arguments:
 *	 op: The operation to be performed.
 *	 handle: The handle of an existing object, or for DSM_OP_CREATE, the
 *	   identifier for the new handle the caller wants created.
 *	 request_size: For DSM_OP_CREATE, the requested size.  Otherwise, 0.
 *	 impl_private: Private, implementation-specific data.  Will be a pointer
 *	   to NULL for the first operation on a shared memory segment within this
 *	   backend; thereafter, it will point to the value to which it was set
 *	   on the previous call.
 *	 mapped_address: Pointer to start of current mapping; pointer to NULL
 *	   if none.  Updated with new mapping address.
 *	 mapped_size: Pointer to size of current mapping; pointer to 0 if none.
 *	   Updated with new mapped size.
 *	 elevel: Level at which to log errors.
 *
 * Return value: true on success, false on failure.  When false is returned,
 * a message should first be logged at the specified elevel, except in the
 * case where DSM_OP_CREATE experiences a name collision, which should
 * silently return false.
 *-----
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsm_impl_op(
    op: dsm_op,
    handle: dsm_handle,
    request_size: Size,
    impl_private: *mut *mut c_void,
    mapped_address: *mut *mut c_void,
    mapped_size: *mut Size,
    elevel: c_int,
) -> bool {
    pg_func!(dsm_impl_op);

    Assert!(op == DSM_OP_CREATE || request_size == 0);
    Assert!(
        (op != DSM_OP_CREATE && op != DSM_OP_ATTACH)
            || ((*mapped_address).is_null() && *mapped_size == 0)
    );

    match dynamic_shared_memory_type {
        #[cfg(USE_DSM_POSIX)]
        DSM_IMPL_POSIX => dsm_impl_posix(
            op,
            handle,
            request_size,
            impl_private,
            mapped_address,
            mapped_size,
            elevel,
        ),
        #[cfg(USE_DSM_SYSV)]
        DSM_IMPL_SYSV => dsm_impl_sysv(
            op,
            handle,
            request_size,
            impl_private,
            mapped_address,
            mapped_size,
            elevel,
        ),
        #[cfg(USE_DSM_WINDOWS)]
        DSM_IMPL_WINDOWS => dsm_impl_windows(
            op,
            handle,
            request_size,
            impl_private,
            mapped_address,
            mapped_size,
            elevel,
        ),
        #[cfg(USE_DSM_MMAP)]
        DSM_IMPL_MMAP => dsm_impl_mmap(
            op,
            handle,
            request_size,
            impl_private,
            mapped_address,
            mapped_size,
            elevel,
        ),
        _ => {
            elog!(
                ERROR,
                "unexpected dynamic shared memory type: %d",
                dynamic_shared_memory_type
            );
            /* return false; (unreachable after ERROR) */
        }
    }
}

/*
 * Operating system primitives to support POSIX shared memory.
 *
 * POSIX shared memory segments are created and attached using shm_open()
 * and shm_unlink(); other operations, such as sizing or mapping the
 * segment, are performed as if the shared memory segments were files.
 *
 * Indeed, on some platforms, they may be implemented that way.  While
 * POSIX shared memory segments seem intended to exist in a flat namespace,
 * some operating systems may implement them as files, even going so far
 * to treat a request for /xyz as a request to create a file by that name
 * in the root directory.  Users of such broken platforms should select
 * a different shared memory implementation.
 */
#[cfg(USE_DSM_POSIX)]
#[allow(unused_variables)] /* impl_private, as in the C */
unsafe fn dsm_impl_posix(
    op: dsm_op,
    handle: dsm_handle,
    mut request_size: Size,
    impl_private: *mut *mut c_void,
    mapped_address: *mut *mut c_void,
    mapped_size: *mut Size,
    elevel: c_int,
) -> bool {
    pg_func!(dsm_impl_posix);
    let mut name: [c_char; 64] = [0; 64];
    let flags: c_int;
    let fd: c_int;
    let address: *mut c_char;

    snprintf!(name.as_mut_ptr(), 64, "/PostgreSQL.%u", handle);

    /* Handle teardown cases. */
    if op == DSM_OP_DETACH || op == DSM_OP_DESTROY {
        if !(*mapped_address).is_null() && munmap(*mapped_address, *mapped_size) != 0 {
            ereport!(
                elevel,
                errcode_for_dynamic_shared_memory(),
                errmsg!(
                    "could not unmap shared memory segment \"%s\": %m",
                    name.as_ptr()
                )
            );
            return false;
        }
        *mapped_address = null_mut();
        *mapped_size = 0;
        if op == DSM_OP_DESTROY && shm_unlink(name.as_ptr()) != 0 {
            ereport!(
                elevel,
                errcode_for_dynamic_shared_memory(),
                errmsg!(
                    "could not remove shared memory segment \"%s\": %m",
                    name.as_ptr()
                )
            );
            return false;
        }
        return true;
    }

    /*
     * Create new segment or open an existing one for attach.
     *
     * Even though we will close the FD before returning, it seems desirable
     * to use Reserve/ReleaseExternalFD, to reduce the probability of EMFILE
     * failure.  The fact that we won't hold the FD open long justifies using
     * ReserveExternalFD rather than AcquireExternalFD, though.
     */
    ReserveExternalFD();

    flags = O_RDWR
        | (if op == DSM_OP_CREATE {
            O_CREAT | O_EXCL
        } else {
            0
        });
    fd = shm_open(name.as_ptr(), flags, SHM_OPEN_MODE);
    if fd == -1 {
        ReleaseExternalFD();
        if op == DSM_OP_ATTACH || *errno() != EEXIST {
            ereport!(
                elevel,
                errcode_for_dynamic_shared_memory(),
                errmsg!(
                    "could not open shared memory segment \"%s\": %m",
                    name.as_ptr()
                )
            );
        }
        return false;
    }

    /*
     * If we're attaching the segment, determine the current size; if we are
     * creating the segment, set the size to the requested value.
     */
    if op == DSM_OP_ATTACH {
        let mut st: MaybeUninit<stat> = MaybeUninit::uninit();

        if fstat(fd, st.as_mut_ptr()) != 0 {
            let save_errno: c_int;

            /* Back out what's already been done. */
            save_errno = *errno();
            close(fd);
            ReleaseExternalFD();
            *errno() = save_errno;

            ereport!(
                elevel,
                errcode_for_dynamic_shared_memory(),
                errmsg!(
                    "could not stat shared memory segment \"%s\": %m",
                    name.as_ptr()
                )
            );
            return false;
        }
        request_size = (*st.as_ptr()).st_size as Size;
    } else if dsm_impl_posix_resize(fd, request_size as off_t) != 0 {
        let save_errno: c_int;

        /* Back out what's already been done. */
        save_errno = *errno();
        close(fd);
        ReleaseExternalFD();
        shm_unlink(name.as_ptr());
        *errno() = save_errno;

        ereport!(
            elevel,
            errcode_for_dynamic_shared_memory(),
            errmsg!(
                "could not resize shared memory segment \"%s\" to %zu bytes: %m",
                name.as_ptr(),
                request_size
            )
        );
        return false;
    }

    /* Map it. */
    address = mmap(
        null_mut(),
        request_size,
        PROT_READ | PROT_WRITE,
        MAP_SHARED | MAP_HASSEMAPHORE | MAP_NOSYNC,
        fd,
        0,
    ) as *mut c_char;
    if address as *mut c_void == MAP_FAILED {
        let save_errno: c_int;

        /* Back out what's already been done. */
        save_errno = *errno();
        close(fd);
        ReleaseExternalFD();
        if op == DSM_OP_CREATE {
            shm_unlink(name.as_ptr());
        }
        *errno() = save_errno;

        ereport!(
            elevel,
            errcode_for_dynamic_shared_memory(),
            errmsg!(
                "could not map shared memory segment \"%s\": %m",
                name.as_ptr()
            )
        );
        return false;
    }
    *mapped_address = address as *mut c_void;
    *mapped_size = request_size;
    close(fd);
    ReleaseExternalFD();

    true
}

/*
 * Set the size of a virtual memory region associated with a file descriptor.
 * If necessary, also ensure that virtual memory is actually allocated by the
 * operating system, to avoid nasty surprises later.
 *
 * Returns non-zero if either truncation or allocation fails, and sets errno.
 */
#[cfg(USE_DSM_POSIX)]
unsafe fn dsm_impl_posix_resize(fd: c_int, size: off_t) -> c_int {
    let mut rc: c_int;
    let save_errno: c_int;
    let mut save_sigmask: MaybeUninit<sigset_t> = MaybeUninit::uninit();

    /*
     * Block all blockable signals, except SIGQUIT.  posix_fallocate() can run
     * for quite a long time, and is an all-or-nothing operation.  If we
     * allowed SIGUSR1 to interrupt us repeatedly (for example, due to
     * recovery conflicts), the retry loop might never succeed.
     */
    if IsUnderPostmaster {
        sigprocmask(SIG_SETMASK, &raw const BlockSig, save_sigmask.as_mut_ptr());
    }

    pgstat_report_wait_start(WAIT_EVENT_DSM_ALLOCATE);
    #[cfg(all(HAVE_POSIX_FALLOCATE, __linux__))]
    {
        /*
         * On Linux, a shm_open fd is backed by a tmpfs file.  If we were to use
         * ftruncate, the file would contain a hole.  Accessing memory backed by a
         * hole causes tmpfs to allocate pages, which fails with SIGBUS if there
         * is no more tmpfs space available.  So we ask tmpfs to allocate pages
         * here, so we can fail gracefully with ENOSPC now rather than risking
         * SIGBUS later.
         *
         * We still use a traditional EINTR retry loop to handle SIGCONT.
         * posix_fallocate() doesn't restart automatically, and we don't want this
         * to fail if you attach a debugger.
         */
        loop {
            rc = posix_fallocate(fd, 0, size);
            if rc != EINTR {
                break;
            }
        }

        /*
         * The caller expects errno to be set, but posix_fallocate() doesn't set
         * it.  Instead it returns error numbers directly.  So set errno, even
         * though we'll also return rc to indicate success or failure.
         */
        *errno() = rc;
    }
    #[cfg(not(all(HAVE_POSIX_FALLOCATE, __linux__)))]
    {
        /* Extend the file to the requested size. */
        loop {
            rc = ftruncate(fd, size);
            if !(rc < 0 && *errno() == EINTR) {
                break;
            }
        }
    }
    pgstat_report_wait_end();

    if IsUnderPostmaster {
        save_errno = *errno();
        sigprocmask(SIG_SETMASK, save_sigmask.as_ptr(), null_mut());
        *errno() = save_errno;
    }

    rc
}

/*
 * Operating system primitives to support System V shared memory.
 *
 * System V shared memory segments are manipulated using shmget(), shmat(),
 * shmdt(), and shmctl().  As the default allocation limits for System V
 * shared memory are usually quite low, the POSIX facilities may be
 * preferable; but those are not supported everywhere.
 */
#[cfg(USE_DSM_SYSV)]
unsafe fn dsm_impl_sysv(
    op: dsm_op,
    handle: dsm_handle,
    mut request_size: Size,
    impl_private: *mut *mut c_void,
    mapped_address: *mut *mut c_void,
    mapped_size: *mut Size,
    elevel: c_int,
) -> bool {
    pg_func!(dsm_impl_sysv);
    let mut key: key_t;
    let ident: c_int;
    let address: *mut c_char;
    let mut name: [c_char; 64] = [0; 64];
    let ident_cache: *mut c_int;

    /*
     * POSIX shared memory and mmap-based shared memory identify segments with
     * names.  To avoid needless error message variation, we use the handle as
     * the name.
     */
    snprintf!(name.as_mut_ptr(), 64, "%u", handle);

    /*
     * The System V shared memory namespace is very restricted; names are of
     * type key_t, which is expected to be some sort of integer data type, but
     * not necessarily the same one as dsm_handle.  Since we use dsm_handle to
     * identify shared memory segments across processes, this might seem like
     * a problem, but it's really not.  If dsm_handle is bigger than key_t,
     * the cast below might truncate away some bits from the handle the
     * user-provided, but it'll truncate exactly the same bits away in exactly
     * the same fashion every time we use that handle, which is all that
     * really matters.  Conversely, if dsm_handle is smaller than key_t, we
     * won't use the full range of available key space, but that's no big deal
     * either.
     *
     * We do make sure that the key isn't negative, because that might not be
     * portable.
     */
    key = handle as key_t;
    if key < 1 {
        /* avoid compiler warning if type is unsigned */
        key = key.wrapping_neg();
    }

    /*
     * There's one special key, IPC_PRIVATE, which can't be used.  If we end
     * up with that value by chance during a create operation, just pretend it
     * already exists, so that caller will retry.  If we run into it anywhere
     * else, the caller has passed a handle that doesn't correspond to
     * anything we ever created, which should not happen.
     */
    if key == IPC_PRIVATE as key_t {
        if op != DSM_OP_CREATE {
            elog!(DEBUG4, "System V shared memory key may not be IPC_PRIVATE");
        }
        *errno() = EEXIST;
        return false;
    }

    /*
     * Before we can do anything with a shared memory segment, we have to map
     * the shared memory key to a shared memory identifier using shmget(). To
     * avoid repeated lookups, we store the key using impl_private.
     */
    if !(*impl_private).is_null() {
        ident_cache = *impl_private as *mut c_int;
        ident = *ident_cache;
    } else {
        let mut flags: c_int = IPCProtection;
        let mut segsize: usize;

        /*
         * Allocate the memory BEFORE acquiring the resource, so that we don't
         * leak the resource if memory allocation fails.
         */
        ident_cache = MemoryContextAlloc(TopMemoryContext, size_of::<c_int>()) as *mut c_int;

        /*
         * When using shmget to find an existing segment, we must pass the
         * size as 0.  Passing a non-zero size which is greater than the
         * actual size will result in EINVAL.
         */
        segsize = 0;

        if op == DSM_OP_CREATE {
            flags |= IPC_CREAT | IPC_EXCL;
            segsize = request_size;
        }

        ident = shmget(key, segsize, flags);
        if ident == -1 {
            if op == DSM_OP_ATTACH || *errno() != EEXIST {
                let save_errno: c_int = *errno();

                pfree(ident_cache as *mut c_void);
                *errno() = save_errno;
                ereport!(
                    elevel,
                    errcode_for_dynamic_shared_memory(),
                    errmsg!("could not get shared memory segment: %m")
                );
            }
            return false;
        }

        *ident_cache = ident;
        *impl_private = ident_cache as *mut c_void;
    }

    /* Handle teardown cases. */
    if op == DSM_OP_DETACH || op == DSM_OP_DESTROY {
        pfree(ident_cache as *mut c_void);
        *impl_private = null_mut();
        if !(*mapped_address).is_null() && shmdt(*mapped_address) != 0 {
            ereport!(
                elevel,
                errcode_for_dynamic_shared_memory(),
                errmsg!(
                    "could not unmap shared memory segment \"%s\": %m",
                    name.as_ptr()
                )
            );
            return false;
        }
        *mapped_address = null_mut();
        *mapped_size = 0;
        if op == DSM_OP_DESTROY && shmctl(ident, IPC_RMID, null_mut()) < 0 {
            ereport!(
                elevel,
                errcode_for_dynamic_shared_memory(),
                errmsg!(
                    "could not remove shared memory segment \"%s\": %m",
                    name.as_ptr()
                )
            );
            return false;
        }
        return true;
    }

    /* If we're attaching it, we must use IPC_STAT to determine the size. */
    if op == DSM_OP_ATTACH {
        let mut shm: MaybeUninit<shmid_ds> = MaybeUninit::uninit();

        if shmctl(ident, IPC_STAT, shm.as_mut_ptr()) != 0 {
            ereport!(
                elevel,
                errcode_for_dynamic_shared_memory(),
                errmsg!(
                    "could not stat shared memory segment \"%s\": %m",
                    name.as_ptr()
                )
            );
            return false;
        }
        request_size = (*shm.as_ptr()).shm_segsz;
    }

    /* Map it. */
    address = shmat(ident, null_mut(), PG_SHMAT_FLAGS) as *mut c_char;
    if address as *mut c_void == -1isize as *mut c_void {
        let save_errno: c_int;

        /* Back out what's already been done. */
        save_errno = *errno();
        if op == DSM_OP_CREATE {
            shmctl(ident, IPC_RMID, null_mut());
        }
        *errno() = save_errno;

        ereport!(
            elevel,
            errcode_for_dynamic_shared_memory(),
            errmsg!(
                "could not map shared memory segment \"%s\": %m",
                name.as_ptr()
            )
        );
        return false;
    }
    *mapped_address = address as *mut c_void;
    *mapped_size = request_size;

    true
}

/*
 * Operating system primitives to support Windows shared memory.
 *
 * Windows shared memory implementation is done using file mapping
 * which can be backed by either physical file or system paging file.
 * Current implementation uses system paging file as other effects
 * like performance are not clear for physical file and it is used in similar
 * way for main shared memory in windows.
 *
 * A memory mapping object is a kernel object - they always get deleted when
 * the last reference to them goes away, either explicitly via a CloseHandle or
 * when the process containing the reference exits.
 */
#[cfg(USE_DSM_WINDOWS)]
unsafe fn dsm_impl_windows(
    op: dsm_op,
    handle: dsm_handle,
    request_size: Size,
    impl_private: *mut *mut c_void,
    mapped_address: *mut *mut c_void,
    mapped_size: *mut Size,
    elevel: c_int,
) -> bool {
    pg_func!(dsm_impl_windows);
    let address: *mut c_char;
    let hmap: HANDLE;
    let mut name: [c_char; 64] = [0; 64];
    let mut info: MaybeUninit<MEMORY_BASIC_INFORMATION> = MaybeUninit::uninit();

    /*
     * Storing the shared memory segment in the Global\ namespace, can allow
     * any process running in any session to access that file mapping object
     * provided that the caller has the required access rights. But to avoid
     * issues faced in main shared memory, we are using the naming convention
     * similar to main shared memory. We can change here once issue mentioned
     * in GetSharedMemName is resolved.
     */
    snprintf!(
        name.as_mut_ptr(),
        64,
        "%s.%u",
        SEGMENT_NAME_PREFIX.as_ptr(),
        handle
    );

    /*
     * Handle teardown cases.  Since Windows automatically destroys the object
     * when no references remain, we can treat it the same as detach.
     */
    if op == DSM_OP_DETACH || op == DSM_OP_DESTROY {
        if !(*mapped_address).is_null() && UnmapViewOfFile(*mapped_address) == 0 {
            _dosmaperr(GetLastError());
            ereport!(
                elevel,
                errcode_for_dynamic_shared_memory(),
                errmsg!(
                    "could not unmap shared memory segment \"%s\": %m",
                    name.as_ptr()
                )
            );
            return false;
        }
        if !(*impl_private).is_null() && CloseHandle(*impl_private) == 0 {
            _dosmaperr(GetLastError());
            ereport!(
                elevel,
                errcode_for_dynamic_shared_memory(),
                errmsg!(
                    "could not remove shared memory segment \"%s\": %m",
                    name.as_ptr()
                )
            );
            return false;
        }

        *impl_private = core::ptr::null_mut();
        *mapped_address = core::ptr::null_mut();
        *mapped_size = 0;
        return true;
    }

    /* Create new segment or open an existing one for attach. */
    if op == DSM_OP_CREATE {
        let size_high: DWORD;
        let size_low: DWORD;
        let errcode: DWORD;

        /* Shifts >= the width of the type are undefined. */
        #[cfg(target_pointer_width = "64")]
        {
            size_high = (request_size >> 32) as DWORD;
        }
        #[cfg(not(target_pointer_width = "64"))]
        {
            size_high = 0;
        }
        size_low = request_size as DWORD;

        /* CreateFileMapping might not clear the error code on success */
        SetLastError(0);

        hmap = CreateFileMapping(
            INVALID_HANDLE_VALUE,  /* Use the pagefile */
            core::ptr::null_mut(), /* Default security attrs */
            PAGE_READWRITE,        /* Memory is read/write */
            size_high,             /* Upper 32 bits of size */
            size_low,              /* Lower 32 bits of size */
            name.as_ptr(),
        );

        errcode = GetLastError();
        if errcode == ERROR_ALREADY_EXISTS || errcode == ERROR_ACCESS_DENIED {
            /*
             * On Windows, when the segment already exists, a handle for the
             * existing segment is returned.  We must close it before
             * returning.  However, if the existing segment is created by a
             * service, then it returns ERROR_ACCESS_DENIED. We don't do
             * _dosmaperr here, so errno won't be modified.
             */
            if !hmap.is_null() {
                CloseHandle(hmap);
            }
            return false;
        }

        if hmap.is_null() {
            _dosmaperr(errcode);
            ereport!(
                elevel,
                errcode_for_dynamic_shared_memory(),
                errmsg!(
                    "could not create shared memory segment \"%s\": %m",
                    name.as_ptr()
                )
            );
            return false;
        }
    } else {
        hmap = OpenFileMapping(
            FILE_MAP_WRITE | FILE_MAP_READ,
            FALSE,         /* do not inherit the name */
            name.as_ptr(), /* name of mapping object */
        );
        if hmap.is_null() {
            _dosmaperr(GetLastError());
            ereport!(
                elevel,
                errcode_for_dynamic_shared_memory(),
                errmsg!(
                    "could not open shared memory segment \"%s\": %m",
                    name.as_ptr()
                )
            );
            return false;
        }
    }

    /* Map it. */
    address = MapViewOfFile(hmap, FILE_MAP_WRITE | FILE_MAP_READ, 0, 0, 0) as *mut c_char;
    if address.is_null() {
        let save_errno: c_int;

        _dosmaperr(GetLastError());
        /* Back out what's already been done. */
        save_errno = *errno();
        CloseHandle(hmap);
        *errno() = save_errno;

        ereport!(
            elevel,
            errcode_for_dynamic_shared_memory(),
            errmsg!(
                "could not map shared memory segment \"%s\": %m",
                name.as_ptr()
            )
        );
        return false;
    }

    /*
     * VirtualQuery gives size in page_size units, which is 4K for Windows. We
     * need size only when we are attaching, but it's better to get the size
     * when creating new segment to keep size consistent both for
     * DSM_OP_CREATE and DSM_OP_ATTACH.
     */
    if VirtualQuery(
        address as *const c_void,
        info.as_mut_ptr(),
        size_of::<MEMORY_BASIC_INFORMATION>(),
    ) == 0
    {
        let save_errno: c_int;

        _dosmaperr(GetLastError());
        /* Back out what's already been done. */
        save_errno = *errno();
        UnmapViewOfFile(address as *const c_void);
        CloseHandle(hmap);
        *errno() = save_errno;

        ereport!(
            elevel,
            errcode_for_dynamic_shared_memory(),
            errmsg!(
                "could not stat shared memory segment \"%s\": %m",
                name.as_ptr()
            )
        );
        return false;
    }

    *mapped_address = address as *mut c_void;
    *mapped_size = (*info.as_ptr()).RegionSize;
    *impl_private = hmap;

    true
}

/*
 * Operating system primitives to support mmap-based shared memory.
 *
 * Calling this "shared memory" is somewhat of a misnomer, because what
 * we're really doing is creating a bunch of files and mapping them into
 * our address space.  The operating system may feel obliged to
 * synchronize the contents to disk even if nothing is being paged out,
 * which will not serve us well.  The user can relocate the pg_dynshmem
 * directory to a ramdisk to avoid this problem, if available.
 */
#[cfg(USE_DSM_MMAP)]
#[allow(unused_variables)] /* impl_private, as in the C */
unsafe fn dsm_impl_mmap(
    op: dsm_op,
    handle: dsm_handle,
    mut request_size: Size,
    impl_private: *mut *mut c_void,
    mapped_address: *mut *mut c_void,
    mapped_size: *mut Size,
    elevel: c_int,
) -> bool {
    pg_func!(dsm_impl_mmap);
    let mut name: [c_char; 64] = [0; 64];
    let flags: c_int;
    let fd: c_int;
    let address: *mut c_char;

    /* PG_DYNSHMEM_DIR "/" PG_DYNSHMEM_MMAP_FILE_PREFIX "%u" */
    snprintf!(name.as_mut_ptr(), 64, "pg_dynshmem/mmap.%u", handle);

    /* Handle teardown cases. */
    if op == DSM_OP_DETACH || op == DSM_OP_DESTROY {
        if !(*mapped_address).is_null() && munmap(*mapped_address, *mapped_size) != 0 {
            ereport!(
                elevel,
                errcode_for_dynamic_shared_memory(),
                errmsg!(
                    "could not unmap shared memory segment \"%s\": %m",
                    name.as_ptr()
                )
            );
            return false;
        }
        *mapped_address = null_mut();
        *mapped_size = 0;
        if op == DSM_OP_DESTROY && unlink(name.as_ptr()) != 0 {
            ereport!(
                elevel,
                errcode_for_dynamic_shared_memory(),
                errmsg!(
                    "could not remove shared memory segment \"%s\": %m",
                    name.as_ptr()
                )
            );
            return false;
        }
        return true;
    }

    /* Create new segment or open an existing one for attach. */
    flags = O_RDWR
        | (if op == DSM_OP_CREATE {
            O_CREAT | O_EXCL
        } else {
            0
        });
    fd = OpenTransientFile(name.as_ptr(), flags);
    if fd == -1 {
        if op == DSM_OP_ATTACH || *errno() != EEXIST {
            ereport!(
                elevel,
                errcode_for_dynamic_shared_memory(),
                errmsg!(
                    "could not open shared memory segment \"%s\": %m",
                    name.as_ptr()
                )
            );
        }
        return false;
    }

    /*
     * If we're attaching the segment, determine the current size; if we are
     * creating the segment, set the size to the requested value.
     */
    if op == DSM_OP_ATTACH {
        let mut st: MaybeUninit<stat> = MaybeUninit::uninit();

        if fstat(fd, st.as_mut_ptr()) != 0 {
            let save_errno: c_int;

            /* Back out what's already been done. */
            save_errno = *errno();
            CloseTransientFile(fd);
            *errno() = save_errno;

            ereport!(
                elevel,
                errcode_for_dynamic_shared_memory(),
                errmsg!(
                    "could not stat shared memory segment \"%s\": %m",
                    name.as_ptr()
                )
            );
            return false;
        }
        request_size = (*st.as_ptr()).st_size as Size;
    } else {
        /*
         * Allocate a buffer full of zeros.
         *
         * Note: palloc zbuffer, instead of just using a local char array, to
         * ensure it is reasonably well-aligned; this may save a few cycles
         * transferring data to the kernel.
         */
        let zbuffer: *mut c_char = palloc0(ZBUFFER_SIZE as Size) as *mut c_char;
        let mut remaining: Size = request_size;
        let mut success: bool = true;

        /*
         * Zero-fill the file. We have to do this the hard way to ensure that
         * all the file space has really been allocated, so that we don't
         * later seg fault when accessing the memory mapping.  This is pretty
         * pessimal.
         */
        while success && remaining > 0 {
            let mut goal: Size = remaining;

            if goal > ZBUFFER_SIZE as Size {
                goal = ZBUFFER_SIZE as Size;
            }
            pgstat_report_wait_start(WAIT_EVENT_DSM_FILL_ZERO_WRITE);
            if write(fd, zbuffer as *const c_void, goal) as Size == goal {
                /* goal <= remaining */
                remaining -= goal;
            } else {
                success = false;
            }
            pgstat_report_wait_end();
        }

        if !success {
            let save_errno: c_int;

            /* Back out what's already been done. */
            save_errno = *errno();
            CloseTransientFile(fd);
            unlink(name.as_ptr());
            *errno() = if save_errno != 0 { save_errno } else { ENOSPC };

            ereport!(
                elevel,
                errcode_for_dynamic_shared_memory(),
                errmsg!(
                    "could not resize shared memory segment \"%s\" to %zu bytes: %m",
                    name.as_ptr(),
                    request_size
                )
            );
            return false;
        }
    }

    /* Map it. */
    address = mmap(
        null_mut(),
        request_size,
        PROT_READ | PROT_WRITE,
        MAP_SHARED | MAP_HASSEMAPHORE | MAP_NOSYNC,
        fd,
        0,
    ) as *mut c_char;
    if address as *mut c_void == MAP_FAILED {
        let save_errno: c_int;

        /* Back out what's already been done. */
        save_errno = *errno();
        CloseTransientFile(fd);
        if op == DSM_OP_CREATE {
            unlink(name.as_ptr());
        }
        *errno() = save_errno;

        ereport!(
            elevel,
            errcode_for_dynamic_shared_memory(),
            errmsg!(
                "could not map shared memory segment \"%s\": %m",
                name.as_ptr()
            )
        );
        return false;
    }
    *mapped_address = address as *mut c_void;
    *mapped_size = request_size;

    if CloseTransientFile(fd) != 0 {
        ereport!(
            elevel,
            errcode_for_file_access(),
            errmsg!(
                "could not close shared memory segment \"%s\": %m",
                name.as_ptr()
            )
        );
        return false;
    }

    true
}

/*
 * Implementation-specific actions that must be performed when a segment is to
 * be preserved even when no backend has it attached.
 *
 * Except on Windows, we don't need to do anything at all.  But since Windows
 * cleans up segments automatically when no references remain, we duplicate
 * the segment handle into the postmaster process.  The postmaster needn't
 * do anything to receive the handle; Windows transfers it automatically.
 */
#[unsafe(no_mangle)]
#[cfg_attr(not(USE_DSM_WINDOWS), allow(unused_variables))]
pub unsafe extern "C" fn dsm_impl_pin_segment(
    handle: dsm_handle,
    impl_private: *mut c_void,
    impl_private_pm_handle: *mut *mut c_void,
) {
    pg_func!(dsm_impl_pin_segment);

    match dynamic_shared_memory_type {
        #[cfg(USE_DSM_WINDOWS)]
        DSM_IMPL_WINDOWS => {
            if IsUnderPostmaster {
                let mut hmap: HANDLE = core::ptr::null_mut();

                if DuplicateHandle(
                    GetCurrentProcess(),
                    impl_private,
                    PostmasterHandle,
                    &raw mut hmap,
                    0,
                    FALSE,
                    DUPLICATE_SAME_ACCESS,
                ) == 0
                {
                    let mut name: [c_char; 64] = [0; 64];

                    snprintf!(
                        name.as_mut_ptr(),
                        64,
                        "%s.%u",
                        SEGMENT_NAME_PREFIX.as_ptr(),
                        handle
                    );
                    _dosmaperr(GetLastError());
                    ereport!(
                        ERROR,
                        errcode_for_dynamic_shared_memory(),
                        errmsg!("could not duplicate handle for \"%s\": %m", name.as_ptr())
                    );
                }

                /*
                 * Here, we remember the handle that we created in the
                 * postmaster process.  This handle isn't actually usable in
                 * any process other than the postmaster, but that doesn't
                 * matter.  We're just holding onto it so that, if the segment
                 * is unpinned, dsm_impl_unpin_segment can close it.
                 */
                *impl_private_pm_handle = hmap;
            }
        }
        _ => {}
    }
}

/*
 * Implementation-specific actions that must be performed when a segment is no
 * longer to be preserved, so that it will be cleaned up when all backends
 * have detached from it.
 *
 * Except on Windows, we don't need to do anything at all.  For Windows, we
 * close the extra handle that dsm_impl_pin_segment created in the
 * postmaster's process space.
 */
#[unsafe(no_mangle)]
#[cfg_attr(not(USE_DSM_WINDOWS), allow(unused_variables))]
pub unsafe extern "C" fn dsm_impl_unpin_segment(
    handle: dsm_handle,
    impl_private: *mut *mut c_void,
) {
    pg_func!(dsm_impl_unpin_segment);

    match dynamic_shared_memory_type {
        #[cfg(USE_DSM_WINDOWS)]
        DSM_IMPL_WINDOWS => {
            if IsUnderPostmaster {
                if !(*impl_private).is_null()
                    && DuplicateHandle(
                        PostmasterHandle,
                        *impl_private,
                        core::ptr::null_mut(),
                        core::ptr::null_mut(),
                        0,
                        FALSE,
                        DUPLICATE_CLOSE_SOURCE,
                    ) == 0
                {
                    let mut name: [c_char; 64] = [0; 64];

                    snprintf!(
                        name.as_mut_ptr(),
                        64,
                        "%s.%u",
                        SEGMENT_NAME_PREFIX.as_ptr(),
                        handle
                    );
                    _dosmaperr(GetLastError());
                    ereport!(
                        ERROR,
                        errcode_for_dynamic_shared_memory(),
                        errmsg!("could not duplicate handle for \"%s\": %m", name.as_ptr())
                    );
                }

                *impl_private = core::ptr::null_mut();
            }
        }
        _ => {}
    }
}

unsafe fn errcode_for_dynamic_shared_memory() -> c_int {
    if *errno() == EFBIG || *errno() == ENOMEM {
        errcode(ERRCODE_OUT_OF_MEMORY)
    } else {
        errcode_for_file_access()
    }
}
