/*
 * DFA routines
 * This file is #included by regexec.c.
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
 * src/backend/regex/rege_dfa.rs
 *
 * Ported from rege_dfa.c.
 *
 * Port notes.
 *
 * regexec.c includes this file at its end, so it is one translation unit
 * with regexec.c; see the notes at the top of regexec.rs for the structs,
 * the constants and the per-unit macros, which are defined there and used
 * here.  The static functions of this file are pub(crate) functions with
 * the Rust ABI.
 *
 * longest(), shortest() and matchuntil() have two copies of their main
 * loop in the C, the first under #ifdef REG_DEBUG for REG_FTRACE.  Here the
 * first copy is under #[cfg(REG_DEBUG)]; the local `ftrace` stands for the
 * C's test of REG_FTRACE, and is false without REG_DEBUG, where only the
 * second copy exists.
 */

use core::ffi::*;
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::*;

use crate::regexec::{
    ERR, FDEBUG, FEWCOLORS, FEWSTATES, HASH, HIT, ISERR, LOCKED, NOPROGRESS, POSTSTATE, STARTER,
    WORK, arcp, dfa, getladfa, gutsx, smalldfa, sset, vars,
};

/*
 * PERF: GETCOLOR() with cm->locolormap already loaded: the scanning loops of
 * longest() and shortest() load it once, where 19.0 reloads it for each
 * character (the loop stores through other pointers, so the compiler cannot
 * keep it).  The colour map does not change while a regex executes.
 */
#[inline(always)]
unsafe fn getcolor_lo(lo: *const color, cm: *mut colormap, c: chr) -> color {
    if c <= MAX_SIMPLE_CHR as chr {
        *lo.add(c.wrapping_sub(CHR_MIN as chr) as usize)
    } else {
        pg_reg_getcolor(cm, c)
    }
}

/*
 * longest - longest-preferred matching engine
 *
 * On success, returns match endpoint address.  Returns NULL on no match.
 * Internal errors also return NULL, with v->err set.
 */
pub(crate) unsafe fn longest(
    v: *mut vars,
    d: *mut dfa,
    start: *mut chr,      /* where the match should start */
    stop: *mut chr,       /* match must end at or before here */
    hitstopp: *mut c_int, /* record whether hit v->stop, if non-NULL */
) -> *mut chr {
    let mut cp: *mut chr;
    let realstop: *mut chr = if stop == (*v).stop { stop } else { stop.add(1) };
    let mut co: color;
    let mut css: *mut sset;
    let mut ss: *mut sset;
    let mut post: *mut chr;
    let mut i: c_int;
    let cm: *mut colormap = (*d).cm;

    /* prevent "uninitialized variable" warnings */
    if !hitstopp.is_null() {
        *hitstopp = 0;
    }

    /* if this is a backref to a known string, just match against that */
    if (*d).backno >= 0 {
        Assert!(((*d).backno as usize) < (*v).nmatch);
        if (*(*v).pmatch.offset((*d).backno as isize)).rm_so >= 0 {
            cp = dfa_backref(v, d, start, start, stop, false);
            if cp == (*v).stop && stop == (*v).stop && !hitstopp.is_null() {
                *hitstopp = 1;
            }
            return cp;
        }
    }

    /* fast path for matchall NFAs */
    if (*(*d).cnfa).flags & MATCHALL != 0 {
        let nchr: usize = stop.offset_from(start) as usize;
        let maxmatchall: usize = (*(*d).cnfa).maxmatchall as usize;

        /* size_t against int: compared in size_t */
        if nchr < (*(*d).cnfa).minmatchall as usize {
            return null_mut();
        }
        if maxmatchall == DUPINF as usize {
            if stop == (*v).stop && !hitstopp.is_null() {
                *hitstopp = 1;
            }
        } else {
            if stop == (*v).stop && nchr <= maxmatchall.wrapping_add(1) && !hitstopp.is_null() {
                *hitstopp = 1;
            }
            if nchr > maxmatchall {
                return start.add(maxmatchall);
            }
        }
        return stop;
    }

    /* initialize */
    css = initialize(v, d, start);
    if css.is_null() {
        return null_mut();
    }
    cp = start;

    /* startup */
    FDEBUG!(v, "+++ startup +++\n");
    if cp == (*v).start {
        co = (*(*d).cnfa).bos[if (*v).eflags & REG_NOTBOL != 0 { 0 } else { 1 }];
        FDEBUG!(v, "color %ld\n", co as c_long);
    } else {
        co = GETCOLOR(cm, *cp.sub(1));
        FDEBUG!(
            v,
            "char %c, color %ld\n",
            *cp.sub(1) as c_char as c_int,
            co as c_long
        );
    }
    css = miss(v, d, css, co, cp, start);
    if css.is_null() {
        return null_mut();
    }
    (*css).lastseen = cp;

    /*
     * This is the main text-scanning loop.  It seems worth having two copies
     * to avoid the overhead of REG_FTRACE tests here, even in REG_DEBUG
     * builds, when you're not actively tracing.
     */
    #[cfg(REG_DEBUG)]
    let ftrace: bool = (*v).eflags & REG_FTRACE != 0;
    #[cfg(not(REG_DEBUG))]
    let ftrace: bool = false;
    if ftrace {
        #[cfg(REG_DEBUG)]
        {
            while cp < realstop {
                FDEBUG!(v, "+++ at c%d +++\n", css.offset_from((*d).ssets) as c_int);
                co = GETCOLOR(cm, *cp);
                FDEBUG!(
                    v,
                    "char %c, color %ld\n",
                    *cp as c_char as c_int,
                    co as c_long
                );
                ss = *(*css).outs.offset(co as isize);
                if ss.is_null() {
                    ss = miss(v, d, css, co, cp.add(1), start);
                    if ss.is_null() {
                        break; /* NOTE BREAK OUT */
                    }
                }
                cp = cp.add(1);
                (*ss).lastseen = cp;
                css = ss;
            }
        }
    } else {
        let lo: *const color = (*cm).locolormap;
        while cp < realstop {
            co = getcolor_lo(lo, cm, *cp);
            /*
             * PERF: 19.0 takes outs[co] for each character.  Where that is
             * css itself (a self-loop, sset.selfloop), each step only moves
             * cp and sets css->lastseen to it; this steps over the whole run
             * of such characters and sets lastseen once, to the same final
             * value.  Nothing reads lastseen in between.
             */
            let sl: u64 = (*css).selfloop;
            if (co as c_uint) < 64 && (sl >> co as c_uint) & 1 != 0 {
                loop {
                    cp = cp.add(1);
                    if cp >= realstop {
                        break;
                    }
                    co = getcolor_lo(lo, cm, *cp);
                    if !((co as c_uint) < 64 && (sl >> co as c_uint) & 1 != 0) {
                        break;
                    }
                }
                (*css).lastseen = cp;
                continue;
            }
            ss = *(*css).outs.offset(co as isize);
            if ss.is_null() {
                ss = miss(v, d, css, co, cp.add(1), start);
                if ss.is_null() {
                    break; /* NOTE BREAK OUT */
                }
            }
            cp = cp.add(1);
            (*ss).lastseen = cp;
            css = ss;
        }
    }

    if ISERR(v) {
        return null_mut();
    }

    /* shutdown */
    FDEBUG!(
        v,
        "+++ shutdown at c%d +++\n",
        css.offset_from((*d).ssets) as c_int
    );
    if cp == (*v).stop && stop == (*v).stop {
        if !hitstopp.is_null() {
            *hitstopp = 1;
        }
        co = (*(*d).cnfa).eos[if (*v).eflags & REG_NOTEOL != 0 { 0 } else { 1 }];
        FDEBUG!(v, "color %ld\n", co as c_long);
        ss = miss(v, d, css, co, cp, start);
        if ISERR(v) {
            return null_mut();
        }
        /* special case:  match ended at eol? */
        if !ss.is_null() && ((*ss).flags & POSTSTATE) != 0 {
            return cp;
        } else if !ss.is_null() {
            (*ss).lastseen = cp; /* to be tidy */
        }
    }

    /* find last match, if any */
    post = (*d).lastpost;
    ss = (*d).ssets;
    i = (*d).nssused;
    while i > 0 {
        if ((*ss).flags & POSTSTATE) != 0
            && post != (*ss).lastseen
            && (post.is_null() || post < (*ss).lastseen)
        {
            post = (*ss).lastseen;
        }
        ss = ss.add(1);
        i -= 1;
    }
    if !post.is_null() {
        /* found one */
        return post.sub(1);
    }

    null_mut()
}

