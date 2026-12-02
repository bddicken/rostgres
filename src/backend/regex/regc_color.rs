/*
 * colorings of characters
 * This file is #included by regcomp.c.
 *
 * Copyright (c) 1998, 1999 Henry Spencer.  All rights reserved.
 *
 * Development of this software was funded, in part, by Cray Research Inc.,
 * UUNET Communications Services Inc., Sun Microsystems Inc., and Scriptics
 * Corporation, none of whom are responsible for the results.  The author
 * thanks all of them.
 *
 * Redistribution and use in source and binary forms -- with or without
 * modification -- are permitted for any purpose, provided that
 * redistributions in source form retain this entire copyright notice and
 * indicate the origin and nature of any modifications.
 *
 * I'd appreciate being given credit for this package in the documentation
 * of software which uses it, but that is not a requirement.
 *
 * THIS SOFTWARE IS PROVIDED ``AS IS'' AND ANY EXPRESS OR IMPLIED WARRANTIES,
 * INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY
 * AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED.  IN NO EVENT SHALL
 * HENRY SPENCER BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL,
 * EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO,
 * PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS;
 * OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY,
 * WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR
 * OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF
 * ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
 *
 * src/backend/regex/regc_color.rs
 *
 * Ported from regc_color.c.
 *
 *
 * Note that there are some incestuous relationships between this code and
 * NFA arc maintenance, which perhaps ought to be cleaned up sometime.
 *
 * Port notes.
 *
 * regc_color.c is #included by regcomp.c; see the notes at the top of
 * regcomp.rs for how the unit is laid out.  The file's own macros CISERR()
 * and CERR(e) read and set cm->v->err; they are functions taking the
 * colormap.  pg_reg_getcolor() is the file's one function with external
 * linkage.  A color is a short: cm->cd[co] is cd.offset(co as isize), and
 * the int constants COLORLESS, NOSUB, RAINBOW and WHITE are compared with a
 * promoted color (co as c_int).  The color counters of the scans over
 * cm->cd (okcolors, rainbow, colorcomplement) are incremented with
 * wrapping_add: the C's co++ wraps to a negative short after MAX_COLOR.
 * dumpchr()'s putc() has no binding; it is written as fprintf "%c", which
 * writes the same byte.
 */

use core::ffi::*;
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::{INT_MAX, memcpy, memset};
use pg_sys::*;

use crate::regc_locale::cclass_column_index;
use crate::regc_nfa::{findarc, newarc};
use crate::regcomp::{CANTMATCH, NOERR, PLAIN, VERR, VISERR, vars};

pg_check_decl!(pg_reg_getcolor(_, _));

/// `#define CISERR() VISERR(cm->v)`
#[inline(always)]
unsafe fn CISERR(cm: *mut colormap) -> bool {
    VISERR((*cm).v as *mut vars)
}

/// `#define CERR(e) VERR(cm->v, (e))`
#[inline(always)]
unsafe fn CERR(cm: *mut colormap, e: c_int) -> c_int {
    VERR((*cm).v as *mut vars, e)
}

/*
 * initcm - set up new colormap
 */
pub(crate) unsafe fn initcm(v: *mut vars, cm: *mut colormap) {
    let cd: *mut colordesc;

    (*cm).magic = CMMAGIC;
    (*cm).v = v as *mut pg_sys::vars;

    (*cm).ncds = NINLINECDS;
    (*cm).cd = (&raw mut (*cm).cdspace).cast::<colordesc>();
    (*cm).max = 0;
    (*cm).free = 0;

    cd = (*cm).cd; /* cm->cd[WHITE] */
    (*cd).nschrs = MAX_SIMPLE_CHR - CHR_MIN + 1;
    (*cd).nuchrs = 1;
    (*cd).sub = NOSUB as color;
    (*cd).arcs = null_mut();
    (*cd).firstchr = CHR_MIN as chr;
    (*cd).flags = 0;

    (*cm).locolormap =
        MALLOC(((MAX_SIMPLE_CHR - CHR_MIN + 1) as usize).wrapping_mul(size_of::<color>()))
            as *mut color;
    if (*cm).locolormap.is_null() {
        CERR(cm, REG_ESPACE);
        (*cm).cmranges = null_mut(); /* prevent failure during freecm */
        (*cm).hicolormap = null_mut();
        return;
    }
    /* this memset relies on WHITE being zero: */
    memset(
        (*cm).locolormap.cast(),
        WHITE,
        ((MAX_SIMPLE_CHR - CHR_MIN + 1) as usize).wrapping_mul(size_of::<color>()),
    );

    memset(
        (&raw mut (*cm).classbits).cast(),
        0,
        size_of::<[c_int; NUM_CCLASSES as usize]>(),
    );
    (*cm).numcmranges = 0;
    (*cm).cmranges = null_mut();
    (*cm).maxarrayrows = 4; /* arbitrary initial allocation */
    (*cm).hiarrayrows = 1; /* but we have only one row/col initially */
    (*cm).hiarraycols = 1;
    (*cm).hicolormap =
        MALLOC(((*cm).maxarrayrows as usize).wrapping_mul(size_of::<color>())) as *mut color;
    if (*cm).hicolormap.is_null() {
        CERR(cm, REG_ESPACE);
        return;
    }
    /* initialize the "all other characters" row to WHITE */
    *(*cm).hicolormap = WHITE as color;
}

/*
 * freecm - free dynamically-allocated things in a colormap
 */
