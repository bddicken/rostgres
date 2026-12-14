/*-------------------------------------------------------------------------
 *
 * aset.rs
 *	  Allocation set definitions.
 *
 * AllocSet is our standard implementation of the abstract MemoryContext
 * type.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/mmgr/aset.rs
 *
 * Ported from aset.c.
 *
 * NOTE:
 *	This is a new (Feb. 05, 1999) implementation of the allocation set
 *	routines. AllocSet...() does not use OrderedSet...() any more.
 *	Instead it manages allocations in a block pool by itself, combining
 *	many small allocations in a few bigger blocks. AllocSetFree() normally
 *	doesn't free() memory really. It just add's the free'd area to some
 *	list for later reuse by AllocSetAlloc(). All memory blocks are free()'d
 *	at once on AllocSetReset(), which happens when the memory context gets
 *	destroyed.
 *				Jan Wieck
 *
 *	Performance improvement from Tom Lane, 8/99: for extremely large request
 *	sizes, we do want to be able to give the memory back to free() as soon
 *	as it is pfree()'d.  Otherwise we risk tying up a lot of memory in
 *	freelist entries that might never be usable.  This is specially needed
 *	when the caller is repeatedly repalloc()'ing a block bigger and bigger;
 *	the previous instances of the block were guaranteed to be wasted until
 *	AllocSetReset() under the old way.
 *
 *	Further improvement 12/00: as the code stood, request sizes in the
 *	midrange between "small" and "large" were handled very inefficiently,
 *	because any sufficiently large free chunk would be used to satisfy a
 *	request, even if it was much larger than necessary.  This led to more
 *	and more wasted space in allocated chunks over time.  To fix, get rid
 *	of the midrange behavior: we now handle only "small" power-of-2-size
 *	chunks as chunks.  Anything "large" is passed off to malloc().  Change
 *	the number of freelists to change the small/large boundary.
 *
 *-------------------------------------------------------------------------
 */

/*
 * The #ifdefs of the C on MEMORY_CONTEXT_CHECKING, CLOBBER_FREED_MEMORY,
 * RANDOMIZE_ALLOCATED_MEMORY and USE_VALGRIND are #[cfg]s of the same names
 * (see MANUAL_CFGS in src/pg_sys/build.rs and RULES.md, section 8).
 *
 * pg_noinline is #[inline(never)]; a static inline function is #[inline],
 * except that those on the allocation fast path, which the C compiler
 * inlines into the exported function so that its common path needs no
 * stack frame, are #[inline(always)].
 */

use core::ffi::*;
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::*;

use crate::mcxt::zero_alloc;

pg_check_decl!(AllocSetContextCreateInternal(_, _, _, _, _));
pg_check_decl!(AllocSetReset(_));
pg_check_decl!(AllocSetDelete(_));
pg_check_decl!(AllocSetAlloc(_, _, _));
pg_check_decl!(AllocSetFree(_));
pg_check_decl!(AllocSetRealloc(_, _, _));
pg_check_decl!(AllocSetGetChunkContext(_));
pg_check_decl!(AllocSetGetChunkSpace(_));
pg_check_decl!(AllocSetIsEmpty(_));
pg_check_decl!(AllocSetStats(_, _, _, _, _));
#[cfg(MEMORY_CONTEXT_CHECKING)]
pg_check_decl!(AllocSetCheck(_));

/*--------------------
 * Chunk freelist k holds chunks of size 1 << (k + ALLOC_MINBITS),
 * for k = 0 .. ALLOCSET_NUM_FREELISTS-1.
 *
 * Note that all chunks in the freelists have power-of-2 sizes.  This
 * improves recyclability: we may waste some space, but the wasted space
 * should stay pretty constant as requests are made and released.
 *
 * A request too large for the last freelist is handled by allocating a
 * dedicated block from malloc().  The block still has a block header and
 * chunk header, but when the chunk is freed we'll return the whole block
 * to malloc(), not put it on our freelists.
 *
 * CAUTION: ALLOC_MINBITS must be large enough so that
 * 1<<ALLOC_MINBITS is at least MAXALIGN,
 * or we may fail to align the smallest chunks adequately.
 * 8-byte alignment is enough on all currently known machines.  This 8-byte
 * minimum also allows us to store a pointer to the next freelist item within
 * the chunk of memory itself.
 *
 * With the current parameters, request sizes up to 8K are treated as chunks,
 * larger requests go into dedicated blocks.  Change ALLOCSET_NUM_FREELISTS
 * to adjust the boundary point; and adjust ALLOCSET_SEPARATE_THRESHOLD in
 * memutils.h to agree.  (Note: in contexts with small maxBlockSize, we may
 * set the allocChunkLimit to less than 8K, so as to avoid space wastage.)
 *--------------------
 */

/* The four are plain ints in the C. */
const ALLOC_MINBITS: c_int = 3; /* smallest chunk size is 8 bytes */
const ALLOCSET_NUM_FREELISTS: c_int = 11;
/* #define ALLOC_CHUNK_LIMIT	(1 << (ALLOCSET_NUM_FREELISTS-1+ALLOC_MINBITS)) */
const ALLOC_CHUNK_LIMIT: c_int = 1 << (ALLOCSET_NUM_FREELISTS - 1 + ALLOC_MINBITS);
/* Size of largest chunk that we use a fixed size for */
const ALLOC_CHUNK_FRACTION: c_int = 4;
/* We allow chunks to be at most 1/4 of maxBlockSize (less overhead) */

/* ALLOC_CHUNK_LIMIT must be equal to ALLOCSET_SEPARATE_THRESHOLD */
const _: () = assert!(
    ALLOC_CHUNK_LIMIT == ALLOCSET_SEPARATE_THRESHOLD,
    "ALLOC_CHUNK_LIMIT != ALLOCSET_SEPARATE_THRESHOLD"
);

/*--------------------
 * The first block allocated for an allocset has size initBlockSize.
 * Each time we have to allocate another block, we double the block size
 * (if possible, and without exceeding maxBlockSize), so as to reduce
 * the bookkeeping load on malloc().
 *
 * Blocks allocated to hold oversize chunks do not follow this rule, however;
 * they are just however big they need to be to hold that single chunk.
 *
 * Also, if a minContextSize is specified, the first block has that size,
 * and then initBlockSize is used for the next one.
 *--------------------
 */

/* #define ALLOC_BLOCKHDRSZ	MAXALIGN(sizeof(AllocBlockData)) */
const ALLOC_BLOCKHDRSZ: Size = MAXALIGN(size_of::<AllocBlockData>());
/* #define ALLOC_CHUNKHDRSZ	sizeof(MemoryChunk) */
const ALLOC_CHUNKHDRSZ: Size = size_of::<MemoryChunk>();
/*
 * #define FIRST_BLOCKHDRSZ	(MAXALIGN(sizeof(AllocSetContext)) + \
 *							 ALLOC_BLOCKHDRSZ)
 */
const FIRST_BLOCKHDRSZ: Size = MAXALIGN(size_of::<AllocSetContext>()) + ALLOC_BLOCKHDRSZ;

/* typedef struct AllocBlockData *AllocBlock;	/* forward reference */ */
type AllocBlock = *mut AllocBlockData;

/*
 * AllocPointer
 *		Aligned pointer which may be a member of an allocation set.
 */
type AllocPointer = *mut c_void;

/*
 * AllocFreeListLink
 *		When pfreeing memory, if we maintain a freelist for the given chunk's
 *		size then we use a AllocFreeListLink to point to the current item in
 *		the AllocSetContext's freelist and then set the given freelist element
 *		to point to the chunk being freed.
 */
#[repr(C)]
struct AllocFreeListLink {
    next: *mut MemoryChunk,
}

/*
 * Obtain a AllocFreeListLink for the given chunk.  Allocation sizes are
 * always at least sizeof(AllocFreeListLink), so we reuse the pointer's memory
 * itself to store the freelist link.
 *
 * #define GetFreeListLink(chkptr) \
 *	(AllocFreeListLink *) ((char *) (chkptr) + ALLOC_CHUNKHDRSZ)
 */
#[inline(always)]
fn GetFreeListLink(chkptr: *mut MemoryChunk) -> *mut AllocFreeListLink {
    (chkptr as *mut c_char).wrapping_add(ALLOC_CHUNKHDRSZ) as *mut AllocFreeListLink
}

/*
 * Validate a freelist index retrieved from a chunk header
 *
 * #define FreeListIdxIsValid(fidx) \
 *	((fidx) >= 0 && (fidx) < ALLOCSET_NUM_FREELISTS)
 *
 * Every caller passes an int.
 */
#[inline(always)]
fn FreeListIdxIsValid(fidx: c_int) -> bool {
    fidx >= 0 && fidx < ALLOCSET_NUM_FREELISTS
}

/*
 * Determine the size of the chunk based on the freelist index
 *
 * #define GetChunkSizeFromFreeListIdx(fidx) \
 *	((((Size) 1) << ALLOC_MINBITS) << (fidx))
 *
 * Every caller passes an int.  A Size shifted by an int is a Size.  The
 * shift is wrapping_shl: AllocSetCheck() applies the macro to the index
 * read from a chunk header that it has just reported invalid, where the C
 * shift is undefined and the compiled shift instruction (arm64 and x86-64
 * alike) uses the count modulo 64, as wrapping_shl does; a plain << would
 * trap in the cassert profile.
 */
#[inline(always)]
fn GetChunkSizeFromFreeListIdx(fidx: c_int) -> Size {
    ((1 as Size) << ALLOC_MINBITS).wrapping_shl(fidx as u32)
}

/*
 * set->freelist[fidx], as a pointer to the element.  The C indexes the array
 * without a bounds check, and in AllocSetFree() and AllocSetRealloc() the
 * index comes from the chunk header, checked by an Assert only; Rust's
 * indexing would panic where the C reads or writes past the array.
 */
#[inline(always)]
unsafe fn freelist_elem(set: AllocSet, fidx: c_int) -> *mut *mut MemoryChunk {
    (&raw mut (*set).freelist)
        .cast::<*mut MemoryChunk>()
        .wrapping_offset(fidx as isize)
}

/*
 * AllocSetContext is our standard implementation of MemoryContext.
 *
 * Note: header.isReset means there is nothing for AllocSetReset to do.
 * This is different from the aset being physically empty (empty blocks list)
 * because we will still have a keeper block.  It's also different from the set
 * being logically empty, because we don't attempt to detect pfree'ing the
 * last active chunk.
 *
 * memutils.h declares no AllocSetContext; nodes.h has only the tag
 * T_AllocSetContext.  The struct is the .c file's own.
 */
