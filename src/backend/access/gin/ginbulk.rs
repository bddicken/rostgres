/*-------------------------------------------------------------------------
 *
 * ginbulk.rs
 *	  routines for fast build of inverted index
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *			src/backend/access/gin/ginbulk.rs
 *
 * Ported from ginbulk.c.
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::INT_MAX;
use pg_sys::*;

pg_check_decl!(ginInitBA(_));
pg_check_decl!(ginInsertBAEntries(_, _, _, _, _, _));
pg_check_decl!(ginBeginBAScan(_));
pg_check_decl!(ginGetBAEntry(_, _, _, _, _));

/* #define DEF_NENTRY	2048 (an int): GinEntryAccumulator allocation quantum */
const DEF_NENTRY: c_int = 2048;
/* #define DEF_NPTR	5 (an int): ItemPointer initial allocation quantum */
const DEF_NPTR: c_int = 5;

/* Combiner function for rbtree.c */
unsafe extern "C" fn ginCombineData(
    existing: *mut RBTNode,
    newdata: *const RBTNode,
    arg: *mut c_void,
) {
    pg_func!(ginCombineData);
    let eo: *mut GinEntryAccumulator = existing as *mut GinEntryAccumulator;
    let en: *const GinEntryAccumulator = newdata as *const GinEntryAccumulator;
    let accum: *mut BuildAccumulator = arg as *mut BuildAccumulator;

    /*
     * Note this code assumes that newdata contains only one itempointer.
     */
    if (*eo).count >= (*eo).maxcount {
        if (*eo).maxcount > INT_MAX as uint32 {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!("posting list is too long"),
                errhint!("Reduce \"maintenance_work_mem\".")
            );
        }

        (*accum).allocatedMemory = (*accum)
            .allocatedMemory
            .wrapping_sub(GetMemoryChunkSpace((*eo).list as *mut c_void));
        (*eo).maxcount = (*eo).maxcount.wrapping_mul(2);
        (*eo).list = repalloc_huge(
            (*eo).list as *mut c_void,
            size_of::<ItemPointerData>().wrapping_mul((*eo).maxcount as Size),
        ) as *mut ItemPointerData;
        (*accum).allocatedMemory = (*accum)
            .allocatedMemory
            .wrapping_add(GetMemoryChunkSpace((*eo).list as *mut c_void));
    }

    /* If item pointers are not ordered, they will need to be sorted later */
    if !(*eo).shouldSort {
        let res: c_int;

        /* eo->list + eo->count - 1: count is at least 1 here */
        res = ginCompareItemPointers((*eo).list.add((*eo).count as usize).sub(1), (*en).list);
        Assert!(res != 0);

        if res > 0 {
            (*eo).shouldSort = true;
        }
    }

    *(*eo).list.add((*eo).count as usize) = *(*en).list;
    (*eo).count = (*eo).count.wrapping_add(1);
}

/* Comparator function for rbtree.c */
unsafe extern "C" fn cmpEntryAccumulator(
    a: *const RBTNode,
    b: *const RBTNode,
    arg: *mut c_void,
) -> c_int {
    let ea: *const GinEntryAccumulator = a as *const GinEntryAccumulator;
    let eb: *const GinEntryAccumulator = b as *const GinEntryAccumulator;
    let accum: *mut BuildAccumulator = arg as *mut BuildAccumulator;

    ginCompareAttEntries(
        (*accum).ginstate,
        (*ea).attnum,
        (*ea).key,
        (*ea).category,
        (*eb).attnum,
        (*eb).key,
        (*eb).category,
    )
}

