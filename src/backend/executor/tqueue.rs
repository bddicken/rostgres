/*-------------------------------------------------------------------------
 *
 * tqueue.rs
 *	  Use shm_mq to send & receive tuples between parallel backends
 *
 * A DestReceiver of type DestTupleQueue, which is a TQueueDestReceiver
 * under the hood, writes tuples from the executor to a shm_mq.
 *
 * A TupleQueueReader reads tuples from a shm_mq and returns the tuples.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/executor/tqueue.rs
 *
 * Ported from tqueue.c.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::c_int;
use core::ffi::c_void;
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(CreateTupleQueueDestReceiver(_));
pg_check_decl!(CreateTupleQueueReader(_));
pg_check_decl!(DestroyTupleQueueReader(_));
pg_check_decl!(TupleQueueReaderNext(_, _, _));

/*
 * DestReceiver object's private contents
 *
 * queue is a pointer to data supplied by DestReceiver's caller.
 */
#[repr(C)]
struct TQueueDestReceiver {
    pub_: DestReceiver,        /* public fields */
    queue: *mut shm_mq_handle, /* shm_mq to send to */
}

/*
 * TupleQueueReader object's private contents
 *
 * queue is a pointer to data supplied by reader's caller.
 *
 * "typedef struct TupleQueueReader TupleQueueReader" is in tqueue.h
 *
 * The bindings have it as an opaque type; this definition shadows it in
 * this file.  The exported functions take and return
 * pg_sys::TupleQueueReader, as their declarations say, and convert the
 * pointer on the way in or out.
 */
#[repr(C)]
struct TupleQueueReader {
    queue: *mut shm_mq_handle, /* shm_mq to receive from */
}

/* Layouts as the C compiler gives them (sizeof/offsetof against the 19.0 headers). */
const _: () = assert!(size_of::<TQueueDestReceiver>() == 48);
const _: () = assert!(offset_of!(TQueueDestReceiver, pub_) == 0);
const _: () = assert!(offset_of!(TQueueDestReceiver, queue) == 40);
const _: () = assert!(size_of::<TupleQueueReader>() == 8);
const _: () = assert!(offset_of!(TupleQueueReader, queue) == 0);

/*
 * Receive a tuple from a query, and send it to the designated shm_mq.
 *
 * Returns true if successful, false if shm_mq has been detached.
 */
unsafe extern "C" fn tqueueReceiveSlot(
    slot: *mut TupleTableSlot,
    self_: *mut DestReceiver,
) -> bool {
    pg_func!(tqueueReceiveSlot);
    let tqueue: *mut TQueueDestReceiver = self_ as *mut TQueueDestReceiver;
    let tuple: MinimalTuple;
    let result: shm_mq_result;
    let mut should_free: bool = false; /* uninitialized in the C; the callee sets it */

    /* Send the tuple itself. */
    tuple = ExecFetchSlotMinimalTuple(slot, &raw mut should_free);
    result = shm_mq_send(
        (*tqueue).queue,
        (*tuple).t_len as Size,
        tuple as *const c_void,
        false,
        false,
    );

    if should_free {
        pfree(tuple as *mut c_void);
    }

    /* Check for failure. */
    if result == SHM_MQ_DETACHED {
        return false;
    } else if result != SHM_MQ_SUCCESS {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("could not send tuple to shared-memory queue")
        );
    }

    true
}

/*
 * Prepare to receive tuples from executor.
 */
#[allow(unused_variables)]
unsafe extern "C" fn tqueueStartupReceiver(
    self_: *mut DestReceiver,
    operation: c_int,
    typeinfo: TupleDesc,
) {
    /* do nothing */
}

/*
 * Clean up at end of an executor run
 */
unsafe extern "C" fn tqueueShutdownReceiver(self_: *mut DestReceiver) {
    let tqueue: *mut TQueueDestReceiver = self_ as *mut TQueueDestReceiver;

    if !(*tqueue).queue.is_null() {
        shm_mq_detach((*tqueue).queue);
    }
    (*tqueue).queue = null_mut();
}