pub(crate) unsafe fn freecm(cm: *mut colormap) {
    (*cm).magic = 0;
    if (*cm).cd != (&raw mut (*cm).cdspace).cast::<colordesc>() {
        FREE((*cm).cd);
    }
    if !(*cm).locolormap.is_null() {
        FREE((*cm).locolormap);
    }
    if !(*cm).cmranges.is_null() {
        FREE((*cm).cmranges);
    }
    if !(*cm).hicolormap.is_null() {
        FREE((*cm).hicolormap);
    }
}

/*
 * pg_reg_getcolor - slow case of GETCOLOR()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_reg_getcolor(cm: *mut colormap, c: chr) -> color {
    let mut rownum: c_int;
    let colnum: c_int;
    let mut low: c_int;
    let mut high: c_int;

    /* Should not be used for chrs in the locolormap */
    Assert!(c > MAX_SIMPLE_CHR as chr);

    /*
     * Find which row it's in.  The colormapranges are in order, so we can use
     * binary search.
     */
    rownum = 0; /* if no match, use array row zero */
    low = 0;
    high = (*cm).numcmranges;
    while low < high {
        let middle: c_int = low + (high - low) / 2;
        let cmr: *const colormaprange = (*cm).cmranges.offset(middle as isize);

        if c < (*cmr).cmin {
            high = middle;
        } else if c > (*cmr).cmax {
            low = middle + 1;
        } else {
            rownum = (*cmr).rownum; /* found a match */
            break;
        }
    }

    /*
     * Find which column it's in --- this is all locale-dependent.
     */
    if (*cm).hiarraycols > 1 {
        colnum = cclass_column_index(cm, c);
        *(*cm)
            .hicolormap
            .offset((rownum * (*cm).hiarraycols + colnum) as isize)
    } else {
        /* fast path if no relevant cclasses */
        *(*cm).hicolormap.offset(rownum as isize)
    }
}

/*
 * maxcolor - report largest color number in use
 */
pub(crate) unsafe fn maxcolor(cm: *mut colormap) -> color {
    if CISERR(cm) {
        return COLORLESS as color;
    }

    (*cm).max as color
}

/*
 * newcolor - find a new color (must be assigned at once)
 * Beware:	may relocate the colordescs.
 */
pub(crate) unsafe fn newcolor(cm: *mut colormap) -> color /* COLORLESS for error */ {
    let cd: *mut colordesc;
    let mut n: usize;

    if CISERR(cm) {
        return COLORLESS as color;
    }

    if (*cm).free != 0 {
        Assert!((*cm).free > 0);
        Assert!(((*cm).free as usize) < (*cm).ncds);
        cd = (*cm).cd.offset((*cm).free as isize);
        Assert!(UNUSEDCOLOR(cd) != 0);
        Assert!((*cd).arcs.is_null());
        (*cm).free = (*cd).sub;
    } else if (*cm).max < (*cm).ncds - 1 {
        (*cm).max += 1;
        cd = (*cm).cd.add((*cm).max);
    } else {
        /* oops, must allocate more */
        let newCd: *mut colordesc;

        if (*cm).max == MAX_COLOR as usize {
            CERR(cm, REG_ECOLORS);
            return COLORLESS as color; /* too many colors */
        }

        n = (*cm).ncds * 2;
        if n > (MAX_COLOR + 1) as usize {
            n = (MAX_COLOR + 1) as usize;
        }
        /* the MAX_COLOR+1 limit ensures these alloc sizes can't overflow: */
        if (*cm).cd == (&raw mut (*cm).cdspace).cast::<colordesc>() {
            newCd = MALLOC(n * size_of::<colordesc>()) as *mut colordesc;
            if !newCd.is_null() {
                memcpy(
                    VS(newCd),
                    VS(&raw const (*cm).cdspace),
                    (*cm).ncds * size_of::<colordesc>(),
                );
            }
        } else {
            newCd = REALLOC((*cm).cd, n * size_of::<colordesc>()) as *mut colordesc;
        }
        if newCd.is_null() {
            CERR(cm, REG_ESPACE);
            return COLORLESS as color;
        }
        (*cm).cd = newCd;
        (*cm).ncds = n;
        Assert!((*cm).max < (*cm).ncds - 1);
        (*cm).max += 1;
        cd = (*cm).cd.add((*cm).max);
    }

    (*cd).nschrs = 0;
    (*cd).nuchrs = 0;
    (*cd).sub = NOSUB as color;
    (*cd).arcs = null_mut();
    (*cd).firstchr = CHR_MIN as chr; /* in case never set otherwise */
    (*cd).flags = 0;

    cd.offset_from((*cm).cd) as color
}

/*
 * freecolor - free a color (must have no arcs or subcolor)
 */
pub(crate) unsafe fn freecolor(cm: *mut colormap, co: color) {
    let cd: *mut colordesc = (*cm).cd.wrapping_offset(co as isize);
    let mut pco: color;
    let mut nco: color; /* for freelist scan */

    Assert!(co >= 0);
    if co as c_int == WHITE {
        return;
    }

    Assert!((*cd).arcs.is_null());
    Assert!((*cd).sub as c_int == NOSUB);
    Assert!((*cd).nschrs == 0);
    Assert!((*cd).nuchrs == 0);
    (*cd).flags = FREECOL;

    if co as usize == (*cm).max {
        while (*cm).max > WHITE as usize && UNUSEDCOLOR((*cm).cd.add((*cm).max)) != 0 {
            (*cm).max -= 1;
        }
        Assert!((*cm).free >= 0);
        while (*cm).free as usize > (*cm).max {
            (*cm).free = (*(*cm).cd.offset((*cm).free as isize)).sub;
        }
        if (*cm).free > 0 {
            Assert!(((*cm).free as usize) < (*cm).max);
            pco = (*cm).free;
            nco = (*(*cm).cd.offset(pco as isize)).sub;
            while nco > 0 {
                if nco as usize > (*cm).max {
                    /* take this one out of freelist */
                    nco = (*(*cm).cd.offset(nco as isize)).sub;
                    (*(*cm).cd.offset(pco as isize)).sub = nco;
                } else {
                    Assert!((nco as usize) < (*cm).max);
                    pco = nco;
                    nco = (*(*cm).cd.offset(pco as isize)).sub;
                }
            }
        }
    } else {
        (*cd).sub = (*cm).free;
        (*cm).free = cd.offset_from((*cm).cd) as color;
    }
}

