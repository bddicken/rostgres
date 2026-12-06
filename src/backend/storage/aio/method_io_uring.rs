/*-------------------------------------------------------------------------
 *
 * method_io_uring.rs
 *    AIO - perform AIO using Linux' io_uring
 *
 * For now we create one io_uring instance for each backend. These io_uring
 * instances have to be created in postmaster, during startup, to allow other
 * backends to process IO completions, if the issuing backend is currently
 * busy doing other things. Other backends may not use another backend's
 * io_uring instance to submit IO, that'd require additional locking that
 * would likely be harmful for performance.
 *
 * We likely will want to introduce a backend-local io_uring instance in the
 * future, e.g. for FE/BE network IO.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *    src/backend/storage/aio/method_io_uring.rs
 *
 * Ported from method_io_uring.c.  The whole C file is under
 * `#ifdef IOMETHOD_IO_URING_ENABLED`, which storage/aio.h defines when
 * USE_LIBURING is defined and EXEC_BACKEND is not; the module is compiled
 * under the same cfg (crate.rs), so without it the crate has nothing of
 * this file, as the C's object file has nothing.
 *
 * liburing's library functions come from the bindings of <liburing.h>
 * (system_headers.h); its static inline functions (io_uring_get_sqe(),
 * io_uring_cq_ready(), io_uring_cqe_seen(), the io_uring_prep_ and
 * io_uring_sqe_set_ helpers) have twins in pg_sys's include/liburing.rs.
 * `#if defined(HAVE_IO_URING_QUEUE_INIT_MEM) && defined(IORING_SETUP_NO_MMAP)`
 * is `cfg(all(HAVE_IO_URING_QUEUE_INIT_MEM, IORING_SETUP_NO_MMAP))`; the
 * first is pg_config.h's, the second <liburing.h>'s (manual_cfgs.h).
 *
 * pgaio_uring_drain_locked() pushes errcallback onto error_context_stack
 * and then writes its .arg while error reporting may read it; after the
 * push every access goes through errcallback_p, the pointer that was
 * pushed.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{offset_of, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::{_SC_PAGESIZE, EPERM, MAP_FAILED, errno};
use pg_sys::*;

/* number of completions processed at once */
const PGAIO_MAX_LOCAL_COMPLETED_IO: c_int = 32;

/*
 * Entry points for IoMethodOps.
 *
 * static void pgaio_uring_shmem_request(void *arg);
 * static void pgaio_uring_shmem_init(void *arg);
 * static void pgaio_uring_init_backend(void);
 * static int	pgaio_uring_submit(uint16 num_staged_ios, PgAioHandle **staged_ios);
 * static void pgaio_uring_wait_one(PgAioHandle *ioh, uint64 ref_generation);
 * static void pgaio_uring_check_one(PgAioHandle *ioh, uint64 ref_generation);
 */

/*
 * helper functions
 *
 * static void pgaio_uring_sq_from_io(PgAioHandle *ioh, struct io_uring_sqe *sqe);
 */

/* the members the C's designated initializers leave out are NULL, zero, false */
#[unsafe(no_mangle)]
pub static pgaio_uring_ops: IoMethodOps = IoMethodOps {
    /*
     * While io_uring mostly is OK with FDs getting closed while the IO is in
     * flight, that is not true for IOs submitted with IOSQE_ASYNC.
     *
     * See
     * https://postgr.es/m/5ons2rtmwarqqhhexb3dnqulw5rjgwgoct57vpdau4rujlrffj%403fls6d2mkiwc
     */
    wait_on_fd_before_close: true,

    shmem_callbacks: ShmemCallbacks {
        flags: 0,
        request_fn: Some(pgaio_uring_shmem_request),
        init_fn: Some(pgaio_uring_shmem_init),
        attach_fn: None,
        opaque_arg: null_mut(),
    },
    init_backend: Some(pgaio_uring_init_backend),

    needs_synchronous_execution: None,
    submit: Some(pgaio_uring_submit),
    wait_one: Some(pgaio_uring_wait_one),
    check_one: Some(pgaio_uring_check_one),
};

/* the variable has the type storage/aio_internal.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const IoMethodOps; 2] = [
            &raw const pg_sys::pgaio_uring_ops,
            &raw const pgaio_uring_ops,
        ];
    }
};

/*
 * Per-backend state when using io_method=io_uring
 */
