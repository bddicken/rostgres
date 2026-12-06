/*--------------------------------------------------------------------
 *
 * guc_tables.rs
 *
 * Static tables for the Grand Unified Configuration scheme.
 *
 * Many of these tables are const.  However, ConfigureNames[] is not, because
 * the structs in it are actually the live per-variable state data that guc.c
 * manipulates.  While many of their fields are intended to be constant, some
 * fields change at runtime.
 *
 *
 * Copyright (c) 2000-2026, PostgreSQL Global Development Group
 * Written by Peter Eisentraut <peter_e@gmx.net>.
 *
 * IDENTIFICATION
 *	  src/backend/utils/misc/guc_tables.rs
 *
 * Ported from guc_tables.c.
 *
 * Port notes.
 *
 * The file has no function.  Every object is defined with the C's name,
 * type and initial value, in the C's order, and everything is evaluated at
 * compile time: the tables are link-time constants, as the C's are, and no
 * code runs at load time.
 *
 * - A variable is a `static mut`, `#[unsafe(no_mangle)] pub` where the C's
 *   is exported, private where it is `static`.  A C global without an
 *   initializer is zero; its line says so.
 * - A `const struct config_enum_entry` array is a `static` of
 *   ConfigEnumEntries, a transparent wrapper (a Rust static must be Sync,
 *   which a struct holding a raw pointer is not; every name points to a
 *   string literal and nothing writes through it), so the tables are
 *   read-only as the C's are, with the C arrays' layout.  An array with
 *   #ifdefs is built by a `const fn` that writes each entry under the cfg
 *   of its #ifdef, in the C's order, and its length is the count the
 *   #ifdefs give (as in xlog.rs and dsm_impl.rs).
 * - The `const char *const` name arrays are NameTable statics, the same
 *   kind of wrapper.  The C's designated initializers (`[PGC_SIGHUP] =
 *   "sighup"`) are rows of (index, value), put at their indexes at compile
 *   time; an array's length is the highest index plus one, as in C.  The
 *   same holds for log_min_messages[], built from the rows of
 *   postmaster/proctypelist.h, as launch_backend.rs builds
 *   child_process_kinds[].
 * - The C's StaticAssertDecl()s are `const` assertions.
 * - `#include "utils/guc_tables.inc.c"`: the table of all settings,
 *   ConfigureNames[], is written as Rust by gen_guc_tables.pl, from
 *   guc_parameters.dat, into the build directory beside the C
 *   (src/include/utils/guc_tables.inc.rs), and included at the C's place
 *   with pg_sys's include_from_build_dir!.  See the script for how it
 *   translates the .dat file's values.  The table refers to this file's
 *   option arrays and variables, which are in scope there as they are for
 *   the C's #include, and takes every other variable, option array and
 *   hook through the bindings.
 * - #ifdef WIN32 is #[cfg(windows)]; #if PG_INSTR_TSC_CLOCK is
 *   #[cfg(target_arch = "x86_64")], as portability/instr_time.h decides it
 *   (and as pg_sys's twins of that header do); HAVE_SYSLOG, PG_KRB_SRVTAB,
 *   HAVE_SYNCFS, HAVE_POSIX_FALLOCATE, HAVE_COPYFILE, HAVE_COPY_FILE_RANGE,
 *   USE_LZ4, USE_ZSTD and USE_ASSERT_CHECKING are CONFIG_CFGS, and
 *   EXEC_BACKEND, COPYFILE_CLONE_FORCE (from <copyfile.h>) and
 *   DEBUG_NODE_TESTS_ENABLED are MANUAL_CFGS of pg_sys.
 *
 * The block at the end checks each exported object against the type its
 * header declares.  The headers declare the arrays with no length
 * (`extern int log_min_messages[];`), which bindgen gives as `[T; 0]`; for
 * those the check ties the element type of the bindings' declaration and
 * of the definition here to the same written-out type.
 *
 *--------------------------------------------------------------------
 */

use core::ffi::{CStr, c_char, c_int, c_uint};
use core::ptr::{null, null_mut};

use pg_sys::libc::{DBL_MAX, INT_MAX, INT_MIN, SIZE_MAX};
use pg_sys::*;

/*
 * #ifdef HAVE_COPYFILE_H
 * #include <copyfile.h>
 * #endif
 * #include <float.h>
 * #include <limits.h>
 * #ifdef HAVE_SYSLOG
 * #include <syslog.h>
 * #endif
 *
 * ... and the backend headers: all in pg_sys (wrapper.h and
 * system_headers.h).  <limits.h> and <float.h> give the generated table
 * INT_MIN, INT_MAX, SIZE_MAX and DBL_MAX, which pg_sys has in its libc
 * module.
 *
 * #ifdef TRACE_SYNCSCAN
 * #include "access/syncscan.h"
 * #endif
 */

/* This value is normally passed in from the Makefile */
/*
 * #ifndef PG_KRB_SRVTAB
 * #define PG_KRB_SRVTAB ""
 * #endif
 *
 * Meson's pg_config.h defines it when the build has GSSAPI; then the
 * bindings' PG_KRB_SRVTAB is used.
 */
#[cfg(not(PG_KRB_SRVTAB))]
const PG_KRB_SRVTAB: &CStr = c"";

/*
 * const struct config_enum_entry X[]: see the file header.  The wrapper is
 * transparent, so a table has the layout of the C array.
 */
#[repr(transparent)]
pub struct ConfigEnumEntries<const N: usize>([config_enum_entry; N]);

unsafe impl<const N: usize> Sync for ConfigEnumEntries<N> {}

/* const char *const X[]: see the file header. */
#[repr(transparent)]
pub struct NameTable<const N: usize>([*const c_char; N]);

unsafe impl<const N: usize> Sync for NameTable<N> {}

/*
 * The options pointer of an enum setting, `.options = X` in the C, where X
 * decays to a `const struct config_enum_entry *`: X is one of this file's
 * tables or one that another module exports (whose declaration the
 * bindings give as `[config_enum_entry; 0]`).  The bound is what the C's
 * type check is: anything else does not compile.  The generated table
 * calls it.
 */
pub trait ConfigEnumTable {}

impl<const N: usize> ConfigEnumTable for ConfigEnumEntries<N> {}

impl<const N: usize> ConfigEnumTable for [config_enum_entry; N] {}

const fn config_enum_options<T: ConfigEnumTable>(table: *const T) -> *const config_enum_entry {
    table.cast::<config_enum_entry>()
}

/* An entry of a config_enum_entry table, `{name, val, hidden}`. */
const fn entry(name: &CStr, val: c_int, hidden: bool) -> config_enum_entry {
    config_enum_entry {
        name: name.as_ptr(),
        val,
        hidden,
    }
}

/* The terminator `{NULL, 0, false}`. */
const END_OF_OPTIONS: config_enum_entry = config_enum_entry {
    name: null(),
    val: 0,
    hidden: false,
};

/*
 * The length of an array with designated initializers: the highest index
 * plus one.
 */
const fn designated_len<T: Copy>(rows: &[(c_uint, T)]) -> usize {
    let mut len: usize = 0;
    let mut i: usize = 0;
    while i < rows.len() {
        if rows[i].0 as usize + 1 > len {
            len = rows[i].0 as usize + 1;
        }
        i += 1;
    }
    len
}

/*
 * The array itself: each row's value at its index, zero (`zero`) where no
 * designator names an index.
 */
const fn designated<T: Copy, const N: usize>(rows: &[(c_uint, T)], zero: T) -> [T; N] {
    let mut array: [T; N] = [zero; N];
    let mut used: [bool; N] = [false; N];
    let mut i: usize = 0;
    while i < rows.len() {
        let index = rows[i].0 as usize;
        /* a designator used twice would be a mistake in the list */
        assert!(!used[index]);
        used[index] = true;
        array[index] = rows[i].1;
        i += 1;
    }
    array
}

/*
 * Options for enum values defined in this module.
 *
 * NOTE! Option values may not contain double quotes!
 */

static bytea_output_options: ConfigEnumEntries<3> = ConfigEnumEntries([
    entry(c"escape", BYTEA_OUTPUT_ESCAPE as c_int, false),
    entry(c"hex", BYTEA_OUTPUT_HEX as c_int, false),
    END_OF_OPTIONS,
]);

const _: () = assert!(
    bytea_output_options.0.len() == (BYTEA_OUTPUT_HEX as usize + 2),
    "array length mismatch"
);