/*
 * pseudocolor - allocate a false color, to be managed by other means
 */
pub(crate) unsafe fn pseudocolor(cm: *mut colormap) -> color {
    let co: color;
    let cd: *mut colordesc;

    co = newcolor(cm);
    if CISERR(cm) {
        return COLORLESS as color;
    }
    cd = (*cm).cd.offset(co as isize);
    (*cd).nschrs = 0;
    (*cd).nuchrs = 1; /* pretend it is in the upper map */
    (*cd).sub = NOSUB as color;
    (*cd).arcs = null_mut();
    (*cd).firstchr = CHR_MIN as chr;
    (*cd).flags = PSEUDO;
    co
}

/*
 * subcolor - allocate a new subcolor (if necessary) to this chr
 *
 * This works only for chrs that map into the low color map.
 */
pub(crate) unsafe fn subcolor(cm: *mut colormap, c: chr) -> color {
    let co: color; /* current color of c */
    let sco: color; /* new subcolor */

    Assert!(c <= MAX_SIMPLE_CHR as chr);

    co = *(*cm)
        .locolormap
        .add(c.wrapping_sub(CHR_MIN as chr) as usize);
    sco = newsub(cm, co);
    if CISERR(cm) {
        return COLORLESS as color;
    }
    Assert!(sco as c_int != COLORLESS);

    if co == sco {
        /* already in an open subcolor */
        return co; /* rest is redundant */
    }
    (*(*cm).cd.offset(co as isize)).nschrs = (*(*cm).cd.offset(co as isize)).nschrs.wrapping_sub(1);
    if (*(*cm).cd.offset(sco as isize)).nschrs == 0 {
        (*(*cm).cd.offset(sco as isize)).firstchr = c;
    }
    (*(*cm).cd.offset(sco as isize)).nschrs =
        (*(*cm).cd.offset(sco as isize)).nschrs.wrapping_add(1);
    *(*cm)
        .locolormap
        .add(c.wrapping_sub(CHR_MIN as chr) as usize) = sco;
    sco
}

/*
 * subcolorhi - allocate a new subcolor (if necessary) to this colormap entry
 *
 * This is the same processing as subcolor(), but for entries in the high
 * colormap, which do not necessarily correspond to exactly one chr code.
 */
pub(crate) unsafe fn subcolorhi(cm: *mut colormap, pco: *mut color) -> color {
    let co: color; /* current color of entry */
    let sco: color; /* new subcolor */

    co = *pco;
    sco = newsub(cm, co);
    if CISERR(cm) {
        return COLORLESS as color;
    }
    Assert!(sco as c_int != COLORLESS);

    if co == sco {
        /* already in an open subcolor */
        return co; /* rest is redundant */
    }
    (*(*cm).cd.offset(co as isize)).nuchrs = (*(*cm).cd.offset(co as isize)).nuchrs.wrapping_sub(1);
    (*(*cm).cd.offset(sco as isize)).nuchrs =
        (*(*cm).cd.offset(sco as isize)).nuchrs.wrapping_add(1);
    *pco = sco;
    sco
}

/*
 * newsub - allocate a new subcolor (if necessary) for a color
 */
pub(crate) unsafe fn newsub(cm: *mut colormap, co: color) -> color {
    let mut sco: color; /* new subcolor */

    sco = (*(*cm).cd.offset(co as isize)).sub;
    if sco as c_int == NOSUB {
        /* color has no open subcolor */
        /* optimization: singly-referenced color need not be subcolored */
        if (*(*cm).cd.offset(co as isize))
            .nschrs
            .wrapping_add((*(*cm).cd.offset(co as isize)).nuchrs)
            == 1
        {
            return co;
        }
        sco = newcolor(cm); /* must create subcolor */
        if sco as c_int == COLORLESS {
            Assert!(CISERR(cm));
            return COLORLESS as color;
        }
        (*(*cm).cd.offset(co as isize)).sub = sco;
        (*(*cm).cd.offset(sco as isize)).sub = sco; /* open subcolor points to self */
    }
    Assert!(sco as c_int != NOSUB);

    sco
}

/*
 * newhicolorrow - get a new row in the hicolormap, cloning it from oldrow
 *
 * Returns array index of new row.  Note the array might move.
 */