/*
 * shortest - shortest-preferred matching engine
 *
 * On success, returns match endpoint address.  Returns NULL on no match.
 * Internal errors also return NULL, with v->err set.
 */
pub(crate) unsafe fn shortest(
    v: *mut vars,
    d: *mut dfa,
    start: *mut chr,      /* where the match should start */
    mut min: *mut chr,    /* match must end at or after here */
    max: *mut chr,        /* match must end at or before here */
    coldp: *mut *mut chr, /* store coldstart pointer here, if non-NULL */
    hitstopp: *mut c_int, /* record whether hit v->stop, if non-NULL */
) -> *mut chr {
    let mut cp: *mut chr;
    let realmin: *mut chr = if min == (*v).stop { min } else { min.add(1) };
    let realmax: *mut chr = if max == (*v).stop { max } else { max.add(1) };
    let mut co: color;
    let mut css: *mut sset;
    let mut ss: *mut sset;
    let cm: *mut colormap = (*d).cm;

    /* prevent "uninitialized variable" warnings */
    if !coldp.is_null() {
        *coldp = null_mut();
    }
    if !hitstopp.is_null() {
        *hitstopp = 0;
    }

    /* if this is a backref to a known string, just match against that */
    if (*d).backno >= 0 {
        Assert!(((*d).backno as usize) < (*v).nmatch);
        if (*(*v).pmatch.offset((*d).backno as isize)).rm_so >= 0 {
            cp = dfa_backref(v, d, start, min, max, true);
            if !cp.is_null() && !coldp.is_null() {
                *coldp = start;
            }
            /* there is no case where we should set *hitstopp */
            return cp;
        }
    }

    /* fast path for matchall NFAs */
    if (*(*d).cnfa).flags & MATCHALL != 0 {
        let nchr: usize = min.offset_from(start) as usize;

        /* size_t against int: compared in size_t */
        if (*(*d).cnfa).maxmatchall != DUPINF && nchr > (*(*d).cnfa).maxmatchall as usize {
            return null_mut();
        }
        /* ptrdiff_t against int: compared in ptrdiff_t */
        if max.offset_from(start) < (*(*d).cnfa).minmatchall as isize {
            return null_mut();
        }
        if nchr < (*(*d).cnfa).minmatchall as usize {
            min = start.offset((*(*d).cnfa).minmatchall as isize);
        }
        if !coldp.is_null() {
            *coldp = start;
        }
        /* there is no case where we should set *hitstopp */
        return min;
    }

    /* initialize */
    css = initialize(v, d, start);
    if css.is_null() {
        return null_mut();
    }
    cp = start;

    /* startup */
    FDEBUG!(v, "--- startup ---\n");
    if cp == (*v).start {
        co = (*(*d).cnfa).bos[if (*v).eflags & REG_NOTBOL != 0 { 0 } else { 1 }];
        FDEBUG!(v, "color %ld\n", co as c_long);
    } else {
        co = GETCOLOR(cm, *cp.sub(1));
        FDEBUG!(
            v,
            "char %c, color %ld\n",
            *cp.sub(1) as c_char as c_int,
            co as c_long
        );
    }
    css = miss(v, d, css, co, cp, start);
    if css.is_null() {
        return null_mut();
    }
    (*css).lastseen = cp;
    ss = css;

    /*
     * This is the main text-scanning loop.  It seems worth having two copies
     * to avoid the overhead of REG_FTRACE tests here, even in REG_DEBUG
     * builds, when you're not actively tracing.
     */
    #[cfg(REG_DEBUG)]
    let ftrace: bool = (*v).eflags & REG_FTRACE != 0;
    #[cfg(not(REG_DEBUG))]
    let ftrace: bool = false;
    if ftrace {
        #[cfg(REG_DEBUG)]
        {
            while cp < realmax {
                FDEBUG!(v, "--- at c%d ---\n", css.offset_from((*d).ssets) as c_int);
                co = GETCOLOR(cm, *cp);
                FDEBUG!(
                    v,
                    "char %c, color %ld\n",
                    *cp as c_char as c_int,
                    co as c_long
                );
                ss = *(*css).outs.offset(co as isize);
                if ss.is_null() {
                    ss = miss(v, d, css, co, cp.add(1), start);
                    if ss.is_null() {
                        break; /* NOTE BREAK OUT */
                    }
                }
                cp = cp.add(1);
                (*ss).lastseen = cp;
                css = ss;
                if ((*ss).flags & POSTSTATE) != 0 && cp >= realmin {
                    break; /* NOTE BREAK OUT */
                }
            }
        }
    } else {
        let lo: *const color = (*cm).locolormap;
        while cp < realmax {
            co = getcolor_lo(lo, cm, *cp);
            /*
             * PERF: a run of self-loops, as in longest().  Not from a
             * POSTSTATE state set, where 19.0 tests for the end of the
             * search after each character.
             */
            let sl: u64 = (*css).selfloop;
            if (co as c_uint) < 64
                && (sl >> co as c_uint) & 1 != 0
                && ((*css).flags & POSTSTATE) == 0
            {
                loop {
                    cp = cp.add(1);
                    if cp >= realmax {
                        break;
                    }
                    co = getcolor_lo(lo, cm, *cp);
                    if !((co as c_uint) < 64 && (sl >> co as c_uint) & 1 != 0) {
                        break;
                    }
                }
                (*css).lastseen = cp;
                ss = css;
                continue;
            }
            ss = *(*css).outs.offset(co as isize);
            if ss.is_null() {
                ss = miss(v, d, css, co, cp.add(1), start);
                if ss.is_null() {
                    break; /* NOTE BREAK OUT */
                }
            }
            cp = cp.add(1);
            (*ss).lastseen = cp;
            css = ss;
            if ((*ss).flags & POSTSTATE) != 0 && cp >= realmin {
                break; /* NOTE BREAK OUT */
            }
        }
    }

    if ss.is_null() {
        return null_mut();
    }

    if !coldp.is_null() {
        /* report last no-progress state set, if any */
        *coldp = lastcold(v, d);
    }

    if ((*ss).flags & POSTSTATE) != 0 && cp > min {
        Assert!(cp >= realmin);
        cp = cp.sub(1);
    } else if cp == (*v).stop && max == (*v).stop {
        co = (*(*d).cnfa).eos[if (*v).eflags & REG_NOTEOL != 0 { 0 } else { 1 }];
        FDEBUG!(v, "color %ld\n", co as c_long);
        ss = miss(v, d, css, co, cp, start);
        /* match might have ended at eol */
        if (ss.is_null() || ((*ss).flags & POSTSTATE) == 0) && !hitstopp.is_null() {
            *hitstopp = 1;
        }
    }

    if ss.is_null() || ((*ss).flags & POSTSTATE) == 0 {
        return null_mut();
    }

    cp
}

