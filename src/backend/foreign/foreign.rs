/*-------------------------------------------------------------------------
 *
 * foreign.rs
 *		  support for foreign-data wrappers, servers and user mappings.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *		  src/backend/foreign/foreign.rs
 *
 * Ported from foreign.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, strcmp};
use pg_sys::*;

pg_check_decl!(GetForeignDataWrapper(_));
pg_check_decl!(GetForeignDataWrapperExtended(_, _));
pg_check_decl!(GetForeignDataWrapperByName(_, _));
pg_check_decl!(GetForeignServer(_));
pg_check_decl!(GetForeignServerExtended(_, _));
pg_check_decl!(GetForeignServerByName(_, _));
pg_check_decl!(ForeignServerConnectionString(_, _));
pg_check_decl!(GetUserMapping(_, _));
pg_check_decl!(GetUserMappingExtended(_, _, _));
pg_check_decl!(GetForeignTable(_));
pg_check_decl!(GetForeignColumnOptions(_, _));
pg_check_decl!(GetFdwRoutine(_));
pg_check_decl!(GetForeignServerIdByRelId(_));
pg_check_decl!(GetFdwRoutineByServerId(_));
pg_check_decl!(GetFdwRoutineByRelId(_));
pg_check_decl!(GetFdwRoutineForRelation(_, _));
pg_check_decl!(IsImportableForeignTable(_, _));
pg_check_decl!(pg_options_to_table(_));
pg_check_decl!(postgresql_fdw_validator(_));
pg_check_decl!(get_foreign_data_wrapper_oid(_, _));
pg_check_decl!(get_foreign_server_oid(_, _));
pg_check_decl!(GetExistingLocalJoinPath(_));

/*
 * GetForeignDataWrapper -	look up the foreign-data wrapper by OID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetForeignDataWrapper(fdwid: Oid) -> *mut ForeignDataWrapper {
    GetForeignDataWrapperExtended(fdwid, 0)
}

/*
 * GetForeignDataWrapperExtended -	look up the foreign-data wrapper
 * by OID. If flags uses FDW_MISSING_OK, return NULL if the object cannot
 * be found instead of raising an error.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetForeignDataWrapperExtended(
    fdwid: Oid,
    flags: uint16,
) -> *mut ForeignDataWrapper {
    pg_func!(GetForeignDataWrapperExtended);

    let fdwform: Form_pg_foreign_data_wrapper;
    let fdw: *mut ForeignDataWrapper;
    let datum: Datum;
    let tp: HeapTuple;
    let mut isnull: bool = false;

    tp = SearchSysCache1(FOREIGNDATAWRAPPEROID, ObjectIdGetDatum(fdwid));

    if !HeapTupleIsValid(tp) {
        /* the uint16 is promoted to int */
        if (flags as c_int & FDW_MISSING_OK) == 0 {
            elog!(
                ERROR,
                "cache lookup failed for foreign-data wrapper %u",
                fdwid
            );
        }
        return null_mut();
    }

    fdwform = GETSTRUCT(tp) as Form_pg_foreign_data_wrapper;

    fdw = palloc_object::<ForeignDataWrapper>();
    (*fdw).fdwid = fdwid;
    (*fdw).owner = (*fdwform).fdwowner;
    (*fdw).fdwname = pstrdup(NameStr(&raw const (*fdwform).fdwname));
    (*fdw).fdwhandler = (*fdwform).fdwhandler;
    (*fdw).fdwvalidator = (*fdwform).fdwvalidator;
    (*fdw).fdwconnection = (*fdwform).fdwconnection;

    /* Extract the fdwoptions */
    datum = SysCacheGetAttr(
        FOREIGNDATAWRAPPEROID,
        tp,
        Anum_pg_foreign_data_wrapper_fdwoptions as AttrNumber,
        &raw mut isnull,
    );
    if isnull {
        (*fdw).options = null_mut();
    } else {
        (*fdw).options = untransformRelOptions(datum);
    }

    ReleaseSysCache(tp);

    fdw
}

