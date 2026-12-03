/*-------------------------------------------------------------------------
 *
 * sysv_sema.rs
 *	  Implement PGSemaphores using SysV semaphore facilities
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/port/sysv_sema.rs
 *
 * Ported from sysv_sema.c.  Compiled where the C is, under
 * USE_SYSV_SEMAPHORES (crate.rs).  The system's constants, types and
 * functions (semget(), semctl(), semop(), struct sembuf, union semun,
 * key_t, IPC_*, GETVAL and the others) come from the bindings of the build
 * platform's headers; #ifdef on an errno name is a cfg that pg_sys's build
 * script sets when the headers define it (manual_cfgs.h).
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_short, c_uint, c_ulong, c_ushort, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

#[cfg(EAGAIN)]
use pg_sys::EAGAIN;
#[cfg(EIDRM)]
use pg_sys::EIDRM;
#[cfg(EWOULDBLOCK)]
use pg_sys::EWOULDBLOCK;
use pg_sys::libc::{EACCES, EEXIST, EINVAL, ENOSPC, ERANGE, ESRCH, errno};
use pg_sys::*;

pg_check_decl!(PGSemaphoreShmemRequest(_));
pg_check_decl!(PGSemaphoreInit(_));
pg_check_decl!(PGSemaphoreCreate());
pg_check_decl!(PGSemaphoreReset(_));
pg_check_decl!(PGSemaphoreLock(_));
pg_check_decl!(PGSemaphoreUnlock(_));
pg_check_decl!(PGSemaphoreTryLock(_));

/*
 * storage/pg_sema.h only declares the struct; this definition shadows the
 * opaque one of the bindings, and the exported functions convert their
 * pg_sys::PGSemaphore pointers to it.
 */
#[repr(C)]
struct PGSemaphoreData {
    semId: c_int,  /* semaphore set identifier */
    semNum: c_int, /* semaphore number within set */
}

/* The C's layout, from sizeof and offsetof on the C struct (arm64). */
const _: () = assert!(size_of::<PGSemaphoreData>() == 8);
const _: () = assert!(offset_of!(PGSemaphoreData, semNum) == 4);

type PGSemaphore = *mut PGSemaphoreData;

#[cfg(not(HAVE_UNION_SEMUN))]
#[repr(C)]
#[derive(Clone, Copy)]
#[allow(non_camel_case_types)]
union semun {
    val: c_int,
    buf: *mut pg_sys::libc::semid_ds,
    array: *mut c_ushort,
}

type IpcSemaphoreKey = key_t; /* semaphore key passed to semget(2) */
type IpcSemaphoreId = c_int; /* semaphore ID returned by semget(2) */

/*
 * SEMAS_PER_SET is the number of useful semaphores in each semaphore set
 * we allocate.  It must be *less than* your kernel's SEMMSL (max semaphores
 * per set) parameter, which is often around 25.  (Less than, because we
 * allocate one extra sema in each set for identification purposes.)
 */
const SEMAS_PER_SET: c_int = 16;

const IPCProtection: c_int = 0o600; /* access/modify by user only */

const PGSemaMagic: c_int = 537; /* must be less than SEMVMX */

static mut sharedSemas: PGSemaphore = null_mut(); /* array of PGSemaphoreData in shared memory */
static mut numSharedSemas: c_int = 0; /* number of PGSemaphoreDatas used so far */
static mut maxSharedSemas: c_int = 0; /* allocated size of PGSemaphoreData array */
static mut mySemaSets: *mut IpcSemaphoreId = null_mut(); /* IDs of sema sets acquired so far */
static mut numSemaSets: c_int = 0; /* number of sema sets acquired so far */
static mut maxSemaSets: c_int = 0; /* allocated size of mySemaSets array */
static mut nextSemaKey: IpcSemaphoreKey = 0; /* next key to try using */
static mut nextSemaNumber: c_int = 0; /* next free sem num in last sema set */