/*
 * matchuntil - incremental matching engine
 *
 * This is meant for use with a search-style NFA (that is, the pattern is
 * known to act as though it had a leading .*).  We determine whether a
 * match exists starting at v->start and ending at probe.  Multiple calls
 * require only O(N) time not O(N^2) so long as the probe values are
 * nondecreasing.  *lastcss and *lastcp must be initialized to NULL before
 * starting a series of calls.
 *
 * Returns 1 if a match exists, 0 if not.
 * Internal errors also return 0, with v->err set.
 */
pub(crate) unsafe fn matchuntil(
    v: *mut vars,
    d: *mut dfa,
    probe: *mut chr,         /* we want to know if a match ends here */
    lastcss: *mut *mut sset, /* state storage across calls */
    lastcp: *mut *mut chr,   /* state storage across calls */
) -> c_int {
    let mut cp: *mut chr = *lastcp;
    let mut co: color;
    let mut css: *mut sset = *lastcss;
    let mut ss: *mut sset;
    let cm: *mut colormap = (*d).cm;

    /* fast path for matchall NFAs */
    if (*(*d).cnfa).flags & MATCHALL != 0 {
        let nchr: usize = probe.offset_from((*v).start) as usize;

        /* size_t against int: compared in size_t */
        if nchr < (*(*d).cnfa).minmatchall as usize {
            return 0;
        }
        /* maxmatchall will always be infinity, cf. makesearch() */
        Assert!((*(*d).cnfa).maxmatchall == DUPINF);
        return 1;
    }

    /* initialize and startup, or restart, if necessary */
    if cp.is_null() || cp > probe {
        cp = (*v).start;
        css = initialize(v, d, cp);
        if css.is_null() {
            return 0;
        }

        FDEBUG!(v, ">>> startup >>>\n");
        co = (*(*d).cnfa).bos[if (*v).eflags & REG_NOTBOL != 0 { 0 } else { 1 }];
        FDEBUG!(v, "color %ld\n", co as c_long);

        css = miss(v, d, css, co, cp, (*v).start);
        if css.is_null() {
            return 0;
        }
        (*css).lastseen = cp;
    } else if css.is_null() {
        /* we previously found that no match is possible beyond *lastcp */
        return 0;
    }
    ss = css;

    /*
     * This is the main text-scanning loop.  It seems worth having two copies
     * to avoid the overhead of REG_FTRACE tests here, even in REG_DEBUG
     * builds, when you're not actively tracing.
     */
    #[cfg(REG_DEBUG)]
    let ftrace: bool = (*v).eflags & REG_FTRACE != 0;
    #[cfg(not(REG_DEBUG))]
    let ftrace: bool = false;
    if ftrace {
        #[cfg(REG_DEBUG)]
        {
            while cp < probe {
                FDEBUG!(v, ">>> at c%d >>>\n", css.offset_from((*d).ssets) as c_int);
                co = GETCOLOR(cm, *cp);
                FDEBUG!(
                    v,
                    "char %c, color %ld\n",
                    *cp as c_char as c_int,
                    co as c_long
                );
                ss = *(*css).outs.offset(co as isize);
                if ss.is_null() {
                    ss = miss(v, d, css, co, cp.add(1), (*v).start);
                    if ss.is_null() {
                        break; /* NOTE BREAK OUT */
                    }
                }
                cp = cp.add(1);
                (*ss).lastseen = cp;
                css = ss;
            }
        }
    } else {
        while cp < probe {
            co = GETCOLOR(cm, *cp);
            ss = *(*css).outs.offset(co as isize);
            if ss.is_null() {
                ss = miss(v, d, css, co, cp.add(1), (*v).start);
                if ss.is_null() {
                    break; /* NOTE BREAK OUT */
                }
            }
            cp = cp.add(1);
            (*ss).lastseen = cp;
            css = ss;
        }
    }

    *lastcss = ss;
    *lastcp = cp;

    if ss.is_null() {
        return 0; /* impossible match, or internal error */
    }

    /* We need to process one more chr, or the EOS symbol, to check match */
    if cp < (*v).stop {
        FDEBUG!(v, ">>> at c%d >>>\n", css.offset_from((*d).ssets) as c_int);
        co = GETCOLOR(cm, *cp);
        FDEBUG!(
            v,
            "char %c, color %ld\n",
            *cp as c_char as c_int,
            co as c_long
        );
        ss = *(*css).outs.offset(co as isize);
        if ss.is_null() {
            ss = miss(v, d, css, co, cp.add(1), (*v).start);
        }
    } else {
        Assert!(cp == (*v).stop);
        co = (*(*d).cnfa).eos[if (*v).eflags & REG_NOTEOL != 0 { 0 } else { 1 }];
        FDEBUG!(v, "color %ld\n", co as c_long);
        ss = miss(v, d, css, co, cp, (*v).start);
    }

    if ss.is_null() || ((*ss).flags & POSTSTATE) == 0 {
        return 0;
    }

    1
}

/*
 * dfa_backref - find best match length for a known backref string
 *
 * When the backref's referent is already available, we can deliver an exact
 * answer with considerably less work than running the backref node's NFA.
 *
 * Return match endpoint for longest or shortest valid repeated match,
 * or NULL if there is no valid match.
 *
 * Should be in sync with cbrdissect(), although that has the different task
 * of checking a match to a predetermined section of the string.
 */