/*
 * GetForeignDataWrapperByName - look up the foreign-data wrapper
 * definition by name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetForeignDataWrapperByName(
    fdwname: *const c_char,
    missing_ok: bool,
) -> *mut ForeignDataWrapper {
    let fdwId: Oid = get_foreign_data_wrapper_oid(fdwname, missing_ok);

    if !OidIsValid(fdwId) {
        return null_mut();
    }

    GetForeignDataWrapper(fdwId)
}

/*
 * GetForeignServer - look up the foreign server definition.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetForeignServer(serverid: Oid) -> *mut ForeignServer {
    GetForeignServerExtended(serverid, 0)
}

/*
 * GetForeignServerExtended - look up the foreign server definition. If
 * flags uses FSV_MISSING_OK, return NULL if the object cannot be found
 * instead of raising an error.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetForeignServerExtended(
    serverid: Oid,
    flags: uint16,
) -> *mut ForeignServer {
    pg_func!(GetForeignServerExtended);

    let serverform: Form_pg_foreign_server;
    let server: *mut ForeignServer;
    let tp: HeapTuple;
    let mut datum: Datum;
    let mut isnull: bool = false;

    tp = SearchSysCache1(FOREIGNSERVEROID, ObjectIdGetDatum(serverid));

    if !HeapTupleIsValid(tp) {
        /* the uint16 is promoted to int */
        if (flags as c_int & FSV_MISSING_OK) == 0 {
            elog!(ERROR, "cache lookup failed for foreign server %u", serverid);
        }
        return null_mut();
    }

    serverform = GETSTRUCT(tp) as Form_pg_foreign_server;

    server = palloc_object::<ForeignServer>();
    (*server).serverid = serverid;
    (*server).servername = pstrdup(NameStr(&raw const (*serverform).srvname));
    (*server).owner = (*serverform).srvowner;
    (*server).fdwid = (*serverform).srvfdw;

    /* Extract server type */
    datum = SysCacheGetAttr(
        FOREIGNSERVEROID,
        tp,
        Anum_pg_foreign_server_srvtype as AttrNumber,
        &raw mut isnull,
    );
    (*server).servertype = if isnull {
        null_mut()
    } else {
        TextDatumGetCString(datum)
    };

    /* Extract server version */
    datum = SysCacheGetAttr(
        FOREIGNSERVEROID,
        tp,
        Anum_pg_foreign_server_srvversion as AttrNumber,
        &raw mut isnull,
    );
    (*server).serverversion = if isnull {
        null_mut()
    } else {
        TextDatumGetCString(datum)
    };

    /* Extract the srvoptions */
    datum = SysCacheGetAttr(
        FOREIGNSERVEROID,
        tp,
        Anum_pg_foreign_server_srvoptions as AttrNumber,
        &raw mut isnull,
    );
    if isnull {
        (*server).options = null_mut();
    } else {
        (*server).options = untransformRelOptions(datum);
    }

    ReleaseSysCache(tp);

    server
}