/*
 * InternalIpcSemaphoreCreate
 *
 * Attempt to create a new semaphore set with the specified key.
 * Will fail (return -1) if such a set already exists.
 *
 * If we fail with a failure code other than collision-with-existing-set,
 * print out an error and abort.  Other types of errors suggest nonrecoverable
 * problems.
 *
 * Unfortunately, it's sometimes hard to tell whether errors are
 * nonrecoverable.  Our caller keeps track of whether continuing to retry
 * is sane or not; if not, we abort on failure regardless of the errno.
 */
unsafe fn InternalIpcSemaphoreCreate(
    semKey: IpcSemaphoreKey,
    numSems: c_int,
    retry_ok: bool,
) -> IpcSemaphoreId {
    pg_func!(InternalIpcSemaphoreCreate);
    let semId: c_int;

    semId = semget(semKey, numSems, IPC_CREAT | IPC_EXCL | IPCProtection);

    if semId < 0 {
        let saved_errno: c_int = *errno();

        /*
         * Fail quietly if error suggests a collision with an existing set and
         * our caller has not lost patience.
         *
         * One would expect EEXIST, given that we said IPC_EXCL, but perhaps
         * we could get a permission violation instead.  On some platforms
         * EINVAL will be reported if the existing set has too few semaphores.
         * Also, EIDRM might occur if an old set is slated for destruction but
         * not gone yet.
         *
         * EINVAL is the key reason why we need the caller-level loop limit,
         * as it can also mean that the platform's SEMMSL is less than
         * numSems, and that condition can't be fixed by trying another key.
         */
        #[cfg(EIDRM)]
        let is_eidrm: bool = saved_errno == EIDRM;
        #[cfg(not(EIDRM))]
        let is_eidrm: bool = false;
        if retry_ok
            && (saved_errno == EEXIST || saved_errno == EACCES || saved_errno == EINVAL || is_eidrm)
        {
            return -1;
        }

        /*
         * Else complain and abort
         */
        ereport!(
            FATAL,
            errmsg!("could not create semaphores: %m"),
            errdetail!(
                "Failed system call was semget(%lu, %d, 0%o).",
                semKey as c_ulong,
                numSems,
                /* an int in the C, which %o reads as unsigned */
                (IPC_CREAT | IPC_EXCL | IPCProtection) as c_uint
            ),
            if saved_errno == ENOSPC {
                errhint!(
                    "This error does *not* mean that you have run out of disk space.  It occurs when either the system limit for the maximum number of semaphore sets (SEMMNI), or the system wide maximum number of semaphores (SEMMNS), would be exceeded.  You need to raise the respective kernel parameter.  Alternatively, reduce PostgreSQL's consumption of semaphores by reducing its \"max_connections\" parameter.\nThe PostgreSQL documentation contains more information about configuring your system for PostgreSQL."
                )
            } else {
                0
            }
        );
    }

    semId
}

/*
 * Initialize a semaphore to the specified value.
 */
unsafe fn IpcSemaphoreInitialize(semId: IpcSemaphoreId, semNum: c_int, value: c_int) {
    pg_func!(IpcSemaphoreInitialize);
    let mut semun: semun = core::mem::zeroed(); /* uninitialized in the C */

    semun.val = value;
    if semctl(semId, semNum, SETVAL, semun) < 0 {
        let saved_errno: c_int = *errno();

        ereport!(
            FATAL,
            errmsg_internal!(
                "semctl(%d, %d, SETVAL, %d) failed: %m",
                semId,
                semNum,
                value
            ),
            if saved_errno == ERANGE {
                errhint!(
                    "You possibly need to raise your kernel's SEMVMX value to be at least %d.  Look into the PostgreSQL documentation for details.",
                    value
                )
            } else {
                0
            }
        );
    }
}

/*
 * IpcSemaphoreKill(semId)	- removes a semaphore set
 */
unsafe fn IpcSemaphoreKill(semId: IpcSemaphoreId) {
    pg_func!(IpcSemaphoreKill);
    let mut semun: semun = core::mem::zeroed(); /* uninitialized in the C */

    semun.val = 0; /* unused, but keep compiler quiet */

    if semctl(semId, 0, IPC_RMID, semun) < 0 {
        elog!(LOG, "semctl(%d, 0, IPC_RMID, ...) failed: %m", semId);
    }
}

