//! Twins of the macros in src/include/regex/regguts.h, the regex library's
//! internal header.
//!
//! regguts.h reaches the bindings through regguts_wrapper.h, so its structs
//! (`colordesc`, `colormaprange`, `colormap`, `cvec`, `arc`, `arcbatch`,
//! `state`, `statebatch`, `nfa`, `carc`, `cnfa`, `subre`, `fns`, `guts`, the
//! opaque `vars`), its typedef `color`, `enum char_classes` (`CC_ALNUM` ..
//! `CC_WORD`, typed `char_classes` by bindgen as every enum is), and the
//! prototypes of pg_set_regex_collation() and pg_reg_getcolor() come from
//! bindgen.  The twins of regcustom.h, which regguts.h includes first, are
//! in regcustom.rs.
//!
//! Plain int constants come from bindgen with their C type: `NOTREACHED`,
//! `DUPMAX` (`_POSIX2_RE_DUP_MAX`, 255 from <limits.h> on every supported
//! platform), `DUPINF`, `REMAGIC`, `LATYPE_AHEAD_POS`, `LATYPE_AHEAD_NEG`,
//! `LATYPE_BEHIND_POS`, `LATYPE_BEHIND_NEG`, `NUM_CCLASSES`, `MAX_COLOR`,
//! `COLORLESS`, `RAINBOW`, `WHITE`, `NOSUB`, `FREECOL`, `PSEUDO`,
//! `COLMARK`, `CMMAGIC`, `FIRSTABSIZE`, `MAXABSIZE`, `FREESTATE`,
//! `FIRSTSBSIZE`, `MAXSBSIZE`, `HASLACONS`, `MATCHALL`, `HASCANTMATCH`,
//! `CNFA_NOPROGRESS`, `LONGER`, `SHORTER`, `MIXED`, `CAP`, `BACKR`,
//! `BRUSE`, `INUSE`, `UPPROP`, `GUTSMAGIC`.  `COLORLESS`, `RAINBOW` and
//! `WHITE` are ints in C, not colors: a comparison with a color promotes the
//! color, as `co as c_int == COLORLESS`.  The constants defined with a cast
//! or sizeof are below, typed, and in BLOCKLIST: `UBITS`, `NINLINECDS`,
//! `REG_MAX_COMPILE_SPACE`.
//!
//! No twin:
//! - `DISCARD` (`void`, for `(DISCARD) f(...)`): write `let _ = f(...);`.
//! - `freechain`, `#define freechain outchain`, renames a field of struct
//!   arc: write `outchain`.
//! - `FUNCPTR`, `MALLOC` and the other fallbacks under `#ifndef`: regcustom.h
//!   defines them first; see regcustom.rs.
//! - `NDEBUG`, `_POSIX2_RE_DUP_MAX`: only for <assert.h> and <limits.h>.
//! - Per file: `FDEBUG(arglist)` and `MDEBUG(arglist)` read the file's
//!   local `v`, and are empty unless REG_DEBUG is defined; the files that
//!   use them (regexec.c, rege_dfa.c) carry them.  Also per file, and not
//!   in this header: `ERR`, `NOTE`, `VISERR`, `ISERR` and the rest of each
//!   file's error macros.

use core::ffi::*;
use core::mem::{offset_of, size_of};

use crate::*;

/// `#define VS(x) ((void *)(x)) /* cast something to generic ptr */`
///
/// The C casts away const as well.
#[inline(always)]
pub const fn VS<T>(x: *const T) -> *mut c_void {
    x as *mut c_void
}

/// `#define LATYPE_IS_POS(la) ((la) & 01)`
///
/// The caller passes `latype`, a char, promoted: `(*sub).latype as c_int`.
#[inline(always)]
pub const fn LATYPE_IS_POS(la: c_int) -> c_int {
    la & 0o1
}

/// `#define LATYPE_IS_AHEAD(la) ((la) & 02)`
#[inline(always)]
pub const fn LATYPE_IS_AHEAD(la: c_int) -> c_int {
    la & 0o2
}

/// `#define UBITS (CHAR_BIT * sizeof(unsigned))`
///
/// A size_t.  CHAR_BIT, from <limits.h>, is not in the bindings; c.h's
/// BITS_PER_BYTE is the same 8 on every platform Postgres supports.
pub const UBITS: usize = (BITS_PER_BYTE as usize) * size_of::<c_uint>();

/// `#define BSET(uv, sn) ((uv)[(sn)/UBITS] |= (unsigned)1 << ((sn)%UBITS))`
///
/// Every caller passes an int state number; `sn/UBITS` and `sn%UBITS` are
/// computed in size_t, as in the C.  Returns the value of the assignment.
#[inline(always)]
pub unsafe fn BSET(uv: *mut c_uint, sn: c_int) -> c_uint {
    let w: *mut c_uint = uv.add((sn as usize) / UBITS);

    *w |= (1 as c_uint) << ((sn as usize) % UBITS);
    *w
}

/// `#define ISBSET(uv, sn) ((uv)[(sn)/UBITS] & ((unsigned)1 << ((sn)%UBITS)))`
#[inline(always)]
pub unsafe fn ISBSET(uv: *const c_uint, sn: c_int) -> c_uint {
    *uv.add((sn as usize) / UBITS) & ((1 as c_uint) << ((sn as usize) % UBITS))
}

/// `#define UNUSEDCOLOR(cd) ((cd)->flags & FREECOL)`
#[inline(always)]
pub unsafe fn UNUSEDCOLOR(cd: *const colordesc) -> c_int {
    (*cd).flags & FREECOL
}