#[repr(C)]
struct AllocSetContext {
    header: MemoryContextData, /* Standard memory-context fields */
    /* Info about storage allocated in this context: */
    blocks: AllocBlock, /* head of list of blocks in this set */
    freelist: [*mut MemoryChunk; ALLOCSET_NUM_FREELISTS as usize], /* free chunk lists */
    /* Allocation parameters for this context: */
    initBlockSize: uint32,   /* initial block size */
    maxBlockSize: uint32,    /* maximum block size */
    nextBlockSize: uint32,   /* next block size to allocate */
    allocChunkLimit: uint32, /* effective chunk size limit */
    /* freelist this context could be put in, or -1 if not a candidate: */
    freeListIndex: c_int, /* index in context_freelists[], or -1 */
}

type AllocSet = *mut AllocSetContext;

/*
 * AllocBlock
 *		An AllocBlock is the unit of memory that is obtained by aset.c
 *		from malloc().  It contains one or more MemoryChunks, which are
 *		the units requested by palloc() and freed by pfree(). MemoryChunks
 *		cannot be returned to malloc() individually, instead they are put
 *		on freelists by pfree() and re-used by the next palloc() that has
 *		a matching request size.
 *
 *		AllocBlockData is the header data for a block --- the usable space
 *		within the block begins at the next alignment boundary.
 */
#[repr(C)]
struct AllocBlockData {
    aset: AllocSet,       /* aset that owns this block */
    prev: AllocBlock,     /* prev block in aset's blocks list, if any */
    next: AllocBlock,     /* next block in aset's blocks list, if any */
    freeptr: *mut c_char, /* start of free space in this block */
    endptr: *mut c_char,  /* end of space in this block */
}

/*
 * AllocSetIsValid
 *		True iff set is valid allocation set.
 *
 * #define AllocSetIsValid(set) \
 *	((set) && IsA(set, AllocSetContext))
 *
 * Generic: AllocSetIsEmpty() applies it to a MemoryContext.
 */
#[inline(always)]
unsafe fn AllocSetIsValid<T>(set: *mut T) -> bool {
    !set.is_null() && IsA(set, T_AllocSetContext)
}

/*
 * AllocBlockIsValid
 *		True iff block is valid block of allocation set.
 *
 * #define AllocBlockIsValid(block) \
 *	((block) && AllocSetIsValid((block)->aset))
 */
#[inline(always)]
unsafe fn AllocBlockIsValid(block: AllocBlock) -> bool {
    !block.is_null() && AllocSetIsValid((*block).aset)
}

/*
 * We always store external chunks on a dedicated block.  This makes fetching
 * the block from an external chunk easy since it's always the first and only
 * chunk on the block.
 *
 * #define ExternalChunkGetBlock(chunk) \
 *	(AllocBlock) ((char *) chunk - ALLOC_BLOCKHDRSZ)
 */
#[inline(always)]
fn ExternalChunkGetBlock(chunk: *mut MemoryChunk) -> AllocBlock {
    (chunk as *mut c_char).wrapping_sub(ALLOC_BLOCKHDRSZ) as AllocBlock
}

/*
 * Rather than repeatedly creating and deleting memory contexts, we keep some
 * freed contexts in freelists so that we can hand them out again with little
 * work.  Before putting a context in a freelist, we reset it so that it has
 * only its initial malloc chunk and no others.  To be a candidate for a
 * freelist, a context must have the same minContextSize/initBlockSize as
 * other contexts in the list; but its maxBlockSize is irrelevant since that
 * doesn't affect the size of the initial chunk.
 *
 * We currently provide one freelist for ALLOCSET_DEFAULT_SIZES contexts
 * and one for ALLOCSET_SMALL_SIZES contexts; the latter works for
 * ALLOCSET_START_SMALL_SIZES too, since only the maxBlockSize differs.
 *
 * Ordinarily, we re-use freelist contexts in last-in-first-out order, in
 * hopes of improving locality of reference.  But if there get to be too
 * many contexts in the list, we'd prefer to drop the most-recently-created
 * contexts in hopes of keeping the process memory map compact.
 * We approximate that by simply deleting all existing entries when the list
 * overflows, on the assumption that queries that allocate a lot of contexts
 * will probably free them in more or less reverse order of allocation.
 *
 * Contexts in a freelist are chained via their nextchild pointers.
 */
const MAX_FREE_CONTEXTS: c_int = 100; /* arbitrary limit on freelist length */

/*
 * Obtain the keeper block for an allocation set
 *
 * #define KeeperBlock(set) \
 *	((AllocBlock) (((char *) set) + MAXALIGN(sizeof(AllocSetContext))))
 */
#[inline(always)]
fn KeeperBlock(set: AllocSet) -> AllocBlock {
    (set as *mut c_char).wrapping_add(MAXALIGN(size_of::<AllocSetContext>())) as AllocBlock
}

/*
 * Check if the block is the keeper block of the given allocation set
 *
 * #define IsKeeperBlock(set, block) ((block) == (KeeperBlock(set)))
 */
#[inline(always)]
fn IsKeeperBlock(set: AllocSet, block: AllocBlock) -> bool {
    block == KeeperBlock(set)
}

#[repr(C)]
struct AllocSetFreeList {
    num_free: c_int,                  /* current list length */
    first_free: *mut AllocSetContext, /* list header */
}

/* context_freelists[0] is for default params, [1] for small params */
static mut context_freelists: [AllocSetFreeList; 2] = [
    AllocSetFreeList {
        num_free: 0,
        first_free: null_mut(),
    },
    AllocSetFreeList {
        num_free: 0,
        first_free: null_mut(),
    },
];

/* ----------
 * AllocSetFreeIndex -
 *
 *		Depending on the size of an allocation compute which freechunk
 *		list of the alloc set it belongs to.  Caller must have verified
 *		that size <= ALLOC_CHUNK_LIMIT.
 * ----------
 */
#[inline(always)]
unsafe fn AllocSetFreeIndex(size: Size) -> c_int {
    let idx: c_int;

    if size > (1 << ALLOC_MINBITS) as Size {
        /*----------
         * At this point we must compute ceil(log2(size >> ALLOC_MINBITS)).
         * This is the same as
         *		pg_leftmost_one_pos32((size - 1) >> ALLOC_MINBITS) + 1
         * or equivalently
         *		pg_leftmost_one_pos32(size - 1) - ALLOC_MINBITS + 1
         *
         * However, for platforms without intrinsic support, we duplicate the
         * logic here, allowing an additional optimization.  It's reasonable
         * to assume that ALLOC_CHUNK_LIMIT fits in 16 bits, so we can unroll
         * the byte-at-a-time loop in pg_leftmost_one_pos32 and just handle
         * the last two bytes.
         *
         * Yes, this function is enough of a hot-spot to make it worth this
         * much trouble.
         *----------
         */
        /*
         * #ifdef HAVE_BITSCAN_REVERSE: a symbol port/pg_bitutils.h derives
         * from pg_config.h; its twin is a constant, and both branches are
         * compiled.
         */
        if HAVE_BITSCAN_REVERSE {
            /* (uint32) size - 1 is computed in uint32; size > 8 */
            idx = pg_leftmost_one_pos32((size as uint32) - 1) - ALLOC_MINBITS + 1;
        } else {
            let t: uint32;
            let tsize: uint32;
            let mut idx_: c_int;

            /* Statically assert that we only have a 16-bit input value. */
            const _: () = assert!(
                ALLOC_CHUNK_LIMIT < (1 << 16),
                "ALLOC_CHUNK_LIMIT must be less than 64kB"
            );

            /* size_t arithmetic, then the assignment's truncation to uint32 */
            tsize = (size - 1) as uint32;
            t = tsize >> 8;
            /* pg_leftmost_one_pos[] is a uint8 array, unchecked in the C */
            idx_ = if t != 0 {
                *(&raw const pg_leftmost_one_pos)
                    .cast::<uint8>()
                    .wrapping_add(t as usize) as c_int
                    + 8
            } else {
                *(&raw const pg_leftmost_one_pos)
                    .cast::<uint8>()
                    .wrapping_add(tsize as usize) as c_int
            };
            idx_ -= ALLOC_MINBITS - 1;
            idx = idx_;
        }

        Assert!(idx < ALLOCSET_NUM_FREELISTS);
    } else {
        idx = 0;
    }

    idx
}

/* ----------
 * AllocSetFreeIndex -
 *
 *		Compute and return the multi-chunk block chunk size limit for the
 *		given maximum block size.
 * ----------
 */
#[inline]
fn AllocSetComputeChunkLimit(maxBlockSize: Size) -> uint32 {
    let mut allocChunkLimit: uint32;

    /*
     * Compute the allocation chunk size limit for this context.  It can't be
     * more than ALLOC_CHUNK_LIMIT because of the fixed number of freelists.
     * If maxBlockSize is small then requests exceeding the maxBlockSize, or
     * even a significant fraction of it, should be treated as large chunks
     * too.  For the typical case of maxBlockSize a power of 2, the chunk size
     * limit will be at most 1/8th maxBlockSize, so that given a stream of
     * requests that are all the maximum chunk size we will waste at most
     * 1/8th of the allocated space.
     *
     * Determine the maximum size that a chunk can be before we allocate an
     * entire AllocBlock dedicated for that chunk.  We set the absolute limit
     * of that size as ALLOC_CHUNK_LIMIT but we reduce it further so that we
     * can fit about ALLOC_CHUNK_FRACTION chunks this size on a maximally
     * sized block.  (We opt to keep allocChunkLimit a power-of-2 value
     * primarily for legacy reasons rather than calculating it so that exactly
     * ALLOC_CHUNK_FRACTION chunks fit on a maximally sized block.)
     */
    allocChunkLimit = ALLOC_CHUNK_LIMIT as uint32;
    /* uint32 + size_t is a size_t; the divisor converts to size_t */
    while (allocChunkLimit as Size).wrapping_add(ALLOC_CHUNKHDRSZ)
        > (maxBlockSize.wrapping_sub(ALLOC_BLOCKHDRSZ) / ALLOC_CHUNK_FRACTION as Size)
    {
        allocChunkLimit >>= 1;
    }

    allocChunkLimit
}

/*
 * Public routines
 */

