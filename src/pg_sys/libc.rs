//! The few C library functions ported code calls directly.
//!
//! When the C calls a libc function whose behaviour depends on the locale or
//! the platform (isspace, strtod, strcoll, ...), the port calls the same
//! function.  It does not substitute a Rust equivalent: for example
//! `u8::is_ascii_whitespace` does not treat vertical tab as a space, while
//! isspace() does.

use core::ffi::*;

use crate::FILE;

/// `<limits.h>`: the maximum value of a `short`.  Like every limits.h
/// constant for a type narrower than int, it has type `int`.
pub const SHRT_MAX: c_int = c_short::MAX as c_int;

/// `<limits.h>`: the minimum value of a `short`, of type `int` like
/// SHRT_MAX.
pub const SHRT_MIN: c_int = c_short::MIN as c_int;

/// `<limits.h>`: the maximum value of an `unsigned short`.  It has type
/// `int`, like SHRT_MAX, since every unsigned short value fits in an int.
pub const USHRT_MAX: c_int = c_ushort::MAX as c_int;

/// `<limits.h>`: number of bits in a char.  An int, as in C.
pub const CHAR_BIT: c_int = 8;

/// `<limits.h>`: the maximum value of an `int`.
pub const INT_MAX: c_int = c_int::MAX;

/// `<limits.h>`: the minimum value of an `int`.
pub const INT_MIN: c_int = c_int::MIN;

/// `<stdint.h>`: the maximum value of an `int16_t`.  `#define INT16_MAX 32767`
/// on macOS and glibc, so of type `int`.
pub const INT16_MAX: c_int = i16::MAX as c_int;

/// `<limits.h>`: the maximum value of an `unsigned int`, of that type.
pub const UINT_MAX: c_uint = c_uint::MAX;

/// `<limits.h>`: the maximum value of an `unsigned long`, of that type.
pub const ULONG_MAX: c_ulong = c_ulong::MAX;

/// `<limits.h>`: the minimum and maximum values of a `signed char`.  Each
/// has type `int`, like SHRT_MAX.
pub const SCHAR_MIN: c_int = c_schar::MIN as c_int;
pub const SCHAR_MAX: c_int = c_schar::MAX as c_int;

/// `<limits.h>`: the maximum value of an `unsigned char`.  It has type
/// `int`, like USHRT_MAX.
pub const UCHAR_MAX: c_int = c_uchar::MAX as c_int;

/// `<stdint.h>`: the maximum value of a `size_t`, which has that type.
pub const SIZE_MAX: usize = usize::MAX;

/// `<limits.h>`: the maximum value of an `ssize_t`.  `#define SSIZE_MAX
/// LONG_MAX` on macOS, glibc and FreeBSD, where ssize_t is a long; bindgen
/// makes ssize_t an `isize`, of the same size.
#[cfg(not(windows))]
pub const SSIZE_MAX: isize = c_long::MAX as isize;

/// `<sys/resource.h>`: the value of an unlimited resource.  A cast
/// expression on every platform, which bindgen does not evaluate:
/// `(((__uint64_t)1 << 63) - 1)` on macOS,
/// `((rlim_t)(((uint64_t)1 << 63) - 1))` on FreeBSD, and `((__rlim_t) -1)`
/// in glibc and musl (all ones).
#[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
pub const RLIM_INFINITY: crate::rlim_t = (1u64 << 63) - 1;
#[cfg(target_os = "linux")]
pub const RLIM_INFINITY: crate::rlim_t = !0;
/// `<signal.h>`: the default and the ignore dispositions.  Cast expressions,
/// which bindgen does not evaluate: `(void (*)(int))0` and
/// `(void (*)(int))1` on macOS and FreeBSD, `((__sighandler_t) 0)` and
/// `((__sighandler_t) 1)` in glibc and musl; win32_port.h replaces them
/// with `((pqsigfunc)0)` and `((pqsigfunc)1)`.  The twins are the
/// addresses, as integers: a Rust constant of a function-pointer type must
/// point to a function.  port.rs's PG_SIG_DFL() and PG_SIG_IGN() make the
/// pointers.
#[cfg(any(
    target_vendor = "apple",
    target_os = "freebsd",
    target_os = "linux",
    windows
))]
pub const SIG_DFL: usize = 0;
/// See SIG_DFL.
#[cfg(any(
    target_vendor = "apple",
    target_os = "freebsd",
    target_os = "linux",
    windows
))]
pub const SIG_IGN: usize = 1;
/// `<sys/mman.h>`: what mmap() returns on failure, `((void *)-1)` in the
/// macOS SDK, FreeBSD, glibc and musl (and portability/mem.h's fallback):
/// a cast expression, which bindgen does not evaluate.
#[cfg(not(windows))]
pub const MAP_FAILED: *mut c_void = -1isize as *mut c_void;

/// `<sys/shm.h>`: `struct shmid_ds`.  The macOS SDK spells it with a macro,
/// `#define shmid_ds __shmid_ds_new`, wherever _DARWIN_C_SOURCE is in
/// effect or _POSIX_C_SOURCE is not (every Postgres build), so the bindings
/// have the struct under that name; glibc and FreeBSD declare
/// `struct shmid_ds` itself.  port/sysv_shmem.c passes one to shmctl().
#[cfg(target_vendor = "apple")]
pub type shmid_ds = crate::__shmid_ds_new;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub type shmid_ds = crate::shmid_ds;

/// `<sys/sem.h>`: `struct semid_ds`, spelled like struct shmid_ds above
/// (`#define semid_ds __semid_ds_new` in the macOS SDK).  port/sysv_sema.c
/// points to one from the union semun it declares where the system has
/// none (glibc).
#[cfg(target_vendor = "apple")]
pub type semid_ds = crate::__semid_ds_new;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub type semid_ds = crate::semid_ds;

/// `<float.h>`: the largest finite `double`.  Every platform Postgres
/// supports has IEEE 754 binary64 doubles, where it is `c_double::MAX`.
pub const DBL_MAX: c_double = c_double::MAX;

/// `<time.h>`: `time_t` is a `long` on every 64-bit platform Postgres
/// supports except Windows (`__darwin_time_t` on macOS, `__time_t` in glibc
/// and musl).
#[cfg(not(windows))]
pub type time_t = c_long;

/// `<time.h>`: `struct timespec`, the same two fields on macOS, FreeBSD,
/// glibc and musl for 64-bit targets.
#[cfg(not(windows))]
#[repr(C)]
#[derive(Copy, Clone)]
pub struct timespec {
    pub tv_sec: time_t,
    pub tv_nsec: c_long,
}

/// `<time.h>`: the clock identifier type.  An enum in the macOS SDK
/// (`typedef enum { _CLOCK_REALTIME = 0, ... } clockid_t`), whose values are
/// all nonnegative, so its type is unsigned int; an int in glibc, musl and
/// FreeBSD.
#[cfg(target_vendor = "apple")]
pub type clockid_t = c_uint;
#[cfg(all(not(target_vendor = "apple"), not(windows)))]
pub type clockid_t = c_int;

/// `<time.h>`: `#define CLOCK_REALTIME _CLOCK_REALTIME` on macOS and
/// `#define CLOCK_REALTIME 0` in glibc, musl and FreeBSD: 0 everywhere.
#[cfg(not(windows))]
pub const CLOCK_REALTIME: clockid_t = 0;

/// `<time.h>`: `#define CLOCK_MONOTONIC_RAW _CLOCK_MONOTONIC_RAW` on macOS,
/// where `_CLOCK_MONOTONIC_RAW = 4` in the clockid_t enum.
#[cfg(target_vendor = "apple")]
pub const CLOCK_MONOTONIC_RAW: clockid_t = 4;

/// `<time.h>`: `#define CLOCK_MONOTONIC 1` in glibc and musl (the Linux
/// kernel's number), `#define CLOCK_MONOTONIC 4` on FreeBSD.
#[cfg(target_os = "linux")]
pub const CLOCK_MONOTONIC: clockid_t = 1;
#[cfg(target_os = "freebsd")]
pub const CLOCK_MONOTONIC: clockid_t = 4;

/// `<math.h>`: isnan() for a double argument.
///
/// isnan() is a type-generic macro that compilers expand in line, so there
/// is no function in the C library to declare.  The result is an int that
/// is nonzero exactly when the argument is a NaN; a NaN is the only value
/// that compares unequal to itself, which is the test is_nan() makes.
#[inline(always)]
pub fn isnan(x: c_double) -> c_int {
    x.is_nan() as c_int
}

/// `<math.h>`: isinf() for a double argument.
///
/// Like isnan(), a type-generic macro with no function in the C library to
/// declare.  The result is nonzero exactly when the argument is an
/// infinity.  Its value for a negative infinity differs by C library:
/// glibc's macro (`__builtin_isinf_sign`, or its `__isinf` function under
/// compilers it does not take for GCC 4.4 or later) gives -1, while the
/// macOS, FreeBSD and musl macros give 1.  Both are written out.
#[inline(always)]
pub fn isinf(x: c_double) -> c_int {
    if x == c_double::INFINITY {
        1
    } else if x == c_double::NEG_INFINITY {
        if cfg!(all(target_os = "linux", target_env = "gnu")) {
            -1
        } else {
            1
        }
    } else {
        0
    }
}

/// `<stdlib.h>`: abs(), labs(), llabs().
///
/// Not declared from libc but written out: Postgres is compiled with
/// `-fwrapv`, and under it the compilers treat these as builtins whose
/// result for INT_MIN (LONG_MIN, LLONG_MIN) is that same value, as two's
/// complement negation gives.  A Rust call to the libc function is not the
/// same: LLVM replaces it with an `llvm.abs` that assumes the argument is
/// not INT_MIN (C leaves abs(INT_MIN) undefined), and code after it can then
/// differ from the C, for example by dividing the result as unsigned.
/// `wrapping_abs` is the `-fwrapv` result.  They stay `unsafe fn`, as the
/// extern declarations were, so callers are unchanged.
#[inline(always)]
pub unsafe fn abs(j: c_int) -> c_int {
    j.wrapping_abs()
}

/// See abs().
#[cfg(not(windows))]
#[inline(always)]
pub unsafe fn labs(j: c_long) -> c_long {
    j.wrapping_abs()
}

/// See abs().
#[cfg(windows)]
#[inline(always)]
pub unsafe fn llabs(j: c_longlong) -> c_longlong {
    j.wrapping_abs()
}

