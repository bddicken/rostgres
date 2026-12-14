//! Twins of macros in src/include/c.h and src/include/postgres_ext.h.

use core::ffi::*;

use crate::*;

/// `#define InvalidOid ((Oid) 0)`
pub const InvalidOid: Oid = 0;

/// `#define InvalidSubTransactionId ((SubTransactionId) 0)`
pub const InvalidSubTransactionId: SubTransactionId = 0;

/// ```c
/// #define PointerIsAligned(pointer, type) \
///         (((uintptr_t)(pointer) % (sizeof (type))) == 0)
/// ```
///
/// The type is the twin's type parameter.  The `%` is kept as the C has it.
#[inline(always)]
#[allow(clippy::manual_is_multiple_of)]
pub fn PointerIsAligned<type_, P>(pointer: *const P) -> bool {
    (pointer as usize) % core::mem::size_of::<type_>() == 0
}

/// ```c
/// #define OffsetToPointer(base, offset) \
///         ((void *)((char *) base + offset))
/// ```
///
/// The offset is taken as a `Size` (`usize`), the type every current caller
/// passes; the addition is the C's `char *` arithmetic.
#[inline(always)]
pub unsafe fn OffsetToPointer<T>(base: *mut T, offset: Size) -> *mut c_void {
    (base as *mut c_char).add(offset) as *mut c_void
}

/// `#define TopSubTransactionId ((SubTransactionId) 1)`
pub const TopSubTransactionId: SubTransactionId = 1;

/// `#define FirstCommandId ((CommandId) 0)`
pub const FirstCommandId: CommandId = 0;

/// BoolIsValid
///      True iff bool is valid.
///
/// `#define BoolIsValid(boolean) ((boolean) == false || (boolean) == true)`
#[inline(always)]
#[allow(
    clippy::bool_comparison,
    clippy::nonminimal_bool,
    clippy::overly_complex_bool_expr
)]
pub fn BoolIsValid(boolean: bool) -> bool {
    boolean == false || boolean == true
}

/// `#define OidIsValid(objectId)  ((bool) ((objectId) != InvalidOid))`
#[inline(always)]
pub fn OidIsValid(objectId: Oid) -> bool {
    objectId != InvalidOid
}

/// `#define RegProcedureIsValid(p) OidIsValid(p)`
#[inline(always)]
pub fn RegProcedureIsValid(p: RegProcedure) -> bool {
    OidIsValid(p)
}

/// `#define atooid(x) ((Oid) strtoul((x), NULL, 10))`
///
/// strtoul() returns an unsigned long, which the cast truncates to Oid.
#[inline(always)]
pub unsafe fn atooid(x: *const c_char) -> Oid {
    crate::libc::strtoul(x, core::ptr::null_mut(), 10) as Oid
}

/// ```c
/// #ifndef ENABLE_NLS
/// #define gettext(x) (x)
/// #endif
/// #define _(x) gettext(x)
/// ```
///
/// `_` is not a Rust identifier, so a call of `_(x)` is written
/// `gettext(x)`.  Without NLS the macro yields its argument; the twin takes
/// and returns the types of libintl's `char *gettext(const char *)`, which
/// is what bindgen emits (from <libintl.h>, see SYSTEM_ALLOWLIST in build.rs)
/// when ENABLE_NLS is defined.
#[cfg(not(ENABLE_NLS))]
#[inline(always)]
pub fn gettext(x: *const c_char) -> *mut c_char {
    x as *mut c_char
}

/// ```c
/// #ifndef ENABLE_NLS
/// #define ngettext(s,p,n) ((n) == 1 ? (s) : (p))
/// #endif
/// ```
///
/// As for gettext, the twin has the types of libintl's
/// `char *ngettext(const char *, const char *, unsigned long int)`, which
/// bindgen emits when ENABLE_NLS is defined: the caller converts the count
/// to `c_ulong`, as the C's call does implicitly there.  Without NLS the
/// macro compares the count as written with 1; for an `int` count that is
/// the same test as on its `unsigned long` conversion.
#[cfg(not(ENABLE_NLS))]
#[inline(always)]
pub fn ngettext(s: *const c_char, p: *const c_char, n: c_ulong) -> *mut c_char {
    (if n == 1 { s } else { p }) as *mut c_char
}

