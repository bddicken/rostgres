//! Twins of the macros and inline functions in src/include/utils/memdebug.h.
//!
//! The header includes <valgrind/memcheck.h> under `#ifdef USE_VALGRIND`
//! and otherwise defines each Valgrind client request as an empty
//! statement.  USE_VALGRIND is a developer-only symbol of
//! pg_config_manual.h (`/* #define USE_VALGRIND */`), which no supported
//! build defines; it is a cfg of the same name (RULES.md, section 8).  The
//! client requests themselves are inline assembly in Valgrind's header and
//! have no twins yet, so a build with `--cfg USE_VALGRIND` fails to compile
//! where they are used.
//!
//! The C macros do not evaluate their arguments.  Callers pass expressions
//! without side effects, computed with wrapping pointer arithmetic, so that
//! evaluating them changes nothing.
//!
//! wipe_mem() exists under CLOBBER_FREED_MEMORY, set_sentinel() and
//! sentinel_ok() under MEMORY_CONTEXT_CHECKING: symbols that
//! pg_config_manual.h defines in an assert-enabled build, and which are cfgs
//! of the same name (MANUAL_CFGS in build.rs).  randomize_mem() exists under
//! RANDOMIZE_ALLOCATED_MEMORY, a developer-only symbol (commented out in
//! pg_config_manual.h) carried as a cfg of the same name, registered in the
//! root Cargo.toml.

use core::ffi::*;

use crate::*;

/// `#define VALGRIND_CHECK_MEM_IS_DEFINED(addr, size) do {} while (0)`
#[cfg(not(USE_VALGRIND))]
#[inline(always)]
pub fn VALGRIND_CHECK_MEM_IS_DEFINED<T>(_addr: *const T, _size: Size) {}

/// `#define VALGRIND_CREATE_MEMPOOL(context, redzones, zeroed) do {} while (0)`
///
/// The C callers pass the constants `0, false`.
#[cfg(not(USE_VALGRIND))]
#[inline(always)]
pub fn VALGRIND_CREATE_MEMPOOL<T>(_context: *const T, _redzones: c_int, _zeroed: bool) {}

/// `#define VALGRIND_DESTROY_MEMPOOL(context) do {} while (0)`
#[cfg(not(USE_VALGRIND))]
#[inline(always)]
pub fn VALGRIND_DESTROY_MEMPOOL<T>(_context: *const T) {}

/// ```c
/// #ifdef USE_VALGRIND
/// #include <valgrind/memcheck.h>
/// #else
/// ...
/// #define VALGRIND_MAKE_MEM_DEFINED(addr, size) do {} while (0)
/// ...
/// #endif
/// ```
///
/// USE_VALGRIND is a developer-only symbol of pg_config_manual.h (commented
/// out there) that no supported build defines.  Valgrind's client requests
/// are magic instruction sequences with no Rust twin yet, so a build with
/// `--cfg USE_VALGRIND` fails to compile here instead of silently losing
/// them.  The caller writes the conversion of size to Size.
#[cfg(not(USE_VALGRIND))]
#[inline(always)]
pub fn VALGRIND_MAKE_MEM_DEFINED<T>(addr: *const T, size: Size) {
    let _ = (addr, size);
}

/// `#define VALGRIND_MAKE_MEM_NOACCESS(addr, size) do {} while (0)`
#[cfg(not(USE_VALGRIND))]
#[inline(always)]
pub fn VALGRIND_MAKE_MEM_NOACCESS<T>(_addr: *const T, _size: Size) {}

/// `#define VALGRIND_MAKE_MEM_UNDEFINED(addr, size) do {} while (0)`
#[cfg(not(USE_VALGRIND))]
#[inline(always)]
pub fn VALGRIND_MAKE_MEM_UNDEFINED<T>(_addr: *const T, _size: Size) {}

/// `#define VALGRIND_MEMPOOL_ALLOC(context, addr, size) do {} while (0)`
#[cfg(not(USE_VALGRIND))]
#[inline(always)]
pub fn VALGRIND_MEMPOOL_ALLOC<T, U>(_context: *const T, _addr: *const U, _size: Size) {}

/// `#define VALGRIND_MEMPOOL_FREE(context, addr) do {} while (0)`
#[cfg(not(USE_VALGRIND))]
#[inline(always)]
pub fn VALGRIND_MEMPOOL_FREE<T, U>(_context: *const T, _addr: *const U) {}

/// `#define VALGRIND_MEMPOOL_CHANGE(context, optr, nptr, size) do {} while (0)`
#[cfg(not(USE_VALGRIND))]
#[inline(always)]
pub fn VALGRIND_MEMPOOL_CHANGE<T, U, V>(
    _context: *const T,
    _optr: *const U,
    _nptr: *const V,
    _size: Size,
) {
}

