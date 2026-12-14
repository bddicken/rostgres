/*-------------------------------------------------------------------------
 *
 * resowner.rs
 *	  POSTGRES resource owner management code.
 *
 * Query-lifespan resources are tracked by associating them with
 * ResourceOwner objects.  This provides a simple mechanism for ensuring
 * that such resources are freed at the right time.
 * See utils/resowner/README for more info on how to use it.
 *
 * The implementation consists of a small fixed-size array and a hash table.
 * New entries are inserted to the fixed-size array, and when the array
 * fills up, all the entries are moved to the hash table.  This way, the
 * array always contains a few most recently remembered references.  To find
 * a particular reference, you need to search both the array and the hash
 * table.
 *
 * The most frequent usage is that a resource is remembered, and forgotten
 * shortly thereafter.  For example, pin a buffer, read one tuple from it,
 * release the pin.  Linearly scanning the small array handles that case
 * efficiently.  However, some resources are held for a longer time, and
 * sometimes a lot of resources need to be held simultaneously.  The hash
 * table handles those cases.
 *
 * When it's time to release the resources, we sort them according to the
 * release-priority of each resource, and release them in that order.
 *
 * Local lock references are special, they are not stored in the array or
 * the hash table.  Instead, each resource owner has a separate small cache
 * of locks it owns.  The lock manager has the same information in its local
 * lock hash table, and we fall back on that if the cache overflows, but
 * traversing the hash table is slower when there are a lot of locks
 * belonging to other resource owners.  This is to speed up bulk releasing
 * or reassigning locks from a resource owner to its parent.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/resowner/resowner.rs
 *
 * Ported from resowner.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * 'nhash' is a uint32 whose ++ and -- wrap in the C.  They are written
 * wrapping_add and wrapping_sub: after ReleaseAuxProcessResources() the hash
 * of AuxProcessResourceOwner keeps the stale entries that the release walked
 * past, with nhash 0, and ResourceOwnerReleaseAllOfKind() or a later rehash
 * in ResourceOwnerEnlarge() counts those again.
 *
 * The C's #ifdef RESOWNER_STATS is a developer-only symbol that no supported
 * build defines; its code is under #[cfg(RESOWNER_STATS)] (RULES.md,
 * section 8).
 */

use core::ffi::*;
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(ResourceOwnerCreate(_, _));
pg_check_decl!(ResourceOwnerEnlarge(_));
pg_check_decl!(ResourceOwnerRemember(_, _, _));
pg_check_decl!(ResourceOwnerForget(_, _, _));
pg_check_decl!(ResourceOwnerRelease(_, _, _, _));
pg_check_decl!(ResourceOwnerReleaseAllOfKind(_, _));
pg_check_decl!(ResourceOwnerDelete(_));
pg_check_decl!(ResourceOwnerGetParent(_));
pg_check_decl!(ResourceOwnerNewParent(_, _));
pg_check_decl!(RegisterResourceReleaseCallback(_, _));
pg_check_decl!(UnregisterResourceReleaseCallback(_, _));
pg_check_decl!(CreateAuxProcessResourceOwner());
pg_check_decl!(ReleaseAuxProcessResources(_));
pg_check_decl!(ResourceOwnerRememberLock(_, _));
pg_check_decl!(ResourceOwnerForgetLock(_, _));
pg_check_decl!(ResourceOwnerRememberAioHandle(_, _));
pg_check_decl!(ResourceOwnerForgetAioHandle(_, _));

/*
 * ResourceElem represents a reference associated with a resource owner.
 *
 * All objects managed by this code are required to fit into a Datum,
 * which is fine since they are generally pointers or integers.
 */
#[repr(C)]
#[derive(Clone, Copy)]
struct ResourceElem {
    item: Datum,
    kind: *const ResourceOwnerDesc, /* NULL indicates a free hash table slot */
}

/*
 * Size of the fixed-size array to hold most-recently remembered resources.
 */
const RESOWNER_ARRAY_SIZE: c_int = 32;

/*
 * Initially allocated size of a ResourceOwner's hash table.  Must be power of
 * two because we use (capacity - 1) as mask for hashing.
 */
const RESOWNER_HASH_INIT_SIZE: c_int = 64;

/*
 * How many items may be stored in a hash table of given capacity.  When this
 * number is reached, we must resize.
 *
 * The hash table must always have enough free space that we can copy the
 * entries from the array to it, in ResourceOwnerSort.  We also insist that
 * the initial size is large enough that we don't hit the max size immediately
 * when it's created.  Aside from those limitations, 0.75 is a reasonable fill
 * factor.
 *
 * The C macro is applied to a uint32 capacity, where it computes in uint32,
 * and in the StaticAssertDecl below to the int constant, where it computes in
 * int; there both operands are small and positive, so the result is the same.
 */
const fn RESOWNER_HASH_MAX_ITEMS(capacity: uint32) -> uint32 {
    let a: uint32 = capacity.wrapping_sub(RESOWNER_ARRAY_SIZE as uint32);
    let b: uint32 = (capacity / 4).wrapping_mul(3);
    /* Min() */
    if a < b { a } else { b }
}

const _: () = assert!(
    RESOWNER_HASH_MAX_ITEMS(RESOWNER_HASH_INIT_SIZE as uint32) >= RESOWNER_ARRAY_SIZE as uint32,
    "initial hash size too small compared to array size"
);

/*
 * MAX_RESOWNER_LOCKS is the size of the per-resource owner locks cache. It's
 * chosen based on some testing with pg_dump with a large schema. When the
 * tests were done (on 9.2), resource owners in a pg_dump run contained up
 * to 9 locks, regardless of the schema size, except for the top resource
 * owner which contained much more (overflowing the cache). 15 seems like a
 * nice round number that's somewhat higher than what pg_dump needs. Note that
 * making this number larger is not free - the bigger the cache, the slower
 * it is to release locks (in retail), when a resource owner holds many locks.
 */
