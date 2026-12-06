//! Twins of the static inline functions and macros of liburing's
//! <liburing.h> and <liburing/barrier.h> that storage/aio/method_io_uring.c
//! calls (added by x1).
//!
//! Written from liburing 2.9 (Debian trixie's liburing-dev 2.9-1, the
//! container's), and checked against it by a C program that calls the
//! header's inline function and the twin on the same ring memory.  The
//! header's own `IO_URING_VERSION_MAJOR`/`MINOR` are not part of the
//! bindings; the bodies follow 2.9's.  The library functions the C calls
//! (io_uring_queue_init(), io_uring_queue_init_mem(), io_uring_queue_exit(),
//! io_uring_submit(), io_uring_wait_cqes(), io_uring_peek_batch_cqe()) are
//! exported by liburing.so and come from the bindings.
//!
//! The fields of struct io_uring_sqe that live in anonymous unions are
//! reached through bindgen's `__bindgen_anon_N` members; a liburing whose
//! io_uring_sqe differs fails to compile here rather than writing the wrong
//! bytes.

#[allow(unused_imports)]
use core::ffi::*;
use core::sync::atomic::{AtomicU32, Ordering};

#[allow(unused_imports)]
use crate::*;

/// `<liburing/io_uring.h>`: `#define IORING_SETUP_SQPOLL (1U << 1)`
/// (an unsigned int; the flag is tested against `ring->flags`, an unsigned).
pub const IORING_SETUP_SQPOLL: c_uint = 1 << 1;

/// `<liburing/io_uring.h>`:
/// `#define IORING_SETUP_SQE128 (1U << 10) /* SQEs are 128 byte */`
pub const IORING_SETUP_SQE128: c_uint = 1 << 10;

/// `<liburing/io_uring.h>`: `#define IOSQE_ASYNC (1U << IOSQE_ASYNC_BIT)`,
/// an unsigned int; IOSQE_ASYNC_BIT is an enumerator of
/// enum io_uring_sqe_flags_bit.
pub const IOSQE_ASYNC: c_uint = 1 << IOSQE_ASYNC_BIT;

/// `<liburing/barrier.h>`, C branch:
///
/// ```c
/// #define io_uring_smp_store_release(p, v)                        \
///         atomic_store_explicit((_Atomic __typeof__(*(p)) *)(p), (v), \
///                               memory_order_release)
/// ```
///
/// Every caller passes an `unsigned *`; `_Atomic unsigned` has the size and
/// alignment of `unsigned`, as AtomicU32 has those of u32.
#[inline(always)]
pub unsafe fn io_uring_smp_store_release(p: *mut c_uint, v: c_uint) {
    unsafe { AtomicU32::from_ptr(p).store(v, Ordering::Release) }
}

/// `<liburing/barrier.h>`, C branch:
///
/// ```c
/// #define io_uring_smp_load_acquire(p)                            \
///         atomic_load_explicit((_Atomic __typeof__(*(p)) *)(p),   \
///                              memory_order_acquire)
/// ```
///
/// Every caller passes an `unsigned *` (see io_uring_smp_store_release).
#[inline(always)]
pub unsafe fn io_uring_smp_load_acquire(p: *const c_uint) -> c_uint {
    unsafe { AtomicU32::from_ptr(p as *mut c_uint).load(Ordering::Acquire) }
}

/// ```c
/// IOURINGINLINE void io_uring_cq_advance(struct io_uring *ring, unsigned nr)
/// {
///         if (nr) {
///                 struct io_uring_cq *cq = &ring->cq;
///
///                 /*
///                  * Ensure that the kernel only sees the new value of the head
///                  * index after the CQEs have been read.
///                  */
///                 io_uring_smp_store_release(cq->khead, *cq->khead + nr);
///         }
/// }
/// ```
#[inline(always)]
pub unsafe fn io_uring_cq_advance(ring: *mut io_uring, nr: c_uint) {
    unsafe {
        if nr != 0 {
            let cq: *mut io_uring_cq = &raw mut (*ring).cq;

            /*
             * Ensure that the kernel only sees the new value of the head
             * index after the CQEs have been read.
             */
            io_uring_smp_store_release((*cq).khead, (*(*cq).khead).wrapping_add(nr));
        }
    }
}

/// ```c
/// IOURINGINLINE void io_uring_cqe_seen(struct io_uring *ring,
///                                      struct io_uring_cqe *cqe)
/// {
///         if (cqe)
///                 io_uring_cq_advance(ring, 1);
/// }
/// ```
#[inline(always)]
pub unsafe fn io_uring_cqe_seen(ring: *mut io_uring, cqe: *mut io_uring_cqe) {
    unsafe {
        if !cqe.is_null() {
            io_uring_cq_advance(ring, 1);
        }
    }
}

