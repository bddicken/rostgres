/*-------------------------------------------------------------------------
 *
 * reorderbuffer.rs
 *	  PostgreSQL logical replay/reorder buffer management
 *
 *
 * Copyright (c) 2012-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/replication/logical/reorderbuffer.rs
 *
 * Ported from reorderbuffer.c.
 *
 * NOTES
 *	  This module gets handed individual pieces of transactions in the order
 *	  they are written to the WAL and is responsible to reassemble them into
 *	  toplevel transaction sized pieces. When a transaction is completely
 *	  reassembled - signaled by reading the transaction commit record - it
 *	  will then call the output plugin (cf. ReorderBufferCommit()) with the
 *	  individual changes. The output plugins rely on snapshots built by
 *	  snapbuild.c which hands them to us.
 *
 *	  Transactions and subtransactions/savepoints in postgres are not
 *	  immediately linked to each other from outside the performing
 *	  backend. Only at commit/abort (or special xact_assignment records) they
 *	  are linked together. Which means that we will have to splice together a
 *	  toplevel transaction from its subtransactions. To do that efficiently we
 *	  build a binary heap indexed by the smallest current lsn of the individual
 *	  subtransactions' changestreams. As the individual streams are inherently
 *	  ordered by LSN - since that is where we build them from - the transaction
 *	  can easily be reassembled by always using the subtransaction with the
 *	  smallest current LSN from the heap.
 *
 *	  In order to cope with large transactions - which can be several times as
 *	  big as the available memory - this module supports spooling the contents
 *	  of large transactions to disk. When the transaction is replayed the
 *	  contents of individual (sub-)transactions will be read from disk in
 *	  chunks.
 *
 *	  This module also has to deal with reassembling toast records from the
 *	  individual chunks stored in WAL. When a new (or initial) version of a
 *	  tuple is stored in WAL it will always be preceded by the toast chunks
 *	  emitted for the columns stored out of line. Within a single toplevel
 *	  transaction there will be no other data carrying records between a row's
 *	  toast chunks and the row data itself. See ReorderBufferToast* for
 *	  details.
 *
 *	  ReorderBuffer uses two special memory context types - SlabContext for
 *	  allocations of fixed-length structures (changes and transactions), and
 *	  GenerationContext for the variable-length transaction data (allocated
 *	  and freed in groups with similar lifespans).
 *
 *	  To limit the amount of memory used by decoded changes, we track memory
 *	  used at the reorder buffer level (i.e. total amount of memory), and for
 *	  each transaction. When the total amount of used memory exceeds the
 *	  limit, the transaction consuming the most memory is then serialized to
 *	  disk.
 *
 *	  Only decoded changes are evicted from memory (spilled to disk), not the
 *	  transaction records. The number of toplevel transactions is limited,
 *	  but a transaction with many subtransactions may still consume significant
 *	  amounts of memory. However, the transaction records are fairly small and
 *	  are not included in the memory limit.
 *
 *	  The current eviction algorithm is very simple - the transaction is
 *	  picked merely by size, while it might be useful to also consider age
 *	  (LSN) of the changes for example. With the new Generational memory
 *	  allocator, evicting the oldest changes would make it more likely the
 *	  memory gets actually freed.
 *
 *	  We use a max-heap with transaction size as the key to efficiently find
 *	  the largest transaction. We update the max-heap whenever the memory
 *	  counter is updated; however transactions with size 0 are not stored in
 *	  the heap, because they have no changes to evict.
 *
 *	  We still rely on max_changes_in_memory when loading serialized changes
 *	  back into memory. At that point we can't use the memory limit directly
 *	  as we load the subxacts independently. One option to deal with this
 *	  would be to count the subxacts, and allow each to allocate 1/N of the
 *	  memory limit. That however does not seem very appealing, because with
 *	  many subtransactions it may easily cause thrashing (short cycles of
 *	  deserializing and applying very few changes). We probably should give
 *	  a bit more memory to the oldest subtransactions, because it's likely
 *	  they are the source for the next sequence of changes.
 *
 * -------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{offset_of, size_of, size_of_val, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::{
    ENOENT, ENOSPC, S_ISDIR, bsearch, errno, memcpy, memset, sscanf, strcmp, strcpy, strlen,
    strncmp,
};
use pg_sys::*;

pg_check_decl!(ReorderBufferAllocate());
pg_check_decl!(ReorderBufferFree(_));
pg_check_decl!(ReorderBufferAllocChange(_));
pg_check_decl!(ReorderBufferFreeChange(_, _, _));
pg_check_decl!(ReorderBufferAllocTupleBuf(_, _));
pg_check_decl!(ReorderBufferFreeTupleBuf(_));
pg_check_decl!(ReorderBufferAllocRelids(_, _));
pg_check_decl!(ReorderBufferFreeRelids(_, _));
pg_check_decl!(ReorderBufferQueueChange(_, _, _, _, _));
pg_check_decl!(ReorderBufferQueueMessage(_, _, _, _, _, _, _, _));
pg_check_decl!(ReorderBufferGetOldestTXN(_));
pg_check_decl!(ReorderBufferGetOldestXmin(_));
pg_check_decl!(ReorderBufferSetRestartPoint(_, _));
pg_check_decl!(ReorderBufferAssignChild(_, _, _, _));
pg_check_decl!(ReorderBufferCommitChild(_, _, _, _, _));
pg_check_decl!(ReorderBufferCommit(_, _, _, _, _, _, _));
pg_check_decl!(ReorderBufferRememberPrepareInfo(_, _, _, _, _, _, _));
pg_check_decl!(ReorderBufferSkipPrepare(_, _));
pg_check_decl!(ReorderBufferPrepare(_, _, _));
pg_check_decl!(ReorderBufferFinishPrepared(_, _, _, _, _, _, _, _, _, _));
pg_check_decl!(ReorderBufferAbort(_, _, _, _));
pg_check_decl!(ReorderBufferAbortOld(_, _));
pg_check_decl!(ReorderBufferForget(_, _, _));
pg_check_decl!(ReorderBufferCleanupAbortedTupleCids(_, _, _, _));
pg_check_decl!(ReorderBufferInvalidate(_, _, _));
pg_check_decl!(ReorderBufferImmediateInvalidation(_, _, _));
pg_check_decl!(ReorderBufferProcessXid(_, _, _));
pg_check_decl!(ReorderBufferAddSnapshot(_, _, _, _));
pg_check_decl!(ReorderBufferSetBaseSnapshot(_, _, _, _));
pg_check_decl!(ReorderBufferAddNewCommandId(_, _, _, _));
pg_check_decl!(ReorderBufferAddNewTupleCids(_, _, _, _, _, _, _, _, _));
pg_check_decl!(ReorderBufferAddInvalidations(_, _, _, _, _));
pg_check_decl!(ReorderBufferAddDistributedInvalidations(_, _, _, _, _));
pg_check_decl!(ReorderBufferXidSetCatalogChanges(_, _, _));
pg_check_decl!(ReorderBufferGetCatalogChangesXacts(_));
pg_check_decl!(ReorderBufferXidHasCatalogChanges(_, _));
pg_check_decl!(ReorderBufferXidHasBaseSnapshot(_, _));
pg_check_decl!(StartupReorderBuffer());
pg_check_decl!(ResolveCminCmaxDuringDecoding(_, _, _, _, _, _));
pg_check_decl!(ReorderBufferGetInvalidations(_, _, _));

/*
 * Each transaction has an 8MB limit for invalidation messages distributed from
 * other transactions. This limit is set considering scenarios with many
 * concurrent logical decoding operations. When the distributed invalidation
 * messages reach this threshold, the transaction is marked as
 * RBTXN_DISTR_INVAL_OVERFLOWED to invalidate the complete cache as we have lost
 * some inval messages and hence don't know what needs to be invalidated.
 */
/* (int / size_t: the constant is a size_t) */
const MAX_DISTR_INVAL_MSG_PER_TXN: Size =
    (8 * 1024 * 1024) / size_of::<SharedInvalidationMessage>();

/* entry for a hash table we use to map from xid to our transaction state */
#[repr(C)]
struct ReorderBufferTXNByIdEnt {
    xid: TransactionId,
    txn: *mut ReorderBufferTXN,
}

/* data structures for (relfilelocator, ctid) => (cmin, cmax) mapping */
#[repr(C)]
struct ReorderBufferTupleCidKey {
    rlocator: RelFileLocator,
    tid: ItemPointerData,
}

#[repr(C)]
struct ReorderBufferTupleCidEnt {
    key: ReorderBufferTupleCidKey,
    cmin: CommandId,
    cmax: CommandId,
    combocid: CommandId, /* just for debugging */
}

/* Virtual file descriptor with file offset tracking */
#[repr(C)]
struct TXNEntryFile {
    vfd: File, /* -1 when the file is closed */
    curOffset: off_t, /* offset for next write or read. Reset to 0
                * when vfd is opened. */
}

/* k-way in-order change iteration support structures */
#[repr(C)]
struct ReorderBufferIterTXNEntry {
    lsn: XLogRecPtr,
    change: *mut ReorderBufferChange,
    txn: *mut ReorderBufferTXN,
    file: TXNEntryFile,
    segno: XLogSegNo,
}

#[repr(C)]
struct ReorderBufferIterTXNState {
    heap: *mut binaryheap,
    nr_txns: Size,
    old_change: dlist_head,
    entries: [ReorderBufferIterTXNEntry; 0], /* FLEXIBLE_ARRAY_MEMBER */
}

/* state->entries, the flexible array member, as a pointer to its first element */
#[inline(always)]
unsafe fn entries(state: *mut ReorderBufferIterTXNState) -> *mut ReorderBufferIterTXNEntry {
    (&raw mut (*state).entries).cast::<ReorderBufferIterTXNEntry>()
}

/* toast datastructures */
#[repr(C)]
struct ReorderBufferToastEnt {
    chunk_id: Oid, /* toast_table.chunk_id */
    last_chunk_seq: int32, /* toast_table.chunk_seq of the last chunk we
                    * have seen */
    num_chunks: Size,   /* number of chunks we've already seen */
    size: Size,         /* combined size of chunks seen */
    chunks: dlist_head, /* linked list of chunks */
    reconstructed: *mut varlena, /* reconstructed varlena now pointed to in
                         * main tup */
}

/* Disk serialization support datastructures */
#[repr(C)]
struct ReorderBufferDiskChange {
    size: Size,
    change: ReorderBufferChange,
    /* data follows */
}

/*
 * The C defines this one much later, above DisplayMapping() (part 2); it is
 * here with the file's other structs.
 */
/* struct for sorting mapping files by LSN efficiently */
#[repr(C)]
struct RewriteMappingFile {
    lsn: XLogRecPtr,
    fname: [c_char; MAXPGPATH as usize],
}

/*
 * The layouts of the C's structs, from sizeof and offsetof compiled against
 * the oracle's headers (arm64 and x86-64 have the same for these):
 * ReorderBufferTXNByIdEnt 16 (xid 0, txn 8); ReorderBufferTupleCidKey 20
 * (rlocator 0, tid 12); ReorderBufferTupleCidEnt 32 (key 0, cmin 20,
 * cmax 24, combocid 28); TXNEntryFile 16 (vfd 0, curOffset 8);
 * ReorderBufferIterTXNEntry 48 (lsn 0, change 8, txn 16, file 24,
 * segno 40); ReorderBufferIterTXNState 32 (heap 0, nr_txns 8,
 * old_change 16, entries 32); ReorderBufferToastEnt 48 (chunk_id 0,
 * last_chunk_seq 4, num_chunks 8, size 16, chunks 24, reconstructed 40);
 * ReorderBufferDiskChange 96 (size 0, change 8); RewriteMappingFile 1032
 * (lsn 0, fname 8).
 */
const _: () = {
    assert!(size_of::<ReorderBufferTXNByIdEnt>() == 16);
    assert!(offset_of!(ReorderBufferTXNByIdEnt, xid) == 0);
    assert!(offset_of!(ReorderBufferTXNByIdEnt, txn) == 8);
    assert!(size_of::<ReorderBufferTupleCidKey>() == 20);
    assert!(offset_of!(ReorderBufferTupleCidKey, rlocator) == 0);
    assert!(offset_of!(ReorderBufferTupleCidKey, tid) == 12);
    assert!(size_of::<ReorderBufferTupleCidEnt>() == 32);
    assert!(offset_of!(ReorderBufferTupleCidEnt, key) == 0);
    assert!(offset_of!(ReorderBufferTupleCidEnt, cmin) == 20);
    assert!(offset_of!(ReorderBufferTupleCidEnt, cmax) == 24);
    assert!(offset_of!(ReorderBufferTupleCidEnt, combocid) == 28);
    assert!(size_of::<TXNEntryFile>() == 16);
    assert!(offset_of!(TXNEntryFile, vfd) == 0);
    assert!(offset_of!(TXNEntryFile, curOffset) == 8);
    assert!(size_of::<ReorderBufferIterTXNEntry>() == 48);
    assert!(offset_of!(ReorderBufferIterTXNEntry, lsn) == 0);
    assert!(offset_of!(ReorderBufferIterTXNEntry, change) == 8);
    assert!(offset_of!(ReorderBufferIterTXNEntry, txn) == 16);
    assert!(offset_of!(ReorderBufferIterTXNEntry, file) == 24);
    assert!(offset_of!(ReorderBufferIterTXNEntry, segno) == 40);
    assert!(size_of::<ReorderBufferIterTXNState>() == 32);
    assert!(offset_of!(ReorderBufferIterTXNState, heap) == 0);
    assert!(offset_of!(ReorderBufferIterTXNState, nr_txns) == 8);
    assert!(offset_of!(ReorderBufferIterTXNState, old_change) == 16);
    assert!(offset_of!(ReorderBufferIterTXNState, entries) == 32);
    assert!(size_of::<ReorderBufferToastEnt>() == 48);
    assert!(offset_of!(ReorderBufferToastEnt, chunk_id) == 0);
    assert!(offset_of!(ReorderBufferToastEnt, last_chunk_seq) == 4);
    assert!(offset_of!(ReorderBufferToastEnt, num_chunks) == 8);
    assert!(offset_of!(ReorderBufferToastEnt, size) == 16);
    assert!(offset_of!(ReorderBufferToastEnt, chunks) == 24);
    assert!(offset_of!(ReorderBufferToastEnt, reconstructed) == 40);
    assert!(size_of::<ReorderBufferDiskChange>() == 96);
    assert!(offset_of!(ReorderBufferDiskChange, size) == 0);
    assert!(offset_of!(ReorderBufferDiskChange, change) == 8);
    assert!(size_of::<RewriteMappingFile>() == 1032);
    assert!(offset_of!(RewriteMappingFile, lsn) == 0);
    assert!(offset_of!(RewriteMappingFile, fname) == 8);
};

/*
 * #define IsSpecInsert(action) \
 * ( \
 *     ((action) == REORDER_BUFFER_CHANGE_INTERNAL_SPEC_INSERT) \
 * )
 */
#[inline(always)]
fn IsSpecInsert(action: ReorderBufferChangeType) -> bool {
    action == REORDER_BUFFER_CHANGE_INTERNAL_SPEC_INSERT
}

/*
 * #define IsSpecConfirmOrAbort(action) \
 * ( \
 *     (((action) == REORDER_BUFFER_CHANGE_INTERNAL_SPEC_CONFIRM) || \
 *     ((action) == REORDER_BUFFER_CHANGE_INTERNAL_SPEC_ABORT)) \
 * )
 */
#[inline(always)]
fn IsSpecConfirmOrAbort(action: ReorderBufferChangeType) -> bool {
    (action == REORDER_BUFFER_CHANGE_INTERNAL_SPEC_CONFIRM)
        || (action == REORDER_BUFFER_CHANGE_INTERNAL_SPEC_ABORT)
}

/*
 * #define IsInsertOrUpdate(action) \
 * ( \
 *     (((action) == REORDER_BUFFER_CHANGE_INSERT) || \
 *     ((action) == REORDER_BUFFER_CHANGE_UPDATE) || \
 *     ((action) == REORDER_BUFFER_CHANGE_INTERNAL_SPEC_INSERT)) \
 * )
 */
#[inline(always)]
fn IsInsertOrUpdate(action: ReorderBufferChangeType) -> bool {
    (action == REORDER_BUFFER_CHANGE_INSERT)
        || (action == REORDER_BUFFER_CHANGE_UPDATE)
        || (action == REORDER_BUFFER_CHANGE_INTERNAL_SPEC_INSERT)
}

/*
 * Maximum number of changes kept in memory, per transaction. After that,
 * changes are spooled to disk.
 *
 * The current value should be sufficient to decode the entire transaction
 * without hitting disk in OLTP workloads, while starting to spool to disk in
 * other workloads reasonably fast.
 *
 * At some point in the future it probably makes sense to have a more elaborate
 * resource management here, but it's not entirely clear what that would look
 * like.
 */
/* a tentative definition in the C (a common symbol, zero-initialized) */
#[unsafe(no_mangle)]
pub static mut logical_decoding_work_mem: c_int = 0;
const max_changes_in_memory: Size = 4096; /* XXX for restore only */

/* GUC variable */
#[unsafe(no_mangle)]
pub static mut debug_logical_replication_streaming: c_int =
    DEBUG_LOGICAL_REP_STREAMING_BUFFERED as c_int;

/* the variables above have the types replication/reorderbuffer.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut c_int; 4] = [
            &raw mut pg_sys::logical_decoding_work_mem,
            &raw mut logical_decoding_work_mem,
            &raw mut pg_sys::debug_logical_replication_streaming,
            &raw mut debug_logical_replication_streaming,
        ];
    }
};

/* ---------------------------------------
 * primary reorderbuffer support routines
 * ---------------------------------------
 */
/* static ReorderBufferTXN *ReorderBufferAllocTXN(ReorderBuffer *rb); */
/* static void ReorderBufferFreeTXN(ReorderBuffer *rb, ReorderBufferTXN *txn); */
/* static ReorderBufferTXN *ReorderBufferTXNByXid(ReorderBuffer *rb,
 *                                                TransactionId xid, bool create, bool *is_new,
 *                                                XLogRecPtr lsn, bool create_as_top); */
/* static void ReorderBufferTransferSnapToParent(ReorderBufferTXN *txn,
 *                                               ReorderBufferTXN *subtxn); */

/* static void AssertTXNLsnOrder(ReorderBuffer *rb); */
/* static bool TransactionIdInSubxactArray(TransactionId xid,
 *                                         TransactionId *subxacts, int nsubxacts); */

/* ---------------------------------------
 * support functions for lsn-order iterating over the ->changes of a
 * transaction and its subtransactions
 *
 * used for iteration over the k-way heap merge of a transaction and its
 * subtransactions
 * ---------------------------------------
 */
/* static void ReorderBufferIterTXNInit(ReorderBuffer *rb, ReorderBufferTXN *txn,
 *                                      ReorderBufferIterTXNState *volatile *iter_state); */
/* static ReorderBufferChange *ReorderBufferIterTXNNext(ReorderBuffer *rb, ReorderBufferIterTXNState *state); */
/* static void ReorderBufferIterTXNFinish(ReorderBuffer *rb,
 *                                        ReorderBufferIterTXNState *state); */
/* static void ReorderBufferExecuteInvalidations(uint32 nmsgs, SharedInvalidationMessage *msgs); */

/*
 * ---------------------------------------
 * Disk serialization support functions
 * ---------------------------------------
 */
/* static void ReorderBufferCheckMemoryLimit(ReorderBuffer *rb); */
/* static void ReorderBufferSerializeTXN(ReorderBuffer *rb, ReorderBufferTXN *txn); */
/* static void ReorderBufferSerializeChange(ReorderBuffer *rb, ReorderBufferTXN *txn,
 *                                          int fd, ReorderBufferChange *change); */
/* static Size ReorderBufferRestoreChanges(ReorderBuffer *rb, ReorderBufferTXN *txn,
 *                                         TXNEntryFile *file, XLogSegNo *segno); */
/* static void ReorderBufferRestoreChange(ReorderBuffer *rb, ReorderBufferTXN *txn,
 *                                        char *data); */
/* static void ReorderBufferRestoreCleanup(ReorderBuffer *rb, ReorderBufferTXN *txn); */
/* static void ReorderBufferTruncateTXN(ReorderBuffer *rb, ReorderBufferTXN *txn,
 *                                      bool txn_prepared); */
/* static void ReorderBufferMaybeMarkTXNStreamed(ReorderBuffer *rb, ReorderBufferTXN *txn); */
/* static bool ReorderBufferCheckAndTruncateAbortedTXN(ReorderBuffer *rb, ReorderBufferTXN *txn); */
/* static void ReorderBufferCleanupSerializedTXNs(const char *slotname); */
/* static void ReorderBufferSerializedPath(char *path, ReplicationSlot *slot,
 *                                         TransactionId xid, XLogSegNo segno); */
/* static int ReorderBufferTXNSizeCompare(const pairingheap_node *a, const pairingheap_node *b, void *arg); */

/* static void ReorderBufferFreeSnap(ReorderBuffer *rb, Snapshot snap); */
/* static Snapshot ReorderBufferCopySnap(ReorderBuffer *rb, Snapshot orig_snap,
 *                                       ReorderBufferTXN *txn, CommandId cid); */

/*
 * ---------------------------------------
 * Streaming support functions
 * ---------------------------------------
 */
/* static inline bool ReorderBufferCanStream(ReorderBuffer *rb); */
/* static inline bool ReorderBufferCanStartStreaming(ReorderBuffer *rb); */
/* static void ReorderBufferStreamTXN(ReorderBuffer *rb, ReorderBufferTXN *txn); */
/* static void ReorderBufferStreamCommit(ReorderBuffer *rb, ReorderBufferTXN *txn); */

/* ---------------------------------------
 * toast reassembly support
 * ---------------------------------------
 */
/* static void ReorderBufferToastInitHash(ReorderBuffer *rb, ReorderBufferTXN *txn); */
/* static void ReorderBufferToastReset(ReorderBuffer *rb, ReorderBufferTXN *txn); */
/* static void ReorderBufferToastReplace(ReorderBuffer *rb, ReorderBufferTXN *txn,
 *                                       Relation relation, ReorderBufferChange *change); */
/* static void ReorderBufferToastAppendChunk(ReorderBuffer *rb, ReorderBufferTXN *txn,
 *                                           Relation relation, ReorderBufferChange *change); */

/*
 * ---------------------------------------
 * memory accounting
 * ---------------------------------------
 */
/* static Size ReorderBufferChangeSize(ReorderBufferChange *change); */
/* static void ReorderBufferChangeMemoryUpdate(ReorderBuffer *rb,
 *                                             ReorderBufferChange *change,
 *                                             ReorderBufferTXN *txn,
 *                                             bool addition, Size sz); */

/*
 * Allocate a new ReorderBuffer and clean out any old serialized state from
 * prior ReorderBuffer instances for the same slot.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferAllocate() -> *mut ReorderBuffer {
    let buffer: *mut ReorderBuffer;
    /* uninitialized in the C; the memset below clears it */
    let mut hash_ctl: HASHCTL = zeroed();
    let new_ctx: MemoryContext;

    Assert!(!MyReplicationSlot.is_null());

    /* allocate memory in own context, to have better accountability */
    new_ctx = AllocSetContextCreate(
        CurrentMemoryContext,
        c"ReorderBuffer",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    buffer = MemoryContextAlloc(new_ctx, size_of::<ReorderBuffer>()) as *mut ReorderBuffer;

    memset((&raw mut hash_ctl).cast(), 0, size_of::<HASHCTL>());

    (*buffer).context = new_ctx;

    (*buffer).change_context = SlabContextCreate(
        new_ctx,
        c"Change".as_ptr(),
        SLAB_DEFAULT_BLOCK_SIZE as Size,
        size_of::<ReorderBufferChange>(),
    );

    (*buffer).txn_context = SlabContextCreate(
        new_ctx,
        c"TXN".as_ptr(),
        SLAB_DEFAULT_BLOCK_SIZE as Size,
        size_of::<ReorderBufferTXN>(),
    );

    /*
     * To minimize memory fragmentation caused by long-running transactions
     * with changes spanning multiple memory blocks, we use a single
     * fixed-size memory block for decoded tuple storage. The performance
     * testing showed that the default memory block size maintains logical
     * decoding performance without causing fragmentation due to concurrent
     * transactions. One might think that we can use the max size as
     * SLAB_LARGE_BLOCK_SIZE but the test also showed it doesn't help resolve
     * the memory fragmentation.
     */
    (*buffer).tup_context = GenerationContextCreate(
        new_ctx,
        c"Tuples".as_ptr(),
        SLAB_DEFAULT_BLOCK_SIZE as Size,
        SLAB_DEFAULT_BLOCK_SIZE as Size,
        SLAB_DEFAULT_BLOCK_SIZE as Size,
    );

    hash_ctl.keysize = size_of::<TransactionId>();
    hash_ctl.entrysize = size_of::<ReorderBufferTXNByIdEnt>();
    hash_ctl.hcxt = (*buffer).context;

    (*buffer).by_txn = hash_create(
        c"ReorderBufferByXid".as_ptr(),
        1000,
        &raw const hash_ctl,
        HASH_ELEM | HASH_BLOBS | HASH_CONTEXT,
    );

    (*buffer).by_txn_last_xid = InvalidTransactionId;
    (*buffer).by_txn_last_txn = null_mut();

    (*buffer).outbuf = null_mut();
    (*buffer).outbufsize = 0;
    (*buffer).size = 0;

    /* txn_heap is ordered by transaction size */
    (*buffer).txn_heap = pairingheap_allocate(Some(ReorderBufferTXNSizeCompare), null_mut());

    (*buffer).spillTxns = 0;
    (*buffer).spillCount = 0;
    (*buffer).spillBytes = 0;
    (*buffer).streamTxns = 0;
    (*buffer).streamCount = 0;
    (*buffer).streamBytes = 0;
    (*buffer).memExceededCount = 0;
    (*buffer).totalTxns = 0;
    (*buffer).totalBytes = 0;

    (*buffer).current_restart_decoding_lsn = InvalidXLogRecPtr as XLogRecPtr;

    dlist_init(&raw mut (*buffer).toplevel_by_lsn);
    dlist_init(&raw mut (*buffer).txns_by_base_snapshot_lsn);
    dclist_init(&raw mut (*buffer).catchange_txns);

    /*
     * Ensure there's no stale data from prior uses of this slot, in case some
     * prior exit avoided calling ReorderBufferFree. Failure to do this can
     * produce duplicated txns, and it's very cheap if there's nothing there.
     */
    ReorderBufferCleanupSerializedTXNs(NameStr(&raw const (*MyReplicationSlot).data.name));

    buffer
}

/*
 * Free a ReorderBuffer
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferFree(rb: *mut ReorderBuffer) {
    let context: MemoryContext = (*rb).context;

    /*
     * We free separately allocated data by entirely scrapping reorderbuffer's
     * memory context.
     */
    MemoryContextDelete(context);

    /* Free disk space used by unconsumed reorder buffers */
    ReorderBufferCleanupSerializedTXNs(NameStr(&raw const (*MyReplicationSlot).data.name));
}

/*
 * Allocate a new ReorderBufferTXN.
 */
unsafe fn ReorderBufferAllocTXN(rb: *mut ReorderBuffer) -> *mut ReorderBufferTXN {
    let txn: *mut ReorderBufferTXN;

    txn = MemoryContextAlloc((*rb).txn_context, size_of::<ReorderBufferTXN>())
        as *mut ReorderBufferTXN;

    memset(txn.cast(), 0, size_of::<ReorderBufferTXN>());

    dlist_init(&raw mut (*txn).changes);
    dlist_init(&raw mut (*txn).tuplecids);
    dlist_init(&raw mut (*txn).subtxns);

    /* InvalidCommandId is not zero, so set it explicitly */
    (*txn).command_id = InvalidCommandId;
    (*txn).output_plugin_private = null_mut();

    txn
}

/*
 * Free a ReorderBufferTXN.
 */
unsafe fn ReorderBufferFreeTXN(rb: *mut ReorderBuffer, txn: *mut ReorderBufferTXN) {
    /* clean the lookup cache if we were cached (quite likely) */
    if (*rb).by_txn_last_xid == (*txn).xid {
        (*rb).by_txn_last_xid = InvalidTransactionId;
        (*rb).by_txn_last_txn = null_mut();
    }

    /* free data that's contained */

    if !(*txn).gid.is_null() {
        pfree((*txn).gid.cast());
        (*txn).gid = null_mut();
    }

    if !(*txn).tuplecid_hash.is_null() {
        hash_destroy((*txn).tuplecid_hash);
        (*txn).tuplecid_hash = null_mut();
    }

    if !(*txn).invalidations.is_null() {
        pfree((*txn).invalidations.cast());
        (*txn).invalidations = null_mut();
    }

    if !(*txn).invalidations_distributed.is_null() {
        pfree((*txn).invalidations_distributed.cast());
        (*txn).invalidations_distributed = null_mut();
    }

    /* Reset the toast hash */
    ReorderBufferToastReset(rb, txn);

    /* All changes must be deallocated */
    Assert!((*txn).size == 0);

    pfree(txn.cast());
}

