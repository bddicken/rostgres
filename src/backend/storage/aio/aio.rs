/*-------------------------------------------------------------------------
 *
 * aio.rs
 *    AIO - Core Logic
 *
 * For documentation about how AIO works on a higher level, including a
 * schematic example, see README.md.
 *
 *
 * AIO is a complicated subsystem. To keep things navigable, it is split
 * across a number of files:
 *
 * - method_*.c - different ways of executing AIO (e.g. worker process)
 *
 * - aio_target.c - IO on different kinds of targets
 *
 * - aio_io.c - method-independent code for specific IO ops (e.g. readv)
 *
 * - aio_callback.c - callbacks at IO operation lifecycle events
 *
 * - aio_init.c - per-server and per-backend initialization
 *
 * - aio.c - all other topics
 *
 * - read_stream.c - helper for reading buffered relation data
 *
 * - README.md - higher-level overview over AIO
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *    src/backend/storage/aio/aio.rs
 *
 * Ported from aio.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * The handle's fields are read and written as the C reads and writes them:
 * plain loads and stores through the handle pointer, ordered by the same
 * pg_read_barrier(), pg_write_barrier() and condition-variable calls.
 * PgAioHandle has no bit-fields; its PgAioResult distilled_result does, and
 * it is read and written through bindgen's raw accessors (status_raw,
 * set_status_raw, id_raw, error_data_raw).
 *
 * `#ifdef IOMETHOD_IO_URING_ENABLED` is `cfg(all(USE_LIBURING,
 * not(EXEC_BACKEND)))`, the test storage/aio.h makes to define it.
 */

use core::ffi::*;
use core::ptr::{null, null_mut};

use pg_sys::*;

pg_check_decl!(pgaio_io_acquire(_, _));
pg_check_decl!(pgaio_io_acquire_nb(_, _));
pg_check_decl!(pgaio_io_release(_));
pg_check_decl!(pgaio_io_release_resowner(_, _));
pg_check_decl!(pgaio_io_set_flag(_, _));
pg_check_decl!(pgaio_io_get_id(_));
pg_check_decl!(pgaio_io_get_owner(_));
pg_check_decl!(pgaio_io_get_wref(_, _));
pg_check_decl!(pgaio_io_stage(_, _));
pg_check_decl!(pgaio_io_needs_synchronous_execution(_));
pg_check_decl!(pgaio_io_prepare_submit(_));
pg_check_decl!(pgaio_io_process_completion(_, _));
pg_check_decl!(pgaio_io_was_recycled(_, _, _));
pg_check_decl!(pgaio_io_get_state_name(_));
pg_check_decl!(pgaio_result_status_string(_));
pg_check_decl!(pgaio_wref_clear(_));
pg_check_decl!(pgaio_wref_valid(_));
pg_check_decl!(pgaio_wref_get_id(_));
pg_check_decl!(pgaio_wref_wait(_));
pg_check_decl!(pgaio_wref_check_done(_));
pg_check_decl!(pgaio_enter_batchmode());
pg_check_decl!(pgaio_exit_batchmode());
pg_check_decl!(pgaio_have_staged());
pg_check_decl!(pgaio_submit_staged());
pg_check_decl!(pgaio_error_cleanup());
pg_check_decl!(AtEOXact_Aio(_));
pg_check_decl!(pgaio_closing_fd(_));
pg_check_decl!(pgaio_shutdown(_, _));
pg_check_decl!(assign_io_method(_, _));
pg_check_decl!(check_io_max_concurrency(_, _, _));

/*
 * static inline void pgaio_io_update_state(PgAioHandle *ioh, PgAioHandleState new_state);
 * static void pgaio_io_reclaim(PgAioHandle *ioh);
 * static void pgaio_io_resowner_register(PgAioHandle *ioh, struct ResourceOwnerData *resowner);
 * static void pgaio_io_wait_for_free(void);
 * static PgAioHandle *pgaio_io_from_wref(PgAioWaitRef *iow, uint64 *ref_generation);
 * static const char *pgaio_io_state_get_name(PgAioHandleState s);
 * static void pgaio_io_wait(PgAioHandle *ioh, uint64 ref_generation);
 */

/*
 * The option table is a const array in the C.  A Rust static must be Sync,
 * which config_enum_entry (it holds a raw pointer) is not; every name points
 * to a string literal and nothing writes through it.  The wrapper is
 * transparent, so the exported table has the layout of the C array, whose
 * element type is the one utils/guc.h declares.
 */
#[repr(transparent)]
pub struct ConfigEnumEntries<const N: usize>([config_enum_entry; N]);

unsafe impl<const N: usize> Sync for ConfigEnumEntries<N> {}

/* Options for io_method. */
#[cfg(not(all(USE_LIBURING, not(EXEC_BACKEND))))]
#[unsafe(no_mangle)]
pub static io_method_options: ConfigEnumEntries<3> = ConfigEnumEntries([
    config_enum_entry {
        name: c"sync".as_ptr(),
        val: IOMETHOD_SYNC as c_int,
        hidden: false,
    },
    config_enum_entry {
        name: c"worker".as_ptr(),
        val: IOMETHOD_WORKER as c_int,
        hidden: false,
    },
    config_enum_entry {
        name: null(),
        val: 0,
        hidden: false,
    },
]);

/* Options for io_method. */
#[cfg(all(USE_LIBURING, not(EXEC_BACKEND)))]
#[unsafe(no_mangle)]
pub static io_method_options: ConfigEnumEntries<4> = ConfigEnumEntries([
    config_enum_entry {
        name: c"sync".as_ptr(),
        val: IOMETHOD_SYNC as c_int,
        hidden: false,
    },
    config_enum_entry {
        name: c"worker".as_ptr(),
        val: IOMETHOD_WORKER as c_int,
        hidden: false,
    },
    config_enum_entry {
        name: c"io_uring".as_ptr(),
        val: IOMETHOD_IO_URING as c_int,
        hidden: false,
    },
    config_enum_entry {
        name: null(),
        val: 0,
        hidden: false,
    },
]);

/* io_method_options has the element type utils/guc.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: *const [config_enum_entry; 0] = &raw const pg_sys::io_method_options;
        let _: *const config_enum_entry = &raw const io_method_options.0[0];
    }
};

/* GUCs */
#[unsafe(no_mangle)]
pub static mut io_method: c_int = DEFAULT_IO_METHOD;
#[unsafe(no_mangle)]
pub static mut io_max_concurrency: c_int = -1;

/* global control for AIO */
#[unsafe(no_mangle)]
pub static mut pgaio_ctl: *mut PgAioCtl = null_mut();

/* current backend's per-backend state */
#[unsafe(no_mangle)]
pub static mut pgaio_my_backend: *mut PgAioBackend = null_mut();

