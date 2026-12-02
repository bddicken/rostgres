/*-------------------------------------------------------------------------
 *
 * bump.rs
 *	  Bump allocator definitions.
 *
 * Bump is a MemoryContext implementation designed for memory usages which
 * require allocating a large number of chunks, none of which ever need to be
 * pfree'd or realloc'd.  Chunks allocated by this context have no chunk header
 * and operations which ordinarily require looking at the chunk header cannot
 * be performed.  For example, pfree, realloc, GetMemoryChunkSpace and
 * GetMemoryChunkContext are all not possible with bump allocated chunks.  The
 * only way to release memory allocated by this context type is to reset or
 * delete the context.
 *
 * Portions Copyright (c) 2024-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/utils/mmgr/bump.rs
 *
 * Ported from bump.c.
 *
 *
 *	Bump is best suited to cases which require a large number of short-lived
 *	chunks where performance matters.  Because bump allocated chunks don't
 *	have a chunk header, it can fit more chunks on each block.  This means we
 *	can do more with less memory and fewer cache lines.  The reason it's best
 *	suited for short-lived usages of memory is that ideally, pointers to bump
 *	allocated chunks won't be visible to a large amount of code.  The more
 *	code that operates on memory allocated by this allocator, the more chances
 *	that some code will try to perform a pfree or one of the other operations
 *	which are made impossible due to the lack of chunk header.  In order to
 *	detect accidental usage of the various disallowed operations, we do add a
 *	MemoryChunk chunk header in MEMORY_CONTEXT_CHECKING builds and have the
 *	various disallowed functions raise an ERROR.
 *
 *	Allocations are MAXALIGNed.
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

use pg_sys::*;

pg_check_decl!(BumpContextCreate(_, _, _, _, _));
pg_check_decl!(BumpReset(_));
pg_check_decl!(BumpDelete(_));
pg_check_decl!(BumpAlloc(_, _, _));
pg_check_decl!(BumpFree(_));
pg_check_decl!(BumpRealloc(_, _, _));
pg_check_decl!(BumpGetChunkContext(_));
pg_check_decl!(BumpGetChunkSpace(_));
pg_check_decl!(BumpIsEmpty(_));
pg_check_decl!(BumpStats(_, _, _, _, _));
#[cfg(MEMORY_CONTEXT_CHECKING)]
pg_check_decl!(BumpCheck(_));

/* #define Bump_BLOCKHDRSZ		MAXALIGN(sizeof(BumpBlock)) */
const Bump_BLOCKHDRSZ: Size = MAXALIGN(size_of::<BumpBlock>());
/*
 * #define FIRST_BLOCKHDRSZ	(MAXALIGN(sizeof(BumpContext)) + \
 *							 Bump_BLOCKHDRSZ)
 */
const FIRST_BLOCKHDRSZ: Size = MAXALIGN(size_of::<BumpContext>()) + Bump_BLOCKHDRSZ;

/* No chunk header unless built with MEMORY_CONTEXT_CHECKING */
/* #define Bump_CHUNKHDRSZ	sizeof(MemoryChunk) */
#[cfg(MEMORY_CONTEXT_CHECKING)]
const Bump_CHUNKHDRSZ: Size = size_of::<MemoryChunk>();
/*
 * #define Bump_CHUNKHDRSZ	0
 *
 * An int in the C.  It is a Size here: every expression it takes part in has
 * a Size operand, or (allocChunkLimit + Bump_CHUNKHDRSZ, a uint32 sum in the
 * C) is converted to Size at once, and adding 0 cannot wrap in either width.
 */
#[cfg(not(MEMORY_CONTEXT_CHECKING))]
const Bump_CHUNKHDRSZ: Size = 0;

/* #define Bump_CHUNK_FRACTION	8 */
const Bump_CHUNK_FRACTION: c_int = 8;

/*
 * The keeper block is allocated in the same allocation as the set
 *
 * #define KeeperBlock(set) ((BumpBlock *) ((char *) (set) + \
 *			MAXALIGN(sizeof(BumpContext))))
 */
#[inline(always)]
fn KeeperBlock(set: *mut BumpContext) -> *mut BumpBlock {
    (set as *mut c_char).wrapping_add(MAXALIGN(size_of::<BumpContext>())) as *mut BumpBlock
}
/* #define IsKeeperBlock(set, blk) (KeeperBlock(set) == (blk)) */
#[inline(always)]
fn IsKeeperBlock(set: *mut BumpContext, blk: *mut BumpBlock) -> bool {
    KeeperBlock(set) == blk
}