/// Historical names for limits in <stdint.h>.
///
/// `#define PG_UINT32_MAX UINT32_MAX`
pub const PG_UINT32_MAX: uint32 = 0xffffffff;
/// `#define PG_UINT64_MAX UINT64_MAX`
///
/// Bindgen makes it an `i32` of value -1.
pub const PG_UINT64_MAX: uint64 = 0xffffffffffffffff;
/// 64-bit integers
///
/// `#define UINT64CONST(x) UINT64_C(x)`
///
/// The C macro pastes a suffix onto a literal to give it a 64-bit unsigned
/// type.  The twin gets the same effect from its parameter type: a literal
/// passed to it is typed as `uint64`.  It is a `const fn` because the C uses
/// it in constant expressions.
#[inline(always)]
pub const fn UINT64CONST(x: uint64) -> uint64 {
    x
}

/// `#define NameStr(name) ((name).data)`
///
/// The C macro takes a NameData lvalue and yields its `data` array, which
/// then decays to a `char *`.  The twin takes the address of the NameData:
/// `NameStr(*name)` is written `NameStr(name)`.
#[inline(always)]
pub unsafe fn NameStr(name: *const NameData) -> *mut c_char {
    (&raw const (*name).data).cast::<c_char>().cast_mut()
}

/// Assert
///      Generates a fatal exception if the given condition is false.
///
/// Compiled in or out with the C side's USE_ASSERT_CHECKING, not with the
/// Cargo profile.  As in C, the condition is not evaluated when assertions
/// are off.
#[macro_export]
macro_rules! Assert {
    ($condition:expr) => {
        if $crate::ASSERT_CHECKING && !($condition) {
            $crate::ExceptionalCondition(
                ::core::concat!(::core::stringify!($condition), "\0")
                    .as_ptr()
                    .cast::<::core::ffi::c_char>(),
                $crate::__pg_file!(),
                ::core::line!() as ::core::ffi::c_int,
            )
        }
    };
}

/// `__FILE__` as a C string.
#[macro_export]
#[doc(hidden)]
macro_rules! __pg_file {
    () => {
        ::core::concat!(::core::file!(), "\0")
            .as_ptr()
            .cast::<::core::ffi::c_char>()
    };
}

/// pg_unreachable
///
/// Tells the compiler a point cannot be reached.  In assert-enabled builds
/// it aborts instead, as the C macro does.
#[inline(always)]
pub unsafe fn pg_unreachable() -> ! {
    if ASSERT_CHECKING {
        libc::abort()
    } else {
        core::hint::unreachable_unchecked()
    }
}

/// Hints to the compiler about the likelihood of a branch. Both likely() and
/// unlikely() return the boolean value of the contained expression.
///
/// `#define unlikely(x) __builtin_expect((x) != 0, 0)`
///
/// The `!= 0` is written by the caller when `x` is not already a boolean.
#[inline(always)]
pub fn unlikely(x: bool) -> bool {
    if x {
        core::hint::cold_path();
    }
    x
}

/// `#define likely(x) __builtin_expect((x) != 0, 1)`
///
/// The `!= 0` is written by the caller when `x` is not already a boolean.
#[inline(always)]
pub fn likely(x: bool) -> bool {
    if !x {
        core::hint::cold_path();
    }
    x
}

/// Max
///      Return the maximum of two numbers.
///
/// `#define Max(x, y) ((x) > (y) ? (x) : (y))`
///
/// The C macro's result has the type its two arguments are brought to by the
/// usual arithmetic conversions.  The twin takes both in that type: the
/// caller writes the conversions out, as for any other C operator.
#[inline(always)]
pub fn Max<T: PartialOrd>(x: T, y: T) -> T {
    if x > y { x } else { y }
}

/// Min
///      Return the minimum of two numbers.
///
/// `#define Min(x, y) ((x) < (y) ? (x) : (y))`
///
/// See Max for how the operands' types are handled.
#[inline(always)]
pub fn Min<T: PartialOrd>(x: T, y: T) -> T {
    if x < y { x } else { y }
}

/// `#define TYPEALIGN(ALIGNVAL,LEN) (((uintptr_t) (LEN) + ((ALIGNVAL) - 1)) & ~((uintptr_t) ((ALIGNVAL) - 1)))`
///
/// NOTE: TYPEALIGN will not work if ALIGNVAL is not a power of 2.
///
/// The C macro accepts an alignment of any integer type and a length or a
/// pointer.  The twin takes both as uintptr_t, which is what the macro
/// converts them to; the caller writes that conversion.  For every positive
/// alignment the result is the C's.
#[inline(always)]
pub const fn TYPEALIGN(ALIGNVAL: usize, LEN: usize) -> usize {
    LEN.wrapping_add(ALIGNVAL.wrapping_sub(1)) & !(ALIGNVAL.wrapping_sub(1))
}