/// `<float.h>`: the number of decimal digits that a float keeps through a
/// round trip, `#define FLT_DIG __FLT_DIG__`, which the compiler defines as
/// the int 6 for the IEEE single format.
pub const FLT_DIG: c_int = 6;

/// `<float.h>`: the same for a double, `#define DBL_DIG __DBL_DIG__`, the
/// int 15 for the IEEE double format.
pub const DBL_DIG: c_int = 15;

/// `<math.h>`: `#define HUGE_VAL __builtin_huge_val()` (macOS, glibc, musl
/// and FreeBSD with a GCC-compatible compiler), the double positive infinity
/// on IEEE platforms, which Postgres requires.
pub const HUGE_VAL: c_double = c_double::INFINITY;

/// `<math.h>`: `#define HUGE_VALF __builtin_huge_valf()`, the float
/// positive infinity.  C99 requires every `<math.h>` to define it, so a C
/// test `#if !defined(HUGE_VALF)` is false on every supported platform.
pub const HUGE_VALF: c_float = c_float::INFINITY;

/// `<math.h>`: pi, a double.  The macOS SDK defines
/// `M_PI 3.14159265358979323846264338327950288`, glibc and musl
/// `M_PI 3.14159265358979323846`, and utils/float.h, for a `<math.h>` that
/// lacks it, `M_PI 3.14159265358979323846`.  Each is an unsuffixed literal,
/// a double, and all round to the same double, 0x400921fb54442d18, which is
/// `f64::consts::PI` (checked below; clippy rejects the literal).
pub const M_PI: c_double = core::f64::consts::PI;
const _: () = core::assert!(M_PI.to_bits() == 0x400921fb54442d18);

/// `<sys/types.h>`: the BSD names for the unsigned types.
pub type u_char = c_uchar;
pub type u_int = c_uint;

/// `<sys/socket.h>`: the IPv4 address family.  2 on every platform Postgres
/// supports.
pub const AF_INET: c_int = 2;

/// `<netinet/in.h>`: the protocol numbers of TCP and IPv6, 6 and 41 on
/// every platform (they are assigned by IANA).  By hand because glibc
/// declares each both as an enumerator of an anonymous enum and as a macro
/// of the same name (`#define IPPROTO_TCP IPPROTO_TCP`), and bindgen then
/// emits two constants of one name; the macOS SDK has plain macros.
pub const IPPROTO_TCP: c_int = 6;
pub const IPPROTO_IPV6: c_int = 41;

/// `<sys/epoll.h>`, glibc: the epoll events storage/ipc/waiteventset.c
/// uses.  By hand because glibc declares each as an enumerator of `enum
/// EPOLL_EVENTS` followed by a macro of the same name (`#define EPOLLIN
/// EPOLLIN`), and bindgen then emits two constants of one name.  Their type
/// is unsigned int: the enum also holds `EPOLLET = 1u << 31`, which does
/// not fit an int, so every enumerator of it is unsigned.  EPOLLRDHUP is
/// declared unconditionally (not only under _GNU_SOURCE).  The values are
/// glibc's sys/epoll.h, read in the rostgres-dev image (aarch64, glibc 2.41);
/// the header is the same for every architecture.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub const EPOLLIN: c_uint = 0x001;
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub const EPOLLOUT: c_uint = 0x004;
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub const EPOLLERR: c_uint = 0x008;
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub const EPOLLHUP: c_uint = 0x010;
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub const EPOLLRDHUP: c_uint = 0x2000;

/// `<sys/epoll.h>`, glibc: `EPOLL_CLOEXEC = 02000000` in an enum of
/// bits/epoll.h, with `#define EPOLL_CLOEXEC EPOLL_CLOEXEC` (by hand for
/// the same reason).  Read in the rostgres-dev image (aarch64, glibc 2.41).
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub const EPOLL_CLOEXEC: c_int = 0o2000000;

/// `<sys/signalfd.h>`, glibc: `SFD_CLOEXEC = 02000000` and `SFD_NONBLOCK =
/// 00004000` in an enum of bits/signalfd.h, each with a macro of the same
/// name (by hand for the same reason).  Read in the rostgres-dev image
/// (aarch64, glibc 2.41).
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub const SFD_CLOEXEC: c_int = 0o2000000;
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub const SFD_NONBLOCK: c_int = 0o0004000;

/// `<poll.h>`, glibc: `# define POLLRDHUP 0x2000` in bits/poll.h, under
/// __USE_GNU, which the bindings see as the C does (build.rs,
/// c_feature_macros()); re-exported here, where ports on glibc import it.
/// Other platforms that have it get it from the bindings too.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub use crate::POLLRDHUP;

/// `<sys/event.h>`: `#define NOTE_EXIT 0x80000000` in the macOS SDK and
/// FreeBSD, a hexadecimal constant that does not fit an int and so is an
/// unsigned int, the type of struct kevent's fflags; bindgen would make it
/// an i64.
#[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
pub const NOTE_EXIT: c_uint = 0x80000000;

/// `<errno.h>`: error numbers.  Only EINVAL has the same value everywhere;
/// the others are given for the platforms whose values have been checked
/// against the system header, so that a new platform fails to compile
/// instead of reporting the wrong error.
pub const EINVAL: c_int = 22;

/// ENOENT is 2 in the macOS SDK's sys/errno.h and in Linux's
/// asm-generic/errno-base.h; the Linux value has not been checked against a
/// Linux system here.
#[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
pub const ENOENT: c_int = 2;
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub const ENOENT: c_int = 2;

/// utils/init/miscinit.c: EPERM 1, ESRCH 3, EACCES 13, EEXIST 17,
/// ENOTDIR 20 and ENOSPC 28, the same in the macOS SDK's sys/errno.h,
/// FreeBSD's sys/errno.h and Linux's asm-generic/errno-base.h; the Linux
/// values have not been checked against a Linux system here.
#[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
pub const EPERM: c_int = 1;
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub const EPERM: c_int = 1;
#[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
pub const ESRCH: c_int = 3;
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub const ESRCH: c_int = 3;
#[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
pub const EACCES: c_int = 13;
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub const EACCES: c_int = 13;
#[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
pub const EEXIST: c_int = 17;
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub const EEXIST: c_int = 17;
#[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
pub const ENOTDIR: c_int = 20;
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub const ENOTDIR: c_int = 20;
#[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
pub const ENOSPC: c_int = 28;
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub const ENOSPC: c_int = 28;

#[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
pub const EMSGSIZE: c_int = 40;
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub const EMSGSIZE: c_int = 90;

/// EDOM is 33 in the macOS SDK's sys/errno.h, FreeBSD's and Linux's
/// asm-generic/errno-base.h; the Linux value has not been checked against a
/// Linux system here.
#[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
pub const EDOM: c_int = 33;
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub const EDOM: c_int = 33;

/// ERANGE is 34 in the macOS SDK's sys/errno.h, FreeBSD's and Linux's
/// asm-generic/errno-base.h; the Linux value has not been checked against a
/// Linux system here.
#[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
pub const ERANGE: c_int = 34;
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub const ERANGE: c_int = 34;

#[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
pub const EAFNOSUPPORT: c_int = 47;
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub const EAFNOSUPPORT: c_int = 97;

/// `<netdb.h>`: the size of a buffer that holds any numeric or symbolic
/// host name getnameinfo() returns, and its flag asking for the numeric
/// form.  Both are plain integer literals, so `int`.  The values are those of
/// the macOS SDK's netdb.h (which FreeBSD shares) and of glibc's; musl's
/// NI_MAXHOST differs, so it is left out.  The glibc values have not been
/// checked against a Linux system here.
#[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
pub const NI_MAXHOST: c_int = 1025;
#[cfg(all(
    target_os = "linux",
    target_env = "gnu",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub const NI_MAXHOST: c_int = 1025;

#[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
pub const NI_NUMERICHOST: c_int = 0x00000002;
#[cfg(all(
    target_os = "linux",
    target_env = "gnu",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub const NI_NUMERICHOST: c_int = 1;

/// `<sys/stat.h>`: whether a file mode is that of a directory.
///
/// ```c
/// /* macOS, FreeBSD */
/// #define S_ISDIR(m) (((m) & S_IFMT) == S_IFDIR)
/// /* glibc */
/// #define S_ISDIR(mode) __S_ISTYPE((mode), __S_IFDIR)
/// #define __S_ISTYPE(mode, mask) (((mode) & __S_IFMT) == (mask))
/// ```
///
/// The result is an int, 1 for a directory and 0 otherwise.  S_IFMT and
/// S_IFDIR are int constants from the bindings.  mode_t is 16 bits on macOS,
/// so there the mode is promoted to int before the `&`; in glibc it is 32
/// bits unsigned and the constants are converted to it.  The mask fits in
/// 16 bits, so computing in mode_t gives the C's result on every platform.
#[inline(always)]
pub fn S_ISDIR(m: crate::mode_t) -> c_int {
    ((m & crate::S_IFMT as crate::mode_t) == crate::S_IFDIR as crate::mode_t) as c_int
}

/// `<sys/stat.h>`: whether a file mode is that of a regular file.
///
/// ```c
/// /* macOS, FreeBSD */
/// #define S_ISREG(m) (((m) & S_IFMT) == S_IFREG)
/// /* glibc */
/// #define S_ISREG(mode) __S_ISTYPE((mode), __S_IFREG)
/// ```
///
/// See S_ISDIR.
#[inline(always)]
pub fn S_ISREG(m: crate::mode_t) -> c_int {
    ((m & crate::S_IFMT as crate::mode_t) == crate::S_IFREG as crate::mode_t) as c_int
}

/// `<sys/stat.h>`: whether a file mode is that of a symbolic link.
///
/// ```c
/// /* macOS, FreeBSD */
/// #define S_ISLNK(m) (((m) & S_IFMT) == S_IFLNK)
/// /* glibc */
/// #define S_ISLNK(mode) __S_ISTYPE((mode), __S_IFLNK)
/// ```
///
/// See S_ISDIR.
#[inline(always)]
pub fn S_ISLNK(m: crate::mode_t) -> c_int {
    ((m & crate::S_IFMT as crate::mode_t) == crate::S_IFLNK as crate::mode_t) as c_int
}