/*
 * Allocate a ReorderBufferChange.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferAllocChange(
    rb: *mut ReorderBuffer,
) -> *mut ReorderBufferChange {
    let change: *mut ReorderBufferChange;

    change = MemoryContextAlloc((*rb).change_context, size_of::<ReorderBufferChange>())
        as *mut ReorderBufferChange;

    memset(change.cast(), 0, size_of::<ReorderBufferChange>());
    change
}

/*
 * Free a ReorderBufferChange and update memory accounting, if requested.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferFreeChange(
    rb: *mut ReorderBuffer,
    change: *mut ReorderBufferChange,
    upd_mem: bool,
) {
    /* update memory accounting info */
    if upd_mem {
        ReorderBufferChangeMemoryUpdate(
            rb,
            change,
            null_mut(),
            false,
            ReorderBufferChangeSize(change),
        );
    }

    /* free contained data */
    match (*change).action {
        REORDER_BUFFER_CHANGE_INSERT
        | REORDER_BUFFER_CHANGE_UPDATE
        | REORDER_BUFFER_CHANGE_DELETE
        | REORDER_BUFFER_CHANGE_INTERNAL_SPEC_INSERT => {
            if !(*change).data.tp.newtuple.is_null() {
                ReorderBufferFreeTupleBuf((*change).data.tp.newtuple);
                (*change).data.tp.newtuple = null_mut();
            }

            if !(*change).data.tp.oldtuple.is_null() {
                ReorderBufferFreeTupleBuf((*change).data.tp.oldtuple);
                (*change).data.tp.oldtuple = null_mut();
            }
        }
        REORDER_BUFFER_CHANGE_MESSAGE => {
            if !(*change).data.msg.prefix.is_null() {
                pfree((*change).data.msg.prefix.cast());
            }
            (*change).data.msg.prefix = null_mut();
            if !(*change).data.msg.message.is_null() {
                pfree((*change).data.msg.message.cast());
            }
            (*change).data.msg.message = null_mut();
        }
        REORDER_BUFFER_CHANGE_INVALIDATION => {
            if !(*change).data.inval.invalidations.is_null() {
                pfree((*change).data.inval.invalidations.cast());
            }
            (*change).data.inval.invalidations = null_mut();
        }
        REORDER_BUFFER_CHANGE_INTERNAL_SNAPSHOT => {
            if !(*change).data.snapshot.is_null() {
                ReorderBufferFreeSnap(rb, (*change).data.snapshot);
                (*change).data.snapshot = null_mut();
            }
        }
        /* no data in addition to the struct itself */
        REORDER_BUFFER_CHANGE_TRUNCATE => {
            if !(*change).data.truncate.relids.is_null() {
                ReorderBufferFreeRelids(rb, (*change).data.truncate.relids);
                (*change).data.truncate.relids = null_mut();
            }
        }
        REORDER_BUFFER_CHANGE_INTERNAL_SPEC_CONFIRM
        | REORDER_BUFFER_CHANGE_INTERNAL_SPEC_ABORT
        | REORDER_BUFFER_CHANGE_INTERNAL_COMMAND_ID
        | REORDER_BUFFER_CHANGE_INTERNAL_TUPLECID => {}
        /* the C's switch has no default: any other value does nothing */
        _ => {}
    }

    pfree(change.cast());
}

/*
 * Allocate a HeapTuple fitting a tuple of size tuple_len (excluding header
 * overhead).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferAllocTupleBuf(
    rb: *mut ReorderBuffer,
    tuple_len: Size,
) -> HeapTuple {
    let tuple: HeapTuple;
    let alloc_len: Size;

    alloc_len = tuple_len.wrapping_add(SizeofHeapTupleHeader);

    tuple =
        MemoryContextAlloc((*rb).tup_context, HEAPTUPLESIZE.wrapping_add(alloc_len)) as HeapTuple;
    (*tuple).t_data = tuple.cast::<c_char>().add(HEAPTUPLESIZE) as HeapTupleHeader;

    tuple
}

/*
 * Free a HeapTuple returned by ReorderBufferAllocTupleBuf().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferFreeTupleBuf(tuple: HeapTuple) {
    pfree(tuple.cast());
}

/*
 * Allocate an array for relids of truncated relations.
 *
 * We use the global memory context (for the whole reorder buffer), because
 * none of the existing ones seems like a good match (some are SLAB, so we
 * can't use those, and tup_context is meant for tuple data, not relids). We
 * could add yet another context, but it seems like an overkill - TRUNCATE is
 * not particularly common operation, so it does not seem worth it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferAllocRelids(
    rb: *mut ReorderBuffer,
    nrelids: c_int,
) -> *mut Oid {
    let relids: *mut Oid;
    let alloc_len: Size;

    alloc_len = size_of::<Oid>().wrapping_mul(nrelids as Size);

    relids = MemoryContextAlloc((*rb).context, alloc_len) as *mut Oid;

    relids
}

/*
 * Free an array of relids.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* rb is unused, as in the C */
pub unsafe extern "C" fn ReorderBufferFreeRelids(rb: *mut ReorderBuffer, relids: *mut Oid) {
    pfree(relids.cast());
}

/*
 * Return the ReorderBufferTXN from the given buffer, specified by Xid.
 * If create is true, and a transaction doesn't already exist, create it
 * (with the given LSN, and as top transaction if that's specified);
 * when this happens, is_new is set to true.
 */
unsafe fn ReorderBufferTXNByXid(
    rb: *mut ReorderBuffer,
    xid: TransactionId,
    create: bool,
    is_new: *mut bool,
    lsn: XLogRecPtr,
    create_as_top: bool,
) -> *mut ReorderBufferTXN {
    let mut txn: *mut ReorderBufferTXN;
    let ent: *mut ReorderBufferTXNByIdEnt;
    /* uninitialized in the C; hash_search sets it */
    let mut found: bool = false;

    Assert!(TransactionIdIsValid(xid));

    /*
     * Check the one-entry lookup cache first
     */
    if TransactionIdIsValid((*rb).by_txn_last_xid) && (*rb).by_txn_last_xid == xid {
        txn = (*rb).by_txn_last_txn;

        if !txn.is_null() {
            /* found it, and it's valid */
            if !is_new.is_null() {
                *is_new = false;
            }
            return txn;
        }

        /*
         * cached as non-existent, and asked not to create? Then nothing else
         * to do.
         */
        if !create {
            return null_mut();
        }
        /* otherwise fall through to create it */
    }

    /*
     * If the cache wasn't hit or it yielded a "does-not-exist" and we want to
     * create an entry.
     */

    /* search the lookup table */
    ent = hash_search(
        (*rb).by_txn,
        (&raw const xid).cast(),
        if create { HASH_ENTER } else { HASH_FIND },
        &raw mut found,
    ) as *mut ReorderBufferTXNByIdEnt;
    if found {
        txn = (*ent).txn;
    } else if create {
        /* initialize the new entry, if creation was requested */
        Assert!(!ent.is_null());
        Assert!(XLogRecPtrIsValid(lsn));

        (*ent).txn = ReorderBufferAllocTXN(rb);
        (*(*ent).txn).xid = xid;
        txn = (*ent).txn;
        (*txn).first_lsn = lsn;
        (*txn).restart_decoding_lsn = (*rb).current_restart_decoding_lsn;

        if create_as_top {
            dlist_push_tail(&raw mut (*rb).toplevel_by_lsn, &raw mut (*txn).node);
            AssertTXNLsnOrder(rb);
        }
    } else {
        txn = null_mut(); /* not found and not asked to create */
    }

    /* update cache */
    (*rb).by_txn_last_xid = xid;
    (*rb).by_txn_last_txn = txn;

    if !is_new.is_null() {
        *is_new = !found;
    }

    Assert!(!create || !txn.is_null());
    txn
}

/*
 * Record the partial change for the streaming of in-progress transactions.  We
 * can stream only complete changes so if we have a partial change like toast
 * table insert or speculative insert then we mark such a 'txn' so that it
 * can't be streamed.  We also ensure that if the changes in such a 'txn' can
 * be streamed and are above logical_decoding_work_mem threshold then we stream
 * them as soon as we have a complete change.
 */
unsafe fn ReorderBufferProcessPartialChange(
    rb: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
    change: *mut ReorderBufferChange,
    toast_insert: bool,
) {
    let toptxn: *mut ReorderBufferTXN;

    /*
     * The partial changes need to be processed only while streaming
     * in-progress transactions.
     */
    if !ReorderBufferCanStream(rb) {
        return;
    }

    /* Get the top transaction. */
    toptxn = rbtxn_get_toptxn(txn);

    /*
     * Indicate a partial change for toast inserts.  The change will be
     * considered as complete once we get the insert or update on the main
     * table and we are sure that the pending toast chunks are not required
     * anymore.
     *
     * If we allow streaming when there are pending toast chunks then such
     * chunks won't be released till the insert (multi_insert) is complete and
     * we expect the txn to have streamed all changes after streaming.  This
     * restriction is mainly to ensure the correctness of streamed
     * transactions and it doesn't seem worth uplifting such a restriction
     * just to allow this case because anyway we will stream the transaction
     * once such an insert is complete.
     */
    if toast_insert {
        (*toptxn).txn_flags |= RBTXN_HAS_PARTIAL_CHANGE as uint32;
    } else if rbtxn_has_partial_change(toptxn)
        && IsInsertOrUpdate((*change).action)
        && (*change).data.tp.clear_toast_afterwards
    {
        (*toptxn).txn_flags &= (!RBTXN_HAS_PARTIAL_CHANGE) as uint32;
    }

    /*
     * Indicate a partial change for speculative inserts.  The change will be
     * considered as complete once we get the speculative confirm or abort
     * token.
     */
    if IsSpecInsert((*change).action) {
        (*toptxn).txn_flags |= RBTXN_HAS_PARTIAL_CHANGE as uint32;
    } else if rbtxn_has_partial_change(toptxn) && IsSpecConfirmOrAbort((*change).action) {
        (*toptxn).txn_flags &= (!RBTXN_HAS_PARTIAL_CHANGE) as uint32;
    }

    /*
     * Stream the transaction if it is serialized before and the changes are
     * now complete in the top-level transaction.
     *
     * The reason for doing the streaming of such a transaction as soon as we
     * get the complete change for it is that previously it would have reached
     * the memory threshold and wouldn't get streamed because of incomplete
     * changes.  Delaying such transactions would increase apply lag for them.
     */
    if ReorderBufferCanStartStreaming(rb)
        && !(rbtxn_has_partial_change(toptxn))
        && rbtxn_is_serialized(txn)
        && rbtxn_has_streamable_change(toptxn)
    {
        ReorderBufferStreamTXN(rb, toptxn);
    }
}

/*
 * Queue a change into a transaction so it can be replayed upon commit or will be
 * streamed when we reach logical_decoding_work_mem threshold.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferQueueChange(
    rb: *mut ReorderBuffer,
    xid: TransactionId,
    lsn: XLogRecPtr,
    change: *mut ReorderBufferChange,
    toast_insert: bool,
) {
    let txn: *mut ReorderBufferTXN;

    txn = ReorderBufferTXNByXid(rb, xid, true, null_mut(), lsn, true);

    /*
     * If we have detected that the transaction is aborted while streaming the
     * previous changes or by checking its CLOG, there is no point in
     * collecting further changes for it.
     */
    if rbtxn_is_aborted(txn) {
        /*
         * We don't need to update memory accounting for this change as we
         * have not added it to the queue yet.
         */
        ReorderBufferFreeChange(rb, change, false);
        return;
    }

    /*
     * The changes that are sent downstream are considered streamable.  We
     * remember such transactions so that only those will later be considered
     * for streaming.
     */
    if (*change).action == REORDER_BUFFER_CHANGE_INSERT
        || (*change).action == REORDER_BUFFER_CHANGE_UPDATE
        || (*change).action == REORDER_BUFFER_CHANGE_DELETE
        || (*change).action == REORDER_BUFFER_CHANGE_INTERNAL_SPEC_INSERT
        || (*change).action == REORDER_BUFFER_CHANGE_TRUNCATE
        || (*change).action == REORDER_BUFFER_CHANGE_MESSAGE
    {
        let toptxn: *mut ReorderBufferTXN = rbtxn_get_toptxn(txn);

        (*toptxn).txn_flags |= RBTXN_HAS_STREAMABLE_CHANGE as uint32;
    }

    (*change).lsn = lsn;
    (*change).txn = txn;

    Assert!(XLogRecPtrIsValid(lsn));
    dlist_push_tail(&raw mut (*txn).changes, &raw mut (*change).node);
    (*txn).nentries = (*txn).nentries.wrapping_add(1);
    (*txn).nentries_mem = (*txn).nentries_mem.wrapping_add(1);

    /* update memory accounting information */
    ReorderBufferChangeMemoryUpdate(
        rb,
        change,
        null_mut(),
        true,
        ReorderBufferChangeSize(change),
    );

    /* process partial change */
    ReorderBufferProcessPartialChange(rb, txn, change, toast_insert);

    /* check the memory limits and evict something if needed */
    ReorderBufferCheckMemoryLimit(rb);
}

/*
 * A transactional message is queued to be processed upon commit and a
 * non-transactional message gets processed immediately.
 */
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn ReorderBufferQueueMessage(
    rb: *mut ReorderBuffer,
    xid: TransactionId,
    snap: Snapshot,
    lsn: XLogRecPtr,
    transactional: bool,
    prefix: *const c_char,
    message_size: Size,
    message: *const c_char,
) {
    if transactional {
        let oldcontext: MemoryContext;
        let change: *mut ReorderBufferChange;

        Assert!(xid != InvalidTransactionId);

        /*
         * We don't expect snapshots for transactional changes - we'll use the
         * snapshot derived later during apply (unless the change gets
         * skipped).
         */
        Assert!(snap.is_null());

        oldcontext = MemoryContextSwitchTo((*rb).context);

        change = ReorderBufferAllocChange(rb);
        (*change).action = REORDER_BUFFER_CHANGE_MESSAGE;
        (*change).data.msg.prefix = pstrdup(prefix);
        (*change).data.msg.message_size = message_size;
        (*change).data.msg.message = palloc(message_size) as *mut c_char;
        memcpy(
            (*change).data.msg.message.cast(),
            message.cast(),
            message_size,
        );

        ReorderBufferQueueChange(rb, xid, lsn, change, false);

        MemoryContextSwitchTo(oldcontext);
    } else {
        let mut txn: *mut ReorderBufferTXN = null_mut();
        /* volatile in the C; the body below only reads it */
        let snapshot_now: Snapshot = snap;

        /* Non-transactional changes require a valid snapshot. */
        Assert!(!snapshot_now.is_null());

        if xid != InvalidTransactionId {
            txn = ReorderBufferTXNByXid(rb, xid, true, null_mut(), lsn, true);
        }

        /* setup snapshot to allow catalog access */
        SetupHistoricSnapshot(snapshot_now, null_mut());
        let mut pg_try = PG_TRY(|| {
            (*rb).message.unwrap_unchecked()(rb, txn, lsn, false, prefix, message_size, message);

            TeardownHistoricSnapshot(false);
        });
        if PG_CATCH(&mut pg_try) {
            TeardownHistoricSnapshot(true);
            PG_RE_THROW();
        }
        PG_END_TRY(pg_try);
    }
}

/*
 * AssertTXNLsnOrder
 *		Verify LSN ordering of transaction lists in the reorderbuffer
 *
 * Other LSN-related invariants are checked too.
 *
 * No-op if assertions are not in use.
 */
unsafe fn AssertTXNLsnOrder(rb: *mut ReorderBuffer) {
    if ASSERT_CHECKING {
        let ctx: *mut LogicalDecodingContext = (*rb).private_data as *mut LogicalDecodingContext;
        /* uninitialized in the C; dlist_foreach sets both fields */
        let mut iter: dlist_iter = zeroed();
        let mut prev_first_lsn: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
        let mut prev_base_snap_lsn: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;

        /*
         * Skip the verification if we don't reach the LSN at which we start
         * decoding the contents of transactions yet because until we reach the
         * LSN, we could have transactions that don't have the association between
         * the top-level transaction and subtransaction yet and consequently have
         * the same LSN.  We don't guarantee this association until we try to
         * decode the actual contents of transaction. The ordering of the records
         * prior to the start_decoding_at LSN should have been checked before the
         * restart.
         */
        if SnapBuildXactNeedsSkip((*ctx).snapshot_builder, (*(*ctx).reader).EndRecPtr) {
            return;
        }

        dlist_foreach!(iter, &raw mut (*rb).toplevel_by_lsn, {
            let cur_txn: *mut ReorderBufferTXN = dlist_container!(ReorderBufferTXN, node, iter.cur);

            /* start LSN must be set */
            Assert!(XLogRecPtrIsValid((*cur_txn).first_lsn));

            /* If there is an end LSN, it must be higher than start LSN */
            if XLogRecPtrIsValid((*cur_txn).end_lsn) {
                Assert!((*cur_txn).first_lsn <= (*cur_txn).end_lsn);
            }

            /* Current initial LSN must be strictly higher than previous */
            if XLogRecPtrIsValid(prev_first_lsn) {
                Assert!(prev_first_lsn < (*cur_txn).first_lsn);
            }

            /* known-as-subtxn txns must not be listed */
            Assert!(!rbtxn_is_known_subxact(cur_txn));

            prev_first_lsn = (*cur_txn).first_lsn;
        });

        dlist_foreach!(iter, &raw mut (*rb).txns_by_base_snapshot_lsn, {
            let cur_txn: *mut ReorderBufferTXN =
                dlist_container!(ReorderBufferTXN, base_snapshot_node, iter.cur);

            /* base snapshot (and its LSN) must be set */
            Assert!(!(*cur_txn).base_snapshot.is_null());
            Assert!(XLogRecPtrIsValid((*cur_txn).base_snapshot_lsn));

            /* current LSN must be strictly higher than previous */
            if XLogRecPtrIsValid(prev_base_snap_lsn) {
                Assert!(prev_base_snap_lsn < (*cur_txn).base_snapshot_lsn);
            }

            /* known-as-subtxn txns must not be listed */
            Assert!(!rbtxn_is_known_subxact(cur_txn));

            prev_base_snap_lsn = (*cur_txn).base_snapshot_lsn;
        });
    }
}

/*
 * AssertChangeLsnOrder
 *
 * Check ordering of changes in the (sub)transaction.
 */
unsafe fn AssertChangeLsnOrder(txn: *mut ReorderBufferTXN) {
    if ASSERT_CHECKING {
        /* uninitialized in the C; dlist_foreach sets both fields */
        let mut iter: dlist_iter = zeroed();
        let mut prev_lsn: XLogRecPtr = (*txn).first_lsn;

        dlist_foreach!(iter, &raw mut (*txn).changes, {
            let cur_change: *mut ReorderBufferChange;

            cur_change = dlist_container!(ReorderBufferChange, node, iter.cur);

            Assert!(XLogRecPtrIsValid((*txn).first_lsn));
            Assert!(XLogRecPtrIsValid((*cur_change).lsn));
            Assert!((*txn).first_lsn <= (*cur_change).lsn);

            if XLogRecPtrIsValid((*txn).end_lsn) {
                Assert!((*cur_change).lsn <= (*txn).end_lsn);
            }

            Assert!(prev_lsn <= (*cur_change).lsn);

            prev_lsn = (*cur_change).lsn;
        });
    }
}

/*
 * ReorderBufferGetOldestTXN
 *		Return oldest transaction in reorderbuffer
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferGetOldestTXN(
    rb: *mut ReorderBuffer,
) -> *mut ReorderBufferTXN {
    let txn: *mut ReorderBufferTXN;

    AssertTXNLsnOrder(rb);

    if dlist_is_empty(&raw const (*rb).toplevel_by_lsn) {
        return null_mut();
    }

    txn = dlist_head_element!(ReorderBufferTXN, node, &raw mut (*rb).toplevel_by_lsn);

    Assert!(!rbtxn_is_known_subxact(txn));
    Assert!(XLogRecPtrIsValid((*txn).first_lsn));
    txn
}

/*
 * ReorderBufferGetOldestXmin
 *		Return oldest Xmin in reorderbuffer
 *
 * Returns oldest possibly running Xid from the point of view of snapshots
 * used in the transactions kept by reorderbuffer, or InvalidTransactionId if
 * there are none.
 *
 * Since snapshots are assigned monotonically, this equals the Xmin of the
 * base snapshot with minimal base_snapshot_lsn.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferGetOldestXmin(rb: *mut ReorderBuffer) -> TransactionId {
    let txn: *mut ReorderBufferTXN;

    AssertTXNLsnOrder(rb);

    if dlist_is_empty(&raw const (*rb).txns_by_base_snapshot_lsn) {
        return InvalidTransactionId;
    }

    txn = dlist_head_element!(
        ReorderBufferTXN,
        base_snapshot_node,
        &raw mut (*rb).txns_by_base_snapshot_lsn
    );
    (*(*txn).base_snapshot).xmin
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferSetRestartPoint(rb: *mut ReorderBuffer, ptr: XLogRecPtr) {
    (*rb).current_restart_decoding_lsn = ptr;
}

/*
 * ReorderBufferAssignChild
 *
 * Make note that we know that subxid is a subtransaction of xid, seen as of
 * the given lsn.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferAssignChild(
    rb: *mut ReorderBuffer,
    xid: TransactionId,
    subxid: TransactionId,
    lsn: XLogRecPtr,
) {
    let txn: *mut ReorderBufferTXN;
    let subtxn: *mut ReorderBufferTXN;
    /* uninitialized in the C; ReorderBufferTXNByXid sets both */
    let mut new_top: bool = false;
    let mut new_sub: bool = false;

    txn = ReorderBufferTXNByXid(rb, xid, true, &raw mut new_top, lsn, true);
    subtxn = ReorderBufferTXNByXid(rb, subxid, true, &raw mut new_sub, lsn, false);

    if !new_sub {
        if rbtxn_is_known_subxact(subtxn) {
            /* already associated, nothing to do */
            return;
        } else {
            /*
             * We already saw this transaction, but initially added it to the
             * list of top-level txns.  Now that we know it's not top-level,
             * remove it from there.
             */
            dlist_delete(&raw mut (*subtxn).node);
        }
    }

    (*subtxn).txn_flags |= RBTXN_IS_SUBXACT as uint32;
    (*subtxn).toplevel_xid = xid;
    Assert!((*subtxn).nsubtxns == 0);

    /* set the reference to top-level transaction */
    (*subtxn).toptxn = txn;

    /* add to subtransaction list */
    dlist_push_tail(&raw mut (*txn).subtxns, &raw mut (*subtxn).node);
    (*txn).nsubtxns = (*txn).nsubtxns.wrapping_add(1);

    /* Possibly transfer the subtxn's snapshot to its top-level txn. */
    ReorderBufferTransferSnapToParent(txn, subtxn);

    /* Verify LSN-ordering invariant */
    AssertTXNLsnOrder(rb);
}

/*
 * ReorderBufferTransferSnapToParent
 *		Transfer base snapshot from subtxn to top-level txn, if needed
 *
 * This is done if the top-level txn doesn't have a base snapshot, or if the
 * subtxn's base snapshot has an earlier LSN than the top-level txn's base
 * snapshot's LSN.  This can happen if there are no changes in the toplevel
 * txn but there are some in the subtxn, or the first change in subtxn has
 * earlier LSN than first change in the top-level txn and we learned about
 * their kinship only now.
 *
 * The subtransaction's snapshot is cleared regardless of the transfer
 * happening, since it's not needed anymore in either case.
 *
 * We do this as soon as we become aware of their kinship, to avoid queueing
 * extra snapshots to txns known-as-subtxns -- only top-level txns will
 * receive further snapshots.
 */
unsafe fn ReorderBufferTransferSnapToParent(
    txn: *mut ReorderBufferTXN,
    subtxn: *mut ReorderBufferTXN,
) {
    Assert!((*subtxn).toplevel_xid == (*txn).xid);

    if !(*subtxn).base_snapshot.is_null() {
        if (*txn).base_snapshot.is_null() || (*subtxn).base_snapshot_lsn < (*txn).base_snapshot_lsn
        {
            /*
             * If the toplevel transaction already has a base snapshot but
             * it's newer than the subxact's, purge it.
             */
            if !(*txn).base_snapshot.is_null() {
                SnapBuildSnapDecRefcount((*txn).base_snapshot);
                dlist_delete(&raw mut (*txn).base_snapshot_node);
            }

            /*
             * The snapshot is now the top transaction's; transfer it, and
             * adjust the list position of the top transaction in the list by
             * moving it to where the subtransaction is.
             */
            (*txn).base_snapshot = (*subtxn).base_snapshot;
            (*txn).base_snapshot_lsn = (*subtxn).base_snapshot_lsn;
            dlist_insert_before(
                &raw mut (*subtxn).base_snapshot_node,
                &raw mut (*txn).base_snapshot_node,
            );

            /*
             * The subtransaction doesn't have a snapshot anymore (so it
             * mustn't be in the list.)
             */
            (*subtxn).base_snapshot = null_mut();
            (*subtxn).base_snapshot_lsn = InvalidXLogRecPtr as XLogRecPtr;
            dlist_delete(&raw mut (*subtxn).base_snapshot_node);
        } else {
            /* Base snap of toplevel is fine, so subxact's is not needed */
            SnapBuildSnapDecRefcount((*subtxn).base_snapshot);
            dlist_delete(&raw mut (*subtxn).base_snapshot_node);
            (*subtxn).base_snapshot = null_mut();
            (*subtxn).base_snapshot_lsn = InvalidXLogRecPtr as XLogRecPtr;
        }
    }
}

/*
 * Associate a subtransaction with its toplevel transaction at commit
 * time. There may be no further changes added after this.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferCommitChild(
    rb: *mut ReorderBuffer,
    xid: TransactionId,
    subxid: TransactionId,
    commit_lsn: XLogRecPtr,
    end_lsn: XLogRecPtr,
) {
    let subtxn: *mut ReorderBufferTXN;

    subtxn = ReorderBufferTXNByXid(
        rb,
        subxid,
        false,
        null_mut(),
        InvalidXLogRecPtr as XLogRecPtr,
        false,
    );

    /*
     * No need to do anything if that subtxn didn't contain any changes
     */
    if subtxn.is_null() {
        return;
    }

    (*subtxn).final_lsn = commit_lsn;
    (*subtxn).end_lsn = end_lsn;

    /*
     * Assign this subxact as a child of the toplevel xact (no-op if already
     * done.)
     */
    ReorderBufferAssignChild(rb, xid, subxid, InvalidXLogRecPtr as XLogRecPtr);
}

/*
 * Support for efficiently iterating over a transaction's and its
 * subtransactions' changes.
 *
 * We do by doing a k-way merge between transactions/subtransactions. For that
 * we model the current heads of the different transactions as a binary heap
 * so we easily know which (sub-)transaction has the change with the smallest
 * lsn next.
 *
 * We assume the changes in individual transactions are already sorted by LSN.
 */

/*
 * Binary heap comparison function.
 */
unsafe extern "C" fn ReorderBufferIterCompare(a: Datum, b: Datum, arg: *mut c_void) -> c_int {
    let state: *mut ReorderBufferIterTXNState = arg as *mut ReorderBufferIterTXNState;
    let pos_a: XLogRecPtr = (*entries(state).offset(DatumGetInt32(a) as isize)).lsn;
    let pos_b: XLogRecPtr = (*entries(state).offset(DatumGetInt32(b) as isize)).lsn;

    if pos_a < pos_b {
        return 1;
    } else if pos_a == pos_b {
        return 0;
    }
    -1
}

/*
 * Allocate & initialize an iterator which iterates in lsn order over a
 * transaction and all its subtransactions.
 *
 * Note: The iterator state is returned through iter_state parameter rather
 * than the function's return value.  This is because the state gets cleaned up
 * in a PG_CATCH block in the caller, so we want to make sure the caller gets
 * back the state even if this function throws an exception.
 */
/*
 * iter_state is "ReorderBufferIterTXNState *volatile *" in the C: it points
 * at a local of ReorderBufferProcessTXN that the PG_CATCH block reads.  The
 * stores through it are stores through a raw pointer to memory the C helper
 * of PG_TRY can reach (port/RULES.md, section 7), so each reaches memory
 * before the next call.
 */
