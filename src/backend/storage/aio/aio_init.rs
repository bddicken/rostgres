/*-------------------------------------------------------------------------
 *
 * aio_init.rs
 *    AIO - Subsystem Initialization
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *    src/backend/storage/aio/aio_init.rs
 *
 * Ported from aio_init.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{size_of, size_of_val};
use core::ptr::null_mut;

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(pgaio_init_backend());

/*
 * static void AioShmemRequest(void *arg);
 * static void AioShmemInit(void *arg);
 * static void AioShmemAttach(void *arg);
 */

#[unsafe(no_mangle)]
pub static AioShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(AioShmemRequest),
    init_fn: Some(AioShmemInit),
    attach_fn: Some(AioShmemAttach),
    opaque_arg: null_mut(),
};

/* AioShmemCallbacks has the type storage/subsystems.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::AioShmemCallbacks,
            &raw const AioShmemCallbacks,
        ];
    }
};

static mut AioBackendShmemPtr: *mut PgAioBackend = null_mut();
static mut AioHandleShmemPtr: *mut PgAioHandle = null_mut();
static mut AioHandleIOVShmemPtr: *mut iovec = null_mut();
static mut AioHandleDataShmemPtr: *mut uint64 = null_mut();

unsafe fn AioProcs() -> uint32 {
    /*
     * While AIO workers don't need their own AIO context, we can't currently
     * guarantee that nothing gets assigned to an IO worker's ProcNumber if we
     * just subtracted MAX_IO_WORKERS.
     */
    /* computed in int, converted to the uint32 result */
    MaxBackends.wrapping_add(NUM_AUXILIARY_PROCS) as uint32
}

unsafe fn AioBackendShmemSize() -> Size {
    mul_size(AioProcs() as Size, size_of::<PgAioBackend>())
}

unsafe fn AioHandleShmemSize() -> Size {
    let sz: Size;

    /* verify AioChooseMaxConcurrency() did its thing */
    Assert!(io_max_concurrency > 0);

    /* io handles */
    sz = mul_size(
        AioProcs() as Size,
        mul_size(io_max_concurrency as Size, size_of::<PgAioHandle>()),
    );

    sz
}

unsafe fn AioHandleIOVShmemSize() -> Size {
    /* each IO handle can have up to io_max_combine_limit iovec objects */
    mul_size(
        size_of::<iovec>(),
        mul_size(
            mul_size(io_max_combine_limit as Size, AioProcs() as Size),
            io_max_concurrency as Size,
        ),
    )
}

unsafe fn AioHandleDataShmemSize() -> Size {
    /* each buffer referenced by an iovec can have associated data */
    mul_size(
        size_of::<uint64>(),
        mul_size(
            mul_size(io_max_combine_limit as Size, AioProcs() as Size),
            io_max_concurrency as Size,
        ),
    )
}

/*
 * Choose a suitable value for io_max_concurrency.
 *
 * It's unlikely that we could have more IOs in flight than buffers that we
 * would be allowed to pin.
 *
 * On the upper end, apply a cap too - just because shared_buffers is large,
 * it doesn't make sense have millions of buffers undergo IO concurrently.
 */
unsafe fn AioChooseMaxConcurrency() -> c_int {
    let max_backends: uint32;
    let mut max_proportional_pins: c_int;

    /* Similar logic to LimitAdditionalPins() */
    /* computed in int, converted to uint32 */
    max_backends = MaxBackends.wrapping_add(NUM_AUXILIARY_PROCS) as uint32;
    /*
     * int / uint32 is computed in uint32, then converted to int;
     * max_backends is at least NUM_AUXILIARY_PROCS, so never zero
     */
    max_proportional_pins = ((NBuffers as uint32) / max_backends) as c_int;

    max_proportional_pins = Max(max_proportional_pins, 1);

    /* apply upper limit */
    Min(max_proportional_pins, 64)
}

/*
 * Register AIO subsystem's shared memory needs.
 */
unsafe extern "C" fn AioShmemRequest(_arg: *mut c_void) {
    /*
     * Resolve io_max_concurrency if not already done
     *
     * We prefer to report this value's source as PGC_S_DYNAMIC_DEFAULT.
     * However, if the DBA explicitly set io_max_concurrency = -1 in the
     * config file, then PGC_S_DYNAMIC_DEFAULT will fail to override that and
     * we must force the matter with PGC_S_OVERRIDE.
     */
    if io_max_concurrency == -1 {
        let mut buf: [c_char; 32] = [0; 32]; /* uninitialized in the C */

        snprintf!(
            (&raw mut buf).cast::<c_char>(),
            size_of_val(&buf),
            "%d",
            AioChooseMaxConcurrency()
        );
        SetConfigOption(
            c"io_max_concurrency".as_ptr(),
            (&raw const buf).cast::<c_char>(),
            PGC_POSTMASTER,
            PGC_S_DYNAMIC_DEFAULT,
        );
        if io_max_concurrency == -1 {
            /* failed to apply it? */
            SetConfigOption(
                c"io_max_concurrency".as_ptr(),
                (&raw const buf).cast::<c_char>(),
                PGC_POSTMASTER,
                PGC_S_OVERRIDE,
            );
        }
    }

    /* each size_t is converted to the field's ssize_t */
    ShmemRequestStruct!(
        name: c"AioCtl".as_ptr(),
        size: size_of::<PgAioCtl>() as isize,
        ptr: (&raw mut pgaio_ctl).cast::<*mut c_void>(),
    );

    ShmemRequestStruct!(
        name: c"AioBackend".as_ptr(),
        size: AioBackendShmemSize() as isize,
        ptr: (&raw mut AioBackendShmemPtr).cast::<*mut c_void>(),
    );

    ShmemRequestStruct!(
        name: c"AioHandle".as_ptr(),
        size: AioHandleShmemSize() as isize,
        ptr: (&raw mut AioHandleShmemPtr).cast::<*mut c_void>(),
    );

    ShmemRequestStruct!(
        name: c"AioHandleIOV".as_ptr(),
        size: AioHandleIOVShmemSize() as isize,
        ptr: (&raw mut AioHandleIOVShmemPtr).cast::<*mut c_void>(),
    );

    ShmemRequestStruct!(
        name: c"AioHandleData".as_ptr(),
        size: AioHandleDataShmemSize() as isize,
        ptr: (&raw mut AioHandleDataShmemPtr).cast::<*mut c_void>(),
    );

    if (*pgaio_method_ops).shmem_callbacks.request_fn.is_some() {
        (*pgaio_method_ops)
            .shmem_callbacks
            .request_fn
            .unwrap_unchecked()((*pgaio_method_ops).shmem_callbacks.opaque_arg);
    }
}

