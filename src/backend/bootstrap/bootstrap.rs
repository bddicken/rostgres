/*-------------------------------------------------------------------------
 *
 * bootstrap.rs
 *	  routines to support running postgres in 'bootstrap' mode
 *	bootstrap mode is used to create the initial template database
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/bootstrap/bootstrap.rs
 *
 * Ported from bootstrap.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{offset_of, size_of};
use core::ptr::{null, null_mut};

use pg_sys::libc::{abort, memcpy, memmove, strcmp, strlen, strncmp};
use pg_sys::*;

pg_check_decl!(BootstrapModeMain(_, _, _));
pg_check_decl!(boot_openrel(_));
pg_check_decl!(closerel(_));
pg_check_decl!(DefineAttr(_, _, _, _));
pg_check_decl!(InsertOneTuple());
pg_check_decl!(InsertOneValue(_, _));
pg_check_decl!(InsertOneNull(_));
pg_check_decl!(boot_get_type_io_data(_, _, _, _, _, _, _, _, _));
pg_check_decl!(boot_get_role_oid(_));
pg_check_decl!(index_register(_, _, _));
pg_check_decl!(build_indices());

/* ----------------
 *		global variables
 * ----------------
 */

/* uninitialized in the C: a tentative definition, so NULL */
#[unsafe(no_mangle)]
pub static mut boot_reldesc: Relation = null_mut(); /* current relation descriptor */

/* uninitialized in the C: a tentative definition, so all NULL */
#[unsafe(no_mangle)]
pub static mut attrtypes: [Form_pg_attribute; MAXATTR as usize] = [null_mut(); MAXATTR as usize]; /* points to attribute info */
/* uninitialized in the C: a tentative definition, so zero */
#[unsafe(no_mangle)]
pub static mut numattr: c_int = 0; /* number of attributes for cur. rel */

/// `attrtypes[i]` as an lvalue: the address of the element, computed as the
/// C's subscript is, without a bounds check.
#[inline(always)]
unsafe fn attrtypes_at(i: c_int) -> *mut Form_pg_attribute {
    (&raw mut attrtypes)
        .cast::<Form_pg_attribute>()
        .offset(i as isize)
}

/*
 * Basic information associated with each type.  This is used before
 * pg_type is filled, so it has to cover the datatypes used as column types
 * in the core "bootstrapped" catalogs.
 *
 *		XXX several of these input/output functions do catalog scans
 *			(e.g., F_REGPROCIN scans pg_proc).  this obviously creates some
 *			order dependencies in the catalog creation process.
 */
#[repr(C)]
struct typinfo {
    name: [c_char; NAMEDATALEN as usize],
    oid: Oid,
    elem: Oid,
    len: int16,
    byval: bool,
    align: c_char,
    storage: c_char,
    collation: Oid,
    inproc: Oid,
    outproc: Oid,
}

/* layout of the C's struct, from a C program built against 19.0's headers */
const _: () = assert!(
    size_of::<typinfo>() == 92
        && offset_of!(typinfo, oid) == 64
        && offset_of!(typinfo, elem) == 68
        && offset_of!(typinfo, len) == 72
        && offset_of!(typinfo, byval) == 74
        && offset_of!(typinfo, align) == 75
        && offset_of!(typinfo, storage) == 76
        && offset_of!(typinfo, collation) == 80
        && offset_of!(typinfo, inproc) == 84
        && offset_of!(typinfo, outproc) == 88
);

/// The `char name[NAMEDATALEN]` member initialized from a string literal:
/// the literal's bytes, then zeros to the end of the array.
const fn typname(s: &[u8]) -> [c_char; NAMEDATALEN as usize] {
    let mut r: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];
    let mut i: usize = 0;
    while i < s.len() {
        r[i] = s[i] as c_char;
        i += 1;
    }
    r
}

/// One row of TypInfo[], with the conversions the C's initializer applies
/// to each member: the OID macros are ints, the TYPALIGN_ and TYPSTORAGE_
/// macros char literals.
#[allow(clippy::too_many_arguments)]
const fn ti(
    name: &[u8],
    oid: c_int,
    elem: c_int,
    len: c_int,
    byval: bool,
    align: u8,
    storage: u8,
    collation: Oid,
    inproc: c_int,
    outproc: c_int,
) -> typinfo {
    typinfo {
        name: typname(name),
        oid: oid as Oid,
        elem: elem as Oid,
        len: len as int16,
        byval,
        align: align as c_char,
        storage: storage as c_char,
        collation,
        inproc: inproc as Oid,
        outproc: outproc as Oid,
    }
}

