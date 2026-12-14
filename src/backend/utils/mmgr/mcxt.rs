/*-------------------------------------------------------------------------
 *
 * mcxt.rs
 *	  POSTGRES memory context management code.
 *
 * This module handles context management operations that are independent
 * of the particular kind of context being operated on.  It calls
 * context-type-specific operations via the function pointers in a
 * context's MemoryContextMethods struct.
 *
 * A note about Valgrind support: when USE_VALGRIND is defined, we provide
 * support for memory leak tracking at the allocation-unit level.  Valgrind
 * does leak detection by tracking allocated "chunks", which can be grouped
 * into "pools".  The "chunk" terminology is overloaded, since we use that
 * word for our allocation units, and it's sometimes important to distinguish
 * those from the Valgrind objects that describe them.  To reduce confusion,
 * let's use the terms "vchunk" and "vpool" for the Valgrind objects.
 *
 * We use a separate vpool for each memory context.  The context-type-specific
 * code is responsible for creating and deleting the vpools, and also for
 * creating vchunks to cover its management data structures such as block
 * headers.  (There must be a vchunk that includes every pointer we want
 * Valgrind to consider for leak-tracking purposes.)  This module creates
 * and deletes the vchunks that cover the caller-visible allocated chunks.
 * However, the context-type-specific code must handle cleaning up those
 * vchunks too during memory context reset operations.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/mmgr/mcxt.rs
 *
 * Ported from mcxt.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * The #ifdefs of the C on MEMORY_CONTEXT_CHECKING, USE_VALGRIND and
 * USE_ASSERT_CHECKING are #[cfg]s of the same names (see MANUAL_CFGS and
 * CONFIG_CFGS in src/pg_sys/build.rs and RULES.md, section 8).
 *
 * The Valgrind client requests of memdebug.h are empty macros without
 * USE_VALGRIND, which do not evaluate their arguments; their twins are
 * functions, which do.  Every call below passes locals only, except where
 * a local exists only under some #ifdef: such a call is under the same cfg.
 *
 * pg_noinline is #[inline(never)]; a static inline function is
 * #[inline(always)], as it is on the pfree() and repalloc() fast path.
 */

use core::ffi::*;
use core::mem::size_of;
use core::ptr::null_mut;
use core::sync::atomic::{Ordering, compiler_fence};

use pg_sys::libc::{memcpy, memset, stderr, strcat, strcmp, strcpy, strlen, strnlen};
use pg_sys::*;

pg_check_decl!(MemoryContextInit());
pg_check_decl!(MemoryContextReset(_));
pg_check_decl!(MemoryContextResetOnly(_));
pg_check_decl!(MemoryContextResetChildren(_));
pg_check_decl!(MemoryContextDelete(_));
pg_check_decl!(MemoryContextDeleteChildren(_));
pg_check_decl!(MemoryContextRegisterResetCallback(_, _));
pg_check_decl!(MemoryContextUnregisterResetCallback(_, _));
pg_check_decl!(MemoryContextSetIdentifier(_, _));
pg_check_decl!(MemoryContextSetParent(_, _));
pg_check_decl!(MemoryContextAllowInCriticalSection(_, _));
pg_check_decl!(GetMemoryChunkContext(_));
pg_check_decl!(GetMemoryChunkSpace(_));
pg_check_decl!(MemoryContextGetParent(_));
pg_check_decl!(MemoryContextIsEmpty(_));
pg_check_decl!(MemoryContextMemAllocated(_, _));
pg_check_decl!(MemoryContextMemConsumed(_, _));
pg_check_decl!(MemoryContextStats(_));
pg_check_decl!(MemoryContextStatsDetail(_, _, _, _));
#[cfg(MEMORY_CONTEXT_CHECKING)]
pg_check_decl!(MemoryContextCheck(_));
pg_check_decl!(MemoryContextCreate(_, _, _, _, _));
pg_check_decl!(MemoryContextAllocationFailure(_, _, _));
pg_check_decl!(MemoryContextSizeFailure(_, _, _));
pg_check_decl!(MemoryContextAlloc(_, _));
pg_check_decl!(MemoryContextAllocZero(_, _));
pg_check_decl!(MemoryContextAllocExtended(_, _, _));
pg_check_decl!(HandleLogMemoryContextInterrupt());
pg_check_decl!(ProcessLogMemoryContextInterrupt());
pg_check_decl!(palloc(_));
pg_check_decl!(palloc0(_));
pg_check_decl!(palloc_extended(_, _));
pg_check_decl!(MemoryContextAllocAligned(_, _, _, _));
pg_check_decl!(palloc_aligned(_, _, _));
pg_check_decl!(pfree(_));
pg_check_decl!(repalloc(_, _));
pg_check_decl!(repalloc_extended(_, _, _));
pg_check_decl!(repalloc0(_, _, _));
pg_check_decl!(add_size(_, _));
pg_check_decl!(mul_size(_, _));
pg_check_decl!(palloc_mul(_, _));
pg_check_decl!(palloc0_mul(_, _));
pg_check_decl!(palloc_mul_extended(_, _, _));
pg_check_decl!(repalloc_mul(_, _, _));
pg_check_decl!(repalloc_mul_extended(_, _, _, _));
pg_check_decl!(MemoryContextAllocHuge(_, _));
pg_check_decl!(repalloc_huge(_, _));
pg_check_decl!(MemoryContextStrdup(_, _));
pg_check_decl!(pstrdup(_));
pg_check_decl!(pnstrdup(_, _));
pg_check_decl!(pchomp(_));

/* (the C's prototypes of the Bogus* functions: not needed in Rust) */

/*****************************************************************************
 *	  GLOBAL MEMORY															 *
 *****************************************************************************/
/*
 * #define BOGUS_MCTX(id) \
 *	[id].free_p = BogusFree, \
 *	[id].realloc = BogusRealloc, \
 *	[id].get_chunk_context = BogusGetChunkContext, \
 *	[id].get_chunk_space = BogusGetChunkSpace
 *
 * The entry with the four members the macro sets; the others are NULL, as
 * the members a designated initializer leaves out are.
 */
const BOGUS_MCTX: MemoryContextMethods = MemoryContextMethods {
    alloc: None,
    free_p: Some(BogusFree),
    realloc: Some(BogusRealloc),
    reset: None,
    delete_context: None,
    get_chunk_context: Some(BogusGetChunkContext),
    get_chunk_space: Some(BogusGetChunkSpace),
    is_empty: None,
    stats: None,
    #[cfg(MEMORY_CONTEXT_CHECKING)]
    check: None,
};

/*
 * Indexed by MemoryContextMethodID: the C's designated initializers put
 * each entry at its id, and so does the order of this array, which the
 * assertions after it check.
 */
static mcxt_methods: [MemoryContextMethods; 16] = [
    /* MCTX_0_RESERVED_UNUSEDMEM_ID */
    BOGUS_MCTX,
    /* MCTX_1_RESERVED_GLIBC_ID */
    BOGUS_MCTX,
    /* MCTX_2_RESERVED_GLIBC_ID */
    BOGUS_MCTX,
    /* aset.c */
    MemoryContextMethods {
        alloc: Some(AllocSetAlloc),
        free_p: Some(AllocSetFree),
        realloc: Some(AllocSetRealloc),
        reset: Some(AllocSetReset),
        delete_context: Some(AllocSetDelete),
        get_chunk_context: Some(AllocSetGetChunkContext),
        get_chunk_space: Some(AllocSetGetChunkSpace),
        is_empty: Some(AllocSetIsEmpty),
        stats: Some(AllocSetStats),
        #[cfg(MEMORY_CONTEXT_CHECKING)]
        check: Some(AllocSetCheck),
    },
    /* generation.c */
    MemoryContextMethods {
        alloc: Some(GenerationAlloc),
        free_p: Some(GenerationFree),
        realloc: Some(GenerationRealloc),
        reset: Some(GenerationReset),
        delete_context: Some(GenerationDelete),
        get_chunk_context: Some(GenerationGetChunkContext),
        get_chunk_space: Some(GenerationGetChunkSpace),
        is_empty: Some(GenerationIsEmpty),
        stats: Some(GenerationStats),
        #[cfg(MEMORY_CONTEXT_CHECKING)]
        check: Some(GenerationCheck),
    },
    /* slab.c */
    MemoryContextMethods {
        alloc: Some(SlabAlloc),
        free_p: Some(SlabFree),
        realloc: Some(SlabRealloc),
        reset: Some(SlabReset),
        delete_context: Some(SlabDelete),
        get_chunk_context: Some(SlabGetChunkContext),
        get_chunk_space: Some(SlabGetChunkSpace),
        is_empty: Some(SlabIsEmpty),
        stats: Some(SlabStats),
        #[cfg(MEMORY_CONTEXT_CHECKING)]
        check: Some(SlabCheck),
    },
    /* alignedalloc.c */
    MemoryContextMethods {
        alloc: None, /* not required */
        free_p: Some(AlignedAllocFree),
        realloc: Some(AlignedAllocRealloc),
        reset: None,          /* not required */
        delete_context: None, /* not required */
        get_chunk_context: Some(AlignedAllocGetChunkContext),
        get_chunk_space: Some(AlignedAllocGetChunkSpace),
        is_empty: None, /* not required */
        stats: None,    /* not required */
        #[cfg(MEMORY_CONTEXT_CHECKING)]
        check: None, /* not required */
    },
    /* bump.c */
    MemoryContextMethods {
        alloc: Some(BumpAlloc),
        free_p: Some(BumpFree),
        realloc: Some(BumpRealloc),
        reset: Some(BumpReset),
        delete_context: Some(BumpDelete),
        get_chunk_context: Some(BumpGetChunkContext),
        get_chunk_space: Some(BumpGetChunkSpace),
        is_empty: Some(BumpIsEmpty),
        stats: Some(BumpStats),
        #[cfg(MEMORY_CONTEXT_CHECKING)]
        check: Some(BumpCheck),
    },
    /*
     * Reserved and unused IDs should have dummy entries here.  This allows us
     * to fail cleanly if a bogus pointer is passed to pfree or the like.  It
     * seems sufficient to provide routines for the methods that might get
     * invoked from inspection of a chunk (see MCXT_METHOD calls below).
     */
    /* MCTX_8_UNUSED_ID */
    BOGUS_MCTX,
    /* MCTX_9_UNUSED_ID */
    BOGUS_MCTX,
    /* MCTX_10_UNUSED_ID */
    BOGUS_MCTX,
    /* MCTX_11_UNUSED_ID */
    BOGUS_MCTX,
    /* MCTX_12_UNUSED_ID */
    BOGUS_MCTX,
    /* MCTX_13_UNUSED_ID */
    BOGUS_MCTX,
    /* MCTX_14_UNUSED_ID */
    BOGUS_MCTX,
    /* MCTX_15_RESERVED_WIPEDMEM_ID */
    BOGUS_MCTX,
];

