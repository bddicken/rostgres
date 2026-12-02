/*-------------------------------------------------------------------------
 *
 * bitmapset.rs
 *	  PostgreSQL generic bitmap set package
 *
 * A bitmap set can represent any set of nonnegative integers, although
 * it is mainly intended for sets where the maximum value is not large,
 * say at most a few hundred.  By convention, we always represent a set with
 * the minimum possible number of words, i.e, there are never any trailing
 * zero words.  Enforcing this requires that an empty set is represented as
 * NULL.  Because an empty Bitmapset is represented as NULL, a non-NULL
 * Bitmapset always has at least 1 Bitmapword.  We can exploit this fact to
 * speed up various loops over the Bitmapset's words array by using "do while"
 * loops instead of "for" loops.  This means the code does not waste time
 * checking the loop condition before the first iteration.  For Bitmapsets
 * containing only a single word (likely the majority of them) this halves the
 * number of loop condition checks.
 *
 * Callers must ensure that the set returned by functions in this file which
 * adjust the members of an existing set is assigned to all pointers pointing
 * to that existing set.  No guarantees are made that we'll ever modify the
 * existing set in-place and return it.
 *
 * To help find bugs caused by callers failing to record the return value of
 * the function which manipulates an existing set, we support building with
 * REALLOCATE_BITMAPSETS.  This results in the set being reallocated each time
 * the set is altered and the existing being pfreed.  This is useful as if any
 * references still exist to the old set, we're more likely to notice as
 * any users of the old set will be accessing pfree'd memory.  This option is
 * only intended to be used for debugging.
 *
 * Copyright (c) 2003-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/nodes/bitmapset.rs
 *
 * Ported from bitmapset.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * REALLOCATE_BITMAPSETS is a developer-only symbol of pg_config_manual.h
 * (commented out there) that no supported build defines.  Its code is under
 * #[cfg(REALLOCATE_BITMAPSETS)] (RULES.md, section 8); build with
 * RUSTFLAGS="--cfg REALLOCATE_BITMAPSETS", together with a C build that
 * defines it, to turn it on.
 */

use core::ffi::{c_char, c_int, c_uchar, c_uint, c_void};
use core::mem::{offset_of, size_of};
use core::ops::{Div, Rem};

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(bms_copy(_));
pg_check_decl!(bms_equal(_, _));
pg_check_decl!(bms_compare(_, _));
pg_check_decl!(bms_make_singleton(_));
pg_check_decl!(bms_free(_));
pg_check_decl!(bms_union(_, _));
pg_check_decl!(bms_intersect(_, _));
pg_check_decl!(bms_difference(_, _));
pg_check_decl!(bms_is_subset(_, _));
pg_check_decl!(bms_subset_compare(_, _));
pg_check_decl!(bms_is_member(_, _));
pg_check_decl!(bms_member_index(_, _));
pg_check_decl!(bms_overlap(_, _));
pg_check_decl!(bms_overlap_list(_, _));
pg_check_decl!(bms_nonempty_difference(_, _));
pg_check_decl!(bms_singleton_member(_));
pg_check_decl!(bms_get_singleton_member(_, _));
pg_check_decl!(bms_num_members(_));
pg_check_decl!(bms_membership(_));
pg_check_decl!(bms_add_member(_, _));
pg_check_decl!(bms_del_member(_, _));
pg_check_decl!(bms_add_members(_, _));
pg_check_decl!(bms_replace_members(_, _));
pg_check_decl!(bms_add_range(_, _, _));
pg_check_decl!(bms_int_members(_, _));
pg_check_decl!(bms_del_members(_, _));
pg_check_decl!(bms_join(_, _));
pg_check_decl!(bms_next_member(_, _));
pg_check_decl!(bms_prev_member(_, _));
pg_check_decl!(bms_hash_value(_));
pg_check_decl!(bitmap_hash(_, _));
pg_check_decl!(bitmap_match(_, _, _));

/*
 * WORDNUM and BITNUM are applied to int members and, in bms_next_member and
 * bms_prev_member, to unsigned int bit numbers.  BITS_PER_BITMAPWORD is a
 * plain int constant, so the division is done in the operand's type: the
 * twins are generic in it (RULES.md, section 4).
 */
trait BitIndex: Copy + Div<Output = Self> + Rem<Output = Self> {
    /// BITS_PER_BITMAPWORD converted to the operand's type
    const BITS_PER_BITMAPWORD: Self;
}

impl BitIndex for c_int {
    const BITS_PER_BITMAPWORD: c_int = BITS_PER_BITMAPWORD;
}

impl BitIndex for c_uint {
    const BITS_PER_BITMAPWORD: c_uint = BITS_PER_BITMAPWORD as c_uint;
}

/// `#define WORDNUM(x)    ((x) / BITS_PER_BITMAPWORD)`
#[inline(always)]
fn WORDNUM<T: BitIndex>(x: T) -> T {
    x / T::BITS_PER_BITMAPWORD
}

/// `#define BITNUM(x)    ((x) % BITS_PER_BITMAPWORD)`
#[inline(always)]
fn BITNUM<T: BitIndex>(x: T) -> T {
    x % T::BITS_PER_BITMAPWORD
}

/// ```c
/// #define BITMAPSET_SIZE(nwords)    \
///     (offsetof(Bitmapset, words) + (nwords) * sizeof(bitmapword))
/// ```
///
/// The int word count is converted to size_t, and the arithmetic is done
/// in size_t, wrapping as in C.
#[inline(always)]
fn BITMAPSET_SIZE(nwords: c_int) -> Size {
    offset_of!(Bitmapset, words)
        .wrapping_add((nwords as Size).wrapping_mul(size_of::<bitmapword>()))
}

/// `a->words[i]`, as an lvalue.
///
/// The bindings carry the flexible array member `words` as a zero-length
/// field; this is the address of its element `i`.
#[inline(always)]
unsafe fn words(a: *const Bitmapset, i: c_int) -> *mut bitmapword {
    ((&raw const (*a).words) as *mut bitmapword).offset(i as isize)
}

