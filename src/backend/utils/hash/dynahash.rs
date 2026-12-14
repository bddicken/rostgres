/*-------------------------------------------------------------------------
 *
 * dynahash.rs
 *	  dynamic chained hash tables
 *
 * dynahash.c supports both local-to-a-backend hash tables and hash tables in
 * shared memory.  For shared hash tables, it is the caller's responsibility
 * to provide appropriate access interlocking.  The simplest convention is
 * that a single LWLock protects the whole hash table.  Searches (HASH_FIND or
 * hash_seq_search) need only shared lock, but any update requires exclusive
 * lock.  For heavily-used shared tables, the single-lock approach creates a
 * concurrency bottleneck, so we also support "partitioned" locking wherein
 * there are multiple LWLocks guarding distinct subsets of the table.  To use
 * a hash table in partitioned mode, the HASH_PARTITION flag must be given
 * to hash_create.  This prevents any attempt to split buckets on-the-fly.
 * Therefore, each hash bucket chain operates independently, and no fields
 * of the hash header change after init except nentries and freeList.
 * (A partitioned table uses multiple copies of those fields, guarded by
 * spinlocks, for additional concurrency.)
 * This lets any subset of the hash buckets be treated as a separately
 * lockable partition.  We expect callers to use the low-order bits of a
 * lookup key's hash value as a partition number --- this will work because
 * of the way calc_bucket() maps hash values to bucket numbers.
 *
 * The memory allocator function should match malloc's semantics of returning
 * NULL on failure.  (This is essential for hash tables in shared memory.
 * For hash tables in local memory, we used to use palloc() which will throw
 * error on failure; but we no longer do, so it's untested whether this
 * module will still cope with that behavior.)
 *
 * dynahash.c provides support for these types of lookup keys:
 *
 * 1. Null-terminated C strings (truncated if necessary to fit in keysize),
 * compared as though by strcmp().  This is selected by specifying the
 * HASH_STRINGS flag to hash_create.
 *
 * 2. Arbitrary binary data of size keysize, compared as though by memcmp().
 * (Caller must ensure there are no undefined padding bits in the keys!)
 * This is selected by specifying the HASH_BLOBS flag to hash_create.
 *
 * 3. More complex key behavior can be selected by specifying user-supplied
 * hashing, comparison, and/or key-copying functions.  At least a hashing
 * function must be supplied; comparison defaults to memcmp() and key copying
 * to memcpy() when a user-defined hashing function is selected.
 *
 * Compared to simplehash, dynahash has the following benefits:
 *
 * - It supports partitioning, which is useful for shared memory access using
 *   locks.
 * - Shared memory hashes are allocated in a fixed size area at startup and
 *   are discoverable by name from other processes.
 * - Because entries don't need to be moved in the case of hash conflicts,
 *   dynahash has better performance for large entries.
 * - Guarantees stable pointers to entries.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/hash/dynahash.rs
 *
 * Ported from dynahash.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * Original comments:
 *
 * Dynamic hashing, after CACM April 1988 pp 446-457, by Per-Ake Larson.
 * Coded into C, with minor code improvements, and with hsearch(3) interface,
 * by ejp@ausmelb.oz, Jul 26, 1988: 13:16;
 * also, hcreate/hdestroy routines added to simulate hsearch(3).
 *
 * These routines simulate hsearch(3) and family, with the important
 * difference that the hash table is dynamic - can grow indefinitely
 * beyond its original size (as supplied to hcreate()).
 *
 * Performance appears to be comparable to that of hsearch(3).
 * The 'source-code' options referred to in hsearch(3)'s 'man' page
 * are not implemented; otherwise functionality is identical.
 *
 * Compilation controls:
 * HASH_STATISTICS causes some usage statistics to be maintained, which can be
 * logged by calling hash_stats().
 *
 * Problems & fixes to ejp@ausmelb.oz. WARNING: relies on pre-processor
 * concatenation property, in probably unnecessary code 'optimization'.
 *
 * Modified margo@postgres.berkeley.edu February 1990
 *		added multiple table interface
 * Modified by sullivan@postgres.berkeley.edu April 1990
 *		changed ctl structure for shared memory
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::size_of;
use core::ops::{BitAnd, Sub};
use core::ptr::null_mut;

use pg_sys::libc::{INT_MAX, memcmp, memcpy, strcpy, strlen, strncmp};
use pg_sys::*;

pg_check_decl!(hash_create(_, _, _, _));
pg_check_decl!(hash_estimate_size(_, _));
pg_check_decl!(hash_destroy(_));
pg_check_decl!(hash_stats(_, _));
pg_check_decl!(get_hash_value(_, _));
pg_check_decl!(hash_search(_, _, _, _));
pg_check_decl!(hash_search_with_hash_value(_, _, _, _, _));
pg_check_decl!(hash_update_hash_key(_, _, _));
pg_check_decl!(hash_get_num_entries(_));
pg_check_decl!(hash_seq_init(_, _));
pg_check_decl!(hash_seq_init_with_hash_value(_, _, _));
pg_check_decl!(hash_seq_search(_));
pg_check_decl!(hash_seq_term(_));
pg_check_decl!(hash_freeze(_));
pg_check_decl!(AtEOXact_HashTables(_));
pg_check_decl!(AtEOSubXact_HashTables(_, _));

/*
 * Constants
 *
 * A hash table has a top-level "directory", each of whose entries points to a
 * "segment" of HASH_SEGSIZE bucket headers.  The maximum number of hash
 * buckets is thus dsize * HASH_SEGSIZE (but dsize may be expansible).  Of
 * course, the number of records in the table can be larger, but we don't want
 * a whole lot of records per bucket or performance goes down.
 *
 * In a hash table allocated in shared memory, the directory cannot be
 * expanded because it must stay at a fixed address.  The directory size is
 * chosen at creation based on the initial number of elements, so even though
 * we support allocating more elements later, performance will suffer if the
 * table grows much beyond the initial size.  (Currently, shared memory hash
 * tables are only created by ShmemRequestHash()/ShmemInitHash() though, which
 * doesn't support growing at all.)
 */
const HASH_SEGSIZE: c_int = 256;
const HASH_SEGSIZE_SHIFT: c_int = 8; /* must be log2(HASH_SEGSIZE) */
const DEF_DIRSIZE: c_int = 256;

/* Number of freelists to be used for a partitioned hash table. */
const NUM_FREELISTS: c_int = 32;

/* A hash bucket is a linked list of HASHELEMENTs */
#[allow(clippy::upper_case_acronyms)] /* the C's name */
type HASHBUCKET = *mut HASHELEMENT;

/* A hash segment is an array of bucket headers */
#[allow(clippy::upper_case_acronyms)] /* the C's name */
type HASHSEGMENT = *mut HASHBUCKET;

/*
 * Per-freelist data.
 *
 * In a partitioned hash table, each freelist is associated with a specific
 * set of hashcodes, as determined by the FREELIST_IDX() macro below.
 * nentries tracks the number of live hashtable entries having those hashcodes
 * (NOT the number of entries in the freelist, as you might expect).
 *
 * The coverage of a freelist might be more or less than one partition, so it
 * needs its own lock rather than relying on caller locking.  Relying on that
 * wouldn't work even if the coverage was the same, because of the occasional
 * need to "borrow" entries from another freelist; see get_hash_entry().
 *
 * Using an array of FreeListData instead of separate arrays of mutexes,
 * nentries and freeLists helps to reduce sharing of cache lines between
 * different mutexes.
 */
#[repr(C)]
struct FreeListData {
    mutex: slock_t,             /* spinlock for this freelist */
    nentries: int64,            /* number of entries in associated buckets */
    freeList: *mut HASHELEMENT, /* chain of free elements */
}

/*
 * Header structure for a hash table --- contains all changeable info
 *
 * In a shared-memory hash table, the HASHHDR is in shared memory, while
 * each backend has a local HTAB struct.  For a non-shared table, there isn't
 * any functional difference between HASHHDR and HTAB, but we separate them
 * anyway to share code between shared and non-shared tables.
 *
 * utils/hsearch.h declares HASHHDR (and HTAB, below) as incomplete types,
 * which the bindings carry as opaque structs, pg_sys::HASHHDR and
 * pg_sys::HTAB.  The definitions here are types of their own, which shadow
 * the opaque ones in this file; the exported functions take and return the
 * pg_sys types, as their declarations say, and convert the pointer once on
 * entry.
 */
#[allow(clippy::upper_case_acronyms)] /* the C's name */
#[repr(C)]
struct HASHHDR {
    /*
     * The freelist can become a point of contention in high-concurrency hash
     * tables, so we use an array of freelists, each with its own mutex and
     * nentries count, instead of just a single one.  Although the freelists
     * normally operate independently, we will scavenge entries from freelists
     * other than a hashcode's default freelist when necessary.
     *
     * If the hash table is not partitioned, only freeList[0] is used and its
     * spinlock is not used at all; callers' locking is assumed sufficient.
     */
    freeList: [FreeListData; NUM_FREELISTS as usize],

    /* These fields can change, but not in a partitioned table */
    /* Also, dsize can't change in a shared table, even if unpartitioned */
    dsize: int64,       /* directory size */
    nsegs: int64,       /* number of allocated segments (<= dsize) */
    max_bucket: uint32, /* ID of maximum bucket in use */
    high_mask: uint32,  /* mask to modulo into entire table */
    low_mask: uint32,   /* mask to modulo into lower half of table */

    /* These fields are fixed at hashtable creation */
    keysize: Size,         /* hash key length in bytes */
    entrysize: Size,       /* total user element size in bytes */
    num_partitions: int64, /* # partitions (must be power of 2), or 0 */
    max_dsize: int64,      /* 'dsize' limit if directory is fixed size */
    nelem_alloc: c_int,    /* number of entries to allocate at once */
    isfixed: bool,         /* if true, don't enlarge */

    /* Current directory.  In shared tables, this doesn't change */
    dir: *mut HASHSEGMENT,

    /*
     * Count statistics here.  NB: stats code doesn't bother with mutex, so
     * counts could be corrupted a bit in a partitioned table.
     */
    #[cfg(HASH_STATISTICS)]
    accesses: uint64,
    #[cfg(HASH_STATISTICS)]
    collisions: uint64,
    #[cfg(HASH_STATISTICS)]
    expansions: uint64,
}