/* The ids that the order of mcxt_methods[] assumes */
const _: () = {
    assert!(MCTX_0_RESERVED_UNUSEDMEM_ID == 0);
    assert!(MCTX_1_RESERVED_GLIBC_ID == 1);
    assert!(MCTX_2_RESERVED_GLIBC_ID == 2);
    assert!(MCTX_ASET_ID == 3);
    assert!(MCTX_GENERATION_ID == 4);
    assert!(MCTX_SLAB_ID == 5);
    assert!(MCTX_ALIGNED_REDIRECT_ID == 6);
    assert!(MCTX_BUMP_ID == 7);
    assert!(MCTX_8_UNUSED_ID == 8);
    assert!(MCTX_9_UNUSED_ID == 9);
    assert!(MCTX_10_UNUSED_ID == 10);
    assert!(MCTX_11_UNUSED_ID == 11);
    assert!(MCTX_12_UNUSED_ID == 12);
    assert!(MCTX_13_UNUSED_ID == 13);
    assert!(MCTX_14_UNUSED_ID == 14);
    assert!(MCTX_15_RESERVED_WIPEDMEM_ID == 15);
    /* the C's array has 1 << MEMORY_CONTEXT_METHODID_BITS entries */
    assert!(MEMORY_CONTEXT_METHODID_MASK == 15);
};

/* #undef BOGUS_MCTX */

/*
 * CurrentMemoryContext
 *		Default memory context for allocations.
 */
#[unsafe(no_mangle)]
pub static mut CurrentMemoryContext: MemoryContext = null_mut();

/*
 * Standard top-level contexts. For a description of the purpose of each
 * of these contexts, refer to src/backend/utils/mmgr/README
 */
#[unsafe(no_mangle)]
pub static mut TopMemoryContext: MemoryContext = null_mut();
#[unsafe(no_mangle)]
pub static mut ErrorContext: MemoryContext = null_mut();
#[unsafe(no_mangle)]
pub static mut PostmasterContext: MemoryContext = null_mut();
#[unsafe(no_mangle)]
pub static mut CacheMemoryContext: MemoryContext = null_mut();
#[unsafe(no_mangle)]
pub static mut MessageContext: MemoryContext = null_mut();
#[unsafe(no_mangle)]
pub static mut TopTransactionContext: MemoryContext = null_mut();
#[unsafe(no_mangle)]
pub static mut CurTransactionContext: MemoryContext = null_mut();

/* This is a transient link to the active portal's memory context: */
#[unsafe(no_mangle)]
pub static mut PortalContext: MemoryContext = null_mut();

/* The variables have the type utils/palloc.h and utils/memutils.h declare */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut MemoryContext; 2] = [
            &raw mut pg_sys::CurrentMemoryContext,
            &raw mut CurrentMemoryContext,
        ];
        let _: [*mut MemoryContext; 2] =
            [&raw mut pg_sys::TopMemoryContext, &raw mut TopMemoryContext];
        let _: [*mut MemoryContext; 2] = [&raw mut pg_sys::ErrorContext, &raw mut ErrorContext];
        let _: [*mut MemoryContext; 2] = [
            &raw mut pg_sys::PostmasterContext,
            &raw mut PostmasterContext,
        ];
        let _: [*mut MemoryContext; 2] = [
            &raw mut pg_sys::CacheMemoryContext,
            &raw mut CacheMemoryContext,
        ];
        let _: [*mut MemoryContext; 2] = [&raw mut pg_sys::MessageContext, &raw mut MessageContext];
        let _: [*mut MemoryContext; 2] = [
            &raw mut pg_sys::TopTransactionContext,
            &raw mut TopTransactionContext,
        ];
        let _: [*mut MemoryContext; 2] = [
            &raw mut pg_sys::CurTransactionContext,
            &raw mut CurTransactionContext,
        ];
        let _: [*mut MemoryContext; 2] = [&raw mut pg_sys::PortalContext, &raw mut PortalContext];
    }
};

/* Is memory context logging currently in progress? */
static mut LogMemoryContextInProgress: bool = false;

/* (the C's prototypes of the static functions: not needed in Rust) */

/*
 * You should not do memory allocations within a critical section, because
 * an out-of-memory error will be escalated to a PANIC. To enforce that
 * rule, the allocation functions Assert that.
 *
 * #define AssertNotInCriticalSection(context) \
 *	Assert(CritSectionCount == 0 || (context)->allowInCritSection)
 */
#[inline(always)]
unsafe fn AssertNotInCriticalSection(context: MemoryContext) {
    Assert!(CritSectionCount == 0 || (*context).allowInCritSection);
}

/*
 * Call the given function in the MemoryContextMethods for the memory context
 * type that 'pointer' belongs to.
 *
 * #define MCXT_METHOD(pointer, method) \
 *	mcxt_methods[GetMemoryChunkMethodID(pointer)].method
 *
 * A macro, as in the C, because it names a struct member.  The id is
 * 0 to 15 (it is masked with MEMORY_CONTEXT_METHODID_MASK), so the
 * element exists; the C does not test the pointer for NULL, nor does this.
 */
macro_rules! MCXT_METHOD {
    ($pointer:expr, $method:ident) => {
        (*mcxt_methods
            .as_ptr()
            .add(GetMemoryChunkMethodID($pointer) as usize))
        .$method
        .unwrap_unchecked()
    };
}

/*
 * GetMemoryChunkMethodID
 *		Return the MemoryContextMethodID from the uint64 chunk header which
 *		directly precedes 'pointer'.
 */
#[inline(always)]
unsafe fn GetMemoryChunkMethodID(pointer: *const c_void) -> MemoryContextMethodID {
    let header: uint64;

    /*
     * Try to detect bogus pointers handed to us, poorly though we can.
     * Presumably, a pointer that isn't MAXALIGNED isn't pointing at an
     * allocated chunk.
     */
    Assert!(pointer as usize == MAXALIGN(pointer as usize));

    /* Allow access to the uint64 header */
    VALGRIND_MAKE_MEM_DEFINED(
        (pointer as *const c_char).wrapping_sub(size_of::<uint64>()),
        size_of::<uint64>(),
    );

    /*
     * An unaligned read: a pointer that is not MAXALIGNED gets past the
     * Assert above in a build without assertions, and the C's load then
     * works on every supported CPU; a plain Rust dereference of a
     * misaligned pointer would be undefined behaviour.
     */
    header = ((pointer as *const c_char).wrapping_sub(size_of::<uint64>()) as *const uint64)
        .read_unaligned();

    /* Disallow access to the uint64 header */
    VALGRIND_MAKE_MEM_NOACCESS(
        (pointer as *const c_char).wrapping_sub(size_of::<uint64>()),
        size_of::<uint64>(),
    );

    (header & MEMORY_CONTEXT_METHODID_MASK) as MemoryContextMethodID
}

/*
 * GetMemoryChunkHeader
 *		Return the uint64 chunk header which directly precedes 'pointer'.
 *
 * This is only used after GetMemoryChunkMethodID, so no need for error checks.
 */
#[inline(always)]
unsafe fn GetMemoryChunkHeader(pointer: *const c_void) -> uint64 {
    let header: uint64;

    /* Allow access to the uint64 header */
    VALGRIND_MAKE_MEM_DEFINED(
        (pointer as *const c_char).wrapping_sub(size_of::<uint64>()),
        size_of::<uint64>(),
    );

    /* unaligned, as in GetMemoryChunkMethodID() */
    header = ((pointer as *const c_char).wrapping_sub(size_of::<uint64>()) as *const uint64)
        .read_unaligned();

    /* Disallow access to the uint64 header */
    VALGRIND_MAKE_MEM_NOACCESS(
        (pointer as *const c_char).wrapping_sub(size_of::<uint64>()),
        size_of::<uint64>(),
    );

    header
}

/*
 * PERF: whether 'context' is of the type with the given method id, from its
 * methods pointer, which MemoryContextCreate() sets to that element of
 * mcxt_methods[].  This compares data addresses, not function addresses.
 */
#[inline(always)]
unsafe fn MemoryContextHasMethods(context: MemoryContext, id: MemoryContextMethodID) -> bool {
    core::ptr::eq(
        (*context).methods,
        mcxt_methods.as_ptr().wrapping_add(id as usize),
    )
}

/*
 * PERF: MemSetAligned(ret, 0, size) for the zeroing allocators (palloc0(),
 * MemoryContextAllocZero(), and the MCXT_ALLOC_ZERO case of
 * palloc_extended() and MemoryContextAllocExtended()).
 *
 * 19.0 writes MemSetAligned there: a loop of size_t stores when size is a
 * multiple of 8 and at most MEMSET_LOOP_LIMIT (1024), memset() otherwise.
 * Both compilers turn that loop back into a call of bzero(), so every
 * palloc0() pays for the length arithmetic, a call through the dylib stub and
 * bzero()'s own dispatch on the length; makeNode() goes through here.  This
 * clears the same bytes, [ret, ret + size) and nothing else, with a few
 * fixed-size stores for sizes up to ZERO_INLINE_LIMIT: two or four
 * possibly overlapping stores for 1 to 64 bytes, and 64-byte steps plus an
 * overlapping 64-byte tail above that.  Larger sizes call memset() as
 * MemSetAligned does.  Nothing past ret + size is written, so the sentinel
 * byte of MEMORY_CONTEXT_CHECKING builds and the chunk's padding are left
 * as they were.  The compiler fence in the 64-byte loop emits nothing; it
 * only keeps LLVM from recognising the loop as a memset and calling bzero()
 * again.  The pointer is MAXALIGNed, as every chunk pointer is, but the
 * stores need not be aligned: the tails overlap.
 */
const ZERO_INLINE_LIMIT: Size = 512;

#[inline(never)]
unsafe fn zero_large(ret: *mut c_void, size: Size) -> *mut c_void {
    memset(ret, 0, size);
    ret
}

#[inline(always)]
pub(crate) unsafe fn zero_alloc(ret: *mut c_void, size: Size) -> *mut c_void {
    let s: *mut u8 = ret as *mut u8;

    if size > ZERO_INLINE_LIMIT {
        /* a tail call, so that the small sizes need no stack frame */
        return zero_large(ret, size);
    } else if size > 64 {
        let mut off: Size = 0;

        while off < size - 64 {
            (s.add(off) as *mut u128).write_unaligned(0);
            (s.add(off + 16) as *mut u128).write_unaligned(0);
            (s.add(off + 32) as *mut u128).write_unaligned(0);
            (s.add(off + 48) as *mut u128).write_unaligned(0);
            off += 64;
            /* emits nothing; keeps the loop from becoming a bzero() call */
            compiler_fence(Ordering::SeqCst);
        }
        (s.add(size - 64) as *mut u128).write_unaligned(0);
        (s.add(size - 48) as *mut u128).write_unaligned(0);
        (s.add(size - 32) as *mut u128).write_unaligned(0);
        (s.add(size - 16) as *mut u128).write_unaligned(0);
    } else if size > 32 {
        (s as *mut u128).write_unaligned(0);
        (s.add(16) as *mut u128).write_unaligned(0);
        (s.add(size - 32) as *mut u128).write_unaligned(0);
        (s.add(size - 16) as *mut u128).write_unaligned(0);
    } else if size > 16 {
        (s as *mut u128).write_unaligned(0);
        (s.add(size - 16) as *mut u128).write_unaligned(0);
    } else if size >= 8 {
        (s as *mut u64).write_unaligned(0);
        (s.add(size - 8) as *mut u64).write_unaligned(0);
    } else if size >= 4 {
        (s as *mut u32).write_unaligned(0);
        (s.add(size - 4) as *mut u32).write_unaligned(0);
    } else if size != 0 {
        /* 1 to 3 bytes: the first, the middle and the last */
        *s = 0;
        *s.add(size >> 1) = 0;
        *s.add(size - 1) = 0;
    }
    ret
}

