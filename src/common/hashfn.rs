/*-------------------------------------------------------------------------
 *
 * hashfn.rs
 *		Generic hashing functions, and hash functions for use in dynahash.c
 *		hashtables
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/common/hashfn.rs
 *
 * Ported from hashfn.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 * NOTES
 *	  It is expected that every bit of a hash function's 32-bit result is
 *	  as random as every other; failure to ensure this is likely to lead
 *	  to poor performance of hash tables.  In most cases a hash
 *	  function should use hash_bytes() or its variant hash_bytes_uint32(),
 *	  or the wrappers hash_any() and hash_uint32 defined in hashfn.h.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_void};

use pg_sys::libc::strlen;
use pg_sys::*;

pg_check_decl!(hash_bytes(_, _));
pg_check_decl!(hash_bytes_extended(_, _, _));
pg_check_decl!(hash_bytes_uint32(_));
pg_check_decl!(hash_bytes_uint32_extended(_, _));
pg_check_decl!(string_hash(_, _));
pg_check_decl!(tag_hash(_, _));
pg_check_decl!(uint32_hash(_, _));

/*
 * This hash function was written by Bob Jenkins
 * (bob_jenkins@burtleburtle.net), and superficially adapted
 * for PostgreSQL by Neil Conway. For more information on this
 * hash function, see http://burtleburtle.net/bob/hash/doobs.html,
 * or Bob's article in Dr. Dobb's Journal, Sept. 1997.
 *
 * In the current code, we have adopted Bob's 2006 update of his hash
 * function to fetch the data a word at a time when it is suitably aligned.
 * This makes for a useful speedup, at the cost of having to maintain
 * four code paths (aligned vs unaligned, and little-endian vs big-endian).
 * It also uses two separate mixing functions mix() and final(), instead
 * of a slower multi-purpose function.
 */

/* Get a bit mask of the bits set in non-uint32 aligned addresses */
/* #define UINT32_ALIGN_MASK (sizeof(uint32) - 1): a size_t */
const UINT32_ALIGN_MASK: usize = size_of::<uint32>() - 1;

/* #define rot(x,k) pg_rotate_left32(x, k) */
#[inline(always)]
fn rot(x: uint32, k: c_int) -> uint32 {
    pg_rotate_left32(x, k)
}

/*----------
 * mix -- mix 3 32-bit values reversibly.
 *
 * This is reversible, so any information in (a,b,c) before mix() is
 * still in (a,b,c) after mix().
 *
 * If four pairs of (a,b,c) inputs are run through mix(), or through
 * mix() in reverse, there are at least 32 bits of the output that
 * are sometimes the same for one pair and different for another pair.
 * This was tested for:
 * * pairs that differed by one bit, by two bits, in any combination
 *	 of top bits of (a,b,c), or in any combination of bottom bits of
 *	 (a,b,c).
 * * "differ" is defined as +, -, ^, or ~^.  For + and -, I transformed
 *	 the output delta to a Gray code (a^(a>>1)) so a string of 1's (as
 *	 is commonly produced by subtraction) look like a single 1-bit
 *	 difference.
 * * the base values were pseudorandom, all zero but one bit set, or
 *	 all zero plus a counter that starts at zero.
 *
 * This does not achieve avalanche.  There are input bits of (a,b,c)
 * that fail to affect some output bits of (a,b,c), especially of a.  The
 * most thoroughly mixed value is c, but it doesn't really even achieve
 * avalanche in c.
 *
 * This allows some parallelism.  Read-after-writes are good at doubling
 * the number of bits affected, so the goal of mixing pulls in the opposite
 * direction from the goal of parallelism.  I did what I could.  Rotates
 * seem to cost as much as shifts on every machine I could lay my hands on,
 * and rotates are much kinder to the top and bottom bits, so I used rotates.
 *----------
 */
/*
 * The macro changes its three arguments, which are always the caller's
 * locals a, b and c: here they are passed by reference.  uint32 arithmetic
 * wraps.
 */
#[inline(always)]
fn mix(a: &mut uint32, b: &mut uint32, c: &mut uint32) {
    *a = a.wrapping_sub(*c);
    *a ^= rot(*c, 4);
    *c = c.wrapping_add(*b);
    *b = b.wrapping_sub(*a);
    *b ^= rot(*a, 6);
    *a = a.wrapping_add(*c);
    *c = c.wrapping_sub(*b);
    *c ^= rot(*b, 8);
    *b = b.wrapping_add(*a);
    *a = a.wrapping_sub(*c);
    *a ^= rot(*c, 16);
    *c = c.wrapping_add(*b);
    *b = b.wrapping_sub(*a);
    *b ^= rot(*a, 19);
    *a = a.wrapping_add(*c);
    *c = c.wrapping_sub(*b);
    *c ^= rot(*b, 4);
    *b = b.wrapping_add(*a);
}

