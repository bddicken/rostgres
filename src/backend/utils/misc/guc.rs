/*--------------------------------------------------------------------
 * guc.rs
 *
 * Support for grand unified configuration scheme, including SET
 * command, configuration file, and command line options.
 *
 * This file contains the generic option processing infrastructure.
 * guc_funcs.c contains SQL-level functionality, including SET/SHOW
 * commands and various system-administration SQL functions.
 * guc_tables.c contains the arrays that define all the built-in
 * GUC variables.  Code that implements variable-specific behavior
 * is scattered around the system in check, assign, and show hooks.
 *
 * See src/backend/utils/misc/README for more information.
 *
 *
 * Copyright (c) 2000-2026, PostgreSQL Global Development Group
 * Written by Peter Eisentraut <peter_e@gmx.net>.
 *
 * IDENTIFICATION
 *	  src/backend/utils/misc/guc.rs
 *
 * Ported from guc.c.
 *
 *--------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, offset_of, size_of, size_of_val};
use core::ptr::{null, null_mut};

use pg_sys::libc::{
    ENOENT, ERANGE, INT_MAX, INT_MIN, fabs, isnan, isspace, memcpy, memset, rint, strchr, strcmp,
    strlen, strncmp, strtod, strtol,
};
use pg_sys::*;

pg_check_decl!(ProcessConfigFileInternal(_, _, _));
pg_check_decl!(guc_malloc(_, _));
pg_check_decl!(guc_realloc(_, _, _));
pg_check_decl!(guc_strdup(_, _));
pg_check_decl!(guc_free(_));
pg_check_decl!(get_guc_variables(_));
pg_check_decl!(build_guc_variables());
pg_check_decl!(find_option(_, _, _, _));
pg_check_decl!(guc_name_compare(_, _));
pg_check_decl!(convert_GUC_name_for_parameter_acl(_));
pg_check_decl!(check_GUC_name_for_parameter_acl(_));
pg_check_decl!(InitializeGUCOptions());
pg_check_decl!(SelectConfigFiles(_, _));
pg_check_decl!(ResetAllOptions());
pg_check_decl!(AtStart_GUC());
pg_check_decl!(NewGUCNestLevel());
pg_check_decl!(RestrictSearchPath());
pg_check_decl!(AtEOXact_GUC(_, _));
pg_check_decl!(BeginReportingGUCOptions());
pg_check_decl!(ReportChangedGUCOptions());
pg_check_decl!(get_config_unit_name(_));
pg_check_decl!(parse_int(_, _, _, _));
pg_check_decl!(parse_real(_, _, _, _));
pg_check_decl!(config_enum_lookup_by_value(_, _));
pg_check_decl!(config_enum_lookup_by_name(_, _, _));
pg_check_decl!(config_enum_get_options(_, _, _, _));
pg_check_decl!(set_config_option(_, _, _, _, _, _, _, _));
pg_check_decl!(set_config_option_ext(_, _, _, _, _, _, _, _, _));
pg_check_decl!(set_config_with_handle(_, _, _, _, _, _, _, _, _, _));
pg_check_decl!(get_config_handle(_));
pg_check_decl!(SetConfigOption(_, _, _, _));
pg_check_decl!(GetConfigOption(_, _, _));
pg_check_decl!(GetConfigOptionResetString(_));
pg_check_decl!(GetConfigOptionFlags(_, _));
pg_check_decl!(AlterSystemSetConfigFile(_));
pg_check_decl!(DefineCustomBoolVariable(_, _, _, _, _, _, _, _, _, _));
pg_check_decl!(DefineCustomIntVariable(_, _, _, _, _, _, _, _, _, _, _, _));
pg_check_decl!(DefineCustomRealVariable(_, _, _, _, _, _, _, _, _, _, _, _));
pg_check_decl!(DefineCustomStringVariable(_, _, _, _, _, _, _, _, _, _));
pg_check_decl!(DefineCustomEnumVariable(_, _, _, _, _, _, _, _, _, _, _));
pg_check_decl!(MarkGUCPrefixReserved(_));
pg_check_decl!(get_explain_guc_options(_));
pg_check_decl!(GetConfigOptionByName(_, _, _));
pg_check_decl!(ShowGUCOption(_, _));
pg_check_decl!(EstimateGUCStateSpace());
pg_check_decl!(SerializeGUCState(_, _));
pg_check_decl!(RestoreGUCState(_));
pg_check_decl!(ParseLongOption(_, _, _));
pg_check_decl!(TransformGUCArray(_, _, _));
pg_check_decl!(ProcessGUCArray(_, _, _, _));
pg_check_decl!(GUCArrayAdd(_, _, _));
pg_check_decl!(GUCArrayDelete(_, _));
pg_check_decl!(GUCArrayReset(_));
pg_check_decl!(GUC_check_errcode(_));
#[cfg(EXEC_BACKEND)]
pg_check_decl!(write_nondefault_variables(_));
#[cfg(EXEC_BACKEND)]
pg_check_decl!(read_nondefault_variables());

const CONFIG_FILENAME: &CStr = c"postgresql.conf";
const HBA_FILENAME: &CStr = c"pg_hba.conf";
const IDENT_FILENAME: &CStr = c"pg_ident.conf";
const HOSTS_FILENAME: &CStr = c"pg_hosts.conf";

#[cfg(EXEC_BACKEND)]
const CONFIG_EXEC_PARAMS: &CStr = c"global/config_exec_params";
#[cfg(EXEC_BACKEND)]
const CONFIG_EXEC_PARAMS_NEW: &CStr = c"global/config_exec_params.new";

/*
 * Precision with which REAL type guc values are to be printed for GUC
 * serialization.
 */
const REALTYPE_PRECISION: c_int = 17;

/*
 * Safe search path when executing code as the table owner, such as during
 * maintenance operations.
 */
const GUC_SAFE_SEARCH_PATH: &CStr = c"pg_catalog, pg_temp";

static mut GUC_check_errcode_value: c_int = 0;

static mut reserved_class_prefix: *mut List = NIL;

/* global variables for check hook support */
#[unsafe(no_mangle)]
pub static mut GUC_check_errmsg_string: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut GUC_check_errdetail_string: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut GUC_check_errhint_string: *mut c_char = null_mut();

/*
 * Unit conversion tables.
 *
 * There are two tables, one for memory units, and another for time units.
 * For each supported conversion from one unit to another, we have an entry
 * in the table.
 *
 * To keep things simple, and to avoid possible roundoff error,
 * conversions are never chained.  There needs to be a direct conversion
 * between all units (of the same type).
 *
 * The conversions for each base unit must be kept in order from greatest to
 * smallest human-friendly unit; convert_xxx_from_base_unit() rely on that.
 * (The order of the base-unit groups does not matter.)
 */
const MAX_UNIT_LEN: c_int = 3; /* length of longest recognized unit string */

#[repr(C)]
#[allow(non_camel_case_types)]
struct unit_conversion {
    unit: [c_char; MAX_UNIT_LEN as usize + 1], /* unit, as a string, like "kB" or
                                                * "min" */
    base_unit: c_int,     /* GUC_UNIT_XXX */
    multiplier: c_double, /* Factor for converting unit -> base_unit */
}

/* Layout as the C compiler gives it (sizeof/offsetof against the headers) */
const _: () = assert!(size_of::<unit_conversion>() == 16);
const _: () = assert!(offset_of!(unit_conversion, unit) == 0);
const _: () = assert!(offset_of!(unit_conversion, base_unit) == 4);
const _: () = assert!(offset_of!(unit_conversion, multiplier) == 8);

/*
 * A table row as the C's initializer writes it: the unit string with the
 * rest of the array zeroed, then base_unit and multiplier.  The end-of-table
 * marker {""} is all zeroes.
 */
const fn uc(unit: &[u8], base_unit: c_int, multiplier: c_double) -> unit_conversion {
    let mut u: [c_char; MAX_UNIT_LEN as usize + 1] = [0; MAX_UNIT_LEN as usize + 1];
    let mut i: usize = 0;

    while i < unit.len() {
        u[i] = unit[i] as c_char;
        i += 1;
    }
    unit_conversion {
        unit: u,
        base_unit,
        multiplier,
    }
}

/* Ensure that the constants in the tables don't overflow or underflow */
const _: () = assert!(
    !(BLCKSZ < 1024 || BLCKSZ > (1024 * 1024)),
    "BLCKSZ must be between 1KB and 1MB"
);
const _: () = assert!(
    !(XLOG_BLCKSZ < 1024 || XLOG_BLCKSZ > (1024 * 1024)),
    "XLOG_BLCKSZ must be between 1KB and 1MB"
);

const memory_units_hint: &CStr = /* gettext_noop */
    c"Valid units for this parameter are \"B\", \"kB\", \"MB\", \"GB\", and \"TB\".";

static memory_unit_conversion_table: [unit_conversion; 26] = [
    uc(b"TB", GUC_UNIT_BYTE, 1024.0 * 1024.0 * 1024.0 * 1024.0),
    uc(b"GB", GUC_UNIT_BYTE, 1024.0 * 1024.0 * 1024.0),
    uc(b"MB", GUC_UNIT_BYTE, 1024.0 * 1024.0),
    uc(b"kB", GUC_UNIT_BYTE, 1024.0),
    uc(b"B", GUC_UNIT_BYTE, 1.0),
    /* */
    uc(b"TB", GUC_UNIT_KB, 1024.0 * 1024.0 * 1024.0),
    uc(b"GB", GUC_UNIT_KB, 1024.0 * 1024.0),
    uc(b"MB", GUC_UNIT_KB, 1024.0),
    uc(b"kB", GUC_UNIT_KB, 1.0),
    uc(b"B", GUC_UNIT_KB, 1.0 / 1024.0),
    /* */
    uc(b"TB", GUC_UNIT_MB, 1024.0 * 1024.0),
    uc(b"GB", GUC_UNIT_MB, 1024.0),
    uc(b"MB", GUC_UNIT_MB, 1.0),
    uc(b"kB", GUC_UNIT_MB, 1.0 / 1024.0),
    uc(b"B", GUC_UNIT_MB, 1.0 / (1024.0 * 1024.0)),
    /* */
    uc(
        b"TB",
        GUC_UNIT_BLOCKS,
        (1024.0 * 1024.0 * 1024.0) / (BLCKSZ / 1024) as c_double,
    ),
    uc(
        b"GB",
        GUC_UNIT_BLOCKS,
        (1024.0 * 1024.0) / (BLCKSZ / 1024) as c_double,
    ),
    uc(b"MB", GUC_UNIT_BLOCKS, 1024.0 / (BLCKSZ / 1024) as c_double),
    uc(b"kB", GUC_UNIT_BLOCKS, 1.0 / (BLCKSZ / 1024) as c_double),
    uc(b"B", GUC_UNIT_BLOCKS, 1.0 / BLCKSZ as c_double),
    /* */
    uc(
        b"TB",
        GUC_UNIT_XBLOCKS,
        (1024.0 * 1024.0 * 1024.0) / (XLOG_BLCKSZ / 1024) as c_double,
    ),
    uc(
        b"GB",
        GUC_UNIT_XBLOCKS,
        (1024.0 * 1024.0) / (XLOG_BLCKSZ / 1024) as c_double,
    ),
    uc(
        b"MB",
        GUC_UNIT_XBLOCKS,
        1024.0 / (XLOG_BLCKSZ / 1024) as c_double,
    ),
    uc(
        b"kB",
        GUC_UNIT_XBLOCKS,
        1.0 / (XLOG_BLCKSZ / 1024) as c_double,
    ),
    uc(b"B", GUC_UNIT_XBLOCKS, 1.0 / XLOG_BLCKSZ as c_double),
    /* */
    uc(b"", 0, 0.0), /* end of table marker */
];

const time_units_hint: &CStr = /* gettext_noop */
    c"Valid units for this parameter are \"us\", \"ms\", \"s\", \"min\", \"h\", and \"d\".";

static time_unit_conversion_table: [unit_conversion; 19] = [
    uc(b"d", GUC_UNIT_MS, (1000 * 60 * 60 * 24) as c_double),
    uc(b"h", GUC_UNIT_MS, (1000 * 60 * 60) as c_double),
    uc(b"min", GUC_UNIT_MS, (1000 * 60) as c_double),
    uc(b"s", GUC_UNIT_MS, 1000 as c_double),
    uc(b"ms", GUC_UNIT_MS, 1 as c_double),
    uc(b"us", GUC_UNIT_MS, 1.0 / 1000 as c_double),
    /* */
    uc(b"d", GUC_UNIT_S, (60 * 60 * 24) as c_double),
    uc(b"h", GUC_UNIT_S, (60 * 60) as c_double),
    uc(b"min", GUC_UNIT_S, 60 as c_double),
    uc(b"s", GUC_UNIT_S, 1 as c_double),
    uc(b"ms", GUC_UNIT_S, 1.0 / 1000 as c_double),
    uc(b"us", GUC_UNIT_S, 1.0 / (1000 * 1000) as c_double),
    /* */
    uc(b"d", GUC_UNIT_MIN, (60 * 24) as c_double),
    uc(b"h", GUC_UNIT_MIN, 60 as c_double),
    uc(b"min", GUC_UNIT_MIN, 1 as c_double),
    uc(b"s", GUC_UNIT_MIN, 1.0 / 60 as c_double),
    uc(b"ms", GUC_UNIT_MIN, 1.0 / (1000 * 60) as c_double),
    uc(b"us", GUC_UNIT_MIN, 1.0 / (1000 * 1000 * 60) as c_double),
    /* */
    uc(b"", 0, 0.0), /* end of table marker */
];

/*
 * To allow continued support of obsolete names for GUC variables, we apply
 * the following mappings to any unrecognized name.  Note that an old name
 * should be mapped to a new one only if the new variable has very similar
 * semantics to the old.
 */
const map_old_guc_names: [*const c_char; 7] = [
    c"sort_mem".as_ptr(),
    c"work_mem".as_ptr(),
    c"vacuum_mem".as_ptr(),
    c"maintenance_work_mem".as_ptr(),
    c"ssl_ecdh_curve".as_ptr(),
    c"ssl_groups".as_ptr(),
    null(),
];

/* Memory context holding all GUC-related data */
static mut GUCMemoryContext: MemoryContext = null_mut();

/*
 * We use a dynahash table to look up GUCs by name, or to iterate through
 * all the GUCs.  The gucname field is redundant with gucvar->name, but
 * dynahash makes it too painful to not store the hash key separately.
 */
#[repr(C)]
struct GUCHashEntry {
    gucname: *const c_char,      /* hash key */
    gucvar: *mut config_generic, /* -> GUC's defining structure */
}

/* Layout as the C compiler gives it (sizeof/offsetof against the headers) */
const _: () = assert!(size_of::<GUCHashEntry>() == 16);
const _: () = assert!(offset_of!(GUCHashEntry, gucname) == 0);
const _: () = assert!(offset_of!(GUCHashEntry, gucvar) == 8);

static mut guc_hashtab: *mut HTAB = null_mut(); /* entries are GUCHashEntrys */

/*
 * In addition to the hash table, variables having certain properties are
 * linked into these lists, so that we can find them without scanning the
 * whole hash table.  In most applications, only a small fraction of the
 * GUCs appear in these lists at any given time.  The usage of the stack
 * and report lists is stylized enough that they can be slists, but the
 * nondef list has to be a dlist to avoid O(N) deletes in common cases.
 */
static mut guc_nondef_list: dlist_head = dlist_head {
    head: dlist_node {
        prev: null_mut(),
        next: null_mut(),
    },
}; /* list of variables that have source
 * different from PGC_S_DEFAULT */
static mut guc_stack_list: slist_head = slist_head {
    head: slist_node { next: null_mut() },
}; /* list of variables that have non-NULL
 * stack */
static mut guc_report_list: slist_head = slist_head {
    head: slist_node { next: null_mut() },
}; /* list of variables that have the
 * GUC_NEEDS_REPORT bit set in status */

static mut reporting_enabled: bool = false; /* true to enable GUC_REPORT */

static mut GUCNestLevel: c_int = 0; /* 1 when in main transaction */

/* (the C's prototypes of the static functions: not needed in Rust) */

/*
 * This function handles both actual config file (re)loads and execution of
 * show_all_file_settings() (i.e., the pg_file_settings view).  In the latter
 * case we don't apply any of the settings, but we make all the usual validity
 * checks, and we return the ConfigVariable list so that it can be printed out
 * by show_all_file_settings().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcessConfigFileInternal(
    context: GucContext,
    applySettings: bool,
    elevel: c_int,
) -> *mut ConfigVariable {
    pg_func!(ProcessConfigFileInternal);
    let mut error: bool = false;
    let mut applying: bool = false;
    let mut ConfFileWithError: *const c_char;
    let mut head: *mut ConfigVariable;
    let mut tail: *mut ConfigVariable;
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut hentry: *mut GUCHashEntry;

    /* Parse the main config file into a list of option names and values */
    ConfFileWithError = ConfigFileName;
    tail = null_mut();
    head = tail;

    'bail_out: {
        if !ParseConfigFile(
            ConfigFileName,
            true,
            null(),
            0,
            CONF_FILE_START_DEPTH,
            elevel,
            &raw mut head,
            &raw mut tail,
        ) {
            /* Syntax error(s) detected in the file, so bail out */
            error = true;
            break 'bail_out;
        }

        /*
         * Parse the PG_AUTOCONF_FILENAME file, if present, after the main file to
         * replace any parameters set by ALTER SYSTEM command.  Because this file
         * is in the data directory, we can't read it until the DataDir has been
         * set.
         */
        if !DataDir.is_null() {
            if !ParseConfigFile(
                PG_AUTOCONF_FILENAME.as_ptr(),
                false,
                null(),
                0,
                CONF_FILE_START_DEPTH,
                elevel,
                &raw mut head,
                &raw mut tail,
            ) {
                /* Syntax error(s) detected in the file, so bail out */
                error = true;
                ConfFileWithError = PG_AUTOCONF_FILENAME.as_ptr();
                break 'bail_out;
            }
        } else {
            /*
             * If DataDir is not set, the PG_AUTOCONF_FILENAME file cannot be
             * read.  In this case, we don't want to accept any settings but
             * data_directory from postgresql.conf, because they might be
             * overwritten with settings in the PG_AUTOCONF_FILENAME file which
             * will be read later. OTOH, since data_directory isn't allowed in the
             * PG_AUTOCONF_FILENAME file, it will never be overwritten later.
             */
            let mut newlist: *mut ConfigVariable = null_mut();

            /*
             * Prune all items except the last "data_directory" from the list.
             */
            let mut item: *mut ConfigVariable = head;
            while !item.is_null() {
                if !(*item).ignore && strcmp((*item).name, c"data_directory".as_ptr()) == 0 {
                    newlist = item;
                }
                item = (*item).next;
            }

            if !newlist.is_null() {
                (*newlist).next = null_mut();
            }
            tail = newlist;
            head = tail;

            /*
             * Quick exit if data_directory is not present in file.
             *
             * We need not do any further processing, in particular we don't set
             * PgReloadTime; that will be set soon by subsequent full loading of
             * the config file.
             */
            if head.is_null() {
                break 'bail_out;
            }
        }

        /*
         * Mark all extant GUC variables as not present in the config file. We
         * need this so that we can tell below which ones have been removed from
         * the file since we last processed it.
         */
        hash_seq_init(status.as_mut_ptr(), guc_hashtab);
        loop {
            hentry = hash_seq_search(status.as_mut_ptr()) as *mut GUCHashEntry;
            if hentry.is_null() {
                break;
            }
            let gconf: *mut config_generic = (*hentry).gucvar;

            (*gconf).status &= !GUC_IS_IN_FILE;
        }

        /*
         * Check if all the supplied option names are valid, as an additional
         * quasi-syntactic check on the validity of the config file.  It is
         * important that the postmaster and all backends agree on the results of
         * this phase, else we will have strange inconsistencies about which
         * processes accept a config file update and which don't.  Hence, unknown
         * custom variable names have to be accepted without complaint.  For the
         * same reason, we don't attempt to validate the options' values here.
         *
         * In addition, the GUC_IS_IN_FILE flag is set on each existing GUC
         * variable mentioned in the file; and we detect duplicate entries in the
         * file and mark the earlier occurrences as ignorable.
         */
        let mut item: *mut ConfigVariable = head;
        while !item.is_null() {
            let record: *mut config_generic;

            /* Ignore anything already marked as ignorable */
            if (*item).ignore {
                item = (*item).next;
                continue;
            }

            /*
             * Try to find the variable; but do not create a custom placeholder if
             * it's not there already.
             */
            record = find_option((*item).name, false, true, elevel);

            if !record.is_null() {
                /* If it's already marked, then this is a duplicate entry */
                if ((*record).status & GUC_IS_IN_FILE) != 0 {
                    /*
                     * Mark the earlier occurrence(s) as dead/ignorable.  We could
                     * avoid the O(N^2) behavior here with some additional state,
                     * but it seems unlikely to be worth the trouble.
                     */
                    let mut pitem: *mut ConfigVariable = head;
                    while pitem != item {
                        if !(*pitem).ignore && strcmp((*pitem).name, (*item).name) == 0 {
                            (*pitem).ignore = true;
                        }
                        pitem = (*pitem).next;
                    }
                }
                /* Now mark it as present in file */
                (*record).status |= GUC_IS_IN_FILE;
            } else if !valid_custom_variable_name((*item).name) {
                /* Invalid non-custom variable, so complain */
                ereport!(
                    elevel,
                    errcode(ERRCODE_UNDEFINED_OBJECT),
                    errmsg!(
                        "unrecognized configuration parameter \"%s\" in file \"%s\" line %d",
                        (*item).name,
                        (*item).filename,
                        (*item).sourceline
                    )
                );
                (*item).errmsg = pstrdup(c"unrecognized configuration parameter".as_ptr());
                error = true;
                ConfFileWithError = (*item).filename;
            }
            item = (*item).next;
        }

        /*
         * If we've detected any errors so far, we don't want to risk applying any
         * changes.
         */
        if error {
            break 'bail_out;
        }

        /* Otherwise, set flag that we're beginning to apply changes */
        applying = true;

        /*
         * Check for variables having been removed from the config file, and
         * revert their reset values (and perhaps also effective values) to the
         * boot-time defaults.  If such a variable can't be changed after startup,
         * report that and continue.
         */
        hash_seq_init(status.as_mut_ptr(), guc_hashtab);
        loop {
            hentry = hash_seq_search(status.as_mut_ptr()) as *mut GUCHashEntry;
            if hentry.is_null() {
                break;
            }
            let gconf: *mut config_generic = (*hentry).gucvar;

            if (*gconf).reset_source != PGC_S_FILE || ((*gconf).status & GUC_IS_IN_FILE) != 0 {
                continue;
            }
            if (*gconf).context < PGC_SIGHUP {
                /* The removal can't be effective without a restart */
                (*gconf).status |= GUC_PENDING_RESTART;
                ereport!(
                    elevel,
                    errcode(ERRCODE_CANT_CHANGE_RUNTIME_PARAM),
                    errmsg!(
                        "parameter \"%s\" cannot be changed without restarting the server",
                        (*gconf).name
                    )
                );
                record_config_file_error(
                    psprintf!(
                        "parameter \"%s\" cannot be changed without restarting the server",
                        (*gconf).name
                    ),
                    null(),
                    0,
                    &raw mut head,
                    &raw mut tail,
                );
                error = true;
                continue;
            }

            /* No more to do if we're just doing show_all_file_settings() */
            if !applySettings {
                continue;
            }

            /*
             * Reset any "file" sources to "default", else set_config_option will
             * not override those settings.
             */
            if (*gconf).reset_source == PGC_S_FILE {
                (*gconf).reset_source = PGC_S_DEFAULT;
            }
            if (*gconf).source == PGC_S_FILE {
                set_guc_source(gconf, PGC_S_DEFAULT);
            }
            let mut stack: *mut GucStack = (*gconf).stack;
            while !stack.is_null() {
                if (*stack).source == PGC_S_FILE {
                    (*stack).source = PGC_S_DEFAULT;
                }
                stack = (*stack).prev;
            }

            /* Now we can re-apply the wired-in default (i.e., the boot_val) */
            if set_config_option(
                (*gconf).name,
                null(),
                context,
                PGC_S_DEFAULT,
                GUC_ACTION_SET,
                true,
                0,
                false,
            ) > 0
            {
                /* Log the change if appropriate */
                if context == PGC_SIGHUP {
                    ereport!(
                        elevel,
                        errmsg!(
                            "parameter \"%s\" removed from configuration file, reset to default",
                            (*gconf).name
                        )
                    );
                }
            }
        }

        /*
         * Restore any variables determined by environment variables or
         * dynamically-computed defaults.  This is a no-op except in the case
         * where one of these had been in the config file and is now removed.
         *
         * In particular, we *must not* do this during the postmaster's initial
         * loading of the file, since the timezone functions in particular should
         * be run only after initialization is complete.
         *
         * XXX this is an unmaintainable crock, because we have to know how to set
         * (or at least what to call to set) every non-PGC_INTERNAL variable that
         * could potentially have PGC_S_DYNAMIC_DEFAULT or PGC_S_ENV_VAR source.
         */
        if context == PGC_SIGHUP && applySettings {
            InitializeGUCOptionsFromEnvironment();
            pg_timezone_abbrev_initialize();
            /* this selects SQL_ASCII in processes not connected to a database */
            SetConfigOption(
                c"client_encoding".as_ptr(),
                GetDatabaseEncodingName(),
                PGC_BACKEND,
                PGC_S_DYNAMIC_DEFAULT,
            );
        }

        /*
         * Now apply the values from the config file.
         */
        let mut item: *mut ConfigVariable = head;
        while !item.is_null() {
            let mut pre_value: *mut c_char = null_mut();
            let scres: c_int;

            /* Ignore anything marked as ignorable */
            if (*item).ignore {
                item = (*item).next;
                continue;
            }

            /* In SIGHUP cases in the postmaster, we want to report changes */
            if context == PGC_SIGHUP && applySettings && !IsUnderPostmaster {
                let mut preval: *const c_char = GetConfigOption((*item).name, true, false);

                /* If option doesn't exist yet or is NULL, treat as empty string */
                if preval.is_null() {
                    preval = c"".as_ptr();
                }
                /* must dup, else might have dangling pointer below */
                pre_value = pstrdup(preval);
            }

            scres = set_config_option(
                (*item).name,
                (*item).value,
                context,
                PGC_S_FILE,
                GUC_ACTION_SET,
                applySettings,
                0,
                false,
            );
            if scres > 0 {
                /* variable was updated, so log the change if appropriate */
                if !pre_value.is_null() {
                    let mut post_value: *const c_char = GetConfigOption((*item).name, true, false);

                    if post_value.is_null() {
                        post_value = c"".as_ptr();
                    }
                    if strcmp(pre_value, post_value) != 0 {
                        ereport!(
                            elevel,
                            errmsg!(
                                "parameter \"%s\" changed to \"%s\"",
                                (*item).name,
                                (*item).value
                            )
                        );
                    }
                }
                (*item).applied = true;
            } else if scres == 0 {
                error = true;
                (*item).errmsg = pstrdup(c"setting could not be applied".as_ptr());
                ConfFileWithError = (*item).filename;
            } else {
                /* no error, but variable's active value was not changed */
                (*item).applied = true;
            }

            /*
             * We should update source location unless there was an error, since
             * even if the active value didn't change, the reset value might have.
             * (In the postmaster, there won't be a difference, but it does matter
             * in backends.)
             */
            if scres != 0 && applySettings {
                set_config_sourcefile((*item).name, (*item).filename, (*item).sourceline);
            }

            if !pre_value.is_null() {
                pfree(pre_value as *mut c_void);
            }
            item = (*item).next;
        }

        /* Remember when we last successfully loaded the config file. */
        if applySettings {
            PgReloadTime = GetCurrentTimestamp();
        }
    }

    /* bail_out: */
    if error && applySettings {
        /* During postmaster startup, any error is fatal */
        if context == PGC_POSTMASTER {
            ereport!(
                ERROR,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!(
                    "configuration file \"%s\" contains errors",
                    ConfFileWithError
                )
            );
        } else if applying {
            ereport!(
                elevel,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!(
                    "configuration file \"%s\" contains errors; unaffected changes were applied",
                    ConfFileWithError
                )
            );
        } else {
            ereport!(
                elevel,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!(
                    "configuration file \"%s\" contains errors; no changes were applied",
                    ConfFileWithError
                )
            );
        }
    }

    /* Successful or otherwise, return the collected data list */
    head
}