/* typedef struct BumpBlock BumpBlock; /* forward reference */ */

/*
 * memutils.h declares no BumpContext; nodes.h has only the tag
 * T_BumpContext.  The struct is the .c file's own.
 */
#[repr(C)]
struct BumpContext {
    header: MemoryContextData, /* Standard memory-context fields */

    /* Bump context parameters */
    initBlockSize: uint32,   /* initial block size */
    maxBlockSize: uint32,    /* maximum block size */
    nextBlockSize: uint32,   /* next block size to allocate */
    allocChunkLimit: uint32, /* effective chunk size limit */

    blocks: dlist_head, /* list of blocks with the block currently
                         * being filled at the head */
}

/*
 * BumpBlock
 *		BumpBlock is the unit of memory that is obtained by bump.c from
 *		malloc().  It contains zero or more allocations, which are the
 *		units requested by palloc().
 */
#[repr(C)]
struct BumpBlock {
    node: dlist_node, /* doubly-linked list of blocks */
    #[cfg(MEMORY_CONTEXT_CHECKING)]
    context: *mut BumpContext, /* pointer back to the owning context */
    freeptr: *mut c_char, /* start of free space in this block */
    endptr: *mut c_char, /* end of space in this block */
}

/*
 * BumpIsValid
 *		True iff set is valid bump context.
 *
 * #define BumpIsValid(set) \
 *	((set) && IsA(set, BumpContext))
 */
#[inline(always)]
unsafe fn BumpIsValid(set: *mut BumpContext) -> bool {
    !set.is_null() && IsA(set, T_BumpContext)
}

/*
 * We always store external chunks on a dedicated block.  This makes fetching
 * the block from an external chunk easy since it's always the first and only
 * chunk on the block.
 *
 * #define ExternalChunkGetBlock(chunk) \
 *	(BumpBlock *) ((char *) chunk - Bump_BLOCKHDRSZ)
 *
 * Used only by BumpCheck().
 */
#[cfg(MEMORY_CONTEXT_CHECKING)]
#[inline(always)]
fn ExternalChunkGetBlock(chunk: *mut MemoryChunk) -> *mut BumpBlock {
    (chunk as *mut c_char).wrapping_sub(Bump_BLOCKHDRSZ) as *mut BumpBlock
}

/* Inlined helper functions */
/* (the C's prototypes of BumpBlockInit() and the others: not needed in Rust) */

