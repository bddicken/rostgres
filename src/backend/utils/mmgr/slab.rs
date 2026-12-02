/*-------------------------------------------------------------------------
 *
 * slab.rs
 *	  SLAB allocator definitions.
 *
 * SLAB is a MemoryContext implementation designed for cases where large
 * numbers of equally-sized objects can be allocated and freed efficiently
 * with minimal memory wastage and fragmentation.
 *
 *
 * Portions Copyright (c) 2017-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/utils/mmgr/slab.rs
 *
 * Ported from slab.c.
 *
 *
 * NOTE:
 *	The constant allocation size allows significant simplification and various
 *	optimizations over more general purpose allocators. The blocks are carved
 *	into chunks of exactly the right size, wasting only the space required to
 *	MAXALIGN the allocated chunks.
 *
 *	Slab can also help reduce memory fragmentation in cases where longer-lived
 *	chunks remain stored on blocks while most of the other chunks have already
 *	been pfree'd.  We give priority to putting new allocations into the
 *	"fullest" block.  This help avoid having too many sparsely used blocks
 *	around and allows blocks to more easily become completely unused which
 *	allows them to be eventually free'd.
 *
 *	We identify the "fullest" block to put new allocations on by using a block
 *	from the lowest populated element of the context's "blocklist" array.
 *	This is an array of dlists containing blocks which we partition by the
 *	number of free chunks which block has.  Blocks with fewer free chunks are
 *	stored in a lower indexed dlist array slot.  Full blocks go on the 0th
 *	element of the blocklist array.  So that we don't have to have too many
 *	elements in the array, each dlist in the array is responsible for a range
 *	of free chunks.  When a chunk is palloc'd or pfree'd we may need to move
 *	the block onto another dlist if the number of free chunks crosses the
 *	range boundary that the current list is responsible for.  Having just a
 *	few blocklist elements reduces the number of times we must move the block
 *	onto another dlist element.
 *
 *	We keep track of free chunks within each block by using a block-level free
 *	list.  We consult this list when we allocate a new chunk in the block.
 *	The free list is a linked list, the head of which is pointed to with
 *	SlabBlock's freehead field.  Each subsequent list item is stored in the
 *	free chunk's memory.  We ensure chunks are large enough to store this
 *	address.
 *
 *	When we allocate a new block, technically all chunks are free, however, to
 *	avoid having to write out the entire block to set the linked list for the
 *	free chunks for every chunk in the block, we instead store a pointer to
 *	the next "unused" chunk on the block and keep track of how many of these
 *	unused chunks there are.  When a new block is malloc'd, all chunks are
 *	unused.  The unused pointer starts with the first chunk on the block and
 *	as chunks are allocated, the unused pointer is incremented.  As chunks are
 *	pfree'd, the unused pointer never goes backwards.  The unused pointer can
 *	be thought of as a high watermark for the maximum number of chunks in the
 *	block which have been in use concurrently.  When a chunk is pfree'd the
 *	chunk is put onto the head of the free list and the unused pointer is not
 *	changed.  We only consume more unused chunks if we run out of free chunks
 *	on the free list.  This method effectively gives priority to using
 *	previously used chunks over previously unused chunks, which should perform
 *	better due to CPU caching effects.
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

pg_check_decl!(SlabContextCreate(_, _, _, _));
pg_check_decl!(SlabReset(_));
pg_check_decl!(SlabDelete(_));
pg_check_decl!(SlabAlloc(_, _, _));
pg_check_decl!(SlabFree(_));
pg_check_decl!(SlabRealloc(_, _, _));
pg_check_decl!(SlabGetChunkContext(_));
pg_check_decl!(SlabGetChunkSpace(_));
pg_check_decl!(SlabIsEmpty(_));
pg_check_decl!(SlabStats(_, _, _, _, _));
#[cfg(MEMORY_CONTEXT_CHECKING)]
pg_check_decl!(SlabCheck(_));

/* #define Slab_BLOCKHDRSZ	MAXALIGN(sizeof(SlabBlock)) */
const Slab_BLOCKHDRSZ: Size = MAXALIGN(size_of::<SlabBlock>());

/*
 * Size of the memory required to store the SlabContext.
 * MEMORY_CONTEXT_CHECKING builds need some extra memory for the isChunkFree
 * array.
 *
 * #define Slab_CONTEXT_HDRSZ(chunksPerBlock)	\
 *	(sizeof(SlabContext) + ((chunksPerBlock) * sizeof(bool)))
 *
 * Every caller passes an int (int32): the product is a size_t.
 */
#[cfg(MEMORY_CONTEXT_CHECKING)]
#[inline(always)]
fn Slab_CONTEXT_HDRSZ(chunksPerBlock: c_int) -> Size {
    size_of::<SlabContext>().wrapping_add((chunksPerBlock as Size).wrapping_mul(size_of::<bool>()))
}
/* #define Slab_CONTEXT_HDRSZ(chunksPerBlock)	sizeof(SlabContext) */
#[cfg(not(MEMORY_CONTEXT_CHECKING))]
#[inline(always)]
fn Slab_CONTEXT_HDRSZ(_chunksPerBlock: c_int) -> Size {
    size_of::<SlabContext>()
}

/*
 * The number of partitions to divide the blocklist into based their number of
 * free chunks.  There must be at least 2.
 */
const SLAB_BLOCKLIST_COUNT: c_int = 3;

/* The maximum number of completely empty blocks to keep around for reuse. */
const SLAB_MAXIMUM_EMPTY_BLOCKS: c_int = 10;

/*
 * SlabContext is a specialized implementation of MemoryContext.
 */
#[repr(C)]
struct SlabContext {
    header: MemoryContextData, /* Standard memory-context fields */
    /* Allocation parameters for this context: */
    chunkSize: uint32,     /* the requested (non-aligned) chunk size */
    fullChunkSize: uint32, /* chunk size with chunk header and alignment */
    blockSize: uint32,     /* the size to make each block of chunks */
    chunksPerBlock: int32, /* number of chunks that fit in 1 block */
    curBlocklistIndex: int32, /* index into the blocklist[] element
                            * containing the fullest, blocks */
    #[cfg(MEMORY_CONTEXT_CHECKING)]
    isChunkFree: *mut bool, /* array to mark free chunks in a block during
                             * SlabCheck */

    blocklist_shift: int32, /* number of bits to shift the nfree count
                             * by to get the index into blocklist[] */
    emptyblocks: dclist_head, /* empty blocks to use up first instead of
                               * mallocing new blocks */