/* the variables have the types storage/aio.h and storage/aio_internal.h
 * declare */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut c_int; 2] = [&raw mut pg_sys::io_method, &raw mut io_method];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::io_max_concurrency,
            &raw mut io_max_concurrency,
        ];
        let _: [*mut *mut PgAioCtl; 2] = [&raw mut pg_sys::pgaio_ctl, &raw mut pgaio_ctl];
        let _: [*mut *mut PgAioBackend; 2] =
            [&raw mut pg_sys::pgaio_my_backend, &raw mut pgaio_my_backend];
        let _: [*mut *const IoMethodOps; 2] =
            [&raw mut pg_sys::pgaio_method_ops, &raw mut pgaio_method_ops];
    }
};

/*
 * A static const array of pointers in the C; the wrapper makes it Sync, as
 * ConfigEnumEntries does.  The C's designated initializers put each method
 * at the index of its IoMethod value, which the assertions check.
 */
#[repr(transparent)]
struct IoMethodOpsTable<const N: usize>([*const IoMethodOps; N]);

unsafe impl<const N: usize> Sync for IoMethodOpsTable<N> {}

#[cfg(not(all(USE_LIBURING, not(EXEC_BACKEND))))]
static pgaio_method_ops_table: IoMethodOpsTable<2> = IoMethodOpsTable([
    /* [IOMETHOD_SYNC] = */ &raw const pgaio_sync_ops,
    /* [IOMETHOD_WORKER] = */ &raw const pgaio_worker_ops,
]);

#[cfg(all(USE_LIBURING, not(EXEC_BACKEND)))]
static pgaio_method_ops_table: IoMethodOpsTable<3> = IoMethodOpsTable([
    /* [IOMETHOD_SYNC] = */ &raw const pgaio_sync_ops,
    /* [IOMETHOD_WORKER] = */ &raw const pgaio_worker_ops,
    /* [IOMETHOD_IO_URING] = */ &raw const pgaio_uring_ops,
]);

const _: () = assert!(IOMETHOD_SYNC == 0 && IOMETHOD_WORKER == 1);
#[cfg(all(USE_LIBURING, not(EXEC_BACKEND)))]
const _: () = assert!(IOMETHOD_IO_URING == 2);

/* StaticAssertDecl(lengthof(io_method_options) == lengthof(pgaio_method_ops_table) + 1, ...) */
const _: () = assert!(
    io_method_options.0.len() == pgaio_method_ops_table.0.len() + 1,
    "io_method_options out of sync with pgaio_method_ops_table"
);

/* callbacks for the configured io_method, set by assign_io_method */
#[unsafe(no_mangle)]
pub static mut pgaio_method_ops: *const IoMethodOps = null();

/* --------------------------------------------------------------------------------
 * Public Functions related to PgAioHandle
 * --------------------------------------------------------------------------------
 */

/*
 * Acquire an AioHandle, waiting for IO completion if necessary.
 *
 * Each backend can only have one AIO handle that has been "handed out" to
 * code, but not yet submitted or released. This restriction is necessary to
 * ensure that it is possible for code to wait for an unused handle by waiting
 * for in-flight IO to complete. There is a limited number of handles in each
 * backend, if multiple handles could be handed out without being submitted,
 * waiting for all in-flight IO to complete would not guarantee that handles
 * free up.
 *
 * It is cheap to acquire an IO handle, unless all handles are in use. In that
 * case this function waits for the oldest IO to complete. If that is not
 * desirable, use pgaio_io_acquire_nb().
 *
 * If a handle was acquired but then does not turn out to be needed,
 * e.g. because pgaio_io_acquire() is called before starting an IO in a
 * critical section, the handle needs to be released with pgaio_io_release().
 *
 *
 * To react to the completion of the IO as soon as it is known to have
 * completed, callbacks can be registered with pgaio_io_register_callbacks().
 *
 * To actually execute IO using the returned handle, the pgaio_io_start_*()
 * family of functions is used. In many cases the pgaio_io_start_*() call will
 * not be done directly by code that acquired the handle, but by lower level
 * code that gets passed the handle. E.g. if code in bufmgr.c wants to perform
 * AIO, it typically will pass the handle to smgr.c, which will pass it on to
 * md.c, on to fd.c, which then finally calls pgaio_io_start_*().  This
 * forwarding allows the various layers to react to the IO's completion by
 * registering callbacks. These callbacks in turn can translate a lower
 * layer's result into a result understandable by a higher layer.
 *
 * During pgaio_io_start_*() the IO is staged (i.e. prepared for execution but
 * not submitted to the kernel). Unless in batchmode
 * (c.f. pgaio_enter_batchmode()), the IO will also get submitted for
 * execution. Note that, whether in batchmode or not, the IO might even
 * complete before the functions return.
 *
 * After pgaio_io_start_*() the AioHandle is "consumed" and may not be
 * referenced by the IO issuing code. To e.g. wait for IO, references to the
 * IO can be established with pgaio_io_get_wref() *before* pgaio_io_start_*()
 * is called.  pgaio_wref_wait() can be used to wait for the IO to complete.
 *
 *
 * To know if the IO [partially] succeeded or failed, a PgAioReturn * can be
 * passed to pgaio_io_acquire(). Once the issuing backend has called
 * pgaio_wref_wait(), the PgAioReturn contains information about whether the
 * operation succeeded and details about the first failure, if any. The error
 * can be raised / logged with pgaio_result_report().
 *
 * The lifetime of the memory pointed to be *ret needs to be at least as long
 * as the passed in resowner. If the resowner releases resources before the IO
 * completes (typically due to an error), the reference to *ret will be
 * cleared. In case of resowner cleanup *ret will not be updated with the
 * results of the IO operation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_acquire(
    resowner: *mut ResourceOwnerData,
    ret: *mut PgAioReturn,
) -> *mut PgAioHandle {
    let mut h: *mut PgAioHandle;

    loop {
        h = pgaio_io_acquire_nb(resowner, ret);

        if !h.is_null() {
            return h;
        }

        /*
         * Evidently all handles by this backend are in use. Just wait for
         * some to complete.
         */
        pgaio_io_wait_for_free();
    }
}