const MAX_RESOWNER_LOCKS: c_int = 15;

/*
 * utils/resowner.h declares struct ResourceOwnerData as an incomplete type,
 * which the bindings carry as an opaque struct, pg_sys::ResourceOwnerData.
 * The definition here is a type of its own, which shadows the opaque one in
 * this file, as does the ResourceOwner pointer type below.  The exported
 * functions and variables have the types of pg_sys, as the header declares
 * them, and convert the pointers on the way in or out.
 */
type ResourceOwner = *mut ResourceOwnerData;

/*
 * ResourceOwner objects look like this
 */
#[repr(C)]
struct ResourceOwnerData {
    parent: ResourceOwner,     /* NULL if no parent (toplevel owner) */
    firstchild: ResourceOwner, /* head of linked list of children */
    nextchild: ResourceOwner,  /* next child of same parent */
    name: *const c_char,       /* name (just for debugging) */

    /*
     * When ResourceOwnerRelease is called, we sort the 'hash' and 'arr' by
     * the release priority.  After that, no new resources can be remembered
     * or forgotten in retail.  We have separate flags because
     * ResourceOwnerReleaseAllOfKind() temporarily sets 'releasing' without
     * sorting the arrays.
     */
    releasing: bool,
    sorted: bool, /* are 'hash' and 'arr' sorted by priority? */

    /*
     * Number of items in the locks cache, array, and hash table respectively.
     * (These are packed together to avoid padding in the struct.)
     */
    nlocks: uint8, /* number of owned locks */
    narr: uint8,   /* how many items are stored in the array */
    nhash: uint32, /* how many items are stored in the hash */

    /*
     * The fixed-size array for recent resources.
     *
     * If 'sorted' is set, the contents are sorted by release priority.
     */
    arr: [ResourceElem; RESOWNER_ARRAY_SIZE as usize],

    /*
     * The hash table.  Uses open-addressing.  'nhash' is the number of items
     * present; if it would exceed 'grow_at', we enlarge it and re-hash.
     * 'grow_at' should be rather less than 'capacity' so that we don't waste
     * too much time searching for empty slots.
     *
     * If 'sorted' is set, the contents are no longer hashed, but sorted by
     * release priority.  The first 'nhash' elements are occupied, the rest
     * are empty.
     */
    hash: *mut ResourceElem,
    capacity: uint32, /* allocated length of hash[] */
    grow_at: uint32,  /* grow hash when reach this */

    /* The local locks cache. */
    locks: [*mut LOCALLOCK; MAX_RESOWNER_LOCKS as usize], /* list of owned locks */

    /*
     * AIO handles need be registered in critical sections and therefore
     * cannot use the normal ResourceElem mechanism.
     */
    aio_handles: dlist_head,
}

/* The layout of the C's struct on a 64-bit build */
const _: () = {
    assert!(size_of::<ResourceElem>() == 16);
    assert!(core::mem::offset_of!(ResourceOwnerData, name) == 24);
    assert!(core::mem::offset_of!(ResourceOwnerData, releasing) == 32);
    assert!(core::mem::offset_of!(ResourceOwnerData, sorted) == 33);
    assert!(core::mem::offset_of!(ResourceOwnerData, nlocks) == 34);
    assert!(core::mem::offset_of!(ResourceOwnerData, narr) == 35);
    assert!(core::mem::offset_of!(ResourceOwnerData, nhash) == 36);
    assert!(core::mem::offset_of!(ResourceOwnerData, arr) == 40);
    assert!(core::mem::offset_of!(ResourceOwnerData, hash) == 552);
    assert!(core::mem::offset_of!(ResourceOwnerData, capacity) == 560);
    assert!(core::mem::offset_of!(ResourceOwnerData, grow_at) == 564);
    assert!(core::mem::offset_of!(ResourceOwnerData, locks) == 568);
    assert!(core::mem::offset_of!(ResourceOwnerData, aio_handles) == 688);
    assert!(size_of::<ResourceOwnerData>() == 704);
};

/*****************************************************************************
 *	  GLOBAL MEMORY															 *
 *****************************************************************************/

#[unsafe(no_mangle)]
pub static mut CurrentResourceOwner: pg_sys::ResourceOwner = null_mut();
#[unsafe(no_mangle)]
pub static mut CurTransactionResourceOwner: pg_sys::ResourceOwner = null_mut();
#[unsafe(no_mangle)]
pub static mut TopTransactionResourceOwner: pg_sys::ResourceOwner = null_mut();
#[unsafe(no_mangle)]
pub static mut AuxProcessResourceOwner: pg_sys::ResourceOwner = null_mut();

/* The variables have the type utils/resowner.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut pg_sys::ResourceOwner; 2] = [
            &raw mut pg_sys::CurrentResourceOwner,
            &raw mut CurrentResourceOwner,
        ];
        let _: [*mut pg_sys::ResourceOwner; 2] = [
            &raw mut pg_sys::CurTransactionResourceOwner,
            &raw mut CurTransactionResourceOwner,
        ];
        let _: [*mut pg_sys::ResourceOwner; 2] = [
            &raw mut pg_sys::TopTransactionResourceOwner,
            &raw mut TopTransactionResourceOwner,
        ];
        let _: [*mut pg_sys::ResourceOwner; 2] = [
            &raw mut pg_sys::AuxProcessResourceOwner,
            &raw mut AuxProcessResourceOwner,
        ];
    }
};

/* #define RESOWNER_STATS */

#[cfg(RESOWNER_STATS)]
static mut narray_lookups: c_int = 0;
#[cfg(RESOWNER_STATS)]
static mut nhash_lookups: c_int = 0;