    /*
     * Blocks with free space, grouped by the number of free chunks they
     * contain.  Completely full blocks are stored in the 0th element.
     * Completely empty blocks are stored in emptyblocks or free'd if we have
     * enough empty blocks already.
     */
    blocklist: [dlist_head; SLAB_BLOCKLIST_COUNT as usize],
}

/*
 * &slab->blocklist[i].  Not in the C, which indexes the array directly; the
 * index is computed from data (curBlocklistIndex, a free count), so it is
 * taken as the C takes it, without a bounds check.
 */
#[inline(always)]
unsafe fn slab_blocklist(slab: *mut SlabContext, i: c_int) -> *mut dlist_head {
    (&raw mut (*slab).blocklist as *mut dlist_head).wrapping_offset(i as isize)
}

/*
 * SlabBlock
 *		Structure of a single slab block.
 *
 * slab: pointer back to the owning MemoryContext
 * nfree: number of chunks on the block which are unallocated
 * nunused: number of chunks on the block unallocated and not on the block's
 * freelist.
 * freehead: linked-list header storing a pointer to the first free chunk on
 * the block.  Subsequent pointers are stored in the chunk's memory.  NULL
 * indicates the end of the list.
 * unused: pointer to the next chunk which has yet to be used.
 * node: doubly-linked list node for the context's blocklist
 */
#[repr(C)]
struct SlabBlock {
    slab: *mut SlabContext,     /* owning context */
    nfree: int32,               /* number of chunks on free + unused chunks */
    nunused: int32,             /* number of unused chunks */
    freehead: *mut MemoryChunk, /* pointer to the first free chunk */
    unused: *mut MemoryChunk,   /* pointer to the next unused chunk */
    node: dlist_node,           /* doubly-linked list for blocklist[] */
}

/* #define Slab_CHUNKHDRSZ sizeof(MemoryChunk) */
const Slab_CHUNKHDRSZ: Size = size_of::<MemoryChunk>();
/*
 * #define SlabChunkGetPointer(chk)	\
 *	((void *) (((char *) (chk)) + sizeof(MemoryChunk)))
 */
#[inline(always)]
fn SlabChunkGetPointer(chk: *mut MemoryChunk) -> *mut c_void {
    (chk as *mut c_char).wrapping_add(size_of::<MemoryChunk>()) as *mut c_void
}

/*
 * SlabBlockGetChunk
 *		Obtain a pointer to the nth (0-based) chunk in the block
 *
 * #define SlabBlockGetChunk(slab, block, n) \
 *	((MemoryChunk *) ((char *) (block) + Slab_BLOCKHDRSZ	\
 *					+ ((n) * (slab)->fullChunkSize)))
 *
 * Every caller passes an int for n, so the product is an unsigned int (a
 * uint32, wrapping), which is added to the pointer zero-extended.
 */
#[inline(always)]
unsafe fn SlabBlockGetChunk(
    slab: *mut SlabContext,
    block: *mut SlabBlock,
    n: c_int,
) -> *mut MemoryChunk {
    (block as *mut c_char)
        .wrapping_add(Slab_BLOCKHDRSZ)
        .wrapping_add((n as uint32).wrapping_mul((*slab).fullChunkSize) as usize)
        as *mut MemoryChunk
}

/*
 * SlabChunkIndex
 *		Get the 0-based index of how many chunks into the block the given
 *		chunk is.
 *
 * #define SlabChunkIndex(slab, block, chunk)	\
 *	(((char *) (chunk) - (char *) SlabBlockGetChunk(slab, block, 0)) / \
 *	(slab)->fullChunkSize)
 *
 * The C defines it #if defined(MEMORY_CONTEXT_CHECKING) ||
 * defined(USE_ASSERT_CHECKING).  A ptrdiff_t divided by a uint32, which is
 * converted to long: a signed long division.  The difference is taken on the
 * addresses, since SlabCheck() applies this to pointers it has not checked
 * yet.
 */
#[cfg(any(MEMORY_CONTEXT_CHECKING, USE_ASSERT_CHECKING))]
#[inline(always)]
unsafe fn SlabChunkIndex(
    slab: *mut SlabContext,
    block: *mut SlabBlock,
    chunk: *mut MemoryChunk,
) -> c_long {
    ((chunk as isize).wrapping_sub(SlabBlockGetChunk(slab, block, 0) as isize) as c_long)
        / (*slab).fullChunkSize as c_long
}

/*
 * SlabChunkMod
 *		A MemoryChunk should always be at an address which is a multiple of
 *		fullChunkSize starting from the 0th chunk position.  This will return
 *		non-zero if it's not.
 *
 * #define SlabChunkMod(slab, block, chunk)	\
 *	(((char *) (chunk) - (char *) SlabBlockGetChunk(slab, block, 0)) % \
 *	(slab)->fullChunkSize)
 *
 * As SlabChunkIndex.  The C defines it only with MEMORY_CONTEXT_CHECKING or
 * USE_ASSERT_CHECKING, but it is used in Assert()s, which in Rust are
 * compiled (not run) in every build, so it is defined in every build.
 */
#[inline(always)]
unsafe fn SlabChunkMod(
    slab: *mut SlabContext,
    block: *mut SlabBlock,
    chunk: *mut MemoryChunk,
) -> c_long {
    ((chunk as isize).wrapping_sub(SlabBlockGetChunk(slab, block, 0) as isize) as c_long)
        % (*slab).fullChunkSize as c_long
}

/*
 * SlabIsValid
 *		True iff set is a valid slab allocation set.
 *
 * #define SlabIsValid(set) ((set) && IsA(set, SlabContext))
 */
#[inline(always)]
unsafe fn SlabIsValid(set: *mut SlabContext) -> bool {
    !set.is_null() && IsA(set, T_SlabContext)
}

/*
 * SlabBlockIsValid
 *		True iff block is a valid block of slab allocation set.
 *
 * #define SlabBlockIsValid(block) \
 *	((block) && SlabIsValid((block)->slab))
 */
#[inline(always)]
unsafe fn SlabBlockIsValid(block: *mut SlabBlock) -> bool {
    !block.is_null() && SlabIsValid((*block).slab)
}

/*
 * SlabBlocklistIndex
 *		Determine the blocklist index that a block should be in for the given
 *		number of free chunks.
 */
