/*
 * brin_bloom.c
 *		Implementation of Bloom opclass for BRIN
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * A BRIN opclass summarizing page range into a bloom filter.
 *
 * Bloom filters allow efficient testing whether a given page range contains
 * a particular value. Therefore, if we summarize each page range into a small
 * bloom filter, we can easily (and cheaply) test whether it contains values
 * we get later.
 *
 * The index only supports equality operators, similarly to hash indexes.
 * Bloom indexes are however much smaller, and support only bitmap scans.
 *
 * Note: Don't confuse this with bloom indexes, implemented in a contrib
 * module. That extension implements an entirely new AM, building a bloom
 * filter on multiple columns in a single row. This opclass works with an
 * existing AM (BRIN) and builds bloom filter on a column.
 *
 *
 * values vs. hashes
 * -----------------
 *
 * The original column values are not used directly, but are first hashed
 * using the regular type-specific hash function, producing a uint32 hash.
 * And this hash value is then added to the summary - i.e. it's hashed
 * again and added to the bloom filter.
 *
 * This allows the code to treat all data types (byval/byref/...) the same
 * way, with only minimal space requirements, because we're working with
 * hashes and not the original values. Everything is uint32.
 *
 * Of course, this assumes the built-in hash function is reasonably good,
 * without too many collisions etc. But that does seem to be the case, at
 * least based on past experience. After all, the same hash functions are
 * used for hash indexes, hash partitioning and so on.
 *
 *
 * hashing scheme
 * --------------
 *
 * Bloom filters require a number of independent hash functions. There are
 * different schemes how to construct them - for example we might use
 * hash_uint32_extended with random seeds, but that seems fairly expensive.
 * We use a scheme requiring only two functions described in this paper:
 *
 * Less Hashing, Same Performance:Building a Better Bloom Filter
 * Adam Kirsch, Michael Mitzenmacher, Harvard School of Engineering and
 * Applied Sciences, Cambridge, Massachusetts [DOI 10.1002/rsa.20208]
 *
 * The two hash functions h1 and h2 are calculated using hard-coded seeds,
 * and then combined using (h1 + i * h2) to generate the hash functions.
 *
 *
 * sizing the bloom filter
 * -----------------------
 *
 * Size of a bloom filter depends on the number of distinct values we will
 * store in it, and the desired false positive rate. The higher the number
 * of distinct values and/or the lower the false positive rate, the larger
 * the bloom filter. On the other hand, we want to keep the index as small
 * as possible - that's one of the basic advantages of BRIN indexes.
 *
 * Although the number of distinct elements (in a page range) depends on
 * the data, we can consider it fixed. This simplifies the trade-off to
 * just false positive rate vs. size.
 *
 * At the page range level, false positive rate is a probability the bloom
 * filter matches a random value. For the whole index (with sufficiently
 * many page ranges) it represents the fraction of the index ranges (and
 * thus fraction of the table to be scanned) matching the random value.
 *
 * Furthermore, the size of the bloom filter is subject to implementation
 * limits - it has to fit onto a single index page (8kB by default). As
 * the bitmap is inherently random (when "full" about half the bits is set
 * to 1, randomly), compression can't help very much.
 *
 * To reduce the size of a filter (to fit to a page), we have to either
 * accept higher false positive rate (undesirable), or reduce the number
 * of distinct items to be stored in the filter. We can't alter the input
 * data, of course, but we may make the BRIN page ranges smaller - instead
 * of the default 128 pages (1MB) we may build index with 16-page ranges,
 * or something like that. This should reduce the number of distinct values
 * in the page range, making the filter smaller (with fixed false positive
 * rate). Even for random data sets this should help, as the number of rows
 * per heap page is limited (to ~290 with very narrow tables, likely ~20
 * in practice).
 *
 * Of course, good sizing decisions depend on having the necessary data,
 * i.e. number of distinct values in a page range (of a given size) and
 * table size (to estimate cost change due to change in false positive
 * rate due to having larger index vs. scanning larger indexes). We may
 * not have that data - for example when building an index on empty table
 * it's not really possible. And for some data we only have estimates for
 * the whole table and we can only estimate per-range values (ndistinct).
 *
 * Another challenge is that while the bloom filter is per-column, it's
 * the whole index tuple that has to fit into a page. And for multi-column
 * indexes that may include pieces we have no control over (not necessarily
 * bloom filters, the other columns may use other BRIN opclasses). So it's
 * not entirely clear how to distribute the space between those columns.
 *
 * The current logic, implemented in brin_bloom_get_ndistinct, attempts to
 * make some basic sizing decisions, based on the size of BRIN ranges, and
 * the maximum number of rows per range.
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/brin/brin_bloom.rs
 *
 * Ported from brin_bloom.c.
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};

use pg_sys::libc::{ceil, floor, log, pow};
use pg_sys::*;

pg_check_decl!(brin_bloom_opcinfo(_));
pg_check_decl!(brin_bloom_add_value(_));
pg_check_decl!(brin_bloom_consistent(_));
pg_check_decl!(brin_bloom_union(_));
pg_check_decl!(brin_bloom_options(_));
pg_check_decl!(brin_bloom_summary_in(_));
pg_check_decl!(brin_bloom_summary_out(_));
pg_check_decl!(brin_bloom_summary_recv(_));
pg_check_decl!(brin_bloom_summary_send(_));

const BloomEqualStrategyNumber: c_int = 1;

/*
 * Additional SQL level support functions. We only have one, which is
 * used to calculate hash of the input value.
 *
 * Procedure numbers must not use values reserved for BRIN itself; see
 * brin_internal.h.
 */