/*
 * Acquire an AioHandle, returning NULL if no handles are free.
 *
 * See pgaio_io_acquire(). The only difference is that this function will return
 * NULL if there are no idle handles, instead of blocking.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_acquire_nb(
    resowner: *mut ResourceOwnerData,
    ret: *mut PgAioReturn,
) -> *mut PgAioHandle {
    pg_func!(pgaio_io_acquire_nb);
    let mut ioh: *mut PgAioHandle = null_mut();

    if (*pgaio_my_backend).num_staged_ios as c_int >= PGAIO_SUBMIT_BATCH_SIZE {
        Assert!((*pgaio_my_backend).num_staged_ios as c_int == PGAIO_SUBMIT_BATCH_SIZE);
        pgaio_submit_staged();
    }

    if !(*pgaio_my_backend).handed_out_io.is_null() {
        elog!(ERROR, "API violation: Only one IO can be handed out");
    }

    /*
     * Probably not needed today, as interrupts should not process this IO,
     * but...
     */
    HOLD_INTERRUPTS();

    if !dclist_is_empty(&raw const (*pgaio_my_backend).idle_ios) {
        let ion: *mut dlist_node = dclist_pop_head_node(&raw mut (*pgaio_my_backend).idle_ios);

        ioh = dclist_container!(PgAioHandle, node, ion);

        Assert!((*ioh).state as PgAioHandleState == PGAIO_HS_IDLE);
        Assert!((*ioh).owner_procno == MyProcNumber);

        pgaio_io_update_state(ioh, PGAIO_HS_HANDED_OUT);
        (*pgaio_my_backend).handed_out_io = ioh;

        if !resowner.is_null() {
            pgaio_io_resowner_register(ioh, resowner);
        }

        if !ret.is_null() {
            (*ioh).report_return = ret;
            PgAioResult::set_status_raw(&raw mut (*ret).result, PGAIO_RS_UNKNOWN);
        }
    }

    RESUME_INTERRUPTS();

    ioh
}

/*
 * Release IO handle that turned out to not be required.
 *
 * See pgaio_io_acquire() for more details.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_release(ioh: *mut PgAioHandle) {
    pg_func!(pgaio_io_release);

    if ioh == (*pgaio_my_backend).handed_out_io {
        Assert!((*ioh).state as PgAioHandleState == PGAIO_HS_HANDED_OUT);
        Assert!(!(*ioh).resowner.is_null());

        (*pgaio_my_backend).handed_out_io = null_mut();

        /*
         * Note that no interrupts are processed between the handed_out_io
         * check and the call to reclaim - that's important as otherwise an
         * interrupt could have already reclaimed the handle.
         */
        pgaio_io_reclaim(ioh);
    } else {
        elog!(ERROR, "release in unexpected state");
    }
}

/*
 * Release IO handle during resource owner cleanup.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_release_resowner(ioh_node: *mut dlist_node, on_error: bool) {
    pg_func!(pgaio_io_release_resowner);
    let ioh: *mut PgAioHandle = dlist_container!(PgAioHandle, resowner_node, ioh_node);

    Assert!(!(*ioh).resowner.is_null());

    /*
     * Otherwise an interrupt, in the middle of releasing the IO, could end up
     * trying to wait for the IO, leading to state confusion.
     */
    HOLD_INTERRUPTS();

    ResourceOwnerForgetAioHandle((*ioh).resowner, &raw mut (*ioh).resowner_node);
    (*ioh).resowner = null_mut();

    match (*ioh).state as PgAioHandleState {
        PGAIO_HS_IDLE => {
            elog!(ERROR, "unexpected");
        }
        PGAIO_HS_HANDED_OUT => {
            Assert!(
                ioh == (*pgaio_my_backend).handed_out_io
                    || (*pgaio_my_backend).handed_out_io.is_null()
            );

            if ioh == (*pgaio_my_backend).handed_out_io {
                (*pgaio_my_backend).handed_out_io = null_mut();
                if !on_error {
                    elog!(WARNING, "leaked AIO handle");
                }
            }

            pgaio_io_reclaim(ioh);
        }
        PGAIO_HS_DEFINED | PGAIO_HS_STAGED => {
            if !on_error {
                elog!(WARNING, "AIO handle was not submitted");
            }
            pgaio_submit_staged();
        }
        PGAIO_HS_SUBMITTED
        | PGAIO_HS_COMPLETED_IO
        | PGAIO_HS_COMPLETED_SHARED
        | PGAIO_HS_COMPLETED_LOCAL => { /* this is expected to happen */ }
        /* no case label matches: the C's switch does nothing */
        _ => {}
    }

    /*
     * Need to unregister the reporting of the IO's result, the memory it's
     * referencing likely has gone away.
     */
    if !(*ioh).report_return.is_null() {
        (*ioh).report_return = null_mut();
    }

    RESUME_INTERRUPTS();
}

/*
 * Add a [set of] flags to the IO.
 *
 * Note that this combines flags with already set flags, rather than set flags
 * to explicitly the passed in parameters. This is to allow multiple callsites
 * to set flags.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_set_flag(ioh: *mut PgAioHandle, flag: PgAioHandleFlags) {
    Assert!((*ioh).state as PgAioHandleState == PGAIO_HS_HANDED_OUT);

    /* computed in unsigned int, stored back into the uint8 */
    (*ioh).flags = ((*ioh).flags as c_uint | flag) as uint8;
}

/*
 * Returns an ID uniquely identifying the IO handle. This is only really
 * useful for logging, as handles are reused across multiple IOs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_get_id(ioh: *mut PgAioHandle) -> c_int {
    Assert!(
        ioh >= (*pgaio_ctl).io_handles
            && ioh
                < (*pgaio_ctl)
                    .io_handles
                    .wrapping_add((*pgaio_ctl).io_handle_count as usize)
    );
    /* the ptrdiff_t difference is converted to int */
    ioh.offset_from((*pgaio_ctl).io_handles) as c_int
}

/*
 * Return the ProcNumber for the process that can use an IO handle. The
 * mapping from IO handles to PGPROCs is static, therefore this even works
 * when the corresponding PGPROC is not in use.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_get_owner(ioh: *mut PgAioHandle) -> ProcNumber {
    (*ioh).owner_procno
}

/*
 * Return a wait reference for the IO. Only wait references can be used to
 * wait for an IOs completion, as handles themselves can be reused after
 * completion.  See also the comment above pgaio_io_acquire().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_get_wref(ioh: *mut PgAioHandle, iow: *mut PgAioWaitRef) {
    Assert!(
        (*ioh).state as PgAioHandleState == PGAIO_HS_HANDED_OUT
            || (*ioh).state as PgAioHandleState == PGAIO_HS_DEFINED
            || (*ioh).state as PgAioHandleState == PGAIO_HS_STAGED
    );
    Assert!((*ioh).generation != 0);

    /* the ptrdiff_t difference is converted to uint32 */
    (*iow).aio_index = ioh.offset_from((*pgaio_ctl).io_handles) as uint32;
    (*iow).generation_upper = ((*ioh).generation >> 32) as uint32;
    (*iow).generation_lower = (*ioh).generation as uint32;
}

/* --------------------------------------------------------------------------------
 * Internal Functions related to PgAioHandle
 * --------------------------------------------------------------------------------
 */

#[inline]
unsafe fn pgaio_io_update_state(ioh: *mut PgAioHandle, new_state: PgAioHandleState) {
    pg_func!(pgaio_io_update_state);

    /*
     * All callers need to have held interrupts in some form, otherwise
     * interrupt processing could wait for the IO to complete, while in an
     * intermediary state.
     */
    Assert!(!INTERRUPTS_CAN_BE_PROCESSED());

    pgaio_debug_io!(
        DEBUG5,
        ioh,
        "io %-10d|op %-5s|target %-4s|state %-16s: updating state to %s",
        pgaio_io_state_get_name(new_state)
    );

    /*
     * Ensure the changes signified by the new state are visible before the
     * new state becomes visible.
     */
    pg_write_barrier();

    (*ioh).state = new_state as uint8;
}

