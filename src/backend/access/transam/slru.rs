/*-------------------------------------------------------------------------
 *
 * slru.rs
 *		Simple LRU buffering for wrap-around-able permanent metadata
 *
 * This module is used to maintain various pieces of transaction status
 * indexed by TransactionId (such as commit status, parent transaction ID,
 * commit timestamp), as well as storage for multixacts, serializable
 * isolation locks and NOTIFY traffic.  Extensions can define their own
 * SLRUs, too.
 *
 * Under ordinary circumstances we expect that write traffic will occur
 * mostly to the latest page (and to the just-prior page, soon after a
 * page transition).  Read traffic will probably touch a larger span of
 * pages, but a relatively small number of buffers should be sufficient.
 *
 * We use a simple least-recently-used scheme to manage a pool of shared
 * page buffers, split in banks by the lowest bits of the page number, and
 * the management algorithm only processes the bank to which the desired
 * page belongs, so a linear search is sufficient; there's no need for a
 * hashtable or anything fancy.  The algorithm is straight LRU except that
 * we will never swap out the latest page (since we know it's going to be
 * hit again eventually).
 *
 * We use per-bank control LWLocks to protect the shared data structures,
 * plus per-buffer LWLocks that synchronize I/O for each buffer.  The
 * bank's control lock must be held to examine or modify any of the bank's
 * shared state.  A process that is reading in or writing out a page
 * buffer does not hold the control lock, only the per-buffer lock for the
 * buffer it is working on.  One exception is latest_page_number, which is
 * read and written using atomic ops.
 *
 * "Holding the bank control lock" means exclusive lock in all cases
 * except for SimpleLruReadPage_ReadOnly(); see comments for
 * SlruRecentlyUsed() for the implications of that.
 *
 * When initiating I/O on a buffer, we acquire the per-buffer lock exclusively
 * before releasing the control lock.  The per-buffer lock is released after
 * completing the I/O, re-acquiring the control lock, and updating the shared
 * state.  (Deadlock is not possible here, because we never try to initiate
 * I/O when someone else is already doing I/O on the same buffer.)
 * To wait for I/O to complete, release the control lock, acquire the
 * per-buffer lock in shared mode, immediately release the per-buffer lock,
 * reacquire the control lock, and then recheck state (since arbitrary things
 * could have happened while we didn't have the lock).
 *
 * As with the regular buffer manager, it is possible for another process
 * to re-dirty a page that is currently being written out.  This is handled
 * by re-setting the page's page_dirty flag.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/backend/access/transam/slru.rs
 *
 * Ported from slru.c.
 *
 * Port notes.
 *
 * Shared memory is reached through raw pointers only: `shared->x[i]` is
 * `*(*shared).x.offset(i as isize)`.  Slot numbers, bank numbers and LSN
 * group indexes are ints bounded by the number of slots (at most
 * SLRU_MAX_ALLOWED_BUFFERS), so the plain operators on them cannot
 * overflow; the LRU counters do wrap, and are computed with wrapping_*.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, align_of, offset_of, size_of, size_of_val, zeroed};
use core::ptr::{null, null_mut};

use pg_sys::libc::{ENOENT, errno, memcpy, memset, strlen, strspn};
use pg_sys::*;

pg_check_decl!(SimpleLruRequestWithOpts(_));
pg_check_decl!(SimpleLruAutotuneBuffers(_, _));
pg_check_decl!(SimpleLruZeroPage(_, _));
pg_check_decl!(SimpleLruZeroAndWritePage(_, _));
pg_check_decl!(SimpleLruReadPage(_, _, _, _));
pg_check_decl!(SimpleLruReadPage_ReadOnly(_, _, _));
pg_check_decl!(SimpleLruWritePage(_, _));
pg_check_decl!(SimpleLruWriteAll(_, _));
#[cfg(USE_ASSERT_CHECKING)]
pg_check_decl!(SlruPagePrecedesUnitTests(_, _));
pg_check_decl!(SimpleLruTruncate(_, _));
pg_check_decl!(SimpleLruDoesPhysicalPageExist(_, _));
pg_check_decl!(SlruScanDirectory(_, _, _));
pg_check_decl!(SlruDeleteSegment(_, _));
pg_check_decl!(SlruSyncFileTag(_, _, _));
pg_check_decl!(SlruScanDirCbReportPresence(_, _, _, _));
pg_check_decl!(SlruScanDirCbDeleteAll(_, _, _, _));
pg_check_decl!(check_slru_buffers(_, _));
pg_check_decl!(shmem_slru_init(_, _));
pg_check_decl!(shmem_slru_attach(_, _));

/*
 * Converts segment number to the filename of the segment.
 *
 * "path" should point to a buffer at least MAXPGPATH characters long.
 *
 * If ctl->long_segment_names is true, segno can be in the range [0, 2^60-1].
 * The resulting file name is made of 15 characters, e.g. dir/123456789ABCDEF.
 *
 * If ctl->long_segment_names is false, segno can be in the range [0, 2^24-1].
 * The resulting file name is made of 4 to 6 characters, as of:
 *
 *  dir/1234   for [0, 2^16-1]
 *  dir/12345  for [2^16, 2^20-1]
 *  dir/123456 for [2^20, 2^24-1]
 */
#[inline(always)]
unsafe fn SlruFileName(ctl: *mut SlruDesc, path: *mut c_char, segno: int64) -> c_int {
    if (*ctl).options.long_segment_names {
        /*
         * We could use 16 characters here but the disadvantage would be that
         * the SLRU segments will be hard to distinguish from WAL segments.
         *
         * For this reason we use 15 characters. It is enough but also means
         * that in the future we can't decrease SLRU_PAGES_PER_SEGMENT easily.
         */
        Assert!(segno >= 0 && segno <= 0xFFFFFFFFFFFFFFF_i64);
        /*
         * "%s/%015" PRIX64: the int64 segno is passed for the unsigned
         * conversion, as the C passes it; the cast writes that out.  The
         * size is the int MAXPGPATH converted to size_t.
         */
        snprintf!(
            path,
            MAXPGPATH as usize,
            "%s/%015llX",
            (*ctl).options.Dir,
            segno as uint64
        )
    } else {
        /*
         * Despite the fact that %04X format string is used up to 24 bit
         * integers are allowed. See SlruCorrectSegmentFilenameLength()
         */
        Assert!(segno >= 0 && segno <= 0xFFFFFF_i64);
        snprintf!(
            path,
            MAXPGPATH as usize,
            "%s/%04X",
            (*ctl).options.Dir,
            segno as c_uint
        )
    }
}

/*
 * During SimpleLruWriteAll(), we will usually not need to write more than one
 * or two physical files, but we may need to write several pages per file.  We
 * can consolidate the I/O requests by leaving files open until control returns
 * to SimpleLruWriteAll().  This data structure remembers which files are open.
 */
const MAX_WRITEALL_BUFFERS: c_int = 16;

#[repr(C)]
struct SlruWriteAllData {
    num_files: c_int,                              /* # files actually open */
    fd: [c_int; MAX_WRITEALL_BUFFERS as usize],    /* their FD's */
    segno: [int64; MAX_WRITEALL_BUFFERS as usize], /* their log seg#s */
}

/* the layout of the C's struct (checked against the C with sizeof/offsetof) */
const _: () = assert!(size_of::<SlruWriteAllData>() == 200);
const _: () = assert!(align_of::<SlruWriteAllData>() == 8);
const _: () = assert!(offset_of!(SlruWriteAllData, num_files) == 0);
const _: () = assert!(offset_of!(SlruWriteAllData, fd) == 4);
const _: () = assert!(offset_of!(SlruWriteAllData, segno) == 72);

type SlruWriteAll = *mut SlruWriteAllData;

/*
 * Bank size for the slot array.  Pages are assigned a bank according to their
 * page number, with each bank being this size.  We want a power of 2 so that
 * we can determine the bank number for a page with just bit shifting; we also
 * want to keep the bank size small so that LRU victim search is fast.  16
 * buffers per bank seems a good number.
 */
const SLRU_BANK_BITSHIFT: c_int = 4;
const SLRU_BANK_SIZE: c_int = 1 << SLRU_BANK_BITSHIFT;

/*
 * Macro to get the bank number to which the slot belongs.
 */
/* #define SlotGetBankNumber(slotno)	((slotno) >> SLRU_BANK_BITSHIFT) */
#[inline(always)]
fn SlotGetBankNumber(slotno: c_int) -> c_int {
    slotno >> SLRU_BANK_BITSHIFT
}

/*
 * Populate a file tag describing a segment file.  We only use the segment
 * number, since we can derive everything else we need by having separate
 * sync handler functions for clog, multixact etc.
 */
/*
 * #define INIT_SLRUFILETAG(a,xx_handler,xx_segno) \
 * ( \
 *     memset(&(a), 0, sizeof(FileTag)), \
 *     (a).handler = (xx_handler), \
 *     (a).segno = (xx_segno) \
 * )
 *
 * Every caller passes the SyncRequestHandler of the SLRU, converted to the
 * int16 field, and an int64 segment number, converted to the uint64 field.
 */
#[inline(always)]
unsafe fn INIT_SLRUFILETAG(a: *mut FileTag, xx_handler: SyncRequestHandler, xx_segno: int64) {
    memset(a.cast::<c_void>(), 0, size_of::<FileTag>());
    (*a).handler = xx_handler as int16;
    (*a).segno = xx_segno as uint64;
}

/* Saved info for SlruReportIOError */
type SlruErrorCause = c_uint;
const SLRU_OPEN_FAILED: SlruErrorCause = 0;
const SLRU_SEEK_FAILED: SlruErrorCause = 1;
const SLRU_READ_FAILED: SlruErrorCause = 2;
const SLRU_WRITE_FAILED: SlruErrorCause = 3;
const SLRU_FSYNC_FAILED: SlruErrorCause = 4;
const SLRU_CLOSE_FAILED: SlruErrorCause = 5;

/* (the C's statics are zero-initialized: SLRU_OPEN_FAILED and 0) */
static mut slru_errcause: SlruErrorCause = SLRU_OPEN_FAILED;
static mut slru_errno: c_int = 0;

/*
 * static void SimpleLruZeroLSNs(SlruDesc *ctl, int slotno);
 * static void SimpleLruWaitIO(SlruDesc *ctl, int slotno);
 * static void SlruInternalWritePage(SlruDesc *ctl, int slotno, SlruWriteAll fdata);
 * static bool SlruPhysicalReadPage(SlruDesc *ctl, int64 pageno, int slotno);
 * static bool SlruPhysicalWritePage(SlruDesc *ctl, int64 pageno, int slotno,
 *                                   SlruWriteAll fdata);
 * static void SlruReportIOError(SlruDesc *ctl, int64 pageno,
 *                               const void *opaque_data);
 * static int  SlruSelectLRUPage(SlruDesc *ctl, int64 pageno);
 *
 * static bool SlruScanDirCbDeleteCutoff(SlruDesc *ctl, char *filename,
 *                                       int64 segpage, void *data);
 * static void SlruInternalDeleteSegment(SlruDesc *ctl, int64 segno);
 * static inline void SlruRecentlyUsed(SlruShared shared, int slotno);
 */