/*
 * GetForeignServerByName - look up the foreign server definition by name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetForeignServerByName(
    srvname: *const c_char,
    missing_ok: bool,
) -> *mut ForeignServer {
    let serverid: Oid = get_foreign_server_oid(srvname, missing_ok);

    if !OidIsValid(serverid) {
        return null_mut();
    }

    GetForeignServer(serverid)
}

/*
 * Retrieve connection string from server's FDW.
 *
 * NB: leaks into CurrentMemoryContext.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ForeignServerConnectionString(
    userid: Oid,
    server: *mut ForeignServer,
) -> *mut c_char {
    pg_func!(ForeignServerConnectionString);

    let fdw: *mut ForeignDataWrapper;
    let connection_datum: Datum;

    fdw = GetForeignDataWrapper((*server).fdwid);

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

    connection_datum = OidFunctionCall3(
        (*fdw).fdwconnection,
        ObjectIdGetDatum(userid),
        ObjectIdGetDatum((*server).serverid),
        PointerGetDatum(null_mut::<c_void>()),
    );

    text_to_cstring(DatumGetTextPP(connection_datum))
}

/*
 * GetUserMapping - look up the user mapping.
 *
 * If no mapping is found for the supplied user, we also look for
 * PUBLIC mappings (userid == InvalidOid).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetUserMapping(userid: Oid, serverid: Oid) -> *mut UserMapping {
    GetUserMappingExtended(userid, serverid, ERROR as c_int)
}

/*
 * Like GetUserMapping(), but allows caller to specify an elevel. If elevel is
 * less than ERROR, returns NULL if the user mapping doesn't exist.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetUserMappingExtended(
    userid: Oid,
    serverid: Oid,
    elevel: c_int,
) -> *mut UserMapping {
    pg_func!(GetUserMappingExtended);

    let datum: Datum;
    let mut tp: HeapTuple;
    let mut isnull: bool = false;
    let um: *mut UserMapping;

    tp = SearchSysCache2(
        USERMAPPINGUSERSERVER,
        ObjectIdGetDatum(userid),
        ObjectIdGetDatum(serverid),
    );

    if !HeapTupleIsValid(tp) {
        /* Not found for the specific user -- try PUBLIC */
        tp = SearchSysCache2(
            USERMAPPINGUSERSERVER,
            ObjectIdGetDatum(InvalidOid),
            ObjectIdGetDatum(serverid),
        );
    }

    if !HeapTupleIsValid(tp) {
        let server: *mut ForeignServer = GetForeignServer(serverid);

        ereport!(
            elevel,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "user mapping not found for user \"%s\", server \"%s\"",
                MappingUserName(userid),
                (*server).servername
            )
        );

        return null_mut();
    }

    um = palloc_object::<UserMapping>();
    (*um).umid = (*(GETSTRUCT(tp) as Form_pg_user_mapping)).oid;
    (*um).userid = userid;
    (*um).serverid = serverid;

    /* Extract the umoptions */
    datum = SysCacheGetAttr(
        USERMAPPINGUSERSERVER,
        tp,
        Anum_pg_user_mapping_umoptions as AttrNumber,
        &raw mut isnull,
    );
    if isnull {
        (*um).options = null_mut();
    } else {
        (*um).options = untransformRelOptions(datum);
    }

    ReleaseSysCache(tp);

    um
}

/*
 * GetForeignTable - look up the foreign table definition by relation oid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetForeignTable(relid: Oid) -> *mut ForeignTable {
    pg_func!(GetForeignTable);

    let tableform: Form_pg_foreign_table;
    let ft: *mut ForeignTable;
    let tp: HeapTuple;
    let datum: Datum;
    let mut isnull: bool = false;

    tp = SearchSysCache1(FOREIGNTABLEREL, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for foreign table %u", relid);
    }
    tableform = GETSTRUCT(tp) as Form_pg_foreign_table;

    ft = palloc_object::<ForeignTable>();
    (*ft).relid = relid;
    (*ft).serverid = (*tableform).ftserver;

    /* Extract the ftoptions */
    datum = SysCacheGetAttr(
        FOREIGNTABLEREL,
        tp,
        Anum_pg_foreign_table_ftoptions as AttrNumber,
        &raw mut isnull,
    );
    if isnull {
        (*ft).options = null_mut();
    } else {
        (*ft).options = untransformRelOptions(datum);
    }

    ReleaseSysCache(tp);

    ft
}

/*
 * GetForeignColumnOptions - Get attfdwoptions of given relation/attnum
 * as list of DefElem.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetForeignColumnOptions(relid: Oid, attnum: AttrNumber) -> *mut List {
    pg_func!(GetForeignColumnOptions);

    let options: *mut List;
    let tp: HeapTuple;
    let datum: Datum;
    let mut isnull: bool = false;

    tp = SearchSysCache2(ATTNUM, ObjectIdGetDatum(relid), Int16GetDatum(attnum));
    if !HeapTupleIsValid(tp) {
        /* the AttrNumber is promoted to int */
        elog!(
            ERROR,
            "cache lookup failed for attribute %d of relation %u",
            attnum as c_int,
            relid
        );
    }
    datum = SysCacheGetAttr(
        ATTNUM,
        tp,
        Anum_pg_attribute_attfdwoptions as AttrNumber,
        &raw mut isnull,
    );
    if isnull {
        options = null_mut();
    } else {
        options = untransformRelOptions(datum);
    }

    ReleaseSysCache(tp);

    options
}

