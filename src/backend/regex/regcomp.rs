/*
 * re_*comp and friends - compile REs
 * This file #includes several others (see the bottom).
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
 * src/backend/regex/regcomp.rs
 *
 * Ported from regcomp.c.
 *
 * Port notes.
 *
 * regcomp.c is one translation unit with the six files it #includes at its
 * end: regc_lex.c, regc_color.c, regc_nfa.c, regc_cvec.c, regc_pg_locale.c
 * and regc_locale.c.  Each is a module of this crate with the same base
 * name.  Every function of the unit except pg_regcomp() (and the exported
 * functions of the included files) is static in C; here each is a
 * pub(crate) unsafe fn with the Rust ABI in the module of the file that
 * defines it, and each module imports by name what it uses from the others.
 * The exceptions have the C ABI, because the C stores them in function
 * pointers: rfree() and rstacktoodeep() (the table `functions`), and cmp()
 * and casecmp() of regc_locale.c (guts.compare).
 *
 * What regcomp.c defines for the whole unit is here, pub(crate):
 * - struct vars, which regguts.h only declares (bindgen emits an opaque
 *   type): defined below field for field, #[repr(C)].  It shadows the
 *   opaque pg_sys::vars in this module; the other modules import it by name
 *   (`use crate::regcomp::vars;`), which shadows the glob import there too.
 *   The `v` fields of struct nfa and struct colormap have the bindings' type
 *   (*mut pg_sys::vars): convert with `as *mut vars` where they are read.
 * - the token type codes (EMPTY ... SEND) and the arc compatibility codes
 *   of regc_nfa.c's combine() (INCOMPATIBLE ... REPLACEARC), as c_int
 *   constants: they are int in C (character constants and plain numbers).
 * - the parsing macros, as functions taking the `v` the C macro reads
 *   implicitly:
 *     NEXT(v: *mut vars) -> c_int
 *     SEE(v: *mut vars, t: c_int) -> bool
 *     EAT(v: *mut vars, t: c_int) -> bool
 *     VISERR(vv: *mut vars) -> bool
 *     ISERR(v: *mut vars) -> bool
 *     VERR(vv: *mut vars, e: c_int) -> c_int
 *     ERR(v: *mut vars, e: c_int) -> c_int
 *     INSIST(v: *mut vars, c: bool, e: c_int)
 *     NOTE(v: *mut vars, b: c_int)
 *     EMPTYARC(v: *mut vars, x: *mut state, y: *mut state)
 *     COLORED(a: *const arc) -> bool
 *   SEE, EAT, VISERR, ISERR and COLORED are int-valued in C; every use in
 *   the unit is a condition, so they return bool.  VERR and ERR return the
 *   value of the C comma expression, the error code now recorded.  INSIST's
 *   condition is evaluated before the call, as the C evaluates it first.
 * - NOERR(), NOERRN() and NOERRZ() return from the function that uses them,
 *   so they are macros: NOERR!(v), NOERRN!(v) (returns a null pointer) and
 *   NOERRZ!(v) (returns 0).  NOERR and NOERRN are exported within the
 *   crate (`use crate::regcomp::{NOERR, NOERRN};`); NOERRZ is used only in
 *   this module, as only regcomp.c uses it.  Every use in the unit is
 *   written with them, never as an open-coded `if`.
 *
 * Macros local to one function (CNOERR in pg_regcomp, ARCV in parseqatom,
 * SOME, INF, PAIR and REDUCE in repeat) are local macros or functions
 * there.  The library's assert() is regcustom.h's Assert(): Assert!.
 */

use core::ffi::*;
use core::mem::{size_of, size_of_val, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset, strchr};
use pg_sys::*;

use crate::regc_color::{
    colorcomplement, freecm, initcm, okcolors, rainbow, subcolor, subcolorcvec, subcoloronechr,
};
use crate::regc_cvec::{freecvec, newcvec};
use crate::regc_lex::{lexstart, newline, next};
use crate::regc_locale::{
    allcases, casecmp, cclasscvec, cmp, eclass, element, lookupcclass, range,
};
use crate::regc_nfa::{
    cloneouts, compact, copyouts, cparc, delsub, dropstate, dupnfa, freearc, freecnfa, freenfa,
    freestate, moveins, moveouts, newarc, newnfa, newstate, optimize, removeconstraints,
    single_color_transition, specialcolors,
};
use crate::rege_dfa::freedfa;
use crate::regexec::gutsx;

#[cfg(REG_DEBUG)]
use crate::regc_color::dumpcolors;
#[cfg(REG_DEBUG)]
use crate::regc_nfa::{dumpcnfa, dumpnfa};
#[cfg(REG_DEBUG)]
use pg_sys::libc::{fflush, stdout};

pg_check_decl!(pg_regcomp(_, _, _, _, _));

/*
 * forward declarations, up here so forward datatypes etc. are defined early
 */
/* (the functions themselves, in each file's module) */

/* internal variables, bundled for easy passing around */
#[repr(C)]
pub(crate) struct vars {
    pub(crate) re: *mut regex_t,
    pub(crate) now: *const chr,         /* scan pointer into string */
    pub(crate) stop: *const chr,        /* end of string */
    pub(crate) err: c_int,              /* error code (0 if none) */
    pub(crate) cflags: c_int,           /* copy of compile flags */
    pub(crate) lasttype: c_int,         /* type of previous token */
    pub(crate) nexttype: c_int,         /* type of next token */
    pub(crate) nextvalue: chr,          /* value (if any) of next token */
    pub(crate) lexcon: c_int,           /* lexical context type (see regc_lex.c) */
    pub(crate) nsubexp: c_int,          /* subexpression count */
    pub(crate) subs: *mut *mut subre,   /* subRE pointer vector */
    pub(crate) nsubs: usize,            /* length of vector */
    pub(crate) sub10: [*mut subre; 10], /* initial vector, enough for most */
    pub(crate) nfa: *mut nfa,           /* the NFA */
    pub(crate) cm: *mut colormap,       /* character color map */
    pub(crate) nlcolor: color,          /* color of newline */
    pub(crate) wordchrs: *mut state,    /* state in nfa holding word-char outarcs */
    pub(crate) tree: *mut subre,        /* subexpression tree */
    pub(crate) treechain: *mut subre,   /* all tree nodes allocated */
    pub(crate) treefree: *mut subre,    /* any free tree nodes */
    pub(crate) ntree: c_int,            /* number of tree nodes, plus one */
    pub(crate) cv: *mut cvec,           /* interface cvec */
    pub(crate) cv2: *mut cvec,          /* utility cvec */
    pub(crate) lacons: *mut subre,      /* lookaround-constraint vector */
    pub(crate) nlacons: c_int,          /* size of lacons[]; note that only slots
                                         * numbered 1 .. nlacons-1 are used */
    pub(crate) spaceused: usize, /* approx. space used for compilation */
}

/* parsing macros; most know that `v' is the struct vars pointer */

/// `#define NEXT() (next(v)) /* advance by one token */`
#[inline(always)]
pub(crate) unsafe fn NEXT(v: *mut vars) -> c_int {
    next(v)
}

/// `#define SEE(t) (v->nexttype == (t)) /* is next token this? */`
#[inline(always)]
pub(crate) unsafe fn SEE(v: *mut vars, t: c_int) -> bool {
    (*v).nexttype == t
}

/// `#define EAT(t) (SEE(t) && next(v)) /* if next is this, swallow it */`
#[inline(always)]
pub(crate) unsafe fn EAT(v: *mut vars, t: c_int) -> bool {
    SEE(v, t) && next(v) != 0
}

/// `#define VISERR(vv) ((vv)->err != 0) /* have we seen an error yet? */`
#[inline(always)]
pub(crate) unsafe fn VISERR(vv: *mut vars) -> bool {
    (*vv).err != 0
}

/// `#define ISERR() VISERR(v)`
#[inline(always)]
pub(crate) unsafe fn ISERR(v: *mut vars) -> bool {
    VISERR(v)
}

/// ```c
/// #define VERR(vv,e) ((vv)->nexttype = EOS, \
///                     (vv)->err = ((vv)->err ? (vv)->err : (e)))
/// ```
#[inline(always)]
pub(crate) unsafe fn VERR(vv: *mut vars, e: c_int) -> c_int {
    (*vv).nexttype = EOS;
    (*vv).err = if (*vv).err != 0 { (*vv).err } else { e };
    (*vv).err
}

/// `#define ERR(e) VERR(v, e) /* record an error */`
#[inline(always)]
pub(crate) unsafe fn ERR(v: *mut vars, e: c_int) -> c_int {
    VERR(v, e)
}

/// `#define NOERR() {if (ISERR()) return;} /* if error seen, return */`
macro_rules! NOERR {
    ($v:expr) => {
        if $crate::regcomp::ISERR($v) {
            return;
        }
    };
}
pub(crate) use NOERR;

/// `#define NOERRN() {if (ISERR()) return NULL;} /* NOERR with retval */`
macro_rules! NOERRN {
    ($v:expr) => {
        if $crate::regcomp::ISERR($v) {
            return ::core::ptr::null_mut();
        }
    };
}
pub(crate) use NOERRN;

/// `#define NOERRZ() {if (ISERR()) return 0;} /* NOERR with retval */`
macro_rules! NOERRZ {
    ($v:expr) => {
        if $crate::regcomp::ISERR($v) {
            return 0;
        }
    };
}

/// `#define INSIST(c, e) do { if (!(c)) ERR(e); } while (0) /* error if c false */`
#[inline(always)]
pub(crate) unsafe fn INSIST(v: *mut vars, c: bool, e: c_int) {
    if !c {
        ERR(v, e);
    }
}

/// `#define NOTE(b) (v->re->re_info |= (b)) /* note visible condition */`
///
/// b is an int (a REG_U* constant), converted to long for the `|=`.
#[inline(always)]
pub(crate) unsafe fn NOTE(v: *mut vars, b: c_int) {
    (*(*v).re).re_info |= b as c_long;
}

/// `#define EMPTYARC(x, y) newarc(v->nfa, EMPTY, 0, x, y)`
#[inline(always)]
pub(crate) unsafe fn EMPTYARC(v: *mut vars, x: *mut state, y: *mut state) {
    newarc((*v).nfa, EMPTY, 0, x, y)
}

/* token type codes, some also used as NFA arc types */
pub(crate) const EMPTY: c_int = b'n' as c_int; /* no token present */
pub(crate) const EOS: c_int = b'e' as c_int; /* end of string */
pub(crate) const PLAIN: c_int = b'p' as c_int; /* ordinary character */
pub(crate) const DIGIT: c_int = b'd' as c_int; /* digit (in bound) */
pub(crate) const BACKREF: c_int = b'b' as c_int; /* back reference */
pub(crate) const COLLEL: c_int = b'I' as c_int; /* start of [. */
pub(crate) const ECLASS: c_int = b'E' as c_int; /* start of [= */
pub(crate) const CCLASS: c_int = b'C' as c_int; /* start of [: */
pub(crate) const END: c_int = b'X' as c_int; /* end of [. [= [: */
pub(crate) const CCLASSS: c_int = b's' as c_int; /* char class shorthand escape */
pub(crate) const CCLASSC: c_int = b'c' as c_int; /* complement char class shorthand escape */
pub(crate) const RANGE: c_int = b'R' as c_int; /* - within [] which might be range delim. */
pub(crate) const LACON: c_int = b'L' as c_int; /* lookaround constraint subRE */
pub(crate) const AHEAD: c_int = b'a' as c_int; /* color-lookahead arc */
pub(crate) const BEHIND: c_int = b'r' as c_int; /* color-lookbehind arc */
pub(crate) const WBDRY: c_int = b'w' as c_int; /* word boundary constraint */
pub(crate) const NWBDRY: c_int = b'W' as c_int; /* non-word-boundary constraint */
pub(crate) const CANTMATCH: c_int = b'x' as c_int; /* arc that cannot match anything */
pub(crate) const SBEGIN: c_int = b'A' as c_int; /* beginning of string (even if not BOL) */
pub(crate) const SEND: c_int = b'Z' as c_int; /* end of string (even if not EOL) */

