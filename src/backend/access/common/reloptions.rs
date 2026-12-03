/*-------------------------------------------------------------------------
 *
 * reloptions.rs
 *	  Core support for relation options (pg_class.reloptions)
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/common/reloptions.rs
 *
 * Ported from reloptions.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{CStr, c_char, c_int, c_uchar, c_void};
use core::mem::{offset_of, size_of, transmute};
use core::ptr::{null, null_mut};

use pg_sys::libc::{
    DBL_MAX, INT_MAX, errno, isdigit, memcpy, strchr, strcmp, strcpy, strlen, strncmp,
};
use pg_sys::*;

pg_check_decl!(add_reloption_kind());
pg_check_decl!(init_local_reloptions(_, _));
pg_check_decl!(register_reloptions_validator(_, _));
pg_check_decl!(add_bool_reloption(_, _, _, _, _));
pg_check_decl!(add_local_bool_reloption(_, _, _, _, _));
pg_check_decl!(add_ternary_reloption(_, _, _, _));
pg_check_decl!(add_local_ternary_reloption(_, _, _, _));
pg_check_decl!(add_int_reloption(_, _, _, _, _, _, _));
pg_check_decl!(add_local_int_reloption(_, _, _, _, _, _, _));
pg_check_decl!(add_real_reloption(_, _, _, _, _, _, _));
pg_check_decl!(add_local_real_reloption(_, _, _, _, _, _, _));
pg_check_decl!(add_enum_reloption(_, _, _, _, _, _, _));
pg_check_decl!(add_local_enum_reloption(_, _, _, _, _, _, _));
pg_check_decl!(add_string_reloption(_, _, _, _, _, _));
pg_check_decl!(add_local_string_reloption(_, _, _, _, _, _, _));
pg_check_decl!(transformRelOptions(_, _, _, _, _, _));
pg_check_decl!(untransformRelOptions(_));
pg_check_decl!(attoptions_get_version(_, _));
pg_check_decl!(attoptions_set_version(_, _, _));
pg_check_decl!(extractRelOptions(_, _, _));
pg_check_decl!(default_reloptions(_, _, _));
pg_check_decl!(build_reloptions(_, _, _, _, _, _));
pg_check_decl!(build_local_reloptions(_, _, _));
pg_check_decl!(partitioned_table_reloptions(_, _));
pg_check_decl!(view_reloptions(_, _));
pg_check_decl!(heap_reloptions(_, _, _));
pg_check_decl!(index_reloptions(_, _, _));
pg_check_decl!(attribute_reloptions(_, _));
pg_check_decl!(tablespace_reloptions(_, _));
pg_check_decl!(AlterTableGetRelOptionsLockLevel(_));

/*
 * The C writes each entry of the option tables below as
 * { { name, desc, kinds, lockmode }, ... }: the remaining fields of
 * relopt_gen, namelen and type, are zero until initialize_reloptions() sets
 * them.  This is that initializer.
 */
const fn relopt_gen_init(
    name: &'static CStr,
    desc: &'static CStr,
    kinds: uint32,
    lockmode: LOCKMODE,
) -> relopt_gen {
    relopt_gen {
        name: name.as_ptr(),
        desc: desc.as_ptr(),
        kinds,
        lockmode,
        namelen: 0,
        type_: 0,
    }
}

/* {{NULL}}: the list terminator, all zero */
const RELOPT_GEN_NULL: relopt_gen = relopt_gen {
    name: null(),
    desc: null(),
    kinds: 0,
    lockmode: 0,
    namelen: 0,
    type_: 0,
};

/*
 * Contents of pg_class.reloptions
 *
 * To add an option:
 *
 * (i) decide on a type (bool, ternary, integer, real, enum, string), name,
 * default value, upper and lower bounds (if applicable); for strings,
 * consider a validation routine.
 * (ii) add a record below (or use add_<type>_reloption).
 * (iii) add it to the appropriate options struct (perhaps StdRdOptions)
 * (iv) add it to the appropriate handling routine (perhaps
 * default_reloptions)
 * (v) make sure the lock level is set correctly for that operation
 * (vi) don't forget to document the option
 *
 * From the user's point of view, a 'ternary' is exactly like a Boolean,
 * so we don't document it separately.  On the implementation side, the
 * handling code can detect the case where the option has not been set.
 *
 * The default choice for any new option should be AccessExclusiveLock.
 * In some cases the lock level can be reduced from there, but the lock
 * level chosen should always conflict with itself to ensure that multiple
 * changes aren't lost when we attempt concurrent changes.
 * The choice of lock level depends completely upon how that parameter
 * is used within the server, not upon how and when you'd like to change it.
 * Safety first. Existing choices are documented here, and elsewhere in
 * backend code where the parameters are used.
 *
 * In general, anything that affects the results obtained from a SELECT must be
 * protected by AccessExclusiveLock.
 *
 * Autovacuum related parameters can be set at ShareUpdateExclusiveLock
 * since they are only used by the AV procs and don't change anything
 * currently executing.
 *
 * Fillfactor can be set at ShareUpdateExclusiveLock because it applies only to
 * subsequent changes made to data blocks, as documented in hio.c
 *
 * n_distinct options can be set at ShareUpdateExclusiveLock because they
 * are only used during ANALYZE, which uses a ShareUpdateExclusiveLock,
 * so the ANALYZE will not be affected by in-flight changes. Changing those
 * values has no effect until the next ANALYZE, so no need for stronger lock.
 *
 * Planner-related parameters can be set at ShareUpdateExclusiveLock because
 * they only affect planning and not the correctness of the execution. Plans
 * cannot be changed in mid-flight, so changes here could not easily result in
 * new improved plans in any case. So we allow existing queries to continue
 * and existing plans to survive, a small price to pay for allowing better
 * plans to be introduced concurrently without interfering with users.
 *
 * Setting parallel_workers at ShareUpdateExclusiveLock is safe, since it acts
 * the same as max_parallel_workers_per_gather which is a USERSET parameter
 * that doesn't affect existing plans or queries.
 *
 * vacuum_truncate can be set at ShareUpdateExclusiveLock because it
 * is only used during VACUUM, which uses a ShareUpdateExclusiveLock,
 * so the VACUUM will not be affected by in-flight changes. Changing its
 * value has no effect until the next VACUUM, so no need for stronger lock.
 */

static mut boolRelOpts: [relopt_bool; 8] = [
    relopt_bool {
        gen_: relopt_gen_init(
            c"autosummarize",
            c"Enables automatic summarization on this BRIN index",
            RELOPT_KIND_BRIN,
            AccessExclusiveLock,
        ),
        default_val: false,
    },
    relopt_bool {
        gen_: relopt_gen_init(
            c"autovacuum_enabled",
            c"Enables autovacuum in this relation",
            RELOPT_KIND_HEAP | RELOPT_KIND_TOAST,
            ShareUpdateExclusiveLock,
        ),
        default_val: true,
    },
    relopt_bool {
        gen_: relopt_gen_init(
            c"user_catalog_table",
            c"Declare a table as an additional catalog table, e.g. for the purpose of logical replication",
            RELOPT_KIND_HEAP,
            AccessExclusiveLock,
        ),
        default_val: false,
    },
    relopt_bool {
        gen_: relopt_gen_init(
            c"fastupdate",
            c"Enables \"fast update\" feature for this GIN index",
            RELOPT_KIND_GIN,
            AccessExclusiveLock,
        ),
        default_val: true,
    },
    relopt_bool {
        gen_: relopt_gen_init(
            c"security_barrier",
            c"View acts as a row security barrier",
            RELOPT_KIND_VIEW,
            AccessExclusiveLock,
        ),
        default_val: false,
    },
    relopt_bool {
        gen_: relopt_gen_init(
            c"security_invoker",
            c"Privileges on underlying relations are checked as the invoking user, not the view owner",
            RELOPT_KIND_VIEW,
            AccessExclusiveLock,
        ),
        default_val: false,
    },
    relopt_bool {
        gen_: relopt_gen_init(
            c"deduplicate_items",
            c"Enables \"deduplicate items\" feature for this btree index",
            RELOPT_KIND_BTREE,
            ShareUpdateExclusiveLock /* since it applies only to later inserts */,
        ),
        default_val: true,
    },
    /* list terminator */
    relopt_bool { gen_: RELOPT_GEN_NULL, default_val: false },
];

static mut ternaryRelOpts: [relopt_ternary; 2] = [
    relopt_ternary {
        gen_: relopt_gen_init(
            c"vacuum_truncate",
            c"Enables vacuum to truncate empty pages at the end of this table",
            RELOPT_KIND_HEAP | RELOPT_KIND_TOAST,
            ShareUpdateExclusiveLock,
        ),
    },
    /* list terminator */
    relopt_ternary {
        gen_: RELOPT_GEN_NULL,
    },
];