#[inline(always)]
unsafe fn SlabBlocklistIndex(slab: *mut SlabContext, nfree: c_int) -> int32 {
    let index: int32;
    let blocklist_shift: int32 = (*slab).blocklist_shift;

    Assert!(nfree >= 0 && nfree <= (*slab).chunksPerBlock);

    /*
     * Determine the blocklist index based on the number of free chunks.  We
     * must ensure that 0 free chunks is dedicated to index 0.  Everything
     * else must be >= 1 and < SLAB_BLOCKLIST_COUNT.
     *
     * To make this as efficient as possible, we exploit some two's complement
     * arithmetic where we reverse the sign before bit shifting.  This results
     * in an nfree of 0 using index 0 and anything non-zero staying non-zero.
     * This is exploiting 0 and -0 being the same in two's complement.  When
     * we're done, we just need to flip the sign back over again for a
     * positive index.
     */
    index = ((nfree.wrapping_neg()) >> blocklist_shift).wrapping_neg();

    if nfree == 0 {
        Assert!(index == 0);
    } else {
        Assert!(index >= 1 && index < SLAB_BLOCKLIST_COUNT);
    }

    index
}

/*
 * SlabFindNextBlockListIndex
 *		Search blocklist for blocks which have free chunks and return the
 *		index of the blocklist found containing at least 1 block with free
 *		chunks.  If no block can be found we return 0.
 *
 * Note: We give priority to fuller blocks so that these are filled before
 * emptier blocks.  This is done to increase the chances that mostly-empty
 * blocks will eventually become completely empty so they can be free'd.
 */
unsafe fn SlabFindNextBlockListIndex(slab: *mut SlabContext) -> int32 {
    /* start at 1 as blocklist[0] is for full blocks. */
    let mut i: c_int = 1;
    while i < SLAB_BLOCKLIST_COUNT {
        /* return the first found non-empty index */
        if !dlist_is_empty(slab_blocklist(slab, i)) {
            return i;
        }
        i += 1;
    }

    /* no blocks with free space */
    0
}

/*
 * SlabGetNextFreeChunk
 *		Return the next free chunk in block and update the block to account
 *		for the returned chunk now being used.
 */
#[inline(always)]
unsafe fn SlabGetNextFreeChunk(slab: *mut SlabContext, block: *mut SlabBlock) -> *mut MemoryChunk {
    let chunk: *mut MemoryChunk;

    Assert!((*block).nfree > 0);

    if !(*block).freehead.is_null() {
        chunk = (*block).freehead;

        /*
         * Pop the chunk from the linked list of free chunks.  The pointer to
         * the next free chunk is stored in the chunk itself.
         */
        VALGRIND_MAKE_MEM_DEFINED(SlabChunkGetPointer(chunk), size_of::<*mut MemoryChunk>());
        (*block).freehead = *(SlabChunkGetPointer(chunk) as *mut *mut MemoryChunk);

        /* check nothing stomped on the free chunk's memory */
        Assert!(
            (*block).freehead.is_null()
                || ((*block).freehead >= SlabBlockGetChunk(slab, block, 0)
                    && (*block).freehead
                        <= SlabBlockGetChunk(slab, block, (*slab).chunksPerBlock - 1)
                    && SlabChunkMod(slab, block, (*block).freehead) == 0)
        );
    } else {
        Assert!((*block).nunused > 0);

        chunk = (*block).unused;
        (*block).unused = ((*block).unused as *mut c_char)
            .wrapping_add((*slab).fullChunkSize as usize)
            as *mut MemoryChunk;
        (*block).nunused -= 1;
    }

    (*block).nfree -= 1;

    chunk
}

/*
 * SlabContextCreate
 *		Create a new Slab context.
 *
 * parent: parent context, or NULL if top-level context
 * name: name of context (must be statically allocated)
 * blockSize: allocation block size
 * chunkSize: allocation chunk size
 *
 * The Slab_CHUNKHDRSZ + MAXALIGN(chunkSize + 1) may not exceed
 * MEMORYCHUNK_MAX_VALUE.
 * 'blockSize' may not exceed MEMORYCHUNK_MAX_BLOCKOFFSET.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SlabContextCreate(
    parent: MemoryContext,
    name: *const c_char,
    blockSize: Size,
    mut chunkSize: Size,
) -> MemoryContext {
    pg_func!(SlabContextCreate);
    let chunksPerBlock: c_int;
    let fullChunkSize: Size;
    let slab: *mut SlabContext;
    let mut i: c_int;

    /* ensure MemoryChunk's size is properly maxaligned */
    const _: () = assert!(
        Slab_CHUNKHDRSZ == MAXALIGN(Slab_CHUNKHDRSZ),
        "sizeof(MemoryChunk) is not maxaligned"
    );
    Assert!(blockSize as uint64 <= MEMORYCHUNK_MAX_BLOCKOFFSET);

    /*
     * Ensure there's enough space to store the pointer to the next free chunk
     * in the memory of the (otherwise) unused allocation.
     */
    if chunkSize < size_of::<*mut MemoryChunk>() {
        chunkSize = size_of::<*mut MemoryChunk>();
    }

    /* length of the maxaligned chunk including the chunk header  */
    #[cfg(MEMORY_CONTEXT_CHECKING)]
    {
        /* ensure there's always space for the sentinel byte */
        fullChunkSize = Slab_CHUNKHDRSZ.wrapping_add(MAXALIGN(chunkSize.wrapping_add(1)));
    }
    #[cfg(not(MEMORY_CONTEXT_CHECKING))]
    {
        fullChunkSize = Slab_CHUNKHDRSZ.wrapping_add(MAXALIGN(chunkSize));
    }

    Assert!(fullChunkSize as uint64 <= MEMORYCHUNK_MAX_VALUE);

    /* compute the number of chunks that will fit on each block */
    chunksPerBlock = (blockSize.wrapping_sub(Slab_BLOCKHDRSZ) / fullChunkSize) as c_int;

    /* Make sure the block can store at least one chunk. */
    if chunksPerBlock == 0 {
        elog!(
            ERROR,
            "block size %zu for slab is too small for %zu-byte chunks",
            blockSize,
            chunkSize
        );
    }

    slab = malloc(Slab_CONTEXT_HDRSZ(chunksPerBlock) as _) as *mut SlabContext;
    if slab.is_null() {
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
     * we'd leak the header if we ereport in this stretch.
     */

    /* See comments about Valgrind interactions in aset.c */
    VALGRIND_CREATE_MEMPOOL(slab, 0, false);
    /* This vchunk covers the SlabContext only */
    VALGRIND_MEMPOOL_ALLOC(slab, slab, size_of::<SlabContext>());

    /* Fill in SlabContext-specific header fields */
    (*slab).chunkSize = chunkSize as uint32;
    (*slab).fullChunkSize = fullChunkSize as uint32;
    (*slab).blockSize = blockSize as uint32;
    (*slab).chunksPerBlock = chunksPerBlock;
    (*slab).curBlocklistIndex = 0;

    /*
     * Compute a shift that guarantees that shifting chunksPerBlock with it is
     * < SLAB_BLOCKLIST_COUNT - 1.  The reason that we subtract 1 from
     * SLAB_BLOCKLIST_COUNT in this calculation is that we reserve the 0th
     * blocklist element for blocks which have no free chunks.
     *
     * We calculate the number of bits to shift by rather than a divisor to
     * divide by as performing division each time we need to find the
     * blocklist index would be much slower.
     */
    (*slab).blocklist_shift = 0;
    while ((*slab).chunksPerBlock >> (*slab).blocklist_shift) >= (SLAB_BLOCKLIST_COUNT - 1) {
        (*slab).blocklist_shift += 1;
    }

    /* initialize the list to store empty blocks to be reused */
    dclist_init(&raw mut (*slab).emptyblocks);

    /* initialize each blocklist slot */
    i = 0;
    while i < SLAB_BLOCKLIST_COUNT {
        dlist_init(slab_blocklist(slab, i));
        i += 1;
    }

    #[cfg(MEMORY_CONTEXT_CHECKING)]
    {
        /* set the isChunkFree pointer right after the end of the context */
        (*slab).isChunkFree =
            (slab as *mut c_char).wrapping_add(size_of::<SlabContext>()) as *mut bool;
    }

    /* Finally, do the type-independent part of context creation */
    MemoryContextCreate(
        slab as MemoryContext,
        T_SlabContext,
        MCTX_SLAB_ID,
        parent,
        name,
    );

    slab as MemoryContext
}

