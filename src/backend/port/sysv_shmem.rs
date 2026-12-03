/*-------------------------------------------------------------------------
 *
 * sysv_shmem.rs
 *	  Implement shared memory using SysV facilities
 *
 * These routines used to be a fairly thin layer on top of SysV shared
 * memory functionality.  With the addition of anonymous-shmem logic,
 * they're a bit fatter now.  We still require a SysV shmem block to
 * exist, though, because mmap'd shmem provides no way to find out how
 * many processes are attached, which we need for interlocking purposes.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/port/sysv_shmem.rs
 *
 * Ported from sysv_shmem.c.  Compiled where the C is, under
 * USE_SYSV_SHARED_MEMORY (crate.rs).  The system's constants, types and
 * functions (shmget(), shmat(), shmctl(), mmap(), struct shmid_ds, IPC_*,
 * PROT_*, MAP_* and the others) come from the bindings of the build
 * platform's headers, and portability/mem.h's from the bindings of that
 * header.  Each #ifdef on a system macro (EIDRM, MAP_HUGETLB,
 * MAP_HUGE_MASK, MAP_HUGE_SHIFT, __linux__, __darwin__, __CYGWIN__,
 * HAVE_LINUX_EIDRM_BUG) or on EXEC_BACKEND is a cfg of the same name, set
 * by pg_sys's build script exactly when the headers define it
 * (src/pg_sys/manual_cfgs.h).
 *
 *-------------------------------------------------------------------------
 */
use core::ffi::{c_char, c_int, c_uint, c_ulong, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

#[cfg(any(EIDRM, HAVE_LINUX_EIDRM_BUG))]
use pg_sys::EIDRM;
use pg_sys::libc::{EACCES, EEXIST, EINVAL, ENOSPC, MAP_FAILED, errno, memcpy, shmid_ds};
use pg_sys::*;

pg_check_decl!(PGSharedMemoryIsInUse(_, _));
pg_check_decl!(GetHugePageSize(_, _));
pg_check_decl!(check_huge_page_size(_, _, _));
pg_check_decl!(PGSharedMemoryCreate(_, _));
#[cfg(EXEC_BACKEND)]
pg_check_decl!(PGSharedMemoryReAttach());
#[cfg(EXEC_BACKEND)]
pg_check_decl!(PGSharedMemoryNoReAttach());
pg_check_decl!(PGSharedMemoryDetach());

/*
 * As of PostgreSQL 9.3, we normally allocate only a very small amount of
 * System V shared memory, and only for the purposes of providing an
 * interlock to protect the data directory.  The real shared memory block
 * is allocated using mmap().  This works around the problem that many
 * systems have very low limits on the amount of System V shared memory
 * that can be allocated.  Even a limit of a few megabytes will be enough
 * to run many copies of PostgreSQL without needing to adjust system settings.
 *
 * We assume that no one will attempt to run PostgreSQL 9.3 or later on
 * systems that are ancient enough that anonymous shared memory is not
 * supported, such as pre-2.4 versions of Linux.  If that turns out to be
 * false, we might need to add compile and/or run-time tests here and do this
 * only if the running kernel supports it.
 *
 * However, we must always disable this logic in the EXEC_BACKEND case, and
 * fall back to the old method of allocating the entire segment using System V
 * shared memory, because there's no way to attach an anonymous mmap'd segment
 * to a process after exec().  Since EXEC_BACKEND is intended only for
 * developer use, this shouldn't be a big problem.  Because of this, we do
 * not worry about supporting anonymous shmem in the EXEC_BACKEND cases below.
 *
 * As of PostgreSQL 12, we regained the ability to use a large System V shared
 * memory region even in non-EXEC_BACKEND builds, if shared_memory_type is set
 * to sysv (though this is not the default).
 */

type IpcMemoryKey = key_t; /* shared memory key passed to shmget(2) */
type IpcMemoryId = c_int; /* shared memory ID returned by shmget(2) */

/*
 * How does a given IpcMemoryId relate to this PostgreSQL process?
 *
 * One could recycle unattached segments of different data directories if we
 * distinguished that case from other SHMSTATE_FOREIGN cases.  Doing so would
 * cause us to visit less of the key space, making us less likely to detect a
 * SHMSTATE_ATTACHED key.  It would also complicate the concurrency analysis,
 * in that postmasters of different data directories could simultaneously
 * attempt to recycle a given key.  We'll waste keys longer in some cases, but
 * avoiding the problems of the alternative justifies that loss.
 *
 * An enum with no negative values: the C compiler gives it unsigned int.
 */
type IpcMemoryState = c_uint;
const SHMSTATE_ANALYSIS_FAILURE: IpcMemoryState = 0; /* unexpected failure to analyze the ID */
const SHMSTATE_ATTACHED: IpcMemoryState = 1; /* pertinent to DataDir, has attached PIDs */
const SHMSTATE_ENOENT: IpcMemoryState = 2; /* no segment of that ID */
const SHMSTATE_FOREIGN: IpcMemoryState = 3; /* exists, but not pertinent to DataDir */
const SHMSTATE_UNATTACHED: IpcMemoryState = 4; /* pertinent to DataDir, no attached PIDs */

#[unsafe(no_mangle)]
pub static mut UsedShmemSegID: c_ulong = 0;
#[unsafe(no_mangle)]
pub static mut UsedShmemSegAddr: *mut c_void = null_mut();

/* the variables have the types storage/pg_shmem.h declares for them */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut c_ulong; 2] = [&raw mut pg_sys::UsedShmemSegID, &raw mut UsedShmemSegID];
        let _: [*mut *mut c_void; 2] =
            [&raw mut pg_sys::UsedShmemSegAddr, &raw mut UsedShmemSegAddr];
    }
};

