/*
 * regc_locale.c --
 *
 *	This file contains locale-specific regexp routines.
 *	This file is #included by regcomp.c.
 *
 * Copyright (c) 1998 by Scriptics Corporation.
 *
 * This software is copyrighted by the Regents of the University of
 * California, Sun Microsystems, Inc., Scriptics Corporation, ActiveState
 * Corporation and other parties.  The following terms apply to all files
 * associated with the software unless explicitly disclaimed in
 * individual files.
 *
 * The authors hereby grant permission to use, copy, modify, distribute,
 * and license this software and its documentation for any purpose, provided
 * that existing copyright notices are retained in all copies and that this
 * notice is included verbatim in any distributions. No written agreement,
 * license, or royalty fee is required for any of the authorized uses.
 * Modifications to this software may be copyrighted by their authors
 * and need not follow the licensing terms described here, provided that
 * the new terms are clearly indicated on the first page of each file where
 * they apply.
 *
 * IN NO EVENT SHALL THE AUTHORS OR DISTRIBUTORS BE LIABLE TO ANY PARTY
 * FOR DIRECT, INDIRECT, SPECIAL, INCIDENTAL, OR CONSEQUENTIAL DAMAGES
 * ARISING OUT OF THE USE OF THIS SOFTWARE, ITS DOCUMENTATION, OR ANY
 * DERIVATIVES THEREOF, EVEN IF THE AUTHORS HAVE BEEN ADVISED OF THE
 * POSSIBILITY OF SUCH DAMAGE.
 *
 * THE AUTHORS AND DISTRIBUTORS SPECIFICALLY DISCLAIM ANY WARRANTIES,
 * INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY,
 * FITNESS FOR A PARTICULAR PURPOSE, AND NON-INFRINGEMENT.  THIS SOFTWARE
 * IS PROVIDED ON AN "AS IS" BASIS, AND THE AUTHORS AND DISTRIBUTORS HAVE
 * NO OBLIGATION TO PROVIDE MAINTENANCE, SUPPORT, UPDATES, ENHANCEMENTS, OR
 * MODIFICATIONS.
 *
 * GOVERNMENT USE: If you are acquiring this software on behalf of the
 * U.S. government, the Government shall have only "Restricted Rights"
 * in the software and related documentation as defined in the Federal
 * Acquisition Regulations (FARs) in Clause 52.227.19 (c) (2).  If you
 * are acquiring the software on behalf of the Department of Defense, the
 * software shall be classified as "Commercial Computer Software" and the
 * Government shall have only "Restricted Rights" as defined in Clause
 * 252.227-7013 (c) (1) of DFARs.  Notwithstanding the foregoing, the
 * authors grant the U.S. Government and others acting in its behalf
 * permission to use and distribute the software in accordance with the
 * terms specified in this license.
 *
 * src/backend/regex/regc_locale.rs
 *
 * Ported from regc_locale.c.
 *
 * Port notes.
 *
 * regc_locale.c is #included by regcomp.c; see the notes at the top of
 * regcomp.rs for how the unit is laid out.  cmp() and casecmp() have the C
 * ABI, because they are stored in guts.compare.  cclass_column_index() is
 * called by regc_color.c.  The tables cnames[] and classNames[] hold
 * pointers to string literals; a Rust static must be Sync, which raw
 * pointers are not, so each table is wrapped in a struct marked Sync
 * (nothing writes through the pointers).  The C's character literals in
 * cnames[] are written as octal (0o...) where the C writes an octal escape,
 * and as hexadecimal where the C writes an escape Rust has no byte literal
 * for ('\b', '\v', '\f').
 */

use core::ffi::*;
use core::mem::size_of;
use core::ptr::{null, null_mut};

use pg_sys::libc::{memcmp, strlen};
use pg_sys::*;

use crate::regc_cvec::{addchr, addrange, getcvec};
use crate::regc_pg_locale::{
    regc_ctype_get_cache, regc_wc_isalnum, regc_wc_isalpha, regc_wc_isdigit, regc_wc_isgraph,
    regc_wc_islower, regc_wc_isprint, regc_wc_ispunct, regc_wc_isspace, regc_wc_isupper,
    regc_wc_isword, regc_wc_tolower, regc_wc_toupper,
};
use crate::regcomp::{ERR, NOERRN, NOTE, vars};