/*
 * BumpContextCreate
 *		Create a new Bump context.
 *
 * parent: parent context, or NULL if top-level context
 * name: name of context (must be statically allocated)
 * minContextSize: minimum context size
 * initBlockSize: initial allocation block size
 * maxBlockSize: maximum allocation block size
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BumpContextCreate(
    parent: MemoryContext,
    name: *const c_char,
    minContextSize: Size,
    initBlockSize: Size,
    maxBlockSize: Size,
) -> MemoryContext {
    pg_func!(BumpContextCreate);
    let firstBlockSize: Size;
    let mut allocSize: Size;
    let set: *mut BumpContext;
    let block: *mut BumpBlock;

    /* ensure MemoryChunk's size is properly maxaligned */
    const _: () = assert!(
        Bump_CHUNKHDRSZ == MAXALIGN(Bump_CHUNKHDRSZ),
        "sizeof(MemoryChunk) is not maxaligned"
    );

    /*
     * First, validate allocation parameters.  Asserts seem sufficient because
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

    /* Determine size of initial block */
    allocSize = MAXALIGN(size_of::<BumpContext>()) + Bump_BLOCKHDRSZ + Bump_CHUNKHDRSZ;
    if minContextSize != 0 {
        allocSize = Max(allocSize, minContextSize);
    } else {
        allocSize = Max(allocSize, initBlockSize);
    }

    /*
     * Allocate the initial block.  Unlike other bump.c blocks, it starts with
     * the context header and its block header follows that.
     */
    set = malloc(allocSize as _) as *mut BumpContext;
    if set.is_null() {
        MemoryContextStats(TopMemoryContext);
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of memory"),
            errdetail!("Failed while creating memory context \"%s\".", name)
        );
    }

    /*
     * Avoid writing code that can fail between here and MemoryContextCreate;
     * we'd leak the header and initial block if we ereport in this stretch.
     */

    /* See comments about Valgrind interactions in aset.c */
    VALGRIND_CREATE_MEMPOOL(set, 0, false);
    /* This vchunk covers the BumpContext and the keeper block header */
    VALGRIND_MEMPOOL_ALLOC(set, set, FIRST_BLOCKHDRSZ);

    dlist_init(&raw mut (*set).blocks);

    /* Fill in the initial block's block header */
    block = KeeperBlock(set);
    /* determine the block size and initialize it */
    firstBlockSize = allocSize - MAXALIGN(size_of::<BumpContext>());
    BumpBlockInit(set, block, firstBlockSize);

    /* add it to the doubly-linked list of blocks */
    dlist_push_head(&raw mut (*set).blocks, &raw mut (*block).node);

    /*
     * Fill in BumpContext-specific header fields.  The Asserts above should
     * ensure that these all fit inside a uint32.
     */
    (*set).initBlockSize = initBlockSize as uint32;
    (*set).maxBlockSize = maxBlockSize as uint32;
    (*set).nextBlockSize = initBlockSize as uint32;

    /*
     * Compute the allocation chunk size limit for this context.
     *
     * Limit the maximum size a non-dedicated chunk can be so that we can fit
     * at least Bump_CHUNK_FRACTION of chunks this big onto the maximum sized
     * block.  We must further limit this value so that it's no more than
     * MEMORYCHUNK_MAX_VALUE.  We're unable to have non-external chunks larger
     * than that value as we store the chunk size in the MemoryChunk 'value'
     * field in the call to MemoryChunkSetHdrMask().
     */
    /* Min() of a Size and a uint64, both unsigned long; stored in a uint32 */
    (*set).allocChunkLimit = Min(maxBlockSize as uint64, MEMORYCHUNK_MAX_VALUE) as uint32;
    while ((*set).allocChunkLimit as Size + Bump_CHUNKHDRSZ)
        > (maxBlockSize.wrapping_sub(Bump_BLOCKHDRSZ) / Bump_CHUNK_FRACTION as Size)
    {
        (*set).allocChunkLimit >>= 1;
    }

    /* Finally, do the type-independent part of context creation */
    MemoryContextCreate(
        set as MemoryContext,
        T_BumpContext,
        MCTX_BUMP_ID,
        parent,
        name,
    );

    (*(set as MemoryContext)).mem_allocated = allocSize;

    set as MemoryContext
}

/*
 * BumpReset
 *		Frees all memory which is allocated in the given set.
 *
 * The code simply frees all the blocks in the context apart from the keeper
 * block.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BumpReset(context: MemoryContext) {
    let set: *mut BumpContext = context as *mut BumpContext;
    let mut miter: dlist_mutable_iter = core::mem::zeroed();

    Assert!(BumpIsValid(set));

    /* Check for corruption and leaks before freeing */
    #[cfg(MEMORY_CONTEXT_CHECKING)]
    BumpCheck(context);

    dlist_foreach_modify!(miter, &raw mut (*set).blocks, {
        let block: *mut BumpBlock = dlist_container!(BumpBlock, node, miter.cur);

        if IsKeeperBlock(set, block) {
            BumpBlockMarkEmpty(block);
        } else {
            BumpBlockFree(set, block);
        }
    });

    /*
     * Instruct Valgrind to throw away all the vchunks associated with this
     * context, except for the one covering the BumpContext and keeper-block
     * header.  This gets rid of the vchunks for whatever user data is getting
     * discarded by the context reset.
     */
    VALGRIND_MEMPOOL_TRIM(set, set, FIRST_BLOCKHDRSZ);

    /* Reset block size allocation sequence, too */
    (*set).nextBlockSize = (*set).initBlockSize;

    /* Ensure there is only 1 item in the dlist */
    Assert!(!dlist_is_empty(&raw mut (*set).blocks));
    Assert!(!dlist_has_next(
        &raw mut (*set).blocks,
        dlist_head_node(&raw mut (*set).blocks)
    ));
}