/* Allocator function for rbtree.c */
unsafe extern "C" fn ginAllocEntryAccumulator(arg: *mut c_void) -> *mut RBTNode {
    let accum: *mut BuildAccumulator = arg as *mut BuildAccumulator;
    let ea: *mut GinEntryAccumulator;

    /*
     * Allocate memory by rather big chunks to decrease overhead.  We have no
     * need to reclaim RBTNodes individually, so this costs nothing.
     */
    if (*accum).entryallocator.is_null() || (*accum).eas_used >= DEF_NENTRY as uint32 {
        (*accum).entryallocator = palloc_array::<GinEntryAccumulator>(DEF_NENTRY as Size);
        (*accum).allocatedMemory = (*accum)
            .allocatedMemory
            .wrapping_add(GetMemoryChunkSpace((*accum).entryallocator as *mut c_void));
        (*accum).eas_used = 0;
    }

    /* Allocate new RBTNode from current chunk */
    ea = (*accum).entryallocator.add((*accum).eas_used as usize);
    /* eas_used < DEF_NENTRY here */
    (*accum).eas_used += 1;

    ea as *mut RBTNode
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginInitBA(accum: *mut BuildAccumulator) {
    /* accum->ginstate is intentionally not set here */
    (*accum).allocatedMemory = 0;
    (*accum).entryallocator = null_mut();
    (*accum).eas_used = 0;
    (*accum).tree = rbt_create(
        size_of::<GinEntryAccumulator>(),
        Some(cmpEntryAccumulator),
        Some(ginCombineData),
        Some(ginAllocEntryAccumulator),
        None, /* no freefunc needed */
        accum as *mut c_void,
    );
}

/*
 * This is basically the same as datumCopy(), but extended to count
 * palloc'd space in accum->allocatedMemory.
 */
unsafe fn getDatumCopy(accum: *mut BuildAccumulator, attnum: OffsetNumber, value: Datum) -> Datum {
    let att: *mut CompactAttribute;
    let res: Datum;

    att = TupleDescCompactAttr((*(*accum).ginstate).origTupdesc, attnum as c_int - 1);
    if (*att).attbyval {
        res = value;
    } else {
        res = datumCopy(value, false, (*att).attlen as c_int);
        (*accum).allocatedMemory = (*accum)
            .allocatedMemory
            .wrapping_add(GetMemoryChunkSpace(DatumGetPointer(res)));
    }
    res
}

/*
 * Find/store one entry from indexed value.
 */
unsafe fn ginInsertBAEntry(
    accum: *mut BuildAccumulator,
    heapptr: ItemPointer,
    attnum: OffsetNumber,
    key: Datum,
    category: GinNullCategory,
) {
    let mut eatmp: MaybeUninit<GinEntryAccumulator> = MaybeUninit::uninit();
    let ea: *mut GinEntryAccumulator;
    let mut isNew: bool = false;

    /*
     * For the moment, fill only the fields of eatmp that will be looked at by
     * cmpEntryAccumulator or ginCombineData.
     */
    (*eatmp.as_mut_ptr()).attnum = attnum;
    (*eatmp.as_mut_ptr()).key = key;
    (*eatmp.as_mut_ptr()).category = category;
    /* temporarily set up single-entry itempointer list */
    (*eatmp.as_mut_ptr()).list = heapptr;

    ea = rbt_insert(
        (*accum).tree,
        eatmp.as_ptr() as *const RBTNode,
        &raw mut isNew,
    ) as *mut GinEntryAccumulator;

    if isNew {
        /*
         * Finish initializing new tree entry, including making permanent
         * copies of the datum (if it's not null) and itempointer.
         */
        if category as c_int == GIN_CAT_NORM_KEY {
            (*ea).key = getDatumCopy(accum, attnum, key);
        }
        (*ea).maxcount = DEF_NPTR as uint32;
        (*ea).count = 1;
        (*ea).shouldSort = false;
        (*ea).list = palloc_array::<ItemPointerData>(DEF_NPTR as Size);
        *(*ea).list = *heapptr;
        (*accum).allocatedMemory = (*accum)
            .allocatedMemory
            .wrapping_add(GetMemoryChunkSpace((*ea).list as *mut c_void));
    } else {
        /*
         * ginCombineData did everything needed.
         */
    }
}

/*
 * Insert the entries for one heap pointer.
 *
 * Since the entries are being inserted into a balanced binary tree, you
 * might think that the order of insertion wouldn't be critical, but it turns
 * out that inserting the entries in sorted order results in a lot of
 * rebalancing operations and is slow.  To prevent this, we attempt to insert
 * the nodes in an order that will produce a nearly-balanced tree if the input
 * is in fact sorted.
 *
 * We do this as follows.  First, we imagine that we have an array whose size
 * is the smallest power of two greater than or equal to the actual array
 * size.  Second, we insert the middle entry of our virtual array into the
 * tree; then, we insert the middles of each half of our virtual array, then
 * middles of quarters, etc.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginInsertBAEntries(
    accum: *mut BuildAccumulator,
    heapptr: ItemPointer,
    attnum: OffsetNumber,
    entries: *mut Datum,
    categories: *mut GinNullCategory,
    nentries: int32,
) {
    let mut step: uint32 = nentries as uint32;

    if nentries <= 0 {
        return;
    }

    Assert!(ItemPointerIsValid(heapptr) && attnum >= FirstOffsetNumber);

    /*
     * step will contain largest power of 2 and <= nentries
     */
    step |= step >> 1;
    step |= step >> 2;
    step |= step >> 4;
    step |= step >> 8;
    step |= step >> 16;
    step >>= 1;
    /* step < 2^30 here: nentries is a positive int32 */
    step += 1;

    while step > 0 {
        let mut i: c_int;

        /* i = step - 1 (a uint32 converted to int) */
        i = step.wrapping_sub(1) as c_int;
        while i < nentries && i >= 0 {
            ginInsertBAEntry(
                accum,
                heapptr,
                attnum,
                *entries.offset(i as isize),
                *categories.offset(i as isize),
            );
            /* i += step << 1 (* 2): computed in unsigned int, stored back in int */
            i = (i as uint32).wrapping_add(step << 1) as c_int;
        }

        step >>= 1; /* /2 */
    }
}