/*
 * Initialization of shared memory
 */

/*
 * Each term is the int nslots (or nbanks, or nslots * nlsns computed in
 * int) converted to size_t and multiplied by a sizeof, as in the C; the
 * products and sums are computed in size_t and wrap as the C's would.
 * The last term, BLCKSZ * nslots, is computed in int and converted.
 */
unsafe fn SimpleLruShmemSize(nslots: c_int, nlsns: c_int) -> Size {
    let nbanks: c_int = nslots / SLRU_BANK_SIZE;
    let mut sz: Size;

    Assert!(nslots <= SLRU_MAX_ALLOWED_BUFFERS);
    Assert!(nslots % SLRU_BANK_SIZE == 0);

    /* we assume nslots isn't so large as to risk overflow */
    sz = MAXALIGN(size_of::<SlruSharedData>());
    sz = sz.wrapping_add(MAXALIGN(
        (nslots as Size).wrapping_mul(size_of::<*mut c_char>()),
    )); /* page_buffer[] */
    sz = sz.wrapping_add(MAXALIGN(
        (nslots as Size).wrapping_mul(size_of::<SlruPageStatus>()),
    )); /* page_status[] */
    sz = sz.wrapping_add(MAXALIGN((nslots as Size).wrapping_mul(size_of::<bool>()))); /* page_dirty[] */
    sz = sz.wrapping_add(MAXALIGN((nslots as Size).wrapping_mul(size_of::<int64>()))); /* page_number[] */
    sz = sz.wrapping_add(MAXALIGN((nslots as Size).wrapping_mul(size_of::<c_int>()))); /* page_lru_count[] */
    sz = sz.wrapping_add(MAXALIGN(
        (nslots as Size).wrapping_mul(size_of::<LWLockPadded>()),
    )); /* buffer_locks[] */
    sz = sz.wrapping_add(MAXALIGN(
        (nbanks as Size).wrapping_mul(size_of::<LWLockPadded>()),
    )); /* bank_locks[] */
    sz = sz.wrapping_add(MAXALIGN((nbanks as Size).wrapping_mul(size_of::<c_int>()))); /* bank_cur_lru_count[] */

    if nlsns > 0 {
        sz = sz.wrapping_add(MAXALIGN(
            (nslots.wrapping_mul(nlsns) as Size).wrapping_mul(size_of::<XLogRecPtr>()),
        )); /* group_lsn[] */
    }

    BUFFERALIGN(sz).wrapping_add(BLCKSZ.wrapping_mul(nslots) as Size)
}

/*
 * Determine a number of SLRU buffers to use.
 *
 * We simply divide shared_buffers by the divisor given and cap
 * that at the maximum given; but always at least SLRU_BANK_SIZE.
 * Round down to the nearest multiple of SLRU_BANK_SIZE.
 */
/*
 * All in int, as in the C.  x - x % 16 cannot overflow; the callers pass
 * constant positive divisors.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SimpleLruAutotuneBuffers(divisor: c_int, max: c_int) -> c_int {
    Min(
        max.wrapping_sub(max % SLRU_BANK_SIZE),
        Max(
            SLRU_BANK_SIZE,
            (NBuffers / divisor).wrapping_sub((NBuffers / divisor) % SLRU_BANK_SIZE),
        ),
    )
}

/*
 * Register a simple LRU cache in shared memory.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SimpleLruRequestWithOpts(options: *const SlruOpts) {
    let options_copy: *mut SlruOpts;

    Assert!(!(*options).name.is_null());
    Assert!((*options).nslots > 0);
    Assert!((*options).PagePrecedes.is_some());
    Assert!((*options).errdetail_for_io_error.is_some());

    options_copy = MemoryContextAlloc(TopMemoryContext, size_of::<SlruOpts>()) as *mut SlruOpts;
    memcpy(
        options_copy.cast::<c_void>(),
        options.cast::<c_void>(),
        size_of::<SlruOpts>(),
    );

    (*options_copy).base.name = (*options).name;
    /* (the Size is converted to the ssize_t field) */
    (*options_copy).base.size =
        SimpleLruShmemSize((*options_copy).nslots, (*options_copy).nlsns) as isize;

    ShmemRequestInternal(&raw mut (*options_copy).base, SHMEM_KIND_SLRU);
}

/* Initialize locks and shared memory area */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shmem_slru_init(
    location: *mut c_void,
    base_options: *mut ShmemStructOpts,
) {
    let options: *mut SlruOpts = base_options as *mut SlruOpts;
    /* (SlruDesc *) options->desc: the field already has that type */
    let desc: *mut SlruDesc = (*options).desc;
    let mut namebuf: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];
    let shared: SlruShared;
    let nslots: c_int = (*options).nslots;
    let nbanks: c_int = nslots / SLRU_BANK_SIZE;
    let nlsns: c_int = (*options).nlsns;
    let mut ptr: *mut c_char;
    let mut offset: Size;

    shared = location as SlruShared;
    (*desc).shared = shared;
    /* (the int is converted to the uint16 field) */
    (*desc).nbanks = nbanks as uint16;
    memcpy(
        (&raw mut (*desc).options).cast::<c_void>(),
        options.cast::<c_void>(),
        size_of::<SlruOpts>(),
    );

    /* assign new tranche IDs, if not given */
    if (*desc).options.buffer_tranche_id == 0 {
        snprintf!(
            namebuf.as_mut_ptr(),
            size_of_val(&namebuf),
            "%s buffer",
            (*desc).options.name
        );
        (*desc).options.buffer_tranche_id = LWLockNewTrancheId(namebuf.as_ptr());
    }
    if (*desc).options.bank_tranche_id == 0 {
        snprintf!(
            namebuf.as_mut_ptr(),
            size_of_val(&namebuf),
            "%s bank",
            (*desc).options.name
        );
        (*desc).options.bank_tranche_id = LWLockNewTrancheId(namebuf.as_ptr());
    }

    Assert!(nslots <= SLRU_MAX_ALLOWED_BUFFERS);

    memset(shared.cast::<c_void>(), 0, size_of::<SlruSharedData>());

    (*shared).num_slots = nslots;
    (*shared).lsn_groups_per_page = nlsns;

    pg_atomic_init_u64(&raw mut (*shared).latest_page_number, 0);

    (*shared).slru_stats_idx = pgstat_get_slru_index((*desc).options.name);

    /*
     * The offsets are the terms of SimpleLruShmemSize(), computed in size_t
     * in the same order.
     */
    ptr = shared as *mut c_char;
    offset = MAXALIGN(size_of::<SlruSharedData>());
    (*shared).page_buffer = ptr.add(offset) as *mut *mut c_char;
    offset = offset.wrapping_add(MAXALIGN(
        (nslots as Size).wrapping_mul(size_of::<*mut c_char>()),
    ));
    (*shared).page_status = ptr.add(offset) as *mut SlruPageStatus;
    offset = offset.wrapping_add(MAXALIGN(
        (nslots as Size).wrapping_mul(size_of::<SlruPageStatus>()),
    ));
    (*shared).page_dirty = ptr.add(offset) as *mut bool;
    offset = offset.wrapping_add(MAXALIGN((nslots as Size).wrapping_mul(size_of::<bool>())));
    (*shared).page_number = ptr.add(offset) as *mut int64;
    offset = offset.wrapping_add(MAXALIGN((nslots as Size).wrapping_mul(size_of::<int64>())));
    (*shared).page_lru_count = ptr.add(offset) as *mut c_int;
    offset = offset.wrapping_add(MAXALIGN((nslots as Size).wrapping_mul(size_of::<c_int>())));

    /* Initialize LWLocks */
    (*shared).buffer_locks = ptr.add(offset) as *mut LWLockPadded;
    offset = offset.wrapping_add(MAXALIGN(
        (nslots as Size).wrapping_mul(size_of::<LWLockPadded>()),
    ));
    (*shared).bank_locks = ptr.add(offset) as *mut LWLockPadded;
    offset = offset.wrapping_add(MAXALIGN(
        (nbanks as Size).wrapping_mul(size_of::<LWLockPadded>()),
    ));
    (*shared).bank_cur_lru_count = ptr.add(offset) as *mut c_int;
    offset = offset.wrapping_add(MAXALIGN((nbanks as Size).wrapping_mul(size_of::<c_int>())));

    if nlsns > 0 {
        (*shared).group_lsn = ptr.add(offset) as *mut XLogRecPtr;
        offset = offset.wrapping_add(MAXALIGN(
            (nslots.wrapping_mul(nlsns) as Size).wrapping_mul(size_of::<XLogRecPtr>()),
        ));
    }

    ptr = ptr.add(BUFFERALIGN(offset));
    {
        let mut slotno: c_int = 0;
        while slotno < nslots {
            LWLockInitialize(
                &raw mut (*(*shared).buffer_locks.offset(slotno as isize)).lock,
                (*desc).options.buffer_tranche_id,
            );

            *(*shared).page_buffer.offset(slotno as isize) = ptr;
            *(*shared).page_status.offset(slotno as isize) = SLRU_PAGE_EMPTY;
            *(*shared).page_dirty.offset(slotno as isize) = false;
            *(*shared).page_lru_count.offset(slotno as isize) = 0;
            ptr = ptr.offset(BLCKSZ as isize);
            slotno += 1;
        }
    }

    /* Initialize the slot banks. */
    {
        let mut bankno: c_int = 0;
        while bankno < nbanks {
            LWLockInitialize(
                &raw mut (*(*shared).bank_locks.offset(bankno as isize)).lock,
                (*desc).options.bank_tranche_id,
            );
            *(*shared).bank_cur_lru_count.offset(bankno as isize) = 0;
            bankno += 1;
        }
    }

    /* Should fit to estimated shmem size */
    /* (the ptrdiff_t is converted to size_t for the comparison) */
    Assert!(ptr.offset_from(shared as *mut c_char) as Size <= SimpleLruShmemSize(nslots, nlsns));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn shmem_slru_attach(
    location: *mut c_void,
    base_options: *mut ShmemStructOpts,
) {
    let options: *mut SlruOpts = base_options as *mut SlruOpts;
    /* (SlruDesc *) options->desc: the field already has that type */
    let desc: *mut SlruDesc = (*options).desc;
    let nslots: c_int = (*options).nslots;
    let nbanks: c_int = nslots / SLRU_BANK_SIZE;

    (*desc).shared = location as SlruShared;
    /* (the int is converted to the uint16 field) */
    (*desc).nbanks = nbanks as uint16;
    memcpy(
        (&raw mut (*desc).options).cast::<c_void>(),
        options.cast::<c_void>(),
        size_of::<SlruOpts>(),
    );
}

/*
 * Helper function for GUC check_hook to check whether slru buffers are in
 * multiples of SLRU_BANK_SIZE.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_slru_buffers(name: *const c_char, newval: *mut c_int) -> bool {
    /* Valid values are multiples of SLRU_BANK_SIZE */
    if *newval % SLRU_BANK_SIZE == 0 {
        return true;
    }

    GUC_check_errdetail!("\"%s\" must be a multiple of %d.", name, SLRU_BANK_SIZE);
    false
}