/*----------
 * final -- final mixing of 3 32-bit values (a,b,c) into c
 *
 * Pairs of (a,b,c) values differing in only a few bits will usually
 * produce values of c that look totally different.  This was tested for
 * * pairs that differed by one bit, by two bits, in any combination
 *	 of top bits of (a,b,c), or in any combination of bottom bits of
 *	 (a,b,c).
 * * "differ" is defined as +, -, ^, or ~^.  For + and -, I transformed
 *	 the output delta to a Gray code (a^(a>>1)) so a string of 1's (as
 *	 is commonly produced by subtraction) look like a single 1-bit
 *	 difference.
 * * the base values were pseudorandom, all zero but one bit set, or
 *	 all zero plus a counter that starts at zero.
 *
 * The use of separate functions for mix() and final() allow for a
 * substantial performance increase since final() does not need to
 * do well in reverse, but is does need to affect all output bits.
 * mix(), on the other hand, does not need to affect all output
 * bits (affecting 32 bits is enough).  The original hash function had
 * a single mixing operation that had to satisfy both sets of requirements
 * and was slower as a result.
 *----------
 */
/*
 * `final` is a reserved word in Rust: the macro final(a,b,c) is the
 * function final_.  As mix().
 */
#[inline(always)]
fn final_(a: &mut uint32, b: &mut uint32, c: &mut uint32) {
    *c ^= *b;
    *c = c.wrapping_sub(rot(*b, 14));
    *a ^= *c;
    *a = a.wrapping_sub(rot(*c, 11));
    *b ^= *a;
    *b = b.wrapping_sub(rot(*a, 25));
    *c ^= *b;
    *c = c.wrapping_sub(rot(*b, 16));
    *a ^= *c;
    *a = a.wrapping_sub(rot(*c, 4));
    *b ^= *a;
    *b = b.wrapping_sub(rot(*a, 14));
    *c ^= *b;
    *c = c.wrapping_sub(rot(*b, 24));
}

/*
 * The C's switch statements on the number of bytes left fall through
 * (pg_fallthrough) from each case to the next, down to the next break; here
 * each arm repeats the code of the cases it falls into (port/RULES.md,
 * section 8).  len is at most 11 there; for 0 no case matches.
 */

