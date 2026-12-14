/*
 * re_*exec and friends - match REs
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
 * src/backend/regex/regexec.rs
 *
 * Ported from regexec.c.
 *
 * Port notes.
 *
 * regexec.c ends with #include "rege_dfa.c", so the two files are one
 * translation unit.  Here each is a module of this crate: regexec.rs and
 * rege_dfa.rs.  The C's static functions are pub(crate) functions with the
 * Rust ABI, in the module of the file that defines them; each module
 * imports what it uses from the other.  The definitions regexec.c makes for
 * the whole unit (struct arcp, sset, dfa, smalldfa, the matcher's struct
 * vars, the constants and the error macros) are pub(crate) items of this
 * module.  bindgen emits `vars` (the compiler's struct of that name, which
 * regguts.h only declares) as an opaque type; the definition below shadows
 * it within this crate's two matcher modules.
 *
 * The per-unit macros:
 * - `HASH(bv, nw)`: hash_bv(bv: *mut c_uint, nw: c_int) -> c_uint (the
 *   name HASH is kept; it calls rege_dfa's hash() as the macro does).
 * - `HIT(h, bv, ss, nw)`: HIT(h: c_uint, bv: *mut c_uint, ss: *mut sset,
 *   nw: c_int) -> bool.
 * - `VISERR(vv)`: VISERR(vv: *mut vars) -> bool.
 * - `ISERR()`: ISERR(v: *mut vars) -> bool; the macro reads the caller's
 *   local `v`, the function takes it as its argument.
 * - `VERR(vv, e)`: VERR(vv: *mut vars, e: c_int) -> c_int, the value of the
 *   assignment.
 * - `ERR(e)`: ERR(v: *mut vars, e: c_int) -> c_int.
 * - `NOERR()`, which returns v->err from the caller: the crate-local macro
 *   `NOERR!(v)`, expanding to `if ISERR(v) { return (*v).err; }`.  It is
 *   used only in functions returning int, as in the C.
 * - `OFF(p)`: OFF(v: *mut vars, p: *const chr) -> isize (ptrdiff_t).
 * - `LOFF(p)`: LOFF(v: *mut vars, p: *const chr) -> c_long.
 * - `FDEBUG(arglist)` and `MDEBUG(arglist)` (regguts.h; they read the
 *   caller's `v`): the crate-local macros `FDEBUG!(v, "format", args...)`
 *   and `MDEBUG!(v, "format", args...)`, empty unless the cfg REG_DEBUG is
 *   set, as the C ones are empty unless REG_DEBUG is defined.
 * The C library's lower-case assert() is regcustom.h's Assert(): Assert!.
 *
 * LOCALMAT and LOCALDFAS are #defined inside pg_regexec(); they are module
 * constants here.
 */

use core::ffi::*;
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::*;

use crate::rege_dfa::{
    hash, keptdfa, keptdfa_in, keptslot, longest, newdfa, releasedfa, releasekept, shortest,
};

pg_check_decl!(pg_regexec(_, _, _, _, _, _, _, _));

/* lazy-DFA representation */
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct arcp {
    /* "pointer" to an outarc */
    pub(crate) ss: *mut sset,
    pub(crate) co: color,
}

#[repr(C)]
pub(crate) struct sset {
    /* state set */
    pub(crate) states: *mut c_uint, /* pointer to bitvector */
    pub(crate) hash: c_uint,        /* hash of bitvector */
    pub(crate) flags: c_int,
    pub(crate) ins: arcp,            /* chain of inarcs pointing here */
    pub(crate) lastseen: *mut chr,   /* last entered on arrival here */
    pub(crate) outs: *mut *mut sset, /* outarc vector indexed by color */
    pub(crate) inchain: *mut arcp,   /* chain-pointer vector for outarcs */
    /*
     * PERF: two fields 19.0 does not have, both about colours below 64 and
     * both valid while the state set's states are (getvacant() clears them).
     * selfloop: bit co is set while outs[co] is this state set (a self-loop),
     * which lets the scanning loops of shortest() and longest() step over a
     * run of such characters without loading outs[co] for each.  dead: bit co
     * is set once miss() found that colour co leads to no state at all;
     * 19.0 caches no transition for that and recomputes it in every miss(),
     * which returns NULL again: the result depends only on the states and
     * the colour (no lookaround constraint is consulted before it).
     */
    pub(crate) selfloop: u64,
    pub(crate) dead: u64,
}

/* #define  HASH(bv, nw)	 (((nw) == 1) ? *(bv) : hash(bv, nw)) */
#[inline(always)]
pub(crate) unsafe fn HASH(bv: *mut c_uint, nw: c_int) -> c_uint {
    if nw == 1 { *bv } else { hash(bv, nw) }
}

/*
 * #define  HIT(h,bv,ss,nw) ((ss)->hash == (h) && ((nw) == 1 || \
 *		memcmp(VS(bv), VS((ss)->states), (nw)*sizeof(unsigned)) == 0))
 */
#[inline(always)]
pub(crate) unsafe fn HIT(h: c_uint, bv: *mut c_uint, ss: *mut sset, nw: c_int) -> bool {
    (*ss).hash == h
        && (nw == 1
            || libc::memcmp(
                VS(bv),
                VS((*ss).states),
                (nw as usize).wrapping_mul(size_of::<c_uint>()),
            ) == 0)
}

pub(crate) const STARTER: c_int = 0o1; /* the initial state set */
pub(crate) const POSTSTATE: c_int = 0o2; /* includes the goal state */
pub(crate) const LOCKED: c_int = 0o4; /* locked in cache */
pub(crate) const NOPROGRESS: c_int = 0o10; /* zero-progress state set */

#[repr(C)]
pub(crate) struct dfa {
    pub(crate) nssets: c_int,            /* size of cache */
    pub(crate) nssused: c_int,           /* how many entries occupied yet */
    pub(crate) nstates: c_int,           /* number of states */
    pub(crate) ncolors: c_int,           /* length of outarc and inchain vectors */
    pub(crate) wordsper: c_int,          /* length of state-set bitvectors */
    pub(crate) ssets: *mut sset,         /* state-set cache */
    pub(crate) statesarea: *mut c_uint,  /* bitvector storage */
    pub(crate) work: *mut c_uint,        /* pointer to work area within statesarea */
    pub(crate) outsarea: *mut *mut sset, /* outarc-vector storage */
    pub(crate) incarea: *mut arcp,       /* inchain storage */
    pub(crate) cnfa: *mut cnfa,
    pub(crate) cm: *mut colormap,
    pub(crate) lastpost: *mut chr, /* location of last cache-flushed success */
    pub(crate) lastnopr: *mut chr, /* location of last cache-flushed NOPROGRESS */
    pub(crate) search: *mut sset,  /* replacement-search-pointer memory */
    pub(crate) backno: c_int,      /* if DFA for a backref, subno it refers to */
    pub(crate) backmin: c_short,   /* min repetitions for backref */
    pub(crate) backmax: c_short,   /* max repetitions for backref */
    pub(crate) ismalloced: bool,   /* should this struct dfa be freed? */
    pub(crate) arraysmalloced: bool, /* should its subsidiary arrays be freed? */
}

pub(crate) const WORK: c_int = 1; /* number of work bitvectors needed */

/* setup for non-malloc allocation for small cases */
pub(crate) const FEWSTATES: c_int = 20; /* must be less than UBITS */
pub(crate) const FEWCOLORS: c_int = 15;
#[repr(C)]
pub(crate) struct smalldfa {
    pub(crate) dfa: dfa, /* must be first */
    pub(crate) ssets: [sset; (FEWSTATES * 2) as usize],
    pub(crate) statesarea: [c_uint; (FEWSTATES * 2 + WORK) as usize],
    pub(crate) outsarea: [*mut sset; (FEWSTATES * 2 * FEWCOLORS) as usize],
    pub(crate) incarea: [arcp; (FEWSTATES * 2 * FEWCOLORS) as usize],
}

pub(crate) const DOMALLOC: *mut smalldfa = null_mut(); /* force malloc */