pub(crate) unsafe fn dfa_backref(
    v: *mut vars,
    d: *mut dfa,
    start: *mut chr, /* where the match should start */
    min: *mut chr,   /* match must end at or after here */
    max: *mut chr,   /* match must end at or before here */
    shortest: bool,
) -> *mut chr {
    let n: c_int = (*d).backno;
    let backmin: c_int = (*d).backmin as c_int;
    let backmax: c_int = (*d).backmax as c_int;
    let mut numreps: usize;
    let mut minreps: usize;
    let mut maxreps: usize;
    let brlen: usize;
    let brstring: *mut chr;
    let mut p: *mut chr;

    /* get the backreferenced string (caller should have checked this) */
    if (*(*v).pmatch.offset(n as isize)).rm_so == -1 {
        return null_mut();
    }
    brstring = (*v)
        .start
        .offset((*(*v).pmatch.offset(n as isize)).rm_so as isize);
    brlen = ((*(*v).pmatch.offset(n as isize)).rm_eo)
        .wrapping_sub((*(*v).pmatch.offset(n as isize)).rm_so) as usize;

    /* special-case zero-length backreference to avoid divide by zero */
    if brlen == 0 {
        /*
         * matches only a zero-length string, but any number of repetitions
         * can be considered to be present
         */
        if min == start && backmin <= backmax {
            return start;
        }
        return null_mut();
    }

    /*
     * convert min and max into numbers of possible repetitions of the backref
     * string, rounding appropriately
     */
    if min <= start {
        minreps = 0;
    } else {
        /* ptrdiff_t divided by size_t: computed in size_t */
        minreps = ((min.offset_from(start) - 1) as usize / brlen) + 1;
    }
    maxreps = max.offset_from(start) as usize / brlen;

    /* apply bounds, then see if there is any allowed match length */
    /* size_t against int: compared in size_t */
    if minreps < backmin as usize {
        minreps = backmin as usize;
    }
    if backmax != DUPINF && maxreps > backmax as usize {
        maxreps = backmax as usize;
    }
    if maxreps < minreps {
        return null_mut();
    }

    /* quick exit if zero-repetitions match is valid and preferred */
    if shortest && minreps == 0 {
        return start;
    }

    /* okay, compare the actual string contents */
    p = start;
    numreps = 0;
    while numreps < maxreps {
        if (*(*v).g).compare.unwrap_unchecked()(brstring, p, brlen) != 0 {
            break;
        }
        p = p.add(brlen);
        numreps += 1;
        if shortest && numreps >= minreps {
            break;
        }
    }

    if numreps >= minreps {
        return p;
    }
    null_mut()
}

/*
 * lastcold - determine last point at which no progress had been made
 */
pub(crate) unsafe fn lastcold(v: *mut vars, d: *mut dfa) -> *mut chr /* endpoint, or NULL */ {
    let mut ss: *mut sset;
    let mut nopr: *mut chr;
    let mut i: c_int;

    nopr = (*d).lastnopr;
    if nopr.is_null() {
        nopr = (*v).start;
    }
    ss = (*d).ssets;
    i = (*d).nssused;
    while i > 0 {
        if ((*ss).flags & NOPROGRESS) != 0 && nopr < (*ss).lastseen {
            nopr = (*ss).lastseen;
        }
        ss = ss.add(1);
        i -= 1;
    }
    nopr
}

/*
 * newdfa - set up a fresh DFA
 *
 * Returns NULL (and sets v->err) on failure.
 */
pub(crate) unsafe fn newdfa(
    v: *mut vars,
    cnfa: *mut cnfa,
    cm: *mut colormap,
    mut sml: *mut smalldfa, /* preallocated space, may be NULL */
) -> *mut dfa {
    let d: *mut dfa;
    /* int * int, then converted to size_t */
    let nss: usize = (*cnfa).nstates.wrapping_mul(2) as usize;
    /* int + size_t: computed in size_t, then converted to int */
    let wordsper: c_int = (((*cnfa).nstates as usize)
        .wrapping_add(UBITS)
        .wrapping_sub(1)
        / UBITS) as c_int;
    let mut ismalloced: bool = false;

    Assert!(!cnfa.is_null() && (*cnfa).nstates != 0);

    /* size_t against int: compared in size_t */
    if nss <= FEWSTATES as usize && (*cnfa).ncolors <= FEWCOLORS {
        Assert!(wordsper == 1);
        if sml.is_null() {
            sml = MALLOC(core::mem::size_of::<smalldfa>()) as *mut smalldfa;
            if sml.is_null() {
                ERR(v, REG_ESPACE);
                return null_mut();
            }
            ismalloced = true;
        }
        d = &raw mut (*sml).dfa;
        (*d).ssets = &raw mut (*sml).ssets as *mut sset;
        (*d).statesarea = &raw mut (*sml).statesarea as *mut c_uint;
        (*d).work = (*d).statesarea.add(nss);
        (*d).outsarea = &raw mut (*sml).outsarea as *mut *mut sset;
        (*d).incarea = &raw mut (*sml).incarea as *mut arcp;
        (*d).ismalloced = ismalloced;
        (*d).arraysmalloced = false; /* not separately allocated, anyway */
    } else {
        /*
         * Restrict the ranges of nstates and ncolors enough that the arrays
         * we allocate here have no more than INT_MAX members.  This protects
         * not only the allocation calculations just below, but later indexing
         * into these arrays.
         */
        /* int against size_t: compared in size_t */
        if wordsper as usize >= (libc::INT_MAX as usize) / nss.wrapping_add(WORK as usize)
            || (*cnfa).ncolors as usize >= (libc::INT_MAX as usize) / nss
        {
            ERR(v, REG_ETOOBIG);
            return null_mut();
        }
        d = MALLOC(core::mem::size_of::<dfa>()) as *mut dfa;
        if d.is_null() {
            ERR(v, REG_ESPACE);
            return null_mut();
        }
        (*d).ssets = MALLOC_ARRAY::<sset>(nss);
        (*d).statesarea = MALLOC_ARRAY::<c_uint>(
            nss.wrapping_add(WORK as usize)
                .wrapping_mul(wordsper as usize),
        );
        (*d).work = (*d).statesarea.add(nss.wrapping_mul(wordsper as usize));
        (*d).outsarea = MALLOC_ARRAY::<*mut sset>(nss.wrapping_mul((*cnfa).ncolors as usize));
        (*d).incarea = MALLOC_ARRAY::<arcp>(nss.wrapping_mul((*cnfa).ncolors as usize));
        (*d).ismalloced = true;
        (*d).arraysmalloced = true;
        /* now freedfa() will behave sanely */
        if (*d).ssets.is_null()
            || (*d).statesarea.is_null()
            || (*d).outsarea.is_null()
            || (*d).incarea.is_null()
        {
            freedfa(d);
            ERR(v, REG_ESPACE);
            return null_mut();
        }
    }

    /* int ? int : size_t is a size_t, converted to int */
    (*d).nssets = (if (*v).eflags & REG_SMALL != 0 { 7 } else { nss }) as c_int;
    (*d).nssused = 0;
    (*d).nstates = (*cnfa).nstates;
    (*d).ncolors = (*cnfa).ncolors;
    (*d).wordsper = wordsper;
    (*d).cnfa = cnfa;
    (*d).cm = cm;
    (*d).lastpost = null_mut();
    (*d).lastnopr = null_mut();
    (*d).search = (*d).ssets;
    (*d).backno = -1; /* may be set by caller */
    (*d).backmax = 0;
    (*d).backmin = (*d).backmax;

    /* initialization of sset fields is done as needed */

    d
}

