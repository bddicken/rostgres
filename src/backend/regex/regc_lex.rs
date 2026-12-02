/*
 * lexical analyzer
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
 * src/backend/regex/regc_lex.rs
 *
 * Ported from regc_lex.c.
 *
 */

/*
 * Port notes.
 *
 * regc_lex.c is #included by regcomp.c; see the notes at the top of
 * regcomp.rs for how the unit is laid out.  The file's scanning macros are
 * private here: ATEOS, HAVE, NEXT1, NEXT2, NEXT3, INTOCON, INCON, LASTTYPE
 * and ENDOF are functions taking the `v` they read implicitly; SET, SETV,
 * RET, RETV and FAILW are macros, because RET, RETV and FAILW return from
 * the function using them, and because SETV must set nexttype before it
 * evaluates its value, as the C's comma expression does (the value can be
 * a call that itself sets nexttype: chrnamed()).  CHR!(b'x') is
 * `CHR('x')` as a chr, for comparisons with a chr.  regcustom.h's
 * iscalnum(), iscalpha(), iscdigit() and iscspace() are private functions
 * calling regc_pg_locale.c's regc_wc_isalnum() and friends, as the C's
 * macros do.  An assert(NOTREACHED) after a switch whose every case returns
 * cannot be reached in Rust either (the compiler rejects it as dead code):
 * it is a comment there.
 */

use core::ffi::*;

use pg_sys::*;

use crate::regc_locale::{element, range};
use crate::regc_pg_locale::{regc_wc_isalnum, regc_wc_isalpha, regc_wc_isdigit, regc_wc_isspace};
use crate::regcomp::{
    BACKREF, CCLASS, CCLASSC, CCLASSS, COLLEL, DIGIT, ECLASS, EMPTY, END, EOS, ERR, ISERR, LACON,
    NOERR, NOTE, NWBDRY, PLAIN, RANGE, SBEGIN, SEND, WBDRY, vars,
};

/* functions operating on chr (regcustom.h) */

/// `#define iscalnum(x) regc_wc_isalnum(x)`
#[inline(always)]
unsafe fn iscalnum(x: chr) -> c_int {
    regc_wc_isalnum(x)
}

/// `#define iscalpha(x) regc_wc_isalpha(x)`
#[inline(always)]
unsafe fn iscalpha(x: chr) -> c_int {
    regc_wc_isalpha(x)
}

/// `#define iscdigit(x) regc_wc_isdigit(x)`
#[inline(always)]
unsafe fn iscdigit(x: chr) -> c_int {
    regc_wc_isdigit(x)
}

/// `#define iscspace(x) regc_wc_isspace(x)`
#[inline(always)]
unsafe fn iscspace(x: chr) -> c_int {
    regc_wc_isspace(x)
}

/// `CHR('x')` (regcustom.h: `((unsigned char) (c))`), converted to chr as
/// the C's comparisons with a chr convert it.
macro_rules! CHR {
    ($c:literal) => {
        (CHR($c as c_int) as chr)
    };
}

/* scanning macros (know about v) */

/// `#define ATEOS() (v->now >= v->stop)`
#[inline(always)]
unsafe fn ATEOS(v: *mut vars) -> bool {
    (*v).now >= (*v).stop
}

/// `#define HAVE(n) (v->stop - v->now >= (n))`
///
/// The difference is a ptrdiff_t; n is converted to it.
#[inline(always)]
unsafe fn HAVE(v: *mut vars, n: c_int) -> bool {
    (*v).stop.offset_from((*v).now) >= n as isize
}

/// `#define NEXT1(c) (!ATEOS() && *v->now == CHR(c))`
#[inline(always)]
unsafe fn NEXT1(v: *mut vars, c: c_int) -> bool {
    !ATEOS(v) && *(*v).now == CHR(c) as chr
}

/// `#define NEXT2(a,b) (HAVE(2) && *v->now == CHR(a) && *(v->now+1) == CHR(b))`
#[inline(always)]
unsafe fn NEXT2(v: *mut vars, a: c_int, b: c_int) -> bool {
    HAVE(v, 2) && *(*v).now == CHR(a) as chr && *(*v).now.add(1) == CHR(b) as chr
}

/// ```c
/// #define NEXT3(a,b,c) (HAVE(3) && *v->now == CHR(a) && \
///                       *(v->now+1) == CHR(b) && \
///                       *(v->now+2) == CHR(c))
/// ```
#[inline(always)]
unsafe fn NEXT3(v: *mut vars, a: c_int, b: c_int, c: c_int) -> bool {
    HAVE(v, 3)
        && *(*v).now == CHR(a) as chr
        && *(*v).now.add(1) == CHR(b) as chr
        && *(*v).now.add(2) == CHR(c) as chr
}

/// `#define SET(c) (v->nexttype = (c))`
macro_rules! SET {
    ($v:expr, $c:expr) => {
        (*$v).nexttype = $c
    };
}

/// `#define SETV(c, n) (v->nexttype = (c), v->nextvalue = (n))`
///
/// nexttype is set before n is evaluated, as in the C.
macro_rules! SETV {
    ($v:expr, $c:expr, $n:expr) => {{
        (*$v).nexttype = $c;
        (*$v).nextvalue = $n;
    }};
}

/// `#define RET(c) return (SET(c), 1)`
macro_rules! RET {
    ($v:expr, $c:expr) => {{
        SET!($v, $c);
        return 1;
    }};
}