static mut intRelOpts: [relopt_int; 26] = [
    relopt_int {
        gen_: relopt_gen_init(
            c"fillfactor",
            c"Packs table pages only to this percentage",
            RELOPT_KIND_HEAP,
            ShareUpdateExclusiveLock /* since it applies only to later inserts */,
        ),
        default_val: HEAP_DEFAULT_FILLFACTOR,
        min: HEAP_MIN_FILLFACTOR,
        max: 100,
    },
    relopt_int {
        gen_: relopt_gen_init(
            c"fillfactor",
            c"Packs btree index pages only to this percentage",
            RELOPT_KIND_BTREE,
            ShareUpdateExclusiveLock /* since it applies only to later inserts */,
        ),
        default_val: BTREE_DEFAULT_FILLFACTOR,
        min: BTREE_MIN_FILLFACTOR,
        max: 100,
    },
    relopt_int {
        gen_: relopt_gen_init(
            c"fillfactor",
            c"Packs hash index pages only to this percentage",
            RELOPT_KIND_HASH,
            ShareUpdateExclusiveLock /* since it applies only to later inserts */,
        ),
        default_val: HASH_DEFAULT_FILLFACTOR,
        min: HASH_MIN_FILLFACTOR,
        max: 100,
    },
    relopt_int {
        gen_: relopt_gen_init(
            c"fillfactor",
            c"Packs gist index pages only to this percentage",
            RELOPT_KIND_GIST,
            ShareUpdateExclusiveLock /* since it applies only to later inserts */,
        ),
        default_val: GIST_DEFAULT_FILLFACTOR,
        min: GIST_MIN_FILLFACTOR,
        max: 100,
    },
    relopt_int {
        gen_: relopt_gen_init(
            c"fillfactor",
            c"Packs spgist index pages only to this percentage",
            RELOPT_KIND_SPGIST,
            ShareUpdateExclusiveLock /* since it applies only to later inserts */,
        ),
        default_val: SPGIST_DEFAULT_FILLFACTOR,
        min: SPGIST_MIN_FILLFACTOR,
        max: 100,
    },
    relopt_int {
        gen_: relopt_gen_init(
            c"autovacuum_parallel_workers",
            c"Maximum number of parallel autovacuum workers that can be used for processing this table.",
            RELOPT_KIND_HEAP,
            ShareUpdateExclusiveLock,
        ),
        default_val: -1,
        min: -1,
        max: 1024,
    },
    relopt_int {
        gen_: relopt_gen_init(
            c"autovacuum_vacuum_threshold",
            c"Minimum number of tuple updates or deletes prior to vacuum",
            RELOPT_KIND_HEAP | RELOPT_KIND_TOAST,
            ShareUpdateExclusiveLock,
        ),
        default_val: -1,
        min: 0,
        max: INT_MAX,
    },
    relopt_int {
        gen_: relopt_gen_init(
            c"autovacuum_vacuum_max_threshold",
            c"Maximum number of tuple updates or deletes prior to vacuum",
            RELOPT_KIND_HEAP | RELOPT_KIND_TOAST,
            ShareUpdateExclusiveLock,
        ),
        default_val: -2,
        min: -1,
        max: INT_MAX,
    },
    relopt_int {
        gen_: relopt_gen_init(
            c"autovacuum_vacuum_insert_threshold",
            c"Minimum number of tuple inserts prior to vacuum, or -1 to disable insert vacuums",
            RELOPT_KIND_HEAP | RELOPT_KIND_TOAST,
            ShareUpdateExclusiveLock,
        ),
        default_val: -2,
        min: -1,
        max: INT_MAX,
    },
    relopt_int {
        gen_: relopt_gen_init(
            c"autovacuum_analyze_threshold",
            c"Minimum number of tuple inserts, updates or deletes prior to analyze",
            RELOPT_KIND_HEAP,
            ShareUpdateExclusiveLock,
        ),
        default_val: -1,
        min: 0,
        max: INT_MAX,
    },
    relopt_int {
        gen_: relopt_gen_init(
            c"autovacuum_vacuum_cost_limit",
            c"Vacuum cost amount available before napping, for autovacuum",
            RELOPT_KIND_HEAP | RELOPT_KIND_TOAST,
            ShareUpdateExclusiveLock,
        ),
        default_val: -1,
        min: 1,
        max: 10000,
    },
    relopt_int {
        gen_: relopt_gen_init(
            c"autovacuum_freeze_min_age",
            c"Minimum age at which VACUUM should freeze a table row, for autovacuum",
            RELOPT_KIND_HEAP | RELOPT_KIND_TOAST,
            ShareUpdateExclusiveLock,
        ),
        default_val: -1,
        min: 0,
        max: 1000000000,
    },
    relopt_int {
        gen_: relopt_gen_init(
            c"autovacuum_multixact_freeze_min_age",
            c"Minimum multixact age at which VACUUM should freeze a row multixact's, for autovacuum",
            RELOPT_KIND_HEAP | RELOPT_KIND_TOAST,
            ShareUpdateExclusiveLock,
        ),
        default_val: -1,
        min: 0,
        max: 1000000000,
    },
    relopt_int {
        gen_: relopt_gen_init(
            c"autovacuum_freeze_max_age",
            c"Age at which to autovacuum a table to prevent transaction ID wraparound",
            RELOPT_KIND_HEAP | RELOPT_KIND_TOAST,
            ShareUpdateExclusiveLock,
        ),
        default_val: -1,
        min: 100000,
        max: 2000000000,
    },
    relopt_int {
        gen_: relopt_gen_init(
            c"autovacuum_multixact_freeze_max_age",
            c"Multixact age at which to autovacuum a table to prevent multixact wraparound",
            RELOPT_KIND_HEAP | RELOPT_KIND_TOAST,
            ShareUpdateExclusiveLock,
        ),
        default_val: -1,
        min: 10000,
        max: 2000000000,
    },
    relopt_int {
        gen_: relopt_gen_init(
            c"autovacuum_freeze_table_age",
            c"Age at which VACUUM should perform a full table sweep to freeze row versions",
            RELOPT_KIND_HEAP | RELOPT_KIND_TOAST,
            ShareUpdateExclusiveLock,
        ),
        default_val: -1,
        min: 0,
        max: 2000000000,
    },
    relopt_int {
        gen_: relopt_gen_init(
            c"autovacuum_multixact_freeze_table_age",
            c"Age of multixact at which VACUUM should perform a full table sweep to freeze row versions",
            RELOPT_KIND_HEAP | RELOPT_KIND_TOAST,
            ShareUpdateExclusiveLock,
        ),
        default_val: -1,
        min: 0,
        max: 2000000000,
    },
    relopt_int {
        gen_: relopt_gen_init(
            c"log_autovacuum_min_duration",
            c"Sets the minimum execution time above which vacuum actions by autovacuum will be logged",
            RELOPT_KIND_HEAP | RELOPT_KIND_TOAST,
            ShareUpdateExclusiveLock,
        ),
        default_val: -1,
        min: -1,
        max: INT_MAX,
    },
    relopt_int {
        gen_: relopt_gen_init(
            c"log_autoanalyze_min_duration",
            c"Sets the minimum execution time above which analyze actions by autovacuum will be logged",
            RELOPT_KIND_HEAP,
            ShareUpdateExclusiveLock,
        ),
        default_val: -1,
        min: -1,
        max: INT_MAX,
    },
    relopt_int {
        gen_: relopt_gen_init(
            c"toast_tuple_target",
            c"Sets the target tuple length at which external columns will be toasted",
            RELOPT_KIND_HEAP,
            ShareUpdateExclusiveLock,
        ),
        default_val: TOAST_TUPLE_TARGET as c_int,
        min: 128,
        max: TOAST_TUPLE_TARGET_MAIN as c_int,
    },
    relopt_int {
        gen_: relopt_gen_init(
            c"pages_per_range",
            c"Number of pages that each page range covers in a BRIN index",
            RELOPT_KIND_BRIN,
            AccessExclusiveLock,
        ),
        default_val: 128,
        min: 1,
        max: 131072,
    },
    relopt_int {
        gen_: relopt_gen_init(
            c"gin_pending_list_limit",
            c"Maximum size of the pending list for this GIN index, in kilobytes.",
            RELOPT_KIND_GIN,
            AccessExclusiveLock,
        ),
        default_val: -1,
        min: 64,
        max: MAX_KILOBYTES,
    },
    relopt_int {
        gen_: relopt_gen_init(
            c"effective_io_concurrency",
            c"Number of simultaneous requests that can be handled efficiently by the disk subsystem.",
            RELOPT_KIND_TABLESPACE,
            ShareUpdateExclusiveLock,
        ),
        default_val: -1,
        min: 0,
        max: MAX_IO_CONCURRENCY,
    },
    relopt_int {
        gen_: relopt_gen_init(
            c"maintenance_io_concurrency",
            c"Number of simultaneous requests that can be handled efficiently by the disk subsystem for maintenance work.",
            RELOPT_KIND_TABLESPACE,
            ShareUpdateExclusiveLock,
        ),
        default_val: -1,
        min: 0,
        max: MAX_IO_CONCURRENCY,
    },
    relopt_int {
        gen_: relopt_gen_init(
            c"parallel_workers",
            c"Number of parallel processes that can be used per executor node for this relation.",
            RELOPT_KIND_HEAP,
            ShareUpdateExclusiveLock,
        ),
        default_val: -1,
        min: 0,
        max: 1024,
    },
    /* list terminator */
    relopt_int { gen_: RELOPT_GEN_NULL, default_val: 0, min: 0, max: 0 },
];

static mut realRelOpts: [relopt_real; 11] = [
    relopt_real {
        gen_: relopt_gen_init(
            c"autovacuum_vacuum_cost_delay",
            c"Vacuum cost delay in milliseconds, for autovacuum",
            RELOPT_KIND_HEAP | RELOPT_KIND_TOAST,
            ShareUpdateExclusiveLock,
        ),
        default_val: -1.0,
        min: 0.0,
        max: 100.0,
    },
    relopt_real {
        gen_: relopt_gen_init(
            c"autovacuum_vacuum_scale_factor",
            c"Number of tuple updates or deletes prior to vacuum as a fraction of reltuples",
            RELOPT_KIND_HEAP | RELOPT_KIND_TOAST,
            ShareUpdateExclusiveLock,
        ),
        default_val: -1.0,
        min: 0.0,
        max: 100.0,
    },
    relopt_real {
        gen_: relopt_gen_init(
            c"autovacuum_vacuum_insert_scale_factor",
            c"Number of tuple inserts prior to vacuum as a fraction of reltuples",
            RELOPT_KIND_HEAP | RELOPT_KIND_TOAST,
            ShareUpdateExclusiveLock,
        ),
        default_val: -1.0,
        min: 0.0,
        max: 100.0,
    },
    relopt_real {
        gen_: relopt_gen_init(
            c"autovacuum_analyze_scale_factor",
            c"Number of tuple inserts, updates or deletes prior to analyze as a fraction of reltuples",
            RELOPT_KIND_HEAP,
            ShareUpdateExclusiveLock,
        ),
        default_val: -1.0,
        min: 0.0,
        max: 100.0,
    },
    relopt_real {
        gen_: relopt_gen_init(
            c"vacuum_max_eager_freeze_failure_rate",
            c"Fraction of pages in a relation vacuum can scan and fail to freeze before disabling eager scanning.",
            RELOPT_KIND_HEAP | RELOPT_KIND_TOAST,
            ShareUpdateExclusiveLock,
        ),
        default_val: -1.0,
        min: 0.0,
        max: 1.0,
    },
    relopt_real {
        gen_: relopt_gen_init(
            c"seq_page_cost",
            c"Sets the planner's estimate of the cost of a sequentially fetched disk page.",
            RELOPT_KIND_TABLESPACE,
            ShareUpdateExclusiveLock,
        ),
        default_val: -1.0,
        min: 0.0,
        max: DBL_MAX,
    },
    relopt_real {
        gen_: relopt_gen_init(
            c"random_page_cost",
            c"Sets the planner's estimate of the cost of a nonsequentially fetched disk page.",
            RELOPT_KIND_TABLESPACE,
            ShareUpdateExclusiveLock,
        ),
        default_val: -1.0,
        min: 0.0,
        max: DBL_MAX,
    },
    relopt_real {
        gen_: relopt_gen_init(
            c"n_distinct",
            c"Sets the planner's estimate of the number of distinct values appearing in a column (excluding child relations).",
            RELOPT_KIND_ATTRIBUTE,
            ShareUpdateExclusiveLock,
        ),
        default_val: 0.0,
        min: -1.0,
        max: DBL_MAX,
    },
    relopt_real {
        gen_: relopt_gen_init(
            c"n_distinct_inherited",
            c"Sets the planner's estimate of the number of distinct values appearing in a column (including child relations).",
            RELOPT_KIND_ATTRIBUTE,
            ShareUpdateExclusiveLock,
        ),
        default_val: 0.0,
        min: -1.0,
        max: DBL_MAX,
    },
    relopt_real {
        gen_: relopt_gen_init(
            c"vacuum_cleanup_index_scale_factor",
            c"Deprecated B-Tree parameter.",
            RELOPT_KIND_BTREE,
            ShareUpdateExclusiveLock,
        ),
        default_val: -1.0,
        min: 0.0,
        max: 1e10,
    },
    /* list terminator */
    relopt_real { gen_: RELOPT_GEN_NULL, default_val: 0.0, min: 0.0, max: 0.0 },
];

/* values from StdRdOptIndexCleanup */
static mut StdRdOptIndexCleanupValues: [relopt_enum_elt_def; 10] = [
    relopt_enum_elt_def {
        string_val: c"auto".as_ptr(),
        symbol_val: STDRD_OPTION_VACUUM_INDEX_CLEANUP_AUTO as c_int,
    },
    relopt_enum_elt_def {
        string_val: c"on".as_ptr(),
        symbol_val: STDRD_OPTION_VACUUM_INDEX_CLEANUP_ON as c_int,
    },
    relopt_enum_elt_def {
        string_val: c"off".as_ptr(),
        symbol_val: STDRD_OPTION_VACUUM_INDEX_CLEANUP_OFF as c_int,
    },
    relopt_enum_elt_def {
        string_val: c"true".as_ptr(),
        symbol_val: STDRD_OPTION_VACUUM_INDEX_CLEANUP_ON as c_int,
    },
    relopt_enum_elt_def {
        string_val: c"false".as_ptr(),
        symbol_val: STDRD_OPTION_VACUUM_INDEX_CLEANUP_OFF as c_int,
    },
    relopt_enum_elt_def {
        string_val: c"yes".as_ptr(),
        symbol_val: STDRD_OPTION_VACUUM_INDEX_CLEANUP_ON as c_int,
    },
    relopt_enum_elt_def {
        string_val: c"no".as_ptr(),
        symbol_val: STDRD_OPTION_VACUUM_INDEX_CLEANUP_OFF as c_int,
    },
    relopt_enum_elt_def {
        string_val: c"1".as_ptr(),
        symbol_val: STDRD_OPTION_VACUUM_INDEX_CLEANUP_ON as c_int,
    },
    relopt_enum_elt_def {
        string_val: c"0".as_ptr(),
        symbol_val: STDRD_OPTION_VACUUM_INDEX_CLEANUP_OFF as c_int,
    },
    /* list terminator */
    relopt_enum_elt_def {
        string_val: null(),
        symbol_val: 0,
    },
];