pub(crate) unsafe fn newhicolorrow(cm: *mut colormap, oldrow: c_int) -> c_int {
    let newrow: c_int = (*cm).hiarrayrows;
    let newrowptr: *mut color;
    let mut i: c_int;

    /* Assign a fresh array row index, enlarging storage if needed */
    if newrow >= (*cm).maxarrayrows {
        let newarray: *mut color;

        if (*cm).maxarrayrows >= INT_MAX / (*cm).hiarraycols.wrapping_mul(2) {
            CERR(cm, REG_ESPACE);
            return 0;
        }
        newarray = REALLOC_ARRAY::<color>(
            (*cm).hicolormap,
            (*cm)
                .maxarrayrows
                .wrapping_mul(2)
                .wrapping_mul((*cm).hiarraycols) as Size,
        );
        if newarray.is_null() {
            CERR(cm, REG_ESPACE);
            return 0;
        }
        (*cm).hicolormap = newarray;
        (*cm).maxarrayrows = (*cm).maxarrayrows.wrapping_mul(2);
    }
    (*cm).hiarrayrows = (*cm).hiarrayrows.wrapping_add(1);

    /* Copy old row data */
    newrowptr = (*cm)
        .hicolormap
        .offset(newrow.wrapping_mul((*cm).hiarraycols) as isize);
    memcpy(
        newrowptr.cast(),
        (*cm)
            .hicolormap
            .offset(oldrow.wrapping_mul((*cm).hiarraycols) as isize)
            .cast(),
        ((*cm).hiarraycols as usize).wrapping_mul(size_of::<color>()),
    );

    /* Increase color reference counts to reflect new colormap entries */
    i = 0;
    while i < (*cm).hiarraycols {
        let cd: *mut colordesc = (*cm).cd.offset(*newrowptr.offset(i as isize) as isize);

        (*cd).nuchrs = (*cd).nuchrs.wrapping_add(1);
        i += 1;
    }

    newrow
}

/*
 * newhicolorcols - create a new set of columns in the high colormap
 *
 * Essentially, extends the 2-D array to the right with a copy of itself.
 */
pub(crate) unsafe fn newhicolorcols(cm: *mut colormap) {
    let newarray: *mut color;
    let mut r: c_int;
    let mut c: c_int;

    if (*cm).hiarraycols >= INT_MAX / (*cm).maxarrayrows.wrapping_mul(2) {
        CERR(cm, REG_ESPACE);
        return;
    }
    newarray = REALLOC_ARRAY::<color>(
        (*cm).hicolormap,
        (*cm)
            .maxarrayrows
            .wrapping_mul((*cm).hiarraycols)
            .wrapping_mul(2) as Size,
    );
    if newarray.is_null() {
        CERR(cm, REG_ESPACE);
        return;
    }
    (*cm).hicolormap = newarray;

    /* Duplicate existing columns to the right, and increase ref counts */
    /* Must work backwards in the array because we realloc'd in place */
    r = (*cm).hiarrayrows - 1;
    while r >= 0 {
        let oldrowptr: *mut color = newarray.offset((r * (*cm).hiarraycols) as isize);
        let newrowptr: *mut color = newarray.offset((r * (*cm).hiarraycols * 2) as isize);
        let newrowptr2: *mut color = newrowptr.offset((*cm).hiarraycols as isize);

        c = 0;
        while c < (*cm).hiarraycols {
            let co: color = *oldrowptr.offset(c as isize);

            /* newrowptr[c] = newrowptr2[c] = co; */
            *newrowptr2.offset(c as isize) = co;
            *newrowptr.offset(c as isize) = co;
            (*(*cm).cd.offset(co as isize)).nuchrs =
                (*(*cm).cd.offset(co as isize)).nuchrs.wrapping_add(1);
            c += 1;
        }
        r -= 1;
    }

    (*cm).hiarraycols = (*cm).hiarraycols.wrapping_mul(2);
}

/*
 * subcolorcvec - allocate new subcolors to cvec members, fill in arcs
 *
 * For each chr "c" represented by the cvec, do the equivalent of
 * newarc(v->nfa, PLAIN, subcolor(v->cm, c), lp, rp);
 *
 * Note that in typical cases, many of the subcolors are the same.
 * While newarc() would discard duplicate arc requests, we can save
 * some cycles by not calling it repetitively to begin with.  This is
 * mechanized with the "lastsubcolor" state variable.
 */
pub(crate) unsafe fn subcolorcvec(v: *mut vars, cv: *mut cvec, lp: *mut state, rp: *mut state) {
    let cm: *mut colormap = (*v).cm;
    let mut lastsubcolor: color = COLORLESS as color;
    let mut ch: chr;
    let mut from: chr;
    let mut to: chr;
    let mut p: *const chr;
    let mut i: c_int;

    /* ordinary characters */
    p = (*cv).chrs;
    i = (*cv).nchrs;
    while i > 0 {
        ch = *p;
        subcoloronechr(v, ch, lp, rp, &raw mut lastsubcolor);
        NOERR!(v);
        p = p.add(1);
        i -= 1;
    }

    /* and the ranges */
    p = (*cv).ranges;
    i = (*cv).nranges;
    while i > 0 {
        from = *p;
        to = *p.add(1);
        if from <= MAX_SIMPLE_CHR as chr {
            /* deal with simple chars one at a time */
            let lim: chr = if to <= MAX_SIMPLE_CHR as chr {
                to
            } else {
                MAX_SIMPLE_CHR as chr
            };

            while from <= lim {
                let sco: color = subcolor(cm, from);

                NOERR!(v);
                if sco != lastsubcolor {
                    newarc((*v).nfa, PLAIN, sco, lp, rp);
                    NOERR!(v);
                    lastsubcolor = sco;
                }
                from = from.wrapping_add(1);
            }
        }
        /* deal with any part of the range that's above MAX_SIMPLE_CHR */
        if from < to {
            subcoloronerange(v, from, to, lp, rp, &raw mut lastsubcolor);
        } else if from == to {
            subcoloronechr(v, from, lp, rp, &raw mut lastsubcolor);
        }
        NOERR!(v);
        p = p.add(2);
        i -= 1;
    }

    /* and deal with cclass if any */
    if (*cv).cclasscode >= 0 {
        let classbit: c_int;
        let mut pco: *mut color;
        let mut r: c_int;
        let mut c: c_int;
        /* &cm->classbits[cv->cclasscode] */
        let pclassbit: *mut c_int = (&raw mut (*cm).classbits)
            .cast::<c_int>()
            .offset((*cv).cclasscode as isize);

        /* Enlarge array if we don't have a column bit assignment for cclass */
        if *pclassbit == 0 {
            *pclassbit = (*cm).hiarraycols;
            newhicolorcols(cm);
            NOERR!(v);
        }
        /* Apply subcolorhi() and make arc for each entry in relevant cols */
        classbit = *pclassbit;
        pco = (*cm).hicolormap;
        r = 0;
        while r < (*cm).hiarrayrows {
            c = 0;
            while c < (*cm).hiarraycols {
                if (c & classbit) != 0 {
                    let sco: color = subcolorhi(cm, pco);

                    NOERR!(v);
                    /* add the arc if needed */
                    if sco != lastsubcolor {
                        newarc((*v).nfa, PLAIN, sco, lp, rp);
                        NOERR!(v);
                        lastsubcolor = sco;
                    }
                }
                pco = pco.add(1);
                c += 1;
            }
            r += 1;
        }
    }
}