/// `#define RETV(c, n) return (SETV(c, n), 1)`
macro_rules! RETV {
    ($v:expr, $c:expr, $n:expr) => {{
        SETV!($v, $c, $n);
        return 1;
    }};
}

/// `#define FAILW(e) return (ERR(e), 0) /* ERR does SET(EOS) */`
macro_rules! FAILW {
    ($v:expr, $e:expr) => {{
        ERR($v, $e);
        return 0;
    }};
}

/// `#define LASTTYPE(t) (v->lasttype == (t))`
#[inline(always)]
unsafe fn LASTTYPE(v: *mut vars, t: c_int) -> bool {
    (*v).lasttype == t
}

/* lexical contexts */
const L_ERE: c_int = 1; /* mainline ERE/ARE */
const L_BRE: c_int = 2; /* mainline BRE */
const L_Q: c_int = 3; /* REG_QUOTE */
const L_EBND: c_int = 4; /* ERE/ARE bound */
const L_BBND: c_int = 5; /* BRE bound */
const L_BRACK: c_int = 6; /* brackets */
const L_CEL: c_int = 7; /* collating element */
const L_ECL: c_int = 8; /* equivalence class */
const L_CCL: c_int = 9; /* character class */

/// `#define INTOCON(c) (v->lexcon = (c))`
#[inline(always)]
unsafe fn INTOCON(v: *mut vars, c: c_int) {
    (*v).lexcon = c;
}

/// `#define INCON(con) (v->lexcon == (con))`
#[inline(always)]
unsafe fn INCON(v: *mut vars, con: c_int) -> bool {
    (*v).lexcon == con
}

/* construct pointer past end of chr array */
/// `#define ENDOF(array) ((array) + sizeof(array)/sizeof(chr))`
#[inline(always)]
unsafe fn ENDOF<const N: usize>(array: &[chr; N]) -> *const chr {
    array.as_ptr().add(N)
}

/*
 * lexstart - set up lexical stuff, scan leading options
 */
pub(crate) unsafe fn lexstart(v: *mut vars) {
    prefixes(v); /* may turn on new type bits etc. */
    NOERR!(v);

    if (*v).cflags & REG_QUOTE != 0 {
        Assert!((*v).cflags & (REG_ADVANCED | REG_EXPANDED | REG_NEWLINE) == 0);
        INTOCON(v, L_Q);
    } else if (*v).cflags & REG_EXTENDED != 0 {
        Assert!((*v).cflags & REG_QUOTE == 0);
        INTOCON(v, L_ERE);
    } else {
        Assert!((*v).cflags & (REG_QUOTE | REG_ADVF) == 0);
        INTOCON(v, L_BRE);
    }

    (*v).nexttype = EMPTY; /* remember we were at the start */
    next(v); /* set up the first token */
}

/*
 * prefixes - implement various special prefixes
 */
pub(crate) unsafe fn prefixes(v: *mut vars) {
    /* literal string doesn't get any of this stuff */
    if (*v).cflags & REG_QUOTE != 0 {
        return;
    }

    /* initial "***" gets special things */
    if HAVE(v, 4) && NEXT3(v, b'*' as c_int, b'*' as c_int, b'*' as c_int) {
        match *(*v).now.add(3) {
            x if x == CHR!(b'?') => {
                /* "***?" error, msg shows version */
                ERR(v, REG_BADPAT);
                return; /* proceed no further */
            }
            x if x == CHR!(b'=') => {
                /* "***=" shifts to literal string */
                NOTE(v, REG_UNONPOSIX);
                (*v).cflags |= REG_QUOTE;
                (*v).cflags &= !(REG_ADVANCED | REG_EXPANDED | REG_NEWLINE);
                (*v).now = (*v).now.add(4);
                return; /* and there can be no more prefixes */
            }
            x if x == CHR!(b':') => {
                /* "***:" shifts to AREs */
                NOTE(v, REG_UNONPOSIX);
                (*v).cflags |= REG_ADVANCED;
                (*v).now = (*v).now.add(4);
            }
            _ => {
                /* otherwise *** is just an error */
                ERR(v, REG_BADRPT);
                return;
            }
        }
    }

    /* BREs and EREs don't get embedded options */
    if ((*v).cflags & REG_ADVANCED) != REG_ADVANCED {
        return;
    }

    /* embedded options (AREs only) */
    if HAVE(v, 3) && NEXT2(v, b'(' as c_int, b'?' as c_int) && iscalpha(*(*v).now.add(2)) != 0 {
        NOTE(v, REG_UNONPOSIX);
        (*v).now = (*v).now.add(2);
        while !ATEOS(v) && iscalpha(*(*v).now) != 0 {
            match *(*v).now {
                x if x == CHR!(b'b') => {
                    /* BREs (but why???) */
                    (*v).cflags &= !(REG_ADVANCED | REG_QUOTE);
                }
                x if x == CHR!(b'c') => {
                    /* case sensitive */
                    (*v).cflags &= !REG_ICASE;
                }
                x if x == CHR!(b'e') => {
                    /* plain EREs */
                    (*v).cflags |= REG_EXTENDED;
                    (*v).cflags &= !(REG_ADVF | REG_QUOTE);
                }
                x if x == CHR!(b'i') => {
                    /* case insensitive */
                    (*v).cflags |= REG_ICASE;
                }
                x if x == CHR!(b'm') /* Perloid synonym for n */
                    || x == CHR!(b'n') =>
                {
                    /* \n affects ^ $ . [^ */
                    (*v).cflags |= REG_NEWLINE;
                }
                x if x == CHR!(b'p') => {
                    /* ~Perl, \n affects . [^ */
                    (*v).cflags |= REG_NLSTOP;
                    (*v).cflags &= !REG_NLANCH;
                }
                x if x == CHR!(b'q') => {
                    /* literal string */
                    (*v).cflags |= REG_QUOTE;
                    (*v).cflags &= !REG_ADVANCED;
                }
                x if x == CHR!(b's') => {
                    /* single line, \n ordinary */
                    (*v).cflags &= !REG_NEWLINE;
                }
                x if x == CHR!(b't') => {
                    /* tight syntax */
                    (*v).cflags &= !REG_EXPANDED;
                }
                x if x == CHR!(b'w') => {
                    /* weird, \n affects ^ $ only */
                    (*v).cflags &= !REG_NLSTOP;
                    (*v).cflags |= REG_NLANCH;
                }
                x if x == CHR!(b'x') => {
                    /* expanded syntax */
                    (*v).cflags |= REG_EXPANDED;
                }
                _ => {
                    ERR(v, REG_BADOPT);
                    return;
                }
            }
            (*v).now = (*v).now.add(1);
        }
        if !NEXT1(v, b')' as c_int) {
            ERR(v, REG_BADOPT);
            return;
        }
        (*v).now = (*v).now.add(1);
        if (*v).cflags & REG_QUOTE != 0 {
            (*v).cflags &= !(REG_EXPANDED | REG_NEWLINE);
        }
    }
}