/*
 * AllocSetContextCreateInternal
 *		Create a new AllocSet context.
 *
 * parent: parent context, or NULL if top-level context
 * name: name of context (must be statically allocated)
 * minContextSize: minimum context size
 * initBlockSize: initial allocation block size
 * maxBlockSize: maximum allocation block size
 *
 * Most callers should abstract the context size parameters using a macro
 * such as ALLOCSET_DEFAULT_SIZES.
 *
 * Note: don't call this directly; go through the wrapper macro
 * AllocSetContextCreate.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AllocSetContextCreateInternal(
    parent: MemoryContext,
    name: *const c_char,
    minContextSize: Size,
    initBlockSize: Size,
    maxBlockSize: Size,
) -> MemoryContext {
    let freeListIndex: c_int;
    let set: AllocSet;

    /* ensure MemoryChunk's size is properly maxaligned */
    const _: () = assert!(
        ALLOC_CHUNKHDRSZ == MAXALIGN(ALLOC_CHUNKHDRSZ),
        "sizeof(MemoryChunk) is not maxaligned"
    );
    /* check we have enough space to store the freelist link */
    const _: () = assert!(
        size_of::<AllocFreeListLink>() <= (1 << ALLOC_MINBITS) as usize,
        "sizeof(AllocFreeListLink) larger than minimum allocation size"
    );

    /*
     * First, validate allocation parameters.  Once these were regular runtime
     * tests and elog's, but in practice Asserts seem sufficient because
     * nobody varies their parameters at runtime.  We somewhat arbitrarily
     * enforce a minimum 1K block size.  We restrict the maximum block size to
     * MEMORYCHUNK_MAX_BLOCKOFFSET as MemoryChunks are limited to this in
     * regards to addressing the offset between the chunk and the block that
     * the chunk is stored on.  We would be unable to store the offset between
     * the chunk and block for any chunks that were beyond
     * MEMORYCHUNK_MAX_BLOCKOFFSET bytes into the block if the block was to be
     * larger than this.
     */
    Assert!(initBlockSize == MAXALIGN(initBlockSize) && initBlockSize >= 1024);
    Assert!(
        maxBlockSize == MAXALIGN(maxBlockSize)
            && maxBlockSize >= initBlockSize
            && AllocHugeSizeIsValid(maxBlockSize)
    ); /* must be safe to double */
    Assert!(
        minContextSize == 0
            || (minContextSize == MAXALIGN(minContextSize)
                && minContextSize >= 1024
                && minContextSize <= maxBlockSize)
    );
    Assert!(maxBlockSize as uint64 <= MEMORYCHUNK_MAX_BLOCKOFFSET);

    /*
     * Check whether the parameters match either available freelist.  We do
     * not need to demand a match of maxBlockSize.
     */
    if minContextSize == ALLOCSET_DEFAULT_MINSIZE as Size
        && initBlockSize == ALLOCSET_DEFAULT_INITSIZE as Size
    {
        freeListIndex = 0;
    } else if minContextSize == ALLOCSET_SMALL_MINSIZE as Size
        && initBlockSize == ALLOCSET_SMALL_INITSIZE as Size
    {
        freeListIndex = 1;
    } else {
        freeListIndex = -1;
    }

    /*
     * If a suitable freelist entry exists, just recycle that context.
     */
    if freeListIndex >= 0 {
        let freelist: *mut AllocSetFreeList = (&raw mut context_freelists)
            .cast::<AllocSetFreeList>()
            .add(freeListIndex as usize);

        if !(*freelist).first_free.is_null() {
            /* Remove entry from freelist */
            set = (*freelist).first_free;
            (*freelist).first_free = (*set).header.nextchild as AllocSet;
            (*freelist).num_free -= 1;

            /* nextBlockSize should have been reset in AllocSetReset() */
            Assert!((*set).nextBlockSize == (*set).initBlockSize);

            if (*set).maxBlockSize as Size != maxBlockSize {
                /*
                 * Update its maxBlockSize and allocChunkLimit; everything
                 * else should be OK.
                 */
                (*set).maxBlockSize = maxBlockSize as uint32;
                (*set).allocChunkLimit = AllocSetComputeChunkLimit(maxBlockSize);
            }

            /* Reinitialize its header, installing correct name and parent */
            MemoryContextCreate(
                set as MemoryContext,
                T_AllocSetContext,
                MCTX_ASET_ID,
                parent,
                name,
            );

            (*(set as MemoryContext)).mem_allocated =
                (*KeeperBlock(set)).endptr.offset_from(set as *mut c_char) as Size;

            return set as MemoryContext;
        }
    }

    /*
     * PERF: the rest, which mallocs a new context, is out of line, so that
     * taking a context from the freelist above needs no stack frame.
     */
    AllocSetContextCreateNew(
        parent,
        name,
        minContextSize,
        initBlockSize,
        maxBlockSize,
        freeListIndex,
    )
}

/* PERF: the second half of AllocSetContextCreateInternal() in 19.0 */
#[inline(never)]
unsafe fn AllocSetContextCreateNew(
    parent: MemoryContext,
    name: *const c_char,
    minContextSize: Size,
    initBlockSize: Size,
    maxBlockSize: Size,
    freeListIndex: c_int,
) -> MemoryContext {
    pg_func!(AllocSetContextCreateInternal);
    let mut firstBlockSize: Size;
    let set: AllocSet;
    let block: AllocBlock;

    /* Determine size of initial block */
    firstBlockSize = MAXALIGN(size_of::<AllocSetContext>()) + ALLOC_BLOCKHDRSZ + ALLOC_CHUNKHDRSZ;
    if minContextSize != 0 {
        firstBlockSize = Max(firstBlockSize, minContextSize);
    } else {
        firstBlockSize = Max(firstBlockSize, initBlockSize);
    }

    /*
     * Allocate the initial block.  Unlike other aset.c blocks, it starts with
     * the context header and its block header follows that.
     */
    set = malloc(firstBlockSize as _) as AllocSet;
    if set.is_null() {
        if !TopMemoryContext.is_null() {
            MemoryContextStats(TopMemoryContext);
        }
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of memory"),
            errdetail!("Failed while creating memory context \"%s\".", name)
        );
    }

    /*
     * Avoid writing code that can fail between here and MemoryContextCreate;
     * we'd leak the header/initial block if we ereport in this stretch.
     */

    /* Create a vpool associated with the context */
    VALGRIND_CREATE_MEMPOOL(set, 0, false);

    /*
     * Create a vchunk covering both the AllocSetContext struct and the keeper
     * block's header.  (Perhaps it would be more sensible for these to be two
     * separate vchunks, but doing that seems to tickle bugs in some versions
     * of Valgrind.)  We must have these vchunks, and also a vchunk for each
     * subsequently-added block header, so that Valgrind considers the
     * pointers within them while checking for leaked memory.  Note that
     * Valgrind doesn't distinguish between these vchunks and those created by
     * mcxt.c for the user-accessible-data chunks we allocate.
     */
    VALGRIND_MEMPOOL_ALLOC(set, set, FIRST_BLOCKHDRSZ);

    /* Fill in the initial block's block header */
    block = KeeperBlock(set);
    (*block).aset = set;
    (*block).freeptr = (block as *mut c_char).wrapping_add(ALLOC_BLOCKHDRSZ);
    (*block).endptr = (set as *mut c_char).wrapping_add(firstBlockSize);
    (*block).prev = null_mut();
    (*block).next = null_mut();

    /* Mark unallocated space NOACCESS; leave the block header alone. */
    VALGRIND_MAKE_MEM_NOACCESS(
        (*block).freeptr,
        (*block).endptr.offset_from((*block).freeptr) as Size,
    );

    /* Remember block as part of block list */
    (*set).blocks = block;

    /* Finish filling in aset-specific parts of the context header */
    MemSetAligned(
        &raw mut (*set).freelist,
        0,
        size_of::<[*mut MemoryChunk; ALLOCSET_NUM_FREELISTS as usize]>(),
    );

    (*set).initBlockSize = initBlockSize as uint32;
    (*set).maxBlockSize = maxBlockSize as uint32;
    (*set).nextBlockSize = initBlockSize as uint32;
    (*set).freeListIndex = freeListIndex;

    (*set).allocChunkLimit = AllocSetComputeChunkLimit(maxBlockSize);

    /* Finally, do the type-independent part of context creation */
    MemoryContextCreate(
        set as MemoryContext,
        T_AllocSetContext,
        MCTX_ASET_ID,
        parent,
        name,
    );

    (*(set as MemoryContext)).mem_allocated = firstBlockSize;

    set as MemoryContext
}

/*
 * AllocSetReset
 *		Frees all memory which is allocated in the given set.
 *
 * Actually, this routine has some discretion about what to do.
 * It should mark all allocated chunks freed, but it need not necessarily
 * give back all the resources the set owns.  Our actual implementation is
 * that we give back all but the "keeper" block (which we must keep, since
 * it shares a malloc chunk with the context header).  In this way, we don't
 * thrash malloc() when a context is repeatedly reset after small allocations,
 * which is typical behavior for per-tuple contexts.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AllocSetReset(context: MemoryContext) {
    let set: AllocSet = context as AllocSet;
    let block: AllocBlock;
    let keepersize: Size; /* PG_USED_FOR_ASSERTS_ONLY */

    Assert!(AllocSetIsValid(set));

    /* Check for corruption and leaks before freeing */
    #[cfg(MEMORY_CONTEXT_CHECKING)]
    AllocSetCheck(context);

    /* Remember keeper block size for Assert below */
    keepersize = (*KeeperBlock(set)).endptr.offset_from(set as *mut c_char) as Size;

    /* Clear chunk freelists */
    MemSetAligned(
        &raw mut (*set).freelist,
        0,
        size_of::<[*mut MemoryChunk; ALLOCSET_NUM_FREELISTS as usize]>(),
    );

    block = (*set).blocks;

    /* New blocks list will be just the keeper block */
    (*set).blocks = KeeperBlock(set);

    /*
     * PERF: when the keeper block is the only block, 19.0's loop runs once
     * and only resets it; doing that here, with the loop that frees blocks
     * (AllocSetResetBlocks()) out of line, lets a reset per row run without
     * a stack frame.
     */
    if block == KeeperBlock(set) && (*block).next.is_null() {
        AllocSetResetKeeperBlock(block);
        AllocSetResetEnd(context, keepersize);
    } else {
        AllocSetResetBlocks(context, block, keepersize);
    }
}

/*
 * PERF: the end of AllocSetReset() in 19.0, after its block loop; see there.
 */
#[inline(always)]
#[allow(unused_variables)]
unsafe fn AllocSetResetEnd(context: MemoryContext, keepersize: Size) {
    let set: AllocSet = context as AllocSet;

    Assert!((*context).mem_allocated == keepersize);

    /*
     * Instruct Valgrind to throw away all the vchunks associated with this
     * context, except for the one covering the AllocSetContext and
     * keeper-block header.  This gets rid of the vchunks for whatever user
     * data is getting discarded by the context reset.
     */
    VALGRIND_MEMPOOL_TRIM(set, set, FIRST_BLOCKHDRSZ);

    /* Reset block size allocation sequence, too */
    (*set).nextBlockSize = (*set).initBlockSize;
}

/*
 * PERF: the block loop of AllocSetReset() in 19.0, out of line; see there.
 */
#[inline(never)]
unsafe fn AllocSetResetBlocks(context: MemoryContext, mut block: AllocBlock, keepersize: Size) {
    let set: AllocSet = context as AllocSet;

    while !block.is_null() {
        let next: AllocBlock = (*block).next;

        if IsKeeperBlock(set, block) {
            AllocSetResetKeeperBlock(block);
        } else {
            /* Normal case, release the block */
            (*context).mem_allocated = (*context)
                .mem_allocated
                .wrapping_sub((*block).endptr.offset_from(block as *mut c_char) as Size);

            #[cfg(CLOBBER_FREED_MEMORY)]
            {
                wipe_mem(
                    block,
                    (*block).freeptr.offset_from(block as *mut c_char) as usize,
                );
            }

            /*
             * We need to free the block header's vchunk explicitly, although
             * the user-data vchunks within will go away in the TRIM below.
             * Otherwise Valgrind complains about leaked allocations.
             */
            VALGRIND_MEMPOOL_FREE(set, block);

            free(block as *mut c_void);
        }
        block = next;
    }

    AllocSetResetEnd(context, keepersize);
}