/*
 * subcoloronechr - do subcolorcvec's work for a singleton chr
 *
 * We could just let subcoloronerange do this, but it's a bit more efficient
 * if we exploit the single-chr case.  Also, callers find it useful for this
 * to be able to handle both low and high chr codes.
 */
pub(crate) unsafe fn subcoloronechr(
    v: *mut vars,
    ch: chr,
    lp: *mut state,
    rp: *mut state,
    lastsubcolor: *mut color,
) {
    let cm: *mut colormap = (*v).cm;
    let newranges: *mut colormaprange;
    let mut numnewranges: c_int;
    let mut oldrange: *mut colormaprange;
    let mut oldrangen: c_int;
    let newrow: c_int;

    /* Easy case for low chr codes */
    if ch <= MAX_SIMPLE_CHR as chr {
        let sco: color = subcolor(cm, ch);

        NOERR!(v);
        if sco != *lastsubcolor {
            newarc((*v).nfa, PLAIN, sco, lp, rp);
            *lastsubcolor = sco;
        }
        return;
    }

    /*
     * Potentially, we could need two more colormapranges than we have now, if
     * the given chr is in the middle of some existing range.
     */
    newranges = MALLOC_ARRAY::<colormaprange>(((*cm).numcmranges + 2) as Size);
    if newranges.is_null() {
        CERR(cm, REG_ESPACE);
        return;
    }
    numnewranges = 0;

    /* Ranges before target are unchanged */
    oldrange = (*cm).cmranges;
    oldrangen = 0;
    while oldrangen < (*cm).numcmranges {
        if (*oldrange).cmax >= ch {
            break;
        }
        *newranges.offset(numnewranges as isize) = *oldrange;
        numnewranges += 1;
        oldrange = oldrange.add(1);
        oldrangen += 1;
    }

    /* Match target chr against current range */
    if oldrangen >= (*cm).numcmranges || (*oldrange).cmin > ch {
        /* chr does not belong to any existing range, make a new one */
        (*newranges.offset(numnewranges as isize)).cmin = ch;
        (*newranges.offset(numnewranges as isize)).cmax = ch;
        /* row state should be cloned from the "all others" row */
        newrow = newhicolorrow(cm, 0);
        (*newranges.offset(numnewranges as isize)).rownum = newrow;
        numnewranges += 1;
    } else if (*oldrange).cmin == (*oldrange).cmax {
        /* we have an existing singleton range matching the chr */
        *newranges.offset(numnewranges as isize) = *oldrange;
        numnewranges += 1;
        newrow = (*oldrange).rownum;
        /* we've now fully processed this old range */
        oldrange = oldrange.add(1);
        oldrangen += 1;
    } else {
        /* chr is a subset of this existing range, must split it */
        if ch > (*oldrange).cmin {
            /* emit portion of old range before chr */
            (*newranges.offset(numnewranges as isize)).cmin = (*oldrange).cmin;
            (*newranges.offset(numnewranges as isize)).cmax = ch.wrapping_sub(1);
            (*newranges.offset(numnewranges as isize)).rownum = (*oldrange).rownum;
            numnewranges += 1;
        }
        /* emit chr as singleton range, initially cloning from range */
        (*newranges.offset(numnewranges as isize)).cmin = ch;
        (*newranges.offset(numnewranges as isize)).cmax = ch;
        newrow = newhicolorrow(cm, (*oldrange).rownum);
        (*newranges.offset(numnewranges as isize)).rownum = newrow;
        numnewranges += 1;
        if ch < (*oldrange).cmax {
            /* emit portion of old range after chr */
            (*newranges.offset(numnewranges as isize)).cmin = ch.wrapping_add(1);
            (*newranges.offset(numnewranges as isize)).cmax = (*oldrange).cmax;
            /* must clone the row if we are making two new ranges from old */
            (*newranges.offset(numnewranges as isize)).rownum = if ch > (*oldrange).cmin {
                newhicolorrow(cm, (*oldrange).rownum)
            } else {
                (*oldrange).rownum
            };
            numnewranges += 1;
        }
        /* we've now fully processed this old range */
        oldrange = oldrange.add(1);
        oldrangen += 1;
    }

    /* Update colors in newrow and create arcs as needed */
    subcoloronerow(v, newrow, lp, rp, lastsubcolor);

    /* Ranges after target are unchanged */
    while oldrangen < (*cm).numcmranges {
        *newranges.offset(numnewranges as isize) = *oldrange;
        numnewranges += 1;
        oldrange = oldrange.add(1);
        oldrangen += 1;
    }

    /* Assert our original space estimate was adequate */
    Assert!(numnewranges <= ((*cm).numcmranges + 2));

    /* And finally, store back the updated list of ranges */
    if !(*cm).cmranges.is_null() {
        FREE((*cm).cmranges);
    }
    (*cm).cmranges = newranges;
    (*cm).numcmranges = numnewranges;
}