/*----------
 * This is a well-known cute trick for isolating the rightmost one-bit
 * in a word.  It assumes two's complement arithmetic.  Consider any
 * nonzero value, and focus attention on the rightmost one.  The value is
 * then something like
 *				xxxxxx10000
 * where x's are unspecified bits.  The two's complement negative is formed
 * by inverting all the bits and adding one.  Inversion gives
 *				yyyyyy01111
 * where each y is the inverse of the corresponding x.  Incrementing gives
 *				yyyyyy10000
 * and then ANDing with the original value gives
 *				00000010000
 * This works for all cases except original value = zero, where of course
 * we get zero.
 *----------
 */
/// `#define RIGHTMOST_ONE(x) ((signedbitmapword) (x) & -((signedbitmapword) (x)))`
///
/// The negation wraps for the most negative value, as it does in C under
/// -fwrapv.
#[inline(always)]
fn RIGHTMOST_ONE(x: bitmapword) -> signedbitmapword {
    (x as signedbitmapword) & (x as signedbitmapword).wrapping_neg()
}

/// `#define HAS_MULTIPLE_ONES(x)    ((bitmapword) RIGHTMOST_ONE(x) != (x))`
#[inline(always)]
fn HAS_MULTIPLE_ONES(x: bitmapword) -> bool {
    RIGHTMOST_ONE(x) as bitmapword != x
}

/*
 * bms_is_valid_set - for cassert builds to check for valid sets
 *
 * The C defines this function only under #ifdef USE_ASSERT_CHECKING.  Its
 * only callers are Asserts, which Assert! compiles in every build and
 * evaluates only when ASSERT_CHECKING is true, so the function is defined in
 * every build.
 */
unsafe fn bms_is_valid_set(a: *const Bitmapset) -> bool {
    /* NULL is the correct representation of an empty set */
    if a.is_null() {
        return true;
    }

    /* check the node tag is set correctly.  pfree'd pointer, maybe? */
    if !IsA(a, T_Bitmapset) {
        return false;
    }

    /* trailing zero words are not allowed */
    if *words(a, (*a).nwords - 1) == 0 {
        return false;
    }

    true
}

/*
 * bms_copy_and_free
 *		Only required in REALLOCATE_BITMAPSETS builds.  Provide a simple way
 *		to return a freshly allocated set and pfree the original.
 *
 * Note: callers which accept multiple sets must be careful when calling this
 * function to clone one parameter as other parameters may point to the same
 * set.  A good option is to call this just before returning the resulting
 * set.
 */
#[cfg(REALLOCATE_BITMAPSETS)]
unsafe fn bms_copy_and_free(a: *mut Bitmapset) -> *mut Bitmapset {
    let c: *mut Bitmapset = bms_copy(a);

    bms_free(a);
    c
}

/*
 * bms_copy - make a palloc'd copy of a bitmapset
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bms_copy(a: *const Bitmapset) -> *mut Bitmapset {
    let result: *mut Bitmapset;
    let size: usize;

    Assert!(bms_is_valid_set(a));

    if a.is_null() {
        return core::ptr::null_mut();
    }

    size = BITMAPSET_SIZE((*a).nwords);
    result = palloc(size) as *mut Bitmapset;
    memcpy(result as *mut c_void, a as *const c_void, size);
    result
}

/*
 * bms_equal - are two bitmapsets equal? or both NULL?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bms_equal(a: *const Bitmapset, b: *const Bitmapset) -> bool {
    let mut i: c_int;

    Assert!(bms_is_valid_set(a));
    Assert!(bms_is_valid_set(b));

    /* Handle cases where either input is NULL */
    if a.is_null() {
        if b.is_null() {
            return true;
        }
        return false;
    } else if b.is_null() {
        return false;
    }

    /* can't be equal if the word counts don't match */
    if (*a).nwords != (*b).nwords {
        return false;
    }

    /* check each word matches */
    i = 0;
    loop {
        if *words(a, i) != *words(b, i) {
            return false;
        }
        i += 1;
        if i >= (*a).nwords {
            break;
        }
    }

    true
}

/*
 * bms_compare - qsort-style comparator for bitmapsets
 *
 * This guarantees to report values as equal iff bms_equal would say they are
 * equal.  Otherwise, the highest-numbered bit that is set in one value but
 * not the other determines the result.  (This rule means that, for example,
 * {6} is greater than {5}, which seems plausible.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bms_compare(a: *const Bitmapset, b: *const Bitmapset) -> c_int {
    let mut i: c_int;

    Assert!(bms_is_valid_set(a));
    Assert!(bms_is_valid_set(b));

    /* Handle cases where either input is NULL */
    if a.is_null() {
        return if b.is_null() { 0 } else { -1 };
    } else if b.is_null() {
        return 1;
    }

    /* the set with the most words must be greater */
    if (*a).nwords != (*b).nwords {
        return if (*a).nwords > (*b).nwords { 1 } else { -1 };
    }

    i = (*a).nwords - 1;
    loop {
        let aw: bitmapword = *words(a, i);
        let bw: bitmapword = *words(b, i);

        if aw != bw {
            return if aw > bw { 1 } else { -1 };
        }
        i -= 1;
        if i < 0 {
            break;
        }
    }
    0
}