/*
 * GetFdwRoutine - call the specified foreign-data wrapper handler routine
 * to get its FdwRoutine struct.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetFdwRoutine(fdwhandler: Oid) -> *mut FdwRoutine {
    pg_func!(GetFdwRoutine);

    let datum: Datum;
    let routine: *mut FdwRoutine;

    /* Check if the access to foreign tables is restricted */
    if unlikely(
        ((&raw const restrict_nonsystem_relation_kind).read()
            & RESTRICT_RELKIND_FOREIGN_TABLE as c_int)
            != 0,
    ) {
        /* there must not be built-in FDW handler  */
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("access to non-system foreign table is restricted")
        );
    }

    datum = OidFunctionCall0(fdwhandler);
    routine = DatumGetPointer(datum) as *mut FdwRoutine;

    if routine.is_null() || !IsA(routine, T_FdwRoutine) {
        elog!(
            ERROR,
            "foreign-data wrapper handler function %u did not return an FdwRoutine struct",
            fdwhandler
        );
    }

    routine
}

/*
 * GetForeignServerIdByRelId - look up the foreign server
 * for the given foreign table, and return its OID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetForeignServerIdByRelId(relid: Oid) -> Oid {
    pg_func!(GetForeignServerIdByRelId);

    let tp: HeapTuple;
    let tableform: Form_pg_foreign_table;
    let serverid: Oid;

    tp = SearchSysCache1(FOREIGNTABLEREL, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for foreign table %u", relid);
    }
    tableform = GETSTRUCT(tp) as Form_pg_foreign_table;
    serverid = (*tableform).ftserver;
    ReleaseSysCache(tp);

    serverid
}

/*
 * GetFdwRoutineByServerId - look up the handler of the foreign-data wrapper
 * for the given foreign server, and retrieve its FdwRoutine struct.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetFdwRoutineByServerId(serverid: Oid) -> *mut FdwRoutine {
    pg_func!(GetFdwRoutineByServerId);

    let mut tp: HeapTuple;
    let fdwform: Form_pg_foreign_data_wrapper;
    let serverform: Form_pg_foreign_server;
    let fdwid: Oid;
    let fdwhandler: Oid;

    /* Get foreign-data wrapper OID for the server. */
    tp = SearchSysCache1(FOREIGNSERVEROID, ObjectIdGetDatum(serverid));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for foreign server %u", serverid);
    }
    serverform = GETSTRUCT(tp) as Form_pg_foreign_server;
    fdwid = (*serverform).srvfdw;
    ReleaseSysCache(tp);

    /* Get handler function OID for the FDW. */
    tp = SearchSysCache1(FOREIGNDATAWRAPPEROID, ObjectIdGetDatum(fdwid));
    if !HeapTupleIsValid(tp) {
        elog!(
            ERROR,
            "cache lookup failed for foreign-data wrapper %u",
            fdwid
        );
    }
    fdwform = GETSTRUCT(tp) as Form_pg_foreign_data_wrapper;
    fdwhandler = (*fdwform).fdwhandler;

    /* Complain if FDW has been set to NO HANDLER. */
    if !OidIsValid(fdwhandler) {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "foreign-data wrapper \"%s\" has no handler",
                NameStr(&raw const (*fdwform).fdwname)
            )
        );
    }

    ReleaseSysCache(tp);

    /* And finally, call the handler function. */
    GetFdwRoutine(fdwhandler)
}

/*
 * GetFdwRoutineByRelId - look up the handler of the foreign-data wrapper
 * for the given foreign table, and retrieve its FdwRoutine struct.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetFdwRoutineByRelId(relid: Oid) -> *mut FdwRoutine {
    let serverid: Oid;

    /* Get server OID for the foreign table. */
    serverid = GetForeignServerIdByRelId(relid);

    /* Now retrieve server's FdwRoutine struct. */
    GetFdwRoutineByServerId(serverid)
}