/* ASCII character-name table */

struct cname {
    name: *const c_char,
    code: c_char,
}

/* the table, as a Sync wrapper (see the port notes) */
struct Cnames([cname; 96]);

unsafe impl Sync for Cnames {}

static cnames: Cnames = Cnames([
    cname {
        name: c"NUL".as_ptr(),
        code: b'\0' as c_char,
    },
    cname {
        name: c"SOH".as_ptr(),
        code: 0o001 as c_char,
    },
    cname {
        name: c"STX".as_ptr(),
        code: 0o002 as c_char,
    },
    cname {
        name: c"ETX".as_ptr(),
        code: 0o003 as c_char,
    },
    cname {
        name: c"EOT".as_ptr(),
        code: 0o004 as c_char,
    },
    cname {
        name: c"ENQ".as_ptr(),
        code: 0o005 as c_char,
    },
    cname {
        name: c"ACK".as_ptr(),
        code: 0o006 as c_char,
    },
    cname {
        name: c"BEL".as_ptr(),
        code: 0o007 as c_char,
    },
    cname {
        name: c"alert".as_ptr(),
        code: 0o007 as c_char,
    },
    cname {
        name: c"BS".as_ptr(),
        code: 0o010 as c_char,
    },
    cname {
        name: c"backspace".as_ptr(),
        code: 0x08 as c_char, /* '\b' */
    },
    cname {
        name: c"HT".as_ptr(),
        code: 0o011 as c_char,
    },
    cname {
        name: c"tab".as_ptr(),
        code: b'\t' as c_char,
    },
    cname {
        name: c"LF".as_ptr(),
        code: 0o012 as c_char,
    },
    cname {
        name: c"newline".as_ptr(),
        code: b'\n' as c_char,
    },
    cname {
        name: c"VT".as_ptr(),
        code: 0o013 as c_char,
    },
    cname {
        name: c"vertical-tab".as_ptr(),
        code: 0x0b as c_char, /* '\v' */
    },
    cname {
        name: c"FF".as_ptr(),
        code: 0o014 as c_char,
    },
    cname {
        name: c"form-feed".as_ptr(),
        code: 0x0c as c_char, /* '\f' */
    },
    cname {
        name: c"CR".as_ptr(),
        code: 0o015 as c_char,
    },
    cname {
        name: c"carriage-return".as_ptr(),
        code: b'\r' as c_char,
    },
    cname {
        name: c"SO".as_ptr(),
        code: 0o016 as c_char,
    },
    cname {
        name: c"SI".as_ptr(),
        code: 0o017 as c_char,
    },
    cname {
        name: c"DLE".as_ptr(),
        code: 0o020 as c_char,
    },
    cname {
        name: c"DC1".as_ptr(),
        code: 0o021 as c_char,
    },
    cname {
        name: c"DC2".as_ptr(),
        code: 0o022 as c_char,
    },
    cname {
        name: c"DC3".as_ptr(),
        code: 0o023 as c_char,
    },
    cname {
        name: c"DC4".as_ptr(),
        code: 0o024 as c_char,
    },
    cname {
        name: c"NAK".as_ptr(),
        code: 0o025 as c_char,
    },
    cname {
        name: c"SYN".as_ptr(),
        code: 0o026 as c_char,
    },
    cname {
        name: c"ETB".as_ptr(),
        code: 0o027 as c_char,
    },
    cname {
        name: c"CAN".as_ptr(),
        code: 0o030 as c_char,
    },
    cname {
        name: c"EM".as_ptr(),
        code: 0o031 as c_char,
    },
    cname {
        name: c"SUB".as_ptr(),
        code: 0o032 as c_char,
    },
    cname {
        name: c"ESC".as_ptr(),
        code: 0o033 as c_char,
    },
    cname {
        name: c"IS4".as_ptr(),
        code: 0o034 as c_char,
    },
    cname {
        name: c"FS".as_ptr(),
        code: 0o034 as c_char,
    },
    cname {
        name: c"IS3".as_ptr(),
        code: 0o035 as c_char,
    },
    cname {
        name: c"GS".as_ptr(),
        code: 0o035 as c_char,
    },
    cname {
        name: c"IS2".as_ptr(),
        code: 0o036 as c_char,
    },
    cname {
        name: c"RS".as_ptr(),
        code: 0o036 as c_char,
    },
    cname {
        name: c"IS1".as_ptr(),
        code: 0o037 as c_char,
    },
    cname {
        name: c"US".as_ptr(),
        code: 0o037 as c_char,
    },
    cname {
        name: c"space".as_ptr(),
        code: b' ' as c_char,
    },
    cname {
        name: c"exclamation-mark".as_ptr(),
        code: b'!' as c_char,
    },
    cname {
        name: c"quotation-mark".as_ptr(),
        code: b'"' as c_char,
    },
    cname {
        name: c"number-sign".as_ptr(),
        code: b'#' as c_char,
    },
    cname {
        name: c"dollar-sign".as_ptr(),
        code: b'$' as c_char,
    },
    cname {
        name: c"percent-sign".as_ptr(),
        code: b'%' as c_char,
    },
    cname {
        name: c"ampersand".as_ptr(),
        code: b'&' as c_char,
    },
    cname {
        name: c"apostrophe".as_ptr(),
        code: b'\'' as c_char,
    },
    cname {
        name: c"left-parenthesis".as_ptr(),
        code: b'(' as c_char,
    },
    cname {
        name: c"right-parenthesis".as_ptr(),
        code: b')' as c_char,
    },
    cname {
        name: c"asterisk".as_ptr(),
        code: b'*' as c_char,
    },
    cname {
        name: c"plus-sign".as_ptr(),
        code: b'+' as c_char,
    },
    cname {
        name: c"comma".as_ptr(),
        code: b',' as c_char,
    },
    cname {
        name: c"hyphen".as_ptr(),
        code: b'-' as c_char,
    },
    cname {
        name: c"hyphen-minus".as_ptr(),
        code: b'-' as c_char,
    },
    cname {
        name: c"period".as_ptr(),
        code: b'.' as c_char,
    },
    cname {
        name: c"full-stop".as_ptr(),
        code: b'.' as c_char,
    },
    cname {
        name: c"slash".as_ptr(),
        code: b'/' as c_char,
    },
    cname {
        name: c"solidus".as_ptr(),
        code: b'/' as c_char,
    },
    cname {
        name: c"zero".as_ptr(),
        code: b'0' as c_char,
    },
    cname {
        name: c"one".as_ptr(),
        code: b'1' as c_char,
    },
    cname {
        name: c"two".as_ptr(),
        code: b'2' as c_char,
    },
    cname {
        name: c"three".as_ptr(),
        code: b'3' as c_char,
    },
    cname {
        name: c"four".as_ptr(),
        code: b'4' as c_char,
    },
    cname {
        name: c"five".as_ptr(),
        code: b'5' as c_char,
    },
    cname {
        name: c"six".as_ptr(),
        code: b'6' as c_char,
    },
    cname {
        name: c"seven".as_ptr(),
        code: b'7' as c_char,
    },
    cname {
        name: c"eight".as_ptr(),
        code: b'8' as c_char,
    },
    cname {
        name: c"nine".as_ptr(),
        code: b'9' as c_char,
    },
    cname {
        name: c"colon".as_ptr(),
        code: b':' as c_char,
    },
    cname {
        name: c"semicolon".as_ptr(),
        code: b';' as c_char,
    },
    cname {
        name: c"less-than-sign".as_ptr(),
        code: b'<' as c_char,
    },
    cname {
        name: c"equals-sign".as_ptr(),
        code: b'=' as c_char,
    },
    cname {
        name: c"greater-than-sign".as_ptr(),
        code: b'>' as c_char,
    },
    cname {
        name: c"question-mark".as_ptr(),
        code: b'?' as c_char,
    },
    cname {
        name: c"commercial-at".as_ptr(),
        code: b'@' as c_char,
    },
    cname {
        name: c"left-square-bracket".as_ptr(),
        code: b'[' as c_char,
    },
    cname {
        name: c"backslash".as_ptr(),
        code: b'\\' as c_char,
    },
    cname {
        name: c"reverse-solidus".as_ptr(),
        code: b'\\' as c_char,
    },
    cname {
        name: c"right-square-bracket".as_ptr(),
        code: b']' as c_char,
    },
    cname {
        name: c"circumflex".as_ptr(),
        code: b'^' as c_char,
    },
    cname {
        name: c"circumflex-accent".as_ptr(),
        code: b'^' as c_char,
    },
    cname {
        name: c"underscore".as_ptr(),
        code: b'_' as c_char,
    },
    cname {
        name: c"low-line".as_ptr(),
        code: b'_' as c_char,
    },
    cname {
        name: c"grave-accent".as_ptr(),
        code: b'`' as c_char,
    },
    cname {
        name: c"left-brace".as_ptr(),
        code: b'{' as c_char,
    },
    cname {
        name: c"left-curly-bracket".as_ptr(),
        code: b'{' as c_char,
    },
    cname {
        name: c"vertical-line".as_ptr(),
        code: b'|' as c_char,
    },
    cname {
        name: c"right-brace".as_ptr(),
        code: b'}' as c_char,
    },
    cname {
        name: c"right-curly-bracket".as_ptr(),
        code: b'}' as c_char,
    },
    cname {
        name: c"tilde".as_ptr(),
        code: b'~' as c_char,
    },
    cname {
        name: c"DEL".as_ptr(),
        code: 0o177 as c_char,
    },
    cname {
        name: null(),
        code: 0,
    },
]);