#[repr(C, align(128))]
struct PgAioUringContext {
    /*
     * Align the whole struct to a cacheline boundary, to prevent false
     * sharing between completion_lock and prior backend's io_uring_ring.
     */
    /* alignas(PG_CACHE_LINE_SIZE): align(128) above */

    /*
     * Multiple backends can process completions for this backend's io_uring
     * instance (e.g. when the backend issuing IO is busy doing something
     * else).  To make that safe we have to ensure that only a single backend
     * gets io completions from the io_uring instance at a time.
     */
    completion_lock: LWLock,

    io_uring_ring: io_uring,
}

const _: () = assert!(PG_CACHE_LINE_SIZE == 128);
/*
 * The C's layout (sizeof, alignof and offsetof on the C struct, gcc 14.2
 * and liburing 2.9 on arm64 Linux; by arithmetic the same on x86-64).
 */
const _: () = assert!(size_of::<PgAioUringContext>() == 256);
const _: () = assert!(core::mem::align_of::<PgAioUringContext>() == 128);
const _: () = assert!(offset_of!(PgAioUringContext, completion_lock) == 0);
const _: () = assert!(offset_of!(PgAioUringContext, io_uring_ring) == 16);

/*
 * Information about the capabilities that io_uring has.
 *
 * Depending on liburing and kernel version different features are
 * supported. At least for the kernel a kernel version check does not suffice
 * as various vendors do backport features to older kernels :(.
 */
#[repr(C)]
struct PgAioUringCaps {
    checked: bool,
    /* -1 if io_uring_queue_init_mem() is unsupported */
    mem_init_size: c_int,
}

/* PgAioUringContexts for all backends */
static mut pgaio_uring_contexts: *mut PgAioUringContext = null_mut();

/* the current backend's context */
static mut pgaio_my_uring_context: *mut PgAioUringContext = null_mut();

static mut pgaio_uring_caps: PgAioUringCaps = PgAioUringCaps {
    checked: false,
    mem_init_size: -1,
};

unsafe fn pgaio_uring_procs() -> uint32 {
    /*
     * We can subtract MAX_IO_WORKERS here as io workers are never used at the
     * same time as io_method=io_uring.
     */
    MaxBackends
        .wrapping_add(NUM_AUXILIARY_PROCS)
        .wrapping_sub(MAX_IO_WORKERS) as uint32
}

/*
 * Initializes pgaio_uring_caps, unless that's already done.
 */
unsafe fn pgaio_uring_check_capabilities() {
    pg_func!(pgaio_uring_check_capabilities);
    if pgaio_uring_caps.checked {
        return;
    }

    /*
     * By default io_uring creates a shared memory mapping for each io_uring
     * instance, leading to a large number of memory mappings. Unfortunately a
     * large number of memory mappings slows things down, backend exit is
     * particularly affected.  To address that, newer kernels (6.5) support
     * using user-provided memory for the memory, by putting the relevant
     * memory into shared memory we don't need any additional mappings.
     *
     * To know whether this is supported, we unfortunately need to probe the
     * kernel by trying to create a ring with userspace-provided memory. This
     * also has a secondary benefit: We can determine precisely how much
     * memory we need for each io_uring instance.
     */
    #[cfg(all(HAVE_IO_URING_QUEUE_INIT_MEM, IORING_SETUP_NO_MMAP))]
    {
        let mut test_ring: io_uring = zeroed(); /* uninitialized in the C */
        let mut ring_size: usize;
        let ring_ptr: *mut c_void;
        let mut p: io_uring_params = zeroed(); /* = {0} */
        let ret: c_int;

        /*
         * Liburing does not yet provide an API to query how much memory a
         * ring will need. So we over-estimate it here. As the memory is freed
         * just below that's small temporary waste of memory.
         *
         * 1MB is more than enough for rings within io_max_concurrency's
         * range.
         */
        ring_size = 1024 * 1024;

        /*
         * Hard to believe a system exists where 1MB would not be a multiple
         * of the page size. But it's cheap to ensure...
         */
        /* size_t % long: the long is converted to size_t */
        ring_size -= ring_size % sysconf(_SC_PAGESIZE) as usize;

        ring_ptr = mmap(
            null_mut(),
            ring_size,
            PROT_READ | PROT_WRITE,
            MAP_SHARED | MAP_ANONYMOUS,
            -1,
            0,
        );
        if ring_ptr == MAP_FAILED {
            elog!(
                ERROR,
                "mmap(%zu) to determine io_uring_queue_init_mem() support failed: %m",
                ring_size
            );
        }

        ret = io_uring_queue_init_mem(
            io_max_concurrency as c_uint,
            &raw mut test_ring,
            &raw mut p,
            ring_ptr,
            ring_size,
        );
        if ret > 0 {
            pgaio_uring_caps.mem_init_size = ret;

            elog!(
                DEBUG1,
                "can use combined memory mapping for io_uring, each ring needs %d bytes",
                ret
            );

            /* clean up the created ring, it was just for a test */
            io_uring_queue_exit(&raw mut test_ring);
        } else {
            /*
             * There are different reasons for ring creation to fail, but it's
             * ok to treat that just as io_uring_queue_init_mem() not being
             * supported. We'll report a more detailed error in
             * pgaio_uring_shmem_init().
             */
            *errno() = ret.wrapping_neg();
            elog!(
                DEBUG1,
                "cannot use combined memory mapping for io_uring, ring creation failed: %m"
            );
        }

        if munmap(ring_ptr, ring_size) != 0 {
            elog!(ERROR, "munmap() failed: %m");
        }
    }
    #[cfg(not(all(HAVE_IO_URING_QUEUE_INIT_MEM, IORING_SETUP_NO_MMAP)))]
    {
        elog!(
            DEBUG1,
            "can't use combined memory mapping for io_uring, kernel or liburing too old"
        );
    }

    pgaio_uring_caps.checked = true;
}