/*
 * MemoryContextTraverseNext
 *		Helper function to traverse all descendants of a memory context
 *		without recursion.
 *
 * Recursion could lead to out-of-stack errors with deep context hierarchies,
 * which would be unpleasant in error cleanup code paths.
 *
 * To process 'context' and all its descendants, use a loop like this:
 *
 *     <process 'context'>
 *     for (MemoryContext curr = context->firstchild;
 *          curr != NULL;
 *          curr = MemoryContextTraverseNext(curr, context))
 *     {
 *         <process 'curr'>
 *     }
 *
 * This visits all the contexts in pre-order, that is a node is visited
 * before its children.
 */
unsafe fn MemoryContextTraverseNext(mut curr: MemoryContext, top: MemoryContext) -> MemoryContext {
    /* After processing a node, traverse to its first child if any */
    if !(*curr).firstchild.is_null() {
        return (*curr).firstchild;
    }

    /*
     * After processing a childless node, traverse to its next sibling if
     * there is one.  If there isn't, traverse back up to the parent (which
     * has already been visited, and now so have all its descendants).  We're
     * done if that is "top", otherwise traverse to its next sibling if any,
     * otherwise repeat moving up.
     */
    while (*curr).nextchild.is_null() {
        curr = (*curr).parent;
        if curr == top {
            return null_mut();
        }
    }
    (*curr).nextchild
}

/*
 * Support routines to trap use of invalid memory context method IDs
 * (from calling pfree or the like on a bogus pointer).  As a possible
 * aid in debugging, we report the header word along with the pointer
 * address (if we got here, there must be an accessible header word).
 *
 * They are stored in mcxt_methods[], so they have the C ABI.
 */
unsafe extern "C" fn BogusFree(pointer: *mut c_void) {
    pg_func!(BogusFree);
    elog!(
        ERROR,
        "pfree called with invalid pointer %p (header 0x%016llx)",
        pointer,
        GetMemoryChunkHeader(pointer)
    );
}

#[allow(unused_variables)]
unsafe extern "C" fn BogusRealloc(pointer: *mut c_void, size: Size, flags: c_int) -> *mut c_void {
    pg_func!(BogusRealloc);
    elog!(
        ERROR,
        "repalloc called with invalid pointer %p (header 0x%016llx)",
        pointer,
        GetMemoryChunkHeader(pointer)
    );
    /* return NULL;				/* keep compiler quiet */ */
}

unsafe extern "C" fn BogusGetChunkContext(pointer: *mut c_void) -> MemoryContext {
    pg_func!(BogusGetChunkContext);
    elog!(
        ERROR,
        "GetMemoryChunkContext called with invalid pointer %p (header 0x%016llx)",
        pointer,
        GetMemoryChunkHeader(pointer)
    );
    /* return NULL;				/* keep compiler quiet */ */
}

unsafe extern "C" fn BogusGetChunkSpace(pointer: *mut c_void) -> Size {
    pg_func!(BogusGetChunkSpace);
    elog!(
        ERROR,
        "GetMemoryChunkSpace called with invalid pointer %p (header 0x%016llx)",
        pointer,
        GetMemoryChunkHeader(pointer)
    );
    /* return 0;					/* keep compiler quiet */ */
}

/*****************************************************************************
 *	  EXPORTED ROUTINES														 *
 *****************************************************************************/

/*
 * MemoryContextInit
 *		Start up the memory-context subsystem.
 *
 * This must be called before creating contexts or allocating memory in
 * contexts.  TopMemoryContext and ErrorContext are initialized here;
 * other contexts must be created afterwards.
 *
 * In normal multi-backend operation, this is called once during
 * postmaster startup, and not at all by individual backend startup
 * (since the backends inherit an already-initialized context subsystem
 * by virtue of being forked off the postmaster).  But in an EXEC_BACKEND
 * build, each process must do this for itself.
 *
 * In a standalone backend this must be called during backend startup.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MemoryContextInit() {
    Assert!(TopMemoryContext.is_null());

    /*
     * First, initialize TopMemoryContext, which is the parent of all others.
     */
    TopMemoryContext = AllocSetContextCreate(
        null_mut(),
        c"TopMemoryContext",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    /*
     * Not having any other place to point CurrentMemoryContext, make it point
     * to TopMemoryContext.  Caller should change this soon!
     */
    CurrentMemoryContext = TopMemoryContext;

    /*
     * Initialize ErrorContext as an AllocSetContext with slow growth rate ---
     * we don't really expect much to be allocated in it. More to the point,
     * require it to contain at least 8K at all times. This is the only case
     * where retained memory in a context is *essential* --- we want to be
     * sure ErrorContext still has some memory even if we've run out
     * elsewhere! Also, allow allocations in ErrorContext within a critical
     * section. Otherwise a PANIC will cause an assertion failure in the error
     * reporting code, before printing out the real cause of the failure.
     *
     * This should be the last step in this function, as elog.c assumes memory
     * management works once ErrorContext is non-null.
     */
    ErrorContext = AllocSetContextCreate(
        TopMemoryContext,
        c"ErrorContext",
        (8 * 1024) as Size,
        (8 * 1024) as Size,
        (8 * 1024) as Size,
    );
    MemoryContextAllowInCriticalSection(ErrorContext, true);
}

/*
 * MemoryContextReset
 *		Release all space allocated within a context and delete all its
 *		descendant contexts (but not the named context itself).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MemoryContextReset(context: MemoryContext) {
    Assert!(MemoryContextIsValid(context));

    /*
     * PERF: 19.0's two tests, in which a context without children (the
     * per-row contexts reset once per row, used or not) needs no stack
     * frame: it returns at once when isReset, or goes on to the work of
     * MemoryContextResetOnly() by a tail call.  Deleting children is out of
     * line.  The calls made, and their order, are 19.0's.
     */
    if (*context).firstchild.is_null() {
        if !(*context).isReset {
            MemoryContextResetOnlyWork(context);
        }
        return;
    }
    MemoryContextResetWithChildren(context);
}

/* PERF: MemoryContextReset() of a context with children, as in 19.0 */
#[inline(never)]
unsafe fn MemoryContextResetWithChildren(context: MemoryContext) {
    /* save a function call in common case where there are no children */
    if !(*context).firstchild.is_null() {
        MemoryContextDeleteChildren(context);
    }

    /* save a function call if no pallocs since startup or last reset */
    if !(*context).isReset {
        /* MemoryContextResetOnly(context), whose test was just made */
        MemoryContextResetOnlyWork(context);
    }
}

/*
 * MemoryContextResetOnly
 *		Release all space allocated within a context.
 *		Nothing is done to the context's descendant contexts.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MemoryContextResetOnly(context: MemoryContext) {
    Assert!(MemoryContextIsValid(context));

    /* Nothing to do if no pallocs since startup or last reset */
    if !(*context).isReset {
        /* PERF: out of line, so that the test above needs no stack frame */
        MemoryContextResetOnlyWork(context);
    }
}

/*
 * PERF: the work of MemoryContextResetOnly() in 19.0, for a context that is
 * not isReset; see there
 */
#[inline(never)]
unsafe fn MemoryContextResetOnlyWork(context: MemoryContext) {
    /*
     * PERF: without callbacks, isReset is set before the type-specific
     * reset rather than after it, so that the reset is a tail call and this
     * function needs no stack frame.  No reset method reads isReset (only
     * AllocSetIsEmpty() and AllocSetDelete() do), and without
     * MEMORY_CONTEXT_CHECKING none can raise an error or a warning (the
     * checks of AllocSetCheck() and its siblings are what could), so no one
     * can see the difference.  Builds with the checks run 19.0's order.
     */
    #[cfg(not(MEMORY_CONTEXT_CHECKING))]
    if (*context).reset_cbs.is_null() {
        (*context).isReset = true;
        (*(*context).methods).reset.unwrap_unchecked()(context);
        return;
    }

    MemoryContextResetOnlyCallbacks(context);
}

/* PERF: MemoryContextResetOnly() of 19.0, out of line; see there */
#[inline(never)]
unsafe fn MemoryContextResetOnlyCallbacks(context: MemoryContext) {
    MemoryContextCallResetCallbacks(context);

    /*
     * If context->ident points into the context's memory, it will become
     * a dangling pointer.  We could prevent that by setting it to NULL
     * here, but that would break valid coding patterns that keep the
     * ident elsewhere, e.g. in a parent context.  So for now we assume
     * the programmer got it right.
     */

    (*(*context).methods).reset.unwrap_unchecked()(context);
    (*context).isReset = true;
}

/*
 * MemoryContextResetChildren
 *		Release all space allocated within a context's descendants,
 *		but don't delete the contexts themselves.  The named context
 *		itself is not touched.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MemoryContextResetChildren(context: MemoryContext) {
    Assert!(MemoryContextIsValid(context));

    let mut curr: MemoryContext = (*context).firstchild;
    while !curr.is_null() {
        MemoryContextResetOnly(curr);
        curr = MemoryContextTraverseNext(curr, context);
    }
}

/*
 * MemoryContextDelete
 *		Delete a context and its descendants, and release all space
 *		allocated therein.
 *
 * The type-specific delete routine removes all storage for the context,
 * but we have to deal with descendant nodes here.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MemoryContextDelete(context: MemoryContext) {
    Assert!(MemoryContextIsValid(context));

    /*
     * PERF: a context with no children and no reset callbacks, the usual
     * case, is deleted here without a stack frame: the loop below would
     * call MemoryContextDeleteOnly() on it alone, whose callback loop does
     * nothing, so this is the rest of MemoryContextDeleteOnly(), with the
     * type-specific delete as a tail call.  Anything else runs 19.0's code.
     */
    if (*context).firstchild.is_null() && (*context).reset_cbs.is_null() {
        /* MemoryContextDeleteOnly()'s Asserts */
        Assert!(context != TopMemoryContext);
        Assert!(context != CurrentMemoryContext);
        MemoryContextSetParent(context, null_mut());
        (*context).ident = core::ptr::null();
        (*(*context).methods).delete_context.unwrap_unchecked()(context);
        return;
    }
    MemoryContextDeleteTree(context);
}