/*
 * We have different sets for client and server message level options because
 * they sort slightly different (see "log" level), and because "fatal"/"panic"
 * aren't sensible for client_min_messages.
 */
static client_message_level_options: ConfigEnumEntries<12> = ConfigEnumEntries([
    entry(c"debug5", DEBUG5, false),
    entry(c"debug4", DEBUG4, false),
    entry(c"debug3", DEBUG3, false),
    entry(c"debug2", DEBUG2, false),
    entry(c"debug1", DEBUG1, false),
    entry(c"debug", DEBUG2, true),
    entry(c"log", LOG, false),
    entry(c"info", INFO, true),
    entry(c"notice", NOTICE, false),
    entry(c"warning", WARNING, false),
    entry(c"error", ERROR, false),
    END_OF_OPTIONS,
]);

#[unsafe(no_mangle)]
pub static server_message_level_options: ConfigEnumEntries<14> = ConfigEnumEntries([
    entry(c"debug5", DEBUG5, false),
    entry(c"debug4", DEBUG4, false),
    entry(c"debug3", DEBUG3, false),
    entry(c"debug2", DEBUG2, false),
    entry(c"debug1", DEBUG1, false),
    entry(c"debug", DEBUG2, true),
    entry(c"info", INFO, false),
    entry(c"notice", NOTICE, false),
    entry(c"warning", WARNING, false),
    entry(c"error", ERROR, false),
    entry(c"log", LOG, false),
    entry(c"fatal", FATAL, false),
    entry(c"panic", PANIC, false),
    END_OF_OPTIONS,
]);

static intervalstyle_options: ConfigEnumEntries<5> = ConfigEnumEntries([
    entry(c"postgres", INTSTYLE_POSTGRES, false),
    entry(c"postgres_verbose", INTSTYLE_POSTGRES_VERBOSE, false),
    entry(c"sql_standard", INTSTYLE_SQL_STANDARD, false),
    entry(c"iso_8601", INTSTYLE_ISO_8601, false),
    END_OF_OPTIONS,
]);

static icu_validation_level_options: ConfigEnumEntries<13> = ConfigEnumEntries([
    entry(c"disabled", -1, false),
    entry(c"debug5", DEBUG5, false),
    entry(c"debug4", DEBUG4, false),
    entry(c"debug3", DEBUG3, false),
    entry(c"debug2", DEBUG2, false),
    entry(c"debug1", DEBUG1, false),
    entry(c"debug", DEBUG2, true),
    entry(c"log", LOG, false),
    entry(c"info", INFO, true),
    entry(c"notice", NOTICE, false),
    entry(c"warning", WARNING, false),
    entry(c"error", ERROR, false),
    END_OF_OPTIONS,
]);

const _: () = assert!(
    intervalstyle_options.0.len() == (INTSTYLE_ISO_8601 as usize + 2),
    "array length mismatch"
);

static log_error_verbosity_options: ConfigEnumEntries<4> = ConfigEnumEntries([
    entry(c"terse", PGERROR_TERSE as c_int, false),
    entry(c"default", PGERROR_DEFAULT as c_int, false),
    entry(c"verbose", PGERROR_VERBOSE as c_int, false),
    END_OF_OPTIONS,
]);

const _: () = assert!(
    log_error_verbosity_options.0.len() == (PGERROR_VERBOSE as usize + 2),
    "array length mismatch"
);

static log_statement_options: ConfigEnumEntries<5> = ConfigEnumEntries([
    entry(c"none", LOGSTMT_NONE as c_int, false),
    entry(c"ddl", LOGSTMT_DDL as c_int, false),
    entry(c"mod", LOGSTMT_MOD as c_int, false),
    entry(c"all", LOGSTMT_ALL as c_int, false),
    END_OF_OPTIONS,
]);

const _: () = assert!(
    log_statement_options.0.len() == (LOGSTMT_ALL as usize + 2),
    "array length mismatch"
);

static isolation_level_options: ConfigEnumEntries<5> = ConfigEnumEntries([
    entry(c"serializable", XACT_SERIALIZABLE, false),
    entry(c"repeatable read", XACT_REPEATABLE_READ, false),
    entry(c"read committed", XACT_READ_COMMITTED, false),
    entry(c"read uncommitted", XACT_READ_UNCOMMITTED, false),
    END_OF_OPTIONS, /* {NULL, 0}: hidden is false */
]);

static session_replication_role_options: ConfigEnumEntries<4> = ConfigEnumEntries([
    entry(c"origin", SESSION_REPLICATION_ROLE_ORIGIN, false),
    entry(c"replica", SESSION_REPLICATION_ROLE_REPLICA, false),
    entry(c"local", SESSION_REPLICATION_ROLE_LOCAL, false),
    END_OF_OPTIONS,
]);

const _: () = assert!(
    session_replication_role_options.0.len() == (SESSION_REPLICATION_ROLE_LOCAL as usize + 2),
    "array length mismatch"
);

/* The number of entries the #ifdefs below give, the terminator included. */
const SYSLOG_FACILITY_OPTIONS_LEN: usize = if cfg!(HAVE_SYSLOG) { 8 } else { 1 } + 1;

/*
 * The C's initializer, with its #ifdefs: each entry under its cfg, in the
 * C's order, then {NULL, 0}.  Evaluated at compile time.
 */
const fn syslog_facility_options_init() -> [config_enum_entry; SYSLOG_FACILITY_OPTIONS_LEN] {
    let mut options = [END_OF_OPTIONS; SYSLOG_FACILITY_OPTIONS_LEN];
    let mut n: usize = 0;

    #[cfg(HAVE_SYSLOG)]
    {
        options[n] = entry(c"local0", LOG_LOCAL0, false);
        n += 1;
        options[n] = entry(c"local1", LOG_LOCAL1, false);
        n += 1;
        options[n] = entry(c"local2", LOG_LOCAL2, false);
        n += 1;
        options[n] = entry(c"local3", LOG_LOCAL3, false);
        n += 1;
        options[n] = entry(c"local4", LOG_LOCAL4, false);
        n += 1;
        options[n] = entry(c"local5", LOG_LOCAL5, false);
        n += 1;
        options[n] = entry(c"local6", LOG_LOCAL6, false);
        n += 1;
        options[n] = entry(c"local7", LOG_LOCAL7, false);
        n += 1;
    }
    #[cfg(not(HAVE_SYSLOG))]
    {
        options[n] = entry(c"none", 0, false);
        n += 1;
    }
    /* {NULL, 0}: hidden is false */
    assert!(n + 1 == SYSLOG_FACILITY_OPTIONS_LEN);
    options
}

static syslog_facility_options: ConfigEnumEntries<SYSLOG_FACILITY_OPTIONS_LEN> =
    ConfigEnumEntries(syslog_facility_options_init());

static track_function_options: ConfigEnumEntries<4> = ConfigEnumEntries([
    entry(c"none", TRACK_FUNC_OFF as c_int, false),
    entry(c"pl", TRACK_FUNC_PL as c_int, false),
    entry(c"all", TRACK_FUNC_ALL as c_int, false),
    END_OF_OPTIONS,
]);

const _: () = assert!(
    track_function_options.0.len() == (TRACK_FUNC_ALL as usize + 2),
    "array length mismatch"
);

static stats_fetch_consistency: ConfigEnumEntries<4> = ConfigEnumEntries([
    entry(c"none", PGSTAT_FETCH_CONSISTENCY_NONE as c_int, false),
    entry(c"cache", PGSTAT_FETCH_CONSISTENCY_CACHE as c_int, false),
    entry(
        c"snapshot",
        PGSTAT_FETCH_CONSISTENCY_SNAPSHOT as c_int,
        false,
    ),
    END_OF_OPTIONS,
]);

const _: () = assert!(
    stats_fetch_consistency.0.len() == (PGSTAT_FETCH_CONSISTENCY_SNAPSHOT as usize + 2),
    "array length mismatch"
);

static xmlbinary_options: ConfigEnumEntries<3> = ConfigEnumEntries([
    entry(c"base64", XMLBINARY_BASE64 as c_int, false),
    entry(c"hex", XMLBINARY_HEX as c_int, false),
    END_OF_OPTIONS,
]);

const _: () = assert!(
    xmlbinary_options.0.len() == (XMLBINARY_HEX as usize + 2),
    "array length mismatch"
);