/*
 * bms_make_singleton - build a bitmapset containing a single member
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bms_make_singleton(x: c_int) -> *mut Bitmapset {
    pg_func!(bms_make_singleton);
    let result: *mut Bitmapset;
    let wordnum: c_int;
    let bitnum: c_int;

    if x < 0 {
        elog!(ERROR, "negative bitmapset member not allowed");
    }
    wordnum = WORDNUM(x);
    bitnum = BITNUM(x);
    result = palloc0(BITMAPSET_SIZE(wordnum + 1)) as *mut Bitmapset;
    (*result).type_ = T_Bitmapset;
    (*result).nwords = wordnum + 1;
    *words(result, wordnum) = (1 as bitmapword) << bitnum;
    result
}

/*
 * bms_free - free a bitmapset
 *
 * Same as pfree except for allowing NULL input
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bms_free(a: *mut Bitmapset) {
    if !a.is_null() {
        pfree(a as *mut c_void);
    }
}

/*
 * bms_union - create and return a new set containing all members from both
 * input sets.  Both inputs are left unmodified.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bms_union(a: *const Bitmapset, b: *const Bitmapset) -> *mut Bitmapset {
    let result: *mut Bitmapset;
    let other: *const Bitmapset;
    let otherlen: c_int;
    let mut i: c_int;

    Assert!(bms_is_valid_set(a));
    Assert!(bms_is_valid_set(b));

    /* Handle cases where either input is NULL */
    if a.is_null() {
        return bms_copy(b);
    }
    if b.is_null() {
        return bms_copy(a);
    }
    /* Identify shorter and longer input; copy the longer one */
    if (*a).nwords <= (*b).nwords {
        result = bms_copy(b);
        other = a;
    } else {
        result = bms_copy(a);
        other = b;
    }
    /* And union the shorter input into the result */
    otherlen = (*other).nwords;
    i = 0;
    loop {
        *words(result, i) |= *words(other, i);
        i += 1;
        if i >= otherlen {
            break;
        }
    }
    result
}

/*
 * bms_intersect - create and return a new set containing members which both
 * input sets have in common.  Both inputs are left unmodified.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bms_intersect(a: *const Bitmapset, b: *const Bitmapset) -> *mut Bitmapset {
    let result: *mut Bitmapset;
    let other: *const Bitmapset;
    let mut lastnonzero: c_int;
    let resultlen: c_int;
    let mut i: c_int;

    Assert!(bms_is_valid_set(a));
    Assert!(bms_is_valid_set(b));

    /* Handle cases where either input is NULL */
    if a.is_null() || b.is_null() {
        return core::ptr::null_mut();
    }

    /* Identify shorter and longer input; copy the shorter one */
    if (*a).nwords <= (*b).nwords {
        result = bms_copy(a);
        other = b;
    } else {
        result = bms_copy(b);
        other = a;
    }
    /* And intersect the longer input with the result */
    resultlen = (*result).nwords;
    lastnonzero = -1;
    i = 0;
    loop {
        *words(result, i) &= *words(other, i);

        if *words(result, i) != 0 {
            lastnonzero = i;
        }
        i += 1;
        if i >= resultlen {
            break;
        }
    }
    /* If we computed an empty result, we must return NULL */
    if lastnonzero == -1 {
        pfree(result as *mut c_void);
        return core::ptr::null_mut();
    }

    /* get rid of trailing zero words */
    (*result).nwords = lastnonzero + 1;
    result
}

/*
 * bms_difference - create and return a new set containing all the members of
 * 'a' without the members of 'b'.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bms_difference(
    a: *const Bitmapset,
    b: *const Bitmapset,
) -> *mut Bitmapset {
    let result: *mut Bitmapset;
    let mut i: c_int;

    Assert!(bms_is_valid_set(a));
    Assert!(bms_is_valid_set(b));

    /* Handle cases where either input is NULL */
    if a.is_null() {
        return core::ptr::null_mut();
    }
    if b.is_null() {
        return bms_copy(a);
    }

    /*
     * In Postgres' usage, an empty result is a very common case, so it's
     * worth optimizing for that by testing bms_nonempty_difference().  This
     * saves us a palloc/pfree cycle compared to checking after-the-fact.
     */
    if !bms_nonempty_difference(a, b) {
        return core::ptr::null_mut();
    }

    /* Copy the left input */
    result = bms_copy(a);

    /* And remove b's bits from result */
    if (*result).nwords > (*b).nwords {
        /*
         * We'll never need to remove trailing zero words when 'a' has more
         * words than 'b' as the additional words must be non-zero.
         */
        i = 0;
        loop {
            *words(result, i) &= !*words(b, i);
            i += 1;
            if i >= (*b).nwords {
                break;
            }
        }
    } else {
        let mut lastnonzero: c_int = -1;

        /* we may need to remove trailing zero words from the result. */
        i = 0;
        loop {
            *words(result, i) &= !*words(b, i);

            /* remember the last non-zero word */
            if *words(result, i) != 0 {
                lastnonzero = i;
            }
            i += 1;
            if i >= (*result).nwords {
                break;
            }
        }

        /* trim off trailing zero words */
        (*result).nwords = lastnonzero + 1;
    }
    Assert!((*result).nwords != 0);

    /* Need not check for empty result, since we handled that case above */
    result
}

/*
 * bms_is_subset - is A a subset of B?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bms_is_subset(a: *const Bitmapset, b: *const Bitmapset) -> bool {
    let mut i: c_int;

    Assert!(bms_is_valid_set(a));
    Assert!(bms_is_valid_set(b));

    /* Handle cases where either input is NULL */
    if a.is_null() {
        return true; /* empty set is a subset of anything */
    }
    if b.is_null() {
        return false;
    }

    /* 'a' can't be a subset of 'b' if it contains more words */
    if (*a).nwords > (*b).nwords {
        return false;
    }

    /* Check all 'a' members are set in 'b' */
    i = 0;
    loop {
        if (*words(a, i) & !*words(b, i)) != 0 {
            return false;
        }
        i += 1;
        if i >= (*a).nwords {
            break;
        }
    }
    true
}