/*
 * SlabReset
 *		Frees all memory which is allocated in the given set.
 *
 * The code simply frees all the blocks in the context - we don't keep any
 * keeper blocks or anything like that.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SlabReset(context: MemoryContext) {
    let slab: *mut SlabContext = context as *mut SlabContext;
    let mut miter: dlist_mutable_iter = core::mem::zeroed();
    let mut i: c_int;

    Assert!(SlabIsValid(slab));

    /* Check for corruption and leaks before freeing */
    #[cfg(MEMORY_CONTEXT_CHECKING)]
    SlabCheck(context);

    /* release any retained empty blocks */
    dclist_foreach_modify!(miter, &raw mut (*slab).emptyblocks, {
        let block: *mut SlabBlock = dlist_container!(SlabBlock, node, miter.cur);

        dclist_delete_from(&raw mut (*slab).emptyblocks, miter.cur);

        #[cfg(CLOBBER_FREED_MEMORY)]
        wipe_mem(block, (*slab).blockSize as usize);

        /* As in aset.c, free block-header vchunks explicitly */
        VALGRIND_MEMPOOL_FREE(slab, block);

        free(block as *mut c_void);
        (*context).mem_allocated = (*context)
            .mem_allocated
            .wrapping_sub((*slab).blockSize as Size);
    });

    /* walk over blocklist and free the blocks */
    i = 0;
    while i < SLAB_BLOCKLIST_COUNT {
        dlist_foreach_modify!(miter, slab_blocklist(slab, i), {
            let block: *mut SlabBlock = dlist_container!(SlabBlock, node, miter.cur);

            dlist_delete(miter.cur);

            #[cfg(CLOBBER_FREED_MEMORY)]
            wipe_mem(block, (*slab).blockSize as usize);

            /* As in aset.c, free block-header vchunks explicitly */
            VALGRIND_MEMPOOL_FREE(slab, block);

            free(block as *mut c_void);
            (*context).mem_allocated = (*context)
                .mem_allocated
                .wrapping_sub((*slab).blockSize as Size);
        });
        i += 1;
    }

    /*
     * Instruct Valgrind to throw away all the vchunks associated with this
     * context, except for the one covering the SlabContext.  This gets rid of
     * the vchunks for whatever user data is getting discarded by the context
     * reset.
     */
    VALGRIND_MEMPOOL_TRIM(slab, slab, size_of::<SlabContext>());

    (*slab).curBlocklistIndex = 0;

    Assert!((*context).mem_allocated == 0);
}

/*
 * SlabDelete
 *		Free all memory which is allocated in the given context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SlabDelete(context: MemoryContext) {
    /* Reset to release all the SlabBlocks */
    SlabReset(context);

    /* Destroy the vpool -- see notes in aset.c */
    VALGRIND_DESTROY_MEMPOOL(context);

    /* And free the context header */
    free(context as *mut c_void);
}

/*
 * Small helper for allocating a new chunk from a chunk, to avoid duplicating
 * the code between SlabAlloc() and SlabAllocFromNewBlock().
 */
/* size is unused without MEMORY_CONTEXT_CHECKING or RANDOMIZE_ALLOCATED_MEMORY */
#[inline(always)]
#[cfg_attr(
    not(any(MEMORY_CONTEXT_CHECKING, RANDOMIZE_ALLOCATED_MEMORY)),
    allow(unused_variables)
)]
unsafe fn SlabAllocSetupNewChunk(
    context: MemoryContext,
    block: *mut SlabBlock,
    chunk: *mut MemoryChunk,
    size: Size,
) -> *mut c_void {
    let slab: *mut SlabContext = context as *mut SlabContext;

    /*
     * Check that the chunk pointer is actually somewhere on the block and is
     * aligned as expected.
     */
    Assert!(chunk >= SlabBlockGetChunk(slab, block, 0));
    Assert!(chunk <= SlabBlockGetChunk(slab, block, (*slab).chunksPerBlock - 1));
    Assert!(SlabChunkMod(slab, block, chunk) == 0);

    /* Prepare to initialize the chunk header. */
    VALGRIND_MAKE_MEM_UNDEFINED(chunk, Slab_CHUNKHDRSZ);

    MemoryChunkSetHdrMask(
        chunk,
        block,
        MAXALIGN((*slab).chunkSize as usize),
        MCTX_SLAB_ID,
    );

    #[cfg(MEMORY_CONTEXT_CHECKING)]
    {
        (*chunk).requested_size = size;
        /* slab mark to catch clobber of "unused" space */
        Assert!(
            ((*slab).chunkSize as Size)
                < ((*slab).fullChunkSize as Size).wrapping_sub(Slab_CHUNKHDRSZ)
        );
        set_sentinel(MemoryChunkGetPointer(chunk), size);
        VALGRIND_MAKE_MEM_NOACCESS(
            (chunk as *mut c_char)
                .wrapping_add(Slab_CHUNKHDRSZ)
                .wrapping_add((*slab).chunkSize as usize),
            ((*slab).fullChunkSize as Size)
                .wrapping_sub(((*slab).chunkSize as Size).wrapping_add(Slab_CHUNKHDRSZ)),
        );
    }

    #[cfg(RANDOMIZE_ALLOCATED_MEMORY)]
    {
        /* fill the allocated space with junk */
        randomize_mem(MemoryChunkGetPointer(chunk) as *mut c_char, size);
    }

    /* Disallow access to the chunk header. */
    VALGRIND_MAKE_MEM_NOACCESS(chunk, Slab_CHUNKHDRSZ);

    MemoryChunkGetPointer(chunk)
}