/*
 * Some infrastructure for GUC-related memory allocation
 *
 * These functions are generally modeled on libc's malloc/realloc/etc,
 * but any OOM issue is reported at the specified elevel.
 * (Thus, control returns only if that's less than ERROR.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn guc_malloc(elevel: c_int, size: usize) -> *mut c_void {
    pg_func!(guc_malloc);
    let data: *mut c_void;

    data = MemoryContextAllocExtended(GUCMemoryContext, size, MCXT_ALLOC_NO_OOM);
    if unlikely(data.is_null()) {
        ereport!(
            elevel,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of memory")
        );
    }
    data
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn guc_realloc(elevel: c_int, old: *mut c_void, size: usize) -> *mut c_void {
    pg_func!(guc_realloc);
    let data: *mut c_void;

    if !old.is_null() {
        /* This is to help catch old code that malloc's GUC data. */
        Assert!(GetMemoryChunkContext(old) == GUCMemoryContext);
        data = repalloc_extended(old, size, MCXT_ALLOC_NO_OOM);
    } else {
        /* Like realloc(3), but not like repalloc(), we allow old == NULL. */
        data = MemoryContextAllocExtended(GUCMemoryContext, size, MCXT_ALLOC_NO_OOM);
    }
    if unlikely(data.is_null()) {
        ereport!(
            elevel,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of memory")
        );
    }
    data
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn guc_strdup(elevel: c_int, src: *const c_char) -> *mut c_char {
    let data: *mut c_char;
    let len: usize = strlen(src) + 1;

    data = guc_malloc(elevel, len) as *mut c_char;
    if likely(!data.is_null()) {
        memcpy(data as *mut c_void, src as *const c_void, len);
    }
    data
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn guc_free(ptr: *mut c_void) {
    /*
     * Historically, GUC-related code has relied heavily on the ability to do
     * free(NULL), so we allow that here even though pfree() doesn't.
     */
    if !ptr.is_null() {
        /* This is to help catch old code that malloc's GUC data. */
        Assert!(GetMemoryChunkContext(ptr) == GUCMemoryContext);
        pfree(ptr);
    }
}

/*
 * Detect whether strval is referenced anywhere in a GUC string item
 */
unsafe fn string_field_used(conf: *mut config_generic, strval: *mut c_char) -> bool {
    if strval == *((*conf).__bindgen_anon_1._string.variable)
        || strval == (*conf).__bindgen_anon_1._string.reset_val
        || core::ptr::eq(strval, (*conf).__bindgen_anon_1._string.boot_val)
    {
        return true;
    }
    let mut stack: *mut GucStack = (*conf).stack;
    while !stack.is_null() {
        if strval == (*stack).prior.val.stringval || strval == (*stack).masked.val.stringval {
            return true;
        }
        stack = (*stack).prev;
    }
    false
}

/*
 * Support for assigning to a field of a string GUC item.  Free the prior
 * value if it's not referenced anywhere else in the item (including stacked
 * states).
 */
unsafe fn set_string_field(
    conf: *mut config_generic,
    field: *mut *mut c_char,
    newval: *mut c_char,
) {
    let oldval: *mut c_char = *field;

    /* Do the assignment */
    *field = newval;

    /* Free old value if it's not NULL and isn't referenced anymore */
    if !oldval.is_null() && !string_field_used(conf, oldval) {
        guc_free(oldval as *mut c_void);
    }
}

/*
 * Detect whether an "extra" struct is referenced anywhere in a GUC item
 */
unsafe fn extra_field_used(gconf: *mut config_generic, extra: *mut c_void) -> bool {
    if extra == (*gconf).extra {
        return true;
    }
    if extra == (*gconf).reset_extra {
        return true;
    }
    let mut stack: *mut GucStack = (*gconf).stack;
    while !stack.is_null() {
        if extra == (*stack).prior.extra || extra == (*stack).masked.extra {
            return true;
        }
        stack = (*stack).prev;
    }

    false
}

/*
 * Support for assigning to an "extra" field of a GUC item.  Free the prior
 * value if it's not referenced anywhere else in the item (including stacked
 * states).
 */
unsafe fn set_extra_field(
    gconf: *mut config_generic,
    field: *mut *mut c_void,
    newval: *mut c_void,
) {
    let oldval: *mut c_void = *field;

    /* Do the assignment */
    *field = newval;

    /* Free old value if it's not NULL and isn't referenced anymore */
    if !oldval.is_null() && !extra_field_used(gconf, oldval) {
        guc_free(oldval);
    }
}

/*
 * Support for copying a variable's active value into a stack entry.
 * The "extra" field associated with the active value is copied, too.
 *
 * NB: be sure stringval and extra fields of a new stack entry are
 * initialized to NULL before this is used, else we'll try to guc_free() them.
 */
unsafe fn set_stack_value(gconf: *mut config_generic, val: *mut config_var_value) {
    match (*gconf).vartype {
        PGC_BOOL => {
            (*val).val.boolval = *(*gconf).__bindgen_anon_1._bool.variable;
        }
        PGC_INT => {
            (*val).val.intval = *(*gconf).__bindgen_anon_1._int.variable;
        }
        PGC_REAL => {
            (*val).val.realval = *(*gconf).__bindgen_anon_1._real.variable;
        }
        PGC_STRING => {
            set_string_field(
                gconf,
                &raw mut (*val).val.stringval,
                *(*gconf).__bindgen_anon_1._string.variable,
            );
        }
        PGC_ENUM => {
            (*val).val.enumval = *(*gconf).__bindgen_anon_1._enum.variable;
        }
        _ => {}
    }
    set_extra_field(gconf, &raw mut (*val).extra, (*gconf).extra);
}

/*
 * Support for discarding a no-longer-needed value in a stack entry.
 * The "extra" field associated with the stack entry is cleared, too.
 */
unsafe fn discard_stack_value(gconf: *mut config_generic, val: *mut config_var_value) {
    match (*gconf).vartype {
        PGC_BOOL | PGC_INT | PGC_REAL | PGC_ENUM => { /* no need to do anything */ }
        PGC_STRING => {
            set_string_field(gconf, &raw mut (*val).val.stringval, null_mut());
        }
        _ => {}
    }
    set_extra_field(gconf, &raw mut (*val).extra, null_mut());
}

/*
 * Fetch a palloc'd, sorted array of GUC struct pointers
 *
 * The array length is returned into *num_vars.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_guc_variables(num_vars: *mut c_int) -> *mut *mut config_generic {
    let result: *mut *mut config_generic;
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut hentry: *mut GUCHashEntry;
    let mut i: c_int;

    *num_vars = hash_get_num_entries(guc_hashtab) as c_int;
    result = palloc_array::<*mut config_generic>(*num_vars as Size);

    /* Extract pointers from the hash table */
    i = 0;
    hash_seq_init(status.as_mut_ptr(), guc_hashtab);
    loop {
        hentry = hash_seq_search(status.as_mut_ptr()) as *mut GUCHashEntry;
        if hentry.is_null() {
            break;
        }
        *result.offset(i as isize) = (*hentry).gucvar;
        i += 1;
    }
    Assert!(i == *num_vars);

    /* Sort by name */
    qsort(
        result,
        *num_vars as usize,
        size_of::<*mut config_generic>(),
        guc_var_compare,
    );

    result
}

/*
 * Build the GUC hash table.  This is split out so that help_config.c can
 * extract all the variables without running all of InitializeGUCOptions.
 * It's not meant for use anyplace else.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn build_guc_variables() {
    let size_vars: c_int;
    let mut num_vars: c_int = 0;
    let mut hash_ctl = MaybeUninit::<HASHCTL>::uninit();
    let mut hentry: *mut GUCHashEntry;
    let mut found: bool = false;

    /*
     * Create the memory context that will hold all GUC-related data.
     */
    Assert!(GUCMemoryContext.is_null());
    GUCMemoryContext = AllocSetContextCreate(
        TopMemoryContext,
        c"GUCMemoryContext",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    /*
     * Count all the built-in variables.
     */
    let mut i: c_int = 0;
    while !(*(&raw mut ConfigureNames as *mut config_generic).offset(i as isize))
        .name
        .is_null()
    {
        num_vars += 1;
        i += 1;
    }

    /*
     * Create hash table with 20% slack
     */
    size_vars = num_vars + num_vars / 4;

    (*hash_ctl.as_mut_ptr()).keysize = size_of::<*mut c_char>();
    (*hash_ctl.as_mut_ptr()).entrysize = size_of::<GUCHashEntry>();
    (*hash_ctl.as_mut_ptr()).hash = Some(guc_name_hash);
    (*hash_ctl.as_mut_ptr()).match_ = Some(guc_name_match);
    (*hash_ctl.as_mut_ptr()).hcxt = GUCMemoryContext;
    guc_hashtab = hash_create(
        c"GUC hash table".as_ptr(),
        size_vars as c_long,
        hash_ctl.as_ptr(),
        HASH_ELEM | HASH_FUNCTION | HASH_COMPARE | HASH_CONTEXT,
    );

    let mut i: c_int = 0;
    while !(*(&raw mut ConfigureNames as *mut config_generic).offset(i as isize))
        .name
        .is_null()
    {
        let gucvar: *mut config_generic =
            (&raw mut ConfigureNames as *mut config_generic).offset(i as isize);

        hentry = hash_search(
            guc_hashtab,
            &raw const (*gucvar).name as *const c_void,
            HASH_ENTER,
            &raw mut found,
        ) as *mut GUCHashEntry;
        Assert!(!found);
        (*hentry).gucvar = gucvar;
        i += 1;
    }

    Assert!(num_vars as int64 == hash_get_num_entries(guc_hashtab));
}

/*
 * Add a new GUC variable to the hash of known variables. The
 * hash is expanded if needed.
 */
unsafe fn add_guc_variable(var: *mut config_generic, elevel: c_int) -> bool {
    pg_func!(add_guc_variable);
    let hentry: *mut GUCHashEntry;
    let mut found: bool = false;

    hentry = hash_search(
        guc_hashtab,
        &raw const (*var).name as *const c_void,
        HASH_ENTER_NULL,
        &raw mut found,
    ) as *mut GUCHashEntry;
    if unlikely(hentry.is_null()) {
        ereport!(
            elevel,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of memory")
        );
        return false; /* out of memory */
    }
    Assert!(!found);
    (*hentry).gucvar = var;
    true
}

/*
 * Decide whether a proposed custom variable name is allowed.
 *
 * It must be two or more identifiers separated by dots, where the rules
 * for what is an identifier agree with scan.l.  (If you change this rule,
 * adjust the errdetail in assignable_custom_variable_name().)
 */
unsafe fn valid_custom_variable_name(name: *const c_char) -> bool {
    let mut saw_sep: bool = false;
    let mut name_start: bool = true;

    let mut p: *const c_char = name;
    while *p != 0 {
        if *p == GUC_QUALIFIER_SEPARATOR as c_char {
            if name_start {
                return false; /* empty name component */
            }
            saw_sep = true;
            name_start = true;
        } else if !strchr(
            c"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz_".as_ptr(),
            *p as c_int,
        )
        .is_null()
            || IS_HIGHBIT_SET(*p) != 0
        {
            /* okay as first or non-first character */
            name_start = false;
        } else if !name_start && !strchr(c"0123456789$".as_ptr(), *p as c_int).is_null() {
            /* okay as non-first character */
        } else {
            return false;
        }
        p = p.add(1);
    }
    if name_start {
        return false; /* empty name component */
    }
    /* OK if we found at least one separator */
    saw_sep
}

/*
 * Decide whether an unrecognized variable name is allowed to be SET.
 *
 * It must pass the syntactic rules of valid_custom_variable_name(),
 * and it must not be in any namespace already reserved by an extension.
 * (We make this separate from valid_custom_variable_name() because we don't
 * apply the reserved-namespace test when reading configuration files.)
 *
 * If valid, return true.  Otherwise, return false if skip_errors is true,
 * else throw a suitable error at the specified elevel (and return false
 * if that's less than ERROR).
 */
unsafe fn assignable_custom_variable_name(
    name: *const c_char,
    skip_errors: bool,
    elevel: c_int,
) -> bool {
    pg_func!(assignable_custom_variable_name);
    /* If there's no separator, it can't be a custom variable */
    let sep: *const c_char = strchr(name, GUC_QUALIFIER_SEPARATOR as c_int);

    if !sep.is_null() {
        let classLen: usize = sep.offset_from(name) as usize;
        let mut lc: *mut ListCell;

        /* The name must be syntactically acceptable ... */
        if !valid_custom_variable_name(name) {
            if !skip_errors {
                ereport!(
                    elevel,
                    errcode(ERRCODE_INVALID_NAME),
                    errmsg!("invalid configuration parameter name \"%s\"", name),
                    errdetail!(
                        "Custom parameter names must be two or more simple identifiers separated by dots."
                    )
                );
            }
            return false;
        }
        /* ... and it must not match any previously-reserved prefix */
        foreach!(lc, reserved_class_prefix, {
            let rcprefix: *const c_char = *lfirst(lc) as *const c_char;

            if strlen(rcprefix) == classLen && strncmp(name, rcprefix, classLen) == 0 {
                if !skip_errors {
                    ereport!(
                        elevel,
                        errcode(ERRCODE_INVALID_NAME),
                        errmsg!("invalid configuration parameter name \"%s\"", name),
                        errdetail!("\"%s\" is a reserved prefix.", rcprefix)
                    );
                }
                return false;
            }
        });
        /* OK to create it */
        return true;
    }

    /* Unrecognized single-part name */
    if !skip_errors {
        ereport!(
            elevel,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("unrecognized configuration parameter \"%s\"", name)
        );
    }
    false
}

/*
 * Create and add a placeholder variable for a custom variable name.
 */
unsafe fn add_placeholder_variable(name: *const c_char, elevel: c_int) -> *mut config_generic {
    let sz: usize = size_of::<config_generic>() + size_of::<*mut c_char>();
    let var: *mut config_generic;

    var = guc_malloc(elevel, sz) as *mut config_generic;
    if var.is_null() {
        return null_mut();
    }
    memset(var as *mut c_void, 0, sz);

    (*var).name = guc_strdup(elevel, name);
    if (*var).name.is_null() {
        guc_free(var as *mut c_void);
        return null_mut();
    }

    (*var).context = PGC_USERSET;
    (*var).group = CUSTOM_OPTIONS;
    (*var).short_desc = c"GUC placeholder variable".as_ptr();
    (*var).flags = GUC_NO_SHOW_ALL | GUC_NOT_IN_SAMPLE | GUC_CUSTOM_PLACEHOLDER;
    (*var).vartype = PGC_STRING;

    /*
     * The char* is allocated at the end of the struct since we have no
     * 'static' place to point to.  Note that the current value, as well as
     * the boot and reset values, start out NULL.
     */
    (*var).__bindgen_anon_1._string.variable = var.add(1) as *mut *mut c_char;

    if !add_guc_variable(var, elevel) {
        guc_free((*var).name as *mut c_char as *mut c_void);
        guc_free(var as *mut c_void);
        return null_mut();
    }

    var
}

/*
 * Look up option "name".  If it exists, return a pointer to its record.
 * Otherwise, if create_placeholders is true and name is a valid-looking
 * custom variable name, we'll create and return a placeholder record.
 * Otherwise, if skip_errors is true, then we silently return NULL for
 * an unrecognized or invalid name.  Otherwise, the error is reported at
 * error level elevel (and we return NULL if that's less than ERROR).
 *
 * Note: internal errors, primarily out-of-memory, draw an elevel-level
 * report and NULL return regardless of skip_errors.  Hence, callers must
 * handle a NULL return whenever elevel < ERROR, but they should not need
 * to emit any additional error message.  (In practice, internal errors
 * can only happen when create_placeholders is true, so callers passing
 * false need not think terribly hard about this.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_option(
    name: *const c_char,
    create_placeholders: bool,
    skip_errors: bool,
    elevel: c_int,
) -> *mut config_generic {
    pg_func!(find_option);
    let hentry: *mut GUCHashEntry;

    Assert!(!name.is_null());

    /* Look it up using the hash table. */
    hentry = hash_search(
        guc_hashtab,
        &raw const name as *const c_void,
        HASH_FIND,
        null_mut(),
    ) as *mut GUCHashEntry;
    if !hentry.is_null() {
        return (*hentry).gucvar;
    }

    /*
     * See if the name is an obsolete name for a variable.  We assume that the
     * set of supported old names is short enough that a brute-force search is
     * the best way.
     */
    let mut i: usize = 0;
    while !map_old_guc_names[i].is_null() {
        if guc_name_compare(name, map_old_guc_names[i]) == 0 {
            return find_option(map_old_guc_names[i + 1], false, skip_errors, elevel);
        }
        i += 2;
    }

    if create_placeholders {
        /*
         * Check if the name is valid, and if so, add a placeholder.
         */
        if assignable_custom_variable_name(name, skip_errors, elevel) {
            return add_placeholder_variable(name, elevel);
        } else {
            return null_mut(); /* error message, if any, already emitted */
        }
    }

    /* Unknown name and we're not supposed to make a placeholder */
    if !skip_errors {
        ereport!(
            elevel,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("unrecognized configuration parameter \"%s\"", name)
        );
    }
    null_mut()
}

/*
 * comparator for qsorting an array of GUC pointers
 */
unsafe extern "C" fn guc_var_compare(a: *const c_void, b: *const c_void) -> c_int {
    let ca: *const config_generic = *(a as *const *const config_generic);
    let cb: *const config_generic = *(b as *const *const config_generic);

    guc_name_compare((*ca).name, (*cb).name)
}

/*
 * the bare comparison function for GUC names
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn guc_name_compare(
    mut namea: *const c_char,
    mut nameb: *const c_char,
) -> c_int {
    /*
     * The temptation to use strcasecmp() here must be resisted, because the
     * hash mapping has to remain stable across setlocale() calls. So, build
     * our own with a simple ASCII-only downcasing.
     */
    while *namea != 0 && *nameb != 0 {
        let mut cha: c_char = *namea;
        namea = namea.add(1);
        let mut chb: c_char = *nameb;
        nameb = nameb.add(1);

        if cha >= b'A' as c_char && cha <= b'Z' as c_char {
            cha = (cha as c_int + (b'a' as c_int - b'A' as c_int)) as c_char;
        }
        if chb >= b'A' as c_char && chb <= b'Z' as c_char {
            chb = (chb as c_int + (b'a' as c_int - b'A' as c_int)) as c_char;
        }
        if cha != chb {
            return cha as c_int - chb as c_int;
        }
    }
    if *namea != 0 {
        return 1; /* a is longer */
    }
    if *nameb != 0 {
        return -1; /* b is longer */
    }
    0
}

/*
 * Hash function that's compatible with guc_name_compare
 */
unsafe extern "C" fn guc_name_hash(key: *const c_void, _keysize: Size) -> uint32 {
    let mut result: uint32 = 0;
    let mut name: *const c_char = *(key as *const *const c_char);

    while *name != 0 {
        let mut ch: c_char = *name;
        name = name.add(1);

        /* Case-fold in the same way as guc_name_compare */
        if ch >= b'A' as c_char && ch <= b'Z' as c_char {
            ch = (ch as c_int + (b'a' as c_int - b'A' as c_int)) as c_char;
        }

        /* Merge into hash ... not very bright, but it needn't be */
        result = pg_rotate_left32(result, 5);
        result ^= ch as uint32;
    }
    result
}

/*
 * Dynahash match function to use in guc_hashtab
 */
unsafe extern "C" fn guc_name_match(
    key1: *const c_void,
    key2: *const c_void,
    _keysize: Size,
) -> c_int {
    let name1: *const c_char = *(key1 as *const *const c_char);
    let name2: *const c_char = *(key2 as *const *const c_char);

    guc_name_compare(name1, name2)
}

/*
 * Convert a GUC name to the form that should be used in pg_parameter_acl.
 *
 * We need to canonicalize entries since, for example, case should not be
 * significant.  In addition, we apply the map_old_guc_names[] mapping so that
 * any obsolete names will be converted when stored in a new PG version.
 * Note however that this function does not verify legality of the name.
 *
 * The result is a palloc'd string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn convert_GUC_name_for_parameter_acl(
    mut name: *const c_char,
) -> *mut c_char {
    let result: *mut c_char;

    /* Apply old-GUC-name mapping. */
    let mut i: usize = 0;
    while !map_old_guc_names[i].is_null() {
        if guc_name_compare(name, map_old_guc_names[i]) == 0 {
            name = map_old_guc_names[i + 1];
            break;
        }
        i += 2;
    }

    /* Apply case-folding that matches guc_name_compare(). */
    result = pstrdup(name);
    let mut ptr: *mut c_char = result;
    while *ptr != 0 {
        let mut ch: c_char = *ptr;

        if ch >= b'A' as c_char && ch <= b'Z' as c_char {
            ch = (ch as c_int + (b'a' as c_int - b'A' as c_int)) as c_char;
            *ptr = ch;
        }
        ptr = ptr.add(1);
    }

    result
}

/*
 * Check whether we should allow creation of a pg_parameter_acl entry
 * for the given name.  (This can be applied either before or after
 * canonicalizing it.)  Throws error if not.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_GUC_name_for_parameter_acl(name: *const c_char) {
    /* OK if the GUC exists. */
    if !find_option(name, false, true, DEBUG5).is_null() {
        return;
    }
    /* Otherwise, it'd better be a valid custom GUC name. */
    let _ = assignable_custom_variable_name(name, false, ERROR);
}

/*
 * Routine in charge of checking various states of a GUC.
 *
 * This performs two sanity checks.  First, it checks that the initial
 * value of a GUC is the same when declared and when loaded to prevent
 * anybody looking at the C declarations of these GUCs from being fooled by
 * mismatched values.  Second, it checks for incorrect flag combinations.
 *
 * The following validation rules apply for the values:
 * bool - can be false, otherwise must be same as the boot_val
 * int  - can be 0, otherwise must be same as the boot_val
 * real - can be 0.0, otherwise must be same as the boot_val
 * string - can be NULL, otherwise must be strcmp equal to the boot_val
 * enum - must be same as the boot_val
 *
 * The C defines this function only under #ifdef USE_ASSERT_CHECKING.  Its
 * only caller is an Assert, which Assert! compiles in every build and
 * evaluates only when ASSERT_CHECKING is true, so the function is defined in
 * every build.
 */
unsafe fn check_GUC_init(gconf: *const config_generic) -> bool {
    pg_func!(check_GUC_init);
    /* Checks on values */
    match (*gconf).vartype {
        PGC_BOOL => {
            let conf: *const config_bool = &raw const (*gconf).__bindgen_anon_1._bool;

            if *(*conf).variable && !(*conf).boot_val {
                elog!(
                    LOG,
                    "GUC (PGC_BOOL) %s, boot_val=%d, C-var=%d",
                    (*gconf).name,
                    (*conf).boot_val as c_int,
                    *(*conf).variable as c_int
                );
                return false;
            }
        }
        PGC_INT => {
            let conf: *const config_int = &raw const (*gconf).__bindgen_anon_1._int;

            if *(*conf).variable != 0 && *(*conf).variable != (*conf).boot_val {
                elog!(
                    LOG,
                    "GUC (PGC_INT) %s, boot_val=%d, C-var=%d",
                    (*gconf).name,
                    (*conf).boot_val,
                    *(*conf).variable
                );
                return false;
            }
        }
        PGC_REAL => {
            let conf: *const config_real = &raw const (*gconf).__bindgen_anon_1._real;

            if *(*conf).variable != 0.0 && *(*conf).variable != (*conf).boot_val {
                elog!(
                    LOG,
                    "GUC (PGC_REAL) %s, boot_val=%g, C-var=%g",
                    (*gconf).name,
                    (*conf).boot_val,
                    *(*conf).variable
                );
                return false;
            }
        }
        PGC_STRING => {
            let conf: *const config_string = &raw const (*gconf).__bindgen_anon_1._string;

            if !(*(*conf).variable).is_null()
                && ((*conf).boot_val.is_null() || strcmp(*(*conf).variable, (*conf).boot_val) != 0)
            {
                elog!(
                    LOG,
                    "GUC (PGC_STRING) %s, boot_val=%s, C-var=%s",
                    (*gconf).name,
                    if !(*conf).boot_val.is_null() {
                        (*conf).boot_val
                    } else {
                        c"<null>".as_ptr()
                    },
                    *(*conf).variable
                );
                return false;
            }
        }
        PGC_ENUM => {
            let conf: *const config_enum = &raw const (*gconf).__bindgen_anon_1._enum;

            if *(*conf).variable != (*conf).boot_val {
                elog!(
                    LOG,
                    "GUC (PGC_ENUM) %s, boot_val=%d, C-var=%d",
                    (*gconf).name,
                    (*conf).boot_val,
                    *(*conf).variable
                );
                return false;
            }
        }
        _ => {}
    }

    /* Flag combinations */

    /*
     * GUC_NO_SHOW_ALL requires GUC_NOT_IN_SAMPLE, as a parameter not part of
     * SHOW ALL should not be hidden in postgresql.conf.sample.
     */
    if ((*gconf).flags & GUC_NO_SHOW_ALL) != 0 && ((*gconf).flags & GUC_NOT_IN_SAMPLE) == 0 {
        elog!(
            LOG,
            "GUC %s flags: NO_SHOW_ALL and !NOT_IN_SAMPLE",
            (*gconf).name
        );
        return false;
    }

    true
}

/*
 * Initialize GUC options during program startup.
 *
 * Note that we cannot read the config file yet, since we have not yet
 * processed command-line switches.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitializeGUCOptions() {
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut hentry: *mut GUCHashEntry;

    /*
     * Before log_line_prefix could possibly receive a nonempty setting, make
     * sure that timezone processing is minimally alive (see elog.c).
     */
    pg_timezone_initialize();

    /*
     * Create GUCMemoryContext and build hash table of all GUC variables.
     */
    build_guc_variables();

    /*
     * Load all variables with their compiled-in defaults, and initialize
     * status fields as needed.
     */
    hash_seq_init(status.as_mut_ptr(), guc_hashtab);
    loop {
        hentry = hash_seq_search(status.as_mut_ptr()) as *mut GUCHashEntry;
        if hentry.is_null() {
            break;
        }
        /* Check mapping between initial and default value */
        Assert!(check_GUC_init((*hentry).gucvar));

        InitializeOneGUCOption((*hentry).gucvar);
    }

    reporting_enabled = false;

    /*
     * Prevent any attempt to override the transaction modes from
     * non-interactive sources.
     */
    SetConfigOption(
        c"transaction_isolation".as_ptr(),
        c"read committed".as_ptr(),
        PGC_POSTMASTER,
        PGC_S_OVERRIDE,
    );
    SetConfigOption(
        c"transaction_read_only".as_ptr(),
        c"no".as_ptr(),
        PGC_POSTMASTER,
        PGC_S_OVERRIDE,
    );
    SetConfigOption(
        c"transaction_deferrable".as_ptr(),
        c"no".as_ptr(),
        PGC_POSTMASTER,
        PGC_S_OVERRIDE,
    );

    /*
     * For historical reasons, some GUC parameters can receive defaults from
     * environment variables.  Process those settings.
     */
    InitializeGUCOptionsFromEnvironment();
}

/*
 * Assign any GUC values that can come from the server's environment.
 *
 * This is called from InitializeGUCOptions, and also from ProcessConfigFile
 * to deal with the possibility that a setting has been removed from
 * postgresql.conf and should now get a value from the environment.
 * (The latter is a kludge that should probably go away someday; if so,
 * fold this back into InitializeGUCOptions.)
 */
unsafe fn InitializeGUCOptionsFromEnvironment() {
    let mut env: *mut c_char;
    let stack_rlimit: isize;

    env = getenv(c"PGPORT".as_ptr());
    if !env.is_null() {
        SetConfigOption(c"port".as_ptr(), env, PGC_POSTMASTER, PGC_S_ENV_VAR);
    }

    env = getenv(c"PGDATESTYLE".as_ptr());
    if !env.is_null() {
        SetConfigOption(c"datestyle".as_ptr(), env, PGC_POSTMASTER, PGC_S_ENV_VAR);
    }

    env = getenv(c"PGCLIENTENCODING".as_ptr());
    if !env.is_null() {
        SetConfigOption(
            c"client_encoding".as_ptr(),
            env,
            PGC_POSTMASTER,
            PGC_S_ENV_VAR,
        );
    }

    /*
     * rlimit isn't exactly an "environment variable", but it behaves about
     * the same.  If we can identify the platform stack depth rlimit, increase
     * default stack depth setting up to whatever is safe (but at most 2MB).
     * Report the value's source as PGC_S_DYNAMIC_DEFAULT if it's 2MB, or as
     * PGC_S_ENV_VAR if it's reflecting the rlimit limit.
     */
    stack_rlimit = get_stack_depth_rlimit();
    if stack_rlimit > 0 {
        let mut new_limit: isize = (stack_rlimit - STACK_DEPTH_SLOP as isize) / 1024;

        if new_limit > 100 {
            let source: GucSource;
            let mut limbuf: [c_char; 16] = [0; 16];

            if new_limit < 2048 {
                source = PGC_S_ENV_VAR;
            } else {
                new_limit = 2048;
                source = PGC_S_DYNAMIC_DEFAULT;
            }
            snprintf!(limbuf.as_mut_ptr(), size_of_val(&limbuf), "%zd", new_limit);
            SetConfigOption(
                c"max_stack_depth".as_ptr(),
                limbuf.as_ptr(),
                PGC_POSTMASTER,
                source,
            );
        }
    }
}

/*
 * Initialize one GUC option variable to its compiled-in default.
 *
 * Note: the reason for calling check_hooks is not that we think the boot_val
 * might fail, but that the hooks might wish to compute an "extra" struct.
 */
unsafe fn InitializeOneGUCOption(gconf: *mut config_generic) {
    pg_func!(InitializeOneGUCOption);
    let mut extra: *mut c_void = null_mut();

    (*gconf).status = 0;
    (*gconf).source = PGC_S_DEFAULT;
    (*gconf).reset_source = PGC_S_DEFAULT;
    (*gconf).scontext = PGC_INTERNAL;
    (*gconf).reset_scontext = PGC_INTERNAL;
    (*gconf).srole = BOOTSTRAP_SUPERUSERID as Oid;
    (*gconf).reset_srole = BOOTSTRAP_SUPERUSERID as Oid;
    (*gconf).stack = null_mut();
    (*gconf).extra = null_mut();
    (*gconf).last_reported = null_mut();
    (*gconf).sourcefile = null_mut();
    (*gconf).sourceline = 0;

    match (*gconf).vartype {
        PGC_BOOL => {
            let conf: *mut config_bool = &raw mut (*gconf).__bindgen_anon_1._bool;
            let mut newval: bool = (*conf).boot_val;

            if !call_bool_check_hook(gconf, &raw mut newval, &raw mut extra, PGC_S_DEFAULT, LOG) {
                elog!(
                    FATAL,
                    "failed to initialize %s to %d",
                    (*gconf).name,
                    newval as c_int
                );
            }
            if (*conf).assign_hook.is_some() {
                (*conf).assign_hook.unwrap_unchecked()(newval, extra);
            }
            (*conf).reset_val = newval;
            *(*conf).variable = (*conf).reset_val;
        }
        PGC_INT => {
            let conf: *mut config_int = &raw mut (*gconf).__bindgen_anon_1._int;
            let mut newval: c_int = (*conf).boot_val;

            Assert!(newval >= (*conf).min);
            Assert!(newval <= (*conf).max);
            if !call_int_check_hook(gconf, &raw mut newval, &raw mut extra, PGC_S_DEFAULT, LOG) {
                elog!(
                    FATAL,
                    "failed to initialize %s to %d",
                    (*gconf).name,
                    newval
                );
            }
            if (*conf).assign_hook.is_some() {
                (*conf).assign_hook.unwrap_unchecked()(newval, extra);
            }
            (*conf).reset_val = newval;
            *(*conf).variable = (*conf).reset_val;
        }
        PGC_REAL => {
            let conf: *mut config_real = &raw mut (*gconf).__bindgen_anon_1._real;
            let mut newval: c_double = (*conf).boot_val;

            Assert!(newval >= (*conf).min);
            Assert!(newval <= (*conf).max);
            if !call_real_check_hook(gconf, &raw mut newval, &raw mut extra, PGC_S_DEFAULT, LOG) {
                elog!(
                    FATAL,
                    "failed to initialize %s to %g",
                    (*gconf).name,
                    newval
                );
            }
            if (*conf).assign_hook.is_some() {
                (*conf).assign_hook.unwrap_unchecked()(newval, extra);
            }
            (*conf).reset_val = newval;
            *(*conf).variable = (*conf).reset_val;
        }
        PGC_STRING => {
            let conf: *mut config_string = &raw mut (*gconf).__bindgen_anon_1._string;
            let mut newval: *mut c_char;

            /* non-NULL boot_val must always get strdup'd */
            if !(*conf).boot_val.is_null() {
                newval = guc_strdup(FATAL, (*conf).boot_val);
            } else {
                newval = null_mut();
            }

            if !call_string_check_hook(gconf, &raw mut newval, &raw mut extra, PGC_S_DEFAULT, LOG) {
                elog!(
                    FATAL,
                    "failed to initialize %s to \"%s\"",
                    (*gconf).name,
                    if !newval.is_null() {
                        newval as *const c_char
                    } else {
                        c"".as_ptr()
                    }
                );
            }
            if (*conf).assign_hook.is_some() {
                (*conf).assign_hook.unwrap_unchecked()(newval, extra);
            }
            (*conf).reset_val = newval;
            *(*conf).variable = (*conf).reset_val;
        }
        PGC_ENUM => {
            let conf: *mut config_enum = &raw mut (*gconf).__bindgen_anon_1._enum;
            let mut newval: c_int = (*conf).boot_val;

            if !call_enum_check_hook(gconf, &raw mut newval, &raw mut extra, PGC_S_DEFAULT, LOG) {
                elog!(
                    FATAL,
                    "failed to initialize %s to %d",
                    (*gconf).name,
                    newval
                );
            }
            if (*conf).assign_hook.is_some() {
                (*conf).assign_hook.unwrap_unchecked()(newval, extra);
            }
            (*conf).reset_val = newval;
            *(*conf).variable = (*conf).reset_val;
        }
        _ => {}
    }

    (*gconf).reset_extra = extra;
    (*gconf).extra = (*gconf).reset_extra;
}

