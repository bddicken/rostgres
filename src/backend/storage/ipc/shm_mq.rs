/*-------------------------------------------------------------------------
 *
 * shm_mq.c
 *	  single-reader, single-writer shared memory message queue
 *
 * Both the sender and the receiver must have a PGPROC; their respective
 * process latches are used for synchronization.  Only the sender may send,
 * and only the receiver may receive.  This is intended to allow a user
 * backend to communicate with worker backends that it has registered.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/backend/storage/ipc/shm_mq.c
 *
 * Ported from shm_mq.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(shm_mq_create(_, _));
pg_check_decl!(shm_mq_set_receiver(_, _));
pg_check_decl!(shm_mq_set_sender(_, _));
pg_check_decl!(shm_mq_get_receiver(_));
pg_check_decl!(shm_mq_get_sender(_));
pg_check_decl!(shm_mq_attach(_, _, _));
pg_check_decl!(shm_mq_set_handle(_, _));
pg_check_decl!(shm_mq_send(_, _, _, _, _));
pg_check_decl!(shm_mq_sendv(_, _, _, _, _));
pg_check_decl!(shm_mq_receive(_, _, _, _));
pg_check_decl!(shm_mq_wait_for_attach(_));
pg_check_decl!(shm_mq_detach(_));
pg_check_decl!(shm_mq_get_queue(_));

/*
 * This structure represents the actual queue, stored in shared memory.
 *
 * Some notes on synchronization:
 *
 * mq_receiver and mq_bytes_read can only be changed by the receiver; and
 * mq_sender and mq_bytes_written can only be changed by the sender.
 * mq_receiver and mq_sender are protected by mq_mutex, although, importantly,
 * they cannot change once set, and thus may be read without a lock once this
 * is known to be the case.
 *
 * mq_bytes_read and mq_bytes_written are not protected by the mutex.  Instead,
 * they are written atomically using 8 byte loads and stores.  Memory barriers
 * must be carefully used to synchronize reads and writes of these values with
 * reads and writes of the actual data in mq_ring.
 *
 * mq_detached needs no locking.  It can be set by either the sender or the
 * receiver, but only ever from false to true, so redundant writes don't
 * matter.  It is important that if we set mq_detached and then set the
 * counterparty's latch, the counterparty must be certain to see the change
 * after waking up.  Since SetLatch begins with a memory barrier and ResetLatch
 * ends with one, this should be OK.
 *
 * mq_ring_size and mq_ring_offset never change after initialization, and
 * can therefore be read without the lock.
 *
 * Importantly, mq_ring can be safely read and written without a lock.
 * At any given time, the difference between mq_bytes_read and
 * mq_bytes_written defines the number of bytes within mq_ring that contain
 * unread data, and mq_bytes_read defines the position where those bytes
 * begin.  The sender can increase the number of unread bytes at any time,
 * but only the receiver can give license to overwrite those bytes, by
 * incrementing mq_bytes_read.  Therefore, it's safe for the receiver to read
 * the unread bytes it knows to be present without the lock.  Conversely,
 * the sender can write to the unused portion of the ring buffer without
 * the lock, because nobody else can be reading or writing those bytes.  The
 * receiver could be making more bytes unused by incrementing mq_bytes_read,
 * but that's OK.  Note that it would be unsafe for the receiver to read any
 * data it's already marked as read, or to write any data; and it would be
 * unsafe for the sender to reread any data after incrementing
 * mq_bytes_written, but fortunately there's no need for any of that.
 *
 * storage/shm_mq.h only declares the struct; this definition shadows the
 * opaque pg_sys::shm_mq, which the exported functions take and return.
 */
#[repr(C)]
struct shm_mq {
    mq_mutex: slock_t,
    mq_receiver: *mut PGPROC,
    mq_sender: *mut PGPROC,
    mq_bytes_read: pg_atomic_uint64,
    mq_bytes_written: pg_atomic_uint64,
    mq_ring_size: Size,
    mq_detached: bool,
    mq_ring_offset: uint8,
    mq_ring: [c_char; 0], /* FLEXIBLE_ARRAY_MEMBER */
}

/* the C's layout (LP64; slock_t is 4 bytes on arm64, 1 on x86-64) */
const _: () = assert!(size_of::<shm_mq>() == 56);
const _: () = assert!(core::mem::align_of::<shm_mq>() == 8);
const _: () = assert!(offset_of!(shm_mq, mq_mutex) == 0);
const _: () = assert!(offset_of!(shm_mq, mq_receiver) == 8);
const _: () = assert!(offset_of!(shm_mq, mq_sender) == 16);
const _: () = assert!(offset_of!(shm_mq, mq_bytes_read) == 24);
const _: () = assert!(offset_of!(shm_mq, mq_bytes_written) == 32);
const _: () = assert!(offset_of!(shm_mq, mq_ring_size) == 40);
const _: () = assert!(offset_of!(shm_mq, mq_detached) == 48);
const _: () = assert!(offset_of!(shm_mq, mq_ring_offset) == 49);
const _: () = assert!(offset_of!(shm_mq, mq_ring) == 50);

/*
 * This structure is a backend-private handle for access to a queue.
 *
 * mqh_queue is a pointer to the queue we've attached, and mqh_segment is
 * an optional pointer to the dynamic shared memory segment that contains it.
 * (If mqh_segment is provided, we register an on_dsm_detach callback to
 * make sure we detach from the queue before detaching from DSM.)
 *
 * If this queue is intended to connect the current process with a background
 * worker that started it, the user can pass a pointer to the worker handle
 * to shm_mq_attach(), and we'll store it in mqh_handle.  The point of this
 * is to allow us to begin sending to or receiving from that queue before the
 * process we'll be communicating with has even been started.  If it fails
 * to start, the handle will allow us to notice that and fail cleanly, rather
 * than waiting forever; see shm_mq_wait_internal.  This is mostly useful in
 * simple cases - e.g. where there are just 2 processes communicating; in
 * more complex scenarios, every process may not have a BackgroundWorkerHandle
 * available, or may need to watch for the failure of more than one other
 * process at a time.
 *
 * When a message exists as a contiguous chunk of bytes in the queue - that is,
 * it is smaller than the size of the ring buffer and does not wrap around
 * the end - we return the message to the caller as a pointer into the buffer.
 * For messages that are larger or happen to wrap, we reassemble the message
 * locally by copying the chunks into a backend-local buffer.  mqh_buffer is
 * the buffer, and mqh_buflen is the number of bytes allocated for it.
 *
 * mqh_send_pending, is number of bytes that is written to the queue but not
 * yet updated in the shared memory.  We will not update it until the written
 * data is 1/4th of the ring size or the tuple queue is full.  This will
 * prevent frequent CPU cache misses, and it will also avoid frequent
 * SetLatch() calls, which are quite expensive.
 *
 * mqh_partial_bytes, mqh_expected_bytes, and mqh_length_word_complete
 * are used to track the state of non-blocking operations.  When the caller
 * attempts a non-blocking operation that returns SHM_MQ_WOULD_BLOCK, they
 * are expected to retry the call at a later time with the same argument;
 * we need to retain enough state to pick up where we left off.
 * mqh_length_word_complete tracks whether we are done sending or receiving
 * (whichever we're doing) the entire length word.  mqh_partial_bytes tracks
 * the number of bytes read or written for either the length word or the
 * message itself, and mqh_expected_bytes - which is used only for reads -
 * tracks the expected total size of the payload.
 *
 * mqh_counterparty_attached tracks whether we know the counterparty to have
 * attached to the queue at some previous point.  This lets us avoid some
 * mutex acquisitions.
 *
 * mqh_context is the memory context in effect at the time we attached to
 * the shm_mq.  The shm_mq_handle itself is allocated in this context, and
 * we make sure any other allocations we do happen in this context as well,
 * to avoid nasty surprises.
 *
 * storage/shm_mq.h only declares the struct; this definition shadows the
 * opaque pg_sys::shm_mq_handle.
 */
