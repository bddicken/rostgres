/*-------------------------------------------------------------------------
 *
 * variable.rs
 *		Routines for handling specialized SET variables.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/variable.rs
 *
 * Ported from variable.c.
 *
 * Port notes.
 *
 * Every function here is a GUC hook, stored in guc_tables.c's tables and
 * called through a function pointer; pg_check_decl! holds each to the
 * signature utils/guc_hooks.h declares.  Hooks that do not use one of the
 * parameters the C names keep the name, under #[allow(unused_variables)].
 *
 * The three octal show hooks keep the C's function-local `static char
 * buf[12]` as a function-local `static mut` array; the pointer returned is
 * that buffer's, as in the C.  The int mode passed to "%04o" is written
 * `as c_uint`: the C passes the int, which %o reads as an unsigned int of
 * the same bits.
 *
 * check_timezone's `gmtoffset = -hours * SECS_PER_HOUR` converts a double
 * that a user's string controls ("1e300") to long, so the conversion is
 * pg_sys::cconv::double_to_long_as_c, the compiled C's result on each CPU.
 *
 * #ifndef USE_BONJOUR, #ifndef USE_SSL and #ifndef
 * HAVE_SSL_CTX_SET_CLIENT_HELLO_CB are cfgs of the same names (pg_sys's
 * CONFIG_CFGS and MANUAL_CFGS).
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::{c_char, c_int, c_long, c_uchar, c_uint, c_void};
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::cconv::double_to_long_as_c;
use pg_sys::libc::{isspace, strcat, strchr, strcmp, strcpy, strtod};
use pg_sys::*;

pg_check_decl!(check_datestyle(_, _, _));
pg_check_decl!(assign_datestyle(_, _));
pg_check_decl!(check_timezone(_, _, _));
pg_check_decl!(assign_timezone(_, _));
pg_check_decl!(show_timezone());
pg_check_decl!(check_log_timezone(_, _, _));
pg_check_decl!(assign_log_timezone(_, _));
pg_check_decl!(show_log_timezone());
pg_check_decl!(check_timezone_abbreviations(_, _, _));
pg_check_decl!(assign_timezone_abbreviations(_, _));
pg_check_decl!(check_transaction_read_only(_, _, _));
pg_check_decl!(check_transaction_isolation(_, _, _));
pg_check_decl!(check_transaction_deferrable(_, _, _));
pg_check_decl!(check_random_seed(_, _, _));
pg_check_decl!(assign_random_seed(_, _));
pg_check_decl!(show_random_seed());
pg_check_decl!(check_client_encoding(_, _, _));
pg_check_decl!(assign_client_encoding(_, _));
pg_check_decl!(check_session_authorization(_, _, _));
pg_check_decl!(assign_session_authorization(_, _));
pg_check_decl!(check_role(_, _, _));
pg_check_decl!(assign_role(_, _));
pg_check_decl!(show_role());
pg_check_decl!(check_canonical_path(_, _, _));
pg_check_decl!(check_application_name(_, _, _));
pg_check_decl!(assign_application_name(_, _));
pg_check_decl!(check_cluster_name(_, _, _));
pg_check_decl!(assign_maintenance_io_concurrency(_, _));
pg_check_decl!(assign_io_max_combine_limit(_, _));
pg_check_decl!(assign_io_combine_limit(_, _));
pg_check_decl!(show_data_directory_mode());
pg_check_decl!(show_log_file_mode());
pg_check_decl!(show_unix_socket_permissions());
pg_check_decl!(check_bonjour(_, _, _));
pg_check_decl!(check_default_with_oids(_, _, _));
pg_check_decl!(check_ssl(_, _, _));
pg_check_decl!(check_ssl_sni(_, _, _));
pg_check_decl!(check_standard_conforming_strings(_, _, _));

/*
 * DATESTYLE
 */

/*
 * check_datestyle: GUC check_hook for datestyle
 */
