//! Twin of src/include/lib/simplehash.h.
//!
//! The header is a template: a C file #defines SH_PREFIX, SH_ELEMENT_TYPE,
//! SH_KEY_TYPE and the rest, includes the header, and gets a hash table type
//! and its functions, named `<prefix>_hash`, `<prefix>_insert` and so on.
//! Here the template is a set of generic functions, one per function of the
//! header, named as the header names them before SH_MAKE_NAME pastes the
//! prefix on (`SH_CREATE`, `SH_INSERT`, ...).  The parameters of an
//! instantiation are an implementation of [`SimpleHash`] on a type named
//! after SH_PREFIX; the file that instantiates the template writes, for each
//! function it calls, a private function with the C's name that calls the
//! generic one:
//!
//! ```ignore
//! struct collation_cache;    /* SH_PREFIX */
//! impl SimpleHash for collation_cache { ... }
//! type collation_cache_hash = SH_TYPE<collation_cache>;
//!
//! unsafe fn collation_cache_insert(tb: *mut collation_cache_hash, key: Oid,
//!                                  found: *mut bool) -> *mut collation_cache_entry {
//!     SH_INSERT(tb, key, found)
//! }
//! ```
//!
//! Every function of the header is here (SH_CREATE, SH_DESTROY, SH_RESET,
//! SH_GROW, SH_INSERT, SH_INSERT_HASH, SH_LOOKUP, SH_LOOKUP_HASH,
//! SH_DELETE, SH_DELETE_ITEM, SH_START_ITERATE, SH_START_ITERATE_AT,
//! SH_ITERATE, SH_ESTIMATE_SPACE and SH_STAT, with the internal helpers
//! they call), for a table that allocates in a memory context (no
//! SH_RAW_ALLOCATOR).  The other configurations are to be added, carried
//! over the same way, by the first port that needs them.
//!
//! SH_USE_NONDEFAULT_ALLOCATOR (tidbitmap.c): SH_ALLOCATE and SH_FREE are
//! methods of [`SimpleHash`] whose default bodies are the header's default
//! allocator.  A file that defines SH_USE_NONDEFAULT_ALLOCATOR, and so
//! writes its own `<prefix>_allocate` and `<prefix>_free`, overrides both
//! methods to call them.
//!
//! Limits of what is here, found in review.  A port whose instantiation
//! runs into one must extend this file first, not work around it:
//!
//! * SH_RAW_ALLOCATOR cannot be expressed: the table always has `ctx` and
//!   its header is allocated with MemoryContextAllocZero.
//! * The status member is a `char` reached through SH_STATUS_MEMBER, or,
//!   for an element whose status member has another type (ECDerivesEntry
//!   in equivclass.c and TupleHashEntryData in execGrouping.c have a
//!   uint32), read and written by the instantiation's own SH_GET_STATUS
//!   and SH_SET_STATUS.  Do not reach a uint32 status by casting the
//!   pointer.
//! * A table declared in a header with SH_SCOPE extern and SH_DECLARE
//!   (tuplehash in execnodes.h) is used by C code through bindgen's
//!   `<prefix>_hash` type and the `<prefix>_*` symbols.  SH_TYPE<P> has the
//!   same layout but is a distinct type, so such an instantiation needs
//!   exported wrappers that take the bindgen types.
//! * The function names reported in errors are typed by hand in the trait
//!   (the `*_NAME` constants); nothing checks them against the prefix.
//!   SH_STAT_NAME is needed only by a table that calls SH_STAT.  The
//!   FRONTEND variants (pg_fatal, and pg_log_info for sh_log) are not
//!   covered.

use core::ffi::*;

use crate::libc::{SIZE_MAX, memcpy};
use crate::*;

/// The parameters of one instantiation of the template: the macros the C
/// file #defines before including simplehash.h.
///
/// SH_PREFIX is the type this is implemented on.  SH_SCOPE, SH_DECLARE and
/// SH_DEFINE have no counterpart: the generic functions exist once, and
/// Rust inlines them as it sees fit.
#[allow(non_snake_case)]
pub trait SimpleHash: Sized {
    /// SH_ELEMENT_TYPE: the type of the contained elements.  It must have a
    /// `char` member for the status ([`SimpleHash::SH_STATUS_MEMBER`]), or
    /// a member of another integer type that [`SimpleHash::SH_GET_STATUS`]
    /// and [`SimpleHash::SH_SET_STATUS`] read and write.
    type SH_ELEMENT_TYPE;
    /// SH_KEY_TYPE: the type of the hashtable's key.
    type SH_KEY_TYPE: Copy;

    /// Whether SH_STORE_HASH is defined: the hash is stored in the
    /// elements, at [`SimpleHash::SH_GET_HASH`].
    const SH_STORE_HASH: bool;

    /// SH_FILLFACTOR, if the C file defines it.
    const SH_FILLFACTOR: f64 = 0.9;
    /// SH_GROW_MAX_DIB, if the C file defines it.
    const SH_GROW_MAX_DIB: c_int = 25;
    /// SH_GROW_MAX_MOVE, if the C file defines it.
    const SH_GROW_MAX_MOVE: c_int = 150;
    /// SH_GROW_MIN_FILLFACTOR, if the C file defines it.
    const SH_GROW_MIN_FILLFACTOR: f64 = 0.1;

    /// The `__func__` of the functions that report errors, which SH_MAKE_NAME
    /// gives the prefix: `"<prefix>_compute_size"` and
    /// `"<prefix>_insert_hash_internal"`.
    const SH_COMPUTE_SIZE_NAME: &'static CStr;
    const SH_INSERT_HASH_INTERNAL_NAME: &'static CStr;
    /// `"<prefix>_stat"`, the `__func__` of SH_STAT, under which it logs.
    /// Only a table that calls SH_STAT defines it.  The default value fails
    /// to evaluate; SH_STAT's body names it.  Being an associated constant
    /// it depends on `Self`, so it is evaluated only where SH_STAT is
    /// instantiated for a table, in every profile (as for
    /// SH_STATUS_MEMBER_MISSING below).
    const SH_STAT_NAME: &'static CStr =
        panic!("simplehash: a table that calls SH_STAT must define SH_STAT_NAME");