/*
 * Memory for all PgAioUringContext instances
 */
unsafe fn pgaio_uring_context_shmem_size() -> usize {
    mul_size(pgaio_uring_procs() as Size, size_of::<PgAioUringContext>())
}

/*
 * Memory for the combined memory used by io_uring instances. Returns 0 if
 * that is not supported by kernel/liburing.
 */
unsafe fn pgaio_uring_ring_shmem_size() -> usize {
    let mut sz: usize = 0;

    if pgaio_uring_caps.mem_init_size > 0 {
        /*
         * Memory for rings needs to be allocated to the page boundary,
         * reserve space. Luckily it does not need to be aligned to hugepage
         * boundaries, even if huge pages are used.
         */
        sz = add_size(sz, sysconf(_SC_PAGESIZE) as Size);
        sz = add_size(
            sz,
            mul_size(
                pgaio_uring_procs() as Size,
                pgaio_uring_caps.mem_init_size as Size,
            ),
        );
    }

    sz
}

unsafe fn pgaio_uring_shmem_size() -> usize {
    let mut sz: usize;

    sz = pgaio_uring_context_shmem_size();
    sz = add_size(sz, pgaio_uring_ring_shmem_size());

    sz
}

unsafe extern "C" fn pgaio_uring_shmem_request(_arg: *mut c_void) {
    /*
     * Kernel and liburing support for various features influences how much
     * shmem we need, perform the necessary checks.
     */
    pgaio_uring_check_capabilities();

    /* the size_t is converted to the field's ssize_t */
    ShmemRequestStruct!(
        name: c"AioUringContext".as_ptr(),
        size: pgaio_uring_shmem_size() as isize,
        ptr: &raw mut pgaio_uring_contexts as *mut *mut c_void,
    );
}

/*
 * on_shmem_exit() callback that releases the io_uring instances created by
 * pgaio_uring_shmem_init().  Besides process exit, this is called when the
 * postmaster reinitializes shared memory after a backend crash.
 */
unsafe extern "C" fn pgaio_uring_cleanup(_code: c_int, _arg: Datum) {
    let TotalProcs: c_int = pgaio_uring_procs() as c_int;

    Assert!(!IsUnderPostmaster);
    Assert!(!pgaio_uring_contexts.is_null());

    let mut i: c_int = 0;
    while i < TotalProcs {
        io_uring_queue_exit(&raw mut (*pgaio_uring_contexts.offset(i as isize)).io_uring_ring);
        i += 1;
    }

    pgaio_uring_contexts = null_mut();
}