#[unsafe(no_mangle)]
#[allow(clippy::only_used_in_recursion)]
pub unsafe extern "C" fn check_datestyle(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    let mut newDateStyle: c_int = DateStyle;
    let mut newDateOrder: c_int = DateOrder;
    let mut have_style: bool = false;
    let mut have_order: bool = false;
    let mut ok: bool = true;
    let rawstring: *mut c_char;
    let mut myextra: *mut c_int;
    let result: *mut c_char;
    let mut elemlist: *mut List = NIL;
    let mut l: *mut ListCell;

    /* Need a modifiable copy of string */
    rawstring = pstrdup(*newval);

    /* Parse string into list of identifiers */
    if !SplitIdentifierString(rawstring, b',' as c_char, &raw mut elemlist) {
        /* syntax error in list */
        GUC_check_errdetail!("List syntax is invalid.");
        pfree(rawstring as *mut c_void);
        list_free(elemlist);
        return false;
    }

    foreach!(l, elemlist, {
        let tok: *mut c_char = *lfirst(l) as *mut c_char;

        /* Ugh. Somebody ought to write a table driven version -- mjl */

        if pg_strcasecmp(tok, c"ISO".as_ptr()) == 0 {
            if have_style && newDateStyle != USE_ISO_DATES {
                ok = false; /* conflicting styles */
            }
            newDateStyle = USE_ISO_DATES;
            have_style = true;
        } else if pg_strcasecmp(tok, c"SQL".as_ptr()) == 0 {
            if have_style && newDateStyle != USE_SQL_DATES {
                ok = false; /* conflicting styles */
            }
            newDateStyle = USE_SQL_DATES;
            have_style = true;
        } else if pg_strncasecmp(tok, c"POSTGRES".as_ptr(), 8) == 0 {
            if have_style && newDateStyle != USE_POSTGRES_DATES {
                ok = false; /* conflicting styles */
            }
            newDateStyle = USE_POSTGRES_DATES;
            have_style = true;
        } else if pg_strcasecmp(tok, c"GERMAN".as_ptr()) == 0 {
            if have_style && newDateStyle != USE_GERMAN_DATES {
                ok = false; /* conflicting styles */
            }
            newDateStyle = USE_GERMAN_DATES;
            have_style = true;
            /* GERMAN also sets DMY, unless explicitly overridden */
            if !have_order {
                newDateOrder = DATEORDER_DMY;
            }
        } else if pg_strcasecmp(tok, c"YMD".as_ptr()) == 0 {
            if have_order && newDateOrder != DATEORDER_YMD {
                ok = false; /* conflicting orders */
            }
            newDateOrder = DATEORDER_YMD;
            have_order = true;
        } else if pg_strcasecmp(tok, c"DMY".as_ptr()) == 0
            || pg_strncasecmp(tok, c"EURO".as_ptr(), 4) == 0
        {
            if have_order && newDateOrder != DATEORDER_DMY {
                ok = false; /* conflicting orders */
            }
            newDateOrder = DATEORDER_DMY;
            have_order = true;
        } else if pg_strcasecmp(tok, c"MDY".as_ptr()) == 0
            || pg_strcasecmp(tok, c"US".as_ptr()) == 0
            || pg_strncasecmp(tok, c"NONEURO".as_ptr(), 7) == 0
        {
            if have_order && newDateOrder != DATEORDER_MDY {
                ok = false; /* conflicting orders */
            }
            newDateOrder = DATEORDER_MDY;
            have_order = true;
        } else if pg_strcasecmp(tok, c"DEFAULT".as_ptr()) == 0 {
            /*
             * Easiest way to get the current DEFAULT state is to fetch the
             * DEFAULT string from guc.c and recursively parse it.
             *
             * We can't simply "return check_datestyle(...)" because we need
             * to handle constructs like "DEFAULT, ISO".
             */
            let mut subval: *mut c_char;
            let mut subextra: *mut c_void = null_mut();

            subval = guc_strdup(LOG, GetConfigOptionResetString(c"datestyle".as_ptr()));
            if subval.is_null() {
                ok = false;
                break;
            }
            if !check_datestyle(&raw mut subval, &raw mut subextra, source) {
                guc_free(subval as *mut c_void);
                ok = false;
                break;
            }
            myextra = subextra as *mut c_int;
            if !have_style {
                newDateStyle = *myextra.add(0);
            }
            if !have_order {
                newDateOrder = *myextra.add(1);
            }
            guc_free(subval as *mut c_void);
            guc_free(subextra);
        } else {
            GUC_check_errdetail!("Unrecognized key word: \"%s\".", tok);
            pfree(rawstring as *mut c_void);
            list_free(elemlist);
            return false;
        }
    });

    pfree(rawstring as *mut c_void);
    list_free(elemlist);

    if !ok {
        GUC_check_errdetail!("Conflicting \"DateStyle\" specifications.");
        return false;
    }

    /*
     * Prepare the canonical string to return.  GUC wants it guc_malloc'd.
     */
    result = guc_malloc(LOG, 32) as *mut c_char;
    if result.is_null() {
        return false;
    }

    match newDateStyle {
        USE_ISO_DATES => {
            strcpy(result, c"ISO".as_ptr());
        }
        USE_SQL_DATES => {
            strcpy(result, c"SQL".as_ptr());
        }
        USE_GERMAN_DATES => {
            strcpy(result, c"German".as_ptr());
        }
        _ => {
            strcpy(result, c"Postgres".as_ptr());
        }
    }
    match newDateOrder {
        DATEORDER_YMD => {
            strcat(result, c", YMD".as_ptr());
        }
        DATEORDER_DMY => {
            strcat(result, c", DMY".as_ptr());
        }
        _ => {
            strcat(result, c", MDY".as_ptr());
        }
    }

    guc_free(*newval as *mut c_void);
    *newval = result;

    /*
     * Set up the "extra" struct actually used by assign_datestyle.
     */
    myextra = guc_malloc(LOG, 2 * size_of::<c_int>()) as *mut c_int;
    if myextra.is_null() {
        return false;
    }
    *myextra.add(0) = newDateStyle;
    *myextra.add(1) = newDateOrder;
    *extra = myextra as *mut c_void;

    true
}