/* Get the current value (semval) of the semaphore */
unsafe fn IpcSemaphoreGetValue(semId: IpcSemaphoreId, semNum: c_int) -> c_int {
    let mut dummy: semun = core::mem::zeroed(); /* for Solaris */
    /* uninitialized in the C */

    dummy.val = 0; /* unused */

    semctl(semId, semNum, GETVAL, dummy)
}

/* Get the PID of the last process to do semop() on the semaphore */
unsafe fn IpcSemaphoreGetLastPID(semId: IpcSemaphoreId, semNum: c_int) -> pid_t {
    let mut dummy: semun = core::mem::zeroed(); /* for Solaris */
    /* uninitialized in the C */

    dummy.val = 0; /* unused */

    semctl(semId, semNum, GETPID, dummy) as pid_t
}

/*
 * Create a semaphore set with the given number of useful semaphores
 * (an additional sema is actually allocated to serve as identifier).
 * Dead Postgres sema sets are recycled if found, but we do not fail
 * upon collision with non-Postgres sema sets.
 *
 * The idea here is to detect and re-use keys that may have been assigned
 * by a crashed postmaster or backend.
 */
unsafe fn IpcSemaphoreCreate(numSems: c_int) -> IpcSemaphoreId {
    let mut num_tries: c_int = 0;
    let mut semId: IpcSemaphoreId;
    let mut semun: semun = core::mem::zeroed(); /* uninitialized in the C */
    let mut mysema: PGSemaphoreData = core::mem::zeroed(); /* uninitialized in the C */

    /*
     * Loop till we find a free IPC key
     *
     * for (nextSemaKey++;; nextSemaKey++, num_tries++): the step is written
     * out before each "continue".  nextSemaKey is seeded from an inode
     * number and wraps as the C's int does; num_tries stays below about a
     * thousand, since from then on InternalIpcSemaphoreCreate() reports
     * every failure.
     */
    nextSemaKey = nextSemaKey.wrapping_add(1);
    loop {
        let creatorPID: pid_t;

        /*
         * Try to create new semaphore set.  Give up after trying 1000
         * distinct IPC keys.
         */
        semId = InternalIpcSemaphoreCreate(nextSemaKey, numSems + 1, num_tries < 1000);
        if semId >= 0 {
            break; /* successful create */
        }

        /* See if it looks to be leftover from a dead Postgres process */
        semId = semget(nextSemaKey, numSems + 1, 0);
        if semId < 0 {
            /* failed: must be some other app's */
            nextSemaKey = nextSemaKey.wrapping_add(1);
            num_tries += 1;
            continue;
        }
        if IpcSemaphoreGetValue(semId, numSems) != PGSemaMagic {
            /* sema belongs to a non-Postgres app */
            nextSemaKey = nextSemaKey.wrapping_add(1);
            num_tries += 1;
            continue;
        }

        /*
         * If the creator PID is my own PID or does not belong to any extant
         * process, it's safe to zap it.
         */
        creatorPID = IpcSemaphoreGetLastPID(semId, numSems);
        if creatorPID <= 0 {
            /* oops, GETPID failed */
            nextSemaKey = nextSemaKey.wrapping_add(1);
            num_tries += 1;
            continue;
        }
        if creatorPID != getpid() {
            if kill(creatorPID, 0) == 0 || *errno() != ESRCH {
                /* sema belongs to a live process */
                nextSemaKey = nextSemaKey.wrapping_add(1);
                num_tries += 1;
                continue;
            }
        }

        /*
         * The sema set appears to be from a dead Postgres process, or from a
         * previous cycle of life in this same process.  Zap it, if possible.
         * This probably shouldn't fail, but if it does, assume the sema set
         * belongs to someone else after all, and continue quietly.
         */
        semun.val = 0; /* unused, but keep compiler quiet */
        if semctl(semId, 0, IPC_RMID, semun) < 0 {
            nextSemaKey = nextSemaKey.wrapping_add(1);
            num_tries += 1;
            continue;
        }

        /*
         * Now try again to create the sema set.
         */
        semId = InternalIpcSemaphoreCreate(nextSemaKey, numSems + 1, true);
        if semId >= 0 {
            break; /* successful create */
        }

        /*
         * Can only get here if some other process managed to create the same
         * sema key before we did.  Let him have that one, loop around to try
         * next key.
         */
        nextSemaKey = nextSemaKey.wrapping_add(1);
        num_tries += 1;
    }

    /*
     * OK, we created a new sema set.  Mark it as created by this process. We
     * do this by setting the spare semaphore to PGSemaMagic-1 and then
     * incrementing it with semop().  That leaves it with value PGSemaMagic
     * and sempid referencing this process.
     */
    IpcSemaphoreInitialize(semId, numSems, PGSemaMagic - 1);
    mysema.semId = semId;
    mysema.semNum = numSems;
    PGSemaphoreUnlock(&raw mut mysema as pg_sys::PGSemaphore);

    semId
}

