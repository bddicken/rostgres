/*-------------------------------------------------------------------------
 *
 * buf_init.rs
 *	  buffer manager initialization routines
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/storage/buffer/buf_init.rs
 *
 * Ported from buf_init.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::*;

/*
 * The four pointers are tentative definitions in the C (common symbols,
 * zero-initialized); here they are statics initialized to NULL.
 */
#[unsafe(no_mangle)]
pub static mut BufferDescriptors: *mut BufferDescPadded = null_mut();
#[unsafe(no_mangle)]
pub static mut BufferBlocks: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut BufferIOCVArray: *mut ConditionVariableMinimallyPadded = null_mut();
#[unsafe(no_mangle)]
pub static mut CkptBufferIds: *mut CkptSortItem = null_mut();

/* the four variables have the types storage/buf_internals.h and
 * storage/bufmgr.h declare */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut *mut BufferDescPadded; 2] = [
            &raw mut pg_sys::BufferDescriptors,
            &raw mut BufferDescriptors,
        ];
        let _: [*mut *mut c_char; 2] = [&raw mut pg_sys::BufferBlocks, &raw mut BufferBlocks];
        let _: [*mut *mut ConditionVariableMinimallyPadded; 2] =
            [&raw mut pg_sys::BufferIOCVArray, &raw mut BufferIOCVArray];
        let _: [*mut *mut CkptSortItem; 2] =
            [&raw mut pg_sys::CkptBufferIds, &raw mut CkptBufferIds];
    }
};

/*
 * static void BufferManagerShmemRequest(void *arg);
 * static void BufferManagerShmemInit(void *arg);
 */

#[unsafe(no_mangle)]
pub static BufferManagerShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(BufferManagerShmemRequest),
    init_fn: Some(BufferManagerShmemInit),
    attach_fn: None,
    opaque_arg: null_mut(),
};

/* BufferManagerShmemCallbacks has the type storage/subsystems.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::BufferManagerShmemCallbacks,
            &raw const BufferManagerShmemCallbacks,
        ];
    }
};

/*
 * Data Structures:
 *		buffers live in a freelist and a lookup data structure.
 *
 *
 * Buffer Lookup:
 *		Two important notes.  First, the buffer has to be
 *		available for lookup BEFORE an IO begins.  Otherwise
 *		a second process trying to read the buffer will
 *		allocate its own copy and the buffer pool will
 *		become inconsistent.
 *
 * Buffer Replacement:
 *		see freelist.c.  A buffer cannot be replaced while in
 *		use either by data manager or during IO.
 *
 *
 * Synchronization/Locking:
 *
 * IO_IN_PROGRESS -- this is a flag in the buffer descriptor.
 *		It must be set when an IO is initiated and cleared at
 *		the end of the IO.  It is there to make sure that one
 *		process doesn't start to use a buffer while another is
 *		faulting it in.  see WaitIO and related routines.
 *
 * refcount --	Counts the number of processes holding pins on a buffer.
 *		A buffer is pinned during IO and immediately after a BufferAlloc().
 *		Pins must be released before end of transaction.  For efficiency the
 *		shared refcount isn't increased if an individual backend pins a buffer
 *		multiple times. Check the PrivateRefCount infrastructure in bufmgr.c.
 */

/*
 * Register shared memory area for the buffer pool.
 */
/* three requests name all four fields, so the macro's zeroing of the rest is empty */
#[allow(clippy::needless_update)]
unsafe extern "C" fn BufferManagerShmemRequest(_arg: *mut c_void) {
    /*
     * Each size is computed in size_t (the int NBuffers is converted) and
     * converted to the field's ssize_t; each int alignment is converted to
     * the field's size_t.
     */
    ShmemRequestStruct!(
        name: c"Buffer Descriptors".as_ptr(),
        size: (NBuffers as Size).wrapping_mul(size_of::<BufferDescPadded>()) as isize,
        /* Align descriptors to a cacheline boundary. */
        alignment: PG_CACHE_LINE_SIZE as Size,
        ptr: (&raw mut BufferDescriptors).cast::<*mut c_void>(),
    );

    ShmemRequestStruct!(
        name: c"Buffer Blocks".as_ptr(),
        size: (NBuffers as Size).wrapping_mul(BLCKSZ as Size) as isize,
        /* Align buffer pool on IO page size boundary. */
        alignment: PG_IO_ALIGN_SIZE as Size,
        ptr: (&raw mut BufferBlocks).cast::<*mut c_void>(),
    );

    ShmemRequestStruct!(
        name: c"Buffer IO Condition Variables".as_ptr(),
        size: (NBuffers as Size).wrapping_mul(size_of::<ConditionVariableMinimallyPadded>()) as isize,
        /* Align descriptors to a cacheline boundary. */
        alignment: PG_CACHE_LINE_SIZE as Size,
        ptr: (&raw mut BufferIOCVArray).cast::<*mut c_void>(),
    );

    /*
     * The array used to sort to-be-checkpointed buffer ids is located in
     * shared memory, to avoid having to allocate significant amounts of
     * memory at runtime. As that'd be in the middle of a checkpoint, or when
     * the checkpointer is restarted, memory allocation failures would be
     * painful.
     */
    ShmemRequestStruct!(
        name: c"Checkpoint BufferIds".as_ptr(),
        size: (NBuffers as Size).wrapping_mul(size_of::<CkptSortItem>()) as isize,
        ptr: (&raw mut CkptBufferIds).cast::<*mut c_void>(),
    );
}

/*
 * Initialize shared buffer pool
 *
 * This is called once during shared-memory initialization (either in the
 * postmaster, or in a standalone backend).
 */
unsafe extern "C" fn BufferManagerShmemInit(_arg: *mut c_void) {
    /*
     * Initialize all the buffer headers.
     */
    let mut i: c_int = 0;
    while i < NBuffers {
        /* (the int i is converted to the uint32 parameter) */
        let buf: *mut BufferDesc = GetBufferDescriptor(i as uint32);

        ClearBufferTag(&raw mut (*buf).tag);

        pg_atomic_init_u64(&raw mut (*buf).state, 0);
        (*buf).wait_backend_pgprocno = INVALID_PROC_NUMBER;

        (*buf).buf_id = i;

        pgaio_wref_clear(&raw mut (*buf).io_wref);

        proclist_init(&raw mut (*buf).lock_waiters);
        ConditionVariableInit(BufferDescriptorGetIOCV(buf));
        i += 1;
    }
}
