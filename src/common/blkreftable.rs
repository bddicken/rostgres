/*-------------------------------------------------------------------------
 *
 * blkreftable.rs
 *	  Block reference tables.
 *
 * A block reference table is used to keep track of which blocks have
 * been modified by WAL records within a certain LSN range.
 *
 * For each relation fork, we keep track of all blocks that have appeared
 * in block reference in the WAL. We also keep track of the "limit block",
 * which is the smallest relation length in blocks known to have occurred
 * during that range of WAL records.  This should be set to 0 if the relation
 * fork is created or destroyed, and to the post-truncation length if
 * truncated.
 *
 * Whenever we set the limit block, we also forget about any modified blocks
 * beyond that point. Those blocks don't exist any more. Such blocks can
 * later be marked as modified again; if that happens, it means the relation
 * was re-extended.
 *
 * Portions Copyright (c) 2010-2026, PostgreSQL Global Development Group
 *
 * src/common/blkreftable.rs
 *
 * Ported from blkreftable.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 * Port notes.
 *
 * blkreftable.h declares BlockRefTable, BlockRefTableEntry,
 * BlockRefTableReader and BlockRefTableWriter without defining them, so
 * the bindings have them as opaque types.  The structs are defined here,
 * #[repr(C)], under the same names (port/RULES.md, section 4); the exported
 * functions take and return the bindings' types (pg_sys::...) and convert
 * the pointer once.
 *
 * Arithmetic is written in the C's types: BLOCKS_PER_CHUNK is an int,
 * BLOCKS_PER_ENTRY and MAX_ENTRIES_PER_CHUNK are size_t (sizeof).  Block
 * numbers computed from chunk numbers are unsigned and wrap as the C's do
 * (a chunk number read from a file can be large).
 *
 *-------------------------------------------------------------------------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{CStr, c_char, c_int, c_uchar, c_uint, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::{memcmp, memcpy, memset};
use pg_sys::*;

pg_check_decl!(CreateEmptyBlockRefTable());
pg_check_decl!(BlockRefTableSetLimitBlock(_, _, _, _));
pg_check_decl!(BlockRefTableMarkBlockModified(_, _, _, _));
pg_check_decl!(BlockRefTableGetEntry(_, _, _, _));
pg_check_decl!(BlockRefTableEntryGetBlocks(_, _, _, _, _));
pg_check_decl!(WriteBlockRefTable(_, _, _));
pg_check_decl!(CreateBlockRefTableReader(_, _, _, _, _));
pg_check_decl!(BlockRefTableReaderNextRelation(_, _, _, _));
pg_check_decl!(BlockRefTableReaderGetBlocks(_, _, _));
pg_check_decl!(DestroyBlockRefTableReader(_));
pg_check_decl!(CreateBlockRefTableWriter(_, _));
pg_check_decl!(BlockRefTableWriteEntry(_, _));
pg_check_decl!(DestroyBlockRefTableWriter(_));
pg_check_decl!(CreateBlockRefTableEntry(_, _));
pg_check_decl!(BlockRefTableEntrySetLimitBlock(_, _));
pg_check_decl!(BlockRefTableEntryMarkBlockModified(_, _, _));
pg_check_decl!(BlockRefTableFreeEntry(_));

/*
 * A block reference table keeps track of the status of each relation
 * fork individually.
 */
#[repr(C)]
#[derive(Clone, Copy)]
struct BlockRefTableKey {
    rlocator: RelFileLocator,
    forknum: ForkNumber,
}

/*
 * We could need to store data either for a relation in which only a
 * tiny fraction of the blocks have been modified or for a relation in
 * which nearly every block has been modified, and we want a
 * space-efficient representation in both cases. To accomplish this,
 * we divide the relation into chunks of 2^16 blocks and choose between
 * an array representation and a bitmap representation for each chunk.
 *
 * When the number of modified blocks in a given chunk is small, we
 * essentially store an array of block numbers, but we need not store the
 * entire block number: instead, we store each block number as a 2-byte
 * offset from the start of the chunk.
 *
 * When the number of modified blocks in a given chunk is large, we switch
 * to a bitmap representation.
 *
 * These same basic representational choices are used both when a block
 * reference table is stored in memory and when it is serialized to disk.
 *
 * In the in-memory representation, we initially allocate each chunk with
 * space for a number of entries given by INITIAL_ENTRIES_PER_CHUNK and
 * increase that as necessary until we reach MAX_ENTRIES_PER_CHUNK.
 * Any chunk whose allocated size reaches MAX_ENTRIES_PER_CHUNK is converted
 * to a bitmap, and thus never needs to grow further.
 */
/* #define BLOCKS_PER_CHUNK		(1 << 16) */
const BLOCKS_PER_CHUNK: c_int = 1 << 16;
/* #define BLOCKS_PER_ENTRY		(BITS_PER_BYTE * sizeof(uint16)): a size_t */
const BLOCKS_PER_ENTRY: usize = BITS_PER_BYTE as usize * size_of::<uint16>();
/* #define MAX_ENTRIES_PER_CHUNK	(BLOCKS_PER_CHUNK / BLOCKS_PER_ENTRY): a size_t */
const MAX_ENTRIES_PER_CHUNK: usize = BLOCKS_PER_CHUNK as usize / BLOCKS_PER_ENTRY;
/* #define INITIAL_ENTRIES_PER_CHUNK	16 */
const INITIAL_ENTRIES_PER_CHUNK: c_int = 16;
type BlockRefTableChunk = *mut uint16;

/*
 * State for one relation fork.
 *
 * 'rlocator' and 'forknum' identify the relation fork to which this entry
 * pertains.
 *
 * 'limit_block' is the shortest known length of the relation in blocks
 * within the LSN range covered by a particular block reference table.
 * It should be set to 0 if the relation fork is created or dropped. If the
 * relation fork is truncated, it should be set to the number of blocks that
 * remain after truncation.
 *
 * 'nchunks' is the allocated length of each of the three arrays that follow.
 * We can only represent the status of block numbers less than nchunks *
 * BLOCKS_PER_CHUNK.
 *
 * 'chunk_size' is an array storing the allocated size of each chunk.
 *
 * 'chunk_usage' is an array storing the number of elements used in each
 * chunk. If that value is less than MAX_ENTRIES_PER_CHUNK, the corresponding
 * chunk is used as an array; else the corresponding chunk is used as a bitmap.
 * When used as a bitmap, the least significant bit of the first array element
 * is the status of the lowest-numbered block covered by this chunk.
 *
 * 'chunk_data' is the array of chunks.
 */
#[repr(C)]
struct BlockRefTableEntry {
    key: BlockRefTableKey,
    limit_block: BlockNumber,
    status: c_char,
    nchunks: uint32,
    chunk_size: *mut uint16,
    chunk_usage: *mut uint16,
    chunk_data: *mut BlockRefTableChunk,
}

/*
 * Declare and define a hash table over type BlockRefTableEntry.
 *
 * #define SH_PREFIX blockreftable
 * #define SH_ELEMENT_TYPE BlockRefTableEntry
 * #define SH_KEY_TYPE BlockRefTableKey
 * #define SH_KEY key
 * #define SH_HASH_KEY(tb, key) \
 * 	hash_bytes((const unsigned char *) &key, sizeof(BlockRefTableKey))
 * #define SH_EQUAL(tb, a, b) (memcmp(&a, &b, sizeof(BlockRefTableKey)) == 0)
 * #define SH_SCOPE static inline
 * #define SH_DEFINE
 * #define SH_DECLARE
 * #include "lib/simplehash.h"
 *
 * (SH_RAW_ALLOCATOR is defined only under FRONTEND.)  The template's Rust
 * form is in pg_sys (include/lib/simplehash.rs).
 */
struct blockreftable;

impl SimpleHash for blockreftable {
    type SH_ELEMENT_TYPE = BlockRefTableEntry;
    type SH_KEY_TYPE = BlockRefTableKey;