/*
 * Request shared memory needed for semaphores
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PGSemaphoreShmemRequest(maxSemas: c_int) {
    /* Need a PGSemaphoreData per semaphore */
    ShmemRequestStruct!(
        name: c"Semaphores".as_ptr(),
        size: mul_size(maxSemas as Size, size_of::<PGSemaphoreData>()) as isize,
        ptr: &raw mut sharedSemas as *mut *mut c_void,
    );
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
 * In the SysV implementation, we acquire semaphore sets on-demand; the
 * maxSemas parameter is just used to size the arrays.  There is an array
 * of PGSemaphoreData structs in shared memory, and a postmaster-local array
 * with one entry per SysV semaphore set, which we use for releasing the
 * semaphore sets when done.  (This design ensures that postmaster shutdown
 * doesn't rely on the contents of shared memory, which a failed backend might
 * have clobbered.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PGSemaphoreInit(maxSemas: c_int) {
    pg_func!(PGSemaphoreInit);
    let mut statbuf: MaybeUninit<stat> = MaybeUninit::uninit();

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

    numSharedSemas = 0;
    maxSharedSemas = maxSemas;

    /* maxSemas comes from the GUCs: computed in int, as the C does */
    maxSemaSets = maxSemas.wrapping_add(SEMAS_PER_SET).wrapping_sub(1) / SEMAS_PER_SET;
    mySemaSets = malloc((maxSemaSets as usize).wrapping_mul(size_of::<IpcSemaphoreId>()) as _)
        as *mut IpcSemaphoreId;
    if mySemaSets.is_null() {
        elog!(PANIC, "out of memory");
    }
    numSemaSets = 0;
    nextSemaKey = (*statbuf.as_ptr()).st_ino as IpcSemaphoreKey;
    nextSemaNumber = SEMAS_PER_SET; /* force sema set alloc on 1st call */

    on_shmem_exit(Some(ReleaseSemaphores), 0 as Datum);
}

/*
 * Release semaphores at shutdown or shmem reinitialization
 *
 * (called as an on_shmem_exit callback, hence funny argument list)
 */
unsafe extern "C" fn ReleaseSemaphores(_status: c_int, _arg: Datum) {
    let mut i: c_int;

    i = 0;
    while i < numSemaSets {
        IpcSemaphoreKill(*mySemaSets.offset(i as isize));
        i += 1;
    }
    free(mySemaSets as *mut c_void);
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

    /* Can't do this in a backend, because static state is postmaster's */
    Assert!(!IsUnderPostmaster);

    if nextSemaNumber >= SEMAS_PER_SET {
        /* Time to allocate another semaphore set */
        if numSemaSets >= maxSemaSets {
            elog!(PANIC, "too many semaphores created");
        }
        *mySemaSets.offset(numSemaSets as isize) = IpcSemaphoreCreate(SEMAS_PER_SET);
        numSemaSets += 1;
        nextSemaNumber = 0;
    }
    /* Use the next shared PGSemaphoreData */
    if numSharedSemas >= maxSharedSemas {
        elog!(PANIC, "too many semaphores created");
    }
    sema = sharedSemas.offset(numSharedSemas as isize);
    numSharedSemas += 1;
    /* Assign the next free semaphore in the current set */
    (*sema).semId = *mySemaSets.offset((numSemaSets - 1) as isize);
    (*sema).semNum = nextSemaNumber;
    nextSemaNumber += 1;
    /* Initialize it to count 1 */
    IpcSemaphoreInitialize((*sema).semId, (*sema).semNum, 1);

    sema as pg_sys::PGSemaphore
}

/*
 * PGSemaphoreReset
 *
 * Reset a previously-initialized PGSemaphore to have count 0
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PGSemaphoreReset(sema: pg_sys::PGSemaphore) {
    let sema: PGSemaphore = sema as PGSemaphore;

    IpcSemaphoreInitialize((*sema).semId, (*sema).semNum, 0);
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
    let mut sops: sembuf = core::mem::zeroed(); /* uninitialized in the C */

    sops.sem_op = -1; /* decrement */
    sops.sem_flg = 0;
    sops.sem_num = (*sema).semNum as c_ushort;

    /*
     * Note: if errStatus is -1 and errno == EINTR then it means we returned
     * from the operation prematurely because we were sent a signal.  So we
     * try and lock the semaphore again.
     *
     * We used to check interrupts here, but that required servicing
     * interrupts directly from signal handlers. Which is hard to do safely
     * and portably.
     */
    loop {
        errStatus = semop((*sema).semId, &raw mut sops, 1);
        if !(errStatus < 0 && *errno() == EINTR) {
            break;
        }
    }

    if errStatus < 0 {
        elog!(FATAL, "semop(id=%d) failed: %m", (*sema).semId);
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
    let mut sops: sembuf = core::mem::zeroed(); /* uninitialized in the C */

    sops.sem_op = 1; /* increment */
    sops.sem_flg = 0;
    sops.sem_num = (*sema).semNum as c_ushort;

    /*
     * Note: if errStatus is -1 and errno == EINTR then it means we returned
     * from the operation prematurely because we were sent a signal.  So we
     * try and unlock the semaphore again. Not clear this can really happen,
     * but might as well cope.
     */
    loop {
        errStatus = semop((*sema).semId, &raw mut sops, 1);
        if !(errStatus < 0 && *errno() == EINTR) {
            break;
        }
    }

    if errStatus < 0 {
        elog!(FATAL, "semop(id=%d) failed: %m", (*sema).semId);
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
    let mut sops: sembuf = core::mem::zeroed(); /* uninitialized in the C */

    sops.sem_op = -1; /* decrement */
    sops.sem_flg = IPC_NOWAIT as c_short; /* but don't block */
    sops.sem_num = (*sema).semNum as c_ushort;

    /*
     * Note: if errStatus is -1 and errno == EINTR then it means we returned
     * from the operation prematurely because we were sent a signal.  So we
     * try and lock the semaphore again.
     */
    loop {
        errStatus = semop((*sema).semId, &raw mut sops, 1);
        if !(errStatus < 0 && *errno() == EINTR) {
            break;
        }
    }

    if errStatus < 0 {
        /* Expect EAGAIN or EWOULDBLOCK (platform-dependent) */
        #[cfg(EAGAIN)]
        if *errno() == EAGAIN {
            return false; /* failed to lock it */
        }
        /*
         * #if defined(EWOULDBLOCK) && (!defined(EAGAIN) || (EWOULDBLOCK != EAGAIN)):
         * the comparison of the two values is a constant here.
         */
        #[cfg(all(EWOULDBLOCK, not(EAGAIN)))]
        if *errno() == EWOULDBLOCK {
            return false; /* failed to lock it */
        }
        #[cfg(all(EWOULDBLOCK, EAGAIN))]
        if EWOULDBLOCK != EAGAIN && *errno() == EWOULDBLOCK {
            return false; /* failed to lock it */
        }
        /* Otherwise we got trouble */
        elog!(FATAL, "semop(id=%d) failed: %m", (*sema).semId);
    }

    true
}