    /// `&a->SH_KEY`
    unsafe fn SH_KEY(a: *mut Self::SH_ELEMENT_TYPE) -> *mut Self::SH_KEY_TYPE;
    /// Not to be defined by an instantiation.  Its default value fails to
    /// evaluate; the default body of SH_STATUS_MEMBER names it.  Being an
    /// associated constant it depends on `Self`, so it is evaluated only
    /// where that default body is instantiated for a table, in every
    /// profile.  (An inline `const { panic!() }` there does not depend on
    /// `Self` and is evaluated when pg_sys itself is built optimised.)
    const SH_STATUS_MEMBER_MISSING: *mut c_char =
        panic!("simplehash: implement SH_STATUS_MEMBER, or SH_GET_STATUS and SH_SET_STATUS");
    /// `&a->status`, for a status member that is a `char`.  An
    /// instantiation whose status member has another type does not
    /// implement this, and overrides SH_GET_STATUS and SH_SET_STATUS
    /// instead; if it does neither, the build fails where the default body
    /// is instantiated (SH_STATUS_MEMBER_MISSING).
    #[allow(unused_variables)]
    unsafe fn SH_STATUS_MEMBER(a: *mut Self::SH_ELEMENT_TYPE) -> *mut c_char {
        Self::SH_STATUS_MEMBER_MISSING
    }
    /// `a->status`, converted to `int` as the C's comparisons with the
    /// SH_STATUS constants convert it (a `char` is promoted to `int`).
    #[inline(always)]
    unsafe fn SH_GET_STATUS(a: *mut Self::SH_ELEMENT_TYPE) -> c_int {
        *Self::SH_STATUS_MEMBER(a) as c_int
    }
    /// `a->status = status`
    #[inline(always)]
    unsafe fn SH_SET_STATUS(a: *mut Self::SH_ELEMENT_TYPE, status: SH_STATUS) {
        *Self::SH_STATUS_MEMBER(a) = status as c_char;
    }
    /// SH_HASH_KEY(tb, key): generate hash for the key
    unsafe fn SH_HASH_KEY(tb: *mut SH_TYPE<Self>, key: Self::SH_KEY_TYPE) -> uint32;
    /// SH_EQUAL(tb, a, b): compare two table keys
    unsafe fn SH_EQUAL(tb: *mut SH_TYPE<Self>, a: Self::SH_KEY_TYPE, b: Self::SH_KEY_TYPE) -> bool;
    /// SH_GET_HASH(tb, a), as an lvalue: the field to store the hash in.
    /// Called only if SH_STORE_HASH.
    unsafe fn SH_GET_HASH(tb: *mut SH_TYPE<Self>, a: *mut Self::SH_ELEMENT_TYPE) -> *mut uint32;

    /// SH_ALLOCATE(type, size): the element allocator.  The default body is
    /// the header's default memory allocator function; a file that defines
    /// SH_USE_NONDEFAULT_ALLOCATOR overrides it to call its own
    /// `<prefix>_allocate`.
    ///
    /// ```c
    /// static inline void *
    /// SH_ALLOCATE(SH_TYPE * type, Size size)
    /// {
    ///     return MemoryContextAllocExtended(type->ctx, size,
    ///                                       MCXT_ALLOC_HUGE | MCXT_ALLOC_ZERO);
    /// }
    /// ```
    #[inline(always)]
    unsafe fn SH_ALLOCATE(type_: *mut SH_TYPE<Self>, size: Size) -> *mut c_void {
        MemoryContextAllocExtended((*type_).ctx, size, MCXT_ALLOC_HUGE | MCXT_ALLOC_ZERO)
    }

    /// SH_FREE(type, pointer): the element free function.  The default body
    /// is the header's default memory free function; a file that defines
    /// SH_USE_NONDEFAULT_ALLOCATOR overrides it to call its own
    /// `<prefix>_free`.
    #[inline(always)]
    #[allow(unused_variables)]
    unsafe fn SH_FREE(type_: *mut SH_TYPE<Self>, pointer: *mut c_void) {
        pfree(pointer);
    }
}

/// `<prefix>_hash`
#[repr(C)]
pub struct SH_TYPE<P: SimpleHash> {
    /*
     * Size of data / bucket array, 64 bits to handle UINT32_MAX sized hash
     * tables.  Note that the maximum number of elements is lower
     * (SH_MAX_FILLFACTOR)
     */
    pub size: uint64,

    /* how many elements have valid contents */
    pub members: uint32,

    /* mask for bucket and size calculations, based on size */
    pub sizemask: uint32,

    /* boundary after which to grow hashtable */
    pub grow_threshold: uint32,

    /* hash buckets */
    pub data: *mut P::SH_ELEMENT_TYPE,

    /* #ifndef SH_RAW_ALLOCATOR */
    /* memory context to use for allocations */
    pub ctx: MemoryContext,
    /* #endif */

    /* user defined data, useful for callbacks */
    pub private_data: *mut c_void,
}

/// `<prefix>_iterator`
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SH_ITERATOR {
    pub cur: uint32, /* current element */
    pub end: uint32,
    pub done: bool, /* iterator exhausted? */
}

/// `<prefix>_status`.  The constants of a C enum have type `int`.
pub type SH_STATUS = c_int;
pub const SH_STATUS_EMPTY: SH_STATUS = 0x00;
pub const SH_STATUS_IN_USE: SH_STATUS = 0x01;

/* max data array size,we allow up to PG_UINT32_MAX buckets, including 0 */
pub const SH_MAX_SIZE: uint64 = (PG_UINT32_MAX as uint64) + 1;

