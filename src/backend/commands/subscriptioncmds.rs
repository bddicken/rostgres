/*-------------------------------------------------------------------------
 *
 * subscriptioncmds.rs
 *		subscription catalog manipulation functions
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *		src/backend/commands/subscriptioncmds.rs
 *
 * Ported from subscriptioncmds.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_ulong, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, zeroed};
use core::ptr::{null, null_mut};

#[cfg(ENFORCE_REGRESSION_TEST_NAME_RESTRICTIONS)]
use pg_sys::libc::strncmp;
use pg_sys::libc::{bsearch, memset, strcmp};
use pg_sys::*;

pg_check_decl!(CreateSubscription(_, _, _));
pg_check_decl!(AlterSubscription(_, _, _));
pg_check_decl!(DropSubscription(_, _));
pg_check_decl!(ReplicationSlotDropAtPubNode(_, _, _));
pg_check_decl!(AlterSubscriptionOwner(_, _));
pg_check_decl!(AlterSubscriptionOwner_oid(_, _));
pg_check_decl!(CheckPubDeadTupleRetention(_));
pg_check_decl!(CheckSubDeadTupleRetention(_, _, _, _, _, _));
pg_check_decl!(defGetStreamingMode(_));

/*
 * Options that can be specified by the user in CREATE/ALTER SUBSCRIPTION
 * command.
 */
const SUBOPT_CONNECT: c_int = 0x00000001;
const SUBOPT_ENABLED: c_int = 0x00000002;
const SUBOPT_CREATE_SLOT: c_int = 0x00000004;
const SUBOPT_SLOT_NAME: c_int = 0x00000008;
const SUBOPT_COPY_DATA: c_int = 0x00000010;
const SUBOPT_SYNCHRONOUS_COMMIT: c_int = 0x00000020;
const SUBOPT_REFRESH: c_int = 0x00000040;
const SUBOPT_BINARY: c_int = 0x00000080;
const SUBOPT_STREAMING: c_int = 0x00000100;
const SUBOPT_TWOPHASE_COMMIT: c_int = 0x00000200;
const SUBOPT_DISABLE_ON_ERR: c_int = 0x00000400;
const SUBOPT_PASSWORD_REQUIRED: c_int = 0x00000800;
const SUBOPT_RUN_AS_OWNER: c_int = 0x00001000;
const SUBOPT_FAILOVER: c_int = 0x00002000;
const SUBOPT_RETAIN_DEAD_TUPLES: c_int = 0x00004000;
const SUBOPT_MAX_RETENTION_DURATION: c_int = 0x00008000;
const SUBOPT_WAL_RECEIVER_TIMEOUT: c_int = 0x00010000;
const SUBOPT_LSN: c_int = 0x00020000;
const SUBOPT_ORIGIN: c_int = 0x00040000;

/* check if the 'val' has 'bits' set */
/// `#define IsSet(val, bits)  (((val) & (bits)) == (bits))`
///
/// Every use in the C has a `uint32` mask as `val` and a `SUBOPT_*`
/// constant (an `int`) or an `|` of them as `bits`; the usual arithmetic
/// conversions compute in `unsigned int`, so the caller converts `bits` to
/// `uint32`.  The C's result, an `int` 0 or 1, is only ever tested as a
/// condition; the function gives it as a `bool`.
#[inline(always)]
fn IsSet(val: uint32, bits: uint32) -> bool {
    (val & bits) == bits
}

/*
 * Structure to hold a bitmap representing the user-provided CREATE/ALTER
 * SUBSCRIPTION command options and the parsed/default values of each of them.
 */
#[repr(C)]
struct SubOpts {
    specified_opts: uint32,
    slot_name: *mut c_char,
    synchronous_commit: *mut c_char,
    connect: bool,
    enabled: bool,
    create_slot: bool,
    copy_data: bool,
    refresh: bool,
    binary: bool,
    streaming: c_char,
    twophase: bool,
    disableonerr: bool,
    passwordrequired: bool,
    runasowner: bool,
    failover: bool,
    retaindeadtuples: bool,
    maxretention: int32,
    origin: *mut c_char,
    lsn: XLogRecPtr,
    wal_receiver_timeout: *mut c_char,
}

/* Layout as the C compiler gives it (checked with a C program) */
const _: () = assert!(size_of::<SubOpts>() == 72);
const _: () = assert!(offset_of!(SubOpts, specified_opts) == 0);
const _: () = assert!(offset_of!(SubOpts, slot_name) == 8);
const _: () = assert!(offset_of!(SubOpts, synchronous_commit) == 16);
const _: () = assert!(offset_of!(SubOpts, connect) == 24);
const _: () = assert!(offset_of!(SubOpts, enabled) == 25);
const _: () = assert!(offset_of!(SubOpts, create_slot) == 26);
const _: () = assert!(offset_of!(SubOpts, copy_data) == 27);
const _: () = assert!(offset_of!(SubOpts, refresh) == 28);
const _: () = assert!(offset_of!(SubOpts, binary) == 29);
const _: () = assert!(offset_of!(SubOpts, streaming) == 30);
const _: () = assert!(offset_of!(SubOpts, twophase) == 31);
const _: () = assert!(offset_of!(SubOpts, disableonerr) == 32);
const _: () = assert!(offset_of!(SubOpts, passwordrequired) == 33);
const _: () = assert!(offset_of!(SubOpts, runasowner) == 34);
const _: () = assert!(offset_of!(SubOpts, failover) == 35);
const _: () = assert!(offset_of!(SubOpts, retaindeadtuples) == 36);
const _: () = assert!(offset_of!(SubOpts, maxretention) == 40);
const _: () = assert!(offset_of!(SubOpts, origin) == 48);
const _: () = assert!(offset_of!(SubOpts, lsn) == 56);
const _: () = assert!(offset_of!(SubOpts, wal_receiver_timeout) == 64);

/*
 * PublicationRelKind represents a relation included in a publication.
 * It stores the schema-qualified relation name (rv) and its kind (relkind).
 */
#[repr(C)]
struct PublicationRelKind {
    rv: *mut RangeVar,
    relkind: c_char,
}

/* Layout as the C compiler gives it (checked with a C program) */
const _: () = assert!(size_of::<PublicationRelKind>() == 16);
const _: () = assert!(offset_of!(PublicationRelKind, rv) == 0);
const _: () = assert!(offset_of!(PublicationRelKind, relkind) == 8);

/*
 * The SQL text sent to the publisher pastes CppAsString2(RELKIND_SEQUENCE)
 * and CppAsString2(RELKIND_RELATION) into string literals; the port writes
 * them out as 'S' and 'r' (fetch_relation_list), checked here.
 */
const _: () = assert!(RELKIND_SEQUENCE == b'S');
const _: () = assert!(RELKIND_RELATION == b'r');

/*
 * The C declares these static functions here: fetch_relation_list,
 * check_publications_origin_tables, check_publications_origin_sequences,
 * check_duplicates_in_publist, merge_publications, ReportSlotConnectionError
 * and CheckAlterSubOption.
 */

/*
 * Common option parsing function for CREATE and ALTER SUBSCRIPTION commands.
 *
 * Since not all options can be specified in both commands, this function
 * will report an error if mutually exclusive options are specified.
 */
unsafe fn parse_subscription_options(
    pstate: *mut ParseState,
    stmt_options: *mut List,
    supported_opts: uint32,
    opts: *mut SubOpts,
) {
    pg_func!(parse_subscription_options);

    let mut lc: *mut ListCell;

    /* Start out with cleared opts. */
    memset(opts as *mut c_void, 0, size_of::<SubOpts>());

    /* caller must expect some option */
    Assert!(supported_opts != 0);

    /* If connect option is supported, these others also need to be. */
    Assert!(
        !IsSet(supported_opts, SUBOPT_CONNECT as uint32)
            || IsSet(
                supported_opts,
                (SUBOPT_ENABLED | SUBOPT_CREATE_SLOT | SUBOPT_COPY_DATA) as uint32
            )
    );

    /* Set default values for the supported options. */
    if IsSet(supported_opts, SUBOPT_CONNECT as uint32) {
        (*opts).connect = true;
    }
    if IsSet(supported_opts, SUBOPT_ENABLED as uint32) {
        (*opts).enabled = true;
    }
    if IsSet(supported_opts, SUBOPT_CREATE_SLOT as uint32) {
        (*opts).create_slot = true;
    }
    if IsSet(supported_opts, SUBOPT_COPY_DATA as uint32) {
        (*opts).copy_data = true;
    }
    if IsSet(supported_opts, SUBOPT_REFRESH as uint32) {
        (*opts).refresh = true;
    }
    if IsSet(supported_opts, SUBOPT_BINARY as uint32) {
        (*opts).binary = false;
    }
    if IsSet(supported_opts, SUBOPT_STREAMING as uint32) {
        (*opts).streaming = LOGICALREP_STREAM_PARALLEL as c_char;
    }
    if IsSet(supported_opts, SUBOPT_TWOPHASE_COMMIT as uint32) {
        (*opts).twophase = false;
    }
    if IsSet(supported_opts, SUBOPT_DISABLE_ON_ERR as uint32) {
        (*opts).disableonerr = false;
    }
    if IsSet(supported_opts, SUBOPT_PASSWORD_REQUIRED as uint32) {
        (*opts).passwordrequired = true;
    }
    if IsSet(supported_opts, SUBOPT_RUN_AS_OWNER as uint32) {
        (*opts).runasowner = false;
    }
    if IsSet(supported_opts, SUBOPT_FAILOVER as uint32) {
        (*opts).failover = false;
    }
    if IsSet(supported_opts, SUBOPT_RETAIN_DEAD_TUPLES as uint32) {
        (*opts).retaindeadtuples = false;
    }
    if IsSet(supported_opts, SUBOPT_MAX_RETENTION_DURATION as uint32) {
        (*opts).maxretention = 0;
    }
    if IsSet(supported_opts, SUBOPT_ORIGIN as uint32) {
        (*opts).origin = pstrdup(LOGICALREP_ORIGIN_ANY.as_ptr());
    }

    /* Parse options */
    foreach!(lc, stmt_options, {
        let defel: *mut DefElem = *lfirst(lc) as *mut DefElem;

        if IsSet(supported_opts, SUBOPT_CONNECT as uint32)
            && strcmp((*defel).defname, c"connect".as_ptr()) == 0
        {
            if IsSet((*opts).specified_opts, SUBOPT_CONNECT as uint32) {
                errorConflictingDefElem(defel, pstate);
            }

            (*opts).specified_opts |= SUBOPT_CONNECT as uint32;
            (*opts).connect = defGetBoolean(defel);
        } else if IsSet(supported_opts, SUBOPT_ENABLED as uint32)
            && strcmp((*defel).defname, c"enabled".as_ptr()) == 0
        {
            if IsSet((*opts).specified_opts, SUBOPT_ENABLED as uint32) {
                errorConflictingDefElem(defel, pstate);
            }

            (*opts).specified_opts |= SUBOPT_ENABLED as uint32;
            (*opts).enabled = defGetBoolean(defel);
        } else if IsSet(supported_opts, SUBOPT_CREATE_SLOT as uint32)
            && strcmp((*defel).defname, c"create_slot".as_ptr()) == 0
        {
            if IsSet((*opts).specified_opts, SUBOPT_CREATE_SLOT as uint32) {
                errorConflictingDefElem(defel, pstate);
            }

            (*opts).specified_opts |= SUBOPT_CREATE_SLOT as uint32;
            (*opts).create_slot = defGetBoolean(defel);
        } else if IsSet(supported_opts, SUBOPT_SLOT_NAME as uint32)
            && strcmp((*defel).defname, c"slot_name".as_ptr()) == 0
        {
            if IsSet((*opts).specified_opts, SUBOPT_SLOT_NAME as uint32) {
                errorConflictingDefElem(defel, pstate);
            }

            (*opts).specified_opts |= SUBOPT_SLOT_NAME as uint32;
            (*opts).slot_name = defGetString(defel);

            /* Setting slot_name = NONE is treated as no slot name. */
            if strcmp((*opts).slot_name, c"none".as_ptr()) == 0 {
                (*opts).slot_name = null_mut();
            } else {
                ReplicationSlotValidateName((*opts).slot_name, false, ERROR);
            }
        } else if IsSet(supported_opts, SUBOPT_COPY_DATA as uint32)
            && strcmp((*defel).defname, c"copy_data".as_ptr()) == 0
        {
            if IsSet((*opts).specified_opts, SUBOPT_COPY_DATA as uint32) {
                errorConflictingDefElem(defel, pstate);
            }

            (*opts).specified_opts |= SUBOPT_COPY_DATA as uint32;
            (*opts).copy_data = defGetBoolean(defel);
        } else if IsSet(supported_opts, SUBOPT_SYNCHRONOUS_COMMIT as uint32)
            && strcmp((*defel).defname, c"synchronous_commit".as_ptr()) == 0
        {
            if IsSet((*opts).specified_opts, SUBOPT_SYNCHRONOUS_COMMIT as uint32) {
                errorConflictingDefElem(defel, pstate);
            }

            (*opts).specified_opts |= SUBOPT_SYNCHRONOUS_COMMIT as uint32;
            (*opts).synchronous_commit = defGetString(defel);

            /* Test if the given value is valid for synchronous_commit GUC. */
            let _ = set_config_option(
                c"synchronous_commit".as_ptr(),
                (*opts).synchronous_commit,
                PGC_BACKEND,
                PGC_S_TEST,
                GUC_ACTION_SET,
                false,
                0,
                false,
            );
        } else if IsSet(supported_opts, SUBOPT_REFRESH as uint32)
            && strcmp((*defel).defname, c"refresh".as_ptr()) == 0
        {
            if IsSet((*opts).specified_opts, SUBOPT_REFRESH as uint32) {
                errorConflictingDefElem(defel, pstate);
            }

            (*opts).specified_opts |= SUBOPT_REFRESH as uint32;
            (*opts).refresh = defGetBoolean(defel);
        } else if IsSet(supported_opts, SUBOPT_BINARY as uint32)
            && strcmp((*defel).defname, c"binary".as_ptr()) == 0
        {
            if IsSet((*opts).specified_opts, SUBOPT_BINARY as uint32) {
                errorConflictingDefElem(defel, pstate);
            }

            (*opts).specified_opts |= SUBOPT_BINARY as uint32;
            (*opts).binary = defGetBoolean(defel);
        } else if IsSet(supported_opts, SUBOPT_STREAMING as uint32)
            && strcmp((*defel).defname, c"streaming".as_ptr()) == 0
        {
            if IsSet((*opts).specified_opts, SUBOPT_STREAMING as uint32) {
                errorConflictingDefElem(defel, pstate);
            }

            (*opts).specified_opts |= SUBOPT_STREAMING as uint32;
            (*opts).streaming = defGetStreamingMode(defel);
        } else if IsSet(supported_opts, SUBOPT_TWOPHASE_COMMIT as uint32)
            && strcmp((*defel).defname, c"two_phase".as_ptr()) == 0
        {
            if IsSet((*opts).specified_opts, SUBOPT_TWOPHASE_COMMIT as uint32) {
                errorConflictingDefElem(defel, pstate);
            }

            (*opts).specified_opts |= SUBOPT_TWOPHASE_COMMIT as uint32;
            (*opts).twophase = defGetBoolean(defel);
        } else if IsSet(supported_opts, SUBOPT_DISABLE_ON_ERR as uint32)
            && strcmp((*defel).defname, c"disable_on_error".as_ptr()) == 0
        {
            if IsSet((*opts).specified_opts, SUBOPT_DISABLE_ON_ERR as uint32) {
                errorConflictingDefElem(defel, pstate);
            }

            (*opts).specified_opts |= SUBOPT_DISABLE_ON_ERR as uint32;
            (*opts).disableonerr = defGetBoolean(defel);
        } else if IsSet(supported_opts, SUBOPT_PASSWORD_REQUIRED as uint32)
            && strcmp((*defel).defname, c"password_required".as_ptr()) == 0
        {
            if IsSet((*opts).specified_opts, SUBOPT_PASSWORD_REQUIRED as uint32) {
                errorConflictingDefElem(defel, pstate);
            }

            (*opts).specified_opts |= SUBOPT_PASSWORD_REQUIRED as uint32;
            (*opts).passwordrequired = defGetBoolean(defel);
        } else if IsSet(supported_opts, SUBOPT_RUN_AS_OWNER as uint32)
            && strcmp((*defel).defname, c"run_as_owner".as_ptr()) == 0
        {
            if IsSet((*opts).specified_opts, SUBOPT_RUN_AS_OWNER as uint32) {
                errorConflictingDefElem(defel, pstate);
            }

            (*opts).specified_opts |= SUBOPT_RUN_AS_OWNER as uint32;
            (*opts).runasowner = defGetBoolean(defel);
        } else if IsSet(supported_opts, SUBOPT_FAILOVER as uint32)
            && strcmp((*defel).defname, c"failover".as_ptr()) == 0
        {
            if IsSet((*opts).specified_opts, SUBOPT_FAILOVER as uint32) {
                errorConflictingDefElem(defel, pstate);
            }

            (*opts).specified_opts |= SUBOPT_FAILOVER as uint32;
            (*opts).failover = defGetBoolean(defel);
        } else if IsSet(supported_opts, SUBOPT_RETAIN_DEAD_TUPLES as uint32)
            && strcmp((*defel).defname, c"retain_dead_tuples".as_ptr()) == 0
        {
            if IsSet((*opts).specified_opts, SUBOPT_RETAIN_DEAD_TUPLES as uint32) {
                errorConflictingDefElem(defel, pstate);
            }

            (*opts).specified_opts |= SUBOPT_RETAIN_DEAD_TUPLES as uint32;
            (*opts).retaindeadtuples = defGetBoolean(defel);
        } else if IsSet(supported_opts, SUBOPT_MAX_RETENTION_DURATION as uint32)
            && strcmp((*defel).defname, c"max_retention_duration".as_ptr()) == 0
        {
            if IsSet(
                (*opts).specified_opts,
                SUBOPT_MAX_RETENTION_DURATION as uint32,
            ) {
                errorConflictingDefElem(defel, pstate);
            }

            (*opts).specified_opts |= SUBOPT_MAX_RETENTION_DURATION as uint32;
            (*opts).maxretention = defGetInt32(defel);

            if (*opts).maxretention < 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "option \"%s\" cannot be negative",
                        c"max_retention_duration"
                    )
                );
            }
        } else if IsSet(supported_opts, SUBOPT_ORIGIN as uint32)
            && strcmp((*defel).defname, c"origin".as_ptr()) == 0
        {
            if IsSet((*opts).specified_opts, SUBOPT_ORIGIN as uint32) {
                errorConflictingDefElem(defel, pstate);
            }

            (*opts).specified_opts |= SUBOPT_ORIGIN as uint32;
            pfree((*opts).origin as *mut c_void);

            /*
             * Even though the "origin" parameter allows only "none" and "any"
             * values, it is implemented as a string type so that the
             * parameter can be extended in future versions to support
             * filtering using origin names specified by the user.
             */
            (*opts).origin = defGetString(defel);

            if (pg_strcasecmp((*opts).origin, LOGICALREP_ORIGIN_NONE.as_ptr()) != 0)
                && (pg_strcasecmp((*opts).origin, LOGICALREP_ORIGIN_ANY.as_ptr()) != 0)
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("unrecognized origin value: \"%s\"", (*opts).origin)
                );
            }
        } else if IsSet(supported_opts, SUBOPT_LSN as uint32)
            && strcmp((*defel).defname, c"lsn".as_ptr()) == 0
        {
            let lsn_str: *mut c_char = defGetString(defel);
            let lsn: XLogRecPtr;

            if IsSet((*opts).specified_opts, SUBOPT_LSN as uint32) {
                errorConflictingDefElem(defel, pstate);
            }

            /* Setting lsn = NONE is treated as resetting LSN */
            if strcmp(lsn_str, c"none".as_ptr()) == 0 {
                lsn = InvalidXLogRecPtr as XLogRecPtr;
            } else {
                /* Parse the argument as LSN */
                lsn = DatumGetLSN(DirectFunctionCall1(pg_lsn_in, CStringGetDatum(lsn_str)));

                if !XLogRecPtrIsValid(lsn) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                        errmsg!("invalid WAL location (LSN): %s", lsn_str)
                    );
                }
            }

            (*opts).specified_opts |= SUBOPT_LSN as uint32;
            (*opts).lsn = lsn;
        } else if IsSet(supported_opts, SUBOPT_WAL_RECEIVER_TIMEOUT as uint32)
            && strcmp((*defel).defname, c"wal_receiver_timeout".as_ptr()) == 0
        {
            let parsed: bool;
            /* uninitialized in the C */
            let mut val: c_int = 0;

            if IsSet(
                (*opts).specified_opts,
                SUBOPT_WAL_RECEIVER_TIMEOUT as uint32,
            ) {
                errorConflictingDefElem(defel, pstate);
            }

            (*opts).specified_opts |= SUBOPT_WAL_RECEIVER_TIMEOUT as uint32;
            (*opts).wal_receiver_timeout = defGetString(defel);

            /*
             * Test if the given value is valid for wal_receiver_timeout GUC.
             * Skip this test if the value is -1, since -1 is allowed for the
             * wal_receiver_timeout subscription option, but not for the GUC
             * itself.
             */
            parsed = parse_int((*opts).wal_receiver_timeout, &raw mut val, 0, null_mut());
            if !parsed || val != -1 {
                let _ = set_config_option(
                    c"wal_receiver_timeout".as_ptr(),
                    (*opts).wal_receiver_timeout,
                    PGC_BACKEND,
                    PGC_S_TEST,
                    GUC_ACTION_SET,
                    false,
                    0,
                    false,
                );
            }
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!(
                    "unrecognized subscription parameter: \"%s\"",
                    (*defel).defname
                )
            );
        }
    });

    /*
     * We've been explicitly asked to not connect, that requires some
     * additional processing.
     */
    if !(*opts).connect && IsSet(supported_opts, SUBOPT_CONNECT as uint32) {
        /* Check for incompatible options from the user. */
        if (*opts).enabled && IsSet((*opts).specified_opts, SUBOPT_ENABLED as uint32) {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                /*- translator: both %s are strings of the form "option = value" */
                errmsg!(
                    "%s and %s are mutually exclusive options",
                    c"connect = false",
                    c"enabled = true"
                )
            );
        }

        if (*opts).create_slot && IsSet((*opts).specified_opts, SUBOPT_CREATE_SLOT as uint32) {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!(
                    "%s and %s are mutually exclusive options",
                    c"connect = false",
                    c"create_slot = true"
                )
            );
        }

        if (*opts).copy_data && IsSet((*opts).specified_opts, SUBOPT_COPY_DATA as uint32) {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!(
                    "%s and %s are mutually exclusive options",
                    c"connect = false",
                    c"copy_data = true"
                )
            );
        }

        /* Change the defaults of other options. */
        (*opts).enabled = false;
        (*opts).create_slot = false;
        (*opts).copy_data = false;
    }

    /*
     * Do additional checking for disallowed combination when slot_name = NONE
     * was used.
     */
    if (*opts).slot_name.is_null() && IsSet((*opts).specified_opts, SUBOPT_SLOT_NAME as uint32) {
        if (*opts).enabled {
            if IsSet((*opts).specified_opts, SUBOPT_ENABLED as uint32) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    /*- translator: both %s are strings of the form "option = value" */
                    errmsg!(
                        "%s and %s are mutually exclusive options",
                        c"slot_name = NONE",
                        c"enabled = true"
                    )
                );
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    /*- translator: both %s are strings of the form "option = value" */
                    errmsg!(
                        "subscription with %s must also set %s",
                        c"slot_name = NONE",
                        c"enabled = false"
                    )
                );
            }
        }

        if (*opts).create_slot {
            if IsSet((*opts).specified_opts, SUBOPT_CREATE_SLOT as uint32) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    /*- translator: both %s are strings of the form "option = value" */
                    errmsg!(
                        "%s and %s are mutually exclusive options",
                        c"slot_name = NONE",
                        c"create_slot = true"
                    )
                );
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    /*- translator: both %s are strings of the form "option = value" */
                    errmsg!(
                        "subscription with %s must also set %s",
                        c"slot_name = NONE",
                        c"create_slot = false"
                    )
                );
            }
        }
    }
}