/* #define IS_PARTITIONED(hctl)  ((hctl)->num_partitions != 0) */
#[inline(always)]
unsafe fn IS_PARTITIONED(hctl: *mut HASHHDR) -> bool {
    (*hctl).num_partitions != 0
}

/*
 * #define FREELIST_IDX(hctl, hashcode) \
 *	(IS_PARTITIONED(hctl) ? (hashcode) % NUM_FREELISTS : 0)
 *
 * Every hashcode is a uint32, so the expression is a uint32: NUM_FREELISTS
 * is converted for the %, and the 0 for the conditional.
 */
#[inline(always)]
unsafe fn FREELIST_IDX(hctl: *mut HASHHDR, hashcode: uint32) -> uint32 {
    if IS_PARTITIONED(hctl) {
        hashcode % NUM_FREELISTS as uint32
    } else {
        0
    }
}

/*
 * Top control structure for a hashtable --- in a shared table, each backend
 * has its own copy (OK since no fields change at runtime)
 */
#[allow(clippy::upper_case_acronyms)] /* the C's name */
#[repr(C)]
struct HTAB {
    hctl: *mut HASHHDR,      /* => shared control information */
    dir: *mut HASHSEGMENT,   /* directory of segment starts */
    hash: HashValueFunc,     /* hash function */
    match_: HashCompareFunc, /* key comparison function */
    keycopy: HashCopyFunc,   /* key copying function */
    alloc: HashAllocFunc,    /* memory allocator */
    alloc_arg: *mut c_void,  /* opaque argument passed to allocator */
    hcxt: MemoryContext,     /* memory context if default allocator used */
    tabname: *mut c_char,    /* table name (for error messages) */
    isshared: bool,          /* true if table is in shared memory */

    /* freezing a shared table isn't allowed, so we can keep state here */
    frozen: bool, /* true = no more inserts allowed */

    /* We keep local copies of these fixed values to reduce contention */
    keysize: Size, /* hash key length in bytes */

    /*
     * In a USE_VALGRIND build, non-shared hashtables keep an slist chain of
     * all the element blocks they have allocated.  This pacifies Valgrind,
     * which would otherwise often claim that the element blocks are "possibly
     * lost" for lack of any non-interior pointers to their starts.
     */
    #[cfg(USE_VALGRIND)]
    element_blocks: slist_head,
}

/*
 * Key (also entry) part of a HASHELEMENT
 *
 * #define ELEMENTKEY(helem)  (((char *)(helem)) + MAXALIGN(sizeof(HASHELEMENT)))
 */
#[inline(always)]
unsafe fn ELEMENTKEY(helem: *mut HASHELEMENT) -> *mut c_char {
    (helem as *mut c_char).wrapping_add(MAXALIGN(size_of::<HASHELEMENT>()))
}

/*
 * Obtain element pointer given pointer to key
 *
 * #define ELEMENT_FROM_KEY(key)  \
 *	((HASHELEMENT *) (((char *) (key)) - MAXALIGN(sizeof(HASHELEMENT))))
 */
#[inline(always)]
unsafe fn ELEMENT_FROM_KEY(key: *mut c_void) -> *mut HASHELEMENT {
    ((key as *mut c_char).wrapping_sub(MAXALIGN(size_of::<HASHELEMENT>()))) as *mut HASHELEMENT
}

/*
 * Fast MOD arithmetic, assuming that y is a power of 2 !
 *
 * #define MOD(x,y)			   ((x) & ((y)-1))
 *
 * The C applies it to a uint32 bucket number and to an int64 one, with y
 * the int HASH_SEGSIZE; the callers convert y to x's type, which is the type
 * the C expression has at each.
 */
#[inline(always)]
fn MOD<T: BitAnd<Output = T> + Sub<Output = T> + From<u8>>(x: T, y: T) -> T {
    x & (y - T::from(1))
}

/*
 * Private function prototypes
 */
/*
 * (DynaHashAlloc and string_compare are stored in an HTAB as callbacks, so
 * they have the C ABI; the other static functions are plain Rust.)
 */

/*
 * memory allocation support
 */
/* its address is compared: a section of its own (port/RULES.md, section 3) */
#[unsafe(link_section = pg_sys::fn_address_section!("dhalloc"))]
unsafe extern "C" fn DynaHashAlloc(size: Size, alloc_arg: *mut c_void) -> *mut c_void {
    let hcxt: MemoryContext = alloc_arg as MemoryContext;

    Assert!(MemoryContextIsValid(hcxt));
    MemoryContextAllocExtended(hcxt, size, MCXT_ALLOC_NO_OOM)
}

/*
 * HashCompareFunc for string keys
 *
 * Because we copy keys with strlcpy(), they will be truncated at keysize-1
 * bytes, so we can only compare that many ... hence strncmp is almost but
 * not quite the right thing.
 */
unsafe extern "C" fn string_compare(
    key1: *const c_char,
    key2: *const c_char,
    keysize: Size,
) -> c_int {
    strncmp(key1, key2, keysize.wrapping_sub(1))
}

/************************** CREATE ROUTINES **********************/

/*
 * hash_create -- create a new dynamic hash table
 *
 *	tabname: a name for the table (for debugging purposes)
 *	nelem: maximum number of elements expected
 *	*info: additional table parameters, as indicated by flags
 *	flags: bitmask indicating which parameters to take from *info
 *
 * The flags value *must* include HASH_ELEM.  (Formerly, this was nominally
 * optional, but the default keysize and entrysize values were useless.)
 * The flags value must also include exactly one of HASH_STRINGS, HASH_BLOBS,
 * or HASH_FUNCTION, to define the key hashing semantics (C strings,
 * binary blobs, or custom, respectively).  Callers specifying a custom
 * hash function will likely also want to use HASH_COMPARE, and perhaps
 * also HASH_KEYCOPY, to control key comparison and copying.
 * Another often-used flag is HASH_CONTEXT, to allocate the hash table
 * under info->hcxt rather than under TopMemoryContext; the default
 * behavior is only suitable for session-lifespan hash tables.
 * Other flags bits are special-purpose and seldom used, except for those
 * associated with shared-memory hash tables, for which see
 * ShmemRequestHash().
 *
 * Fields in *info are read only when the associated flags bit is set.
 * It is not necessary to initialize other fields of *info.
 * Neither tabname nor *info need persist after the hash_create() call.
 *
 * Note: It is deprecated for callers of hash_create() to explicitly specify
 * string_hash, tag_hash, uint32_hash, or oid_hash.  Just set HASH_STRINGS or
 * HASH_BLOBS.  Use HASH_FUNCTION only when you want something other than
 * one of these.
 *
 * Note: for a shared-memory hashtable, nelem needs to be a pretty good
 * estimate, since we can't expand the table on the fly.  But an unshared
 * hashtable can be expanded on-the-fly, so it's better for nelem to be
 * on the small side and let the table grow if it's exceeded.  An overly
 * large nelem will penalize hash_seq_search speed without buying much.
 */
