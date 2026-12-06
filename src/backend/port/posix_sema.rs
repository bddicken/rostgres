/*-------------------------------------------------------------------------
 *
 * posix_sema.rs
 *	  Implement PGSemaphores using POSIX semaphore facilities
 *
 * We prefer the unnamed style of POSIX semaphore (the kind made with
 * sem_init).  We can cope with the kind made with sem_open, however.
 *
 * In either implementation, typedef PGSemaphore is equivalent to "sem_t *".
 * With unnamed semaphores, the sem_t structs live in an array in shared
 * memory.  With named semaphores, that's not true because we cannot persuade
 * sem_open to do its allocation there.  Therefore, the named-semaphore code
 * *does not cope with EXEC_BACKEND*.  The sem_t structs will just be in the
 * postmaster's private memory, where they are successfully inherited by
 * forked backends, but they could not be accessed by exec'd backends.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/port/posix_sema.rs
 *
 * Ported from posix_sema.c.  Compiled where the C is, under
 * USE_UNNAMED_POSIX_SEMAPHORES or USE_NAMED_POSIX_SEMAPHORES (crate.rs).
 * sem_t and the sem_*() functions come from the bindings of the build
 * platform's <semaphore.h> (system_headers.h); SEM_FAILED, a cast of a
 * constant to a pointer, has a twin in libc.rs, and #ifdef SEM_FAILED is
 * a cfg that pg_sys's build script sets when the header defines it
 * (manual_cfgs.h).
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
#[cfg(USE_NAMED_POSIX_SEMAPHORES)]
use core::ffi::{c_uint, c_void};
#[cfg(USE_NAMED_POSIX_SEMAPHORES)]
use core::mem::MaybeUninit;
use core::mem::size_of;
use core::ptr::null_mut;
#[cfg(not(USE_NAMED_POSIX_SEMAPHORES))]
use core::{ffi::c_void, mem::offset_of};

use pg_sys::libc::errno;
#[cfg(USE_NAMED_POSIX_SEMAPHORES)]
use pg_sys::libc::{EACCES, EEXIST};
use pg_sys::*;

pg_check_decl!(PGSemaphoreShmemRequest(_));
pg_check_decl!(PGSemaphoreInit(_));
pg_check_decl!(PGSemaphoreCreate());
pg_check_decl!(PGSemaphoreReset(_));
pg_check_decl!(PGSemaphoreLock(_));
pg_check_decl!(PGSemaphoreUnlock(_));
pg_check_decl!(PGSemaphoreTryLock(_));

/* see file header comment */
/*
 * #if defined(USE_NAMED_POSIX_SEMAPHORES) && defined(EXEC_BACKEND)
 * #error cannot use named POSIX semaphores with EXEC_BACKEND
 * #endif
 */
#[cfg(all(USE_NAMED_POSIX_SEMAPHORES, EXEC_BACKEND))]
compile_error!("cannot use named POSIX semaphores with EXEC_BACKEND");

#[repr(C)]
#[derive(Clone, Copy)]
union SemTPadded {
    pgsem: sem_t,
    pad: [c_char; PG_CACHE_LINE_SIZE as usize],
}

/*
 * typedef PGSemaphore is equivalent to pointer to sem_t
 *
 * storage/pg_sema.h only declares the struct; this definition shadows the
 * opaque one of the bindings, and the exported functions convert their
 * pg_sys::PGSemaphore pointers to it.
 */
#[repr(C)]
struct PGSemaphoreData {
    sem_padded: SemTPadded,
}

/*
 * The C's layout (sizeof and offsetof on the C struct, glibc on arm64 and
 * x86-64: sem_t is 32 bytes there, so the union is PG_CACHE_LINE_SIZE).
 */
#[cfg(not(USE_NAMED_POSIX_SEMAPHORES))]
const _: () = assert!(size_of::<PGSemaphoreData>() == 128);
#[cfg(not(USE_NAMED_POSIX_SEMAPHORES))]
const _: () = assert!(offset_of!(PGSemaphoreData, sem_padded) == 0);

type PGSemaphore = *mut PGSemaphoreData;