/* PERF: the body of MemoryContextDelete() in 19.0; see there */
#[inline(never)]
unsafe fn MemoryContextDeleteTree(context: MemoryContext) {
    let mut curr: MemoryContext;

    /*
     * Delete subcontexts from the bottom up.
     *
     * Note: Do not use recursion here.  A "stack depth limit exceeded" error
     * would be unpleasant if we're already in the process of cleaning up from
     * transaction abort.  We also cannot use MemoryContextTraverseNext() here
     * because we modify the tree as we go.
     */
    curr = context;
    loop {
        let parent: MemoryContext;

        /* Descend down until we find a leaf context with no children */
        while !(*curr).firstchild.is_null() {
            curr = (*curr).firstchild;
        }

        /*
         * We're now at a leaf with no children. Free it and continue from the
         * parent.  Or if this was the original node, we're all done.
         */
        parent = (*curr).parent;
        MemoryContextDeleteOnly(curr);

        if curr == context {
            break;
        }
        curr = parent;
    }
}

/*
 * Subroutine of MemoryContextDelete,
 * to delete a context that has no children.
 * We must also delink the context from its parent, if it has one.
 */
unsafe fn MemoryContextDeleteOnly(context: MemoryContext) {
    Assert!(MemoryContextIsValid(context));
    /* We had better not be deleting TopMemoryContext ... */
    Assert!(context != TopMemoryContext);
    /* And not CurrentMemoryContext, either */
    Assert!(context != CurrentMemoryContext);
    /* All the children should've been deleted already */
    Assert!((*context).firstchild.is_null());

    /*
     * It's not entirely clear whether 'tis better to do this before or after
     * delinking the context; but an error in a callback will likely result in
     * leaking the whole context (if it's not a root context) if we do it
     * after, so let's do it before.
     */
    MemoryContextCallResetCallbacks(context);

    /*
     * We delink the context from its parent before deleting it, so that if
     * there's an error we won't have deleted/busted contexts still attached
     * to the context tree.  Better a leak than a crash.
     */
    MemoryContextSetParent(context, null_mut());

    /*
     * Also reset the context's ident pointer, in case it points into the
     * context.  This would only matter if someone tries to get stats on the
     * (already unlinked) context, which is unlikely, but let's be safe.
     */
    (*context).ident = core::ptr::null();

    (*(*context).methods).delete_context.unwrap_unchecked()(context);
}

/*
 * MemoryContextDeleteChildren
 *		Delete all the descendants of the named context and release all
 *		space allocated therein.  The named context itself is not touched.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MemoryContextDeleteChildren(context: MemoryContext) {
    Assert!(MemoryContextIsValid(context));

    /*
     * MemoryContextDelete will delink the child from me, so just iterate as
     * long as there is a child.
     */
    while !(*context).firstchild.is_null() {
        MemoryContextDelete((*context).firstchild);
    }
}

/*
 * MemoryContextRegisterResetCallback
 *		Register a function to be called before next context reset/delete.
 *		Such callbacks will be called in reverse order of registration.
 *
 * The caller is responsible for allocating a MemoryContextCallback struct
 * to hold the info about this callback request, and for filling in the
 * "func" and "arg" fields in the struct to show what function to call with
 * what argument.  Typically the callback struct should be allocated within
 * the specified context, since that means it will automatically be freed
 * when no longer needed.
 *
 * Note that callers can assume this cannot fail.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MemoryContextRegisterResetCallback(
    context: MemoryContext,
    cb: *mut MemoryContextCallback,
) {
    Assert!(MemoryContextIsValid(context));

    /* Push onto head so this will be called before older registrants. */
    (*cb).next = (*context).reset_cbs;
    (*context).reset_cbs = cb;
    /* Mark the context as non-reset (it probably is already). */
    (*context).isReset = false;
}

/*
 * MemoryContextUnregisterResetCallback
 *		Undo the effects of MemoryContextRegisterResetCallback.
 *
 * This can be used if a callback's effects are no longer required
 * at some point before the context has been reset/deleted.  It is the
 * caller's responsibility to pfree the callback struct (if needed).
 *
 * An assertion failure occurs if the callback was not registered.
 * We could alternatively define that case as a no-op, but that seems too
 * likely to mask programming errors such as passing the wrong context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MemoryContextUnregisterResetCallback(
    context: MemoryContext,
    cb: *mut MemoryContextCallback,
) {
    let mut prev: *mut MemoryContextCallback;
    let mut cur: *mut MemoryContextCallback;

    Assert!(MemoryContextIsValid(context));

    prev = null_mut();
    cur = (*context).reset_cbs;
    while !cur.is_null() {
        if cur != cb {
            prev = cur;
            cur = (*cur).next;
            continue;
        }
        if !prev.is_null() {
            (*prev).next = (*cur).next;
        } else {
            (*context).reset_cbs = (*cur).next;
        }
        return;
    }
    Assert!(false);
}

/*
 * MemoryContextCallResetCallbacks
 *		Internal function to call all registered callbacks for context.
 */
unsafe fn MemoryContextCallResetCallbacks(context: MemoryContext) {
    let mut cb: *mut MemoryContextCallback;

    /*
     * We pop each callback from the list before calling.  That way, if an
     * error occurs inside the callback, we won't try to call it a second time
     * in the likely event that we reset or delete the context later.
     */
    loop {
        cb = (*context).reset_cbs;
        if cb.is_null() {
            break;
        }
        (*context).reset_cbs = (*cb).next;
        (*cb).func.unwrap_unchecked()((*cb).arg);
    }
}

/*
 * MemoryContextSetIdentifier
 *		Set the identifier string for a memory context.
 *
 * An identifier can be provided to help distinguish among different contexts
 * of the same kind in memory context stats dumps.  The identifier string
 * must live at least as long as the context it is for; typically it is
 * allocated inside that context, so that it automatically goes away on
 * context deletion.  Pass id = NULL to forget any old identifier.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MemoryContextSetIdentifier(context: MemoryContext, id: *const c_char) {
    Assert!(MemoryContextIsValid(context));
    (*context).ident = id;
}

/*
 * MemoryContextSetParent
 *		Change a context to belong to a new parent (or no parent).
 *
 * We provide this as an API function because it is sometimes useful to
 * change a context's lifespan after creation.  For example, a context
 * might be created underneath a transient context, filled with data,
 * and then reparented underneath CacheMemoryContext to make it long-lived.
 * In this way no special effort is needed to get rid of the context in case
 * a failure occurs before its contents are completely set up.
 *
 * Callers often assume that this function cannot fail, so don't put any
 * elog(ERROR) calls in it.
 *
 * A possible caller error is to reparent a context under itself, creating
 * a loop in the context graph.  We assert here that context != new_parent,
 * but checking for multi-level loops seems more trouble than it's worth.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MemoryContextSetParent(context: MemoryContext, new_parent: MemoryContext) {
    Assert!(MemoryContextIsValid(context));
    Assert!(context != new_parent);

    /* Fast path if it's got correct parent already */
    if new_parent == (*context).parent {
        return;
    }

    /* Delink from existing parent, if any */
    if !(*context).parent.is_null() {
        let parent: MemoryContext = (*context).parent;

        if !(*context).prevchild.is_null() {
            (*(*context).prevchild).nextchild = (*context).nextchild;
        } else {
            Assert!((*parent).firstchild == context);
            (*parent).firstchild = (*context).nextchild;
        }

        if !(*context).nextchild.is_null() {
            (*(*context).nextchild).prevchild = (*context).prevchild;
        }
    }

    /* And relink */
    if !new_parent.is_null() {
        Assert!(MemoryContextIsValid(new_parent));
        (*context).parent = new_parent;
        (*context).prevchild = null_mut();
        (*context).nextchild = (*new_parent).firstchild;
        if !(*new_parent).firstchild.is_null() {
            (*(*new_parent).firstchild).prevchild = context;
        }
        (*new_parent).firstchild = context;
    } else {
        (*context).parent = null_mut();
        (*context).prevchild = null_mut();
        (*context).nextchild = null_mut();
    }
}

/*
 * MemoryContextAllowInCriticalSection
 *		Allow/disallow allocations in this memory context within a critical
 *		section.
 *
 * Normally, memory allocations are not allowed within a critical section,
 * because a failure would lead to PANIC.  There are a few exceptions to
 * that, like allocations related to debugging code that is not supposed to
 * be enabled in production.  This function can be used to exempt specific
 * memory contexts from the assertion in palloc().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MemoryContextAllowInCriticalSection(context: MemoryContext, allow: bool) {
    Assert!(MemoryContextIsValid(context));

    (*context).allowInCritSection = allow;
}

/*
 * GetMemoryChunkContext
 *		Given a currently-allocated chunk, determine the MemoryContext that
 *		the chunk belongs to.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetMemoryChunkContext(pointer: *mut c_void) -> MemoryContext {
    MCXT_METHOD!(pointer, get_chunk_context)(pointer)
}

/*
 * GetMemoryChunkSpace
 *		Given a currently-allocated chunk, determine the total space
 *		it occupies (including all memory-allocation overhead).
 *
 * This is useful for measuring the total space occupied by a set of
 * allocated chunks.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetMemoryChunkSpace(pointer: *mut c_void) -> Size {
    GetMemoryChunkSpaceInline(pointer)
}

/*
 * PERF: GetMemoryChunkSpace() without the call through mcxt_methods[] for
 * the chunks of the two context types that tuplestores, tuplesorts and
 * executor nodes keep their tuples in.  19.0 reads the method id from the
 * chunk header and calls the type's get_chunk_space method.  For a chunk
 * that is not external, those return:
 *
 * - AllocSetGetChunkSpace(): GetChunkSizeFromFreeListIdx(value) +
 *   ALLOC_CHUNKHDRSZ, that is (1 << ALLOC_MINBITS) << value, plus the
 *   16-byte MemoryChunk header;
 * - GenerationGetChunkSpace(): Generation_CHUNKHDRSZ (16) + value.
 *
 * which is what this computes from the same header word.  External chunks
 * and every other context type take the method call, as in 19.0.  Callers
 * in other crates use pg_sys's GetMemoryChunkSpace_inline(), the same body
 * ending in a call of this function.
 */
