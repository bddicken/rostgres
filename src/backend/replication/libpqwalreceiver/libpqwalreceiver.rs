/*-------------------------------------------------------------------------
 *
 * libpqwalreceiver.c
 *
 * This file contains the libpq-specific parts of walreceiver. It's
 * loaded as a dynamic module to avoid linking the main server binary with
 * libpq.
 *
 * Apart from walreceiver, the libpq-specific routines are now being used by
 * logical replication workers and slot synchronization.
 *
 * Portions Copyright (c) 2010-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/replication/libpqwalreceiver/libpqwalreceiver.c
 *
 * Ported from libpqwalreceiver.c.
 *
 * libpq/libpq-be-fe.h, which libpq/libpq-be-fe-helpers.h includes, defines
 * PGresult, PQclear, PQresultStatus, PQntuples, PQnfields, PQgetvalue,
 * PQgetlength, PQgetisnull, PQfname and PQresultErrorField as the names of
 * its memory-context-safe wrappers, so each of those names in the C is the
 * wrapper: the port calls the wrapper by its own name (libpqsrv_PQclear,
 * ...), and a PGresult of the C is a libpqsrv_PGresult.  The other PQ*
 * names are libpq's (pg_sys::libpq_fe).
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::MaybeUninit;
use core::ptr;

use pg_sys::libc::{atoi, memcpy, strchr, strcmp, strlen};
use pg_sys::libpq_fe::*;
use pg_sys::*;

use crate::include::libpq::libpq_be_fe::*;
use crate::include::libpq::libpq_be_fe_helpers::*;
use crate::include::pqexpbuffer::PQExpBufferDataBroken;

pg_check_decl!(_PG_init());

PG_MODULE_MAGIC_EXT!(
    .name = c"libpqwalreceiver",
    .version = PG_VERSION
);

/*
 * struct WalReceiverConn, which replication/walreceiver.h leaves opaque.
 * The functions of the table below take pg_sys::WalReceiverConn, as the
 * header's function types require, and convert the pointer on entry.
 */
#[repr(C)]
struct WalReceiverConn {
    /* Current connection to the primary, if any */
    streamConn: *mut PGconn,
    /* Used to remember if the connection is logical or physical */
    logical: bool,
    /* Buffer for currently read records */
    recvBuf: *mut c_char,
}

/* sizeof and offsetof of the C struct (a C program compiled against 19.0's headers) */
const _: () = {
    assert!(size_of::<WalReceiverConn>() == 24);
    assert!(core::mem::offset_of!(WalReceiverConn, logical) == 8);
    assert!(core::mem::offset_of!(WalReceiverConn, recvBuf) == 16);
};

/* Prototypes for interface functions: the functions below. */

static mut PQWalReceiverFunctions: WalReceiverFunctionsType = WalReceiverFunctionsType {
    walrcv_connect: Some(libpqrcv_connect),
    walrcv_check_conninfo: Some(libpqrcv_check_conninfo),
    walrcv_get_conninfo: Some(libpqrcv_get_conninfo),
    walrcv_get_senderinfo: Some(libpqrcv_get_senderinfo),
    walrcv_identify_system: Some(libpqrcv_identify_system),
    walrcv_server_version: Some(libpqrcv_server_version),
    walrcv_readtimelinehistoryfile: Some(libpqrcv_readtimelinehistoryfile),
    walrcv_startstreaming: Some(libpqrcv_startstreaming),
    walrcv_endstreaming: Some(libpqrcv_endstreaming),
    walrcv_receive: Some(libpqrcv_receive),
    walrcv_send: Some(libpqrcv_send),
    walrcv_create_slot: Some(libpqrcv_create_slot),
    walrcv_alter_slot: Some(libpqrcv_alter_slot),
    walrcv_get_dbname_from_conninfo: Some(libpqrcv_get_dbname_from_conninfo),
    walrcv_get_backend_pid: Some(libpqrcv_get_backend_pid),
    walrcv_exec: Some(libpqrcv_exec),
    walrcv_disconnect: Some(libpqrcv_disconnect),
};

/* Prototypes for private functions: stringlist_to_identifierstr, below. */

/*
 * Module initialization function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _PG_init() {
    pg_func!(_PG_init);
    if !WalReceiverFunctions.is_null() {
        elog!(ERROR, "libpqwalreceiver already loaded");
    }
    WalReceiverFunctions = &raw mut PQWalReceiverFunctions;
}

/*
 * Establish the connection to the primary server.
 *
 * This function can be used for both replication and regular connections.
 * If it is a replication connection, it could be either logical or physical
 * based on input argument 'logical'.
 *
 * If an error occurs, this function will normally return NULL and set *err
 * to a palloc'ed error message. However, if must_use_password is true and
 * the connection fails to use the password, or if the connection string
 * contains disallowed options, this function will ereport(ERROR). We do this
 * because in that case the error includes a detail and a hint for consistency
 * with other parts of the system, and it's not worth adding the machinery to
 * pass all of those back to the caller just to cover this one case.
 */