static mut AnonymousShmemSize: Size = 0;
static mut AnonymousShmem: *mut c_void = null_mut();

/*
 *	InternalIpcMemoryCreate(memKey, size)
 *
 * Attempt to create a new shared memory segment with the specified key.
 * Will fail (return NULL) if such a segment already exists.  If successful,
 * attach the segment to the current process and return its attached address.
 * On success, callbacks are registered with on_shmem_exit to detach and
 * delete the segment when on_shmem_exit is called.
 *
 * If we fail with a failure code other than collision-with-existing-segment,
 * print out an error and abort.  Other types of errors are not recoverable.
 */
unsafe fn InternalIpcMemoryCreate(memKey: IpcMemoryKey, size: Size) -> *mut c_void {
    pg_func!(InternalIpcMemoryCreate);
    let mut shmid: IpcMemoryId;
    #[allow(unused_mut)]
    let mut requestedAddress: *mut c_void = null_mut();
    let memAddress: *mut c_void;

    /*
     * Normally we just pass requestedAddress = NULL to shmat(), allowing the
     * system to choose where the segment gets mapped.  But in an EXEC_BACKEND
     * build, it's possible for whatever is chosen in the postmaster to not
     * work for backends, due to variations in address space layout.  As a
     * rather klugy workaround, allow the user to specify the address to use
     * via setting the environment variable PG_SHMEM_ADDR.  (If this were of
     * interest for anything except debugging, we'd probably create a cleaner
     * and better-documented way to set it, such as a GUC.)
     */
    #[cfg(EXEC_BACKEND)]
    {
        let pg_shmem_addr: *mut c_char = getenv(c"PG_SHMEM_ADDR".as_ptr());

        if !pg_shmem_addr.is_null() {
            requestedAddress = strtoul(pg_shmem_addr, null_mut(), 0) as usize as *mut c_void;
        } else {
            /* #if defined(__darwin__) && SIZEOF_VOID_P == 8 */
            #[cfg(__darwin__)]
            if SIZEOF_VOID_P == 8 {
                /*
                 * Provide a default value that is believed to avoid problems with
                 * ASLR on the current macOS release.
                 */
                requestedAddress = 0x80000000000_usize as *mut c_void;
            }
        }
    }

    shmid = shmget(memKey, size, IPC_CREAT | IPC_EXCL | IPCProtection);

    if shmid < 0 {
        let shmget_errno: c_int = *errno();

        /*
         * Fail quietly if error indicates a collision with existing segment.
         * One would expect EEXIST, given that we said IPC_EXCL, but perhaps
         * we could get a permission violation instead?  Also, EIDRM might
         * occur if an old seg is slated for destruction but not gone yet.
         */
        #[cfg(EIDRM)]
        let is_eidrm: bool = shmget_errno == EIDRM;
        #[cfg(not(EIDRM))]
        let is_eidrm: bool = false;
        if shmget_errno == EEXIST || shmget_errno == EACCES || is_eidrm {
            return null_mut();
        }

        /*
         * Some BSD-derived kernels are known to return EINVAL, not EEXIST, if
         * there is an existing segment but it's smaller than "size" (this is
         * a result of poorly-thought-out ordering of error tests). To
         * distinguish between collision and invalid size in such cases, we
         * make a second try with size = 0.  These kernels do not test size
         * against SHMMIN in the preexisting-segment case, so we will not get
         * EINVAL a second time if there is such a segment.
         */
        if shmget_errno == EINVAL {
            shmid = shmget(memKey, 0, IPC_CREAT | IPC_EXCL | IPCProtection);

            if shmid < 0 {
                /* As above, fail quietly if we verify a collision */
                #[cfg(EIDRM)]
                let is_eidrm: bool = *errno() == EIDRM;
                #[cfg(not(EIDRM))]
                let is_eidrm: bool = false;
                if *errno() == EEXIST || *errno() == EACCES || is_eidrm {
                    return null_mut();
                }
                /* Otherwise, fall through to report the original error */
            } else {
                /*
                 * On most platforms we cannot get here because SHMMIN is
                 * greater than zero.  However, if we do succeed in creating a
                 * zero-size segment, free it and then fall through to report
                 * the original error.
                 */
                if shmctl(shmid, IPC_RMID, null_mut()) < 0 {
                    elog!(LOG, "shmctl(%d, %d, 0) failed: %m", shmid, IPC_RMID);
                }
            }
        }

        /*
         * Else complain and abort.
         *
         * Note: at this point EINVAL should mean that either SHMMIN or SHMMAX
         * is violated.  SHMALL violation might be reported as either ENOMEM
         * (BSDen) or ENOSPC (Linux); the Single Unix Spec fails to say which
         * it should be.  SHMMNI violation is ENOSPC, per spec.  Just plain
         * not-enough-RAM is ENOMEM.
         */
        *errno() = shmget_errno;
        ereport!(
            FATAL,
            errmsg!("could not create shared memory segment: %m"),
            errdetail!(
                "Failed system call was shmget(key=%lu, size=%zu, 0%o).",
                memKey as c_ulong,
                size,
                /* an int in the C, which %o reads as unsigned */
                (IPC_CREAT | IPC_EXCL | IPCProtection) as c_uint
            ),
            if shmget_errno == EINVAL {
                errhint!(
                    "This error usually means that PostgreSQL's request for a shared memory segment exceeded your kernel's SHMMAX parameter, or possibly that it is less than your kernel's SHMMIN parameter.\nThe PostgreSQL documentation contains more information about shared memory configuration."
                )
            } else {
                0
            },
            if shmget_errno == ENOMEM {
                errhint!(
                    "This error usually means that PostgreSQL's request for a shared memory segment exceeded your kernel's SHMALL parameter.  You might need to reconfigure the kernel with larger SHMALL.\nThe PostgreSQL documentation contains more information about shared memory configuration."
                )
            } else {
                0
            },
            if shmget_errno == ENOSPC {
                errhint!(
                    "This error does *not* mean that you have run out of disk space.  It occurs either if all available shared memory IDs have been taken, in which case you need to raise the SHMMNI parameter in your kernel, or because the system's overall limit for shared memory has been reached.\nThe PostgreSQL documentation contains more information about shared memory configuration."
                )
            } else {
                0
            }
        );
    }

    /* Register on-exit routine to delete the new segment */
    on_shmem_exit(Some(IpcMemoryDelete), Int32GetDatum(shmid));

    /* OK, should be able to attach to the segment */
    memAddress = shmat(shmid, requestedAddress, PG_SHMAT_FLAGS);

    if memAddress == -1isize as *mut c_void {
        elog!(
            FATAL,
            "shmat(id=%d, addr=%p, flags=0x%x) failed: %m",
            shmid,
            requestedAddress,
            /* an int in the C, which %x reads as unsigned */
            PG_SHMAT_FLAGS as c_uint
        );
    }

    /* Register on-exit routine to detach new segment before deleting */
    on_shmem_exit(Some(IpcMemoryDetach), PointerGetDatum(memAddress));

    /*
     * Store shmem key and ID in data directory lockfile.  Format to try to
     * keep it the same length always (trailing junk in the lockfile won't
     * hurt, but might confuse humans).
     */
    {
        let mut line: [c_char; 64] = [0; 64]; /* uninitialized in the C */

        sprintf!(
            line.as_mut_ptr(),
            "%9lu %9lu",
            memKey as c_ulong,
            shmid as c_ulong
        );
        AddToDataDirLockFile(LOCK_FILE_LINE_SHMEM_KEY, line.as_ptr());
    }

    memAddress
}