#[inline(always)]
unsafe fn GetMemoryChunkSpaceInline(pointer: *mut c_void) -> Size {
    /* aset.c's ALLOC_MINBITS: the smallest chunk is 8 bytes */
    const ASET_MINBITS: u32 = 3;
    let chunk: *mut MemoryChunk = PointerGetMemoryChunk(pointer);
    let methodid: uint64 = GetMemoryChunkMethodID(pointer) as uint64;

    if methodid == MCTX_ASET_ID as uint64 || methodid == MCTX_GENERATION_ID as uint64 {
        /* the methods' access marks around the header read (Valgrind only) */
        VALGRIND_MAKE_MEM_DEFINED(chunk, size_of::<MemoryChunk>());
        if !MemoryChunkIsExternal(chunk) {
            let value: Size = MemoryChunkGetValue(chunk);

            VALGRIND_MAKE_MEM_NOACCESS(chunk, size_of::<MemoryChunk>());
            if methodid == MCTX_ASET_ID as uint64 {
                return ((1 as Size) << ASET_MINBITS)
                    .wrapping_shl(value as u32)
                    .wrapping_add(size_of::<MemoryChunk>());
            }
            return size_of::<MemoryChunk>().wrapping_add(value);
        }
        VALGRIND_MAKE_MEM_NOACCESS(chunk, size_of::<MemoryChunk>());
    }
    MCXT_METHOD!(pointer, get_chunk_space)(pointer)
}

/*
 * MemoryContextGetParent
 *		Get the parent context (if any) of the specified context
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MemoryContextGetParent(context: MemoryContext) -> MemoryContext {
    Assert!(MemoryContextIsValid(context));

    (*context).parent
}

/*
 * MemoryContextIsEmpty
 *		Is a memory context empty of any allocated space?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MemoryContextIsEmpty(context: MemoryContext) -> bool {
    Assert!(MemoryContextIsValid(context));

    /*
     * For now, we consider a memory context nonempty if it has any children;
     * perhaps this should be changed later.
     */
    if !(*context).firstchild.is_null() {
        return false;
    }
    /* Otherwise use the type-specific inquiry */
    (*(*context).methods).is_empty.unwrap_unchecked()(context)
}

/*
 * Find the memory allocated to blocks for this memory context. If recurse is
 * true, also include children.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MemoryContextMemAllocated(context: MemoryContext, recurse: bool) -> Size {
    let mut total: Size = (*context).mem_allocated;

    Assert!(MemoryContextIsValid(context));

    if recurse {
        let mut curr: MemoryContext = (*context).firstchild;
        while !curr.is_null() {
            total = total.wrapping_add((*curr).mem_allocated);
            curr = MemoryContextTraverseNext(curr, context);
        }
    }

    total
}

/*
 * Return the memory consumption statistics about the given context and its
 * children.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MemoryContextMemConsumed(
    context: MemoryContext,
    consumed: *mut MemoryContextCounters,
) {
    Assert!(MemoryContextIsValid(context));

    memset(
        consumed as *mut c_void,
        0,
        size_of::<MemoryContextCounters>(),
    );

    /* Examine the context itself */
    (*(*context).methods).stats.unwrap_unchecked()(context, None, null_mut(), consumed, false);

    /* Examine children, using iteration not recursion */
    let mut curr: MemoryContext = (*context).firstchild;
    while !curr.is_null() {
        (*(*curr).methods).stats.unwrap_unchecked()(curr, None, null_mut(), consumed, false);
        curr = MemoryContextTraverseNext(curr, context);
    }
}

/*
 * MemoryContextStats
 *		Print statistics about the named context and all its descendants.
 *
 * This is just a debugging utility, so it's not very fancy.  However, we do
 * make some effort to summarize when the output would otherwise be very long.
 * The statistics are sent to stderr.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MemoryContextStats(context: MemoryContext) {
    /* Hard-wired limits are usually good enough */
    MemoryContextStatsDetail(context, 100, 100, true);
}

/*
 * MemoryContextStatsDetail
 *
 * Entry point for use if you want to vary the number of child contexts shown.
 *
 * If print_to_stderr is true, print statistics about the memory contexts
 * with fprintf(stderr), otherwise use ereport().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MemoryContextStatsDetail(
    context: MemoryContext,
    max_level: c_int,
    max_children: c_int,
    print_to_stderr: bool,
) {
    pg_func!(MemoryContextStatsDetail);
    /* uninitialized in the C */
    let mut grand_totals: MemoryContextCounters = core::mem::zeroed();

    memset(
        &raw mut grand_totals as *mut c_void,
        0,
        size_of::<MemoryContextCounters>(),
    );

    MemoryContextStatsInternal(
        context,
        1,
        max_level,
        max_children,
        &raw mut grand_totals,
        print_to_stderr,
    );

    if print_to_stderr {
        fprintf!(
            stderr,
            "Grand total: %zu bytes in %zu blocks; %zu free (%zu chunks); %zu used\n",
            grand_totals.totalspace,
            grand_totals.nblocks,
            grand_totals.freespace,
            grand_totals.freechunks,
            grand_totals.totalspace.wrapping_sub(grand_totals.freespace)
        );
    } else {
        /*
         * Use LOG_SERVER_ONLY to prevent the memory contexts from being sent
         * to the connected client.
         *
         * We don't buffer the information about all memory contexts in a
         * backend into StringInfo and log it as one message.  That would
         * require the buffer to be enlarged, risking an OOM as there could be
         * a large number of memory contexts in a backend.  Instead, we log
         * one message per memory context.
         */
        ereport!(
            LOG_SERVER_ONLY as c_int,
            errhidestmt(true),
            errhidecontext(true),
            errmsg_internal!(
                "Grand total: %zu bytes in %zu blocks; %zu free (%zu chunks); %zu used",
                grand_totals.totalspace,
                grand_totals.nblocks,
                grand_totals.freespace,
                grand_totals.freechunks,
                grand_totals.totalspace.wrapping_sub(grand_totals.freespace)
            )
        );
    }
}

/*
 * MemoryContextStatsInternal
 *		One recursion level for MemoryContextStats
 *
 * Print stats for this context if possible, but in any case accumulate counts
 * into *totals (if not NULL).
 */
unsafe fn MemoryContextStatsInternal(
    context: MemoryContext,
    level: c_int,
    max_level: c_int,
    max_children: c_int,
    totals: *mut MemoryContextCounters,
    print_to_stderr: bool,
) {
    pg_func!(MemoryContextStatsInternal);
    let mut child: MemoryContext;
    let mut ichild: c_int;

    Assert!(MemoryContextIsValid(context));

    /* Examine the context itself */
    (*(*context).methods).stats.unwrap_unchecked()(
        context,
        Some(MemoryContextStatsPrint),
        &raw const level as *mut c_void,
        totals,
        print_to_stderr,
    );

    /*
     * Examine children.
     *
     * If we are past the recursion depth limit or already running low on
     * stack, do not print them explicitly but just summarize them. Similarly,
     * if there are more than max_children of them, we do not print the rest
     * explicitly, but just summarize them.
     */
    child = (*context).firstchild;
    ichild = 0;
    if level <= max_level && !stack_is_too_deep() {
        while !child.is_null() && ichild < max_children {
            MemoryContextStatsInternal(
                child,
                level + 1,
                max_level,
                max_children,
                totals,
                print_to_stderr,
            );
            child = (*child).nextchild;
            ichild += 1;
        }
    }

    if !child.is_null() {
        /* Summarize the rest of the children, avoiding recursion. */
        /* uninitialized in the C */
        let mut local_totals: MemoryContextCounters = core::mem::zeroed();

        memset(
            &raw mut local_totals as *mut c_void,
            0,
            size_of::<MemoryContextCounters>(),
        );

        ichild = 0;
        while !child.is_null() {
            (*(*child).methods).stats.unwrap_unchecked()(
                child,
                None,
                null_mut(),
                &raw mut local_totals,
                false,
            );
            ichild += 1;
            child = MemoryContextTraverseNext(child, context);
        }

        if print_to_stderr {
            let mut i: c_int = 0;
            while i < level {
                fprintf!(stderr, "  ");
                i += 1;
            }
            fprintf!(
                stderr,
                "%d more child contexts containing %zu total in %zu blocks; %zu free (%zu chunks); %zu used\n",
                ichild,
                local_totals.totalspace,
                local_totals.nblocks,
                local_totals.freespace,
                local_totals.freechunks,
                local_totals.totalspace.wrapping_sub(local_totals.freespace)
            );
        } else {
            ereport!(
                LOG_SERVER_ONLY as c_int,
                errhidestmt(true),
                errhidecontext(true),
                errmsg_internal!(
                    "level: %d; %d more child contexts containing %zu total in %zu blocks; %zu free (%zu chunks); %zu used",
                    level,
                    ichild,
                    local_totals.totalspace,
                    local_totals.nblocks,
                    local_totals.freespace,
                    local_totals.freechunks,
                    local_totals.totalspace.wrapping_sub(local_totals.freespace)
                )
            );
        }

        if !totals.is_null() {
            (*totals).nblocks = (*totals).nblocks.wrapping_add(local_totals.nblocks);
            (*totals).freechunks = (*totals).freechunks.wrapping_add(local_totals.freechunks);
            (*totals).totalspace = (*totals).totalspace.wrapping_add(local_totals.totalspace);
            (*totals).freespace = (*totals).freespace.wrapping_add(local_totals.freespace);
        }
    }
}

/*
 * MemoryContextStatsPrint
 *		Print callback used by MemoryContextStatsInternal
 *
 * For now, the passthru pointer just points to "int level"; later we might
 * make that more complicated.
 *
 * Passed to the stats method as a MemoryStatsPrintFunc, so it has the C ABI.
 */
unsafe extern "C" fn MemoryContextStatsPrint(
    context: MemoryContext,
    passthru: *mut c_void,
    stats_string: *const c_char,
    print_to_stderr: bool,
) {
    pg_func!(MemoryContextStatsPrint);
    let level: c_int = *(passthru as *mut c_int);
    let mut name: *const c_char = (*context).name;
    let mut ident: *const c_char = (*context).ident;
    /* uninitialized in the C */
    let mut truncated_ident: [c_char; 110] = [0; 110];
    let mut i: c_int;

    /*
     * It seems preferable to label dynahash contexts with just the hash table
     * name.  Those are already unique enough, so the "dynahash" part isn't
     * very helpful, and this way is more consistent with pre-v11 practice.
     */
    if !ident.is_null() && strcmp(name, c"dynahash".as_ptr()) == 0 {
        name = ident;
        ident = core::ptr::null();
    }

    truncated_ident[0] = b'\0' as c_char;

    if !ident.is_null() {
        /*
         * Some contexts may have very long identifiers (e.g., SQL queries).
         * Arbitrarily truncate at 100 bytes, but be careful not to break
         * multibyte characters.  Also, replace ASCII control characters, such
         * as newlines, with spaces.
         */
        let mut idlen: c_int = strlen(ident) as c_int;
        let mut truncated: bool = false;

        strcpy(truncated_ident.as_mut_ptr(), c": ".as_ptr());
        i = strlen(truncated_ident.as_ptr()) as c_int;

        if idlen > 100 {
            idlen = pg_mbcliplen(ident, idlen, 100);
            truncated = true;
        }

        /* while (idlen-- > 0); idlen is not read after the loop */
        while idlen > 0 {
            idlen -= 1;
            let mut c: c_uchar = *ident as c_uchar;
            ident = ident.add(1);

            if c < b' ' {
                c = b' ';
            }
            *truncated_ident.as_mut_ptr().add(i as usize) = c as c_char;
            i += 1;
        }
        *truncated_ident.as_mut_ptr().add(i as usize) = b'\0' as c_char;

        if truncated {
            strcat(truncated_ident.as_mut_ptr(), c"...".as_ptr());
        }
    }

    if print_to_stderr {
        i = 1;
        while i < level {
            fprintf!(stderr, "  ");
            i += 1;
        }
        fprintf!(
            stderr,
            "%s: %s%s\n",
            name,
            stats_string,
            truncated_ident.as_ptr()
        );
    } else {
        ereport!(
            LOG_SERVER_ONLY as c_int,
            errhidestmt(true),
            errhidecontext(true),
            errmsg_internal!(
                "level: %d; %s: %s%s",
                level,
                name,
                stats_string,
                truncated_ident.as_ptr()
            )
        );
    }
}