/* shmem: the C does not read it after its last += either */
#[allow(unused_assignments)]
unsafe extern "C" fn pgaio_uring_shmem_init(_arg: *mut c_void) {
    pg_func!(pgaio_uring_shmem_init);
    let TotalProcs: c_int = pgaio_uring_procs() as c_int;
    let mut shmem: *mut c_char;
    #[allow(unused_mut)]
    let mut ring_mem_remain: usize = 0;
    #[allow(unused_mut)]
    let mut ring_mem_next: *mut c_char = null_mut();

    /*
     * We allocate memory for all PgAioUringContext instances and, if
     * supported, the memory required for each of the io_uring instances, in
     * one combined allocation.
     *
     * pgaio_uring_contexts is already set to the base of the allocation.
     */
    shmem = pgaio_uring_contexts as *mut c_char;
    shmem = shmem.wrapping_add(pgaio_uring_context_shmem_size());

    /* if supported, handle memory alignment / sizing for io_uring memory */
    if pgaio_uring_caps.mem_init_size > 0 {
        ring_mem_remain = pgaio_uring_ring_shmem_size();
        ring_mem_next = shmem;

        /* align to page boundary, see also pgaio_uring_ring_shmem_size() */
        ring_mem_next =
            TYPEALIGN(sysconf(_SC_PAGESIZE) as usize, ring_mem_next as usize) as *mut c_char;

        /* account for alignment */
        /*
         * ring_mem_next - shmem is a ptrdiff_t; size_t -= ptrdiff_t converts
         * it to size_t.  ring_mem_next came from an integer (TYPEALIGN), so
         * the difference is taken on the addresses.
         */
        ring_mem_remain =
            ring_mem_remain.wrapping_sub((ring_mem_next as usize).wrapping_sub(shmem as usize));
        shmem = shmem.wrapping_add((ring_mem_next as usize).wrapping_sub(shmem as usize));

        shmem = shmem.wrapping_add(ring_mem_remain);
    }

    let mut contextno: c_int = 0;
    while contextno < TotalProcs {
        let context: *mut PgAioUringContext = pgaio_uring_contexts.offset(contextno as isize);
        let ret: c_int;

        /*
         * Right now a high TotalProcs will cause problems in two ways:
         *
         * - RLIMIT_NOFILE needs to be big enough to allow all
         * io_uring_queue_init() calls to succeed.
         *
         * - RLIMIT_NOFILE needs to be big enough to still have enough file
         * descriptors to satisfy set_max_safe_fds() left over. Or, even
         * better, have max_files_per_process left over FDs.
         *
         * We probably should adjust the soft RLIMIT_NOFILE to ensure that.
         *
         *
         * XXX: Newer versions of io_uring support sharing the workers that
         * execute some asynchronous IOs between io_uring instances. It might
         * be worth using that - also need to evaluate if that causes
         * noticeable additional contention?
         */

        /*
         * If supported (c.f. pgaio_uring_check_capabilities()), create ring
         * with its data in shared memory. Otherwise fall back io_uring
         * creating a memory mapping for each ring.
         */
        #[cfg(all(HAVE_IO_URING_QUEUE_INIT_MEM, IORING_SETUP_NO_MMAP))]
        {
            if pgaio_uring_caps.mem_init_size > 0 {
                let mut p: io_uring_params = zeroed(); /* = {0} */

                ret = io_uring_queue_init_mem(
                    io_max_concurrency as c_uint,
                    &raw mut (*context).io_uring_ring,
                    &raw mut p,
                    ring_mem_next as *mut c_void,
                    ring_mem_remain,
                );

                /* size_t -= int and char * += int: a negative ret wraps, as in the C */
                ring_mem_remain = ring_mem_remain.wrapping_sub(ret as usize);
                ring_mem_next = ring_mem_next.wrapping_offset(ret as isize);
            } else {
                ret = io_uring_queue_init(
                    io_max_concurrency as c_uint,
                    &raw mut (*context).io_uring_ring,
                    0,
                );
            }
        }
        #[cfg(not(all(HAVE_IO_URING_QUEUE_INIT_MEM, IORING_SETUP_NO_MMAP)))]
        {
            ret = io_uring_queue_init(
                io_max_concurrency as c_uint,
                &raw mut (*context).io_uring_ring,
                0,
            );
        }

        if ret < 0 {
            let mut hint: *mut c_char = null_mut();
            let mut err: c_int = ERRCODE_INTERNAL_ERROR;

            /* add hints for some failures that errno explains sufficiently */
            if ret.wrapping_neg() == EPERM {
                err = ERRCODE_INSUFFICIENT_PRIVILEGE;
                hint = gettext(
                    c"Check if io_uring is disabled via /proc/sys/kernel/io_uring_disabled."
                        .as_ptr(),
                );
            } else if ret.wrapping_neg() == EMFILE {
                err = ERRCODE_INSUFFICIENT_RESOURCES;
                hint = psprintf!(
                    _("Consider increasing \"ulimit -n\" to at least %d."),
                    TotalProcs.wrapping_add(max_files_per_process)
                );
            } else if ret.wrapping_neg() == ENOSYS {
                err = ERRCODE_FEATURE_NOT_SUPPORTED;
                hint = gettext(c"The kernel does not support io_uring.".as_ptr());
            }

            /* update errno to allow %m to work */
            *errno() = ret.wrapping_neg();

            ereport!(
                ERROR,
                errcode(err),
                errmsg!("could not setup io_uring queue: %m"),
                if !hint.is_null() {
                    errhint!("%s", hint)
                } else {
                    0
                }
            );
        }

        LWLockInitialize(
            &raw mut (*context).completion_lock,
            LWTRANCHE_AIO_URING_COMPLETION as c_int,
        );
        contextno += 1;
    }

    on_shmem_exit(Some(pgaio_uring_cleanup), 0 as Datum);
}