/* values from GistOptBufferingMode */
static mut gistBufferingOptValues: [relopt_enum_elt_def; 4] = [
    relopt_enum_elt_def {
        string_val: c"auto".as_ptr(),
        symbol_val: GIST_OPTION_BUFFERING_AUTO as c_int,
    },
    relopt_enum_elt_def {
        string_val: c"on".as_ptr(),
        symbol_val: GIST_OPTION_BUFFERING_ON as c_int,
    },
    relopt_enum_elt_def {
        string_val: c"off".as_ptr(),
        symbol_val: GIST_OPTION_BUFFERING_OFF as c_int,
    },
    /* list terminator */
    relopt_enum_elt_def {
        string_val: null(),
        symbol_val: 0,
    },
];

/* values from ViewOptCheckOption */
static mut viewCheckOptValues: [relopt_enum_elt_def; 3] = [
    /* no value for NOT_SET */
    relopt_enum_elt_def {
        string_val: c"local".as_ptr(),
        symbol_val: VIEW_OPTION_CHECK_OPTION_LOCAL as c_int,
    },
    relopt_enum_elt_def {
        string_val: c"cascaded".as_ptr(),
        symbol_val: VIEW_OPTION_CHECK_OPTION_CASCADED as c_int,
    },
    /* list terminator */
    relopt_enum_elt_def {
        string_val: null(),
        symbol_val: 0,
    },
];

static mut enumRelOpts: [relopt_enum; 4] = [
    relopt_enum {
        gen_: relopt_gen_init(
            c"vacuum_index_cleanup",
            c"Controls index vacuuming and index cleanup",
            RELOPT_KIND_HEAP | RELOPT_KIND_TOAST,
            ShareUpdateExclusiveLock,
        ),
        members: (&raw mut StdRdOptIndexCleanupValues).cast::<relopt_enum_elt_def>(),
        default_val: STDRD_OPTION_VACUUM_INDEX_CLEANUP_AUTO as c_int,
        detailmsg: c"Valid values are \"on\", \"off\", and \"auto\".".as_ptr(), /* gettext_noop */
    },
    relopt_enum {
        gen_: relopt_gen_init(
            c"buffering",
            c"Enables buffering build for this GiST index",
            RELOPT_KIND_GIST,
            AccessExclusiveLock,
        ),
        members: (&raw mut gistBufferingOptValues).cast::<relopt_enum_elt_def>(),
        default_val: GIST_OPTION_BUFFERING_AUTO as c_int,
        detailmsg: c"Valid values are \"on\", \"off\", and \"auto\".".as_ptr(), /* gettext_noop */
    },
    relopt_enum {
        gen_: relopt_gen_init(
            c"check_option",
            c"View has WITH CHECK OPTION defined (local or cascaded).",
            RELOPT_KIND_VIEW,
            AccessExclusiveLock,
        ),
        members: (&raw mut viewCheckOptValues).cast::<relopt_enum_elt_def>(),
        default_val: VIEW_OPTION_CHECK_OPTION_NOT_SET as c_int,
        detailmsg: c"Valid values are \"local\" and \"cascaded\".".as_ptr(), /* gettext_noop */
    },
    /* list terminator */
    relopt_enum {
        gen_: RELOPT_GEN_NULL,
        members: null_mut(),
        default_val: 0,
        detailmsg: null(),
    },
];

static mut stringRelOpts: [relopt_string; 1] = [/* list terminator */ relopt_string {
    gen_: RELOPT_GEN_NULL,
    default_len: 0,
    default_isnull: false,
    validate_cb: None,
    fill_cb: None,
    default_val: null_mut(),
}];

static mut relOpts: *mut *mut relopt_gen = null_mut();
static mut last_assigned_kind: uint32 = RELOPT_KIND_LAST_DEFAULT as uint32;

static mut num_custom_options: c_int = 0;
static mut custom_options: *mut *mut relopt_gen = null_mut();
static mut need_initialization: bool = true;

/*
 * Get the length of a string reloption (either default or the user-defined
 * value).  This is used for allocation purposes when building a set of
 * relation options.
 */
/*
 * #define GET_STRING_RELOPTION_LEN(option) \
 *	((option).isset ? strlen((option).string_val) : \
 *	 ((relopt_string *) (option).gen)->default_len)
 *
 * The C's conditional has the type size_t: default_len (an int) is
 * converted to it.
 */
unsafe fn GET_STRING_RELOPTION_LEN(option: *const relopt_value) -> Size {
    if (*option).isset {
        strlen((*option).__bindgen_anon_1.string_val)
    } else {
        (*((*option).gen_ as *mut relopt_string)).default_len as Size
    }
}

/*
 * initialize_reloptions
 *		initialization routine, must be called before parsing
 *
 * Initialize the relOpts array and fill each variable's type and name length.
 */
unsafe fn initialize_reloptions() {
    let mut i: c_int;
    let mut j: c_int;
    let boolp: *mut relopt_bool = (&raw mut boolRelOpts).cast::<relopt_bool>();
    let ternaryp: *mut relopt_ternary = (&raw mut ternaryRelOpts).cast::<relopt_ternary>();
    let intp: *mut relopt_int = (&raw mut intRelOpts).cast::<relopt_int>();
    let realp: *mut relopt_real = (&raw mut realRelOpts).cast::<relopt_real>();
    let enump: *mut relopt_enum = (&raw mut enumRelOpts).cast::<relopt_enum>();
    let stringp: *mut relopt_string = (&raw mut stringRelOpts).cast::<relopt_string>();

    j = 0;
    i = 0;
    while !(*boolp.offset(i as isize)).gen_.name.is_null() {
        Assert!(DoLockModesConflict(
            (*boolp.offset(i as isize)).gen_.lockmode,
            (*boolp.offset(i as isize)).gen_.lockmode
        ));
        j += 1;
        i += 1;
    }
    i = 0;
    while !(*ternaryp.offset(i as isize)).gen_.name.is_null() {
        Assert!(DoLockModesConflict(
            (*ternaryp.offset(i as isize)).gen_.lockmode,
            (*ternaryp.offset(i as isize)).gen_.lockmode
        ));
        j += 1;
        i += 1;
    }

    i = 0;
    while !(*intp.offset(i as isize)).gen_.name.is_null() {
        Assert!(DoLockModesConflict(
            (*intp.offset(i as isize)).gen_.lockmode,
            (*intp.offset(i as isize)).gen_.lockmode
        ));
        j += 1;
        i += 1;
    }
    i = 0;
    while !(*realp.offset(i as isize)).gen_.name.is_null() {
        Assert!(DoLockModesConflict(
            (*realp.offset(i as isize)).gen_.lockmode,
            (*realp.offset(i as isize)).gen_.lockmode
        ));
        j += 1;
        i += 1;
    }
    i = 0;
    while !(*enump.offset(i as isize)).gen_.name.is_null() {
        Assert!(DoLockModesConflict(
            (*enump.offset(i as isize)).gen_.lockmode,
            (*enump.offset(i as isize)).gen_.lockmode
        ));
        j += 1;
        i += 1;
    }
    i = 0;
    while !(*stringp.offset(i as isize)).gen_.name.is_null() {
        Assert!(DoLockModesConflict(
            (*stringp.offset(i as isize)).gen_.lockmode,
            (*stringp.offset(i as isize)).gen_.lockmode
        ));
        j += 1;
        i += 1;
    }
    /* num_custom_options counts palloc'd entries: cannot wrap */
    j += num_custom_options;

    if !relOpts.is_null() {
        pfree(relOpts as *mut c_void);
    }
    relOpts = MemoryContextAlloc(
        TopMemoryContext,
        ((j + 1) as Size).wrapping_mul(size_of::<*mut relopt_gen>()),
    ) as *mut *mut relopt_gen;

    j = 0;
    i = 0;
    while !(*boolp.offset(i as isize)).gen_.name.is_null() {
        *relOpts.offset(j as isize) = &raw mut (*boolp.offset(i as isize)).gen_;
        (**relOpts.offset(j as isize)).type_ = RELOPT_TYPE_BOOL;
        (**relOpts.offset(j as isize)).namelen =
            strlen((**relOpts.offset(j as isize)).name) as c_int;
        j += 1;
        i += 1;
    }

    i = 0;
    while !(*ternaryp.offset(i as isize)).gen_.name.is_null() {
        *relOpts.offset(j as isize) = &raw mut (*ternaryp.offset(i as isize)).gen_;
        (**relOpts.offset(j as isize)).type_ = RELOPT_TYPE_TERNARY;
        (**relOpts.offset(j as isize)).namelen =
            strlen((**relOpts.offset(j as isize)).name) as c_int;
        j += 1;
        i += 1;
    }

    i = 0;
    while !(*intp.offset(i as isize)).gen_.name.is_null() {
        *relOpts.offset(j as isize) = &raw mut (*intp.offset(i as isize)).gen_;
        (**relOpts.offset(j as isize)).type_ = RELOPT_TYPE_INT;
        (**relOpts.offset(j as isize)).namelen =
            strlen((**relOpts.offset(j as isize)).name) as c_int;
        j += 1;
        i += 1;
    }

    i = 0;
    while !(*realp.offset(i as isize)).gen_.name.is_null() {
        *relOpts.offset(j as isize) = &raw mut (*realp.offset(i as isize)).gen_;
        (**relOpts.offset(j as isize)).type_ = RELOPT_TYPE_REAL;
        (**relOpts.offset(j as isize)).namelen =
            strlen((**relOpts.offset(j as isize)).name) as c_int;
        j += 1;
        i += 1;
    }

    i = 0;
    while !(*enump.offset(i as isize)).gen_.name.is_null() {
        *relOpts.offset(j as isize) = &raw mut (*enump.offset(i as isize)).gen_;
        (**relOpts.offset(j as isize)).type_ = RELOPT_TYPE_ENUM;
        (**relOpts.offset(j as isize)).namelen =
            strlen((**relOpts.offset(j as isize)).name) as c_int;
        j += 1;
        i += 1;
    }

    i = 0;
    while !(*stringp.offset(i as isize)).gen_.name.is_null() {
        *relOpts.offset(j as isize) = &raw mut (*stringp.offset(i as isize)).gen_;
        (**relOpts.offset(j as isize)).type_ = RELOPT_TYPE_STRING;
        (**relOpts.offset(j as isize)).namelen =
            strlen((**relOpts.offset(j as isize)).name) as c_int;
        j += 1;
        i += 1;
    }

    i = 0;
    while i < num_custom_options {
        *relOpts.offset(j as isize) = *custom_options.offset(i as isize);
        j += 1;
        i += 1;
    }

    /* add a list terminator */
    *relOpts.offset(j as isize) = null_mut();

    /* flag the work is complete */
    need_initialization = false;
}

/*
 * add_reloption_kind
 *		Create a new relopt_kind value, to be used in custom reloptions by
 *		user-defined AMs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn add_reloption_kind() -> relopt_kind {
    pg_func!(add_reloption_kind);

    /* don't hand out the last bit so that the enum's behavior is portable */
    if last_assigned_kind >= RELOPT_KIND_MAX as uint32 {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("user-defined relation parameter types limit exceeded")
        );
    }
    last_assigned_kind <<= 1;
    last_assigned_kind as relopt_kind
}

/* static int max_custom_options = 0; in add_reloption() in the C */
static mut max_custom_options: c_int = 0;

/*
 * add_reloption
 *		Add an already-created custom reloption to the list, and recompute the
 *		main parser table.
 */
unsafe fn add_reloption(newoption: *mut relopt_gen) {
    if num_custom_options >= max_custom_options {
        let oldcxt: MemoryContext;

        oldcxt = MemoryContextSwitchTo(TopMemoryContext);

        if max_custom_options == 0 {
            max_custom_options = 8;
            custom_options =
                palloc((max_custom_options as Size).wrapping_mul(size_of::<*mut relopt_gen>()))
                    as *mut *mut relopt_gen;
        } else {
            max_custom_options = max_custom_options.wrapping_mul(2);
            custom_options = repalloc(
                custom_options as *mut c_void,
                (max_custom_options as Size).wrapping_mul(size_of::<*mut relopt_gen>()),
            ) as *mut *mut relopt_gen;
        }
        MemoryContextSwitchTo(oldcxt);
    }
    *custom_options.offset(num_custom_options as isize) = newoption;
    /* below max_custom_options: cannot wrap */
    num_custom_options += 1;

    need_initialization = true;
}