/*
 * bms_subset_compare - compare A and B for equality/subset relationships
 *
 * This is more efficient than testing bms_is_subset in both directions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bms_subset_compare(
    a: *const Bitmapset,
    b: *const Bitmapset,
) -> BMS_Comparison {
    let mut result: BMS_Comparison;
    let shortlen: c_int;
    let mut i: c_int;

    Assert!(bms_is_valid_set(a));
    Assert!(bms_is_valid_set(b));

    /* Handle cases where either input is NULL */
    if a.is_null() {
        if b.is_null() {
            return BMS_EQUAL;
        }
        return BMS_SUBSET1;
    }
    if b.is_null() {
        return BMS_SUBSET2;
    }

    /* Check common words */
    result = BMS_EQUAL; /* status so far */
    shortlen = Min((*a).nwords, (*b).nwords);
    i = 0;
    loop {
        let aword: bitmapword = *words(a, i);
        let bword: bitmapword = *words(b, i);

        if (aword & !bword) != 0 {
            /* a is not a subset of b */
            if result == BMS_SUBSET1 {
                return BMS_DIFFERENT;
            }
            result = BMS_SUBSET2;
        }
        if (bword & !aword) != 0 {
            /* b is not a subset of a */
            if result == BMS_SUBSET2 {
                return BMS_DIFFERENT;
            }
            result = BMS_SUBSET1;
        }
        i += 1;
        if i >= shortlen {
            break;
        }
    }
    /* Check extra words */
    if (*a).nwords > (*b).nwords {
        /* if a has more words then a is not a subset of b */
        if result == BMS_SUBSET1 {
            return BMS_DIFFERENT;
        }
        return BMS_SUBSET2;
    } else if (*a).nwords < (*b).nwords {
        /* if b has more words then b is not a subset of a */
        if result == BMS_SUBSET2 {
            return BMS_DIFFERENT;
        }
        return BMS_SUBSET1;
    }
    result
}

/*
 * bms_is_member - is X a member of A?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bms_is_member(x: c_int, a: *const Bitmapset) -> bool {
    pg_func!(bms_is_member);
    let wordnum: c_int;
    let bitnum: c_int;

    Assert!(bms_is_valid_set(a));

    /* XXX better to just return false for x<0 ? */
    if x < 0 {
        elog!(ERROR, "negative bitmapset member not allowed");
    }
    if a.is_null() {
        return false;
    }

    wordnum = WORDNUM(x);
    bitnum = BITNUM(x);
    if wordnum >= (*a).nwords {
        return false;
    }
    if (*words(a, wordnum) & ((1 as bitmapword) << bitnum)) != 0 {
        return true;
    }
    false
}

/*
 * bms_member_index
 *		determine 0-based index of member x in the bitmap
 *
 * Returns (-1) when x is not a member.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bms_member_index(a: *mut Bitmapset, x: c_int) -> c_int {
    let bitnum: c_int;
    let wordnum: c_int;
    let mut result: c_int = 0;
    let mask: bitmapword;

    Assert!(bms_is_valid_set(a));

    /* return -1 if not a member of the bitmap */
    if !bms_is_member(x, a) {
        return -1;
    }

    wordnum = WORDNUM(x);
    bitnum = BITNUM(x);

    /* count bits in preceding words */
    /* int += uint64 is done in uint64 and converted back to int */
    result = (result as uint64).wrapping_add(pg_popcount(
        words(a, 0) as *const c_char,
        (wordnum as usize).wrapping_mul(size_of::<bitmapword>()) as c_int,
    )) as c_int;

    /*
     * Now add bits of the last word, but only those before the item. We can
     * do that by applying a mask and then using popcount again. To get
     * 0-based index, we want to count only preceding bits, not the item
     * itself, so we subtract 1.
     */
    mask = ((1 as bitmapword) << bitnum).wrapping_sub(1);
    result += bmw_popcount(*words(a, wordnum) & mask);

    result
}

/*
 * bms_overlap - do sets overlap (ie, have a nonempty intersection)?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bms_overlap(a: *const Bitmapset, b: *const Bitmapset) -> bool {
    let shortlen: c_int;
    let mut i: c_int;

    Assert!(bms_is_valid_set(a));
    Assert!(bms_is_valid_set(b));

    /* Handle cases where either input is NULL */
    if a.is_null() || b.is_null() {
        return false;
    }
    /* Check words in common */
    shortlen = Min((*a).nwords, (*b).nwords);
    i = 0;
    loop {
        if (*words(a, i) & *words(b, i)) != 0 {
            return true;
        }
        i += 1;
        if i >= shortlen {
            break;
        }
    }
    false
}

/*
 * bms_overlap_list - does a set overlap an integer list?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bms_overlap_list(a: *const Bitmapset, b: *const List) -> bool {
    pg_func!(bms_overlap_list);
    let mut lc: *mut ListCell;
    let mut wordnum: c_int;
    let mut bitnum: c_int;

    Assert!(bms_is_valid_set(a));

    if a.is_null() || b == NIL {
        return false;
    }

    foreach!(lc, b, {
        let x: c_int = *lfirst_int(lc);

        if x < 0 {
            elog!(ERROR, "negative bitmapset member not allowed");
        }
        wordnum = WORDNUM(x);
        bitnum = BITNUM(x);
        if wordnum < (*a).nwords && (*words(a, wordnum) & ((1 as bitmapword) << bitnum)) != 0 {
            return true;
        }
    });

    false
}

/*
 * bms_nonempty_difference - do sets have a nonempty difference?
 *
 * i.e., are any members set in 'a' that are not also set in 'b'.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bms_nonempty_difference(a: *const Bitmapset, b: *const Bitmapset) -> bool {
    let mut i: c_int;

    Assert!(bms_is_valid_set(a));
    Assert!(bms_is_valid_set(b));

    /* Handle cases where either input is NULL */
    if a.is_null() {
        return false;
    }
    if b.is_null() {
        return true;
    }
    /* if 'a' has more words then it must contain additional members */
    if (*a).nwords > (*b).nwords {
        return true;
    }
    /* Check all 'a' members are set in 'b' */
    i = 0;
    loop {
        if (*words(a, i) & !*words(b, i)) != 0 {
            return true;
        }
        i += 1;
        if i >= (*a).nwords {
            break;
        }
    }
    false
}