/*
 * List of add-on callbacks for resource releasing
 */
#[repr(C)]
struct ResourceReleaseCallbackItem {
    next: *mut ResourceReleaseCallbackItem,
    callback: ResourceReleaseCallback,
    arg: *mut c_void,
}

static mut ResourceRelease_callbacks: *mut ResourceReleaseCallbackItem = null_mut();

/*****************************************************************************
 *	  INTERNAL ROUTINES														 *
 *****************************************************************************/

/*
 * Hash function for value+kind combination.
 */
#[inline(always)]
fn hash_resource_elem(value: Datum, kind: *const ResourceOwnerDesc) -> uint32 {
    /*
     * Most resource kinds store a pointer in 'value', and pointers are unique
     * all on their own.  But some resources store plain integers (Files and
     * Buffers as of this writing), so we want to incorporate the 'kind' in
     * the hash too, otherwise those resources will collide a lot.  But
     * because there are only a few resource kinds like that - and only a few
     * resource kinds to begin with - we don't need to work too hard to mix
     * 'kind' into the hash.  Just add it with hash_combine(), it perturbs the
     * result enough for our purposes.
     */
    /* (uintptr_t) is usize */
    hash_combine64(murmurhash64(value as uint64), kind as usize as uint64) as uint32
}

/*
 * Adds 'value' of given 'kind' to the ResourceOwner's hash table
 */
unsafe fn ResourceOwnerAddToHash(
    owner: ResourceOwner,
    value: Datum,
    kind: *const ResourceOwnerDesc,
) {
    let mask: uint32 = (*owner).capacity.wrapping_sub(1);
    let mut idx: uint32;

    Assert!(!kind.is_null());

    /* Insert into first free slot at or after hash location. */
    idx = hash_resource_elem(value, kind) & mask;
    loop {
        if (*(*owner).hash.add(idx as usize)).kind.is_null() {
            break; /* found a free slot */
        }
        idx = idx.wrapping_add(1) & mask;
    }
    (*(*owner).hash.add(idx as usize)).item = value;
    (*(*owner).hash.add(idx as usize)).kind = kind;
    (*owner).nhash = (*owner).nhash.wrapping_add(1);
}

/*
 * Comparison function to sort by release phase and priority
 */
unsafe extern "C" fn resource_priority_cmp(a: *const c_void, b: *const c_void) -> c_int {
    let ra: *const ResourceElem = a as *const ResourceElem;
    let rb: *const ResourceElem = b as *const ResourceElem;

    /* Note: reverse order */
    if (*(*ra).kind).release_phase == (*(*rb).kind).release_phase {
        pg_cmp_u32(
            (*(*rb).kind).release_priority,
            (*(*ra).kind).release_priority,
        )
    } else if (*(*ra).kind).release_phase > (*(*rb).kind).release_phase {
        -1
    } else {
        1
    }
}

/*
 * Sort resources in reverse release priority.
 *
 * If the hash table is in use, all the elements from the fixed-size array are
 * moved to the hash table, and then the hash table is sorted.  If there is no
 * hash table, then the fixed-size array is sorted directly.  In either case,
 * the result is one sorted array that contains all the resources.
 */
unsafe fn ResourceOwnerSort(owner: ResourceOwner) {
    let items: *mut ResourceElem;
    let nitems: uint32;

    if (*owner).nhash == 0 {
        items = (&raw mut (*owner).arr) as *mut ResourceElem;
        nitems = (*owner).narr as uint32;
    } else {
        /*
         * Compact the hash table, so that all the elements are in the
         * beginning of the 'hash' array, with no empty elements.
         */
        let mut dst: uint32 = 0;

        let mut idx: c_int = 0;
        while (idx as uint32) < (*owner).capacity {
            if !(*(*owner).hash.add(idx as usize)).kind.is_null() {
                if dst != idx as uint32 {
                    *(*owner).hash.add(dst as usize) = *(*owner).hash.add(idx as usize);
                }
                dst += 1;
            }
            idx += 1;
        }

        /*
         * Move all entries from the fixed-size array to 'hash'.
         *
         * RESOWNER_HASH_MAX_ITEMS is defined so that there is always enough
         * free space to move all the elements from the fixed-size array to
         * the hash.
         */
        Assert!(dst.wrapping_add((*owner).narr as uint32) <= (*owner).capacity);
        let mut idx: c_int = 0;
        while idx < (*owner).narr as c_int {
            *(*owner).hash.add(dst as usize) = (*owner).arr[idx as usize];
            dst += 1;
            idx += 1;
        }
        Assert!(dst == (*owner).nhash.wrapping_add((*owner).narr as uint32));
        (*owner).narr = 0;
        (*owner).nhash = dst;

        items = (*owner).hash;
        nitems = (*owner).nhash;
    }

    qsort(
        items,
        nitems as usize,
        size_of::<ResourceElem>(),
        resource_priority_cmp,
    );
}

/*
 * Call the ReleaseResource callback on entries with given 'phase'.
 */
