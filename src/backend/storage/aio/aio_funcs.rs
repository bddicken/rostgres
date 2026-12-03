/*-------------------------------------------------------------------------
 *
 * aio_funcs.rs
 *    AIO - SQL interface for AIO
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *    src/backend/storage/aio/aio_funcs.rs
 *
 * Ported from aio_funcs.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * pg_get_aios() reads the live handle without a lock, as the C does: plain
 * loads of generation and state around pg_read_barrier(), a memcpy() of the
 * handle and of its iovecs, and a re-check of generation and state after a
 * second pg_read_barrier().  `goto retry` is a `continue` of the inner loop,
 * `continue` of the C's for loop is a `continue 'handles` after the step,
 * and `goto display` is a `break 'display` out of a labelled block.
 */

use core::ffi::*;
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(pg_get_aios(_));

/*
 * Byte length of an iovec.
 */
unsafe fn iov_byte_length(iov: *const iovec, cnt: c_int) -> usize {
    let mut len: usize = 0;

    let mut i: c_int = 0;
    while i < cnt {
        len = len.wrapping_add((*iov.add(i as usize)).iov_len);
        i += 1;
    }

    len
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_aios(fcinfo: FunctionCallInfo) -> Datum {
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;

    InitMaterializedSRF(fcinfo, 0);

    /* #define PG_GET_AIOS_COLS	15 */
    const PG_GET_AIOS_COLS: usize = 15;

    let mut i: uint64 = 0;
    'handles: while i < (*pgaio_ctl).io_handle_count as uint64 {
        let mut live_ioh: *mut PgAioHandle = (*pgaio_ctl).io_handles.add(i as usize);
        let ioh_id: c_int = pgaio_io_get_id(live_ioh);
        let mut values: [Datum; PG_GET_AIOS_COLS] = [0; PG_GET_AIOS_COLS];
        let mut nulls: [bool; PG_GET_AIOS_COLS] = [false; PG_GET_AIOS_COLS];
        let mut owner: ProcNumber;
        let mut owner_proc: *mut PGPROC;
        let mut owner_pid: int32;
        let mut start_state: PgAioHandleState;
        let start_generation: uint64;
        /* uninitialized in the C; filled by memcpy() below */
        let mut ioh_copy: PgAioHandle = core::mem::zeroed();
        let mut iov_copy: MaybeUninit<[iovec; PG_IOV_MAX as usize]> = MaybeUninit::uninit();

        /*
         * There is no lock that could prevent the state of the IO to advance
         * concurrently - and we don't want to introduce one, as that would
         * introduce atomics into a very common path. Instead we
         *
         * 1) Determine the state + generation of the IO.
         *
         * 2) Copy the IO to local memory.
         *
         * 3) Check if state or generation of the IO changed. If the state
         * changed, retry, if the generation changed don't display the IO.
         */

        /* 1) from above */
        start_generation = (*live_ioh).generation;

        /*
         * Retry at this point, so we can accept changing states, but not
         * changing generations.
         */
        /* retry: */
        loop {
            pg_read_barrier();
            start_state = (*live_ioh).state as PgAioHandleState;

            if start_state == PGAIO_HS_IDLE {
                i += 1;
                continue 'handles;
            }

            /* 2) from above */
            memcpy(
                (&raw mut ioh_copy).cast::<c_void>(),
                live_ioh as *const c_void,
                size_of::<PgAioHandle>(),
            );

            /*
             * Safe to copy even if no iovec is used - we always reserve the
             * required space.
             */
            memcpy(
                iov_copy.as_mut_ptr().cast::<c_void>(),
                (*pgaio_ctl).iovecs.add(ioh_copy.iovec_off as usize) as *const c_void,
                /* int times size_t, computed in size_t */
                PG_IOV_MAX as usize * size_of::<iovec>(),
            );

            /*
             * Copy information about owner before 3) below, if the process exited
             * it'd have to wait for the IO to finish first, which we would detect
             * in 3).
             */
            owner = ioh_copy.owner_procno;
            owner_proc = GetPGProcByNumber(owner);
            owner_pid = (*owner_proc).pid;

            /* 3) from above */
            pg_read_barrier();

            /*
             * The IO completed and a new one was started with the same ID. Don't
             * display it - it really started after this function was called.
             * There be a risk of a livelock if we just retried endlessly, if IOs
             * complete very quickly.
             */
            if (*live_ioh).generation != start_generation {
                i += 1;
                continue 'handles;
            }

            /*
             * The IO's state changed while we were "rendering" it. Just start
             * from scratch. There's no risk of a livelock here, as an IO has a
             * limited sets of states it can be in, and state changes go only in a
             * single direction.
             */
            if (*live_ioh).state as PgAioHandleState != start_state {
                continue; /* goto retry */
            }

            break;
        }

        /*
         * Now that we have copied the IO into local memory and checked that
         * it's still in the same state, we are not allowed to access "live"
         * memory anymore. To make it slightly easier to catch such cases, set
         * the "live" pointers to NULL.
         */
        live_ioh = null_mut();
        owner_proc = null_mut();
        /* the C stores them and never reads them again */
        let _ = (live_ioh, owner_proc);

        'display: {
            /* column: owning pid */
            if owner_pid != 0 {
                values[0] = Int32GetDatum(owner_pid);
            } else {
                nulls[0] = true;
            }

            /* column: IO's id */
            values[1] = Int32GetDatum(ioh_id);

            /* column: IO's generation */
            values[2] = Int64GetDatum(start_generation as int64);

            /* column: IO's state */
            values[3] = CStringGetTextDatum(pgaio_io_get_state_name(&raw mut ioh_copy));

            /*
             * If the IO is in PGAIO_HS_HANDED_OUT state, none of the following
             * fields are valid yet (or are in the process of being set).
             * Therefore we don't want to display any other columns.
             */
            if start_state == PGAIO_HS_HANDED_OUT {
                memset(
                    (&raw mut nulls).cast::<bool>().add(4).cast::<c_void>(),
                    1,
                    (PG_GET_AIOS_COLS - 4) * size_of::<bool>(),
                );
                break 'display; /* goto display */
            }

            /* column: IO's operation */
            values[4] = CStringGetTextDatum(pgaio_io_get_op_name(&raw mut ioh_copy));

            /* columns: details about the IO's operation (offset, length) */
            match ioh_copy.op as PgAioOp {
                PGAIO_OP_INVALID => {
                    nulls[5] = true;
                    nulls[6] = true;
                }
                PGAIO_OP_READV => {
                    values[5] = Int64GetDatum(ioh_copy.op_data.read.offset as int64);
                    values[6] = Int64GetDatum(iov_byte_length(
                        iov_copy.as_ptr().cast::<iovec>(),
                        ioh_copy.op_data.read.iov_length as c_int,
                    ) as int64);
                }
                PGAIO_OP_WRITEV => {
                    values[5] = Int64GetDatum(ioh_copy.op_data.write.offset as int64);
                    values[6] = Int64GetDatum(iov_byte_length(
                        iov_copy.as_ptr().cast::<iovec>(),
                        ioh_copy.op_data.write.iov_length as c_int,
                    ) as int64);
                }
                /* no case label matches: the C's switch does nothing */
                _ => {}
            }

            /* column: IO's target */
            values[7] = CStringGetTextDatum(pgaio_io_get_target_name(&raw mut ioh_copy));

            /* column: length of IO's data array */
            values[8] = Int16GetDatum(ioh_copy.handle_data_len as int16);

            /* column: raw result (i.e. some form of syscall return value) */
            if start_state == PGAIO_HS_COMPLETED_IO
                || start_state == PGAIO_HS_COMPLETED_SHARED
                || start_state == PGAIO_HS_COMPLETED_LOCAL
            {
                values[9] = Int32GetDatum(ioh_copy.result);
            } else {
                nulls[9] = true;
            }

            /*
             * column: result in the higher level representation (unknown if not
             * finished)
             */
            values[10] = CStringGetTextDatum(pgaio_result_status_string(PgAioResult::status_raw(
                &raw const ioh_copy.distilled_result,
            )));

            /* column: target description */
            values[11] = CStringGetTextDatum(pgaio_io_get_target_description(&raw mut ioh_copy));

            /* columns: one for each flag */
            values[12] =
                BoolGetDatum((ioh_copy.flags as c_int & PGAIO_HF_SYNCHRONOUS as c_int) != 0);
            values[13] =
                BoolGetDatum((ioh_copy.flags as c_int & PGAIO_HF_REFERENCES_LOCAL as c_int) != 0);
            values[14] = BoolGetDatum((ioh_copy.flags as c_int & PGAIO_HF_BUFFERED as c_int) != 0);
        }

        /* display: */
        tuplestore_putvalues(
            (*rsinfo).setResult,
            (*rsinfo).setDesc,
            (&raw const values).cast::<Datum>(),
            (&raw const nulls).cast::<bool>(),
        );
        i += 1;
    }

    0 as Datum
}
