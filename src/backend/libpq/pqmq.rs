/*-------------------------------------------------------------------------
 *
 * pqmq.rs
 *	  Use the frontend/backend protocol for communication over a shm_mq
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *	src/backend/libpq/pqmq.rs
 *
 * Ported from pqmq.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::{strcmp, strlen};
use pg_sys::*;

pg_check_decl!(pq_redirect_to_shm_mq(_, _));
pg_check_decl!(pq_set_parallel_leader(_, _));
pg_check_decl!(pq_parse_errornotice(_, _));

static mut pq_mq_handle: *mut shm_mq_handle = null_mut();
static mut pq_mq_busy: bool = false;
static mut pq_mq_parallel_leader_pid: pid_t = 0;
static mut pq_mq_parallel_leader_proc_number: ProcNumber = INVALID_PROC_NUMBER;

static PqCommMqMethods: PQcommMethods = PQcommMethods {
    comm_reset: Some(mq_comm_reset),
    flush: Some(mq_flush),
    flush_if_writable: Some(mq_flush_if_writable),
    is_send_pending: Some(mq_is_send_pending),
    putmessage: Some(mq_putmessage),
    putmessage_noblock: Some(mq_putmessage_noblock),
};

/*
 * Arrange to redirect frontend/backend protocol messages to a shared-memory
 * message queue.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_redirect_to_shm_mq(seg: *mut dsm_segment, mqh: *mut shm_mq_handle) {
    PqCommMethods = &raw const PqCommMqMethods;
    pq_mq_handle = mqh;
    whereToSendOutput = DestRemote;
    /* PG_PROTOCOL(3,2), an int, converted to ProtocolVersion (uint32) */
    FrontendProtocol = PG_PROTOCOL_LATEST as ProtocolVersion;
    on_dsm_detach(seg, Some(pq_cleanup_redirect_to_shm_mq), 0 as Datum);
}

/*
 * When the DSM that contains our shm_mq goes away, we need to stop sending
 * messages to it.
 */
#[allow(unused_variables)]
unsafe extern "C" fn pq_cleanup_redirect_to_shm_mq(seg: *mut dsm_segment, arg: Datum) {
    if !pq_mq_handle.is_null() {
        pfree(pq_mq_handle.cast());
        pq_mq_handle = null_mut();
    }
    whereToSendOutput = DestNone;
}

/*
 * Arrange to SendProcSignal() to the parallel leader each time we transmit
 * message data via the shm_mq.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_set_parallel_leader(pid: pid_t, procNumber: ProcNumber) {
    Assert!(core::ptr::eq(PqCommMethods, &raw const PqCommMqMethods));
    pq_mq_parallel_leader_pid = pid;
    pq_mq_parallel_leader_proc_number = procNumber;
}

unsafe extern "C" fn mq_comm_reset() {
    /* Nothing to do. */
}

unsafe extern "C" fn mq_flush() -> c_int {
    /* Nothing to do. */
    0
}

unsafe extern "C" fn mq_flush_if_writable() -> c_int {
    /* Nothing to do. */
    0
}

unsafe extern "C" fn mq_is_send_pending() -> bool {
    /* There's never anything pending. */
    false
}

/*
 * Transmit a libpq protocol message to the shared memory message queue
 * selected via pq_mq_handle.  We don't include a length word, because the
 * receiver will know the length of the message from shm_mq_receive().
 */