const BLOOM_MAX_PROCNUMS: c_int = 1; /* maximum support procs we need */
const PROCNUM_HASH: c_int = 11; /* required */

/*
 * Subtract this from procnum to obtain index in BloomOpaque arrays
 * (Must be equal to minimum of private procnums).
 */
const PROCNUM_BASE: c_int = 11;

/*
 * Storage type for BRIN's reloptions.
 */
#[repr(C)]
struct BloomOptions {
    vl_len_: int32,         /* varlena header (do not touch directly!) */
    nDistinctPerRange: f64, /* number of distinct values per range */
    falsePositiveRate: f64, /* false positive for bloom filter */
}

/* layout of the C struct (sizeof/offsetof compiled against the headers) */
const _: () = {
    assert!(size_of::<BloomOptions>() == 24);
    assert!(offset_of!(BloomOptions, vl_len_) == 0);
    assert!(offset_of!(BloomOptions, nDistinctPerRange) == 8);
    assert!(offset_of!(BloomOptions, falsePositiveRate) == 16);
};

/*
 * The current min value (16) is somewhat arbitrary, but it's based
 * on the fact that the filter header is ~20B alone, which is about
 * the same as the filter bitmap for 16 distinct items with 1% false
 * positive rate. So by allowing lower values we'd not gain much. In
 * any case, the min should not be larger than MaxHeapTuplesPerPage
 * (~290), which is the theoretical maximum for single-page ranges.
 */
const BLOOM_MIN_NDISTINCT_PER_RANGE: c_int = 16;

/*
 * Used to determine number of distinct items, based on the number of rows
 * in a page range. The 10% is somewhat similar to what estimate_num_groups
 * does, so we use the same factor here.
 */
const BLOOM_DEFAULT_NDISTINCT_PER_RANGE: f64 = -0.1; /* 10% of values */

/*
 * Allowed range and default value for the false positive range. The exact
 * values are somewhat arbitrary, but were chosen considering the various
 * parameters (size of filter vs. page size, etc.).
 *
 * The lower the false-positive rate, the more accurate the filter is, but
 * it also gets larger - at some point this eliminates the main advantage
 * of BRIN indexes, which is the tiny size. At 0.01% the index is about
 * 10% of the table (assuming 290 distinct values per 8kB page).
 *
 * On the other hand, as the false-positive rate increases, larger part of
 * the table has to be scanned due to mismatches - at 25% we're probably
 * close to sequential scan being cheaper.
 */
const BLOOM_MIN_FALSE_POSITIVE_RATE: f64 = 0.0001; /* 0.01% fp rate */
const BLOOM_MAX_FALSE_POSITIVE_RATE: f64 = 0.25; /* 25% fp rate */
const BLOOM_DEFAULT_FALSE_POSITIVE_RATE: f64 = 0.01; /* 1% fp rate */

/*
 * #define BloomGetNDistinctPerRange(opts) \
 *     ((opts) && (((BloomOptions *) (opts))->nDistinctPerRange != 0) ? \
 *      (((BloomOptions *) (opts))->nDistinctPerRange) : \
 *      BLOOM_DEFAULT_NDISTINCT_PER_RANGE)
 */
#[inline(always)]
unsafe fn BloomGetNDistinctPerRange(opts: *mut BloomOptions) -> f64 {
    if !opts.is_null() && (*opts).nDistinctPerRange != 0.0 {
        (*opts).nDistinctPerRange
    } else {
        BLOOM_DEFAULT_NDISTINCT_PER_RANGE
    }
}

/*
 * #define BloomGetFalsePositiveRate(opts) \
 *     ((opts) && (((BloomOptions *) (opts))->falsePositiveRate != 0.0) ? \
 *      (((BloomOptions *) (opts))->falsePositiveRate) : \
 *      BLOOM_DEFAULT_FALSE_POSITIVE_RATE)
 */
#[inline(always)]
unsafe fn BloomGetFalsePositiveRate(opts: *mut BloomOptions) -> f64 {
    if !opts.is_null() && (*opts).falsePositiveRate != 0.0 {
        (*opts).falsePositiveRate
    } else {
        BLOOM_DEFAULT_FALSE_POSITIVE_RATE
    }
}