#[inline(never)]
unsafe fn SlabAllocFromNewBlock(context: MemoryContext, size: Size, flags: c_int) -> *mut c_void {
    let slab: *mut SlabContext = context as *mut SlabContext;
    let block: *mut SlabBlock;
    let chunk: *mut MemoryChunk;
    let blocklist: *mut dlist_head;
    let blocklist_idx: c_int;

    /* to save allocating a new one, first check the empty blocks list */
    if dclist_count(&raw mut (*slab).emptyblocks) > 0 {
        let node: *mut dlist_node = dclist_pop_head_node(&raw mut (*slab).emptyblocks);

        block = dlist_container!(SlabBlock, node, node);

        /*
         * SlabFree() should have left this block in a valid state with all
         * chunks free.  Ensure that's the case.
         */
        Assert!((*block).nfree == (*slab).chunksPerBlock);

        /* fetch the next chunk from this block */
        chunk = SlabGetNextFreeChunk(slab, block);
    } else {
        block = malloc((*slab).blockSize as _) as *mut SlabBlock;

        if unlikely(block.is_null()) {
            return MemoryContextAllocationFailure(context, size, flags);
        }

        /* Make a vchunk covering the new block's header */
        VALGRIND_MEMPOOL_ALLOC(slab, block, Slab_BLOCKHDRSZ);

        (*block).slab = slab;
        (*context).mem_allocated = (*context)
            .mem_allocated
            .wrapping_add((*slab).blockSize as Size);

        /* use the first chunk in the new block */
        chunk = SlabBlockGetChunk(slab, block, 0);

        (*block).nfree = (*slab).chunksPerBlock - 1;
        (*block).unused = SlabBlockGetChunk(slab, block, 1);
        (*block).freehead = null_mut();
        (*block).nunused = (*slab).chunksPerBlock - 1;
    }

    /* find the blocklist element for storing blocks with 1 used chunk */
    blocklist_idx = SlabBlocklistIndex(slab, (*block).nfree);
    blocklist = slab_blocklist(slab, blocklist_idx);

    /* this better be empty.  We just added a block thinking it was */
    Assert!(dlist_is_empty(blocklist));

    dlist_push_head(blocklist, &raw mut (*block).node);

    (*slab).curBlocklistIndex = blocklist_idx;

    SlabAllocSetupNewChunk(context, block, chunk, size)
}

/*
 * SlabAllocInvalidSize
 *		Handle raising an ERROR for an invalid size request.  We don't do this
 *		in slab alloc as calling the elog functions would force the compiler
 *		to setup the stack frame in SlabAlloc.  For performance reasons, we
 *		want to avoid that.
 */
#[inline(never)]
unsafe fn SlabAllocInvalidSize(context: MemoryContext, size: Size) -> ! {
    pg_func!(SlabAllocInvalidSize);
    let slab: *mut SlabContext = context as *mut SlabContext;

    elog!(
        ERROR,
        "unexpected alloc chunk size %zu (expected %u)",
        size,
        (*slab).chunkSize
    );
}

/*
 * SlabAlloc
 *		Returns a pointer to a newly allocated memory chunk or raises an ERROR
 *		on allocation failure, or returns NULL when flags contains
 *		MCXT_ALLOC_NO_OOM.  'size' must be the same size as was specified
 *		during SlabContextCreate().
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
pub unsafe extern "C" fn SlabAlloc(
    context: MemoryContext,
    size: Size,
    flags: c_int,
) -> *mut c_void {
    let slab: *mut SlabContext = context as *mut SlabContext;
    let block: *mut SlabBlock;
    let chunk: *mut MemoryChunk;

    Assert!(SlabIsValid(slab));

    /* sanity check that this is pointing to a valid blocklist */
    Assert!((*slab).curBlocklistIndex >= 0);
    Assert!((*slab).curBlocklistIndex <= SlabBlocklistIndex(slab, (*slab).chunksPerBlock));

    /*
     * Make sure we only allow correct request size.  This doubles as the
     * MemoryContextCheckSize check.
     */
    if unlikely(size != (*slab).chunkSize as Size) {
        SlabAllocInvalidSize(context, size);
    }

    if unlikely((*slab).curBlocklistIndex == 0) {
        /*
         * Handle the case when there are no partially filled blocks
         * available.  This happens either when the last allocation took the
         * last chunk in the block, or when SlabFree() free'd the final block.
         */
        return SlabAllocFromNewBlock(context, size, flags);
    } else {
        let blocklist: *mut dlist_head = slab_blocklist(slab, (*slab).curBlocklistIndex);
        let new_blocklist_idx: c_int;

        Assert!(!dlist_is_empty(blocklist));

        /* grab the block from the blocklist */
        block = dlist_head_element!(SlabBlock, node, blocklist);

        /* make sure we actually got a valid block, with matching nfree */
        Assert!(!block.is_null());
        Assert!((*slab).curBlocklistIndex == SlabBlocklistIndex(slab, (*block).nfree));
        Assert!((*block).nfree > 0);

        /* fetch the next chunk from this block */
        chunk = SlabGetNextFreeChunk(slab, block);

        /* get the new blocklist index based on the new free chunk count */
        new_blocklist_idx = SlabBlocklistIndex(slab, (*block).nfree);

        /*
         * Handle the case where the blocklist index changes.  This also deals
         * with blocks becoming full as only full blocks go at index 0.
         */
        if unlikely((*slab).curBlocklistIndex != new_blocklist_idx) {
            dlist_delete_from(blocklist, &raw mut (*block).node);
            dlist_push_head(
                slab_blocklist(slab, new_blocklist_idx),
                &raw mut (*block).node,
            );

            if dlist_is_empty(blocklist) {
                (*slab).curBlocklistIndex = SlabFindNextBlockListIndex(slab);
            }
        }
    }

    SlabAllocSetupNewChunk(context, block, chunk, size)
}