#[repr(C)]
struct shm_mq_handle {
    mqh_queue: *mut shm_mq,
    mqh_segment: *mut dsm_segment,
    mqh_handle: *mut BackgroundWorkerHandle,
    mqh_buffer: *mut c_char,
    mqh_buflen: Size,
    mqh_consume_pending: Size,
    mqh_send_pending: Size,
    mqh_partial_bytes: Size,
    mqh_expected_bytes: Size,
    mqh_length_word_complete: bool,
    mqh_counterparty_attached: bool,
    mqh_context: MemoryContext,
}

const _: () = assert!(size_of::<shm_mq_handle>() == 88);
const _: () = assert!(offset_of!(shm_mq_handle, mqh_queue) == 0);
const _: () = assert!(offset_of!(shm_mq_handle, mqh_segment) == 8);
const _: () = assert!(offset_of!(shm_mq_handle, mqh_handle) == 16);
const _: () = assert!(offset_of!(shm_mq_handle, mqh_buffer) == 24);
const _: () = assert!(offset_of!(shm_mq_handle, mqh_buflen) == 32);
const _: () = assert!(offset_of!(shm_mq_handle, mqh_consume_pending) == 40);
const _: () = assert!(offset_of!(shm_mq_handle, mqh_send_pending) == 48);
const _: () = assert!(offset_of!(shm_mq_handle, mqh_partial_bytes) == 56);
const _: () = assert!(offset_of!(shm_mq_handle, mqh_expected_bytes) == 64);
const _: () = assert!(offset_of!(shm_mq_handle, mqh_length_word_complete) == 72);
const _: () = assert!(offset_of!(shm_mq_handle, mqh_counterparty_attached) == 73);
const _: () = assert!(offset_of!(shm_mq_handle, mqh_context) == 80);

/*
 * static void shm_mq_detach_internal(shm_mq *mq);
 * static shm_mq_result shm_mq_send_bytes(shm_mq_handle *mqh, Size nbytes,
 *                                        const void *data, bool nowait, Size *bytes_written);
 * static shm_mq_result shm_mq_receive_bytes(shm_mq_handle *mqh,
 *                                           Size bytes_needed, bool nowait, Size *nbytesp,
 *                                           void **datap);
 * static bool shm_mq_counterparty_gone(shm_mq *mq,
 *                                      BackgroundWorkerHandle *handle);
 * static bool shm_mq_wait_internal(shm_mq *mq, PGPROC **ptr,
 *                                  BackgroundWorkerHandle *handle);
 * static void shm_mq_inc_bytes_read(shm_mq *mq, Size n);
 * static void shm_mq_inc_bytes_written(shm_mq *mq, Size n);
 * static void shm_mq_detach_callback(dsm_segment *seg, Datum arg);
 */

/* Minimum queue size is enough for header and at least one chunk of data. */
#[unsafe(no_mangle)]
pub static shm_mq_minimum_size: Size =
    MAXALIGN(offset_of!(shm_mq, mq_ring)) + MAXIMUM_ALIGNOF as usize;

/* shm_mq_minimum_size has the type storage/shm_mq.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const Size; 2] = [
            &raw const pg_sys::shm_mq_minimum_size,
            &raw const shm_mq_minimum_size,
        ];
    }
};

const MQH_INITIAL_BUFSIZE: c_int = 8192;

/* &mq->mq_ring[i], without a bounds check, as in the C. */
#[inline(always)]
unsafe fn mq_ring_at(mq: *mut shm_mq, i: Size) -> *mut c_char {
    (&raw mut (*mq).mq_ring as *mut c_char).wrapping_add(i)
}

/*
 * Initialize a new shared message queue.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shm_mq_create(
    address: *mut c_void,
    mut size: Size,
) -> *mut pg_sys::shm_mq {
    let mq: *mut shm_mq = address as *mut shm_mq;
    let data_offset: Size = MAXALIGN(offset_of!(shm_mq, mq_ring));

    /* If the size isn't MAXALIGN'd, just discard the odd bytes. */
    size = MAXALIGN_DOWN(size);

    /* Queue size must be large enough to hold some data. */
    Assert!(size > data_offset);

    /* Initialize queue header. */
    SpinLockInit(&raw mut (*mq).mq_mutex);
    (*mq).mq_receiver = null_mut();
    (*mq).mq_sender = null_mut();
    pg_atomic_init_u64(&raw mut (*mq).mq_bytes_read, 0);
    pg_atomic_init_u64(&raw mut (*mq).mq_bytes_written, 0);
    (*mq).mq_ring_size = size.wrapping_sub(data_offset);
    (*mq).mq_detached = false;
    /* data_offset - offsetof(shm_mq, mq_ring) is below MAXIMUM_ALIGNOF */
    (*mq).mq_ring_offset = (data_offset - offset_of!(shm_mq, mq_ring)) as uint8;

    mq as *mut pg_sys::shm_mq
}