/*
 * assign_datestyle: GUC assign_hook for datestyle
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn assign_datestyle(newval: *const c_char, extra: *mut c_void) {
    let myextra: *mut c_int = extra as *mut c_int;

    DateStyle = *myextra.add(0);
    DateOrder = *myextra.add(1);
}

/*
 * TIMEZONE
 */

/*
 * check_timezone: GUC check_hook for timezone
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_timezone(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    let new_tz: *mut pg_tz;
    let gmtoffset: c_long;
    let mut endptr: *mut c_char = null_mut();
    let hours: f64;

    if pg_strncasecmp(*newval, c"interval".as_ptr(), 8) == 0 {
        /*
         * Support INTERVAL 'foo'.  This is for SQL spec compliance, not
         * because it has any actual real-world usefulness.
         */
        let mut valueptr: *const c_char = *newval;
        let val: *mut c_char;
        let interval: *mut Interval;

        valueptr = valueptr.add(8);
        while isspace(*valueptr as c_uchar as c_int) != 0 {
            valueptr = valueptr.add(1);
        }
        /* *valueptr++ != '\'' */
        let c: c_char = *valueptr;
        valueptr = valueptr.add(1);
        if c != b'\'' as c_char {
            return false;
        }
        val = pstrdup(valueptr);
        /* Check and remove trailing quote */
        endptr = strchr(val, b'\'' as c_int);
        if endptr.is_null() || *endptr.add(1) != 0 {
            pfree(val as *mut c_void);
            return false;
        }
        *endptr = 0;

        /*
         * Try to parse it.  XXX an invalid interval format will result in
         * ereport(ERROR), which is not desirable for GUC.  We did what we
         * could to guard against this in flatten_set_variable_args, but a
         * string coming in from postgresql.conf might contain anything.
         */
        interval = DatumGetIntervalP(DirectFunctionCall3(
            interval_in,
            CStringGetDatum(val),
            ObjectIdGetDatum(InvalidOid),
            Int32GetDatum(-1),
        ));

        pfree(val as *mut c_void);
        if (*interval).month != 0 {
            GUC_check_errdetail!("Cannot specify months in time zone interval.");
            pfree(interval as *mut c_void);
            return false;
        }
        if (*interval).day != 0 {
            GUC_check_errdetail!("Cannot specify days in time zone interval.");
            pfree(interval as *mut c_void);
            return false;
        }

        /* Here we change from SQL to Unix sign convention */
        /* the quotient's magnitude is below 2^44, so the negation cannot overflow */
        gmtoffset = -((*interval).time / USECS_PER_SEC) as c_long;
        new_tz = pg_tzset_offset(gmtoffset);

        pfree(interval as *mut c_void);
    } else {
        /*
         * Try it as a numeric number of hours (possibly fractional).
         */
        hours = strtod(*newval, &raw mut endptr);
        if endptr != *newval && *endptr == 0 {
            /* Here we change from SQL to Unix sign convention */
            gmtoffset = double_to_long_as_c(-hours * SECS_PER_HOUR as f64);
            new_tz = pg_tzset_offset(gmtoffset);
        } else {
            /*
             * Otherwise assume it is a timezone name, and try to load it.
             */
            new_tz = pg_tzset(*newval);

            if new_tz.is_null() {
                /* Doesn't seem to be any great value in errdetail here */
                return false;
            }

            if !pg_tz_acceptable(new_tz) {
                GUC_check_errmsg!("time zone \"%s\" appears to use leap seconds", *newval);
                GUC_check_errdetail!("PostgreSQL does not support leap seconds.");
                return false;
            }
        }
    }

    /* Test for failure in pg_tzset_offset, which we assume is out-of-range */
    if new_tz.is_null() {
        GUC_check_errdetail!("UTC timezone offset is out of range.");
        return false;
    }

    /*
     * Pass back data for assign_timezone to use
     */
    *extra = guc_malloc(LOG, size_of::<*mut pg_tz>());
    if (*extra).is_null() {
        return false;
    }
    *(*extra as *mut *mut pg_tz) = new_tz;

    true
}

/*
 * assign_timezone: GUC assign_hook for timezone
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn assign_timezone(newval: *const c_char, extra: *mut c_void) {
    session_timezone = *(extra as *mut *mut pg_tz);
    /* datetime.c's cache of timezone abbrevs may now be obsolete */
    ClearTimeZoneAbbrevCache();
}

/*
 * show_timezone: GUC show_hook for timezone
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn show_timezone() -> *const c_char {
    let tzn: *const c_char;

    /* Always show the zone's canonical name */
    tzn = pg_get_timezone_name(session_timezone);

    if !tzn.is_null() {
        return tzn;
    }

    c"unknown".as_ptr()
}

/*
 * LOG_TIMEZONE
 *
 * For log_timezone, we don't support the interval-based methods of setting a
 * zone, which are only there for SQL spec compliance not because they're
 * actually useful.
 */