unsafe fn ReorderBufferIterTXNInit(
    rb: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
    iter_state: *mut *mut ReorderBufferIterTXNState,
) {
    let mut nr_txns: Size = 0;
    let state: *mut ReorderBufferIterTXNState;
    /* uninitialized in the C; dlist_foreach sets both fields */
    let mut cur_txn_i: dlist_iter = zeroed();
    let mut off: int32;

    *iter_state = null_mut();

    /* Check ordering of changes in the toplevel transaction. */
    AssertChangeLsnOrder(txn);

    /*
     * Calculate the size of our heap: one element for every transaction that
     * contains changes.  (Besides the transactions already in the reorder
     * buffer, we count the one we were directly passed.)
     */
    if (*txn).nentries > 0 {
        nr_txns += 1;
    }

    dlist_foreach!(cur_txn_i, &raw mut (*txn).subtxns, {
        let cur_txn: *mut ReorderBufferTXN;

        cur_txn = dlist_container!(ReorderBufferTXN, node, cur_txn_i.cur);

        /* Check ordering of changes in this subtransaction. */
        AssertChangeLsnOrder(cur_txn);

        if (*cur_txn).nentries > 0 {
            nr_txns += 1;
        }
    });

    /* allocate iteration state */
    state = MemoryContextAllocZero(
        (*rb).context,
        size_of::<ReorderBufferIterTXNState>()
            .wrapping_add(size_of::<ReorderBufferIterTXNEntry>().wrapping_mul(nr_txns)),
    ) as *mut ReorderBufferIterTXNState;

    (*state).nr_txns = nr_txns;
    dlist_init(&raw mut (*state).old_change);

    /* off < nr_txns is computed in size_t */
    off = 0;
    while (off as Size) < (*state).nr_txns {
        (*entries(state).offset(off as isize)).file.vfd = -1;
        (*entries(state).offset(off as isize)).segno = 0;
        off += 1;
    }

    /* allocate heap */
    (*state).heap = binaryheap_allocate(
        (*state).nr_txns as c_int,
        Some(ReorderBufferIterCompare),
        state.cast(),
    );

    /* Now that the state fields are initialized, it is safe to return it. */
    *iter_state = state;

    /*
     * Now insert items into the binary heap, in an unordered fashion.  (We
     * will run a heap assembly step at the end; this is more efficient.)
     */

    off = 0;

    /* add toplevel transaction if it contains changes */
    if (*txn).nentries > 0 {
        let cur_change: *mut ReorderBufferChange;

        if rbtxn_is_serialized(txn) {
            /* serialize remaining changes */
            ReorderBufferSerializeTXN(rb, txn);
            ReorderBufferRestoreChanges(
                rb,
                txn,
                &raw mut (*entries(state).offset(off as isize)).file,
                &raw mut (*entries(state).offset(off as isize)).segno,
            );
        }

        cur_change = dlist_head_element!(ReorderBufferChange, node, &raw mut (*txn).changes);

        (*entries(state).offset(off as isize)).lsn = (*cur_change).lsn;
        (*entries(state).offset(off as isize)).change = cur_change;
        (*entries(state).offset(off as isize)).txn = txn;

        /* Int32GetDatum(off++) */
        binaryheap_add_unordered((*state).heap, Int32GetDatum(off));
        off += 1;
    }

    /* add subtransactions if they contain changes */
    dlist_foreach!(cur_txn_i, &raw mut (*txn).subtxns, {
        let cur_txn: *mut ReorderBufferTXN;

        cur_txn = dlist_container!(ReorderBufferTXN, node, cur_txn_i.cur);

        if (*cur_txn).nentries > 0 {
            let cur_change: *mut ReorderBufferChange;

            if rbtxn_is_serialized(cur_txn) {
                /* serialize remaining changes */
                ReorderBufferSerializeTXN(rb, cur_txn);
                ReorderBufferRestoreChanges(
                    rb,
                    cur_txn,
                    &raw mut (*entries(state).offset(off as isize)).file,
                    &raw mut (*entries(state).offset(off as isize)).segno,
                );
            }
            cur_change =
                dlist_head_element!(ReorderBufferChange, node, &raw mut (*cur_txn).changes);

            (*entries(state).offset(off as isize)).lsn = (*cur_change).lsn;
            (*entries(state).offset(off as isize)).change = cur_change;
            (*entries(state).offset(off as isize)).txn = cur_txn;

            /* Int32GetDatum(off++) */
            binaryheap_add_unordered((*state).heap, Int32GetDatum(off));
            off += 1;
        }
    });

    /* assemble a valid binary heap */
    binaryheap_build((*state).heap);
}

/*
 * Return the next change when iterating over a transaction and its
 * subtransactions.
 *
 * Returns NULL when no further changes exist.
 */
unsafe fn ReorderBufferIterTXNNext(
    rb: *mut ReorderBuffer,
    state: *mut ReorderBufferIterTXNState,
) -> *mut ReorderBufferChange {
    pg_func!(ReorderBufferIterTXNNext);

    let mut change: *mut ReorderBufferChange;
    let entry: *mut ReorderBufferIterTXNEntry;
    let off: int32;

    /* nothing there anymore */
    if binaryheap_empty((*state).heap) {
        return null_mut();
    }

    off = DatumGetInt32(binaryheap_first((*state).heap));
    entry = entries(state).offset(off as isize);

    /* free memory we might have "leaked" in the previous *Next call */
    if !dlist_is_empty(&raw const (*state).old_change) {
        change = dlist_container!(
            ReorderBufferChange,
            node,
            dlist_pop_head_node(&raw mut (*state).old_change)
        );
        ReorderBufferFreeChange(rb, change, true);
        Assert!(dlist_is_empty(&raw const (*state).old_change));
    }

    change = (*entry).change;

    /*
     * update heap with information about which transaction has the next
     * relevant change in LSN order
     */

    /* there are in-memory changes */
    if dlist_has_next(
        &raw const (*(*entry).txn).changes,
        &raw const (*(*entry).change).node,
    ) {
        let next: *mut dlist_node =
            dlist_next_node(&raw mut (*(*entry).txn).changes, &raw mut (*change).node);
        let next_change: *mut ReorderBufferChange =
            dlist_container!(ReorderBufferChange, node, next);

        /* txn stays the same */
        (*entries(state).offset(off as isize)).lsn = (*next_change).lsn;
        (*entries(state).offset(off as isize)).change = next_change;

        binaryheap_replace_first((*state).heap, Int32GetDatum(off));
        return change;
    }

    /* try to load changes from disk */
    if (*(*entry).txn).nentries != (*(*entry).txn).nentries_mem {
        /*
         * Ugly: restoring changes will reuse *Change records, thus delete the
         * current one from the per-tx list and only free in the next call.
         */
        dlist_delete(&raw mut (*change).node);
        dlist_push_tail(&raw mut (*state).old_change, &raw mut (*change).node);

        /*
         * Update the total bytes processed by the txn for which we are
         * releasing the current set of changes and restoring the new set of
         * changes.
         */
        /* int64 += Size: computed in uint64 */
        (*rb).totalBytes =
            ((*rb).totalBytes as uint64).wrapping_add((*(*entry).txn).size as uint64) as int64;
        if ReorderBufferRestoreChanges(
            rb,
            (*entry).txn,
            &raw mut (*entry).file,
            &raw mut (*entries(state).offset(off as isize)).segno,
        ) != 0
        {
            /* successfully restored changes from disk */
            let next_change: *mut ReorderBufferChange =
                dlist_head_element!(ReorderBufferChange, node, &raw mut (*(*entry).txn).changes);

            elog!(
                DEBUG2,
                "restored %u/%u changes from disk",
                (*(*entry).txn).nentries_mem as uint32,
                (*(*entry).txn).nentries as uint32
            );

            Assert!((*(*entry).txn).nentries_mem != 0);
            /* txn stays the same */
            (*entries(state).offset(off as isize)).lsn = (*next_change).lsn;
            (*entries(state).offset(off as isize)).change = next_change;
            binaryheap_replace_first((*state).heap, Int32GetDatum(off));

            return change;
        }
    }

    /* ok, no changes there anymore, remove */
    binaryheap_remove_first((*state).heap);

    change
}

/*
 * Deallocate the iterator
 */
unsafe fn ReorderBufferIterTXNFinish(
    rb: *mut ReorderBuffer,
    state: *mut ReorderBufferIterTXNState,
) {
    let mut off: int32;

    /* off < nr_txns is computed in size_t */
    off = 0;
    while (off as Size) < (*state).nr_txns {
        if (*entries(state).offset(off as isize)).file.vfd != -1 {
            FileClose((*entries(state).offset(off as isize)).file.vfd);
        }
        off += 1;
    }

    /* free memory we might have "leaked" in the last *Next call */
    if !dlist_is_empty(&raw const (*state).old_change) {
        let change: *mut ReorderBufferChange;

        change = dlist_container!(
            ReorderBufferChange,
            node,
            dlist_pop_head_node(&raw mut (*state).old_change)
        );
        ReorderBufferFreeChange(rb, change, true);
        Assert!(dlist_is_empty(&raw const (*state).old_change));
    }

    binaryheap_free((*state).heap);
    pfree(state.cast());
}

/*
 * Cleanup the contents of a transaction, usually after the transaction
 * committed or aborted.
 */
unsafe fn ReorderBufferCleanupTXN(rb: *mut ReorderBuffer, txn: *mut ReorderBufferTXN) {
    /* uninitialized in the C; hash_search sets it */
    let mut found: bool = false;
    /* uninitialized in the C; dlist_foreach_modify sets its fields */
    let mut iter: dlist_mutable_iter = zeroed();
    let mut mem_freed: Size = 0;

    /* cleanup subtransactions & their changes */
    dlist_foreach_modify!(iter, &raw mut (*txn).subtxns, {
        let subtxn: *mut ReorderBufferTXN;

        subtxn = dlist_container!(ReorderBufferTXN, node, iter.cur);

        /*
         * Subtransactions are always associated to the toplevel TXN, even if
         * they originally were happening inside another subtxn, so we won't
         * ever recurse more than one level deep here.
         */
        Assert!(rbtxn_is_known_subxact(subtxn));
        Assert!((*subtxn).nsubtxns == 0);

        ReorderBufferCleanupTXN(rb, subtxn);
    });

    /* cleanup changes in the txn */
    dlist_foreach_modify!(iter, &raw mut (*txn).changes, {
        let change: *mut ReorderBufferChange;

        change = dlist_container!(ReorderBufferChange, node, iter.cur);

        /* Check we're not mixing changes from different transactions. */
        Assert!((*change).txn == txn);

        /*
         * Instead of updating the memory counter for individual changes, we
         * sum up the size of memory to free so we can update the memory
         * counter all together below. This saves costs of maintaining the
         * max-heap.
         */
        mem_freed = mem_freed.wrapping_add(ReorderBufferChangeSize(change));

        ReorderBufferFreeChange(rb, change, false);
    });

    /* Update the memory counter */
    ReorderBufferChangeMemoryUpdate(rb, null_mut(), txn, false, mem_freed);

    /*
     * Cleanup the tuplecids we stored for decoding catalog snapshot access.
     * They are always stored in the toplevel transaction.
     */
    dlist_foreach_modify!(iter, &raw mut (*txn).tuplecids, {
        let change: *mut ReorderBufferChange;

        change = dlist_container!(ReorderBufferChange, node, iter.cur);

        /* Check we're not mixing changes from different transactions. */
        Assert!((*change).txn == txn);
        Assert!((*change).action == REORDER_BUFFER_CHANGE_INTERNAL_TUPLECID);

        ReorderBufferFreeChange(rb, change, true);
    });

    /*
     * Cleanup the base snapshot, if set.
     */
    if !(*txn).base_snapshot.is_null() {
        SnapBuildSnapDecRefcount((*txn).base_snapshot);
        dlist_delete(&raw mut (*txn).base_snapshot_node);
    }

    /*
     * Cleanup the snapshot for the last streamed run.
     */
    if !(*txn).snapshot_now.is_null() {
        Assert!(rbtxn_is_streamed(txn));
        ReorderBufferFreeSnap(rb, (*txn).snapshot_now);
    }

    /*
     * Remove TXN from its containing lists.
     *
     * Note: if txn is known as subxact, we are deleting the TXN from its
     * parent's list of known subxacts; this leaves the parent's nsubxacts
     * count too high, but we don't care.  Otherwise, we are deleting the TXN
     * from the LSN-ordered list of toplevel TXNs. We remove the TXN from the
     * list of catalog modifying transactions as well.
     */
    dlist_delete(&raw mut (*txn).node);
    if rbtxn_has_catalog_changes(txn) {
        dclist_delete_from(
            &raw mut (*rb).catchange_txns,
            &raw mut (*txn).catchange_node,
        );
    }

    /* now remove reference from buffer */
    hash_search(
        (*rb).by_txn,
        (&raw const (*txn).xid).cast(),
        HASH_REMOVE,
        &raw mut found,
    );
    Assert!(found);

    /* remove entries spilled to disk */
    if rbtxn_is_serialized(txn) {
        ReorderBufferRestoreCleanup(rb, txn);
    }

    /* deallocate */
    ReorderBufferFreeTXN(rb, txn);
}

/*
 * Discard changes from a transaction (and subtransactions), either after
 * streaming, decoding them at PREPARE, or detecting the transaction abort.
 * Keep the remaining info - transactions, tuplecids, invalidations and
 * snapshots.
 *
 * We additionally remove tuplecids after decoding the transaction at prepare
 * time as we only need to perform invalidation at rollback or commit prepared.
 *
 * 'txn_prepared' indicates that we have decoded the transaction at prepare
 * time.
 */
unsafe fn ReorderBufferTruncateTXN(
    rb: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
    txn_prepared: bool,
) {
    /* uninitialized in the C; dlist_foreach_modify sets its fields */
    let mut iter: dlist_mutable_iter = zeroed();
    let mut mem_freed: Size = 0;

    /* cleanup subtransactions & their changes */
    dlist_foreach_modify!(iter, &raw mut (*txn).subtxns, {
        let subtxn: *mut ReorderBufferTXN;

        subtxn = dlist_container!(ReorderBufferTXN, node, iter.cur);

        /*
         * Subtransactions are always associated to the toplevel TXN, even if
         * they originally were happening inside another subtxn, so we won't
         * ever recurse more than one level deep here.
         */
        Assert!(rbtxn_is_known_subxact(subtxn));
        Assert!((*subtxn).nsubtxns == 0);

        ReorderBufferMaybeMarkTXNStreamed(rb, subtxn);
        ReorderBufferTruncateTXN(rb, subtxn, txn_prepared);
    });

    /* cleanup changes in the txn */
    dlist_foreach_modify!(iter, &raw mut (*txn).changes, {
        let change: *mut ReorderBufferChange;

        change = dlist_container!(ReorderBufferChange, node, iter.cur);

        /* Check we're not mixing changes from different transactions. */
        Assert!((*change).txn == txn);

        /* remove the change from its containing list */
        dlist_delete(&raw mut (*change).node);

        /*
         * Instead of updating the memory counter for individual changes, we
         * sum up the size of memory to free so we can update the memory
         * counter all together below. This saves costs of maintaining the
         * max-heap.
         */
        mem_freed = mem_freed.wrapping_add(ReorderBufferChangeSize(change));

        ReorderBufferFreeChange(rb, change, false);
    });

    /* Update the memory counter */
    ReorderBufferChangeMemoryUpdate(rb, null_mut(), txn, false, mem_freed);

    if txn_prepared {
        /*
         * If this is a prepared txn, cleanup the tuplecids we stored for
         * decoding catalog snapshot access. They are always stored in the
         * toplevel transaction.
         */
        dlist_foreach_modify!(iter, &raw mut (*txn).tuplecids, {
            let change: *mut ReorderBufferChange;

            change = dlist_container!(ReorderBufferChange, node, iter.cur);

            /* Check we're not mixing changes from different transactions. */
            Assert!((*change).txn == txn);
            Assert!((*change).action == REORDER_BUFFER_CHANGE_INTERNAL_TUPLECID);

            /* Remove the change from its containing list. */
            dlist_delete(&raw mut (*change).node);

            ReorderBufferFreeChange(rb, change, true);
        });
    }

    /*
     * Destroy the (relfilelocator, ctid) hashtable, so that we don't leak any
     * memory. We could also keep the hash table and update it with new ctid
     * values, but this seems simpler and good enough for now.
     */
    if !(*txn).tuplecid_hash.is_null() {
        hash_destroy((*txn).tuplecid_hash);
        (*txn).tuplecid_hash = null_mut();
    }

    /* If this txn is serialized then clean the disk space. */
    if rbtxn_is_serialized(txn) {
        ReorderBufferRestoreCleanup(rb, txn);
        (*txn).txn_flags &= (!RBTXN_IS_SERIALIZED) as uint32;

        /*
         * We set this flag to indicate if the transaction is ever serialized.
         * We need this to accurately update the stats as otherwise the same
         * transaction can be counted as serialized multiple times.
         */
        (*txn).txn_flags |= RBTXN_IS_SERIALIZED_CLEAR as uint32;
    }

    /* also reset the number of entries in the transaction */
    (*txn).nentries_mem = 0;
    (*txn).nentries = 0;
}

/*
 * Check the transaction status by CLOG lookup and discard all changes if
 * the transaction is aborted. The transaction status is cached in
 * txn->txn_flags so we can skip future changes and avoid CLOG lookups on the
 * next call.
 *
 * Return true if the transaction is aborted, otherwise return false.
 *
 * When the 'debug_logical_replication_streaming' is set to "immediate", we
 * don't check the transaction status, meaning the caller will always process
 * this transaction.
 */
unsafe fn ReorderBufferCheckAndTruncateAbortedTXN(
    rb: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
) -> bool {
    /* Quick return for regression tests */
    if unlikely(
        debug_logical_replication_streaming == DEBUG_LOGICAL_REP_STREAMING_IMMEDIATE as c_int,
    ) {
        return false;
    }

    /*
     * Quick return if the transaction status is already known.
     */

    if rbtxn_is_committed(txn) {
        return false;
    }
    if rbtxn_is_aborted(txn) {
        /* Already-aborted transactions should not have any changes */
        Assert!((*txn).size == 0);

        return true;
    }

    /* Otherwise, check the transaction status using CLOG lookup */

    if TransactionIdIsInProgress((*txn).xid) {
        return false;
    }

    if TransactionIdDidCommit((*txn).xid) {
        /*
         * Remember the transaction is committed so that we can skip CLOG
         * check next time, avoiding the pressure on CLOG lookup.
         */
        Assert!(!rbtxn_is_aborted(txn));
        (*txn).txn_flags |= RBTXN_IS_COMMITTED as uint32;
        return false;
    }

    /*
     * The transaction aborted. We discard both the changes collected so far
     * and the toast reconstruction data. The full cleanup will happen as part
     * of decoding ABORT record of this transaction.
     */
    ReorderBufferTruncateTXN(rb, txn, rbtxn_is_prepared(txn));
    ReorderBufferToastReset(rb, txn);

    /* All changes should be discarded */
    Assert!((*txn).size == 0);

    /*
     * Mark the transaction as aborted so we can ignore future changes of this
     * transaction.
     */
    Assert!(!rbtxn_is_committed(txn));
    (*txn).txn_flags |= RBTXN_IS_ABORTED as uint32;

    true
}

/*
 * Build a hash with a (relfilelocator, ctid) -> (cmin, cmax) mapping for use by
 * HeapTupleSatisfiesHistoricMVCC.
 */
unsafe fn ReorderBufferBuildTupleCidHash(rb: *mut ReorderBuffer, txn: *mut ReorderBufferTXN) {
    /* uninitialized in the C; dlist_foreach sets both fields */
    let mut iter: dlist_iter = zeroed();
    /* uninitialized in the C; hash_create reads only the fields set below */
    let mut hash_ctl: HASHCTL = zeroed();

    if !rbtxn_has_catalog_changes(txn) || dlist_is_empty(&raw const (*txn).tuplecids) {
        return;
    }

    hash_ctl.keysize = size_of::<ReorderBufferTupleCidKey>();
    hash_ctl.entrysize = size_of::<ReorderBufferTupleCidEnt>();
    hash_ctl.hcxt = (*rb).context;

    /*
     * create the hash with the exact number of to-be-stored tuplecids from
     * the start
     */
    /* uint64 to the int64 parameter */
    (*txn).tuplecid_hash = hash_create(
        c"ReorderBufferTupleCid".as_ptr(),
        (*txn).ntuplecids as int64,
        &raw const hash_ctl,
        HASH_ELEM | HASH_BLOBS | HASH_CONTEXT,
    );

    dlist_foreach!(iter, &raw mut (*txn).tuplecids, {
        /* uninitialized in the C; the memset below clears it */
        let mut key: ReorderBufferTupleCidKey = zeroed();
        let ent: *mut ReorderBufferTupleCidEnt;
        /* uninitialized in the C; hash_search sets it */
        let mut found: bool = false;
        let change: *mut ReorderBufferChange;

        change = dlist_container!(ReorderBufferChange, node, iter.cur);

        Assert!((*change).action == REORDER_BUFFER_CHANGE_INTERNAL_TUPLECID);

        /* be careful about padding */
        memset(
            (&raw mut key).cast(),
            0,
            size_of::<ReorderBufferTupleCidKey>(),
        );

        key.rlocator = (*change).data.tuplecid.locator;

        ItemPointerCopy(&raw const (*change).data.tuplecid.tid, &raw mut key.tid);

        ent = hash_search(
            (*txn).tuplecid_hash,
            (&raw const key).cast(),
            HASH_ENTER,
            &raw mut found,
        ) as *mut ReorderBufferTupleCidEnt;
        if !found {
            (*ent).cmin = (*change).data.tuplecid.cmin;
            (*ent).cmax = (*change).data.tuplecid.cmax;
            (*ent).combocid = (*change).data.tuplecid.combocid;
        } else {
            /*
             * Maybe we already saw this tuple before in this transaction, but
             * if so it must have the same cmin.
             */
            Assert!((*ent).cmin == (*change).data.tuplecid.cmin);

            /*
             * cmax may be initially invalid, but once set it can only grow,
             * and never become invalid again.
             */
            Assert!(
                ((*ent).cmax == InvalidCommandId)
                    || (((*change).data.tuplecid.cmax != InvalidCommandId)
                        && ((*change).data.tuplecid.cmax > (*ent).cmax))
            );
            (*ent).cmax = (*change).data.tuplecid.cmax;
        }
    });
}

/*
 * Copy a provided snapshot so we can modify it privately. This is needed so
 * that catalog modifying transactions can look into intermediate catalog
 * states.
 */
unsafe fn ReorderBufferCopySnap(
    rb: *mut ReorderBuffer,
    orig_snap: Snapshot,
    txn: *mut ReorderBufferTXN,
    cid: CommandId,
) -> Snapshot {
    let snap: Snapshot;
    /* uninitialized in the C; dlist_foreach sets both fields */
    let mut iter: dlist_iter = zeroed();
    let mut i: c_int = 0;
    let size: Size;

    /* xcnt (uint32) and nsubtxns + 1 (computed in uint32) become size_t */
    size = size_of::<SnapshotData>()
        .wrapping_add(size_of::<TransactionId>().wrapping_mul((*orig_snap).xcnt as Size))
        .wrapping_add(
            size_of::<TransactionId>().wrapping_mul((*txn).nsubtxns.wrapping_add(1) as Size),
        );

    snap = MemoryContextAllocZero((*rb).context, size) as Snapshot;
    memcpy(snap.cast(), orig_snap.cast(), size_of::<SnapshotData>());

    (*snap).copied = true;
    (*snap).active_count = 1; /* mark as active so nobody frees it */
    (*snap).regd_count = 0;
    (*snap).xip = snap.add(1) as *mut TransactionId;

    memcpy(
        (*snap).xip.cast(),
        (*orig_snap).xip.cast(),
        size_of::<TransactionId>().wrapping_mul((*snap).xcnt as Size),
    );

    /*
     * snap->subxip contains all txids that belong to our transaction which we
     * need to check via cmin/cmax. That's why we store the toplevel
     * transaction in there as well.
     */
    (*snap).subxip = (*snap).xip.add((*snap).xcnt as usize);
    /* snap->subxip[i++] = txn->xid; */
    *(*snap).subxip.offset(i as isize) = (*txn).xid;
    i += 1;

    /*
     * txn->nsubtxns isn't decreased when subtransactions abort, so count
     * manually. Since it's an upper boundary it is safe to use it for the
     * allocation above.
     */
    (*snap).subxcnt = 1;

    dlist_foreach!(iter, &raw mut (*txn).subtxns, {
        let sub_txn: *mut ReorderBufferTXN;

        sub_txn = dlist_container!(ReorderBufferTXN, node, iter.cur);
        /* snap->subxip[i++] = sub_txn->xid; */
        *(*snap).subxip.offset(i as isize) = (*sub_txn).xid;
        i += 1;
        (*snap).subxcnt = (*snap).subxcnt.wrapping_add(1);
    });

    /* sort so we can bsearch() later */
    /* subxcnt (int32) becomes size_t */
    qsort(
        (*snap).subxip,
        (*snap).subxcnt as usize,
        size_of::<TransactionId>(),
        xidComparator,
    );

    /* store the specified current CommandId */
    (*snap).curcid = cid;

    snap
}

/*
 * Free a previously ReorderBufferCopySnap'ed snapshot
 */
#[allow(unused_variables)] /* rb is unused, as in the C */
unsafe fn ReorderBufferFreeSnap(rb: *mut ReorderBuffer, snap: Snapshot) {
    if (*snap).copied {
        pfree(snap.cast());
    } else {
        SnapBuildSnapDecRefcount(snap);
    }
}

/*
 * If the transaction was (partially) streamed, we need to prepare or commit
 * it in a 'streamed' way.  That is, we first stream the remaining part of the
 * transaction, and then invoke stream_prepare or stream_commit message as per
 * the case.
 */
unsafe fn ReorderBufferStreamCommit(rb: *mut ReorderBuffer, txn: *mut ReorderBufferTXN) {
    /* we should only call this for previously streamed transactions */
    Assert!(rbtxn_is_streamed(txn));

    ReorderBufferStreamTXN(rb, txn);

    if rbtxn_is_prepared(txn) {
        /*
         * Note, we send stream prepare even if a concurrent abort is
         * detected. See DecodePrepare for more information.
         */
        Assert!(!rbtxn_sent_prepare(txn));
        (*rb).stream_prepare.unwrap_unchecked()(rb, txn, (*txn).final_lsn);
        (*txn).txn_flags |= RBTXN_SENT_PREPARE as uint32;

        /*
         * This is a PREPARED transaction, part of a two-phase commit. The
         * full cleanup will happen as part of the COMMIT PREPAREDs, so now
         * just truncate txn by removing changes and tuplecids.
         */
        ReorderBufferTruncateTXN(rb, txn, true);
        /* Reset the CheckXidAlive */
        CheckXidAlive = InvalidTransactionId;
    } else {
        (*rb).stream_commit.unwrap_unchecked()(rb, txn, (*txn).final_lsn);
        ReorderBufferCleanupTXN(rb, txn);
    }
}

/*
 * Set xid to detect concurrent aborts.
 *
 * While streaming an in-progress transaction or decoding a prepared
 * transaction there is a possibility that the (sub)transaction might get
 * aborted concurrently.  In such case if the (sub)transaction has catalog
 * update then we might decode the tuple using wrong catalog version.  For
 * example, suppose there is one catalog tuple with (xmin: 500, xmax: 0).  Now,
 * the transaction 501 updates the catalog tuple and after that we will have
 * two tuples (xmin: 500, xmax: 501) and (xmin: 501, xmax: 0).  Now, if 501 is
 * aborted and some other transaction say 502 updates the same catalog tuple
 * then the first tuple will be changed to (xmin: 500, xmax: 502).  So, the
 * problem is that when we try to decode the tuple inserted/updated in 501
 * after the catalog update, we will see the catalog tuple with (xmin: 500,
 * xmax: 502) as visible because it will consider that the tuple is deleted by
 * xid 502 which is not visible to our snapshot.  And when we will try to
 * decode with that catalog tuple, it can lead to a wrong result or a crash.
 * So, it is necessary to detect concurrent aborts to allow streaming of
 * in-progress transactions or decoding of prepared transactions.
 *
 * For detecting the concurrent abort we set CheckXidAlive to the current
 * (sub)transaction's xid for which this change belongs to.  And, during
 * catalog scan we can check the status of the xid and if it is aborted we will
 * report a specific error so that we can stop streaming current transaction
 * and discard the already streamed changes on such an error.  We might have
 * already streamed some of the changes for the aborted (sub)transaction, but
 * that is fine because when we decode the abort we will stream abort message
 * to truncate the changes in the subscriber. Similarly, for prepared
 * transactions, we stop decoding if concurrent abort is detected and then
 * rollback the changes when rollback prepared is encountered. See
 * DecodePrepare.
 */
#[inline]
unsafe fn SetupCheckXidLive(xid: TransactionId) {
    /*
     * If the input transaction id is already set as a CheckXidAlive then
     * nothing to do.
     */
    if TransactionIdEquals(CheckXidAlive, xid) {
        return;
    }

    /*
     * setup CheckXidAlive if it's not committed yet.  We don't check if the
     * xid is aborted.  That will happen during catalog access.
     */
    if !TransactionIdDidCommit(xid) {
        CheckXidAlive = xid;
    } else {
        CheckXidAlive = InvalidTransactionId;
    }
}

/*
 * Helper function for ReorderBufferProcessTXN for applying change.
 */
#[inline]
unsafe fn ReorderBufferApplyChange(
    rb: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
    relation: Relation,
    change: *mut ReorderBufferChange,
    streaming: bool,
) {
    if streaming {
        (*rb).stream_change.unwrap_unchecked()(rb, txn, relation, change);
    } else {
        (*rb).apply_change.unwrap_unchecked()(rb, txn, relation, change);
    }
}

/*
 * Helper function for ReorderBufferProcessTXN for applying the truncate.
 */