unsafe fn pgaio_io_resowner_register(ioh: *mut PgAioHandle, resowner: *mut ResourceOwnerData) {
    Assert!((*ioh).resowner.is_null());
    Assert!(!resowner.is_null());

    ResourceOwnerRememberAioHandle(resowner, &raw mut (*ioh).resowner_node);
    (*ioh).resowner = resowner;
}

/*
 * Stage IO for execution and, if appropriate, submit it immediately.
 *
 * Should only be called from pgaio_io_start_*().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_stage(ioh: *mut PgAioHandle, op: PgAioOp) {
    pg_func!(pgaio_io_stage);
    let needs_synchronous: bool;

    Assert!((*ioh).state as PgAioHandleState == PGAIO_HS_HANDED_OUT);
    Assert!((*pgaio_my_backend).handed_out_io == ioh);
    Assert!(pgaio_io_has_target(ioh));

    /*
     * Otherwise an interrupt, in the middle of staging and possibly executing
     * the IO, could end up trying to wait for the IO, leading to state
     * confusion.
     */
    HOLD_INTERRUPTS();

    (*ioh).op = op as uint8;
    (*ioh).result = 0;

    pgaio_io_update_state(ioh, PGAIO_HS_DEFINED);

    /* allow a new IO to be staged */
    (*pgaio_my_backend).handed_out_io = null_mut();

    pgaio_io_call_stage(ioh);

    pgaio_io_update_state(ioh, PGAIO_HS_STAGED);

    /*
     * Synchronous execution has to be executed, well, synchronously, so check
     * that first.
     */
    needs_synchronous = pgaio_io_needs_synchronous_execution(ioh);

    pgaio_debug_io!(
        DEBUG3,
        ioh,
        "io %-10d|op %-5s|target %-4s|state %-16s: staged (synchronous: %d, in_batch: %d)",
        needs_synchronous as c_int,
        (*pgaio_my_backend).in_batchmode as c_int
    );

    if !needs_synchronous {
        /* pgaio_my_backend->staged_ios[pgaio_my_backend->num_staged_ios++] = ioh; */
        let num_staged_ios: uint16 = (*pgaio_my_backend).num_staged_ios;

        (*pgaio_my_backend).num_staged_ios = num_staged_ios.wrapping_add(1);
        *(&raw mut (*pgaio_my_backend).staged_ios)
            .cast::<*mut PgAioHandle>()
            .add(num_staged_ios as usize) = ioh;
        Assert!((*pgaio_my_backend).num_staged_ios as c_int <= PGAIO_SUBMIT_BATCH_SIZE);

        /*
         * Unless code explicitly opted into batching IOs, submit the IO
         * immediately.
         */
        if !(*pgaio_my_backend).in_batchmode {
            pgaio_submit_staged();
        }
    } else {
        pgaio_io_prepare_submit(ioh);
        pgaio_io_perform_synchronously(ioh);
    }

    RESUME_INTERRUPTS();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_needs_synchronous_execution(ioh: *mut PgAioHandle) -> bool {
    /*
     * If the caller said to execute the IO synchronously, do so.
     *
     * XXX: We could optimize the logic when to execute synchronously by first
     * checking if there are other IOs in flight and only synchronously
     * executing if not. Unclear whether that'll be sufficiently common to be
     * worth worrying about.
     */
    if ((*ioh).flags as c_int & PGAIO_HF_SYNCHRONOUS as c_int) != 0 {
        return true;
    }

    /* Check if the IO method requires synchronous execution of IO */
    if (*pgaio_method_ops).needs_synchronous_execution.is_some() {
        return (*pgaio_method_ops)
            .needs_synchronous_execution
            .unwrap_unchecked()(ioh);
    }

    false
}

/*
 * Handle IO being processed by IO method.
 *
 * Should be called by IO methods / synchronous IO execution, just before the
 * IO is performed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_prepare_submit(ioh: *mut PgAioHandle) {
    pgaio_io_update_state(ioh, PGAIO_HS_SUBMITTED);

    dclist_push_tail(
        &raw mut (*pgaio_my_backend).in_flight_ios,
        &raw mut (*ioh).node,
    );
}

/*
 * Handle IO getting completed by a method.
 *
 * Should be called by IO methods / synchronous IO execution, just after the
 * IO has been performed.
 *
 * Expects to be called in a critical section. We expect IOs to be usable for
 * WAL etc, which requires being able to execute completion callbacks in a
 * critical section.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_process_completion(ioh: *mut PgAioHandle, result: c_int) {
    Assert!((*ioh).state as PgAioHandleState == PGAIO_HS_SUBMITTED);

    Assert!(core::ptr::read_volatile(&raw const CritSectionCount) > 0);

    (*ioh).result = result;

    pgaio_io_update_state(ioh, PGAIO_HS_COMPLETED_IO);

    INJECTION_POINT(
        c"aio-process-completion-before-shared".as_ptr(),
        ioh as *mut c_void,
    );

    pgaio_io_call_complete_shared(ioh);

    pgaio_io_update_state(ioh, PGAIO_HS_COMPLETED_SHARED);

    /* condition variable broadcast ensures state is visible before wakeup */
    ConditionVariableBroadcast(&raw mut (*ioh).cv);

    /* contains call to pgaio_io_call_complete_local() */
    if (*ioh).owner_procno == MyProcNumber {
        pgaio_io_reclaim(ioh);
    }
}

/*
 * Has the IO completed and thus the IO handle been reused?
 *
 * This is useful when waiting for IO completion at a low level (e.g. in an IO
 * method's ->wait_one() callback).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_was_recycled(
    ioh: *mut PgAioHandle,
    ref_generation: uint64,
    state: *mut PgAioHandleState,
) -> bool {
    *state = (*ioh).state as PgAioHandleState;

    /*
     * Ensure that we don't see an earlier state of the handle than ioh->state
     * due to compiler or CPU reordering. This protects both ->generation as
     * directly used here, and other fields in the handle accessed in the
     * caller if the handle was not reused.
     */
    pg_read_barrier();

    (*ioh).generation != ref_generation
}

/*
 * Wait for IO to complete. External code should never use this, outside of
 * the AIO subsystem waits are only allowed via pgaio_wref_wait().
 */