/*
 * Append a suitably-quoted identifier or string literal to buf.
 * "quote" should be either a double-quote or single-quote character.
 *
 * Caution: this quoting logic is sufficient for identifiers and literals
 * in the replication grammar, but not always in regular SQL.  Specifically,
 * it'd fail for a string literal if standard_conforming_strings is off.
 */
unsafe fn appendQuotedString(buf: StringInfo, mut str: *const c_char, quote: c_char) {
    appendStringInfoChar(buf, quote);
    while *str != 0 {
        let c: c_char = *str;
        str = str.add(1);

        if c == quote {
            appendStringInfoChar(buf, c);
        }
        appendStringInfoChar(buf, c);
    }
    appendStringInfoChar(buf, quote);
}

/// `#define appendQuotedIdentifier(b, s)    appendQuotedString(b, s, '"')`
#[inline(always)]
unsafe fn appendQuotedIdentifier(b: StringInfo, s: *const c_char) {
    appendQuotedString(b, s, b'"' as c_char)
}

/* #define appendQuotedLiteral(b, s)		appendQuotedString(b, s, '\'') (not used) */

/*
 * Check that the specified publications are present on the publisher.
 */
unsafe fn check_publications(wrconn: *mut WalReceiverConn, publications: *mut List) {
    pg_func!(check_publications);

    let res: *mut WalRcvExecResult;
    let mut cmd = MaybeUninit::<StringInfoData>::uninit();
    let slot: *mut TupleTableSlot;
    #[allow(unused_assignments)] /* the C's initializer, never read */
    let mut publicationsCopy: *mut List = NIL;
    let tableRow: [Oid; 1] = [TEXTOID as Oid];

    initStringInfo(cmd.as_mut_ptr());
    appendStringInfoString(
        cmd.as_mut_ptr(),
        c"SELECT t.pubname FROM\n pg_catalog.pg_publication t WHERE\n t.pubname IN (".as_ptr(),
    );
    GetPublicationsStr(publications, cmd.as_mut_ptr(), true);
    appendStringInfoChar(cmd.as_mut_ptr(), b')' as c_char);

    res = walrcv_exec(wrconn, (*cmd.as_ptr()).data, 1, tableRow.as_ptr());
    pfree((*cmd.as_ptr()).data as *mut c_void);

    if (*res).status != WALRCV_OK_TUPLES {
        ereport!(
            ERROR,
            errmsg!(
                "could not receive list of publications from the publisher: %s",
                (*res).err
            )
        );
    }

    publicationsCopy = list_copy(publications);

    /* Process publication(s). */
    slot = MakeSingleTupleTableSlot((*res).tupledesc, &raw const TTSOpsMinimalTuple);
    while tuplestore_gettupleslot((*res).tuplestore, true, false, slot) {
        let pubname: *mut c_char;
        /* uninitialized in the C */
        let mut isnull: bool = false;

        pubname = TextDatumGetCString(slot_getattr(slot, 1, &raw mut isnull));
        Assert!(!isnull);

        /* Delete the publication present in publisher from the list. */
        publicationsCopy = list_delete(publicationsCopy, makeString(pubname) as *mut c_void);
        ExecClearTuple(slot);
    }

    ExecDropSingleTupleTableSlot(slot);

    walrcv_clear_result(res);

    if list_length(publicationsCopy) != 0 {
        /* Prepare the list of non-existent publication(s) for error message. */
        let mut pubnames = MaybeUninit::<StringInfoData>::uninit();

        initStringInfo(pubnames.as_mut_ptr());

        GetPublicationsStr(publicationsCopy, pubnames.as_mut_ptr(), false);
        ereport!(
            WARNING,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg_plural!(
                "publication %s does not exist on the publisher",
                "publications %s do not exist on the publisher",
                list_length(publicationsCopy) as c_ulong,
                (*pubnames.as_ptr()).data
            )
        );
    }
}

/*
 * Auxiliary function to build a text array out of a list of String nodes.
 */
unsafe fn publicationListToArray(publist: *mut List) -> Datum {
    let arr: *mut ArrayType;
    let datums: *mut Datum;
    let memcxt: MemoryContext;
    let oldcxt: MemoryContext;

    /* Create memory context for temporary allocations. */
    memcxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"publicationListToArray to array",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    oldcxt = MemoryContextSwitchTo(memcxt);

    datums = palloc_array::<Datum>(list_length(publist) as Size);

    check_duplicates_in_publist(publist, datums);

    MemoryContextSwitchTo(oldcxt);

    arr = construct_array_builtin(datums, list_length(publist), TEXTOID as Oid);

    MemoryContextDelete(memcxt);

    PointerGetDatum(arr)
}