/*
 * bms_singleton_member - return the sole integer member of set
 *
 * Raises error if |a| is not 1.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bms_singleton_member(a: *const Bitmapset) -> c_int {
    pg_func!(bms_singleton_member);
    let mut result: c_int = -1;
    let nwords: c_int;
    let mut wordnum: c_int;

    Assert!(bms_is_valid_set(a));

    if a.is_null() {
        elog!(ERROR, "bitmapset is empty");
    }

    nwords = (*a).nwords;
    wordnum = 0;
    loop {
        let w: bitmapword = *words(a, wordnum);

        if w != 0 {
            if result >= 0 || HAS_MULTIPLE_ONES(w) {
                elog!(ERROR, "bitmapset has multiple members");
            }
            result = wordnum * BITS_PER_BITMAPWORD;
            result += bmw_rightmost_one_pos(w);
        }
        wordnum += 1;
        if wordnum >= nwords {
            break;
        }
    }

    /* we don't expect non-NULL sets to be empty */
    Assert!(result >= 0);
    result
}

/*
 * bms_get_singleton_member
 *
 * Test whether the given set is a singleton.
 * If so, set *member to the value of its sole member, and return true.
 * If not, return false, without changing *member.
 *
 * This is more convenient and faster than calling bms_membership() and then
 * bms_singleton_member(), if we don't care about distinguishing empty sets
 * from multiple-member sets.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bms_get_singleton_member(a: *const Bitmapset, member: *mut c_int) -> bool {
    let mut result: c_int = -1;
    let nwords: c_int;
    let mut wordnum: c_int;

    Assert!(bms_is_valid_set(a));

    if a.is_null() {
        return false;
    }

    nwords = (*a).nwords;
    wordnum = 0;
    loop {
        let w: bitmapword = *words(a, wordnum);

        if w != 0 {
            if result >= 0 || HAS_MULTIPLE_ONES(w) {
                return false;
            }
            result = wordnum * BITS_PER_BITMAPWORD;
            result += bmw_rightmost_one_pos(w);
        }
        wordnum += 1;
        if wordnum >= nwords {
            break;
        }
    }

    /* we don't expect non-NULL sets to be empty */
    Assert!(result >= 0);
    *member = result;
    true
}

/*
 * bms_num_members - count members of set
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bms_num_members(a: *const Bitmapset) -> c_int {
    Assert!(bms_is_valid_set(a));

    if a.is_null() {
        return 0;
    }

    /* fast-path for common case */
    if (*a).nwords == 1 {
        return bmw_popcount(*words(a, 0));
    }

    pg_popcount(
        words(a, 0) as *const c_char,
        ((*a).nwords as usize).wrapping_mul(size_of::<bitmapword>()) as c_int,
    ) as c_int
}

/*
 * bms_membership - does a set have zero, one, or multiple members?
 *
 * This is faster than making an exact count with bms_num_members().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bms_membership(a: *const Bitmapset) -> BMS_Membership {
    let mut result: BMS_Membership = BMS_EMPTY_SET;
    let nwords: c_int;
    let mut wordnum: c_int;

    Assert!(bms_is_valid_set(a));

    if a.is_null() {
        return BMS_EMPTY_SET;
    }

    nwords = (*a).nwords;
    wordnum = 0;
    loop {
        let w: bitmapword = *words(a, wordnum);

        if w != 0 {
            if result != BMS_EMPTY_SET || HAS_MULTIPLE_ONES(w) {
                return BMS_MULTIPLE;
            }
            result = BMS_SINGLETON;
        }
        wordnum += 1;
        if wordnum >= nwords {
            break;
        }
    }
    result
}

/*
 * bms_add_member - add a specified member to set
 *
 * 'a' is recycled when possible.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bms_add_member(mut a: *mut Bitmapset, x: c_int) -> *mut Bitmapset {
    pg_func!(bms_add_member);
    let wordnum: c_int;
    let bitnum: c_int;

    Assert!(bms_is_valid_set(a));

    if x < 0 {
        elog!(ERROR, "negative bitmapset member not allowed");
    }
    if a.is_null() {
        return bms_make_singleton(x);
    }

    wordnum = WORDNUM(x);
    bitnum = BITNUM(x);

    /* enlarge the set if necessary */
    if wordnum >= (*a).nwords {
        let oldnwords: c_int = (*a).nwords;
        let mut i: c_int;

        a = repalloc(a as *mut c_void, BITMAPSET_SIZE(wordnum + 1)) as *mut Bitmapset;
        (*a).nwords = wordnum + 1;
        /* zero out the enlarged portion */
        i = oldnwords;
        loop {
            *words(a, i) = 0;
            i += 1;
            if i >= (*a).nwords {
                break;
            }
        }
    }

    *words(a, wordnum) |= (1 as bitmapword) << bitnum;

    #[cfg(REALLOCATE_BITMAPSETS)]
    {
        /*
         * There's no guarantee that the repalloc returned a new pointer, so copy
         * and free unconditionally here.
         */
        a = bms_copy_and_free(a);
    }

    a
}