/// `#define SHORTALIGN(LEN) TYPEALIGN(ALIGNOF_SHORT, (LEN))`
///
/// ALIGNOF_SHORT is a plain int in pg_config.h.  As for TYPEALIGN, the
/// result is a uintptr_t and the caller writes the conversion of LEN to it.
#[inline(always)]
pub const fn SHORTALIGN(LEN: usize) -> usize {
    TYPEALIGN(ALIGNOF_SHORT as usize, LEN)
}

/// `#define INTALIGN(LEN) TYPEALIGN(ALIGNOF_INT, (LEN))`
///
/// ALIGNOF_INT is a plain int in pg_config.h.  As for TYPEALIGN, the result
/// is a uintptr_t and the caller writes the conversion of LEN to it.
#[inline(always)]
pub const fn INTALIGN(LEN: usize) -> usize {
    TYPEALIGN(ALIGNOF_INT as usize, LEN)
}

/// `#define MAXALIGN(LEN) TYPEALIGN(MAXIMUM_ALIGNOF, (LEN))`
#[inline(always)]
pub const fn MAXALIGN(LEN: usize) -> usize {
    TYPEALIGN(MAXIMUM_ALIGNOF as usize, LEN)
}

/// MAXALIGN covers only built-in types, not buffers
///
/// `#define BUFFERALIGN(LEN) TYPEALIGN(ALIGNOF_BUFFER, (LEN))`
///
/// ALIGNOF_BUFFER is a plain int in pg_config_manual.h.  As for TYPEALIGN,
/// the result is a uintptr_t and the caller writes the conversion of LEN to
/// it.
#[inline(always)]
pub const fn BUFFERALIGN(LEN: usize) -> usize {
    TYPEALIGN(ALIGNOF_BUFFER as usize, LEN)
}

/// `#define BUFFERALIGN_DOWN(LEN) TYPEALIGN_DOWN(ALIGNOF_BUFFER, (LEN))`
///
/// As for TYPEALIGN_DOWN, the result is a uintptr_t and the caller writes
/// the conversion of LEN to it.
#[inline(always)]
pub const fn BUFFERALIGN_DOWN(LEN: usize) -> usize {
    TYPEALIGN_DOWN(ALIGNOF_BUFFER as usize, LEN)
}

/// `#define CACHELINEALIGN(LEN) TYPEALIGN(PG_CACHE_LINE_SIZE, (LEN))`
///
/// PG_CACHE_LINE_SIZE is a plain int in pg_config_manual.h.  As for
/// TYPEALIGN, the result is a uintptr_t and the caller writes the
/// conversion of LEN to it.
#[inline(always)]
pub const fn CACHELINEALIGN(LEN: usize) -> usize {
    TYPEALIGN(PG_CACHE_LINE_SIZE as usize, LEN)
}

/// `#define TYPEALIGN_DOWN(ALIGNVAL,LEN) (((uintptr_t) (LEN)) & ~((uintptr_t) ((ALIGNVAL) - 1)))`
///
/// As for TYPEALIGN, both arguments are taken as uintptr_t and the caller
/// writes the conversions.
#[inline(always)]
pub const fn TYPEALIGN_DOWN(ALIGNVAL: usize, LEN: usize) -> usize {
    LEN & !(ALIGNVAL.wrapping_sub(1))
}

/// `#define SHORTALIGN_DOWN(LEN) TYPEALIGN_DOWN(ALIGNOF_SHORT, (LEN))`
///
/// As for TYPEALIGN_DOWN, the result is a uintptr_t and the caller writes
/// the conversion of LEN to it.
#[inline(always)]
pub const fn SHORTALIGN_DOWN(LEN: usize) -> usize {
    TYPEALIGN_DOWN(ALIGNOF_SHORT as usize, LEN)
}

/// `#define MAXALIGN_DOWN(LEN) TYPEALIGN_DOWN(MAXIMUM_ALIGNOF, (LEN))`
#[inline(always)]
pub const fn MAXALIGN_DOWN(LEN: usize) -> usize {
    TYPEALIGN_DOWN(MAXIMUM_ALIGNOF as usize, LEN)
}

/// Get a bit mask of the bits set in non-size_t aligned addresses
///
/// `#define SIZE_T_ALIGN_MASK (sizeof(size_t) - 1)`
pub const SIZE_T_ALIGN_MASK: usize = size_of::<usize>() - 1;