/*
 * PERF: keptdfa - get the DFA that find() or cfind() needs, kept with the
 * compiled regex between pg_regexec() calls.
 *
 * 19.0 calls newdfa() here in every call, and so starts every search with an
 * empty state-set cache.  A DFA's cache is transparent to the result: an
 * entry holds the state set an NFA reaches, which depends only on the state
 * set before and the colour, and an entry built under a lookaround
 * constraint is never linked (miss()); 19.0 itself reuses one DFA for every
 * starting point of find()'s loop.  What a search must not inherit is reset:
 * initialize() forgets every entry's lastseen and the DFA's lastpost and
 * lastnopr, and the fields newdfa() sets per call are set again here.
 * Eviction (pickss()) may choose other entries than in 19.0; any unlocked
 * entry is a correct choice, and an inherited entry, whose lastseen is NULL,
 * is always old enough, so the "nobody's old enough" error can be reached
 * no more often than in 19.0.
 *
 * The DFA is kept only where 19.0 would build the same one in each call: not
 * under REG_SMALL (which changes the cache size), not where newdfa() fails
 * (it is called then, and fails as in 19.0), and not when the DFA would take
 * more than KEPTDFA_MAX bytes; in those cases this is newdfa().  It is
 * allocated in one chunk in the compiled regex's memory context, freed by
 * rfree() or with the context.  After an error, releasedfa() drops it.
 *
 * Every miss() runs INTERRUPT(); a search with a kept DFA may miss nowhere,
 * so INTERRUPT() runs here once, before the DFA is used, as 19.0's first
 * miss() of a search does.  A longjmp out of INTERRUPT() in miss() leaves the
 * cache consistent: miss() changes nothing before it.
 */
const KEPTDFA_MAX: usize = 64 * 1024;

pub(crate) unsafe fn keptdfa(
    v: *mut vars,
    which: usize,
    cnfa: *mut cnfa,
    cm: *mut colormap,
    sml: *mut smalldfa, /* preallocated space, for newdfa() */
) -> *mut dfa {
    let slot: *mut *mut dfa = (&raw mut (*((*v).g as *mut gutsx)).kept as *mut *mut dfa).add(which);
    keptdfa_in(v, slot, cnfa, cm, sml)
}

/*
 * PERF: keptdfa_in - keptdfa() for the DFA kept in *slot: one of the two of
 * find() and cfind(), or one of getsubdfa()'s or getladfa()'s
 * (gutsx.ksub, gutsx.kla).  All the DFAs a regex keeps together, and the
 * arrays that hold them, take at most KEPT_TOTAL_MAX bytes (gutsx.kbytes);
 * past that, this is newdfa().
 */
const KEPT_TOTAL_MAX: usize = 128 * 1024;

pub(crate) unsafe fn keptdfa_in(
    v: *mut vars,
    slot: *mut *mut dfa,
    cnfa: *mut cnfa,
    cm: *mut colormap,
    sml: *mut smalldfa, /* preallocated space, for newdfa() */
) -> *mut dfa {
    let gx: *mut gutsx = (*v).g as *mut gutsx;
    let mut d: *mut dfa = *slot;

    if (*v).eflags & REG_SMALL != 0 {
        return newdfa(v, cnfa, cm, sml);
    }

    if d.is_null() {
        let nss: usize = (*cnfa).nstates.wrapping_mul(2) as usize;
        let wordsper: usize = ((*cnfa).nstates as usize)
            .wrapping_add(UBITS)
            .wrapping_sub(1)
            / UBITS;
        let ncolors: usize = (*cnfa).ncolors as usize;

        Assert!(!cnfa.is_null() && (*cnfa).nstates != 0);
        /* the sizes newdfa() accepts; otherwise let it report the error */
        if !(nss <= FEWSTATES as usize && (*cnfa).ncolors <= FEWCOLORS)
            && (wordsper >= (libc::INT_MAX as usize) / nss.wrapping_add(WORK as usize)
                || ncolors >= (libc::INT_MAX as usize) / nss)
        {
            return newdfa(v, cnfa, cm, sml);
        }
        let nouts: usize = nss * ncolors;
        let ssoff: usize = size_of::<dfa>();
        let outsoff: usize = ssoff + nss * size_of::<sset>();
        let incoff: usize = outsoff + nouts * size_of::<*mut sset>();
        let statesoff: usize = incoff + nouts * size_of::<arcp>();
        let total: usize = statesoff + (nss + WORK as usize) * wordsper * size_of::<c_uint>();
        if total > KEPTDFA_MAX || (*gx).kbytes + total > KEPT_TOTAL_MAX {
            return newdfa(v, cnfa, cm, sml);
        }
        let base: *mut u8 = MemoryContextAllocExtended(
            GetMemoryChunkContext((*v).g as *mut c_void),
            total,
            MCXT_ALLOC_NO_OOM as c_int,
        ) as *mut u8;
        if base.is_null() {
            return newdfa(v, cnfa, cm, sml);
        }
        d = base as *mut dfa;
        (*d).ssets = base.add(ssoff) as *mut sset;
        (*d).outsarea = base.add(outsoff) as *mut *mut sset;
        (*d).incarea = base.add(incoff) as *mut arcp;
        (*d).statesarea = base.add(statesoff) as *mut c_uint;
        (*d).work = (*d).statesarea.add(nss * wordsper);
        (*d).ismalloced = true; /* one chunk: freedfa() frees d */
        (*d).arraysmalloced = false;
        (*d).nssets = nss as c_int;
        (*d).nssused = 0;
        (*d).nstates = (*cnfa).nstates;
        (*d).ncolors = (*cnfa).ncolors;
        (*d).wordsper = wordsper as c_int;
        (*d).cnfa = cnfa;
        (*d).cm = cm;
        (*d).search = (*d).ssets;
        (*gx).kbytes += total;
        *slot = d;
    } else {
        Assert!((*d).cnfa == cnfa && (*d).cm == cm);
        INTERRUPT((*v).re);
    }
    (*d).lastpost = null_mut();
    (*d).lastnopr = null_mut();
    (*d).backno = -1;
    (*d).backmax = 0;
    (*d).backmin = (*d).backmax;
    d
}

/*
 * PERF: releasedfa - what 19.0's freedfa() is after find() or cfind() is done
 * with a DFA from keptdfa(): a kept DFA stays (dropped if the search ended in
 * an error), any other is freed.
 */