/* increase fillfactor if we otherwise would error out */
pub const SH_MAX_FILLFACTOR: f64 = 0.98;

/// `entry->status`, promoted to `int` as the C's comparisons promote it.
#[inline(always)]
unsafe fn sh_status<P: SimpleHash>(entry: *mut P::SH_ELEMENT_TYPE) -> c_int {
    P::SH_GET_STATUS(entry)
}

/// `entry->status = status`
#[inline(always)]
unsafe fn sh_set_status<P: SimpleHash>(entry: *mut P::SH_ELEMENT_TYPE, status: SH_STATUS) {
    P::SH_SET_STATUS(entry, status);
}

/// SH_COMPARE_KEYS(tb, ahash, akey, b)
#[inline(always)]
unsafe fn SH_COMPARE_KEYS<P: SimpleHash>(
    tb: *mut SH_TYPE<P>,
    ahash: uint32,
    akey: P::SH_KEY_TYPE,
    b: *mut P::SH_ELEMENT_TYPE,
) -> bool {
    if P::SH_STORE_HASH {
        ahash == *P::SH_GET_HASH(tb, b) && P::SH_EQUAL(tb, *P::SH_KEY(b), akey)
    } else {
        P::SH_EQUAL(tb, *P::SH_KEY(b), akey)
    }
}

/// `#define sh_error(...) elog(ERROR, __VA_ARGS__)` (the backend branch),
/// reported as from the function `funcname`.
///
/// elog() takes the function name from `__func__`, which in the template is
/// the name with the prefix pasted on; pg_func! cannot name it in a generic
/// function, so this does what elog! does with the name given.  The message
/// has no format directives.
#[cold]
#[inline(never)]
unsafe fn sh_error(funcname: &'static CStr, msg: &'static CStr, lineno: u32) -> ! {
    if errstart_cold(ERROR, TEXTDOMAIN) {
        errmsg_internal(msg.as_ptr());
        errfinish(__pg_file!(), lineno as c_int, funcname.as_ptr());
    }
    pg_unreachable()
}

/// Compute allocation size for hashtable. Result can be passed to
/// SH_UPDATE_PARAMETERS.  (Keep SH_ESTIMATE_SPACE in sync with this!)
#[inline(always)]
pub unsafe fn SH_COMPUTE_SIZE<P: SimpleHash>(newsize: uint64) -> uint64 {
    let mut size: uint64;

    /* supporting zero sized hashes would complicate matters */
    size = if newsize > 2 { newsize } else { 2 };

    /* round up size to the next power of 2, that's how bucketing works */
    size = pg_nextpower2_64(size);
    Assert!(size <= SH_MAX_SIZE);

    /*
     * Verify that allocation of ->data is possible on this platform, without
     * overflowing Size.
     */
    if unlikely(
        ((size_of::<P::SH_ELEMENT_TYPE>() as uint64).wrapping_mul(size))
            >= (SIZE_MAX / 2) as uint64,
    ) {
        sh_error(P::SH_COMPUTE_SIZE_NAME, c"hash table too large", line!());
    }

    size
}

/// Update sizing parameters for hashtable. Called when creating and growing
/// the hashtable.
#[inline(always)]
pub unsafe fn SH_UPDATE_PARAMETERS<P: SimpleHash>(tb: *mut SH_TYPE<P>, newsize: uint64) {
    let size: uint64 = SH_COMPUTE_SIZE::<P>(newsize);

    /* now set size */
    (*tb).size = size;
    (*tb).sizemask = (size - 1) as uint32;

    /*
     * Compute the next threshold at which we need to grow the hash table
     * again.
     */
    if (*tb).size == SH_MAX_SIZE {
        (*tb).grow_threshold = (((*tb).size as f64) * SH_MAX_FILLFACTOR) as uint32;
    } else {
        (*tb).grow_threshold = (((*tb).size as f64) * P::SH_FILLFACTOR) as uint32;
    }
}

/* return the optimal bucket for the hash */
#[inline(always)]
pub unsafe fn SH_INITIAL_BUCKET<P: SimpleHash>(tb: *mut SH_TYPE<P>, hash: uint32) -> uint32 {
    hash & (*tb).sizemask
}

/* return next bucket after the current, handling wraparound */
#[inline(always)]
#[allow(unused_variables)]
pub unsafe fn SH_NEXT<P: SimpleHash>(
    tb: *mut SH_TYPE<P>,
    mut curelem: uint32,
    startelem: uint32,
) -> uint32 {
    curelem = curelem.wrapping_add(1) & (*tb).sizemask;

    Assert!(curelem != startelem);

    curelem
}

/* return bucket before the current, handling wraparound */
#[inline(always)]
#[allow(unused_variables)]
pub unsafe fn SH_PREV<P: SimpleHash>(
    tb: *mut SH_TYPE<P>,
    mut curelem: uint32,
    startelem: uint32,
) -> uint32 {
    curelem = curelem.wrapping_sub(1) & (*tb).sizemask;

    Assert!(curelem != startelem);

    curelem
}

/* return distance between bucket and its optimal position */
#[inline(always)]
pub unsafe fn SH_DISTANCE_FROM_OPTIMAL<P: SimpleHash>(
    tb: *mut SH_TYPE<P>,
    optimal: uint32,
    bucket: uint32,
) -> uint32 {
    if optimal <= bucket {
        bucket - optimal
    } else {
        ((*tb).size.wrapping_add(bucket as uint64)).wrapping_sub(optimal as uint64) as uint32
    }
}

#[inline(always)]
pub unsafe fn SH_ENTRY_HASH<P: SimpleHash>(
    tb: *mut SH_TYPE<P>,
    entry: *mut P::SH_ELEMENT_TYPE,
) -> uint32 {
    if P::SH_STORE_HASH {
        *P::SH_GET_HASH(tb, entry)
    } else {
        P::SH_HASH_KEY(tb, *P::SH_KEY(entry))
    }
}

