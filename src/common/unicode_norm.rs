/*-------------------------------------------------------------------------
 * unicode_norm.rs
 *		Normalize a Unicode string
 *
 * This implements Unicode normalization, per the documentation at
 * https://www.unicode.org/reports/tr15/.
 *
 * Portions Copyright (c) 2017-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/common/unicode_norm.rs
 *
 * Ported from unicode_norm.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links this
 * port.  The tables of common/unicode_norm_hashfunc.h (which includes
 * unicode_norm_table.h) and common/unicode_normprops_table.h, which the
 * server's build of the C includes, are translated into Rust at build time
 * (src/common/unicode/tables_to_rust.rs) and included where the C includes
 * the headers.
 *
 *-------------------------------------------------------------------------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{c_int, c_void};
use core::mem::size_of;
use core::ptr::null;

use pg_sys::*;

pg_check_decl!(unicode_normalize(_, _));
pg_check_decl!(unicode_is_normalized_quickcheck(_, _));

/* #include "common/unicode_norm_hashfunc.h" */
include!(concat!(env!("OUT_DIR"), "/unicode_norm_hashfunc.rs"));
/* #include "common/unicode_normprops_table.h" */
include!(concat!(env!("OUT_DIR"), "/unicode_normprops_table.rs"));
// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

/* #define ALLOC(size) palloc(size), #define FREE(size) pfree(size) */
// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

/*
 * Constants for calculations with Hangul characters.  In the C they are
 * int; every use has a char32_t or uint32 operand, which makes it unsigned
 * int, so here they are uint32.  NCOUNT and SCOUNT are macros without
 * parentheses (VCOUNT * TCOUNT, LCOUNT * NCOUNT); every use multiplies out
 * the same either way.
 */
const SBASE: uint32 = 0xAC00; /* U+AC00 */
const LBASE: uint32 = 0x1100; /* U+1100 */
const VBASE: uint32 = 0x1161; /* U+1161 */
const TBASE: uint32 = 0x11A7; /* U+11A7 */
const LCOUNT: uint32 = 19;
const VCOUNT: uint32 = 21;
const TCOUNT: uint32 = 28;
const NCOUNT: uint32 = VCOUNT * TCOUNT;
const SCOUNT: uint32 = LCOUNT * NCOUNT;

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

/*
 * get_code_entry
 *
 * Get the entry corresponding to code in the decomposition lookup table.
 * The backend version of this code uses a perfect hash function for the
 * lookup, while the frontend version uses a binary search.
 */
unsafe fn get_code_entry(code: char32_t) -> *const pg_unicode_decomposition {
    let h: c_int;
    let hashkey: uint32;
    let decompinfo: pg_unicode_decompinfo = UnicodeDecompInfo.0;

    /*
     * Compute the hash function. The hash key is the codepoint with the bytes
     * in network order.
     */
    hashkey = pg_hton32(code);
    h = decompinfo.hash.unwrap_unchecked()((&raw const hashkey) as *const c_void);

    /* An out-of-range result implies no match */
    if h < 0 || h >= decompinfo.num_decomps {
        return null();
    }

    /*
     * Since it's a perfect hash, we need only match to the specific codepoint
     * it identifies.
     */
    if code != (*decompinfo.decomps.offset(h as isize)).codepoint {
        return null();
    }

    /* Success! */
    decompinfo.decomps.offset(h as isize)
    // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
}

/*
 * Get the combining class of the given codepoint.
 */
unsafe fn get_canonical_class(code: char32_t) -> uint8 {
    let entry: *const pg_unicode_decomposition = get_code_entry(code);

    /*
     * If no entries are found, the character used is either a Hangul
     * character or a character with a class of 0 and no decompositions.
     */
    if entry.is_null() {
        0
    } else {
        (*entry).comb_class
    }
}

/*
 * Given a decomposition entry looked up earlier, get the decomposed
 * characters.
 *
 * Note: the returned pointer can point to statically allocated buffer, and
 * is only valid until next call to this function!
 */
