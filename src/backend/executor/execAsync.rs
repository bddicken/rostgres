/*-------------------------------------------------------------------------
 *
 * execAsync.rs
 *	  Support routines for asynchronous execution
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/executor/execAsync.rs
 *
 * Ported from execAsync.c.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::c_int;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(ExecAsyncRequest(_));
pg_check_decl!(ExecAsyncConfigureWait(_));
pg_check_decl!(ExecAsyncNotify(_));
pg_check_decl!(ExecAsyncResponse(_));
pg_check_decl!(ExecAsyncRequestDone(_, _));
pg_check_decl!(ExecAsyncRequestPending(_));

/*
 * Asynchronously request a tuple from a designed async-capable node.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecAsyncRequest(areq: *mut AsyncRequest) {
    pg_func!(ExecAsyncRequest);
    if !(*(*areq).requestee).chgParam.is_null() {
        /* something changed? */
        ExecReScan((*areq).requestee); /* let ReScan handle this */
    }

    /* must provide our own instrumentation support */
    if !(*(*areq).requestee).instrument.is_null() {
        InstrStartNode((*(*areq).requestee).instrument);
    }

    match nodeTag((*areq).requestee) {
        T_ForeignScanState => {
            ExecAsyncForeignScanRequest(areq);
        }
        _ => {
            /* If the node doesn't support async, caller messed up. */
            elog!(
                ERROR,
                "unrecognized node type: %d",
                nodeTag((*areq).requestee) as c_int
            );
        }
    }

    ExecAsyncResponse(areq);

    /* must provide our own instrumentation support */
    if !(*(*areq).requestee).instrument.is_null() {
        InstrStopNode(
            (*(*areq).requestee).instrument,
            if TupIsNull((*areq).result) { 0.0 } else { 1.0 },
        );
    }
}

/*
 * Give the asynchronous node a chance to configure the file descriptor event
 * for which it wishes to wait.  We expect the node-type specific callback to
 * make a single call of the following form:
 *
 * AddWaitEventToSet(set, WL_SOCKET_READABLE, fd, NULL, areq);
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecAsyncConfigureWait(areq: *mut AsyncRequest) {
    pg_func!(ExecAsyncConfigureWait);
    /* must provide our own instrumentation support */
    if !(*(*areq).requestee).instrument.is_null() {
        InstrStartNode((*(*areq).requestee).instrument);
    }

    match nodeTag((*areq).requestee) {
        T_ForeignScanState => {
            ExecAsyncForeignScanConfigureWait(areq);
        }
        _ => {
            /* If the node doesn't support async, caller messed up. */
            elog!(
                ERROR,
                "unrecognized node type: %d",
                nodeTag((*areq).requestee) as c_int
            );
        }
    }

    /* must provide our own instrumentation support */
    if !(*(*areq).requestee).instrument.is_null() {
        InstrStopNode((*(*areq).requestee).instrument, 0.0);
    }
}

/*
 * Call the asynchronous node back when a relevant event has occurred.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecAsyncNotify(areq: *mut AsyncRequest) {
    pg_func!(ExecAsyncNotify);
    /* must provide our own instrumentation support */
    if !(*(*areq).requestee).instrument.is_null() {
        InstrStartNode((*(*areq).requestee).instrument);
    }

    match nodeTag((*areq).requestee) {
        T_ForeignScanState => {
            ExecAsyncForeignScanNotify(areq);
        }
        _ => {
            /* If the node doesn't support async, caller messed up. */
            elog!(
                ERROR,
                "unrecognized node type: %d",
                nodeTag((*areq).requestee) as c_int
            );
        }
    }

    ExecAsyncResponse(areq);

    /* must provide our own instrumentation support */
    if !(*(*areq).requestee).instrument.is_null() {
        InstrStopNode(
            (*(*areq).requestee).instrument,
            if TupIsNull((*areq).result) { 0.0 } else { 1.0 },
        );
    }
}

/*
 * Call the requestor back when an asynchronous node has produced a result.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecAsyncResponse(areq: *mut AsyncRequest) {
    pg_func!(ExecAsyncResponse);
    match nodeTag((*areq).requestor) {
        T_AppendState => {
            ExecAsyncAppendResponse(areq);
        }
        _ => {
            /* If the node doesn't support async, caller messed up. */
            elog!(
                ERROR,
                "unrecognized node type: %d",
                nodeTag((*areq).requestor) as c_int
            );
        }
    }
}

/*
 * A requestee node should call this function to deliver the tuple to its
 * requestor node.  The requestee node can call this from its ExecAsyncRequest
 * or ExecAsyncNotify callback.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecAsyncRequestDone(
    areq: *mut AsyncRequest,
    result: *mut TupleTableSlot,
) {
    (*areq).request_complete = true;
    (*areq).result = result;
}

/*
 * A requestee node should call this function to indicate that it is pending
 * for a callback.  The requestee node can call this from its ExecAsyncRequest
 * or ExecAsyncNotify callback.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecAsyncRequestPending(areq: *mut AsyncRequest) {
    (*areq).callback_pending = true;
    (*areq).request_complete = false;
    (*areq).result = null_mut();
}