/*
 * And estimate of the largest bloom we can fit onto a page. This is not
 * a perfect guarantee, for a couple of reasons. For example, the row may
 * be larger because the index has multiple columns.
 */
/*
 * #define BloomMaxFilterSize \
 *     MAXALIGN_DOWN(BLCKSZ - \
 *                   (MAXALIGN(SizeOfPageHeaderData + \
 *                             sizeof(ItemIdData)) + \
 *                    MAXALIGN(sizeof(BrinSpecialSpace)) + \
 *                    SizeOfBrinTuple))
 *
 * BLCKSZ, an int, is converted to size_t for the subtraction: a size_t.
 */
const BloomMaxFilterSize: Size = MAXALIGN_DOWN(
    (BLCKSZ as Size)
        - (MAXALIGN(SizeOfPageHeaderData + size_of::<ItemIdData>())
            + MAXALIGN(size_of::<BrinSpecialSpace>())
            + SizeOfBrinTuple),
);

/*
 * Seeds used to calculate two hash functions h1 and h2, which are then used
 * to generate k hashes using the (h1 + i * h2) scheme.
 */
/* 0x71d924af is an int; 0xba48b314 does not fit one and is an unsigned int */
const BLOOM_SEED_1: c_int = 0x71d924af;
const BLOOM_SEED_2: c_uint = 0xba48b314;

/*
 * Bloom Filter
 *
 * Represents a bloom filter, built on hashes of the indexed values. That is,
 * we compute a uint32 hash of the value, and then store this hash into the
 * bloom filter (and compute additional hashes on it).
 *
 * XXX We could implement "sparse" bloom filters, keeping only the bytes that
 * are not entirely 0. But while indexes don't support TOAST, the varlena can
 * still be compressed. So this seems unnecessary, because the compression
 * should do the same job.
 *
 * XXX We can also watch the number of bits set in the bloom filter, and then
 * stop using it (and not store the bitmap, to save space) when the false
 * positive rate gets too high. But even if the false positive rate exceeds the
 * desired value, it still can eliminate some page ranges.
 */
#[repr(C)]
struct BloomFilter {
    /* varlena header (do not touch directly!) */
    vl_len_: int32,

    /* space for various flags (unused for now) */
    flags: uint16,

    /* fields for the HASHED phase */
    nhashes: uint8,    /* number of hash functions */
    nbits: uint32,     /* number of bits in the bitmap (size) */
    nbits_set: uint32, /* number of bits set to 1 */

    /* data of the bloom filter */
    data: [c_char; 0], /* FLEXIBLE_ARRAY_MEMBER */
}

/* layout of the C struct (sizeof/offsetof compiled against the headers) */
const _: () = {
    assert!(size_of::<BloomFilter>() == 16);
    assert!(offset_of!(BloomFilter, vl_len_) == 0);
    assert!(offset_of!(BloomFilter, flags) == 4);
    assert!(offset_of!(BloomFilter, nhashes) == 6);
    assert!(offset_of!(BloomFilter, nbits) == 8);
    assert!(offset_of!(BloomFilter, nbits_set) == 12);
    assert!(offset_of!(BloomFilter, data) == 16);
};

/* &filter->data[i] */
#[inline(always)]
unsafe fn filter_data(filter: *mut BloomFilter, i: usize) -> *mut c_char {
    ((&raw mut (*filter).data) as *mut c_char).wrapping_add(i)
}

/*
 * bloom_filter_size
 *		Calculate Bloom filter parameters (nbits, nbytes, nhashes).
 *
 * Given expected number of distinct values and desired false positive rate,
 * calculates the optimal parameters of the Bloom filter.
 *
 * The resulting parameters are returned through nbytesp (number of bytes),
 * nbitsp (number of bits) and nhashesp (number of hash functions). If a
 * pointer is NULL, the parameter is not returned.
 */
unsafe fn bloom_filter_size(
    ndistinct: c_int,
    false_positive_rate: f64,
    nbytesp: *mut c_int,
    nbitsp: *mut c_int,
    nhashesp: *mut c_int,
) {
    let mut k: f64;
    let mut nbits: c_int;
    let nbytes: c_int;

    /* sizing bloom filter: -(n * ln(p)) / (ln(2))^2 */
    /*
     * The double is converted to int.  ndistinct is at most the range's
     * maximum tuple count (brin_bloom_get_ndistinct), and the rate at least
     * BLOOM_MIN_FALSE_POSITIVE_RATE, so the value is far below INT_MAX.
     */
    nbits = ceil(-(ndistinct as f64 * log(false_positive_rate)) / pow(log(2.0), 2.0)) as c_int;

    /* round m to whole bytes */
    nbytes = nbits.wrapping_add(7) / 8;
    nbits = nbytes.wrapping_mul(8);

    /*
     * round(log(2.0) * m / ndistinct), but assume round() may not be
     * available on Windows
     */
    k = log(2.0) * nbits as f64 / ndistinct as f64;
    k = if k - floor(k) >= 0.5 {
        ceil(k)
    } else {
        floor(k)
    };

    if !nbytesp.is_null() {
        *nbytesp = nbytes;
    }

    if !nbitsp.is_null() {
        *nbitsp = nbits;
    }

    if !nhashesp.is_null() {
        /* k is a small positive whole number */
        *nhashesp = k as c_int;
    }
}