unsafe extern "C" fn libpqrcv_connect(
    conninfo: *const c_char,
    replication: bool,
    logical: bool,
    must_use_password: bool,
    appname: *const c_char,
    err: *mut *mut c_char,
) -> *mut pg_sys::WalReceiverConn {
    pg_func!(libpqrcv_connect);
    let conn: *mut WalReceiverConn;
    /* uninitialized in the C; only the first i + 1 entries are read */
    let mut keys: [*const c_char; 6] = [ptr::null(); 6];
    let mut vals: [*const c_char; 6] = [ptr::null(); 6];
    let mut i: c_int = 0;
    let mut options_val: *mut c_char = ptr::null_mut();
    let mut allow_unsafe_opts: bool = false;

    /*
     * Re-validate connection string. The validation already happened at DDL
     * time, but the subscription owner may have changed. If we don't recheck
     * with the correct must_use_password, it's possible that the connection
     * will obtain the password from a different source, such as PGPASSFILE or
     * PGPASSWORD.
     */
    libpqrcv_check_conninfo(conninfo, must_use_password);

    if !must_use_password {
        /*
         * CVE-2026-14661: Generally speaking, we want to protect any callers
         * of walrcv_connect() from connection options that could allow
         * elevation of privileges. But we also want to avoid restricting
         * primary_conninfo, which the DBA should have broad control over.
         *
         * For back branches, we detect that case in two ways: either the
         * conninfo pointer we were given is literally the primary_conninfo
         * GUC variable, or the WAL receiver is starting physical replication.
         *
         * This exception isn't granted if must_use_password is true, since we
         * don't know if unsafe options might allow that restriction to be
         * bypassed in other ways. (At time of writing, there are no callers
         * in core Postgres that use PrimaryConnInfo in combination with
         * must_use_password.)
         */
        if core::ptr::eq(conninfo, PrimaryConnInfo)
            || (AmWalReceiverProcess() && replication && !logical)
        {
            allow_unsafe_opts = true;
        }
    }

    /* Final security check on the proxied connection options. */
    if !allow_unsafe_opts {
        libpqsrv_check_proxy_conninfo(conninfo);
    }

    /*
     * We use the expand_dbname parameter to process the connection string (or
     * URI), and pass some extra options.
     */
    /* i is at most 5 below, by construction: it indexes keys and vals */
    keys[i as usize] = c"dbname".as_ptr();
    vals[i as usize] = conninfo;

    /* We can not have logical without replication */
    Assert!(replication || !logical);

    if replication {
        i += 1;
        keys[i as usize] = c"replication".as_ptr();
        vals[i as usize] = if logical {
            c"database".as_ptr()
        } else {
            c"true".as_ptr()
        };

        if logical {
            #[allow(unused_assignments)] /* the C initializes it, then assigns it */
            let mut opt: *mut c_char = ptr::null_mut();

            /* Tell the publisher to translate to our encoding */
            i += 1;
            keys[i as usize] = c"client_encoding".as_ptr();
            vals[i as usize] = GetDatabaseEncodingName();

            /*
             * Force assorted GUC parameters to settings that ensure that the
             * publisher will output data values in a form that is unambiguous
             * to the subscriber.  (We don't want to modify the subscriber's
             * GUC settings, since that might surprise user-defined code
             * running in the subscriber, such as triggers.)  This should
             * match what pg_dump does.
             */
            opt = libpqrcv_get_option_from_conninfo(conninfo, c"options".as_ptr());
            options_val = psprintf!(
                "%s -c datestyle=ISO -c intervalstyle=postgres -c extra_float_digits=3",
                if opt.is_null() {
                    c"".as_ptr()
                } else {
                    opt as *const c_char
                }
            );
            i += 1;
            keys[i as usize] = c"options".as_ptr();
            vals[i as usize] = options_val;
            if !opt.is_null() {
                pfree(opt as *mut c_void);
            }
        } else {
            /*
             * The database name is ignored by the server in replication mode,
             * but specify "replication" for .pgpass lookup.
             */
            i += 1;
            keys[i as usize] = c"dbname".as_ptr();
            vals[i as usize] = c"replication".as_ptr();
        }
    }

    i += 1;
    keys[i as usize] = c"fallback_application_name".as_ptr();
    vals[i as usize] = appname;

    i += 1;
    keys[i as usize] = ptr::null();
    vals[i as usize] = ptr::null();

    Assert!((i as usize) < keys.len());

    conn = palloc0_object::<WalReceiverConn>();
    (*conn).streamConn = libpqsrv_connect_params_start(
        keys.as_ptr(),
        vals.as_ptr(),
        /* expand_dbname = */ true as c_int,
    );
    PQsetNoticeReceiver(
        (*conn).streamConn,
        Some(libpqsrv_notice_receiver),
        c"received message via replication".as_ptr() as *mut c_void,
    );
    libpqsrv_connect_complete(
        (*conn).streamConn,
        WAIT_EVENT_LIBPQWALRECEIVER_CONNECT as uint32,
    );

    if !options_val.is_null() {
        pfree(options_val as *mut c_void);
    }

    'bad_connection: {
        'bad_connection_errmsg: {
            if PQstatus((*conn).streamConn) != CONNECTION_OK {
                break 'bad_connection_errmsg;
            }

            if must_use_password && PQconnectionUsedPassword((*conn).streamConn) == 0 {
                libpqsrv_disconnect((*conn).streamConn);
                pfree(conn as *mut c_void);

                ereport!(
                    ERROR,
                    errcode(ERRCODE_S_R_E_PROHIBITED_SQL_STATEMENT_ATTEMPTED),
                    errmsg!("password is required"),
                    errdetail!(
                        "Non-superuser cannot connect if the server does not request a password."
                    ),
                    errhint!(
                        "Target server's authentication method must be changed, or set password_required=false in the subscription parameters."
                    )
                );
            }

            /*
             * Set always-secure search path for the cases where the connection is
             * used to run SQL queries, so malicious users can't get control.
             */
            if !replication || logical {
                let res: *mut libpqsrv_PGresult;

                res = libpqsrv_exec(
                    (*conn).streamConn,
                    ALWAYS_SECURE_SEARCH_PATH_SQL.as_ptr(),
                    WAIT_EVENT_LIBPQWALRECEIVER_RECEIVE as uint32,
                );
                if libpqsrv_PQresultStatus(res) != PGRES_TUPLES_OK {
                    libpqsrv_PQclear(res);
                    *err = psprintf!(
                        _("could not clear search path: %s"),
                        pchomp(PQerrorMessage((*conn).streamConn))
                    );
                    break 'bad_connection;
                }
                libpqsrv_PQclear(res);
            }

            (*conn).logical = logical;

            return conn as *mut pg_sys::WalReceiverConn;
        }

        /* error path, using libpq's error message */
        /* bad_connection_errmsg: */
        *err = pchomp(PQerrorMessage((*conn).streamConn));
    }

    /* error path, error already set */
    /* bad_connection: */
    libpqsrv_disconnect((*conn).streamConn);
    pfree(conn as *mut c_void);
    return ptr::null_mut();
}

/*
 * Validate connection info string.
 *
 * If the connection string can't be parsed, this function will raise
 * an error. If must_use_password is true, the function raises an error
 * if no password is provided in the connection string. In any other case
 * it successfully completes.
 *
 * CVE-2026-14661: We don't check for unsafe options here; instead we defer to
 * libpqrcv_connect() to keep dump/restore from failing. That's not the
 * greatest UX, and it'd be good to improve this after the initial fix lands.
 */