#[rustfmt::skip]
static TypInfo: [typinfo; 23] = [
    ti(b"bool", BOOLOID, 0, 1, true, TYPALIGN_CHAR, TYPSTORAGE_PLAIN, InvalidOid,
    F_BOOLIN, F_BOOLOUT),
    ti(b"bytea", BYTEAOID, 0, -1, false, TYPALIGN_INT, TYPSTORAGE_EXTENDED, InvalidOid,
    F_BYTEAIN, F_BYTEAOUT),
    ti(b"char", CHAROID, 0, 1, true, TYPALIGN_CHAR, TYPSTORAGE_PLAIN, InvalidOid,
    F_CHARIN, F_CHAROUT),
    ti(b"cstring", CSTRINGOID, 0, -2, false, TYPALIGN_CHAR, TYPSTORAGE_PLAIN, InvalidOid,
    F_CSTRING_IN, F_CSTRING_OUT),
    ti(b"int2", INT2OID, 0, 2, true, TYPALIGN_SHORT, TYPSTORAGE_PLAIN, InvalidOid,
    F_INT2IN, F_INT2OUT),
    ti(b"int4", INT4OID, 0, 4, true, TYPALIGN_INT, TYPSTORAGE_PLAIN, InvalidOid,
    F_INT4IN, F_INT4OUT),
    ti(b"int8", INT8OID, 0, 8, true, TYPALIGN_DOUBLE, TYPSTORAGE_PLAIN, InvalidOid,
    F_INT8IN, F_INT8OUT),
    ti(b"float4", FLOAT4OID, 0, 4, true, TYPALIGN_INT, TYPSTORAGE_PLAIN, InvalidOid,
    F_FLOAT4IN, F_FLOAT4OUT),
    ti(b"float8", FLOAT8OID, 0, 8, true, TYPALIGN_DOUBLE, TYPSTORAGE_PLAIN, InvalidOid,
    F_FLOAT8IN, F_FLOAT8OUT),
    ti(b"name", NAMEOID, CHAROID, NAMEDATALEN, false, TYPALIGN_CHAR, TYPSTORAGE_PLAIN, C_COLLATION_OID as Oid,
    F_NAMEIN, F_NAMEOUT),
    ti(b"regproc", REGPROCOID, 0, 4, true, TYPALIGN_INT, TYPSTORAGE_PLAIN, InvalidOid,
    F_REGPROCIN, F_REGPROCOUT),
    ti(b"text", TEXTOID, 0, -1, false, TYPALIGN_INT, TYPSTORAGE_EXTENDED, DEFAULT_COLLATION_OID as Oid,
    F_TEXTIN, F_TEXTOUT),
    ti(b"jsonb", JSONBOID, 0, -1, false, TYPALIGN_INT, TYPSTORAGE_EXTENDED, InvalidOid,
    F_JSONB_IN, F_JSONB_OUT),
    ti(b"oid", OIDOID, 0, 4, true, TYPALIGN_INT, TYPSTORAGE_PLAIN, InvalidOid,
    F_OIDIN, F_OIDOUT),
    ti(b"aclitem", ACLITEMOID, 0, 16, false, TYPALIGN_DOUBLE, TYPSTORAGE_PLAIN, InvalidOid,
    F_ACLITEMIN, F_ACLITEMOUT),
    ti(b"pg_node_tree", PG_NODE_TREEOID, 0, -1, false, TYPALIGN_INT, TYPSTORAGE_EXTENDED, DEFAULT_COLLATION_OID as Oid,
    F_PG_NODE_TREE_IN, F_PG_NODE_TREE_OUT),
    ti(b"int2vector", INT2VECTOROID, INT2OID, -1, false, TYPALIGN_INT, TYPSTORAGE_PLAIN, InvalidOid,
    F_INT2VECTORIN, F_INT2VECTOROUT),
    ti(b"oidvector", OIDVECTOROID, OIDOID, -1, false, TYPALIGN_INT, TYPSTORAGE_PLAIN, InvalidOid,
    F_OIDVECTORIN, F_OIDVECTOROUT),
    ti(b"_int4", INT4ARRAYOID, INT4OID, -1, false, TYPALIGN_INT, TYPSTORAGE_EXTENDED, InvalidOid,
    F_ARRAY_IN, F_ARRAY_OUT),
    ti(b"_text", TEXTARRAYOID, TEXTOID, -1, false, TYPALIGN_INT, TYPSTORAGE_EXTENDED, DEFAULT_COLLATION_OID as Oid,
    F_ARRAY_IN, F_ARRAY_OUT),
    ti(b"_oid", OIDARRAYOID, OIDOID, -1, false, TYPALIGN_INT, TYPSTORAGE_EXTENDED, InvalidOid,
    F_ARRAY_IN, F_ARRAY_OUT),
    ti(b"_char", CHARARRAYOID, CHAROID, -1, false, TYPALIGN_INT, TYPSTORAGE_EXTENDED, InvalidOid,
    F_ARRAY_IN, F_ARRAY_OUT),
    ti(b"_aclitem", ACLITEMARRAYOID, ACLITEMOID, -1, false, TYPALIGN_DOUBLE, TYPSTORAGE_EXTENDED, InvalidOid,
    F_ARRAY_IN, F_ARRAY_OUT),
];

/* sizeof(TypInfo) / sizeof(struct typinfo): a size_t converted to int */
static n_types: c_int = (size_of::<[typinfo; 23]>() / size_of::<typinfo>()) as c_int;

/// `TypInfo[i]`: the element's address, computed as the C's subscript is.
#[inline(always)]
unsafe fn TypInfo_at(i: c_int) -> *const typinfo {
    TypInfo.as_ptr().offset(i as isize)
}

#[repr(C)]
struct typmap {
    /* a hack */
    am_oid: Oid,
    am_typ: FormData_pg_type,
}

/* layout of the C's struct (64-bit), as above */
const _: () = assert!(size_of::<typmap>() == 152 && offset_of!(typmap, am_typ) == 4);

static mut Typ: *mut List = NIL; /* List of struct typmap* */
static mut Ap: *mut typmap = null_mut();

/*
 * Basic information about built-in roles.
 *
 * Presently, this need only list roles that are mentioned in aclitem arrays
 * in the catalog .dat files.  We might as well list everything that is in
 * pg_authid.dat, since there aren't that many.  Like pg_authid.dat, we
 * represent the bootstrap superuser's name as "POSTGRES", even though it
 * (probably) won't be that in the finished installation; this means aclitem
 * entries in .dat files must spell it like that.
 */
#[repr(C)]
struct rolinfo {
    rolname: *const c_char,
    oid: Oid,
}

/* layout of the C's struct (64-bit), as above */
const _: () = assert!(size_of::<rolinfo>() == 16 && offset_of!(rolinfo, oid) == 8);

/* the table is read-only; its pointers are to string literals */
unsafe impl Sync for rolinfo {}

static RolInfo: [rolinfo; 17] = [
    rolinfo {
        rolname: c"POSTGRES".as_ptr(),
        oid: BOOTSTRAP_SUPERUSERID as Oid,
    },
    rolinfo {
        rolname: c"pg_database_owner".as_ptr(),
        oid: ROLE_PG_DATABASE_OWNER as Oid,
    },
    rolinfo {
        rolname: c"pg_read_all_data".as_ptr(),
        oid: ROLE_PG_READ_ALL_DATA as Oid,
    },
    rolinfo {
        rolname: c"pg_write_all_data".as_ptr(),
        oid: ROLE_PG_WRITE_ALL_DATA as Oid,
    },
    rolinfo {
        rolname: c"pg_monitor".as_ptr(),
        oid: ROLE_PG_MONITOR as Oid,
    },
    rolinfo {
        rolname: c"pg_read_all_settings".as_ptr(),
        oid: ROLE_PG_READ_ALL_SETTINGS as Oid,
    },
    rolinfo {
        rolname: c"pg_read_all_stats".as_ptr(),
        oid: ROLE_PG_READ_ALL_STATS as Oid,
    },
    rolinfo {
        rolname: c"pg_stat_scan_tables".as_ptr(),
        oid: ROLE_PG_STAT_SCAN_TABLES as Oid,
    },
    rolinfo {
        rolname: c"pg_read_server_files".as_ptr(),
        oid: ROLE_PG_READ_SERVER_FILES as Oid,
    },
    rolinfo {
        rolname: c"pg_write_server_files".as_ptr(),
        oid: ROLE_PG_WRITE_SERVER_FILES as Oid,
    },
    rolinfo {
        rolname: c"pg_execute_server_program".as_ptr(),
        oid: ROLE_PG_EXECUTE_SERVER_PROGRAM as Oid,
    },
    rolinfo {
        rolname: c"pg_signal_backend".as_ptr(),
        oid: ROLE_PG_SIGNAL_BACKEND as Oid,
    },
    rolinfo {
        rolname: c"pg_checkpoint".as_ptr(),
        oid: ROLE_PG_CHECKPOINT as Oid,
    },
    rolinfo {
        rolname: c"pg_maintain".as_ptr(),
        oid: ROLE_PG_MAINTAIN as Oid,
    },
    rolinfo {
        rolname: c"pg_use_reserved_connections".as_ptr(),
        oid: ROLE_PG_USE_RESERVED_CONNECTIONS as Oid,
    },
    rolinfo {
        rolname: c"pg_create_subscription".as_ptr(),
        oid: ROLE_PG_CREATE_SUBSCRIPTION as Oid,
    },
    rolinfo {
        rolname: c"pg_signal_autovacuum_worker".as_ptr(),
        oid: ROLE_PG_SIGNAL_AUTOVACUUM_WORKER as Oid,
    },
];