/*
 * Initialize (or reinitialize) a page to zeroes.
 *
 * The page is not actually written, just set up in shared memory.
 * The slot number of the new page is returned.
 *
 * Bank lock must be held at entry, and will be held at exit.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SimpleLruZeroPage(ctl: *mut SlruDesc, pageno: int64) -> c_int {
    let shared: SlruShared = (*ctl).shared;
    let slotno: c_int;

    Assert!(LWLockHeldByMeInMode(
        SimpleLruGetBankLock(ctl, pageno),
        LW_EXCLUSIVE
    ));

    /* Find a suitable buffer slot for the page */
    slotno = SlruSelectLRUPage(ctl, pageno);
    Assert!(
        *(*shared).page_status.offset(slotno as isize) == SLRU_PAGE_EMPTY
            || (*(*shared).page_status.offset(slotno as isize) == SLRU_PAGE_VALID
                && !*(*shared).page_dirty.offset(slotno as isize))
            || *(*shared).page_number.offset(slotno as isize) == pageno
    );

    /* Mark the slot as containing this page */
    *(*shared).page_number.offset(slotno as isize) = pageno;
    *(*shared).page_status.offset(slotno as isize) = SLRU_PAGE_VALID;
    *(*shared).page_dirty.offset(slotno as isize) = true;
    SlruRecentlyUsed(shared, slotno);

    /* Set the buffer to zeroes */
    /* (the int BLCKSZ is converted to the Size length) */
    MemSet(
        *(*shared).page_buffer.offset(slotno as isize),
        0,
        BLCKSZ as Size,
    );

    /* Set the LSNs for this new page to zero */
    SimpleLruZeroLSNs(ctl, slotno);

    /*
     * Assume this page is now the latest active page.
     *
     * Note that because both this routine and SlruSelectLRUPage run with a
     * SLRU bank lock held, it is not possible for this to be zeroing a page
     * that SlruSelectLRUPage is going to evict simultaneously.  Therefore,
     * there's no memory barrier here.
     */
    /* (the int64 page number is converted to the uint64 parameter) */
    pg_atomic_write_u64(&raw mut (*shared).latest_page_number, pageno as uint64);

    /* update the stats counter of zeroed pages */
    pgstat_count_slru_blocks_zeroed((*shared).slru_stats_idx);

    slotno
}

/*
 * Zero all the LSNs we store for this slru page.
 *
 * This should be called each time we create a new page, and each time we read
 * in a page from disk into an existing buffer.  (Such an old page cannot
 * have any interesting LSNs, since we'd have flushed them before writing
 * the page in the first place.)
 *
 * This assumes that InvalidXLogRecPtr is bitwise-all-0.
 */
unsafe fn SimpleLruZeroLSNs(ctl: *mut SlruDesc, slotno: c_int) {
    let shared: SlruShared = (*ctl).shared;

    if (*shared).lsn_groups_per_page > 0 {
        /*
         * slotno * lsn_groups_per_page indexes group_lsn[], which has
         * nslots * nlsns entries; the length is the positive int converted
         * to size_t, times the sizeof.
         */
        MemSet(
            (*shared)
                .group_lsn
                .offset((slotno * (*shared).lsn_groups_per_page) as isize),
            0,
            ((*shared).lsn_groups_per_page as Size) * size_of::<XLogRecPtr>(),
        );
    }
}

/*
 * This is a convenience wrapper for the common case of zeroing a page and
 * immediately flushing it to disk.
 *
 * SLRU bank lock is acquired and released here.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SimpleLruZeroAndWritePage(ctl: *mut SlruDesc, pageno: int64) {
    let slotno: c_int;
    let lock: *mut LWLock;

    lock = SimpleLruGetBankLock(ctl, pageno);
    LWLockAcquire(lock, LW_EXCLUSIVE);

    /* Create and zero the page */
    slotno = SimpleLruZeroPage(ctl, pageno);

    /* Make sure it's written out */
    SimpleLruWritePage(ctl, slotno);
    Assert!(!*(*(*ctl).shared).page_dirty.offset(slotno as isize));

    LWLockRelease(lock);
}

/*
 * Wait for any active I/O on a page slot to finish.  (This does not
 * guarantee that new I/O hasn't been started before we return, though.
 * In fact the slot might not even contain the same page anymore.)
 *
 * Bank lock must be held at entry, and will be held at exit.
 */
unsafe fn SimpleLruWaitIO(ctl: *mut SlruDesc, slotno: c_int) {
    let shared: SlruShared = (*ctl).shared;
    let bankno: c_int = SlotGetBankNumber(slotno);

    Assert!(*(*shared).page_status.offset(slotno as isize) != SLRU_PAGE_EMPTY);

    /* See notes at top of file */
    LWLockRelease(&raw mut (*(*shared).bank_locks.offset(bankno as isize)).lock);
    LWLockAcquire(
        &raw mut (*(*shared).buffer_locks.offset(slotno as isize)).lock,
        LW_SHARED,
    );
    LWLockRelease(&raw mut (*(*shared).buffer_locks.offset(slotno as isize)).lock);
    LWLockAcquire(
        &raw mut (*(*shared).bank_locks.offset(bankno as isize)).lock,
        LW_EXCLUSIVE,
    );

    /*
     * If the slot is still in an io-in-progress state, then either someone
     * already started a new I/O on the slot, or a previous I/O failed and
     * neglected to reset the page state.  That shouldn't happen, really, but
     * it seems worth a few extra cycles to check and recover from it. We can
     * cheaply test for failure by seeing if the buffer lock is still held (we
     * assume that transaction abort would release the lock).
     */
    if *(*shared).page_status.offset(slotno as isize) == SLRU_PAGE_READ_IN_PROGRESS
        || *(*shared).page_status.offset(slotno as isize) == SLRU_PAGE_WRITE_IN_PROGRESS
    {
        if LWLockConditionalAcquire(
            &raw mut (*(*shared).buffer_locks.offset(slotno as isize)).lock,
            LW_SHARED,
        ) {
            /* indeed, the I/O must have failed */
            if *(*shared).page_status.offset(slotno as isize) == SLRU_PAGE_READ_IN_PROGRESS {
                *(*shared).page_status.offset(slotno as isize) = SLRU_PAGE_EMPTY;
            } else {
                /* write_in_progress */
                *(*shared).page_status.offset(slotno as isize) = SLRU_PAGE_VALID;
                *(*shared).page_dirty.offset(slotno as isize) = true;
            }
            LWLockRelease(&raw mut (*(*shared).buffer_locks.offset(slotno as isize)).lock);
        }
    }
}

/*
 * Find a page in a shared buffer, reading it in if necessary.
 * The page number must correspond to an already-initialized page.
 *
 * If write_ok is true then it is OK to return a page that is in
 * WRITE_IN_PROGRESS state; it is the caller's responsibility to be sure
 * that modification of the page is safe.  If write_ok is false then we
 * will not return the page until it is not undergoing active I/O.
 *
 * On error, the passed-in 'opaque_data' is passed to the
 * 'errdetail_for_io_error' callback, to provide details on the operation that
 * failed.  It is only used for error reporting.
 *
 * Return value is the shared-buffer slot number now holding the page.
 * The buffer's LRU access info is updated.
 *
 * The correct bank lock must be held at entry, and will be held at exit.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SimpleLruReadPage(
    ctl: *mut SlruDesc,
    pageno: int64,
    write_ok: bool,
    opaque_data: *const c_void,
) -> c_int {
    let shared: SlruShared = (*ctl).shared;
    let banklock: *mut LWLock = SimpleLruGetBankLock(ctl, pageno);

    Assert!(LWLockHeldByMeInMode(banklock, LW_EXCLUSIVE));

    /* Outer loop handles restart if we must wait for someone else's I/O */
    loop {
        let slotno: c_int;
        let ok: bool;

        /* See if page already is in memory; if not, pick victim slot */
        slotno = SlruSelectLRUPage(ctl, pageno);

        /* Did we find the page in memory? */
        if *(*shared).page_status.offset(slotno as isize) != SLRU_PAGE_EMPTY
            && *(*shared).page_number.offset(slotno as isize) == pageno
        {
            /*
             * If page is still being read in, we must wait for I/O.  Likewise
             * if the page is being written and the caller said that's not OK.
             */
            if *(*shared).page_status.offset(slotno as isize) == SLRU_PAGE_READ_IN_PROGRESS
                || (*(*shared).page_status.offset(slotno as isize) == SLRU_PAGE_WRITE_IN_PROGRESS
                    && !write_ok)
            {
                SimpleLruWaitIO(ctl, slotno);
                /* Now we must recheck state from the top */
                continue;
            }
            /* Otherwise, it's ready to use */
            SlruRecentlyUsed(shared, slotno);

            /* update the stats counter of pages found in the SLRU */
            pgstat_count_slru_blocks_hit((*shared).slru_stats_idx);

            return slotno;
        }

        /* We found no match; assert we selected a freeable slot */
        Assert!(
            *(*shared).page_status.offset(slotno as isize) == SLRU_PAGE_EMPTY
                || (*(*shared).page_status.offset(slotno as isize) == SLRU_PAGE_VALID
                    && !*(*shared).page_dirty.offset(slotno as isize))
        );

        /* Mark the slot read-busy */
        *(*shared).page_number.offset(slotno as isize) = pageno;
        *(*shared).page_status.offset(slotno as isize) = SLRU_PAGE_READ_IN_PROGRESS;
        *(*shared).page_dirty.offset(slotno as isize) = false;

        /* Acquire per-buffer lock (cannot deadlock, see notes at top) */
        LWLockAcquire(
            &raw mut (*(*shared).buffer_locks.offset(slotno as isize)).lock,
            LW_EXCLUSIVE,
        );

        /* Release bank lock while doing I/O */
        LWLockRelease(banklock);

        /* Do the read */
        ok = SlruPhysicalReadPage(ctl, pageno, slotno);

        /* Set the LSNs for this newly read-in page to zero */
        SimpleLruZeroLSNs(ctl, slotno);

        /* Re-acquire bank control lock and update page state */
        LWLockAcquire(banklock, LW_EXCLUSIVE);

        Assert!(
            *(*shared).page_number.offset(slotno as isize) == pageno
                && *(*shared).page_status.offset(slotno as isize) == SLRU_PAGE_READ_IN_PROGRESS
                && !*(*shared).page_dirty.offset(slotno as isize)
        );

        *(*shared).page_status.offset(slotno as isize) =
            if ok { SLRU_PAGE_VALID } else { SLRU_PAGE_EMPTY };

        LWLockRelease(&raw mut (*(*shared).buffer_locks.offset(slotno as isize)).lock);

        /* Now it's okay to ereport if we failed */
        if !ok {
            SlruReportIOError(ctl, pageno, opaque_data);
        }

        SlruRecentlyUsed(shared, slotno);

        /* update the stats counter of pages not found in SLRU */
        pgstat_count_slru_blocks_read((*shared).slru_stats_idx);

        return slotno;
    }
}