#[inline]
unsafe fn ReorderBufferApplyTruncate(
    rb: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
    nrelations: c_int,
    relations: *mut Relation,
    change: *mut ReorderBufferChange,
    streaming: bool,
) {
    if streaming {
        (*rb).stream_truncate.unwrap_unchecked()(rb, txn, nrelations, relations, change);
    } else {
        (*rb).apply_truncate.unwrap_unchecked()(rb, txn, nrelations, relations, change);
    }
}

/*
 * Helper function for ReorderBufferProcessTXN for applying the message.
 */
#[inline]
unsafe fn ReorderBufferApplyMessage(
    rb: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
    change: *mut ReorderBufferChange,
    streaming: bool,
) {
    if streaming {
        (*rb).stream_message.unwrap_unchecked()(
            rb,
            txn,
            (*change).lsn,
            true,
            (*change).data.msg.prefix,
            (*change).data.msg.message_size,
            (*change).data.msg.message,
        );
    } else {
        (*rb).message.unwrap_unchecked()(
            rb,
            txn,
            (*change).lsn,
            true,
            (*change).data.msg.prefix,
            (*change).data.msg.message_size,
            (*change).data.msg.message,
        );
    }
}

/*
 * Function to store the command id and snapshot at the end of the current
 * stream so that we can reuse the same while sending the next stream.
 */
#[inline]
unsafe fn ReorderBufferSaveTXNSnapshot(
    rb: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
    snapshot_now: Snapshot,
    command_id: CommandId,
) {
    (*txn).command_id = command_id;

    /* Avoid copying if it's already copied. */
    if (*snapshot_now).copied {
        (*txn).snapshot_now = snapshot_now;
    } else {
        (*txn).snapshot_now = ReorderBufferCopySnap(rb, snapshot_now, txn, command_id);
    }
}

/*
 * Mark the given transaction as streamed, if appropriate.
 *
 * A top-level transaction is always marked.  A subtransaction is marked
 * only when it has changes and its top-level transaction is already
 * marked as streamed.
 */
unsafe fn ReorderBufferMaybeMarkTXNStreamed(rb: *mut ReorderBuffer, txn: *mut ReorderBufferTXN) {
    /*
     * The top-level transaction is marked as streamed always, even if it does
     * not contain any changes (that is, when all the changes are in
     * subtransactions).  The downstream always knows about it, since we send
     * its XID in every message.
     */
    if rbtxn_is_toptxn(txn) {
        /* We only reach here when streaming is supported. */
        Assert!(ReorderBufferCanStream(rb));
        (*txn).txn_flags |= RBTXN_IS_STREAMED as uint32;
        return;
    }

    /*
     * A subtransaction is marked only when it has changes, and only when its
     * top-level transaction has already been marked as streamed.  We never
     * stream XIDs of empty subxacts, and we must not send an abort for an XID
     * the downstream has never heard of.
     */
    if (*txn).nentries_mem != 0 && rbtxn_is_streamed(rbtxn_get_toptxn(txn)) {
        (*txn).txn_flags |= RBTXN_IS_STREAMED as uint32;
    }
}

/*
 * Helper function for ReorderBufferProcessTXN to handle the concurrent
 * abort of the streaming transaction.  This resets the TXN such that it
 * can be used to stream the remaining data of transaction being processed.
 * This can happen when the subtransaction is aborted and we still want to
 * continue processing the main or other subtransactions data.
 */
unsafe fn ReorderBufferResetTXN(
    rb: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
    snapshot_now: Snapshot,
    command_id: CommandId,
    last_lsn: XLogRecPtr,
) {
    /* Discard the changes that we just streamed */
    ReorderBufferTruncateTXN(rb, txn, rbtxn_is_prepared(txn));

    /* Free all resources allocated for toast reconstruction */
    ReorderBufferToastReset(rb, txn);

    /*
     * For the streaming case, stop the stream and remember the command ID and
     * snapshot for the streaming run.
     */
    if rbtxn_is_streamed(txn) {
        (*rb).stream_stop.unwrap_unchecked()(rb, txn, last_lsn);
        ReorderBufferSaveTXNSnapshot(rb, txn, snapshot_now, command_id);
    }

    /* All changes must be deallocated */
    Assert!((*txn).size == 0);
}

/*
 * Helper function for ReorderBufferReplay and ReorderBufferStreamTXN.
 *
 * Send data of a transaction (and its subtransactions) to the
 * output plugin. We iterate over the top and subtransactions (using a k-way
 * merge) and replay the changes in lsn order.
 *
 * If streaming is true then data will be sent using stream API.
 *
 * Note: "volatile" markers on some parameters are to avoid trouble with
 * PG_TRY inside the function.
 */
/*
 * The PG_TRY body writes snapshot_now, command_id (both parameters, volatile
 * in the C), iterstate, prev_lsn, specinsert, stream_started and curtxn
 * (volatile locals in the C); the PG_CATCH block reads all seven.  Each is a
 * plain mutable local with an initializer, captured by the (non-move)
 * closure, and no &mut to any of them reaches a Rust function inside the
 * body: iterstate reaches ReorderBufferIterTXNInit as &raw mut (RULES,
 * section 7).  The body's switch is a match; its one goto (change_done) is a
 * labelled block ended by break 'change_done; the C's break statements end
 * the match arms, and the one continue (in the TRUNCATE case) is in a loop
 * of its own inside the body.
 */
/* the C's specinsert = NULL and errdata = NULL in PG_CATCH are never read */
#[allow(unused_assignments)]
unsafe fn ReorderBufferProcessTXN(
    rb: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
    commit_lsn: XLogRecPtr,
    mut snapshot_now: Snapshot,
    mut command_id: CommandId,
    streaming: bool,
) {
    pg_func!(ReorderBufferProcessTXN);

    let using_subtxn: bool;
    let ccxt: MemoryContext = CurrentMemoryContext;
    let cowner: ResourceOwner = CurrentResourceOwner;
    let mut iterstate: *mut ReorderBufferIterTXNState = null_mut();
    let mut prev_lsn: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
    let mut specinsert: *mut ReorderBufferChange = null_mut();
    let mut stream_started: bool = false;
    let mut curtxn: *mut ReorderBufferTXN = null_mut();

    /* build data to be able to lookup the CommandIds of catalog tuples */
    ReorderBufferBuildTupleCidHash(rb, txn);

    /* setup the initial snapshot */
    SetupHistoricSnapshot(snapshot_now, (*txn).tuplecid_hash);

    /*
     * Decoding needs access to syscaches et al., which in turn use
     * heavyweight locks and such. Thus we need to have enough state around to
     * keep track of those.  The easiest way is to simply use a transaction
     * internally.  That also allows us to easily enforce that nothing writes
     * to the database by checking for xid assignments.
     *
     * When we're called via the SQL SRF there's already a transaction
     * started, so start an explicit subtransaction there.
     */
    using_subtxn = IsTransactionOrTransactionBlock();

    let mut pg_try = PG_TRY(|| {
        let mut change: *mut ReorderBufferChange;
        let mut changes_count: c_int = 0; /* used to accumulate the number of
         * changes */

        if using_subtxn {
            BeginInternalSubTransaction(if streaming {
                c"stream".as_ptr()
            } else {
                c"replay".as_ptr()
            });
        } else {
            StartTransactionCommand();
        }

        /*
         * We only need to send begin/begin-prepare for non-streamed
         * transactions.
         */
        if !streaming {
            if rbtxn_is_prepared(txn) {
                (*rb).begin_prepare.unwrap_unchecked()(rb, txn);
            } else {
                (*rb).begin.unwrap_unchecked()(rb, txn);
            }
        }

        ReorderBufferIterTXNInit(rb, txn, &raw mut iterstate);
        loop {
            change = ReorderBufferIterTXNNext(rb, iterstate);
            if change.is_null() {
                break;
            }

            let mut relation: Relation = null_mut();
            let reloid: Oid;

            CHECK_FOR_INTERRUPTS();

            /*
             * We can't call start stream callback before processing first
             * change.
             */
            if !XLogRecPtrIsValid(prev_lsn) {
                if streaming {
                    (*txn).origin_id = (*change).origin_id;
                    (*rb).stream_start.unwrap_unchecked()(rb, txn, (*change).lsn);
                    stream_started = true;
                }
            }

            /*
             * Enforce correct ordering of changes, merged from multiple
             * subtransactions. The changes may have the same LSN due to
             * MULTI_INSERT xlog records.
             */
            Assert!(!XLogRecPtrIsValid(prev_lsn) || prev_lsn <= (*change).lsn);

            prev_lsn = (*change).lsn;

            /*
             * Set the current xid to detect concurrent aborts. This is
             * required for the cases when we decode the changes before the
             * COMMIT record is processed.
             */
            if streaming || rbtxn_is_prepared((*change).txn) {
                curtxn = (*change).txn;
                SetupCheckXidLive((*curtxn).xid);
            }

            /*
             * The C's SPEC_CONFIRM case falls through into the INSERT, UPDATE
             * and DELETE cases: one arm with an or-pattern, the SPEC_CONFIRM
             * code under a test of the action the switch matched.
             */
            match (*change).action {
                action @ (REORDER_BUFFER_CHANGE_INTERNAL_SPEC_CONFIRM
                | REORDER_BUFFER_CHANGE_INSERT
                | REORDER_BUFFER_CHANGE_UPDATE
                | REORDER_BUFFER_CHANGE_DELETE) => {
                    if action == REORDER_BUFFER_CHANGE_INTERNAL_SPEC_CONFIRM {
                        /*
                         * Confirmation for speculative insertion arrived. Simply
                         * use as a normal record. It'll be cleaned up at the end
                         * of INSERT processing.
                         */
                        if specinsert.is_null() {
                            elog!(ERROR, "invalid ordering of speculative insertion changes");
                        }
                        Assert!((*specinsert).data.tp.oldtuple.is_null());
                        change = specinsert;
                        (*change).action = REORDER_BUFFER_CHANGE_INSERT;

                        /* intentionally fall through */
                    }

                    /* goto change_done is break 'change_done */
                    'change_done: {
                        Assert!(!snapshot_now.is_null());

                        reloid = RelidByRelfilenumber(
                            (*change).data.tp.rlocator.spcOid,
                            (*change).data.tp.rlocator.relNumber,
                        );

                        /*
                         * Mapped catalog tuple without data, emitted while
                         * catalog table was in the process of being rewritten. We
                         * can fail to look up the relfilenumber, because the
                         * relmapper has no "historic" view, in contrast to the
                         * normal catalog during decoding. Thus repeated rewrites
                         * can cause a lookup failure. That's OK because we do not
                         * decode catalog changes anyway. Normally such tuples
                         * would be skipped over below, but we can't identify
                         * whether the table should be logically logged without
                         * mapping the relfilenumber to the oid.
                         */
                        if reloid == InvalidOid
                            && (*change).data.tp.newtuple.is_null()
                            && (*change).data.tp.oldtuple.is_null()
                        {
                            break 'change_done;
                        } else if reloid == InvalidOid {
                            elog!(
                                ERROR,
                                "could not map filenumber \"%s\" to relation OID",
                                relpathperm((*change).data.tp.rlocator, MAIN_FORKNUM)
                                    .str_
                                    .as_ptr()
                            );
                        }

                        relation = RelationIdGetRelation(reloid);

                        if !RelationIsValid(relation) {
                            elog!(
                                ERROR,
                                "could not open relation with OID %u (for filenumber \"%s\")",
                                reloid,
                                relpathperm((*change).data.tp.rlocator, MAIN_FORKNUM)
                                    .str_
                                    .as_ptr()
                            );
                        }

                        if !RelationIsLogicallyLogged(relation) {
                            break 'change_done;
                        }

                        /*
                         * Ignore temporary heaps created during DDL unless the
                         * plugin has asked for them.
                         */
                        if (*(*relation).rd_rel).relrewrite != InvalidOid && !(*rb).output_rewrites
                        {
                            break 'change_done;
                        }

                        /*
                         * For now ignore sequence changes entirely. Most of the
                         * time they don't log changes using records we
                         * understand, so it doesn't make sense to handle the few
                         * cases we do.
                         */
                        if (*(*relation).rd_rel).relkind == RELKIND_SEQUENCE as c_char {
                            break 'change_done;
                        }

                        /* user-triggered change */
                        if !IsToastRelation(relation) {
                            ReorderBufferToastReplace(rb, txn, relation, change);
                            ReorderBufferApplyChange(rb, txn, relation, change, streaming);

                            /*
                             * Only clear reassembled toast chunks if we're sure
                             * they're not required anymore. The creator of the
                             * tuple tells us.
                             */
                            if (*change).data.tp.clear_toast_afterwards {
                                ReorderBufferToastReset(rb, txn);
                            }
                        }
                        /* we're not interested in toast deletions */
                        else if (*change).action == REORDER_BUFFER_CHANGE_INSERT {
                            /*
                             * Need to reassemble the full toasted Datum in
                             * memory, to ensure the chunks don't get reused till
                             * we're done remove it from the list of this
                             * transaction's changes. Otherwise it will get
                             * freed/reused while restoring spooled data from
                             * disk.
                             */
                            Assert!(!(*change).data.tp.newtuple.is_null());

                            dlist_delete(&raw mut (*change).node);
                            ReorderBufferToastAppendChunk(rb, txn, relation, change);
                        }
                    }

                    /* change_done: */

                    /*
                     * If speculative insertion was confirmed, the record
                     * isn't needed anymore.
                     */
                    if !specinsert.is_null() {
                        ReorderBufferFreeChange(rb, specinsert, true);
                        specinsert = null_mut();
                    }

                    if RelationIsValid(relation) {
                        RelationClose(relation);
                        relation = null_mut();
                    }
                }

                REORDER_BUFFER_CHANGE_INTERNAL_SPEC_INSERT => {
                    /*
                     * Speculative insertions are dealt with by delaying the
                     * processing of the insert until the confirmation record
                     * arrives. For that we simply unlink the record from the
                     * chain, so it does not get freed/reused while restoring
                     * spooled data from disk.
                     *
                     * This is safe in the face of concurrent catalog changes
                     * because the relevant relation can't be changed between
                     * speculative insertion and confirmation due to
                     * CheckTableNotInUse() and locking.
                     */

                    /* Previous speculative insertion must be aborted */
                    Assert!(specinsert.is_null());

                    /* and memorize the pending insertion */
                    dlist_delete(&raw mut (*change).node);
                    specinsert = change;
                }

                REORDER_BUFFER_CHANGE_INTERNAL_SPEC_ABORT => {
                    /*
                     * Abort for speculative insertion arrived. So cleanup the
                     * specinsert tuple and toast hash.
                     *
                     * Note that we get the spec abort change for each toast
                     * entry but we need to perform the cleanup only the first
                     * time we get it for the main table.
                     */
                    if !specinsert.is_null() {
                        /*
                         * We must clean the toast hash before processing a
                         * completely new tuple to avoid confusion about the
                         * previous tuple's toast chunks.
                         */
                        Assert!((*change).data.tp.clear_toast_afterwards);
                        ReorderBufferToastReset(rb, txn);

                        /* We don't need this record anymore. */
                        ReorderBufferFreeChange(rb, specinsert, true);
                        specinsert = null_mut();
                    }
                }

                REORDER_BUFFER_CHANGE_TRUNCATE => {
                    let mut i: c_int;
                    let nrelids: c_int = (*change).data.truncate.nrelids as c_int;
                    let mut nrelations: c_int = 0;
                    let relations: *mut Relation;

                    relations = palloc0_array::<Relation>(nrelids as Size);
                    i = 0;
                    while i < nrelids {
                        let relid: Oid = *(*change).data.truncate.relids.offset(i as isize);
                        let rel: Relation;

                        rel = RelationIdGetRelation(relid);

                        if !RelationIsValid(rel) {
                            elog!(ERROR, "could not open relation with OID %u", relid);
                        }

                        if !RelationIsLogicallyLogged(rel) {
                            RelationClose(rel);
                            i += 1;
                            continue;
                        }

                        /* relations[nrelations++] = rel; */
                        *relations.offset(nrelations as isize) = rel;
                        nrelations += 1;
                        i += 1;
                    }

                    /* Apply the truncate. */
                    ReorderBufferApplyTruncate(rb, txn, nrelations, relations, change, streaming);

                    i = 0;
                    while i < nrelations {
                        RelationClose(*relations.offset(i as isize));
                        i += 1;
                    }
                }

                REORDER_BUFFER_CHANGE_MESSAGE => {
                    ReorderBufferApplyMessage(rb, txn, change, streaming);
                }

                REORDER_BUFFER_CHANGE_INVALIDATION => {
                    /* Execute the invalidation messages locally */
                    ReorderBufferExecuteInvalidations(
                        (*change).data.inval.ninvalidations,
                        (*change).data.inval.invalidations,
                    );
                }

                REORDER_BUFFER_CHANGE_INTERNAL_SNAPSHOT => {
                    /* get rid of the old */
                    TeardownHistoricSnapshot(false);

                    if (*snapshot_now).copied {
                        ReorderBufferFreeSnap(rb, snapshot_now);
                        snapshot_now =
                            ReorderBufferCopySnap(rb, (*change).data.snapshot, txn, command_id);
                    }
                    /*
                     * Restored from disk, need to be careful not to double
                     * free. We could introduce refcounting for that, but for
                     * now this seems infrequent enough not to care.
                     */
                    else if (*(*change).data.snapshot).copied {
                        snapshot_now =
                            ReorderBufferCopySnap(rb, (*change).data.snapshot, txn, command_id);
                    } else {
                        snapshot_now = (*change).data.snapshot;
                    }

                    /* and continue with the new one */
                    SetupHistoricSnapshot(snapshot_now, (*txn).tuplecid_hash);
                }

                REORDER_BUFFER_CHANGE_INTERNAL_COMMAND_ID => {
                    Assert!((*change).data.command_id != InvalidCommandId);

                    if command_id < (*change).data.command_id {
                        command_id = (*change).data.command_id;

                        if !(*snapshot_now).copied {
                            /* we don't use the global one anymore */
                            snapshot_now = ReorderBufferCopySnap(rb, snapshot_now, txn, command_id);
                        }

                        (*snapshot_now).curcid = command_id;

                        TeardownHistoricSnapshot(false);
                        SetupHistoricSnapshot(snapshot_now, (*txn).tuplecid_hash);
                    }
                }

                REORDER_BUFFER_CHANGE_INTERNAL_TUPLECID => {
                    elog!(ERROR, "tuplecid value in changequeue");
                }

                /* the C's switch has no default: any other value does nothing */
                _ => {}
            }

            /*
             * It is possible that the data is not sent to downstream for a
             * long time either because the output plugin filtered it or there
             * is a DDL that generates a lot of data that is not processed by
             * the plugin. So, in such cases, the downstream can timeout. To
             * avoid that we try to send a keepalive message if required.
             * Trying to send a keepalive message after every change has some
             * overhead, but testing showed there is no noticeable overhead if
             * we do it after every ~100 changes.
             */
            /* #define CHANGES_THRESHOLD 100 */
            const CHANGES_THRESHOLD: c_int = 100;

            /* ++changes_count >= CHANGES_THRESHOLD */
            changes_count += 1;
            if changes_count >= CHANGES_THRESHOLD {
                (*rb).update_progress_txn.unwrap_unchecked()(rb, txn, prev_lsn);
                changes_count = 0;
            }
        }

        /* speculative insertion record must be freed by now */
        Assert!(specinsert.is_null());

        /* clean up the iterator */
        ReorderBufferIterTXNFinish(rb, iterstate);
        iterstate = null_mut();

        /*
         * Update total transaction count and total bytes processed by the
         * transaction and its subtransactions. Ensure to not count the
         * streamed transaction multiple times.
         *
         * Note that the statistics computation has to be done after
         * ReorderBufferIterTXNFinish as it releases the serialized change
         * which we have already accounted in ReorderBufferIterTXNNext.
         */
        if !rbtxn_is_streamed(txn) {
            (*rb).totalTxns = (*rb).totalTxns.wrapping_add(1);
        }

        /* int64 += Size: computed in uint64 */
        (*rb).totalBytes =
            ((*rb).totalBytes as uint64).wrapping_add((*txn).total_size as uint64) as int64;

        /*
         * Done with current changes, send the last message for this set of
         * changes depending upon streaming mode.
         */
        if streaming {
            if stream_started {
                (*rb).stream_stop.unwrap_unchecked()(rb, txn, prev_lsn);
                stream_started = false;
            }
        } else {
            /*
             * Call either PREPARE (for two-phase transactions) or COMMIT (for
             * regular ones).
             */
            if rbtxn_is_prepared(txn) {
                Assert!(!rbtxn_sent_prepare(txn));
                (*rb).prepare.unwrap_unchecked()(rb, txn, commit_lsn);
                (*txn).txn_flags |= RBTXN_SENT_PREPARE as uint32;
            } else {
                (*rb).commit.unwrap_unchecked()(rb, txn, commit_lsn);
            }
        }

        /* this is just a sanity check against bad output plugin behaviour */
        if GetCurrentTransactionIdIfAny() != InvalidTransactionId {
            elog!(
                ERROR,
                "output plugin used XID %u",
                GetCurrentTransactionId()
            );
        }

        /*
         * Remember the command ID and snapshot for the next set of changes in
         * streaming mode.
         */
        if streaming {
            ReorderBufferSaveTXNSnapshot(rb, txn, snapshot_now, command_id);
        } else if (*snapshot_now).copied {
            ReorderBufferFreeSnap(rb, snapshot_now);
        }

        /* cleanup */
        TeardownHistoricSnapshot(false);

        /*
         * Aborting the current (sub-)transaction as a whole has the right
         * semantics. We want all locks acquired in here to be released, not
         * reassigned to the parent and we do not want any database access
         * have persistent effects.
         */
        AbortCurrentTransaction();

        /* make sure there's no cache pollution */
        if rbtxn_distr_inval_overflowed(txn) {
            Assert!((*txn).ninvalidations_distributed == 0);
            InvalidateSystemCaches();
        } else {
            ReorderBufferExecuteInvalidations((*txn).ninvalidations, (*txn).invalidations);
            ReorderBufferExecuteInvalidations(
                (*txn).ninvalidations_distributed,
                (*txn).invalidations_distributed,
            );
        }

        if using_subtxn {
            RollbackAndReleaseCurrentSubTransaction();
            MemoryContextSwitchTo(ccxt);
            CurrentResourceOwner = cowner;
        }

        /*
         * We are here due to one of the four reasons: 1. Decoding an
         * in-progress txn. 2. Decoding a prepared txn. 3. Decoding of a
         * prepared txn that was (partially) streamed. 4. Decoding a committed
         * txn.
         *
         * For 1, we allow truncation of txn data by removing the changes
         * already streamed but still keeping other things like invalidations,
         * snapshot, and tuplecids. For 2 and 3, we indicate
         * ReorderBufferTruncateTXN to do more elaborate truncation of txn
         * data as the entire transaction has been decoded except for commit.
         * For 4, as the entire txn has been decoded, we can fully clean up
         * the TXN reorder buffer.
         */
        if streaming || rbtxn_is_prepared(txn) {
            if streaming {
                ReorderBufferMaybeMarkTXNStreamed(rb, txn);
            }

            ReorderBufferTruncateTXN(rb, txn, rbtxn_is_prepared(txn));
            /* Reset the CheckXidAlive */
            CheckXidAlive = InvalidTransactionId;
        } else {
            ReorderBufferCleanupTXN(rb, txn);
        }
    });
    if PG_CATCH(&mut pg_try) {
        let ecxt: MemoryContext = MemoryContextSwitchTo(ccxt);
        let mut errdata: *mut ErrorData = CopyErrorData();

        /* TODO: Encapsulate cleanup from the PG_TRY and PG_CATCH blocks */
        if !iterstate.is_null() {
            ReorderBufferIterTXNFinish(rb, iterstate);
        }

        TeardownHistoricSnapshot(true);

        /*
         * Force cache invalidation to happen outside of a valid transaction
         * to prevent catalog access as we just caught an error.
         */
        AbortCurrentTransaction();

        /* make sure there's no cache pollution */
        if rbtxn_distr_inval_overflowed(txn) {
            Assert!((*txn).ninvalidations_distributed == 0);
            InvalidateSystemCaches();
        } else {
            ReorderBufferExecuteInvalidations((*txn).ninvalidations, (*txn).invalidations);
            ReorderBufferExecuteInvalidations(
                (*txn).ninvalidations_distributed,
                (*txn).invalidations_distributed,
            );
        }

        if using_subtxn {
            RollbackAndReleaseCurrentSubTransaction();
            MemoryContextSwitchTo(ccxt);
            CurrentResourceOwner = cowner;
        }

        /* Free the specinsert change before freeing the ReorderBufferTXN */
        if !specinsert.is_null() {
            ReorderBufferFreeChange(rb, specinsert, true);
            specinsert = null_mut();
        }

        /*
         * The error code ERRCODE_TRANSACTION_ROLLBACK indicates a concurrent
         * abort of the (sub)transaction we are streaming or preparing. We
         * need to do the cleanup and return gracefully on this error, see
         * SetupCheckXidLive.
         *
         * This error code can be thrown by one of the callbacks we call
         * during decoding so we need to ensure that we return gracefully only
         * when we are sending the data in streaming mode and the streaming is
         * not finished yet or when we are sending the data out on a PREPARE
         * during a two-phase commit.
         */
        if (*errdata).sqlerrcode == ERRCODE_TRANSACTION_ROLLBACK
            && (stream_started || rbtxn_is_prepared(txn))
        {
            /* curtxn must be set for streaming or prepared transactions */
            Assert!(!curtxn.is_null());

            /* Cleanup the temporary error state. */
            FlushErrorState();
            FreeErrorData(errdata);
            errdata = null_mut();

            /* Remember the transaction is aborted. */
            Assert!(!rbtxn_is_committed(curtxn));
            (*curtxn).txn_flags |= RBTXN_IS_ABORTED as uint32;

            /* Mark the transaction is streamed if appropriate */
            if stream_started {
                ReorderBufferMaybeMarkTXNStreamed(rb, txn);
            }

            /* Reset the TXN so that it is allowed to stream remaining data. */
            ReorderBufferResetTXN(rb, txn, snapshot_now, command_id, prev_lsn);
        } else {
            ReorderBufferCleanupTXN(rb, txn);
            MemoryContextSwitchTo(ecxt);
            PG_RE_THROW();
        }
    }
    PG_END_TRY(pg_try);
}

/*
 * Perform the replay of a transaction and its non-aborted subtransactions.
 *
 * Subtransactions previously have to be processed by
 * ReorderBufferCommitChild(), even if previously assigned to the toplevel
 * transaction with ReorderBufferAssignChild.
 *
 * This interface is called once a prepare or toplevel commit is read for both
 * streamed as well as non-streamed transactions.
 */
#[allow(clippy::too_many_arguments)]
#[allow(unused_variables)] /* xid is unused, as in the C */
unsafe fn ReorderBufferReplay(
    txn: *mut ReorderBufferTXN,
    rb: *mut ReorderBuffer,
    xid: TransactionId,
    commit_lsn: XLogRecPtr,
    end_lsn: XLogRecPtr,
    commit_time: TimestampTz,
    origin_id: ReplOriginId,
    origin_lsn: XLogRecPtr,
) {
    let snapshot_now: Snapshot;
    let command_id: CommandId = FirstCommandId;

    (*txn).final_lsn = commit_lsn;
    (*txn).end_lsn = end_lsn;
    (*txn).__bindgen_anon_1.commit_time = commit_time;
    (*txn).origin_id = origin_id;
    (*txn).origin_lsn = origin_lsn;

    /*
     * If the transaction was (partially) streamed, we need to commit it in a
     * 'streamed' way. That is, we first stream the remaining part of the
     * transaction, and then invoke stream_commit message.
     *
     * Called after everything (origin ID, LSN, ...) is stored in the
     * transaction to avoid passing that information directly.
     */
    if rbtxn_is_streamed(txn) {
        ReorderBufferStreamCommit(rb, txn);
        return;
    }

    /*
     * If this transaction has no snapshot, it didn't make any changes to the
     * database, so there's nothing to decode.  Note that
     * ReorderBufferCommitChild will have transferred any snapshots from
     * subtransactions if there were any.
     */
    if (*txn).base_snapshot.is_null() {
        Assert!((*txn).ninvalidations == 0);

        /*
         * Removing this txn before a commit might result in the computation
         * of an incorrect restart_lsn. See SnapBuildProcessRunningXacts.
         */
        if !rbtxn_is_prepared(txn) {
            ReorderBufferCleanupTXN(rb, txn);
        }
        return;
    }

    snapshot_now = (*txn).base_snapshot;

    /* Process and send the changes to output plugin. */
    ReorderBufferProcessTXN(rb, txn, commit_lsn, snapshot_now, command_id, false);
}

/*
 * Commit a transaction.
 *
 * See comments for ReorderBufferReplay().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferCommit(
    rb: *mut ReorderBuffer,
    xid: TransactionId,
    commit_lsn: XLogRecPtr,
    end_lsn: XLogRecPtr,
    commit_time: TimestampTz,
    origin_id: ReplOriginId,
    origin_lsn: XLogRecPtr,
) {
    let txn: *mut ReorderBufferTXN;

    txn = ReorderBufferTXNByXid(
        rb,
        xid,
        false,
        null_mut(),
        InvalidXLogRecPtr as XLogRecPtr,
        false,
    );

    /* unknown transaction, nothing to replay */
    if txn.is_null() {
        return;
    }

    ReorderBufferReplay(
        txn,
        rb,
        xid,
        commit_lsn,
        end_lsn,
        commit_time,
        origin_id,
        origin_lsn,
    );
}