/*
 * check_log_timezone: GUC check_hook for log_timezone
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_log_timezone(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    let new_tz: *mut pg_tz;

    /*
     * Assume it is a timezone name, and try to load it.
     */
    new_tz = pg_tzset(*newval);

    if new_tz.is_null() {
        /* Doesn't seem to be any great value in errdetail here */
        return false;
    }

    if !pg_tz_acceptable(new_tz) {
        GUC_check_errmsg!("time zone \"%s\" appears to use leap seconds", *newval);
        GUC_check_errdetail!("PostgreSQL does not support leap seconds.");
        return false;
    }

    /*
     * Pass back data for assign_log_timezone to use
     */
    *extra = guc_malloc(LOG, size_of::<*mut pg_tz>());
    if (*extra).is_null() {
        return false;
    }
    *(*extra as *mut *mut pg_tz) = new_tz;

    true
}

/*
 * assign_log_timezone: GUC assign_hook for log_timezone
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn assign_log_timezone(newval: *const c_char, extra: *mut c_void) {
    log_timezone = *(extra as *mut *mut pg_tz);
}

/*
 * show_log_timezone: GUC show_hook for log_timezone
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn show_log_timezone() -> *const c_char {
    let tzn: *const c_char;

    /* Always show the zone's canonical name */
    tzn = pg_get_timezone_name(log_timezone);

    if !tzn.is_null() {
        return tzn;
    }

    c"unknown".as_ptr()
}

/*
 * TIMEZONE_ABBREVIATIONS
 */

/*
 * GUC check_hook for timezone_abbreviations
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
#[allow(clippy::needless_bool)]
pub unsafe extern "C" fn check_timezone_abbreviations(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    /*
     * The boot_val for timezone_abbreviations is NULL.  When we see that we
     * just do nothing.  If the value isn't overridden from the config file
     * then pg_timezone_abbrev_initialize() will eventually replace it with
     * "Default".  This hack has two purposes: to avoid wasting cycles loading
     * values that might soon be overridden from the config file, and to avoid
     * trying to read the timezone abbrev files during InitializeGUCOptions().
     * The latter doesn't work in an EXEC_BACKEND subprocess because
     * my_exec_path hasn't been set yet and so we can't locate PGSHAREDIR.
     */
    if (*newval).is_null() {
        Assert!(source == PGC_S_DEFAULT);
        return true;
    }

    /* OK, load the file and produce a guc_malloc'd TimeZoneAbbrevTable */
    *extra = load_tzoffsets(*newval) as *mut c_void;

    /* tzparser.c returns NULL on failure, reporting via GUC_check_errmsg */
    if (*extra).is_null() {
        return false;
    }

    true
}

/*
 * GUC assign_hook for timezone_abbreviations
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn assign_timezone_abbreviations(newval: *const c_char, extra: *mut c_void) {
    /* Do nothing for the boot_val default of NULL */
    if extra.is_null() {
        return;
    }

    InstallTimeZoneAbbrevs(extra as *mut TimeZoneAbbrevTable);
}

/*
 * SET TRANSACTION READ ONLY and SET TRANSACTION READ WRITE
 *
 * We allow idempotent changes (r/w -> r/w and r/o -> r/o) at any time, and
 * we also always allow changes from read-write to read-only.  However,
 * read-only may be changed to read-write only when in a top-level transaction
 * that has not yet taken an initial snapshot.  Can't do it in a hot standby,
 * either.
 *
 * If we are not in a transaction at all, just allow the change; it means
 * nothing since XactReadOnly will be reset by the next StartTransaction().
 * The IsTransactionState() test protects us against trying to check
 * RecoveryInProgress() in contexts where shared memory is not accessible.
 * (Similarly, if we're restoring state in a parallel worker, just allow
 * the change.)
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_transaction_read_only(
    newval: *mut bool,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    if !*newval && XactReadOnly && IsTransactionState() && !InitializingParallelWorker {
        /* Can't go to r/w mode inside a r/o transaction */
        if IsSubTransaction() {
            GUC_check_errcode(ERRCODE_ACTIVE_SQL_TRANSACTION);
            GUC_check_errmsg!(
                "cannot set transaction read-write mode inside a read-only transaction"
            );
            return false;
        }
        /* Top level transaction can't change to r/w after first snapshot. */
        if FirstSnapshotSet {
            GUC_check_errcode(ERRCODE_ACTIVE_SQL_TRANSACTION);
            GUC_check_errmsg!("transaction read-write mode must be set before any query");
            return false;
        }
        /* Can't go to r/w mode while recovery is still active */
        if RecoveryInProgress() {
            GUC_check_errcode(ERRCODE_FEATURE_NOT_SUPPORTED);
            GUC_check_errmsg!("cannot set transaction read-write mode during recovery");
            return false;
        }
    }

    true
}