unsafe fn get_code_decomposition(
    entry: *const pg_unicode_decomposition,
    dec_size: *mut c_int,
) -> *const char32_t {
    static mut x: char32_t = 0;

    if DECOMPOSITION_IS_INLINE(entry) {
        Assert!(DECOMPOSITION_SIZE(entry) == 1);
        x = (*entry).dec_index as char32_t;
        *dec_size = 1;
        &raw const x
    } else {
        *dec_size = DECOMPOSITION_SIZE(entry);
        (&raw const UnicodeDecomp_codepoints)
            .cast::<char32_t>()
            .add((*entry).dec_index as usize)
    }
}

/*
 * Calculate how many characters a given character will decompose to.
 *
 * This needs to recurse, if the character decomposes into characters that
 * are, in turn, decomposable.
 */
unsafe fn get_decomposed_size(code: char32_t, compat: bool) -> c_int {
    let entry: *const pg_unicode_decomposition;
    let mut size: c_int = 0;
    let mut i: c_int;
    let decomp: *const uint32;
    let mut dec_size: c_int = 0; /* uninitialized in the C */

    /*
     * Fast path for Hangul characters not stored in tables to save memory as
     * decomposition is algorithmic. See
     * https://www.unicode.org/reports/tr15/tr15-18.html, annex 10 for details
     * on the matter.
     */
    if code >= SBASE && code < SBASE + SCOUNT {
        let tindex: uint32;
        let sindex: uint32;

        sindex = code - SBASE;
        tindex = sindex % TCOUNT;

        if tindex != 0 {
            return 3;
        }
        return 2;
    }

    entry = get_code_entry(code);

    /*
     * Just count current code if no other decompositions.  A NULL entry is
     * equivalent to a character with class 0 and no decompositions.
     */
    if entry.is_null()
        || DECOMPOSITION_SIZE(entry) == 0
        || (!compat && DECOMPOSITION_IS_COMPAT(entry))
    {
        return 1;
    }

    /*
     * If this entry has other decomposition codes look at them as well. First
     * get its decomposition in the list of tables available.
     */
    decomp = get_code_decomposition(entry, &raw mut dec_size);
    i = 0;
    while i < dec_size {
        let lcode: uint32 = *decomp.offset(i as isize);

        size = size.wrapping_add(get_decomposed_size(lcode, compat));
        i += 1;
    }

    size
}

/*
 * Recompose a set of characters. For hangul characters, the calculation
 * is algorithmic. For others, an inverse lookup at the decomposition
 * table is necessary. Returns true if a recomposition can be done, and
 * false otherwise.
 */
#[allow(clippy::manual_is_multiple_of)] /* the C's "((start - SBASE) % TCOUNT) == 0" */
unsafe fn recompose_code(start: uint32, code: uint32, result: *mut uint32) -> bool {
    /*
     * Handle Hangul characters algorithmically, per the Unicode spec.
     *
     * Check if two current characters are L and V.
     */
    if start >= LBASE && start < LBASE + LCOUNT && code >= VBASE && code < VBASE + VCOUNT {
        /* make syllable of form LV */
        let lindex: uint32 = start - LBASE;
        let vindex: uint32 = code - VBASE;

        *result = SBASE + (lindex * VCOUNT + vindex) * TCOUNT;
        return true;
    }
    /* Check if two current characters are LV and T */
    else if start >= SBASE
        && start < (SBASE + SCOUNT)
        && ((start - SBASE) % TCOUNT) == 0
        && code > TBASE
        && code < (TBASE + TCOUNT)
    {
        /* make syllable of form LVT */
        let tindex: uint32 = code - TBASE;

        *result = start + tindex;
        return true;
    } else {
        let entry: *const pg_unicode_decomposition;

        /*
         * Do an inverse lookup of the decomposition tables to see if anything
         * matches. The comparison just needs to be a perfect match on the
         * sub-table of size two, because the start character has already been
         * recomposed partially.  This lookup uses a perfect hash function for
         * the backend code.
         */
        let h: c_int;
        let inv_lookup_index: c_int;
        let hashkey: uint64;
        let recompinfo: pg_unicode_recompinfo = UnicodeRecompInfo.0;

        /*
         * Compute the hash function. The hash key is formed by concatenating
         * bytes of the two codepoints in network order. See also
         * src/common/unicode/generate-unicode_norm_table.pl.
         */
        hashkey = pg_hton64(((start as uint64) << 32) | code as uint64);
        h = recompinfo.hash.unwrap_unchecked()((&raw const hashkey) as *const c_void);

        /* An out-of-range result implies no match */
        if h < 0 || h >= recompinfo.num_recomps {
            return false;
        }

        inv_lookup_index = *recompinfo.inverse_lookup.offset(h as isize) as c_int;
        entry = (&raw const UnicodeDecompMain)
            .cast::<pg_unicode_decomposition>()
            .offset(inv_lookup_index as isize);

        if start == UnicodeDecomp_codepoints[(*entry).dec_index as usize]
            && code == UnicodeDecomp_codepoints[((*entry).dec_index as c_int + 1) as usize]
        {
            *result = (*entry).codepoint;
            return true;
        }

        // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
    }

    false
}