/*
 * BumpDelete
 *		Free all memory which is allocated in the given context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BumpDelete(context: MemoryContext) {
    /* Reset to release all releasable BumpBlocks */
    BumpReset(context);

    /* Destroy the vpool -- see notes in aset.c */
    VALGRIND_DESTROY_MEMPOOL(context);

    /* And free the context header and keeper block */
    free(context as *mut c_void);
}

/*
 * Helper for BumpAlloc() that allocates an entire block for the chunk.
 *
 * BumpAlloc()'s comment explains why this is separate.
 */
#[inline(never)]
unsafe fn BumpAllocLarge(context: MemoryContext, size: Size, flags: c_int) -> *mut c_void {
    let set: *mut BumpContext = context as *mut BumpContext;
    let block: *mut BumpBlock;
    #[cfg(MEMORY_CONTEXT_CHECKING)]
    let chunk: *mut MemoryChunk;
    let chunk_size: Size;
    let required_size: Size;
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

    required_size = chunk_size.wrapping_add(Bump_CHUNKHDRSZ);
    blksize = required_size.wrapping_add(Bump_BLOCKHDRSZ);

    block = malloc(blksize as _) as *mut BumpBlock;
    if block.is_null() {
        return MemoryContextAllocationFailure(context, size, flags);
    }

    /* Make a vchunk covering the new block's header */
    VALGRIND_MEMPOOL_ALLOC(set, block, Bump_BLOCKHDRSZ);

    (*context).mem_allocated = (*context).mem_allocated.wrapping_add(blksize);

    /* the block is completely full */
    (*block).endptr = (block as *mut c_char).wrapping_add(blksize);
    (*block).freeptr = (*block).endptr;

    #[cfg(MEMORY_CONTEXT_CHECKING)]
    {
        /* block with a single (used) chunk */
        (*block).context = set;

        chunk = (block as *mut c_char).wrapping_add(Bump_BLOCKHDRSZ) as *mut MemoryChunk;

        /* mark the MemoryChunk as externally managed */
        MemoryChunkSetHdrMaskExternal(chunk, MCTX_BUMP_ID);

        (*chunk).requested_size = size;
        /* set mark to catch clobber of "unused" space */
        Assert!(size < chunk_size);
        set_sentinel(MemoryChunkGetPointer(chunk), size);
    }
    /* chunk exists only under MEMORY_CONTEXT_CHECKING, as in the C */
    #[cfg(RANDOMIZE_ALLOCATED_MEMORY)]
    {
        /* fill the allocated space with junk */
        randomize_mem(MemoryChunkGetPointer(chunk) as *mut c_char, size);
    }

    /*
     * Add the block to the tail of allocated blocks list.  The current block
     * is left at the head of the list as it may still have space for
     * non-large allocations.
     */
    dlist_push_tail(&raw mut (*set).blocks, &raw mut (*block).node);

    #[cfg(MEMORY_CONTEXT_CHECKING)]
    {
        /* Ensure any padding bytes are marked NOACCESS. */
        VALGRIND_MAKE_MEM_NOACCESS(
            (MemoryChunkGetPointer(chunk) as *mut c_char).wrapping_add(size),
            chunk_size.wrapping_sub(size),
        );

        /* Disallow access to the chunk header. */
        VALGRIND_MAKE_MEM_NOACCESS(chunk, Bump_CHUNKHDRSZ);

        return MemoryChunkGetPointer(chunk);
    }
    #[cfg(not(MEMORY_CONTEXT_CHECKING))]
    {
        return (block as *mut c_char).wrapping_add(Bump_BLOCKHDRSZ) as *mut c_void;
    }
}

/*
 * Small helper for allocating a new chunk from a chunk, to avoid duplicating
 * the code between BumpAlloc() and BumpAllocFromNewBlock().
 */