/* the table, as a Sync wrapper (see the port notes) */
struct ClassNames([*const c_char; NUM_CCLASSES as usize + 1]);

unsafe impl Sync for ClassNames {}

/*
 * The following array defines the valid character class names.
 * The entries must match enum char_classes in regguts.h.
 */
static classNames: ClassNames = ClassNames([
    c"alnum".as_ptr(),
    c"alpha".as_ptr(),
    c"ascii".as_ptr(),
    c"blank".as_ptr(),
    c"cntrl".as_ptr(),
    c"digit".as_ptr(),
    c"graph".as_ptr(),
    c"lower".as_ptr(),
    c"print".as_ptr(),
    c"punct".as_ptr(),
    c"space".as_ptr(),
    c"upper".as_ptr(),
    c"xdigit".as_ptr(),
    c"word".as_ptr(),
    null(),
]);

/*
 * We do not use the hard-wired Unicode classification tables that Tcl does.
 * This is because (a) we need to deal with other encodings besides Unicode,
 * and (b) we want to track the behavior of the libc locale routines as
 * closely as possible.  For example, it wouldn't be unreasonable for a
 * locale to not consider every Unicode letter as a letter.  So we build
 * character classification cvecs by asking libc, even for Unicode.
 */

/*
 * element - map collating-element name to chr
 */