/*
 * hash_bytes() -- hash a variable-length key into a 32-bit value
 *		k		: the key (the unaligned variable-length array of bytes)
 *		len		: the length of the key, counting by bytes
 *
 * Returns a uint32 value.  Every bit of the key affects every bit of
 * the return value.  Every 1-bit and 2-bit delta achieves avalanche.
 * About 6*len+35 instructions. The best hash table sizes are powers
 * of 2.  There is no need to do mod a prime (mod is sooo slow!).
 * If you need less than 32 bits, use a bitmask.
 *
 * This procedure must never throw elog(ERROR); the ResourceOwner code
 * relies on this not to fail.
 *
 * Note: we could easily change this function to return a 64-bit hash value
 * by using the final values of both b and c.  b is perhaps a little less
 * well mixed than c, however.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_bytes(mut k: *const c_uchar, keylen: c_int) -> uint32 {
    let mut a: uint32;
    let mut b: uint32;
    let mut c: uint32;
    let mut len: uint32;

    /* Set up the internal state */
    len = keylen as uint32;
    c = 0x9e3779b9_u32.wrapping_add(len).wrapping_add(3923095);
    b = c;
    a = b;

    /* If the source pointer is word-aligned, we use word-wide fetches */
    /* (uintptr_t) k: usize, which is uintptr_t and size_t here */
    if (k as usize & UINT32_ALIGN_MASK) == 0 {
        /* Code path for aligned source data */
        let mut ka: *const uint32 = k as *const uint32;

        /*
         * PERF: aligned keys of 20 and 16 bytes (buffer tags, local lock
         * tags, lock tags) go straight through: the one round of the loop
         * below, then its arm for the 8 or 4 bytes left, which add whole
         * words on either byte order.  The same operations in the same
         * order, without the loop test and the jump on len.
         */
        if len == 20 || len == 16 {
            a = a.wrapping_add(*ka.add(0));
            b = b.wrapping_add(*ka.add(1));
            c = c.wrapping_add(*ka.add(2));
            mix(&mut a, &mut b, &mut c);
            if len == 20 {
                b = b.wrapping_add(*ka.add(4));
            }
            a = a.wrapping_add(*ka.add(3));
            final_(&mut a, &mut b, &mut c);
            return c;
        }

        /* handle most of the key */
        while len >= 12 {
            a = a.wrapping_add(*ka.add(0));
            b = b.wrapping_add(*ka.add(1));
            c = c.wrapping_add(*ka.add(2));
            mix(&mut a, &mut b, &mut c);
            ka = ka.add(3);
            len -= 12;
        }

        /* handle the last 11 bytes */
        k = ka as *const c_uchar;
        #[cfg(WORDS_BIGENDIAN)]
        match len {
            11 => {
                c = c.wrapping_add((*k.add(10) as uint32) << 8);
                /* pg_fallthrough; */
                c = c.wrapping_add((*k.add(9) as uint32) << 16);
                /* pg_fallthrough; */
                c = c.wrapping_add((*k.add(8) as uint32) << 24);
                /* pg_fallthrough; */
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add(*ka.add(1));
                a = a.wrapping_add(*ka.add(0));
            }
            10 => {
                c = c.wrapping_add((*k.add(9) as uint32) << 16);
                /* pg_fallthrough; */
                c = c.wrapping_add((*k.add(8) as uint32) << 24);
                /* pg_fallthrough; */
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add(*ka.add(1));
                a = a.wrapping_add(*ka.add(0));
            }
            9 => {
                c = c.wrapping_add((*k.add(8) as uint32) << 24);
                /* pg_fallthrough; */
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add(*ka.add(1));
                a = a.wrapping_add(*ka.add(0));
            }
            8 => {
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add(*ka.add(1));
                a = a.wrapping_add(*ka.add(0));
            }
            7 => {
                b = b.wrapping_add((*k.add(6) as uint32) << 8);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(5) as uint32) << 16);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(4) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add(*ka.add(0));
            }
            6 => {
                b = b.wrapping_add((*k.add(5) as uint32) << 16);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(4) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add(*ka.add(0));
            }
            5 => {
                b = b.wrapping_add((*k.add(4) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add(*ka.add(0));
            }
            4 => {
                a = a.wrapping_add(*ka.add(0));
            }
            3 => {
                a = a.wrapping_add((*k.add(2) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(0) as uint32) << 24);
                /* case 0: nothing left to add */
            }
            2 => {
                a = a.wrapping_add((*k.add(1) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(0) as uint32) << 24);
                /* case 0: nothing left to add */
            }
            1 => {
                a = a.wrapping_add((*k.add(0) as uint32) << 24);
                /* case 0: nothing left to add */
            }
            _ => {}
        }
        #[cfg(not(WORDS_BIGENDIAN))] /* !WORDS_BIGENDIAN */
        match len {
            11 => {
                c = c.wrapping_add((*k.add(10) as uint32) << 24);
                /* pg_fallthrough; */
                c = c.wrapping_add((*k.add(9) as uint32) << 16);
                /* pg_fallthrough; */
                c = c.wrapping_add((*k.add(8) as uint32) << 8);
                /* pg_fallthrough; */
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add(*ka.add(1));
                a = a.wrapping_add(*ka.add(0));
            }
            10 => {
                c = c.wrapping_add((*k.add(9) as uint32) << 16);
                /* pg_fallthrough; */
                c = c.wrapping_add((*k.add(8) as uint32) << 8);
                /* pg_fallthrough; */
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add(*ka.add(1));
                a = a.wrapping_add(*ka.add(0));
            }
            9 => {
                c = c.wrapping_add((*k.add(8) as uint32) << 8);
                /* pg_fallthrough; */
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add(*ka.add(1));
                a = a.wrapping_add(*ka.add(0));
            }
            8 => {
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add(*ka.add(1));
                a = a.wrapping_add(*ka.add(0));
            }
            7 => {
                b = b.wrapping_add((*k.add(6) as uint32) << 16);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(5) as uint32) << 8);
                /* pg_fallthrough; */
                b = b.wrapping_add(*k.add(4) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add(*ka.add(0));
            }
            6 => {
                b = b.wrapping_add((*k.add(5) as uint32) << 8);
                /* pg_fallthrough; */
                b = b.wrapping_add(*k.add(4) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add(*ka.add(0));
            }
            5 => {
                b = b.wrapping_add(*k.add(4) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add(*ka.add(0));
            }
            4 => {
                a = a.wrapping_add(*ka.add(0));
            }
            3 => {
                a = a.wrapping_add((*k.add(2) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(0) as uint32);
                /* case 0: nothing left to add */
            }
            2 => {
                a = a.wrapping_add((*k.add(1) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(0) as uint32);
                /* case 0: nothing left to add */
            }
            1 => {
                a = a.wrapping_add(*k.add(0) as uint32);
                /* case 0: nothing left to add */
            }
            _ => {}
        }
        /* WORDS_BIGENDIAN */
    } else {
        /* Code path for non-aligned source data */

        /* handle most of the key */
        while len >= 12 {
            #[cfg(WORDS_BIGENDIAN)]
            {
                a = a.wrapping_add(
                    *k.add(3) as uint32
                        + ((*k.add(2) as uint32) << 8)
                        + ((*k.add(1) as uint32) << 16)
                        + ((*k.add(0) as uint32) << 24),
                );
                b = b.wrapping_add(
                    *k.add(7) as uint32
                        + ((*k.add(6) as uint32) << 8)
                        + ((*k.add(5) as uint32) << 16)
                        + ((*k.add(4) as uint32) << 24),
                );
                c = c.wrapping_add(
                    *k.add(11) as uint32
                        + ((*k.add(10) as uint32) << 8)
                        + ((*k.add(9) as uint32) << 16)
                        + ((*k.add(8) as uint32) << 24),
                );
            }
            #[cfg(not(WORDS_BIGENDIAN))] /* !WORDS_BIGENDIAN */
            {
                a = a.wrapping_add(
                    *k.add(0) as uint32
                        + ((*k.add(1) as uint32) << 8)
                        + ((*k.add(2) as uint32) << 16)
                        + ((*k.add(3) as uint32) << 24),
                );
                b = b.wrapping_add(
                    *k.add(4) as uint32
                        + ((*k.add(5) as uint32) << 8)
                        + ((*k.add(6) as uint32) << 16)
                        + ((*k.add(7) as uint32) << 24),
                );
                c = c.wrapping_add(
                    *k.add(8) as uint32
                        + ((*k.add(9) as uint32) << 8)
                        + ((*k.add(10) as uint32) << 16)
                        + ((*k.add(11) as uint32) << 24),
                );
            }
            /* WORDS_BIGENDIAN */
            mix(&mut a, &mut b, &mut c);
            k = k.add(12);
            len -= 12;
        }

        /* handle the last 11 bytes */
        #[cfg(WORDS_BIGENDIAN)]
        match len {
            11 => {
                c = c.wrapping_add((*k.add(10) as uint32) << 8);
                /* pg_fallthrough; */
                c = c.wrapping_add((*k.add(9) as uint32) << 16);
                /* pg_fallthrough; */
                c = c.wrapping_add((*k.add(8) as uint32) << 24);
                /* pg_fallthrough; */
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add(*k.add(7) as uint32);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(6) as uint32) << 8);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(5) as uint32) << 16);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(4) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(3) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(0) as uint32) << 24);
                /* case 0: nothing left to add */
            }
            10 => {
                c = c.wrapping_add((*k.add(9) as uint32) << 16);
                /* pg_fallthrough; */
                c = c.wrapping_add((*k.add(8) as uint32) << 24);
                /* pg_fallthrough; */
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add(*k.add(7) as uint32);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(6) as uint32) << 8);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(5) as uint32) << 16);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(4) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(3) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(0) as uint32) << 24);
                /* case 0: nothing left to add */
            }
            9 => {
                c = c.wrapping_add((*k.add(8) as uint32) << 24);
                /* pg_fallthrough; */
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add(*k.add(7) as uint32);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(6) as uint32) << 8);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(5) as uint32) << 16);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(4) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(3) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(0) as uint32) << 24);
                /* case 0: nothing left to add */
            }
            8 => {
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add(*k.add(7) as uint32);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(6) as uint32) << 8);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(5) as uint32) << 16);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(4) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(3) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(0) as uint32) << 24);
                /* case 0: nothing left to add */
            }
            7 => {
                b = b.wrapping_add((*k.add(6) as uint32) << 8);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(5) as uint32) << 16);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(4) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(3) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(0) as uint32) << 24);
                /* case 0: nothing left to add */
            }
            6 => {
                b = b.wrapping_add((*k.add(5) as uint32) << 16);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(4) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(3) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(0) as uint32) << 24);
                /* case 0: nothing left to add */
            }
            5 => {
                b = b.wrapping_add((*k.add(4) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(3) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(0) as uint32) << 24);
                /* case 0: nothing left to add */
            }
            4 => {
                a = a.wrapping_add(*k.add(3) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(0) as uint32) << 24);
                /* case 0: nothing left to add */
            }
            3 => {
                a = a.wrapping_add((*k.add(2) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(0) as uint32) << 24);
                /* case 0: nothing left to add */
            }
            2 => {
                a = a.wrapping_add((*k.add(1) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(0) as uint32) << 24);
                /* case 0: nothing left to add */
            }
            1 => {
                a = a.wrapping_add((*k.add(0) as uint32) << 24);
                /* case 0: nothing left to add */
            }
            _ => {}
        }
        #[cfg(not(WORDS_BIGENDIAN))] /* !WORDS_BIGENDIAN */
        match len {
            11 => {
                c = c.wrapping_add((*k.add(10) as uint32) << 24);
                /* pg_fallthrough; */
                c = c.wrapping_add((*k.add(9) as uint32) << 16);
                /* pg_fallthrough; */
                c = c.wrapping_add((*k.add(8) as uint32) << 8);
                /* pg_fallthrough; */
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add((*k.add(7) as uint32) << 24);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(6) as uint32) << 16);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(5) as uint32) << 8);
                /* pg_fallthrough; */
                b = b.wrapping_add(*k.add(4) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(3) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(0) as uint32);
                /* case 0: nothing left to add */
            }
            10 => {
                c = c.wrapping_add((*k.add(9) as uint32) << 16);
                /* pg_fallthrough; */
                c = c.wrapping_add((*k.add(8) as uint32) << 8);
                /* pg_fallthrough; */
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add((*k.add(7) as uint32) << 24);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(6) as uint32) << 16);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(5) as uint32) << 8);
                /* pg_fallthrough; */
                b = b.wrapping_add(*k.add(4) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(3) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(0) as uint32);
                /* case 0: nothing left to add */
            }
            9 => {
                c = c.wrapping_add((*k.add(8) as uint32) << 8);
                /* pg_fallthrough; */
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add((*k.add(7) as uint32) << 24);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(6) as uint32) << 16);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(5) as uint32) << 8);
                /* pg_fallthrough; */
                b = b.wrapping_add(*k.add(4) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(3) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(0) as uint32);
                /* case 0: nothing left to add */
            }
            8 => {
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add((*k.add(7) as uint32) << 24);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(6) as uint32) << 16);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(5) as uint32) << 8);
                /* pg_fallthrough; */
                b = b.wrapping_add(*k.add(4) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(3) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(0) as uint32);
                /* case 0: nothing left to add */
            }
            7 => {
                b = b.wrapping_add((*k.add(6) as uint32) << 16);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(5) as uint32) << 8);
                /* pg_fallthrough; */
                b = b.wrapping_add(*k.add(4) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(3) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(0) as uint32);
                /* case 0: nothing left to add */
            }
            6 => {
                b = b.wrapping_add((*k.add(5) as uint32) << 8);
                /* pg_fallthrough; */
                b = b.wrapping_add(*k.add(4) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(3) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(0) as uint32);
                /* case 0: nothing left to add */
            }
            5 => {
                b = b.wrapping_add(*k.add(4) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(3) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(0) as uint32);
                /* case 0: nothing left to add */
            }
            4 => {
                a = a.wrapping_add((*k.add(3) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(0) as uint32);
                /* case 0: nothing left to add */
            }
            3 => {
                a = a.wrapping_add((*k.add(2) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(0) as uint32);
                /* case 0: nothing left to add */
            }
            2 => {
                a = a.wrapping_add((*k.add(1) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(0) as uint32);
                /* case 0: nothing left to add */
            }
            1 => {
                a = a.wrapping_add(*k.add(0) as uint32);
                /* case 0: nothing left to add */
            }
            _ => {}
        }
        /* WORDS_BIGENDIAN */
    }

    final_(&mut a, &mut b, &mut c);

    /* report the result */
    c
}