/*
 * Create new subscription.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateSubscription(
    pstate: *mut ParseState,
    stmt: *mut CreateSubscriptionStmt,
    isTopLevel: bool,
) -> ObjectAddress {
    pg_func!(CreateSubscription);

    let rel: Relation;
    /* uninitialized in the C */
    let mut myself: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let mut subid: Oid;
    /* uninitialized in the C */
    let mut nulls: [bool; Natts_pg_subscription as usize] = [false; Natts_pg_subscription as usize];
    /* uninitialized in the C */
    let mut values: [Datum; Natts_pg_subscription as usize] = [0; Natts_pg_subscription as usize];
    let owner: Oid = GetUserId();
    let tup: HeapTuple;
    let mut serverid: Oid = InvalidOid;
    let mut conninfo: *mut c_char = null_mut();
    /* uninitialized in the C */
    let mut originname: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];
    let publications: *mut List;
    let supported_opts: uint32;
    /* = {0} */
    let mut opts: SubOpts = zeroed();
    let mut aclresult: AclResult;

    /*
     * Parse and check options.
     *
     * Connection and publication should not be specified here.
     */
    supported_opts = (SUBOPT_CONNECT
        | SUBOPT_ENABLED
        | SUBOPT_CREATE_SLOT
        | SUBOPT_SLOT_NAME
        | SUBOPT_COPY_DATA
        | SUBOPT_SYNCHRONOUS_COMMIT
        | SUBOPT_BINARY
        | SUBOPT_STREAMING
        | SUBOPT_TWOPHASE_COMMIT
        | SUBOPT_DISABLE_ON_ERR
        | SUBOPT_PASSWORD_REQUIRED
        | SUBOPT_RUN_AS_OWNER
        | SUBOPT_FAILOVER
        | SUBOPT_RETAIN_DEAD_TUPLES
        | SUBOPT_MAX_RETENTION_DURATION
        | SUBOPT_WAL_RECEIVER_TIMEOUT
        | SUBOPT_ORIGIN) as uint32;
    parse_subscription_options(pstate, (*stmt).options, supported_opts, &raw mut opts);

    /*
     * Since creating a replication slot is not transactional, rolling back
     * the transaction leaves the created replication slot.  So we cannot run
     * CREATE SUBSCRIPTION inside a transaction block if creating a
     * replication slot.
     */
    if opts.create_slot {
        PreventInTransactionBlock(
            isTopLevel,
            c"CREATE SUBSCRIPTION ... WITH (create_slot = true)".as_ptr(),
        );
    }

    /*
     * We don't want to allow unprivileged users to be able to trigger
     * attempts to access arbitrary network destinations, so require the user
     * to have been specifically authorized to create subscriptions.
     */
    if !has_privs_of_role(owner, ROLE_PG_CREATE_SUBSCRIPTION as Oid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("permission denied to create subscription"),
            errdetail!(
                "Only roles with privileges of the \"%s\" role may create subscriptions.",
                c"pg_create_subscription"
            )
        );
    }

    /*
     * Since a subscription is a database object, we also check for CREATE
     * permission on the database.
     */
    aclresult = object_aclcheck(
        DatabaseRelationId as Oid,
        MyDatabaseId,
        owner,
        ACL_CREATE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_DATABASE, get_database_name(MyDatabaseId));
    }

    /*
     * Non-superusers are required to set a password for authentication, and
     * that password must be used by the target server, but the superuser can
     * exempt a subscription from this requirement.
     */
    if !opts.passwordrequired && !superuser_arg(owner) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("password_required=false is superuser-only"),
            errhint!(
                "Subscriptions with the password_required option set to false may only be created or modified by the superuser."
            )
        );
    }

    /*
     * If built with appropriate switch, whine when regression-testing
     * conventions for subscription names are violated.
     */
    #[cfg(ENFORCE_REGRESSION_TEST_NAME_RESTRICTIONS)]
    if strncmp((*stmt).subname, c"regress_".as_ptr(), 8) != 0 {
        elog!(
            WARNING,
            "subscriptions created by regression test cases should have names starting with \"regress_\""
        );
    }

    rel = table_open(SubscriptionRelationId as Oid, RowExclusiveLock);

    /* Check if name is used */
    subid = GetSysCacheOid2(
        SUBSCRIPTIONNAME,
        Anum_pg_subscription_oid as AttrNumber,
        ObjectIdGetDatum(MyDatabaseId),
        CStringGetDatum((*stmt).subname),
    );
    if OidIsValid(subid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!("subscription \"%s\" already exists", (*stmt).subname)
        );
    }

    /*
     * Ensure that system configuration parameters are set appropriately to
     * support retain_dead_tuples and max_retention_duration.
     */
    CheckSubDeadTupleRetention(
        true,
        !opts.enabled,
        WARNING,
        opts.retaindeadtuples,
        opts.retaindeadtuples,
        opts.maxretention > 0,
    );

    if !IsSet(opts.specified_opts, SUBOPT_SLOT_NAME as uint32) && opts.slot_name.is_null() {
        opts.slot_name = (*stmt).subname;
    }

    /* The default for synchronous_commit of subscriptions is off. */
    if opts.synchronous_commit.is_null() {
        opts.synchronous_commit = c"off".as_ptr() as *mut c_char;
    }

    /*
     * The default for wal_receiver_timeout of subscriptions is -1, which
     * means the value is inherited from the server configuration, command
     * line, or role/database settings.
     */
    if opts.wal_receiver_timeout.is_null() {
        opts.wal_receiver_timeout = c"-1".as_ptr() as *mut c_char;
    }

    /* Load the library providing us libpq calls. */
    load_file(c"libpqwalreceiver".as_ptr(), false);

    if !(*stmt).servername.is_null() {
        let server: *mut ForeignServer;

        Assert!((*stmt).conninfo.is_null());

        server = GetForeignServerByName((*stmt).servername, false);
        serverid = (*server).serverid;

        /* check USAGE privileges on server */
        aclresult = object_aclcheck(
            ForeignServerRelationId as Oid,
            serverid,
            owner,
            ACL_USAGE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error(aclresult, OBJECT_FOREIGN_SERVER, (*server).servername);
        }

        /* check user mapping */
        GetUserMappingExtended(owner, (*server).serverid, WARNING);

        /*
         * Check conninfo if connecting; otherwise only check that the
         * server's FDW supports connections.
         */
        if opts.connect {
            conninfo = ForeignServerConnectionString(owner, server);
            walrcv_check_conninfo(conninfo, opts.passwordrequired && !superuser());
        } else {
            let fdw: *mut ForeignDataWrapper = GetForeignDataWrapper((*server).fdwid);

            if !OidIsValid((*fdw).fdwconnection) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "foreign-data wrapper \"%s\" does not support subscription connections",
                        (*fdw).fdwname
                    ),
                    errdetail!("Foreign-data wrapper must be defined with CONNECTION specified.")
                );
            }
        }
    } else {
        Assert!(!(*stmt).conninfo.is_null());

        conninfo = (*stmt).conninfo;
        walrcv_check_conninfo(conninfo, opts.passwordrequired && !superuser());
    }

    publications = (*stmt).publication;

    /* Everything ok, form a new tuple. */
    memset(
        values.as_mut_ptr().cast::<c_void>(),
        0,
        size_of::<[Datum; Natts_pg_subscription as usize]>(),
    );
    memset(
        nulls.as_mut_ptr().cast::<c_void>(),
        false as c_int,
        size_of::<[bool; Natts_pg_subscription as usize]>(),
    );

    subid = GetNewOidWithIndex(
        rel,
        SubscriptionObjectIndexId as Oid,
        Anum_pg_subscription_oid as AttrNumber,
    );
    values[(Anum_pg_subscription_oid - 1) as usize] = ObjectIdGetDatum(subid);
    values[(Anum_pg_subscription_subdbid - 1) as usize] = ObjectIdGetDatum(MyDatabaseId);
    values[(Anum_pg_subscription_subskiplsn - 1) as usize] =
        LSNGetDatum(InvalidXLogRecPtr as XLogRecPtr);
    values[(Anum_pg_subscription_subname - 1) as usize] =
        DirectFunctionCall1(namein, CStringGetDatum((*stmt).subname));
    values[(Anum_pg_subscription_subowner - 1) as usize] = ObjectIdGetDatum(owner);
    values[(Anum_pg_subscription_subenabled - 1) as usize] = BoolGetDatum(opts.enabled);
    values[(Anum_pg_subscription_subbinary - 1) as usize] = BoolGetDatum(opts.binary);
    values[(Anum_pg_subscription_substream - 1) as usize] = CharGetDatum(opts.streaming);
    values[(Anum_pg_subscription_subtwophasestate - 1) as usize] = CharGetDatum(
        (if opts.twophase {
            LOGICALREP_TWOPHASE_STATE_PENDING
        } else {
            LOGICALREP_TWOPHASE_STATE_DISABLED
        }) as c_char,
    );
    values[(Anum_pg_subscription_subdisableonerr - 1) as usize] = BoolGetDatum(opts.disableonerr);
    values[(Anum_pg_subscription_subpasswordrequired - 1) as usize] =
        BoolGetDatum(opts.passwordrequired);
    values[(Anum_pg_subscription_subrunasowner - 1) as usize] = BoolGetDatum(opts.runasowner);
    values[(Anum_pg_subscription_subfailover - 1) as usize] = BoolGetDatum(opts.failover);
    values[(Anum_pg_subscription_subretaindeadtuples - 1) as usize] =
        BoolGetDatum(opts.retaindeadtuples);
    values[(Anum_pg_subscription_submaxretention - 1) as usize] = Int32GetDatum(opts.maxretention);
    values[(Anum_pg_subscription_subretentionactive - 1) as usize] =
        BoolGetDatum(opts.retaindeadtuples);
    values[(Anum_pg_subscription_subserver - 1) as usize] = ObjectIdGetDatum(serverid);
    if !(*stmt).conninfo.is_null() {
        Assert!((*stmt).conninfo == conninfo && !OidIsValid(serverid));
        values[(Anum_pg_subscription_subconninfo - 1) as usize] =
            CStringGetTextDatum((*stmt).conninfo);
    } else {
        Assert!(OidIsValid(serverid));
        nulls[(Anum_pg_subscription_subconninfo - 1) as usize] = true;
    }
    if !opts.slot_name.is_null() {
        values[(Anum_pg_subscription_subslotname - 1) as usize] =
            DirectFunctionCall1(namein, CStringGetDatum(opts.slot_name));
    } else {
        nulls[(Anum_pg_subscription_subslotname - 1) as usize] = true;
    }
    values[(Anum_pg_subscription_subsynccommit - 1) as usize] =
        CStringGetTextDatum(opts.synchronous_commit);
    values[(Anum_pg_subscription_subwalrcvtimeout - 1) as usize] =
        CStringGetTextDatum(opts.wal_receiver_timeout);
    values[(Anum_pg_subscription_subpublications - 1) as usize] =
        publicationListToArray(publications);
    values[(Anum_pg_subscription_suborigin - 1) as usize] = CStringGetTextDatum(opts.origin);

    tup = heap_form_tuple(RelationGetDescr(rel), values.as_ptr(), nulls.as_ptr());

    /* Insert tuple into catalog. */
    CatalogTupleInsert(rel, tup);
    heap_freetuple(tup);

    recordDependencyOnOwner(SubscriptionRelationId as Oid, subid, owner);

    ObjectAddressSet(&raw mut myself, SubscriptionRelationId as Oid, subid);

    if !(*stmt).servername.is_null() {
        /* uninitialized in the C */
        let mut referenced: ObjectAddress = ObjectAddress {
            classId: 0,
            objectId: 0,
            objectSubId: 0,
        };

        Assert!(OidIsValid(serverid));

        ObjectAddressSet(
            &raw mut referenced,
            ForeignServerRelationId as Oid,
            serverid,
        );
        recordDependencyOn(&raw const myself, &raw const referenced, DEPENDENCY_NORMAL);
    }

    /*
     * A replication origin is currently created for all subscriptions,
     * including those that only contain sequences or are otherwise empty.
     *
     * XXX: While this is technically unnecessary, optimizing it would require
     * additional logic to skip origin creation during DDL operations and
     * apply workers initialization, and to handle origin creation dynamically
     * when tables are added to the subscription. It is not clear whether
     * preventing creation of origins is worth additional complexity.
     */
    ReplicationOriginNameForLogicalRep(
        subid,
        InvalidOid,
        originname.as_mut_ptr(),
        size_of::<[c_char; NAMEDATALEN as usize]>() as Size,
    );
    replorigin_create(originname.as_ptr());

    /*
     * Connect to remote side to execute requested commands and fetch table
     * and sequence info.
     */
    if opts.connect {
        /* uninitialized in the C */
        let mut err: *mut c_char = null_mut();
        let wrconn: *mut WalReceiverConn;
        let must_use_password: bool;

        /* Try to connect to the publisher. */
        must_use_password = !superuser_arg(owner) && opts.passwordrequired;
        wrconn = walrcv_connect(
            conninfo,
            true,
            true,
            must_use_password,
            (*stmt).subname,
            &raw mut err,
        );
        if wrconn.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_CONNECTION_FAILURE),
                errmsg!(
                    "subscription \"%s\" could not connect to the publisher: %s",
                    (*stmt).subname,
                    err
                )
            );
        }

        let mut pg_try = PG_TRY(|| {
            let mut has_tables: bool = false;
            let pubrels: *mut List;
            let relation_state: c_char;

            check_publications(wrconn, publications);
            check_publications_origin_tables(
                wrconn,
                publications,
                opts.copy_data,
                opts.retaindeadtuples,
                opts.origin,
                null_mut(),
                0,
                (*stmt).subname,
            );
            check_publications_origin_sequences(
                wrconn,
                publications,
                opts.copy_data,
                opts.origin,
                null_mut(),
                0,
                (*stmt).subname,
            );

            if opts.retaindeadtuples {
                CheckPubDeadTupleRetention(wrconn);
            }

            /*
             * Set sync state based on if we were asked to do data copy or
             * not.
             */
            relation_state = (if opts.copy_data {
                SUBREL_STATE_INIT
            } else {
                SUBREL_STATE_READY
            }) as c_char;

            /*
             * Build local relation status info. Relations are for both tables
             * and sequences from the publisher.
             */
            pubrels = fetch_relation_list(wrconn, publications);

            foreach_ptr!(
                PublicationRelKind,
                pubrelinfo,
                pubrelinfo__state,
                pubrels,
                {
                    let relid: Oid;
                    let relkind: c_char;
                    let rv: *mut RangeVar = (*pubrelinfo).rv;

                    relid = RangeVarGetRelid(rv, AccessShareLock, false);
                    relkind = get_rel_relkind(relid);

                    /* Check that the relation can be replicated into. */
                    CheckSubscriptionTargetRel(
                        relid,
                        (*pubrelinfo).relkind,
                        (*rv).schemaname,
                        (*rv).relname,
                    );
                    has_tables |= relkind != RELKIND_SEQUENCE as c_char;
                    AddSubscriptionRelState(
                        subid,
                        relid,
                        relation_state,
                        InvalidXLogRecPtr as XLogRecPtr,
                        true,
                    );
                }
            );

            /*
             * If requested, create permanent slot for the subscription. We
             * won't use the initial snapshot for anything, so no need to
             * export it.
             *
             * XXX: Similar to origins, it is not clear whether preventing the
             * slot creation for empty and sequence-only subscriptions is
             * worth additional complexity.
             */
            if opts.create_slot {
                let mut twophase_enabled: bool = false;

                Assert!(!opts.slot_name.is_null());

                /*
                 * Even if two_phase is set, don't create the slot with
                 * two-phase enabled. Will enable it once all the tables are
                 * synced and ready. This avoids race-conditions like prepared
                 * transactions being skipped due to changes not being applied
                 * due to checks in should_apply_changes_for_rel() when
                 * tablesync for the corresponding tables are in progress. See
                 * comments atop worker.c.
                 *
                 * Note that if tables were specified but copy_data is false
                 * then it is safe to enable two_phase up-front because those
                 * tables are already initially in READY state. When the
                 * subscription has no tables, we leave the twophase state as
                 * PENDING, to allow ALTER SUBSCRIPTION ... REFRESH
                 * PUBLICATION to work.
                 */
                if opts.twophase && !opts.copy_data && has_tables {
                    twophase_enabled = true;
                }

                walrcv_create_slot(
                    wrconn,
                    opts.slot_name,
                    false,
                    twophase_enabled,
                    opts.failover,
                    CRS_NOEXPORT_SNAPSHOT,
                    null_mut(),
                );

                if twophase_enabled {
                    UpdateTwoPhaseState(subid, LOGICALREP_TWOPHASE_STATE_ENABLED as c_char);
                }

                ereport!(
                    NOTICE,
                    errmsg!(
                        "created replication slot \"%s\" on publisher",
                        opts.slot_name
                    )
                );
            }
        });
        PG_FINALLY(&mut pg_try);
        {
            walrcv_disconnect(wrconn);
        }
        PG_END_TRY(pg_try);
    } else {
        ereport!(
            WARNING,
            errmsg!("subscription was created, but is not connected"),
            errhint!(
                "To initiate replication, you must manually create the replication slot, enable the subscription, and alter the subscription to refresh publications."
            )
        );
    }

    table_close(rel, RowExclusiveLock);

    pgstat_create_subscription(subid);

    /*
     * Notify the launcher to start the apply worker if the subscription is
     * enabled, or to create the conflict detection slot if retain_dead_tuples
     * is enabled.
     *
     * Creating the conflict detection slot is essential even when the
     * subscription is not enabled. This ensures that dead tuples are
     * retained, which is necessary for accurately identifying the type of
     * conflict during replication.
     */
    if opts.enabled || opts.retaindeadtuples {
        ApplyLauncherWakeupAtCommit();
    }

    InvokeObjectPostCreateHook(SubscriptionRelationId as Oid, subid, 0);

    myself
}

unsafe fn AlterSubscription_refresh(
    sub: *mut Subscription,
    copy_data: bool,
    validate_publications: *mut List,
    conninfo: *mut c_char,
) {
    pg_func!(AlterSubscription_refresh);

    /* uninitialized in the C */
    let mut err: *mut c_char = null_mut();
    let mut pubrels: *mut List = NIL;
    /* uninitialized in the C */
    let mut pubrel_local_oids: *mut Oid = null_mut();
    /* uninitialized in the C */
    let mut subrel_states: *mut List = NIL;
    let mut sub_remove_rels: *mut List = NIL;
    /* uninitialized in the C */
    let mut subrel_local_oids: *mut Oid = null_mut();
    /* uninitialized in the C */
    let mut subseq_local_oids: *mut Oid = null_mut();
    /* uninitialized in the C */
    let mut subrel_count: c_int = 0;
    /* uninitialized in the C */
    let mut lc: *mut ListCell = null_mut();
    /* uninitialized in the C */
    let mut off: c_int = 0;
    let mut tbl_count: c_int = 0;
    let mut seq_count: c_int = 0;
    let mut rel: Relation = null_mut();
    #[repr(C)]
    struct SubRemoveRels {
        relid: Oid,
        state: c_char,
    }

    /* Layout as the C compiler gives it (checked with a C program) */
    const _: () = assert!(size_of::<SubRemoveRels>() == 8);
    const _: () = assert!(offset_of!(SubRemoveRels, relid) == 0);
    const _: () = assert!(offset_of!(SubRemoveRels, state) == 4);

    let wrconn: *mut WalReceiverConn;
    let must_use_password: bool;

    /*
     * Should not happen: CREATE/ALTER/DROP SUBSCRIPTION did not call
     * SubscriptionConninfo() in a path where it's required.
     */
    if conninfo.is_null() {
        elog!(ERROR, "no connection string provided for subscription");
    }

    /* Load the library providing us libpq calls. */
    load_file(c"libpqwalreceiver".as_ptr(), false);

    /* Try to connect to the publisher. */
    must_use_password = (*sub).passwordrequired && !(*sub).ownersuperuser;
    wrconn = walrcv_connect(
        conninfo,
        true,
        true,
        must_use_password,
        (*sub).name,
        &raw mut err,
    );
    if wrconn.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONNECTION_FAILURE),
            errmsg!(
                "subscription \"%s\" could not connect to the publisher: %s",
                (*sub).name,
                err
            )
        );
    }

    let mut pg_try = PG_TRY(|| {
        if !validate_publications.is_null() {
            check_publications(wrconn, validate_publications);
        }

        /* Get the relation list from publisher. */
        pubrels = fetch_relation_list(wrconn, (*sub).publications);

        /* Get local relation list. */
        subrel_states = GetSubscriptionRelations((*sub).oid, true, true, false);
        subrel_count = list_length(subrel_states);

        /* Allow a test to drop a subscribed relation before the origin check. */
        INJECTION_POINT(
            c"subscription-refresh-before-origin-check".as_ptr(),
            null_mut(),
        );

        /*
         * Build qsorted arrays of local table oids and sequence oids for
         * faster lookup. This can potentially contain all tables and
         * sequences in the database so speed of lookup is important.
         *
         * We do not yet know the exact count of tables and sequences, so we
         * allocate separate arrays for table OIDs and sequence OIDs based on
         * the total number of relations (subrel_count).
         */
        subrel_local_oids =
            palloc((subrel_count as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;
        subseq_local_oids =
            palloc((subrel_count as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;
        foreach!(lc, subrel_states, {
            let relstate: *mut SubscriptionRelState = *lfirst(lc) as *mut SubscriptionRelState;

            if get_rel_relkind((*relstate).relid) == RELKIND_SEQUENCE as c_char {
                *subseq_local_oids.add(seq_count as usize) = (*relstate).relid;
                seq_count += 1;
            } else {
                *subrel_local_oids.add(tbl_count as usize) = (*relstate).relid;
                tbl_count += 1;
            }
        });

        qsort(
            subrel_local_oids,
            tbl_count as usize,
            size_of::<Oid>(),
            oid_cmp,
        );
        check_publications_origin_tables(
            wrconn,
            (*sub).publications,
            copy_data,
            (*sub).retaindeadtuples,
            (*sub).origin,
            subrel_local_oids,
            tbl_count,
            (*sub).name,
        );

        qsort(
            subseq_local_oids,
            seq_count as usize,
            size_of::<Oid>(),
            oid_cmp,
        );
        check_publications_origin_sequences(
            wrconn,
            (*sub).publications,
            copy_data,
            (*sub).origin,
            subseq_local_oids,
            seq_count,
            (*sub).name,
        );

        /*
         * Walk over the remote relations and try to match them to locally
         * known relations. If the relation is not known locally create a new
         * state for it.
         *
         * Also builds array of local oids of remote relations for the next
         * step.
         */
        off = 0;
        pubrel_local_oids =
            palloc((list_length(pubrels) as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;

        foreach_ptr!(
            PublicationRelKind,
            pubrelinfo,
            pubrelinfo__state,
            pubrels,
            {
                let rv: *mut RangeVar = (*pubrelinfo).rv;
                let relid: Oid;
                let relkind: c_char;

                relid = RangeVarGetRelid(rv, AccessShareLock, false);
                relkind = get_rel_relkind(relid);

                /* Check that the relation can be replicated into. */
                CheckSubscriptionTargetRel(
                    relid,
                    (*pubrelinfo).relkind,
                    (*rv).schemaname,
                    (*rv).relname,
                );

                *pubrel_local_oids.add(off as usize) = relid;
                off += 1;

                if bsearch(
                    &raw const relid as *const c_void,
                    subrel_local_oids as *const c_void,
                    tbl_count as usize,
                    size_of::<Oid>(),
                    Some(oid_cmp),
                )
                .is_null()
                    && bsearch(
                        &raw const relid as *const c_void,
                        subseq_local_oids as *const c_void,
                        seq_count as usize,
                        size_of::<Oid>(),
                        Some(oid_cmp),
                    )
                    .is_null()
                {
                    AddSubscriptionRelState(
                        (*sub).oid,
                        relid,
                        (if copy_data {
                            SUBREL_STATE_INIT
                        } else {
                            SUBREL_STATE_READY
                        }) as c_char,
                        InvalidXLogRecPtr as XLogRecPtr,
                        true,
                    );
                    ereport!(
                        DEBUG1,
                        errmsg_internal!(
                            "%s \"%s.%s\" added to subscription \"%s\"",
                            if relkind == RELKIND_SEQUENCE as c_char {
                                c"sequence"
                            } else {
                                c"table"
                            },
                            (*rv).schemaname,
                            (*rv).relname,
                            (*sub).name
                        )
                    );
                }
            }
        );

        /*
         * Next remove state for tables we should not care about anymore using
         * the data we collected above
         */
        qsort(
            pubrel_local_oids,
            list_length(pubrels) as usize,
            size_of::<Oid>(),
            oid_cmp,
        );

        off = 0;
        while off < tbl_count {
            let relid: Oid = *subrel_local_oids.add(off as usize);

            if bsearch(
                &raw const relid as *const c_void,
                pubrel_local_oids as *const c_void,
                list_length(pubrels) as usize,
                size_of::<Oid>(),
                Some(oid_cmp),
            )
            .is_null()
            {
                let state: c_char;
                /* uninitialized in the C */
                let mut statelsn: XLogRecPtr = 0;
                let remove_rel: *mut SubRemoveRels = palloc_object::<SubRemoveRels>();

                /*
                 * Lock pg_subscription_rel with AccessExclusiveLock to
                 * prevent any race conditions with the apply worker
                 * re-launching workers at the same time this code is trying
                 * to remove those tables.
                 *
                 * Even if new worker for this particular rel is restarted it
                 * won't be able to make any progress as we hold exclusive
                 * lock on pg_subscription_rel till the transaction end. It
                 * will simply exit as there is no corresponding rel entry.
                 *
                 * This locking also ensures that the state of rels won't
                 * change till we are done with this refresh operation.
                 */
                if rel.is_null() {
                    rel = table_open(SubscriptionRelRelationId as Oid, AccessExclusiveLock);
                }

                /* Last known rel state. */
                state = GetSubscriptionRelState((*sub).oid, relid, &raw mut statelsn);

                RemoveSubscriptionRel((*sub).oid, relid);

                (*remove_rel).relid = relid;
                (*remove_rel).state = state;

                sub_remove_rels = lappend(sub_remove_rels, remove_rel as *mut c_void);

                logicalrep_worker_stop(WORKERTYPE_TABLESYNC, (*sub).oid, relid);

                /*
                 * For READY state, we would have already dropped the
                 * tablesync origin.
                 */
                if state != SUBREL_STATE_READY as c_char {
                    /* uninitialized in the C */
                    let mut originname: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];

                    /*
                     * Drop the tablesync's origin tracking if exists.
                     *
                     * It is possible that the origin is not yet created for
                     * tablesync worker, this can happen for the states before
                     * SUBREL_STATE_DATASYNC. The tablesync worker or apply
                     * worker can also concurrently try to drop the origin and
                     * by this time the origin might be already removed. For
                     * these reasons, passing missing_ok = true.
                     */
                    ReplicationOriginNameForLogicalRep(
                        (*sub).oid,
                        relid,
                        originname.as_mut_ptr(),
                        size_of::<[c_char; NAMEDATALEN as usize]>() as Size,
                    );
                    replorigin_drop_by_name(originname.as_ptr(), true, false);
                }

                ereport!(
                    DEBUG1,
                    errmsg_internal!(
                        "table \"%s.%s\" removed from subscription \"%s\"",
                        get_namespace_name(get_rel_namespace(relid)),
                        get_rel_name(relid),
                        (*sub).name
                    )
                );
            }
            off += 1;
        }

        /*
         * Next remove state for sequences we should not care about anymore
         * using the data we collected above
         */
        off = 0;
        while off < seq_count {
            let relid: Oid = *subseq_local_oids.add(off as usize);

            if bsearch(
                &raw const relid as *const c_void,
                pubrel_local_oids as *const c_void,
                list_length(pubrels) as usize,
                size_of::<Oid>(),
                Some(oid_cmp),
            )
            .is_null()
            {
                /*
                 * This locking ensures that the state of rels won't change
                 * till we are done with this refresh operation.
                 */
                if rel.is_null() {
                    rel = table_open(SubscriptionRelRelationId as Oid, AccessExclusiveLock);
                }

                RemoveSubscriptionRel((*sub).oid, relid);

                /*
                 * A sequence sync worker may already be running with this
                 * sequence in its to-do list. It does not have to be stopped.
                 * It notices that the sequence is no longer part of the
                 * subscription and skips it, see copy_sequence().
                 */
                ereport!(
                    DEBUG1,
                    errmsg_internal!(
                        "sequence \"%s.%s\" removed from subscription \"%s\"",
                        get_namespace_name(get_rel_namespace(relid)),
                        get_rel_name(relid),
                        (*sub).name
                    )
                );
            }
            off += 1;
        }

        /*
         * Drop the tablesync slots associated with removed tables. This has
         * to be at the end because otherwise if there is an error while doing
         * the database operations we won't be able to rollback dropped slots.
         */
        foreach_ptr!(
            SubRemoveRels,
            sub_remove_rel,
            sub_remove_rel__state,
            sub_remove_rels,
            {
                if (*sub_remove_rel).state != SUBREL_STATE_READY as c_char
                    && (*sub_remove_rel).state != SUBREL_STATE_SYNCDONE as c_char
                {
                    let mut syncslotname: [c_char; NAMEDATALEN as usize] =
                        [0; NAMEDATALEN as usize];

                    /*
                     * For READY/SYNCDONE states we know the tablesync slot has
                     * already been dropped by the tablesync worker.
                     *
                     * For other states, there is no certainty, maybe the slot
                     * does not exist yet. Also, if we fail after removing some of
                     * the slots, next time, it will again try to drop already
                     * dropped slots and fail. For these reasons, we allow
                     * missing_ok = true for the drop.
                     */
                    ReplicationSlotNameForTablesync(
                        (*sub).oid,
                        (*sub_remove_rel).relid,
                        syncslotname.as_mut_ptr(),
                        size_of::<[c_char; NAMEDATALEN as usize]>() as Size,
                    );
                    ReplicationSlotDropAtPubNode(wrconn, syncslotname.as_mut_ptr(), true);
                }
            }
        );
    });
    PG_FINALLY(&mut pg_try);
    {
        walrcv_disconnect(wrconn);
    }
    PG_END_TRY(pg_try);

    if !rel.is_null() {
        table_close(rel, NoLock);
    }
}

/*
 * Marks all sequences with INIT state.
 */
unsafe fn AlterSubscription_refresh_seq(sub: *mut Subscription, conninfo: *mut c_char) {
    pg_func!(AlterSubscription_refresh_seq);

    let mut err: *mut c_char = null_mut();
    let wrconn: *mut WalReceiverConn;
    let must_use_password: bool;
    let subrel_states: *mut List;

    /*
     * Should not happen: CREATE/ALTER/DROP SUBSCRIPTION did not call
     * SubscriptionConninfo() in a path where it's required.
     */
    if conninfo.is_null() {
        elog!(ERROR, "no connection string provided for subscription");
    }

    /* Load the library providing us libpq calls. */
    load_file(c"libpqwalreceiver".as_ptr(), false);

    /* Try to connect to the publisher. */
    must_use_password = (*sub).passwordrequired && !(*sub).ownersuperuser;
    wrconn = walrcv_connect(
        conninfo,
        true,
        true,
        must_use_password,
        (*sub).name,
        &raw mut err,
    );
    if wrconn.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONNECTION_FAILURE),
            errmsg!(
                "subscription \"%s\" could not connect to the publisher: %s",
                (*sub).name,
                err
            )
        );
    }

    /* The publisher connection is only needed for the origin check. */
    let mut pg_try = PG_TRY(|| {
        /*
         * Sequence synchronization depends on publisher-side functionality
         * introduced in PostgreSQL 19, so it cannot work against an older
         * publisher.
         */
        if walrcv_server_version(wrconn) < 190000 {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "cannot synchronize sequences if the publisher is running a version earlier than PostgreSQL 19"
                )
            );
        }

        check_publications_origin_sequences(
            wrconn,
            (*sub).publications,
            true,
            (*sub).origin,
            null_mut(),
            0,
            (*sub).name,
        );
    });
    PG_FINALLY(&mut pg_try);
    {
        walrcv_disconnect(wrconn);
    }
    PG_END_TRY(pg_try);

    /*
     * Reset the sequences to INIT so they get re-synchronized with the latest
     * publisher values.
     *
     * A sequence sync worker may already be running. If it has fetched a
     * sequence's value from the publisher but not yet marked it READY, it
     * must not be allowed to complete that update, as it would overwrite the
     * reset below with a stale value and silently lose this refresh request.
     * So we stop any running sequence sync worker before resetting the
     * states.
     *
     * This is race-free because AlterSubscription() already holds
     * AccessExclusiveLock on the subscription object. That lock blocks a
     * running worker's update of sequence state to READY, see
     * UpdateSubscriptionRelState() which takes AccessShareLock on the object.
     * It also blocks any worker the apply worker re-launches, because a new
     * worker takes AccessShareLock on the object before it reads
     * pg_subscription_rel, see InitializeLogRepWorker(). Such a worker cannot
     * act on the states until we commit, by which time they are reset to INIT
     * and it will sync the latest values.
     */
    if ASSERT_CHECKING {
        let mut tag = MaybeUninit::<LOCKTAG>::uninit();

        SET_LOCKTAG_OBJECT(
            tag.as_mut_ptr(),
            InvalidOid,
            SubscriptionRelationId as uint32,
            (*sub).oid,
            0,
        );
        Assert!(LockHeldByMe(tag.as_ptr(), AccessExclusiveLock, true));
    }

    logicalrep_worker_stop(WORKERTYPE_SEQUENCESYNC, (*sub).oid, InvalidOid);

    /* Reset every local sequence of this subscription to INIT. */
    subrel_states = GetSubscriptionRelations((*sub).oid, false, true, false);
    foreach_ptr!(
        SubscriptionRelState,
        subrel,
        subrel__state,
        subrel_states,
        {
            let relid: Oid = (*subrel).relid;

            UpdateSubscriptionRelState(
                (*sub).oid,
                relid,
                SUBREL_STATE_INIT as c_char,
                InvalidXLogRecPtr as XLogRecPtr,
                false,
            );
            ereport!(
                DEBUG1,
                errmsg_internal!(
                    "sequence \"%s.%s\" of subscription \"%s\" set to INIT state",
                    get_namespace_name(get_rel_namespace(relid)),
                    get_rel_name(relid),
                    (*sub).name
                )
            );
        }
    );
}