/// SH_ALLOCATE: the instantiation's element allocator, the default one
/// unless it defines SH_USE_NONDEFAULT_ALLOCATOR ([`SimpleHash::SH_ALLOCATE`]).
#[inline(always)]
pub unsafe fn SH_ALLOCATE<P: SimpleHash>(type_: *mut SH_TYPE<P>, size: Size) -> *mut c_void {
    P::SH_ALLOCATE(type_, size)
}

/// SH_FREE: the instantiation's element free function
/// ([`SimpleHash::SH_FREE`]).
#[inline(always)]
pub unsafe fn SH_FREE<P: SimpleHash>(type_: *mut SH_TYPE<P>, pointer: *mut c_void) {
    P::SH_FREE(type_, pointer)
}

/// Create a hash table with enough space for `nelements` distinct members.
/// Memory for the hash table is allocated from the passed-in context.  If
/// desired, the array of elements can be allocated using a passed-in allocator;
/// this could be useful in order to place the array of elements in a shared
/// memory, or in a context that will outlive the rest of the hash table.
/// Memory other than for the array of elements will still be allocated from
/// the passed-in context.
pub unsafe fn SH_CREATE<P: SimpleHash>(
    ctx: MemoryContext,
    nelements: uint32,
    private_data: *mut c_void,
) -> *mut SH_TYPE<P> {
    let tb: *mut SH_TYPE<P>;
    let mut size: uint64;

    tb = MemoryContextAllocZero(ctx, size_of::<SH_TYPE<P>>()).cast::<SH_TYPE<P>>();
    (*tb).ctx = ctx;
    (*tb).private_data = private_data;

    /* increase nelements by fillfactor, want to store nelements elements */
    size = {
        let x = SH_MAX_SIZE as f64;
        let y = (nelements as f64) / P::SH_FILLFACTOR;
        /* Min(x, y) */
        (if x < y { x } else { y }) as uint64
    };

    size = SH_COMPUTE_SIZE::<P>(size);

    (*tb).data = SH_ALLOCATE(
        tb,
        (size_of::<P::SH_ELEMENT_TYPE>() as uint64).wrapping_mul(size) as Size,
    )
    .cast::<P::SH_ELEMENT_TYPE>();

    SH_UPDATE_PARAMETERS(tb, size);
    tb
}

/* destroy a previously created hash table */
pub unsafe fn SH_DESTROY<P: SimpleHash>(tb: *mut SH_TYPE<P>) {
    SH_FREE(tb, (*tb).data.cast::<c_void>());
    pfree(tb.cast::<c_void>());
}

/* reset the contents of a previously created hash table */
pub unsafe fn SH_RESET<P: SimpleHash>(tb: *mut SH_TYPE<P>) {
    crate::libc::memset(
        (*tb).data.cast::<c_void>(),
        0,
        (size_of::<P::SH_ELEMENT_TYPE>() as uint64).wrapping_mul((*tb).size) as usize,
    );
    (*tb).members = 0;
}

/// Grow a hash table to at least `newsize` buckets.
///
/// Usually this will automatically be called by insertions/deletions, when
/// necessary. But resizing to the exact input size can be advantageous
/// performance-wise, when known at some point.
pub unsafe fn SH_GROW<P: SimpleHash>(tb: *mut SH_TYPE<P>, mut newsize: uint64) {
    let oldsize: uint64 = (*tb).size;
    let olddata: *mut P::SH_ELEMENT_TYPE = (*tb).data;
    let newdata: *mut P::SH_ELEMENT_TYPE;
    let mut i: uint32;
    let mut startelem: uint32 = 0;
    let mut copyelem: uint32;

    Assert!(oldsize == pg_nextpower2_64(oldsize));
    Assert!(oldsize != SH_MAX_SIZE);
    Assert!(oldsize < newsize);

    newsize = SH_COMPUTE_SIZE::<P>(newsize);

    (*tb).data = SH_ALLOCATE(
        tb,
        (size_of::<P::SH_ELEMENT_TYPE>() as uint64).wrapping_mul(newsize) as Size,
    )
    .cast::<P::SH_ELEMENT_TYPE>();

    /*
     * Update parameters for new table after allocation succeeds to avoid
     * inconsistent state on OOM.
     */
    SH_UPDATE_PARAMETERS(tb, newsize);

    newdata = (*tb).data;

    /*
     * Copy entries from the old data to newdata. We theoretically could use
     * SH_INSERT here, to avoid code duplication, but that's more general than
     * we need. We neither want tb->members increased, nor do we need to do
     * deal with deleted elements, nor do we need to compare keys. So a
     * special-cased implementation is lot faster. As resizing can be time
     * consuming and frequent, that's worthwhile to optimize.
     *
     * To be able to simply move entries over, we have to start not at the
     * first bucket (i.e olddata[0]), but find the first bucket that's either
     * empty, or is occupied by an entry at its optimal position. Such a
     * bucket has to exist in any table with a load factor under 1, as not all
     * buckets are occupied, i.e. there always has to be an empty bucket.  By
     * starting at such a bucket we can move the entries to the larger table,
     * without having to deal with conflicts.
     */

    /* search for the first element in the hash that's not wrapped around */
    i = 0;
    while (i as uint64) < oldsize {
        let oldentry: *mut P::SH_ELEMENT_TYPE = olddata.add(i as usize);
        let hash: uint32;
        let optimal: uint32;

        if sh_status::<P>(oldentry) != SH_STATUS_IN_USE {
            startelem = i;
            break;
        }

        hash = SH_ENTRY_HASH(tb, oldentry);
        optimal = SH_INITIAL_BUCKET(tb, hash);

        if optimal == i {
            startelem = i;
            break;
        }
        i += 1;
    }

    /* and copy all elements in the old table */
    copyelem = startelem;
    i = 0;
    while (i as uint64) < oldsize {
        let oldentry: *mut P::SH_ELEMENT_TYPE = olddata.add(copyelem as usize);

        if sh_status::<P>(oldentry) == SH_STATUS_IN_USE {
            let hash: uint32;
            let startelem2: uint32;
            let mut curelem: uint32;
            let mut newentry: *mut P::SH_ELEMENT_TYPE;

            hash = SH_ENTRY_HASH(tb, oldentry);
            startelem2 = SH_INITIAL_BUCKET(tb, hash);
            curelem = startelem2;

            /* find empty element to put data into */
            loop {
                newentry = newdata.add(curelem as usize);

                if sh_status::<P>(newentry) == SH_STATUS_EMPTY {
                    break;
                }

                curelem = SH_NEXT(tb, curelem, startelem2);
            }

            /* copy entry to new slot */
            memcpy(
                newentry.cast::<c_void>(),
                oldentry.cast::<c_void>(),
                size_of::<P::SH_ELEMENT_TYPE>(),
            );
        }

        /* can't use SH_NEXT here, would use new size */
        copyelem += 1;
        if (copyelem as uint64) >= oldsize {
            copyelem = 0;
        }
        i += 1;
    }

    SH_FREE(tb, olddata.cast::<c_void>());
}