unsafe fn ResourceOwnerReleaseAll(
    owner: ResourceOwner,
    phase: ResourceReleasePhase,
    printLeakWarnings: bool,
) {
    pg_func!(ResourceOwnerReleaseAll);
    let items: *mut ResourceElem;
    let mut nitems: uint32;
    let using_arr: bool;

    /*
     * ResourceOwnerSort must've been called already.  All the resources are
     * either in the array or the hash.
     */
    Assert!((*owner).releasing);
    Assert!((*owner).sorted);
    if (*owner).nhash == 0 {
        items = (&raw mut (*owner).arr) as *mut ResourceElem;
        nitems = (*owner).narr as uint32;
        using_arr = true;
    } else {
        Assert!((*owner).narr == 0);
        items = (*owner).hash;
        nitems = (*owner).nhash;
        using_arr = false;
    }

    /*
     * The resources are sorted in reverse priority order.  Release them
     * starting from the end, until we hit the end of the phase that we are
     * releasing now.  We will continue from there when called again for the
     * next phase.
     */
    while nitems > 0 {
        let idx: uint32 = nitems - 1;
        let value: Datum = (*items.add(idx as usize)).item;
        let kind: *const ResourceOwnerDesc = (*items.add(idx as usize)).kind;

        if (*kind).release_phase > phase {
            break;
        }
        Assert!((*kind).release_phase == phase);

        if printLeakWarnings {
            let res_str: *mut c_char;

            res_str = if (*kind).DebugPrint.is_some() {
                (*kind).DebugPrint.unwrap_unchecked()(value)
            } else {
                psprintf!("%s %p", (*kind).name, DatumGetPointer(value))
            };
            elog!(WARNING, "resource was not closed: %s", res_str);
            pfree(res_str as *mut c_void);
        }

        /*
         * Update stored count to forget the item before calling its
         * ReleaseResource method.  This avoids double-free crashes in case an
         * error gets thrown within ReleaseResource.
         */
        nitems -= 1;
        if using_arr {
            (*owner).narr = nitems as uint8;
        } else {
            (*owner).nhash = nitems;
        }

        (*kind).ReleaseResource.unwrap_unchecked()(value);
    }
}

/*****************************************************************************
 *	  EXPORTED ROUTINES														 *
 *****************************************************************************/

/*
 * ResourceOwnerCreate
 *		Create an empty ResourceOwner.
 *
 * All ResourceOwner objects are kept in TopMemoryContext, since they should
 * only be freed explicitly.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResourceOwnerCreate(
    parent: pg_sys::ResourceOwner,
    name: *const c_char,
) -> pg_sys::ResourceOwner {
    let parent: ResourceOwner = parent as ResourceOwner;
    let owner: ResourceOwner;

    owner =
        MemoryContextAllocZero(TopMemoryContext, size_of::<ResourceOwnerData>()) as ResourceOwner;
    (*owner).name = name;

    if !parent.is_null() {
        (*owner).parent = parent;
        (*owner).nextchild = (*parent).firstchild;
        (*parent).firstchild = owner;
    }

    dlist_init(&raw mut (*owner).aio_handles);

    owner as pg_sys::ResourceOwner
}

/*
 * Make sure there is room for at least one more resource in an array.
 *
 * This is separate from actually inserting a resource because if we run out
 * of memory, it's critical to do so *before* acquiring the resource.
 *
 * NB: Make sure there are no unrelated ResourceOwnerRemember() calls between
 * your ResourceOwnerEnlarge() call and the ResourceOwnerRemember() call that
 * you reserved the space for!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResourceOwnerEnlarge(owner: pg_sys::ResourceOwner) {
    /*
     * PERF: 19.0's two tests, in its order, without a stack frame; the error
     * and the move of the array into the hash are in
     * ResourceOwnerEnlargeSlow(), which repeats the tests.
     */
    let o: ResourceOwner = owner as ResourceOwner;

    if likely(!(*o).releasing && ((*o).narr as c_int) < RESOWNER_ARRAY_SIZE) {
        return; /* no work needed */
    }
    ResourceOwnerEnlargeSlow(owner);
}

#[cold]
#[inline(never)]
unsafe fn ResourceOwnerEnlargeSlow(owner: pg_sys::ResourceOwner) {
    pg_func!(ResourceOwnerEnlarge);
    let owner: ResourceOwner = owner as ResourceOwner;

    /*
     * Mustn't try to remember more resources after we have already started
     * releasing
     */
    if (*owner).releasing {
        elog!(ERROR, "ResourceOwnerEnlarge called after release started");
    }

    if ((*owner).narr as c_int) < RESOWNER_ARRAY_SIZE {
        return; /* no work needed */
    }

    /*
     * Is there space in the hash? If not, enlarge it.
     */
    if ((*owner).narr as uint32).wrapping_add((*owner).nhash) >= (*owner).grow_at {
        let mut i: uint32;
        let oldcap: uint32;
        let newcap: uint32;
        let oldhash: *mut ResourceElem;
        let newhash: *mut ResourceElem;

        oldhash = (*owner).hash;
        oldcap = (*owner).capacity;

        /* Double the capacity (it must stay a power of 2!) */
        newcap = if oldcap > 0 {
            oldcap.wrapping_mul(2)
        } else {
            RESOWNER_HASH_INIT_SIZE as uint32
        };
        newhash = MemoryContextAllocZero(
            TopMemoryContext,
            (newcap as usize).wrapping_mul(size_of::<ResourceElem>()),
        ) as *mut ResourceElem;

        /*
         * We assume we can't fail below this point, so OK to scribble on the
         * owner
         */
        (*owner).hash = newhash;
        (*owner).capacity = newcap;
        (*owner).grow_at = RESOWNER_HASH_MAX_ITEMS(newcap);
        (*owner).nhash = 0;

        if !oldhash.is_null() {
            /*
             * Transfer any pre-existing entries into the new hash table; they
             * don't necessarily go where they were before, so this simple
             * logic is the best way.
             */
            i = 0;
            while i < oldcap {
                if !(*oldhash.add(i as usize)).kind.is_null() {
                    ResourceOwnerAddToHash(
                        owner,
                        (*oldhash.add(i as usize)).item,
                        (*oldhash.add(i as usize)).kind,
                    );
                }
                i += 1;
            }

            /* And release old hash table. */
            pfree(oldhash as *mut c_void);
        }
    }

    /* Move items from the array to the hash */
    let mut i: c_int = 0;
    while i < (*owner).narr as c_int {
        ResourceOwnerAddToHash(
            owner,
            (*owner).arr[i as usize].item,
            (*owner).arr[i as usize].kind,
        );
        i += 1;
    }
    (*owner).narr = 0;

    Assert!((*owner).nhash <= (*owner).grow_at);
}