/*
 * subcoloronerange - do subcolorcvec's work for a high range
 */
pub(crate) unsafe fn subcoloronerange(
    v: *mut vars,
    mut from: chr,
    to: chr,
    lp: *mut state,
    rp: *mut state,
    lastsubcolor: *mut color,
) {
    let cm: *mut colormap = (*v).cm;
    let newranges: *mut colormaprange;
    let mut numnewranges: c_int;
    let mut oldrange: *mut colormaprange;
    let mut oldrangen: c_int;
    let mut newrow: c_int;

    /* Caller should take care of non-high-range cases */
    Assert!(from > MAX_SIMPLE_CHR as chr);
    Assert!(from < to);

    /*
     * Potentially, if we have N non-adjacent ranges, we could need as many as
     * 2N+1 result ranges (consider case where new range spans 'em all).
     */
    newranges = MALLOC_ARRAY::<colormaprange>(((*cm).numcmranges * 2 + 1) as Size);
    if newranges.is_null() {
        CERR(cm, REG_ESPACE);
        return;
    }
    numnewranges = 0;

    /* Ranges before target are unchanged */
    oldrange = (*cm).cmranges;
    oldrangen = 0;
    while oldrangen < (*cm).numcmranges {
        if (*oldrange).cmax >= from {
            break;
        }
        *newranges.offset(numnewranges as isize) = *oldrange;
        numnewranges += 1;
        oldrange = oldrange.add(1);
        oldrangen += 1;
    }

    /*
     * Deal with ranges that (partially) overlap the target.  As we process
     * each such range, increase "from" to remove the dealt-with characters
     * from the target range.
     */
    while oldrangen < (*cm).numcmranges && (*oldrange).cmin <= to {
        if from < (*oldrange).cmin {
            /* Handle portion of new range that corresponds to no old range */
            (*newranges.offset(numnewranges as isize)).cmin = from;
            (*newranges.offset(numnewranges as isize)).cmax = (*oldrange).cmin.wrapping_sub(1);
            /* row state should be cloned from the "all others" row */
            newrow = newhicolorrow(cm, 0);
            (*newranges.offset(numnewranges as isize)).rownum = newrow;
            numnewranges += 1;
            /* Update colors in newrow and create arcs as needed */
            subcoloronerow(v, newrow, lp, rp, lastsubcolor);
            /* We've now fully processed the part of new range before old */
            from = (*oldrange).cmin;
        }

        if from <= (*oldrange).cmin && to >= (*oldrange).cmax {
            /* old range is fully contained in new, process it in-place */
            *newranges.offset(numnewranges as isize) = *oldrange;
            numnewranges += 1;
            newrow = (*oldrange).rownum;
            from = (*oldrange).cmax.wrapping_add(1);
        } else {
            /* some part of old range does not overlap new range */
            if from > (*oldrange).cmin {
                /* emit portion of old range before new range */
                (*newranges.offset(numnewranges as isize)).cmin = (*oldrange).cmin;
                (*newranges.offset(numnewranges as isize)).cmax = from.wrapping_sub(1);
                (*newranges.offset(numnewranges as isize)).rownum = (*oldrange).rownum;
                numnewranges += 1;
            }
            /* emit common subrange, initially cloning from old range */
            (*newranges.offset(numnewranges as isize)).cmin = from;
            (*newranges.offset(numnewranges as isize)).cmax = if to < (*oldrange).cmax {
                to
            } else {
                (*oldrange).cmax
            };
            newrow = newhicolorrow(cm, (*oldrange).rownum);
            (*newranges.offset(numnewranges as isize)).rownum = newrow;
            numnewranges += 1;
            if to < (*oldrange).cmax {
                /* emit portion of old range after new range */
                (*newranges.offset(numnewranges as isize)).cmin = to.wrapping_add(1);
                (*newranges.offset(numnewranges as isize)).cmax = (*oldrange).cmax;
                /* must clone the row if we are making two new ranges from old */
                (*newranges.offset(numnewranges as isize)).rownum = if from > (*oldrange).cmin {
                    newhicolorrow(cm, (*oldrange).rownum)
                } else {
                    (*oldrange).rownum
                };
                numnewranges += 1;
            }
            from = (*oldrange).cmax.wrapping_add(1);
        }
        /* Update colors in newrow and create arcs as needed */
        subcoloronerow(v, newrow, lp, rp, lastsubcolor);
        /* we've now fully processed this old range */
        oldrange = oldrange.add(1);
        oldrangen += 1;
    }

    if from <= to {
        /* Handle portion of new range that corresponds to no old range */
        (*newranges.offset(numnewranges as isize)).cmin = from;
        (*newranges.offset(numnewranges as isize)).cmax = to;
        /* row state should be cloned from the "all others" row */
        newrow = newhicolorrow(cm, 0);
        (*newranges.offset(numnewranges as isize)).rownum = newrow;
        numnewranges += 1;
        /* Update colors in newrow and create arcs as needed */
        subcoloronerow(v, newrow, lp, rp, lastsubcolor);
    }

    /* Ranges after target are unchanged */
    while oldrangen < (*cm).numcmranges {
        *newranges.offset(numnewranges as isize) = *oldrange;
        numnewranges += 1;
        oldrange = oldrange.add(1);
        oldrangen += 1;
    }

    /* Assert our original space estimate was adequate */
    Assert!(numnewranges <= ((*cm).numcmranges * 2 + 1));

    /* And finally, store back the updated list of ranges */
    if !(*cm).cmranges.is_null() {
        FREE((*cm).cmranges);
    }
    (*cm).cmranges = newranges;
    (*cm).numcmranges = numnewranges;
}