/* (from the forward declarations of regc_nfa.c, for combine()) */
pub(crate) const INCOMPATIBLE: c_int = 1; /* destroys arc */
pub(crate) const SATISFIED: c_int = 2; /* constraint satisfied */
pub(crate) const COMPATIBLE: c_int = 3; /* compatible but not satisfied yet */
pub(crate) const REPLACEARC: c_int = 4; /* replace arc's color with constraint color */

/* is an arc colored, and hence should belong to a color chain? */
/* the test on "co" eliminates RAINBOW arcs, which we don't bother to chain */
/// ```c
/// #define COLORED(a) \
///     ((a)->co >= 0 && \
///      ((a)->type == PLAIN || (a)->type == AHEAD || (a)->type == BEHIND))
/// ```
#[inline(always)]
pub(crate) unsafe fn COLORED(a: *const arc) -> bool {
    (*a).co >= 0 && ((*a).type_ == PLAIN || (*a).type_ == AHEAD || (*a).type_ == BEHIND)
}

/* static function list */
static functions: fns = fns {
    free: Some(rfree),                   /* regfree insides */
    stack_too_deep: Some(rstacktoodeep), /* check for stack getting dangerously deep */
};

/*
 * pg_regcomp - compile regular expression
 *
 * Note: on failure, no resources remain allocated, so pg_regfree()
 * need not be applied to re.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_regcomp(
    re: *mut regex_t,
    string: *const chr,
    len: usize,
    flags: c_int,
    collation: Oid,
) -> c_int {
    let mut var: vars = zeroed(); /* uninitialized in the C */
    let v: *mut vars = &raw mut var;
    let g: *mut guts;
    let mut i: c_int;
    let mut j: usize;

    #[cfg(REG_DEBUG)]
    let debug: *mut FILE = if flags & REG_PROGRESS != 0 {
        stdout
    } else {
        null_mut()
    };
    #[cfg(not(REG_DEBUG))]
    let debug: *mut FILE = null_mut();

    /* #define CNOERR() { if (ISERR()) return freev(v, v->err); } */
    macro_rules! CNOERR {
        () => {
            if ISERR(v) {
                return freev(v, (*v).err);
            }
        };
    }

    /* sanity checks */

    if re.is_null() || string.is_null() {
        return REG_INVARG;
    }
    if (flags & REG_QUOTE) != 0 && (flags & (REG_ADVANCED | REG_EXPANDED | REG_NEWLINE)) != 0 {
        return REG_INVARG;
    }
    if (flags & REG_EXTENDED) == 0 && (flags & REG_ADVF) != 0 {
        return REG_INVARG;
    }

    /* Initialize locale-dependent support */
    pg_set_regex_collation(collation);

    /* initial setup (after which freev() is callable) */
    (*v).re = re;
    (*v).now = string;
    (*v).stop = (*v).now.add(len);
    (*v).err = 0;
    (*v).cflags = flags;
    (*v).nsubexp = 0;
    (*v).subs = (&raw mut (*v).sub10).cast::<*mut subre>();
    (*v).nsubs = 10;
    j = 0;
    while j < (*v).nsubs {
        *(*v).subs.add(j) = null_mut();
        j += 1;
    }
    (*v).nfa = null_mut();
    (*v).cm = null_mut();
    (*v).nlcolor = COLORLESS as color;
    (*v).wordchrs = null_mut();
    (*v).tree = null_mut();
    (*v).treechain = null_mut();
    (*v).treefree = null_mut();
    (*v).cv = null_mut();
    (*v).cv2 = null_mut();
    (*v).lacons = null_mut();
    (*v).nlacons = 0;
    (*v).spaceused = 0;
    (*re).re_magic = REMAGIC;
    (*re).re_info = 0; /* bits get set during parse */
    (*re).re_csize = size_of::<chr>() as c_int;
    (*re).re_collation = collation;
    (*re).re_guts = null_mut();
    (*re).re_fns = VS(&raw const functions) as *mut c_char;

    /* more complex setup, malloced things */
    /*
     * PERF: 19.0 allocates a struct guts; this is the guts followed by the
     * DFAs pg_regexec() keeps between calls (struct gutsx, regexec.rs).
     */
    (*re).re_guts = VS(MALLOC(size_of::<gutsx>())) as *mut c_char;
    if (*re).re_guts.is_null() {
        return freev(v, REG_ESPACE);
    }
    g = (*re).re_guts as *mut guts;
    (*((*re).re_guts as *mut gutsx)).kept = [null_mut(); 2];
    (*((*re).re_guts as *mut gutsx)).ksub = null_mut();
    (*((*re).re_guts as *mut gutsx)).kla = null_mut();
    (*((*re).re_guts as *mut gutsx)).kbytes = 0;
    (*g).tree = null_mut();
    initcm(v, &raw mut (*g).cmap);
    (*v).cm = &raw mut (*g).cmap;
    (*g).lacons = null_mut();
    (*g).nlacons = 0;
    ZAPCNFA(&raw mut (*g).search);
    (*v).nfa = newnfa(v, (*v).cm, null_mut());
    CNOERR!();
    /* set up a reasonably-sized transient cvec for getcvec usage */
    (*v).cv = newcvec(100, 20);
    if (*v).cv.is_null() {
        return freev(v, REG_ESPACE);
    }

    /* parsing */
    lexstart(v); /* also handles prefixes */
    if ((*v).cflags & REG_NLSTOP) != 0 || ((*v).cflags & REG_NLANCH) != 0 {
        /* assign newline a unique color */
        (*v).nlcolor = subcolor((*v).cm, newline());
        okcolors((*v).nfa, (*v).cm);
    }
    CNOERR!();
    (*v).tree = parse(v, EOS, PLAIN, (*(*v).nfa).init, (*(*v).nfa).final_);
    Assert!(SEE(v, EOS)); /* even if error; ISERR() => SEE(EOS) */
    CNOERR!();
    Assert!(!(*v).tree.is_null());

    /* finish setup of nfa and its subre tree */
    specialcolors((*v).nfa);
    CNOERR!();
    #[cfg(REG_DEBUG)]
    {
        if !debug.is_null() {
            fprintf!(debug, "\n\n\n========= RAW ==========\n");
            dumpnfa((*v).nfa, debug);
            dumpst((*v).tree, debug, 1);
        }
    }
    if ((*v).cflags & REG_NOSUB) != 0 {
        removecaptures(v, (*v).tree);
    }
    (*v).ntree = numst((*v).tree, 1);
    markst((*v).tree);
    cleanst(v);
    #[cfg(REG_DEBUG)]
    {
        if !debug.is_null() {
            fprintf!(debug, "\n\n\n========= TREE FIXED ==========\n");
            dumpst((*v).tree, debug, 1);
        }
    }

    /* build compacted NFAs for tree and lacons */
    (*re).re_info |= nfatree(v, (*v).tree, debug);
    CNOERR!();
    Assert!((*v).nlacons == 0 || !(*v).lacons.is_null());
    i = 1;
    while i < (*v).nlacons {
        let lasub: *mut subre = (*v).lacons.offset(i as isize);

        #[cfg(REG_DEBUG)]
        {
            if !debug.is_null() {
                fprintf!(debug, "\n\n\n========= LA%d ==========\n", i);
            }
        }

        /* Prepend .* to pattern if it's a lookbehind LACON */
        nfanode(
            v,
            lasub,
            (LATYPE_IS_AHEAD((*lasub).latype as c_int) == 0) as c_int,
            debug,
        );
        i += 1;
    }
    CNOERR!();
    if ((*(*v).tree).flags as c_int & SHORTER) != 0 {
        NOTE(v, REG_USHORTEST);
    }

    /* build compacted NFAs for tree, lacons, fast search */
    #[cfg(REG_DEBUG)]
    {
        if !debug.is_null() {
            fprintf!(debug, "\n\n\n========= SEARCH ==========\n");
        }
    }
    /* can sacrifice main NFA now, so use it as work area */
    let _ = optimize((*v).nfa, debug);
    CNOERR!();
    makesearch(v, (*v).nfa);
    CNOERR!();
    compact((*v).nfa, &raw mut (*g).search);
    CNOERR!();

    /* looks okay, package it up */
    (*re).re_nsub = (*v).nsubexp as usize;
    (*v).re = null_mut(); /* freev no longer frees re */
    (*g).magic = GUTSMAGIC;
    (*g).cflags = (*v).cflags;
    (*g).info = (*re).re_info;
    (*g).nsub = (*re).re_nsub;
    (*g).tree = (*v).tree;
    (*v).tree = null_mut();
    (*g).ntree = (*v).ntree;
    (*g).compare = if ((*v).cflags & REG_ICASE) != 0 {
        Some(casecmp)
    } else {
        Some(cmp)
    };
    (*g).lacons = (*v).lacons;
    (*v).lacons = null_mut();
    (*g).nlacons = (*v).nlacons;

    #[cfg(REG_DEBUG)]
    {
        if (flags & REG_DUMP) != 0 {
            dump(re, stdout);
            fflush(stdout);
        }
    }

    Assert!((*v).err == 0);
    freev(v, 0)
}

/*
 * moresubs - enlarge subRE vector
 */
pub(crate) unsafe fn moresubs(
    v: *mut vars,
    wanted: c_int, /* want enough room for this one */
) {
    let mut p: *mut *mut subre;
    let n: usize;

    Assert!(wanted > 0 && wanted as usize >= (*v).nsubs);
    n = (wanted as usize) * 3 / 2 + 1;

    /* n is bounded by the number of states, so no chance of overflow here */
    if (*v).subs == (&raw mut (*v).sub10).cast::<*mut subre>() {
        p = MALLOC(n * size_of::<*mut subre>()) as *mut *mut subre;
        if !p.is_null() {
            memcpy(VS(p), VS((*v).subs), (*v).nsubs * size_of::<*mut subre>());
        }
    } else {
        p = REALLOC((*v).subs, n * size_of::<*mut subre>()) as *mut *mut subre;
    }
    if p.is_null() {
        ERR(v, REG_ESPACE);
        return;
    }
    (*v).subs = p;
    p = (*v).subs.add((*v).nsubs);
    while (*v).nsubs < n {
        *p = null_mut();
        p = p.add(1);
        (*v).nsubs += 1;
    }
    Assert!((*v).nsubs == n);
    Assert!((wanted as usize) < (*v).nsubs);
}

/*
 * freev - free vars struct's substructures where necessary
 *
 * Optionally does error-number setting, and always returns error code
 * (if any), to make error-handling code terser.
 */
pub(crate) unsafe fn freev(v: *mut vars, err: c_int) -> c_int {
    if !(*v).re.is_null() {
        rfree((*v).re);
    }
    if (*v).subs != (&raw mut (*v).sub10).cast::<*mut subre>() {
        FREE((*v).subs);
    }
    if !(*v).nfa.is_null() {
        freenfa((*v).nfa);
    }
    if !(*v).tree.is_null() {
        freesubre(v, (*v).tree);
    }
    if !(*v).treechain.is_null() {
        cleanst(v);
    }
    if !(*v).cv.is_null() {
        freecvec((*v).cv);
    }
    if !(*v).cv2.is_null() {
        freecvec((*v).cv2);
    }
    if !(*v).lacons.is_null() {
        freelacons((*v).lacons, (*v).nlacons);
    }
    ERR(v, err); /* nop if err==0 */

    (*v).err
}

/*
 * makesearch - turn an NFA into a search NFA (implicit prepend of .*?)
 * NFA must have been optimize()d already.
 */