/*
 * hash_bytes_extended() -- hash into a 64-bit value, using an optional seed
 *		k		: the key (the unaligned variable-length array of bytes)
 *		len		: the length of the key, counting by bytes
 *		seed	: a 64-bit seed (0 means no seed)
 *
 * Returns a uint64 value.  Otherwise similar to hash_bytes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_bytes_extended(
    mut k: *const c_uchar,
    keylen: c_int,
    seed: uint64,
) -> uint64 {
    let mut a: uint32;
    let mut b: uint32;
    let mut c: uint32;
    let mut len: uint32;

    /* Set up the internal state */
    len = keylen as uint32;
    c = 0x9e3779b9_u32.wrapping_add(len).wrapping_add(3923095);
    b = c;
    a = b;

    /* If the seed is non-zero, use it to perturb the internal state. */
    if seed != 0 {
        /*
         * In essence, the seed is treated as part of the data being hashed,
         * but for simplicity, we pretend that it's padded with four bytes of
         * zeroes so that the seed constitutes a 12-byte chunk.
         */
        a = a.wrapping_add((seed >> 32) as uint32);
        b = b.wrapping_add(seed as uint32);
        mix(&mut a, &mut b, &mut c);
    }

    /* If the source pointer is word-aligned, we use word-wide fetches */
    /* (uintptr_t) k: usize, which is uintptr_t and size_t here */
    if (k as usize & UINT32_ALIGN_MASK) == 0 {
        /* Code path for aligned source data */
        let mut ka: *const uint32 = k as *const uint32;

        /* handle most of the key */
        while len >= 12 {
            a = a.wrapping_add(*ka.add(0));
            b = b.wrapping_add(*ka.add(1));
            c = c.wrapping_add(*ka.add(2));
            mix(&mut a, &mut b, &mut c);
            ka = ka.add(3);
            len -= 12;
        }

        /* handle the last 11 bytes */
        k = ka as *const c_uchar;
        #[cfg(WORDS_BIGENDIAN)]
        match len {
            11 => {
                c = c.wrapping_add((*k.add(10) as uint32) << 8);
                /* pg_fallthrough; */
                c = c.wrapping_add((*k.add(9) as uint32) << 16);
                /* pg_fallthrough; */
                c = c.wrapping_add((*k.add(8) as uint32) << 24);
                /* pg_fallthrough; */
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add(*ka.add(1));
                a = a.wrapping_add(*ka.add(0));
            }
            10 => {
                c = c.wrapping_add((*k.add(9) as uint32) << 16);
                /* pg_fallthrough; */
                c = c.wrapping_add((*k.add(8) as uint32) << 24);
                /* pg_fallthrough; */
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add(*ka.add(1));
                a = a.wrapping_add(*ka.add(0));
            }
            9 => {
                c = c.wrapping_add((*k.add(8) as uint32) << 24);
                /* pg_fallthrough; */
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add(*ka.add(1));
                a = a.wrapping_add(*ka.add(0));
            }
            8 => {
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add(*ka.add(1));
                a = a.wrapping_add(*ka.add(0));
            }
            7 => {
                b = b.wrapping_add((*k.add(6) as uint32) << 8);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(5) as uint32) << 16);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(4) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add(*ka.add(0));
            }
            6 => {
                b = b.wrapping_add((*k.add(5) as uint32) << 16);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(4) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add(*ka.add(0));
            }
            5 => {
                b = b.wrapping_add((*k.add(4) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add(*ka.add(0));
            }
            4 => {
                a = a.wrapping_add(*ka.add(0));
            }
            3 => {
                a = a.wrapping_add((*k.add(2) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(0) as uint32) << 24);
                /* case 0: nothing left to add */
            }
            2 => {
                a = a.wrapping_add((*k.add(1) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(0) as uint32) << 24);
                /* case 0: nothing left to add */
            }
            1 => {
                a = a.wrapping_add((*k.add(0) as uint32) << 24);
                /* case 0: nothing left to add */
            }
            _ => {}
        }
        #[cfg(not(WORDS_BIGENDIAN))] /* !WORDS_BIGENDIAN */
        match len {
            11 => {
                c = c.wrapping_add((*k.add(10) as uint32) << 24);
                /* pg_fallthrough; */
                c = c.wrapping_add((*k.add(9) as uint32) << 16);
                /* pg_fallthrough; */
                c = c.wrapping_add((*k.add(8) as uint32) << 8);
                /* pg_fallthrough; */
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add(*ka.add(1));
                a = a.wrapping_add(*ka.add(0));
            }
            10 => {
                c = c.wrapping_add((*k.add(9) as uint32) << 16);
                /* pg_fallthrough; */
                c = c.wrapping_add((*k.add(8) as uint32) << 8);
                /* pg_fallthrough; */
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add(*ka.add(1));
                a = a.wrapping_add(*ka.add(0));
            }
            9 => {
                c = c.wrapping_add((*k.add(8) as uint32) << 8);
                /* pg_fallthrough; */
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add(*ka.add(1));
                a = a.wrapping_add(*ka.add(0));
            }
            8 => {
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add(*ka.add(1));
                a = a.wrapping_add(*ka.add(0));
            }
            7 => {
                b = b.wrapping_add((*k.add(6) as uint32) << 16);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(5) as uint32) << 8);
                /* pg_fallthrough; */
                b = b.wrapping_add(*k.add(4) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add(*ka.add(0));
            }
            6 => {
                b = b.wrapping_add((*k.add(5) as uint32) << 8);
                /* pg_fallthrough; */
                b = b.wrapping_add(*k.add(4) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add(*ka.add(0));
            }
            5 => {
                b = b.wrapping_add(*k.add(4) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add(*ka.add(0));
            }
            4 => {
                a = a.wrapping_add(*ka.add(0));
            }
            3 => {
                a = a.wrapping_add((*k.add(2) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(0) as uint32);
                /* case 0: nothing left to add */
            }
            2 => {
                a = a.wrapping_add((*k.add(1) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(0) as uint32);
                /* case 0: nothing left to add */
            }
            1 => {
                a = a.wrapping_add(*k.add(0) as uint32);
                /* case 0: nothing left to add */
            }
            _ => {}
        }
        /* WORDS_BIGENDIAN */
    } else {
        /* Code path for non-aligned source data */

        /* handle most of the key */
        while len >= 12 {
            #[cfg(WORDS_BIGENDIAN)]
            {
                a = a.wrapping_add(
                    *k.add(3) as uint32
                        + ((*k.add(2) as uint32) << 8)
                        + ((*k.add(1) as uint32) << 16)
                        + ((*k.add(0) as uint32) << 24),
                );
                b = b.wrapping_add(
                    *k.add(7) as uint32
                        + ((*k.add(6) as uint32) << 8)
                        + ((*k.add(5) as uint32) << 16)
                        + ((*k.add(4) as uint32) << 24),
                );
                c = c.wrapping_add(
                    *k.add(11) as uint32
                        + ((*k.add(10) as uint32) << 8)
                        + ((*k.add(9) as uint32) << 16)
                        + ((*k.add(8) as uint32) << 24),
                );
            }
            #[cfg(not(WORDS_BIGENDIAN))] /* !WORDS_BIGENDIAN */
            {
                a = a.wrapping_add(
                    *k.add(0) as uint32
                        + ((*k.add(1) as uint32) << 8)
                        + ((*k.add(2) as uint32) << 16)
                        + ((*k.add(3) as uint32) << 24),
                );
                b = b.wrapping_add(
                    *k.add(4) as uint32
                        + ((*k.add(5) as uint32) << 8)
                        + ((*k.add(6) as uint32) << 16)
                        + ((*k.add(7) as uint32) << 24),
                );
                c = c.wrapping_add(
                    *k.add(8) as uint32
                        + ((*k.add(9) as uint32) << 8)
                        + ((*k.add(10) as uint32) << 16)
                        + ((*k.add(11) as uint32) << 24),
                );
            }
            /* WORDS_BIGENDIAN */
            mix(&mut a, &mut b, &mut c);
            k = k.add(12);
            len -= 12;
        }

        /* handle the last 11 bytes */
        #[cfg(WORDS_BIGENDIAN)]
        match len {
            11 => {
                c = c.wrapping_add((*k.add(10) as uint32) << 8);
                /* pg_fallthrough; */
                c = c.wrapping_add((*k.add(9) as uint32) << 16);
                /* pg_fallthrough; */
                c = c.wrapping_add((*k.add(8) as uint32) << 24);
                /* pg_fallthrough; */
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add(*k.add(7) as uint32);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(6) as uint32) << 8);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(5) as uint32) << 16);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(4) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(3) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(0) as uint32) << 24);
                /* case 0: nothing left to add */
            }
            10 => {
                c = c.wrapping_add((*k.add(9) as uint32) << 16);
                /* pg_fallthrough; */
                c = c.wrapping_add((*k.add(8) as uint32) << 24);
                /* pg_fallthrough; */
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add(*k.add(7) as uint32);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(6) as uint32) << 8);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(5) as uint32) << 16);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(4) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(3) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(0) as uint32) << 24);
                /* case 0: nothing left to add */
            }
            9 => {
                c = c.wrapping_add((*k.add(8) as uint32) << 24);
                /* pg_fallthrough; */
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add(*k.add(7) as uint32);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(6) as uint32) << 8);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(5) as uint32) << 16);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(4) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(3) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(0) as uint32) << 24);
                /* case 0: nothing left to add */
            }
            8 => {
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add(*k.add(7) as uint32);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(6) as uint32) << 8);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(5) as uint32) << 16);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(4) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(3) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(0) as uint32) << 24);
                /* case 0: nothing left to add */
            }
            7 => {
                b = b.wrapping_add((*k.add(6) as uint32) << 8);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(5) as uint32) << 16);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(4) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(3) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(0) as uint32) << 24);
                /* case 0: nothing left to add */
            }
            6 => {
                b = b.wrapping_add((*k.add(5) as uint32) << 16);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(4) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(3) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(0) as uint32) << 24);
                /* case 0: nothing left to add */
            }
            5 => {
                b = b.wrapping_add((*k.add(4) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(3) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(0) as uint32) << 24);
                /* case 0: nothing left to add */
            }
            4 => {
                a = a.wrapping_add(*k.add(3) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(0) as uint32) << 24);
                /* case 0: nothing left to add */
            }
            3 => {
                a = a.wrapping_add((*k.add(2) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(0) as uint32) << 24);
                /* case 0: nothing left to add */
            }
            2 => {
                a = a.wrapping_add((*k.add(1) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(0) as uint32) << 24);
                /* case 0: nothing left to add */
            }
            1 => {
                a = a.wrapping_add((*k.add(0) as uint32) << 24);
                /* case 0: nothing left to add */
            }
            _ => {}
        }
        #[cfg(not(WORDS_BIGENDIAN))] /* !WORDS_BIGENDIAN */
        match len {
            11 => {
                c = c.wrapping_add((*k.add(10) as uint32) << 24);
                /* pg_fallthrough; */
                c = c.wrapping_add((*k.add(9) as uint32) << 16);
                /* pg_fallthrough; */
                c = c.wrapping_add((*k.add(8) as uint32) << 8);
                /* pg_fallthrough; */
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add((*k.add(7) as uint32) << 24);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(6) as uint32) << 16);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(5) as uint32) << 8);
                /* pg_fallthrough; */
                b = b.wrapping_add(*k.add(4) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(3) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(0) as uint32);
                /* case 0: nothing left to add */
            }
            10 => {
                c = c.wrapping_add((*k.add(9) as uint32) << 16);
                /* pg_fallthrough; */
                c = c.wrapping_add((*k.add(8) as uint32) << 8);
                /* pg_fallthrough; */
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add((*k.add(7) as uint32) << 24);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(6) as uint32) << 16);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(5) as uint32) << 8);
                /* pg_fallthrough; */
                b = b.wrapping_add(*k.add(4) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(3) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(0) as uint32);
                /* case 0: nothing left to add */
            }
            9 => {
                c = c.wrapping_add((*k.add(8) as uint32) << 8);
                /* pg_fallthrough; */
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add((*k.add(7) as uint32) << 24);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(6) as uint32) << 16);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(5) as uint32) << 8);
                /* pg_fallthrough; */
                b = b.wrapping_add(*k.add(4) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(3) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(0) as uint32);
                /* case 0: nothing left to add */
            }
            8 => {
                /* the lowest byte of c is reserved for the length */
                b = b.wrapping_add((*k.add(7) as uint32) << 24);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(6) as uint32) << 16);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(5) as uint32) << 8);
                /* pg_fallthrough; */
                b = b.wrapping_add(*k.add(4) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(3) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(0) as uint32);
                /* case 0: nothing left to add */
            }
            7 => {
                b = b.wrapping_add((*k.add(6) as uint32) << 16);
                /* pg_fallthrough; */
                b = b.wrapping_add((*k.add(5) as uint32) << 8);
                /* pg_fallthrough; */
                b = b.wrapping_add(*k.add(4) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(3) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(0) as uint32);
                /* case 0: nothing left to add */
            }
            6 => {
                b = b.wrapping_add((*k.add(5) as uint32) << 8);
                /* pg_fallthrough; */
                b = b.wrapping_add(*k.add(4) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(3) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(0) as uint32);
                /* case 0: nothing left to add */
            }
            5 => {
                b = b.wrapping_add(*k.add(4) as uint32);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(3) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(0) as uint32);
                /* case 0: nothing left to add */
            }
            4 => {
                a = a.wrapping_add((*k.add(3) as uint32) << 24);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(2) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(0) as uint32);
                /* case 0: nothing left to add */
            }
            3 => {
                a = a.wrapping_add((*k.add(2) as uint32) << 16);
                /* pg_fallthrough; */
                a = a.wrapping_add((*k.add(1) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(0) as uint32);
                /* case 0: nothing left to add */
            }
            2 => {
                a = a.wrapping_add((*k.add(1) as uint32) << 8);
                /* pg_fallthrough; */
                a = a.wrapping_add(*k.add(0) as uint32);
                /* case 0: nothing left to add */
            }
            1 => {
                a = a.wrapping_add(*k.add(0) as uint32);
                /* case 0: nothing left to add */
            }
            _ => {}
        }
        /* WORDS_BIGENDIAN */
    }

    final_(&mut a, &mut b, &mut c);

    /* report the result */
    ((b as uint64) << 32) | c as uint64
}