/*
 * SlabFree
 *		Frees allocated memory; memory is removed from the slab.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SlabFree(pointer: *mut c_void) {
    pg_func!(SlabFree);
    let chunk: *mut MemoryChunk = PointerGetMemoryChunk(pointer);
    let block: *mut SlabBlock;
    let slab: *mut SlabContext;
    let curBlocklistIdx: c_int;
    let newBlocklistIdx: c_int;

    /* Allow access to the chunk header. */
    VALGRIND_MAKE_MEM_DEFINED(chunk, Slab_CHUNKHDRSZ);

    block = MemoryChunkGetBlock(chunk) as *mut SlabBlock;

    /*
     * For speed reasons we just Assert that the referenced block is good.
     * Future field experience may show that this Assert had better become a
     * regular runtime test-and-elog check.
     */
    Assert!(SlabBlockIsValid(block));
    slab = (*block).slab;

    #[cfg(MEMORY_CONTEXT_CHECKING)]
    {
        /* See comments in AllocSetFree about uses of ERROR and WARNING here */
        /* Test for previously-freed chunk */
        if unlikely((*chunk).requested_size == InvalidAllocSize) {
            elog!(
                ERROR,
                "detected double pfree in %s %p",
                (*slab).header.name,
                chunk
            );
        }
        /* Test for someone scribbling on unused space in chunk */
        Assert!(
            ((*slab).chunkSize as Size)
                < ((*slab).fullChunkSize as Size).wrapping_sub(Slab_CHUNKHDRSZ)
        );
        if !sentinel_ok(pointer, (*slab).chunkSize as Size) {
            elog!(
                WARNING,
                "detected write past chunk end in %s %p",
                (*slab).header.name,
                chunk
            );
        }
        /* Reset requested_size to InvalidAllocSize in free chunks */
        (*chunk).requested_size = InvalidAllocSize;
    }

    /* push this chunk onto the head of the block's free list */
    *(pointer as *mut *mut MemoryChunk) = (*block).freehead;
    (*block).freehead = chunk;

    (*block).nfree += 1;

    Assert!((*block).nfree > 0);
    Assert!((*block).nfree <= (*slab).chunksPerBlock);

    #[cfg(CLOBBER_FREED_MEMORY)]
    {
        /* don't wipe the free list MemoryChunk pointer stored in the chunk */
        wipe_mem(
            (pointer as *mut c_char).wrapping_add(size_of::<*mut MemoryChunk>()),
            ((*slab).chunkSize as Size).wrapping_sub(size_of::<*mut MemoryChunk>()),
        );
    }

    curBlocklistIdx = SlabBlocklistIndex(slab, (*block).nfree - 1);
    newBlocklistIdx = SlabBlocklistIndex(slab, (*block).nfree);

    /*
     * Check if the block needs to be moved to another element on the
     * blocklist based on it now having 1 more free chunk.
     */
    if unlikely(curBlocklistIdx != newBlocklistIdx) {
        /* do the move */
        dlist_delete_from(
            slab_blocklist(slab, curBlocklistIdx),
            &raw mut (*block).node,
        );
        dlist_push_head(
            slab_blocklist(slab, newBlocklistIdx),
            &raw mut (*block).node,
        );

        /*
         * The blocklist[curBlocklistIdx] may now be empty or we may now be
         * able to use a lower-element blocklist.  We'll need to redetermine
         * what the slab->curBlocklistIndex is if the current blocklist was
         * changed or if a lower element one was changed.  We must ensure we
         * use the list with the fullest block(s).
         */
        if (*slab).curBlocklistIndex >= curBlocklistIdx {
            (*slab).curBlocklistIndex = SlabFindNextBlockListIndex(slab);

            /*
             * We know there must be a block with at least 1 unused chunk as
             * we just pfree'd one.  Ensure curBlocklistIndex reflects this.
             */
            Assert!((*slab).curBlocklistIndex > 0);
        }
    }

    /* Handle when a block becomes completely empty */
    if unlikely((*block).nfree == (*slab).chunksPerBlock) {
        /* remove the block */
        dlist_delete_from(
            slab_blocklist(slab, newBlocklistIdx),
            &raw mut (*block).node,
        );

        /*
         * To avoid thrashing malloc/free, we keep a list of empty blocks that
         * we can reuse again instead of having to malloc a new one.
         */
        if dclist_count(&raw mut (*slab).emptyblocks) < SLAB_MAXIMUM_EMPTY_BLOCKS as uint32 {
            dclist_push_head(&raw mut (*slab).emptyblocks, &raw mut (*block).node);
        } else {
            /*
             * When we have enough empty blocks stored already, we actually
             * free the block.
             */
            #[cfg(CLOBBER_FREED_MEMORY)]
            wipe_mem(block, (*slab).blockSize as usize);

            /* As in aset.c, free block-header vchunks explicitly */
            VALGRIND_MEMPOOL_FREE(slab, block);

            free(block as *mut c_void);
            (*slab).header.mem_allocated = (*slab)
                .header
                .mem_allocated
                .wrapping_sub((*slab).blockSize as Size);
        }

        /*
         * Check if we need to reset the blocklist index.  This is required
         * when the blocklist this block is on has become completely empty.
         */
        if (*slab).curBlocklistIndex == newBlocklistIdx
            && dlist_is_empty(slab_blocklist(slab, newBlocklistIdx))
        {
            (*slab).curBlocklistIndex = SlabFindNextBlockListIndex(slab);
        }
    }
}

/*
 * SlabRealloc
 *		Change the allocated size of a chunk.
 *
 * As Slab is designed for allocating equally-sized chunks of memory, it can't
 * do an actual chunk size change.  We try to be gentle and allow calls with
 * exactly the same size, as in that case we can simply return the same
 * chunk.  When the size differs, we throw an error.
 *
 * We could also allow requests with size < chunkSize.  That however seems
 * rather pointless - Slab is meant for chunks of constant size, and moreover
 * realloc is usually used to enlarge the chunk.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn SlabRealloc(
    pointer: *mut c_void,
    size: Size,
    flags: c_int,
) -> *mut c_void {
    pg_func!(SlabRealloc);
    let chunk: *mut MemoryChunk = PointerGetMemoryChunk(pointer);
    let block: *mut SlabBlock;
    let slab: *mut SlabContext;

    /* Allow access to the chunk header. */
    VALGRIND_MAKE_MEM_DEFINED(chunk, Slab_CHUNKHDRSZ);

    block = MemoryChunkGetBlock(chunk) as *mut SlabBlock;

    /* Disallow access to the chunk header. */
    VALGRIND_MAKE_MEM_NOACCESS(chunk, Slab_CHUNKHDRSZ);

    /*
     * Try to verify that we have a sane block pointer: the block header
     * should reference a slab context.  (We use a test-and-elog, not just
     * Assert, because it seems highly likely that we're here in error in the
     * first place.)
     */
    if !SlabBlockIsValid(block) {
        elog!(ERROR, "could not find block containing chunk %p", chunk);
    }
    slab = (*block).slab;

    /* can't do actual realloc with slab, but let's try to be gentle */
    if size == (*slab).chunkSize as Size {
        return pointer;
    }

    elog!(ERROR, "slab allocator does not support realloc()");
    /* return NULL;				/* keep compiler quiet */ */
}