/*
 * Record the prepare information for a transaction. Also, mark the transaction
 * as a prepared transaction.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferRememberPrepareInfo(
    rb: *mut ReorderBuffer,
    xid: TransactionId,
    prepare_lsn: XLogRecPtr,
    end_lsn: XLogRecPtr,
    prepare_time: TimestampTz,
    origin_id: ReplOriginId,
    origin_lsn: XLogRecPtr,
) -> bool {
    let txn: *mut ReorderBufferTXN;

    txn = ReorderBufferTXNByXid(
        rb,
        xid,
        false,
        null_mut(),
        InvalidXLogRecPtr as XLogRecPtr,
        false,
    );

    /* unknown transaction, nothing to do */
    if txn.is_null() {
        return false;
    }

    /*
     * Remember the prepare information to be later used by commit prepared in
     * case we skip doing prepare.
     */
    (*txn).final_lsn = prepare_lsn;
    (*txn).end_lsn = end_lsn;
    (*txn).__bindgen_anon_1.prepare_time = prepare_time;
    (*txn).origin_id = origin_id;
    (*txn).origin_lsn = origin_lsn;

    /* Mark this transaction as a prepared transaction */
    Assert!(((*txn).txn_flags & RBTXN_PREPARE_STATUS_MASK as uint32) == 0);
    (*txn).txn_flags |= RBTXN_IS_PREPARED as uint32;

    true
}

/* Remember that we have skipped prepare */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferSkipPrepare(rb: *mut ReorderBuffer, xid: TransactionId) {
    let txn: *mut ReorderBufferTXN;

    txn = ReorderBufferTXNByXid(
        rb,
        xid,
        false,
        null_mut(),
        InvalidXLogRecPtr as XLogRecPtr,
        false,
    );

    /* unknown transaction, nothing to do */
    if txn.is_null() {
        return;
    }

    /* txn must have been marked as a prepared transaction */
    Assert!(
        ((*txn).txn_flags & RBTXN_PREPARE_STATUS_MASK as uint32) == RBTXN_IS_PREPARED as uint32
    );
    (*txn).txn_flags |= RBTXN_SKIPPED_PREPARE as uint32;
}

/*
 * Prepare a two-phase transaction.
 *
 * See comments for ReorderBufferReplay().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferPrepare(
    rb: *mut ReorderBuffer,
    xid: TransactionId,
    gid: *mut c_char,
) {
    let txn: *mut ReorderBufferTXN;

    txn = ReorderBufferTXNByXid(
        rb,
        xid,
        false,
        null_mut(),
        InvalidXLogRecPtr as XLogRecPtr,
        false,
    );

    /* unknown transaction, nothing to replay */
    if txn.is_null() {
        return;
    }

    /*
     * txn must have been marked as a prepared transaction and must have
     * neither been skipped nor sent a prepare. Also, the prepare info must
     * have been updated in it by now.
     */
    Assert!(
        ((*txn).txn_flags & RBTXN_PREPARE_STATUS_MASK as uint32) == RBTXN_IS_PREPARED as uint32
    );
    Assert!(XLogRecPtrIsValid((*txn).final_lsn));

    (*txn).gid = pstrdup(gid);

    ReorderBufferReplay(
        txn,
        rb,
        xid,
        (*txn).final_lsn,
        (*txn).end_lsn,
        (*txn).__bindgen_anon_1.prepare_time,
        (*txn).origin_id,
        (*txn).origin_lsn,
    );

    /*
     * Send a prepare if not already done so. The "not already sent" case can
     * occur if we have detected a concurrent abort while replaying the
     * non-streaming transaction; we still send the prepare so that later when
     * rollback prepared is decoded and sent, the downstream should be able to
     * rollback such a xact. See comments atop DecodePrepare.
     *
     * Skip this for a transaction that made no changes to the database (i.e.
     * has no base snapshot), as we haven't sent any changes for it. Such a
     * transaction is cleaned up without invoking the commit/rollback prepared
     * callbacks in ReorderBufferFinishPrepared().
     */
    if !rbtxn_sent_prepare(txn) && !(*txn).base_snapshot.is_null() {
        (*rb).prepare.unwrap_unchecked()(rb, txn, (*txn).final_lsn);
        (*txn).txn_flags |= RBTXN_SENT_PREPARE as uint32;
    }
}

/*
 * This is used to handle COMMIT/ROLLBACK PREPARED.
 */
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn ReorderBufferFinishPrepared(
    rb: *mut ReorderBuffer,
    xid: TransactionId,
    commit_lsn: XLogRecPtr,
    end_lsn: XLogRecPtr,
    two_phase_at: XLogRecPtr,
    commit_time: TimestampTz,
    origin_id: ReplOriginId,
    origin_lsn: XLogRecPtr,
    gid: *mut c_char,
    is_commit: bool,
) {
    let txn: *mut ReorderBufferTXN;
    let prepare_end_lsn: XLogRecPtr;
    let prepare_time: TimestampTz;

    txn = ReorderBufferTXNByXid(rb, xid, false, null_mut(), commit_lsn, false);

    /* unknown transaction, nothing to do */
    if txn.is_null() {
        return;
    }

    /*
     * By this time the txn has the prepare record information, remember it to
     * be later used for rollback.
     */
    prepare_end_lsn = (*txn).end_lsn;
    prepare_time = (*txn).__bindgen_anon_1.prepare_time;

    /* add the gid in the txn */
    (*txn).gid = pstrdup(gid);

    /*
     * It is possible that this transaction is not decoded at prepare time
     * either because by that time we didn't have a consistent snapshot, or
     * two_phase was not enabled, or it was decoded earlier but we have
     * restarted. We only need to send the prepare if it was not decoded
     * earlier. We don't need to decode the xact for aborts if it is not done
     * already.
     */
    if ((*txn).final_lsn < two_phase_at) && is_commit {
        /*
         * txn must have been marked as a prepared transaction and skipped but
         * not sent a prepare. Also, the prepare info must have been updated
         * in txn even if we skip prepare.
         */
        Assert!(
            ((*txn).txn_flags & RBTXN_PREPARE_STATUS_MASK as uint32)
                == (RBTXN_IS_PREPARED | RBTXN_SKIPPED_PREPARE) as uint32
        );
        Assert!(XLogRecPtrIsValid((*txn).final_lsn));

        /*
         * By this time the txn has the prepare record information and it is
         * important to use that so that downstream gets the accurate
         * information. If instead, we have passed commit information here
         * then downstream can behave as it has already replayed commit
         * prepared after the restart.
         */
        ReorderBufferReplay(
            txn,
            rb,
            xid,
            (*txn).final_lsn,
            (*txn).end_lsn,
            (*txn).__bindgen_anon_1.prepare_time,
            (*txn).origin_id,
            (*txn).origin_lsn,
        );
    }

    /*
     * If this transaction has no snapshot, it didn't make any changes to the
     * database, so there's nothing to decode.  Note that
     * ReorderBufferCommitChild will have transferred any snapshots from
     * subtransactions if there were any.
     */
    if (*txn).base_snapshot.is_null() {
        Assert!((*txn).ninvalidations == 0);
        Assert!(!rbtxn_sent_prepare(txn));

        /*
         * Removing this txn before a commit might result in the computation
         * of an incorrect restart_lsn. See SnapBuildProcessRunningXacts.
         */
        ReorderBufferCleanupTXN(rb, txn);
        return;
    }

    (*txn).final_lsn = commit_lsn;
    (*txn).end_lsn = end_lsn;
    (*txn).__bindgen_anon_1.commit_time = commit_time;
    (*txn).origin_id = origin_id;
    (*txn).origin_lsn = origin_lsn;

    if is_commit {
        (*rb).commit_prepared.unwrap_unchecked()(rb, txn, commit_lsn);
    } else {
        (*rb).rollback_prepared.unwrap_unchecked()(rb, txn, prepare_end_lsn, prepare_time);
    }

    /* cleanup: make sure there's no cache pollution */
    ReorderBufferExecuteInvalidations((*txn).ninvalidations, (*txn).invalidations);
    ReorderBufferCleanupTXN(rb, txn);
}

/*
 * Abort a transaction that possibly has previous changes. Needs to be first
 * called for subtransactions and then for the toplevel xid.
 *
 * NB: Transactions handled here have to have actively aborted (i.e. have
 * produced an abort record). Implicitly aborted transactions are handled via
 * ReorderBufferAbortOld(); transactions we're just not interested in, but
 * which have committed are handled in ReorderBufferForget().
 *
 * This function purges this transaction and its contents from memory and
 * disk.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferAbort(
    rb: *mut ReorderBuffer,
    xid: TransactionId,
    lsn: XLogRecPtr,
    abort_time: TimestampTz,
) {
    let txn: *mut ReorderBufferTXN;

    txn = ReorderBufferTXNByXid(
        rb,
        xid,
        false,
        null_mut(),
        InvalidXLogRecPtr as XLogRecPtr,
        false,
    );

    /* unknown, nothing to remove */
    if txn.is_null() {
        return;
    }

    (*txn).__bindgen_anon_1.abort_time = abort_time;

    /* For streamed transactions notify the remote node about the abort. */
    if rbtxn_is_streamed(txn) {
        (*rb).stream_abort.unwrap_unchecked()(rb, txn, lsn);

        /*
         * We might have decoded changes for this transaction that could load
         * the cache as per the current transaction's view (consider DDL's
         * happened in this transaction). We don't want the decoding of future
         * transactions to use those cache entries so execute only the inval
         * messages in this transaction.
         */
        if (*txn).ninvalidations > 0 {
            ReorderBufferImmediateInvalidation(rb, (*txn).ninvalidations, (*txn).invalidations);
        }
    }

    /* cosmetic... */
    (*txn).final_lsn = lsn;

    /* remove potential on-disk data, and deallocate */
    ReorderBufferCleanupTXN(rb, txn);
}

/*
 * Abort all transactions that aren't actually running anymore because the
 * server restarted.
 *
 * NB: These really have to be transactions that have aborted due to a server
 * crash/immediate restart, as we don't deal with invalidations here.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferAbortOld(
    rb: *mut ReorderBuffer,
    oldestRunningXid: TransactionId,
) {
    pg_func!(ReorderBufferAbortOld);

    /* uninitialized in the C; dlist_foreach_modify sets its fields */
    let mut it: dlist_mutable_iter = zeroed();

    /*
     * Iterate through all (potential) toplevel TXNs and abort all that are
     * older than what possibly can be running. Once we've found the first
     * that is alive we stop, there might be some that acquired an xid earlier
     * but started writing later, but it's unlikely and they will be cleaned
     * up in a later call to this function.
     */
    dlist_foreach_modify!(it, &raw mut (*rb).toplevel_by_lsn, {
        let txn: *mut ReorderBufferTXN;

        txn = dlist_container!(ReorderBufferTXN, node, it.cur);

        if TransactionIdPrecedes((*txn).xid, oldestRunningXid) {
            elog!(DEBUG2, "aborting old transaction %u", (*txn).xid);

            /* Notify the remote node about the crash/immediate restart. */
            if rbtxn_is_streamed(txn) {
                (*rb).stream_abort.unwrap_unchecked()(rb, txn, InvalidXLogRecPtr as XLogRecPtr);
            }

            /* remove potential on-disk data, and deallocate this tx */
            ReorderBufferCleanupTXN(rb, txn);
        } else {
            return;
        }
    });
}

/*
 * Forget the contents of a transaction if we aren't interested in its
 * contents. Needs to be first called for subtransactions and then for the
 * toplevel xid.
 *
 * This is significantly different to ReorderBufferAbort() because
 * transactions that have committed need to be treated differently from aborted
 * ones since they may have modified the catalog.
 *
 * Note that this is only allowed to be called in the moment a transaction
 * commit has just been read, not earlier; otherwise later records referring
 * to this xid might re-create the transaction incompletely.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferForget(
    rb: *mut ReorderBuffer,
    xid: TransactionId,
    lsn: XLogRecPtr,
) {
    let txn: *mut ReorderBufferTXN;

    txn = ReorderBufferTXNByXid(
        rb,
        xid,
        false,
        null_mut(),
        InvalidXLogRecPtr as XLogRecPtr,
        false,
    );

    /* unknown, nothing to forget */
    if txn.is_null() {
        return;
    }

    /* this transaction mustn't be streamed */
    Assert!(!rbtxn_is_streamed(txn));

    /* cosmetic... */
    (*txn).final_lsn = lsn;

    /*
     * Process only cache invalidation messages in this transaction if there
     * are any. Even if we're not interested in the transaction's contents, it
     * could have manipulated the catalog and we need to update the caches
     * according to that.
     */
    if !(*txn).base_snapshot.is_null() && (*txn).ninvalidations > 0 {
        ReorderBufferImmediateInvalidation(rb, (*txn).ninvalidations, (*txn).invalidations);
    } else {
        Assert!((*txn).ninvalidations == 0);
    }

    /* remove potential on-disk data, and deallocate */
    ReorderBufferCleanupTXN(rb, txn);
}

/*
 * Remove TUPLECID changes from a top-level transaction's tuplecid list.
 *
 * 'xid' is a subtransaction being aborted, and 'subxacts' is the list of
 * its children -- which are, obviously, also being aborted.
 *
 * Unlike other types of changes, tuplecid ones are always queued on the
 * toplevel transaction (see ReorderBufferAddNewTupleCids), so we must search
 * for these changes by subxid.  Because TIDs used by a catalog tuple written
 * by a subtransaction that aborts can be reused later by a future command
 * of the same transaction, we must remove these TUPLECIDs from the array,
 * otherwise the tuplecid hash of the historical snapshot would be corrupt.
 *
 * We return without cleanup if the aborting transaction is not known to this
 * reorderbuffer to be a subxact.  It may still have queued TUPLECIDs onto the
 * toplevel xact, if this snapbuild missed the WAL record(s) carrying the
 * association between the two, but that should not be a problem because in
 * that case we would "skip" the transaction at DecodeCommit.
 *
 * (This cleanup is pointless when xid is a top-level transaction.  That case
 * is handled instead by ReorderBufferCleanupTXN() clearing the whole list.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferCleanupAbortedTupleCids(
    rb: *mut ReorderBuffer,
    xid: TransactionId,
    nsubxacts: c_int,
    subxacts: *mut TransactionId,
) {
    let mut txn: *mut ReorderBufferTXN;
    let toptxn: *mut ReorderBufferTXN;
    /* uninitialized in the C; dlist_foreach_modify sets its fields */
    let mut it: dlist_mutable_iter = zeroed();

    /*
     * Search the passed-in xids for the first known subtransaction, and use
     * it to find the toplevel transaction.
     */
    txn = ReorderBufferTXNByXid(
        rb,
        xid,
        false,
        null_mut(),
        InvalidXLogRecPtr as XLogRecPtr,
        false,
    );
    {
        let mut i: c_int = 0;
        while txn.is_null() && i < nsubxacts {
            txn = ReorderBufferTXNByXid(
                rb,
                *subxacts.offset(i as isize),
                false,
                null_mut(),
                InvalidXLogRecPtr as XLogRecPtr,
                false,
            );
            i += 1;
        }
    }

    /*
     * Skip when nothing usable was found.  No entry at all means no NEW_CID
     * record from these xids was decoded by this snapbuild, so nothing was
     * queued.  In the latter case, we won't find the TUPLECIDs, but we don't
     * care.  If this is a top-level xact, this cleanup is not necessary.
     */
    if txn.is_null() || !rbtxn_is_known_subxact(txn) {
        return;
    }

    /* Get the top-level transaction whose tuplecid list we're to clean */
    toptxn = rbtxn_get_toptxn(txn);

    dlist_foreach_modify!(it, &raw mut (*toptxn).tuplecids, {
        let change: *mut ReorderBufferChange;

        change = dlist_container!(ReorderBufferChange, node, it.cur);

        Assert!((*change).action == REORDER_BUFFER_CHANGE_INTERNAL_TUPLECID);

        /*
         * Remove the entry if it was recorded on behalf of the aborting
         * subtransaction or one of its subcommitted children.  The subxact
         * array is known sorted in logical order because it comes directly
         * from the xl_xact_abort WAL record, which has them sorted that way
         * by construction (Xid assign order.)
         */
        if (*change).data.tuplecid.subxid == xid
            || TransactionIdInSubxactArray((*change).data.tuplecid.subxid, subxacts, nsubxacts)
        {
            dlist_delete(&raw mut (*change).node);
            ReorderBufferFreeChange(rb, change, false);
            Assert!((*toptxn).ntuplecids > 0);
            (*toptxn).ntuplecids = (*toptxn).ntuplecids.wrapping_sub(1);
        }
    });
}

/*
 * Check whether the given xid exists in the subxacts array, which must be
 * sorted in logical order.
 */
unsafe fn TransactionIdInSubxactArray(
    xid: TransactionId,
    subxacts: *mut TransactionId,
    nsubxacts: c_int,
) -> bool {
    /* if there are no subxacts, it's not there */
    if nsubxacts == 0 {
        return false;
    }
    /* otherwise bsearch the (logically ordered) given subxact array */
    /* (nsubxacts, an int, is converted to size_t) */
    !bsearch(
        (&raw const xid).cast(),
        subxacts as *const c_void,
        nsubxacts as usize,
        size_of::<TransactionId>(),
        Some(xidLogicalComparator),
    )
    .is_null()
}

/*
 * Invalidate cache for those transactions that need to be skipped just in case
 * catalogs were manipulated as part of the transaction.
 *
 * Note that this is a special-purpose function for prepared transactions where
 * we don't want to clean up the TXN even when we decide to skip it. See
 * DecodePrepare.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* lsn is unused, as in the C */
pub unsafe extern "C" fn ReorderBufferInvalidate(
    rb: *mut ReorderBuffer,
    xid: TransactionId,
    lsn: XLogRecPtr,
) {
    let txn: *mut ReorderBufferTXN;

    txn = ReorderBufferTXNByXid(
        rb,
        xid,
        false,
        null_mut(),
        InvalidXLogRecPtr as XLogRecPtr,
        false,
    );

    /* unknown, nothing to do */
    if txn.is_null() {
        return;
    }

    /*
     * Process cache invalidation messages if there are any. Even if we're not
     * interested in the transaction's contents, it could have manipulated the
     * catalog and we need to update the caches according to that.
     */
    if !(*txn).base_snapshot.is_null() && (*txn).ninvalidations > 0 {
        ReorderBufferImmediateInvalidation(rb, (*txn).ninvalidations, (*txn).invalidations);
    } else {
        Assert!((*txn).ninvalidations == 0);
    }
}

/*
 * Execute invalidations happening outside the context of a decoded
 * transaction. That currently happens either for xid-less commits
 * (cf. RecordTransactionCommit()) or for invalidations in uninteresting
 * transactions (via ReorderBufferForget()).
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* rb is unused, as in the C */
pub unsafe extern "C" fn ReorderBufferImmediateInvalidation(
    rb: *mut ReorderBuffer,
    ninvalidations: uint32,
    invalidations: *mut SharedInvalidationMessage,
) {
    let use_subtxn: bool = IsTransactionOrTransactionBlock();
    let ccxt: MemoryContext = CurrentMemoryContext;
    let cowner: ResourceOwner = CurrentResourceOwner;
    let mut i: c_int;

    if use_subtxn {
        BeginInternalSubTransaction(c"replay".as_ptr());
    }

    /*
     * Force invalidations to happen outside of a valid transaction - that way
     * entries will just be marked as invalid without accessing the catalog.
     * That's advantageous because we don't need to setup the full state
     * necessary for catalog access.
     */
    if use_subtxn {
        AbortCurrentTransaction();
    }

    /* (i < ninvalidations: the int is converted to uint32) */
    i = 0;
    while (i as uint32) < ninvalidations {
        LocalExecuteInvalidationMessage(invalidations.offset(i as isize));
        i += 1;
    }

    if use_subtxn {
        RollbackAndReleaseCurrentSubTransaction();
        MemoryContextSwitchTo(ccxt);
        CurrentResourceOwner = cowner;
    }
}

/*
 * Tell reorderbuffer about an xid seen in the WAL stream. Has to be called at
 * least once for every xid in XLogRecord->xl_xid (other places in records
 * may, but do not have to be passed through here).
 *
 * Reorderbuffer keeps some data structures about transactions in LSN order,
 * for efficiency. To do that it has to know about when transactions are seen
 * first in the WAL. As many types of records are not actually interesting for
 * logical decoding, they do not necessarily pass through here.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferProcessXid(
    rb: *mut ReorderBuffer,
    xid: TransactionId,
    lsn: XLogRecPtr,
) {
    /* many records won't have an xid assigned, centralize check here */
    if xid != InvalidTransactionId {
        ReorderBufferTXNByXid(rb, xid, true, null_mut(), lsn, true);
    }
}

/*
 * Add a new snapshot to this transaction that may only used after lsn 'lsn'
 * because the previous snapshot doesn't describe the catalog correctly for
 * following rows.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferAddSnapshot(
    rb: *mut ReorderBuffer,
    xid: TransactionId,
    lsn: XLogRecPtr,
    snap: Snapshot,
) {
    let change: *mut ReorderBufferChange = ReorderBufferAllocChange(rb);

    (*change).data.snapshot = snap;
    (*change).action = REORDER_BUFFER_CHANGE_INTERNAL_SNAPSHOT;

    ReorderBufferQueueChange(rb, xid, lsn, change, false);
}

/*
 * Set up the transaction's base snapshot.
 *
 * If we know that xid is a subtransaction, set the base snapshot on the
 * top-level transaction instead.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferSetBaseSnapshot(
    rb: *mut ReorderBuffer,
    xid: TransactionId,
    lsn: XLogRecPtr,
    snap: Snapshot,
) {
    let mut txn: *mut ReorderBufferTXN;
    /* uninitialized in the C; ReorderBufferTXNByXid sets it */
    let mut is_new: bool = false;

    Assert!(!snap.is_null());

    /*
     * Fetch the transaction to operate on.  If we know it's a subtransaction,
     * operate on its top-level transaction instead.
     */
    txn = ReorderBufferTXNByXid(rb, xid, true, &raw mut is_new, lsn, true);
    if rbtxn_is_known_subxact(txn) {
        txn = ReorderBufferTXNByXid(
            rb,
            (*txn).toplevel_xid,
            false,
            null_mut(),
            InvalidXLogRecPtr as XLogRecPtr,
            false,
        );
    }
    Assert!((*txn).base_snapshot.is_null());

    (*txn).base_snapshot = snap;
    (*txn).base_snapshot_lsn = lsn;
    dlist_push_tail(
        &raw mut (*rb).txns_by_base_snapshot_lsn,
        &raw mut (*txn).base_snapshot_node,
    );

    AssertTXNLsnOrder(rb);
}

/*
 * Access the catalog with this CommandId at this point in the changestream.
 *
 * May only be called for command ids > 1
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferAddNewCommandId(
    rb: *mut ReorderBuffer,
    xid: TransactionId,
    lsn: XLogRecPtr,
    cid: CommandId,
) {
    let change: *mut ReorderBufferChange = ReorderBufferAllocChange(rb);

    (*change).data.command_id = cid;
    (*change).action = REORDER_BUFFER_CHANGE_INTERNAL_COMMAND_ID;

    ReorderBufferQueueChange(rb, xid, lsn, change, false);
}

/*
 * Update memory counters to account for the new or removed change.
 *
 * We update two counters - in the reorder buffer, and in the transaction
 * containing the change. The reorder buffer counter allows us to quickly
 * decide if we reached the memory limit, the transaction counter allows
 * us to quickly pick the largest transaction for eviction.
 *
 * Either txn or change must be non-NULL at least. We update the memory
 * counter of txn if it's non-NULL, otherwise change->txn.
 *
 * When streaming is enabled, we need to update the toplevel transaction
 * counters instead - we don't really care about subtransactions as we
 * can't stream them individually anyway, and we only pick toplevel
 * transactions for eviction. So only toplevel transactions matter.
 */
unsafe fn ReorderBufferChangeMemoryUpdate(
    rb: *mut ReorderBuffer,
    change: *mut ReorderBufferChange,
    mut txn: *mut ReorderBufferTXN,
    addition: bool,
    sz: Size,
) {
    let toptxn: *mut ReorderBufferTXN;

    Assert!(!txn.is_null() || !change.is_null());

    /*
     * Ignore tuple CID changes, because those are not evicted when reaching
     * memory limit. So we just don't count them, because it might easily
     * trigger a pointless attempt to spill.
     */
    if !change.is_null() && (*change).action == REORDER_BUFFER_CHANGE_INTERNAL_TUPLECID {
        return;
    }

    if sz == 0 {
        return;
    }

    if txn.is_null() {
        txn = (*change).txn;
    }
    Assert!(!txn.is_null());

    /*
     * Update the total size in top level as well. This is later used to
     * compute the decoding stats.
     */
    toptxn = rbtxn_get_toptxn(txn);

    if addition {
        let oldsize: Size = (*txn).size;

        (*txn).size = (*txn).size.wrapping_add(sz);
        (*rb).size = (*rb).size.wrapping_add(sz);

        /* Update the total size in the top transaction. */
        (*toptxn).total_size = (*toptxn).total_size.wrapping_add(sz);

        /* Update the max-heap */
        if oldsize != 0 {
            pairingheap_remove((*rb).txn_heap, &raw mut (*txn).txn_node);
        }
        pairingheap_add((*rb).txn_heap, &raw mut (*txn).txn_node);
    } else {
        Assert!(((*rb).size >= sz) && ((*txn).size >= sz));
        (*txn).size = (*txn).size.wrapping_sub(sz);
        (*rb).size = (*rb).size.wrapping_sub(sz);

        /* Update the total size in the top transaction. */
        (*toptxn).total_size = (*toptxn).total_size.wrapping_sub(sz);

        /* Update the max-heap */
        pairingheap_remove((*rb).txn_heap, &raw mut (*txn).txn_node);
        if (*txn).size != 0 {
            pairingheap_add((*rb).txn_heap, &raw mut (*txn).txn_node);
        }
    }

    Assert!((*txn).size <= (*rb).size);
}

/*
 * Add new (relfilelocator, tid) -> (cmin, cmax) mappings.
 *
 * The xid is always the top-level xid, for easy hash construction in
 * ReorderBufferBuildTupleCidHash.  We need the subxid separately for
 * cleanup during subxact aborts; see ReorderBufferCleanupAbortedTupleCids.
 *
 * We do not include this change type in memory accounting, because we
 * keep CIDs in a separate list and do not evict them when reaching
 * the memory limit.
 */
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn ReorderBufferAddNewTupleCids(
    rb: *mut ReorderBuffer,
    xid: TransactionId,
    subxid: TransactionId,
    lsn: XLogRecPtr,
    locator: RelFileLocator,
    tid: ItemPointerData,
    cmin: CommandId,
    cmax: CommandId,
    combocid: CommandId,
) {
    let change: *mut ReorderBufferChange = ReorderBufferAllocChange(rb);
    let txn: *mut ReorderBufferTXN;

    txn = ReorderBufferTXNByXid(rb, xid, true, null_mut(), lsn, true);

    (*change).data.tuplecid.locator = locator;
    (*change).data.tuplecid.tid = tid;
    (*change).data.tuplecid.cmin = cmin;
    (*change).data.tuplecid.cmax = cmax;
    (*change).data.tuplecid.combocid = combocid;
    (*change).data.tuplecid.subxid = subxid;
    (*change).lsn = lsn;
    (*change).txn = txn;
    (*change).action = REORDER_BUFFER_CHANGE_INTERNAL_TUPLECID;

    dlist_push_tail(&raw mut (*txn).tuplecids, &raw mut (*change).node);
    (*txn).ntuplecids = (*txn).ntuplecids.wrapping_add(1);
}

/*
 * Add new invalidation messages to the reorder buffer queue.
 */
unsafe fn ReorderBufferQueueInvalidations(
    rb: *mut ReorderBuffer,
    xid: TransactionId,
    lsn: XLogRecPtr,
    nmsgs: Size,
    msgs: *mut SharedInvalidationMessage,
) {
    let change: *mut ReorderBufferChange;

    change = ReorderBufferAllocChange(rb);
    (*change).action = REORDER_BUFFER_CHANGE_INVALIDATION;
    /* (Size to the uint32 field) */
    (*change).data.inval.ninvalidations = nmsgs as uint32;
    (*change).data.inval.invalidations = palloc_array::<SharedInvalidationMessage>(nmsgs);
    memcpy(
        (*change).data.inval.invalidations.cast(),
        msgs as *const c_void,
        size_of::<SharedInvalidationMessage>().wrapping_mul(nmsgs),
    );

    ReorderBufferQueueChange(rb, xid, lsn, change, false);
}

/*
 * A helper function for ReorderBufferAddInvalidations() and
 * ReorderBufferAddDistributedInvalidations() to accumulate the invalidation
 * messages to the **invals_out.
 */