/*
 * Common checks for altering failover, two_phase, and retain_dead_tuples
 * options.
 */
unsafe fn CheckAlterSubOption(
    sub: *mut Subscription,
    option: *const c_char,
    slot_needs_update: bool,
    isTopLevel: bool,
) {
    pg_func!(CheckAlterSubOption);

    Assert!(
        strcmp(option, c"failover".as_ptr()) == 0
            || strcmp(option, c"two_phase".as_ptr()) == 0
            || strcmp(option, c"retain_dead_tuples".as_ptr()) == 0
    );

    /*
     * Altering the retain_dead_tuples option does not update the slot on the
     * publisher.
     */
    Assert!(!slot_needs_update || strcmp(option, c"retain_dead_tuples".as_ptr()) != 0);

    /*
     * Do not allow changing the option if the subscription is enabled. This
     * is because both failover and two_phase options of the slot on the
     * publisher cannot be modified if the slot is currently acquired by the
     * existing walsender.
     *
     * Note that two_phase is enabled (aka changed from 'false' to 'true') on
     * the publisher by the existing walsender, so we could have allowed that
     * even when the subscription is enabled. But we kept this restriction for
     * the sake of consistency and simplicity.
     *
     * Additionally, do not allow changing the retain_dead_tuples option when
     * the subscription is enabled to prevent race conditions arising from the
     * new option value being acknowledged asynchronously by the launcher and
     * apply workers.
     *
     * Without the restriction, a race condition may arise when a user
     * disables and immediately re-enables the retain_dead_tuples option. In
     * this case, the launcher might drop the slot upon noticing the disabled
     * action, while the apply worker may keep maintaining
     * oldest_nonremovable_xid without noticing the option change. During this
     * period, a transaction ID wraparound could falsely make this ID appear
     * as if it originates from the future w.r.t the transaction ID stored in
     * the slot maintained by launcher.
     *
     * Similarly, if the user enables retain_dead_tuples concurrently with the
     * launcher starting the worker, the apply worker may start calculating
     * oldest_nonremovable_xid before the launcher notices the enable action.
     * Consequently, the launcher may update slot.xmin to a newer value than
     * that maintained by the worker. In subsequent cycles, upon integrating
     * the worker's oldest_nonremovable_xid, the launcher might detect a
     * retreat in the calculated xmin, necessitating additional handling.
     *
     * XXX To address the above race conditions, we can define
     * oldest_nonremovable_xid as FullTransactionId and adds the check to
     * disallow retreating the conflict slot's xmin. For now, we kept the
     * implementation simple by disallowing change to the retain_dead_tuples,
     * but in the future we can change this after some more analysis.
     *
     * Note that we could restrict only the enabling of retain_dead_tuples to
     * avoid the race conditions described above, but we maintain the
     * restriction for both enable and disable operations for the sake of
     * consistency.
     */
    if (*sub).enabled {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("cannot set option \"%s\" for enabled subscription", option)
        );
    }

    if slot_needs_update {
        let mut cmd = MaybeUninit::<StringInfoData>::uninit();

        /*
         * A valid slot must be associated with the subscription for us to
         * modify any of the slot's properties.
         */
        if (*sub).slotname.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "cannot set option \"%s\" for a subscription that does not have a slot name",
                    option
                )
            );
        }

        /* The changed option of the slot can't be rolled back. */
        initStringInfo(cmd.as_mut_ptr());
        appendStringInfo!(cmd.as_mut_ptr(), "ALTER SUBSCRIPTION ... SET (%s)", option);

        PreventInTransactionBlock(isTopLevel, (*cmd.as_ptr()).data);
        pfree((*cmd.as_ptr()).data as *mut c_void);
    }
}