    const SH_STORE_HASH: bool = false;

    const SH_COMPUTE_SIZE_NAME: &'static CStr = c"blockreftable_compute_size";
    const SH_INSERT_HASH_INTERNAL_NAME: &'static CStr = c"blockreftable_insert_hash_internal";

    unsafe fn SH_KEY(a: *mut BlockRefTableEntry) -> *mut BlockRefTableKey {
        &raw mut (*a).key
    }

    unsafe fn SH_STATUS_MEMBER(a: *mut BlockRefTableEntry) -> *mut c_char {
        &raw mut (*a).status
    }

    unsafe fn SH_HASH_KEY(_tb: *mut blockreftable_hash, key: BlockRefTableKey) -> uint32 {
        hash_bytes(
            (&raw const key).cast::<c_uchar>(),
            size_of::<BlockRefTableKey>() as c_int,
        )
    }

    unsafe fn SH_EQUAL(
        _tb: *mut blockreftable_hash,
        a: BlockRefTableKey,
        b: BlockRefTableKey,
    ) -> bool {
        memcmp(
            (&raw const a).cast::<c_void>(),
            (&raw const b).cast::<c_void>(),
            size_of::<BlockRefTableKey>(),
        ) == 0
    }

    /* SH_GET_HASH is not defined: SH_STORE_HASH is not */
    unsafe fn SH_GET_HASH(
        _tb: *mut blockreftable_hash,
        _a: *mut BlockRefTableEntry,
    ) -> *mut uint32 {
        pg_unreachable()
    }
}

/* The template's table type for this instantiation: blockreftable_hash. */
type blockreftable_hash = SH_TYPE<blockreftable>;
/* blockreftable_iterator */
type blockreftable_iterator = SH_ITERATOR;

/* The functions of the template that this file calls, by their C names. */
unsafe fn blockreftable_create(
    ctx: MemoryContext,
    nelements: uint32,
    private_data: *mut c_void,
) -> *mut blockreftable_hash {
    SH_CREATE::<blockreftable>(ctx, nelements, private_data)
}

unsafe fn blockreftable_insert(
    tb: *mut blockreftable_hash,
    key: BlockRefTableKey,
    found: *mut bool,
) -> *mut BlockRefTableEntry {
    SH_INSERT::<blockreftable>(tb, key, found)
}

unsafe fn blockreftable_lookup(
    tb: *mut blockreftable_hash,
    key: BlockRefTableKey,
) -> *mut BlockRefTableEntry {
    SH_LOOKUP::<blockreftable>(tb, key)
}

unsafe fn blockreftable_start_iterate(
    tb: *mut blockreftable_hash,
    iter: *mut blockreftable_iterator,
) {
    SH_START_ITERATE::<blockreftable>(tb, iter)
}

unsafe fn blockreftable_iterate(
    tb: *mut blockreftable_hash,
    iter: *mut blockreftable_iterator,
) -> *mut BlockRefTableEntry {
    SH_ITERATE::<blockreftable>(tb, iter)
}

/*
 * A block reference table is basically just the hash table, but we don't
 * want to expose that to outside callers.
 *
 * We keep track of the memory context in use explicitly too, so that it's
 * easy to place all of our allocations in the same context.
 */
#[repr(C)]
struct BlockRefTable {
    hash: *mut blockreftable_hash,
    mcxt: MemoryContext,
}

/*
 * On-disk serialization format for block reference table entries.
 */
#[repr(C)]
#[derive(Clone, Copy)]
struct BlockRefTableSerializedEntry {
    rlocator: RelFileLocator,
    forknum: ForkNumber,
    limit_block: BlockNumber,
    nchunks: uint32,
}

/*
 * Buffer size, so that we avoid doing many small I/Os.
 */
/* #define BUFSIZE					65536 */
const BUFSIZE: c_int = 65536;

/*
 * Ad-hoc buffer for file I/O.
 */
#[repr(C)]
struct BlockRefTableBuffer {
    io_callback: io_callback_fn,
    io_callback_arg: *mut c_void,
    data: [c_char; BUFSIZE as usize],
    used: c_int,
    cursor: c_int,
    crc: pg_crc32c,
}

/*
 * State for keeping track of progress while incrementally reading a block
 * table reference file from disk.
 *
 * total_chunks means the number of chunks for the RelFileLocator/ForkNumber
 * combination that is currently being read, and consumed_chunks is the number
 * of those that have been read. (We always read all the information for
 * a single chunk at one time, so we don't need to be able to represent the
 * state where a chunk has been partially read.)
 *
 * chunk_size is the array of chunk sizes. The length is given by total_chunks.
 *
 * chunk_data holds the current chunk.
 *
 * chunk_position helps us figure out how much progress we've made in returning
 * the block numbers for the current chunk to the caller. If the chunk is a
 * bitmap, it's the number of bits we've scanned; otherwise, it's the number
 * of chunk entries we've scanned.
 */
#[repr(C)]
struct BlockRefTableReader {
    buffer: BlockRefTableBuffer,
    error_filename: *mut c_char,
    error_callback: report_error_fn,
    error_callback_arg: *mut c_void,
    total_chunks: uint32,
    consumed_chunks: uint32,
    chunk_size: *mut uint16,
    chunk_data: [uint16; MAX_ENTRIES_PER_CHUNK],
    chunk_position: uint32,
}

/*
 * State for keeping track of progress while incrementally writing a block
 * reference table file to disk.
 */
#[repr(C)]
struct BlockRefTableWriter {
    buffer: BlockRefTableBuffer,
}

/* Function prototypes: the static functions are at the end of the file. */

/*
 * Create an empty block reference table.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateEmptyBlockRefTable() -> *mut pg_sys::BlockRefTable {
    let brtab: *mut BlockRefTable = palloc_object::<BlockRefTable>();

    /*
     * Even completely empty database has a few hundred relation forks, so it
     * seems best to size the hash on the assumption that we're going to have
     * at least a few thousand entries.
     */
    // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
    (*brtab).mcxt = CurrentMemoryContext;
    (*brtab).hash = blockreftable_create((*brtab).mcxt, 4096, null_mut());

    brtab.cast::<pg_sys::BlockRefTable>()
}

/*
 * Set the "limit block" for a relation fork and forget any modified blocks
 * with equal or higher block numbers.
 *
 * The "limit block" is the shortest known length of the relation within the
 * range of WAL records covered by this block reference table.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BlockRefTableSetLimitBlock(
    brtab: *mut pg_sys::BlockRefTable,
    rlocator: *const RelFileLocator,
    forknum: ForkNumber,
    limit_block: BlockNumber,
) {
    let brtab: *mut BlockRefTable = brtab.cast::<BlockRefTable>();
    let brtentry: *mut BlockRefTableEntry;
    let mut key: BlockRefTableKey = core::mem::zeroed(); /* make sure any padding is zero */
    let mut found: bool = false;

    memcpy(
        (&raw mut key.rlocator).cast::<c_void>(),
        rlocator.cast::<c_void>(),
        size_of::<RelFileLocator>(),
    );
    key.forknum = forknum;
    brtentry = blockreftable_insert((*brtab).hash, key, &raw mut found);

    if !found {
        /*
         * We have no existing data about this relation fork, so just record
         * the limit_block value supplied by the caller, and make sure other
         * parts of the entry are properly initialized.
         */
        (*brtentry).limit_block = limit_block;
        (*brtentry).nchunks = 0;
        (*brtentry).chunk_size = null_mut();
        (*brtentry).chunk_usage = null_mut();
        (*brtentry).chunk_data = null_mut();
        return;
    }

    BlockRefTableEntrySetLimitBlock(brtentry.cast::<pg_sys::BlockRefTableEntry>(), limit_block);
}

