/*-------------------------------------------------------------------------
 *
 * aio_callback.rs
 *	  AIO - Functionality related to callbacks that can be registered on IO
 *	  Handles
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *    src/backend/storage/aio/aio_callback.rs
 *
 * Ported from aio_callback.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * PgAioResult's bit-fields (id:6, status:3, error_data:23 in one uint32) are
 * read and written through bindgen's raw accessors; a whole PgAioResult is
 * copied by value, as the C copies the struct.  Where the C passes a
 * bit-field to a format, it is promoted to int: %u reads it as unsigned,
 * which is the same value, and %d takes it as c_int.
 */

use core::ffi::*;

use pg_sys::*;

pg_check_decl!(pgaio_io_register_callbacks(_, _, _));
pg_check_decl!(pgaio_io_set_handle_data_64(_, _, _));
pg_check_decl!(pgaio_io_set_handle_data_32(_, _, _));
pg_check_decl!(pgaio_io_get_handle_data(_, _));
pg_check_decl!(pgaio_result_report(_, _, _));
pg_check_decl!(pgaio_io_call_stage(_));
pg_check_decl!(pgaio_io_call_complete_shared(_));
pg_check_decl!(pgaio_io_call_complete_local(_));

/* just to have something to put into aio_handle_cbs */
static aio_invalid_cb: PgAioHandleCallbacks = PgAioHandleCallbacks {
    stage: None,
    complete_shared: None,
    complete_local: None,
    report: None,
};

#[repr(C)]
struct PgAioHandleCallbacksEntry {
    cb: *const PgAioHandleCallbacks,
    name: *const c_char,
}

/*
 * The table is a static const in the C.  A Rust static must be Sync, which a
 * struct holding raw pointers is not; nothing ever writes to it.  The wrapper
 * is transparent, so the table has the layout of the C array.
 */
#[repr(transparent)]
struct PgAioHandleCallbacksEntries<const N: usize>([PgAioHandleCallbacksEntry; N]);

unsafe impl<const N: usize> Sync for PgAioHandleCallbacksEntries<N> {}

/*
 * Callback definition for the callbacks that can be registered on an IO
 * handle.  See PgAioHandleCallbackID's definition for an explanation for why
 * callbacks are not identified by a pointer.
 *
 * #define CALLBACK_ENTRY(id, callback)  [id] = {.cb = &callback, .name = #callback}
 *
 * Each entry is at the index of its id, which the assertion below checks.
 */
static aio_handle_cbs: PgAioHandleCallbacksEntries<4> = PgAioHandleCallbacksEntries([
    /* CALLBACK_ENTRY(PGAIO_HCB_INVALID, aio_invalid_cb), */
    PgAioHandleCallbacksEntry {
        cb: &raw const aio_invalid_cb,
        name: c"aio_invalid_cb".as_ptr(),
    },
    /* CALLBACK_ENTRY(PGAIO_HCB_MD_READV, aio_md_readv_cb), */
    PgAioHandleCallbacksEntry {
        cb: &raw const aio_md_readv_cb,
        name: c"aio_md_readv_cb".as_ptr(),
    },
    /* CALLBACK_ENTRY(PGAIO_HCB_SHARED_BUFFER_READV, aio_shared_buffer_readv_cb), */
    PgAioHandleCallbacksEntry {
        cb: &raw const aio_shared_buffer_readv_cb,
        name: c"aio_shared_buffer_readv_cb".as_ptr(),
    },
    /* CALLBACK_ENTRY(PGAIO_HCB_LOCAL_BUFFER_READV, aio_local_buffer_readv_cb), */
    PgAioHandleCallbacksEntry {
        cb: &raw const aio_local_buffer_readv_cb,
        name: c"aio_local_buffer_readv_cb".as_ptr(),
    },
    /* #undef CALLBACK_ENTRY */
]);