/*
 * Initialize AIO shared memory during postmaster startup.
 */
unsafe extern "C" fn AioShmemInit(_arg: *mut c_void) {
    let mut io_handle_off: uint32 = 0;
    let mut iovec_off: uint32 = 0;
    /* computed in int, converted to uint32 */
    let per_backend_iovecs: uint32 =
        io_max_concurrency.wrapping_mul(io_max_combine_limit) as uint32;

    /* uint32 times int, computed in uint32 */
    (*pgaio_ctl).io_handle_count = AioProcs().wrapping_mul(io_max_concurrency as uint32);
    (*pgaio_ctl).iovec_count = AioProcs().wrapping_mul(per_backend_iovecs);

    (*pgaio_ctl).backend_state = AioBackendShmemPtr;
    (*pgaio_ctl).io_handles = AioHandleShmemPtr;
    (*pgaio_ctl).iovecs = AioHandleIOVShmemPtr;
    (*pgaio_ctl).handle_data = AioHandleDataShmemPtr;

    /* procno is converted to uint32 for the comparison */
    let mut procno: c_int = 0;
    while (procno as uint32) < AioProcs() {
        let bs: *mut PgAioBackend = (*pgaio_ctl).backend_state.add(procno as usize);

        (*bs).io_handle_off = io_handle_off;
        io_handle_off = io_handle_off.wrapping_add(io_max_concurrency as uint32);

        dclist_init(&raw mut (*bs).idle_ios);
        memset(
            (&raw mut (*bs).staged_ios).cast::<c_void>(),
            0,
            size_of::<*mut PgAioHandle>() * PGAIO_SUBMIT_BATCH_SIZE as usize,
        );
        dclist_init(&raw mut (*bs).in_flight_ios);

        /* initialize per-backend IOs */
        let mut i: c_int = 0;
        while i < io_max_concurrency {
            /* the index is computed in uint32 */
            let ioh: *mut PgAioHandle = (*pgaio_ctl)
                .io_handles
                .add((*bs).io_handle_off.wrapping_add(i as uint32) as usize);

            (*ioh).generation = 1;
            (*ioh).owner_procno = procno;
            (*ioh).iovec_off = iovec_off;
            (*ioh).handle_data_len = 0;
            (*ioh).report_return = null_mut();
            (*ioh).resowner = null_mut();
            (*ioh).num_callbacks = 0;
            PgAioResult::set_status_raw(&raw mut (*ioh).distilled_result, PGAIO_RS_UNKNOWN);
            (*ioh).flags = 0;

            ConditionVariableInit(&raw mut (*ioh).cv);

            dclist_push_tail(&raw mut (*bs).idle_ios, &raw mut (*ioh).node);
            iovec_off = iovec_off.wrapping_add(io_max_combine_limit as uint32);
            i += 1;
        }
        procno += 1;
    }

    if (*pgaio_method_ops).shmem_callbacks.init_fn.is_some() {
        (*pgaio_method_ops)
            .shmem_callbacks
            .init_fn
            .unwrap_unchecked()((*pgaio_method_ops).shmem_callbacks.opaque_arg);
    }
}

unsafe extern "C" fn AioShmemAttach(_arg: *mut c_void) {
    if (*pgaio_method_ops).shmem_callbacks.attach_fn.is_some() {
        (*pgaio_method_ops)
            .shmem_callbacks
            .attach_fn
            .unwrap_unchecked()((*pgaio_method_ops).shmem_callbacks.opaque_arg);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_init_backend() {
    pg_func!(pgaio_init_backend);

    /* shouldn't be initialized twice */
    Assert!(pgaio_my_backend.is_null());

    if MyBackendType == B_IO_WORKER {
        return;
    }

    /* MyProcNumber is converted to uint32 for the comparison */
    if MyProc.is_null() || MyProcNumber as uint32 >= AioProcs() {
        elog!(ERROR, "aio requires a normal PGPROC");
    }

    pgaio_my_backend = (*pgaio_ctl).backend_state.add(MyProcNumber as usize);

    if (*pgaio_method_ops).init_backend.is_some() {
        (*pgaio_method_ops).init_backend.unwrap_unchecked()();
    }

    before_shmem_exit(Some(pgaio_shutdown), 0 as Datum);
}