static xmloption_options: ConfigEnumEntries<3> = ConfigEnumEntries([
    entry(c"content", XMLOPTION_CONTENT as c_int, false),
    entry(c"document", XMLOPTION_DOCUMENT as c_int, false),
    END_OF_OPTIONS,
]);

const _: () = assert!(
    xmloption_options.0.len() == (XMLOPTION_CONTENT as usize + 2),
    "array length mismatch"
);

/*
 * Although only "on", "off", and "safe_encoding" are documented, we
 * accept all the likely variants of "on" and "off".
 */
static backslash_quote_options: ConfigEnumEntries<10> = ConfigEnumEntries([
    entry(
        c"safe_encoding",
        BACKSLASH_QUOTE_SAFE_ENCODING as c_int,
        false,
    ),
    entry(c"on", BACKSLASH_QUOTE_ON as c_int, false),
    entry(c"off", BACKSLASH_QUOTE_OFF as c_int, false),
    entry(c"true", BACKSLASH_QUOTE_ON as c_int, true),
    entry(c"false", BACKSLASH_QUOTE_OFF as c_int, true),
    entry(c"yes", BACKSLASH_QUOTE_ON as c_int, true),
    entry(c"no", BACKSLASH_QUOTE_OFF as c_int, true),
    entry(c"1", BACKSLASH_QUOTE_ON as c_int, true),
    entry(c"0", BACKSLASH_QUOTE_OFF as c_int, true),
    END_OF_OPTIONS,
]);

static composite_type_mismatch_options: ConfigEnumEntries<4> = ConfigEnumEntries([
    entry(c"error", COMPOSITE_TYPE_MISMATCH_ERROR as c_int, false),
    entry(c"warn", COMPOSITE_TYPE_MISMATCH_WARN as c_int, false),
    entry(
        c"disabled",
        COMPOSITE_TYPE_MISMATCH_DISABLED as c_int,
        false,
    ),
    END_OF_OPTIONS,
]);

/*
 * Although only "on", "off", and "auto" are documented, we accept
 * all the likely variants of "on" and "off".
 */
static compute_query_id_options: ConfigEnumEntries<11> = ConfigEnumEntries([
    entry(c"auto", COMPUTE_QUERY_ID_AUTO as c_int, false),
    entry(c"regress", COMPUTE_QUERY_ID_REGRESS as c_int, false),
    entry(c"on", COMPUTE_QUERY_ID_ON as c_int, false),
    entry(c"off", COMPUTE_QUERY_ID_OFF as c_int, false),
    entry(c"true", COMPUTE_QUERY_ID_ON as c_int, true),
    entry(c"false", COMPUTE_QUERY_ID_OFF as c_int, true),
    entry(c"yes", COMPUTE_QUERY_ID_ON as c_int, true),
    entry(c"no", COMPUTE_QUERY_ID_OFF as c_int, true),
    entry(c"1", COMPUTE_QUERY_ID_ON as c_int, true),
    entry(c"0", COMPUTE_QUERY_ID_OFF as c_int, true),
    END_OF_OPTIONS,
]);

/*
 * Although only "on", "off", and "partition" are documented, we
 * accept all the likely variants of "on" and "off".
 */
static constraint_exclusion_options: ConfigEnumEntries<10> = ConfigEnumEntries([
    entry(c"partition", CONSTRAINT_EXCLUSION_PARTITION as c_int, false),
    entry(c"on", CONSTRAINT_EXCLUSION_ON as c_int, false),
    entry(c"off", CONSTRAINT_EXCLUSION_OFF as c_int, false),
    entry(c"true", CONSTRAINT_EXCLUSION_ON as c_int, true),
    entry(c"false", CONSTRAINT_EXCLUSION_OFF as c_int, true),
    entry(c"yes", CONSTRAINT_EXCLUSION_ON as c_int, true),
    entry(c"no", CONSTRAINT_EXCLUSION_OFF as c_int, true),
    entry(c"1", CONSTRAINT_EXCLUSION_ON as c_int, true),
    entry(c"0", CONSTRAINT_EXCLUSION_OFF as c_int, true),
    END_OF_OPTIONS,
]);

/*
 * Although only "on", "off", "remote_apply", "remote_write", and "local" are
 * documented, we accept all the likely variants of "on" and "off".
 */
/* SYNCHRONOUS_COMMIT_ON is a macro (access/xact.h), an int already */
static synchronous_commit_options: ConfigEnumEntries<12> = ConfigEnumEntries([
    entry(c"local", SYNCHRONOUS_COMMIT_LOCAL_FLUSH as c_int, false),
    entry(
        c"remote_write",
        SYNCHRONOUS_COMMIT_REMOTE_WRITE as c_int,
        false,
    ),
    entry(
        c"remote_apply",
        SYNCHRONOUS_COMMIT_REMOTE_APPLY as c_int,
        false,
    ),
    entry(c"on", SYNCHRONOUS_COMMIT_ON, false),
    entry(c"off", SYNCHRONOUS_COMMIT_OFF as c_int, false),
    entry(c"true", SYNCHRONOUS_COMMIT_ON, true),
    entry(c"false", SYNCHRONOUS_COMMIT_OFF as c_int, true),
    entry(c"yes", SYNCHRONOUS_COMMIT_ON, true),
    entry(c"no", SYNCHRONOUS_COMMIT_OFF as c_int, true),
    entry(c"1", SYNCHRONOUS_COMMIT_ON, true),
    entry(c"0", SYNCHRONOUS_COMMIT_OFF as c_int, true),
    END_OF_OPTIONS,
]);

/*
 * Although only "on", "off", "try" are documented, we accept all the likely
 * variants of "on" and "off".
 */
static huge_pages_options: ConfigEnumEntries<10> = ConfigEnumEntries([
    entry(c"off", HUGE_PAGES_OFF as c_int, false),
    entry(c"on", HUGE_PAGES_ON as c_int, false),
    entry(c"try", HUGE_PAGES_TRY as c_int, false),
    entry(c"true", HUGE_PAGES_ON as c_int, true),
    entry(c"false", HUGE_PAGES_OFF as c_int, true),
    entry(c"yes", HUGE_PAGES_ON as c_int, true),
    entry(c"no", HUGE_PAGES_OFF as c_int, true),
    entry(c"1", HUGE_PAGES_ON as c_int, true),
    entry(c"0", HUGE_PAGES_OFF as c_int, true),
    END_OF_OPTIONS,
]);

/* The number of entries the #if below gives, the terminator included. */
const TIMING_CLOCK_SOURCE_OPTIONS_LEN: usize = 2 + cfg!(target_arch = "x86_64") as usize + 1;

/*
 * The C's initializer, with its #if PG_INSTR_TSC_CLOCK (x86-64): each entry
 * under its cfg, in the C's order, then {NULL, 0, false}.  Evaluated at
 * compile time.
 */
const fn timing_clock_source_options_init() -> [config_enum_entry; TIMING_CLOCK_SOURCE_OPTIONS_LEN]
{
    let mut options = [END_OF_OPTIONS; TIMING_CLOCK_SOURCE_OPTIONS_LEN];
    let mut n: usize = 0;

    options[n] = entry(c"auto", TIMING_CLOCK_SOURCE_AUTO as c_int, false);
    n += 1;
    options[n] = entry(c"system", TIMING_CLOCK_SOURCE_SYSTEM as c_int, false);
    n += 1;
    #[cfg(target_arch = "x86_64")]
    {
        options[n] = entry(c"tsc", TIMING_CLOCK_SOURCE_TSC as c_int, false);
        n += 1;
    }
    /* {NULL, 0, false} */
    assert!(n + 1 == TIMING_CLOCK_SOURCE_OPTIONS_LEN);
    options
}

static timing_clock_source_options: ConfigEnumEntries<TIMING_CLOCK_SOURCE_OPTIONS_LEN> =
    ConfigEnumEntries(timing_clock_source_options_init());

static huge_pages_status_options: ConfigEnumEntries<4> = ConfigEnumEntries([
    entry(c"off", HUGE_PAGES_OFF as c_int, false),
    entry(c"on", HUGE_PAGES_ON as c_int, false),
    entry(c"unknown", HUGE_PAGES_UNKNOWN as c_int, false),
    END_OF_OPTIONS,
]);

