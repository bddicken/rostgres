/*-------------------------------------------------------------------------
 *
 * regexport.rs
 *	  Functions for exporting info about a regex's NFA
 *
 * In this implementation, the NFA defines a necessary but not sufficient
 * condition for a string to match the regex: that is, there can be strings
 * that match the NFA but don't match the full regex, but not vice versa.
 * Thus, for example, it is okay for the functions below to treat lookaround
 * constraints as no-ops, since they merely constrain the string some more.
 *
 * Notice that these functions return info into caller-provided arrays
 * rather than doing their own malloc's.  This simplifies the APIs by
 * eliminating a class of error conditions, and in the case of colors
 * allows the caller to decide how big is too big to bother with.
 *
 *
 * Portions Copyright (c) 2013-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1998, 1999 Henry Spencer
 *
 * IDENTIFICATION
 *	  src/backend/regex/regexport.rs
 *
 * Ported from regexport.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;

use pg_sys::*;

pg_check_decl!(pg_reg_getnumstates(_));
pg_check_decl!(pg_reg_getinitialstate(_));
pg_check_decl!(pg_reg_getfinalstate(_));
pg_check_decl!(pg_reg_getnumoutarcs(_, _));
pg_check_decl!(pg_reg_getoutarcs(_, _, _, _));
pg_check_decl!(pg_reg_getnumcolors(_));
pg_check_decl!(pg_reg_colorisbegin(_, _));
pg_check_decl!(pg_reg_colorisend(_, _));
pg_check_decl!(pg_reg_getnumcharacters(_, _));
pg_check_decl!(pg_reg_getcharacters(_, _, _, _));

/*
 * Get total number of NFA states.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_reg_getnumstates(regex: *const regex_t) -> c_int {
    let cnfa: *mut cnfa;

    Assert!(!regex.is_null() && (*regex).re_magic == REMAGIC);
    cnfa = &raw mut (*((*regex).re_guts as *mut guts)).search;

    (*cnfa).nstates
}

/*
 * Get initial state of NFA.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_reg_getinitialstate(regex: *const regex_t) -> c_int {
    let cnfa: *mut cnfa;

    Assert!(!regex.is_null() && (*regex).re_magic == REMAGIC);
    cnfa = &raw mut (*((*regex).re_guts as *mut guts)).search;

    (*cnfa).pre
}

/*
 * Get final state of NFA.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_reg_getfinalstate(regex: *const regex_t) -> c_int {
    let cnfa: *mut cnfa;

    Assert!(!regex.is_null() && (*regex).re_magic == REMAGIC);
    cnfa = &raw mut (*((*regex).re_guts as *mut guts)).search;

    (*cnfa).post
}

/*
 * pg_reg_getnumoutarcs() and pg_reg_getoutarcs() mask the existence of LACON
 * arcs from the caller, treating any LACON as being automatically satisfied.
 * Since the output representation does not support arcs that consume no
 * character when traversed, we have to recursively traverse LACON arcs here,
 * and report whatever normal arcs are reachable by traversing LACON arcs.
 * Note that this wouldn't work if it were possible to reach the final state
 * via LACON traversal, but the regex library never builds NFAs that have
 * LACON arcs leading directly to the final state.  (This is because the
 * regex executor is designed to consume one character beyond the nominal
 * match end --- possibly an EOS indicator --- so there is always a set of
 * ordinary arcs leading to the final state.)
 *
 * traverse_lacons is a recursive subroutine used by both exported functions
 * to count and then emit the reachable regular arcs.  *arcs_count is
 * incremented by the number of reachable arcs, and as many as will fit in
 * arcs_len (possibly 0) are emitted into arcs[].
 */
unsafe fn traverse_lacons(
    cnfa: *mut cnfa,
    st: c_int,
    arcs_count: *mut c_int,
    arcs: *mut regex_arc_t,
    arcs_len: c_int,
) {
    let mut ca: *mut carc;

    /*
     * Since this function recurses, it could theoretically be driven to stack
     * overflow.  In practice, this is mostly useful to backstop against a
     * failure of the regex compiler to remove a loop of LACON arcs.
     */
    check_stack_depth();

    ca = *(*cnfa).states.offset(st as isize);
    while (*ca).co as c_int != COLORLESS {
        if ((*ca).co as c_int) < (*cnfa).ncolors {
            /* Ordinary arc, so count and possibly emit it */
            let ndx: c_int = *arcs_count;
            *arcs_count = (*arcs_count).wrapping_add(1);

            if ndx < arcs_len {
                (*arcs.offset(ndx as isize)).co = (*ca).co as c_int;
                (*arcs.offset(ndx as isize)).to = (*ca).to;
            }
        } else {
            /* LACON arc --- assume it's satisfied and recurse... */
            /* ... but first, assert it doesn't lead directly to post state */
            Assert!((*ca).to != (*cnfa).post);

            traverse_lacons(cnfa, (*ca).to, arcs_count, arcs, arcs_len);
        }
        ca = ca.add(1);
    }
}