/*
 * Remember that an object is owned by a ResourceOwner
 *
 * Caller must have previously done ResourceOwnerEnlarge()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResourceOwnerRemember(
    owner: pg_sys::ResourceOwner,
    value: Datum,
    kind: *const ResourceOwnerDesc,
) {
    pg_func!(ResourceOwnerRemember);
    let owner: ResourceOwner = owner as ResourceOwner;
    let idx: uint32;

    /* sanity check the ResourceOwnerDesc */
    Assert!((*kind).release_phase != 0);
    Assert!((*kind).release_priority != 0);

    /*
     * Mustn't try to remember more resources after we have already started
     * releasing.  We already checked this in ResourceOwnerEnlarge.
     */
    Assert!(!(*owner).releasing);
    Assert!(!(*owner).sorted);

    if (*owner).narr as c_int >= RESOWNER_ARRAY_SIZE {
        /* forgot to call ResourceOwnerEnlarge? */
        elog!(ERROR, "ResourceOwnerRemember called but array was full");
    }

    /* Append to the array. */
    idx = (*owner).narr as uint32;
    (*owner).arr[idx as usize].item = value;
    (*owner).arr[idx as usize].kind = kind;
    (*owner).narr += 1;
}

/*
 * Forget that an object is owned by a ResourceOwner
 *
 * Note: If same resource ID is associated with the ResourceOwner more than
 * once, one instance is removed.
 *
 * Note: Forgetting a resource does not guarantee that there is room to
 * remember a new resource.  One exception is when you forget the most
 * recently remembered resource; that does make room for a new remember call.
 * Some code callers rely on that exception.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResourceOwnerForget(
    owner: pg_sys::ResourceOwner,
    value: Datum,
    kind: *const ResourceOwnerDesc,
) {
    /*
     * PERF: the commonest case, the most recently remembered resource,
     * without a stack frame.  19.0 tests releasing, then searches the array
     * from its last element down: that element is the first one it looks
     * at, and when it matches, 19.0 copies it over itself and decrements
     * narr, which is what this does.  Everything else, in 19.0's order, is
     * in ResourceOwnerForgetSlow().
     */
    let o: ResourceOwner = owner as ResourceOwner;
    let n: c_int = (*o).narr as c_int - 1;

    if likely(!(*o).releasing && n >= 0) {
        let last: *mut ResourceElem = (&raw mut (*o).arr).cast::<ResourceElem>().add(n as usize);

        Assert!(!(*o).sorted);
        if likely((*last).item == value && (*last).kind == kind) {
            (*o).narr = n as uint8;
            #[cfg(RESOWNER_STATS)]
            {
                narray_lookups = narray_lookups.wrapping_add(1);
            }
            return;
        }
    }
    ResourceOwnerForgetSlow(owner, value, kind);
}

#[inline(never)]
unsafe fn ResourceOwnerForgetSlow(
    owner: pg_sys::ResourceOwner,
    value: Datum,
    kind: *const ResourceOwnerDesc,
) {
    pg_func!(ResourceOwnerForget);
    let owner: ResourceOwner = owner as ResourceOwner;

    /*
     * Mustn't call this after we have already started releasing resources.
     * (Release callback functions are not allowed to release additional
     * resources.)
     */
    if (*owner).releasing {
        elog!(
            ERROR,
            "ResourceOwnerForget called for %s after release started",
            (*kind).name
        );
    }
    Assert!(!(*owner).sorted);

    /* Search through all items in the array first. */
    let mut i: c_int = (*owner).narr as c_int - 1;
    while i >= 0 {
        if (*owner).arr[i as usize].item == value && (*owner).arr[i as usize].kind == kind {
            (*owner).arr[i as usize] = (*owner).arr[((*owner).narr as c_int - 1) as usize];
            (*owner).narr -= 1;

            #[cfg(RESOWNER_STATS)]
            {
                narray_lookups = narray_lookups.wrapping_add(1);
            }
            return;
        }
        i -= 1;
    }

    /* Search hash */
    if (*owner).nhash > 0 {
        let mask: uint32 = (*owner).capacity.wrapping_sub(1);
        let mut idx: uint32;

        idx = hash_resource_elem(value, kind) & mask;
        let mut i: uint32 = 0;
        while i < (*owner).capacity {
            if (*(*owner).hash.add(idx as usize)).item == value
                && (*(*owner).hash.add(idx as usize)).kind == kind
            {
                (*(*owner).hash.add(idx as usize)).item = 0 as Datum;
                (*(*owner).hash.add(idx as usize)).kind = core::ptr::null();
                (*owner).nhash = (*owner).nhash.wrapping_sub(1);

                #[cfg(RESOWNER_STATS)]
                {
                    nhash_lookups = nhash_lookups.wrapping_add(1);
                }
                return;
            }
            idx = idx.wrapping_add(1) & mask;
            i += 1;
        }
    }

    /*
     * Use %p to print the reference, since most objects tracked by a resource
     * owner are pointers.  It's a bit misleading if it's not a pointer, but
     * this is a programmer error, anyway.
     */
    elog!(
        ERROR,
        "%s %p is not owned by resource owner %s",
        (*kind).name,
        DatumGetPointer(value),
        (*owner).name
    );
}