pub(crate) unsafe fn makesearch(v: *mut vars, nfa: *mut nfa) {
    let mut a: *mut arc;
    let mut b: *mut arc;
    let pre: *mut state = (*nfa).pre;
    let mut s: *mut state;
    let mut s2: *mut state;
    let mut slist: *mut state;

    /* no loops are needed if it's anchored */
    a = (*pre).outs;
    while !a.is_null() {
        Assert!((*a).type_ == PLAIN);
        if (*a).co != (*nfa).bos[0] && (*a).co != (*nfa).bos[1] {
            break;
        }
        a = (*a).outchain;
    }
    if !a.is_null() {
        /* add implicit .* in front */
        rainbow(nfa, (*v).cm, PLAIN, COLORLESS as color, pre, pre);

        /* and ^* and \A* too -- not always necessary, but harmless */
        newarc(nfa, PLAIN, (*nfa).bos[0], pre, pre);
        newarc(nfa, PLAIN, (*nfa).bos[1], pre, pre);

        /*
         * The pattern is still MATCHALL if it was before, but the max match
         * length is now infinity.
         */
        if ((*nfa).flags & MATCHALL) != 0 {
            (*nfa).maxmatchall = DUPINF;
        }
    }

    /*
     * Now here's the subtle part.  Because many REs have no lookback
     * constraints, often knowing when you were in the pre state tells you
     * little; it's the next state(s) that are informative.  But some of them
     * may have other inarcs, i.e. it may be possible to make actual progress
     * and then return to one of them.  We must de-optimize such cases,
     * splitting each such state into progress and no-progress states.
     */

    /* first, make a list of the states reachable from pre and elsewhere */
    slist = null_mut();
    a = (*pre).outs;
    while !a.is_null() {
        s = (*a).to;
        b = (*s).ins;
        while !b.is_null() {
            if (*b).from != pre {
                break;
            }
            b = (*b).inchain;
        }

        /*
         * We want to mark states as being in the list already by having non
         * NULL tmp fields, but we can't just store the old slist value in tmp
         * because that doesn't work for the first such state.  Instead, the
         * first list entry gets its own address in tmp.
         */
        if !b.is_null() && (*s).tmp.is_null() {
            (*s).tmp = if !slist.is_null() { slist } else { s };
            slist = s;
        }
        a = (*a).outchain;
    }

    /* do the splits */
    s = slist;
    while !s.is_null() {
        s2 = newstate(nfa);
        NOERR!(v);
        copyouts(nfa, s, s2);
        NOERR!(v);
        a = (*s).ins;
        while !a.is_null() {
            b = (*a).inchain;
            if (*a).from != pre {
                cparc(nfa, a, (*a).from, s2);
                freearc(nfa, a);
            }
            a = b;
        }
        s2 = if (*s).tmp != s { (*s).tmp } else { null_mut() };
        (*s).tmp = null_mut(); /* clean up while we're at it */
        s = s2;
    }
}

/*
 * parse - parse an RE
 *
 * This is actually just the top level, which parses a bunch of branches
 * tied together with '|'.  If there's more than one, they appear in the
 * tree as the children of a '|' subre.
 */
pub(crate) unsafe fn parse(
    v: *mut vars,
    stopper: c_int,     /* EOS or ')' */
    type_: c_int,       /* LACON (lookaround subRE) or PLAIN */
    init: *mut state,   /* initial state */
    final_: *mut state, /* final state */
) -> *mut subre {
    let mut branches: *mut subre; /* top level */
    let mut lastbranch: *mut subre; /* latest branch */

    Assert!(stopper == b')' as c_int || stopper == EOS);

    branches = subre(v, b'|' as c_int, LONGER, init, final_);
    NOERRN!(v);
    lastbranch = null_mut();
    loop {
        /* a branch */
        let branch: *mut subre;
        let left: *mut state; /* scaffolding for branch */
        let right: *mut state;

        left = newstate((*v).nfa);
        right = newstate((*v).nfa);
        NOERRN!(v);
        EMPTYARC(v, init, left);
        EMPTYARC(v, right, final_);
        NOERRN!(v);
        branch = parsebranch(v, stopper, type_, left, right, 0);
        NOERRN!(v);
        if !lastbranch.is_null() {
            (*lastbranch).sibling = branch;
        } else {
            (*branches).child = branch;
        }
        (*branches).flags = ((*branches).flags as c_int
            | UP((*branches).flags as c_int | (*branch).flags as c_int))
            as c_char;
        lastbranch = branch;
        if !EAT(v, b'|' as c_int) {
            break;
        }
    }
    Assert!(SEE(v, stopper) || SEE(v, EOS));

    if !SEE(v, stopper) {
        Assert!(stopper == b')' as c_int && SEE(v, EOS));
        ERR(v, REG_EPAREN);
    }

    /* optimize out simple cases */
    if lastbranch == (*branches).child {
        /* only one branch */
        Assert!((*lastbranch).sibling.is_null());
        freesrnode(v, branches);
        branches = lastbranch;
    } else if MESSY((*branches).flags as c_int) == 0 {
        /* no interesting innards */
        freesubreandsiblings(v, (*branches).child);
        (*branches).child = null_mut();
        (*branches).op = b'=' as c_char;
    }

    branches
}

/*
 * parsebranch - parse one branch of an RE
 *
 * This mostly manages concatenation, working closely with parseqatom().
 * Concatenated things are bundled up as much as possible, with separate
 * '.' nodes introduced only when necessary due to substructure.
 */
pub(crate) unsafe fn parsebranch(
    v: *mut vars,
    stopper: c_int,    /* EOS or ')' */
    type_: c_int,      /* LACON (lookaround subRE) or PLAIN */
    left: *mut state,  /* leftmost state */
    right: *mut state, /* rightmost state */
    partial: c_int,    /* is this only part of a branch? */
) -> *mut subre {
    let mut lp: *mut state; /* left end of current construct */
    let mut seencontent: c_int; /* is there anything in this branch yet? */
    let mut t: *mut subre;

    lp = left;
    seencontent = 0;
    t = subre(v, b'=' as c_int, 0, left, right); /* op '=' is tentative */
    NOERRN!(v);
    while !SEE(v, b'|' as c_int) && !SEE(v, stopper) && !SEE(v, EOS) {
        if seencontent != 0 {
            /* implicit concat operator */
            lp = newstate((*v).nfa);
            NOERRN!(v);
            moveins((*v).nfa, right, lp);
        }
        seencontent = 1;

        /* NB, recursion in parseqatom() may swallow rest of branch */
        t = parseqatom(v, stopper, type_, lp, right, t);
        NOERRN!(v);
    }

    if seencontent == 0 {
        /* empty branch */
        if partial == 0 {
            NOTE(v, REG_UUNSPEC);
        }
        Assert!(lp == left);
        EMPTYARC(v, left, right);
    }

    t
}

/*
 * parseqatom - parse one quantified atom or constraint of an RE
 *
 * The bookkeeping near the end cooperates very closely with parsebranch();
 * in particular, it contains a recursion that can involve parsing the rest
 * of the branch, making this function's name somewhat inaccurate.
 *
 * Usually, the return value is just "top", but in some cases where we
 * have parsed the rest of the branch, we may deem "top" redundant and
 * free it, returning some child subre instead.
 */