const _: () = assert!(
    PGAIO_HCB_INVALID == 0
        && PGAIO_HCB_MD_READV == 1
        && PGAIO_HCB_SHARED_BUFFER_READV == 2
        && PGAIO_HCB_LOCAL_BUFFER_READV == 3
);

/* --------------------------------------------------------------------------------
 * Public callback related functions operating on IO Handles
 * --------------------------------------------------------------------------------
 */

/*
 * Register callback for the IO handle.
 *
 * Only a limited number (PGAIO_HANDLE_MAX_CALLBACKS) of callbacks can be
 * registered for each IO.
 *
 * Callbacks need to be registered before [indirectly] calling
 * pgaio_io_start_*(), as the IO may be executed immediately.
 *
 * A callback can be passed a small bit of data, e.g. to indicate whether to
 * zero a buffer if it is invalid.
 *
 *
 * Note that callbacks are executed in critical sections.  This is necessary
 * to be able to execute IO in critical sections (consider e.g. WAL
 * logging). To perform AIO we first need to acquire a handle, which, if there
 * are no free handles, requires waiting for IOs to complete and to execute
 * their completion callbacks.
 *
 * Callbacks may be executed in the issuing backend but also in another
 * backend (because that backend is waiting for the IO) or in IO workers (if
 * io_method=worker is used).
 *
 *
 * See PgAioHandleCallbackID's definition for an explanation for why
 * callbacks are not identified by a pointer.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_register_callbacks(
    ioh: *mut PgAioHandle,
    cb_id: PgAioHandleCallbackID,
    cb_data: uint8,
) {
    pg_func!(pgaio_io_register_callbacks);
    /* &aio_handle_cbs[cb_id]: the address only, computed before the range check */
    let ce: *const PgAioHandleCallbacksEntry =
        aio_handle_cbs.0.as_ptr().wrapping_add(cb_id as usize);

    Assert!(cb_id <= PGAIO_HCB_MAX as PgAioHandleCallbackID);
    if cb_id as usize >= aio_handle_cbs.0.len() {
        elog!(ERROR, "callback %d is out of range", cb_id as c_int);
    }
    /* cb_id is in range here */
    if (*aio_handle_cbs.0[cb_id as usize].cb)
        .complete_shared
        .is_none()
        && (*aio_handle_cbs.0[cb_id as usize].cb)
            .complete_local
            .is_none()
    {
        elog!(
            ERROR,
            "callback %d does not have a completion callback",
            cb_id as c_int
        );
    }
    if (*ioh).num_callbacks as c_int >= PGAIO_HANDLE_MAX_CALLBACKS {
        elog!(
            PANIC,
            "too many callbacks, the max is %d",
            PGAIO_HANDLE_MAX_CALLBACKS
        );
    }
    /* num_callbacks is below PGAIO_HANDLE_MAX_CALLBACKS here */
    (*ioh).callbacks[(*ioh).num_callbacks as usize] = cb_id as uint8;
    (*ioh).callbacks_data[(*ioh).num_callbacks as usize] = cb_data;

    pgaio_debug_io!(
        DEBUG3,
        ioh,
        "io %-10d|op %-5s|target %-4s|state %-16s: adding cb #%d, id %d/%s",
        /* at most PGAIO_HANDLE_MAX_CALLBACKS */
        (*ioh).num_callbacks as c_int + 1,
        cb_id as c_int,
        (*ce).name
    );

    /* below PGAIO_HANDLE_MAX_CALLBACKS before the increment */
    (*ioh).num_callbacks += 1;
}

