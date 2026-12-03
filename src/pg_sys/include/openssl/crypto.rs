//! Twins of the macros in <openssl/crypto.h> (OpenSSL 3; see opensslv.rs).

/// ```c
/// #define OPENSSL_free(addr) \
///     CRYPTO_free(addr, OPENSSL_FILE, OPENSSL_LINE)
/// ```
///
/// with, in <openssl/macros.h>,
///
/// ```c
/// #ifdef OPENSSL_NO_FILENAMES
/// #define OPENSSL_FILE ""
/// #define OPENSSL_LINE 0
/// #else
/// #define OPENSSL_FILE __FILE__
/// #define OPENSSL_LINE __LINE__
/// #endif
/// ```
///
/// A macro, not a function, because `__FILE__` and `__LINE__` are the
/// caller's (as for Assert!).  `OPENSSL_free!(addr)`.  The cfg is the
/// calling crate's, which config_cfgs.rs passes on (MANUAL_CFGS).
#[macro_export]
macro_rules! OPENSSL_free {
    ($addr:expr) => {{
        #[cfg(not(OPENSSL_NO_FILENAMES))]
        $crate::CRYPTO_free(
            ($addr) as *mut ::core::ffi::c_void,
            $crate::__pg_file!(),
            ::core::line!() as ::core::ffi::c_int,
        );
        #[cfg(OPENSSL_NO_FILENAMES)]
        $crate::CRYPTO_free(($addr) as *mut ::core::ffi::c_void, c"".as_ptr(), 0);
    }};
}