/*
 * Summarily remove a GUC variable from any linked lists it's in.
 *
 * We use this in cases where the variable is about to be deleted or reset.
 * These aren't common operations, so it's okay if this is a bit slow.
 */
unsafe fn RemoveGUCFromLists(gconf: *mut config_generic) {
    if (*gconf).source != PGC_S_DEFAULT {
        dlist_delete(&raw mut (*gconf).nondef_link);
    }
    if !(*gconf).stack.is_null() {
        slist_delete(&raw mut guc_stack_list, &raw const (*gconf).stack_link);
    }
    if ((*gconf).status & GUC_NEEDS_REPORT) != 0 {
        slist_delete(&raw mut guc_report_list, &raw const (*gconf).report_link);
    }
}

/*
 * Select the configuration files and data directory to be used, and
 * do the initial read of postgresql.conf.
 *
 * This is called after processing command-line switches.
 *		userDoption is the -D switch value if any (NULL if unspecified).
 *		progname is just for use in error messages.
 *
 * Returns true on success; on failure, prints a suitable error message
 * to stderr and returns false.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SelectConfigFiles(
    userDoption: *const c_char,
    progname_: *const c_char, /* "progname" in the C: a parameter cannot shadow the static */
) -> bool {
    let configdir: *mut c_char;
    let mut fname: *mut c_char;
    let mut fname_is_malloced: bool;
    let mut stat_buf = MaybeUninit::<stat>::uninit();
    let data_directory_rec: *mut config_generic;

    /* configdir is -D option, or $PGDATA if no -D */
    if !userDoption.is_null() {
        configdir = make_absolute_path(userDoption);
    } else {
        configdir = make_absolute_path(getenv(c"PGDATA".as_ptr()));
    }

    'fail: {
        if !configdir.is_null() && stat(configdir, stat_buf.as_mut_ptr()) != 0 {
            write_stderr!(
                "%s: could not access directory \"%s\": %m\n",
                progname_,
                configdir
            );
            if *libc::errno() == ENOENT {
                write_stderr!(
                    "Run initdb or pg_basebackup to initialize a PostgreSQL data directory.\n"
                );
            }
            break 'fail;
        }

        /*
         * Find the configuration file: if config_file was specified on the
         * command line, use it, else use configdir/postgresql.conf.  In any case
         * ensure the result is an absolute path, so that it will be interpreted
         * the same way by future backends.
         */
        if !ConfigFileName.is_null() {
            fname = make_absolute_path(ConfigFileName);
            fname_is_malloced = true;
        } else if !configdir.is_null() {
            fname = guc_malloc(
                FATAL,
                strlen(configdir) + strlen(CONFIG_FILENAME.as_ptr()) + 2,
            ) as *mut c_char;
            sprintf!(fname, "%s/%s", configdir, CONFIG_FILENAME.as_ptr());
            fname_is_malloced = false;
        } else {
            write_stderr!(
                "%s does not know where to find the server configuration file.\nYou must specify the --config-file or -D invocation option or set the PGDATA environment variable.\n",
                progname_
            );
            break 'fail;
        }

        /*
         * Set the ConfigFileName GUC variable to its final value, ensuring that
         * it can't be overridden later.
         */
        SetConfigOption(
            c"config_file".as_ptr(),
            fname,
            PGC_POSTMASTER,
            PGC_S_OVERRIDE,
        );

        if fname_is_malloced {
            free(fname as *mut c_void);
        } else {
            guc_free(fname as *mut c_void);
        }

        /*
         * Now read the config file for the first time.
         */
        if stat(ConfigFileName, stat_buf.as_mut_ptr()) != 0 {
            write_stderr!(
                "%s: could not access the server configuration file \"%s\": %m\n",
                progname_,
                ConfigFileName
            );
            break 'fail;
        }

        /*
         * Read the configuration file for the first time.  This time only the
         * data_directory parameter is picked up to determine the data directory,
         * so that we can read the PG_AUTOCONF_FILENAME file next time.
         */
        ProcessConfigFile(PGC_POSTMASTER);

        /*
         * If the data_directory GUC variable has been set, use that as DataDir;
         * otherwise use configdir if set; else punt.
         *
         * Note: SetDataDir will copy and absolute-ize its argument, so we don't
         * have to.
         */
        data_directory_rec = find_option(c"data_directory".as_ptr(), false, false, PANIC);
        if !(*(*data_directory_rec).__bindgen_anon_1._string.variable).is_null() {
            SetDataDir(*(*data_directory_rec).__bindgen_anon_1._string.variable);
        } else if !configdir.is_null() {
            SetDataDir(configdir);
        } else {
            write_stderr!(
                "%s does not know where to find the database system data.\nThis can be specified as \"data_directory\" in \"%s\", or by the -D invocation option, or by the PGDATA environment variable.\n",
                progname_,
                ConfigFileName
            );
            break 'fail;
        }

        /*
         * Reflect the final DataDir value back into the data_directory GUC var.
         * (If you are wondering why we don't just make them a single variable,
         * it's because the EXEC_BACKEND case needs DataDir to be transmitted to
         * child backends specially.  XXX is that still true?  Given that we now
         * chdir to DataDir, EXEC_BACKEND can read the config file without knowing
         * DataDir in advance.)
         */
        SetConfigOption(
            c"data_directory".as_ptr(),
            DataDir,
            PGC_POSTMASTER,
            PGC_S_OVERRIDE,
        );

        /*
         * Now read the config file a second time, allowing any settings in the
         * PG_AUTOCONF_FILENAME file to take effect.  (This is pretty ugly, but
         * since we have to determine the DataDir before we can find the autoconf
         * file, the alternatives seem worse.)
         */
        ProcessConfigFile(PGC_POSTMASTER);

        /*
         * If timezone_abbreviations wasn't set in the configuration file, install
         * the default value.  We do it this way because we can't safely install a
         * "real" value until my_exec_path is set, which may not have happened
         * when InitializeGUCOptions runs, so the bootstrap default value cannot
         * be the real desired default.
         */
        pg_timezone_abbrev_initialize();

        /*
         * Figure out where pg_hba.conf is, and make sure the path is absolute.
         */
        if !HbaFileName.is_null() {
            fname = make_absolute_path(HbaFileName);
            fname_is_malloced = true;
        } else if !configdir.is_null() {
            fname = guc_malloc(FATAL, strlen(configdir) + strlen(HBA_FILENAME.as_ptr()) + 2)
                as *mut c_char;
            sprintf!(fname, "%s/%s", configdir, HBA_FILENAME.as_ptr());
            fname_is_malloced = false;
        } else {
            write_stderr!(
                "%s does not know where to find the \"hba\" configuration file.\nThis can be specified as \"hba_file\" in \"%s\", or by the -D invocation option, or by the PGDATA environment variable.\n",
                progname_,
                ConfigFileName
            );
            break 'fail;
        }
        SetConfigOption(c"hba_file".as_ptr(), fname, PGC_POSTMASTER, PGC_S_OVERRIDE);

        if fname_is_malloced {
            free(fname as *mut c_void);
        } else {
            guc_free(fname as *mut c_void);
        }

        /*
         * Likewise for pg_ident.conf.
         */
        if !IdentFileName.is_null() {
            fname = make_absolute_path(IdentFileName);
            fname_is_malloced = true;
        } else if !configdir.is_null() {
            fname = guc_malloc(
                FATAL,
                strlen(configdir) + strlen(IDENT_FILENAME.as_ptr()) + 2,
            ) as *mut c_char;
            sprintf!(fname, "%s/%s", configdir, IDENT_FILENAME.as_ptr());
            fname_is_malloced = false;
        } else {
            write_stderr!(
                "%s does not know where to find the \"ident\" configuration file.\nThis can be specified as \"ident_file\" in \"%s\", or by the -D invocation option, or by the PGDATA environment variable.\n",
                progname_,
                ConfigFileName
            );
            break 'fail;
        }
        SetConfigOption(
            c"ident_file".as_ptr(),
            fname,
            PGC_POSTMASTER,
            PGC_S_OVERRIDE,
        );

        if fname_is_malloced {
            free(fname as *mut c_void);
        } else {
            guc_free(fname as *mut c_void);
        }

        /*
         * Likewise for pg_hosts.conf.
         */
        if !HostsFileName.is_null() {
            fname = make_absolute_path(HostsFileName);
            fname_is_malloced = true;
        } else if !configdir.is_null() {
            fname = guc_malloc(
                FATAL,
                strlen(configdir) + strlen(HOSTS_FILENAME.as_ptr()) + 2,
            ) as *mut c_char;
            sprintf!(fname, "%s/%s", configdir, HOSTS_FILENAME.as_ptr());
            fname_is_malloced = false;
        } else {
            write_stderr!(
                "%s does not know where to find the \"hosts\" configuration file.\nThis can be specified as \"hosts_file\" in \"%s\", or by the -D invocation option, or by the PGDATA environment variable.\n",
                progname_,
                ConfigFileName
            );
            break 'fail;
        }
        SetConfigOption(
            c"hosts_file".as_ptr(),
            fname,
            PGC_POSTMASTER,
            PGC_S_OVERRIDE,
        );

        if fname_is_malloced {
            free(fname as *mut c_void);
        } else {
            guc_free(fname as *mut c_void);
        }

        free(configdir as *mut c_void);

        return true;
    }

    /* fail: */
    free(configdir as *mut c_void);

    false
}

/*
 * pg_timezone_abbrev_initialize --- set default value if not done already
 *
 * This is called after initial loading of postgresql.conf.  If no
 * timezone_abbreviations setting was found therein, select default.
 * If a non-default value is already installed, nothing will happen.
 *
 * This can also be called from ProcessConfigFile to establish the default
 * value after a postgresql.conf entry for it is removed.
 */
unsafe fn pg_timezone_abbrev_initialize() {
    SetConfigOption(
        c"timezone_abbreviations".as_ptr(),
        c"Default".as_ptr(),
        PGC_POSTMASTER,
        PGC_S_DYNAMIC_DEFAULT,
    );
}

/*
 * Reset all options to their saved default values (implements RESET ALL)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResetAllOptions() {
    let mut iter: dlist_mutable_iter = dlist_mutable_iter {
        cur: null_mut(),
        next: null_mut(),
        end: null_mut(),
    };

    /* We need only consider GUCs not already at PGC_S_DEFAULT */
    dlist_foreach_modify!(iter, &raw mut guc_nondef_list, {
        let gconf: *mut config_generic = dlist_container!(config_generic, nondef_link, iter.cur);

        /* Don't reset non-SET-able values */
        if (*gconf).context != PGC_SUSET && (*gconf).context != PGC_USERSET {
            continue;
        }
        /* Don't reset if special exclusion from RESET ALL */
        if ((*gconf).flags & GUC_NO_RESET_ALL) != 0 {
            continue;
        }
        /* No need to reset if wasn't SET */
        if (*gconf).source <= PGC_S_OVERRIDE {
            continue;
        }

        /* Save old value to support transaction abort */
        push_old_value(gconf, GUC_ACTION_SET);

        match (*gconf).vartype {
            PGC_BOOL => {
                let conf: *mut config_bool = &raw mut (*gconf).__bindgen_anon_1._bool;

                if (*conf).assign_hook.is_some() {
                    (*conf).assign_hook.unwrap_unchecked()((*conf).reset_val, (*gconf).reset_extra);
                }
                *(*conf).variable = (*conf).reset_val;
                set_extra_field(gconf, &raw mut (*gconf).extra, (*gconf).reset_extra);
            }
            PGC_INT => {
                let conf: *mut config_int = &raw mut (*gconf).__bindgen_anon_1._int;

                if (*conf).assign_hook.is_some() {
                    (*conf).assign_hook.unwrap_unchecked()((*conf).reset_val, (*gconf).reset_extra);
                }
                *(*conf).variable = (*conf).reset_val;
                set_extra_field(gconf, &raw mut (*gconf).extra, (*gconf).reset_extra);
            }
            PGC_REAL => {
                let conf: *mut config_real = &raw mut (*gconf).__bindgen_anon_1._real;

                if (*conf).assign_hook.is_some() {
                    (*conf).assign_hook.unwrap_unchecked()((*conf).reset_val, (*gconf).reset_extra);
                }
                *(*conf).variable = (*conf).reset_val;
                set_extra_field(gconf, &raw mut (*gconf).extra, (*gconf).reset_extra);
            }
            PGC_STRING => {
                let conf: *mut config_string = &raw mut (*gconf).__bindgen_anon_1._string;

                if (*conf).assign_hook.is_some() {
                    (*conf).assign_hook.unwrap_unchecked()((*conf).reset_val, (*gconf).reset_extra);
                }
                set_string_field(gconf, (*conf).variable, (*conf).reset_val);
                set_extra_field(gconf, &raw mut (*gconf).extra, (*gconf).reset_extra);
            }
            PGC_ENUM => {
                let conf: *mut config_enum = &raw mut (*gconf).__bindgen_anon_1._enum;

                if (*conf).assign_hook.is_some() {
                    (*conf).assign_hook.unwrap_unchecked()((*conf).reset_val, (*gconf).reset_extra);
                }
                *(*conf).variable = (*conf).reset_val;
                set_extra_field(gconf, &raw mut (*gconf).extra, (*gconf).reset_extra);
            }
            _ => {}
        }

        set_guc_source(gconf, (*gconf).reset_source);
        (*gconf).scontext = (*gconf).reset_scontext;
        (*gconf).srole = (*gconf).reset_srole;

        if ((*gconf).flags & GUC_REPORT) != 0 && ((*gconf).status & GUC_NEEDS_REPORT) == 0 {
            (*gconf).status |= GUC_NEEDS_REPORT;
            slist_push_head(&raw mut guc_report_list, &raw mut (*gconf).report_link);
        }
    });
}

/*
 * Apply a change to a GUC variable's "source" field.
 *
 * Use this rather than just assigning, to ensure that the variable's
 * membership in guc_nondef_list is updated correctly.
 */
unsafe fn set_guc_source(gconf: *mut config_generic, newsource: GucSource) {
    /* Adjust nondef list membership if appropriate for change */
    if (*gconf).source == PGC_S_DEFAULT {
        if newsource != PGC_S_DEFAULT {
            dlist_push_tail(&raw mut guc_nondef_list, &raw mut (*gconf).nondef_link);
        }
    } else if newsource == PGC_S_DEFAULT {
        dlist_delete(&raw mut (*gconf).nondef_link);
    }
    /* Now update the source field */
    (*gconf).source = newsource;
}

/*
 * push_old_value
 *		Push previous state during transactional assignment to a GUC variable.
 */
unsafe fn push_old_value(gconf: *mut config_generic, action: GucAction) {
    let mut stack: *mut GucStack;

    /* If we're not inside a nest level, do nothing */
    if GUCNestLevel == 0 {
        return;
    }

    /* Do we already have a stack entry of the current nest level? */
    stack = (*gconf).stack;
    if !stack.is_null() && (*stack).nest_level >= GUCNestLevel {
        /* Yes, so adjust its state if necessary */
        Assert!((*stack).nest_level == GUCNestLevel);
        match action {
            GUC_ACTION_SET => {
                /* SET overrides any prior action at same nest level */
                if (*stack).state == GUC_SET_LOCAL {
                    /* must discard old masked value */
                    discard_stack_value(gconf, &raw mut (*stack).masked);
                }
                (*stack).state = GUC_SET;
            }
            GUC_ACTION_LOCAL => {
                if (*stack).state == GUC_SET {
                    /* SET followed by SET LOCAL, remember SET's value */
                    (*stack).masked_scontext = (*gconf).scontext;
                    (*stack).masked_srole = (*gconf).srole;
                    set_stack_value(gconf, &raw mut (*stack).masked);
                    (*stack).state = GUC_SET_LOCAL;
                }
                /* in all other cases, no change to stack entry */
            }
            GUC_ACTION_SAVE => {
                /* Could only have a prior SAVE of same variable */
                Assert!((*stack).state == GUC_SAVE);
            }
            _ => {}
        }
        return;
    }

    /*
     * Push a new stack entry
     *
     * We keep all the stack entries in TopTransactionContext for simplicity.
     */
    stack = MemoryContextAllocZero(TopTransactionContext, size_of::<GucStack>()) as *mut GucStack;

    (*stack).prev = (*gconf).stack;
    (*stack).nest_level = GUCNestLevel;
    match action {
        GUC_ACTION_SET => {
            (*stack).state = GUC_SET;
        }
        GUC_ACTION_LOCAL => {
            (*stack).state = GUC_LOCAL;
        }
        GUC_ACTION_SAVE => {
            (*stack).state = GUC_SAVE;
        }
        _ => {}
    }
    (*stack).source = (*gconf).source;
    (*stack).scontext = (*gconf).scontext;
    (*stack).srole = (*gconf).srole;
    set_stack_value(gconf, &raw mut (*stack).prior);

    if (*gconf).stack.is_null() {
        slist_push_head(&raw mut guc_stack_list, &raw mut (*gconf).stack_link);
    }
    (*gconf).stack = stack;
}

/*
 * Do GUC processing at main transaction start.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtStart_GUC() {
    pg_func!(AtStart_GUC);
    /*
     * The nest level should be 0 between transactions; if it isn't, somebody
     * didn't call AtEOXact_GUC, or called it with the wrong nestLevel.  We
     * throw a warning but make no other effort to clean up.
     */
    if GUCNestLevel != 0 {
        elog!(
            WARNING,
            "GUC nest level = %d at transaction start",
            GUCNestLevel
        );
    }
    GUCNestLevel = 1;
}

/*
 * Enter a new nesting level for GUC values.  This is called at subtransaction
 * start, and when entering a function that has proconfig settings, and in
 * some other places where we want to set GUC variables transiently.
 * NOTE we must not risk error here, else subtransaction start will be unhappy.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn NewGUCNestLevel() -> c_int {
    GUCNestLevel += 1;
    GUCNestLevel
}

/*
 * Set search_path to a fixed value for maintenance operations. No effect
 * during bootstrap, when the search_path is already set to a fixed value and
 * cannot be changed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RestrictSearchPath() {
    if !IsBootstrapProcessingMode() {
        set_config_option(
            c"search_path".as_ptr(),
            GUC_SAFE_SEARCH_PATH.as_ptr(),
            PGC_USERSET,
            PGC_S_SESSION,
            GUC_ACTION_SAVE,
            true,
            0,
            false,
        );
    }
}

/*
 * Do GUC processing at transaction or subtransaction commit or abort, or
 * when exiting a function that has proconfig settings, or when undoing a
 * transient assignment to some GUC variables.  (The name is thus a bit of
 * a misnomer; perhaps it should be ExitGUCNestLevel or some such.)
 * During abort, we discard all GUC settings that were applied at nesting
 * levels >= nestLevel.  nestLevel == 1 corresponds to the main transaction.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOXact_GUC(isCommit: bool, nestLevel: c_int) {
    /*
     * Note: it's possible to get here with GUCNestLevel == nestLevel-1 during
     * abort, if there is a failure during transaction start before
     * AtStart_GUC is called.
     */
    Assert!(
        nestLevel > 0
            && (nestLevel <= GUCNestLevel || (nestLevel == GUCNestLevel + 1 && !isCommit))
    );

    /*
     * PERF: 19.0 walks guc_stack_list and then sets GUCNestLevel.  With no
     * GUC changed in the transaction, the usual case, the list is empty and
     * the walk does nothing: test that first, before the walk's frame is set
     * up.
     */
    if guc_stack_list.head.next.is_null() {
        GUCNestLevel = nestLevel - 1;
        return;
    }
    AtEOXact_GUC_walk(isCommit, nestLevel);
}

#[inline(never)]
unsafe fn AtEOXact_GUC_walk(isCommit: bool, nestLevel: c_int) {
    let mut iter: slist_mutable_iter = slist_mutable_iter {
        cur: null_mut(),
        next: null_mut(),
        prev: null_mut(),
    };

    /* We need only process GUCs having nonempty stacks */
    slist_foreach_modify!(iter, &raw mut guc_stack_list, {
        let gconf: *mut config_generic = slist_container!(config_generic, stack_link, iter.cur);
        let mut stack: *mut GucStack;

        /*
         * Process and pop each stack entry within the nest level. To simplify
         * fmgr_security_definer() and other places that use GUC_ACTION_SAVE,
         * we allow failure exit from code that uses a local nest level to be
         * recovered at the surrounding transaction or subtransaction abort;
         * so there could be more than one stack entry to pop.
         */
        loop {
            stack = (*gconf).stack;
            if !(!stack.is_null() && (*stack).nest_level >= nestLevel) {
                break;
            }
            let prev: *mut GucStack = (*stack).prev;
            let mut restorePrior: bool = false;
            let mut restoreMasked: bool = false;
            let mut changed: bool;

            /*
             * In this next bit, if we don't set either restorePrior or
             * restoreMasked, we must "discard" any unwanted fields of the
             * stack entries to avoid leaking memory.  If we do set one of
             * those flags, unused fields will be cleaned up after restoring.
             */
            if !isCommit {
                /* if abort, always restore prior value */
                restorePrior = true;
            } else if (*stack).state == GUC_SAVE {
                restorePrior = true;
            } else if (*stack).nest_level == 1 {
                /* transaction commit */
                if (*stack).state == GUC_SET_LOCAL {
                    restoreMasked = true;
                } else if (*stack).state == GUC_SET {
                    /* we keep the current active value */
                    discard_stack_value(gconf, &raw mut (*stack).prior);
                } else {
                    /* must be GUC_LOCAL */
                    restorePrior = true;
                }
            } else if prev.is_null() || (*prev).nest_level < (*stack).nest_level - 1 {
                /* decrement entry's level and do not pop it */
                (*stack).nest_level -= 1;
                continue;
            } else {
                /*
                 * We have to merge this stack entry into prev. See README for
                 * discussion of this bit.
                 */
                match (*stack).state {
                    GUC_SAVE => {
                        Assert!(false); /* can't get here */
                    }

                    GUC_SET => {
                        /* next level always becomes SET */
                        discard_stack_value(gconf, &raw mut (*stack).prior);
                        if (*prev).state == GUC_SET_LOCAL {
                            discard_stack_value(gconf, &raw mut (*prev).masked);
                        }
                        (*prev).state = GUC_SET;
                    }

                    GUC_LOCAL => {
                        if (*prev).state == GUC_SET {
                            /* LOCAL migrates down */
                            (*prev).masked_scontext = (*stack).scontext;
                            (*prev).masked_srole = (*stack).srole;
                            (*prev).masked = (*stack).prior;
                            (*prev).state = GUC_SET_LOCAL;
                        } else {
                            /* else just forget this stack level */
                            discard_stack_value(gconf, &raw mut (*stack).prior);
                        }
                    }

                    GUC_SET_LOCAL => {
                        /* prior state at this level no longer wanted */
                        discard_stack_value(gconf, &raw mut (*stack).prior);
                        /* copy down the masked state */
                        (*prev).masked_scontext = (*stack).masked_scontext;
                        (*prev).masked_srole = (*stack).masked_srole;
                        if (*prev).state == GUC_SET_LOCAL {
                            discard_stack_value(gconf, &raw mut (*prev).masked);
                        }
                        (*prev).masked = (*stack).masked;
                        (*prev).state = GUC_SET_LOCAL;
                    }
                    _ => {}
                }
            }

            changed = false;

            if restorePrior || restoreMasked {
                /* Perform appropriate restoration of the stacked value */
                let newvalue: config_var_value;
                let newsource: GucSource;
                let newscontext: GucContext;
                let newsrole: Oid;

                if restoreMasked {
                    newvalue = (*stack).masked;
                    newsource = PGC_S_SESSION;
                    newscontext = (*stack).masked_scontext;
                    newsrole = (*stack).masked_srole;
                } else {
                    newvalue = (*stack).prior;
                    newsource = (*stack).source;
                    newscontext = (*stack).scontext;
                    newsrole = (*stack).srole;
                }

                match (*gconf).vartype {
                    PGC_BOOL => {
                        let conf: *mut config_bool = &raw mut (*gconf).__bindgen_anon_1._bool;
                        let newval: bool = newvalue.val.boolval;
                        let newextra: *mut c_void = newvalue.extra;

                        if *(*conf).variable != newval || (*gconf).extra != newextra {
                            if (*conf).assign_hook.is_some() {
                                (*conf).assign_hook.unwrap_unchecked()(newval, newextra);
                            }
                            *(*conf).variable = newval;
                            set_extra_field(gconf, &raw mut (*gconf).extra, newextra);
                            changed = true;
                        }
                    }
                    PGC_INT => {
                        let conf: *mut config_int = &raw mut (*gconf).__bindgen_anon_1._int;
                        let newval: c_int = newvalue.val.intval;
                        let newextra: *mut c_void = newvalue.extra;

                        if *(*conf).variable != newval || (*gconf).extra != newextra {
                            if (*conf).assign_hook.is_some() {
                                (*conf).assign_hook.unwrap_unchecked()(newval, newextra);
                            }
                            *(*conf).variable = newval;
                            set_extra_field(gconf, &raw mut (*gconf).extra, newextra);
                            changed = true;
                        }
                    }
                    PGC_REAL => {
                        let conf: *mut config_real = &raw mut (*gconf).__bindgen_anon_1._real;
                        let newval: c_double = newvalue.val.realval;
                        let newextra: *mut c_void = newvalue.extra;

                        if *(*conf).variable != newval || (*gconf).extra != newextra {
                            if (*conf).assign_hook.is_some() {
                                (*conf).assign_hook.unwrap_unchecked()(newval, newextra);
                            }
                            *(*conf).variable = newval;
                            set_extra_field(gconf, &raw mut (*gconf).extra, newextra);
                            changed = true;
                        }
                    }
                    PGC_STRING => {
                        let conf: *mut config_string = &raw mut (*gconf).__bindgen_anon_1._string;
                        let newval: *mut c_char = newvalue.val.stringval;
                        let newextra: *mut c_void = newvalue.extra;

                        if *(*conf).variable != newval || (*gconf).extra != newextra {
                            if (*conf).assign_hook.is_some() {
                                (*conf).assign_hook.unwrap_unchecked()(newval, newextra);
                            }
                            set_string_field(gconf, (*conf).variable, newval);
                            set_extra_field(gconf, &raw mut (*gconf).extra, newextra);
                            changed = true;
                        }

                        /*
                         * Release stacked values if not used anymore. We
                         * could use discard_stack_value() here, but since
                         * we have type-specific code anyway, might as
                         * well inline it.
                         */
                        set_string_field(gconf, &raw mut (*stack).prior.val.stringval, null_mut());
                        set_string_field(gconf, &raw mut (*stack).masked.val.stringval, null_mut());
                    }
                    PGC_ENUM => {
                        let conf: *mut config_enum = &raw mut (*gconf).__bindgen_anon_1._enum;
                        let newval: c_int = newvalue.val.enumval;
                        let newextra: *mut c_void = newvalue.extra;

                        if *(*conf).variable != newval || (*gconf).extra != newextra {
                            if (*conf).assign_hook.is_some() {
                                (*conf).assign_hook.unwrap_unchecked()(newval, newextra);
                            }
                            *(*conf).variable = newval;
                            set_extra_field(gconf, &raw mut (*gconf).extra, newextra);
                            changed = true;
                        }
                    }
                    _ => {}
                }

                /*
                 * Release stacked extra values if not used anymore.
                 */
                set_extra_field(gconf, &raw mut (*stack).prior.extra, null_mut());
                set_extra_field(gconf, &raw mut (*stack).masked.extra, null_mut());

                /* And restore source information */
                set_guc_source(gconf, newsource);
                (*gconf).scontext = newscontext;
                (*gconf).srole = newsrole;
            }

            /*
             * Pop the GUC's state stack; if it's now empty, remove the GUC
             * from guc_stack_list.
             */
            (*gconf).stack = prev;
            if prev.is_null() {
                slist_delete_current(&raw mut iter);
            }
            pfree(stack as *mut c_void);

            /* Report new value if we changed it */
            if changed
                && ((*gconf).flags & GUC_REPORT) != 0
                && ((*gconf).status & GUC_NEEDS_REPORT) == 0
            {
                (*gconf).status |= GUC_NEEDS_REPORT;
                slist_push_head(&raw mut guc_report_list, &raw mut (*gconf).report_link);
            }
        } /* end of stack-popping loop */
    });

    /* Update nesting level */
    GUCNestLevel = nestLevel - 1;
}

