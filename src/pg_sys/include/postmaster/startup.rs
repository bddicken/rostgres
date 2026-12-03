//! Twins of the macros of src/include/postmaster/startup.h.

/// Log the startup progress message if a timer has expired.
///
/// ```c
/// #define ereport_startup_progress(msg, ...) \
///     do { \
///         long    secs; \
///         int     usecs; \
///         if (has_startup_progress_timeout_expired(&secs, &usecs)) \
///             ereport(LOG, errmsg(msg, secs, (usecs / 10000),  __VA_ARGS__ )); \
///     } while(0)
/// ```
///
/// `ereport_startup_progress!("... %ld.%02d s, ... %s", path)`.  The
/// caller's function names itself with `pg_func!`, as for ereport!.  The
/// two locals have no initializer in the C; the callee sets both when it
/// returns true, and they are read only then.
#[macro_export]
macro_rules! ereport_startup_progress {
    ($msg:literal, $($args:expr),+ $(,)?) => {{
        let mut secs: ::core::ffi::c_long = 0;
        let mut usecs: ::core::ffi::c_int = 0;
        if $crate::has_startup_progress_timeout_expired(&raw mut secs, &raw mut usecs) {
            $crate::ereport!(
                $crate::LOG,
                $crate::__pg_printf!(($crate::errmsg) () $msg, secs, (usecs / 10000), $($args),+)
            );
        }
    }};
}