pub(crate) unsafe fn parseqatom(
    v: *mut vars,
    stopper: c_int,      /* EOS or ')' */
    type_: c_int,        /* LACON (lookaround subRE) or PLAIN */
    lp: *mut state,      /* left state to hang it on */
    rp: *mut state,      /* right state to hang it on */
    mut top: *mut subre, /* subtree top */
) -> *mut subre {
    let mut s: *mut state; /* temporaries for new states */
    let mut s2: *mut state;

    /* #define ARCV(t, val) newarc(v->nfa, t, val, lp, rp) */
    macro_rules! ARCV {
        ($t:expr, $val:expr) => {
            newarc((*v).nfa, $t, $val, lp, rp)
        };
    }
    let m: c_int;
    let n: c_int;
    let mut atom: *mut subre; /* atom's subtree */
    let mut t: *mut subre;
    let cap: c_int; /* capturing parens? */
    let latype: c_int; /* lookaround constraint type */
    let mut subno: c_int; /* capturing-parens or backref number */
    let mut atomtype: c_int;
    let qprefer: c_int; /* quantifier short/long preference */
    let mut f: c_int;
    let atomp: *mut *mut subre; /* where the pointer to atom is */

    /* initial bookkeeping */
    atom = null_mut();
    Assert!((*lp).nouts == 0); /* must string new code */
    Assert!((*rp).nins == 0); /* between lp and rp */
    subno = 0; /* just to shut lint up */

    /* an atom or constraint... */
    atomtype = (*v).nexttype;
    match atomtype {
        /* first, constraints, which end by returning */
        _ if atomtype == b'^' as c_int => {
            ARCV!(b'^' as c_int, 1);
            if ((*v).cflags & REG_NLANCH) != 0 {
                ARCV!(BEHIND, (*v).nlcolor);
            }
            NEXT(v);
            return top;
        }
        _ if atomtype == b'$' as c_int => {
            ARCV!(b'$' as c_int, 1);
            if ((*v).cflags & REG_NLANCH) != 0 {
                ARCV!(AHEAD, (*v).nlcolor);
            }
            NEXT(v);
            return top;
        }
        SBEGIN => {
            ARCV!(b'^' as c_int, 1); /* BOL */
            ARCV!(b'^' as c_int, 0); /* or BOS */
            NEXT(v);
            return top;
        }
        SEND => {
            ARCV!(b'$' as c_int, 1); /* EOL */
            ARCV!(b'$' as c_int, 0); /* or EOS */
            NEXT(v);
            return top;
        }
        _ if atomtype == b'<' as c_int => {
            wordchrs(v);
            s = newstate((*v).nfa);
            NOERRN!(v);
            nonword(v, BEHIND, lp, s);
            word(v, AHEAD, s, rp);
            NEXT(v);
            return top;
        }
        _ if atomtype == b'>' as c_int => {
            wordchrs(v);
            s = newstate((*v).nfa);
            NOERRN!(v);
            word(v, BEHIND, lp, s);
            nonword(v, AHEAD, s, rp);
            NEXT(v);
            return top;
        }
        WBDRY => {
            wordchrs(v);
            s = newstate((*v).nfa);
            NOERRN!(v);
            nonword(v, BEHIND, lp, s);
            word(v, AHEAD, s, rp);
            s = newstate((*v).nfa);
            NOERRN!(v);
            word(v, BEHIND, lp, s);
            nonword(v, AHEAD, s, rp);
            NEXT(v);
            return top;
        }
        NWBDRY => {
            wordchrs(v);
            s = newstate((*v).nfa);
            NOERRN!(v);
            word(v, BEHIND, lp, s);
            word(v, AHEAD, s, rp);
            s = newstate((*v).nfa);
            NOERRN!(v);
            nonword(v, BEHIND, lp, s);
            nonword(v, AHEAD, s, rp);
            NEXT(v);
            return top;
        }
        LACON => {
            /* lookaround constraint */
            latype = (*v).nextvalue as c_int;
            NEXT(v);
            s = newstate((*v).nfa);
            s2 = newstate((*v).nfa);
            NOERRN!(v);
            t = parse(v, b')' as c_int, LACON, s, s2);
            freesubre(v, t); /* internal structure irrelevant */
            NOERRN!(v);
            Assert!(SEE(v, b')' as c_int));
            NEXT(v);
            processlacon(v, s, s2, latype, lp, rp);
            return top;
        }
        /* then errors, to get them out of the way */
        _ if atomtype == b'*' as c_int
            || atomtype == b'+' as c_int
            || atomtype == b'?' as c_int
            || atomtype == b'{' as c_int =>
        {
            ERR(v, REG_BADRPT);
            return top;
        }
        /* (default: is the last arm, as a match requires) */
        /* then plain characters, and minor variants on that theme */
        /*
         * The C's case ')' falls through into case PLAIN: one arm for both,
         * with the ')' part under a test of atomtype.
         */
        _ if atomtype == b')' as c_int || atomtype == PLAIN => {
            if atomtype == b')' as c_int {
                /* unbalanced paren */
                if ((*v).cflags & REG_ADVANCED) != REG_EXTENDED {
                    ERR(v, REG_EPAREN);
                    return top;
                }
                /* legal in EREs due to specification botch */
                NOTE(v, REG_UPBOTCH);
                /* fall through into case PLAIN */
            }
            onechr(v, (*v).nextvalue, lp, rp);
            okcolors((*v).nfa, (*v).cm);
            NOERRN!(v);
            NEXT(v);
        }
        _ if atomtype == b'[' as c_int => {
            if (*v).nextvalue == 1 {
                bracket(v, lp, rp);
            } else {
                cbracket(v, lp, rp);
            }
            Assert!(SEE(v, b']' as c_int) || ISERR(v));
            NEXT(v);
        }
        CCLASSS => {
            charclass(v, (*v).nextvalue as char_classes, lp, rp);
            okcolors((*v).nfa, (*v).cm);
            NEXT(v);
        }
        CCLASSC => {
            charclasscomplement(v, (*v).nextvalue as char_classes, lp, rp);
            /* charclasscomplement() did okcolors() internally */
            NEXT(v);
        }
        _ if atomtype == b'.' as c_int => {
            rainbow(
                (*v).nfa,
                (*v).cm,
                PLAIN,
                if ((*v).cflags & REG_NLSTOP) != 0 {
                    (*v).nlcolor
                } else {
                    COLORLESS as color
                },
                lp,
                rp,
            );
            NEXT(v);
        }
        /* and finally the ugly stuff */
        _ if atomtype == b'(' as c_int => {
            /* value flags as capturing or non */
            /* int against chr: the conditional has type unsigned int */
            cap = (if type_ == LACON {
                0 as chr
            } else {
                (*v).nextvalue
            }) as c_int;
            if cap != 0 {
                (*v).nsubexp += 1;
                subno = (*v).nsubexp;
                if subno as usize >= (*v).nsubs {
                    moresubs(v, subno);
                }
            } else {
                atomtype = PLAIN; /* something that's not '(' */
            }
            NEXT(v);

            /*
             * Make separate endpoint states to keep this sub-NFA distinct
             * from what surrounds it.  We need to be sure that when we
             * duplicate the sub-NFA for a backref, we get the right
             * states/arcs and no others.  In particular, letting a backref
             * duplicate the sub-NFA from lp to rp would be quite wrong,
             * because we may add quantification superstructure around this
             * atom below.  (Perhaps we could skip the extra states for
             * non-capturing parens, but it seems not worth the trouble.)
             */
            s = newstate((*v).nfa);
            s2 = newstate((*v).nfa);
            NOERRN!(v);
            /* We may not need these arcs, but keep things connected for now */
            EMPTYARC(v, lp, s);
            EMPTYARC(v, s2, rp);
            NOERRN!(v);
            atom = parse(v, b')' as c_int, type_, s, s2);
            Assert!(SEE(v, b')' as c_int) || ISERR(v));
            NEXT(v);
            NOERRN!(v);
            if cap != 0 {
                if (*atom).capno == 0 {
                    /* normal case: just mark the atom as capturing */
                    (*atom).flags = ((*atom).flags as c_int | CAP) as c_char;
                    (*atom).capno = subno;
                } else {
                    /* generate no-op wrapper node to handle "((x))" */
                    t = subre(v, b'(' as c_int, (*atom).flags as c_int | CAP, s, s2);
                    NOERRN!(v);
                    (*t).capno = subno;
                    (*t).child = atom;
                    atom = t;
                }
                Assert!((*(*v).subs.offset(subno as isize)).is_null());
                *(*v).subs.offset(subno as isize) = atom;
            }
            /* postpone everything else pending possible {0} */
        }
        BACKREF => {
            /* the Feature From The Black Lagoon */
            INSIST(v, type_ != LACON, REG_ESUBREG);
            subno = (*v).nextvalue as c_int;
            Assert!(subno > 0);
            INSIST(v, (subno as usize) < (*v).nsubs, REG_ESUBREG);
            NOERRN!(v);
            INSIST(
                v,
                !(*(*v).subs.offset(subno as isize)).is_null(),
                REG_ESUBREG,
            );
            NOERRN!(v);
            atom = subre(v, b'b' as c_int, BACKR, lp, rp);
            NOERRN!(v);
            (*atom).backno = subno;
            (**(*v).subs.offset(subno as isize)).flags =
                ((**(*v).subs.offset(subno as isize)).flags as c_int | BRUSE) as c_char;
            EMPTYARC(v, lp, rp); /* temporarily, so there's something */
            NEXT(v);
        }
        _ => {
            ERR(v, REG_ASSERT);
            return top;
        }
    }

    /* ...and an atom may be followed by a quantifier */
    match (*v).nexttype {
        x if x == b'*' as c_int => {
            m = 0;
            n = DUPINF;
            qprefer = if (*v).nextvalue != 0 { LONGER } else { SHORTER };
            NEXT(v);
        }
        x if x == b'+' as c_int => {
            m = 1;
            n = DUPINF;
            qprefer = if (*v).nextvalue != 0 { LONGER } else { SHORTER };
            NEXT(v);
        }
        x if x == b'?' as c_int => {
            m = 0;
            n = 1;
            qprefer = if (*v).nextvalue != 0 { LONGER } else { SHORTER };
            NEXT(v);
        }
        x if x == b'{' as c_int => {
            NEXT(v);
            m = scannum(v);
            if EAT(v, b',' as c_int) {
                if SEE(v, DIGIT) {
                    n = scannum(v);
                } else {
                    n = DUPINF;
                }
                if m > n {
                    ERR(v, REG_BADBR);
                    return top;
                }
                /* {m,n} exercises preference, even if it's {m,m} */
                qprefer = if (*v).nextvalue != 0 { LONGER } else { SHORTER };
            } else {
                n = m;
                /* {m} passes operand's preference through */
                qprefer = 0;
            }
            if !SEE(v, b'}' as c_int) {
                /* catches errors too */
                ERR(v, REG_BADBR);
                return top;
            }
            NEXT(v);
        }
        _ => {
            /* no quantifier */
            n = 1;
            m = n;
            qprefer = 0;
        }
    }

    /* annoying special case:  {0} or {0,0} cancels everything */
    if m == 0 && n == 0 {
        /*
         * If we had capturing subexpression(s) within the atom, we don't want
         * to destroy them, because it's legal (if useless) to back-ref them
         * later.  Hence, just unlink the atom from lp/rp and then ignore it.
         */
        if !atom.is_null() && ((*atom).flags as c_int & CAP) != 0 {
            delsub((*v).nfa, lp, (*atom).begin);
            delsub((*v).nfa, (*atom).end, rp);
        } else {
            /* Otherwise, we can clean up any subre infrastructure we made */
            if !atom.is_null() {
                freesubre(v, atom);
            }
            delsub((*v).nfa, lp, rp);
        }
        EMPTYARC(v, lp, rp);
        return top;
    }

    /* if not a messy case, avoid hard part */
    Assert!(MESSY((*top).flags as c_int) == 0);
    f = (*top).flags as c_int
        | qprefer
        | (if !atom.is_null() {
            (*atom).flags as c_int
        } else {
            0
        });
    if atomtype != b'(' as c_int && atomtype != BACKREF && MESSY(UP(f)) == 0 {
        if !(m == 1 && n == 1) {
            repeat(v, lp, rp, m, n);
        }
        if !atom.is_null() {
            freesubre(v, atom);
        }
        (*top).flags = f as c_char;
        return top;
    }

    /*
     * hard part:  something messy
     *
     * That is, capturing parens, back reference, short/long clash, or an atom
     * with substructure containing one of those.
     */

    /* now we'll need a subre for the contents even if they're boring */
    if atom.is_null() {
        atom = subre(v, b'=' as c_int, 0, lp, rp);
        NOERRN!(v);
    }

    /*
     * For what follows, we need the atom to have its own begin/end states
     * that are distinct from lp/rp, so that we can wrap iteration structure
     * around it.  The parenthesized-atom case above already made suitable
     * states (and we don't want to modify a capturing subre, since it's
     * already recorded in v->subs[]).  Otherwise, we need more states.
     */
    if (*atom).begin == lp || (*atom).end == rp {
        s = newstate((*v).nfa);
        s2 = newstate((*v).nfa);
        NOERRN!(v);
        moveouts((*v).nfa, lp, s);
        moveins((*v).nfa, rp, s2);
        (*atom).begin = s;
        (*atom).end = s2;
    } else {
        /* The atom's OK, but we must temporarily disconnect it from lp/rp */
        /* (this removes the EMPTY arcs we made above) */
        delsub((*v).nfa, lp, (*atom).begin);
        delsub((*v).nfa, (*atom).end, rp);
    }

    /*----------
     * Prepare a general-purpose state skeleton.
     *
     * In the no-backrefs case, we want this:
     *
     * [lp] ---> [s] ---prefix---> ---atom---> ---rest---> [rp]
     *
     * where prefix is some repetitions of atom, and "rest" is the remainder
     * of the branch.  In the general case we need:
     *
     * [lp] ---> [s] ---iterator---> [s2] ---rest---> [rp]
     *
     * where the iterator wraps around the atom.
     *
     * We make the s state here for both cases; s2 is made below if needed
     *----------
     */
    s = newstate((*v).nfa); /* set up starting state */
    NOERRN!(v);
    EMPTYARC(v, lp, s);
    NOERRN!(v);

    /* break remaining subRE into x{...} and what follows */
    t = subre(
        v,
        b'.' as c_int,
        COMBINE(qprefer, (*atom).flags as c_int),
        lp,
        rp,
    );
    NOERRN!(v);
    (*t).child = atom;
    atomp = &raw mut (*t).child;

    /*
     * Here we should recurse to fill t->child->sibling ... but we must
     * postpone that to the end.  One reason is that t->child may be replaced
     * below, and we don't want to worry about its sibling link.
     */

    /*
     * Convert top node to a concatenation of the prefix (top->child, covering
     * whatever we parsed previously) and remaining (t).  Note that the prefix
     * could be empty, in which case this concatenation node is unnecessary.
     * To keep things simple, we operate in a general way for now, and get rid
     * of unnecessary subres below.
     */
    Assert!((*top).op as c_int == b'=' as c_int && (*top).child.is_null());
    (*top).child = subre(v, b'=' as c_int, (*top).flags as c_int, (*top).begin, lp);
    NOERRN!(v);
    (*top).op = b'.' as c_char;
    (*(*top).child).sibling = t;
    /* top->flags will get updated later */

    /* if it's a backref, now is the time to replicate the subNFA */
    if atomtype == BACKREF {
        Assert!((*(*atom).begin).nouts == 1); /* just the EMPTY */
        delsub((*v).nfa, (*atom).begin, (*atom).end);
        Assert!(!(*(*v).subs.offset(subno as isize)).is_null());

        /*
         * And here's why the recursion got postponed: it must wait until the
         * skeleton is filled in, because it may hit a backref that wants to
         * copy the filled-in skeleton.
         */
        dupnfa(
            (*v).nfa,
            (**(*v).subs.offset(subno as isize)).begin,
            (**(*v).subs.offset(subno as isize)).end,
            (*atom).begin,
            (*atom).end,
        );
        NOERRN!(v);

        /* The backref node's NFA should not enforce any constraints */
        removeconstraints((*v).nfa, (*atom).begin, (*atom).end);
        NOERRN!(v);
    }

    /*
     * It's quantifier time.  If the atom is just a backref, we'll let it deal
     * with quantifiers internally.
     */
    if atomtype == BACKREF {
        /* special case:  backrefs have internal quantifiers */
        EMPTYARC(v, s, (*atom).begin); /* empty prefix */
        /* just stuff everything into atom */
        repeat(v, (*atom).begin, (*atom).end, m, n);
        (*atom).min = m as c_short;
        (*atom).max = n as c_short;
        (*atom).flags =
            ((*atom).flags as c_int | COMBINE(qprefer, (*atom).flags as c_int)) as c_char;
        /* rest of branch can be strung starting from atom->end */
        s2 = (*atom).end;
    } else if m == 1
        && n == 1
        && (qprefer == 0
            || ((*atom).flags as c_int & (LONGER | SHORTER | MIXED)) == 0
            || qprefer == ((*atom).flags as c_int & (LONGER | SHORTER | MIXED)))
    {
        /* no/vacuous quantifier:  done */
        EMPTYARC(v, s, (*atom).begin); /* empty prefix */
        /* rest of branch can be strung starting from atom->end */
        s2 = (*atom).end;
    } else if ((*atom).flags as c_int & (CAP | BACKR)) == 0 {
        /*
         * If there's no captures nor backrefs in the atom being repeated, we
         * don't really care where the submatches of the iteration are, so we
         * don't need an iteration node.  Make a plain DFA node instead.
         */
        EMPTYARC(v, s, (*atom).begin); /* empty prefix */
        repeat(v, (*atom).begin, (*atom).end, m, n);
        f = COMBINE(qprefer, (*atom).flags as c_int);
        t = subre(v, b'=' as c_int, f, (*atom).begin, (*atom).end);
        NOERRN!(v);
        freesubre(v, atom);
        *atomp = t;
        /* rest of branch can be strung starting from t->end */
        s2 = (*t).end;
    } else if m > 0 && ((*atom).flags as c_int & BACKR) == 0 {
        /*
         * If there's no backrefs involved, we can turn x{m,n} into
         * x{m-1,n-1}x, with capturing parens in only the second x.  This is
         * valid because we only care about capturing matches from the final
         * iteration of the quantifier.  It's a win because we can implement
         * the backref-free left side as a plain DFA node, since we don't
         * really care where its submatches are.
         */
        dupnfa((*v).nfa, (*atom).begin, (*atom).end, s, (*atom).begin);
        Assert!(m >= 1 && m != DUPINF && n >= 1);
        repeat(
            v,
            s,
            (*atom).begin,
            m - 1,
            if n == DUPINF { n } else { n - 1 },
        );
        f = COMBINE(qprefer, (*atom).flags as c_int);
        t = subre(v, b'.' as c_int, f, s, (*atom).end); /* prefix and atom */
        NOERRN!(v);
        (*t).child = subre(v, b'=' as c_int, PREF(f), s, (*atom).begin);
        NOERRN!(v);
        (*(*t).child).sibling = atom;
        *atomp = t;
        /* rest of branch can be strung starting from atom->end */
        s2 = (*atom).end;
    } else {
        /* general case: need an iteration node */
        s2 = newstate((*v).nfa);
        NOERRN!(v);
        moveouts((*v).nfa, (*atom).end, s2);
        NOERRN!(v);
        dupnfa((*v).nfa, (*atom).begin, (*atom).end, s, s2);
        repeat(v, s, s2, m, n);
        f = COMBINE(qprefer, (*atom).flags as c_int);
        t = subre(v, b'*' as c_int, f, s, s2);
        NOERRN!(v);
        (*t).min = m as c_short;
        (*t).max = n as c_short;
        (*t).child = atom;
        *atomp = t;
        /* rest of branch is to be strung from iteration's end state */
    }

    /* and finally, look after that postponed recursion */
    t = (*(*top).child).sibling;
    if !(SEE(v, b'|' as c_int) || SEE(v, stopper) || SEE(v, EOS)) {
        /* parse all the rest of the branch, and insert in t->child->sibling */
        (*(*t).child).sibling = parsebranch(v, stopper, type_, s2, rp, 1);
        NOERRN!(v);
        Assert!(SEE(v, b'|' as c_int) || SEE(v, stopper) || SEE(v, EOS));

        /* here's the promised update of the flags */
        (*t).flags = ((*t).flags as c_int
            | COMBINE((*t).flags as c_int, (*(*(*t).child).sibling).flags as c_int))
            as c_char;
        (*top).flags =
            ((*top).flags as c_int | COMBINE((*top).flags as c_int, (*t).flags as c_int)) as c_char;

        /* neither t nor top could be directly marked for capture as yet */
        Assert!((*t).capno == 0);
        Assert!((*top).capno == 0);

        /*
         * At this point both top and t are concatenation (op == '.') subres,
         * and we have top->child = prefix of branch, top->child->sibling = t,
         * t->child = messy atom (with quantification superstructure if
         * needed), t->child->sibling = rest of branch.
         *
         * If the messy atom was the first thing in the branch, then
         * top->child is vacuous and we can get rid of one level of
         * concatenation.
         */
        Assert!((*(*top).child).op as c_int == b'=' as c_int);
        if (*(*top).child).begin == (*(*top).child).end {
            Assert!(MESSY((*(*top).child).flags as c_int) == 0);
            freesubre(v, (*top).child);
            (*top).child = (*t).child;
            freesrnode(v, t);
        }
        /*
         * Otherwise, it's possible that t->child is not messy in itself, but
         * we considered it messy because its greediness conflicts with what
         * preceded it.  Then it could be that the combination of t->child and
         * the rest of the branch is also not messy, in which case we can get
         * rid of the child concatenation by merging t->child and the rest of
         * the branch into one plain DFA node.
         */
        else if (*(*t).child).op as c_int == b'=' as c_int
            && (*(*(*t).child).sibling).op as c_int == b'=' as c_int
            && MESSY(UP(
                (*(*t).child).flags as c_int | (*(*(*t).child).sibling).flags as c_int
            )) == 0
        {
            (*t).op = b'=' as c_char;
            (*t).flags = COMBINE(
                (*(*t).child).flags as c_int,
                (*(*(*t).child).sibling).flags as c_int,
            ) as c_char;
            freesubreandsiblings(v, (*t).child);
            (*t).child = null_mut();
        }
    } else {
        /*
         * There's nothing left in the branch, so we don't need the second
         * concatenation node 't'.  Just link s2 straight to rp.
         */
        EMPTYARC(v, s2, rp);
        (*(*top).child).sibling = (*t).child;
        (*top).flags = ((*top).flags as c_int
            | COMBINE(
                (*top).flags as c_int,
                (*(*(*top).child).sibling).flags as c_int,
            )) as c_char;
        freesrnode(v, t);

        /*
         * Again, it could be that top->child is vacuous (if the messy atom
         * was in fact the only thing in the branch).  In that case we need no
         * concatenation at all; just replace top with top->child->sibling.
         */
        Assert!((*(*top).child).op as c_int == b'=' as c_int);
        if (*(*top).child).begin == (*(*top).child).end {
            Assert!(MESSY((*(*top).child).flags as c_int) == 0);
            t = (*(*top).child).sibling;
            (*(*top).child).sibling = null_mut();
            freesubre(v, top);
            top = t;
        }
    }

    top
}