pub(crate) unsafe fn element(
    v: *mut vars,       /* context */
    startp: *const chr, /* points to start of name */
    endp: *const chr,   /* points just past end of name */
) -> chr {
    let mut cn: *const cname;
    let len: usize;

    /* generic:  one-chr names stand for themselves */
    Assert!(startp < endp);
    len = endp.offset_from(startp) as usize;
    if len == 1 {
        return *startp;
    }

    NOTE(v, REG_ULOCALE);

    /* search table */
    cn = cnames.0.as_ptr();
    while !(*cn).name.is_null() {
        if strlen((*cn).name) == len && pg_char_and_wchar_strncmp((*cn).name, startp, len) == 0 {
            break; /* NOTE BREAK OUT */
        }
        cn = cn.add(1);
    }
    if !(*cn).name.is_null() {
        return CHR((*cn).code as c_int) as chr;
    }

    /* couldn't find it */
    ERR(v, REG_ECOLLATE);
    0
}

/*
 * range - supply cvec for a range, including legality check
 */
pub(crate) unsafe fn range(
    v: *mut vars, /* context */
    a: chr,       /* range start */
    b: chr,       /* range end, might equal a */
    cases: c_int, /* case-independent? */
) -> *mut cvec {
    let mut nchrs: c_int;
    let cv: *mut cvec;
    let mut c: chr;
    let mut cc: chr;

    if a != b && before(a, b) == 0 {
        ERR(v, REG_ERANGE);
        return null_mut();
    }

    if cases == 0 {
        /* easy version */
        cv = getcvec(v, 0, 1);
        NOERRN!(v);
        addrange(cv, a, b);
        return cv;
    }

    /*
     * When case-independent, it's hard to decide when cvec ranges are usable,
     * so for now at least, we won't try.  We use a range for the originally
     * specified chrs and then add on any case-equivalents that are outside
     * that range as individual chrs.
     *
     * To ensure sane behavior if someone specifies a very large range, limit
     * the allocation size to 100000 chrs (arbitrary) and check for overrun
     * inside the loop below.
     */
    nchrs = b.wrapping_sub(a).wrapping_add(1) as c_int;
    if nchrs <= 0 || nchrs > 100000 {
        nchrs = 100000;
    }

    cv = getcvec(v, nchrs, 1);
    NOERRN!(v);
    addrange(cv, a, b);

    c = a;
    while c <= b {
        cc = regc_wc_tolower(c);
        if cc != c && (before(cc, a) != 0 || before(b, cc) != 0) {
            if (*cv).nchrs >= (*cv).chrspace {
                ERR(v, REG_ETOOBIG);
                return null_mut();
            }
            addchr(cv, cc);
        }
        cc = regc_wc_toupper(c);
        if cc != c && (before(cc, a) != 0 || before(b, cc) != 0) {
            if (*cv).nchrs >= (*cv).chrspace {
                ERR(v, REG_ETOOBIG);
                return null_mut();
            }
            addchr(cv, cc);
        }
        INTERRUPT((*v).re);
        /* chr arithmetic is unsigned and wraps, as in the C */
        c = c.wrapping_add(1);
    }

    cv
}

