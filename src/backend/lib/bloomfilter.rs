/*-------------------------------------------------------------------------
 *
 * bloomfilter.rs
 *		Space-efficient set membership testing
 *
 * A Bloom filter is a probabilistic data structure that is used to test an
 * element's membership of a set.  False positives are possible, but false
 * negatives are not; a test of membership of the set returns either "possibly
 * in set" or "definitely not in set".  This is typically very space efficient,
 * which can be a decisive advantage.
 *
 * Elements can be added to the set, but not removed.  The more elements that
 * are added, the larger the probability of false positives.  Caller must hint
 * an estimated total size of the set when the Bloom filter is initialized.
 * This is used to balance the use of memory against the final false positive
 * rate.
 *
 * The implementation is well suited to data synchronization problems between
 * unordered sets, especially where predictable performance is important and
 * some false positives are acceptable.  It's also well suited to cache
 * filtering problems where a relatively small and/or low cardinality set is
 * fingerprinted, especially when many subsequent membership tests end up
 * indicating that values of interest are not present.  That should save the
 * caller many authoritative lookups, such as expensive probes of a much larger
 * on-disk structure.
 *
 * Copyright (c) 2018-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/lib/bloomfilter.rs
 *
 * Ported from bloomfilter.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar};
use core::mem::{offset_of, size_of};

use pg_sys::libc::{log, rint};
use pg_sys::*;

pg_check_decl!(bloom_create(_, _, _));
pg_check_decl!(bloom_free(_));
pg_check_decl!(bloom_add_element(_, _, _));
pg_check_decl!(bloom_lacks_element(_, _, _));
pg_check_decl!(bloom_prop_bits_set(_));

const MAX_HASH_FUNCS: c_int = 10;

/*
 * lib/bloomfilter.h declares bloom_filter as an incomplete type, which the
 * bindings carry as an opaque struct, pg_sys::bloom_filter.  Rust cannot
 * complete a type that another crate declared, so the definition here is a
 * type of its own, which shadows the opaque one in this file.  The exported
 * functions take and return pg_sys::bloom_filter, as their declarations say,
 * and convert the pointer on the way in or out.
 */
#[repr(C)]
struct bloom_filter {
    /* K hash functions are used, seeded by caller's seed */
    k_hash_funcs: c_int,
    seed: uint64,
    /* m is bitset size, in bits.  Must be a power of two <= 2^32.  */
    m: uint64,
    bitset: [c_uchar; 0], /* FLEXIBLE_ARRAY_MEMBER */
}