/*
 * Set the identity of the process that will receive from a shared message
 * queue.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shm_mq_set_receiver(mq: *mut pg_sys::shm_mq, proc_: *mut PGPROC) {
    let mq: *mut shm_mq = mq as *mut shm_mq;
    let sender: *mut PGPROC;

    SpinLockAcquire(&raw mut (*mq).mq_mutex);
    Assert!((*mq).mq_receiver.is_null());
    (*mq).mq_receiver = proc_;
    sender = (*mq).mq_sender;
    SpinLockRelease(&raw mut (*mq).mq_mutex);

    if !sender.is_null() {
        SetLatch(&raw mut (*sender).procLatch);
    }
}

/*
 * Set the identity of the process that will send to a shared message queue.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shm_mq_set_sender(mq: *mut pg_sys::shm_mq, proc_: *mut PGPROC) {
    let mq: *mut shm_mq = mq as *mut shm_mq;
    let receiver: *mut PGPROC;

    SpinLockAcquire(&raw mut (*mq).mq_mutex);
    Assert!((*mq).mq_sender.is_null());
    (*mq).mq_sender = proc_;
    receiver = (*mq).mq_receiver;
    SpinLockRelease(&raw mut (*mq).mq_mutex);

    if !receiver.is_null() {
        SetLatch(&raw mut (*receiver).procLatch);
    }
}

/*
 * Get the configured receiver.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shm_mq_get_receiver(mq: *mut pg_sys::shm_mq) -> *mut PGPROC {
    let mq: *mut shm_mq = mq as *mut shm_mq;
    let receiver: *mut PGPROC;

    SpinLockAcquire(&raw mut (*mq).mq_mutex);
    receiver = (*mq).mq_receiver;
    SpinLockRelease(&raw mut (*mq).mq_mutex);

    receiver
}

/*
 * Get the configured sender.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shm_mq_get_sender(mq: *mut pg_sys::shm_mq) -> *mut PGPROC {
    let mq: *mut shm_mq = mq as *mut shm_mq;
    let sender: *mut PGPROC;

    SpinLockAcquire(&raw mut (*mq).mq_mutex);
    sender = (*mq).mq_sender;
    SpinLockRelease(&raw mut (*mq).mq_mutex);

    sender
}

/*
 * Attach to a shared message queue so we can send or receive messages.
 *
 * The memory context in effect at the time this function is called should
 * be one which will last for at least as long as the message queue itself.
 * We'll allocate the handle in that context, and future allocations that
 * are needed to buffer incoming data will happen in that context as well.
 *
 * If seg != NULL, the queue will be automatically detached when that dynamic
 * shared memory segment is detached.
 *
 * If handle != NULL, the queue can be read or written even before the
 * other process has attached.  We'll wait for it to do so if needed.  The
 * handle must be for a background worker initialized with bgw_notify_pid
 * equal to our PID.
 *
 * shm_mq_detach() should be called when done.  This will free the
 * shm_mq_handle and mark the queue itself as detached, so that our
 * counterpart won't get stuck waiting for us to fill or drain the queue
 * after we've already lost interest.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shm_mq_attach(
    mq: *mut pg_sys::shm_mq,
    seg: *mut dsm_segment,
    handle: *mut BackgroundWorkerHandle,
) -> *mut pg_sys::shm_mq_handle {
    let mq: *mut shm_mq = mq as *mut shm_mq;
    let mqh: *mut shm_mq_handle = palloc_object::<shm_mq_handle>();

    Assert!((*mq).mq_receiver == MyProc || (*mq).mq_sender == MyProc);
    (*mqh).mqh_queue = mq;
    (*mqh).mqh_segment = seg;
    (*mqh).mqh_handle = handle;
    (*mqh).mqh_buffer = null_mut();
    (*mqh).mqh_buflen = 0;
    (*mqh).mqh_consume_pending = 0;
    (*mqh).mqh_send_pending = 0;
    (*mqh).mqh_partial_bytes = 0;
    (*mqh).mqh_expected_bytes = 0;
    (*mqh).mqh_length_word_complete = false;
    (*mqh).mqh_counterparty_attached = false;
    (*mqh).mqh_context = CurrentMemoryContext;

    if !seg.is_null() {
        on_dsm_detach(seg, Some(shm_mq_detach_callback), PointerGetDatum(mq));
    }

    mqh as *mut pg_sys::shm_mq_handle
}

/*
 * Associate a BackgroundWorkerHandle with a shm_mq_handle just as if it had
 * been passed to shm_mq_attach.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shm_mq_set_handle(
    mqh: *mut pg_sys::shm_mq_handle,
    handle: *mut BackgroundWorkerHandle,
) {
    let mqh: *mut shm_mq_handle = mqh as *mut shm_mq_handle;

    Assert!((*mqh).mqh_handle.is_null());
    (*mqh).mqh_handle = handle;
}

/*
 * Write a message into a shared message queue.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shm_mq_send(
    mqh: *mut pg_sys::shm_mq_handle,
    nbytes: Size,
    data: *const c_void,
    nowait: bool,
    force_flush: bool,
) -> shm_mq_result {
    let mut iov: shm_mq_iovec = shm_mq_iovec {
        data: core::ptr::null(),
        len: 0,
    }; /* uninitialized in the C */

    iov.data = data as *const c_char;
    iov.len = nbytes;

    shm_mq_sendv(mqh, &raw mut iov, 1, nowait, force_flush)
}

/* &iov[i], without a bounds check, as in the C. */
#[inline(always)]
unsafe fn iov_at(iov: *mut shm_mq_iovec, i: c_int) -> *mut shm_mq_iovec {
    iov.wrapping_offset(i as isize)
}

