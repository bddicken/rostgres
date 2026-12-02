//! Compile-time checking of printf-style format strings.
//!
//! C compilers check the arguments of errmsg(), elog(), appendStringInfo() and
//! friends against the format string (pg_attribute_printf).  Rust has no such
//! check for calls to C variadic functions, and a mismatch is undefined
//! behaviour that usually sits on an error path no test reaches.  The macros
//! built on `__pg_printf!` (errmsg!, errdetail!, elog!, ...) restore the check:
//! the format string is parsed in a const context, and each argument must
//! implement `PrintfArg` for the class its conversion specifier demands.
//!
//! The check is stricter than -Wformat in one way: signedness must match
//! (`%d` takes a c_int, `%u` a c_uint).  Where the C passes the other one,
//! write the cast.
//!
//! What a format may contain is what src/port/snprintf.c implements, and no
//! more: a format that compiles here must not be one dopr() rejects at run
//! time.  So there is no space or `#` flag, no `t` length modifier, and no
//! `%F`, `%a` or `%A`.  Positional (`%1$s`) arguments, which snprintf.c does
//! implement, are left out because they only appear in translations.
//!
//! `"%" PRId64` and `INT64_FORMAT` in C become `%lld` here, and `"%" PRIu64`
//! becomes `%llu`.  The output is the same on every 64-bit platform.

use core::ffi::{CStr, c_char, c_int, c_uint};

/// The most conversion specifiers one format string may have.
pub const MAX_ARGS: usize = 32;

/// `int`: %d %i %c, and a `*` width or precision.
pub const INT: u8 = 1;
/// `unsigned int`: %u %x %X %o.
pub const UINT: u8 = 2;
/// 64-bit signed: %ld %lld %zd %jd.
pub const LONG: u8 = 3;
/// 64-bit unsigned: %lu %llu %zu %lx ...
pub const ULONG: u8 = 4;
/// `double`: %e %E %f %g %G.
pub const DOUBLE: u8 = 5;
/// NUL-terminated string: %s.
pub const STR: u8 = 6;
/// Pointer: %p.
pub const PTR: u8 = 7;

/// The argument classes a format string expects, in order.
pub struct Parsed {
    pub kinds: [u8; MAX_ARGS],
    pub n: usize,
}

const fn push(p: &mut Parsed, kind: u8) {
    if p.n >= MAX_ARGS {
        panic!("format string has too many conversion specifiers");
    }
    p.kinds[p.n] = kind;
    p.n += 1;
}

/// Parse a printf format string.  Fails to compile (when used to initialize
/// a const) if the format is malformed or uses something unsupported.
pub const fn parse(fmt: &str) -> Parsed {
    let b = fmt.as_bytes();
    let len = b.len();
    let mut p = Parsed {
        kinds: [0; MAX_ARGS],
        n: 0,
    };
    let mut i = 0;

    while i < len {
        if b[i] == 0 {
            panic!("format string contains a NUL byte");
        }
        if b[i] != b'%' {
            i += 1;
            continue;
        }
        i += 1;
        if i >= len {
            panic!("format string ends in the middle of a conversion specifier");
        }
        /* %% is a literal percent; %m is strerror(errno) and takes no argument */
        if b[i] == b'%' || b[i] == b'm' {
            i += 1;
            continue;
        }

        /* flags; snprintf.c does not implement the space and '#' flags */
        while i < len && matches!(b[i], b'-' | b'+' | b'0') {
            i += 1;
        }

        /* field width */
        if i < len && b[i] == b'*' {
            push(&mut p, INT);
            i += 1;
        } else {
            while i < len && b[i].is_ascii_digit() {
                i += 1;
            }
        }
        if i < len && b[i] == b'$' {
            panic!("positional (%n$) arguments are not supported");
        }

        /* precision */
        if i < len && b[i] == b'.' {
            i += 1;
            if i < len && b[i] == b'*' {
                push(&mut p, INT);
                i += 1;
            } else {
                while i < len && b[i].is_ascii_digit() {
                    i += 1;
                }
            }
        }

        /* length modifier */
        let mut wide = false;
        if i < len {
            match b[i] {
                b'l' => {
                    wide = true;
                    i += 1;
                    if i < len && b[i] == b'l' {
                        i += 1;
                    }
                }
                b'z' | b'j' => {
                    wide = true;
                    i += 1;
                }
                b'h' => {
                    /* short and char arguments are promoted to int */
                    i += 1;
                    if i < len && b[i] == b'h' {
                        i += 1;
                    }
                }
                _ => {}
            }
        }

        if i >= len {
            panic!("format string ends in the middle of a conversion specifier");
        }
        let kind = match b[i] {
            b'd' | b'i' => {
                if wide {
                    LONG
                } else {
                    INT
                }
            }
            b'u' | b'x' | b'X' | b'o' => {
                if wide {
                    ULONG
                } else {
                    UINT
                }
            }
            b'c' => {
                if wide {
                    panic!("%lc is not supported");
                }
                INT
            }
            b's' => {
                if wide {
                    panic!("%ls is not supported");
                }
                STR
            }
            b'p' => PTR,
            b'e' | b'E' | b'f' | b'g' | b'G' => DOUBLE,
            _ => panic!("unsupported conversion specifier in format string"),
        };
        push(&mut p, kind);
        i += 1;
    }

    p
}