/*
 * Create Bloom filter in caller's memory context.  We aim for a false positive
 * rate of between 1% and 2% when bitset size is not constrained by memory
 * availability.
 *
 * total_elems is an estimate of the final size of the set.  It should be
 * approximately correct, but the implementation can cope well with it being
 * off by perhaps a factor of five or more.  See "Bloom Filters in
 * Probabilistic Verification" (Dillinger & Manolios, 2004) for details of why
 * this is the case.
 *
 * bloom_work_mem is sized in KB, in line with the general work_mem convention.
 * This determines the size of the underlying bitset (trivial bookkeeping space
 * isn't counted).  The bitset is always sized as a power of two number of
 * bits, and the largest possible bitset is 512MB (2^32 bits).  The
 * implementation allocates only enough memory to target its standard false
 * positive rate, using a simple formula with caller's total_elems estimate as
 * an input.  The bitset might be as small as 1MB, even when bloom_work_mem is
 * much higher.
 *
 * The Bloom filter is seeded using a value provided by the caller.  Using a
 * distinct seed value on every call makes it unlikely that the same false
 * positives will reoccur when the same set is fingerprinted a second time.
 * Callers that don't care about this pass a constant as their seed, typically
 * 0.  Callers can also use a pseudo-random seed, eg from pg_prng_uint64().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bloom_create(
    total_elems: int64,
    bloom_work_mem: c_int,
    seed: uint64,
) -> *mut pg_sys::bloom_filter {
    let filter: *mut bloom_filter;
    let bloom_power: c_int;
    let mut bitset_bytes: uint64;
    let bitset_bits: uint64;

    /*
     * Aim for two bytes per element; this is sufficient to get a false
     * positive rate below 1%, independent of the size of the bitset or total
     * number of elements.  Also, if rounding down the size of the bitset to
     * the next lowest power of two turns out to be a significant drop, the
     * false positive rate still won't exceed 2% in almost all cases.
     */
    bitset_bytes = Min(
        (bloom_work_mem as uint64).wrapping_mul(1024),
        total_elems.wrapping_mul(2) as uint64,
    );
    bitset_bytes = Max((1024 * 1024) as uint64, bitset_bytes);

    /*
     * Size in bits should be the highest power of two <= target.  bitset_bits
     * is uint64 because PG_UINT32_MAX is 2^32 - 1, not 2^32
     */
    bloom_power = my_bloom_power(bitset_bytes.wrapping_mul(BITS_PER_BYTE as uint64));
    /*
     * bloom_power is -1 if the multiplication above wrapped to zero.  The
     * shift is then undefined in C; wrapping_shl keeps it from trapping here.
     */
    bitset_bits = (1 as uint64).wrapping_shl(bloom_power as u32);
    bitset_bytes = bitset_bits / BITS_PER_BYTE as uint64;

    /* Allocate bloom filter with unset bitset */
    filter = palloc0(
        (offset_of!(bloom_filter, bitset) as uint64)
            .wrapping_add((size_of::<c_uchar>() as uint64).wrapping_mul(bitset_bytes))
            as Size,
    ) as *mut bloom_filter;
    (*filter).k_hash_funcs = optimal_k(bitset_bits, total_elems);
    (*filter).seed = seed;
    (*filter).m = bitset_bits;

    filter as *mut pg_sys::bloom_filter
}

/*
 * Free Bloom filter
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bloom_free(filter: *mut pg_sys::bloom_filter) {
    pfree(filter.cast());
}

/*
 * Add element to Bloom filter
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bloom_add_element(
    filter: *mut pg_sys::bloom_filter,
    elem: *mut c_uchar,
    len: usize,
) {
    let filter: *mut bloom_filter = filter as *mut bloom_filter;
    let mut hashes: [uint32; MAX_HASH_FUNCS as usize] = [0; MAX_HASH_FUNCS as usize];
    let mut i: c_int;

    k_hashes(filter, hashes.as_mut_ptr(), elem, len);

    /* Map a bit-wise address to a byte-wise address + bit offset */
    i = 0;
    while i < (*filter).k_hash_funcs {
        *(&raw mut (*filter).bitset)
            .cast::<c_uchar>()
            .add((*hashes.as_ptr().add(i as usize) >> 3) as usize) |=
            ((1 as c_int) << (*hashes.as_ptr().add(i as usize) & 7)) as c_uchar;
        i += 1;
    }
}

/*
 * Test if Bloom filter definitely lacks element.
 *
 * Returns true if the element is definitely not in the set of elements
 * observed by bloom_add_element().  Otherwise, returns false, indicating that
 * element is probably present in set.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bloom_lacks_element(
    filter: *mut pg_sys::bloom_filter,
    elem: *mut c_uchar,
    len: usize,
) -> bool {
    let filter: *mut bloom_filter = filter as *mut bloom_filter;
    let mut hashes: [uint32; MAX_HASH_FUNCS as usize] = [0; MAX_HASH_FUNCS as usize];
    let mut i: c_int;

    k_hashes(filter, hashes.as_mut_ptr(), elem, len);

    /* Map a bit-wise address to a byte-wise address + bit offset */
    i = 0;
    while i < (*filter).k_hash_funcs {
        if (*(&raw mut (*filter).bitset)
            .cast::<c_uchar>()
            .add((*hashes.as_ptr().add(i as usize) >> 3) as usize) as c_int
            & ((1 as c_int) << (*hashes.as_ptr().add(i as usize) & 7)))
            == 0
        {
            return true;
        }
        i += 1;
    }

    false
}