/*
 * nonword - generate arcs for non-word-character ahead or behind
 */
pub(crate) unsafe fn nonword(
    v: *mut vars,
    dir: c_int, /* AHEAD or BEHIND */
    lp: *mut state,
    rp: *mut state,
) {
    let anchor: c_int = if dir == AHEAD {
        b'$' as c_int
    } else {
        b'^' as c_int
    };

    Assert!(dir == AHEAD || dir == BEHIND);
    newarc((*v).nfa, anchor, 1, lp, rp);
    newarc((*v).nfa, anchor, 0, lp, rp);
    colorcomplement((*v).nfa, (*v).cm, dir, (*v).wordchrs, lp, rp);
    /* (no need for special attention to \n) */
}

/*
 * word - generate arcs for word character ahead or behind
 */
pub(crate) unsafe fn word(
    v: *mut vars,
    dir: c_int, /* AHEAD or BEHIND */
    lp: *mut state,
    rp: *mut state,
) {
    Assert!(dir == AHEAD || dir == BEHIND);
    cloneouts((*v).nfa, (*v).wordchrs, lp, rp, dir);
    /* (no need for special attention to \n) */
}

/*
 * charclass - generate arcs for a character class
 *
 * This is used for both atoms (\w and sibling escapes) and for elements
 * of bracket expressions.  The caller is responsible for calling okcolors()
 * at the end of processing the atom or bracket.
 */
pub(crate) unsafe fn charclass(v: *mut vars, cls: char_classes, lp: *mut state, rp: *mut state) {
    let cv: *mut cvec;

    /* obtain possibly-cached cvec for char class */
    NOTE(v, REG_ULOCALE);
    cv = cclasscvec(v, cls, (*v).cflags & REG_ICASE);
    NOERR!(v);

    /* build the arcs; this may cause color splitting */
    subcolorcvec(v, cv, lp, rp);
}

/*
 * charclasscomplement - generate arcs for a complemented character class
 *
 * This is used for both atoms (\W and sibling escapes) and for elements
 * of bracket expressions.  In bracket expressions, it is the caller's
 * responsibility that there not be any open subcolors when this is called.
 */
pub(crate) unsafe fn charclasscomplement(
    v: *mut vars,
    cls: char_classes,
    lp: *mut state,
    rp: *mut state,
) {
    let cstate: *mut state;
    let cv: *mut cvec;

    /* make dummy state to hang temporary arcs on */
    cstate = newstate((*v).nfa);
    NOERR!(v);

    /* obtain possibly-cached cvec for char class */
    NOTE(v, REG_ULOCALE);
    cv = cclasscvec(v, cls, (*v).cflags & REG_ICASE);
    NOERR!(v);

    /* build arcs for char class; this may cause color splitting */
    subcolorcvec(v, cv, cstate, cstate);
    NOERR!(v);

    /* clean up any subcolors in the arc set */
    okcolors((*v).nfa, (*v).cm);
    NOERR!(v);

    /* now build output arcs for the complement of the char class */
    colorcomplement((*v).nfa, (*v).cm, PLAIN, cstate, lp, rp);
    NOERR!(v);

    /* clean up dummy state */
    dropstate((*v).nfa, cstate);
}

/*
 * scannum - scan a number
 */
pub(crate) unsafe fn scannum(v: *mut vars) -> c_int /* value, <= DUPMAX */ {
    let mut n: c_int = 0;

    while SEE(v, DIGIT) && n < DUPMAX {
        /*
         * int * 10 + chr is computed in unsigned int and converted back; n is
         * below DUPMAX and a DIGIT token's value is a digit's, so it does not
         * wrap.
         */
        n = ((n * 10) as chr + (*v).nextvalue) as c_int;
        NEXT(v);
    }
    if SEE(v, DIGIT) || n > DUPMAX {
        ERR(v, REG_BADBR);
        return 0;
    }
    n
}

/* #define SOME 2 */
const SOME: c_int = 2;
/* #define INF 3 */
const INF: c_int = 3;

/* #define PAIR(x, y) ((x)*4 + (y)) */
#[inline(always)]
const fn PAIR(x: c_int, y: c_int) -> c_int {
    x * 4 + y
}

/* #define REDUCE(x) ( ((x) == DUPINF) ? INF : (((x) > 1) ? SOME : (x)) ) */
#[inline(always)]
const fn REDUCE(x: c_int) -> c_int {
    if x == DUPINF {
        INF
    } else if x > 1 {
        SOME
    } else {
        x
    }
}

/*
 * repeat - replicate subNFA for quantifiers
 *
 * The sub-NFA strung from lp to rp is modified to represent m to n
 * repetitions of its initial contents.
 *
 * The duplication sequences used here are chosen carefully so that any
 * pointers starting out pointing into the subexpression end up pointing into
 * the last occurrence.  (Note that it may not be strung between the same
 * left and right end states, however!)  This used to be important for the
 * subRE tree, although the important bits are now handled by the in-line
 * code in parse(), and when this is called, it doesn't matter any more.
 */
