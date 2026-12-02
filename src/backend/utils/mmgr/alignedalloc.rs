/*-------------------------------------------------------------------------
 *
 * alignedalloc.rs
 *	  Allocator functions to implement palloc_aligned
 *
 * This is not a fully-fledged MemoryContext type as there is no means to
 * create a MemoryContext of this type.  The code here only serves to allow
 * operations such as pfree() and repalloc() to work correctly on a memory
 * chunk that was allocated by palloc_aligned().
 *
 * Portions Copyright (c) 2022-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/utils/mmgr/alignedalloc.rs
 *
 * Ported from alignedalloc.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * The #ifdefs of the C on MEMORY_CONTEXT_CHECKING and USE_VALGRIND are
 * #[cfg]s of the same names (see MANUAL_CFGS in src/pg_sys/build.rs and
 * RULES.md, section 8).
 */

use core::ffi::*;
use core::mem::size_of;

use pg_sys::*;

pg_check_decl!(AlignedAllocFree(_));
pg_check_decl!(AlignedAllocRealloc(_, _, _));
pg_check_decl!(AlignedAllocGetChunkContext(_));
pg_check_decl!(AlignedAllocGetChunkSpace(_));

/*
 * AlignedAllocFree
 *		Frees allocated memory; memory is removed from its owning context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlignedAllocFree(pointer: *mut c_void) {
    pg_func!(AlignedAllocFree);
    let chunk: *mut MemoryChunk = PointerGetMemoryChunk(pointer);
    let unaligned: *mut c_void;

    VALGRIND_MAKE_MEM_DEFINED(chunk, size_of::<MemoryChunk>());

    Assert!(!MemoryChunkIsExternal(chunk));

    /* obtain the original (unaligned) allocated pointer */
    unaligned = MemoryChunkGetBlock(chunk);

    #[cfg(MEMORY_CONTEXT_CHECKING)]
    {
        /* Test for someone scribbling on unused space in chunk */
        if !sentinel_ok(pointer, (*chunk).requested_size) {
            elog!(
                WARNING,
                "detected write past chunk end in %s %p",
                (*GetMemoryChunkContext(unaligned)).name,
                chunk
            );
        }
    }

    /*
     * Create a dummy vchunk covering the start of the unaligned chunk, but
     * not overlapping the aligned chunk.  This will be freed while pfree'ing
     * the unaligned chunk, keeping Valgrind happy.  Then when we return to
     * the outer pfree, that will clean up the vchunk for the aligned chunk.
     */
    /*
     * Without USE_VALGRIND the C macro expands to nothing and does not
     * evaluate its arguments, among them the call GetMemoryChunkContext(),
     * which raises an ERROR for a chunk of a bump context.  So the call is
     * made only under USE_VALGRIND here.
     */
    #[cfg(USE_VALGRIND)]
    VALGRIND_MEMPOOL_ALLOC(
        GetMemoryChunkContext(unaligned),
        unaligned,
        (pointer as *mut c_char).offset_from(unaligned as *mut c_char) as Size,
    );

    /* Recursively pfree the unaligned chunk */
    pfree(unaligned);
}

