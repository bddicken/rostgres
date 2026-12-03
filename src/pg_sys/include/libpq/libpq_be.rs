//! Twins of the macros in src/include/libpq/libpq-be.h, in a build with
//! SSL (lib.rs declares the module under USE_SSL, as the header defines
//! FILE_DH2048 under `#ifdef USE_SSL`).

use core::ffi::*;

/// Hardcoded DH parameters, used in ephemeral DH keying.  (See also
/// README.SSL for more details on EDH.)
///
/// This is the 2048-bit DH parameter from RFC 3526.  The generation of the
/// prime is specified in RFC 2412 Appendix E, which also discusses the
/// design choice of the generator.  Note that when loaded with OpenSSL
/// this causes DH_check() to fail on DH_NOT_SUITABLE_GENERATOR, where
/// leaking a bit is preferred.
///
/// ```c
/// #define FILE_DH2048 \
/// "-----BEGIN DH PARAMETERS-----\n\
/// MIIBCAKCAQEA///////////JD9qiIWjCNMTGYouA3BzRKQJOCIpnzHQCC76mOxOb\n\
/// IlFKCHmONATd75UZs806QxswKwpt8l8UN0/hNW1tUcJF5IW1dmJefsb0TELppjft\n\
/// awv/XLb0Brft7jhr+1qJn6WunyQRfEsf5kkoZlHs5Fs9wgB8uKFjvwWY2kg2HFXT\n\
/// mmkWP6j9JM9fg2VdI9yjrZYcYvNWIIVSu57VKQdwlpZtZww1Tkq8mATxdGwIyhgh\n\
/// fDKQXkYuNs474553LBgOhgObJ4Oi7Aeij7XFXfBvTFLJ3ivL9pVYFxg5lUl86pVq\n\
/// 5RXSJhiY+gUQFXKOWoqsqmj//////////wIBAg==\n\
/// -----END DH PARAMETERS-----\n"
/// ```
///
/// Bindgen does not translate the literal (its lines are joined by
/// backslash-newlines inside the quotes).  The text here is the header's,
/// line for line; `sizeof(FILE_DH2048)` counts the terminating NUL, which
/// is `FILE_DH2048.to_bytes_with_nul().len()`.
pub const FILE_DH2048: &CStr = match CStr::from_bytes_with_nul(
    concat!(
        "-----BEGIN DH PARAMETERS-----\n",
        "MIIBCAKCAQEA///////////JD9qiIWjCNMTGYouA3BzRKQJOCIpnzHQCC76mOxOb\n",
        "IlFKCHmONATd75UZs806QxswKwpt8l8UN0/hNW1tUcJF5IW1dmJefsb0TELppjft\n",
        "awv/XLb0Brft7jhr+1qJn6WunyQRfEsf5kkoZlHs5Fs9wgB8uKFjvwWY2kg2HFXT\n",
        "mmkWP6j9JM9fg2VdI9yjrZYcYvNWIIVSu57VKQdwlpZtZww1Tkq8mATxdGwIyhgh\n",
        "fDKQXkYuNs474553LBgOhgObJ4Oi7Aeij7XFXfBvTFLJ3ivL9pVYFxg5lUl86pVq\n",
        "5RXSJhiY+gUQFXKOWoqsqmj//////////wIBAg==\n",
        "-----END DH PARAMETERS-----\n",
        "\0"
    )
    .as_bytes(),
) {
    Ok(s) => s,
    Err(_) => panic!("FILE_DH2048 contains a NUL byte"),
};