/// `<sys/stat.h>`: the access, modification and status-change times of a
/// `struct stat`, in whole seconds.
///
/// In C these are macros naming a member of a timespec field of the
/// struct, and `fst.st_atime` reads it:
///
/// ```c
/// /* macOS, unless _POSIX_C_SOURCE is defined without _DARWIN_C_SOURCE */
/// #define st_atime st_atimespec.tv_sec
/// /* glibc (with __USE_XOPEN2K8, the default), musl, FreeBSD */
/// #define st_atime st_atim.tv_sec
/// ```
///
/// The twins take the struct's address.  The field names come from the
/// bindings, so a platform with other names fails to compile here.  Each
/// result is the time_t of tv_sec, a long on every supported platform.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn st_atime(st: *const crate::stat) -> c_long {
    (*st).st_atimespec.tv_sec
}
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
#[inline(always)]
pub unsafe fn st_atime(st: *const crate::stat) -> c_long {
    (*st).st_atim.tv_sec
}

/// `#define st_mtime st_mtimespec.tv_sec` (macOS), `st_mtim.tv_sec`
/// (elsewhere).  See st_atime.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn st_mtime(st: *const crate::stat) -> c_long {
    (*st).st_mtimespec.tv_sec
}
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
#[inline(always)]
pub unsafe fn st_mtime(st: *const crate::stat) -> c_long {
    (*st).st_mtim.tv_sec
}

/// `#define st_ctime st_ctimespec.tv_sec` (macOS), `st_ctim.tv_sec`
/// (elsewhere).  See st_atime.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn st_ctime(st: *const crate::stat) -> c_long {
    (*st).st_ctimespec.tv_sec
}
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
#[inline(always)]
pub unsafe fn st_ctime(st: *const crate::stat) -> c_long {
    (*st).st_ctim.tv_sec
}

/// `<sys/wait.h>`: whether a wait status is that of a process that exited
/// normally.
///
/// ```c
/// /* macOS (the _W_INT of a build without _POSIX_C_SOURCE reads the int) */
/// #define _WSTATUS(x)     (_W_INT(x) & 127)
/// #define WIFEXITED(x)    (_WSTATUS(x) == 0)
/// /* glibc */
/// #define __WTERMSIG(status)  ((status) & 0x7f)
/// #define __WIFEXITED(status) (__WTERMSIG(status) == 0)
/// ```
///
/// Both are an int comparison.  The glibc form is quoted from memory of
/// bits/waitstatus.h and has not been checked against a Linux system here.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub fn WIFEXITED(x: c_int) -> c_int {
    ((x & 127) == 0) as c_int
}
#[cfg(target_os = "linux")]
#[inline(always)]
pub fn WIFEXITED(status: c_int) -> c_int {
    ((status & 0x7f) == 0) as c_int
}

/// `<sys/wait.h>`: the exit status of a process that exited normally.
///
/// ```c
/// /* macOS (__DARWIN_UNIX03) */
/// #define WEXITSTATUS(x)  ((_W_INT(x) >> 8) & 0x000000ff)
/// /* glibc */
/// #define __WEXITSTATUS(status)   (((status) & 0xff00) >> 8)
/// ```
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub fn WEXITSTATUS(x: c_int) -> c_int {
    (x >> 8) & 0x000000ff
}
#[cfg(target_os = "linux")]
#[inline(always)]
pub fn WEXITSTATUS(status: c_int) -> c_int {
    (status & 0xff00) >> 8
}

/// `<sys/wait.h>`: whether a wait status is that of a process killed by a
/// signal.
///
/// ```c
/// /* macOS */
/// #define _WSTOPPED       0177
/// #define WIFSIGNALED(x)  (_WSTATUS(x) != _WSTOPPED && _WSTATUS(x) != 0)
/// /* glibc */
/// #define __WIFSIGNALED(status) \
///   (((signed char) (((status) & 0x7f) + 1) >> 1) > 0)
/// ```
///
/// In the glibc form `((status) & 0x7f) + 1` is at most 128, so the int
/// addition cannot overflow; the conversion to signed char wraps 128 to
/// -128, as `as i8` does.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub fn WIFSIGNALED(x: c_int) -> c_int {
    ((x & 127) != 0o177 && (x & 127) != 0) as c_int
}
#[cfg(target_os = "linux")]
#[inline(always)]
pub fn WIFSIGNALED(status: c_int) -> c_int {
    ((((status & 0x7f) + 1) as c_schar as c_int >> 1) > 0) as c_int
}

/// `<sys/wait.h>`: the number of the signal that killed a process.
///
/// ```c
/// /* macOS */
/// #define WTERMSIG(x)     (_WSTATUS(x))
/// /* glibc */
/// #define __WTERMSIG(status)  ((status) & 0x7f)
/// ```
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub fn WTERMSIG(x: c_int) -> c_int {
    x & 127
}
#[cfg(target_os = "linux")]
#[inline(always)]
pub fn WTERMSIG(status: c_int) -> c_int {
    status & 0x7f
}

/// `<gssapi/gssapi.h>`: `#define GSS_C_NO_CONTEXT ((gss_ctx_id_t) 0)`
#[cfg(ENABLE_GSS)]
pub const GSS_C_NO_CONTEXT: crate::gss_ctx_id_t = core::ptr::null_mut();

/// `<gssapi/gssapi.h>`: `#define GSS_C_NO_CREDENTIAL ((gss_cred_id_t) 0)`
#[cfg(ENABLE_GSS)]
pub const GSS_C_NO_CREDENTIAL: crate::gss_cred_id_t = core::ptr::null_mut();

/// `<gssapi/gssapi.h>`: `#define GSS_C_NO_BUFFER ((gss_buffer_t) 0)`
#[cfg(ENABLE_GSS)]
pub const GSS_C_NO_BUFFER: crate::gss_buffer_t = core::ptr::null_mut();

/// `<gssapi/gssapi.h>`:
/// `#define GSS_C_NO_CHANNEL_BINDINGS ((gss_channel_bindings_t) 0)`
#[cfg(ENABLE_GSS)]
pub const GSS_C_NO_CHANNEL_BINDINGS: crate::gss_channel_bindings_t = core::ptr::null_mut();

/// `<assert.h>`: `assert(e)`.
///
/// The C library's assert, not Postgres's Assert: it is compiled in unless
/// NDEBUG is defined, which Meson does only when b_ndebug is set, and the
/// Postgres build leaves it at its default, false.  So, unlike Assert!, it
/// checks in every build.  On failure it calls the C library's own failure
/// function, as the macro does, which prints a message and aborts:
///
/// ```c
/// /* macOS */
/// #define assert(e) \
///     (__builtin_expect(!(e), 0) ? __assert_rtn(__func__, __ASSERT_FILE_NAME, __LINE__, #e) : (void)0)
/// /* glibc */
/// #define assert(expr) \
///     ((expr) ? __ASSERT_VOID_CAST (0) : __assert_fail (#expr, __FILE__, __LINE__, __ASSERT_FUNCTION))
/// ```
///
/// The message names the Rust file and line instead of the C's.  The
/// function name is the one `pg_func!` declares, which the calling function
/// must have.  Import it by name (`use pg_sys::libc::assert;`); that
/// shadows Rust's own assert!, which panics.
#[macro_export]
#[doc(hidden)]
macro_rules! __libc_assert {
    ($e:expr) => {
        if !($e) {
            $crate::libc::__assert_failed(
                __PG_FUNC__,
                $crate::__pg_file!(),
                ::core::line!() as ::core::ffi::c_int,
                ::core::concat!(::core::stringify!($e), "\0")
                    .as_ptr()
                    .cast::<::core::ffi::c_char>(),
            );
        }
    };
}
pub use crate::__libc_assert as assert;

/// The failure branch of `assert`: the C library function the macro calls,
/// with its arguments put in the order that library expects.
#[cold]
#[inline(never)]
pub unsafe fn __assert_failed(
    func: *const c_char,
    file: *const c_char,
    line: c_int,
    expr: *const c_char,
) -> ! {
    #[cfg(target_vendor = "apple")]
    {
        __assert_rtn(func, file, line, expr)
    }
    #[cfg(target_os = "freebsd")]
    {
        __assert(func, file, line, expr)
    }
    #[cfg(target_os = "linux")]
    {
        __assert_fail(expr, file, line as c_uint, func)
    }
}

/// `<unistd.h>`: the sysconf() name of the page size.  `#define
/// _SC_PAGESIZE 29` in the macOS SDK; in glibc an enumerator of an
/// anonymous enum followed by `#define _SC_PAGESIZE _SC_PAGESIZE` (so not
/// allowlisted: bindgen would emit it twice), whose value is 30
/// (bits/confname.h; checked on Linux arm64 with a C program).  An int on
/// both.
#[cfg(target_vendor = "apple")]
pub const _SC_PAGESIZE: c_int = 29;
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub const _SC_PAGESIZE: c_int = 30;

/// glibc, under __USE_GNU, which the bindings see as the C does (build.rs,
/// c_feature_macros()): `<fcntl.h>`'s `# define O_DIRECT __O_DIRECT` (an
/// int, `0200000` on arm64 and `040000` on x86-64, from bits/fcntl.h),
/// `#define SYNC_FILE_RANGE_WRITE 2` and sync_file_range(), and
/// `<unistd.h>`'s syncfs().  Re-exported here, where ports on glibc import
/// them; the last three are in build.rs's GLIBC_ALLOWLIST.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub use crate::{O_DIRECT, SYNC_FILE_RANGE_WRITE, sync_file_range, syncfs};

/// `<errno.h>`: errno is a macro for an lvalue, `(*__error())` on macOS and
/// FreeBSD and `(*__errno_location())` in glibc and musl.  The twin returns
/// the pointer; `errno = EINVAL` is `*errno() = EINVAL`.
#[inline(always)]
pub unsafe fn errno() -> *mut c_int {
    __errno_location()
}

/// `<signal.h>`: add a signal to a signal set.
///
/// The macOS SDK declares a function and then hides it behind a macro, which
/// is what the compiled C uses (__sigbits() is quoted at sigdelset()):
///
/// ```c
/// #define sigaddset(set, signo)   (*(set) |= __sigbits(signo), 0)
/// ```
///
/// In glibc and FreeBSD sigaddset() is a function, declared below.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn sigaddset(set: *mut crate::sigset_t, signo: c_int) -> c_int {
    *set |= __sigbits(signo);
    0
}