static recovery_prefetch_options: ConfigEnumEntries<10> = ConfigEnumEntries([
    entry(c"off", RECOVERY_PREFETCH_OFF as c_int, false),
    entry(c"on", RECOVERY_PREFETCH_ON as c_int, false),
    entry(c"try", RECOVERY_PREFETCH_TRY as c_int, false),
    entry(c"true", RECOVERY_PREFETCH_ON as c_int, true),
    entry(c"false", RECOVERY_PREFETCH_OFF as c_int, true),
    entry(c"yes", RECOVERY_PREFETCH_ON as c_int, true),
    entry(c"no", RECOVERY_PREFETCH_OFF as c_int, true),
    entry(c"1", RECOVERY_PREFETCH_ON as c_int, true),
    entry(c"0", RECOVERY_PREFETCH_OFF as c_int, true),
    END_OF_OPTIONS,
]);

static debug_parallel_query_options: ConfigEnumEntries<10> = ConfigEnumEntries([
    entry(c"off", DEBUG_PARALLEL_OFF as c_int, false),
    entry(c"on", DEBUG_PARALLEL_ON as c_int, false),
    entry(c"regress", DEBUG_PARALLEL_REGRESS as c_int, false),
    entry(c"true", DEBUG_PARALLEL_ON as c_int, true),
    entry(c"false", DEBUG_PARALLEL_OFF as c_int, true),
    entry(c"yes", DEBUG_PARALLEL_ON as c_int, true),
    entry(c"no", DEBUG_PARALLEL_OFF as c_int, true),
    entry(c"1", DEBUG_PARALLEL_ON as c_int, true),
    entry(c"0", DEBUG_PARALLEL_OFF as c_int, true),
    END_OF_OPTIONS,
]);

static plan_cache_mode_options: ConfigEnumEntries<4> = ConfigEnumEntries([
    entry(c"auto", PLAN_CACHE_MODE_AUTO as c_int, false),
    entry(
        c"force_generic_plan",
        PLAN_CACHE_MODE_FORCE_GENERIC_PLAN as c_int,
        false,
    ),
    entry(
        c"force_custom_plan",
        PLAN_CACHE_MODE_FORCE_CUSTOM_PLAN as c_int,
        false,
    ),
    END_OF_OPTIONS,
]);

static password_encryption_options: ConfigEnumEntries<3> = ConfigEnumEntries([
    entry(c"md5", PASSWORD_TYPE_MD5 as c_int, false),
    entry(
        c"scram-sha-256",
        PASSWORD_TYPE_SCRAM_SHA_256 as c_int,
        false,
    ),
    END_OF_OPTIONS,
]);

static ssl_protocol_versions_info: ConfigEnumEntries<6> = ConfigEnumEntries([
    entry(c"", PG_TLS_ANY as c_int, false),
    entry(c"TLSv1", PG_TLS1_VERSION as c_int, false),
    entry(c"TLSv1.1", PG_TLS1_1_VERSION as c_int, false),
    entry(c"TLSv1.2", PG_TLS1_2_VERSION as c_int, false),
    entry(c"TLSv1.3", PG_TLS1_3_VERSION as c_int, false),
    END_OF_OPTIONS,
]);

static debug_logical_replication_streaming_options: ConfigEnumEntries<3> = ConfigEnumEntries([
    entry(
        c"buffered",
        DEBUG_LOGICAL_REP_STREAMING_BUFFERED as c_int,
        false,
    ),
    entry(
        c"immediate",
        DEBUG_LOGICAL_REP_STREAMING_IMMEDIATE as c_int,
        false,
    ),
    END_OF_OPTIONS,
]);

const _: () = assert!(
    ssl_protocol_versions_info.0.len() == (PG_TLS1_3_VERSION as usize + 2),
    "array length mismatch"
);

/* The number of entries the #ifdef below gives, the terminator included. */
const RECOVERY_INIT_SYNC_METHOD_OPTIONS_LEN: usize = 1 + cfg!(HAVE_SYNCFS) as usize + 1;

/*
 * The C's initializer, with its #ifdef: each entry under its cfg, in the
 * C's order, then {NULL, 0, false}.  Evaluated at compile time.
 */
const fn recovery_init_sync_method_options_init()
-> [config_enum_entry; RECOVERY_INIT_SYNC_METHOD_OPTIONS_LEN] {
    let mut options = [END_OF_OPTIONS; RECOVERY_INIT_SYNC_METHOD_OPTIONS_LEN];
    let mut n: usize = 0;

    options[n] = entry(c"fsync", DATA_DIR_SYNC_METHOD_FSYNC as c_int, false);
    n += 1;
    #[cfg(HAVE_SYNCFS)]
    {
        options[n] = entry(c"syncfs", DATA_DIR_SYNC_METHOD_SYNCFS as c_int, false);
        n += 1;
    }
    /* {NULL, 0, false} */
    assert!(n + 1 == RECOVERY_INIT_SYNC_METHOD_OPTIONS_LEN);
    options
}

static recovery_init_sync_method_options: ConfigEnumEntries<RECOVERY_INIT_SYNC_METHOD_OPTIONS_LEN> =
    ConfigEnumEntries(recovery_init_sync_method_options_init());

/* The number of entries the #ifdefs below give, the terminator included. */
const SHARED_MEMORY_OPTIONS_LEN: usize =
    cfg!(not(windows)) as usize + cfg!(not(EXEC_BACKEND)) as usize + cfg!(windows) as usize + 1;

/*
 * The C's initializer, with its #ifdefs: each entry under its cfg, in the
 * C's order, then {NULL, 0, false}.  Evaluated at compile time.
 */
const fn shared_memory_options_init() -> [config_enum_entry; SHARED_MEMORY_OPTIONS_LEN] {
    let mut options = [END_OF_OPTIONS; SHARED_MEMORY_OPTIONS_LEN];
    #[allow(unused_mut)]
    let mut n: usize = 0;

    /* #ifndef WIN32 */
    #[cfg(not(windows))]
    {
        options[n] = entry(c"sysv", SHMEM_TYPE_SYSV as c_int, false);
        n += 1;
    }
    /* #ifndef EXEC_BACKEND */
    #[cfg(not(EXEC_BACKEND))]
    {
        options[n] = entry(c"mmap", SHMEM_TYPE_MMAP as c_int, false);
        n += 1;
    }
    /* #ifdef WIN32 */
    #[cfg(windows)]
    {
        options[n] = entry(c"windows", SHMEM_TYPE_WINDOWS as c_int, false);
        n += 1;
    }
    /* {NULL, 0, false} */
    assert!(n + 1 == SHARED_MEMORY_OPTIONS_LEN);
    options
}

static shared_memory_options: ConfigEnumEntries<SHARED_MEMORY_OPTIONS_LEN> =
    ConfigEnumEntries(shared_memory_options_init());

/* The number of entries the #ifdef below gives, the terminator included. */
const DEFAULT_TOAST_COMPRESSION_OPTIONS_LEN: usize = 1 + cfg!(USE_LZ4) as usize + 1;

/*
 * The C's initializer, with its #ifdef: each entry under its cfg, in the
 * C's order, then {NULL, 0, false}.  Evaluated at compile time.
 */
const fn default_toast_compression_options_init()
-> [config_enum_entry; DEFAULT_TOAST_COMPRESSION_OPTIONS_LEN] {
    let mut options = [END_OF_OPTIONS; DEFAULT_TOAST_COMPRESSION_OPTIONS_LEN];
    let mut n: usize = 0;

    /* TOAST_PGLZ_COMPRESSION is 'p', an int in C (bindgen: u8) */
    options[n] = entry(c"pglz", TOAST_PGLZ_COMPRESSION as c_int, false);
    n += 1;
    #[cfg(USE_LZ4)]
    {
        /* 'l', likewise */
        options[n] = entry(c"lz4", TOAST_LZ4_COMPRESSION as c_int, false);
        n += 1;
    }
    /* {NULL, 0, false} */
    assert!(n + 1 == DEFAULT_TOAST_COMPRESSION_OPTIONS_LEN);
    options
}

static default_toast_compression_options: ConfigEnumEntries<DEFAULT_TOAST_COMPRESSION_OPTIONS_LEN> =
    ConfigEnumEntries(default_toast_compression_options_init());

/* The number of entries the #ifdefs below give, the terminator included. */
const WAL_COMPRESSION_OPTIONS_LEN: usize =
    1 + cfg!(USE_LZ4) as usize + cfg!(USE_ZSTD) as usize + 8 + 1;

/*
 * The C's initializer, with its #ifdefs: each entry under its cfg, in the
 * C's order, then {NULL, 0, false}.  Evaluated at compile time.
 */