/*
 * SlabGetChunkContext
 *		Return the MemoryContext that 'pointer' belongs to.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SlabGetChunkContext(pointer: *mut c_void) -> MemoryContext {
    let chunk: *mut MemoryChunk = PointerGetMemoryChunk(pointer);
    let block: *mut SlabBlock;

    /* Allow access to the chunk header. */
    VALGRIND_MAKE_MEM_DEFINED(chunk, Slab_CHUNKHDRSZ);

    block = MemoryChunkGetBlock(chunk) as *mut SlabBlock;

    /* Disallow access to the chunk header. */
    VALGRIND_MAKE_MEM_NOACCESS(chunk, Slab_CHUNKHDRSZ);

    Assert!(SlabBlockIsValid(block));

    &raw mut (*(*block).slab).header
}

/*
 * SlabGetChunkSpace
 *		Given a currently-allocated chunk, determine the total space
 *		it occupies (including all memory-allocation overhead).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SlabGetChunkSpace(pointer: *mut c_void) -> Size {
    let chunk: *mut MemoryChunk = PointerGetMemoryChunk(pointer);
    let block: *mut SlabBlock;
    let slab: *mut SlabContext;

    /* Allow access to the chunk header. */
    VALGRIND_MAKE_MEM_DEFINED(chunk, Slab_CHUNKHDRSZ);

    block = MemoryChunkGetBlock(chunk) as *mut SlabBlock;

    /* Disallow access to the chunk header. */
    VALGRIND_MAKE_MEM_NOACCESS(chunk, Slab_CHUNKHDRSZ);

    Assert!(SlabBlockIsValid(block));
    slab = (*block).slab;

    (*slab).fullChunkSize as Size
}