/*
 * Mark a block in a given relation fork as known to have been modified.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BlockRefTableMarkBlockModified(
    brtab: *mut pg_sys::BlockRefTable,
    rlocator: *const RelFileLocator,
    forknum: ForkNumber,
    blknum: BlockNumber,
) {
    let brtab: *mut BlockRefTable = brtab.cast::<BlockRefTable>();
    let brtentry: *mut BlockRefTableEntry;
    let mut key: BlockRefTableKey = core::mem::zeroed(); /* make sure any padding is zero */
    let mut found: bool = false;
    let oldcontext: MemoryContext = MemoryContextSwitchTo((*brtab).mcxt);
    // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

    memcpy(
        (&raw mut key.rlocator).cast::<c_void>(),
        rlocator.cast::<c_void>(),
        size_of::<RelFileLocator>(),
    );
    key.forknum = forknum;
    brtentry = blockreftable_insert((*brtab).hash, key, &raw mut found);

    if !found {
        /*
         * We want to set the initial limit block value to something higher
         * than any legal block number. InvalidBlockNumber fits the bill.
         */
        (*brtentry).limit_block = InvalidBlockNumber;
        (*brtentry).nchunks = 0;
        (*brtentry).chunk_size = null_mut();
        (*brtentry).chunk_usage = null_mut();
        (*brtentry).chunk_data = null_mut();
    }

    BlockRefTableEntryMarkBlockModified(
        brtentry.cast::<pg_sys::BlockRefTableEntry>(),
        forknum,
        blknum,
    );

    MemoryContextSwitchTo(oldcontext);
    // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
}

/*
 * Get an entry from a block reference table.
 *
 * If the entry does not exist, this function returns NULL. Otherwise, it
 * returns the entry and sets *limit_block to the value from the entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BlockRefTableGetEntry(
    brtab: *mut pg_sys::BlockRefTable,
    rlocator: *const RelFileLocator,
    forknum: ForkNumber,
    limit_block: *mut BlockNumber,
) -> *mut pg_sys::BlockRefTableEntry {
    pg_func!(BlockRefTableGetEntry);
    let brtab: *mut BlockRefTable = brtab.cast::<BlockRefTable>();
    let mut key: BlockRefTableKey = core::mem::zeroed(); /* make sure any padding is zero */
    let entry: *mut BlockRefTableEntry;

    Assert!(!limit_block.is_null());

    memcpy(
        (&raw mut key.rlocator).cast::<c_void>(),
        rlocator.cast::<c_void>(),
        size_of::<RelFileLocator>(),
    );
    key.forknum = forknum;
    entry = blockreftable_lookup((*brtab).hash, key);

    if !entry.is_null() {
        *limit_block = (*entry).limit_block;
    }

    entry.cast::<pg_sys::BlockRefTableEntry>()
}

/*
 * Get block numbers from a table entry.
 *
 * 'blocks' must point to enough space to hold at least 'nblocks' block
 * numbers, and any block numbers we manage to get will be written there.
 * The return value is the number of block numbers actually written.
 *
 * We do not return block numbers unless they are greater than or equal to
 * start_blkno and strictly less than stop_blkno.
 */
#[unsafe(no_mangle)]
#[allow(clippy::manual_is_multiple_of)] /* the C's "(stop_blkno % BLOCKS_PER_CHUNK) != 0" */
pub unsafe extern "C" fn BlockRefTableEntryGetBlocks(
    entry: *mut pg_sys::BlockRefTableEntry,
    start_blkno: BlockNumber,
    stop_blkno: BlockNumber,
    blocks: *mut BlockNumber,
    nblocks: c_int,
) -> c_int {
    pg_func!(BlockRefTableEntryGetBlocks);
    let entry: *mut BlockRefTableEntry = entry.cast::<BlockRefTableEntry>();
    let start_chunkno: uint32;
    let mut stop_chunkno: uint32;
    let mut chunkno: uint32;
    let mut nresults: c_int = 0;

    Assert!(!entry.is_null());

    /*
     * Figure out which chunks could potentially contain blocks of interest.
     *
     * We need to be careful about overflow here, because stop_blkno could be
     * InvalidBlockNumber or something very close to it.
     */
    start_chunkno = start_blkno / BLOCKS_PER_CHUNK as c_uint;
    stop_chunkno = stop_blkno / BLOCKS_PER_CHUNK as c_uint;
    if (stop_blkno % BLOCKS_PER_CHUNK as c_uint) != 0 {
        stop_chunkno += 1;
    }
    if stop_chunkno > (*entry).nchunks {
        stop_chunkno = (*entry).nchunks;
    }

    /*
     * Loop over chunks.
     */
    chunkno = start_chunkno;
    while chunkno < stop_chunkno {
        let chunk_usage: uint16 = *(*entry).chunk_usage.add(chunkno as usize);
        let chunk_data: BlockRefTableChunk = *(*entry).chunk_data.add(chunkno as usize);
        let mut start_offset: c_uint = 0;
        let mut stop_offset: c_uint = BLOCKS_PER_CHUNK as c_uint;

        /*
         * If the start and/or stop block number falls within this chunk, the
         * whole chunk may not be of interest. Figure out which portion we
         * care about, if it's not the whole thing.
         */
        if chunkno == start_chunkno {
            start_offset = start_blkno % BLOCKS_PER_CHUNK as c_uint;
        }
        if chunkno == stop_chunkno.wrapping_sub(1) {
            Assert!(stop_blkno > chunkno.wrapping_mul(BLOCKS_PER_CHUNK as c_uint));
            stop_offset = stop_blkno.wrapping_sub(chunkno.wrapping_mul(BLOCKS_PER_CHUNK as c_uint));
            Assert!(stop_offset <= BLOCKS_PER_CHUNK as c_uint);
        }

        /*
         * Handling differs depending on whether this is an array of offsets
         * or a bitmap.
         */
        if chunk_usage as usize == MAX_ENTRIES_PER_CHUNK {
            let mut i: c_uint;

            /* It's a bitmap, so test every relevant bit. */
            i = start_offset;
            while i < stop_offset {
                let w: uint16 = *chunk_data.add(i as usize / BLOCKS_PER_ENTRY);

                if (w as c_int & (1 << (i as usize % BLOCKS_PER_ENTRY))) != 0 {
                    let blkno: BlockNumber = chunkno
                        .wrapping_mul(BLOCKS_PER_CHUNK as c_uint)
                        .wrapping_add(i);

                    *blocks.add(nresults as usize) = blkno;
                    nresults += 1;

                    /* Early exit if we run out of output space. */
                    if nresults == nblocks {
                        return nresults;
                    }
                }
                i += 1;
            }
        } else {
            let mut i: c_uint;

            /* It's an array of offsets, so check each one. */
            i = 0;
            while i < chunk_usage as c_uint {
                let offset: uint16 = *chunk_data.add(i as usize);

                if offset as c_uint >= start_offset && (offset as c_uint) < stop_offset {
                    let blkno: BlockNumber = chunkno
                        .wrapping_mul(BLOCKS_PER_CHUNK as c_uint)
                        .wrapping_add(offset as c_uint);

                    *blocks.add(nresults as usize) = blkno;
                    nresults += 1;

                    /* Early exit if we run out of output space. */
                    if nresults == nblocks {
                        return nresults;
                    }
                }
                i += 1;
            }
        }
        chunkno += 1;
    }

    nresults
}