/*
 * Write a message into a shared message queue, gathered from multiple
 * addresses.
 *
 * When nowait = false, we'll wait on our process latch when the ring buffer
 * fills up, and then continue writing once the receiver has drained some data.
 * The process latch is reset after each wait.
 *
 * When nowait = true, we do not manipulate the state of the process latch;
 * instead, if the buffer becomes full, we return SHM_MQ_WOULD_BLOCK.  In
 * this case, the caller should call this function again, with the same
 * arguments, each time the process latch is set.  (Once begun, the sending
 * of a message cannot be aborted except by detaching from the queue; changing
 * the length or payload will corrupt the queue.)
 *
 * When force_flush = true, we immediately update the shm_mq's mq_bytes_written
 * and notify the receiver (if it is already attached).  Otherwise, we don't
 * update it until we have written an amount of data greater than 1/4th of the
 * ring size.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shm_mq_sendv(
    mqh: *mut pg_sys::shm_mq_handle,
    iov: *mut shm_mq_iovec,
    iovcnt: c_int,
    nowait: bool,
    force_flush: bool,
) -> shm_mq_result {
    pg_func!(shm_mq_sendv);
    let mqh: *mut shm_mq_handle = mqh as *mut shm_mq_handle;
    let mut res: shm_mq_result;
    let mq: *mut shm_mq = (*mqh).mqh_queue;
    let receiver: *mut PGPROC;
    let mut nbytes: Size = 0;
    let mut bytes_written: Size = 0;
    let mut i: c_int;
    let mut which_iov: c_int = 0;
    let mut offset: Size;

    Assert!((*mq).mq_sender == MyProc);

    /* Compute total size of write. */
    i = 0;
    while i < iovcnt {
        nbytes = nbytes.wrapping_add((*iov_at(iov, i)).len);
        i += 1;
    }

    /* Prevent writing messages overwhelming the receiver. */
    if nbytes > MaxAllocSize {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "cannot send a message of size %zu via shared memory queue",
                nbytes
            )
        );
    }

    /* Try to write, or finish writing, the length word into the buffer. */
    while !(*mqh).mqh_length_word_complete {
        Assert!((*mqh).mqh_partial_bytes < size_of::<Size>());
        res = shm_mq_send_bytes(
            mqh,
            size_of::<Size>().wrapping_sub((*mqh).mqh_partial_bytes),
            (&raw const nbytes as *const c_char).wrapping_add((*mqh).mqh_partial_bytes)
                as *const c_void,
            nowait,
            &raw mut bytes_written,
        );

        if res == SHM_MQ_DETACHED {
            /* Reset state in case caller tries to send another message. */
            (*mqh).mqh_partial_bytes = 0;
            (*mqh).mqh_length_word_complete = false;
            return res;
        }
        (*mqh).mqh_partial_bytes = (*mqh).mqh_partial_bytes.wrapping_add(bytes_written);

        if (*mqh).mqh_partial_bytes >= size_of::<Size>() {
            Assert!((*mqh).mqh_partial_bytes == size_of::<Size>());

            (*mqh).mqh_partial_bytes = 0;
            (*mqh).mqh_length_word_complete = true;
        }

        if res != SHM_MQ_SUCCESS {
            return res;
        }

        /* Length word can't be split unless bigger than required alignment. */
        Assert!((*mqh).mqh_length_word_complete || size_of::<Size>() > MAXIMUM_ALIGNOF as usize);
    }

    /* Write the actual data bytes into the buffer. */
    Assert!((*mqh).mqh_partial_bytes <= nbytes);
    offset = (*mqh).mqh_partial_bytes;
    /*
     * do { ... } while (mqh->mqh_partial_bytes < nbytes): the body is the
     * block 'body, a C "continue" is "break 'body" (which goes on to the
     * condition), and a C "break" is "break 'send".
     */
    'send: loop {
        'body: {
            let mut chunksize: Size;

            /* Figure out which bytes need to be sent next. */
            if offset >= (*iov_at(iov, which_iov)).len {
                offset = offset.wrapping_sub((*iov_at(iov, which_iov)).len);
                which_iov += 1;
                if which_iov >= iovcnt {
                    break 'send;
                }
                break 'body; /* continue */
            }

            /*
             * We want to avoid copying the data if at all possible, but every
             * chunk of bytes we write into the queue has to be MAXALIGN'd, except
             * the last.  Thus, if a chunk other than the last one ends on a
             * non-MAXALIGN'd boundary, we have to combine the tail end of its
             * data with data from one or more following chunks until we either
             * reach the last chunk or accumulate a number of bytes which is
             * MAXALIGN'd.
             */
            if which_iov + 1 < iovcnt
                && offset.wrapping_add(MAXIMUM_ALIGNOF as usize) > (*iov_at(iov, which_iov)).len
            {
                let mut tmpbuf: [c_char; MAXIMUM_ALIGNOF as usize] = [0; MAXIMUM_ALIGNOF as usize]; /* uninitialized in the C */
                let mut j: c_int = 0;

                loop {
                    if offset < (*iov_at(iov, which_iov)).len {
                        /* j < MAXIMUM_ALIGNOF: the loop ends when it reaches it */
                        *tmpbuf.as_mut_ptr().wrapping_add(j as usize) =
                            *(*iov_at(iov, which_iov)).data.wrapping_add(offset);
                        j += 1;
                        offset = offset.wrapping_add(1);
                        if j == MAXIMUM_ALIGNOF as c_int {
                            break;
                        }
                    } else {
                        offset = offset.wrapping_sub((*iov_at(iov, which_iov)).len);
                        which_iov += 1;
                        if which_iov >= iovcnt {
                            break;
                        }
                    }
                }

                res = shm_mq_send_bytes(
                    mqh,
                    j as Size,
                    tmpbuf.as_ptr() as *const c_void,
                    nowait,
                    &raw mut bytes_written,
                );

                if res == SHM_MQ_DETACHED {
                    /* Reset state in case caller tries to send another message. */
                    (*mqh).mqh_partial_bytes = 0;
                    (*mqh).mqh_length_word_complete = false;
                    return res;
                }

                (*mqh).mqh_partial_bytes = (*mqh).mqh_partial_bytes.wrapping_add(bytes_written);
                if res != SHM_MQ_SUCCESS {
                    return res;
                }
                break 'body; /* continue */
            }

            /*
             * If this is the last chunk, we can write all the data, even if it
             * isn't a multiple of MAXIMUM_ALIGNOF.  Otherwise, we need to
             * MAXALIGN_DOWN the write size.
             */
            chunksize = (*iov_at(iov, which_iov)).len.wrapping_sub(offset);
            if which_iov + 1 < iovcnt {
                chunksize = MAXALIGN_DOWN(chunksize);
            }
            res = shm_mq_send_bytes(
                mqh,
                chunksize,
                (*iov_at(iov, which_iov)).data.wrapping_add(offset) as *const c_void,
                nowait,
                &raw mut bytes_written,
            );

            if res == SHM_MQ_DETACHED {
                /* Reset state in case caller tries to send another message. */
                (*mqh).mqh_length_word_complete = false;
                (*mqh).mqh_partial_bytes = 0;
                return res;
            }

            (*mqh).mqh_partial_bytes = (*mqh).mqh_partial_bytes.wrapping_add(bytes_written);
            offset = offset.wrapping_add(bytes_written);
            if res != SHM_MQ_SUCCESS {
                return res;
            }
        }
        if !((*mqh).mqh_partial_bytes < nbytes) {
            break;
        }
    }

    /* Reset for next message. */
    (*mqh).mqh_partial_bytes = 0;
    (*mqh).mqh_length_word_complete = false;

    /* If queue has been detached, let caller know. */
    if (*mq).mq_detached {
        return SHM_MQ_DETACHED;
    }

    /*
     * If the counterparty is known to have attached, we can read mq_receiver
     * without acquiring the spinlock.  Otherwise, more caution is needed.
     */
    if (*mqh).mqh_counterparty_attached {
        receiver = (*mq).mq_receiver;
    } else {
        SpinLockAcquire(&raw mut (*mq).mq_mutex);
        receiver = (*mq).mq_receiver;
        SpinLockRelease(&raw mut (*mq).mq_mutex);
        if !receiver.is_null() {
            (*mqh).mqh_counterparty_attached = true;
        }
    }

    /*
     * If the caller has requested force flush or we have written more than
     * 1/4 of the ring size, mark it as written in shared memory and notify
     * the receiver.
     */
    if force_flush || (*mqh).mqh_send_pending > ((*mq).mq_ring_size >> 2) {
        shm_mq_inc_bytes_written(mq, (*mqh).mqh_send_pending);
        if !receiver.is_null() {
            SetLatch(&raw mut (*receiver).procLatch);
        }
        (*mqh).mqh_send_pending = 0;
    }

    SHM_MQ_SUCCESS
}