/*
 * PERF: 19.0 builds the search DFA and the main DFA of find() and cfind()
 * afresh in every pg_regexec() call, so that each call starts with an empty
 * state-set cache and goes through miss() for every transition it takes.
 * Here the compiled regex keeps those two DFAs between calls (keptdfa() in
 * rege_dfa.rs), in a struct that pg_regcomp() allocates in place of struct
 * guts: the guts, followed by the two kept DFAs.  The cache is transparent
 * to the result: 19.0 itself reuses one DFA for every starting point that
 * find() tries, relying on initialize() to forget where each cached state
 * set was last seen.  Only regcomp.rs allocates guts; rfree() frees the kept
 * DFAs.
 */
pub(crate) const KEPT_SEARCH: usize = 0; /* DFA of guts->search */
pub(crate) const KEPT_TREE: usize = 1; /* DFA of guts->tree->cnfa */
#[repr(C)]
pub(crate) struct gutsx {
    pub(crate) g: guts, /* must be first */
    pub(crate) kept: [*mut dfa; 2],
    /*
     * PERF: the DFAs getsubdfa() (ksub, by tree node id) and getladfa() (kla,
     * by lookaround constraint number) keep between calls, arrays allocated
     * on first use (keptslot(), rege_dfa.rs); kbytes is what all kept DFAs
     * and these arrays take, at most 128 kB (KEPT_TOTAL_MAX).
     */
    pub(crate) ksub: *mut *mut dfa,
    pub(crate) kla: *mut *mut dfa,
    pub(crate) kbytes: usize,
}

/* internal variables, bundled for easy passing around */
#[repr(C)]
pub(crate) struct vars {
    pub(crate) re: *mut regex_t,
    pub(crate) g: *mut guts,
    pub(crate) eflags: c_int, /* copies of arguments */
    pub(crate) nmatch: usize,
    pub(crate) pmatch: *mut regmatch_t,
    pub(crate) details: *mut rm_detail_t,
    pub(crate) start: *mut chr,           /* start of string */
    pub(crate) search_start: *mut chr,    /* search start of string */
    pub(crate) stop: *mut chr,            /* just past end of string */
    pub(crate) err: c_int,                /* error code if any (0 none) */
    pub(crate) subdfas: *mut *mut dfa,    /* per-tree-subre DFAs */
    pub(crate) ladfas: *mut *mut dfa,     /* per-lacon-subre DFAs */
    pub(crate) lblastcss: *mut *mut sset, /* per-lacon-subre lookbehind restart data */
    pub(crate) lblastcp: *mut *mut chr,   /* per-lacon-subre lookbehind restart data */
    pub(crate) dfa1: smalldfa,
    pub(crate) dfa2: smalldfa,
}

/* #define VISERR(vv)	((vv)->err != 0)	/* have we seen an error yet? */ */
#[inline(always)]
pub(crate) unsafe fn VISERR(vv: *mut vars) -> bool {
    (*vv).err != 0
}

/* #define ISERR() VISERR(v) */
#[inline(always)]
pub(crate) unsafe fn ISERR(v: *mut vars) -> bool {
    VISERR(v)
}

/* #define VERR(vv,e)	((vv)->err = ((vv)->err ? (vv)->err : (e))) */
#[inline(always)]
pub(crate) unsafe fn VERR(vv: *mut vars, e: c_int) -> c_int {
    (*vv).err = if (*vv).err != 0 { (*vv).err } else { e };
    (*vv).err
}

/* #define ERR(e)	VERR(v, e)		/* record an error */ */
#[inline(always)]
pub(crate) unsafe fn ERR(v: *mut vars, e: c_int) -> c_int {
    VERR(v, e)
}

/* #define NOERR() {if (ISERR()) return v->err;}	/* if error seen, return it */ */
macro_rules! NOERR {
    ($v:expr) => {
        if $crate::regexec::ISERR($v) {
            return (*$v).err;
        }
    };
}

/* #define OFF(p)	((p) - v->start) */
#[inline(always)]
pub(crate) unsafe fn OFF(v: *mut vars, p: *const chr) -> isize {
    p.offset_from((*v).start)
}

/* #define LOFF(p) ((long)OFF(p)) */
#[inline(always)]
#[cfg_attr(not(REG_DEBUG), allow(dead_code))] /* used only by MDEBUG */
pub(crate) unsafe fn LOFF(v: *mut vars, p: *const chr) -> c_long {
    OFF(v, p) as c_long
}

/* regguts.h: #define FDEBUG(arglist) { if (v->eflags&REG_FTRACE) printf arglist; } */
macro_rules! FDEBUG {
    ($v:expr, $($args:tt)+) => {
        #[cfg(REG_DEBUG)]
        {
            if (*$v).eflags & REG_FTRACE != 0 {
                pg_sys::printf!($($args)+);
            }
        }
    };
}
pub(crate) use FDEBUG;

/* regguts.h: #define MDEBUG(arglist) { if (v->eflags&REG_MTRACE) printf arglist; } */
macro_rules! MDEBUG {
    ($v:expr, $($args:tt)+) => {
        #[cfg(REG_DEBUG)]
        {
            if (*$v).eflags & REG_MTRACE != 0 {
                pg_sys::printf!($($args)+);
            }
        }
    };
}

/*
 * forward declarations
 */
/* (all in Rust are below, or in rege_dfa.rs) */

pub(crate) const LOCALMAT: c_int = 20;
pub(crate) const LOCALDFAS: c_int = 40;