/// ```c
/// IOURINGINLINE void io_uring_sqe_set_data(struct io_uring_sqe *sqe, void *data)
/// {
///         sqe->user_data = (unsigned long) data;
/// }
/// ```
///
/// Generic where the C takes `void *`.
#[inline(always)]
pub unsafe fn io_uring_sqe_set_data<T>(sqe: *mut io_uring_sqe, data: *mut T) {
    unsafe {
        (*sqe).user_data = data as c_ulong as __u64;
    }
}

/// ```c
/// IOURINGINLINE void *io_uring_cqe_get_data(const struct io_uring_cqe *cqe)
/// {
///         return (void *) (uintptr_t) cqe->user_data;
/// }
/// ```
#[inline(always)]
pub unsafe fn io_uring_cqe_get_data(cqe: *const io_uring_cqe) -> *mut c_void {
    unsafe { (*cqe).user_data as usize as *mut c_void }
}

/// ```c
/// IOURINGINLINE void io_uring_sqe_set_flags(struct io_uring_sqe *sqe,
///                                           unsigned flags)
/// {
///         sqe->flags = (__u8) flags;
/// }
/// ```
#[inline(always)]
pub unsafe fn io_uring_sqe_set_flags(sqe: *mut io_uring_sqe, flags: c_uint) {
    unsafe {
        (*sqe).flags = flags as __u8;
    }
}

/// ```c
/// IOURINGINLINE void io_uring_initialize_sqe(struct io_uring_sqe *sqe)
/// {
///         sqe->flags = 0;
///         sqe->ioprio = 0;
///         sqe->rw_flags = 0;
///         sqe->buf_index = 0;
///         sqe->personality = 0;
///         sqe->file_index = 0;
///         sqe->addr3 = 0;
///         sqe->__pad2[0] = 0;
/// }
/// ```
#[inline(always)]
pub unsafe fn io_uring_initialize_sqe(sqe: *mut io_uring_sqe) {
    unsafe {
        (*sqe).flags = 0;
        (*sqe).ioprio = 0;
        (*sqe).__bindgen_anon_3.rw_flags = 0;
        (*sqe).__bindgen_anon_4.buf_index = 0;
        (*sqe).personality = 0;
        (*sqe).__bindgen_anon_5.file_index = 0;
        (*sqe).__bindgen_anon_6.__bindgen_anon_1.as_mut().addr3 = 0;
        (*sqe).__bindgen_anon_6.__bindgen_anon_1.as_mut().__pad2[0] = 0;
    }
}

/// ```c
/// IOURINGINLINE void io_uring_prep_rw(int op, struct io_uring_sqe *sqe, int fd,
///                                     const void *addr, unsigned len,
///                                     __u64 offset)
/// {
///         sqe->opcode = (__u8) op;
///         sqe->fd = fd;
///         sqe->off = offset;
///         sqe->addr = (unsigned long) addr;
///         sqe->len = len;
/// }
/// ```
///
/// Generic where the C takes `void *`.
#[inline(always)]
pub unsafe fn io_uring_prep_rw<T>(
    op: c_int,
    sqe: *mut io_uring_sqe,
    fd: c_int,
    addr: *const T,
    len: c_uint,
    offset: __u64,
) {
    unsafe {
        (*sqe).opcode = op as __u8;
        (*sqe).fd = fd;
        (*sqe).__bindgen_anon_1.off = offset;
        (*sqe).__bindgen_anon_2.addr = addr as c_ulong as __u64;
        (*sqe).len = len;
    }
}

/// ```c
/// IOURINGINLINE void io_uring_prep_readv(struct io_uring_sqe *sqe, int fd,
///                                        const struct iovec *iovecs,
///                                        unsigned nr_vecs, __u64 offset)
/// {
///         io_uring_prep_rw(IORING_OP_READV, sqe, fd, iovecs, nr_vecs, offset);
/// }
/// ```
#[inline(always)]
pub unsafe fn io_uring_prep_readv(
    sqe: *mut io_uring_sqe,
    fd: c_int,
    iovecs: *const iovec,
    nr_vecs: c_uint,
    offset: __u64,
) {
    unsafe { io_uring_prep_rw(IORING_OP_READV as c_int, sqe, fd, iovecs, nr_vecs, offset) }
}

/// ```c
/// IOURINGINLINE void io_uring_prep_writev(struct io_uring_sqe *sqe, int fd,
///                                         const struct iovec *iovecs,
///                                         unsigned nr_vecs, __u64 offset)
/// {
///         io_uring_prep_rw(IORING_OP_WRITEV, sqe, fd, iovecs, nr_vecs, offset);
/// }
/// ```
#[inline(always)]
pub unsafe fn io_uring_prep_writev(
    sqe: *mut io_uring_sqe,
    fd: c_int,
    iovecs: *const iovec,
    nr_vecs: c_uint,
    offset: __u64,
) {
    unsafe { io_uring_prep_rw(IORING_OP_WRITEV as c_int, sqe, fd, iovecs, nr_vecs, offset) }
}