/*
 * Destroy receiver when done with it
 */
unsafe extern "C" fn tqueueDestroyReceiver(self_: *mut DestReceiver) {
    let tqueue: *mut TQueueDestReceiver = self_ as *mut TQueueDestReceiver;

    /* We probably already detached from queue, but let's be sure */
    if !(*tqueue).queue.is_null() {
        shm_mq_detach((*tqueue).queue);
    }
    pfree(self_ as *mut c_void);
}

/*
 * Create a DestReceiver that writes tuples to a tuple queue.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateTupleQueueDestReceiver(
    handle: *mut shm_mq_handle,
) -> *mut DestReceiver {
    let self_: *mut TQueueDestReceiver;

    self_ = palloc0_object::<TQueueDestReceiver>();

    (*self_).pub_.receiveSlot = Some(tqueueReceiveSlot);
    (*self_).pub_.rStartup = Some(tqueueStartupReceiver);
    (*self_).pub_.rShutdown = Some(tqueueShutdownReceiver);
    (*self_).pub_.rDestroy = Some(tqueueDestroyReceiver);
    (*self_).pub_.mydest = DestTupleQueue;
    (*self_).queue = handle;

    self_ as *mut DestReceiver
}

/*
 * Create a tuple queue reader.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateTupleQueueReader(
    handle: *mut shm_mq_handle,
) -> *mut pg_sys::TupleQueueReader {
    let reader: *mut TupleQueueReader = palloc0_object::<TupleQueueReader>();

    (*reader).queue = handle;

    reader as *mut pg_sys::TupleQueueReader
}

/*
 * Destroy a tuple queue reader.
 *
 * Note: cleaning up the underlying shm_mq is the caller's responsibility.
 * We won't access it here, as it may be detached already.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DestroyTupleQueueReader(reader: *mut pg_sys::TupleQueueReader) {
    pfree(reader as *mut c_void);
}

/*
 * Fetch a tuple from a tuple queue reader.
 *
 * The return value is NULL if there are no remaining tuples or if
 * nowait = true and no tuple is ready to return.  *done, if not NULL,
 * is set to true when there are no remaining tuples and otherwise to false.
 *
 * The returned tuple, if any, is either in shared memory or a private buffer
 * and should not be freed.  The pointer is invalid after the next call to
 * TupleQueueReaderNext().
 *
 * Even when shm_mq_receive() returns SHM_MQ_WOULD_BLOCK, this can still
 * accumulate bytes from a partially-read message, so it's useful to call
 * this with nowait = true even if nothing is returned.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TupleQueueReaderNext(
    reader: *mut pg_sys::TupleQueueReader,
    nowait: bool,
    done: *mut bool,
) -> MinimalTuple {
    let reader: *mut TupleQueueReader = reader as *mut TupleQueueReader;
    let tuple: MinimalTuple;
    let result: shm_mq_result;
    let mut nbytes: Size = 0; /* uninitialized in the C; the callee sets it */
    let mut data: *mut c_void = null_mut(); /* uninitialized in the C; the callee sets it */

    if !done.is_null() {
        *done = false;
    }

    /* Attempt to read a message. */
    result = shm_mq_receive((*reader).queue, &raw mut nbytes, &raw mut data, nowait);

    /* If queue is detached, set *done and return NULL. */
    if result == SHM_MQ_DETACHED {
        if !done.is_null() {
            *done = true;
        }
        return null_mut();
    }

    /* In non-blocking mode, bail out if no message ready yet. */
    if result == SHM_MQ_WOULD_BLOCK {
        return null_mut();
    }
    Assert!(result == SHM_MQ_SUCCESS);

    /*
     * Return a pointer to the queue memory directly (which had better be
     * sufficiently aligned).
     */
    tuple = data as MinimalTuple;
    Assert!((*tuple).t_len as Size == nbytes);

    tuple
}