/// `<signal.h>`: remove a signal from a signal set.
///
/// The macOS SDK declares a function and then hides it behind a macro, which
/// is what the compiled C uses:
///
/// ```c
/// __header_always_inline unsigned int
/// __sigbits(int __signo)
/// {
///     if (__signo == 0 || __signo > __DARWIN_NSIG)
///         return (0);
///     return (1U << (__signo - 1));
/// }
/// #define sigdelset(set, signo)   (*(set) &= ~__sigbits(signo), 0)
/// ```
///
/// sigset_t is a 32-bit unsigned int there and __DARWIN_NSIG is 32.  In
/// glibc and FreeBSD sigdelset() is a function, declared below.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn sigdelset(set: *mut crate::sigset_t, signo: c_int) -> c_int {
    *set &= !__sigbits(signo);
    0
}

/// See sigdelset().
#[cfg(target_vendor = "apple")]
#[inline(always)]
fn __sigbits(__signo: c_int) -> c_uint {
    /* __DARWIN_NSIG is 32 */
    if __signo == 0 || __signo > 32 {
        return 0;
    }
    1u32.wrapping_shl((__signo - 1) as c_uint)
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
unsafe extern "C" {
    /// `<signal.h>`: a function in glibc, musl and FreeBSD.
    pub fn sigaddset(set: *mut crate::sigset_t, signo: c_int) -> c_int;
    /// `<signal.h>`: a function in glibc, musl and FreeBSD.
    pub fn sigdelset(set: *mut crate::sigset_t, signo: c_int) -> c_int;
}

/// `<signal.h>`: initialize a signal set to empty.
///
/// A macro in the macOS SDK, which is what the compiled C uses:
///
/// ```c
/// #define sigemptyset(set)    (*(set) = 0, 0)
/// ```
///
/// In glibc and FreeBSD sigemptyset() is a function, declared below.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn sigemptyset(set: *mut crate::sigset_t) -> c_int {
    *set = 0;
    0
}

/// `<signal.h>`: initialize a signal set to full.
///
/// A macro in the macOS SDK, which is what the compiled C uses:
///
/// ```c
/// #define sigfillset(set)     (*(set) = ~(sigset_t)0, 0)
/// ```
///
/// In glibc and FreeBSD sigfillset() is a function, declared below.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn sigfillset(set: *mut crate::sigset_t) -> c_int {
    *set = !(0 as crate::sigset_t);
    0
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
unsafe extern "C" {
    /// `<signal.h>`: a function in glibc, musl and FreeBSD.
    pub fn sigemptyset(set: *mut crate::sigset_t) -> c_int;
    /// `<signal.h>`: a function in glibc, musl and FreeBSD.
    pub fn sigfillset(set: *mut crate::sigset_t) -> c_int;
}

/*
 * `<sys/resource.h>`: the counters of struct rusage after ru_stime.
 *
 * macOS declares each as a plain `long ru_X;`.  glibc
 * (bits/types/struct_rusage.h) wraps each in an anonymous union with a
 * word-sized twin, which bindgen names __bindgen_anon_1 to
 * __bindgen_anon_14 in declaration order: ru_maxrss, ru_ixrss, ru_idrss,
 * ru_isrss, ru_minflt, ru_majflt, ru_nswap, ru_inblock, ru_oublock,
 * ru_msgsnd, ru_msgrcv, ru_nsignals, ru_nvcsw, ru_nivcsw.  So `r.ru_X` in
 * C is `ru_X(&raw const r)` here.  Both union members are 8 bytes on LP64
 * (long and __syscall_slong_t), so reading the long member reads what the
 * kernel stored.  Another platform has no twin and fails to compile.
 */

/// `r->ru_maxrss`.  macOS: `long ru_maxrss;`.  glibc:
/// `__extension__ union { long int ru_maxrss; __syscall_slong_t __ru_maxrss_word; };`
/// (the 1st union of struct rusage).
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn ru_maxrss(r: *const crate::rusage) -> c_long {
    (*r).ru_maxrss
}
#[cfg(target_os = "linux")]
#[inline(always)]
pub unsafe fn ru_maxrss(r: *const crate::rusage) -> c_long {
    (*r).__bindgen_anon_1.ru_maxrss
}

/// `r->ru_minflt`.  macOS: `long ru_minflt;`.  glibc:
/// `__extension__ union { long int ru_minflt; __syscall_slong_t __ru_minflt_word; };`
/// (the 5th union of struct rusage).
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn ru_minflt(r: *const crate::rusage) -> c_long {
    (*r).ru_minflt
}
#[cfg(target_os = "linux")]
#[inline(always)]
pub unsafe fn ru_minflt(r: *const crate::rusage) -> c_long {
    (*r).__bindgen_anon_5.ru_minflt
}

/// `r->ru_majflt`.  macOS: `long ru_majflt;`.  glibc:
/// `__extension__ union { long int ru_majflt; __syscall_slong_t __ru_majflt_word; };`
/// (the 6th union of struct rusage).
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn ru_majflt(r: *const crate::rusage) -> c_long {
    (*r).ru_majflt
}
#[cfg(target_os = "linux")]
#[inline(always)]
pub unsafe fn ru_majflt(r: *const crate::rusage) -> c_long {
    (*r).__bindgen_anon_6.ru_majflt
}

/// `r->ru_nswap`.  macOS: `long ru_nswap;`.  glibc:
/// `__extension__ union { long int ru_nswap; __syscall_slong_t __ru_nswap_word; };`
/// (the 7th union of struct rusage).
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn ru_nswap(r: *const crate::rusage) -> c_long {
    (*r).ru_nswap
}
#[cfg(target_os = "linux")]
#[inline(always)]
pub unsafe fn ru_nswap(r: *const crate::rusage) -> c_long {
    (*r).__bindgen_anon_7.ru_nswap
}

/// `r->ru_inblock`.  macOS: `long ru_inblock;`.  glibc:
/// `__extension__ union { long int ru_inblock; __syscall_slong_t __ru_inblock_word; };`
/// (the 8th union of struct rusage).
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn ru_inblock(r: *const crate::rusage) -> c_long {
    (*r).ru_inblock
}
#[cfg(target_os = "linux")]
#[inline(always)]
pub unsafe fn ru_inblock(r: *const crate::rusage) -> c_long {
    (*r).__bindgen_anon_8.ru_inblock
}

/// `r->ru_oublock`.  macOS: `long ru_oublock;`.  glibc:
/// `__extension__ union { long int ru_oublock; __syscall_slong_t __ru_oublock_word; };`
/// (the 9th union of struct rusage).
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn ru_oublock(r: *const crate::rusage) -> c_long {
    (*r).ru_oublock
}
#[cfg(target_os = "linux")]
#[inline(always)]
pub unsafe fn ru_oublock(r: *const crate::rusage) -> c_long {
    (*r).__bindgen_anon_9.ru_oublock
}

/// `r->ru_msgsnd`.  macOS: `long ru_msgsnd;`.  glibc:
/// `__extension__ union { long int ru_msgsnd; __syscall_slong_t __ru_msgsnd_word; };`
/// (the 10th union of struct rusage).
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn ru_msgsnd(r: *const crate::rusage) -> c_long {
    (*r).ru_msgsnd
}
#[cfg(target_os = "linux")]
#[inline(always)]
pub unsafe fn ru_msgsnd(r: *const crate::rusage) -> c_long {
    (*r).__bindgen_anon_10.ru_msgsnd
}

/// `r->ru_msgrcv`.  macOS: `long ru_msgrcv;`.  glibc:
/// `__extension__ union { long int ru_msgrcv; __syscall_slong_t __ru_msgrcv_word; };`
/// (the 11th union of struct rusage).
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn ru_msgrcv(r: *const crate::rusage) -> c_long {
    (*r).ru_msgrcv
}
#[cfg(target_os = "linux")]
#[inline(always)]
pub unsafe fn ru_msgrcv(r: *const crate::rusage) -> c_long {
    (*r).__bindgen_anon_11.ru_msgrcv
}

/// `r->ru_nsignals`.  macOS: `long ru_nsignals;`.  glibc:
/// `__extension__ union { long int ru_nsignals; __syscall_slong_t __ru_nsignals_word; };`
/// (the 12th union of struct rusage).
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn ru_nsignals(r: *const crate::rusage) -> c_long {
    (*r).ru_nsignals
}
#[cfg(target_os = "linux")]
#[inline(always)]
pub unsafe fn ru_nsignals(r: *const crate::rusage) -> c_long {
    (*r).__bindgen_anon_12.ru_nsignals
}

/// `r->ru_nvcsw`.  macOS: `long ru_nvcsw;`.  glibc:
/// `__extension__ union { long int ru_nvcsw; __syscall_slong_t __ru_nvcsw_word; };`
/// (the 13th union of struct rusage).
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn ru_nvcsw(r: *const crate::rusage) -> c_long {
    (*r).ru_nvcsw
}
#[cfg(target_os = "linux")]
#[inline(always)]
pub unsafe fn ru_nvcsw(r: *const crate::rusage) -> c_long {
    (*r).__bindgen_anon_13.ru_nvcsw
}

/// `r->ru_nivcsw`.  macOS: `long ru_nivcsw;`.  glibc:
/// `__extension__ union { long int ru_nivcsw; __syscall_slong_t __ru_nivcsw_word; };`
/// (the 14th union of struct rusage).
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn ru_nivcsw(r: *const crate::rusage) -> c_long {
    (*r).ru_nivcsw
}
#[cfg(target_os = "linux")]
#[inline(always)]
pub unsafe fn ru_nivcsw(r: *const crate::rusage) -> c_long {
    (*r).__bindgen_anon_14.ru_nivcsw
}

/// `<netinet/in.h>`: the IPv4 wildcard address.  `(u_int32_t)0x00000000`
/// in the macOS SDK, `((in_addr_t) 0x00000000)` in glibc; both types are a
/// 32-bit unsigned int, which is what in_addr_t is in the bindings.
pub const INADDR_ANY: crate::in_addr_t = 0x00000000;

/// `<netinet/in.h>`: `s6_addr` is a macro naming the byte array of the
/// union in struct in6_addr, whose member has a different name on each
/// platform.  The twin returns a pointer to the array; `a->s6_addr[i]` is
/// `(*s6_addr(a))[i]`.
///
/// macOS (netinet6/in6.h): `#define s6_addr __u6_addr.__u6_addr8`
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn s6_addr(a: *const crate::in6_addr) -> *mut [u8; 16] {
    (&raw const (*a).__u6_addr.__u6_addr8).cast_mut()
}