/*
 * AlignedAllocRealloc
 *		Change the allocated size of a chunk and return possibly a different
 *		pointer to a memory address aligned to the same boundary as the
 *		originally requested alignment.  The contents of 'pointer' will be
 *		copied into the returned pointer up until 'size'.  Any additional
 *		memory will be uninitialized.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlignedAllocRealloc(
    pointer: *mut c_void,
    size: Size,
    flags: c_int,
) -> *mut c_void {
    let redirchunk: *mut MemoryChunk = PointerGetMemoryChunk(pointer);
    let alignto: Size;
    let unaligned: *mut c_void;
    let ctx: MemoryContext;
    let old_size: Size;
    let newptr: *mut c_void;

    VALGRIND_MAKE_MEM_DEFINED(redirchunk, size_of::<MemoryChunk>());

    alignto = MemoryChunkGetValue(redirchunk);
    unaligned = MemoryChunkGetBlock(redirchunk);

    /* sanity check this is a power of 2 value */
    Assert!((alignto & (alignto.wrapping_sub(1))) == 0);

    /*
     * Determine the size of the original allocation.  We can't determine this
     * exactly as GetMemoryChunkSpace() returns the total space used for the
     * allocation, which for contexts like aset includes rounding up to the
     * next power of 2.  However, this value is just used to memcpy() the old
     * data into the new allocation, so we only need to concern ourselves with
     * not reading beyond the end of the original allocation's memory.  The
     * drawback here is that we may copy more bytes than we need to, which
     * only amounts to wasted effort.  We can safely subtract the extra bytes
     * that we requested to allow us to align the pointer.  We must also
     * subtract the space for the unaligned pointer's MemoryChunk since
     * GetMemoryChunkSpace should have included that.  This does assume that
     * all context types use MemoryChunk as a chunk header.
     */
    old_size = GetMemoryChunkSpace(unaligned)
        .wrapping_sub(PallocAlignedExtraBytes(alignto))
        .wrapping_sub(size_of::<MemoryChunk>());

    #[cfg(MEMORY_CONTEXT_CHECKING)]
    {
        /* check that GetMemoryChunkSpace returned something realistic */
        Assert!(old_size >= (*redirchunk).requested_size);
    }

    /*
     * To keep things simple, we always allocate a new aligned chunk and copy
     * data into it.  Because of the above inaccuracy, this may end in copying
     * more data than was in the original allocation request size, but that
     * should be OK.
     */
    ctx = GetMemoryChunkContext(unaligned);
    newptr = MemoryContextAllocAligned(ctx, size, alignto, flags);

    /* Cope cleanly with OOM */
    if unlikely(newptr.is_null()) {
        VALGRIND_MAKE_MEM_NOACCESS(redirchunk, size_of::<MemoryChunk>());
        return MemoryContextAllocationFailure(ctx, size, flags);
    }

    /*
     * We may memcpy more than the original allocation request size, which
     * would result in trying to copy trailing bytes that the original
     * MemoryContextAllocAligned call marked NOACCESS.  So we must mark the
     * entire old_size as defined.  That's slightly annoying, but probably not
     * worth improving.
     */
    VALGRIND_MAKE_MEM_DEFINED(pointer, old_size);
    libc::memcpy(newptr, pointer, Min(size, old_size));

    /*
     * Create a dummy vchunk covering the start of the old unaligned chunk,
     * but not overlapping the aligned chunk.  This will be freed while
     * pfree'ing the old unaligned chunk, keeping Valgrind happy.  Then when
     * we return to repalloc, it will move the vchunk for the aligned chunk.
     */
    VALGRIND_MEMPOOL_ALLOC(
        ctx,
        unaligned,
        (pointer as usize).wrapping_sub(unaligned as usize),
    );

    pfree(unaligned);

    newptr
}

/*
 * AlignedAllocGetChunkContext
 *		Return the MemoryContext that 'pointer' belongs to.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlignedAllocGetChunkContext(pointer: *mut c_void) -> MemoryContext {
    let redirchunk: *mut MemoryChunk = PointerGetMemoryChunk(pointer);
    let cxt: MemoryContext;

    VALGRIND_MAKE_MEM_DEFINED(redirchunk, size_of::<MemoryChunk>());

    Assert!(!MemoryChunkIsExternal(redirchunk));

    cxt = GetMemoryChunkContext(MemoryChunkGetBlock(redirchunk));

    VALGRIND_MAKE_MEM_NOACCESS(redirchunk, size_of::<MemoryChunk>());

    cxt
}

/*
 * AlignedAllocGetChunkSpace
 *		Given a currently-allocated chunk, determine the total space
 *		it occupies (including all memory-allocation overhead).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlignedAllocGetChunkSpace(pointer: *mut c_void) -> Size {
    let redirchunk: *mut MemoryChunk = PointerGetMemoryChunk(pointer);
    let unaligned: *mut c_void;
    let space: Size;

    VALGRIND_MAKE_MEM_DEFINED(redirchunk, size_of::<MemoryChunk>());

    unaligned = MemoryChunkGetBlock(redirchunk);
    space = GetMemoryChunkSpace(unaligned);

    VALGRIND_MAKE_MEM_NOACCESS(redirchunk, size_of::<MemoryChunk>());

    space
}