/*
 * Decompose the given code into the array given by caller. The
 * decomposition begins at the position given by caller, saving one
 * lookup on the decomposition table. The current position needs to be
 * updated here to let the caller know from where to continue filling
 * in the array result.
 */
unsafe fn decompose_code(
    code: char32_t,
    compat: bool,
    result: *mut *mut char32_t,
    current: *mut c_int,
) {
    let entry: *const pg_unicode_decomposition;
    let mut i: c_int;
    let decomp: *const uint32;
    let mut dec_size: c_int = 0; /* uninitialized in the C */

    /*
     * Fast path for Hangul characters not stored in tables to save memory as
     * decomposition is algorithmic. See
     * https://www.unicode.org/reports/tr15/tr15-18.html, annex 10 for details
     * on the matter.
     */
    if code >= SBASE && code < SBASE + SCOUNT {
        let l: uint32;
        let v: uint32;
        let tindex: uint32;
        let sindex: uint32;
        let res: *mut char32_t = *result;

        sindex = code - SBASE;
        l = LBASE + sindex / (VCOUNT * TCOUNT);
        v = VBASE + (sindex % (VCOUNT * TCOUNT)) / TCOUNT;
        tindex = sindex % TCOUNT;

        *res.offset(*current as isize) = l;
        *current += 1;
        *res.offset(*current as isize) = v;
        *current += 1;

        if tindex != 0 {
            *res.offset(*current as isize) = TBASE + tindex;
            *current += 1;
        }

        return;
    }

    entry = get_code_entry(code);

    /*
     * Just fill in with the current decomposition if there are no
     * decomposition codes to recurse to.  A NULL entry is equivalent to a
     * character with class 0 and no decompositions, so just leave also in
     * this case.
     */
    if entry.is_null()
        || DECOMPOSITION_SIZE(entry) == 0
        || (!compat && DECOMPOSITION_IS_COMPAT(entry))
    {
        let res: *mut char32_t = *result;

        *res.offset(*current as isize) = code;
        *current += 1;
        return;
    }

    /*
     * If this entry has other decomposition codes look at them as well.
     */
    decomp = get_code_decomposition(entry, &raw mut dec_size);
    i = 0;
    while i < dec_size {
        let lcode: char32_t = *decomp.offset(i as isize) as char32_t;

        /* Leave if no more decompositions */
        decompose_code(lcode, compat, result, current);
        i += 1;
    }
}