/// `#define VALGRIND_MEMPOOL_TRIM(context, addr, size) do {} while (0)`
#[cfg(not(USE_VALGRIND))]
#[inline(always)]
pub fn VALGRIND_MEMPOOL_TRIM<T, U>(_context: *const T, _addr: *const U, _size: Size) {}

/// Wipe freed memory for debugging purposes
///
/// ```c
/// #ifdef CLOBBER_FREED_MEMORY
///
/// static inline void
/// wipe_mem(void *ptr, size_t size)
/// {
///     VALGRIND_MAKE_MEM_UNDEFINED(ptr, size);
///     memset(ptr, 0x7F, size);
///     VALGRIND_MAKE_MEM_NOACCESS(ptr, size);
/// }
///
/// #endif                          /* CLOBBER_FREED_MEMORY */
/// ```
///
/// Generic where the C takes `void *`.  Defined in every build, so that a
/// caller can write either `#[cfg(CLOBBER_FREED_MEMORY)]` or
/// `if CLOBBER_FREED_MEMORY { wipe_mem(...) }` (list.rs): the constant is in
/// pg_config_manual.rs.
#[inline(always)]
pub unsafe fn wipe_mem<T>(ptr: *mut T, size: usize) {
    VALGRIND_MAKE_MEM_UNDEFINED(ptr, size);
    libc::memset(ptr.cast::<c_void>(), 0x7F, size);
    /*
     * Most callers free the memory right after wiping it.  The C compiler
     * keeps the memset() there; rustc's LLVM deletes it as a dead store
     * before free(), which would leave freed blocks unclobbered.  An opaque
     * use of the pointer makes the store live.
     */
    core::hint::black_box(ptr);
    VALGRIND_MAKE_MEM_NOACCESS(ptr, size);
}

/// ```c
/// #ifdef MEMORY_CONTEXT_CHECKING
///
/// static inline void
/// set_sentinel(void *base, Size offset)
/// {
///     char       *ptr = (char *) base + offset;
///
///     VALGRIND_MAKE_MEM_UNDEFINED(ptr, 1);
///     *ptr = 0x7E;
///     VALGRIND_MAKE_MEM_NOACCESS(ptr, 1);
/// }
/// ```
///
/// Generic where the C takes `void *`.
#[cfg(MEMORY_CONTEXT_CHECKING)]
#[inline(always)]
pub unsafe fn set_sentinel<T>(base: *mut T, offset: Size) {
    let ptr: *mut c_char = (base as *mut c_char).wrapping_add(offset);

    VALGRIND_MAKE_MEM_UNDEFINED(ptr, 1);
    *ptr = 0x7E;
    VALGRIND_MAKE_MEM_NOACCESS(ptr, 1);
}

/// ```c
/// static inline bool
/// sentinel_ok(const void *base, Size offset)
/// {
///     const char *ptr = (const char *) base + offset;
///     bool        ret;
///
///     VALGRIND_MAKE_MEM_DEFINED(ptr, 1);
///     ret = *ptr == 0x7E;
///     VALGRIND_MAKE_MEM_NOACCESS(ptr, 1);
///
///     return ret;
/// }
///
/// #endif                          /* MEMORY_CONTEXT_CHECKING */
/// ```
///
/// Generic where the C takes `const void *`.  0x7E is a positive value of
/// char whatever its signedness, so the comparison is the C's.
#[cfg(MEMORY_CONTEXT_CHECKING)]
#[inline(always)]
pub unsafe fn sentinel_ok<T>(base: *const T, offset: Size) -> bool {
    let ptr: *const c_char = (base as *const c_char).wrapping_add(offset);
    let ret: bool;

    VALGRIND_MAKE_MEM_DEFINED(ptr, 1);
    ret = *ptr == 0x7E;
    VALGRIND_MAKE_MEM_NOACCESS(ptr, 1);

    ret
}

#[cfg(RANDOMIZE_ALLOCATED_MEMORY)]
unsafe extern "C" {
    /// ```c
    /// #ifdef RANDOMIZE_ALLOCATED_MEMORY
    ///
    /// void        randomize_mem(char *ptr, size_t size);
    ///
    /// #endif                          /* RANDOMIZE_ALLOCATED_MEMORY */
    /// ```
    ///
    /// Defined in utils/mmgr/memdebug.c.  Declared here rather than taken
    /// from the bindings: bindgen sees the prototype only when
    /// pg_config_manual.h defines the symbol, which no supported build
    /// does, while the cfg is set with RUSTFLAGS (RULES.md, section 8).
    pub fn randomize_mem(ptr: *mut c_char, size: usize);
}