/*
 * Receive a message from a shared message queue.
 *
 * We set *nbytes to the message length and *data to point to the message
 * payload.  If the entire message exists in the queue as a single,
 * contiguous chunk, *data will point directly into shared memory; otherwise,
 * it will point to a temporary buffer.  This mostly avoids data copying in
 * the hoped-for case where messages are short compared to the buffer size,
 * while still allowing longer messages.  In either case, the return value
 * remains valid until the next receive operation is performed on the queue.
 *
 * When nowait = false, we'll wait on our process latch when the ring buffer
 * is empty and we have not yet received a full message.  The sender will
 * set our process latch after more data has been written, and we'll resume
 * processing.  Each call will therefore return a complete message
 * (unless the sender detaches the queue).
 *
 * When nowait = true, we do not manipulate the state of the process latch;
 * instead, whenever the buffer is empty and we need to read from it, we
 * return SHM_MQ_WOULD_BLOCK.  In this case, the caller should call this
 * function again after the process latch has been set.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shm_mq_receive(
    mqh: *mut pg_sys::shm_mq_handle,
    nbytesp: *mut Size,
    datap: *mut *mut c_void,
    nowait: bool,
) -> shm_mq_result {
    pg_func!(shm_mq_receive);
    let mqh: *mut shm_mq_handle = mqh as *mut shm_mq_handle;
    let mq: *mut shm_mq = (*mqh).mqh_queue;
    let mut res: shm_mq_result;
    let mut rb: Size = 0;
    let mut nbytes: Size;
    let mut rawdata: *mut c_void = null_mut();

    Assert!((*mq).mq_receiver == MyProc);

    /* We can't receive data until the sender has attached. */
    if !(*mqh).mqh_counterparty_attached {
        if nowait {
            let counterparty_gone: c_int;

            /*
             * We shouldn't return at this point at all unless the sender
             * hasn't attached yet.  However, the correct return value depends
             * on whether the sender is still attached.  If we first test
             * whether the sender has ever attached and then test whether the
             * sender has detached, there's a race condition: a sender that
             * attaches and detaches very quickly might fool us into thinking
             * the sender never attached at all.  So, test whether our
             * counterparty is definitively gone first, and only afterwards
             * check whether the sender ever attached in the first place.
             */
            counterparty_gone = shm_mq_counterparty_gone(mq, (*mqh).mqh_handle) as c_int;
            if shm_mq_get_sender(mq as *mut pg_sys::shm_mq).is_null() {
                if counterparty_gone != 0 {
                    return SHM_MQ_DETACHED;
                } else {
                    return SHM_MQ_WOULD_BLOCK;
                }
            }
        } else if !shm_mq_wait_internal(mq, &raw mut (*mq).mq_sender, (*mqh).mqh_handle)
            && shm_mq_get_sender(mq as *mut pg_sys::shm_mq).is_null()
        {
            (*mq).mq_detached = true;
            return SHM_MQ_DETACHED;
        }
        (*mqh).mqh_counterparty_attached = true;
    }

    /*
     * If we've consumed an amount of data greater than 1/4th of the ring
     * size, mark it consumed in shared memory.  We try to avoid doing this
     * unnecessarily when only a small amount of data has been consumed,
     * because SetLatch() is fairly expensive and we don't want to do it too
     * often.
     */
    if (*mqh).mqh_consume_pending > (*mq).mq_ring_size / 4 {
        shm_mq_inc_bytes_read(mq, (*mqh).mqh_consume_pending);
        (*mqh).mqh_consume_pending = 0;
    }

    /* Try to read, or finish reading, the length word from the buffer. */
    while !(*mqh).mqh_length_word_complete {
        /* Try to receive the message length word. */
        Assert!((*mqh).mqh_partial_bytes < size_of::<Size>());
        res = shm_mq_receive_bytes(
            mqh,
            size_of::<Size>().wrapping_sub((*mqh).mqh_partial_bytes),
            nowait,
            &raw mut rb,
            &raw mut rawdata,
        );
        if res != SHM_MQ_SUCCESS {
            return res;
        }

        /*
         * Hopefully, we'll receive the entire message length word at once.
         * But if sizeof(Size) > MAXIMUM_ALIGNOF, then it might be split over
         * multiple reads.
         */
        if (*mqh).mqh_partial_bytes == 0 && rb >= size_of::<Size>() {
            let needed: Size;

            nbytes = *(rawdata as *mut Size);

            /* If we've already got the whole message, we're done. */
            needed = MAXALIGN(size_of::<Size>()).wrapping_add(MAXALIGN(nbytes));
            if rb >= needed {
                (*mqh).mqh_consume_pending = (*mqh).mqh_consume_pending.wrapping_add(needed);
                *nbytesp = nbytes;
                *datap = (rawdata as *mut c_char).wrapping_add(MAXALIGN(size_of::<Size>()))
                    as *mut c_void;
                return SHM_MQ_SUCCESS;
            }

            /*
             * We don't have the whole message, but we at least have the whole
             * length word.
             */
            (*mqh).mqh_expected_bytes = nbytes;
            (*mqh).mqh_length_word_complete = true;
            (*mqh).mqh_consume_pending = (*mqh)
                .mqh_consume_pending
                .wrapping_add(MAXALIGN(size_of::<Size>()));
            rb = rb.wrapping_sub(MAXALIGN(size_of::<Size>()));
        } else {
            let lengthbytes: Size;

            /* Can't be split unless bigger than required alignment. */
            Assert!(size_of::<Size>() > MAXIMUM_ALIGNOF as usize);

            /* Message word is split; need buffer to reassemble. */
            if (*mqh).mqh_buffer.is_null() {
                (*mqh).mqh_buffer =
                    MemoryContextAlloc((*mqh).mqh_context, MQH_INITIAL_BUFSIZE as Size)
                        as *mut c_char;
                (*mqh).mqh_buflen = MQH_INITIAL_BUFSIZE as Size;
            }
            Assert!((*mqh).mqh_buflen >= size_of::<Size>());

            /* Copy partial length word; remember to consume it. */
            if (*mqh).mqh_partial_bytes.wrapping_add(rb) > size_of::<Size>() {
                lengthbytes = size_of::<Size>().wrapping_sub((*mqh).mqh_partial_bytes);
            } else {
                lengthbytes = rb;
            }
            memcpy(
                (*mqh).mqh_buffer.wrapping_add((*mqh).mqh_partial_bytes) as *mut c_void,
                rawdata,
                lengthbytes,
            );
            (*mqh).mqh_partial_bytes = (*mqh).mqh_partial_bytes.wrapping_add(lengthbytes);
            (*mqh).mqh_consume_pending = (*mqh)
                .mqh_consume_pending
                .wrapping_add(MAXALIGN(lengthbytes));
            rb = rb.wrapping_sub(lengthbytes);

            /* If we now have the whole word, we're ready to read payload. */
            if (*mqh).mqh_partial_bytes >= size_of::<Size>() {
                Assert!((*mqh).mqh_partial_bytes == size_of::<Size>());
                (*mqh).mqh_expected_bytes = *((*mqh).mqh_buffer as *mut Size);
                (*mqh).mqh_length_word_complete = true;
                (*mqh).mqh_partial_bytes = 0;
            }
        }
    }
    nbytes = (*mqh).mqh_expected_bytes;

    /*
     * Should be disallowed on the sending side already, but better check and
     * error out on the receiver side as well rather than trying to read a
     * prohibitively large message.
     */
    if nbytes > MaxAllocSize {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("invalid message size %zu in shared memory queue", nbytes)
        );
    }

    if (*mqh).mqh_partial_bytes == 0 {
        /*
         * Try to obtain the whole message in a single chunk.  If this works,
         * we need not copy the data and can return a pointer directly into
         * shared memory.
         */
        res = shm_mq_receive_bytes(mqh, nbytes, nowait, &raw mut rb, &raw mut rawdata);
        if res != SHM_MQ_SUCCESS {
            return res;
        }
        if rb >= nbytes {
            (*mqh).mqh_length_word_complete = false;
            (*mqh).mqh_consume_pending = (*mqh).mqh_consume_pending.wrapping_add(MAXALIGN(nbytes));
            *nbytesp = nbytes;
            *datap = rawdata;
            return SHM_MQ_SUCCESS;
        }

        /*
         * The message has wrapped the buffer.  We'll need to copy it in order
         * to return it to the client in one chunk.  First, make sure we have
         * a large enough buffer available.
         */
        if (*mqh).mqh_buflen < nbytes {
            let mut newbuflen: Size;

            /*
             * Increase size to the next power of 2 that's >= nbytes, but
             * limit to MaxAllocSize.
             */
            newbuflen = pg_nextpower2_size_t(nbytes);
            newbuflen = Min(newbuflen, MaxAllocSize);

            if !(*mqh).mqh_buffer.is_null() {
                pfree((*mqh).mqh_buffer as *mut c_void);
                (*mqh).mqh_buffer = null_mut();
                (*mqh).mqh_buflen = 0;
            }
            (*mqh).mqh_buffer = MemoryContextAlloc((*mqh).mqh_context, newbuflen) as *mut c_char;
            (*mqh).mqh_buflen = newbuflen;
        }
    }

    /* Loop until we've copied the entire message. */
    loop {
        let still_needed: Size;

        /* Copy as much as we can. */
        Assert!((*mqh).mqh_partial_bytes.wrapping_add(rb) <= nbytes);
        if rb > 0 {
            memcpy(
                (*mqh).mqh_buffer.wrapping_add((*mqh).mqh_partial_bytes) as *mut c_void,
                rawdata,
                rb,
            );
            (*mqh).mqh_partial_bytes = (*mqh).mqh_partial_bytes.wrapping_add(rb);
        }

        /*
         * Update count of bytes that can be consumed, accounting for
         * alignment padding.  Note that this will never actually insert any
         * padding except at the end of a message, because the buffer size is
         * a multiple of MAXIMUM_ALIGNOF, and each read and write is as well.
         */
        Assert!((*mqh).mqh_partial_bytes == nbytes || rb == MAXALIGN(rb));
        (*mqh).mqh_consume_pending = (*mqh).mqh_consume_pending.wrapping_add(MAXALIGN(rb));

        /* If we got all the data, exit the loop. */
        if (*mqh).mqh_partial_bytes >= nbytes {
            break;
        }

        /* Wait for some more data. */
        still_needed = nbytes.wrapping_sub((*mqh).mqh_partial_bytes);
        res = shm_mq_receive_bytes(mqh, still_needed, nowait, &raw mut rb, &raw mut rawdata);
        if res != SHM_MQ_SUCCESS {
            return res;
        }
        if rb > still_needed {
            rb = still_needed;
        }
    }

    /* Return the complete message, and reset for next message. */
    *nbytesp = nbytes;
    *datap = (*mqh).mqh_buffer as *mut c_void;
    (*mqh).mqh_length_word_complete = false;
    (*mqh).mqh_partial_bytes = 0;
    SHM_MQ_SUCCESS
}