pub(crate) unsafe fn releasedfa(v: *mut vars, which: usize, d: *mut dfa) {
    let slot: *mut *mut dfa = (&raw mut (*((*v).g as *mut gutsx)).kept as *mut *mut dfa).add(which);

    if d == *slot {
        if ISERR(v) {
            *slot = null_mut();
            (*((*v).g as *mut gutsx)).kbytes -= keptsize(d);
            freedfa(d);
        }
        return;
    }
    freedfa(d);
}

/*
 * PERF: keptslot - the slot in which the compiled regex keeps the DFA of
 * tree node `id` (la false: gutsx.ksub, ntree entries) or of lookaround
 * constraint `id` (la true: gutsx.kla, nlacons entries); the array is
 * allocated, zeroed, on first use in the regex's memory context, counted in
 * gutsx.kbytes.  NULL (no slot: build the DFA per call, as 19.0) under
 * REG_SMALL, past the budget, or if the allocation fails.
 */
pub(crate) unsafe fn keptslot(v: *mut vars, la: bool, id: c_int) -> *mut *mut dfa {
    let gx: *mut gutsx = (*v).g as *mut gutsx;
    let arr: *mut *mut *mut dfa = if la {
        &raw mut (*gx).kla
    } else {
        &raw mut (*gx).ksub
    };

    if (*v).eflags & REG_SMALL != 0 {
        return null_mut();
    }
    if (*arr).is_null() {
        let n: usize = if la {
            (*(*v).g).nlacons as usize
        } else {
            (*(*v).g).ntree as usize
        };
        let bytes: usize = n * size_of::<*mut dfa>();
        if n == 0 || (*gx).kbytes + bytes > KEPT_TOTAL_MAX {
            return null_mut();
        }
        *arr = MemoryContextAllocExtended(
            GetMemoryChunkContext((*v).g as *mut c_void),
            bytes,
            (MCXT_ALLOC_NO_OOM | MCXT_ALLOC_ZERO) as c_int,
        ) as *mut *mut dfa;
        if (*arr).is_null() {
            return null_mut();
        }
        (*gx).kbytes += bytes;
    }
    (*arr).add(id as usize)
}

/*
 * PERF: keptsize - the bytes keptdfa_in() allocated for kept DFA d.
 */
unsafe fn keptsize(d: *mut dfa) -> usize {
    let nss: usize = (*d).nssets as usize;
    let nouts: usize = nss * (*d).ncolors as usize;
    size_of::<dfa>()
        + nss * size_of::<sset>()
        + nouts * size_of::<*mut sset>()
        + nouts * size_of::<arcp>()
        + (nss + WORK as usize) * (*d).wordsper as usize * size_of::<c_uint>()
}

/*
 * PERF: releasekept - pg_regexec()'s cleanup of a DFA from getsubdfa() or
 * getladfa(), 19.0's freedfa(): one kept in *slot (slot may be NULL) stays,
 * unless the execution ended in an error (failed true), when it is dropped;
 * any other is freed.
 */
pub(crate) unsafe fn releasekept(v: *mut vars, slot: *mut *mut dfa, d: *mut dfa, failed: bool) {
    if !slot.is_null() && *slot == d {
        if !failed {
            return;
        }
        *slot = null_mut();
        (*((*v).g as *mut gutsx)).kbytes -= keptsize(d);
    }
    freedfa(d);
}

/*
 * freedfa - free a DFA
 */
pub(crate) unsafe fn freedfa(d: *mut dfa) {
    if (*d).arraysmalloced {
        if !(*d).ssets.is_null() {
            FREE((*d).ssets);
        }
        if !(*d).statesarea.is_null() {
            FREE((*d).statesarea);
        }
        if !(*d).outsarea.is_null() {
            FREE((*d).outsarea);
        }
        if !(*d).incarea.is_null() {
            FREE((*d).incarea);
        }
    }

    if (*d).ismalloced {
        FREE(d);
    }
}

/*
 * hash - construct a hash code for a bitvector
 *
 * There are probably better ways, but they're more expensive.
 */
pub(crate) unsafe fn hash(uv: *mut c_uint, n: c_int) -> c_uint {
    let mut i: c_int;
    let mut h: c_uint;

    h = 0;
    i = 0;
    while i < n {
        h ^= *uv.offset(i as isize);
        i += 1;
    }
    h
}

/*
 * initialize - hand-craft a cache entry for startup, otherwise get ready
 */
pub(crate) unsafe fn initialize(v: *mut vars, d: *mut dfa, start: *mut chr) -> *mut sset {
    let ss: *mut sset;
    let mut i: c_int;

    /* is previous one still there? */
    if (*d).nssused > 0 && ((*(*d).ssets.add(0)).flags & STARTER) != 0 {
        ss = (*d).ssets.add(0);
    } else {
        /* no, must (re)build it */
        ss = getvacant(v, d, start, start);
        if ss.is_null() {
            return null_mut();
        }
        i = 0;
        while i < (*d).wordsper {
            *(*ss).states.offset(i as isize) = 0;
            i += 1;
        }
        BSET((*ss).states, (*(*d).cnfa).pre);
        (*ss).hash = HASH((*ss).states, (*d).wordsper);
        Assert!((*(*d).cnfa).pre != (*(*d).cnfa).post);
        (*ss).flags = STARTER | LOCKED | NOPROGRESS;
        /* lastseen dealt with below */
    }

    i = 0;
    while i < (*d).nssused {
        (*(*d).ssets.offset(i as isize)).lastseen = null_mut();
        i += 1;
    }
    (*ss).lastseen = start; /* maybe untrue, but harmless */
    (*d).lastpost = null_mut();
    (*d).lastnopr = null_mut();
    ss
}

/*
 * miss - handle a stateset cache miss
 *
 * css is the current stateset, co is the color of the current input character,
 * cp points to the character after that (which is where we may need to test
 * LACONs).  start does not affect matching behavior but is needed for pickss'
 * heuristics about which stateset cache entry to replace.
 *
 * Ordinarily, returns the address of the next stateset (the one that is
 * valid after consuming the input character).  Returns NULL if no valid
 * NFA states remain, ie we have a certain match failure.
 * Internal errors also return NULL, with v->err set.
 */