/// MemSet
///    Exactly the same as standard library function memset(), but considerably
///    faster for zeroing small size_t-aligned structures (such as parsetree
///    nodes).  This has to be a macro because the main point is to avoid
///    function-call overhead.  However, we have also found that the loop is
///    faster than native libc memset() on some platforms, even those with
///    assembler memset() functions.  More research needs to be done, perhaps
///    with MEMSET_LOOP_LIMIT tests in configure.
///
/// ```c
/// #define MemSet(start, val, len) \
///     do \
///     { \
///         /* must be void* because we don't know if it is size_t aligned yet */ \
///         void   *_vstart = (void *) (start); \
///         int     _val = (val); \
///         Size    _len = (len); \
///
///         if ((((uintptr_t) _vstart) & SIZE_T_ALIGN_MASK) == 0 && \
///             (_len & SIZE_T_ALIGN_MASK) == 0 && \
///             _val == 0 && \
///             _len <= MEMSET_LOOP_LIMIT && \
///             MEMSET_LOOP_LIMIT != 0) \
///         { \
///             size_t *_start = (size_t *) _vstart; \
///             size_t *_stop = (size_t *) ((char *) _start + _len); \
///             while (_start < _stop) \
///                 *_start++ = 0; \
///         } \
///         else \
///             memset(_vstart, _val, _len); \
///     } while (0)
/// ```
///
/// The macro converts its arguments as the initializations of its locals
/// do; the twin's parameters have those types, and the caller writes the
/// conversions.  MEMSET_LOOP_LIMIT is a plain int; it is converted to Size
/// for the comparison with _len.
#[inline(always)]
pub unsafe fn MemSet<T>(start: *mut T, val: c_int, len: Size) {
    /* must be void* because we don't know if it is size_t aligned yet */
    let _vstart: *mut c_void = start as *mut c_void;
    let _val: c_int = val;
    let _len: Size = len;

    #[allow(clippy::absurd_extreme_comparisons)]
    if ((_vstart as usize) & SIZE_T_ALIGN_MASK) == 0
        && (_len & SIZE_T_ALIGN_MASK) == 0
        && _val == 0
        && _len <= MEMSET_LOOP_LIMIT as Size
        /*
         *	If MEMSET_LOOP_LIMIT == 0, optimizer should find
         *	the whole "if" false at compile time.
         */
        && MEMSET_LOOP_LIMIT != 0
    {
        let mut _start: *mut usize = _vstart as *mut usize;
        let _stop: *mut usize = (_start as *mut c_char).add(_len) as *mut usize;
        while _start < _stop {
            *_start = 0;
            _start = _start.add(1);
        }
    } else {
        crate::libc::memset(_vstart, _val, _len);
    }
}

/// MemSetAligned is the same as MemSet except it omits the test to see if
/// "start" is size_t-aligned.  This is okay to use if the caller knows
/// a-priori that the pointer is suitably aligned (typically, because he just
/// got it from palloc(), which always delivers a max-aligned pointer).
///
/// ```c
/// #define MemSetAligned(start, val, len) \
///     do \
///     { \
///         size_t *_start = (size_t *) (start); \
///         int     _val = (val); \
///         Size    _len = (len); \
///
///         if ((_len & SIZE_T_ALIGN_MASK) == 0 && \
///             _val == 0 && \
///             _len <= MEMSET_LOOP_LIMIT && \
///             MEMSET_LOOP_LIMIT != 0) \
///         { \
///             size_t *_stop = (size_t *) ((char *) _start + _len); \
///             while (_start < _stop) \
///                 *_start++ = 0; \
///         } \
///         else \
///             memset(_start, _val, _len); \
///     } while (0)
/// ```
///
/// As for MemSet, the twin's parameters have the types of the macro's
/// locals, and the caller writes the conversions.
#[inline(always)]
pub unsafe fn MemSetAligned<T>(start: *mut T, val: c_int, len: Size) {
    let mut _start: *mut usize = start as *mut usize;
    let _val: c_int = val;
    let _len: Size = len;

    #[allow(clippy::absurd_extreme_comparisons)]
    if (_len & SIZE_T_ALIGN_MASK) == 0
        && _val == 0
        && _len <= MEMSET_LOOP_LIMIT as Size
        && MEMSET_LOOP_LIMIT != 0
    {
        let _stop: *mut usize = (_start as *mut c_char).add(_len) as *mut usize;
        while _start < _stop {
            *_start = 0;
            _start = _start.add(1);
        }
    } else {
        crate::libc::memset(_start as *mut c_void, _val, _len);
    }
}

/// ```c
/// #define FLOAT4_FITS_IN_INT16(num) \
///     ((num) >= (float4) PG_INT16_MIN && (num) < -((float4) PG_INT16_MIN))
/// ```
///
/// Range check for converting a float4 to int16.  The macro is applied to a
/// float4, and both comparisons are made in float4; PG_INT16_MIN is an int,
/// -32768, exact in float4, as is its negation.  A NaN fails both
/// comparisons.
#[inline(always)]
pub fn FLOAT4_FITS_IN_INT16(num: float4) -> bool {
    num >= PG_INT16_MIN as float4 && num < -(PG_INT16_MIN as float4)
}