unsafe fn pgaio_io_wait(ioh: *mut PgAioHandle, ref_generation: uint64) {
    pg_func!(pgaio_io_wait);
    let mut state: PgAioHandleState = 0; /* uninitialized in the C */
    let am_owner: bool;

    am_owner = (*ioh).owner_procno == MyProcNumber;

    if pgaio_io_was_recycled(ioh, ref_generation, &raw mut state) {
        return;
    }

    if am_owner {
        if state != PGAIO_HS_SUBMITTED
            && state != PGAIO_HS_COMPLETED_IO
            && state != PGAIO_HS_COMPLETED_SHARED
            && state != PGAIO_HS_COMPLETED_LOCAL
        {
            elog!(
                PANIC,
                "waiting for own IO %d in wrong state: %s",
                pgaio_io_get_id(ioh),
                pgaio_io_get_state_name(ioh)
            );
        }
    }

    loop {
        if pgaio_io_was_recycled(ioh, ref_generation, &raw mut state) {
            return;
        }

        match state {
            PGAIO_HS_IDLE | PGAIO_HS_HANDED_OUT => {
                /* the enum is passed for %d, as the C passes it */
                elog!(ERROR, "IO in wrong state: %d", state as c_int);
            }

            /*
             * PGAIO_HS_SUBMITTED falls through to the cases below when it does
             * not wait via the IO method: the arm holds all four labels and
             * tests for SUBMITTED first.
             */
            PGAIO_HS_SUBMITTED | PGAIO_HS_DEFINED | PGAIO_HS_STAGED | PGAIO_HS_COMPLETED_IO => {
                if state == PGAIO_HS_SUBMITTED {
                    /*
                     * If we need to wait via the IO method, do so now. Don't
                     * check via the IO method if the issuing backend is executing
                     * the IO synchronously.
                     */
                    if (*pgaio_method_ops).wait_one.is_some()
                        && ((*ioh).flags as c_int & PGAIO_HF_SYNCHRONOUS as c_int) == 0
                    {
                        (*pgaio_method_ops).wait_one.unwrap_unchecked()(ioh, ref_generation);
                        continue;
                    }
                    /* pg_fallthrough; */
                }

                /* waiting for owner to submit */
                /* case PGAIO_HS_DEFINED: */
                /* case PGAIO_HS_STAGED: */
                /* waiting for reaper to complete */
                /* fallthrough */
                /* case PGAIO_HS_COMPLETED_IO: */
                /* shouldn't be able to hit this otherwise */
                Assert!(IsUnderPostmaster);
                /* ensure we're going to get woken up */
                ConditionVariablePrepareToSleep(&raw mut (*ioh).cv);

                while !pgaio_io_was_recycled(ioh, ref_generation, &raw mut state) {
                    if state == PGAIO_HS_COMPLETED_SHARED || state == PGAIO_HS_COMPLETED_LOCAL {
                        break;
                    }
                    ConditionVariableSleep(
                        &raw mut (*ioh).cv,
                        WAIT_EVENT_AIO_IO_COMPLETION as uint32,
                    );
                }

                ConditionVariableCancelSleep();
            }

            PGAIO_HS_COMPLETED_SHARED | PGAIO_HS_COMPLETED_LOCAL => {
                /*
                 * Note that no interrupts are processed between
                 * pgaio_io_was_recycled() and this check - that's important
                 * as otherwise an interrupt could have already reclaimed the
                 * handle.
                 */
                if am_owner {
                    pgaio_io_reclaim(ioh);
                }
                return;
            }

            /* no case label matches: the C's switch does nothing */
            _ => {}
        }
    }
}

/*
 * Make IO handle ready to be reused after IO has completed or after the
 * handle has been released without being used.
 *
 * Note that callers need to be careful about only calling this in the right
 * state and that no interrupts can be processed between the state check and
 * the call to pgaio_io_reclaim(). Otherwise interrupt processing could
 * already have reclaimed the handle.
 */
unsafe fn pgaio_io_reclaim(ioh: *mut PgAioHandle) {
    pg_func!(pgaio_io_reclaim);

    /* This is only ok if it's our IO */
    Assert!((*ioh).owner_procno == MyProcNumber);
    Assert!((*ioh).state as PgAioHandleState != PGAIO_HS_IDLE);

    /* see comment in function header */
    HOLD_INTERRUPTS();

    /*
     * It's a bit ugly, but right now the easiest place to put the execution
     * of local completion callbacks is this function, as we need to execute
     * local callbacks just before reclaiming at multiple callsites.
     */
    if (*ioh).state as PgAioHandleState == PGAIO_HS_COMPLETED_SHARED {
        let local_result: PgAioResult;

        local_result = pgaio_io_call_complete_local(ioh);
        pgaio_io_update_state(ioh, PGAIO_HS_COMPLETED_LOCAL);

        if !(*ioh).report_return.is_null() {
            (*(*ioh).report_return).result = local_result;
            (*(*ioh).report_return).target_data = (*ioh).target_data;
        }
    }

    /*
     * The bit-fields id and error_data are promoted to int where the C passes
     * them; %u reads id's int as unsigned, the same value.
     */
    pgaio_debug_io!(
        DEBUG4,
        ioh,
        "io %-10d|op %-5s|target %-4s|state %-16s: reclaiming: distilled_result: (status %s, id %u, error_data %d), raw_result: %d",
        pgaio_result_status_string(PgAioResult::status_raw(&raw const (*ioh).distilled_result)),
        PgAioResult::id_raw(&raw const (*ioh).distilled_result),
        PgAioResult::error_data_raw(&raw const (*ioh).distilled_result) as c_int,
        (*ioh).result
    );

    /* if the IO has been defined, it's on the in-flight list, remove */
    if (*ioh).state as PgAioHandleState != PGAIO_HS_HANDED_OUT {
        dclist_delete_from(
            &raw mut (*pgaio_my_backend).in_flight_ios,
            &raw mut (*ioh).node,
        );
    }

    if !(*ioh).resowner.is_null() {
        ResourceOwnerForgetAioHandle((*ioh).resowner, &raw mut (*ioh).resowner_node);
        (*ioh).resowner = null_mut();
    }

    Assert!((*ioh).resowner.is_null());

    /*
     * Update generation & state first, before resetting the IO's fields,
     * otherwise a concurrent "viewer" could think the fields are valid, even
     * though they are being reset.  Increment the generation first, so that
     * we can assert elsewhere that we never wait for an IDLE IO.  While it's
     * a bit weird for the state to go backwards for a generation, it's OK
     * here, as there cannot be references to the "reborn" IO yet.  Can't
     * update both at once, so something has to give.
     */
    (*ioh).generation = (*ioh).generation.wrapping_add(1);
    pgaio_io_update_state(ioh, PGAIO_HS_IDLE);

    /* ensure the state update is visible before we reset fields */
    pg_write_barrier();

    (*ioh).op = PGAIO_OP_INVALID as uint8;
    (*ioh).target = PGAIO_TID_INVALID as uint8;
    (*ioh).flags = 0;
    (*ioh).num_callbacks = 0;
    (*ioh).handle_data_len = 0;
    (*ioh).report_return = null_mut();
    (*ioh).result = 0;
    PgAioResult::set_status_raw(&raw mut (*ioh).distilled_result, PGAIO_RS_UNKNOWN);

    /*
     * We push the IO to the head of the idle IO list, that seems more cache
     * efficient in cases where only a few IOs are used.
     */
    dclist_push_head(&raw mut (*pgaio_my_backend).idle_ios, &raw mut (*ioh).node);

    RESUME_INTERRUPTS();
}