/****************************************************************************/
/*	IpcMemoryDetach(status, shmaddr)	removes a shared memory segment		*/
/*										from process' address space			*/
/*	(called as an on_shmem_exit callback, hence funny argument list)		*/
/****************************************************************************/
unsafe extern "C" fn IpcMemoryDetach(_status: c_int, shmaddr: Datum) {
    pg_func!(IpcMemoryDetach);
    /* Detach System V shared memory block. */
    if shmdt(DatumGetPointer(shmaddr) as *const c_void) < 0 {
        elog!(LOG, "shmdt(%p) failed: %m", DatumGetPointer(shmaddr));
    }
}

/****************************************************************************/
/*	IpcMemoryDelete(status, shmId)		deletes a shared memory segment		*/
/*	(called as an on_shmem_exit callback, hence funny argument list)		*/
/****************************************************************************/
unsafe extern "C" fn IpcMemoryDelete(_status: c_int, shmId: Datum) {
    pg_func!(IpcMemoryDelete);
    if shmctl(DatumGetInt32(shmId), IPC_RMID, null_mut()) < 0 {
        elog!(
            LOG,
            "shmctl(%d, %d, 0) failed: %m",
            DatumGetInt32(shmId),
            IPC_RMID
        );
    }
}

/*
 * PGSharedMemoryIsInUse
 *
 * Is a previously-existing shmem segment still existing and in use?
 *
 * The point of this exercise is to detect the case where a prior postmaster
 * crashed, but it left child backends that are still running.  Therefore
 * we only care about shmem segments that are associated with the intended
 * DataDir.  This is an important consideration since accidental matches of
 * shmem segment IDs are reasonably common.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PGSharedMemoryIsInUse(_id1: c_ulong, id2: c_ulong) -> bool {
    pg_func!(PGSharedMemoryIsInUse);
    let mut memAddress: *mut PGShmemHeader = null_mut();
    let state: IpcMemoryState;

    state = PGSharedMemoryAttach(id2 as IpcMemoryId, null_mut(), &raw mut memAddress);
    if !memAddress.is_null() && shmdt(memAddress as *const c_void) < 0 {
        elog!(LOG, "shmdt(%p) failed: %m", memAddress);
    }
    match state {
        SHMSTATE_ENOENT | SHMSTATE_FOREIGN | SHMSTATE_UNATTACHED => {
            return false;
        }
        SHMSTATE_ANALYSIS_FAILURE | SHMSTATE_ATTACHED => {
            return true;
        }
        _ => {}
    }
    true
}

/*
 * Test for a segment with id shmId; see comment at IpcMemoryState.
 *
 * If the segment exists, we'll attempt to attach to it, using attachAt
 * if that's not NULL (but it's best to pass NULL if possible).
 *
 * *addr is set to the segment memory address if we attached to it, else NULL.
 */