/// `#define PG_SEM_REF(x) (&(x)->sem_padded.pgsem)`
#[inline(always)]
unsafe fn PG_SEM_REF(x: PGSemaphore) -> *mut sem_t {
    unsafe { &raw mut (*x).sem_padded.pgsem }
}

#[cfg(USE_NAMED_POSIX_SEMAPHORES)]
const IPCProtection: c_int = 0o600; /* access/modify by user only */

#[cfg(USE_NAMED_POSIX_SEMAPHORES)]
static mut mySemPointers: *mut *mut sem_t = null_mut(); /* keep track of created semaphores */
#[cfg(not(USE_NAMED_POSIX_SEMAPHORES))]
static mut sharedSemas: PGSemaphore = null_mut(); /* array of PGSemaphoreData in shared memory */
static mut numSems: c_int = 0; /* number of semas acquired so far */
static mut maxSems: c_int = 0; /* allocated size of above arrays */

#[cfg(USE_NAMED_POSIX_SEMAPHORES)]
static mut nextSemKey: c_int = 0; /* next name to try */

#[cfg(USE_NAMED_POSIX_SEMAPHORES)]
/*
 * PosixSemaphoreCreate
 *
 * Attempt to create a new named semaphore.
 *
 * If we fail with a failure code other than collision-with-existing-sema,
 * print out an error and abort.  Other types of errors suggest nonrecoverable
 * problems.
 */
unsafe fn PosixSemaphoreCreate() -> *mut sem_t {
    pg_func!(PosixSemaphoreCreate);
    let mut semKey: c_int;
    let mut semname: [c_char; 64] = [0; 64];
    let mut mySem: *mut sem_t;

    loop {
        semKey = nextSemKey;
        /* nextSemKey++: an inode number, computed in int as the C does */
        nextSemKey = nextSemKey.wrapping_add(1);

        snprintf!(
            semname.as_mut_ptr(),
            size_of::<[c_char; 64]>(),
            "/pgsql-%d",
            semKey
        );

        /*
         * sem_open() is variadic: (mode_t) IPCProtection is promoted to int
         * where mode_t is narrower (macOS), and stays an unsigned int where it
         * is one (glibc); either way the callee reads the same 32 bits.
         */
        mySem = sem_open(
            semname.as_ptr(),
            O_CREAT | O_EXCL,
            (IPCProtection as mode_t) as c_uint,
            1 as c_uint,
        );

        #[cfg(SEM_FAILED)]
        if mySem != pg_sys::libc::SEM_FAILED {
            break;
        }
        #[cfg(not(SEM_FAILED))]
        if mySem != (-1isize) as *mut sem_t {
            break;
        }

        /* Loop if error indicates a collision */
        if *errno() == EEXIST || *errno() == EACCES || *errno() == EINTR {
            continue;
        }

        /*
         * Else complain and abort
         */
        elog!(FATAL, "sem_open(\"%s\") failed: %m", semname.as_ptr());
    }

    /*
     * Unlink the semaphore immediately, so it can't be accessed externally.
     * This also ensures that it will go away if we crash.
     */
    sem_unlink(semname.as_ptr());

    mySem
}

#[cfg(not(USE_NAMED_POSIX_SEMAPHORES))]
/*
 * PosixSemaphoreCreate
 *
 * Attempt to create a new unnamed semaphore.
 */
unsafe fn PosixSemaphoreCreate(sem: *mut sem_t) {
    pg_func!(PosixSemaphoreCreate);
    if sem_init(sem, 1, 1) < 0 {
        elog!(FATAL, "sem_init failed: %m");
    }
}

/*
 * PosixSemaphoreKill	- removes a semaphore
 */
unsafe fn PosixSemaphoreKill(sem: *mut sem_t) {
    pg_func!(PosixSemaphoreKill);
    #[cfg(USE_NAMED_POSIX_SEMAPHORES)]
    {
        /* Got to use sem_close for named semaphores */
        if sem_close(sem) < 0 {
            elog!(LOG, "sem_close failed: %m");
        }
    }
    #[cfg(not(USE_NAMED_POSIX_SEMAPHORES))]
    {
        /* Got to use sem_destroy for unnamed semaphores */
        if sem_destroy(sem) < 0 {
            elog!(LOG, "sem_destroy failed: %m");
        }
    }
}