#[unsafe(no_mangle)]
#[allow(unpredictable_function_pointer_comparisons)]
pub unsafe extern "C" fn hash_create(
    tabname: *const c_char,
    nelem: int64,
    info: *const HASHCTL,
    flags: c_int,
) -> *mut pg_sys::HTAB {
    pg_func!(hash_create);
    let hashp: *mut HTAB;
    let hctl: *mut HASHHDR;
    let mut hcxt: MemoryContext;

    /*
     * Hash tables now allocate space for key and data, but you have to say
     * how much space to allocate.
     */
    Assert!((flags & HASH_ELEM) != 0);
    Assert!((*info).keysize > 0);
    Assert!((*info).entrysize >= (*info).keysize);

    /*
     * For shared hash tables, we have a local hash header (HTAB struct) that
     * we allocate in TopMemoryContext; all else is in shared memory.
     *
     * For non-shared hash tables, everything including the hash header is in
     * a memory context created specially for the hash table --- this makes
     * hash_destroy very simple.  The memory context is made a child of either
     * a context specified by the caller, or TopMemoryContext if nothing is
     * specified.
     *
     * Note that HASH_ALLOC had better be set as well.
     */
    if (flags & HASH_SHARED_MEM) != 0 {
        /* Set up to allocate the hash header */
        hcxt = TopMemoryContext;
    } else {
        /* Create the hash table's private memory context */
        if (flags & HASH_CONTEXT) != 0 {
            hcxt = (*info).hcxt;
        } else {
            hcxt = TopMemoryContext;
        }
        hcxt = AllocSetContextCreate(
            hcxt,
            c"dynahash",
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
    }

    /* Initialize the hash header, plus a copy of the table name */
    hashp = MemoryContextAlloc(hcxt, size_of::<HTAB>() + strlen(tabname) + 1) as *mut HTAB;
    MemSet(hashp, 0, size_of::<HTAB>());

    (*hashp).tabname = hashp.add(1) as *mut c_char;
    strcpy((*hashp).tabname, tabname);

    /* If we have a private context, label it with hashtable's name */
    if (flags & HASH_SHARED_MEM) == 0 {
        MemoryContextSetIdentifier(hcxt, (*hashp).tabname);
    }

    /*
     * Select the appropriate hash function (see comments at head of file).
     */
    if (flags & HASH_FUNCTION) != 0 {
        Assert!((flags & (HASH_BLOBS | HASH_STRINGS)) == 0);
        (*hashp).hash = (*info).hash;
    } else if (flags & HASH_BLOBS) != 0 {
        Assert!((flags & HASH_STRINGS) == 0);
        /* We can optimize hashing for common key sizes */
        if (*info).keysize == size_of::<uint32>() {
            (*hashp).hash = Some(uint32_hash);
        } else {
            (*hashp).hash = Some(tag_hash);
        }
    } else {
        /*
         * string_hash used to be considered the default hash method, and in a
         * non-assert build it effectively still is.  But we now consider it
         * an assertion error to not say HASH_STRINGS explicitly.  To help
         * catch mistaken usage of HASH_STRINGS, we also insist on a
         * reasonably long string length: if the keysize is only 4 or 8 bytes,
         * it's almost certainly an integer or pointer not a string.
         */
        Assert!((flags & HASH_STRINGS) != 0);
        Assert!((*info).keysize > 8);

        (*hashp).hash = Some(string_hash);
    }

    /*
     * If you don't specify a match function, it defaults to string_compare if
     * you used string_hash, and to memcmp otherwise.
     *
     * Note: explicitly specifying string_hash is deprecated, because this
     * might not work for callers in loadable modules on some platforms due to
     * referencing a trampoline instead of the string_hash function proper.
     * Specify HASH_STRINGS instead.
     */
    if (flags & HASH_COMPARE) != 0 {
        (*hashp).match_ = (*info).match_;
    } else if (*hashp).hash == Some(string_hash) {
        /* (HashCompareFunc) string_compare */
        (*hashp).match_ = Some(core::mem::transmute::<
            unsafe extern "C" fn(*const c_char, *const c_char, Size) -> c_int,
            unsafe extern "C" fn(*const c_void, *const c_void, Size) -> c_int,
        >(string_compare));
    } else {
        (*hashp).match_ = Some(memcmp);
    }

    /*
     * Similarly, the key-copying function defaults to strlcpy or memcpy.
     */
    if (flags & HASH_KEYCOPY) != 0 {
        (*hashp).keycopy = (*info).keycopy;
    } else if (*hashp).hash == Some(string_hash) {
        /*
         * The signature of keycopy is meant for memcpy(), which returns
         * void*, but strlcpy() returns size_t.  Since we never use the return
         * value of keycopy, and size_t is pretty much always the same size as
         * void *, this should be safe.  The extra cast in the middle is to
         * avoid warnings from -Wcast-function-type.
         */
        /*
         * (HashCopyFunc) (pg_funcptr_t) strlcpy.  The size type of strlcpy()
         * is the C library's where it has one (unsigned long on macOS) and
         * size_t where src/port supplies it, so it is left to inference.
         */
        (*hashp).keycopy = Some(core::mem::transmute::<
            unsafe extern "C" fn(*mut c_char, *const c_char, _) -> _,
            unsafe extern "C" fn(*mut c_void, *const c_void, Size) -> *mut c_void,
        >(strlcpy as unsafe extern "C" fn(_, _, _) -> _));
    } else {
        (*hashp).keycopy = Some(memcpy);
    }

    /* And select the entry allocation function, too. */
    if (flags & HASH_ALLOC) != 0 {
        (*hashp).alloc = (*info).alloc;
        (*hashp).alloc_arg = (*info).alloc_arg;
    } else {
        (*hashp).alloc = Some(DynaHashAlloc);
        (*hashp).alloc_arg = hcxt as *mut c_void;
    }

    if (flags & HASH_SHARED_MEM) != 0 {
        (*hashp).hcxt = null_mut();
        (*hashp).isshared = true;

        /* hash table already exists, we're just attaching to it */
        if (flags & HASH_ATTACH) != 0 {
            let info_hctl: *mut HASHHDR = (*info).hctl as *mut HASHHDR;

            /* Caller must pass the pointer to the shared header */
            Assert!(!info_hctl.is_null());
            (*hashp).hctl = info_hctl;

            /* make local copies of some heavily-used values */
            (*hashp).dir = (*info_hctl).dir;
            (*hashp).keysize = (*info_hctl).keysize;

            return hashp as *mut pg_sys::HTAB;
        }
    } else {
        /* setup hash table defaults */
        (*hashp).hctl = null_mut();
        (*hashp).dir = null_mut();
        (*hashp).hcxt = hcxt;
        (*hashp).isshared = false;
    }

    /*
     * Allocate the header structure.
     *
     * XXX: In case of a shared memory hash table, other processes need the
     * pointer to the header to re-find the hash table.  There is currently no
     * explicit way to pass it back from here, the caller relies on the fact
     * that this is the first allocation made with the alloc function.  That's
     * a little ugly, but works for now.
     */
    (*hashp).hctl =
        (*hashp).alloc.unwrap_unchecked()(size_of::<HASHHDR>(), (*hashp).alloc_arg) as *mut HASHHDR;
    if (*hashp).hctl.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of memory")
        );
    }

    (*hashp).frozen = false;

    hdefault(hashp);

    hctl = (*hashp).hctl;

    if (flags & HASH_PARTITION) != 0 {
        /* Doesn't make sense to partition a local hash table */
        Assert!((flags & HASH_SHARED_MEM) != 0);

        /*
         * The number of partitions had better be a power of 2. Also, it must
         * be less than INT_MAX (see init_htab()), so call the int version of
         * next_pow2.
         */
        Assert!((*info).num_partitions == next_pow2_int((*info).num_partitions) as int64);

        (*hctl).num_partitions = (*info).num_partitions;
    }

    /* remember the entry sizes, too */
    (*hctl).keysize = (*info).keysize;
    (*hctl).entrysize = (*info).entrysize;

    /* make local copies of heavily-used constant fields */
    (*hashp).keysize = (*hctl).keysize;

    /* Build the hash directory structure */
    if !init_htab(hashp, nelem) {
        elog!(
            ERROR,
            "failed to initialize hash table \"%s\"",
            (*hashp).tabname
        );
    }

    /*
     * For a shared hash table, preallocate the requested number of elements.
     * This reduces problems with run-time out-of-shared-memory conditions.
     *
     * For a non-shared hash table, preallocate the requested number of
     * elements if it's less than our chosen nelem_alloc.  This avoids wasting
     * space if the caller correctly estimates a small table size.
     */
    if (flags & HASH_SHARED_MEM) != 0 || nelem < (*hctl).nelem_alloc as int64 {
        let mut i: c_int;
        let freelist_partitions: c_int;
        let mut nelem_alloc: c_int;
        let nelem_alloc_first: c_int;

        /*
         * If hash table is partitioned, give each freelist an equal share of
         * the initial allocation.  Otherwise only freeList[0] is used.
         */
        if IS_PARTITIONED((*hashp).hctl) {
            freelist_partitions = NUM_FREELISTS;
        } else {
            freelist_partitions = 1;
        }

        /* the int64 quotient is converted to int */
        nelem_alloc = (nelem / freelist_partitions as int64) as c_int;
        if nelem_alloc <= 0 {
            nelem_alloc = 1;
        }

        /*
         * Make sure we'll allocate all the requested elements; freeList[0]
         * gets the excess if the request isn't divisible by NUM_FREELISTS.
         */
        if (nelem_alloc.wrapping_mul(freelist_partitions) as int64) < nelem {
            nelem_alloc_first = nelem
                .wrapping_sub(nelem_alloc.wrapping_mul(freelist_partitions - 1) as int64)
                as c_int;
        } else {
            nelem_alloc_first = nelem_alloc;
        }

        i = 0;
        while i < freelist_partitions {
            let temp: c_int = if i == 0 {
                nelem_alloc_first
            } else {
                nelem_alloc
            };

            if !element_alloc(hashp, temp, i) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OUT_OF_MEMORY),
                    errmsg!("out of memory")
                );
            }
            i += 1;
        }
    }

    /* Set isfixed if requested, but not till after we build initial entries */
    if (flags & HASH_FIXED_SIZE) != 0 {
        (*hctl).isfixed = true;
    }

    hashp as *mut pg_sys::HTAB
}

/*
 * Set default HASHHDR parameters.
 */
unsafe fn hdefault(hashp: *mut HTAB) {
    let hctl: *mut HASHHDR = (*hashp).hctl;

    MemSet(hctl, 0, size_of::<HASHHDR>());

    (*hctl).num_partitions = 0; /* not partitioned */

    /* table has no fixed maximum size */
    (*hctl).max_dsize = NO_MAX_DSIZE as int64;

    (*hctl).isfixed = false; /* can be enlarged */

    #[cfg(HASH_STATISTICS)]
    {
        (*hctl).expansions = 0;
        (*hctl).collisions = (*hctl).expansions;
        (*hctl).accesses = (*hctl).collisions;
    }
}

/*
 * Given the user-specified entry size, choose nelem_alloc, ie, how many
 * elements to add to the hash table when we need more.
 */
fn choose_nelem_alloc(entrysize: Size) -> c_int {
    let mut nelem_alloc: c_int;
    let elementSize: Size;
    let mut allocSize: Size;

    /* Each element has a HASHELEMENT header plus user data. */
    /* NB: this had better match element_alloc() */
    elementSize = MAXALIGN(size_of::<HASHELEMENT>()).wrapping_add(MAXALIGN(entrysize));

    /*
     * The idea here is to choose nelem_alloc at least 32, but round up so
     * that the allocation request will be a power of 2 or just less. This
     * makes little difference for hash tables in shared memory, but for hash
     * tables managed by palloc, the allocation request will be rounded up to
     * a power of 2 anyway.  If we fail to take this into account, we'll waste
     * as much as half the allocated space.
     */
    allocSize = 32 * 4; /* assume elementSize at least 8 */
    loop {
        allocSize <<= 1;
        /* the Size quotient is converted to int */
        nelem_alloc = (allocSize / elementSize) as c_int;
        if nelem_alloc >= 32 {
            break;
        }
    }

    nelem_alloc
}

/*
 * Compute derived fields of hctl and build the initial directory/segment
 * arrays
 */
unsafe fn init_htab(hashp: *mut HTAB, nelem: int64) -> bool {
    let hctl: *mut HASHHDR = (*hashp).hctl;
    let mut segp: *mut HASHSEGMENT;
    let mut nbuckets: c_int;
    let mut nsegs: c_int;
    let mut i: c_int;

    /*
     * initialize mutexes if it's a partitioned table
     */
    if IS_PARTITIONED(hctl) {
        i = 0;
        while i < NUM_FREELISTS {
            SpinLockInit(&raw mut (*hctl).freeList[i as usize].mutex);
            i += 1;
        }
    }

    /*
     * Allocate space for the next greater power of two number of buckets,
     * assuming a desired maximum load factor of 1.
     */
    nbuckets = next_pow2_int(nelem);

    /*
     * In a partitioned table, nbuckets must be at least equal to
     * num_partitions; were it less, keys with apparently different partition
     * numbers would map to the same bucket, breaking partition independence.
     * (Normally nbuckets will be much bigger; this is just a safety check.)
     */
    while (nbuckets as int64) < (*hctl).num_partitions {
        nbuckets = nbuckets.wrapping_shl(1);
    }

    /* hctl->max_bucket = hctl->low_mask = nbuckets - 1; */
    (*hctl).low_mask = nbuckets.wrapping_sub(1) as uint32;
    (*hctl).max_bucket = (*hctl).low_mask;
    /*
     * The int shift overflows for the largest nbuckets, 2^30; the C is
     * compiled with -fwrapv, and the wrapped value minus one is INT_MAX.
     */
    (*hctl).high_mask = nbuckets.wrapping_shl(1).wrapping_sub(1) as uint32;

    /*
     * Figure number of directory segments needed, round up to a power of 2
     */
    nsegs = (nbuckets.wrapping_sub(1)) / HASH_SEGSIZE + 1;
    nsegs = next_pow2_int(nsegs as int64);

    /*
     * Make sure directory is big enough.
     */
    (*hctl).dsize = Max(DEF_DIRSIZE, nsegs) as int64;

    /* SHM hash tables have a fixed directory. */
    if (*hashp).isshared {
        (*hctl).max_dsize = (*hctl).dsize;
    }

    /* Allocate a directory */
    (*hctl).dir = (*hashp).alloc.unwrap_unchecked()(
        ((*hctl).dsize as Size).wrapping_mul(size_of::<HASHSEGMENT>()),
        (*hashp).alloc_arg,
    ) as *mut HASHSEGMENT;
    if (*hctl).dir.is_null() {
        return false;
    }
    (*hashp).dir = (*hctl).dir;

    /* Allocate initial segments */
    segp = (*hashp).dir;
    while (*hctl).nsegs < nsegs as int64 {
        *segp = seg_alloc(hashp);
        if (*segp).is_null() {
            return false;
        }
        (*hctl).nsegs += 1;
        segp = segp.add(1);
    }

    /* Choose number of entries to allocate at a time */
    (*hctl).nelem_alloc = choose_nelem_alloc((*hctl).entrysize);

    true
}