/*
 * MemoryContextCheck
 *		Check all chunks in the named context and its children.
 *
 * This is just a debugging utility, so it's not fancy.
 */
#[cfg(MEMORY_CONTEXT_CHECKING)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MemoryContextCheck(context: MemoryContext) {
    Assert!(MemoryContextIsValid(context));
    (*(*context).methods).check.unwrap_unchecked()(context);

    let mut curr: MemoryContext = (*context).firstchild;
    while !curr.is_null() {
        Assert!(MemoryContextIsValid(curr));
        (*(*curr).methods).check.unwrap_unchecked()(curr);
        curr = MemoryContextTraverseNext(curr, context);
    }
}

/*
 * MemoryContextCreate
 *		Context-type-independent part of context creation.
 *
 * This is only intended to be called by context-type-specific
 * context creation routines, not by the unwashed masses.
 *
 * The memory context creation procedure goes like this:
 *	1.  Context-type-specific routine makes some initial space allocation,
 *		including enough space for the context header.  If it fails,
 *		it can ereport() with no damage done.
 *	2.	Context-type-specific routine sets up all type-specific fields of
 *		the header (those beyond MemoryContextData proper), as well as any
 *		other management fields it needs to have a fully valid context.
 *		Usually, failure in this step is impossible, but if it's possible
 *		the initial space allocation should be freed before ereport'ing.
 *	3.	Context-type-specific routine calls MemoryContextCreate() to fill in
 *		the generic header fields and link the context into the context tree.
 *	4.  We return to the context-type-specific routine, which finishes
 *		up type-specific initialization.  This routine can now do things
 *		that might fail (like allocate more memory), so long as it's
 *		sure the node is left in a state that delete will handle.
 *
 * node: the as-yet-uninitialized common part of the context header node.
 * tag: NodeTag code identifying the memory context type.
 * method_id: MemoryContextMethodID of the context-type being created.
 * parent: parent context, or NULL if this will be a top-level context.
 * name: name of context (must be statically allocated).
 *
 * Context routines generally assume that MemoryContextCreate can't fail,
 * so this can contain Assert but not elog/ereport.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MemoryContextCreate(
    node: MemoryContext,
    tag: NodeTag,
    method_id: MemoryContextMethodID,
    parent: MemoryContext,
    name: *const c_char,
) {
    /* Creating new memory contexts is not allowed in a critical section */
    Assert!(CritSectionCount == 0);

    /* Validate parent, to help prevent crazy context linkages */
    Assert!(parent.is_null() || MemoryContextIsValid(parent));
    Assert!(node != parent);

    /* Initialize all standard fields of memory context header */
    (*node).type_ = tag;
    (*node).isReset = true;
    (*node).methods = mcxt_methods.as_ptr().wrapping_add(method_id as usize);
    (*node).parent = parent;
    (*node).firstchild = null_mut();
    (*node).mem_allocated = 0;
    (*node).prevchild = null_mut();
    (*node).name = name;
    (*node).ident = core::ptr::null();
    (*node).reset_cbs = null_mut();

    /* OK to link node into context tree */
    if !parent.is_null() {
        (*node).nextchild = (*parent).firstchild;
        if !(*parent).firstchild.is_null() {
            (*(*parent).firstchild).prevchild = node;
        }
        (*parent).firstchild = node;
        /* inherit allowInCritSection flag from parent */
        (*node).allowInCritSection = (*parent).allowInCritSection;
    } else {
        (*node).nextchild = null_mut();
        (*node).allowInCritSection = false;
    }
}

/*
 * MemoryContextAllocationFailure
 *		For use by MemoryContextMethods implementations to handle when malloc
 *		returns NULL.  The behavior is specific to whether MCXT_ALLOC_NO_OOM
 *		is in 'flags'.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MemoryContextAllocationFailure(
    context: MemoryContext,
    size: Size,
    flags: c_int,
) -> *mut c_void {
    pg_func!(MemoryContextAllocationFailure);
    if (flags & MCXT_ALLOC_NO_OOM) == 0 {
        if !TopMemoryContext.is_null() {
            MemoryContextStats(TopMemoryContext);
        }
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of memory"),
            errdetail!(
                "Failed on request of size %zu in memory context \"%s\".",
                size,
                (*context).name
            )
        );
    }
    null_mut()
}

/*
 * MemoryContextSizeFailure
 *		For use by MemoryContextMethods implementations to handle invalid
 *		memory allocation request sizes.
 *
 * pg_noreturn in memutils_internal.h; the bindings, and so the signature
 * here, have it returning void.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn MemoryContextSizeFailure(
    context: MemoryContext,
    size: Size,
    flags: c_int,
) {
    pg_func!(MemoryContextSizeFailure);
    elog!(ERROR, "invalid memory alloc request size %zu", size);
}

/*
 * MemoryContextAlloc
 *		Allocate space within the specified context.
 *
 * This could be turned into a macro, but we'd have to import
 * nodes/memnodes.h into postgres.h which seems a bad idea.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MemoryContextAlloc(context: MemoryContext, size: Size) -> *mut c_void {
    let ret: *mut c_void;

    Assert!(MemoryContextIsValid(context));
    AssertNotInCriticalSection(context);

    (*context).isReset = false;

    /*
     * For efficiency reasons, we purposefully offload the handling of
     * allocation failures to the MemoryContextMethods implementation as this
     * allows these checks to be performed only when an actual malloc needs to
     * be done to request more memory from the OS.  Additionally, not having
     * to execute any instructions after this call allows the compiler to use
     * the sibling call optimization.  If you're considering adding code after
     * this call, consider making it the responsibility of the 'alloc'
     * function instead.
     */
    ret = (*(*context).methods).alloc.unwrap_unchecked()(context, size, 0);

    VALGRIND_MEMPOOL_ALLOC(context, ret, size);

    ret
}

/*
 * MemoryContextAllocZero
 *		Like MemoryContextAlloc, but clears allocated memory
 *
 *	We could just call MemoryContextAlloc then clear the memory, but this
 *	is a very common combination, so we provide the combined operation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MemoryContextAllocZero(context: MemoryContext, size: Size) -> *mut c_void {
    Assert!(MemoryContextIsValid(context));
    AssertNotInCriticalSection(context);

    (*context).isReset = false;

    /* PERF: as in palloc0() */
    #[cfg(not(USE_VALGRIND))]
    if MemoryContextHasMethods(context, MCTX_ASET_ID) {
        return crate::aset::AllocSetAllocZero(context, size);
    }
    #[cfg(not(USE_VALGRIND))]
    if MemoryContextHasMethods(context, MCTX_GENERATION_ID) {
        return crate::generation::GenerationAllocZero(context, size);
    }

    /* PERF: the rest is palloc0()'s, as it is in 19.0 */
    palloc0_any(context, size)
}

/*
 * MemoryContextAllocExtended
 *		Allocate space within the specified context using the given flags.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MemoryContextAllocExtended(
    context: MemoryContext,
    size: Size,
    flags: c_int,
) -> *mut c_void {
    pg_func!(MemoryContextAllocExtended);
    let ret: *mut c_void;

    Assert!(MemoryContextIsValid(context));
    AssertNotInCriticalSection(context);

    if !(if (flags & MCXT_ALLOC_HUGE) != 0 {
        AllocHugeSizeIsValid(size)
    } else {
        AllocSizeIsValid(size)
    }) {
        elog!(ERROR, "invalid memory alloc request size %zu", size);
    }

    (*context).isReset = false;

    ret = (*(*context).methods).alloc.unwrap_unchecked()(context, size, flags);
    if unlikely(ret.is_null()) {
        return null_mut();
    }

    VALGRIND_MEMPOOL_ALLOC(context, ret, size);

    if (flags & MCXT_ALLOC_ZERO) != 0 {
        /* PERF: MemSetAligned(ret, 0, size), see zero_alloc() */
        zero_alloc(ret, size);
    }

    ret
}

/*
 * HandleLogMemoryContextInterrupt
 *		Handle receipt of an interrupt indicating logging of memory
 *		contexts.
 *
 * All the actual work is deferred to ProcessLogMemoryContextInterrupt(),
 * because we cannot safely emit a log message inside the signal handler.
 *
 * The two flags are volatile sig_atomic_t in miscadmin.h.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn HandleLogMemoryContextInterrupt() {
    core::ptr::write_volatile(&raw mut InterruptPending, true as sig_atomic_t);
    core::ptr::write_volatile(&raw mut LogMemoryContextPending, true as sig_atomic_t);
    /* latch will be set by procsignal_sigusr1_handler */
}