unsafe fn PGSharedMemoryAttach(
    shmId: IpcMemoryId,
    attachAt: *mut c_void,
    addr: *mut *mut PGShmemHeader,
) -> IpcMemoryState {
    let mut shmStat: MaybeUninit<shmid_ds> = MaybeUninit::uninit();
    let mut statbuf: MaybeUninit<stat> = MaybeUninit::uninit();
    let hdr: *mut PGShmemHeader;

    *addr = null_mut();

    /*
     * First, try to stat the shm segment ID, to see if it exists at all.
     */
    if shmctl(shmId, IPC_STAT, shmStat.as_mut_ptr()) < 0 {
        /*
         * EINVAL actually has multiple possible causes documented in the
         * shmctl man page, but we assume it must mean the segment no longer
         * exists.
         */
        if *errno() == EINVAL {
            return SHMSTATE_ENOENT;
        }

        /*
         * EACCES implies we have no read permission, which means it is not a
         * Postgres shmem segment (or at least, not one that is relevant to
         * our data directory).
         */
        if *errno() == EACCES {
            return SHMSTATE_FOREIGN;
        }

        /*
         * Some Linux kernel versions (in fact, all of them as of July 2007)
         * sometimes return EIDRM when EINVAL is correct.  The Linux kernel
         * actually does not have any internal state that would justify
         * returning EIDRM, so we can get away with assuming that EIDRM is
         * equivalent to EINVAL on that platform.
         */
        #[cfg(HAVE_LINUX_EIDRM_BUG)]
        if *errno() == EIDRM {
            return SHMSTATE_ENOENT;
        }

        /*
         * Otherwise, we had better assume that the segment is in use.  The
         * only likely case is (non-Linux, assumed spec-compliant) EIDRM,
         * which implies that the segment has been IPC_RMID'd but there are
         * still processes attached to it.
         */
        return SHMSTATE_ANALYSIS_FAILURE;
    }

    /*
     * Try to attach to the segment and see if it matches our data directory.
     * This avoids any risk of duplicate-shmem-key conflicts on machines that
     * are running several postmasters under the same userid.
     *
     * (When we're called from PGSharedMemoryCreate, this stat call is
     * duplicative; but since this isn't a high-traffic case it's not worth
     * trying to optimize.)
     */
    if stat(DataDir, statbuf.as_mut_ptr()) < 0 {
        return SHMSTATE_ANALYSIS_FAILURE; /* can't stat; be conservative */
    }

    hdr = shmat(shmId, attachAt, PG_SHMAT_FLAGS) as *mut PGShmemHeader;
    if hdr == -1isize as *mut PGShmemHeader {
        /*
         * Attachment failed.  The cases we're interested in are the same as
         * for the shmctl() call above.  In particular, note that the owning
         * postmaster could have terminated and removed the segment between
         * shmctl() and shmat().
         *
         * If attachAt isn't NULL, it's possible that EINVAL reflects a
         * problem with that address not a vanished segment, so it's best to
         * pass NULL when probing for conflicting segments.
         */
        if *errno() == EINVAL {
            return SHMSTATE_ENOENT; /* segment disappeared */
        }
        if *errno() == EACCES {
            return SHMSTATE_FOREIGN; /* must be non-Postgres */
        }
        #[cfg(HAVE_LINUX_EIDRM_BUG)]
        if *errno() == EIDRM {
            return SHMSTATE_ENOENT; /* segment disappeared */
        }
        /* Otherwise, be conservative. */
        return SHMSTATE_ANALYSIS_FAILURE;
    }
    *addr = hdr;

    if (*hdr).magic != PGShmemMagic
        || (*hdr).device != (*statbuf.as_ptr()).st_dev
        || (*hdr).inode != (*statbuf.as_ptr()).st_ino
    {
        /*
         * It's either not a Postgres segment, or not one for my data
         * directory.
         */
        return SHMSTATE_FOREIGN;
    }

    /*
     * It does match our data directory, so now test whether any processes are
     * still attached to it.  (We are, now, but the shm_nattch result is from
     * before we attached to it.)
     */
    if (*shmStat.as_ptr()).shm_nattch == 0 {
        SHMSTATE_UNATTACHED
    } else {
        SHMSTATE_ATTACHED
    }
}