pub(crate) unsafe fn repeat(v: *mut vars, lp: *mut state, rp: *mut state, m: c_int, n: c_int) {
    /* (SOME, INF, PAIR and REDUCE are just above) */
    let rm: c_int = REDUCE(m);
    let rn: c_int = REDUCE(n);
    let s: *mut state;
    let s2: *mut state;

    match PAIR(rm, rn) {
        x if x == PAIR(0, 0) => {
            /* empty string */
            delsub((*v).nfa, lp, rp);
            EMPTYARC(v, lp, rp);
        }
        x if x == PAIR(0, 1) => {
            /* do as x| */
            EMPTYARC(v, lp, rp);
        }
        x if x == PAIR(0, SOME) => {
            /* do as x{1,n}| */
            repeat(v, lp, rp, 1, n);
            NOERR!(v);
            EMPTYARC(v, lp, rp);
        }
        x if x == PAIR(0, INF) => {
            /* loop x around */
            s = newstate((*v).nfa);
            NOERR!(v);
            moveouts((*v).nfa, lp, s);
            moveins((*v).nfa, rp, s);
            EMPTYARC(v, lp, s);
            EMPTYARC(v, s, rp);
        }
        x if x == PAIR(1, 1) => { /* no action required */ }
        x if x == PAIR(1, SOME) => {
            /* do as x{0,n-1}x = (x{1,n-1}|)x */
            s = newstate((*v).nfa);
            NOERR!(v);
            moveouts((*v).nfa, lp, s);
            dupnfa((*v).nfa, s, rp, lp, s);
            NOERR!(v);
            repeat(v, lp, s, 1, n - 1);
            NOERR!(v);
            EMPTYARC(v, lp, s);
        }
        x if x == PAIR(1, INF) => {
            /* add loopback arc */
            s = newstate((*v).nfa);
            s2 = newstate((*v).nfa);
            NOERR!(v);
            moveouts((*v).nfa, lp, s);
            moveins((*v).nfa, rp, s2);
            EMPTYARC(v, lp, s);
            EMPTYARC(v, s2, rp);
            EMPTYARC(v, s2, s);
        }
        x if x == PAIR(SOME, SOME) => {
            /* do as x{m-1,n-1}x */
            s = newstate((*v).nfa);
            NOERR!(v);
            moveouts((*v).nfa, lp, s);
            dupnfa((*v).nfa, s, rp, lp, s);
            NOERR!(v);
            repeat(v, lp, s, m - 1, n - 1);
        }
        x if x == PAIR(SOME, INF) => {
            /* do as x{m-1,}x */
            s = newstate((*v).nfa);
            NOERR!(v);
            moveouts((*v).nfa, lp, s);
            dupnfa((*v).nfa, s, rp, lp, s);
            NOERR!(v);
            repeat(v, lp, s, m - 1, n);
        }
        _ => {
            ERR(v, REG_ASSERT);
        }
    }
}

/*
 * bracket - handle non-complemented bracket expression
 *
 * Also called from cbracket for complemented bracket expressions.
 */
pub(crate) unsafe fn bracket(v: *mut vars, lp: *mut state, rp: *mut state) {
    /*
     * We can't process complemented char classes (e.g. \W) immediately while
     * scanning the bracket expression, else color bookkeeping gets confused.
     * Instead, remember whether we saw any in have_cclassc[], and process
     * them at the end.
     */
    let mut have_cclassc: [bool; NUM_CCLASSES as usize] = [false; NUM_CCLASSES as usize]; /* uninitialized in the C */
    let mut any_cclassc: bool;
    let mut i: c_int;

    memset(
        have_cclassc.as_mut_ptr().cast(),
        false as c_int,
        size_of_val(&have_cclassc),
    );

    Assert!(SEE(v, b'[' as c_int));
    NEXT(v);
    while !SEE(v, b']' as c_int) && !SEE(v, EOS) {
        brackpart(v, lp, rp, have_cclassc.as_mut_ptr());
    }
    Assert!(SEE(v, b']' as c_int) || ISERR(v));

    /* close up open subcolors from the positive bracket elements */
    okcolors((*v).nfa, (*v).cm);
    NOERR!(v);

    /* now handle any complemented elements */
    any_cclassc = false;
    i = 0;
    while i < NUM_CCLASSES {
        if have_cclassc[i as usize] {
            charclasscomplement(v, i as char_classes, lp, rp);
            NOERR!(v);
            any_cclassc = true;
        }
        i += 1;
    }

    /*
     * If we had any complemented elements, see if we can optimize the bracket
     * into a rainbow.  Since a complemented element is the only way a WHITE
     * arc could get into the result, there's no point in checking otherwise.
     */
    if any_cclassc {
        optimizebracket(v, lp, rp);
    }
}

/*
 * cbracket - handle complemented bracket expression
 *
 * We do it by calling bracket() with dummy endpoints, and then complementing
 * the result.  The alternative would be to invoke rainbow(), and then delete
 * arcs as the b.e. is seen... but that gets messy, and is really quite
 * infeasible now that rainbow() just puts out one RAINBOW arc.
 */
pub(crate) unsafe fn cbracket(v: *mut vars, lp: *mut state, rp: *mut state) {
    let left: *mut state = newstate((*v).nfa);
    let right: *mut state = newstate((*v).nfa);

    NOERR!(v);
    bracket(v, left, right);

    /* in NLSTOP mode, ensure newline is not part of the result set */
    if ((*v).cflags & REG_NLSTOP) != 0 {
        newarc((*v).nfa, PLAIN, (*v).nlcolor, left, right);
    }
    NOERR!(v);

    Assert!((*lp).nouts == 0); /* all outarcs will be ours */

    /*
     * Easy part of complementing, and all there is to do since the MCCE code
     * was removed.  Note that the result of colorcomplement() cannot be a
     * rainbow, since we don't allow empty brackets; so there's no point in
     * calling optimizebracket() again.
     */
    colorcomplement((*v).nfa, (*v).cm, PLAIN, left, lp, rp);
    NOERR!(v);
    dropstate((*v).nfa, left);
    Assert!((*right).nins == 0);
    freestate((*v).nfa, right);
}

/*
 * brackpart - handle one item (or range) within a bracket expression
 */
pub(crate) unsafe fn brackpart(
    v: *mut vars,
    lp: *mut state,
    rp: *mut state,
    have_cclassc: *mut bool,
) {
    let startc: chr;
    let endc: chr;
    let cv: *mut cvec;
    let cls: char_classes;
    let mut startp: *const chr;
    let mut endp: *const chr;

    /* parse something, get rid of special cases, take shortcuts */
    match (*v).nexttype {
        RANGE => {
            /* a-b-c or other botch */
            ERR(v, REG_ERANGE);
            return;
        }
        PLAIN => {
            startc = (*v).nextvalue;
            NEXT(v);
            /* shortcut for ordinary chr (not range) */
            if !SEE(v, RANGE) {
                onechr(v, startc, lp, rp);
                return;
            }
            NOERR!(v);
        }
        COLLEL => {
            startp = (*v).now;
            endp = scanplain(v);
            INSIST(v, startp < endp, REG_ECOLLATE);
            NOERR!(v);
            startc = element(v, startp, endp);
            NOERR!(v);
        }
        ECLASS => {
            startp = (*v).now;
            endp = scanplain(v);
            INSIST(v, startp < endp, REG_ECOLLATE);
            NOERR!(v);
            startc = element(v, startp, endp);
            NOERR!(v);
            cv = eclass(v, startc, (*v).cflags & REG_ICASE);
            NOERR!(v);
            subcolorcvec(v, cv, lp, rp);
            return;
        }
        CCLASS => {
            startp = (*v).now;
            endp = scanplain(v);
            INSIST(v, startp < endp, REG_ECTYPE);
            NOERR!(v);
            cls = lookupcclass(v, startp, endp);
            NOERR!(v);
            charclass(v, cls, lp, rp);
            return;
        }
        CCLASSS => {
            charclass(v, (*v).nextvalue as char_classes, lp, rp);
            NEXT(v);
            return;
        }
        CCLASSC => {
            /* we cannot call charclasscomplement() immediately */
            *have_cclassc.add((*v).nextvalue as usize) = true;
            NEXT(v);
            return;
        }
        _ => {
            ERR(v, REG_ASSERT);
            return;
        }
    }

    if SEE(v, RANGE) {
        NEXT(v);
        match (*v).nexttype {
            PLAIN | RANGE => {
                endc = (*v).nextvalue;
                NEXT(v);
                NOERR!(v);
            }
            COLLEL => {
                startp = (*v).now;
                endp = scanplain(v);
                INSIST(v, startp < endp, REG_ECOLLATE);
                NOERR!(v);
                endc = element(v, startp, endp);
                NOERR!(v);
            }
            _ => {
                ERR(v, REG_ERANGE);
                return;
            }
        }
    } else {
        endc = startc;
    }

    /*
     * Ranges are unportable.  Actually, standard C does guarantee that digits
     * are contiguous, but making that an exception is just too complicated.
     */
    if startc != endc {
        NOTE(v, REG_UUNPORT);
    }
    cv = range(v, startc, endc, (*v).cflags & REG_ICASE);
    NOERR!(v);
    subcolorcvec(v, cv, lp, rp);
}

/*
 * scanplain - scan PLAIN contents of [. etc.
 *
 * Certain bits of trickery in regc_lex.c know that this code does not try
 * to look past the final bracket of the [. etc.
 */
pub(crate) unsafe fn scanplain(v: *mut vars) -> *const chr /* just after end of sequence */ {
    let mut endp: *const chr;

    Assert!(SEE(v, COLLEL) || SEE(v, ECLASS) || SEE(v, CCLASS));
    NEXT(v);

    endp = (*v).now;
    while SEE(v, PLAIN) {
        endp = (*v).now;
        NEXT(v);
    }

    Assert!(SEE(v, END) || ISERR(v));
    NEXT(v);

    endp
}

/*
 * onechr - fill in arcs for a plain character, and possible case complements
 * This is mostly a shortcut for efficient handling of the common case.
 */
pub(crate) unsafe fn onechr(v: *mut vars, c: chr, lp: *mut state, rp: *mut state) {
    if ((*v).cflags & REG_ICASE) == 0 {
        let mut lastsubcolor: color = COLORLESS as color;

        subcoloronechr(v, c, lp, rp, &raw mut lastsubcolor);
        return;
    }

    /* rats, need general case anyway... */
    subcolorcvec(v, allcases(v, c), lp, rp);
}

/*
 * optimizebracket - see if bracket expression can be converted to RAINBOW
 *
 * Cases such as "[\s\S]" can produce a set of arcs of all colors, which we
 * can replace by a single RAINBOW arc for efficiency.  (This might seem
 * like a silly way to write ".", but it's seemingly a common locution in
 * some other flavors of regex, so take the trouble to support it well.)
 */
pub(crate) unsafe fn optimizebracket(v: *mut vars, lp: *mut state, rp: *mut state) {
    let mut cd: *mut colordesc;
    let end: *mut colordesc = CDEND((*v).cm);
    let mut a: *mut arc;
    let mut israinbow: bool;

    /*
     * Scan lp's out-arcs and transiently mark the mentioned colors.  We
     * expect that all of lp's out-arcs are plain, non-RAINBOW arcs to rp.
     * (Note: there shouldn't be any pseudocolors yet, but check anyway.)
     */
    a = (*lp).outs;
    while !a.is_null() {
        Assert!((*a).type_ == PLAIN);
        Assert!((*a).co >= 0); /* i.e. not RAINBOW */
        Assert!((*a).to == rp);
        cd = (*(*v).cm).cd.offset((*a).co as isize);
        Assert!(UNUSEDCOLOR(cd) == 0 && ((*cd).flags & PSEUDO) == 0);
        (*cd).flags |= COLMARK;
        a = (*a).outchain;
    }

    /* Scan colors, clear transient marks, check for unmarked live colors */
    israinbow = true;
    cd = (*(*v).cm).cd;
    while cd < end {
        if ((*cd).flags & COLMARK) != 0 {
            (*cd).flags &= !COLMARK;
        } else if UNUSEDCOLOR(cd) == 0 && ((*cd).flags & PSEUDO) == 0 {
            israinbow = false;
        }
        cd = cd.add(1);
    }

    /* Can't do anything if not all colors have arcs */
    if !israinbow {
        return;
    }

    /* OK, drop existing arcs and replace with a rainbow */
    loop {
        a = (*lp).outs;
        if a.is_null() {
            break;
        }
        freearc((*v).nfa, a);
    }
    newarc((*v).nfa, PLAIN, RAINBOW as color, lp, rp);
}