unsafe extern "C" fn pgaio_uring_init_backend() {
    Assert!((MyProcNumber as uint32) < pgaio_uring_procs());

    pgaio_my_uring_context = pgaio_uring_contexts.offset(MyProcNumber as isize);
}

unsafe extern "C" fn pgaio_uring_submit(
    num_staged_ios: uint16,
    staged_ios: *mut *mut PgAioHandle,
) -> c_int {
    pg_func!(pgaio_uring_submit);
    let uring_instance: *mut io_uring = &raw mut (*pgaio_my_uring_context).io_uring_ring;

    Assert!(num_staged_ios as c_int <= PGAIO_SUBMIT_BATCH_SIZE as c_int);

    let mut i: c_int = 0;
    while i < num_staged_ios as c_int {
        let ioh: *mut PgAioHandle = *staged_ios.offset(i as isize);
        let sqe: *mut io_uring_sqe;

        sqe = io_uring_get_sqe(uring_instance);

        if sqe.is_null() {
            elog!(ERROR, "io_uring submission queue is unexpectedly full");
        }

        pgaio_io_prepare_submit(ioh);
        pgaio_uring_sq_from_io(ioh, sqe);
        i += 1;
    }

    loop {
        let ret: c_int;

        pgstat_report_wait_start(WAIT_EVENT_AIO_IO_URING_SUBMIT);
        ret = io_uring_submit(uring_instance);
        pgstat_report_wait_end();

        if ret == -EINTR {
            pgaio_debug!(
                DEBUG3,
                "aio method uring: submit EINTR, nios: %d",
                num_staged_ios as c_int
            );
        } else if ret < 0 {
            /*
             * The io_uring_enter() manpage suggests that the appropriate
             * reaction to EAGAIN is:
             *
             * "The application should wait for some completions and try
             * again"
             *
             * However, it seems unlikely that that would help in our case, as
             * we apply a low limit to the number of outstanding IOs and thus
             * also outstanding completions, making it unlikely that we'd get
             * EAGAIN while the OS is in good working order.
             *
             * Additionally, it would be problematic to just wait here, our
             * caller might hold critical locks. It'd possibly lead to
             * delaying the crash-restart that seems likely to occur when the
             * kernel is under such heavy memory pressure.
             *
             * Update errno to allow %m to work.
             */
            *errno() = ret.wrapping_neg();
            elog!(PANIC, "io_uring submit failed: %m");
        } else if ret != num_staged_ios as c_int {
            /* likely unreachable, but if it is, we would need to re-submit */
            elog!(
                PANIC,
                "io_uring submit submitted only %d of %d",
                ret,
                num_staged_ios as c_int
            );
        } else {
            pgaio_debug!(
                DEBUG4,
                "aio method uring: submitted %d IOs",
                num_staged_ios as c_int
            );
            break;
        }
    }

    num_staged_ios as c_int
}