/*
 * ResourceOwnerRelease
 *		Release all resources owned by a ResourceOwner and its descendants,
 *		but don't delete the owner objects themselves.
 *
 * Note that this executes just one phase of release, and so typically
 * must be called three times.  We do it this way because (a) we want to
 * do all the recursion separately for each phase, thereby preserving
 * the needed order of operations; and (b) xact.c may have other operations
 * to do between the phases.
 *
 * phase: release phase to execute
 * isCommit: true for successful completion of a query or transaction,
 *			false for unsuccessful
 * isTopLevel: true if completing a main transaction, else false
 *
 * isCommit is passed because some modules may expect that their resources
 * were all released already if the transaction or portal finished normally.
 * If so it is reasonable to give a warning (NOT an error) should any
 * unreleased resources be present.  When isCommit is false, such warnings
 * are generally inappropriate.
 *
 * isTopLevel is passed when we are releasing TopTransactionResourceOwner
 * at completion of a main transaction.  This generally means that *all*
 * resources will be released, and so we can optimize things a bit.
 *
 * NOTE: After starting the release process, by calling this function, no new
 * resources can be remembered in the resource owner.  You also cannot call
 * ResourceOwnerForget on any previously remembered resources to release
 * resources "in retail" after that, you must let the bulk release take care
 * of them.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResourceOwnerRelease(
    owner: pg_sys::ResourceOwner,
    phase: ResourceReleasePhase,
    isCommit: bool,
    isTopLevel: bool,
) {
    pg_func!(ResourceOwnerRelease);
    let owner: ResourceOwner = owner as ResourceOwner;

    /* There's not currently any setup needed before recursing */
    ResourceOwnerReleaseInternal(owner, phase, isCommit, isTopLevel);

    #[cfg(RESOWNER_STATS)]
    {
        if isTopLevel {
            elog!(
                LOG,
                "RESOWNER STATS: lookups: array %d, hash %d",
                narray_lookups,
                nhash_lookups
            );
            narray_lookups = 0;
            nhash_lookups = 0;
        }
    }
}

unsafe fn ResourceOwnerReleaseInternal(
    owner: ResourceOwner,
    phase: ResourceReleasePhase,
    isCommit: bool,
    isTopLevel: bool,
) {
    let mut child: ResourceOwner;
    let save: ResourceOwner;
    let mut item: *mut ResourceReleaseCallbackItem;
    let mut next: *mut ResourceReleaseCallbackItem;

    /* Recurse to handle descendants */
    child = (*owner).firstchild;
    while !child.is_null() {
        ResourceOwnerReleaseInternal(child, phase, isCommit, isTopLevel);
        child = (*child).nextchild;
    }

    /*
     * To release the resources in the right order, sort them by phase and
     * priority.
     *
     * The ReleaseResource callback functions are not allowed to remember or
     * forget any other resources after this. Otherwise we lose track of where
     * we are in processing the hash/array.
     */
    if !(*owner).releasing {
        Assert!(phase == RESOURCE_RELEASE_BEFORE_LOCKS);
        Assert!(!(*owner).sorted);
        (*owner).releasing = true;
    } else {
        /*
         * Phase is normally > RESOURCE_RELEASE_BEFORE_LOCKS, if this is not
         * the first call to ResourceOwnerRelease. But if an error happens
         * between the release phases, we might get called again for the same
         * ResourceOwner from AbortTransaction.
         */
    }
    if !(*owner).sorted {
        ResourceOwnerSort(owner);
        (*owner).sorted = true;
    }

    /*
     * Make CurrentResourceOwner point to me, so that the release callback
     * functions know which resource owner is been released.
     */
    save = CurrentResourceOwner as ResourceOwner;
    CurrentResourceOwner = owner as pg_sys::ResourceOwner;

    if phase == RESOURCE_RELEASE_BEFORE_LOCKS {
        /*
         * Release all resources that need to be released before the locks.
         *
         * During a commit, there shouldn't be any remaining resources ---
         * that would indicate failure to clean up the executor correctly ---
         * so issue warnings.  In the abort case, just clean up quietly.
         */
        ResourceOwnerReleaseAll(owner, phase, isCommit);

        while !dlist_is_empty(&raw const (*owner).aio_handles) {
            let node: *mut dlist_node = dlist_head_node(&raw mut (*owner).aio_handles);

            pgaio_io_release_resowner(node, !isCommit);
        }
    } else if phase == RESOURCE_RELEASE_LOCKS {
        if isTopLevel {
            /*
             * For a top-level xact we are going to release all locks (or at
             * least all non-session locks), so just do a single lmgr call at
             * the top of the recursion.
             */
            if owner == TopTransactionResourceOwner as ResourceOwner {
                ProcReleaseLocks(isCommit);
                ReleasePredicateLocks(isCommit, false);
            }
        } else {
            /*
             * Release locks retail.  Note that if we are committing a
             * subtransaction, we do NOT release its locks yet, but transfer
             * them to the parent.
             */
            let locks: *mut *mut LOCALLOCK;
            let nlocks: c_int;

            Assert!(!(*owner).parent.is_null());

            /*
             * Pass the list of locks owned by this resource owner to the lock
             * manager, unless it has overflowed.
             */
            if (*owner).nlocks as c_int > MAX_RESOWNER_LOCKS {
                locks = null_mut();
                nlocks = 0;
            } else {
                locks = (&raw mut (*owner).locks) as *mut *mut LOCALLOCK;
                nlocks = (*owner).nlocks as c_int;
            }

            if isCommit {
                LockReassignCurrentOwner(locks, nlocks);
            } else {
                LockReleaseCurrentOwner(locks, nlocks);
            }
        }
    } else if phase == RESOURCE_RELEASE_AFTER_LOCKS {
        /*
         * Release all resources that need to be released after the locks.
         */
        ResourceOwnerReleaseAll(owner, phase, isCommit);
    }

    /* Let add-on modules get a chance too */
    item = ResourceRelease_callbacks;
    while !item.is_null() {
        /* allow callbacks to unregister themselves when called */
        next = (*item).next;
        (*item).callback.unwrap_unchecked()(phase, isCommit, isTopLevel, (*item).arg);
        item = next;
    }

    CurrentResourceOwner = save as pg_sys::ResourceOwner;
}