/*
 * bloom_init
 * 		Initialize the Bloom Filter, allocate all the memory.
 *
 * The filter is initialized with optimal size for ndistinct expected values
 * and the requested false positive rate. The filter is stored as varlena.
 */
unsafe fn bloom_init(ndistinct: c_int, false_positive_rate: f64) -> *mut BloomFilter {
    pg_func!(bloom_init);

    let len: Size;
    let filter: *mut BloomFilter;

    let mut nbits: c_int = 0; /* size of filter / number of bits */
    let mut nbytes: c_int = 0; /* size of filter / number of bytes */
    let mut nhashes: c_int = 0; /* number of hash functions */

    Assert!(ndistinct > 0);
    Assert!(false_positive_rate > 0.0 && false_positive_rate < 1.0);

    /* calculate bloom filter size / parameters */
    bloom_filter_size(
        ndistinct,
        false_positive_rate,
        &raw mut nbytes,
        &raw mut nbits,
        &raw mut nhashes,
    );

    /*
     * Reject filters that are obviously too large to store on a page.
     *
     * Initially the bloom filter is just zeroes and so very compressible, but
     * as we add values it gets more and more random, and so less and less
     * compressible. So initially everything fits on the page, but we might
     * get surprising failures later - we want to prevent that, so we reject
     * bloom filter that are obviously too large.
     *
     * XXX It's not uncommon to oversize the bloom filter a bit, to defend
     * against unexpected data anomalies (parts of table with more distinct
     * values per range etc.). But we still need to make sure even the
     * oversized filter fits on page, if such need arises.
     *
     * XXX This check is not perfect, because the index may have multiple
     * filters that are small individually, but too large when combined.
     */
    /* the int is converted to size_t for the comparison */
    if nbytes as Size > BloomMaxFilterSize {
        elog!(
            ERROR,
            "the bloom filter is too large (%d > %zu)",
            nbytes,
            BloomMaxFilterSize
        );
    }

    /*
     * We allocate the whole filter. Most of it is going to be 0 bits, so the
     * varlena is easy to compress.
     */
    /* size_t + int is computed in size_t */
    len = offset_of!(BloomFilter, data).wrapping_add(nbytes as Size);

    filter = palloc0(len) as *mut BloomFilter;

    (*filter).flags = 0;
    /* the ints are converted to the fields' types */
    (*filter).nhashes = nhashes as uint8;
    (*filter).nbits = nbits as uint32;

    SET_VARSIZE(filter, len);

    filter
}

/*
 * bloom_add_value
 * 		Add value to the bloom filter.
 */
unsafe fn bloom_add_value(
    filter: *mut BloomFilter,
    value: uint32,
    updated: *mut bool,
) -> *mut BloomFilter {
    let mut i: c_int;
    let h1: uint64;
    let h2: uint64;

    /* compute the hashes, used for the bloom filter */
    /* uint64 % uint32: the uint32 is converted to uint64 */
    h1 = hash_bytes_uint32_extended(value, BLOOM_SEED_1 as uint64) % (*filter).nbits as uint64;
    h2 = hash_bytes_uint32_extended(value, BLOOM_SEED_2 as uint64) % (*filter).nbits as uint64;

    /* compute the requested number of hashes */
    i = 0;
    while i < (*filter).nhashes as c_int {
        /* h1 + h2 + f(i) */
        /* computed in uint64 (i is converted to it), truncated to uint32 */
        let h: uint32 =
            (h1.wrapping_add((i as uint64).wrapping_mul(h2)) % (*filter).nbits as uint64) as uint32;
        let byte: uint32 = h / 8;
        let bit: uint32 = h % 8;

        /* if the bit is not set, set it and remember we did that */
        /* the char is promoted to int */
        if *filter_data(filter, byte as usize) as c_int & (0x01 << bit) == 0 {
            /* char |= int: computed in int, converted back to char */
            *filter_data(filter, byte as usize) =
                (*filter_data(filter, byte as usize) as c_int | (0x01 << bit)) as c_char;
            /* bounded by nbits */
            (*filter).nbits_set = (*filter).nbits_set.wrapping_add(1);
            if !updated.is_null() {
                *updated = true;
            }
        }
        i += 1;
    }

    filter
}

/*
 * bloom_contains_value
 * 		Check if the bloom filter contains a particular value.
 */