unsafe extern "C" fn pgaio_uring_completion_error_callback(arg: *mut c_void) {
    let owner: ProcNumber;
    let owner_proc: *mut PGPROC;
    let owner_pid: int32;
    let ioh: *mut PgAioHandle = arg as *mut PgAioHandle;

    if ioh.is_null() {
        return;
    }

    /* No need for context if a backend is completing the IO for itself */
    if (*ioh).owner_procno == MyProcNumber {
        return;
    }

    owner = (*ioh).owner_procno;
    owner_proc = GetPGProcByNumber(owner);
    owner_pid = (*owner_proc).pid;

    errcontext!("completing I/O on behalf of process %d", owner_pid);
}

unsafe fn pgaio_uring_drain_locked(context: *mut PgAioUringContext) {
    pg_func!(pgaio_uring_drain_locked);
    let mut ready: c_int;
    let orig_ready: c_int;
    let mut errcallback: ErrorContextCallback = zeroed(); /* = {0} */
    let errcallback_p: *mut ErrorContextCallback = &raw mut errcallback;

    Assert!(LWLockHeldByMeInMode(
        &raw mut (*context).completion_lock,
        LW_EXCLUSIVE
    ));

    (*errcallback_p).callback = Some(pgaio_uring_completion_error_callback);
    (*errcallback_p).previous = error_context_stack;
    error_context_stack = errcallback_p;

    /*
     * Don't drain more events than available right now. Otherwise it's
     * plausible that one backend could get stuck, for a while, receiving CQEs
     * without actually processing them.
     */
    /* orig_ready = ready = io_uring_cq_ready(...): the unsigned is converted to int */
    ready = io_uring_cq_ready(&raw const (*context).io_uring_ring) as c_int;
    orig_ready = ready;

    while ready > 0 {
        let mut cqes: [*mut io_uring_cqe; PGAIO_MAX_LOCAL_COMPLETED_IO as usize] =
            [null_mut(); PGAIO_MAX_LOCAL_COMPLETED_IO as usize]; /* uninitialized in the C */
        let ncqes: uint32;

        START_CRIT_SECTION();
        ncqes = io_uring_peek_batch_cqe(
            &raw mut (*context).io_uring_ring,
            cqes.as_mut_ptr(),
            Min(PGAIO_MAX_LOCAL_COMPLETED_IO, ready) as c_uint,
        );
        /* uint32 <= int: the int is converted to unsigned */
        Assert!(ncqes <= ready as uint32);

        /* int -= uint32: computed in unsigned, converted back to int */
        ready = (ready as uint32).wrapping_sub(ncqes) as c_int;

        let mut i: c_int = 0;
        /* int < uint32: the int is converted to unsigned */
        while (i as uint32) < ncqes {
            let cqe: *mut io_uring_cqe = cqes[i as usize];
            let ioh: *mut PgAioHandle = io_uring_cqe_get_data(cqe) as *mut PgAioHandle;
            let result: c_int = (*cqe).res;

            (*errcallback_p).arg = ioh as *mut c_void;

            io_uring_cqe_seen(&raw mut (*context).io_uring_ring, cqe);

            pgaio_io_process_completion(ioh, result);
            (*errcallback_p).arg = null_mut();
            i += 1;
        }

        END_CRIT_SECTION();

        /* the C passes the two unsigned values to %d */
        pgaio_debug!(
            DEBUG3,
            "drained %d/%d, now expecting %d",
            ncqes as c_int,
            orig_ready,
            io_uring_cq_ready(&raw const (*context).io_uring_ring) as c_int
        );
    }

    error_context_stack = (*errcallback_p).previous;
}