/// ```c
/// IOURINGINLINE void io_uring_prep_read(struct io_uring_sqe *sqe, int fd,
///                                       void *buf, unsigned nbytes, __u64 offset)
/// {
///         io_uring_prep_rw(IORING_OP_READ, sqe, fd, buf, nbytes, offset);
/// }
/// ```
///
/// Generic where the C takes `void *`.
#[inline(always)]
pub unsafe fn io_uring_prep_read<T>(
    sqe: *mut io_uring_sqe,
    fd: c_int,
    buf: *mut T,
    nbytes: c_uint,
    offset: __u64,
) {
    unsafe {
        io_uring_prep_rw(
            IORING_OP_READ as c_int,
            sqe,
            fd,
            buf as *const T,
            nbytes,
            offset,
        )
    }
}

/// ```c
/// IOURINGINLINE void io_uring_prep_write(struct io_uring_sqe *sqe, int fd,
///                                        const void *buf, unsigned nbytes,
///                                        __u64 offset)
/// {
///         io_uring_prep_rw(IORING_OP_WRITE, sqe, fd, buf, nbytes, offset);
/// }
/// ```
///
/// Generic where the C takes `const void *`.
#[inline(always)]
pub unsafe fn io_uring_prep_write<T>(
    sqe: *mut io_uring_sqe,
    fd: c_int,
    buf: *const T,
    nbytes: c_uint,
    offset: __u64,
) {
    unsafe { io_uring_prep_rw(IORING_OP_WRITE as c_int, sqe, fd, buf, nbytes, offset) }
}

/// ```c
/// IOURINGINLINE unsigned io_uring_cq_ready(const struct io_uring *ring)
/// {
///         return io_uring_smp_load_acquire(ring->cq.ktail) - *ring->cq.khead;
/// }
/// ```
#[inline(always)]
pub unsafe fn io_uring_cq_ready(ring: *const io_uring) -> c_uint {
    unsafe { io_uring_smp_load_acquire((*ring).cq.ktail).wrapping_sub(*(*ring).cq.khead) }
}

/// ```c
/// IOURINGINLINE struct io_uring_sqe *_io_uring_get_sqe(struct io_uring *ring)
/// {
///         struct io_uring_sq *sq = &ring->sq;
///         unsigned int head, next = sq->sqe_tail + 1;
///         int shift = 0;
///
///         if (ring->flags & IORING_SETUP_SQE128)
///                 shift = 1;
///         if (!(ring->flags & IORING_SETUP_SQPOLL))
///                 head = *sq->khead;
///         else
///                 head = io_uring_smp_load_acquire(sq->khead);
///
///         if (next - head <= sq->ring_entries) {
///                 struct io_uring_sqe *sqe;
///
///                 sqe = &sq->sqes[(sq->sqe_tail & sq->ring_mask) << shift];
///                 sq->sqe_tail = next;
///                 io_uring_initialize_sqe(sqe);
///                 return sqe;
///         }
///
///         return NULL;
/// }
/// ```
///
/// The ring's indexes are unsigned and wrap, as the C's do.
#[inline(always)]
pub unsafe fn _io_uring_get_sqe(ring: *mut io_uring) -> *mut io_uring_sqe {
    unsafe {
        let sq: *mut io_uring_sq = &raw mut (*ring).sq;
        let head: c_uint;
        let next: c_uint = (*sq).sqe_tail.wrapping_add(1);
        let mut shift: c_int = 0;

        if (*ring).flags & IORING_SETUP_SQE128 != 0 {
            shift = 1;
        }
        if (*ring).flags & IORING_SETUP_SQPOLL == 0 {
            head = *(*sq).khead;
        } else {
            head = io_uring_smp_load_acquire((*sq).khead);
        }

        if next.wrapping_sub(head) <= (*sq).ring_entries {
            let sqe: *mut io_uring_sqe;

            sqe = (*sq)
                .sqes
                .offset((((*sq).sqe_tail & (*sq).ring_mask) << shift) as isize);
            (*sq).sqe_tail = next;
            io_uring_initialize_sqe(sqe);
            return sqe;
        }

        core::ptr::null_mut()
    }
}

/// ```c
/// #ifndef LIBURING_INTERNAL
/// IOURINGINLINE struct io_uring_sqe *io_uring_get_sqe(struct io_uring *ring)
/// {
///         return _io_uring_get_sqe(ring);
/// }
/// #else
/// ...
/// ```
#[inline(always)]
pub unsafe fn io_uring_get_sqe(ring: *mut io_uring) -> *mut io_uring_sqe {
    unsafe { _io_uring_get_sqe(ring) }
}