unsafe extern "C" fn libpqrcv_check_conninfo(conninfo: *const c_char, must_use_password: bool) {
    pg_func!(libpqrcv_check_conninfo);
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
    let mut opts: *mut PQconninfoOption = ptr::null_mut();
    let mut opt: *mut PQconninfoOption;
    let mut err: *mut c_char = ptr::null_mut();

    opts = PQconninfoParse(conninfo, &raw mut err);
    if opts.is_null() {
        /* The error string is malloc'd, so we must free it explicitly */
        let errcopy: *mut c_char = if !err.is_null() {
            pstrdup(err)
        } else {
            c"out of memory".as_ptr() as *mut c_char
        };

        PQfreemem(err as *mut c_void);
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("invalid connection string syntax: %s", errcopy)
        );
    }

    if must_use_password {
        let mut uses_password: bool = false;

        opt = opts;
        while !(*opt).keyword.is_null() {
            /* Ignore connection options that are not present. */
            if (*opt).val.is_null() {
                opt = opt.add(1);
                continue;
            }

            if strcmp((*opt).keyword, c"password".as_ptr()) == 0
                && *(*opt).val.offset(0) != b'\0' as c_char
            {
                uses_password = true;
                break;
            }
            opt = opt.add(1);
        }

        if !uses_password {
            /* malloc'd, so we must free it explicitly */
            PQconninfoFree(opts);

            ereport!(
                ERROR,
                errcode(ERRCODE_S_R_E_PROHIBITED_SQL_STATEMENT_ATTEMPTED),
                errmsg!("password is required"),
                errdetail!("Non-superusers must provide a password in the connection string.")
            );
        }
    }

    PQconninfoFree(opts);
}

/*
 * Return a user-displayable conninfo string.  Any security-sensitive fields
 * are obfuscated.
 */
unsafe extern "C" fn libpqrcv_get_conninfo(conn: *mut pg_sys::WalReceiverConn) -> *mut c_char {
    pg_func!(libpqrcv_get_conninfo);
    let conn: *mut WalReceiverConn = conn as *mut WalReceiverConn;
    let conn_opts: *mut PQconninfoOption;
    let mut conn_opt: *mut PQconninfoOption;
    /* uninitialized in the C */
    let mut buf: PQExpBufferData = core::mem::zeroed();
    let retval: *mut c_char;

    Assert!(!(*conn).streamConn.is_null());

    initPQExpBuffer(&raw mut buf);
    conn_opts = PQconninfo((*conn).streamConn);

    if conn_opts.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!(
                "could not parse connection string: %s",
                gettext(c"out of memory".as_ptr())
            )
        );
    }

    /* build a clean connection string from pieces */
    conn_opt = conn_opts;
    while !(*conn_opt).keyword.is_null() {
        let obfuscate: bool;

        /* Skip debug and empty options */
        if !strchr((*conn_opt).dispchar, b'D' as c_int).is_null()
            || (*conn_opt).val.is_null()
            || *(*conn_opt).val.offset(0) == b'\0' as c_char
        {
            conn_opt = conn_opt.add(1);
            continue;
        }

        /* Obfuscate security-sensitive options */
        obfuscate = !strchr((*conn_opt).dispchar, b'*' as c_int).is_null();

        appendPQExpBuffer(
            &raw mut buf,
            c"%s%s=%s".as_ptr(),
            if buf.len == 0 {
                c"".as_ptr()
            } else {
                c" ".as_ptr()
            },
            (*conn_opt).keyword,
            if obfuscate {
                c"********".as_ptr()
            } else {
                (*conn_opt).val as *const c_char
            },
        );
        conn_opt = conn_opt.add(1);
    }

    PQconninfoFree(conn_opts);

    retval = if PQExpBufferDataBroken(&raw const buf) {
        ptr::null_mut()
    } else {
        pstrdup(buf.data)
    };
    termPQExpBuffer(&raw mut buf);
    return retval;
}

/*
 * Provides information of sender this WAL receiver is connected to.
 */
unsafe extern "C" fn libpqrcv_get_senderinfo(
    conn: *mut pg_sys::WalReceiverConn,
    sender_host: *mut *mut c_char,
    sender_port: *mut c_int,
) {
    let conn: *mut WalReceiverConn = conn as *mut WalReceiverConn;
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
    let mut ret: *mut c_char = ptr::null_mut();

    *sender_host = ptr::null_mut();
    *sender_port = 0;

    Assert!(!(*conn).streamConn.is_null());

    ret = PQhost((*conn).streamConn);
    if !ret.is_null() && strlen(ret) != 0 {
        *sender_host = pstrdup(ret);
    }

    ret = PQport((*conn).streamConn);
    if !ret.is_null() && strlen(ret) != 0 {
        *sender_port = atoi(ret);
    }
}

/*
 * Check that primary's system identifier matches ours, and fetch the current
 * timeline ID of the primary.
 */
unsafe extern "C" fn libpqrcv_identify_system(
    conn: *mut pg_sys::WalReceiverConn,
    primary_tli: *mut TimeLineID,
    server_lsn: *mut XLogRecPtr,
) -> *mut c_char {
    pg_func!(libpqrcv_identify_system);
    let conn: *mut WalReceiverConn = conn as *mut WalReceiverConn;
    let res: *mut libpqsrv_PGresult;
    let primary_sysid: *mut c_char;

    /*
     * Get the system identifier and timeline ID as a DataRow message from the
     * primary server.
     */
    res = libpqsrv_exec(
        (*conn).streamConn,
        c"IDENTIFY_SYSTEM".as_ptr(),
        WAIT_EVENT_LIBPQWALRECEIVER_RECEIVE as uint32,
    );
    if libpqsrv_PQresultStatus(res) != PGRES_TUPLES_OK {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!(
                "could not receive database system identifier and timeline ID from the primary server: %s",
                pchomp(PQerrorMessage((*conn).streamConn))
            )
        );
    }

    /*
     * IDENTIFY_SYSTEM returns 3 columns in 9.3 and earlier, and 4 columns in
     * 9.4 and onwards.
     */
    if libpqsrv_PQnfields(res) < 3 || libpqsrv_PQntuples(res) != 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("invalid response from primary server"),
            errdetail!(
                "Could not identify system: got %d rows and %d fields, expected %d rows and %d or more fields.",
                libpqsrv_PQntuples(res),
                libpqsrv_PQnfields(res),
                1 as c_int,
                3 as c_int
            )
        );
    }
    primary_sysid = pstrdup(libpqsrv_PQgetvalue(res, 0, 0));
    *primary_tli = pg_strtoint32(libpqsrv_PQgetvalue(res, 0, 1)) as TimeLineID;

    /* Column 2 is the server's current WAL flush position */
    if !server_lsn.is_null() {
        let mut hi: uint32 = 0;
        let mut lo: uint32 = 0;

        if sscanf(
            libpqsrv_PQgetvalue(res, 0, 2),
            c"%X/%X".as_ptr(),
            &raw mut hi,
            &raw mut lo,
        ) != 2
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROTOCOL_VIOLATION),
                errmsg!(
                    "could not parse WAL location \"%s\"",
                    libpqsrv_PQgetvalue(res, 0, 2)
                )
            );
        }
        *server_lsn = ((hi as uint64) << 32) | lo as uint64;
    }

    libpqsrv_PQclear(res);

    return primary_sysid;
}