/*
 * Wait for an IO handle to become usable.
 *
 * This only really is useful for pgaio_io_acquire().
 */
unsafe fn pgaio_io_wait_for_free() {
    pg_func!(pgaio_io_wait_for_free);
    let mut reclaimed: c_int = 0;

    pgaio_debug!(
        DEBUG2,
        "waiting for free IO with %d pending, %u in-flight, %u idle IOs",
        (*pgaio_my_backend).num_staged_ios as c_int,
        dclist_count(&raw const (*pgaio_my_backend).in_flight_ios),
        dclist_count(&raw const (*pgaio_my_backend).idle_ios)
    );

    /*
     * First check if any of our IOs actually have completed - when using
     * worker, that'll often be the case. We could do so as part of the loop
     * below, but that'd potentially lead us to wait for some IO submitted
     * before.
     */
    let mut i: c_int = 0;
    while i < io_max_concurrency {
        /* the index is computed in uint32 */
        let ioh: *mut PgAioHandle = (*pgaio_ctl)
            .io_handles
            .add((*pgaio_my_backend).io_handle_off.wrapping_add(i as uint32) as usize);

        if (*ioh).state as PgAioHandleState == PGAIO_HS_COMPLETED_SHARED {
            /*
             * Note that no interrupts are processed between the state check
             * and the call to reclaim - that's important as otherwise an
             * interrupt could have already reclaimed the handle.
             *
             * Need to ensure that there's no reordering, in the more common
             * paths, where we wait for IO, that's done by
             * pgaio_io_was_recycled().
             */
            pg_read_barrier();
            pgaio_io_reclaim(ioh);
            /* at most io_max_concurrency */
            reclaimed += 1;
        }
        i += 1;
    }

    if reclaimed > 0 {
        return;
    }

    /*
     * If we have any unsubmitted IOs, submit them now. We'll start waiting in
     * a second, so it's better they're in flight. This also addresses the
     * edge-case that all IOs are unsubmitted.
     */
    if (*pgaio_my_backend).num_staged_ios > 0 {
        pgaio_submit_staged();
    }

    /* possibly some IOs finished during submission */
    if !dclist_is_empty(&raw const (*pgaio_my_backend).idle_ios) {
        return;
    }

    if dclist_count(&raw const (*pgaio_my_backend).in_flight_ios) == 0 {
        ereport!(
            ERROR,
            errmsg_internal!("no free IOs despite no in-flight IOs"),
            errdetail_internal!(
                "%d pending, %u in-flight, %u idle IOs",
                (*pgaio_my_backend).num_staged_ios as c_int,
                dclist_count(&raw const (*pgaio_my_backend).in_flight_ios),
                dclist_count(&raw const (*pgaio_my_backend).idle_ios)
            )
        );
    }

    /*
     * Wait for the oldest in-flight IO to complete.
     *
     * XXX: Reusing the general IO wait is suboptimal, we don't need to wait
     * for that specific IO to complete, we just need *any* IO to complete.
     */
    {
        let ioh: *mut PgAioHandle = dclist_head_element!(
            PgAioHandle,
            node,
            &raw mut (*pgaio_my_backend).in_flight_ios
        );
        let generation: uint64 = (*ioh).generation;

        match (*ioh).state as PgAioHandleState {
            /* should not be in in-flight list */
            PGAIO_HS_IDLE
            | PGAIO_HS_DEFINED
            | PGAIO_HS_HANDED_OUT
            | PGAIO_HS_STAGED
            | PGAIO_HS_COMPLETED_LOCAL => {
                elog!(
                    ERROR,
                    "shouldn't get here with io:%d in state %d",
                    pgaio_io_get_id(ioh),
                    (*ioh).state as c_int
                );
            }

            PGAIO_HS_COMPLETED_IO | PGAIO_HS_SUBMITTED => {
                pgaio_debug_io!(
                    DEBUG2,
                    ioh,
                    "io %-10d|op %-5s|target %-4s|state %-16s: waiting for free io with %u in flight",
                    dclist_count(&raw const (*pgaio_my_backend).in_flight_ios)
                );

                /*
                 * In a more general case this would be racy, because the
                 * generation could increase after we read ioh->state above.
                 * But we are only looking at IOs by the current backend and
                 * the IO can only be recycled by this backend.  Even this is
                 * only OK because we get the handle's generation before
                 * potentially processing interrupts, e.g. as part of
                 * pgaio_debug_io().
                 */
                pgaio_io_wait(ioh, generation);
            }

            PGAIO_HS_COMPLETED_SHARED => {
                /*
                 * It's possible that another backend just finished this IO.
                 *
                 * Note that no interrupts are processed between the state
                 * check and the call to reclaim - that's important as
                 * otherwise an interrupt could have already reclaimed the
                 * handle.
                 *
                 * Need to ensure that there's no reordering, in the more
                 * common paths, where we wait for IO, that's done by
                 * pgaio_io_was_recycled().
                 */
                pg_read_barrier();
                pgaio_io_reclaim(ioh);
            }

            /* no case label matches: the C's switch does nothing */
            _ => {}
        }

        if dclist_count(&raw const (*pgaio_my_backend).idle_ios) == 0 {
            elog!(PANIC, "no idle IO after waiting for IO to terminate");
        }
    }
}

/*
 * Internal - code outside of AIO should never need this and it'd be hard for
 * such code to be safe.
 */
unsafe fn pgaio_io_from_wref(
    iow: *mut PgAioWaitRef,
    ref_generation: *mut uint64,
) -> *mut PgAioHandle {
    let ioh: *mut PgAioHandle;

    Assert!((*iow).aio_index < (*pgaio_ctl).io_handle_count);

    ioh = (*pgaio_ctl).io_handles.add((*iow).aio_index as usize);

    *ref_generation = ((*iow).generation_upper as uint64) << 32 | (*iow).generation_lower as uint64;

    Assert!(*ref_generation != 0);

    ioh
}