/*
 * ProcessLogMemoryContextInterrupt
 * 		Perform logging of memory contexts of this backend process.
 *
 * Any backend that participates in ProcSignal signaling must arrange
 * to call this function if we see LogMemoryContextPending set.
 * It is called from CHECK_FOR_INTERRUPTS(), which is enough because
 * the target process for logging of memory contexts is a backend.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcessLogMemoryContextInterrupt() {
    pg_func!(ProcessLogMemoryContextInterrupt);
    core::ptr::write_volatile(&raw mut LogMemoryContextPending, false as sig_atomic_t);

    /*
     * Exit immediately if memory context logging is already in progress. This
     * prevents recursive calls, which could occur if logging is requested
     * repeatedly and rapidly, potentially leading to infinite recursion and a
     * crash.
     */
    if LogMemoryContextInProgress {
        return;
    }
    LogMemoryContextInProgress = true;

    let mut pg_try = PG_TRY(|| {
        /*
         * Use LOG_SERVER_ONLY to prevent this message from being sent to the
         * connected client.
         */
        ereport!(
            LOG_SERVER_ONLY as c_int,
            errhidestmt(true),
            errhidecontext(true),
            errmsg!("logging memory contexts of PID %d", MyProcPid)
        );

        /*
         * When a backend process is consuming huge memory, logging all its
         * memory contexts might overrun available disk space. To prevent
         * this, we limit the depth of the hierarchy, as well as the number of
         * child contexts to log per parent to 100.
         *
         * As with MemoryContextStats(), we suppose that practical cases where
         * the dump gets long will typically be huge numbers of siblings under
         * the same parent context; while the additional debugging value from
         * seeing details about individual siblings beyond 100 will not be
         * large.
         */
        MemoryContextStatsDetail(TopMemoryContext, 100, 100, false);
    });
    PG_FINALLY(&mut pg_try);
    {
        LogMemoryContextInProgress = false;
    }
    PG_END_TRY(pg_try);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn palloc(size: Size) -> *mut c_void {
    /* duplicates MemoryContextAlloc to avoid increased overhead */
    let ret: *mut c_void;
    let context: MemoryContext = CurrentMemoryContext;

    Assert!(MemoryContextIsValid(context));
    AssertNotInCriticalSection(context);

    (*context).isReset = false;

    /*
     * For efficiency reasons, we purposefully offload the handling of
     * allocation failures to the MemoryContextMethods implementation as this
     * allows these checks to be performed only when an actual malloc needs to
     * be done to request more memory from the OS.  Additionally, not having
     * to execute any instructions after this call allows the compiler to use
     * the sibling call optimization.  If you're considering adding code after
     * this call, consider making it the responsibility of the 'alloc'
     * function instead.
     */
    ret = (*(*context).methods).alloc.unwrap_unchecked()(context, size, 0);
    /* We expect OOM to be handled by the alloc function */
    Assert!(!ret.is_null());
    VALGRIND_MEMPOOL_ALLOC(context, ret, size);

    ret
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn palloc0(size: Size) -> *mut c_void {
    /* duplicates MemoryContextAllocZero to avoid increased overhead */
    let context: MemoryContext = CurrentMemoryContext;

    Assert!(MemoryContextIsValid(context));
    AssertNotInCriticalSection(context);

    (*context).isReset = false;

    /*
     * PERF: in an AllocSet context, the usual kind, the allocation and the
     * zeroing below are one function without a stack frame
     * (AllocSetAllocZero()): what the alloc method would do, then the same
     * bytes cleared.  The test compares the context's methods pointer, which
     * MemoryContextCreate() sets to an element of mcxt_methods[], with that
     * element's address (data, not a function address).  Other kinds of
     * context take 19.0's path, in palloc0_any().  Under Valgrind the pool
     * request must come between the two, so the general path is kept.
     */
    #[cfg(not(USE_VALGRIND))]
    if MemoryContextHasMethods(context, MCTX_ASET_ID) {
        return crate::aset::AllocSetAllocZero(context, size);
    }
    /* PERF: the same for a Generation context */
    #[cfg(not(USE_VALGRIND))]
    if MemoryContextHasMethods(context, MCTX_GENERATION_ID) {
        return crate::generation::GenerationAllocZero(context, size);
    }

    palloc0_any(context, size)
}

/*
 * PERF: the rest of palloc0() in 19.0, out of line so that palloc0() itself
 * needs no stack frame.
 */
#[inline(never)]
unsafe fn palloc0_any(context: MemoryContext, size: Size) -> *mut c_void {
    let ret: *mut c_void;

    ret = (*(*context).methods).alloc.unwrap_unchecked()(context, size, 0);
    /* We expect OOM to be handled by the alloc function */
    Assert!(!ret.is_null());
    VALGRIND_MEMPOOL_ALLOC(context, ret, size);

    /* PERF: MemSetAligned(ret, 0, size), see zero_alloc() */
    zero_alloc(ret, size)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn palloc_extended(size: Size, flags: c_int) -> *mut c_void {
    /* duplicates MemoryContextAllocExtended to avoid increased overhead */
    let ret: *mut c_void;
    let context: MemoryContext = CurrentMemoryContext;

    Assert!(MemoryContextIsValid(context));
    AssertNotInCriticalSection(context);

    (*context).isReset = false;

    ret = (*(*context).methods).alloc.unwrap_unchecked()(context, size, flags);
    if unlikely(ret.is_null()) {
        /* NULL can be returned only when using MCXT_ALLOC_NO_OOM */
        Assert!((flags & MCXT_ALLOC_NO_OOM) != 0);
        return null_mut();
    }

    VALGRIND_MEMPOOL_ALLOC(context, ret, size);

    if (flags & MCXT_ALLOC_ZERO) != 0 {
        /* PERF: MemSetAligned(ret, 0, size), see zero_alloc() */
        zero_alloc(ret, size);
    }

    ret
}

/*
 * MemoryContextAllocAligned
 *		Allocate 'size' bytes of memory in 'context' aligned to 'alignto'
 *		bytes.
 *
 * Currently, we align addresses by requesting additional bytes from the
 * MemoryContext's standard allocator function and then aligning the returned
 * address by the required alignment.  This means that the given MemoryContext
 * must support providing us with a chunk of memory that's larger than 'size'.
 * For allocators such as Slab, that's not going to work, as slab only allows
 * chunks of the size that's specified when the context is created.
 *
 * 'alignto' must be a power of 2.
 * 'flags' may be 0 or set the same as MemoryContextAllocExtended().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MemoryContextAllocAligned(
    context: MemoryContext,
    size: Size,
    alignto: Size,
    flags: c_int,
) -> *mut c_void {
    let alignedchunk: *mut MemoryChunk;
    /* assigned again only under MEMORY_CONTEXT_CHECKING */
    #[cfg_attr(not(MEMORY_CONTEXT_CHECKING), allow(unused_mut))]
    let mut alloc_size: Size;
    let unaligned: *mut c_void;
    let aligned: *mut c_void;

    /*
     * Restrict alignto to ensure that it can fit into the "value" field of
     * the redirection MemoryChunk, and that the distance back to the start of
     * the unaligned chunk will fit into the space available for that.  This
     * isn't a limitation in practice, since it wouldn't make much sense to
     * waste that much space.
     */
    Assert!(alignto < (128 * 1024 * 1024) as Size);

    /* ensure alignto is a power of 2 */
    Assert!((alignto & alignto.wrapping_sub(1)) == 0);

    /*
     * If the alignment requirements are less than what we already guarantee
     * then just use the standard allocation function.
     */
    if unlikely(alignto <= MAXIMUM_ALIGNOF as Size) {
        return MemoryContextAllocExtended(context, size, flags);
    }

    /*
     * We implement aligned pointers by simply allocating enough memory for
     * the requested size plus the alignment and an additional "redirection"
     * MemoryChunk.  This additional MemoryChunk is required for operations
     * such as pfree when used on the pointer returned by this function.  We
     * use this redirection MemoryChunk in order to find the pointer to the
     * memory that was returned by the MemoryContextAllocExtended call below.
     * We do that by "borrowing" the block offset field and instead of using
     * that to find the offset into the owning block, we use it to find the
     * original allocated address.
     *
     * Here we must allocate enough extra memory so that we can still align
     * the pointer returned by MemoryContextAllocExtended and also have enough
     * space for the redirection MemoryChunk.  Since allocations will already
     * be at least aligned by MAXIMUM_ALIGNOF, we can subtract that amount
     * from the allocation size to save a little memory.
     */
    alloc_size = size.wrapping_add(PallocAlignedExtraBytes(alignto));

    #[cfg(MEMORY_CONTEXT_CHECKING)]
    {
        /* ensure there's space for a sentinel byte */
        alloc_size = alloc_size.wrapping_add(1);
    }

    /*
     * Perform the actual allocation, but do not pass down MCXT_ALLOC_ZERO.
     * This ensures that wasted bytes beyond the aligned chunk do not become
     * DEFINED.
     */
    unaligned = MemoryContextAllocExtended(context, alloc_size, flags & !MCXT_ALLOC_ZERO);

    if unlikely(unaligned.is_null()) {
        /* NULL can be returned only when using MCXT_ALLOC_NO_OOM */
        Assert!((flags & MCXT_ALLOC_NO_OOM) != 0);
        return null_mut();
    }

    /* compute the aligned pointer */
    aligned = TYPEALIGN(
        alignto,
        (unaligned as *mut c_char).wrapping_add(size_of::<MemoryChunk>()) as usize,
    ) as *mut c_void;

    alignedchunk = PointerGetMemoryChunk(aligned);

    /*
     * We set the redirect MemoryChunk so that the block offset calculation is
     * used to point back to the 'unaligned' allocated chunk.  This allows us
     * to use MemoryChunkGetBlock() to find the unaligned chunk when we need
     * to perform operations such as pfree() and repalloc().
     *
     * We store 'alignto' in the MemoryChunk's 'value' so that we know what
     * the alignment was set to should we ever be asked to realloc this
     * pointer.
     */
    MemoryChunkSetHdrMask(alignedchunk, unaligned, alignto, MCTX_ALIGNED_REDIRECT_ID);

    /* double check we produced a correctly aligned pointer */
    Assert!(TYPEALIGN(alignto, aligned as usize) as *mut c_void == aligned);

    #[cfg(MEMORY_CONTEXT_CHECKING)]
    {
        (*alignedchunk).requested_size = size;
        /* set mark to catch clobber of "unused" space */
        set_sentinel(aligned, size);
    }

    /*
     * MemoryContextAllocExtended marked the whole unaligned chunk as a
     * vchunk.  Undo that, instead making just the aligned chunk be a vchunk.
     * This prevents Valgrind from complaining that the vchunk is possibly
     * leaked, since only pointers to the aligned chunk will exist.
     *
     * After these calls, the aligned chunk will be marked UNDEFINED, and all
     * the rest of the unaligned chunk (the redirection chunk header, the
     * padding bytes before it, and any wasted trailing bytes) will be marked
     * NOACCESS, which is what we want.
     */
    VALGRIND_MEMPOOL_FREE(context, unaligned);
    VALGRIND_MEMPOOL_ALLOC(context, aligned, size);

    /* Now zero (and make DEFINED) just the aligned chunk, if requested */
    if (flags & MCXT_ALLOC_ZERO) != 0 {
        MemSetAligned(aligned, 0, size);
    }

    aligned
}

/*
 * palloc_aligned
 *		Allocate 'size' bytes returning a pointer that's aligned to the
 *		'alignto' boundary.
 *
 * Currently, we align addresses by requesting additional bytes from the
 * MemoryContext's standard allocator function and then aligning the returned
 * address by the required alignment.  This means that the given MemoryContext
 * must support providing us with a chunk of memory that's larger than 'size'.
 * For allocators such as Slab, that's not going to work, as slab only allows
 * chunks of the size that's specified when the context is created.
 *
 * 'alignto' must be a power of 2.
 * 'flags' may be 0 or set the same as MemoryContextAllocExtended().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn palloc_aligned(size: Size, alignto: Size, flags: c_int) -> *mut c_void {
    MemoryContextAllocAligned(CurrentMemoryContext, size, alignto, flags)
}

/*
 * pfree
 *		Release an allocated chunk.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pfree(pointer: *mut c_void) {
    #[cfg(USE_VALGRIND)]
    let context: MemoryContext = GetMemoryChunkContext(pointer);

    /*
     * PERF: a chunk of an AllocSet, the usual kind, is freed by AllocSetFree()
     * inlined here (AllocSetFreeFromPfree()) rather than through the
     * mcxt_methods[] entry, which is AllocSetFree(): the same code, without
     * the indirect call.  Under Valgrind the pool request follows the free,
     * so the general path is kept.
     */
    #[cfg(not(USE_VALGRIND))]
    if GetMemoryChunkMethodID(pointer) == MCTX_ASET_ID {
        crate::aset::AllocSetFreeFromPfree(pointer);
        return;
    }

    MCXT_METHOD!(pointer, free_p)(pointer);

    /* empty without USE_VALGRIND, where context does not exist */
    #[cfg(USE_VALGRIND)]
    VALGRIND_MEMPOOL_FREE(context, pointer);
}