/*
 * unicode_normalize - Normalize a Unicode string to the specified form.
 *
 * The input is a 0-terminated array of codepoints.
 *
 * In frontend, returns a 0-terminated array of codepoints, allocated with
 * malloc. Or NULL if we run out of memory. In backend, the returned
 * string is palloc'd instead, and OOM is reported with ereport().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn unicode_normalize(
    form: UnicodeNormalizationForm,
    input: *const char32_t,
) -> *mut char32_t {
    let compat: bool = form == UNICODE_NFKC || form == UNICODE_NFKD;
    let recompose: bool = form == UNICODE_NFC || form == UNICODE_NFKC;
    let mut decomp_chars: *mut char32_t;
    let recomp_chars: *mut char32_t;
    let mut decomp_size: c_int;
    let mut current_size: c_int;
    let mut count: c_int;
    let mut p: *const char32_t;

    /* variables for recomposition */
    let mut last_class: c_int;
    let mut starter_pos: c_int;
    let mut target_pos: c_int;
    let mut starter_ch: uint32;

    /* First, do character decomposition */

    /*
     * Calculate how many characters long the decomposed version will be.
     *
     * Some characters decompose to quite a few code points, so that the
     * decomposed version's size could overrun MaxAllocSize, and even 32-bit
     * size_t, even though the input string presumably fits in that.  In
     * frontend we want to just return NULL in that case, so monitor the sum
     * and exit early once we'd need more than MaxAllocSize bytes.
     */
    decomp_size = 0;
    p = input;
    while *p != 0 {
        decomp_size = decomp_size.wrapping_add(get_decomposed_size(*p, compat));
        if decomp_size as Size > MaxAllocSize / size_of::<char32_t>() {
            /* Exit loop and let palloc() throw error below */
            break;
            // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
        }
        p = p.add(1);
    }

    /* ALLOC((decomp_size + 1) * sizeof(char32_t)): int + 1, then size_t */
    decomp_chars = palloc((decomp_size.wrapping_add(1) as Size).wrapping_mul(size_of::<char32_t>()))
        as *mut char32_t;
    if decomp_chars.is_null() {
        return core::ptr::null_mut();
    }

    /*
     * Now fill in each entry recursively. This needs a second pass on the
     * decomposition table.
     */
    current_size = 0;
    p = input;
    while *p != 0 {
        decompose_code(*p, compat, &raw mut decomp_chars, &raw mut current_size);
        p = p.add(1);
    }
    *decomp_chars.offset(decomp_size as isize) = b'\0' as char32_t;
    Assert!(decomp_size == current_size);

    /* Leave if there is nothing to decompose */
    if decomp_size == 0 {
        return decomp_chars;
    }

    /*
     * Now apply canonical ordering.
     */
    count = 1;
    while count < decomp_size {
        let prev: char32_t = *decomp_chars.offset((count - 1) as isize);
        let next: char32_t = *decomp_chars.offset(count as isize);
        let tmp: char32_t;
        let prevClass: uint8 = get_canonical_class(prev);
        let nextClass: uint8 = get_canonical_class(next);

        /*
         * Per Unicode (https://www.unicode.org/reports/tr15/tr15-18.html)
         * annex 4, a sequence of two adjacent characters in a string is an
         * exchangeable pair if the combining class (from the Unicode
         * Character Database) for the first character is greater than the
         * combining class for the second, and the second is not a starter.  A
         * character is a starter if its combining class is 0.
         */
        if prevClass == 0 || nextClass == 0 {
            count += 1;
            continue;
        }

        if prevClass <= nextClass {
            count += 1;
            continue;
        }

        /* exchange can happen */
        tmp = *decomp_chars.offset((count - 1) as isize);
        *decomp_chars.offset((count - 1) as isize) = *decomp_chars.offset(count as isize);
        *decomp_chars.offset(count as isize) = tmp;

        /* backtrack to check again */
        if count > 1 {
            count -= 2;
        }
        count += 1;
    }

    if !recompose {
        return decomp_chars;
    }

    /*
     * The last phase of NFC and NFKC is the recomposition of the reordered
     * Unicode string using combining classes. The recomposed string cannot be
     * longer than the decomposed one, so make the allocation of the output
     * string based on that assumption.
     */
    recomp_chars = palloc((decomp_size.wrapping_add(1) as Size).wrapping_mul(size_of::<char32_t>()))
        as *mut char32_t;
    if recomp_chars.is_null() {
        pfree(decomp_chars as *mut c_void);
        return core::ptr::null_mut();
    }

    last_class = -1; /* this eliminates a special check */
    starter_pos = 0;
    target_pos = 1;
    *recomp_chars.offset(0) = *decomp_chars.offset(0);
    starter_ch = *recomp_chars.offset(0);

    count = 1;
    while count < decomp_size {
        let ch: char32_t = *decomp_chars.offset(count as isize);
        let ch_class: c_int = get_canonical_class(ch) as c_int;
        let mut composite: char32_t = 0; /* uninitialized in the C */

        if last_class < ch_class && recompose_code(starter_ch, ch, &raw mut composite) {
            *recomp_chars.offset(starter_pos as isize) = composite;
            starter_ch = composite;
        } else if ch_class == 0 {
            starter_pos = target_pos;
            starter_ch = ch;
            last_class = -1;
            *recomp_chars.offset(target_pos as isize) = ch;
            target_pos += 1;
        } else {
            last_class = ch_class;
            *recomp_chars.offset(target_pos as isize) = ch;
            target_pos += 1;
        }
        count += 1;
    }
    *recomp_chars.offset(target_pos as isize) = b'\0' as char32_t;

    pfree(decomp_chars as *mut c_void);

    recomp_chars
}