static mut values: [Datum; MAXATTR as usize] = [0; MAXATTR as usize]; /* current row's attribute values */
static mut Nulls: [bool; MAXATTR as usize] = [false; MAXATTR as usize];

/// `values[i]` as an lvalue: the element's address, computed as the C's
/// subscript is.
#[inline(always)]
unsafe fn values_at(i: c_int) -> *mut Datum {
    (&raw mut values).cast::<Datum>().offset(i as isize)
}

/// `Nulls[i]` as an lvalue: the element's address, computed as the C's
/// subscript is.
#[inline(always)]
unsafe fn Nulls_at(i: c_int) -> *mut bool {
    (&raw mut Nulls).cast::<bool>().offset(i as isize)
}

static mut nogc: MemoryContext = null_mut(); /* special no-gc mem context */

/*
 *	At bootstrap time, we first declare all the indices to be built, and
 *	then build them.  The IndexList structure stores enough information
 *	to allow us to build the indices after they've been declared.
 */

#[repr(C)]
struct IndexList {
    il_heap: Oid,
    il_ind: Oid,
    il_info: *mut IndexInfo,
    il_next: *mut IndexList,
}

/* layout of the C's struct (64-bit), as above */
const _: () = assert!(
    size_of::<IndexList>() == 24
        && offset_of!(IndexList, il_ind) == 4
        && offset_of!(IndexList, il_info) == 8
        && offset_of!(IndexList, il_next) == 16
);

static mut ILHead: *mut IndexList = null_mut();

/*
 * In shared memory checker mode, all we really want to do is create shared
 * memory and semaphores (just to prove we can do it with the current GUC
 * settings).  Since, in fact, that was already done by
 * CreateSharedMemoryAndSemaphores(), we have nothing more to do here.
 */
unsafe fn CheckerModeMain() {
    proc_exit(0);
}