unsafe fn bloom_contains_value(filter: *mut BloomFilter, value: uint32) -> bool {
    let mut i: c_int;
    let h1: uint64;
    let h2: uint64;

    /* calculate the two hashes */
    h1 = hash_bytes_uint32_extended(value, BLOOM_SEED_1 as uint64) % (*filter).nbits as uint64;
    h2 = hash_bytes_uint32_extended(value, BLOOM_SEED_2 as uint64) % (*filter).nbits as uint64;

    /* compute the requested number of hashes */
    i = 0;
    while i < (*filter).nhashes as c_int {
        /* h1 + h2 + f(i) */
        let h: uint32 =
            (h1.wrapping_add((i as uint64).wrapping_mul(h2)) % (*filter).nbits as uint64) as uint32;
        let byte: uint32 = h / 8;
        let bit: uint32 = h % 8;

        /* if the bit is not set, the value is not there */
        if *filter_data(filter, byte as usize) as c_int & (0x01 << bit) == 0 {
            return false;
        }
        i += 1;
    }

    /* all hashes found in bloom filter */
    true
}

#[repr(C)]
struct BloomOpaque {
    /*
     * XXX At this point we only need a single proc (to compute the hash), but
     * let's keep the array just like inclusion and minmax opclasses, for
     * consistency. We may need additional procs in the future.
     */
    extra_procinfos: [FmgrInfo; BLOOM_MAX_PROCNUMS as usize],
}

/* layout of the C struct (sizeof/offsetof compiled against the headers) */
const _: () = {
    assert!(size_of::<BloomOpaque>() == 48);
    assert!(offset_of!(BloomOpaque, extra_procinfos) == 0);
};

/* &opaque->extra_procinfos[i] */
#[inline(always)]
unsafe fn extra_procinfo(opaque: *mut BloomOpaque, i: c_int) -> *mut FmgrInfo {
    ((&raw mut (*opaque).extra_procinfos) as *mut FmgrInfo).offset(i as isize)
}

/* bdesc->bd_info[i] */
#[inline(always)]
unsafe fn bd_info(bdesc: *mut BrinDesc, i: c_int) -> *mut BrinOpcInfo {
    *((&raw mut (*bdesc).bd_info) as *mut *mut BrinOpcInfo).offset(i as isize)
}