/// glibc (netinet/in.h): `#define s6_addr __in6_u.__u6_addr8`
#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[inline(always)]
pub unsafe fn s6_addr(a: *const crate::in6_addr) -> *mut [u8; 16] {
    (&raw const (*a).__in6_u.__u6_addr8).cast_mut()
}

/// `<netinet/in.h>`: is the IPv6 address the unspecified one, `::`?
///
/// macOS (netinet6/in6.h):
///
/// ```c
/// #define IN6_IS_ADDR_UNSPECIFIED(a)      \
///     ((*(const __uint32_t *)(const void *)(&(a)->s6_addr[0]) == 0) && \
///     (*(const __uint32_t *)(const void *)(&(a)->s6_addr[4]) == 0) && \
///     (*(const __uint32_t *)(const void *)(&(a)->s6_addr[8]) == 0) && \
///     (*(const __uint32_t *)(const void *)(&(a)->s6_addr[12]) == 0))
/// ```
///
/// The macro's value is an int, 1 or 0; the four words are read in place
/// (in6_addr is 4-byte aligned through its union).
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn IN6_IS_ADDR_UNSPECIFIED(a: *const crate::in6_addr) -> c_int {
    let w = (&raw const (*a).__u6_addr.__u6_addr32).cast::<u32>();
    ((*w.add(0) == 0) && (*w.add(1) == 0) && (*w.add(2) == 0) && (*w.add(3) == 0)) as c_int
}

/// glibc (netinet/in.h), the branch for GCC-compatible compilers:
///
/// ```c
/// # define IN6_IS_ADDR_UNSPECIFIED(a) \
///   (__extension__                                                          \
///    ({ const struct in6_addr *__a = (const struct in6_addr *) (a);       \
///       __a->__in6_u.__u6_addr32[0] == 0                                   \
///       && __a->__in6_u.__u6_addr32[1] == 0                                \
///       && __a->__in6_u.__u6_addr32[2] == 0                                \
///       && __a->__in6_u.__u6_addr32[3] == 0; }))
/// ```
#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[inline(always)]
pub unsafe fn IN6_IS_ADDR_UNSPECIFIED(a: *const crate::in6_addr) -> c_int {
    let __a: *const crate::in6_addr = a;
    let w = (&raw const (*__a).__in6_u.__u6_addr32).cast::<u32>();
    ((*w.add(0) == 0) && (*w.add(1) == 0) && (*w.add(2) == 0) && (*w.add(3) == 0)) as c_int
}

/*
 * <ctype.h> and <wctype.h>: the character class and case functions that
 * take a locale_t.
 *
 * In glibc each of these is a function, declared in <ctype.h> or
 * <wctype.h> and bound from the bindings (SYSTEM_ALLOWLIST in build.rs).
 * glibc's <ctype.h> also makes tolower_l() and toupper_l() macros when an
 * optimizing GCC-compatible compiler builds the C:
 *
 * ```c
 * #  define __tolower_l(c, locale) \
 *   __tobody (c, __tolower_l, (locale)->__ctype_tolower, (c, locale))
 * #  define tolower_l(c, locale)	__tolower_l ((c), (locale))
 * ```
 *
 * __tobody() reads `(locale)->__ctype_tolower[(int) (c)]` when the argument
 * is one byte wide, and calls the function __tolower_l() otherwise.  The
 * functions read the same table for every value from -128 to 255
 * (`c >= -128 && c < 256 ? l->__ctype_tolower[c] : c`), so calling them
 * gives the macro's result for every argument a caller can pass.
 *
 * In the macOS SDK they are all inline functions (<xlocale/_ctype.h>,
 * <xlocale/___wctype.h>, `__header_inline`, chosen whenever the compiler
 * defines __GNUC__, as clang does), which bindgen does not translate.  The
 * twins below carry their bodies over.  What the compiled C calls is
 * __maskrune_l(), ___tolower_l() and ___toupper_l(), and it reads
 * _DefaultRuneLocale for ASCII characters: those come from the bindings.
 *
 * Other platforms have neither and fail to compile.
 */

#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub use crate::{
    isalnum_l, isalpha_l, isdigit_l, isgraph_l, islower_l, isprint_l, ispunct_l, isspace_l,
    isupper_l, iswalnum_l, iswalpha_l, iswdigit_l, iswgraph_l, iswlower_l, iswprint_l, iswpunct_l,
    iswspace_l, iswupper_l, iswxdigit_l, isxdigit_l, tolower_l, toupper_l, towlower_l, towupper_l,
};

/// `<_ctype.h>` (macOS): the character class bits of `_RuneLocale`.  Each
/// is a `long` constant (`#define _CTYPE_A 0x00000100L`).
#[cfg(target_vendor = "apple")]
pub const _CTYPE_A: c_long = 0x00000100;
#[cfg(target_vendor = "apple")]
pub const _CTYPE_D: c_long = 0x00000400;
#[cfg(target_vendor = "apple")]
pub const _CTYPE_G: c_long = 0x00000800;
#[cfg(target_vendor = "apple")]
pub const _CTYPE_L: c_long = 0x00001000;
#[cfg(target_vendor = "apple")]
pub const _CTYPE_P: c_long = 0x00002000;
#[cfg(target_vendor = "apple")]
pub const _CTYPE_S: c_long = 0x00004000;
#[cfg(target_vendor = "apple")]
pub const _CTYPE_U: c_long = 0x00008000;
#[cfg(target_vendor = "apple")]
pub const _CTYPE_X: c_long = 0x00010000;
#[cfg(target_vendor = "apple")]
pub const _CTYPE_R: c_long = 0x00040000;

/// `<_ctype.h>` (macOS):
///
/// ```c
/// __DARWIN_CTYPE_TOP_inline int
/// isascii(int _c)
/// {
///     return ((_c & ~0x7F) == 0);
/// }
/// ```
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub fn isascii(_c: c_int) -> c_int {
    ((_c & !0x7F) == 0) as c_int
}

/// `<ctype.h>` (glibc), where isascii is a macro whenever `__USE_MISC` is
/// defined, as it is in every Postgres build:
///
/// ```c
/// # define __isascii(c)	(((c) & ~0x7f) == 0)	/* If C is a 7 bit value.  */
/// # define isascii(c)	__isascii (c)
/// ```
#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[inline(always)]
pub fn isascii(c: c_int) -> c_int {
    ((c & !0x7f) == 0) as c_int
}

/// `<xlocale/_ctype.h>` (macOS):
///
/// ```c
/// __DARWIN_CTYPE_inline int
/// __istype_l(__darwin_ct_rune_t _c, unsigned long _f, locale_t _l)
/// {
///     return !!(isascii(_c) ? (_DefaultRuneLocale.__runetype[_c] & _f)
///         : __maskrune_l(_c, _f, _l));
/// }
/// ```
///
/// The two arms of the conditional are an `unsigned long` and an `int`;
/// `!!` only tests them against zero.  An ASCII character is looked up in
/// the C locale's table, whatever `_l` is.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn __istype_l(_c: crate::__darwin_ct_rune_t, _f: c_ulong, _l: crate::locale_t) -> c_int {
    (if isascii(_c) != 0 {
        /* 0 <= _c <= 127: within the 256 entries of __runetype */
        ((*(&raw const crate::_DefaultRuneLocale.__runetype as *const crate::__uint32_t)
            .add(_c as usize)) as c_ulong
            & _f)
            != 0
    } else {
        crate::__maskrune_l(_c, _f, _l) != 0
    }) as c_int
}

/// `<xlocale/_ctype.h>` (macOS):
///
/// ```c
/// __DARWIN_CTYPE_inline __darwin_ct_rune_t
/// __toupper_l(__darwin_ct_rune_t _c, locale_t _l)
/// {
///     return isascii(_c) ? _DefaultRuneLocale.__mapupper[_c]
///         : ___toupper_l(_c, _l);
/// }
/// ```
///
/// __mapupper holds `__darwin_rune_t`, an int like `__darwin_ct_rune_t`.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn __toupper_l(
    _c: crate::__darwin_ct_rune_t,
    _l: crate::locale_t,
) -> crate::__darwin_ct_rune_t {
    if isascii(_c) != 0 {
        /* 0 <= _c <= 127: within the 256 entries of __mapupper */
        *(&raw const crate::_DefaultRuneLocale.__mapupper as *const crate::__darwin_rune_t)
            .add(_c as usize)
    } else {
        crate::___toupper_l(_c, _l)
    }
}

/// `<xlocale/_ctype.h>` (macOS):
///
/// ```c
/// __DARWIN_CTYPE_inline __darwin_ct_rune_t
/// __tolower_l(__darwin_ct_rune_t _c, locale_t _l)
/// {
///     return isascii(_c) ? _DefaultRuneLocale.__maplower[_c]
///         : ___tolower_l(_c, _l);
/// }
/// ```
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn __tolower_l(
    _c: crate::__darwin_ct_rune_t,
    _l: crate::locale_t,
) -> crate::__darwin_ct_rune_t {
    if isascii(_c) != 0 {
        /* 0 <= _c <= 127: within the 256 entries of __maplower */
        *(&raw const crate::_DefaultRuneLocale.__maplower as *const crate::__darwin_rune_t)
            .add(_c as usize)
    } else {
        crate::___tolower_l(_c, _l)
    }
}

/// `<xlocale/_ctype.h>` (macOS): `isalnum_l(int c, locale_t l)` is
/// `__istype_l(c, _CTYPE_A|_CTYPE_D, l)`.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn isalnum_l(c: c_int, l: crate::locale_t) -> c_int {
    __istype_l(c, (_CTYPE_A | _CTYPE_D) as c_ulong, l)
}

/// `<xlocale/_ctype.h>` (macOS): `__istype_l(c, _CTYPE_A, l)`.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn isalpha_l(c: c_int, l: crate::locale_t) -> c_int {
    __istype_l(c, _CTYPE_A as c_ulong, l)
}

/// `<xlocale/_ctype.h>` (macOS): `__istype_l(c, _CTYPE_D, l)`.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn isdigit_l(c: c_int, l: crate::locale_t) -> c_int {
    __istype_l(c, _CTYPE_D as c_ulong, l)
}