/*
 * Identify the huge page size to use, and compute the related mmap flags.
 *
 * Some Linux kernel versions have a bug causing mmap() to fail on requests
 * that are not a multiple of the hugepage size.  Versions without that bug
 * instead silently round the request up to the next hugepage multiple ---
 * and then munmap() fails when we give it a size different from that.
 * So we have to round our request up to a multiple of the actual hugepage
 * size to avoid trouble.
 *
 * Doing the round-up ourselves also lets us make use of the extra memory,
 * rather than just wasting it.  Currently, we just increase the available
 * space recorded in the shmem header, which will make the extra usable for
 * purposes such as additional locktable entries.  Someday, for very large
 * hugepage sizes, we might want to think about more invasive strategies,
 * such as increasing shared_buffers to absorb the extra space.
 *
 * Returns the (real, assumed or config provided) page size into
 * *hugepagesize, and the hugepage-related mmap flags to use into
 * *mmap_flags if requested by the caller.  If huge pages are not supported,
 * *hugepagesize and *mmap_flags are set to 0.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetHugePageSize(hugepagesize: *mut Size, mmap_flags: *mut c_int) {
    #[cfg(MAP_HUGETLB)]
    {
        #[allow(unused_mut)]
        let mut default_hugepagesize: Size = 0;
        let hugepagesize_local: Size;
        let mut mmap_flags_local: c_int;

        /*
         * System-dependent code to find out the default huge page size.
         *
         * On Linux, read /proc/meminfo looking for a line like "Hugepagesize:
         * nnnn kB".  Ignore any failures, falling back to the preset default.
         */
        #[cfg(__linux__)]
        {
            let fp: *mut FILE = AllocateFile(c"/proc/meminfo".as_ptr(), c"r".as_ptr());
            let mut buf: [c_char; 128] = [0; 128]; /* uninitialized in the C */
            let mut sz: c_uint = 0; /* uninitialized in the C */
            let mut ch: c_char = 0; /* uninitialized in the C */

            if !fp.is_null() {
                while !fgets(buf.as_mut_ptr(), size_of::<[c_char; 128]>() as c_int, fp).is_null() {
                    if sscanf(
                        buf.as_ptr(),
                        c"Hugepagesize: %u %c".as_ptr(),
                        &raw mut sz,
                        &raw mut ch,
                    ) == 2
                    {
                        if ch == b'k' as c_char {
                            default_hugepagesize = (sz as Size).wrapping_mul(1024);
                            break;
                        }
                        /* We could accept other units besides kB, if needed */
                    }
                }
                FreeFile(fp);
            }
        }

        if huge_page_size != 0 {
            /* If huge page size is requested explicitly, use that. */
            hugepagesize_local = (huge_page_size as Size).wrapping_mul(1024);
        } else if default_hugepagesize != 0 {
            /* Otherwise use the system default, if we have it. */
            hugepagesize_local = default_hugepagesize;
        } else {
            /*
             * If we fail to find out the system's default huge page size, or no
             * huge page size is requested explicitly, assume it is 2MB. This will
             * work fine when the actual size is less.  If it's more, we might get
             * mmap() or munmap() failures due to unaligned requests; but at this
             * writing, there are no reports of any non-Linux systems being picky
             * about that.
             */
            hugepagesize_local = 2 * 1024 * 1024;
        }

        mmap_flags_local = MAP_HUGETLB;

        /*
         * On recent enough Linux, also include the explicit page size, if
         * necessary.
         */
        #[cfg(all(MAP_HUGE_MASK, MAP_HUGE_SHIFT))]
        if hugepagesize_local != default_hugepagesize {
            let shift: c_int = pg_ceil_log2_64(hugepagesize_local as uint64) as c_int;

            /* a shift into the sign bit wraps, as the C's int shift does */
            mmap_flags_local |= (shift & MAP_HUGE_MASK).wrapping_shl(MAP_HUGE_SHIFT as u32);
        }

        /* assign the results found */
        if !mmap_flags.is_null() {
            *mmap_flags = mmap_flags_local;
        }
        if !hugepagesize.is_null() {
            *hugepagesize = hugepagesize_local;
        }
    }

    #[cfg(not(MAP_HUGETLB))]
    {
        if !hugepagesize.is_null() {
            *hugepagesize = 0;
        }
        if !mmap_flags.is_null() {
            *mmap_flags = 0;
        }
    }
}

/*
 * GUC check_hook for huge_page_size
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_huge_page_size(
    newval: *mut c_int,
    _extra: *mut *mut c_void,
    _source: GucSource,
) -> bool {
    #[cfg(not(all(MAP_HUGE_MASK, MAP_HUGE_SHIFT)))]
    {
        /* Recent enough Linux only, for now.  See GetHugePageSize(). */
        if *newval != 0 {
            GUC_check_errdetail!("\"huge_page_size\" must be 0 on this platform.");
            return false;
        }
    }
    #[cfg(all(MAP_HUGE_MASK, MAP_HUGE_SHIFT))]
    let _ = newval;
    true
}

/*
 * Creates an anonymous mmap()ed shared memory segment.
 *
 * Pass the requested size in *size.  This function will modify *size to the
 * actual size of the allocation, if it ends up allocating a segment that is
 * larger than requested.
 */