/// ```c
/// #define FLOAT4_FITS_IN_INT32(num) \
///     ((num) >= (float4) PG_INT32_MIN && (num) < -((float4) PG_INT32_MIN))
/// ```
///
/// Range check for converting a float4 to int32.  The macro is applied to a
/// float4, and both comparisons are made in float4; PG_INT32_MIN is an int,
/// -2^31, a power of 2 and exact in float4, as is its negation.  A NaN fails
/// both comparisons.
#[inline(always)]
pub fn FLOAT4_FITS_IN_INT32(num: float4) -> bool {
    num >= PG_INT32_MIN as float4 && num < -(PG_INT32_MIN as float4)
}

/// ```c
/// #define FLOAT8_FITS_IN_INT16(num) \
///     ((num) >= (float8) PG_INT16_MIN && (num) < -((float8) PG_INT16_MIN))
/// ```
///
/// Range check for converting a float8 to int16.  The macro is applied to a
/// float8; PG_INT16_MIN is an int, exact in float8.  A NaN fails both
/// comparisons.
#[inline(always)]
pub fn FLOAT8_FITS_IN_INT16(num: float8) -> bool {
    num >= PG_INT16_MIN as float8 && num < -(PG_INT16_MIN as float8)
}

/// ```c
/// #define FLOAT8_FITS_IN_INT32(num) \
///     ((num) >= (float8) PG_INT32_MIN && (num) < -((float8) PG_INT32_MIN))
/// ```
///
/// Range check for converting a float8 to int32.  The macro is applied to a
/// float8; PG_INT32_MIN is an int, exact in float8.  A NaN fails both
/// comparisons.
#[inline(always)]
pub fn FLOAT8_FITS_IN_INT32(num: float8) -> bool {
    num >= PG_INT32_MIN as float8 && num < -(PG_INT32_MIN as float8)
}

/// ```c
/// #define FLOAT8_FITS_IN_INT64(num) \
///     ((num) >= (float8) PG_INT64_MIN && (num) < -((float8) PG_INT64_MIN))
/// ```
///
/// Range check for converting a float8 to int64.  The macro is applied to a
/// float8; a NaN fails both comparisons.
#[inline(always)]
pub fn FLOAT8_FITS_IN_INT64(num: float8) -> bool {
    num >= PG_INT64_MIN as float8 && num < -(PG_INT64_MIN as float8)
}

/// ```c
/// #define FLOAT4_FITS_IN_INT64(num) \
///     ((num) >= (float4) PG_INT64_MIN && (num) < -((float4) PG_INT64_MIN))
/// ```
///
/// Range check for converting a float4 to int64.  The macro is applied to a
/// float4, and both comparisons are made in float4; PG_INT64_MIN is a power
/// of 2, exact in float4.  A NaN fails both comparisons.
#[inline(always)]
pub fn FLOAT4_FITS_IN_INT64(num: float4) -> bool {
    num >= PG_INT64_MIN as float4 && num < -(PG_INT64_MIN as float4)
}

/// ```c
/// #if SIZEOF_LONG == 8
/// #define i64abs(i) ((int64) labs(i))
/// #elif SIZEOF_LONG_LONG == 8
/// #define i64abs(i) ((int64) llabs(i))
/// ```
///
/// pg_sys supports only 64-bit targets (lib.rs), and long is 8 bytes on all
/// of them except Windows, where it is 4 and the second branch applies.
#[cfg(not(windows))]
#[inline(always)]
pub unsafe fn i64abs(i: int64) -> int64 {
    crate::libc::labs(i as c_long) as int64
}
#[cfg(windows)]
#[inline(always)]
pub unsafe fn i64abs(i: int64) -> int64 {
    crate::libc::llabs(i as c_longlong) as int64
}

/// `#define IS_HIGHBIT_SET(ch) ((unsigned char)(ch) & HIGHBIT)`
///
/// The result is an int, as the C expression is: HIGHBIT or zero.  Callers
/// that use it as a condition write `!= 0`.
///
/// The C macro takes any integer and casts it; the twin takes a `char`,
/// which is what it is used on.
#[inline(always)]
pub fn IS_HIGHBIT_SET(ch: c_char) -> c_int {
    (ch as c_uchar as c_int) & HIGHBIT
}

/// `#define SQL_STR_DOUBLE(ch, escape_backslash)`
#[inline(always)]
pub fn SQL_STR_DOUBLE(ch: c_char, escape_backslash: bool) -> bool {
    ch == b'\'' as c_char || (ch == b'\\' as c_char && escape_backslash)
}