/// This is a separate static inline function, so it can be reliably be inlined
/// into its wrapper functions even if SH_SCOPE is extern.
///
/// The C initializes `lastentry` to `entry`, a value the loop that follows
/// always replaces; the initializer is kept, hence the allow.
#[inline(always)]
#[allow(unused_assignments)]
pub unsafe fn SH_INSERT_HASH_INTERNAL<P: SimpleHash>(
    tb: *mut SH_TYPE<P>,
    key: P::SH_KEY_TYPE,
    hash: uint32,
    found: *mut bool,
) -> *mut P::SH_ELEMENT_TYPE {
    let mut startelem: uint32;
    let mut curelem: uint32;
    let mut data: *mut P::SH_ELEMENT_TYPE;
    let mut insertdist: uint32;

    /* restart: */
    'restart: loop {
        insertdist = 0;

        /*
         * We do the grow check even if the key is actually present, to avoid
         * doing the check inside the loop. This also lets us avoid having to
         * re-find our position in the hashtable after resizing.
         *
         * Note that this also reached when resizing the table due to
         * SH_GROW_MAX_DIB / SH_GROW_MAX_MOVE.
         */
        if unlikely((*tb).members >= (*tb).grow_threshold) {
            if unlikely((*tb).size == SH_MAX_SIZE) {
                sh_error(
                    P::SH_INSERT_HASH_INTERNAL_NAME,
                    c"hash table size exceeded",
                    line!(),
                );
            }

            /*
             * When optimizing, it can be very useful to print these out.
             */
            /* SH_STAT(tb); */
            SH_GROW(tb, (*tb).size.wrapping_mul(2));
            /* SH_STAT(tb); */
        }

        /* perform insert, start bucket search at optimal location */
        data = (*tb).data;
        startelem = SH_INITIAL_BUCKET(tb, hash);
        curelem = startelem;
        loop {
            let curdist: uint32;
            let curhash: uint32;
            let curoptimal: uint32;
            let entry: *mut P::SH_ELEMENT_TYPE = data.add(curelem as usize);

            /* any empty bucket can directly be used */
            if sh_status::<P>(entry) == SH_STATUS_EMPTY {
                (*tb).members += 1;
                *P::SH_KEY(entry) = key;
                if P::SH_STORE_HASH {
                    *P::SH_GET_HASH(tb, entry) = hash;
                }
                sh_set_status::<P>(entry, SH_STATUS_IN_USE);
                *found = false;
                return entry;
            }

            /*
             * If the bucket is not empty, we either found a match (in which case
             * we're done), or we have to decide whether to skip over or move the
             * colliding entry. When the colliding element's distance to its
             * optimal position is smaller than the to-be-inserted entry's, we
             * shift the colliding entry (and its followers) forward by one.
             */

            if SH_COMPARE_KEYS(tb, hash, key, entry) {
                Assert!(sh_status::<P>(entry) == SH_STATUS_IN_USE);
                *found = true;
                return entry;
            }

            curhash = SH_ENTRY_HASH(tb, entry);
            curoptimal = SH_INITIAL_BUCKET(tb, curhash);
            curdist = SH_DISTANCE_FROM_OPTIMAL(tb, curoptimal, curelem);

            if insertdist > curdist {
                let mut lastentry: *mut P::SH_ELEMENT_TYPE = entry;
                let mut emptyelem: uint32 = curelem;
                let mut moveelem: uint32;
                let mut emptydist: int32 = 0;

                /* find next empty bucket */
                loop {
                    let emptyentry: *mut P::SH_ELEMENT_TYPE;

                    emptyelem = SH_NEXT(tb, emptyelem, startelem);
                    emptyentry = data.add(emptyelem as usize);

                    if sh_status::<P>(emptyentry) == SH_STATUS_EMPTY {
                        lastentry = emptyentry;
                        break;
                    }

                    /*
                     * To avoid negative consequences from overly imbalanced
                     * hashtables, grow the hashtable if collisions would require
                     * us to move a lot of entries.  The most likely cause of such
                     * imbalance is filling a (currently) small table, from a
                     * currently big one, in hash-table order.  Don't grow if the
                     * hashtable would be too empty, to prevent quick space
                     * explosion for some weird edge cases.
                     */
                    emptydist += 1;
                    if unlikely(emptydist > P::SH_GROW_MAX_MOVE)
                        && (((*tb).members as f64) / ((*tb).size as f64))
                            >= P::SH_GROW_MIN_FILLFACTOR
                    {
                        (*tb).grow_threshold = 0;
                        continue 'restart;
                    }
                }

                /* shift forward, starting at last occupied element */

                /*
                 * TODO: This could be optimized to be one memcpy in many cases,
                 * excepting wrapping around at the end of ->data. Hasn't shown up
                 * in profiles so far though.
                 */
                moveelem = emptyelem;
                while moveelem != curelem {
                    let moveentry: *mut P::SH_ELEMENT_TYPE;

                    moveelem = SH_PREV(tb, moveelem, startelem);
                    moveentry = data.add(moveelem as usize);

                    memcpy(
                        lastentry.cast::<c_void>(),
                        moveentry.cast::<c_void>(),
                        size_of::<P::SH_ELEMENT_TYPE>(),
                    );
                    lastentry = moveentry;
                }

                /* and fill the now empty spot */
                (*tb).members += 1;

                *P::SH_KEY(entry) = key;
                if P::SH_STORE_HASH {
                    *P::SH_GET_HASH(tb, entry) = hash;
                }
                sh_set_status::<P>(entry, SH_STATUS_IN_USE);
                *found = false;
                return entry;
            }

            curelem = SH_NEXT(tb, curelem, startelem);
            insertdist += 1;

            /*
             * To avoid negative consequences from overly imbalanced hashtables,
             * grow the hashtable if collisions lead to large runs. The most
             * likely cause of such imbalance is filling a (currently) small
             * table, from a currently big one, in hash-table order.  Don't grow
             * if the hashtable would be too empty, to prevent quick space
             * explosion for some weird edge cases.
             */
            if unlikely(insertdist > P::SH_GROW_MAX_DIB as uint32)
                && (((*tb).members as f64) / ((*tb).size as f64)) >= P::SH_GROW_MIN_FILLFACTOR
            {
                (*tb).grow_threshold = 0;
                continue 'restart;
            }
        }
    }
}