/*
 *	 The main entry point for running the backend in bootstrap mode
 *
 *	 The bootstrap mode is used to initialize the template database.
 *	 The bootstrap backend doesn't speak SQL, but instead expects
 *	 commands in a special bootstrap language.
 *
 *	 When check_only is true, startup is done only far enough to verify that
 *	 the current configuration, particularly the passed in options pertaining
 *	 to shared memory sizing, options work (or at least do not cause an error
 *	 up to shared memory creation).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BootstrapModeMain(
    mut argc: c_int,
    mut argv: *mut *mut c_char,
    check_only: bool,
) {
    pg_func!(BootstrapModeMain);

    let mut i: c_int;
    let progname_: *mut c_char = *argv.add(0); /* "progname" in the C: a let binding cannot shadow the static */
    /* uninitialized in the C; pg_getopt_start() fills it in */
    let mut optctx: pg_getopt_ctx = core::mem::zeroed();
    let mut flag: c_int;
    let mut userDoption: *mut c_char = null_mut();
    let mut bootstrap_data_checksum_version: uint32 = PG_DATA_CHECKSUM_OFF as uint32;
    let mut scanner: yyscan_t = null_mut(); /* uninitialized in the C */

    Assert!(!IsUnderPostmaster);

    InitStandaloneProcess(*argv.add(0));

    /* Set defaults, to be overridden by explicit options below */
    InitializeGUCOptions();

    /* an initial --boot or --check should be present */
    Assert!(
        argc > 1
            && (strcmp(*argv.add(1), c"--boot".as_ptr()) == 0
                || strcmp(*argv.add(1), c"--check".as_ptr()) == 0)
    );
    argv = argv.add(1);
    argc -= 1;

    pg_getopt_start(&raw mut optctx, argc, argv, c"B:c:d:D:Fkr:X:-:".as_ptr());
    loop {
        flag = pg_getopt_next(&raw mut optctx);
        if flag == -1 {
            break;
        }
        match flag {
            x if x == b'B' as c_int => {
                SetConfigOption(
                    c"shared_buffers".as_ptr(),
                    optctx.optarg,
                    PGC_POSTMASTER,
                    PGC_S_ARGV,
                );
            }
            /* case '-': falls through to case 'c' */
            x if x == b'-' as c_int || x == b'c' as c_int => {
                if x == b'-' as c_int {
                    /*
                     * Error if the user misplaced a special must-be-first option
                     * for dispatching to a subprogram.  parse_dispatch_option()
                     * returns DISPATCH_POSTMASTER if it doesn't find a match, so
                     * error for anything else.
                     */
                    if parse_dispatch_option(optctx.optarg) != DISPATCH_POSTMASTER {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_SYNTAX_ERROR),
                            errmsg!("--%s must be first argument", optctx.optarg)
                        );
                    }

                    /* pg_fallthrough; */
                }
                {
                    let mut name: *mut c_char = null_mut();
                    let mut value: *mut c_char = null_mut();

                    ParseLongOption(optctx.optarg, &raw mut name, &raw mut value);
                    if value.is_null() {
                        if flag == b'-' as c_int {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_SYNTAX_ERROR),
                                errmsg!("--%s requires a value", optctx.optarg)
                            );
                        } else {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_SYNTAX_ERROR),
                                errmsg!("-c %s requires a value", optctx.optarg)
                            );
                        }
                    }

                    SetConfigOption(name, value, PGC_POSTMASTER, PGC_S_ARGV);
                    pfree(name.cast());
                    pfree(value.cast());
                }
            }
            x if x == b'D' as c_int => {
                userDoption = pstrdup(optctx.optarg);
            }
            x if x == b'd' as c_int => {
                /* Turn on debugging for the bootstrap process. */
                let debugstr: *mut c_char;

                debugstr = psprintf!("debug%s", optctx.optarg);
                SetConfigOption(
                    c"log_min_messages".as_ptr(),
                    debugstr,
                    PGC_POSTMASTER,
                    PGC_S_ARGV,
                );
                SetConfigOption(
                    c"client_min_messages".as_ptr(),
                    debugstr,
                    PGC_POSTMASTER,
                    PGC_S_ARGV,
                );
                pfree(debugstr.cast());
            }
            x if x == b'F' as c_int => {
                SetConfigOption(
                    c"fsync".as_ptr(),
                    c"false".as_ptr(),
                    PGC_POSTMASTER,
                    PGC_S_ARGV,
                );
            }
            x if x == b'k' as c_int => {
                bootstrap_data_checksum_version = PG_DATA_CHECKSUM_VERSION as uint32;
            }
            x if x == b'r' as c_int => {
                strlcpy(
                    (&raw mut OutputFileName).cast::<c_char>(),
                    optctx.optarg,
                    MAXPGPATH as _,
                );
            }
            x if x == b'X' as c_int => {
                SetConfigOption(
                    c"wal_segment_size".as_ptr(),
                    optctx.optarg,
                    PGC_INTERNAL,
                    PGC_S_DYNAMIC_DEFAULT,
                );
            }
            _ => {
                write_stderr!("Try \"%s --help\" for more information.\n", progname_);
                proc_exit(1);
            }
        }
    }

    if argc != optctx.optind {
        write_stderr!("%s: invalid command-line arguments\n", progname_);
        proc_exit(1);
    }

    /* Acquire configuration parameters */
    if !SelectConfigFiles(userDoption, progname_) {
        proc_exit(1);
    }

    /*
     * Validate we have been given a reasonable-looking DataDir and change
     * into it
     */
    checkDataDir();
    ChangeToDataDir();

    CreateDataDirLockFile(false);

    SetProcessingMode(BootstrapProcessing);
    IgnoreSystemIndexes = true;

    RegisterBuiltinShmemCallbacks();

    InitializeMaxBackends();

    /*
     * Even though bootstrapping runs in single-process mode, initialize
     * postmaster child slots array so that --check can detect running out of
     * shared memory or other resources if max_connections is set too high.
     */
    InitPostmasterChildSlots();

    InitializeFastPathLocks();

    ShmemCallRequestCallbacks();
    CreateSharedMemoryAndSemaphores();

    /*
     * Estimate number of openable files.  This is essential too in --check
     * mode, because on some platforms semaphores count as open files.
     */
    set_max_safe_fds();

    /*
     * XXX: It might make sense to move this into its own function at some
     * point. Right now it seems like it'd cause more code duplication than
     * it's worth.
     */
    if check_only {
        SetProcessingMode(NormalProcessing);
        CheckerModeMain();
        abort();
    }

    /*
     * Do backend-like initialization for bootstrap mode
     */
    InitProcess();

    BaseInit();

    bootstrap_signals();
    BootStrapXLOG(bootstrap_data_checksum_version);

    /*
     * To ensure that src/common/link-canary.c is linked into the backend, we
     * must call it from somewhere.  Here is as good as anywhere.
     */
    if pg_link_canary_is_frontend() {
        elog!(ERROR, "backend is incorrectly linked to frontend functions");
    }

    InitPostgres(null(), InvalidOid, null(), InvalidOid, 0, null_mut());

    /* Initialize stuff for bootstrap-file processing */
    i = 0;
    while i < MAXATTR {
        *attrtypes_at(i) = null_mut();
        *Nulls_at(i) = false;
        i += 1;
    }

    if boot_yylex_init(&raw mut scanner) != 0 {
        elog!(ERROR, "yylex_init() failed: %m");
    }

    /*
     * Process bootstrap input.
     */
    StartTransactionCommand();
    boot_yyparse(scanner);
    CommitTransactionCommand();

    /*
     * We should now know about all mapped relations, so it's okay to write
     * out the initial relation mapping files.
     */
    RelationMapFinishBootstrap();

    /* Clean up and exit */
    cleanup();
    proc_exit(0);
}

/* ----------------------------------------------------------------
 *						misc functions
 * ----------------------------------------------------------------
 */

/*
 * Set up signal handling for a bootstrap process
 */
unsafe fn bootstrap_signals() {
    Assert!(!IsUnderPostmaster);

    /*
     * We don't actually need any non-default signal handling in bootstrap
     * mode; "curl up and die" is a sufficient response for all these cases.
     * Let's set that handling explicitly, as documentation if nothing else.
     */
    pqsignal(SIGHUP, PG_SIG_DFL());
    pqsignal(SIGINT, PG_SIG_DFL());
    pqsignal(SIGTERM, PG_SIG_DFL());
    pqsignal(SIGQUIT, PG_SIG_DFL());
}

/* ----------------------------------------------------------------
 *				MANUAL BACKEND INTERACTIVE INTERFACE COMMANDS
 * ----------------------------------------------------------------
 */

/* ----------------
 *		boot_openrel
 *
 * Execute BKI OPEN command.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn boot_openrel(relname: *mut c_char) {
    pg_func!(boot_openrel);

    let mut i: c_int;

    if strlen(relname) >= NAMEDATALEN as usize {
        *relname.add((NAMEDATALEN - 1) as usize) = b'\0' as c_char;
    }

    /*
     * pg_type must be filled before any OPEN command is executed, hence we
     * can now populate Typ if we haven't yet.
     */
    if Typ == NIL {
        populate_typ_list();
    }

    if !boot_reldesc.is_null() {
        closerel(null_mut());
    }

    elog!(
        DEBUG4,
        "open relation %s, attrsize %d",
        relname,
        ATTRIBUTE_FIXED_PART_SIZE as c_int
    );

    boot_reldesc = table_openrv(makeRangeVar(null_mut(), relname, -1), NoLock as LOCKMODE);
    numattr = RelationGetNumberOfAttributes(boot_reldesc) as c_int;
    i = 0;
    while i < numattr {
        if (*attrtypes_at(i)).is_null() {
            *attrtypes_at(i) = AllocateAttribute();
        }
        memmove(
            (*attrtypes_at(i)).cast::<c_void>(),
            TupleDescAttr((*boot_reldesc).rd_att, i).cast::<c_void>(),
            ATTRIBUTE_FIXED_PART_SIZE,
        );

        {
            let at: Form_pg_attribute = *attrtypes_at(i);

            elog!(
                DEBUG4,
                "create attribute %d name %s len %d num %d type %u",
                i,
                NameStr(&raw const (*at).attname),
                (*at).attlen as c_int,
                (*at).attnum as c_int,
                (*at).atttypid
            );
        }
        i += 1;
    }
}