/*
 * Thin wrapper around libpq to obtain server version.
 */
unsafe extern "C" fn libpqrcv_server_version(conn: *mut pg_sys::WalReceiverConn) -> c_int {
    let conn: *mut WalReceiverConn = conn as *mut WalReceiverConn;
    return PQserverVersion((*conn).streamConn);
}

/*
 * Get database name from the primary server's conninfo.
 *
 * If dbname is not found in connInfo, return NULL value.
 */
unsafe extern "C" fn libpqrcv_get_dbname_from_conninfo(connInfo: *const c_char) -> *mut c_char {
    return libpqrcv_get_option_from_conninfo(connInfo, c"dbname".as_ptr());
}

/*
 * Get the value of the option with the given keyword from the primary
 * server's conninfo.
 *
 * If the option is not found in connInfo, return NULL value.
 */
unsafe fn libpqrcv_get_option_from_conninfo(
    connInfo: *const c_char,
    keyword: *const c_char,
) -> *mut c_char {
    pg_func!(libpqrcv_get_option_from_conninfo);
    let opts: *mut PQconninfoOption;
    let mut option: *mut c_char = ptr::null_mut();
    let mut err: *mut c_char = ptr::null_mut();

    opts = PQconninfoParse(connInfo, &raw mut err);
    if opts.is_null() {
        /* The error string is malloc'd, so we must free it explicitly */
        let errcopy: *mut c_char = if !err.is_null() {
            pstrdup(err)
        } else {
            c"out of memory".as_ptr() as *mut c_char
        };

        PQfreemem(err as *mut c_void);
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("invalid connection string syntax: %s", errcopy)
        );
    }

    let mut opt: *mut PQconninfoOption = opts;
    while !(*opt).keyword.is_null() {
        /*
         * If the same option appears multiple times, then the last one will
         * be returned
         */
        if strcmp((*opt).keyword, keyword) == 0 && !(*opt).val.is_null() && *(*opt).val != 0 {
            if !option.is_null() {
                pfree(option as *mut c_void);
            }

            option = pstrdup((*opt).val);
        }
        opt = opt.add(1);
    }

    PQconninfoFree(opts);
    return option;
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

/* #define appendQuotedIdentifier(b, s)	appendQuotedString(b, s, '"') */
unsafe fn appendQuotedIdentifier(b: StringInfo, s: *const c_char) {
    appendQuotedString(b, s, b'"' as c_char)
}

/* #define appendQuotedLiteral(b, s)		appendQuotedString(b, s, '\'') */
unsafe fn appendQuotedLiteral(b: StringInfo, s: *const c_char) {
    appendQuotedString(b, s, b'\'' as c_char)
}

/*
 * Start streaming WAL data from given streaming options.
 *
 * Returns true if we switched successfully to copy-both mode. False
 * means the server received the command and executed it successfully, but
 * didn't switch to copy-mode.  That means that there was no WAL on the
 * requested timeline and starting point, because the server switched to
 * another timeline at or before the requested starting point. On failure,
 * throws an ERROR.
 */
unsafe extern "C" fn libpqrcv_startstreaming(
    conn: *mut pg_sys::WalReceiverConn,
    options: *const WalRcvStreamOptions,
) -> bool {
    pg_func!(libpqrcv_startstreaming);
    let conn: *mut WalReceiverConn = conn as *mut WalReceiverConn;
    /* uninitialized in the C */
    let mut cmd: StringInfoData = core::mem::zeroed();
    let res: *mut libpqsrv_PGresult;

    Assert!((*options).logical == (*conn).logical);
    Assert!(!(*options).slotname.is_null() || !(*options).logical);

    initStringInfo(&raw mut cmd);

    /* Build the command. */
    appendStringInfoString(&raw mut cmd, c"START_REPLICATION".as_ptr());
    if !(*options).slotname.is_null() {
        appendStringInfoString(&raw mut cmd, c" SLOT ".as_ptr());
        appendQuotedIdentifier(&raw mut cmd, (*options).slotname);
    }

    if (*options).logical {
        appendStringInfoString(&raw mut cmd, c" LOGICAL".as_ptr());
    }

    appendStringInfo!(
        &raw mut cmd,
        " %X/%08X",
        /* LSN_FORMAT_ARGS(options->startpoint) */
        ((*options).startpoint >> 32) as uint32,
        (*options).startpoint as uint32
    );

    /*
     * Additional options are different depending on if we are doing logical
     * or physical replication.
     */
    if (*options).logical {
        let pubnames_str: *mut c_char;
        let pubnames: *mut List;

        appendStringInfoString(&raw mut cmd, c" (".as_ptr());

        appendStringInfo!(
            &raw mut cmd,
            "proto_version '%u'",
            (*options).proto.logical.proto_version
        );

        if !(*options).proto.logical.streaming_str.is_null() {
            appendStringInfoString(&raw mut cmd, c", streaming ".as_ptr());
            appendQuotedLiteral(&raw mut cmd, (*options).proto.logical.streaming_str);
        }

        if (*options).proto.logical.twophase && PQserverVersion((*conn).streamConn) >= 150000 {
            appendStringInfoString(&raw mut cmd, c", two_phase 'on'".as_ptr());
        }

        if !(*options).proto.logical.origin.is_null()
            && PQserverVersion((*conn).streamConn) >= 160000
        {
            appendStringInfoString(&raw mut cmd, c", origin ".as_ptr());
            appendQuotedLiteral(&raw mut cmd, (*options).proto.logical.origin);
        }

        pubnames = (*options).proto.logical.publication_names;
        pubnames_str = stringlist_to_identifierstr(pubnames);
        appendStringInfoString(&raw mut cmd, c", publication_names ".as_ptr());
        appendQuotedLiteral(&raw mut cmd, pubnames_str);
        pfree(pubnames_str as *mut c_void);

        if (*options).proto.logical.binary && PQserverVersion((*conn).streamConn) >= 140000 {
            appendStringInfoString(&raw mut cmd, c", binary 'true'".as_ptr());
        }

        appendStringInfoChar(&raw mut cmd, b')' as c_char);
    } else {
        appendStringInfo!(
            &raw mut cmd,
            " TIMELINE %u",
            (*options).proto.physical.startpointTLI
        );
    }

    /* Start streaming. */
    res = libpqsrv_exec(
        (*conn).streamConn,
        cmd.data,
        WAIT_EVENT_LIBPQWALRECEIVER_RECEIVE as uint32,
    );
    pfree(cmd.data as *mut c_void);

    if libpqsrv_PQresultStatus(res) == PGRES_COMMAND_OK {
        libpqsrv_PQclear(res);
        return false;
    } else if libpqsrv_PQresultStatus(res) != PGRES_COPY_BOTH {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!(
                "could not start WAL streaming: %s",
                pchomp(PQerrorMessage((*conn).streamConn))
            )
        );
    }
    libpqsrv_PQclear(res);
    return true;
}