/* context is unused in the C too, and size without MEMORY_CONTEXT_CHECKING */
#[inline(always)]
#[allow(unused_variables)]
unsafe fn BumpAllocChunkFromBlock(
    context: MemoryContext,
    block: *mut BumpBlock,
    size: Size,
    chunk_size: Size,
) -> *mut c_void {
    #[cfg(MEMORY_CONTEXT_CHECKING)]
    let chunk: *mut MemoryChunk;
    #[cfg(not(MEMORY_CONTEXT_CHECKING))]
    let ptr: *mut c_void;

    /* validate we've been given a block with enough free space */
    Assert!(!block.is_null());
    Assert!(
        ((*block).endptr.offset_from((*block).freeptr)) as Size
            >= Bump_CHUNKHDRSZ.wrapping_add(chunk_size)
    );

    #[cfg(MEMORY_CONTEXT_CHECKING)]
    {
        chunk = (*block).freeptr as *mut MemoryChunk;
    }
    #[cfg(not(MEMORY_CONTEXT_CHECKING))]
    {
        ptr = (*block).freeptr as *mut c_void;
    }

    /* point the freeptr beyond this chunk */
    (*block).freeptr = (*block)
        .freeptr
        .wrapping_add(Bump_CHUNKHDRSZ.wrapping_add(chunk_size));
    Assert!((*block).freeptr <= (*block).endptr);

    #[cfg(MEMORY_CONTEXT_CHECKING)]
    {
        /* Prepare to initialize the chunk header. */
        VALGRIND_MAKE_MEM_UNDEFINED(chunk, Bump_CHUNKHDRSZ);

        MemoryChunkSetHdrMask(chunk, block, chunk_size, MCTX_BUMP_ID);
        (*chunk).requested_size = size;
        /* set mark to catch clobber of "unused" space */
        Assert!(size < chunk_size);
        set_sentinel(MemoryChunkGetPointer(chunk), size);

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
        VALGRIND_MAKE_MEM_NOACCESS(chunk, Bump_CHUNKHDRSZ);

        return MemoryChunkGetPointer(chunk);
    }
    #[cfg(not(MEMORY_CONTEXT_CHECKING))]
    {
        return ptr;
    }
    /* MEMORY_CONTEXT_CHECKING */
}

/*
 * Helper for BumpAlloc() that allocates a new block and returns a chunk
 * allocated from it.
 *
 * BumpAlloc()'s comment explains why this is separate.
 */
#[inline(never)]
unsafe fn BumpAllocFromNewBlock(
    context: MemoryContext,
    size: Size,
    flags: c_int,
    chunk_size: Size,
) -> *mut c_void {
    let set: *mut BumpContext = context as *mut BumpContext;
    let block: *mut BumpBlock;
    let mut blksize: Size;
    let required_size: Size;

    /*
     * The first such block has size initBlockSize, and we double the space in
     * each succeeding block, but not more than maxBlockSize.
     */
    blksize = (*set).nextBlockSize as Size;
    (*set).nextBlockSize <<= 1;
    if (*set).nextBlockSize > (*set).maxBlockSize {
        (*set).nextBlockSize = (*set).maxBlockSize;
    }

    /* we'll need space for the chunk, chunk hdr and block hdr */
    required_size = chunk_size
        .wrapping_add(Bump_CHUNKHDRSZ)
        .wrapping_add(Bump_BLOCKHDRSZ);
    /* round the size up to the next power of 2 */
    if blksize < required_size {
        blksize = pg_nextpower2_size_t(required_size);
    }

    block = malloc(blksize as _) as *mut BumpBlock;

    if block.is_null() {
        return MemoryContextAllocationFailure(context, size, flags);
    }

    /* Make a vchunk covering the new block's header */
    VALGRIND_MEMPOOL_ALLOC(set, block, Bump_BLOCKHDRSZ);

    (*context).mem_allocated = (*context).mem_allocated.wrapping_add(blksize);

    /* initialize the new block */
    BumpBlockInit(set, block, blksize);

    /* add it to the doubly-linked list of blocks */
    dlist_push_head(&raw mut (*set).blocks, &raw mut (*block).node);

    BumpAllocChunkFromBlock(context, block, size, chunk_size)
}