unsafe extern "C" fn mq_putmessage(msgtype: c_char, s: *const c_char, len: usize) -> c_int {
    /* uninitialized in the C */
    let mut iov: [shm_mq_iovec; 2] = core::mem::zeroed();
    let mut result: shm_mq_result;

    /*
     * If we're sending a message, and we have to wait because the queue is
     * full, and then we get interrupted, and that interrupt results in trying
     * to send another message, we respond by detaching the queue.  There's no
     * way to return to the original context, but even if there were, just
     * queueing the message would amount to indefinitely postponing the
     * response to the interrupt.  So we do this instead.
     */
    if pq_mq_busy {
        if !pq_mq_handle.is_null() {
            shm_mq_detach(pq_mq_handle);
            pq_mq_handle = null_mut();
        }
        return EOF;
    }

    /*
     * If the message queue is already gone, just ignore the message. This
     * doesn't necessarily indicate a problem; for example, DEBUG messages can
     * be generated late in the shutdown sequence, after all DSMs have already
     * been detached.
     */
    if pq_mq_handle.is_null() {
        return 0;
    }

    pq_mq_busy = true;

    iov[0].data = &raw const msgtype;
    iov[0].len = 1;
    iov[1].data = s;
    iov[1].len = len;

    loop {
        /*
         * Immediately notify the receiver by passing force_flush as true so
         * that the shared memory value is updated before we send the parallel
         * message signal right after this.
         */
        Assert!(!pq_mq_handle.is_null());
        result = shm_mq_sendv(pq_mq_handle, iov.as_mut_ptr(), 2, true, true);

        if pq_mq_parallel_leader_pid != 0 {
            if IsLogicalParallelApplyWorker() {
                SendProcSignal(
                    pq_mq_parallel_leader_pid,
                    PROCSIG_PARALLEL_APPLY_MESSAGE,
                    pq_mq_parallel_leader_proc_number,
                );
            } else if AmRepackWorker() {
                SendProcSignal(
                    pq_mq_parallel_leader_pid,
                    PROCSIG_REPACK_MESSAGE,
                    pq_mq_parallel_leader_proc_number,
                );
            } else {
                Assert!(IsParallelWorker());
                SendProcSignal(
                    pq_mq_parallel_leader_pid,
                    PROCSIG_PARALLEL_MESSAGE,
                    pq_mq_parallel_leader_proc_number,
                );
            }
        }

        if result != SHM_MQ_WOULD_BLOCK {
            break;
        }

        let _ = WaitLatch(
            MyLatch,
            WL_LATCH_SET | WL_EXIT_ON_PM_DEATH,
            0,
            WAIT_EVENT_MESSAGE_QUEUE_PUT_MESSAGE,
        );
        ResetLatch(MyLatch);
        CHECK_FOR_INTERRUPTS();
    }

    pq_mq_busy = false;

    Assert!(result == SHM_MQ_SUCCESS || result == SHM_MQ_DETACHED);
    if result != SHM_MQ_SUCCESS {
        return EOF;
    }
    0
}

#[allow(unused_variables)]
unsafe extern "C" fn mq_putmessage_noblock(msgtype: c_char, s: *const c_char, len: usize) {
    pg_func!(mq_putmessage_noblock);
    /*
     * While the shm_mq machinery does support sending a message in
     * non-blocking mode, there's currently no way to try sending beginning to
     * send the message that doesn't also commit us to completing the
     * transmission.  This could be improved in the future, but for now we
     * don't need it.
     */
    elog!(ERROR, "not currently supported");
}