/*
 * Request shared memory needed for semaphores
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PGSemaphoreShmemRequest(maxSemas: c_int) {
    #[cfg(USE_NAMED_POSIX_SEMAPHORES)]
    {
        /* No shared memory needed in this case */
        let _ = maxSemas;
    }
    #[cfg(not(USE_NAMED_POSIX_SEMAPHORES))]
    {
        /* Need a PGSemaphoreData per semaphore */
        ShmemRequestStruct!(
            name: c"Semaphores".as_ptr(),
            size: mul_size(maxSemas as Size, size_of::<PGSemaphoreData>()) as isize,
            ptr: &raw mut sharedSemas as *mut *mut c_void,
        );
    }
}

/*
 * PGSemaphoreInit --- initialize semaphore support
 *
 * This is called during postmaster start or shared memory reinitialization.
 * It should do whatever is needed to be able to support up to maxSemas
 * subsequent PGSemaphoreCreate calls.  Also, if any system resources
 * are acquired here or in PGSemaphoreCreate, register an on_shmem_exit
 * callback to release them.
 *
 * In the Posix implementation, we acquire semaphores on-demand; the
 * maxSemas parameter is just used to size the arrays.  For unnamed
 * semaphores, there is an array of PGSemaphoreData structs in shared memory.
 * For named semaphores, we keep a postmaster-local array of sem_t pointers,
 * which we use for releasing the semaphores when done.
 * (This design minimizes the dependency of postmaster shutdown on the
 * contents of shared memory, which a failed backend might have clobbered.
 * We can't do much about the possibility of sem_destroy() crashing, but
 * we don't have to expose the counters to other processes.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PGSemaphoreInit(maxSemas: c_int) {
    #[cfg(USE_NAMED_POSIX_SEMAPHORES)]
    pg_func!(PGSemaphoreInit);
    #[cfg(USE_NAMED_POSIX_SEMAPHORES)]
    let mut statbuf: MaybeUninit<stat> = MaybeUninit::uninit();

    #[cfg(USE_NAMED_POSIX_SEMAPHORES)]
    {
        /*
         * We use the data directory's inode number to seed the search for free
         * semaphore keys.  This minimizes the odds of collision with other
         * postmasters, while maximizing the odds that we will detect and clean up
         * semaphores left over from a crashed postmaster in our own directory.
         */
        if stat(DataDir, statbuf.as_mut_ptr()) < 0 {
            ereport!(
                FATAL,
                errcode_for_file_access(),
                errmsg!("could not stat data directory \"%s\": %m", DataDir)
            );
        }
        nextSemKey = (*statbuf.as_ptr()).st_ino as c_int;
    }

    #[cfg(USE_NAMED_POSIX_SEMAPHORES)]
    {
        /* maxSemas * sizeof(sem_t *): int converted to size_t, as the C does */
        mySemPointers = malloc((maxSemas as usize).wrapping_mul(size_of::<*mut sem_t>()) as _)
            as *mut *mut sem_t;
        if mySemPointers.is_null() {
            elog!(PANIC, "out of memory");
        }
    }

    numSems = 0;
    maxSems = maxSemas;

    on_shmem_exit(Some(ReleaseSemaphores), 0 as Datum);
}

/*
 * Release semaphores at shutdown or shmem reinitialization
 *
 * (called as an on_shmem_exit callback, hence funny argument list)
 */
unsafe extern "C" fn ReleaseSemaphores(_status: c_int, _arg: Datum) {
    #[allow(unused_mut, unused_variables, unused_assignments)]
    let mut i: c_int;

    #[cfg(USE_NAMED_POSIX_SEMAPHORES)]
    {
        i = 0;
        while i < numSems {
            PosixSemaphoreKill(*mySemPointers.offset(i as isize));
            i += 1;
        }
        free(mySemPointers as *mut c_void);
    }

    #[cfg(USE_UNNAMED_POSIX_SEMAPHORES)]
    {
        i = 0;
        while i < numSems {
            PosixSemaphoreKill(PG_SEM_REF(sharedSemas.offset(i as isize)));
            i += 1;
        }
    }
}