/*
 * Stop streaming WAL data. Returns the next timeline's ID in *next_tli, as
 * reported by the server, or 0 if it did not report it.
 */
unsafe extern "C" fn libpqrcv_endstreaming(
    conn: *mut pg_sys::WalReceiverConn,
    next_tli: *mut TimeLineID,
) {
    pg_func!(libpqrcv_endstreaming);
    let conn: *mut WalReceiverConn = conn as *mut WalReceiverConn;
    let mut res: *mut libpqsrv_PGresult;

    /*
     * Send copy-end message.  As in libpqsrv_exec, this could theoretically
     * block, but the risk seems small.
     */
    if PQputCopyEnd((*conn).streamConn, ptr::null()) <= 0 || PQflush((*conn).streamConn) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONNECTION_FAILURE),
            errmsg!(
                "could not send end-of-streaming message to primary: %s",
                pchomp(PQerrorMessage((*conn).streamConn))
            )
        );
    }

    *next_tli = 0;

    /*
     * After COPY is finished, we should receive a result set indicating the
     * next timeline's ID, or just CommandComplete if the server was shut
     * down.
     *
     * If we had not yet received CopyDone from the backend, PGRES_COPY_OUT is
     * also possible in case we aborted the copy in mid-stream.
     */
    res = libpqsrv_get_result(
        (*conn).streamConn,
        WAIT_EVENT_LIBPQWALRECEIVER_RECEIVE as uint32,
    );
    if libpqsrv_PQresultStatus(res) == PGRES_TUPLES_OK {
        /*
         * Read the next timeline's ID. The server also sends the timeline's
         * starting point, but it is ignored.
         */
        if libpqsrv_PQnfields(res) < 2 || libpqsrv_PQntuples(res) != 1 {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROTOCOL_VIOLATION),
                errmsg!("unexpected result set after end-of-streaming")
            );
        }
        *next_tli = pg_strtoint32(libpqsrv_PQgetvalue(res, 0, 0)) as TimeLineID;
        libpqsrv_PQclear(res);

        /* the result set should be followed by CommandComplete */
        res = libpqsrv_get_result(
            (*conn).streamConn,
            WAIT_EVENT_LIBPQWALRECEIVER_RECEIVE as uint32,
        );
    } else if libpqsrv_PQresultStatus(res) == PGRES_COPY_OUT {
        libpqsrv_PQclear(res);

        /* End the copy */
        if PQendcopy((*conn).streamConn) != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_CONNECTION_FAILURE),
                errmsg!(
                    "error while shutting down streaming COPY: %s",
                    pchomp(PQerrorMessage((*conn).streamConn))
                )
            );
        }

        /* CommandComplete should follow */
        res = libpqsrv_get_result(
            (*conn).streamConn,
            WAIT_EVENT_LIBPQWALRECEIVER_RECEIVE as uint32,
        );
    }

    if libpqsrv_PQresultStatus(res) != PGRES_COMMAND_OK {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!(
                "error reading result of streaming command: %s",
                pchomp(PQerrorMessage((*conn).streamConn))
            )
        );
    }
    libpqsrv_PQclear(res);

    /* Verify that there are no more results */
    res = libpqsrv_get_result(
        (*conn).streamConn,
        WAIT_EVENT_LIBPQWALRECEIVER_RECEIVE as uint32,
    );
    if !res.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!(
                "unexpected result after CommandComplete: %s",
                pchomp(PQerrorMessage((*conn).streamConn))
            )
        );
    }
}

/*
 * Fetch the timeline history file for 'tli' from primary.
 */
unsafe extern "C" fn libpqrcv_readtimelinehistoryfile(
    conn: *mut pg_sys::WalReceiverConn,
    tli: TimeLineID,
    filename: *mut *mut c_char,
    content: *mut *mut c_char,
    len: *mut c_int,
) {
    pg_func!(libpqrcv_readtimelinehistoryfile);
    let conn: *mut WalReceiverConn = conn as *mut WalReceiverConn;
    let res: *mut libpqsrv_PGresult;
    let mut cmd: MaybeUninit<[c_char; 64]> = MaybeUninit::uninit();

    Assert!(!(*conn).logical);

    /*
     * Request the primary to send over the history file for given timeline.
     */
    snprintf!(
        cmd.as_mut_ptr().cast::<c_char>(),
        size_of::<[c_char; 64]>(),
        "TIMELINE_HISTORY %u",
        tli
    );
    res = libpqsrv_exec(
        (*conn).streamConn,
        cmd.as_ptr().cast::<c_char>(),
        WAIT_EVENT_LIBPQWALRECEIVER_RECEIVE as uint32,
    );
    if libpqsrv_PQresultStatus(res) != PGRES_TUPLES_OK {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!(
                "could not receive timeline history file from the primary server: %s",
                pchomp(PQerrorMessage((*conn).streamConn))
            )
        );
    }
    if libpqsrv_PQnfields(res) != 2 || libpqsrv_PQntuples(res) != 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("invalid response from primary server"),
            errdetail!(
                "Expected 1 tuple with 2 fields, got %d tuples with %d fields.",
                libpqsrv_PQntuples(res),
                libpqsrv_PQnfields(res)
            )
        );
    }
    *filename = pstrdup(libpqsrv_PQgetvalue(res, 0, 0));

    *len = libpqsrv_PQgetlength(res, 0, 1);
    *content = palloc(*len as Size) as *mut c_char;
    memcpy(
        *content as *mut c_void,
        libpqsrv_PQgetvalue(res, 0, 1) as *const c_void,
        *len as usize,
    );
    libpqsrv_PQclear(res);
}

/*
 * Disconnect connection to primary, if any.
 */