/* &result->oi_typcache[i] */
#[inline(always)]
unsafe fn oi_typcache(info: *mut BrinOpcInfo, i: c_int) -> *mut *mut TypeCacheEntry {
    ((&raw mut (*info).oi_typcache) as *mut *mut TypeCacheEntry).offset(i as isize)
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn brin_bloom_opcinfo(fcinfo: FunctionCallInfo) -> Datum {
    let result: *mut BrinOpcInfo;

    /*
     * opaque->strategy_procinfos is initialized lazily; here it is set to
     * all-uninitialized by palloc0 which sets fn_oid to InvalidOid.
     *
     * bloom indexes only store the filter as a single BYTEA column
     */

    result = palloc0(MAXALIGN(SizeofBrinOpcInfo(1)) + size_of::<BloomOpaque>()) as *mut BrinOpcInfo;
    (*result).oi_nstored = 1;
    (*result).oi_regular_nulls = true;
    /* MAXALIGN of the pointer, as a uintptr_t, put back as a pointer */
    let p: *mut c_char = (result as *mut c_char).wrapping_add(SizeofBrinOpcInfo(1));
    (*result).oi_opaque = p.with_addr(MAXALIGN(p.addr())) as *mut BloomOpaque as *mut c_void;
    *oi_typcache(result, 0) = lookup_type_cache(PG_BRIN_BLOOM_SUMMARYOID as Oid, 0);

    PointerGetDatum(result)
}

/*
 * brin_bloom_get_ndistinct
 *		Determine the ndistinct value used to size bloom filter.
 *
 * Adjust the ndistinct value based on the pagesPerRange value. First,
 * if it's negative, it's assumed to be relative to maximum number of
 * tuples in the range (assuming each page gets MaxHeapTuplesPerPage
 * tuples, which is likely a significant over-estimate). We also clamp
 * the value, not to over-size the bloom filter unnecessarily.
 *
 * XXX We can only do this when the pagesPerRange value was supplied.
 * If it wasn't, it has to be a read-only access to the index, in which
 * case we don't really care. But perhaps we should fall-back to the
 * default pagesPerRange value?
 *
 * XXX We might also fetch info about ndistinct estimate for the column,
 * and compute the expected number of distinct values in a range. But
 * that may be tricky due to data being sorted in various ways, so it
 * seems better to rely on the upper estimate.
 *
 * XXX We might also calculate a better estimate of rows per BRIN range,
 * instead of using MaxHeapTuplesPerPage (which probably produces values
 * much higher than reality).
 */
unsafe fn brin_bloom_get_ndistinct(bdesc: *mut BrinDesc, opts: *mut BloomOptions) -> c_int {
    let mut ndistinct: f64;
    let maxtuples: f64;
    let pagesPerRange: BlockNumber;

    pagesPerRange = BrinGetPagesPerRange((*bdesc).bd_index);
    ndistinct = BloomGetNDistinctPerRange(opts);

    Assert!(BlockNumberIsValid(pagesPerRange));

    /* int * BlockNumber is computed in uint32, then converted to double */
    maxtuples = (MaxHeapTuplesPerPage as uint32).wrapping_mul(pagesPerRange) as f64;

    /*
     * Similarly to n_distinct, negative values are relative - in this case to
     * maximum number of tuples in the page range (maxtuples).
     */
    if ndistinct < 0.0 {
        ndistinct = (-ndistinct) * maxtuples;
    }

    /*
     * Positive values are to be used directly, but we still apply a couple of
     * safeties to avoid using unreasonably small bloom filters.
     */
    /* Max(): the int is converted to double */
    ndistinct = if ndistinct > BLOOM_MIN_NDISTINCT_PER_RANGE as f64 {
        ndistinct
    } else {
        BLOOM_MIN_NDISTINCT_PER_RANGE as f64
    };

    /*
     * And don't use more than the maximum possible number of tuples, in the
     * range, which would be entirely wasteful.
     */
    /* Min() */
    ndistinct = if ndistinct < maxtuples {
        ndistinct
    } else {
        maxtuples
    };

    /*
     * The double is converted to int: it is at most maxtuples, which is
     * MaxHeapTuplesPerPage times the largest pages_per_range (131072),
     * far below INT_MAX.
     */
    ndistinct as c_int
}

/*
 * Examine the given index tuple (which contains partial status of a certain
 * page range) by comparing it to the given value that comes from another heap
 * tuple.  If the new value is outside the bloom filter specified by the
 * existing tuple values, update the index tuple and return true.  Otherwise,
 * return false and do not modify in this case.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_bloom_add_value(fcinfo: FunctionCallInfo) -> Datum {
    let bdesc: *mut BrinDesc = PG_GETARG_POINTER(fcinfo, 0) as *mut BrinDesc;
    let column: *mut BrinValues = PG_GETARG_POINTER(fcinfo, 1) as *mut BrinValues;
    let newval: Datum = PG_GETARG_DATUM(fcinfo, 2);
    #[allow(unused_variables)]
    let isnull: bool = PG_GETARG_BOOL(fcinfo, 3); /* PG_USED_FOR_ASSERTS_ONLY */
    let opts: *mut BloomOptions = PG_GET_OPCLASS_OPTIONS(fcinfo) as *mut BloomOptions;
    let colloid: Oid = PG_GET_COLLATION(fcinfo);
    let hashFn: *mut FmgrInfo;
    let hashValue: uint32;
    let mut updated: bool = false;
    let attno: AttrNumber;
    let mut filter: *mut BloomFilter;

    Assert!(!isnull);

    attno = (*column).bv_attno;

    /*
     * If this is the first non-null value, we need to initialize the bloom
     * filter. Otherwise just extract the existing bloom filter from
     * BrinValues.
     */
    if (*column).bv_allnulls {
        filter = bloom_init(
            brin_bloom_get_ndistinct(bdesc, opts),
            BloomGetFalsePositiveRate(opts),
        );
        *(*column).bv_values.add(0) = PointerGetDatum(filter);
        (*column).bv_allnulls = false;
        updated = true;
    } else {
        filter = PG_DETOAST_DATUM(*(*column).bv_values.add(0)) as *mut BloomFilter;
    }

    /*
     * Compute the hash of the new value, using the supplied hash function,
     * and then add the hash value to the bloom filter.
     */
    hashFn = bloom_get_procinfo(bdesc, attno as uint16, PROCNUM_HASH as uint16);

    hashValue = DatumGetUInt32(FunctionCall1Coll(hashFn, colloid, newval));

    filter = bloom_add_value(filter, hashValue, &raw mut updated);

    *(*column).bv_values.add(0) = PointerGetDatum(filter);

    BoolGetDatum(updated)
}