/*
 * wordchrs - set up word-chr list for word-boundary stuff, if needed
 *
 * The list is kept as a bunch of circular arcs on an otherwise-unused state.
 *
 * Note that this must not be called while we have any open subcolors,
 * else construction of the list would confuse color bookkeeping.
 * Hence, we can't currently apply a similar optimization in
 * charclass[complement](), as those need to be usable within bracket
 * expressions.
 */
pub(crate) unsafe fn wordchrs(v: *mut vars) {
    let cstate: *mut state;
    let cv: *mut cvec;

    if !(*v).wordchrs.is_null() {
        return; /* done already */
    }

    /* make dummy state to hang the cache arcs on */
    cstate = newstate((*v).nfa);
    NOERR!(v);

    /* obtain possibly-cached cvec for \w characters */
    NOTE(v, REG_ULOCALE);
    cv = cclasscvec(v, CC_WORD, (*v).cflags & REG_ICASE);
    NOERR!(v);

    /* build the arcs; this may cause color splitting */
    subcolorcvec(v, cv, cstate, cstate);
    NOERR!(v);

    /* close new open subcolors to ensure the cache entry is self-contained */
    okcolors((*v).nfa, (*v).cm);
    NOERR!(v);

    /* success! save the cache pointer */
    (*v).wordchrs = cstate;
}

/*
 * processlacon - generate the NFA representation of a LACON
 *
 * In the general case this is just newlacon() + newarc(), but some cases
 * can be optimized.
 */
pub(crate) unsafe fn processlacon(
    v: *mut vars,
    begin: *mut state, /* start of parsed LACON sub-re */
    end: *mut state,   /* end of parsed LACON sub-re */
    latype: c_int,
    lp: *mut state, /* left state to hang it on */
    rp: *mut state, /* right state to hang it on */
) {
    let s1: *mut state;
    let n: c_int;

    /*
     * Check for lookaround RE consisting of a single plain color arc (or set
     * of arcs); this would typically be a simple chr or a bracket expression.
     */
    s1 = single_color_transition(begin, end);
    match latype {
        LATYPE_AHEAD_POS => {
            /* If lookahead RE is just colorset C, convert to AHEAD(C) */
            if !s1.is_null() {
                cloneouts((*v).nfa, s1, lp, rp, AHEAD);
                return;
            }
        }
        LATYPE_AHEAD_NEG => {
            /* If lookahead RE is just colorset C, convert to AHEAD(^C)|$ */
            if !s1.is_null() {
                colorcomplement((*v).nfa, (*v).cm, AHEAD, s1, lp, rp);
                newarc((*v).nfa, b'$' as c_int, 1, lp, rp);
                newarc((*v).nfa, b'$' as c_int, 0, lp, rp);
                return;
            }
        }
        LATYPE_BEHIND_POS => {
            /* If lookbehind RE is just colorset C, convert to BEHIND(C) */
            if !s1.is_null() {
                cloneouts((*v).nfa, s1, lp, rp, BEHIND);
                return;
            }
        }
        LATYPE_BEHIND_NEG => {
            /* If lookbehind RE is just colorset C, convert to BEHIND(^C)|^ */
            if !s1.is_null() {
                colorcomplement((*v).nfa, (*v).cm, BEHIND, s1, lp, rp);
                newarc((*v).nfa, b'^' as c_int, 1, lp, rp);
                newarc((*v).nfa, b'^' as c_int, 0, lp, rp);
                return;
            }
        }
        _ => {
            Assert!(NOTREACHED != 0);
        }
    }

    /* General case: we need a LACON subre and arc */
    n = newlacon(v, begin, end, latype);
    newarc((*v).nfa, LACON, n as color, lp, rp);
}

/*
 * subre - allocate a subre
 */
pub(crate) unsafe fn subre(
    v: *mut vars,
    op: c_int,
    flags: c_int,
    begin: *mut state,
    end: *mut state,
) -> *mut subre {
    let mut ret: *mut subre = (*v).treefree;

    /*
     * Checking for stack overflow here is sufficient to protect parse() and
     * its recursive subroutines.
     */
    if STACK_TOO_DEEP((*v).re) != 0 {
        ERR(v, REG_ETOOBIG);
        return null_mut();
    }

    if !ret.is_null() {
        (*v).treefree = (*ret).child;
    } else {
        ret = MALLOC(size_of::<subre>()) as *mut subre;
        if ret.is_null() {
            ERR(v, REG_ESPACE);
            return null_mut();
        }
        (*ret).chain = (*v).treechain;
        (*v).treechain = ret;
    }

    Assert!(!strchr(c"=b|.*(".as_ptr(), op).is_null());

    (*ret).op = op as c_char;
    (*ret).flags = flags as c_char;
    (*ret).latype = -1i32 as c_char;
    (*ret).id = 0; /* will be assigned later */
    (*ret).capno = 0;
    (*ret).backno = 0;
    (*ret).max = 1;
    (*ret).min = (*ret).max;
    (*ret).child = null_mut();
    (*ret).sibling = null_mut();
    (*ret).begin = begin;
    (*ret).end = end;
    ZAPCNFA(&raw mut (*ret).cnfa);

    ret
}

/*
 * freesubre - free a subRE subtree
 *
 * This frees child node(s) of the given subRE too,
 * but not its siblings.
 */
pub(crate) unsafe fn freesubre(v: *mut vars /* might be NULL */, sr: *mut subre) {
    if sr.is_null() {
        return;
    }

    if !(*sr).child.is_null() {
        freesubreandsiblings(v, (*sr).child);
    }

    freesrnode(v, sr);
}

/*
 * freesubreandsiblings - free a subRE subtree
 *
 * This frees child node(s) of the given subRE too,
 * as well as any following siblings.
 */
pub(crate) unsafe fn freesubreandsiblings(
    v: *mut vars, /* might be NULL */
    mut sr: *mut subre,
) {
    while !sr.is_null() {
        let next: *mut subre = (*sr).sibling;

        freesubre(v, sr);
        sr = next;
    }
}

/*
 * freesrnode - free one node in a subRE subtree
 */
pub(crate) unsafe fn freesrnode(v: *mut vars /* might be NULL */, sr: *mut subre) {
    if sr.is_null() {
        return;
    }

    if !NULLCNFA(&raw const (*sr).cnfa) {
        freecnfa(&raw mut (*sr).cnfa);
    }
    (*sr).flags = 0; /* in particular, not INUSE */
    (*sr).sibling = null_mut();
    (*sr).child = (*sr).sibling;
    (*sr).end = null_mut();
    (*sr).begin = (*sr).end;

    if !v.is_null() && !(*v).treechain.is_null() {
        /* we're still parsing, maybe we can reuse the subre */
        (*sr).child = (*v).treefree;
        (*v).treefree = sr;
    } else {
        FREE(sr);
    }
}

/*
 * removecaptures - remove unnecessary capture subREs
 *
 * If the caller said that it doesn't care about subexpression match data,
 * we may delete the "capture" markers on subREs that are not referenced
 * by any backrefs, and then simplify anything that's become non-messy.
 * Call this only if REG_NOSUB flag is set.
 */
pub(crate) unsafe fn removecaptures(v: *mut vars, t: *mut subre) {
    let mut t2: *mut subre;

    Assert!(!t.is_null());

    /*
     * If this isn't itself a backref target, clear capno and tentatively
     * clear CAP flag.
     */
    if ((*t).flags as c_int & BRUSE) == 0 {
        (*t).capno = 0;
        (*t).flags = ((*t).flags as c_int & !CAP) as c_char;
    }

    /* Now recurse to children */
    t2 = (*t).child;
    while !t2.is_null() {
        removecaptures(v, t2);
        /* Propagate child CAP flag back up, if it's still set */
        if ((*t2).flags as c_int & CAP) != 0 {
            (*t).flags = ((*t).flags as c_int | CAP) as c_char;
        }
        t2 = (*t2).sibling;
    }

    /*
     * If t now contains neither captures nor backrefs, there's no longer any
     * need to care where its sub-match boundaries are, so we can reduce it to
     * a simple DFA node.  (Note in particular that MIXED child greediness is
     * not a hindrance here, so we don't use the MESSY() macro.)
     */
    if ((*t).flags as c_int & (CAP | BACKR)) == 0 {
        if !(*t).child.is_null() {
            freesubreandsiblings(v, (*t).child);
        }
        (*t).child = null_mut();
        (*t).op = b'=' as c_char;
        (*t).flags = ((*t).flags as c_int & !MIXED) as c_char;
    }
}

/*
 * numst - number tree nodes (assigning "id" indexes)
 */
pub(crate) unsafe fn numst(
    t: *mut subre,
    start: c_int, /* starting point for subtree numbers */
) -> c_int /* next number */ {
    let mut i: c_int;
    let mut t2: *mut subre;

    Assert!(!t.is_null());

    i = start;
    (*t).id = i;
    i += 1;
    t2 = (*t).child;
    while !t2.is_null() {
        i = numst(t2, i);
        t2 = (*t2).sibling;
    }
    i
}

/*
 * markst - mark tree nodes as INUSE
 *
 * Note: this is a great deal more subtle than it looks.  During initial
 * parsing of a regex, all subres are linked into the treechain list;
 * discarded ones are also linked into the treefree list for possible reuse.
 * After we are done creating all subres required for a regex, we run markst()
 * then cleanst(), which results in discarding all subres not reachable from
 * v->tree.  We then clear v->treechain, indicating that subres must be found
 * by descending from v->tree.  This changes the behavior of freesubre(): it
 * will henceforth FREE() unwanted subres rather than sticking them into the
 * treefree list.  (Doing that any earlier would result in dangling links in
 * the treechain list.)  This all means that freev() will clean up correctly
 * if invoked before or after markst()+cleanst(); but it would not work if
 * called partway through this state conversion, so we mustn't error out
 * in or between these two functions.
 */
pub(crate) unsafe fn markst(t: *mut subre) {
    let mut t2: *mut subre;

    Assert!(!t.is_null());

    (*t).flags = ((*t).flags as c_int | INUSE) as c_char;
    t2 = (*t).child;
    while !t2.is_null() {
        markst(t2);
        t2 = (*t2).sibling;
    }
}

/*
 * cleanst - free any tree nodes not marked INUSE
 */
pub(crate) unsafe fn cleanst(v: *mut vars) {
    let mut t: *mut subre;
    let mut next: *mut subre;

    t = (*v).treechain;
    while !t.is_null() {
        next = (*t).chain;
        if ((*t).flags as c_int & INUSE) == 0 {
            FREE(t);
        }
        t = next;
    }
    (*v).treechain = null_mut();
    (*v).treefree = null_mut(); /* just on general principles */
}

/*
 * nfatree - turn a subRE subtree into a tree of compacted NFAs
 */
pub(crate) unsafe fn nfatree(
    v: *mut vars,
    t: *mut subre,
    f: *mut FILE, /* for debug output */
) -> c_long /* optimize results from top node */ {
    let mut t2: *mut subre;

    Assert!(!t.is_null() && !(*t).begin.is_null());

    t2 = (*t).child;
    while !t2.is_null() {
        let _ = nfatree(v, t2, f);
        t2 = (*t2).sibling;
    }

    nfanode(v, t, 0, f)
}

/*
 * nfanode - do one NFA for nfatree or lacons
 *
 * If converttosearch is true, apply makesearch() to the NFA.
 */