/// Insert the key into the hash-table, set *found to true if the key already
/// exists, false otherwise. Returns the hash-table entry in either case.
#[inline(always)]
pub unsafe fn SH_INSERT<P: SimpleHash>(
    tb: *mut SH_TYPE<P>,
    key: P::SH_KEY_TYPE,
    found: *mut bool,
) -> *mut P::SH_ELEMENT_TYPE {
    let hash: uint32 = P::SH_HASH_KEY(tb, key);

    SH_INSERT_HASH_INTERNAL(tb, key, hash, found)
}

/// Insert the key into the hash-table using an already-calculated hash. Set
/// *found to true if the key already exists, false otherwise. Returns the
/// hash-table entry in either case.
#[inline(always)]
pub unsafe fn SH_INSERT_HASH<P: SimpleHash>(
    tb: *mut SH_TYPE<P>,
    key: P::SH_KEY_TYPE,
    hash: uint32,
    found: *mut bool,
) -> *mut P::SH_ELEMENT_TYPE {
    SH_INSERT_HASH_INTERNAL(tb, key, hash, found)
}

/// This is a separate static inline function, so it can be reliably be inlined
/// into its wrapper functions even if SH_SCOPE is extern.
#[inline(always)]
pub unsafe fn SH_LOOKUP_HASH_INTERNAL<P: SimpleHash>(
    tb: *mut SH_TYPE<P>,
    key: P::SH_KEY_TYPE,
    hash: uint32,
) -> *mut P::SH_ELEMENT_TYPE {
    let startelem: uint32 = SH_INITIAL_BUCKET(tb, hash);
    let mut curelem: uint32 = startelem;

    loop {
        let entry: *mut P::SH_ELEMENT_TYPE = (*tb).data.add(curelem as usize);

        if sh_status::<P>(entry) == SH_STATUS_EMPTY {
            return core::ptr::null_mut();
        }

        Assert!(sh_status::<P>(entry) == SH_STATUS_IN_USE);

        if SH_COMPARE_KEYS(tb, hash, key, entry) {
            return entry;
        }

        /*
         * TODO: we could stop search based on distance. If the current
         * buckets's distance-from-optimal is smaller than what we've skipped
         * already, the entry doesn't exist. Probably only do so if
         * SH_STORE_HASH is defined, to avoid re-computing hashes?
         */

        curelem = SH_NEXT(tb, curelem, startelem);
    }
}

/// Lookup entry in hash table.  Returns NULL if key not present.
#[inline(always)]
pub unsafe fn SH_LOOKUP<P: SimpleHash>(
    tb: *mut SH_TYPE<P>,
    key: P::SH_KEY_TYPE,
) -> *mut P::SH_ELEMENT_TYPE {
    let hash: uint32 = P::SH_HASH_KEY(tb, key);

    SH_LOOKUP_HASH_INTERNAL(tb, key, hash)
}

/// Lookup entry in hash table using an already-calculated hash.
///
/// Returns NULL if key not present.
#[inline(always)]
pub unsafe fn SH_LOOKUP_HASH<P: SimpleHash>(
    tb: *mut SH_TYPE<P>,
    key: P::SH_KEY_TYPE,
    hash: uint32,
) -> *mut P::SH_ELEMENT_TYPE {
    SH_LOOKUP_HASH_INTERNAL(tb, key, hash)
}