/*
 * Start up automatic reporting of changes to variables marked GUC_REPORT.
 * This is executed at completion of backend startup.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BeginReportingGUCOptions() {
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut hentry: *mut GUCHashEntry;

    /*
     * Don't do anything unless talking to an interactive frontend.
     */
    if whereToSendOutput != DestRemote {
        return;
    }

    reporting_enabled = true;

    /*
     * Hack for in_hot_standby: set the GUC value true if appropriate.  This
     * is kind of an ugly place to do it, but there's few better options.
     *
     * (This could be out of date by the time we actually send it, in which
     * case the next ReportChangedGUCOptions call will send a duplicate
     * report.)
     */
    if RecoveryInProgress() {
        SetConfigOption(
            c"in_hot_standby".as_ptr(),
            c"true".as_ptr(),
            PGC_INTERNAL,
            PGC_S_OVERRIDE,
        );
    }

    /* Transmit initial values of interesting variables */
    hash_seq_init(status.as_mut_ptr(), guc_hashtab);
    loop {
        hentry = hash_seq_search(status.as_mut_ptr()) as *mut GUCHashEntry;
        if hentry.is_null() {
            break;
        }
        let conf: *mut config_generic = (*hentry).gucvar;

        if ((*conf).flags & GUC_REPORT) != 0 {
            ReportGUCOption(conf);
        }
    }
}

/*
 * ReportChangedGUCOptions: report recently-changed GUC_REPORT variables
 *
 * This is called just before we wait for a new client query.
 *
 * By handling things this way, we ensure that a ParameterStatus message
 * is sent at most once per variable per query, even if the variable
 * changed multiple times within the query.  That's quite possible when
 * using features such as function SET clauses.  Function SET clauses
 * also tend to cause values to change intraquery but eventually revert
 * to their prevailing values; ReportGUCOption is responsible for avoiding
 * redundant reports in such cases.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReportChangedGUCOptions() {
    let mut iter: slist_mutable_iter = slist_mutable_iter {
        cur: null_mut(),
        next: null_mut(),
        prev: null_mut(),
    };

    /* Quick exit if not (yet) enabled */
    if !reporting_enabled {
        return;
    }

    /*
     * Since in_hot_standby isn't actually changed by normal GUC actions, we
     * need a hack to check whether a new value needs to be reported to the
     * client.  For speed, we rely on the assumption that it can never
     * transition from false to true.
     */
    if in_hot_standby_guc && !RecoveryInProgress() {
        SetConfigOption(
            c"in_hot_standby".as_ptr(),
            c"false".as_ptr(),
            PGC_INTERNAL,
            PGC_S_OVERRIDE,
        );
    }

    /* Transmit new values of interesting variables */
    slist_foreach_modify!(iter, &raw mut guc_report_list, {
        let conf: *mut config_generic = slist_container!(config_generic, report_link, iter.cur);

        Assert!(((*conf).flags & GUC_REPORT) != 0 && ((*conf).status & GUC_NEEDS_REPORT) != 0);
        ReportGUCOption(conf);
        (*conf).status &= !GUC_NEEDS_REPORT;
        slist_delete_current(&raw mut iter);
    });
}

/*
 * ReportGUCOption: if appropriate, transmit option value to frontend
 *
 * We need not transmit the value if it's the same as what we last
 * transmitted.
 */
unsafe fn ReportGUCOption(record: *mut config_generic) {
    let val: *mut c_char = ShowGUCOption(record, false);

    if (*record).last_reported.is_null() || strcmp(val, (*record).last_reported) != 0 {
        let mut msgbuf = MaybeUninit::<StringInfoData>::uninit();

        pq_beginmessage(msgbuf.as_mut_ptr(), PqMsg_ParameterStatus as c_char);
        pq_sendstring(msgbuf.as_mut_ptr(), (*record).name);
        pq_sendstring(msgbuf.as_mut_ptr(), val);
        pq_endmessage(msgbuf.as_mut_ptr());

        /*
         * We need a long-lifespan copy.  If guc_strdup() fails due to OOM,
         * we'll set last_reported to NULL and thereby possibly make a
         * duplicate report later.
         */
        guc_free((*record).last_reported as *mut c_void);
        (*record).last_reported = guc_strdup(LOG, val);
    }

    pfree(val as *mut c_void);
}

/*
 * Convert a value from one of the human-friendly units ("kB", "min" etc.)
 * to the given base unit.  'value' and 'unit' are the input value and unit
 * to convert from (there can be trailing spaces in the unit string).
 * The converted value is stored in *base_value.
 * It's caller's responsibility to round off the converted value as necessary
 * and check for out-of-range.
 *
 * Returns true on success, false if the input unit is not recognized.
 */
unsafe fn convert_to_base_unit(
    value: c_double,
    mut unit: *const c_char,
    base_unit: c_int,
    base_value: *mut c_double,
) -> bool {
    let mut unitstr: [c_char; MAX_UNIT_LEN as usize + 1] = [0; MAX_UNIT_LEN as usize + 1];
    let mut unitlen: c_int;
    let table: *const unit_conversion;

    /* extract unit string to compare to table entries */
    unitlen = 0;
    while *unit != 0 && isspace(*unit as c_uchar as c_int) == 0 && unitlen < MAX_UNIT_LEN {
        unitstr[unitlen as usize] = *unit;
        unitlen += 1;
        unit = unit.add(1);
    }
    unitstr[unitlen as usize] = 0;
    /* allow whitespace after unit */
    while isspace(*unit as c_uchar as c_int) != 0 {
        unit = unit.add(1);
    }
    if *unit != 0 {
        return false; /* unit too long, or garbage after it */
    }

    /* now search the appropriate table */
    if (base_unit & GUC_UNIT_MEMORY) != 0 {
        table = memory_unit_conversion_table.as_ptr();
    } else {
        table = time_unit_conversion_table.as_ptr();
    }

    let mut i: isize = 0;
    while (*table.offset(i)).unit[0] != 0 {
        if base_unit == (*table.offset(i)).base_unit
            && strcmp(unitstr.as_ptr(), (*table.offset(i)).unit.as_ptr()) == 0
        {
            let mut cvalue: c_double = value * (*table.offset(i)).multiplier;

            /*
             * If the user gave a fractional value such as "30.1GB", round it
             * off to the nearest multiple of the next smaller unit, if there
             * is one.
             */
            if (*table.offset(i + 1)).unit[0] != 0 && base_unit == (*table.offset(i + 1)).base_unit
            {
                cvalue = rint(cvalue / (*table.offset(i + 1)).multiplier)
                    * (*table.offset(i + 1)).multiplier;
            }

            *base_value = cvalue;
            return true;
        }
        i += 1;
    }
    false
}

/*
 * Convert an integer value in some base unit to a human-friendly unit.
 *
 * The output unit is chosen so that it's the greatest unit that can represent
 * the value without loss.  For example, if the base unit is GUC_UNIT_KB, 1024
 * is converted to 1 MB, but 1025 is represented as 1025 kB.
 */
unsafe fn convert_int_from_base_unit(
    base_value: int64,
    base_unit: c_int,
    value: *mut int64,
    unit: *mut *const c_char,
) {
    let table: *const unit_conversion;

    *unit = null();

    if (base_unit & GUC_UNIT_MEMORY) != 0 {
        table = memory_unit_conversion_table.as_ptr();
    } else {
        table = time_unit_conversion_table.as_ptr();
    }

    let mut i: isize = 0;
    while (*table.offset(i)).unit[0] != 0 {
        if base_unit == (*table.offset(i)).base_unit {
            /*
             * Accept the first conversion that divides the value evenly.  We
             * assume that the conversions for each base unit are ordered from
             * greatest unit to the smallest!
             */
            if (*table.offset(i)).multiplier <= 1.0
                || base_value.wrapping_rem((*table.offset(i)).multiplier as int64) == 0
            {
                *value = rint(base_value as c_double / (*table.offset(i)).multiplier) as int64;
                *unit = (*table.offset(i)).unit.as_ptr();
                break;
            }
        }
        i += 1;
    }

    Assert!(!(*unit).is_null());
}

/*
 * Convert a floating-point value in some base unit to a human-friendly unit.
 *
 * Same as above, except we have to do the math a bit differently, and
 * there's a possibility that we don't find any exact divisor.
 */
unsafe fn convert_real_from_base_unit(
    base_value: c_double,
    base_unit: c_int,
    value: *mut c_double,
    unit: *mut *const c_char,
) {
    let table: *const unit_conversion;

    *unit = null();

    if (base_unit & GUC_UNIT_MEMORY) != 0 {
        table = memory_unit_conversion_table.as_ptr();
    } else {
        table = time_unit_conversion_table.as_ptr();
    }

    let mut i: isize = 0;
    while (*table.offset(i)).unit[0] != 0 {
        if base_unit == (*table.offset(i)).base_unit {
            /*
             * Accept the first conversion that divides the value evenly; or
             * if there is none, use the smallest (last) target unit.
             *
             * What we actually care about here is whether snprintf with "%g"
             * will print the value as an integer, so the obvious test of
             * "*value == rint(*value)" is too strict; roundoff error might
             * make us choose an unreasonably small unit.  As a compromise,
             * accept a divisor that is within 1e-8 of producing an integer.
             */
            *value = base_value / (*table.offset(i)).multiplier;
            *unit = (*table.offset(i)).unit.as_ptr();
            if *value > 0.0 && fabs((rint(*value) / *value) - 1.0) <= 1e-8 {
                break;
            }
        }
        i += 1;
    }

    Assert!(!(*unit).is_null());
}

/*
 * Return the name of a GUC's base unit (e.g. "ms") given its flags.
 * Return NULL if the GUC is unitless.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_config_unit_name(flags: c_int) -> *const c_char {
    pg_func!(get_config_unit_name);
    match flags & GUC_UNIT {
        0 => null(), /* GUC has no units */
        GUC_UNIT_BYTE => c"B".as_ptr(),
        GUC_UNIT_KB => c"kB".as_ptr(),
        GUC_UNIT_MB => c"MB".as_ptr(),
        GUC_UNIT_BLOCKS => {
            static mut bbuf: [c_char; 8] = [0; 8];

            /* initialize if first time through */
            if bbuf[0] == 0 {
                snprintf!(
                    (&raw mut bbuf).cast::<c_char>(),
                    size_of::<[c_char; 8]>(),
                    "%dkB",
                    BLCKSZ / 1024
                );
            }
            (&raw const bbuf).cast::<c_char>()
        }
        GUC_UNIT_XBLOCKS => {
            static mut xbuf: [c_char; 8] = [0; 8];

            /* initialize if first time through */
            if xbuf[0] == 0 {
                snprintf!(
                    (&raw mut xbuf).cast::<c_char>(),
                    size_of::<[c_char; 8]>(),
                    "%dkB",
                    XLOG_BLCKSZ / 1024
                );
            }
            (&raw const xbuf).cast::<c_char>()
        }
        GUC_UNIT_MS => c"ms".as_ptr(),
        GUC_UNIT_S => c"s".as_ptr(),
        GUC_UNIT_MIN => c"min".as_ptr(),
        _ => {
            elog!(ERROR, "unrecognized GUC units value: %d", flags & GUC_UNIT);
            /* return NULL; (unreachable after elog(ERROR)) */
        }
    }
}

/*
 * Try to parse value as an integer.  The accepted formats are the
 * usual decimal, octal, or hexadecimal formats, as well as floating-point
 * formats (which will be rounded to integer after any units conversion).
 * Optionally, the value can be followed by a unit name if "flags" indicates
 * a unit is allowed.
 *
 * If the string parses okay, return true, else false.
 * If okay and result is not NULL, return the value in *result.
 * If not okay and hintmsg is not NULL, *hintmsg is set to a suitable
 * HINT message, or NULL if no hint provided.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parse_int(
    value: *const c_char,
    result: *mut c_int,
    flags: c_int,
    hintmsg: *mut *const c_char,
) -> bool {
    /*
     * We assume here that double is wide enough to represent any integer
     * value with adequate precision.
     */
    let mut val: c_double;
    let mut endptr: *mut c_char = null_mut();

    /* To suppress compiler warnings, always set output params */
    if !result.is_null() {
        *result = 0;
    }
    if !hintmsg.is_null() {
        *hintmsg = null();
    }

    /*
     * Try to parse as an integer (allowing octal or hex input).  If the
     * conversion stops at a decimal point or 'e', or overflows, re-parse as
     * float.  This should work fine as long as we have no unit names starting
     * with 'e'.  If we ever do, the test could be extended to check for a
     * sign or digit after 'e', but for now that's unnecessary.
     */
    *libc::errno() = 0;
    val = strtol(value, &raw mut endptr, 0) as c_double;
    if *endptr == b'.' as c_char
        || *endptr == b'e' as c_char
        || *endptr == b'E' as c_char
        || *libc::errno() == ERANGE
    {
        *libc::errno() = 0;
        val = strtod(value, &raw mut endptr);
    }

    if core::ptr::eq(endptr, value) || *libc::errno() == ERANGE {
        return false; /* no HINT for these cases */
    }

    /* reject NaN (infinities will fail range check below) */
    if isnan(val) != 0 {
        return false; /* treat same as syntax error; no HINT */
    }

    /* allow whitespace between number and unit */
    while isspace(*endptr as c_uchar as c_int) != 0 {
        endptr = endptr.add(1);
    }

    /* Handle possible unit */
    if *endptr != 0 {
        if (flags & GUC_UNIT) == 0 {
            return false; /* this setting does not accept a unit */
        }

        if !convert_to_base_unit(val, endptr, flags & GUC_UNIT, &raw mut val) {
            /* invalid unit, or garbage after the unit; set hint and fail. */
            if !hintmsg.is_null() {
                if (flags & GUC_UNIT_MEMORY) != 0 {
                    *hintmsg = memory_units_hint.as_ptr();
                } else {
                    *hintmsg = time_units_hint.as_ptr();
                }
            }
            return false;
        }
    }

    /* Round to int, then check for overflow */
    val = rint(val);

    if val > INT_MAX as c_double || val < INT_MIN as c_double {
        if !hintmsg.is_null() {
            *hintmsg = /* gettext_noop */ c"Value exceeds integer range.".as_ptr();
        }
        return false;
    }

    if !result.is_null() {
        /* in range: tested just above */
        *result = val as c_int;
    }
    true
}

/*
 * Try to parse value as a floating point number in the usual format.
 * Optionally, the value can be followed by a unit name if "flags" indicates
 * a unit is allowed.
 *
 * If the string parses okay, return true, else false.
 * If okay and result is not NULL, return the value in *result.
 * If not okay and hintmsg is not NULL, *hintmsg is set to a suitable
 * HINT message, or NULL if no hint provided.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parse_real(
    value: *const c_char,
    result: *mut c_double,
    flags: c_int,
    hintmsg: *mut *const c_char,
) -> bool {
    let mut val: c_double;
    let mut endptr: *mut c_char = null_mut();

    /* To suppress compiler warnings, always set output params */
    if !result.is_null() {
        *result = 0.0;
    }
    if !hintmsg.is_null() {
        *hintmsg = null();
    }

    *libc::errno() = 0;
    val = strtod(value, &raw mut endptr);

    if core::ptr::eq(endptr, value) || *libc::errno() == ERANGE {
        return false; /* no HINT for these cases */
    }

    /* reject NaN (infinities will fail range checks later) */
    if isnan(val) != 0 {
        return false; /* treat same as syntax error; no HINT */
    }

    /* allow whitespace between number and unit */
    while isspace(*endptr as c_uchar as c_int) != 0 {
        endptr = endptr.add(1);
    }

    /* Handle possible unit */
    if *endptr != 0 {
        if (flags & GUC_UNIT) == 0 {
            return false; /* this setting does not accept a unit */
        }

        if !convert_to_base_unit(val, endptr, flags & GUC_UNIT, &raw mut val) {
            /* invalid unit, or garbage after the unit; set hint and fail. */
            if !hintmsg.is_null() {
                if (flags & GUC_UNIT_MEMORY) != 0 {
                    *hintmsg = memory_units_hint.as_ptr();
                } else {
                    *hintmsg = time_units_hint.as_ptr();
                }
            }
            return false;
        }
    }

    if !result.is_null() {
        *result = val;
    }
    true
}

/*
 * Lookup the name for an enum option with the selected value.
 * Should only ever be called with known-valid values, so throws
 * an elog(ERROR) if the enum option is not found.
 *
 * The returned string is a pointer to static data and not
 * allocated for modification.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn config_enum_lookup_by_value(
    record: *const config_generic,
    val: c_int,
) -> *const c_char {
    pg_func!(config_enum_lookup_by_value);
    let mut entry: *const config_enum_entry = (*record).__bindgen_anon_1._enum.options;
    while !entry.is_null() && !(*entry).name.is_null() {
        if (*entry).val == val {
            return (*entry).name;
        }
        entry = entry.add(1);
    }

    elog!(
        ERROR,
        "could not find enum option %d for %s",
        val,
        (*record).name
    );
    /* return NULL; (silence compiler: unreachable after elog(ERROR)) */
}

/*
 * Lookup the value for an enum option with the selected name
 * (case-insensitive).
 * If the enum option is found, sets the retval value and returns
 * true. If it's not found, return false and retval is set to 0.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn config_enum_lookup_by_name(
    record: *const config_enum,
    value: *const c_char,
    retval: *mut c_int,
) -> bool {
    let mut entry: *const config_enum_entry = (*record).options;
    while !entry.is_null() && !(*entry).name.is_null() {
        if pg_strcasecmp(value, (*entry).name) == 0 {
            *retval = (*entry).val;
            return true;
        }
        entry = entry.add(1);
    }

    *retval = 0;
    false
}

/*
 * Return a palloc'd string listing all the available options for an enum GUC
 * (excluding hidden ones), separated by the given separator.
 * If prefix is non-NULL, it is added before the first enum value.
 * If suffix is non-NULL, it is added to the end of the string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn config_enum_get_options(
    record: *const config_enum,
    prefix: *const c_char,
    suffix: *const c_char,
    separator: *const c_char,
) -> *mut c_char {
    let mut retstr: StringInfoData = core::mem::zeroed(); /* uninitialized in the C */
    let seplen: c_int;

    initStringInfo(&raw mut retstr);
    appendStringInfoString(&raw mut retstr, prefix);

    seplen = strlen(separator) as c_int;
    let mut entry: *const config_enum_entry = (*record).options;
    while !entry.is_null() && !(*entry).name.is_null() {
        if !(*entry).hidden {
            appendStringInfoString(&raw mut retstr, (*entry).name);
            appendBinaryStringInfo(&raw mut retstr, separator as *const c_void, seplen);
        }
        entry = entry.add(1);
    }

    /*
     * All the entries may have been hidden, leaving the string empty if no
     * prefix was given. This indicates a broken GUC setup, since there is no
     * use for an enum without any values, so we just check to make sure we
     * don't write to invalid memory instead of actually trying to do
     * something smart with it.
     */
    if retstr.len >= seplen {
        /* Replace final separator */
        *retstr.data.offset((retstr.len - seplen) as isize) = 0;
        retstr.len -= seplen;
    }

    appendStringInfoString(&raw mut retstr, suffix);

    retstr.data
}

/*
 * Parse and validate a proposed value for the specified configuration
 * parameter.
 *
 * This does built-in checks (such as range limits for an integer parameter)
 * and also calls any check hook the parameter may have.
 *
 * record: GUC variable's info record
 * value: proposed value, as a string
 * source: identifies source of value (check hooks may need this)
 * elevel: level to log any error reports at
 * newval: on success, converted parameter value is returned here
 * newextra: on success, receives any "extra" data returned by check hook
 *	(caller must initialize *newextra to NULL)
 *
 * Returns true if OK, false if not (or throws error, if elevel >= ERROR)
 */
unsafe fn parse_and_validate_value(
    record: *const config_generic,
    value: *const c_char,
    source: GucSource,
    elevel: c_int,
    newval: *mut config_var_val,
    newextra: *mut *mut c_void,
) -> bool {
    pg_func!(parse_and_validate_value);
    match (*record).vartype {
        PGC_BOOL => {
            if !parse_bool(value, &raw mut (*newval).boolval) {
                ereport!(
                    elevel,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("parameter \"%s\" requires a Boolean value", (*record).name)
                );
                return false;
            }

            if !call_bool_check_hook(record, &raw mut (*newval).boolval, newextra, source, elevel) {
                return false;
            }
        }
        PGC_INT => {
            let conf: *const config_int = &raw const (*record).__bindgen_anon_1._int;
            let mut hintmsg: *const c_char = null();

            if !parse_int(
                value,
                &raw mut (*newval).intval,
                (*record).flags,
                &raw mut hintmsg,
            ) {
                ereport!(
                    elevel,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "invalid value for parameter \"%s\": \"%s\"",
                        (*record).name,
                        value
                    ),
                    if !hintmsg.is_null() {
                        errhint!("%s", gettext(hintmsg))
                    } else {
                        0
                    }
                );
                return false;
            }

            if (*newval).intval < (*conf).min || (*newval).intval > (*conf).max {
                let mut unit: *const c_char = get_config_unit_name((*record).flags);
                let unitspace: *const c_char;

                if !unit.is_null() {
                    unitspace = c" ".as_ptr();
                } else {
                    unitspace = c"".as_ptr();
                    unit = unitspace;
                }

                ereport!(
                    elevel,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "%d%s%s is outside the valid range for parameter \"%s\" (%d%s%s .. %d%s%s)",
                        (*newval).intval,
                        unitspace,
                        unit,
                        (*record).name,
                        (*conf).min,
                        unitspace,
                        unit,
                        (*conf).max,
                        unitspace,
                        unit
                    )
                );
                return false;
            }

            if !call_int_check_hook(record, &raw mut (*newval).intval, newextra, source, elevel) {
                return false;
            }
        }
        PGC_REAL => {
            let conf: *const config_real = &raw const (*record).__bindgen_anon_1._real;
            let mut hintmsg: *const c_char = null();

            if !parse_real(
                value,
                &raw mut (*newval).realval,
                (*record).flags,
                &raw mut hintmsg,
            ) {
                ereport!(
                    elevel,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "invalid value for parameter \"%s\": \"%s\"",
                        (*record).name,
                        value
                    ),
                    if !hintmsg.is_null() {
                        errhint!("%s", gettext(hintmsg))
                    } else {
                        0
                    }
                );
                return false;
            }

            if (*newval).realval < (*conf).min || (*newval).realval > (*conf).max {
                let mut unit: *const c_char = get_config_unit_name((*record).flags);
                let unitspace: *const c_char;

                if !unit.is_null() {
                    unitspace = c" ".as_ptr();
                } else {
                    unitspace = c"".as_ptr();
                    unit = unitspace;
                }

                ereport!(
                    elevel,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "%g%s%s is outside the valid range for parameter \"%s\" (%g%s%s .. %g%s%s)",
                        (*newval).realval,
                        unitspace,
                        unit,
                        (*record).name,
                        (*conf).min,
                        unitspace,
                        unit,
                        (*conf).max,
                        unitspace,
                        unit
                    )
                );
                return false;
            }

            if !call_real_check_hook(record, &raw mut (*newval).realval, newextra, source, elevel) {
                return false;
            }
        }
        PGC_STRING => {
            /*
             * The value passed by the caller could be transient, so we
             * always strdup it.
             */
            (*newval).stringval = guc_strdup(elevel, value);
            if (*newval).stringval.is_null() {
                return false;
            }

            /*
             * The only built-in "parsing" check we have is to apply
             * truncation if GUC_IS_NAME.
             */
            if ((*record).flags & GUC_IS_NAME) != 0 {
                truncate_identifier(
                    (*newval).stringval,
                    strlen((*newval).stringval) as c_int,
                    true,
                );
            }

            if !call_string_check_hook(
                record,
                &raw mut (*newval).stringval,
                newextra,
                source,
                elevel,
            ) {
                guc_free((*newval).stringval as *mut c_void);
                (*newval).stringval = null_mut();
                return false;
            }
        }
        PGC_ENUM => {
            let conf: *const config_enum = &raw const (*record).__bindgen_anon_1._enum;

            if !config_enum_lookup_by_name(conf, value, &raw mut (*newval).enumval) {
                let hintmsg: *mut c_char;

                hintmsg = config_enum_get_options(
                    conf,
                    gettext(c"Available values: ".as_ptr()),
                    /*
                     * translator: This is the terminator of a list of entity
                     * names.
                     */
                    gettext(c".".as_ptr()),
                    /*
                     * translator: This is a separator in a list of entity
                     * names.
                     */
                    gettext(c", ".as_ptr()),
                );

                ereport!(
                    elevel,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "invalid value for parameter \"%s\": \"%s\"",
                        (*record).name,
                        value
                    ),
                    if !hintmsg.is_null() {
                        errhint!("%s", hintmsg)
                    } else {
                        0
                    }
                );

                if !hintmsg.is_null() {
                    pfree(hintmsg as *mut c_void);
                }
                return false;
            }

            if !call_enum_check_hook(record, &raw mut (*newval).enumval, newextra, source, elevel) {
                return false;
            }
        }
        _ => {}
    }

    true
}

/*
 * set_config_option: sets option `name' to given value.
 *
 * The value should be a string, which will be parsed and converted to
 * the appropriate data type.  The context and source parameters indicate
 * in which context this function is being called, so that it can apply the
 * access restrictions properly.
 *
 * If value is NULL, set the option to its default value (normally the
 * reset_val, but if source == PGC_S_DEFAULT we instead use the boot_val).
 *
 * action indicates whether to set the value globally in the session, locally
 * to the current top transaction, or just for the duration of a function call.
 *
 * If changeVal is false then don't really set the option but do all
 * the checks to see if it would work.
 *
 * elevel should normally be passed as zero, allowing this function to make
 * its standard choice of ereport level.  However some callers need to be
 * able to override that choice; they should pass the ereport level to use.
 *
 * is_reload should be true only when called from read_nondefault_variables()
 * or RestoreGUCState(), where we are trying to load some other process's
 * GUC settings into a new process.
 *
 * Return value:
 *	+1: the value is valid and was successfully applied.
 *	0:	the name or value is invalid, or it's invalid to try to set
 *		this GUC now; but elevel was less than ERROR (see below).
 *	-1: no error detected, but the value was not applied, either
 *		because changeVal is false or there is some overriding setting.
 *
 * If there is an error (non-existing option, invalid value, etc) then an
 * ereport(ERROR) is thrown *unless* this is called for a source for which
 * we don't want an ERROR (currently, those are defaults, the config file,
 * and per-database or per-user settings, as well as callers who specify
 * a less-than-ERROR elevel).  In those cases we write a suitable error
 * message via ereport() and return 0.
 *
 * See also SetConfigOption for an external interface.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn set_config_option(
    name: *const c_char,
    value: *const c_char,
    context: GucContext,
    source: GucSource,
    action: GucAction,
    changeVal: bool,
    elevel: c_int,
    is_reload: bool,
) -> c_int {
    let srole: Oid;

    /*
     * Non-interactive sources should be treated as having all privileges,
     * except for PGC_S_CLIENT.  Note in particular that this is true for
     * pg_db_role_setting sources (PGC_S_GLOBAL etc): we assume a suitable
     * privilege check was done when the pg_db_role_setting entry was made.
     */
    if source >= PGC_S_INTERACTIVE || source == PGC_S_CLIENT {
        srole = GetUserId();
    } else {
        srole = BOOTSTRAP_SUPERUSERID as Oid;
    }

    set_config_with_handle(
        name,
        null_mut(),
        value,
        context,
        source,
        srole,
        action,
        changeVal,
        elevel,
        is_reload,
    )
}