unsafe fn CreateAnonymousSegment(size: *mut Size) -> *mut c_void {
    pg_func!(CreateAnonymousSegment);
    let mut allocsize: Size = *size;
    #[allow(unused_mut)]
    let mut ptr: *mut c_void = MAP_FAILED;
    #[allow(unused_mut)]
    let mut mmap_errno: c_int = 0;
    let mmap_flags: c_int = MAP_SHARED | MAP_ANONYMOUS | MAP_HASSEMAPHORE;

    #[cfg(not(MAP_HUGETLB))]
    {
        /* PGSharedMemoryCreate should have dealt with this case */
        Assert!(huge_pages != HUGE_PAGES_ON as c_int);
    }
    #[cfg(MAP_HUGETLB)]
    if huge_pages == HUGE_PAGES_ON as c_int || huge_pages == HUGE_PAGES_TRY as c_int {
        /*
         * Round up the request size to a suitable large value.
         */
        let mut hugepagesize: Size = 0; /* uninitialized in the C */
        let mut huge_mmap_flags: c_int = 0; /* uninitialized in the C */

        GetHugePageSize(&raw mut hugepagesize, &raw mut huge_mmap_flags);

        /* hugepagesize is not 0 here, and the remainder is below it */
        if allocsize % hugepagesize != 0 {
            allocsize = add_size(allocsize, hugepagesize - (allocsize % hugepagesize));
        }

        ptr = mmap(
            null_mut(),
            allocsize as _,
            PROT_READ | PROT_WRITE,
            mmap_flags | huge_mmap_flags,
            -1,
            0,
        );
        mmap_errno = *errno();
        if huge_pages == HUGE_PAGES_TRY as c_int && ptr == MAP_FAILED {
            elog!(
                DEBUG1,
                "mmap(%zu) with MAP_HUGETLB failed, huge pages disabled: %m",
                allocsize
            );
        }
    }

    /*
     * Report whether huge pages are in use.  This needs to be tracked before
     * the second mmap() call if attempting to use huge pages failed
     * previously.
     */
    SetConfigOption(
        c"huge_pages_status".as_ptr(),
        if ptr == MAP_FAILED {
            c"off".as_ptr()
        } else {
            c"on".as_ptr()
        },
        PGC_INTERNAL,
        PGC_S_DYNAMIC_DEFAULT,
    );

    if ptr == MAP_FAILED && huge_pages != HUGE_PAGES_ON as c_int {
        /*
         * Use the original size, not the rounded-up value, when falling back
         * to non-huge pages.
         */
        allocsize = *size;
        ptr = mmap(
            null_mut(),
            allocsize as _,
            PROT_READ | PROT_WRITE,
            mmap_flags,
            -1,
            0,
        );
        mmap_errno = *errno();
    }

    if ptr == MAP_FAILED {
        *errno() = mmap_errno;
        ereport!(
            FATAL,
            errmsg!("could not map anonymous shared memory: %m"),
            if mmap_errno == ENOMEM {
                errhint!(
                    "This error usually means that PostgreSQL's request for a shared memory segment exceeded available memory, swap space, or huge pages. To reduce the request size (currently %zu bytes), reduce PostgreSQL's shared memory usage, perhaps by reducing \"shared_buffers\" or \"max_connections\".",
                    allocsize
                )
            } else {
                0
            }
        );
    }

    *size = allocsize;
    ptr
}

/*
 * AnonymousShmemDetach --- detach from an anonymous mmap'd block
 * (called as an on_shmem_exit callback, hence funny argument list)
 */
unsafe extern "C" fn AnonymousShmemDetach(_status: c_int, _arg: Datum) {
    pg_func!(AnonymousShmemDetach);
    /* Release anonymous shared memory block, if any. */
    if !AnonymousShmem.is_null() {
        if munmap(AnonymousShmem, AnonymousShmemSize as _) < 0 {
            elog!(
                LOG,
                "munmap(%p, %zu) failed: %m",
                AnonymousShmem,
                AnonymousShmemSize
            );
        }
        AnonymousShmem = null_mut();
    }
}