/*
 * hash_bytes_uint32() -- hash a 32-bit value to a 32-bit value
 *
 * This has the same result as
 *		hash_bytes(&k, sizeof(uint32))
 * but is faster and doesn't force the caller to store k into memory.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_bytes_uint32(k: uint32) -> uint32 {
    let mut a: uint32;
    let mut b: uint32;
    let mut c: uint32;

    c = 0x9e3779b9_u32
        .wrapping_add(size_of::<uint32>() as uint32)
        .wrapping_add(3923095);
    b = c;
    a = b;
    a = a.wrapping_add(k);

    final_(&mut a, &mut b, &mut c);

    /* report the result */
    c
}

/*
 * hash_bytes_uint32_extended() -- hash 32-bit value to 64-bit value, with seed
 *
 * Like hash_bytes_uint32, this is a convenience function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_bytes_uint32_extended(k: uint32, seed: uint64) -> uint64 {
    let mut a: uint32;
    let mut b: uint32;
    let mut c: uint32;

    c = 0x9e3779b9_u32
        .wrapping_add(size_of::<uint32>() as uint32)
        .wrapping_add(3923095);
    b = c;
    a = b;

    if seed != 0 {
        a = a.wrapping_add((seed >> 32) as uint32);
        b = b.wrapping_add(seed as uint32);
        mix(&mut a, &mut b, &mut c);
    }

    a = a.wrapping_add(k);

    final_(&mut a, &mut b, &mut c);

    /* report the result */
    ((b as uint64) << 32) | c as uint64
}