unsafe fn pgaio_io_state_get_name(s: PgAioHandleState) -> *const c_char {
    /* #define PGAIO_HS_TOSTR_CASE(sym) case PGAIO_HS_##sym: return #sym */
    match s {
        PGAIO_HS_IDLE => return c"IDLE".as_ptr(),
        PGAIO_HS_HANDED_OUT => return c"HANDED_OUT".as_ptr(),
        PGAIO_HS_DEFINED => return c"DEFINED".as_ptr(),
        PGAIO_HS_STAGED => return c"STAGED".as_ptr(),
        PGAIO_HS_SUBMITTED => return c"SUBMITTED".as_ptr(),
        PGAIO_HS_COMPLETED_IO => return c"COMPLETED_IO".as_ptr(),
        PGAIO_HS_COMPLETED_SHARED => return c"COMPLETED_SHARED".as_ptr(),
        PGAIO_HS_COMPLETED_LOCAL => return c"COMPLETED_LOCAL".as_ptr(),
        _ => {}
    }
    /* #undef PGAIO_HS_TOSTR_CASE */

    null() /* silence compiler */
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_get_state_name(ioh: *mut PgAioHandle) -> *const c_char {
    pgaio_io_state_get_name((*ioh).state as PgAioHandleState)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_result_status_string(rs: PgAioResultStatus) -> *const c_char {
    match rs {
        PGAIO_RS_UNKNOWN => return c"UNKNOWN".as_ptr(),
        PGAIO_RS_OK => return c"OK".as_ptr(),
        PGAIO_RS_WARNING => return c"WARNING".as_ptr(),
        PGAIO_RS_PARTIAL => return c"PARTIAL".as_ptr(),
        PGAIO_RS_ERROR => return c"ERROR".as_ptr(),
        _ => {}
    }

    null() /* silence compiler */
}

/* --------------------------------------------------------------------------------
 * Functions primarily related to IO Wait References
 * --------------------------------------------------------------------------------
 */

/*
 * Mark a wait reference as invalid
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_wref_clear(iow: *mut PgAioWaitRef) {
    (*iow).aio_index = PG_UINT32_MAX;
}

/* Is the wait reference valid? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_wref_valid(iow: *mut PgAioWaitRef) -> bool {
    (*iow).aio_index != PG_UINT32_MAX
}

/*
 * Similar to pgaio_io_get_id(), just for wait references.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_wref_get_id(iow: *mut PgAioWaitRef) -> c_int {
    Assert!(pgaio_wref_valid(iow));
    (*iow).aio_index as c_int
}

/*
 * Wait for the IO to have completed. Can be called in any process, not just
 * in the issuing backend.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_wref_wait(iow: *mut PgAioWaitRef) {
    let mut ref_generation: uint64 = 0; /* uninitialized in the C */
    let ioh: *mut PgAioHandle;

    ioh = pgaio_io_from_wref(iow, &raw mut ref_generation);

    pgaio_io_wait(ioh, ref_generation);
}

/*
 * Check if the referenced IO completed, without blocking.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_wref_check_done(iow: *mut PgAioWaitRef) -> bool {
    let mut ref_generation: uint64 = 0; /* uninitialized in the C */
    let mut state: PgAioHandleState = 0; /* uninitialized in the C */
    let am_owner: bool;
    let ioh: *mut PgAioHandle;

    ioh = pgaio_io_from_wref(iow, &raw mut ref_generation);

    if pgaio_io_was_recycled(ioh, ref_generation, &raw mut state) {
        return true;
    }

    if state == PGAIO_HS_IDLE {
        return true;
    }

    am_owner = (*ioh).owner_procno == MyProcNumber;

    /*
     * If the IO is not executing synchronously, allow the IO method to check
     * if the IO already has completed.
     */
    if (*pgaio_method_ops).check_one.is_some()
        && ((*ioh).flags as c_int & PGAIO_HF_SYNCHRONOUS as c_int) == 0
    {
        (*pgaio_method_ops).check_one.unwrap_unchecked()(ioh, ref_generation);

        if pgaio_io_was_recycled(ioh, ref_generation, &raw mut state) {
            return true;
        }

        if state == PGAIO_HS_IDLE {
            return true;
        }
    }

    if state == PGAIO_HS_COMPLETED_SHARED || state == PGAIO_HS_COMPLETED_LOCAL {
        /*
         * Note that no interrupts are processed between
         * pgaio_io_was_recycled() and this check - that's important as
         * otherwise an interrupt could have already reclaimed the handle.
         */
        if am_owner {
            pgaio_io_reclaim(ioh);
        }
        return true;
    }

    false
}

/* --------------------------------------------------------------------------------
 * Actions on multiple IOs.
 * --------------------------------------------------------------------------------
 */

/*
 * Submit IOs in batches going forward.
 *
 * Submitting multiple IOs at once can be substantially faster than doing so
 * one-by-one. At the same time, submitting multiple IOs at once requires more
 * care to avoid deadlocks.
 *
 * Consider backend A staging an IO for buffer 1 and then trying to start IO
 * on buffer 2, while backend B does the inverse. If A submitted the IO before
 * moving on to buffer 2, this works just fine, B will wait for the IO to
 * complete. But if batching were used, each backend will wait for IO that has
 * not yet been submitted to complete, i.e. forever.
 *
 * End batch submission mode with pgaio_exit_batchmode().  (Throwing errors is
 * allowed; error recovery will end the batch.)
 *
 * To avoid deadlocks, code needs to ensure that it will not wait for another
 * backend while there is unsubmitted IO. E.g. by using conditional lock
 * acquisition when acquiring buffer locks. To check if there currently are
 * staged IOs, call pgaio_have_staged() and to submit all staged IOs call
 * pgaio_submit_staged().
 *
 * It is not allowed to enter batchmode while already in batchmode, it's
 * unlikely to ever be needed, as code needs to be explicitly aware of being
 * called in batchmode, to avoid the deadlock risks explained above.
 *
 * Note that IOs may get submitted before pgaio_exit_batchmode() is called,
 * e.g. because too many IOs have been staged or because pgaio_submit_staged()
 * was called.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_enter_batchmode() {
    pg_func!(pgaio_enter_batchmode);

    if (*pgaio_my_backend).in_batchmode {
        elog!(ERROR, "starting batch while batch already in progress");
    }
    (*pgaio_my_backend).in_batchmode = true;
}

/*
 * Stop submitting IOs in batches.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_exit_batchmode() {
    Assert!((*pgaio_my_backend).in_batchmode);

    pgaio_submit_staged();
    (*pgaio_my_backend).in_batchmode = false;
}

/*
 * Are there staged but unsubmitted IOs?
 *
 * See comment above pgaio_enter_batchmode() for why code may need to check if
 * there is IO in that state.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_have_staged() -> bool {
    Assert!((*pgaio_my_backend).in_batchmode || (*pgaio_my_backend).num_staged_ios == 0);
    (*pgaio_my_backend).num_staged_ios > 0
}

/*
 * Submit all staged but not yet submitted IOs.
 *
 * Unless in batch mode, this never needs to be called, as IOs get submitted
 * as soon as possible. While in batchmode pgaio_submit_staged() can be called
 * before waiting on another backend, to avoid the risk of deadlocks. See
 * pgaio_enter_batchmode().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_submit_staged() {
    pg_func!(pgaio_submit_staged);
    let mut total_submitted: c_int = 0;
    let did_submit: c_int;

    if (*pgaio_my_backend).num_staged_ios == 0 {
        return;
    }

    START_CRIT_SECTION();

    did_submit = (*pgaio_method_ops).submit.unwrap_unchecked()(
        (*pgaio_my_backend).num_staged_ios,
        (&raw mut (*pgaio_my_backend).staged_ios).cast::<*mut PgAioHandle>(),
    );

    END_CRIT_SECTION();

    total_submitted = total_submitted.wrapping_add(did_submit);

    Assert!(total_submitted == did_submit);

    (*pgaio_my_backend).num_staged_ios = 0;

    pgaio_debug!(DEBUG4, "aio: submitted %d IOs", total_submitted);
}

/* --------------------------------------------------------------------------------
 * Other
 * --------------------------------------------------------------------------------
 */