/*
 * Wait for the other process that's supposed to use this queue to attach
 * to it.
 *
 * The return value is SHM_MQ_DETACHED if the worker has already detached or
 * if it dies; it is SHM_MQ_SUCCESS if we detect that the worker has attached.
 * Note that we will only be able to detect that the worker has died before
 * attaching if a background worker handle was passed to shm_mq_attach().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shm_mq_wait_for_attach(mqh: *mut pg_sys::shm_mq_handle) -> shm_mq_result {
    let mqh: *mut shm_mq_handle = mqh as *mut shm_mq_handle;
    let mq: *mut shm_mq = (*mqh).mqh_queue;
    let victim: *mut *mut PGPROC;

    if shm_mq_get_receiver(mq as *mut pg_sys::shm_mq) == MyProc {
        victim = &raw mut (*mq).mq_sender;
    } else {
        Assert!(shm_mq_get_sender(mq as *mut pg_sys::shm_mq) == MyProc);
        victim = &raw mut (*mq).mq_receiver;
    }

    if shm_mq_wait_internal(mq, victim, (*mqh).mqh_handle) {
        SHM_MQ_SUCCESS
    } else {
        SHM_MQ_DETACHED
    }
}

/*
 * Detach from a shared message queue, and destroy the shm_mq_handle.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shm_mq_detach(mqh: *mut pg_sys::shm_mq_handle) {
    let mqh: *mut shm_mq_handle = mqh as *mut shm_mq_handle;

    /* Before detaching, notify the receiver about any already-written data. */
    if (*mqh).mqh_send_pending > 0 {
        shm_mq_inc_bytes_written((*mqh).mqh_queue, (*mqh).mqh_send_pending);
        (*mqh).mqh_send_pending = 0;
    }

    /* Notify counterparty that we're outta here. */
    shm_mq_detach_internal((*mqh).mqh_queue);

    /* Cancel on_dsm_detach callback, if any. */
    if !(*mqh).mqh_segment.is_null() {
        cancel_on_dsm_detach(
            (*mqh).mqh_segment,
            Some(shm_mq_detach_callback),
            PointerGetDatum((*mqh).mqh_queue),
        );
    }

    /* Release local memory associated with handle. */
    if !(*mqh).mqh_buffer.is_null() {
        pfree((*mqh).mqh_buffer as *mut c_void);
    }
    pfree(mqh as *mut c_void);
}

/*
 * Notify counterparty that we're detaching from shared message queue.
 *
 * The purpose of this function is to make sure that the process
 * with which we're communicating doesn't block forever waiting for us to
 * fill or drain the queue once we've lost interest.  When the sender
 * detaches, the receiver can read any messages remaining in the queue;
 * further reads will return SHM_MQ_DETACHED.  If the receiver detaches,
 * further attempts to send messages will likewise return SHM_MQ_DETACHED.
 *
 * This is separated out from shm_mq_detach() because if the on_dsm_detach
 * callback fires, we only want to do this much.  We do not try to touch
 * the local shm_mq_handle, as it may have been pfree'd already.
 */
unsafe fn shm_mq_detach_internal(mq: *mut shm_mq) {
    let victim: *mut PGPROC;

    SpinLockAcquire(&raw mut (*mq).mq_mutex);
    if (*mq).mq_sender == MyProc {
        victim = (*mq).mq_receiver;
    } else {
        Assert!((*mq).mq_receiver == MyProc);
        victim = (*mq).mq_sender;
    }
    (*mq).mq_detached = true;
    SpinLockRelease(&raw mut (*mq).mq_mutex);

    if !victim.is_null() {
        SetLatch(&raw mut (*victim).procLatch);
    }
}

/*
 * Get the shm_mq from handle.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shm_mq_get_queue(mqh: *mut pg_sys::shm_mq_handle) -> *mut pg_sys::shm_mq {
    let mqh: *mut shm_mq_handle = mqh as *mut shm_mq_handle;

    (*mqh).mqh_queue as *mut pg_sys::shm_mq
}

/*
 * Write bytes into a shared message queue.
 */