/// Delete entry from hash table by key.  Returns whether to-be-deleted key was
/// present.
pub unsafe fn SH_DELETE<P: SimpleHash>(tb: *mut SH_TYPE<P>, key: P::SH_KEY_TYPE) -> bool {
    let hash: uint32 = P::SH_HASH_KEY(tb, key);
    let startelem: uint32 = SH_INITIAL_BUCKET(tb, hash);
    let mut curelem: uint32 = startelem;

    loop {
        let entry: *mut P::SH_ELEMENT_TYPE = (*tb).data.add(curelem as usize);

        if sh_status::<P>(entry) == SH_STATUS_EMPTY {
            return false;
        }

        if sh_status::<P>(entry) == SH_STATUS_IN_USE && SH_COMPARE_KEYS(tb, hash, key, entry) {
            let mut lastentry: *mut P::SH_ELEMENT_TYPE = entry;

            (*tb).members -= 1;

            /*
             * Backward shift following elements till either an empty element
             * or an element at its optimal position is encountered.
             *
             * While that sounds expensive, the average chain length is short,
             * and deletions would otherwise require tombstones.
             */
            loop {
                let curentry: *mut P::SH_ELEMENT_TYPE;
                let curhash: uint32;
                let curoptimal: uint32;

                curelem = SH_NEXT(tb, curelem, startelem);
                curentry = (*tb).data.add(curelem as usize);

                if sh_status::<P>(curentry) != SH_STATUS_IN_USE {
                    sh_set_status::<P>(lastentry, SH_STATUS_EMPTY);
                    break;
                }

                curhash = SH_ENTRY_HASH(tb, curentry);
                curoptimal = SH_INITIAL_BUCKET(tb, curhash);

                /* current is at optimal position, done */
                if curoptimal == curelem {
                    sh_set_status::<P>(lastentry, SH_STATUS_EMPTY);
                    break;
                }

                /* shift */
                memcpy(
                    lastentry.cast::<c_void>(),
                    curentry.cast::<c_void>(),
                    size_of::<P::SH_ELEMENT_TYPE>(),
                );

                lastentry = curentry;
            }

            return true;
        }

        /* TODO: return false; if distance too big */

        curelem = SH_NEXT(tb, curelem, startelem);
    }
}

/// Delete entry from hash table by entry pointer
pub unsafe fn SH_DELETE_ITEM<P: SimpleHash>(tb: *mut SH_TYPE<P>, entry: *mut P::SH_ELEMENT_TYPE) {
    let mut lastentry: *mut P::SH_ELEMENT_TYPE = entry;
    let hash: uint32 = SH_ENTRY_HASH(tb, entry);
    let startelem: uint32 = SH_INITIAL_BUCKET(tb, hash);
    let mut curelem: uint32;

    /* Calculate the index of 'entry' */
    curelem = entry.offset_from((*tb).data) as uint32;

    (*tb).members = (*tb).members.wrapping_sub(1);

    /*
     * Backward shift following elements till either an empty element or an
     * element at its optimal position is encountered.
     *
     * While that sounds expensive, the average chain length is short, and
     * deletions would otherwise require tombstones.
     */
    loop {
        let curentry: *mut P::SH_ELEMENT_TYPE;
        let curhash: uint32;
        let curoptimal: uint32;

        curelem = SH_NEXT(tb, curelem, startelem);
        curentry = (*tb).data.add(curelem as usize);

        if sh_status::<P>(curentry) != SH_STATUS_IN_USE {
            sh_set_status::<P>(lastentry, SH_STATUS_EMPTY);
            break;
        }

        curhash = SH_ENTRY_HASH(tb, curentry);
        curoptimal = SH_INITIAL_BUCKET(tb, curhash);

        /* current is at optimal position, done */
        if curoptimal == curelem {
            sh_set_status::<P>(lastentry, SH_STATUS_EMPTY);
            break;
        }

        /* shift */
        memcpy(
            lastentry.cast::<c_void>(),
            curentry.cast::<c_void>(),
            size_of::<P::SH_ELEMENT_TYPE>(),
        );

        lastentry = curentry;
    }
}

/// Initialize iterator.
pub unsafe fn SH_START_ITERATE<P: SimpleHash>(tb: *mut SH_TYPE<P>, iter: *mut SH_ITERATOR) {
    let mut startelem: uint64 = PG_UINT64_MAX;

    /*
     * Search for the first empty element. As deletions during iterations are
     * supported, we want to start/end at an element that cannot be affected
     * by elements being shifted.
     */
    let mut i: uint32 = 0;
    while (i as uint64) < (*tb).size {
        let entry: *mut P::SH_ELEMENT_TYPE = (*tb).data.add(i as usize);

        if sh_status::<P>(entry) != SH_STATUS_IN_USE {
            startelem = i as uint64;
            break;
        }
        i += 1;
    }

    /* we should have found an empty element */
    Assert!(startelem < SH_MAX_SIZE);

    /*
     * Iterate backwards, that allows the current element to be deleted, even
     * if there are backward shifts
     */
    (*iter).cur = startelem as uint32;
    (*iter).end = (*iter).cur;
    (*iter).done = false;
}

/// Initialize iterator to a specific bucket. That's really only useful for
/// cases where callers are partially iterating over the hashspace, and that
/// iteration deletes and inserts elements based on visited entries. Doing that
/// repeatedly could lead to an unbalanced keyspace when always starting at the
/// same position.
pub unsafe fn SH_START_ITERATE_AT<P: SimpleHash>(
    tb: *mut SH_TYPE<P>,
    iter: *mut SH_ITERATOR,
    at: uint32,
) {
    /*
     * Iterate backwards, that allows the current element to be deleted, even
     * if there are backward shifts.
     */
    (*iter).cur = at & (*tb).sizemask; /* ensure at is within a valid range */
    (*iter).end = (*iter).cur;
    (*iter).done = false;
}