unsafe extern "C" fn libpqrcv_disconnect(conn: *mut pg_sys::WalReceiverConn) {
    let conn: *mut WalReceiverConn = conn as *mut WalReceiverConn;
    libpqsrv_disconnect((*conn).streamConn);
    PQfreemem((*conn).recvBuf as *mut c_void);
    pfree(conn as *mut c_void);
}

/*
 * Receive a message available from XLOG stream.
 *
 * Returns:
 *
 *	 If data was received, returns the length of the data. *buffer is set to
 *	 point to a buffer holding the received message. The buffer is only valid
 *	 until the next libpqrcv_* call.
 *
 *	 If no data was available immediately, returns 0, and *wait_fd is set to a
 *	 socket descriptor which can be waited on before trying again.
 *
 *	 -1 if the server ended the COPY.
 *
 * ereports on error.
 */
unsafe extern "C" fn libpqrcv_receive(
    conn: *mut pg_sys::WalReceiverConn,
    buffer: *mut *mut c_char,
    wait_fd: *mut pgsocket,
) -> c_int {
    pg_func!(libpqrcv_receive);
    let conn: *mut WalReceiverConn = conn as *mut WalReceiverConn;
    let mut rawlen: c_int;

    PQfreemem((*conn).recvBuf as *mut c_void);
    (*conn).recvBuf = ptr::null_mut();

    /* Try to receive a CopyData message */
    rawlen = PQgetCopyData((*conn).streamConn, &raw mut (*conn).recvBuf, 1);
    if rawlen == 0 {
        /* Try consuming some data. */
        if PQconsumeInput((*conn).streamConn) == 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_CONNECTION_FAILURE),
                errmsg!(
                    "could not receive data from WAL stream: %s",
                    pchomp(PQerrorMessage((*conn).streamConn))
                )
            );
        }

        /* Now that we've consumed some input, try again */
        rawlen = PQgetCopyData((*conn).streamConn, &raw mut (*conn).recvBuf, 1);
        if rawlen == 0 {
            /* Tell caller to try again when our socket is ready. */
            *wait_fd = PQsocket((*conn).streamConn);
            return 0;
        }
    }
    if rawlen == -1
    /* end-of-streaming or error */
    {
        let mut res: *mut libpqsrv_PGresult;

        res = libpqsrv_get_result(
            (*conn).streamConn,
            WAIT_EVENT_LIBPQWALRECEIVER_RECEIVE as uint32,
        );
        if libpqsrv_PQresultStatus(res) == PGRES_COMMAND_OK {
            libpqsrv_PQclear(res);

            /* Verify that there are no more results. */
            res = libpqsrv_get_result(
                (*conn).streamConn,
                WAIT_EVENT_LIBPQWALRECEIVER_RECEIVE as uint32,
            );
            if !res.is_null() {
                libpqsrv_PQclear(res);

                /*
                 * If the other side closed the connection orderly (otherwise
                 * we'd seen an error, or PGRES_COPY_IN) don't report an error
                 * here, but let callers deal with it.
                 */
                if PQstatus((*conn).streamConn) == CONNECTION_BAD {
                    return -1;
                }

                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROTOCOL_VIOLATION),
                    errmsg!(
                        "unexpected result after CommandComplete: %s",
                        PQerrorMessage((*conn).streamConn)
                    )
                );
            }

            return -1;
        } else if libpqsrv_PQresultStatus(res) == PGRES_COPY_IN {
            libpqsrv_PQclear(res);
            return -1;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROTOCOL_VIOLATION),
                errmsg!(
                    "could not receive data from WAL stream: %s",
                    pchomp(PQerrorMessage((*conn).streamConn))
                )
            );
        }
    }
    if rawlen < -1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!(
                "could not receive data from WAL stream: %s",
                pchomp(PQerrorMessage((*conn).streamConn))
            )
        );
    }

    /* Return received messages to caller */
    *buffer = (*conn).recvBuf;
    return rawlen;
}

/*
 * Send a message to XLOG stream.
 *
 * ereports on error.
 */
unsafe extern "C" fn libpqrcv_send(
    conn: *mut pg_sys::WalReceiverConn,
    buffer: *const c_char,
    nbytes: c_int,
) {
    pg_func!(libpqrcv_send);
    let conn: *mut WalReceiverConn = conn as *mut WalReceiverConn;
    if PQputCopyData((*conn).streamConn, buffer, nbytes) <= 0 || PQflush((*conn).streamConn) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONNECTION_FAILURE),
            errmsg!(
                "could not send data to WAL stream: %s",
                pchomp(PQerrorMessage((*conn).streamConn))
            )
        );
    }
}

/*
 * Create new replication slot.
 * Returns the name of the exported snapshot for logical slot or NULL for
 * physical slot.
 */