/*
 * set_config_option_ext: sets option `name' to given value.
 *
 * This API adds the ability to explicitly specify which role OID
 * is considered to be setting the value.  Most external callers can use
 * set_config_option() and let it determine that based on the GucSource,
 * but there are a few that are supplying a value that was determined
 * in some special way and need to override the decision.  Also, when
 * restoring a previously-assigned value, it's important to supply the
 * same role OID that set the value originally; so all guc.c callers
 * that are doing that type of thing need to call this directly.
 *
 * Generally, srole should be GetUserId() when the source is a SQL operation,
 * or BOOTSTRAP_SUPERUSERID if the source is a config file or similar.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn set_config_option_ext(
    name: *const c_char,
    value: *const c_char,
    context: GucContext,
    source: GucSource,
    srole: Oid,
    action: GucAction,
    changeVal: bool,
    elevel: c_int,
    is_reload: bool,
) -> c_int {
    set_config_with_handle(
        name,
        null_mut(),
        value,
        context,
        source,
        srole,
        action,
        changeVal,
        elevel,
        is_reload,
    )
}

/*
 * set_config_with_handle: sets option `name' to given value.
 *
 * This API adds the ability to pass a 'handle' argument, which can be
 * obtained by the caller from get_config_handle().  NULL has no effect,
 * but a non-null value avoids the need to search the GUC tables.
 *
 * This should be used by callers which repeatedly set the same config
 * option(s), and want to avoid the overhead of a hash lookup each time.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn set_config_with_handle(
    name: *const c_char,
    handle: *mut config_handle,
    value: *const c_char,
    mut context: GucContext,
    mut source: GucSource,
    mut srole: Oid,
    action: GucAction,
    mut changeVal: bool,
    mut elevel: c_int,
    is_reload: bool,
) -> c_int {
    pg_func!(set_config_with_handle);
    let record: *mut config_generic;
    let mut newval_union: config_var_val = core::mem::zeroed(); /* uninitialized in the C */
    let mut newextra: *mut c_void = null_mut();
    let mut prohibitValueChange: bool = false;
    let makeDefault: bool;

    if elevel == 0 {
        if source == PGC_S_DEFAULT || source == PGC_S_FILE {
            /*
             * To avoid cluttering the log, only the postmaster bleats loudly
             * about problems with the config file.
             */
            elevel = if IsUnderPostmaster { DEBUG3 } else { LOG };
        } else if source == PGC_S_GLOBAL
            || source == PGC_S_DATABASE
            || source == PGC_S_USER
            || source == PGC_S_DATABASE_USER
        {
            elevel = WARNING;
        } else {
            elevel = ERROR;
        }
    }

    /* if handle is specified, no need to look up option */
    if handle.is_null() {
        record = find_option(name, true, false, elevel);
        if record.is_null() {
            return 0;
        }
    } else {
        record = handle;
    }

    /*
     * GUC_ACTION_SAVE changes are acceptable during a parallel operation,
     * because the current worker will also pop the change.  We're probably
     * dealing with a function having a proconfig entry.  Only the function's
     * body should observe the change, and peer workers do not share in the
     * execution of a function call started by this worker.
     *
     * Also allow normal setting if the GUC is marked GUC_ALLOW_IN_PARALLEL.
     *
     * Other changes might need to affect other workers, so forbid them. Note,
     * that parallel autovacuum leader is an exception because cost-based
     * delays need to be affected to parallel autovacuum workers. These
     * parameters are propagated to its workers during parallel vacuum (see
     * vacuumparallel.c for details). All other changes will affect only the
     * parallel autovacuum leader.
     */
    if IsInParallelMode()
        && !AmAutoVacuumWorkerProcess()
        && changeVal
        && action != GUC_ACTION_SAVE
        && ((*record).flags & GUC_ALLOW_IN_PARALLEL) == 0
    {
        ereport!(
            elevel,
            errcode(ERRCODE_INVALID_TRANSACTION_STATE),
            errmsg!(
                "parameter \"%s\" cannot be set during a parallel operation",
                (*record).name
            )
        );
        return 0;
    }

    /*
     * Check if the option can be set at this time. See guc.h for the precise
     * rules.
     */
    match (*record).context {
        PGC_INTERNAL => {
            if context != PGC_INTERNAL {
                ereport!(
                    elevel,
                    errcode(ERRCODE_CANT_CHANGE_RUNTIME_PARAM),
                    errmsg!("parameter \"%s\" cannot be changed", (*record).name)
                );
                return 0;
            }
        }
        PGC_POSTMASTER => {
            if context == PGC_SIGHUP {
                /*
                 * We are re-reading a PGC_POSTMASTER variable from
                 * postgresql.conf.  We can't change the setting, so we should
                 * give a warning if the DBA tries to change it.  However,
                 * because of variant formats, canonicalization by check
                 * hooks, etc, we can't just compare the given string directly
                 * to what's stored.  Set a flag to check below after we have
                 * the final storable value.
                 */
                prohibitValueChange = true;
            } else if context != PGC_POSTMASTER {
                ereport!(
                    elevel,
                    errcode(ERRCODE_CANT_CHANGE_RUNTIME_PARAM),
                    errmsg!(
                        "parameter \"%s\" cannot be changed without restarting the server",
                        (*record).name
                    )
                );
                return 0;
            }
        }
        PGC_SIGHUP => {
            if context != PGC_SIGHUP && context != PGC_POSTMASTER {
                ereport!(
                    elevel,
                    errcode(ERRCODE_CANT_CHANGE_RUNTIME_PARAM),
                    errmsg!("parameter \"%s\" cannot be changed now", (*record).name)
                );
                return 0;
            }

            /*
             * Hmm, the idea of the SIGHUP context is "ought to be global, but
             * can be changed after postmaster start". But there's nothing
             * that prevents a crafty administrator from sending SIGHUP
             * signals to individual backends only.
             */
        }
        /*
         * PGC_SU_BACKEND falls through to PGC_BACKEND in the C: one arm,
         * with the PGC_SU_BACKEND part under a test of the label.
         */
        PGC_SU_BACKEND | PGC_BACKEND => {
            if (*record).context == PGC_SU_BACKEND && context == PGC_BACKEND {
                /*
                 * Check whether the requesting user has been granted
                 * privilege to set this GUC.
                 */
                let aclresult: AclResult;

                aclresult = pg_parameter_aclcheck((*record).name, srole, ACL_SET as AclMode);
                if aclresult != ACLCHECK_OK {
                    /* No granted privilege */
                    ereport!(
                        elevel,
                        errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                        errmsg!("permission denied to set parameter \"%s\"", (*record).name)
                    );
                    return 0;
                }
            }
            /* fall through to process the same as PGC_BACKEND */
            /* pg_fallthrough; */
            if context == PGC_SIGHUP {
                /*
                 * If a PGC_BACKEND or PGC_SU_BACKEND parameter is changed in
                 * the config file, we want to accept the new value in the
                 * postmaster (whence it will propagate to
                 * subsequently-started backends), but ignore it in existing
                 * backends.  This is a tad klugy, but necessary because we
                 * don't re-read the config file during backend start.
                 *
                 * However, if changeVal is false then plow ahead anyway since
                 * we are trying to find out if the value is potentially good,
                 * not actually use it.
                 *
                 * In EXEC_BACKEND builds, this works differently: we load all
                 * non-default settings from the CONFIG_EXEC_PARAMS file
                 * during backend start.  In that case we must accept
                 * PGC_SIGHUP settings, so as to have the same value as if
                 * we'd forked from the postmaster.  This can also happen when
                 * using RestoreGUCState() within a background worker that
                 * needs to have the same settings as the user backend that
                 * started it. is_reload will be true when either situation
                 * applies.
                 */
                if IsUnderPostmaster && changeVal && !is_reload {
                    return -1;
                }
            } else if context != PGC_POSTMASTER
                && context != PGC_BACKEND
                && context != PGC_SU_BACKEND
                && source != PGC_S_CLIENT
            {
                ereport!(
                    elevel,
                    errcode(ERRCODE_CANT_CHANGE_RUNTIME_PARAM),
                    errmsg!(
                        "parameter \"%s\" cannot be set after connection start",
                        (*record).name
                    )
                );
                return 0;
            }
        }
        PGC_SUSET => {
            if context == PGC_USERSET || context == PGC_BACKEND {
                /*
                 * Check whether the requesting user has been granted
                 * privilege to set this GUC.
                 */
                let aclresult: AclResult;

                aclresult = pg_parameter_aclcheck((*record).name, srole, ACL_SET as AclMode);
                if aclresult != ACLCHECK_OK {
                    /* No granted privilege */
                    ereport!(
                        elevel,
                        errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                        errmsg!("permission denied to set parameter \"%s\"", (*record).name)
                    );
                    return 0;
                }
            }
        }
        PGC_USERSET => { /* always okay */ }
        _ => {}
    }

    /*
     * Disallow changing GUC_NOT_WHILE_SEC_REST values if we are inside a
     * security restriction context.  We can reject this regardless of the GUC
     * context or source, mainly because sources that it might be reasonable
     * to override for won't be seen while inside a function.
     *
     * Note: variables marked GUC_NOT_WHILE_SEC_REST should usually be marked
     * GUC_NO_RESET_ALL as well, because ResetAllOptions() doesn't check this.
     * An exception might be made if the reset value is assumed to be "safe".
     *
     * Note: this flag is currently used for "session_authorization" and
     * "role".  We need to prohibit changing these inside a local userid
     * context because when we exit it, GUC won't be notified, leaving things
     * out of sync.  (This could be fixed by forcing a new GUC nesting level,
     * but that would change behavior in possibly-undesirable ways.)  Also, we
     * prohibit changing these in a security-restricted operation because
     * otherwise RESET could be used to regain the session user's privileges.
     */
    if ((*record).flags & GUC_NOT_WHILE_SEC_REST) != 0 {
        if InLocalUserIdChange() {
            /*
             * Phrasing of this error message is historical, but it's the most
             * common case.
             */
            ereport!(
                elevel,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!(
                    "cannot set parameter \"%s\" within security-definer function",
                    (*record).name
                )
            );
            return 0;
        }
        if InSecurityRestrictedOperation() {
            ereport!(
                elevel,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!(
                    "cannot set parameter \"%s\" within security-restricted operation",
                    (*record).name
                )
            );
            return 0;
        }
    }

    /* Disallow resetting and saving GUC_NO_RESET values */
    if ((*record).flags & GUC_NO_RESET) != 0 {
        if value.is_null() {
            ereport!(
                elevel,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("parameter \"%s\" cannot be reset", (*record).name)
            );
            return 0;
        }
        if action == GUC_ACTION_SAVE {
            ereport!(
                elevel,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "parameter \"%s\" cannot be set locally in functions",
                    (*record).name
                )
            );
            return 0;
        }
    }

    /*
     * Should we set reset/stacked values?	(If so, the behavior is not
     * transactional.)	This is done either when we get a default value from
     * the database's/user's/client's default settings or when we reset a
     * value to its default.
     */
    makeDefault =
        changeVal && (source <= PGC_S_OVERRIDE) && (!value.is_null() || source == PGC_S_DEFAULT);

    /*
     * Ignore attempted set if overridden by previously processed setting.
     * However, if changeVal is false then plow ahead anyway since we are
     * trying to find out if the value is potentially good, not actually use
     * it. Also keep going if makeDefault is true, since we may want to set
     * the reset/stacked values even if we can't set the variable itself.
     */
    if (*record).source > source {
        if changeVal && !makeDefault {
            elog!(
                DEBUG3,
                "\"%s\": setting ignored because previous source is higher priority",
                (*record).name
            );
            return -1;
        }
        changeVal = false;
    }

    /*
     * Evaluate value and set variable.
     */
    match (*record).vartype {
        PGC_BOOL => {
            let conf: *mut config_bool = &raw mut (*record).__bindgen_anon_1._bool;

            /* #define newval (newval_union.boolval) */

            if !value.is_null() {
                if !parse_and_validate_value(
                    record,
                    value,
                    source,
                    elevel,
                    &raw mut newval_union,
                    &raw mut newextra,
                ) {
                    return 0;
                }
            } else if source == PGC_S_DEFAULT {
                newval_union.boolval = (*conf).boot_val;
                if !call_bool_check_hook(
                    record,
                    &raw mut newval_union.boolval,
                    &raw mut newextra,
                    source,
                    elevel,
                ) {
                    return 0;
                }
            } else {
                newval_union.boolval = (*conf).reset_val;
                newextra = (*record).reset_extra;
                source = (*record).reset_source;
                context = (*record).reset_scontext;
                srole = (*record).reset_srole;
            }

            if prohibitValueChange {
                /* Release newextra, unless it's reset_extra */
                if !newextra.is_null() && !extra_field_used(record, newextra) {
                    guc_free(newextra);
                }

                if *(*conf).variable != newval_union.boolval {
                    (*record).status |= GUC_PENDING_RESTART;
                    ereport!(
                        elevel,
                        errcode(ERRCODE_CANT_CHANGE_RUNTIME_PARAM),
                        errmsg!(
                            "parameter \"%s\" cannot be changed without restarting the server",
                            (*record).name
                        )
                    );
                    return 0;
                }
                (*record).status &= !GUC_PENDING_RESTART;
                return -1;
            }

            if changeVal {
                /* Save old value to support transaction abort */
                if !makeDefault {
                    push_old_value(record, action);
                }

                if (*conf).assign_hook.is_some() {
                    (*conf).assign_hook.unwrap_unchecked()(newval_union.boolval, newextra);
                }
                *(*conf).variable = newval_union.boolval;
                set_extra_field(record, &raw mut (*record).extra, newextra);
                set_guc_source(record, source);
                (*record).scontext = context;
                (*record).srole = srole;
            }
            if makeDefault {
                if (*record).reset_source <= source {
                    (*conf).reset_val = newval_union.boolval;
                    set_extra_field(record, &raw mut (*record).reset_extra, newextra);
                    (*record).reset_source = source;
                    (*record).reset_scontext = context;
                    (*record).reset_srole = srole;
                }
                let mut stack: *mut GucStack = (*record).stack;
                while !stack.is_null() {
                    if (*stack).source <= source {
                        (*stack).prior.val.boolval = newval_union.boolval;
                        set_extra_field(record, &raw mut (*stack).prior.extra, newextra);
                        (*stack).source = source;
                        (*stack).scontext = context;
                        (*stack).srole = srole;
                    }
                    stack = (*stack).prev;
                }
            }

            /* Perhaps we didn't install newextra anywhere */
            if !newextra.is_null() && !extra_field_used(record, newextra) {
                guc_free(newextra);
            }

            /* #undef newval */
        }

        PGC_INT => {
            let conf: *mut config_int = &raw mut (*record).__bindgen_anon_1._int;

            /* #define newval (newval_union.intval) */

            if !value.is_null() {
                if !parse_and_validate_value(
                    record,
                    value,
                    source,
                    elevel,
                    &raw mut newval_union,
                    &raw mut newextra,
                ) {
                    return 0;
                }
            } else if source == PGC_S_DEFAULT {
                newval_union.intval = (*conf).boot_val;
                if !call_int_check_hook(
                    record,
                    &raw mut newval_union.intval,
                    &raw mut newextra,
                    source,
                    elevel,
                ) {
                    return 0;
                }
            } else {
                newval_union.intval = (*conf).reset_val;
                newextra = (*record).reset_extra;
                source = (*record).reset_source;
                context = (*record).reset_scontext;
                srole = (*record).reset_srole;
            }

            if prohibitValueChange {
                /* Release newextra, unless it's reset_extra */
                if !newextra.is_null() && !extra_field_used(record, newextra) {
                    guc_free(newextra);
                }

                if *(*conf).variable != newval_union.intval {
                    (*record).status |= GUC_PENDING_RESTART;
                    ereport!(
                        elevel,
                        errcode(ERRCODE_CANT_CHANGE_RUNTIME_PARAM),
                        errmsg!(
                            "parameter \"%s\" cannot be changed without restarting the server",
                            (*record).name
                        )
                    );
                    return 0;
                }
                (*record).status &= !GUC_PENDING_RESTART;
                return -1;
            }

            if changeVal {
                /* Save old value to support transaction abort */
                if !makeDefault {
                    push_old_value(record, action);
                }

                if (*conf).assign_hook.is_some() {
                    (*conf).assign_hook.unwrap_unchecked()(newval_union.intval, newextra);
                }
                *(*conf).variable = newval_union.intval;
                set_extra_field(record, &raw mut (*record).extra, newextra);
                set_guc_source(record, source);
                (*record).scontext = context;
                (*record).srole = srole;
            }
            if makeDefault {
                if (*record).reset_source <= source {
                    (*conf).reset_val = newval_union.intval;
                    set_extra_field(record, &raw mut (*record).reset_extra, newextra);
                    (*record).reset_source = source;
                    (*record).reset_scontext = context;
                    (*record).reset_srole = srole;
                }
                let mut stack: *mut GucStack = (*record).stack;
                while !stack.is_null() {
                    if (*stack).source <= source {
                        (*stack).prior.val.intval = newval_union.intval;
                        set_extra_field(record, &raw mut (*stack).prior.extra, newextra);
                        (*stack).source = source;
                        (*stack).scontext = context;
                        (*stack).srole = srole;
                    }
                    stack = (*stack).prev;
                }
            }

            /* Perhaps we didn't install newextra anywhere */
            if !newextra.is_null() && !extra_field_used(record, newextra) {
                guc_free(newextra);
            }

            /* #undef newval */
        }

        PGC_REAL => {
            let conf: *mut config_real = &raw mut (*record).__bindgen_anon_1._real;

            /* #define newval (newval_union.realval) */

            if !value.is_null() {
                if !parse_and_validate_value(
                    record,
                    value,
                    source,
                    elevel,
                    &raw mut newval_union,
                    &raw mut newextra,
                ) {
                    return 0;
                }
            } else if source == PGC_S_DEFAULT {
                newval_union.realval = (*conf).boot_val;
                if !call_real_check_hook(
                    record,
                    &raw mut newval_union.realval,
                    &raw mut newextra,
                    source,
                    elevel,
                ) {
                    return 0;
                }
            } else {
                newval_union.realval = (*conf).reset_val;
                newextra = (*record).reset_extra;
                source = (*record).reset_source;
                context = (*record).reset_scontext;
                srole = (*record).reset_srole;
            }

            if prohibitValueChange {
                /* Release newextra, unless it's reset_extra */
                if !newextra.is_null() && !extra_field_used(record, newextra) {
                    guc_free(newextra);
                }

                if *(*conf).variable != newval_union.realval {
                    (*record).status |= GUC_PENDING_RESTART;
                    ereport!(
                        elevel,
                        errcode(ERRCODE_CANT_CHANGE_RUNTIME_PARAM),
                        errmsg!(
                            "parameter \"%s\" cannot be changed without restarting the server",
                            (*record).name
                        )
                    );
                    return 0;
                }
                (*record).status &= !GUC_PENDING_RESTART;
                return -1;
            }

            if changeVal {
                /* Save old value to support transaction abort */
                if !makeDefault {
                    push_old_value(record, action);
                }

                if (*conf).assign_hook.is_some() {
                    (*conf).assign_hook.unwrap_unchecked()(newval_union.realval, newextra);
                }
                *(*conf).variable = newval_union.realval;
                set_extra_field(record, &raw mut (*record).extra, newextra);
                set_guc_source(record, source);
                (*record).scontext = context;
                (*record).srole = srole;
            }
            if makeDefault {
                if (*record).reset_source <= source {
                    (*conf).reset_val = newval_union.realval;
                    set_extra_field(record, &raw mut (*record).reset_extra, newextra);
                    (*record).reset_source = source;
                    (*record).reset_scontext = context;
                    (*record).reset_srole = srole;
                }
                let mut stack: *mut GucStack = (*record).stack;
                while !stack.is_null() {
                    if (*stack).source <= source {
                        (*stack).prior.val.realval = newval_union.realval;
                        set_extra_field(record, &raw mut (*stack).prior.extra, newextra);
                        (*stack).source = source;
                        (*stack).scontext = context;
                        (*stack).srole = srole;
                    }
                    stack = (*stack).prev;
                }
            }

            /* Perhaps we didn't install newextra anywhere */
            if !newextra.is_null() && !extra_field_used(record, newextra) {
                guc_free(newextra);
            }

            /* #undef newval */
        }

        PGC_STRING => {
            let conf: *mut config_string = &raw mut (*record).__bindgen_anon_1._string;
            let orig_context: GucContext = context;
            let orig_source: GucSource = source;
            let orig_srole: Oid = srole;

            /* #define newval (newval_union.stringval) */

            if !value.is_null() {
                if !parse_and_validate_value(
                    record,
                    value,
                    source,
                    elevel,
                    &raw mut newval_union,
                    &raw mut newextra,
                ) {
                    return 0;
                }
            } else if source == PGC_S_DEFAULT {
                /* non-NULL boot_val must always get strdup'd */
                if !(*conf).boot_val.is_null() {
                    newval_union.stringval = guc_strdup(elevel, (*conf).boot_val);
                    if newval_union.stringval.is_null() {
                        return 0;
                    }
                } else {
                    newval_union.stringval = null_mut();
                }

                if !call_string_check_hook(
                    record,
                    &raw mut newval_union.stringval,
                    &raw mut newextra,
                    source,
                    elevel,
                ) {
                    guc_free(newval_union.stringval as *mut c_void);
                    return 0;
                }
            } else {
                /*
                 * strdup not needed, since reset_val is already under
                 * guc.c's control
                 */
                newval_union.stringval = (*conf).reset_val;
                newextra = (*record).reset_extra;
                source = (*record).reset_source;
                context = (*record).reset_scontext;
                srole = (*record).reset_srole;
            }

            if prohibitValueChange {
                let newval_different: bool;

                /* newval shouldn't be NULL, so we're a bit sloppy here */
                newval_different = (*(*conf).variable).is_null()
                    || newval_union.stringval.is_null()
                    || strcmp(*(*conf).variable, newval_union.stringval) != 0;

                /* Release newval, unless it's reset_val */
                if !newval_union.stringval.is_null()
                    && !string_field_used(record, newval_union.stringval)
                {
                    guc_free(newval_union.stringval as *mut c_void);
                }
                /* Release newextra, unless it's reset_extra */
                if !newextra.is_null() && !extra_field_used(record, newextra) {
                    guc_free(newextra);
                }

                if newval_different {
                    (*record).status |= GUC_PENDING_RESTART;
                    ereport!(
                        elevel,
                        errcode(ERRCODE_CANT_CHANGE_RUNTIME_PARAM),
                        errmsg!(
                            "parameter \"%s\" cannot be changed without restarting the server",
                            (*record).name
                        )
                    );
                    return 0;
                }
                (*record).status &= !GUC_PENDING_RESTART;
                return -1;
            }

            if changeVal {
                /* Save old value to support transaction abort */
                if !makeDefault {
                    push_old_value(record, action);
                }

                if (*conf).assign_hook.is_some() {
                    (*conf).assign_hook.unwrap_unchecked()(newval_union.stringval, newextra);
                }
                set_string_field(record, (*conf).variable, newval_union.stringval);
                set_extra_field(record, &raw mut (*record).extra, newextra);
                set_guc_source(record, source);
                (*record).scontext = context;
                (*record).srole = srole;

                /*
                 * Ugly hack: during SET session_authorization, forcibly
                 * do SET ROLE NONE with the same context/source/etc, so
                 * that the effects will have identical lifespan.  This is
                 * required by the SQL spec, and it's not possible to do
                 * it within the variable's check hook or assign hook
                 * because our APIs for those don't pass enough info.
                 * However, don't do it if is_reload: in that case we
                 * expect that if "role" isn't supposed to be default, it
                 * has been or will be set by a separate reload action.
                 *
                 * Also, for the call from InitializeSessionUserId with
                 * source == PGC_S_OVERRIDE, use PGC_S_DYNAMIC_DEFAULT for
                 * "role"'s source, so that it's still possible to set
                 * "role" from pg_db_role_setting entries.  (See notes in
                 * InitializeSessionUserId before changing this.)
                 *
                 * A fine point: for RESET session_authorization, we do
                 * "RESET role" not "SET ROLE NONE" (by passing down NULL
                 * rather than "none" for the value).  This would have the
                 * same effects in typical cases, but if the reset value
                 * of "role" is not "none" it seems better to revert to
                 * that.
                 */
                if !is_reload && strcmp((*record).name, c"session_authorization".as_ptr()) == 0 {
                    let _ = set_config_with_handle(
                        c"role".as_ptr(),
                        null_mut(),
                        if !value.is_null() {
                            c"none".as_ptr()
                        } else {
                            null()
                        },
                        orig_context,
                        if orig_source == PGC_S_OVERRIDE {
                            PGC_S_DYNAMIC_DEFAULT
                        } else {
                            orig_source
                        },
                        orig_srole,
                        action,
                        true,
                        elevel,
                        false,
                    );
                }
            }

            if makeDefault {
                if (*record).reset_source <= source {
                    set_string_field(record, &raw mut (*conf).reset_val, newval_union.stringval);
                    set_extra_field(record, &raw mut (*record).reset_extra, newextra);
                    (*record).reset_source = source;
                    (*record).reset_scontext = context;
                    (*record).reset_srole = srole;
                }
                let mut stack: *mut GucStack = (*record).stack;
                while !stack.is_null() {
                    if (*stack).source <= source {
                        set_string_field(
                            record,
                            &raw mut (*stack).prior.val.stringval,
                            newval_union.stringval,
                        );
                        set_extra_field(record, &raw mut (*stack).prior.extra, newextra);
                        (*stack).source = source;
                        (*stack).scontext = context;
                        (*stack).srole = srole;
                    }
                    stack = (*stack).prev;
                }
            }

            /* Perhaps we didn't install newval anywhere */
            if !newval_union.stringval.is_null()
                && !string_field_used(record, newval_union.stringval)
            {
                guc_free(newval_union.stringval as *mut c_void);
            }
            /* Perhaps we didn't install newextra anywhere */
            if !newextra.is_null() && !extra_field_used(record, newextra) {
                guc_free(newextra);
            }

            /* #undef newval */
        }

        PGC_ENUM => {
            let conf: *mut config_enum = &raw mut (*record).__bindgen_anon_1._enum;

            /* #define newval (newval_union.enumval) */

            if !value.is_null() {
                if !parse_and_validate_value(
                    record,
                    value,
                    source,
                    elevel,
                    &raw mut newval_union,
                    &raw mut newextra,
                ) {
                    return 0;
                }
            } else if source == PGC_S_DEFAULT {
                newval_union.enumval = (*conf).boot_val;
                if !call_enum_check_hook(
                    record,
                    &raw mut newval_union.enumval,
                    &raw mut newextra,
                    source,
                    elevel,
                ) {
                    return 0;
                }
            } else {
                newval_union.enumval = (*conf).reset_val;
                newextra = (*record).reset_extra;
                source = (*record).reset_source;
                context = (*record).reset_scontext;
                srole = (*record).reset_srole;
            }

            if prohibitValueChange {
                /* Release newextra, unless it's reset_extra */
                if !newextra.is_null() && !extra_field_used(record, newextra) {
                    guc_free(newextra);
                }

                if *(*conf).variable != newval_union.enumval {
                    (*record).status |= GUC_PENDING_RESTART;
                    ereport!(
                        elevel,
                        errcode(ERRCODE_CANT_CHANGE_RUNTIME_PARAM),
                        errmsg!(
                            "parameter \"%s\" cannot be changed without restarting the server",
                            (*record).name
                        )
                    );
                    return 0;
                }
                (*record).status &= !GUC_PENDING_RESTART;
                return -1;
            }

            if changeVal {
                /* Save old value to support transaction abort */
                if !makeDefault {
                    push_old_value(record, action);
                }

                if (*conf).assign_hook.is_some() {
                    (*conf).assign_hook.unwrap_unchecked()(newval_union.enumval, newextra);
                }
                *(*conf).variable = newval_union.enumval;
                set_extra_field(record, &raw mut (*record).extra, newextra);
                set_guc_source(record, source);
                (*record).scontext = context;
                (*record).srole = srole;
            }
            if makeDefault {
                if (*record).reset_source <= source {
                    (*conf).reset_val = newval_union.enumval;
                    set_extra_field(record, &raw mut (*record).reset_extra, newextra);
                    (*record).reset_source = source;
                    (*record).reset_scontext = context;
                    (*record).reset_srole = srole;
                }
                let mut stack: *mut GucStack = (*record).stack;
                while !stack.is_null() {
                    if (*stack).source <= source {
                        (*stack).prior.val.enumval = newval_union.enumval;
                        set_extra_field(record, &raw mut (*stack).prior.extra, newextra);
                        (*stack).source = source;
                        (*stack).scontext = context;
                        (*stack).srole = srole;
                    }
                    stack = (*stack).prev;
                }
            }

            /* Perhaps we didn't install newextra anywhere */
            if !newextra.is_null() && !extra_field_used(record, newextra) {
                guc_free(newextra);
            }

            /* #undef newval */
        }
        _ => {}
    }

    if changeVal
        && ((*record).flags & GUC_REPORT) != 0
        && ((*record).status & GUC_NEEDS_REPORT) == 0
    {
        (*record).status |= GUC_NEEDS_REPORT;
        slist_push_head(&raw mut guc_report_list, &raw mut (*record).report_link);
    }

    if changeVal { 1 } else { -1 }
}

/*
 * Retrieve a config_handle for the given name, suitable for calling
 * set_config_with_handle(). Only return handle to permanent GUC.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_config_handle(name: *const c_char) -> *mut config_handle {
    let gen_: *mut config_generic = find_option(name, false, false, 0);

    if !gen_.is_null() && ((*gen_).flags & GUC_CUSTOM_PLACEHOLDER) == 0 {
        return gen_;
    }

    null_mut()
}

/*
 * Set the fields for source file and line number the setting came from.
 */
unsafe fn set_config_sourcefile(
    name: *const c_char,
    mut sourcefile: *mut c_char,
    sourceline: c_int,
) {
    let record: *mut config_generic;
    let elevel: c_int;

    /*
     * To avoid cluttering the log, only the postmaster bleats loudly about
     * problems with the config file.
     */
    elevel = if IsUnderPostmaster { DEBUG3 } else { LOG };

    record = find_option(name, true, false, elevel);
    /* should not happen */
    if record.is_null() {
        return;
    }

    sourcefile = guc_strdup(elevel, sourcefile);
    guc_free((*record).sourcefile as *mut c_void);
    (*record).sourcefile = sourcefile;
    (*record).sourceline = sourceline;
}