/*
 * GetFdwRoutineForRelation - look up the handler of the foreign-data wrapper
 * for the given foreign table, and retrieve its FdwRoutine struct.
 *
 * This function is preferred over GetFdwRoutineByRelId because it caches
 * the data in the relcache entry, saving a number of catalog lookups.
 *
 * If makecopy is true then the returned data is freshly palloc'd in the
 * caller's memory context.  Otherwise, it's a pointer to the relcache data,
 * which will be lost in any relcache reset --- so don't rely on it long.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetFdwRoutineForRelation(
    relation: Relation,
    makecopy: bool,
) -> *mut FdwRoutine {
    let fdwroutine: *mut FdwRoutine;
    let cfdwroutine: *mut FdwRoutine;

    if (*relation).rd_fdwroutine.is_null() {
        /* Get the info by consulting the catalogs and the FDW code */
        fdwroutine = GetFdwRoutineByRelId(RelationGetRelid(relation));

        /* Save the data for later reuse in CacheMemoryContext */
        cfdwroutine =
            MemoryContextAlloc(CacheMemoryContext, size_of::<FdwRoutine>()) as *mut FdwRoutine;
        memcpy(
            cfdwroutine as *mut c_void,
            fdwroutine as *const c_void,
            size_of::<FdwRoutine>(),
        );
        (*relation).rd_fdwroutine = cfdwroutine;

        /* Give back the locally palloc'd copy regardless of makecopy */
        return fdwroutine;
    }

    /* We have valid cached data --- does the caller want a copy? */
    if makecopy {
        fdwroutine = palloc_object::<FdwRoutine>();
        memcpy(
            fdwroutine as *mut c_void,
            (*relation).rd_fdwroutine as *const c_void,
            size_of::<FdwRoutine>(),
        );
        return fdwroutine;
    }

    /* Only a short-lived reference is needed, so just hand back cached copy */
    (*relation).rd_fdwroutine
}

/*
 * IsImportableForeignTable - filter table names for IMPORT FOREIGN SCHEMA
 *
 * Returns true if given table name should be imported according to the
 * statement's import filter options.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn IsImportableForeignTable(
    tablename: *const c_char,
    stmt: *mut ImportForeignSchemaStmt,
) -> bool {
    let mut lc: *mut ListCell;

    match (*stmt).list_type {
        FDW_IMPORT_SCHEMA_ALL => {
            return true;
        }

        FDW_IMPORT_SCHEMA_LIMIT_TO => {
            foreach!(lc, (*stmt).table_list, {
                let rv: *mut RangeVar = *lfirst(lc) as *mut RangeVar;

                if strcmp(tablename, (*rv).relname) == 0 {
                    return true;
                }
            });
            return false;
        }

        FDW_IMPORT_SCHEMA_EXCEPT => {
            foreach!(lc, (*stmt).table_list, {
                let rv: *mut RangeVar = *lfirst(lc) as *mut RangeVar;

                if strcmp(tablename, (*rv).relname) == 0 {
                    return false;
                }
            });
            return true;
        }

        _ => {}
    }
    false /* shouldn't get here */
}

/*
 * pg_options_to_table - Convert options array to name/value table
 *
 * This is useful to provide details for information_schema and pg_dump.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_options_to_table(fcinfo: FunctionCallInfo) -> Datum {
    let array: Datum = PG_GETARG_DATUM(fcinfo, 0);
    let mut cell: *mut ListCell;
    let options: *mut List;
    let rsinfo: *mut ReturnSetInfo;

    options = untransformRelOptions(array);
    rsinfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;

    /* prepare the result set */
    /* the int flag is converted to uint32 (bits32), the parameter's type */
    InitMaterializedSRF(fcinfo, MAT_SRF_USE_EXPECTED_DESC as uint32);

    foreach!(cell, options, {
        let def: *mut DefElem = *lfirst(cell) as *mut DefElem;
        /* uninitialized in the C */
        let mut values: [Datum; 2] = [0; 2];
        /* uninitialized in the C */
        let mut nulls: [bool; 2] = [false; 2];

        values[0] = CStringGetTextDatum((*def).defname);
        nulls[0] = false;
        if !(*def).arg.is_null() {
            values[1] = CStringGetTextDatum(strVal((*def).arg));
            nulls[1] = false;
        } else {
            values[1] = 0 as Datum;
            nulls[1] = true;
        }
        tuplestore_putvalues(
            (*rsinfo).setResult,
            (*rsinfo).setDesc,
            values.as_ptr(),
            nulls.as_ptr(),
        );
    });

    0 as Datum
}