/*
 * next - get next token
 */
pub(crate) unsafe fn next(v: *mut vars) -> c_int /* 1 normal, 0 failure */ {
    let mut c: chr;

    'next_restart: loop {
        /* loop here after eating a comment */

        /* errors yield an infinite sequence of failures */
        if ISERR(v) {
            return 0; /* the error has set nexttype to EOS */
        }

        /* remember flavor of last token */
        (*v).lasttype = (*v).nexttype;

        /* REG_BOSONLY */
        if (*v).nexttype == EMPTY && ((*v).cflags & REG_BOSONLY) != 0 {
            /* at start of a REG_BOSONLY RE */
            RETV!(v, SBEGIN, 0); /* same as \A */
        }

        /* skip white space etc. if appropriate (not in literal or []) */
        if (*v).cflags & REG_EXPANDED != 0 {
            match (*v).lexcon {
                L_ERE | L_BRE | L_EBND | L_BBND => {
                    skip(v);
                }
                _ => {}
            }
        }

        /* handle EOS, depending on context */
        if ATEOS(v) {
            match (*v).lexcon {
                L_ERE | L_BRE | L_Q => {
                    RET!(v, EOS);
                }
                L_EBND | L_BBND => {
                    FAILW!(v, REG_EBRACE);
                }
                L_BRACK | L_CEL | L_ECL | L_CCL => {
                    FAILW!(v, REG_EBRACK);
                }
                _ => {}
            }
            Assert!(NOTREACHED != 0);
        }

        /* okay, time to actually get a character */
        c = *(*v).now;
        (*v).now = (*v).now.add(1);

        /* deal with the easy contexts, punt EREs to code below */
        match (*v).lexcon {
            L_BRE => {
                /* punt BREs to separate function */
                return brenext(v, c);
            }
            L_ERE => { /* see below */ }
            L_Q => {
                /* literal strings are easy */
                RETV!(v, PLAIN, c);
            }
            L_BBND | L_EBND => {
                /* bounds are fairly simple */
                match c {
                    _ if c == CHR!(b'0')
                        || c == CHR!(b'1')
                        || c == CHR!(b'2')
                        || c == CHR!(b'3')
                        || c == CHR!(b'4')
                        || c == CHR!(b'5')
                        || c == CHR!(b'6')
                        || c == CHR!(b'7')
                        || c == CHR!(b'8')
                        || c == CHR!(b'9') =>
                    {
                        RETV!(v, DIGIT, DIGITVAL(c) as chr);
                    }
                    _ if c == CHR!(b',') => {
                        RET!(v, b',' as c_int);
                    }
                    _ if c == CHR!(b'}') => {
                        /* ERE bound ends with } */
                        if INCON(v, L_EBND) {
                            INTOCON(v, L_ERE);
                            if ((*v).cflags & REG_ADVF) != 0 && NEXT1(v, b'?' as c_int) {
                                (*v).now = (*v).now.add(1);
                                NOTE(v, REG_UNONPOSIX);
                                RETV!(v, b'}' as c_int, 0);
                            }
                            RETV!(v, b'}' as c_int, 1);
                        } else {
                            FAILW!(v, REG_BADBR);
                        }
                    }
                    _ if c == CHR!(b'\\') => {
                        /* BRE bound ends with \} */
                        if INCON(v, L_BBND) && NEXT1(v, b'}' as c_int) {
                            (*v).now = (*v).now.add(1);
                            INTOCON(v, L_BRE);
                            RETV!(v, b'}' as c_int, 1);
                        } else {
                            FAILW!(v, REG_BADBR);
                        }
                    }
                    _ => {
                        FAILW!(v, REG_BADBR);
                    }
                }
                /* assert(NOTREACHED): every case above returns */
            }
            L_BRACK => {
                /* brackets are not too hard */
                match c {
                    _ if c == CHR!(b']') => {
                        if LASTTYPE(v, b'[' as c_int) {
                            RETV!(v, PLAIN, c);
                        } else {
                            INTOCON(
                                v,
                                if ((*v).cflags & REG_EXTENDED) != 0 {
                                    L_ERE
                                } else {
                                    L_BRE
                                },
                            );
                            RET!(v, b']' as c_int);
                        }
                    }
                    _ if c == CHR!(b'\\') => {
                        NOTE(v, REG_UBBS);
                        if (*v).cflags & REG_ADVF == 0 {
                            RETV!(v, PLAIN, c);
                        }
                        NOTE(v, REG_UNONPOSIX);
                        if ATEOS(v) {
                            FAILW!(v, REG_EESCAPE);
                        }
                        if lexescape(v) == 0 {
                            return 0;
                        }
                        match (*v).nexttype {
                            /* not all escapes okay here */
                            PLAIN | CCLASSS | CCLASSC => {
                                return 1;
                            }
                            _ => {}
                        }
                        /* not one of the acceptable escapes */
                        FAILW!(v, REG_EESCAPE);
                    }
                    _ if c == CHR!(b'-') => {
                        if LASTTYPE(v, b'[' as c_int) || NEXT1(v, b']' as c_int) {
                            RETV!(v, PLAIN, c);
                        } else {
                            RETV!(v, RANGE, c);
                        }
                    }
                    _ if c == CHR!(b'[') => {
                        if ATEOS(v) {
                            FAILW!(v, REG_EBRACK);
                        }
                        let x: chr = *(*v).now;
                        (*v).now = (*v).now.add(1);
                        match x {
                            _ if x == CHR!(b'.') => {
                                INTOCON(v, L_CEL);
                                /* might or might not be locale-specific */
                                RET!(v, COLLEL);
                            }
                            _ if x == CHR!(b'=') => {
                                INTOCON(v, L_ECL);
                                NOTE(v, REG_ULOCALE);
                                RET!(v, ECLASS);
                            }
                            _ if x == CHR!(b':') => {
                                INTOCON(v, L_CCL);
                                NOTE(v, REG_ULOCALE);
                                RET!(v, CCLASS);
                            }
                            _ => {
                                /* oops */
                                (*v).now = (*v).now.sub(1);
                                RETV!(v, PLAIN, c);
                            }
                        }
                        /* assert(NOTREACHED): every case above returns */
                    }
                    _ => {
                        RETV!(v, PLAIN, c);
                    }
                }
                /* assert(NOTREACHED): every case above returns */
            }
            L_CEL => {
                /* collating elements are easy */
                if c == CHR!(b'.') && NEXT1(v, b']' as c_int) {
                    (*v).now = (*v).now.add(1);
                    INTOCON(v, L_BRACK);
                    RETV!(v, END, b'.' as chr);
                } else {
                    RETV!(v, PLAIN, c);
                }
            }
            L_ECL => {
                /* ditto equivalence classes */
                if c == CHR!(b'=') && NEXT1(v, b']' as c_int) {
                    (*v).now = (*v).now.add(1);
                    INTOCON(v, L_BRACK);
                    RETV!(v, END, b'=' as chr);
                } else {
                    RETV!(v, PLAIN, c);
                }
            }
            L_CCL => {
                /* ditto character classes */
                if c == CHR!(b':') && NEXT1(v, b']' as c_int) {
                    (*v).now = (*v).now.add(1);
                    INTOCON(v, L_BRACK);
                    RETV!(v, END, b':' as chr);
                } else {
                    RETV!(v, PLAIN, c);
                }
            }
            _ => {
                Assert!(NOTREACHED != 0);
            }
        }

        /* that got rid of everything except EREs and AREs */
        Assert!(INCON(v, L_ERE));

        /* deal with EREs and AREs, except for backslashes */
        match c {
            _ if c == CHR!(b'|') => {
                RET!(v, b'|' as c_int);
            }
            _ if c == CHR!(b'*') => {
                if ((*v).cflags & REG_ADVF) != 0 && NEXT1(v, b'?' as c_int) {
                    (*v).now = (*v).now.add(1);
                    NOTE(v, REG_UNONPOSIX);
                    RETV!(v, b'*' as c_int, 0);
                }
                RETV!(v, b'*' as c_int, 1);
            }
            _ if c == CHR!(b'+') => {
                if ((*v).cflags & REG_ADVF) != 0 && NEXT1(v, b'?' as c_int) {
                    (*v).now = (*v).now.add(1);
                    NOTE(v, REG_UNONPOSIX);
                    RETV!(v, b'+' as c_int, 0);
                }
                RETV!(v, b'+' as c_int, 1);
            }
            _ if c == CHR!(b'?') => {
                if ((*v).cflags & REG_ADVF) != 0 && NEXT1(v, b'?' as c_int) {
                    (*v).now = (*v).now.add(1);
                    NOTE(v, REG_UNONPOSIX);
                    RETV!(v, b'?' as c_int, 0);
                }
                RETV!(v, b'?' as c_int, 1);
            }
            _ if c == CHR!(b'{') => {
                /* bounds start or plain character */
                if (*v).cflags & REG_EXPANDED != 0 {
                    skip(v);
                }
                if ATEOS(v) || iscdigit(*(*v).now) == 0 {
                    NOTE(v, REG_UBRACES);
                    NOTE(v, REG_UUNSPEC);
                    RETV!(v, PLAIN, c);
                } else {
                    NOTE(v, REG_UBOUNDS);
                    INTOCON(v, L_EBND);
                    RET!(v, b'{' as c_int);
                }
                /* assert(NOTREACHED): both branches return */
            }
            _ if c == CHR!(b'(') => {
                /* parenthesis, or advanced extension */
                if ((*v).cflags & REG_ADVF) != 0 && NEXT1(v, b'?' as c_int) {
                    NOTE(v, REG_UNONPOSIX);
                    (*v).now = (*v).now.add(1);
                    if ATEOS(v) {
                        FAILW!(v, REG_BADRPT);
                    }
                    let x: chr = *(*v).now;
                    (*v).now = (*v).now.add(1);
                    match x {
                        _ if x == CHR!(b':') => {
                            /* non-capturing paren */
                            RETV!(v, b'(' as c_int, 0);
                        }
                        _ if x == CHR!(b'#') => {
                            /* comment */
                            while !ATEOS(v) && *(*v).now != CHR!(b')') {
                                (*v).now = (*v).now.add(1);
                            }
                            if !ATEOS(v) {
                                (*v).now = (*v).now.add(1);
                            }
                            Assert!((*v).nexttype == (*v).lasttype);
                            continue 'next_restart;
                        }
                        _ if x == CHR!(b'=') => {
                            /* positive lookahead */
                            NOTE(v, REG_ULOOKAROUND);
                            RETV!(v, LACON, LATYPE_AHEAD_POS as chr);
                        }
                        _ if x == CHR!(b'!') => {
                            /* negative lookahead */
                            NOTE(v, REG_ULOOKAROUND);
                            RETV!(v, LACON, LATYPE_AHEAD_NEG as chr);
                        }
                        _ if x == CHR!(b'<') => {
                            if ATEOS(v) {
                                FAILW!(v, REG_BADRPT);
                            }
                            let y: chr = *(*v).now;
                            (*v).now = (*v).now.add(1);
                            match y {
                                _ if y == CHR!(b'=') => {
                                    /* positive lookbehind */
                                    NOTE(v, REG_ULOOKAROUND);
                                    RETV!(v, LACON, LATYPE_BEHIND_POS as chr);
                                }
                                _ if y == CHR!(b'!') => {
                                    /* negative lookbehind */
                                    NOTE(v, REG_ULOOKAROUND);
                                    RETV!(v, LACON, LATYPE_BEHIND_NEG as chr);
                                }
                                _ => {
                                    FAILW!(v, REG_BADRPT);
                                }
                            }
                            /* assert(NOTREACHED): every case above returns */
                        }
                        _ => {
                            FAILW!(v, REG_BADRPT);
                        }
                    }
                    /* assert(NOTREACHED): every case above returns or restarts */
                }
                RETV!(v, b'(' as c_int, 1);
            }
            _ if c == CHR!(b')') => {
                if LASTTYPE(v, b'(' as c_int) {
                    NOTE(v, REG_UUNSPEC);
                }
                RETV!(v, b')' as c_int, c);
            }
            _ if c == CHR!(b'[') => {
                /* easy except for [[:<:]] and [[:>:]] */
                if HAVE(v, 6)
                    && *(*v).now.add(0) == CHR!(b'[')
                    && *(*v).now.add(1) == CHR!(b':')
                    && (*(*v).now.add(2) == CHR!(b'<') || *(*v).now.add(2) == CHR!(b'>'))
                    && *(*v).now.add(3) == CHR!(b':')
                    && *(*v).now.add(4) == CHR!(b']')
                    && *(*v).now.add(5) == CHR!(b']')
                {
                    c = *(*v).now.add(2);
                    (*v).now = (*v).now.add(6);
                    NOTE(v, REG_UNONPOSIX);
                    RET!(
                        v,
                        if c == CHR!(b'<') {
                            b'<' as c_int
                        } else {
                            b'>' as c_int
                        }
                    );
                }
                INTOCON(v, L_BRACK);
                if NEXT1(v, b'^' as c_int) {
                    (*v).now = (*v).now.add(1);
                    RETV!(v, b'[' as c_int, 0);
                }
                RETV!(v, b'[' as c_int, 1);
            }
            _ if c == CHR!(b'.') => {
                RET!(v, b'.' as c_int);
            }
            _ if c == CHR!(b'^') => {
                RET!(v, b'^' as c_int);
            }
            _ if c == CHR!(b'$') => {
                RET!(v, b'$' as c_int);
            }
            _ if c == CHR!(b'\\') => {
                /* mostly punt backslashes to code below */
                if ATEOS(v) {
                    FAILW!(v, REG_EESCAPE);
                }
            }
            _ => {
                /* ordinary character */
                RETV!(v, PLAIN, c);
            }
        }

        /* ERE/ARE backslash handling; backslash already eaten */
        Assert!(!ATEOS(v));
        if (*v).cflags & REG_ADVF == 0 {
            /* only AREs have non-trivial escapes */
            if iscalnum(*(*v).now) != 0 {
                NOTE(v, REG_UBSALNUM);
                NOTE(v, REG_UUNSPEC);
            }
            RETV!(v, PLAIN, {
                let x: chr = *(*v).now;
                (*v).now = (*v).now.add(1);
                x
            });
        }
        return lexescape(v);
    }
}