unsafe extern "C" fn libpqrcv_create_slot(
    conn: *mut pg_sys::WalReceiverConn,
    slotname: *const c_char,
    temporary: bool,
    two_phase: bool,
    failover: bool,
    snapshot_action: CRSSnapshotAction,
    lsn: *mut XLogRecPtr,
) -> *mut c_char {
    pg_func!(libpqrcv_create_slot);
    let conn: *mut WalReceiverConn = conn as *mut WalReceiverConn;
    let res: *mut libpqsrv_PGresult;
    /* uninitialized in the C */
    let mut cmd: StringInfoData = core::mem::zeroed();
    let snapshot: *mut c_char;
    let use_new_options_syntax: c_int;

    use_new_options_syntax = (PQserverVersion((*conn).streamConn) >= 150000) as c_int;

    initStringInfo(&raw mut cmd);

    appendStringInfoString(&raw mut cmd, c"CREATE_REPLICATION_SLOT ".as_ptr());
    appendQuotedIdentifier(&raw mut cmd, slotname);

    if temporary {
        appendStringInfoString(&raw mut cmd, c" TEMPORARY".as_ptr());
    }

    if (*conn).logical {
        appendStringInfoString(&raw mut cmd, c" LOGICAL pgoutput ".as_ptr());
        if use_new_options_syntax != 0 {
            appendStringInfoChar(&raw mut cmd, b'(' as c_char);
        }
        if two_phase {
            appendStringInfoString(&raw mut cmd, c"TWO_PHASE".as_ptr());
            if use_new_options_syntax != 0 {
                appendStringInfoString(&raw mut cmd, c", ".as_ptr());
            } else {
                appendStringInfoChar(&raw mut cmd, b' ' as c_char);
            }
        }

        if failover {
            appendStringInfoString(&raw mut cmd, c"FAILOVER".as_ptr());
            if use_new_options_syntax != 0 {
                appendStringInfoString(&raw mut cmd, c", ".as_ptr());
            } else {
                appendStringInfoChar(&raw mut cmd, b' ' as c_char);
            }
        }

        if use_new_options_syntax != 0 {
            match snapshot_action {
                CRS_EXPORT_SNAPSHOT => {
                    appendStringInfoString(&raw mut cmd, c"SNAPSHOT 'export'".as_ptr());
                }
                CRS_NOEXPORT_SNAPSHOT => {
                    appendStringInfoString(&raw mut cmd, c"SNAPSHOT 'nothing'".as_ptr());
                }
                CRS_USE_SNAPSHOT => {
                    appendStringInfoString(&raw mut cmd, c"SNAPSHOT 'use'".as_ptr());
                }
                _ => {}
            }
        } else {
            match snapshot_action {
                CRS_EXPORT_SNAPSHOT => {
                    appendStringInfoString(&raw mut cmd, c"EXPORT_SNAPSHOT".as_ptr());
                }
                CRS_NOEXPORT_SNAPSHOT => {
                    appendStringInfoString(&raw mut cmd, c"NOEXPORT_SNAPSHOT".as_ptr());
                }
                CRS_USE_SNAPSHOT => {
                    appendStringInfoString(&raw mut cmd, c"USE_SNAPSHOT".as_ptr());
                }
                _ => {}
            }
        }

        if use_new_options_syntax != 0 {
            appendStringInfoChar(&raw mut cmd, b')' as c_char);
        }
    } else {
        if use_new_options_syntax != 0 {
            appendStringInfoString(&raw mut cmd, c" PHYSICAL (RESERVE_WAL)".as_ptr());
        } else {
            appendStringInfoString(&raw mut cmd, c" PHYSICAL RESERVE_WAL".as_ptr());
        }
    }

    res = libpqsrv_exec(
        (*conn).streamConn,
        cmd.data,
        WAIT_EVENT_LIBPQWALRECEIVER_RECEIVE as uint32,
    );
    pfree(cmd.data as *mut c_void);

    if libpqsrv_PQresultStatus(res) != PGRES_TUPLES_OK {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!(
                "could not create replication slot \"%s\": %s",
                slotname,
                pchomp(PQerrorMessage((*conn).streamConn))
            )
        );
    }

    /* CREATE_REPLICATION_SLOT returns a single row with four columns */
    if libpqsrv_PQnfields(res) != 4 || libpqsrv_PQntuples(res) != 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("invalid response from primary server"),
            errdetail!(
                "Could not create replication slot \"%s\": got %d rows and %d fields, expected %d rows and %d fields.",
                slotname,
                libpqsrv_PQntuples(res),
                libpqsrv_PQnfields(res),
                1 as c_int,
                4 as c_int
            )
        );
    }

    if !lsn.is_null() {
        *lsn = DatumGetLSN(DirectFunctionCall1Coll(
            Some(pg_lsn_in),
            InvalidOid,
            CStringGetDatum(libpqsrv_PQgetvalue(res, 0, 1)),
        ));
    }

    if libpqsrv_PQgetisnull(res, 0, 2) == 0 {
        snapshot = pstrdup(libpqsrv_PQgetvalue(res, 0, 2));
    } else {
        snapshot = ptr::null_mut();
    }

    libpqsrv_PQclear(res);

    return snapshot;
}

/*
 * Change the definition of the replication slot.
 */
unsafe extern "C" fn libpqrcv_alter_slot(
    conn: *mut pg_sys::WalReceiverConn,
    slotname: *const c_char,
    failover: *const bool,
    two_phase: *const bool,
) {
    pg_func!(libpqrcv_alter_slot);
    let conn: *mut WalReceiverConn = conn as *mut WalReceiverConn;
    /* uninitialized in the C */
    let mut cmd: StringInfoData = core::mem::zeroed();
    let res: *mut libpqsrv_PGresult;

    initStringInfo(&raw mut cmd);
    appendStringInfoString(&raw mut cmd, c"ALTER_REPLICATION_SLOT ".as_ptr());
    appendQuotedIdentifier(&raw mut cmd, slotname);
    appendStringInfoString(&raw mut cmd, c" ( ".as_ptr());

    if !failover.is_null() {
        appendStringInfo!(
            &raw mut cmd,
            "FAILOVER %s",
            if *failover {
                c"true".as_ptr()
            } else {
                c"false".as_ptr()
            }
        );
    }

    if !failover.is_null() && !two_phase.is_null() {
        appendStringInfoString(&raw mut cmd, c", ".as_ptr());
    }

    if !two_phase.is_null() {
        appendStringInfo!(
            &raw mut cmd,
            "TWO_PHASE %s",
            if *two_phase {
                c"true".as_ptr()
            } else {
                c"false".as_ptr()
            }
        );
    }

    appendStringInfoString(&raw mut cmd, c" );".as_ptr());

    res = libpqsrv_exec(
        (*conn).streamConn,
        cmd.data,
        WAIT_EVENT_LIBPQWALRECEIVER_RECEIVE as uint32,
    );
    pfree(cmd.data as *mut c_void);

    if libpqsrv_PQresultStatus(res) != PGRES_COMMAND_OK {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!(
                "could not alter replication slot \"%s\": %s",
                slotname,
                pchomp(PQerrorMessage((*conn).streamConn))
            )
        );
    }

    libpqsrv_PQclear(res);
}

/*
 * Return PID of remote backend process.
 */
unsafe extern "C" fn libpqrcv_get_backend_pid(conn: *mut pg_sys::WalReceiverConn) -> pid_t {
    let conn: *mut WalReceiverConn = conn as *mut WalReceiverConn;
    return PQbackendPID((*conn).streamConn) as pid_t;
}

/*
 * Convert tuple query result to tuplestore.
 */