/*
 * SET TRANSACTION ISOLATION LEVEL
 *
 * We allow idempotent changes at any time, but otherwise this can only be
 * changed in a toplevel transaction that has not yet taken a snapshot.
 *
 * As in check_transaction_read_only, allow it if not inside a transaction,
 * or if restoring state in a parallel worker.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_transaction_isolation(
    newval: *mut c_int,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    let newXactIsoLevel: c_int = *newval;

    if newXactIsoLevel != XactIsoLevel && IsTransactionState() && !InitializingParallelWorker {
        if FirstSnapshotSet {
            GUC_check_errcode(ERRCODE_ACTIVE_SQL_TRANSACTION);
            GUC_check_errmsg!("SET TRANSACTION ISOLATION LEVEL must be called before any query");
            return false;
        }
        /* We ignore a subtransaction setting it to the existing value. */
        if IsSubTransaction() {
            GUC_check_errcode(ERRCODE_ACTIVE_SQL_TRANSACTION);
            GUC_check_errmsg!(
                "SET TRANSACTION ISOLATION LEVEL must not be called in a subtransaction"
            );
            return false;
        }
        /* Can't go to serializable mode while recovery is still active */
        if newXactIsoLevel == XACT_SERIALIZABLE && RecoveryInProgress() {
            GUC_check_errcode(ERRCODE_FEATURE_NOT_SUPPORTED);
            GUC_check_errmsg!("cannot use serializable mode in a hot standby");
            GUC_check_errhint!("You can use REPEATABLE READ instead.");
            return false;
        }
    }

    true
}

/*
 * SET TRANSACTION [NOT] DEFERRABLE
 */

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_transaction_deferrable(
    newval: *mut bool,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    /* Just accept the value when restoring state in a parallel worker */
    if InitializingParallelWorker {
        return true;
    }

    if IsSubTransaction() {
        GUC_check_errcode(ERRCODE_ACTIVE_SQL_TRANSACTION);
        GUC_check_errmsg!(
            "SET TRANSACTION [NOT] DEFERRABLE cannot be called within a subtransaction"
        );
        return false;
    }
    if FirstSnapshotSet {
        GUC_check_errcode(ERRCODE_ACTIVE_SQL_TRANSACTION);
        GUC_check_errmsg!("SET TRANSACTION [NOT] DEFERRABLE must be called before any query");
        return false;
    }

    true
}