unsafe extern "C" fn pgaio_uring_wait_one(ioh: *mut PgAioHandle, ref_generation: uint64) {
    pg_func!(pgaio_uring_wait_one);
    let mut state: PgAioHandleState = 0; /* uninitialized in the C */
    let owner_procno: ProcNumber = (*ioh).owner_procno;
    let owner_context: *mut PgAioUringContext = pgaio_uring_contexts.offset(owner_procno as isize);
    let mut expect_cqe: bool;
    let mut waited: c_int = 0;

    /*
     * XXX: It would be nice to have a smarter locking scheme, nearly all the
     * time the backend owning the ring will consume the completions, making
     * the locking unnecessarily expensive.
     */
    LWLockAcquire(&raw mut (*owner_context).completion_lock, LW_EXCLUSIVE);

    loop {
        pgaio_debug_io!(
            DEBUG3,
            ioh,
            "io %-10d|op %-5s|target %-4s|state %-16s: wait_one io_gen: %llu, ref_gen: %llu, cycle %d",
            (*ioh).generation,
            ref_generation,
            waited
        );

        if pgaio_io_was_recycled(ioh, ref_generation, &raw mut state) || state != PGAIO_HS_SUBMITTED
        {
            /* the IO was completed by another backend */
            break;
        } else if io_uring_cq_ready(&raw const (*owner_context).io_uring_ring) != 0 {
            /* no need to wait in the kernel, io_uring has a completion */
            expect_cqe = true;
        } else {
            let ret: c_int;
            let mut cqes: *mut io_uring_cqe = null_mut(); /* uninitialized in the C */

            /* need to wait in the kernel */
            pgstat_report_wait_start(WAIT_EVENT_AIO_IO_URING_EXECUTION);
            ret = io_uring_wait_cqes(
                &raw mut (*owner_context).io_uring_ring,
                &raw mut cqes,
                1,
                null_mut(),
                null_mut(),
            );
            pgstat_report_wait_end();

            if ret == -EINTR {
                continue;
            } else if ret != 0 {
                /* see comment after io_uring_submit() */
                *errno() = ret.wrapping_neg();
                elog!(PANIC, "io_uring wait failed: %m");
            } else {
                Assert!(!cqes.is_null());
                expect_cqe = true;
                waited += 1;
            }
        }

        if expect_cqe {
            pgaio_uring_drain_locked(owner_context);
        }
    }

    LWLockRelease(&raw mut (*owner_context).completion_lock);

    pgaio_debug!(DEBUG3, "wait_one with %d sleeps", waited);
}

unsafe extern "C" fn pgaio_uring_check_one(ioh: *mut PgAioHandle, ref_generation: uint64) {
    pg_func!(pgaio_uring_check_one);
    let owner_procno: ProcNumber = (*ioh).owner_procno;
    let owner_context: *mut PgAioUringContext = pgaio_uring_contexts.offset(owner_procno as isize);

    /*
     * This check is not reliable when not holding the completion lock, but
     * it's a useful cheap pre-check to see if it's worth trying to get the
     * completion lock.
     */
    if io_uring_cq_ready(&raw const (*owner_context).io_uring_ring) == 0 {
        return;
    }

    /*
     * If the completion lock is currently held, the holder will likely
     * process any pending completions, give up.
     */
    if !LWLockConditionalAcquire(&raw mut (*owner_context).completion_lock, LW_EXCLUSIVE) {
        return;
    }

    pgaio_debug_io!(
        DEBUG3,
        ioh,
        "io %-10d|op %-5s|target %-4s|state %-16s: check_one io_gen: %llu, ref_gen: %llu",
        (*ioh).generation,
        ref_generation
    );

    /*
     * Recheck if there are any completions, another backend could have
     * processed them since we checked above, or our unlocked pre-check could
     * have been reading outdated values.
     *
     * It is possible that the IO handle has been reused since the start of
     * the call, but now that we have the lock, we can just as well drain all
     * completions.
     */
    if io_uring_cq_ready(&raw const (*owner_context).io_uring_ring) != 0 {
        pgaio_uring_drain_locked(owner_context);
    }

    LWLockRelease(&raw mut (*owner_context).completion_lock);
}