/// `#define CDEND(cm) (&(cm)->cd[(cm)->max + 1])`
#[inline(always)]
pub unsafe fn CDEND(cm: *const colormap) -> *mut colordesc {
    (*cm).cd.add((*cm).max + 1)
}

/// `#define NINLINECDS ((size_t) 10)`
pub const NINLINECDS: usize = 10;

/// ```c
/// /* fetch color for chr; beware of multiple evaluation of c argument */
/// #define GETCOLOR(cm, c) \
///     ((c) <= MAX_SIMPLE_CHR ? (cm)->locolormap[(c) - CHR_MIN] : pg_reg_getcolor(cm, c))
/// ```
///
/// Every caller passes a chr (and no argument with a side effect, so that
/// evaluating each once is the same): the comparison and the subtraction
/// are done in unsigned int.
#[inline(always)]
pub unsafe fn GETCOLOR(cm: *mut colormap, c: chr) -> color {
    if c <= MAX_SIMPLE_CHR as chr {
        *(*cm)
            .locolormap
            .add(c.wrapping_sub(CHR_MIN as chr) as usize)
    } else {
        pg_reg_getcolor(cm, c)
    }
}

/// `#define ARCBATCHSIZE(n) ((n) * sizeof(struct arc) + offsetof(struct arcbatch, a))`
///
/// Every caller passes a size_t.
#[inline(always)]
pub const fn ARCBATCHSIZE(n: usize) -> usize {
    n.wrapping_mul(size_of::<arc>())
        .wrapping_add(offset_of!(arcbatch, a))
}

/// `#define STATEBATCHSIZE(n) ((n) * sizeof(struct state) + offsetof(struct statebatch, s))`
///
/// Every caller passes a size_t.
#[inline(always)]
pub const fn STATEBATCHSIZE(n: usize) -> usize {
    n.wrapping_mul(size_of::<state>())
        .wrapping_add(offset_of!(statebatch, s))
}

/// `#define ZAPCNFA(cnfa) ((cnfa).nstates = 0)` (without REG_DEBUG)
///
/// The macro takes the struct itself; the twin takes its address:
/// `ZAPCNFA(&raw mut (*g).search)`.  Returns the value of the assignment.
#[cfg(not(REG_DEBUG))]
#[inline(always)]
pub unsafe fn ZAPCNFA(cnfa: *mut cnfa) -> c_int {
    (*cnfa).nstates = 0;
    0
}

/// `#define ZAPCNFA(cnfa) memset(&(cnfa), 0, sizeof(cnfa))` (REG_DEBUG)
#[cfg(REG_DEBUG)]
#[inline(always)]
pub unsafe fn ZAPCNFA(cnfa: *mut cnfa) -> *mut c_void {
    libc::memset(cnfa.cast(), 0, size_of::<cnfa>())
}

/// `#define NULLCNFA(cnfa) ((cnfa).nstates == 0)`
///
/// Takes the struct's address, as ZAPCNFA does.
#[inline(always)]
pub unsafe fn NULLCNFA(cnfa: *const cnfa) -> bool {
    (*cnfa).nstates == 0
}

/// ```c
/// #define REG_MAX_COMPILE_SPACE  \
///     (500000 * (sizeof(struct state) + 4 * sizeof(struct arc)))
/// ```
///
/// A size_t.
pub const REG_MAX_COMPILE_SPACE: usize = 500000 * (size_of::<state>() + 4 * size_of::<arc>());

/// `#define LMIX(f) ((f)<<2) /* LONGER -> MIXED */`
///
/// Every caller passes subre flags (a char) promoted to int, or an int.
#[inline(always)]
pub const fn LMIX(f: c_int) -> c_int {
    f << 2
}

/// `#define SMIX(f) ((f)<<1) /* SHORTER -> MIXED */`
#[inline(always)]
pub const fn SMIX(f: c_int) -> c_int {
    f << 1
}

/// `#define UP(f) (((f)&UPPROP) | (LMIX(f) & SMIX(f) & MIXED))`
#[inline(always)]
pub const fn UP(f: c_int) -> c_int {
    (f & UPPROP) | (LMIX(f) & SMIX(f) & MIXED)
}

/// `#define MESSY(f) ((f)&(MIXED|CAP|BACKR))`
#[inline(always)]
pub const fn MESSY(f: c_int) -> c_int {
    f & (MIXED | CAP | BACKR)
}

/// `#define PREF(f) ((f)&(LONGER|SHORTER))`
#[inline(always)]
pub const fn PREF(f: c_int) -> c_int {
    f & (LONGER | SHORTER)
}

/// `#define PREF2(f1, f2) ((PREF(f1) != 0) ? PREF(f1) : PREF(f2))`
///
/// The C evaluates f2 only when PREF(f1) is zero; every caller passes
/// operands without side effects.
#[inline(always)]
pub const fn PREF2(f1: c_int, f2: c_int) -> c_int {
    if PREF(f1) != 0 { PREF(f1) } else { PREF(f2) }
}

/// `#define COMBINE(f1, f2) (UP((f1)|(f2)) | PREF2(f1, f2))`
#[inline(always)]
pub const fn COMBINE(f1: c_int, f2: c_int) -> c_int {
    UP(f1 | f2) | PREF2(f1, f2)
}

/// ```c
/// #define STACK_TOO_DEEP(re) \
///     ((*((struct fns *) (re)->re_fns)->stack_too_deep) ())
/// ```
///
/// A call through the function pointer regcomp.c stores in re_fns.
#[inline(always)]
pub unsafe fn STACK_TOO_DEEP(re: *const regex_t) -> c_int {
    (*((*re).re_fns as *mut fns))
        .stack_too_deep
        .unwrap_unchecked()()
}