/*
 * lexescape - parse an ARE backslash escape (backslash already eaten)
 *
 * This is used for ARE backslashes both normally and inside bracket
 * expressions.  In the latter case, not all escape types are allowed,
 * but the caller must reject unwanted ones after we return.
 */
pub(crate) unsafe fn lexescape(v: *mut vars) -> c_int {
    let mut c: chr;
    static alert: [chr; 5] = [CHR!(b'a'), CHR!(b'l'), CHR!(b'e'), CHR!(b'r'), CHR!(b't')];
    static esc: [chr; 3] = [CHR!(b'E'), CHR!(b'S'), CHR!(b'C')];
    let save: *const chr;

    Assert!((*v).cflags & REG_ADVF != 0);

    Assert!(!ATEOS(v));
    c = *(*v).now;
    (*v).now = (*v).now.add(1);

    /* if it's not alphanumeric ASCII, treat it as a plain character */
    if !(b'a' as chr <= c && c <= b'z' as chr)
        && !(b'A' as chr <= c && c <= b'Z' as chr)
        && !(b'0' as chr <= c && c <= b'9' as chr)
    {
        RETV!(v, PLAIN, c);
    }

    NOTE(v, REG_UNONPOSIX);
    match c {
        _ if c == CHR!(b'a') => {
            RETV!(
                v,
                PLAIN,
                chrnamed(v, alert.as_ptr(), ENDOF(&alert), CHR!(b'\x07'))
            );
        }
        _ if c == CHR!(b'A') => {
            RETV!(v, SBEGIN, 0);
        }
        _ if c == CHR!(b'b') => {
            RETV!(v, PLAIN, CHR!(b'\x08'));
        }
        _ if c == CHR!(b'B') => {
            RETV!(v, PLAIN, CHR!(b'\\'));
        }
        _ if c == CHR!(b'c') => {
            NOTE(v, REG_UUNPORT);
            if ATEOS(v) {
                FAILW!(v, REG_EESCAPE);
            }
            RETV!(v, PLAIN, {
                let x: chr = *(*v).now;
                (*v).now = (*v).now.add(1);
                (x & 0o37) as chr
            });
        }
        _ if c == CHR!(b'd') => {
            NOTE(v, REG_ULOCALE);
            RETV!(v, CCLASSS, CC_DIGIT as chr);
        }
        _ if c == CHR!(b'D') => {
            NOTE(v, REG_ULOCALE);
            RETV!(v, CCLASSC, CC_DIGIT as chr);
        }
        _ if c == CHR!(b'e') => {
            NOTE(v, REG_UUNPORT);
            RETV!(
                v,
                PLAIN,
                chrnamed(v, esc.as_ptr(), ENDOF(&esc), CHR!(b'\x1b'))
            );
        }
        _ if c == CHR!(b'f') => {
            RETV!(v, PLAIN, CHR!(b'\x0c'));
        }
        _ if c == CHR!(b'm') => {
            RET!(v, b'<' as c_int);
        }
        _ if c == CHR!(b'M') => {
            RET!(v, b'>' as c_int);
        }
        _ if c == CHR!(b'n') => {
            RETV!(v, PLAIN, CHR!(b'\n'));
        }
        _ if c == CHR!(b'r') => {
            RETV!(v, PLAIN, CHR!(b'\r'));
        }
        _ if c == CHR!(b's') => {
            NOTE(v, REG_ULOCALE);
            RETV!(v, CCLASSS, CC_SPACE as chr);
        }
        _ if c == CHR!(b'S') => {
            NOTE(v, REG_ULOCALE);
            RETV!(v, CCLASSC, CC_SPACE as chr);
        }
        _ if c == CHR!(b't') => {
            RETV!(v, PLAIN, CHR!(b'\t'));
        }
        _ if c == CHR!(b'u') => {
            c = lexdigits(v, 16, 4, 4);
            if ISERR(v) || !CHR_IS_IN_RANGE(c) {
                FAILW!(v, REG_EESCAPE);
            }
            RETV!(v, PLAIN, c);
        }
        _ if c == CHR!(b'U') => {
            c = lexdigits(v, 16, 8, 8);
            if ISERR(v) || !CHR_IS_IN_RANGE(c) {
                FAILW!(v, REG_EESCAPE);
            }
            RETV!(v, PLAIN, c);
        }
        _ if c == CHR!(b'v') => {
            RETV!(v, PLAIN, CHR!(b'\x0b'));
        }
        _ if c == CHR!(b'w') => {
            NOTE(v, REG_ULOCALE);
            RETV!(v, CCLASSS, CC_WORD as chr);
        }
        _ if c == CHR!(b'W') => {
            NOTE(v, REG_ULOCALE);
            RETV!(v, CCLASSC, CC_WORD as chr);
        }
        _ if c == CHR!(b'x') => {
            NOTE(v, REG_UUNPORT);
            c = lexdigits(v, 16, 1, 255); /* REs >255 long outside spec */
            if ISERR(v) || !CHR_IS_IN_RANGE(c) {
                FAILW!(v, REG_EESCAPE);
            }
            RETV!(v, PLAIN, c);
        }
        _ if c == CHR!(b'y') => {
            NOTE(v, REG_ULOCALE);
            RETV!(v, WBDRY, 0);
        }
        _ if c == CHR!(b'Y') => {
            NOTE(v, REG_ULOCALE);
            RETV!(v, NWBDRY, 0);
        }
        _ if c == CHR!(b'Z') => {
            RETV!(v, SEND, 0);
        }
        _ if c == CHR!(b'1')
            || c == CHR!(b'2')
            || c == CHR!(b'3')
            || c == CHR!(b'4')
            || c == CHR!(b'5')
            || c == CHR!(b'6')
            || c == CHR!(b'7')
            || c == CHR!(b'8')
            || c == CHR!(b'9')
            || c == CHR!(b'0') =>
        {
            /* cases '1' to '9' fall through into case '0' */
            if c != CHR!(b'0') {
                save = (*v).now;
                (*v).now = (*v).now.sub(1); /* put first digit back */
                c = lexdigits(v, 10, 1, 255); /* REs >255 long outside spec */
                if ISERR(v) {
                    FAILW!(v, REG_EESCAPE);
                }
                /* ugly heuristic (first test is "exactly 1 digit?") */
                if (*v).now == save || (c as c_int > 0 && c as c_int <= (*v).nsubexp) {
                    NOTE(v, REG_UBACKREF);
                    RETV!(v, BACKREF, c);
                }
                /* oops, doesn't look like it's a backref after all... */
                (*v).now = save;
                /* and fall through into octal number */
            }
            /* case CHR('0'): */
            NOTE(v, REG_UUNPORT);
            (*v).now = (*v).now.sub(1); /* put first digit back */
            c = lexdigits(v, 8, 1, 3);
            if ISERR(v) {
                FAILW!(v, REG_EESCAPE);
            }
            if c > 0xff {
                /* out of range, so we handled one digit too much */
                (*v).now = (*v).now.sub(1);
                c >>= 3;
            }
            RETV!(v, PLAIN, c);
        }
        _ => {
            /*
             * Throw an error for unrecognized ASCII alpha escape sequences,
             * which reserves them for future use if needed.
             */
            FAILW!(v, REG_EESCAPE);
        }
    }
    /* assert(NOTREACHED): every case above returns */
}