/*
 * PERF: the keeper block's branch of the loop of AllocSetReset() in 19.0.
 */
#[inline(always)]
unsafe fn AllocSetResetKeeperBlock(block: AllocBlock) {
    /* Reset the block, but don't return it to malloc */
    let datastart: *mut c_char = (block as *mut c_char).wrapping_add(ALLOC_BLOCKHDRSZ);

    #[cfg(CLOBBER_FREED_MEMORY)]
    {
        wipe_mem(datastart, (*block).freeptr.offset_from(datastart) as usize);
    }
    #[cfg(not(CLOBBER_FREED_MEMORY))]
    {
        /* wipe_mem() would have done this */
        VALGRIND_MAKE_MEM_NOACCESS(datastart, (*block).freeptr.offset_from(datastart) as Size);
    }
    (*block).freeptr = datastart;
    (*block).prev = null_mut();
    (*block).next = null_mut();
}

/*
 * AllocSetDelete
 *		Frees all memory which is allocated in the given set,
 *		in preparation for deletion of the set.
 *
 * Unlike AllocSetReset, this *must* free all resources of the set.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AllocSetDelete(context: MemoryContext) {
    /*
     * PERF: when the context goes on a freelist that has room, the usual
     * case, it is put there first and then reset, rather than the other way
     * round, so that the reset is a tail call and this needs no stack frame;
     * everything else is 19.0's code, in AllocSetDeleteOther().  The reset
     * does not look at the freelist or at header.nextchild, and without
     * MEMORY_CONTEXT_CHECKING (whose checks could warn) it cannot fail, so
     * the result is the same.  Builds with the checks run 19.0's order.
     */
    #[cfg(not(MEMORY_CONTEXT_CHECKING))]
    {
        let set: AllocSet = context as AllocSet;

        if (*set).freeListIndex >= 0 {
            let freelist: *mut AllocSetFreeList = (&raw mut context_freelists)
                .cast::<AllocSetFreeList>()
                .add((*set).freeListIndex as usize);

            if (*freelist).num_free < MAX_FREE_CONTEXTS {
                /* Now add the just-deleted context to the freelist. */
                (*set).header.nextchild = (*freelist).first_free as MemoryContext;
                (*freelist).first_free = set;
                (*freelist).num_free += 1;

                /*
                 * Reset the context, if it needs it, so that we aren't
                 * hanging on to more than the initial malloc chunk.
                 */
                if !(*context).isReset {
                    MemoryContextResetOnly(context);
                }
                return;
            }
        }
    }
    AllocSetDeleteOther(context);
}

/* PERF: AllocSetDelete() as 19.0 writes it; see there */
#[inline(never)]
unsafe fn AllocSetDeleteOther(context: MemoryContext) {
    let set: AllocSet = context as AllocSet;
    let mut block: AllocBlock = (*set).blocks;
    let keepersize: Size; /* PG_USED_FOR_ASSERTS_ONLY */

    Assert!(AllocSetIsValid(set));

    /* Check for corruption and leaks before freeing */
    #[cfg(MEMORY_CONTEXT_CHECKING)]
    AllocSetCheck(context);

    /* Remember keeper block size for Assert below */
    keepersize = (*KeeperBlock(set)).endptr.offset_from(set as *mut c_char) as Size;

    /*
     * If the context is a candidate for a freelist, put it into that freelist
     * instead of destroying it.
     */
    if (*set).freeListIndex >= 0 {
        let freelist: *mut AllocSetFreeList = (&raw mut context_freelists)
            .cast::<AllocSetFreeList>()
            .add((*set).freeListIndex as usize);

        /*
         * Reset the context, if it needs it, so that we aren't hanging on to
         * more than the initial malloc chunk.
         */
        if !(*context).isReset {
            MemoryContextResetOnly(context);
        }

        /*
         * If the freelist is full, just discard what's already in it.  See
         * comments with context_freelists[].
         */
        if (*freelist).num_free >= MAX_FREE_CONTEXTS {
            while !(*freelist).first_free.is_null() {
                let oldset: *mut AllocSetContext = (*freelist).first_free;

                (*freelist).first_free = (*oldset).header.nextchild as *mut AllocSetContext;
                (*freelist).num_free -= 1;

                /* Destroy the context's vpool --- see notes below */
                VALGRIND_DESTROY_MEMPOOL(oldset);

                /* All that remains is to free the header/initial block */
                free(oldset as *mut c_void);
            }
            Assert!((*freelist).num_free == 0);
        }

        /* Now add the just-deleted context to the freelist. */
        (*set).header.nextchild = (*freelist).first_free as MemoryContext;
        (*freelist).first_free = set;
        (*freelist).num_free += 1;

        return;
    }

    /* Free all blocks, except the keeper which is part of context header */
    while !block.is_null() {
        let next: AllocBlock = (*block).next;

        if !IsKeeperBlock(set, block) {
            (*context).mem_allocated = (*context)
                .mem_allocated
                .wrapping_sub((*block).endptr.offset_from(block as *mut c_char) as Size);
        }

        #[cfg(CLOBBER_FREED_MEMORY)]
        {
            wipe_mem(
                block,
                (*block).freeptr.offset_from(block as *mut c_char) as usize,
            );
        }

        if !IsKeeperBlock(set, block) {
            /* As in AllocSetReset, free block-header vchunks explicitly */
            VALGRIND_MEMPOOL_FREE(set, block);
            free(block as *mut c_void);
        }

        block = next;
    }

    Assert!((*context).mem_allocated == keepersize);

    /*
     * Destroy the vpool.  We don't seem to need to explicitly free the
     * initial block's header vchunk, nor any user-data vchunks that Valgrind
     * still knows about; they'll all go away automatically.
     */
    VALGRIND_DESTROY_MEMPOOL(set);

    /* Finally, free the context header, including the keeper block */
    free(set as *mut c_void);
}

/*
 * Helper for AllocSetAlloc() that allocates an entire block for the chunk.
 *
 * AllocSetAlloc()'s comment explains why this is separate.
 */
#[inline(never)]
unsafe fn AllocSetAllocLarge(context: MemoryContext, size: Size, flags: c_int) -> *mut c_void {
    let set: AllocSet = context as AllocSet;
    let block: AllocBlock;
    let chunk: *mut MemoryChunk;
    let chunk_size: Size;
    let blksize: Size;

    /* validate 'size' is within the limits for the given 'flags' */
    MemoryContextCheckSize(context, size, flags);

    #[cfg(MEMORY_CONTEXT_CHECKING)]
    {
        /* ensure there's always space for the sentinel byte */
        chunk_size = MAXALIGN(size.wrapping_add(1));
    }
    #[cfg(not(MEMORY_CONTEXT_CHECKING))]
    {
        chunk_size = MAXALIGN(size);
    }

    blksize = chunk_size
        .wrapping_add(ALLOC_BLOCKHDRSZ)
        .wrapping_add(ALLOC_CHUNKHDRSZ);
    block = malloc(blksize as _) as AllocBlock;
    if block.is_null() {
        return MemoryContextAllocationFailure(context, size, flags);
    }

    /* Make a vchunk covering the new block's header */
    VALGRIND_MEMPOOL_ALLOC(set, block, ALLOC_BLOCKHDRSZ);

    (*context).mem_allocated = (*context).mem_allocated.wrapping_add(blksize);

    (*block).aset = set;
    (*block).endptr = (block as *mut c_char).wrapping_add(blksize);
    (*block).freeptr = (*block).endptr;

    chunk = (block as *mut c_char).wrapping_add(ALLOC_BLOCKHDRSZ) as *mut MemoryChunk;

    /* mark the MemoryChunk as externally managed */
    MemoryChunkSetHdrMaskExternal(chunk, MCTX_ASET_ID);

    #[cfg(MEMORY_CONTEXT_CHECKING)]
    {
        (*chunk).requested_size = size;
        /* set mark to catch clobber of "unused" space */
        Assert!(size < chunk_size);
        set_sentinel(MemoryChunkGetPointer(chunk), size);
    }
    #[cfg(RANDOMIZE_ALLOCATED_MEMORY)]
    {
        /* fill the allocated space with junk */
        randomize_mem(MemoryChunkGetPointer(chunk) as *mut c_char, size);
    }

    /*
     * Stick the new block underneath the active allocation block, if any, so
     * that we don't lose the use of the space remaining therein.
     */
    if !(*set).blocks.is_null() {
        (*block).prev = (*set).blocks;
        (*block).next = (*(*set).blocks).next;
        if !(*block).next.is_null() {
            (*(*block).next).prev = block;
        }
        (*(*set).blocks).next = block;
    } else {
        (*block).prev = null_mut();
        (*block).next = null_mut();
        (*set).blocks = block;
    }

    /* Ensure any padding bytes are marked NOACCESS. */
    VALGRIND_MAKE_MEM_NOACCESS(
        (MemoryChunkGetPointer(chunk) as *mut c_char).wrapping_add(size),
        chunk_size.wrapping_sub(size),
    );

    /* Disallow access to the chunk header. */
    VALGRIND_MAKE_MEM_NOACCESS(chunk, ALLOC_CHUNKHDRSZ);

    MemoryChunkGetPointer(chunk)
}

/*
 * Small helper for allocating a new chunk from a chunk, to avoid duplicating
 * the code between AllocSetAlloc() and AllocSetAllocFromNewBlock().
 */
/* context is unused in the C too */
#[inline(always)]
#[allow(unused_variables)]
unsafe fn AllocSetAllocChunkFromBlock(
    context: MemoryContext,
    block: AllocBlock,
    size: Size,
    chunk_size: Size,
    fidx: c_int,
) -> *mut c_void {
    let chunk: *mut MemoryChunk;

    chunk = (*block).freeptr as *mut MemoryChunk;

    /* Prepare to initialize the chunk header. */
    VALGRIND_MAKE_MEM_UNDEFINED(chunk, ALLOC_CHUNKHDRSZ);

    (*block).freeptr = (*block)
        .freeptr
        .wrapping_add(chunk_size.wrapping_add(ALLOC_CHUNKHDRSZ));
    Assert!((*block).freeptr <= (*block).endptr);

    /* store the free list index in the value field */
    MemoryChunkSetHdrMask(chunk, block, fidx as Size, MCTX_ASET_ID);

    #[cfg(MEMORY_CONTEXT_CHECKING)]
    {
        (*chunk).requested_size = size;
        /* set mark to catch clobber of "unused" space */
        if size < chunk_size {
            set_sentinel(MemoryChunkGetPointer(chunk), size);
        }
    }
    #[cfg(RANDOMIZE_ALLOCATED_MEMORY)]
    {
        /* fill the allocated space with junk */
        randomize_mem(MemoryChunkGetPointer(chunk) as *mut c_char, size);
    }

    /* Ensure any padding bytes are marked NOACCESS. */
    VALGRIND_MAKE_MEM_NOACCESS(
        (MemoryChunkGetPointer(chunk) as *mut c_char).wrapping_add(size),
        chunk_size.wrapping_sub(size),
    );

    /* Disallow access to the chunk header. */
    VALGRIND_MAKE_MEM_NOACCESS(chunk, ALLOC_CHUNKHDRSZ);

    MemoryChunkGetPointer(chunk)
}