/*
 * pg_regexec - match regular expression
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_regexec(
    re: *mut regex_t,
    string: *const chr,
    len: usize,
    search_start: usize,
    details: *mut rm_detail_t,
    mut nmatch: usize,
    pmatch: *mut regmatch_t,
    flags: c_int,
) -> c_int {
    let mut var: MaybeUninit<vars> = MaybeUninit::uninit();
    let v: *mut vars = var.as_mut_ptr();
    let st: c_int;
    let mut n: usize;
    let mut i: usize;
    let backref: c_int;

    /* #define  LOCALMAT	 20 */
    let mut mat: MaybeUninit<[regmatch_t; LOCALMAT as usize]> = MaybeUninit::uninit();
    let mat: *mut regmatch_t = mat.as_mut_ptr() as *mut regmatch_t;

    /* #define  LOCALDFAS	 40 */
    let mut subdfas: MaybeUninit<[*mut dfa; LOCALDFAS as usize]> = MaybeUninit::uninit();
    let subdfas: *mut *mut dfa = subdfas.as_mut_ptr() as *mut *mut dfa;

    /*
     * PERF: 19.0 MALLOCs the three per-lookaround arrays below in every
     * call; up to LOCALDFAS lookaround constraints they are on the stack,
     * as subdfas is.  Their contents are set up the same way either way.
     */
    let mut ladfas: MaybeUninit<[*mut dfa; LOCALDFAS as usize]> = MaybeUninit::uninit();
    let ladfas: *mut *mut dfa = ladfas.as_mut_ptr() as *mut *mut dfa;
    let mut lblastcss: MaybeUninit<[*mut sset; LOCALDFAS as usize]> = MaybeUninit::uninit();
    let lblastcss: *mut *mut sset = lblastcss.as_mut_ptr() as *mut *mut sset;
    let mut lblastcp: MaybeUninit<[*mut chr; LOCALDFAS as usize]> = MaybeUninit::uninit();
    let lblastcp: *mut *mut chr = lblastcp.as_mut_ptr() as *mut *mut chr;

    /* sanity checks */
    if re.is_null() || string.is_null() || (*re).re_magic != REMAGIC {
        return REG_INVARG;
    }
    /* int against size_t: compared in size_t */
    if (*re).re_csize as usize != size_of::<chr>() {
        return REG_MIXED;
    }
    if search_start > len {
        return REG_NOMATCH;
    }

    /* Initialize locale-dependent support */
    pg_set_regex_collation((*re).re_collation);

    /* setup */
    (*v).re = re;
    (*v).g = (*re).re_guts as *mut guts;
    if ((*(*v).g).cflags & REG_EXPECT) != 0 && details.is_null() {
        return REG_INVARG;
    }
    if (*(*v).g).info & REG_UIMPOSSIBLE as c_long != 0 {
        return REG_NOMATCH;
    }
    backref = if (*(*v).g).info & REG_UBACKREF as c_long != 0 {
        1
    } else {
        0
    };
    (*v).eflags = flags;
    if backref != 0 && nmatch <= (*(*v).g).nsub {
        /* need larger work area */
        (*v).nmatch = (*(*v).g).nsub.wrapping_add(1);
        if (*v).nmatch <= LOCALMAT as usize {
            (*v).pmatch = mat;
        } else {
            (*v).pmatch = MALLOC_ARRAY::<regmatch_t>((*v).nmatch);
        }
        if (*v).pmatch.is_null() {
            return REG_ESPACE;
        }
        zapallsubs((*v).pmatch, (*v).nmatch);
    } else {
        /* we can store results directly in caller's array */
        (*v).pmatch = pmatch;
        /* ensure any extra entries in caller's array are filled with -1 */
        if nmatch > 0 {
            zapallsubs(pmatch, nmatch);
        }
        /* then forget about extra entries, to avoid useless work in find() */
        if nmatch > (*(*v).g).nsub.wrapping_add(1) {
            nmatch = (*(*v).g).nsub.wrapping_add(1);
        }
        (*v).nmatch = nmatch;
    }
    (*v).details = details;
    (*v).start = string as *mut chr;
    (*v).search_start = (string as *mut chr).add(search_start);
    (*v).stop = (string as *mut chr).add(len);
    (*v).err = 0;
    (*v).subdfas = null_mut();
    (*v).ladfas = null_mut();
    (*v).lblastcss = null_mut();
    (*v).lblastcp = null_mut();
    /* below this point, "goto cleanup" will behave sanely */

    /* "goto cleanup" is "break 'cleanup" with st set */
    'cleanup: {
        Assert!((*(*v).g).ntree >= 0);
        n = (*(*v).g).ntree as usize;
        if n <= LOCALDFAS as usize {
            (*v).subdfas = subdfas;
        } else {
            /* ntree is surely less than the number of states, so this is safe: */
            (*v).subdfas = MALLOC(n.wrapping_mul(size_of::<*mut dfa>())) as *mut *mut dfa;
            if (*v).subdfas.is_null() {
                st = REG_ESPACE;
                break 'cleanup;
            }
        }
        i = 0;
        while i < n {
            *(*v).subdfas.add(i) = null_mut();
            i += 1;
        }

        Assert!((*(*v).g).nlacons >= 0);
        n = (*(*v).g).nlacons as usize;
        if n > 0 {
            /* nlacons is surely less than the number of arcs, so this is safe: */
            (*v).ladfas = if n <= LOCALDFAS as usize {
                ladfas
            } else {
                MALLOC(n.wrapping_mul(size_of::<*mut dfa>())) as *mut *mut dfa
            };
            if (*v).ladfas.is_null() {
                st = REG_ESPACE;
                break 'cleanup;
            }
            i = 0;
            while i < n {
                *(*v).ladfas.add(i) = null_mut();
                i += 1;
            }
            if n <= LOCALDFAS as usize {
                (*v).lblastcss = lblastcss;
                (*v).lblastcp = lblastcp;
            } else {
                (*v).lblastcss = MALLOC(n.wrapping_mul(size_of::<*mut sset>())) as *mut *mut sset;
                (*v).lblastcp = MALLOC(n.wrapping_mul(size_of::<*mut chr>())) as *mut *mut chr;
            }
            if (*v).lblastcss.is_null() || (*v).lblastcp.is_null() {
                st = REG_ESPACE;
                break 'cleanup;
            }
            i = 0;
            while i < n {
                *(*v).lblastcss.add(i) = null_mut();
                *(*v).lblastcp.add(i) = null_mut();
                i += 1;
            }
        }

        /* do it */
        Assert!(!(*(*v).g).tree.is_null());
        if backref != 0 {
            st = cfind(v, &raw mut (*(*(*v).g).tree).cnfa, &raw mut (*(*v).g).cmap);
        } else {
            st = find(v, &raw mut (*(*(*v).g).tree).cnfa, &raw mut (*(*v).g).cmap);
        }

        /* on success, ensure caller's match vector is filled correctly */
        if st == REG_OKAY && nmatch > 0 {
            if (*v).pmatch != pmatch {
                /* copy portion of match vector over from (larger) work area */
                Assert!(nmatch <= (*v).nmatch);
                libc::memcpy(
                    VS(pmatch),
                    VS((*v).pmatch),
                    nmatch.wrapping_mul(size_of::<regmatch_t>()),
                );
            }
            if (*(*v).g).cflags & REG_NOSUB != 0 {
                /* don't expose possibly-partial sub-match results to caller */
                zapallsubs(pmatch, nmatch);
            }
        }
    }

    /* clean up */
    /* cleanup: */
    if (*v).pmatch != pmatch && (*v).pmatch != mat {
        FREE((*v).pmatch);
    }
    /*
     * PERF: 19.0 frees every DFA getsubdfa() and getladfa() made; one the
     * regex keeps (gutsx.ksub, gutsx.kla) stays unless this call failed.
     */
    let failed: bool = st != REG_OKAY && st != REG_NOMATCH;
    if !(*v).subdfas.is_null() {
        let ks: *mut *mut dfa = (*((*v).g as *mut gutsx)).ksub;
        n = (*(*v).g).ntree as usize;
        i = 0;
        while i < n {
            if !(*(*v).subdfas.add(i)).is_null() {
                let slot = if ks.is_null() { null_mut() } else { ks.add(i) };
                releasekept(v, slot, *(*v).subdfas.add(i), failed);
            }
            i += 1;
        }
        if (*v).subdfas != subdfas {
            FREE((*v).subdfas);
        }
    }
    if !(*v).ladfas.is_null() {
        let kl: *mut *mut dfa = (*((*v).g as *mut gutsx)).kla;
        n = (*(*v).g).nlacons as usize;
        i = 0;
        while i < n {
            if !(*(*v).ladfas.add(i)).is_null() {
                let slot = if kl.is_null() { null_mut() } else { kl.add(i) };
                releasekept(v, slot, *(*v).ladfas.add(i), failed);
            }
            i += 1;
        }
        if (*v).ladfas != ladfas {
            FREE((*v).ladfas);
        }
    }
    if !(*v).lblastcss.is_null() && (*v).lblastcss != lblastcss {
        FREE((*v).lblastcss);
    }
    if !(*v).lblastcp.is_null() && (*v).lblastcp != lblastcp {
        FREE((*v).lblastcp);
    }

    #[cfg(REG_DEBUG)]
    {
        if (*v).eflags & (REG_FTRACE | REG_MTRACE) != 0 {
            libc::fflush(libc::stdout);
        }
    }

    st
}

/*
 * getsubdfa - create or re-fetch the DFA for a tree subre node
 *
 * We only need to create the DFA once per overall regex execution.
 * The DFA will be freed by the cleanup step in pg_regexec().
 */
pub(crate) unsafe fn getsubdfa(v: *mut vars, t: *mut subre) -> *mut dfa {
    let mut d: *mut dfa = *(*v).subdfas.offset((*t).id as isize);

    if d.is_null() {
        /*
         * PERF: 19.0 calls newdfa() here once per execution; the DFA is kept
         * with the compiled regex between executions where it can be
         * (keptslot(), keptdfa_in(), rege_dfa.rs: the same reasoning as for
         * find()'s DFAs), and its backref fields are set again below.
         */
        let slot: *mut *mut dfa = keptslot(v, false, (*t).id);
        d = if slot.is_null() {
            newdfa(v, &raw mut (*t).cnfa, &raw mut (*(*v).g).cmap, DOMALLOC)
        } else {
            keptdfa_in(
                v,
                slot,
                &raw mut (*t).cnfa,
                &raw mut (*(*v).g).cmap,
                DOMALLOC,
            )
        };
        if d.is_null() {
            return null_mut();
        }
        /* set up additional info if this is a backref node */
        if (*t).op == b'b' as c_char {
            (*d).backno = (*t).backno;
            (*d).backmin = (*t).min;
            (*d).backmax = (*t).max;
        }
        *(*v).subdfas.offset((*t).id as isize) = d;
    }
    d
}