/*
 * Find a page in a shared buffer, reading it in if necessary.
 * The page number must correspond to an already-initialized page.
 * The caller must intend only read-only access to the page.
 *
 * On error, the passed-in 'opaque_data' is passed to the
 * 'errdetail_for_io_error' callback, to provide details on the operation that
 * failed.  It is only used for error reporting.
 *
 * Return value is the shared-buffer slot number now holding the page.
 * The buffer's LRU access info is updated.
 *
 * Bank control lock must NOT be held at entry, but will be held at exit.
 * It is unspecified whether the lock will be shared or exclusive.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SimpleLruReadPage_ReadOnly(
    ctl: *mut SlruDesc,
    pageno: int64,
    opaque_data: *const c_void,
) -> c_int {
    let shared: SlruShared = (*ctl).shared;
    let banklock: *mut LWLock = SimpleLruGetBankLock(ctl, pageno);
    /*
     * The remainder is computed in int64 (nbanks, a uint16, is promoted) and
     * converted to int; bankno is below nbanks, so the bank's first and
     * last slots are within the slot arrays.
     */
    let bankno: c_int = (pageno % ((*ctl).nbanks as int64)) as c_int;
    let bankstart: c_int = bankno * SLRU_BANK_SIZE;
    let bankend: c_int = bankstart + SLRU_BANK_SIZE;

    /* Try to find the page while holding only shared lock */
    LWLockAcquire(banklock, LW_SHARED);

    /* See if page is already in a buffer */
    {
        let mut slotno: c_int = bankstart;
        while slotno < bankend {
            if *(*shared).page_status.offset(slotno as isize) != SLRU_PAGE_EMPTY
                && *(*shared).page_number.offset(slotno as isize) == pageno
                && *(*shared).page_status.offset(slotno as isize) != SLRU_PAGE_READ_IN_PROGRESS
            {
                /* See comments for SlruRecentlyUsed() */
                SlruRecentlyUsed(shared, slotno);

                /* update the stats counter of pages found in the SLRU */
                pgstat_count_slru_blocks_hit((*shared).slru_stats_idx);

                return slotno;
            }
            slotno += 1;
        }
    }

    /* No luck, so switch to normal exclusive lock and do regular read */
    LWLockRelease(banklock);
    LWLockAcquire(banklock, LW_EXCLUSIVE);

    SimpleLruReadPage(ctl, pageno, true, opaque_data)
}

/*
 * Write a page from a shared buffer, if necessary.
 * Does nothing if the specified slot is not dirty.
 *
 * NOTE: only one write attempt is made here.  Hence, it is possible that
 * the page is still dirty at exit (if someone else re-dirtied it during
 * the write).  However, we *do* attempt a fresh write even if the page
 * is already being written; this is for checkpoints.
 *
 * Bank lock must be held at entry, and will be held at exit.
 */
unsafe fn SlruInternalWritePage(ctl: *mut SlruDesc, slotno: c_int, fdata: SlruWriteAll) {
    let shared: SlruShared = (*ctl).shared;
    let pageno: int64 = *(*shared).page_number.offset(slotno as isize);
    let bankno: c_int = SlotGetBankNumber(slotno);
    let ok: bool;

    Assert!(*(*shared).page_status.offset(slotno as isize) != SLRU_PAGE_EMPTY);
    Assert!(LWLockHeldByMeInMode(
        SimpleLruGetBankLock(ctl, pageno),
        LW_EXCLUSIVE
    ));

    /* If a write is in progress, wait for it to finish */
    while *(*shared).page_status.offset(slotno as isize) == SLRU_PAGE_WRITE_IN_PROGRESS
        && *(*shared).page_number.offset(slotno as isize) == pageno
    {
        SimpleLruWaitIO(ctl, slotno);
    }

    /*
     * Do nothing if page is not dirty, or if buffer no longer contains the
     * same page we were called for.
     */
    if !*(*shared).page_dirty.offset(slotno as isize)
        || *(*shared).page_status.offset(slotno as isize) != SLRU_PAGE_VALID
        || *(*shared).page_number.offset(slotno as isize) != pageno
    {
        return;
    }

    /*
     * Mark the slot write-busy, and clear the dirtybit.  After this point, a
     * transaction status update on this page will mark it dirty again.
     */
    *(*shared).page_status.offset(slotno as isize) = SLRU_PAGE_WRITE_IN_PROGRESS;
    *(*shared).page_dirty.offset(slotno as isize) = false;

    /* Acquire per-buffer lock (cannot deadlock, see notes at top) */
    LWLockAcquire(
        &raw mut (*(*shared).buffer_locks.offset(slotno as isize)).lock,
        LW_EXCLUSIVE,
    );

    /* Release bank lock while doing I/O */
    LWLockRelease(&raw mut (*(*shared).bank_locks.offset(bankno as isize)).lock);

    /* Do the write */
    ok = SlruPhysicalWritePage(ctl, pageno, slotno, fdata);

    /* If we failed, and we're in a flush, better close the files */
    if !ok && !fdata.is_null() {
        let mut i: c_int = 0;
        while i < (*fdata).num_files {
            CloseTransientFile((*fdata).fd[i as usize]);
            i += 1;
        }
    }

    /* Re-acquire bank lock and update page state */
    LWLockAcquire(
        &raw mut (*(*shared).bank_locks.offset(bankno as isize)).lock,
        LW_EXCLUSIVE,
    );

    Assert!(
        *(*shared).page_number.offset(slotno as isize) == pageno
            && *(*shared).page_status.offset(slotno as isize) == SLRU_PAGE_WRITE_IN_PROGRESS
    );

    /* If we failed to write, mark the page dirty again */
    if !ok {
        *(*shared).page_dirty.offset(slotno as isize) = true;
    }

    *(*shared).page_status.offset(slotno as isize) = SLRU_PAGE_VALID;

    LWLockRelease(&raw mut (*(*shared).buffer_locks.offset(slotno as isize)).lock);

    /* Now it's okay to ereport if we failed */
    if !ok {
        SlruReportIOError(ctl, pageno, null());
    }

    /* If part of a checkpoint, count this as a SLRU buffer written. */
    if !fdata.is_null() {
        /* (counters: ++ wraps, as the C's does under -fwrapv) */
        CheckpointStats.ckpt_slru_written = CheckpointStats.ckpt_slru_written.wrapping_add(1);
        PendingCheckpointerStats.slru_written =
            PendingCheckpointerStats.slru_written.wrapping_add(1);
    }
}

/*
 * Wrapper of SlruInternalWritePage, for external callers.
 * fdata is always passed a NULL here.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SimpleLruWritePage(ctl: *mut SlruDesc, slotno: c_int) {
    Assert!(*(*(*ctl).shared).page_status.offset(slotno as isize) != SLRU_PAGE_EMPTY);

    SlruInternalWritePage(ctl, slotno, null_mut());
}

/*
 * Return whether the given page exists on disk.
 *
 * A false return means that either the file does not exist, or that it's not
 * large enough to contain the given page.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SimpleLruDoesPhysicalPageExist(ctl: *mut SlruDesc, pageno: int64) -> bool {
    let segno: int64 = pageno / SLRU_PAGES_PER_SEGMENT as int64;
    /* (the int64 remainder, of magnitude below 32, is converted to int) */
    let rpageno: c_int = (pageno % SLRU_PAGES_PER_SEGMENT as int64) as c_int;
    /* (|rpageno| < 32: the product is below 2^18) */
    let offset: c_int = rpageno * BLCKSZ;
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let fd: c_int;
    let result: bool;
    let endpos: off_t;

    /* update the stats counter of checked pages */
    pgstat_count_slru_blocks_exists((*(*ctl).shared).slru_stats_idx);

    SlruFileName(ctl, path.as_mut_ptr(), segno);

    fd = OpenTransientFile(path.as_ptr(), O_RDONLY | PG_BINARY);
    if fd < 0 {
        /* expected: file doesn't exist */
        if *errno() == ENOENT {
            return false;
        }

        /* report error normally */
        slru_errcause = SLRU_OPEN_FAILED;
        slru_errno = *errno();
        SlruReportIOError(ctl, pageno, null());
    }

    endpos = lseek(fd, 0, SEEK_END);
    if endpos < 0 {
        slru_errcause = SLRU_SEEK_FAILED;
        slru_errno = *errno();
        SlruReportIOError(ctl, pageno, null());
    }

    /* (offset + BLCKSZ is below 2^19, computed in int and converted) */
    result = endpos >= (offset + BLCKSZ) as off_t;

    if CloseTransientFile(fd) != 0 {
        slru_errcause = SLRU_CLOSE_FAILED;
        slru_errno = *errno();
        return false;
    }

    result
}

/*
 * Physical read of a (previously existing) page into a buffer slot
 *
 * On failure, we cannot just ereport(ERROR) since caller has put state in
 * shared memory that must be undone.  So, we return false and save enough
 * info in static variables to let SlruReportIOError make the report.
 *
 * For now, assume it's not worth keeping a file pointer open across
 * read/write operations.  We could cache one virtual file pointer ...
 */
unsafe fn SlruPhysicalReadPage(ctl: *mut SlruDesc, pageno: int64, slotno: c_int) -> bool {
    pg_func!(SlruPhysicalReadPage);
    let shared: SlruShared = (*ctl).shared;
    let segno: int64 = pageno / SLRU_PAGES_PER_SEGMENT as int64;
    /* (the int64 remainder, of magnitude below 32, is converted to int) */
    let rpageno: c_int = (pageno % SLRU_PAGES_PER_SEGMENT as int64) as c_int;
    /* (|rpageno| < 32: the int product is below 2^18, converted to off_t) */
    let offset: off_t = (rpageno * BLCKSZ) as off_t;
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let fd: c_int;

    SlruFileName(ctl, path.as_mut_ptr(), segno);

    /*
     * In a crash-and-restart situation, it's possible for us to receive
     * commands to set the commit status of transactions whose bits are in
     * already-truncated segments of the commit log (see notes in
     * SlruPhysicalWritePage).  Hence, if we are InRecovery, allow the case
     * where the file doesn't exist, and return zeroes instead.
     */
    fd = OpenTransientFile(path.as_ptr(), O_RDONLY | PG_BINARY);
    if fd < 0 {
        if *errno() != ENOENT || !InRecovery {
            slru_errcause = SLRU_OPEN_FAILED;
            slru_errno = *errno();
            return false;
        }

        ereport!(
            LOG,
            errmsg!(
                "file \"%s\" doesn't exist, reading as zeroes",
                path.as_ptr()
            )
        );
        MemSet(
            *(*shared).page_buffer.offset(slotno as isize),
            0,
            BLCKSZ as Size,
        );
        return true;
    }

    *errno() = 0;
    pgstat_report_wait_start(WAIT_EVENT_SLRU_READ);
    /* (the ssize_t result against the int BLCKSZ, converted) */
    if pg_pread(
        fd,
        (*(*shared).page_buffer.offset(slotno as isize)).cast::<c_void>(),
        BLCKSZ as usize,
        offset,
    ) != BLCKSZ as isize
    {
        pgstat_report_wait_end();
        slru_errcause = SLRU_READ_FAILED;
        slru_errno = *errno();
        CloseTransientFile(fd);
        return false;
    }
    pgstat_report_wait_end();

    if CloseTransientFile(fd) != 0 {
        slru_errcause = SLRU_CLOSE_FAILED;
        slru_errno = *errno();
        return false;
    }

    true
}