/*
 * Serialize a block reference table to a file.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WriteBlockRefTable(
    brtab: *mut pg_sys::BlockRefTable,
    write_callback: io_callback_fn,
    write_callback_arg: *mut c_void,
) {
    pg_func!(WriteBlockRefTable);
    let brtab: *mut BlockRefTable = brtab.cast::<BlockRefTable>();
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
    let mut sdata: *mut BlockRefTableSerializedEntry = null_mut();
    /* uninitialized in the C; the memset() below zeroes it */
    let mut buffer: BlockRefTableBuffer = core::mem::zeroed();
    let mut magic: uint32 = BLOCKREFTABLE_MAGIC as uint32;

    /* Prepare buffer. */
    memset(
        (&raw mut buffer).cast::<c_void>(),
        0,
        size_of::<BlockRefTableBuffer>(),
    );
    buffer.io_callback = write_callback;
    buffer.io_callback_arg = write_callback_arg;
    INIT_CRC32C(&raw mut buffer.crc);

    /* Write magic number. */
    BlockRefTableWrite(
        &raw mut buffer,
        (&raw mut magic).cast::<c_void>(),
        size_of::<uint32>() as c_int,
    );

    /* Write the entries, assuming there are some. */
    if (*(*brtab).hash).members > 0 {
        let mut i: c_uint = 0;
        /* uninitialized in the C; blockreftable_start_iterate() fills it */
        let mut it: blockreftable_iterator = core::mem::zeroed();
        let mut brtentry: *mut BlockRefTableEntry;

        /* Extract entries into serializable format and sort them. */
        sdata = palloc_array::<BlockRefTableSerializedEntry>((*(*brtab).hash).members as Size);
        blockreftable_start_iterate((*brtab).hash, &raw mut it);
        loop {
            brtentry = blockreftable_iterate((*brtab).hash, &raw mut it);
            if brtentry.is_null() {
                break;
            }
            let sentry: *mut BlockRefTableSerializedEntry = sdata.add(i as usize);
            i += 1;

            (*sentry).rlocator = (*brtentry).key.rlocator;
            (*sentry).forknum = (*brtentry).key.forknum;
            (*sentry).limit_block = (*brtentry).limit_block;
            (*sentry).nchunks = (*brtentry).nchunks;

            /* trim trailing zero entries */
            while (*sentry).nchunks > 0
                && *(*brtentry)
                    .chunk_usage
                    .add(((*sentry).nchunks - 1) as usize)
                    == 0
            {
                (*sentry).nchunks -= 1;
            }
        }
        Assert!(i == (*(*brtab).hash).members);
        /* qsort() is pg_qsort() (port.h) */
        pg_qsort(
            sdata.cast::<c_void>(),
            i as usize,
            size_of::<BlockRefTableSerializedEntry>(),
            Some(BlockRefTableComparator),
        );

        /* Loop over entries in sorted order and serialize each one. */
        i = 0;
        while i < (*(*brtab).hash).members {
            let sentry: *mut BlockRefTableSerializedEntry = sdata.add(i as usize);
            let mut key: BlockRefTableKey = core::mem::zeroed(); /* make sure any padding is zero */
            let mut j: c_uint;

            /* Write the serialized entry itself. */
            BlockRefTableWrite(
                &raw mut buffer,
                sentry.cast::<c_void>(),
                size_of::<BlockRefTableSerializedEntry>() as c_int,
            );

            /* Look up the original entry so we can access the chunks. */
            memcpy(
                (&raw mut key.rlocator).cast::<c_void>(),
                (&raw const (*sentry).rlocator).cast::<c_void>(),
                size_of::<RelFileLocator>(),
            );
            key.forknum = (*sentry).forknum;
            brtentry = blockreftable_lookup((*brtab).hash, key);
            Assert!(!brtentry.is_null());

            /* Write the untruncated portion of the chunk length array. */
            if (*sentry).nchunks != 0 {
                BlockRefTableWrite(
                    &raw mut buffer,
                    (*brtentry).chunk_usage.cast::<c_void>(),
                    ((*sentry).nchunks as usize).wrapping_mul(size_of::<uint16>()) as c_int,
                );
            }

            /* Write the contents of each chunk. */
            j = 0;
            while j < (*brtentry).nchunks {
                if *(*brtentry).chunk_usage.add(j as usize) == 0 {
                    j += 1;
                    continue;
                }
                BlockRefTableWrite(
                    &raw mut buffer,
                    (*(*brtentry).chunk_data.add(j as usize)).cast::<c_void>(),
                    (*(*brtentry).chunk_usage.add(j as usize) as usize)
                        .wrapping_mul(size_of::<uint16>()) as c_int,
                );
                j += 1;
            }
            i += 1;
        }
    }

    /* Write out appropriate terminator and CRC and flush buffer. */
    BlockRefTableFileTerminate(&raw mut buffer);
}

/*
 * Prepare to incrementally read a block reference table file.
 *
 * 'read_callback' is a function that can be called to read data from the
 * underlying file (or other data source) into our internal buffer.
 *
 * 'read_callback_arg' is an opaque argument to be passed to read_callback.
 *
 * 'error_filename' is the filename that should be included in error messages
 * if the file is found to be malformed. The value is not copied, so the
 * caller should ensure that it remains valid until done with this
 * BlockRefTableReader.
 *
 * 'error_callback' is a function to be called if the file is found to be
 * malformed. This is not used for I/O errors, which must be handled internally
 * by read_callback.
 *
 * 'error_callback_arg' is an opaque argument to be passed to error_callback.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateBlockRefTableReader(
    read_callback: io_callback_fn,
    read_callback_arg: *mut c_void,
    error_filename: *mut c_char,
    error_callback: report_error_fn,
    error_callback_arg: *mut c_void,
) -> *mut pg_sys::BlockRefTableReader {
    let reader: *mut BlockRefTableReader;
    let mut magic: uint32 = 0;

    /* Initialize data structure. */
    reader = palloc0_object::<BlockRefTableReader>();
    (*reader).buffer.io_callback = read_callback;
    (*reader).buffer.io_callback_arg = read_callback_arg;
    (*reader).error_filename = error_filename;
    (*reader).error_callback = error_callback;
    (*reader).error_callback_arg = error_callback_arg;
    INIT_CRC32C(&raw mut (*reader).buffer.crc);

    /* Verify magic number. */
    BlockRefTableRead(
        reader,
        (&raw mut magic).cast::<c_void>(),
        size_of::<uint32>() as c_int,
    );
    if magic != BLOCKREFTABLE_MAGIC as uint32 {
        error_callback.unwrap_unchecked()(
            error_callback_arg,
            c"file \"%s\" has wrong magic number: expected %u, found %u"
                .as_ptr()
                .cast_mut(),
            error_filename,
            BLOCKREFTABLE_MAGIC as c_int,
            magic,
        );
    }

    reader.cast::<pg_sys::BlockRefTableReader>()
}