/*
 * PGSharedMemoryCreate
 *
 * Create a shared memory segment of the given size and initialize its
 * standard header.  Also, register an on_shmem_exit callback to release
 * the storage.
 *
 * Dead Postgres segments pertinent to this DataDir are recycled if found, but
 * we do not fail upon collision with foreign shmem segments.  The idea here
 * is to detect and re-use keys that may have been assigned by a crashed
 * postmaster or backend.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PGSharedMemoryCreate(
    mut size: Size,
    shim: *mut *mut PGShmemHeader,
) -> *mut PGShmemHeader {
    pg_func!(PGSharedMemoryCreate);
    let mut NextShmemSegID: IpcMemoryKey;
    let mut memAddress: *mut c_void;
    let hdr: *mut PGShmemHeader;
    let mut statbuf: MaybeUninit<stat> = MaybeUninit::uninit();
    let sysvsize: Size;

    /*
     * We use the data directory's ID info (inode and device numbers) to
     * positively identify shmem segments associated with this data dir, and
     * also as seeds for searching for a free shmem key.
     */
    if stat(DataDir, statbuf.as_mut_ptr()) < 0 {
        ereport!(
            FATAL,
            errcode_for_file_access(),
            errmsg!("could not stat data directory \"%s\": %m", DataDir)
        );
    }

    /* Complain if hugepages demanded but we can't possibly support them */
    #[cfg(not(MAP_HUGETLB))]
    if huge_pages == HUGE_PAGES_ON as c_int {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("huge pages not supported on this platform")
        );
    }

    /* For now, we don't support huge pages in SysV memory */
    if huge_pages == HUGE_PAGES_ON as c_int && shared_memory_type != SHMEM_TYPE_MMAP as c_int {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("huge pages not supported with the current \"shared_memory_type\" setting")
        );
    }

    /* Room for a header? */
    Assert!(size > MAXALIGN(size_of::<PGShmemHeader>()));

    if shared_memory_type == SHMEM_TYPE_MMAP as c_int {
        AnonymousShmem = CreateAnonymousSegment(&raw mut size);
        AnonymousShmemSize = size;

        /* Register on-exit routine to unmap the anonymous segment */
        on_shmem_exit(Some(AnonymousShmemDetach), 0 as Datum);

        /* Now we need only allocate a minimal-sized SysV shmem block. */
        sysvsize = size_of::<PGShmemHeader>();
    } else {
        sysvsize = size;

        /* huge pages are only available with mmap */
        SetConfigOption(
            c"huge_pages_status".as_ptr(),
            c"off".as_ptr(),
            PGC_INTERNAL,
            PGC_S_DYNAMIC_DEFAULT,
        );
    }

    /*
     * Loop till we find a free IPC key.  Trust CreateDataDirLockFile() to
     * ensure no more than one postmaster per data directory can enter this
     * loop simultaneously.  (CreateDataDirLockFile() does not entirely ensure
     * that, but prefer fixing it over coping here.)
     */
    NextShmemSegID = (*statbuf.as_ptr()).st_ino as IpcMemoryKey;

    loop {
        let shmid: IpcMemoryId;
        let mut oldhdr: *mut PGShmemHeader = null_mut(); /* uninitialized in the C */
        let state: IpcMemoryState;

        /* Try to create new segment */
        memAddress = InternalIpcMemoryCreate(NextShmemSegID, sysvsize);
        if !memAddress.is_null() {
            break; /* successful create and attach */
        }

        /* Check shared memory and possibly remove and recreate */

        /*
         * shmget() failure is typically EACCES, hence SHMSTATE_FOREIGN.
         * ENOENT, a narrow possibility, implies SHMSTATE_ENOENT, but one can
         * safely treat SHMSTATE_ENOENT like SHMSTATE_FOREIGN.
         */
        shmid = shmget(NextShmemSegID, size_of::<PGShmemHeader>(), 0);
        if shmid < 0 {
            oldhdr = null_mut();
            state = SHMSTATE_FOREIGN;
        } else {
            state = PGSharedMemoryAttach(shmid, null_mut(), &raw mut oldhdr);
        }

        match state {
            SHMSTATE_ANALYSIS_FAILURE | SHMSTATE_ATTACHED => {
                ereport!(
                    FATAL,
                    errcode(ERRCODE_LOCK_FILE_EXISTS),
                    errmsg!(
                        "pre-existing shared memory block (key %lu, ID %lu) is still in use",
                        NextShmemSegID as c_ulong,
                        shmid as c_ulong
                    ),
                    errhint!(
                        "Terminate any old server processes associated with data directory \"%s\".",
                        DataDir
                    )
                );
            }
            SHMSTATE_ENOENT => {
                /*
                 * To our surprise, some other process deleted since our last
                 * InternalIpcMemoryCreate().  Moments earlier, we would have
                 * seen SHMSTATE_FOREIGN.  Try that same ID again.
                 */
                elog!(
                    LOG,
                    "shared memory block (key %lu, ID %lu) deleted during startup",
                    NextShmemSegID as c_ulong,
                    shmid as c_ulong
                );
            }
            SHMSTATE_FOREIGN => {
                NextShmemSegID = NextShmemSegID.wrapping_add(1);
            }
            SHMSTATE_UNATTACHED => {
                /*
                 * The segment pertains to DataDir, and every process that had
                 * used it has died or detached.  Zap it, if possible, and any
                 * associated dynamic shared memory segments, as well.  This
                 * shouldn't fail, but if it does, assume the segment belongs
                 * to someone else after all, and try the next candidate.
                 * Otherwise, try again to create the segment.  That may fail
                 * if some other process creates the same shmem key before we
                 * do, in which case we'll try the next key.
                 */
                if (*oldhdr).dsm_control != 0 {
                    dsm_cleanup_using_control_segment((*oldhdr).dsm_control);
                }
                if shmctl(shmid, IPC_RMID, null_mut()) < 0 {
                    NextShmemSegID = NextShmemSegID.wrapping_add(1);
                }
            }
            _ => {}
        }

        if !oldhdr.is_null() && shmdt(oldhdr as *const c_void) < 0 {
            elog!(LOG, "shmdt(%p) failed: %m", oldhdr);
        }
    }

    /* Initialize new segment. */
    hdr = memAddress as *mut PGShmemHeader;
    (*hdr).creatorPID = getpid();
    (*hdr).magic = PGShmemMagic;
    (*hdr).dsm_control = 0;

    /* Fill in the data directory ID info, too */
    (*hdr).device = (*statbuf.as_ptr()).st_dev;
    (*hdr).inode = (*statbuf.as_ptr()).st_ino;

    /*
     * Initialize space allocation status for segment.
     */
    (*hdr).totalsize = size;
    (*hdr).content_offset = MAXALIGN(size_of::<PGShmemHeader>());
    *shim = hdr;

    /* Save info for possible future use */
    UsedShmemSegAddr = memAddress;
    UsedShmemSegID = NextShmemSegID as c_ulong;

    /*
     * If AnonymousShmem is NULL here, then we're not using anonymous shared
     * memory, and should return a pointer to the System V shared memory
     * block. Otherwise, the System V shared memory block is only a shim, and
     * we must return a pointer to the real block.
     */
    if AnonymousShmem.is_null() {
        return hdr;
    }
    memcpy(
        AnonymousShmem,
        hdr as *const c_void,
        size_of::<PGShmemHeader>(),
    );
    AnonymousShmem as *mut PGShmemHeader
}