/* ----------------
 *		closerel
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn closerel(relname: *mut c_char) {
    pg_func!(closerel);

    if !relname.is_null() {
        if !boot_reldesc.is_null() {
            if strcmp(RelationGetRelationName(boot_reldesc), relname) != 0 {
                elog!(
                    ERROR,
                    "close of %s when %s was expected",
                    relname,
                    RelationGetRelationName(boot_reldesc)
                );
            }
        } else {
            elog!(ERROR, "close of %s before any relation was opened", relname);
        }
    }

    if boot_reldesc.is_null() {
        elog!(ERROR, "no open relation to close");
    } else {
        elog!(
            DEBUG4,
            "close relation %s",
            RelationGetRelationName(boot_reldesc)
        );
        table_close(boot_reldesc, NoLock as LOCKMODE);
        boot_reldesc = null_mut();
    }
}

/* ----------------
 * DEFINEATTR()
 *
 * define a <field,type> pair
 * if there are n fields in a relation to be created, this routine
 * will be called n times
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DefineAttr(
    name: *mut c_char,
    type_: *mut c_char,
    attnum: c_int,
    nullness: c_int,
) {
    pg_func!(DefineAttr);

    let typeoid: Oid;

    if !boot_reldesc.is_null() {
        elog!(WARNING, "no open relations allowed with CREATE command");
        closerel(null_mut());
    }

    if (*attrtypes_at(attnum)).is_null() {
        *attrtypes_at(attnum) = AllocateAttribute();
    }
    MemSet(*attrtypes_at(attnum), 0, ATTRIBUTE_FIXED_PART_SIZE);

    namestrcpy(&raw mut (**attrtypes_at(attnum)).attname, name);
    elog!(
        DEBUG4,
        "column %s %s",
        NameStr(&raw const (**attrtypes_at(attnum)).attname),
        type_
    );
    /* attnum < MAXATTR (bootparse.y checks numattr), so attnum + 1 fits */
    (**attrtypes_at(attnum)).attnum = (attnum + 1) as int16;

    typeoid = gettype(type_);

    if Typ != NIL {
        (**attrtypes_at(attnum)).atttypid = (*Ap).am_oid;
        (**attrtypes_at(attnum)).attlen = (*Ap).am_typ.typlen;
        (**attrtypes_at(attnum)).attbyval = (*Ap).am_typ.typbyval;
        (**attrtypes_at(attnum)).attalign = (*Ap).am_typ.typalign;
        (**attrtypes_at(attnum)).attstorage = (*Ap).am_typ.typstorage;
        (**attrtypes_at(attnum)).attcompression = InvalidCompressionMethod as c_char;
        (**attrtypes_at(attnum)).attcollation = (*Ap).am_typ.typcollation;
        /* if an array type, assume 1-dimensional attribute */
        if (*Ap).am_typ.typelem != InvalidOid && (*Ap).am_typ.typlen < 0 {
            (**attrtypes_at(attnum)).attndims = 1;
        } else {
            (**attrtypes_at(attnum)).attndims = 0;
        }
    } else {
        /* typeoid is an index into TypInfo[] here; see gettype() */
        (**attrtypes_at(attnum)).atttypid = (*TypInfo_at(typeoid as c_int)).oid;
        (**attrtypes_at(attnum)).attlen = (*TypInfo_at(typeoid as c_int)).len;
        (**attrtypes_at(attnum)).attbyval = (*TypInfo_at(typeoid as c_int)).byval;
        (**attrtypes_at(attnum)).attalign = (*TypInfo_at(typeoid as c_int)).align;
        (**attrtypes_at(attnum)).attstorage = (*TypInfo_at(typeoid as c_int)).storage;
        (**attrtypes_at(attnum)).attcompression = InvalidCompressionMethod as c_char;
        (**attrtypes_at(attnum)).attcollation = (*TypInfo_at(typeoid as c_int)).collation;
        /* if an array type, assume 1-dimensional attribute */
        if (*TypInfo_at(typeoid as c_int)).elem != InvalidOid && (**attrtypes_at(attnum)).attlen < 0
        {
            (**attrtypes_at(attnum)).attndims = 1;
        } else {
            (**attrtypes_at(attnum)).attndims = 0;
        }
    }

    /*
     * If a system catalog column is collation-aware, force it to use C
     * collation, so that its behavior is independent of the database's
     * collation.  This is essential to allow template0 to be cloned with a
     * different database collation.
     */
    if OidIsValid((**attrtypes_at(attnum)).attcollation) {
        (**attrtypes_at(attnum)).attcollation = C_COLLATION_OID as Oid;
    }

    (**attrtypes_at(attnum)).atttypmod = -1;
    (**attrtypes_at(attnum)).attislocal = true;

    if nullness == BOOTCOL_NULL_FORCE_NOT_NULL {
        (**attrtypes_at(attnum)).attnotnull = true;
    } else if nullness == BOOTCOL_NULL_FORCE_NULL {
        (**attrtypes_at(attnum)).attnotnull = false;
    } else {
        Assert!(nullness == BOOTCOL_NULL_AUTO);

        /*
         * Mark as "not null" if type is fixed-width and prior columns are
         * likewise fixed-width and not-null.  This corresponds to case where
         * column can be accessed directly via C struct declaration.
         */
        if (**attrtypes_at(attnum)).attlen > 0 {
            let mut i: c_int;

            /* check earlier attributes */
            i = 0;
            while i < attnum {
                if (**attrtypes_at(i)).attlen <= 0 || !(**attrtypes_at(i)).attnotnull {
                    break;
                }
                i += 1;
            }
            if i == attnum {
                (**attrtypes_at(attnum)).attnotnull = true;
            }
        }
    }
}