/*
 * lexdigits - slurp up digits and return chr value
 *
 * This does not account for overflow; callers should range-check the result
 * if maxlen is large enough to make that possible.
 */
pub(crate) unsafe fn lexdigits(v: *mut vars, base: c_int, minlen: c_int, maxlen: c_int) -> chr /* chr value; errors signalled via ERR */
{
    let mut n: uchr; /* unsigned to avoid overflow misbehavior */
    let mut len: c_int;
    let mut c: chr;
    let mut d: c_int;
    let ub: uchr = base as uchr;

    n = 0;
    len = 0;
    while len < maxlen && !ATEOS(v) {
        c = *(*v).now;
        (*v).now = (*v).now.add(1);
        match c {
            _ if c == CHR!(b'0')
                || c == CHR!(b'1')
                || c == CHR!(b'2')
                || c == CHR!(b'3')
                || c == CHR!(b'4')
                || c == CHR!(b'5')
                || c == CHR!(b'6')
                || c == CHR!(b'7')
                || c == CHR!(b'8')
                || c == CHR!(b'9') =>
            {
                d = DIGITVAL(c) as c_int;
            }
            _ if c == CHR!(b'a') || c == CHR!(b'A') => {
                d = 10;
            }
            _ if c == CHR!(b'b') || c == CHR!(b'B') => {
                d = 11;
            }
            _ if c == CHR!(b'c') || c == CHR!(b'C') => {
                d = 12;
            }
            _ if c == CHR!(b'd') || c == CHR!(b'D') => {
                d = 13;
            }
            _ if c == CHR!(b'e') || c == CHR!(b'E') => {
                d = 14;
            }
            _ if c == CHR!(b'f') || c == CHR!(b'F') => {
                d = 15;
            }
            _ => {
                (*v).now = (*v).now.sub(1); /* oops, not a digit at all */
                d = -1;
            }
        }

        if d >= base {
            /* not a plausible digit */
            (*v).now = (*v).now.sub(1);
            d = -1;
        }
        if d < 0 {
            break; /* NOTE BREAK OUT */
        }
        n = n.wrapping_mul(ub).wrapping_add(d as uchr);
        len += 1;
    }
    if len < minlen {
        ERR(v, REG_EESCAPE);
    }

    n as chr
}