/*
 * BumpAlloc
 *		Returns a pointer to allocated memory of given size or raises an ERROR
 *		on allocation failure, or returns NULL when flags contains
 *		MCXT_ALLOC_NO_OOM.
 *
 * No request may exceed:
 *		MAXALIGN_DOWN(SIZE_MAX) - Bump_BLOCKHDRSZ - Bump_CHUNKHDRSZ
 * All callers use a much-lower limit.
 *
 *
 * Note: when using valgrind, it doesn't matter how the returned allocation
 * is marked, as mcxt.c will set it to UNDEFINED.
 * This function should only contain the most common code paths.  Everything
 * else should be in pg_noinline helper functions, thus avoiding the overhead
 * of creating a stack frame for the common cases.  Allocating memory is often
 * a bottleneck in many workloads, so avoiding stack frame setup is
 * worthwhile.  Helper functions should always directly return the newly
 * allocated memory so that we can just return that address directly as a tail
 * call.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BumpAlloc(
    context: MemoryContext,
    size: Size,
    flags: c_int,
) -> *mut c_void {
    let set: *mut BumpContext = context as *mut BumpContext;
    let block: *mut BumpBlock;
    let chunk_size: Size;
    let required_size: Size;

    Assert!(BumpIsValid(set));

    #[cfg(MEMORY_CONTEXT_CHECKING)]
    {
        /* ensure there's always space for the sentinel byte */
        chunk_size = MAXALIGN(size.wrapping_add(1));
    }
    #[cfg(not(MEMORY_CONTEXT_CHECKING))]
    {
        chunk_size = MAXALIGN(size);
    }

    /*
     * If requested size exceeds maximum for chunks we hand the request off to
     * BumpAllocLarge().
     */
    if chunk_size > (*set).allocChunkLimit as Size {
        return BumpAllocLarge(context, size, flags);
    }

    required_size = chunk_size + Bump_CHUNKHDRSZ;

    /*
     * Not an oversized chunk.  We try to first make use of the latest block,
     * but if there's not enough space in it we must allocate a new block.
     */
    block = dlist_container!(BumpBlock, node, dlist_head_node(&raw mut (*set).blocks));

    if BumpBlockFreeBytes(block) < required_size {
        return BumpAllocFromNewBlock(context, size, flags, chunk_size);
    }

    /* The current block has space, so just allocate chunk there. */
    BumpAllocChunkFromBlock(context, block, size, chunk_size)
}

/*
 * BumpBlockInit
 *		Initializes 'block' assuming 'blksize'.  Does not update the context's
 *		mem_allocated field.
 */
#[inline]
#[cfg_attr(not(MEMORY_CONTEXT_CHECKING), allow(unused_variables))]
unsafe fn BumpBlockInit(context: *mut BumpContext, block: *mut BumpBlock, blksize: Size) {
    #[cfg(MEMORY_CONTEXT_CHECKING)]
    {
        (*block).context = context;
    }
    (*block).freeptr = (block as *mut c_char).wrapping_add(Bump_BLOCKHDRSZ);
    (*block).endptr = (block as *mut c_char).wrapping_add(blksize);

    /* Mark unallocated space NOACCESS. */
    VALGRIND_MAKE_MEM_NOACCESS((*block).freeptr, blksize.wrapping_sub(Bump_BLOCKHDRSZ));
}

/*
 * BumpBlockIsEmpty
 *		Returns true iff 'block' contains no chunks
 */
#[inline]
unsafe fn BumpBlockIsEmpty(block: *mut BumpBlock) -> bool {
    /* it's empty if the freeptr has not moved */
    (*block).freeptr == (block as *mut c_char).wrapping_add(Bump_BLOCKHDRSZ)
}

/*
 * BumpBlockMarkEmpty
 *		Set a block as empty.  Does not free the block.
 */
#[inline]
unsafe fn BumpBlockMarkEmpty(block: *mut BumpBlock) {
    #[cfg(any(USE_VALGRIND, CLOBBER_FREED_MEMORY))]
    let datastart: *mut c_char = (block as *mut c_char).wrapping_add(Bump_BLOCKHDRSZ);

    #[cfg(CLOBBER_FREED_MEMORY)]
    {
        wipe_mem(datastart, (*block).freeptr.offset_from(datastart) as usize);
    }
    #[cfg(not(CLOBBER_FREED_MEMORY))]
    {
        /* wipe_mem() would have done this */
        /*
         * Without USE_VALGRIND, the C macro expands to nothing and does not
         * name datastart, which the C then does not declare; so the call
         * exists here only under USE_VALGRIND.
         */
        #[cfg(USE_VALGRIND)]
        VALGRIND_MAKE_MEM_NOACCESS(datastart, (*block).freeptr.offset_from(datastart) as Size);
    }

    /* Reset the block, but don't return it to malloc */
    (*block).freeptr = (block as *mut c_char).wrapping_add(Bump_BLOCKHDRSZ);
}

/*
 * BumpBlockFreeBytes
 *		Returns the number of bytes free in 'block'
 */