/*
 * Associate an array of data with the Handle. This is e.g. useful to the
 * transport knowledge about which buffers a multi-block IO affects to
 * completion callbacks.
 *
 * Right now this can be done only once for each IO, even though multiple
 * callbacks can be registered. There aren't any known usecases requiring more
 * and the required amount of shared memory does add up, so it doesn't seem
 * worth multiplying memory usage by PGAIO_HANDLE_MAX_CALLBACKS.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_set_handle_data_64(
    ioh: *mut PgAioHandle,
    data: *mut uint64,
    len: uint8,
) {
    Assert!((*ioh).state as PgAioHandleState == PGAIO_HS_HANDED_OUT);
    Assert!((*ioh).handle_data_len == 0);
    Assert!(len as c_int <= PG_IOV_MAX);
    Assert!(len as c_int <= io_max_combine_limit);

    let mut i: c_int = 0;
    while i < len as c_int {
        /* the index is computed in uint32 */
        *(*pgaio_ctl)
            .handle_data
            .add((*ioh).iovec_off.wrapping_add(i as uint32) as usize) = *data.add(i as usize);
        i += 1;
    }
    (*ioh).handle_data_len = len;
}

/*
 * Convenience version of pgaio_io_set_handle_data_64() that converts a 32bit
 * array to a 64bit array. Without it callers would end up needing to
 * open-code equivalent code.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_set_handle_data_32(
    ioh: *mut PgAioHandle,
    data: *mut uint32,
    len: uint8,
) {
    Assert!((*ioh).state as PgAioHandleState == PGAIO_HS_HANDED_OUT);
    Assert!((*ioh).handle_data_len == 0);
    Assert!(len as c_int <= PG_IOV_MAX);
    Assert!(len as c_int <= io_max_combine_limit);

    let mut i: c_int = 0;
    while i < len as c_int {
        /* the index is computed in uint32 */
        *(*pgaio_ctl)
            .handle_data
            .add((*ioh).iovec_off.wrapping_add(i as uint32) as usize) =
            *data.add(i as usize) as uint64;
        i += 1;
    }
    (*ioh).handle_data_len = len;
}

/*
 * Return data set with pgaio_io_set_handle_data_*().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_get_handle_data(
    ioh: *mut PgAioHandle,
    len: *mut uint8,
) -> *mut uint64 {
    Assert!((*ioh).handle_data_len > 0);

    *len = (*ioh).handle_data_len;

    (*pgaio_ctl).handle_data.add((*ioh).iovec_off as usize)
}

/* --------------------------------------------------------------------------------
 * Public IO Result related functions
 * --------------------------------------------------------------------------------
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_result_report(
    result: PgAioResult,
    target_data: *const PgAioTargetData,
    elevel: c_int,
) {
    pg_func!(pgaio_result_report);
    let cb_id: PgAioHandleCallbackID = PgAioResult::id_raw(&raw const result);
    /* &aio_handle_cbs[cb_id]; id has 6 bits, so it may be past the table */
    let ce: *const PgAioHandleCallbacksEntry =
        aio_handle_cbs.0.as_ptr().wrapping_add(cb_id as usize);

    Assert!(PgAioResult::status_raw(&raw const result) != PGAIO_RS_UNKNOWN);
    Assert!(PgAioResult::status_raw(&raw const result) != PGAIO_RS_OK);

    if (*(*ce).cb).report.is_none() {
        elog!(
            ERROR,
            "callback %d/%s does not have report callback",
            PgAioResult::id_raw(&raw const result) as c_int,
            (*ce).name
        );
    }

    (*(*ce).cb).report.unwrap_unchecked()(result, target_data, elevel);
}

/* --------------------------------------------------------------------------------
 * Internal callback related functions operating on IO Handles
 * --------------------------------------------------------------------------------
 */