/*
 * Helper for AllocSetAlloc() that allocates a new block and returns a chunk
 * allocated from it.
 *
 * AllocSetAlloc()'s comment explains why this is separate.
 */
#[inline(never)]
unsafe fn AllocSetAllocFromNewBlock(
    context: MemoryContext,
    size: Size,
    flags: c_int,
    fidx: c_int,
) -> *mut c_void {
    let set: AllocSet = context as AllocSet;
    let mut block: AllocBlock;
    let mut availspace: Size;
    let mut blksize: Size;
    let required_size: Size;
    let chunk_size: Size;

    /* due to the keeper block set->blocks should always be valid */
    Assert!(!(*set).blocks.is_null());
    block = (*set).blocks;
    availspace = (*block).endptr.offset_from((*block).freeptr) as Size;

    /*
     * The existing active (top) block does not have enough room for the
     * requested allocation, but it might still have a useful amount of space
     * in it.  Once we push it down in the block list, we'll never try to
     * allocate more space from it. So, before we do that, carve up its free
     * space into chunks that we can put on the set's freelists.
     *
     * Because we can only get here when there's less than ALLOC_CHUNK_LIMIT
     * left in the block, this loop cannot iterate more than
     * ALLOCSET_NUM_FREELISTS-1 times.
     */
    while availspace >= ((1 << ALLOC_MINBITS) as Size + ALLOC_CHUNKHDRSZ) {
        let link: *mut AllocFreeListLink;
        let chunk: *mut MemoryChunk;
        let mut availchunk: Size = availspace - ALLOC_CHUNKHDRSZ;
        let mut a_fidx: c_int = AllocSetFreeIndex(availchunk);

        /*
         * In most cases, we'll get back the index of the next larger freelist
         * than the one we need to put this chunk on.  The exception is when
         * availchunk is exactly a power of 2.
         */
        if availchunk != GetChunkSizeFromFreeListIdx(a_fidx) {
            a_fidx -= 1;
            Assert!(a_fidx >= 0);
            availchunk = GetChunkSizeFromFreeListIdx(a_fidx);
        }

        chunk = (*block).freeptr as *mut MemoryChunk;

        /* Prepare to initialize the chunk header. */
        VALGRIND_MAKE_MEM_UNDEFINED(chunk, ALLOC_CHUNKHDRSZ);
        (*block).freeptr = (*block)
            .freeptr
            .wrapping_add(availchunk.wrapping_add(ALLOC_CHUNKHDRSZ));
        availspace = availspace.wrapping_sub(availchunk.wrapping_add(ALLOC_CHUNKHDRSZ));

        /* store the freelist index in the value field */
        MemoryChunkSetHdrMask(chunk, block, a_fidx as Size, MCTX_ASET_ID);
        #[cfg(MEMORY_CONTEXT_CHECKING)]
        {
            (*chunk).requested_size = InvalidAllocSize; /* mark it free */
        }
        /* push this chunk onto the free list */
        link = GetFreeListLink(chunk);

        VALGRIND_MAKE_MEM_DEFINED(link, size_of::<AllocFreeListLink>());
        (*link).next = *freelist_elem(set, a_fidx);
        VALGRIND_MAKE_MEM_NOACCESS(link, size_of::<AllocFreeListLink>());

        *freelist_elem(set, a_fidx) = chunk;
    }

    /*
     * The first such block has size initBlockSize, and we double the space in
     * each succeeding block, but not more than maxBlockSize.
     */
    blksize = (*set).nextBlockSize as Size;
    (*set).nextBlockSize <<= 1;
    if (*set).nextBlockSize > (*set).maxBlockSize {
        (*set).nextBlockSize = (*set).maxBlockSize;
    }

    /* Choose the actual chunk size to allocate */
    chunk_size = GetChunkSizeFromFreeListIdx(fidx);
    Assert!(chunk_size >= size);

    /*
     * If initBlockSize is less than ALLOC_CHUNK_LIMIT, we could need more
     * space... but try to keep it a power of 2.
     */
    required_size = chunk_size
        .wrapping_add(ALLOC_BLOCKHDRSZ)
        .wrapping_add(ALLOC_CHUNKHDRSZ);
    while blksize < required_size {
        blksize <<= 1;
    }

    /* Try to allocate it */
    block = malloc(blksize as _) as AllocBlock;

    /*
     * We could be asking for pretty big blocks here, so cope if malloc fails.
     * But give up if there's less than 1 MB or so available...
     */
    while block.is_null() && blksize > (1024 * 1024) as Size {
        blksize >>= 1;
        if blksize < required_size {
            break;
        }
        block = malloc(blksize as _) as AllocBlock;
    }

    if block.is_null() {
        return MemoryContextAllocationFailure(context, size, flags);
    }

    /* Make a vchunk covering the new block's header */
    VALGRIND_MEMPOOL_ALLOC(set, block, ALLOC_BLOCKHDRSZ);

    (*context).mem_allocated = (*context).mem_allocated.wrapping_add(blksize);

    (*block).aset = set;
    (*block).freeptr = (block as *mut c_char).wrapping_add(ALLOC_BLOCKHDRSZ);
    (*block).endptr = (block as *mut c_char).wrapping_add(blksize);

    /* Mark unallocated space NOACCESS. */
    VALGRIND_MAKE_MEM_NOACCESS((*block).freeptr, blksize.wrapping_sub(ALLOC_BLOCKHDRSZ));

    (*block).prev = null_mut();
    (*block).next = (*set).blocks;
    if !(*block).next.is_null() {
        (*(*block).next).prev = block;
    }
    (*set).blocks = block;

    AllocSetAllocChunkFromBlock(context, block, size, chunk_size, fidx)
}

/*
 * AllocSetAlloc
 *		Returns a pointer to allocated memory of given size or raises an ERROR
 *		on allocation failure, or returns NULL when flags contains
 *		MCXT_ALLOC_NO_OOM.
 *
 * No request may exceed:
 *		MAXALIGN_DOWN(SIZE_MAX) - ALLOC_BLOCKHDRSZ - ALLOC_CHUNKHDRSZ
 * All callers use a much-lower limit.
 *
 * Note: when using valgrind, it doesn't matter how the returned allocation
 * is marked, as mcxt.c will set it to UNDEFINED.  In some paths we will
 * return space that is marked NOACCESS - AllocSetRealloc has to beware!
 *
 * This function should only contain the most common code paths.  Everything
 * else should be in pg_noinline helper functions, thus avoiding the overhead
 * of creating a stack frame for the common cases.  Allocating memory is often
 * a bottleneck in many workloads, so avoiding stack frame setup is
 * worthwhile.  Helper functions should always directly return the newly
 * allocated memory so that we can just return that address directly as a tail
 * call.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AllocSetAlloc(
    context: MemoryContext,
    size: Size,
    flags: c_int,
) -> *mut c_void {
    AllocSetAllocImpl::<false>(context, size, flags)
}

/*
 * PERF: palloc0() of an AllocSet context, without a stack frame: the code of
 * AllocSetAlloc() followed by palloc0()'s zeroing of the chunk, which
 * palloc0() would otherwise do after AllocSetAlloc() returned.  The chunk
 * chosen and the bytes cleared are the same (see zero_alloc()); flags is 0,
 * as palloc0() passes it.
 */
#[inline(never)]
pub(crate) unsafe fn AllocSetAllocZero(context: MemoryContext, size: Size) -> *mut c_void {
    AllocSetAllocImpl::<true>(context, size, 0)
}

/* PERF: AllocSetAllocLarge(), then the zeroing of palloc0() */
#[inline(never)]
unsafe fn AllocSetAllocLargeZero(context: MemoryContext, size: Size, flags: c_int) -> *mut c_void {
    let ret: *mut c_void = AllocSetAllocLarge(context, size, flags);

    zero_alloc(ret, size)
}

/* PERF: AllocSetAllocFromNewBlock(), then the zeroing of palloc0() */
#[inline(never)]
unsafe fn AllocSetAllocFromNewBlockZero(
    context: MemoryContext,
    size: Size,
    flags: c_int,
    fidx: c_int,
) -> *mut c_void {
    let ret: *mut c_void = AllocSetAllocFromNewBlock(context, size, flags, fidx);

    zero_alloc(ret, size)
}

/*
 * PERF: the body of AllocSetAlloc() in 19.0, and with ZERO the zeroing of
 * palloc0() at each return (AllocSetAllocZero()).
 */