/*
 * PGSharedMemoryReAttach
 *
 * This is called during startup of a postmaster child process to re-attach to
 * an already existing shared memory segment.  This is needed only in the
 * EXEC_BACKEND case; otherwise postmaster children inherit the shared memory
 * segment attachment via fork().
 *
 * UsedShmemSegID and UsedShmemSegAddr are implicit parameters to this
 * routine.  The caller must have already restored them to the postmaster's
 * values.
 */
#[cfg(EXEC_BACKEND)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PGSharedMemoryReAttach() {
    pg_func!(PGSharedMemoryReAttach);
    let shmid: IpcMemoryId;
    let mut hdr: *mut PGShmemHeader = null_mut(); /* uninitialized in the C */
    let state: IpcMemoryState;
    let origUsedShmemSegAddr: *mut c_void = UsedShmemSegAddr;

    Assert!(!UsedShmemSegAddr.is_null());
    Assert!(IsUnderPostmaster);

    #[cfg(__CYGWIN__)]
    {
        /* cygipc (currently) appears to not detach on exec. */
        PGSharedMemoryDetach();
        UsedShmemSegAddr = origUsedShmemSegAddr;
    }

    elog!(DEBUG3, "attaching to %p", UsedShmemSegAddr);
    shmid = shmget(
        UsedShmemSegID as IpcMemoryKey,
        size_of::<PGShmemHeader>(),
        0,
    );
    if shmid < 0 {
        state = SHMSTATE_FOREIGN;
    } else {
        state = PGSharedMemoryAttach(shmid, UsedShmemSegAddr, &raw mut hdr);
    }
    if state != SHMSTATE_ATTACHED {
        elog!(
            FATAL,
            "could not reattach to shared memory (key=%d, addr=%p): %m",
            UsedShmemSegID as c_int,
            UsedShmemSegAddr
        );
    }
    if hdr as *mut c_void != origUsedShmemSegAddr {
        elog!(
            FATAL,
            "reattaching to shared memory returned unexpected address (got %p, expected %p)",
            hdr,
            origUsedShmemSegAddr
        );
    }
    dsm_set_control_handle((*hdr).dsm_control);

    UsedShmemSegAddr = hdr as *mut c_void; /* probably redundant */
}

/*
 * PGSharedMemoryNoReAttach
 *
 * This is called during startup of a postmaster child process when we choose
 * *not* to re-attach to the existing shared memory segment.  We must clean up
 * to leave things in the appropriate state.  This is not used in the non
 * EXEC_BACKEND case, either.
 *
 * The child process startup logic might or might not call PGSharedMemoryDetach
 * after this; make sure that it will be a no-op if called.
 *
 * UsedShmemSegID and UsedShmemSegAddr are implicit parameters to this
 * routine.  The caller must have already restored them to the postmaster's
 * values.
 */
#[cfg(EXEC_BACKEND)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PGSharedMemoryNoReAttach() {
    Assert!(!UsedShmemSegAddr.is_null());
    Assert!(IsUnderPostmaster);

    #[cfg(__CYGWIN__)]
    {
        /* cygipc (currently) appears to not detach on exec. */
        PGSharedMemoryDetach();
    }

    /* For cleanliness, reset UsedShmemSegAddr to show we're not attached. */
    UsedShmemSegAddr = null_mut();
    /* And the same for UsedShmemSegID. */
    UsedShmemSegID = 0;
}

/*
 * PGSharedMemoryDetach
 *
 * Detach from the shared memory segment, if still attached.  This is not
 * intended to be called explicitly by the process that originally created the
 * segment (it will have on_shmem_exit callback(s) registered to do that).
 * Rather, this is for subprocesses that have inherited an attachment and want
 * to get rid of it.
 *
 * UsedShmemSegID and UsedShmemSegAddr are implicit parameters to this
 * routine, also AnonymousShmem and AnonymousShmemSize.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PGSharedMemoryDetach() {
    pg_func!(PGSharedMemoryDetach);
    if !UsedShmemSegAddr.is_null() {
        /*
         * if ((shmdt(UsedShmemSegAddr) < 0)
         * #if defined(EXEC_BACKEND) && defined(__CYGWIN__)
         *     && shmdt(NULL) < 0
         * #endif
         *     )
         */
        #[cfg(not(all(EXEC_BACKEND, __CYGWIN__)))]
        let failed: bool = shmdt(UsedShmemSegAddr) < 0;
        /* Work-around for cygipc exec bug */
        #[cfg(all(EXEC_BACKEND, __CYGWIN__))]
        let failed: bool = shmdt(UsedShmemSegAddr) < 0 && shmdt(core::ptr::null()) < 0;
        if failed {
            elog!(LOG, "shmdt(%p) failed: %m", UsedShmemSegAddr);
        }
        UsedShmemSegAddr = null_mut();
    }

    if !AnonymousShmem.is_null() {
        if munmap(AnonymousShmem, AnonymousShmemSize as _) < 0 {
            elog!(
                LOG,
                "munmap(%p, %zu) failed: %m",
                AnonymousShmem,
                AnonymousShmemSize
            );
        }
        AnonymousShmem = null_mut();
    }
}