/*
 * init_local_reloptions
 *		Initialize local reloptions that will parsed into bytea structure of
 * 		'relopt_struct_size'.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn init_local_reloptions(
    relopts: *mut local_relopts,
    relopt_struct_size: Size,
) {
    (*relopts).options = NIL;
    (*relopts).validators = NIL;
    (*relopts).relopt_struct_size = relopt_struct_size;
}

/*
 * register_reloptions_validator
 *		Register custom validation callback that will be called at the end of
 *		build_local_reloptions().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn register_reloptions_validator(
    relopts: *mut local_relopts,
    validator: relopts_validator,
) {
    /* the function pointer is stored in the list as a void * */
    (*relopts).validators = lappend(
        (*relopts).validators,
        transmute::<relopts_validator, *mut c_void>(validator),
    );
}

/*
 * add_local_reloption
 *		Add an already-created custom reloption to the local list.
 */
unsafe fn add_local_reloption(
    relopts: *mut local_relopts,
    newoption: *mut relopt_gen,
    offset: c_int,
) {
    let opt: *mut local_relopt = palloc_object::<local_relopt>();

    Assert!((offset as Size) < (*relopts).relopt_struct_size);

    (*opt).option = newoption;
    (*opt).offset = offset;

    (*relopts).options = lappend((*relopts).options, opt as *mut c_void);
}

/*
 * allocate_reloption
 *		Allocate a new reloption and initialize the type-agnostic fields
 *		(for types other than string)
 */
unsafe fn allocate_reloption(
    kinds: uint32,
    type_: c_int,
    name: *const c_char,
    desc: *const c_char,
    lockmode: LOCKMODE,
) -> *mut relopt_gen {
    pg_func!(allocate_reloption);
    let oldcxt: MemoryContext;
    let size: usize;
    let newoption: *mut relopt_gen;

    if kinds != RELOPT_KIND_LOCAL as uint32 {
        oldcxt = MemoryContextSwitchTo(TopMemoryContext);
    } else {
        oldcxt = null_mut();
    }

    match type_ as relopt_type {
        RELOPT_TYPE_BOOL => {
            size = size_of::<relopt_bool>();
        }
        RELOPT_TYPE_TERNARY => {
            size = size_of::<relopt_ternary>();
        }
        RELOPT_TYPE_INT => {
            size = size_of::<relopt_int>();
        }
        RELOPT_TYPE_REAL => {
            size = size_of::<relopt_real>();
        }
        RELOPT_TYPE_ENUM => {
            size = size_of::<relopt_enum>();
        }
        RELOPT_TYPE_STRING => {
            size = size_of::<relopt_string>();
        }
        _ => {
            elog!(ERROR, "unsupported reloption type %d", type_);
            /* return NULL; keep compiler quiet */
        }
    }

    newoption = palloc(size) as *mut relopt_gen;

    (*newoption).name = pstrdup(name);
    if !desc.is_null() {
        (*newoption).desc = pstrdup(desc);
    } else {
        (*newoption).desc = null();
    }
    (*newoption).kinds = kinds;
    (*newoption).namelen = strlen(name) as c_int;
    (*newoption).type_ = type_ as relopt_type;
    (*newoption).lockmode = lockmode;

    if !oldcxt.is_null() {
        MemoryContextSwitchTo(oldcxt);
    }

    newoption
}

/*
 * init_bool_reloption
 *		Allocate and initialize a new boolean reloption
 */
unsafe fn init_bool_reloption(
    kinds: uint32,
    name: *const c_char,
    desc: *const c_char,
    default_val: bool,
    lockmode: LOCKMODE,
) -> *mut relopt_bool {
    let newoption: *mut relopt_bool;

    newoption = allocate_reloption(kinds, RELOPT_TYPE_BOOL as c_int, name, desc, lockmode)
        as *mut relopt_bool;
    (*newoption).default_val = default_val;

    newoption
}

/*
 * add_bool_reloption
 *		Add a new boolean reloption
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn add_bool_reloption(
    kinds: uint32,
    name: *const c_char,
    desc: *const c_char,
    default_val: bool,
    lockmode: LOCKMODE,
) {
    let newoption: *mut relopt_bool = init_bool_reloption(kinds, name, desc, default_val, lockmode);

    add_reloption(newoption as *mut relopt_gen);
}

/*
 * add_local_bool_reloption
 *		Add a new boolean local reloption
 *
 * 'offset' is offset of bool-typed field.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn add_local_bool_reloption(
    relopts: *mut local_relopts,
    name: *const c_char,
    desc: *const c_char,
    default_val: bool,
    offset: c_int,
) {
    let newoption: *mut relopt_bool =
        init_bool_reloption(RELOPT_KIND_LOCAL as uint32, name, desc, default_val, 0);

    add_local_reloption(relopts, newoption as *mut relopt_gen, offset);
}

/*
 * init_ternary_reloption
 *		Allocate and initialize a new ternary reloption
 */
unsafe fn init_ternary_reloption(
    kinds: uint32,
    name: *const c_char,
    desc: *const c_char,
    lockmode: LOCKMODE,
) -> *mut relopt_ternary {
    let newoption: *mut relopt_ternary;

    newoption = allocate_reloption(kinds, RELOPT_TYPE_TERNARY as c_int, name, desc, lockmode)
        as *mut relopt_ternary;

    newoption
}

/*
 * add_ternary_reloption
 *		Add a new ternary reloption
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn add_ternary_reloption(
    kinds: uint32,
    name: *const c_char,
    desc: *const c_char,
    lockmode: LOCKMODE,
) {
    let newoption: *mut relopt_ternary;

    newoption = init_ternary_reloption(kinds, name, desc, lockmode);

    add_reloption(newoption as *mut relopt_gen);
}

/*
 * add_local_ternary_reloption
 *		Add a new ternary local reloption
 *
 * 'offset' is offset of ternary-typed field.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn add_local_ternary_reloption(
    relopts: *mut local_relopts,
    name: *const c_char,
    desc: *const c_char,
    offset: c_int,
) {
    let newoption: *mut relopt_ternary;

    newoption = init_ternary_reloption(RELOPT_KIND_LOCAL as uint32, name, desc, 0);

    add_local_reloption(relopts, newoption as *mut relopt_gen, offset);
}

/*
 * init_real_reloption
 *		Allocate and initialize a new integer reloption
 */
unsafe fn init_int_reloption(
    kinds: uint32,
    name: *const c_char,
    desc: *const c_char,
    default_val: c_int,
    min_val: c_int,
    max_val: c_int,
    lockmode: LOCKMODE,
) -> *mut relopt_int {
    let newoption: *mut relopt_int;

    newoption = allocate_reloption(kinds, RELOPT_TYPE_INT as c_int, name, desc, lockmode)
        as *mut relopt_int;
    (*newoption).default_val = default_val;
    (*newoption).min = min_val;
    (*newoption).max = max_val;

    newoption
}

/*
 * add_int_reloption
 *		Add a new integer reloption
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn add_int_reloption(
    kinds: uint32,
    name: *const c_char,
    desc: *const c_char,
    default_val: c_int,
    min_val: c_int,
    max_val: c_int,
    lockmode: LOCKMODE,
) {
    let newoption: *mut relopt_int =
        init_int_reloption(kinds, name, desc, default_val, min_val, max_val, lockmode);

    add_reloption(newoption as *mut relopt_gen);
}

/*
 * add_local_int_reloption
 *		Add a new local integer reloption
 *
 * 'offset' is offset of int-typed field.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn add_local_int_reloption(
    relopts: *mut local_relopts,
    name: *const c_char,
    desc: *const c_char,
    default_val: c_int,
    min_val: c_int,
    max_val: c_int,
    offset: c_int,
) {
    let newoption: *mut relopt_int = init_int_reloption(
        RELOPT_KIND_LOCAL as uint32,
        name,
        desc,
        default_val,
        min_val,
        max_val,
        0,
    );

    add_local_reloption(relopts, newoption as *mut relopt_gen, offset);
}

/*
 * init_real_reloption
 *		Allocate and initialize a new real reloption
 */
unsafe fn init_real_reloption(
    kinds: uint32,
    name: *const c_char,
    desc: *const c_char,
    default_val: f64,
    min_val: f64,
    max_val: f64,
    lockmode: LOCKMODE,
) -> *mut relopt_real {
    let newoption: *mut relopt_real;

    newoption = allocate_reloption(kinds, RELOPT_TYPE_REAL as c_int, name, desc, lockmode)
        as *mut relopt_real;
    (*newoption).default_val = default_val;
    (*newoption).min = min_val;
    (*newoption).max = max_val;

    newoption
}

/*
 * add_real_reloption
 *		Add a new float reloption
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn add_real_reloption(
    kinds: uint32,
    name: *const c_char,
    desc: *const c_char,
    default_val: f64,
    min_val: f64,
    max_val: f64,
    lockmode: LOCKMODE,
) {
    let newoption: *mut relopt_real =
        init_real_reloption(kinds, name, desc, default_val, min_val, max_val, lockmode);

    add_reloption(newoption as *mut relopt_gen);
}

/*
 * add_local_real_reloption
 *		Add a new local float reloption
 *
 * 'offset' is offset of double-typed field.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn add_local_real_reloption(
    relopts: *mut local_relopts,
    name: *const c_char,
    desc: *const c_char,
    default_val: f64,
    min_val: f64,
    max_val: f64,
    offset: c_int,
) {
    let newoption: *mut relopt_real = init_real_reloption(
        RELOPT_KIND_LOCAL as uint32,
        name,
        desc,
        default_val,
        min_val,
        max_val,
        0,
    );

    add_local_reloption(relopts, newoption as *mut relopt_gen, offset);
}

/*
 * init_enum_reloption
 *		Allocate and initialize a new enum reloption
 */
unsafe fn init_enum_reloption(
    kinds: uint32,
    name: *const c_char,
    desc: *const c_char,
    members: *mut relopt_enum_elt_def,
    default_val: c_int,
    detailmsg: *const c_char,
    lockmode: LOCKMODE,
) -> *mut relopt_enum {
    let newoption: *mut relopt_enum;

    newoption = allocate_reloption(kinds, RELOPT_TYPE_ENUM as c_int, name, desc, lockmode)
        as *mut relopt_enum;
    (*newoption).members = members;
    (*newoption).default_val = default_val;
    (*newoption).detailmsg = detailmsg;

    newoption
}

/*
 * add_enum_reloption
 *		Add a new enum reloption
 *
 * The members array must have a terminating NULL entry.
 *
 * The detailmsg is shown when unsupported values are passed, and has this
 * form:   "Valid values are \"foo\", \"bar\", and \"bar\"."
 *
 * The members array and detailmsg are not copied -- caller must ensure that
 * they are valid throughout the life of the process.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn add_enum_reloption(
    kinds: uint32,
    name: *const c_char,
    desc: *const c_char,
    members: *mut relopt_enum_elt_def,
    default_val: c_int,
    detailmsg: *const c_char,
    lockmode: LOCKMODE,
) {
    let newoption: *mut relopt_enum =
        init_enum_reloption(kinds, name, desc, members, default_val, detailmsg, lockmode);

    add_reloption(newoption as *mut relopt_gen);
}

/*
 * add_local_enum_reloption
 *		Add a new local enum reloption
 *
 * 'offset' is offset of int-typed field.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn add_local_enum_reloption(
    relopts: *mut local_relopts,
    name: *const c_char,
    desc: *const c_char,
    members: *mut relopt_enum_elt_def,
    default_val: c_int,
    detailmsg: *const c_char,
    offset: c_int,
) {
    let newoption: *mut relopt_enum = init_enum_reloption(
        RELOPT_KIND_LOCAL as uint32,
        name,
        desc,
        members,
        default_val,
        detailmsg,
        0,
    );

    add_local_reloption(relopts, newoption as *mut relopt_gen, offset);
}

/*
 * init_string_reloption
 *		Allocate and initialize a new string reloption
 */
unsafe fn init_string_reloption(
    kinds: uint32,
    name: *const c_char,
    desc: *const c_char,
    default_val: *const c_char,
    validator: validate_string_relopt,
    filler: fill_string_relopt,
    lockmode: LOCKMODE,
) -> *mut relopt_string {
    let newoption: *mut relopt_string;

    /* make sure the validator/default combination is sane */
    if let Some(validator) = validator {
        validator(default_val);
    }

    newoption = allocate_reloption(kinds, RELOPT_TYPE_STRING as c_int, name, desc, lockmode)
        as *mut relopt_string;
    (*newoption).validate_cb = validator;
    (*newoption).fill_cb = filler;
    if !default_val.is_null() {
        if kinds == RELOPT_KIND_LOCAL as uint32 {
            (*newoption).default_val = strdup(default_val);
        } else {
            (*newoption).default_val = MemoryContextStrdup(TopMemoryContext, default_val);
        }
        (*newoption).default_len = strlen(default_val) as c_int;
        (*newoption).default_isnull = false;
    } else {
        (*newoption).default_val = c"".as_ptr().cast_mut();
        (*newoption).default_len = 0;
        (*newoption).default_isnull = true;
    }

    newoption
}