unsafe fn ReorderBufferAccumulateInvalidations(
    invals_out: *mut *mut SharedInvalidationMessage,
    ninvals_out: *mut uint32,
    msgs_new: *mut SharedInvalidationMessage,
    nmsgs_new: Size,
) {
    if *ninvals_out == 0 {
        /* (Size to uint32) */
        *ninvals_out = nmsgs_new as uint32;
        *invals_out = palloc_array::<SharedInvalidationMessage>(nmsgs_new);
        memcpy(
            (*invals_out).cast(),
            msgs_new as *const c_void,
            size_of::<SharedInvalidationMessage>().wrapping_mul(nmsgs_new),
        );
    } else {
        /* Enlarge the array of inval messages */
        /* (*ninvals_out + nmsgs_new: uint32 + Size, computed in Size) */
        *invals_out = repalloc_array::<SharedInvalidationMessage>(
            *invals_out,
            (*ninvals_out as Size).wrapping_add(nmsgs_new),
        );
        memcpy(
            (*invals_out).add(*ninvals_out as usize).cast(),
            msgs_new as *const c_void,
            nmsgs_new.wrapping_mul(size_of::<SharedInvalidationMessage>()),
        );
        /* (uint32 += Size: computed in Size, then converted to uint32) */
        *ninvals_out = (*ninvals_out as Size).wrapping_add(nmsgs_new) as uint32;
    }
}

/*
 * Accumulate the invalidations for executing them later.
 *
 * This needs to be called for each XLOG_XACT_INVALIDATIONS message and
 * accumulates all the invalidation messages in the toplevel transaction, if
 * available, otherwise in the current transaction, as well as in the form of
 * change in reorder buffer.  We require to record it in form of the change
 * so that we can execute only the required invalidations instead of executing
 * all the invalidations on each CommandId increment.  We also need to
 * accumulate these in the txn buffer because in some cases where we skip
 * processing the transaction (see ReorderBufferForget), we need to execute
 * all the invalidations together.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferAddInvalidations(
    rb: *mut ReorderBuffer,
    xid: TransactionId,
    lsn: XLogRecPtr,
    nmsgs: Size,
    msgs: *mut SharedInvalidationMessage,
) {
    let mut txn: *mut ReorderBufferTXN;
    let oldcontext: MemoryContext;

    txn = ReorderBufferTXNByXid(rb, xid, true, null_mut(), lsn, true);

    oldcontext = MemoryContextSwitchTo((*rb).context);

    /*
     * Collect all the invalidations under the top transaction, if available,
     * so that we can execute them all together.  See comments atop this
     * function.
     */
    txn = rbtxn_get_toptxn(txn);

    Assert!(nmsgs > 0);

    ReorderBufferAccumulateInvalidations(
        &raw mut (*txn).invalidations,
        &raw mut (*txn).ninvalidations,
        msgs,
        nmsgs,
    );

    ReorderBufferQueueInvalidations(rb, xid, lsn, nmsgs, msgs);

    MemoryContextSwitchTo(oldcontext);
}

/*
 * Accumulate the invalidations distributed by other committed transactions
 * for executing them later.
 *
 * This function is similar to ReorderBufferAddInvalidations() but stores
 * the given inval messages to the txn->invalidations_distributed with the
 * overflow check.
 *
 * This needs to be called by committed transactions to distribute their
 * inval messages to in-progress transactions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferAddDistributedInvalidations(
    rb: *mut ReorderBuffer,
    xid: TransactionId,
    lsn: XLogRecPtr,
    nmsgs: Size,
    msgs: *mut SharedInvalidationMessage,
) {
    let mut txn: *mut ReorderBufferTXN;
    let oldcontext: MemoryContext;

    txn = ReorderBufferTXNByXid(rb, xid, true, null_mut(), lsn, true);

    oldcontext = MemoryContextSwitchTo((*rb).context);

    /*
     * Collect all the invalidations under the top transaction, if available,
     * so that we can execute them all together.  See comments
     * ReorderBufferAddInvalidations.
     */
    txn = rbtxn_get_toptxn(txn);

    Assert!(nmsgs > 0);

    if !rbtxn_distr_inval_overflowed(txn) {
        /*
         * Check the transaction has enough space for storing distributed
         * invalidation messages.
         */
        /* (uint32 + Size: computed in Size) */
        if ((*txn).ninvalidations_distributed as Size).wrapping_add(nmsgs)
            >= MAX_DISTR_INVAL_MSG_PER_TXN
        {
            /*
             * Mark the invalidation message as overflowed and free up the
             * messages accumulated so far.
             */
            (*txn).txn_flags |= RBTXN_DISTR_INVAL_OVERFLOWED as uint32;

            if !(*txn).invalidations_distributed.is_null() {
                pfree((*txn).invalidations_distributed.cast());
                (*txn).invalidations_distributed = null_mut();
                (*txn).ninvalidations_distributed = 0;
            }
        } else {
            ReorderBufferAccumulateInvalidations(
                &raw mut (*txn).invalidations_distributed,
                &raw mut (*txn).ninvalidations_distributed,
                msgs,
                nmsgs,
            );
        }
    }

    /* Queue the invalidation messages into the transaction */
    ReorderBufferQueueInvalidations(rb, xid, lsn, nmsgs, msgs);

    MemoryContextSwitchTo(oldcontext);
}

/*
 * Apply all invalidations we know. Possibly we only need parts at this point
 * in the changestream but we don't know which those are.
 */
unsafe fn ReorderBufferExecuteInvalidations(nmsgs: uint32, msgs: *mut SharedInvalidationMessage) {
    let mut i: c_int;

    /* (i < nmsgs: the int is converted to uint32) */
    i = 0;
    while (i as uint32) < nmsgs {
        LocalExecuteInvalidationMessage(msgs.offset(i as isize));
        i += 1;
    }
}

/*
 * Mark a transaction as containing catalog changes
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferXidSetCatalogChanges(
    rb: *mut ReorderBuffer,
    xid: TransactionId,
    lsn: XLogRecPtr,
) {
    let txn: *mut ReorderBufferTXN;

    txn = ReorderBufferTXNByXid(rb, xid, true, null_mut(), lsn, true);

    if !rbtxn_has_catalog_changes(txn) {
        (*txn).txn_flags |= RBTXN_HAS_CATALOG_CHANGES as uint32;
        dclist_push_tail(
            &raw mut (*rb).catchange_txns,
            &raw mut (*txn).catchange_node,
        );
    }

    /*
     * Mark top-level transaction as having catalog changes too if one of its
     * children has so that the ReorderBufferBuildTupleCidHash can
     * conveniently check just top-level transaction and decide whether to
     * build the hash table or not.
     */
    if rbtxn_is_subtxn(txn) {
        let toptxn: *mut ReorderBufferTXN = rbtxn_get_toptxn(txn);

        if !rbtxn_has_catalog_changes(toptxn) {
            (*toptxn).txn_flags |= RBTXN_HAS_CATALOG_CHANGES as uint32;
            dclist_push_tail(
                &raw mut (*rb).catchange_txns,
                &raw mut (*toptxn).catchange_node,
            );
        }
    }
}

/*
 * Return palloc'ed array of the transactions that have changed catalogs.
 * The returned array is sorted in xidComparator order.
 *
 * The caller must free the returned array when done with it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferGetCatalogChangesXacts(
    rb: *mut ReorderBuffer,
) -> *mut TransactionId {
    /* uninitialized in the C; dclist_foreach sets both fields */
    let mut iter: dlist_iter = zeroed();
    let xids: *mut TransactionId;
    let mut xcnt: usize = 0;

    /* Quick return if the list is empty */
    if dclist_count(&raw const (*rb).catchange_txns) == 0 {
        return null_mut();
    }

    /* Initialize XID array */
    /* (the uint32 count is converted to size_t) */
    xids = palloc_array::<TransactionId>(dclist_count(&raw const (*rb).catchange_txns) as Size);
    dclist_foreach!(iter, &raw mut (*rb).catchange_txns, {
        let txn: *mut ReorderBufferTXN =
            dclist_container!(ReorderBufferTXN, catchange_node, iter.cur);

        Assert!(rbtxn_has_catalog_changes(txn));

        /* xids[xcnt++] = txn->xid; */
        *xids.add(xcnt) = (*txn).xid;
        xcnt += 1;
    });

    qsort(xids, xcnt, size_of::<TransactionId>(), xidComparator);

    Assert!(xcnt == dclist_count(&raw const (*rb).catchange_txns) as usize);
    xids
}

/*
 * Query whether a transaction is already *known* to contain catalog
 * changes. This can be wrong until directly before the commit!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferXidHasCatalogChanges(
    rb: *mut ReorderBuffer,
    xid: TransactionId,
) -> bool {
    let txn: *mut ReorderBufferTXN;

    txn = ReorderBufferTXNByXid(
        rb,
        xid,
        false,
        null_mut(),
        InvalidXLogRecPtr as XLogRecPtr,
        false,
    );
    if txn.is_null() {
        return false;
    }

    rbtxn_has_catalog_changes(txn)
}

/*
 * ReorderBufferXidHasBaseSnapshot
 *		Have we already set the base snapshot for the given txn/subtxn?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferXidHasBaseSnapshot(
    rb: *mut ReorderBuffer,
    xid: TransactionId,
) -> bool {
    let mut txn: *mut ReorderBufferTXN;

    txn = ReorderBufferTXNByXid(
        rb,
        xid,
        false,
        null_mut(),
        InvalidXLogRecPtr as XLogRecPtr,
        false,
    );

    /* transaction isn't known yet, ergo no snapshot */
    if txn.is_null() {
        return false;
    }

    /* a known subtxn? operate on top-level txn instead */
    if rbtxn_is_known_subxact(txn) {
        txn = ReorderBufferTXNByXid(
            rb,
            (*txn).toplevel_xid,
            false,
            null_mut(),
            InvalidXLogRecPtr as XLogRecPtr,
            false,
        );
    }

    !(*txn).base_snapshot.is_null()
}

/*
 * ---------------------------------------
 * Disk serialization support
 * ---------------------------------------
 */

/*
 * Ensure the IO buffer is >= sz.
 */
unsafe fn ReorderBufferSerializeReserve(rb: *mut ReorderBuffer, sz: Size) {
    if (*rb).outbufsize == 0 {
        (*rb).outbuf = MemoryContextAlloc((*rb).context, sz) as *mut c_char;
        (*rb).outbufsize = sz;
    } else if (*rb).outbufsize < sz {
        (*rb).outbuf = repalloc((*rb).outbuf.cast(), sz) as *mut c_char;
        (*rb).outbufsize = sz;
    }
}

/* Compare two transactions by size */
#[allow(unused_variables)] /* arg is unused, as in the C */
unsafe extern "C" fn ReorderBufferTXNSizeCompare(
    a: *const pairingheap_node,
    b: *const pairingheap_node,
    arg: *mut c_void,
) -> c_int {
    let ta: *const ReorderBufferTXN = pairingheap_const_container!(ReorderBufferTXN, txn_node, a);
    let tb: *const ReorderBufferTXN = pairingheap_const_container!(ReorderBufferTXN, txn_node, b);

    if (*ta).size < (*tb).size {
        return -1;
    }
    if (*ta).size > (*tb).size {
        return 1;
    }
    0
}

/*
 * Find the largest transaction (toplevel or subxact) to evict (spill to disk).
 */
unsafe fn ReorderBufferLargestTXN(rb: *mut ReorderBuffer) -> *mut ReorderBufferTXN {
    let largest: *mut ReorderBufferTXN;

    /* Get the largest transaction from the max-heap */
    largest = pairingheap_container!(
        ReorderBufferTXN,
        txn_node,
        pairingheap_first((*rb).txn_heap)
    );

    Assert!(!largest.is_null());
    Assert!((*largest).size > 0);
    Assert!((*largest).size <= (*rb).size);

    largest
}

/*
 * Find the largest streamable (and non-aborted) toplevel transaction to evict
 * (by streaming).
 *
 * This can be seen as an optimized version of ReorderBufferLargestTXN, which
 * should give us the same transaction (because we don't update memory account
 * for subtransaction with streaming, so it's always 0). But we can simply
 * iterate over the limited number of toplevel transactions that have a base
 * snapshot. There is no use of selecting a transaction that doesn't have base
 * snapshot because we don't decode such transactions.  Also, we do not select
 * the transaction which doesn't have any streamable change.
 *
 * Note that, we skip transactions that contain incomplete changes. There
 * is a scope of optimization here such that we can select the largest
 * transaction which has incomplete changes.  But that will make the code and
 * design quite complex and that might not be worth the benefit.  If we plan to
 * stream the transactions that contain incomplete changes then we need to
 * find a way to partially stream/truncate the transaction changes in-memory
 * and build a mechanism to partially truncate the spilled files.
 * Additionally, whenever we partially stream the transaction we need to
 * maintain the last streamed lsn and next time we need to restore from that
 * segment and the offset in WAL.  As we stream the changes from the top
 * transaction and restore them subtransaction wise, we need to even remember
 * the subxact from where we streamed the last change.
 */
unsafe fn ReorderBufferLargestStreamableTopTXN(rb: *mut ReorderBuffer) -> *mut ReorderBufferTXN {
    /* uninitialized in the C; dlist_foreach sets both fields */
    let mut iter: dlist_iter = zeroed();
    let mut largest_size: Size = 0;
    let mut largest: *mut ReorderBufferTXN = null_mut();

    /* Find the largest top-level transaction having a base snapshot. */
    dlist_foreach!(iter, &raw mut (*rb).txns_by_base_snapshot_lsn, {
        let txn: *mut ReorderBufferTXN;

        txn = dlist_container!(ReorderBufferTXN, base_snapshot_node, iter.cur);

        /* must not be a subtxn */
        Assert!(!rbtxn_is_known_subxact(txn));
        /* base_snapshot must be set */
        Assert!(!(*txn).base_snapshot.is_null());

        /* Don't consider these kinds of transactions for eviction. */
        if rbtxn_has_partial_change(txn)
            || !rbtxn_has_streamable_change(txn)
            || rbtxn_is_aborted(txn)
        {
            continue;
        }

        /* Find the largest of the eviction candidates. */
        if (largest.is_null() || (*txn).total_size > largest_size) && ((*txn).total_size > 0) {
            largest = txn;
            largest_size = (*txn).total_size;
        }
    });

    largest
}

/*
 * Check whether the logical_decoding_work_mem limit was reached, and if yes
 * pick the largest (sub)transaction at-a-time to evict and spill its changes to
 * disk or send to the output plugin until we reach under the memory limit.
 *
 * If debug_logical_replication_streaming is set to "immediate", stream or
 * serialize the changes immediately.
 *
 * XXX At this point we select the transactions until we reach under the memory
 * limit, but we might also adapt a more elaborate eviction strategy - for example
 * evicting enough transactions to free certain fraction (e.g. 50%) of the memory
 * limit.
 */
/*
 * logical_decoding_work_mem * (Size) 1024: the int is converted to size_t
 * (sign-extended) and the product is computed in size_t, wrapping.
 */
unsafe fn ReorderBufferCheckMemoryLimit(rb: *mut ReorderBuffer) {
    let mut txn: *mut ReorderBufferTXN;
    let mut update_stats: bool = true;

    if (*rb).size >= (logical_decoding_work_mem as Size).wrapping_mul(1024 as Size) {
        /*
         * Update the statistics as the memory usage has reached the limit. We
         * report the statistics update later in this function since we can
         * update the slot statistics altogether while streaming or
         * serializing transactions in most cases.
         */
        (*rb).memExceededCount = (*rb).memExceededCount.wrapping_add(1);
    } else if debug_logical_replication_streaming == DEBUG_LOGICAL_REP_STREAMING_BUFFERED as c_int {
        /*
         * Bail out if debug_logical_replication_streaming is buffered and we
         * haven't exceeded the memory limit.
         */
        return;
    }

    /*
     * If debug_logical_replication_streaming is immediate, loop until there's
     * no change. Otherwise, loop until we reach under the memory limit. One
     * might think that just by evicting the largest (sub)transaction we will
     * come under the memory limit based on assumption that the selected
     * transaction is at least as large as the most recent change (which
     * caused us to go over the memory limit). However, that is not true
     * because a user can reduce the logical_decoding_work_mem to a smaller
     * value before the most recent change.
     */
    while (*rb).size >= (logical_decoding_work_mem as Size).wrapping_mul(1024 as Size)
        || (debug_logical_replication_streaming == DEBUG_LOGICAL_REP_STREAMING_IMMEDIATE as c_int
            && (*rb).size > 0)
    {
        /*
         * Pick the largest non-aborted transaction and evict it from memory
         * by streaming, if possible.  Otherwise, spill to disk.
         */
        /* (txn = ReorderBufferLargestStreamableTopTXN(rb)) != NULL */
        if ReorderBufferCanStartStreaming(rb) && {
            txn = ReorderBufferLargestStreamableTopTXN(rb);
            !txn.is_null()
        } {
            /* we know there has to be one, because the size is not zero */
            Assert!(!txn.is_null() && rbtxn_is_toptxn(txn));
            Assert!((*txn).total_size > 0);
            Assert!((*rb).size >= (*txn).total_size);

            /* skip the transaction if aborted */
            if ReorderBufferCheckAndTruncateAbortedTXN(rb, txn) {
                continue;
            }

            ReorderBufferStreamTXN(rb, txn);
        } else {
            /*
             * Pick the largest transaction (or subtransaction) and evict it
             * from memory by serializing it to disk.
             */
            txn = ReorderBufferLargestTXN(rb);

            /* we know there has to be one, because the size is not zero */
            Assert!(!txn.is_null());
            Assert!((*txn).size > 0);
            Assert!((*rb).size >= (*txn).size);

            /* skip the transaction if aborted */
            if ReorderBufferCheckAndTruncateAbortedTXN(rb, txn) {
                continue;
            }

            ReorderBufferSerializeTXN(rb, txn);
        }

        /*
         * After eviction, the transaction should have no entries in memory,
         * and should use 0 bytes for changes.
         */
        Assert!((*txn).size == 0);
        Assert!((*txn).nentries_mem == 0);

        /*
         * We've reported the memExceededCount update while streaming or
         * serializing the transaction.
         */
        update_stats = false;
    }

    if update_stats {
        UpdateDecodingStats((*rb).private_data as *mut LogicalDecodingContext);
    }

    /* We must be under the memory limit now. */
    Assert!((*rb).size < (logical_decoding_work_mem as Size).wrapping_mul(1024 as Size));
}

/*
 * Spill data of a large transaction (and its subtransactions) to disk.
 */
unsafe fn ReorderBufferSerializeTXN(rb: *mut ReorderBuffer, txn: *mut ReorderBufferTXN) {
    pg_func!(ReorderBufferSerializeTXN);

    /* uninitialized in the C; dlist_foreach sets both fields */
    let mut subtxn_i: dlist_iter = zeroed();
    /* uninitialized in the C; dlist_foreach_modify sets its fields */
    let mut change_i: dlist_mutable_iter = zeroed();
    let mut fd: c_int = -1;
    let mut curOpenSegNo: XLogSegNo = 0;
    let mut spilled: Size = 0;
    let size: Size = (*txn).size;

    elog!(
        DEBUG2,
        "spill %u changes in XID %u to disk",
        (*txn).nentries_mem as uint32,
        (*txn).xid
    );

    /* do the same to all child TXs */
    dlist_foreach!(subtxn_i, &raw mut (*txn).subtxns, {
        let subtxn: *mut ReorderBufferTXN;

        subtxn = dlist_container!(ReorderBufferTXN, node, subtxn_i.cur);
        ReorderBufferSerializeTXN(rb, subtxn);
    });

    /* serialize changestream */
    dlist_foreach_modify!(change_i, &raw mut (*txn).changes, {
        let change: *mut ReorderBufferChange;

        change = dlist_container!(ReorderBufferChange, node, change_i.cur);

        /*
         * store in segment in which it belongs by start lsn, don't split over
         * multiple segments tho
         */
        if fd == -1 || !XLByteInSeg((*change).lsn, curOpenSegNo, wal_segment_size) {
            /* uninitialized in the C; ReorderBufferSerializedPath fills it */
            let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

            if fd != -1 {
                CloseTransientFile(fd);
            }

            XLByteToSeg((*change).lsn, &raw mut curOpenSegNo, wal_segment_size);

            /*
             * No need to care about TLIs here, only used during a single run,
             * so each LSN only maps to a specific WAL record.
             */
            ReorderBufferSerializedPath(
                path.as_mut_ptr(),
                MyReplicationSlot,
                (*txn).xid,
                curOpenSegNo,
            );

            /* open segment, create it if necessary */
            fd = OpenTransientFile(path.as_ptr(), O_CREAT | O_WRONLY | O_APPEND | PG_BINARY);

            if fd < 0 {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!("could not open file \"%s\": %m", path.as_ptr())
                );
            }
        }

        ReorderBufferSerializeChange(rb, txn, fd, change);
        dlist_delete(&raw mut (*change).node);
        ReorderBufferFreeChange(rb, change, false);

        spilled += 1;
    });

    /* Update the memory counter */
    ReorderBufferChangeMemoryUpdate(rb, null_mut(), txn, false, size);

    /* update the statistics iff we have spilled anything */
    if spilled != 0 {
        (*rb).spillCount = (*rb).spillCount.wrapping_add(1);
        /* int64 += Size: computed in uint64 */
        (*rb).spillBytes = ((*rb).spillBytes as uint64).wrapping_add(size as uint64) as int64;

        /* don't consider already serialized transactions */
        (*rb).spillTxns = (*rb).spillTxns.wrapping_add(
            if rbtxn_is_serialized(txn) || rbtxn_is_serialized_clear(txn) {
                0
            } else {
                1
            },
        );

        /* update the decoding stats */
        UpdateDecodingStats((*rb).private_data as *mut LogicalDecodingContext);
    }

    /* (Size == uint64) */
    Assert!(spilled as uint64 == (*txn).nentries_mem);
    Assert!(dlist_is_empty(&raw const (*txn).changes));
    (*txn).nentries_mem = 0;
    (*txn).txn_flags |= RBTXN_IS_SERIALIZED as uint32;

    if fd != -1 {
        CloseTransientFile(fd);
    }
}

/*
 * Serialize individual change to disk.
 */
unsafe fn ReorderBufferSerializeChange(
    rb: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
    fd: c_int,
    change: *mut ReorderBufferChange,
) {
    pg_func!(ReorderBufferSerializeChange);

    let mut ondisk: *mut ReorderBufferDiskChange;
    let mut sz: Size = size_of::<ReorderBufferDiskChange>();

    ReorderBufferSerializeReserve(rb, sz);

    ondisk = (*rb).outbuf as *mut ReorderBufferDiskChange;
    memcpy(
        (&raw mut (*ondisk).change).cast(),
        change as *const c_void,
        size_of::<ReorderBufferChange>(),
    );

    match (*change).action {
        /* fall through these, they're all similar enough */
        REORDER_BUFFER_CHANGE_INSERT
        | REORDER_BUFFER_CHANGE_UPDATE
        | REORDER_BUFFER_CHANGE_DELETE
        | REORDER_BUFFER_CHANGE_INTERNAL_SPEC_INSERT => {
            let mut data: *mut c_char;
            let oldtup: HeapTuple;
            let newtup: HeapTuple;
            let mut oldlen: Size = 0;
            let mut newlen: Size = 0;

            oldtup = (*change).data.tp.oldtuple;
            newtup = (*change).data.tp.newtuple;

            if !oldtup.is_null() {
                sz = sz.wrapping_add(size_of::<HeapTupleData>());
                oldlen = (*oldtup).t_len as Size;
                sz = sz.wrapping_add(oldlen);
            }

            if !newtup.is_null() {
                sz = sz.wrapping_add(size_of::<HeapTupleData>());
                newlen = (*newtup).t_len as Size;
                sz = sz.wrapping_add(newlen);
            }

            /* make sure we have enough space */
            ReorderBufferSerializeReserve(rb, sz);

            data = (*rb).outbuf.add(size_of::<ReorderBufferDiskChange>());
            /* might have been reallocated above */
            ondisk = (*rb).outbuf as *mut ReorderBufferDiskChange;

            if oldlen != 0 {
                memcpy(
                    data.cast(),
                    oldtup as *const c_void,
                    size_of::<HeapTupleData>(),
                );
                data = data.add(size_of::<HeapTupleData>());

                memcpy(data.cast(), (*oldtup).t_data as *const c_void, oldlen);
                data = data.add(oldlen);
            }

            if newlen != 0 {
                memcpy(
                    data.cast(),
                    newtup as *const c_void,
                    size_of::<HeapTupleData>(),
                );
                data = data.add(size_of::<HeapTupleData>());

                memcpy(data.cast(), (*newtup).t_data as *const c_void, newlen);
                #[allow(unused_assignments)]
                {
                    data = data.add(newlen);
                }
            }
        }
        REORDER_BUFFER_CHANGE_MESSAGE => {
            let mut data: *mut c_char;
            let prefix_size: Size = strlen((*change).data.msg.prefix).wrapping_add(1);

            sz = sz.wrapping_add(
                prefix_size
                    .wrapping_add((*change).data.msg.message_size)
                    .wrapping_add(size_of::<Size>())
                    .wrapping_add(size_of::<Size>()),
            );
            ReorderBufferSerializeReserve(rb, sz);

            data = (*rb).outbuf.add(size_of::<ReorderBufferDiskChange>());

            /* might have been reallocated above */
            ondisk = (*rb).outbuf as *mut ReorderBufferDiskChange;

            /* write the prefix including the size */
            memcpy(
                data.cast(),
                (&raw const prefix_size).cast(),
                size_of::<Size>(),
            );
            data = data.add(size_of::<Size>());
            memcpy(
                data.cast(),
                (*change).data.msg.prefix as *const c_void,
                prefix_size,
            );
            data = data.add(prefix_size);

            /* write the message including the size */
            memcpy(
                data.cast(),
                (&raw const (*change).data.msg.message_size).cast(),
                size_of::<Size>(),
            );
            data = data.add(size_of::<Size>());
            memcpy(
                data.cast(),
                (*change).data.msg.message as *const c_void,
                (*change).data.msg.message_size,
            );
            #[allow(unused_assignments)]
            {
                data = data.add((*change).data.msg.message_size);
            }
        }
        REORDER_BUFFER_CHANGE_INVALIDATION => {
            let mut data: *mut c_char;
            /* (the uint32 count is converted to size_t) */
            let inval_size: Size = size_of::<SharedInvalidationMessage>()
                .wrapping_mul((*change).data.inval.ninvalidations as Size);

            sz = sz.wrapping_add(inval_size);

            ReorderBufferSerializeReserve(rb, sz);
            data = (*rb).outbuf.add(size_of::<ReorderBufferDiskChange>());

            /* might have been reallocated above */
            ondisk = (*rb).outbuf as *mut ReorderBufferDiskChange;
            memcpy(
                data.cast(),
                (*change).data.inval.invalidations as *const c_void,
                inval_size,
            );
            #[allow(unused_assignments)]
            {
                data = data.add(inval_size);
            }
        }
        REORDER_BUFFER_CHANGE_INTERNAL_SNAPSHOT => {
            let snap: Snapshot;
            let mut data: *mut c_char;

            snap = (*change).data.snapshot;

            /* (xcnt, a uint32, and subxcnt, an int32, are converted to size_t) */
            sz = sz.wrapping_add(
                size_of::<SnapshotData>()
                    .wrapping_add(size_of::<TransactionId>().wrapping_mul((*snap).xcnt as Size))
                    .wrapping_add(size_of::<TransactionId>().wrapping_mul((*snap).subxcnt as Size)),
            );

            /* make sure we have enough space */
            ReorderBufferSerializeReserve(rb, sz);
            data = (*rb).outbuf.add(size_of::<ReorderBufferDiskChange>());
            /* might have been reallocated above */
            ondisk = (*rb).outbuf as *mut ReorderBufferDiskChange;

            memcpy(
                data.cast(),
                snap as *const c_void,
                size_of::<SnapshotData>(),
            );
            data = data.add(size_of::<SnapshotData>());

            if (*snap).xcnt != 0 {
                memcpy(
                    data.cast(),
                    (*snap).xip as *const c_void,
                    size_of::<TransactionId>().wrapping_mul((*snap).xcnt as Size),
                );
                data = data.add(size_of::<TransactionId>().wrapping_mul((*snap).xcnt as Size));
            }

            if (*snap).subxcnt != 0 {
                memcpy(
                    data.cast(),
                    (*snap).subxip as *const c_void,
                    size_of::<TransactionId>().wrapping_mul((*snap).subxcnt as Size),
                );
                #[allow(unused_assignments)]
                {
                    data =
                        data.add(size_of::<TransactionId>().wrapping_mul((*snap).subxcnt as Size));
                }
            }
        }
        REORDER_BUFFER_CHANGE_TRUNCATE => {
            let size: Size;
            let mut data: *mut c_char;

            /* account for the OIDs of truncated relations */
            size = size_of::<Oid>().wrapping_mul((*change).data.truncate.nrelids);
            sz = sz.wrapping_add(size);

            /* make sure we have enough space */
            ReorderBufferSerializeReserve(rb, sz);

            data = (*rb).outbuf.add(size_of::<ReorderBufferDiskChange>());
            /* might have been reallocated above */
            ondisk = (*rb).outbuf as *mut ReorderBufferDiskChange;

            memcpy(
                data.cast(),
                (*change).data.truncate.relids as *const c_void,
                size,
            );
            #[allow(unused_assignments)]
            {
                data = data.add(size);
            }
        }
        REORDER_BUFFER_CHANGE_INTERNAL_SPEC_CONFIRM
        | REORDER_BUFFER_CHANGE_INTERNAL_SPEC_ABORT
        | REORDER_BUFFER_CHANGE_INTERNAL_COMMAND_ID
        | REORDER_BUFFER_CHANGE_INTERNAL_TUPLECID => {
            /* ReorderBufferChange contains everything important */
        }
        /* the C's switch has no default: any other value does nothing */
        _ => {}
    }

    (*ondisk).size = sz;

    *errno() = 0;
    pgstat_report_wait_start(WAIT_EVENT_REORDER_BUFFER_WRITE as uint32);
    /* (the ssize_t result is converted to size_t for the comparison) */
    if write(fd, (*rb).outbuf as *const c_void, (*ondisk).size) as usize != (*ondisk).size {
        let save_errno: c_int = *errno();

        CloseTransientFile(fd);

        /* if write didn't set errno, assume problem is no disk space */
        *errno() = if save_errno != 0 { save_errno } else { ENOSPC };
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not write to data file for XID %u: %m", (*txn).xid)
        );
    }
    pgstat_report_wait_end();

    /*
     * Keep the transaction's final_lsn up to date with each change we send to
     * disk, so that ReorderBufferRestoreCleanup works correctly.  (We used to
     * only do this on commit and abort records, but that doesn't work if a
     * system crash leaves a transaction without its abort record).
     *
     * Make sure not to move it backwards.
     */
    if (*txn).final_lsn < (*change).lsn {
        (*txn).final_lsn = (*change).lsn;
    }

    Assert!((*ondisk).change.action == (*change).action);
}