/*
 * Internal function which invokes ->stage for all the registered callbacks.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_call_stage(ioh: *mut PgAioHandle) {
    pg_func!(pgaio_io_call_stage);

    Assert!(
        (*ioh).target as c_int > PGAIO_TID_INVALID as c_int
            && ((*ioh).target as c_int) < PGAIO_TID_COUNT
    );
    Assert!(
        (*ioh).op as c_int > PGAIO_OP_INVALID as c_int && ((*ioh).op as c_int) < PGAIO_OP_COUNT
    );

    let mut i: c_int = (*ioh).num_callbacks as c_int;
    while i > 0 {
        /* ioh->callbacks[i - 1], ioh->callbacks_data[i - 1] */
        let cb_id: PgAioHandleCallbackID = *(&raw const (*ioh).callbacks)
            .cast::<uint8>()
            .add((i - 1) as usize)
            as PgAioHandleCallbackID;
        let cb_data: uint8 = *(&raw const (*ioh).callbacks_data)
            .cast::<uint8>()
            .add((i - 1) as usize);
        /* &aio_handle_cbs[cb_id] */
        let ce: *const PgAioHandleCallbacksEntry =
            aio_handle_cbs.0.as_ptr().wrapping_add(cb_id as usize);

        if (*(*ce).cb).stage.is_none() {
            i -= 1;
            continue;
        }

        pgaio_debug_io!(
            DEBUG3,
            ioh,
            "io %-10d|op %-5s|target %-4s|state %-16s: calling cb #%d %d/%s->stage(%u)",
            i,
            cb_id as c_int,
            (*ce).name,
            cb_data as c_uint
        );
        (*(*ce).cb).stage.unwrap_unchecked()(ioh, cb_data);
        i -= 1;
    }
}

/*
 * Internal function which invokes ->complete_shared for all the registered
 * callbacks.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_call_complete_shared(ioh: *mut PgAioHandle) {
    pg_func!(pgaio_io_call_complete_shared);
    /* uninitialized in the C; every bit is set below */
    let mut result: PgAioResult = core::mem::zeroed();

    START_CRIT_SECTION();

    Assert!(
        (*ioh).target as c_int > PGAIO_TID_INVALID as c_int
            && ((*ioh).target as c_int) < PGAIO_TID_COUNT
    );
    Assert!(
        (*ioh).op as c_int > PGAIO_OP_INVALID as c_int && ((*ioh).op as c_int) < PGAIO_OP_COUNT
    );

    PgAioResult::set_status_raw(&raw mut result, PGAIO_RS_OK); /* low level IO is always considered OK */
    result.result = (*ioh).result;
    PgAioResult::set_id_raw(&raw mut result, PGAIO_HCB_INVALID);
    PgAioResult::set_error_data_raw(&raw mut result, 0);

    /*
     * Call callbacks with the last registered (innermost) callback first.
     * Each callback can modify the result forwarded to the next callback.
     */
    let mut i: c_int = (*ioh).num_callbacks as c_int;
    while i > 0 {
        /* ioh->callbacks[i - 1], ioh->callbacks_data[i - 1] */
        let cb_id: PgAioHandleCallbackID = *(&raw const (*ioh).callbacks)
            .cast::<uint8>()
            .add((i - 1) as usize)
            as PgAioHandleCallbackID;
        let cb_data: uint8 = *(&raw const (*ioh).callbacks_data)
            .cast::<uint8>()
            .add((i - 1) as usize);
        /* &aio_handle_cbs[cb_id] */
        let ce: *const PgAioHandleCallbacksEntry =
            aio_handle_cbs.0.as_ptr().wrapping_add(cb_id as usize);

        if (*(*ce).cb).complete_shared.is_none() {
            i -= 1;
            continue;
        }

        pgaio_debug_io!(
            DEBUG4,
            ioh,
            "io %-10d|op %-5s|target %-4s|state %-16s: calling cb #%d, id %d/%s->complete_shared(%u) with distilled result: (status %s, id %u, error_data %d, result %d)",
            i,
            cb_id as c_int,
            (*ce).name,
            cb_data as c_uint,
            pgaio_result_status_string(PgAioResult::status_raw(&raw const result)),
            PgAioResult::id_raw(&raw const result),
            PgAioResult::error_data_raw(&raw const result) as c_int,
            result.result
        );
        result = (*(*ce).cb).complete_shared.unwrap_unchecked()(ioh, result, cb_data);

        /* the callback should never transition to unknown */
        Assert!(PgAioResult::status_raw(&raw const result) != PGAIO_RS_UNKNOWN);
        i -= 1;
    }

    (*ioh).distilled_result = result;

    pgaio_debug_io!(
        DEBUG3,
        ioh,
        "io %-10d|op %-5s|target %-4s|state %-16s: after shared completion: distilled result: (status %s, id %u, error_data: %d, result %d), raw_result: %d",
        pgaio_result_status_string(PgAioResult::status_raw(&raw const result)),
        PgAioResult::id_raw(&raw const result),
        PgAioResult::error_data_raw(&raw const result) as c_int,
        result.result,
        (*ioh).result
    );

    END_CRIT_SECTION();
}