/*
 * add_string_reloption
 *		Add a new string reloption
 *
 * "validator" is an optional function pointer that can be used to test the
 * validity of the values.  It must elog(ERROR) when the argument string is
 * not acceptable for the variable.  Note that the default value must pass
 * the validation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn add_string_reloption(
    kinds: uint32,
    name: *const c_char,
    desc: *const c_char,
    default_val: *const c_char,
    validator: validate_string_relopt,
    lockmode: LOCKMODE,
) {
    let newoption: *mut relopt_string =
        init_string_reloption(kinds, name, desc, default_val, validator, None, lockmode);

    add_reloption(newoption as *mut relopt_gen);
}

/*
 * add_local_string_reloption
 *		Add a new local string reloption
 *
 * 'offset' is offset of int-typed field that will store offset of string value
 * in the resulting bytea structure.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn add_local_string_reloption(
    relopts: *mut local_relopts,
    name: *const c_char,
    desc: *const c_char,
    default_val: *const c_char,
    validator: validate_string_relopt,
    filler: fill_string_relopt,
    offset: c_int,
) {
    let newoption: *mut relopt_string = init_string_reloption(
        RELOPT_KIND_LOCAL as uint32,
        name,
        desc,
        default_val,
        validator,
        filler,
        0,
    );

    add_local_reloption(relopts, newoption as *mut relopt_gen, offset);
}

/*
 * Transform a relation options list (list of DefElem) into the text array
 * format that is kept in pg_class.reloptions, including only those options
 * that are in the passed namespace.  The output values do not include the
 * namespace.
 *
 * This is used for three cases: CREATE TABLE/INDEX, ALTER TABLE SET, and
 * ALTER TABLE RESET.  In the ALTER cases, oldOptions is the existing
 * reloptions value (possibly NULL), and we replace or remove entries
 * as needed.
 *
 * If acceptOidsOff is true, then we allow oids = false, but throw error when
 * on. This is solely needed for backwards compatibility.
 *
 * Note that this is not responsible for determining whether the options
 * are valid, but it does check that namespaces for all the options given are
 * listed in validnsps.  The NULL namespace is always valid and need not be
 * explicitly listed.  Passing a NULL pointer means that only the NULL
 * namespace is valid.
 *
 * Both oldOptions and the result are text arrays (or NULL for "default"),
 * but we declare them as Datums to avoid including array.h in reloptions.h.
 */
#[unsafe(no_mangle)]
#[allow(clippy::if_same_then_else)] /* the C's three namespace tests, each a continue */
pub unsafe extern "C" fn transformRelOptions(
    oldOptions: Datum,
    defList: *mut List,
    nameSpace: *const c_char,
    validnsps: *const *const c_char,
    acceptOidsOff: bool,
    isReset: bool,
) -> Datum {
    pg_func!(transformRelOptions);
    let result: Datum;
    let mut astate: *mut ArrayBuildState;
    let mut cell: *mut ListCell;

    /* no change if empty list */
    if defList == NIL {
        return oldOptions;
    }

    /* We build new array using accumArrayResult */
    astate = null_mut();

    /* Copy any oldOptions that aren't to be replaced */
    if !DatumGetPointer(oldOptions).is_null() {
        let array: *mut ArrayType = DatumGetArrayTypeP(oldOptions);
        let mut oldoptions: *mut Datum = null_mut();
        let mut noldoptions: c_int = 0;
        let mut i: c_int;

        deconstruct_array_builtin(
            array,
            TEXTOID as Oid,
            &raw mut oldoptions,
            null_mut(),
            &raw mut noldoptions,
        );

        i = 0;
        while i < noldoptions {
            let text_str: *mut c_char = VARDATA(DatumGetPointer(*oldoptions.offset(i as isize)));
            let text_len: c_int = VARSIZE(DatumGetPointer(*oldoptions.offset(i as isize)))
                .wrapping_sub(VARHDRSZ as Size) as c_int;

            /* Search for a match in defList */
            foreach!(cell, defList, {
                let def: *mut DefElem = *lfirst(cell) as *mut DefElem;
                let kw_len: c_int;

                /* ignore if not in the same namespace */
                if nameSpace.is_null() {
                    if !(*def).defnamespace.is_null() {
                        continue;
                    }
                } else if (*def).defnamespace.is_null() {
                    continue;
                } else if strcmp((*def).defnamespace, nameSpace) != 0 {
                    continue;
                }

                kw_len = strlen((*def).defname) as c_int;
                if text_len > kw_len
                    && *text_str.offset(kw_len as isize) == b'=' as c_char
                    && strncmp(text_str, (*def).defname, kw_len as usize) == 0
                {
                    break;
                }
            });
            if cell.is_null() {
                /* No match, so keep old option */
                astate = accumArrayResult(
                    astate,
                    *oldoptions.offset(i as isize),
                    false,
                    TEXTOID as Oid,
                    CurrentMemoryContext,
                );
            }
            i += 1;
        }
    }

    /*
     * If CREATE/SET, add new options to array; if RESET, just check that the
     * user didn't say RESET (option=val).  (Must do this because the grammar
     * doesn't enforce it.)
     */
    foreach!(cell, defList, {
        let def: *mut DefElem = *lfirst(cell) as *mut DefElem;

        if isReset {
            if !(*def).arg.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("RESET must not include values for parameters")
                );
            }
        } else {
            let name: *const c_char;
            let value: *const c_char;
            let t: *mut text;
            let len: Size;

            /*
             * Error out if the namespace is not valid.  A NULL namespace is
             * always valid.
             */
            if !(*def).defnamespace.is_null() {
                let mut valid: bool = false;
                let mut i: c_int;

                if !validnsps.is_null() {
                    i = 0;
                    while !(*validnsps.offset(i as isize)).is_null() {
                        if strcmp((*def).defnamespace, *validnsps.offset(i as isize)) == 0 {
                            valid = true;
                            break;
                        }
                        i += 1;
                    }
                }

                if !valid {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                        errmsg!(
                            "unrecognized parameter namespace \"%s\"",
                            (*def).defnamespace
                        )
                    );
                }
            }

            /* ignore if not in the same namespace */
            if nameSpace.is_null() {
                if !(*def).defnamespace.is_null() {
                    continue;
                }
            } else if (*def).defnamespace.is_null() {
                continue;
            } else if strcmp((*def).defnamespace, nameSpace) != 0 {
                continue;
            }

            /*
             * Flatten the DefElem into a text string like "name=arg". If we
             * have just "name", assume "name=true" is meant.  Note: the
             * namespace is not output.
             */
            name = (*def).defname;
            if !(*def).arg.is_null() {
                value = defGetString(def);
            } else {
                value = c"true".as_ptr();
            }

            /* Insist that name not contain "=", else "a=b=c" is ambiguous */
            if !strchr(name, b'=' as c_int).is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("invalid option name \"%s\": must not contain \"=\"", name)
                );
            }

            /*
             * This is not a great place for this test, but there's no other
             * convenient place to filter the option out. As WITH (oids =
             * false) will be removed someday, this seems like an acceptable
             * amount of ugly.
             */
            if acceptOidsOff && (*def).defnamespace.is_null() && strcmp(name, c"oids".as_ptr()) == 0
            {
                if defGetBoolean(def) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!("tables declared WITH OIDS are not supported")
                    );
                }
                /* skip over option, reloptions machinery doesn't know it */
                continue;
            }

            /* VARHDRSZ (an int32) is converted to size_t */
            len = (VARHDRSZ as Size)
                .wrapping_add(strlen(name))
                .wrapping_add(1)
                .wrapping_add(strlen(value));
            /* +1 leaves room for sprintf's trailing null */
            t = palloc(len.wrapping_add(1)) as *mut text;
            SET_VARSIZE(t, len);
            sprintf!(VARDATA(t), "%s=%s", name, value);

            astate = accumArrayResult(
                astate,
                PointerGetDatum(t),
                false,
                TEXTOID as Oid,
                CurrentMemoryContext,
            );
        }
    });

    if !astate.is_null() {
        result = makeArrayResult(astate, CurrentMemoryContext);
    } else {
        result = 0 as Datum;
    }

    result
}

/*
 * Convert the text-array format of reloptions into a List of DefElem.
 * This is the inverse of transformRelOptions().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn untransformRelOptions(options: Datum) -> *mut List {
    let mut result: *mut List = NIL;
    let array: *mut ArrayType;
    let mut optiondatums: *mut Datum = null_mut();
    let mut noptions: c_int = 0;
    let mut i: c_int;

    /* Nothing to do if no options */
    if DatumGetPointer(options).is_null() {
        return result;
    }

    array = DatumGetArrayTypeP(options);

    deconstruct_array_builtin(
        array,
        TEXTOID as Oid,
        &raw mut optiondatums,
        null_mut(),
        &raw mut noptions,
    );

    i = 0;
    while i < noptions {
        let s: *mut c_char;
        let mut p: *mut c_char;
        let mut val: *mut Node = null_mut();

        s = TextDatumGetCString(*optiondatums.offset(i as isize));
        p = strchr(s, b'=' as c_int);
        if !p.is_null() {
            /* *p++ = '\0'; */
            *p = b'\0' as c_char;
            p = p.offset(1);
            val = makeString(p) as *mut Node;
        }
        result = lappend(result, makeDefElem(s, val, -1) as *mut c_void);
        i += 1;
    }

    result
}

/*
 * Storage for per-attribute version in the backbranches.
 *
 * See the "Version storage in the catalog" section in
 * src/backend/catalog/README.attver.md.
 */

/*
 * Extract the attribute version from an attoptions datum.  Returns
 * InvalidXLogRecPtr if the datum is null or does not carry a version (e.g. a
 * pg_upgrade'd or older-minor-version row).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn attoptions_get_version(attoptions: Datum, isnull: bool) -> XLogRecPtr {
    pg_func!(attoptions_get_version);
    let mut version: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
    let mut optiondatums: *mut Datum = null_mut();
    let mut noptions: c_int = 0;

    if isnull || DatumGetPointer(attoptions).is_null() {
        return InvalidXLogRecPtr as XLogRecPtr;
    }

    /*
     * Open code untransformRelOptions(), it seems unnecessary to do the full
     * transformation here, as that would introduce more memory allocations.
     * The code ends up being similarly long as not open-coding.
     */

    deconstruct_array_builtin(
        DatumGetArrayTypeP(attoptions),
        TEXTOID as Oid,
        &raw mut optiondatums,
        null_mut(),
        &raw mut noptions,
    );

    let mut i: c_int = 0;
    while i < noptions {
        let optname: *mut c_char;
        let mut optval: *mut c_char;

        optname = TextDatumGetCString(*optiondatums.offset(i as isize));
        optval = strchr(optname, b'=' as c_int);

        if !optval.is_null() {
            /* *optval++ = '\0'; */
            *optval = b'\0' as c_char;
            optval = optval.offset(1);

            if strcmp(optname, ATTRIBUTE_VERSION_ATTOPTION.as_ptr()) == 0 {
                let mut endptr: *mut c_char = null_mut();

                *errno() = 0;
                version = strtou64(optval, &raw mut endptr, 10);

                /*
                 * Don't accept -, any range errors, require whole string to
                 * be consumed. This should never be reached, but we shouldn't
                 * just ignore errors.
                 */
                if isdigit(*optval as c_uchar as c_int) == 0
                    || endptr == optval
                    || *endptr != 0
                    || *errno() != 0
                {
                    elog!(ERROR, "could not parse attribute version \"%s\"", optval);
                }
                pfree(optname as *mut c_void);
                break;
            }
        }
        pfree(optname as *mut c_void);
        i += 1;
    }

    pfree(optiondatums as *mut c_void);

    version
}