/*
 * Describes the valid options for postgresql FDW, server, and user mapping.
 */
#[repr(C)]
struct ConnectionOption {
    optname: *const c_char,
    optcontext: Oid, /* Oid of catalog in which option may appear */
}

/* Layout as the C compiler gives it (sizeof/offsetof against the 19.0 headers). */
const _: () = assert!(size_of::<ConnectionOption>() == 16);
const _: () = assert!(offset_of!(ConnectionOption, optname) == 0);
const _: () = assert!(offset_of!(ConnectionOption, optcontext) == 8);

/*
 * The table is static const in the C.  A Rust static must be Sync, which a
 * struct holding a raw pointer is not by default; every name points to a
 * string literal and nothing ever writes through it.
 */
unsafe impl Sync for ConnectionOption {}

/*
 * Copied from fe-connect.c PQconninfoOptions.
 *
 * The list is small - don't bother with bsearch if it stays so.
 */
static libpq_conninfo_options: [ConnectionOption; 16] = [
    ConnectionOption {
        optname: c"authtype".as_ptr(),
        optcontext: ForeignServerRelationId as Oid,
    },
    ConnectionOption {
        optname: c"service".as_ptr(),
        optcontext: ForeignServerRelationId as Oid,
    },
    ConnectionOption {
        optname: c"user".as_ptr(),
        optcontext: UserMappingRelationId as Oid,
    },
    ConnectionOption {
        optname: c"password".as_ptr(),
        optcontext: UserMappingRelationId as Oid,
    },
    ConnectionOption {
        optname: c"connect_timeout".as_ptr(),
        optcontext: ForeignServerRelationId as Oid,
    },
    ConnectionOption {
        optname: c"dbname".as_ptr(),
        optcontext: ForeignServerRelationId as Oid,
    },
    ConnectionOption {
        optname: c"host".as_ptr(),
        optcontext: ForeignServerRelationId as Oid,
    },
    ConnectionOption {
        optname: c"hostaddr".as_ptr(),
        optcontext: ForeignServerRelationId as Oid,
    },
    ConnectionOption {
        optname: c"port".as_ptr(),
        optcontext: ForeignServerRelationId as Oid,
    },
    ConnectionOption {
        optname: c"tty".as_ptr(),
        optcontext: ForeignServerRelationId as Oid,
    },
    ConnectionOption {
        optname: c"options".as_ptr(),
        optcontext: ForeignServerRelationId as Oid,
    },
    ConnectionOption {
        optname: c"requiressl".as_ptr(),
        optcontext: ForeignServerRelationId as Oid,
    },
    ConnectionOption {
        optname: c"sslmode".as_ptr(),
        optcontext: ForeignServerRelationId as Oid,
    },
    ConnectionOption {
        optname: c"gsslib".as_ptr(),
        optcontext: ForeignServerRelationId as Oid,
    },
    ConnectionOption {
        optname: c"gssdelegation".as_ptr(),
        optcontext: ForeignServerRelationId as Oid,
    },
    ConnectionOption {
        optname: core::ptr::null(),
        optcontext: InvalidOid,
    },
];

/*
 * Check if the provided option is one of libpq conninfo options.
 * context is the Oid of the catalog the option came from, or 0 if we
 * don't care.
 */
unsafe fn is_conninfo_option(option: *const c_char, context: Oid) -> bool {
    let mut opt: *const ConnectionOption;

    /*
     * The loop walks the table up to its NULL-terminating entry, as the C
     * does; the pointer never leaves the array.
     */
    opt = libpq_conninfo_options.as_ptr();
    while !(*opt).optname.is_null() {
        if context == (*opt).optcontext && strcmp((*opt).optname, option) == 0 {
            return true;
        }
        opt = opt.add(1);
    }
    false
}