const fn wal_compression_options_init() -> [config_enum_entry; WAL_COMPRESSION_OPTIONS_LEN] {
    let mut options = [END_OF_OPTIONS; WAL_COMPRESSION_OPTIONS_LEN];
    let mut n: usize = 0;

    options[n] = entry(c"pglz", WAL_COMPRESSION_PGLZ as c_int, false);
    n += 1;
    #[cfg(USE_LZ4)]
    {
        options[n] = entry(c"lz4", WAL_COMPRESSION_LZ4 as c_int, false);
        n += 1;
    }
    #[cfg(USE_ZSTD)]
    {
        options[n] = entry(c"zstd", WAL_COMPRESSION_ZSTD as c_int, false);
        n += 1;
    }
    options[n] = entry(c"on", WAL_COMPRESSION_ON as c_int, false);
    n += 1;
    options[n] = entry(c"off", WAL_COMPRESSION_NONE as c_int, false);
    n += 1;
    options[n] = entry(c"true", WAL_COMPRESSION_ON as c_int, true);
    n += 1;
    options[n] = entry(c"false", WAL_COMPRESSION_NONE as c_int, true);
    n += 1;
    options[n] = entry(c"yes", WAL_COMPRESSION_ON as c_int, true);
    n += 1;
    options[n] = entry(c"no", WAL_COMPRESSION_NONE as c_int, true);
    n += 1;
    options[n] = entry(c"1", WAL_COMPRESSION_ON as c_int, true);
    n += 1;
    options[n] = entry(c"0", WAL_COMPRESSION_NONE as c_int, true);
    n += 1;
    /* {NULL, 0, false} */
    assert!(n + 1 == WAL_COMPRESSION_OPTIONS_LEN);
    options
}

static wal_compression_options: ConfigEnumEntries<WAL_COMPRESSION_OPTIONS_LEN> =
    ConfigEnumEntries(wal_compression_options_init());

/* The number of entries the #if below gives, the terminator included. */
const FILE_COPY_METHOD_OPTIONS_LEN: usize = 1
    + cfg!(any(
        all(HAVE_COPYFILE, COPYFILE_CLONE_FORCE),
        HAVE_COPY_FILE_RANGE
    )) as usize
    + 1;

/*
 * The C's initializer, with its #if: each entry under its cfg, in the C's
 * order, then {NULL, 0, false}.  Evaluated at compile time.
 */
const fn file_copy_method_options_init() -> [config_enum_entry; FILE_COPY_METHOD_OPTIONS_LEN] {
    let mut options = [END_OF_OPTIONS; FILE_COPY_METHOD_OPTIONS_LEN];
    let mut n: usize = 0;

    options[n] = entry(c"copy", FILE_COPY_METHOD_COPY as c_int, false);
    n += 1;
    /* #if defined(HAVE_COPYFILE) && defined(COPYFILE_CLONE_FORCE) || defined(HAVE_COPY_FILE_RANGE) */
    #[cfg(any(all(HAVE_COPYFILE, COPYFILE_CLONE_FORCE), HAVE_COPY_FILE_RANGE))]
    {
        options[n] = entry(c"clone", FILE_COPY_METHOD_CLONE as c_int, false);
        n += 1;
    }
    /* {NULL, 0, false} */
    assert!(n + 1 == FILE_COPY_METHOD_OPTIONS_LEN);
    options
}

static file_copy_method_options: ConfigEnumEntries<FILE_COPY_METHOD_OPTIONS_LEN> =
    ConfigEnumEntries(file_copy_method_options_init());

/* The number of entries the #ifdef below gives, the terminator included. */
const FILE_EXTEND_METHOD_OPTIONS_LEN: usize = cfg!(HAVE_POSIX_FALLOCATE) as usize + 1 + 1;

/*
 * The C's initializer, with its #ifdef: each entry under its cfg, in the
 * C's order, then {NULL, 0, false}.  Evaluated at compile time.
 */
const fn file_extend_method_options_init() -> [config_enum_entry; FILE_EXTEND_METHOD_OPTIONS_LEN] {
    let mut options = [END_OF_OPTIONS; FILE_EXTEND_METHOD_OPTIONS_LEN];
    let mut n: usize = 0;

    #[cfg(HAVE_POSIX_FALLOCATE)]
    {
        options[n] = entry(
            c"posix_fallocate",
            FILE_EXTEND_METHOD_POSIX_FALLOCATE as c_int,
            false,
        );
        n += 1;
    }
    options[n] = entry(
        c"write_zeros",
        FILE_EXTEND_METHOD_WRITE_ZEROS as c_int,
        false,
    );
    n += 1;
    /* {NULL, 0, false} */
    assert!(n + 1 == FILE_EXTEND_METHOD_OPTIONS_LEN);
    options
}

static file_extend_method_options: ConfigEnumEntries<FILE_EXTEND_METHOD_OPTIONS_LEN> =
    ConfigEnumEntries(file_extend_method_options_init());

/*
 * Options for enum values stored in other modules
 */
/*
 * extern const struct config_enum_entry wal_level_options[];
 * extern const struct config_enum_entry archive_mode_options[];
 * extern const struct config_enum_entry recovery_target_action_options[];
 * extern const struct config_enum_entry wal_sync_method_options[];
 * extern const struct config_enum_entry dynamic_shared_memory_options[];
 *
 * In the bindings (access/xlog.h, access/xlogrecovery.h, storage/dsm_impl.h).
 */

/*
 * GUC option variables that are exported from this module
 */
#[unsafe(no_mangle)]
pub static mut AllowAlterSystem: bool = true;
#[unsafe(no_mangle)]
pub static mut log_duration: bool = false;
#[unsafe(no_mangle)]
pub static mut Debug_print_plan: bool = false;
#[unsafe(no_mangle)]
pub static mut Debug_print_parse: bool = false;
#[unsafe(no_mangle)]
pub static mut Debug_print_raw_parse: bool = false;
#[unsafe(no_mangle)]
pub static mut Debug_print_rewritten: bool = false;
#[unsafe(no_mangle)]
pub static mut Debug_pretty_print: bool = true;

/* #ifdef DEBUG_NODE_TESTS_ENABLED; no initializer in the C, as for the next two */
#[cfg(DEBUG_NODE_TESTS_ENABLED)]
#[unsafe(no_mangle)]
pub static mut Debug_copy_parse_plan_trees: bool = false;
#[cfg(DEBUG_NODE_TESTS_ENABLED)]
#[unsafe(no_mangle)]
pub static mut Debug_write_read_parse_plan_trees: bool = false;
#[cfg(DEBUG_NODE_TESTS_ENABLED)]
#[unsafe(no_mangle)]
pub static mut Debug_raw_expression_coverage_test: bool = false;
/* #endif */

#[unsafe(no_mangle)]
pub static mut log_parser_stats: bool = false;
#[unsafe(no_mangle)]
pub static mut log_planner_stats: bool = false;
#[unsafe(no_mangle)]
pub static mut log_executor_stats: bool = false;
#[unsafe(no_mangle)]
pub static mut log_statement_stats: bool = false; /* this is sort of all three above
 * together */
#[unsafe(no_mangle)]
pub static mut log_btree_build_stats: bool = false;
#[unsafe(no_mangle)]
pub static mut event_source: *mut c_char = null_mut(); /* no initializer in the C */

#[unsafe(no_mangle)]
pub static mut row_security: bool = false; /* no initializer in the C */
#[unsafe(no_mangle)]
pub static mut check_function_bodies: bool = true;

/*
 * These GUCs exist solely for backward compatibility.
 */
static mut default_with_oids: bool = false;
static mut standard_conforming_strings: bool = true;

#[unsafe(no_mangle)]
pub static mut current_role_is_superuser: bool = false; /* no initializer in the C */

#[unsafe(no_mangle)]
pub static mut log_min_error_statement: c_int = ERROR;
#[unsafe(no_mangle)]
pub static mut client_min_messages: c_int = NOTICE;
#[unsafe(no_mangle)]
pub static mut log_min_duration_sample: c_int = -1;
#[unsafe(no_mangle)]
pub static mut log_min_duration_statement: c_int = -1;
#[unsafe(no_mangle)]
pub static mut log_parameter_max_length: c_int = -1;
#[unsafe(no_mangle)]
pub static mut log_parameter_max_length_on_error: c_int = 0;
#[unsafe(no_mangle)]
pub static mut log_temp_files: c_int = -1;
#[unsafe(no_mangle)]
pub static mut log_statement_sample_rate: f64 = 1.0;
#[unsafe(no_mangle)]
pub static mut log_xact_sample_rate: f64 = 0.0; /* `= 0` in the C, converted to double */
#[unsafe(no_mangle)]
pub static mut backtrace_functions: *mut c_char = null_mut(); /* no initializer in the C */