/*
 * Read next relation fork covered by this block reference table file.
 *
 * After calling this function, you must call BlockRefTableReaderGetBlocks
 * until it returns 0 before calling it again.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BlockRefTableReaderNextRelation(
    reader: *mut pg_sys::BlockRefTableReader,
    rlocator: *mut RelFileLocator,
    forknum: *mut ForkNumber,
    limit_block: *mut BlockNumber,
) -> bool {
    pg_func!(BlockRefTableReaderNextRelation);
    let reader: *mut BlockRefTableReader = reader.cast::<BlockRefTableReader>();
    /* uninitialized in the C; BlockRefTableRead() fills it */
    let mut sentry: BlockRefTableSerializedEntry = core::mem::zeroed();
    let zentry: BlockRefTableSerializedEntry = core::mem::zeroed();

    /*
     * Sanity check: caller must read all blocks from all chunks before moving
     * on to the next relation.
     */
    Assert!((*reader).total_chunks == (*reader).consumed_chunks);

    /* Read serialized entry. */
    BlockRefTableRead(
        reader,
        (&raw mut sentry).cast::<c_void>(),
        size_of::<BlockRefTableSerializedEntry>() as c_int,
    );

    /*
     * If we just read the sentinel entry indicating that we've reached the
     * end, read and check the CRC.
     */
    if memcmp(
        (&raw const sentry).cast::<c_void>(),
        (&raw const zentry).cast::<c_void>(),
        size_of::<BlockRefTableSerializedEntry>(),
    ) == 0
    {
        let mut expected_crc: pg_crc32c;
        let mut actual_crc: pg_crc32c = 0;

        /*
         * We want to know the CRC of the file excluding the 4-byte CRC
         * itself, so copy the current value of the CRC accumulator before
         * reading those bytes, and use the copy to finalize the calculation.
         */
        expected_crc = (*reader).buffer.crc;
        FIN_CRC32C(&raw mut expected_crc);

        /* Now we can read the actual value. */
        BlockRefTableRead(
            reader,
            (&raw mut actual_crc).cast::<c_void>(),
            size_of::<pg_crc32c>() as c_int,
        );

        /* Throw an error if there is a mismatch. */
        if !EQ_CRC32C(expected_crc, actual_crc) {
            (*reader).error_callback.unwrap_unchecked()(
                (*reader).error_callback_arg,
                c"file \"%s\" has wrong checksum: expected %08X, found %08X"
                    .as_ptr()
                    .cast_mut(),
                (*reader).error_filename,
                expected_crc,
                actual_crc,
            );
        }

        return false;
    }

    /* Sanity-check the fork number. */
    if sentry.forknum < 0 || sentry.forknum > MAX_FORKNUM as ForkNumber {
        (*reader).error_callback.unwrap_unchecked()(
            (*reader).error_callback_arg,
            c"file \"%s\" has invalid fork number %d"
                .as_ptr()
                .cast_mut(),
            (*reader).error_filename,
            sentry.forknum,
        );
        return false;
    }

    /*
     * Sanity-check the nchunks value.  In the backend, palloc_array would
     * enforce this anyway (with a more generic error message); but in
     * frontend it would not, potentially allowing BlockRefTableRead's length
     * parameter to overflow.
     */
    if sentry.nchunks as usize > MaxAllocSize / size_of::<uint16>() {
        (*reader).error_callback.unwrap_unchecked()(
            (*reader).error_callback_arg,
            c"file \"%s\" has oversized chunk size array"
                .as_ptr()
                .cast_mut(),
            (*reader).error_filename,
        );
        return false;
    }

    /* Read chunk size array. */
    if !(*reader).chunk_size.is_null() {
        pfree((*reader).chunk_size.cast::<c_void>());
    }
    (*reader).chunk_size = palloc_array::<uint16>(sentry.nchunks as Size);
    BlockRefTableRead(
        reader,
        (*reader).chunk_size.cast::<c_void>(),
        (sentry.nchunks as usize).wrapping_mul(size_of::<uint16>()) as c_int,
    );

    /* Sanity-check the chunk sizes. */
    let mut i: c_uint = 0;
    while i < sentry.nchunks {
        if *(*reader).chunk_size.add(i as usize) as usize > MAX_ENTRIES_PER_CHUNK {
            (*reader).error_callback.unwrap_unchecked()(
                (*reader).error_callback_arg,
                c"file \"%s\" chunk %u has invalid size %u"
                    .as_ptr()
                    .cast_mut(),
                (*reader).error_filename,
                i,
                *(*reader).chunk_size.add(i as usize) as c_uint,
            );
            return false;
        }
        i += 1;
    }

    /* Set up for chunk scan. */
    (*reader).total_chunks = sentry.nchunks;
    (*reader).consumed_chunks = 0;

    /* Return data to caller. */
    memcpy(
        rlocator.cast::<c_void>(),
        (&raw const sentry.rlocator).cast::<c_void>(),
        size_of::<RelFileLocator>(),
    );
    *forknum = sentry.forknum;
    *limit_block = sentry.limit_block;
    true
}

/*
 * Get modified blocks associated with the relation fork returned by
 * the most recent call to BlockRefTableReaderNextRelation.
 *
 * On return, block numbers will be written into the 'blocks' array, whose
 * length should be passed via 'nblocks'. The return value is the number of
 * entries actually written into the 'blocks' array, which may be less than
 * 'nblocks' if we run out of modified blocks in the relation fork before
 * we run out of room in the array.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BlockRefTableReaderGetBlocks(
    reader: *mut pg_sys::BlockRefTableReader,
    blocks: *mut BlockNumber,
    nblocks: c_int,
) -> c_uint {
    pg_func!(BlockRefTableReaderGetBlocks);
    let reader: *mut BlockRefTableReader = reader.cast::<BlockRefTableReader>();
    let mut blocks_found: c_uint = 0;

    /* Must provide space for at least one block number to be returned. */
    Assert!(nblocks > 0);

    /* Loop collecting blocks to return to caller. */
    loop {
        let next_chunk_size: uint16;

        /*
         * If we've read at least one chunk, maybe it contains some block
         * numbers that could satisfy caller's request.
         */
        if (*reader).consumed_chunks > 0 {
            let chunkno: uint32 = (*reader).consumed_chunks - 1;
            let chunk_size: uint16 = *(*reader).chunk_size.add(chunkno as usize);

            if chunk_size as usize == MAX_ENTRIES_PER_CHUNK {
                /* Bitmap format, so search for bits that are set. */
                while (*reader).chunk_position < BLOCKS_PER_CHUNK as uint32
                    && blocks_found < nblocks as c_uint
                {
                    let chunkoffset: uint16 = (*reader).chunk_position as uint16;
                    let w: uint16;

                    w = (*reader).chunk_data[chunkoffset as usize / BLOCKS_PER_ENTRY];
                    if (w as c_uint & (1u32 << (chunkoffset as usize % BLOCKS_PER_ENTRY))) != 0 {
                        *blocks.add(blocks_found as usize) = chunkno
                            .wrapping_mul(BLOCKS_PER_CHUNK as uint32)
                            .wrapping_add(chunkoffset as uint32);
                        blocks_found += 1;
                    }
                    (*reader).chunk_position += 1;
                }
            } else {
                /* Not in bitmap format, so each entry is a 2-byte offset. */
                while (*reader).chunk_position < chunk_size as uint32
                    && blocks_found < nblocks as c_uint
                {
                    *blocks.add(blocks_found as usize) = chunkno
                        .wrapping_mul(BLOCKS_PER_CHUNK as uint32)
                        .wrapping_add(
                            *(&raw const (*reader).chunk_data)
                                .cast::<uint16>()
                                .add((*reader).chunk_position as usize)
                                as uint32,
                        );
                    blocks_found += 1;
                    (*reader).chunk_position += 1;
                }
            }
        }

        /* We found enough blocks, so we're done. */
        if blocks_found >= nblocks as c_uint {
            break;
        }

        /*
         * We didn't find enough blocks, so we must need the next chunk. If
         * there are none left, though, then we're done anyway.
         */
        if (*reader).consumed_chunks == (*reader).total_chunks {
            break;
        }

        /*
         * Read data for next chunk and reset scan position to beginning of
         * chunk. Note that the next chunk might be empty, in which case we
         * consume the chunk without actually consuming any bytes from the
         * underlying file.
         */
        next_chunk_size = *(*reader).chunk_size.add((*reader).consumed_chunks as usize);
        if next_chunk_size > 0 {
            BlockRefTableRead(
                reader,
                (&raw mut (*reader).chunk_data).cast::<c_void>(),
                (next_chunk_size as usize).wrapping_mul(size_of::<uint16>()) as c_int,
            );
        }
        (*reader).consumed_chunks += 1;
        (*reader).chunk_position = 0;
    }

    blocks_found
}

/*
 * Release memory used while reading a block reference table from a file.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DestroyBlockRefTableReader(reader: *mut pg_sys::BlockRefTableReader) {
    let reader: *mut BlockRefTableReader = reader.cast::<BlockRefTableReader>();
    if !(*reader).chunk_size.is_null() {
        pfree((*reader).chunk_size.cast::<c_void>());
        (*reader).chunk_size = null_mut();
    }
    pfree(reader.cast::<c_void>());
}

/*
 * Prepare to write a block reference table file incrementally.
 *
 * Caller must be able to supply BlockRefTableEntry objects sorted in the
 * appropriate order.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateBlockRefTableWriter(
    write_callback: io_callback_fn,
    write_callback_arg: *mut c_void,
) -> *mut pg_sys::BlockRefTableWriter {
    let writer: *mut BlockRefTableWriter;
    let mut magic: uint32 = BLOCKREFTABLE_MAGIC as uint32;

    /* Prepare buffer and CRC check and save callbacks. */
    writer = palloc0_object::<BlockRefTableWriter>();
    (*writer).buffer.io_callback = write_callback;
    (*writer).buffer.io_callback_arg = write_callback_arg;
    INIT_CRC32C(&raw mut (*writer).buffer.crc);

    /* Write magic number. */
    BlockRefTableWrite(
        &raw mut (*writer).buffer,
        (&raw mut magic).cast::<c_void>(),
        size_of::<uint32>() as c_int,
    );

    writer.cast::<pg_sys::BlockRefTableWriter>()
}