unsafe fn libpqrcv_processTuples(
    pgres: *mut libpqsrv_PGresult,
    walres: *mut WalRcvExecResult,
    nRetTypes: c_int,
    retTypes: *const Oid,
) {
    pg_func!(libpqrcv_processTuples);
    let mut tupn: c_int;
    let mut coln: c_int;
    let nfields: c_int = libpqsrv_PQnfields(pgres);
    let mut tuple: HeapTuple;
    let attinmeta: *mut AttInMetadata;
    let rowcontext: MemoryContext;
    let mut oldcontext: MemoryContext;

    /* Make sure we got expected number of fields. */
    if nfields != nRetTypes {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("invalid query response"),
            errdetail!("Expected %d fields, got %d fields.", nRetTypes, nfields)
        );
    }

    (*walres).tuplestore = tuplestore_begin_heap(true, false, work_mem);

    /* Create tuple descriptor corresponding to expected result. */
    (*walres).tupledesc = CreateTemplateTupleDesc(nRetTypes);
    coln = 0;
    while coln < nRetTypes {
        /* coln < nRetTypes, a count of columns, so coln + 1 cannot overflow */
        TupleDescInitEntry(
            (*walres).tupledesc,
            ((coln as AttrNumber) as c_int + 1) as AttrNumber,
            libpqsrv_PQfname(pgres, coln),
            *retTypes.offset(coln as isize),
            -1,
            0,
        );
        coln += 1;
    }
    TupleDescFinalize((*walres).tupledesc);
    attinmeta = TupleDescGetAttInMetadata((*walres).tupledesc);

    /* No point in doing more here if there were no tuples returned. */
    if libpqsrv_PQntuples(pgres) == 0 {
        return;
    }

    /* Create temporary context for local allocations. */
    rowcontext = AllocSetContextCreate(
        CurrentMemoryContext,
        c"libpqrcv query result context",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    /* Process returned rows. */
    tupn = 0;
    while tupn < libpqsrv_PQntuples(pgres) {
        let mut cstrs: MaybeUninit<[*mut c_char; MaxTupleAttributeNumber as usize]> =
            MaybeUninit::uninit();
        let cstrs_p: *mut *mut c_char = cstrs.as_mut_ptr().cast::<*mut c_char>();

        CHECK_FOR_INTERRUPTS();

        /* Do the allocations in temporary context. */
        oldcontext = MemoryContextSwitchTo(rowcontext);

        /*
         * Fill cstrs with null-terminated strings of column values.
         */
        coln = 0;
        while coln < nfields {
            if libpqsrv_PQgetisnull(pgres, tupn, coln) != 0 {
                *cstrs_p.offset(coln as isize) = ptr::null_mut();
            } else {
                *cstrs_p.offset(coln as isize) = libpqsrv_PQgetvalue(pgres, tupn, coln);
            }
            coln += 1;
        }

        /* Convert row to a tuple, and add it to the tuplestore */
        tuple = BuildTupleFromCStrings(attinmeta, cstrs_p);
        tuplestore_puttuple((*walres).tuplestore, tuple);

        /* Clean up */
        MemoryContextSwitchTo(oldcontext);
        MemoryContextReset(rowcontext);
        tupn += 1;
    }

    MemoryContextDelete(rowcontext);
}

/*
 * Public interface for sending generic queries (and commands).
 *
 * This can only be called from process connected to database.
 */
unsafe extern "C" fn libpqrcv_exec(
    conn: *mut pg_sys::WalReceiverConn,
    query: *const c_char,
    nRetTypes: c_int,
    retTypes: *const Oid,
) -> *mut WalRcvExecResult {
    pg_func!(libpqrcv_exec);
    let conn: *mut WalReceiverConn = conn as *mut WalReceiverConn;
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
    let mut pgres: *mut libpqsrv_PGresult = ptr::null_mut();
    let walres: *mut WalRcvExecResult = palloc0_object::<WalRcvExecResult>();
    let diag_sqlstate: *mut c_char;

    if MyDatabaseId == InvalidOid {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("the query interface requires a database connection")
        );
    }

    pgres = libpqsrv_exec(
        (*conn).streamConn,
        query,
        WAIT_EVENT_LIBPQWALRECEIVER_RECEIVE as uint32,
    );

    match libpqsrv_PQresultStatus(pgres) {
        PGRES_TUPLES_OK | PGRES_SINGLE_TUPLE | PGRES_TUPLES_CHUNK => {
            (*walres).status = WALRCV_OK_TUPLES;
            libpqrcv_processTuples(pgres, walres, nRetTypes, retTypes);
        }

        PGRES_COPY_IN => {
            (*walres).status = WALRCV_OK_COPY_IN;
        }

        PGRES_COPY_OUT => {
            (*walres).status = WALRCV_OK_COPY_OUT;
        }

        PGRES_COPY_BOTH => {
            (*walres).status = WALRCV_OK_COPY_BOTH;
        }

        PGRES_COMMAND_OK => {
            (*walres).status = WALRCV_OK_COMMAND;
        }

        /* Empty query is considered error. */
        PGRES_EMPTY_QUERY => {
            (*walres).status = WALRCV_ERROR;
            (*walres).err = gettext(c"empty query".as_ptr());
        }

        PGRES_PIPELINE_SYNC | PGRES_PIPELINE_ABORTED => {
            (*walres).status = WALRCV_ERROR;
            (*walres).err = gettext(c"unexpected pipeline mode".as_ptr());
        }

        PGRES_NONFATAL_ERROR | PGRES_FATAL_ERROR | PGRES_BAD_RESPONSE => {
            (*walres).status = WALRCV_ERROR;
            (*walres).err = pchomp(PQerrorMessage((*conn).streamConn));
            diag_sqlstate = libpqsrv_PQresultErrorField(pgres, PG_DIAG_SQLSTATE as c_int);
            if !diag_sqlstate.is_null() {
                (*walres).sqlstate = MAKE_SQLSTATE(
                    *diag_sqlstate.offset(0) as c_int,
                    *diag_sqlstate.offset(1) as c_int,
                    *diag_sqlstate.offset(2) as c_int,
                    *diag_sqlstate.offset(3) as c_int,
                    *diag_sqlstate.offset(4) as c_int,
                );
            }
        }

        _ => {}
    }

    libpqsrv_PQclear(pgres);

    return walres;
}

/*
 * Given a List of strings, return it as single comma separated
 * string, quoting identifiers as needed.
 *
 * This is essentially the reverse of SplitIdentifierString.
 *
 * The caller should pfree the result.
 */
unsafe fn stringlist_to_identifierstr(strings: *mut List) -> *mut c_char {
    let mut lc: *mut ListCell;
    /* uninitialized in the C */
    let mut res: StringInfoData = core::mem::zeroed();
    let mut first: bool = true;

    initStringInfo(&raw mut res);

    foreach!(lc, strings, {
        let val: *mut c_char = strVal(*lfirst(lc));

        if first {
            first = false;
        } else {
            appendStringInfoChar(&raw mut res, b',' as c_char);
        }
        appendQuotedIdentifier(&raw mut res, val);
    });

    return res.data;
}