/*
 * getladfa - create or re-fetch the DFA for a LACON subre node
 *
 * Same as above, but for LACONs.
 */
pub(crate) unsafe fn getladfa(v: *mut vars, n: c_int) -> *mut dfa {
    Assert!(n > 0 && n < (*(*v).g).nlacons && !(*(*v).g).lacons.is_null());

    if (*(*v).ladfas.offset(n as isize)).is_null() {
        let sub: *mut subre = (*(*v).g).lacons.offset(n as isize);

        /* PERF: kept between executions, as in getsubdfa() */
        let slot: *mut *mut dfa = keptslot(v, true, n);
        *(*v).ladfas.offset(n as isize) = if slot.is_null() {
            newdfa(v, &raw mut (*sub).cnfa, &raw mut (*(*v).g).cmap, DOMALLOC)
        } else {
            keptdfa_in(
                v,
                slot,
                &raw mut (*sub).cnfa,
                &raw mut (*(*v).g).cmap,
                DOMALLOC,
            )
        };
        /* a LACON can't contain a backref, so nothing else to do */
    }
    *(*v).ladfas.offset(n as isize)
}

/*
 * find - find a match for the main NFA (no-complications case)
 */
pub(crate) unsafe fn find(v: *mut vars, cnfa: *mut cnfa, cm: *mut colormap) -> c_int {
    let s: *mut dfa;
    let d: *mut dfa;
    let mut begin: *mut chr;
    let mut end: *mut chr = null_mut();
    let mut cold: *mut chr;
    let open: *mut chr; /* open and close of range of possible starts */
    let close: *mut chr;
    let mut hitend: c_int = 0;
    let shorter: c_int = if (*(*(*v).g).tree).flags as c_int & SHORTER != 0 {
        1
    } else {
        0
    };

    /* first, a shot with the search RE */
    s = keptdfa(
        v,
        KEPT_SEARCH,
        &raw mut (*(*v).g).search,
        cm,
        &raw mut (*v).dfa1,
    );
    if s.is_null() {
        return (*v).err;
    }
    MDEBUG!(v, "\nsearch at %ld\n", LOFF(v, (*v).start));
    cold = null_mut();
    close = shortest(
        v,
        s,
        (*v).search_start,
        (*v).search_start,
        (*v).stop,
        &raw mut cold,
        null_mut::<c_int>(),
    );
    releasedfa(v, KEPT_SEARCH, s);
    NOERR!(v);
    if (*(*v).g).cflags & REG_EXPECT != 0 {
        Assert!(!(*v).details.is_null());
        if !cold.is_null() {
            (*(*v).details).rm_extend.rm_so = OFF(v, cold) as regoff_t;
        } else {
            (*(*v).details).rm_extend.rm_so = OFF(v, (*v).stop) as regoff_t;
        }
        (*(*v).details).rm_extend.rm_eo = OFF(v, (*v).stop) as regoff_t; /* unknown */
    }
    if close.is_null() {
        /* not found */
        return REG_NOMATCH;
    }
    if (*v).nmatch == 0 {
        /* found, don't need exact location */
        return REG_OKAY;
    }

    /* find starting point and match */
    Assert!(!cold.is_null());
    open = cold;
    cold = null_mut();
    MDEBUG!(v, "between %ld and %ld\n", LOFF(v, open), LOFF(v, close));
    d = keptdfa(v, KEPT_TREE, cnfa, cm, &raw mut (*v).dfa1);
    if d.is_null() {
        return (*v).err;
    }
    begin = open;
    while begin <= close {
        MDEBUG!(v, "\nfind trying at %ld\n", LOFF(v, begin));
        if shorter != 0 {
            end = shortest(
                v,
                d,
                begin,
                begin,
                (*v).stop,
                null_mut::<*mut chr>(),
                &raw mut hitend,
            );
        } else {
            end = longest(v, d, begin, (*v).stop, &raw mut hitend);
        }
        if ISERR(v) {
            releasedfa(v, KEPT_TREE, d);
            return (*v).err;
        }
        if hitend != 0 && cold.is_null() {
            cold = begin;
        }
        if !end.is_null() {
            break; /* NOTE BREAK OUT */
        }
        begin = begin.add(1);
    }
    Assert!(!end.is_null()); /* search RE succeeded so loop should */
    releasedfa(v, KEPT_TREE, d);

    /* and pin down details */
    Assert!((*v).nmatch > 0);
    (*(*v).pmatch.add(0)).rm_so = OFF(v, begin) as regoff_t;
    (*(*v).pmatch.add(0)).rm_eo = OFF(v, end) as regoff_t;
    if (*(*v).g).cflags & REG_EXPECT != 0 {
        if !cold.is_null() {
            (*(*v).details).rm_extend.rm_so = OFF(v, cold) as regoff_t;
        } else {
            (*(*v).details).rm_extend.rm_so = OFF(v, (*v).stop) as regoff_t;
        }
        (*(*v).details).rm_extend.rm_eo = OFF(v, (*v).stop) as regoff_t; /* unknown */
    }
    if (*v).nmatch == 1 {
        /* no need for submatches */
        return REG_OKAY;
    }

    /* find submatches */
    cdissect(v, (*(*v).g).tree, begin, end)
}

/*
 * cfind - find a match for the main NFA (with complications)
 */
pub(crate) unsafe fn cfind(v: *mut vars, cnfa: *mut cnfa, cm: *mut colormap) -> c_int {
    let s: *mut dfa;
    let d: *mut dfa;
    let mut cold: *mut chr = null_mut(); /* uninitialized in the C */
    let ret: c_int;

    s = keptdfa(
        v,
        KEPT_SEARCH,
        &raw mut (*(*v).g).search,
        cm,
        &raw mut (*v).dfa1,
    );
    if s.is_null() {
        return (*v).err;
    }
    d = keptdfa(v, KEPT_TREE, cnfa, cm, &raw mut (*v).dfa2);
    if d.is_null() {
        releasedfa(v, KEPT_SEARCH, s);
        return (*v).err;
    }

    ret = cfindloop(v, cnfa, cm, d, s, &raw mut cold);

    releasedfa(v, KEPT_TREE, d);
    releasedfa(v, KEPT_SEARCH, s);
    NOERR!(v);
    if (*(*v).g).cflags & REG_EXPECT != 0 {
        Assert!(!(*v).details.is_null());
        if !cold.is_null() {
            (*(*v).details).rm_extend.rm_so = OFF(v, cold) as regoff_t;
        } else {
            (*(*v).details).rm_extend.rm_so = OFF(v, (*v).stop) as regoff_t;
        }
        (*(*v).details).rm_extend.rm_eo = OFF(v, (*v).stop) as regoff_t; /* unknown */
    }
    ret
}

/*
 * cfindloop - the heart of cfind
 *
 * (cnfa and cm are unused, as in the C.)
 */