/*
 * ResourceOwnerReleaseAllOfKind
 *		Release all resources of a certain type held by this owner.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResourceOwnerReleaseAllOfKind(
    owner: pg_sys::ResourceOwner,
    kind: *const ResourceOwnerDesc,
) {
    pg_func!(ResourceOwnerReleaseAllOfKind);
    let owner: ResourceOwner = owner as ResourceOwner;

    /* Mustn't call this after we have already started releasing resources. */
    if (*owner).releasing {
        elog!(
            ERROR,
            "ResourceOwnerForget called for %s after release started",
            (*kind).name
        );
    }
    Assert!(!(*owner).sorted);

    /*
     * Temporarily set 'releasing', to prevent calls to ResourceOwnerRemember
     * while we're scanning the owner.  Enlarging the hash would cause us to
     * lose track of the point we're scanning.
     */
    (*owner).releasing = true;

    /* Array first */
    let mut i: c_int = 0;
    while i < (*owner).narr as c_int {
        if (*owner).arr[i as usize].kind == kind {
            let value: Datum = (*owner).arr[i as usize].item;

            (*owner).arr[i as usize] = (*owner).arr[((*owner).narr as c_int - 1) as usize];
            (*owner).narr -= 1;
            i -= 1;

            (*kind).ReleaseResource.unwrap_unchecked()(value);
        }
        i += 1;
    }

    /* Then hash */
    let mut i: c_int = 0;
    while (i as uint32) < (*owner).capacity {
        if (*(*owner).hash.add(i as usize)).kind == kind {
            let value: Datum = (*(*owner).hash.add(i as usize)).item;

            (*(*owner).hash.add(i as usize)).item = 0 as Datum;
            (*(*owner).hash.add(i as usize)).kind = core::ptr::null();
            (*owner).nhash = (*owner).nhash.wrapping_sub(1);

            (*kind).ReleaseResource.unwrap_unchecked()(value);
        }
        i += 1;
    }
    (*owner).releasing = false;
}

/*
 * ResourceOwnerDelete
 *		Delete an owner object and its descendants.
 *
 * The caller must have already released all resources in the object tree.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResourceOwnerDelete(owner: pg_sys::ResourceOwner) {
    let owner: ResourceOwner = owner as ResourceOwner;

    /* We had better not be deleting CurrentResourceOwner ... */
    Assert!(owner != CurrentResourceOwner as ResourceOwner);

    /* And it better not own any resources, either */
    Assert!((*owner).narr == 0);
    Assert!((*owner).nhash == 0);
    Assert!((*owner).nlocks == 0 || (*owner).nlocks as c_int == MAX_RESOWNER_LOCKS + 1);

    /*
     * Delete children.  The recursive call will delink the child from me, so
     * just iterate as long as there is a child.
     */
    while !(*owner).firstchild.is_null() {
        ResourceOwnerDelete((*owner).firstchild as pg_sys::ResourceOwner);
    }

    /*
     * We delink the owner from its parent before deleting it, so that if
     * there's an error we won't have deleted/busted owners still attached to
     * the owner tree.  Better a leak than a crash.
     */
    ResourceOwnerNewParent(owner as pg_sys::ResourceOwner, null_mut());

    /* And free the object. */
    if !(*owner).hash.is_null() {
        pfree((*owner).hash as *mut c_void);
    }
    pfree(owner as *mut c_void);
}

/*
 * Fetch parent of a ResourceOwner (returns NULL if top-level owner)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResourceOwnerGetParent(
    owner: pg_sys::ResourceOwner,
) -> pg_sys::ResourceOwner {
    let owner: ResourceOwner = owner as ResourceOwner;

    (*owner).parent as pg_sys::ResourceOwner
}

/*
 * Reassign a ResourceOwner to have a new parent
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResourceOwnerNewParent(
    owner: pg_sys::ResourceOwner,
    newparent: pg_sys::ResourceOwner,
) {
    let owner: ResourceOwner = owner as ResourceOwner;
    let newparent: ResourceOwner = newparent as ResourceOwner;
    let oldparent: ResourceOwner = (*owner).parent;

    if !oldparent.is_null() {
        if owner == (*oldparent).firstchild {
            (*oldparent).firstchild = (*owner).nextchild;
        } else {
            let mut child: ResourceOwner;

            child = (*oldparent).firstchild;
            while !child.is_null() {
                if owner == (*child).nextchild {
                    (*child).nextchild = (*owner).nextchild;
                    break;
                }
                child = (*child).nextchild;
            }
        }
    }

    if !newparent.is_null() {
        Assert!(owner != newparent);
        (*owner).parent = newparent;
        (*owner).nextchild = (*newparent).firstchild;
        (*newparent).firstchild = owner;
    } else {
        (*owner).parent = null_mut();
        (*owner).nextchild = null_mut();
    }
}

/*
 * Register or deregister callback functions for resource cleanup
 *
 * These functions can be used by dynamically loaded modules.  These used
 * to be the only way for an extension to register custom resource types
 * with a resource owner, but nowadays it is easier to define a new
 * ResourceOwnerDesc with custom callbacks.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RegisterResourceReleaseCallback(
    callback: ResourceReleaseCallback,
    arg: *mut c_void,
) {
    let item: *mut ResourceReleaseCallbackItem;

    item = MemoryContextAlloc(TopMemoryContext, size_of::<ResourceReleaseCallbackItem>())
        as *mut ResourceReleaseCallbackItem;
    (*item).callback = callback;
    (*item).arg = arg;
    (*item).next = ResourceRelease_callbacks;
    ResourceRelease_callbacks = item;
}

#[unsafe(no_mangle)]
#[allow(unpredictable_function_pointer_comparisons)]
pub unsafe extern "C" fn UnregisterResourceReleaseCallback(
    callback: ResourceReleaseCallback,
    arg: *mut c_void,
) {
    let mut item: *mut ResourceReleaseCallbackItem;
    let mut prev: *mut ResourceReleaseCallbackItem;

    prev = null_mut();
    item = ResourceRelease_callbacks;
    while !item.is_null() {
        if (*item).callback == callback && (*item).arg == arg {
            if !prev.is_null() {
                (*prev).next = (*item).next;
            } else {
                ResourceRelease_callbacks = (*item).next;
            }
            pfree(item as *mut c_void);
            break;
        }
        prev = item;
        item = (*item).next;
    }
}

/*
 * Establish an AuxProcessResourceOwner for the current process.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateAuxProcessResourceOwner() {
    Assert!(AuxProcessResourceOwner.is_null());
    Assert!(CurrentResourceOwner.is_null());
    AuxProcessResourceOwner = ResourceOwnerCreate(null_mut(), c"AuxiliaryProcess".as_ptr());
    CurrentResourceOwner = AuxProcessResourceOwner;

    /*
     * Register a shmem-exit callback for cleanup of aux-process resource
     * owner.  (This needs to run after, e.g., ShutdownXLOG.)
     */
    on_shmem_exit(Some(ReleaseAuxProcessResourcesCallback), 0 as Datum);
}