/// Check at compile time that a ported function has exactly the type its C
/// header declares for it.
///
/// A ported function replaces a C function that C callers were compiled
/// against, so its signature must not drift from the declaration in the
/// header.  Write one line per exported function, with one `_` per parameter:
///
/// ```ignore
/// pg_check_decl!(pairingheap_add(_, _));
/// ```
///
/// The function must be declared in a header listed in wrapper.h.
#[macro_export]
macro_rules! pg_check_decl {
    ($name:ident ( $($param:tt),* )) => {
        const _: () = {
            #[allow(dead_code, clippy::type_complexity)]
            fn check() {
                let _: [unsafe extern "C" fn($($param),*) -> _; 2] = [$crate::$name, $name];
            }
        };
    };
}

/// ```c
/// #if SIZEOF_LONG == 8
/// #define strtoi64(str, endptr, base) ((int64) strtol(str, endptr, base))
/// #elif SIZEOF_LONG_LONG == 8
/// #define strtoi64(str, endptr, base) ((int64) strtoll(str, endptr, base))
/// #else
/// #error "cannot find integer type of the same size as int64_t"
/// #endif
/// ```
///
/// The signed sibling of strtou64 below; the `#if` is written the same way,
/// as a constant test of the size of `c_long`.
#[inline(always)]
pub unsafe fn strtoi64(str: *const c_char, endptr: *mut *mut c_char, base: c_int) -> int64 {
    if size_of::<c_long>() == 8 {
        crate::libc::strtol(str, endptr, base) as int64
    } else {
        crate::libc::strtoll(str, endptr, base) as int64
    }
}

/// Thin wrappers that convert strings to exactly 64-bit integers, matching our
/// definition of int64.  (For the naming, compare that POSIX has
/// strtoimax()/strtoumax() which return intmax_t/uintmax_t.)
///
/// ```c
/// #if SIZEOF_LONG == 8
/// #define strtou64(str, endptr, base) ((uint64) strtoul(str, endptr, base))
/// #elif SIZEOF_LONG_LONG == 8
/// #define strtou64(str, endptr, base) ((uint64) strtoull(str, endptr, base))
/// #else
/// #error "cannot find integer type of the same size as int64_t"
/// #endif
/// ```
///
/// SIZEOF_LONG is a value in pg_config.h, not a defined-or-not symbol, so the
/// `#if` is written as a test of the size of `c_ulong`, which is what
/// SIZEOF_LONG measures; the `#error` is the assertion below.  The test is a
/// constant, so only the taken branch is compiled into the code.
#[inline(always)]
pub unsafe fn strtou64(str: *const c_char, endptr: *mut *mut c_char, base: c_int) -> uint64 {
    if size_of::<c_ulong>() == 8 {
        crate::libc::strtoul(str, endptr, base) as uint64
    } else {
        crate::libc::strtoull(str, endptr, base) as uint64
    }
}

const _: () = assert!(
    size_of::<c_ulong>() == 8 || size_of::<c_ulonglong>() == 8,
    "cannot find integer type of the same size as int64_t"
);

/// Invert the sign of a qsort-style comparison result, ie, exchange negative
/// and positive integer values, being careful not to get the wrong answer
/// for INT_MIN.  The argument should be an integral variable.
///
/// ```c
/// #define INVERT_COMPARE_RESULT(var) \
///     ((var) = ((var) < 0) ? 1 : -(var))
/// ```
///
/// The macro assigns to its argument, so the twin takes a pointer to it.
/// Only `int` variables are passed to it so far.  `-(var)` is taken only of
/// a value that is not negative, which cannot overflow.
#[inline(always)]
pub unsafe fn INVERT_COMPARE_RESULT(var: *mut c_int) {
    *var = if *var < 0 { 1 } else { -*var };
}

/// pg_assume(expr) states that we assume `expr` to evaluate to true. In assert
/// enabled builds pg_assume() is turned into an assertion, in optimized builds
/// we try to clue the compiler into the fact that `expr` is true.
///
/// It is unspecified whether `expr` is evaluated, therefore it better be
/// side-effect free.
///
/// ```c
/// #if defined(USE_ASSERT_CHECKING)
/// #define pg_assume(expr) Assert(expr)
/// #elif defined(HAVE__BUILTIN_UNREACHABLE)
/// #define pg_assume(expr) \
///     do { \
///         if (!(expr)) \
///             __builtin_unreachable(); \
///     } while (0)
/// #elif defined(_MSC_VER)
/// #define pg_assume(expr) __assume(expr)
/// #else
/// #define pg_assume(expr) ((void) 0)
/// #endif
/// ```
///
/// A macro, so that the assertion reports the caller's expression, file and
/// line.  Without assertions it is the `__builtin_unreachable()` branch, as
/// pg_unreachable() is; every compiler that builds Postgres for us has it.
#[macro_export]
macro_rules! pg_assume {
    ($expr:expr) => {
        if $crate::ASSERT_CHECKING {
            $crate::Assert!($expr)
        } else if !($expr) {
            ::core::hint::unreachable_unchecked()
        }
    };
}