/* Returns true, if the output plugin supports streaming, false, otherwise. */
#[inline]
unsafe fn ReorderBufferCanStream(rb: *mut ReorderBuffer) -> bool {
    let ctx: *mut LogicalDecodingContext = (*rb).private_data as *mut LogicalDecodingContext;

    (*ctx).streaming
}

/* Returns true, if the streaming can be started now, false, otherwise. */
#[inline]
unsafe fn ReorderBufferCanStartStreaming(rb: *mut ReorderBuffer) -> bool {
    let ctx: *mut LogicalDecodingContext = (*rb).private_data as *mut LogicalDecodingContext;
    let builder: *mut SnapBuild = (*ctx).snapshot_builder;

    /* We can't start streaming unless a consistent state is reached. */
    if SnapBuildCurrentState(builder) < SNAPBUILD_CONSISTENT {
        return false;
    }

    /*
     * We can't start streaming immediately even if the streaming is enabled
     * because we previously decoded this transaction and now just are
     * restarting.
     */
    if ReorderBufferCanStream(rb) && !SnapBuildXactNeedsSkip(builder, (*(*ctx).reader).ReadRecPtr) {
        return true;
    }

    false
}

/*
 * Send data of a large transaction (and its subtransactions) to the
 * output plugin, but using the stream API.
 */
unsafe fn ReorderBufferStreamTXN(rb: *mut ReorderBuffer, txn: *mut ReorderBufferTXN) {
    let snapshot_now: Snapshot;
    let command_id: CommandId;
    let stream_bytes: Size;
    let txn_is_streamed: bool;

    /* We can never reach here for a subtransaction. */
    Assert!(rbtxn_is_toptxn(txn));

    /*
     * We can't make any assumptions about base snapshot here, similar to what
     * ReorderBufferCommit() does. That relies on base_snapshot getting
     * transferred from subxact in ReorderBufferCommitChild(), but that was
     * not yet called as the transaction is in-progress.
     *
     * So just walk the subxacts and use the same logic here. But we only need
     * to do that once, when the transaction is streamed for the first time.
     * After that we need to reuse the snapshot from the previous run.
     *
     * Unlike DecodeCommit which adds xids of all the subtransactions in
     * snapshot's xip array via SnapBuildCommitTxn, we can't do that here but
     * we do add them to subxip array instead via ReorderBufferCopySnap. This
     * allows the catalog changes made in subtransactions decoded till now to
     * be visible.
     */
    if (*txn).snapshot_now.is_null() {
        /* uninitialized in the C; dlist_foreach sets both fields */
        let mut subxact_i: dlist_iter = zeroed();

        /* make sure this transaction is streamed for the first time */
        Assert!(!rbtxn_is_streamed(txn));

        /* at the beginning we should have invalid command ID */
        Assert!((*txn).command_id == InvalidCommandId);

        dlist_foreach!(subxact_i, &raw mut (*txn).subtxns, {
            let subtxn: *mut ReorderBufferTXN;

            subtxn = dlist_container!(ReorderBufferTXN, node, subxact_i.cur);
            ReorderBufferTransferSnapToParent(txn, subtxn);
        });

        /*
         * If this transaction has no snapshot, it didn't make any changes to
         * the database till now, so there's nothing to decode.
         */
        if (*txn).base_snapshot.is_null() {
            Assert!((*txn).ninvalidations == 0);
            return;
        }

        command_id = FirstCommandId;
        snapshot_now = ReorderBufferCopySnap(rb, (*txn).base_snapshot, txn, command_id);
    } else {
        /* the transaction must have been already streamed */
        Assert!(rbtxn_is_streamed(txn));

        /*
         * Nah, we already have snapshot from the previous streaming run. We
         * assume new subxacts can't move the LSN backwards, and so can't beat
         * the LSN condition in the previous branch (so no need to walk
         * through subxacts again). In fact, we must not do that as we may be
         * using snapshot half-way through the subxact.
         */
        command_id = (*txn).command_id;

        /*
         * We can't use txn->snapshot_now directly because after the last
         * streaming run, we might have got some new sub-transactions. So we
         * need to add them to the snapshot.
         */
        snapshot_now = ReorderBufferCopySnap(rb, (*txn).snapshot_now, txn, command_id);

        /* Free the previously copied snapshot. */
        Assert!((*(*txn).snapshot_now).copied);
        ReorderBufferFreeSnap(rb, (*txn).snapshot_now);
        (*txn).snapshot_now = null_mut();
    }

    /*
     * Remember this information to be used later to update stats. We can't
     * update the stats here as an error while processing the changes would
     * lead to the accumulation of stats even though we haven't streamed all
     * the changes.
     */
    txn_is_streamed = rbtxn_is_streamed(txn);
    stream_bytes = (*txn).total_size;

    /* Process and send the changes to output plugin. */
    ReorderBufferProcessTXN(
        rb,
        txn,
        InvalidXLogRecPtr as XLogRecPtr,
        snapshot_now,
        command_id,
        true,
    );

    (*rb).streamCount = (*rb).streamCount.wrapping_add(1);
    /* int64 += Size: computed in uint64 */
    (*rb).streamBytes = ((*rb).streamBytes as uint64).wrapping_add(stream_bytes as uint64) as int64;

    /* Don't consider already streamed transaction. */
    (*rb).streamTxns = (*rb)
        .streamTxns
        .wrapping_add(if txn_is_streamed { 0 } else { 1 });

    /* update the decoding stats */
    UpdateDecodingStats((*rb).private_data as *mut LogicalDecodingContext);

    Assert!(dlist_is_empty(&raw const (*txn).changes));
    Assert!((*txn).nentries == 0);
    Assert!((*txn).nentries_mem == 0);
}

/*
 * Size of a change in memory.
 */
unsafe fn ReorderBufferChangeSize(change: *mut ReorderBufferChange) -> Size {
    let mut sz: Size = size_of::<ReorderBufferChange>();

    match (*change).action {
        /* fall through these, they're all similar enough */
        REORDER_BUFFER_CHANGE_INSERT
        | REORDER_BUFFER_CHANGE_UPDATE
        | REORDER_BUFFER_CHANGE_DELETE
        | REORDER_BUFFER_CHANGE_INTERNAL_SPEC_INSERT => {
            let oldtup: HeapTuple;
            let newtup: HeapTuple;
            #[allow(unused_assignments)]
            let mut oldlen: Size = 0;
            #[allow(unused_assignments)]
            let mut newlen: Size = 0;

            oldtup = (*change).data.tp.oldtuple;
            newtup = (*change).data.tp.newtuple;

            if !oldtup.is_null() {
                sz = sz.wrapping_add(size_of::<HeapTupleData>());
                oldlen = (*oldtup).t_len as Size;
                sz = sz.wrapping_add(oldlen);
            }

            if !newtup.is_null() {
                sz = sz.wrapping_add(size_of::<HeapTupleData>());
                newlen = (*newtup).t_len as Size;
                sz = sz.wrapping_add(newlen);
            }
        }
        REORDER_BUFFER_CHANGE_MESSAGE => {
            let prefix_size: Size = strlen((*change).data.msg.prefix).wrapping_add(1);

            sz = sz.wrapping_add(
                prefix_size
                    .wrapping_add((*change).data.msg.message_size)
                    .wrapping_add(size_of::<Size>())
                    .wrapping_add(size_of::<Size>()),
            );
        }
        REORDER_BUFFER_CHANGE_INVALIDATION => {
            /* (the uint32 count is converted to size_t) */
            sz = sz.wrapping_add(
                size_of::<SharedInvalidationMessage>()
                    .wrapping_mul((*change).data.inval.ninvalidations as Size),
            );
        }
        REORDER_BUFFER_CHANGE_INTERNAL_SNAPSHOT => {
            let snap: Snapshot;

            snap = (*change).data.snapshot;

            /* (xcnt, a uint32, and subxcnt, an int32, are converted to size_t) */
            sz = sz.wrapping_add(
                size_of::<SnapshotData>()
                    .wrapping_add(size_of::<TransactionId>().wrapping_mul((*snap).xcnt as Size))
                    .wrapping_add(size_of::<TransactionId>().wrapping_mul((*snap).subxcnt as Size)),
            );
        }
        REORDER_BUFFER_CHANGE_TRUNCATE => {
            sz = sz.wrapping_add(size_of::<Oid>().wrapping_mul((*change).data.truncate.nrelids));
        }
        REORDER_BUFFER_CHANGE_INTERNAL_SPEC_CONFIRM
        | REORDER_BUFFER_CHANGE_INTERNAL_SPEC_ABORT
        | REORDER_BUFFER_CHANGE_INTERNAL_COMMAND_ID
        | REORDER_BUFFER_CHANGE_INTERNAL_TUPLECID => {
            /* ReorderBufferChange contains everything important */
        }
        /* the C's switch has no default: any other value does nothing */
        _ => {}
    }

    sz
}

/*
 * Restore a number of changes spilled to disk back into memory.
 */
unsafe fn ReorderBufferRestoreChanges(
    rb: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
    file: *mut TXNEntryFile,
    segno: *mut XLogSegNo,
) -> Size {
    pg_func!(ReorderBufferRestoreChanges);

    let mut restored: Size = 0;
    /* uninitialized in the C; XLByteToSeg sets it */
    let mut last_segno: XLogSegNo = 0;
    /* uninitialized in the C; dlist_foreach_modify sets its fields */
    let mut cleanup_iter: dlist_mutable_iter = zeroed();
    let fd: *mut File = &raw mut (*file).vfd;

    Assert!(XLogRecPtrIsValid((*txn).first_lsn));
    Assert!(XLogRecPtrIsValid((*txn).final_lsn));

    /* free current entries, so we have memory for more */
    dlist_foreach_modify!(cleanup_iter, &raw mut (*txn).changes, {
        let cleanup: *mut ReorderBufferChange =
            dlist_container!(ReorderBufferChange, node, cleanup_iter.cur);

        dlist_delete(&raw mut (*cleanup).node);
        ReorderBufferFreeChange(rb, cleanup, true);
    });
    (*txn).nentries_mem = 0;
    Assert!(dlist_is_empty(&raw const (*txn).changes));

    XLByteToSeg((*txn).final_lsn, &raw mut last_segno, wal_segment_size);

    while restored < max_changes_in_memory && *segno <= last_segno {
        let mut readBytes: c_int;
        let mut ondisk: *mut ReorderBufferDiskChange;

        CHECK_FOR_INTERRUPTS();

        if *fd == -1 {
            /* uninitialized in the C; ReorderBufferSerializedPath fills it */
            let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

            /* first time in */
            if *segno == 0 {
                XLByteToSeg((*txn).first_lsn, segno, wal_segment_size);
            }

            Assert!(*segno != 0 || dlist_is_empty(&raw const (*txn).changes));

            /*
             * No need to care about TLIs here, only used during a single run,
             * so each LSN only maps to a specific WAL record.
             */
            ReorderBufferSerializedPath(path.as_mut_ptr(), MyReplicationSlot, (*txn).xid, *segno);

            *fd = PathNameOpenFile(path.as_ptr(), O_RDONLY | PG_BINARY);

            /* No harm in resetting the offset even in case of failure */
            (*file).curOffset = 0;

            if *fd < 0 && *errno() == ENOENT {
                *fd = -1;
                *segno = (*segno).wrapping_add(1);
                continue;
            } else if *fd < 0 {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!("could not open file \"%s\": %m", path.as_ptr())
                );
            }
        }

        /*
         * Read the statically sized part of a change which has information
         * about the total size. If we couldn't read a record, we're at the
         * end of this file.
         */
        ReorderBufferSerializeReserve(rb, size_of::<ReorderBufferDiskChange>());
        /* (the ssize_t result is converted to int) */
        readBytes = FileRead(
            (*file).vfd,
            (*rb).outbuf.cast(),
            size_of::<ReorderBufferDiskChange>(),
            (*file).curOffset,
            WAIT_EVENT_REORDER_BUFFER_READ as uint32,
        ) as c_int;

        /* eof */
        if readBytes == 0 {
            FileClose(*fd);
            *fd = -1;
            *segno = (*segno).wrapping_add(1);
            continue;
        } else if readBytes < 0 {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not read from reorderbuffer spill file: %m")
            );
        } else if readBytes as Size != size_of::<ReorderBufferDiskChange>() {
            /* (readBytes != sizeof(...): the int is converted to size_t) */
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!(
                    "could not read from reorderbuffer spill file: read %d instead of %u bytes",
                    readBytes,
                    size_of::<ReorderBufferDiskChange>() as uint32
                )
            );
        }

        /* (off_t += int) */
        (*file).curOffset = (*file).curOffset.wrapping_add(readBytes as off_t);

        ondisk = (*rb).outbuf as *mut ReorderBufferDiskChange;

        ReorderBufferSerializeReserve(
            rb,
            size_of::<ReorderBufferDiskChange>().wrapping_add((*ondisk).size),
        );
        ondisk = (*rb).outbuf as *mut ReorderBufferDiskChange;

        readBytes = FileRead(
            (*file).vfd,
            (*rb)
                .outbuf
                .add(size_of::<ReorderBufferDiskChange>())
                .cast(),
            (*ondisk)
                .size
                .wrapping_sub(size_of::<ReorderBufferDiskChange>()),
            (*file).curOffset,
            WAIT_EVENT_REORDER_BUFFER_READ as uint32,
        ) as c_int;

        if readBytes < 0 {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not read from reorderbuffer spill file: %m")
            );
        } else if readBytes as Size
            != (*ondisk)
                .size
                .wrapping_sub(size_of::<ReorderBufferDiskChange>())
        {
            /* (readBytes != ...: the int is converted to size_t) */
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!(
                    "could not read from reorderbuffer spill file: read %d instead of %u bytes",
                    readBytes,
                    (*ondisk)
                        .size
                        .wrapping_sub(size_of::<ReorderBufferDiskChange>())
                        as uint32
                )
            );
        }

        /* (off_t += int) */
        (*file).curOffset = (*file).curOffset.wrapping_add(readBytes as off_t);

        /*
         * ok, read a full change from disk, now restore it into proper
         * in-memory format
         */
        ReorderBufferRestoreChange(rb, txn, (*rb).outbuf);
        restored += 1;
    }

    restored
}

/*
 * Convert change from its on-disk format to in-memory format and queue it onto
 * the TXN's ->changes list.
 *
 * Note: although "data" is declared char*, at entry it points to a
 * maxalign'd buffer, making it safe in most of this function to assume
 * that the pointed-to data is suitably aligned for direct access.
 */
unsafe fn ReorderBufferRestoreChange(
    rb: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
    mut data: *mut c_char,
) {
    let ondisk: *mut ReorderBufferDiskChange;
    let change: *mut ReorderBufferChange;

    ondisk = data as *mut ReorderBufferDiskChange;

    change = ReorderBufferAllocChange(rb);

    /* copy static part */
    memcpy(
        change.cast(),
        (&raw const (*ondisk).change).cast(),
        size_of::<ReorderBufferChange>(),
    );

    data = data.add(size_of::<ReorderBufferDiskChange>());

    /* restore individual stuff */
    match (*change).action {
        /* fall through these, they're all similar enough */
        REORDER_BUFFER_CHANGE_INSERT
        | REORDER_BUFFER_CHANGE_UPDATE
        | REORDER_BUFFER_CHANGE_DELETE
        | REORDER_BUFFER_CHANGE_INTERNAL_SPEC_INSERT => {
            if !(*change).data.tp.oldtuple.is_null() {
                let tuplelen: uint32 = (*(data as HeapTuple)).t_len;

                /* (uint32 - size_t: computed in size_t) */
                (*change).data.tp.oldtuple = ReorderBufferAllocTupleBuf(
                    rb,
                    (tuplelen as Size).wrapping_sub(SizeofHeapTupleHeader),
                );

                /* restore ->tuple */
                memcpy(
                    (*change).data.tp.oldtuple.cast(),
                    data as *const c_void,
                    size_of::<HeapTupleData>(),
                );
                data = data.add(size_of::<HeapTupleData>());

                /* reset t_data pointer into the new tuplebuf */
                (*(*change).data.tp.oldtuple).t_data = (*change)
                    .data
                    .tp
                    .oldtuple
                    .cast::<c_char>()
                    .add(HEAPTUPLESIZE)
                    as HeapTupleHeader;

                /* restore tuple data itself */
                memcpy(
                    (*(*change).data.tp.oldtuple).t_data.cast(),
                    data as *const c_void,
                    tuplelen as usize,
                );
                data = data.add(tuplelen as usize);
            }

            if !(*change).data.tp.newtuple.is_null() {
                /* here, data might not be suitably aligned! */
                /* uninitialized in the C; the memcpy below fills it */
                let mut tuplelen: uint32 = 0;

                memcpy(
                    (&raw mut tuplelen).cast(),
                    data.add(offset_of!(HeapTupleData, t_len)) as *const c_void,
                    size_of::<uint32>(),
                );

                /* (uint32 - size_t: computed in size_t) */
                (*change).data.tp.newtuple = ReorderBufferAllocTupleBuf(
                    rb,
                    (tuplelen as Size).wrapping_sub(SizeofHeapTupleHeader),
                );

                /* restore ->tuple */
                memcpy(
                    (*change).data.tp.newtuple.cast(),
                    data as *const c_void,
                    size_of::<HeapTupleData>(),
                );
                data = data.add(size_of::<HeapTupleData>());

                /* reset t_data pointer into the new tuplebuf */
                (*(*change).data.tp.newtuple).t_data = (*change)
                    .data
                    .tp
                    .newtuple
                    .cast::<c_char>()
                    .add(HEAPTUPLESIZE)
                    as HeapTupleHeader;

                /* restore tuple data itself */
                memcpy(
                    (*(*change).data.tp.newtuple).t_data.cast(),
                    data as *const c_void,
                    tuplelen as usize,
                );
                #[allow(unused_assignments)]
                {
                    data = data.add(tuplelen as usize);
                }
            }
        }
        REORDER_BUFFER_CHANGE_MESSAGE => {
            /* uninitialized in the C; the memcpy below fills it */
            let mut prefix_size: Size = 0;

            /* read prefix */
            memcpy(
                (&raw mut prefix_size).cast(),
                data as *const c_void,
                size_of::<Size>(),
            );
            data = data.add(size_of::<Size>());
            (*change).data.msg.prefix =
                MemoryContextAlloc((*rb).context, prefix_size) as *mut c_char;
            memcpy(
                (*change).data.msg.prefix.cast(),
                data as *const c_void,
                prefix_size,
            );
            Assert!(*(*change).data.msg.prefix.add(prefix_size.wrapping_sub(1)) == b'\0' as c_char);
            data = data.add(prefix_size);

            /* read the message */
            memcpy(
                (&raw mut (*change).data.msg.message_size).cast(),
                data as *const c_void,
                size_of::<Size>(),
            );
            data = data.add(size_of::<Size>());
            (*change).data.msg.message =
                MemoryContextAlloc((*rb).context, (*change).data.msg.message_size) as *mut c_char;
            memcpy(
                (*change).data.msg.message.cast(),
                data as *const c_void,
                (*change).data.msg.message_size,
            );
            #[allow(unused_assignments)]
            {
                data = data.add((*change).data.msg.message_size);
            }
        }
        REORDER_BUFFER_CHANGE_INVALIDATION => {
            /* (the uint32 count is converted to size_t) */
            let inval_size: Size = size_of::<SharedInvalidationMessage>()
                .wrapping_mul((*change).data.inval.ninvalidations as Size);

            (*change).data.inval.invalidations =
                MemoryContextAlloc((*rb).context, inval_size) as *mut SharedInvalidationMessage;

            /* read the message */
            memcpy(
                (*change).data.inval.invalidations.cast(),
                data as *const c_void,
                inval_size,
            );
        }
        REORDER_BUFFER_CHANGE_INTERNAL_SNAPSHOT => {
            let oldsnap: Snapshot;
            let newsnap: Snapshot;
            let size: Size;

            oldsnap = data as Snapshot;

            /*
             * (xcnt, a uint32, is converted to size_t; subxcnt + 0, an int,
             * is converted to size_t)
             */
            size = size_of::<SnapshotData>()
                .wrapping_add(size_of::<TransactionId>().wrapping_mul((*oldsnap).xcnt as Size))
                .wrapping_add(
                    size_of::<TransactionId>()
                        .wrapping_mul(((*oldsnap).subxcnt.wrapping_add(0)) as Size),
                );

            (*change).data.snapshot = MemoryContextAllocZero((*rb).context, size) as Snapshot;

            newsnap = (*change).data.snapshot;

            memcpy(newsnap.cast(), data as *const c_void, size);
            (*newsnap).xip =
                (newsnap as *mut c_char).add(size_of::<SnapshotData>()) as *mut TransactionId;
            (*newsnap).subxip = (*newsnap).xip.add((*newsnap).xcnt as usize);
            (*newsnap).copied = true;
        }
        /* the base struct contains all the data, easy peasy */
        REORDER_BUFFER_CHANGE_TRUNCATE => {
            let relids: *mut Oid;

            /* (the Size count is converted to the int parameter) */
            relids = ReorderBufferAllocRelids(rb, (*change).data.truncate.nrelids as c_int);
            memcpy(
                relids.cast(),
                data as *const c_void,
                (*change)
                    .data
                    .truncate
                    .nrelids
                    .wrapping_mul(size_of::<Oid>()),
            );
            (*change).data.truncate.relids = relids;
        }
        REORDER_BUFFER_CHANGE_INTERNAL_SPEC_CONFIRM
        | REORDER_BUFFER_CHANGE_INTERNAL_SPEC_ABORT
        | REORDER_BUFFER_CHANGE_INTERNAL_COMMAND_ID
        | REORDER_BUFFER_CHANGE_INTERNAL_TUPLECID => {}
        /* the C's switch has no default: any other value does nothing */
        _ => {}
    }

    dlist_push_tail(&raw mut (*txn).changes, &raw mut (*change).node);
    (*txn).nentries_mem = (*txn).nentries_mem.wrapping_add(1);

    /*
     * Update memory accounting for the restored change.  We need to do this
     * although we don't check the memory limit when restoring the changes in
     * this branch (we only do that when initially queueing the changes after
     * decoding), because we will release the changes later, and that will
     * update the accounting too (subtracting the size from the counters). And
     * we don't want to underflow there.
     */
    ReorderBufferChangeMemoryUpdate(
        rb,
        change,
        null_mut(),
        true,
        ReorderBufferChangeSize(change),
    );
}

/*
 * Remove all on-disk stored for the passed in transaction.
 */
#[allow(unused_variables)] /* rb is unused, as in the C */
unsafe fn ReorderBufferRestoreCleanup(rb: *mut ReorderBuffer, txn: *mut ReorderBufferTXN) {
    pg_func!(ReorderBufferRestoreCleanup);

    /* uninitialized in the C; XLByteToSeg sets each */
    let mut first: XLogSegNo = 0;
    let mut cur: XLogSegNo;
    let mut last: XLogSegNo = 0;

    Assert!(XLogRecPtrIsValid((*txn).first_lsn));
    Assert!(XLogRecPtrIsValid((*txn).final_lsn));

    XLByteToSeg((*txn).first_lsn, &raw mut first, wal_segment_size);
    XLByteToSeg((*txn).final_lsn, &raw mut last, wal_segment_size);

    /* iterate over all possible filenames, and delete them */
    cur = first;
    while cur <= last {
        /* uninitialized in the C; ReorderBufferSerializedPath fills it */
        let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

        ReorderBufferSerializedPath(path.as_mut_ptr(), MyReplicationSlot, (*txn).xid, cur);
        if unlink(path.as_ptr()) != 0 && *errno() != ENOENT {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not remove file \"%s\": %m", path.as_ptr())
            );
        }
        cur = cur.wrapping_add(1);
    }
}

/*
 * Remove any leftover serialized reorder buffers from a slot directory after a
 * prior crash or decoding session exit.
 */
unsafe fn ReorderBufferCleanupSerializedTXNs(slotname: *const c_char) {
    pg_func!(ReorderBufferCleanupSerializedTXNs);

    let spill_dir: *mut DIR;
    let mut spill_de: *mut dirent;
    /* uninitialized in the C; lstat fills it */
    let mut statbuf: stat = zeroed();
    /* char path[MAXPGPATH * 2 + sizeof(PG_REPLSLOT_DIR)]; uninitialized in the C */
    let mut path: [c_char; MAXPGPATH as usize * 2 + PG_REPLSLOT_DIR.to_bytes_with_nul().len()] =
        [0; MAXPGPATH as usize * 2 + PG_REPLSLOT_DIR.to_bytes_with_nul().len()];

    sprintf!(
        path.as_mut_ptr(),
        "%s/%s",
        PG_REPLSLOT_DIR.as_ptr(),
        slotname
    );

    /* we're only handling directories here, skip if it's not ours */
    if lstat(path.as_ptr(), &raw mut statbuf) == 0 && S_ISDIR(statbuf.st_mode) == 0 {
        return;
    }

    spill_dir = AllocateDir(path.as_ptr());
    loop {
        spill_de = ReadDirExtended(spill_dir, path.as_ptr(), INFO);
        if spill_de.is_null() {
            break;
        }
        /* only look at names that can be ours */
        if strncmp((*spill_de).d_name.as_ptr(), c"xid".as_ptr(), 3) == 0 {
            snprintf!(
                path.as_mut_ptr(),
                size_of_val(&path),
                "%s/%s/%s",
                PG_REPLSLOT_DIR.as_ptr(),
                slotname,
                (*spill_de).d_name.as_ptr()
            );

            if unlink(path.as_ptr()) != 0 {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!(
                        "could not remove file \"%s\" during removal of %s/%s/xid*: %m",
                        path.as_ptr(),
                        PG_REPLSLOT_DIR.as_ptr(),
                        slotname
                    )
                );
            }
        }
    }
    FreeDir(spill_dir);
}

/*
 * Given a replication slot, transaction ID and segment number, fill in the
 * corresponding spill file into 'path', which is a caller-owned buffer of size
 * at least MAXPGPATH.
 */
#[allow(unused_variables)] /* slot is unused, as in the C */
unsafe fn ReorderBufferSerializedPath(
    path: *mut c_char,
    slot: *mut ReplicationSlot,
    xid: TransactionId,
    segno: XLogSegNo,
) {
    /* uninitialized in the C; XLogSegNoOffsetToRecPtr sets it */
    let mut recptr: XLogRecPtr = 0;

    XLogSegNoOffsetToRecPtr(segno, 0, wal_segment_size, &raw mut recptr);

    snprintf!(
        path,
        MAXPGPATH as usize,
        "%s/%s/xid-%u-lsn-%X-%X.spill",
        PG_REPLSLOT_DIR.as_ptr(),
        NameStr(&raw const (*MyReplicationSlot).data.name),
        xid,
        /* LSN_FORMAT_ARGS(recptr) */
        (recptr >> 32) as uint32,
        recptr as uint32
    );
}

/*
 * Delete all data spilled to disk after we've restarted/crashed. It will be
 * recreated when the respective slots are reused.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StartupReorderBuffer() {
    let logical_dir: *mut DIR;
    let mut logical_de: *mut dirent;

    logical_dir = AllocateDir(PG_REPLSLOT_DIR.as_ptr());
    loop {
        logical_de = ReadDir(logical_dir, PG_REPLSLOT_DIR.as_ptr());
        if logical_de.is_null() {
            break;
        }
        if strcmp((*logical_de).d_name.as_ptr(), c".".as_ptr()) == 0
            || strcmp((*logical_de).d_name.as_ptr(), c"..".as_ptr()) == 0
        {
            continue;
        }

        /* if it cannot be a slot, skip the directory */
        if !ReplicationSlotValidateName((*logical_de).d_name.as_ptr(), true, DEBUG2) {
            continue;
        }

        /*
         * ok, has to be a surviving logical slot, iterate and delete
         * everything starting with xid-*
         */
        ReorderBufferCleanupSerializedTXNs((*logical_de).d_name.as_ptr());
    }
    FreeDir(logical_dir);
}