/// `<xlocale/_ctype.h>` (macOS): `__istype_l(c, _CTYPE_G, l)`.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn isgraph_l(c: c_int, l: crate::locale_t) -> c_int {
    __istype_l(c, _CTYPE_G as c_ulong, l)
}

/// `<xlocale/_ctype.h>` (macOS): `__istype_l(c, _CTYPE_L, l)`.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn islower_l(c: c_int, l: crate::locale_t) -> c_int {
    __istype_l(c, _CTYPE_L as c_ulong, l)
}

/// `<xlocale/_ctype.h>` (macOS): `__istype_l(c, _CTYPE_R, l)`.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn isprint_l(c: c_int, l: crate::locale_t) -> c_int {
    __istype_l(c, _CTYPE_R as c_ulong, l)
}

/// `<xlocale/_ctype.h>` (macOS): `__istype_l(c, _CTYPE_P, l)`.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn ispunct_l(c: c_int, l: crate::locale_t) -> c_int {
    __istype_l(c, _CTYPE_P as c_ulong, l)
}

/// `<xlocale/_ctype.h>` (macOS): `__istype_l(c, _CTYPE_S, l)`.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn isspace_l(c: c_int, l: crate::locale_t) -> c_int {
    __istype_l(c, _CTYPE_S as c_ulong, l)
}

/// `<xlocale/_ctype.h>` (macOS): `__istype_l(c, _CTYPE_U, l)`.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn isupper_l(c: c_int, l: crate::locale_t) -> c_int {
    __istype_l(c, _CTYPE_U as c_ulong, l)
}

/// `<xlocale/_ctype.h>` (macOS): `__istype_l(c, _CTYPE_X, l)`.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn isxdigit_l(c: c_int, l: crate::locale_t) -> c_int {
    __istype_l(c, _CTYPE_X as c_ulong, l)
}

/// `<xlocale/_ctype.h>` (macOS): `tolower_l(int c, locale_t l)` is
/// `__tolower_l(c, l)`.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn tolower_l(c: c_int, l: crate::locale_t) -> c_int {
    __tolower_l(c, l)
}

/// `<xlocale/_ctype.h>` (macOS): `toupper_l(int c, locale_t l)` is
/// `__toupper_l(c, l)`.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn toupper_l(c: c_int, l: crate::locale_t) -> c_int {
    __toupper_l(c, l)
}

/// `<xlocale/___wctype.h>` (macOS): `iswalnum_l(wint_t _wc, locale_t _l)`
/// is `__istype_l(_wc, _CTYPE_A|_CTYPE_D, _l)`.  wint_t is an int there,
/// like `__darwin_ct_rune_t`.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn iswalnum_l(_wc: crate::wint_t, _l: crate::locale_t) -> c_int {
    __istype_l(_wc, (_CTYPE_A | _CTYPE_D) as c_ulong, _l)
}

/// `<xlocale/___wctype.h>` (macOS): `__istype_l(_wc, _CTYPE_A, _l)`.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn iswalpha_l(_wc: crate::wint_t, _l: crate::locale_t) -> c_int {
    __istype_l(_wc, _CTYPE_A as c_ulong, _l)
}

/// `<xlocale/___wctype.h>` (macOS): `__istype_l(_wc, _CTYPE_D, _l)`.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn iswdigit_l(_wc: crate::wint_t, _l: crate::locale_t) -> c_int {
    __istype_l(_wc, _CTYPE_D as c_ulong, _l)
}

/// `<xlocale/___wctype.h>` (macOS): `__istype_l(_wc, _CTYPE_G, _l)`.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn iswgraph_l(_wc: crate::wint_t, _l: crate::locale_t) -> c_int {
    __istype_l(_wc, _CTYPE_G as c_ulong, _l)
}

/// `<xlocale/___wctype.h>` (macOS): `__istype_l(_wc, _CTYPE_L, _l)`.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn iswlower_l(_wc: crate::wint_t, _l: crate::locale_t) -> c_int {
    __istype_l(_wc, _CTYPE_L as c_ulong, _l)
}

/// `<xlocale/___wctype.h>` (macOS): `__istype_l(_wc, _CTYPE_R, _l)`.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn iswprint_l(_wc: crate::wint_t, _l: crate::locale_t) -> c_int {
    __istype_l(_wc, _CTYPE_R as c_ulong, _l)
}

/// `<xlocale/___wctype.h>` (macOS): `__istype_l(_wc, _CTYPE_P, _l)`.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn iswpunct_l(_wc: crate::wint_t, _l: crate::locale_t) -> c_int {
    __istype_l(_wc, _CTYPE_P as c_ulong, _l)
}

/// `<xlocale/___wctype.h>` (macOS): `__istype_l(_wc, _CTYPE_S, _l)`.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn iswspace_l(_wc: crate::wint_t, _l: crate::locale_t) -> c_int {
    __istype_l(_wc, _CTYPE_S as c_ulong, _l)
}

/// `<xlocale/___wctype.h>` (macOS): `__istype_l(_wc, _CTYPE_U, _l)`.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn iswupper_l(_wc: crate::wint_t, _l: crate::locale_t) -> c_int {
    __istype_l(_wc, _CTYPE_U as c_ulong, _l)
}

/// `<xlocale/___wctype.h>` (macOS): `__istype_l(_wc, _CTYPE_X, _l)`.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn iswxdigit_l(_wc: crate::wint_t, _l: crate::locale_t) -> c_int {
    __istype_l(_wc, _CTYPE_X as c_ulong, _l)
}

/// `<xlocale/___wctype.h>` (macOS):
///
/// ```c
/// __DARWIN_WCTYPE_TOP_inline wint_t
/// towlower_l(wint_t _wc, locale_t _l)
/// {
///         return (__tolower_l(_wc, _l));
/// }
/// ```
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn towlower_l(_wc: crate::wint_t, _l: crate::locale_t) -> crate::wint_t {
    __tolower_l(_wc, _l)
}

/// `<xlocale/___wctype.h>` (macOS): `towupper_l(wint_t _wc, locale_t _l)`
/// is `__toupper_l(_wc, _l)`.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn towupper_l(_wc: crate::wint_t, _l: crate::locale_t) -> crate::wint_t {
    __toupper_l(_wc, _l)
}