/*
 * bms_del_member - remove a specified member from set
 *
 * No error if x is not currently a member of set
 *
 * 'a' is recycled when possible.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bms_del_member(
    #[cfg_attr(not(REALLOCATE_BITMAPSETS), allow(unused_mut))] mut a: *mut Bitmapset,
    x: c_int,
) -> *mut Bitmapset {
    pg_func!(bms_del_member);
    let wordnum: c_int;
    let bitnum: c_int;

    Assert!(bms_is_valid_set(a));

    if x < 0 {
        elog!(ERROR, "negative bitmapset member not allowed");
    }
    if a.is_null() {
        return core::ptr::null_mut();
    }

    wordnum = WORDNUM(x);
    bitnum = BITNUM(x);

    #[cfg(REALLOCATE_BITMAPSETS)]
    {
        a = bms_copy_and_free(a);
    }

    /* member can't exist.  Return 'a' unmodified */
    if unlikely(wordnum >= (*a).nwords) {
        return a;
    }

    *words(a, wordnum) &= !((1 as bitmapword) << bitnum);

    /* when last word becomes empty, trim off all trailing empty words */
    if *words(a, wordnum) == 0 && wordnum == (*a).nwords - 1 {
        /* find the last non-empty word and make that the new final word */
        let mut i: c_int = wordnum - 1;
        while i >= 0 {
            if *words(a, i) != 0 {
                (*a).nwords = i + 1;
                return a;
            }
            i -= 1;
        }

        /* the set is now empty */
        pfree(a as *mut c_void);
        return core::ptr::null_mut();
    }
    a
}

/*
 * bms_add_members - like bms_union, but left input is recycled when possible
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bms_add_members(
    #[cfg_attr(not(REALLOCATE_BITMAPSETS), allow(unused_mut))] mut a: *mut Bitmapset,
    b: *const Bitmapset,
) -> *mut Bitmapset {
    #[cfg_attr(not(REALLOCATE_BITMAPSETS), allow(unused_mut))]
    let mut result: *mut Bitmapset;
    let other: *const Bitmapset;
    let otherlen: c_int;
    let mut i: c_int;

    Assert!(bms_is_valid_set(a));
    Assert!(bms_is_valid_set(b));

    /* Handle cases where either input is NULL */
    if a.is_null() {
        return bms_copy(b);
    }
    if b.is_null() {
        #[cfg(REALLOCATE_BITMAPSETS)]
        {
            a = bms_copy_and_free(a);
        }

        return a;
    }
    /* Identify shorter and longer input; copy the longer one if needed */
    if (*a).nwords < (*b).nwords {
        result = bms_copy(b);
        other = a;
    } else {
        result = a;
        other = b;
    }
    /* And union the shorter input into the result */
    otherlen = (*other).nwords;
    i = 0;
    loop {
        *words(result, i) |= *words(other, i);
        i += 1;
        if i >= otherlen {
            break;
        }
    }
    /*
     * The C's `else` arm exists only under REALLOCATE_BITMAPSETS; without it
     * the if has no else.
     */
    #[cfg(not(REALLOCATE_BITMAPSETS))]
    if result != a {
        pfree(a as *mut c_void);
    }
    #[cfg(REALLOCATE_BITMAPSETS)]
    if result != a {
        pfree(a as *mut c_void);
    } else {
        result = bms_copy_and_free(result);
    }

    result
}

/*
 * bms_replace_members
 *		Remove all existing members from 'a' and repopulate the set with members
 *		from 'b', recycling 'a', when possible.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bms_replace_members(
    mut a: *mut Bitmapset,
    b: *const Bitmapset,
) -> *mut Bitmapset {
    let mut i: c_int;

    Assert!(bms_is_valid_set(a));
    Assert!(bms_is_valid_set(b));

    if a.is_null() {
        return bms_copy(b);
    }
    if b.is_null() {
        pfree(a as *mut c_void);
        return core::ptr::null_mut();
    }

    if (*a).nwords < (*b).nwords {
        a = repalloc(a as *mut c_void, BITMAPSET_SIZE((*b).nwords)) as *mut Bitmapset;
    }

    i = 0;
    loop {
        *words(a, i) = *words(b, i);
        i += 1;
        if i >= (*b).nwords {
            break;
        }
    }

    (*a).nwords = (*b).nwords;

    #[cfg(REALLOCATE_BITMAPSETS)]
    {
        /*
         * There's no guarantee that the repalloc returned a new pointer, so copy
         * and free unconditionally here.
         */
        a = bms_copy_and_free(a);
    }

    a
}

/*
 * bms_add_range
 *		Add members in the range of 'lower' to 'upper' to the set.
 *
 * Note this could also be done by calling bms_add_member in a loop, however,
 * using this function will be faster when the range is large as we work at
 * the bitmapword level rather than at bit level.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bms_add_range(
    mut a: *mut Bitmapset,
    lower: c_int,
    upper: c_int,
) -> *mut Bitmapset {
    pg_func!(bms_add_range);
    let lwordnum: c_int;
    let lbitnum: c_int;
    let uwordnum: c_int;
    let ushiftbits: c_int;
    let mut wordnum: c_int;

    Assert!(bms_is_valid_set(a));

    /* do nothing if nothing is called for, without further checking */
    if upper < lower {
        #[cfg(REALLOCATE_BITMAPSETS)]
        {
            a = bms_copy_and_free(a);
        }

        return a;
    }

    if lower < 0 {
        elog!(ERROR, "negative bitmapset member not allowed");
    }
    uwordnum = WORDNUM(upper);

    if a.is_null() {
        a = palloc0(BITMAPSET_SIZE(uwordnum + 1)) as *mut Bitmapset;
        (*a).type_ = T_Bitmapset;
        (*a).nwords = uwordnum + 1;
    } else if uwordnum >= (*a).nwords {
        let oldnwords: c_int = (*a).nwords;
        let mut i: c_int;

        /* ensure we have enough words to store the upper bit */
        a = repalloc(a as *mut c_void, BITMAPSET_SIZE(uwordnum + 1)) as *mut Bitmapset;
        (*a).nwords = uwordnum + 1;
        /* zero out the enlarged portion */
        i = oldnwords;
        loop {
            *words(a, i) = 0;
            i += 1;
            if i >= (*a).nwords {
                break;
            }
        }
    }

    lwordnum = WORDNUM(lower);
    wordnum = lwordnum;

    lbitnum = BITNUM(lower);
    ushiftbits = BITS_PER_BITMAPWORD - (BITNUM(upper) + 1);

    /*
     * Special case when lwordnum is the same as uwordnum we must perform the
     * upper and lower masking on the word.
     */
    if lwordnum == uwordnum {
        *words(a, lwordnum) |=
            !(((1 as bitmapword) << lbitnum) - 1) & ((!(0 as bitmapword)) >> ushiftbits);
    } else {
        /* turn on lbitnum and all bits left of it */
        *words(a, wordnum) |= !(((1 as bitmapword) << lbitnum) - 1);
        wordnum += 1;

        /* turn on all bits for any intermediate words */
        while wordnum < uwordnum {
            *words(a, wordnum) = !(0 as bitmapword);
            wordnum += 1;
        }

        /* turn on upper's bit and all bits right of it. */
        *words(a, uwordnum) |= (!(0 as bitmapword)) >> ushiftbits;
    }

    #[cfg(REALLOCATE_BITMAPSETS)]
    {
        /*
         * There's no guarantee that the repalloc returned a new pointer, so copy
         * and free unconditionally here.
         */
        a = bms_copy_and_free(a);
    }

    a
}