/* ----------------
 *		InsertOneTuple
 *
 * If objectid is not zero, it is a specific OID to assign to the tuple.
 * Otherwise, an OID will be assigned (if necessary) by heap_insert.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InsertOneTuple() {
    pg_func!(InsertOneTuple);

    let tuple: HeapTuple;
    let tupDesc: TupleDesc;
    let mut i: c_int;

    elog!(DEBUG4, "inserting row with %d columns", numattr);

    tupDesc = CreateTupleDesc(numattr, (&raw mut attrtypes).cast::<Form_pg_attribute>());
    tuple = heap_form_tuple(
        tupDesc,
        (&raw const values).cast::<Datum>(),
        (&raw const Nulls).cast::<bool>(),
    );
    pfree(tupDesc.cast()); /* just free's tupDesc, not the attrtypes */

    simple_heap_insert(boot_reldesc, tuple);
    heap_freetuple(tuple);
    elog!(DEBUG4, "row inserted");

    /*
     * Reset null markers for next tuple
     */
    i = 0;
    while i < numattr {
        *Nulls_at(i) = false;
        i += 1;
    }
}

/* ----------------
 *		InsertOneValue
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InsertOneValue(value: *mut c_char, i: c_int) {
    pg_func!(InsertOneValue);

    let attr: Form_pg_attribute;
    let typoid: Oid;
    let mut typlen: int16 = 0;
    let mut typbyval: bool = false;
    let mut typalign: c_char = 0;
    let mut typdelim: c_char = 0;
    let mut typioparam: Oid = InvalidOid;
    let mut typinput: Oid = InvalidOid;
    let mut typoutput: Oid = InvalidOid;
    let mut typcollation: Oid = InvalidOid;

    Assert!(i >= 0 && i < MAXATTR);

    elog!(DEBUG4, "inserting column %d value \"%s\"", i, value);

    attr = TupleDescAttr(RelationGetDescr(boot_reldesc), i);
    typoid = (*attr).atttypid;

    boot_get_type_io_data(
        typoid,
        &raw mut typlen,
        &raw mut typbyval,
        &raw mut typalign,
        &raw mut typdelim,
        &raw mut typioparam,
        &raw mut typinput,
        &raw mut typoutput,
        &raw mut typcollation,
    );

    /*
     * pg_node_tree values can't be inserted normally (pg_node_tree_in would
     * just error out), so provide special cases for such columns that we
     * would like to fill during bootstrap.
     */
    if typoid == PG_NODE_TREEOID as Oid {
        /* pg_proc.proargdefaults */
        if RelationGetRelid(boot_reldesc) == ProcedureRelationId as Oid
            && i == Anum_pg_proc_proargdefaults - 1
        {
            InsertOneProargdefaultsValue(value);
        } else {
            /* maybe other cases later */
            elog!(
                ERROR,
                "can't handle pg_node_tree input for %s.%s",
                RelationGetRelationName(boot_reldesc),
                NameStr(&raw const (*attr).attname)
            );
        }
    } else {
        /* Normal case */
        *values_at(i) = OidInputFunctionCall(typinput, value, typioparam, -1);
    }

    /*
     * We use ereport not elog here so that parameters aren't evaluated unless
     * the message is going to be printed, which generally it isn't
     */
    ereport!(
        DEBUG4,
        errmsg_internal!(
            "inserted -> %s",
            OidOutputFunctionCall(typoutput, *values_at(i))
        )
    );
}

/* ----------------
 *		InsertOneProargdefaultsValue
 *
 * In general, proargdefaults can be a list of any expressions, but
 * for bootstrap we only support a list of Const nodes.  The input
 * has the form of a text array, and we feed non-null elements to the
 * typinput functions for the appropriate parameters.
 * ----------------
 */
unsafe fn InsertOneProargdefaultsValue(value: *mut c_char) {
    pg_func!(InsertOneProargdefaultsValue);

    let pronargs: c_int;
    let proargtypes: *mut oidvector;
    let arrayval: Datum;
    let mut array_datums: *mut Datum = null_mut();
    let mut array_nulls: *mut bool = null_mut();
    let mut array_count: c_int = 0;
    let mut proargdefaults: *mut List;
    let nodestring: *mut c_char;

    /* The pg_proc columns we need to use must have been filled already */
    const _: () = assert!(
        Anum_pg_proc_pronargs < Anum_pg_proc_proargdefaults,
        "pronargs must come before proargdefaults"
    );
    const _: () = assert!(
        Anum_pg_proc_pronargdefaults < Anum_pg_proc_proargdefaults,
        "pronargdefaults must come before proargdefaults"
    );
    const _: () = assert!(
        Anum_pg_proc_proargtypes < Anum_pg_proc_proargdefaults,
        "proargtypes must come before proargdefaults"
    );
    if *Nulls_at(Anum_pg_proc_pronargs - 1) {
        elog!(ERROR, "pronargs must not be null");
    }
    if *Nulls_at(Anum_pg_proc_proargtypes - 1) {
        elog!(ERROR, "proargtypes must not be null");
    }
    pronargs = DatumGetInt16(*values_at(Anum_pg_proc_pronargs - 1)) as c_int;
    proargtypes = DatumGetPointer(*values_at(Anum_pg_proc_proargtypes - 1)).cast::<oidvector>();
    Assert!(pronargs == (*proargtypes).dim1);

    /* Parse the input string as an array value, then deconstruct to Datums */
    arrayval = OidFunctionCall3(
        F_ARRAY_IN as Oid,
        CStringGetDatum(value),
        ObjectIdGetDatum(CSTRINGOID as Oid),
        Int32GetDatum(-1),
    );
    deconstruct_array_builtin(
        DatumGetArrayTypeP(arrayval),
        CSTRINGOID as Oid,
        &raw mut array_datums,
        &raw mut array_nulls,
        &raw mut array_count,
    );

    /* The values should correspond to the last N argtypes */
    if array_count > pronargs {
        elog!(ERROR, "too many proargdefaults entries");
    }

    /* Build the List of Const nodes */
    proargdefaults = NIL;
    let mut i: c_int = 0;
    while i < array_count {
        /*
         * 0 <= i < array_count <= pronargs, so the subscript is in
         * [0, pronargs) and cannot overflow.
         */
        let argtype: Oid = *(&raw const (*proargtypes).values)
            .cast::<Oid>()
            .offset((pronargs - array_count + i) as isize);
        let mut typlen: int16 = 0;
        let mut typbyval: bool = false;
        let mut typalign: c_char = 0;
        let mut typdelim: c_char = 0;
        let mut typioparam: Oid = InvalidOid;
        let mut typinput: Oid = InvalidOid;
        let mut typoutput: Oid = InvalidOid;
        let mut typcollation: Oid = InvalidOid;
        let defval: Datum;
        let defnull: bool;
        let defConst: *mut Const;

        boot_get_type_io_data(
            argtype,
            &raw mut typlen,
            &raw mut typbyval,
            &raw mut typalign,
            &raw mut typdelim,
            &raw mut typioparam,
            &raw mut typinput,
            &raw mut typoutput,
            &raw mut typcollation,
        );

        defnull = *array_nulls.offset(i as isize);
        if defnull {
            defval = 0 as Datum;
        } else {
            defval = OidInputFunctionCall(
                typinput,
                DatumGetCString(*array_datums.offset(i as isize)),
                typioparam,
                -1,
            );
        }

        defConst = makeConst(
            argtype,
            -1, /* never any typmod */
            typcollation,
            typlen as c_int,
            defval,
            defnull,
            typbyval,
        );
        proargdefaults = lappend(proargdefaults, defConst.cast());
        i += 1;
    }

    /*
     * Flatten the List to a node-tree string, then convert to a text datum,
     * which is the storage representation of pg_node_tree.
     */
    nodestring = nodeToString(proargdefaults.cast());
    *values_at(Anum_pg_proc_proargdefaults - 1) = CStringGetTextDatum(nodestring);
    *Nulls_at(Anum_pg_proc_proargdefaults - 1) = false;

    /*
     * Hack: fill in pronargdefaults with the right value.  This is surely
     * ugly, but it beats making the programmer do it.
     */
    *values_at(Anum_pg_proc_pronargdefaults - 1) = Int16GetDatum(array_count as int16);
    *Nulls_at(Anum_pg_proc_pronargdefaults - 1) = false;
}