pub(crate) unsafe fn nfanode(
    v: *mut vars,
    t: *mut subre,
    converttosearch: c_int,
    f: *mut FILE, /* for debug output */
) -> c_long /* optimize results */ {
    let nfa: *mut nfa;
    let mut ret: c_long = 0;

    Assert!(!(*t).begin.is_null());

    #[cfg(REG_DEBUG)]
    {
        if !f.is_null() {
            let mut idbuf: [c_char; 50] = [0; 50]; /* uninitialized in the C */

            fprintf!(
                f,
                "\n\n\n========= TREE NODE %s ==========\n",
                stid(t, idbuf.as_mut_ptr(), size_of_val(&idbuf))
            );
        }
    }
    nfa = newnfa(v, (*v).cm, (*v).nfa);
    NOERRZ!(v);
    dupnfa(nfa, (*t).begin, (*t).end, (*nfa).init, (*nfa).final_);
    (*nfa).flags = (*(*v).nfa).flags;
    if !ISERR(v) {
        specialcolors(nfa);
    }
    if !ISERR(v) {
        ret = optimize(nfa, f);
    }
    if converttosearch != 0 && !ISERR(v) {
        makesearch(v, nfa);
    }
    if !ISERR(v) {
        compact(nfa, &raw mut (*t).cnfa);
    }

    freenfa(nfa);
    ret
}

/*
 * newlacon - allocate a lookaround-constraint subRE
 */
pub(crate) unsafe fn newlacon(
    v: *mut vars,
    begin: *mut state,
    end: *mut state,
    latype: c_int,
) -> c_int /* lacon number */ {
    let n: c_int;
    let newlacons: *mut subre;
    let sub: *mut subre;

    if (*v).nlacons == 0 {
        n = 1; /* skip 0th */
        newlacons = MALLOC(2 * size_of::<subre>()) as *mut subre;
    } else {
        n = (*v).nlacons;
        /* better use REALLOC_ARRAY here, as struct subre is big */
        newlacons = REALLOC_ARRAY::<subre>((*v).lacons, (n + 1) as Size);
    }
    if newlacons.is_null() {
        ERR(v, REG_ESPACE);
        return 0;
    }
    (*v).lacons = newlacons;
    (*v).nlacons = n + 1;
    sub = (*v).lacons.offset(n as isize);
    (*sub).begin = begin;
    (*sub).end = end;
    (*sub).latype = latype as c_char;
    ZAPCNFA(&raw mut (*sub).cnfa);
    n
}

/*
 * freelacons - free lookaround-constraint subRE vector
 */
pub(crate) unsafe fn freelacons(subs: *mut subre, n: c_int) {
    let mut sub: *mut subre;
    let mut i: c_int;

    Assert!(n > 0);
    sub = subs.add(1);
    i = n - 1;
    while i > 0 {
        /* no 0th */
        if !NULLCNFA(&raw const (*sub).cnfa) {
            freecnfa(&raw mut (*sub).cnfa);
        }
        sub = sub.add(1);
        i -= 1;
    }
    FREE(subs);
}

/*
 * rfree - free a whole RE (insides of regfree)
 */
/*
 * Static in the C, but called through the function pointer `free` of the
 * table `functions`, so it has the C ABI.
 */
pub(crate) unsafe extern "C" fn rfree(re: *mut regex_t) {
    let g: *mut guts;

    if re.is_null() || (*re).re_magic != REMAGIC {
        return;
    }

    (*re).re_magic = 0; /* invalidate RE */
    g = (*re).re_guts as *mut guts;
    (*re).re_guts = null_mut();
    (*re).re_fns = null_mut();
    if !g.is_null() {
        (*g).magic = 0;
        freecm(&raw mut (*g).cmap);
        if !(*g).tree.is_null() {
            freesubre(null_mut(), (*g).tree);
        }
        if !(*g).lacons.is_null() {
            freelacons((*g).lacons, (*g).nlacons);
        }
        if !NULLCNFA(&raw const (*g).search) {
            freecnfa(&raw mut (*g).search);
        }
        /* PERF: the DFAs pg_regexec() kept (keptdfa(), rege_dfa.rs) */
        for d in (*(g as *mut gutsx)).kept {
            if !d.is_null() {
                freedfa(d);
            }
        }
        /* PERF: and those of getsubdfa() and getladfa() (keptslot()) */
        for (arr, n) in [
            ((*(g as *mut gutsx)).ksub, (*g).ntree),
            ((*(g as *mut gutsx)).kla, (*g).nlacons),
        ] {
            if !arr.is_null() {
                for i in 0..n as usize {
                    if !(*arr.add(i)).is_null() {
                        freedfa(*arr.add(i));
                    }
                }
                FREE(arr as *mut c_void);
            }
        }
        FREE(g);
    }
}

/*
 * rstacktoodeep - check for stack getting dangerously deep
 *
 * Return nonzero to fail the operation with error code REG_ETOOBIG,
 * zero to keep going
 *
 * The current implementation is Postgres-specific.  If we ever get around
 * to splitting the regex code out as a standalone library, there will need
 * to be some API to let applications define a callback function for this.
 */
/*
 * Static in the C, but called through the function pointer
 * `stack_too_deep` of the table `functions`, so it has the C ABI.
 */
pub(crate) unsafe extern "C" fn rstacktoodeep() -> c_int {
    stack_is_too_deep() as c_int
}

/*
 * dump - dump an RE in human-readable form
 */
#[cfg(REG_DEBUG)]
pub(crate) unsafe fn dump(re: *mut regex_t, f: *mut FILE) {
    let g: *mut guts;
    let mut i: c_int;

    if (*re).re_magic != REMAGIC {
        fprintf!(
            f,
            "bad magic number (0x%x not 0x%x)\n",
            (*re).re_magic as c_uint,
            REMAGIC as c_uint
        );
    }
    if (*re).re_guts.is_null() {
        fprintf!(f, "NULL guts!!!\n");
        return;
    }
    g = (*re).re_guts as *mut guts;
    if (*g).magic != GUTSMAGIC {
        fprintf!(
            f,
            "bad guts magic number (0x%x not 0x%x)\n",
            (*g).magic as c_uint,
            GUTSMAGIC as c_uint
        );
    }

    fprintf!(f, "\n\n\n========= DUMP ==========\n");
    fprintf!(
        f,
        "nsub %d, info 0%lo, csize %d, ntree %d\n",
        (*re).re_nsub as c_int,
        (*re).re_info as c_ulong,
        (*re).re_csize,
        (*g).ntree
    );

    dumpcolors(&raw mut (*g).cmap, f);
    if !NULLCNFA(&raw const (*g).search) {
        fprintf!(f, "\nsearch:\n");
        dumpcnfa(&raw mut (*g).search, f);
    }
    i = 1;
    while i < (*g).nlacons {
        let lasub: *mut subre = (*g).lacons.offset(i as isize);
        let latype: *const c_char;

        match (*lasub).latype as c_int {
            LATYPE_AHEAD_POS => {
                latype = c"positive lookahead".as_ptr();
            }
            LATYPE_AHEAD_NEG => {
                latype = c"negative lookahead".as_ptr();
            }
            LATYPE_BEHIND_POS => {
                latype = c"positive lookbehind".as_ptr();
            }
            LATYPE_BEHIND_NEG => {
                latype = c"negative lookbehind".as_ptr();
            }
            _ => {
                latype = c"???".as_ptr();
            }
        }
        fprintf!(f, "\nla%d (%s):\n", i, latype);
        dumpcnfa(&raw mut (*lasub).cnfa, f);
        i += 1;
    }
    fprintf!(f, "\n");
    dumpst((*g).tree, f, 0);
}

/*
 * dumpst - dump a subRE tree
 */
#[cfg(REG_DEBUG)]
pub(crate) unsafe fn dumpst(
    t: *mut subre,
    f: *mut FILE,
    nfapresent: c_int, /* is the original NFA still around? */
) {
    if t.is_null() {
        fprintf!(f, "null tree\n");
    } else {
        stdump(t, f, nfapresent);
    }
    fflush(f);
}

/*
 * stdump - recursive guts of dumpst
 */
#[cfg(REG_DEBUG)]
pub(crate) unsafe fn stdump(
    t: *mut subre,
    f: *mut FILE,
    nfapresent: c_int, /* is the original NFA still around? */
) {
    let mut idbuf: [c_char; 50] = [0; 50]; /* uninitialized in the C */
    let mut t2: *mut subre;

    fprintf!(
        f,
        "%s. `%c'",
        stid(t, idbuf.as_mut_ptr(), size_of_val(&idbuf)),
        (*t).op as c_int
    );
    if ((*t).flags as c_int & LONGER) != 0 {
        fprintf!(f, " longest");
    }
    if ((*t).flags as c_int & SHORTER) != 0 {
        fprintf!(f, " shortest");
    }
    if ((*t).flags as c_int & MIXED) != 0 {
        fprintf!(f, " hasmixed");
    }
    if ((*t).flags as c_int & CAP) != 0 {
        fprintf!(f, " hascapture");
    }
    if ((*t).flags as c_int & BACKR) != 0 {
        fprintf!(f, " hasbackref");
    }
    if ((*t).flags as c_int & BRUSE) != 0 {
        fprintf!(f, " isreferenced");
    }
    if ((*t).flags as c_int & INUSE) == 0 {
        fprintf!(f, " UNUSED");
    }
    if (*t).latype != -1i32 as c_char {
        fprintf!(f, " latype(%d)", (*t).latype as c_int);
    }
    if (*t).capno != 0 {
        fprintf!(f, " capture(%d)", (*t).capno);
    }
    if (*t).backno != 0 {
        fprintf!(f, " backref(%d)", (*t).backno);
    }
    if (*t).min != 1 || (*t).max != 1 {
        fprintf!(f, " {%d,", (*t).min as c_int);
        if (*t).max as c_int != DUPINF {
            fprintf!(f, "%d", (*t).max as c_int);
        }
        fprintf!(f, "}");
    }
    if nfapresent != 0 {
        fprintf!(
            f,
            " %ld-%ld",
            (*(*t).begin).no as c_long,
            (*(*t).end).no as c_long
        );
    }
    if !(*t).child.is_null() {
        fprintf!(
            f,
            " C:%s",
            stid((*t).child, idbuf.as_mut_ptr(), size_of_val(&idbuf))
        );
    }
    /* printing second child isn't necessary, but it is often helpful */
    if !(*t).child.is_null() && !(*(*t).child).sibling.is_null() {
        fprintf!(
            f,
            " C2:%s",
            stid(
                (*(*t).child).sibling,
                idbuf.as_mut_ptr(),
                size_of_val(&idbuf)
            )
        );
    }
    if !(*t).sibling.is_null() {
        fprintf!(
            f,
            " S:%s",
            stid((*t).sibling, idbuf.as_mut_ptr(), size_of_val(&idbuf))
        );
    }
    if !NULLCNFA(&raw const (*t).cnfa) {
        fprintf!(f, "\n");
        dumpcnfa(&raw mut (*t).cnfa, f);
    }
    fprintf!(f, "\n");
    t2 = (*t).child;
    while !t2.is_null() {
        stdump(t2, f, nfapresent);
        t2 = (*t2).sibling;
    }
}

/*
 * stid - identify a subtree node for dumping
 */
#[cfg(REG_DEBUG)]
pub(crate) unsafe fn stid(t: *mut subre, buf: *mut c_char, bufsize: usize) -> *const c_char /* points to buf or constant string */
{
    /* big enough for hex int or decimal t->id? */
    if bufsize < size_of::<*mut c_void>() * 2 + 3 || bufsize < size_of::<c_int>() * 3 + 1 {
        return c"unable".as_ptr();
    }
    if (*t).id != 0 {
        sprintf!(buf, "%d", (*t).id);
    } else {
        sprintf!(buf, "%p", t);
    }
    buf
}