/*
 * Estimate the space needed for a hashtable containing the given number
 * of entries of given size.
 * NOTE: this is used to estimate the footprint of hashtables in shared
 * memory; therefore it does not count HTAB which is in local memory.
 * NB: assumes that all hash structure parameters have default values!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_estimate_size(num_entries: int64, entrysize: Size) -> Size {
    let mut size: Size;
    let nBuckets: int64;
    let nSegments: int64;
    let nDirEntries: int64;
    let nElementAllocs: int64;
    let elementSize: int64;
    let elementAllocCnt: int64;

    /* estimate number of buckets wanted */
    nBuckets = next_pow2_int64(num_entries);
    /* # of segments needed for nBuckets */
    nSegments = next_pow2_int64(nBuckets.wrapping_sub(1) / HASH_SEGSIZE as int64 + 1);
    /* directory entries */
    nDirEntries = Max(DEF_DIRSIZE as int64, nSegments);

    /* fixed control info */
    size = MAXALIGN(size_of::<HASHHDR>()); /* but not HTAB, per above */
    /* directory */
    size = add_size(
        size,
        mul_size(nDirEntries as Size, size_of::<HASHSEGMENT>()),
    );
    /* segments */
    size = add_size(
        size,
        mul_size(
            nSegments as Size,
            MAXALIGN(HASH_SEGSIZE as usize * size_of::<HASHBUCKET>()),
        ),
    );
    /* elements --- allocated in groups of choose_nelem_alloc() entries */
    elementAllocCnt = choose_nelem_alloc(entrysize) as int64;
    nElementAllocs = num_entries.wrapping_sub(1) / elementAllocCnt + 1;
    /* the Size sum is converted to int64 */
    elementSize = MAXALIGN(size_of::<HASHELEMENT>()).wrapping_add(MAXALIGN(entrysize)) as int64;
    size = add_size(
        size,
        mul_size(
            nElementAllocs as Size,
            mul_size(elementAllocCnt as Size, elementSize as Size),
        ),
    );

    size
}

/********************** DESTROY ROUTINES ************************/