#[unsafe(no_mangle)]
pub static mut temp_file_limit: c_int = -1;

#[unsafe(no_mangle)]
pub static mut num_temp_buffers: c_int = 1024;

/* `= ""`: a pointer to a string literal, as in the C */
#[unsafe(no_mangle)]
pub static mut cluster_name: *mut c_char = c"".as_ptr().cast_mut();
/* no initializer in the C, as for the next four */
#[unsafe(no_mangle)]
pub static mut ConfigFileName: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut HbaFileName: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut IdentFileName: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut HostsFileName: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut external_pid_file: *mut c_char = null_mut();

#[unsafe(no_mangle)]
pub static mut application_name: *mut c_char = null_mut(); /* no initializer in the C */

/* no initializer in the C, as for the next three */
#[unsafe(no_mangle)]
pub static mut tcp_keepalives_idle: c_int = 0;
#[unsafe(no_mangle)]
pub static mut tcp_keepalives_interval: c_int = 0;
#[unsafe(no_mangle)]
pub static mut tcp_keepalives_count: c_int = 0;
#[unsafe(no_mangle)]
pub static mut tcp_user_timeout: c_int = 0;

/*
 * SSL renegotiation was been removed in PostgreSQL 9.5, but we tolerate it
 * being set to zero (meaning never renegotiate) for backward compatibility.
 * This avoids breaking compatibility with clients that have never supported
 * renegotiation and therefore always try to zero it.
 */
static mut ssl_renegotiation_limit: c_int = 0; /* no initializer in the C */

/*
 * This really belongs in pg_shmem.c, but is defined here so that it doesn't
 * need to be duplicated in all the different implementations of pg_shmem.c.
 */
#[unsafe(no_mangle)]
pub static mut huge_pages: c_int = HUGE_PAGES_TRY as c_int;
#[unsafe(no_mangle)]
pub static mut huge_page_size: c_int = 0; /* no initializer in the C */
#[unsafe(no_mangle)]
pub static mut huge_pages_status: c_int = HUGE_PAGES_UNKNOWN as c_int;

/*
 * These variables are all dummies that don't do anything, except in some
 * cases provide the value for SHOW to display.  The real state is elsewhere
 * and is kept in sync by assign_hooks.
 */
/* no initializer in the C, as for the next nine */
static mut syslog_ident_str: *mut c_char = null_mut();
static mut phony_random_seed: f64 = 0.0;
static mut client_encoding_string: *mut c_char = null_mut();
static mut datestyle_string: *mut c_char = null_mut();
static mut server_encoding_string: *mut c_char = null_mut();
static mut server_version_string: *mut c_char = null_mut();
static mut server_version_num: c_int = 0;
static mut debug_io_direct_string: *mut c_char = null_mut();
static mut restrict_nonsystem_relation_kind_string: *mut c_char = null_mut();
static mut log_min_messages_string: *mut c_char = null_mut();

/*
 * #ifdef HAVE_SYSLOG
 * #define	DEFAULT_SYSLOG_FACILITY LOG_LOCAL0
 * #else
 * #define	DEFAULT_SYSLOG_FACILITY 0
 * #endif
 */
#[cfg(HAVE_SYSLOG)]
const DEFAULT_SYSLOG_FACILITY: c_int = LOG_LOCAL0;
#[cfg(not(HAVE_SYSLOG))]
const DEFAULT_SYSLOG_FACILITY: c_int = 0;
static mut syslog_facility: c_int = DEFAULT_SYSLOG_FACILITY;

/* no initializer in the C, as for the next fourteen */
static mut timezone_string: *mut c_char = null_mut();
static mut log_timezone_string: *mut c_char = null_mut();
static mut timezone_abbreviations_string: *mut c_char = null_mut();
static mut data_directory: *mut c_char = null_mut();
static mut session_authorization_string: *mut c_char = null_mut();
static mut max_function_args: c_int = 0;
static mut max_index_keys: c_int = 0;
static mut max_identifier_length: c_int = 0;
static mut block_size: c_int = 0;
static mut segment_size: c_int = 0;
static mut shared_memory_size_mb: c_int = 0;
static mut shared_memory_size_in_huge_pages: c_int = 0;
static mut wal_block_size: c_int = 0;
static mut num_os_semaphores: c_int = 0;
static mut effective_wal_level: c_int = WAL_LEVEL_REPLICA as c_int;
/* no initializer in the C, as for the next one */
static mut data_checksums: bool = false;
static mut integer_datetimes: bool = false;

/*
 * #ifdef USE_ASSERT_CHECKING
 * #define DEFAULT_ASSERT_ENABLED true
 * #else
 * #define DEFAULT_ASSERT_ENABLED false
 * #endif
 *
 * <stdbool.h>'s true and false are the ints 1 and 0, so the macros are
 * ints, as bindgen gives such macros of the headers
 * (DEFAULT_UPDATE_PROCESS_TITLE); the generated table compares them with 0
 * as it does those.
 */
#[cfg(USE_ASSERT_CHECKING)]
const DEFAULT_ASSERT_ENABLED: c_int = 1;
#[cfg(not(USE_ASSERT_CHECKING))]
const DEFAULT_ASSERT_ENABLED: c_int = 0;
static mut assert_enabled: bool = DEFAULT_ASSERT_ENABLED != 0;

/*
 * #ifdef EXEC_BACKEND
 * #define EXEC_BACKEND_ENABLED true
 * #else
 * #define EXEC_BACKEND_ENABLED false
 * #endif
 */
#[cfg(EXEC_BACKEND)]
const EXEC_BACKEND_ENABLED: c_int = 1;
#[cfg(not(EXEC_BACKEND))]
const EXEC_BACKEND_ENABLED: c_int = 0;
static mut exec_backend_enabled: bool = EXEC_BACKEND_ENABLED != 0;

/* no initializer in the C, as for the next four */
static mut recovery_target_timeline_string: *mut c_char = null_mut();
static mut recovery_target_string: *mut c_char = null_mut();
static mut recovery_target_xid_string: *mut c_char = null_mut();
static mut recovery_target_name_string: *mut c_char = null_mut();
static mut recovery_target_lsn_string: *mut c_char = null_mut();

/* should be static, but commands/variable.c needs to get at this */
#[unsafe(no_mangle)]
pub static mut role_string: *mut c_char = null_mut(); /* no initializer in the C */

/* should be static, but guc.c needs to get at this */
#[unsafe(no_mangle)]
pub static mut in_hot_standby_guc: bool = false; /* no initializer in the C */

/*
 * set default log_min_messages to WARNING for all process types
 */
/*
 * int log_min_messages[] = {
 * #define PG_PROCTYPE(bktype, bkcategory, description, main_func, shmem_attach) \
 *	[bktype] = WARNING,
 * #include "postmaster/proctypelist.h"
 * #undef PG_PROCTYPE
 * };
 *
 * The rows of postmaster/proctypelist.h, in its order.
 */
const LOG_MIN_MESSAGES_ROWS: [(BackendType, c_int); 18] = [
    (B_ARCHIVER, WARNING),
    (B_AUTOVAC_LAUNCHER, WARNING),
    (B_AUTOVAC_WORKER, WARNING),
    (B_BACKEND, WARNING),
    (B_BG_WORKER, WARNING),
    (B_BG_WRITER, WARNING),
    (B_CHECKPOINTER, WARNING),
    (B_DEAD_END_BACKEND, WARNING),
    (B_INVALID, WARNING),
    (B_IO_WORKER, WARNING),
    (B_LOGGER, WARNING),
    (B_SLOTSYNC_WORKER, WARNING),
    (B_STANDALONE_BACKEND, WARNING),
    (B_STARTUP, WARNING),
    (B_WAL_RECEIVER, WARNING),
    (B_WAL_SENDER, WARNING),
    (B_WAL_SUMMARIZER, WARNING),
    (B_WAL_WRITER, WARNING),
];

const LOG_MIN_MESSAGES_LEN: usize = designated_len(&LOG_MIN_MESSAGES_ROWS);