/*
 * before - is chr x before chr y, for purposes of range legality?
 */
pub(crate) unsafe fn before(x: chr, y: chr) -> c_int /* predicate */ {
    if x < y {
        return 1;
    }
    0
}

/*
 * eclass - supply cvec for an equivalence class
 * Must include case counterparts on request.
 */
pub(crate) unsafe fn eclass(
    v: *mut vars, /* context */
    c: chr,       /* Collating element representing the
                   * equivalence class. */
    cases: c_int, /* all cases? */
) -> *mut cvec {
    let cv: *mut cvec;

    /* crude fake equivalence class for testing */
    if ((*v).cflags & REG_FAKE) != 0 && c == b'x' as chr {
        cv = getcvec(v, 4, 0);
        addchr(cv, CHR(b'x' as c_int) as chr);
        addchr(cv, CHR(b'y' as c_int) as chr);
        if cases != 0 {
            addchr(cv, CHR(b'X' as c_int) as chr);
            addchr(cv, CHR(b'Y' as c_int) as chr);
        }
        return cv;
    }

    /* otherwise, none */
    if cases != 0 {
        return allcases(v, c);
    }
    cv = getcvec(v, 1, 0);
    Assert!(!cv.is_null());
    addchr(cv, c);
    cv
}

/*
 * lookupcclass - lookup a character class identified by name
 *
 * On failure, sets an error code in *v; the result is then garbage.
 */
pub(crate) unsafe fn lookupcclass(
    v: *mut vars,       /* context (for returning errors) */
    startp: *const chr, /* where the name starts */
    endp: *const chr,   /* just past the end of the name */
) -> char_classes {
    let len: usize;
    let mut namePtr: *const *const c_char;
    let mut i: c_int;

    /*
     * Map the name to the corresponding enumerated value.
     */
    len = endp.offset_from(startp) as usize;
    namePtr = classNames.0.as_ptr();
    i = 0;
    while !(*namePtr).is_null() {
        if strlen(*namePtr) == len && pg_char_and_wchar_strncmp(*namePtr, startp, len) == 0 {
            return i as char_classes;
        }
        namePtr = namePtr.add(1);
        i += 1;
    }

    ERR(v, REG_ECTYPE);
    0 as char_classes
}

/*
 * cclasscvec - supply cvec for a character class
 *
 * Must include case counterparts if "cases" is true.
 *
 * The returned cvec might be either a transient cvec gotten from getcvec(),
 * or a permanently cached one from regc_ctype_get_cache().  This is okay
 * because callers are not supposed to explicitly free the result either way.
 */