/*
 * Physical write of a page from a buffer slot
 *
 * On failure, we cannot just ereport(ERROR) since caller has put state in
 * shared memory that must be undone.  So, we return false and save enough
 * info in static variables to let SlruReportIOError make the report.
 *
 * For now, assume it's not worth keeping a file pointer open across
 * independent read/write operations.  We do batch operations during
 * SimpleLruWriteAll, though.
 *
 * fdata is NULL for a standalone write, pointer to open-file info during
 * SimpleLruWriteAll.
 */
unsafe fn SlruPhysicalWritePage(
    ctl: *mut SlruDesc,
    pageno: int64,
    slotno: c_int,
    mut fdata: SlruWriteAll,
) -> bool {
    let shared: SlruShared = (*ctl).shared;
    let segno: int64 = pageno / SLRU_PAGES_PER_SEGMENT as int64;
    /* (the int64 remainder, of magnitude below 32, is converted to int) */
    let rpageno: c_int = (pageno % SLRU_PAGES_PER_SEGMENT as int64) as c_int;
    /* (|rpageno| < 32: the int product is below 2^18, converted to off_t) */
    let offset: off_t = (rpageno * BLCKSZ) as off_t;
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut fd: c_int = -1;

    /* update the stats counter of written pages */
    pgstat_count_slru_blocks_written((*shared).slru_stats_idx);

    /*
     * Honor the write-WAL-before-data rule, if appropriate, so that we do not
     * write out data before associated WAL records.  This is the same action
     * performed during FlushBuffer() in the main buffer manager.
     */
    if !(*shared).group_lsn.is_null() {
        /*
         * We must determine the largest async-commit LSN for the page. This
         * is a bit tedious, but since this entire function is a slow path
         * anyway, it seems better to do this here than to maintain a per-page
         * LSN variable (which'd need an extra comparison in the
         * transaction-commit path).
         */
        let mut max_lsn: XLogRecPtr;
        let mut lsnindex: c_int;

        /* (lsnindex indexes group_lsn[], which has nslots * nlsns entries) */
        lsnindex = slotno * (*shared).lsn_groups_per_page;
        max_lsn = *(*shared).group_lsn.offset(lsnindex as isize);
        lsnindex += 1;
        {
            let mut lsnoff: c_int = 1;
            while lsnoff < (*shared).lsn_groups_per_page {
                let this_lsn: XLogRecPtr = *(*shared).group_lsn.offset(lsnindex as isize);
                lsnindex += 1;

                if max_lsn < this_lsn {
                    max_lsn = this_lsn;
                }
                lsnoff += 1;
            }
        }

        if XLogRecPtrIsValid(max_lsn) {
            /*
             * As noted above, elog(ERROR) is not acceptable here, so if
             * XLogFlush were to fail, we must PANIC.  This isn't much of a
             * restriction because XLogFlush is just about all critical
             * section anyway, but let's make sure.
             */
            START_CRIT_SECTION();
            XLogFlush(max_lsn);
            END_CRIT_SECTION();
        }
    }

    /*
     * During a SimpleLruWriteAll, we may already have the desired file open.
     */
    if !fdata.is_null() {
        let mut i: c_int = 0;
        while i < (*fdata).num_files {
            if (*fdata).segno[i as usize] == segno {
                fd = (*fdata).fd[i as usize];
                break;
            }
            i += 1;
        }
    }

    if fd < 0 {
        /*
         * If the file doesn't already exist, we should create it.  It is
         * possible for this to need to happen when writing a page that's not
         * first in its segment; we assume the OS can cope with that. (Note:
         * it might seem that it'd be okay to create files only when
         * SimpleLruZeroPage is called for the first page of a segment.
         * However, if after a crash and restart the REDO logic elects to
         * replay the log from a checkpoint before the latest one, then it's
         * possible that we will get commands to set transaction status of
         * transactions that have already been truncated from the commit log.
         * Easiest way to deal with that is to accept references to
         * nonexistent files here and in SlruPhysicalReadPage.)
         *
         * Note: it is possible for more than one backend to be executing this
         * code simultaneously for different pages of the same file. Hence,
         * don't use O_EXCL or O_TRUNC or anything like that.
         */
        SlruFileName(ctl, path.as_mut_ptr(), segno);
        fd = OpenTransientFile(path.as_ptr(), O_RDWR | O_CREAT | PG_BINARY);
        if fd < 0 {
            slru_errcause = SLRU_OPEN_FAILED;
            slru_errno = *errno();
            return false;
        }

        if !fdata.is_null() {
            if (*fdata).num_files < MAX_WRITEALL_BUFFERS {
                (*fdata).fd[(*fdata).num_files as usize] = fd;
                (*fdata).segno[(*fdata).num_files as usize] = segno;
                (*fdata).num_files += 1;
            } else {
                /*
                 * In the unlikely event that we exceed MAX_WRITEALL_BUFFERS,
                 * fall back to treating it as a standalone write.
                 */
                fdata = null_mut();
            }
        }
    }

    *errno() = 0;
    pgstat_report_wait_start(WAIT_EVENT_SLRU_WRITE);
    /* (the ssize_t result against the int BLCKSZ, converted) */
    if pg_pwrite(
        fd,
        (*(*shared).page_buffer.offset(slotno as isize)) as *const c_void,
        BLCKSZ as usize,
        offset,
    ) != BLCKSZ as isize
    {
        pgstat_report_wait_end();
        /* if write didn't set errno, assume problem is no disk space */
        if *errno() == 0 {
            *errno() = ENOSPC;
        }
        slru_errcause = SLRU_WRITE_FAILED;
        slru_errno = *errno();
        if fdata.is_null() {
            CloseTransientFile(fd);
        }
        return false;
    }
    pgstat_report_wait_end();

    /* Queue up a sync request for the checkpointer. */
    if (*ctl).options.sync_handler != SYNC_HANDLER_NONE {
        let mut tag = MaybeUninit::<FileTag>::uninit();

        INIT_SLRUFILETAG(tag.as_mut_ptr(), (*ctl).options.sync_handler, segno);
        if !RegisterSyncRequest(tag.as_ptr(), SYNC_REQUEST, false) {
            /* No space to enqueue sync request.  Do it synchronously. */
            pgstat_report_wait_start(WAIT_EVENT_SLRU_SYNC);
            if pg_fsync(fd) != 0 {
                pgstat_report_wait_end();
                slru_errcause = SLRU_FSYNC_FAILED;
                slru_errno = *errno();
                CloseTransientFile(fd);
                return false;
            }
            pgstat_report_wait_end();
        }
    }

    /* Close file, unless part of flush request. */
    if fdata.is_null() {
        if CloseTransientFile(fd) != 0 {
            slru_errcause = SLRU_CLOSE_FAILED;
            slru_errno = *errno();
            return false;
        }
    }

    true
}

/*
 * Issue the error message after failure of SlruPhysicalReadPage or
 * SlruPhysicalWritePage.  Call this after cleaning up shared-memory state.
 */
/*
 * The C's auxiliary call `opaque_data ?
 * ctl->options.errdetail_for_io_error(opaque_data) : 0` is the same
 * conditional expression in each report, evaluated after errmsg().
 */
unsafe fn SlruReportIOError(ctl: *mut SlruDesc, pageno: int64, opaque_data: *const c_void) {
    pg_func!(SlruReportIOError);
    let segno: int64 = pageno / SLRU_PAGES_PER_SEGMENT as int64;
    /* (the int64 remainder, of magnitude below 32, is converted to int) */
    let rpageno: c_int = (pageno % SLRU_PAGES_PER_SEGMENT as int64) as c_int;
    /* (|rpageno| < 32: the product is below 2^18) */
    let offset: c_int = rpageno * BLCKSZ;
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

    SlruFileName(ctl, path.as_mut_ptr(), segno);
    *errno() = slru_errno;
    match slru_errcause {
        SLRU_OPEN_FAILED => {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not open file \"%s\": %m", path.as_ptr()),
                if !opaque_data.is_null() {
                    (*ctl).options.errdetail_for_io_error.unwrap_unchecked()(opaque_data)
                } else {
                    0
                }
            );
        }
        SLRU_SEEK_FAILED => {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!(
                    "could not seek in file \"%s\" to offset %d: %m",
                    path.as_ptr(),
                    offset
                ),
                if !opaque_data.is_null() {
                    (*ctl).options.errdetail_for_io_error.unwrap_unchecked()(opaque_data)
                } else {
                    0
                }
            );
        }
        SLRU_READ_FAILED => {
            if *errno() != 0 {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!(
                        "could not read from file \"%s\" at offset %d: %m",
                        path.as_ptr(),
                        offset
                    ),
                    if !opaque_data.is_null() {
                        (*ctl).options.errdetail_for_io_error.unwrap_unchecked()(opaque_data)
                    } else {
                        0
                    }
                );
            } else {
                ereport!(
                    ERROR,
                    errmsg!(
                        "could not read from file \"%s\" at offset %d: read too few bytes",
                        path.as_ptr(),
                        offset
                    ),
                    if !opaque_data.is_null() {
                        (*ctl).options.errdetail_for_io_error.unwrap_unchecked()(opaque_data)
                    } else {
                        0
                    }
                );
            }
        }
        SLRU_WRITE_FAILED => {
            if *errno() != 0 {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!(
                        "could not write to file \"%s\" at offset %d: %m",
                        path.as_ptr(),
                        offset
                    ),
                    if !opaque_data.is_null() {
                        (*ctl).options.errdetail_for_io_error.unwrap_unchecked()(opaque_data)
                    } else {
                        0
                    }
                );
            } else {
                ereport!(
                    ERROR,
                    errmsg!(
                        "could not write to file \"%s\" at offset %d: wrote too few bytes",
                        path.as_ptr(),
                        offset
                    ),
                    if !opaque_data.is_null() {
                        (*ctl).options.errdetail_for_io_error.unwrap_unchecked()(opaque_data)
                    } else {
                        0
                    }
                );
            }
        }
        SLRU_FSYNC_FAILED => {
            ereport!(
                data_sync_elevel(ERROR),
                errcode_for_file_access(),
                errmsg!("could not fsync file \"%s\": %m", path.as_ptr()),
                if !opaque_data.is_null() {
                    (*ctl).options.errdetail_for_io_error.unwrap_unchecked()(opaque_data)
                } else {
                    0
                }
            );
        }
        SLRU_CLOSE_FAILED => {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not close file \"%s\": %m", path.as_ptr()),
                if !opaque_data.is_null() {
                    (*ctl).options.errdetail_for_io_error.unwrap_unchecked()(opaque_data)
                } else {
                    0
                }
            );
        }
        _ => {
            /* can't get here, we trust */
            elog!(
                ERROR,
                "unrecognized SimpleLru error cause: %d",
                slru_errcause as c_int
            );
        }
    }
}

/*
 * Mark a buffer slot "most recently used".
 */
