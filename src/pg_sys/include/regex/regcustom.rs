//! Twins of the macros and the typedef in src/include/regex/regcustom.h.
//!
//! regcustom.h is the regex library's customization header: regguts.h
//! includes it first.  It reaches the bindings through regguts_wrapper.h,
//! which renames its `typedef pg_wchar chr;` to pg_regex_chr (see there):
//! `chr` itself is defined below.  `uchr` comes from bindgen.
//!
//! Plain integer constants come from bindgen with their C type, int:
//! `CHRBITS`, `CHR_MIN`, `CHR_MAX`, `MAX_SIMPLE_CHR`.  A comparison of a
//! `chr` with one of them is done in unsigned int in C, so the caller
//! writes `c <= MAX_SIMPLE_CHR as chr`.
//!
//! No twin:
//! - `FUNCPTR(name, args)`: a declarator; the function-pointer fields it
//!   declares are in the bindings (`struct fns`, `guts.compare`).
//! - `assert(x)`: regcustom.h makes it `Assert(x)`, so the library's
//!   lower-case asserts are not <assert.h>'s and RULES.md section 7's
//!   `pg_sys::libc::assert` does not apply: write `Assert!(x)`.
//! - Per file: `iscalnum(x)`, `iscalpha(x)`, `iscdigit(x)`, `iscspace(x)`
//!   expand to regc_wc_isalnum() and friends, which are static functions of
//!   regc_pg_locale.c (included into regcomp.c), so they are twinned there.

use core::ffi::*;

use crate::*;

/// `#define MALLOC(n) palloc_extended((n), MCXT_ALLOC_NO_OOM)`
///
/// Returns NULL when out of memory instead of raising an error; the library
/// reports that as REG_ESPACE.  The memory comes from CurrentMemoryContext.
#[inline(always)]
pub unsafe fn MALLOC(n: Size) -> *mut c_void {
    palloc_extended(n, MCXT_ALLOC_NO_OOM)
}

/// `#define FREE(p) pfree(VS(p))`
#[inline(always)]
pub unsafe fn FREE<T>(p: *const T) {
    pfree(VS(p))
}

/// `#define REALLOC(p,n) repalloc_extended(VS(p),(n), MCXT_ALLOC_NO_OOM)`
#[inline(always)]
pub unsafe fn REALLOC<T>(p: *const T, n: Size) -> *mut c_void {
    repalloc_extended(VS(p), n, MCXT_ALLOC_NO_OOM)
}

/// `#define MALLOC_ARRAY(type, n) palloc_array_extended(type, n, MCXT_ALLOC_NO_OOM)`
///
/// `n` is converted to Size by the call to palloc_mul_extended(); the caller
/// writes that conversion.
#[inline(always)]
pub unsafe fn MALLOC_ARRAY<T>(n: Size) -> *mut T {
    palloc_array_extended::<T>(n, MCXT_ALLOC_NO_OOM)
}

/// `#define REALLOC_ARRAY(p, type, n) repalloc_array_extended(p, type, n, MCXT_ALLOC_NO_OOM)`
///
/// `n` is converted to Size by the call to repalloc_mul_extended(); the
/// caller writes that conversion.
#[inline(always)]
pub unsafe fn REALLOC_ARRAY<T>(p: *mut T, n: Size) -> *mut T {
    repalloc_array_extended::<T>(p, n, MCXT_ALLOC_NO_OOM)
}

/// `#define INTERRUPT(re) CHECK_FOR_INTERRUPTS()`
///
/// The C does not evaluate `re`.  Every caller passes a field read
/// (`v->re`, `nfa->v->re`), which has no side effect, so the twin takes it
/// as an ordinary argument.  CHECK_FOR_INTERRUPTS() can leave by longjmp.
#[inline(always)]
pub unsafe fn INTERRUPT(_re: *mut regex_t) {
    CHECK_FOR_INTERRUPTS()
}

/// `typedef pg_wchar chr; /* the type itself */`
///
/// The bindings call it pg_regex_chr (regguts_wrapper.h); both are pg_wchar.
pub type chr = pg_wchar;

/// `#define CHR(c) ((unsigned char) (c)) /* turn char literal into chr literal */`
///
/// The C applies it to character literals, which are ints, and to `char`
/// values; the caller converts a `char` with `as c_int`.  The result is an
/// unsigned char, as in the C, and is promoted where the caller uses it.
#[inline(always)]
pub const fn CHR(c: c_int) -> c_uchar {
    c as c_uchar
}

/// `#define DIGITVAL(c) ((c)-'0') /* turn chr digit into its value */`
///
/// Every caller passes a chr, so the subtraction is done in unsigned int.
#[inline(always)]
pub const fn DIGITVAL(c: chr) -> chr {
    c.wrapping_sub(b'0' as chr)
}

/// `#define CHR_IS_IN_RANGE(c) ((c) <= CHR_MAX)`
///
/// Every caller passes a chr, so CHR_MAX is converted to unsigned int.
#[inline(always)]
pub const fn CHR_IS_IN_RANGE(c: chr) -> bool {
    c <= CHR_MAX as chr
}