/*
 * Set a config option to the given value.
 *
 * See also set_config_option; this is just the wrapper to be called from
 * outside GUC.  (This function should be used when possible, because its API
 * is more stable than set_config_option's.)
 *
 * Note: there is no support here for setting source file/line, as it
 * is currently not needed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetConfigOption(
    name: *const c_char,
    value: *const c_char,
    context: GucContext,
    source: GucSource,
) {
    let _ = set_config_option(name, value, context, source, GUC_ACTION_SET, true, 0, false);
}

/*
 * Fetch the current value of the option `name', as a string.
 *
 * If the option doesn't exist, return NULL if missing_ok is true,
 * otherwise throw an ereport and don't return.
 *
 * If restrict_privileged is true, we also enforce that only superusers and
 * members of the pg_read_all_settings role can see GUC_SUPERUSER_ONLY
 * variables.  This should only be passed as true in user-driven calls.
 *
 * The string is *not* allocated for modification and is really only
 * valid until the next call to configuration related functions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetConfigOption(
    name: *const c_char,
    missing_ok: bool,
    restrict_privileged: bool,
) -> *const c_char {
    pg_func!(GetConfigOption);
    let record: *mut config_generic;
    static mut buffer: [c_char; 256] = [0; 256];

    record = find_option(name, false, missing_ok, ERROR);
    if record.is_null() {
        return null();
    }
    if restrict_privileged && !ConfigOptionIsVisible(record) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("permission denied to examine \"%s\"", name),
            errdetail!(
                "Only roles with privileges of the \"%s\" role may examine this parameter.",
                c"pg_read_all_settings".as_ptr()
            )
        );
    }

    match (*record).vartype {
        PGC_BOOL => {
            return if *(*record).__bindgen_anon_1._bool.variable {
                c"on".as_ptr()
            } else {
                c"off".as_ptr()
            };
        }

        PGC_INT => {
            snprintf!(
                (&raw mut buffer).cast::<c_char>(),
                size_of::<[c_char; 256]>(),
                "%d",
                *(*record).__bindgen_anon_1._int.variable
            );
            return (&raw const buffer).cast::<c_char>();
        }

        PGC_REAL => {
            snprintf!(
                (&raw mut buffer).cast::<c_char>(),
                size_of::<[c_char; 256]>(),
                "%g",
                *(*record).__bindgen_anon_1._real.variable
            );
            return (&raw const buffer).cast::<c_char>();
        }

        PGC_STRING => {
            return if !(*(*record).__bindgen_anon_1._string.variable).is_null() {
                *(*record).__bindgen_anon_1._string.variable
            } else {
                c"".as_ptr()
            };
        }

        PGC_ENUM => {
            return config_enum_lookup_by_value(record, *(*record).__bindgen_anon_1._enum.variable);
        }
        _ => {}
    }
    null()
}

/*
 * Get the RESET value associated with the given option.
 *
 * Note: this is not re-entrant, due to use of static result buffer;
 * not to mention that a string variable could have its reset_val changed.
 * Beware of assuming the result value is good for very long.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetConfigOptionResetString(name: *const c_char) -> *const c_char {
    pg_func!(GetConfigOptionResetString);
    let record: *mut config_generic;
    static mut buffer: [c_char; 256] = [0; 256];

    record = find_option(name, false, false, ERROR);
    Assert!(!record.is_null());
    if !ConfigOptionIsVisible(record) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("permission denied to examine \"%s\"", name),
            errdetail!(
                "Only roles with privileges of the \"%s\" role may examine this parameter.",
                c"pg_read_all_settings".as_ptr()
            )
        );
    }

    match (*record).vartype {
        PGC_BOOL => {
            return if (*record).__bindgen_anon_1._bool.reset_val {
                c"on".as_ptr()
            } else {
                c"off".as_ptr()
            };
        }

        PGC_INT => {
            snprintf!(
                (&raw mut buffer).cast::<c_char>(),
                size_of::<[c_char; 256]>(),
                "%d",
                (*record).__bindgen_anon_1._int.reset_val
            );
            return (&raw const buffer).cast::<c_char>();
        }

        PGC_REAL => {
            snprintf!(
                (&raw mut buffer).cast::<c_char>(),
                size_of::<[c_char; 256]>(),
                "%g",
                (*record).__bindgen_anon_1._real.reset_val
            );
            return (&raw const buffer).cast::<c_char>();
        }

        PGC_STRING => {
            return if !(*record).__bindgen_anon_1._string.reset_val.is_null() {
                (*record).__bindgen_anon_1._string.reset_val
            } else {
                c"".as_ptr()
            };
        }

        PGC_ENUM => {
            return config_enum_lookup_by_value(record, (*record).__bindgen_anon_1._enum.reset_val);
        }
        _ => {}
    }
    null()
}

/*
 * Get the GUC flags associated with the given option.
 *
 * If the option doesn't exist, return 0 if missing_ok is true,
 * otherwise throw an ereport and don't return.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetConfigOptionFlags(name: *const c_char, missing_ok: bool) -> c_int {
    let record: *mut config_generic;

    record = find_option(name, false, missing_ok, ERROR);
    if record.is_null() {
        return 0;
    }
    (*record).flags
}

/*
 * Write updated configuration parameter values into a temporary file.
 * This function traverses the list of parameters and quotes the string
 * values before writing them.
 */
unsafe fn write_auto_conf_file(fd: c_int, filename: *const c_char, head: *mut ConfigVariable) {
    pg_func!(write_auto_conf_file);
    let mut buf: StringInfoData = core::mem::zeroed(); /* uninitialized in the C */

    initStringInfo(&raw mut buf);

    /* Emit file header containing warning comment */
    appendStringInfoString(
        &raw mut buf,
        c"# Do not edit this file manually!\n".as_ptr(),
    );
    appendStringInfoString(
        &raw mut buf,
        c"# It will be overwritten by the ALTER SYSTEM command.\n".as_ptr(),
    );

    *libc::errno() = 0;
    if write(fd, buf.data as *const c_void, buf.len as usize) != buf.len as isize {
        /* if write didn't set errno, assume problem is no disk space */
        if *libc::errno() == 0 {
            *libc::errno() = ENOSPC;
        }
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not write to file \"%s\": %m", filename)
        );
    }

    /* Emit each parameter, properly quoting the value */
    let mut item: *mut ConfigVariable = head;
    while !item.is_null() {
        let escaped: *mut c_char;

        resetStringInfo(&raw mut buf);

        appendStringInfoString(&raw mut buf, (*item).name);
        appendStringInfoString(&raw mut buf, c" = '".as_ptr());

        escaped = escape_single_quotes_ascii((*item).value);
        if escaped.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_OUT_OF_MEMORY),
                errmsg!("out of memory")
            );
        }
        appendStringInfoString(&raw mut buf, escaped);
        free(escaped as *mut c_void);

        appendStringInfoString(&raw mut buf, c"'\n".as_ptr());

        *libc::errno() = 0;
        if write(fd, buf.data as *const c_void, buf.len as usize) != buf.len as isize {
            /* if write didn't set errno, assume problem is no disk space */
            if *libc::errno() == 0 {
                *libc::errno() = ENOSPC;
            }
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not write to file \"%s\": %m", filename)
            );
        }
        item = (*item).next;
    }

    /* fsync before considering the write to be successful */
    if pg_fsync(fd) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not fsync file \"%s\": %m", filename)
        );
    }

    pfree(buf.data as *mut c_void);
}

/*
 * Update the given list of configuration parameters, adding, replacing
 * or deleting the entry for item "name" (delete if "value" == NULL).
 */
unsafe fn replace_auto_config_value(
    head_p: *mut *mut ConfigVariable,
    tail_p: *mut *mut ConfigVariable,
    name: *const c_char,
    value: *const c_char,
) {
    let newitem: *mut ConfigVariable;
    let mut next: *mut ConfigVariable;
    let mut prev: *mut ConfigVariable = null_mut();

    /*
     * Remove any existing match(es) for "name".  Normally there'd be at most
     * one, but if external tools have modified the config file, there could
     * be more.
     */
    let mut item: *mut ConfigVariable = *head_p;
    while !item.is_null() {
        next = (*item).next;
        if guc_name_compare((*item).name, name) == 0 {
            /* found a match, delete it */
            if !prev.is_null() {
                (*prev).next = next;
            } else {
                *head_p = next;
            }
            if next.is_null() {
                *tail_p = prev;
            }

            pfree((*item).name as *mut c_void);
            pfree((*item).value as *mut c_void);
            pfree((*item).filename as *mut c_void);
            pfree(item as *mut c_void);
        } else {
            prev = item;
        }
        item = next;
    }

    /* Done if we're trying to delete it */
    if value.is_null() {
        return;
    }

    /* OK, append a new entry */
    newitem = palloc_object::<ConfigVariable>();
    (*newitem).name = pstrdup(name);
    (*newitem).value = pstrdup(value);
    (*newitem).errmsg = null_mut();
    (*newitem).filename = pstrdup(c"".as_ptr()); /* new item has no location */
    (*newitem).sourceline = 0;
    (*newitem).ignore = false;
    (*newitem).applied = false;
    (*newitem).next = null_mut();

    if (*head_p).is_null() {
        *head_p = newitem;
    } else {
        (**tail_p).next = newitem;
    }
    *tail_p = newitem;
}

/*
 * Execute ALTER SYSTEM statement.
 *
 * Read the old PG_AUTOCONF_FILENAME file, merge in the new variable value,
 * and write out an updated file.  If the command is ALTER SYSTEM RESET ALL,
 * we can skip reading the old file and just write an empty file.
 *
 * An LWLock is used to serialize updates of the configuration file.
 *
 * In case of an error, we leave the original automatic
 * configuration file (PG_AUTOCONF_FILENAME) intact.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterSystemSetConfigFile(altersysstmt: *mut AlterSystemStmt) {
    pg_func!(AlterSystemSetConfigFile);
    let name: *mut c_char;
    let value: *mut c_char;
    let mut resetall: bool = false;
    let mut head: *mut ConfigVariable = null_mut();
    let mut tail: *mut ConfigVariable = null_mut();
    let mut Tmpfd: c_int; /* volatile in the C */
    let mut AutoConfFileName: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut AutoConfTmpFileName: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

    /*
     * Extract statement arguments
     */
    name = (*(*altersysstmt).setstmt).name;

    if !AllowAlterSystem {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("ALTER SYSTEM is not allowed in this environment")
        );
    }

    match (*(*altersysstmt).setstmt).kind {
        VAR_SET_VALUE => {
            value = ExtractSetVariableArgs((*altersysstmt).setstmt);
        }

        VAR_SET_DEFAULT | VAR_RESET => {
            value = null_mut();
        }

        VAR_RESET_ALL => {
            value = null_mut();
            resetall = true;
        }

        _ => {
            elog!(
                ERROR,
                "unrecognized alter system stmt type: %d",
                (*(*altersysstmt).setstmt).kind as c_int
            );
        }
    }

    /*
     * Check permission to run ALTER SYSTEM on the target variable
     */
    if !superuser() {
        if resetall {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!("permission denied to perform ALTER SYSTEM RESET ALL")
            );
        } else {
            let aclresult: AclResult;

            aclresult = pg_parameter_aclcheck(name, GetUserId(), ACL_ALTER_SYSTEM as AclMode);
            if aclresult != ACLCHECK_OK {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                    errmsg!("permission denied to set parameter \"%s\"", name)
                );
            }
        }
    }

    /*
     * Unless it's RESET_ALL, validate the target variable and value
     */
    if !resetall {
        let record: *mut config_generic;

        /* We don't want to create a placeholder if there's not one already */
        record = find_option(name, false, true, DEBUG5);
        if !record.is_null() {
            /*
             * Don't allow parameters that can't be set in configuration files
             * to be set in PG_AUTOCONF_FILENAME file.
             */
            if ((*record).context == PGC_INTERNAL)
                || ((*record).flags & GUC_DISALLOW_IN_FILE) != 0
                || ((*record).flags & GUC_DISALLOW_IN_AUTO_FILE) != 0
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_CANT_CHANGE_RUNTIME_PARAM),
                    errmsg!("parameter \"%s\" cannot be changed", name)
                );
            }

            /*
             * If a value is specified, verify that it's sane.
             */
            if !value.is_null() {
                let mut newval: config_var_val = core::mem::zeroed(); /* uninitialized in the C */
                let mut newextra: *mut c_void = null_mut();

                if !parse_and_validate_value(
                    record,
                    value,
                    PGC_S_FILE,
                    ERROR,
                    &raw mut newval,
                    &raw mut newextra,
                ) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                        errmsg!("invalid value for parameter \"%s\": \"%s\"", name, value)
                    );
                }

                if (*record).vartype == PGC_STRING && !newval.stringval.is_null() {
                    guc_free(newval.stringval as *mut c_void);
                }
                guc_free(newextra);
            }
        } else {
            /*
             * Variable not known; check we'd be allowed to create it.  (We
             * cannot validate the value, but that's fine.  A non-core GUC in
             * the config file cannot cause postmaster start to fail, so we
             * don't have to be too tense about possibly installing a bad
             * value.)
             *
             * As an exception, we skip this check if this is a RESET command
             * for an unknown custom GUC, else there'd be no way for users to
             * remove such settings with reserved prefixes.
             */
            if !value.is_null() || !valid_custom_variable_name(name) {
                let _ = assignable_custom_variable_name(name, false, ERROR);
            }
        }

        /*
         * We must also reject values containing newlines, because the grammar
         * for config files doesn't support embedded newlines in string
         * literals.
         */
        if !value.is_null() && !strchr(value, b'\n' as c_int).is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("parameter value for ALTER SYSTEM must not contain a newline")
            );
        }
    }

    /*
     * PG_AUTOCONF_FILENAME and its corresponding temporary file are always in
     * the data directory, so we can reference them by simple relative paths.
     */
    snprintf!(
        AutoConfFileName.as_mut_ptr(),
        size_of_val(&AutoConfFileName),
        "%s",
        PG_AUTOCONF_FILENAME.as_ptr()
    );
    snprintf!(
        AutoConfTmpFileName.as_mut_ptr(),
        size_of_val(&AutoConfTmpFileName),
        "%s.%s",
        AutoConfFileName.as_ptr(),
        c"tmp".as_ptr()
    );

    /*
     * Only one backend is allowed to operate on PG_AUTOCONF_FILENAME at a
     * time.  Use AutoFileLock to ensure that.  We must hold the lock while
     * reading the old file contents.
     */
    LWLockAcquire(AutoFileLock(), LW_EXCLUSIVE);

    /*
     * If we're going to reset everything, then no need to open or parse the
     * old file.  We'll just write out an empty list.
     */
    if !resetall {
        let mut st = MaybeUninit::<stat>::uninit();

        if stat(AutoConfFileName.as_ptr(), st.as_mut_ptr()) == 0 {
            /* open old file PG_AUTOCONF_FILENAME */
            let infile: *mut FILE;

            infile = AllocateFile(AutoConfFileName.as_ptr(), c"r".as_ptr());
            if infile.is_null() {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!("could not open file \"%s\": %m", AutoConfFileName.as_ptr())
                );
            }

            /* parse it */
            if !ParseConfigFp(
                infile,
                AutoConfFileName.as_ptr(),
                CONF_FILE_START_DEPTH,
                LOG,
                &raw mut head,
                &raw mut tail,
            ) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!(
                        "could not parse contents of file \"%s\"",
                        AutoConfFileName.as_ptr()
                    )
                );
            }

            FreeFile(infile);
        }

        /*
         * Now, replace any existing entry with the new value, or add it if
         * not present.
         */
        replace_auto_config_value(&raw mut head, &raw mut tail, name, value);
    }

    /*
     * Invoke the post-alter hook for setting this GUC variable.  GUCs
     * typically do not have corresponding entries in pg_parameter_acl, so we
     * call the hook using the name rather than a potentially-non-existent
     * OID.  Nonetheless, we pass ParameterAclRelationId so that this call
     * context can be distinguished from others.  (Note that "name" will be
     * NULL in the RESET ALL case.)
     *
     * We do this here rather than at the end, because ALTER SYSTEM is not
     * transactional.  If the hook aborts our transaction, it will be cleaner
     * to do so before we touch any files.
     */
    InvokeObjectPostAlterHookArgStr(
        ParameterAclRelationId as Oid,
        name,
        ACL_ALTER_SYSTEM,
        (*(*altersysstmt).setstmt).kind as Oid,
        false,
    );

    /*
     * To ensure crash safety, first write the new file data to a temp file,
     * then atomically rename it into place.
     *
     * If there is a temp file left over due to a previous crash, it's okay to
     * truncate and reuse it.
     */
    Tmpfd = BasicOpenFile(AutoConfTmpFileName.as_ptr(), O_CREAT | O_RDWR | O_TRUNC);
    if Tmpfd < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!(
                "could not open file \"%s\": %m",
                AutoConfTmpFileName.as_ptr()
            )
        );
    }

    /*
     * Use a TRY block to clean up the file if we fail.  Since we need a TRY
     * block anyway, OK to use BasicOpenFile rather than OpenTransientFile.
     */
    let mut pg_try = PG_TRY(|| {
        /* Write and sync the new contents to the temporary file */
        write_auto_conf_file(Tmpfd, AutoConfTmpFileName.as_ptr(), head);

        /* Close before renaming; may be required on some platforms */
        close(Tmpfd);
        Tmpfd = -1;

        /*
         * As the rename is atomic operation, if any problem occurs after this
         * at worst it can lose the parameters set by last ALTER SYSTEM
         * command.
         */
        durable_rename(
            AutoConfTmpFileName.as_ptr(),
            AutoConfFileName.as_ptr(),
            ERROR,
        );
    });
    if PG_CATCH(&mut pg_try) {
        /* Close file first, else unlink might fail on some platforms */
        if Tmpfd >= 0 {
            close(Tmpfd);
        }

        /* Unlink, but ignore any error */
        let _ = unlink(AutoConfTmpFileName.as_ptr());

        PG_RE_THROW();
    }
    PG_END_TRY(pg_try);

    FreeConfigVariables(head);

    LWLockRelease(AutoFileLock());
}

/*
 * Common code for DefineCustomXXXVariable subroutines: allocate the
 * new variable's config struct and fill in generic fields.
 */
unsafe fn init_custom_variable(
    name: *const c_char,
    short_desc: *const c_char,
    long_desc: *const c_char,
    mut context: GucContext,
    flags: c_int,
    type_: config_type,
) -> *mut config_generic {
    pg_func!(init_custom_variable);
    let gen_: *mut config_generic;

    /*
     * Only allow custom PGC_POSTMASTER variables to be created during shared
     * library preload; any later than that, we can't ensure that the value
     * doesn't change after startup.  This is a fatal elog if it happens; just
     * erroring out isn't safe because we don't know what the calling loadable
     * module might already have hooked into.
     */
    if context == PGC_POSTMASTER && !process_shared_preload_libraries_in_progress {
        elog!(
            FATAL,
            "cannot create PGC_POSTMASTER variables after startup"
        );
    }

    /*
     * We can't support custom GUC_LIST_QUOTE variables, because the wrong
     * things would happen if such a variable were set or pg_dump'd when the
     * defining extension isn't loaded.  Again, treat this as fatal because
     * the loadable module may be partly initialized already.
     */
    if (flags & GUC_LIST_QUOTE) != 0 {
        elog!(FATAL, "extensions cannot define GUC_LIST_QUOTE variables");
    }

    /*
     * Before pljava commit 398f3b876ed402bdaec8bc804f29e2be95c75139
     * (2015-12-15), two of that module's PGC_USERSET variables facilitated
     * trivial escalation to superuser privileges.  Restrict the variables to
     * protect sites that have yet to upgrade pljava.
     */
    if context == PGC_USERSET
        && (strcmp(name, c"pljava.classpath".as_ptr()) == 0
            || strcmp(name, c"pljava.vmoptions".as_ptr()) == 0)
    {
        context = PGC_SUSET;
    }

    /* As above, an OOM here is FATAL */
    gen_ = guc_malloc(FATAL, size_of::<config_generic>()) as *mut config_generic;
    memset(gen_ as *mut c_void, 0, size_of::<config_generic>());

    (*gen_).name = guc_strdup(FATAL, name);
    (*gen_).context = context;
    (*gen_).group = CUSTOM_OPTIONS;
    (*gen_).short_desc = short_desc;
    (*gen_).long_desc = long_desc;
    (*gen_).flags = flags;
    (*gen_).vartype = type_;

    gen_
}

/*
 * Common code for DefineCustomXXXVariable subroutines: insert the new
 * variable into the GUC variable hash, replacing any placeholder.
 */
unsafe fn define_custom_variable(variable: *mut config_generic) {
    pg_func!(define_custom_variable);
    let name: *const c_char = (*variable).name;
    let hentry: *mut GUCHashEntry;
    let pHolder: *mut config_generic;

    /* Check mapping between initial and default value */
    Assert!(check_GUC_init(variable));

    /*
     * See if there's a placeholder by the same name.
     */
    hentry = hash_search(
        guc_hashtab,
        &raw const name as *const c_void,
        HASH_FIND,
        null_mut(),
    ) as *mut GUCHashEntry;
    if hentry.is_null() {
        /*
         * No placeholder to replace, so we can just add it ... but first,
         * make sure it's initialized to its default value.
         */
        InitializeOneGUCOption(variable);
        add_guc_variable(variable, ERROR);
        return;
    }

    /*
     * This better be a placeholder
     */
    if ((*(*hentry).gucvar).flags & GUC_CUSTOM_PLACEHOLDER) == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INTERNAL_ERROR),
            errmsg!("attempt to redefine parameter \"%s\"", name)
        );
    }

    Assert!((*(*hentry).gucvar).vartype == PGC_STRING);
    pHolder = (*hentry).gucvar;

    /*
     * First, set the variable to its default value.  We must do this even
     * though we intend to immediately apply a new value, since it's possible
     * that the new value is invalid.
     */
    InitializeOneGUCOption(variable);

    /*
     * Replace the placeholder in the hash table.  We aren't changing the name
     * (at least up to case-folding), so the hash value is unchanged.
     */
    (*hentry).gucname = name;
    (*hentry).gucvar = variable;

    /*
     * Remove the placeholder from any lists it's in, too.
     */
    RemoveGUCFromLists(pHolder);

    /*
     * Assign the string value(s) stored in the placeholder to the real
     * variable.  Essentially, we need to duplicate all the active and stacked
     * values, but with appropriate validation and datatype adjustment.
     *
     * If an assignment fails, we report a WARNING and keep going.  We don't
     * want to throw ERROR for bad values, because it'd bollix the add-on
     * module that's presumably halfway through getting loaded.  In such cases
     * the default or previous state will become active instead.
     */

    /* First, apply the reset value if any */
    if !(*pHolder).__bindgen_anon_1._string.reset_val.is_null() {
        let _ = set_config_option_ext(
            name,
            (*pHolder).__bindgen_anon_1._string.reset_val,
            (*pHolder).reset_scontext,
            (*pHolder).reset_source,
            (*pHolder).reset_srole,
            GUC_ACTION_SET,
            true,
            WARNING,
            false,
        );
    }
    /* That should not have resulted in stacking anything */
    Assert!((*variable).stack.is_null());

    /* Now, apply current and stacked values, in the order they were stacked */
    reapply_stacked_values(
        variable,
        pHolder,
        (*pHolder).stack,
        *((*pHolder).__bindgen_anon_1._string.variable),
        (*pHolder).scontext,
        (*pHolder).source,
        (*pHolder).srole,
    );

    /* Also copy over any saved source-location information */
    if !(*pHolder).sourcefile.is_null() {
        set_config_sourcefile(name, (*pHolder).sourcefile, (*pHolder).sourceline);
    }

    /* Now we can free the no-longer-referenced placeholder variable */
    free_placeholder(pHolder);
}

/*
 * Recursive subroutine for define_custom_variable: reapply non-reset values
 *
 * We recurse so that the values are applied in the same order as originally.
 * At each recursion level, apply the upper-level value (passed in) in the
 * fashion implied by the stack entry.
 */
unsafe fn reapply_stacked_values(
    variable: *mut config_generic,
    pHolder: *mut config_generic,
    stack: *mut GucStack,
    curvalue: *const c_char,
    curscontext: GucContext,
    cursource: GucSource,
    cursrole: Oid,
) {
    let name: *const c_char = (*variable).name;
    let oldvarstack: *mut GucStack = (*variable).stack;

    if !stack.is_null() {
        /* First, recurse, so that stack items are processed bottom to top */
        reapply_stacked_values(
            variable,
            pHolder,
            (*stack).prev,
            (*stack).prior.val.stringval,
            (*stack).scontext,
            (*stack).source,
            (*stack).srole,
        );

        /* See how to apply the passed-in value */
        match (*stack).state {
            GUC_SAVE => {
                let _ = set_config_option_ext(
                    name,
                    curvalue,
                    curscontext,
                    cursource,
                    cursrole,
                    GUC_ACTION_SAVE,
                    true,
                    WARNING,
                    false,
                );
            }

            GUC_SET => {
                let _ = set_config_option_ext(
                    name,
                    curvalue,
                    curscontext,
                    cursource,
                    cursrole,
                    GUC_ACTION_SET,
                    true,
                    WARNING,
                    false,
                );
            }

            GUC_LOCAL => {
                let _ = set_config_option_ext(
                    name,
                    curvalue,
                    curscontext,
                    cursource,
                    cursrole,
                    GUC_ACTION_LOCAL,
                    true,
                    WARNING,
                    false,
                );
            }

            GUC_SET_LOCAL => {
                /* first, apply the masked value as SET */
                let _ = set_config_option_ext(
                    name,
                    (*stack).masked.val.stringval,
                    (*stack).masked_scontext,
                    PGC_S_SESSION,
                    (*stack).masked_srole,
                    GUC_ACTION_SET,
                    true,
                    WARNING,
                    false,
                );
                /* then apply the current value as LOCAL */
                let _ = set_config_option_ext(
                    name,
                    curvalue,
                    curscontext,
                    cursource,
                    cursrole,
                    GUC_ACTION_LOCAL,
                    true,
                    WARNING,
                    false,
                );
            }
            _ => {}
        }

        /* If we successfully made a stack entry, adjust its nest level */
        if (*variable).stack != oldvarstack {
            (*(*variable).stack).nest_level = (*stack).nest_level;
        }
    } else {
        /*
         * We are at the end of the stack.  If the active/previous value is
         * different from the reset value, it must represent a previously
         * committed session value.  Apply it, and then drop the stack entry
         * that set_config_option will have created under the impression that
         * this is to be just a transactional assignment.  (We leak the stack
         * entry.)
         */
        if !core::ptr::eq(curvalue, (*pHolder).__bindgen_anon_1._string.reset_val)
            || curscontext != (*pHolder).reset_scontext
            || cursource != (*pHolder).reset_source
            || cursrole != (*pHolder).reset_srole
        {
            let _ = set_config_option_ext(
                name,
                curvalue,
                curscontext,
                cursource,
                cursrole,
                GUC_ACTION_SET,
                true,
                WARNING,
                false,
            );
            if !(*variable).stack.is_null() {
                slist_delete(&raw mut guc_stack_list, &raw const (*variable).stack_link);
                (*variable).stack = null_mut();
            }
        }
    }
}

/*
 * Free up a no-longer-referenced placeholder GUC variable.
 *
 * This neglects any stack items, so it's possible for some memory to be
 * leaked.  Since this can only happen once per session per variable, it
 * doesn't seem worth spending much code on.
 */
unsafe fn free_placeholder(pHolder: *mut config_generic) {
    /* Placeholders are always STRING type, so free their values */
    Assert!((*pHolder).vartype == PGC_STRING);
    set_string_field(
        pHolder,
        (*pHolder).__bindgen_anon_1._string.variable,
        null_mut(),
    );
    set_string_field(
        pHolder,
        &raw mut (*pHolder).__bindgen_anon_1._string.reset_val,
        null_mut(),
    );

    guc_free((*pHolder).name as *mut c_char as *mut c_void);
    guc_free(pHolder as *mut c_void);
}

/*
 * Functions for extensions to call to define their custom GUC variables.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DefineCustomBoolVariable(
    name: *const c_char,
    short_desc: *const c_char,
    long_desc: *const c_char,
    valueAddr: *mut bool,
    bootValue: bool,
    context: GucContext,
    flags: c_int,
    check_hook: GucBoolCheckHook,
    assign_hook: GucBoolAssignHook,
    show_hook: GucShowHook,
) {
    let var: *mut config_generic;

    var = init_custom_variable(name, short_desc, long_desc, context, flags, PGC_BOOL);
    (*var).__bindgen_anon_1._bool.variable = valueAddr;
    (*var).__bindgen_anon_1._bool.boot_val = bootValue;
    (*var).__bindgen_anon_1._bool.reset_val = bootValue;
    (*var).__bindgen_anon_1._bool.check_hook = check_hook;
    (*var).__bindgen_anon_1._bool.assign_hook = assign_hook;
    (*var).__bindgen_anon_1._bool.show_hook = show_hook;
    define_custom_variable(var);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn DefineCustomIntVariable(
    name: *const c_char,
    short_desc: *const c_char,
    long_desc: *const c_char,
    valueAddr: *mut c_int,
    bootValue: c_int,
    minValue: c_int,
    maxValue: c_int,
    context: GucContext,
    flags: c_int,
    check_hook: GucIntCheckHook,
    assign_hook: GucIntAssignHook,
    show_hook: GucShowHook,
) {
    let var: *mut config_generic;

    var = init_custom_variable(name, short_desc, long_desc, context, flags, PGC_INT);
    (*var).__bindgen_anon_1._int.variable = valueAddr;
    (*var).__bindgen_anon_1._int.boot_val = bootValue;
    (*var).__bindgen_anon_1._int.reset_val = bootValue;
    (*var).__bindgen_anon_1._int.min = minValue;
    (*var).__bindgen_anon_1._int.max = maxValue;
    (*var).__bindgen_anon_1._int.check_hook = check_hook;
    (*var).__bindgen_anon_1._int.assign_hook = assign_hook;
    (*var).__bindgen_anon_1._int.show_hook = show_hook;
    define_custom_variable(var);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn DefineCustomRealVariable(
    name: *const c_char,
    short_desc: *const c_char,
    long_desc: *const c_char,
    valueAddr: *mut c_double,
    bootValue: c_double,
    minValue: c_double,
    maxValue: c_double,
    context: GucContext,
    flags: c_int,
    check_hook: GucRealCheckHook,
    assign_hook: GucRealAssignHook,
    show_hook: GucShowHook,
) {
    let var: *mut config_generic;

    var = init_custom_variable(name, short_desc, long_desc, context, flags, PGC_REAL);
    (*var).__bindgen_anon_1._real.variable = valueAddr;
    (*var).__bindgen_anon_1._real.boot_val = bootValue;
    (*var).__bindgen_anon_1._real.reset_val = bootValue;
    (*var).__bindgen_anon_1._real.min = minValue;
    (*var).__bindgen_anon_1._real.max = maxValue;
    (*var).__bindgen_anon_1._real.check_hook = check_hook;
    (*var).__bindgen_anon_1._real.assign_hook = assign_hook;
    (*var).__bindgen_anon_1._real.show_hook = show_hook;
    define_custom_variable(var);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn DefineCustomStringVariable(
    name: *const c_char,
    short_desc: *const c_char,
    long_desc: *const c_char,
    valueAddr: *mut *mut c_char,
    bootValue: *const c_char,
    context: GucContext,
    flags: c_int,
    check_hook: GucStringCheckHook,
    assign_hook: GucStringAssignHook,
    show_hook: GucShowHook,
) {
    let var: *mut config_generic;

    var = init_custom_variable(name, short_desc, long_desc, context, flags, PGC_STRING);
    (*var).__bindgen_anon_1._string.variable = valueAddr;
    (*var).__bindgen_anon_1._string.boot_val = bootValue;
    (*var).__bindgen_anon_1._string.check_hook = check_hook;
    (*var).__bindgen_anon_1._string.assign_hook = assign_hook;
    (*var).__bindgen_anon_1._string.show_hook = show_hook;
    define_custom_variable(var);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn DefineCustomEnumVariable(
    name: *const c_char,
    short_desc: *const c_char,
    long_desc: *const c_char,
    valueAddr: *mut c_int,
    bootValue: c_int,
    options: *const config_enum_entry,
    context: GucContext,
    flags: c_int,
    check_hook: GucEnumCheckHook,
    assign_hook: GucEnumAssignHook,
    show_hook: GucShowHook,
) {
    let var: *mut config_generic;

    var = init_custom_variable(name, short_desc, long_desc, context, flags, PGC_ENUM);
    (*var).__bindgen_anon_1._enum.variable = valueAddr;
    (*var).__bindgen_anon_1._enum.boot_val = bootValue;
    (*var).__bindgen_anon_1._enum.reset_val = bootValue;
    (*var).__bindgen_anon_1._enum.options = options;
    (*var).__bindgen_anon_1._enum.check_hook = check_hook;
    (*var).__bindgen_anon_1._enum.assign_hook = assign_hook;
    (*var).__bindgen_anon_1._enum.show_hook = show_hook;
    define_custom_variable(var);
}

/*
 * Mark the given GUC prefix as "reserved".
 *
 * This deletes any existing placeholders matching the prefix,
 * and then prevents new ones from being created.
 * Extensions should call this after they've defined all of their custom
 * GUCs, to help catch misspelled config-file entries.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MarkGUCPrefixReserved(className: *const c_char) {
    pg_func!(MarkGUCPrefixReserved);
    let classLen: c_int = strlen(className) as c_int;
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut hentry: *mut GUCHashEntry;
    let oldcontext: MemoryContext;

    /*
     * Check for existing placeholders.  We must actually remove invalid
     * placeholders, else future parallel worker startups will fail.
     */
    hash_seq_init(status.as_mut_ptr(), guc_hashtab);
    loop {
        hentry = hash_seq_search(status.as_mut_ptr()) as *mut GUCHashEntry;
        if hentry.is_null() {
            break;
        }
        let var: *mut config_generic = (*hentry).gucvar;

        if ((*var).flags & GUC_CUSTOM_PLACEHOLDER) != 0
            && strncmp(className, (*var).name, classLen as usize) == 0
            && *(*var).name.offset(classLen as isize) == GUC_QUALIFIER_SEPARATOR as c_char
        {
            ereport!(
                WARNING,
                errcode(ERRCODE_INVALID_NAME),
                errmsg!(
                    "invalid configuration parameter name \"%s\", removing it",
                    (*var).name
                ),
                errdetail!("\"%s\" is now a reserved prefix.", className)
            );
            /* Remove it from the hash table */
            hash_search(
                guc_hashtab,
                &raw const (*var).name as *const c_void,
                HASH_REMOVE,
                null_mut(),
            );
            /* Remove it from any lists it's in, too */
            RemoveGUCFromLists(var);
            /* And free it */
            free_placeholder(var);
        }
    }

    /* And remember the name so we can prevent future mistakes. */
    oldcontext = MemoryContextSwitchTo(GUCMemoryContext);
    reserved_class_prefix = lappend(reserved_class_prefix, pstrdup(className) as *mut c_void);
    MemoryContextSwitchTo(oldcontext);
}