unsafe extern "C" {
    #[cfg_attr(
        any(target_vendor = "apple", target_os = "freebsd"),
        link_name = "__error"
    )]
    fn __errno_location() -> *mut c_int;

    pub fn abort() -> !;

    /* <assert.h>: the failure functions behind the assert macro */
    #[cfg(target_vendor = "apple")]
    fn __assert_rtn(
        func: *const c_char,
        file: *const c_char,
        line: c_int,
        expr: *const c_char,
    ) -> !;
    #[cfg(target_os = "freebsd")]
    fn __assert(func: *const c_char, file: *const c_char, line: c_int, expr: *const c_char) -> !;
    #[cfg(target_os = "linux")]
    fn __assert_fail(
        assertion: *const c_char,
        file: *const c_char,
        line: c_uint,
        function: *const c_char,
    ) -> !;

    /// `<stdlib.h>`.
    pub fn atof(nptr: *const c_char) -> c_double;

    pub fn atoi(nptr: *const c_char) -> c_int;

    /// `extern char **environ;`, which utils/misc/ps_status.c declares itself
    /// (`#if !defined(WIN32)`): neither the macOS SDK nor glibc (without
    /// _GNU_SOURCE) declares it in a header.
    #[cfg(not(windows))]
    pub static mut environ: *mut *mut c_char;

    /// `<stdlib.h>`.
    pub fn atol(nptr: *const c_char) -> c_long;

    /// `<time.h>`.
    #[cfg(not(windows))]
    pub fn clock_gettime(clock_id: clockid_t, tp: *mut timespec) -> c_int;

    /// `<stdlib.h>`.  port.h does not replace it, unlike qsort.
    pub fn bsearch(
        key: *const c_void,
        base: *const c_void,
        nmemb: usize,
        size: usize,
        compar: Option<unsafe extern "C" fn(*const c_void, *const c_void) -> c_int>,
    ) -> *mut c_void;

    pub fn isdigit(c: c_int) -> c_int;

    pub fn isalpha(c: c_int) -> c_int;

    pub fn isalnum(c: c_int) -> c_int;

    pub fn ispunct(c: c_int) -> c_int;

    pub fn getpid() -> c_int;

    pub fn isspace(c: c_int) -> c_int;

    pub fn isprint(c: c_int) -> c_int;

    pub fn isxdigit(c: c_int) -> c_int;

    pub fn isupper(c: c_int) -> c_int;

    pub fn tolower(c: c_int) -> c_int;

    /// `<ctype.h>`: libpq/hba.c (pg_isblank).
    pub fn isblank(c: c_int) -> c_int;

    /* <math.h> */
    pub fn acos(x: c_double) -> c_double;
    pub fn acosh(x: c_double) -> c_double;
    pub fn asin(x: c_double) -> c_double;
    pub fn asinh(x: c_double) -> c_double;
    pub fn atan(x: c_double) -> c_double;
    pub fn atan2(y: c_double, x: c_double) -> c_double;
    pub fn atanh(x: c_double) -> c_double;
    pub fn cbrt(x: c_double) -> c_double;
    pub fn cos(x: c_double) -> c_double;
    pub fn cosh(x: c_double) -> c_double;
    pub fn erf(x: c_double) -> c_double;
    pub fn erfc(x: c_double) -> c_double;
    pub fn exp(x: c_double) -> c_double;
    pub fn ceil(x: c_double) -> c_double;
    pub fn fabs(x: c_double) -> c_double;
    pub fn fabsf(x: c_float) -> c_float;
    pub fn floor(x: c_double) -> c_double;
    pub fn fmod(x: c_double, y: c_double) -> c_double;
    pub fn frexp(x: c_double, exp: *mut c_int) -> c_double;
    pub fn hypot(x: c_double, y: c_double) -> c_double;
    pub fn ldexp(x: c_double, exp: c_int) -> c_double;
    pub fn lgamma(x: c_double) -> c_double;
    pub fn log(x: c_double) -> c_double;
    pub fn log10(x: c_double) -> c_double;
    pub fn pow(x: c_double, y: c_double) -> c_double;
    pub fn rint(x: c_double) -> c_double;
    pub fn sin(x: c_double) -> c_double;
    pub fn sinh(x: c_double) -> c_double;
    pub fn sqrt(x: c_double) -> c_double;
    pub fn tan(x: c_double) -> c_double;
    pub fn tanh(x: c_double) -> c_double;
    pub fn tgamma(x: c_double) -> c_double;

    pub fn memchr(s: *const c_void, c: c_int, n: usize) -> *mut c_void;

    pub fn memcmp(s1: *const c_void, s2: *const c_void, n: usize) -> c_int;

    pub fn memcpy(dest: *mut c_void, src: *const c_void, n: usize) -> *mut c_void;

    pub fn memmove(dest: *mut c_void, src: *const c_void, n: usize) -> *mut c_void;

    pub fn memset(s: *mut c_void, c: c_int, n: usize) -> *mut c_void;

    /// `<stdio.h>`: the standard error stream.  A macro for `__stderrp` on
    /// macOS and FreeBSD, a variable of this name in glibc and musl.
    #[cfg_attr(
        any(target_vendor = "apple", target_os = "freebsd"),
        link_name = "__stderrp"
    )]
    pub static stderr: *mut FILE;

    /// `<stdio.h>`: the standard output stream.  A macro for `__stdoutp` on
    /// macOS and FreeBSD, a variable of this name in glibc and musl.
    #[cfg_attr(
        any(target_vendor = "apple", target_os = "freebsd"),
        link_name = "__stdoutp"
    )]
    pub static stdout: *mut FILE;

    /// `<stdio.h>`: the standard input stream.  A macro for `__stdinp` on
    /// macOS and FreeBSD, a variable of this name in glibc and musl.
    #[cfg_attr(
        any(target_vendor = "apple", target_os = "freebsd"),
        link_name = "__stdinp"
    )]
    pub static stdin: *mut FILE;

    /// `<stdio.h>`.
    pub fn fflush(stream: *mut FILE) -> c_int;

    /// `<stdio.h>`.  Variadic: the format checker does not cover it, so each
    /// call's arguments must be checked against its format by hand.  From
    /// the bindings on glibc (see strtol).
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    pub fn sscanf(s: *const c_char, format: *const c_char, ...) -> c_int;

    pub fn strcat(dest: *mut c_char, src: *const c_char) -> *mut c_char;
    pub fn strchr(s: *const c_char, c: c_int) -> *mut c_char;

    pub fn strcmp(s1: *const c_char, s2: *const c_char) -> c_int;

    pub fn strcpy(dest: *mut c_char, src: *const c_char) -> *mut c_char;

    pub fn strcspn(s: *const c_char, reject: *const c_char) -> usize;

    pub fn strlen(s: *const c_char) -> usize;

    pub fn strncmp(s1: *const c_char, s2: *const c_char, n: usize) -> c_int;

    pub fn strncpy(dest: *mut c_char, src: *const c_char, n: usize) -> *mut c_char;

    /// `<string.h>` (POSIX 2008; port.h declares a src/port replacement
    /// where the C library lacks it, no HAVE_STRNLEN)
    pub fn strnlen(s: *const c_char, maxlen: usize) -> usize;

    /// `<string.h>`: commands/tablespace.c
    pub fn strpbrk(s: *const c_char, accept: *const c_char) -> *mut c_char;

    pub fn strrchr(s: *const c_char, c: c_int) -> *mut c_char;

    /// `<string.h>`; port.h declares the src/port replacement of the same
    /// name where the C library lacks it (no HAVE_STRSEP).
    pub fn strsep(stringp: *mut *mut c_char, delim: *const c_char) -> *mut c_char;

    pub fn strspn(s: *const c_char, accept: *const c_char) -> usize;

    pub fn strstr(haystack: *const c_char, needle: *const c_char) -> *mut c_char;

    /// `<stdlib.h>`.
    pub fn strtod(nptr: *const c_char, endptr: *mut *mut c_char) -> c_double;

    /// `<stdlib.h>`.
    pub fn strtof(nptr: *const c_char, endptr: *mut *mut c_char) -> c_float;

    /// `<stdlib.h>`.  From the bindings on glibc, below.
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    pub fn strtol(nptr: *const c_char, endptr: *mut *mut c_char, base: c_int) -> c_long;

    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    pub fn strtoul(nptr: *const c_char, endptr: *mut *mut c_char, base: c_int) -> c_ulong;

    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    pub fn strtoull(nptr: *const c_char, endptr: *mut *mut c_char, base: c_int) -> c_ulonglong;

    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    pub fn strtoll(nptr: *const c_char, endptr: *mut *mut c_char, base: c_int) -> c_longlong;
}

/// `<stdio.h>` and `<stdlib.h>`, glibc: under the feature-test macros the
/// C is compiled with (_GNU_SOURCE; glibc 2.38 and later), the headers
/// redeclare these with an asm label, `__isoc23_sscanf` and
/// `__isoc23_strtol`, whose integer conversions accept C23's `0b` prefix
/// (guc.c's parse_int() reads with base 0).  The bindings see the headers
/// as the C does and bind each name to the symbol the C calls (build.rs:
/// c_feature_macros(), redirect_duplicates(), GLIBC_ALLOWLIST); the
/// prototypes are those above.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub use crate::{sscanf, strtol, strtoll, strtoul, strtoull};

/// `<sys/socket.h>`, glibc under __USE_GNU: the address parameter of
/// bind(), connect(), accept() and getsockname() has a transparent union
/// type, `__CONST_SOCKADDR_ARG` or `__SOCKADDR_ARG`, of pointers to every
/// sockaddr type.  A transparent union is passed as its first member,
/// `const struct sockaddr *` and `struct sockaddr *__restrict`, which is
/// what glibc declares without __USE_GNU and what the C passes.  Bindgen
/// would make it an ordinary union, built by every caller; build.rs
/// blocklists the two and the bindings use these.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub type __CONST_SOCKADDR_ARG = *const crate::sockaddr;
/// See __CONST_SOCKADDR_ARG.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub type __SOCKADDR_ARG = *mut crate::sockaddr;

/// `<handleapi.h>` (Windows):
/// `#define INVALID_HANDLE_VALUE ((HANDLE)(LONG_PTR)-1)`
#[cfg(windows)]
pub const INVALID_HANDLE_VALUE: crate::HANDLE = -1isize as crate::HANDLE;

/// `<synchapi.h>` (Windows): `#define CreateEvent CreateEventA` in a build
/// without UNICODE, which Postgres is.
#[cfg(windows)]
pub use crate::CreateEventA as CreateEvent;

/* added by e52 */

/// `st_mtime` as an lvalue (`statbuf.st_mtime = time(NULL);` in
/// basebackup.c): a pointer to `st_mtimespec.tv_sec` (macOS) or
/// `st_mtim.tv_sec` (elsewhere), the field the macro names.  See st_atime.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn st_mtime_ptr(st: *mut crate::stat) -> *mut c_long {
    &raw mut (*st).st_mtimespec.tv_sec
}
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
#[inline(always)]
pub unsafe fn st_mtime_ptr(st: *mut crate::stat) -> *mut c_long {
    &raw mut (*st).st_mtim.tv_sec
}

/* added by x1 */

/// `<semaphore.h>`: `#define SEM_FAILED ((sem_t *) 0)` (glibc, FreeBSD).
#[cfg(all(
    any(USE_UNNAMED_POSIX_SEMAPHORES, USE_NAMED_POSIX_SEMAPHORES),
    SEM_FAILED,
    any(target_os = "linux", target_os = "freebsd")
))]
pub const SEM_FAILED: *mut crate::sem_t = core::ptr::null_mut();
/// `<semaphore.h>`: `#define SEM_FAILED ((sem_t *)-1)` (macOS).
#[cfg(all(
    any(USE_UNNAMED_POSIX_SEMAPHORES, USE_NAMED_POSIX_SEMAPHORES),
    SEM_FAILED,
    target_vendor = "apple"
))]
pub const SEM_FAILED: *mut crate::sem_t = -1isize as *mut crate::sem_t;

/// `<gssapi/gssapi.h>`: `#define GSS_C_NO_OID ((gss_OID) 0)`
#[cfg(ENABLE_GSS)]
pub const GSS_C_NO_OID: crate::gss_OID = core::ptr::null_mut();

/// `<gssapi/gssapi.h>`: `#define GSS_C_NULL_OID GSS_C_NO_OID`
#[cfg(ENABLE_GSS)]
pub const GSS_C_NULL_OID: crate::gss_OID = GSS_C_NO_OID;

/// `<gssapi/gssapi.h>` (MIT Kerberos):
///
/// ```c
/// #define GSS_C_CALLING_ERROR_OFFSET 24
/// #define GSS_C_ROUTINE_ERROR_OFFSET 16
/// #define GSS_C_CALLING_ERROR_MASK ((OM_uint32) 0377ul)
/// #define GSS_C_ROUTINE_ERROR_MASK ((OM_uint32) 0377ul)
/// #define GSS_ERROR(x) \
///   ((x) & ((GSS_C_CALLING_ERROR_MASK << GSS_C_CALLING_ERROR_OFFSET) | \
///           (GSS_C_ROUTINE_ERROR_MASK << GSS_C_ROUTINE_ERROR_OFFSET)))
/// ```
///
/// Every caller passes an OM_uint32; the value is an OM_uint32, nonzero
/// when the major status has a calling or routine error.
#[cfg(ENABLE_GSS)]
#[inline(always)]
pub const fn GSS_ERROR(x: crate::OM_uint32) -> crate::OM_uint32 {
    const GSS_C_CALLING_ERROR_OFFSET: u32 = 24;
    const GSS_C_ROUTINE_ERROR_OFFSET: u32 = 16;
    const GSS_C_CALLING_ERROR_MASK: crate::OM_uint32 = 0o377;
    const GSS_C_ROUTINE_ERROR_MASK: crate::OM_uint32 = 0o377;
    x & ((GSS_C_CALLING_ERROR_MASK << GSS_C_CALLING_ERROR_OFFSET)
        | (GSS_C_ROUTINE_ERROR_MASK << GSS_C_ROUTINE_ERROR_OFFSET))
}

/* added by pt1 */

