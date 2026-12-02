/*
 * Utility functions for handling cvecs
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
 * src/backend/regex/regc_cvec.rs
 *
 * Ported from regc_cvec.c.
 *
 */

/*
 * Port notes.
 *
 * regc_cvec.c is #included by regcomp.c; see the notes at the top of
 * regcomp.rs for how the unit is laid out.  The library's assert() is
 * regcustom.h's Assert(): Assert!.
 */

use core::ffi::*;
use core::mem::size_of;

use pg_sys::*;

use crate::regcomp::{ERR, vars};

/*
 * Notes:
 * Only (selected) functions in _this_ file should treat the chr arrays
 * of a cvec as non-constant.
 */

/*
 * newcvec - allocate a new cvec
 *
 * Note: in current usage, nchrs and nranges are never so large that we risk
 * integer overflow in these size calculations, even with 32-bit size_t.
 */
pub(crate) unsafe fn newcvec(
    nchrs: c_int,   /* to hold this many chrs... */
    nranges: c_int, /* ... and this many ranges */
) -> *mut cvec {
    let nc: usize = (nchrs as usize).wrapping_add((nranges as usize).wrapping_mul(2));
    let n: usize = size_of::<cvec>().wrapping_add(nc.wrapping_mul(size_of::<chr>()));
    let cv: *mut cvec = MALLOC(n) as *mut cvec;

    if cv.is_null() {
        return core::ptr::null_mut();
    }
    (*cv).chrspace = nchrs;
    (*cv).chrs = ((cv as *mut c_char).add(size_of::<cvec>())) as *mut chr;
    (*cv).ranges = (*cv).chrs.offset(nchrs as isize);
    (*cv).rangespace = nranges;
    clearcvec(cv)
}

/*
 * clearcvec - clear a possibly-new cvec
 * Returns pointer as convenience.
 */
pub(crate) unsafe fn clearcvec(cv: *mut cvec) -> *mut cvec {
    Assert!(!cv.is_null());
    (*cv).nchrs = 0;
    (*cv).nranges = 0;
    (*cv).cclasscode = -1;
    cv
}

/*
 * addchr - add a chr to a cvec
 */
pub(crate) unsafe fn addchr(
    cv: *mut cvec, /* character vector */
    c: chr,        /* character to add */
) {
    Assert!((*cv).nchrs < (*cv).chrspace);
    *(*cv).chrs.offset((*cv).nchrs as isize) = c;
    (*cv).nchrs += 1;
}

/*
 * addrange - add a range to a cvec
 */
pub(crate) unsafe fn addrange(
    cv: *mut cvec, /* character vector */
    from: chr,     /* first character of range */
    to: chr,       /* last character of range */
) {
    Assert!((*cv).nranges < (*cv).rangespace);
    *(*cv).ranges.offset(((*cv).nranges * 2) as isize) = from;
    *(*cv).ranges.offset(((*cv).nranges * 2 + 1) as isize) = to;
    (*cv).nranges += 1;
}

/*
 * getcvec - get a transient cvec, initialized to empty
 *
 * The returned cvec is valid only until the next call of getcvec, which
 * typically will recycle the space.  Callers should *not* free the cvec
 * explicitly; it will be cleaned up when the struct vars is destroyed.
 *
 * This is typically used while interpreting bracket expressions.  In that
 * usage the cvec is only needed momentarily until we build arcs from it,
 * so transientness is a convenient behavior.
 */
pub(crate) unsafe fn getcvec(
    v: *mut vars,   /* context */
    nchrs: c_int,   /* to hold this many chrs... */
    nranges: c_int, /* ... and this many ranges */
) -> *mut cvec {
    /* recycle existing transient cvec if large enough */
    if !(*v).cv.is_null() && nchrs <= (*(*v).cv).chrspace && nranges <= (*(*v).cv).rangespace {
        return clearcvec((*v).cv);
    }

    /* nope, make a new one */
    if !(*v).cv.is_null() {
        freecvec((*v).cv);
    }
    (*v).cv = newcvec(nchrs, nranges);
    if (*v).cv.is_null() {
        ERR(v, REG_ESPACE);
    }

    (*v).cv
}

/*
 * freecvec - free a cvec
 */
pub(crate) unsafe fn freecvec(cv: *mut cvec) {
    FREE(cv);
}