/*
 * SlabIsEmpty
 *		Is the slab empty of any allocated space?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SlabIsEmpty(context: MemoryContext) -> bool {
    Assert!(SlabIsValid(context as *mut SlabContext));

    (*context).mem_allocated == 0
}

/*
 * SlabStats
 *		Compute stats about memory consumption of a Slab context.
 *
 * printfunc: if not NULL, pass a human-readable stats string to this.
 * passthru: pass this pointer through to printfunc.
 * totals: if not NULL, add stats about this context into *totals.
 * print_to_stderr: print stats to stderr if true, elog otherwise.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SlabStats(
    context: MemoryContext,
    printfunc: MemoryStatsPrintFunc,
    passthru: *mut c_void,
    totals: *mut MemoryContextCounters,
    print_to_stderr: bool,
) {
    let slab: *mut SlabContext = context as *mut SlabContext;
    let mut nblocks: Size = 0;
    let mut freechunks: Size = 0;
    let mut totalspace: Size;
    let mut freespace: Size = 0;
    let mut i: c_int;

    Assert!(SlabIsValid(slab));

    /* Include context header in totalspace */
    totalspace = Slab_CONTEXT_HDRSZ((*slab).chunksPerBlock);

    /* Add the space consumed by blocks in the emptyblocks list */
    /* (a uint32 product, converted to Size for the addition) */
    totalspace = totalspace.wrapping_add(
        dclist_count(&raw mut (*slab).emptyblocks).wrapping_mul((*slab).blockSize) as Size,
    );

    i = 0;
    while i < SLAB_BLOCKLIST_COUNT {
        let mut iter: dlist_iter = core::mem::zeroed();

        dlist_foreach!(iter, slab_blocklist(slab, i), {
            let block: *mut SlabBlock = dlist_container!(SlabBlock, node, iter.cur);

            nblocks += 1;
            totalspace = totalspace.wrapping_add((*slab).blockSize as Size);
            /* uint32 * int32: a uint32 product, converted to Size */
            freespace = freespace
                .wrapping_add((*slab).fullChunkSize.wrapping_mul((*block).nfree as uint32) as Size);
            /* the int32 converted to Size */
            freechunks = freechunks.wrapping_add((*block).nfree as Size);
        });
        i += 1;
    }

    if printfunc.is_some() {
        let mut stats_string: [c_char; 200] = [0; 200]; /* uninitialized in the C */

        /* XXX should we include free chunks on empty blocks? */
        snprintf!(
            stats_string.as_mut_ptr(),
            size_of_val(&stats_string),
            "%zu total in %zu blocks; %u empty blocks; %zu free (%zu chunks); %zu used",
            totalspace,
            nblocks,
            dclist_count(&raw mut (*slab).emptyblocks),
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
 * SlabCheck
 *		Walk through all blocks looking for inconsistencies.
 *
 * NOTE: report errors as WARNING, *not* ERROR or FATAL.  Otherwise you'll
 * find yourself in an infinite loop when trouble occurs, because this
 * routine will be entered again when elog cleanup tries to release memory!
 */
#[cfg(MEMORY_CONTEXT_CHECKING)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SlabCheck(context: MemoryContext) {
    pg_func!(SlabCheck);
    let slab: *mut SlabContext = context as *mut SlabContext;
    let mut i: c_int;
    let mut nblocks: c_int = 0;
    let name: *const c_char = (*slab).header.name;
    let mut iter: dlist_iter = core::mem::zeroed();

    Assert!(SlabIsValid(slab));
    Assert!((*slab).chunksPerBlock > 0);

    /*
     * Have a look at the empty blocks.  These should have all their chunks
     * marked as free.  Ensure that's the case.
     */
    dclist_foreach!(iter, &raw mut (*slab).emptyblocks, {
        let block: *mut SlabBlock = dlist_container!(SlabBlock, node, iter.cur);

        if (*block).nfree != (*slab).chunksPerBlock {
            elog!(
                WARNING,
                "problem in slab %s: empty block %p should have %d free chunks but has %d chunks free",
                name,
                block,
                (*slab).chunksPerBlock,
                (*block).nfree
            );
        }
    });

    /* walk the non-empty block lists */
    i = 0;
    while i < SLAB_BLOCKLIST_COUNT {
        let mut j: c_int;
        let mut nfree: c_int;

        /* walk all blocks on this blocklist */
        dlist_foreach!(iter, slab_blocklist(slab, i), {
            let block: *mut SlabBlock = dlist_container!(SlabBlock, node, iter.cur);
            let mut cur_chunk: *mut MemoryChunk;

            /*
             * Make sure the number of free chunks (in the block header)
             * matches the position in the blocklist.
             */
            if SlabBlocklistIndex(slab, (*block).nfree) != i {
                elog!(
                    WARNING,
                    "problem in slab %s: block %p is on blocklist %d but should be on blocklist %d",
                    name,
                    block,
                    i,
                    SlabBlocklistIndex(slab, (*block).nfree)
                );
            }

            /* make sure the block is not empty */
            if (*block).nfree >= (*slab).chunksPerBlock {
                elog!(
                    WARNING,
                    "problem in slab %s: empty block %p incorrectly stored on blocklist element %d",
                    name,
                    block,
                    i
                );
            }

            /* make sure the slab pointer correctly points to this context */
            if (*block).slab != slab {
                elog!(
                    WARNING,
                    "problem in slab %s: bogus slab link in block %p",
                    name,
                    block
                );
            }

            /* reset the array of free chunks for this block */
            libc::memset(
                (*slab).isChunkFree as *mut c_void,
                0,
                ((*slab).chunksPerBlock as Size).wrapping_mul(size_of::<bool>()),
            );
            nfree = 0;

            /* walk through the block's free list chunks */
            cur_chunk = (*block).freehead;
            while !cur_chunk.is_null() {
                let chunkidx: c_int = SlabChunkIndex(slab, block, cur_chunk) as c_int;

                /*
                 * Ensure the free list link points to something on the block
                 * at an address aligned according to the full chunk size.
                 */
                if cur_chunk < SlabBlockGetChunk(slab, block, 0)
                    || cur_chunk > SlabBlockGetChunk(slab, block, (*slab).chunksPerBlock - 1)
                    || SlabChunkMod(slab, block, cur_chunk) != 0
                {
                    elog!(
                        WARNING,
                        "problem in slab %s: bogus free list link %p in block %p",
                        name,
                        cur_chunk,
                        block
                    );
                }

                /* count the chunk and mark it free on the free chunk array */
                nfree += 1;
                *(*slab).isChunkFree.wrapping_offset(chunkidx as isize) = true;

                /* read pointer of the next free chunk */
                VALGRIND_MAKE_MEM_DEFINED(
                    MemoryChunkGetPointer(cur_chunk),
                    size_of::<*mut MemoryChunk>(),
                );
                cur_chunk = *(SlabChunkGetPointer(cur_chunk) as *mut *mut MemoryChunk);
            }

            /* check that the unused pointer matches what nunused claims */
            if SlabBlockGetChunk(
                slab,
                block,
                (*slab).chunksPerBlock.wrapping_sub((*block).nunused),
            ) != (*block).unused
            {
                elog!(
                    WARNING,
                    "problem in slab %s: mismatch detected between nunused chunks and unused pointer in block %p",
                    name,
                    block
                );
            }

            /*
             * count the remaining free chunks that have yet to make it onto
             * the block's free list.
             */
            cur_chunk = (*block).unused;
            j = 0;
            while j < (*block).nunused {
                let chunkidx: c_int = SlabChunkIndex(slab, block, cur_chunk) as c_int;

                /* count the chunk as free and mark it as so in the array */
                nfree += 1;
                if chunkidx < (*slab).chunksPerBlock {
                    *(*slab).isChunkFree.wrapping_offset(chunkidx as isize) = true;
                }

                /* move forward 1 chunk */
                cur_chunk = (cur_chunk as *mut c_char).wrapping_add((*slab).fullChunkSize as usize)
                    as *mut MemoryChunk;
                j += 1;
            }

            j = 0;
            while j < (*slab).chunksPerBlock {
                if !*(*slab).isChunkFree.wrapping_offset(j as isize) {
                    let chunk: *mut MemoryChunk = SlabBlockGetChunk(slab, block, j);
                    let chunkblock: *mut SlabBlock;

                    /* Allow access to the chunk header. */
                    VALGRIND_MAKE_MEM_DEFINED(chunk, Slab_CHUNKHDRSZ);

                    chunkblock = MemoryChunkGetBlock(chunk) as *mut SlabBlock;

                    /* Disallow access to the chunk header. */
                    VALGRIND_MAKE_MEM_NOACCESS(chunk, Slab_CHUNKHDRSZ);

                    /*
                     * check the chunk's blockoffset correctly points back to
                     * the block
                     */
                    if chunkblock != block {
                        elog!(
                            WARNING,
                            "problem in slab %s: bogus block link in block %p, chunk %p",
                            name,
                            block,
                            chunk
                        );
                    }

                    /* check the sentinel byte is intact */
                    Assert!(
                        ((*slab).chunkSize as Size)
                            < ((*slab).fullChunkSize as Size).wrapping_sub(Slab_CHUNKHDRSZ)
                    );
                    if !sentinel_ok(
                        chunk,
                        Slab_CHUNKHDRSZ.wrapping_add((*slab).chunkSize as Size),
                    ) {
                        elog!(
                            WARNING,
                            "problem in slab %s: detected write past chunk end in block %p, chunk %p",
                            name,
                            block,
                            chunk
                        );
                    }
                }
                j += 1;
            }

            /*
             * Make sure we got the expected number of free chunks (as tracked
             * in the block header).
             */
            if nfree != (*block).nfree {
                elog!(
                    WARNING,
                    "problem in slab %s: nfree in block %p is %d but %d chunk were found as free",
                    name,
                    block,
                    (*block).nfree,
                    nfree
                );
            }

            nblocks += 1;
        });
        i += 1;
    }

    /* the stored empty blocks are tracked in mem_allocated too */
    /* (int += uint32: computed in unsigned int, stored back in the int) */
    nblocks = (nblocks as uint32).wrapping_add(dclist_count(&raw mut (*slab).emptyblocks)) as c_int;

    /* (int * uint32: a uint32 product, converted to Size for the comparison) */
    Assert!(
        (nblocks as uint32).wrapping_mul((*slab).blockSize) as Size == (*context).mem_allocated
    );
}

/* MEMORY_CONTEXT_CHECKING */