/*
 * Return a new attoptions text[] datum with the attribute version set, or
 * removed if version is InvalidXLogRecPtr.  Other options already present in
 * attoptions (if not isnull) are kept; any previous version is replaced.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn attoptions_set_version(
    attoptions: Datum,
    isnull: bool,
    version: XLogRecPtr,
) -> Datum {
    let def: *mut DefElem;
    let defList: *mut List;
    let str: *mut String;
    let isReset: bool = XLogRecPtrIsInvalid(version);

    /*
     * Using the full reloptions machinery here isn't the cheapest, but
     * compared to the cost of DDL it should not matter.
     */

    if isReset {
        str = null_mut();
    } else {
        str = makeString(psprintf!("%llu", version));
    }

    def = makeDefElem(
        ATTRIBUTE_VERSION_ATTOPTION.as_ptr().cast_mut(),
        str as *mut Node,
        -1,
    );
    defList = list_make1(def);

    transformRelOptions(
        if isnull { 0 as Datum } else { attoptions },
        defList,
        null(),
        null(),
        false,
        isReset,
    )
}

/*
 * Extract and parse reloptions from a pg_class tuple.
 *
 * This is a low-level routine, expected to be used by relcache code and
 * callers that do not have a table's relcache entry (e.g. autovacuum).  For
 * other uses, consider grabbing the rd_options pointer from the relcache entry
 * instead.
 *
 * tupdesc is pg_class' tuple descriptor.  amoptions is a pointer to the index
 * AM's options parser function in the case of a tuple corresponding to an
 * index, or NULL otherwise.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn extractRelOptions(
    tuple: HeapTuple,
    tupdesc: TupleDesc,
    amoptions: amoptions_function,
) -> *mut bytea {
    let options: *mut bytea;
    let mut isnull: bool = false;
    let datum: Datum;
    let classForm: Form_pg_class;

    datum = fastgetattr(
        tuple,
        Anum_pg_class_reloptions as c_int,
        tupdesc,
        &raw mut isnull,
    );
    if isnull {
        return null_mut();
    }

    classForm = GETSTRUCT(tuple) as Form_pg_class;

    /* Parse into appropriate format; don't error out here */
    match (*classForm).relkind as u8 {
        RELKIND_RELATION | RELKIND_TOASTVALUE | RELKIND_MATVIEW => {
            options = heap_reloptions((*classForm).relkind, datum, false);
        }
        RELKIND_PARTITIONED_TABLE => {
            options = partitioned_table_reloptions(datum, false);
        }
        RELKIND_VIEW => {
            options = view_reloptions(datum, false);
        }
        RELKIND_INDEX | RELKIND_PARTITIONED_INDEX => {
            options = index_reloptions(amoptions, datum, false);
        }
        RELKIND_FOREIGN_TABLE => {
            options = null_mut();
        }
        _ => {
            Assert!(false); /* can't get here */
            options = null_mut(); /* keep compiler quiet */
        }
    }

    options
}

unsafe fn parseRelOptionsInternal(
    options: Datum,
    validate: bool,
    reloptions: *mut relopt_value,
    numoptions: c_int,
) {
    pg_func!(parseRelOptionsInternal);
    let array: *mut ArrayType = DatumGetArrayTypeP(options);
    let mut optiondatums: *mut Datum = null_mut();
    let mut noptions: c_int = 0;
    let mut i: c_int;

    deconstruct_array_builtin(
        array,
        TEXTOID as Oid,
        &raw mut optiondatums,
        null_mut(),
        &raw mut noptions,
    );

    i = 0;
    while i < noptions {
        let text_str: *mut c_char = VARDATA(DatumGetPointer(*optiondatums.offset(i as isize)));
        let text_len: c_int = VARSIZE(DatumGetPointer(*optiondatums.offset(i as isize)))
            .wrapping_sub(VARHDRSZ as Size) as c_int;
        let mut j: c_int;

        /* Search for a match in reloptions */
        j = 0;
        while j < numoptions {
            let kw_len: c_int = (*(*reloptions.offset(j as isize)).gen_).namelen;

            if text_len > kw_len
                && *text_str.offset(kw_len as isize) == b'=' as c_char
                && strncmp(
                    text_str,
                    (*(*reloptions.offset(j as isize)).gen_).name,
                    kw_len as usize,
                ) == 0
            {
                parse_one_reloption(reloptions.offset(j as isize), text_str, text_len, validate);
                break;
            }
            j += 1;
        }

        if j >= numoptions && validate {
            let s: *mut c_char;
            let p: *mut c_char;

            s = TextDatumGetCString(*optiondatums.offset(i as isize));
            p = strchr(s, b'=' as c_int);
            if !p.is_null() {
                *p = b'\0' as c_char;
            }
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("unrecognized parameter \"%s\"", s)
            );
        }
        i += 1;
    }

    /* It's worth avoiding memory leaks in this function */
    pfree(optiondatums as *mut c_void);

    if !core::ptr::eq(array as *mut c_void, DatumGetPointer(options)) {
        pfree(array as *mut c_void);
    }
}

/*
 * Interpret reloptions that are given in text-array format.
 *
 * options is a reloption text array as constructed by transformRelOptions.
 * kind specifies the family of options to be processed.
 *
 * The return value is a relopt_value * array on which the options actually
 * set in the options array are marked with isset=true.  The length of this
 * array is returned in *numrelopts.  Options not set are also present in the
 * array; this is so that the caller can easily locate the default values.
 *
 * If there are no options of the given kind, numrelopts is set to 0 and NULL
 * is returned (unless options are illegally supplied despite none being
 * defined, in which case an error occurs).
 *
 * Note: values of type int, bool and real are allocated as part of the
 * returned array.  Values of type string are allocated separately and must
 * be freed by the caller.
 */
unsafe fn parseRelOptions(
    options: Datum,
    validate: bool,
    kind: relopt_kind,
    numrelopts: *mut c_int,
) -> *mut relopt_value {
    let mut reloptions: *mut relopt_value = null_mut();
    let mut numoptions: c_int = 0;
    let mut i: c_int;
    let mut j: c_int;

    if need_initialization {
        initialize_reloptions();
    }

    /* Build a list of expected options, based on kind */

    i = 0;
    while !(*relOpts.offset(i as isize)).is_null() {
        if ((**relOpts.offset(i as isize)).kinds & kind as uint32) != 0 {
            numoptions += 1;
        }
        i += 1;
    }

    if numoptions > 0 {
        reloptions = palloc((numoptions as Size).wrapping_mul(size_of::<relopt_value>()))
            as *mut relopt_value;

        i = 0;
        j = 0;
        while !(*relOpts.offset(i as isize)).is_null() {
            if ((**relOpts.offset(i as isize)).kinds & kind as uint32) != 0 {
                (*reloptions.offset(j as isize)).gen_ = *relOpts.offset(i as isize);
                (*reloptions.offset(j as isize)).isset = false;
                j += 1;
            }
            i += 1;
        }
    }

    /* Done if no options */
    if !DatumGetPointer(options).is_null() {
        parseRelOptionsInternal(options, validate, reloptions, numoptions);
    }

    *numrelopts = numoptions;
    reloptions
}

/* Parse local unregistered options. */
unsafe fn parseLocalRelOptions(
    relopts: *mut local_relopts,
    options: Datum,
    validate: bool,
) -> *mut relopt_value {
    let nopts: c_int = list_length((*relopts).options);
    let values: *mut relopt_value = palloc_array::<relopt_value>(nopts as Size);
    let mut lc: *mut ListCell;
    let mut i: c_int = 0;

    foreach!(lc, (*relopts).options, {
        let opt: *mut local_relopt = *lfirst(lc) as *mut local_relopt;

        (*values.offset(i as isize)).gen_ = (*opt).option;
        (*values.offset(i as isize)).isset = false;

        i += 1;
    });

    if options != 0 as Datum {
        parseRelOptionsInternal(options, validate, values, nopts);
    }

    values
}

/*
 * Subroutine for parseRelOptions, to parse and validate a single option's
 * value
 */
unsafe fn parse_one_reloption(
    option: *mut relopt_value,
    text_str: *mut c_char,
    text_len: c_int,
    validate: bool,
) {
    pg_func!(parse_one_reloption);
    let value: *mut c_char;
    let value_len: c_int;
    let mut parsed: bool;
    let mut nofree: bool = false;

    if (*option).isset && validate {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "parameter \"%s\" specified more than once",
                (*(*option).gen_).name
            )
        );
    }

    value_len = text_len
        .wrapping_sub((*(*option).gen_).namelen)
        .wrapping_sub(1);
    value = palloc(value_len.wrapping_add(1) as Size) as *mut c_char;
    memcpy(
        value as *mut c_void,
        text_str.offset((*(*option).gen_).namelen as isize + 1) as *const c_void,
        value_len as Size,
    );
    *value.offset(value_len as isize) = b'\0' as c_char;

    match (*(*option).gen_).type_ {
        RELOPT_TYPE_BOOL => {
            parsed = parse_bool(value, &raw mut (*option).__bindgen_anon_1.bool_val);
            if validate && !parsed {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "invalid value for boolean option \"%s\": %s",
                        (*(*option).gen_).name,
                        value
                    )
                );
            }
        }
        RELOPT_TYPE_TERNARY => {
            /*
             * uninitialized in the C; parse_bool() sets it to false when the
             * value does not parse (bool.c), so this initialiser does not
             * change the value read.
             */
            let mut b: bool = false;

            parsed = parse_bool(value, &raw mut b);
            (*option).__bindgen_anon_1.ternary_val =
                if b { PG_TERNARY_TRUE } else { PG_TERNARY_FALSE };
            if validate && !parsed {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "invalid value for boolean option \"%s\": %s",
                        (*(*option).gen_).name,
                        value
                    )
                );
            }
        }
        RELOPT_TYPE_INT => {
            let optint: *mut relopt_int = (*option).gen_ as *mut relopt_int;

            parsed = parse_int(
                value,
                &raw mut (*option).__bindgen_anon_1.int_val,
                0,
                null_mut(),
            );
            if validate && !parsed {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "invalid value for integer option \"%s\": %s",
                        (*(*option).gen_).name,
                        value
                    )
                );
            }
            if validate
                && ((*option).__bindgen_anon_1.int_val < (*optint).min
                    || (*option).__bindgen_anon_1.int_val > (*optint).max)
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "value %s out of bounds for option \"%s\"",
                        value,
                        (*(*option).gen_).name
                    ),
                    errdetail!(
                        "Valid values are between \"%d\" and \"%d\".",
                        (*optint).min,
                        (*optint).max
                    )
                );
            }
        }
        RELOPT_TYPE_REAL => {
            let optreal: *mut relopt_real = (*option).gen_ as *mut relopt_real;

            parsed = parse_real(
                value,
                &raw mut (*option).__bindgen_anon_1.real_val,
                0,
                null_mut(),
            );
            if validate && !parsed {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "invalid value for floating point option \"%s\": %s",
                        (*(*option).gen_).name,
                        value
                    )
                );
            }
            if validate
                && ((*option).__bindgen_anon_1.real_val < (*optreal).min
                    || (*option).__bindgen_anon_1.real_val > (*optreal).max)
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "value %s out of bounds for option \"%s\"",
                        value,
                        (*(*option).gen_).name
                    ),
                    errdetail!(
                        "Valid values are between \"%f\" and \"%f\".",
                        (*optreal).min,
                        (*optreal).max
                    )
                );
            }
        }
        RELOPT_TYPE_ENUM => {
            let optenum: *mut relopt_enum = (*option).gen_ as *mut relopt_enum;
            let mut elt: *mut relopt_enum_elt_def;

            parsed = false;
            elt = (*optenum).members;
            while !(*elt).string_val.is_null() {
                if pg_strcasecmp(value, (*elt).string_val) == 0 {
                    (*option).__bindgen_anon_1.enum_val = (*elt).symbol_val;
                    parsed = true;
                    break;
                }
                elt = elt.offset(1);
            }
            if validate && !parsed {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "invalid value for enum option \"%s\": %s",
                        (*(*option).gen_).name,
                        value
                    ),
                    if !(*optenum).detailmsg.is_null() {
                        errdetail_internal!("%s", gettext((*optenum).detailmsg))
                    } else {
                        0
                    }
                );
            }

            /*
             * If value is not among the allowed string values, but we are
             * not asked to validate, just use the default numeric value.
             */
            if !parsed {
                (*option).__bindgen_anon_1.enum_val = (*optenum).default_val;
            }
        }
        RELOPT_TYPE_STRING => {
            let optstring: *mut relopt_string = (*option).gen_ as *mut relopt_string;

            (*option).__bindgen_anon_1.string_val = value;
            nofree = true;
            if validate {
                if let Some(validate_cb) = (*optstring).validate_cb {
                    validate_cb(value);
                }
            }
            parsed = true;
        }
        _ => {
            elog!(
                ERROR,
                "unsupported reloption type %d",
                (*(*option).gen_).type_ as c_int
            );
            /* parsed = true; quiet compiler */
        }
    }

    if parsed {
        (*option).isset = true;
    }
    if !nofree {
        pfree(value as *mut c_void);
    }
}