/*
 * Internal function which invokes ->complete_local for all the registered
 * callbacks.
 *
 * Returns ioh->distilled_result after, possibly, being modified by local
 * callbacks.
 *
 * XXX: It'd be nice to deduplicate with pgaio_io_call_complete_shared().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_call_complete_local(ioh: *mut PgAioHandle) -> PgAioResult {
    pg_func!(pgaio_io_call_complete_local);
    let mut result: PgAioResult;

    START_CRIT_SECTION();

    Assert!(
        (*ioh).target as c_int > PGAIO_TID_INVALID as c_int
            && ((*ioh).target as c_int) < PGAIO_TID_COUNT
    );
    Assert!(
        (*ioh).op as c_int > PGAIO_OP_INVALID as c_int && ((*ioh).op as c_int) < PGAIO_OP_COUNT
    );

    /* start with distilled result from shared callback */
    result = (*ioh).distilled_result;
    Assert!(PgAioResult::status_raw(&raw const result) != PGAIO_RS_UNKNOWN);

    let mut i: c_int = (*ioh).num_callbacks as c_int;
    while i > 0 {
        /* ioh->callbacks[i - 1], ioh->callbacks_data[i - 1] */
        let cb_id: PgAioHandleCallbackID = *(&raw const (*ioh).callbacks)
            .cast::<uint8>()
            .add((i - 1) as usize)
            as PgAioHandleCallbackID;
        let cb_data: uint8 = *(&raw const (*ioh).callbacks_data)
            .cast::<uint8>()
            .add((i - 1) as usize);
        /* &aio_handle_cbs[cb_id] */
        let ce: *const PgAioHandleCallbacksEntry =
            aio_handle_cbs.0.as_ptr().wrapping_add(cb_id as usize);

        if (*(*ce).cb).complete_local.is_none() {
            i -= 1;
            continue;
        }

        pgaio_debug_io!(
            DEBUG4,
            ioh,
            "io %-10d|op %-5s|target %-4s|state %-16s: calling cb #%d, id %d/%s->complete_local(%u) with distilled result: status %s, id %u, error_data %d, result %d",
            i,
            cb_id as c_int,
            (*ce).name,
            cb_data as c_uint,
            pgaio_result_status_string(PgAioResult::status_raw(&raw const result)),
            PgAioResult::id_raw(&raw const result),
            PgAioResult::error_data_raw(&raw const result) as c_int,
            result.result
        );
        result = (*(*ce).cb).complete_local.unwrap_unchecked()(ioh, result, cb_data);

        /* the callback should never transition to unknown */
        Assert!(PgAioResult::status_raw(&raw const result) != PGAIO_RS_UNKNOWN);
        i -= 1;
    }

    /*
     * Note that we don't save the result in ioh->distilled_result, the local
     * callback's result should not ever matter to other waiters. However, the
     * local backend does care, so we return the result as modified by local
     * callbacks, which then can be passed to ioh->report_return->result.
     */
    pgaio_debug_io!(
        DEBUG3,
        ioh,
        "io %-10d|op %-5s|target %-4s|state %-16s: after local completion: result: (status %s, id %u, error_data %d, result %d), raw_result: %d",
        pgaio_result_status_string(PgAioResult::status_raw(&raw const result)),
        PgAioResult::id_raw(&raw const result),
        PgAioResult::error_data_raw(&raw const result) as c_int,
        result.result,
        (*ioh).result
    );

    END_CRIT_SECTION();

    result
}