/// Iterate over all entries in the hash-table. Return the next occupied entry,
/// or NULL if done.
///
/// During iteration the current entry in the hash table may be deleted,
/// without leading to elements being skipped or returned twice.  Additionally
/// the rest of the table may be modified (i.e. there can be insertions or
/// deletions), but if so, there's neither a guarantee that all nodes are
/// visited at least once, nor a guarantee that a node is visited at most once.
pub unsafe fn SH_ITERATE<P: SimpleHash>(
    tb: *mut SH_TYPE<P>,
    iter: *mut SH_ITERATOR,
) -> *mut P::SH_ELEMENT_TYPE {
    /* validate sanity of the given iterator */
    Assert!(((*iter).cur as uint64) < (*tb).size);
    Assert!(((*iter).end as uint64) < (*tb).size);

    while !(*iter).done {
        let elem: *mut P::SH_ELEMENT_TYPE;

        elem = (*tb).data.add((*iter).cur as usize);

        /* next element in backward direction */
        (*iter).cur = (*iter).cur.wrapping_sub(1) & (*tb).sizemask;

        if ((*iter).cur & (*tb).sizemask) == ((*iter).end & (*tb).sizemask) {
            (*iter).done = true;
        }
        if sh_status::<P>(elem) == SH_STATUS_IN_USE {
            return elem;
        }
    }

    core::ptr::null_mut()
}

/// Estimate the amount of space needed for a hashtable with nentries entries.
/// Return SIZE_MAX if that's too many entries.
///
/// nentries is "double" because this is meant for use by the planner,
/// which typically works with double rowcount estimates.  So we'd need to
/// clamp to integer somewhere and that might as well be here.  We do expect
/// the value not to be NaN or negative, else the result will be garbage.
pub unsafe fn SH_ESTIMATE_SPACE<P: SimpleHash>(mut nentries: f64) -> usize {
    let mut size: uint64;
    let space: uint64;

    /* scale request by SH_FILLFACTOR, as SH_CREATE does */
    nentries /= P::SH_FILLFACTOR;

    /* fail if we'd overrun SH_MAX_SIZE entries */
    if nentries >= SH_MAX_SIZE as f64 {
        return SIZE_MAX;
    }

    /* should be safe to convert to uint64 */
    size = nentries as uint64;

    /* supporting zero sized hashes would complicate matters */
    size = if size > 2 { size } else { 2 }; /* Max(size, 2) */

    /* round up size to the next power of 2, that's how bucketing works */
    size = pg_nextpower2_64(size);

    /* calculate space needed for ->data */
    space = (size_of::<P::SH_ELEMENT_TYPE>() as uint64).wrapping_mul(size);

    /* verify that allocation of ->data is possible on this platform */
    if space >= (SIZE_MAX / 2) as uint64 {
        return SIZE_MAX;
    }

    (space as usize).wrapping_add(size_of::<SH_TYPE<P>>())
}

/// Report some statistics about the state of the hashtable. For
/// debugging/profiling purposes only.
///
/// sh_log is elog(LOG, ...) in the backend.  elog() reports `__func__`,
/// which here is `<prefix>_stat` ([`SimpleHash::SH_STAT_NAME`]); pg_func!
/// cannot give a generic function a name that depends on the instantiation,
/// so, as sh_error does, the report is written out: errstart, the checked
/// errmsg_internal format, and errfinish with that name.
pub unsafe fn SH_STAT<P: SimpleHash>(tb: *mut SH_TYPE<P>) {
    let mut max_chain_length: uint32 = 0;
    let mut total_chain_length: uint32 = 0;
    let avg_chain_length: f64;
    let fillfactor: f64;
    let mut i: uint32;

    let collisions: *mut uint32 =
        palloc0((*tb).size.wrapping_mul(size_of::<uint32>() as uint64) as Size).cast::<uint32>();
    let mut total_collisions: uint32 = 0;
    let mut max_collisions: uint32 = 0;
    let avg_collisions: f64;

    i = 0;
    while (i as uint64) < (*tb).size {
        let hash: uint32;
        let optimal: uint32;
        let dist: uint32;
        let elem: *mut P::SH_ELEMENT_TYPE;

        elem = (*tb).data.add(i as usize);

        if sh_status::<P>(elem) != SH_STATUS_IN_USE {
            i += 1;
            continue;
        }

        hash = SH_ENTRY_HASH(tb, elem);
        optimal = SH_INITIAL_BUCKET(tb, hash);
        dist = SH_DISTANCE_FROM_OPTIMAL(tb, optimal, i);

        if dist > max_chain_length {
            max_chain_length = dist;
        }
        total_chain_length = total_chain_length.wrapping_add(dist);

        *collisions.add(optimal as usize) = (*collisions.add(optimal as usize)).wrapping_add(1);
        i += 1;
    }

    i = 0;
    while (i as uint64) < (*tb).size {
        let mut curcoll: uint32 = *collisions.add(i as usize);

        if curcoll == 0 {
            i += 1;
            continue;
        }

        /* single contained element is not a collision */
        curcoll -= 1;
        total_collisions = total_collisions.wrapping_add(curcoll);
        if curcoll > max_collisions {
            max_collisions = curcoll;
        }
        i += 1;
    }

    /* large enough to be worth freeing, even if just used for debugging */
    pfree(collisions.cast::<c_void>());

    if (*tb).members > 0 {
        fillfactor = (*tb).members as f64 / ((*tb).size as f64);
        avg_chain_length = (total_chain_length as f64) / (*tb).members as f64;
        avg_collisions = (total_collisions as f64) / (*tb).members as f64;
    } else {
        fillfactor = 0.0;
        avg_chain_length = 0.0;
        avg_collisions = 0.0;
    }

    /* sh_log(...): elog(LOG, ...), reported as from SH_STAT_NAME */
    if errstart(LOG as c_int, TEXTDOMAIN) {
        crate::__pg_printf!((crate::errmsg_internal) ()
            "size: %llu, members: %u, filled: %f, total chain: %u, max chain: %u, avg chain: %f, total_collisions: %u, max_collisions: %u, avg_collisions: %f",
            (*tb).size,
            (*tb).members,
            fillfactor,
            total_chain_length,
            max_chain_length,
            avg_chain_length,
            total_collisions,
            max_collisions,
            avg_collisions
        );
        errfinish(__pg_file!(), line!() as c_int, P::SH_STAT_NAME.as_ptr());
    }
}