pub(crate) unsafe fn cclasscvec(
    v: *mut vars,                 /* context */
    mut cclasscode: char_classes, /* class to build a cvec for */
    cases: c_int,                 /* case-independent? */
) -> *mut cvec {
    let mut cv: *mut cvec = null_mut();

    /*
     * Remap lower and upper to alpha if the match is case insensitive.
     */

    if cases != 0 && (cclasscode == CC_LOWER || cclasscode == CC_UPPER) {
        cclasscode = CC_ALPHA;
    }

    /*
     * Now compute the character class contents.  For classes that are based
     * on the behavior of a <wctype.h> or <ctype.h> function, we use
     * regc_ctype_get_cache so that we can cache the results.  Other classes
     * have definitions that are hard-wired here, and for those we just
     * construct a transient cvec on the fly.
     *
     * NB: keep this code in sync with cclass_column_index(), below.
     */

    match cclasscode {
        CC_PRINT => {
            cv = regc_ctype_get_cache(regc_wc_isprint, cclasscode as c_int);
        }
        CC_ALNUM => {
            cv = regc_ctype_get_cache(regc_wc_isalnum, cclasscode as c_int);
        }
        CC_ALPHA => {
            cv = regc_ctype_get_cache(regc_wc_isalpha, cclasscode as c_int);
        }
        CC_WORD => {
            cv = regc_ctype_get_cache(regc_wc_isword, cclasscode as c_int);
        }
        CC_ASCII => {
            /* hard-wired meaning */
            cv = getcvec(v, 0, 1);
            if !cv.is_null() {
                addrange(cv, 0, 0x7f);
            }
        }
        CC_BLANK => {
            /* hard-wired meaning */
            cv = getcvec(v, 2, 0);
            addchr(cv, b'\t' as chr);
            addchr(cv, b' ' as chr);
        }
        CC_CNTRL => {
            /* hard-wired meaning */
            cv = getcvec(v, 0, 2);
            addrange(cv, 0x0, 0x1f);
            addrange(cv, 0x7f, 0x9f);
        }
        CC_DIGIT => {
            cv = regc_ctype_get_cache(regc_wc_isdigit, cclasscode as c_int);
        }
        CC_PUNCT => {
            cv = regc_ctype_get_cache(regc_wc_ispunct, cclasscode as c_int);
        }
        CC_XDIGIT => {
            /*
             * It's not clear how to define this in non-western locales, and
             * even less clear that there's any particular use in trying. So
             * just hard-wire the meaning.
             */
            cv = getcvec(v, 0, 3);
            if !cv.is_null() {
                addrange(cv, b'0' as chr, b'9' as chr);
                addrange(cv, b'a' as chr, b'f' as chr);
                addrange(cv, b'A' as chr, b'F' as chr);
            }
        }
        CC_SPACE => {
            cv = regc_ctype_get_cache(regc_wc_isspace, cclasscode as c_int);
        }
        CC_LOWER => {
            cv = regc_ctype_get_cache(regc_wc_islower, cclasscode as c_int);
        }
        CC_UPPER => {
            cv = regc_ctype_get_cache(regc_wc_isupper, cclasscode as c_int);
        }
        CC_GRAPH => {
            cv = regc_ctype_get_cache(regc_wc_isgraph, cclasscode as c_int);
        }
        /* the C switch has no default: cv stays NULL */
        _ => {}
    }

    /* If cv is NULL now, the reason must be "out of memory" */
    if cv.is_null() {
        ERR(v, REG_ESPACE);
    }
    cv
}

/*
 * cclass_column_index - get appropriate high colormap column index for chr
 */