/*
 * What proportion of bits are currently set?
 *
 * Returns proportion, expressed as a multiplier of filter size.  That should
 * generally be close to 0.5, even when we have more than enough memory to
 * ensure a false positive rate within target 1% to 2% band, since more hash
 * functions are used as more memory is available per element.
 *
 * This is the only instrumentation that is low overhead enough to appear in
 * debug traces.  When debugging Bloom filter code, it's likely to be far more
 * interesting to directly test the false positive rate.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bloom_prop_bits_set(filter: *mut pg_sys::bloom_filter) -> f64 {
    let filter: *mut bloom_filter = filter as *mut bloom_filter;
    let bitset_bytes: c_int = ((*filter).m / BITS_PER_BYTE as uint64) as c_int;
    let bits_set: uint64 = pg_popcount((&raw mut (*filter).bitset).cast::<c_char>(), bitset_bytes);

    bits_set as f64 / (*filter).m as f64
}

/*
 * Which element in the sequence of powers of two is less than or equal to
 * target_bitset_bits?
 *
 * Value returned here must be generally safe as the basis for actual bitset
 * size.
 *
 * Bitset is never allowed to exceed 2 ^ 32 bits (512MB).  This is sufficient
 * for the needs of all current callers, and allows us to use 32-bit hash
 * functions.  It also makes it easy to stay under the MaxAllocSize restriction
 * (caller needs to leave room for non-bitset fields that appear before
 * flexible array member, so a 1GB bitset would use an allocation that just
 * exceeds MaxAllocSize).
 */
unsafe fn my_bloom_power(mut target_bitset_bits: uint64) -> c_int {
    let mut bloom_power: c_int = -1;

    while target_bitset_bits > 0 && bloom_power < 32 {
        bloom_power += 1;
        target_bitset_bits >>= 1;
    }

    bloom_power
}

/*
 * Determine optimal number of hash functions based on size of filter in bits,
 * and projected total number of elements.  The optimal number is the number
 * that minimizes the false positive rate.
 */
unsafe fn optimal_k(bitset_bits: uint64, total_elems: int64) -> c_int {
    let k: c_int = rint(log(2.0) * bitset_bits as f64 / total_elems as f64) as c_int;

    Max(1, Min(k, MAX_HASH_FUNCS))
}

/*
 * Generate k hash values for element.
 *
 * Caller passes array, which is filled-in with k values determined by hashing
 * caller's element.
 *
 * Only 2 real independent hash functions are actually used to support an
 * interface of up to MAX_HASH_FUNCS hash functions; enhanced double hashing is
 * used to make this work.  The main reason we prefer enhanced double hashing
 * to classic double hashing is that the latter has an issue with collisions
 * when using power of two sized bitsets.  See Dillinger & Manolios for full
 * details.
 */
unsafe fn k_hashes(filter: *mut bloom_filter, hashes: *mut uint32, elem: *mut c_uchar, len: usize) {
    let hash: uint64;
    let mut x: uint32;
    let mut y: uint32;
    let m: uint64;
    let mut i: c_int;

    /* Use 64-bit hashing to get two independent 32-bit hashes */
    hash = DatumGetUInt64(hash_any_extended(elem, len as c_int, (*filter).seed));
    x = hash as uint32;
    y = (hash >> 32) as uint32;
    m = (*filter).m;

    x = mod_m(x, m);
    y = mod_m(y, m);

    /* Accumulate hashes */
    *hashes.add(0) = x;
    i = 1;
    while i < (*filter).k_hash_funcs {
        x = mod_m(x.wrapping_add(y), m);
        y = mod_m(y.wrapping_add(i as uint32), m);

        *hashes.add(i as usize) = x;
        i += 1;
    }
}

/*
 * Calculate "val MOD m" inexpensively.
 *
 * Assumes that m (which is bitset size) is a power of two.
 *
 * Using a power of two number of bits for bitset size allows us to use bitwise
 * AND operations to calculate the modulo of a hash value.  It's also a simple
 * way of avoiding the modulo bias effect.
 */
#[inline]
unsafe fn mod_m(val: uint32, m: uint64) -> uint32 {
    Assert!(m <= PG_UINT32_MAX as uint64 + 1);
    Assert!((m.wrapping_sub(1) & m) == 0);

    (val as uint64 & m.wrapping_sub(1)) as uint32
}