pub(crate) unsafe fn miss(
    v: *mut vars,
    d: *mut dfa,
    css: *mut sset,
    co: color,
    cp: *mut chr,    /* next chr */
    start: *mut chr, /* where the attempt got started */
) -> *mut sset {
    let cnfa: *mut cnfa = (*d).cnfa;
    let mut i: c_int;
    let h: c_uint;
    let mut ca: *mut carc;
    let mut p: *mut sset;
    let ispseudocolor: c_int;
    let mut ispost: c_int;
    let mut noprogress: c_int;
    let mut gotstate: c_int;
    let mut dolacons: c_int;
    let mut sawlacons: c_int;

    /* for convenience, we can be called even if it might not be a miss */
    if !(*(*css).outs.offset(co as isize)).is_null() {
        FDEBUG!(v, "hit\n");
        return *(*css).outs.offset(co as isize);
    }
    FDEBUG!(v, "miss\n");

    /*
     * Checking for operation cancel in the inner text search loop seems
     * unduly expensive.  As a compromise, check during cache misses.
     */
    INTERRUPT((*v).re);

    /* PERF: a colour already found to lead nowhere (sset.dead) */
    if (co as c_uint) < 64 && ((*css).dead >> co as c_uint) & 1 != 0 {
        return null_mut();
    }

    /*
     * What set of states would we end up in after consuming the co character?
     * We first consider PLAIN arcs that consume the character, and then look
     * to see what LACON arcs could be traversed after consuming it.
     */
    i = 0;
    while i < (*d).wordsper {
        *(*d).work.offset(i as isize) = 0; /* build new stateset bitmap in d->work */
        i += 1;
    }
    ispseudocolor = (*(*(*d).cm).cd.offset(co as isize)).flags & PSEUDO;
    ispost = 0;
    noprogress = 1;
    gotstate = 0;
    i = 0;
    while i < (*d).nstates {
        if ISBSET((*css).states, i) != 0 {
            ca = *(*cnfa).states.offset(i as isize);
            while (*ca).co as c_int != COLORLESS {
                if (*ca).co == co || ((*ca).co as c_int == RAINBOW && ispseudocolor == 0) {
                    BSET((*d).work, (*ca).to);
                    gotstate = 1;
                    if (*ca).to == (*cnfa).post {
                        ispost = 1;
                    }
                    if (*(*cnfa).stflags.offset((*ca).to as isize)) as c_int & CNFA_NOPROGRESS == 0
                    {
                        noprogress = 0;
                    }
                    FDEBUG!(v, "%d -> %d\n", i, (*ca).to);
                }
                ca = ca.add(1);
            }
        }
        i += 1;
    }
    if gotstate == 0 {
        /* PERF: remember it (sset.dead) */
        if (co as c_uint) < 64 {
            (*css).dead |= 1u64 << co as c_uint;
        }
        return null_mut(); /* character cannot reach any new state */
    }
    dolacons = (*cnfa).flags & HASLACONS;
    sawlacons = 0;
    /* outer loop handles transitive closure of reachable-by-LACON states */
    while dolacons != 0 {
        dolacons = 0;
        i = 0;
        while i < (*d).nstates {
            if ISBSET((*d).work, i) != 0 {
                ca = *(*cnfa).states.offset(i as isize);
                while (*ca).co as c_int != COLORLESS {
                    /* "continue" in the C's for loop: ca++ comes first */
                    'next: {
                        if ((*ca).co as c_int) < (*cnfa).ncolors {
                            break 'next; /* not a LACON arc */
                        }
                        if ISBSET((*d).work, (*ca).to) != 0 {
                            break 'next; /* arc would be a no-op anyway */
                        }
                        sawlacons = 1; /* this LACON affects our result */
                        if lacon(v, cnfa, cp, (*ca).co) == 0 {
                            if ISERR(v) {
                                return null_mut();
                            }
                            break 'next; /* LACON arc cannot be traversed */
                        }
                        if ISERR(v) {
                            return null_mut();
                        }
                        BSET((*d).work, (*ca).to);
                        dolacons = 1;
                        if (*ca).to == (*cnfa).post {
                            ispost = 1;
                        }
                        if (*(*cnfa).stflags.offset((*ca).to as isize)) as c_int & CNFA_NOPROGRESS
                            == 0
                        {
                            noprogress = 0;
                        }
                        FDEBUG!(v, "%d :> %d\n", i, (*ca).to);
                    }
                    ca = ca.add(1);
                }
            }
            i += 1;
        }
    }
    h = HASH((*d).work, (*d).wordsper);

    /* Is this stateset already in the cache? */
    p = (*d).ssets;
    i = (*d).nssused;
    while i > 0 {
        if HIT(h, (*d).work, p, (*d).wordsper) {
            FDEBUG!(v, "cached c%d\n", p.offset_from((*d).ssets) as c_int);
            break; /* NOTE BREAK OUT */
        }
        p = p.add(1);
        i -= 1;
    }
    if i == 0 {
        /* nope, need a new cache entry */
        p = getvacant(v, d, cp, start);
        if p.is_null() {
            return null_mut();
        }
        Assert!(p != css);
        i = 0;
        while i < (*d).wordsper {
            *(*p).states.offset(i as isize) = *(*d).work.offset(i as isize);
            i += 1;
        }
        (*p).hash = h;
        (*p).flags = if ispost != 0 { POSTSTATE } else { 0 };
        if noprogress != 0 {
            (*p).flags |= NOPROGRESS;
        }
        /* lastseen to be dealt with by caller */
    }

    /*
     * Link new stateset to old, unless a LACON affected the result, in which
     * case we don't create the link.  That forces future transitions across
     * this same arc (same prior stateset and character color) to come through
     * miss() again, so that we can recheck the LACON(s), which might or might
     * not pass since context will be different.
     */
    if sawlacons == 0 {
        FDEBUG!(
            v,
            "c%d[%d]->c%d\n",
            css.offset_from((*d).ssets) as c_int,
            co as c_int,
            p.offset_from((*d).ssets) as c_int
        );
        *(*css).outs.offset(co as isize) = p;
        /* PERF: note a self-loop (sset.selfloop) */
        if p == css && (co as c_uint) < 64 {
            (*css).selfloop |= 1u64 << co as c_uint;
        }
        *(*css).inchain.offset(co as isize) = (*p).ins;
        (*p).ins.ss = css;
        (*p).ins.co = co;
    }
    p
}

/*
 * lacon - lookaround-constraint checker for miss()
 */
pub(crate) unsafe fn lacon(
    v: *mut vars,
    pcnfa: *mut cnfa, /* parent cnfa */
    cp: *mut chr,
    co: color, /* "color" of the lookaround constraint */
) -> c_int /* predicate:  constraint satisfied? */ {
    let n: c_int;
    let sub: *mut subre;
    let d: *mut dfa;
    let end: *mut chr;
    let mut satisfied: c_int;

    /* Since this is recursive, it could be driven to stack overflow */
    if STACK_TOO_DEEP((*v).re) != 0 {
        ERR(v, REG_ETOOBIG);
        return 0;
    }

    n = co as c_int - (*pcnfa).ncolors;
    Assert!(n > 0 && n < (*(*v).g).nlacons && !(*(*v).g).lacons.is_null());
    FDEBUG!(v, "=== testing lacon %d\n", n);
    sub = (*(*v).g).lacons.offset(n as isize);
    d = getladfa(v, n);
    if d.is_null() {
        return 0;
    }
    if LATYPE_IS_AHEAD((*sub).latype as c_int) != 0 {
        /* used to use longest() here, but shortest() could be much cheaper */
        end = shortest(
            v,
            d,
            cp,
            cp,
            (*v).stop,
            null_mut::<*mut chr>(),
            null_mut::<c_int>(),
        );
        satisfied = if LATYPE_IS_POS((*sub).latype as c_int) != 0 {
            (!end.is_null()) as c_int
        } else {
            end.is_null() as c_int
        };
    } else {
        /*
         * To avoid doing O(N^2) work when repeatedly testing a lookbehind
         * constraint in an N-character string, we use matchuntil() which can
         * cache the DFA state across calls.  We only need to restart if the
         * probe point decreases, which is not common.  The NFA we're using is
         * a search NFA, so it doesn't mind scanning over stuff before the
         * nominal match.
         */
        satisfied = matchuntil(
            v,
            d,
            cp,
            (*v).lblastcss.offset(n as isize),
            (*v).lblastcp.offset(n as isize),
        );
        if LATYPE_IS_POS((*sub).latype as c_int) == 0 {
            satisfied = (satisfied == 0) as c_int;
        }
    }
    FDEBUG!(v, "=== lacon %d satisfied %d\n", n, satisfied);
    satisfied
}