unsafe extern "C" {
    /// `<stdio.h>`: the C library's own snprintf(), which src/port/snprintf.c
    /// calls after `#undef snprintf` (fmtptr() and fmtfloat(), for `%p` and
    /// the conversion of a double).  Everywhere else port.h's `#define
    /// snprintf pg_snprintf` applies, which is pg_sys's `snprintf!`; this one
    /// is reached only by its full path.  Variadic: the format checker does
    /// not cover it, so each call's arguments must be checked against its
    /// format by hand.  The same symbol on macOS and in glibc.
    pub fn snprintf(s: *mut c_char, n: usize, format: *const c_char, ...) -> c_int;

    /// `<string.h>`: the C library's own strerror(), which src/port/strerror.c
    /// calls after `#undef strerror` where the platform has no strerror_r()
    /// (`!HAVE_STRERROR_R`, neither macOS nor glibc).  Everywhere else
    /// port.h's `#define strerror pg_strerror` applies; this one is reached
    /// only by its full path.
    pub fn strerror(errnum: c_int) -> *mut c_char;
}

/* added by c5 */

/// `<dirent.h>`: the `d_type` values that common/file_utils.c's
/// get_dirent_type() tests (under `#if defined(DT_REG) && defined(DT_DIR) &&
/// defined(DT_LNK)`).  `#define DT_DIR 4`, `DT_REG 8` and `DT_LNK 10` in the
/// macOS SDK's sys/dirent.h and FreeBSD's; in glibc enumerators of an
/// anonymous enum, each followed by `# define DT_REG DT_REG` (so not
/// allowlisted: bindgen emits each twice there, as an i32 macro constant and
/// as the enumerator; checked with the bindgen of the Linux container), with
/// the same values (dirent.h of the container's glibc).  An int on all of
/// them (a C enumeration constant is an int).
#[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
pub const DT_DIR: c_int = 4;
#[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
pub const DT_REG: c_int = 8;
#[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
pub const DT_LNK: c_int = 10;
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub const DT_DIR: c_int = 4;
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub const DT_REG: c_int = 8;
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub const DT_LNK: c_int = 10;

/* added by pt3 */

unsafe extern "C" {
    /// `<ctype.h>`: port/pgstrcasecmp.c (pg_toupper).  The macOS SDK makes
    /// it an inline function that calls `__istype()`, as for isupper()
    /// above; the C library exports the same function under the plain name.
    pub fn islower(c: c_int) -> c_int;

    /// `<ctype.h>`: port/pgstrcasecmp.c (pg_toupper).  As tolower().
    pub fn toupper(c: c_int) -> c_int;
}

/// `<signal.h>`: `act.sa_handler`, a macro naming a member of a union
/// that differs by platform: `#define sa_handler __sigaction_u.__sa_handler`
/// (macOS), `# define sa_handler __sigaction_handler.sa_handler` (glibc,
/// under __USE_POSIX199309).  The pointer to the member, written through
/// as the C assigns it (port/pqsignal.c).
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn sa_handler_ptr(
    act: *mut crate::sigaction,
) -> *mut Option<unsafe extern "C" fn(c_int)> {
    &raw mut (*act).__sigaction_u.__sa_handler
}
#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[inline(always)]
pub unsafe fn sa_handler_ptr(
    act: *mut crate::sigaction,
) -> *mut Option<unsafe extern "C" fn(c_int)> {
    &raw mut (*act).__sigaction_handler.sa_handler
}

/// `<signal.h>`: `act.sa_sigaction`, as sa_handler_ptr():
/// `#define sa_sigaction __sigaction_u.__sa_sigaction` (macOS),
/// `# define sa_sigaction __sigaction_handler.sa_sigaction` (glibc).
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn sa_sigaction_ptr(
    act: *mut crate::sigaction,
) -> *mut Option<unsafe extern "C" fn(c_int, *mut crate::siginfo_t, *mut c_void)> {
    &raw mut (*act).__sigaction_u.__sa_sigaction
}
#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[inline(always)]
pub unsafe fn sa_sigaction_ptr(
    act: *mut crate::sigaction,
) -> *mut Option<unsafe extern "C" fn(c_int, *mut crate::siginfo_t, *mut c_void)> {
    &raw mut (*act).__sigaction_handler.sa_sigaction
}

/// `<signal.h>`: `info->si_pid`.  A member on macOS; in glibc
/// `#define si_pid _sifields._kill.si_pid`.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn si_pid(info: *const crate::siginfo_t) -> crate::pid_t {
    (*info).si_pid
}
#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[inline(always)]
pub unsafe fn si_pid(info: *const crate::siginfo_t) -> crate::pid_t {
    (*info)._sifields._kill.si_pid
}

/// `<signal.h>`: `info->si_uid`.  A member on macOS; in glibc
/// `#define si_uid _sifields._kill.si_uid`.
#[cfg(target_vendor = "apple")]
#[inline(always)]
pub unsafe fn si_uid(info: *const crate::siginfo_t) -> crate::uid_t {
    (*info).si_uid
}
#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[inline(always)]
pub unsafe fn si_uid(info: *const crate::siginfo_t) -> crate::uid_t {
    (*info)._sifields._kill.si_uid
}

/// `<langinfo.h>`: the item for the name of the character encoding.
/// `#define CODESET 0` on macOS; in glibc an enumerator,
/// `CODESET = _NL_CTYPE_CODESET_NAME` (`_NL_ITEM (__LC_CTYPE, 14)`, which is
/// 14), with `#define CODESET CODESET`, which bindgen would emit twice.  An
/// nl_item, as nl_langinfo_l() takes it.
#[cfg(target_vendor = "apple")]
pub const CODESET: crate::nl_item = 0;
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub const CODESET: crate::nl_item = 14;

/*
 * <langinfo.h> (glibc): the nl_langinfo() items for the members of struct
 * lconv, which glibc names only under __USE_GNU, as macros for the enum
 * constants it always defines:
 *
 *   __DECIMAL_POINT = _NL_ITEM (__LC_NUMERIC, 0),
 * #ifdef __USE_GNU
 * # define DECIMAL_POINT		__DECIMAL_POINT
 * #endif
 *
 * and so on.  Under the cfg that says MON_THOUSANDS_SEP is defined, the
 * test port/pg_localeconv_r.c makes; nl_item is an int.
 */
#[cfg(MON_THOUSANDS_SEP)]
pub const DECIMAL_POINT: crate::nl_item = crate::__DECIMAL_POINT as crate::nl_item;
#[cfg(MON_THOUSANDS_SEP)]
pub const THOUSANDS_SEP: crate::nl_item = crate::__THOUSANDS_SEP as crate::nl_item;
#[cfg(MON_THOUSANDS_SEP)]
pub const GROUPING: crate::nl_item = crate::__GROUPING as crate::nl_item;
#[cfg(MON_THOUSANDS_SEP)]
pub const INT_CURR_SYMBOL: crate::nl_item = crate::__INT_CURR_SYMBOL as crate::nl_item;
#[cfg(MON_THOUSANDS_SEP)]
pub const CURRENCY_SYMBOL: crate::nl_item = crate::__CURRENCY_SYMBOL as crate::nl_item;
#[cfg(MON_THOUSANDS_SEP)]
pub const MON_DECIMAL_POINT: crate::nl_item = crate::__MON_DECIMAL_POINT as crate::nl_item;
#[cfg(MON_THOUSANDS_SEP)]
pub const MON_THOUSANDS_SEP: crate::nl_item = crate::__MON_THOUSANDS_SEP as crate::nl_item;
#[cfg(MON_THOUSANDS_SEP)]
pub const MON_GROUPING: crate::nl_item = crate::__MON_GROUPING as crate::nl_item;
#[cfg(MON_THOUSANDS_SEP)]
pub const POSITIVE_SIGN: crate::nl_item = crate::__POSITIVE_SIGN as crate::nl_item;
#[cfg(MON_THOUSANDS_SEP)]
pub const NEGATIVE_SIGN: crate::nl_item = crate::__NEGATIVE_SIGN as crate::nl_item;
#[cfg(MON_THOUSANDS_SEP)]
pub const INT_FRAC_DIGITS: crate::nl_item = crate::__INT_FRAC_DIGITS as crate::nl_item;
#[cfg(MON_THOUSANDS_SEP)]
pub const FRAC_DIGITS: crate::nl_item = crate::__FRAC_DIGITS as crate::nl_item;
#[cfg(MON_THOUSANDS_SEP)]
pub const P_CS_PRECEDES: crate::nl_item = crate::__P_CS_PRECEDES as crate::nl_item;
#[cfg(MON_THOUSANDS_SEP)]
pub const P_SEP_BY_SPACE: crate::nl_item = crate::__P_SEP_BY_SPACE as crate::nl_item;
#[cfg(MON_THOUSANDS_SEP)]
pub const N_CS_PRECEDES: crate::nl_item = crate::__N_CS_PRECEDES as crate::nl_item;
#[cfg(MON_THOUSANDS_SEP)]
pub const N_SEP_BY_SPACE: crate::nl_item = crate::__N_SEP_BY_SPACE as crate::nl_item;
#[cfg(MON_THOUSANDS_SEP)]
pub const P_SIGN_POSN: crate::nl_item = crate::__P_SIGN_POSN as crate::nl_item;
#[cfg(MON_THOUSANDS_SEP)]
pub const N_SIGN_POSN: crate::nl_item = crate::__N_SIGN_POSN as crate::nl_item;

/* added by pt2 */

unsafe extern "C" {
    /// `<string.h>`, C11 Annex K, which src/port/explicit_bzero.c calls
    /// where HAVE_DECL_MEMSET_S is 1 (macOS):
    /// `errno_t memset_s(void *__s, rsize_t __smax, int __c, rsize_t __n);`
    /// (errno_t is an int, rsize_t a size_t).  The C file defines
    /// `__STDC_WANT_LIB_EXT1__` before its includes to see the declaration;
    /// the bindings are made without it, so it is declared here.
    pub fn memset_s(s: *mut c_void, smax: usize, c: c_int, n: usize) -> c_int;
}

/// `<sys/ucred.h>` (macOS, FreeBSD): `#define cr_gid cr_groups[0]`, a macro
/// that names a field of struct xucred, read by src/port/getpeereid.c's
/// LOCAL_PEERCRED arm (`peercred.cr_gid`).  An accessor per platform, as for
/// st_mtime; a platform with no twin fails to compile.
#[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
#[inline(always)]
pub unsafe fn cr_gid(cred: *const crate::xucred) -> crate::gid_t {
    (*cred).cr_groups[0]
}