/*
 * Alter the existing subscription.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterSubscription(
    pstate: *mut ParseState,
    stmt: *mut AlterSubscriptionStmt,
    isTopLevel: bool,
) -> ObjectAddress {
    pg_func!(AlterSubscription);

    let rel: Relation;
    /* uninitialized in the C */
    let mut myself: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    /* uninitialized in the C */
    let mut nulls: [bool; Natts_pg_subscription as usize] = [false; Natts_pg_subscription as usize];
    /* uninitialized in the C */
    let mut replaces: [bool; Natts_pg_subscription as usize] =
        [false; Natts_pg_subscription as usize];
    /* uninitialized in the C */
    let mut values: [Datum; Natts_pg_subscription as usize] = [0; Natts_pg_subscription as usize];
    let mut tup: HeapTuple;
    let subid: Oid;
    let mut orig_conninfo_needed: bool = false;
    let mut update_tuple: bool = false;
    let mut update_failover: bool = false;
    let mut update_two_phase: bool = false;
    let mut check_pub_rdt: bool = false;
    let mut retain_dead_tuples: bool;
    let mut max_retention: c_int;
    let mut retention_active: bool;
    let mut new_conninfo: *mut c_char = null_mut();
    let mut orig_conninfo: *mut c_char = null_mut();
    let mut origin: *mut c_char;
    let sub: *mut Subscription;
    let form: Form_pg_subscription;
    let supported_opts: uint32;
    /* = {0} */
    let mut opts: SubOpts = zeroed();

    rel = table_open(SubscriptionRelationId as Oid, RowExclusiveLock);

    /* Fetch the existing tuple. */
    tup = SearchSysCacheCopy2(
        SUBSCRIPTIONNAME,
        ObjectIdGetDatum(MyDatabaseId),
        CStringGetDatum((*stmt).subname),
    );

    if !HeapTupleIsValid(tup) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("subscription \"%s\" does not exist", (*stmt).subname)
        );
    }

    form = GETSTRUCT(tup) as Form_pg_subscription;
    subid = (*form).oid;

    /* must be owner */
    if !object_ownercheck(SubscriptionRelationId as Oid, subid, GetUserId()) {
        aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_SUBSCRIPTION, (*stmt).subname);
    }

    /* parse and check options */
    match (*stmt).kind {
        ALTER_SUBSCRIPTION_OPTIONS => {
            supported_opts = (SUBOPT_SLOT_NAME
                | SUBOPT_SYNCHRONOUS_COMMIT
                | SUBOPT_BINARY
                | SUBOPT_STREAMING
                | SUBOPT_TWOPHASE_COMMIT
                | SUBOPT_DISABLE_ON_ERR
                | SUBOPT_PASSWORD_REQUIRED
                | SUBOPT_RUN_AS_OWNER
                | SUBOPT_FAILOVER
                | SUBOPT_RETAIN_DEAD_TUPLES
                | SUBOPT_MAX_RETENTION_DURATION
                | SUBOPT_WAL_RECEIVER_TIMEOUT
                | SUBOPT_ORIGIN) as uint32;
        }

        ALTER_SUBSCRIPTION_ENABLED => {
            supported_opts = SUBOPT_ENABLED as uint32;
        }

        ALTER_SUBSCRIPTION_SET_PUBLICATION => {
            supported_opts = (SUBOPT_COPY_DATA | SUBOPT_REFRESH) as uint32;
        }

        ALTER_SUBSCRIPTION_ADD_PUBLICATION | ALTER_SUBSCRIPTION_DROP_PUBLICATION => {
            supported_opts = (SUBOPT_REFRESH | SUBOPT_COPY_DATA) as uint32;
        }

        ALTER_SUBSCRIPTION_REFRESH_PUBLICATION => {
            supported_opts = SUBOPT_COPY_DATA as uint32;
        }

        ALTER_SUBSCRIPTION_SKIP => {
            supported_opts = SUBOPT_LSN as uint32;
        }

        _ => {
            supported_opts = 0;
        }
    }

    if supported_opts > 0 {
        parse_subscription_options(pstate, (*stmt).options, supported_opts, &raw mut opts);
    }

    sub = GetSubscription(subid, false);

    /*
     * Determine in advance whether we need the original conninfo or not, so
     * that errors are generated consistently in cases where we do need it;
     * and not generated at all if we don't.
     */

    /* conninfo needed when refreshing */
    match (*stmt).kind {
        ALTER_SUBSCRIPTION_REFRESH_PUBLICATION | ALTER_SUBSCRIPTION_REFRESH_SEQUENCES => {
            orig_conninfo_needed = true;
        }

        ALTER_SUBSCRIPTION_SET_PUBLICATION
        | ALTER_SUBSCRIPTION_ADD_PUBLICATION
        | ALTER_SUBSCRIPTION_DROP_PUBLICATION => {
            /* opts.refresh defaults to true when the option is supported */
            orig_conninfo_needed = opts.refresh;
        }

        ALTER_SUBSCRIPTION_OPTIONS => {
            if !(*sub).slotname.is_null() {
                if IsSet(opts.specified_opts, SUBOPT_FAILOVER as uint32) {
                    orig_conninfo_needed = true;
                }
                if IsSet(opts.specified_opts, SUBOPT_TWOPHASE_COMMIT as uint32) && !opts.twophase {
                    orig_conninfo_needed = true;
                }
            }

            if IsSet(opts.specified_opts, SUBOPT_RETAIN_DEAD_TUPLES as uint32)
                && opts.retaindeadtuples
            {
                orig_conninfo_needed = true;
            }

            if IsSet(opts.specified_opts, SUBOPT_ORIGIN as uint32) {
                let rdt: bool;

                rdt = if IsSet(opts.specified_opts, SUBOPT_RETAIN_DEAD_TUPLES as uint32) {
                    opts.retaindeadtuples
                } else {
                    (*sub).retaindeadtuples
                };

                if rdt && pg_strcasecmp(opts.origin, LOGICALREP_ORIGIN_ANY.as_ptr()) == 0 {
                    orig_conninfo_needed = true;
                }
            }
        }

        _ => {}
    }

    if orig_conninfo_needed {
        orig_conninfo = SubscriptionConninfo(sub);
    }

    retain_dead_tuples = (*sub).retaindeadtuples;
    origin = (*sub).origin;
    max_retention = (*sub).maxretention;
    retention_active = (*sub).retentionactive;

    /*
     * Don't allow non-superuser modification of a subscription with
     * password_required=false.
     */
    if !(*sub).passwordrequired && !superuser() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("password_required=false is superuser-only"),
            errhint!(
                "Subscriptions with the password_required option set to false may only be created or modified by the superuser."
            )
        );
    }

    /* Lock the subscription so nobody else can do anything with it. */
    LockSharedObject(SubscriptionRelationId as Oid, subid, 0, AccessExclusiveLock);

    /* Form a new tuple. */
    memset(
        values.as_mut_ptr().cast::<c_void>(),
        0,
        size_of::<[Datum; Natts_pg_subscription as usize]>(),
    );
    memset(
        nulls.as_mut_ptr().cast::<c_void>(),
        false as c_int,
        size_of::<[bool; Natts_pg_subscription as usize]>(),
    );
    memset(
        replaces.as_mut_ptr().cast::<c_void>(),
        false as c_int,
        size_of::<[bool; Natts_pg_subscription as usize]>(),
    );

    ObjectAddressSet(&raw mut myself, SubscriptionRelationId as Oid, subid);

    match (*stmt).kind {
        ALTER_SUBSCRIPTION_OPTIONS => {
            if IsSet(opts.specified_opts, SUBOPT_SLOT_NAME as uint32) {
                /*
                 * The subscription must be disabled to allow slot_name as
                 * 'none', otherwise, the apply worker will repeatedly try
                 * to stream the data using that slot_name which neither
                 * exists on the publisher nor the user will be allowed to
                 * create it.
                 */
                if (*sub).enabled && opts.slot_name.is_null() {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                        errmsg!(
                            "cannot set %s for enabled subscription",
                            c"slot_name = NONE"
                        )
                    );
                }

                if !opts.slot_name.is_null() {
                    values[(Anum_pg_subscription_subslotname - 1) as usize] =
                        DirectFunctionCall1(namein, CStringGetDatum(opts.slot_name));
                } else {
                    nulls[(Anum_pg_subscription_subslotname - 1) as usize] = true;
                }
                replaces[(Anum_pg_subscription_subslotname - 1) as usize] = true;
            }

            if !opts.synchronous_commit.is_null() {
                values[(Anum_pg_subscription_subsynccommit - 1) as usize] =
                    CStringGetTextDatum(opts.synchronous_commit);
                replaces[(Anum_pg_subscription_subsynccommit - 1) as usize] = true;
            }

            if IsSet(opts.specified_opts, SUBOPT_BINARY as uint32) {
                values[(Anum_pg_subscription_subbinary - 1) as usize] = BoolGetDatum(opts.binary);
                replaces[(Anum_pg_subscription_subbinary - 1) as usize] = true;
            }

            if IsSet(opts.specified_opts, SUBOPT_STREAMING as uint32) {
                values[(Anum_pg_subscription_substream - 1) as usize] =
                    CharGetDatum(opts.streaming);
                replaces[(Anum_pg_subscription_substream - 1) as usize] = true;
            }

            if IsSet(opts.specified_opts, SUBOPT_DISABLE_ON_ERR as uint32) {
                values[(Anum_pg_subscription_subdisableonerr - 1) as usize] =
                    BoolGetDatum(opts.disableonerr);
                replaces[(Anum_pg_subscription_subdisableonerr - 1) as usize] = true;
            }

            if IsSet(opts.specified_opts, SUBOPT_PASSWORD_REQUIRED as uint32) {
                /* Non-superuser may not disable password_required. */
                if !opts.passwordrequired && !superuser() {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                        errmsg!("password_required=false is superuser-only"),
                        errhint!(
                            "Subscriptions with the password_required option set to false may only be created or modified by the superuser."
                        )
                    );
                }

                values[(Anum_pg_subscription_subpasswordrequired - 1) as usize] =
                    BoolGetDatum(opts.passwordrequired);
                replaces[(Anum_pg_subscription_subpasswordrequired - 1) as usize] = true;
            }

            if IsSet(opts.specified_opts, SUBOPT_RUN_AS_OWNER as uint32) {
                values[(Anum_pg_subscription_subrunasowner - 1) as usize] =
                    BoolGetDatum(opts.runasowner);
                replaces[(Anum_pg_subscription_subrunasowner - 1) as usize] = true;
            }

            if IsSet(opts.specified_opts, SUBOPT_TWOPHASE_COMMIT as uint32) {
                /*
                 * We need to update both the slot and the subscription
                 * for the two_phase option. We can enable the two_phase
                 * option for a slot only once the initial data
                 * synchronization is done. This is to avoid missing some
                 * data as explained in comments atop worker.c.
                 */
                update_two_phase = !opts.twophase;

                CheckAlterSubOption(sub, c"two_phase".as_ptr(), update_two_phase, isTopLevel);

                /*
                 * Modifying the two_phase slot option requires a slot
                 * lookup by slot name, so changing the slot name at the
                 * same time is not allowed.
                 */
                if update_two_phase && IsSet(opts.specified_opts, SUBOPT_SLOT_NAME as uint32) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!(
                            "\"slot_name\" and \"two_phase\" cannot be altered at the same time"
                        )
                    );
                }

                /*
                 * Note that workers may still survive even if the
                 * subscription has been disabled.
                 *
                 * Ensure workers have already been exited to avoid
                 * getting prepared transactions while we are disabling
                 * the two_phase option. Otherwise, the changes of an
                 * already prepared transaction can be replicated again
                 * along with its corresponding commit, leading to
                 * duplicate data or errors.
                 */
                if !logicalrep_workers_find(subid, true, true).is_null() {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                        errmsg!(
                            "cannot alter \"two_phase\" when logical replication worker is still running"
                        ),
                        errhint!("Try again after some time.")
                    );
                }

                /*
                 * two_phase cannot be disabled if there are any
                 * uncommitted prepared transactions present otherwise it
                 * can lead to duplicate data or errors as explained in
                 * the comment above.
                 */
                if update_two_phase
                    && (*sub).twophasestate == LOGICALREP_TWOPHASE_STATE_ENABLED as c_char
                    && LookupGXactBySubid(subid)
                {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                        errmsg!("cannot disable \"two_phase\" when prepared transactions exist"),
                        errhint!("Resolve these transactions and try again.")
                    );
                }

                /*
                 * Change system catalog accordingly, but do not reset the
                 * state to PENDING if two_phase is already enabled.
                 */
                if !(opts.twophase
                    && (*sub).twophasestate == LOGICALREP_TWOPHASE_STATE_ENABLED as c_char)
                {
                    values[(Anum_pg_subscription_subtwophasestate - 1) as usize] = CharGetDatum(
                        (if opts.twophase {
                            LOGICALREP_TWOPHASE_STATE_PENDING
                        } else {
                            LOGICALREP_TWOPHASE_STATE_DISABLED
                        }) as c_char,
                    );
                    replaces[(Anum_pg_subscription_subtwophasestate - 1) as usize] = true;
                }
            }

            if IsSet(opts.specified_opts, SUBOPT_FAILOVER as uint32) {
                /*
                 * Similar to the two_phase case above, we need to update
                 * the failover option for both the slot and the
                 * subscription.
                 */
                update_failover = true;

                CheckAlterSubOption(sub, c"failover".as_ptr(), update_failover, isTopLevel);

                values[(Anum_pg_subscription_subfailover - 1) as usize] =
                    BoolGetDatum(opts.failover);
                replaces[(Anum_pg_subscription_subfailover - 1) as usize] = true;
            }

            if IsSet(opts.specified_opts, SUBOPT_RETAIN_DEAD_TUPLES as uint32) {
                values[(Anum_pg_subscription_subretaindeadtuples - 1) as usize] =
                    BoolGetDatum(opts.retaindeadtuples);
                replaces[(Anum_pg_subscription_subretaindeadtuples - 1) as usize] = true;

                /*
                 * Update the retention status only if there's a change in
                 * the retain_dead_tuples option value.
                 *
                 * Automatically marking retention as active when
                 * retain_dead_tuples is enabled may not always be ideal,
                 * especially if retention was previously stopped and the
                 * user toggles retain_dead_tuples without adjusting the
                 * publisher workload. However, this behavior provides a
                 * convenient way for users to manually refresh the
                 * retention status. Since retention will be stopped again
                 * unless the publisher workload is reduced, this approach
                 * is acceptable for now.
                 */
                if opts.retaindeadtuples != (*sub).retaindeadtuples {
                    values[(Anum_pg_subscription_subretentionactive - 1) as usize] =
                        BoolGetDatum(opts.retaindeadtuples);
                    replaces[(Anum_pg_subscription_subretentionactive - 1) as usize] = true;

                    retention_active = opts.retaindeadtuples;
                }

                CheckAlterSubOption(sub, c"retain_dead_tuples".as_ptr(), false, isTopLevel);

                /*
                 * Workers may continue running even after the
                 * subscription has been disabled.
                 *
                 * To prevent race conditions (as described in
                 * CheckAlterSubOption()), ensure that all worker
                 * processes have already exited before proceeding.
                 */
                if !logicalrep_workers_find(subid, true, true).is_null() {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                        errmsg!(
                            "cannot alter option \"%s\" when logical replication worker is still running",
                            c"retain_dead_tuples"
                        ),
                        errhint!("Try again after some time.")
                    );
                }

                /*
                 * Notify the launcher to manage the replication slot for
                 * conflict detection. This ensures that replication slot
                 * is efficiently handled (created, updated, or dropped)
                 * in response to any configuration changes.
                 */
                ApplyLauncherWakeupAtCommit();

                check_pub_rdt = opts.retaindeadtuples;
                retain_dead_tuples = opts.retaindeadtuples;
            }

            if IsSet(opts.specified_opts, SUBOPT_MAX_RETENTION_DURATION as uint32) {
                values[(Anum_pg_subscription_submaxretention - 1) as usize] =
                    Int32GetDatum(opts.maxretention);
                replaces[(Anum_pg_subscription_submaxretention - 1) as usize] = true;

                max_retention = opts.maxretention;
            }

            /*
             * Ensure that system configuration parameters are set
             * appropriately to support retain_dead_tuples and
             * max_retention_duration.
             */
            if IsSet(opts.specified_opts, SUBOPT_RETAIN_DEAD_TUPLES as uint32)
                || IsSet(opts.specified_opts, SUBOPT_MAX_RETENTION_DURATION as uint32)
            {
                CheckSubDeadTupleRetention(
                    true,
                    !(*sub).enabled,
                    NOTICE,
                    retain_dead_tuples,
                    retention_active,
                    max_retention > 0,
                );
            }

            if IsSet(opts.specified_opts, SUBOPT_ORIGIN as uint32) {
                values[(Anum_pg_subscription_suborigin - 1) as usize] =
                    CStringGetTextDatum(opts.origin);
                replaces[(Anum_pg_subscription_suborigin - 1) as usize] = true;

                /*
                 * Check if changes from different origins may be received
                 * from the publisher when the origin is changed to ANY
                 * and retain_dead_tuples is enabled. Use |= so that we
                 * don't clear the flag already set when
                 * retain_dead_tuples was changed in the same command.
                 */
                check_pub_rdt |= retain_dead_tuples
                    && pg_strcasecmp(opts.origin, LOGICALREP_ORIGIN_ANY.as_ptr()) == 0;

                origin = opts.origin;
            }

            if IsSet(opts.specified_opts, SUBOPT_WAL_RECEIVER_TIMEOUT as uint32) {
                values[(Anum_pg_subscription_subwalrcvtimeout - 1) as usize] =
                    CStringGetTextDatum(opts.wal_receiver_timeout);
                replaces[(Anum_pg_subscription_subwalrcvtimeout - 1) as usize] = true;
            }

            update_tuple = true;
        }

        ALTER_SUBSCRIPTION_ENABLED => {
            Assert!(IsSet(opts.specified_opts, SUBOPT_ENABLED as uint32));

            if (*sub).slotname.is_null() && opts.enabled {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                    errmsg!("cannot enable subscription that does not have a slot name")
                );
            }

            /*
             * Check track_commit_timestamp only when enabling the
             * subscription in case it was disabled after creation. See
             * comments atop CheckSubDeadTupleRetention() for details.
             */
            CheckSubDeadTupleRetention(
                opts.enabled,
                !opts.enabled,
                WARNING,
                (*sub).retaindeadtuples,
                (*sub).retentionactive,
                false,
            );

            values[(Anum_pg_subscription_subenabled - 1) as usize] = BoolGetDatum(opts.enabled);
            replaces[(Anum_pg_subscription_subenabled - 1) as usize] = true;

            if opts.enabled {
                ApplyLauncherWakeupAtCommit();
            }

            update_tuple = true;
        }

        ALTER_SUBSCRIPTION_SERVER => {
            {
                let new_server: *mut ForeignServer;
                /* uninitialized in the C */
                let mut referenced: ObjectAddress = ObjectAddress {
                    classId: 0,
                    objectId: 0,
                    objectSubId: 0,
                };
                let aclresult: AclResult;

                /*
                 * Remove what was there before, either another foreign server
                 * or a connection string.
                 */
                if (*form).subserver != 0 {
                    deleteDependencyRecordsForSpecific(
                        SubscriptionRelationId as Oid,
                        (*form).oid,
                        DEPENDENCY_NORMAL as c_char,
                        ForeignServerRelationId as Oid,
                        (*form).subserver,
                    );
                } else {
                    nulls[(Anum_pg_subscription_subconninfo - 1) as usize] = true;
                    replaces[(Anum_pg_subscription_subconninfo - 1) as usize] = true;
                }

                /*
                 * Check that the subscription owner has USAGE privileges on
                 * the server.
                 */
                new_server = GetForeignServerByName((*stmt).servername, false);
                aclresult = object_aclcheck(
                    ForeignServerRelationId as Oid,
                    (*new_server).serverid,
                    (*form).subowner,
                    ACL_USAGE as AclMode,
                );
                if aclresult != ACLCHECK_OK {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                        errmsg!(
                            "subscription owner \"%s\" does not have permission on foreign server \"%s\"",
                            GetUserNameFromId((*form).subowner, false),
                            (*new_server).servername
                        )
                    );
                }

                /* check user mapping */
                GetUserMappingExtended((*form).subowner, (*new_server).serverid, WARNING);

                new_conninfo = ForeignServerConnectionString((*form).subowner, new_server);

                /* Load the library providing us libpq calls. */
                load_file(c"libpqwalreceiver".as_ptr(), false);
                /* Check the connection info string. */
                walrcv_check_conninfo(
                    new_conninfo,
                    (*sub).passwordrequired && !(*sub).ownersuperuser,
                );

                values[(Anum_pg_subscription_subserver - 1) as usize] =
                    ObjectIdGetDatum((*new_server).serverid);
                replaces[(Anum_pg_subscription_subserver - 1) as usize] = true;

                ObjectAddressSet(
                    &raw mut referenced,
                    ForeignServerRelationId as Oid,
                    (*new_server).serverid,
                );
                recordDependencyOn(&raw const myself, &raw const referenced, DEPENDENCY_NORMAL);

                update_tuple = true;
            }

            /*
             * Since the remote server configuration might have changed,
             * perform a check to ensure it permits enabling
             * retain_dead_tuples.
             */
            check_pub_rdt = (*sub).retaindeadtuples;
        }

        ALTER_SUBSCRIPTION_CONNECTION => {
            /* remove reference to foreign server and dependencies, if present */
            if (*form).subserver != 0 {
                deleteDependencyRecordsForSpecific(
                    SubscriptionRelationId as Oid,
                    (*form).oid,
                    DEPENDENCY_NORMAL as c_char,
                    ForeignServerRelationId as Oid,
                    (*form).subserver,
                );

                values[(Anum_pg_subscription_subserver - 1) as usize] =
                    ObjectIdGetDatum(InvalidOid);
                replaces[(Anum_pg_subscription_subserver - 1) as usize] = true;
            }

            new_conninfo = (*stmt).conninfo;

            /* Load the library providing us libpq calls. */
            load_file(c"libpqwalreceiver".as_ptr(), false);
            /* Check the connection info string. */
            walrcv_check_conninfo(
                new_conninfo,
                (*sub).passwordrequired && !(*sub).ownersuperuser,
            );

            values[(Anum_pg_subscription_subconninfo - 1) as usize] =
                CStringGetTextDatum((*stmt).conninfo);
            replaces[(Anum_pg_subscription_subconninfo - 1) as usize] = true;
            update_tuple = true;

            /*
             * Since the remote server configuration might have changed,
             * perform a check to ensure it permits enabling
             * retain_dead_tuples.
             */
            check_pub_rdt = (*sub).retaindeadtuples;
        }

        ALTER_SUBSCRIPTION_SET_PUBLICATION => {
            values[(Anum_pg_subscription_subpublications - 1) as usize] =
                publicationListToArray((*stmt).publication);
            replaces[(Anum_pg_subscription_subpublications - 1) as usize] = true;

            update_tuple = true;

            /* Refresh if user asked us to. */
            if opts.refresh {
                if !(*sub).enabled {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                        errmsg!(
                            "ALTER SUBSCRIPTION with refresh is not allowed for disabled subscriptions"
                        ),
                        errhint!(
                            "Use ALTER SUBSCRIPTION ... SET PUBLICATION ... WITH (refresh = false)."
                        )
                    );
                }

                /*
                 * See ALTER_SUBSCRIPTION_REFRESH_PUBLICATION for details
                 * why this is not allowed.
                 */
                if (*sub).twophasestate == LOGICALREP_TWOPHASE_STATE_ENABLED as c_char
                    && opts.copy_data
                {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                        errmsg!(
                            "ALTER SUBSCRIPTION with refresh and copy_data is not allowed when two_phase is enabled"
                        ),
                        errhint!(
                            "Use ALTER SUBSCRIPTION ... SET PUBLICATION with refresh = false, or with copy_data = false, or use DROP/CREATE SUBSCRIPTION."
                        )
                    );
                }

                PreventInTransactionBlock(isTopLevel, c"ALTER SUBSCRIPTION with refresh".as_ptr());

                /* Make sure refresh sees the new list of publications. */
                (*sub).publications = (*stmt).publication;

                AlterSubscription_refresh(sub, opts.copy_data, (*stmt).publication, orig_conninfo);
            }
        }

        ALTER_SUBSCRIPTION_ADD_PUBLICATION | ALTER_SUBSCRIPTION_DROP_PUBLICATION => {
            let publist: *mut List;
            let isadd: bool = (*stmt).kind == ALTER_SUBSCRIPTION_ADD_PUBLICATION;

            publist = merge_publications(
                (*sub).publications,
                (*stmt).publication,
                isadd,
                (*stmt).subname,
            );
            values[(Anum_pg_subscription_subpublications - 1) as usize] =
                publicationListToArray(publist);
            replaces[(Anum_pg_subscription_subpublications - 1) as usize] = true;

            update_tuple = true;

            /* Refresh if user asked us to. */
            if opts.refresh {
                /* We only need to validate user specified publications. */
                let validate_publications: *mut List = if isadd {
                    (*stmt).publication
                } else {
                    null_mut()
                };

                if !(*sub).enabled {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                        errmsg!(
                            "ALTER SUBSCRIPTION with refresh is not allowed for disabled subscriptions"
                        ),
                        /* translator: %s is an SQL ALTER command */
                        errhint!(
                            "Use %s instead.",
                            if isadd {
                                c"ALTER SUBSCRIPTION ... ADD PUBLICATION ... WITH (refresh = false)"
                            } else {
                                c"ALTER SUBSCRIPTION ... DROP PUBLICATION ... WITH (refresh = false)"
                            }
                        )
                    );
                }

                /*
                 * See ALTER_SUBSCRIPTION_REFRESH_PUBLICATION for details
                 * why this is not allowed.
                 */
                if (*sub).twophasestate == LOGICALREP_TWOPHASE_STATE_ENABLED as c_char
                    && opts.copy_data
                {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                        errmsg!(
                            "ALTER SUBSCRIPTION with refresh and copy_data is not allowed when two_phase is enabled"
                        ),
                        /* translator: %s is an SQL ALTER command */
                        errhint!(
                            "Use %s with refresh = false, or with copy_data = false, or use DROP/CREATE SUBSCRIPTION.",
                            if isadd {
                                c"ALTER SUBSCRIPTION ... ADD PUBLICATION"
                            } else {
                                c"ALTER SUBSCRIPTION ... DROP PUBLICATION"
                            }
                        )
                    );
                }

                PreventInTransactionBlock(isTopLevel, c"ALTER SUBSCRIPTION with refresh".as_ptr());

                /* Refresh the new list of publications. */
                (*sub).publications = publist;

                AlterSubscription_refresh(
                    sub,
                    opts.copy_data,
                    validate_publications,
                    orig_conninfo,
                );
            }
        }

        ALTER_SUBSCRIPTION_REFRESH_PUBLICATION => {
            if !(*sub).enabled {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                    errmsg!(
                        "%s is not allowed for disabled subscriptions",
                        c"ALTER SUBSCRIPTION ... REFRESH PUBLICATION"
                    )
                );
            }

            /*
             * The subscription option "two_phase" requires that
             * replication has passed the initial table synchronization
             * phase before the two_phase becomes properly enabled.
             *
             * But, having reached this two-phase commit "enabled" state
             * we must not allow any subsequent table initialization to
             * occur. So the ALTER SUBSCRIPTION ... REFRESH PUBLICATION is
             * disallowed when the user had requested two_phase = on mode.
             *
             * The exception to this restriction is when copy_data =
             * false, because when copy_data is false the tablesync will
             * start already in READY state and will exit directly without
             * doing anything.
             *
             * For more details see comments atop worker.c.
             */
            if (*sub).twophasestate == LOGICALREP_TWOPHASE_STATE_ENABLED as c_char && opts.copy_data
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!(
                        "ALTER SUBSCRIPTION ... REFRESH PUBLICATION with copy_data is not allowed when two_phase is enabled"
                    ),
                    errhint!(
                        "Use ALTER SUBSCRIPTION ... REFRESH PUBLICATION with copy_data = false, or use DROP/CREATE SUBSCRIPTION."
                    )
                );
            }

            PreventInTransactionBlock(
                isTopLevel,
                c"ALTER SUBSCRIPTION ... REFRESH PUBLICATION".as_ptr(),
            );

            AlterSubscription_refresh(sub, opts.copy_data, null_mut(), orig_conninfo);
        }

        ALTER_SUBSCRIPTION_REFRESH_SEQUENCES => {
            if !(*sub).enabled {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                    errmsg!(
                        "%s is not allowed for disabled subscriptions",
                        c"ALTER SUBSCRIPTION ... REFRESH SEQUENCES"
                    )
                );
            }

            AlterSubscription_refresh_seq(sub, orig_conninfo);
        }

        ALTER_SUBSCRIPTION_SKIP => {
            /* ALTER SUBSCRIPTION ... SKIP supports only LSN option */
            Assert!(IsSet(opts.specified_opts, SUBOPT_LSN as uint32));

            /*
             * If the user sets subskiplsn, we do a sanity check to make
             * sure that the specified LSN is a probable value.
             */
            if XLogRecPtrIsValid(opts.lsn) {
                let originid: ReplOriginId;
                /* uninitialized in the C */
                let mut originname: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];
                let remote_lsn: XLogRecPtr;

                ReplicationOriginNameForLogicalRep(
                    subid,
                    InvalidOid,
                    originname.as_mut_ptr(),
                    size_of::<[c_char; NAMEDATALEN as usize]>() as Size,
                );
                originid = replorigin_by_name(originname.as_ptr(), false);
                remote_lsn = replorigin_get_progress(originid, false);

                /* Check the given LSN is at least a future LSN */
                if XLogRecPtrIsValid(remote_lsn) && opts.lsn < remote_lsn {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                        errmsg!(
                            "skip WAL location (LSN %X/%08X) must be greater than origin LSN %X/%08X",
                            /* LSN_FORMAT_ARGS(opts.lsn) */
                            (opts.lsn >> 32) as uint32,
                            opts.lsn as uint32,
                            /* LSN_FORMAT_ARGS(remote_lsn) */
                            (remote_lsn >> 32) as uint32,
                            remote_lsn as uint32
                        )
                    );
                }
            }

            values[(Anum_pg_subscription_subskiplsn - 1) as usize] = LSNGetDatum(opts.lsn);
            replaces[(Anum_pg_subscription_subskiplsn - 1) as usize] = true;

            update_tuple = true;
        }

        _ => {
            elog!(
                ERROR,
                "unrecognized ALTER SUBSCRIPTION kind %d",
                (*stmt).kind as c_int
            );
        }
    }

    /* Update the catalog if needed. */
    if update_tuple {
        tup = heap_modify_tuple(
            tup,
            RelationGetDescr(rel),
            values.as_ptr(),
            nulls.as_ptr(),
            replaces.as_ptr(),
        );

        CatalogTupleUpdate(rel, &raw mut (*tup).t_self, tup);

        heap_freetuple(tup);
    }

    /*
     * Try to acquire the connection necessary either for modifying the slot
     * or for checking if the remote server permits enabling
     * retain_dead_tuples.
     *
     * This has to be at the end because otherwise if there is an error while
     * doing the database operations we won't be able to rollback altered
     * slot.
     */
    if update_failover || update_two_phase || check_pub_rdt {
        let must_use_password: bool;
        /* uninitialized in the C */
        let mut err: *mut c_char = null_mut();
        let wrconn: *mut WalReceiverConn;

        Assert!(!new_conninfo.is_null() || !orig_conninfo.is_null());

        /* Load the library providing us libpq calls. */
        load_file(c"libpqwalreceiver".as_ptr(), false);

        /*
         * Try to connect to the publisher, using the new connection string if
         * available.
         */
        must_use_password = (*sub).passwordrequired && !(*sub).ownersuperuser;
        wrconn = walrcv_connect(
            if !new_conninfo.is_null() {
                new_conninfo
            } else {
                orig_conninfo
            },
            true,
            true,
            must_use_password,
            (*sub).name,
            &raw mut err,
        );
        if wrconn.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_CONNECTION_FAILURE),
                errmsg!(
                    "subscription \"%s\" could not connect to the publisher: %s",
                    (*sub).name,
                    err
                )
            );
        }

        let mut pg_try = PG_TRY(|| {
            if retain_dead_tuples {
                CheckPubDeadTupleRetention(wrconn);
            }

            check_publications_origin_tables(
                wrconn,
                (*sub).publications,
                false,
                retain_dead_tuples,
                origin,
                null_mut(),
                0,
                (*sub).name,
            );

            if update_failover || update_two_phase {
                walrcv_alter_slot(
                    wrconn,
                    (*sub).slotname,
                    if update_failover {
                        &raw const opts.failover
                    } else {
                        null()
                    },
                    if update_two_phase {
                        &raw const opts.twophase
                    } else {
                        null()
                    },
                );
            }
        });
        PG_FINALLY(&mut pg_try);
        {
            walrcv_disconnect(wrconn);
        }
        PG_END_TRY(pg_try);
    }

    table_close(rel, RowExclusiveLock);

    InvokeObjectPostAlterHook(SubscriptionRelationId as Oid, subid, 0);

    /* Wake up related replication workers to handle this change quickly. */
    LogicalRepWorkersWakeupAtCommit(subid);

    myself
}