/*
 * Random number seed
 *
 * We can't roll back the random sequence on error, and we don't want
 * config file reloads to affect it, so we only want interactive SET SEED
 * commands to set it.  We use the "extra" storage to ensure that rollbacks
 * don't try to do the operation again.
 */

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_random_seed(
    newval: *mut f64,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    *extra = guc_malloc(LOG, size_of::<c_int>());
    if (*extra).is_null() {
        return false;
    }
    /* Arm the assign only if source of value is an interactive SET */
    *(*extra as *mut c_int) = (source >= PGC_S_INTERACTIVE) as c_int;

    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn assign_random_seed(newval: f64, extra: *mut c_void) {
    /* We'll do this at most once for any setting of the GUC variable */
    if *(extra as *mut c_int) != 0 {
        DirectFunctionCall1(setseed, Float8GetDatum(newval));
    }
    *(extra as *mut c_int) = 0;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn show_random_seed() -> *const c_char {
    c"unavailable".as_ptr()
}

/*
 * SET CLIENT_ENCODING
 */

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_client_encoding(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    let encoding: c_int;
    let canonical_name: *const c_char;

    /* Look up the encoding by name */
    encoding = pg_valid_client_encoding(*newval);
    if encoding < 0 {
        return false;
    }

    /* Get the canonical name (no aliases, uniform case) */
    canonical_name = pg_encoding_to_char(encoding);

    /*
     * Parallel workers send data to the leader, not the client.  They always
     * send data using the database encoding; therefore, we should never
     * actually change the client encoding in a parallel worker.  However,
     * during parallel worker startup, we want to accept the leader's
     * client_encoding setting so that anyone who looks at the value in the
     * worker sees the same value that they would see in the leader.  A change
     * other than during startup, for example due to a SET clause attached to
     * a function definition, should be rejected, as there is nothing we can
     * do inside the worker to make it take effect.
     */
    if IsParallelWorker() && !InitializingParallelWorker {
        GUC_check_errcode(ERRCODE_INVALID_TRANSACTION_STATE);
        GUC_check_errdetail!("Cannot change \"client_encoding\" during a parallel operation.");
        return false;
    }

    /*
     * If we are not within a transaction then PrepareClientEncoding will not
     * be able to look up the necessary conversion procs.  If we are still
     * starting up, it will return "OK" anyway, and InitializeClientEncoding
     * will fix things once initialization is far enough along.  After
     * startup, we'll fail.  This would only happen if someone tries to change
     * client_encoding in postgresql.conf and then SIGHUP existing sessions.
     * It seems like a bad idea for client_encoding to change that way anyhow,
     * so we don't go out of our way to support it.
     *
     * In a parallel worker, we might as well skip PrepareClientEncoding since
     * we're not going to use its results.
     *
     * Note: in the postmaster, or any other process that never calls
     * InitializeClientEncoding, PrepareClientEncoding will always succeed,
     * and so will SetClientEncoding; but they won't do anything, which is OK.
     */
    if !IsParallelWorker() && PrepareClientEncoding(encoding) < 0 {
        if IsTransactionState() {
            /* Must be a genuine no-such-conversion problem */
            GUC_check_errcode(ERRCODE_FEATURE_NOT_SUPPORTED);
            GUC_check_errdetail!(
                "Conversion between %s and %s is not supported.",
                canonical_name,
                GetDatabaseEncodingName()
            );
        } else {
            /* Provide a useful complaint */
            GUC_check_errdetail!("Cannot change \"client_encoding\" now.");
        }
        return false;
    }

    /*
     * Replace the user-supplied string with the encoding's canonical name.
     * This gets rid of aliases and case-folding variations.
     *
     * XXX Although canonicalizing seems like a good idea in the abstract, it
     * breaks pre-9.1 JDBC drivers, which expect that if they send "UNICODE"
     * as the client_encoding setting then it will read back the same way. As
     * a workaround, don't replace the string if it's "UNICODE".  Remove that
     * hack when pre-9.1 JDBC drivers are no longer in use.
     */
    if strcmp(*newval, canonical_name) != 0 && strcmp(*newval, c"UNICODE".as_ptr()) != 0 {
        guc_free(*newval as *mut c_void);
        *newval = guc_strdup(LOG, canonical_name);
        if (*newval).is_null() {
            return false;
        }
    }

    /*
     * Save the encoding's ID in *extra, for use by assign_client_encoding.
     */
    *extra = guc_malloc(LOG, size_of::<c_int>());
    if (*extra).is_null() {
        return false;
    }
    *(*extra as *mut c_int) = encoding;

    true
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn assign_client_encoding(newval: *const c_char, extra: *mut c_void) {
    pg_func!(assign_client_encoding);
    let encoding: c_int = *(extra as *mut c_int);

    /*
     * In a parallel worker, we never override the client encoding that was
     * set by ParallelWorkerMain().
     */
    if IsParallelWorker() {
        return;
    }

    /* We do not expect an error if PrepareClientEncoding succeeded */
    if SetClientEncoding(encoding) < 0 {
        elog!(LOG, "SetClientEncoding(%d) failed", encoding);
    }
}

/*
 * SET SESSION AUTHORIZATION
 */

#[repr(C)]
struct role_auth_extra {
    /* This is the "extra" state for both SESSION AUTHORIZATION and ROLE */
    roleid: Oid,
    is_superuser: bool,
}

/* sizeof and offsetof as the C compiler gives them (oracle headers) */
const _: () = {
    assert!(size_of::<role_auth_extra>() == 8);
    assert!(offset_of!(role_auth_extra, roleid) == 0);
    assert!(offset_of!(role_auth_extra, is_superuser) == 4);
};

#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_session_authorization(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    pg_func!(check_session_authorization);
    let roleTup: HeapTuple;
    let roleform: Form_pg_authid;
    let roleid: Oid;
    let is_superuser: bool;
    let myextra: *mut role_auth_extra;

    /* Do nothing for the boot_val default of NULL */
    if (*newval).is_null() {
        return true;
    }

    if InitializingParallelWorker {
        /*
         * In parallel worker initialization, we want to copy the leader's
         * state even if it no longer matches the catalogs. ParallelWorkerMain
         * already installed the correct role OID and superuser state.
         */
        roleid = GetSessionUserId();
        is_superuser = GetSessionUserIsSuperuser();
    } else {
        if !IsTransactionState() {
            /*
             * Can't do catalog lookups, so fail.  The result of this is that
             * session_authorization cannot be set in postgresql.conf, which
             * seems like a good thing anyway, so we don't work hard to avoid
             * it.
             */
            return false;
        }

        /*
         * When source == PGC_S_TEST, we don't throw a hard error for a
         * nonexistent user name or insufficient privileges, only a NOTICE.
         * See comments in guc.h.
         */

        /* Look up the username */
        roleTup = SearchSysCache1(AUTHNAME, PointerGetDatum(*newval));
        if !HeapTupleIsValid(roleTup) {
            if source == PGC_S_TEST {
                ereport!(
                    NOTICE,
                    errcode(ERRCODE_UNDEFINED_OBJECT),
                    errmsg!("role \"%s\" does not exist", *newval)
                );
                return true;
            }
            GUC_check_errmsg!("role \"%s\" does not exist", *newval);
            return false;
        }

        roleform = GETSTRUCT(roleTup) as Form_pg_authid;
        roleid = (*roleform).oid;
        is_superuser = (*roleform).rolsuper;

        ReleaseSysCache(roleTup);

        /*
         * Only superusers may SET SESSION AUTHORIZATION a role other than
         * itself. Note that in case of multiple SETs in a single session, the
         * original authenticated user's superuserness is what matters.
         */
        if roleid != GetAuthenticatedUserId() && !superuser_arg(GetAuthenticatedUserId()) {
            if source == PGC_S_TEST {
                ereport!(
                    NOTICE,
                    errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                    errmsg!(
                        "permission will be denied to set session authorization \"%s\"",
                        *newval
                    )
                );
                return true;
            }
            GUC_check_errcode(ERRCODE_INSUFFICIENT_PRIVILEGE);
            GUC_check_errmsg!(
                "permission denied to set session authorization \"%s\"",
                *newval
            );
            return false;
        }
    }

    /* Set up "extra" struct for assign_session_authorization to use */
    myextra = guc_malloc(LOG, size_of::<role_auth_extra>()) as *mut role_auth_extra;
    if myextra.is_null() {
        return false;
    }
    (*myextra).roleid = roleid;
    (*myextra).is_superuser = is_superuser;
    *extra = myextra as *mut c_void;

    true
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn assign_session_authorization(newval: *const c_char, extra: *mut c_void) {
    let myextra: *mut role_auth_extra = extra as *mut role_auth_extra;

    /* Do nothing for the boot_val default of NULL */
    if myextra.is_null() {
        return;
    }

    SetSessionAuthorization((*myextra).roleid, (*myextra).is_superuser);
}

/*
 * SET ROLE
 *
 * The SQL spec requires "SET ROLE NONE" to unset the role, so we hardwire
 * a translation of "none" to InvalidOid.  Otherwise this is much like
 * SET SESSION AUTHORIZATION.
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_role(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    pg_func!(check_role);
    let roleTup: HeapTuple;
    let roleid: Oid;
    let is_superuser: bool;
    let myextra: *mut role_auth_extra;
    let roleform: Form_pg_authid;

    if strcmp(*newval, c"none".as_ptr()) == 0 {
        /* hardwired translation */
        roleid = InvalidOid;
        is_superuser = false;
    } else if InitializingParallelWorker {
        /*
         * In parallel worker initialization, we want to copy the leader's
         * state even if it no longer matches the catalogs. ParallelWorkerMain
         * already installed the correct role OID and superuser state.
         */
        roleid = GetCurrentRoleId();
        is_superuser = current_role_is_superuser;
    } else {
        if !IsTransactionState() {
            /*
             * Can't do catalog lookups, so fail.  The result of this is that
             * role cannot be set in postgresql.conf, which seems like a good
             * thing anyway, so we don't work hard to avoid it.
             */
            return false;
        }

        /*
         * When source == PGC_S_TEST, we don't throw a hard error for a
         * nonexistent user name or insufficient privileges, only a NOTICE.
         * See comments in guc.h.
         */

        /* Look up the username */
        roleTup = SearchSysCache1(AUTHNAME, PointerGetDatum(*newval));
        if !HeapTupleIsValid(roleTup) {
            if source == PGC_S_TEST {
                ereport!(
                    NOTICE,
                    errcode(ERRCODE_UNDEFINED_OBJECT),
                    errmsg!("role \"%s\" does not exist", *newval)
                );
                return true;
            }
            GUC_check_errmsg!("role \"%s\" does not exist", *newval);
            return false;
        }

        roleform = GETSTRUCT(roleTup) as Form_pg_authid;
        roleid = (*roleform).oid;
        is_superuser = (*roleform).rolsuper;

        ReleaseSysCache(roleTup);

        /* Verify that session user is allowed to become this role */
        if !member_can_set_role(GetSessionUserId(), roleid) {
            if source == PGC_S_TEST {
                ereport!(
                    NOTICE,
                    errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                    errmsg!("permission will be denied to set role \"%s\"", *newval)
                );
                return true;
            }
            GUC_check_errcode(ERRCODE_INSUFFICIENT_PRIVILEGE);
            GUC_check_errmsg!("permission denied to set role \"%s\"", *newval);
            return false;
        }
    }

    /* Set up "extra" struct for assign_role to use */
    myextra = guc_malloc(LOG, size_of::<role_auth_extra>()) as *mut role_auth_extra;
    if myextra.is_null() {
        return false;
    }
    (*myextra).roleid = roleid;
    (*myextra).is_superuser = is_superuser;
    *extra = myextra as *mut c_void;

    true
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn assign_role(newval: *const c_char, extra: *mut c_void) {
    let myextra: *mut role_auth_extra = extra as *mut role_auth_extra;

    SetCurrentRoleId((*myextra).roleid, (*myextra).is_superuser);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn show_role() -> *const c_char {
    /*
     * Check whether SET ROLE is active; if not return "none".  This is a
     * kluge to deal with the fact that SET SESSION AUTHORIZATION logically
     * resets SET ROLE to NONE, but we cannot set the GUC role variable from
     * assign_session_authorization (because we haven't got enough info to
     * call set_config_option).
     */
    if !OidIsValid(GetCurrentRoleId()) {
        return c"none".as_ptr();
    }

    /* Otherwise we can just use the GUC string */
    if !role_string.is_null() {
        role_string
    } else {
        c"none".as_ptr()
    }
}

/*
 * PATH VARIABLES
 *
 * check_canonical_path is used for log_directory and some other GUCs where
 * all we want to do is canonicalize the represented path name.
 */

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_canonical_path(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    /*
     * Since canonicalize_path never enlarges the string, we can just modify
     * newval in-place.  But watch out for NULL, which is the default value
     * for external_pid_file.
     */
    if !(*newval).is_null() {
        canonicalize_path(*newval);
    }
    true
}

/*
 * MISCELLANEOUS
 */

/*
 * GUC check_hook for application_name
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_application_name(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    let clean: *mut c_char;
    let ret: *mut c_char;

    /* Only allow clean ASCII chars in the application name */
    clean = pg_clean_ascii(*newval, MCXT_ALLOC_NO_OOM);
    if clean.is_null() {
        return false;
    }

    ret = guc_strdup(LOG, clean);
    if ret.is_null() {
        pfree(clean as *mut c_void);
        return false;
    }

    guc_free(*newval as *mut c_void);

    pfree(clean as *mut c_void);
    *newval = ret;
    true
}

/*
 * GUC assign_hook for application_name
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn assign_application_name(newval: *const c_char, extra: *mut c_void) {
    /* Update the pg_stat_activity view */
    pgstat_report_appname(newval);
}

/*
 * GUC check_hook for cluster_name
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_cluster_name(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    let clean: *mut c_char;
    let ret: *mut c_char;

    /* Only allow clean ASCII chars in the cluster name */
    clean = pg_clean_ascii(*newval, MCXT_ALLOC_NO_OOM);
    if clean.is_null() {
        return false;
    }

    ret = guc_strdup(LOG, clean);
    if ret.is_null() {
        pfree(clean as *mut c_void);
        return false;
    }

    guc_free(*newval as *mut c_void);

    pfree(clean as *mut c_void);
    *newval = ret;
    true
}