/*
 * subcoloronerow - do subcolorcvec's work for one new row in the high colormap
 */
pub(crate) unsafe fn subcoloronerow(
    v: *mut vars,
    rownum: c_int,
    lp: *mut state,
    rp: *mut state,
    lastsubcolor: *mut color,
) {
    let cm: *mut colormap = (*v).cm;
    let mut pco: *mut color;
    let mut i: c_int;

    /* Apply subcolorhi() and make arc for each entry in row */
    pco = (*cm)
        .hicolormap
        .offset(rownum.wrapping_mul((*cm).hiarraycols) as isize);
    i = 0;
    while i < (*cm).hiarraycols {
        let sco: color = subcolorhi(cm, pco);

        NOERR!(v);
        /* make the arc if needed */
        if sco != *lastsubcolor {
            newarc((*v).nfa, PLAIN, sco, lp, rp);
            NOERR!(v);
            *lastsubcolor = sco;
        }
        pco = pco.add(1);
        i += 1;
    }
}

/*
 * okcolors - promote subcolors to full colors
 */
pub(crate) unsafe fn okcolors(nfa: *mut nfa, cm: *mut colormap) {
    let mut cd: *mut colordesc;
    let end: *mut colordesc = CDEND(cm);
    let mut scd: *mut colordesc;
    let mut a: *mut arc;
    let mut co: color;
    let mut sco: color;

    cd = (*cm).cd;
    co = 0;
    while cd < end {
        sco = (*cd).sub;
        if UNUSEDCOLOR(cd) != 0 || sco as c_int == NOSUB {
            /* has no subcolor, no further action */
        } else if sco == co {
            /* is subcolor, let parent deal with it */
        } else if (*cd).nschrs == 0 && (*cd).nuchrs == 0 {
            /*
             * Parent is now empty, so just change all its arcs to the
             * subcolor, then free the parent.
             *
             * It is not obvious that simply relabeling the arcs like this is
             * OK; it appears to risk creating duplicate arcs.  We are
             * basically relying on the assumption that processing of a
             * bracket expression can't create arcs of both a color and its
             * subcolor between the bracket's endpoints.
             */
            (*cd).sub = NOSUB as color;
            scd = (*cm).cd.offset(sco as isize);
            Assert!((*scd).nschrs > 0 || (*scd).nuchrs > 0);
            Assert!((*scd).sub == sco);
            (*scd).sub = NOSUB as color;
            loop {
                a = (*cd).arcs;
                if a.is_null() {
                    break;
                }
                Assert!((*a).co == co);
                uncolorchain(cm, a);
                (*a).co = sco;
                colorchain(cm, a);
            }
            freecolor(cm, co);
        } else {
            /* parent's arcs must gain parallel subcolor arcs */
            (*cd).sub = NOSUB as color;
            scd = (*cm).cd.offset(sco as isize);
            Assert!((*scd).nschrs > 0 || (*scd).nuchrs > 0);
            Assert!((*scd).sub == sco);
            (*scd).sub = NOSUB as color;
            a = (*cd).arcs;
            while !a.is_null() {
                Assert!((*a).co == co);
                newarc(nfa, (*a).type_, sco, (*a).from, (*a).to);
                a = (*a).colorchain;
            }
        }
        cd = cd.add(1);
        co = co.wrapping_add(1);
    }
}

/*
 * colorchain - add this arc to the color chain of its color
 */
pub(crate) unsafe fn colorchain(cm: *mut colormap, a: *mut arc) {
    let cd: *mut colordesc = (*cm).cd.wrapping_offset((*a).co as isize);

    Assert!((*a).co >= 0);
    if !(*cd).arcs.is_null() {
        (*(*cd).arcs).colorchainRev = a;
    }
    (*a).colorchain = (*cd).arcs;
    (*a).colorchainRev = null_mut();
    (*cd).arcs = a;
}

/*
 * uncolorchain - delete this arc from the color chain of its color
 */
pub(crate) unsafe fn uncolorchain(cm: *mut colormap, a: *mut arc) {
    let cd: *mut colordesc = (*cm).cd.wrapping_offset((*a).co as isize);
    let aa: *mut arc = (*a).colorchainRev;

    Assert!((*a).co >= 0);
    if aa.is_null() {
        Assert!((*cd).arcs == a);
        (*cd).arcs = (*a).colorchain;
    } else {
        Assert!((*aa).colorchain == a);
        (*aa).colorchain = (*a).colorchain;
    }
    if !(*a).colorchain.is_null() {
        (*(*a).colorchain).colorchainRev = aa;
    }
    (*a).colorchain = null_mut(); /* paranoia */
    (*a).colorchainRev = null_mut();
}

/*
 * rainbow - add arcs of all full colors (but one) between specified states
 *
 * If there isn't an exception color, we now generate just a single arc
 * labeled RAINBOW, saving lots of arc-munging later on.
 */
pub(crate) unsafe fn rainbow(
    nfa: *mut nfa,
    cm: *mut colormap,
    type_: c_int,
    but: color, /* COLORLESS if no exceptions */
    from: *mut state,
    to: *mut state,
) {
    let mut cd: *mut colordesc;
    let end: *mut colordesc = CDEND(cm);
    let mut co: color;

    if but as c_int == COLORLESS {
        newarc(nfa, type_, RAINBOW as color, from, to);
        return;
    }

    /* Gotta do it the hard way.  Skip subcolors, pseudocolors, and "but" */
    cd = (*cm).cd;
    co = 0;
    while cd < end && !CISERR(cm) {
        if UNUSEDCOLOR(cd) == 0 && (*cd).sub != co && co != but && ((*cd).flags & PSEUDO) == 0 {
            newarc(nfa, type_, co, from, to);
        }
        cd = cd.add(1);
        co = co.wrapping_add(1);
    }
}