#[inline(always)]
unsafe fn BumpBlockFreeBytes(block: *mut BumpBlock) -> Size {
    (*block).endptr.offset_from((*block).freeptr) as Size
}

/*
 * BumpBlockFree
 *		Remove 'block' from 'set' and release the memory consumed by it.
 */
#[inline]
unsafe fn BumpBlockFree(set: *mut BumpContext, block: *mut BumpBlock) {
    /* Make sure nobody tries to free the keeper block */
    Assert!(!IsKeeperBlock(set, block));

    /* release the block from the list of blocks */
    dlist_delete(&raw mut (*block).node);

    (*(set as MemoryContext)).mem_allocated = (*(set as MemoryContext))
        .mem_allocated
        .wrapping_sub((*block).endptr.offset_from(block as *mut c_char) as Size);

    #[cfg(CLOBBER_FREED_MEMORY)]
    {
        wipe_mem(
            block,
            (*block).endptr.offset_from(block as *mut c_char) as usize,
        );
    }

    /* As in aset.c, free block-header vchunks explicitly */
    VALGRIND_MEMPOOL_FREE(set, block);

    free(block as *mut c_void);
}

/*
 * BumpFree
 *		Unsupported.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn BumpFree(pointer: *mut c_void) {
    pg_func!(BumpFree);
    elog!(
        ERROR,
        "%s is not supported by the bump memory allocator",
        c"pfree"
    );
}

/*
 * BumpRealloc
 *		Unsupported.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn BumpRealloc(
    pointer: *mut c_void,
    size: Size,
    flags: c_int,
) -> *mut c_void {
    pg_func!(BumpRealloc);
    elog!(
        ERROR,
        "%s is not supported by the bump memory allocator",
        c"realloc"
    );
    /* return NULL;				/* keep compiler quiet */ */
}

/*
 * BumpGetChunkContext
 *		Unsupported.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn BumpGetChunkContext(pointer: *mut c_void) -> MemoryContext {
    pg_func!(BumpGetChunkContext);
    elog!(
        ERROR,
        "%s is not supported by the bump memory allocator",
        c"GetMemoryChunkContext"
    );
    /* return NULL;				/* keep compiler quiet */ */
}

/*
 * BumpGetChunkSpace
 *		Unsupported.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn BumpGetChunkSpace(pointer: *mut c_void) -> Size {
    pg_func!(BumpGetChunkSpace);
    elog!(
        ERROR,
        "%s is not supported by the bump memory allocator",
        c"GetMemoryChunkSpace"
    );
    /* return 0;					/* keep compiler quiet */ */
}

/*
 * BumpIsEmpty
 *		Is a BumpContext empty of any allocated space?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BumpIsEmpty(context: MemoryContext) -> bool {
    let set: *mut BumpContext = context as *mut BumpContext;
    let mut iter: dlist_iter = core::mem::zeroed();

    Assert!(BumpIsValid(set));

    dlist_foreach!(iter, &raw mut (*set).blocks, {
        let block: *mut BumpBlock = dlist_container!(BumpBlock, node, iter.cur);

        if !BumpBlockIsEmpty(block) {
            return false;
        }
    });

    true
}

/*
 * BumpStats
 *		Compute stats about memory consumption of a Bump context.
 *
 * printfunc: if not NULL, pass a human-readable stats string to this.
 * passthru: pass this pointer through to printfunc.
 * totals: if not NULL, add stats about this context into *totals.
 * print_to_stderr: print stats to stderr if true, elog otherwise.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BumpStats(
    context: MemoryContext,
    printfunc: MemoryStatsPrintFunc,
    passthru: *mut c_void,
    totals: *mut MemoryContextCounters,
    print_to_stderr: bool,
) {
    let set: *mut BumpContext = context as *mut BumpContext;
    let mut nblocks: Size = 0;
    let mut totalspace: Size = 0;
    let mut freespace: Size = 0;
    let mut iter: dlist_iter = core::mem::zeroed();

    Assert!(BumpIsValid(set));

    dlist_foreach!(iter, &raw mut (*set).blocks, {
        let block: *mut BumpBlock = dlist_container!(BumpBlock, node, iter.cur);

        nblocks += 1;
        totalspace =
            totalspace.wrapping_add((*block).endptr.offset_from(block as *mut c_char) as Size);
        freespace = freespace.wrapping_add((*block).endptr.offset_from((*block).freeptr) as Size);
    });

    if printfunc.is_some() {
        let mut stats_string: [c_char; 200] = [0; 200]; /* uninitialized in the C */

        snprintf!(
            stats_string.as_mut_ptr(),
            size_of_val(&stats_string),
            "%zu total in %zu blocks; %zu free; %zu used",
            totalspace,
            nblocks,
            freespace,
            totalspace.wrapping_sub(freespace)
        );
        printfunc.unwrap_unchecked()(context, passthru, stats_string.as_ptr(), print_to_stderr);
    }

    if !totals.is_null() {
        (*totals).nblocks = (*totals).nblocks.wrapping_add(nblocks);
        (*totals).totalspace = (*totals).totalspace.wrapping_add(totalspace);
        (*totals).freespace = (*totals).freespace.wrapping_add(freespace);
    }
}

