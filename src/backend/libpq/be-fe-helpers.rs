/*-------------------------------------------------------------------------
 *
 * be-fe-helpers.rs
 *	  Helper functions for using libpq in extensions
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * Ported from be-fe-helpers.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_char;

use pg_sys::libc::strcmp;
use pg_sys::*;

/*
 * XXX: This is duplicated from libpq-be-fe-helpers.h, because including that
 * header in backend source files is prohibited. Be sure to update its copy if
 * this signature changes.
 *
 * (The declaration the bindings have is in src/pg_sys/extra_decls.h.)
 */
pg_check_decl!(libpqsrv_is_valid_proxy_option(_));

/*
 * Is the named libpq connection option known to be safe for an otherwise-
 * unprivileged user to set on an outgoing connection, whether in a server
 * extension, FDW, subscription, or otherwise?
 *
 * The vast majority of libpq-be-fe-helpers.h is `static inline`, but the
 * safelist is kept here so that we can update it without recompiling dependent
 * extensions. Since we must maintain safety with future versions of libpq, new
 * known-safe options must unfortunately be backpatched into prior branches as
 * needed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn libpqsrv_is_valid_proxy_option(keyword: *const c_char) -> bool {
    /*-
     * NB: When modifying this list, ask yourself:
     * - Can this new option be used to write local files, disclose server
     *   secrets, or bypass proxy authentication requirements?
     * - When will you backpatch this addition to supported branches?
     */
    /* keyword[0], a char, compared as its byte: the same as the C's labels */
    match *keyword.offset(0) as u8 {
        b'a' => {
            if strcmp(keyword, c"application_name".as_ptr()) == 0 {
                return true;
            }
        }
        b'c' => {
            if strcmp(keyword, c"channel_binding".as_ptr()) == 0 {
                return true;
            }
            if strcmp(keyword, c"client_encoding".as_ptr()) == 0 {
                return true;
            }
            if strcmp(keyword, c"connect_timeout".as_ptr()) == 0 {
                return true;
            }
        }
        b'd' => {
            if strcmp(keyword, c"dbname".as_ptr()) == 0 {
                return true;
            }
        }
        b'f' => {
            if strcmp(keyword, c"fallback_application_name".as_ptr()) == 0 {
                return true;
            }
        }
        b'g' => {
            if strcmp(keyword, c"gssdelegation".as_ptr()) == 0 {
                return true;
            }
            if strcmp(keyword, c"gssencmode".as_ptr()) == 0 {
                return true;
            }
            if strcmp(keyword, c"gsslib".as_ptr()) == 0 {
                return true;
            }
        }
        b'h' => {
            if strcmp(keyword, c"host".as_ptr()) == 0 {
                return true;
            }
            if strcmp(keyword, c"hostaddr".as_ptr()) == 0 {
                return true;
            }
        }
        b'k' => {
            if strcmp(keyword, c"keepalives".as_ptr()) == 0 {
                return true;
            }
            if strcmp(keyword, c"keepalives_count".as_ptr()) == 0 {
                return true;
            }
            if strcmp(keyword, c"keepalives_idle".as_ptr()) == 0 {
                return true;
            }
            if strcmp(keyword, c"keepalives_interval".as_ptr()) == 0 {
                return true;
            }
            if strcmp(keyword, c"krbsrvname".as_ptr()) == 0 {
                return true;
            }
        }
        b'l' => {
            if strcmp(keyword, c"load_balance_hosts".as_ptr()) == 0 {
                return true;
            }
        }
        b'm' => {
            if strcmp(keyword, c"max_protocol_version".as_ptr()) == 0 {
                return true;
            }
            if strcmp(keyword, c"min_protocol_version".as_ptr()) == 0 {
                return true;
            }
        }
        b'o' => {
            /*
             * oauth_* options are not ready for server-side use, due to the
             * builtin flow's use of stderr and the inability to constrain the
             * issuer.
             */

            /* if (strcmp(keyword, "oauth_ca_file") == 0) */
            /* if (strcmp(keyword, "oauth_client_id") == 0) */
            /* if (strcmp(keyword, "oauth_client_secret") == 0) */
            /* if (strcmp(keyword, "oauth_issuer") == 0) */
            /* if (strcmp(keyword, "oauth_scope") == 0) */

            if strcmp(keyword, c"options".as_ptr()) == 0 {
                return true;
            }
        }
        b'p' => {
            if strcmp(keyword, c"passfile".as_ptr()) == 0 {
                return true;
            }
            if strcmp(keyword, c"password".as_ptr()) == 0 {
                return true;
            }
            if strcmp(keyword, c"port".as_ptr()) == 0 {
                return true;
            }
        }
        b'r' => {
            if strcmp(keyword, c"replication".as_ptr()) == 0 {
                return true;
            }
            if strcmp(keyword, c"require_auth".as_ptr()) == 0 {
                return true;
            }
            if strcmp(keyword, c"requirepeer".as_ptr()) == 0 {
                return true;
            }
        }
        b's' => {
            if strcmp(keyword, c"scram_client_key".as_ptr()) == 0 {
                return true;
            }
            if strcmp(keyword, c"scram_server_key".as_ptr()) == 0 {
                return true;
            }
            if strcmp(keyword, c"service".as_ptr()) == 0 {
                return true;
            }
            if strcmp(keyword, c"ssl_max_protocol_version".as_ptr()) == 0 {
                return true;
            }
            if strcmp(keyword, c"ssl_min_protocol_version".as_ptr()) == 0 {
                return true;
            }
            if strcmp(keyword, c"sslcert".as_ptr()) == 0 {
                return true;
            }
            if strcmp(keyword, c"sslcertmode".as_ptr()) == 0 {
                return true;
            }
            if strcmp(keyword, c"sslcompression".as_ptr()) == 0 {
                return true;
            }
            if strcmp(keyword, c"sslcrl".as_ptr()) == 0 {
                return true;
            }
            if strcmp(keyword, c"sslcrldir".as_ptr()) == 0 {
                return true;
            }
            if strcmp(keyword, c"sslkey".as_ptr()) == 0 {
                return true;
            }

            /* sslkeylogfile writes to arbitrary file locations. */
            /* if (strcmp(keyword, "sslkeylogfile") == 0) */

            if strcmp(keyword, c"sslmode".as_ptr()) == 0 {
                return true;
            }
            if strcmp(keyword, c"sslnegotiation".as_ptr()) == 0 {
                return true;
            }
            if strcmp(keyword, c"sslpassword".as_ptr()) == 0 {
                return true;
            }
            if strcmp(keyword, c"sslrootcert".as_ptr()) == 0 {
                return true;
            }
            if strcmp(keyword, c"sslsni".as_ptr()) == 0 {
                return true;
            }
        }
        b't' => {
            if strcmp(keyword, c"target_session_attrs".as_ptr()) == 0 {
                return true;
            }
            if strcmp(keyword, c"tcp_user_timeout".as_ptr()) == 0 {
                return true;
            }
        }
        b'u' => {
            if strcmp(keyword, c"user".as_ptr()) == 0 {
                return true;
            }
        }
        _ => {}
    }

    /* Unknown or disallowed option. */
    false
}