/*
 * repalloc
 *		Adjust the size of a previously allocated chunk.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn repalloc(pointer: *mut c_void, size: Size) -> *mut c_void {
    #[cfg(any(USE_ASSERT_CHECKING, USE_VALGRIND))]
    let context: MemoryContext = GetMemoryChunkContext(pointer);
    let ret: *mut c_void;

    /*
     * The two assertions name context, which exists only under
     * USE_ASSERT_CHECKING or USE_VALGRIND; without USE_ASSERT_CHECKING
     * they are empty.
     */
    #[cfg(USE_ASSERT_CHECKING)]
    {
        AssertNotInCriticalSection(context);

        /* isReset must be false already */
        Assert!(!(*context).isReset);
    }

    /*
     * For efficiency reasons, we purposefully offload the handling of
     * allocation failures to the MemoryContextMethods implementation as this
     * allows these checks to be performed only when an actual malloc needs to
     * be done to request more memory from the OS.  Additionally, not having
     * to execute any instructions after this call allows the compiler to use
     * the sibling call optimization.  If you're considering adding code after
     * this call, consider making it the responsibility of the 'realloc'
     * function instead.
     */
    ret = MCXT_METHOD!(pointer, realloc)(pointer, size, 0);

    /* empty without USE_VALGRIND, where context may not exist */
    #[cfg(USE_VALGRIND)]
    VALGRIND_MEMPOOL_CHANGE(context, pointer, ret, size);

    ret
}

/*
 * repalloc_extended
 *		Adjust the size of a previously allocated chunk,
 *		with HUGE and NO_OOM options.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn repalloc_extended(
    pointer: *mut c_void,
    size: Size,
    flags: c_int,
) -> *mut c_void {
    #[cfg(any(USE_ASSERT_CHECKING, USE_VALGRIND))]
    let context: MemoryContext = GetMemoryChunkContext(pointer);
    let ret: *mut c_void;

    /* as in repalloc() */
    #[cfg(USE_ASSERT_CHECKING)]
    {
        AssertNotInCriticalSection(context);

        /* isReset must be false already */
        Assert!(!(*context).isReset);
    }

    /*
     * For efficiency reasons, we purposefully offload the handling of
     * allocation failures to the MemoryContextMethods implementation as this
     * allows these checks to be performed only when an actual malloc needs to
     * be done to request more memory from the OS.  Additionally, not having
     * to execute any instructions after this call allows the compiler to use
     * the sibling call optimization.  If you're considering adding code after
     * this call, consider making it the responsibility of the 'realloc'
     * function instead.
     */
    ret = MCXT_METHOD!(pointer, realloc)(pointer, size, flags);
    if unlikely(ret.is_null()) {
        return null_mut();
    }

    /* empty without USE_VALGRIND, where context may not exist */
    #[cfg(USE_VALGRIND)]
    VALGRIND_MEMPOOL_CHANGE(context, pointer, ret, size);

    ret
}

/*
 * repalloc0
 *		Adjust the size of a previously allocated chunk and zero out the added
 *		space.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn repalloc0(pointer: *mut c_void, oldsize: Size, size: Size) -> *mut c_void {
    pg_func!(repalloc0);
    let ret: *mut c_void;

    /* catch wrong argument order */
    if unlikely(oldsize > size) {
        elog!(
            ERROR,
            "invalid repalloc0 call: oldsize %zu, new size %zu",
            oldsize,
            size
        );
    }

    ret = repalloc(pointer, size);
    memset(
        (ret as *mut c_char).wrapping_add(oldsize) as *mut c_void,
        0,
        size - oldsize,
    );
    ret
}

/*
 * Support for safe calculation of memory request sizes
 *
 * These functions perform the requested calculation, but throw error if the
 * result overflows.
 *
 * An important property of these functions is that if an argument was a
 * negative signed int before promotion (implying overflow in calculating it)
 * we will detect that as an error.  That happens because we reject results
 * larger than SIZE_MAX / 2 later on, in the actual allocation step.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn add_size(s1: Size, s2: Size) -> Size {
    let mut result: Size = 0;

    if unlikely(pg_add_size_overflow(s1, s2, &raw mut result)) {
        add_size_error(s1, s2);
    }
    result
}

#[inline(never)]
unsafe fn add_size_error(s1: Size, s2: Size) -> ! {
    pg_func!(add_size_error);
    ereport!(
        ERROR,
        errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
        errmsg!("invalid memory allocation request size %zu + %zu", s1, s2)
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn mul_size(s1: Size, s2: Size) -> Size {
    let mut result: Size = 0;

    if unlikely(pg_mul_size_overflow(s1, s2, &raw mut result)) {
        mul_size_error(s1, s2);
    }
    result
}

#[inline(never)]
unsafe fn mul_size_error(s1: Size, s2: Size) -> ! {
    pg_func!(mul_size_error);
    ereport!(
        ERROR,
        errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
        errmsg!("invalid memory allocation request size %zu * %zu", s1, s2)
    );
}

/*
 * palloc_mul
 *		Equivalent to palloc(mul_size(s1, s2)).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn palloc_mul(s1: Size, s2: Size) -> *mut c_void {
    /* inline mul_size() for efficiency */
    let mut req: Size = 0;

    if unlikely(pg_mul_size_overflow(s1, s2, &raw mut req)) {
        mul_size_error(s1, s2);
    }
    palloc(req)
}

/*
 * palloc0_mul
 *		Equivalent to palloc0(mul_size(s1, s2)).
 *
 * This is comparable to standard calloc's behavior.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn palloc0_mul(s1: Size, s2: Size) -> *mut c_void {
    /* inline mul_size() for efficiency */
    let mut req: Size = 0;

    if unlikely(pg_mul_size_overflow(s1, s2, &raw mut req)) {
        mul_size_error(s1, s2);
    }
    palloc0(req)
}

/*
 * palloc_mul_extended
 *		Equivalent to palloc_extended(mul_size(s1, s2), flags).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn palloc_mul_extended(s1: Size, s2: Size, flags: c_int) -> *mut c_void {
    /* inline mul_size() for efficiency */
    let mut req: Size = 0;

    if unlikely(pg_mul_size_overflow(s1, s2, &raw mut req)) {
        mul_size_error(s1, s2);
    }
    palloc_extended(req, flags)
}

/*
 * repalloc_mul
 *		Equivalent to repalloc(p, mul_size(s1, s2)).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn repalloc_mul(p: *mut c_void, s1: Size, s2: Size) -> *mut c_void {
    /* inline mul_size() for efficiency */
    let mut req: Size = 0;

    if unlikely(pg_mul_size_overflow(s1, s2, &raw mut req)) {
        mul_size_error(s1, s2);
    }
    repalloc(p, req)
}

/*
 * repalloc_mul_extended
 *		Equivalent to repalloc_extended(p, mul_size(s1, s2), flags).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn repalloc_mul_extended(
    p: *mut c_void,
    s1: Size,
    s2: Size,
    flags: c_int,
) -> *mut c_void {
    /* inline mul_size() for efficiency */
    let mut req: Size = 0;

    if unlikely(pg_mul_size_overflow(s1, s2, &raw mut req)) {
        mul_size_error(s1, s2);
    }
    repalloc_extended(p, req, flags)
}

/*
 * MemoryContextAllocHuge
 *		Allocate (possibly-expansive) space within the specified context.
 *
 * See considerations in comment at MaxAllocHugeSize.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MemoryContextAllocHuge(context: MemoryContext, size: Size) -> *mut c_void {
    let ret: *mut c_void;

    Assert!(MemoryContextIsValid(context));
    AssertNotInCriticalSection(context);

    (*context).isReset = false;

    /*
     * For efficiency reasons, we purposefully offload the handling of
     * allocation failures to the MemoryContextMethods implementation as this
     * allows these checks to be performed only when an actual malloc needs to
     * be done to request more memory from the OS.  Additionally, not having
     * to execute any instructions after this call allows the compiler to use
     * the sibling call optimization.  If you're considering adding code after
     * this call, consider making it the responsibility of the 'alloc'
     * function instead.
     */
    ret = (*(*context).methods).alloc.unwrap_unchecked()(context, size, MCXT_ALLOC_HUGE);

    VALGRIND_MEMPOOL_ALLOC(context, ret, size);

    ret
}

/*
 * repalloc_huge
 *		Adjust the size of a previously allocated chunk, permitting a large
 *		value.  The previous allocation need not have been "huge".
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn repalloc_huge(pointer: *mut c_void, size: Size) -> *mut c_void {
    /* this one seems not worth its own implementation */
    repalloc_extended(pointer, size, MCXT_ALLOC_HUGE)
}

/*
 * MemoryContextStrdup
 *		Like strdup(), but allocate from the specified context
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MemoryContextStrdup(
    context: MemoryContext,
    string: *const c_char,
) -> *mut c_char {
    let nstr: *mut c_char;
    let len: Size = strlen(string).wrapping_add(1);

    nstr = MemoryContextAlloc(context, len) as *mut c_char;

    memcpy(nstr as *mut c_void, string as *const c_void, len);

    nstr
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pstrdup(in_: *const c_char) -> *mut c_char {
    MemoryContextStrdup(CurrentMemoryContext, in_)
}

/*
 * pnstrdup
 *		Like pstrdup(), but append null byte to a
 *		not-necessarily-null-terminated input string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pnstrdup(in_: *const c_char, mut len: Size) -> *mut c_char {
    let out: *mut c_char;

    len = strnlen(in_, len);

    out = palloc(len.wrapping_add(1)) as *mut c_char;
    memcpy(out as *mut c_void, in_ as *const c_void, len);
    *out.add(len) = b'\0' as c_char;

    out
}

/*
 * Make copy of string with all trailing newline characters removed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pchomp(in_: *const c_char) -> *mut c_char {
    let mut n: usize; /* size_t */

    n = strlen(in_);
    while n > 0 && *in_.add(n - 1) == b'\n' as c_char {
        n -= 1;
    }
    pnstrdup(in_, n)
}