/*
 * Parse an ErrorResponse or NoticeResponse payload and populate an ErrorData
 * structure with the results.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_parse_errornotice(msg: StringInfo, edata: *mut ErrorData) {
    pg_func!(pq_parse_errornotice);
    /* Initialize edata with reasonable defaults. */
    MemSet(edata, 0, size_of::<ErrorData>());
    (*edata).elevel = ERROR;
    (*edata).assoc_context = CurrentMemoryContext;

    /* Loop over fields and extract each one. */
    loop {
        /* int converted to char */
        let code: c_char = pq_getmsgbyte(msg) as c_char;
        let value: *const c_char;

        if code == b'\0' as c_char {
            pq_getmsgend(msg);
            break;
        }
        value = pq_getmsgrawstring(msg);

        /* code, a char, compared as its byte: the labels are ASCII */
        match code as u8 {
            PG_DIAG_SEVERITY => { /* ignore, trusting we'll get a nonlocalized version */ }
            PG_DIAG_SEVERITY_NONLOCALIZED => {
                if strcmp(value, c"DEBUG".as_ptr()) == 0 {
                    /*
                     * We can't reconstruct the exact DEBUG level, but
                     * presumably it was >= client_min_messages, so select
                     * DEBUG1 to ensure we'll pass it on to the client.
                     */
                    (*edata).elevel = DEBUG1;
                } else if strcmp(value, c"LOG".as_ptr()) == 0 {
                    /*
                     * It can't be LOG_SERVER_ONLY, or the worker wouldn't
                     * have sent it to us; so LOG is the correct value.
                     */
                    (*edata).elevel = LOG;
                } else if strcmp(value, c"INFO".as_ptr()) == 0 {
                    (*edata).elevel = INFO;
                } else if strcmp(value, c"NOTICE".as_ptr()) == 0 {
                    (*edata).elevel = NOTICE;
                } else if strcmp(value, c"WARNING".as_ptr()) == 0 {
                    (*edata).elevel = WARNING;
                } else if strcmp(value, c"ERROR".as_ptr()) == 0 {
                    (*edata).elevel = ERROR;
                } else if strcmp(value, c"FATAL".as_ptr()) == 0 {
                    (*edata).elevel = FATAL;
                } else if strcmp(value, c"PANIC".as_ptr()) == 0 {
                    (*edata).elevel = PANIC;
                } else {
                    elog!(ERROR, "unrecognized error severity: \"%s\"", value);
                }
            }
            PG_DIAG_SQLSTATE => {
                if strlen(value) != 5 {
                    elog!(ERROR, "invalid SQLSTATE: \"%s\"", value);
                }
                (*edata).sqlerrcode = MAKE_SQLSTATE(
                    *value.offset(0) as c_int,
                    *value.offset(1) as c_int,
                    *value.offset(2) as c_int,
                    *value.offset(3) as c_int,
                    *value.offset(4) as c_int,
                );
            }
            PG_DIAG_MESSAGE_PRIMARY => {
                (*edata).message = pstrdup(value);
            }
            PG_DIAG_MESSAGE_DETAIL => {
                (*edata).detail = pstrdup(value);
            }
            PG_DIAG_MESSAGE_HINT => {
                (*edata).hint = pstrdup(value);
            }
            PG_DIAG_STATEMENT_POSITION => {
                (*edata).cursorpos = pg_strtoint32(value);
            }
            PG_DIAG_INTERNAL_POSITION => {
                (*edata).internalpos = pg_strtoint32(value);
            }
            PG_DIAG_INTERNAL_QUERY => {
                (*edata).internalquery = pstrdup(value);
            }
            PG_DIAG_CONTEXT => {
                (*edata).context = pstrdup(value);
            }
            PG_DIAG_SCHEMA_NAME => {
                (*edata).schema_name = pstrdup(value);
            }
            PG_DIAG_TABLE_NAME => {
                (*edata).table_name = pstrdup(value);
            }
            PG_DIAG_COLUMN_NAME => {
                (*edata).column_name = pstrdup(value);
            }
            PG_DIAG_DATATYPE_NAME => {
                (*edata).datatype_name = pstrdup(value);
            }
            PG_DIAG_CONSTRAINT_NAME => {
                (*edata).constraint_name = pstrdup(value);
            }
            PG_DIAG_SOURCE_FILE => {
                (*edata).filename = pstrdup(value);
            }
            PG_DIAG_SOURCE_LINE => {
                (*edata).lineno = pg_strtoint32(value);
            }
            PG_DIAG_SOURCE_FUNCTION => {
                (*edata).funcname = pstrdup(value);
            }
            _ => {
                elog!(ERROR, "unrecognized error field code: %d", code as c_int);
            }
        }
    }
}