/*
 * io_uring executes IO in process context if possible. That's generally good,
 * as it reduces context switching. When performing a lot of buffered IO that
 * means that copying between page cache and userspace memory happens in the
 * foreground, as it can't be offloaded to DMA hardware as is possible when
 * using direct IO. When executing a lot of buffered IO this causes io_uring
 * to be slower than worker mode, as worker mode parallelizes the
 * copying. io_uring can be told to offload work to worker threads instead.
 *
 * If the IOs are small, we only benefit from forcing things into the
 * background if there is a lot of IO, as otherwise the overhead from context
 * switching is higher than the gain.
 *
 * If IOs are large, there is benefit from asynchronous processing at lower
 * queue depths, as IO latency is less of a crucial factor and parallelizing
 * memory copies is more important.  In addition, it is important to trigger
 * asynchronous processing even at low queue depth, as with foreground
 * processing we might never actually reach deep enough IO depths to trigger
 * asynchronous processing, which in turn would deprive readahead control
 * logic of information about whether a deeper look-ahead distance would be
 * advantageous.
 *
 * We have done some basic benchmarking to validate the thresholds used, but
 * it's quite plausible that there are better values.  See
 * https://postgr.es/m/3gkuvs3lz3u3skuaxfkxnsysfqslf2srigl6546vhesekve6v2%40va3r5esummvg
 * for some details of this benchmarking.
 */
unsafe fn pgaio_uring_should_use_async(ioh: *mut PgAioHandle, io_size: usize) -> bool {
    /*
     * With DIO there's no benefit from forcing asynchronous processing, as
     * io_uring will never execute direct IO synchronously during submission.
     */
    if ((*ioh).flags as c_int & PGAIO_HF_BUFFERED as c_int) == 0 {
        return false;
    }

    /*
     * Once the IO queue depth is not that shallow anymore, the overhead of
     * dispatching to the background is a less significant factor.
     */
    if dclist_count(&raw const (*pgaio_my_backend).in_flight_ios) > 4 {
        return true;
    }

    /*
     * If the IO is larger, the gains from parallelizing the memory copy are
     * larger and typically the impact of the latency is smaller.
     */
    if io_size >= (BLCKSZ * 4) as usize {
        return true;
    }

    false
}

unsafe fn pgaio_uring_sq_from_io(ioh: *mut PgAioHandle, sqe: *mut io_uring_sqe) {
    pg_func!(pgaio_uring_sq_from_io);
    let mut iov: *mut iovec;
    let mut io_size: usize = 0;

    match (*ioh).op as PgAioOp {
        PGAIO_OP_READV => {
            iov = (*pgaio_ctl).iovecs.offset((*ioh).iovec_off as isize);
            if (*ioh).op_data.read.iov_length == 1 {
                io_uring_prep_read(
                    sqe,
                    (*ioh).op_data.read.fd,
                    (*iov).iov_base,
                    (*iov).iov_len as c_uint,
                    (*ioh).op_data.read.offset,
                );

                io_size = (*iov).iov_len;
            } else {
                io_uring_prep_readv(
                    sqe,
                    (*ioh).op_data.read.fd,
                    iov,
                    (*ioh).op_data.read.iov_length as c_uint,
                    (*ioh).op_data.read.offset,
                );

                let mut i: c_int = 0;
                while i < (*ioh).op_data.read.iov_length as c_int {
                    io_size = io_size.wrapping_add((*iov).iov_len);
                    i += 1;
                    iov = iov.offset(1);
                }
            }

            if pgaio_uring_should_use_async(ioh, io_size) {
                io_uring_sqe_set_flags(sqe, IOSQE_ASYNC);
            }
        }

        PGAIO_OP_WRITEV => {
            iov = (*pgaio_ctl).iovecs.offset((*ioh).iovec_off as isize);
            if (*ioh).op_data.write.iov_length == 1 {
                io_uring_prep_write(
                    sqe,
                    (*ioh).op_data.write.fd,
                    (*iov).iov_base as *const c_void,
                    (*iov).iov_len as c_uint,
                    (*ioh).op_data.write.offset,
                );
            } else {
                io_uring_prep_writev(
                    sqe,
                    (*ioh).op_data.write.fd,
                    iov,
                    (*ioh).op_data.write.iov_length as c_uint,
                    (*ioh).op_data.write.offset,
                );
            }

            /*
             * For now don't trigger use of IOSQE_ASYNC for writes, it's not
             * clear there is a performance benefit in doing so.
             */
        }

        PGAIO_OP_INVALID => {
            elog!(
                ERROR,
                "trying to prepare invalid IO operation for execution"
            );
        }

        /* the C's switch has no default: other values fall out of it */
        _ => {}
    }

    io_uring_sqe_set_data(sqe, ioh);
}