/*
 * bms_int_members - like bms_intersect, but left input is recycled when
 * possible
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bms_int_members(
    #[cfg_attr(not(REALLOCATE_BITMAPSETS), allow(unused_mut))] mut a: *mut Bitmapset,
    b: *const Bitmapset,
) -> *mut Bitmapset {
    let mut lastnonzero: c_int;
    let shortlen: c_int;
    let mut i: c_int;

    Assert!(bms_is_valid_set(a));
    Assert!(bms_is_valid_set(b));

    /* Handle cases where either input is NULL */
    if a.is_null() {
        return core::ptr::null_mut();
    }
    if b.is_null() {
        pfree(a as *mut c_void);
        return core::ptr::null_mut();
    }

    /* Intersect b into a; we need never copy */
    shortlen = Min((*a).nwords, (*b).nwords);
    lastnonzero = -1;
    i = 0;
    loop {
        *words(a, i) &= *words(b, i);

        if *words(a, i) != 0 {
            lastnonzero = i;
        }
        i += 1;
        if i >= shortlen {
            break;
        }
    }

    /* If we computed an empty result, we must return NULL */
    if lastnonzero == -1 {
        pfree(a as *mut c_void);
        return core::ptr::null_mut();
    }

    /* get rid of trailing zero words */
    (*a).nwords = lastnonzero + 1;

    #[cfg(REALLOCATE_BITMAPSETS)]
    {
        a = bms_copy_and_free(a);
    }

    a
}

/*
 * bms_del_members - delete members in 'a' that are set in 'b'.  'a' is
 * recycled when possible.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bms_del_members(
    #[cfg_attr(not(REALLOCATE_BITMAPSETS), allow(unused_mut))] mut a: *mut Bitmapset,
    b: *const Bitmapset,
) -> *mut Bitmapset {
    let mut i: c_int;

    Assert!(bms_is_valid_set(a));
    Assert!(bms_is_valid_set(b));

    /* Handle cases where either input is NULL */
    if a.is_null() {
        return core::ptr::null_mut();
    }
    if b.is_null() {
        #[cfg(REALLOCATE_BITMAPSETS)]
        {
            a = bms_copy_and_free(a);
        }

        return a;
    }

    /* Remove b's bits from a; we need never copy */
    if (*a).nwords > (*b).nwords {
        /*
         * We'll never need to remove trailing zero words when 'a' has more
         * words than 'b'.
         */
        i = 0;
        loop {
            *words(a, i) &= !*words(b, i);
            i += 1;
            if i >= (*b).nwords {
                break;
            }
        }
    } else {
        let mut lastnonzero: c_int = -1;

        /* we may need to remove trailing zero words from the result. */
        i = 0;
        loop {
            *words(a, i) &= !*words(b, i);

            /* remember the last non-zero word */
            if *words(a, i) != 0 {
                lastnonzero = i;
            }
            i += 1;
            if i >= (*a).nwords {
                break;
            }
        }

        /* check if 'a' has become empty */
        if lastnonzero == -1 {
            pfree(a as *mut c_void);
            return core::ptr::null_mut();
        }

        /* trim off any trailing zero words */
        (*a).nwords = lastnonzero + 1;
    }

    #[cfg(REALLOCATE_BITMAPSETS)]
    {
        a = bms_copy_and_free(a);
    }

    a
}

/*
 * bms_join - like bms_union, but *either* input *may* be recycled
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bms_join(
    #[cfg_attr(not(REALLOCATE_BITMAPSETS), allow(unused_mut))] mut a: *mut Bitmapset,
    #[cfg_attr(not(REALLOCATE_BITMAPSETS), allow(unused_mut))] mut b: *mut Bitmapset,
) -> *mut Bitmapset {
    #[cfg_attr(not(REALLOCATE_BITMAPSETS), allow(unused_mut))]
    let mut result: *mut Bitmapset;
    let other: *mut Bitmapset;
    let otherlen: c_int;
    let mut i: c_int;

    Assert!(bms_is_valid_set(a));
    Assert!(bms_is_valid_set(b));

    /* Handle cases where either input is NULL */
    if a.is_null() {
        #[cfg(REALLOCATE_BITMAPSETS)]
        {
            b = bms_copy_and_free(b);
        }

        return b;
    }
    if b.is_null() {
        #[cfg(REALLOCATE_BITMAPSETS)]
        {
            a = bms_copy_and_free(a);
        }

        return a;
    }

    /* Identify shorter and longer input; use longer one as result */
    if (*a).nwords < (*b).nwords {
        result = b;
        other = a;
    } else {
        result = a;
        other = b;
    }
    /* And union the shorter input into the result */
    otherlen = (*other).nwords;
    i = 0;
    loop {
        *words(result, i) |= *words(other, i);
        i += 1;
        if i >= otherlen {
            break;
        }
    }
    if other != result {
        /* pure paranoia */
        pfree(other as *mut c_void);
    }

    #[cfg(REALLOCATE_BITMAPSETS)]
    {
        result = bms_copy_and_free(result);
    }

    result
}