#[allow(unused_variables)]
pub(crate) unsafe fn cfindloop(
    v: *mut vars,
    cnfa: *mut cnfa,
    cm: *mut colormap,
    d: *mut dfa,
    s: *mut dfa,
    coldp: *mut *mut chr, /* where to put coldstart pointer */
) -> c_int {
    let mut begin: *mut chr;
    let mut end: *mut chr;
    let mut cold: *mut chr;
    let mut open: *mut chr; /* open and close of range of possible starts */
    let mut close: *mut chr;
    let mut estart: *mut chr;
    let mut estop: *mut chr;
    let mut er: c_int;
    let shorter: c_int = (*(*(*v).g).tree).flags as c_int & SHORTER;
    let mut hitend: c_int = 0;

    Assert!(!d.is_null() && !s.is_null());
    cold = null_mut();
    close = (*v).search_start;
    loop {
        /* Search with the search RE for match range at/beyond "close" */
        MDEBUG!(v, "\ncsearch at %ld\n", LOFF(v, close));
        close = shortest(
            v,
            s,
            close,
            close,
            (*v).stop,
            &raw mut cold,
            null_mut::<c_int>(),
        );
        if ISERR(v) {
            *coldp = cold;
            return (*v).err;
        }
        if close.is_null() {
            break; /* no more possible match anywhere */
        }
        Assert!(!cold.is_null());
        open = cold;
        cold = null_mut();
        /* Search for matches starting between "open" and "close" inclusive */
        MDEBUG!(v, "cbetween %ld and %ld\n", LOFF(v, open), LOFF(v, close));
        begin = open;
        while begin <= close {
            MDEBUG!(v, "\ncfind trying at %ld\n", LOFF(v, begin));
            estart = begin;
            estop = (*v).stop;
            loop {
                /* Here we use the top node's detailed RE */
                if shorter != 0 {
                    end = shortest(
                        v,
                        d,
                        begin,
                        estart,
                        estop,
                        null_mut::<*mut chr>(),
                        &raw mut hitend,
                    );
                } else {
                    end = longest(v, d, begin, estop, &raw mut hitend);
                }
                if ISERR(v) {
                    *coldp = cold;
                    return (*v).err;
                }
                if hitend != 0 && cold.is_null() {
                    cold = begin;
                }
                if end.is_null() {
                    break; /* no match with this begin point, try next */
                }
                MDEBUG!(v, "tentative end %ld\n", LOFF(v, end));
                /* Dissect the potential match to see if it really matches */
                er = cdissect(v, (*(*v).g).tree, begin, end);
                if er == REG_OKAY {
                    if (*v).nmatch > 0 {
                        (*(*v).pmatch.add(0)).rm_so = OFF(v, begin) as regoff_t;
                        (*(*v).pmatch.add(0)).rm_eo = OFF(v, end) as regoff_t;
                    }
                    *coldp = cold;
                    return REG_OKAY;
                }
                if er != REG_NOMATCH {
                    ERR(v, er);
                    *coldp = cold;
                    return er;
                }
                /* Try next longer/shorter match with same begin point */
                if shorter != 0 {
                    if end == estop {
                        break; /* no more, so try next begin point */
                    }
                    estart = end.add(1);
                } else {
                    if end == begin {
                        break; /* no more, so try next begin point */
                    }
                    estop = end.sub(1);
                }
            } /* end loop over endpoint positions */
            begin = begin.add(1);
        } /* end loop over beginning positions */

        /*
         * If we get here, there is no possible match starting at or before
         * "close", so consider matches beyond that.  We'll do a fresh search
         * with the search RE to find a new promising match range.
         */
        close = close.add(1);
        if close >= (*v).stop {
            break;
        }
    }

    *coldp = cold;
    REG_NOMATCH
}

/*
 * zapallsubs - initialize all subexpression matches to "no match"
 *
 * Note that p[0], the overall-match location, is not touched.
 */
pub(crate) unsafe fn zapallsubs(p: *mut regmatch_t, n: usize) {
    let mut i: usize;

    /* every caller passes n > 0; n - 1 wraps as the C's does */
    i = n.wrapping_sub(1);
    while i > 0 {
        (*p.add(i)).rm_so = -1;
        (*p.add(i)).rm_eo = -1;
        i -= 1;
    }
}

/*
 * zaptreesubs - initialize subexpressions within subtree to "no match"
 */
pub(crate) unsafe fn zaptreesubs(v: *mut vars, t: *mut subre) {
    let n: c_int = (*t).capno;
    let mut t2: *mut subre;

    if n > 0 {
        if (n as usize) < (*v).nmatch {
            (*(*v).pmatch.offset(n as isize)).rm_so = -1;
            (*(*v).pmatch.offset(n as isize)).rm_eo = -1;
        }
    }

    t2 = (*t).child;
    while !t2.is_null() {
        zaptreesubs(v, t2);
        t2 = (*t2).sibling;
    }
}

/*
 * subset - set subexpression match data for a successful subre
 */
pub(crate) unsafe fn subset(v: *mut vars, sub: *mut subre, begin: *mut chr, end: *mut chr) {
    let n: c_int = (*sub).capno;

    Assert!(n > 0);
    if n as usize >= (*v).nmatch {
        return;
    }

    MDEBUG!(
        v,
        "%d: setting %d = %ld-%ld\n",
        (*sub).id,
        n,
        LOFF(v, begin),
        LOFF(v, end)
    );
    (*(*v).pmatch.offset(n as isize)).rm_so = OFF(v, begin) as regoff_t;
    (*(*v).pmatch.offset(n as isize)).rm_eo = OFF(v, end) as regoff_t;
}

/*
 * cdissect - check backrefs and determine subexpression matches
 *
 * cdissect recursively processes a subre tree to check matching of backrefs
 * and/or identify submatch boundaries for capture nodes.  The proposed match
 * runs from "begin" to "end" (not including "end"), and we are basically
 * "dissecting" it to see where the submatches are.
 *
 * Before calling any level of cdissect, the caller must have run the node's
 * DFA and found that the proposed substring satisfies the DFA.  (We make
 * the caller do that because in concatenation and iteration nodes, it's
 * much faster to check all the substrings against the child DFAs before we
 * recurse.)
 *
 * A side-effect of a successful match is to save match locations for
 * capturing subexpressions in v->pmatch[].  This is a little bit tricky,
 * so we make the following rules:
 * 1. Before initial entry to cdissect, all match data must have been
 *    cleared (this is seen to by zapallsubs).
 * 2. Before any recursive entry to cdissect, the match data for that
 *    subexpression tree must be guaranteed clear (see zaptreesubs).
 * 3. When returning REG_OKAY, each level of cdissect will have saved
 *    any relevant match locations.
 * 4. When returning REG_NOMATCH, each level of cdissect will guarantee
 *    that its subexpression match locations are again clear.
 * 5. No guarantees are made for error cases (i.e., other result codes).
 * 6. When a level of cdissect abandons a successful sub-match, it will
 *    clear that subtree's match locations with zaptreesubs before trying
 *    any new DFA match or cdissect call for that subtree or any subtree
 *    to its right (that is, any subtree that could have a backref into the
 *    abandoned match).
 * This may seem overly complicated, but it's difficult to simplify it
 * because of the provision that match locations must be reset before
 * any fresh DFA match (a rule that is needed to make dfa_backref safe).
 * That means it won't work to just reset relevant match locations at the
 * start of each cdissect level.
 */
pub(crate) unsafe fn cdissect(
    v: *mut vars,
    t: *mut subre,
    begin: *mut chr, /* beginning of relevant substring */
    end: *mut chr,   /* end of same */
) -> c_int /* regexec return code */ {
    let er: c_int;

    Assert!(!t.is_null());
    MDEBUG!(
        v,
        "%d: cdissect %c %ld-%ld\n",
        (*t).id,
        (*t).op as c_int,
        LOFF(v, begin),
        LOFF(v, end)
    );

    /* handy place to check for operation cancel */
    INTERRUPT((*v).re);
    /* ... and stack overrun */
    if STACK_TOO_DEEP((*v).re) != 0 {
        return REG_ETOOBIG;
    }

    /* the switch on a char: matched as the same bits read unsigned */
    match (*t).op as u8 {
        b'=' => {
            /* terminal node */
            Assert!((*t).child.is_null());
            er = REG_OKAY; /* no action, parent did the work */
        }
        b'b' => {
            /* back reference */
            Assert!((*t).child.is_null());
            er = cbrdissect(v, t, begin, end);
        }
        b'.' => {
            /* concatenation */
            Assert!(!(*t).child.is_null());
            if (*(*t).child).flags as c_int & SHORTER != 0 {
                /* reverse scan */
                er = crevcondissect(v, t, begin, end);
            } else {
                er = ccondissect(v, t, begin, end);
            }
        }
        b'|' => {
            /* alternation */
            Assert!(!(*t).child.is_null());
            er = caltdissect(v, t, begin, end);
        }
        b'*' => {
            /* iteration */
            Assert!(!(*t).child.is_null());
            if (*(*t).child).flags as c_int & SHORTER != 0 {
                /* reverse scan */
                er = creviterdissect(v, t, begin, end);
            } else {
                er = citerdissect(v, t, begin, end);
            }
        }
        b'(' => {
            /* no-op capture node */
            Assert!(!(*t).child.is_null());
            er = cdissect(v, (*t).child, begin, end);
        }
        _ => {
            er = REG_ASSERT;
        }
    }

    /*
     * We should never have a match failure unless backrefs lurk below;
     * otherwise, either caller failed to check the DFA, or there's some
     * inconsistency between the DFA and the node's innards.
     */
    Assert!(er != REG_NOMATCH || ((*t).flags as c_int & BACKR) != 0);

    /*
     * If this node is marked as capturing, save successful match's location.
     */
    if (*t).capno > 0 && er == REG_OKAY {
        subset(v, t, begin, end);
    }

    er
}