/*
 * PGSemaphoreCreate
 *
 * Allocate a PGSemaphore structure with initial count 1
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PGSemaphoreCreate() -> pg_sys::PGSemaphore {
    pg_func!(PGSemaphoreCreate);
    let sema: PGSemaphore;
    let newsem: *mut sem_t;

    /* Can't do this in a backend, because static state is postmaster's */
    Assert!(!IsUnderPostmaster);

    if numSems >= maxSems {
        elog!(PANIC, "too many semaphores created");
    }

    #[cfg(USE_NAMED_POSIX_SEMAPHORES)]
    {
        newsem = PosixSemaphoreCreate();
        /* Remember new sema for ReleaseSemaphores */
        *mySemPointers.offset(numSems as isize) = newsem;
        sema = newsem as PGSemaphore;
    }
    #[cfg(not(USE_NAMED_POSIX_SEMAPHORES))]
    {
        sema = sharedSemas.offset(numSems as isize);
        newsem = PG_SEM_REF(sema);
        PosixSemaphoreCreate(newsem);
    }

    numSems += 1;

    sema as pg_sys::PGSemaphore
}

/*
 * PGSemaphoreReset
 *
 * Reset a previously-initialized PGSemaphore to have count 0
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PGSemaphoreReset(sema: pg_sys::PGSemaphore) {
    pg_func!(PGSemaphoreReset);
    let sema: PGSemaphore = sema as PGSemaphore;

    /*
     * There's no direct API for this in POSIX, so we have to ratchet the
     * semaphore down to 0 with repeated trywait's.
     */
    loop {
        if sem_trywait(PG_SEM_REF(sema)) < 0 {
            if *errno() == EAGAIN || *errno() == EDEADLK {
                break; /* got it down to 0 */
            }
            if *errno() == EINTR {
                continue; /* can this happen? */
            }
            elog!(FATAL, "sem_trywait failed: %m");
        }
    }
}

/*
 * PGSemaphoreLock
 *
 * Lock a semaphore (decrement count), blocking if count would be < 0
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PGSemaphoreLock(sema: pg_sys::PGSemaphore) {
    pg_func!(PGSemaphoreLock);
    let sema: PGSemaphore = sema as PGSemaphore;
    let mut errStatus: c_int;

    /* See notes in sysv_sema.c's implementation of PGSemaphoreLock. */
    loop {
        errStatus = sem_wait(PG_SEM_REF(sema));
        if !(errStatus < 0 && *errno() == EINTR) {
            break;
        }
    }

    if errStatus < 0 {
        elog!(FATAL, "sem_wait failed: %m");
    }
}

/*
 * PGSemaphoreUnlock
 *
 * Unlock a semaphore (increment count)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PGSemaphoreUnlock(sema: pg_sys::PGSemaphore) {
    pg_func!(PGSemaphoreUnlock);
    let sema: PGSemaphore = sema as PGSemaphore;
    let mut errStatus: c_int;

    /*
     * Note: if errStatus is -1 and errno == EINTR then it means we returned
     * from the operation prematurely because we were sent a signal.  So we
     * try and unlock the semaphore again. Not clear this can really happen,
     * but might as well cope.
     */
    loop {
        errStatus = sem_post(PG_SEM_REF(sema));
        if !(errStatus < 0 && *errno() == EINTR) {
            break;
        }
    }

    if errStatus < 0 {
        elog!(FATAL, "sem_post failed: %m");
    }
}

/*
 * PGSemaphoreTryLock
 *
 * Lock a semaphore only if able to do so without blocking
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PGSemaphoreTryLock(sema: pg_sys::PGSemaphore) -> bool {
    pg_func!(PGSemaphoreTryLock);
    let sema: PGSemaphore = sema as PGSemaphore;
    let mut errStatus: c_int;

    /*
     * Note: if errStatus is -1 and errno == EINTR then it means we returned
     * from the operation prematurely because we were sent a signal.  So we
     * try and lock the semaphore again.
     */
    loop {
        errStatus = sem_trywait(PG_SEM_REF(sema));
        if !(errStatus < 0 && *errno() == EINTR) {
            break;
        }
    }

    if errStatus < 0 {
        if *errno() == EAGAIN || *errno() == EDEADLK {
            return false; /* failed to lock it */
        }
        /* Otherwise we got trouble */
        elog!(FATAL, "sem_trywait failed: %m");
    }

    true
}