unsafe fn shm_mq_send_bytes(
    mqh: *mut shm_mq_handle,
    nbytes: Size,
    data: *const c_void,
    nowait: bool,
    bytes_written: *mut Size,
) -> shm_mq_result {
    let mq: *mut shm_mq = (*mqh).mqh_queue;
    let mut sent: Size = 0;
    let mut used: uint64;
    let ringsize: Size = (*mq).mq_ring_size;
    let mut available: Size;

    while sent < nbytes {
        let rb: uint64;
        let wb: uint64;

        /* Compute number of ring buffer bytes used and available. */
        rb = pg_atomic_read_u64(&raw mut (*mq).mq_bytes_read);
        wb = pg_atomic_read_u64(&raw mut (*mq).mq_bytes_written)
            .wrapping_add((*mqh).mqh_send_pending as uint64);
        Assert!(wb >= rb);
        used = wb.wrapping_sub(rb);
        Assert!(used <= ringsize as uint64);
        available = Min(
            (ringsize as uint64).wrapping_sub(used),
            nbytes.wrapping_sub(sent) as uint64,
        ) as Size;

        /*
         * Bail out if the queue has been detached.  Note that we would be in
         * trouble if the compiler decided to cache the value of
         * mq->mq_detached in a register or on the stack across loop
         * iterations.  It probably shouldn't do that anyway since we'll
         * always return, call an external function that performs a system
         * call, or reach a memory barrier at some point later in the loop,
         * but just to be sure, insert a compiler barrier here.
         */
        pg_compiler_barrier();
        if (*mq).mq_detached {
            *bytes_written = sent;
            return SHM_MQ_DETACHED;
        }

        if available == 0 && !(*mqh).mqh_counterparty_attached {
            /*
             * The queue is full, so if the receiver isn't yet known to be
             * attached, we must wait for that to happen.
             */
            if nowait {
                if shm_mq_counterparty_gone(mq, (*mqh).mqh_handle) {
                    *bytes_written = sent;
                    return SHM_MQ_DETACHED;
                }
                if shm_mq_get_receiver(mq as *mut pg_sys::shm_mq).is_null() {
                    *bytes_written = sent;
                    return SHM_MQ_WOULD_BLOCK;
                }
            } else if !shm_mq_wait_internal(mq, &raw mut (*mq).mq_receiver, (*mqh).mqh_handle) {
                (*mq).mq_detached = true;
                *bytes_written = sent;
                return SHM_MQ_DETACHED;
            }
            (*mqh).mqh_counterparty_attached = true;

            /*
             * The receiver may have read some data after attaching, so we
             * must not wait without rechecking the queue state.
             */
        } else if available == 0 {
            /* Update the pending send bytes in the shared memory. */
            shm_mq_inc_bytes_written(mq, (*mqh).mqh_send_pending);

            /*
             * Since mq->mqh_counterparty_attached is known to be true at this
             * point, mq_receiver has been set, and it can't change once set.
             * Therefore, we can read it without acquiring the spinlock.
             */
            Assert!((*mqh).mqh_counterparty_attached);
            SetLatch(&raw mut (*(*mq).mq_receiver).procLatch);

            /*
             * We have just updated the mqh_send_pending bytes in the shared
             * memory so reset it.
             */
            (*mqh).mqh_send_pending = 0;

            /* Skip manipulation of our latch if nowait = true. */
            if nowait {
                *bytes_written = sent;
                return SHM_MQ_WOULD_BLOCK;
            }

            /*
             * Wait for our latch to be set.  It might already be set for some
             * unrelated reason, but that'll just result in one extra trip
             * through the loop.  It's worth it to avoid resetting the latch
             * at top of loop, because setting an already-set latch is much
             * cheaper than setting one that has been reset.
             */
            let _ = WaitLatch(
                MyLatch,
                (WL_LATCH_SET | WL_EXIT_ON_PM_DEATH) as c_int,
                0,
                WAIT_EVENT_MESSAGE_QUEUE_SEND,
            );

            /* Reset the latch so we don't spin. */
            ResetLatch(MyLatch);

            /* An interrupt may have occurred while we were waiting. */
            CHECK_FOR_INTERRUPTS();
        } else {
            let offset: Size;
            let sendnow: Size;

            offset = (wb % ringsize as uint64) as Size;
            sendnow = Min(available, ringsize.wrapping_sub(offset));

            /*
             * Write as much data as we can via a single memcpy(). Make sure
             * these writes happen after the read of mq_bytes_read, above.
             * This barrier pairs with the one in shm_mq_inc_bytes_read.
             * (Since we're separating the read of mq_bytes_read from a
             * subsequent write to mq_ring, we need a full barrier here.)
             */
            pg_memory_barrier();
            memcpy(
                mq_ring_at(mq, ((*mq).mq_ring_offset as Size).wrapping_add(offset)) as *mut c_void,
                (data as *const c_char).wrapping_add(sent) as *const c_void,
                sendnow,
            );
            sent = sent.wrapping_add(sendnow);

            /*
             * Update count of bytes written, with alignment padding.  Note
             * that this will never actually insert any padding except at the
             * end of a run of bytes, because the buffer size is a multiple of
             * MAXIMUM_ALIGNOF, and each read is as well.
             */
            Assert!(sent == nbytes || sendnow == MAXALIGN(sendnow));

            /*
             * For efficiency, we don't update the bytes written in the shared
             * memory and also don't set the reader's latch here.  Refer to
             * the comments atop the shm_mq_handle structure for more
             * information.
             */
            (*mqh).mqh_send_pending = (*mqh).mqh_send_pending.wrapping_add(MAXALIGN(sendnow));
        }
    }

    *bytes_written = sent;
    SHM_MQ_SUCCESS
}

/*
 * Wait until at least *nbytesp bytes are available to be read from the
 * shared message queue, or until the buffer wraps around.  If the queue is
 * detached, returns SHM_MQ_DETACHED.  If nowait is specified and a wait
 * would be required, returns SHM_MQ_WOULD_BLOCK.  Otherwise, *datap is set
 * to the location at which data bytes can be read, *nbytesp is set to the
 * number of bytes which can be read at that address, and the return value
 * is SHM_MQ_SUCCESS.
 */