pub(crate) unsafe fn cclass_column_index(cm: *mut colormap, c: chr) -> c_int {
    let mut colnum: c_int = 0;

    /* Shouldn't go through all these pushups for simple chrs */
    Assert!(c > MAX_SIMPLE_CHR as chr);

    /*
     * Note: we should not see requests to consider cclasses that are not
     * treated as locale-specific by cclasscvec(), above.
     */
    if (*cm).classbits[CC_PRINT as usize] != 0 && regc_wc_isprint(c) != 0 {
        colnum |= (*cm).classbits[CC_PRINT as usize];
    }
    if (*cm).classbits[CC_ALNUM as usize] != 0 && regc_wc_isalnum(c) != 0 {
        colnum |= (*cm).classbits[CC_ALNUM as usize];
    }
    if (*cm).classbits[CC_ALPHA as usize] != 0 && regc_wc_isalpha(c) != 0 {
        colnum |= (*cm).classbits[CC_ALPHA as usize];
    }
    if (*cm).classbits[CC_WORD as usize] != 0 && regc_wc_isword(c) != 0 {
        colnum |= (*cm).classbits[CC_WORD as usize];
    }
    Assert!((*cm).classbits[CC_ASCII as usize] == 0);
    Assert!((*cm).classbits[CC_BLANK as usize] == 0);
    Assert!((*cm).classbits[CC_CNTRL as usize] == 0);
    if (*cm).classbits[CC_DIGIT as usize] != 0 && regc_wc_isdigit(c) != 0 {
        colnum |= (*cm).classbits[CC_DIGIT as usize];
    }
    if (*cm).classbits[CC_PUNCT as usize] != 0 && regc_wc_ispunct(c) != 0 {
        colnum |= (*cm).classbits[CC_PUNCT as usize];
    }
    Assert!((*cm).classbits[CC_XDIGIT as usize] == 0);
    if (*cm).classbits[CC_SPACE as usize] != 0 && regc_wc_isspace(c) != 0 {
        colnum |= (*cm).classbits[CC_SPACE as usize];
    }
    if (*cm).classbits[CC_LOWER as usize] != 0 && regc_wc_islower(c) != 0 {
        colnum |= (*cm).classbits[CC_LOWER as usize];
    }
    if (*cm).classbits[CC_UPPER as usize] != 0 && regc_wc_isupper(c) != 0 {
        colnum |= (*cm).classbits[CC_UPPER as usize];
    }
    if (*cm).classbits[CC_GRAPH as usize] != 0 && regc_wc_isgraph(c) != 0 {
        colnum |= (*cm).classbits[CC_GRAPH as usize];
    }

    colnum
}

/*
 * allcases - supply cvec for all case counterparts of a chr (including itself)
 *
 * This is a shortcut, preferably an efficient one, for simple characters;
 * messy cases are done via range().
 */
pub(crate) unsafe fn allcases(
    v: *mut vars, /* context */
    c: chr,       /* character to get case equivs of */
) -> *mut cvec {
    let cv: *mut cvec;
    let lc: chr;
    let uc: chr;

    lc = regc_wc_tolower(c);
    uc = regc_wc_toupper(c);

    cv = getcvec(v, 2, 0);
    addchr(cv, lc);
    if lc != uc {
        addchr(cv, uc);
    }
    cv
}

/*
 * cmp - chr-substring compare
 *
 * Backrefs need this.  It should preferably be efficient.
 * Note that it does not need to report anything except equal/unequal.
 * Note also that the length is exact, and the comparison should not
 * stop at embedded NULs!
 */
/* static, but stored in guts.compare, a C function pointer: the C ABI */
pub(crate) unsafe extern "C" fn cmp(
    x: *const chr,
    y: *const chr, /* strings to compare */
    len: usize,    /* exact length of comparison */
) -> c_int /* 0 for equal, nonzero for unequal */ {
    memcmp(VS(x), VS(y), len.wrapping_mul(size_of::<chr>()))
}

/*
 * casecmp - case-independent chr-substring compare
 *
 * REG_ICASE backrefs need this.  It should preferably be efficient.
 * Note that it does not need to report anything except equal/unequal.
 * Note also that the length is exact, and the comparison should not
 * stop at embedded NULs!
 */
/* static, but stored in guts.compare, a C function pointer: the C ABI */
pub(crate) unsafe extern "C" fn casecmp(
    mut x: *const chr,
    mut y: *const chr, /* strings to compare */
    mut len: usize,    /* exact length of comparison */
) -> c_int /* 0 for equal, nonzero for unequal */ {
    while len > 0 {
        if (*x != *y) && (regc_wc_tolower(*x) != regc_wc_tolower(*y)) {
            return 1;
        }
        len -= 1;
        x = x.add(1);
        y = y.add(1);
    }
    0
}