/*
 * GUC assign_hook for maintenance_io_concurrency
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn assign_maintenance_io_concurrency(newval: c_int, extra: *mut c_void) {
    /*
     * Reconfigure recovery prefetching, because a setting it depends on
     * changed.
     */
    maintenance_io_concurrency = newval;
    if AmStartupProcess() {
        XLogPrefetchReconfigure();
    }
}

/*
 * GUC assign hooks that recompute io_combine_limit whenever
 * io_combine_limit_guc and io_max_combine_limit are changed.  These are needed
 * because the GUC subsystem doesn't support dependencies between GUCs, and
 * they may be assigned in either order.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn assign_io_max_combine_limit(newval: c_int, extra: *mut c_void) {
    io_combine_limit = Min(newval, io_combine_limit_guc);
}
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn assign_io_combine_limit(newval: c_int, extra: *mut c_void) {
    io_combine_limit = Min(io_max_combine_limit, newval);
}

/*
 * These show hooks just exist because we want to show the values in octal.
 */

/*
 * GUC show_hook for data_directory_mode
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn show_data_directory_mode() -> *const c_char {
    static mut buf: [c_char; 12] = [0; 12];

    snprintf!(
        (&raw mut buf).cast::<c_char>(),
        size_of::<[c_char; 12]>(),
        "%04o",
        data_directory_mode as c_uint
    );
    (&raw const buf).cast::<c_char>()
}

/*
 * GUC show_hook for log_file_mode
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn show_log_file_mode() -> *const c_char {
    static mut buf: [c_char; 12] = [0; 12];

    snprintf!(
        (&raw mut buf).cast::<c_char>(),
        size_of::<[c_char; 12]>(),
        "%04o",
        Log_file_mode as c_uint
    );
    (&raw const buf).cast::<c_char>()
}

/*
 * GUC show_hook for unix_socket_permissions
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn show_unix_socket_permissions() -> *const c_char {
    static mut buf: [c_char; 12] = [0; 12];

    snprintf!(
        (&raw mut buf).cast::<c_char>(),
        size_of::<[c_char; 12]>(),
        "%04o",
        Unix_socket_permissions as c_uint
    );
    (&raw const buf).cast::<c_char>()
}

/*
 * These check hooks do nothing more than reject non-default settings
 * in builds that don't support them.
 */

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_bonjour(
    newval: *mut bool,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    #[cfg(not(USE_BONJOUR))]
    {
        if *newval {
            GUC_check_errmsg!("Bonjour is not supported by this build");
            return false;
        }
    }
    true
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_default_with_oids(
    newval: *mut bool,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    if *newval {
        /* check the GUC's definition for an explanation */
        GUC_check_errcode(ERRCODE_FEATURE_NOT_SUPPORTED);
        GUC_check_errmsg!("tables declared WITH OIDS are not supported");

        return false;
    }

    true
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_ssl(
    newval: *mut bool,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    #[cfg(not(USE_SSL))]
    {
        if *newval {
            GUC_check_errmsg!("SSL is not supported by this build");
            return false;
        }
    }
    true
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_ssl_sni(
    newval: *mut bool,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    #[cfg(not(USE_SSL))]
    {
        if *newval {
            GUC_check_errmsg!("SSL is not supported by this build");
            return false;
        }
    }
    #[cfg(USE_SSL)]
    {
        #[cfg(not(HAVE_SSL_CTX_SET_CLIENT_HELLO_CB))]
        {
            if *newval {
                GUC_check_errmsg!("SNI requires OpenSSL 1.1.1 or later");
                return false;
            }
        }
    }
    true
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_standard_conforming_strings(
    newval: *mut bool,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    if !*newval {
        /* check the GUC's definition for an explanation */
        GUC_check_errcode(ERRCODE_FEATURE_NOT_SUPPORTED);
        GUC_check_errmsg!("non-standard string literals are not supported");

        return false;
    }

    true
}