/*
 * ccondissect - dissect match for concatenation node
 */
pub(crate) unsafe fn ccondissect(
    v: *mut vars,
    t: *mut subre,
    begin: *mut chr, /* beginning of relevant substring */
    end: *mut chr,   /* end of same */
) -> c_int /* regexec return code */ {
    let left: *mut subre = (*t).child;
    let right: *mut subre = (*left).sibling;
    let d: *mut dfa;
    let d2: *mut dfa;
    let mut mid: *mut chr;
    let mut er: c_int;

    Assert!((*t).op == b'.' as c_char);
    Assert!(!left.is_null() && (*left).cnfa.nstates > 0);
    Assert!(!right.is_null() && (*right).cnfa.nstates > 0);
    Assert!((*right).sibling.is_null());
    Assert!(((*left).flags as c_int & SHORTER) == 0);

    d = getsubdfa(v, left);
    NOERR!(v);
    d2 = getsubdfa(v, right);
    NOERR!(v);
    MDEBUG!(
        v,
        "%d: ccondissect %ld-%ld\n",
        (*t).id,
        LOFF(v, begin),
        LOFF(v, end)
    );

    /* pick a tentative midpoint */
    mid = longest(v, d, begin, end, null_mut::<c_int>());
    NOERR!(v);
    if mid.is_null() {
        return REG_NOMATCH;
    }
    MDEBUG!(v, "%d: tentative midpoint %ld\n", (*t).id, LOFF(v, mid));

    /* iterate until satisfaction or failure */
    loop {
        /* try this midpoint on for size */
        if longest(v, d2, mid, end, null_mut::<c_int>()) == end {
            er = cdissect(v, left, begin, mid);
            if er == REG_OKAY {
                er = cdissect(v, right, mid, end);
                if er == REG_OKAY {
                    /* satisfaction */
                    MDEBUG!(v, "%d: successful\n", (*t).id);
                    return REG_OKAY;
                }
                /* Reset left's matches (right should have done so itself) */
                zaptreesubs(v, left);
            }
            if er != REG_NOMATCH {
                return er;
            }
        }
        NOERR!(v);

        /* that midpoint didn't work, find a new one */
        if mid == begin {
            /* all possibilities exhausted */
            MDEBUG!(v, "%d: no midpoint\n", (*t).id);
            return REG_NOMATCH;
        }
        mid = longest(v, d, begin, mid.sub(1), null_mut::<c_int>());
        NOERR!(v);
        if mid.is_null() {
            /* failed to find a new one */
            MDEBUG!(v, "%d: failed midpoint\n", (*t).id);
            return REG_NOMATCH;
        }
        MDEBUG!(v, "%d: new midpoint %ld\n", (*t).id, LOFF(v, mid));
    }

    /* can't get here */
    /* (return REG_ASSERT: the loop above has no exit but return) */
}

/*
 * crevcondissect - dissect match for concatenation node, shortest-first
 */
pub(crate) unsafe fn crevcondissect(
    v: *mut vars,
    t: *mut subre,
    begin: *mut chr, /* beginning of relevant substring */
    end: *mut chr,   /* end of same */
) -> c_int /* regexec return code */ {
    let left: *mut subre = (*t).child;
    let right: *mut subre = (*left).sibling;
    let d: *mut dfa;
    let d2: *mut dfa;
    let mut mid: *mut chr;
    let mut er: c_int;

    Assert!((*t).op == b'.' as c_char);
    Assert!(!left.is_null() && (*left).cnfa.nstates > 0);
    Assert!(!right.is_null() && (*right).cnfa.nstates > 0);
    Assert!((*right).sibling.is_null());
    Assert!(((*left).flags as c_int & SHORTER) != 0);

    d = getsubdfa(v, left);
    NOERR!(v);
    d2 = getsubdfa(v, right);
    NOERR!(v);
    MDEBUG!(
        v,
        "%d: crevcondissect %ld-%ld\n",
        (*t).id,
        LOFF(v, begin),
        LOFF(v, end)
    );

    /* pick a tentative midpoint */
    mid = shortest(
        v,
        d,
        begin,
        begin,
        end,
        null_mut::<*mut chr>(),
        null_mut::<c_int>(),
    );
    NOERR!(v);
    if mid.is_null() {
        return REG_NOMATCH;
    }
    MDEBUG!(v, "%d: tentative midpoint %ld\n", (*t).id, LOFF(v, mid));

    /* iterate until satisfaction or failure */
    loop {
        /* try this midpoint on for size */
        if longest(v, d2, mid, end, null_mut::<c_int>()) == end {
            er = cdissect(v, left, begin, mid);
            if er == REG_OKAY {
                er = cdissect(v, right, mid, end);
                if er == REG_OKAY {
                    /* satisfaction */
                    MDEBUG!(v, "%d: successful\n", (*t).id);
                    return REG_OKAY;
                }
                /* Reset left's matches (right should have done so itself) */
                zaptreesubs(v, left);
            }
            if er != REG_NOMATCH {
                return er;
            }
        }
        NOERR!(v);

        /* that midpoint didn't work, find a new one */
        if mid == end {
            /* all possibilities exhausted */
            MDEBUG!(v, "%d: no midpoint\n", (*t).id);
            return REG_NOMATCH;
        }
        mid = shortest(
            v,
            d,
            begin,
            mid.add(1),
            end,
            null_mut::<*mut chr>(),
            null_mut::<c_int>(),
        );
        NOERR!(v);
        if mid.is_null() {
            /* failed to find a new one */
            MDEBUG!(v, "%d: failed midpoint\n", (*t).id);
            return REG_NOMATCH;
        }
        MDEBUG!(v, "%d: new midpoint %ld\n", (*t).id, LOFF(v, mid));
    }

    /* can't get here */
    /* (return REG_ASSERT: the loop above has no exit but return) */
}

/*
 * cbrdissect - dissect match for backref node
 *
 * The backref match might already have been verified by dfa_backref(),
 * but we don't know that for sure so must check it here.
 */
#[allow(clippy::manual_is_multiple_of)] /* the C's % */
pub(crate) unsafe fn cbrdissect(
    v: *mut vars,
    t: *mut subre,
    begin: *mut chr, /* beginning of relevant substring */
    end: *mut chr,   /* end of same */
) -> c_int /* regexec return code */ {
    let n: c_int = (*t).backno;
    let mut numreps: usize;
    let tlen: usize;
    let brlen: usize;
    let brstring: *mut chr;
    let mut p: *mut chr;
    let min: c_int = (*t).min as c_int;
    let max: c_int = (*t).max as c_int;

    Assert!(!t.is_null());
    Assert!((*t).op == b'b' as c_char);
    Assert!(n >= 0);
    Assert!((n as usize) < (*v).nmatch);

    MDEBUG!(
        v,
        "%d: cbrdissect %d{%d-%d} %ld-%ld\n",
        (*t).id,
        n,
        min,
        max,
        LOFF(v, begin),
        LOFF(v, end)
    );

    /* get the backreferenced string */
    if (*(*v).pmatch.offset(n as isize)).rm_so == -1 {
        return REG_NOMATCH;
    }
    brstring = (*v)
        .start
        .offset((*(*v).pmatch.offset(n as isize)).rm_so as isize);
    brlen = ((*(*v).pmatch.offset(n as isize)).rm_eo)
        .wrapping_sub((*(*v).pmatch.offset(n as isize)).rm_so) as usize;

    /* special cases for zero-length strings */
    if brlen == 0 {
        /*
         * matches only if target is zero length, but any number of
         * repetitions can be considered to be present
         */
        if begin == end && min <= max {
            MDEBUG!(v, "%d: backref matched trivially\n", (*t).id);
            return REG_OKAY;
        }
        return REG_NOMATCH;
    }
    if begin == end {
        /* matches only if zero repetitions are okay */
        if min == 0 {
            MDEBUG!(v, "%d: backref matched trivially\n", (*t).id);
            return REG_OKAY;
        }
        return REG_NOMATCH;
    }

    /*
     * check target length to see if it could possibly be an allowed number of
     * repetitions of brstring
     */
    Assert!(end > begin);
    tlen = end.offset_from(begin) as usize;
    if tlen % brlen != 0 {
        return REG_NOMATCH;
    }
    numreps = tlen / brlen;
    /* size_t against int: compared in size_t */
    if numreps < min as usize || (numreps > max as usize && max != DUPINF) {
        return REG_NOMATCH;
    }

    /* okay, compare the actual string contents */
    p = begin;
    /* while (numreps-- > 0); numreps is not read after the loop */
    while numreps > 0 {
        numreps -= 1;
        if (*(*v).g).compare.unwrap_unchecked()(brstring, p, brlen) != 0 {
            return REG_NOMATCH;
        }
        p = p.add(brlen);
    }

    MDEBUG!(v, "%d: backref matched\n", (*t).id);
    REG_OKAY
}

