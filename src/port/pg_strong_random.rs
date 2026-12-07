/*-------------------------------------------------------------------------
 *
 * pg_strong_random.rs
 *	  generate a cryptographically secure random number
 *
 * Our definition of "strong" is that it's suitable for generating random
 * salts and query cancellation keys, during authentication.
 *
 * Note: this code is run quite early in postmaster and backend startup;
 * therefore, even when built for backend, it cannot rely on backend
 * infrastructure such as elog() or palloc().
 *
 * Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/port/pg_strong_random.rs
 *
 * Ported from pg_strong_random.c.  The C file stays in the tree for the
 * frontend programs that compile it (port/DECISIONS.md, 3); the server
 * links this port.
 *
 * `#elif WIN32` is cfg(windows), never compiled here; the /dev/urandom arm
 * is the one neither build here takes (both have OpenSSL).
 *
 *-------------------------------------------------------------------------
 */

#[cfg(all(not(USE_OPENSSL), not(windows)))]
use core::ffi::c_char;
#[cfg(any(USE_OPENSSL, not(windows)))]
use core::ffi::c_int;
#[cfg(USE_OPENSSL)]
use core::ffi::c_uchar;
use core::ffi::c_void;

#[cfg(all(not(USE_OPENSSL), not(windows)))]
use pg_sys::libc::errno;
use pg_sys::*;

pg_check_decl!(pg_strong_random_init());
pg_check_decl!(pg_strong_random(_, _));

/*
 * #include <fcntl.h>
 * #include <unistd.h>
 * #include <sys/time.h>
 */

/*
 * pg_strong_random & pg_strong_random_init
 *
 * Generate requested number of random bytes. The returned bytes are
 * cryptographically secure, suitable for use e.g. in authentication.
 *
 * Before pg_strong_random is called in any process, the generator must first
 * be initialized by calling pg_strong_random_init().  Initialization is a no-
 * op for all supported randomness sources, it is kept to maintain backwards
 * compatibility with extensions.
 *
 * We rely on system facilities for actually generating the numbers.
 * We support a number of sources:
 *
 * 1. OpenSSL's RAND_bytes()
 * 2. Windows' CryptGenRandom() function
 * 3. /dev/urandom
 *
 * Returns true on success, and false if none of the sources
 * were available. NB: It is important to check the return value!
 * Proceeding with key generation when no random data was available
 * would lead to predictable keys and security issues.
 */

/* #ifdef USE_OPENSSL */

/* #include <openssl/rand.h> */

#[cfg(USE_OPENSSL)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_strong_random_init() {
    /* No initialization needed */
}

#[cfg(USE_OPENSSL)]
#[unsafe(no_mangle)]
#[allow(clippy::needless_bool)] /* the C's if and two returns */
pub unsafe extern "C" fn pg_strong_random(buf: *mut c_void, len: usize) -> bool {
    let mut i: c_int;

    /*
     * Check that OpenSSL's CSPRNG has been sufficiently seeded, and if not
     * add more seed data using RAND_poll().  With some older versions of
     * OpenSSL, it may be necessary to call RAND_poll() a number of times.  If
     * RAND_poll() fails to generate seed data within the given amount of
     * retries, subsequent RAND_bytes() calls will fail, but we allow that to
     * happen to let pg_strong_random() callers handle that with appropriate
     * error handling.
     */
    const NUM_RAND_POLL_RETRIES: c_int = 8;

    i = 0;
    while i < NUM_RAND_POLL_RETRIES {
        if RAND_status() == 1 {
            /* The CSPRNG is sufficiently seeded */
            break;
        }

        RAND_poll();
        i += 1;
    }

    /* RAND_bytes() takes an int: the size_t is converted, as in the C */
    if RAND_bytes(buf as *mut c_uchar, len as c_int) == 1 {
        return true;
    }
    false
}

/* #elif WIN32 */

/* #include <wincrypt.h> */
/*
 * Cache a global crypto provider that only gets freed when the process
 * exits, in case we need random numbers more than once.
 */
#[cfg(all(not(USE_OPENSSL), windows))]
static mut hProvider: HCRYPTPROV = 0;

#[cfg(all(not(USE_OPENSSL), windows))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_strong_random_init() {
    /* No initialization needed on WIN32 */
}

#[cfg(all(not(USE_OPENSSL), windows))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_strong_random(buf: *mut c_void, len: usize) -> bool {
    if hProvider == 0 {
        if CryptAcquireContext(
            &raw mut hProvider,
            core::ptr::null(),
            MS_DEF_PROV,
            PROV_RSA_FULL,
            CRYPT_VERIFYCONTEXT | CRYPT_SILENT,
        ) == 0
        {
            /*
             * On failure, set back to 0 in case the value was for some reason
             * modified.
             */
            hProvider = 0;
        }
    }
    /* Re-check in case we just retrieved the provider */
    if hProvider != 0 {
        if CryptGenRandom(hProvider, len as DWORD, buf as *mut BYTE) != 0 {
            return true;
        }
    }
    false
}

/* #else: not USE_OPENSSL or WIN32 */

/*
 * Without OpenSSL or Win32 support, just read /dev/urandom ourselves.
 */

#[cfg(all(not(USE_OPENSSL), not(windows)))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_strong_random_init() {
    /* No initialization needed */
}

#[cfg(all(not(USE_OPENSSL), not(windows)))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_strong_random(buf: *mut c_void, mut len: usize) -> bool {
    let f: c_int;
    let mut p: *mut c_char = buf as *mut c_char;
    let mut res: isize;

    f = open(c"/dev/urandom".as_ptr(), O_RDONLY, 0);
    if f == -1 {
        return false;
    }

    while len != 0 {
        res = read(f, p as *mut c_void, len);
        if res <= 0 {
            if *errno() == EINTR {
                continue; /* interrupted by signal, just retry */
            }

            close(f);
            return false;
        }

        p = p.offset(res);
        len = len.wrapping_sub(res as usize);
    }

    close(f);
    true
}

/* #endif */