/* ----------------
 *		InsertOneNull
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InsertOneNull(i: c_int) {
    pg_func!(InsertOneNull);

    elog!(DEBUG4, "inserting column %d NULL", i);
    Assert!(i >= 0 && i < MAXATTR);
    if (*TupleDescAttr((*boot_reldesc).rd_att, i)).attnotnull {
        elog!(
            ERROR,
            "NULL value specified for not-null column \"%s\" of relation \"%s\"",
            NameStr(&raw const (*TupleDescAttr((*boot_reldesc).rd_att, i)).attname),
            RelationGetRelationName(boot_reldesc)
        );
    }
    *values_at(i) = PointerGetDatum(null::<c_void>());
    *Nulls_at(i) = true;
}

/* ----------------
 *		cleanup
 * ----------------
 */
unsafe fn cleanup() {
    if !boot_reldesc.is_null() {
        closerel(null_mut());
    }
}

/* ----------------
 *		populate_typ_list
 *
 * Load the Typ list by reading pg_type.
 * ----------------
 */
unsafe fn populate_typ_list() {
    let rel: Relation;
    let scan: TableScanDesc;
    let mut tup: HeapTuple;
    let old: MemoryContext;

    Assert!(Typ == NIL);

    rel = table_open(TypeRelationId as Oid, NoLock as LOCKMODE);
    scan = table_beginscan_catalog(rel, 0, null_mut());
    old = MemoryContextSwitchTo(TopMemoryContext);
    loop {
        tup = heap_getnext(scan, ForwardScanDirection);
        if tup.is_null() {
            break;
        }
        let typForm: Form_pg_type = GETSTRUCT(tup).cast::<FormData_pg_type>();
        let newtyp: *mut typmap;

        newtyp = palloc_object::<typmap>();
        Typ = lappend(Typ, newtyp.cast());

        (*newtyp).am_oid = (*typForm).oid;
        memcpy(
            (&raw mut (*newtyp).am_typ).cast::<c_void>(),
            typForm.cast::<c_void>(),
            size_of::<FormData_pg_type>(),
        );
    }
    MemoryContextSwitchTo(old);
    table_endscan(scan);
    table_close(rel, NoLock as LOCKMODE);
}

/* ----------------
 *		gettype
 *
 * NB: this is really ugly; it will return an integer index into TypInfo[],
 * and not an OID at all, until the first reference to a type not known in
 * TypInfo[].  At that point it will read and cache pg_type in Typ,
 * and subsequently return a real OID (and set the global pointer Ap to
 * point at the found row in Typ).  So caller must check whether Typ is
 * still NIL to determine what the return value is!
 * ----------------
 */
unsafe fn gettype(type_: *mut c_char) -> Oid {
    pg_func!(gettype);

    if Typ != NIL {
        let mut lc: *mut ListCell;

        foreach!(lc, Typ, {
            let app: *mut typmap = (*lfirst(lc)).cast::<typmap>();

            if strncmp(
                NameStr(&raw const (*app).am_typ.typname),
                type_,
                NAMEDATALEN as usize,
            ) == 0
            {
                Ap = app;
                return (*app).am_oid;
            }
        });

        /*
         * The type wasn't known; reload the pg_type contents and check again
         * to handle composite types, added since last populating the list.
         */

        list_free_deep(Typ);
        Typ = NIL;
        populate_typ_list();

        /*
         * Calling gettype would result in infinite recursion for types
         * missing in pg_type, so just repeat the lookup.
         */
        foreach!(lc, Typ, {
            let app: *mut typmap = (*lfirst(lc)).cast::<typmap>();

            if strncmp(
                NameStr(&raw const (*app).am_typ.typname),
                type_,
                NAMEDATALEN as usize,
            ) == 0
            {
                Ap = app;
                return (*app).am_oid;
            }
        });
    } else {
        let mut i: c_int;

        i = 0;
        while i < n_types {
            if strncmp(
                type_,
                (&raw const (*TypInfo_at(i)).name).cast::<c_char>(),
                NAMEDATALEN as usize,
            ) == 0
            {
                return i as Oid;
            }
            i += 1;
        }
        /* Not in TypInfo, so we'd better be able to read pg_type now */
        elog!(DEBUG4, "external type: %s", type_);
        populate_typ_list();
        return gettype(type_);
    }
    elog!(ERROR, "unrecognized type \"%s\"", type_);
    /* not reached, here to make compiler happy */
}