/*
 * caltdissect - dissect match for alternation node
 */
pub(crate) unsafe fn caltdissect(
    v: *mut vars,
    mut t: *mut subre,
    begin: *mut chr, /* beginning of relevant substring */
    end: *mut chr,   /* end of same */
) -> c_int /* regexec return code */ {
    let mut d: *mut dfa;
    let mut er: c_int;

    Assert!((*t).op == b'|' as c_char);

    t = (*t).child;
    /* there should be at least 2 alternatives */
    Assert!(!t.is_null() && !(*t).sibling.is_null());

    while !t.is_null() {
        Assert!((*t).cnfa.nstates > 0);

        MDEBUG!(
            v,
            "%d: caltdissect %ld-%ld\n",
            (*t).id,
            LOFF(v, begin),
            LOFF(v, end)
        );

        d = getsubdfa(v, t);
        NOERR!(v);
        if longest(v, d, begin, end, null_mut::<c_int>()) == end {
            MDEBUG!(v, "%d: caltdissect matched\n", (*t).id);
            er = cdissect(v, t, begin, end);
            if er != REG_NOMATCH {
                return er;
            }
        }
        NOERR!(v);

        t = (*t).sibling;
    }

    REG_NOMATCH
}

/*
 * citerdissect - dissect match for iteration node
 */
pub(crate) unsafe fn citerdissect(
    v: *mut vars,
    t: *mut subre,
    begin: *mut chr, /* beginning of relevant substring */
    end: *mut chr,   /* end of same */
) -> c_int /* regexec return code */ {
    let d: *mut dfa;
    let endpts: *mut *mut chr;
    let mut limit: *mut chr;
    let mut min_matches: c_int;
    let mut max_matches: usize;
    let mut nverified: c_int;
    let mut k: c_int;
    let mut i: c_int;
    let mut er: c_int;

    Assert!((*t).op == b'*' as c_char);
    Assert!(!(*t).child.is_null() && (*(*t).child).cnfa.nstates > 0);
    Assert!(((*(*t).child).flags as c_int & SHORTER) == 0);
    Assert!(begin <= end);

    MDEBUG!(
        v,
        "%d: citerdissect %ld-%ld\n",
        (*t).id,
        LOFF(v, begin),
        LOFF(v, end)
    );

    /*
     * For the moment, assume the minimum number of matches is 1.  If zero
     * matches are allowed, and the target string is empty, we are allowed to
     * match regardless of the contents of the iter node --- but we would
     * prefer to match once, so that capturing parens get set.  (An example of
     * the concern here is a pattern like "()*\1", which historically this
     * code has allowed to succeed.)  Therefore, we deal with the zero-matches
     * case at the bottom, after failing to find any other way to match.
     */
    min_matches = (*t).min as c_int;
    if min_matches <= 0 {
        min_matches = 1;
    }

    /*
     * We need workspace to track the endpoints of each sub-match.  Normally
     * we consider only nonzero-length sub-matches, so there can be at most
     * end-begin of them.  However, if min is larger than that, we will also
     * consider zero-length sub-matches in order to find enough matches.
     *
     * For convenience, endpts[0] contains the "begin" pointer and we store
     * sub-match endpoints in endpts[1..max_matches].
     */
    max_matches = end.offset_from(begin) as usize;
    /* size_t against a short promoted to int: compared in size_t */
    if max_matches > (*t).max as c_int as usize && (*t).max as c_int != DUPINF {
        max_matches = (*t).max as usize;
    }
    if max_matches < min_matches as usize {
        max_matches = min_matches as usize;
    }
    endpts = MALLOC_ARRAY::<*mut chr>(max_matches.wrapping_add(1));
    if endpts.is_null() {
        return REG_ESPACE;
    }
    *endpts.add(0) = begin;

    d = getsubdfa(v, (*t).child);
    if ISERR(v) {
        FREE(endpts);
        return (*v).err;
    }

    /*
     * Our strategy is to first find a set of sub-match endpoints that are
     * valid according to the child node's DFA, and then recursively dissect
     * each sub-match to confirm validity.  If any validity check fails,
     * backtrack that sub-match and try again.  And, when we next try for a
     * validity check, we need not recheck any successfully verified
     * sub-matches that we didn't move the endpoints of.  nverified remembers
     * how many sub-matches are currently known okay.
     */

    /* initialize to consider first sub-match */
    nverified = 0;
    k = 1;
    limit = end;

    /* iterate until satisfaction or failure */
    'iterate: while k > 0 {
        /* "goto backtrack" is "break 'backtrack" */
        'backtrack: {
            /* try to find an endpoint for the k'th sub-match */
            *endpts.offset(k as isize) = longest(
                v,
                d,
                *endpts.offset((k - 1) as isize),
                limit,
                null_mut::<c_int>(),
            );
            if ISERR(v) {
                FREE(endpts);
                return (*v).err;
            }
            if (*endpts.offset(k as isize)).is_null() {
                /* no match possible, so see if we can shorten previous one */
                k -= 1;
                break 'backtrack;
            }
            MDEBUG!(
                v,
                "%d: working endpoint %d: %ld\n",
                (*t).id,
                k,
                LOFF(v, *endpts.offset(k as isize))
            );

            /* k'th sub-match can no longer be considered verified */
            if nverified >= k {
                nverified = k - 1;
            }

            if *endpts.offset(k as isize) != end {
                /* haven't reached end yet, try another iteration if allowed */
                if k as usize >= max_matches {
                    /* must try to shorten some previous match */
                    k -= 1;
                    break 'backtrack;
                }

                /* reject zero-length match unless necessary to achieve min */
                /* int against ptrdiff_t: compared in ptrdiff_t */
                if *endpts.offset(k as isize) == *endpts.offset((k - 1) as isize)
                    && (k >= min_matches
                        || ((min_matches - k) as isize)
                            < end.offset_from(*endpts.offset(k as isize)))
                {
                    break 'backtrack;
                }

                k += 1;
                limit = end;
                continue 'iterate;
            }

            /*
             * We've identified a way to divide the string into k sub-matches that
             * works so far as the child DFA can tell.  If k is an allowed number
             * of matches, start the slow part: recurse to verify each sub-match.
             * We always have k <= max_matches, needn't check that.
             */
            if k < min_matches {
                break 'backtrack;
            }

            MDEBUG!(v, "%d: verifying %d..%d\n", (*t).id, nverified + 1, k);

            i = nverified + 1;
            while i <= k {
                /* zap any match data from a non-last iteration */
                zaptreesubs(v, (*t).child);
                er = cdissect(
                    v,
                    (*t).child,
                    *endpts.offset((i - 1) as isize),
                    *endpts.offset(i as isize),
                );
                if er == REG_OKAY {
                    nverified = i;
                    i += 1;
                    continue;
                }
                if er == REG_NOMATCH {
                    break;
                }
                /* oops, something failed */
                FREE(endpts);
                return er;
            }

            if i > k {
                /* satisfaction */
                MDEBUG!(v, "%d: successful\n", (*t).id);
                FREE(endpts);
                return REG_OKAY;
            }

            /* i'th match failed to verify, so backtrack it */
            k = i;
        }

        /* backtrack: */

        /*
         * Must consider shorter versions of the k'th sub-match.  However,
         * we'll only ask for a zero-length match if necessary.
         */
        while k > 0 {
            let prev_end: *mut chr = *endpts.offset((k - 1) as isize);

            if *endpts.offset(k as isize) > prev_end {
                limit = (*endpts.offset(k as isize)).sub(1);
                /* int against ptrdiff_t: compared in ptrdiff_t */
                if limit > prev_end
                    || (k < min_matches
                        && ((min_matches - k) as isize) >= end.offset_from(prev_end))
                {
                    /* break out of backtrack loop, continue the outer one */
                    break;
                }
            }
            /* can't shorten k'th sub-match any more, consider previous one */
            k -= 1;
        }
    }

    /* all possibilities exhausted */
    FREE(endpts);

    /*
     * Now consider the possibility that we can match to a zero-length string
     * by using zero repetitions.
     */
    if (*t).min == 0 && begin == end {
        MDEBUG!(v, "%d: allowing zero matches\n", (*t).id);
        return REG_OKAY;
    }

    MDEBUG!(v, "%d: failed\n", (*t).id);
    REG_NOMATCH
}