/*
 * BumpCheck
 *		Walk through chunks and check consistency of memory.
 *
 * NOTE: report errors as WARNING, *not* ERROR or FATAL.  Otherwise you'll
 * find yourself in an infinite loop when trouble occurs, because this
 * routine will be entered again when elog cleanup tries to release memory!
 */
#[cfg(MEMORY_CONTEXT_CHECKING)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BumpCheck(context: MemoryContext) {
    pg_func!(BumpCheck);
    let bump: *mut BumpContext = context as *mut BumpContext;
    let name: *const c_char = (*context).name;
    let mut iter: dlist_iter = core::mem::zeroed();
    let mut total_allocated: Size = 0;

    /* walk all blocks in this context */
    dlist_foreach!(iter, &raw mut (*bump).blocks, {
        let block: *mut BumpBlock = dlist_container!(BumpBlock, node, iter.cur);
        let mut nchunks: c_int;
        let mut ptr: *mut c_char;
        let mut has_external_chunk: bool = false;

        if IsKeeperBlock(bump, block) {
            total_allocated = total_allocated
                .wrapping_add((*block).endptr.offset_from(bump as *mut c_char) as Size);
        } else {
            total_allocated = total_allocated
                .wrapping_add((*block).endptr.offset_from(block as *mut c_char) as Size);
        }

        /* check block belongs to the correct context */
        if (*block).context != bump {
            elog!(
                WARNING,
                "problem in Bump %s: bogus context link in block %p",
                name,
                block
            );
        }

        /* now walk through the chunks and count them */
        nchunks = 0;
        ptr = (block as *mut c_char).wrapping_add(Bump_BLOCKHDRSZ);

        while ptr < (*block).freeptr {
            let chunk: *mut MemoryChunk = ptr as *mut MemoryChunk;
            let chunkblock: *mut BumpBlock;
            let chunksize: Size;

            /* allow access to the chunk header */
            VALGRIND_MAKE_MEM_DEFINED(chunk, Bump_CHUNKHDRSZ);

            if MemoryChunkIsExternal(chunk) {
                chunkblock = ExternalChunkGetBlock(chunk);
                chunksize = (*block)
                    .endptr
                    .offset_from(MemoryChunkGetPointer(chunk) as *mut c_char)
                    as Size;
                has_external_chunk = true;
            } else {
                chunkblock = MemoryChunkGetBlock(chunk) as *mut BumpBlock;
                chunksize = MemoryChunkGetValue(chunk);
            }

            /* move to the next chunk */
            ptr = ptr.wrapping_add(chunksize.wrapping_add(Bump_CHUNKHDRSZ));

            nchunks += 1;

            /* chunks have both block and context pointers, so check both */
            if chunkblock != block {
                elog!(
                    WARNING,
                    "problem in Bump %s: bogus block link in block %p, chunk %p",
                    name,
                    block,
                    chunk
                );
            }

            if !sentinel_ok(MemoryChunkGetPointer(chunk), (*chunk).requested_size) {
                elog!(
                    WARNING,
                    "problem in Bump %s: detected write past chunk end in block %p, chunk %p",
                    name,
                    block,
                    chunk
                );
            }
        }

        if has_external_chunk && nchunks > 1 {
            elog!(
                WARNING,
                "problem in Bump %s: external chunk on non-dedicated block %p",
                name,
                block
            );
        }
    });

    Assert!(total_allocated == (*context).mem_allocated);
}

/* MEMORY_CONTEXT_CHECKING */