#[inline(always)]
unsafe fn SlruRecentlyUsed(shared: SlruShared, slotno: c_int) {
    let bankno: c_int = SlotGetBankNumber(slotno);
    let mut new_lru_count: c_int = *(*shared).bank_cur_lru_count.offset(bankno as isize);

    Assert!(*(*shared).page_status.offset(slotno as isize) != SLRU_PAGE_EMPTY);

    /*
     * The reason for the if-test is that there are often many consecutive
     * accesses to the same page (particularly the latest page).  By
     * suppressing useless increments of bank_cur_lru_count, we reduce the
     * probability that old pages' counts will "wrap around" and make them
     * appear recently used.
     *
     * We allow this code to be executed concurrently by multiple processes
     * within SimpleLruReadPage_ReadOnly().  As long as int reads and writes
     * are atomic, this should not cause any completely-bogus values to enter
     * the computation.  However, it is possible for either bank_cur_lru_count
     * or individual page_lru_count entries to be "reset" to lower values than
     * they should have, in case a process is delayed while it executes this
     * function.  With care in SlruSelectLRUPage(), this does little harm, and
     * in any case the absolute worst possible consequence is a nonoptimal
     * choice of page to evict.  The gain from allowing concurrent reads of
     * SLRU pages seems worth it.
     */
    if new_lru_count != *(*shared).page_lru_count.offset(slotno as isize) {
        /* (++new_lru_count: the counts wrap around, see above) */
        new_lru_count = new_lru_count.wrapping_add(1);
        *(*shared).bank_cur_lru_count.offset(bankno as isize) = new_lru_count;
        *(*shared).page_lru_count.offset(slotno as isize) = new_lru_count;
    }
}

/*
 * Select the slot to re-use when we need a free slot for the given page.
 *
 * The target page number is passed not only because we need to know the
 * correct bank to use, but also because we need to consider the possibility
 * that some other process reads in the target page while we are doing I/O to
 * free a slot.  Hence, check or recheck to see if any slot already holds the
 * target page, and return that slot if so.  Thus, the returned slot is
 * *either* a slot already holding the pageno (could be any state except
 * EMPTY), *or* a freeable slot (state EMPTY or CLEAN).
 *
 * The correct bank lock must be held at entry, and will be held at exit.
 */
unsafe fn SlruSelectLRUPage(ctl: *mut SlruDesc, pageno: int64) -> c_int {
    let shared: SlruShared = (*ctl).shared;

    /* Outer loop handles restart after I/O */
    loop {
        let cur_count: c_int;
        let mut bestvalidslot: c_int = 0; /* keep compiler quiet */
        let mut best_valid_delta: c_int = -1;
        let mut best_valid_page_number: int64 = 0; /* keep compiler quiet */
        let mut bestinvalidslot: c_int = 0; /* keep compiler quiet */
        let mut best_invalid_delta: c_int = -1;
        let mut best_invalid_page_number: int64 = 0; /* keep compiler quiet */
        /*
         * The remainder is computed in int64 (nbanks, a uint16, is promoted)
         * and converted to int; bankno is below nbanks.
         */
        let bankno: c_int = (pageno % ((*ctl).nbanks as int64)) as c_int;
        let bankstart: c_int = bankno * SLRU_BANK_SIZE;
        let bankend: c_int = bankstart + SLRU_BANK_SIZE;

        Assert!(LWLockHeldByMe(SimpleLruGetBankLock(ctl, pageno)));

        /* See if page already has a buffer assigned */
        {
            let mut slotno: c_int = bankstart;
            while slotno < bankend {
                if *(*shared).page_status.offset(slotno as isize) != SLRU_PAGE_EMPTY
                    && *(*shared).page_number.offset(slotno as isize) == pageno
                {
                    return slotno;
                }
                slotno += 1;
            }
        }

        /*
         * If we find any EMPTY slot, just select that one. Else choose a
         * victim page to replace.  We normally take the least recently used
         * valid page, but we will never take the slot containing
         * latest_page_number, even if it appears least recently used.  We
         * will select a slot that is already I/O busy only if there is no
         * other choice: a read-busy slot will not be least recently used once
         * the read finishes, and waiting for an I/O on a write-busy slot is
         * inferior to just picking some other slot.  Testing shows the slot
         * we pick instead will often be clean, allowing us to begin a read at
         * once.
         *
         * Normally the page_lru_count values will all be different and so
         * there will be a well-defined LRU page.  But since we allow
         * concurrent execution of SlruRecentlyUsed() within
         * SimpleLruReadPage_ReadOnly(), it is possible that multiple pages
         * acquire the same lru_count values.  In that case we break ties by
         * choosing the furthest-back page.
         *
         * Notice that this next line forcibly advances cur_lru_count to a
         * value that is certainly beyond any value that will be in the
         * page_lru_count array after the loop finishes.  This ensures that
         * the next execution of SlruRecentlyUsed will mark the page newly
         * used, even if it's for a page that has the current counter value.
         * That gets us back on the path to having good data when there are
         * multiple pages with the same lru_count.
         */
        /* cur_count = (shared->bank_cur_lru_count[bankno])++; (it wraps) */
        cur_count = *(*shared).bank_cur_lru_count.offset(bankno as isize);
        *(*shared).bank_cur_lru_count.offset(bankno as isize) = cur_count.wrapping_add(1);
        {
            let mut slotno: c_int = bankstart;
            while slotno < bankend {
                let mut this_delta: c_int;
                let this_page_number: int64;

                if *(*shared).page_status.offset(slotno as isize) == SLRU_PAGE_EMPTY {
                    return slotno;
                }

                this_delta =
                    cur_count.wrapping_sub(*(*shared).page_lru_count.offset(slotno as isize));
                if this_delta < 0 {
                    /*
                     * Clean up in case shared updates have caused cur_count
                     * increments to get "lost".  We back off the page counts,
                     * rather than trying to increase cur_count, to avoid any
                     * question of infinite loops or failure in the presence of
                     * wrapped-around counts.
                     */
                    *(*shared).page_lru_count.offset(slotno as isize) = cur_count;
                    this_delta = 0;
                }

                /*
                 * If this page is the one most recently zeroed, don't consider it
                 * an eviction candidate. See comments in SimpleLruZeroPage for an
                 * explanation about the lack of a memory barrier here.
                 */
                this_page_number = *(*shared).page_number.offset(slotno as isize);
                /* (the int64 is converted to uint64 for the comparison) */
                if this_page_number as uint64
                    == pg_atomic_read_u64(&raw mut (*shared).latest_page_number)
                {
                    slotno += 1;
                    continue;
                }

                if *(*shared).page_status.offset(slotno as isize) == SLRU_PAGE_VALID {
                    if this_delta > best_valid_delta
                        || (this_delta == best_valid_delta
                            && (*ctl).options.PagePrecedes.unwrap_unchecked()(
                                this_page_number,
                                best_valid_page_number,
                            ))
                    {
                        bestvalidslot = slotno;
                        best_valid_delta = this_delta;
                        best_valid_page_number = this_page_number;
                    }
                } else {
                    if this_delta > best_invalid_delta
                        || (this_delta == best_invalid_delta
                            && (*ctl).options.PagePrecedes.unwrap_unchecked()(
                                this_page_number,
                                best_invalid_page_number,
                            ))
                    {
                        bestinvalidslot = slotno;
                        best_invalid_delta = this_delta;
                        best_invalid_page_number = this_page_number;
                    }
                }
                slotno += 1;
            }
        }

        /*
         * If all pages (except possibly the latest one) are I/O busy, we'll
         * have to wait for an I/O to complete and then retry.  In that
         * unhappy case, we choose to wait for the I/O on the least recently
         * used slot, on the assumption that it was likely initiated first of
         * all the I/Os in progress and may therefore finish first.
         */
        if best_valid_delta < 0 {
            SimpleLruWaitIO(ctl, bestinvalidslot);
            continue;
        }

        /*
         * If the selected page is clean, we're set.
         */
        if !*(*shared).page_dirty.offset(bestvalidslot as isize) {
            return bestvalidslot;
        }

        /*
         * Write the page.
         */
        SlruInternalWritePage(ctl, bestvalidslot, null_mut());

        /*
         * Now loop back and try again.  This is the easiest way of dealing
         * with corner cases such as the victim page being re-dirtied while we
         * wrote it.
         */
    }
}

/*
 * Write dirty pages to disk during checkpoint or database shutdown.  Flushing
 * is deferred until the next call to ProcessSyncRequests(), though we do fsync
 * the containing directory here to make sure that newly created directory
 * entries are on disk.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SimpleLruWriteAll(ctl: *mut SlruDesc, allow_redirtied: bool) {
    let shared: SlruShared = (*ctl).shared;
    let mut fdata: SlruWriteAllData = zeroed(); /* uninitialized in the C */
    let mut pageno: int64 = 0;
    let mut prevbank: c_int = SlotGetBankNumber(0);
    let mut ok: bool;

    /* update the stats counter of flushes */
    pgstat_count_slru_flush((*shared).slru_stats_idx);

    /*
     * Find and write dirty pages
     */
    fdata.num_files = 0;

    LWLockAcquire(
        &raw mut (*(*shared).bank_locks.offset(prevbank as isize)).lock,
        LW_EXCLUSIVE,
    );

    {
        let mut slotno: c_int = 0;
        while slotno < (*shared).num_slots {
            let curbank: c_int = SlotGetBankNumber(slotno);

            /*
             * If the current bank lock is not same as the previous bank lock then
             * release the previous lock and acquire the new lock.
             */
            if curbank != prevbank {
                LWLockRelease(&raw mut (*(*shared).bank_locks.offset(prevbank as isize)).lock);
                LWLockAcquire(
                    &raw mut (*(*shared).bank_locks.offset(curbank as isize)).lock,
                    LW_EXCLUSIVE,
                );
                prevbank = curbank;
            }

            /* Do nothing if slot is unused */
            if *(*shared).page_status.offset(slotno as isize) == SLRU_PAGE_EMPTY {
                slotno += 1;
                continue;
            }

            SlruInternalWritePage(ctl, slotno, &raw mut fdata);

            /*
             * In some places (e.g. checkpoints), we cannot assert that the slot
             * is clean now, since another process might have re-dirtied it
             * already.  That's okay.
             */
            Assert!(
                allow_redirtied
                    || *(*shared).page_status.offset(slotno as isize) == SLRU_PAGE_EMPTY
                    || (*(*shared).page_status.offset(slotno as isize) == SLRU_PAGE_VALID
                        && !*(*shared).page_dirty.offset(slotno as isize))
            );
            slotno += 1;
        }
    }

    LWLockRelease(&raw mut (*(*shared).bank_locks.offset(prevbank as isize)).lock);

    /*
     * Now close any files that were open
     */
    ok = true;
    {
        let mut i: c_int = 0;
        while i < fdata.num_files {
            if CloseTransientFile(fdata.fd[i as usize]) != 0 {
                slru_errcause = SLRU_CLOSE_FAILED;
                slru_errno = *errno();
                /* (segno came from a page number divided by 32) */
                pageno = fdata.segno[i as usize].wrapping_mul(SLRU_PAGES_PER_SEGMENT as int64);
                ok = false;
            }
            i += 1;
        }
    }
    if !ok {
        SlruReportIOError(ctl, pageno, null());
    }

    /* Ensure that directory entries for new files are on disk. */
    if (*ctl).options.sync_handler != SYNC_HANDLER_NONE {
        fsync_fname((*ctl).options.Dir, true);
    }
}