/*
 * Get number of outgoing NFA arcs of state number "st".
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_reg_getnumoutarcs(regex: *const regex_t, st: c_int) -> c_int {
    let cnfa: *mut cnfa;
    let mut arcs_count: c_int;

    Assert!(!regex.is_null() && (*regex).re_magic == REMAGIC);
    cnfa = &raw mut (*((*regex).re_guts as *mut guts)).search;

    if st < 0 || st >= (*cnfa).nstates {
        return 0;
    }
    arcs_count = 0;
    traverse_lacons(cnfa, st, &raw mut arcs_count, core::ptr::null_mut(), 0);
    arcs_count
}

/*
 * Write array of outgoing NFA arcs of state number "st" into arcs[],
 * whose length arcs_len must be at least as long as indicated by
 * pg_reg_getnumoutarcs(), else not all arcs will be returned.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_reg_getoutarcs(
    regex: *const regex_t,
    st: c_int,
    arcs: *mut regex_arc_t,
    arcs_len: c_int,
) {
    let cnfa: *mut cnfa;
    let mut arcs_count: c_int;

    Assert!(!regex.is_null() && (*regex).re_magic == REMAGIC);
    cnfa = &raw mut (*((*regex).re_guts as *mut guts)).search;

    if st < 0 || st >= (*cnfa).nstates || arcs_len <= 0 {
        return;
    }
    arcs_count = 0;
    traverse_lacons(cnfa, st, &raw mut arcs_count, arcs, arcs_len);
}

/*
 * Get total number of colors.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_reg_getnumcolors(regex: *const regex_t) -> c_int {
    let cm: *mut colormap;

    Assert!(!regex.is_null() && (*regex).re_magic == REMAGIC);
    cm = &raw mut (*((*regex).re_guts as *mut guts)).cmap;

    /* size_t, converted to the int result */
    ((*cm).max + 1) as c_int
}

/*
 * Check if color is beginning of line/string.
 *
 * (We might at some point need to offer more refined handling of pseudocolors,
 * but this will do for now.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_reg_colorisbegin(regex: *const regex_t, co: c_int) -> c_int {
    let cnfa: *mut cnfa;

    Assert!(!regex.is_null() && (*regex).re_magic == REMAGIC);
    cnfa = &raw mut (*((*regex).re_guts as *mut guts)).search;

    if co == (*cnfa).bos[0] as c_int || co == (*cnfa).bos[1] as c_int {
        return true as c_int;
    } else {
        return false as c_int;
    }
}

/*
 * Check if color is end of line/string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_reg_colorisend(regex: *const regex_t, co: c_int) -> c_int {
    let cnfa: *mut cnfa;

    Assert!(!regex.is_null() && (*regex).re_magic == REMAGIC);
    cnfa = &raw mut (*((*regex).re_guts as *mut guts)).search;

    if co == (*cnfa).eos[0] as c_int || co == (*cnfa).eos[1] as c_int {
        return true as c_int;
    } else {
        return false as c_int;
    }
}

/*
 * Get number of member chrs of color number "co".
 *
 * Note: we return -1 if the color number is invalid, or if it is a special
 * color (WHITE, RAINBOW, or a pseudocolor), or if the number of members is
 * uncertain.
 * Callers should not try to extract the members if -1 is returned.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_reg_getnumcharacters(regex: *const regex_t, co: c_int) -> c_int {
    let cm: *mut colormap;

    Assert!(!regex.is_null() && (*regex).re_magic == REMAGIC);
    cm = &raw mut (*((*regex).re_guts as *mut guts)).cmap;

    /* co > cm->max compares in size_t */
    if co <= 0 || co as usize > (*cm).max {
        /* <= 0 rejects WHITE and RAINBOW */
        return -1;
    }
    if (*(*cm).cd.offset(co as isize)).flags & PSEUDO != 0 {
        /* also pseudocolors (BOS etc) */
        return -1;
    }

    /*
     * If the color appears anywhere in the high colormap, treat its number of
     * members as uncertain.  In principle we could determine all the specific
     * chrs corresponding to each such entry, but it would be expensive
     * (particularly if character class tests are required) and it doesn't
     * seem worth it.
     */
    if (*(*cm).cd.offset(co as isize)).nuchrs != 0 {
        return -1;
    }

    /* OK, return the known number of member chrs */
    (*(*cm).cd.offset(co as isize)).nschrs
}

/*
 * Write array of member chrs of color number "co" into chars[],
 * whose length chars_len must be at least as long as indicated by
 * pg_reg_getnumcharacters(), else not all chars will be returned.
 *
 * Fetching the members of WHITE, RAINBOW, or a pseudocolor is not supported.
 *
 * Caution: this is a relatively expensive operation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_reg_getcharacters(
    regex: *const regex_t,
    co: c_int,
    mut chars: *mut pg_wchar,
    mut chars_len: c_int,
) {
    let cm: *mut colormap;
    let mut c: chr;

    Assert!(!regex.is_null() && (*regex).re_magic == REMAGIC);
    cm = &raw mut (*((*regex).re_guts as *mut guts)).cmap;

    /* co > cm->max compares in size_t */
    if co <= 0 || co as usize > (*cm).max || chars_len <= 0 {
        return;
    }
    if (*(*cm).cd.offset(co as isize)).flags & PSEUDO != 0 {
        return;
    }

    /*
     * We need only examine the low character map; there should not be any
     * matching entries in the high map.
     */
    c = CHR_MIN as chr;
    while c <= MAX_SIMPLE_CHR as chr {
        if *(*cm).locolormap.add((c - CHR_MIN as chr) as usize) as c_int == co {
            *chars = c;
            chars = chars.add(1);
            chars_len -= 1;
            if chars_len == 0 {
                break;
            }
        }
        c += 1;
    }
}