#[unsafe(no_mangle)]
#[allow(unpredictable_function_pointer_comparisons)]
pub unsafe extern "C" fn hash_destroy(hashp: *mut pg_sys::HTAB) {
    let hashp: *mut HTAB = hashp as *mut HTAB;

    if !hashp.is_null() {
        /* allocation method must be one we know how to free, too */
        Assert!((*hashp).alloc == Some(DynaHashAlloc));
        /* so this hashtable must have its own context */
        Assert!(!(*hashp).hcxt.is_null());

        hash_stats(c"hash_destroy".as_ptr(), hashp as *mut pg_sys::HTAB);

        /*
         * Free everything by destroying the hash table's memory context.
         */
        MemoryContextDelete((*hashp).hcxt);
    }
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn hash_stats(caller: *const c_char, hashp: *mut pg_sys::HTAB) {
    #[cfg(HASH_STATISTICS)]
    {
        pg_func!(hash_stats);
        let hashp: *mut HTAB = hashp as *mut HTAB;
        let hctl: *mut HASHHDR = (*hashp).hctl;

        elog!(
            DEBUG4,
            "hash_stats:  Caller: %s  Table Name: \"%s\"  Accesses: %llu  Collisions: %llu  Expansions: %llu  Entries: %lld  Key Size: %zu  Max Bucket: %u  Segment Count: %lld",
            if !caller.is_null() {
                caller
            } else {
                c"(unknown)".as_ptr()
            },
            (*hashp).tabname,
            (*hctl).accesses,
            (*hctl).collisions,
            (*hctl).expansions,
            hash_get_num_entries(hashp as *mut pg_sys::HTAB),
            (*hctl).keysize,
            (*hctl).max_bucket,
            (*hctl).nsegs
        );
    }
}

/*******************************SEARCH ROUTINES *****************************/

/*
 * get_hash_value -- exported routine to calculate a key's hash value
 *
 * We export this because for partitioned tables, callers need to compute
 * the partition number (from the low-order bits of the hash value) before
 * searching.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_hash_value(hashp: *mut pg_sys::HTAB, keyPtr: *const c_void) -> uint32 {
    let hashp: *mut HTAB = hashp as *mut HTAB;

    (*hashp).hash.unwrap_unchecked()(keyPtr, (*hashp).keysize)
}

/* Convert a hash value to a bucket number */
#[inline]
unsafe fn calc_bucket(hctl: *mut HASHHDR, hash_val: uint32) -> uint32 {
    let mut bucket: uint32;

    bucket = hash_val & (*hctl).high_mask;
    if bucket > (*hctl).max_bucket {
        bucket &= (*hctl).low_mask;
    }

    bucket
}

/*
 * hash_search -- look up key in table and perform action
 * hash_search_with_hash_value -- same, with key's hash value already computed
 *
 * action is one of:
 *		HASH_FIND: look up key in table
 *		HASH_ENTER: look up key in table, creating entry if not present
 *		HASH_ENTER_NULL: same, but return NULL if out of memory
 *		HASH_REMOVE: look up key in table, remove entry if present
 *
 * Return value is a pointer to the element found/entered/removed if any,
 * or NULL if no match was found.  (NB: in the case of the REMOVE action,
 * the result is a dangling pointer that shouldn't be dereferenced!)
 *
 * HASH_ENTER will normally ereport a generic "out of memory" error if
 * it is unable to create a new entry.  The HASH_ENTER_NULL operation is
 * the same except it will return NULL if out of memory.
 *
 * If foundPtr isn't NULL, then *foundPtr is set true if we found an
 * existing entry in the table, false otherwise.  This is needed in the
 * HASH_ENTER case, but is redundant with the return value otherwise.
 *
 * For hash_search_with_hash_value, the hashvalue parameter must have been
 * calculated with get_hash_value().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_search(
    hashp: *mut pg_sys::HTAB,
    keyPtr: *const c_void,
    action: HASHACTION,
    foundPtr: *mut bool,
) -> *mut c_void {
    hash_search_with_hash_value(
        hashp,
        keyPtr,
        (*(hashp as *mut HTAB)).hash.unwrap_unchecked()(keyPtr, (*(hashp as *mut HTAB)).keysize),
        action,
        foundPtr,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_search_with_hash_value(
    hashp: *mut pg_sys::HTAB,
    keyPtr: *const c_void,
    hashvalue: uint32,
    action: HASHACTION,
    foundPtr: *mut bool,
) -> *mut c_void {
    hash_search_impl(hashp, keyPtr, hashvalue, action, foundPtr, false)
}

/*
 * PERF: hash_search_with_hash_value() for a table whose keys are compared
 * with memcmp() and copied with memcpy(), that is one created with
 * HASH_BLOBS, or HASH_ELEM alone with a hash function other than
 * string_hash, and without HASH_COMPARE or HASH_KEYCOPY; the caller vouches
 * for that.  Not in 19.0.  It does what hash_search_with_hash_value() does,
 * step by step, except that a key is compared by loads of its bytes, and
 * copied into a new entry, in the function itself rather than by calls
 * through hashp->match and hashp->keycopy: equal bytes are exactly what
 * memcmp() reports as 0, padding included, and the copy is the same bytes.
 * HASH_FIND, the commonest action, has a path of its own that sets up no
 * stack frame.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_rs_hash_search_blob(
    hashp: *mut pg_sys::HTAB,
    keyPtr: *const c_void,
    hashvalue: uint32,
    action: HASHACTION,
    foundPtr: *mut bool,
) -> *mut c_void {
    if action == HASH_FIND {
        match (*(hashp as *mut HTAB)).keysize {
            20 => return hash_find_blob::<20>(hashp, keyPtr, hashvalue, foundPtr),
            24 => return hash_find_blob::<24>(hashp, keyPtr, hashvalue, foundPtr),
            16 => return hash_find_blob::<16>(hashp, keyPtr, hashvalue, foundPtr),
            8 => return hash_find_blob::<8>(hashp, keyPtr, hashvalue, foundPtr),
            4 => return hash_find_blob::<4>(hashp, keyPtr, hashvalue, foundPtr),
            _ => {}
        }
    }
    hash_search_blob_other(hashp, keyPtr, hashvalue, action, foundPtr)
}

/* HASH_FIND of hash_search_with_hash_value() for keys of N bytes, N > 0 */
#[inline(always)]
unsafe fn hash_find_blob<const N: usize>(
    hashp: *mut pg_sys::HTAB,
    keyPtr: *const c_void,
    hashvalue: uint32,
    foundPtr: *mut bool,
) -> *mut c_void {
    let h: *mut HTAB = hashp as *mut HTAB;
    let hctl: *mut HASHHDR = (*h).hctl;
    let bucket: uint32 = calc_bucket(hctl, hashvalue);
    let segp: HASHSEGMENT = *(*h).dir.offset((bucket >> HASH_SEGSIZE_SHIFT) as isize);
    let mut currBucket: HASHBUCKET;

    #[cfg(HASH_STATISTICS)]
    {
        (*hctl).accesses = (*hctl).accesses.wrapping_add(1);
    }
    if unlikely(segp.is_null()) {
        hash_corrupted(h);
    }
    currBucket = *segp.offset(MOD(bucket, HASH_SEGSIZE as uint32) as isize);
    while !currBucket.is_null() {
        if (*currBucket).hashvalue == hashvalue
            && blob_equal(ELEMENTKEY(currBucket) as *const u8, keyPtr as *const u8, N)
        {
            break;
        }
        currBucket = (*currBucket).link;
        #[cfg(HASH_STATISTICS)]
        {
            (*hctl).collisions = (*hctl).collisions.wrapping_add(1);
        }
    }
    if !foundPtr.is_null() {
        *foundPtr = !currBucket.is_null();
    }
    if !currBucket.is_null() {
        return ELEMENTKEY(currBucket) as *mut c_void;
    }
    null_mut()
}

#[inline(never)]
unsafe fn hash_search_blob_other(
    hashp: *mut pg_sys::HTAB,
    keyPtr: *const c_void,
    hashvalue: uint32,
    action: HASHACTION,
    foundPtr: *mut bool,
) -> *mut c_void {
    hash_search_impl(hashp, keyPtr, hashvalue, action, foundPtr, true)
}

/*
 * PERF: the hash value dynahash stored in the entry whose key (and data) is
 * at entry, which is the value of the table's hash function for its key
 * when it was entered.  Not in 19.0.  A caller about to remove an entry it
 * holds can pass this to hash_search_with_hash_value() instead of hashing
 * the key again: the same value, so the same bucket and partition.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_rs_hash_entry_hashvalue(entry: *mut c_void) -> uint32 {
    (*ELEMENT_FROM_KEY(entry)).hashvalue
}

/*
 * memcmp(a, b, n) == 0, for the key sizes of the tables whose callers use
 * pg_rs_hash_search_blob() by loads of the bytes, else by memcmp().
 */
#[inline(always)]
unsafe fn blob_equal(a: *const u8, b: *const u8, n: Size) -> bool {
    #[inline(always)]
    unsafe fn w64(p: *const u8, off: usize) -> u64 {
        p.add(off).cast::<u64>().read_unaligned()
    }
    #[inline(always)]
    unsafe fn w32(p: *const u8, off: usize) -> u32 {
        p.add(off).cast::<u32>().read_unaligned()
    }
    match n {
        20 => {
            ((w64(a, 0) ^ w64(b, 0)) | (w64(a, 8) ^ w64(b, 8)) | ((w32(a, 16) ^ w32(b, 16)) as u64))
                == 0
        }
        24 => ((w64(a, 0) ^ w64(b, 0)) | (w64(a, 8) ^ w64(b, 8)) | (w64(a, 16) ^ w64(b, 16))) == 0,
        16 => ((w64(a, 0) ^ w64(b, 0)) | (w64(a, 8) ^ w64(b, 8))) == 0,
        8 => w64(a, 0) == w64(b, 0),
        4 => w32(a, 0) == w32(b, 0),
        _ => memcmp(a as *const c_void, b as *const c_void, n) == 0,
    }
}

#[inline(always)]
unsafe fn hash_search_impl(
    hashp: *mut pg_sys::HTAB,
    keyPtr: *const c_void,
    hashvalue: uint32,
    action: HASHACTION,
    foundPtr: *mut bool,
    blob: bool,
) -> *mut c_void {
    pg_func!(hash_search_with_hash_value);
    let hashp: *mut HTAB = hashp as *mut HTAB;
    let hctl: *mut HASHHDR = (*hashp).hctl;
    let freelist_idx: c_int = FREELIST_IDX(hctl, hashvalue) as c_int;
    let keysize: Size;
    let mut currBucket: HASHBUCKET;
    let mut prevBucketPtr: *mut HASHBUCKET = null_mut(); /* uninitialized in the C */
    let match_: HashCompareFunc;

    #[cfg(HASH_STATISTICS)]
    {
        (*hctl).accesses = (*hctl).accesses.wrapping_add(1);
    }

    /*
     * If inserting, check if it is time to split a bucket.
     *
     * NOTE: failure to expand table is not a fatal error, it just means we
     * have to run at higher fill factor than we wanted.  However, if we're
     * using the palloc allocator then it will throw error anyway on
     * out-of-memory, so we must do this before modifying the table.
     */
    if action == HASH_ENTER || action == HASH_ENTER_NULL {
        /*
         * Can't split if running in partitioned mode, nor if frozen, nor if
         * table is the subject of any active hash_seq_search scans.
         */
        if (*hctl).freeList[0].nentries > (*hctl).max_bucket as int64
            && !(*hctl).isfixed
            && !IS_PARTITIONED(hctl)
            && !(*hashp).frozen
            && !has_seq_scans(hashp)
        {
            let _ = expand_table(hashp);
        }
    }

    /*
     * Do the initial lookup
     */
    let _ = hash_initial_lookup(hashp, hashvalue, &raw mut prevBucketPtr);
    currBucket = *prevBucketPtr;

    /*
     * Follow collision chain looking for matching key
     */
    match_ = (*hashp).match_; /* save one fetch in inner loop */
    keysize = (*hashp).keysize; /* ditto */

    while !currBucket.is_null() {
        if (*currBucket).hashvalue == hashvalue
            && (if blob {
                blob_equal(
                    ELEMENTKEY(currBucket) as *const u8,
                    keyPtr as *const u8,
                    keysize,
                )
            } else {
                match_.unwrap_unchecked()(ELEMENTKEY(currBucket) as *const c_void, keyPtr, keysize)
                    == 0
            })
        {
            break;
        }
        prevBucketPtr = &raw mut (*currBucket).link;
        currBucket = *prevBucketPtr;
        #[cfg(HASH_STATISTICS)]
        {
            (*hctl).collisions = (*hctl).collisions.wrapping_add(1);
        }
    }

    if !foundPtr.is_null() {
        *foundPtr = !currBucket.is_null();
    }

    /*
     * OK, now what?
     */
    match action {
        HASH_FIND => {
            if !currBucket.is_null() {
                return ELEMENTKEY(currBucket) as *mut c_void;
            }
            return null_mut();
        }

        HASH_REMOVE => {
            if !currBucket.is_null() {
                /* if partitioned, must lock to touch nentries and freeList */
                if IS_PARTITIONED(hctl) {
                    SpinLockAcquire(&raw mut (*hctl).freeList[freelist_idx as usize].mutex);
                }

                /* delete the record from the appropriate nentries counter. */
                Assert!((*hctl).freeList[freelist_idx as usize].nentries > 0);
                (*hctl).freeList[freelist_idx as usize].nentries -= 1;

                /* remove record from hash bucket's chain. */
                *prevBucketPtr = (*currBucket).link;

                /* add the record to the appropriate freelist. */
                (*currBucket).link = (*hctl).freeList[freelist_idx as usize].freeList;
                (*hctl).freeList[freelist_idx as usize].freeList = currBucket;

                if IS_PARTITIONED(hctl) {
                    SpinLockRelease(&raw mut (*hctl).freeList[freelist_idx as usize].mutex);
                }

                /*
                 * better hope the caller is synchronizing access to this
                 * element, because someone else is going to reuse it the next
                 * time something is added to the table
                 */
                return ELEMENTKEY(currBucket) as *mut c_void;
            }
            return null_mut();
        }

        HASH_ENTER | HASH_ENTER_NULL => {
            /* Return existing element if found, else create one */
            if !currBucket.is_null() {
                return ELEMENTKEY(currBucket) as *mut c_void;
            }

            /* disallow inserts if frozen */
            if (*hashp).frozen {
                elog!(
                    ERROR,
                    "cannot insert into frozen hashtable \"%s\"",
                    (*hashp).tabname
                );
            }

            currBucket = get_hash_entry(hashp, freelist_idx);
            if currBucket.is_null() {
                /* out of memory */
                if action == HASH_ENTER_NULL {
                    return null_mut();
                }
                /* report a generic message */
                if (*hashp).isshared {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_OUT_OF_MEMORY),
                        errmsg!("out of shared memory")
                    );
                } else {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_OUT_OF_MEMORY),
                        errmsg!("out of memory")
                    );
                }
            }

            /* link into hashbucket chain */
            *prevBucketPtr = currBucket;
            (*currBucket).link = null_mut();

            /* copy key into record */
            (*currBucket).hashvalue = hashvalue;
            if blob {
                /* the table's keycopy is memcpy(): see pg_rs_hash_search_blob() */
                core::ptr::copy_nonoverlapping(
                    keyPtr as *const u8,
                    ELEMENTKEY(currBucket) as *mut u8,
                    keysize,
                );
            } else {
                (*hashp).keycopy.unwrap_unchecked()(
                    ELEMENTKEY(currBucket) as *mut c_void,
                    keyPtr,
                    keysize,
                );
            }

            /*
             * Caller is expected to fill the data field on return.  DO NOT
             * insert any code that could possibly throw error here, as doing
             * so would leave the table entry incomplete and hence corrupt the
             * caller's data structure.
             */

            return ELEMENTKEY(currBucket) as *mut c_void;
        }

        _ => {}
    }

    elog!(ERROR, "unrecognized hash action code: %d", action as c_int);
}

