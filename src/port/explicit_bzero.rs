/*-------------------------------------------------------------------------
 *
 * explicit_bzero.rs
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/port/explicit_bzero.rs
 *
 * Ported from explicit_bzero.c.  The C file stays in the tree for the
 * frontend programs that compile it (port/DECISIONS.md, 3); the server
 * links this port.
 *
 * Meson compiles the C only where the C library has no explicit_bzero()
 * (!HAVE_EXPLICIT_BZERO: macOS here, not glibc); crate.rs declares this
 * module under the same cfg.  Of the five arms, macOS takes memset_s();
 * the other four have never been compiled in a build (the last one, the
 * volatile function pointer, was compiled and disassembled in the side by
 * side test, with its cfg forced).
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_void;

use pg_sys::*;

pg_check_decl!(explicit_bzero(_, _));

/*
 * #define __STDC_WANT_LIB_EXT1__ 1	(needed to access memset_s())
 *
 * The bindings are made without it, so memset_s() is declared by hand in
 * src/pg_sys's libc.rs.
 */

/* #if defined(HAVE_MEMSET_EXPLICIT) */

#[cfg(HAVE_MEMSET_EXPLICIT)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn explicit_bzero(buf: *mut c_void, len: usize) {
    let _ = memset_explicit(buf, 0, len);
}

/* #elif defined(HAVE_EXPLICIT_MEMSET) */

#[cfg(all(not(HAVE_MEMSET_EXPLICIT), HAVE_EXPLICIT_MEMSET))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn explicit_bzero(buf: *mut c_void, len: usize) {
    let _ = explicit_memset(buf, 0, len);
}

/*
 * #elif HAVE_DECL_MEMSET_S
 *
 * (a test of the value pg_config.h gives, 0 or 1: a cfg of src/pg_sys's
 * manual_cfgs.h, set where it is 1)
 */

#[cfg(all(
    not(HAVE_MEMSET_EXPLICIT),
    not(HAVE_EXPLICIT_MEMSET),
    HAVE_DECL_MEMSET_S
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn explicit_bzero(buf: *mut c_void, len: usize) {
    let _ = pg_sys::libc::memset_s(buf, len, 0, len);
}

/* #elif defined(WIN32) */

#[cfg(all(
    not(HAVE_MEMSET_EXPLICIT),
    not(HAVE_EXPLICIT_MEMSET),
    not(HAVE_DECL_MEMSET_S),
    windows
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn explicit_bzero(buf: *mut c_void, len: usize) {
    let _ = SecureZeroMemory(buf, len);
}

/* #else */

/*
 * Indirect call through a volatile pointer to hopefully avoid dead-store
 * optimisation eliminating the call.  (Idea taken from OpenSSH.)  We can't
 * assume bzero() is present either, so for simplicity we define our own.
 */

#[cfg(all(
    not(HAVE_MEMSET_EXPLICIT),
    not(HAVE_EXPLICIT_MEMSET),
    not(HAVE_DECL_MEMSET_S),
    not(windows)
))]
unsafe extern "C" fn bzero2(buf: *mut c_void, len: usize) {
    pg_sys::libc::memset(buf, 0, len);
}

/*
 * static void (*volatile bzero_p) (void *, size_t) = bzero2;
 *
 * The pointer is volatile, not what it points to: every read of it is
 * read_volatile(), so the compiler cannot know which function is called and
 * cannot drop the call as a dead store, as in the C.
 */
#[cfg(all(
    not(HAVE_MEMSET_EXPLICIT),
    not(HAVE_EXPLICIT_MEMSET),
    not(HAVE_DECL_MEMSET_S),
    not(windows)
))]
static mut bzero_p: Option<unsafe extern "C" fn(*mut c_void, usize)> = Some(bzero2);

#[cfg(all(
    not(HAVE_MEMSET_EXPLICIT),
    not(HAVE_EXPLICIT_MEMSET),
    not(HAVE_DECL_MEMSET_S),
    not(windows)
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn explicit_bzero(buf: *mut c_void, len: usize) {
    core::ptr::read_volatile(&raw const bzero_p).unwrap_unchecked()(buf, len);
}

/* #endif */