#[inline(always)]
unsafe fn AllocSetAllocImpl<const ZERO: bool>(
    context: MemoryContext,
    size: Size,
    flags: c_int,
) -> *mut c_void {
    let set: AllocSet = context as AllocSet;
    let block: AllocBlock;
    let chunk: *mut MemoryChunk;
    let fidx: c_int;
    let chunk_size: Size;
    let availspace: Size;

    Assert!(AllocSetIsValid(set));

    /* due to the keeper block set->blocks should never be NULL */
    Assert!(!(*set).blocks.is_null());

    /*
     * If requested size exceeds maximum for chunks we hand the request off to
     * AllocSetAllocLarge().
     */
    if size > (*set).allocChunkLimit as Size {
        if ZERO {
            return AllocSetAllocLargeZero(context, size, flags);
        }
        return AllocSetAllocLarge(context, size, flags);
    }

    /*
     * Request is small enough to be treated as a chunk.  Look in the
     * corresponding free list to see if there is a free chunk we could reuse.
     * If one is found, remove it from the free list, make it again a member
     * of the alloc set and return its data address.
     *
     * Note that we don't attempt to ensure there's space for the sentinel
     * byte here.  We expect a large proportion of allocations to be for sizes
     * which are already a power of 2.  If we were to always make space for a
     * sentinel byte in MEMORY_CONTEXT_CHECKING builds, then we'd end up
     * doubling the memory requirements for such allocations.
     */
    fidx = AllocSetFreeIndex(size);
    chunk = *freelist_elem(set, fidx);
    if !chunk.is_null() {
        let link: *mut AllocFreeListLink = GetFreeListLink(chunk);

        /* Allow access to the chunk header. */
        VALGRIND_MAKE_MEM_DEFINED(chunk, ALLOC_CHUNKHDRSZ);

        Assert!(fidx as Size == MemoryChunkGetValue(chunk));

        /* pop this chunk off the freelist */
        VALGRIND_MAKE_MEM_DEFINED(link, size_of::<AllocFreeListLink>());
        *freelist_elem(set, fidx) = (*link).next;
        VALGRIND_MAKE_MEM_NOACCESS(link, size_of::<AllocFreeListLink>());

        #[cfg(MEMORY_CONTEXT_CHECKING)]
        {
            (*chunk).requested_size = size;
            /* set mark to catch clobber of "unused" space */
            if size < GetChunkSizeFromFreeListIdx(fidx) {
                set_sentinel(MemoryChunkGetPointer(chunk), size);
            }
        }
        #[cfg(RANDOMIZE_ALLOCATED_MEMORY)]
        {
            /* fill the allocated space with junk */
            randomize_mem(MemoryChunkGetPointer(chunk) as *mut c_char, size);
        }

        /* Ensure any padding bytes are marked NOACCESS. */
        VALGRIND_MAKE_MEM_NOACCESS(
            (MemoryChunkGetPointer(chunk) as *mut c_char).wrapping_add(size),
            GetChunkSizeFromFreeListIdx(fidx).wrapping_sub(size),
        );

        /* Disallow access to the chunk header. */
        VALGRIND_MAKE_MEM_NOACCESS(chunk, ALLOC_CHUNKHDRSZ);

        if ZERO {
            return zero_alloc(MemoryChunkGetPointer(chunk), size);
        }
        return MemoryChunkGetPointer(chunk);
    }

    /*
     * Choose the actual chunk size to allocate.
     */
    chunk_size = GetChunkSizeFromFreeListIdx(fidx);
    Assert!(chunk_size >= size);

    block = (*set).blocks;
    availspace = (*block).endptr.offset_from((*block).freeptr) as Size;

    /*
     * If there is enough room in the active allocation block, we will put the
     * chunk into that block.  Else must start a new one.
     */
    if unlikely(availspace < (chunk_size + ALLOC_CHUNKHDRSZ)) {
        if ZERO {
            return AllocSetAllocFromNewBlockZero(context, size, flags, fidx);
        }
        return AllocSetAllocFromNewBlock(context, size, flags, fidx);
    }

    /* There's enough space on the current block, so allocate from that */
    if ZERO {
        let ret: *mut c_void = AllocSetAllocChunkFromBlock(context, block, size, chunk_size, fidx);

        return zero_alloc(ret, size);
    }
    AllocSetAllocChunkFromBlock(context, block, size, chunk_size, fidx)
}

/*
 * AllocSetFree
 *		Frees allocated memory; memory is removed from the set.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AllocSetFree(pointer: *mut c_void) {
    pg_func!(AllocSetFree);
    let set: AllocSet;
    let chunk: *mut MemoryChunk = PointerGetMemoryChunk(pointer);

    /* Allow access to the chunk header. */
    VALGRIND_MAKE_MEM_DEFINED(chunk, ALLOC_CHUNKHDRSZ);

    if MemoryChunkIsExternal(chunk) {
        /* Release single-chunk block. */
        let block: AllocBlock = ExternalChunkGetBlock(chunk);

        /*
         * Try to verify that we have a sane block pointer: the block header
         * should reference an aset and the freeptr should match the endptr.
         */
        if !AllocBlockIsValid(block) || (*block).freeptr != (*block).endptr {
            elog!(ERROR, "could not find block containing chunk %p", chunk);
        }

        set = (*block).aset;

        #[cfg(MEMORY_CONTEXT_CHECKING)]
        {
            /* Test for someone scribbling on unused space in chunk */
            Assert!(
                (*chunk).requested_size
                    < (*block).endptr.offset_from(pointer as *mut c_char) as Size
            );
            if !sentinel_ok(pointer, (*chunk).requested_size) {
                elog!(
                    WARNING,
                    "detected write past chunk end in %s %p",
                    (*set).header.name,
                    chunk
                );
            }
        }

        /* OK, remove block from aset's list and free it */
        if !(*block).prev.is_null() {
            (*(*block).prev).next = (*block).next;
        } else {
            (*set).blocks = (*block).next;
        }
        if !(*block).next.is_null() {
            (*(*block).next).prev = (*block).prev;
        }

        (*set).header.mem_allocated = (*set)
            .header
            .mem_allocated
            .wrapping_sub((*block).endptr.offset_from(block as *mut c_char) as Size);

        #[cfg(CLOBBER_FREED_MEMORY)]
        {
            wipe_mem(
                block,
                (*block).freeptr.offset_from(block as *mut c_char) as usize,
            );
        }

        /* As in AllocSetReset, free block-header vchunks explicitly */
        VALGRIND_MEMPOOL_FREE(set, block);

        free(block as *mut c_void);
    } else {
        AllocSetFreeChunk(pointer, chunk);
    }
}

/*
 * PERF: the branch of AllocSetFree() for a chunk that is not external, as
 * 19.0 writes it; AllocSetFree() and pfree() (through AllocSetFreeFromPfree())
 * both use it.
 */
#[inline(always)]
#[allow(unused_variables)] /* pointer: used by the checking code only */
unsafe fn AllocSetFreeChunk(pointer: *mut c_void, chunk: *mut MemoryChunk) {
    pg_func!(AllocSetFree);
    let set: AllocSet;
    let block: AllocBlock = MemoryChunkGetBlock(chunk) as AllocBlock;
    let fidx: c_int;
    let link: *mut AllocFreeListLink;

    /*
     * In this path, for speed reasons we just Assert that the referenced
     * block is good.  We can also Assert that the value field is sane.
     * Future field experience may show that these Asserts had better
     * become regular runtime test-and-elog checks.
     */
    Assert!(AllocBlockIsValid(block));
    set = (*block).aset;

    fidx = MemoryChunkGetValue(chunk) as c_int;
    Assert!(FreeListIdxIsValid(fidx));
    link = GetFreeListLink(chunk);

    /*
     * It might seem odd that we use elevel ERROR for double-pfree but
     * only WARNING for write-past-chunk-end.  But the two conditions are
     * not very comparable.  In the double-pfree case we can prevent
     * corruption before it happens; while if we let it go through, the
     * result would be a corrupted freelist that allows this chunk to get
     * re-allocated twice.  Thus the original bug could cascade into
     * hard-to-understand misbehavior that might manifest far away from
     * the actual source of the problem.  On the other hand, a write past
     * chunk end can be relatively benign if just a few bytes too many
     * were written: often, only padding or unused space gets affected.
     * Moreover, whatever damage was done is already done, and we're just
     * reporting after the fact with no ability to clean it up.  So just
     * warn, like AllocSetCheck would do if the chunk didn't get freed.
     */
    #[cfg(MEMORY_CONTEXT_CHECKING)]
    {
        /* Test for previously-freed chunk */
        if unlikely((*chunk).requested_size == InvalidAllocSize) {
            elog!(
                ERROR,
                "detected double pfree in %s %p",
                (*set).header.name,
                chunk
            );
        }
        /* Test for someone scribbling on unused space in chunk */
        if (*chunk).requested_size < GetChunkSizeFromFreeListIdx(fidx)
            && !sentinel_ok(pointer, (*chunk).requested_size)
        {
            elog!(
                WARNING,
                "detected write past chunk end in %s %p",
                (*set).header.name,
                chunk
            );
        }
    }

    #[cfg(CLOBBER_FREED_MEMORY)]
    {
        wipe_mem(pointer, GetChunkSizeFromFreeListIdx(fidx));
    }
    /* push this chunk onto the top of the free list */
    VALGRIND_MAKE_MEM_DEFINED(link, size_of::<AllocFreeListLink>());
    (*link).next = *freelist_elem(set, fidx);
    VALGRIND_MAKE_MEM_NOACCESS(link, size_of::<AllocFreeListLink>());
    *freelist_elem(set, fidx) = chunk;

    #[cfg(MEMORY_CONTEXT_CHECKING)]
    {
        /*
         * Reset requested_size to InvalidAllocSize in chunks that are on free
         * list.
         */
        (*chunk).requested_size = InvalidAllocSize;
    }
}

/*
 * PERF: pfree() of a chunk whose header names MCTX_ASET_ID, which is what
 * pfree() would reach through mcxt_methods[] (AllocSetFree()), inlined into
 * pfree(): the usual chunk is pushed on its freelist without a further call
 * and without a stack frame; an external chunk goes to AllocSetFree().
 */
#[inline(always)]
pub(crate) unsafe fn AllocSetFreeFromPfree(pointer: *mut c_void) {
    let chunk: *mut MemoryChunk = PointerGetMemoryChunk(pointer);

    /* Allow access to the chunk header. */
    VALGRIND_MAKE_MEM_DEFINED(chunk, ALLOC_CHUNKHDRSZ);

    if MemoryChunkIsExternal(chunk) {
        AllocSetFree(pointer);
    } else {
        AllocSetFreeChunk(pointer, chunk);
    }
}