/*
 * colorcomplement - add arcs of complementary colors
 *
 * We add arcs of all colors that are not pseudocolors and do not match
 * any of the "of" state's PLAIN outarcs.
 *
 * The calling sequence ought to be reconciled with cloneouts().
 */
pub(crate) unsafe fn colorcomplement(
    nfa: *mut nfa,
    cm: *mut colormap,
    type_: c_int,
    of: *mut state,
    from: *mut state,
    to: *mut state,
) {
    let mut cd: *mut colordesc;
    let end: *mut colordesc = CDEND(cm);
    let mut co: color;
    let mut a: *mut arc;

    Assert!(of != from);

    /*
     * A RAINBOW arc matches all colors, making the complement empty.  But we
     * can't just return without making any arcs, because that would leave the
     * NFA disconnected which would break any future delsub().  Instead, make
     * a CANTMATCH arc.  Also set the HASCANTMATCH flag so we know we need to
     * clean that up at the start of NFA optimization.
     */
    if !findarc(of, PLAIN, RAINBOW as color).is_null() {
        newarc(nfa, CANTMATCH, 0, from, to);
        (*nfa).flags |= HASCANTMATCH;
        return;
    }

    /* Otherwise, transiently mark the colors that appear in of's out-arcs */
    a = (*of).outs;
    while !a.is_null() {
        if (*a).type_ == PLAIN {
            Assert!((*a).co >= 0);
            cd = (*cm).cd.offset((*a).co as isize);
            Assert!(UNUSEDCOLOR(cd) == 0);
            (*cd).flags |= COLMARK;
        }

        /*
         * There's no syntax for re-complementing a color set, so we cannot
         * see CANTMATCH arcs here.
         */
        Assert!((*a).type_ != CANTMATCH);
        a = (*a).outchain;
    }

    /* Scan colors, clear transient marks, add arcs for unmarked colors */
    cd = (*cm).cd;
    co = 0;
    while cd < end && !CISERR(cm) {
        if ((*cd).flags & COLMARK) != 0 {
            (*cd).flags &= !COLMARK;
        } else if UNUSEDCOLOR(cd) == 0 && ((*cd).flags & PSEUDO) == 0 {
            newarc(nfa, type_, co, from, to);
        }
        cd = cd.add(1);
        co = co.wrapping_add(1);
    }
}

/*
 * dumpcolors - debugging output
 */
#[cfg(REG_DEBUG)]
pub(crate) unsafe fn dumpcolors(cm: *mut colormap, f: *mut FILE) {
    let mut cd: *mut colordesc;
    let end: *mut colordesc;
    let mut co: color;
    let mut c: chr;

    fprintf!(f, "max %ld\n", (*cm).max as c_long);
    end = CDEND(cm);
    cd = (*cm).cd.add(1);
    co = 1;
    while cd < end {
        /* skip 0 */
        if UNUSEDCOLOR(cd) == 0 {
            Assert!((*cd).nschrs > 0 || (*cd).nuchrs > 0);
            if ((*cd).flags & PSEUDO) != 0 {
                fprintf!(f, "#%2ld(ps): ", co as c_long);
            } else {
                fprintf!(
                    f,
                    "#%2ld(%2d): ",
                    co as c_long,
                    (*cd).nschrs.wrapping_add((*cd).nuchrs)
                );
            }

            /*
             * Unfortunately, it's hard to do this next bit more efficiently.
             */
            c = CHR_MIN as chr;
            while c <= MAX_SIMPLE_CHR as chr {
                if GETCOLOR(cm, c) == co {
                    dumpchr(c, f);
                }
                c += 1;
            }
            fprintf!(f, "\n");
        }
        cd = cd.add(1);
        co = co.wrapping_add(1);
    }
    /* dump the high colormap if it contains anything interesting */
    if (*cm).hiarrayrows > 1 || (*cm).hiarraycols > 1 {
        let mut r: c_int;
        let mut c: c_int;
        let mut rowptr: *const color;

        fprintf!(f, "other:\t");
        c = 0;
        while c < (*cm).hiarraycols {
            fprintf!(f, "\t%ld", *(*cm).hicolormap.offset(c as isize) as c_long);
            c += 1;
        }
        fprintf!(f, "\n");
        r = 0;
        while r < (*cm).numcmranges {
            dumpchr((*(*cm).cmranges.offset(r as isize)).cmin, f);
            fprintf!(f, "..");
            dumpchr((*(*cm).cmranges.offset(r as isize)).cmax, f);
            fprintf!(f, ":");
            rowptr = (*cm)
                .hicolormap
                .offset(((*(*cm).cmranges.offset(r as isize)).rownum * (*cm).hiarraycols) as isize);
            c = 0;
            while c < (*cm).hiarraycols {
                fprintf!(f, "\t%ld", *rowptr.offset(c as isize) as c_long);
                c += 1;
            }
            fprintf!(f, "\n");
            r += 1;
        }
    }
}

/*
 * dumpchr - print a chr
 *
 * Kind of char-centric but works well enough for debug use.
 */
#[cfg(REG_DEBUG)]
unsafe fn dumpchr(c: chr, f: *mut FILE) {
    if c == b'\\' as chr {
        fprintf!(f, "\\\\");
    } else if c > b' ' as chr && c <= b'~' as chr {
        /* putc((char) c, f) */
        fprintf!(f, "%c", c as c_char as c_int);
    } else {
        /* (long) c, given to %lx: the bits of an unsigned long */
        fprintf!(f, "\\u%04lx", c as c_long as c_ulong);
    }
}