/*
 * Return an array of modified GUC options to show in EXPLAIN.
 *
 * We only report options related to query planning (marked with GUC_EXPLAIN),
 * with values different from their built-in defaults.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_explain_guc_options(num: *mut c_int) -> *mut *mut config_generic {
    pg_func!(get_explain_guc_options);
    let result: *mut *mut config_generic;
    let mut iter: dlist_iter = dlist_iter {
        cur: null_mut(),
        end: null_mut(),
    };

    *num = 0;

    /*
     * While only a fraction of all the GUC variables are marked GUC_EXPLAIN,
     * it doesn't seem worth dynamically resizing this array.
     */
    result = palloc_array::<*mut config_generic>(hash_get_num_entries(guc_hashtab) as Size);

    /* We need only consider GUCs with source not PGC_S_DEFAULT */
    dlist_foreach!(iter, &raw mut guc_nondef_list, {
        let conf: *mut config_generic = dlist_container!(config_generic, nondef_link, iter.cur);
        let mut modified: bool;

        /* return only parameters marked for inclusion in explain */
        if ((*conf).flags & GUC_EXPLAIN) == 0 {
            continue;
        }

        /* return only options visible to the current user */
        if !ConfigOptionIsVisible(conf) {
            continue;
        }

        /* return only options that are different from their boot values */
        modified = false;

        match (*conf).vartype {
            PGC_BOOL => {
                let lconf: *mut config_bool = &raw mut (*conf).__bindgen_anon_1._bool;

                modified = (*lconf).boot_val != *((*lconf).variable);
            }

            PGC_INT => {
                let lconf: *mut config_int = &raw mut (*conf).__bindgen_anon_1._int;

                modified = (*lconf).boot_val != *((*lconf).variable);
            }

            PGC_REAL => {
                let lconf: *mut config_real = &raw mut (*conf).__bindgen_anon_1._real;

                modified = (*lconf).boot_val != *((*lconf).variable);
            }

            PGC_STRING => {
                let lconf: *mut config_string = &raw mut (*conf).__bindgen_anon_1._string;

                if (*lconf).boot_val.is_null() && (*(*lconf).variable).is_null() {
                    modified = false;
                } else if (*lconf).boot_val.is_null() || (*(*lconf).variable).is_null() {
                    modified = true;
                } else {
                    modified = strcmp((*lconf).boot_val, *((*lconf).variable)) != 0;
                }
            }

            PGC_ENUM => {
                let lconf: *mut config_enum = &raw mut (*conf).__bindgen_anon_1._enum;

                modified = (*lconf).boot_val != *((*lconf).variable);
            }

            _ => {
                elog!(ERROR, "unexpected GUC type: %d", (*conf).vartype as c_int);
            }
        }

        if !modified {
            continue;
        }

        /* OK, report it */
        *result.offset(*num as isize) = conf;
        *num += 1;
    });

    result
}

/*
 * Return GUC variable value by name; optionally return canonical form of
 * name.  If the GUC is unset, then throw an error unless missing_ok is true,
 * in which case return NULL.  Return value is palloc'd (but *varname isn't).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetConfigOptionByName(
    name: *const c_char,
    varname: *mut *const c_char,
    missing_ok: bool,
) -> *mut c_char {
    pg_func!(GetConfigOptionByName);
    let record: *mut config_generic;

    record = find_option(name, false, missing_ok, ERROR);
    if record.is_null() {
        if !varname.is_null() {
            *varname = null();
        }
        return null_mut();
    }

    if !ConfigOptionIsVisible(record) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("permission denied to examine \"%s\"", name),
            errdetail!(
                "Only roles with privileges of the \"%s\" role may examine this parameter.",
                c"pg_read_all_settings".as_ptr()
            )
        );
    }

    if !varname.is_null() {
        *varname = (*record).name;
    }

    ShowGUCOption(record, true)
}

/*
 * ShowGUCOption: get string value of variable
 *
 * We express a numeric value in appropriate units if it has units and
 * use_units is true; else you just get the raw number.
 * The result string is palloc'd.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ShowGUCOption(
    record: *const config_generic,
    use_units: bool,
) -> *mut c_char {
    let mut buffer: [c_char; 256] = [0; 256];
    let val: *const c_char;

    match (*record).vartype {
        PGC_BOOL => {
            let conf: *const config_bool = &raw const (*record).__bindgen_anon_1._bool;

            if (*conf).show_hook.is_some() {
                val = (*conf).show_hook.unwrap_unchecked()();
            } else {
                val = if *(*conf).variable {
                    c"on".as_ptr()
                } else {
                    c"off".as_ptr()
                };
            }
        }

        PGC_INT => {
            let conf: *const config_int = &raw const (*record).__bindgen_anon_1._int;

            if (*conf).show_hook.is_some() {
                val = (*conf).show_hook.unwrap_unchecked()();
            } else {
                /*
                 * Use int64 arithmetic to avoid overflows in units
                 * conversion.
                 */
                let mut result: int64 = *(*conf).variable as int64;
                let mut unit: *const c_char = null();

                if use_units && result > 0 && ((*record).flags & GUC_UNIT) != 0 {
                    convert_int_from_base_unit(
                        result,
                        (*record).flags & GUC_UNIT,
                        &raw mut result,
                        &raw mut unit,
                    );
                } else {
                    unit = c"".as_ptr();
                }

                /* INT64_FORMAT "%s" */
                snprintf!(
                    buffer.as_mut_ptr(),
                    size_of_val(&buffer),
                    "%lld%s",
                    result,
                    unit
                );
                val = buffer.as_ptr();
            }
        }

        PGC_REAL => {
            let conf: *const config_real = &raw const (*record).__bindgen_anon_1._real;

            if (*conf).show_hook.is_some() {
                val = (*conf).show_hook.unwrap_unchecked()();
            } else {
                let mut result: c_double = *(*conf).variable;
                let mut unit: *const c_char = null();

                if use_units && result > 0.0 && ((*record).flags & GUC_UNIT) != 0 {
                    convert_real_from_base_unit(
                        result,
                        (*record).flags & GUC_UNIT,
                        &raw mut result,
                        &raw mut unit,
                    );
                } else {
                    unit = c"".as_ptr();
                }

                snprintf!(
                    buffer.as_mut_ptr(),
                    size_of_val(&buffer),
                    "%g%s",
                    result,
                    unit
                );
                val = buffer.as_ptr();
            }
        }

        PGC_STRING => {
            let conf: *const config_string = &raw const (*record).__bindgen_anon_1._string;

            if (*conf).show_hook.is_some() {
                val = (*conf).show_hook.unwrap_unchecked()();
            } else if !(*(*conf).variable).is_null() && **(*conf).variable != 0 {
                val = *(*conf).variable;
            } else {
                val = c"".as_ptr();
            }
        }

        PGC_ENUM => {
            let conf: *const config_enum = &raw const (*record).__bindgen_anon_1._enum;

            if (*conf).show_hook.is_some() {
                val = (*conf).show_hook.unwrap_unchecked()();
            } else {
                val = config_enum_lookup_by_value(record, *(*conf).variable);
            }
        }

        _ => {
            /* just to keep compiler quiet */
            val = c"???".as_ptr();
        }
    }

    pstrdup(val)
}

/*
 *	These routines dump out all non-default GUC options into a binary
 *	file that is read by all exec'ed backends.  The format is:
 *
 *		variable name, string, null terminated
 *		variable value, string, null terminated
 *		variable sourcefile, string, null terminated (empty if none)
 *		variable sourceline, integer
 *		variable source, integer
 *		variable scontext, integer
 *		variable srole, OID
 */
#[cfg(EXEC_BACKEND)]
unsafe fn write_one_nondefault_variable(fp: *mut FILE, gconf: *mut config_generic) {
    Assert!((*gconf).source != PGC_S_DEFAULT);

    fprintf!(fp, "%s", (*gconf).name);
    fputc(0, fp);

    match (*gconf).vartype {
        PGC_BOOL => {
            let conf: *mut config_bool = &raw mut (*gconf).__bindgen_anon_1._bool;

            if *(*conf).variable {
                fprintf!(fp, "true");
            } else {
                fprintf!(fp, "false");
            }
        }

        PGC_INT => {
            let conf: *mut config_int = &raw mut (*gconf).__bindgen_anon_1._int;

            fprintf!(fp, "%d", *(*conf).variable);
        }

        PGC_REAL => {
            let conf: *mut config_real = &raw mut (*gconf).__bindgen_anon_1._real;

            fprintf!(fp, "%.17g", *(*conf).variable);
        }

        PGC_STRING => {
            let conf: *mut config_string = &raw mut (*gconf).__bindgen_anon_1._string;

            if !(*(*conf).variable).is_null() {
                fprintf!(fp, "%s", *(*conf).variable);
            }
        }

        PGC_ENUM => {
            let conf: *mut config_enum = &raw mut (*gconf).__bindgen_anon_1._enum;

            fprintf!(
                fp,
                "%s",
                config_enum_lookup_by_value(gconf, *(*conf).variable)
            );
        }
        _ => {}
    }

    fputc(0, fp);

    if !(*gconf).sourcefile.is_null() {
        fprintf!(fp, "%s", (*gconf).sourcefile);
    }
    fputc(0, fp);

    fwrite(
        &raw const (*gconf).sourceline as *const c_void,
        1,
        size_of::<c_int>() as _,
        fp,
    );
    fwrite(
        &raw const (*gconf).source as *const c_void,
        1,
        size_of::<GucSource>() as _,
        fp,
    );
    fwrite(
        &raw const (*gconf).scontext as *const c_void,
        1,
        size_of::<GucContext>() as _,
        fp,
    );
    fwrite(
        &raw const (*gconf).srole as *const c_void,
        1,
        size_of::<Oid>() as _,
        fp,
    );
}

#[cfg(EXEC_BACKEND)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn write_nondefault_variables(context: GucContext) {
    pg_func!(write_nondefault_variables);
    let elevel: c_int;
    let fp: *mut FILE;
    let mut iter: dlist_iter = dlist_iter {
        cur: null_mut(),
        end: null_mut(),
    };

    Assert!(context == PGC_POSTMASTER || context == PGC_SIGHUP);

    elevel = if context == PGC_SIGHUP { LOG } else { ERROR };

    /*
     * Open file
     */
    fp = AllocateFile(CONFIG_EXEC_PARAMS_NEW.as_ptr(), c"w".as_ptr());
    if fp.is_null() {
        ereport!(
            elevel,
            errcode_for_file_access(),
            errmsg!(
                "could not write to file \"%s\": %m",
                CONFIG_EXEC_PARAMS_NEW.as_ptr()
            )
        );
        return;
    }

    /* We need only consider GUCs with source not PGC_S_DEFAULT */
    dlist_foreach!(iter, &raw mut guc_nondef_list, {
        let gconf: *mut config_generic = dlist_container!(config_generic, nondef_link, iter.cur);

        write_one_nondefault_variable(fp, gconf);
    });

    if FreeFile(fp) != 0 {
        ereport!(
            elevel,
            errcode_for_file_access(),
            errmsg!(
                "could not write to file \"%s\": %m",
                CONFIG_EXEC_PARAMS_NEW.as_ptr()
            )
        );
        return;
    }

    /*
     * Put new file in place.  This could delay on Win32, but we don't hold
     * any exclusive locks.
     */
    rename(CONFIG_EXEC_PARAMS_NEW.as_ptr(), CONFIG_EXEC_PARAMS.as_ptr());
}

/*
 *	Read string, including null byte from file
 *
 *	Return NULL on EOF and nothing read
 */
#[cfg(EXEC_BACKEND)]
unsafe fn read_string_with_null(fp: *mut FILE) -> *mut c_char {
    pg_func!(read_string_with_null);
    let mut i: c_int = 0;
    let mut ch: c_int;
    let mut maxlen: c_int = 256;
    let mut str: *mut c_char = null_mut();

    loop {
        ch = fgetc(fp);
        if ch == EOF {
            if i == 0 {
                return null_mut();
            } else {
                elog!(FATAL, "invalid format of exec config params file");
            }
        }
        if i == 0 {
            str = guc_malloc(FATAL, maxlen as usize) as *mut c_char;
        } else if i == maxlen {
            maxlen *= 2;
            str = guc_realloc(FATAL, str as *mut c_void, maxlen as usize) as *mut c_char;
        }
        *str.offset(i as isize) = ch as c_char;
        i += 1;
        if ch == 0 {
            break;
        }
    }

    str
}

/*
 *	This routine loads a previous postmaster dump of its non-default
 *	settings.
 */
#[cfg(EXEC_BACKEND)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn read_nondefault_variables() {
    pg_func!(read_nondefault_variables);
    let fp: *mut FILE;
    let mut varname: *mut c_char;
    let mut varvalue: *mut c_char;
    let mut varsourcefile: *mut c_char;
    let mut varsourceline: c_int = 0;
    let mut varsource: GucSource = 0;
    let mut varscontext: GucContext = 0;
    let mut varsrole: Oid = 0;

    /*
     * Open file
     */
    fp = AllocateFile(CONFIG_EXEC_PARAMS.as_ptr(), c"r".as_ptr());
    if fp.is_null() {
        /* File not found is fine */
        if *libc::errno() != ENOENT {
            ereport!(
                FATAL,
                errcode_for_file_access(),
                errmsg!(
                    "could not read from file \"%s\": %m",
                    CONFIG_EXEC_PARAMS.as_ptr()
                )
            );
        }
        return;
    }

    loop {
        varname = read_string_with_null(fp);
        if varname.is_null() {
            break;
        }

        if find_option(varname, true, false, FATAL).is_null() {
            elog!(
                FATAL,
                "failed to locate variable \"%s\" in exec config params file",
                varname
            );
        }

        varvalue = read_string_with_null(fp);
        if varvalue.is_null() {
            elog!(FATAL, "invalid format of exec config params file");
        }
        varsourcefile = read_string_with_null(fp);
        if varsourcefile.is_null() {
            elog!(FATAL, "invalid format of exec config params file");
        }
        if fread(
            &raw mut varsourceline as *mut c_void,
            1,
            size_of::<c_int>() as _,
            fp,
        ) != size_of::<c_int>() as _
        {
            elog!(FATAL, "invalid format of exec config params file");
        }
        if fread(
            &raw mut varsource as *mut c_void,
            1,
            size_of::<GucSource>() as _,
            fp,
        ) != size_of::<GucSource>() as _
        {
            elog!(FATAL, "invalid format of exec config params file");
        }
        if fread(
            &raw mut varscontext as *mut c_void,
            1,
            size_of::<GucContext>() as _,
            fp,
        ) != size_of::<GucContext>() as _
        {
            elog!(FATAL, "invalid format of exec config params file");
        }
        if fread(
            &raw mut varsrole as *mut c_void,
            1,
            size_of::<Oid>() as _,
            fp,
        ) != size_of::<Oid>() as _
        {
            elog!(FATAL, "invalid format of exec config params file");
        }

        let _ = set_config_option_ext(
            varname,
            varvalue,
            varscontext,
            varsource,
            varsrole,
            GUC_ACTION_SET,
            true,
            0,
            true,
        );
        if *varsourcefile.offset(0) != 0 {
            set_config_sourcefile(varname, varsourcefile, varsourceline);
        }

        guc_free(varname as *mut c_void);
        guc_free(varvalue as *mut c_void);
        guc_free(varsourcefile as *mut c_void);
    }

    FreeFile(fp);
}

/*
 * can_skip_gucvar:
 * Decide whether SerializeGUCState can skip sending this GUC variable,
 * or whether RestoreGUCState can skip resetting this GUC to default.
 *
 * It is somewhat magical and fragile that the same test works for both cases.
 * Realize in particular that we are very likely selecting different sets of
 * GUCs on the leader and worker sides!  Be sure you've understood the
 * comments here and in RestoreGUCState thoroughly before changing this.
 */
unsafe fn can_skip_gucvar(gconf: *mut config_generic) -> bool {
    /*
     * We can skip GUCs that are guaranteed to have the same values in leaders
     * and workers.  (Note it is critical that the leader and worker have the
     * same idea of which GUCs fall into this category.  It's okay to consider
     * context and name for this purpose, since those are unchanging
     * properties of a GUC.)
     *
     * PGC_POSTMASTER variables always have the same value in every child of a
     * particular postmaster, so the worker will certainly have the right
     * value already.  Likewise, PGC_INTERNAL variables are set by special
     * mechanisms (if indeed they aren't compile-time constants).  So we may
     * always skip these.
     *
     * For all other GUCs, we skip if the GUC has its compiled-in default
     * value (i.e., source == PGC_S_DEFAULT).  On the leader side, this means
     * we don't send GUCs that have their default values, which typically
     * saves lots of work.  On the worker side, this means we don't need to
     * reset the GUC to default because it already has that value.  See
     * comments in RestoreGUCState for more info.
     */
    (*gconf).context == PGC_POSTMASTER
        || (*gconf).context == PGC_INTERNAL
        || (*gconf).source == PGC_S_DEFAULT
}

/*
 * estimate_variable_size:
 *		Compute space needed for dumping the given GUC variable.
 *
 * It's OK to overestimate, but not to underestimate.
 */
unsafe fn estimate_variable_size(gconf: *mut config_generic) -> Size {
    let mut size: Size;
    let mut valsize: Size = 0;

    /* Skippable GUCs consume zero space. */
    if can_skip_gucvar(gconf) {
        return 0;
    }

    /* Name, plus trailing zero byte. */
    size = strlen((*gconf).name) + 1;

    /* Get the maximum display length of the GUC value. */
    match (*gconf).vartype {
        PGC_BOOL => {
            valsize = 5; /* max(strlen('true'), strlen('false')) */
        }

        PGC_INT => {
            let conf: *mut config_int = &raw mut (*gconf).__bindgen_anon_1._int;

            /*
             * Instead of getting the exact display length, use max
             * length.  Also reduce the max length for typical ranges of
             * small values.  Maximum value is 2147483647, i.e. 10 chars.
             * Include one byte for sign.
             */
            if libc::abs(*(*conf).variable) < 1000 {
                valsize = 3 + 1;
            } else {
                valsize = 10 + 1;
            }
        }

        PGC_REAL => {
            /*
             * We are going to print it with %e with REALTYPE_PRECISION
             * fractional digits.  Account for sign, leading digit,
             * decimal point, and exponent with up to 3 digits.  E.g.
             * -3.99329042340000021e+110
             */
            valsize = (1 + 1 + 1 + REALTYPE_PRECISION + 5) as Size;
        }

        PGC_STRING => {
            let conf: *mut config_string = &raw mut (*gconf).__bindgen_anon_1._string;

            /*
             * If the value is NULL, we transmit it as an empty string.
             * Although this is not physically the same value, GUC
             * generally treats a NULL the same as empty string.
             */
            if !(*(*conf).variable).is_null() {
                valsize = strlen(*(*conf).variable);
            } else {
                valsize = 0;
            }
        }

        PGC_ENUM => {
            let conf: *mut config_enum = &raw mut (*gconf).__bindgen_anon_1._enum;

            valsize = strlen(config_enum_lookup_by_value(gconf, *(*conf).variable));
        }
        _ => {}
    }

    /* Allow space for terminating zero-byte for value */
    size = add_size(size, valsize + 1);

    if !(*gconf).sourcefile.is_null() {
        size = add_size(size, strlen((*gconf).sourcefile));
    }

    /* Allow space for terminating zero-byte for sourcefile */
    size = add_size(size, 1);

    /* Include line whenever file is nonempty. */
    if !(*gconf).sourcefile.is_null() && *(*gconf).sourcefile.offset(0) != 0 {
        size = add_size(size, size_of::<c_int>());
    }

    size = add_size(size, size_of::<GucSource>());
    size = add_size(size, size_of::<GucContext>());
    size = add_size(size, size_of::<Oid>());

    size
}

/*
 * EstimateGUCStateSpace:
 * Returns the size needed to store the GUC state for the current process
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EstimateGUCStateSpace() -> Size {
    let mut size: Size;
    let mut iter: dlist_iter = dlist_iter {
        cur: null_mut(),
        end: null_mut(),
    };

    /* Add space reqd for saving the data size of the guc state */
    size = size_of::<Size>();

    /*
     * Add up the space needed for each GUC variable.
     *
     * We need only process non-default GUCs.
     */
    dlist_foreach!(iter, &raw mut guc_nondef_list, {
        let gconf: *mut config_generic = dlist_container!(config_generic, nondef_link, iter.cur);

        size = add_size(size, estimate_variable_size(gconf));
    });

    size
}

/*
 * do_serialize:
 * Copies the formatted string into the destination.  Moves ahead the
 * destination pointer, and decrements the maxbytes by that many bytes. If
 * maxbytes is not sufficient to copy the string, error out.
 *
 * The C function is variadic, which stable Rust cannot define (RULES.md,
 * section 4, the jsonlog.c precedent).  It is this macro, which formats with
 * snprintf! (pg_snprintf, which is pg_vsnprintf as the C's vsnprintf is),
 * the format checked against the arguments, between two private functions
 * holding the code before and after the C's formatting call:
 *
 *	if (*maxbytes <= 0)
 *		elog(ERROR, "not enough space to serialize GUC state");
 *
 *	va_start(vargs, fmt);
 *	n = vsnprintf(*destptr, *maxbytes, fmt, vargs);
 *	va_end(vargs);
 *
 * The format must be a literal; the one C call with a computed format
 * ("true" or "false") is written as two calls.
 */
macro_rules! do_serialize {
    ($destptr:expr, $maxbytes:expr, $fmt:literal $(, $arg:expr)* $(,)?) => {{
        let __destptr: *mut *mut c_char = $destptr;
        let __maxbytes: *mut Size = $maxbytes;

        do_serialize_start(__maxbytes);
        let __n: c_int = snprintf!(*__destptr, *__maxbytes, $fmt $(, $arg)*);
        do_serialize_finish(
            __destptr,
            __maxbytes,
            __n,
            ::core::concat!($fmt, "\0").as_ptr().cast::<c_char>(),
        );
    }};
}

/* do_serialize, before the formatting */
unsafe fn do_serialize_start(maxbytes: *mut Size) {
    pg_func!(do_serialize);

    if *maxbytes == 0 {
        /* *maxbytes <= 0 */
        elog!(ERROR, "not enough space to serialize GUC state");
    }
}

/* do_serialize, after the formatting */
unsafe fn do_serialize_finish(
    destptr: *mut *mut c_char,
    maxbytes: *mut Size,
    n: c_int,
    fmt: *const c_char,
) {
    pg_func!(do_serialize);

    if n < 0 {
        /* Shouldn't happen. Better show errno description. */
        elog!(ERROR, "vsnprintf failed: %m with format string \"%s\"", fmt);
    }
    if n as Size >= *maxbytes {
        /* This shouldn't happen either, really. */
        elog!(ERROR, "not enough space to serialize GUC state");
    }

    /* Shift the destptr ahead of the null terminator */
    *destptr = (*destptr).offset((n + 1) as isize);
    *maxbytes -= (n + 1) as Size;
}

/* Binary copy version of do_serialize() */
unsafe fn do_serialize_binary(
    destptr: *mut *mut c_char,
    maxbytes: *mut Size,
    val: *mut c_void,
    valsize: Size,
) {
    pg_func!(do_serialize_binary);

    if valsize > *maxbytes {
        elog!(ERROR, "not enough space to serialize GUC state");
    }

    memcpy(*destptr as *mut c_void, val, valsize);
    *destptr = (*destptr).add(valsize);
    *maxbytes -= valsize;
}

/*
 * serialize_variable:
 * Dumps name, value and other information of a GUC variable into destptr.
 */
unsafe fn serialize_variable(
    destptr: *mut *mut c_char,
    maxbytes: *mut Size,
    gconf: *mut config_generic,
) {
    /* Ignore skippable GUCs. */
    if can_skip_gucvar(gconf) {
        return;
    }

    do_serialize!(destptr, maxbytes, "%s", (*gconf).name);

    match (*gconf).vartype {
        PGC_BOOL => {
            let conf: *mut config_bool = &raw mut (*gconf).__bindgen_anon_1._bool;

            /* do_serialize(destptr, maxbytes, (*conf->variable ? "true" : "false")); */
            if *(*conf).variable {
                do_serialize!(destptr, maxbytes, "true");
            } else {
                do_serialize!(destptr, maxbytes, "false");
            }
        }

        PGC_INT => {
            let conf: *mut config_int = &raw mut (*gconf).__bindgen_anon_1._int;

            do_serialize!(destptr, maxbytes, "%d", *(*conf).variable);
        }

        PGC_REAL => {
            let conf: *mut config_real = &raw mut (*gconf).__bindgen_anon_1._real;

            do_serialize!(
                destptr,
                maxbytes,
                "%.*e",
                REALTYPE_PRECISION,
                *(*conf).variable
            );
        }

        PGC_STRING => {
            let conf: *mut config_string = &raw mut (*gconf).__bindgen_anon_1._string;

            /* NULL becomes empty string, see estimate_variable_size() */
            do_serialize!(
                destptr,
                maxbytes,
                "%s",
                if !(*(*conf).variable).is_null() {
                    *(*conf).variable as *const c_char
                } else {
                    c"".as_ptr()
                }
            );
        }

        PGC_ENUM => {
            let conf: *mut config_enum = &raw mut (*gconf).__bindgen_anon_1._enum;

            /* evaluated before do_serialize's space check, as the C's argument is */
            let enumname: *const c_char = config_enum_lookup_by_value(gconf, *(*conf).variable);

            do_serialize!(destptr, maxbytes, "%s", enumname);
        }
        _ => {}
    }

    do_serialize!(
        destptr,
        maxbytes,
        "%s",
        if !(*gconf).sourcefile.is_null() {
            (*gconf).sourcefile as *const c_char
        } else {
            c"".as_ptr()
        }
    );

    if !(*gconf).sourcefile.is_null() && *(*gconf).sourcefile.offset(0) != 0 {
        do_serialize_binary(
            destptr,
            maxbytes,
            &raw mut (*gconf).sourceline as *mut c_void,
            size_of::<c_int>(),
        );
    }

    do_serialize_binary(
        destptr,
        maxbytes,
        &raw mut (*gconf).source as *mut c_void,
        size_of::<GucSource>(),
    );
    do_serialize_binary(
        destptr,
        maxbytes,
        &raw mut (*gconf).scontext as *mut c_void,
        size_of::<GucContext>(),
    );
    do_serialize_binary(
        destptr,
        maxbytes,
        &raw mut (*gconf).srole as *mut c_void,
        size_of::<Oid>(),
    );
}

/*
 * SerializeGUCState:
 * Dumps the complete GUC state onto the memory location at start_address.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SerializeGUCState(maxsize: Size, start_address: *mut c_char) {
    let mut curptr: *mut c_char;
    let actual_size: Size;
    let mut bytes_left: Size;
    let mut iter: dlist_iter = dlist_iter {
        cur: null_mut(),
        end: null_mut(),
    };

    /* Reserve space for saving the actual size of the guc state */
    Assert!(maxsize > size_of::<Size>());
    curptr = start_address.add(size_of::<Size>());
    bytes_left = maxsize - size_of::<Size>();

    /* We need only consider GUCs with source not PGC_S_DEFAULT */
    dlist_foreach!(iter, &raw mut guc_nondef_list, {
        let gconf: *mut config_generic = dlist_container!(config_generic, nondef_link, iter.cur);

        serialize_variable(&raw mut curptr, &raw mut bytes_left, gconf);
    });

    /* Store actual size without assuming alignment of start_address. */
    actual_size = maxsize - bytes_left - size_of::<Size>();
    memcpy(
        start_address as *mut c_void,
        &raw const actual_size as *const c_void,
        size_of::<Size>(),
    );
}