/*
 * Remove all segments before the one holding the passed page number
 *
 * All SLRUs prevent concurrent calls to this function, either with an LWLock
 * or by calling it only as part of a checkpoint.  Mutual exclusion must begin
 * before computing cutoffPage.  Mutual exclusion must end after any limit
 * update that would permit other backends to write fresh data into the
 * segment immediately preceding the one containing cutoffPage.  Otherwise,
 * when the SLRU is quite full, SimpleLruTruncate() might delete that segment
 * after it has accrued freshly-written data.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SimpleLruTruncate(ctl: *mut SlruDesc, mut cutoffPage: int64) {
    pg_func!(SimpleLruTruncate);
    let shared: SlruShared = (*ctl).shared;
    let mut prevbank: c_int;

    /* update the stats counter of truncates */
    pgstat_count_slru_truncate((*shared).slru_stats_idx);

    /*
     * Scan shared memory and remove any pages preceding the cutoff page, to
     * ensure we won't rewrite them later.  (Since this is normally called in
     * or just after a checkpoint, any dirty pages should have been flushed
     * already ... we're just being extra careful here.)
     */
    'restart: loop {
        /*
         * An important safety check: the current endpoint page must not be
         * eligible for removal.  This check is just a backstop against wraparound
         * bugs elsewhere in SLRU handling, so we don't care if we read a slightly
         * outdated value; therefore we don't add a memory barrier.
         */
        /* (the uint64 is converted to the int64 parameter) */
        if (*ctl).options.PagePrecedes.unwrap_unchecked()(
            pg_atomic_read_u64(&raw mut (*shared).latest_page_number) as int64,
            cutoffPage,
        ) {
            ereport!(
                LOG,
                errmsg!(
                    "could not truncate directory \"%s\": apparent wraparound",
                    (*ctl).options.Dir
                )
            );
            return;
        }

        prevbank = SlotGetBankNumber(0);
        LWLockAcquire(
            &raw mut (*(*shared).bank_locks.offset(prevbank as isize)).lock,
            LW_EXCLUSIVE,
        );
        {
            let mut slotno: c_int = 0;
            while slotno < (*shared).num_slots {
                let curbank: c_int = SlotGetBankNumber(slotno);

                /*
                 * If the current bank lock is not same as the previous bank lock then
                 * release the previous lock and acquire the new lock.
                 */
                if curbank != prevbank {
                    LWLockRelease(&raw mut (*(*shared).bank_locks.offset(prevbank as isize)).lock);
                    LWLockAcquire(
                        &raw mut (*(*shared).bank_locks.offset(curbank as isize)).lock,
                        LW_EXCLUSIVE,
                    );
                    prevbank = curbank;
                }

                if *(*shared).page_status.offset(slotno as isize) == SLRU_PAGE_EMPTY {
                    slotno += 1;
                    continue;
                }
                if !(*ctl).options.PagePrecedes.unwrap_unchecked()(
                    *(*shared).page_number.offset(slotno as isize),
                    cutoffPage,
                ) {
                    slotno += 1;
                    continue;
                }

                /*
                 * If page is clean, just change state to EMPTY (expected case).
                 */
                if *(*shared).page_status.offset(slotno as isize) == SLRU_PAGE_VALID
                    && !*(*shared).page_dirty.offset(slotno as isize)
                {
                    *(*shared).page_status.offset(slotno as isize) = SLRU_PAGE_EMPTY;
                    slotno += 1;
                    continue;
                }

                /*
                 * Hmm, we have (or may have) I/O operations acting on the page, so
                 * we've got to wait for them to finish and then start again. This is
                 * the same logic as in SlruSelectLRUPage.  (XXX if page is dirty,
                 * wouldn't it be OK to just discard it without writing it?
                 * SlruMayDeleteSegment() uses a stricter qualification, so we might
                 * not delete this page in the end; even if we don't delete it, we
                 * won't have cause to read its data again.  For now, keep the logic
                 * the same as it was.)
                 */
                if *(*shared).page_status.offset(slotno as isize) == SLRU_PAGE_VALID {
                    SlruInternalWritePage(ctl, slotno, null_mut());
                } else {
                    SimpleLruWaitIO(ctl, slotno);
                }

                LWLockRelease(&raw mut (*(*shared).bank_locks.offset(prevbank as isize)).lock);
                /* goto restart; */
                continue 'restart;
            }
        }

        LWLockRelease(&raw mut (*(*shared).bank_locks.offset(prevbank as isize)).lock);
        break;
    }

    /* Now we can remove the old segment(s) */
    let _ = SlruScanDirectory(
        ctl,
        Some(SlruScanDirCbDeleteCutoff),
        (&raw mut cutoffPage).cast::<c_void>(),
    );
}

/*
 * Delete an individual SLRU segment.
 *
 * NB: This does not touch the SLRU buffers themselves, callers have to ensure
 * they either can't yet contain anything, or have already been cleaned out.
 */
unsafe fn SlruInternalDeleteSegment(ctl: *mut SlruDesc, segno: int64) {
    pg_func!(SlruInternalDeleteSegment);
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

    /* Forget any fsync requests queued for this segment. */
    if (*ctl).options.sync_handler != SYNC_HANDLER_NONE {
        let mut tag = MaybeUninit::<FileTag>::uninit();

        INIT_SLRUFILETAG(tag.as_mut_ptr(), (*ctl).options.sync_handler, segno);
        RegisterSyncRequest(tag.as_ptr(), SYNC_FORGET_REQUEST, true);
    }

    /* Unlink the file. */
    SlruFileName(ctl, path.as_mut_ptr(), segno);
    ereport!(
        DEBUG2,
        errmsg_internal!("removing file \"%s\"", path.as_ptr())
    );
    unlink(path.as_ptr());
}

/*
 * Delete an individual SLRU segment, identified by the segment number.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SlruDeleteSegment(ctl: *mut SlruDesc, segno: int64) {
    let shared: SlruShared = (*ctl).shared;
    let mut prevbank: c_int = SlotGetBankNumber(0);
    let mut did_write: bool;

    /* Clean out any possibly existing references to the segment. */
    LWLockAcquire(
        &raw mut (*(*shared).bank_locks.offset(prevbank as isize)).lock,
        LW_EXCLUSIVE,
    );
    'restart: loop {
        did_write = false;
        {
            let mut slotno: c_int = 0;
            while slotno < (*shared).num_slots {
                let pagesegno: int64;
                let curbank: c_int = SlotGetBankNumber(slotno);

                /*
                 * If the current bank lock is not same as the previous bank lock then
                 * release the previous lock and acquire the new lock.
                 */
                if curbank != prevbank {
                    LWLockRelease(&raw mut (*(*shared).bank_locks.offset(prevbank as isize)).lock);
                    LWLockAcquire(
                        &raw mut (*(*shared).bank_locks.offset(curbank as isize)).lock,
                        LW_EXCLUSIVE,
                    );
                    prevbank = curbank;
                }

                if *(*shared).page_status.offset(slotno as isize) == SLRU_PAGE_EMPTY {
                    slotno += 1;
                    continue;
                }

                pagesegno = *(*shared).page_number.offset(slotno as isize)
                    / SLRU_PAGES_PER_SEGMENT as int64;
                /* not the segment we're looking for */
                if pagesegno != segno {
                    slotno += 1;
                    continue;
                }

                /* If page is clean, just change state to EMPTY (expected case). */
                if *(*shared).page_status.offset(slotno as isize) == SLRU_PAGE_VALID
                    && !*(*shared).page_dirty.offset(slotno as isize)
                {
                    *(*shared).page_status.offset(slotno as isize) = SLRU_PAGE_EMPTY;
                    slotno += 1;
                    continue;
                }

                /* Same logic as SimpleLruTruncate() */
                if *(*shared).page_status.offset(slotno as isize) == SLRU_PAGE_VALID {
                    SlruInternalWritePage(ctl, slotno, null_mut());
                } else {
                    SimpleLruWaitIO(ctl, slotno);
                }

                did_write = true;
                slotno += 1;
            }
        }

        /*
         * Be extra careful and re-check. The IO functions release the control
         * lock, so new pages could have been read in.
         */
        if did_write {
            /* goto restart; */
            continue 'restart;
        }
        break;
    }

    SlruInternalDeleteSegment(ctl, segno);

    LWLockRelease(&raw mut (*(*shared).bank_locks.offset(prevbank as isize)).lock);
}

/*
 * Determine whether a segment is okay to delete.
 *
 * segpage is the first page of the segment, and cutoffPage is the oldest (in
 * PagePrecedes order) page in the SLRU containing still-useful data.  Since
 * every core PagePrecedes callback implements "wrap around", check the
 * segment's first and last pages:
 *
 * first<cutoff  && last<cutoff:  yes
 * first<cutoff  && last>=cutoff: no; cutoff falls inside this segment
 * first>=cutoff && last<cutoff:  no; wrap point falls inside this segment
 * first>=cutoff && last>=cutoff: no; every page of this segment is too young
 */
unsafe fn SlruMayDeleteSegment(ctl: *mut SlruDesc, segpage: int64, cutoffPage: int64) -> bool {
    /*
     * segpage comes from a file name (SlruScanDirectory: a 15-digit segment
     * number times 32 wraps in int64), so the sum wraps as the C's does.
     */
    let seg_last_page: int64 = segpage
        .wrapping_add(SLRU_PAGES_PER_SEGMENT as int64)
        .wrapping_sub(1);

    Assert!(segpage % SLRU_PAGES_PER_SEGMENT as int64 == 0);

    (*ctl).options.PagePrecedes.unwrap_unchecked()(segpage, cutoffPage)
        && (*ctl).options.PagePrecedes.unwrap_unchecked()(seg_last_page, cutoffPage)
}

/*
 * The arithmetic is the C's, with its conversions written out: per_page is
 * converted to uint32 wherever it meets a TransactionId or the uint32
 * offset, and the uint32 quotients are converted to the int64 parameters
 * of PagePrecedes.  Everything wraps as in the C.
 */