/*
 * AllocSetRealloc
 *		Returns new pointer to allocated memory of given size or NULL if
 *		request could not be completed; this memory is added to the set.
 *		Memory associated with given pointer is copied into the new memory,
 *		and the old memory is freed.
 *
 * Without MEMORY_CONTEXT_CHECKING, we don't know the old request size.  This
 * makes our Valgrind client requests less-precise, hazarding false negatives.
 * (In principle, we could use VALGRIND_GET_VBITS() to rediscover the old
 * request size.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AllocSetRealloc(
    mut pointer: *mut c_void,
    size: Size,
    flags: c_int,
) -> *mut c_void {
    pg_func!(AllocSetRealloc);
    let mut block: AllocBlock;
    let set: AllocSet;
    let mut chunk: *mut MemoryChunk = PointerGetMemoryChunk(pointer);
    let oldchksize: Size;
    let fidx: c_int;

    /* Allow access to the chunk header. */
    VALGRIND_MAKE_MEM_DEFINED(chunk, ALLOC_CHUNKHDRSZ);

    if MemoryChunkIsExternal(chunk) {
        /*
         * The chunk must have been allocated as a single-chunk block.  Use
         * realloc() to make the containing block bigger, or smaller, with
         * minimum space wastage.
         */
        let newblock: AllocBlock;
        let chksize: Size;
        let blksize: Size;
        let oldblksize: Size;

        block = ExternalChunkGetBlock(chunk);

        /*
         * Try to verify that we have a sane block pointer: the block header
         * should reference an aset and the freeptr should match the endptr.
         */
        if !AllocBlockIsValid(block) || (*block).freeptr != (*block).endptr {
            elog!(ERROR, "could not find block containing chunk %p", chunk);
        }

        set = (*block).aset;

        /* only check size in paths where the limits could be hit */
        MemoryContextCheckSize(set as MemoryContext, size, flags);

        oldchksize = (*block).endptr.offset_from(pointer as *mut c_char) as Size;

        #[cfg(MEMORY_CONTEXT_CHECKING)]
        {
            /* Test for someone scribbling on unused space in chunk */
            Assert!((*chunk).requested_size < oldchksize);
            if !sentinel_ok(pointer, (*chunk).requested_size) {
                elog!(
                    WARNING,
                    "detected write past chunk end in %s %p",
                    (*set).header.name,
                    chunk
                );
            }
        }

        #[cfg(MEMORY_CONTEXT_CHECKING)]
        {
            /* ensure there's always space for the sentinel byte */
            chksize = MAXALIGN(size.wrapping_add(1));
        }
        #[cfg(not(MEMORY_CONTEXT_CHECKING))]
        {
            chksize = MAXALIGN(size);
        }

        /* Do the realloc */
        blksize = chksize
            .wrapping_add(ALLOC_BLOCKHDRSZ)
            .wrapping_add(ALLOC_CHUNKHDRSZ);
        oldblksize = (*block).endptr.offset_from(block as *mut c_char) as Size;

        newblock = realloc(block as *mut c_void, blksize as _) as AllocBlock;
        if newblock.is_null() {
            /* Disallow access to the chunk header. */
            VALGRIND_MAKE_MEM_NOACCESS(chunk, ALLOC_CHUNKHDRSZ);
            return MemoryContextAllocationFailure(&raw mut (*set).header, size, flags);
        }

        /*
         * Move the block-header vchunk explicitly.  (mcxt.c will take care of
         * moving the vchunk for the user data.)
         */
        VALGRIND_MEMPOOL_CHANGE(set, block, newblock, ALLOC_BLOCKHDRSZ);
        block = newblock;

        /* updated separately, not to underflow when (oldblksize > blksize) */
        (*set).header.mem_allocated = (*set).header.mem_allocated.wrapping_sub(oldblksize);
        (*set).header.mem_allocated = (*set).header.mem_allocated.wrapping_add(blksize);

        (*block).endptr = (block as *mut c_char).wrapping_add(blksize);
        (*block).freeptr = (*block).endptr;

        /* Update pointers since block has likely been moved */
        chunk = (block as *mut c_char).wrapping_add(ALLOC_BLOCKHDRSZ) as *mut MemoryChunk;
        pointer = MemoryChunkGetPointer(chunk);
        if !(*block).prev.is_null() {
            (*(*block).prev).next = block;
        } else {
            (*set).blocks = block;
        }
        if !(*block).next.is_null() {
            (*(*block).next).prev = block;
        }

        #[cfg(MEMORY_CONTEXT_CHECKING)]
        {
            #[cfg(RANDOMIZE_ALLOCATED_MEMORY)]
            {
                /*
                 * We can only randomize the extra space if we know the prior request.
                 * When using Valgrind, randomize_mem() also marks memory UNDEFINED.
                 */
                if size > (*chunk).requested_size {
                    randomize_mem(
                        (pointer as *mut c_char).wrapping_add((*chunk).requested_size),
                        size - (*chunk).requested_size,
                    );
                }
            }
            #[cfg(not(RANDOMIZE_ALLOCATED_MEMORY))]
            {
                /*
                 * If this is an increase, realloc() will have marked any
                 * newly-allocated part (from oldchksize to chksize) UNDEFINED, but we
                 * also need to adjust trailing bytes from the old allocation (from
                 * chunk->requested_size to oldchksize) as they are marked NOACCESS.
                 * Make sure not to mark too many bytes in case chunk->requested_size
                 * < size < oldchksize.
                 */
                #[cfg(USE_VALGRIND)]
                if Min(size, oldchksize) > (*chunk).requested_size {
                    VALGRIND_MAKE_MEM_UNDEFINED(
                        (pointer as *mut c_char).wrapping_add((*chunk).requested_size),
                        Min(size, oldchksize) - (*chunk).requested_size,
                    );
                }
            }

            (*chunk).requested_size = size;
            /* set mark to catch clobber of "unused" space */
            Assert!(size < chksize);
            set_sentinel(pointer, size);
        }
        #[cfg(not(MEMORY_CONTEXT_CHECKING))]
        {
            /*
             * We may need to adjust marking of bytes from the old allocation as
             * some of them may be marked NOACCESS.  We don't know how much of the
             * old chunk size was the requested size; it could have been as small
             * as one byte.  We have to be conservative and just mark the entire
             * old portion DEFINED.  Make sure not to mark memory beyond the new
             * allocation in case it's smaller than the old one.
             */
            VALGRIND_MAKE_MEM_DEFINED(pointer, Min(size, oldchksize));
        }

        /* Ensure any padding bytes are marked NOACCESS. */
        VALGRIND_MAKE_MEM_NOACCESS(
            (pointer as *mut c_char).wrapping_add(size),
            chksize.wrapping_sub(size),
        );

        /* Disallow access to the chunk header. */
        VALGRIND_MAKE_MEM_NOACCESS(chunk, ALLOC_CHUNKHDRSZ);

        return pointer;
    }

    block = MemoryChunkGetBlock(chunk) as AllocBlock;

    /*
     * In this path, for speed reasons we just Assert that the referenced
     * block is good. We can also Assert that the value field is sane. Future
     * field experience may show that these Asserts had better become regular
     * runtime test-and-elog checks.
     */
    Assert!(AllocBlockIsValid(block));
    set = (*block).aset;

    fidx = MemoryChunkGetValue(chunk) as c_int;
    Assert!(FreeListIdxIsValid(fidx));
    oldchksize = GetChunkSizeFromFreeListIdx(fidx);

    #[cfg(MEMORY_CONTEXT_CHECKING)]
    {
        /* See comments in AllocSetFree about uses of ERROR and WARNING here */
        /* Test for previously-freed chunk */
        if unlikely((*chunk).requested_size == InvalidAllocSize) {
            elog!(
                ERROR,
                "detected realloc of freed chunk in %s %p",
                (*set).header.name,
                chunk
            );
        }
        /* Test for someone scribbling on unused space in chunk */
        if (*chunk).requested_size < oldchksize && !sentinel_ok(pointer, (*chunk).requested_size) {
            elog!(
                WARNING,
                "detected write past chunk end in %s %p",
                (*set).header.name,
                chunk
            );
        }
    }

    /*
     * Chunk sizes are aligned to power of 2 in AllocSetAlloc().  Maybe the
     * allocated area already is >= the new size.  (In particular, we will
     * fall out here if the requested size is a decrease.)
     */
    if oldchksize >= size {
        #[cfg(MEMORY_CONTEXT_CHECKING)]
        {
            let oldrequest: Size = (*chunk).requested_size;

            #[cfg(RANDOMIZE_ALLOCATED_MEMORY)]
            {
                /* We can only fill the extra space if we know the prior request */
                if size > oldrequest {
                    randomize_mem(
                        (pointer as *mut c_char).wrapping_add(oldrequest),
                        size - oldrequest,
                    );
                }
            }

            (*chunk).requested_size = size;

            /*
             * If this is an increase, mark any newly-available part UNDEFINED.
             * Otherwise, mark the obsolete part NOACCESS.
             */
            if size > oldrequest {
                VALGRIND_MAKE_MEM_UNDEFINED(
                    (pointer as *mut c_char).wrapping_add(oldrequest),
                    size.wrapping_sub(oldrequest),
                );
            } else {
                VALGRIND_MAKE_MEM_NOACCESS(
                    (pointer as *mut c_char).wrapping_add(size),
                    oldchksize.wrapping_sub(size),
                );
            }

            /* set mark to catch clobber of "unused" space */
            if size < oldchksize {
                set_sentinel(pointer, size);
            }
        }
        #[cfg(not(MEMORY_CONTEXT_CHECKING))]
        {
            /*
             * We don't have the information to determine whether we're growing
             * the old request or shrinking it, so we conservatively mark the
             * entire new allocation DEFINED.
             */
            VALGRIND_MAKE_MEM_NOACCESS(pointer, oldchksize);
            VALGRIND_MAKE_MEM_DEFINED(pointer, size);
        }

        /* Disallow access to the chunk header. */
        VALGRIND_MAKE_MEM_NOACCESS(chunk, ALLOC_CHUNKHDRSZ);

        pointer
    } else {
        /*
         * Enlarge-a-small-chunk case.  We just do this by brute force, ie,
         * allocate a new chunk and copy the data.  Since we know the existing
         * data isn't huge, this won't involve any great memcpy expense, so
         * it's not worth being smarter.  (At one time we tried to avoid
         * memcpy when it was possible to enlarge the chunk in-place, but that
         * turns out to misbehave unpleasantly for repeated cycles of
         * palloc/repalloc/pfree: the eventually freed chunks go into the
         * wrong freelist for the next initial palloc request, and so we leak
         * memory indefinitely.  See pgsql-hackers archives for 2007-08-11.)
         */
        let newPointer: AllocPointer;
        let oldsize: Size;

        /* allocate new chunk (this also checks size is valid) */
        newPointer = AllocSetAlloc(set as MemoryContext, size, flags);

        /* leave immediately if request was not completed */
        if newPointer.is_null() {
            /* Disallow access to the chunk header. */
            VALGRIND_MAKE_MEM_NOACCESS(chunk, ALLOC_CHUNKHDRSZ);
            return MemoryContextAllocationFailure(set as MemoryContext, size, flags);
        }

        /*
         * AllocSetAlloc() may have returned a region that is still NOACCESS.
         * Change it to UNDEFINED for the moment; memcpy() will then transfer
         * definedness from the old allocation to the new.  If we know the old
         * allocation, copy just that much.  Otherwise, make the entire old
         * chunk defined to avoid errors as we copy the currently-NOACCESS
         * trailing bytes.
         */
        VALGRIND_MAKE_MEM_UNDEFINED(newPointer, size);
        #[cfg(MEMORY_CONTEXT_CHECKING)]
        {
            oldsize = (*chunk).requested_size;
        }
        #[cfg(not(MEMORY_CONTEXT_CHECKING))]
        {
            oldsize = oldchksize;
            VALGRIND_MAKE_MEM_DEFINED(pointer, oldsize);
        }

        /* transfer existing data (certain to fit) */
        libc::memcpy(newPointer, pointer, oldsize);

        /* free old chunk */
        AllocSetFree(pointer);

        newPointer
    }
}

/*
 * AllocSetGetChunkContext
 *		Return the MemoryContext that 'pointer' belongs to.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AllocSetGetChunkContext(pointer: *mut c_void) -> MemoryContext {
    let chunk: *mut MemoryChunk = PointerGetMemoryChunk(pointer);
    let block: AllocBlock;
    let set: AllocSet;

    /* Allow access to the chunk header. */
    VALGRIND_MAKE_MEM_DEFINED(chunk, ALLOC_CHUNKHDRSZ);

    if MemoryChunkIsExternal(chunk) {
        block = ExternalChunkGetBlock(chunk);
    } else {
        block = MemoryChunkGetBlock(chunk) as AllocBlock;
    }

    /* Disallow access to the chunk header. */
    VALGRIND_MAKE_MEM_NOACCESS(chunk, ALLOC_CHUNKHDRSZ);

    Assert!(AllocBlockIsValid(block));
    set = (*block).aset;

    &raw mut (*set).header
}