/*
 * read_gucstate:
 * Actually it does not read anything, just returns the srcptr. But it does
 * move the srcptr past the terminating zero byte, so that the caller is ready
 * to read the next string.
 */
unsafe fn read_gucstate(srcptr: *mut *mut c_char, srcend: *mut c_char) -> *mut c_char {
    pg_func!(read_gucstate);
    let retptr: *mut c_char = *srcptr;
    let mut ptr: *mut c_char;

    if *srcptr >= srcend {
        elog!(ERROR, "incomplete GUC state");
    }

    /* The string variables are all null terminated */
    ptr = *srcptr;
    while ptr < srcend && *ptr != 0 {
        ptr = ptr.add(1);
    }

    if ptr >= srcend {
        elog!(ERROR, "could not find null terminator in GUC state");
    }

    /* Set the new position to the byte following the terminating NUL */
    *srcptr = ptr.add(1);

    retptr
}

/* Binary read version of read_gucstate(). Copies into dest */
unsafe fn read_gucstate_binary(
    srcptr: *mut *mut c_char,
    srcend: *mut c_char,
    dest: *mut c_void,
    size: Size,
) {
    pg_func!(read_gucstate_binary);

    if (*srcptr).wrapping_add(size) > srcend {
        elog!(ERROR, "incomplete GUC state");
    }

    memcpy(dest, *srcptr as *const c_void, size);
    *srcptr = (*srcptr).add(size);
}

/*
 * Callback used to add a context message when reporting errors that occur
 * while trying to restore GUCs in parallel workers.
 */
unsafe extern "C" fn guc_restore_error_context_callback(arg: *mut c_void) {
    let error_context_name_and_value: *mut *mut c_char = arg as *mut *mut c_char;

    if !error_context_name_and_value.is_null() {
        errcontext!(
            "while setting parameter \"%s\" to \"%s\"",
            *error_context_name_and_value.offset(0),
            *error_context_name_and_value.offset(1)
        );
    }
}

/*
 * RestoreGUCState:
 * Reads the GUC state at the specified address and sets this process's
 * GUCs to match.
 *
 * Note that this provides the worker with only a very shallow view of the
 * leader's GUC state: we'll know about the currently active values, but not
 * about stacked or reset values.  That's fine since the worker is just
 * executing one part of a query, within which the active values won't change
 * and the stacked values are invisible.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RestoreGUCState(gucstate: *mut c_void) {
    pg_func!(RestoreGUCState);
    let mut varname: *mut c_char;
    let mut varvalue: *mut c_char;
    let mut varsourcefile: *mut c_char;
    let mut varsourceline: c_int = 0;
    let mut varsource: GucSource = 0;
    let mut varscontext: GucContext = 0;
    let mut varsrole: Oid = 0;
    let mut srcptr: *mut c_char = gucstate as *mut c_char;
    let srcend: *mut c_char;
    let mut len: Size = 0;
    let mut iter: dlist_mutable_iter = dlist_mutable_iter {
        cur: null_mut(),
        next: null_mut(),
        end: null_mut(),
    };
    let mut error_context_callback: ErrorContextCallback = core::mem::zeroed(); /* uninitialized in the C */

    /*
     * First, ensure that all potentially-shippable GUCs are reset to their
     * default values.  We must not touch those GUCs that the leader will
     * never ship, while there is no need to touch those that are shippable
     * but already have their default values.  Thus, this ends up being the
     * same test that SerializeGUCState uses, even though the sets of
     * variables involved may well be different since the leader's set of
     * variables-not-at-default-values can differ from the set that are
     * not-default in this freshly started worker.
     *
     * Once we have set all the potentially-shippable GUCs to default values,
     * restoring the GUCs that the leader sent (because they had non-default
     * values over there) leads us to exactly the set of GUC values that the
     * leader has.  This is true even though the worker may have initially
     * absorbed postgresql.conf settings that the leader hasn't yet seen, or
     * ALTER USER/DATABASE SET settings that were established after the leader
     * started.
     *
     * Note that ensuring all the potential target GUCs are at PGC_S_DEFAULT
     * also ensures that set_config_option won't refuse to set them because of
     * source-priority comparisons.
     */
    dlist_foreach_modify!(iter, &raw mut guc_nondef_list, {
        let gconf: *mut config_generic = dlist_container!(config_generic, nondef_link, iter.cur);

        /* Do nothing if non-shippable or if already at PGC_S_DEFAULT. */
        if can_skip_gucvar(gconf) {
            continue;
        }

        /*
         * We can use InitializeOneGUCOption to reset the GUC to default, but
         * first we must free any existing subsidiary data to avoid leaking
         * memory.  The stack must be empty, but we have to clean up all other
         * fields.  Beware that there might be duplicate value or "extra"
         * pointers.  We also have to be sure to take it out of any lists it's
         * in.
         */
        Assert!((*gconf).stack.is_null());
        guc_free((*gconf).extra);
        guc_free((*gconf).last_reported as *mut c_void);
        guc_free((*gconf).sourcefile as *mut c_void);
        match (*gconf).vartype {
            PGC_BOOL | PGC_INT | PGC_REAL | PGC_ENUM => { /* no need to do anything */ }
            PGC_STRING => {
                let conf: *mut config_string = &raw mut (*gconf).__bindgen_anon_1._string;

                guc_free(*(*conf).variable as *mut c_void);
                if !(*conf).reset_val.is_null() && (*conf).reset_val != *(*conf).variable {
                    guc_free((*conf).reset_val as *mut c_void);
                }
            }
            _ => {}
        }
        if !(*gconf).reset_extra.is_null() && (*gconf).reset_extra != (*gconf).extra {
            guc_free((*gconf).reset_extra);
        }
        /* Remove it from any lists it's in. */
        RemoveGUCFromLists(gconf);
        /* Now we can reset the struct to PGS_S_DEFAULT state. */
        InitializeOneGUCOption(gconf);
    });

    /* First item is the length of the subsequent data */
    memcpy(
        &raw mut len as *mut c_void,
        gucstate as *const c_void,
        size_of::<Size>(),
    );

    srcptr = srcptr.add(size_of::<Size>());
    srcend = srcptr.add(len);

    /* If the GUC value check fails, we want errors to show useful context. */
    error_context_callback.callback = Some(guc_restore_error_context_callback);
    error_context_callback.previous = error_context_stack;
    error_context_callback.arg = null_mut();
    error_context_stack = &raw mut error_context_callback;

    /* Restore all the listed GUCs. */
    while srcptr < srcend {
        let result: c_int;
        let mut error_context_name_and_value: [*mut c_char; 2] = [null_mut(); 2];

        varname = read_gucstate(&raw mut srcptr, srcend);
        varvalue = read_gucstate(&raw mut srcptr, srcend);
        varsourcefile = read_gucstate(&raw mut srcptr, srcend);
        if *varsourcefile.offset(0) != 0 {
            read_gucstate_binary(
                &raw mut srcptr,
                srcend,
                &raw mut varsourceline as *mut c_void,
                size_of::<c_int>(),
            );
        } else {
            varsourceline = 0;
        }
        read_gucstate_binary(
            &raw mut srcptr,
            srcend,
            &raw mut varsource as *mut c_void,
            size_of::<GucSource>(),
        );
        read_gucstate_binary(
            &raw mut srcptr,
            srcend,
            &raw mut varscontext as *mut c_void,
            size_of::<GucContext>(),
        );
        read_gucstate_binary(
            &raw mut srcptr,
            srcend,
            &raw mut varsrole as *mut c_void,
            size_of::<Oid>(),
        );

        error_context_name_and_value[0] = varname;
        error_context_name_and_value[1] = varvalue;
        error_context_callback.arg = (&raw mut error_context_name_and_value).cast::<c_void>();
        result = set_config_option_ext(
            varname,
            varvalue,
            varscontext,
            varsource,
            varsrole,
            GUC_ACTION_SET,
            true,
            ERROR,
            true,
        );
        if result <= 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INTERNAL_ERROR),
                errmsg!("parameter \"%s\" could not be set", varname)
            );
        }
        if *varsourcefile.offset(0) != 0 {
            set_config_sourcefile(varname, varsourcefile, varsourceline);
        }
        error_context_callback.arg = null_mut();
    }

    error_context_stack = error_context_callback.previous;
}

/*
 * A little "long argument" simulation, although not quite GNU
 * compliant. Takes a string of the form "some-option=some value" and
 * returns name = "some_option" and value = "some value" in palloc'ed
 * storage. Note that '-' is converted to '_' in the option name. If
 * there is no '=' in the input string then value will be NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ParseLongOption(
    string: *const c_char,
    name: *mut *mut c_char,
    value: *mut *mut c_char,
) {
    let equal_pos: usize;

    Assert!(!string.is_null());
    Assert!(!name.is_null());
    Assert!(!value.is_null());

    equal_pos = libc::strcspn(string, c"=".as_ptr());

    if *string.add(equal_pos) == b'=' as c_char {
        *name = palloc(equal_pos + 1) as *mut c_char;
        strlcpy(*name, string, (equal_pos + 1) as _);

        *value = pstrdup(string.add(equal_pos + 1));
    } else {
        /* no equal sign in string */
        *name = pstrdup(string);
        *value = null_mut();
    }

    let mut cp: *mut c_char = *name;
    while *cp != 0 {
        if *cp == b'-' as c_char {
            *cp = b'_' as c_char;
        }
        cp = cp.add(1);
    }
}

/*
 * Transform array of GUC settings into lists of names and values. The lists
 * are faster to process in cases where the settings must be applied
 * repeatedly (e.g. for each function invocation).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TransformGUCArray(
    array: *mut ArrayType,
    names: *mut *mut List,
    values: *mut *mut List,
) {
    pg_func!(TransformGUCArray);
    Assert!(!array.is_null());
    Assert!(ARR_ELEMTYPE(array) == TEXTOID as Oid);
    Assert!(ARR_NDIM(array) == 1);
    Assert!(*ARR_LBOUND(array).offset(0) == 1);

    *names = NIL;
    *values = NIL;
    let mut i: c_int = 1;
    while i <= *ARR_DIMS(array).offset(0) {
        let d: Datum;
        let mut isnull: bool = false;
        let s: *mut c_char;
        let mut name: *mut c_char = null_mut();
        let mut value: *mut c_char = null_mut();

        d = array_ref(
            array,
            1,
            &raw mut i,
            -1,                     /* varlenarray */
            -1,                     /* TEXT's typlen */
            false,                  /* TEXT's typbyval */
            TYPALIGN_INT as c_char, /* TEXT's typalign */
            &raw mut isnull,
        );

        if isnull {
            i += 1;
            continue;
        }

        s = TextDatumGetCString(d);

        ParseLongOption(s, &raw mut name, &raw mut value);
        if value.is_null() {
            ereport!(
                WARNING,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("could not parse setting for parameter \"%s\"", name)
            );
            pfree(name as *mut c_void);
            i += 1;
            continue;
        }

        *names = lappend(*names, name as *mut c_void);
        *values = lappend(*values, value as *mut c_void);

        pfree(s as *mut c_void);
        i += 1;
    }
}

/*
 * Handle options fetched from pg_db_role_setting.setconfig,
 * pg_proc.proconfig, etc.  Caller must specify proper context/source/action.
 *
 * The array parameter must be an array of TEXT (it must not be NULL).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcessGUCArray(
    array: *mut ArrayType,
    context: GucContext,
    source: GucSource,
    action: GucAction,
) {
    let mut gucNames: *mut List = NIL;
    let mut gucValues: *mut List = NIL;
    let mut lc1: *mut ListCell;
    let mut lc2: *mut ListCell;

    TransformGUCArray(array, &raw mut gucNames, &raw mut gucValues);
    forboth!(lc1, gucNames, lc2, gucValues, {
        let name: *mut c_char = *lfirst(lc1) as *mut c_char;
        let value: *mut c_char = *lfirst(lc2) as *mut c_char;

        let _ = set_config_option(name, value, context, source, action, true, 0, false);

        pfree(name as *mut c_void);
        pfree(value as *mut c_void);
    });

    list_free(gucNames);
    list_free(gucValues);
}

/*
 * Add an entry to an option array.  The array parameter may be NULL
 * to indicate the current table entry is NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GUCArrayAdd(
    array: *mut ArrayType,
    mut name: *const c_char,
    value: *const c_char,
) -> *mut ArrayType {
    let record: *mut config_generic;
    let mut datum: Datum;
    let newval: *mut c_char;
    let a: *mut ArrayType;

    Assert!(!name.is_null());
    Assert!(!value.is_null());

    /* test if the option is valid and we're allowed to set it */
    let _ = validate_option_array_item(name, value, false);

    /* normalize name (converts obsolete GUC names to modern spellings) */
    record = find_option(name, false, true, WARNING);
    if !record.is_null() {
        name = (*record).name;
    }

    /* build new item for array */
    newval = psprintf!("%s=%s", name, value);
    datum = CStringGetTextDatum(newval);

    if !array.is_null() {
        let mut index: c_int;
        let mut isnull: bool = false;

        Assert!(ARR_ELEMTYPE(array) == TEXTOID as Oid);
        Assert!(ARR_NDIM(array) == 1);
        Assert!(*ARR_LBOUND(array).offset(0) == 1);

        index = *ARR_DIMS(array).offset(0) + 1; /* add after end */

        let mut i: c_int = 1;
        while i <= *ARR_DIMS(array).offset(0) {
            let d: Datum;
            let current: *mut c_char;

            d = array_ref(
                array,
                1,
                &raw mut i,
                -1,                     /* varlenarray */
                -1,                     /* TEXT's typlen */
                false,                  /* TEXT's typbyval */
                TYPALIGN_INT as c_char, /* TEXT's typalign */
                &raw mut isnull,
            );
            if isnull {
                i += 1;
                continue;
            }
            current = TextDatumGetCString(d);

            /* check for match up through and including '=' */
            if strncmp(current, newval, strlen(name) + 1) == 0 {
                index = i;
                break;
            }
            i += 1;
        }

        a = array_set(
            array,
            1,
            &raw mut index,
            datum,
            false,
            -1,                     /* varlena array */
            -1,                     /* TEXT's typlen */
            false,                  /* TEXT's typbyval */
            TYPALIGN_INT as c_char, /* TEXT's typalign */
        );
    } else {
        a = construct_array_builtin(&raw mut datum, 1, TEXTOID as Oid);
    }

    a
}

/*
 * Delete an entry from an option array.  The array parameter may be NULL
 * to indicate the current table entry is NULL.  Also, if the return value
 * is NULL then a null should be stored.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GUCArrayDelete(
    array: *mut ArrayType,
    mut name: *const c_char,
) -> *mut ArrayType {
    let record: *mut config_generic;
    let mut newarray: *mut ArrayType;
    let mut index: c_int;

    Assert!(!name.is_null());

    /* test if the option is valid and we're allowed to set it */
    let _ = validate_option_array_item(name, null(), false);

    /* normalize name (converts obsolete GUC names to modern spellings) */
    record = find_option(name, false, true, WARNING);
    if !record.is_null() {
        name = (*record).name;
    }

    /* if array is currently null, then surely nothing to delete */
    if array.is_null() {
        return null_mut();
    }

    newarray = null_mut();
    index = 1;

    let mut i: c_int = 1;
    while i <= *ARR_DIMS(array).offset(0) {
        let mut d: Datum;
        let val: *mut c_char;
        let mut isnull: bool = false;

        d = array_ref(
            array,
            1,
            &raw mut i,
            -1,                     /* varlenarray */
            -1,                     /* TEXT's typlen */
            false,                  /* TEXT's typbyval */
            TYPALIGN_INT as c_char, /* TEXT's typalign */
            &raw mut isnull,
        );
        if isnull {
            i += 1;
            continue;
        }
        val = TextDatumGetCString(d);

        /* ignore entry if it's what we want to delete */
        if strncmp(val, name, strlen(name)) == 0 && *val.add(strlen(name)) == b'=' as c_char {
            i += 1;
            continue;
        }

        /* else add it to the output array */
        if !newarray.is_null() {
            newarray = array_set(
                newarray,
                1,
                &raw mut index,
                d,
                false,
                -1,                     /* varlenarray */
                -1,                     /* TEXT's typlen */
                false,                  /* TEXT's typbyval */
                TYPALIGN_INT as c_char, /* TEXT's typalign */
            );
        } else {
            newarray = construct_array_builtin(&raw mut d, 1, TEXTOID as Oid);
        }

        index += 1;
        i += 1;
    }

    newarray
}

/*
 * Given a GUC array, delete all settings from it that our permission
 * level allows: if superuser, delete them all; if regular user, only
 * those that are PGC_USERSET or we have permission to set
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GUCArrayReset(array: *mut ArrayType) -> *mut ArrayType {
    let mut newarray: *mut ArrayType;
    let mut index: c_int;

    /* if array is currently null, nothing to do */
    if array.is_null() {
        return null_mut();
    }

    /* if we're superuser, we can delete everything, so just do it */
    if superuser() {
        return null_mut();
    }

    newarray = null_mut();
    index = 1;

    let mut i: c_int = 1;
    while i <= *ARR_DIMS(array).offset(0) {
        let mut d: Datum;
        let val: *mut c_char;
        let eqsgn: *mut c_char;
        let mut isnull: bool = false;

        d = array_ref(
            array,
            1,
            &raw mut i,
            -1,                     /* varlenarray */
            -1,                     /* TEXT's typlen */
            false,                  /* TEXT's typbyval */
            TYPALIGN_INT as c_char, /* TEXT's typalign */
            &raw mut isnull,
        );
        if isnull {
            i += 1;
            continue;
        }
        val = TextDatumGetCString(d);

        eqsgn = strchr(val, b'=' as c_int);
        *eqsgn = 0;

        /* skip if we have permission to delete it */
        if validate_option_array_item(val, null(), true) {
            i += 1;
            continue;
        }

        /* else add it to the output array */
        if !newarray.is_null() {
            newarray = array_set(
                newarray,
                1,
                &raw mut index,
                d,
                false,
                -1,                     /* varlenarray */
                -1,                     /* TEXT's typlen */
                false,                  /* TEXT's typbyval */
                TYPALIGN_INT as c_char, /* TEXT's typalign */
            );
        } else {
            newarray = construct_array_builtin(&raw mut d, 1, TEXTOID as Oid);
        }

        index += 1;
        pfree(val as *mut c_void);
        i += 1;
    }

    newarray
}

/*
 * Validate a proposed option setting for GUCArrayAdd/Delete/Reset.
 *
 * name is the option name.  value is the proposed value for the Add case,
 * or NULL for the Delete/Reset cases.  If skipIfNoPermissions is true, it's
 * not an error to have no permissions to set the option.
 *
 * Returns true if OK, false if skipIfNoPermissions is true and user does not
 * have permission to change this option (all other error cases result in an
 * error being thrown).
 */
#[allow(clippy::if_same_then_else)] /* as the C has it */
unsafe fn validate_option_array_item(
    name: *const c_char,
    value: *const c_char,
    skipIfNoPermissions: bool,
) -> bool {
    pg_func!(validate_option_array_item);
    let gconf: *mut config_generic;
    let reset_custom: bool;

    /*
     * There are three cases to consider:
     *
     * name is a known GUC variable.  Check the value normally, check
     * permissions normally (i.e., allow if variable is USERSET, or if it's
     * SUSET and user is superuser or holds ACL_SET permissions).
     *
     * name is not known, but exists or can be created as a placeholder (i.e.,
     * it has a valid custom name).  We allow this case if you're a superuser,
     * otherwise not.  Superusers are assumed to know what they're doing. We
     * can't allow it for other users, because when the placeholder is
     * resolved it might turn out to be a SUSET variable.  (With currently
     * available infrastructure, we can actually handle such cases within the
     * current session --- but once an entry is made in pg_db_role_setting,
     * it's assumed to be fully validated.)
     *
     * name is not known and can't be created as a placeholder.  Throw error,
     * unless skipIfNoPermissions or reset_custom is true.  If reset_custom is
     * true, this is a RESET or RESET ALL operation for an unknown custom GUC
     * with a reserved prefix, in which case we want to fall through to the
     * placeholder case described in the preceding paragraph (else there'd be
     * no way for users to remove them).  Otherwise, return false.
     */
    reset_custom = value.is_null() && valid_custom_variable_name(name);
    gconf = find_option(name, true, skipIfNoPermissions || reset_custom, ERROR);
    if gconf.is_null() && !reset_custom {
        /* not known, failed to make a placeholder */
        return false;
    }

    if gconf.is_null() || ((*gconf).flags & GUC_CUSTOM_PLACEHOLDER) != 0 {
        /*
         * We cannot do any meaningful check on the value, so only permissions
         * are useful to check.
         */
        if superuser()
            || pg_parameter_aclcheck(name, GetUserId(), ACL_SET as AclMode) == ACLCHECK_OK
        {
            return true;
        }
        if skipIfNoPermissions {
            return false;
        }
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("permission denied to set parameter \"%s\"", name)
        );
    }

    /* manual permissions check so we can avoid an error being thrown */
    if (*gconf).context == PGC_USERSET {
        /* ok */
    } else if (*gconf).context == PGC_SUSET
        && (superuser()
            || pg_parameter_aclcheck(name, GetUserId(), ACL_SET as AclMode) == ACLCHECK_OK)
    {
        /* ok */
    } else if skipIfNoPermissions {
        return false;
    }
    /* if a permissions error should be thrown, let set_config_option do it */

    /* test for permissions and valid option value */
    let _ = set_config_option(
        name,
        value,
        if superuser() { PGC_SUSET } else { PGC_USERSET },
        PGC_S_TEST,
        GUC_ACTION_SET,
        false,
        0,
        false,
    );

    true
}

/*
 * Called by check_hooks that want to override the normal
 * ERRCODE_INVALID_PARAMETER_VALUE SQLSTATE for check hook failures.
 *
 * Note that GUC_check_errmsg() etc are just macros that result in a direct
 * assignment to the associated variables.  That is ugly, but forced by the
 * limitations of C's macro mechanisms.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GUC_check_errcode(sqlerrcode: c_int) {
    GUC_check_errcode_value = sqlerrcode;
}

/*
 * Convenience functions to manage calling a variable's check_hook.
 * These mostly take care of the protocol for letting check hooks supply
 * portions of the error report on failure.
 */

unsafe fn call_bool_check_hook(
    conf: *const config_generic,
    newval: *mut bool,
    extra: *mut *mut c_void,
    source: GucSource,
    elevel: c_int,
) -> bool {
    pg_func!(call_bool_check_hook);
    /* Quick success if no hook */
    if (*conf).__bindgen_anon_1._bool.check_hook.is_none() {
        return true;
    }

    /* Reset variables that might be set by hook */
    GUC_check_errcode_value = ERRCODE_INVALID_PARAMETER_VALUE;
    GUC_check_errmsg_string = null_mut();
    GUC_check_errdetail_string = null_mut();
    GUC_check_errhint_string = null_mut();

    if !(*conf).__bindgen_anon_1._bool.check_hook.unwrap_unchecked()(newval, extra, source) {
        ereport!(
            elevel,
            errcode(GUC_check_errcode_value),
            if !GUC_check_errmsg_string.is_null() {
                errmsg_internal!("%s", GUC_check_errmsg_string)
            } else {
                errmsg!(
                    "invalid value for parameter \"%s\": %d",
                    (*conf).name,
                    *newval as c_int
                )
            },
            if !GUC_check_errdetail_string.is_null() {
                errdetail_internal!("%s", GUC_check_errdetail_string)
            } else {
                0
            },
            if !GUC_check_errhint_string.is_null() {
                errhint!("%s", GUC_check_errhint_string)
            } else {
                0
            }
        );
        /* Flush strings created in ErrorContext (ereport might not have) */
        FlushErrorState();
        return false;
    }

    true
}

unsafe fn call_int_check_hook(
    conf: *const config_generic,
    newval: *mut c_int,
    extra: *mut *mut c_void,
    source: GucSource,
    elevel: c_int,
) -> bool {
    pg_func!(call_int_check_hook);
    /* Quick success if no hook */
    if (*conf).__bindgen_anon_1._int.check_hook.is_none() {
        return true;
    }

    /* Reset variables that might be set by hook */
    GUC_check_errcode_value = ERRCODE_INVALID_PARAMETER_VALUE;
    GUC_check_errmsg_string = null_mut();
    GUC_check_errdetail_string = null_mut();
    GUC_check_errhint_string = null_mut();

    if !(*conf).__bindgen_anon_1._int.check_hook.unwrap_unchecked()(newval, extra, source) {
        ereport!(
            elevel,
            errcode(GUC_check_errcode_value),
            if !GUC_check_errmsg_string.is_null() {
                errmsg_internal!("%s", GUC_check_errmsg_string)
            } else {
                errmsg!(
                    "invalid value for parameter \"%s\": %d",
                    (*conf).name,
                    *newval
                )
            },
            if !GUC_check_errdetail_string.is_null() {
                errdetail_internal!("%s", GUC_check_errdetail_string)
            } else {
                0
            },
            if !GUC_check_errhint_string.is_null() {
                errhint!("%s", GUC_check_errhint_string)
            } else {
                0
            }
        );
        /* Flush strings created in ErrorContext (ereport might not have) */
        FlushErrorState();
        return false;
    }

    true
}

unsafe fn call_real_check_hook(
    conf: *const config_generic,
    newval: *mut c_double,
    extra: *mut *mut c_void,
    source: GucSource,
    elevel: c_int,
) -> bool {
    pg_func!(call_real_check_hook);
    /* Quick success if no hook */
    if (*conf).__bindgen_anon_1._real.check_hook.is_none() {
        return true;
    }

    /* Reset variables that might be set by hook */
    GUC_check_errcode_value = ERRCODE_INVALID_PARAMETER_VALUE;
    GUC_check_errmsg_string = null_mut();
    GUC_check_errdetail_string = null_mut();
    GUC_check_errhint_string = null_mut();

    if !(*conf).__bindgen_anon_1._real.check_hook.unwrap_unchecked()(newval, extra, source) {
        ereport!(
            elevel,
            errcode(GUC_check_errcode_value),
            if !GUC_check_errmsg_string.is_null() {
                errmsg_internal!("%s", GUC_check_errmsg_string)
            } else {
                errmsg!(
                    "invalid value for parameter \"%s\": %g",
                    (*conf).name,
                    *newval
                )
            },
            if !GUC_check_errdetail_string.is_null() {
                errdetail_internal!("%s", GUC_check_errdetail_string)
            } else {
                0
            },
            if !GUC_check_errhint_string.is_null() {
                errhint!("%s", GUC_check_errhint_string)
            } else {
                0
            }
        );
        /* Flush strings created in ErrorContext (ereport might not have) */
        FlushErrorState();
        return false;
    }

    true
}

unsafe fn call_string_check_hook(
    conf: *const config_generic,
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    source: GucSource,
    elevel: c_int,
) -> bool {
    pg_func!(call_string_check_hook);
    let mut result: bool = true; /* volatile in the C */

    /* Quick success if no hook */
    if (*conf).__bindgen_anon_1._string.check_hook.is_none() {
        return true;
    }

    /*
     * If elevel is ERROR, or if the check_hook itself throws an elog
     * (undesirable, but not always avoidable), make sure we don't leak the
     * already-malloc'd newval string.
     */
    let mut pg_try = PG_TRY(|| {
        /* Reset variables that might be set by hook */
        GUC_check_errcode_value = ERRCODE_INVALID_PARAMETER_VALUE;
        GUC_check_errmsg_string = null_mut();
        GUC_check_errdetail_string = null_mut();
        GUC_check_errhint_string = null_mut();

        if !(*conf)
            .__bindgen_anon_1
            ._string
            .check_hook
            .unwrap_unchecked()(newval, extra, source)
        {
            ereport!(
                elevel,
                errcode(GUC_check_errcode_value),
                if !GUC_check_errmsg_string.is_null() {
                    errmsg_internal!("%s", GUC_check_errmsg_string)
                } else {
                    errmsg!(
                        "invalid value for parameter \"%s\": \"%s\"",
                        (*conf).name,
                        if !(*newval).is_null() {
                            *newval as *const c_char
                        } else {
                            c"".as_ptr()
                        }
                    )
                },
                if !GUC_check_errdetail_string.is_null() {
                    errdetail_internal!("%s", GUC_check_errdetail_string)
                } else {
                    0
                },
                if !GUC_check_errhint_string.is_null() {
                    errhint!("%s", GUC_check_errhint_string)
                } else {
                    0
                }
            );
            /* Flush strings created in ErrorContext (ereport might not have) */
            FlushErrorState();
            result = false;
        }
    });
    if PG_CATCH(&mut pg_try) {
        guc_free(*newval as *mut c_void);
        PG_RE_THROW();
    }
    PG_END_TRY(pg_try);

    result
}

unsafe fn call_enum_check_hook(
    conf: *const config_generic,
    newval: *mut c_int,
    extra: *mut *mut c_void,
    source: GucSource,
    elevel: c_int,
) -> bool {
    pg_func!(call_enum_check_hook);
    /* Quick success if no hook */
    if (*conf).__bindgen_anon_1._enum.check_hook.is_none() {
        return true;
    }

    /* Reset variables that might be set by hook */
    GUC_check_errcode_value = ERRCODE_INVALID_PARAMETER_VALUE;
    GUC_check_errmsg_string = null_mut();
    GUC_check_errdetail_string = null_mut();
    GUC_check_errhint_string = null_mut();

    if !(*conf).__bindgen_anon_1._enum.check_hook.unwrap_unchecked()(newval, extra, source) {
        ereport!(
            elevel,
            errcode(GUC_check_errcode_value),
            if !GUC_check_errmsg_string.is_null() {
                errmsg_internal!("%s", GUC_check_errmsg_string)
            } else {
                errmsg!(
                    "invalid value for parameter \"%s\": \"%s\"",
                    (*conf).name,
                    config_enum_lookup_by_value(conf, *newval)
                )
            },
            if !GUC_check_errdetail_string.is_null() {
                errdetail_internal!("%s", GUC_check_errdetail_string)
            } else {
                0
            },
            if !GUC_check_errhint_string.is_null() {
                errhint!("%s", GUC_check_errhint_string)
            } else {
                0
            }
        );
        /* Flush strings created in ErrorContext (ereport might not have) */
        FlushErrorState();
        return false;
    }

    true
}