/*
 * Given the result from parseRelOptions, allocate a struct that's of the
 * specified base size plus any extra space that's needed for string variables.
 *
 * "base" should be sizeof(struct) of the reloptions struct (StdRdOptions or
 * equivalent).
 */
unsafe fn allocateReloptStruct(
    base: Size,
    options: *mut relopt_value,
    numoptions: c_int,
) -> *mut c_void {
    let mut size: Size = base;
    let mut i: c_int;

    i = 0;
    while i < numoptions {
        let optval: *mut relopt_value = options.offset(i as isize);

        if (*(*optval).gen_).type_ == RELOPT_TYPE_STRING {
            let optstr: *mut relopt_string = (*optval).gen_ as *mut relopt_string;

            if let Some(fill_cb) = (*optstr).fill_cb {
                let val: *const c_char = if (*optval).isset {
                    (*optval).__bindgen_anon_1.string_val
                } else if (*optstr).default_isnull {
                    null()
                } else {
                    (*optstr).default_val
                };

                size = size.wrapping_add(fill_cb(val, null_mut()));
            } else {
                size = size
                    .wrapping_add(GET_STRING_RELOPTION_LEN(optval))
                    .wrapping_add(1);
            }
        }
        i += 1;
    }

    palloc0(size)
}

/*
 * Given the result of parseRelOptions and a parsing table, fill in the
 * struct (previously allocated with allocateReloptStruct) with the parsed
 * values.
 *
 * rdopts is the pointer to the allocated struct to be filled.
 * basesize is the sizeof(struct) that was passed to allocateReloptStruct.
 * options, of length numoptions, is parseRelOptions' output.
 * elems, of length numelems, is the table describing the allowed options.
 * When validate is true, it is expected that all options appear in elems.
 */
unsafe fn fillRelOptions(
    rdopts: *mut c_void,
    basesize: Size,
    options: *mut relopt_value,
    numoptions: c_int,
    validate: bool,
    elems: *const relopt_parse_elt,
    numelems: c_int,
) {
    pg_func!(fillRelOptions);
    let mut i: c_int;
    let mut offset: c_int = basesize as c_int;

    i = 0;
    while i < numoptions {
        let mut j: c_int;
        let mut found: bool = false;
        let opt: *mut relopt_value = options.offset(i as isize);

        j = 0;
        while j < numelems {
            if strcmp((*(*opt).gen_).name, (*elems.offset(j as isize)).optname) == 0 {
                let optstring: *mut relopt_string;
                let itempos: *mut c_char =
                    (rdopts as *mut c_char).offset((*elems.offset(j as isize)).offset as isize);
                let string_val: *mut c_char;

                match (*(*opt).gen_).type_ {
                    RELOPT_TYPE_BOOL => {
                        *(itempos as *mut bool) = if (*opt).isset {
                            (*opt).__bindgen_anon_1.bool_val
                        } else {
                            (*((*opt).gen_ as *mut relopt_bool)).default_val
                        };
                    }
                    RELOPT_TYPE_TERNARY => {
                        *(itempos as *mut pg_ternary) = if (*opt).isset {
                            (*opt).__bindgen_anon_1.ternary_val
                        } else {
                            PG_TERNARY_UNSET
                        };
                    }
                    RELOPT_TYPE_INT => {
                        *(itempos as *mut c_int) = if (*opt).isset {
                            (*opt).__bindgen_anon_1.int_val
                        } else {
                            (*((*opt).gen_ as *mut relopt_int)).default_val
                        };
                    }
                    RELOPT_TYPE_REAL => {
                        *(itempos as *mut f64) = if (*opt).isset {
                            (*opt).__bindgen_anon_1.real_val
                        } else {
                            (*((*opt).gen_ as *mut relopt_real)).default_val
                        };
                    }
                    RELOPT_TYPE_ENUM => {
                        *(itempos as *mut c_int) = if (*opt).isset {
                            (*opt).__bindgen_anon_1.enum_val
                        } else {
                            (*((*opt).gen_ as *mut relopt_enum)).default_val
                        };
                    }
                    RELOPT_TYPE_STRING => {
                        optstring = (*opt).gen_ as *mut relopt_string;
                        if (*opt).isset {
                            string_val = (*opt).__bindgen_anon_1.string_val;
                        } else if !(*optstring).default_isnull {
                            string_val = (*optstring).default_val;
                        } else {
                            string_val = null_mut();
                        }

                        if let Some(fill_cb) = (*optstring).fill_cb {
                            let size: Size = fill_cb(
                                string_val,
                                (rdopts as *mut c_char).offset(offset as isize) as *mut c_void,
                            );

                            if size != 0 {
                                *(itempos as *mut c_int) = offset;
                                /* int += size_t: computed in size_t, converted to int */
                                offset = (offset as Size).wrapping_add(size) as c_int;
                            } else {
                                *(itempos as *mut c_int) = 0;
                            }
                        } else if string_val.is_null() {
                            *(itempos as *mut c_int) = 0;
                        } else {
                            strcpy((rdopts as *mut c_char).offset(offset as isize), string_val);
                            *(itempos as *mut c_int) = offset;
                            /* int += size_t: computed in size_t, converted to int */
                            offset = (offset as Size)
                                .wrapping_add(strlen(string_val).wrapping_add(1))
                                as c_int;
                        }
                    }
                    _ => {
                        elog!(
                            ERROR,
                            "unsupported reloption type %d",
                            (*(*opt).gen_).type_ as c_int
                        );
                    }
                }
                found = true;
                break;
            }
            j += 1;
        }
        if validate && !found {
            elog!(
                ERROR,
                "reloption \"%s\" not found in parse table",
                (*(*opt).gen_).name
            );
        }
        i += 1;
    }
    SET_VARSIZE(rdopts, offset as Size);
}

/*
 * Option parser for anything that uses StdRdOptions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn default_reloptions(
    reloptions: Datum,
    validate: bool,
    kind: relopt_kind,
) -> *mut bytea {
    /* static const in the C */
    static mut tab: [relopt_parse_elt; 26] = [
        relopt_parse_elt {
            optname: c"fillfactor".as_ptr(),
            opttype: RELOPT_TYPE_INT,
            offset: offset_of!(StdRdOptions, fillfactor) as c_int,
        },
        relopt_parse_elt {
            optname: c"autovacuum_enabled".as_ptr(),
            opttype: RELOPT_TYPE_BOOL,
            offset: (offset_of!(StdRdOptions, autovacuum) + offset_of!(AutoVacOpts, enabled))
                as c_int,
        },
        relopt_parse_elt {
            optname: c"autovacuum_parallel_workers".as_ptr(),
            opttype: RELOPT_TYPE_INT,
            offset: (offset_of!(StdRdOptions, autovacuum)
                + offset_of!(AutoVacOpts, autovacuum_parallel_workers))
                as c_int,
        },
        relopt_parse_elt {
            optname: c"autovacuum_vacuum_threshold".as_ptr(),
            opttype: RELOPT_TYPE_INT,
            offset: (offset_of!(StdRdOptions, autovacuum)
                + offset_of!(AutoVacOpts, vacuum_threshold)) as c_int,
        },
        relopt_parse_elt {
            optname: c"autovacuum_vacuum_max_threshold".as_ptr(),
            opttype: RELOPT_TYPE_INT,
            offset: (offset_of!(StdRdOptions, autovacuum)
                + offset_of!(AutoVacOpts, vacuum_max_threshold)) as c_int,
        },
        relopt_parse_elt {
            optname: c"autovacuum_vacuum_insert_threshold".as_ptr(),
            opttype: RELOPT_TYPE_INT,
            offset: (offset_of!(StdRdOptions, autovacuum)
                + offset_of!(AutoVacOpts, vacuum_ins_threshold)) as c_int,
        },
        relopt_parse_elt {
            optname: c"autovacuum_analyze_threshold".as_ptr(),
            opttype: RELOPT_TYPE_INT,
            offset: (offset_of!(StdRdOptions, autovacuum)
                + offset_of!(AutoVacOpts, analyze_threshold)) as c_int,
        },
        relopt_parse_elt {
            optname: c"autovacuum_vacuum_cost_limit".as_ptr(),
            opttype: RELOPT_TYPE_INT,
            offset: (offset_of!(StdRdOptions, autovacuum)
                + offset_of!(AutoVacOpts, vacuum_cost_limit)) as c_int,
        },
        relopt_parse_elt {
            optname: c"autovacuum_freeze_min_age".as_ptr(),
            opttype: RELOPT_TYPE_INT,
            offset: (offset_of!(StdRdOptions, autovacuum) + offset_of!(AutoVacOpts, freeze_min_age))
                as c_int,
        },
        relopt_parse_elt {
            optname: c"autovacuum_freeze_max_age".as_ptr(),
            opttype: RELOPT_TYPE_INT,
            offset: (offset_of!(StdRdOptions, autovacuum) + offset_of!(AutoVacOpts, freeze_max_age))
                as c_int,
        },
        relopt_parse_elt {
            optname: c"autovacuum_freeze_table_age".as_ptr(),
            opttype: RELOPT_TYPE_INT,
            offset: (offset_of!(StdRdOptions, autovacuum)
                + offset_of!(AutoVacOpts, freeze_table_age)) as c_int,
        },
        relopt_parse_elt {
            optname: c"autovacuum_multixact_freeze_min_age".as_ptr(),
            opttype: RELOPT_TYPE_INT,
            offset: (offset_of!(StdRdOptions, autovacuum)
                + offset_of!(AutoVacOpts, multixact_freeze_min_age)) as c_int,
        },
        relopt_parse_elt {
            optname: c"autovacuum_multixact_freeze_max_age".as_ptr(),
            opttype: RELOPT_TYPE_INT,
            offset: (offset_of!(StdRdOptions, autovacuum)
                + offset_of!(AutoVacOpts, multixact_freeze_max_age)) as c_int,
        },
        relopt_parse_elt {
            optname: c"autovacuum_multixact_freeze_table_age".as_ptr(),
            opttype: RELOPT_TYPE_INT,
            offset: (offset_of!(StdRdOptions, autovacuum)
                + offset_of!(AutoVacOpts, multixact_freeze_table_age)) as c_int,
        },
        relopt_parse_elt {
            optname: c"log_autovacuum_min_duration".as_ptr(),
            opttype: RELOPT_TYPE_INT,
            offset: (offset_of!(StdRdOptions, autovacuum)
                + offset_of!(AutoVacOpts, log_vacuum_min_duration)) as c_int,
        },
        relopt_parse_elt {
            optname: c"log_autoanalyze_min_duration".as_ptr(),
            opttype: RELOPT_TYPE_INT,
            offset: (offset_of!(StdRdOptions, autovacuum)
                + offset_of!(AutoVacOpts, log_analyze_min_duration)) as c_int,
        },
        relopt_parse_elt {
            optname: c"toast_tuple_target".as_ptr(),
            opttype: RELOPT_TYPE_INT,
            offset: offset_of!(StdRdOptions, toast_tuple_target) as c_int,
        },
        relopt_parse_elt {
            optname: c"autovacuum_vacuum_cost_delay".as_ptr(),
            opttype: RELOPT_TYPE_REAL,
            offset: (offset_of!(StdRdOptions, autovacuum)
                + offset_of!(AutoVacOpts, vacuum_cost_delay)) as c_int,
        },
        relopt_parse_elt {
            optname: c"autovacuum_vacuum_scale_factor".as_ptr(),
            opttype: RELOPT_TYPE_REAL,
            offset: (offset_of!(StdRdOptions, autovacuum)
                + offset_of!(AutoVacOpts, vacuum_scale_factor)) as c_int,
        },
        relopt_parse_elt {
            optname: c"autovacuum_vacuum_insert_scale_factor".as_ptr(),
            opttype: RELOPT_TYPE_REAL,
            offset: (offset_of!(StdRdOptions, autovacuum)
                + offset_of!(AutoVacOpts, vacuum_ins_scale_factor)) as c_int,
        },
        relopt_parse_elt {
            optname: c"autovacuum_analyze_scale_factor".as_ptr(),
            opttype: RELOPT_TYPE_REAL,
            offset: (offset_of!(StdRdOptions, autovacuum)
                + offset_of!(AutoVacOpts, analyze_scale_factor)) as c_int,
        },
        relopt_parse_elt {
            optname: c"user_catalog_table".as_ptr(),
            opttype: RELOPT_TYPE_BOOL,
            offset: offset_of!(StdRdOptions, user_catalog_table) as c_int,
        },
        relopt_parse_elt {
            optname: c"parallel_workers".as_ptr(),
            opttype: RELOPT_TYPE_INT,
            offset: offset_of!(StdRdOptions, parallel_workers) as c_int,
        },
        relopt_parse_elt {
            optname: c"vacuum_index_cleanup".as_ptr(),
            opttype: RELOPT_TYPE_ENUM,
            offset: offset_of!(StdRdOptions, vacuum_index_cleanup) as c_int,
        },
        relopt_parse_elt {
            optname: c"vacuum_truncate".as_ptr(),
            opttype: RELOPT_TYPE_TERNARY,
            offset: offset_of!(StdRdOptions, vacuum_truncate) as c_int,
        },
        relopt_parse_elt {
            optname: c"vacuum_max_eager_freeze_failure_rate".as_ptr(),
            opttype: RELOPT_TYPE_REAL,
            offset: offset_of!(StdRdOptions, vacuum_max_eager_freeze_failure_rate) as c_int,
        },
    ];

    build_reloptions(
        reloptions,
        validate,
        kind,
        size_of::<StdRdOptions>(),
        (&raw const tab).cast::<relopt_parse_elt>(),
        26, /* lengthof(tab) */
    ) as *mut bytea
}