/*
 * Validate the generic option given to SERVER or USER MAPPING.
 * Raise an ERROR if the option or its value is considered invalid.
 *
 * Valid server options are all libpq conninfo options except
 * user and password -- these may only appear in USER MAPPING options.
 *
 * Caution: this function is deprecated, and is now meant only for testing
 * purposes, because the list of options it knows about doesn't necessarily
 * square with those known to whichever libpq instance you might be using.
 * Inquire of libpq itself, instead.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn postgresql_fdw_validator(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(postgresql_fdw_validator);

    let options_list: *mut List = untransformRelOptions(PG_GETARG_DATUM(fcinfo, 0));
    let catalog: Oid = PG_GETARG_OID(fcinfo, 1);

    let mut cell: *mut ListCell;

    foreach!(cell, options_list, {
        let def: *mut DefElem = *lfirst(cell) as *mut DefElem;

        if !is_conninfo_option((*def).defname, catalog) {
            let mut opt: *const ConnectionOption;
            let closest_match: *const c_char;
            let mut match_state = MaybeUninit::<ClosestMatchState>::uninit();
            let mut has_valid_options: bool = false;

            /*
             * Unknown option specified, complain about it. Provide a hint
             * with a valid option that looks similar, if there is one.
             */
            initClosestMatch(match_state.as_mut_ptr(), (*def).defname, 4);
            opt = libpq_conninfo_options.as_ptr();
            while !(*opt).optname.is_null() {
                if catalog == (*opt).optcontext {
                    has_valid_options = true;
                    updateClosestMatch(match_state.as_mut_ptr(), (*opt).optname);
                }
                opt = opt.add(1);
            }

            closest_match = getClosestMatch(match_state.as_mut_ptr());
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("invalid option \"%s\"", (*def).defname),
                if has_valid_options {
                    if !closest_match.is_null() {
                        errhint!("Perhaps you meant the option \"%s\".", closest_match)
                    } else {
                        0
                    }
                } else {
                    errhint!("There are no valid options in this context.")
                }
            );

            /* PG_RETURN_BOOL(false); unreachable: ereport!(ERROR) has type ! */
        }
    });

    BoolGetDatum(true)
}