/*
 * brenext - get next BRE token
 *
 * This is much like EREs except for all the stupid backslashes and the
 * context-dependency of some things.
 */
pub(crate) unsafe fn brenext(v: *mut vars, mut c: chr) -> c_int /* 1 normal, 0 failure */ {
    match c {
        _ if c == CHR!(b'*') => {
            if LASTTYPE(v, EMPTY) || LASTTYPE(v, b'(' as c_int) || LASTTYPE(v, b'^' as c_int) {
                RETV!(v, PLAIN, c);
            }
            RETV!(v, b'*' as c_int, 1);
        }
        _ if c == CHR!(b'[') => {
            if HAVE(v, 6)
                && *(*v).now.add(0) == CHR!(b'[')
                && *(*v).now.add(1) == CHR!(b':')
                && (*(*v).now.add(2) == CHR!(b'<') || *(*v).now.add(2) == CHR!(b'>'))
                && *(*v).now.add(3) == CHR!(b':')
                && *(*v).now.add(4) == CHR!(b']')
                && *(*v).now.add(5) == CHR!(b']')
            {
                c = *(*v).now.add(2);
                (*v).now = (*v).now.add(6);
                NOTE(v, REG_UNONPOSIX);
                RET!(
                    v,
                    if c == CHR!(b'<') {
                        b'<' as c_int
                    } else {
                        b'>' as c_int
                    }
                );
            }
            INTOCON(v, L_BRACK);
            if NEXT1(v, b'^' as c_int) {
                (*v).now = (*v).now.add(1);
                RETV!(v, b'[' as c_int, 0);
            }
            RETV!(v, b'[' as c_int, 1);
        }
        _ if c == CHR!(b'.') => {
            RET!(v, b'.' as c_int);
        }
        _ if c == CHR!(b'^') => {
            if LASTTYPE(v, EMPTY) {
                RET!(v, b'^' as c_int);
            }
            if LASTTYPE(v, b'(' as c_int) {
                NOTE(v, REG_UUNSPEC);
                RET!(v, b'^' as c_int);
            }
            RETV!(v, PLAIN, c);
        }
        _ if c == CHR!(b'$') => {
            if (*v).cflags & REG_EXPANDED != 0 {
                skip(v);
            }
            if ATEOS(v) {
                RET!(v, b'$' as c_int);
            }
            if NEXT2(v, b'\\' as c_int, b')' as c_int) {
                NOTE(v, REG_UUNSPEC);
                RET!(v, b'$' as c_int);
            }
            RETV!(v, PLAIN, c);
        }
        _ if c == CHR!(b'\\') => { /* see below */ }
        _ => {
            RETV!(v, PLAIN, c);
        }
    }

    Assert!(c == CHR!(b'\\'));

    if ATEOS(v) {
        FAILW!(v, REG_EESCAPE);
    }

    c = *(*v).now;
    (*v).now = (*v).now.add(1);
    match c {
        _ if c == CHR!(b'{') => {
            INTOCON(v, L_BBND);
            NOTE(v, REG_UBOUNDS);
            RET!(v, b'{' as c_int);
        }
        _ if c == CHR!(b'(') => {
            RETV!(v, b'(' as c_int, 1);
        }
        _ if c == CHR!(b')') => {
            RETV!(v, b')' as c_int, c);
        }
        _ if c == CHR!(b'<') => {
            NOTE(v, REG_UNONPOSIX);
            RET!(v, b'<' as c_int);
        }
        _ if c == CHR!(b'>') => {
            NOTE(v, REG_UNONPOSIX);
            RET!(v, b'>' as c_int);
        }
        _ if c == CHR!(b'1')
            || c == CHR!(b'2')
            || c == CHR!(b'3')
            || c == CHR!(b'4')
            || c == CHR!(b'5')
            || c == CHR!(b'6')
            || c == CHR!(b'7')
            || c == CHR!(b'8')
            || c == CHR!(b'9') =>
        {
            NOTE(v, REG_UBACKREF);
            RETV!(v, BACKREF, DIGITVAL(c) as chr);
        }
        _ => {
            if iscalnum(c) != 0 {
                NOTE(v, REG_UBSALNUM);
                NOTE(v, REG_UUNSPEC);
            }
            RETV!(v, PLAIN, c);
        }
    }

    /* assert(NOTREACHED); return 0;: every case above returns */
}