/*
 * Perform AIO related cleanup after an error.
 *
 * This should be called early in the error recovery paths, as later steps may
 * need to issue AIO (e.g. to record a transaction abort WAL record).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_error_cleanup() {
    /*
     * It is possible that code errored out after pgaio_enter_batchmode() but
     * before pgaio_exit_batchmode() was called. In that case we need to
     * submit the IO now.
     */
    if (*pgaio_my_backend).in_batchmode {
        (*pgaio_my_backend).in_batchmode = false;

        pgaio_submit_staged();
    }

    /*
     * As we aren't in batchmode, there shouldn't be any unsubmitted IOs.
     */
    Assert!((*pgaio_my_backend).num_staged_ios == 0);
}

/*
 * Perform AIO related checks at (sub-)transactional boundaries.
 *
 * This should be called late during (sub-)transactional commit/abort, after
 * all steps that might need to perform AIO, so that we can verify that the
 * AIO subsystem is in a valid state at the end of a transaction.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOXact_Aio(_is_commit: bool) {
    pg_func!(AtEOXact_Aio);

    /*
     * We should never be in batch mode at transactional boundaries. In case
     * an error was thrown while in batch mode, pgaio_error_cleanup() should
     * have exited batchmode.
     *
     * In case we are in batchmode somehow, make sure to submit all staged
     * IOs, other backends may need them to complete to continue.
     */
    if (*pgaio_my_backend).in_batchmode {
        pgaio_error_cleanup();
        elog!(WARNING, "open AIO batch at end of (sub-)transaction");
    }

    /*
     * As we aren't in batchmode, there shouldn't be any unsubmitted IOs.
     */
    Assert!((*pgaio_my_backend).num_staged_ios == 0);
}

/*
 * Need to submit staged but not yet submitted IOs using the fd, otherwise
 * the IO would end up targeting something bogus.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_closing_fd(fd: c_int) {
    pg_func!(pgaio_closing_fd);

    /*
     * Might be called before AIO is initialized or in a subprocess that
     * doesn't use AIO.
     */
    if pgaio_my_backend.is_null() {
        return;
    }

    /*
     * For now just submit all staged IOs - we could be more selective, but
     * it's probably not worth it.
     */
    if (*pgaio_my_backend).num_staged_ios > 0 {
        pgaio_debug!(
            DEBUG2,
            "submitting %d IOs before FD %d gets closed",
            (*pgaio_my_backend).num_staged_ios as c_int,
            fd
        );
        pgaio_submit_staged();
    }

    /*
     * If requested by the IO method, wait for all IOs that use the
     * to-be-closed FD.
     */
    if (*pgaio_method_ops).wait_on_fd_before_close {
        /*
         * As waiting for one IO to complete may complete multiple IOs, we
         * can't just use a mutable list iterator. The maximum number of
         * in-flight IOs is fairly small, so just restart the loop after
         * waiting for an IO.
         */
        while !dclist_is_empty(&raw const (*pgaio_my_backend).in_flight_ios) {
            /* uninitialized in the C */
            let mut iter: dlist_iter = dlist_iter {
                cur: null_mut(),
                end: null_mut(),
            };
            let mut ioh: *mut PgAioHandle = null_mut();
            let mut generation: uint64 = 0; /* uninitialized in the C */

            dclist_foreach!(iter, &raw mut (*pgaio_my_backend).in_flight_ios, {
                ioh = dclist_container!(PgAioHandle, node, iter.cur);

                generation = (*ioh).generation;

                if pgaio_io_uses_fd(ioh, fd) {
                    break;
                } else {
                    ioh = null_mut();
                }
            });

            if ioh.is_null() {
                break;
            }

            pgaio_debug_io!(
                DEBUG2,
                ioh,
                "io %-10d|op %-5s|target %-4s|state %-16s: waiting for IO before FD %d gets closed, %u in-flight IOs",
                fd,
                dclist_count(&raw const (*pgaio_my_backend).in_flight_ios)
            );

            /* see comment in pgaio_io_wait_for_free() about raciness */
            pgaio_io_wait(ioh, generation);
        }
    }
}

/*
 * Registered as before_shmem_exit() callback in pgaio_init_backend()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_shutdown(code: c_int, _arg: Datum) {
    pg_func!(pgaio_shutdown);

    Assert!(!pgaio_my_backend.is_null());
    Assert!((*pgaio_my_backend).handed_out_io.is_null());

    /* first clean up resources as we would at a transaction boundary */
    AtEOXact_Aio(code == 0);

    /*
     * Before exiting, make sure that all IOs are finished. That has two main
     * purposes:
     *
     * - Some kernel-level AIO mechanisms don't deal well with the issuer of
     * an AIO exiting before IO completed
     *
     * - It'd be confusing to see partially finished IOs in stats views etc
     */
    while !dclist_is_empty(&raw const (*pgaio_my_backend).in_flight_ios) {
        let ioh: *mut PgAioHandle = dclist_head_element!(
            PgAioHandle,
            node,
            &raw mut (*pgaio_my_backend).in_flight_ios
        );
        let generation: uint64 = (*ioh).generation;

        pgaio_debug_io!(
            DEBUG2,
            ioh,
            "io %-10d|op %-5s|target %-4s|state %-16s: waiting for IO to complete during shutdown, %u in-flight IOs",
            dclist_count(&raw const (*pgaio_my_backend).in_flight_ios)
        );

        /* see comment in pgaio_io_wait_for_free() about raciness */
        pgaio_io_wait(ioh, generation);
    }

    pgaio_my_backend = null_mut();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn assign_io_method(newval: c_int, _extra: *mut c_void) {
    /* the int is converted to size_t for the comparison */
    Assert!((newval as usize) < pgaio_method_ops_table.0.len());
    Assert!(!(*pgaio_method_ops_table.0.as_ptr().add(newval as usize)).is_null());

    pgaio_method_ops = *pgaio_method_ops_table.0.as_ptr().add(newval as usize);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_io_max_concurrency(
    newval: *mut c_int,
    _extra: *mut *mut c_void,
    _source: GucSource,
) -> bool {
    if *newval == -1 {
        /*
         * Auto-tuning will be applied later during startup, as auto-tuning
         * depends on the value of various GUCs.
         */
        return true;
    } else if *newval == 0 {
        GUC_check_errdetail!("Only -1 or values bigger than 0 are valid.");
        return false;
    }

    true
}