/*
 * get_foreign_data_wrapper_oid - given a FDW name, look up the OID
 *
 * If missing_ok is false, throw an error if name not found.  If true, just
 * return InvalidOid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_foreign_data_wrapper_oid(
    fdwname: *const c_char,
    missing_ok: bool,
) -> Oid {
    pg_func!(get_foreign_data_wrapper_oid);

    let oid: Oid;

    oid = GetSysCacheOid1(
        FOREIGNDATAWRAPPERNAME,
        Anum_pg_foreign_data_wrapper_oid as AttrNumber,
        CStringGetDatum(fdwname),
    );
    if !OidIsValid(oid) && !missing_ok {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("foreign-data wrapper \"%s\" does not exist", fdwname)
        );
    }
    oid
}

/*
 * get_foreign_server_oid - given a server name, look up the OID
 *
 * If missing_ok is false, throw an error if name not found.  If true, just
 * return InvalidOid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_foreign_server_oid(
    servername: *const c_char,
    missing_ok: bool,
) -> Oid {
    pg_func!(get_foreign_server_oid);

    let oid: Oid;

    oid = GetSysCacheOid1(
        FOREIGNSERVERNAME,
        Anum_pg_foreign_server_oid as AttrNumber,
        CStringGetDatum(servername),
    );
    if !OidIsValid(oid) && !missing_ok {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("server \"%s\" does not exist", servername)
        );
    }
    oid
}

/*
 * Get a copy of an existing local path for a given join relation.
 *
 * This function is usually helpful to obtain an alternate local path for EPQ
 * checks.
 *
 * Right now, this function only supports unparameterized foreign joins, so we
 * only search for unparameterized path in the given list of paths. Since we
 * are searching for a path which can be used to construct an alternative local
 * plan for a foreign join, we look for only MergeJoin, HashJoin or NestLoop
 * paths.
 *
 * If the inner or outer subpath of the chosen path is a ForeignScan, we
 * replace it with its outer subpath.  For this reason, and also because the
 * planner might free the original path later, the path returned by this
 * function is a shallow copy of the original.  There's no need to copy
 * the substructure, so we don't.
 *
 * Since the plan created using this path will presumably only be used to
 * execute EPQ checks, efficiency of the path is not a concern. But since the
 * path list in RelOptInfo is anyway sorted by total cost we are likely to
 * choose the most efficient path, which is all for the best.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetExistingLocalJoinPath(joinrel: *mut RelOptInfo) -> *mut Path {
    let mut lc: *mut ListCell;

    Assert!(IS_JOIN_REL(joinrel));

    foreach!(lc, (*joinrel).pathlist, {
        let path: *mut Path = *lfirst(lc) as *mut Path;
        let mut joinpath: *mut JoinPath = null_mut();

        /* Skip parameterized paths. */
        if !(*path).param_info.is_null() {
            continue;
        }

        match (*path).pathtype {
            T_HashJoin => {
                let hash_path: *mut HashPath = makeNode::<HashPath>(T_HashPath);

                memcpy(
                    hash_path as *mut c_void,
                    path as *const c_void,
                    size_of::<HashPath>(),
                );
                joinpath = hash_path as *mut JoinPath;
            }

            T_NestLoop => {
                let nest_path: *mut NestPath = makeNode::<NestPath>(T_NestPath);

                memcpy(
                    nest_path as *mut c_void,
                    path as *const c_void,
                    size_of::<NestPath>(),
                );
                joinpath = nest_path as *mut JoinPath;
            }

            T_MergeJoin => {
                let merge_path: *mut MergePath = makeNode::<MergePath>(T_MergePath);

                memcpy(
                    merge_path as *mut c_void,
                    path as *const c_void,
                    size_of::<MergePath>(),
                );
                joinpath = merge_path as *mut JoinPath;
            }

            _ => {
                /*
                 * Just skip anything else. We don't know if corresponding
                 * plan would build the output row from whole-row references
                 * of base relations and execute the EPQ checks.
                 */
            }
        }

        /* This path isn't good for us, check next. */
        if joinpath.is_null() {
            continue;
        }

        /*
         * If either inner or outer path is a ForeignPath corresponding to a
         * pushed down join, replace it with the fdw_outerpath, so that we
         * maintain path for EPQ checks built entirely of local join
         * strategies.
         */
        if IsA((*joinpath).outerjoinpath, T_ForeignPath) {
            let foreign_path: *mut ForeignPath;

            foreign_path = (*joinpath).outerjoinpath as *mut ForeignPath;
            if IS_JOIN_REL((*foreign_path).path.parent) {
                (*joinpath).outerjoinpath = (*foreign_path).fdw_outerpath;

                if (*joinpath).path.pathtype == T_MergeJoin {
                    let merge_path: *mut MergePath = joinpath as *mut MergePath;

                    /*
                     * If the new outer path is already well enough ordered
                     * for the mergejoin, we can skip doing an explicit sort.
                     */
                    if !(*merge_path).outersortkeys.is_null()
                        && pathkeys_count_contained_in(
                            (*merge_path).outersortkeys,
                            (*(*joinpath).outerjoinpath).pathkeys,
                            &raw mut (*merge_path).outer_presorted_keys,
                        )
                    {
                        (*merge_path).outersortkeys = null_mut();
                    }
                }
            }
        }

        if IsA((*joinpath).innerjoinpath, T_ForeignPath) {
            let foreign_path: *mut ForeignPath;

            foreign_path = (*joinpath).innerjoinpath as *mut ForeignPath;
            if IS_JOIN_REL((*foreign_path).path.parent) {
                (*joinpath).innerjoinpath = (*foreign_path).fdw_outerpath;

                if (*joinpath).path.pathtype == T_MergeJoin {
                    let merge_path: *mut MergePath = joinpath as *mut MergePath;

                    /*
                     * If the new inner path is already well enough ordered
                     * for the mergejoin, we can skip doing an explicit sort.
                     */
                    if !(*merge_path).innersortkeys.is_null()
                        && pathkeys_contained_in(
                            (*merge_path).innersortkeys,
                            (*(*joinpath).innerjoinpath).pathkeys,
                        )
                    {
                        (*merge_path).innersortkeys = null_mut();
                    }
                }
            }
        }

        return joinpath as *mut Path;
    });
    null_mut()
}