/*
 * Append one entry to a block reference table file.
 *
 * Note that entries must be written in the proper order, that is, sorted by
 * tablespace, then database, then relfilenumber, then fork number. Caller
 * is responsible for supplying data in the correct order. If that seems hard,
 * use an in-memory BlockRefTable instead.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BlockRefTableWriteEntry(
    writer: *mut pg_sys::BlockRefTableWriter,
    entry: *mut pg_sys::BlockRefTableEntry,
) {
    let writer: *mut BlockRefTableWriter = writer.cast::<BlockRefTableWriter>();
    let entry: *mut BlockRefTableEntry = entry.cast::<BlockRefTableEntry>();
    /* uninitialized in the C; every field is assigned below */
    let mut sentry: BlockRefTableSerializedEntry = core::mem::zeroed();
    let mut j: c_uint;

    /* Convert to serialized entry format. */
    sentry.rlocator = (*entry).key.rlocator;
    sentry.forknum = (*entry).key.forknum;
    sentry.limit_block = (*entry).limit_block;
    sentry.nchunks = (*entry).nchunks;

    /* Trim trailing zero entries. */
    while sentry.nchunks > 0 && *(*entry).chunk_usage.add((sentry.nchunks - 1) as usize) == 0 {
        sentry.nchunks -= 1;
    }

    /* Write the serialized entry itself. */
    BlockRefTableWrite(
        &raw mut (*writer).buffer,
        (&raw mut sentry).cast::<c_void>(),
        size_of::<BlockRefTableSerializedEntry>() as c_int,
    );

    /* Write the untruncated portion of the chunk length array. */
    if sentry.nchunks != 0 {
        BlockRefTableWrite(
            &raw mut (*writer).buffer,
            (*entry).chunk_usage.cast::<c_void>(),
            (sentry.nchunks as usize).wrapping_mul(size_of::<uint16>()) as c_int,
        );
    }

    /* Write the contents of each chunk. */
    j = 0;
    while j < (*entry).nchunks {
        if *(*entry).chunk_usage.add(j as usize) == 0 {
            j += 1;
            continue;
        }
        BlockRefTableWrite(
            &raw mut (*writer).buffer,
            (*(*entry).chunk_data.add(j as usize)).cast::<c_void>(),
            (*(*entry).chunk_usage.add(j as usize) as usize).wrapping_mul(size_of::<uint16>())
                as c_int,
        );
        j += 1;
    }
}

/*
 * Finalize an incremental write of a block reference table file.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DestroyBlockRefTableWriter(writer: *mut pg_sys::BlockRefTableWriter) {
    let writer: *mut BlockRefTableWriter = writer.cast::<BlockRefTableWriter>();
    BlockRefTableFileTerminate(&raw mut (*writer).buffer);
    pfree(writer.cast::<c_void>());
}

/*
 * Allocate a standalone BlockRefTableEntry.
 *
 * When we're manipulating a full in-memory BlockRefTable, the entries are
 * part of the hash table and are allocated by simplehash. This routine is
 * used by callers that want to write out a BlockRefTable to a file without
 * needing to store the whole thing in memory at once.
 *
 * Entries allocated by this function can be manipulated using the functions
 * BlockRefTableEntrySetLimitBlock and BlockRefTableEntryMarkBlockModified
 * and then written using BlockRefTableWriteEntry and freed using
 * BlockRefTableFreeEntry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateBlockRefTableEntry(
    rlocator: RelFileLocator,
    forknum: ForkNumber,
) -> *mut pg_sys::BlockRefTableEntry {
    let entry: *mut BlockRefTableEntry = palloc0_object::<BlockRefTableEntry>();

    memcpy(
        (&raw mut (*entry).key.rlocator).cast::<c_void>(),
        (&raw const rlocator).cast::<c_void>(),
        size_of::<RelFileLocator>(),
    );
    (*entry).key.forknum = forknum;
    (*entry).limit_block = InvalidBlockNumber;

    entry.cast::<pg_sys::BlockRefTableEntry>()
}

/*
 * Update a BlockRefTableEntry with a new value for the "limit block" and
 * forget any equal-or-higher-numbered modified blocks.
 *
 * The "limit block" is the shortest known length of the relation within the
 * range of WAL records covered by this block reference table.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BlockRefTableEntrySetLimitBlock(
    entry: *mut pg_sys::BlockRefTableEntry,
    limit_block: BlockNumber,
) {
    pg_func!(BlockRefTableEntrySetLimitBlock);
    let entry: *mut BlockRefTableEntry = entry.cast::<BlockRefTableEntry>();
    let mut chunkno: c_uint;
    let limit_chunkno: c_uint;
    let limit_chunkoffset: c_uint;
    let limit_chunk: BlockRefTableChunk;

    /* If we already have an equal or lower limit block, do nothing. */
    if limit_block >= (*entry).limit_block {
        return;
    }

    /* Record the new limit block value. */
    (*entry).limit_block = limit_block;

    /*
     * Figure out which chunk would store the state of the new limit block,
     * and which offset within that chunk.
     */
    limit_chunkno = limit_block / BLOCKS_PER_CHUNK as c_uint;
    limit_chunkoffset = limit_block % BLOCKS_PER_CHUNK as c_uint;

    /*
     * If the number of chunks is not large enough for any blocks with equal
     * or higher block numbers to exist, then there is nothing further to do.
     */
    if limit_chunkno >= (*entry).nchunks {
        return;
    }

    /* Discard entire contents of any higher-numbered chunks. */
    chunkno = limit_chunkno + 1;
    while chunkno < (*entry).nchunks {
        *(*entry).chunk_usage.add(chunkno as usize) = 0;
        chunkno += 1;
    }

    /*
     * Next, we need to discard any offsets within the chunk that would
     * contain the limit_block. We must handle this differently depending on
     * whether the chunk that would contain limit_block is a bitmap or an
     * array of offsets.
     */
    limit_chunk = *(*entry).chunk_data.add(limit_chunkno as usize);
    if *(*entry).chunk_usage.add(limit_chunkno as usize) as usize == MAX_ENTRIES_PER_CHUNK {
        let mut chunkoffset: c_uint;

        /* It's a bitmap. Unset bits. */
        chunkoffset = limit_chunkoffset;
        while chunkoffset < BLOCKS_PER_CHUNK as c_uint {
            let w: *mut uint16 = limit_chunk.add(chunkoffset as usize / BLOCKS_PER_ENTRY);
            *w = (*w as c_int & !(1 << (chunkoffset as usize % BLOCKS_PER_ENTRY))) as uint16;
            chunkoffset += 1;
        }
    } else {
        let mut i: c_uint;
        let mut j: c_uint = 0;

        /* It's an offset array. Filter out large offsets. */
        i = 0;
        while i < *(*entry).chunk_usage.add(limit_chunkno as usize) as c_uint {
            Assert!(j <= i);
            if (*limit_chunk.add(i as usize) as c_uint) < limit_chunkoffset {
                *limit_chunk.add(j as usize) = *limit_chunk.add(i as usize);
                j += 1;
            }
            i += 1;
        }
        Assert!(j <= *(*entry).chunk_usage.add(limit_chunkno as usize) as c_uint);
        *(*entry).chunk_usage.add(limit_chunkno as usize) = j as uint16;
    }
}