/* added by e32 */

/// `#define InvalidCommandId (~(CommandId)0)`
///
/// A CommandId (uint32); bindgen gives an i64 (in BLOCKLIST).
pub const InvalidCommandId: CommandId = !(0 as CommandId);

/// `#define OID_MAX UINT_MAX` (postgres_ext.h)
///
/// An unsigned int; bindgen gives an `i64`.  Blocklisted.
pub const OID_MAX: Oid = c_uint::MAX;

/// `#define InvalidOid8 ((Oid8) 0)`; blocklisted.
pub const InvalidOid8: Oid8 = 0;

/// `#define OID8_MAX UINT64_MAX`
///
/// A uint64; bindgen gives an `i32` of value -1.  Blocklisted.
pub const OID8_MAX: Oid8 = u64::MAX;

/* added by e57 */

/// ```c
/// #define TYPEALIGN64(ALIGNVAL,LEN)  \
///     (((uint64) (LEN) + ((ALIGNVAL) - 1)) & ~((uint64) ((ALIGNVAL) - 1)))
/// ```
///
/// The C converts LEN to uint64 and `ALIGNVAL - 1` (an int) to uint64 for
/// the addition, which wraps; the caller writes the conversion of LEN.
#[inline(always)]
pub const fn TYPEALIGN64(ALIGNVAL: c_int, LEN: uint64) -> uint64 {
    LEN.wrapping_add(ALIGNVAL.wrapping_sub(1) as uint64) & !(ALIGNVAL.wrapping_sub(1) as uint64)
}

/// `#define MAXALIGN64(LEN) TYPEALIGN64(MAXIMUM_ALIGNOF, (LEN))`
///
/// MAXIMUM_ALIGNOF is a plain int in pg_config.h.
#[inline(always)]
pub const fn MAXALIGN64(LEN: uint64) -> uint64 {
    TYPEALIGN64(MAXIMUM_ALIGNOF, LEN)
}

/* added by m1 */

/// A `static const` object of the C whose type holds pointers.
///
/// A raw pointer is not `Sync`, so Rust refuses a `static` of such a type
/// (`Pg_magic_struct`, `pg_mb_radix_tree`), and the type is pg_sys's, so a
/// crate that ports such an object cannot implement `Sync` for it.  The C
/// object is `const` and nothing writes it; neither does anything write
/// this.  `#[repr(transparent)]`: the static has the bytes, size and
/// alignment of the C object; its address is that of field 0, taken as
/// `&raw const X.0`.
#[repr(transparent)]
pub struct StaticConst<T>(pub T);

unsafe impl<T> Sync for StaticConst<T> {}

/* added by el1 */

/// ```c
/// #ifndef ENABLE_NLS
/// #define dgettext(d,x) (x)
/// #endif
/// ```
///
/// As for gettext, the twin has the types of libintl's
/// `char *dgettext(const char *, const char *)`, which bindgen emits when
/// ENABLE_NLS is defined (SYSTEM_ALLOWLIST in build.rs).
#[cfg(not(ENABLE_NLS))]
#[inline(always)]
pub fn dgettext(_d: *const c_char, x: *const c_char) -> *mut c_char {
    x as *mut c_char
}

/// ```c
/// #ifndef ENABLE_NLS
/// #define dngettext(d,s,p,n) ((n) == 1 ? (s) : (p))
/// #endif
/// ```
///
/// As for ngettext, the twin has the types of libintl's
/// `char *dngettext(const char *, const char *, const char *, unsigned long int)`.
#[cfg(not(ENABLE_NLS))]
#[inline(always)]
pub fn dngettext(_d: *const c_char, s: *const c_char, p: *const c_char, n: c_ulong) -> *mut c_char {
    (if n == 1 { s } else { p }) as *mut c_char
}