/*
 * creviterdissect - dissect match for iteration node, shortest-first
 */
pub(crate) unsafe fn creviterdissect(
    v: *mut vars,
    t: *mut subre,
    begin: *mut chr, /* beginning of relevant substring */
    end: *mut chr,   /* end of same */
) -> c_int /* regexec return code */ {
    let d: *mut dfa;
    let endpts: *mut *mut chr;
    let mut limit: *mut chr;
    let mut min_matches: c_int;
    let mut max_matches: usize;
    let mut nverified: c_int;
    let mut k: c_int;
    let mut i: c_int;
    let mut er: c_int;

    Assert!((*t).op == b'*' as c_char);
    Assert!(!(*t).child.is_null() && (*(*t).child).cnfa.nstates > 0);
    Assert!(((*(*t).child).flags as c_int & SHORTER) != 0);
    Assert!(begin <= end);

    MDEBUG!(
        v,
        "%d: creviterdissect %ld-%ld\n",
        (*t).id,
        LOFF(v, begin),
        LOFF(v, end)
    );

    /*
     * If zero matches are allowed, and target string is empty, just declare
     * victory.  OTOH, if target string isn't empty, zero matches can't work
     * so we pretend the min is 1.
     */
    min_matches = (*t).min as c_int;
    if min_matches <= 0 {
        if begin == end {
            MDEBUG!(v, "%d: allowing zero matches\n", (*t).id);
            return REG_OKAY;
        }
        min_matches = 1;
    }

    /*
     * We need workspace to track the endpoints of each sub-match.  Normally
     * we consider only nonzero-length sub-matches, so there can be at most
     * end-begin of them.  However, if min is larger than that, we will also
     * consider zero-length sub-matches in order to find enough matches.
     *
     * For convenience, endpts[0] contains the "begin" pointer and we store
     * sub-match endpoints in endpts[1..max_matches].
     */
    max_matches = end.offset_from(begin) as usize;
    /* size_t against a short promoted to int: compared in size_t */
    if max_matches > (*t).max as c_int as usize && (*t).max as c_int != DUPINF {
        max_matches = (*t).max as usize;
    }
    if max_matches < min_matches as usize {
        max_matches = min_matches as usize;
    }
    endpts = MALLOC_ARRAY::<*mut chr>(max_matches.wrapping_add(1));
    if endpts.is_null() {
        return REG_ESPACE;
    }
    *endpts.add(0) = begin;

    d = getsubdfa(v, (*t).child);
    if ISERR(v) {
        FREE(endpts);
        return (*v).err;
    }

    /*
     * Our strategy is to first find a set of sub-match endpoints that are
     * valid according to the child node's DFA, and then recursively dissect
     * each sub-match to confirm validity.  If any validity check fails,
     * backtrack that sub-match and try again.  And, when we next try for a
     * validity check, we need not recheck any successfully verified
     * sub-matches that we didn't move the endpoints of.  nverified remembers
     * how many sub-matches are currently known okay.
     */

    /* initialize to consider first sub-match */
    nverified = 0;
    k = 1;
    limit = begin;

    /* iterate until satisfaction or failure */
    'iterate: while k > 0 {
        /* "goto backtrack" is "break 'backtrack" */
        'backtrack: {
            /* disallow zero-length match unless necessary to achieve min */
            /* int against ptrdiff_t: compared in ptrdiff_t */
            if limit == *endpts.offset((k - 1) as isize)
                && limit != end
                && (k >= min_matches || ((min_matches - k) as isize) < end.offset_from(limit))
            {
                limit = limit.add(1);
            }

            /* if this is the last allowed sub-match, it must reach to the end */
            if k as usize >= max_matches {
                limit = end;
            }

            /* try to find an endpoint for the k'th sub-match */
            *endpts.offset(k as isize) = shortest(
                v,
                d,
                *endpts.offset((k - 1) as isize),
                limit,
                end,
                null_mut::<*mut chr>(),
                null_mut::<c_int>(),
            );
            if ISERR(v) {
                FREE(endpts);
                return (*v).err;
            }
            if (*endpts.offset(k as isize)).is_null() {
                /* no match possible, so see if we can lengthen previous one */
                k -= 1;
                break 'backtrack;
            }
            MDEBUG!(
                v,
                "%d: working endpoint %d: %ld\n",
                (*t).id,
                k,
                LOFF(v, *endpts.offset(k as isize))
            );

            /* k'th sub-match can no longer be considered verified */
            if nverified >= k {
                nverified = k - 1;
            }

            if *endpts.offset(k as isize) != end {
                /* haven't reached end yet, try another iteration if allowed */
                if k as usize >= max_matches {
                    /* must try to lengthen some previous match */
                    k -= 1;
                    break 'backtrack;
                }

                k += 1;
                limit = *endpts.offset((k - 1) as isize);
                continue 'iterate;
            }

            /*
             * We've identified a way to divide the string into k sub-matches that
             * works so far as the child DFA can tell.  If k is an allowed number
             * of matches, start the slow part: recurse to verify each sub-match.
             * We always have k <= max_matches, needn't check that.
             */
            if k < min_matches {
                break 'backtrack;
            }

            MDEBUG!(v, "%d: verifying %d..%d\n", (*t).id, nverified + 1, k);

            i = nverified + 1;
            while i <= k {
                /* zap any match data from a non-last iteration */
                zaptreesubs(v, (*t).child);
                er = cdissect(
                    v,
                    (*t).child,
                    *endpts.offset((i - 1) as isize),
                    *endpts.offset(i as isize),
                );
                if er == REG_OKAY {
                    nverified = i;
                    i += 1;
                    continue;
                }
                if er == REG_NOMATCH {
                    break;
                }
                /* oops, something failed */
                FREE(endpts);
                return er;
            }

            if i > k {
                /* satisfaction */
                MDEBUG!(v, "%d: successful\n", (*t).id);
                FREE(endpts);
                return REG_OKAY;
            }

            /* i'th match failed to verify, so backtrack it */
            k = i;
        }

        /* backtrack: */

        /*
         * Must consider longer versions of the k'th sub-match.
         */
        while k > 0 {
            if *endpts.offset(k as isize) < end {
                limit = (*endpts.offset(k as isize)).add(1);
                /* break out of backtrack loop, continue the outer one */
                break;
            }
            /* can't lengthen k'th sub-match any more, consider previous one */
            k -= 1;
        }
    }

    /* all possibilities exhausted */
    MDEBUG!(v, "%d: failed\n", (*t).id);
    FREE(endpts);
    REG_NOMATCH
}

/* #include "rege_dfa.c": the module rege_dfa (crate.rs). */