#[unsafe(no_mangle)]
pub static mut log_min_messages: [c_int; LOG_MIN_MESSAGES_LEN] =
    designated(&LOG_MIN_MESSAGES_ROWS, 0);

/*
 * Displayable names for context types (enum GucContext)
 *
 * Note: these strings are deliberately not localized.
 */
const GUCCONTEXT_NAMES_ROWS: [(GucContext, *const c_char); 7] = [
    (PGC_INTERNAL, c"internal".as_ptr()),
    (PGC_POSTMASTER, c"postmaster".as_ptr()),
    (PGC_SIGHUP, c"sighup".as_ptr()),
    (PGC_SU_BACKEND, c"superuser-backend".as_ptr()),
    (PGC_BACKEND, c"backend".as_ptr()),
    (PGC_SUSET, c"superuser".as_ptr()),
    (PGC_USERSET, c"user".as_ptr()),
];

const GUCCONTEXT_NAMES_LEN: usize = designated_len(&GUCCONTEXT_NAMES_ROWS);

#[unsafe(no_mangle)]
pub static GucContext_Names: NameTable<GUCCONTEXT_NAMES_LEN> =
    NameTable(designated(&GUCCONTEXT_NAMES_ROWS, null()));

const _: () = assert!(
    GucContext_Names.0.len() == (PGC_USERSET as usize + 1),
    "array length mismatch"
);

/*
 * Displayable names for source types (enum GucSource)
 *
 * Note: these strings are deliberately not localized.
 */
const GUCSOURCE_NAMES_ROWS: [(GucSource, *const c_char); 14] = [
    (PGC_S_DEFAULT, c"default".as_ptr()),
    (PGC_S_DYNAMIC_DEFAULT, c"default".as_ptr()),
    (PGC_S_ENV_VAR, c"environment variable".as_ptr()),
    (PGC_S_FILE, c"configuration file".as_ptr()),
    (PGC_S_ARGV, c"command line".as_ptr()),
    (PGC_S_GLOBAL, c"global".as_ptr()),
    (PGC_S_DATABASE, c"database".as_ptr()),
    (PGC_S_USER, c"user".as_ptr()),
    (PGC_S_DATABASE_USER, c"database user".as_ptr()),
    (PGC_S_CLIENT, c"client".as_ptr()),
    (PGC_S_OVERRIDE, c"override".as_ptr()),
    (PGC_S_INTERACTIVE, c"interactive".as_ptr()),
    (PGC_S_TEST, c"test".as_ptr()),
    (PGC_S_SESSION, c"session".as_ptr()),
];

const GUCSOURCE_NAMES_LEN: usize = designated_len(&GUCSOURCE_NAMES_ROWS);

#[unsafe(no_mangle)]
pub static GucSource_Names: NameTable<GUCSOURCE_NAMES_LEN> =
    NameTable(designated(&GUCSOURCE_NAMES_ROWS, null()));

const _: () = assert!(
    GucSource_Names.0.len() == (PGC_S_SESSION as usize + 1),
    "array length mismatch"
);

/*
 * Displayable names for the groupings defined in enum config_group
 */
/* gettext_noop("..."): the untranslated string, as the C macro expands it */
const CONFIG_GROUP_NAMES_ROWS: [(config_group, *const c_char); 49] = [
    (UNGROUPED, c"Ungrouped".as_ptr()),
    (FILE_LOCATIONS, c"File Locations".as_ptr()),
    (
        CONN_AUTH_SETTINGS,
        c"Connections and Authentication / Connection Settings".as_ptr(),
    ),
    (
        CONN_AUTH_TCP,
        c"Connections and Authentication / TCP Settings".as_ptr(),
    ),
    (
        CONN_AUTH_AUTH,
        c"Connections and Authentication / Authentication".as_ptr(),
    ),
    (
        CONN_AUTH_SSL,
        c"Connections and Authentication / SSL".as_ptr(),
    ),
    (RESOURCES_TIME, c"Resource Usage / Time".as_ptr()),
    (RESOURCES_MEM, c"Resource Usage / Memory".as_ptr()),
    (RESOURCES_DISK, c"Resource Usage / Disk".as_ptr()),
    (
        RESOURCES_KERNEL,
        c"Resource Usage / Kernel Resources".as_ptr(),
    ),
    (
        RESOURCES_BGWRITER,
        c"Resource Usage / Background Writer".as_ptr(),
    ),
    (RESOURCES_IO, c"Resource Usage / I/O".as_ptr()),
    (
        RESOURCES_WORKER_PROCESSES,
        c"Resource Usage / Worker Processes".as_ptr(),
    ),
    (WAL_SETTINGS, c"Write-Ahead Log / Settings".as_ptr()),
    (WAL_CHECKPOINTS, c"Write-Ahead Log / Checkpoints".as_ptr()),
    (WAL_ARCHIVING, c"Write-Ahead Log / Archiving".as_ptr()),
    (WAL_RECOVERY, c"Write-Ahead Log / Recovery".as_ptr()),
    (
        WAL_ARCHIVE_RECOVERY,
        c"Write-Ahead Log / Archive Recovery".as_ptr(),
    ),
    (
        WAL_RECOVERY_TARGET,
        c"Write-Ahead Log / Recovery Target".as_ptr(),
    ),
    (
        WAL_SUMMARIZATION,
        c"Write-Ahead Log / Summarization".as_ptr(),
    ),
    (
        REPLICATION_SENDING,
        c"Replication / Sending Servers".as_ptr(),
    ),
    (
        REPLICATION_PRIMARY,
        c"Replication / Primary Server".as_ptr(),
    ),
    (
        REPLICATION_STANDBY,
        c"Replication / Standby Servers".as_ptr(),
    ),
    (
        REPLICATION_SUBSCRIBERS,
        c"Replication / Subscribers".as_ptr(),
    ),
    (
        QUERY_TUNING_METHOD,
        c"Query Tuning / Planner Method Configuration".as_ptr(),
    ),
    (
        QUERY_TUNING_COST,
        c"Query Tuning / Planner Cost Constants".as_ptr(),
    ),
    (
        QUERY_TUNING_GEQO,
        c"Query Tuning / Genetic Query Optimizer".as_ptr(),
    ),
    (
        QUERY_TUNING_OTHER,
        c"Query Tuning / Other Planner Options".as_ptr(),
    ),
    (
        LOGGING_WHERE,
        c"Reporting and Logging / Where to Log".as_ptr(),
    ),
    (
        LOGGING_WHEN,
        c"Reporting and Logging / When to Log".as_ptr(),
    ),
    (
        LOGGING_WHAT,
        c"Reporting and Logging / What to Log".as_ptr(),
    ),
    (
        PROCESS_TITLE,
        c"Reporting and Logging / Process Title".as_ptr(),
    ),
    (STATS_MONITORING, c"Statistics / Monitoring".as_ptr()),
    (
        STATS_CUMULATIVE,
        c"Statistics / Cumulative Query and Index Statistics".as_ptr(),
    ),
    (
        VACUUM_AUTOVACUUM,
        c"Vacuuming / Automatic Vacuuming".as_ptr(),
    ),
    (
        VACUUM_COST_DELAY,
        c"Vacuuming / Cost-Based Vacuum Delay".as_ptr(),
    ),
    (VACUUM_DEFAULT, c"Vacuuming / Default Behavior".as_ptr()),
    (VACUUM_FREEZING, c"Vacuuming / Freezing".as_ptr()),
    (
        CLIENT_CONN_STATEMENT,
        c"Client Connection Defaults / Statement Behavior".as_ptr(),
    ),
    (
        CLIENT_CONN_LOCALE,
        c"Client Connection Defaults / Locale and Formatting".as_ptr(),
    ),
    (
        CLIENT_CONN_PRELOAD,
        c"Client Connection Defaults / Shared Library Preloading".as_ptr(),
    ),
    (
        CLIENT_CONN_OTHER,
        c"Client Connection Defaults / Other Defaults".as_ptr(),
    ),
    (LOCK_MANAGEMENT, c"Lock Management".as_ptr()),
    (
        COMPAT_OPTIONS_PREVIOUS,
        c"Version and Platform Compatibility / Previous PostgreSQL Versions".as_ptr(),
    ),
    (
        COMPAT_OPTIONS_OTHER,
        c"Version and Platform Compatibility / Other Platforms and Clients".as_ptr(),
    ),
    (ERROR_HANDLING_OPTIONS, c"Error Handling".as_ptr()),
    (PRESET_OPTIONS, c"Preset Options".as_ptr()),
    (CUSTOM_OPTIONS, c"Customized Options".as_ptr()),
    (DEVELOPER_OPTIONS, c"Developer Options".as_ptr()),
];

