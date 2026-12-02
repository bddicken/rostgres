/*
 * regerror - error-code expansion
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
 * src/backend/regex/regerror.rs
 *
 * Ported from regerror.c.
 *
 */

use core::ffi::*;

use pg_sys::libc::{atoi, memcpy, strcmp, strcpy, strlen};
use pg_sys::*;

pg_check_decl!(pg_regerror(_, _, _, _));

/* unknown-error explanation */
const unk: &[u8] = b"*** unknown regex error code 0x%x ***\0";

/*
 * The C passes unk to sprintf() as the format.  sprintf! takes the format
 * as a literal, to check it against the arguments, so the literal is written
 * out at the call; this checks that it is unk.
 */
const unk_literal: &CStr = c"*** unknown regex error code 0x%x ***";
const _: () = {
    let a: &[u8] = unk;
    let b: &[u8] = unk_literal.to_bytes_with_nul();
    assert!(a.len() == b.len());
    let mut i: usize = 0;
    while i < a.len() {
        assert!(a[i] == b[i]);
        i += 1;
    }
};

/* struct to map among codes, code names, and explanations */
struct rerr {
    code: c_int,
    name: *const c_char,
    explain: *const c_char,
}

/*
 * A Rust static must be Sync, which a struct of raw pointers is not by
 * default; each pointer here points to a string literal and nothing writes
 * through it.
 */
struct Rerrs([rerr; 21]);

unsafe impl Sync for Rerrs {}

static rerrs: Rerrs = Rerrs([
    /* the actual table is built from regex.h */
    /* (the rows of regex/regerrs.h, in order) */
    rerr {
        code: REG_OKAY,
        name: c"REG_OKAY".as_ptr(),
        explain: c"no errors detected".as_ptr(),
    },
    rerr {
        code: REG_NOMATCH,
        name: c"REG_NOMATCH".as_ptr(),
        explain: c"failed to match".as_ptr(),
    },
    rerr {
        code: REG_BADPAT,
        name: c"REG_BADPAT".as_ptr(),
        explain: c"invalid regexp (reg version 0.8)".as_ptr(),
    },
    rerr {
        code: REG_ECOLLATE,
        name: c"REG_ECOLLATE".as_ptr(),
        explain: c"invalid collating element".as_ptr(),
    },
    rerr {
        code: REG_ECTYPE,
        name: c"REG_ECTYPE".as_ptr(),
        explain: c"invalid character class".as_ptr(),
    },
    rerr {
        code: REG_EESCAPE,
        name: c"REG_EESCAPE".as_ptr(),
        explain: c"invalid escape \\ sequence".as_ptr(),
    },
    rerr {
        code: REG_ESUBREG,
        name: c"REG_ESUBREG".as_ptr(),
        explain: c"invalid backreference number".as_ptr(),
    },
    rerr {
        code: REG_EBRACK,
        name: c"REG_EBRACK".as_ptr(),
        explain: c"brackets [] not balanced".as_ptr(),
    },
    rerr {
        code: REG_EPAREN,
        name: c"REG_EPAREN".as_ptr(),
        explain: c"parentheses () not balanced".as_ptr(),
    },
    rerr {
        code: REG_EBRACE,
        name: c"REG_EBRACE".as_ptr(),
        explain: c"braces {} not balanced".as_ptr(),
    },
    rerr {
        code: REG_BADBR,
        name: c"REG_BADBR".as_ptr(),
        explain: c"invalid repetition count(s)".as_ptr(),
    },
    rerr {
        code: REG_ERANGE,
        name: c"REG_ERANGE".as_ptr(),
        explain: c"invalid character range".as_ptr(),
    },
    rerr {
        code: REG_ESPACE,
        name: c"REG_ESPACE".as_ptr(),
        explain: c"out of memory".as_ptr(),
    },
    rerr {
        code: REG_BADRPT,
        name: c"REG_BADRPT".as_ptr(),
        explain: c"quantifier operand invalid".as_ptr(),
    },
    rerr {
        code: REG_ASSERT,
        name: c"REG_ASSERT".as_ptr(),
        explain: c"\"cannot happen\" -- you found a bug".as_ptr(),
    },
    rerr {
        code: REG_INVARG,
        name: c"REG_INVARG".as_ptr(),
        explain: c"invalid argument to regex function".as_ptr(),
    },
    rerr {
        code: REG_MIXED,
        name: c"REG_MIXED".as_ptr(),
        explain: c"character widths of regex and string differ".as_ptr(),
    },
    rerr {
        code: REG_BADOPT,
        name: c"REG_BADOPT".as_ptr(),
        explain: c"invalid embedded option".as_ptr(),
    },
    rerr {
        code: REG_ETOOBIG,
        name: c"REG_ETOOBIG".as_ptr(),
        explain: c"regular expression is too complex".as_ptr(),
    },
    rerr {
        code: REG_ECOLORS,
        name: c"REG_ECOLORS".as_ptr(),
        explain: c"too many colors".as_ptr(),
    },
    rerr {
        code: -1,
        name: c"".as_ptr(),
        explain: c"oops".as_ptr(),
    }, /* explanation special-cased in code */
]);