/*
 * Normalization "quick check" algorithm; see
 * <http://www.unicode.org/reports/tr15/#Detecting_Normalization_Forms>
 */

/* We only need this in the backend. */

unsafe fn qc_hash_lookup(
    ch: char32_t,
    norminfo: *const pg_unicode_norminfo,
) -> *const pg_unicode_normprops {
    let h: c_int;
    let hashkey: uint32;

    /*
     * Compute the hash function. The hash key is the codepoint with the bytes
     * in network order.
     */
    hashkey = pg_hton32(ch);
    h = (*norminfo).hash.unwrap_unchecked()((&raw const hashkey) as *const c_void);

    /* An out-of-range result implies no match */
    if h < 0 || h >= (*norminfo).num_normprops {
        return null();
    }

    /*
     * Since it's a perfect hash, we need only match to the specific codepoint
     * it identifies.
     */
    if ch != (*(*norminfo).normprops.offset(h as isize)).codepoint() as char32_t {
        return null();
    }

    /* Success! */
    (*norminfo).normprops.offset(h as isize)
}

/*
 * Look up the normalization quick check character property
 */
unsafe fn qc_is_allowed(form: UnicodeNormalizationForm, ch: char32_t) -> UnicodeNormalizationQC {
    let mut found: *const pg_unicode_normprops = null();

    match form {
        UNICODE_NFC => {
            found = qc_hash_lookup(ch, &raw const UnicodeNormInfo_NFC_QC.0);
        }
        UNICODE_NFKC => {
            found = qc_hash_lookup(ch, &raw const UnicodeNormInfo_NFKC_QC.0);
        }
        _ => {
            Assert!(false);
        }
    }

    if !found.is_null() {
        (*found).quickcheck()
    } else {
        UNICODE_NORM_QC_YES
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn unicode_is_normalized_quickcheck(
    form: UnicodeNormalizationForm,
    input: *const char32_t,
) -> UnicodeNormalizationQC {
    let mut lastCanonicalClass: uint8 = 0;
    let mut result: UnicodeNormalizationQC = UNICODE_NORM_QC_YES;

    /*
     * For the "D" forms, we don't run the quickcheck.  We don't include the
     * lookup tables for those because they are huge, checking for these
     * particular forms is less common, and running the slow path is faster
     * for the "D" forms than the "C" forms because you don't need to
     * recompose, which is slow.
     */
    if form == UNICODE_NFD || form == UNICODE_NFKD {
        return UNICODE_NORM_QC_MAYBE;
    }

    let mut p: *const char32_t = input;
    while *p != 0 {
        let ch: char32_t = *p;
        let canonicalClass: uint8;
        let check: UnicodeNormalizationQC;

        canonicalClass = get_canonical_class(ch);
        if lastCanonicalClass > canonicalClass && canonicalClass != 0 {
            return UNICODE_NORM_QC_NO;
        }

        check = qc_is_allowed(form, ch);
        if check == UNICODE_NORM_QC_NO {
            return UNICODE_NORM_QC_NO;
        } else if check == UNICODE_NORM_QC_MAYBE {
            result = UNICODE_NORM_QC_MAYBE;
        }

        lastCanonicalClass = canonicalClass;
        p = p.add(1);
    }
    result
}