const CONFIG_GROUP_NAMES_LEN: usize = designated_len(&CONFIG_GROUP_NAMES_ROWS);

#[unsafe(no_mangle)]
pub static config_group_names: NameTable<CONFIG_GROUP_NAMES_LEN> =
    NameTable(designated(&CONFIG_GROUP_NAMES_ROWS, null()));

const _: () = assert!(
    config_group_names.0.len() == (DEVELOPER_OPTIONS as usize + 1),
    "array length mismatch"
);

/*
 * Displayable names for GUC variable types (enum config_type)
 *
 * Note: these strings are deliberately not localized.
 */
const CONFIG_TYPE_NAMES_ROWS: [(config_type, *const c_char); 5] = [
    (PGC_BOOL, c"bool".as_ptr()),
    (PGC_INT, c"integer".as_ptr()),
    (PGC_REAL, c"real".as_ptr()),
    (PGC_STRING, c"string".as_ptr()),
    (PGC_ENUM, c"enum".as_ptr()),
];

const CONFIG_TYPE_NAMES_LEN: usize = designated_len(&CONFIG_TYPE_NAMES_ROWS);

#[unsafe(no_mangle)]
pub static config_type_names: NameTable<CONFIG_TYPE_NAMES_LEN> =
    NameTable(designated(&CONFIG_TYPE_NAMES_ROWS, null()));

const _: () = assert!(
    config_type_names.0.len() == (PGC_ENUM as usize + 1),
    "array length mismatch"
);

/* #include "utils/guc_tables.inc.c": ConfigureNames[]; see the file header */
pg_sys::include_from_build_dir!("src/include/utils/guc_tables.inc.rs");

/*
 * The objects have the types their headers declare (utils/guc.h,
 * utils/guc_tables.h, utils/elog.h, nodes/print.h, tcop/tcopprot.h,
 * utils/rls.h, utils/acl.h, storage/pg_shmem.h, libpq/libpq.h,
 * commands/variable.h and others).  The arrays are declared there with no
 * length, `[T; 0]` in the bindings: see the file header.
 */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: *const [config_enum_entry; 0] = &raw const pg_sys::server_message_level_options;
        let _: *const [config_enum_entry; 14] = &raw const server_message_level_options.0;

        let _: [*mut bool; 2] = [&raw mut pg_sys::AllowAlterSystem, &raw mut AllowAlterSystem];
        let _: [*mut bool; 2] = [&raw mut pg_sys::log_duration, &raw mut log_duration];
        let _: [*mut bool; 2] = [&raw mut pg_sys::Debug_print_plan, &raw mut Debug_print_plan];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::Debug_print_parse,
            &raw mut Debug_print_parse,
        ];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::Debug_print_raw_parse,
            &raw mut Debug_print_raw_parse,
        ];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::Debug_print_rewritten,
            &raw mut Debug_print_rewritten,
        ];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::Debug_pretty_print,
            &raw mut Debug_pretty_print,
        ];
        #[cfg(DEBUG_NODE_TESTS_ENABLED)]
        {
            let _: [*mut bool; 2] = [
                &raw mut pg_sys::Debug_copy_parse_plan_trees,
                &raw mut Debug_copy_parse_plan_trees,
            ];
            let _: [*mut bool; 2] = [
                &raw mut pg_sys::Debug_write_read_parse_plan_trees,
                &raw mut Debug_write_read_parse_plan_trees,
            ];
            let _: [*mut bool; 2] = [
                &raw mut pg_sys::Debug_raw_expression_coverage_test,
                &raw mut Debug_raw_expression_coverage_test,
            ];
        }
        let _: [*mut bool; 2] = [&raw mut pg_sys::log_parser_stats, &raw mut log_parser_stats];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::log_planner_stats,
            &raw mut log_planner_stats,
        ];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::log_executor_stats,
            &raw mut log_executor_stats,
        ];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::log_statement_stats,
            &raw mut log_statement_stats,
        ];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::log_btree_build_stats,
            &raw mut log_btree_build_stats,
        ];
        let _: [*mut *mut c_char; 2] = [&raw mut pg_sys::event_source, &raw mut event_source];
        let _: [*mut bool; 2] = [&raw mut pg_sys::row_security, &raw mut row_security];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::check_function_bodies,
            &raw mut check_function_bodies,
        ];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::current_role_is_superuser,
            &raw mut current_role_is_superuser,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::log_min_error_statement,
            &raw mut log_min_error_statement,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::client_min_messages,
            &raw mut client_min_messages,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::log_min_duration_sample,
            &raw mut log_min_duration_sample,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::log_min_duration_statement,
            &raw mut log_min_duration_statement,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::log_parameter_max_length,
            &raw mut log_parameter_max_length,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::log_parameter_max_length_on_error,
            &raw mut log_parameter_max_length_on_error,
        ];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::log_temp_files, &raw mut log_temp_files];
        let _: [*mut f64; 2] = [
            &raw mut pg_sys::log_statement_sample_rate,
            &raw mut log_statement_sample_rate,
        ];
        let _: [*mut f64; 2] = [
            &raw mut pg_sys::log_xact_sample_rate,
            &raw mut log_xact_sample_rate,
        ];
        let _: [*mut *mut c_char; 2] = [
            &raw mut pg_sys::backtrace_functions,
            &raw mut backtrace_functions,
        ];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::temp_file_limit, &raw mut temp_file_limit];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::num_temp_buffers, &raw mut num_temp_buffers];
        let _: [*mut *mut c_char; 2] = [&raw mut pg_sys::cluster_name, &raw mut cluster_name];
        let _: [*mut *mut c_char; 2] = [&raw mut pg_sys::ConfigFileName, &raw mut ConfigFileName];
        let _: [*mut *mut c_char; 2] = [&raw mut pg_sys::HbaFileName, &raw mut HbaFileName];
        let _: [*mut *mut c_char; 2] = [&raw mut pg_sys::IdentFileName, &raw mut IdentFileName];
        let _: [*mut *mut c_char; 2] = [&raw mut pg_sys::HostsFileName, &raw mut HostsFileName];
        let _: [*mut *mut c_char; 2] = [
            &raw mut pg_sys::external_pid_file,
            &raw mut external_pid_file,
        ];
        let _: [*mut *mut c_char; 2] =
            [&raw mut pg_sys::application_name, &raw mut application_name];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::tcp_keepalives_idle,
            &raw mut tcp_keepalives_idle,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::tcp_keepalives_interval,
            &raw mut tcp_keepalives_interval,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::tcp_keepalives_count,
            &raw mut tcp_keepalives_count,
        ];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::tcp_user_timeout, &raw mut tcp_user_timeout];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::huge_pages, &raw mut huge_pages];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::huge_page_size, &raw mut huge_page_size];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::huge_pages_status,
            &raw mut huge_pages_status,
        ];
        let _: [*mut *mut c_char; 2] = [&raw mut pg_sys::role_string, &raw mut role_string];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::in_hot_standby_guc,
            &raw mut in_hot_standby_guc,
        ];

        let _: *mut [c_int; 0] = &raw mut pg_sys::log_min_messages;
        let _: *mut [c_int; LOG_MIN_MESSAGES_LEN] = &raw mut log_min_messages;

        let _: *const [*const c_char; 0] = &raw const pg_sys::GucContext_Names;
        let _: *const [*const c_char; GUCCONTEXT_NAMES_LEN] = &raw const GucContext_Names.0;
        let _: *const [*const c_char; 0] = &raw const pg_sys::GucSource_Names;
        let _: *const [*const c_char; GUCSOURCE_NAMES_LEN] = &raw const GucSource_Names.0;
        let _: *const [*const c_char; 0] = &raw const pg_sys::config_group_names;
        let _: *const [*const c_char; CONFIG_GROUP_NAMES_LEN] = &raw const config_group_names.0;
        let _: *const [*const c_char; 0] = &raw const pg_sys::config_type_names;
        let _: *const [*const c_char; CONFIG_TYPE_NAMES_LEN] = &raw const config_type_names.0;

        let _: *mut [config_generic; 0] = &raw mut pg_sys::ConfigureNames;
        let _: *mut [config_generic; CONFIGURE_NAMES_LEN] = &raw mut ConfigureNames;
    }
};