/*
 * Convenience routine to release all resources tracked in
 * AuxProcessResourceOwner (but that resowner is not destroyed here).
 * Warn about leaked resources if isCommit is true.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReleaseAuxProcessResources(isCommit: bool) {
    /*
     * At this writing, the only thing that could actually get released is
     * buffer pins; but we may as well do the full release protocol.
     */
    ResourceOwnerRelease(
        AuxProcessResourceOwner,
        RESOURCE_RELEASE_BEFORE_LOCKS,
        isCommit,
        true,
    );
    ResourceOwnerRelease(
        AuxProcessResourceOwner,
        RESOURCE_RELEASE_LOCKS,
        isCommit,
        true,
    );
    ResourceOwnerRelease(
        AuxProcessResourceOwner,
        RESOURCE_RELEASE_AFTER_LOCKS,
        isCommit,
        true,
    );
    /* allow it to be reused */
    (*(AuxProcessResourceOwner as ResourceOwner)).releasing = false;
    (*(AuxProcessResourceOwner as ResourceOwner)).sorted = false;
}

/*
 * Shmem-exit callback for the same.
 * Warn about leaked resources if process exit code is zero (ie normal).
 *
 * It is passed to on_shmem_exit(), so it has the C ABI.
 */
#[allow(unused_variables)]
unsafe extern "C" fn ReleaseAuxProcessResourcesCallback(code: c_int, arg: Datum) {
    let isCommit: bool = code == 0;

    ReleaseAuxProcessResources(isCommit);
}

/*
 * Remember that a Local Lock is owned by a ResourceOwner
 *
 * This is different from the generic ResourceOwnerRemember in that the list of
 * locks is only a lossy cache.  It can hold up to MAX_RESOWNER_LOCKS entries,
 * and when it overflows, we stop tracking locks.  The point of only remembering
 * only up to MAX_RESOWNER_LOCKS entries is that if a lot of locks are held,
 * ResourceOwnerForgetLock doesn't need to scan through a large array to find
 * the entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResourceOwnerRememberLock(
    owner: pg_sys::ResourceOwner,
    locallock: *mut LOCALLOCK,
) {
    let owner: ResourceOwner = owner as ResourceOwner;

    Assert!(!locallock.is_null());

    if (*owner).nlocks as c_int > MAX_RESOWNER_LOCKS {
        return; /* we have already overflowed */
    }

    if ((*owner).nlocks as c_int) < MAX_RESOWNER_LOCKS {
        (*owner).locks[(*owner).nlocks as usize] = locallock;
    } else {
        /* overflowed */
    }
    (*owner).nlocks += 1;
}

/*
 * Forget that a Local Lock is owned by a ResourceOwner
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResourceOwnerForgetLock(
    owner: pg_sys::ResourceOwner,
    locallock: *mut LOCALLOCK,
) {
    pg_func!(ResourceOwnerForgetLock);
    let owner: ResourceOwner = owner as ResourceOwner;
    let mut i: c_int;

    if (*owner).nlocks as c_int > MAX_RESOWNER_LOCKS {
        return; /* we have overflowed */
    }

    Assert!((*owner).nlocks > 0);
    i = (*owner).nlocks as c_int - 1;
    while i >= 0 {
        if locallock == (*owner).locks[i as usize] {
            (*owner).locks[i as usize] = (*owner).locks[((*owner).nlocks as c_int - 1) as usize];
            (*owner).nlocks -= 1;
            return;
        }
        i -= 1;
    }
    elog!(
        ERROR,
        "lock reference %p is not owned by resource owner %s",
        locallock,
        (*owner).name
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResourceOwnerRememberAioHandle(
    owner: pg_sys::ResourceOwner,
    ioh_node: *mut dlist_node,
) {
    let owner: ResourceOwner = owner as ResourceOwner;

    dlist_push_tail(&raw mut (*owner).aio_handles, ioh_node);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResourceOwnerForgetAioHandle(
    owner: pg_sys::ResourceOwner,
    ioh_node: *mut dlist_node,
) {
    let owner: ResourceOwner = owner as ResourceOwner;

    dlist_delete_from(&raw mut (*owner).aio_handles, ioh_node);
}