unsafe extern "C" fn qsortCompareItemPointers(a: *const c_void, b: *const c_void) -> c_int {
    let res: c_int =
        ginCompareItemPointers(a as *const ItemPointerData, b as *const ItemPointerData);

    /* Assert that there are no equal item pointers being sorted */
    Assert!(res != 0);
    res
}

/* Prepare to read out the rbtree contents using ginGetBAEntry */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginBeginBAScan(accum: *mut BuildAccumulator) {
    rbt_begin_iterate((*accum).tree, LeftRightWalk, &raw mut (*accum).tree_walk);
}

/*
 * Get the next entry in sequence from the BuildAccumulator's rbtree.
 * This consists of a single key datum and a list (array) of one or more
 * heap TIDs in which that key is found.  The list is guaranteed sorted.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginGetBAEntry(
    accum: *mut BuildAccumulator,
    attnum: *mut OffsetNumber,
    key: *mut Datum,
    category: *mut GinNullCategory,
    n: *mut uint32,
) -> *mut ItemPointerData {
    let entry: *mut GinEntryAccumulator;
    let list: *mut ItemPointerData;

    entry = rbt_iterate(&raw mut (*accum).tree_walk) as *mut GinEntryAccumulator;

    if entry.is_null() {
        return null_mut(); /* no more entries */
    }

    *attnum = (*entry).attnum;
    *key = (*entry).key;
    *category = (*entry).category;
    list = (*entry).list;
    *n = (*entry).count;

    Assert!(!list.is_null() && (*entry).count > 0);

    if (*entry).shouldSort && (*entry).count > 1 {
        /* qsort is port.h's macro for pg_qsort */
        pg_qsort(
            list as *mut c_void,
            (*entry).count as usize,
            size_of::<ItemPointerData>(),
            Some(qsortCompareItemPointers),
        );
    }

    list
}