/// PERF: memcpy() for a copy that is usually a few bytes long (the data of a
/// short text, the digits of an integer's output).  Not a twin of anything
/// in c.h: a shared helper for the callers in utils/adt that 19.0 writes as
/// memcpy(dst, src, n).  A call of memcpy() through the dynamic linker's
/// stub costs more than copying 2 to 30 bytes, so up to 32 bytes are copied
/// as two overlapping unaligned loads and stores of one power-of-two width,
/// which together write exactly bytes 0 to n-1 of dst with the bytes of src
/// and read nothing outside src[0..n); longer copies still call memcpy().
/// As for memcpy(), src and dst must not overlap.  numeric.rs has its own
/// copy (copy_small) of the same code.
#[inline(always)]
pub unsafe fn memcpy_small(dst: *mut c_void, src: *const c_void, n: usize) {
    use core::ptr::{read_unaligned as rd, write_unaligned as wr};
    let dst = dst as *mut u8;
    let src = src as *const u8;
    if n >= 8 {
        if n <= 16 {
            let a = rd(src as *const u64);
            let b = rd(src.add(n - 8) as *const u64);
            wr(dst as *mut u64, a);
            wr(dst.add(n - 8) as *mut u64, b);
        } else if n <= 32 {
            let a = rd(src as *const [u64; 2]);
            let b = rd(src.add(n - 16) as *const [u64; 2]);
            wr(dst as *mut [u64; 2], a);
            wr(dst.add(n - 16) as *mut [u64; 2], b);
        } else {
            crate::libc::memcpy(dst as *mut c_void, src as *const c_void, n);
        }
    } else if n >= 4 {
        let a = rd(src as *const u32);
        let b = rd(src.add(n - 4) as *const u32);
        wr(dst as *mut u32, a);
        wr(dst.add(n - 4) as *mut u32, b);
    } else if n >= 2 {
        let a = rd(src as *const u16);
        let b = rd(src.add(n - 2) as *const u16);
        wr(dst as *mut u16, a);
        wr(dst.add(n - 2) as *mut u16, b);
    } else if n == 1 {
        *dst = *src;
    }
}

/// PERF: memcmp(a, b, n) == 0 for strings that are usually a few bytes long
/// (the data of a short char(n) or text being compared for equality).  Not
/// a twin of anything in c.h: a shared helper for callers that 19.0 writes
/// as memcmp(a, b, n) == 0 or != 0, which only ask whether the bytes are
/// equal.  Up to 16 bytes are compared as two overlapping unaligned loads
/// of one power-of-two width from each side, which together cover exactly
/// bytes 0 to n-1 and read nothing outside a[0..n) and b[0..n); the strings
/// are equal iff both pairs of loads are equal.  Longer strings still call
/// memcmp().
#[inline(always)]
pub unsafe fn memeq_small(a: *const c_void, b: *const c_void, n: usize) -> bool {
    use core::ptr::read_unaligned as rd;
    let a = a as *const u8;
    let b = b as *const u8;
    if n >= 8 {
        if n <= 16 {
            (rd(a as *const u64) ^ rd(b as *const u64))
                | (rd(a.add(n - 8) as *const u64) ^ rd(b.add(n - 8) as *const u64))
                == 0
        } else {
            crate::libc::memcmp(a as *const c_void, b as *const c_void, n) == 0
        }
    } else if n >= 4 {
        (rd(a as *const u32) ^ rd(b as *const u32))
            | (rd(a.add(n - 4) as *const u32) ^ rd(b.add(n - 4) as *const u32))
            == 0
    } else if n >= 2 {
        (rd(a as *const u16) ^ rd(b as *const u16))
            | (rd(a.add(n - 2) as *const u16) ^ rd(b.add(n - 2) as *const u16))
            == 0
    } else if n == 1 {
        *a == *b
    } else {
        true
    }
}

/// PERF: the length of s[0..len) without its trailing spaces, as
/// bpchartruelen() (varchar.c) computes it with a loop that tests one byte
/// at a time from the end.  Not a twin of anything in c.h: a shared helper
/// for char(n) comparisons in utils/adt and the executor.  Eight bytes are
/// tested at a time from the end, as a little-endian word, while all of
/// them are spaces; the first word that is not all spaces gives the
/// position of its last non-space byte (its highest nonzero byte after an
/// XOR with eight spaces), which is where the byte loop would stop.  Fewer
/// than eight bytes left are tested one by one, as in 19.0.  A len of zero
/// or less is returned as is, as the C loop does.
#[inline(always)]
pub unsafe fn bpchar_truelen_fast(s: *const c_char, len: c_int) -> c_int {
    const SPACES: u64 = 0x2020_2020_2020_2020;
    let mut i: isize = len as isize;

    while i >= 8 {
        let w: u64 = u64::from_le(core::ptr::read_unaligned(s.offset(i - 8) as *const u64));
        let x: u64 = w ^ SPACES;

        if x != 0 {
            return (i - (x.leading_zeros() / 8) as isize) as c_int;
        }
        i -= 8;
    }
    while i > 0 {
        if *s.offset(i - 1) != b' ' as c_char {
            break;
        }
        i -= 1;
    }
    i as c_int
}