/*
 * Construct conninfo from a subscription's server. Like libpqrcv_connect(),
 * if an error occurs, set *err to the error message and return NULL.
 *
 * However, failures in ForeignServerConnectionString() may ereport(ERROR),
 * and (also like libpqrcv_connect) it's not worth adding the machinery to
 * pass all of those back to the caller just to cover this one case.
 */
unsafe fn construct_subserver_conninfo(
    subserver: Oid,
    subowner: Oid,
    err: *mut *mut c_char,
) -> *mut c_char {
    let aclresult: AclResult;
    let server: *mut ForeignServer;

    *err = null_mut();

    server = GetForeignServer(subserver);

    aclresult = object_aclcheck(
        ForeignServerRelationId as Oid,
        subserver,
        subowner,
        ACL_USAGE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        /*
         * Unable to generate connection string because permissions on the
         * foreign server have been removed. Follow the same logic as an
         * unusable subconninfo (which will result in an ERROR later unless
         * slot_name = NONE).
         */
        *err = psprintf!(
            _("subscription owner \"%s\" does not have permission on foreign server \"%s\""),
            GetUserNameFromId(subowner, false),
            (*server).servername
        );
        return null_mut();
    }

    ForeignServerConnectionString(subowner, server)
}

/*
 * Drop a subscription
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DropSubscription(stmt: *mut DropSubscriptionStmt, isTopLevel: bool) {
    pg_func!(DropSubscription);

    let rel: Relation;
    /* uninitialized in the C */
    let mut myself: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let tup: HeapTuple;
    let subid: Oid;
    let subowner: Oid;
    let subserver: Oid;
    let mut subconninfo: *mut c_char = null_mut();
    let mut datum: Datum;
    /* uninitialized in the C */
    let mut isnull: bool = false;
    let subname: *mut c_char;
    #[allow(unused_assignments)] /* the C's initializer, never read */
    let mut conninfo: *mut c_char = null_mut();
    let slotname: *mut c_char;
    let subworkers: *mut List;
    let mut lc: *mut ListCell;
    /* uninitialized in the C */
    let mut originname: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];
    let mut err: *mut c_char = null_mut();
    let mut wrconn: *mut WalReceiverConn = null_mut();
    let form: Form_pg_subscription;
    let rstates: *mut List;
    let must_use_password: bool;

    /*
     * The launcher may concurrently start a new worker for this subscription.
     * During initialization, the worker checks for subscription validity and
     * exits if the subscription has already been dropped. See
     * InitializeLogRepWorker.
     */
    rel = table_open(SubscriptionRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCache2(
        SUBSCRIPTIONNAME,
        ObjectIdGetDatum(MyDatabaseId),
        CStringGetDatum((*stmt).subname),
    );

    if !HeapTupleIsValid(tup) {
        table_close(rel, NoLock);

        if !(*stmt).missing_ok {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!("subscription \"%s\" does not exist", (*stmt).subname)
            );
        } else {
            ereport!(
                NOTICE,
                errmsg!(
                    "subscription \"%s\" does not exist, skipping",
                    (*stmt).subname
                )
            );
        }

        return;
    }

    datum = SysCacheGetAttr(
        SUBSCRIPTIONOID,
        tup,
        Anum_pg_subscription_subconninfo as AttrNumber,
        &raw mut isnull,
    );
    if !isnull {
        subconninfo = TextDatumGetCString(datum);
    }

    form = GETSTRUCT(tup) as Form_pg_subscription;
    subid = (*form).oid;
    subowner = (*form).subowner;
    subserver = (*form).subserver;
    must_use_password = !superuser_arg(subowner) && (*form).subpasswordrequired;

    /* must be owner */
    if !object_ownercheck(SubscriptionRelationId as Oid, subid, GetUserId()) {
        aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_SUBSCRIPTION, (*stmt).subname);
    }

    /* DROP hook for the subscription being removed */
    InvokeObjectDropHook(SubscriptionRelationId as Oid, subid, 0);

    /*
     * Lock the subscription so nobody else can do anything with it (including
     * the replication workers).
     */
    LockSharedObject(SubscriptionRelationId as Oid, subid, 0, AccessExclusiveLock);

    /* Get subname */
    datum = SysCacheGetAttrNotNull(
        SUBSCRIPTIONOID,
        tup,
        Anum_pg_subscription_subname as AttrNumber,
    );
    subname = pstrdup(NameStr(DatumGetName(datum)));

    /* Get slotname */
    datum = SysCacheGetAttr(
        SUBSCRIPTIONOID,
        tup,
        Anum_pg_subscription_subslotname as AttrNumber,
        &raw mut isnull,
    );
    if !isnull {
        slotname = pstrdup(NameStr(DatumGetName(datum)));
    } else {
        slotname = null_mut();
    }

    /*
     * Since dropping a replication slot is not transactional, the replication
     * slot stays dropped even if the transaction rolls back.  So we cannot
     * run DROP SUBSCRIPTION inside a transaction block if dropping the
     * replication slot.  Also, in this case, we report a message for dropping
     * the subscription to the cumulative stats system.
     *
     * XXX The command name should really be something like "DROP SUBSCRIPTION
     * of a subscription that is associated with a replication slot", but we
     * don't have the proper facilities for that.
     */
    if !slotname.is_null() {
        PreventInTransactionBlock(isTopLevel, c"DROP SUBSCRIPTION".as_ptr());
    }

    ObjectAddressSet(&raw mut myself, SubscriptionRelationId as Oid, subid);
    EventTriggerSQLDropAddObject(&raw const myself, true, true);

    /* Remove the tuple from catalog. */
    CatalogTupleDelete(rel, &raw mut (*tup).t_self);

    ReleaseSysCache(tup);

    /*
     * Stop all the subscription workers immediately.
     *
     * This is necessary if we are dropping the replication slot, so that the
     * slot becomes accessible.
     *
     * It is also necessary if the subscription is disabled and was disabled
     * in the same transaction.  Then the workers haven't seen the disabling
     * yet and will still be running, leading to hangs later when we want to
     * drop the replication origin.  If the subscription was disabled before
     * this transaction, then there shouldn't be any workers left, so this
     * won't make a difference.
     *
     * New workers won't be started because we hold an exclusive lock on the
     * subscription till the end of the transaction.
     */
    subworkers = logicalrep_workers_find(subid, false, true);
    foreach!(lc, subworkers, {
        let w: *mut LogicalRepWorker = *lfirst(lc) as *mut LogicalRepWorker;

        logicalrep_worker_stop((*w).type_, (*w).subid, (*w).relid);
    });
    list_free(subworkers);

    /*
     * Remove the no-longer-useful entry in the launcher's table of apply
     * worker start times.
     *
     * If this transaction rolls back, the launcher might restart a failed
     * apply worker before wal_retrieve_retry_interval milliseconds have
     * elapsed, but that's pretty harmless.
     */
    ApplyLauncherForgetWorkerStartTime(subid);

    /*
     * Cleanup of tablesync replication origins.
     *
     * Any READY-state relations would already have dealt with clean-ups.
     *
     * Note that the state can't change because we have already stopped both
     * the apply and tablesync workers and they can't restart because of
     * exclusive lock on the subscription.
     */
    rstates = GetSubscriptionRelations(subid, true, false, true);
    foreach!(lc, rstates, {
        let rstate: *mut SubscriptionRelState = *lfirst(lc) as *mut SubscriptionRelState;
        let relid: Oid = (*rstate).relid;

        /* Only cleanup resources of tablesync workers */
        if !OidIsValid(relid) {
            continue;
        }

        /*
         * Drop the tablesync's origin tracking if exists.
         *
         * It is possible that the origin is not yet created for tablesync
         * worker so passing missing_ok = true. This can happen for the states
         * before SUBREL_STATE_DATASYNC.
         */
        ReplicationOriginNameForLogicalRep(
            subid,
            relid,
            originname.as_mut_ptr(),
            size_of::<[c_char; NAMEDATALEN as usize]>() as Size,
        );
        replorigin_drop_by_name(originname.as_ptr(), true, false);
    });

    /* Clean up dependencies */
    deleteDependencyRecordsFor(SubscriptionRelationId as Oid, subid, false);
    deleteSharedDependencyRecordsFor(SubscriptionRelationId as Oid, subid, 0);

    /* Remove any associated relation synchronization states. */
    RemoveSubscriptionRel(subid, InvalidOid);

    /* Remove the origin tracking if exists. */
    ReplicationOriginNameForLogicalRep(
        subid,
        InvalidOid,
        originname.as_mut_ptr(),
        size_of::<[c_char; NAMEDATALEN as usize]>() as Size,
    );
    replorigin_drop_by_name(originname.as_ptr(), true, false);

    /*
     * Tell the cumulative stats system that the subscription is getting
     * dropped.
     */
    pgstat_drop_subscription(subid);

    /*
     * If there is no slot associated with the subscription, we can finish
     * here.
     */
    if slotname.is_null() && rstates == NIL {
        table_close(rel, NoLock);
        return;
    }

    /*
     * Try to acquire the connection necessary for dropping slots.
     *
     * Note: If the slotname is NONE/NULL then we allow the command to finish
     * and users need to manually cleanup the apply and tablesync worker slots
     * later.
     *
     * This has to be at the end because otherwise if there is an error while
     * doing the database operations we won't be able to rollback dropped
     * slot.
     */
    load_file(c"libpqwalreceiver".as_ptr(), false);

    if OidIsValid(subserver) {
        conninfo = construct_subserver_conninfo(subserver, subowner, &raw mut err);
    } else {
        conninfo = subconninfo;
    }

    if !conninfo.is_null() {
        wrconn = walrcv_connect(
            conninfo,
            true,
            true,
            must_use_password,
            subname,
            &raw mut err,
        );
    }

    if wrconn.is_null() {
        if slotname.is_null() {
            /* be tidy */
            list_free(rstates);
            table_close(rel, NoLock);
            return;
        } else {
            ReportSlotConnectionError(rstates, subid, slotname, err);
        }
    }

    let mut pg_try = PG_TRY(|| {
        foreach!(lc, rstates, {
            let rstate: *mut SubscriptionRelState = *lfirst(lc) as *mut SubscriptionRelState;
            let relid: Oid = (*rstate).relid;

            /* Only cleanup resources of tablesync workers */
            if !OidIsValid(relid) {
                continue;
            }

            /*
             * Drop the tablesync slots associated with removed tables.
             *
             * For SYNCDONE/READY states, the tablesync slot is known to have
             * already been dropped by the tablesync worker.
             *
             * For other states, there is no certainty, maybe the slot does
             * not exist yet. Also, if we fail after removing some of the
             * slots, next time, it will again try to drop already dropped
             * slots and fail. For these reasons, we allow missing_ok = true
             * for the drop.
             */
            if (*rstate).state != SUBREL_STATE_SYNCDONE as c_char {
                let mut syncslotname: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];

                ReplicationSlotNameForTablesync(
                    subid,
                    relid,
                    syncslotname.as_mut_ptr(),
                    size_of::<[c_char; NAMEDATALEN as usize]>() as Size,
                );
                ReplicationSlotDropAtPubNode(wrconn, syncslotname.as_mut_ptr(), true);
            }
        });

        list_free(rstates);

        /*
         * If there is a slot associated with the subscription, then drop the
         * replication slot at the publisher.
         */
        if !slotname.is_null() {
            ReplicationSlotDropAtPubNode(wrconn, slotname, false);
        }
    });
    PG_FINALLY(&mut pg_try);
    {
        walrcv_disconnect(wrconn);
    }
    PG_END_TRY(pg_try);

    table_close(rel, NoLock);
}