unsafe fn shm_mq_receive_bytes(
    mqh: *mut shm_mq_handle,
    bytes_needed: Size,
    nowait: bool,
    nbytesp: *mut Size,
    datap: *mut *mut c_void,
) -> shm_mq_result {
    let mq: *mut shm_mq = (*mqh).mqh_queue;
    let ringsize: Size = (*mq).mq_ring_size;
    let mut used: uint64;
    let mut written: uint64;

    loop {
        let offset: Size;
        let read: uint64;

        /* Get bytes written, so we can compute what's available to read. */
        written = pg_atomic_read_u64(&raw mut (*mq).mq_bytes_written);

        /*
         * Get bytes read.  Include bytes we could consume but have not yet
         * consumed.
         */
        read = pg_atomic_read_u64(&raw mut (*mq).mq_bytes_read)
            .wrapping_add((*mqh).mqh_consume_pending as uint64);
        used = written.wrapping_sub(read);
        Assert!(used <= ringsize as uint64);
        offset = (read % ringsize as uint64) as Size;

        /* If we have enough data or buffer has wrapped, we're done. */
        if used >= bytes_needed as uint64
            || (offset as uint64).wrapping_add(used) >= ringsize as uint64
        {
            *nbytesp = Min(used, (ringsize.wrapping_sub(offset)) as uint64) as Size;
            *datap =
                mq_ring_at(mq, ((*mq).mq_ring_offset as Size).wrapping_add(offset)) as *mut c_void;

            /*
             * Separate the read of mq_bytes_written, above, from caller's
             * attempt to read the data itself.  Pairs with the barrier in
             * shm_mq_inc_bytes_written.
             */
            pg_read_barrier();
            return SHM_MQ_SUCCESS;
        }

        /*
         * Fall out before waiting if the queue has been detached.
         *
         * Note that we don't check for this until *after* considering whether
         * the data already available is enough, since the receiver can finish
         * receiving a message stored in the buffer even after the sender has
         * detached.
         */
        if (*mq).mq_detached {
            /*
             * If the writer advanced mq_bytes_written and then set
             * mq_detached, we might not have read the final value of
             * mq_bytes_written above.  Insert a read barrier and then check
             * again if mq_bytes_written has advanced.
             */
            pg_read_barrier();
            if written != pg_atomic_read_u64(&raw mut (*mq).mq_bytes_written) {
                continue;
            }

            return SHM_MQ_DETACHED;
        }

        /*
         * We didn't get enough data to satisfy the request, so mark any data
         * previously-consumed as read to make more buffer space.
         */
        if (*mqh).mqh_consume_pending > 0 {
            shm_mq_inc_bytes_read(mq, (*mqh).mqh_consume_pending);
            (*mqh).mqh_consume_pending = 0;
        }

        /* Skip manipulation of our latch if nowait = true. */
        if nowait {
            return SHM_MQ_WOULD_BLOCK;
        }

        /*
         * Wait for our latch to be set.  It might already be set for some
         * unrelated reason, but that'll just result in one extra trip through
         * the loop.  It's worth it to avoid resetting the latch at top of
         * loop, because setting an already-set latch is much cheaper than
         * setting one that has been reset.
         */
        let _ = WaitLatch(
            MyLatch,
            (WL_LATCH_SET | WL_EXIT_ON_PM_DEATH) as c_int,
            0,
            WAIT_EVENT_MESSAGE_QUEUE_RECEIVE,
        );

        /* Reset the latch so we don't spin. */
        ResetLatch(MyLatch);

        /* An interrupt may have occurred while we were waiting. */
        CHECK_FOR_INTERRUPTS();
    }
}

/*
 * Test whether a counterparty who may not even be alive yet is definitely gone.
 */
unsafe fn shm_mq_counterparty_gone(mq: *mut shm_mq, handle: *mut BackgroundWorkerHandle) -> bool {
    let mut pid: pid_t = 0; /* uninitialized in the C */

    /* If the queue has been detached, counterparty is definitely gone. */
    if (*mq).mq_detached {
        return true;
    }

    /* If there's a handle, check worker status. */
    if !handle.is_null() {
        let status: BgwHandleStatus;

        /* Check for unexpected worker death. */
        status = GetBackgroundWorkerPid(handle, &raw mut pid);
        if status != BGWH_STARTED && status != BGWH_NOT_YET_STARTED {
            /* Mark it detached, just to make it official. */
            (*mq).mq_detached = true;
            return true;
        }
    }

    /* Counterparty is not definitively gone. */
    false
}

/*
 * This is used when a process is waiting for its counterpart to attach to the
 * queue.  We exit when the other process attaches as expected, or, if
 * handle != NULL, when the referenced background process or the postmaster
 * dies.  Note that if handle == NULL, and the process fails to attach, we'll
 * potentially get stuck here forever waiting for a process that may never
 * start.  We do check for interrupts, though.
 *
 * ptr is a pointer to the memory address that we're expecting to become
 * non-NULL when our counterpart attaches to the queue.
 */
unsafe fn shm_mq_wait_internal(
    mq: *mut shm_mq,
    ptr: *mut *mut PGPROC,
    handle: *mut BackgroundWorkerHandle,
) -> bool {
    let mut result: bool;

    loop {
        let status: BgwHandleStatus;
        let mut pid: pid_t = 0; /* uninitialized in the C */

        /* Acquire the lock just long enough to check the pointer. */
        SpinLockAcquire(&raw mut (*mq).mq_mutex);
        result = !(*ptr).is_null();
        SpinLockRelease(&raw mut (*mq).mq_mutex);

        /* Fail if detached; else succeed if initialized. */
        if (*mq).mq_detached {
            result = false;
            break;
        }
        if result {
            break;
        }

        if !handle.is_null() {
            /* Check for unexpected worker death. */
            status = GetBackgroundWorkerPid(handle, &raw mut pid);
            if status != BGWH_STARTED && status != BGWH_NOT_YET_STARTED {
                result = false;
                break;
            }
        }

        /* Wait to be signaled. */
        let _ = WaitLatch(
            MyLatch,
            (WL_LATCH_SET | WL_EXIT_ON_PM_DEATH) as c_int,
            0,
            WAIT_EVENT_MESSAGE_QUEUE_INTERNAL,
        );

        /* Reset the latch so we don't spin. */
        ResetLatch(MyLatch);

        /* An interrupt may have occurred while we were waiting. */
        CHECK_FOR_INTERRUPTS();
    }

    result
}

/*
 * Increment the number of bytes read.
 */
unsafe fn shm_mq_inc_bytes_read(mq: *mut shm_mq, n: Size) {
    let sender: *mut PGPROC;

    /*
     * Separate prior reads of mq_ring from the increment of mq_bytes_read
     * which follows.  This pairs with the full barrier in
     * shm_mq_send_bytes(). We only need a read barrier here because the
     * increment of mq_bytes_read is actually a read followed by a dependent
     * write.
     */
    pg_read_barrier();

    /*
     * There's no need to use pg_atomic_fetch_add_u64 here, because nobody
     * else can be changing this value.  This method should be cheaper.
     */
    pg_atomic_write_u64(
        &raw mut (*mq).mq_bytes_read,
        pg_atomic_read_u64(&raw mut (*mq).mq_bytes_read).wrapping_add(n as uint64),
    );

    /*
     * We shouldn't have any bytes to read without a sender, so we can read
     * mq_sender here without a lock.  Once it's initialized, it can't change.
     */
    sender = (*mq).mq_sender;
    Assert!(!sender.is_null());
    SetLatch(&raw mut (*sender).procLatch);
}

/*
 * Increment the number of bytes written.
 */
unsafe fn shm_mq_inc_bytes_written(mq: *mut shm_mq, n: Size) {
    /*
     * Separate prior reads of mq_ring from the write of mq_bytes_written
     * which we're about to do.  Pairs with the read barrier found in
     * shm_mq_receive_bytes.
     */
    pg_write_barrier();

    /*
     * There's no need to use pg_atomic_fetch_add_u64 here, because nobody
     * else can be changing this value.  This method avoids taking the bus
     * lock unnecessarily.
     */
    pg_atomic_write_u64(
        &raw mut (*mq).mq_bytes_written,
        pg_atomic_read_u64(&raw mut (*mq).mq_bytes_written).wrapping_add(n as uint64),
    );
}

/* Shim for on_dsm_detach callback. */
#[allow(unused_variables)] /* seg, as in the C */
#[unsafe(link_section = pg_sys::fn_address_section!("shmqdetcb"))]
unsafe extern "C" fn shm_mq_detach_callback(seg: *mut dsm_segment, arg: Datum) {
    let mq: *mut shm_mq = DatumGetPointer(arg) as *mut shm_mq;

    shm_mq_detach_internal(mq);
}