/*
 * build_reloptions
 *
 * Parses "reloptions" provided by the caller, returning them in a
 * structure containing the parsed options.  The parsing is done with
 * the help of a parsing table describing the allowed options, defined
 * by "relopt_elems" of length "num_relopt_elems".
 *
 * "validate" must be true if reloptions value is freshly built by
 * transformRelOptions(), as opposed to being read from the catalog, in which
 * case the values contained in it must already be valid.
 *
 * NULL is returned if the passed-in options did not match any of the options
 * in the parsing table, unless validate is true in which case an error would
 * be reported.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn build_reloptions(
    reloptions: Datum,
    validate: bool,
    kind: relopt_kind,
    relopt_struct_size: Size,
    relopt_elems: *const relopt_parse_elt,
    num_relopt_elems: c_int,
) -> *mut c_void {
    let mut numoptions: c_int = 0;
    let options: *mut relopt_value;
    let rdopts: *mut c_void;

    /* parse options specific to given relation option kind */
    options = parseRelOptions(reloptions, validate, kind, &raw mut numoptions);
    Assert!(numoptions <= num_relopt_elems);

    /* if none set, we're done */
    if numoptions == 0 {
        Assert!(options.is_null());
        return null_mut();
    }

    /* allocate and fill the structure */
    rdopts = allocateReloptStruct(relopt_struct_size, options, numoptions);
    fillRelOptions(
        rdopts,
        relopt_struct_size,
        options,
        numoptions,
        validate,
        relopt_elems,
        num_relopt_elems,
    );

    pfree(options as *mut c_void);

    rdopts
}

/*
 * Parse local options, allocate a bytea struct that's of the specified
 * 'base_size' plus any extra space that's needed for string variables,
 * fill its option's fields located at the given offsets and return it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn build_local_reloptions(
    relopts: *mut local_relopts,
    options: Datum,
    validate: bool,
) -> *mut c_void {
    let noptions: c_int = list_length((*relopts).options);
    let elems: *mut relopt_parse_elt = palloc_array::<relopt_parse_elt>(noptions as Size);
    let vals: *mut relopt_value;
    let opts: *mut c_void;
    let mut i: c_int = 0;
    let mut lc: *mut ListCell;

    foreach!(lc, (*relopts).options, {
        let opt: *mut local_relopt = *lfirst(lc) as *mut local_relopt;

        (*elems.offset(i as isize)).optname = (*(*opt).option).name;
        (*elems.offset(i as isize)).opttype = (*(*opt).option).type_;
        (*elems.offset(i as isize)).offset = (*opt).offset;

        i += 1;
    });

    vals = parseLocalRelOptions(relopts, options, validate);
    opts = allocateReloptStruct((*relopts).relopt_struct_size, vals, noptions);
    fillRelOptions(
        opts,
        (*relopts).relopt_struct_size,
        vals,
        noptions,
        validate,
        elems,
        noptions,
    );

    if validate {
        foreach!(lc, (*relopts).validators, {
            /* ((relopts_validator) lfirst(lc)) (opts, vals, noptions); */
            transmute::<*mut c_void, relopts_validator>(*lfirst(lc)).unwrap_unchecked()(
                opts, vals, noptions,
            );
        });
    }

    if !elems.is_null() {
        pfree(elems as *mut c_void);
    }

    opts
}

/*
 * Option parser for partitioned tables
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn partitioned_table_reloptions(
    reloptions: Datum,
    validate: bool,
) -> *mut bytea {
    pg_func!(partitioned_table_reloptions);

    if validate && reloptions != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("cannot specify storage parameters for a partitioned table"),
            errhint!("Specify storage parameters for its leaf partitions instead.")
        );
    }
    null_mut()
}

/*
 * Option parser for views
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn view_reloptions(reloptions: Datum, validate: bool) -> *mut bytea {
    /* static const in the C */
    static mut tab: [relopt_parse_elt; 3] = [
        relopt_parse_elt {
            optname: c"security_barrier".as_ptr(),
            opttype: RELOPT_TYPE_BOOL,
            offset: offset_of!(ViewOptions, security_barrier) as c_int,
        },
        relopt_parse_elt {
            optname: c"security_invoker".as_ptr(),
            opttype: RELOPT_TYPE_BOOL,
            offset: offset_of!(ViewOptions, security_invoker) as c_int,
        },
        relopt_parse_elt {
            optname: c"check_option".as_ptr(),
            opttype: RELOPT_TYPE_ENUM,
            offset: offset_of!(ViewOptions, check_option) as c_int,
        },
    ];

    build_reloptions(
        reloptions,
        validate,
        RELOPT_KIND_VIEW,
        size_of::<ViewOptions>(),
        (&raw const tab).cast::<relopt_parse_elt>(),
        3, /* lengthof(tab) */
    ) as *mut bytea
}

/*
 * Parse options for heaps, views and toast tables.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_reloptions(
    relkind: c_char,
    reloptions: Datum,
    validate: bool,
) -> *mut bytea {
    let rdopts: *mut StdRdOptions;

    match relkind as u8 {
        RELKIND_TOASTVALUE => {
            rdopts =
                default_reloptions(reloptions, validate, RELOPT_KIND_TOAST) as *mut StdRdOptions;
            if !rdopts.is_null() {
                /* adjust default-only parameters for TOAST relations */
                (*rdopts).fillfactor = 100;
                (*rdopts).autovacuum.analyze_threshold = -1;
                (*rdopts).autovacuum.analyze_scale_factor = -1.0;
            }
            rdopts as *mut bytea
        }
        RELKIND_RELATION | RELKIND_MATVIEW => {
            default_reloptions(reloptions, validate, RELOPT_KIND_HEAP)
        }
        _ => {
            /* other relkinds are not supported */
            null_mut()
        }
    }
}

/*
 * Parse options for indexes.
 *
 *	amoptions	index AM's option parser function
 *	reloptions	options as text[] datum
 *	validate	error flag
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_reloptions(
    amoptions: amoptions_function,
    reloptions: Datum,
    validate: bool,
) -> *mut bytea {
    Assert!(amoptions.is_some());

    /* Assume function is strict */
    if DatumGetPointer(reloptions).is_null() {
        return null_mut();
    }

    amoptions.unwrap_unchecked()(reloptions, validate)
}

/*
 * Option parser for attribute reloptions
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn attribute_reloptions(mut reloptions: Datum, validate: bool) -> *mut bytea {
    /* static const in the C */
    static mut tab: [relopt_parse_elt; 2] = [
        relopt_parse_elt {
            optname: c"n_distinct".as_ptr(),
            opttype: RELOPT_TYPE_REAL,
            offset: offset_of!(AttributeOpts, n_distinct) as c_int,
        },
        relopt_parse_elt {
            optname: c"n_distinct_inherited".as_ptr(),
            opttype: RELOPT_TYPE_REAL,
            offset: offset_of!(AttributeOpts, n_distinct_inherited) as c_int,
        },
    ];

    /*
     * The reserved attribute version key is stored inside attoptions in the
     * back branches, but it is not a user-visible / settable option.  Strip
     * it before parsing so it is neither validated nor rejected as an
     * unrecognized option.
     */
    if !DatumGetPointer(reloptions).is_null() {
        reloptions = attoptions_set_version(reloptions, false, InvalidXLogRecPtr as XLogRecPtr);
    }

    build_reloptions(
        reloptions,
        validate,
        RELOPT_KIND_ATTRIBUTE,
        size_of::<AttributeOpts>(),
        (&raw const tab).cast::<relopt_parse_elt>(),
        2, /* lengthof(tab) */
    ) as *mut bytea
}

/*
 * Option parser for tablespace reloptions
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tablespace_reloptions(reloptions: Datum, validate: bool) -> *mut bytea {
    /* static const in the C */
    static mut tab: [relopt_parse_elt; 4] = [
        relopt_parse_elt {
            optname: c"random_page_cost".as_ptr(),
            opttype: RELOPT_TYPE_REAL,
            offset: offset_of!(TableSpaceOpts, random_page_cost) as c_int,
        },
        relopt_parse_elt {
            optname: c"seq_page_cost".as_ptr(),
            opttype: RELOPT_TYPE_REAL,
            offset: offset_of!(TableSpaceOpts, seq_page_cost) as c_int,
        },
        relopt_parse_elt {
            optname: c"effective_io_concurrency".as_ptr(),
            opttype: RELOPT_TYPE_INT,
            offset: offset_of!(TableSpaceOpts, effective_io_concurrency) as c_int,
        },
        relopt_parse_elt {
            optname: c"maintenance_io_concurrency".as_ptr(),
            opttype: RELOPT_TYPE_INT,
            offset: offset_of!(TableSpaceOpts, maintenance_io_concurrency) as c_int,
        },
    ];

    build_reloptions(
        reloptions,
        validate,
        RELOPT_KIND_TABLESPACE,
        size_of::<TableSpaceOpts>(),
        (&raw const tab).cast::<relopt_parse_elt>(),
        4, /* lengthof(tab) */
    ) as *mut bytea
}

/*
 * Determine the required LOCKMODE from an option list.
 *
 * Called from AlterTableGetLockLevel(), see that function
 * for a longer explanation of how this works.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterTableGetRelOptionsLockLevel(defList: *mut List) -> LOCKMODE {
    let mut lockmode: LOCKMODE = NoLock as LOCKMODE;
    let mut cell: *mut ListCell;

    if defList == NIL {
        return AccessExclusiveLock as LOCKMODE;
    }

    if need_initialization {
        initialize_reloptions();
    }

    foreach!(cell, defList, {
        let def: *mut DefElem = *lfirst(cell) as *mut DefElem;
        let mut i: c_int;

        i = 0;
        while !(*relOpts.offset(i as isize)).is_null() {
            if strncmp(
                (**relOpts.offset(i as isize)).name,
                (*def).defname,
                ((**relOpts.offset(i as isize)).namelen + 1) as usize,
            ) == 0
            {
                if lockmode < (**relOpts.offset(i as isize)).lockmode {
                    lockmode = (**relOpts.offset(i as isize)).lockmode;
                }
            }
            i += 1;
        }
    });

    lockmode
}