/*
 * Drop the replication slot at the publisher node using the replication
 * connection.
 *
 * missing_ok - if true then only issue a LOG message if the slot doesn't
 * exist.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReplicationSlotDropAtPubNode(
    wrconn: *mut WalReceiverConn,
    slotname: *mut c_char,
    missing_ok: bool,
) {
    pg_func!(ReplicationSlotDropAtPubNode);

    let mut cmd = MaybeUninit::<StringInfoData>::uninit();

    Assert!(!wrconn.is_null());

    load_file(c"libpqwalreceiver".as_ptr(), false);

    initStringInfo(cmd.as_mut_ptr());
    appendStringInfoString(cmd.as_mut_ptr(), c"DROP_REPLICATION_SLOT ".as_ptr());
    appendQuotedIdentifier(cmd.as_mut_ptr(), slotname);
    appendStringInfoString(cmd.as_mut_ptr(), c" WAIT".as_ptr());

    let mut pg_try = PG_TRY(|| {
        let res: *mut WalRcvExecResult;

        res = walrcv_exec(wrconn, (*cmd.as_ptr()).data, 0, null());

        if (*res).status == WALRCV_OK_COMMAND {
            /* NOTICE. Success. */
            ereport!(
                NOTICE,
                errmsg!("dropped replication slot \"%s\" on publisher", slotname)
            );
        } else if (*res).status == WALRCV_ERROR
            && missing_ok
            && (*res).sqlstate == ERRCODE_UNDEFINED_OBJECT
        {
            /* LOG. Error, but missing_ok = true. */
            ereport!(
                LOG,
                errmsg!(
                    "could not drop replication slot \"%s\" on publisher: %s",
                    slotname,
                    (*res).err
                )
            );
        } else {
            /* ERROR. */
            ereport!(
                ERROR,
                errcode(ERRCODE_CONNECTION_FAILURE),
                errmsg!(
                    "could not drop replication slot \"%s\" on publisher: %s",
                    slotname,
                    (*res).err
                )
            );
        }

        walrcv_clear_result(res);
    });
    PG_FINALLY(&mut pg_try);
    {
        pfree((*cmd.as_ptr()).data as *mut c_void);
    }
    PG_END_TRY(pg_try);
}

/*
 * Internal workhorse for changing a subscription owner
 */
unsafe fn AlterSubscriptionOwner_internal(rel: Relation, tup: HeapTuple, newOwnerId: Oid) {
    pg_func!(AlterSubscriptionOwner_internal);

    let form: Form_pg_subscription;
    let aclresult: AclResult;

    form = GETSTRUCT(tup) as Form_pg_subscription;

    /* Must only alter subscriptions belonging to the current database. */
    Assert!((*form).subdbid == MyDatabaseId);

    if (*form).subowner == newOwnerId {
        return;
    }

    if !object_ownercheck(SubscriptionRelationId as Oid, (*form).oid, GetUserId()) {
        aclcheck_error(
            ACLCHECK_NOT_OWNER,
            OBJECT_SUBSCRIPTION,
            NameStr(&raw const (*form).subname),
        );
    }

    /*
     * Don't allow non-superuser modification of a subscription with
     * password_required=false.
     */
    if !(*form).subpasswordrequired && !superuser() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("password_required=false is superuser-only"),
            errhint!(
                "Subscriptions with the password_required option set to false may only be created or modified by the superuser."
            )
        );
    }

    /* Must be able to become new owner */
    check_can_set_role(GetUserId(), newOwnerId);

    /*
     * current owner must have CREATE on database
     *
     * This is consistent with how ALTER SCHEMA ... OWNER TO works, but some
     * other object types behave differently (e.g. you can't give a table to a
     * user who lacks CREATE privileges on a schema).
     */
    aclresult = object_aclcheck(
        DatabaseRelationId as Oid,
        MyDatabaseId,
        GetUserId(),
        ACL_CREATE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_DATABASE, get_database_name(MyDatabaseId));
    }

    /*
     * The privileges will be checked before the connection is actually used,
     * so it does not need to be done here. Avoid unnecessary risk of errors
     * here, which could interfere with restore.
     *
     * However, it is convenient to check if a user mapping exists, and raise
     * a WARNING if not.
     */
    if OidIsValid((*form).subserver) {
        GetUserMappingExtended(newOwnerId, (*form).subserver, WARNING);
    }

    (*form).subowner = newOwnerId;
    CatalogTupleUpdate(rel, &raw mut (*tup).t_self, tup);

    /* Update owner dependency reference */
    changeDependencyOnOwner(SubscriptionRelationId as Oid, (*form).oid, newOwnerId);

    InvokeObjectPostAlterHook(SubscriptionRelationId as Oid, (*form).oid, 0);

    /* Wake up related background processes to handle this change quickly. */
    ApplyLauncherWakeupAtCommit();
    LogicalRepWorkersWakeupAtCommit((*form).oid);
}

/*
 * Change subscription owner -- by name
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterSubscriptionOwner(
    name: *const c_char,
    newOwnerId: Oid,
) -> ObjectAddress {
    pg_func!(AlterSubscriptionOwner);

    let subid: Oid;
    let tup: HeapTuple;
    let rel: Relation;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let form: Form_pg_subscription;

    rel = table_open(SubscriptionRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCacheCopy2(
        SUBSCRIPTIONNAME,
        ObjectIdGetDatum(MyDatabaseId),
        CStringGetDatum(name),
    );

    if !HeapTupleIsValid(tup) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("subscription \"%s\" does not exist", name)
        );
    }

    form = GETSTRUCT(tup) as Form_pg_subscription;
    subid = (*form).oid;

    AlterSubscriptionOwner_internal(rel, tup, newOwnerId);

    ObjectAddressSet(&raw mut address, SubscriptionRelationId as Oid, subid);

    heap_freetuple(tup);

    table_close(rel, RowExclusiveLock);

    address
}

/*
 * Change subscription owner -- by OID
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterSubscriptionOwner_oid(subid: Oid, newOwnerId: Oid) {
    pg_func!(AlterSubscriptionOwner_oid);

    let tup: HeapTuple;
    let rel: Relation;
    let form: Form_pg_subscription;

    rel = table_open(SubscriptionRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCacheCopy1(SUBSCRIPTIONOID, ObjectIdGetDatum(subid));

    if !HeapTupleIsValid(tup) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("subscription with OID %u does not exist", subid)
        );
    }

    form = GETSTRUCT(tup) as Form_pg_subscription;

    /*
     * Don't process subscriptions belonging to other databases. While
     * pg_subscription is a shared catalog, subscriptions refer to db-local
     * objects which exist only in the database identified by subdbid.
     */
    if (*form).subdbid == MyDatabaseId {
        AlterSubscriptionOwner_internal(rel, tup, newOwnerId);
    }

    heap_freetuple(tup);

    table_close(rel, RowExclusiveLock);
}

/*
 * Check and log a warning if the publisher has subscribed to the same table,
 * its partition ancestors (if it's a partition), or its partition children (if
 * it's a partitioned table), from some other publishers. This check is
 * required in the following scenarios:
 *
 * 1) For CREATE SUBSCRIPTION and ALTER SUBSCRIPTION ... REFRESH PUBLICATION
 *    statements with "copy_data = true" and "origin = none":
 *    - Warn the user that data with an origin might have been copied.
 *    - This check is skipped for tables already added, as incremental sync via
 *      WAL allows origin tracking. The list of such tables is in
 *      subrel_local_oids.
 *
 * 2) For CREATE SUBSCRIPTION and ALTER SUBSCRIPTION ... REFRESH PUBLICATION
 *    statements with "retain_dead_tuples = true" and "origin = any", and for
 *    ALTER SUBSCRIPTION statements that modify retain_dead_tuples or origin,
 *    or when the publisher's status changes (e.g., due to a connection string
 *    update):
 *    - Warn the user that only conflict detection info for local changes on
 *      the publisher is retained. Data from other origins may lack sufficient
 *      details for reliable conflict detection.
 *    - See comments atop worker.c for more details.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn check_publications_origin_tables(
    wrconn: *mut WalReceiverConn,
    publications: *mut List,
    copydata: bool,
    retain_dead_tuples: bool,
    origin: *mut c_char,
    subrel_local_oids: *mut Oid,
    subrel_count: c_int,
    subname: *mut c_char,
) {
    pg_func!(check_publications_origin_tables);

    let res: *mut WalRcvExecResult;
    let mut cmd = MaybeUninit::<StringInfoData>::uninit();
    let slot: *mut TupleTableSlot;
    let tableRow: [Oid; 1] = [TEXTOID as Oid];
    let mut publist: *mut List = NIL;
    let mut i: c_int;
    let check_rdt: bool;
    let check_table_sync: bool;
    let origin_none: bool =
        !origin.is_null() && pg_strcasecmp(origin, LOGICALREP_ORIGIN_NONE.as_ptr()) == 0;

    /*
     * Enable retain_dead_tuples checks only when origin is set to 'any',
     * since with origin='none' only local changes are replicated to the
     * subscriber.
     */
    check_rdt = retain_dead_tuples && !origin_none;

    /*
     * Enable table synchronization checks only when origin is 'none', to
     * ensure that data from other origins is not inadvertently copied.
     */
    check_table_sync = copydata && origin_none;

    /* retain_dead_tuples and table sync checks occur separately */
    Assert!(!(check_rdt && check_table_sync));

    /* Return if no checks are required */
    if !check_rdt && !check_table_sync {
        return;
    }

    initStringInfo(cmd.as_mut_ptr());
    appendStringInfoString(
        cmd.as_mut_ptr(),
        c"SELECT DISTINCT P.pubname AS pubname\n\
FROM pg_publication P,\n\
\x20    LATERAL pg_get_publication_tables(P.pubname) GPT\n\
\x20    JOIN pg_subscription_rel PS ON (GPT.relid = PS.srrelid OR\
\x20    GPT.relid IN (SELECT relid FROM pg_partition_ancestors(PS.srrelid) UNION\
\x20                  SELECT relid FROM pg_partition_tree(PS.srrelid))),\n\
\x20    pg_class C JOIN pg_namespace N ON (N.oid = C.relnamespace)\n\
WHERE C.oid = GPT.relid AND P.pubname IN ("
            .as_ptr(),
    );
    GetPublicationsStr(publications, cmd.as_mut_ptr(), true);
    appendStringInfoString(cmd.as_mut_ptr(), c")\n".as_ptr());

    /*
     * In case of ALTER SUBSCRIPTION ... REFRESH PUBLICATION,
     * subrel_local_oids contains the list of relation oids that are already
     * present on the subscriber. This check should be skipped for these
     * tables if checking for table sync scenario. However, when handling the
     * retain_dead_tuples scenario, ensure all tables are checked, as some
     * existing tables may now include changes from other origins due to newly
     * created subscriptions on the publisher.
     */
    if check_table_sync {
        i = 0;
        while i < subrel_count {
            let relid: Oid = *subrel_local_oids.add(i as usize);
            let schemaname: *mut c_char;
            let tablename: *mut c_char;
            let schemaname_lit: *mut c_char;
            let tablename_lit: *mut c_char;

            /* The table may have been dropped concurrently; skip if gone. */
            tablename = get_rel_name(relid);
            if tablename.is_null() {
                i += 1;
                continue;
            }

            schemaname = get_namespace_name(get_rel_namespace(relid));
            if schemaname.is_null() {
                i += 1;
                continue;
            }

            schemaname_lit = quote_literal_cstr(schemaname);
            tablename_lit = quote_literal_cstr(tablename);

            appendStringInfo!(
                cmd.as_mut_ptr(),
                "AND NOT (N.nspname = %s AND C.relname = %s)\n",
                schemaname_lit,
                tablename_lit
            );

            pfree(schemaname_lit as *mut c_void);
            pfree(tablename_lit as *mut c_void);
            i += 1;
        }
    }

    res = walrcv_exec(wrconn, (*cmd.as_ptr()).data, 1, tableRow.as_ptr());
    pfree((*cmd.as_ptr()).data as *mut c_void);

    if (*res).status != WALRCV_OK_TUPLES {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONNECTION_FAILURE),
            errmsg!(
                "could not receive list of replicated tables from the publisher: %s",
                (*res).err
            )
        );
    }

    /* Process publications. */
    slot = MakeSingleTupleTableSlot((*res).tupledesc, &raw const TTSOpsMinimalTuple);
    while tuplestore_gettupleslot((*res).tuplestore, true, false, slot) {
        let pubname: *mut c_char;
        /* uninitialized in the C */
        let mut isnull: bool = false;

        pubname = TextDatumGetCString(slot_getattr(slot, 1, &raw mut isnull));
        Assert!(!isnull);

        ExecClearTuple(slot);
        publist = list_append_unique(publist, makeString(pubname) as *mut c_void);
    }

    /*
     * Log a warning if the publisher has subscribed to the same table from
     * some other publisher. We cannot know the origin of data during the
     * initial sync. Data origins can be found only from the WAL by looking at
     * the origin id.
     *
     * XXX: For simplicity, we don't check whether the table has any data or
     * not. If the table doesn't have any data then we don't need to
     * distinguish between data having origin and data not having origin so we
     * can avoid logging a warning for table sync scenario.
     */
    if !publist.is_null() {
        let mut pubnames = MaybeUninit::<StringInfoData>::uninit();

        /* Prepare the list of publication(s) for warning message. */
        initStringInfo(pubnames.as_mut_ptr());
        GetPublicationsStr(publist, pubnames.as_mut_ptr(), false);

        if check_table_sync {
            ereport!(
                WARNING,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "subscription \"%s\" requested copy_data with origin = NONE but might copy data that had a different origin",
                    subname
                ),
                errdetail_plural!(
                    "The subscription subscribes to a publication (%s) that contains tables that are written to by other subscriptions.",
                    "The subscription subscribes to publications (%s) that contain tables that are written to by other subscriptions.",
                    list_length(publist) as c_ulong,
                    (*pubnames.as_ptr()).data
                ),
                errhint!(
                    "Verify that initial data copied from the publisher tables did not come from other origins."
                )
            );
        } else {
            ereport!(
                WARNING,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "subscription \"%s\" enabled retain_dead_tuples but might not reliably detect conflicts for changes from different origins",
                    subname
                ),
                errdetail_plural!(
                    "The subscription subscribes to a publication (%s) that contains tables that are written to by other subscriptions.",
                    "The subscription subscribes to publications (%s) that contain tables that are written to by other subscriptions.",
                    list_length(publist) as c_ulong,
                    (*pubnames.as_ptr()).data
                ),
                errhint!("Consider using origin = NONE or disabling retain_dead_tuples.")
            );
        }
    }

    ExecDropSingleTupleTableSlot(slot);

    walrcv_clear_result(res);
}

/*
 * This function is similar to check_publications_origin_tables and serves
 * same purpose for sequences.
 */
unsafe fn check_publications_origin_sequences(
    wrconn: *mut WalReceiverConn,
    publications: *mut List,
    copydata: bool,
    origin: *mut c_char,
    subrel_local_oids: *mut Oid,
    subrel_count: c_int,
    subname: *mut c_char,
) {
    pg_func!(check_publications_origin_sequences);

    let res: *mut WalRcvExecResult;
    let mut cmd = MaybeUninit::<StringInfoData>::uninit();
    let slot: *mut TupleTableSlot;
    let tableRow: [Oid; 1] = [TEXTOID as Oid];
    let mut publist: *mut List = NIL;

    /*
     * Enable sequence synchronization checks only when origin is 'none' , to
     * ensure that sequence data from other origins is not inadvertently
     * copied. This check is necessary if the publisher is running PG19 or
     * later, where logical replication sequence synchronization is supported.
     */
    if !copydata
        || pg_strcasecmp(origin, LOGICALREP_ORIGIN_NONE.as_ptr()) != 0
        || walrcv_server_version(wrconn) < 190000
    {
        return;
    }

    initStringInfo(cmd.as_mut_ptr());
    appendStringInfoString(
        cmd.as_mut_ptr(),
        c"SELECT DISTINCT P.pubname AS pubname\n\
FROM pg_publication P,\n\
\x20    LATERAL pg_get_publication_sequences(P.pubname) GPS\n\
\x20    JOIN pg_subscription_rel PS ON (GPS.relid = PS.srrelid),\n\
\x20    pg_class C JOIN pg_namespace N ON (N.oid = C.relnamespace)\n\
WHERE C.oid = GPS.relid AND P.pubname IN ("
            .as_ptr(),
    );

    GetPublicationsStr(publications, cmd.as_mut_ptr(), true);
    appendStringInfoString(cmd.as_mut_ptr(), c")\n".as_ptr());

    /*
     * In case of ALTER SUBSCRIPTION ... REFRESH PUBLICATION,
     * subrel_local_oids contains the list of relations that are already
     * present on the subscriber. This check should be skipped as these will
     * not be re-synced.
     */
    let mut i: c_int = 0;
    while i < subrel_count {
        let relid: Oid = *subrel_local_oids.add(i as usize);
        let schemaname: *mut c_char;
        let seqname: *mut c_char;
        let schemaname_lit: *mut c_char;
        let seqname_lit: *mut c_char;

        /* The sequence may have been dropped concurrently; skip if gone. */
        seqname = get_rel_name(relid);
        if seqname.is_null() {
            i += 1;
            continue;
        }

        schemaname = get_namespace_name(get_rel_namespace(relid));
        if schemaname.is_null() {
            i += 1;
            continue;
        }

        schemaname_lit = quote_literal_cstr(schemaname);
        seqname_lit = quote_literal_cstr(seqname);

        appendStringInfo!(
            cmd.as_mut_ptr(),
            "AND NOT (N.nspname = %s AND C.relname = %s)\n",
            schemaname_lit,
            seqname_lit
        );

        pfree(schemaname_lit as *mut c_void);
        pfree(seqname_lit as *mut c_void);
        i += 1;
    }

    res = walrcv_exec(wrconn, (*cmd.as_ptr()).data, 1, tableRow.as_ptr());
    pfree((*cmd.as_ptr()).data as *mut c_void);

    if (*res).status != WALRCV_OK_TUPLES {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONNECTION_FAILURE),
            errmsg!(
                "could not receive list of replicated sequences from the publisher: %s",
                (*res).err
            )
        );
    }

    /* Process publications. */
    slot = MakeSingleTupleTableSlot((*res).tupledesc, &raw const TTSOpsMinimalTuple);
    while tuplestore_gettupleslot((*res).tuplestore, true, false, slot) {
        let pubname: *mut c_char;
        /* uninitialized in the C */
        let mut isnull: bool = false;

        pubname = TextDatumGetCString(slot_getattr(slot, 1, &raw mut isnull));
        Assert!(!isnull);

        ExecClearTuple(slot);
        publist = list_append_unique(publist, makeString(pubname) as *mut c_void);
    }

    /*
     * Log a warning if the publisher has subscribed to the same sequence from
     * some other publisher. We cannot know the origin of sequences data
     * during the initial sync.
     */
    if !publist.is_null() {
        let mut pubnames = MaybeUninit::<StringInfoData>::uninit();

        /* Prepare the list of publication(s) for warning message. */
        initStringInfo(pubnames.as_mut_ptr());
        GetPublicationsStr(publist, pubnames.as_mut_ptr(), false);

        ereport!(
            WARNING,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "subscription \"%s\" requested origin = NONE but might synchronize sequence values that had a different origin",
                subname
            ),
            errdetail_plural!(
                "The subscription subscribes to a publication (%s) that contains sequences that are synchronized from other subscriptions.",
                "The subscription subscribes to publications (%s) that contain sequences that are synchronized from other subscriptions.",
                list_length(publist) as c_ulong,
                (*pubnames.as_ptr()).data
            ),
            errhint!(
                "Verify that the initial values copied from the publisher sequences did not come from other origins."
            )
        );
    }

    ExecDropSingleTupleTableSlot(slot);

    walrcv_clear_result(res);
}