/*
 * hash_update_hash_key -- change the hash key of an existing table entry
 *
 * This is equivalent to removing the entry, making a new entry, and copying
 * over its data, except that the entry never goes to the table's freelist.
 * Therefore this cannot suffer an out-of-memory failure, even if there are
 * other processes operating in other partitions of the hashtable.
 *
 * Returns true if successful, false if the requested new hash key is already
 * present.  Throws error if the specified entry pointer isn't actually a
 * table member.
 *
 * NB: currently, there is no special case for old and new hash keys being
 * identical, which means we'll report false for that situation.  This is
 * preferable for existing uses.
 *
 * NB: for a partitioned hashtable, caller must hold lock on both relevant
 * partitions, if the new hash key would belong to a different partition.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_update_hash_key(
    hashp: *mut pg_sys::HTAB,
    existingEntry: *mut c_void,
    newKeyPtr: *const c_void,
) -> bool {
    pg_func!(hash_update_hash_key);
    let hashp: *mut HTAB = hashp as *mut HTAB;
    let existingElement: *mut HASHELEMENT = ELEMENT_FROM_KEY(existingEntry);
    let newhashvalue: uint32;
    let keysize: Size;
    let bucket: uint32;
    let newbucket: uint32;
    let mut currBucket: HASHBUCKET;
    let mut prevBucketPtr: *mut HASHBUCKET = null_mut(); /* uninitialized in the C */
    let oldPrevPtr: *mut HASHBUCKET;
    let match_: HashCompareFunc;

    #[cfg(HASH_STATISTICS)]
    let hctl: *mut HASHHDR = (*hashp).hctl;

    #[cfg(HASH_STATISTICS)]
    {
        (*hctl).accesses = (*hctl).accesses.wrapping_add(1);
    }

    /* disallow updates if frozen */
    if (*hashp).frozen {
        elog!(
            ERROR,
            "cannot update in frozen hashtable \"%s\"",
            (*hashp).tabname
        );
    }

    /*
     * Lookup the existing element using its saved hash value.  We need to do
     * this to be able to unlink it from its hash chain, but as a side benefit
     * we can verify the validity of the passed existingEntry pointer.
     */
    bucket = hash_initial_lookup(hashp, (*existingElement).hashvalue, &raw mut prevBucketPtr);
    currBucket = *prevBucketPtr;

    while !currBucket.is_null() {
        if currBucket == existingElement {
            break;
        }
        prevBucketPtr = &raw mut (*currBucket).link;
        currBucket = *prevBucketPtr;
    }

    if currBucket.is_null() {
        elog!(
            ERROR,
            "hash_update_hash_key argument is not in hashtable \"%s\"",
            (*hashp).tabname
        );
    }

    oldPrevPtr = prevBucketPtr;

    /*
     * Now perform the equivalent of a HASH_ENTER operation to locate the hash
     * chain we want to put the entry into.
     */
    newhashvalue = (*hashp).hash.unwrap_unchecked()(newKeyPtr, (*hashp).keysize);
    newbucket = hash_initial_lookup(hashp, newhashvalue, &raw mut prevBucketPtr);
    currBucket = *prevBucketPtr;

    /*
     * Follow collision chain looking for matching key
     */
    match_ = (*hashp).match_; /* save one fetch in inner loop */
    keysize = (*hashp).keysize; /* ditto */

    while !currBucket.is_null() {
        if (*currBucket).hashvalue == newhashvalue
            && match_.unwrap_unchecked()(
                ELEMENTKEY(currBucket) as *const c_void,
                newKeyPtr,
                keysize,
            ) == 0
        {
            break;
        }
        prevBucketPtr = &raw mut (*currBucket).link;
        currBucket = *prevBucketPtr;
        #[cfg(HASH_STATISTICS)]
        {
            (*hctl).collisions = (*hctl).collisions.wrapping_add(1);
        }
    }

    if !currBucket.is_null() {
        return false; /* collision with an existing entry */
    }

    currBucket = existingElement;

    /*
     * If old and new hash values belong to the same bucket, we need not
     * change any chain links, and indeed should not since this simplistic
     * update will corrupt the list if currBucket is the last element.  (We
     * cannot fall out earlier, however, since we need to scan the bucket to
     * check for duplicate keys.)
     */
    if bucket != newbucket {
        /* OK to remove record from old hash bucket's chain. */
        *oldPrevPtr = (*currBucket).link;

        /* link into new hashbucket chain */
        *prevBucketPtr = currBucket;
        (*currBucket).link = null_mut();
    }

    /* copy new key into record */
    (*currBucket).hashvalue = newhashvalue;
    (*hashp).keycopy.unwrap_unchecked()(ELEMENTKEY(currBucket) as *mut c_void, newKeyPtr, keysize);

    /* rest of record is untouched */

    true
}

/*
 * Allocate a new hashtable entry if possible; return NULL if out of memory.
 * (Or, if the underlying space allocator throws error for out-of-memory,
 * we won't return at all.)
 */
unsafe fn get_hash_entry(hashp: *mut HTAB, freelist_idx: c_int) -> HASHBUCKET {
    let hctl: *mut HASHHDR = (*hashp).hctl;
    let mut newElement: HASHBUCKET;

    loop {
        /* if partitioned, must lock to touch nentries and freeList */
        if IS_PARTITIONED(hctl) {
            SpinLockAcquire(&raw mut (*hctl).freeList[freelist_idx as usize].mutex);
        }

        /* try to get an entry from the freelist */
        newElement = (*hctl).freeList[freelist_idx as usize].freeList;

        if !newElement.is_null() {
            break;
        }

        if IS_PARTITIONED(hctl) {
            SpinLockRelease(&raw mut (*hctl).freeList[freelist_idx as usize].mutex);
        }

        /*
         * No free elements in this freelist.  In a partitioned table, there
         * might be entries in other freelists, but to reduce contention we
         * prefer to first try to get another chunk of buckets from the main
         * shmem allocator.  If that fails, though, we *MUST* root through all
         * the other freelists before giving up.  There are multiple callers
         * that assume that they can allocate every element in the initially
         * requested table size, or that deleting an element guarantees they
         * can insert a new element, even if shared memory is entirely full.
         * Failing because the needed element is in a different freelist is
         * not acceptable.
         */
        if !element_alloc(hashp, (*hctl).nelem_alloc, freelist_idx) {
            let mut borrow_from_idx: c_int;

            if !IS_PARTITIONED(hctl) {
                return null_mut(); /* out of memory */
            }

            /* try to borrow element from another freelist */
            borrow_from_idx = freelist_idx;
            loop {
                borrow_from_idx = (borrow_from_idx + 1) % NUM_FREELISTS;
                if borrow_from_idx == freelist_idx {
                    break; /* examined all freelists, fail */
                }

                SpinLockAcquire(&raw mut (*hctl).freeList[borrow_from_idx as usize].mutex);
                newElement = (*hctl).freeList[borrow_from_idx as usize].freeList;

                if !newElement.is_null() {
                    (*hctl).freeList[borrow_from_idx as usize].freeList = (*newElement).link;
                    SpinLockRelease(&raw mut (*hctl).freeList[borrow_from_idx as usize].mutex);

                    /* careful: count the new element in its proper freelist */
                    SpinLockAcquire(&raw mut (*hctl).freeList[freelist_idx as usize].mutex);
                    (*hctl).freeList[freelist_idx as usize].nentries += 1;
                    SpinLockRelease(&raw mut (*hctl).freeList[freelist_idx as usize].mutex);

                    return newElement;
                }

                SpinLockRelease(&raw mut (*hctl).freeList[borrow_from_idx as usize].mutex);
            }

            /* no elements available to borrow either, so out of memory */
            return null_mut();
        }
    }

    /* remove entry from freelist, bump nentries */
    (*hctl).freeList[freelist_idx as usize].freeList = (*newElement).link;
    (*hctl).freeList[freelist_idx as usize].nentries += 1;

    if IS_PARTITIONED(hctl) {
        SpinLockRelease(&raw mut (*hctl).freeList[freelist_idx as usize].mutex);
    }

    newElement
}

/*
 * hash_get_num_entries -- get the number of entries in a hashtable
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_get_num_entries(hashp: *mut pg_sys::HTAB) -> int64 {
    let hashp: *mut HTAB = hashp as *mut HTAB;
    let mut i: c_int;
    let mut sum: int64 = (*(*hashp).hctl).freeList[0].nentries;

    /*
     * We currently don't bother with acquiring the mutexes; it's only
     * sensible to call this function if you've got lock on all partitions of
     * the table.
     */
    if IS_PARTITIONED((*hashp).hctl) {
        i = 1;
        while i < NUM_FREELISTS {
            sum = sum.wrapping_add((*(*hashp).hctl).freeList[i as usize].nentries);
            i += 1;
        }
    }

    sum
}