/* ---------------------------------------
 * toast reassembly support
 * ---------------------------------------
 */

/*
 * Initialize per tuple toast reconstruction support.
 */
unsafe fn ReorderBufferToastInitHash(rb: *mut ReorderBuffer, txn: *mut ReorderBufferTXN) {
    /* uninitialized in the C; hash_create reads only the fields set below */
    let mut hash_ctl: HASHCTL = zeroed();

    Assert!((*txn).toast_hash.is_null());

    hash_ctl.keysize = size_of::<Oid>();
    hash_ctl.entrysize = size_of::<ReorderBufferToastEnt>();
    hash_ctl.hcxt = (*rb).context;
    (*txn).toast_hash = hash_create(
        c"ReorderBufferToastHash".as_ptr(),
        5,
        &raw const hash_ctl,
        HASH_ELEM | HASH_BLOBS | HASH_CONTEXT,
    );
}

/*
 * Per toast-chunk handling for toast reconstruction
 *
 * Appends a toast chunk so we can reconstruct it when the tuple "owning" the
 * toasted Datum comes along.
 */
unsafe fn ReorderBufferToastAppendChunk(
    rb: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
    relation: Relation,
    change: *mut ReorderBufferChange,
) {
    pg_func!(ReorderBufferToastAppendChunk);

    let ent: *mut ReorderBufferToastEnt;
    let newtup: HeapTuple;
    /* uninitialized in the C; hash_search sets it */
    let mut found: bool = false;
    let chunksize: int32;
    /* uninitialized in the C; fastgetattr sets it */
    let mut isnull: bool = false;
    let chunk: Pointer;
    let desc: TupleDesc = RelationGetDescr(relation);
    let chunk_id: Oid;
    let chunk_seq: int32;

    if (*txn).toast_hash.is_null() {
        ReorderBufferToastInitHash(rb, txn);
    }

    Assert!(IsToastRelation(relation));

    newtup = (*change).data.tp.newtuple;
    chunk_id = DatumGetObjectId(fastgetattr(newtup, 1, desc, &raw mut isnull));
    Assert!(!isnull);
    chunk_seq = DatumGetInt32(fastgetattr(newtup, 2, desc, &raw mut isnull));
    Assert!(!isnull);

    ent = hash_search(
        (*txn).toast_hash,
        (&raw const chunk_id).cast(),
        HASH_ENTER,
        &raw mut found,
    ) as *mut ReorderBufferToastEnt;

    if !found {
        Assert!((*ent).chunk_id == chunk_id);
        (*ent).num_chunks = 0;
        (*ent).last_chunk_seq = 0;
        (*ent).size = 0;
        (*ent).reconstructed = null_mut();
        dlist_init(&raw mut (*ent).chunks);

        if chunk_seq != 0 {
            elog!(
                ERROR,
                "got sequence entry %d for toast chunk %u instead of seq 0",
                chunk_seq,
                chunk_id
            );
        }
    } else if found && chunk_seq != (*ent).last_chunk_seq.wrapping_add(1) {
        elog!(
            ERROR,
            "got sequence entry %d for toast chunk %u instead of seq %d",
            chunk_seq,
            chunk_id,
            (*ent).last_chunk_seq.wrapping_add(1)
        );
    }

    chunk = DatumGetPointer(fastgetattr(newtup, 3, desc, &raw mut isnull));
    Assert!(!isnull);

    /* calculate size so we can allocate the right size at once later */
    /* (Size - int converted to size_t, then converted to the int32) */
    if !VARATT_IS_EXTENDED(chunk) {
        chunksize = VARSIZE(chunk).wrapping_sub(VARHDRSZ as Size) as int32;
    } else if VARATT_IS_SHORT(chunk) {
        /* could happen due to heap_form_tuple doing its thing */
        chunksize = VARSIZE_SHORT(chunk).wrapping_sub(VARHDRSZ_SHORT) as int32;
    } else {
        elog!(ERROR, "unexpected type of toast chunk");
    }

    /* (Size += int32: the int32 is converted to size_t) */
    (*ent).size = (*ent).size.wrapping_add(chunksize as Size);
    (*ent).last_chunk_seq = chunk_seq;
    (*ent).num_chunks = (*ent).num_chunks.wrapping_add(1);
    dlist_push_tail(&raw mut (*ent).chunks, &raw mut (*change).node);
}

/*
 * Rejigger change->newtuple to point to in-memory toast tuples instead of
 * on-disk toast tuples that may no longer exist (think DROP TABLE or VACUUM).
 *
 * We cannot replace unchanged toast tuples though, so those will still point
 * to on-disk toast data.
 *
 * While updating the existing change with detoasted tuple data, we need to
 * update the memory accounting info, because the change size will differ.
 * Otherwise the accounting may get out of sync, triggering serialization
 * at unexpected times.
 *
 * We simply subtract size of the change before rejiggering the tuple, and
 * then add the new size. This makes it look like the change was removed
 * and then added back, except it only tweaks the accounting info.
 *
 * In particular it can't trigger serialization, which would be pointless
 * anyway as it happens during commit processing right before handing
 * the change to the output plugin.
 */
unsafe fn ReorderBufferToastReplace(
    rb: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
    relation: Relation,
    change: *mut ReorderBufferChange,
) {
    pg_func!(ReorderBufferToastReplace);

    let desc: TupleDesc;
    let mut natt: c_int;
    let attrs: *mut Datum;
    let isnull: *mut bool;
    let free: *mut bool;
    let tmphtup: HeapTuple;
    let toast_rel: Relation;
    let toast_desc: TupleDesc;
    let oldcontext: MemoryContext;
    let newtup: HeapTuple;
    let old_size: Size;

    /* no toast tuples changed */
    if (*txn).toast_hash.is_null() {
        return;
    }

    /*
     * We're going to modify the size of the change. So, to make sure the
     * accounting is correct we record the current change size and then after
     * re-computing the change we'll subtract the recorded size and then
     * re-add the new change size at the end. We don't immediately subtract
     * the old size because if there is any error before we add the new size,
     * we will release the changes and that will update the accounting info
     * (subtracting the size from the counters). And we don't want to
     * underflow there.
     */
    old_size = ReorderBufferChangeSize(change);

    oldcontext = MemoryContextSwitchTo((*rb).context);

    /* we should only have toast tuples in an INSERT or UPDATE */
    Assert!(!(*change).data.tp.newtuple.is_null());

    desc = RelationGetDescr(relation);

    toast_rel = RelationIdGetRelation((*(*relation).rd_rel).reltoastrelid);
    if !RelationIsValid(toast_rel) {
        elog!(
            ERROR,
            "could not open toast relation with OID %u (base relation \"%s\")",
            (*(*relation).rd_rel).reltoastrelid,
            RelationGetRelationName(relation)
        );
    }

    toast_desc = RelationGetDescr(toast_rel);

    /* should we allocate from stack instead? */
    /* (natts, an int, is converted to size_t) */
    attrs = palloc0_array::<Datum>((*desc).natts as Size);
    isnull = palloc0_array::<bool>((*desc).natts as Size);
    free = palloc0_array::<bool>((*desc).natts as Size);

    newtup = (*change).data.tp.newtuple;

    heap_deform_tuple(newtup, desc, attrs, isnull);

    natt = 0;
    while natt < (*desc).natts {
        let attr: *mut CompactAttribute = TupleDescCompactAttr(desc, natt);
        let ent: *mut ReorderBufferToastEnt;
        let varlena_pointer: *mut varlena;

        /* va_rawsize is the size of the original datum -- including header */
        /* uninitialized in the C; VARATT_EXTERNAL_GET_POINTER fills it */
        let mut toast_pointer: varatt_external = zeroed();
        /* uninitialized in the C; the memset below clears it */
        let mut redirect_pointer: varatt_indirect = zeroed();
        #[allow(unused_assignments)]
        let mut new_datum: *mut varlena = null_mut();
        let reconstructed: *mut varlena;
        /* uninitialized in the C; dlist_foreach sets both fields */
        let mut it: dlist_iter = zeroed();
        let mut data_done: Size = 0;

        if CompactAttribute::attisdropped_raw(attr) {
            natt += 1;
            continue;
        }

        /* not a varlena datatype */
        if (*attr).attlen != -1 {
            natt += 1;
            continue;
        }

        /* no data */
        if *isnull.offset(natt as isize) {
            natt += 1;
            continue;
        }

        /* ok, we know we have a toast datum */
        varlena_pointer = DatumGetPointer(*attrs.offset(natt as isize)) as *mut varlena;

        /* no need to do anything if the tuple isn't external */
        if !VARATT_IS_EXTERNAL(varlena_pointer) {
            natt += 1;
            continue;
        }

        VARATT_EXTERNAL_GET_POINTER(&raw mut toast_pointer, varlena_pointer);

        /*
         * Check whether the toast tuple changed, replace if so.
         */
        ent = hash_search(
            (*txn).toast_hash,
            (&raw const toast_pointer.va_valueid).cast(),
            HASH_FIND,
            null_mut(),
        ) as *mut ReorderBufferToastEnt;
        if ent.is_null() {
            natt += 1;
            continue;
        }

        new_datum = palloc0(INDIRECT_POINTER_SIZE) as *mut varlena;

        *free.offset(natt as isize) = true;

        /* (va_rawsize, an int32, is converted to size_t) */
        reconstructed = palloc0(toast_pointer.va_rawsize as Size) as *mut varlena;

        (*ent).reconstructed = reconstructed;

        /* stitch toast tuple back together from its parts */
        dlist_foreach!(it, &raw mut (*ent).chunks, {
            /* uninitialized in the C; fastgetattr sets it */
            let mut cisnull: bool = false;
            let cchange: *mut ReorderBufferChange;
            let ctup: HeapTuple;
            let chunk: Pointer;

            cchange = dlist_container!(ReorderBufferChange, node, it.cur);
            ctup = (*cchange).data.tp.newtuple;
            chunk = DatumGetPointer(fastgetattr(ctup, 3, toast_desc, &raw mut cisnull));

            Assert!(!cisnull);
            Assert!(!VARATT_IS_EXTERNAL(chunk));
            Assert!(!VARATT_IS_SHORT(chunk));

            /* (VARSIZE(chunk) - VARHDRSZ: the int is converted to size_t) */
            memcpy(
                VARDATA(reconstructed).add(data_done).cast(),
                VARDATA(chunk) as *const c_void,
                VARSIZE(chunk).wrapping_sub(VARHDRSZ as Size),
            );
            data_done = data_done.wrapping_add(VARSIZE(chunk).wrapping_sub(VARHDRSZ as Size));
        });
        Assert!(data_done == VARATT_EXTERNAL_GET_EXTSIZE(toast_pointer));

        /* make sure its marked as compressed or not */
        /* (data_done + VARHDRSZ: the int is converted to size_t) */
        if VARATT_EXTERNAL_IS_COMPRESSED(toast_pointer) {
            SET_VARSIZE_COMPRESSED(reconstructed, data_done.wrapping_add(VARHDRSZ as Size));
        } else {
            SET_VARSIZE(reconstructed, data_done.wrapping_add(VARHDRSZ as Size));
        }

        memset(
            (&raw mut redirect_pointer).cast(),
            0,
            size_of::<varatt_indirect>(),
        );
        redirect_pointer.pointer = reconstructed;

        SET_VARTAG_EXTERNAL(new_datum, VARTAG_INDIRECT);
        memcpy(
            VARDATA_EXTERNAL(new_datum).cast(),
            (&raw const redirect_pointer).cast(),
            size_of::<varatt_indirect>(),
        );

        *attrs.offset(natt as isize) = PointerGetDatum(new_datum);

        natt += 1;
    }

    /*
     * Build tuple in separate memory & copy tuple back into the tuplebuf
     * passed to the output plugin. We can't directly heap_fill_tuple() into
     * the tuplebuf because attrs[] will point back into the current content.
     */
    tmphtup = heap_form_tuple(desc, attrs, isnull);
    /* (t_len, a uint32, is converted to size_t) */
    Assert!((*newtup).t_len as Size <= MaxHeapTupleSize);
    Assert!((*newtup).t_data == newtup.cast::<c_char>().add(HEAPTUPLESIZE) as HeapTupleHeader);

    memcpy(
        (*newtup).t_data.cast(),
        (*tmphtup).t_data as *const c_void,
        (*tmphtup).t_len as usize,
    );
    (*newtup).t_len = (*tmphtup).t_len;

    /*
     * free resources we won't further need, more persistent stuff will be
     * free'd in ReorderBufferToastReset().
     */
    RelationClose(toast_rel);
    pfree(tmphtup.cast());
    natt = 0;
    while natt < (*desc).natts {
        if *free.offset(natt as isize) {
            pfree(DatumGetPointer(*attrs.offset(natt as isize)));
        }
        natt += 1;
    }
    pfree(attrs.cast());
    pfree(free.cast());
    pfree(isnull.cast());

    MemoryContextSwitchTo(oldcontext);

    /* subtract the old change size */
    ReorderBufferChangeMemoryUpdate(rb, change, null_mut(), false, old_size);
    /* now add the change back, with the correct size */
    ReorderBufferChangeMemoryUpdate(
        rb,
        change,
        null_mut(),
        true,
        ReorderBufferChangeSize(change),
    );
}

/*
 * Free all resources allocated for toast reconstruction.
 */
unsafe fn ReorderBufferToastReset(rb: *mut ReorderBuffer, txn: *mut ReorderBufferTXN) {
    /* uninitialized in the C; hash_seq_init fills it */
    let mut hstat: HASH_SEQ_STATUS = zeroed();
    let mut ent: *mut ReorderBufferToastEnt;

    if (*txn).toast_hash.is_null() {
        return;
    }

    /* sequentially walk over the hash and free everything */
    hash_seq_init(&raw mut hstat, (*txn).toast_hash);
    loop {
        ent = hash_seq_search(&raw mut hstat) as *mut ReorderBufferToastEnt;
        if ent.is_null() {
            break;
        }
        /* uninitialized in the C; dlist_foreach_modify sets its fields */
        let mut it: dlist_mutable_iter = zeroed();

        if !(*ent).reconstructed.is_null() {
            pfree((*ent).reconstructed.cast());
        }

        dlist_foreach_modify!(it, &raw mut (*ent).chunks, {
            let change: *mut ReorderBufferChange =
                dlist_container!(ReorderBufferChange, node, it.cur);

            dlist_delete(&raw mut (*change).node);
            ReorderBufferFreeChange(rb, change, true);
        });
    }

    hash_destroy((*txn).toast_hash);
    (*txn).toast_hash = null_mut();
}

/* ---------------------------------------
 * Visibility support for logical decoding
 *
 *
 * Lookup actual cmin/cmax values when using decoding snapshot. We can't
 * always rely on stored cmin/cmax values because of two scenarios:
 *
 * * A tuple got changed multiple times during a single transaction and thus
 *	 has got a combo CID. Combo CIDs are only valid for the duration of a
 *	 single transaction.
 * * A tuple with a cmin but no cmax (and thus no combo CID) got
 *	 deleted/updated in another transaction than the one which created it
 *	 which we are looking at right now. As only one of cmin, cmax or combo CID
 *	 is actually stored in the heap we don't have access to the value we
 *	 need anymore.
 *
 * To resolve those problems we have a per-transaction hash of (cmin,
 * cmax) tuples keyed by (relfilelocator, ctid) which contains the actual
 * (cmin, cmax) values. That also takes care of combo CIDs by simply
 * not caring about them at all. As we have the real cmin/cmax values
 * combo CIDs aren't interesting.
 *
 * As we only care about catalog tuples here the overhead of this
 * hashtable should be acceptable.
 *
 * Heap rewrites complicate this a bit, check rewriteheap.c for
 * details.
 * -------------------------------------------------------------------------
 */

/* struct for sorting mapping files by LSN efficiently */
/*
 * typedef struct RewriteMappingFile: defined with the file's other structs
 * near the top of this file.
 */

#[cfg(NOT_USED)]
#[allow(dead_code)] /* never called, as in the C */
unsafe fn DisplayMapping(tuplecid_data: *mut HTAB) {
    pg_func!(DisplayMapping);

    /* uninitialized in the C; hash_seq_init fills it */
    let mut hstat: HASH_SEQ_STATUS = zeroed();
    let mut ent: *mut ReorderBufferTupleCidEnt;

    hash_seq_init(&raw mut hstat, tuplecid_data);
    loop {
        ent = hash_seq_search(&raw mut hstat) as *mut ReorderBufferTupleCidEnt;
        if ent.is_null() {
            break;
        }
        elog!(
            DEBUG3,
            "mapping: node: %u/%u/%u tid: %u/%u cmin: %u, cmax: %u",
            (*ent).key.rlocator.dbOid,
            (*ent).key.rlocator.spcOid,
            (*ent).key.rlocator.relNumber,
            ItemPointerGetBlockNumber(&raw const (*ent).key.tid),
            /* (OffsetNumber, a uint16, is promoted to int and printed by %u: the same value) */
            ItemPointerGetOffsetNumber(&raw const (*ent).key.tid) as c_uint,
            (*ent).cmin,
            (*ent).cmax
        );
    }
}

/*
 * Apply a single mapping file to tuplecid_data.
 *
 * The mapping file has to have been verified to be a) committed b) for our
 * transaction c) applied in LSN order.
 */
unsafe fn ApplyLogicalMappingFile(tuplecid_data: *mut HTAB, fname: *const c_char) {
    pg_func!(ApplyLogicalMappingFile);

    /* uninitialized in the C; sprintf fills it */
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let fd: c_int;
    let mut readBytes: c_int;
    /* uninitialized in the C; read() fills it */
    let mut map: LogicalRewriteMappingData = zeroed();

    sprintf!(
        path.as_mut_ptr(),
        "%s/%s",
        PG_LOGICAL_MAPPINGS_DIR.as_ptr(),
        fname
    );
    fd = OpenTransientFile(path.as_ptr(), O_RDONLY | PG_BINARY);
    if fd < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not open file \"%s\": %m", path.as_ptr())
        );
    }

    loop {
        /* uninitialized in the C; the memset below clears it */
        let mut key: ReorderBufferTupleCidKey = zeroed();
        let ent: *mut ReorderBufferTupleCidEnt;
        let new_ent: *mut ReorderBufferTupleCidEnt;
        /* uninitialized in the C; hash_search sets it */
        let mut found: bool = false;

        /* be careful about padding */
        memset(
            (&raw mut key).cast(),
            0,
            size_of::<ReorderBufferTupleCidKey>(),
        );

        /* read all mappings till the end of the file */
        pgstat_report_wait_start(WAIT_EVENT_REORDER_LOGICAL_MAPPING_READ as uint32);
        /* (the ssize_t result is converted to int) */
        readBytes = read(
            fd,
            (&raw mut map).cast(),
            size_of::<LogicalRewriteMappingData>(),
        ) as c_int;
        pgstat_report_wait_end();

        if readBytes < 0 {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not read file \"%s\": %m", path.as_ptr())
            );
        } else if readBytes == 0 {
            /* EOF */
            break;
        } else if readBytes as Size != size_of::<LogicalRewriteMappingData>() {
            /* (readBytes != sizeof(...): the int is converted to size_t) */
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!(
                    "could not read from file \"%s\": read %d instead of %d bytes",
                    path.as_ptr(),
                    readBytes,
                    size_of::<LogicalRewriteMappingData>() as int32
                )
            );
        }

        key.rlocator = map.old_locator;
        ItemPointerCopy(&raw const map.old_tid, &raw mut key.tid);

        ent = hash_search(
            tuplecid_data,
            (&raw const key).cast(),
            HASH_FIND,
            null_mut(),
        ) as *mut ReorderBufferTupleCidEnt;

        /* no existing mapping, no need to update */
        if ent.is_null() {
            continue;
        }

        key.rlocator = map.new_locator;
        ItemPointerCopy(&raw const map.new_tid, &raw mut key.tid);

        new_ent = hash_search(
            tuplecid_data,
            (&raw const key).cast(),
            HASH_ENTER,
            &raw mut found,
        ) as *mut ReorderBufferTupleCidEnt;

        if found {
            /*
             * Make sure the existing mapping makes sense. We sometime update
             * old records that did not yet have a cmax (e.g. pg_class' own
             * entry while rewriting it) during rewrites, so allow that.
             */
            Assert!((*ent).cmin == InvalidCommandId || (*ent).cmin == (*new_ent).cmin);
            Assert!((*ent).cmax == InvalidCommandId || (*ent).cmax == (*new_ent).cmax);
        } else {
            /* update mapping */
            (*new_ent).cmin = (*ent).cmin;
            (*new_ent).cmax = (*ent).cmax;
            (*new_ent).combocid = (*ent).combocid;
        }
    }

    if CloseTransientFile(fd) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not close file \"%s\": %m", path.as_ptr())
        );
    }
}

/*
 * Check whether the TransactionId 'xid' is in the pre-sorted array 'xip'.
 */
unsafe fn TransactionIdInArray(xid: TransactionId, xip: *mut TransactionId, num: Size) -> bool {
    !bsearch(
        (&raw const xid).cast(),
        xip as *const c_void,
        num,
        size_of::<TransactionId>(),
        Some(xidComparator),
    )
    .is_null()
}

/*
 * list_sort() comparator for sorting RewriteMappingFiles in LSN order.
 */
unsafe extern "C" fn file_sort_by_lsn(a_p: *const ListCell, b_p: *const ListCell) -> c_int {
    let a: *mut RewriteMappingFile = (*lfirst(a_p)).cast::<RewriteMappingFile>();
    let b: *mut RewriteMappingFile = (*lfirst(b_p)).cast::<RewriteMappingFile>();

    pg_cmp_u64((*a).lsn, (*b).lsn)
}

/*
 * Apply any existing logical remapping files if there are any targeted at our
 * transaction for relid.
 */
unsafe fn UpdateLogicalMappings(tuplecid_data: *mut HTAB, relid: Oid, snapshot: Snapshot) {
    pg_func!(UpdateLogicalMappings);

    let mapping_dir: *mut DIR;
    let mut mapping_de: *mut dirent;
    let mut files: *mut List = NIL;
    let mut file: *mut ListCell;
    let dboid: Oid = if IsSharedRelation(relid) {
        InvalidOid
    } else {
        MyDatabaseId
    };

    mapping_dir = AllocateDir(PG_LOGICAL_MAPPINGS_DIR.as_ptr());
    loop {
        mapping_de = ReadDir(mapping_dir, PG_LOGICAL_MAPPINGS_DIR.as_ptr());
        if mapping_de.is_null() {
            break;
        }
        /* uninitialized in the C; sscanf() fills them in */
        let mut f_dboid: Oid = 0;
        let mut f_relid: Oid = 0;
        let mut f_mapped_xid: TransactionId = 0;
        let mut f_create_xid: TransactionId = 0;
        let f_lsn: XLogRecPtr;
        let mut f_hi: uint32 = 0;
        let mut f_lo: uint32 = 0;
        let f: *mut RewriteMappingFile;

        if strcmp((*mapping_de).d_name.as_ptr(), c".".as_ptr()) == 0
            || strcmp((*mapping_de).d_name.as_ptr(), c"..".as_ptr()) == 0
        {
            continue;
        }

        /* Ignore files that aren't ours */
        if strncmp((*mapping_de).d_name.as_ptr(), c"map-".as_ptr(), 4) != 0 {
            continue;
        }

        if sscanf(
            (*mapping_de).d_name.as_ptr(),
            LOGICAL_REWRITE_FORMAT.as_ptr(),
            &raw mut f_dboid,
            &raw mut f_relid,
            &raw mut f_hi,
            &raw mut f_lo,
            &raw mut f_mapped_xid,
            &raw mut f_create_xid,
        ) != 6
        {
            elog!(
                ERROR,
                "could not parse filename \"%s\"",
                (*mapping_de).d_name.as_ptr()
            );
        }

        f_lsn = ((f_hi as uint64) << 32) | f_lo as uint64;

        /* mapping for another database */
        if f_dboid != dboid {
            continue;
        }

        /* mapping for another relation */
        if f_relid != relid {
            continue;
        }

        /* did the creating transaction abort? */
        if !TransactionIdDidCommit(f_create_xid) {
            continue;
        }

        /* not for our transaction */
        /* (subxcnt, an int32, is converted to the Size parameter) */
        if !TransactionIdInArray(
            f_mapped_xid,
            (*snapshot).subxip,
            (*snapshot).subxcnt as Size,
        ) {
            continue;
        }

        /* ok, relevant, queue for apply */
        f = palloc_object::<RewriteMappingFile>();
        (*f).lsn = f_lsn;
        strcpy((*f).fname.as_mut_ptr(), (*mapping_de).d_name.as_ptr());
        files = lappend(files, f.cast());
    }
    FreeDir(mapping_dir);

    /* sort files so we apply them in LSN order */
    list_sort(files, Some(file_sort_by_lsn));

    foreach!(file, files, {
        let f: *mut RewriteMappingFile = (*lfirst(file)).cast::<RewriteMappingFile>();

        elog!(
            DEBUG1,
            "applying mapping: \"%s\" in %u",
            (*f).fname.as_ptr(),
            *(*snapshot).subxip.offset(0)
        );
        ApplyLogicalMappingFile(tuplecid_data, (*f).fname.as_ptr());
        pfree(f.cast());
    });
}

/*
 * Lookup cmin/cmax of a tuple, during logical decoding where we can't rely on
 * combo CIDs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResolveCminCmaxDuringDecoding(
    tuplecid_data: *mut HTAB,
    snapshot: Snapshot,
    htup: HeapTuple,
    buffer: Buffer,
    cmin: *mut CommandId,
    cmax: *mut CommandId,
) -> bool {
    /* uninitialized in the C; the memset below clears it */
    let mut key: ReorderBufferTupleCidKey = zeroed();
    let mut ent: *mut ReorderBufferTupleCidEnt;
    /* uninitialized in the C; BufferGetTag sets both */
    let mut forkno: ForkNumber = 0;
    let mut blockno: BlockNumber = 0;
    let mut updated_mapping: bool = false;

    /*
     * Return unresolved if tuplecid_data is not valid.  That's because when
     * streaming in-progress transactions we may run into tuples with the CID
     * before actually decoding them.  Think e.g. about INSERT followed by
     * TRUNCATE, where the TRUNCATE may not be decoded yet when applying the
     * INSERT.  So in such cases, we assume the CID is from the future
     * command.
     */
    if tuplecid_data.is_null() {
        return false;
    }

    /* be careful about padding */
    memset(
        (&raw mut key).cast(),
        0,
        size_of::<ReorderBufferTupleCidKey>(),
    );

    Assert!(!BufferIsLocal(buffer));

    /*
     * get relfilelocator from the buffer, no convenient way to access it
     * other than that.
     */
    BufferGetTag(
        buffer,
        &raw mut key.rlocator,
        &raw mut forkno,
        &raw mut blockno,
    );

    /* tuples can only be in the main fork */
    Assert!(forkno == MAIN_FORKNUM);
    Assert!(blockno == ItemPointerGetBlockNumber(&raw const (*htup).t_self));

    ItemPointerCopy(&raw const (*htup).t_self, &raw mut key.tid);

    /* restart: (the C's backward goto) */
    loop {
        ent = hash_search(
            tuplecid_data,
            (&raw const key).cast(),
            HASH_FIND,
            null_mut(),
        ) as *mut ReorderBufferTupleCidEnt;

        /*
         * failed to find a mapping, check whether the table was rewritten and
         * apply mapping if so, but only do that once - there can be no new
         * mappings while we are in here since we have to hold a lock on the
         * relation.
         */
        if ent.is_null() && !updated_mapping {
            UpdateLogicalMappings(tuplecid_data, (*htup).t_tableOid, snapshot);
            /* now check but don't update for a mapping again */
            updated_mapping = true;
            continue; /* goto restart */
        } else if ent.is_null() {
            return false;
        }
        break;
    }

    if !cmin.is_null() {
        *cmin = (*ent).cmin;
    }
    if !cmax.is_null() {
        *cmax = (*ent).cmax;
    }
    true
}

/*
 * Count invalidation messages of specified transaction.
 *
 * Returns number of messages, and msgs is set to the pointer of the linked
 * list for the messages.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReorderBufferGetInvalidations(
    rb: *mut ReorderBuffer,
    xid: TransactionId,
    msgs: *mut *mut SharedInvalidationMessage,
) -> uint32 {
    let txn: *mut ReorderBufferTXN;

    txn = ReorderBufferTXNByXid(
        rb,
        xid,
        false,
        null_mut(),
        InvalidXLogRecPtr as XLogRecPtr,
        false,
    );

    if txn.is_null() {
        return 0;
    }

    *msgs = (*txn).invalidations;

    (*txn).ninvalidations
}