/*
 * AllocSetGetChunkSpace
 *		Given a currently-allocated chunk, determine the total space
 *		it occupies (including all memory-allocation overhead).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AllocSetGetChunkSpace(pointer: *mut c_void) -> Size {
    let chunk: *mut MemoryChunk = PointerGetMemoryChunk(pointer);
    let fidx: c_int;

    /* Allow access to the chunk header. */
    VALGRIND_MAKE_MEM_DEFINED(chunk, ALLOC_CHUNKHDRSZ);

    if MemoryChunkIsExternal(chunk) {
        let block: AllocBlock = ExternalChunkGetBlock(chunk);

        /* Disallow access to the chunk header. */
        VALGRIND_MAKE_MEM_NOACCESS(chunk, ALLOC_CHUNKHDRSZ);

        Assert!(AllocBlockIsValid(block));

        return (*block).endptr.offset_from(chunk as *mut c_char) as Size;
    }

    fidx = MemoryChunkGetValue(chunk) as c_int;
    Assert!(FreeListIdxIsValid(fidx));

    /* Disallow access to the chunk header. */
    VALGRIND_MAKE_MEM_NOACCESS(chunk, ALLOC_CHUNKHDRSZ);

    GetChunkSizeFromFreeListIdx(fidx).wrapping_add(ALLOC_CHUNKHDRSZ)
}

/*
 * AllocSetIsEmpty
 *		Is an allocset empty of any allocated space?
 */
#[unsafe(no_mangle)]
#[allow(clippy::needless_bool)]
pub unsafe extern "C" fn AllocSetIsEmpty(context: MemoryContext) -> bool {
    Assert!(AllocSetIsValid(context));

    /*
     * For now, we say "empty" only if the context is new or just reset. We
     * could examine the freelists to determine if all space has been freed,
     * but it's not really worth the trouble for present uses of this
     * functionality.
     */
    if (*context).isReset {
        return true;
    }
    false
}

/*
 * AllocSetStats
 *		Compute stats about memory consumption of an allocset.
 *
 * printfunc: if not NULL, pass a human-readable stats string to this.
 * passthru: pass this pointer through to printfunc.
 * totals: if not NULL, add stats about this context into *totals.
 * print_to_stderr: print stats to stderr if true, elog otherwise.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AllocSetStats(
    context: MemoryContext,
    printfunc: MemoryStatsPrintFunc,
    passthru: *mut c_void,
    totals: *mut MemoryContextCounters,
    print_to_stderr: bool,
) {
    let set: AllocSet = context as AllocSet;
    let mut nblocks: Size = 0;
    let mut freechunks: Size = 0;
    let mut totalspace: Size;
    let mut freespace: Size = 0;
    let mut block: AllocBlock;
    let mut fidx: c_int;

    Assert!(AllocSetIsValid(set));

    /* Include context header in totalspace */
    totalspace = MAXALIGN(size_of::<AllocSetContext>());

    block = (*set).blocks;
    while !block.is_null() {
        nblocks += 1;
        totalspace =
            totalspace.wrapping_add((*block).endptr.offset_from(block as *mut c_char) as Size);
        freespace = freespace.wrapping_add((*block).endptr.offset_from((*block).freeptr) as Size);
        block = (*block).next;
    }
    fidx = 0;
    while fidx < ALLOCSET_NUM_FREELISTS {
        let chksz: Size = GetChunkSizeFromFreeListIdx(fidx);
        let mut chunk: *mut MemoryChunk = *freelist_elem(set, fidx);

        while !chunk.is_null() {
            let link: *mut AllocFreeListLink = GetFreeListLink(chunk);

            /* Allow access to the chunk header. */
            VALGRIND_MAKE_MEM_DEFINED(chunk, ALLOC_CHUNKHDRSZ);
            Assert!(MemoryChunkGetValue(chunk) == fidx as Size);
            VALGRIND_MAKE_MEM_NOACCESS(chunk, ALLOC_CHUNKHDRSZ);

            freechunks += 1;
            freespace = freespace.wrapping_add(chksz + ALLOC_CHUNKHDRSZ);

            VALGRIND_MAKE_MEM_DEFINED(link, size_of::<AllocFreeListLink>());
            chunk = (*link).next;
            VALGRIND_MAKE_MEM_NOACCESS(link, size_of::<AllocFreeListLink>());
        }
        fidx += 1;
    }

    if printfunc.is_some() {
        let mut stats_string: [c_char; 200] = [0; 200]; /* uninitialized in the C */

        snprintf!(
            stats_string.as_mut_ptr(),
            size_of_val(&stats_string),
            "%zu total in %zu blocks; %zu free (%zu chunks); %zu used",
            totalspace,
            nblocks,
            freespace,
            freechunks,
            totalspace.wrapping_sub(freespace)
        );
        printfunc.unwrap_unchecked()(context, passthru, stats_string.as_ptr(), print_to_stderr);
    }

    if !totals.is_null() {
        (*totals).nblocks = (*totals).nblocks.wrapping_add(nblocks);
        (*totals).freechunks = (*totals).freechunks.wrapping_add(freechunks);
        (*totals).totalspace = (*totals).totalspace.wrapping_add(totalspace);
        (*totals).freespace = (*totals).freespace.wrapping_add(freespace);
    }
}

/*
 * AllocSetCheck
 *		Walk through chunks and check consistency of memory.
 *
 * NOTE: report errors as WARNING, *not* ERROR or FATAL.  Otherwise you'll
 * find yourself in an infinite loop when trouble occurs, because this
 * routine will be entered again when elog cleanup tries to release memory!
 */
#[cfg(MEMORY_CONTEXT_CHECKING)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AllocSetCheck(context: MemoryContext) {
    pg_func!(AllocSetCheck);
    let set: AllocSet = context as AllocSet;
    let name: *const c_char = (*set).header.name;
    let mut prevblock: AllocBlock;
    let mut block: AllocBlock;
    let mut total_allocated: Size = 0;

    prevblock = null_mut();
    block = (*set).blocks;
    while !block.is_null() {
        let mut bpoz: *mut c_char = (block as *mut c_char).wrapping_add(ALLOC_BLOCKHDRSZ);
        /* a ptrdiff_t, converted to Size by the initialization */
        let blk_used: Size = ((*block).freeptr as isize).wrapping_sub(bpoz as isize) as Size;
        let mut blk_data: Size = 0;
        let mut nchunks: Size = 0;
        let mut has_external_chunk: bool = false;

        if IsKeeperBlock(set, block) {
            total_allocated = total_allocated
                .wrapping_add((*block).endptr.offset_from(set as *mut c_char) as Size);
        } else {
            total_allocated = total_allocated
                .wrapping_add((*block).endptr.offset_from(block as *mut c_char) as Size);
        }

        /*
         * Empty block - empty can be keeper-block only
         */
        if blk_used == 0 {
            if !IsKeeperBlock(set, block) {
                elog!(
                    WARNING,
                    "problem in alloc set %s: empty block %p",
                    name,
                    block
                );
            }
        }

        /*
         * Check block header fields
         */
        if (*block).aset != set
            || (*block).prev != prevblock
            || (*block).freeptr < bpoz
            || (*block).freeptr > (*block).endptr
        {
            elog!(
                WARNING,
                "problem in alloc set %s: corrupt header in block %p",
                name,
                block
            );
        }

        /*
         * Chunk walker
         */
        while bpoz < (*block).freeptr {
            let chunk: *mut MemoryChunk = bpoz as *mut MemoryChunk;
            let chsize: Size;
            let dsize: Size;

            /* Allow access to the chunk header. */
            VALGRIND_MAKE_MEM_DEFINED(chunk, ALLOC_CHUNKHDRSZ);

            if MemoryChunkIsExternal(chunk) {
                /* aligned chunk size */
                chsize = ((*block).endptr as isize)
                    .wrapping_sub(MemoryChunkGetPointer(chunk) as isize)
                    as Size;
                has_external_chunk = true;

                /* make sure this chunk consumes the entire block */
                if chsize.wrapping_add(ALLOC_CHUNKHDRSZ) != blk_used {
                    elog!(
                        WARNING,
                        "problem in alloc set %s: bad single-chunk %p in block %p",
                        name,
                        chunk,
                        block
                    );
                }
            } else {
                let fidx: c_int = MemoryChunkGetValue(chunk) as c_int;

                if !FreeListIdxIsValid(fidx) {
                    elog!(
                        WARNING,
                        "problem in alloc set %s: bad chunk size for chunk %p in block %p",
                        name,
                        chunk,
                        block
                    );
                }

                chsize = GetChunkSizeFromFreeListIdx(fidx); /* aligned chunk size */

                /*
                 * Check the stored block offset correctly references this
                 * block.
                 */
                if block != MemoryChunkGetBlock(chunk) as AllocBlock {
                    elog!(
                        WARNING,
                        "problem in alloc set %s: bad block offset for chunk %p in block %p",
                        name,
                        chunk,
                        block
                    );
                }
            }
            dsize = (*chunk).requested_size; /* real data */

            /* an allocated chunk's requested size must be <= the chsize */
            if dsize != InvalidAllocSize && dsize > chsize {
                elog!(
                    WARNING,
                    "problem in alloc set %s: req size > alloc size for chunk %p in block %p",
                    name,
                    chunk,
                    block
                );
            }

            /* chsize must not be smaller than the first freelist's size */
            if chsize < (1 << ALLOC_MINBITS) as Size {
                elog!(
                    WARNING,
                    "problem in alloc set %s: bad size %zu for chunk %p in block %p",
                    name,
                    chsize,
                    chunk,
                    block
                );
            }

            /*
             * Check for overwrite of padding space in an allocated chunk.
             */
            if dsize != InvalidAllocSize
                && dsize < chsize
                && !sentinel_ok(chunk, ALLOC_CHUNKHDRSZ.wrapping_add(dsize))
            {
                elog!(
                    WARNING,
                    "problem in alloc set %s: detected write past chunk end in block %p, chunk %p",
                    name,
                    block,
                    chunk
                );
            }

            /* if chunk is allocated, disallow access to the chunk header */
            if dsize != InvalidAllocSize {
                VALGRIND_MAKE_MEM_NOACCESS(chunk, ALLOC_CHUNKHDRSZ);
            }

            blk_data = blk_data.wrapping_add(chsize);
            nchunks += 1;

            bpoz = bpoz.wrapping_add(ALLOC_CHUNKHDRSZ.wrapping_add(chsize));
        }

        if blk_data.wrapping_add(nchunks.wrapping_mul(ALLOC_CHUNKHDRSZ)) != blk_used {
            elog!(
                WARNING,
                "problem in alloc set %s: found inconsistent memory block %p",
                name,
                block
            );
        }

        if has_external_chunk && nchunks > 1 {
            elog!(
                WARNING,
                "problem in alloc set %s: external chunk on non-dedicated block %p",
                name,
                block
            );
        }

        prevblock = block;
        block = (*block).next;
    }

    Assert!(total_allocated == (*context).mem_allocated);
}

/* MEMORY_CONTEXT_CHECKING */