/*
 * hash_seq_init/_search/_term
 *			Sequentially search through hash table and return
 *			all the elements one by one, return NULL when no more.
 *
 * hash_seq_term should be called if and only if the scan is abandoned before
 * completion; if hash_seq_search returns NULL then it has already done the
 * end-of-scan cleanup.
 *
 * NOTE: caller may delete the returned element before continuing the scan.
 * However, deleting any other element while the scan is in progress is
 * UNDEFINED (it might be the one that curIndex is pointing at!).  Also,
 * if elements are added to the table while the scan is in progress, it is
 * unspecified whether they will be visited by the scan or not.
 *
 * NOTE: it is possible to use hash_seq_init/hash_seq_search without any
 * worry about hash_seq_term cleanup, if the hashtable is first locked against
 * further insertions by calling hash_freeze.
 *
 * NOTE: to use this with a partitioned hashtable, caller had better hold
 * at least shared lock on all partitions of the table throughout the scan!
 * We can cope with insertions or deletions by our own backend, but *not*
 * with concurrent insertions or deletions by another.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_seq_init(status: *mut HASH_SEQ_STATUS, hashp: *mut pg_sys::HTAB) {
    (*status).hashp = hashp;
    let hashp: *mut HTAB = hashp as *mut HTAB;
    (*status).curBucket = 0;
    (*status).curEntry = null_mut();
    (*status).hasHashvalue = false;
    if !(*hashp).frozen {
        register_seq_scan(hashp);
    }
}

/*
 * Same as above but scan by the given hash value.
 * See also hash_seq_search().
 *
 * NOTE: the default hash function doesn't match syscache hash function.
 * Thus, if you're going to use this function in syscache callback, make sure
 * you're using custom hash function.  See relatt_cache_syshash()
 * for example.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_seq_init_with_hash_value(
    status: *mut HASH_SEQ_STATUS,
    hashp: *mut pg_sys::HTAB,
    hashvalue: uint32,
) {
    let mut bucketPtr: *mut HASHBUCKET = null_mut(); /* uninitialized in the C */

    hash_seq_init(status, hashp);

    (*status).hasHashvalue = true;
    (*status).hashvalue = hashvalue;

    (*status).curBucket = hash_initial_lookup(hashp as *mut HTAB, hashvalue, &raw mut bucketPtr);
    (*status).curEntry = *bucketPtr;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_seq_search(status: *mut HASH_SEQ_STATUS) -> *mut c_void {
    let hashp: *mut HTAB;
    let hctl: *mut HASHHDR;
    let max_bucket: uint32;
    let mut segment_num: int64;
    let mut segment_ndx: int64;
    let mut segp: HASHSEGMENT;
    let mut curBucket: uint32;
    let mut curElem: *mut HASHELEMENT;

    if (*status).hasHashvalue {
        /*
         * Scan entries only in the current bucket because only this bucket
         * can contain entries with the given hash value.
         */
        loop {
            curElem = (*status).curEntry;
            if curElem.is_null() {
                break;
            }
            (*status).curEntry = (*curElem).link;
            if (*status).hashvalue != (*curElem).hashvalue {
                continue;
            }
            return ELEMENTKEY(curElem) as *mut c_void;
        }

        hash_seq_term(status);
        return null_mut();
    }

    curElem = (*status).curEntry;
    if !curElem.is_null() {
        /* Continuing scan of curBucket... */
        (*status).curEntry = (*curElem).link;
        if (*status).curEntry.is_null() {
            /* end of this bucket */
            (*status).curBucket += 1;
        }
        return ELEMENTKEY(curElem) as *mut c_void;
    }

    /*
     * Search for next nonempty bucket starting at curBucket.
     */
    curBucket = (*status).curBucket;
    hashp = (*status).hashp as *mut HTAB;
    hctl = (*hashp).hctl;
    max_bucket = (*hctl).max_bucket;

    if curBucket > max_bucket {
        hash_seq_term(status);
        return null_mut(); /* search is done */
    }

    /*
     * first find the right segment in the table directory.
     */
    segment_num = (curBucket >> HASH_SEGSIZE_SHIFT) as int64;
    segment_ndx = MOD(curBucket, HASH_SEGSIZE as uint32) as int64;

    segp = *(*hashp).dir.offset(segment_num as isize);

    /*
     * Pick up the first item in this bucket's chain.  If chain is not empty
     * we can begin searching it.  Otherwise we have to advance to find the
     * next nonempty bucket.  We try to optimize that case since searching a
     * near-empty hashtable has to iterate this loop a lot.
     */
    loop {
        curElem = *segp.offset(segment_ndx as isize);
        if !curElem.is_null() {
            break;
        }
        /* empty bucket, advance to next */
        curBucket += 1;
        if curBucket > max_bucket {
            (*status).curBucket = curBucket;
            hash_seq_term(status);
            return null_mut(); /* search is done */
        }
        segment_ndx += 1;
        if segment_ndx >= HASH_SEGSIZE as int64 {
            segment_num += 1;
            segment_ndx = 0;
            segp = *(*hashp).dir.offset(segment_num as isize);
        }
    }

    /* Begin scan of curBucket... */
    (*status).curEntry = (*curElem).link;
    if (*status).curEntry.is_null() {
        /* end of this bucket */
        curBucket += 1;
    }
    (*status).curBucket = curBucket;
    ELEMENTKEY(curElem) as *mut c_void
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_seq_term(status: *mut HASH_SEQ_STATUS) {
    if !(*((*status).hashp as *mut HTAB)).frozen {
        deregister_seq_scan((*status).hashp as *mut HTAB);
    }
}

/*
 * hash_freeze
 *			Freeze a hashtable against future insertions (deletions are
 *			still allowed)
 *
 * The reason for doing this is that by preventing any more bucket splits,
 * we no longer need to worry about registering hash_seq_search scans,
 * and thus caller need not be careful about ensuring hash_seq_term gets
 * called at the right times.
 *
 * Multiple calls to hash_freeze() are allowed, but you can't freeze a table
 * with active scans (since hash_seq_term would then do the wrong thing).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_freeze(hashp: *mut pg_sys::HTAB) {
    pg_func!(hash_freeze);
    let hashp: *mut HTAB = hashp as *mut HTAB;

    if (*hashp).isshared {
        elog!(
            ERROR,
            "cannot freeze shared hashtable \"%s\"",
            (*hashp).tabname
        );
    }
    if !(*hashp).frozen && has_seq_scans(hashp) {
        elog!(
            ERROR,
            "cannot freeze hashtable \"%s\" because it has active scans",
            (*hashp).tabname
        );
    }
    (*hashp).frozen = true;
}

/********************************* UTILITIES ************************/

/*
 * Expand the table by adding one more hash bucket.
 */
unsafe fn expand_table(hashp: *mut HTAB) -> bool {
    let hctl: *mut HASHHDR = (*hashp).hctl;
    let old_seg: HASHSEGMENT;
    let new_seg: HASHSEGMENT;
    let old_bucket: int64;
    let new_bucket: int64;
    let new_segnum: int64;
    let new_segndx: int64;
    let old_segnum: int64;
    let old_segndx: int64;
    let mut oldlink: *mut HASHBUCKET;
    let mut newlink: *mut HASHBUCKET;
    let mut currElement: HASHBUCKET;
    let mut nextElement: HASHBUCKET;

    Assert!(!(*hctl).isfixed);
    Assert!(!IS_PARTITIONED(hctl));

    #[cfg(HASH_STATISTICS)]
    {
        (*hctl).expansions = (*hctl).expansions.wrapping_add(1);
    }

    /* the sum is a uint32, converted to int64 */
    new_bucket = (*hctl).max_bucket.wrapping_add(1) as int64;
    new_segnum = new_bucket >> HASH_SEGSIZE_SHIFT;
    new_segndx = MOD(new_bucket, HASH_SEGSIZE as int64);

    if new_segnum >= (*hctl).nsegs {
        /* Allocate new segment if necessary -- could fail if dir full */
        if new_segnum >= (*hctl).dsize {
            if !dir_realloc(hashp) {
                return false;
            }
        }
        *(*hashp).dir.offset(new_segnum as isize) = seg_alloc(hashp);
        if (*(*hashp).dir.offset(new_segnum as isize)).is_null() {
            return false;
        }
        (*hctl).nsegs += 1;
    }

    /* OK, we created a new bucket */
    (*hctl).max_bucket += 1;

    /*
     * *Before* changing masks, find old bucket corresponding to same hash
     * values; values in that bucket may need to be relocated to new bucket.
     * Note that new_bucket is certainly larger than low_mask at this point,
     * so we can skip the first step of the regular hash mask calc.
     */
    old_bucket = new_bucket & (*hctl).low_mask as int64;

    /*
     * If we crossed a power of 2, readjust masks.
     */
    if new_bucket as uint32 > (*hctl).high_mask {
        (*hctl).low_mask = (*hctl).high_mask;
        (*hctl).high_mask = new_bucket as uint32 | (*hctl).low_mask;
    }

    /*
     * Relocate records to the new bucket.  NOTE: because of the way the hash
     * masking is done in calc_bucket, only one old bucket can need to be
     * split at this point.  With a different way of reducing the hash value,
     * that might not be true!
     */
    old_segnum = old_bucket >> HASH_SEGSIZE_SHIFT;
    old_segndx = MOD(old_bucket, HASH_SEGSIZE as int64);

    old_seg = *(*hashp).dir.offset(old_segnum as isize);
    new_seg = *(*hashp).dir.offset(new_segnum as isize);

    oldlink = old_seg.offset(old_segndx as isize);
    newlink = new_seg.offset(new_segndx as isize);

    currElement = *oldlink;
    while !currElement.is_null() {
        nextElement = (*currElement).link;
        if calc_bucket(hctl, (*currElement).hashvalue) as int64 == old_bucket {
            *oldlink = currElement;
            oldlink = &raw mut (*currElement).link;
        } else {
            *newlink = currElement;
            newlink = &raw mut (*currElement).link;
        }
        currElement = nextElement;
    }
    /* don't forget to terminate the rebuilt hash chains... */
    *oldlink = null_mut();
    *newlink = null_mut();

    true
}

#[allow(unpredictable_function_pointer_comparisons)]
unsafe fn dir_realloc(hashp: *mut HTAB) -> bool {
    let p: *mut HASHSEGMENT;
    let old_p: *mut HASHSEGMENT;
    let new_dsize: int64;
    let old_dirsize: int64;
    let new_dirsize: int64;

    Assert!(!(*(*hashp).hctl).isfixed);
    if (*(*hashp).hctl).max_dsize != NO_MAX_DSIZE as int64 {
        return false;
    }

    /* Reallocate directory */
    new_dsize = (*(*hashp).hctl).dsize << 1;
    /* each int64 * size_t product is a size_t, converted to int64 */
    old_dirsize = ((*(*hashp).hctl).dsize as Size).wrapping_mul(size_of::<HASHSEGMENT>()) as int64;
    new_dirsize = (new_dsize as Size).wrapping_mul(size_of::<HASHSEGMENT>()) as int64;

    old_p = (*hashp).dir;
    p = (*hashp).alloc.unwrap_unchecked()(new_dirsize as Size, (*hashp).alloc_arg)
        as *mut HASHSEGMENT;

    if !p.is_null() {
        memcpy(
            p as *mut c_void,
            old_p as *const c_void,
            old_dirsize as Size,
        );
        MemSet(
            (p as *mut c_char).offset(old_dirsize as isize),
            0,
            (new_dirsize - old_dirsize) as Size,
        );
        (*(*hashp).hctl).dir = p;
        (*hashp).dir = p;
        (*(*hashp).hctl).dsize = new_dsize;

        /* XXX assume the allocator is palloc, so we know how to free */
        Assert!((*hashp).alloc == Some(DynaHashAlloc));
        pfree(old_p as *mut c_void);

        return true;
    }

    false
}

unsafe fn seg_alloc(hashp: *mut HTAB) -> HASHSEGMENT {
    let segp: HASHSEGMENT;

    Assert!(!(*(*hashp).hctl).isfixed);

    segp = (*hashp).alloc.unwrap_unchecked()(
        size_of::<HASHBUCKET>() * HASH_SEGSIZE as usize,
        (*hashp).alloc_arg,
    ) as HASHSEGMENT;

    if segp.is_null() {
        return null_mut();
    }

    MemSet(segp, 0, size_of::<HASHBUCKET>() * HASH_SEGSIZE as usize);

    segp
}

/*
 * allocate some new elements and link them into the indicated free list
 */
unsafe fn element_alloc(hashp: *mut HTAB, nelem: c_int, freelist_idx: c_int) -> bool {
    let hctl: *mut HASHHDR = (*hashp).hctl;
    let elementSize: Size;
    #[allow(unused_mut)]
    let mut requestSize: Size;
    let allocedBlock: *mut c_char;
    let firstElement: *mut HASHELEMENT;
    let mut tmpElement: *mut HASHELEMENT;
    let mut prevElement: *mut HASHELEMENT;
    let mut i: c_int;

    if (*hctl).isfixed {
        return false;
    }

    /* Each element has a HASHELEMENT header plus user data. */
    elementSize = MAXALIGN(size_of::<HASHELEMENT>()).wrapping_add(MAXALIGN((*hctl).entrysize));

    /* the int is converted to size_t for the product */
    requestSize = (nelem as Size).wrapping_mul(elementSize);

    /* Add space for slist_node list link if we need one. */
    #[cfg(USE_VALGRIND)]
    {
        if !(*hashp).isshared {
            requestSize = requestSize.wrapping_add(MAXALIGN(size_of::<slist_node>()));
        }
    }

    /* Allocate the memory. */
    allocedBlock =
        (*hashp).alloc.unwrap_unchecked()(requestSize, (*hashp).alloc_arg) as *mut c_char;

    if allocedBlock.is_null() {
        return false;
    }

    /*
     * If USE_VALGRIND, each allocated block of elements of a non-shared
     * hashtable is chained into a list, so that Valgrind won't think it's
     * been leaked.
     */
    #[cfg(USE_VALGRIND)]
    {
        if (*hashp).isshared {
            firstElement = allocedBlock as *mut HASHELEMENT;
        } else {
            slist_push_head(
                &raw mut (*hashp).element_blocks,
                allocedBlock as *mut slist_node,
            );
            firstElement = allocedBlock.add(MAXALIGN(size_of::<slist_node>())) as *mut HASHELEMENT;
        }
    }
    #[cfg(not(USE_VALGRIND))]
    {
        firstElement = allocedBlock as *mut HASHELEMENT;
    }

    /* prepare to link all the new entries into the freelist */
    prevElement = null_mut();
    tmpElement = firstElement;
    i = 0;
    while i < nelem {
        (*tmpElement).link = prevElement;
        prevElement = tmpElement;
        tmpElement = (tmpElement as *mut c_char).wrapping_add(elementSize) as *mut HASHELEMENT;
        i += 1;
    }

    /* if partitioned, must lock to touch freeList */
    if IS_PARTITIONED(hctl) {
        SpinLockAcquire(&raw mut (*hctl).freeList[freelist_idx as usize].mutex);
    }

    /* freelist could be nonempty if two backends did this concurrently */
    (*firstElement).link = (*hctl).freeList[freelist_idx as usize].freeList;
    (*hctl).freeList[freelist_idx as usize].freeList = prevElement;

    if IS_PARTITIONED(hctl) {
        SpinLockRelease(&raw mut (*hctl).freeList[freelist_idx as usize].mutex);
    }

    true
}

/*
 * Do initial lookup of a bucket for the given hash value, retrieving its
 * bucket number and its hash bucket.
 */
#[inline]
unsafe fn hash_initial_lookup(
    hashp: *mut HTAB,
    hashvalue: uint32,
    bucketptr: *mut *mut HASHBUCKET,
) -> uint32 {
    let hctl: *mut HASHHDR = (*hashp).hctl;
    let segp: HASHSEGMENT;
    let segment_num: int64;
    let segment_ndx: int64;
    let bucket: uint32;

    bucket = calc_bucket(hctl, hashvalue);

    segment_num = (bucket >> HASH_SEGSIZE_SHIFT) as int64;
    segment_ndx = MOD(bucket, HASH_SEGSIZE as uint32) as int64;

    segp = *(*hashp).dir.offset(segment_num as isize);

    if segp.is_null() {
        hash_corrupted(hashp);
    }

    *bucketptr = segp.offset(segment_ndx as isize);
    bucket
}

/* complain when we have detected a corrupted hashtable */
#[cold]
#[inline(never)]
unsafe fn hash_corrupted(hashp: *mut HTAB) -> ! {
    pg_func!(hash_corrupted);

    /*
     * If the corruption is in a shared hashtable, we'd better force a
     * systemwide restart.  Otherwise, just shut down this one backend.
     */
    if (*hashp).isshared {
        elog!(PANIC, "hash table \"%s\" corrupted", (*hashp).tabname);
    } else {
        elog!(FATAL, "hash table \"%s\" corrupted", (*hashp).tabname);
    }
}

/* calculate ceil(log base 2) of num */
unsafe fn my_log2(mut num: int64) -> c_int {
    /*
     * guard against too-large input, which would be invalid for
     * pg_ceil_log2_*()
     */
    if num > PG_INT64_MAX / 2 {
        num = PG_INT64_MAX / 2;
    }

    /* num is converted to uint64, and the uint64 result to int */
    pg_ceil_log2_64(num as uint64) as c_int
}

/* calculate first power of 2 >= num, bounded to what will fit in a int64 */
unsafe fn next_pow2_int64(num: int64) -> int64 {
    /* my_log2's internal range check is sufficient */
    /*
     * A negative num gives a shift by 64, which is undefined in C;
     * wrapping_shl keeps it from trapping here.  No caller passes one.
     */
    (1 as int64).wrapping_shl(my_log2(num) as u32)
}

/* calculate first power of 2 >= num, bounded to what will fit in an int */
unsafe fn next_pow2_int(mut num: int64) -> c_int {
    if num > (INT_MAX / 2) as int64 {
        num = (INT_MAX / 2) as int64;
    }
    /* as in next_pow2_int64, for a negative num */
    (1 as c_int).wrapping_shl(my_log2(num) as u32)
}

/************************* SEQ SCAN TRACKING ************************/

/*
 * We track active hash_seq_search scans here.  The need for this mechanism
 * comes from the fact that a scan will get confused if a bucket split occurs
 * while it's in progress: it might visit entries twice, or even miss some
 * entirely (if it's partway through the same bucket that splits).  Hence
 * we want to inhibit bucket splits if there are any active scans on the
 * table being inserted into.  This is a fairly rare case in current usage,
 * so just postponing the split until the next insertion seems sufficient.
 *
 * Given present usages of the function, only a few scans are likely to be
 * open concurrently; so a finite-size stack of open scans seems sufficient,
 * and we don't worry that linear search is too slow.  Note that we do
 * allow multiple scans of the same hashtable to be open concurrently.
 *
 * This mechanism can support concurrent scan and insertion in a shared
 * hashtable if it's the same backend doing both.  It would fail otherwise,
 * but locking reasons seem to preclude any such scenario anyway, so we don't
 * worry.
 *
 * This arrangement is reasonably robust if a transient hashtable is deleted
 * without notifying us.  The absolute worst case is we might inhibit splits
 * in another table created later at exactly the same address.  We will give
 * a warning at transaction end for reference leaks, so any bugs leading to
 * lack of notification should be easy to catch.
 */

const MAX_SEQ_SCANS: c_int = 100;

static mut seq_scan_tables: [*mut HTAB; MAX_SEQ_SCANS as usize] =
    [null_mut(); MAX_SEQ_SCANS as usize]; /* tables being scanned */
static mut seq_scan_level: [c_int; MAX_SEQ_SCANS as usize] = [0; MAX_SEQ_SCANS as usize]; /* subtransaction nest level */
static mut num_seq_scans: c_int = 0;

/* Register a table as having an active hash_seq_search scan */
unsafe fn register_seq_scan(hashp: *mut HTAB) {
    pg_func!(register_seq_scan);

    if num_seq_scans >= MAX_SEQ_SCANS {
        elog!(
            ERROR,
            "too many active hash_seq_search scans, cannot start one on \"%s\"",
            (*hashp).tabname
        );
    }
    seq_scan_tables[num_seq_scans as usize] = hashp;
    seq_scan_level[num_seq_scans as usize] = GetCurrentTransactionNestLevel();
    num_seq_scans += 1;
}

/* Deregister an active scan */
unsafe fn deregister_seq_scan(hashp: *mut HTAB) {
    pg_func!(deregister_seq_scan);
    let mut i: c_int;

    /* Search backward since it's most likely at the stack top */
    i = num_seq_scans - 1;
    while i >= 0 {
        if seq_scan_tables[i as usize] == hashp {
            seq_scan_tables[i as usize] = seq_scan_tables[(num_seq_scans - 1) as usize];
            seq_scan_level[i as usize] = seq_scan_level[(num_seq_scans - 1) as usize];
            num_seq_scans -= 1;
            return;
        }
        i -= 1;
    }
    elog!(
        ERROR,
        "no hash_seq_search scan for hash table \"%s\"",
        (*hashp).tabname
    );
}

/* Check if a table has any active scan */
unsafe fn has_seq_scans(hashp: *mut HTAB) -> bool {
    let mut i: c_int;

    i = 0;
    while i < num_seq_scans {
        if seq_scan_tables[i as usize] == hashp {
            return true;
        }
        i += 1;
    }
    false
}

/* Clean up any open scans at end of transaction */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOXact_HashTables(isCommit: bool) {
    pg_func!(AtEOXact_HashTables);

    /*
     * During abort cleanup, open scans are expected; just silently clean 'em
     * out.  An open scan at commit means someone forgot a hash_seq_term()
     * call, so complain.
     *
     * Note: it's tempting to try to print the tabname here, but refrain for
     * fear of touching deallocated memory.  This isn't a user-facing message
     * anyway, so it needn't be pretty.
     */
    if isCommit {
        let mut i: c_int;

        i = 0;
        while i < num_seq_scans {
            elog!(
                WARNING,
                "leaked hash_seq_search scan for hash table %p",
                seq_scan_tables[i as usize] as *const c_void
            );
            i += 1;
        }
    }
    num_seq_scans = 0;
}

/* Clean up any open scans at end of subtransaction */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOSubXact_HashTables(isCommit: bool, nestDepth: c_int) {
    pg_func!(AtEOSubXact_HashTables);
    let mut i: c_int;

    /*
     * Search backward to make cleanup easy.  Note we must check all entries,
     * not only those at the end of the array, because deletion technique
     * doesn't keep them in order.
     */
    i = num_seq_scans - 1;
    while i >= 0 {
        if seq_scan_level[i as usize] >= nestDepth {
            if isCommit {
                elog!(
                    WARNING,
                    "leaked hash_seq_search scan for hash table %p",
                    seq_scan_tables[i as usize] as *const c_void
                );
            }
            seq_scan_tables[i as usize] = seq_scan_tables[(num_seq_scans - 1) as usize];
            seq_scan_level[i as usize] = seq_scan_level[(num_seq_scans - 1) as usize];
            num_seq_scans -= 1;
        }
        i -= 1;
    }
}