#[cfg(USE_ASSERT_CHECKING)]
unsafe fn SlruPagePrecedesTestOffset(ctl: *mut SlruDesc, per_page: c_int, offset: uint32) {
    let lhs: TransactionId;
    let rhs: TransactionId;
    let mut newestPage: int64;
    let mut oldestPage: int64;
    let mut newestXact: TransactionId;
    let mut oldestXact: TransactionId;

    /* This must be called after the Slru has been initialized */
    Assert!((*ctl).options.PagePrecedes.is_some());

    /*
     * Compare an XID pair having undefined order (see RFC 1982), a pair at
     * "opposite ends" of the XID space.  TransactionIdPrecedes() treats each
     * as preceding the other.  If RHS is oldestXact, LHS is the first XID we
     * must not assign.
     */
    lhs = (per_page as uint32).wrapping_add(offset); /* skip first page to avoid non-normal XIDs */
    rhs = lhs.wrapping_add(1u32 << 31);
    Assert!(TransactionIdPrecedes(lhs, rhs));
    Assert!(TransactionIdPrecedes(rhs, lhs));
    Assert!(!TransactionIdPrecedes(lhs.wrapping_sub(1), rhs));
    Assert!(TransactionIdPrecedes(rhs, lhs.wrapping_sub(1)));
    Assert!(TransactionIdPrecedes(lhs.wrapping_add(1), rhs));
    Assert!(!TransactionIdPrecedes(rhs, lhs.wrapping_add(1)));
    Assert!(!TransactionIdFollowsOrEquals(lhs, rhs));
    Assert!(!TransactionIdFollowsOrEquals(rhs, lhs));
    Assert!(!(*ctl).options.PagePrecedes.unwrap_unchecked()(
        (lhs / per_page as uint32) as int64,
        (lhs / per_page as uint32) as int64
    ));
    Assert!(!(*ctl).options.PagePrecedes.unwrap_unchecked()(
        (lhs / per_page as uint32) as int64,
        (rhs / per_page as uint32) as int64
    ));
    Assert!(!(*ctl).options.PagePrecedes.unwrap_unchecked()(
        (rhs / per_page as uint32) as int64,
        (lhs / per_page as uint32) as int64
    ));
    Assert!(!(*ctl).options.PagePrecedes.unwrap_unchecked()(
        (lhs.wrapping_sub(per_page as uint32) / per_page as uint32) as int64,
        (rhs / per_page as uint32) as int64
    ));
    Assert!((*ctl).options.PagePrecedes.unwrap_unchecked()(
        (rhs / per_page as uint32) as int64,
        (lhs.wrapping_sub(3_i32.wrapping_mul(per_page) as uint32) / per_page as uint32) as int64
    ));
    Assert!((*ctl).options.PagePrecedes.unwrap_unchecked()(
        (rhs / per_page as uint32) as int64,
        (lhs.wrapping_sub(2_i32.wrapping_mul(per_page) as uint32) / per_page as uint32) as int64
    ));
    Assert!(
        (*ctl).options.PagePrecedes.unwrap_unchecked()(
            (rhs / per_page as uint32) as int64,
            (lhs.wrapping_sub(1_i32.wrapping_mul(per_page) as uint32) / per_page as uint32)
                as int64
        ) || !(1u32 << 31).is_multiple_of(per_page as uint32) /* (1U << 31) % per_page != 0 */
    ); /* See CommitTsPagePrecedes() */
    Assert!(
        (*ctl).options.PagePrecedes.unwrap_unchecked()(
            (lhs.wrapping_add(1_i32.wrapping_mul(per_page) as uint32) / per_page as uint32)
                as int64,
            (rhs / per_page as uint32) as int64
        ) || !(1u32 << 31).is_multiple_of(per_page as uint32) /* (1U << 31) % per_page != 0 */
    );
    Assert!((*ctl).options.PagePrecedes.unwrap_unchecked()(
        (lhs.wrapping_add(2_i32.wrapping_mul(per_page) as uint32) / per_page as uint32) as int64,
        (rhs / per_page as uint32) as int64
    ));
    Assert!((*ctl).options.PagePrecedes.unwrap_unchecked()(
        (lhs.wrapping_add(3_i32.wrapping_mul(per_page) as uint32) / per_page as uint32) as int64,
        (rhs / per_page as uint32) as int64
    ));
    Assert!(!(*ctl).options.PagePrecedes.unwrap_unchecked()(
        (rhs / per_page as uint32) as int64,
        (lhs.wrapping_add(per_page as uint32) / per_page as uint32) as int64
    ));

    /*
     * GetNewTransactionId() has assigned the last XID it can safely use, and
     * that XID is in the *LAST* page of the second segment.  We must not
     * delete that segment.
     */
    newestPage = (2 * SLRU_PAGES_PER_SEGMENT - 1) as int64;
    /* (int64 * int + uint32, computed in int64, truncated on assignment) */
    newestXact = newestPage
        .wrapping_mul(per_page as int64)
        .wrapping_add(offset as int64) as TransactionId;
    Assert!((newestXact / per_page as uint32) as int64 == newestPage);
    oldestXact = newestXact.wrapping_add(1);
    oldestXact = oldestXact.wrapping_sub(1u32 << 31);
    oldestPage = (oldestXact / per_page as uint32) as int64;
    Assert!(!SlruMayDeleteSegment(
        ctl,
        newestPage.wrapping_sub(newestPage % SLRU_PAGES_PER_SEGMENT as int64),
        oldestPage
    ));

    /*
     * GetNewTransactionId() has assigned the last XID it can safely use, and
     * that XID is in the *FIRST* page of the second segment.  We must not
     * delete that segment.
     */
    newestPage = SLRU_PAGES_PER_SEGMENT as int64;
    newestXact = newestPage
        .wrapping_mul(per_page as int64)
        .wrapping_add(offset as int64) as TransactionId;
    Assert!((newestXact / per_page as uint32) as int64 == newestPage);
    oldestXact = newestXact.wrapping_add(1);
    oldestXact = oldestXact.wrapping_sub(1u32 << 31);
    oldestPage = (oldestXact / per_page as uint32) as int64;
    Assert!(!SlruMayDeleteSegment(
        ctl,
        newestPage.wrapping_sub(newestPage % SLRU_PAGES_PER_SEGMENT as int64),
        oldestPage
    ));
}

/*
 * Unit-test a PagePrecedes function.
 *
 * This assumes every uint32 >= FirstNormalTransactionId is a valid key.  It
 * assumes each value occupies a contiguous, fixed-size region of SLRU bytes.
 * (MultiXactMemberCtl separates flags from XIDs.  NotifyCtl has
 * variable-length entries, no keys, and no random access.  These unit tests
 * do not apply to them.)
 */
/* (the int quotient and difference are converted to the uint32 parameter) */
#[cfg(USE_ASSERT_CHECKING)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SlruPagePrecedesUnitTests(ctl: *mut SlruDesc, per_page: c_int) {
    /* Test first, middle and last entries of a page. */
    SlruPagePrecedesTestOffset(ctl, per_page, 0);
    SlruPagePrecedesTestOffset(ctl, per_page, (per_page / 2) as uint32);
    SlruPagePrecedesTestOffset(ctl, per_page, per_page.wrapping_sub(1) as uint32);
}

/*
 * SlruScanDirectory callback
 *		This callback reports true if there's any segment wholly prior to the
 *		one containing the page passed as "data".
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn SlruScanDirCbReportPresence(
    ctl: *mut SlruDesc,
    filename: *mut c_char,
    segpage: int64,
    data: *mut c_void,
) -> bool {
    let cutoffPage: int64 = *(data as *mut int64);

    if SlruMayDeleteSegment(ctl, segpage, cutoffPage) {
        return true; /* found one; don't iterate any more */
    }

    false /* keep going */
}

/*
 * SlruScanDirectory callback.
 *		This callback deletes segments prior to the one passed in as "data".
 */
#[allow(unused_variables)]
unsafe extern "C" fn SlruScanDirCbDeleteCutoff(
    ctl: *mut SlruDesc,
    filename: *mut c_char,
    segpage: int64,
    data: *mut c_void,
) -> bool {
    let cutoffPage: int64 = *(data as *mut int64);

    if SlruMayDeleteSegment(ctl, segpage, cutoffPage) {
        SlruInternalDeleteSegment(ctl, segpage / SLRU_PAGES_PER_SEGMENT as int64);
    }

    false /* keep going */
}

/*
 * SlruScanDirectory callback.
 *		This callback deletes all segments.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn SlruScanDirCbDeleteAll(
    ctl: *mut SlruDesc,
    filename: *mut c_char,
    segpage: int64,
    data: *mut c_void,
) -> bool {
    SlruInternalDeleteSegment(ctl, segpage / SLRU_PAGES_PER_SEGMENT as int64);

    false /* keep going */
}

/*
 * An internal function used by SlruScanDirectory().
 *
 * Returns true if a file with a name of a given length may be a correct
 * SLRU segment.
 */
#[inline(always)]
unsafe fn SlruCorrectSegmentFilenameLength(ctl: *mut SlruDesc, len: usize) -> bool {
    if (*ctl).options.long_segment_names {
        len == 15 /* see SlruFileName() */
    } else {
        /*
         * Commit 638cf09e76d allowed 5-character lengths. Later commit
         * 73c986adde5 allowed 6-character length.
         *
         * Note: There is an ongoing plan to migrate all SLRUs to 64-bit page
         * numbers, and the corresponding 15-character file names, which may
         * eventually deprecate the support for 4, 5, and 6-character names.
         */
        len == 4 || len == 5 || len == 6
    }
}

/*
 * Scan the SimpleLru directory and apply a callback to each file found in it.
 *
 * If the callback returns true, the scan is stopped.  The last return value
 * from the callback is returned.
 *
 * The callback receives the following arguments: 1. the SlruCtl struct for the
 * slru being truncated; 2. the filename being considered; 3. the page number
 * for the first page of that file; 4. a pointer to the opaque data given to us
 * by the caller.
 *
 * Note that the ordering in which the directory is scanned is not guaranteed.
 *
 * Note that no locking is applied.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SlruScanDirectory(
    ctl: *mut SlruDesc,
    callback: SlruScanCallback,
    data: *mut c_void,
) -> bool {
    pg_func!(SlruScanDirectory);
    let mut retval: bool = false;
    let cldir: *mut DIR;
    let mut clde: *mut dirent;
    let mut segno: int64;
    let mut segpage: int64;

    cldir = AllocateDir((*ctl).options.Dir);
    /* while ((clde = ReadDir(cldir, ctl->options.Dir)) != NULL) */
    loop {
        clde = ReadDir(cldir, (*ctl).options.Dir);
        if clde.is_null() {
            break;
        }
        let len: usize;

        len = strlen((*clde).d_name.as_ptr());

        if SlruCorrectSegmentFilenameLength(ctl, len)
            && strspn((*clde).d_name.as_ptr(), c"0123456789ABCDEF".as_ptr()) == len
        {
            segno = strtoi64((*clde).d_name.as_ptr(), null_mut(), 16);
            /* (a 15-digit segment number times 32 can wrap, as in the C) */
            segpage = segno.wrapping_mul(SLRU_PAGES_PER_SEGMENT as int64);

            elog!(
                DEBUG2,
                "SlruScanDirectory invoking callback on %s/%s",
                (*ctl).options.Dir,
                (*clde).d_name.as_ptr()
            );
            retval = callback.unwrap_unchecked()(ctl, (*clde).d_name.as_mut_ptr(), segpage, data);
            if retval {
                break;
            }
        }
    }
    FreeDir(cldir);

    retval
}

/*
 * Individual SLRUs (clog, ...) have to provide a sync.c handler function so
 * that they can provide the correct "SlruCtl" (otherwise we don't know how to
 * build the path), but they just forward to this common implementation that
 * performs the fsync.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SlruSyncFileTag(
    ctl: *mut SlruDesc,
    ftag: *const FileTag,
    path: *mut c_char,
) -> c_int {
    let fd: c_int;
    let save_errno: c_int;
    let result: c_int;

    /* (the uint64 segno is converted to the int64 parameter) */
    SlruFileName(ctl, path, (*ftag).segno as int64);

    fd = OpenTransientFile(path, O_RDWR | PG_BINARY);
    if fd < 0 {
        return -1;
    }

    pgstat_report_wait_start(WAIT_EVENT_SLRU_FLUSH_SYNC);
    result = pg_fsync(fd);
    pgstat_report_wait_end();
    save_errno = *errno();

    CloseTransientFile(fd);

    *errno() = save_errno;
    result
}