/*
 * skip - skip white space and comments in expanded form
 */
pub(crate) unsafe fn skip(v: *mut vars) {
    let start: *const chr = (*v).now;

    Assert!((*v).cflags & REG_EXPANDED != 0);

    loop {
        while !ATEOS(v) && iscspace(*(*v).now) != 0 {
            (*v).now = (*v).now.add(1);
        }
        if ATEOS(v) || *(*v).now != CHR!(b'#') {
            break; /* NOTE BREAK OUT */
        }
        Assert!(NEXT1(v, b'#' as c_int));
        while !ATEOS(v) && *(*v).now != CHR!(b'\n') {
            (*v).now = (*v).now.add(1);
        }
        /* leave the newline to be picked up by the iscspace loop */
    }

    if (*v).now != start {
        NOTE(v, REG_UNONPOSIX);
    }
}

/*
 * newline - return the chr for a newline
 *
 * This helps confine use of CHR to this source file.
 */
pub(crate) unsafe fn newline() -> chr {
    CHR!(b'\n')
}

/*
 * chrnamed - return the chr known by a given (chr string) name
 *
 * The code is a bit clumsy, but this routine gets only such specialized
 * use that it hardly matters.
 */
pub(crate) unsafe fn chrnamed(
    v: *mut vars,
    startp: *const chr, /* start of name */
    endp: *const chr,   /* just past end of name */
    lastresort: chr,    /* what to return if name lookup fails */
) -> chr {
    let c: chr;
    let errsave: c_int;
    let e: c_int;
    let cv: *mut cvec;

    errsave = (*v).err;
    (*v).err = 0;
    c = element(v, startp, endp);
    e = (*v).err;
    (*v).err = errsave;

    if e != 0 {
        return lastresort;
    }

    cv = range(v, c, c, 0);
    if (*cv).nchrs == 0 {
        return lastresort;
    }
    *(*cv).chrs.add(0)
}