/*
 * Given an index tuple corresponding to a certain page range and a scan key,
 * return whether the scan key is consistent with the index tuple's bloom
 * filter.  Return true if so, false otherwise.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_bloom_consistent(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(brin_bloom_consistent);

    let bdesc: *mut BrinDesc = PG_GETARG_POINTER(fcinfo, 0) as *mut BrinDesc;
    let column: *mut BrinValues = PG_GETARG_POINTER(fcinfo, 1) as *mut BrinValues;
    let keys: *mut ScanKey = PG_GETARG_POINTER(fcinfo, 2) as *mut ScanKey;
    let nkeys: c_int = PG_GETARG_INT32(fcinfo, 3);
    let colloid: Oid = PG_GET_COLLATION(fcinfo);
    let mut attno: AttrNumber;
    let mut value: Datum;
    let mut matches: bool;
    let mut finfo: *mut FmgrInfo;
    let mut hashValue: uint32;
    let filter: *mut BloomFilter;
    let mut keyno: c_int;

    filter = PG_DETOAST_DATUM(*(*column).bv_values.add(0)) as *mut BloomFilter;

    Assert!(!filter.is_null());

    /*
     * Assume all scan keys match. We'll be searching for a scan key
     * eliminating the page range (we can stop on the first such key).
     */
    matches = true;

    keyno = 0;
    while keyno < nkeys {
        let key: ScanKey = *keys.offset(keyno as isize);

        /* NULL keys are handled and filtered-out in bringetbitmap */
        Assert!((*key).sk_flags & SK_ISNULL as c_int == 0);

        attno = (*key).sk_attno;
        value = (*key).sk_argument;

        match (*key).sk_strategy as c_int {
            BloomEqualStrategyNumber => {
                /*
                 * We want to return the current page range if the bloom
                 * filter seems to contain the value.
                 */
                finfo = bloom_get_procinfo(bdesc, attno as uint16, PROCNUM_HASH as uint16);

                hashValue = DatumGetUInt32(FunctionCall1Coll(finfo, colloid, value));
                /* bool &= bool: computed in int, converted back to bool */
                matches =
                    (matches as c_int & bloom_contains_value(filter, hashValue) as c_int) != 0;
            }
            _ => {
                /* shouldn't happen */
                /* the uint16 is promoted to int for %d */
                elog!(
                    ERROR,
                    "invalid strategy number %d",
                    (*key).sk_strategy as c_int
                );
                /* matches = false; break; -- not reached */
            }
        }

        if !matches {
            break;
        }
        keyno += 1;
    }

    BoolGetDatum(matches)
}

/*
 * Given two BrinValues, update the first of them as a union of the summary
 * values contained in both.  The second one is untouched.
 *
 * XXX We assume the bloom filters have the same parameters for now. In the
 * future we should have 'can union' function, to decide if we can combine
 * two particular bloom filters.
 */