/*
 * Mark a block in a given BlockRefTableEntry as known to have been modified.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* forknum is unused in the C too */
pub unsafe extern "C" fn BlockRefTableEntryMarkBlockModified(
    entry: *mut pg_sys::BlockRefTableEntry,
    forknum: ForkNumber,
    blknum: BlockNumber,
) {
    pg_func!(BlockRefTableEntryMarkBlockModified);
    let entry: *mut BlockRefTableEntry = entry.cast::<BlockRefTableEntry>();
    let chunkno: c_uint;
    let chunkoffset: c_uint;
    let mut i: c_uint;

    /*
     * Which chunk should store the state of this block? And what is the
     * offset of this block relative to the start of that chunk?
     */
    chunkno = blknum / BLOCKS_PER_CHUNK as c_uint;
    chunkoffset = blknum % BLOCKS_PER_CHUNK as c_uint;

    /*
     * If 'nchunks' isn't big enough for us to be able to represent the state
     * of this block, we need to enlarge our arrays.
     */
    if chunkno >= (*entry).nchunks {
        let mut max_chunks: c_uint;
        let extra_chunks: c_uint;

        /*
         * New array size is a power of 2, at least 16, big enough so that
         * chunkno will be a valid array index.
         */
        /* Max(16, entry->nchunks): the int is converted to unsigned */
        max_chunks = Max(16 as c_uint, (*entry).nchunks);
        while max_chunks < chunkno + 1 {
            max_chunks = max_chunks.wrapping_mul(2);
        }
        extra_chunks = max_chunks.wrapping_sub((*entry).nchunks);

        if (*entry).nchunks == 0 {
            (*entry).chunk_size = palloc0_array::<uint16>(max_chunks as Size);
            (*entry).chunk_usage = palloc0_array::<uint16>(max_chunks as Size);
            (*entry).chunk_data = palloc0_array::<BlockRefTableChunk>(max_chunks as Size);
        } else {
            (*entry).chunk_size = repalloc(
                (*entry).chunk_size.cast::<c_void>(),
                size_of::<uint16>().wrapping_mul(max_chunks as usize),
            )
            .cast::<uint16>();
            memset(
                (*entry)
                    .chunk_size
                    .add((*entry).nchunks as usize)
                    .cast::<c_void>(),
                0,
                (extra_chunks as usize).wrapping_mul(size_of::<uint16>()),
            );
            (*entry).chunk_usage = repalloc(
                (*entry).chunk_usage.cast::<c_void>(),
                size_of::<uint16>().wrapping_mul(max_chunks as usize),
            )
            .cast::<uint16>();
            memset(
                (*entry)
                    .chunk_usage
                    .add((*entry).nchunks as usize)
                    .cast::<c_void>(),
                0,
                (extra_chunks as usize).wrapping_mul(size_of::<uint16>()),
            );
            (*entry).chunk_data = repalloc(
                (*entry).chunk_data.cast::<c_void>(),
                size_of::<BlockRefTableChunk>().wrapping_mul(max_chunks as usize),
            )
            .cast::<BlockRefTableChunk>();
            memset(
                (*entry)
                    .chunk_data
                    .add((*entry).nchunks as usize)
                    .cast::<c_void>(),
                0,
                (extra_chunks as usize).wrapping_mul(size_of::<BlockRefTableChunk>()),
            );
        }
        (*entry).nchunks = max_chunks;
    }

    /*
     * If the chunk that covers this block number doesn't exist yet, create it
     * as an array and add the appropriate offset to it. We make it pretty
     * small initially, because there might only be 1 or a few block
     * references in this chunk and we don't want to use up too much memory.
     */
    if *(*entry).chunk_size.add(chunkno as usize) == 0 {
        *(*entry).chunk_data.add(chunkno as usize) =
            palloc_array::<uint16>(INITIAL_ENTRIES_PER_CHUNK as Size);
        *(*entry).chunk_size.add(chunkno as usize) = INITIAL_ENTRIES_PER_CHUNK as uint16;
        **(*entry).chunk_data.add(chunkno as usize) = chunkoffset as uint16;
        *(*entry).chunk_usage.add(chunkno as usize) = 1;
        return;
    }

    /*
     * If the number of entries in this chunk is already maximum, it must be a
     * bitmap. Just set the appropriate bit.
     */
    if *(*entry).chunk_usage.add(chunkno as usize) as usize == MAX_ENTRIES_PER_CHUNK {
        let chunk: BlockRefTableChunk = *(*entry).chunk_data.add(chunkno as usize);
        let w: *mut uint16 = chunk.add(chunkoffset as usize / BLOCKS_PER_ENTRY);

        *w = (*w as c_int | 1 << (chunkoffset as usize % BLOCKS_PER_ENTRY)) as uint16;
        return;
    }

    /*
     * There is an existing chunk and it's in array format. Let's find out
     * whether it already has an entry for this block. If so, we do not need
     * to do anything.
     */
    i = 0;
    while i < *(*entry).chunk_usage.add(chunkno as usize) as c_uint {
        if *(*(*entry).chunk_data.add(chunkno as usize)).add(i as usize) as c_uint == chunkoffset {
            return;
        }
        i += 1;
    }

    /*
     * If the number of entries currently used is one less than the maximum,
     * it's time to convert to bitmap format.
     */
    if *(*entry).chunk_usage.add(chunkno as usize) as usize == MAX_ENTRIES_PER_CHUNK - 1 {
        let newchunk: BlockRefTableChunk;
        let mut j: c_uint;

        /* Allocate a new chunk. */
        newchunk = palloc0(MAX_ENTRIES_PER_CHUNK * size_of::<uint16>()).cast::<uint16>();

        /* Set the bit for each existing entry. */
        j = 0;
        while j < *(*entry).chunk_usage.add(chunkno as usize) as c_uint {
            let coff: c_uint =
                *(*(*entry).chunk_data.add(chunkno as usize)).add(j as usize) as c_uint;
            let w: *mut uint16 = newchunk.add(coff as usize / BLOCKS_PER_ENTRY);

            *w = (*w as c_int | 1 << (coff as usize % BLOCKS_PER_ENTRY)) as uint16;
            j += 1;
        }

        /* Set the bit for the new entry. */
        let w: *mut uint16 = newchunk.add(chunkoffset as usize / BLOCKS_PER_ENTRY);
        *w = (*w as c_int | 1 << (chunkoffset as usize % BLOCKS_PER_ENTRY)) as uint16;

        /* Swap the new chunk into place and update metadata. */
        pfree((*(*entry).chunk_data.add(chunkno as usize)).cast::<c_void>());
        *(*entry).chunk_data.add(chunkno as usize) = newchunk;
        *(*entry).chunk_size.add(chunkno as usize) = MAX_ENTRIES_PER_CHUNK as uint16;
        *(*entry).chunk_usage.add(chunkno as usize) = MAX_ENTRIES_PER_CHUNK as uint16;
        return;
    }

    /*
     * OK, we currently have an array, and we don't need to convert to a
     * bitmap, but we do need to add a new element. If there's not enough
     * room, we'll have to expand the array.
     */
    if *(*entry).chunk_usage.add(chunkno as usize) == *(*entry).chunk_size.add(chunkno as usize) {
        let newsize: c_uint = (*(*entry).chunk_size.add(chunkno as usize) as c_int * 2) as c_uint;

        Assert!(newsize as usize <= MAX_ENTRIES_PER_CHUNK);
        *(*entry).chunk_data.add(chunkno as usize) = repalloc(
            (*(*entry).chunk_data.add(chunkno as usize)).cast::<c_void>(),
            (newsize as usize).wrapping_mul(size_of::<uint16>()),
        )
        .cast::<uint16>();
        *(*entry).chunk_size.add(chunkno as usize) = newsize as uint16;
    }

    /* Now we can add the new entry. */
    *(*(*entry).chunk_data.add(chunkno as usize))
        .add(*(*entry).chunk_usage.add(chunkno as usize) as usize) = chunkoffset as uint16;
    *(*entry).chunk_usage.add(chunkno as usize) += 1;
}