/* ----------------
 *		boot_get_type_io_data
 *
 * Obtain type I/O information at bootstrap time.  This intentionally has
 * an API very close to that of lsyscache.c's get_type_io_data, except that
 * we only support obtaining the typinput and typoutput routines, not
 * the binary I/O routines, and we also return the type's collation.
 * This is exported so that array_in and array_out can be made to work
 * during early bootstrap.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn boot_get_type_io_data(
    typid: Oid,
    typlen: *mut int16,
    typbyval: *mut bool,
    typalign: *mut c_char,
    typdelim: *mut c_char,
    typioparam: *mut Oid,
    typinput: *mut Oid,
    typoutput: *mut Oid,
    typcollation: *mut Oid,
) {
    pg_func!(boot_get_type_io_data);

    if Typ != NIL {
        /* We have the boot-time contents of pg_type, so use it */
        let mut ap: *mut typmap = null_mut();
        let mut lc: *mut ListCell;

        foreach!(lc, Typ, {
            ap = (*lfirst(lc)).cast::<typmap>();
            if (*ap).am_oid == typid {
                break;
            }
        });

        if ap.is_null() || (*ap).am_oid != typid {
            elog!(ERROR, "type OID %u not found in Typ list", typid);
        }

        *typlen = (*ap).am_typ.typlen;
        *typbyval = (*ap).am_typ.typbyval;
        *typalign = (*ap).am_typ.typalign;
        *typdelim = (*ap).am_typ.typdelim;

        /* XXX this logic must match getTypeIOParam() */
        if OidIsValid((*ap).am_typ.typelem) {
            *typioparam = (*ap).am_typ.typelem;
        } else {
            *typioparam = typid;
        }

        *typinput = (*ap).am_typ.typinput;
        *typoutput = (*ap).am_typ.typoutput;

        *typcollation = (*ap).am_typ.typcollation;
    } else {
        /* We don't have pg_type yet, so use the hard-wired TypInfo array */
        let mut typeindex: c_int;

        typeindex = 0;
        while typeindex < n_types {
            if (*TypInfo_at(typeindex)).oid == typid {
                break;
            }
            typeindex += 1;
        }
        if typeindex >= n_types {
            elog!(ERROR, "type OID %u not found in TypInfo", typid);
        }

        *typlen = (*TypInfo_at(typeindex)).len;
        *typbyval = (*TypInfo_at(typeindex)).byval;
        *typalign = (*TypInfo_at(typeindex)).align;
        /* We assume typdelim is ',' for all boot-time types */
        *typdelim = b',' as c_char;

        /* XXX this logic must match getTypeIOParam() */
        if OidIsValid((*TypInfo_at(typeindex)).elem) {
            *typioparam = (*TypInfo_at(typeindex)).elem;
        } else {
            *typioparam = typid;
        }

        *typinput = (*TypInfo_at(typeindex)).inproc;
        *typoutput = (*TypInfo_at(typeindex)).outproc;

        *typcollation = (*TypInfo_at(typeindex)).collation;
    }
}

/* ----------------
 *		boot_get_role_oid
 *
 * Look up a role name at bootstrap time.  This is equivalent to
 * get_role_oid(rolname, true): return the role OID or InvalidOid if
 * not found.  We only need to cope with built-in role names.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn boot_get_role_oid(rolname: *const c_char) -> Oid {
    let mut i: c_int = 0;
    /* i < lengthof(RolInfo): the int is converted to size_t */
    while (i as usize) < RolInfo.len() {
        let r: *const rolinfo = RolInfo.as_ptr().offset(i as isize);

        if strcmp((*r).rolname, rolname) == 0 {
            return (*r).oid;
        }
        i += 1;
    }
    InvalidOid
}

/* ----------------
 *		AllocateAttribute
 *
 * Note: bootstrap never sets any per-column ACLs, so we only need
 * ATTRIBUTE_FIXED_PART_SIZE space per attribute.
 * ----------------
 */
unsafe fn AllocateAttribute() -> Form_pg_attribute {
    MemoryContextAllocZero(TopMemoryContext, ATTRIBUTE_FIXED_PART_SIZE)
        .cast::<FormData_pg_attribute>()
}

/*
 *	index_register() -- record an index that has been set up for building
 *						later.
 *
 *		At bootstrap time, we define a bunch of indexes on system catalogs.
 *		We postpone actually building the indexes until just before we're
 *		finished with initialization, however.  This is because the indexes
 *		themselves have catalog entries, and those have to be included in the
 *		indexes on those catalogs.  Doing it in two phases is the simplest
 *		way of making sure the indexes have the right contents at the end.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_register(heap: Oid, ind: Oid, indexInfo: *const IndexInfo) {
    let newind: *mut IndexList;
    let oldcxt: MemoryContext;

    /*
     * XXX mao 10/31/92 -- don't gc index reldescs, associated info at
     * bootstrap time.  we'll declare the indexes now, but want to create them
     * later.
     */

    if nogc.is_null() {
        nogc = AllocSetContextCreate(
            null_mut(),
            c"BootstrapNoGC",
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
    }

    oldcxt = MemoryContextSwitchTo(nogc);

    newind = palloc_object::<IndexList>();
    (*newind).il_heap = heap;
    (*newind).il_ind = ind;
    (*newind).il_info = palloc_object::<IndexInfo>();

    memcpy(
        (*newind).il_info.cast::<c_void>(),
        indexInfo.cast::<c_void>(),
        size_of::<IndexInfo>(),
    );
    /* expressions will likely be null, but may as well copy it */
    (*(*newind).il_info).ii_Expressions = copyObject((*indexInfo).ii_Expressions);
    (*(*newind).il_info).ii_ExpressionsState = NIL;
    /* predicate will likely be null, but may as well copy it */
    (*(*newind).il_info).ii_Predicate = copyObject((*indexInfo).ii_Predicate);
    (*(*newind).il_info).ii_PredicateState = null_mut();
    /* no exclusion constraints at bootstrap time, so no need to copy */
    Assert!((*indexInfo).ii_ExclusionOps.is_null());
    Assert!((*indexInfo).ii_ExclusionProcs.is_null());
    Assert!((*indexInfo).ii_ExclusionStrats.is_null());

    (*newind).il_next = ILHead;
    ILHead = newind;

    MemoryContextSwitchTo(oldcxt);
}

/*
 * build_indices -- fill in all the indexes registered earlier
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn build_indices() {
    while !ILHead.is_null() {
        let heap: Relation;
        let ind: Relation;

        /* need not bother with locks during bootstrap */
        heap = table_open((*ILHead).il_heap, NoLock as LOCKMODE);
        ind = index_open((*ILHead).il_ind, NoLock as LOCKMODE);

        index_build(heap, ind, (*ILHead).il_info, false, false, false);

        index_close(ind, NoLock as LOCKMODE);
        table_close(heap, NoLock as LOCKMODE);

        ILHead = (*ILHead).il_next;
    }
}