/*
 * getvacant - get a vacant state set
 *
 * This routine clears out the inarcs and outarcs, but does not otherwise
 * clear the innards of the state set -- that's up to the caller.
 */
pub(crate) unsafe fn getvacant(
    v: *mut vars,
    d: *mut dfa,
    cp: *mut chr,
    start: *mut chr,
) -> *mut sset {
    let mut i: c_int;
    let ss: *mut sset;
    let mut p: *mut sset;
    let mut ap: arcp;
    let mut co: color;

    ss = pickss(v, d, cp, start);
    if ss.is_null() {
        return null_mut();
    }
    Assert!(((*ss).flags & LOCKED) == 0);

    /* clear out its inarcs, including self-referential ones */
    ap = (*ss).ins;
    loop {
        p = ap.ss;
        if p.is_null() {
            break;
        }
        co = ap.co;
        FDEBUG!(
            v,
            "zapping c%d's %ld outarc\n",
            p.offset_from((*d).ssets) as c_int,
            co as c_long
        );
        *(*p).outs.offset(co as isize) = null_mut();
        ap = *(*p).inchain.offset(co as isize);
        (*(*p).inchain.offset(co as isize)).ss = null_mut(); /* paranoia */
    }
    (*ss).ins.ss = null_mut();

    /* take it off the inarc chains of the ssets reached by its outarcs */
    i = 0;
    while i < (*d).ncolors {
        p = *(*ss).outs.offset(i as isize);
        Assert!(p != ss); /* not self-referential */
        if p.is_null() {
            i += 1;
            continue; /* NOTE CONTINUE */
        }
        FDEBUG!(
            v,
            "del outarc %d from c%d's in chn\n",
            i,
            p.offset_from((*d).ssets) as c_int
        );
        if (*p).ins.ss == ss && (*p).ins.co as c_int == i {
            (*p).ins = *(*ss).inchain.offset(i as isize);
        } else {
            let mut lastap: arcp = arcp {
                ss: null_mut(),
                co: 0,
            };

            Assert!(!(*p).ins.ss.is_null());
            ap = (*p).ins;
            while !ap.ss.is_null() && !(ap.ss == ss && ap.co as c_int == i) {
                lastap = ap;
                ap = *(*ap.ss).inchain.offset(ap.co as isize);
            }
            Assert!(!ap.ss.is_null());
            *(*lastap.ss).inchain.offset(lastap.co as isize) = *(*ss).inchain.offset(i as isize);
        }
        *(*ss).outs.offset(i as isize) = null_mut();
        (*(*ss).inchain.offset(i as isize)).ss = null_mut();
        i += 1;
    }

    /* if ss was a success state, may need to remember location */
    if ((*ss).flags & POSTSTATE) != 0
        && (*ss).lastseen != (*d).lastpost
        && ((*d).lastpost.is_null() || (*d).lastpost < (*ss).lastseen)
    {
        (*d).lastpost = (*ss).lastseen;
    }

    /* likewise for a no-progress state */
    if ((*ss).flags & NOPROGRESS) != 0
        && (*ss).lastseen != (*d).lastnopr
        && ((*d).lastnopr.is_null() || (*d).lastnopr < (*ss).lastseen)
    {
        (*d).lastnopr = (*ss).lastseen;
    }

    /* PERF: its outarcs are gone, and its states will change */
    (*ss).selfloop = 0;
    (*ss).dead = 0;

    ss
}

/*
 * pickss - pick the next stateset to be used
 */
pub(crate) unsafe fn pickss(v: *mut vars, d: *mut dfa, cp: *mut chr, start: *mut chr) -> *mut sset {
    let mut i: c_int;
    let mut ss: *mut sset;
    let mut end: *mut sset;
    let ancient: *mut chr;

    /* shortcut for cases where cache isn't full */
    if (*d).nssused < (*d).nssets {
        i = (*d).nssused;
        (*d).nssused += 1;
        ss = (*d).ssets.offset(i as isize);
        FDEBUG!(v, "new c%d\n", i);
        /* set up innards */
        (*ss).states = (*d)
            .statesarea
            .offset(i.wrapping_mul((*d).wordsper) as isize);
        (*ss).flags = 0;
        (*ss).ins.ss = null_mut();
        (*ss).ins.co = WHITE as color; /* give it some value */
        (*ss).outs = (*d).outsarea.offset(i.wrapping_mul((*d).ncolors) as isize);
        (*ss).inchain = (*d).incarea.offset(i.wrapping_mul((*d).ncolors) as isize);
        i = 0;
        while i < (*d).ncolors {
            *(*ss).outs.offset(i as isize) = null_mut();
            (*(*ss).inchain.offset(i as isize)).ss = null_mut();
            i += 1;
        }
        return ss;
    }

    /* look for oldest, or old enough anyway */
    /* ptrdiff_t against int: compared in ptrdiff_t */
    if cp.offset_from(start) > ((*d).nssets.wrapping_mul(2) / 3) as isize {
        /* oldest 33% are expendable */
        ancient = cp.offset(-(((*d).nssets.wrapping_mul(2) / 3) as isize));
    } else {
        ancient = start;
    }
    ss = (*d).search;
    end = (*d).ssets.offset((*d).nssets as isize);
    while ss < end {
        if ((*ss).lastseen.is_null() || (*ss).lastseen < ancient) && ((*ss).flags & LOCKED) == 0 {
            (*d).search = ss.add(1);
            FDEBUG!(v, "replacing c%d\n", ss.offset_from((*d).ssets) as c_int);
            return ss;
        }
        ss = ss.add(1);
    }
    ss = (*d).ssets;
    end = (*d).search;
    while ss < end {
        if ((*ss).lastseen.is_null() || (*ss).lastseen < ancient) && ((*ss).flags & LOCKED) == 0 {
            (*d).search = ss.add(1);
            FDEBUG!(v, "replacing c%d\n", ss.offset_from((*d).ssets) as c_int);
            return ss;
        }
        ss = ss.add(1);
    }

    /* nobody's old enough?!? -- something's really wrong */
    FDEBUG!(v, "cannot find victim to replace!\n");
    ERR(v, REG_ASSERT);
    null_mut()
}
