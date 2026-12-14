/*-------------------------------------------------------------------------
 *
 * bufmgr.rs
 *	  buffer manager interface routines
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/storage/buffer/bufmgr.rs
 *
 * Ported from bufmgr.c.
 *
 * The probes of pg_trace.h (TRACE_POSTGRESQL_BUFFER_READ_START() and the
 * rest), like every probe in a build without dtrace, expand to
 * "do {} while (0)" and evaluate none of their arguments; they are kept
 * below as comments, in place.
 *
 *-------------------------------------------------------------------------
 */
/*
 * Principal entry points:
 *
 * ReadBuffer() -- find or create a buffer holding the requested page,
 *		and pin it so that no one can destroy it while this process
 *		is using it.
 *
 * StartReadBuffer() -- as above, with separate wait step
 * StartReadBuffers() -- multiple block version
 * WaitReadBuffers() -- second step of above
 *
 * ReleaseBuffer() -- unpin a buffer
 *
 * MarkBufferDirty() -- mark a pinned buffer's contents as "dirty".
 *		The disk write is delayed until buffer replacement or checkpoint.
 *
 * See also these files:
 *		freelist.c -- chooses victim for buffer replacement
 *		buf_table.c -- manages the buffer lookup table
 */

/*
 * #include "postgres.h"
 *
 * #include <sys/file.h>
 * #include <unistd.h>
 *
 * #include "access/tableam.h"
 * #include "access/xloginsert.h"
 * #include "access/xlogutils.h"
 * #ifdef USE_ASSERT_CHECKING
 * #include "catalog/pg_tablespace_d.h"
 * #endif
 * #include "catalog/storage.h"
 * #include "catalog/storage_xlog.h"
 * #include "common/hashfn.h"
 * #include "executor/instrument.h"
 * #include "lib/binaryheap.h"
 * #include "miscadmin.h"
 * #include "pg_trace.h"
 * #include "pgstat.h"
 * #include "postmaster/bgwriter.h"
 * #include "storage/aio.h"
 * #include "storage/buf_internals.h"
 * #include "storage/bufmgr.h"
 * #include "storage/fd.h"
 * #include "storage/ipc.h"
 * #include "storage/lmgr.h"
 * #include "storage/proc.h"
 * #include "storage/proclist.h"
 * #include "storage/procsignal.h"
 * #include "storage/read_stream.h"
 * #include "storage/smgr.h"
 * #include "storage/standby.h"
 * #include "utils/memdebug.h"
 * #include "utils/ps_status.h"
 * #include "utils/rel.h"
 * #include "utils/resowner.h"
 * #include "utils/timestamp.h"
 * #include "utils/wait_event.h"
 *
 * All of these are in pg_sys (wrapper.h and the twins under include/).
 */

use core::ffi::*;
use core::mem::{MaybeUninit, zeroed};
use core::ptr::{null_mut, read_volatile};

use pg_sys::cconv::double_to_int_as_c;
use pg_sys::libc::{bsearch, memcpy, memset};
use pg_sys::*;

pg_check_decl!(PrefetchSharedBuffer(_, _, _));
pg_check_decl!(PrefetchBuffer(_, _, _));
pg_check_decl!(ReadRecentBuffer(_, _, _, _));
pg_check_decl!(ReadBuffer(_, _));
pg_check_decl!(ReadBufferExtended(_, _, _, _, _));
pg_check_decl!(ReadBufferWithoutRelcache(_, _, _, _, _, _));
pg_check_decl!(ExtendBufferedRel(_, _, _, _));
pg_check_decl!(ExtendBufferedRelBy(_, _, _, _, _, _, _));
pg_check_decl!(ExtendBufferedRelTo(_, _, _, _, _, _));
pg_check_decl!(StartReadBuffers(_, _, _, _, _));
pg_check_decl!(StartReadBuffer(_, _, _, _));
pg_check_decl!(WaitReadBuffers(_));
pg_check_decl!(GetPinLimit());
pg_check_decl!(GetAdditionalPinLimit());
pg_check_decl!(LimitAdditionalPins(_));
pg_check_decl!(BufferIsLockedByMe(_));
pg_check_decl!(BufferIsLockedByMeInMode(_, _));
pg_check_decl!(BufferIsDirty(_));
pg_check_decl!(MarkBufferDirty(_));
pg_check_decl!(ReleaseAndReadBuffer(_, _, _));
pg_check_decl!(TrackNewBufferPin(_));
pg_check_decl!(BgBufferSync(_));
pg_check_decl!(AtEOXact_Buffers(_));
pg_check_decl!(InitBufferManagerAccess());
#[cfg(USE_ASSERT_CHECKING)]
pg_check_decl!(AssertBufferLocksPermitCatalogRead());
pg_check_decl!(DebugPrintBufferRefcount(_));
pg_check_decl!(CheckPointBuffers(_));
pg_check_decl!(BufferGetBlockNumber(_));
pg_check_decl!(BufferGetTag(_, _, _, _));
pg_check_decl!(RelationGetNumberOfBlocksInFork(_, _));
pg_check_decl!(BufferIsPermanent(_));
pg_check_decl!(BufferGetLSNAtomic(_));
pg_check_decl!(DropRelationBuffers(_, _, _, _));
pg_check_decl!(DropRelationsAllBuffers(_, _));
pg_check_decl!(DropDatabaseBuffers(_));
pg_check_decl!(FlushRelationBuffers(_));
pg_check_decl!(FlushRelationsAllBuffers(_, _));
pg_check_decl!(CreateAndCopyRelationData(_, _, _));
pg_check_decl!(FlushDatabaseBuffers(_));
pg_check_decl!(FlushOneBuffer(_));
pg_check_decl!(ReleaseBuffer(_));
pg_check_decl!(UnlockReleaseBuffer(_));
pg_check_decl!(IncrBufferRefCount(_));
pg_check_decl!(MarkBufferDirtyHint(_, _));
pg_check_decl!(UnlockBuffers());
pg_check_decl!(UnlockBuffer(_));
pg_check_decl!(LockBufferInternal(_, _));
pg_check_decl!(ConditionalLockBuffer(_));
pg_check_decl!(CheckBufferIsPinnedOnce(_));
pg_check_decl!(LockBufferForCleanup(_));
pg_check_decl!(HoldingBufferPinThatDelaysRecovery());
pg_check_decl!(ConditionalLockBufferForCleanup(_));
pg_check_decl!(IsBufferCleanupOK(_));
pg_check_decl!(BufferBeginSetHintBits(_));
pg_check_decl!(BufferFinishSetHintBits(_, _, _));
pg_check_decl!(BufferSetHintBits16(_, _, _));
pg_check_decl!(StartSharedBufferIO(_, _, _, _));
pg_check_decl!(StartBufferIO(_, _, _, _));
pg_check_decl!(TerminateBufferIO(_, _, _, _, _));
pg_check_decl!(LockBufHdr(_));
pg_check_decl!(WaitBufHdrUnlocked(_));
pg_check_decl!(WritebackContextInit(_, _));
pg_check_decl!(ScheduleBufferTagForWriteback(_, _, _));
pg_check_decl!(IssuePendingWritebacks(_, _));
pg_check_decl!(EvictUnpinnedBuffer(_, _));
pg_check_decl!(EvictAllUnpinnedBuffers(_, _, _));
pg_check_decl!(EvictRelUnpinnedBuffers(_, _, _, _));
pg_check_decl!(MarkDirtyUnpinnedBuffer(_, _));
pg_check_decl!(MarkDirtyRelUnpinnedBuffers(_, _, _, _));
pg_check_decl!(MarkDirtyAllUnpinnedBuffers(_, _, _));

/* Note: these two macros only work on shared buffers, not local ones! */
/*
 * #define BufHdrGetBlock(bufHdr)	((Block) (BufferBlocks + ((Size) (bufHdr)->buf_id) * BLCKSZ))
 *
 * The product is computed in Size (BLCKSZ, an int, is converted).
 */
#[inline(always)]
unsafe fn BufHdrGetBlock(bufHdr: *const BufferDesc) -> Block {
    BufferBlocks.wrapping_add(((*bufHdr).buf_id as Size).wrapping_mul(BLCKSZ as Size)) as Block
}

/* #define BufferGetLSN(bufHdr)	(PageGetLSN(BufHdrGetBlock(bufHdr))) */
#[inline(always)]
unsafe fn BufferGetLSN(bufHdr: *const BufferDesc) -> XLogRecPtr {
    PageGetLSN(BufHdrGetBlock(bufHdr) as *const PageData)
}

/* Note: this macro only works on local buffers, not shared ones! */
/*
 * #define LocalBufHdrGetBlock(bufHdr) \
 *	LocalBufferBlockPointers[-((bufHdr)->buf_id + 2)]
 *
 * An lvalue, so a pointer to the element.  Nothing in bufmgr.c uses it.
 */
#[allow(dead_code)] /* unused in the C too */
#[inline(always)]
unsafe fn LocalBufHdrGetBlock(bufHdr: *const BufferDesc) -> *mut Block {
    LocalBufferBlockPointers.offset(((*bufHdr).buf_id + 2).wrapping_neg() as isize)
}

/* Bits in SyncOneBuffer's return value */
/* #define BUF_WRITTEN				0x01 */
const BUF_WRITTEN: c_int = 0x01;
/* #define BUF_REUSABLE			0x02 */
const BUF_REUSABLE: c_int = 0x02;

/* #define RELS_BSEARCH_THRESHOLD		20 */
const RELS_BSEARCH_THRESHOLD: c_int = 20;

/*
 * This is the size (in the number of blocks) above which we scan the
 * entire buffer pool to remove the buffers for all the pages of relation
 * being dropped. For the relations with size below this threshold, we find
 * the buffers by doing lookups in BufMapping table.
 */
/*
 * #define BUF_DROP_FULL_SCAN_THRESHOLD		(uint64) (NBuffers / 32)
 *
 * NBuffers is a variable, so a function; the division is in int.
 */
#[inline(always)]
unsafe fn BUF_DROP_FULL_SCAN_THRESHOLD() -> uint64 {
    (NBuffers / 32) as uint64
}

/*
 * This is separated out from PrivateRefCountEntry to allow for copying all
 * the data members via struct assignment.
 */
#[repr(C)]
#[derive(Copy, Clone)]
struct PrivateRefCountData {
    /*
     * How many times has the buffer been pinned by this backend.
     */
    refcount: int32,

    /*
     * Is the buffer locked by this backend? BUFFER_LOCK_UNLOCK indicates that
     * the buffer is not locked.
     */
    lockmode: BufferLockMode,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct PrivateRefCountEntry {
    /*
     * Note that this needs to be same as the entry's corresponding
     * PrivateRefCountArrayKeys[i], if the entry is stored in the array. We
     * store it in both places as this is used for the hashtable key and
     * because it is more convenient (passing around a PrivateRefCountEntry
     * suffices to identify the buffer) and faster (checking the keys array is
     * faster when checking many entries, checking the entry is faster if just
     * checking a single entry).
     */
    buffer: Buffer,

    status: c_char,

    data: PrivateRefCountData,
}

/* sizeof and offsetof as the C compiler gives them (64-bit targets) */
const _: () = {
    assert!(size_of::<PrivateRefCountData>() == 8);
    assert!(align_of::<PrivateRefCountData>() == 4);
    assert!(core::mem::offset_of!(PrivateRefCountData, refcount) == 0);
    assert!(core::mem::offset_of!(PrivateRefCountData, lockmode) == 4);
    assert!(size_of::<PrivateRefCountEntry>() == 16);
    assert!(align_of::<PrivateRefCountEntry>() == 4);
    assert!(core::mem::offset_of!(PrivateRefCountEntry, buffer) == 0);
    assert!(core::mem::offset_of!(PrivateRefCountEntry, status) == 4);
    assert!(core::mem::offset_of!(PrivateRefCountEntry, data) == 8);
};

/*
 * #define SH_PREFIX refcount
 * #define SH_ELEMENT_TYPE PrivateRefCountEntry
 * #define SH_KEY_TYPE Buffer
 * #define SH_KEY buffer
 * #define SH_HASH_KEY(tb, key) murmurhash32((uint32) (key))
 * #define SH_EQUAL(tb, a, b) ((a) == (b))
 * #define SH_SCOPE static inline
 * #define SH_DECLARE
 * #define SH_DEFINE
 * #include "lib/simplehash.h"
 *
 * The template's Rust form is in pg_sys (include/lib/simplehash.rs).  The
 * status member is the char `status`.
 */
struct refcount;

impl SimpleHash for refcount {
    type SH_ELEMENT_TYPE = PrivateRefCountEntry;
    type SH_KEY_TYPE = Buffer;

    const SH_STORE_HASH: bool = false;

    const SH_COMPUTE_SIZE_NAME: &'static CStr = c"refcount_compute_size";
    const SH_INSERT_HASH_INTERNAL_NAME: &'static CStr = c"refcount_insert_hash_internal";

    unsafe fn SH_KEY(a: *mut PrivateRefCountEntry) -> *mut Buffer {
        &raw mut (*a).buffer
    }

    unsafe fn SH_STATUS_MEMBER(a: *mut PrivateRefCountEntry) -> *mut c_char {
        &raw mut (*a).status
    }

    unsafe fn SH_HASH_KEY(_tb: *mut refcount_hash, key: Buffer) -> uint32 {
        murmurhash32(key as uint32)
    }

    unsafe fn SH_EQUAL(_tb: *mut refcount_hash, a: Buffer, b: Buffer) -> bool {
        a == b
    }

    /* SH_GET_HASH is not defined: SH_STORE_HASH is not */
    unsafe fn SH_GET_HASH(_tb: *mut refcount_hash, _a: *mut PrivateRefCountEntry) -> *mut uint32 {
        pg_unreachable()
    }
}

/* The template's table type for this instantiation: struct refcount_hash */
type refcount_hash = SH_TYPE<refcount>;

/* The functions of the template that this file calls, by their C names. */
#[inline(always)]
unsafe fn refcount_create(
    ctx: MemoryContext,
    nelements: uint32,
    private_data: *mut c_void,
) -> *mut refcount_hash {
    SH_CREATE::<refcount>(ctx, nelements, private_data)
}

#[inline(always)]
unsafe fn refcount_insert(
    tb: *mut refcount_hash,
    key: Buffer,
    found: *mut bool,
) -> *mut PrivateRefCountEntry {
    SH_INSERT::<refcount>(tb, key, found)
}

#[inline(always)]
unsafe fn refcount_lookup(tb: *mut refcount_hash, key: Buffer) -> *mut PrivateRefCountEntry {
    SH_LOOKUP::<refcount>(tb, key)
}

#[inline(always)]
unsafe fn refcount_delete_item(tb: *mut refcount_hash, entry: *mut PrivateRefCountEntry) {
    SH_DELETE_ITEM::<refcount>(tb, entry)
}

#[inline(always)]
unsafe fn refcount_start_iterate(tb: *mut refcount_hash, iter: *mut SH_ITERATOR) {
    SH_START_ITERATE::<refcount>(tb, iter)
}

#[inline(always)]
unsafe fn refcount_iterate(
    tb: *mut refcount_hash,
    iter: *mut SH_ITERATOR,
) -> *mut PrivateRefCountEntry {
    SH_ITERATE::<refcount>(tb, iter)
}

/* 64 bytes, about the size of a cache line on common systems */
/* #define REFCOUNT_ARRAY_ENTRIES 8 */
const REFCOUNT_ARRAY_ENTRIES: c_int = 8;

/*
 * Status of buffers to checkpoint for a particular tablespace, used
 * internally in BufferSync.
 */
#[repr(C)]
#[derive(Copy, Clone)]
struct CkptTsStatus {
    /* oid of the tablespace */
    tsId: Oid,

    /*
     * Checkpoint progress for this tablespace. To make progress comparable
     * between tablespaces the progress is, for each tablespace, measured as a
     * number between 0 and the total number of to-be-checkpointed pages. Each
     * page checkpointed in this tablespace increments this space's progress
     * by progress_slice.
     */
    progress: float8,
    progress_slice: float8,

    /* number of to-be checkpointed pages in this tablespace */
    num_to_scan: c_int,
    /* already processed pages in this tablespace */
    num_scanned: c_int,

    /* current offset in CkptBufferIds for this tablespace */
    index: c_int,
}

/* sizeof and offsetof as the C compiler gives them (64-bit targets) */
const _: () = {
    assert!(size_of::<CkptTsStatus>() == 40);
    assert!(align_of::<CkptTsStatus>() == 8);
    assert!(core::mem::offset_of!(CkptTsStatus, tsId) == 0);
    assert!(core::mem::offset_of!(CkptTsStatus, progress) == 8);
    assert!(core::mem::offset_of!(CkptTsStatus, progress_slice) == 16);
    assert!(core::mem::offset_of!(CkptTsStatus, num_to_scan) == 24);
    assert!(core::mem::offset_of!(CkptTsStatus, num_scanned) == 28);
    assert!(core::mem::offset_of!(CkptTsStatus, index) == 32);
};

/*
 * Type for array used to sort SMgrRelations
 *
 * FlushRelationsAllBuffers shares the same comparator function with
 * DropRelationsAllBuffers. Pointer to this struct and RelFileLocator must be
 * compatible.
 */
#[repr(C)]
#[derive(Copy, Clone)]
struct SMgrSortArray {
    rlocator: RelFileLocator, /* This must be the first member */
    srel: SMgrRelation,
}

/* sizeof and offsetof as the C compiler gives them (64-bit targets) */
const _: () = {
    assert!(size_of::<SMgrSortArray>() == 24);
    assert!(align_of::<SMgrSortArray>() == 8);
    assert!(core::mem::offset_of!(SMgrSortArray, rlocator) == 0);
    assert!(core::mem::offset_of!(SMgrSortArray, srel) == 16);
};

/* GUC variables */
#[unsafe(no_mangle)]
pub static mut zero_damaged_pages: bool = false;
#[unsafe(no_mangle)]
pub static mut bgwriter_lru_maxpages: c_int = 100;
#[unsafe(no_mangle)]
pub static mut bgwriter_lru_multiplier: c_double = 2.0;
#[unsafe(no_mangle)]
pub static mut track_io_timing: bool = false;

/*
 * How many buffers PrefetchBuffer callers should try to stay ahead of their
 * ReadBuffer calls by.  Zero means "never prefetch".  This value is only used
 * for buffers not belonging to tablespaces that have their
 * effective_io_concurrency parameter set.
 */
#[unsafe(no_mangle)]
pub static mut effective_io_concurrency: c_int = DEFAULT_EFFECTIVE_IO_CONCURRENCY;

/*
 * Like effective_io_concurrency, but used by maintenance code paths that might
 * benefit from a higher setting because they work on behalf of many sessions.
 * Overridden by the tablespace setting of the same name.
 */
#[unsafe(no_mangle)]
pub static mut maintenance_io_concurrency: c_int = DEFAULT_MAINTENANCE_IO_CONCURRENCY;

/*
 * Limit on how many blocks should be handled in single I/O operations.
 * StartReadBuffers() callers should respect it, as should other operations
 * that call smgr APIs directly.  It is computed as the minimum of underlying
 * GUCs io_combine_limit_guc and io_max_combine_limit.
 */
#[unsafe(no_mangle)]
pub static mut io_combine_limit: c_int = DEFAULT_IO_COMBINE_LIMIT;
#[unsafe(no_mangle)]
pub static mut io_combine_limit_guc: c_int = DEFAULT_IO_COMBINE_LIMIT;
#[unsafe(no_mangle)]
pub static mut io_max_combine_limit: c_int = DEFAULT_IO_COMBINE_LIMIT;

/*
 * GUC variables about triggering kernel writeback for buffers written; OS
 * dependent defaults are set via the GUC mechanism.
 */
#[unsafe(no_mangle)]
pub static mut checkpoint_flush_after: c_int = DEFAULT_CHECKPOINT_FLUSH_AFTER;
#[unsafe(no_mangle)]
pub static mut bgwriter_flush_after: c_int = DEFAULT_BGWRITER_FLUSH_AFTER;
#[unsafe(no_mangle)]
pub static mut backend_flush_after: c_int = DEFAULT_BACKEND_FLUSH_AFTER;

/* Each exported variable has the type its header declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::zero_damaged_pages,
            &raw mut zero_damaged_pages,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::bgwriter_lru_maxpages,
            &raw mut bgwriter_lru_maxpages,
        ];
        let _: [*mut c_double; 2] = [
            &raw mut pg_sys::bgwriter_lru_multiplier,
            &raw mut bgwriter_lru_multiplier,
        ];
        let _: [*mut bool; 2] = [&raw mut pg_sys::track_io_timing, &raw mut track_io_timing];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::effective_io_concurrency,
            &raw mut effective_io_concurrency,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::maintenance_io_concurrency,
            &raw mut maintenance_io_concurrency,
        ];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::io_combine_limit, &raw mut io_combine_limit];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::io_combine_limit_guc,
            &raw mut io_combine_limit_guc,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::io_max_combine_limit,
            &raw mut io_max_combine_limit,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::checkpoint_flush_after,
            &raw mut checkpoint_flush_after,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::bgwriter_flush_after,
            &raw mut bgwriter_flush_after,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::backend_flush_after,
            &raw mut backend_flush_after,
        ];
        let _: [*const ResourceOwnerDesc; 2] = [
            &raw const pg_sys::buffer_io_resowner_desc,
            &raw const buffer_io_resowner_desc,
        ];
        let _: [*const ResourceOwnerDesc; 2] = [
            &raw const pg_sys::buffer_resowner_desc,
            &raw const buffer_resowner_desc,
        ];
        let _: [*const PgAioHandleCallbacks; 2] = [
            &raw const pg_sys::aio_shared_buffer_readv_cb,
            &raw const aio_shared_buffer_readv_cb,
        ];
        let _: [*const PgAioHandleCallbacks; 2] = [
            &raw const pg_sys::aio_local_buffer_readv_cb,
            &raw const aio_local_buffer_readv_cb,
        ];
    }
};

/* local state for LockBufferForCleanup */
static mut PinCountWaitBuf: *mut BufferDesc = null_mut();

/*
 * Backend-Private refcount management:
 *
 * Each buffer also has a private refcount that keeps track of the number of
 * times the buffer is pinned in the current process.  This is so that the
 * shared refcount needs to be modified only once if a buffer is pinned more
 * than once by an individual backend.  It's also used to check that no
 * buffers are still pinned at the end of transactions and when exiting. We
 * also use this mechanism to track whether this backend has a buffer locked,
 * and, if so, in what mode.
 *
 *
 * To avoid - as we used to - requiring an array with NBuffers entries to keep
 * track of local buffers, we use a small sequentially searched array
 * (PrivateRefCountArrayKeys, with the corresponding data stored in
 * PrivateRefCountArray) and an overflow hash table (PrivateRefCountHash) to
 * keep track of backend local pins.
 *
 * Until no more than REFCOUNT_ARRAY_ENTRIES buffers are pinned at once, all
 * refcounts are kept track of in the array; after that, new array entries
 * displace old ones into the hash table. That way a frequently used entry
 * can't get "stuck" in the hashtable while infrequent ones clog the array.
 *
 * Note that in most scenarios the number of pinned buffers will not exceed
 * REFCOUNT_ARRAY_ENTRIES.
 *
 *
 * To enter a buffer into the refcount tracking mechanism first reserve a free
 * entry using ReservePrivateRefCountEntry() and then later, if necessary,
 * fill it with NewPrivateRefCountEntry(). That split lets us avoid doing
 * memory allocations in NewPrivateRefCountEntry() which can be important
 * because in some scenarios it's called with a spinlock held...
 */
static mut PrivateRefCountArrayKeys: [Buffer; REFCOUNT_ARRAY_ENTRIES as usize] =
    [0; REFCOUNT_ARRAY_ENTRIES as usize];
static mut PrivateRefCountArray: [PrivateRefCountEntry; REFCOUNT_ARRAY_ENTRIES as usize] =
    [PrivateRefCountEntry {
        buffer: 0,
        status: 0,
        data: PrivateRefCountData {
            refcount: 0,
            lockmode: 0, /* zero, as for any static of the C */
        },
    }; REFCOUNT_ARRAY_ENTRIES as usize];
static mut PrivateRefCountHash: *mut refcount_hash = null_mut();
static mut PrivateRefCountOverflowed: int32 = 0;
static mut PrivateRefCountClock: uint32 = 0;
static mut ReservedRefCountSlot: c_int = -1;
static mut PrivateRefCountEntryLast: c_int = -1;

static mut MaxProportionalPins: uint32 = 0; /* no initializer in the C */

static mut BackendWritebackContext: WritebackContext = unsafe { zeroed() }; /* no initializer in the C */

/* &PrivateRefCountArrayKeys[i] */
#[inline(always)]
unsafe fn PrivateRefCountArrayKeysAt(i: c_int) -> *mut Buffer {
    (&raw mut PrivateRefCountArrayKeys)
        .cast::<Buffer>()
        .offset(i as isize)
}

/* &PrivateRefCountArray[i] */
#[inline(always)]
unsafe fn PrivateRefCountArrayAt(i: c_int) -> *mut PrivateRefCountEntry {
    (&raw mut PrivateRefCountArray)
        .cast::<PrivateRefCountEntry>()
        .offset(i as isize)
}

/*
 * static void ReservePrivateRefCountEntry(void);
 * static PrivateRefCountEntry *NewPrivateRefCountEntry(Buffer buffer);
 * static PrivateRefCountEntry *GetPrivateRefCountEntry(Buffer buffer, bool do_move);
 * static inline int32 GetPrivateRefCount(Buffer buffer);
 * static void ForgetPrivateRefCountEntry(PrivateRefCountEntry *ref);
 */

/* ResourceOwner callbacks to hold in-progress I/Os and buffer pins */
/*
 * static void ResOwnerReleaseBufferIO(Datum res);
 * static char *ResOwnerPrintBufferIO(Datum res);
 * static void ResOwnerReleaseBuffer(Datum res);
 * static char *ResOwnerPrintBuffer(Datum res);
 */

#[unsafe(no_mangle)]
pub static buffer_io_resowner_desc: ResourceOwnerDesc = ResourceOwnerDesc {
    name: c"buffer io".as_ptr(),
    release_phase: RESOURCE_RELEASE_BEFORE_LOCKS,
    release_priority: RELEASE_PRIO_BUFFER_IOS as ResourceReleasePriority,
    ReleaseResource: Some(ResOwnerReleaseBufferIO),
    DebugPrint: Some(ResOwnerPrintBufferIO),
};

#[unsafe(no_mangle)]
pub static buffer_resowner_desc: ResourceOwnerDesc = ResourceOwnerDesc {
    name: c"buffer".as_ptr(),
    release_phase: RESOURCE_RELEASE_BEFORE_LOCKS,
    release_priority: RELEASE_PRIO_BUFFER_PINS as ResourceReleasePriority,
    ReleaseResource: Some(ResOwnerReleaseBuffer),
    DebugPrint: Some(ResOwnerPrintBuffer),
};

/*
 * Ensure that the PrivateRefCountArray has sufficient space to store one more
 * entry. This has to be called before using NewPrivateRefCountEntry() to fill
 * a new entry - but it's perfectly fine to not use a reserved entry.
 */
/*
 * PERF: the test for a slot already reserved is inlined into the callers;
 * the search for one is ReservePrivateRefCountEntrySlow(), out of line.
 * 19.0 has one static function, which its compiler may or may not inline.
 */
#[inline(always)]
unsafe fn ReservePrivateRefCountEntry() {
    /* Already reserved (or freed), nothing to do */
    if likely(ReservedRefCountSlot != -1) {
        return;
    }
    ReservePrivateRefCountEntrySlow();
}

#[inline(never)]
unsafe fn ReservePrivateRefCountEntrySlow() {
    /*
     * First search for a free entry the array, that'll be sufficient in the
     * majority of cases.
     */
    {
        let mut i: c_int;

        i = 0;
        while i < REFCOUNT_ARRAY_ENTRIES {
            if *PrivateRefCountArrayKeysAt(i) == InvalidBuffer {
                ReservedRefCountSlot = i;

                /*
                 * We could return immediately, but iterating till the end of
                 * the array allows compiler-autovectorization.
                 */
            }
            i += 1;
        }

        if ReservedRefCountSlot != -1 {
            return;
        }
    }

    /*
     * No luck. All array entries are full. Move one array entry into the hash
     * table.
     */
    {
        /*
         * Move entry from the current clock position in the array into the
         * hashtable. Use that slot.
         */
        let victim_slot: c_int;
        let victim_entry: *mut PrivateRefCountEntry;
        let hashent: *mut PrivateRefCountEntry;
        let mut found: bool = false; /* uninitialized in the C */

        /* select victim slot */
        /* PrivateRefCountClock++ % REFCOUNT_ARRAY_ENTRIES, in uint32 */
        victim_slot = (PrivateRefCountClock % REFCOUNT_ARRAY_ENTRIES as uint32) as c_int;
        PrivateRefCountClock = PrivateRefCountClock.wrapping_add(1);
        victim_entry = PrivateRefCountArrayAt(victim_slot);
        ReservedRefCountSlot = victim_slot;

        /* Better be used, otherwise we shouldn't get here. */
        Assert!(*PrivateRefCountArrayKeysAt(victim_slot) != InvalidBuffer);
        Assert!((*PrivateRefCountArrayAt(victim_slot)).buffer != InvalidBuffer);
        Assert!(
            *PrivateRefCountArrayKeysAt(victim_slot)
                == (*PrivateRefCountArrayAt(victim_slot)).buffer
        );

        /* enter victim array entry into hashtable */
        hashent = refcount_insert(
            PrivateRefCountHash,
            *PrivateRefCountArrayKeysAt(victim_slot),
            &raw mut found,
        );
        Assert!(!found);
        /* move data from the entry in the array to the hash entry */
        (*hashent).data = (*victim_entry).data;

        /* clear the now free array slot */
        *PrivateRefCountArrayKeysAt(victim_slot) = InvalidBuffer;
        (*victim_entry).buffer = InvalidBuffer;

        /* clear the whole data member, just for future proofing */
        memset(
            (&raw mut (*victim_entry).data).cast::<c_void>(),
            0,
            size_of::<PrivateRefCountData>(),
        );
        (*victim_entry).data.refcount = 0;
        (*victim_entry).data.lockmode = BUFFER_LOCK_UNLOCK;

        PrivateRefCountOverflowed += 1;
    }
}

/*
 * Fill a previously reserved refcount entry.
 */
unsafe fn NewPrivateRefCountEntry(buffer: Buffer) -> *mut PrivateRefCountEntry {
    let res: *mut PrivateRefCountEntry;

    /* only allowed to be called when a reservation has been made */
    Assert!(ReservedRefCountSlot != -1);

    /* use up the reserved entry */
    res = PrivateRefCountArrayAt(ReservedRefCountSlot);

    /* and fill it */
    *PrivateRefCountArrayKeysAt(ReservedRefCountSlot) = buffer;
    (*res).buffer = buffer;
    (*res).data.refcount = 0;
    (*res).data.lockmode = BUFFER_LOCK_UNLOCK;

    /* update cache for the next lookup */
    PrivateRefCountEntryLast = ReservedRefCountSlot;

    ReservedRefCountSlot = -1;

    return res;
}

/*
 * The index of the last element of PrivateRefCountArrayKeys equal to buffer,
 * or -1: 19.0's loop over the array, which keeps the last match.
 *
 * PERF: on arm64 and x86-64, all eight keys are compared at once with
 * vector instructions, and the last match is taken from the mask of the
 * comparisons; elsewhere it is 19.0's loop.  The same index either way.
 */
#[inline(always)]
unsafe fn PrivateRefCountArrayFind(buffer: Buffer) -> c_int {
    const _: () = assert!(REFCOUNT_ARRAY_ENTRIES == 8);
    let keys: *const Buffer = PrivateRefCountArrayKeysAt(0);

    #[cfg(target_arch = "aarch64")]
    {
        use core::arch::aarch64::*;

        let k = vdupq_n_s32(buffer);
        let lo = vceqq_s32(vld1q_s32(keys), k);
        let hi = vceqq_s32(vld1q_s32(keys.add(4)), k);
        /* one byte per key, 0xff where equal, key 0 in the lowest byte */
        let m8 = vmovn_u16(vcombine_u16(vmovn_u32(lo), vmovn_u32(hi)));
        let mask: u64 = vget_lane_u64::<0>(vreinterpret_u64_u8(m8));

        if mask == 0 {
            -1
        } else {
            ((63 - mask.leading_zeros()) / 8) as c_int
        }
    }
    #[cfg(target_arch = "x86_64")]
    {
        use core::arch::x86_64::*;

        let k = _mm_set1_epi32(buffer);
        let lo = _mm_cmpeq_epi32(_mm_loadu_si128(keys.cast::<__m128i>()), k);
        let hi = _mm_cmpeq_epi32(_mm_loadu_si128(keys.add(4).cast::<__m128i>()), k);
        /* two bits per key, set where equal, key 0 in the lowest bits */
        let mask: u32 = _mm_movemask_epi8(_mm_packs_epi32(lo, hi)) as u32;

        if mask == 0 {
            -1
        } else {
            ((31 - mask.leading_zeros()) / 2) as c_int
        }
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    {
        let mut match_: c_int = -1;
        let mut i: c_int = 0;

        while i < REFCOUNT_ARRAY_ENTRIES {
            if *keys.offset(i as isize) == buffer {
                match_ = i;
                /* see ReservePrivateRefCountEntry() for why we don't return */
            }
            i += 1;
        }
        match_
    }
}

/*
 * Slow-path for GetPrivateRefCountEntry(). This is big enough to not be worth
 * inlining. This particularly seems to be true if the compiler is capable of
 * auto-vectorizing the code, as that imposes additional stack-alignment
 * requirements etc.
 */
#[inline(never)]
unsafe fn GetPrivateRefCountEntrySlow(buffer: Buffer, do_move: bool) -> *mut PrivateRefCountEntry {
    let res: *mut PrivateRefCountEntry;
    let match_: c_int;

    /*
     * First search for references in the array, that'll be sufficient in the
     * majority of cases.
     */
    match_ = PrivateRefCountArrayFind(buffer);

    if likely(match_ != -1) {
        /* update cache for the next lookup */
        PrivateRefCountEntryLast = match_;

        return PrivateRefCountArrayAt(match_);
    }

    /*
     * By here we know that the buffer, if already pinned, isn't residing in
     * the array.
     *
     * Only look up the buffer in the hashtable if we've previously overflowed
     * into it.
     */
    if PrivateRefCountOverflowed == 0 {
        return null_mut();
    }

    res = refcount_lookup(PrivateRefCountHash, buffer);

    if res.is_null() {
        return null_mut();
    } else if !do_move {
        /* caller doesn't want us to move the hash entry into the array */
        return res;
    } else {
        /* move buffer from hashtable into the free array slot */
        let free: *mut PrivateRefCountEntry;
        let data: PrivateRefCountData;

        /* Save data and delete from hashtable while res is still valid */
        data = (*res).data;
        refcount_delete_item(PrivateRefCountHash, res);
        Assert!(PrivateRefCountOverflowed > 0);
        PrivateRefCountOverflowed -= 1;

        /* Ensure there's a free array slot */
        ReservePrivateRefCountEntry();

        /* Use up the reserved slot */
        Assert!(ReservedRefCountSlot != -1);
        free = PrivateRefCountArrayAt(ReservedRefCountSlot);
        Assert!(*PrivateRefCountArrayKeysAt(ReservedRefCountSlot) == (*free).buffer);
        Assert!((*free).buffer == InvalidBuffer);

        /* and fill it */
        (*free).buffer = buffer;
        (*free).data = data;
        *PrivateRefCountArrayKeysAt(ReservedRefCountSlot) = buffer;
        /* update cache for the next lookup */
        PrivateRefCountEntryLast = ReservedRefCountSlot;

        ReservedRefCountSlot = -1;

        return free;
    }
}

/*
 * Return the PrivateRefCount entry for the passed buffer.
 *
 * Returns NULL if a buffer doesn't have a refcount entry. Otherwise, if
 * do_move is true, and the entry resides in the hashtable the entry is
 * optimized for frequent access by moving it to the array.
 */
#[inline]
unsafe fn GetPrivateRefCountEntry(buffer: Buffer, do_move: bool) -> *mut PrivateRefCountEntry {
    Assert!(BufferIsValid(buffer));
    Assert!(!BufferIsLocal(buffer));

    /*
     * It's very common to look up the same buffer repeatedly. To make that
     * fast, we have a one-entry cache.
     *
     * In contrast to the loop in GetPrivateRefCountEntrySlow(), here it
     * faster to check PrivateRefCountArray[].buffer, as in the case of a hit
     * fewer addresses are computed and fewer cachelines are accessed. Whereas
     * in GetPrivateRefCountEntrySlow()'s case, checking
     * PrivateRefCountArrayKeys saves a lot of memory accesses.
     */
    if likely(PrivateRefCountEntryLast != -1)
        && likely((*PrivateRefCountArrayAt(PrivateRefCountEntryLast)).buffer == buffer)
    {
        return PrivateRefCountArrayAt(PrivateRefCountEntryLast);
    }

    /*
     * The code for the cached lookup is small enough to be worth inlining
     * into the caller. In the miss case however, that empirically doesn't
     * seem worth it.
     */
    return GetPrivateRefCountEntrySlow(buffer, do_move);
}

/*
 * Returns how many times the passed buffer is pinned by this backend.
 *
 * Only works for shared memory buffers!
 */
#[inline]
unsafe fn GetPrivateRefCount(buffer: Buffer) -> int32 {
    let ref_: *mut PrivateRefCountEntry;

    Assert!(BufferIsValid(buffer));
    Assert!(!BufferIsLocal(buffer));

    /*
     * Not moving the entry - that's ok for the current users, but we might
     * want to change this one day.
     */
    ref_ = GetPrivateRefCountEntry(buffer, false);

    if ref_.is_null() {
        return 0;
    }
    return (*ref_).data.refcount;
}

/*
 * Release resources used to track the reference count of a buffer which we no
 * longer have pinned and don't want to pin again immediately.
 */
unsafe fn ForgetPrivateRefCountEntry(ref_: *mut PrivateRefCountEntry) {
    Assert!((*ref_).data.refcount == 0);
    Assert!((*ref_).data.lockmode == BUFFER_LOCK_UNLOCK);

    if ref_ >= PrivateRefCountArrayAt(0) && ref_ < PrivateRefCountArrayAt(REFCOUNT_ARRAY_ENTRIES) {
        (*ref_).buffer = InvalidBuffer;
        /* ref - PrivateRefCountArray, a ptrdiff_t in [0, REFCOUNT_ARRAY_ENTRIES) */
        *PrivateRefCountArrayKeysAt(ref_.offset_from(PrivateRefCountArrayAt(0)) as c_int) =
            InvalidBuffer;

        /*
         * Mark the just used entry as reserved - in many scenarios that
         * allows us to avoid ever having to search the array/hash for free
         * entries.
         */
        ReservedRefCountSlot = ref_.offset_from(PrivateRefCountArrayAt(0)) as c_int;
    } else {
        refcount_delete_item(PrivateRefCountHash, ref_);
        Assert!(PrivateRefCountOverflowed > 0);
        PrivateRefCountOverflowed -= 1;
    }
}

/*
 * PERF: a hint to the CPU to load the first 256 bytes of a page into the
 * first-level cache (two cache lines on Apple's arm64, four of 64 bytes
 * elsewhere).  Not in 19.0.  It reads nothing the program sees, cannot fault
 * and changes no memory; where the target has no prefetch instruction it
 * does nothing.
 */
#[inline(always)]
unsafe fn prefetch_page_start(page: *const c_char) {
    #[cfg(all(target_arch = "aarch64", target_vendor = "apple"))]
    core::arch::asm!(
        "prfm pldl1keep, [{0}]",
        "prfm pldl1keep, [{0}, #128]",
        in(reg) page,
        options(nostack, preserves_flags, readonly)
    );
    #[cfg(all(target_arch = "aarch64", not(target_vendor = "apple")))]
    core::arch::asm!(
        "prfm pldl1keep, [{0}]",
        "prfm pldl1keep, [{0}, #64]",
        "prfm pldl1keep, [{0}, #128]",
        "prfm pldl1keep, [{0}, #192]",
        in(reg) page,
        options(nostack, preserves_flags, readonly)
    );
    #[cfg(target_arch = "x86_64")]
    {
        use core::arch::x86_64::{_MM_HINT_T0, _mm_prefetch};

        _mm_prefetch::<{ _MM_HINT_T0 }>(page.cast::<i8>());
        _mm_prefetch::<{ _MM_HINT_T0 }>(page.wrapping_add(64).cast::<i8>());
        _mm_prefetch::<{ _MM_HINT_T0 }>(page.wrapping_add(128).cast::<i8>());
        _mm_prefetch::<{ _MM_HINT_T0 }>(page.wrapping_add(192).cast::<i8>());
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    let _ = page;
}

/*
 * BufferIsPinned
 *		True iff the buffer is pinned (also checks for valid buffer number).
 *
 *		NOTE: what we check here is that *this* backend holds a pin on
 *		the buffer.  We do not care whether some other backend does.
 */
/*
 * #define BufferIsPinned(bufnum) \
 * ( \
 * 	!BufferIsValid(bufnum) ? \
 * 		false \
 * 	: \
 * 		BufferIsLocal(bufnum) ? \
 * 			(LocalRefCount[-(bufnum) - 1] > 0) \
 * 		: \
 * 	(GetPrivateRefCount(bufnum) > 0) \
 * )
 *
 * Every caller passes a Buffer.  -(bufnum) - 1 is computed in int; bufnum is
 * negative there.
 */
#[inline(always)]
unsafe fn BufferIsPinned(bufnum: Buffer) -> bool {
    if !BufferIsValid(bufnum) {
        false
    } else if BufferIsLocal(bufnum) {
        *LocalRefCount.offset(bufnum.wrapping_neg().wrapping_sub(1) as isize) > 0
    } else {
        GetPrivateRefCount(bufnum) > 0
    }
}

/*
 * static Buffer ReadBuffer_common(Relation rel,
 * 								SMgrRelation smgr, char smgr_persistence,
 * 								ForkNumber forkNum, BlockNumber blockNum,
 * 								ReadBufferMode mode, BufferAccessStrategy strategy);
 * static BlockNumber ExtendBufferedRelCommon(BufferManagerRelation bmr,
 * 										   ForkNumber fork,
 * 										   BufferAccessStrategy strategy,
 * 										   uint32 flags,
 * 										   uint32 extend_by,
 * 										   BlockNumber extend_upto,
 * 										   Buffer *buffers,
 * 										   uint32 *extended_by);
 * static BlockNumber ExtendBufferedRelShared(BufferManagerRelation bmr,
 * 										   ForkNumber fork,
 * 										   BufferAccessStrategy strategy,
 * 										   uint32 flags,
 * 										   uint32 extend_by,
 * 										   BlockNumber extend_upto,
 * 										   Buffer *buffers,
 * 										   uint32 *extended_by);
 * static bool PinBuffer(BufferDesc *buf, BufferAccessStrategy strategy,
 * 					  bool skip_if_not_valid);
 * static void PinBuffer_Locked(BufferDesc *buf);
 * static void UnpinBuffer(BufferDesc *buf);
 * static void UnpinBufferNoOwner(BufferDesc *buf);
 * static void BufferSync(int flags);
 * static int	SyncOneBuffer(int buf_id, bool skip_recently_used,
 * 						  WritebackContext *wb_context);
 * static void WaitIO(BufferDesc *buf);
 * static void AbortBufferIO(Buffer buffer);
 * static void shared_buffer_write_error_callback(void *arg);
 * static void local_buffer_write_error_callback(void *arg);
 * static inline BufferDesc *BufferAlloc(SMgrRelation smgr,
 * 									  char relpersistence,
 * 									  ForkNumber forkNum,
 * 									  BlockNumber blockNum,
 * 									  BufferAccessStrategy strategy,
 * 									  bool *foundPtr, IOContext io_context);
 * static bool AsyncReadBuffers(ReadBuffersOperation *operation, int *nblocks_progress);
 * static void CheckReadBuffersOperation(ReadBuffersOperation *operation, bool is_complete);
 *
 * static pg_always_inline void TrackBufferHit(IOObject io_object,
 * 											IOContext io_context,
 * 											Relation rel, char persistence, SMgrRelation smgr,
 * 											ForkNumber forknum, BlockNumber blocknum);
 * static Buffer GetVictimBuffer(BufferAccessStrategy strategy, IOContext io_context);
 * static void FlushUnlockedBuffer(BufferDesc *buf, SMgrRelation reln,
 * 								IOObject io_object, IOContext io_context);
 * static void FlushBuffer(BufferDesc *buf, SMgrRelation reln,
 * 						IOObject io_object, IOContext io_context);
 * static void FindAndDropRelationBuffers(RelFileLocator rlocator,
 * 									   ForkNumber forkNum,
 * 									   BlockNumber nForkBlock,
 * 									   BlockNumber firstDelBlock);
 * static void RelationCopyStorageUsingBuffer(RelFileLocator srclocator,
 * 										   RelFileLocator dstlocator,
 * 										   ForkNumber forkNum, bool permanent);
 * static void AtProcExit_Buffers(int code, Datum arg);
 * static void CheckForBufferLeaks(void);
 * #ifdef USE_ASSERT_CHECKING
 * static void AssertNotCatalogBufferLock(Buffer buffer, BufferLockMode mode);
 * #endif
 * static int	rlocator_comparator(const void *p1, const void *p2);
 * static inline int buffertag_comparator(const BufferTag *ba, const BufferTag *bb);
 * static inline int ckpt_buforder_comparator(const CkptSortItem *a, const CkptSortItem *b);
 * static int	ts_ckpt_progress_comparator(Datum a, Datum b, void *arg);
 *
 * static void BufferLockAcquire(Buffer buffer, BufferDesc *buf_hdr, BufferLockMode mode);
 * static void BufferLockUnlock(Buffer buffer, BufferDesc *buf_hdr);
 * static bool BufferLockConditional(Buffer buffer, BufferDesc *buf_hdr, BufferLockMode mode);
 * static bool BufferLockHeldByMeInMode(BufferDesc *buf_hdr, BufferLockMode mode);
 * static bool BufferLockHeldByMe(BufferDesc *buf_hdr);
 * static inline void BufferLockDisown(Buffer buffer, BufferDesc *buf_hdr);
 * static inline int BufferLockDisownInternal(Buffer buffer, BufferDesc *buf_hdr);
 * static inline bool BufferLockAttempt(BufferDesc *buf_hdr, BufferLockMode mode);
 * static void BufferLockQueueSelf(BufferDesc *buf_hdr, BufferLockMode mode);
 * static void BufferLockDequeueSelf(BufferDesc *buf_hdr);
 * static void BufferLockWakeup(BufferDesc *buf_hdr, bool wake_exclusive);
 * static void BufferLockProcessRelease(BufferDesc *buf_hdr, BufferLockMode mode, uint64 lockstate);
 * static inline uint64 BufferLockReleaseSub(BufferLockMode mode);
 */

/*
 * Implementation of PrefetchBuffer() for shared buffers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PrefetchSharedBuffer(
    smgr_reln: SMgrRelation,
    forkNum: ForkNumber,
    blockNum: BlockNumber,
) -> PrefetchBufferResult {
    let mut result: PrefetchBufferResult = PrefetchBufferResult {
        recent_buffer: InvalidBuffer,
        initiated_io: false,
    };
    let mut newTag: MaybeUninit<BufferTag> = MaybeUninit::uninit(); /* identity of requested block */
    let newHash: uint32; /* hash value for newTag */
    let newPartitionLock: *mut LWLock; /* buffer partition lock for it */
    let buf_id: c_int;

    Assert!(BlockNumberIsValid(blockNum));

    /* create a tag so we can lookup the buffer */
    InitBufferTag(
        newTag.as_mut_ptr(),
        &raw const (*smgr_reln).smgr_rlocator.locator,
        forkNum,
        blockNum,
    );

    /* determine its hash code and partition lock ID */
    newHash = BufTableHashCode(newTag.as_mut_ptr());
    newPartitionLock = BufMappingPartitionLock(newHash);

    /* see if the block is in the buffer pool already */
    LWLockAcquire(newPartitionLock, LW_SHARED);
    buf_id = BufTableLookup(newTag.as_mut_ptr(), newHash);
    LWLockRelease(newPartitionLock);

    /* If not in buffers, initiate prefetch */
    if buf_id < 0 {
        #[cfg(USE_PREFETCH)]
        {
            /*
             * Try to initiate an asynchronous read.  This returns false in
             * recovery if the relation file doesn't exist.
             */
            if (io_direct_flags & IO_DIRECT_DATA) == 0
                && smgrprefetch(smgr_reln, forkNum, blockNum, 1)
            {
                result.initiated_io = true;
            }
        } /* USE_PREFETCH */
    } else {
        /*
         * Report the buffer it was in at that time.  The caller may be able
         * to avoid a buffer table lookup, but it's not pinned and it must be
         * rechecked!
         */
        result.recent_buffer = buf_id + 1;
    }

    /*
     * If the block *is* in buffers, we do nothing.  This is not really ideal:
     * the block might be just about to be evicted, which would be stupid
     * since we know we are going to need it soon.  But the only easy answer
     * is to bump the usage_count, which does not seem like a great solution:
     * when the caller does ultimately touch the block, usage_count would get
     * bumped again, resulting in too much favoritism for blocks that are
     * involved in a prefetch sequence. A real fix would involve some
     * additional per-buffer state, and it's not clear that there's enough of
     * a problem to justify that.
     */

    return result;
}

/*
 * PrefetchBuffer -- initiate asynchronous read of a block of a relation
 *
 * This is named by analogy to ReadBuffer but doesn't actually allocate a
 * buffer.  Instead it tries to ensure that a future ReadBuffer for the given
 * block will not be delayed by the I/O.  Prefetching is optional.
 *
 * There are three possible outcomes:
 *
 * 1.  If the block is already cached, the result includes a valid buffer that
 * could be used by the caller to avoid the need for a later buffer lookup, but
 * it's not pinned, so the caller must recheck it.
 *
 * 2.  If the kernel has been asked to initiate I/O, the initiated_io member is
 * true.  Currently there is no way to know if the data was already cached by
 * the kernel and therefore didn't really initiate I/O, and no way to know when
 * the I/O completes other than using synchronous ReadBuffer().
 *
 * 3.  Otherwise, the buffer wasn't already cached by PostgreSQL, and
 * USE_PREFETCH is not defined (this build doesn't support prefetching due to
 * lack of a kernel facility), direct I/O is enabled, or the underlying
 * relation file wasn't found and we are in recovery.  (If the relation file
 * wasn't found and we are not in recovery, an error is raised).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PrefetchBuffer(
    reln: Relation,
    forkNum: ForkNumber,
    blockNum: BlockNumber,
) -> PrefetchBufferResult {
    pg_func!(PrefetchBuffer);

    Assert!(RelationIsValid(reln));
    Assert!(BlockNumberIsValid(blockNum));

    if RelationUsesLocalBuffers(reln) {
        /* see comments in ReadBuffer_common */
        if RELATION_IS_OTHER_TEMP(reln) {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("cannot access temporary tables of other sessions")
            );
        }

        /* pass it off to localbuf.c */
        return PrefetchLocalBuffer(RelationGetSmgr(reln), forkNum, blockNum);
    } else {
        /* pass it to the shared buffer version */
        return PrefetchSharedBuffer(RelationGetSmgr(reln), forkNum, blockNum);
    }
}

/*
 * ReadRecentBuffer -- try to pin a block in a recently observed buffer
 *
 * Compared to ReadBuffer(), this avoids a buffer mapping lookup when it's
 * successful.  Return true if the buffer is valid and still has the expected
 * tag.  In that case, the buffer is pinned and the usage count is bumped.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReadRecentBuffer(
    rlocator: RelFileLocator,
    forkNum: ForkNumber,
    blockNum: BlockNumber,
    recent_buffer: Buffer,
) -> bool {
    let bufHdr: *mut BufferDesc;
    let mut tag: MaybeUninit<BufferTag> = MaybeUninit::uninit();
    let buf_state: uint64;

    Assert!(BufferIsValid(recent_buffer));

    ResourceOwnerEnlarge(CurrentResourceOwner);
    ReservePrivateRefCountEntry();
    InitBufferTag(tag.as_mut_ptr(), &raw const rlocator, forkNum, blockNum);

    if BufferIsLocal(recent_buffer) {
        /* -recent_buffer - 1, in int; recent_buffer is negative */
        let b: c_int = recent_buffer.wrapping_neg().wrapping_sub(1);

        bufHdr = GetLocalBufferDescriptor(b as uint32);
        buf_state = pg_atomic_read_u64(&raw mut (*bufHdr).state);

        /* Is it still valid and holding the right tag? */
        if (buf_state & BM_VALID) != 0 && BufferTagsEqual(tag.as_ptr(), &raw const (*bufHdr).tag) {
            PinLocalBuffer(bufHdr, true);

            pgBufferUsage.local_blks_hit = pgBufferUsage.local_blks_hit.wrapping_add(1);

            return true;
        }
    } else {
        bufHdr = GetBufferDescriptor((recent_buffer - 1) as uint32);

        /*
         * Is it still valid and holding the right tag?  We do an unlocked tag
         * comparison first, to make it unlikely that we'll increment the
         * usage counter of the wrong buffer, if someone calls us with a very
         * out of date recent_buffer.  Then we'll check it again if we get the
         * pin.
         */
        if BufferTagsEqual(tag.as_ptr(), &raw const (*bufHdr).tag)
            && PinBuffer(bufHdr, null_mut(), true)
        {
            if BufferTagsEqual(tag.as_ptr(), &raw const (*bufHdr).tag) {
                pgBufferUsage.shared_blks_hit = pgBufferUsage.shared_blks_hit.wrapping_add(1);
                return true;
            }
            UnpinBuffer(bufHdr);
        }
    }

    return false;
}

/*
 * ReadBuffer -- a shorthand for ReadBufferExtended, for reading from main
 *		fork with RBM_NORMAL mode and default strategy.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReadBuffer(reln: Relation, blockNum: BlockNumber) -> Buffer {
    return ReadBufferExtended(reln, MAIN_FORKNUM, blockNum, RBM_NORMAL, null_mut());
}

/*
 * ReadBufferExtended -- returns a buffer containing the requested
 *		block of the requested relation.  If the blknum
 *		requested is P_NEW, extend the relation file and
 *		allocate a new block.  (Caller is responsible for
 *		ensuring that only one backend tries to extend a
 *		relation at the same time!)
 *
 * Returns: the buffer number for the buffer containing
 *		the block read.  The returned buffer has been pinned.
 *		Does not return on error --- elog's instead.
 *
 * Assume when this function is called, that reln has been opened already.
 *
 * In RBM_NORMAL mode, the page is read from disk, and the page header is
 * validated.  An error is thrown if the page header is not valid.  (But
 * note that an all-zero page is considered "valid"; see
 * PageIsVerified().)
 *
 * RBM_ZERO_ON_ERROR is like the normal mode, but if the page header is not
 * valid, the page is zeroed instead of throwing an error. This is intended
 * for non-critical data, where the caller is prepared to repair errors.
 *
 * In RBM_ZERO_AND_LOCK mode, if the page isn't in buffer cache already, it's
 * filled with zeros instead of reading it from disk.  Useful when the caller
 * is going to fill the page from scratch, since this saves I/O and avoids
 * unnecessary failure if the page-on-disk has corrupt page headers.
 * The page is returned locked to ensure that the caller has a chance to
 * initialize the page before it's made visible to others.
 * Caution: do not use this mode to read a page that is beyond the relation's
 * current physical EOF; that is likely to cause problems in md.c when
 * the page is modified and written out. P_NEW is OK, though.
 *
 * RBM_ZERO_AND_CLEANUP_LOCK is the same as RBM_ZERO_AND_LOCK, but acquires
 * a cleanup-strength lock on the page.
 *
 * RBM_NORMAL_NO_LOG mode is treated the same as RBM_NORMAL here.
 *
 * If strategy is not NULL, a nondefault buffer access strategy is used.
 * See buffer/README for details.
 */
/* "inline Buffer" in the C: an external definition all the same */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReadBufferExtended(
    reln: Relation,
    forkNum: ForkNumber,
    blockNum: BlockNumber,
    mode: ReadBufferMode,
    strategy: BufferAccessStrategy,
) -> Buffer {
    let buf: Buffer;

    /*
     * Read the buffer, and update pgstat counters to reflect a cache hit or
     * miss.  The other-session temp-relation check is enforced by
     * ReadBuffer_common().
     */
    buf = ReadBuffer_common(
        reln,
        RelationGetSmgr(reln),
        0 as c_char,
        forkNum,
        blockNum,
        mode,
        strategy,
    );

    return buf;
}

/*
 * ReadBufferWithoutRelcache -- like ReadBufferExtended, but doesn't require
 *		a relcache entry for the relation.
 *
 * Pass permanent = true for a RELPERSISTENCE_PERMANENT relation, and
 * permanent = false for a RELPERSISTENCE_UNLOGGED relation. This function
 * cannot be used for temporary relations (and making that work might be
 * difficult, unless we only want to read temporary relations for our own
 * ProcNumber).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReadBufferWithoutRelcache(
    rlocator: RelFileLocator,
    forkNum: ForkNumber,
    blockNum: BlockNumber,
    mode: ReadBufferMode,
    strategy: BufferAccessStrategy,
    permanent: bool,
) -> Buffer {
    let smgr: SMgrRelation = smgropen(rlocator, INVALID_PROC_NUMBER);

    return ReadBuffer_common(
        null_mut(),
        smgr,
        if permanent {
            RELPERSISTENCE_PERMANENT
        } else {
            RELPERSISTENCE_UNLOGGED
        } as c_char,
        forkNum,
        blockNum,
        mode,
        strategy,
    );
}

/*
 * Convenience wrapper around ExtendBufferedRelBy() extending by one block.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExtendBufferedRel(
    bmr: BufferManagerRelation,
    forkNum: ForkNumber,
    strategy: BufferAccessStrategy,
    flags: uint32,
) -> Buffer {
    let mut buf: Buffer = 0; /* uninitialized in the C */
    let mut extend_by: uint32 = 1;

    ExtendBufferedRelBy(
        bmr,
        forkNum,
        strategy,
        flags,
        extend_by,
        &raw mut buf,
        &raw mut extend_by,
    );

    return buf;
}

/*
 * Extend relation by multiple blocks.
 *
 * Tries to extend the relation by extend_by blocks. Depending on the
 * availability of resources the relation may end up being extended by a
 * smaller number of pages (unless an error is thrown, always by at least one
 * page). *extended_by is updated to the number of pages the relation has been
 * extended to.
 *
 * buffers needs to be an array that is at least extend_by long. Upon
 * completion, the first extend_by array elements will point to a pinned
 * buffer.
 *
 * If EB_LOCK_FIRST is part of flags, the first returned buffer is
 * locked. This is useful for callers that want a buffer that is guaranteed to
 * be empty.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExtendBufferedRelBy(
    mut bmr: BufferManagerRelation,
    fork: ForkNumber,
    strategy: BufferAccessStrategy,
    flags: uint32,
    extend_by: uint32,
    buffers: *mut Buffer,
    extended_by: *mut uint32,
) -> BlockNumber {
    Assert!((!bmr.rel.is_null()) != (!bmr.smgr.is_null()));
    Assert!(bmr.smgr.is_null() || bmr.relpersistence as c_int != b'\0' as c_int);
    Assert!(extend_by > 0);

    if bmr.relpersistence as c_int == b'\0' as c_int {
        bmr.relpersistence = (*(*bmr.rel).rd_rel).relpersistence;
    }

    return ExtendBufferedRelCommon(
        bmr,
        fork,
        strategy,
        flags,
        extend_by,
        InvalidBlockNumber,
        buffers,
        extended_by,
    );
}

/* &smgr->smgr_cached_nblocks[fork] */
#[inline(always)]
unsafe fn smgr_cached_nblocks_at(smgr: SMgrRelation, fork: ForkNumber) -> *mut BlockNumber {
    (&raw mut (*smgr).smgr_cached_nblocks)
        .cast::<BlockNumber>()
        .offset(fork as isize)
}

/*
 * Extend the relation so it is at least extend_to blocks large, return buffer
 * (extend_to - 1).
 *
 * This is useful for callers that want to write a specific page, regardless
 * of the current size of the relation (e.g. useful for visibilitymap and for
 * crash recovery).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExtendBufferedRelTo(
    mut bmr: BufferManagerRelation,
    fork: ForkNumber,
    strategy: BufferAccessStrategy,
    mut flags: uint32,
    extend_to: BlockNumber,
    mode: ReadBufferMode,
) -> Buffer {
    let mut current_size: BlockNumber;
    let mut extended_by: uint32 = 0;
    let mut buffer: Buffer = InvalidBuffer;
    let mut buffers: [Buffer; 64] = [0; 64]; /* uninitialized in the C */

    Assert!((!bmr.rel.is_null()) != (!bmr.smgr.is_null()));
    Assert!(bmr.smgr.is_null() || bmr.relpersistence as c_int != b'\0' as c_int);
    Assert!(extend_to != InvalidBlockNumber && extend_to > 0);

    if bmr.relpersistence as c_int == b'\0' as c_int {
        bmr.relpersistence = (*(*bmr.rel).rd_rel).relpersistence;
    }

    /*
     * If desired, create the file if it doesn't exist.  If
     * smgr_cached_nblocks[fork] is positive then it must exist, no need for
     * an smgrexists call.
     */
    if (flags & EB_CREATE_FORK_IF_NEEDED) != 0
        && (*smgr_cached_nblocks_at(BMR_GET_SMGR(bmr), fork) == 0
            || *smgr_cached_nblocks_at(BMR_GET_SMGR(bmr), fork) == InvalidBlockNumber)
        && !smgrexists(BMR_GET_SMGR(bmr), fork)
    {
        LockRelationForExtension(bmr.rel, ExclusiveLock as LOCKMODE);

        /* recheck, fork might have been created concurrently */
        if !smgrexists(BMR_GET_SMGR(bmr), fork) {
            smgrcreate(
                BMR_GET_SMGR(bmr),
                fork,
                (flags & EB_PERFORMING_RECOVERY) != 0,
            );
        }

        UnlockRelationForExtension(bmr.rel, ExclusiveLock as LOCKMODE);
    }

    /*
     * If requested, invalidate size cache, so that smgrnblocks asks the
     * kernel.
     */
    if (flags & EB_CLEAR_SIZE_CACHE) != 0 {
        *smgr_cached_nblocks_at(BMR_GET_SMGR(bmr), fork) = InvalidBlockNumber;
    }

    /*
     * Estimate how many pages we'll need to extend by. This avoids acquiring
     * unnecessarily many victim buffers.
     */
    current_size = smgrnblocks(BMR_GET_SMGR(bmr), fork);

    /*
     * Since no-one else can be looking at the page contents yet, there is no
     * difference between an exclusive lock and a cleanup-strength lock. Note
     * that we pass the original mode to ReadBuffer_common() below, when
     * falling back to reading the buffer to a concurrent relation extension.
     */
    if mode == RBM_ZERO_AND_LOCK || mode == RBM_ZERO_AND_CLEANUP_LOCK {
        flags |= EB_LOCK_TARGET;
    }

    while current_size < extend_to {
        /* lengthof(buffers), a size_t, converted to uint32 */
        let mut num_pages: uint32 = buffers.len() as uint32;
        let first_block: BlockNumber;

        if current_size as uint64 + num_pages as uint64 > extend_to as uint64 {
            num_pages = extend_to.wrapping_sub(current_size);
        }

        first_block = ExtendBufferedRelCommon(
            bmr,
            fork,
            strategy,
            flags,
            num_pages,
            extend_to,
            buffers.as_mut_ptr(),
            &raw mut extended_by,
        );

        current_size = first_block.wrapping_add(extended_by);
        Assert!(num_pages != 0 || current_size >= extend_to);

        {
            let mut i: uint32 = 0;
            while i < extended_by {
                if first_block.wrapping_add(i) != extend_to.wrapping_sub(1) {
                    ReleaseBuffer(*buffers.as_mut_ptr().add(i as usize));
                } else {
                    buffer = *buffers.as_mut_ptr().add(i as usize);
                }
                i += 1;
            }
        }
    }

    /*
     * It's possible that another backend concurrently extended the relation.
     * In that case read the buffer.
     *
     * XXX: Should we control this via a flag?
     */
    if buffer == InvalidBuffer {
        Assert!(extended_by == 0);
        buffer = ReadBuffer_common(
            bmr.rel,
            BMR_GET_SMGR(bmr),
            bmr.relpersistence,
            fork,
            extend_to.wrapping_sub(1),
            mode,
            strategy,
        );
    }

    return buffer;
}

/*
 * Lock and optionally zero a buffer, as part of the implementation of
 * RBM_ZERO_AND_LOCK or RBM_ZERO_AND_CLEANUP_LOCK.  The buffer must be already
 * pinned.  If the buffer is not already valid, it is zeroed and made valid.
 */
unsafe fn ZeroAndLockBuffer(buffer: Buffer, mode: ReadBufferMode, already_valid: bool) {
    let mut bufHdr: *mut BufferDesc = null_mut(); /* uninitialized in the C */
    let need_to_zero: bool;
    let isLocalBuf: bool = BufferIsLocal(buffer);
    let sbres: StartBufferIOResult;

    Assert!(mode == RBM_ZERO_AND_LOCK || mode == RBM_ZERO_AND_CLEANUP_LOCK);

    if already_valid {
        /*
         * If the caller already knew the buffer was valid, we can skip some
         * header interaction.  The caller just wants to lock the buffer.
         */
        need_to_zero = false;
    } else {
        if isLocalBuf {
            /* Simple case for non-shared buffers. */
            bufHdr = GetLocalBufferDescriptor(buffer.wrapping_neg().wrapping_sub(1) as uint32);
            sbres = StartLocalBufferIO(bufHdr, true, true, null_mut());
        } else {
            /*
             * Take BM_IO_IN_PROGRESS, or discover that BM_VALID has been set
             * concurrently.  Even though we aren't doing I/O, that ensures
             * that we don't zero a page that someone else has pinned.  An
             * exclusive content lock wouldn't be enough, because readers are
             * allowed to drop the content lock after determining that a tuple
             * is visible (see buffer access rules in README).
             */
            bufHdr = GetBufferDescriptor((buffer - 1) as uint32);
            sbres = StartSharedBufferIO(bufHdr, true, true, null_mut());
        }

        Assert!(sbres != BUFFER_IO_IN_PROGRESS);
        need_to_zero = sbres == BUFFER_IO_READY_FOR_IO;
    }

    if need_to_zero {
        memset(BufferGetPage(buffer) as *mut c_void, 0, BLCKSZ as usize);

        /*
         * Grab the buffer content lock before marking the page as valid, to
         * make sure that no other backend sees the zeroed page before the
         * caller has had a chance to initialize it.
         *
         * Since no-one else can be looking at the page contents yet, there is
         * no difference between an exclusive lock and a cleanup-strength
         * lock. (Note that we cannot use LockBuffer() or
         * LockBufferForCleanup() here, because they assert that the buffer is
         * already valid.)
         */
        if !isLocalBuf {
            LockBuffer(buffer, BUFFER_LOCK_EXCLUSIVE);
        }

        /* Set BM_VALID, terminate IO, and wake up any waiters */
        if isLocalBuf {
            TerminateLocalBufferIO(bufHdr, false, BM_VALID, false);
        } else {
            TerminateBufferIO(bufHdr, false, BM_VALID, true, false);
        }
    } else if !isLocalBuf {
        /*
         * The buffer is valid, so we can't zero it.  The caller still expects
         * the page to be locked on return.
         */
        if mode == RBM_ZERO_AND_LOCK {
            LockBuffer(buffer, BUFFER_LOCK_EXCLUSIVE);
        } else {
            LockBufferForCleanup(buffer);
        }
    }
}

/*
 * Pin a buffer for a given block.  *foundPtr is set to true if the block was
 * already present, or false if more work is required to either read it in or
 * zero it.
 */
#[allow(clippy::too_many_arguments)]
#[inline(always)]
unsafe fn PinBufferForBlock(
    rel: Relation,
    smgr: SMgrRelation,
    persistence: c_char,
    forkNum: ForkNumber,
    blockNum: BlockNumber,
    strategy: BufferAccessStrategy,
    io_object: IOObject,
    io_context: IOContext,
    foundPtr: *mut bool,
) -> Buffer {
    let bufHdr: *mut BufferDesc;

    Assert!(blockNum != P_NEW);

    /* Persistence should be set before */
    Assert!(
        persistence == RELPERSISTENCE_TEMP as c_char
            || persistence == RELPERSISTENCE_PERMANENT as c_char
            || persistence == RELPERSISTENCE_UNLOGGED as c_char
    );

    /*
     * TRACE_POSTGRESQL_BUFFER_READ_START(forkNum, blockNum,
     * 								   smgr->smgr_rlocator.locator.spcOid,
     * 								   smgr->smgr_rlocator.locator.dbOid,
     * 								   smgr->smgr_rlocator.locator.relNumber,
     * 								   smgr->smgr_rlocator.backend);
     */

    if persistence == RELPERSISTENCE_TEMP as c_char {
        bufHdr = LocalBufferAlloc(smgr, forkNum, blockNum, foundPtr);
    } else {
        bufHdr = BufferAlloc(
            smgr,
            persistence,
            forkNum,
            blockNum,
            strategy,
            foundPtr,
            io_context,
        );
    }

    if *foundPtr {
        TrackBufferHit(
            io_object,
            io_context,
            rel,
            persistence,
            smgr,
            forkNum,
            blockNum,
        );
    }

    if !rel.is_null() {
        /*
         * While pgBufferUsage's "read" counter isn't bumped unless we reach
         * WaitReadBuffers() (so, not for hits, and not for buffers that are
         * zeroed instead), the per-relation stats always count them.
         */
        pgstat_count_buffer_read(rel);
    }

    return BufferDescriptorGetBuffer(bufHdr);
}

/*
 * ReadBuffer_common -- common logic for all ReadBuffer variants
 *
 * smgr is required, rel is optional unless using P_NEW.
 */
#[inline(always)]
unsafe fn ReadBuffer_common(
    rel: Relation,
    smgr: SMgrRelation,
    smgr_persistence: c_char,
    forkNum: ForkNumber,
    blockNum: BlockNumber,
    mode: ReadBufferMode,
    strategy: BufferAccessStrategy,
) -> Buffer {
    pg_func!(ReadBuffer_common);
    let mut operation: ReadBuffersOperation = zeroed(); /* uninitialized in the C */
    let operation: *mut ReadBuffersOperation = &raw mut operation;
    let mut buffer: Buffer = 0; /* uninitialized in the C */
    let mut flags: c_int;
    let persistence: c_char;

    /*
     * Reject attempts to read non-local temporary relations; we would be
     * likely to get wrong data since we have no visibility into the owning
     * session's local buffers.  This is the canonical place for the check,
     * covering the ReadBufferExtended() entry point and any other caller that
     * supplies a Relation.
     */
    if !rel.is_null() && RELATION_IS_OTHER_TEMP(rel) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot access temporary tables of other sessions")
        );
    }

    /*
     * Backward compatibility path, most code should use ExtendBufferedRel()
     * instead, as acquiring the extension lock inside ExtendBufferedRel()
     * scales a lot better.
     */
    if unlikely(blockNum == P_NEW) {
        let mut flags: uint32 = EB_SKIP_EXTENSION_LOCK;

        /*
         * Since no-one else can be looking at the page contents yet, there is
         * no difference between an exclusive lock and a cleanup-strength
         * lock.
         */
        if mode == RBM_ZERO_AND_LOCK || mode == RBM_ZERO_AND_CLEANUP_LOCK {
            flags |= EB_LOCK_FIRST;
        }

        return ExtendBufferedRel(BMR_REL(rel), forkNum, strategy, flags);
    }

    if !rel.is_null() {
        persistence = (*(*rel).rd_rel).relpersistence;
    } else {
        persistence = smgr_persistence;
    }

    if unlikely(mode == RBM_ZERO_AND_CLEANUP_LOCK || mode == RBM_ZERO_AND_LOCK) {
        let mut found: bool = false; /* uninitialized in the C */
        let io_context: IOContext;
        let io_object: IOObject;

        if persistence == RELPERSISTENCE_TEMP as c_char {
            io_context = IOCONTEXT_NORMAL;
            io_object = IOOBJECT_TEMP_RELATION;
        } else {
            io_context = IOContextForStrategy(strategy);
            io_object = IOOBJECT_RELATION;
        }

        buffer = PinBufferForBlock(
            rel,
            smgr,
            persistence,
            forkNum,
            blockNum,
            strategy,
            io_object,
            io_context,
            &raw mut found,
        );
        ZeroAndLockBuffer(buffer, mode, found);
        return buffer;
    }

    /*
     * Signal that we are going to immediately wait. If we're immediately
     * waiting, there is no benefit in actually executing the IO
     * asynchronously, it would just add dispatch overhead.
     */
    flags = READ_BUFFERS_SYNCHRONOUSLY;
    if mode == RBM_ZERO_ON_ERROR {
        flags |= READ_BUFFERS_ZERO_ON_ERROR;
    }
    (*operation).smgr = smgr;
    (*operation).rel = rel;
    (*operation).persistence = persistence;
    (*operation).forknum = forkNum;
    (*operation).strategy = strategy;

    /*
     * PERF: StartReadBuffer() of one block, inlined: 19.0 calls the exported
     * function, which is StartReadBuffersImpl() with *nblocks = 1 and no
     * forwarding, as here.
     */
    let mut nblocks: c_int = 1;
    if StartReadBuffersImpl(
        operation,
        &raw mut buffer,
        blockNum,
        &raw mut nblocks,
        flags,
        false,
    ) {
        WaitReadBuffers(operation);
    }
    Assert!(nblocks == 1); /* single block can't be short */

    return buffer;
}

#[inline(always)]
unsafe fn StartReadBuffersImpl(
    operation: *mut ReadBuffersOperation,
    buffers: *mut Buffer,
    blockNum: BlockNumber,
    nblocks: *mut c_int,
    flags: c_int,
    allow_forwarding: bool,
) -> bool {
    pg_func!(StartReadBuffersImpl);
    let mut actual_nblocks: c_int = *nblocks;
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
    let mut maxcombine: c_int = 0;
    let did_start_io: bool;
    let io_context: IOContext;
    let io_object: IOObject;

    Assert!(*nblocks == 1 || allow_forwarding);
    Assert!(*nblocks > 0);
    Assert!(*nblocks <= MAX_IO_COMBINE_LIMIT);

    /* see comments in ReadBuffer_common */
    if !(*operation).rel.is_null() && RELATION_IS_OTHER_TEMP((*operation).rel) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot access temporary tables of other sessions")
        );
    }

    if (*operation).persistence == RELPERSISTENCE_TEMP as c_char {
        io_context = IOCONTEXT_NORMAL;
        io_object = IOOBJECT_TEMP_RELATION;
    } else {
        io_context = IOContextForStrategy((*operation).strategy);
        io_object = IOOBJECT_RELATION;
    }

    {
        let mut i: c_int = 0;
        while i < actual_nblocks {
            let mut found: bool = false; /* uninitialized in the C */

            if allow_forwarding && *buffers.offset(i as isize) != InvalidBuffer {
                let bufHdr: *mut BufferDesc;

                /*
                 * This is a buffer that was pinned by an earlier call to
                 * StartReadBuffers(), but couldn't be handled in one operation at
                 * that time.  The operation was split, and the caller has passed
                 * an already pinned buffer back to us to handle the rest of the
                 * operation.  It must continue at the expected block number.
                 */
                Assert!(
                    BufferGetBlockNumber(*buffers.offset(i as isize))
                        == blockNum.wrapping_add(i as BlockNumber)
                );

                /*
                 * It might be an already valid buffer (a hit) that followed the
                 * final contiguous block of an earlier I/O (a miss) marking the
                 * end of it, or a buffer that some other backend has since made
                 * valid by performing the I/O for us, in which case we can handle
                 * it as a hit now.  It is safe to check for a BM_VALID flag with
                 * a relaxed load, because we got a fresh view of it while pinning
                 * it in the previous call.
                 *
                 * On the other hand if we don't see BM_VALID yet, it must be an
                 * I/O that was split by the previous call and we need to try to
                 * start a new I/O from this block.  We're also racing against any
                 * other backend that might start the I/O or even manage to mark
                 * it BM_VALID after this check, but StartBufferIO() will handle
                 * those cases.
                 */
                if BufferIsLocal(*buffers.offset(i as isize)) {
                    bufHdr = GetLocalBufferDescriptor(
                        (*buffers.offset(i as isize)).wrapping_neg().wrapping_sub(1) as uint32,
                    );
                } else {
                    bufHdr = GetBufferDescriptor((*buffers.offset(i as isize) - 1) as uint32);
                }
                Assert!((pg_atomic_read_u64(&raw mut (*bufHdr).state) & BM_TAG_VALID) != 0);
                found = (pg_atomic_read_u64(&raw mut (*bufHdr).state) & BM_VALID) != 0;
            } else {
                *buffers.offset(i as isize) = PinBufferForBlock(
                    (*operation).rel,
                    (*operation).smgr,
                    (*operation).persistence,
                    (*operation).forknum,
                    blockNum.wrapping_add(i as BlockNumber),
                    (*operation).strategy,
                    io_object,
                    io_context,
                    &raw mut found,
                );
            }

            if found {
                /*
                 * We have a hit.  If it's the first block in the requested range,
                 * we can return it immediately and report that WaitReadBuffers()
                 * does not need to be called.  If the initial value of *nblocks
                 * was larger, the caller will have to call again for the rest.
                 */
                if i == 0 {
                    *nblocks = 1;

                    if ASSERT_CHECKING {
                        /*
                         * Initialize enough of ReadBuffersOperation to make
                         * CheckReadBuffersOperation() work. Outside of assertions
                         * that's not necessary when no IO is issued.
                         */
                        (*operation).buffers = buffers;
                        (*operation).blocknum = blockNum;
                        (*operation).nblocks = 1;
                        (*operation).nblocks_done = 1;
                        CheckReadBuffersOperation(operation, true);
                    }
                    return false;
                }

                /*
                 * Otherwise we already have an I/O to perform, but this block
                 * can't be included as it is already valid.  Split the I/O here.
                 * There may or may not be more blocks requiring I/O after this
                 * one, we haven't checked, but they can't be contiguous with this
                 * one in the way.  We'll leave this buffer pinned, forwarding it
                 * to the next call, avoiding the need to unpin it here and re-pin
                 * it in the next call.
                 */
                actual_nblocks = i;
                break;
            } else {
                /*
                 * Check how many blocks we can cover with the same IO. The smgr
                 * implementation might e.g. be limited due to a segment boundary.
                 */
                if i == 0 && actual_nblocks > 1 {
                    maxcombine =
                        smgrmaxcombine((*operation).smgr, (*operation).forknum, blockNum) as c_int;
                    if unlikely(maxcombine < actual_nblocks) {
                        elog!(
                            DEBUG2,
                            "limiting nblocks at %u from %u to %u",
                            blockNum,
                            actual_nblocks as c_uint,
                            maxcombine as c_uint
                        );
                        actual_nblocks = maxcombine;
                    }
                }
            }
            i += 1;
        }
    }
    *nblocks = actual_nblocks;

    /* Populate information needed for I/O. */
    (*operation).buffers = buffers;
    (*operation).blocknum = blockNum;
    (*operation).flags = flags as uint16;
    (*operation).nblocks = actual_nblocks as int16;
    (*operation).nblocks_done = 0;
    pgaio_wref_clear(&raw mut (*operation).io_wref);

    /*
     * When using AIO, start the IO in the background. If not, issue prefetch
     * requests if desired by the caller.
     *
     * The reason we have a dedicated path for IOMETHOD_SYNC here is to
     * de-risk the introduction of AIO somewhat. It's a large architectural
     * change, with lots of chances for unanticipated performance effects.
     *
     * Use of IOMETHOD_SYNC already leads to not actually performing IO
     * asynchronously, but without the check here we'd execute IO earlier than
     * we used to. Eventually this IOMETHOD_SYNC specific path should go away.
     */
    if io_method != IOMETHOD_SYNC as c_int {
        /*
         * Try to start IO asynchronously. It's possible that no IO needs to
         * be started, if another backend already performed the IO.
         *
         * Note that if an IO is started, it might not cover the entire
         * requested range, e.g. because an intermediary block has been read
         * in by another backend.  In that case any "trailing" buffers we
         * already pinned above will be "forwarded" by read_stream.c to the
         * next call to StartReadBuffers().
         *
         * This is signalled to the caller by decrementing *nblocks *and*
         * reducing operation->nblocks. The latter is done here, but not below
         * WaitReadBuffers(), as in WaitReadBuffers() we can't "shorten" the
         * overall read size anymore, we need to retry until done in its
         * entirety or until failed.
         */
        did_start_io = AsyncReadBuffers(operation, nblocks);

        (*operation).nblocks = *nblocks as int16;
    } else {
        /* operation->flags |= READ_BUFFERS_SYNCHRONOUSLY: in int, back to uint16 */
        (*operation).flags = ((*operation).flags as c_int | READ_BUFFERS_SYNCHRONOUSLY) as uint16;

        if (flags & READ_BUFFERS_ISSUE_ADVICE) != 0 {
            /*
             * In theory we should only do this if PinBufferForBlock() had to
             * allocate new buffers above.  That way, if two calls to
             * StartReadBuffers() were made for the same blocks before
             * WaitReadBuffers(), only the first would issue the advice.
             * That'd be a better simulation of true asynchronous I/O, which
             * would only start the I/O once, but isn't done here for
             * simplicity.
             */
            smgrprefetch(
                (*operation).smgr,
                (*operation).forknum,
                blockNum,
                actual_nblocks,
            );
        }

        /*
         * Indicate that WaitReadBuffers() should be called. WaitReadBuffers()
         * will initiate the necessary IO.
         */
        did_start_io = true;
    }

    CheckReadBuffersOperation(operation, !did_start_io);

    return did_start_io;
}

/*
 * Begin reading a range of blocks beginning at blockNum and extending for
 * *nblocks.  *nblocks and the buffers array are in/out parameters.  On entry,
 * the buffers elements covered by *nblocks must hold either InvalidBuffer or
 * buffers forwarded by an earlier call to StartReadBuffers() that was split
 * and is now being continued.  On return, *nblocks holds the number of blocks
 * accepted by this operation.  If it is less than the original number then
 * this operation has been split, but buffer elements up to the original
 * requested size may hold forwarded buffers to be used for a continuing
 * operation.  The caller must either start a new I/O beginning at the block
 * immediately following the blocks accepted by this call and pass those
 * buffers back in, or release them if it chooses not to.  It shouldn't make
 * any other use of or assumptions about forwarded buffers.
 *
 * If false is returned, no I/O is necessary and the buffers covered by
 * *nblocks on exit are valid and ready to be accessed.  If true is returned,
 * an I/O has been started, and WaitReadBuffers() must be called with the same
 * operation object before the buffers covered by *nblocks on exit can be
 * accessed.  Along with the operation object, the caller-supplied array of
 * buffers must remain valid until WaitReadBuffers() is called, and any
 * forwarded buffers must also be preserved for a continuing call unless
 * they are explicitly released.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StartReadBuffers(
    operation: *mut ReadBuffersOperation,
    buffers: *mut Buffer,
    blockNum: BlockNumber,
    nblocks: *mut c_int,
    flags: c_int,
) -> bool {
    return StartReadBuffersImpl(
        operation, buffers, blockNum, nblocks, flags, true, /* expect forwarded buffers */
    );
}

/*
 * Single block version of the StartReadBuffers().  This might save a few
 * instructions when called from another translation unit, because it is
 * specialized for nblocks == 1.
 *
 * This version does not support "forwarded" buffers: they cannot be created
 * by reading only one block and *buffer is ignored on entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StartReadBuffer(
    operation: *mut ReadBuffersOperation,
    buffer: *mut Buffer,
    blocknum: BlockNumber,
    flags: c_int,
) -> bool {
    let mut nblocks: c_int = 1;
    let result: bool;

    result = StartReadBuffersImpl(
        operation,
        buffer,
        blocknum,
        &raw mut nblocks,
        flags,
        false, /* single block, no forwarding */
    );
    Assert!(nblocks == 1); /* single block can't be short */

    return result;
}

/*
 * Perform sanity checks on the ReadBuffersOperation.
 */
unsafe fn CheckReadBuffersOperation(operation: *mut ReadBuffersOperation, is_complete: bool) {
    if ASSERT_CHECKING {
        Assert!((*operation).nblocks_done <= (*operation).nblocks);
        Assert!(!is_complete || (*operation).nblocks == (*operation).nblocks_done);

        let mut i: c_int = 0;
        while i < (*operation).nblocks as c_int {
            let buffer: Buffer = *(*operation).buffers.offset(i as isize);
            let buf_hdr: *mut BufferDesc = if BufferIsLocal(buffer) {
                GetLocalBufferDescriptor(buffer.wrapping_neg().wrapping_sub(1) as uint32)
            } else {
                GetBufferDescriptor((buffer - 1) as uint32)
            };

            Assert!(
                BufferGetBlockNumber(buffer)
                    == (*operation).blocknum.wrapping_add(i as BlockNumber)
            );
            Assert!((pg_atomic_read_u64(&raw mut (*buf_hdr).state) & BM_TAG_VALID) != 0);

            if i < (*operation).nblocks_done as c_int {
                Assert!((pg_atomic_read_u64(&raw mut (*buf_hdr).state) & BM_VALID) != 0);
            }
            i += 1;
        }
    }
}

/*
 * We track various stats related to buffer hits. Because this is done in a
 * few separate places, this helper exists for convenience.
 */
#[allow(unused_variables)] /* smgr, forknum and blocknum: only in the probe */
#[inline(always)]
unsafe fn TrackBufferHit(
    io_object: IOObject,
    io_context: IOContext,
    rel: Relation,
    persistence: c_char,
    smgr: SMgrRelation,
    forknum: ForkNumber,
    blocknum: BlockNumber,
) {
    /*
     * TRACE_POSTGRESQL_BUFFER_READ_DONE(forknum,
     * 								  blocknum,
     * 								  smgr->smgr_rlocator.locator.spcOid,
     * 								  smgr->smgr_rlocator.locator.dbOid,
     * 								  smgr->smgr_rlocator.locator.relNumber,
     * 								  smgr->smgr_rlocator.backend,
     * 								  true);
     */

    if persistence == RELPERSISTENCE_TEMP as c_char {
        pgBufferUsage.local_blks_hit = pgBufferUsage.local_blks_hit.wrapping_add(1);
    } else {
        pgBufferUsage.shared_blks_hit = pgBufferUsage.shared_blks_hit.wrapping_add(1);
    }

    pgstat_count_io_op(io_object, io_context, IOOP_HIT, 1, 0);

    if VacuumCostActive {
        VacuumCostBalance = VacuumCostBalance.wrapping_add(VacuumCostPageHit);
    }

    if !rel.is_null() {
        pgstat_count_buffer_hit(rel);
    }
}

/*
 * Helper for WaitReadBuffers() that processes the results of a readv
 * operation, raising an error if necessary.
 */
unsafe fn ProcessReadBuffersResult(operation: *mut ReadBuffersOperation) {
    pg_func!(ProcessReadBuffersResult);
    let aio_ret: *mut PgAioReturn = &raw mut (*operation).io_return;
    let rs: PgAioResultStatus = PgAioResult::status_raw(&raw const (*aio_ret).result);
    let mut newly_read_blocks: c_int = 0;

    Assert!(pgaio_wref_valid(&raw mut (*operation).io_wref));
    Assert!(PgAioResult::status_raw(&raw const (*aio_ret).result) != PGAIO_RS_UNKNOWN);

    /*
     * SMGR reports the number of blocks successfully read as the result of
     * the IO operation. Thus we can simply add that to ->nblocks_done.
     */

    if likely(rs != PGAIO_RS_ERROR) {
        newly_read_blocks = (*aio_ret).result.result;
    }

    if rs == PGAIO_RS_ERROR || rs == PGAIO_RS_WARNING {
        pgaio_result_report(
            (*aio_ret).result,
            &raw const (*aio_ret).target_data,
            if rs == PGAIO_RS_ERROR { ERROR } else { WARNING },
        );
    } else if PgAioResult::status_raw(&raw const (*aio_ret).result) == PGAIO_RS_PARTIAL {
        /*
         * We'll retry, so we just emit a debug message to the server log (or
         * not even that in prod scenarios).
         */
        pgaio_result_report((*aio_ret).result, &raw const (*aio_ret).target_data, DEBUG1);
        elog!(DEBUG3, "partial read, will retry");
    }

    Assert!(newly_read_blocks > 0);
    Assert!(newly_read_blocks <= MAX_IO_COMBINE_LIMIT);

    /* operation->nblocks_done += newly_read_blocks: in int, back to int16 */
    (*operation).nblocks_done =
        ((*operation).nblocks_done as c_int).wrapping_add(newly_read_blocks) as int16;

    Assert!((*operation).nblocks_done <= (*operation).nblocks);
}

/*
 * Wait for the IO operation initiated by StartReadBuffers() et al to
 * complete.
 *
 * Returns true if we needed to wait for the IO operation, false otherwise.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WaitReadBuffers(operation: *mut ReadBuffersOperation) -> bool {
    pg_func!(WaitReadBuffers);
    let aio_ret: *mut PgAioReturn = &raw mut (*operation).io_return;
    let io_context: IOContext;
    let io_object: IOObject;
    let mut needed_wait: bool = false;

    if (*operation).persistence == RELPERSISTENCE_TEMP as c_char {
        io_context = IOCONTEXT_NORMAL;
        io_object = IOOBJECT_TEMP_RELATION;
    } else {
        io_context = IOContextForStrategy((*operation).strategy);
        io_object = IOOBJECT_RELATION;
    }

    /*
     * If we get here without an IO operation having been issued, the
     * io_method == IOMETHOD_SYNC path must have been used. Otherwise the
     * caller should not have called WaitReadBuffers().
     *
     * In the case of IOMETHOD_SYNC, we start - as we used to before the
     * introducing of AIO - the IO in WaitReadBuffers(). This is done as part
     * of the retry logic below, no extra code is required.
     *
     * This path is expected to eventually go away.
     */
    if !pgaio_wref_valid(&raw mut (*operation).io_wref) && io_method != IOMETHOD_SYNC as c_int {
        elog!(ERROR, "waiting for read operation that didn't read");
    }

    /*
     * To handle partial reads, and IOMETHOD_SYNC, we re-issue IO until we're
     * done. We may need multiple retries, not just because we could get
     * multiple partial reads, but also because some of the remaining
     * to-be-read buffers may have been read in by other backends, limiting
     * the IO size.
     */
    loop {
        let mut ignored_nblocks_progress: c_int = 0; /* uninitialized in the C */

        CheckReadBuffersOperation(operation, false);

        /*
         * If there is an IO associated with the operation, we may need to
         * wait for it.
         */
        if pgaio_wref_valid(&raw mut (*operation).io_wref) {
            /*
             * Track the time spent waiting for the IO to complete. As
             * tracking a wait even if we don't actually need to wait
             *
             * a) is not cheap, due to the timestamping overhead
             *
             * b) reports some time as waiting, even if we never waited
             *
             * we first check if we already know the IO is complete.
             *
             * Note that operation->io_return is uninitialized for foreign IO,
             * so we cannot use the cheaper PGAIO_RS_UNKNOWN pre-check.
             */
            if ((*operation).foreign_io
                || PgAioResult::status_raw(&raw const (*aio_ret).result) == PGAIO_RS_UNKNOWN)
                && !pgaio_wref_check_done(&raw mut (*operation).io_wref)
            {
                let io_start: instr_time = pgstat_prepare_io_time(track_io_timing);

                pgaio_wref_wait(&raw mut (*operation).io_wref);
                needed_wait = true;

                /*
                 * This just accounts for the wait time. The IO operation
                 * itself was already counted earlier in AsyncReadBuffers() --
                 * either by us or by another backend if this is a foreign IO.
                 */
                pgstat_count_io_op_time(io_object, io_context, IOOP_READ, io_start, 0, 0);
            } else {
                Assert!(pgaio_wref_check_done(&raw mut (*operation).io_wref));
            }

            if unlikely((*operation).foreign_io) {
                let buffer: Buffer = *(*operation)
                    .buffers
                    .offset((*operation).nblocks_done as isize);
                let desc: *mut BufferDesc = if BufferIsLocal(buffer) {
                    GetLocalBufferDescriptor(buffer.wrapping_neg().wrapping_sub(1) as uint32)
                } else {
                    GetBufferDescriptor((buffer - 1) as uint32)
                };
                let buf_state: uint64 = pg_atomic_read_u64(&raw mut (*desc).state);

                if (buf_state & BM_VALID) != 0 {
                    let blocknum: BlockNumber = (*operation)
                        .blocknum
                        .wrapping_add((*operation).nblocks_done as BlockNumber);

                    /* in int, back to int16; at most operation->nblocks */
                    (*operation).nblocks_done = ((*operation).nblocks_done as c_int + 1) as int16;
                    Assert!((*operation).nblocks_done <= (*operation).nblocks);

                    /*
                     * Track this as a 'hit' for this backend. The backend
                     * performing the IO will track it as a 'read'.
                     */
                    TrackBufferHit(
                        io_object,
                        io_context,
                        (*operation).rel,
                        (*operation).persistence,
                        (*operation).smgr,
                        (*operation).forknum,
                        blocknum,
                    );
                }

                /*
                 * If the foreign IO failed and left the buffer invalid,
                 * nblocks_done is not incremented. The retry loop below will
                 * call AsyncReadBuffers() which will attempt the IO itself.
                 */
            } else {
                /*
                 * We now are sure the IO completed. Check the results. This
                 * includes reporting on errors if there were any.
                 */
                ProcessReadBuffersResult(operation);
            }
        }

        /*
         * Most of the time, the one IO we already started, will read in
         * everything.  But we need to deal with partial reads and buffers not
         * needing IO anymore.
         */
        if (*operation).nblocks_done == (*operation).nblocks {
            break;
        }

        CHECK_FOR_INTERRUPTS();

        /*
         * If the IO completed only partially, we need to perform additional
         * work, consider that a form of having had to wait.
         */
        needed_wait = true;

        /*
         * This may only complete the IO partially, either because some
         * buffers were already valid, or because of a partial read.
         *
         * NB: In contrast to after the AsyncReadBuffers() call in
         * StartReadBuffers(), we do *not* reduce
         * ReadBuffersOperation->nblocks here, callers expect the full
         * operation to be completed at this point (as more operations may
         * have been queued).
         */
        AsyncReadBuffers(operation, &raw mut ignored_nblocks_progress);
    }

    CheckReadBuffersOperation(operation, true);

    /* NB: READ_DONE tracepoint was already executed in completion callback */
    return needed_wait;
}

/*
 * Initiate IO for the ReadBuffersOperation
 *
 * This function only starts a single IO at a time. The size of the IO may be
 * limited to below the to-be-read blocks, if one of the buffers has
 * concurrently been read in. If the first to-be-read buffer is already valid,
 * no IO will be issued.
 *
 * To support retries after partial reads, the first operation->nblocks_done
 * buffers are skipped.
 *
 * On return *nblocks_progress is updated to reflect the number of buffers
 * affected by the call. If the first buffer is valid, *nblocks_progress is
 * set to 1 and operation->nblocks_done is incremented.
 *
 * Returns true if IO was initiated or is already in progress (foreign IO),
 * false if the buffer was already valid.
 */
unsafe fn AsyncReadBuffers(
    operation: *mut ReadBuffersOperation,
    nblocks_progress: *mut c_int,
) -> bool {
    let buffers: *mut Buffer = (*operation).buffers; /* &operation->buffers[0] */
    let mut flags: c_int = (*operation).flags as c_int;
    let forknum: ForkNumber = (*operation).forknum;
    let persistence: c_char = (*operation).persistence;
    let nblocks_done: int16 = (*operation).nblocks_done;
    let blocknum: BlockNumber = (*operation)
        .blocknum
        .wrapping_add(nblocks_done as BlockNumber);
    let io_buffers: *mut Buffer = (*operation).buffers.offset(nblocks_done as isize);
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
    let mut io_buffers_len: c_int = 0;
    let mut ioh: *mut PgAioHandle;
    let mut ioh_flags: uint32 = 0;
    let mut io_pages: [*mut c_void; MAX_IO_COMBINE_LIMIT as usize] =
        [null_mut(); MAX_IO_COMBINE_LIMIT as usize]; /* uninitialized in the C */
    let io_context: IOContext;
    let io_object: IOObject;
    let io_start: instr_time;
    let mut status: StartBufferIOResult;

    if persistence == RELPERSISTENCE_TEMP as c_char {
        io_context = IOCONTEXT_NORMAL;
        io_object = IOOBJECT_TEMP_RELATION;
    } else {
        io_context = IOContextForStrategy((*operation).strategy);
        io_object = IOOBJECT_RELATION;
    }

    /*
     * When this IO is executed synchronously, either because the caller will
     * immediately block waiting for the IO or because IOMETHOD_SYNC is used,
     * the AIO subsystem needs to know.
     */
    if (flags & READ_BUFFERS_SYNCHRONOUSLY) != 0 {
        ioh_flags |= PGAIO_HF_SYNCHRONOUS;
    }

    if persistence == RELPERSISTENCE_TEMP as c_char {
        ioh_flags |= PGAIO_HF_REFERENCES_LOCAL;
    }

    /*
     * If zero_damaged_pages is enabled, add the READ_BUFFERS_ZERO_ON_ERROR
     * flag. The reason for that is that, hopefully, zero_damaged_pages isn't
     * set globally, but on a per-session basis. The completion callback,
     * which may be run in other processes, e.g. in IO workers, may have a
     * different value of the zero_damaged_pages GUC.
     *
     * XXX: We probably should eventually use a different flag for
     * zero_damaged_pages, so we can report different log levels / error codes
     * for zero_damaged_pages and ZERO_ON_ERROR.
     */
    if zero_damaged_pages {
        flags |= READ_BUFFERS_ZERO_ON_ERROR;
    }

    /*
     * For the same reason as with zero_damaged_pages we need to use this
     * backend's ignore_checksum_failure value.
     */
    if ignore_checksum_failure {
        flags |= READ_BUFFERS_IGNORE_CHECKSUM_FAILURES;
    }

    /*
     * To be allowed to report stats in the local completion callback we need
     * to prepare to report stats now. This ensures we can safely report the
     * checksum failure even in a critical section.
     */
    pgstat_prepare_report_checksum_failure((*(*operation).smgr).smgr_rlocator.locator.dbOid);

    /*
     * We must get an IO handle before StartBufferIO(), as pgaio_io_acquire()
     * might block, which we don't want after setting IO_IN_PROGRESS. If we
     * don't need to do the IO, we'll release the handle.
     *
     * If we need to wait for IO before we can get a handle, submit
     * already-staged IO first, so that other backends don't need to wait.
     * There wouldn't be a deadlock risk, as pgaio_io_acquire() just needs to
     * wait for already submitted IO, which doesn't require additional locks,
     * but it could still cause undesirable waits.
     *
     * A secondary benefit is that this would allow us to measure the time in
     * pgaio_io_acquire() without causing undue timer overhead in the common,
     * non-blocking, case.  However, currently the pgstats infrastructure
     * doesn't really allow that because it doesn't have an API to report
     * "accumulated" time.
     */
    ioh = pgaio_io_acquire_nb(CurrentResourceOwner, &raw mut (*operation).io_return);
    if unlikely(ioh.is_null()) {
        pgaio_submit_staged();
        ioh = pgaio_io_acquire(CurrentResourceOwner, &raw mut (*operation).io_return);
    }

    (*operation).foreign_io = false;
    pgaio_wref_clear(&raw mut (*operation).io_wref);

    /*
     * Try to start IO on the first buffer in a new run of blocks. If AIO is
     * in progress, be it in this backend or another backend, we just
     * associate the wait reference with the operation and wait in
     * WaitReadBuffers(). This turns out to be important for performance in
     * two workloads:
     *
     * 1) A read stream that has to read the same block multiple times within
     * the readahead distance. This can happen e.g. for the table accesses of
     * an index scan.
     *
     * 2) Concurrent scans by multiple backends on the same relation.
     *
     * If we were to synchronously wait for the in-progress IO, we'd not be
     * able to keep enough I/O in flight.
     *
     * If we do find there is ongoing I/O for the buffer, we set up a 1-block
     * ReadBuffersOperation that WaitReadBuffers then can wait on.
     *
     * It's possible that another backend has started IO on the buffer but not
     * yet set its wait reference. In this case, we have no choice but to wait
     * for either the wait reference to be valid or the IO to be done.
     */
    status = StartBufferIO(
        *buffers.offset(nblocks_done as isize),
        true,
        true,
        &raw mut (*operation).io_wref,
    );
    if status != BUFFER_IO_READY_FOR_IO {
        pgaio_io_release(ioh);
        *nblocks_progress = 1;
        if status == BUFFER_IO_ALREADY_DONE {
            /*
             * Someone has already completed this block, we're done.
             *
             * When IO is necessary, ->nblocks_done is updated in
             * ProcessReadBuffersResult(), but that is not called if no IO is
             * necessary. Thus update here.
             */
            /* in int, back to int16; at most operation->nblocks */
            (*operation).nblocks_done = ((*operation).nblocks_done as c_int + 1) as int16;
            Assert!((*operation).nblocks_done <= (*operation).nblocks);

            Assert!(!pgaio_wref_valid(&raw mut (*operation).io_wref));

            /*
             * Report and track this as a 'hit' for this backend, even though
             * it must have started out as a miss in PinBufferForBlock(). The
             * other backend will track this as a 'read'.
             */
            TrackBufferHit(
                io_object,
                io_context,
                (*operation).rel,
                (*operation).persistence,
                (*operation).smgr,
                (*operation).forknum,
                blocknum,
            );
            return false;
        }

        /* The IO is already in-progress */
        Assert!(status == BUFFER_IO_IN_PROGRESS);
        Assert!(pgaio_wref_valid(&raw mut (*operation).io_wref));
        (*operation).foreign_io = true;

        return true;
    }

    Assert!(*io_buffers.offset(0) == *buffers.offset(nblocks_done as isize));
    io_pages[0] = BufferGetBlock(*buffers.offset(nblocks_done as isize));
    io_buffers_len = 1;

    /*
     * NB: As little code as possible should be added between the
     * StartBufferIO() above, the further StartBufferIO()s below and the
     * smgrstartreadv(), as some of the buffers are now marked as
     * IO_IN_PROGRESS and will thus cause other backends to wait.
     */

    /*
     * How many neighboring-on-disk blocks can we scatter-read into other
     * buffers at the same time?  In this case we don't wait if we see an I/O
     * already in progress (see comment above).
     */
    {
        let mut i: c_int = nblocks_done as c_int + 1;
        while i < (*operation).nblocks as c_int {
            /* Must be consecutive block numbers. */
            Assert!(
                BufferGetBlockNumber(*buffers.offset((i - 1) as isize))
                    == BufferGetBlockNumber(*buffers.offset(i as isize)).wrapping_sub(1)
            );

            status = StartBufferIO(*buffers.offset(i as isize), true, false, null_mut());
            if status != BUFFER_IO_READY_FOR_IO {
                break;
            }

            Assert!(*io_buffers.offset(io_buffers_len as isize) == *buffers.offset(i as isize));

            /* io_pages[io_buffers_len++] = ...; io_buffers_len < nblocks <= MAX_IO_COMBINE_LIMIT */
            *io_pages.as_mut_ptr().offset(io_buffers_len as isize) =
                BufferGetBlock(*buffers.offset(i as isize));
            io_buffers_len += 1;
            i += 1;
        }
    }

    /* get a reference to wait for in WaitReadBuffers() */
    pgaio_io_get_wref(ioh, &raw mut (*operation).io_wref);

    /* provide the list of buffers to the completion callbacks */
    pgaio_io_set_handle_data_32(ioh, io_buffers as *mut uint32, io_buffers_len as uint8);

    pgaio_io_register_callbacks(
        ioh,
        if persistence == RELPERSISTENCE_TEMP as c_char {
            PGAIO_HCB_LOCAL_BUFFER_READV
        } else {
            PGAIO_HCB_SHARED_BUFFER_READV
        },
        flags as uint8,
    );

    pgaio_io_set_flag(ioh, ioh_flags);

    /* ---
     * Even though we're trying to issue IO asynchronously, track the time
     * in smgrstartreadv():
     * - if io_method == IOMETHOD_SYNC, we will always perform the IO
     *   immediately
     * - the io method might not support the IO (e.g. worker IO for a temp
     *   table)
     * ---
     */
    io_start = pgstat_prepare_io_time(track_io_timing);
    smgrstartreadv(
        ioh,
        (*operation).smgr,
        forknum,
        blocknum,
        io_pages.as_mut_ptr(),
        io_buffers_len as BlockNumber,
    );
    /* io_buffers_len * BLCKSZ: in int, converted to uint64 */
    pgstat_count_io_op_time(
        io_object,
        io_context,
        IOOP_READ,
        io_start,
        1,
        io_buffers_len.wrapping_mul(BLCKSZ) as uint64,
    );

    if persistence == RELPERSISTENCE_TEMP as c_char {
        pgBufferUsage.local_blks_read = pgBufferUsage
            .local_blks_read
            .wrapping_add(io_buffers_len as int64);
    } else {
        pgBufferUsage.shared_blks_read = pgBufferUsage
            .shared_blks_read
            .wrapping_add(io_buffers_len as int64);
    }

    /*
     * Track vacuum cost when issuing IO, not after waiting for it. Otherwise
     * we could end up issuing a lot of IO in a short timespan, despite a low
     * cost limit.
     */
    if VacuumCostActive {
        VacuumCostBalance =
            VacuumCostBalance.wrapping_add(VacuumCostPageMiss.wrapping_mul(io_buffers_len));
    }

    *nblocks_progress = io_buffers_len;

    return true;
}

/*
 * BufferAlloc -- subroutine for PinBufferForBlock.  Handles lookup of a shared
 *		buffer.  If no buffer exists already, selects a replacement victim and
 *		evicts the old page, but does NOT read in new page.
 *
 * "strategy" can be a buffer replacement strategy object, or NULL for
 * the default strategy.  The selected buffer's usage_count is advanced when
 * using the default strategy, but otherwise possibly not (see PinBuffer).
 *
 * The returned buffer is pinned and is already marked as holding the
 * desired page.  If it already did have the desired page, *foundPtr is
 * set true.  Otherwise, *foundPtr is set false.
 *
 * io_context is passed as an output parameter to avoid calling
 * IOContextForStrategy() when there is a shared buffers hit and no IO
 * statistics need be captured.
 *
 * No locks are held either at entry or exit.
 */
#[inline(always)]
unsafe fn BufferAlloc(
    smgr: SMgrRelation,
    relpersistence: c_char,
    forkNum: ForkNumber,
    blockNum: BlockNumber,
    strategy: BufferAccessStrategy,
    foundPtr: *mut bool,
    io_context: IOContext,
) -> *mut BufferDesc {
    let mut newTag: MaybeUninit<BufferTag> = MaybeUninit::uninit(); /* identity of requested block */
    let newHash: uint32; /* hash value for newTag */
    let newPartitionLock: *mut LWLock; /* buffer partition lock for it */
    let mut existing_buf_id: c_int;
    let victim_buffer: Buffer;
    let victim_buf_hdr: *mut BufferDesc;
    let victim_buf_state: uint64;
    let mut set_bits: uint64 = 0;

    /* Make sure we will have room to remember the buffer pin */
    ResourceOwnerEnlarge(CurrentResourceOwner);
    ReservePrivateRefCountEntry();

    /* create a tag so we can lookup the buffer */
    InitBufferTag(
        newTag.as_mut_ptr(),
        &raw const (*smgr).smgr_rlocator.locator,
        forkNum,
        blockNum,
    );

    /* determine its hash code and partition lock ID */
    newHash = BufTableHashCode(newTag.as_mut_ptr());
    newPartitionLock = BufMappingPartitionLock(newHash);

    /* see if the block is in the buffer pool already */
    LWLockAcquire(newPartitionLock, LW_SHARED);
    existing_buf_id = BufTableLookup(newTag.as_mut_ptr(), newHash);
    if existing_buf_id >= 0 {
        let buf: *mut BufferDesc;
        let valid: bool;

        /*
         * Found it.  Now, pin the buffer so no one can steal it from the
         * buffer pool, and check to see if the correct data has been loaded
         * into the buffer.
         */
        buf = GetBufferDescriptor(existing_buf_id as uint32);

        /*
         * PERF: ask the CPU to start loading the start of the page, its
         * header and first line pointers, while the descriptor is pinned:
         * the caller reads them as soon as this returns, and otherwise waits
         * for the descriptor's cache miss and then the page's, one after the
         * other.  19.0 has no such step.  The address comes from the buffer
         * number, as BufHdrGetBlock() computes it, without reading the
         * descriptor.  Only a hint: it reads nothing the program sees,
         * cannot fault and changes no memory.
         */
        prefetch_page_start(
            BufferBlocks.wrapping_add((existing_buf_id as Size).wrapping_mul(BLCKSZ as Size)),
        );

        valid = PinBufferInline(buf, strategy, false);

        /* Can release the mapping lock as soon as we've pinned it */
        LWLockRelease(newPartitionLock);

        *foundPtr = true;

        if !valid {
            /*
             * We can only get here if (a) someone else is still reading in
             * the page, (b) a previous read attempt failed, or (c) someone
             * called StartReadBuffers() but not yet WaitReadBuffers().
             */
            *foundPtr = false;
        }

        return buf;
    }

    /*
     * Didn't find it in the buffer pool.  We'll have to initialize a new
     * buffer.  Remember to unlock the mapping lock while doing the work.
     */
    LWLockRelease(newPartitionLock);

    /*
     * Acquire a victim buffer. Somebody else might try to do the same, we
     * don't hold any conflicting locks. If so we'll have to undo our work
     * later.
     */
    victim_buffer = GetVictimBuffer(strategy, io_context);
    victim_buf_hdr = GetBufferDescriptor((victim_buffer - 1) as uint32);

    /*
     * Try to make a hashtable entry for the buffer under its new tag. If
     * somebody else inserted another buffer for the tag, we'll release the
     * victim buffer we acquired and use the already inserted one.
     */
    LWLockAcquire(newPartitionLock, LW_EXCLUSIVE);
    existing_buf_id = BufTableInsert(newTag.as_mut_ptr(), newHash, (*victim_buf_hdr).buf_id);
    if existing_buf_id >= 0 {
        let existing_buf_hdr: *mut BufferDesc;
        let valid: bool;

        /*
         * Got a collision. Someone has already done what we were about to do.
         * We'll just handle this as if it were found in the buffer pool in
         * the first place.  First, give up the buffer we were planning to
         * use.
         *
         * We could do this after releasing the partition lock, but then we'd
         * have to call ResourceOwnerEnlarge() & ReservePrivateRefCountEntry()
         * before acquiring the lock, for the rare case of such a collision.
         */
        UnpinBuffer(victim_buf_hdr);

        /* remaining code should match code at top of routine */

        existing_buf_hdr = GetBufferDescriptor(existing_buf_id as uint32);

        valid = PinBuffer(existing_buf_hdr, strategy, false);

        /* Can release the mapping lock as soon as we've pinned it */
        LWLockRelease(newPartitionLock);

        *foundPtr = true;

        if !valid {
            /*
             * We can only get here if (a) someone else is still reading in
             * the page, (b) a previous read attempt failed, or (c) someone
             * called StartReadBuffers() but not yet WaitReadBuffers().
             */
            *foundPtr = false;
        }

        return existing_buf_hdr;
    }

    /*
     * Need to lock the buffer header too in order to change its tag.
     */
    victim_buf_state = LockBufHdr(victim_buf_hdr);

    /* some sanity checks while we hold the buffer header lock */
    Assert!(BUF_STATE_GET_REFCOUNT(victim_buf_state) == 1);
    Assert!((victim_buf_state & (BM_TAG_VALID | BM_VALID | BM_DIRTY | BM_IO_IN_PROGRESS)) == 0);

    (*victim_buf_hdr).tag = *newTag.as_ptr();

    /*
     * Make sure BM_PERMANENT is set for buffers that must be written at every
     * checkpoint.  Unlogged buffers only need to be written at shutdown
     * checkpoints, except for their "init" forks, which need to be treated
     * just like permanent relations.
     */
    set_bits |= BM_TAG_VALID | BUF_USAGECOUNT_ONE;
    if relpersistence == RELPERSISTENCE_PERMANENT as c_char || forkNum == INIT_FORKNUM {
        set_bits |= BM_PERMANENT;
    }

    UnlockBufHdrExt(victim_buf_hdr, victim_buf_state, set_bits, 0, 0);

    LWLockRelease(newPartitionLock);

    /*
     * Buffer contents are currently invalid.
     */
    *foundPtr = false;

    return victim_buf_hdr;
}

/*
 * InvalidateBuffer -- mark a shared buffer invalid.
 *
 * The buffer header spinlock must be held at entry.  We drop it before
 * returning.  (This is sane because the caller must have locked the
 * buffer in order to be sure it should be dropped.)
 *
 * This is used only in contexts such as dropping a relation.  We assume
 * that no other backend could possibly be interested in using the page,
 * so the only reason the buffer might be pinned is if someone else is
 * trying to write it out.  We have to let them finish before we can
 * reclaim the buffer.
 *
 * The buffer could get reclaimed by someone else while we are waiting
 * to acquire the necessary locks; if so, don't mess it up.
 */
unsafe fn InvalidateBuffer(buf: *mut BufferDesc) {
    pg_func!(InvalidateBuffer);
    let mut oldTag: BufferTag;
    let oldHash: uint32; /* hash value for oldTag */
    let oldPartitionLock: *mut LWLock; /* buffer partition lock for it */
    let oldFlags: uint32;
    let mut buf_state: uint64;

    /* Save the original buffer tag before dropping the spinlock */
    oldTag = (*buf).tag;

    UnlockBufHdr(buf);

    /*
     * Need to compute the old tag's hashcode and partition lock ID. XXX is it
     * worth storing the hashcode in BufferDesc so we need not recompute it
     * here?  Probably not.
     */
    oldHash = BufTableHashCode(&raw mut oldTag);
    oldPartitionLock = BufMappingPartitionLock(oldHash);

    'retry: loop {
        /*
         * Acquire exclusive mapping lock in preparation for changing the buffer's
         * association.
         */
        LWLockAcquire(oldPartitionLock, LW_EXCLUSIVE);

        /* Re-lock the buffer header */
        buf_state = LockBufHdr(buf);

        /* If it's changed while we were waiting for lock, do nothing */
        if !BufferTagsEqual(&raw const (*buf).tag, &raw const oldTag) {
            UnlockBufHdr(buf);
            LWLockRelease(oldPartitionLock);
            return;
        }

        /*
         * We assume the reason for it to be pinned is that either we were
         * asynchronously reading the page in before erroring out or someone else
         * is flushing the page out.  Wait for the IO to finish.  (This could be
         * an infinite loop if the refcount is messed up... it would be nice to
         * time out after awhile, but there seems no way to be sure how many loops
         * may be needed.  Note that if the other guy has pinned the buffer but
         * not yet done StartBufferIO, WaitIO will fall through and we'll
         * effectively be busy-looping here.)
         */
        if BUF_STATE_GET_REFCOUNT(buf_state) != 0 {
            UnlockBufHdr(buf);
            LWLockRelease(oldPartitionLock);
            /* safety check: should definitely not be our *own* pin */
            if GetPrivateRefCount(BufferDescriptorGetBuffer(buf)) > 0 {
                elog!(ERROR, "buffer is pinned in InvalidateBuffer");
            }
            WaitIO(buf);
            continue 'retry; /* goto retry */
        }

        break;
    }

    /*
     * An invalidated buffer should not have any backends waiting to lock the
     * buffer, therefore BM_LOCK_WAKE_IN_PROGRESS should not be set.
     */
    Assert!((buf_state & BM_LOCK_WAKE_IN_PROGRESS) == 0);

    /*
     * Clear out the buffer's tag and flags.  We must do this to ensure that
     * linear scans of the buffer array don't think the buffer is valid.
     */
    /* buf_state & BUF_FLAG_MASK, a uint64, truncated to the uint32 */
    oldFlags = (buf_state & BUF_FLAG_MASK) as uint32;
    ClearBufferTag(&raw mut (*buf).tag);

    UnlockBufHdrExt(buf, buf_state, 0, BUF_FLAG_MASK | BUF_USAGECOUNT_MASK, 0);

    /*
     * Remove the buffer from the lookup hashtable, if it was in there.
     */
    if (oldFlags as uint64 & BM_TAG_VALID) != 0 {
        BufTableDelete(&raw mut oldTag, oldHash);
    }

    /*
     * Done with mapping lock.
     */
    LWLockRelease(oldPartitionLock);
}

/*
 * Helper routine for GetVictimBuffer()
 *
 * Needs to be called on a buffer with a valid tag, pinned, but without the
 * buffer header spinlock held.
 *
 * Returns true if the buffer can be reused, in which case the buffer is only
 * pinned by this backend and marked as invalid, false otherwise.
 */
unsafe fn InvalidateVictimBuffer(buf_hdr: *mut BufferDesc) -> bool {
    let mut buf_state: uint64;
    let hash: uint32;
    let partition_lock: *mut LWLock;
    let mut tag: BufferTag;

    Assert!(GetPrivateRefCount(BufferDescriptorGetBuffer(buf_hdr)) == 1);

    /* have buffer pinned, so it's safe to read tag without lock */
    tag = (*buf_hdr).tag;

    hash = BufTableHashCode(&raw mut tag);
    partition_lock = BufMappingPartitionLock(hash);

    LWLockAcquire(partition_lock, LW_EXCLUSIVE);

    /* lock the buffer header */
    buf_state = LockBufHdr(buf_hdr);

    /*
     * We have the buffer pinned nobody else should have been able to unset
     * this concurrently.
     */
    Assert!((buf_state & BM_TAG_VALID) != 0);
    Assert!(BUF_STATE_GET_REFCOUNT(buf_state) > 0);
    Assert!(BufferTagsEqual(&raw const (*buf_hdr).tag, &raw const tag));

    /*
     * If somebody else pinned the buffer since, or even worse, dirtied it,
     * give up on this buffer: It's clearly in use.
     */
    if BUF_STATE_GET_REFCOUNT(buf_state) != 1 || (buf_state & BM_DIRTY) != 0 {
        Assert!(BUF_STATE_GET_REFCOUNT(buf_state) > 0);

        UnlockBufHdr(buf_hdr);
        LWLockRelease(partition_lock);

        return false;
    }

    /*
     * An invalidated buffer should not have any backends waiting to lock the
     * buffer, therefore BM_LOCK_WAKE_IN_PROGRESS should not be set.
     */
    Assert!((buf_state & BM_LOCK_WAKE_IN_PROGRESS) == 0);

    /*
     * Clear out the buffer's tag and flags and usagecount.  This is not
     * strictly required, as BM_TAG_VALID/BM_VALID needs to be checked before
     * doing anything with the buffer. But currently it's beneficial, as the
     * cheaper pre-check for several linear scans of shared buffers use the
     * tag (see e.g. FlushDatabaseBuffers()).
     */
    ClearBufferTag(&raw mut (*buf_hdr).tag);
    UnlockBufHdrExt(
        buf_hdr,
        buf_state,
        0,
        BUF_FLAG_MASK | BUF_USAGECOUNT_MASK,
        0,
    );

    Assert!(BUF_STATE_GET_REFCOUNT(buf_state) > 0);

    /* finally delete buffer from the buffer mapping table */
    BufTableDelete(&raw mut tag, hash);

    LWLockRelease(partition_lock);

    buf_state = pg_atomic_read_u64(&raw mut (*buf_hdr).state);
    Assert!((buf_state & (BM_DIRTY | BM_VALID | BM_TAG_VALID)) == 0);
    Assert!(BUF_STATE_GET_REFCOUNT(buf_state) > 0);
    Assert!(BUF_STATE_GET_REFCOUNT(pg_atomic_read_u64(&raw mut (*buf_hdr).state)) > 0);

    return true;
}

unsafe fn GetVictimBuffer(strategy: BufferAccessStrategy, io_context: IOContext) -> Buffer {
    let mut buf_hdr: *mut BufferDesc;
    let mut buf: Buffer;
    let mut buf_state: uint64 = 0; /* uninitialized in the C */
    let mut from_ring: bool = false; /* uninitialized in the C */

    /*
     * Ensure, before we pin a victim buffer, that there's a free refcount
     * entry and resource owner slot for the pin.
     */
    ReservePrivateRefCountEntry();
    ResourceOwnerEnlarge(CurrentResourceOwner);

    /* we return here if a prospective victim buffer gets used concurrently */
    'again: loop {
        /*
         * Select a victim buffer.  The buffer is returned pinned and owned by
         * this backend.
         */
        buf_hdr = StrategyGetBuffer(strategy, &raw mut buf_state, &raw mut from_ring);
        buf = BufferDescriptorGetBuffer(buf_hdr);

        /*
         * We shouldn't have any other pins for this buffer.
         */
        CheckBufferIsPinnedOnce(buf);

        /*
         * If the buffer was dirty, try to write it out.  There is a race
         * condition here, another backend could dirty the buffer between
         * StrategyGetBuffer() checking that it is not in use and invalidating the
         * buffer below. That's addressed by InvalidateVictimBuffer() verifying
         * that the buffer is not dirty.
         */
        if (buf_state & BM_DIRTY) != 0 {
            Assert!((buf_state & BM_TAG_VALID) != 0);
            Assert!((buf_state & BM_VALID) != 0);

            /*
             * We need a share-exclusive lock on the buffer contents to write it
             * out (else we might write invalid data, eg because someone else is
             * compacting the page contents while we write).  We must use a
             * conditional lock acquisition here to avoid deadlock.  Even though
             * the buffer was not pinned (and therefore surely not locked) when
             * StrategyGetBuffer returned it, someone else could have pinned and
             * (share-)exclusive-locked it by the time we get here. If we try to
             * get the lock unconditionally, we'd block waiting for them; if they
             * later block waiting for us, deadlock ensues. (This has been
             * observed to happen when two backends are both trying to split btree
             * index pages, and the second one just happens to be trying to split
             * the page the first one got from StrategyGetBuffer.)
             */
            if !BufferLockConditional(buf, buf_hdr, BUFFER_LOCK_SHARE_EXCLUSIVE) {
                /*
                 * Someone else has locked the buffer, so give it up and loop back
                 * to get another one.
                 */
                UnpinBuffer(buf_hdr);
                continue 'again; /* goto again */
            }

            /*
             * If using a nondefault strategy, and this victim came from the
             * strategy ring, let the strategy decide whether to reject it when
             * reusing it would require a WAL flush.  This only applies to
             * permanent buffers; unlogged buffers can have fake LSNs, so
             * XLogNeedsFlush() is not meaningful for them.
             *
             * We need to hold the content lock in at least share-exclusive mode
             * to safely inspect the page LSN, so this couldn't have been done
             * inside StrategyGetBuffer().
             */
            if !strategy.is_null()
                && from_ring
                && (buf_state & BM_PERMANENT) != 0
                && XLogNeedsFlush(BufferGetLSN(buf_hdr))
                && StrategyRejectBuffer(strategy, buf_hdr, from_ring)
            {
                UnlockReleaseBuffer(buf);
                continue 'again; /* goto again */
            }

            /* OK, do the I/O */
            FlushBuffer(buf_hdr, null_mut(), IOOBJECT_RELATION, io_context);
            LockBuffer(buf, BUFFER_LOCK_UNLOCK);

            ScheduleBufferTagForWriteback(
                &raw mut BackendWritebackContext,
                io_context,
                &raw mut (*buf_hdr).tag,
            );
        }

        if (buf_state & BM_VALID) != 0 {
            /*
             * When a BufferAccessStrategy is in use, blocks evicted from shared
             * buffers are counted as IOOP_EVICT in the corresponding context
             * (e.g. IOCONTEXT_BULKWRITE). Shared buffers are evicted by a
             * strategy in two cases: 1) while initially claiming buffers for the
             * strategy ring 2) to replace an existing strategy ring buffer
             * because it is pinned or in use and cannot be reused.
             *
             * Blocks evicted from buffers already in the strategy ring are
             * counted as IOOP_REUSE in the corresponding strategy context.
             *
             * At this point, we can accurately count evictions and reuses,
             * because we have successfully claimed the valid buffer. Previously,
             * we may have been forced to release the buffer due to concurrent
             * pinners or erroring out.
             */
            pgstat_count_io_op(
                IOOBJECT_RELATION,
                io_context,
                if from_ring { IOOP_REUSE } else { IOOP_EVICT },
                1,
                0,
            );
        }

        /*
         * If the buffer has an entry in the buffer mapping table, delete it. This
         * can fail because another backend could have pinned or dirtied the
         * buffer.
         */
        if (buf_state & BM_TAG_VALID) != 0 && !InvalidateVictimBuffer(buf_hdr) {
            UnpinBuffer(buf_hdr);
            continue 'again; /* goto again */
        }

        break;
    }

    /* a final set of sanity checks */
    if ASSERT_CHECKING {
        buf_state = pg_atomic_read_u64(&raw mut (*buf_hdr).state);

        Assert!(BUF_STATE_GET_REFCOUNT(buf_state) == 1);
        Assert!((buf_state & (BM_TAG_VALID | BM_VALID | BM_DIRTY)) == 0);

        CheckBufferIsPinnedOnce(buf);
    }

    return buf;
}

/*
 * Return the maximum number of buffers that a backend should try to pin once,
 * to avoid exceeding its fair share.  This is the highest value that
 * GetAdditionalPinLimit() could ever return.  Note that it may be zero on a
 * system with a very small buffer pool relative to max_connections.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetPinLimit() -> uint32 {
    return MaxProportionalPins;
}

/*
 * Return the maximum number of additional buffers that this backend should
 * pin if it wants to stay under the per-backend limit, considering the number
 * of buffers it has already pinned.  Unlike LimitAdditionalPins(), the limit
 * return by this function can be zero.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetAdditionalPinLimit() -> uint32 {
    let estimated_pins_held: uint32;

    /*
     * We get the number of "overflowed" pins for free, but don't know the
     * number of pins in PrivateRefCountArray.  The cost of calculating that
     * exactly doesn't seem worth it, so just assume the max.
     */
    /* in int32, converted to uint32 */
    estimated_pins_held = PrivateRefCountOverflowed.wrapping_add(REFCOUNT_ARRAY_ENTRIES) as uint32;

    /* Is this backend already holding more than its fair share? */
    if estimated_pins_held > MaxProportionalPins {
        return 0;
    }

    return MaxProportionalPins - estimated_pins_held;
}

/*
 * Limit the number of pins a batch operation may additionally acquire, to
 * avoid running out of pinnable buffers.
 *
 * One additional pin is always allowed, on the assumption that the operation
 * requires at least one to make progress.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LimitAdditionalPins(additional_pins: *mut uint32) {
    let mut limit: uint32;

    if *additional_pins <= 1 {
        return;
    }

    limit = GetAdditionalPinLimit();
    /* Max(limit, 1): the 1 is converted to uint32 */
    limit = Max(limit, 1 as uint32);
    if limit < *additional_pins {
        *additional_pins = limit;
    }
}

/*
 * Logic shared between ExtendBufferedRelBy(), ExtendBufferedRelTo(). Just to
 * avoid duplicating the tracing and relpersistence related logic.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn ExtendBufferedRelCommon(
    bmr: BufferManagerRelation,
    fork: ForkNumber,
    strategy: BufferAccessStrategy,
    flags: uint32,
    mut extend_by: uint32,
    extend_upto: BlockNumber,
    buffers: *mut Buffer,
    extended_by: *mut uint32,
) -> BlockNumber {
    pg_func!(ExtendBufferedRelCommon);
    let first_block: BlockNumber;

    /*
     * TRACE_POSTGRESQL_BUFFER_EXTEND_START(fork,
     * 									 BMR_GET_SMGR(bmr)->smgr_rlocator.locator.spcOid,
     * 									 BMR_GET_SMGR(bmr)->smgr_rlocator.locator.dbOid,
     * 									 BMR_GET_SMGR(bmr)->smgr_rlocator.locator.relNumber,
     * 									 BMR_GET_SMGR(bmr)->smgr_rlocator.backend,
     * 									 extend_by);
     */

    if bmr.relpersistence == RELPERSISTENCE_TEMP as c_char {
        /*
         * Reject attempts to extend non-local temporary relations; we have no
         * ability to transfer about-to-be-created local buffers into the
         * owning session's local buffers.  This is the canonical place for
         * the check, covering any attempt to extend a non-local temporary
         * relation.
         */
        if !bmr.rel.is_null() && RELATION_IS_OTHER_TEMP(bmr.rel) {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("cannot access temporary tables of other sessions")
            );
        }

        first_block = ExtendBufferedRelLocal(
            bmr,
            fork,
            flags,
            extend_by,
            extend_upto,
            buffers,
            &raw mut extend_by,
        );
    } else {
        first_block = ExtendBufferedRelShared(
            bmr,
            fork,
            strategy,
            flags,
            extend_by,
            extend_upto,
            buffers,
            &raw mut extend_by,
        );
    }
    *extended_by = extend_by;

    /*
     * TRACE_POSTGRESQL_BUFFER_EXTEND_DONE(fork,
     * 									BMR_GET_SMGR(bmr)->smgr_rlocator.locator.spcOid,
     * 									BMR_GET_SMGR(bmr)->smgr_rlocator.locator.dbOid,
     * 									BMR_GET_SMGR(bmr)->smgr_rlocator.locator.relNumber,
     * 									BMR_GET_SMGR(bmr)->smgr_rlocator.backend,
     * 									*extended_by,
     * 									first_block);
     */

    return first_block;
}

/*
 * Implementation of ExtendBufferedRelBy() and ExtendBufferedRelTo() for
 * shared buffers.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn ExtendBufferedRelShared(
    bmr: BufferManagerRelation,
    fork: ForkNumber,
    strategy: BufferAccessStrategy,
    flags: uint32,
    mut extend_by: uint32,
    extend_upto: BlockNumber,
    buffers: *mut Buffer,
    extended_by: *mut uint32,
) -> BlockNumber {
    pg_func!(ExtendBufferedRelShared);
    let first_block: BlockNumber;
    let io_context: IOContext = IOContextForStrategy(strategy);
    let io_start: instr_time;

    LimitAdditionalPins(&raw mut extend_by);

    /*
     * Acquire victim buffers for extension without holding extension lock.
     * Writing out victim buffers is the most expensive part of extending the
     * relation, particularly when doing so requires WAL flushes. Zeroing out
     * the buffers is also quite expensive, so do that before holding the
     * extension lock as well.
     *
     * These pages are pinned by us and not valid. While we hold the pin they
     * can't be acquired as victim buffers by another backend.
     */
    {
        let mut i: uint32 = 0;
        while i < extend_by {
            let buf_block: Block;

            *buffers.add(i as usize) = GetVictimBuffer(strategy, io_context);
            buf_block = BufHdrGetBlock(GetBufferDescriptor(
                (*buffers.add(i as usize) - 1) as uint32,
            ));

            /* new buffers are zero-filled */
            MemSet(buf_block, 0, BLCKSZ as Size);
            i += 1;
        }
    }

    /*
     * Lock relation against concurrent extensions, unless requested not to.
     *
     * We use the same extension lock for all forks. That's unnecessarily
     * restrictive, but currently extensions for forks don't happen often
     * enough to make it worth locking more granularly.
     *
     * Note that another backend might have extended the relation by the time
     * we get the lock.
     */
    if (flags & EB_SKIP_EXTENSION_LOCK) == 0 {
        LockRelationForExtension(bmr.rel, ExclusiveLock as LOCKMODE);
    }

    /*
     * If requested, invalidate size cache, so that smgrnblocks asks the
     * kernel.
     */
    if (flags & EB_CLEAR_SIZE_CACHE) != 0 {
        *smgr_cached_nblocks_at(BMR_GET_SMGR(bmr), fork) = InvalidBlockNumber;
    }

    first_block = smgrnblocks(BMR_GET_SMGR(bmr), fork);

    /*
     * Now that we have the accurate relation size, check if the caller wants
     * us to extend to only up to a specific size. If there were concurrent
     * extensions, we might have acquired too many buffers and need to release
     * them.
     */
    if extend_upto != InvalidBlockNumber {
        let orig_extend_by: uint32 = extend_by;

        if first_block > extend_upto {
            extend_by = 0;
        } else if first_block as uint64 + extend_by as uint64 > extend_upto as uint64 {
            extend_by = extend_upto.wrapping_sub(first_block);
        }

        {
            let mut i: uint32 = extend_by;
            while i < orig_extend_by {
                let buf_hdr: *mut BufferDesc =
                    GetBufferDescriptor((*buffers.add(i as usize) - 1) as uint32);

                UnpinBuffer(buf_hdr);
                i += 1;
            }
        }

        if extend_by == 0 {
            if (flags & EB_SKIP_EXTENSION_LOCK) == 0 {
                UnlockRelationForExtension(bmr.rel, ExclusiveLock as LOCKMODE);
            }
            *extended_by = extend_by;
            return first_block;
        }
    }

    /* Fail if relation is already at maximum possible length */
    if first_block as uint64 + extend_by as uint64 >= MaxBlockNumber as uint64 {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "cannot extend relation %s beyond %u blocks",
                relpath((*BMR_GET_SMGR(bmr)).smgr_rlocator, fork)
                    .str_
                    .as_ptr(),
                MaxBlockNumber
            )
        );
    }

    /*
     * Insert buffers into buffer table, mark as IO_IN_PROGRESS.
     *
     * This needs to happen before we extend the relation, because as soon as
     * we do, other backends can start to read in those pages.
     */
    {
        let mut i: uint32 = 0;
        while i < extend_by {
            let victim_buf: Buffer = *buffers.add(i as usize);
            let victim_buf_hdr: *mut BufferDesc = GetBufferDescriptor((victim_buf - 1) as uint32);
            let mut tag: MaybeUninit<BufferTag> = MaybeUninit::uninit();
            let hash: uint32;
            let partition_lock: *mut LWLock;
            let existing_id: c_int;

            /* in case we need to pin an existing buffer below */
            ResourceOwnerEnlarge(CurrentResourceOwner);
            ReservePrivateRefCountEntry();

            InitBufferTag(
                tag.as_mut_ptr(),
                &raw const (*BMR_GET_SMGR(bmr)).smgr_rlocator.locator,
                fork,
                first_block.wrapping_add(i),
            );
            hash = BufTableHashCode(tag.as_mut_ptr());
            partition_lock = BufMappingPartitionLock(hash);

            LWLockAcquire(partition_lock, LW_EXCLUSIVE);

            existing_id = BufTableInsert(tag.as_mut_ptr(), hash, (*victim_buf_hdr).buf_id);

            /*
             * We get here only in the corner case where we are trying to extend
             * the relation but we found a pre-existing buffer. This can happen
             * because a prior attempt at extending the relation failed, and
             * because mdread doesn't complain about reads beyond EOF (when
             * zero_damaged_pages is ON) and so a previous attempt to read a block
             * beyond EOF could have left a "valid" zero-filled buffer.
             *
             * This has also been observed when relation was overwritten by
             * external process. Since the legitimate cases should always have
             * left a zero-filled buffer, complain if not PageIsNew.
             */
            if existing_id >= 0 {
                let existing_hdr: *mut BufferDesc = GetBufferDescriptor(existing_id as uint32);
                let buf_block: Block;
                let valid: bool;

                /*
                 * Pin the existing buffer before releasing the partition lock,
                 * preventing it from being evicted.
                 */
                valid = PinBuffer(existing_hdr, strategy, false);

                LWLockRelease(partition_lock);
                UnpinBuffer(victim_buf_hdr);

                *buffers.add(i as usize) = BufferDescriptorGetBuffer(existing_hdr);
                buf_block = BufHdrGetBlock(existing_hdr);

                if valid && !PageIsNew(buf_block as *const PageData) {
                    ereport!(
                        ERROR,
                        errmsg!(
                            "unexpected data beyond EOF in block %u of relation \"%s\"",
                            (*existing_hdr).tag.blockNum,
                            relpath((*BMR_GET_SMGR(bmr)).smgr_rlocator, fork)
                                .str_
                                .as_ptr()
                        )
                    );
                }

                /*
                 * We *must* do smgr[zero]extend before succeeding, else the page
                 * will not be reserved by the kernel, and the next P_NEW call
                 * will decide to return the same page.  Clear the BM_VALID bit,
                 * do StartSharedBufferIO() and proceed.
                 *
                 * Loop to handle the very small possibility that someone re-sets
                 * BM_VALID between our clearing it and StartSharedBufferIO
                 * inspecting it.
                 */
                loop {
                    let sbres: StartBufferIOResult;

                    pg_atomic_fetch_and_u64(&raw mut (*existing_hdr).state, !BM_VALID);

                    sbres = StartSharedBufferIO(existing_hdr, true, true, null_mut());

                    if sbres != BUFFER_IO_ALREADY_DONE {
                        break;
                    }
                }
            } else {
                let buf_state: uint64;
                let mut set_bits: uint64 = 0;

                buf_state = LockBufHdr(victim_buf_hdr);

                /* some sanity checks while we hold the buffer header lock */
                Assert!((buf_state & (BM_VALID | BM_TAG_VALID | BM_DIRTY)) == 0);
                Assert!(BUF_STATE_GET_REFCOUNT(buf_state) == 1);

                (*victim_buf_hdr).tag = *tag.as_ptr();

                set_bits |= BM_TAG_VALID | BUF_USAGECOUNT_ONE;
                if bmr.relpersistence == RELPERSISTENCE_PERMANENT as c_char || fork == INIT_FORKNUM
                {
                    set_bits |= BM_PERMANENT;
                }

                UnlockBufHdrExt(victim_buf_hdr, buf_state, set_bits, 0, 0);

                LWLockRelease(partition_lock);

                /* XXX: could combine the locked operations in it with the above */
                StartSharedBufferIO(victim_buf_hdr, true, true, null_mut());
            }
            i += 1;
        }
    }

    io_start = pgstat_prepare_io_time(track_io_timing);

    /*
     * Note: if smgrzeroextend fails, we will end up with buffers that are
     * allocated but not marked BM_VALID.  The next relation extension will
     * still select the same block number (because the relation didn't get any
     * longer on disk) and so future attempts to extend the relation will find
     * the same buffers (if they have not been recycled) but come right back
     * here to try smgrzeroextend again.
     *
     * We don't need to set checksum for all-zero pages.
     */
    smgrzeroextend(
        BMR_GET_SMGR(bmr),
        fork,
        first_block,
        extend_by as c_int,
        false,
    );

    /*
     * Release the file-extension lock; it's now OK for someone else to extend
     * the relation some more.
     *
     * We remove IO_IN_PROGRESS after this, as waking up waiting backends can
     * take noticeable time.
     */
    if (flags & EB_SKIP_EXTENSION_LOCK) == 0 {
        UnlockRelationForExtension(bmr.rel, ExclusiveLock as LOCKMODE);
    }

    /* extend_by * BLCKSZ: in uint32, converted to uint64 */
    pgstat_count_io_op_time(
        IOOBJECT_RELATION,
        io_context,
        IOOP_EXTEND,
        io_start,
        1,
        extend_by.wrapping_mul(BLCKSZ as uint32) as uint64,
    );

    /* Set BM_VALID, terminate IO, and wake up any waiters */
    {
        let mut i: uint32 = 0;
        while i < extend_by {
            let buf: Buffer = *buffers.add(i as usize);
            let buf_hdr: *mut BufferDesc = GetBufferDescriptor((buf - 1) as uint32);
            let mut lock: bool = false;

            if (flags & EB_LOCK_FIRST) != 0 && i == 0 {
                lock = true;
            } else if (flags & EB_LOCK_TARGET) != 0 {
                Assert!(extend_upto != InvalidBlockNumber);
                if first_block.wrapping_add(i).wrapping_add(1) == extend_upto {
                    lock = true;
                }
            }

            if lock {
                LockBuffer(buf, BUFFER_LOCK_EXCLUSIVE);
            }

            TerminateBufferIO(buf_hdr, false, BM_VALID, true, false);
            i += 1;
        }
    }

    pgBufferUsage.shared_blks_written = pgBufferUsage
        .shared_blks_written
        .wrapping_add(extend_by as int64);

    *extended_by = extend_by;

    return first_block;
}

/*
 * BufferIsLockedByMe
 *
 *      Checks if this backend has the buffer locked in any mode.
 *
 * Buffer must be pinned.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufferIsLockedByMe(buffer: Buffer) -> bool {
    let bufHdr: *mut BufferDesc;

    Assert!(BufferIsPinned(buffer));

    if BufferIsLocal(buffer) {
        /* Content locks are not maintained for local buffers. */
        return true;
    } else {
        bufHdr = GetBufferDescriptor((buffer - 1) as uint32);
        return BufferLockHeldByMe(bufHdr);
    }
}

/*
 * BufferIsLockedByMeInMode
 *
 *      Checks if this backend has the buffer locked in the specified mode.
 *
 * Buffer must be pinned.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufferIsLockedByMeInMode(buffer: Buffer, mode: BufferLockMode) -> bool {
    let bufHdr: *mut BufferDesc;

    Assert!(BufferIsPinned(buffer));

    if BufferIsLocal(buffer) {
        /* Content locks are not maintained for local buffers. */
        return true;
    } else {
        bufHdr = GetBufferDescriptor((buffer - 1) as uint32);
        return BufferLockHeldByMeInMode(bufHdr, mode);
    }
}

/*
 * BufferIsDirty
 *
 *		Checks if buffer is already dirty.
 *
 * Buffer must be pinned and [share-]exclusive-locked.  (Without such a lock,
 * the result may be stale before it's returned.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufferIsDirty(buffer: Buffer) -> bool {
    let bufHdr: *mut BufferDesc;

    Assert!(BufferIsPinned(buffer));

    if BufferIsLocal(buffer) {
        /* -buffer - 1, in int; buffer is negative here */
        let bufid: c_int = buffer.wrapping_neg().wrapping_sub(1);

        bufHdr = GetLocalBufferDescriptor(bufid as uint32);
        /* Content locks are not maintained for local buffers. */
    } else {
        bufHdr = GetBufferDescriptor((buffer - 1) as uint32);
        Assert!(
            BufferIsLockedByMeInMode(buffer, BUFFER_LOCK_SHARE_EXCLUSIVE)
                || BufferIsLockedByMeInMode(buffer, BUFFER_LOCK_EXCLUSIVE)
        );
    }

    /* the uint64 result of the & converted to bool */
    return (pg_atomic_read_u64(&raw mut (*bufHdr).state) & BM_DIRTY) != 0;
}

/*
 * MarkBufferDirty
 *
 *		Marks buffer contents as dirty (actual write happens later).
 *
 * Buffer must be pinned and exclusive-locked.  (If caller does not hold
 * exclusive lock, then somebody could be in process of writing the buffer,
 * leading to risk of bad data written to disk.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MarkBufferDirty(buffer: Buffer) {
    pg_func!(MarkBufferDirty);

    let bufHdr: *mut BufferDesc;
    let mut buf_state: uint64;
    let mut old_buf_state: uint64;

    if !BufferIsValid(buffer) {
        elog!(ERROR, "bad buffer ID: %d", buffer);
    }

    if BufferIsLocal(buffer) {
        MarkLocalBufferDirty(buffer);
        return;
    }

    bufHdr = GetBufferDescriptor((buffer - 1) as uint32);

    Assert!(BufferIsPinned(buffer));
    Assert!(BufferIsLockedByMeInMode(buffer, BUFFER_LOCK_EXCLUSIVE));

    /*
     * NB: We have to wait for the buffer header spinlock to be not held, as
     * TerminateBufferIO() relies on the spinlock.
     */
    old_buf_state = pg_atomic_read_u64(&raw mut (*bufHdr).state);
    loop {
        if (old_buf_state & BM_LOCKED) != 0 {
            old_buf_state = WaitBufHdrUnlocked(bufHdr);
        }

        buf_state = old_buf_state;

        Assert!(BUF_STATE_GET_REFCOUNT(buf_state) > 0);
        buf_state |= BM_DIRTY;

        if pg_atomic_compare_exchange_u64(
            &raw mut (*bufHdr).state,
            &raw mut old_buf_state,
            buf_state,
        ) {
            break;
        }
    }

    /*
     * If the buffer was not dirty already, do vacuum accounting.
     */
    if (old_buf_state & BM_DIRTY) == 0 {
        pgBufferUsage.shared_blks_dirtied = pgBufferUsage.shared_blks_dirtied.wrapping_add(1);
        if VacuumCostActive {
            VacuumCostBalance = VacuumCostBalance.wrapping_add(VacuumCostPageDirty);
        }
    }
}

/*
 * ReleaseAndReadBuffer -- combine ReleaseBuffer() and ReadBuffer()
 *
 * Formerly, this saved one cycle of acquiring/releasing the BufMgrLock
 * compared to calling the two routines separately.  Now it's mainly just
 * a convenience function.  However, if the passed buffer is valid and
 * already contains the desired block, we just return it as-is; and that
 * does save considerable work compared to a full release and reacquire.
 *
 * Note: it is OK to pass buffer == InvalidBuffer, indicating that no old
 * buffer actually needs to be released.  This case is the same as ReadBuffer,
 * but can save some tests in the caller.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReleaseAndReadBuffer(
    buffer: Buffer,
    relation: Relation,
    blockNum: BlockNumber,
) -> Buffer {
    let forkNum: ForkNumber = MAIN_FORKNUM;
    let bufHdr: *mut BufferDesc;

    if BufferIsValid(buffer) {
        Assert!(BufferIsPinned(buffer));
        if BufferIsLocal(buffer) {
            bufHdr = GetLocalBufferDescriptor(buffer.wrapping_neg().wrapping_sub(1) as uint32);
            if (*bufHdr).tag.blockNum == blockNum
                && BufTagMatchesRelFileLocator(
                    &raw const (*bufHdr).tag,
                    &raw const (*relation).rd_locator,
                )
                && BufTagGetForkNum(&raw const (*bufHdr).tag) == forkNum
            {
                return buffer;
            }
            UnpinLocalBuffer(buffer);
        } else {
            bufHdr = GetBufferDescriptor((buffer - 1) as uint32);
            /* we have pin, so it's ok to examine tag without spinlock */
            if (*bufHdr).tag.blockNum == blockNum
                && BufTagMatchesRelFileLocator(
                    &raw const (*bufHdr).tag,
                    &raw const (*relation).rd_locator,
                )
                && BufTagGetForkNum(&raw const (*bufHdr).tag) == forkNum
            {
                return buffer;
            }
            UnpinBuffer(bufHdr);
        }
    }

    return ReadBuffer(relation, blockNum);
}

/*
 * PinBuffer -- make buffer unavailable for replacement.
 *
 * For the default access strategy, the buffer's usage_count is incremented
 * when we first pin it; for other strategies we just make sure the usage_count
 * isn't zero.  (The idea of the latter is that we don't want synchronized
 * heap scans to inflate the count, but we need it to not be zero to discourage
 * other backends from stealing buffers from our ring.  As long as we cycle
 * through the ring faster than the global clock-sweep cycles, buffers in
 * our ring won't be chosen as victims for replacement by other backends.)
 *
 * This should be applied only to shared buffers, never local ones.
 *
 * Since buffers are pinned/unpinned very frequently, pin buffers without
 * taking the buffer header lock; instead update the state variable in loop of
 * CAS operations. Hopefully it's just a single CAS.
 *
 * Note that ResourceOwnerEnlarge() and ReservePrivateRefCountEntry()
 * must have been done already.
 *
 * Returns true if buffer is BM_VALID, else false.  This provision allows
 * some callers to avoid an extra spinlock cycle.  If skip_if_not_valid is
 * true, then a false return value also indicates that the buffer was
 * (recently) invalid and has not been pinned.
 */
unsafe fn PinBuffer(
    buf: *mut BufferDesc,
    strategy: BufferAccessStrategy,
    skip_if_not_valid: bool,
) -> bool {
    PinBufferInline(buf, strategy, skip_if_not_valid)
}

/* PERF: PinBuffer(), inlined into BufferAlloc()'s path for a buffer found */
#[inline(always)]
unsafe fn PinBufferInline(
    buf: *mut BufferDesc,
    strategy: BufferAccessStrategy,
    skip_if_not_valid: bool,
) -> bool {
    let b: Buffer = BufferDescriptorGetBuffer(buf);
    let result: bool;
    let ref_: *mut PrivateRefCountEntry;

    Assert!(!BufferIsLocal(b));
    Assert!(ReservedRefCountSlot != -1);

    ref_ = GetPrivateRefCountEntry(b, true);

    if ref_.is_null() {
        let mut buf_state: uint64;
        let mut old_buf_state: uint64;

        old_buf_state = pg_atomic_read_u64(&raw mut (*buf).state);
        loop {
            if unlikely(skip_if_not_valid && (old_buf_state & BM_VALID) == 0) {
                return false;
            }

            /*
             * We're not allowed to increase the refcount while the buffer
             * header spinlock is held. Wait for the lock to be released.
             */
            if unlikely((old_buf_state & BM_LOCKED) != 0) {
                old_buf_state = WaitBufHdrUnlocked(buf);

                /* perform checks at the top of the loop again */
                continue;
            }

            buf_state = old_buf_state;

            /* increase refcount */
            /* BUF_REFCOUNT_ONE, an int, is converted to uint64 */
            buf_state = buf_state.wrapping_add(BUF_REFCOUNT_ONE as uint64);

            if strategy.is_null() {
                /* Default case: increase usagecount unless already max. */
                /* BM_MAX_USAGE_COUNT, an int, is converted to uint32 */
                if BUF_STATE_GET_USAGECOUNT(buf_state) < BM_MAX_USAGE_COUNT as uint32 {
                    buf_state = buf_state.wrapping_add(BUF_USAGECOUNT_ONE);
                }
            } else {
                /*
                 * Ring buffers shouldn't evict others from pool.  Thus we
                 * don't make usagecount more than 1.
                 */
                if BUF_STATE_GET_USAGECOUNT(buf_state) == 0 {
                    buf_state = buf_state.wrapping_add(BUF_USAGECOUNT_ONE);
                }
            }

            if pg_atomic_compare_exchange_u64(
                &raw mut (*buf).state,
                &raw mut old_buf_state,
                buf_state,
            ) {
                result = (buf_state & BM_VALID) != 0;

                TrackNewBufferPin(b);
                break;
            }
        }
    } else {
        /*
         * If we previously pinned the buffer, it is likely to be valid, but
         * it may not be if StartReadBuffers() was called and
         * WaitReadBuffers() hasn't been called yet.  We'll check by loading
         * the flags without locking.  This is racy, but it's OK to return
         * false spuriously: when WaitReadBuffers() calls StartBufferIO(),
         * it'll see that it's now valid.
         *
         * Note: We deliberately avoid a Valgrind client request here.
         * Individual access methods can optionally superimpose buffer page
         * client requests on top of our client requests to enforce that
         * buffers are only accessed while locked (and pinned).  It's possible
         * that the buffer page is legitimately non-accessible here.  We
         * cannot meddle with that.
         */
        result = (pg_atomic_read_u64(&raw mut (*buf).state) & BM_VALID) != 0;

        Assert!((*ref_).data.refcount > 0);
        (*ref_).data.refcount += 1;
        ResourceOwnerRememberBuffer(CurrentResourceOwner, b);
    }

    return result;
}

/*
 * PinBuffer_Locked -- as above, but caller already locked the buffer header.
 * The spinlock is released before return.
 *
 * As this function is called with the spinlock held, the caller has to
 * previously call ReservePrivateRefCountEntry() and
 * ResourceOwnerEnlarge(CurrentResourceOwner);
 *
 * Currently, no callers of this function want to modify the buffer's
 * usage_count at all, so there's no need for a strategy parameter.
 * Also we don't bother with a BM_VALID test (the caller could check that for
 * itself).
 *
 * Also all callers only ever use this function when it's known that the
 * buffer can't have a preexisting pin by this backend. That allows us to skip
 * searching the private refcount array & hash, which is a boon, because the
 * spinlock is still held.
 *
 * Note: use of this routine is frequently mandatory, not just an optimization
 * to save a spin lock/unlock cycle, because we need to pin a buffer before
 * its state can change under us.
 */
unsafe fn PinBuffer_Locked(buf: *mut BufferDesc) {
    let old_buf_state: uint64;

    /*
     * As explained, We don't expect any preexisting pins. That allows us to
     * manipulate the PrivateRefCount after releasing the spinlock
     */
    Assert!(GetPrivateRefCountEntry(BufferDescriptorGetBuffer(buf), false).is_null());

    /*
     * Since we hold the buffer spinlock, we can update the buffer state and
     * release the lock in one operation.
     */
    old_buf_state = pg_atomic_read_u64(&raw mut (*buf).state);

    UnlockBufHdrExt(buf, old_buf_state, 0, 0, 1);

    TrackNewBufferPin(BufferDescriptorGetBuffer(buf));
}

/*
 * Support for waking up another backend that is waiting for the cleanup lock
 * to be released using BM_PIN_COUNT_WAITER.
 *
 * See LockBufferForCleanup().
 *
 * Expected to be called just after releasing a buffer pin (in a BufferDesc,
 * not just reducing the backend-local pincount for the buffer).
 */
unsafe fn WakePinCountWaiter(buf: *mut BufferDesc) {
    /*
     * Acquire the buffer header lock, re-check that there's a waiter. Another
     * backend could have unpinned this buffer, and already woken up the
     * waiter.
     *
     * There's no danger of the buffer being replaced after we unpinned it
     * above, as it's pinned by the waiter. The waiter removes
     * BM_PIN_COUNT_WAITER if it stops waiting for a reason other than this
     * backend waking it up.
     */
    let buf_state: uint64 = LockBufHdr(buf);

    if (buf_state & BM_PIN_COUNT_WAITER) != 0 && BUF_STATE_GET_REFCOUNT(buf_state) == 1 {
        /* we just released the last pin other than the waiter's */
        let wait_backend_pgprocno: c_int = (*buf).wait_backend_pgprocno;

        UnlockBufHdrExt(buf, buf_state, 0, BM_PIN_COUNT_WAITER, 0);
        ProcSendSignal(wait_backend_pgprocno);
    } else {
        UnlockBufHdr(buf);
    }
}

/*
 * UnpinBuffer -- make buffer available for replacement.
 *
 * This should be applied only to shared buffers, never local ones.  This
 * always adjusts CurrentResourceOwner.
 */
unsafe fn UnpinBuffer(buf: *mut BufferDesc) {
    let b: Buffer = BufferDescriptorGetBuffer(buf);

    ResourceOwnerForgetBuffer(CurrentResourceOwner, b);
    UnpinBufferNoOwner(buf);
}

/*
 * PERF: UnpinBufferNoOwner() in two parts, so that the common case sets up
 * no stack frame: the entry found in the one-entry cache, and either a pin
 * that stays or the last one, with no waiter and the entry in the array.
 * The steps and their order are 19.0's; every other case goes to
 * UnpinBufferNoOwnerSlow(), which is 19.0's body, before anything has been
 * changed, or, for a waiter or an entry in the hash table, to
 * UnpinBufferNoOwnerLast() once the shared count has been decremented.
 */
#[inline(always)]
unsafe fn UnpinBufferNoOwner(buf: *mut BufferDesc) {
    let b: Buffer = BufferDescriptorGetBuffer(buf);
    let ref_: *mut PrivateRefCountEntry;
    let old_buf_state: uint64;

    Assert!(!BufferIsLocal(b));

    /* GetPrivateRefCountEntry(b, false)'s cached case */
    if unlikely(
        PrivateRefCountEntryLast == -1
            || (*PrivateRefCountArrayAt(PrivateRefCountEntryLast)).buffer != b,
    ) {
        return UnpinBufferNoOwnerSlow(buf);
    }
    ref_ = PrivateRefCountArrayAt(PrivateRefCountEntryLast);

    Assert!((*ref_).data.refcount > 0);
    (*ref_).data.refcount -= 1;
    if (*ref_).data.refcount != 0 {
        return;
    }

    VALGRIND_MAKE_MEM_NOACCESS(BufHdrGetBlock(buf), BLCKSZ as Size);
    Assert!(!BufferLockHeldByMe(buf));

    /* decrement the shared reference count */
    /* BUF_REFCOUNT_ONE, an int, is converted to the int64 parameter */
    old_buf_state = pg_atomic_fetch_sub_u64(&raw mut (*buf).state, BUF_REFCOUNT_ONE as int64);

    if unlikely((old_buf_state & BM_PIN_COUNT_WAITER) != 0) {
        return UnpinBufferNoOwnerLast(buf, ref_);
    }

    /* ForgetPrivateRefCountEntry(ref_): the entry is in the array */
    Assert!((*ref_).data.refcount == 0);
    Assert!((*ref_).data.lockmode == BUFFER_LOCK_UNLOCK);
    (*ref_).buffer = InvalidBuffer;
    *PrivateRefCountArrayKeysAt(PrivateRefCountEntryLast) = InvalidBuffer;
    ReservedRefCountSlot = PrivateRefCountEntryLast;
}

/* the rest of UnpinBufferNoOwner() after the shared count went down, with a waiter */
#[cold]
#[inline(never)]
unsafe fn UnpinBufferNoOwnerLast(buf: *mut BufferDesc, ref_: *mut PrivateRefCountEntry) {
    /* Support LockBufferForCleanup() */
    WakePinCountWaiter(buf);

    ForgetPrivateRefCountEntry(ref_);
}

#[inline(never)]
unsafe fn UnpinBufferNoOwnerSlow(buf: *mut BufferDesc) {
    let ref_: *mut PrivateRefCountEntry;
    let b: Buffer = BufferDescriptorGetBuffer(buf);

    Assert!(!BufferIsLocal(b));

    /* not moving as we're likely deleting it soon anyway */
    ref_ = GetPrivateRefCountEntry(b, false);
    Assert!(!ref_.is_null());
    Assert!((*ref_).data.refcount > 0);
    (*ref_).data.refcount -= 1;
    if (*ref_).data.refcount == 0 {
        let old_buf_state: uint64;

        /*
         * Mark buffer non-accessible to Valgrind.
         *
         * Note that the buffer may have already been marked non-accessible
         * within access method code that enforces that buffers are only
         * accessed while a buffer lock is held.
         */
        VALGRIND_MAKE_MEM_NOACCESS(BufHdrGetBlock(buf), BLCKSZ as Size);

        /*
         * I'd better not still hold the buffer content lock. Can't use
         * BufferIsLockedByMe(), as that asserts the buffer is pinned.
         */
        Assert!(!BufferLockHeldByMe(buf));

        /* decrement the shared reference count */
        /* BUF_REFCOUNT_ONE, an int, is converted to the int64 parameter */
        old_buf_state = pg_atomic_fetch_sub_u64(&raw mut (*buf).state, BUF_REFCOUNT_ONE as int64);

        /* Support LockBufferForCleanup() */
        if (old_buf_state & BM_PIN_COUNT_WAITER) != 0 {
            WakePinCountWaiter(buf);
        }

        ForgetPrivateRefCountEntry(ref_);
    }
}

/*
 * Set up backend-local tracking of a buffer pinned the first time by this
 * backend.
 *
 * (inline with external linkage in the C; Rust ignores #[inline] on an
 * exported function, so it has none)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TrackNewBufferPin(buf: Buffer) {
    let ref_: *mut PrivateRefCountEntry;

    ref_ = NewPrivateRefCountEntry(buf);
    (*ref_).data.refcount += 1;

    ResourceOwnerRememberBuffer(CurrentResourceOwner, buf);

    /*
     * This is the first pin for this page by this backend, mark its page as
     * defined to valgrind. While the page contents might not actually be
     * valid yet, we don't currently guarantee that such pages are marked
     * undefined or non-accessible.
     *
     * It's not necessarily the prettiest to do this here, but otherwise we'd
     * need this block of code in multiple places.
     */
    VALGRIND_MAKE_MEM_DEFINED(
        BufHdrGetBlock(GetBufferDescriptor((buf - 1) as uint32)),
        BLCKSZ as Size,
    );
}

/*
 * #define ST_SORT sort_checkpoint_bufferids
 * #define ST_ELEMENT_TYPE CkptSortItem
 * #define ST_COMPARE(a, b) ckpt_buforder_comparator(a, b)
 * #define ST_SCOPE static
 * #define ST_DEFINE
 * #include "lib/sort_template.h"
 */
st_sort! {
    ST_SORT = sort_checkpoint_bufferids;
    ST_ELEMENT_TYPE = CkptSortItem;
    ST_COMPARE(a, b) = ckpt_buforder_comparator(a, b);
    ST_SCOPE = static;
    ST_DEFINE;
}

/*
 * BufferSync -- Write out all dirty buffers in the pool.
 *
 * This is called at checkpoint time to write out all dirty shared buffers.
 * The checkpoint request flags should be passed in.  If CHECKPOINT_FAST is
 * set, we disable delays between writes; if CHECKPOINT_IS_SHUTDOWN,
 * CHECKPOINT_END_OF_RECOVERY or CHECKPOINT_FLUSH_UNLOGGED is set, we write
 * even unlogged buffers, which are otherwise skipped.  The remaining flags
 * currently have no effect here.
 */
unsafe fn BufferSync(flags: c_int) {
    let mut buf_state: uint64;
    let mut buf_id: c_int;
    let mut num_to_scan: c_int;
    let mut num_spaces: c_int;
    let mut num_processed: c_int;
    let mut num_written: c_int;
    let mut per_ts_stat: *mut CkptTsStatus = null_mut();
    let mut last_tsid: Oid;
    let ts_heap: *mut binaryheap;
    let mut i: c_int;
    let mut mask: uint64 = BM_DIRTY;
    let mut wb_context: MaybeUninit<WritebackContext> = MaybeUninit::uninit();

    /*
     * Unless this is a shutdown checkpoint or we have been explicitly told,
     * we write only permanent, dirty buffers.  But at shutdown or end of
     * recovery, we write all dirty buffers.
     */
    if (flags & (CHECKPOINT_IS_SHUTDOWN | CHECKPOINT_END_OF_RECOVERY | CHECKPOINT_FLUSH_UNLOGGED))
        == 0
    {
        mask |= BM_PERMANENT;
    }

    /*
     * Loop over all buffers, and mark the ones that need to be written with
     * BM_CHECKPOINT_NEEDED.  Count them as we go (num_to_scan), so that we
     * can estimate how much work needs to be done.
     *
     * This allows us to write only those pages that were dirty when the
     * checkpoint began, and not those that get dirtied while it proceeds.
     * Whenever a page with BM_CHECKPOINT_NEEDED is written out, either by us
     * later in this function, or by normal backends or the bgwriter cleaning
     * scan, the flag is cleared.  Any buffer dirtied after this point won't
     * have the flag set.
     *
     * Note that if we fail to write some buffer, we may leave buffers with
     * BM_CHECKPOINT_NEEDED still set.  This is OK since any such buffer would
     * certainly need to be written for the next checkpoint attempt, too.
     */
    num_to_scan = 0;
    buf_id = 0;
    while buf_id < NBuffers {
        let bufHdr: *mut BufferDesc = GetBufferDescriptor(buf_id as uint32);
        let mut set_bits: uint64 = 0;

        /*
         * Header spinlock is enough to examine BM_DIRTY, see comment in
         * SyncOneBuffer.
         */
        buf_state = LockBufHdr(bufHdr);

        if (buf_state & mask) == mask {
            let item: *mut CkptSortItem;

            set_bits = BM_CHECKPOINT_NEEDED;

            /* &CkptBufferIds[num_to_scan++]; num_to_scan < NBuffers */
            item = CkptBufferIds.add(num_to_scan as usize);
            num_to_scan += 1;
            (*item).buf_id = buf_id;
            (*item).tsId = (*bufHdr).tag.spcOid;
            (*item).relNumber = BufTagGetRelNumber(&raw const (*bufHdr).tag);
            (*item).forkNum = BufTagGetForkNum(&raw const (*bufHdr).tag);
            (*item).blockNum = (*bufHdr).tag.blockNum;
        }

        UnlockBufHdrExt(bufHdr, buf_state, set_bits, 0, 0);

        /* Check for barrier events in case NBuffers is large. */
        if read_volatile(&raw const ProcSignalBarrierPending) != 0 {
            ProcessProcSignalBarrier();
        }
        buf_id += 1;
    }

    if num_to_scan == 0 {
        return; /* nothing to do */
    }

    WritebackContextInit(wb_context.as_mut_ptr(), &raw mut checkpoint_flush_after);

    /* TRACE_POSTGRESQL_BUFFER_SYNC_START(NBuffers, num_to_scan); */

    /*
     * Sort buffers that need to be written to reduce the likelihood of random
     * IO. The sorting is also important for the implementation of balancing
     * writes between tablespaces. Without balancing writes we'd potentially
     * end up writing to the tablespaces one-by-one; possibly overloading the
     * underlying system.
     */
    /* num_to_scan, an int > 0, is converted to the size_t parameter */
    sort_checkpoint_bufferids(CkptBufferIds, num_to_scan as usize);

    num_spaces = 0;

    /*
     * Allocate progress status for each tablespace with buffers that need to
     * be flushed. This requires the to-be-flushed array to be sorted.
     */
    last_tsid = InvalidOid;
    i = 0;
    while i < num_to_scan {
        let s: *mut CkptTsStatus;
        let cur_tsid: Oid;

        cur_tsid = (*CkptBufferIds.add(i as usize)).tsId;

        /*
         * Grow array of per-tablespace status structs, every time a new
         * tablespace is found.
         */
        if last_tsid == InvalidOid || last_tsid != cur_tsid {
            let sz: Size;

            num_spaces += 1;

            /*
             * Not worth adding grow-by-power-of-2 logic here - even with a
             * few hundred tablespaces this should be fine.
             */
            /* sizeof(CkptTsStatus) * num_spaces: in size_t */
            sz = size_of::<CkptTsStatus>().wrapping_mul(num_spaces as Size);

            if per_ts_stat.is_null() {
                per_ts_stat = palloc(sz) as *mut CkptTsStatus;
            } else {
                per_ts_stat = repalloc(per_ts_stat as *mut c_void, sz) as *mut CkptTsStatus;
            }

            s = per_ts_stat.add((num_spaces - 1) as usize);
            memset(s as *mut c_void, 0, size_of::<CkptTsStatus>());
            (*s).tsId = cur_tsid;

            /*
             * The first buffer in this tablespace. As CkptBufferIds is sorted
             * by tablespace all (s->num_to_scan) buffers in this tablespace
             * will follow afterwards.
             */
            (*s).index = i;

            /*
             * progress_slice will be determined once we know how many buffers
             * are in each tablespace, i.e. after this loop.
             */

            last_tsid = cur_tsid;
        } else {
            s = per_ts_stat.add((num_spaces - 1) as usize);
        }

        (*s).num_to_scan += 1;

        /* Check for barrier events. */
        if read_volatile(&raw const ProcSignalBarrierPending) != 0 {
            ProcessProcSignalBarrier();
        }
        i += 1;
    }

    Assert!(num_spaces > 0);

    /*
     * Build a min-heap over the write-progress in the individual tablespaces,
     * and compute how large a portion of the total progress a single
     * processed buffer is.
     */
    ts_heap = binaryheap_allocate(num_spaces, Some(ts_ckpt_progress_comparator), null_mut());

    i = 0;
    while i < num_spaces {
        let ts_stat: *mut CkptTsStatus = per_ts_stat.add(i as usize);

        /* (float8) num_to_scan / ts_stat->num_to_scan: the int divisor converted */
        (*ts_stat).progress_slice = num_to_scan as float8 / (*ts_stat).num_to_scan as float8;

        binaryheap_add_unordered(ts_heap, PointerGetDatum(ts_stat));
        i += 1;
    }

    binaryheap_build(ts_heap);

    /*
     * Iterate through to-be-checkpointed buffers and write the ones (still)
     * marked with BM_CHECKPOINT_NEEDED. The writes are balanced between
     * tablespaces; otherwise the sorting would lead to only one tablespace
     * receiving writes at a time, making inefficient use of the hardware.
     */
    num_processed = 0;
    num_written = 0;
    while !binaryheap_empty(ts_heap) {
        #[allow(unused_assignments)] /* the C's initial store, never read */
        let mut bufHdr: *mut BufferDesc = null_mut();
        let ts_stat: *mut CkptTsStatus =
            DatumGetPointer(binaryheap_first(ts_heap)) as *mut CkptTsStatus;

        buf_id = (*CkptBufferIds.add((*ts_stat).index as usize)).buf_id;
        Assert!(buf_id != -1);

        bufHdr = GetBufferDescriptor(buf_id as uint32);

        num_processed += 1;

        /*
         * We don't need to acquire the lock here, because we're only looking
         * at a single bit. It's possible that someone else writes the buffer
         * and clears the flag right after we check, but that doesn't matter
         * since SyncOneBuffer will then do nothing.  However, there is a
         * further race condition: it's conceivable that between the time we
         * examine the bit here and the time SyncOneBuffer acquires the lock,
         * someone else not only wrote the buffer but replaced it with another
         * page and dirtied it.  In that improbable case, SyncOneBuffer will
         * write the buffer though we didn't need to.  It doesn't seem worth
         * guarding against this, though.
         */
        if (pg_atomic_read_u64(&raw mut (*bufHdr).state) & BM_CHECKPOINT_NEEDED) != 0 {
            if (SyncOneBuffer(buf_id, false, wb_context.as_mut_ptr()) & BUF_WRITTEN) != 0 {
                /* TRACE_POSTGRESQL_BUFFER_SYNC_WRITTEN(buf_id); */
                PendingCheckpointerStats.buffers_written =
                    PendingCheckpointerStats.buffers_written.wrapping_add(1);
                num_written += 1;
            }
        }

        /*
         * Measure progress independent of actually having to flush the buffer
         * - otherwise writing become unbalanced.
         */
        (*ts_stat).progress += (*ts_stat).progress_slice;
        (*ts_stat).num_scanned += 1;
        (*ts_stat).index += 1;

        /* Have all the buffers from the tablespace been processed? */
        if (*ts_stat).num_scanned == (*ts_stat).num_to_scan {
            binaryheap_remove_first(ts_heap);
        } else {
            /* update heap with the new progress */
            binaryheap_replace_first(ts_heap, PointerGetDatum(ts_stat));
        }

        /*
         * Sleep to throttle our I/O rate.
         *
         * (This will check for barrier events even if it doesn't sleep.)
         */
        /* (double) num_processed / num_to_scan: the int divisor converted */
        CheckpointWriteDelay(flags, num_processed as c_double / num_to_scan as c_double);
    }

    /*
     * Issue all pending flushes. Only checkpointer calls BufferSync(), so
     * IOContext will always be IOCONTEXT_NORMAL.
     */
    IssuePendingWritebacks(wb_context.as_mut_ptr(), IOCONTEXT_NORMAL);

    pfree(per_ts_stat as *mut c_void);
    #[allow(unused_assignments)] /* the C's last store, never read */
    {
        per_ts_stat = null_mut();
    }
    binaryheap_free(ts_heap);

    /*
     * Update checkpoint statistics. As noted above, this doesn't include
     * buffers written by other backends or bgwriter scan.
     */
    CheckpointStats.ckpt_bufs_written = CheckpointStats.ckpt_bufs_written.wrapping_add(num_written);

    /* TRACE_POSTGRESQL_BUFFER_SYNC_DONE(NBuffers, num_written, num_to_scan); */
}

/*
 * BgBufferSync -- Write out some dirty buffers in the pool.
 *
 * This is called periodically by the background writer process.
 *
 * Returns true if it's appropriate for the bgwriter process to go into
 * low-power hibernation mode.  (This happens if the strategy clock-sweep
 * has been "lapped" and no buffer allocations have occurred recently,
 * or if the bgwriter has been effectively disabled by setting
 * bgwriter_lru_maxpages to 0.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BgBufferSync(wb_context: *mut WritebackContext) -> bool {
    pg_func!(BgBufferSync);

    /* info obtained from freelist.c */
    let strategy_buf_id: c_int;
    let mut strategy_passes: uint32 = 0; /* uninitialized in the C */
    let mut recent_alloc: uint32 = 0; /* uninitialized in the C */

    /*
     * Information saved between calls so we can determine the strategy
     * point's advance rate and avoid scanning already-cleaned buffers.
     */
    static mut saved_info_valid: bool = false;
    static mut prev_strategy_buf_id: c_int = 0; /* no initializer in the C */
    static mut prev_strategy_passes: uint32 = 0; /* no initializer in the C */
    static mut next_to_clean: c_int = 0; /* no initializer in the C */
    static mut next_passes: uint32 = 0; /* no initializer in the C */

    /* Moving averages of allocation rate and clean-buffer density */
    static mut smoothed_alloc: c_float = 0.0; /* the int 0, converted */
    static mut smoothed_density: c_float = 10.0; /* the double 10.0, converted */

    /* Potentially these could be tunables, but for now, not */
    let smoothing_samples: c_float = 16.0; /* the int 16, converted */
    let scan_whole_pool_milliseconds: c_float = 120000.0; /* the double, converted */

    /* Used to compute how far we scan ahead */
    let mut strategy_delta: c_long;
    let bufs_to_lap: c_int;
    let bufs_ahead: c_int;
    let mut scans_per_alloc: c_float;
    let reusable_buffers_est: c_int;
    let mut upcoming_alloc_est: c_int;
    let min_scan_buffers: c_int;

    /* Variables for the scanning loop proper */
    let mut num_to_scan: c_int;
    let mut num_written: c_int;
    let mut reusable_buffers: c_int;

    /* Variables for final smoothed_density update */
    let new_strategy_delta: c_long;
    let new_recent_alloc: uint32;

    /*
     * Find out where the clock-sweep currently is, and how many buffer
     * allocations have happened since our last call.
     */
    strategy_buf_id = StrategySyncStart(&raw mut strategy_passes, &raw mut recent_alloc);

    /* Report buffer alloc counts to pgstat */
    /* PgStat_Counter += uint32: the uint32 converted to int64 */
    PendingBgWriterStats.buf_alloc = PendingBgWriterStats
        .buf_alloc
        .wrapping_add(recent_alloc as PgStat_Counter);

    /*
     * If we're not running the LRU scan, just stop after doing the stats
     * stuff.  We mark the saved state invalid so that we can recover sanely
     * if LRU scan is turned back on later.
     */
    if bgwriter_lru_maxpages <= 0 {
        saved_info_valid = false;
        return true;
    }

    /*
     * Compute strategy_delta = how many buffers have been scanned by the
     * clock-sweep since last time.  If first time through, assume none. Then
     * see if we are still ahead of the clock-sweep, and if so, how many
     * buffers we could scan before we'd catch up with it and "lap" it. Note:
     * weird-looking coding of xxx_passes comparisons are to avoid bogus
     * behavior when the passes counts wrap around.
     */
    if saved_info_valid {
        /* uint32 - uint32, wrapping, then converted to int32 */
        let passes_delta: int32 = strategy_passes.wrapping_sub(prev_strategy_passes) as int32;

        /* int - int, then converted to long */
        strategy_delta = strategy_buf_id.wrapping_sub(prev_strategy_buf_id) as c_long;
        /* (long) passes_delta * NBuffers: NBuffers converted to long */
        strategy_delta =
            strategy_delta.wrapping_add((passes_delta as c_long).wrapping_mul(NBuffers as c_long));

        Assert!(strategy_delta >= 0);

        /* (int32) (next_passes - strategy_passes): uint32 difference converted */
        if (next_passes.wrapping_sub(strategy_passes) as int32) > 0 {
            /* we're one pass ahead of the strategy point */
            bufs_to_lap = strategy_buf_id.wrapping_sub(next_to_clean);
            #[cfg(BGW_DEBUG)]
            elog!(
                DEBUG2,
                "bgwriter ahead: bgw %u-%u strategy %u-%u delta=%ld lap=%d",
                next_passes,
                next_to_clean as c_uint,
                strategy_passes,
                strategy_buf_id as c_uint,
                strategy_delta,
                bufs_to_lap
            );
        } else if next_passes == strategy_passes && next_to_clean >= strategy_buf_id {
            /* on same pass, but ahead or at least not behind */
            bufs_to_lap = NBuffers.wrapping_sub(next_to_clean.wrapping_sub(strategy_buf_id));
            #[cfg(BGW_DEBUG)]
            elog!(
                DEBUG2,
                "bgwriter ahead: bgw %u-%u strategy %u-%u delta=%ld lap=%d",
                next_passes,
                next_to_clean as c_uint,
                strategy_passes,
                strategy_buf_id as c_uint,
                strategy_delta,
                bufs_to_lap
            );
        } else {
            /*
             * We're behind, so skip forward to the strategy point and start
             * cleaning from there.
             */
            #[cfg(BGW_DEBUG)]
            elog!(
                DEBUG2,
                "bgwriter behind: bgw %u-%u strategy %u-%u delta=%ld",
                next_passes,
                next_to_clean as c_uint,
                strategy_passes,
                strategy_buf_id as c_uint,
                strategy_delta
            );
            next_to_clean = strategy_buf_id;
            next_passes = strategy_passes;
            bufs_to_lap = NBuffers;
        }
    } else {
        /*
         * Initializing at startup or after LRU scanning had been off. Always
         * start at the strategy point.
         */
        #[cfg(BGW_DEBUG)]
        elog!(
            DEBUG2,
            "bgwriter initializing: strategy %u-%u",
            strategy_passes,
            strategy_buf_id as c_uint
        );
        strategy_delta = 0;
        next_to_clean = strategy_buf_id;
        next_passes = strategy_passes;
        bufs_to_lap = NBuffers;
    }

    /* Update saved info for next time */
    prev_strategy_buf_id = strategy_buf_id;
    prev_strategy_passes = strategy_passes;
    saved_info_valid = true;

    /*
     * Compute how many buffers had to be scanned for each new allocation, ie,
     * 1/density of reusable buffers, and track a moving average of that.
     *
     * If the strategy point didn't move, we don't update the density estimate
     */
    if strategy_delta > 0 && recent_alloc > 0 {
        scans_per_alloc = strategy_delta as c_float / recent_alloc as c_float;
        smoothed_density += (scans_per_alloc - smoothed_density) / smoothing_samples;
    }

    /*
     * Estimate how many reusable buffers there are between the current
     * strategy point and where we've scanned ahead to, based on the smoothed
     * density estimate.
     */
    bufs_ahead = NBuffers.wrapping_sub(bufs_to_lap);
    /*
     * (float) bufs_ahead / smoothed_density, a float, converted to int;
     * nothing keeps it in range, so as the compiled C converts it.
     */
    reusable_buffers_est =
        double_to_int_as_c((bufs_ahead as c_float / smoothed_density) as c_double);

    /*
     * Track a moving average of recent buffer allocations.  Here, rather than
     * a true average we want a fast-attack, slow-decline behavior: we
     * immediately follow any increase.
     */
    if smoothed_alloc <= recent_alloc as c_float {
        smoothed_alloc = recent_alloc as c_float;
    } else {
        smoothed_alloc += (recent_alloc as c_float - smoothed_alloc) / smoothing_samples;
    }

    /* Scale the estimate by a GUC to allow more aggressive tuning. */
    /*
     * float * double, in double, converted to int; nothing keeps it in range,
     * so as the compiled C converts it.
     */
    upcoming_alloc_est = double_to_int_as_c(smoothed_alloc as c_double * bgwriter_lru_multiplier);

    /*
     * If recent_alloc remains at zero for many cycles, smoothed_alloc will
     * eventually underflow to zero, and the underflows produce annoying
     * kernel warnings on some platforms.  Once upcoming_alloc_est has gone to
     * zero, there's no point in tracking smaller and smaller values of
     * smoothed_alloc, so just reset it to exactly zero to avoid this
     * syndrome.  It will pop back up as soon as recent_alloc increases.
     */
    if upcoming_alloc_est == 0 {
        smoothed_alloc = 0.0;
    }

    /*
     * Even in cases where there's been little or no buffer allocation
     * activity, we want to make a small amount of progress through the buffer
     * cache so that as many reusable buffers as possible are clean after an
     * idle period.
     *
     * (scan_whole_pool_milliseconds / BgWriterDelay) computes how many times
     * the BGW will be called during the scan_whole_pool time; slice the
     * buffer pool into that many sections.
     */
    /*
     * In float: NBuffers and BgWriterDelay (10 to 10000) are converted.  The
     * result is at most NBuffers * 10000 / 120000, in range for the
     * conversion to int.
     */
    min_scan_buffers =
        (NBuffers as c_float / (scan_whole_pool_milliseconds / BgWriterDelay as c_float)) as c_int;

    if upcoming_alloc_est < min_scan_buffers.wrapping_add(reusable_buffers_est) {
        #[cfg(BGW_DEBUG)]
        elog!(
            DEBUG2,
            "bgwriter: alloc_est=%d too small, using min=%d + reusable_est=%d",
            upcoming_alloc_est,
            min_scan_buffers,
            reusable_buffers_est
        );
        upcoming_alloc_est = min_scan_buffers.wrapping_add(reusable_buffers_est);
    }

    /*
     * Now write out dirty reusable buffers, working forward from the
     * next_to_clean point, until we have lapped the strategy scan, or cleaned
     * enough buffers to match our estimate of the next cycle's allocation
     * requirements, or hit the bgwriter_lru_maxpages limit.
     */

    num_to_scan = bufs_to_lap;
    num_written = 0;
    reusable_buffers = reusable_buffers_est;

    /* Execute the LRU scan */
    while num_to_scan > 0 && reusable_buffers < upcoming_alloc_est {
        let sync_state: c_int = SyncOneBuffer(next_to_clean, true, wb_context);

        /* ++next_to_clean >= NBuffers */
        next_to_clean += 1;
        if next_to_clean >= NBuffers {
            next_to_clean = 0;
            next_passes = next_passes.wrapping_add(1);
        }
        num_to_scan -= 1;

        if (sync_state & BUF_WRITTEN) != 0 {
            reusable_buffers += 1;
            /* ++num_written >= bgwriter_lru_maxpages */
            num_written += 1;
            if num_written >= bgwriter_lru_maxpages {
                PendingBgWriterStats.maxwritten_clean =
                    PendingBgWriterStats.maxwritten_clean.wrapping_add(1);
                break;
            }
        } else if (sync_state & BUF_REUSABLE) != 0 {
            reusable_buffers += 1;
        }
    }

    /* PgStat_Counter += int: the int converted to int64 */
    PendingBgWriterStats.buf_written_clean = PendingBgWriterStats
        .buf_written_clean
        .wrapping_add(num_written as PgStat_Counter);

    #[cfg(BGW_DEBUG)]
    elog!(
        DEBUG1,
        "bgwriter: recent_alloc=%u smoothed=%.2f delta=%ld ahead=%d density=%.2f reusable_est=%d upcoming_est=%d scanned=%d wrote=%d reusable=%d",
        recent_alloc,
        smoothed_alloc as c_double,
        strategy_delta,
        bufs_ahead,
        smoothed_density as c_double,
        reusable_buffers_est,
        upcoming_alloc_est,
        bufs_to_lap.wrapping_sub(num_to_scan),
        num_written,
        reusable_buffers.wrapping_sub(reusable_buffers_est)
    );

    /*
     * Consider the above scan as being like a new allocation scan.
     * Characterize its density and update the smoothed one based on it. This
     * effectively halves the moving average period in cases where both the
     * strategy and the background writer are doing some useful scanning,
     * which is helpful because a long memory isn't as desirable on the
     * density estimates.
     */
    /* int - int, converted to long */
    new_strategy_delta = bufs_to_lap.wrapping_sub(num_to_scan) as c_long;
    /* int - int, converted to uint32 */
    new_recent_alloc = reusable_buffers.wrapping_sub(reusable_buffers_est) as uint32;
    if new_strategy_delta > 0 && new_recent_alloc > 0 {
        scans_per_alloc = new_strategy_delta as c_float / new_recent_alloc as c_float;
        smoothed_density += (scans_per_alloc - smoothed_density) / smoothing_samples;

        #[cfg(BGW_DEBUG)]
        elog!(
            DEBUG2,
            "bgwriter: cleaner density alloc=%u scan=%ld density=%.2f new smoothed=%.2f",
            new_recent_alloc,
            new_strategy_delta,
            scans_per_alloc as c_double,
            smoothed_density as c_double
        );
    }

    /* Return true if OK to hibernate */
    return bufs_to_lap == 0 && recent_alloc == 0;
}

/*
 * SyncOneBuffer -- process a single buffer during syncing.
 *
 * If skip_recently_used is true, we don't write currently-pinned buffers, nor
 * buffers marked recently used, as these are not replacement candidates.
 *
 * Returns a bitmask containing the following flag bits:
 *	BUF_WRITTEN: we wrote the buffer.
 *	BUF_REUSABLE: buffer is available for replacement, ie, it has
 *		pin count 0 and usage count 0.
 *
 * (BUF_WRITTEN could be set in error if FlushBuffer finds the buffer clean
 * after locking it, but we don't care all that much.)
 */
unsafe fn SyncOneBuffer(
    buf_id: c_int,
    skip_recently_used: bool,
    wb_context: *mut WritebackContext,
) -> c_int {
    let bufHdr: *mut BufferDesc = GetBufferDescriptor(buf_id as uint32);
    let mut result: c_int = 0;
    let buf_state: uint64;
    let mut tag: BufferTag;

    /* Make sure we can handle the pin */
    ReservePrivateRefCountEntry();
    ResourceOwnerEnlarge(CurrentResourceOwner);

    /*
     * Check whether buffer needs writing.
     *
     * We can make this check without taking the buffer content lock so long
     * as we mark pages dirty in access methods *before* logging changes with
     * XLogInsert(): if someone marks the buffer dirty just after our check we
     * don't worry because our checkpoint.redo points before log record for
     * upcoming changes and so we are not required to write such dirty buffer.
     */
    buf_state = LockBufHdr(bufHdr);

    if BUF_STATE_GET_REFCOUNT(buf_state) == 0 && BUF_STATE_GET_USAGECOUNT(buf_state) == 0 {
        result |= BUF_REUSABLE;
    } else if skip_recently_used {
        /* Caller told us not to write recently-used buffers */
        UnlockBufHdr(bufHdr);
        return result;
    }

    if (buf_state & BM_VALID) == 0 || (buf_state & BM_DIRTY) == 0 {
        /* It's clean, so nothing to do */
        UnlockBufHdr(bufHdr);
        return result;
    }

    /*
     * Pin it, share-exclusive-lock it, write it.  (FlushBuffer will do
     * nothing if the buffer is clean by the time we've locked it.)
     */
    PinBuffer_Locked(bufHdr);

    FlushUnlockedBuffer(bufHdr, null_mut(), IOOBJECT_RELATION, IOCONTEXT_NORMAL);

    tag = (*bufHdr).tag;

    UnpinBuffer(bufHdr);

    /*
     * SyncOneBuffer() is only called by checkpointer and bgwriter, so
     * IOContext will always be IOCONTEXT_NORMAL.
     */
    ScheduleBufferTagForWriteback(wb_context, IOCONTEXT_NORMAL, &raw mut tag);

    return result | BUF_WRITTEN;
}

/*
 *		AtEOXact_Buffers - clean up at end of transaction.
 *
 *		As of PostgreSQL 8.0, buffer pins should get released by the
 *		ResourceOwner mechanism.  This routine is just a debugging
 *		cross-check that no pins remain.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOXact_Buffers(isCommit: bool) {
    CheckForBufferLeaks();

    AtEOXact_LocalBuffers(isCommit);

    Assert!(PrivateRefCountOverflowed == 0);
}

/*
 * Initialize access to shared buffer pool
 *
 * This is called during backend startup (whether standalone or under the
 * postmaster).  It sets up for this backend's access to the already-existing
 * buffer pool.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitBufferManagerAccess() {
    /*
     * An advisory limit on the number of pins each backend should hold, based
     * on shared_buffers and the maximum number of connections possible.
     * That's very pessimistic, but outside toy-sized shared_buffers it should
     * allow plenty of pins.  LimitAdditionalPins() and
     * GetAdditionalPinLimit() can be used to check the remaining balance.
     */
    /* in int (MaxBackends is at most MAX_BACKENDS), converted to uint32 */
    MaxProportionalPins = (NBuffers / (MaxBackends + NUM_AUXILIARY_PROCS)) as uint32;

    memset(
        (&raw mut PrivateRefCountArray).cast::<c_void>(),
        0,
        size_of::<[PrivateRefCountEntry; REFCOUNT_ARRAY_ENTRIES as usize]>(),
    );
    memset(
        (&raw mut PrivateRefCountArrayKeys).cast::<c_void>(),
        0,
        size_of::<[Buffer; REFCOUNT_ARRAY_ENTRIES as usize]>(),
    );

    PrivateRefCountHash = refcount_create(CurrentMemoryContext, 100, null_mut());

    /* Initialize per-backend file flush context */
    WritebackContextInit(
        &raw mut BackendWritebackContext,
        &raw mut backend_flush_after,
    );

    /*
     * AtProcExit_Buffers needs LWLock access, and thereby has to be called at
     * the corresponding phase of backend shutdown.
     */
    Assert!(!MyProc.is_null());
    on_shmem_exit(Some(AtProcExit_Buffers), 0 as Datum);
}

/*
 * During backend exit, ensure that we released all shared-buffer locks and
 * assert that we have no remaining pins.
 */
#[allow(unused_variables)]
unsafe extern "C" fn AtProcExit_Buffers(code: c_int, arg: Datum) {
    UnlockBuffers();

    CheckForBufferLeaks();

    /* localbuf.c needs a chance too */
    AtProcExit_LocalBuffers();
}

/*
 *		CheckForBufferLeaks - ensure this backend holds no buffer pins
 *
 *		As of PostgreSQL 8.0, buffer pins should get released by the
 *		ResourceOwner mechanism.  This routine is just a debugging
 *		cross-check that no pins remain.
 */
unsafe fn CheckForBufferLeaks() {
    pg_func!(CheckForBufferLeaks);

    /* #ifdef USE_ASSERT_CHECKING */
    if ASSERT_CHECKING {
        let mut RefCountErrors: c_int = 0;
        let mut res: *mut PrivateRefCountEntry;
        let mut i: c_int;
        let mut s: *mut c_char;

        /* check the array */
        i = 0;
        while i < REFCOUNT_ARRAY_ENTRIES {
            if *PrivateRefCountArrayKeysAt(i) != InvalidBuffer {
                res = PrivateRefCountArrayAt(i);

                s = DebugPrintBufferRefcount((*res).buffer);
                elog!(WARNING, "buffer refcount leak: %s", s);
                pfree(s as *mut c_void);

                RefCountErrors += 1;
            }
            i += 1;
        }

        /* if necessary search the hash */
        if PrivateRefCountOverflowed != 0 {
            let mut iter: MaybeUninit<SH_ITERATOR> = MaybeUninit::uninit(); /* refcount_iterator */

            refcount_start_iterate(PrivateRefCountHash, iter.as_mut_ptr());
            /* while ((res = refcount_iterate(PrivateRefCountHash, &iter)) != NULL) */
            loop {
                res = refcount_iterate(PrivateRefCountHash, iter.as_mut_ptr());
                if res.is_null() {
                    break;
                }
                s = DebugPrintBufferRefcount((*res).buffer);
                elog!(WARNING, "buffer refcount leak: %s", s);
                pfree(s as *mut c_void);
                RefCountErrors += 1;
            }
        }

        Assert!(RefCountErrors == 0);
    }
    /* #endif */
}

/* #ifdef USE_ASSERT_CHECKING */
/*
 * Check for exclusive-locked catalog buffers.  This is the core of
 * AssertCouldGetRelation().
 *
 * A backend would self-deadlock on the content lock if the catalog scan read
 * the exclusive-locked buffer.  The main threat is exclusive-locked buffers
 * of catalogs used in relcache, because a catcache search on any catalog may
 * build that catalog's relcache entry.  We don't have an inventory of
 * catalogs relcache uses, so just check buffers of most catalogs.
 *
 * It's better to minimize waits while holding an exclusive buffer lock, so it
 * would be nice to broaden this check not to be catalog-specific.  However,
 * bttextcmp() accesses pg_collation, and non-core opclasses might similarly
 * read tables.  That is deadlock-free as long as there's no loop in the
 * dependency graph: modifying table A may cause an opclass to read table B,
 * but it must not cause a read of table A.
 */
#[cfg(USE_ASSERT_CHECKING)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AssertBufferLocksPermitCatalogRead() {
    let mut res: *mut PrivateRefCountEntry;

    /* check the array */
    let mut i: c_int = 0;
    while i < REFCOUNT_ARRAY_ENTRIES {
        if *PrivateRefCountArrayKeysAt(i) != InvalidBuffer {
            res = PrivateRefCountArrayAt(i);

            if (*res).buffer == InvalidBuffer {
                i += 1;
                continue;
            }

            AssertNotCatalogBufferLock((*res).buffer, (*res).data.lockmode);
        }
        i += 1;
    }

    /* if necessary search the hash */
    if PrivateRefCountOverflowed != 0 {
        let mut iter: MaybeUninit<SH_ITERATOR> = MaybeUninit::uninit(); /* refcount_iterator */

        refcount_start_iterate(PrivateRefCountHash, iter.as_mut_ptr());
        /* while ((res = refcount_iterate(PrivateRefCountHash, &iter)) != NULL) */
        loop {
            res = refcount_iterate(PrivateRefCountHash, iter.as_mut_ptr());
            if res.is_null() {
                break;
            }
            AssertNotCatalogBufferLock((*res).buffer, (*res).data.lockmode);
        }
    }
}

#[cfg(USE_ASSERT_CHECKING)]
unsafe fn AssertNotCatalogBufferLock(buffer: Buffer, mode: BufferLockMode) {
    let bufHdr: *mut BufferDesc = GetBufferDescriptor((buffer - 1) as uint32);
    let tag: BufferTag;
    let relid: Oid;

    if mode != BUFFER_LOCK_EXCLUSIVE {
        return;
    }

    tag = (*bufHdr).tag;

    /*
     * This relNumber==relid assumption holds until a catalog experiences
     * VACUUM FULL or similar.  After a command like that, relNumber will be
     * in the normal (non-catalog) range, and we lose the ability to detect
     * hazardous access to that catalog.  Calling RelidByRelfilenumber() would
     * close that gap, but RelidByRelfilenumber() might then deadlock with a
     * held lock.
     */
    relid = tag.relNumber;

    if IsCatalogTextUniqueIndexOid(relid) {
        /* see comments at the callee */
        return;
    }

    Assert!(!IsCatalogRelationOid(relid));
}
/* #endif */

/*
 * Helper routine to issue warnings when a buffer is unexpectedly pinned
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DebugPrintBufferRefcount(buffer: Buffer) -> *mut c_char {
    let buf: *mut BufferDesc;
    let loccount: int32;
    let result: *mut c_char;
    let backend: ProcNumber;
    let buf_state: uint64;

    Assert!(BufferIsValid(buffer));
    if BufferIsLocal(buffer) {
        buf = GetLocalBufferDescriptor(buffer.wrapping_neg().wrapping_sub(1) as uint32);
        loccount = *LocalRefCount.offset(buffer.wrapping_neg().wrapping_sub(1) as isize);
        backend = MyProcNumber;
    } else {
        buf = GetBufferDescriptor((buffer - 1) as uint32);
        loccount = GetPrivateRefCount(buffer);
        backend = INVALID_PROC_NUMBER;
    }

    /* theoretically we should lock the bufHdr here */
    buf_state = pg_atomic_read_u64(&raw mut (*buf).state);

    /* "0x%" PRIx64: %llx with a uint64 */
    result = psprintf!(
        "[%03d] (rel=%s, blockNum=%u, flags=0x%llx, refcount=%u %d)",
        buffer,
        relpathbackend(
            BufTagGetRelFileLocator(&raw const (*buf).tag),
            backend,
            BufTagGetForkNum(&raw const (*buf).tag)
        )
        .str_
        .as_ptr(),
        (*buf).tag.blockNum,
        buf_state & BUF_FLAG_MASK,
        BUF_STATE_GET_REFCOUNT(buf_state),
        loccount
    );
    return result;
}

/*
 * CheckPointBuffers
 *
 * Flush all dirty blocks in buffer pool to disk at checkpoint time.
 *
 * Note: temporary relations do not participate in checkpoints, so they don't
 * need to be flushed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckPointBuffers(flags: c_int) {
    BufferSync(flags);
}

/*
 * BufferGetBlockNumber
 *		Returns the block number associated with a buffer.
 *
 * Note:
 *		Assumes that the buffer is valid and pinned, else the
 *		value may be obsolete immediately...
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufferGetBlockNumber(buffer: Buffer) -> BlockNumber {
    let bufHdr: *mut BufferDesc;

    Assert!(BufferIsPinned(buffer));

    if BufferIsLocal(buffer) {
        bufHdr = GetLocalBufferDescriptor(buffer.wrapping_neg().wrapping_sub(1) as uint32);
    } else {
        bufHdr = GetBufferDescriptor((buffer - 1) as uint32);
    }

    /* pinned, so OK to read tag without spinlock */
    return (*bufHdr).tag.blockNum;
}

/*
 * BufferGetTag
 *		Returns the relfilelocator, fork number and block number associated with
 *		a buffer.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufferGetTag(
    buffer: Buffer,
    rlocator: *mut RelFileLocator,
    forknum: *mut ForkNumber,
    blknum: *mut BlockNumber,
) {
    let bufHdr: *mut BufferDesc;

    /* Do the same checks as BufferGetBlockNumber. */
    Assert!(BufferIsPinned(buffer));

    if BufferIsLocal(buffer) {
        bufHdr = GetLocalBufferDescriptor(buffer.wrapping_neg().wrapping_sub(1) as uint32);
    } else {
        bufHdr = GetBufferDescriptor((buffer - 1) as uint32);
    }

    /* pinned, so OK to read tag without spinlock */
    *rlocator = BufTagGetRelFileLocator(&raw const (*bufHdr).tag);
    *forknum = BufTagGetForkNum(&raw const (*bufHdr).tag);
    *blknum = (*bufHdr).tag.blockNum;
}

/*
 * FlushBuffer
 *		Physically write out a shared buffer.
 *
 * NOTE: this actually just passes the buffer contents to the kernel; the
 * real write to disk won't happen until the kernel feels like it.  This
 * is okay from our point of view since we can redo the changes from WAL.
 * However, we will need to force the changes to disk via fsync before
 * we can checkpoint WAL.
 *
 * The caller must hold a pin on the buffer and have
 * (share-)exclusively-locked the buffer contents.
 *
 * If the caller has an smgr reference for the buffer's relation, pass it
 * as the second parameter.  If not, pass NULL.
 */
unsafe fn FlushBuffer(
    buf: *mut BufferDesc,
    mut reln: SMgrRelation,
    io_object: IOObject,
    io_context: IOContext,
) {
    let recptr: XLogRecPtr;
    let mut errcallback: ErrorContextCallback = zeroed(); /* uninitialized in the C */
    let io_start: instr_time;
    let bufBlock: Block;

    Assert!(
        BufferLockHeldByMeInMode(buf, BUFFER_LOCK_EXCLUSIVE)
            || BufferLockHeldByMeInMode(buf, BUFFER_LOCK_SHARE_EXCLUSIVE)
    );

    /*
     * Try to start an I/O operation.  If StartBufferIO returns false, then
     * someone else flushed the buffer before we could, so we need not do
     * anything.
     */
    if StartSharedBufferIO(buf, false, true, null_mut()) == BUFFER_IO_ALREADY_DONE {
        return;
    }

    /* Setup error traceback support for ereport() */
    errcallback.callback = Some(shared_buffer_write_error_callback);
    errcallback.arg = buf as *mut c_void;
    errcallback.previous = error_context_stack;
    error_context_stack = &raw mut errcallback;

    /* Find smgr relation for buffer */
    if reln.is_null() {
        reln = smgropen(
            BufTagGetRelFileLocator(&raw const (*buf).tag),
            INVALID_PROC_NUMBER,
        );
    }

    /*
     * TRACE_POSTGRESQL_BUFFER_FLUSH_START(BufTagGetForkNum(&buf->tag),
     * 									buf->tag.blockNum,
     * 									reln->smgr_rlocator.locator.spcOid,
     * 									reln->smgr_rlocator.locator.dbOid,
     * 									reln->smgr_rlocator.locator.relNumber);
     */

    /*
     * As we hold at least a share-exclusive lock on the buffer, the LSN
     * cannot change during the flush (and thus can't be torn).
     */
    recptr = BufferGetLSN(buf);

    /*
     * Force XLOG flush up to buffer's LSN.  This implements the basic WAL
     * rule that log updates must hit disk before any of the data-file changes
     * they describe do.
     *
     * However, this rule does not apply to unlogged relations, which will be
     * lost after a crash anyway.  Most unlogged relation pages do not bear
     * LSNs since we never emit WAL records for them, and therefore flushing
     * up through the buffer LSN would be useless, but harmless.  However,
     * some index AMs use LSNs internally to detect concurrent page
     * modifications, and therefore unlogged index pages bear "fake" LSNs
     * generated by XLogGetFakeLSN.  It is unlikely but possible that the fake
     * LSN counter could advance past the WAL insertion point; and if it did
     * happen, attempting to flush WAL through that location would fail, with
     * disastrous system-wide consequences.  To make sure that can't happen,
     * skip the flush if the buffer isn't permanent.
     */
    if (pg_atomic_read_u64(&raw mut (*buf).state) & BM_PERMANENT) != 0 {
        XLogFlush(recptr);
    }

    /*
     * Now it's safe to write the buffer to disk. Note that no one else should
     * have been able to write it, while we were busy with log flushing,
     * because we got the exclusive right to perform I/O by setting the
     * BM_IO_IN_PROGRESS bit.
     */
    bufBlock = BufHdrGetBlock(buf);

    /* Update page checksum if desired. */
    PageSetChecksum(bufBlock as Page, (*buf).tag.blockNum);

    io_start = pgstat_prepare_io_time(track_io_timing);

    smgrwrite(
        reln,
        BufTagGetForkNum(&raw const (*buf).tag),
        (*buf).tag.blockNum,
        bufBlock,
        false,
    );

    /*
     * When a strategy is in use, only flushes of dirty buffers already in the
     * strategy ring are counted as strategy writes (IOCONTEXT
     * [BULKREAD|BULKWRITE|VACUUM] IOOP_WRITE) for the purpose of IO
     * statistics tracking.
     *
     * If a shared buffer initially added to the ring must be flushed before
     * being used, this is counted as an IOCONTEXT_NORMAL IOOP_WRITE.
     *
     * If a shared buffer which was added to the ring later because the
     * current strategy buffer is pinned or in use or because all strategy
     * buffers were dirty and rejected (for BAS_BULKREAD operations only)
     * requires flushing, this is counted as an IOCONTEXT_NORMAL IOOP_WRITE
     * (from_ring will be false).
     *
     * When a strategy is not in use, the write can only be a "regular" write
     * of a dirty shared buffer (IOCONTEXT_NORMAL IOOP_WRITE).
     */
    /* BLCKSZ, an int, is converted to the uint64 parameter */
    pgstat_count_io_op_time(
        io_object,
        io_context,
        IOOP_WRITE,
        io_start,
        1,
        BLCKSZ as uint64,
    );

    pgBufferUsage.shared_blks_written = pgBufferUsage.shared_blks_written.wrapping_add(1);

    /*
     * Mark the buffer as clean and end the BM_IO_IN_PROGRESS state.
     */
    TerminateBufferIO(buf, true, 0, true, false);

    /*
     * TRACE_POSTGRESQL_BUFFER_FLUSH_DONE(BufTagGetForkNum(&buf->tag),
     * 								   buf->tag.blockNum,
     * 								   reln->smgr_rlocator.locator.spcOid,
     * 								   reln->smgr_rlocator.locator.dbOid,
     * 								   reln->smgr_rlocator.locator.relNumber);
     */

    /* Pop the error context stack */
    error_context_stack = errcallback.previous;
}

/*
 * Convenience wrapper around FlushBuffer() that locks/unlocks the buffer
 * before/after calling FlushBuffer().
 */
unsafe fn FlushUnlockedBuffer(
    buf: *mut BufferDesc,
    reln: SMgrRelation,
    io_object: IOObject,
    io_context: IOContext,
) {
    let buffer: Buffer = BufferDescriptorGetBuffer(buf);

    BufferLockAcquire(buffer, buf, BUFFER_LOCK_SHARE_EXCLUSIVE);
    FlushBuffer(buf, reln, io_object, io_context);
    BufferLockUnlock(buffer, buf);
}

/*
 * RelationGetNumberOfBlocksInFork
 *		Determines the current number of pages in the specified relation fork.
 *
 * Note that the accuracy of the result will depend on the details of the
 * relation's storage. For builtin AMs it'll be accurate, but for external AMs
 * it might not be.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RelationGetNumberOfBlocksInFork(
    relation: Relation,
    forkNum: ForkNumber,
) -> BlockNumber {
    if RELKIND_HAS_TABLE_AM((*(*relation).rd_rel).relkind) {
        /*
         * Not every table AM uses BLCKSZ wide fixed size blocks. Therefore
         * tableam returns the size in bytes - but for the purpose of this
         * routine, we want the number of blocks. Therefore divide, rounding
         * up.
         */
        let szbytes: uint64;

        szbytes = table_relation_size(relation, forkNum);

        /* in uint64 (BLCKSZ converted), the quotient converted to BlockNumber */
        return (szbytes.wrapping_add((BLCKSZ - 1) as uint64) / BLCKSZ as uint64) as BlockNumber;
    } else if RELKIND_HAS_STORAGE((*(*relation).rd_rel).relkind) {
        return smgrnblocks(RelationGetSmgr(relation), forkNum);
    } else {
        Assert!(false);
    }

    return 0; /* keep compiler quiet */
}

/*
 * BufferIsPermanent
 *		Determines whether a buffer will potentially still be around after
 *		a crash.  Caller must hold a buffer pin.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufferIsPermanent(buffer: Buffer) -> bool {
    let bufHdr: *mut BufferDesc;

    /* Local buffers are used only for temp relations. */
    if BufferIsLocal(buffer) {
        return false;
    }

    /* Make sure we've got a real buffer, and that we hold a pin on it. */
    Assert!(BufferIsValid(buffer));
    Assert!(BufferIsPinned(buffer));

    /*
     * BM_PERMANENT can't be changed while we hold a pin on the buffer, so we
     * need not bother with the buffer header spinlock.  Even if someone else
     * changes the buffer header state while we're doing this, the state is
     * changed atomically, so we'll read the old value or the new value, but
     * not random garbage.
     */
    bufHdr = GetBufferDescriptor((buffer - 1) as uint32);
    return (pg_atomic_read_u64(&raw mut (*bufHdr).state) & BM_PERMANENT) != 0;
}

/*
 * BufferGetLSNAtomic
 *		Retrieves the LSN of the buffer atomically.
 *
 * This is necessary for some callers who may only hold a share lock on
 * the buffer. A share lock allows a concurrent backend to set hint bits
 * on the page, which in turn may require a WAL record to be emitted.
 *
 * On platforms with 8 byte atomic reads/writes, we don't need to do any
 * additional locking. On platforms not supporting such 8 byte atomic
 * reads/writes, we need to actually take the header lock.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufferGetLSNAtomic(buffer: Buffer) -> XLogRecPtr {
    /* Make sure we've got a real buffer, and that we hold a pin on it. */
    Assert!(BufferIsValid(buffer));
    Assert!(BufferIsPinned(buffer));

    /*
     * #ifdef PG_HAVE_8BYTE_SINGLE_COPY_ATOMICITY: defined by the
     * architecture's header (port/atomics/arch-*.h) on the targets listed;
     * the same test as pg_atomic_read_u64's twin (port/atomics.rs).
     */
    #[cfg(any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        target_arch = "powerpc",
        target_arch = "powerpc64"
    ))]
    {
        return PageGetLSN(BufferGetPage(buffer));
    }
    /* #else */
    #[cfg(not(any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        target_arch = "powerpc",
        target_arch = "powerpc64"
    )))]
    {
        let page: *mut c_char = BufferGetPage(buffer);
        let bufHdr: *mut BufferDesc;
        let lsn: XLogRecPtr;

        /*
         * If we don't need locking for correctness, fastpath out.
         */
        if !XLogHintBitIsNeeded() || BufferIsLocal(buffer) {
            return PageGetLSN(page);
        }

        bufHdr = GetBufferDescriptor((buffer - 1) as uint32);
        LockBufHdr(bufHdr);
        lsn = PageGetLSN(page);
        UnlockBufHdr(bufHdr);

        return lsn;
    }
    /* #endif */
}

/* ---------------------------------------------------------------------
 *		DropRelationBuffers
 *
 *		This function removes from the buffer pool all the pages of the
 *		specified relation forks that have block numbers >= firstDelBlock.
 *		(In particular, with firstDelBlock = 0, all pages are removed.)
 *		Dirty pages are simply dropped, without bothering to write them
 *		out first.  Therefore, this is NOT rollback-able, and so should be
 *		used only with extreme caution!
 *
 *		Currently, this is called only from smgr.c when the underlying file
 *		is about to be deleted or truncated (firstDelBlock is needed for
 *		the truncation case).  The data in the affected pages would therefore
 *		be deleted momentarily anyway, and there is no point in writing it.
 *		It is the responsibility of higher-level code to ensure that the
 *		deletion or truncation does not lose any data that could be needed
 *		later.  It is also the responsibility of higher-level code to ensure
 *		that no other process could be trying to load more pages of the
 *		relation into buffers.
 * --------------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DropRelationBuffers(
    smgr_reln: SMgrRelation,
    forkNum: *mut ForkNumber,
    nforks: c_int,
    firstDelBlock: *mut BlockNumber,
) {
    let mut i: c_int;
    let mut j: c_int;
    let rlocator: RelFileLocatorBackend;
    /* uninitialized in the C; nForkBlock[i] is *nForkBlock_p.offset(i) */
    let mut nForkBlock: [BlockNumber; MAX_FORKNUM as usize] = [0; MAX_FORKNUM as usize];
    let nForkBlock_p: *mut BlockNumber = (&raw mut nForkBlock).cast::<BlockNumber>();
    let mut nBlocksToInvalidate: uint64 = 0;

    rlocator = (*smgr_reln).smgr_rlocator;

    /* If it's a local relation, it's localbuf.c's problem. */
    if RelFileLocatorBackendIsTemp(rlocator) {
        if rlocator.backend == MyProcNumber {
            DropRelationLocalBuffers(rlocator.locator, forkNum, nforks, firstDelBlock);
        }

        return;
    }

    /*
     * To remove all the pages of the specified relation forks from the buffer
     * pool, we need to scan the entire buffer pool but we can optimize it by
     * finding the buffers from BufMapping table provided we know the exact
     * size of each fork of the relation. The exact size is required to ensure
     * that we don't leave any buffer for the relation being dropped as
     * otherwise the background writer or checkpointer can lead to a PANIC
     * error while flushing buffers corresponding to files that don't exist.
     *
     * To know the exact size, we rely on the size cached for each fork by us
     * during recovery which limits the optimization to recovery and on
     * standbys but we can easily extend it once we have shared cache for
     * relation size.
     *
     * In recovery, we cache the value returned by the first lseek(SEEK_END)
     * and the future writes keeps the cached value up-to-date. See
     * smgrextend. It is possible that the value of the first lseek is smaller
     * than the actual number of existing blocks in the file due to buggy
     * Linux kernels that might not have accounted for the recent write. But
     * that should be fine because there must not be any buffers after that
     * file size.
     */
    i = 0;
    while i < nforks {
        /* Get the number of blocks for a relation's fork */
        *nForkBlock_p.offset(i as isize) =
            smgrnblocks_cached(smgr_reln, *forkNum.offset(i as isize));

        if *nForkBlock_p.offset(i as isize) == InvalidBlockNumber {
            nBlocksToInvalidate = InvalidBlockNumber as uint64;
            break;
        }

        /* calculate the number of blocks to be invalidated */
        /* the difference in BlockNumber (uint32, wrapping), then converted */
        nBlocksToInvalidate = nBlocksToInvalidate.wrapping_add(
            (*nForkBlock_p.offset(i as isize)).wrapping_sub(*firstDelBlock.offset(i as isize))
                as uint64,
        );
        i += 1;
    }

    /*
     * We apply the optimization iff the total number of blocks to invalidate
     * is below the BUF_DROP_FULL_SCAN_THRESHOLD.
     */
    /* BlockNumberIsValid takes a BlockNumber: the uint64 is converted */
    if BlockNumberIsValid(nBlocksToInvalidate as BlockNumber)
        && nBlocksToInvalidate < BUF_DROP_FULL_SCAN_THRESHOLD()
    {
        j = 0;
        while j < nforks {
            FindAndDropRelationBuffers(
                rlocator.locator,
                *forkNum.offset(j as isize),
                *nForkBlock_p.offset(j as isize),
                *firstDelBlock.offset(j as isize),
            );
            j += 1;
        }
        return;
    }

    i = 0;
    while i < NBuffers {
        let bufHdr: *mut BufferDesc = GetBufferDescriptor(i as uint32);

        /*
         * We can make this a tad faster by prechecking the buffer tag before
         * we attempt to lock the buffer; this saves a lot of lock
         * acquisitions in typical cases.  It should be safe because the
         * caller must have AccessExclusiveLock on the relation, or some other
         * reason to be certain that no one is loading new pages of the rel
         * into the buffer pool.  (Otherwise we might well miss such pages
         * entirely.)  Therefore, while the tag might be changing while we
         * look at it, it can't be changing *to* a value we care about, only
         * *away* from such a value.  So false negatives are impossible, and
         * false positives are safe because we'll recheck after getting the
         * buffer lock.
         *
         * We could check forkNum and blockNum as well as the rlocator, but
         * the incremental win from doing so seems small.
         */
        if !BufTagMatchesRelFileLocator(&raw const (*bufHdr).tag, &raw const rlocator.locator) {
            i += 1;
            continue;
        }

        LockBufHdr(bufHdr);

        j = 0;
        while j < nforks {
            if BufTagMatchesRelFileLocator(&raw const (*bufHdr).tag, &raw const rlocator.locator)
                && BufTagGetForkNum(&raw const (*bufHdr).tag) == *forkNum.offset(j as isize)
                && (*bufHdr).tag.blockNum >= *firstDelBlock.offset(j as isize)
            {
                InvalidateBuffer(bufHdr); /* releases spinlock */
                break;
            }
            j += 1;
        }
        if j >= nforks {
            UnlockBufHdr(bufHdr);
        }
        i += 1;
    }
}

/* &block[i][j] of DropRelationsAllBuffers' BlockNumber (*block)[MAX_FORKNUM + 1] */
#[inline(always)]
unsafe fn block_at(
    block: *mut [BlockNumber; (MAX_FORKNUM + 1) as usize],
    i: c_int,
    j: c_int,
) -> *mut BlockNumber {
    block
        .offset(i as isize)
        .cast::<BlockNumber>()
        .offset(j as isize)
}

/* ---------------------------------------------------------------------
 *		DropRelationsAllBuffers
 *
 *		This function removes from the buffer pool all the pages of all
 *		forks of the specified relations.  It's equivalent to calling
 *		DropRelationBuffers once per fork per relation with firstDelBlock = 0.
 *		--------------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DropRelationsAllBuffers(smgr_reln: *mut SMgrRelation, nlocators: c_int) {
    let mut i: c_int;
    let mut n: c_int = 0;
    let rels: *mut SMgrRelation;
    let block: *mut [BlockNumber; (MAX_FORKNUM + 1) as usize];
    let mut nBlocksToInvalidate: uint64 = 0;
    let locators: *mut RelFileLocator;
    let mut cached: bool = true;
    let use_bsearch: bool;

    if nlocators == 0 {
        return;
    }

    rels = palloc_array::<SMgrRelation>(nlocators as Size); /* non-local relations */

    /* If it's a local relation, it's localbuf.c's problem. */
    i = 0;
    while i < nlocators {
        if RelFileLocatorBackendIsTemp((**smgr_reln.offset(i as isize)).smgr_rlocator) {
            if (**smgr_reln.offset(i as isize)).smgr_rlocator.backend == MyProcNumber {
                DropRelationAllLocalBuffers((**smgr_reln.offset(i as isize)).smgr_rlocator.locator);
            }
        } else {
            /* rels[n++] = smgr_reln[i]; n < nlocators */
            *rels.offset(n as isize) = *smgr_reln.offset(i as isize);
            n += 1;
        }
        i += 1;
    }

    /*
     * If there are no non-local relations, then we're done. Release the
     * memory and return.
     */
    if n == 0 {
        pfree(rels as *mut c_void);
        return;
    }

    /*
     * This is used to remember the number of blocks for all the relations
     * forks.
     */
    /* sizeof(BlockNumber) * n * (MAX_FORKNUM + 1): in size_t, n converted */
    block = palloc(
        size_of::<BlockNumber>()
            .wrapping_mul(n as Size)
            .wrapping_mul((MAX_FORKNUM + 1) as Size),
    ) as *mut [BlockNumber; (MAX_FORKNUM + 1) as usize];

    /*
     * We can avoid scanning the entire buffer pool if we know the exact size
     * of each of the given relation forks. See DropRelationBuffers.
     */
    i = 0;
    while i < n && cached {
        let mut j: c_int = 0;
        while j <= MAX_FORKNUM {
            /* Get the number of blocks for a relation's fork. */
            *block_at(block, i, j) = smgrnblocks_cached(*rels.offset(i as isize), j);

            /* We need to only consider the relation forks that exists. */
            if *block_at(block, i, j) == InvalidBlockNumber {
                if !smgrexists(*rels.offset(i as isize), j) {
                    j += 1;
                    continue;
                }
                cached = false;
                break;
            }

            /* calculate the total number of blocks to be invalidated */
            nBlocksToInvalidate =
                nBlocksToInvalidate.wrapping_add(*block_at(block, i, j) as uint64);
            j += 1;
        }
        i += 1;
    }

    /*
     * We apply the optimization iff the total number of blocks to invalidate
     * is below the BUF_DROP_FULL_SCAN_THRESHOLD.
     */
    if cached && nBlocksToInvalidate < BUF_DROP_FULL_SCAN_THRESHOLD() {
        i = 0;
        while i < n {
            let mut j: c_int = 0;
            while j <= MAX_FORKNUM {
                /* ignore relation forks that doesn't exist */
                if !BlockNumberIsValid(*block_at(block, i, j)) {
                    j += 1;
                    continue;
                }

                /* drop all the buffers for a particular relation fork */
                FindAndDropRelationBuffers(
                    (**rels.offset(i as isize)).smgr_rlocator.locator,
                    j,
                    *block_at(block, i, j),
                    0,
                );
                j += 1;
            }
            i += 1;
        }

        pfree(block as *mut c_void);
        pfree(rels as *mut c_void);
        return;
    }

    pfree(block as *mut c_void);
    locators = palloc_array::<RelFileLocator>(n as Size); /* non-local relations */
    i = 0;
    while i < n {
        *locators.offset(i as isize) = (**rels.offset(i as isize)).smgr_rlocator.locator;
        i += 1;
    }

    /*
     * For low number of relations to drop just use a simple walk through, to
     * save the bsearch overhead. The threshold to use is rather a guess than
     * an exactly determined value, as it depends on many factors (CPU and RAM
     * speeds, amount of shared buffers etc.).
     */
    use_bsearch = n > RELS_BSEARCH_THRESHOLD;

    /* sort the list of rlocators if necessary */
    if use_bsearch {
        qsort(
            locators,
            n as usize,
            size_of::<RelFileLocator>(),
            rlocator_comparator,
        );
    }

    i = 0;
    while i < NBuffers {
        let mut rlocator: *mut RelFileLocator = null_mut();
        let bufHdr: *mut BufferDesc = GetBufferDescriptor(i as uint32);

        /*
         * As in DropRelationBuffers, an unlocked precheck should be safe and
         * saves some cycles.
         */

        if !use_bsearch {
            let mut j: c_int;

            j = 0;
            while j < n {
                if BufTagMatchesRelFileLocator(
                    &raw const (*bufHdr).tag,
                    locators.offset(j as isize),
                ) {
                    rlocator = locators.offset(j as isize);
                    break;
                }
                j += 1;
            }
        } else {
            let locator: RelFileLocator;

            locator = BufTagGetRelFileLocator(&raw const (*bufHdr).tag);
            rlocator = bsearch(
                (&raw const locator).cast::<c_void>(),
                locators as *const c_void,
                n as usize,
                size_of::<RelFileLocator>(),
                Some(rlocator_comparator),
            ) as *mut RelFileLocator;
        }

        /* buffer doesn't belong to any of the given relfilelocators; skip it */
        if rlocator.is_null() {
            i += 1;
            continue;
        }

        LockBufHdr(bufHdr);
        if BufTagMatchesRelFileLocator(&raw const (*bufHdr).tag, rlocator) {
            InvalidateBuffer(bufHdr); /* releases spinlock */
        } else {
            UnlockBufHdr(bufHdr);
        }
        i += 1;
    }

    pfree(locators as *mut c_void);
    pfree(rels as *mut c_void);
}

/* ---------------------------------------------------------------------
 *		FindAndDropRelationBuffers
 *
 *		This function performs look up in BufMapping table and removes from the
 *		buffer pool all the pages of the specified relation fork that has block
 *		number >= firstDelBlock. (In particular, with firstDelBlock = 0, all
 *		pages are removed.)
 * --------------------------------------------------------------------
 */
unsafe fn FindAndDropRelationBuffers(
    rlocator: RelFileLocator,
    forkNum: ForkNumber,
    nForkBlock: BlockNumber,
    firstDelBlock: BlockNumber,
) {
    let mut curBlock: BlockNumber;

    curBlock = firstDelBlock;
    while curBlock < nForkBlock {
        let bufHash: uint32; /* hash value for tag */
        let mut bufTag: MaybeUninit<BufferTag> = MaybeUninit::uninit(); /* identity of requested block */
        let bufPartitionLock: *mut LWLock; /* buffer partition lock for it */
        let buf_id: c_int;
        let bufHdr: *mut BufferDesc;

        /* create a tag so we can lookup the buffer */
        InitBufferTag(bufTag.as_mut_ptr(), &raw const rlocator, forkNum, curBlock);

        /* determine its hash code and partition lock ID */
        bufHash = BufTableHashCode(bufTag.as_mut_ptr());
        bufPartitionLock = BufMappingPartitionLock(bufHash);

        /* Check that it is in the buffer pool. If not, do nothing. */
        LWLockAcquire(bufPartitionLock, LW_SHARED);
        buf_id = BufTableLookup(bufTag.as_mut_ptr(), bufHash);
        LWLockRelease(bufPartitionLock);

        if buf_id < 0 {
            curBlock += 1;
            continue;
        }

        bufHdr = GetBufferDescriptor(buf_id as uint32);

        /*
         * We need to lock the buffer header and recheck if the buffer is
         * still associated with the same block because the buffer could be
         * evicted by some other backend loading blocks for a different
         * relation after we release lock on the BufMapping table.
         */
        LockBufHdr(bufHdr);

        if BufTagMatchesRelFileLocator(&raw const (*bufHdr).tag, &raw const rlocator)
            && BufTagGetForkNum(&raw const (*bufHdr).tag) == forkNum
            && (*bufHdr).tag.blockNum >= firstDelBlock
        {
            InvalidateBuffer(bufHdr); /* releases spinlock */
        } else {
            UnlockBufHdr(bufHdr);
        }
        curBlock += 1;
    }
}

/* ---------------------------------------------------------------------
 *		DropDatabaseBuffers
 *
 *		This function removes all the buffers in the buffer cache for a
 *		particular database.  Dirty pages are simply dropped, without
 *		bothering to write them out first.  This is used when we destroy a
 *		database, to avoid trying to flush data to disk when the directory
 *		tree no longer exists.  Implementation is pretty similar to
 *		DropRelationBuffers() which is for destroying just one relation.
 * --------------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DropDatabaseBuffers(dbid: Oid) {
    let mut i: c_int;

    /*
     * We needn't consider local buffers, since by assumption the target
     * database isn't our own.
     */

    i = 0;
    while i < NBuffers {
        let bufHdr: *mut BufferDesc = GetBufferDescriptor(i as uint32);

        /*
         * As in DropRelationBuffers, an unlocked precheck should be safe and
         * saves some cycles.
         */
        if (*bufHdr).tag.dbOid != dbid {
            i += 1;
            continue;
        }

        LockBufHdr(bufHdr);
        if (*bufHdr).tag.dbOid == dbid {
            InvalidateBuffer(bufHdr); /* releases spinlock */
        } else {
            UnlockBufHdr(bufHdr);
        }
        i += 1;
    }
}

/* ---------------------------------------------------------------------
 *		FlushRelationBuffers
 *
 *		This function writes all dirty pages of a relation out to disk
 *		(or more accurately, out to kernel disk buffers), ensuring that the
 *		kernel has an up-to-date view of the relation.
 *
 *		Generally, the caller should be holding AccessExclusiveLock on the
 *		target relation to ensure that no other backend is busy dirtying
 *		more blocks of the relation; the effects can't be expected to last
 *		after the lock is released.
 *
 *		XXX currently it sequentially searches the buffer pool, should be
 *		changed to more clever ways of searching.  This routine is not
 *		used in any performance-critical code paths, so it's not worth
 *		adding additional overhead to normal paths to make it go faster.
 * --------------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FlushRelationBuffers(rel: Relation) {
    let mut i: c_int;
    let mut bufHdr: *mut BufferDesc;
    let srel: SMgrRelation = RelationGetSmgr(rel);

    if RelationUsesLocalBuffers(rel) {
        i = 0;
        while i < NLocBuffer {
            /* the C assigns it in the test below and never reads it again */
            let buf_state: uint64;

            bufHdr = GetLocalBufferDescriptor(i as uint32);
            if BufTagMatchesRelFileLocator(&raw const (*bufHdr).tag, &raw const (*rel).rd_locator)
                && ({
                    buf_state = pg_atomic_read_u64(&raw mut (*bufHdr).state);
                    buf_state
                } & (BM_VALID | BM_DIRTY))
                    == (BM_VALID | BM_DIRTY)
            {
                let mut errcallback: ErrorContextCallback = zeroed(); /* uninitialized in the C */

                /* Setup error traceback support for ereport() */
                errcallback.callback = Some(local_buffer_write_error_callback);
                errcallback.arg = bufHdr as *mut c_void;
                errcallback.previous = error_context_stack;
                error_context_stack = &raw mut errcallback;

                /* Make sure we can handle the pin */
                ReservePrivateRefCountEntry();
                ResourceOwnerEnlarge(CurrentResourceOwner);

                /*
                 * Pin/unpin mostly to make valgrind work, but it also seems
                 * like the right thing to do.
                 */
                PinLocalBuffer(bufHdr, false);

                FlushLocalBuffer(bufHdr, srel);

                UnpinLocalBuffer(BufferDescriptorGetBuffer(bufHdr));

                /* Pop the error context stack */
                error_context_stack = errcallback.previous;
            }
            i += 1;
        }

        return;
    }

    i = 0;
    while i < NBuffers {
        let buf_state: uint64;

        bufHdr = GetBufferDescriptor(i as uint32);

        /*
         * As in DropRelationBuffers, an unlocked precheck should be safe and
         * saves some cycles.
         */
        if !BufTagMatchesRelFileLocator(&raw const (*bufHdr).tag, &raw const (*rel).rd_locator) {
            i += 1;
            continue;
        }

        /* Make sure we can handle the pin */
        ReservePrivateRefCountEntry();
        ResourceOwnerEnlarge(CurrentResourceOwner);

        buf_state = LockBufHdr(bufHdr);
        if BufTagMatchesRelFileLocator(&raw const (*bufHdr).tag, &raw const (*rel).rd_locator)
            && (buf_state & (BM_VALID | BM_DIRTY)) == (BM_VALID | BM_DIRTY)
        {
            PinBuffer_Locked(bufHdr);
            FlushUnlockedBuffer(bufHdr, srel, IOOBJECT_RELATION, IOCONTEXT_NORMAL);
            UnpinBuffer(bufHdr);
        } else {
            UnlockBufHdr(bufHdr);
        }
        i += 1;
    }
}

/* ---------------------------------------------------------------------
 *		FlushRelationsAllBuffers
 *
 *		This function flushes out of the buffer pool all the pages of all
 *		forks of the specified smgr relations.  It's equivalent to calling
 *		FlushRelationBuffers once per relation.  The relations are assumed not
 *		to use local buffers.
 * --------------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FlushRelationsAllBuffers(smgrs: *mut SMgrRelation, nrels: c_int) {
    let mut i: c_int;
    let srels: *mut SMgrSortArray;
    let use_bsearch: bool;

    if nrels == 0 {
        return;
    }

    /* fill-in array for qsort */
    srels = palloc_array::<SMgrSortArray>(nrels as Size);

    i = 0;
    while i < nrels {
        Assert!(!RelFileLocatorBackendIsTemp(
            (**smgrs.offset(i as isize)).smgr_rlocator
        ));

        (*srels.offset(i as isize)).rlocator = (**smgrs.offset(i as isize)).smgr_rlocator.locator;
        (*srels.offset(i as isize)).srel = *smgrs.offset(i as isize);
        i += 1;
    }

    /*
     * Save the bsearch overhead for low number of relations to sync. See
     * DropRelationsAllBuffers for details.
     */
    use_bsearch = nrels > RELS_BSEARCH_THRESHOLD;

    /* sort the list of SMgrRelations if necessary */
    if use_bsearch {
        qsort(
            srels,
            nrels as usize,
            size_of::<SMgrSortArray>(),
            rlocator_comparator,
        );
    }

    i = 0;
    while i < NBuffers {
        let mut srelent: *mut SMgrSortArray = null_mut();
        let bufHdr: *mut BufferDesc = GetBufferDescriptor(i as uint32);
        let buf_state: uint64;

        /*
         * As in DropRelationBuffers, an unlocked precheck should be safe and
         * saves some cycles.
         */

        if !use_bsearch {
            let mut j: c_int;

            j = 0;
            while j < nrels {
                if BufTagMatchesRelFileLocator(
                    &raw const (*bufHdr).tag,
                    &raw const (*srels.offset(j as isize)).rlocator,
                ) {
                    srelent = srels.offset(j as isize);
                    break;
                }
                j += 1;
            }
        } else {
            let rlocator: RelFileLocator;

            rlocator = BufTagGetRelFileLocator(&raw const (*bufHdr).tag);
            srelent = bsearch(
                (&raw const rlocator).cast::<c_void>(),
                srels as *const c_void,
                nrels as usize,
                size_of::<SMgrSortArray>(),
                Some(rlocator_comparator),
            ) as *mut SMgrSortArray;
        }

        /* buffer doesn't belong to any of the given relfilelocators; skip it */
        if srelent.is_null() {
            i += 1;
            continue;
        }

        /* Make sure we can handle the pin */
        ReservePrivateRefCountEntry();
        ResourceOwnerEnlarge(CurrentResourceOwner);

        buf_state = LockBufHdr(bufHdr);
        if BufTagMatchesRelFileLocator(&raw const (*bufHdr).tag, &raw const (*srelent).rlocator)
            && (buf_state & (BM_VALID | BM_DIRTY)) == (BM_VALID | BM_DIRTY)
        {
            PinBuffer_Locked(bufHdr);
            FlushUnlockedBuffer(bufHdr, (*srelent).srel, IOOBJECT_RELATION, IOCONTEXT_NORMAL);
            UnpinBuffer(bufHdr);
        } else {
            UnlockBufHdr(bufHdr);
        }
        i += 1;
    }

    pfree(srels as *mut c_void);
}

/* ---------------------------------------------------------------------
 *		RelationCopyStorageUsingBuffer
 *
 *		Copy fork's data using bufmgr.  Same as RelationCopyStorage but instead
 *		of using smgrread and smgrextend this will copy using bufmgr APIs.
 *
 *		Refer comments atop CreateAndCopyRelationData() for details about
 *		'permanent' parameter.
 * --------------------------------------------------------------------
 */
unsafe fn RelationCopyStorageUsingBuffer(
    srclocator: RelFileLocator,
    dstlocator: RelFileLocator,
    forkNum: ForkNumber,
    permanent: bool,
) {
    let mut srcBuf: Buffer;
    let mut dstBuf: Buffer;
    let mut srcPage: Page;
    let mut dstPage: Page;
    let use_wal: bool;
    let nblocks: BlockNumber;
    let mut blkno: BlockNumber;
    let mut buf: MaybeUninit<PGIOAlignedBlock> = MaybeUninit::uninit();
    let bstrategy_src: BufferAccessStrategy;
    let bstrategy_dst: BufferAccessStrategy;
    let mut p: BlockRangeReadStreamPrivate = zeroed(); /* uninitialized in the C */
    let src_stream: *mut ReadStream;
    let src_smgr: SMgrRelation;

    /*
     * In general, we want to write WAL whenever wal_level > 'minimal', but we
     * can skip it when copying any fork of an unlogged relation other than
     * the init fork.
     */
    use_wal = XLogIsNeeded() && (permanent || forkNum == INIT_FORKNUM);

    /* Get number of blocks in the source relation. */
    nblocks = smgrnblocks(smgropen(srclocator, INVALID_PROC_NUMBER), forkNum);

    /* Nothing to copy; just return. */
    if nblocks == 0 {
        return;
    }

    /*
     * Bulk extend the destination relation of the same size as the source
     * relation before starting to copy block by block.
     */
    memset(
        (&raw mut (*buf.as_mut_ptr()).data).cast::<c_void>(),
        0,
        BLCKSZ as usize,
    );
    smgrextend(
        smgropen(dstlocator, INVALID_PROC_NUMBER),
        forkNum,
        nblocks - 1,
        (&raw const (*buf.as_ptr()).data).cast::<c_void>(),
        true,
    );

    /* This is a bulk operation, so use buffer access strategies. */
    bstrategy_src = GetAccessStrategy(BAS_BULKREAD);
    bstrategy_dst = GetAccessStrategy(BAS_BULKWRITE);

    /* Initialize streaming read */
    p.current_blocknum = 0;
    p.last_exclusive = nblocks;
    src_smgr = smgropen(srclocator, INVALID_PROC_NUMBER);

    /*
     * It is safe to use batchmode as block_range_read_stream_cb takes no
     * locks.
     */
    src_stream = read_stream_begin_smgr_relation(
        READ_STREAM_FULL | READ_STREAM_USE_BATCHING,
        bstrategy_src,
        src_smgr,
        (if permanent {
            RELPERSISTENCE_PERMANENT
        } else {
            RELPERSISTENCE_UNLOGGED
        }) as c_char,
        forkNum,
        Some(block_range_read_stream_cb),
        (&raw mut p).cast::<c_void>(),
        0,
    );

    /* Iterate over each block of the source relation file. */
    blkno = 0;
    while blkno < nblocks {
        CHECK_FOR_INTERRUPTS();

        /* Read block from source relation. */
        srcBuf = read_stream_next_buffer(src_stream, null_mut());
        LockBuffer(srcBuf, BUFFER_LOCK_SHARE);
        srcPage = BufferGetPage(srcBuf);

        dstBuf = ReadBufferWithoutRelcache(
            dstlocator,
            forkNum,
            BufferGetBlockNumber(srcBuf),
            RBM_ZERO_AND_LOCK,
            bstrategy_dst,
            permanent,
        );
        dstPage = BufferGetPage(dstBuf);

        START_CRIT_SECTION();

        /* Copy page data from the source to the destination. */
        memcpy(
            dstPage as *mut c_void,
            srcPage as *const c_void,
            BLCKSZ as usize,
        );
        MarkBufferDirty(dstBuf);

        /* WAL-log the copied page. */
        if use_wal {
            log_newpage_buffer(dstBuf, true);
        }

        END_CRIT_SECTION();

        UnlockReleaseBuffer(dstBuf);
        UnlockReleaseBuffer(srcBuf);
        blkno += 1;
    }
    Assert!(read_stream_next_buffer(src_stream, null_mut()) == InvalidBuffer);
    read_stream_end(src_stream);

    FreeAccessStrategy(bstrategy_src);
    FreeAccessStrategy(bstrategy_dst);
}

/* ---------------------------------------------------------------------
 *		CreateAndCopyRelationData
 *
 *		Create destination relation storage and copy all forks from the
 *		source relation to the destination.
 *
 *		Pass permanent as true for permanent relations and false for
 *		unlogged relations.  Currently this API is not supported for
 *		temporary relations.
 * --------------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateAndCopyRelationData(
    src_rlocator: RelFileLocator,
    dst_rlocator: RelFileLocator,
    permanent: bool,
) {
    let relpersistence: c_char;
    let src_rel: SMgrRelation;
    let dst_rel: SMgrRelation;

    /* Set the relpersistence. */
    relpersistence = (if permanent {
        RELPERSISTENCE_PERMANENT
    } else {
        RELPERSISTENCE_UNLOGGED
    }) as c_char;

    src_rel = smgropen(src_rlocator, INVALID_PROC_NUMBER);
    dst_rel = smgropen(dst_rlocator, INVALID_PROC_NUMBER);

    /*
     * Create and copy all forks of the relation.  During create database we
     * have a separate cleanup mechanism which deletes complete database
     * directory.  Therefore, each individual relation doesn't need to be
     * registered for cleanup.
     */
    RelationCreateStorage(dst_rlocator, relpersistence, false);

    /* copy main fork. */
    RelationCopyStorageUsingBuffer(src_rlocator, dst_rlocator, MAIN_FORKNUM, permanent);

    /* copy those extra forks that exist */
    let mut forkNum: ForkNumber = MAIN_FORKNUM + 1;
    while forkNum <= MAX_FORKNUM {
        if smgrexists(src_rel, forkNum) {
            smgrcreate(dst_rel, forkNum, false);

            /*
             * WAL log creation if the relation is persistent, or this is the
             * init fork of an unlogged relation.
             */
            if permanent || forkNum == INIT_FORKNUM {
                log_smgrcreate(&raw const dst_rlocator, forkNum);
            }

            /* Copy a fork's data, block by block. */
            RelationCopyStorageUsingBuffer(src_rlocator, dst_rlocator, forkNum, permanent);
        }
        forkNum += 1;
    }
}

/* ---------------------------------------------------------------------
 *		FlushDatabaseBuffers
 *
 *		This function writes all dirty pages of a database out to disk
 *		(or more accurately, out to kernel disk buffers), ensuring that the
 *		kernel has an up-to-date view of the database.
 *
 *		Generally, the caller should be holding an appropriate lock to ensure
 *		no other backend is active in the target database; otherwise more
 *		pages could get dirtied.
 *
 *		Note we don't worry about flushing any pages of temporary relations.
 *		It's assumed these wouldn't be interesting.
 * --------------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FlushDatabaseBuffers(dbid: Oid) {
    let mut i: c_int;
    let mut bufHdr: *mut BufferDesc;

    i = 0;
    while i < NBuffers {
        let buf_state: uint64;

        bufHdr = GetBufferDescriptor(i as uint32);

        /*
         * As in DropRelationBuffers, an unlocked precheck should be safe and
         * saves some cycles.
         */
        if (*bufHdr).tag.dbOid != dbid {
            i += 1;
            continue;
        }

        /* Make sure we can handle the pin */
        ReservePrivateRefCountEntry();
        ResourceOwnerEnlarge(CurrentResourceOwner);

        buf_state = LockBufHdr(bufHdr);
        if (*bufHdr).tag.dbOid == dbid
            && (buf_state & (BM_VALID | BM_DIRTY)) == (BM_VALID | BM_DIRTY)
        {
            PinBuffer_Locked(bufHdr);
            FlushUnlockedBuffer(bufHdr, null_mut(), IOOBJECT_RELATION, IOCONTEXT_NORMAL);
            UnpinBuffer(bufHdr);
        } else {
            UnlockBufHdr(bufHdr);
        }
        i += 1;
    }
}

/*
 * Flush a previously, share-exclusively or exclusively, locked and pinned
 * buffer to the OS.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FlushOneBuffer(buffer: Buffer) {
    let bufHdr: *mut BufferDesc;

    /* currently not needed, but no fundamental reason not to support */
    Assert!(!BufferIsLocal(buffer));

    Assert!(BufferIsPinned(buffer));

    bufHdr = GetBufferDescriptor((buffer - 1) as uint32);

    Assert!(BufferIsLockedByMe(buffer));

    FlushBuffer(bufHdr, null_mut(), IOOBJECT_RELATION, IOCONTEXT_NORMAL);
}

/*
 * ReleaseBuffer -- release the pin on a buffer
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReleaseBuffer(buffer: Buffer) {
    pg_func!(ReleaseBuffer);

    if !BufferIsValid(buffer) {
        elog!(ERROR, "bad buffer ID: %d", buffer);
    }

    if BufferIsLocal(buffer) {
        UnpinLocalBuffer(buffer);
    } else {
        UnpinBuffer(GetBufferDescriptor((buffer - 1) as uint32));
    }
}

/*
 * UnlockReleaseBuffer -- release the content lock and pin on a buffer
 *
 * This is just a, more efficient, shorthand for a common combination.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn UnlockReleaseBuffer(buffer: Buffer) {
    let buf: *mut BufferDesc;
    let ref_: *mut PrivateRefCountEntry;
    let mode: BufferLockMode;
    let mut sub: uint64;
    let lockstate: uint64;

    /*
     * PERF: without a stack frame when the buffer's refcount entry is in the
     * one-entry cache, in the array (it always is when it is in the cache),
     * and nobody waits for the lock or the pin.  The steps and their order
     * are 19.0's, below in UnlockReleaseBufferSlow(): forget the pin in the
     * resource owner, disown the lock, drop the local pin, forget the entry
     * when that was the last one, one atomic subtraction for lock and pin,
     * then the wake-ups, which are out of line, and RESUME_INTERRUPTS().
     */
    Assert!(BufferIsPinned(buffer));

    if BufferIsLocal(buffer) {
        UnpinLocalBuffer(buffer);
        return;
    }

    if unlikely(
        PrivateRefCountEntryLast == -1
            || (*PrivateRefCountArrayAt(PrivateRefCountEntryLast)).buffer != buffer,
    ) {
        return UnlockReleaseBufferSlow(buffer);
    }

    ResourceOwnerForgetBuffer(CurrentResourceOwner, buffer);

    buf = GetBufferDescriptor((buffer - 1) as uint32);

    /* BufferLockDisownInternal() */
    ref_ = PrivateRefCountArrayAt(PrivateRefCountEntryLast);
    mode = (*ref_).data.lockmode;
    (*ref_).data.lockmode = BUFFER_LOCK_UNLOCK;

    /* compute state modification for lock release */
    sub = BufferLockReleaseSub(mode);

    /* compute state modification for pin release */
    Assert!((*ref_).data.refcount > 0);
    (*ref_).data.refcount -= 1;

    /* no more backend local pins, reduce shared pin count */
    if likely((*ref_).data.refcount == 0) {
        /* See comment in UnpinBufferNoOwner() */
        VALGRIND_MAKE_MEM_NOACCESS(BufHdrGetBlock(buf), BLCKSZ as Size);

        /* BUF_REFCOUNT_ONE, an int, is converted to uint64 */
        sub |= BUF_REFCOUNT_ONE as uint64;

        /* ForgetPrivateRefCountEntry(ref_): the entry is in the array */
        Assert!((*ref_).data.lockmode == BUFFER_LOCK_UNLOCK);
        (*ref_).buffer = InvalidBuffer;
        *PrivateRefCountArrayKeysAt(PrivateRefCountEntryLast) = InvalidBuffer;
        ReservedRefCountSlot = PrivateRefCountEntryLast;
    }

    /* perform the lock and pin release in one atomic op */
    /* sub is converted to the int64 parameter */
    lockstate = pg_atomic_sub_fetch_u64(&raw mut (*buf).state, sub as int64);

    if unlikely((lockstate & (BM_LOCK_HAS_WAITERS | BM_PIN_COUNT_WAITER)) != 0) {
        return UnlockReleaseBufferFinish(buf, mode, lockstate);
    }

    /* nobody else can have that kind of lock */
    Assert!((lockstate & BM_LOCK_VAL_EXCLUSIVE) == 0);

    RESUME_INTERRUPTS();
}

/* UnlockReleaseBuffer() after the atomic subtraction, with waiters */
#[cold]
#[inline(never)]
unsafe fn UnlockReleaseBufferFinish(buf: *mut BufferDesc, mode: BufferLockMode, lockstate: uint64) {
    /* wake up waiters for the lock */
    BufferLockProcessRelease(buf, mode, lockstate);

    /* wake up waiter for the pin release */
    if (lockstate & BM_PIN_COUNT_WAITER) != 0 {
        WakePinCountWaiter(buf);
    }

    /*
     * Now okay to allow cancel/die interrupts again, which were held when the
     * lock was acquired.
     */
    RESUME_INTERRUPTS();
}

/* 19.0's UnlockReleaseBuffer() for a shared buffer */
#[inline(never)]
unsafe fn UnlockReleaseBufferSlow(buffer: Buffer) {
    let mode: c_int;
    let buf: *mut BufferDesc;
    let ref_: *mut PrivateRefCountEntry;
    let mut sub: uint64;
    let lockstate: uint64;

    ResourceOwnerForgetBuffer(CurrentResourceOwner, buffer);

    buf = GetBufferDescriptor((buffer - 1) as uint32);

    mode = BufferLockDisownInternal(buffer, buf);

    /* compute state modification for lock release */
    /* the int mode is converted to the BufferLockMode parameter */
    sub = BufferLockReleaseSub(mode as BufferLockMode);

    /* compute state modification for pin release */
    ref_ = GetPrivateRefCountEntry(buffer, false);
    Assert!(!ref_.is_null());
    Assert!((*ref_).data.refcount > 0);
    (*ref_).data.refcount -= 1;

    /* no more backend local pins, reduce shared pin count */
    if likely((*ref_).data.refcount == 0) {
        /* See comment in UnpinBufferNoOwner() */
        VALGRIND_MAKE_MEM_NOACCESS(BufHdrGetBlock(buf), BLCKSZ as Size);

        /* BUF_REFCOUNT_ONE, an int, is converted to uint64 */
        sub |= BUF_REFCOUNT_ONE as uint64;
        ForgetPrivateRefCountEntry(ref_);
    }

    /* perform the lock and pin release in one atomic op */
    /* sub is converted to the int64 parameter */
    lockstate = pg_atomic_sub_fetch_u64(&raw mut (*buf).state, sub as int64);

    /* wake up waiters for the lock */
    BufferLockProcessRelease(buf, mode as BufferLockMode, lockstate);

    /* wake up waiter for the pin release */
    if (lockstate & BM_PIN_COUNT_WAITER) != 0 {
        WakePinCountWaiter(buf);
    }

    /*
     * Now okay to allow cancel/die interrupts again, which were held when the
     * lock was acquired.
     */
    RESUME_INTERRUPTS();
}

/*
 * IncrBufferRefCount
 *		Increment the pin count on a buffer that we have *already* pinned
 *		at least once.
 *
 *		This function cannot be used on a buffer we do not have pinned,
 *		because it doesn't change the shared buffer state.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn IncrBufferRefCount(buffer: Buffer) {
    Assert!(BufferIsPinned(buffer));
    ResourceOwnerEnlarge(CurrentResourceOwner);
    if BufferIsLocal(buffer) {
        /* LocalRefCount[-buffer - 1]++ */
        *LocalRefCount.offset(buffer.wrapping_neg().wrapping_sub(1) as isize) += 1;
    } else {
        let ref_: *mut PrivateRefCountEntry;

        ref_ = GetPrivateRefCountEntry(buffer, true);
        Assert!(!ref_.is_null());
        (*ref_).data.refcount += 1;
    }
    ResourceOwnerRememberBuffer(CurrentResourceOwner, buffer);
}

/*
 * Shared-buffer only helper for MarkBufferDirtyHint() and
 * BufferSetHintBits16().
 *
 * This is separated out because it turns out that the repeated checks for
 * local buffers, repeated GetBufferDescriptor() and repeated reading of the
 * buffer's state sufficiently hurts the performance of BufferSetHintBits16().
 */
#[inline]
unsafe fn MarkSharedBufferDirtyHint(
    buffer: Buffer,
    bufHdr: *mut BufferDesc,
    lockstate: uint64,
    buffer_std: bool,
) {
    let page: Page = BufferGetPage(buffer);

    Assert!(GetPrivateRefCount(buffer) > 0);

    /* here, either share-exclusive or exclusive lock is OK */
    Assert!(
        BufferLockHeldByMeInMode(bufHdr, BUFFER_LOCK_EXCLUSIVE)
            || BufferLockHeldByMeInMode(bufHdr, BUFFER_LOCK_SHARE_EXCLUSIVE)
    );

    /*
     * This routine might get called many times on the same page, if we are
     * making the first scan after commit of an xact that added/deleted many
     * tuples. So, be as quick as we can if the buffer is already dirty.
     *
     * As we are holding (at least) a share-exclusive lock, nobody could have
     * cleaned or dirtied the page concurrently, so we can just rely on the
     * previously fetched value here without any danger of races.
     */
    if unlikely((lockstate & BM_DIRTY) == 0) {
        let mut lsn: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
        let mut wal_log: bool = false;
        let mut buf_state: uint64;

        /*
         * If we need to protect hint bit updates from torn writes, WAL-log a
         * full page image of the page. This full page image is only necessary
         * if the hint bit update is the first change to the page since the
         * last checkpoint.
         *
         * We don't check full_page_writes here because that logic is included
         * when we call XLogInsert() since the value changes dynamically.
         */
        if XLogHintBitIsNeeded() && (lockstate & BM_PERMANENT) != 0 {
            /*
             * If we must not write WAL, due to a relfilelocator-specific
             * condition or being in recovery, don't dirty the page.  We can
             * set the hint, just not dirty the page as a result so the hint
             * is lost when we evict the page or shutdown.
             *
             * See src/backend/storage/page/README for longer discussion.
             */
            if RecoveryInProgress()
                || RelFileLocatorSkippingWAL(BufTagGetRelFileLocator(&raw const (*bufHdr).tag))
            {
                return;
            }

            wal_log = true;
        }

        /*
         * We must mark the page dirty before we emit the WAL record, as per
         * the usual rules, to ensure that BufferSync()/SyncOneBuffer() try to
         * flush the buffer, even if we haven't inserted the WAL record yet.
         * As we hold at least a share-exclusive lock, checkpoints will wait
         * for this backend to be done with the buffer before continuing. If
         * we did it the other way round, a checkpoint could start between
         * writing the WAL record and marking the buffer dirty.
         */
        buf_state = LockBufHdr(bufHdr);

        /*
         * It should not be possible for the buffer to already be dirty, see
         * comment above.
         */
        Assert!((buf_state & BM_DIRTY) == 0);
        Assert!(BUF_STATE_GET_REFCOUNT(buf_state) > 0);
        UnlockBufHdrExt(bufHdr, buf_state, BM_DIRTY, 0, 0);

        /*
         * If the block is already dirty because we either made a change or
         * set a hint already, then we don't need to write a full page image.
         * Note that aggressive cleaning of blocks dirtied by hint bit setting
         * would increase the call rate. Bulk setting of hint bits would
         * reduce the call rate...
         */
        if wal_log {
            lsn = XLogSaveBufferForHint(buffer, buffer_std);
        }

        if XLogRecPtrIsValid(lsn) {
            /*
             * Set the page LSN if we wrote a backup block. To allow backends
             * that only hold a share lock on the buffer to read the LSN in a
             * tear-free manner, we set the page LSN while holding the buffer
             * header lock. This allows any reader of an LSN who holds only a
             * share lock to also obtain a buffer header lock before using
             * PageGetLSN() to read the LSN in a tear free way. This is done
             * in BufferGetLSNAtomic().
             *
             * If checksums are enabled, you might think we should reset the
             * checksum here. That will happen when the page is written
             * sometime later in this checkpoint cycle.
             */
            #[allow(unused_assignments)] /* the C's second store, never read */
            {
                buf_state = LockBufHdr(bufHdr);
            }
            PageSetLSN(page, lsn);
            UnlockBufHdr(bufHdr);
        }

        pgBufferUsage.shared_blks_dirtied = pgBufferUsage.shared_blks_dirtied.wrapping_add(1);
        if VacuumCostActive {
            VacuumCostBalance = VacuumCostBalance.wrapping_add(VacuumCostPageDirty);
        }
    }
}

/*
 * MarkBufferDirtyHint
 *
 *	Mark a buffer dirty for non-critical changes.
 *
 * This is essentially the same as MarkBufferDirty, except:
 *
 * 1. The caller does not write WAL; so if checksums are enabled, we may need
 *	  to write an XLOG_FPI_FOR_HINT WAL record to protect against torn pages.
 * 2. The caller might have only a share-exclusive-lock instead of an
 *	  exclusive-lock on the buffer's content lock.
 * 3. This function does not guarantee that the buffer is always marked dirty
 *	  (it e.g. can't always on a hot standby), so it cannot be used for
 *	  important changes.
 *
 * (inline with external linkage in the C; Rust ignores #[inline] on an
 * exported function, so it has none)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MarkBufferDirtyHint(buffer: Buffer, buffer_std: bool) {
    pg_func!(MarkBufferDirtyHint);

    let bufHdr: *mut BufferDesc;

    if !BufferIsValid(buffer) {
        elog!(ERROR, "bad buffer ID: %d", buffer);
    }

    if BufferIsLocal(buffer) {
        MarkLocalBufferDirty(buffer);
        return;
    }

    bufHdr = GetBufferDescriptor((buffer - 1) as uint32);

    MarkSharedBufferDirtyHint(
        buffer,
        bufHdr,
        pg_atomic_read_u64(&raw mut (*bufHdr).state),
        buffer_std,
    );
}

/*
 * Release buffer content locks for shared buffers.
 *
 * Used to clean up after errors.
 *
 * Currently, we can expect that resource owner cleanup, via
 * ResOwnerReleaseBuffer(), took care of releasing buffer content locks per
 * se; the only thing we need to deal with here is clearing any PIN_COUNT
 * request that was in progress.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn UnlockBuffers() {
    let buf: *mut BufferDesc = PinCountWaitBuf;

    if !buf.is_null() {
        let buf_state: uint64;
        let mut unset_bits: uint64 = 0;

        buf_state = LockBufHdr(buf);

        /*
         * Don't complain if flag bit not set; it could have been reset but we
         * got a cancel/die interrupt before getting the signal.
         */
        if (buf_state & BM_PIN_COUNT_WAITER) != 0 && (*buf).wait_backend_pgprocno == MyProcNumber {
            unset_bits = BM_PIN_COUNT_WAITER;
        }

        UnlockBufHdrExt(buf, buf_state, 0, unset_bits, 0);

        PinCountWaitBuf = null_mut();
    }
}

/*
 * Acquire the buffer content lock in the specified mode
 *
 * If the lock is not available, sleep until it is.
 *
 * Side effect: cancel/die interrupts are held off until lock release.
 *
 * This uses almost the same locking approach as lwlock.c's
 * LWLockAcquire(). See documentation at the top of lwlock.c for a more
 * detailed discussion.
 *
 * The reason that this, and most of the other BufferLock* functions, get both
 * the Buffer and BufferDesc* as parameters, is that looking up one from the
 * other repeatedly shows up noticeably in profiles.
 *
 * Callers should provide a constant for mode, for more efficient code
 * generation.
 *
 * PERF: BufferLockAcquire() in parts, so that the common case sets up no
 * stack frame: the refcount entry found in the one-entry cache and the lock
 * granted at the first attempt.  The steps and their order are 19.0's.  An
 * entry not in the cache goes to BufferLockAcquireSlow(), 19.0's body, before
 * anything has been done; a first attempt that fails goes on in
 * BufferLockAcquireWait() from where 19.0's loop goes on.
 */
#[inline(always)]
unsafe fn BufferLockAcquire(buffer: Buffer, buf_hdr: *mut BufferDesc, mode: BufferLockMode) {
    let entry: *mut PrivateRefCountEntry;

    Assert!(BufferIsValid(buffer));
    Assert!(!BufferIsLocal(buffer));

    /* GetPrivateRefCountEntry(buffer, true)'s cached case */
    if unlikely(
        PrivateRefCountEntryLast == -1
            || (*PrivateRefCountArrayAt(PrivateRefCountEntryLast)).buffer != buffer,
    ) {
        return BufferLockAcquireSlow(buffer, buf_hdr, mode);
    }
    entry = PrivateRefCountArrayAt(PrivateRefCountEntryLast);

    /*
     * We better not already hold a lock on the buffer.
     */
    Assert!((*entry).data.lockmode == BUFFER_LOCK_UNLOCK);

    HOLD_INTERRUPTS();

    if unlikely(BufferLockAttempt(buf_hdr, mode)) {
        return BufferLockAcquireWait(buf_hdr, mode, entry);
    }

    /* Remember that we now hold this lock */
    (*entry).data.lockmode = mode;
}

/* 19.0's BufferLockAcquire() */
#[inline(never)]
unsafe fn BufferLockAcquireSlow(buffer: Buffer, buf_hdr: *mut BufferDesc, mode: BufferLockMode) {
    let entry: *mut PrivateRefCountEntry;

    /*
     * Get reference to the refcount entry before we hold the lock, it seems
     * better to do before holding the lock.
     */
    entry = GetPrivateRefCountEntry(buffer, true);

    /*
     * We better not already hold a lock on the buffer.
     */
    Assert!((*entry).data.lockmode == BUFFER_LOCK_UNLOCK);

    /*
     * Lock out cancel/die interrupts until we exit the code section protected
     * by the content lock.  This ensures that interrupts will not interfere
     * with manipulations of data structures in shared memory.
     */
    HOLD_INTERRUPTS();

    if likely(!BufferLockAttempt(buf_hdr, mode)) {
        /* Remember that we now hold this lock */
        (*entry).data.lockmode = mode;
        return;
    }
    BufferLockAcquireWait(buf_hdr, mode, entry);
}

/*
 * The rest of BufferLockAcquire() after a first BufferLockAttempt() that
 * failed: 19.0's loop from the step after that attempt.
 */
#[cold]
#[inline(never)]
unsafe fn BufferLockAcquireWait(
    buf_hdr: *mut BufferDesc,
    mode: BufferLockMode,
    entry: *mut PrivateRefCountEntry,
) {
    let mut extraWaits: c_int = 0;
    let mut first_attempt_done: bool = true;

    /*
     * We better not already hold a lock on the buffer.
     */
    Assert!((*entry).data.lockmode == BUFFER_LOCK_UNLOCK);

    loop {
        let mut wait_event: uint32 = 0; /* initialized to avoid compiler warning */
        let mut mustwait: bool;

        /*
         * Try to grab the lock the first time, we're not in the waitqueue
         * yet/anymore.  (Done, and failed, by the caller the first time
         * round.)
         */
        if !first_attempt_done {
            mustwait = BufferLockAttempt(buf_hdr, mode);

            if likely(!mustwait) {
                break;
            }
        }
        first_attempt_done = false;

        /*
         * Ok, at this point we couldn't grab the lock on the first try. We
         * cannot simply queue ourselves to the end of the list and wait to be
         * woken up because by now the lock could long have been released.
         * Instead add us to the queue and try to grab the lock again. If we
         * succeed we need to revert the queuing and be happy, otherwise we
         * recheck the lock. If we still couldn't grab it, we know that the
         * other locker will see our queue entries when releasing since they
         * existed before we checked for the lock.
         */

        /* add to the queue */
        BufferLockQueueSelf(buf_hdr, mode);

        /* we're now guaranteed to be woken up if necessary */
        mustwait = BufferLockAttempt(buf_hdr, mode);

        /* ok, grabbed the lock the second time round, need to undo queueing */
        if !mustwait {
            BufferLockDequeueSelf(buf_hdr);
            break;
        }

        /* the C's switch has no default: another value leaves wait_event 0 */
        match mode {
            BUFFER_LOCK_EXCLUSIVE => {
                wait_event = WAIT_EVENT_BUFFER_EXCLUSIVE as uint32;
            }
            BUFFER_LOCK_SHARE_EXCLUSIVE => {
                wait_event = WAIT_EVENT_BUFFER_SHARE_EXCLUSIVE as uint32;
            }
            BUFFER_LOCK_SHARE => {
                wait_event = WAIT_EVENT_BUFFER_SHARED as uint32;
            }
            BUFFER_LOCK_UNLOCK => {
                pg_unreachable();
            }
            _ => {}
        }
        pgstat_report_wait_start(wait_event);

        /*
         * Wait until awakened.
         *
         * It is possible that we get awakened for a reason other than being
         * signaled by BufferLockWakeup().  If so, loop back and wait again.
         * Once we've gotten the lock, re-increment the sema by the number of
         * additional signals received.
         */
        loop {
            PGSemaphoreLock((*MyProc).sem);
            if (*MyProc).lwWaiting as LWLockWaitState == LW_WS_NOT_WAITING {
                break;
            }
            extraWaits = extraWaits.wrapping_add(1);
        }

        pgstat_report_wait_end();

        /* Retrying, allow BufferLockReleaseSub to release waiters again. */
        pg_atomic_fetch_and_u64(&raw mut (*buf_hdr).state, !BM_LOCK_WAKE_IN_PROGRESS);
    }

    /* Remember that we now hold this lock */
    (*entry).data.lockmode = mode;

    /*
     * Fix the process wait semaphore's count for any absorbed wakeups.
     */
    while unlikely({
        /* extraWaits-- > 0 */
        let old: c_int = extraWaits;
        extraWaits = extraWaits.wrapping_sub(1);
        old > 0
    }) {
        PGSemaphoreUnlock((*MyProc).sem);
    }
}

/*
 * Release a previously acquired buffer content lock.
 */
/*
 * PERF: BufferLockUnlock() without a stack frame when the refcount entry is
 * in the one-entry cache and the lock has no waiters.  The steps and their
 * order are 19.0's: BufferLockDisownInternal(), the atomic subtraction,
 * BufferLockProcessRelease() (which does nothing without
 * BM_LOCK_HAS_WAITERS, so it is called, out of line, only with it), then
 * RESUME_INTERRUPTS().
 */
#[inline(always)]
unsafe fn BufferLockUnlock(buffer: Buffer, buf_hdr: *mut BufferDesc) {
    let ref_: *mut PrivateRefCountEntry;
    let mode: BufferLockMode;
    let oldstate: uint64;

    /* BufferLockDisownInternal(), with GetPrivateRefCountEntry()'s cached case */
    if unlikely(
        PrivateRefCountEntryLast == -1
            || (*PrivateRefCountArrayAt(PrivateRefCountEntryLast)).buffer != buffer,
    ) {
        return BufferLockUnlockSlow(buffer, buf_hdr);
    }
    ref_ = PrivateRefCountArrayAt(PrivateRefCountEntryLast);
    mode = (*ref_).data.lockmode;
    (*ref_).data.lockmode = BUFFER_LOCK_UNLOCK;

    /* sub (a uint64) is converted to the parameter's int64 */
    oldstate = pg_atomic_sub_fetch_u64(
        &raw mut (*buf_hdr).state,
        BufferLockReleaseSub(mode) as int64,
    );

    if unlikely((oldstate & BM_LOCK_HAS_WAITERS) != 0) {
        return BufferLockUnlockFinish(buf_hdr, mode, oldstate);
    }

    /* nobody else can have that kind of lock */
    Assert!((oldstate & BM_LOCK_VAL_EXCLUSIVE) == 0);

    RESUME_INTERRUPTS();
}

/* BufferLockUnlock() after the atomic subtraction, with waiters */
#[cold]
#[inline(never)]
unsafe fn BufferLockUnlockFinish(buf_hdr: *mut BufferDesc, mode: BufferLockMode, oldstate: uint64) {
    BufferLockProcessRelease(buf_hdr, mode, oldstate);

    /*
     * Now okay to allow cancel/die interrupts.
     */
    RESUME_INTERRUPTS();
}

/* 19.0's BufferLockUnlock() */
#[inline(never)]
unsafe fn BufferLockUnlockSlow(buffer: Buffer, buf_hdr: *mut BufferDesc) {
    let mode: BufferLockMode;
    let oldstate: uint64;
    let sub: uint64;

    /* the int result is converted to the enum, as the C's assignment does */
    mode = BufferLockDisownInternal(buffer, buf_hdr) as BufferLockMode;

    /*
     * Release my hold on lock, after that it can immediately be acquired by
     * others, even if we still have to wakeup other waiters.
     */
    sub = BufferLockReleaseSub(mode);

    /* sub (a uint64) is converted to the parameter's int64 */
    oldstate = pg_atomic_sub_fetch_u64(&raw mut (*buf_hdr).state, sub as int64);

    BufferLockProcessRelease(buf_hdr, mode, oldstate);

    /*
     * Now okay to allow cancel/die interrupts.
     */
    RESUME_INTERRUPTS();
}

/*
 * Acquire the content lock for the buffer, but only if we don't have to wait.
 *
 * It is allowed to try to conditionally acquire a lock on a buffer that this
 * backend has already locked, but the lock acquisition will always fail, even
 * if the new lock acquisition does not conflict with an already held lock
 * (e.g. two share locks). This is because we currently do not have space to
 * track multiple lock ownerships of the same buffer within one backend.  That
 * is ok for the current uses of BufferLockConditional().
 */
unsafe fn BufferLockConditional(
    buffer: Buffer,
    buf_hdr: *mut BufferDesc,
    mode: BufferLockMode,
) -> bool {
    let entry: *mut PrivateRefCountEntry = GetPrivateRefCountEntry(buffer, true);
    let mustwait: bool;

    /*
     * As described above, if we're trying to lock a buffer this backend
     * already has locked, return false, independent of the existing and
     * desired lock level.
     */
    if (*entry).data.lockmode != BUFFER_LOCK_UNLOCK {
        return false;
    }

    /*
     * Lock out cancel/die interrupts until we exit the code section protected
     * by the content lock.  This ensures that interrupts will not interfere
     * with manipulations of data structures in shared memory.
     */
    HOLD_INTERRUPTS();

    /* Check for the lock */
    mustwait = BufferLockAttempt(buf_hdr, mode);

    if mustwait {
        /* Failed to get lock, so release interrupt holdoff */
        RESUME_INTERRUPTS();
    } else {
        (*entry).data.lockmode = mode;
    }

    return !mustwait;
}

/*
 * Internal function that tries to atomically acquire the content lock in the
 * passed in mode.
 *
 * This function will not block waiting for a lock to become free - that's the
 * caller's job.
 *
 * Similar to LWLockAttemptLock().
 */
#[inline]
unsafe fn BufferLockAttempt(buf_hdr: *mut BufferDesc, mode: BufferLockMode) -> bool {
    let mut old_state: uint64;

    /*
     * Read once outside the loop, later iterations will get the newer value
     * via compare & exchange.
     */
    old_state = pg_atomic_read_u64(&raw mut (*buf_hdr).state);

    /* loop until we've determined whether we could acquire the lock or not */
    loop {
        let mut desired_state: uint64;
        let lock_free: bool;

        desired_state = old_state;

        if mode == BUFFER_LOCK_EXCLUSIVE {
            lock_free = (old_state & BM_LOCK_MASK) == 0;
            if lock_free {
                desired_state = desired_state.wrapping_add(BM_LOCK_VAL_EXCLUSIVE);
            }
        } else if mode == BUFFER_LOCK_SHARE_EXCLUSIVE {
            lock_free = (old_state & (BM_LOCK_VAL_EXCLUSIVE | BM_LOCK_VAL_SHARE_EXCLUSIVE)) == 0;
            if lock_free {
                desired_state = desired_state.wrapping_add(BM_LOCK_VAL_SHARE_EXCLUSIVE);
            }
        } else {
            lock_free = (old_state & BM_LOCK_VAL_EXCLUSIVE) == 0;
            if lock_free {
                desired_state = desired_state.wrapping_add(BM_LOCK_VAL_SHARED);
            }
        }

        /*
         * Attempt to swap in the state we are expecting. If we didn't see
         * lock to be free, that's just the old value. If we saw it as free,
         * we'll attempt to mark it acquired. The reason that we always swap
         * in the value is that this doubles as a memory barrier. We could try
         * to be smarter and only swap in values if we saw the lock as free,
         * but benchmark haven't shown it as beneficial so far.
         *
         * Retry if the value changed since we last looked at it.
         */
        if likely(pg_atomic_compare_exchange_u64(
            &raw mut (*buf_hdr).state,
            &raw mut old_state,
            desired_state,
        )) {
            if lock_free {
                /* Great! Got the lock. */
                return false;
            } else {
                return true; /* somebody else has the lock */
            }
        }
    }

    /* pg_unreachable(); -- after the endless loop, unreachable in Rust too */
}

/*
 * Add ourselves to the end of the content lock's wait queue.
 */
unsafe fn BufferLockQueueSelf(buf_hdr: *mut BufferDesc, mode: BufferLockMode) {
    pg_func!(BufferLockQueueSelf);

    /*
     * If we don't have a PGPROC structure, there's no way to wait. This
     * should never occur, since MyProc should only be null during shared
     * memory initialization.
     */
    if MyProc.is_null() {
        elog!(PANIC, "cannot wait without a PGPROC structure");
    }

    if (*MyProc).lwWaiting as LWLockWaitState != LW_WS_NOT_WAITING {
        elog!(PANIC, "queueing for lock while waiting on another one");
    }

    LockBufHdr(buf_hdr);

    /* setting the flag is protected by the spinlock */
    pg_atomic_fetch_or_u64(&raw mut (*buf_hdr).state, BM_LOCK_HAS_WAITERS);

    /*
     * These are currently used both for lwlocks and buffer content locks,
     * which is acceptable, although not pretty, because a backend can't wait
     * for both types of locks at the same time.
     */
    (*MyProc).lwWaiting = LW_WS_WAITING as uint8;
    (*MyProc).lwWaitMode = mode as uint8;

    proclist_push_tail!(&raw mut (*buf_hdr).lock_waiters, MyProcNumber, lwWaitLink);

    /* Can release the mutex now */
    UnlockBufHdr(buf_hdr);
}

/*
 * Remove ourselves from the waitlist.
 *
 * This is used if we queued ourselves because we thought we needed to sleep
 * but, after further checking, we discovered that we don't actually need to
 * do so.
 */
unsafe fn BufferLockDequeueSelf(buf_hdr: *mut BufferDesc) {
    let on_waitlist: bool;

    LockBufHdr(buf_hdr);

    on_waitlist = (*MyProc).lwWaiting as LWLockWaitState == LW_WS_WAITING;
    if on_waitlist {
        proclist_delete!(&raw mut (*buf_hdr).lock_waiters, MyProcNumber, lwWaitLink);
    }

    if proclist_is_empty(&raw const (*buf_hdr).lock_waiters)
        && (pg_atomic_read_u64(&raw mut (*buf_hdr).state) & BM_LOCK_HAS_WAITERS) != 0
    {
        pg_atomic_fetch_and_u64(&raw mut (*buf_hdr).state, !BM_LOCK_HAS_WAITERS);
    }

    /* XXX: combine with fetch_and above? */
    UnlockBufHdr(buf_hdr);

    /* clear waiting state again, nice for debugging */
    if on_waitlist {
        (*MyProc).lwWaiting = LW_WS_NOT_WAITING as uint8;
    } else {
        let mut extraWaits: c_int = 0;

        /*
         * Somebody else dequeued us and has or will wake us up. Deal with the
         * superfluous absorption of a wakeup.
         */

        /*
         * Clear BM_LOCK_WAKE_IN_PROGRESS if somebody woke us before we
         * removed ourselves - they'll have set it.
         */
        pg_atomic_fetch_and_u64(&raw mut (*buf_hdr).state, !BM_LOCK_WAKE_IN_PROGRESS);

        /*
         * Now wait for the scheduled wakeup, otherwise our ->lwWaiting would
         * get reset at some inconvenient point later. Most of the time this
         * will immediately return.
         */
        loop {
            PGSemaphoreLock((*MyProc).sem);
            if (*MyProc).lwWaiting as LWLockWaitState == LW_WS_NOT_WAITING {
                break;
            }
            extraWaits = extraWaits.wrapping_add(1);
        }

        /*
         * Fix the process wait semaphore's count for any absorbed wakeups.
         */
        while {
            /* extraWaits-- > 0 */
            let old: c_int = extraWaits;
            extraWaits = extraWaits.wrapping_sub(1);
            old > 0
        } {
            PGSemaphoreUnlock((*MyProc).sem);
        }
    }
}

/*
 * Stop treating lock as held by current backend.
 *
 * After calling this function it's the callers responsibility to ensure that
 * the lock gets released, even in case of an error. This only is desirable if
 * the lock is going to be released in a different process than the process
 * that acquired it.
 */
#[inline]
unsafe fn BufferLockDisown(buffer: Buffer, buf_hdr: *mut BufferDesc) {
    BufferLockDisownInternal(buffer, buf_hdr);
    RESUME_INTERRUPTS();
}

/*
 * Stop treating lock as held by current backend.
 *
 * This is the code that can be shared between actually releasing a lock
 * (BufferLockUnlock()) and just not tracking ownership of the lock anymore
 * without releasing the lock (BufferLockDisown()).
 */
#[inline]
unsafe fn BufferLockDisownInternal(
    buffer: Buffer,
    #[allow(unused_variables)] buf_hdr: *mut BufferDesc,
) -> c_int {
    pg_func!(BufferLockDisownInternal);
    let mode: BufferLockMode;
    let ref_: *mut PrivateRefCountEntry;

    ref_ = GetPrivateRefCountEntry(buffer, false);
    if ref_.is_null() {
        elog!(ERROR, "lock %d is not held", buffer);
    }
    mode = (*ref_).data.lockmode;
    (*ref_).data.lockmode = BUFFER_LOCK_UNLOCK;

    /* the enum is converted to the int result */
    return mode as c_int;
}

/*
 * Wakeup all the lockers that currently have a chance to acquire the lock.
 *
 * wake_exclusive indicates whether exclusive lock waiters should be woken up.
 */
unsafe fn BufferLockWakeup(buf_hdr: *mut BufferDesc, mut wake_exclusive: bool) {
    let mut new_wake_in_progress: bool = false;
    let mut wake_share_exclusive: bool = true;
    let mut wakeup: proclist_head = zeroed(); /* uninitialized in the C */
    let mut iter: proclist_mutable_iter = zeroed(); /* uninitialized in the C */

    proclist_init(&raw mut wakeup);

    /* lock wait list while collecting backends to wake up */
    LockBufHdr(buf_hdr);

    proclist_foreach_modify!(iter, &raw mut (*buf_hdr).lock_waiters, lwWaitLink, {
        let waiter: *mut PGPROC = GetPGProcByNumber(iter.cur);

        /*
         * Already woke up a conflicting lock, so skip over this wait list
         * entry.
         */
        if !wake_exclusive && (*waiter).lwWaitMode as BufferLockMode == BUFFER_LOCK_EXCLUSIVE {
            continue;
        }
        if !wake_share_exclusive
            && (*waiter).lwWaitMode as BufferLockMode == BUFFER_LOCK_SHARE_EXCLUSIVE
        {
            continue;
        }

        proclist_delete!(&raw mut (*buf_hdr).lock_waiters, iter.cur, lwWaitLink);
        proclist_push_tail!(&raw mut wakeup, iter.cur, lwWaitLink);

        /*
         * Prevent additional wakeups until retryer gets to run. Backends that
         * are just waiting for the lock to become free don't retry
         * automatically.
         */
        new_wake_in_progress = true;

        /*
         * Signal that the process isn't on the wait list anymore. This allows
         * BufferLockDequeueSelf() to remove itself from the waitlist with a
         * proclist_delete(), rather than having to check if it has been
         * removed from the list.
         */
        Assert!((*waiter).lwWaiting as LWLockWaitState == LW_WS_WAITING);
        (*waiter).lwWaiting = LW_WS_PENDING_WAKEUP as uint8;

        /*
         * Don't wakeup further waiters after waking a conflicting waiter.
         */
        if (*waiter).lwWaitMode as BufferLockMode == BUFFER_LOCK_SHARE {
            /*
             * Share locks conflict with exclusive locks.
             */
            wake_exclusive = false;
        } else if (*waiter).lwWaitMode as BufferLockMode == BUFFER_LOCK_SHARE_EXCLUSIVE {
            /*
             * Share-exclusive locks conflict with share-exclusive and
             * exclusive locks.
             */
            wake_exclusive = false;
            wake_share_exclusive = false;
        } else if (*waiter).lwWaitMode as BufferLockMode == BUFFER_LOCK_EXCLUSIVE {
            /*
             * Exclusive locks conflict with all other locks, there's no point
             * in waking up anybody else.
             */
            break;
        }
    });

    Assert!(
        proclist_is_empty(&raw const wakeup)
            || (pg_atomic_read_u64(&raw mut (*buf_hdr).state) & BM_LOCK_HAS_WAITERS) != 0
    );

    /* unset required flags, and release lock, in one fell swoop */
    {
        let mut old_state: uint64;
        let mut desired_state: uint64;

        old_state = pg_atomic_read_u64(&raw mut (*buf_hdr).state);
        loop {
            desired_state = old_state;

            /* compute desired flags */

            if new_wake_in_progress {
                desired_state |= BM_LOCK_WAKE_IN_PROGRESS;
            } else {
                desired_state &= !BM_LOCK_WAKE_IN_PROGRESS;
            }

            if proclist_is_empty(&raw const (*buf_hdr).lock_waiters) {
                desired_state &= !BM_LOCK_HAS_WAITERS;
            }

            desired_state &= !BM_LOCKED; /* release lock */

            if pg_atomic_compare_exchange_u64(
                &raw mut (*buf_hdr).state,
                &raw mut old_state,
                desired_state,
            ) {
                break;
            }
        }
    }

    /* Awaken any waiters I removed from the queue. */
    proclist_foreach_modify!(iter, &raw mut wakeup, lwWaitLink, {
        let waiter: *mut PGPROC = GetPGProcByNumber(iter.cur);

        proclist_delete!(&raw mut wakeup, iter.cur, lwWaitLink);

        /*
         * Guarantee that lwWaiting being unset only becomes visible once the
         * unlink from the link has completed. Otherwise the target backend
         * could be woken up for other reason and enqueue for a new lock - if
         * that happens before the list unlink happens, the list would end up
         * being corrupted.
         *
         * The barrier pairs with the LockBufHdr() when enqueuing for another
         * lock.
         */
        pg_write_barrier();
        (*waiter).lwWaiting = LW_WS_NOT_WAITING as uint8;
        PGSemaphoreUnlock((*waiter).sem);
    });
}

/*
 * Compute subtraction from buffer state for a release of a held lock in
 * `mode`.
 *
 * This is separated from BufferLockUnlock() as we want to combine the lock
 * release with other atomic operations when possible, leading to the lock
 * release being done in multiple places, each needing to compute what to
 * subtract from the lock state.
 */
#[inline]
unsafe fn BufferLockReleaseSub(mode: BufferLockMode) -> uint64 {
    /*
     * Turns out that a switch() leads gcc to generate sufficiently worse code
     * for this to show up in profiles...
     */
    if mode == BUFFER_LOCK_EXCLUSIVE {
        return BM_LOCK_VAL_EXCLUSIVE;
    } else if mode == BUFFER_LOCK_SHARE_EXCLUSIVE {
        return BM_LOCK_VAL_SHARE_EXCLUSIVE;
    } else {
        Assert!(mode == BUFFER_LOCK_SHARE);
        return BM_LOCK_VAL_SHARED;
    }

    /* return 0; -- keep compiler quiet; unreachable in Rust too */
}

/*
 * Handle work that needs to be done after releasing a lock that was held in
 * `mode`, where `lockstate` is the result of the atomic operation modifying
 * the state variable.
 *
 * This is separated from BufferLockUnlock() as we want to combine the lock
 * release with other atomic operations when possible, leading to the lock
 * release being done in multiple places.
 */
unsafe fn BufferLockProcessRelease(
    buf_hdr: *mut BufferDesc,
    mode: BufferLockMode,
    lockstate: uint64,
) {
    let mut check_waiters: bool = false;
    let mut wake_exclusive: bool = false;

    /* nobody else can have that kind of lock */
    Assert!((lockstate & BM_LOCK_VAL_EXCLUSIVE) == 0);

    /*
     * If we're still waiting for backends to get scheduled, don't wake them
     * up again. Otherwise check if we need to look through the waitqueue to
     * wake other backends.
     */
    if (lockstate & BM_LOCK_HAS_WAITERS) != 0 && (lockstate & BM_LOCK_WAKE_IN_PROGRESS) == 0 {
        if (lockstate & BM_LOCK_MASK) == 0 {
            /*
             * We released a lock and the lock was, in that moment, free. We
             * therefore can wake waiters for any kind of lock.
             */
            check_waiters = true;
            wake_exclusive = true;
        } else if mode == BUFFER_LOCK_SHARE_EXCLUSIVE {
            /*
             * We released the lock, but another backend still holds a lock.
             * We can't have released an exclusive lock, as there couldn't
             * have been other lock holders. If we released a share lock, no
             * waiters need to be woken up, as there must be other share
             * lockers. However, if we held a share-exclusive lock, another
             * backend now could acquire a share-exclusive lock.
             */
            check_waiters = true;
            wake_exclusive = false;
        }
    }

    /*
     * As waking up waiters requires the spinlock to be acquired, only do so
     * if necessary.
     */
    if check_waiters {
        BufferLockWakeup(buf_hdr, wake_exclusive);
    }
}

/*
 * BufferLockHeldByMeInMode - test whether my process holds the content lock
 * in the specified mode
 *
 * This is meant as debug support only.
 */
unsafe fn BufferLockHeldByMeInMode(buf_hdr: *mut BufferDesc, mode: BufferLockMode) -> bool {
    let entry: *mut PrivateRefCountEntry =
        GetPrivateRefCountEntry(BufferDescriptorGetBuffer(buf_hdr), false);

    if entry.is_null() {
        return false;
    } else {
        return (*entry).data.lockmode == mode;
    }
}

/*
 * BufferLockHeldByMe - test whether my process holds the content lock in any
 * mode
 *
 * This is meant as debug support only.
 */
unsafe fn BufferLockHeldByMe(buf_hdr: *mut BufferDesc) -> bool {
    let entry: *mut PrivateRefCountEntry =
        GetPrivateRefCountEntry(BufferDescriptorGetBuffer(buf_hdr), false);

    if entry.is_null() {
        return false;
    } else {
        return (*entry).data.lockmode != BUFFER_LOCK_UNLOCK;
    }
}

/*
 * Release the content lock for the buffer.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn UnlockBuffer(buffer: Buffer) {
    let buf_hdr: *mut BufferDesc;

    Assert!(BufferIsPinned(buffer));
    if BufferIsLocal(buffer) {
        return; /* local buffers need no lock */
    }

    buf_hdr = GetBufferDescriptor((buffer - 1) as uint32);
    BufferLockUnlock(buffer, buf_hdr);
}

/*
 * Acquire the content_lock for the buffer.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LockBufferInternal(buffer: Buffer, mode: BufferLockMode) {
    pg_func!(LockBufferInternal);
    let buf_hdr: *mut BufferDesc;

    /*
     * We can't wait if we haven't got a PGPROC.  This should only occur
     * during bootstrap or shared memory initialization.  Put an Assert here
     * to catch unsafe coding practices.
     */
    Assert!(!(MyProc.is_null() && IsUnderPostmaster));

    /* handled in LockBuffer() wrapper */
    Assert!(mode != BUFFER_LOCK_UNLOCK);

    Assert!(BufferIsPinned(buffer));
    if BufferIsLocal(buffer) {
        return; /* local buffers need no lock */
    }

    buf_hdr = GetBufferDescriptor((buffer - 1) as uint32);

    /*
     * Test the most frequent lock modes first. While a switch (mode) would be
     * nice, at least gcc generates considerably worse code for it.
     *
     * Call BufferLockAcquire() with a constant argument for mode, to generate
     * more efficient code for the different lock modes.
     */
    if mode == BUFFER_LOCK_SHARE {
        BufferLockAcquire(buffer, buf_hdr, BUFFER_LOCK_SHARE);
    } else if mode == BUFFER_LOCK_EXCLUSIVE {
        BufferLockAcquire(buffer, buf_hdr, BUFFER_LOCK_EXCLUSIVE);
    } else if mode == BUFFER_LOCK_SHARE_EXCLUSIVE {
        BufferLockAcquire(buffer, buf_hdr, BUFFER_LOCK_SHARE_EXCLUSIVE);
    } else {
        /* the enum is passed as the int it is promoted to */
        elog!(ERROR, "unrecognized buffer lock mode: %d", mode as c_int);
    }
}

/*
 * Acquire the content_lock for the buffer, but only if we don't have to wait.
 *
 * This assumes the caller wants BUFFER_LOCK_EXCLUSIVE mode.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ConditionalLockBuffer(buffer: Buffer) -> bool {
    let buf: *mut BufferDesc;

    Assert!(BufferIsPinned(buffer));
    if BufferIsLocal(buffer) {
        return true; /* act as though we got it */
    }

    buf = GetBufferDescriptor((buffer - 1) as uint32);

    return BufferLockConditional(buffer, buf, BUFFER_LOCK_EXCLUSIVE);
}

/*
 * Verify that this backend is pinning the buffer exactly once.
 *
 * NOTE: Like in BufferIsPinned(), what we check here is that *this* backend
 * holds a pin on the buffer.  We do not care whether some other backend does.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckBufferIsPinnedOnce(buffer: Buffer) {
    pg_func!(CheckBufferIsPinnedOnce);

    if BufferIsLocal(buffer) {
        if *LocalRefCount.offset(buffer.wrapping_neg().wrapping_sub(1) as isize) != 1 {
            elog!(
                ERROR,
                "incorrect local pin count: %d",
                *LocalRefCount.offset(buffer.wrapping_neg().wrapping_sub(1) as isize)
            );
        }
    } else {
        if GetPrivateRefCount(buffer) != 1 {
            elog!(
                ERROR,
                "incorrect local pin count: %d",
                GetPrivateRefCount(buffer)
            );
        }
    }
}

/*
 * LockBufferForCleanup - lock a buffer in preparation for deleting items
 *
 * Items may be deleted from a disk page only when the caller (a) holds an
 * exclusive lock on the buffer and (b) has observed that no other backend
 * holds a pin on the buffer.  If there is a pin, then the other backend
 * might have a pointer into the buffer (for example, a heapscan reference
 * to an item --- see README for more details).  It's OK if a pin is added
 * after the cleanup starts, however; the newly-arrived backend will be
 * unable to look at the page until we release the exclusive lock.
 *
 * To implement this protocol, a would-be deleter must pin the buffer and
 * then call LockBufferForCleanup().  LockBufferForCleanup() is similar to
 * LockBuffer(buffer, BUFFER_LOCK_EXCLUSIVE), except that it loops until
 * it has successfully observed pin count = 1.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LockBufferForCleanup(buffer: Buffer) {
    pg_func!(LockBufferForCleanup);
    let bufHdr: *mut BufferDesc;
    let mut waitStart: TimestampTz = 0;
    let mut waiting: bool = false;
    let mut logged_recovery_conflict: bool = false;

    Assert!(BufferIsPinned(buffer));
    Assert!(PinCountWaitBuf.is_null());

    CheckBufferIsPinnedOnce(buffer);

    /*
     * We do not yet need to be worried about in-progress AIOs holding a pin,
     * as we, so far, only support doing reads via AIO and this function can
     * only be called once the buffer is valid (i.e. no read can be in
     * flight).
     */

    /* Nobody else to wait for */
    if BufferIsLocal(buffer) {
        return;
    }

    bufHdr = GetBufferDescriptor((buffer - 1) as uint32);

    /* each "goto cleanup_lock_acquired" of the C is a break */
    loop {
        let mut buf_state: uint64;
        let mut unset_bits: uint64 = 0;

        /* Try to acquire lock */
        LockBuffer(buffer, BUFFER_LOCK_EXCLUSIVE);
        buf_state = LockBufHdr(bufHdr);

        Assert!(BUF_STATE_GET_REFCOUNT(buf_state) > 0);
        if BUF_STATE_GET_REFCOUNT(buf_state) == 1 {
            /* Successfully acquired exclusive lock with pincount 1 */
            UnlockBufHdr(bufHdr);
            break; /* goto cleanup_lock_acquired */
        }
        /* Failed, so mark myself as waiting for pincount 1 */
        if (buf_state & BM_PIN_COUNT_WAITER) != 0 {
            UnlockBufHdr(bufHdr);
            LockBuffer(buffer, BUFFER_LOCK_UNLOCK);
            elog!(ERROR, "multiple backends attempting to wait for pincount 1");
        }
        (*bufHdr).wait_backend_pgprocno = MyProcNumber;
        PinCountWaitBuf = bufHdr;

        /*
         * Publish BM_PIN_COUNT_WAITER while retaining the buffer header lock.
         * The shared refcount can be decremented while BM_LOCKED is set, so
         * use an atomic operation that preserves concurrent refcount changes.
         */
        pg_atomic_fetch_or_u64(&raw mut (*bufHdr).state, BM_PIN_COUNT_WAITER);

        /*
         * Recheck the refcount after publishing the waiter flag, while shared
         * refcount increments are still prevented by BM_LOCKED.  If only our
         * pin remains, the cleanup-lock condition has already been satisfied,
         * so remove the waiter state and return without sleeping.
         */
        buf_state = pg_atomic_read_u64(&raw mut (*bufHdr).state);

        if BUF_STATE_GET_REFCOUNT(buf_state) == 1 {
            UnlockBufHdrExt(bufHdr, buf_state, 0, BM_PIN_COUNT_WAITER, 0);
            PinCountWaitBuf = null_mut();
            break; /* goto cleanup_lock_acquired */
        }

        UnlockBufHdr(bufHdr);
        LockBuffer(buffer, BUFFER_LOCK_UNLOCK);

        /* Wait to be signaled by UnpinBuffer() */
        if InHotStandby() {
            if !waiting {
                /* adjust the process title to indicate that it's waiting */
                set_ps_display_suffix(c"waiting".as_ptr());
                waiting = true;
            }

            /*
             * Emit the log message if the startup process is waiting longer
             * than deadlock_timeout for recovery conflict on buffer pin.
             *
             * Skip this if first time through because the startup process has
             * not started waiting yet in this case. So, the wait start
             * timestamp is set after this logic.
             */
            if waitStart != 0 && !logged_recovery_conflict {
                let now: TimestampTz = GetCurrentTimestamp();

                if TimestampDifferenceExceeds(waitStart, now, DeadlockTimeout) {
                    LogRecoveryConflict(
                        RECOVERY_CONFLICT_BUFFERPIN,
                        waitStart,
                        now,
                        null_mut(),
                        true,
                    );
                    logged_recovery_conflict = true;
                }
            }

            /*
             * Set the wait start timestamp if logging is enabled and first
             * time through.
             */
            if log_recovery_conflict_waits && waitStart == 0 {
                waitStart = GetCurrentTimestamp();
            }

            /* Publish the bufid that Startup process waits on */
            SetStartupBufferPinWaitBufId(buffer - 1);
            /* Set alarm and then wait to be signaled by UnpinBuffer() */
            ResolveRecoveryConflictWithBufferPin();
            /* Reset the published bufid */
            SetStartupBufferPinWaitBufId(-1);
        } else {
            ProcWaitForSignal(WAIT_EVENT_BUFFER_CLEANUP as uint32);
        }

        /*
         * Remove flag marking us as waiter. Normally this will not be set
         * anymore, but ProcWaitForSignal() can return for other signals as
         * well.  We take care to only reset the flag if we're the waiter, as
         * theoretically another backend could have started waiting. That's
         * impossible with the current usages due to table level locking, but
         * better be safe.
         */
        buf_state = LockBufHdr(bufHdr);
        if (buf_state & BM_PIN_COUNT_WAITER) != 0 && (*bufHdr).wait_backend_pgprocno == MyProcNumber
        {
            unset_bits |= BM_PIN_COUNT_WAITER;
        }

        UnlockBufHdrExt(bufHdr, buf_state, 0, unset_bits, 0);

        PinCountWaitBuf = null_mut();
        /* Loop back and try again */
    }

    /* cleanup_lock_acquired: */

    /*
     * Emit the log message if recovery conflict on buffer pin was resolved
     * but the startup process waited longer than deadlock_timeout for it.
     */
    if logged_recovery_conflict {
        LogRecoveryConflict(
            RECOVERY_CONFLICT_BUFFERPIN,
            waitStart,
            GetCurrentTimestamp(),
            null_mut(),
            false,
        );
    }

    if waiting {
        /* reset ps display to remove the suffix if we added one */
        set_ps_display_remove_suffix();
        #[allow(unused_assignments)] /* the C's last store, never read */
        {
            waiting = false;
        }
    }

    return;
}

/*
 * Check called from ProcessRecoveryConflictInterrupts() when Startup process
 * requests cancellation of all pin holders that are blocking it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn HoldingBufferPinThatDelaysRecovery() -> bool {
    let bufid: c_int = GetStartupBufferPinWaitBufId();

    /*
     * If we get woken slowly then it's possible that the Startup process was
     * already woken by other backends before we got here. Also possible that
     * we get here by multiple interrupts or interrupts at inappropriate
     * times, so make sure we do nothing if the bufid is not set.
     */
    if bufid < 0 {
        return false;
    }

    if GetPrivateRefCount(bufid + 1) > 0 {
        return true;
    }

    return false;
}

/*
 * ConditionalLockBufferForCleanup - as above, but don't wait to get the lock
 *
 * We won't loop, but just check once to see if the pin count is OK.  If
 * not, return false with no lock held.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ConditionalLockBufferForCleanup(buffer: Buffer) -> bool {
    let bufHdr: *mut BufferDesc;
    let buf_state: uint64;
    let mut refcount_: uint64;

    Assert!(BufferIsValid(buffer));

    /* see AIO related comment in LockBufferForCleanup() */

    if BufferIsLocal(buffer) {
        /* int32 to uint64, as the C's assignment converts it */
        refcount_ = *LocalRefCount.offset(buffer.wrapping_neg().wrapping_sub(1) as isize) as uint64;
        /* There should be exactly one pin */
        Assert!(refcount_ > 0);
        if refcount_ != 1 {
            return false;
        }
        /* Nobody else to wait for */
        return true;
    }

    /* There should be exactly one local pin */
    refcount_ = GetPrivateRefCount(buffer) as uint64;
    Assert!(refcount_ != 0);
    if refcount_ != 1 {
        return false;
    }

    /* Try to acquire lock */
    if !ConditionalLockBuffer(buffer) {
        return false;
    }

    bufHdr = GetBufferDescriptor((buffer - 1) as uint32);
    buf_state = LockBufHdr(bufHdr);
    refcount_ = BUF_STATE_GET_REFCOUNT(buf_state) as uint64;

    Assert!(refcount_ > 0);
    if refcount_ == 1 {
        /* Successfully acquired exclusive lock with pincount 1 */
        UnlockBufHdr(bufHdr);
        return true;
    }

    /* Failed, so release the lock */
    UnlockBufHdr(bufHdr);
    LockBuffer(buffer, BUFFER_LOCK_UNLOCK);
    return false;
}

/*
 * IsBufferCleanupOK - as above, but we already have the lock
 *
 * Check whether it's OK to perform cleanup on a buffer we've already
 * locked.  If we observe that the pin count is 1, our exclusive lock
 * happens to be a cleanup lock, and we can proceed with anything that
 * would have been allowable had we sought a cleanup lock originally.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn IsBufferCleanupOK(buffer: Buffer) -> bool {
    let bufHdr: *mut BufferDesc;
    let buf_state: uint64;

    Assert!(BufferIsValid(buffer));

    /* see AIO related comment in LockBufferForCleanup() */

    if BufferIsLocal(buffer) {
        /* There should be exactly one pin */
        if *LocalRefCount.offset(buffer.wrapping_neg().wrapping_sub(1) as isize) != 1 {
            return false;
        }
        /* Nobody else to wait for */
        return true;
    }

    /* There should be exactly one local pin */
    if GetPrivateRefCount(buffer) != 1 {
        return false;
    }

    bufHdr = GetBufferDescriptor((buffer - 1) as uint32);

    /* caller must hold exclusive lock on buffer */
    Assert!(BufferIsLockedByMeInMode(buffer, BUFFER_LOCK_EXCLUSIVE));

    buf_state = LockBufHdr(bufHdr);

    Assert!(BUF_STATE_GET_REFCOUNT(buf_state) > 0);
    if BUF_STATE_GET_REFCOUNT(buf_state) == 1 {
        /* pincount is OK. */
        UnlockBufHdr(bufHdr);
        return true;
    }

    UnlockBufHdr(bufHdr);
    return false;
}

/*
 * Helper for BufferBeginSetHintBits() and BufferSetHintBits16().
 *
 * This checks if the current lock mode already suffices to allow hint bits
 * being set and, if not, whether the current lock can be upgraded.
 *
 * Updates *lockstate when returning true.
 */
#[inline]
unsafe fn SharedBufferBeginSetHintBits(
    buffer: Buffer,
    buf_hdr: *mut BufferDesc,
    lockstate: *mut uint64,
) -> bool {
    pg_func!(SharedBufferBeginSetHintBits);
    let mut old_state: uint64;
    let ref_: *mut PrivateRefCountEntry;
    let mode: BufferLockMode;

    ref_ = GetPrivateRefCountEntry(buffer, true);

    if ref_.is_null() {
        elog!(ERROR, "buffer is not pinned");
    }

    mode = (*ref_).data.lockmode;
    if mode == BUFFER_LOCK_UNLOCK {
        elog!(ERROR, "buffer is not locked");
    }

    /* we're done if we are already holding a sufficient lock level */
    if mode == BUFFER_LOCK_EXCLUSIVE || mode == BUFFER_LOCK_SHARE_EXCLUSIVE {
        *lockstate = pg_atomic_read_u64(&raw mut (*buf_hdr).state);
        return true;
    }

    /*
     * We are only holding a share lock right now, try to upgrade it to
     * SHARE_EXCLUSIVE.
     */
    Assert!(mode == BUFFER_LOCK_SHARE);

    old_state = pg_atomic_read_u64(&raw mut (*buf_hdr).state);
    loop {
        let mut desired_state: uint64;

        desired_state = old_state;

        /*
         * Can't upgrade if somebody else holds the lock in exclusive or
         * share-exclusive mode.
         */
        if unlikely((old_state & (BM_LOCK_VAL_EXCLUSIVE | BM_LOCK_VAL_SHARE_EXCLUSIVE)) != 0) {
            return false;
        }

        /* currently held lock state */
        desired_state = desired_state.wrapping_sub(BM_LOCK_VAL_SHARED);

        /* new lock level */
        desired_state = desired_state.wrapping_add(BM_LOCK_VAL_SHARE_EXCLUSIVE);

        if likely(pg_atomic_compare_exchange_u64(
            &raw mut (*buf_hdr).state,
            &raw mut old_state,
            desired_state,
        )) {
            (*ref_).data.lockmode = BUFFER_LOCK_SHARE_EXCLUSIVE;
            *lockstate = desired_state;

            return true;
        }
    }
}

/*
 * Try to acquire the right to set hint bits on the buffer.
 *
 * To be allowed to set hint bits, this backend needs to hold either a
 * share-exclusive or an exclusive lock. In case this backend only holds a
 * share lock, this function will try to upgrade the lock to
 * share-exclusive. The caller is only allowed to set hint bits if true is
 * returned.
 *
 * Once BufferBeginSetHintBits() has returned true, hint bits may be set
 * without further calls to BufferBeginSetHintBits(), until the buffer is
 * unlocked.
 *
 *
 * Requiring a share-exclusive lock to set hint bits prevents setting hint
 * bits on buffers that are currently being written out, which could corrupt
 * the checksum on the page. Flushing buffers also requires a share-exclusive
 * lock.
 *
 * Due to a lock >= share-exclusive being required to set hint bits, only one
 * backend can set hint bits at a time. Allowing multiple backends to set hint
 * bits would require more complicated locking: For setting hint bits we'd
 * need to store the count of backends currently setting hint bits, for I/O we
 * would need another lock-level conflicting with the hint-setting
 * lock-level. Given that the share-exclusive lock for setting hint bits is
 * only held for a short time, that backends often would just set the same
 * hint bits and that the cost of occasionally not setting hint bits in hotly
 * accessed pages is fairly low, this seems like an acceptable tradeoff.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufferBeginSetHintBits(buffer: Buffer) -> bool {
    let buf_hdr: *mut BufferDesc;
    let mut lockstate: uint64 = 0; /* uninitialized in the C */

    if BufferIsLocal(buffer) {
        /*
         * NB: Will need to check if there is a write in progress, once it is
         * possible for writes to be done asynchronously.
         */
        return true;
    }

    buf_hdr = GetBufferDescriptor((buffer - 1) as uint32);

    return SharedBufferBeginSetHintBits(buffer, buf_hdr, &raw mut lockstate);
}

/*
 * End a phase of setting hint bits on this buffer, started with
 * BufferBeginSetHintBits().
 *
 * This would strictly speaking not be required (i.e. the caller could do
 * MarkBufferDirtyHint() if so desired), but allows us to perform some sanity
 * checks.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufferFinishSetHintBits(
    buffer: Buffer,
    mark_dirty: bool,
    buffer_std: bool,
) {
    if !BufferIsLocal(buffer) {
        Assert!(
            BufferIsLockedByMeInMode(buffer, BUFFER_LOCK_SHARE_EXCLUSIVE)
                || BufferIsLockedByMeInMode(buffer, BUFFER_LOCK_EXCLUSIVE)
        );
    }

    if mark_dirty {
        MarkBufferDirtyHint(buffer, buffer_std);
    }
}

/*
 * Try to set hint bits on a single 16bit value in a buffer.
 *
 * If hint bits are allowed to be set, set *ptr = val, try to mark the buffer
 * dirty and return true. Otherwise false is returned.
 *
 * *ptr needs to be a pointer to memory within the buffer.
 *
 * This is a bit faster than BufferBeginSetHintBits() /
 * BufferFinishSetHintBits() when setting hints once in a buffer, but slower
 * than the former when setting hint bits multiple times in the same buffer.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufferSetHintBits16(
    ptr: *mut uint16,
    val: uint16,
    buffer: Buffer,
) -> bool {
    let buf_hdr: *mut BufferDesc;
    let mut lockstate: uint64 = 0; /* uninitialized in the C */
    if ASSERT_CHECKING {
        let page: *mut c_char;

        /* verify that the address is on the page */
        page = BufferGetPage(buffer) as *mut c_char;
        Assert!(
            ptr as *mut c_char >= page && (ptr as *mut c_char) < page.wrapping_add(BLCKSZ as usize)
        );
    }

    if BufferIsLocal(buffer) {
        *ptr = val;

        MarkLocalBufferDirty(buffer);

        return true;
    }

    buf_hdr = GetBufferDescriptor((buffer - 1) as uint32);

    if SharedBufferBeginSetHintBits(buffer, buf_hdr, &raw mut lockstate) {
        *ptr = val;

        MarkSharedBufferDirtyHint(buffer, buf_hdr, lockstate, true);

        return true;
    }

    return false;
}

/*
 *	Functions for buffer I/O handling
 *
 *	Also note that these are used only for shared buffers, not local ones.
 */

/*
 * WaitIO -- Block until the IO_IN_PROGRESS flag on 'buf' is cleared.
 */
unsafe fn WaitIO(buf: *mut BufferDesc) {
    let cv: *mut ConditionVariable = BufferDescriptorGetIOCV(buf);

    /*
     * Should never end up here with unsubmitted IO, as no AIO unaware code
     * may be used while in batch mode and AIO aware code needs to have
     * submitted all staged IO to avoid deadlocks & slowness.
     */
    Assert!(!pgaio_have_staged());

    ConditionVariablePrepareToSleep(cv);
    loop {
        let buf_state: uint64;
        let mut iow: PgAioWaitRef;

        /*
         * It may not be necessary to acquire the spinlock to check the flag
         * here, but since this test is essential for correctness, we'd better
         * play it safe.
         */
        buf_state = LockBufHdr(buf);

        /*
         * Copy the wait reference while holding the spinlock. This protects
         * against a concurrent TerminateBufferIO() in another backend from
         * clearing the wref while it's being read.
         */
        iow = (*buf).io_wref;
        UnlockBufHdr(buf);

        /* no IO in progress, we don't need to wait */
        if (buf_state & BM_IO_IN_PROGRESS) == 0 {
            break;
        }

        /*
         * The buffer has asynchronous IO in progress, wait for it to
         * complete.
         */
        if pgaio_wref_valid(&raw mut iow) {
            pgaio_wref_wait(&raw mut iow);

            /*
             * The AIO subsystem internally uses condition variables and thus
             * might remove this backend from the BufferDesc's CV. While that
             * wouldn't cause a correctness issue (the first CV sleep just
             * immediately returns if not already registered), it seems worth
             * avoiding unnecessary loop iterations, given that we take care
             * to do so at the start of the function.
             */
            ConditionVariablePrepareToSleep(cv);
            continue;
        }

        /* wait on BufferDesc->cv, e.g. for concurrent synchronous IO */
        ConditionVariableSleep(cv, WAIT_EVENT_BUFFER_IO as uint32);
    }
    ConditionVariableCancelSleep();
}

/*
 * StartSharedBufferIO: begin I/O on this buffer
 *	(Assumptions)
 *	The buffer is Pinned
 *
 * In several scenarios the buffer may already be undergoing I/O in this or
 * another backend. How to best handle that depends on the caller's
 * situation. It might be appropriate to wait synchronously (e.g., because the
 * buffer is about to be invalidated); wait asynchronously, using the buffer's
 * IO wait reference (e.g., because the caller is doing readahead and doesn't
 * need the buffer to be ready immediately); or to not wait at all (e.g.,
 * because the caller is trying to combine IO for this buffer with another
 * buffer).
 *
 * How and whether to wait is controlled by the wait and io_wref
 * parameters. In detail:
 *
 * - If the caller passes a non-NULL io_wref and the buffer has an I/O wait
 *   reference, the *io_wref is set to the buffer's io_wref and
 *   BUFFER_IO_IN_PROGRESS is returned. This is done regardless of the wait
 *   parameter.
 *
 * - If the caller passes a NULL io_wref (i.e. the caller does not want to
 *   asynchronously wait for the completion of the IO), wait = false and the
 *   buffer is undergoing IO, BUFFER_IO_IN_PROGRESS is returned.
 *
 * - If wait = true and either the buffer does not have a wait reference,
 *   or the caller passes io_wref = NULL, WaitIO() is used to wait for the IO
 *   to complete.  To avoid the potential of deadlocks and unnecessary delays,
 *   all staged I/O is submitted before waiting.
 *
 * Input operations are only attempted on buffers that are not BM_VALID, and
 * output operations only on buffers that are BM_VALID and BM_DIRTY, so we can
 * always tell if the work is already done.  If no I/O is necessary,
 * BUFFER_IO_ALREADY_DONE is returned.
 *
 * If we successfully marked the buffer as BM_IO_IN_PROGRESS,
 * BUFFER_IO_READY_FOR_IO is returned.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StartSharedBufferIO(
    buf: *mut BufferDesc,
    forInput: bool,
    wait: bool,
    io_wref: *mut PgAioWaitRef,
) -> StartBufferIOResult {
    let mut buf_state: uint64;

    ResourceOwnerEnlarge(CurrentResourceOwner);

    loop {
        buf_state = LockBufHdr(buf);

        if (buf_state & BM_IO_IN_PROGRESS) == 0 {
            break;
        }

        /* Join the existing IO */
        if !io_wref.is_null() && pgaio_wref_valid(&raw mut (*buf).io_wref) {
            *io_wref = (*buf).io_wref;
            UnlockBufHdr(buf);

            return BUFFER_IO_IN_PROGRESS;
        } else if !wait {
            UnlockBufHdr(buf);
            return BUFFER_IO_IN_PROGRESS;
        } else {
            /*
             * With wait = true, we always have to wait if the caller has
             * passed io_wref = NULL.
             *
             * Even with io_wref != NULL, we have to wait if the buffer's wait
             * ref is not valid but the IO is in progress, someone else
             * started IO but hasn't set the wait ref yet. We have no choice
             * but to wait until the IO completes.
             */
            UnlockBufHdr(buf);

            /*
             * If this backend currently has staged IO, submit it before
             * waiting for in-progress IO, to avoid potential deadlocks and
             * unnecessary delays.
             */
            pgaio_submit_staged();

            WaitIO(buf);
        }
    }

    /* Once we get here, there is definitely no I/O active on this buffer */

    /* Check if someone else already did the I/O */
    if if forInput {
        (buf_state & BM_VALID) != 0
    } else {
        (buf_state & BM_DIRTY) == 0
    } {
        UnlockBufHdr(buf);
        return BUFFER_IO_ALREADY_DONE;
    }

    /*
     * No IO in progress and not already done; we will start IO. It's possible
     * that the IO was in progress but we're not done, because the IO errored
     * out. We'll do the IO ourselves.
     */
    UnlockBufHdrExt(buf, buf_state, BM_IO_IN_PROGRESS, 0, 0);

    ResourceOwnerRememberBufferIO(CurrentResourceOwner, BufferDescriptorGetBuffer(buf));

    return BUFFER_IO_READY_FOR_IO;
}

/*
 * Wrapper around StartSharedBufferIO / StartLocalBufferIO. Only to be used
 * when the caller doesn't otherwise need to care about local vs shared. See
 * StartSharedBufferIO() for details.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StartBufferIO(
    buffer: Buffer,
    forInput: bool,
    wait: bool,
    io_wref: *mut PgAioWaitRef,
) -> StartBufferIOResult {
    let buf_hdr: *mut BufferDesc;

    if BufferIsLocal(buffer) {
        buf_hdr = GetLocalBufferDescriptor(buffer.wrapping_neg().wrapping_sub(1) as uint32);

        return StartLocalBufferIO(buf_hdr, forInput, wait, io_wref);
    } else {
        buf_hdr = GetBufferDescriptor((buffer - 1) as uint32);

        return StartSharedBufferIO(buf_hdr, forInput, wait, io_wref);
    }
}

/*
 * TerminateBufferIO: release a buffer we were doing I/O on
 *	(Assumptions)
 *	My process is executing IO for the buffer
 *	BM_IO_IN_PROGRESS bit is set for the buffer
 *	The buffer is Pinned
 *
 * If clear_dirty is true, we clear the buffer's BM_DIRTY flag.  This is
 * appropriate when terminating a successful write.
 *
 * set_flag_bits gets ORed into the buffer's flags.  It must include
 * BM_IO_ERROR in a failure case.  For successful completion it could
 * be 0, or BM_VALID if we just finished reading in the page.
 *
 * If forget_owner is true, we release the buffer I/O from the current
 * resource owner. (forget_owner=false is used when the resource owner itself
 * is being released)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TerminateBufferIO(
    buf: *mut BufferDesc,
    clear_dirty: bool,
    set_flag_bits: uint64,
    forget_owner: bool,
    release_aio: bool,
) {
    let mut buf_state: uint64;
    let mut unset_flag_bits: uint64 = 0;
    let mut refcount_change: c_int = 0;

    buf_state = LockBufHdr(buf);

    Assert!((buf_state & BM_IO_IN_PROGRESS) != 0);
    unset_flag_bits |= BM_IO_IN_PROGRESS;

    /* Clear earlier errors, if this IO failed, it'll be marked again */
    unset_flag_bits |= BM_IO_ERROR;

    if clear_dirty {
        unset_flag_bits |= BM_DIRTY | BM_CHECKPOINT_NEEDED;
    }

    if release_aio {
        /* release ownership by the AIO subsystem */
        Assert!(BUF_STATE_GET_REFCOUNT(buf_state) > 0);
        refcount_change = -1;
        pgaio_wref_clear(&raw mut (*buf).io_wref);
    }

    buf_state = UnlockBufHdrExt(
        buf,
        buf_state,
        set_flag_bits,
        unset_flag_bits,
        refcount_change,
    );

    if forget_owner {
        ResourceOwnerForgetBufferIO(CurrentResourceOwner, BufferDescriptorGetBuffer(buf));
    }

    ConditionVariableBroadcast(BufferDescriptorGetIOCV(buf));

    /*
     * Support LockBufferForCleanup()
     *
     * We may have just released the last pin other than the waiter's. In most
     * cases, this backend holds another pin on the buffer. But, if, for
     * example, this backend is completing an IO issued by another backend, it
     * may be time to wake the waiter.
     */
    if release_aio && (buf_state & BM_PIN_COUNT_WAITER) != 0 {
        WakePinCountWaiter(buf);
    }
}

/*
 * AbortBufferIO: Clean up active buffer I/O after an error.
 *
 *	All LWLocks & content locks we might have held have been released, but we
 *	haven't yet released buffer pins, so the buffer is still pinned.
 *
 *	If I/O was in progress, we always set BM_IO_ERROR, even though it's
 *	possible the error condition wasn't related to the I/O.
 *
 *  Note: this does not remove the buffer I/O from the resource owner.
 *  That's correct when we're releasing the whole resource owner, but
 *  beware if you use this in other contexts.
 */
unsafe fn AbortBufferIO(buffer: Buffer) {
    pg_func!(AbortBufferIO);
    let buf_hdr: *mut BufferDesc = GetBufferDescriptor((buffer - 1) as uint32);
    let buf_state: uint64;

    buf_state = LockBufHdr(buf_hdr);
    Assert!((buf_state & (BM_IO_IN_PROGRESS | BM_TAG_VALID)) != 0);

    if (buf_state & BM_VALID) == 0 {
        Assert!((buf_state & BM_DIRTY) == 0);
        UnlockBufHdr(buf_hdr);
    } else {
        Assert!((buf_state & BM_DIRTY) != 0);
        UnlockBufHdr(buf_hdr);

        /* Issue notice if this is not the first failure... */
        if (buf_state & BM_IO_ERROR) != 0 {
            /* Buffer is pinned, so we can read tag without spinlock */
            ereport!(
                WARNING,
                errcode(ERRCODE_IO_ERROR),
                errmsg!(
                    "could not write block %u of %s",
                    (*buf_hdr).tag.blockNum,
                    relpathperm(
                        BufTagGetRelFileLocator(&raw const (*buf_hdr).tag),
                        BufTagGetForkNum(&raw const (*buf_hdr).tag)
                    )
                    .str_
                    .as_ptr()
                ),
                errdetail!("Multiple failures --- write error might be permanent.")
            );
        }
    }

    TerminateBufferIO(buf_hdr, false, BM_IO_ERROR, false, false);
}

/*
 * Error context callback for errors occurring during shared buffer writes.
 */
unsafe extern "C" fn shared_buffer_write_error_callback(arg: *mut c_void) {
    let bufHdr: *mut BufferDesc = arg as *mut BufferDesc;

    /* Buffer is pinned, so we can read the tag without locking the spinlock */
    if !bufHdr.is_null() {
        errcontext!(
            "writing block %u of relation \"%s\"",
            (*bufHdr).tag.blockNum,
            relpathperm(
                BufTagGetRelFileLocator(&raw const (*bufHdr).tag),
                BufTagGetForkNum(&raw const (*bufHdr).tag)
            )
            .str_
            .as_ptr()
        );
    }
}

/*
 * Error context callback for errors occurring during local buffer writes.
 */
unsafe extern "C" fn local_buffer_write_error_callback(arg: *mut c_void) {
    let bufHdr: *mut BufferDesc = arg as *mut BufferDesc;

    if !bufHdr.is_null() {
        errcontext!(
            "writing block %u of relation \"%s\"",
            (*bufHdr).tag.blockNum,
            relpathbackend(
                BufTagGetRelFileLocator(&raw const (*bufHdr).tag),
                MyProcNumber,
                BufTagGetForkNum(&raw const (*bufHdr).tag)
            )
            .str_
            .as_ptr()
        );
    }
}

/*
 * RelFileLocator qsort/bsearch comparator; see RelFileLocatorEquals.
 */
unsafe extern "C" fn rlocator_comparator(p1: *const c_void, p2: *const c_void) -> c_int {
    let n1: RelFileLocator = *(p1 as *const RelFileLocator);
    let n2: RelFileLocator = *(p2 as *const RelFileLocator);

    if n1.relNumber < n2.relNumber {
        return -1;
    } else if n1.relNumber > n2.relNumber {
        return 1;
    }

    if n1.dbOid < n2.dbOid {
        return -1;
    } else if n1.dbOid > n2.dbOid {
        return 1;
    }

    if n1.spcOid < n2.spcOid {
        return -1;
    } else if n1.spcOid > n2.spcOid {
        return 1;
    } else {
        return 0;
    }
}

/*
 * Lock buffer header - set BM_LOCKED in buffer state.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LockBufHdr(desc: *mut BufferDesc) -> uint64 {
    pg_func!(LockBufHdr);
    let mut old_buf_state: uint64;

    Assert!(!BufferIsLocal(BufferDescriptorGetBuffer(desc)));

    loop {
        /*
         * Always try once to acquire the lock directly, without setting up
         * the spin-delay infrastructure. The work necessary for that shows up
         * in profiles and is rarely necessary.
         */
        old_buf_state = pg_atomic_fetch_or_u64(&raw mut (*desc).state, BM_LOCKED);
        if likely((old_buf_state & BM_LOCKED) == 0) {
            break; /* got lock */
        }

        /* and then spin without atomic operations until lock is released */
        {
            let mut delayStatus: SpinDelayStatus = zeroed(); /* uninitialized in the C */

            init_local_spin_delay!(&raw mut delayStatus);

            while (old_buf_state & BM_LOCKED) != 0 {
                perform_spin_delay(&raw mut delayStatus);
                old_buf_state = pg_atomic_read_u64(&raw mut (*desc).state);
            }
            finish_spin_delay(&raw mut delayStatus);
        }

        /*
         * Retry. The lock might obviously already be re-acquired by the time
         * we're attempting to get it again.
         */
    }

    return old_buf_state | BM_LOCKED;
}

/*
 * Wait until the BM_LOCKED flag isn't set anymore and return the buffer's
 * state at that point.
 *
 * Obviously the buffer could be locked by the time the value is returned, so
 * this is primarily useful in CAS style loops.
 */
#[unsafe(no_mangle)]
#[inline(never)] /* pg_noinline */
pub unsafe extern "C" fn WaitBufHdrUnlocked(buf: *mut BufferDesc) -> uint64 {
    pg_func!(WaitBufHdrUnlocked);
    let mut delayStatus: SpinDelayStatus = zeroed(); /* uninitialized in the C */
    let mut buf_state: uint64;

    init_local_spin_delay!(&raw mut delayStatus);

    buf_state = pg_atomic_read_u64(&raw mut (*buf).state);

    while (buf_state & BM_LOCKED) != 0 {
        perform_spin_delay(&raw mut delayStatus);
        buf_state = pg_atomic_read_u64(&raw mut (*buf).state);
    }

    finish_spin_delay(&raw mut delayStatus);

    return buf_state;
}

/*
 * BufferTag comparator.
 */
#[inline]
unsafe fn buffertag_comparator(ba: *const BufferTag, bb: *const BufferTag) -> c_int {
    let ret: c_int;
    let rlocatora: RelFileLocator;
    let rlocatorb: RelFileLocator;

    rlocatora = BufTagGetRelFileLocator(ba);
    rlocatorb = BufTagGetRelFileLocator(bb);

    ret = rlocator_comparator(
        (&raw const rlocatora).cast::<c_void>(),
        (&raw const rlocatorb).cast::<c_void>(),
    );

    if ret != 0 {
        return ret;
    }

    if BufTagGetForkNum(ba) < BufTagGetForkNum(bb) {
        return -1;
    }
    if BufTagGetForkNum(ba) > BufTagGetForkNum(bb) {
        return 1;
    }

    if (*ba).blockNum < (*bb).blockNum {
        return -1;
    }
    if (*ba).blockNum > (*bb).blockNum {
        return 1;
    }

    return 0;
}

/*
 * Comparator determining the writeout order in a checkpoint.
 *
 * It is important that tablespaces are compared first, the logic balancing
 * writes between tablespaces relies on it.
 */
#[inline]
unsafe fn ckpt_buforder_comparator(a: *const CkptSortItem, b: *const CkptSortItem) -> c_int {
    /* compare tablespace */
    if (*a).tsId < (*b).tsId {
        return -1;
    } else if (*a).tsId > (*b).tsId {
        return 1;
    }
    /* compare relation */
    if (*a).relNumber < (*b).relNumber {
        return -1;
    } else if (*a).relNumber > (*b).relNumber {
        return 1;
    }
    /* compare fork */
    else if (*a).forkNum < (*b).forkNum {
        return -1;
    } else if (*a).forkNum > (*b).forkNum {
        return 1;
    }
    /* compare block number */
    else if (*a).blockNum < (*b).blockNum {
        return -1;
    } else if (*a).blockNum > (*b).blockNum {
        return 1;
    }
    /* equal page IDs are unlikely, but not impossible */
    return 0;
}

/*
 * Comparator for a Min-Heap over the per-tablespace checkpoint completion
 * progress.
 */
unsafe extern "C" fn ts_ckpt_progress_comparator(
    a: Datum,
    b: Datum,
    #[allow(unused_variables)] arg: *mut c_void,
) -> c_int {
    let sa: *mut CkptTsStatus = DatumGetPointer(a) as *mut CkptTsStatus;
    let sb: *mut CkptTsStatus = DatumGetPointer(b) as *mut CkptTsStatus;

    /* we want a min-heap, so return 1 for the a < b */
    if (*sa).progress < (*sb).progress {
        return 1;
    } else if (*sa).progress == (*sb).progress {
        return 0;
    } else {
        return -1;
    }
}

/*
 * Initialize a writeback context, discarding potential previous state.
 *
 * *max_pending is a pointer instead of an immediate value, so the coalesce
 * limits can easily changed by the GUC mechanism, and so calling code does
 * not have to check the current configuration. A value of 0 means that no
 * writeback control will be performed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WritebackContextInit(
    context: *mut WritebackContext,
    max_pending: *mut c_int,
) {
    Assert!(*max_pending <= WRITEBACK_MAX_PENDING_FLUSHES);

    (*context).max_pending = max_pending;
    (*context).nr_pending = 0;
}

/*
 * Add buffer to list of pending writeback requests.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ScheduleBufferTagForWriteback(
    wb_context: *mut WritebackContext,
    io_context: IOContext,
    tag: *mut BufferTag,
) {
    let pending: *mut PendingWriteback;

    /*
     * As pg_flush_data() doesn't do anything with fsync disabled, there's no
     * point in tracking in that case.
     */
    if (io_direct_flags & IO_DIRECT_DATA) != 0 || !enableFsync {
        return;
    }

    /*
     * Add buffer to the pending writeback array, unless writeback control is
     * disabled.
     */
    if *(*wb_context).max_pending > 0 {
        Assert!(*(*wb_context).max_pending <= WRITEBACK_MAX_PENDING_FLUSHES);

        /*
         * &wb_context->pending_writebacks[wb_context->nr_pending++]: below
         * *max_pending, at most WRITEBACK_MAX_PENDING_FLUSHES, the array's
         * length
         */
        pending = (&raw mut (*wb_context).pending_writebacks)
            .cast::<PendingWriteback>()
            .offset((*wb_context).nr_pending as isize);
        (*wb_context).nr_pending += 1;

        (*pending).tag = *tag;
    }

    /*
     * Perform pending flushes if the writeback limit is exceeded. This
     * includes the case where previously an item has been added, but control
     * is now disabled.
     */
    if (*wb_context).nr_pending >= *(*wb_context).max_pending {
        IssuePendingWritebacks(wb_context, io_context);
    }
}

/*
 * #define ST_SORT sort_pending_writebacks
 * #define ST_ELEMENT_TYPE PendingWriteback
 * #define ST_COMPARE(a, b) buffertag_comparator(&a->tag, &b->tag)
 * #define ST_SCOPE static
 * #define ST_DEFINE
 * #include "lib/sort_template.h"
 */
st_sort! {
    ST_SORT = sort_pending_writebacks;
    ST_ELEMENT_TYPE = PendingWriteback;
    ST_COMPARE(a, b) = buffertag_comparator(&raw const (*a).tag, &raw const (*b).tag);
    ST_SCOPE = static;
    ST_DEFINE;
}

/*
 * Issue all pending writeback requests, previously scheduled with
 * ScheduleBufferTagForWriteback, to the OS.
 *
 * Because this is only used to improve the OSs IO scheduling we try to never
 * error out - it's just a hint.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn IssuePendingWritebacks(
    wb_context: *mut WritebackContext,
    io_context: IOContext,
) {
    let io_start: instr_time;
    let mut i: c_int;

    if (*wb_context).nr_pending == 0 {
        return;
    }

    /*
     * Executing the writes in-order can make them a lot faster, and allows to
     * merge writeback requests to consecutive blocks into larger writebacks.
     */
    sort_pending_writebacks(
        (&raw mut (*wb_context).pending_writebacks).cast::<PendingWriteback>(),
        (*wb_context).nr_pending as usize,
    );

    io_start = pgstat_prepare_io_time(track_io_timing);

    /*
     * Coalesce neighbouring writes, but nothing else. For that we iterate
     * through the, now sorted, array of pending flushes, and look forward to
     * find all neighbouring (or identical) writes.
     */
    i = 0;
    while i < (*wb_context).nr_pending {
        let mut cur: *mut PendingWriteback;
        let mut next: *mut PendingWriteback;
        let reln: SMgrRelation;
        let mut ahead: c_int;
        let tag: BufferTag;
        let currlocator: RelFileLocator;
        let mut nblocks: Size = 1;

        /* &wb_context->pending_writebacks[i], i < nr_pending */
        cur = (&raw mut (*wb_context).pending_writebacks)
            .cast::<PendingWriteback>()
            .offset(i as isize);
        tag = (*cur).tag;
        currlocator = BufTagGetRelFileLocator(&raw const tag);

        /*
         * Peek ahead, into following writeback requests, to see if they can
         * be combined with the current one.
         */
        ahead = 0;
        while i + ahead + 1 < (*wb_context).nr_pending {
            /* &wb_context->pending_writebacks[i + ahead + 1], below nr_pending */
            next = (&raw mut (*wb_context).pending_writebacks)
                .cast::<PendingWriteback>()
                .offset((i + ahead + 1) as isize);

            /* different file, stop */
            if !RelFileLocatorEquals(currlocator, BufTagGetRelFileLocator(&raw const (*next).tag))
                || BufTagGetForkNum(&raw const (*cur).tag)
                    != BufTagGetForkNum(&raw const (*next).tag)
            {
                break;
            }

            /* ok, block queued twice, skip */
            if (*cur).tag.blockNum == (*next).tag.blockNum {
                ahead += 1;
                continue;
            }

            /* only merge consecutive writes */
            if (*cur).tag.blockNum.wrapping_add(1) != (*next).tag.blockNum {
                break;
            }

            nblocks += 1;
            cur = next;
            ahead += 1;
        }

        i += ahead;

        /* and finally tell the kernel to write the data to storage */
        reln = smgropen(currlocator, INVALID_PROC_NUMBER);
        /* Size to the BlockNumber parameter, as the C's call converts it */
        smgrwriteback(
            reln,
            BufTagGetForkNum(&raw const tag),
            tag.blockNum,
            nblocks as BlockNumber,
        );
        i += 1;
    }

    /*
     * Assume that writeback requests are only issued for buffers containing
     * blocks of permanent relations.
     */
    pgstat_count_io_op_time(
        IOOBJECT_RELATION,
        io_context,
        IOOP_WRITEBACK,
        io_start,
        (*wb_context).nr_pending as uint32,
        0,
    );

    (*wb_context).nr_pending = 0;
}

/* ResourceOwner callbacks */

unsafe extern "C" fn ResOwnerReleaseBufferIO(res: Datum) {
    let buffer: Buffer = DatumGetInt32(res);

    AbortBufferIO(buffer);
}

unsafe extern "C" fn ResOwnerPrintBufferIO(res: Datum) -> *mut c_char {
    let buffer: Buffer = DatumGetInt32(res);

    return psprintf!("lost track of buffer IO on buffer %d", buffer);
}

/*
 * Release buffer as part of resource owner cleanup. This will only be called
 * if the buffer is pinned. If this backend held the content lock at the time
 * of the error we also need to release that (note that it is not possible to
 * hold a content lock without a pin).
 */
unsafe extern "C" fn ResOwnerReleaseBuffer(res: Datum) {
    pg_func!(ResOwnerReleaseBuffer);
    let buffer: Buffer = DatumGetInt32(res);

    /* Like ReleaseBuffer, but don't call ResourceOwnerForgetBuffer */
    if !BufferIsValid(buffer) {
        elog!(ERROR, "bad buffer ID: %d", buffer);
    }

    if BufferIsLocal(buffer) {
        UnpinLocalBufferNoOwner(buffer);
    } else {
        let ref_: *mut PrivateRefCountEntry;

        ref_ = GetPrivateRefCountEntry(buffer, false);

        /* not having a private refcount would imply resowner corruption */
        Assert!(!ref_.is_null());

        /*
         * If the buffer was locked at the time of the resowner release,
         * release the lock now. This should only happen after errors.
         */
        if (*ref_).data.lockmode != BUFFER_LOCK_UNLOCK {
            let buf: *mut BufferDesc = GetBufferDescriptor((buffer - 1) as uint32);

            HOLD_INTERRUPTS(); /* match the upcoming RESUME_INTERRUPTS */
            BufferLockUnlock(buffer, buf);
        }

        UnpinBufferNoOwner(GetBufferDescriptor((buffer - 1) as uint32));
    }
}

unsafe extern "C" fn ResOwnerPrintBuffer(res: Datum) -> *mut c_char {
    return DebugPrintBufferRefcount(DatumGetInt32(res));
}

/*
 * Helper function to evict unpinned buffer whose buffer header lock is
 * already acquired.
 */
unsafe fn EvictUnpinnedBufferInternal(desc: *mut BufferDesc, buffer_flushed: *mut bool) -> bool {
    let buf_state: uint64;
    let result: bool;

    *buffer_flushed = false;

    buf_state = pg_atomic_read_u64(&raw mut (*desc).state);
    Assert!((buf_state & BM_LOCKED) != 0);

    if (buf_state & BM_VALID) == 0 {
        UnlockBufHdr(desc);
        return false;
    }

    /* Check that it's not pinned already. */
    if BUF_STATE_GET_REFCOUNT(buf_state) > 0 {
        UnlockBufHdr(desc);
        return false;
    }

    PinBuffer_Locked(desc); /* releases spinlock */

    /* If it was dirty, try to clean it once. */
    if (buf_state & BM_DIRTY) != 0 {
        FlushUnlockedBuffer(desc, null_mut(), IOOBJECT_RELATION, IOCONTEXT_NORMAL);
        *buffer_flushed = true;
    }

    /* This will return false if it becomes dirty or someone else pins it. */
    result = InvalidateVictimBuffer(desc);

    UnpinBuffer(desc);

    return result;
}

/*
 * Try to evict the current block in a shared buffer.
 *
 * This function is intended for testing/development use only!
 *
 * To succeed, the buffer must not be pinned on entry, so if the caller had a
 * particular block in mind, it might already have been replaced by some other
 * block by the time this function runs.  It's also unpinned on return, so the
 * buffer might be occupied again by the time control is returned, potentially
 * even by the same block.  This inherent raciness without other interlocking
 * makes the function unsuitable for non-testing usage.
 *
 * *buffer_flushed is set to true if the buffer was dirty and has been
 * flushed, false otherwise.  However, *buffer_flushed=true does not
 * necessarily mean that we flushed the buffer, it could have been flushed by
 * someone else.
 *
 * Returns true if the buffer was valid and it has now been made invalid.
 * Returns false if it wasn't valid, if it couldn't be evicted due to a pin,
 * or if the buffer becomes dirty again while we're trying to write it out.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EvictUnpinnedBuffer(buf: Buffer, buffer_flushed: *mut bool) -> bool {
    let desc: *mut BufferDesc;

    Assert!(BufferIsValid(buf) && !BufferIsLocal(buf));

    /* Make sure we can pin the buffer. */
    ResourceOwnerEnlarge(CurrentResourceOwner);
    ReservePrivateRefCountEntry();

    desc = GetBufferDescriptor((buf - 1) as uint32);
    LockBufHdr(desc);

    return EvictUnpinnedBufferInternal(desc, buffer_flushed);
}

/*
 * Try to evict all the shared buffers.
 *
 * This function is intended for testing/development use only! See
 * EvictUnpinnedBuffer().
 *
 * The buffers_* parameters are mandatory and indicate the total count of
 * buffers that:
 * - buffers_evicted - were evicted
 * - buffers_flushed - were flushed
 * - buffers_skipped - could not be evicted
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EvictAllUnpinnedBuffers(
    buffers_evicted: *mut int32,
    buffers_flushed: *mut int32,
    buffers_skipped: *mut int32,
) {
    *buffers_evicted = 0;
    *buffers_skipped = 0;
    *buffers_flushed = 0;

    let mut buf: c_int = 1;
    while buf <= NBuffers {
        let desc: *mut BufferDesc = GetBufferDescriptor((buf - 1) as uint32);
        let buf_state: uint64;
        let mut buffer_flushed: bool = false; /* uninitialized in the C */

        CHECK_FOR_INTERRUPTS();

        buf_state = pg_atomic_read_u64(&raw mut (*desc).state);
        if (buf_state & BM_VALID) == 0 {
            buf += 1;
            continue;
        }

        ResourceOwnerEnlarge(CurrentResourceOwner);
        ReservePrivateRefCountEntry();

        LockBufHdr(desc);

        if EvictUnpinnedBufferInternal(desc, &raw mut buffer_flushed) {
            *buffers_evicted += 1;
        } else {
            *buffers_skipped += 1;
        }

        if buffer_flushed {
            *buffers_flushed += 1;
        }
        buf += 1;
    }
}

/*
 * Try to evict all the shared buffers containing provided relation's pages.
 *
 * This function is intended for testing/development use only! See
 * EvictUnpinnedBuffer().
 *
 * The caller must hold at least AccessShareLock on the relation to prevent
 * the relation from being dropped.
 *
 * The buffers_* parameters are mandatory and indicate the total count of
 * buffers that:
 * - buffers_evicted - were evicted
 * - buffers_flushed - were flushed
 * - buffers_skipped - could not be evicted
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EvictRelUnpinnedBuffers(
    rel: Relation,
    buffers_evicted: *mut int32,
    buffers_flushed: *mut int32,
    buffers_skipped: *mut int32,
) {
    Assert!(!RelationUsesLocalBuffers(rel));

    *buffers_skipped = 0;
    *buffers_evicted = 0;
    *buffers_flushed = 0;

    let mut buf: c_int = 1;
    while buf <= NBuffers {
        let desc: *mut BufferDesc = GetBufferDescriptor((buf - 1) as uint32);
        let mut buf_state: uint64 = pg_atomic_read_u64(&raw mut (*desc).state);
        let mut buffer_flushed: bool = false; /* uninitialized in the C */

        CHECK_FOR_INTERRUPTS();

        /* An unlocked precheck should be safe and saves some cycles. */
        if (buf_state & BM_VALID) == 0
            || !BufTagMatchesRelFileLocator(&raw const (*desc).tag, &raw const (*rel).rd_locator)
        {
            buf += 1;
            continue;
        }

        /* Make sure we can pin the buffer. */
        ResourceOwnerEnlarge(CurrentResourceOwner);
        ReservePrivateRefCountEntry();

        buf_state = LockBufHdr(desc);

        /* recheck, could have changed without the lock */
        if (buf_state & BM_VALID) == 0
            || !BufTagMatchesRelFileLocator(&raw const (*desc).tag, &raw const (*rel).rd_locator)
        {
            UnlockBufHdr(desc);
            buf += 1;
            continue;
        }

        if EvictUnpinnedBufferInternal(desc, &raw mut buffer_flushed) {
            *buffers_evicted += 1;
        } else {
            *buffers_skipped += 1;
        }

        if buffer_flushed {
            *buffers_flushed += 1;
        }
        buf += 1;
    }
}

/*
 * Helper function to mark unpinned buffer dirty whose buffer header lock is
 * already acquired.
 */
unsafe fn MarkDirtyUnpinnedBufferInternal(
    buf: Buffer,
    desc: *mut BufferDesc,
    buffer_already_dirty: *mut bool,
) -> bool {
    let buf_state: uint64;
    let mut result: bool = false;

    *buffer_already_dirty = false;

    buf_state = pg_atomic_read_u64(&raw mut (*desc).state);
    Assert!((buf_state & BM_LOCKED) != 0);

    if (buf_state & BM_VALID) == 0 {
        UnlockBufHdr(desc);
        return false;
    }

    /* Check that it's not pinned already. */
    if BUF_STATE_GET_REFCOUNT(buf_state) > 0 {
        UnlockBufHdr(desc);
        return false;
    }

    /* Pin the buffer and then release the buffer spinlock */
    PinBuffer_Locked(desc);

    /* If it was not already dirty, mark it as dirty. */
    if (buf_state & BM_DIRTY) == 0 {
        BufferLockAcquire(buf, desc, BUFFER_LOCK_EXCLUSIVE);
        MarkBufferDirty(buf);
        result = true;
        BufferLockUnlock(buf, desc);
    } else {
        *buffer_already_dirty = true;
    }

    UnpinBuffer(desc);

    return result;
}

/*
 * Try to mark the provided shared buffer as dirty.
 *
 * This function is intended for testing/development use only!
 *
 * Same as EvictUnpinnedBuffer() but with MarkBufferDirty() call inside.
 *
 * The buffer_already_dirty parameter is mandatory and indicate if the buffer
 * could not be dirtied because it is already dirty.
 *
 * Returns true if the buffer has successfully been marked as dirty.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MarkDirtyUnpinnedBuffer(
    buf: Buffer,
    buffer_already_dirty: *mut bool,
) -> bool {
    let desc: *mut BufferDesc;
    #[allow(unused_assignments)] /* the C's initial store, never read */
    let mut buffer_dirtied: bool = false;

    Assert!(!BufferIsLocal(buf));

    /* Make sure we can pin the buffer. */
    ResourceOwnerEnlarge(CurrentResourceOwner);
    ReservePrivateRefCountEntry();

    desc = GetBufferDescriptor((buf - 1) as uint32);
    LockBufHdr(desc);

    buffer_dirtied = MarkDirtyUnpinnedBufferInternal(buf, desc, buffer_already_dirty);
    /* Both can not be true at the same time */
    Assert!(!(buffer_dirtied && *buffer_already_dirty));

    return buffer_dirtied;
}

/*
 * Try to mark all the shared buffers containing provided relation's pages as
 * dirty.
 *
 * This function is intended for testing/development use only! See
 * MarkDirtyUnpinnedBuffer().
 *
 * The buffers_* parameters are mandatory and indicate the total count of
 * buffers that:
 * - buffers_dirtied - were dirtied
 * - buffers_already_dirty - were already dirty
 * - buffers_skipped - could not be dirtied because of a reason different
 * than a buffer being already dirty.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MarkDirtyRelUnpinnedBuffers(
    rel: Relation,
    buffers_dirtied: *mut int32,
    buffers_already_dirty: *mut int32,
    buffers_skipped: *mut int32,
) {
    Assert!(!RelationUsesLocalBuffers(rel));

    *buffers_dirtied = 0;
    *buffers_already_dirty = 0;
    *buffers_skipped = 0;

    let mut buf: c_int = 1;
    while buf <= NBuffers {
        let desc: *mut BufferDesc = GetBufferDescriptor((buf - 1) as uint32);
        let mut buf_state: uint64 = pg_atomic_read_u64(&raw mut (*desc).state);
        let mut buffer_already_dirty: bool = false; /* uninitialized in the C */

        CHECK_FOR_INTERRUPTS();

        /* An unlocked precheck should be safe and saves some cycles. */
        if (buf_state & BM_VALID) == 0
            || !BufTagMatchesRelFileLocator(&raw const (*desc).tag, &raw const (*rel).rd_locator)
        {
            buf += 1;
            continue;
        }

        /* Make sure we can pin the buffer. */
        ResourceOwnerEnlarge(CurrentResourceOwner);
        ReservePrivateRefCountEntry();

        buf_state = LockBufHdr(desc);

        /* recheck, could have changed without the lock */
        if (buf_state & BM_VALID) == 0
            || !BufTagMatchesRelFileLocator(&raw const (*desc).tag, &raw const (*rel).rd_locator)
        {
            UnlockBufHdr(desc);
            buf += 1;
            continue;
        }

        if MarkDirtyUnpinnedBufferInternal(buf, desc, &raw mut buffer_already_dirty) {
            *buffers_dirtied += 1;
        } else if buffer_already_dirty {
            *buffers_already_dirty += 1;
        } else {
            *buffers_skipped += 1;
        }
        buf += 1;
    }
}

/*
 * Try to mark all the shared buffers as dirty.
 *
 * This function is intended for testing/development use only! See
 * MarkDirtyUnpinnedBuffer().
 *
 * See MarkDirtyRelUnpinnedBuffers() above for details about the buffers_*
 * parameters.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MarkDirtyAllUnpinnedBuffers(
    buffers_dirtied: *mut int32,
    buffers_already_dirty: *mut int32,
    buffers_skipped: *mut int32,
) {
    *buffers_dirtied = 0;
    *buffers_already_dirty = 0;
    *buffers_skipped = 0;

    let mut buf: c_int = 1;
    while buf <= NBuffers {
        let desc: *mut BufferDesc = GetBufferDescriptor((buf - 1) as uint32);
        let buf_state: uint64;
        let mut buffer_already_dirty: bool = false; /* uninitialized in the C */

        CHECK_FOR_INTERRUPTS();

        buf_state = pg_atomic_read_u64(&raw mut (*desc).state);
        if (buf_state & BM_VALID) == 0 {
            buf += 1;
            continue;
        }

        ResourceOwnerEnlarge(CurrentResourceOwner);
        ReservePrivateRefCountEntry();

        LockBufHdr(desc);

        if MarkDirtyUnpinnedBufferInternal(buf, desc, &raw mut buffer_already_dirty) {
            *buffers_dirtied += 1;
        } else if buffer_already_dirty {
            *buffers_already_dirty += 1;
        } else {
            *buffers_skipped += 1;
        }
        buf += 1;
    }
}

/*
 * Generic implementation of the AIO handle staging callback for readv/writev
 * on local/shared buffers.
 *
 * Each readv/writev can target multiple buffers. The buffers have already
 * been registered with the IO handle.
 *
 * To make the IO ready for execution ("staging"), we need to ensure that the
 * targeted buffers are in an appropriate state while the IO is ongoing. For
 * that the AIO subsystem needs to have its own buffer pin, otherwise an error
 * in this backend could lead to this backend's buffer pin being released as
 * part of error handling, which in turn could lead to the buffer being
 * replaced while IO is ongoing.
 */
#[inline(always)] /* pg_always_inline */
unsafe fn buffer_stage_common(ioh: *mut PgAioHandle, is_write: bool, is_temp: bool) {
    let io_data: *mut uint64;
    let mut handle_data_len: uint8 = 0; /* uninitialized in the C */
    let mut io_ref: PgAioWaitRef = zeroed(); /* uninitialized in the C */
    let mut first: BufferTag = zeroed(); /* PG_USED_FOR_ASSERTS_ONLY = {0} */

    io_data = pgaio_io_get_handle_data(ioh, &raw mut handle_data_len);

    pgaio_io_get_wref(ioh, &raw mut io_ref);

    /* iterate over all buffers affected by the vectored readv/writev */
    let mut i: c_int = 0;
    while i < handle_data_len as c_int {
        let buffer: Buffer = *io_data.offset(i as isize) as Buffer;
        let buf_hdr: *mut BufferDesc = if is_temp {
            GetLocalBufferDescriptor(buffer.wrapping_neg().wrapping_sub(1) as uint32)
        } else {
            GetBufferDescriptor((buffer - 1) as uint32)
        };
        let mut buf_state: uint64;

        /*
         * Check that all the buffers are actually ones that could conceivably
         * be done in one IO, i.e. are sequential. This is the last
         * buffer-aware code before IO is actually executed and confusion
         * about which buffers are targeted by IO can be hard to debug, making
         * it worth doing extra-paranoid checks.
         */
        if i == 0 {
            first = (*buf_hdr).tag;
        } else {
            Assert!((*buf_hdr).tag.relNumber == first.relNumber);
            /* BlockNumber + int, in uint32 */
            Assert!((*buf_hdr).tag.blockNum == first.blockNum.wrapping_add(i as uint32));
        }

        if is_temp {
            buf_state = pg_atomic_read_u64(&raw mut (*buf_hdr).state);
        } else {
            buf_state = LockBufHdr(buf_hdr);
        }

        /* verify the buffer is in the expected state */
        Assert!((buf_state & BM_TAG_VALID) != 0);
        if is_write {
            Assert!((buf_state & BM_VALID) != 0);
            Assert!((buf_state & BM_DIRTY) != 0);
        } else {
            Assert!((buf_state & BM_VALID) == 0);
            Assert!((buf_state & BM_DIRTY) == 0);
        }

        /* temp buffers don't use BM_IO_IN_PROGRESS */
        if !is_temp {
            Assert!((buf_state & BM_IO_IN_PROGRESS) != 0);
        }

        Assert!(BUF_STATE_GET_REFCOUNT(buf_state) >= 1);

        /*
         * Reflect that the buffer is now owned by the AIO subsystem.
         *
         * For local buffers: This can't be done just via LocalRefCount, as
         * one might initially think, as this backend could error out while
         * AIO is still in progress, releasing all the pins by the backend
         * itself.
         *
         * This pin is released again in TerminateBufferIO().
         */
        (*buf_hdr).io_wref = io_ref;

        if is_temp {
            buf_state = buf_state.wrapping_add(BUF_REFCOUNT_ONE as uint64);
            pg_atomic_unlocked_write_u64(&raw mut (*buf_hdr).state, buf_state);
        } else {
            UnlockBufHdrExt(buf_hdr, buf_state, 0, 0, 1);
        }

        /*
         * Ensure the content lock that prevents buffer modifications while
         * the buffer is being written out is not released early due to an
         * error.
         */
        if is_write && !is_temp {
            Assert!(BufferLockHeldByMe(buf_hdr));

            /*
             * Lock is now owned by AIO subsystem.
             */
            BufferLockDisown(buffer, buf_hdr);
        }

        /*
         * Stop tracking this buffer via the resowner - the AIO system now
         * keeps track.
         */
        if !is_temp {
            ResourceOwnerForgetBufferIO(CurrentResourceOwner, buffer);
        }
        i += 1;
    }
}

/*
 * #define READV_COUNT_BITS	7
 * #define READV_COUNT_MASK	((1 << READV_COUNT_BITS) - 1)
 *
 * The C defines both inside buffer_readv_decode_error, below, and #undefs
 * them at the end of buffer_readv_encode_error; the two functions use them.
 * Both are ints.
 */
const READV_COUNT_BITS: c_int = 7;
const READV_COUNT_MASK: c_int = (1 << READV_COUNT_BITS) - 1;

/*
 * Decode readv errors as encoded by buffer_readv_encode_error().
 */
#[inline]
unsafe fn buffer_readv_decode_error(
    result: PgAioResult,
    zeroed_any: *mut bool,
    ignored_any: *mut bool,
    zeroed_or_error_count: *mut uint8,
    checkfail_count: *mut uint8,
    first_off: *mut uint8,
) {
    /* the bit-field result.error_data */
    let mut rem_error: uint32 = PgAioResult::error_data_raw(&raw const result);

    /* see static asserts in buffer_readv_encode_error */
    /* READV_COUNT_BITS and READV_COUNT_MASK are defined here in the C */

    *zeroed_any = (rem_error & 1) != 0;
    rem_error >>= 1;

    *ignored_any = (rem_error & 1) != 0;
    rem_error >>= 1;

    /* uint32 & (int converted to uint32), then to uint8 */
    *zeroed_or_error_count = (rem_error & READV_COUNT_MASK as uint32) as uint8;
    rem_error >>= READV_COUNT_BITS;

    *checkfail_count = (rem_error & READV_COUNT_MASK as uint32) as uint8;
    rem_error >>= READV_COUNT_BITS;

    *first_off = (rem_error & READV_COUNT_MASK as uint32) as uint8;
    #[allow(unused_assignments)] /* the C's last store, never read */
    {
        rem_error >>= READV_COUNT_BITS;
    }
}

/*
 * Helper to encode errors for buffer_readv_complete()
 *
 * Errors are encoded as follows:
 * - bit 0 indicates whether any page was zeroed (1) or not (0)
 * - bit 1 indicates whether any checksum failure was ignored (1) or not (0)
 * - next READV_COUNT_BITS bits indicate the number of errored or zeroed pages
 * - next READV_COUNT_BITS bits indicate the number of checksum failures
 * - next READV_COUNT_BITS bits indicate the first offset of the first page
 *   that was errored or zeroed or, if no errors/zeroes, the first ignored
 *   checksum
 */
#[inline]
#[allow(clippy::too_many_arguments)] /* the C's signature */
unsafe fn buffer_readv_encode_error(
    result: *mut PgAioResult,
    is_temp: bool,
    zeroed_any: bool,
    ignored_any: bool,
    error_count: uint8,
    zeroed_count: uint8,
    checkfail_count: uint8,
    first_error_off: uint8,
    first_zeroed_off: uint8,
    first_ignored_off: uint8,
) {
    let mut shift: uint8 = 0;
    let zeroed_or_error_count: uint8 = if error_count > 0 {
        error_count
    } else {
        zeroed_count
    };
    let first_off: uint8;

    /*
     * StaticAssertDecl(PG_IOV_MAX <= 1 << READV_COUNT_BITS,
     *                  "PG_IOV_MAX is bigger than reserved space for error data");
     */
    const _: () = assert!(
        PG_IOV_MAX <= 1 << READV_COUNT_BITS,
        "PG_IOV_MAX is bigger than reserved space for error data"
    );
    /*
     * StaticAssertDecl((1 + 1 + 3 * READV_COUNT_BITS) <= PGAIO_RESULT_ERROR_BITS,
     *                  "PGAIO_RESULT_ERROR_BITS is insufficient for buffer_readv");
     */
    const _: () = assert!(
        (1 + 1 + 3 * READV_COUNT_BITS) <= PGAIO_RESULT_ERROR_BITS,
        "PGAIO_RESULT_ERROR_BITS is insufficient for buffer_readv"
    );

    /*
     * We only have space to encode one offset - but luckily that's good
     * enough. If there is an error, the error is the interesting offset, same
     * with a zeroed buffer vs an ignored buffer.
     */
    if error_count > 0 {
        first_off = first_error_off;
    } else if zeroed_count > 0 {
        first_off = first_zeroed_off;
    } else {
        first_off = first_ignored_off;
    }

    Assert!(!zeroed_any || error_count == 0);

    /*
     * Each "result->error_data |= x" reads the 23-bit bit-field, which is
     * promoted to int, ORs x in the usual arithmetic conversions, and stores
     * the result back into the bit-field (the setter keeps the low 23 bits,
     * as the C's assignment does).
     */
    PgAioResult::set_error_data_raw(result, 0);

    /* (bool → int) << (uint8 → int): int */
    PgAioResult::set_error_data_raw(
        result,
        (PgAioResult::error_data_raw(result) as c_int | ((zeroed_any as c_int) << shift)) as uint32,
    );
    shift += 1;

    PgAioResult::set_error_data_raw(
        result,
        (PgAioResult::error_data_raw(result) as c_int | ((ignored_any as c_int) << shift))
            as uint32,
    );
    shift += 1;

    /* ((uint32) count) << (uint8 → int): uint32, and int | uint32 in uint32 */
    PgAioResult::set_error_data_raw(
        result,
        PgAioResult::error_data_raw(result) | ((zeroed_or_error_count as uint32) << shift),
    );
    shift += READV_COUNT_BITS as uint8;

    PgAioResult::set_error_data_raw(
        result,
        PgAioResult::error_data_raw(result) | ((checkfail_count as uint32) << shift),
    );
    shift += READV_COUNT_BITS as uint8;

    PgAioResult::set_error_data_raw(
        result,
        PgAioResult::error_data_raw(result) | ((first_off as uint32) << shift),
    );
    #[allow(unused_assignments)] /* the C's last store, never read */
    {
        shift += READV_COUNT_BITS as uint8;
    }

    PgAioResult::set_id_raw(
        result,
        (if is_temp {
            PGAIO_HCB_LOCAL_BUFFER_READV
        } else {
            PGAIO_HCB_SHARED_BUFFER_READV
        }) as uint32,
    );

    if error_count > 0 {
        PgAioResult::set_status_raw(result, PGAIO_RS_ERROR as uint32);
    } else {
        PgAioResult::set_status_raw(result, PGAIO_RS_WARNING as uint32);
    }

    /*
     * The encoding is complicated enough to warrant cross-checking it against
     * the decode function.
     */
    if ASSERT_CHECKING {
        let mut zeroed_any_2: bool = false; /* uninitialized in the C */
        let mut ignored_any_2: bool = false; /* uninitialized in the C */
        let mut zeroed_or_error_count_2: uint8 = 0; /* uninitialized in the C */
        let mut checkfail_count_2: uint8 = 0; /* uninitialized in the C */
        let mut first_off_2: uint8 = 0; /* uninitialized in the C */

        buffer_readv_decode_error(
            *result,
            &raw mut zeroed_any_2,
            &raw mut ignored_any_2,
            &raw mut zeroed_or_error_count_2,
            &raw mut checkfail_count_2,
            &raw mut first_off_2,
        );
        Assert!(zeroed_any == zeroed_any_2);
        Assert!(ignored_any == ignored_any_2);
        Assert!(zeroed_or_error_count == zeroed_or_error_count_2);
        Assert!(checkfail_count == checkfail_count_2);
        Assert!(first_off == first_off_2);
    }

    /*
     * #undef READV_COUNT_BITS
     * #undef READV_COUNT_MASK
     */
}

/*
 * Helper for AIO readv completion callbacks, supporting both shared and temp
 * buffers. Gets called once for each buffer in a multi-page read.
 */
#[inline(always)] /* pg_always_inline */
#[allow(clippy::too_many_arguments)] /* the C's signature */
unsafe fn buffer_readv_complete_one(
    td: *mut PgAioTargetData,
    buf_off: uint8,
    buffer: Buffer,
    flags: uint8,
    mut failed: bool,
    is_temp: bool,
    buffer_invalid: *mut bool,
    failed_checksum: *mut bool,
    ignored_checksum: *mut bool,
    zeroed_buffer: *mut bool,
) {
    let buf_hdr: *mut BufferDesc = if is_temp {
        GetLocalBufferDescriptor(buffer.wrapping_neg().wrapping_sub(1) as uint32)
    } else {
        GetBufferDescriptor((buffer - 1) as uint32)
    };
    let tag: BufferTag = (*buf_hdr).tag;
    let bufdata: *mut c_char = BufferGetBlock(buffer) as *mut c_char;
    let set_flag_bits: uint64;
    let mut piv_flags: c_int;

    /* check that the buffer is in the expected state for a read */
    if ASSERT_CHECKING {
        let buf_state: uint64 = pg_atomic_read_u64(&raw mut (*buf_hdr).state);

        Assert!((buf_state & BM_TAG_VALID) != 0);
        Assert!((buf_state & BM_VALID) == 0);
        /* temp buffers don't use BM_IO_IN_PROGRESS */
        if !is_temp {
            Assert!((buf_state & BM_IO_IN_PROGRESS) != 0);
        }
        Assert!((buf_state & BM_DIRTY) == 0);
    }

    *buffer_invalid = false;
    *failed_checksum = false;
    *ignored_checksum = false;
    *zeroed_buffer = false;

    /*
     * We ask PageIsVerified() to only log the message about checksum errors,
     * as the completion might be run in any backend (or IO workers). We will
     * report checksum errors in buffer_readv_report().
     */
    piv_flags = PIV_LOG_LOG;

    /* the local zero_damaged_pages may differ from the definer's */
    if (flags as c_int & READ_BUFFERS_IGNORE_CHECKSUM_FAILURES) != 0 {
        piv_flags |= PIV_IGNORE_CHECKSUM_FAILURE;
    }

    /*
     * If the buffers are marked for zero on error, we want to log that in
     * case of a checksum failure.
     */
    if (flags as c_int & READ_BUFFERS_ZERO_ON_ERROR) != 0 {
        piv_flags |= PIV_ZERO_BUFFERS_ON_ERROR;
    }

    /* Check for garbage data. */
    if !failed {
        /*
         * If the buffer is not currently pinned by this backend, e.g. because
         * we're completing this IO after an error, the buffer data will have
         * been marked as inaccessible when the buffer was unpinned. The AIO
         * subsystem holds a pin, but that doesn't prevent the buffer from
         * having been marked as inaccessible. The completion might also be
         * executed in a different process.
         */
        #[cfg(USE_VALGRIND)]
        if !BufferIsPinned(buffer) {
            VALGRIND_MAKE_MEM_DEFINED(bufdata, BLCKSZ as Size);
        }

        if !PageIsVerified(bufdata as Page, tag.blockNum, piv_flags, failed_checksum) {
            if (flags as c_int & READ_BUFFERS_ZERO_ON_ERROR) != 0 {
                memset(bufdata as *mut c_void, 0, BLCKSZ as usize);
                *zeroed_buffer = true;
            } else {
                *buffer_invalid = true;
                /* mark buffer as having failed */
                failed = true;
            }
        } else if *failed_checksum {
            *ignored_checksum = true;
        }

        /* undo what we did above */
        #[cfg(USE_VALGRIND)]
        if !BufferIsPinned(buffer) {
            VALGRIND_MAKE_MEM_NOACCESS(bufdata, BLCKSZ as Size);
        }

        /*
         * Immediately log a message about the invalid page, but only to the
         * server log. The reason to do so immediately is that this may be
         * executed in a different backend than the one that originated the
         * request. The reason to do so immediately is that the originator
         * might not process the query result immediately (because it is busy
         * doing another part of query processing) or at all (e.g. if it was
         * cancelled or errored out due to another IO also failing). The
         * definer of the IO will emit an ERROR or WARNING when processing the
         * IO's results
         *
         * To avoid duplicating the code to emit these log messages, we reuse
         * buffer_readv_report().
         */
        if *buffer_invalid || *failed_checksum || *zeroed_buffer {
            let mut result_one: PgAioResult = zeroed(); /* = {0} */

            buffer_readv_encode_error(
                &raw mut result_one,
                is_temp,
                *zeroed_buffer,
                *ignored_checksum,
                if *buffer_invalid { 1 } else { 0 },
                if *zeroed_buffer { 1 } else { 0 },
                if *failed_checksum { 1 } else { 0 },
                buf_off,
                buf_off,
                buf_off,
            );
            pgaio_result_report(result_one, td, LOG_SERVER_ONLY);
        }
    }

    /* Terminate I/O and set BM_VALID. */
    set_flag_bits = if failed { BM_IO_ERROR } else { BM_VALID };
    if is_temp {
        TerminateLocalBufferIO(buf_hdr, false, set_flag_bits, true);
    } else {
        TerminateBufferIO(buf_hdr, false, set_flag_bits, false, true);
    }

    /*
     * Call the BUFFER_READ_DONE tracepoint in the callback, even though the
     * callback may not be executed in the same backend that called
     * BUFFER_READ_START. The alternative would be to defer calling the
     * tracepoint to a later point (e.g. the local completion callback for
     * shared buffer reads), which seems even less helpful.
     */
    /*
     * TRACE_POSTGRESQL_BUFFER_READ_DONE(tag.forkNum,
     *                                   tag.blockNum,
     *                                   tag.spcOid,
     *                                   tag.dbOid,
     *                                   tag.relNumber,
     *                                   is_temp ? MyProcNumber : INVALID_PROC_NUMBER,
     *                                   false);
     */
}

/*
 * Perform completion handling of a single AIO read. This read may cover
 * multiple blocks / buffers.
 *
 * Shared between shared and local buffers, to reduce code duplication.
 */
#[inline(always)] /* pg_always_inline */
unsafe fn buffer_readv_complete(
    ioh: *mut PgAioHandle,
    prior_result: PgAioResult,
    cb_data: uint8,
    is_temp: bool,
) -> PgAioResult {
    let mut result: PgAioResult = prior_result;
    let td: *mut PgAioTargetData = pgaio_io_get_target_data(ioh);
    let mut first_error_off: uint8 = 0;
    let mut first_zeroed_off: uint8 = 0;
    let mut first_ignored_off: uint8 = 0;
    let mut error_count: uint8 = 0;
    let mut zeroed_count: uint8 = 0;
    let mut ignored_count: uint8 = 0;
    let mut checkfail_count: uint8 = 0;
    let io_data: *mut uint64;
    let mut handle_data_len: uint8 = 0; /* uninitialized in the C */

    if is_temp {
        Assert!(PgAioTargetData__bindgen_ty_1::is_temp_raw(
            &raw const (*td).smgr
        ));
        Assert!(pgaio_io_get_owner(ioh) == MyProcNumber);
    } else {
        Assert!(!PgAioTargetData__bindgen_ty_1::is_temp_raw(
            &raw const (*td).smgr
        ));
    }

    /*
     * Iterate over all the buffers affected by this IO and call the
     * per-buffer completion function for each buffer.
     */
    io_data = pgaio_io_get_handle_data(ioh, &raw mut handle_data_len);
    let mut buf_off: uint8 = 0;
    while buf_off < handle_data_len {
        /* uint64 to int, as the C's initialization converts it */
        let buf: Buffer = *io_data.offset(buf_off as isize) as Buffer;
        let failed: bool;
        let mut failed_verification: bool = false;
        let mut failed_checksum: bool = false;
        let mut zeroed_buffer: bool = false;
        let mut ignored_checksum: bool = false;

        Assert!(BufferIsValid(buf));

        /*
         * If the entire I/O failed on a lower-level, each buffer needs to be
         * marked as failed. In case of a partial read, the first few buffers
         * may be ok.
         */
        failed = PgAioResult::status_raw(&raw const prior_result) == PGAIO_RS_ERROR
            || prior_result.result <= buf_off as int32;

        buffer_readv_complete_one(
            td,
            buf_off,
            buf,
            cb_data,
            failed,
            is_temp,
            &raw mut failed_verification,
            &raw mut failed_checksum,
            &raw mut ignored_checksum,
            &raw mut zeroed_buffer,
        );

        /*
         * Track information about the number of different kinds of error
         * conditions across all pages, as there can be multiple pages failing
         * verification as part of one IO.
         */
        if failed_verification && !zeroed_buffer && {
            /* error_count++ == 0 */
            let old: uint8 = error_count;
            error_count = error_count.wrapping_add(1);
            old == 0
        } {
            first_error_off = buf_off;
        }
        if zeroed_buffer && {
            /* zeroed_count++ == 0 */
            let old: uint8 = zeroed_count;
            zeroed_count = zeroed_count.wrapping_add(1);
            old == 0
        } {
            first_zeroed_off = buf_off;
        }
        if ignored_checksum && {
            /* ignored_count++ == 0 */
            let old: uint8 = ignored_count;
            ignored_count = ignored_count.wrapping_add(1);
            old == 0
        } {
            first_ignored_off = buf_off;
        }
        if failed_checksum {
            checkfail_count = checkfail_count.wrapping_add(1);
        }
        buf_off += 1;
    }

    /*
     * If the smgr read succeeded [partially] and page verification failed for
     * some of the pages, adjust the IO's result state appropriately.
     */
    if PgAioResult::status_raw(&raw const prior_result) != PGAIO_RS_ERROR
        && (error_count > 0 || ignored_count > 0 || zeroed_count > 0)
    {
        buffer_readv_encode_error(
            &raw mut result,
            is_temp,
            zeroed_count > 0,
            ignored_count > 0,
            error_count,
            zeroed_count,
            checkfail_count,
            first_error_off,
            first_zeroed_off,
            first_ignored_off,
        );
        pgaio_result_report(result, td, DEBUG1);
    }

    /*
     * For shared relations this reporting is done in
     * shared_buffer_readv_complete_local().
     */
    if is_temp && checkfail_count > 0 {
        pgstat_report_checksum_failures_in_db((*td).smgr.rlocator.dbOid, checkfail_count as c_int);
    }

    return result;
}

/*
 * AIO error reporting callback for aio_shared_buffer_readv_cb and
 * aio_local_buffer_readv_cb.
 *
 * The error is encoded / decoded in buffer_readv_encode_error() /
 * buffer_readv_decode_error().
 */
unsafe extern "C" fn buffer_readv_report(
    result: PgAioResult,
    td: *const PgAioTargetData,
    elevel: c_int,
) {
    pg_func!(buffer_readv_report);
    /* BlockNumber to int, as the C's initialization converts it */
    let nblocks: c_int = (*td).smgr.nblocks as c_int;
    let first: BlockNumber = (*td).smgr.blockNum;
    /* first + nblocks - 1: the int operands converted to uint32, wrapping */
    let last: BlockNumber = first.wrapping_add(nblocks as BlockNumber).wrapping_sub(1);
    let errProc: ProcNumber = if PgAioTargetData__bindgen_ty_1::is_temp_raw(&raw const (*td).smgr) {
        MyProcNumber
    } else {
        INVALID_PROC_NUMBER
    };
    let rpath: RelPathStr = relpathbackend(
        (*td).smgr.rlocator,
        errProc,
        PgAioTargetData__bindgen_ty_1::forkNum_raw(&raw const (*td).smgr),
    );
    let mut zeroed_any: bool = false; /* uninitialized in the C */
    let mut ignored_any: bool = false; /* uninitialized in the C */
    let mut zeroed_or_error_count: uint8 = 0; /* uninitialized in the C */
    let mut checkfail_count: uint8 = 0; /* uninitialized in the C */
    let mut first_off: uint8 = 0; /* uninitialized in the C */
    let affected_count: uint8;
    let msg_one: *const c_char;
    let msg_mult: *const c_char;
    let det_mult: *const c_char;
    let hint_mult: *const c_char;

    buffer_readv_decode_error(
        result,
        &raw mut zeroed_any,
        &raw mut ignored_any,
        &raw mut zeroed_or_error_count,
        &raw mut checkfail_count,
        &raw mut first_off,
    );

    /*
     * Treat a read that had both zeroed buffers *and* ignored checksums as a
     * special case, it's too irregular to be emitted the same way as the
     * other cases.
     */
    if zeroed_any && ignored_any {
        Assert!(zeroed_any && ignored_any);
        Assert!(nblocks > 1); /* same block can't be both zeroed and ignored */
        Assert!(PgAioResult::status_raw(&raw const result) != PGAIO_RS_ERROR);
        affected_count = zeroed_or_error_count;

        /*
         * The uint8 counts are promoted to int; %u takes them as unsigned
         * int, the same bits.  first + first_off is computed in uint32.
         */
        ereport!(
            elevel,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!(
                "zeroing %u page(s) and ignoring %u checksum failure(s) among blocks %u..%u of relation \"%s\"",
                affected_count as c_uint,
                checkfail_count as c_uint,
                first,
                last,
                rpath.str_.as_ptr()
            ),
            if affected_count > 1 {
                errdetail!(
                    "Block %u held the first zeroed page.",
                    first.wrapping_add(first_off as BlockNumber)
                )
            } else {
                0
            },
            errhint_plural!(
                "See server log for details about the other %d invalid block.",
                "See server log for details about the other %d invalid blocks.",
                (affected_count as c_int + checkfail_count as c_int - 1) as c_ulong,
                affected_count as c_int + checkfail_count as c_int - 1
            )
        );
        return;
    }

    /*
     * The other messages are highly repetitive. To avoid duplicating a long
     * and complicated ereport(), gather the translated format strings
     * separately and then do one common ereport.
     */
    if PgAioResult::status_raw(&raw const result) == PGAIO_RS_ERROR {
        Assert!(!zeroed_any); /* can't have invalid pages when zeroing them */
        affected_count = zeroed_or_error_count;
        msg_one = gettext(c"invalid page in block %u of relation \"%s\"".as_ptr());
        msg_mult = gettext(c"%u invalid pages among blocks %u..%u of relation \"%s\"".as_ptr());
        det_mult = gettext(c"Block %u held the first invalid page.".as_ptr());
        hint_mult = gettext(c"See server log for the other %u invalid block(s).".as_ptr());
    } else if zeroed_any && !ignored_any {
        affected_count = zeroed_or_error_count;
        msg_one =
            gettext(c"invalid page in block %u of relation \"%s\"; zeroing out page".as_ptr());
        msg_mult = gettext(
            c"zeroing out %u invalid pages among blocks %u..%u of relation \"%s\"".as_ptr(),
        );
        det_mult = gettext(c"Block %u held the first zeroed page.".as_ptr());
        hint_mult = gettext(c"See server log for the other %u zeroed block(s).".as_ptr());
    } else if !zeroed_any && ignored_any {
        affected_count = checkfail_count;
        msg_one = gettext(c"ignoring checksum failure in block %u of relation \"%s\"".as_ptr());
        msg_mult = gettext(
            c"ignoring %u checksum failures among blocks %u..%u of relation \"%s\"".as_ptr(),
        );
        det_mult = gettext(c"Block %u held the first ignored page.".as_ptr());
        hint_mult = gettext(c"See server log for the other %u ignored block(s).".as_ptr());
    } else {
        pg_unreachable();
    }

    /*
     * The formats are variables, so the C errmsg_internal(),
     * errdetail_internal() and errhint_internal() are called directly
     * (RULES, section 4).  Each of the three msg_one formats takes
     * (%u, %s): first + first_off (uint32) and rpath.str; each msg_mult takes
     * (%u, %u, %u, %s): affected_count (uint8 promoted to int, which %u reads
     * as the same bits), first, last and rpath.str; each det_mult takes
     * (%u): first + first_off; each hint_mult takes (%u): affected_count - 1,
     * an int.
     */
    ereport!(
        elevel,
        errcode(ERRCODE_DATA_CORRUPTED),
        if affected_count == 1 {
            errmsg_internal(
                msg_one,
                first.wrapping_add(first_off as BlockNumber),
                rpath.str_.as_ptr(),
            )
        } else {
            errmsg_internal(
                msg_mult,
                affected_count as c_int,
                first,
                last,
                rpath.str_.as_ptr(),
            )
        },
        if affected_count > 1 {
            errdetail_internal(det_mult, first.wrapping_add(first_off as BlockNumber))
        } else {
            0
        },
        if affected_count > 1 {
            errhint_internal(hint_mult, affected_count as c_int - 1)
        } else {
            0
        }
    );
}

unsafe extern "C" fn shared_buffer_readv_stage(
    ioh: *mut PgAioHandle,
    #[allow(unused_variables)] cb_data: uint8,
) {
    buffer_stage_common(ioh, false, false);
}

unsafe extern "C" fn shared_buffer_readv_complete(
    ioh: *mut PgAioHandle,
    prior_result: PgAioResult,
    cb_data: uint8,
) -> PgAioResult {
    return buffer_readv_complete(ioh, prior_result, cb_data, false);
}

/*
 * We need a backend-local completion callback for shared buffers, to be able
 * to report checksum errors correctly. Unfortunately that can only safely
 * happen if the reporting backend has previously called
 * pgstat_prepare_report_checksum_failure(), which we can only guarantee in
 * the backend that started the IO. Hence this callback.
 */
unsafe extern "C" fn shared_buffer_readv_complete_local(
    ioh: *mut PgAioHandle,
    prior_result: PgAioResult,
    #[allow(unused_variables)] cb_data: uint8,
) -> PgAioResult {
    let mut zeroed_any: bool = false; /* uninitialized in the C */
    let mut ignored_any: bool = false; /* uninitialized in the C */
    let mut zeroed_or_error_count: uint8 = 0; /* uninitialized in the C */
    let mut checkfail_count: uint8 = 0; /* uninitialized in the C */
    let mut first_off: uint8 = 0; /* uninitialized in the C */

    if PgAioResult::status_raw(&raw const prior_result) == PGAIO_RS_OK {
        return prior_result;
    }

    buffer_readv_decode_error(
        prior_result,
        &raw mut zeroed_any,
        &raw mut ignored_any,
        &raw mut zeroed_or_error_count,
        &raw mut checkfail_count,
        &raw mut first_off,
    );

    if checkfail_count != 0 {
        let td: *mut PgAioTargetData = pgaio_io_get_target_data(ioh);

        pgstat_report_checksum_failures_in_db((*td).smgr.rlocator.dbOid, checkfail_count as c_int);
    }

    return prior_result;
}

unsafe extern "C" fn local_buffer_readv_stage(
    ioh: *mut PgAioHandle,
    #[allow(unused_variables)] cb_data: uint8,
) {
    buffer_stage_common(ioh, false, true);
}

unsafe extern "C" fn local_buffer_readv_complete(
    ioh: *mut PgAioHandle,
    prior_result: PgAioResult,
    cb_data: uint8,
) -> PgAioResult {
    return buffer_readv_complete(ioh, prior_result, cb_data, true);
}

/* readv callback is passed READ_BUFFERS_* flags as callback data */
#[unsafe(no_mangle)]
pub static aio_shared_buffer_readv_cb: PgAioHandleCallbacks = PgAioHandleCallbacks {
    stage: Some(shared_buffer_readv_stage),
    complete_shared: Some(shared_buffer_readv_complete),
    /* need a local callback to report checksum failures */
    complete_local: Some(shared_buffer_readv_complete_local),
    report: Some(buffer_readv_report),
};

/* readv callback is passed READ_BUFFERS_* flags as callback data */
#[unsafe(no_mangle)]
pub static aio_local_buffer_readv_cb: PgAioHandleCallbacks = PgAioHandleCallbacks {
    stage: Some(local_buffer_readv_stage),
    complete_shared: None,

    /*
     * Note that this, in contrast to the shared_buffers case, uses
     * complete_local, as only the issuing backend has access to the required
     * datastructures. This is important in case the IO completion may be
     * consumed incidentally by another backend.
     */
    complete_local: Some(local_buffer_readv_complete),
    report: Some(buffer_readv_report),
};