/// Fails to compile (when used to initialize a const) if the number of
/// arguments given differs from what the format string consumes.
pub const fn check_count(p: &Parsed, given: usize) {
    if p.n != given {
        panic!("number of arguments does not match the format string");
    }
}

/// Fails to compile (when used to initialize a const) unless two format
/// strings consume the same arguments: the singular and plural formats of
/// errmsg_plural() and friends, which are given one argument list.
pub const fn check_same(p: &Parsed, q: &Parsed) {
    if p.n != q.n {
        panic!("singular and plural formats take different numbers of arguments");
    }
    let mut i = 0;
    while i < p.n {
        if p.kinds[i] != q.kinds[i] {
            panic!("singular and plural formats take different argument types");
        }
        i += 1;
    }
}

/// A Rust value that may be passed for a conversion specifier of class `K`.
pub trait PrintfArg<const K: u8> {
    /// The type actually passed through the C variadic call.
    type Abi;
    fn into_abi(self) -> Self::Abi;
}

macro_rules! printf_arg {
    ($kind:ident: $($ty:ty),+) => {
        $(
            impl PrintfArg<$kind> for $ty {
                type Abi = $ty;
                #[inline(always)]
                fn into_abi(self) -> $ty {
                    self
                }
            }
        )+
    };
}

printf_arg!(INT: c_int);
printf_arg!(UINT: c_uint);
printf_arg!(LONG: i64, isize);
printf_arg!(ULONG: u64, usize);
printf_arg!(DOUBLE: f64);
printf_arg!(STR: *const c_char, *mut c_char);

impl PrintfArg<STR> for &CStr {
    type Abi = *const c_char;
    #[inline(always)]
    fn into_abi(self) -> *const c_char {
        self.as_ptr()
    }
}

impl<T> PrintfArg<PTR> for *const T {
    type Abi = *const T;
    #[inline(always)]
    fn into_abi(self) -> *const T {
        self
    }
}

impl<T> PrintfArg<PTR> for *mut T {
    type Abi = *mut T;
    #[inline(always)]
    fn into_abi(self) -> *mut T {
        self
    }
}

/// Call a C function that takes a printf format string followed by variadic
/// arguments, checking the arguments against the format at compile time.
///
/// `__pg_printf!((function) (leading, arguments) "format", args...)`
#[macro_export]
#[doc(hidden)]
macro_rules! __pg_printf {
    (@go ($f:path) ($($pre:expr,)*) $fmt:literal ($idx:expr) ($($done:expr,)*)) => {
        $f(
            $($pre,)*
            ::core::concat!($fmt, "\0").as_ptr().cast::<::core::ffi::c_char>(),
            $($done,)*
        )
    };
    (@go ($f:path) ($($pre:expr,)*) $fmt:literal ($idx:expr) ($($done:expr,)*)
     $head:expr $(, $rest:expr)*) => {
        $crate::__pg_printf!(@go ($f) ($($pre,)*) $fmt ($idx + 1usize)
            (
                $($done,)*
                <_ as $crate::printf::PrintfArg<{ __PG_FMT.kinds[$idx] }>>::into_abi($head),
            )
            $($rest),*)
    };
    // A format the C translates first, `_("format")` (as appendStringInfo()
    // calls do; errmsg() and friends translate inside): checked as written,
    // passed through gettext().
    (@gotr ($f:path) ($($pre:expr,)*) $fmt:literal ($idx:expr) ($($done:expr,)*)) => {
        $f(
            $($pre,)*
            $crate::gettext(::core::concat!($fmt, "\0").as_ptr().cast::<::core::ffi::c_char>()),
            $($done,)*
        )
    };
    (@gotr ($f:path) ($($pre:expr,)*) $fmt:literal ($idx:expr) ($($done:expr,)*)
     $head:expr $(, $rest:expr)*) => {
        $crate::__pg_printf!(@gotr ($f) ($($pre,)*) $fmt ($idx + 1usize)
            (
                $($done,)*
                <_ as $crate::printf::PrintfArg<{ __PG_FMT.kinds[$idx] }>>::into_abi($head),
            )
            $($rest),*)
    };
    (($f:path) ($($pre:expr),*) _($fmt:literal) $(, $arg:expr)* $(,)?) => {{
        const __PG_FMT: $crate::printf::Parsed = $crate::printf::parse($fmt);
        const _: () = $crate::printf::check_count(
            &__PG_FMT,
            0usize $(+ $crate::__pg_one!($arg))*,
        );
        $crate::__pg_printf!(@gotr ($f) ($($pre,)*) $fmt (0usize) () $($arg),*)
    }};
    (($f:path) ($($pre:expr),*) $fmt:literal $(, $arg:expr)* $(,)?) => {{
        const __PG_FMT: $crate::printf::Parsed = $crate::printf::parse($fmt);
        const _: () = $crate::printf::check_count(
            &__PG_FMT,
            0usize $(+ $crate::__pg_one!($arg))*,
        );
        $crate::__pg_printf!(@go ($f) ($($pre,)*) $fmt (0usize) () $($arg),*)
    }};
}

#[macro_export]
#[doc(hidden)]
macro_rules! __pg_one {
    ($x:expr) => {
        1usize
    };
}