/*
 * string_hash: hash function for keys that are NUL-terminated strings.
 *
 * NOTE: this is the default hash function if none is specified.
 */
/* its address is compared: a section of its own (port/RULES.md, section 3) */
#[unsafe(no_mangle)]
#[unsafe(link_section = pg_sys::fn_address_section!("strhash"))]
pub unsafe extern "C" fn string_hash(key: *const c_void, keysize: Size) -> uint32 {
    /*
     * If the string exceeds keysize-1 bytes, we want to hash only that many,
     * because when it is copied into the hash table it will be truncated at
     * that length.
     */
    let mut s_len: Size = strlen(key as *const c_char);

    s_len = Min(s_len, keysize.wrapping_sub(1));
    hash_bytes(key as *const c_uchar, s_len as c_int)
}

/*
 * tag_hash: hash function for fixed-size tag values
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tag_hash(key: *const c_void, keysize: Size) -> uint32 {
    hash_bytes(key as *const c_uchar, keysize as c_int)
}

/*
 * uint32_hash: hash function for keys that are uint32 or int32
 *
 * (tag_hash works for this case too, but is slower)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uint32_hash(key: *const c_void, keysize: Size) -> uint32 {
    Assert!(keysize == size_of::<uint32>());
    hash_bytes_uint32(*(key as *const uint32))
}