/*
 * Release memory for a BlockRefTableEntry that was created by
 * CreateBlockRefTableEntry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BlockRefTableFreeEntry(entry: *mut pg_sys::BlockRefTableEntry) {
    let entry: *mut BlockRefTableEntry = entry.cast::<BlockRefTableEntry>();
    if !(*entry).chunk_size.is_null() {
        pfree((*entry).chunk_size.cast::<c_void>());
        (*entry).chunk_size = null_mut();
    }

    if !(*entry).chunk_usage.is_null() {
        pfree((*entry).chunk_usage.cast::<c_void>());
        (*entry).chunk_usage = null_mut();
    }

    if !(*entry).chunk_data.is_null() {
        pfree((*entry).chunk_data.cast::<c_void>());
        (*entry).chunk_data = null_mut();
    }

    pfree(entry.cast::<c_void>());
}

/*
 * Comparator for BlockRefTableSerializedEntry objects.
 *
 * We make the tablespace OID the first column of the sort key to match
 * the on-disk tree structure.
 */
unsafe extern "C" fn BlockRefTableComparator(a: *const c_void, b: *const c_void) -> c_int {
    let sa: *const BlockRefTableSerializedEntry = a.cast::<BlockRefTableSerializedEntry>();
    let sb: *const BlockRefTableSerializedEntry = b.cast::<BlockRefTableSerializedEntry>();

    if (*sa).rlocator.spcOid > (*sb).rlocator.spcOid {
        return 1;
    }
    if (*sa).rlocator.spcOid < (*sb).rlocator.spcOid {
        return -1;
    }

    if (*sa).rlocator.dbOid > (*sb).rlocator.dbOid {
        return 1;
    }
    if (*sa).rlocator.dbOid < (*sb).rlocator.dbOid {
        return -1;
    }

    if (*sa).rlocator.relNumber > (*sb).rlocator.relNumber {
        return 1;
    }
    if (*sa).rlocator.relNumber < (*sb).rlocator.relNumber {
        return -1;
    }

    if (*sa).forknum > (*sb).forknum {
        return 1;
    }
    if (*sa).forknum < (*sb).forknum {
        return -1;
    }

    0
}

/*
 * Flush any buffered data out of a BlockRefTableBuffer.
 */
unsafe fn BlockRefTableFlush(buffer: *mut BlockRefTableBuffer) {
    (*buffer).io_callback.unwrap_unchecked()(
        (*buffer).io_callback_arg,
        (&raw mut (*buffer).data).cast::<c_void>(),
        (*buffer).used,
    );
    (*buffer).used = 0;
}

/*
 * Read data from a BlockRefTableBuffer, and update the running CRC
 * calculation for the returned data (but not any data that we may have
 * buffered but not yet actually returned).
 */
unsafe fn BlockRefTableRead(
    reader: *mut BlockRefTableReader,
    mut data: *mut c_void,
    mut length: c_int,
) {
    let buffer: *mut BlockRefTableBuffer = &raw mut (*reader).buffer;

    /* Loop until read is fully satisfied. */
    while length > 0 {
        if (*buffer).cursor < (*buffer).used {
            /*
             * If any buffered data is available, use that to satisfy as much
             * of the request as possible.
             */
            let bytes_to_copy: c_int = Min(length, (*buffer).used - (*buffer).cursor);
            let src: *const c_char = (&raw const (*buffer).data)
                .cast::<c_char>()
                .offset((*buffer).cursor as isize);

            memcpy(data, src.cast::<c_void>(), bytes_to_copy as usize);
            COMP_CRC32C(&raw mut (*buffer).crc, src, bytes_to_copy as usize);
            (*buffer).cursor += bytes_to_copy;
            data = data
                .cast::<c_char>()
                .offset(bytes_to_copy as isize)
                .cast::<c_void>();
            length -= bytes_to_copy;
        } else if length >= BUFSIZE {
            /*
             * If the request length is long, read directly into caller's
             * buffer.
             */
            let bytes_read: c_int;

            bytes_read =
                (*buffer).io_callback.unwrap_unchecked()((*buffer).io_callback_arg, data, length);
            COMP_CRC32C(&raw mut (*buffer).crc, data, bytes_read as usize);
            data = data
                .cast::<c_char>()
                .offset(bytes_read as isize)
                .cast::<c_void>();
            length = length.wrapping_sub(bytes_read);

            /* If we didn't get anything, that's bad. */
            if bytes_read == 0 {
                (*reader).error_callback.unwrap_unchecked()(
                    (*reader).error_callback_arg,
                    c"file \"%s\" ends unexpectedly".as_ptr().cast_mut(),
                    (*reader).error_filename,
                );
            }
        } else {
            /*
             * Refill our buffer.
             */
            (*buffer).used = (*buffer).io_callback.unwrap_unchecked()(
                (*buffer).io_callback_arg,
                (&raw mut (*buffer).data).cast::<c_void>(),
                BUFSIZE,
            );
            (*buffer).cursor = 0;

            /* If we didn't get anything, that's bad. */
            if (*buffer).used == 0 {
                (*reader).error_callback.unwrap_unchecked()(
                    (*reader).error_callback_arg,
                    c"file \"%s\" ends unexpectedly".as_ptr().cast_mut(),
                    (*reader).error_filename,
                );
            }
        }
    }
}

/*
 * Supply data to a BlockRefTableBuffer for write to the underlying File,
 * and update the running CRC calculation for that data.
 */
unsafe fn BlockRefTableWrite(buffer: *mut BlockRefTableBuffer, data: *mut c_void, length: c_int) {
    /* Update running CRC calculation. */
    COMP_CRC32C(&raw mut (*buffer).crc, data, length as usize);

    /* If the new data can't fit into the buffer, flush the buffer. */
    if (*buffer).used.wrapping_add(length) > BUFSIZE {
        (*buffer).io_callback.unwrap_unchecked()(
            (*buffer).io_callback_arg,
            (&raw mut (*buffer).data).cast::<c_void>(),
            (*buffer).used,
        );
        (*buffer).used = 0;
    }

    /* If the new data would fill the buffer, or more, write it directly. */
    if length >= BUFSIZE {
        (*buffer).io_callback.unwrap_unchecked()((*buffer).io_callback_arg, data, length);
        return;
    }

    /* Otherwise, copy the new data into the buffer. */
    memcpy(
        (&raw mut (*buffer).data)
            .cast::<c_char>()
            .offset((*buffer).used as isize)
            .cast::<c_void>(),
        data,
        length as usize,
    );
    (*buffer).used += length;
    Assert!((*buffer).used <= BUFSIZE);
}

/*
 * Generate the sentinel and CRC required at the end of a block reference
 * table file and flush them out of our internal buffer.
 */
unsafe fn BlockRefTableFileTerminate(buffer: *mut BlockRefTableBuffer) {
    let mut zentry: BlockRefTableSerializedEntry = core::mem::zeroed();
    let mut crc: pg_crc32c;

    /* Write a sentinel indicating that there are no more entries. */
    BlockRefTableWrite(
        buffer,
        (&raw mut zentry).cast::<c_void>(),
        size_of::<BlockRefTableSerializedEntry>() as c_int,
    );

    /*
     * Writing the checksum will perturb the ongoing checksum calculation, so
     * copy the state first and finalize the computation using the copy.
     */
    crc = (*buffer).crc;
    FIN_CRC32C(&raw mut crc);
    BlockRefTableWrite(
        buffer,
        (&raw mut crc).cast::<c_void>(),
        size_of::<pg_crc32c>() as c_int,
    );

    /* Flush any leftover data out of our buffer. */
    BlockRefTableFlush(buffer);
}