/*
 * bms_next_member - find next member of a set
 *
 * Returns smallest member greater than "prevbit", or -2 if there is none.
 * "prevbit" must NOT be less than -1, or the behavior is unpredictable.
 *
 * This is intended as support for iterating through the members of a set.
 * The typical pattern is
 *
 *			x = -1;
 *			while ((x = bms_next_member(inputset, x)) >= 0)
 *				process member x;
 *
 * Notice that when there are no more members, we return -2, not -1 as you
 * might expect.  The rationale for that is to allow distinguishing the
 * loop-not-started state (x == -1) from the loop-completed state (x == -2).
 * It makes no difference in simple loop usage, but complex iteration logic
 * might need such an ability.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bms_next_member(a: *const Bitmapset, prevbit: c_int) -> c_int {
    let mut currbit: c_uint = prevbit as c_uint;
    let nwords: c_int;
    let mut mask: bitmapword;

    Assert!(bms_is_valid_set(a));

    if a.is_null() {
        return -2;
    }
    nwords = (*a).nwords;

    /* use an unsigned int to avoid the risk that int overflows */
    currbit = currbit.wrapping_add(1);
    mask = (!(0 as bitmapword)) << BITNUM(currbit);
    let mut wordnum: c_int = WORDNUM(currbit) as c_int;
    while wordnum < nwords {
        let mut w: bitmapword = *words(a, wordnum);

        /* ignore bits before currbit */
        w &= mask;

        if w != 0 {
            let mut result: c_int;

            result = wordnum * BITS_PER_BITMAPWORD;
            result += bmw_rightmost_one_pos(w);
            return result;
        }

        /* in subsequent words, consider all bits */
        mask = !(0 as bitmapword);
        wordnum += 1;
    }
    -2
}

/*
 * bms_prev_member - find prev member of a set
 *
 * Returns largest member less than "prevbit", or -2 if there is none.
 * "prevbit" must NOT be more than one above the highest possible bit that can
 * be set in the Bitmapset at its current size.
 *
 * To ease finding the highest set bit for the initial loop, the special
 * prevbit value of -1 can be passed to have the function find the highest
 * valued member in the set.
 *
 * This is intended as support for iterating through the members of a set in
 * reverse.  The typical pattern is
 *
 *			x = -1;
 *			while ((x = bms_prev_member(inputset, x)) >= 0)
 *				process member x;
 *
 * Notice that when there are no more members, we return -2, not -1 as you
 * might expect.  The rationale for that is to allow distinguishing the
 * loop-not-started state (x == -1) from the loop-completed state (x == -2).
 * It makes no difference in simple loop usage, but complex iteration logic
 * might need such an ability.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bms_prev_member(a: *const Bitmapset, prevbit: c_int) -> c_int {
    let currbit: c_uint;
    let ushiftbits: c_int;
    let mut mask: bitmapword;

    Assert!(bms_is_valid_set(a));

    /*
     * If set is NULL or if there are no more bits to the right then we've
     * nothing to do.
     */
    if a.is_null() || prevbit == 0 {
        return -2;
    }

    /* Validate callers didn't give us something out of range */
    /* the comparison of int with unsigned int is done in unsigned int */
    Assert!(
        prevbit < 0
            || prevbit as c_uint
                <= ((*a).nwords as c_uint).wrapping_mul(BITS_PER_BITMAPWORD as c_uint)
    );

    /*
     * Transform -1 (or any negative number) to the highest possible bit we
     * could have set.  We do this in unsigned math to avoid the risk of
     * overflowing a signed int.
     */
    if prevbit < 0 {
        currbit = ((*a).nwords as c_uint)
            .wrapping_mul(BITS_PER_BITMAPWORD as c_uint)
            .wrapping_sub(1);
    } else {
        currbit = (prevbit - 1) as c_uint;
    }

    /* computed in unsigned int, converted to int */
    ushiftbits = (BITS_PER_BITMAPWORD as c_uint).wrapping_sub(BITNUM(currbit) + 1) as c_int;
    mask = (!(0 as bitmapword)) >> ushiftbits;
    let mut wordnum: c_int = WORDNUM(currbit) as c_int;
    while wordnum >= 0 {
        let mut w: bitmapword = *words(a, wordnum);

        /* mask out bits left of currbit */
        w &= mask;

        if w != 0 {
            let mut result: c_int;

            result = wordnum * BITS_PER_BITMAPWORD;
            result += bmw_leftmost_one_pos(w);
            return result;
        }

        /* in subsequent words, consider all bits */
        mask = !(0 as bitmapword);
        wordnum -= 1;
    }
    -2
}

/*
 * bms_hash_value - compute a hash key for a Bitmapset
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bms_hash_value(a: *const Bitmapset) -> uint32 {
    Assert!(bms_is_valid_set(a));

    if a.is_null() {
        return 0; /* All empty sets hash to 0 */
    }
    DatumGetUInt32(hash_any(
        words(a, 0) as *const c_uchar,
        ((*a).nwords as usize).wrapping_mul(size_of::<bitmapword>()) as c_int,
    ))
}

/*
 * bitmap_hash - hash function for keys that are (pointers to) Bitmapsets
 *
 * Note: don't forget to specify bitmap_match as the match function!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bitmap_hash(key: *const c_void, keysize: Size) -> uint32 {
    Assert!(keysize == size_of::<*mut Bitmapset>());
    bms_hash_value(*(key as *const *const Bitmapset))
}

/*
 * bitmap_match - match function to use with bitmap_hash
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bitmap_match(
    key1: *const c_void,
    key2: *const c_void,
    keysize: Size,
) -> c_int {
    Assert!(keysize == size_of::<*mut Bitmapset>());
    (!bms_equal(
        *(key1 as *const *const Bitmapset),
        *(key2 as *const *const Bitmapset),
    )) as c_int
}