/*
 * Determine whether the retain_dead_tuples can be enabled based on the
 * publisher's status.
 *
 * This option is disallowed if the publisher is running a version earlier
 * than the PG19, or if the publisher is in recovery (i.e., it is a standby
 * server).
 *
 * This is used both at DDL time (as a convenience, when a connection to the
 * publisher is already being made) and by the apply worker when it connects,
 * which is the authoritative check because the publisher's version and
 * recovery status can change after the DDL command.
 *
 * See comments atop worker.c for a detailed explanation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckPubDeadTupleRetention(wrconn: *mut WalReceiverConn) {
    pg_func!(CheckPubDeadTupleRetention);

    let res: *mut WalRcvExecResult;
    let RecoveryRow: [Oid; 1] = [BOOLOID as Oid];
    let slot: *mut TupleTableSlot;
    /* uninitialized in the C */
    let mut isnull: bool = false;
    let remote_in_recovery: bool;

    if walrcv_server_version(wrconn) < 190000 {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "cannot enable retain_dead_tuples if the publisher is running a version earlier than PostgreSQL 19"
            )
        );
    }

    res = walrcv_exec(
        wrconn,
        c"SELECT pg_is_in_recovery()".as_ptr(),
        1,
        RecoveryRow.as_ptr(),
    );

    if (*res).status != WALRCV_OK_TUPLES {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONNECTION_FAILURE),
            errmsg!(
                "could not obtain recovery progress from the publisher: %s",
                (*res).err
            )
        );
    }

    slot = MakeSingleTupleTableSlot((*res).tupledesc, &raw const TTSOpsMinimalTuple);
    if !tuplestore_gettupleslot((*res).tuplestore, true, false, slot) {
        elog!(ERROR, "failed to fetch tuple for the recovery progress");
    }

    remote_in_recovery = DatumGetBool(slot_getattr(slot, 1, &raw mut isnull));

    if remote_in_recovery {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot enable retain_dead_tuples if the publisher is in recovery")
        );
    }

    ExecDropSingleTupleTableSlot(slot);

    walrcv_clear_result(res);
}

/*
 * Check if the subscriber's configuration is adequate to enable the
 * retain_dead_tuples option.
 *
 * Issue an ERROR if the wal_level does not support the use of replication
 * slots when check_guc is set to true.
 *
 * Issue a WARNING if track_commit_timestamp is not enabled when check_guc is
 * set to true. This is only to highlight the importance of enabling
 * track_commit_timestamp instead of catching all the misconfigurations, as
 * this setting can be adjusted after subscription creation. Without it, the
 * apply worker will simply skip conflict detection.
 *
 * Issue a WARNING or NOTICE if the subscription is disabled and the retention
 * is active. Do not raise an ERROR since users can only modify
 * retain_dead_tuples for disabled subscriptions. And as long as the
 * subscription is enabled promptly, it will not pose issues.
 *
 * Issue a NOTICE to inform users that max_retention_duration is
 * ineffective when retain_dead_tuples is disabled for a subscription. An ERROR
 * is not issued because setting max_retention_duration causes no harm,
 * even when it is ineffective.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckSubDeadTupleRetention(
    check_guc: bool,
    sub_disabled: bool,
    elevel_for_sub_disabled: c_int,
    retain_dead_tuples: bool,
    retention_active: bool,
    max_retention_set: bool,
) {
    pg_func!(CheckSubDeadTupleRetention);

    Assert!(elevel_for_sub_disabled == NOTICE || elevel_for_sub_disabled == WARNING);

    if retain_dead_tuples {
        if check_guc && wal_level < WAL_LEVEL_REPLICA as c_int {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "\"wal_level\" is insufficient to create the replication slot required by retain_dead_tuples"
                ),
                errhint!(
                    "\"wal_level\" must be set to \"replica\" or \"logical\" at server start."
                )
            );
        }

        if check_guc && !track_commit_timestamp {
            ereport!(
                WARNING,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "commit timestamp and origin data required for detecting conflicts won't be retained"
                ),
                errhint!(
                    "Consider setting \"%s\" to true.",
                    c"track_commit_timestamp"
                )
            );
        }

        if sub_disabled && retention_active {
            ereport!(
                elevel_for_sub_disabled,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "deleted rows to detect conflicts would not be removed until the subscription is enabled"
                ),
                if elevel_for_sub_disabled > NOTICE {
                    errhint!("Consider setting %s to false.", c"retain_dead_tuples")
                } else {
                    0
                }
            );
        }
    } else if max_retention_set {
        ereport!(
            NOTICE,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("max_retention_duration is ineffective when retain_dead_tuples is disabled")
        );
    }
}

/*
 * Return true iff 'rv' is a member of the list.
 */
unsafe fn list_member_rangevar(list: *const List, rv: *mut RangeVar) -> bool {
    foreach_ptr!(
        PublicationRelKind,
        relinfo,
        relinfo__state,
        list as *mut List,
        {
            if equal((*relinfo).rv as *const c_void, rv as *const c_void) {
                return true;
            }
        }
    );

    false
}

/*
 * Get the list of tables and sequences which belong to specified publications
 * on the publisher connection.
 *
 * Note that we don't support the case where the column list is different for
 * the same table in different publications to avoid sending unwanted column
 * information for some of the rows. This can happen when both the column
 * list and row filter are specified for different publications.
 */
unsafe fn fetch_relation_list(wrconn: *mut WalReceiverConn, publications: *mut List) -> *mut List {
    pg_func!(fetch_relation_list);

    let res: *mut WalRcvExecResult;
    let mut cmd = MaybeUninit::<StringInfoData>::uninit();
    let slot: *mut TupleTableSlot;
    let mut tableRow: [Oid; 4] = [TEXTOID as Oid, TEXTOID as Oid, CHAROID as Oid, InvalidOid];
    let mut relationlist: *mut List = NIL;
    let server_version: c_int = walrcv_server_version(wrconn);
    let check_columnlist: bool = server_version >= 150000;
    let column_count: c_int = if check_columnlist { 4 } else { 3 };
    let mut pub_names = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(cmd.as_mut_ptr());
    initStringInfo(pub_names.as_mut_ptr());

    /* Build the pub_names comma-separated string. */
    GetPublicationsStr(publications, pub_names.as_mut_ptr(), true);

    /* Get the list of relations from the publisher */
    if server_version >= 160000 {
        tableRow[3] = INT2VECTOROID as Oid;

        /*
         * From version 16, we allowed passing multiple publications to the
         * function pg_get_publication_tables. This helped to filter out the
         * partition table whose ancestor is also published in this
         * publication array.
         *
         * Join pg_get_publication_tables with pg_publication to exclude
         * non-existing publications.
         *
         * Note that attrs are always stored in sorted order so we don't need
         * to worry if different publications have specified them in a
         * different order. See pub_collist_validate.
         */
        appendStringInfo!(
            cmd.as_mut_ptr(),
            "SELECT DISTINCT n.nspname, c.relname, c.relkind, gpt.attrs\n\
\x20  FROM pg_class c\n\
\x20        JOIN pg_namespace n ON n.oid = c.relnamespace\n\
\x20        JOIN ( SELECT (pg_get_publication_tables(VARIADIC array_agg(pubname::text))).*\n\
\x20               FROM pg_publication\n\
\x20               WHERE pubname IN ( %s )) AS gpt\n\
\x20            ON gpt.relid = c.oid\n",
            (*pub_names.as_ptr()).data
        );

        /* From version 19, inclusion of sequences in the target is supported */
        if server_version >= 190000 {
            appendStringInfo!(
                cmd.as_mut_ptr(),
                "UNION ALL\n\
\x20 SELECT DISTINCT s.schemaname, s.sequencename, 'S'::\"char\" AS relkind, NULL::int2vector AS attrs\n\
\x20 FROM pg_catalog.pg_publication_sequences s\n\
\x20 WHERE s.pubname IN ( %s )",
                (*pub_names.as_ptr()).data
            );
        }
    } else {
        tableRow[3] = NAMEARRAYOID as Oid;
        appendStringInfoString(
            cmd.as_mut_ptr(),
            c"SELECT DISTINCT t.schemaname, t.tablename, 'r'::\"char\" AS relkind \n".as_ptr(),
        );

        /* Get column lists for each relation if the publisher supports it */
        if check_columnlist {
            appendStringInfoString(cmd.as_mut_ptr(), c", t.attnames\n".as_ptr());
        }

        appendStringInfo!(
            cmd.as_mut_ptr(),
            "FROM pg_catalog.pg_publication_tables t\n WHERE t.pubname IN ( %s )",
            (*pub_names.as_ptr()).data
        );
    }

    pfree((*pub_names.as_ptr()).data as *mut c_void);

    res = walrcv_exec(
        wrconn,
        (*cmd.as_ptr()).data,
        column_count,
        tableRow.as_ptr(),
    );
    pfree((*cmd.as_ptr()).data as *mut c_void);

    if (*res).status != WALRCV_OK_TUPLES {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONNECTION_FAILURE),
            errmsg!(
                "could not receive list of replicated tables from the publisher: %s",
                (*res).err
            )
        );
    }

    /* Process tables. */
    slot = MakeSingleTupleTableSlot((*res).tupledesc, &raw const TTSOpsMinimalTuple);
    while tuplestore_gettupleslot((*res).tuplestore, true, false, slot) {
        let nspname: *mut c_char;
        let relname: *mut c_char;
        /* uninitialized in the C */
        let mut isnull: bool = false;
        let relkind: c_char;
        let relinfo: *mut PublicationRelKind = palloc_object::<PublicationRelKind>();

        nspname = TextDatumGetCString(slot_getattr(slot, 1, &raw mut isnull));
        Assert!(!isnull);
        relname = TextDatumGetCString(slot_getattr(slot, 2, &raw mut isnull));
        Assert!(!isnull);
        relkind = DatumGetChar(slot_getattr(slot, 3, &raw mut isnull));
        Assert!(!isnull);

        (*relinfo).rv = makeRangeVar(nspname, relname, -1);
        (*relinfo).relkind = relkind;

        if relkind != RELKIND_SEQUENCE as c_char
            && check_columnlist
            && list_member_rangevar(relationlist, (*relinfo).rv)
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "cannot use different column lists for table \"%s.%s\" in different publications",
                    nspname,
                    relname
                )
            );
        } else {
            relationlist = lappend(relationlist, relinfo as *mut c_void);
        }

        ExecClearTuple(slot);
    }
    ExecDropSingleTupleTableSlot(slot);

    walrcv_clear_result(res);

    relationlist
}

/*
 * This is to report the connection failure while dropping replication slots.
 * Here, we report the WARNING for all tablesync slots so that user can drop
 * them manually, if required.
 */
unsafe fn ReportSlotConnectionError(
    rstates: *mut List,
    subid: Oid,
    slotname: *mut c_char,
    err: *mut c_char,
) {
    pg_func!(ReportSlotConnectionError);

    let mut lc: *mut ListCell;

    foreach!(lc, rstates, {
        let rstate: *mut SubscriptionRelState = *lfirst(lc) as *mut SubscriptionRelState;
        let relid: Oid = (*rstate).relid;

        /* Only cleanup resources of tablesync workers */
        if !OidIsValid(relid) {
            continue;
        }

        /*
         * Caller needs to ensure that relstate doesn't change underneath us.
         * See DropSubscription where we get the relstates.
         */
        if (*rstate).state != SUBREL_STATE_SYNCDONE as c_char {
            let mut syncslotname: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];

            ReplicationSlotNameForTablesync(
                subid,
                relid,
                syncslotname.as_mut_ptr(),
                size_of::<[c_char; NAMEDATALEN as usize]>() as Size,
            );
            elog!(
                WARNING,
                "could not drop tablesync replication slot \"%s\"",
                syncslotname.as_ptr()
            );
        }
    });

    ereport!(
        ERROR,
        errcode(ERRCODE_CONNECTION_FAILURE),
        errmsg!(
            "could not connect to publisher when attempting to drop replication slot \"%s\": %s",
            slotname,
            err
        ),
        /* translator: %s is an SQL ALTER command */
        errhint!(
            "Use %s to disable the subscription, and then use %s to disassociate it from the slot.",
            c"ALTER SUBSCRIPTION ... DISABLE",
            c"ALTER SUBSCRIPTION ... SET (slot_name = NONE)"
        )
    );
}

/*
 * Check for duplicates in the given list of publications and error out if
 * found one.  Add publications to datums as text datums, if datums is not
 * NULL.
 */
unsafe fn check_duplicates_in_publist(publist: *mut List, datums: *mut Datum) {
    pg_func!(check_duplicates_in_publist);

    let mut cell: *mut ListCell;
    let mut j: c_int = 0;

    foreach!(cell, publist, {
        let name: *mut c_char = strVal(*lfirst(cell));
        let mut pcell: *mut ListCell;

        foreach!(pcell, publist, {
            let pname: *mut c_char = strVal(*lfirst(pcell));

            if pcell == cell {
                break;
            }

            if strcmp(name, pname) == 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DUPLICATE_OBJECT),
                    errmsg!("publication name \"%s\" used more than once", pname)
                );
            }
        });

        if !datums.is_null() {
            *datums.add(j as usize) = CStringGetTextDatum(name);
            j += 1;
        }
    });
}

/*
 * Merge current subscription's publications and user-specified publications
 * from ADD/DROP PUBLICATIONS.
 *
 * If addpub is true, we will add the list of publications into oldpublist.
 * Otherwise, we will delete the list of publications from oldpublist.  The
 * returned list is a copy, oldpublist itself is not changed.
 *
 * subname is the subscription name, for error messages.
 */
unsafe fn merge_publications(
    mut oldpublist: *mut List,
    newpublist: *mut List,
    addpub: bool,
    subname: *const c_char,
) -> *mut List {
    pg_func!(merge_publications);

    let mut lc: *mut ListCell;

    oldpublist = list_copy(oldpublist);

    check_duplicates_in_publist(newpublist, null_mut());

    foreach!(lc, newpublist, {
        let name: *mut c_char = strVal(*lfirst(lc));
        let mut lc2: *mut ListCell;
        let mut found: bool = false;

        foreach!(lc2, oldpublist, lc2__state, {
            let pubname: *mut c_char = strVal(*lfirst(lc2));

            if strcmp(name, pubname) == 0 {
                found = true;
                if addpub {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DUPLICATE_OBJECT),
                        errmsg!(
                            "publication \"%s\" is already in subscription \"%s\"",
                            name,
                            subname
                        )
                    );
                } else {
                    oldpublist = foreach_delete_current!(oldpublist, lc2__state);
                }

                break;
            }
        });

        if addpub && !found {
            oldpublist = lappend(oldpublist, makeString(name) as *mut c_void);
        } else if !addpub && !found {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "publication \"%s\" is not in subscription \"%s\"",
                    name,
                    subname
                )
            );
        }
    });

    /*
     * XXX Probably no strong reason for this, but for now it's to make ALTER
     * SUBSCRIPTION ... DROP PUBLICATION consistent with SET PUBLICATION.
     */
    if oldpublist.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!("cannot drop all the publications from a subscription")
        );
    }

    oldpublist
}

/*
 * Extract the streaming mode value from a DefElem.  This is like
 * defGetBoolean() but also accepts the special value of "parallel".
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn defGetStreamingMode(def: *mut DefElem) -> c_char {
    pg_func!(defGetStreamingMode);

    /*
     * If no parameter value given, assume "true" is meant.
     */
    if (*def).arg.is_null() {
        return LOGICALREP_STREAM_ON as c_char;
    }

    /*
     * Allow 0, 1, "false", "true", "off", "on" or "parallel".
     */
    match nodeTag((*def).arg) {
        T_Integer => match intVal((*def).arg) {
            0 => return LOGICALREP_STREAM_OFF as c_char,
            1 => return LOGICALREP_STREAM_ON as c_char,
            _ => { /* otherwise, error out below */ }
        },
        _ => {
            let sval: *mut c_char = defGetString(def);

            /*
             * The set of strings accepted here should match up with the
             * grammar's opt_boolean_or_string production.
             */
            if pg_strcasecmp(sval, c"false".as_ptr()) == 0
                || pg_strcasecmp(sval, c"off".as_ptr()) == 0
            {
                return LOGICALREP_STREAM_OFF as c_char;
            }
            if pg_strcasecmp(sval, c"true".as_ptr()) == 0
                || pg_strcasecmp(sval, c"on".as_ptr()) == 0
            {
                return LOGICALREP_STREAM_ON as c_char;
            }
            if pg_strcasecmp(sval, c"parallel".as_ptr()) == 0 {
                return LOGICALREP_STREAM_PARALLEL as c_char;
            }
        }
    }

    ereport!(
        ERROR,
        errcode(ERRCODE_SYNTAX_ERROR),
        errmsg!(
            "%s requires a Boolean value or \"parallel\"",
            (*def).defname
        )
    );
    /* return LOGICALREP_STREAM_OFF;	keep compiler quiet: unreachable after ereport(ERROR) */
}