/*
 * pg_regerror - the interface to error numbers
 */
/* ARGSUSED */
#[allow(unused_variables)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_regerror(
    errcode: c_int,       /* error code, or REG_ATOI or REG_ITOA */
    preg: *const regex_t, /* associated regex_t (unused at present) */
    errbuf: *mut c_char,  /* result buffer (unless errbuf_size==0) */
    errbuf_size: usize,   /* available space in errbuf, can be 0 */
) -> usize /* actual space needed (including NUL) */ {
    let mut r: *const rerr;
    let msg: *const c_char;
    /* uninitialized in the C */
    let mut convbuf: [c_char; unk.len() + 50] = [0; unk.len() + 50]; /* 50 = plenty for int */
    let len: usize;
    let icode: c_int;

    match errcode {
        REG_ATOI => {
            /* convert name to number */
            r = rerrs.0.as_ptr();
            while (*r).code >= 0 {
                if strcmp((*r).name, errbuf) == 0 {
                    break;
                }
                r = r.add(1);
            }
            sprintf!(convbuf.as_mut_ptr(), "%d", (*r).code); /* -1 for unknown */
            msg = convbuf.as_ptr();
        }
        REG_ITOA => {
            /* convert number to name */
            icode = atoi(errbuf); /* not our problem if this fails */
            r = rerrs.0.as_ptr();
            while (*r).code >= 0 {
                if (*r).code == icode {
                    break;
                }
                r = r.add(1);
            }
            if (*r).code >= 0 {
                msg = (*r).name;
            } else {
                /* unknown; tell him the number */
                sprintf!(convbuf.as_mut_ptr(), "REG_%u", icode as c_uint);
                msg = convbuf.as_ptr();
            }
        }
        _ => {
            /* a real, normal error code */
            r = rerrs.0.as_ptr();
            while (*r).code >= 0 {
                if (*r).code == errcode {
                    break;
                }
                r = r.add(1);
            }
            if (*r).code >= 0 {
                msg = (*r).explain;
            } else {
                /* unknown; say so */
                /* unk; the %x conversion reads the int as unsigned */
                sprintf!(
                    convbuf.as_mut_ptr(),
                    "*** unknown regex error code 0x%x ***",
                    errcode as c_uint
                );
                msg = convbuf.as_ptr();
            }
        }
    }

    len = strlen(msg) + 1; /* space needed, including NUL */
    if errbuf_size > 0 {
        if errbuf_size > len {
            strcpy(errbuf, msg);
        } else {
            /* truncate to fit */
            memcpy(errbuf.cast(), msg.cast(), errbuf_size - 1);
            *errbuf.add(errbuf_size - 1) = 0;
        }
    }

    len
}