#[unsafe(no_mangle)]
#[allow(clippy::manual_is_multiple_of)] /* the C's % */
pub unsafe extern "C" fn brin_bloom_union(fcinfo: FunctionCallInfo) -> Datum {
    let mut i: c_int;
    let nbytes: c_int;
    let col_a: *mut BrinValues = PG_GETARG_POINTER(fcinfo, 1) as *mut BrinValues;
    let col_b: *mut BrinValues = PG_GETARG_POINTER(fcinfo, 2) as *mut BrinValues;
    let filter_a: *mut BloomFilter;
    let filter_b: *mut BloomFilter;

    Assert!((*col_a).bv_attno == (*col_b).bv_attno);
    Assert!(!(*col_a).bv_allnulls && !(*col_b).bv_allnulls);

    filter_a = PG_DETOAST_DATUM(*(*col_a).bv_values.add(0)) as *mut BloomFilter;
    filter_b = PG_DETOAST_DATUM(*(*col_b).bv_values.add(0)) as *mut BloomFilter;

    /* make sure the filters use the same parameters */
    Assert!(!filter_a.is_null() && !filter_b.is_null());
    Assert!((*filter_a).nbits == (*filter_b).nbits);
    Assert!((*filter_a).nhashes == (*filter_b).nhashes);
    Assert!((*filter_a).nbits > 0 && (*filter_a).nbits % 8 == 0);

    /* uint32 / int is computed in uint32, converted to int */
    nbytes = ((*filter_a).nbits / 8) as c_int;

    /* simply OR the bitmaps */
    i = 0;
    while i < nbytes {
        *filter_data(filter_a, i as usize) = (*filter_data(filter_a, i as usize) as c_int
            | *filter_data(filter_b, i as usize) as c_int)
            as c_char;
        i += 1;
    }

    /* update the number of bits set in the filter */
    /* the uint64 is converted to uint32 */
    (*filter_a).nbits_set =
        pg_popcount((&raw const (*filter_a).data) as *const c_char, nbytes) as uint32;

    /* if we decompressed filter_a, update the summary */
    if PointerGetDatum(filter_a) != *(*col_a).bv_values.add(0) {
        pfree(DatumGetPointer(*(*col_a).bv_values.add(0)));
        *(*col_a).bv_values.add(0) = PointerGetDatum(filter_a);
    }

    /* also free filter_b, if it was decompressed */
    if PointerGetDatum(filter_b) != *(*col_b).bv_values.add(0) {
        pfree(filter_b as *mut c_void);
    }

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * Cache and return inclusion opclass support procedure
 *
 * Return the procedure corresponding to the given function support number
 * or null if it does not exist.
 */
unsafe fn bloom_get_procinfo(
    bdesc: *mut BrinDesc,
    attno: uint16,
    procnum: uint16,
) -> *mut FmgrInfo {
    pg_func!(bloom_get_procinfo);

    let opaque: *mut BloomOpaque;
    /* uint16 - int is computed in int, converted back to uint16 */
    let basenum: uint16 = (procnum as c_int - PROCNUM_BASE) as uint16;

    /*
     * We cache these in the opaque struct, to avoid repetitive syscache
     * lookups.
     */
    opaque = (*bd_info(bdesc, attno as c_int - 1)).oi_opaque as *mut BloomOpaque;

    if (*extra_procinfo(opaque, basenum as c_int)).fn_oid == InvalidOid {
        /* the uint16 attno is converted to AttrNumber */
        if RegProcedureIsValid(index_getprocid(
            (*bdesc).bd_index,
            attno as AttrNumber,
            procnum,
        )) {
            fmgr_info_copy(
                extra_procinfo(opaque, basenum as c_int),
                index_getprocinfo((*bdesc).bd_index, attno as AttrNumber, procnum),
                (*bdesc).bd_context,
            );
        } else {
            /* the uint16s are promoted to int for %d */
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg_internal!("invalid opclass definition"),
                errdetail_internal!(
                    "The operator class is missing support function %d for column %d.",
                    procnum as c_int,
                    attno as c_int
                )
            );
        }
    }

    extra_procinfo(opaque, basenum as c_int)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_bloom_options(fcinfo: FunctionCallInfo) -> Datum {
    let relopts: *mut local_relopts = PG_GETARG_POINTER(fcinfo, 0) as *mut local_relopts;

    init_local_reloptions(relopts, size_of::<BloomOptions>());

    /* INT_MAX is converted to double; the size_t offset to int */
    add_local_real_reloption(
        relopts,
        c"n_distinct_per_range".as_ptr(),
        c"number of distinct items expected in a BRIN page range".as_ptr(),
        BLOOM_DEFAULT_NDISTINCT_PER_RANGE,
        -1.0,
        c_int::MAX as f64,
        offset_of!(BloomOptions, nDistinctPerRange) as c_int,
    );

    add_local_real_reloption(
        relopts,
        c"false_positive_rate".as_ptr(),
        c"desired false-positive rate for the bloom filters".as_ptr(),
        BLOOM_DEFAULT_FALSE_POSITIVE_RATE,
        BLOOM_MIN_FALSE_POSITIVE_RATE,
        BLOOM_MAX_FALSE_POSITIVE_RATE,
        offset_of!(BloomOptions, falsePositiveRate) as c_int,
    );

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * brin_bloom_summary_in
 *		- input routine for type brin_bloom_summary.
 *
 * brin_bloom_summary is only used internally to represent summaries
 * in BRIN bloom indexes, so it has no operations of its own, and we
 * disallow input too.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn brin_bloom_summary_in(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(brin_bloom_summary_in);

    /*
     * brin_bloom_summary stores the data in binary form and parsing text
     * input is not needed, so disallow this.
     */
    ereport!(
        ERROR,
        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
        errmsg!(
            "cannot accept a value of type %s",
            c"pg_brin_bloom_summary".as_ptr()
        )
    );

    /* PG_RETURN_VOID(); keep compiler quiet */
}

/*
 * brin_bloom_summary_out
 *		- output routine for type brin_bloom_summary.
 *
 * BRIN bloom summaries are serialized into a bytea value, but we want
 * to output something nicer humans can understand.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_bloom_summary_out(fcinfo: FunctionCallInfo) -> Datum {
    let filter: *mut BloomFilter;
    let mut str: MaybeUninit<StringInfoData> = MaybeUninit::uninit();

    /* detoast the data to get value with a full 4B header */
    filter = PG_DETOAST_DATUM(PG_GETARG_DATUM(fcinfo, 0)) as *mut BloomFilter;

    initStringInfo(str.as_mut_ptr());
    appendStringInfoChar(str.as_mut_ptr(), b'{' as c_char);

    /* the uint8 is promoted to int and passed to %u */
    appendStringInfo!(
        str.as_mut_ptr(),
        "mode: hashed  nhashes: %u  nbits: %u  nbits_set: %u",
        (*filter).nhashes as c_int as c_uint,
        (*filter).nbits as c_uint,
        (*filter).nbits_set as c_uint
    );

    appendStringInfoChar(str.as_mut_ptr(), b'}' as c_char);

    CStringGetDatum((*str.as_ptr()).data)
}

/*
 * brin_bloom_summary_recv
 *		- binary input routine for type brin_bloom_summary.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn brin_bloom_summary_recv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(brin_bloom_summary_recv);

    ereport!(
        ERROR,
        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
        errmsg!(
            "cannot accept a value of type %s",
            c"pg_brin_bloom_summary".as_ptr()
        )
    );

    /* PG_RETURN_VOID(); keep compiler quiet */
}

/*
 * brin_bloom_summary_send
 *		- binary output routine for type brin_bloom_summary.
 *
 * BRIN bloom summaries are serialized in a bytea value (although the
 * type is named differently), so let's just send that.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_bloom_summary_send(fcinfo: FunctionCallInfo) -> Datum {
    byteasend(fcinfo)
}
