/*-------------------------------------------------------------------------
 *
 * foreigncmds.rs
 *	  foreign-data wrapper/server creation/manipulation commands
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/foreigncmds.rs
 *
 * Ported from foreigncmds.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memset, strchr, strcmp, strlen};
use pg_sys::*;

pg_check_decl!(transformGenericOptions(_, _, _, _));
pg_check_decl!(AlterForeignDataWrapperOwner(_, _));
pg_check_decl!(AlterForeignDataWrapperOwner_oid(_, _));
pg_check_decl!(AlterForeignServerOwner(_, _));
pg_check_decl!(AlterForeignServerOwner_oid(_, _));
pg_check_decl!(CreateForeignDataWrapper(_, _));
pg_check_decl!(AlterForeignDataWrapper(_, _));
pg_check_decl!(CreateForeignServer(_));
pg_check_decl!(AlterForeignServer(_));
pg_check_decl!(CreateUserMapping(_));
pg_check_decl!(AlterUserMapping(_));
pg_check_decl!(RemoveUserMapping(_));
pg_check_decl!(CreateForeignTable(_, _));
pg_check_decl!(ImportForeignSchema(_));

#[repr(C)]
struct import_error_callback_arg {
    tablename: *mut c_char,
    cmd: *mut c_char,
}

/* Layout as the C compiler gives it (checked with a C program) */
const _: () = assert!(size_of::<import_error_callback_arg>() == 16);
const _: () = assert!(offset_of!(import_error_callback_arg, tablename) == 0);
const _: () = assert!(offset_of!(import_error_callback_arg, cmd) == 8);

/* Internal functions */
/* (import_error_callback is declared in the C) */

/*
 * Convert a DefElem list to the text array format that is used in
 * pg_foreign_data_wrapper, pg_foreign_server, pg_user_mapping, and
 * pg_foreign_table.
 *
 * Returns the array in the form of a Datum, or PointerGetDatum(NULL)
 * if the list is empty.
 *
 * Note: The array is usually stored to database without further
 * processing, hence any validation should be done before this
 * conversion.
 */
unsafe fn optionListToArray(options: *mut List) -> Datum {
    pg_func!(optionListToArray);

    let mut astate: *mut ArrayBuildState = null_mut();
    let mut cell: *mut ListCell;

    foreach!(cell, options, {
        let def: *mut DefElem = *lfirst(cell) as *mut DefElem;
        let name: *const c_char;
        let value: *const c_char;
        let len: Size;
        let t: *mut text;

        name = (*def).defname;
        value = defGetString(def);

        /* Insist that name not contain "=", else "a=b=c" is ambiguous */
        if !strchr(name, b'=' as c_int).is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("invalid option name \"%s\": must not contain \"=\"", name)
            );
        }

        /* int32 + size_t is computed in size_t */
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
    });

    if !astate.is_null() {
        return makeArrayResult(astate, CurrentMemoryContext);
    }

    PointerGetDatum(null_mut::<c_void>())
}

/*
 * Transform a list of DefElem into text array format.  This is substantially
 * the same thing as optionListToArray(), except we recognize SET/ADD/DROP
 * actions for modifying an existing list of options, which is passed in
 * Datum form as oldOptions.  Also, if fdwvalidator isn't InvalidOid
 * it specifies a validator function to call on the result.
 *
 * Returns the array in the form of a Datum, or PointerGetDatum(NULL)
 * if the list is empty.
 *
 * This is used by CREATE/ALTER of FOREIGN DATA WRAPPER/SERVER/USER MAPPING/
 * FOREIGN TABLE.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn transformGenericOptions(
    catalogId: Oid,
    oldOptions: Datum,
    options: *mut List,
    fdwvalidator: Oid,
) -> Datum {
    pg_func!(transformGenericOptions);

    let mut resultOptions: *mut List = untransformRelOptions(oldOptions);
    let mut optcell: *mut ListCell;
    let result: Datum;

    foreach!(optcell, options, {
        let od: *mut DefElem = *lfirst(optcell) as *mut DefElem;
        let mut cell: *mut ListCell;

        /*
         * Find the element in resultOptions.  We need this for validation in
         * all cases.
         */
        foreach!(cell, resultOptions, {
            let def: *mut DefElem = *lfirst(cell) as *mut DefElem;

            if strcmp((*def).defname, (*od).defname) == 0 {
                break;
            }
        });

        /*
         * It is possible to perform multiple SET/DROP actions on the same
         * option.  The standard permits this, as long as the options to be
         * added are unique.  Note that an unspecified action is taken to be
         * ADD.
         */
        match (*od).defaction {
            DEFELEM_DROP => {
                if cell.is_null() {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_UNDEFINED_OBJECT),
                        errmsg!("option \"%s\" not found", (*od).defname)
                    );
                }
                resultOptions = list_delete_cell(resultOptions, cell);
            }

            DEFELEM_SET => {
                if cell.is_null() {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_UNDEFINED_OBJECT),
                        errmsg!("option \"%s\" not found", (*od).defname)
                    );
                }
                *lfirst(cell) = od as *mut c_void;
            }

            /* case DEFELEM_ADD: falls through to case DEFELEM_UNSPEC: */
            DEFELEM_ADD | DEFELEM_UNSPEC => {
                if !cell.is_null() {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DUPLICATE_OBJECT),
                        errmsg!("option \"%s\" provided more than once", (*od).defname)
                    );
                }
                resultOptions = lappend(resultOptions, od as *mut c_void);
            }

            _ => {
                elog!(
                    ERROR,
                    "unrecognized action %d on option \"%s\"",
                    (*od).defaction as c_int,
                    (*od).defname
                );
            }
        }
    });

    result = optionListToArray(resultOptions);

    if OidIsValid(fdwvalidator) {
        let mut valarg: Datum = result;

        /*
         * Pass a null options list as an empty array, so that validators
         * don't have to be declared non-strict to handle the case.
         */
        if DatumGetPointer(valarg).is_null() {
            valarg = PointerGetDatum(construct_empty_array(TEXTOID as Oid));
        }
        OidFunctionCall2(fdwvalidator, valarg, ObjectIdGetDatum(catalogId));
    }

    result
}

/*
 * Internal workhorse for changing a data wrapper's owner.
 *
 * Allow this only for superusers; also the new owner must be a
 * superuser.
 */
unsafe fn AlterForeignDataWrapperOwner_internal(
    rel: Relation,
    mut tup: HeapTuple,
    newOwnerId: Oid,
) {
    pg_func!(AlterForeignDataWrapperOwner_internal);

    let form: Form_pg_foreign_data_wrapper;
    /* uninitialized in the C */
    let mut repl_val: [Datum; Natts_pg_foreign_data_wrapper as usize] =
        [0; Natts_pg_foreign_data_wrapper as usize];
    /* uninitialized in the C */
    let mut repl_null: [bool; Natts_pg_foreign_data_wrapper as usize] =
        [false; Natts_pg_foreign_data_wrapper as usize];
    /* uninitialized in the C */
    let mut repl_repl: [bool; Natts_pg_foreign_data_wrapper as usize] =
        [false; Natts_pg_foreign_data_wrapper as usize];
    let newAcl: *mut Acl;
    let aclDatum: Datum;
    let mut isNull: bool = false;

    form = GETSTRUCT(tup) as Form_pg_foreign_data_wrapper;

    /* Must be a superuser to change a FDW owner */
    if !superuser() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!(
                "permission denied to change owner of foreign-data wrapper \"%s\"",
                NameStr(&raw const (*form).fdwname)
            ),
            errhint!("Must be superuser to change owner of a foreign-data wrapper.")
        );
    }

    /* New owner must also be a superuser */
    if !superuser_arg(newOwnerId) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!(
                "permission denied to change owner of foreign-data wrapper \"%s\"",
                NameStr(&raw const (*form).fdwname)
            ),
            errhint!("The owner of a foreign-data wrapper must be a superuser.")
        );
    }

    if (*form).fdwowner != newOwnerId {
        memset(
            repl_null.as_mut_ptr().cast::<c_void>(),
            false as c_int,
            size_of::<[bool; Natts_pg_foreign_data_wrapper as usize]>(),
        );
        memset(
            repl_repl.as_mut_ptr().cast::<c_void>(),
            false as c_int,
            size_of::<[bool; Natts_pg_foreign_data_wrapper as usize]>(),
        );

        repl_repl[(Anum_pg_foreign_data_wrapper_fdwowner - 1) as usize] = true;
        repl_val[(Anum_pg_foreign_data_wrapper_fdwowner - 1) as usize] =
            ObjectIdGetDatum(newOwnerId);

        aclDatum = heap_getattr(
            tup,
            Anum_pg_foreign_data_wrapper_fdwacl as c_int,
            RelationGetDescr(rel),
            &raw mut isNull,
        );
        /* Null ACLs do not require changes */
        if !isNull {
            newAcl = aclnewowner(DatumGetAclP(aclDatum), (*form).fdwowner, newOwnerId);
            repl_repl[(Anum_pg_foreign_data_wrapper_fdwacl - 1) as usize] = true;
            repl_val[(Anum_pg_foreign_data_wrapper_fdwacl - 1) as usize] = PointerGetDatum(newAcl);
        }

        tup = heap_modify_tuple(
            tup,
            RelationGetDescr(rel),
            repl_val.as_ptr(),
            repl_null.as_ptr(),
            repl_repl.as_ptr(),
        );

        CatalogTupleUpdate(rel, &raw mut (*tup).t_self, tup);

        /* Update owner dependency reference */
        changeDependencyOnOwner(ForeignDataWrapperRelationId as Oid, (*form).oid, newOwnerId);
    }

    InvokeObjectPostAlterHook(ForeignDataWrapperRelationId as Oid, (*form).oid, 0);
}

/*
 * Change foreign-data wrapper owner -- by name
 *
 * Note restrictions in the "_internal" function, above.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterForeignDataWrapperOwner(
    name: *const c_char,
    newOwnerId: Oid,
) -> ObjectAddress {
    pg_func!(AlterForeignDataWrapperOwner);

    let fdwId: Oid;
    let tup: HeapTuple;
    let rel: Relation;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let form: Form_pg_foreign_data_wrapper;

    rel = table_open(ForeignDataWrapperRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCacheCopy1(FOREIGNDATAWRAPPERNAME, CStringGetDatum(name));

    if !HeapTupleIsValid(tup) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("foreign-data wrapper \"%s\" does not exist", name)
        );
    }

    form = GETSTRUCT(tup) as Form_pg_foreign_data_wrapper;
    fdwId = (*form).oid;

    AlterForeignDataWrapperOwner_internal(rel, tup, newOwnerId);

    ObjectAddressSet(&raw mut address, ForeignDataWrapperRelationId as Oid, fdwId);

    heap_freetuple(tup);

    table_close(rel, RowExclusiveLock);

    address
}

/*
 * Change foreign-data wrapper owner -- by OID
 *
 * Note restrictions in the "_internal" function, above.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterForeignDataWrapperOwner_oid(fwdId: Oid, newOwnerId: Oid) {
    pg_func!(AlterForeignDataWrapperOwner_oid);

    let tup: HeapTuple;
    let rel: Relation;

    rel = table_open(ForeignDataWrapperRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCacheCopy1(FOREIGNDATAWRAPPEROID, ObjectIdGetDatum(fwdId));

    if !HeapTupleIsValid(tup) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("foreign-data wrapper with OID %u does not exist", fwdId)
        );
    }

    AlterForeignDataWrapperOwner_internal(rel, tup, newOwnerId);

    heap_freetuple(tup);

    table_close(rel, RowExclusiveLock);
}

/*
 * Internal workhorse for changing a foreign server's owner
 */
unsafe fn AlterForeignServerOwner_internal(rel: Relation, mut tup: HeapTuple, newOwnerId: Oid) {
    let form: Form_pg_foreign_server;
    /* uninitialized in the C */
    let mut repl_val: [Datum; Natts_pg_foreign_server as usize] =
        [0; Natts_pg_foreign_server as usize];
    /* uninitialized in the C */
    let mut repl_null: [bool; Natts_pg_foreign_server as usize] =
        [false; Natts_pg_foreign_server as usize];
    /* uninitialized in the C */
    let mut repl_repl: [bool; Natts_pg_foreign_server as usize] =
        [false; Natts_pg_foreign_server as usize];
    let newAcl: *mut Acl;
    let aclDatum: Datum;
    let mut isNull: bool = false;

    form = GETSTRUCT(tup) as Form_pg_foreign_server;

    if (*form).srvowner != newOwnerId {
        /* Superusers can always do it */
        if !superuser() {
            let srvId: Oid;
            let aclresult: AclResult;

            srvId = (*form).oid;

            /* Must be owner */
            if !object_ownercheck(ForeignServerRelationId as Oid, srvId, GetUserId()) {
                aclcheck_error(
                    ACLCHECK_NOT_OWNER,
                    OBJECT_FOREIGN_SERVER,
                    NameStr(&raw const (*form).srvname),
                );
            }

            /* Must be able to become new owner */
            check_can_set_role(GetUserId(), newOwnerId);

            /* New owner must have USAGE privilege on foreign-data wrapper */
            aclresult = object_aclcheck(
                ForeignDataWrapperRelationId as Oid,
                (*form).srvfdw,
                newOwnerId,
                ACL_USAGE as AclMode,
            );
            if aclresult != ACLCHECK_OK {
                let fdw: *mut ForeignDataWrapper = GetForeignDataWrapper((*form).srvfdw);

                aclcheck_error(aclresult, OBJECT_FDW, (*fdw).fdwname);
            }
        }

        memset(
            repl_null.as_mut_ptr().cast::<c_void>(),
            false as c_int,
            size_of::<[bool; Natts_pg_foreign_server as usize]>(),
        );
        memset(
            repl_repl.as_mut_ptr().cast::<c_void>(),
            false as c_int,
            size_of::<[bool; Natts_pg_foreign_server as usize]>(),
        );

        repl_repl[(Anum_pg_foreign_server_srvowner - 1) as usize] = true;
        repl_val[(Anum_pg_foreign_server_srvowner - 1) as usize] = ObjectIdGetDatum(newOwnerId);

        aclDatum = heap_getattr(
            tup,
            Anum_pg_foreign_server_srvacl as c_int,
            RelationGetDescr(rel),
            &raw mut isNull,
        );
        /* Null ACLs do not require changes */
        if !isNull {
            newAcl = aclnewowner(DatumGetAclP(aclDatum), (*form).srvowner, newOwnerId);
            repl_repl[(Anum_pg_foreign_server_srvacl - 1) as usize] = true;
            repl_val[(Anum_pg_foreign_server_srvacl - 1) as usize] = PointerGetDatum(newAcl);
        }

        tup = heap_modify_tuple(
            tup,
            RelationGetDescr(rel),
            repl_val.as_ptr(),
            repl_null.as_ptr(),
            repl_repl.as_ptr(),
        );

        CatalogTupleUpdate(rel, &raw mut (*tup).t_self, tup);

        /* Update owner dependency reference */
        changeDependencyOnOwner(ForeignServerRelationId as Oid, (*form).oid, newOwnerId);
    }

    InvokeObjectPostAlterHook(ForeignServerRelationId as Oid, (*form).oid, 0);
}

/*
 * Change foreign server owner -- by name
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterForeignServerOwner(
    name: *const c_char,
    newOwnerId: Oid,
) -> ObjectAddress {
    pg_func!(AlterForeignServerOwner);

    let servOid: Oid;
    let tup: HeapTuple;
    let rel: Relation;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let form: Form_pg_foreign_server;

    rel = table_open(ForeignServerRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCacheCopy1(FOREIGNSERVERNAME, CStringGetDatum(name));

    if !HeapTupleIsValid(tup) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("server \"%s\" does not exist", name)
        );
    }

    form = GETSTRUCT(tup) as Form_pg_foreign_server;
    servOid = (*form).oid;

    AlterForeignServerOwner_internal(rel, tup, newOwnerId);

    ObjectAddressSet(&raw mut address, ForeignServerRelationId as Oid, servOid);

    heap_freetuple(tup);

    table_close(rel, RowExclusiveLock);

    address
}

/*
 * Change foreign server owner -- by OID
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterForeignServerOwner_oid(srvId: Oid, newOwnerId: Oid) {
    pg_func!(AlterForeignServerOwner_oid);

    let tup: HeapTuple;
    let rel: Relation;

    rel = table_open(ForeignServerRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCacheCopy1(FOREIGNSERVEROID, ObjectIdGetDatum(srvId));

    if !HeapTupleIsValid(tup) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("foreign server with OID %u does not exist", srvId)
        );
    }

    AlterForeignServerOwner_internal(rel, tup, newOwnerId);

    heap_freetuple(tup);

    table_close(rel, RowExclusiveLock);
}

/*
 * Convert a handler function name passed from the parser to an Oid.
 */
unsafe fn lookup_fdw_handler_func(handler: *mut DefElem) -> Oid {
    pg_func!(lookup_fdw_handler_func);

    let handlerOid: Oid;

    if handler.is_null() || (*handler).arg.is_null() {
        return InvalidOid;
    }

    /* handlers have no arguments */
    handlerOid = LookupFuncName((*handler).arg as *mut List, 0, null_mut(), false);

    /* check that handler has correct return type */
    if get_func_rettype(handlerOid) != FDW_HANDLEROID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "function %s must return type %s",
                NameListToString((*handler).arg as *mut List),
                c"fdw_handler".as_ptr()
            )
        );
    }

    handlerOid
}

/*
 * Convert a validator function name passed from the parser to an Oid.
 */
unsafe fn lookup_fdw_validator_func(validator: *mut DefElem) -> Oid {
    /* uninitialized in the C */
    let mut funcargtypes: [Oid; 2] = [0; 2];

    if validator.is_null() || (*validator).arg.is_null() {
        return InvalidOid;
    }

    /* validators take text[], oid */
    funcargtypes[0] = TEXTARRAYOID as Oid;
    funcargtypes[1] = OIDOID as Oid;

    LookupFuncName(
        (*validator).arg as *mut List,
        2,
        funcargtypes.as_ptr(),
        false,
    )
    /* validator's return value is ignored, so we don't check the type */
}

/*
 * Convert a connection string function name passed from the parser to an Oid.
 */
unsafe fn lookup_fdw_connection_func(connection: *mut DefElem) -> Oid {
    pg_func!(lookup_fdw_connection_func);

    let connectionOid: Oid;
    /* uninitialized in the C */
    let mut funcargtypes: [Oid; 3] = [0; 3];

    if connection.is_null() || (*connection).arg.is_null() {
        return InvalidOid;
    }

    /* connection string functions take user oid, server oid */
    funcargtypes[0] = OIDOID as Oid;
    funcargtypes[1] = OIDOID as Oid;
    funcargtypes[2] = INTERNALOID as Oid;

    connectionOid = LookupFuncName(
        (*connection).arg as *mut List,
        3,
        funcargtypes.as_ptr(),
        false,
    );

    /* check that connection string function has correct return type */
    if get_func_rettype(connectionOid) != TEXTOID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "function %s must return type %s",
                NameListToString((*connection).arg as *mut List),
                c"text".as_ptr()
            )
        );
    }

    connectionOid
}

/*
 * Process function options of CREATE/ALTER FDW
 */
#[allow(clippy::too_many_arguments)]
unsafe fn parse_func_options(
    pstate: *mut ParseState,
    func_options: *mut List,
    handler_given: *mut bool,
    fdwhandler: *mut Oid,
    validator_given: *mut bool,
    fdwvalidator: *mut Oid,
    connection_given: *mut bool,
    fdwconnection: *mut Oid,
) {
    pg_func!(parse_func_options);

    let mut cell: *mut ListCell;

    *handler_given = false;
    *validator_given = false;
    *connection_given = false;
    /* return InvalidOid if not given */
    *fdwhandler = InvalidOid;
    *fdwvalidator = InvalidOid;
    *fdwconnection = InvalidOid;

    foreach!(cell, func_options, {
        let def: *mut DefElem = *lfirst(cell) as *mut DefElem;

        if strcmp((*def).defname, c"handler".as_ptr()) == 0 {
            if *handler_given {
                errorConflictingDefElem(def, pstate);
            }
            *handler_given = true;
            *fdwhandler = lookup_fdw_handler_func(def);
        } else if strcmp((*def).defname, c"validator".as_ptr()) == 0 {
            if *validator_given {
                errorConflictingDefElem(def, pstate);
            }
            *validator_given = true;
            *fdwvalidator = lookup_fdw_validator_func(def);
        } else if strcmp((*def).defname, c"connection".as_ptr()) == 0 {
            if *connection_given {
                errorConflictingDefElem(def, pstate);
            }
            *connection_given = true;
            *fdwconnection = lookup_fdw_connection_func(def);
        } else {
            elog!(ERROR, "option \"%s\" not recognized", (*def).defname);
        }
    });
}

/*
 * Create a foreign-data wrapper
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateForeignDataWrapper(
    pstate: *mut ParseState,
    stmt: *mut CreateFdwStmt,
) -> ObjectAddress {
    pg_func!(CreateForeignDataWrapper);

    let rel: Relation;
    /* uninitialized in the C */
    let mut values: [Datum; Natts_pg_foreign_data_wrapper as usize] =
        [0; Natts_pg_foreign_data_wrapper as usize];
    /* uninitialized in the C */
    let mut nulls: [bool; Natts_pg_foreign_data_wrapper as usize] =
        [false; Natts_pg_foreign_data_wrapper as usize];
    let tuple: HeapTuple;
    let fdwId: Oid;
    let mut handler_given: bool = false;
    let mut validator_given: bool = false;
    let mut connection_given: bool = false;
    let mut fdwhandler: Oid = InvalidOid;
    let mut fdwvalidator: Oid = InvalidOid;
    let mut fdwconnection: Oid = InvalidOid;
    let fdwoptions: Datum;
    let ownerId: Oid;
    /* uninitialized in the C */
    let mut myself: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    /* uninitialized in the C */
    let mut referenced: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    rel = table_open(ForeignDataWrapperRelationId as Oid, RowExclusiveLock);

    /* Must be superuser */
    if !superuser() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!(
                "permission denied to create foreign-data wrapper \"%s\"",
                (*stmt).fdwname
            ),
            errhint!("Must be superuser to create a foreign-data wrapper.")
        );
    }

    /* For now the owner cannot be specified on create. Use effective user ID. */
    ownerId = GetUserId();

    /*
     * Check that there is no other foreign-data wrapper by this name.
     */
    if !GetForeignDataWrapperByName((*stmt).fdwname, true).is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!(
                "foreign-data wrapper \"%s\" already exists",
                (*stmt).fdwname
            )
        );
    }

    /*
     * Insert tuple into pg_foreign_data_wrapper.
     */
    memset(
        values.as_mut_ptr().cast::<c_void>(),
        0,
        size_of::<[Datum; Natts_pg_foreign_data_wrapper as usize]>(),
    );
    memset(
        nulls.as_mut_ptr().cast::<c_void>(),
        false as c_int,
        size_of::<[bool; Natts_pg_foreign_data_wrapper as usize]>(),
    );

    fdwId = GetNewOidWithIndex(
        rel,
        ForeignDataWrapperOidIndexId as Oid,
        Anum_pg_foreign_data_wrapper_oid as AttrNumber,
    );
    values[(Anum_pg_foreign_data_wrapper_oid - 1) as usize] = ObjectIdGetDatum(fdwId);
    values[(Anum_pg_foreign_data_wrapper_fdwname - 1) as usize] =
        DirectFunctionCall1(namein, CStringGetDatum((*stmt).fdwname));
    values[(Anum_pg_foreign_data_wrapper_fdwowner - 1) as usize] = ObjectIdGetDatum(ownerId);

    /* Lookup handler and validator functions, if given */
    parse_func_options(
        pstate,
        (*stmt).func_options,
        &raw mut handler_given,
        &raw mut fdwhandler,
        &raw mut validator_given,
        &raw mut fdwvalidator,
        &raw mut connection_given,
        &raw mut fdwconnection,
    );

    values[(Anum_pg_foreign_data_wrapper_fdwhandler - 1) as usize] = ObjectIdGetDatum(fdwhandler);
    values[(Anum_pg_foreign_data_wrapper_fdwvalidator - 1) as usize] =
        ObjectIdGetDatum(fdwvalidator);
    values[(Anum_pg_foreign_data_wrapper_fdwconnection - 1) as usize] =
        ObjectIdGetDatum(fdwconnection);

    nulls[(Anum_pg_foreign_data_wrapper_fdwacl - 1) as usize] = true;

    fdwoptions = transformGenericOptions(
        ForeignDataWrapperRelationId as Oid,
        PointerGetDatum(null_mut::<c_void>()),
        (*stmt).options,
        fdwvalidator,
    );

    if !DatumGetPointer(fdwoptions).is_null() {
        values[(Anum_pg_foreign_data_wrapper_fdwoptions - 1) as usize] = fdwoptions;
    } else {
        nulls[(Anum_pg_foreign_data_wrapper_fdwoptions - 1) as usize] = true;
    }

    tuple = heap_form_tuple((*rel).rd_att, values.as_ptr(), nulls.as_ptr());

    CatalogTupleInsert(rel, tuple);

    heap_freetuple(tuple);

    /* record dependencies */
    myself.classId = ForeignDataWrapperRelationId as Oid;
    myself.objectId = fdwId;
    myself.objectSubId = 0;

    if OidIsValid(fdwhandler) {
        referenced.classId = ProcedureRelationId as Oid;
        referenced.objectId = fdwhandler;
        referenced.objectSubId = 0;
        recordDependencyOn(&raw const myself, &raw const referenced, DEPENDENCY_NORMAL);
    }

    if OidIsValid(fdwvalidator) {
        referenced.classId = ProcedureRelationId as Oid;
        referenced.objectId = fdwvalidator;
        referenced.objectSubId = 0;
        recordDependencyOn(&raw const myself, &raw const referenced, DEPENDENCY_NORMAL);
    }

    if OidIsValid(fdwconnection) {
        referenced.classId = ProcedureRelationId as Oid;
        referenced.objectId = fdwconnection;
        referenced.objectSubId = 0;
        recordDependencyOn(&raw const myself, &raw const referenced, DEPENDENCY_NORMAL);
    }

    recordDependencyOnOwner(ForeignDataWrapperRelationId as Oid, fdwId, ownerId);

    /* dependency on extension */
    recordDependencyOnCurrentExtension(&raw const myself, false);

    /* Post creation hook for new foreign data wrapper */
    InvokeObjectPostCreateHook(ForeignDataWrapperRelationId as Oid, fdwId, 0);

    table_close(rel, RowExclusiveLock);

    myself
}

/*
 * Alter foreign-data wrapper
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterForeignDataWrapper(
    pstate: *mut ParseState,
    stmt: *mut AlterFdwStmt,
) -> ObjectAddress {
    pg_func!(AlterForeignDataWrapper);

    let rel: Relation;
    let mut tp: HeapTuple;
    let fdwForm: Form_pg_foreign_data_wrapper;
    /* uninitialized in the C */
    let mut repl_val: [Datum; Natts_pg_foreign_data_wrapper as usize] =
        [0; Natts_pg_foreign_data_wrapper as usize];
    /* uninitialized in the C */
    let mut repl_null: [bool; Natts_pg_foreign_data_wrapper as usize] =
        [false; Natts_pg_foreign_data_wrapper as usize];
    /* uninitialized in the C */
    let mut repl_repl: [bool; Natts_pg_foreign_data_wrapper as usize] =
        [false; Natts_pg_foreign_data_wrapper as usize];
    let fdwId: Oid;
    let mut isnull: bool = false;
    let mut datum: Datum;
    let mut handler_given: bool = false;
    let mut validator_given: bool = false;
    let mut connection_given: bool = false;
    let mut fdwhandler: Oid = InvalidOid;
    let mut fdwvalidator: Oid = InvalidOid;
    let mut fdwconnection: Oid = InvalidOid;
    /* uninitialized in the C */
    let mut myself: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    rel = table_open(ForeignDataWrapperRelationId as Oid, RowExclusiveLock);

    /* Must be superuser */
    if !superuser() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!(
                "permission denied to alter foreign-data wrapper \"%s\"",
                (*stmt).fdwname
            ),
            errhint!("Must be superuser to alter a foreign-data wrapper.")
        );
    }

    tp = SearchSysCacheCopy1(FOREIGNDATAWRAPPERNAME, CStringGetDatum((*stmt).fdwname));

    if !HeapTupleIsValid(tp) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "foreign-data wrapper \"%s\" does not exist",
                (*stmt).fdwname
            )
        );
    }

    fdwForm = GETSTRUCT(tp) as Form_pg_foreign_data_wrapper;
    fdwId = (*fdwForm).oid;

    memset(
        repl_val.as_mut_ptr().cast::<c_void>(),
        0,
        size_of::<[Datum; Natts_pg_foreign_data_wrapper as usize]>(),
    );
    memset(
        repl_null.as_mut_ptr().cast::<c_void>(),
        false as c_int,
        size_of::<[bool; Natts_pg_foreign_data_wrapper as usize]>(),
    );
    memset(
        repl_repl.as_mut_ptr().cast::<c_void>(),
        false as c_int,
        size_of::<[bool; Natts_pg_foreign_data_wrapper as usize]>(),
    );

    parse_func_options(
        pstate,
        (*stmt).func_options,
        &raw mut handler_given,
        &raw mut fdwhandler,
        &raw mut validator_given,
        &raw mut fdwvalidator,
        &raw mut connection_given,
        &raw mut fdwconnection,
    );

    if handler_given {
        repl_val[(Anum_pg_foreign_data_wrapper_fdwhandler - 1) as usize] =
            ObjectIdGetDatum(fdwhandler);
        repl_repl[(Anum_pg_foreign_data_wrapper_fdwhandler - 1) as usize] = true;

        /*
         * It could be that the behavior of accessing foreign table changes
         * with the new handler.  Warn about this.
         */
        ereport!(
            WARNING,
            errmsg!(
                "changing the foreign-data wrapper handler can change behavior of existing foreign tables"
            )
        );
    } else {
        /* handler unchanged */
        fdwhandler = (*fdwForm).fdwhandler;
    }

    if validator_given {
        repl_val[(Anum_pg_foreign_data_wrapper_fdwvalidator - 1) as usize] =
            ObjectIdGetDatum(fdwvalidator);
        repl_repl[(Anum_pg_foreign_data_wrapper_fdwvalidator - 1) as usize] = true;

        /*
         * It could be that existing options for the FDW or dependent SERVER,
         * USER MAPPING or FOREIGN TABLE objects are no longer valid according
         * to the new validator.  Warn about this.
         */
        if OidIsValid(fdwvalidator) {
            ereport!(
                WARNING,
                errmsg!(
                    "changing the foreign-data wrapper validator can cause the options for dependent objects to become invalid"
                )
            );
        }
    } else {
        /*
         * Validator is not changed, but we need it for validating options.
         */
        fdwvalidator = (*fdwForm).fdwvalidator;
    }

    if connection_given {
        repl_val[(Anum_pg_foreign_data_wrapper_fdwconnection - 1) as usize] =
            ObjectIdGetDatum(fdwconnection);
        repl_repl[(Anum_pg_foreign_data_wrapper_fdwconnection - 1) as usize] = true;

        /*
         * If the connection function is changed, behavior of dependent
         * subscriptions can change.  If NO CONNECTION, dependent
         * subscriptions will fail.
         */
        if OidIsValid((*fdwForm).fdwconnection) {
            if OidIsValid(fdwconnection) {
                ereport!(
                    WARNING,
                    errmsg!(
                        "changing the foreign-data wrapper connection function can cause the options for dependent objects to become invalid"
                    )
                );
            } else {
                ereport!(
                    WARNING,
                    errmsg!(
                        "removing the foreign-data wrapper connection function will cause dependent subscriptions to fail"
                    )
                );
            }
        }
    } else {
        /* connection function unchanged */
        fdwconnection = (*fdwForm).fdwconnection;
    }

    /*
     * If options specified, validate and update.
     */
    if !(*stmt).options.is_null() {
        /* Extract the current options */
        datum = SysCacheGetAttr(
            FOREIGNDATAWRAPPEROID,
            tp,
            Anum_pg_foreign_data_wrapper_fdwoptions as AttrNumber,
            &raw mut isnull,
        );
        if isnull {
            datum = PointerGetDatum(null_mut::<c_void>());
        }

        /* Transform the options */
        datum = transformGenericOptions(
            ForeignDataWrapperRelationId as Oid,
            datum,
            (*stmt).options,
            fdwvalidator,
        );

        if !DatumGetPointer(datum).is_null() {
            repl_val[(Anum_pg_foreign_data_wrapper_fdwoptions - 1) as usize] = datum;
        } else {
            repl_null[(Anum_pg_foreign_data_wrapper_fdwoptions - 1) as usize] = true;
        }

        repl_repl[(Anum_pg_foreign_data_wrapper_fdwoptions - 1) as usize] = true;
    }

    /* Everything looks good - update the tuple */
    tp = heap_modify_tuple(
        tp,
        RelationGetDescr(rel),
        repl_val.as_ptr(),
        repl_null.as_ptr(),
        repl_repl.as_ptr(),
    );

    CatalogTupleUpdate(rel, &raw mut (*tp).t_self, tp);

    heap_freetuple(tp);

    ObjectAddressSet(&raw mut myself, ForeignDataWrapperRelationId as Oid, fdwId);

    /* Update function dependencies if we changed them */
    if handler_given || validator_given || connection_given {
        /* uninitialized in the C */
        let mut referenced: ObjectAddress = ObjectAddress {
            classId: 0,
            objectId: 0,
            objectSubId: 0,
        };

        /*
         * Flush all existing dependency records of this FDW on functions; we
         * assume there can be none other than the ones we are fixing.
         */
        /* the DependencyType enum constant is passed to a char parameter */
        deleteDependencyRecordsForClass(
            ForeignDataWrapperRelationId as Oid,
            fdwId,
            ProcedureRelationId as Oid,
            DEPENDENCY_NORMAL as c_char,
        );

        /* And build new ones. */

        if OidIsValid(fdwhandler) {
            referenced.classId = ProcedureRelationId as Oid;
            referenced.objectId = fdwhandler;
            referenced.objectSubId = 0;
            recordDependencyOn(&raw const myself, &raw const referenced, DEPENDENCY_NORMAL);
        }

        if OidIsValid(fdwvalidator) {
            referenced.classId = ProcedureRelationId as Oid;
            referenced.objectId = fdwvalidator;
            referenced.objectSubId = 0;
            recordDependencyOn(&raw const myself, &raw const referenced, DEPENDENCY_NORMAL);
        }

        if OidIsValid(fdwconnection) {
            referenced.classId = ProcedureRelationId as Oid;
            referenced.objectId = fdwconnection;
            referenced.objectSubId = 0;
            recordDependencyOn(&raw const myself, &raw const referenced, DEPENDENCY_NORMAL);
        }
    }

    InvokeObjectPostAlterHook(ForeignDataWrapperRelationId as Oid, fdwId, 0);

    table_close(rel, RowExclusiveLock);

    myself
}

/*
 * Create a foreign server
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateForeignServer(stmt: *mut CreateForeignServerStmt) -> ObjectAddress {
    pg_func!(CreateForeignServer);

    let rel: Relation;
    let srvoptions: Datum;
    /* uninitialized in the C */
    let mut values: [Datum; Natts_pg_foreign_server as usize] =
        [0; Natts_pg_foreign_server as usize];
    /* uninitialized in the C */
    let mut nulls: [bool; Natts_pg_foreign_server as usize] =
        [false; Natts_pg_foreign_server as usize];
    let tuple: HeapTuple;
    let mut srvId: Oid;
    let ownerId: Oid;
    let aclresult: AclResult;
    /* uninitialized in the C */
    let mut myself: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    /* uninitialized in the C */
    let mut referenced: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let fdw: *mut ForeignDataWrapper;

    rel = table_open(ForeignServerRelationId as Oid, RowExclusiveLock);

    /* For now the owner cannot be specified on create. Use effective user ID. */
    ownerId = GetUserId();

    /*
     * Check that there is no other foreign server by this name.  If there is
     * one, do nothing if IF NOT EXISTS was specified.
     */
    srvId = get_foreign_server_oid((*stmt).servername, true);
    if OidIsValid(srvId) {
        if (*stmt).if_not_exists {
            /*
             * If we are in an extension script, insist that the pre-existing
             * object be a member of the extension, to avoid security risks.
             */
            ObjectAddressSet(&raw mut myself, ForeignServerRelationId as Oid, srvId);
            checkMembershipInCurrentExtension(&raw const myself);

            /* OK to skip */
            ereport!(
                NOTICE,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!("server \"%s\" already exists, skipping", (*stmt).servername)
            );
            table_close(rel, RowExclusiveLock);
            return InvalidObjectAddress;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!("server \"%s\" already exists", (*stmt).servername)
            );
        }
    }

    /*
     * Check that the FDW exists and that we have USAGE on it. Also get the
     * actual FDW for option validation etc.
     */
    fdw = GetForeignDataWrapperByName((*stmt).fdwname, false);

    aclresult = object_aclcheck(
        ForeignDataWrapperRelationId as Oid,
        (*fdw).fdwid,
        ownerId,
        ACL_USAGE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_FDW, (*fdw).fdwname);
    }

    /*
     * Insert tuple into pg_foreign_server.
     */
    memset(
        values.as_mut_ptr().cast::<c_void>(),
        0,
        size_of::<[Datum; Natts_pg_foreign_server as usize]>(),
    );
    memset(
        nulls.as_mut_ptr().cast::<c_void>(),
        false as c_int,
        size_of::<[bool; Natts_pg_foreign_server as usize]>(),
    );

    srvId = GetNewOidWithIndex(
        rel,
        ForeignServerOidIndexId as Oid,
        Anum_pg_foreign_server_oid as AttrNumber,
    );
    values[(Anum_pg_foreign_server_oid - 1) as usize] = ObjectIdGetDatum(srvId);
    values[(Anum_pg_foreign_server_srvname - 1) as usize] =
        DirectFunctionCall1(namein, CStringGetDatum((*stmt).servername));
    values[(Anum_pg_foreign_server_srvowner - 1) as usize] = ObjectIdGetDatum(ownerId);
    values[(Anum_pg_foreign_server_srvfdw - 1) as usize] = ObjectIdGetDatum((*fdw).fdwid);

    /* Add server type if supplied */
    if !(*stmt).servertype.is_null() {
        values[(Anum_pg_foreign_server_srvtype - 1) as usize] =
            CStringGetTextDatum((*stmt).servertype);
    } else {
        nulls[(Anum_pg_foreign_server_srvtype - 1) as usize] = true;
    }

    /* Add server version if supplied */
    if !(*stmt).version.is_null() {
        values[(Anum_pg_foreign_server_srvversion - 1) as usize] =
            CStringGetTextDatum((*stmt).version);
    } else {
        nulls[(Anum_pg_foreign_server_srvversion - 1) as usize] = true;
    }

    /* Start with a blank acl */
    nulls[(Anum_pg_foreign_server_srvacl - 1) as usize] = true;

    /* Add server options */
    srvoptions = transformGenericOptions(
        ForeignServerRelationId as Oid,
        PointerGetDatum(null_mut::<c_void>()),
        (*stmt).options,
        (*fdw).fdwvalidator,
    );

    if !DatumGetPointer(srvoptions).is_null() {
        values[(Anum_pg_foreign_server_srvoptions - 1) as usize] = srvoptions;
    } else {
        nulls[(Anum_pg_foreign_server_srvoptions - 1) as usize] = true;
    }

    tuple = heap_form_tuple((*rel).rd_att, values.as_ptr(), nulls.as_ptr());

    CatalogTupleInsert(rel, tuple);

    heap_freetuple(tuple);

    /* record dependencies */
    myself.classId = ForeignServerRelationId as Oid;
    myself.objectId = srvId;
    myself.objectSubId = 0;

    referenced.classId = ForeignDataWrapperRelationId as Oid;
    referenced.objectId = (*fdw).fdwid;
    referenced.objectSubId = 0;
    recordDependencyOn(&raw const myself, &raw const referenced, DEPENDENCY_NORMAL);

    recordDependencyOnOwner(ForeignServerRelationId as Oid, srvId, ownerId);

    /* dependency on extension */
    recordDependencyOnCurrentExtension(&raw const myself, false);

    /* Post creation hook for new foreign server */
    InvokeObjectPostCreateHook(ForeignServerRelationId as Oid, srvId, 0);

    table_close(rel, RowExclusiveLock);

    myself
}

/*
 * Alter foreign server
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterForeignServer(stmt: *mut AlterForeignServerStmt) -> ObjectAddress {
    pg_func!(AlterForeignServer);

    let rel: Relation;
    let mut tp: HeapTuple;
    /* uninitialized in the C */
    let mut repl_val: [Datum; Natts_pg_foreign_server as usize] =
        [0; Natts_pg_foreign_server as usize];
    /* uninitialized in the C */
    let mut repl_null: [bool; Natts_pg_foreign_server as usize] =
        [false; Natts_pg_foreign_server as usize];
    /* uninitialized in the C */
    let mut repl_repl: [bool; Natts_pg_foreign_server as usize] =
        [false; Natts_pg_foreign_server as usize];
    let srvId: Oid;
    let srvForm: Form_pg_foreign_server;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    rel = table_open(ForeignServerRelationId as Oid, RowExclusiveLock);

    tp = SearchSysCacheCopy1(FOREIGNSERVERNAME, CStringGetDatum((*stmt).servername));

    if !HeapTupleIsValid(tp) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("server \"%s\" does not exist", (*stmt).servername)
        );
    }

    srvForm = GETSTRUCT(tp) as Form_pg_foreign_server;
    srvId = (*srvForm).oid;

    /*
     * Only owner or a superuser can ALTER a SERVER.
     */
    if !object_ownercheck(ForeignServerRelationId as Oid, srvId, GetUserId()) {
        aclcheck_error(
            ACLCHECK_NOT_OWNER,
            OBJECT_FOREIGN_SERVER,
            (*stmt).servername,
        );
    }

    memset(
        repl_val.as_mut_ptr().cast::<c_void>(),
        0,
        size_of::<[Datum; Natts_pg_foreign_server as usize]>(),
    );
    memset(
        repl_null.as_mut_ptr().cast::<c_void>(),
        false as c_int,
        size_of::<[bool; Natts_pg_foreign_server as usize]>(),
    );
    memset(
        repl_repl.as_mut_ptr().cast::<c_void>(),
        false as c_int,
        size_of::<[bool; Natts_pg_foreign_server as usize]>(),
    );

    if (*stmt).has_version {
        /*
         * Change the server VERSION string.
         */
        if !(*stmt).version.is_null() {
            repl_val[(Anum_pg_foreign_server_srvversion - 1) as usize] =
                CStringGetTextDatum((*stmt).version);
        } else {
            repl_null[(Anum_pg_foreign_server_srvversion - 1) as usize] = true;
        }

        repl_repl[(Anum_pg_foreign_server_srvversion - 1) as usize] = true;
    }

    if !(*stmt).options.is_null() {
        let fdw: *mut ForeignDataWrapper = GetForeignDataWrapper((*srvForm).srvfdw);
        let mut datum: Datum;
        let mut isnull: bool = false;

        /* Extract the current srvoptions */
        datum = SysCacheGetAttr(
            FOREIGNSERVEROID,
            tp,
            Anum_pg_foreign_server_srvoptions as AttrNumber,
            &raw mut isnull,
        );
        if isnull {
            datum = PointerGetDatum(null_mut::<c_void>());
        }

        /* Prepare the options array */
        datum = transformGenericOptions(
            ForeignServerRelationId as Oid,
            datum,
            (*stmt).options,
            (*fdw).fdwvalidator,
        );

        if !DatumGetPointer(datum).is_null() {
            repl_val[(Anum_pg_foreign_server_srvoptions - 1) as usize] = datum;
        } else {
            repl_null[(Anum_pg_foreign_server_srvoptions - 1) as usize] = true;
        }

        repl_repl[(Anum_pg_foreign_server_srvoptions - 1) as usize] = true;
    }

    /* Everything looks good - update the tuple */
    tp = heap_modify_tuple(
        tp,
        RelationGetDescr(rel),
        repl_val.as_ptr(),
        repl_null.as_ptr(),
        repl_repl.as_ptr(),
    );

    CatalogTupleUpdate(rel, &raw mut (*tp).t_self, tp);

    InvokeObjectPostAlterHook(ForeignServerRelationId as Oid, srvId, 0);

    ObjectAddressSet(&raw mut address, ForeignServerRelationId as Oid, srvId);

    heap_freetuple(tp);

    table_close(rel, RowExclusiveLock);

    address
}

/*
 * Common routine to check permission for user-mapping-related DDL
 * commands.  We allow server owners to operate on any mapping, and
 * users to operate on their own mapping.
 */
unsafe fn user_mapping_ddl_aclcheck(umuserid: Oid, serverid: Oid, servername: *const c_char) {
    let curuserid: Oid = GetUserId();

    if !object_ownercheck(ForeignServerRelationId as Oid, serverid, curuserid) {
        if umuserid == curuserid {
            let aclresult: AclResult;

            aclresult = object_aclcheck(
                ForeignServerRelationId as Oid,
                serverid,
                curuserid,
                ACL_USAGE as AclMode,
            );
            if aclresult != ACLCHECK_OK {
                aclcheck_error(aclresult, OBJECT_FOREIGN_SERVER, servername);
            }
        } else {
            aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_FOREIGN_SERVER, servername);
        }
    }
}

/*
 * Create user mapping
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateUserMapping(stmt: *mut CreateUserMappingStmt) -> ObjectAddress {
    pg_func!(CreateUserMapping);

    let rel: Relation;
    let useoptions: Datum;
    /* uninitialized in the C */
    let mut values: [Datum; Natts_pg_user_mapping as usize] = [0; Natts_pg_user_mapping as usize];
    /* uninitialized in the C */
    let mut nulls: [bool; Natts_pg_user_mapping as usize] = [false; Natts_pg_user_mapping as usize];
    let tuple: HeapTuple;
    let useId: Oid;
    let mut umId: Oid;
    /* uninitialized in the C */
    let mut myself: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    /* uninitialized in the C */
    let mut referenced: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let srv: *mut ForeignServer;
    let fdw: *mut ForeignDataWrapper;
    let role: *mut RoleSpec = (*stmt).user;

    rel = table_open(UserMappingRelationId as Oid, RowExclusiveLock);

    if (*role).roletype == ROLESPEC_PUBLIC {
        useId = ACL_ID_PUBLIC as Oid;
    } else {
        useId = get_rolespec_oid((*stmt).user, false);
    }

    /* Check that the server exists. */
    srv = GetForeignServerByName((*stmt).servername, false);

    user_mapping_ddl_aclcheck(useId, (*srv).serverid, (*stmt).servername);

    /*
     * Check that the user mapping is unique within server.
     */
    umId = GetSysCacheOid2(
        USERMAPPINGUSERSERVER,
        Anum_pg_user_mapping_oid as AttrNumber,
        ObjectIdGetDatum(useId),
        ObjectIdGetDatum((*srv).serverid),
    );

    if OidIsValid(umId) {
        if (*stmt).if_not_exists {
            /*
             * Since user mappings aren't members of extensions (see comments
             * below), no need for checkMembershipInCurrentExtension here.
             */
            ereport!(
                NOTICE,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!(
                    "user mapping for \"%s\" already exists for server \"%s\", skipping",
                    MappingUserName(useId),
                    (*stmt).servername
                )
            );

            table_close(rel, RowExclusiveLock);
            return InvalidObjectAddress;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!(
                    "user mapping for \"%s\" already exists for server \"%s\"",
                    MappingUserName(useId),
                    (*stmt).servername
                )
            );
        }
    }

    fdw = GetForeignDataWrapper((*srv).fdwid);

    /*
     * Insert tuple into pg_user_mapping.
     */
    memset(
        values.as_mut_ptr().cast::<c_void>(),
        0,
        size_of::<[Datum; Natts_pg_user_mapping as usize]>(),
    );
    memset(
        nulls.as_mut_ptr().cast::<c_void>(),
        false as c_int,
        size_of::<[bool; Natts_pg_user_mapping as usize]>(),
    );

    umId = GetNewOidWithIndex(
        rel,
        UserMappingOidIndexId as Oid,
        Anum_pg_user_mapping_oid as AttrNumber,
    );
    values[(Anum_pg_user_mapping_oid - 1) as usize] = ObjectIdGetDatum(umId);
    values[(Anum_pg_user_mapping_umuser - 1) as usize] = ObjectIdGetDatum(useId);
    values[(Anum_pg_user_mapping_umserver - 1) as usize] = ObjectIdGetDatum((*srv).serverid);

    /* Add user options */
    useoptions = transformGenericOptions(
        UserMappingRelationId as Oid,
        PointerGetDatum(null_mut::<c_void>()),
        (*stmt).options,
        (*fdw).fdwvalidator,
    );

    if !DatumGetPointer(useoptions).is_null() {
        values[(Anum_pg_user_mapping_umoptions - 1) as usize] = useoptions;
    } else {
        nulls[(Anum_pg_user_mapping_umoptions - 1) as usize] = true;
    }

    tuple = heap_form_tuple((*rel).rd_att, values.as_ptr(), nulls.as_ptr());

    CatalogTupleInsert(rel, tuple);

    heap_freetuple(tuple);

    /* Add dependency on the server */
    myself.classId = UserMappingRelationId as Oid;
    myself.objectId = umId;
    myself.objectSubId = 0;

    referenced.classId = ForeignServerRelationId as Oid;
    referenced.objectId = (*srv).serverid;
    referenced.objectSubId = 0;
    recordDependencyOn(&raw const myself, &raw const referenced, DEPENDENCY_NORMAL);

    if OidIsValid(useId) {
        /* Record the mapped user dependency */
        recordDependencyOnOwner(UserMappingRelationId as Oid, umId, useId);
    }

    /*
     * Perhaps someday there should be a recordDependencyOnCurrentExtension
     * call here; but since roles aren't members of extensions, it seems like
     * user mappings shouldn't be either.  Note that the grammar and pg_dump
     * would need to be extended too if we change this.
     */

    /* Post creation hook for new user mapping */
    InvokeObjectPostCreateHook(UserMappingRelationId as Oid, umId, 0);

    table_close(rel, RowExclusiveLock);

    myself
}

/*
 * Alter user mapping
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterUserMapping(stmt: *mut AlterUserMappingStmt) -> ObjectAddress {
    pg_func!(AlterUserMapping);

    let rel: Relation;
    let mut tp: HeapTuple;
    /* uninitialized in the C */
    let mut repl_val: [Datum; Natts_pg_user_mapping as usize] = [0; Natts_pg_user_mapping as usize];
    /* uninitialized in the C */
    let mut repl_null: [bool; Natts_pg_user_mapping as usize] =
        [false; Natts_pg_user_mapping as usize];
    /* uninitialized in the C */
    let mut repl_repl: [bool; Natts_pg_user_mapping as usize] =
        [false; Natts_pg_user_mapping as usize];
    let useId: Oid;
    let umId: Oid;
    let srv: *mut ForeignServer;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let role: *mut RoleSpec = (*stmt).user;

    rel = table_open(UserMappingRelationId as Oid, RowExclusiveLock);

    if (*role).roletype == ROLESPEC_PUBLIC {
        useId = ACL_ID_PUBLIC as Oid;
    } else {
        useId = get_rolespec_oid((*stmt).user, false);
    }

    srv = GetForeignServerByName((*stmt).servername, false);

    umId = GetSysCacheOid2(
        USERMAPPINGUSERSERVER,
        Anum_pg_user_mapping_oid as AttrNumber,
        ObjectIdGetDatum(useId),
        ObjectIdGetDatum((*srv).serverid),
    );
    if !OidIsValid(umId) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "user mapping for \"%s\" does not exist for server \"%s\"",
                MappingUserName(useId),
                (*stmt).servername
            )
        );
    }

    user_mapping_ddl_aclcheck(useId, (*srv).serverid, (*stmt).servername);

    tp = SearchSysCacheCopy1(USERMAPPINGOID, ObjectIdGetDatum(umId));

    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for user mapping %u", umId);
    }

    memset(
        repl_val.as_mut_ptr().cast::<c_void>(),
        0,
        size_of::<[Datum; Natts_pg_user_mapping as usize]>(),
    );
    memset(
        repl_null.as_mut_ptr().cast::<c_void>(),
        false as c_int,
        size_of::<[bool; Natts_pg_user_mapping as usize]>(),
    );
    memset(
        repl_repl.as_mut_ptr().cast::<c_void>(),
        false as c_int,
        size_of::<[bool; Natts_pg_user_mapping as usize]>(),
    );

    if !(*stmt).options.is_null() {
        let fdw: *mut ForeignDataWrapper;
        let mut datum: Datum;
        let mut isnull: bool = false;

        /*
         * Process the options.
         */

        fdw = GetForeignDataWrapper((*srv).fdwid);

        datum = SysCacheGetAttr(
            USERMAPPINGUSERSERVER,
            tp,
            Anum_pg_user_mapping_umoptions as AttrNumber,
            &raw mut isnull,
        );
        if isnull {
            datum = PointerGetDatum(null_mut::<c_void>());
        }

        /* Prepare the options array */
        datum = transformGenericOptions(
            UserMappingRelationId as Oid,
            datum,
            (*stmt).options,
            (*fdw).fdwvalidator,
        );

        if !DatumGetPointer(datum).is_null() {
            repl_val[(Anum_pg_user_mapping_umoptions - 1) as usize] = datum;
        } else {
            repl_null[(Anum_pg_user_mapping_umoptions - 1) as usize] = true;
        }

        repl_repl[(Anum_pg_user_mapping_umoptions - 1) as usize] = true;
    }

    /* Everything looks good - update the tuple */
    tp = heap_modify_tuple(
        tp,
        RelationGetDescr(rel),
        repl_val.as_ptr(),
        repl_null.as_ptr(),
        repl_repl.as_ptr(),
    );

    CatalogTupleUpdate(rel, &raw mut (*tp).t_self, tp);

    InvokeObjectPostAlterHook(UserMappingRelationId as Oid, umId, 0);

    ObjectAddressSet(&raw mut address, UserMappingRelationId as Oid, umId);

    heap_freetuple(tp);

    table_close(rel, RowExclusiveLock);

    address
}

/*
 * Drop user mapping
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemoveUserMapping(stmt: *mut DropUserMappingStmt) -> Oid {
    pg_func!(RemoveUserMapping);

    /* uninitialized in the C */
    let mut object: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let useId: Oid;
    let umId: Oid;
    let srv: *mut ForeignServer;
    let role: *mut RoleSpec = (*stmt).user;

    if (*role).roletype == ROLESPEC_PUBLIC {
        useId = ACL_ID_PUBLIC as Oid;
    } else {
        useId = get_rolespec_oid((*stmt).user, (*stmt).missing_ok);
        if !OidIsValid(useId) {
            /*
             * IF EXISTS specified, role not found and not public. Notice this
             * and leave.
             */
            elog!(
                NOTICE,
                "role \"%s\" does not exist, skipping",
                (*role).rolename
            );
            return InvalidOid;
        }
    }

    srv = GetForeignServerByName((*stmt).servername, true);

    if srv.is_null() {
        if !(*stmt).missing_ok {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!("server \"%s\" does not exist", (*stmt).servername)
            );
        }
        /* IF EXISTS, just note it */
        ereport!(
            NOTICE,
            errmsg!("server \"%s\" does not exist, skipping", (*stmt).servername)
        );
        return InvalidOid;
    }

    umId = GetSysCacheOid2(
        USERMAPPINGUSERSERVER,
        Anum_pg_user_mapping_oid as AttrNumber,
        ObjectIdGetDatum(useId),
        ObjectIdGetDatum((*srv).serverid),
    );

    if !OidIsValid(umId) {
        if !(*stmt).missing_ok {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!(
                    "user mapping for \"%s\" does not exist for server \"%s\"",
                    MappingUserName(useId),
                    (*stmt).servername
                )
            );
        }

        /* IF EXISTS specified, just note it */
        ereport!(
            NOTICE,
            errmsg!(
                "user mapping for \"%s\" does not exist for server \"%s\", skipping",
                MappingUserName(useId),
                (*stmt).servername
            )
        );
        return InvalidOid;
    }

    user_mapping_ddl_aclcheck(useId, (*srv).serverid, (*srv).servername);

    /*
     * Do the deletion
     */
    object.classId = UserMappingRelationId as Oid;
    object.objectId = umId;
    object.objectSubId = 0;

    performDeletion(&raw const object, DROP_CASCADE, 0);

    umId
}

/*
 * Create a foreign table
 * call after DefineRelation().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateForeignTable(stmt: *mut CreateForeignTableStmt, relid: Oid) {
    let ftrel: Relation;
    let ftoptions: Datum;
    /* uninitialized in the C */
    let mut values: [Datum; Natts_pg_foreign_table as usize] = [0; Natts_pg_foreign_table as usize];
    /* uninitialized in the C */
    let mut nulls: [bool; Natts_pg_foreign_table as usize] =
        [false; Natts_pg_foreign_table as usize];
    let tuple: HeapTuple;
    let aclresult: AclResult;
    /* uninitialized in the C */
    let mut myself: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    /* uninitialized in the C */
    let mut referenced: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let ownerId: Oid;
    let fdw: *mut ForeignDataWrapper;
    let server: *mut ForeignServer;

    /*
     * Advance command counter to ensure the pg_attribute tuple is visible;
     * the tuple might be updated to add constraints in previous step.
     */
    CommandCounterIncrement();

    ftrel = table_open(ForeignTableRelationId as Oid, RowExclusiveLock);

    /*
     * For now the owner cannot be specified on create. Use effective user ID.
     */
    ownerId = GetUserId();

    /*
     * Check that the foreign server exists and that we have USAGE on it. Also
     * get the actual FDW for option validation etc.
     */
    server = GetForeignServerByName((*stmt).servername, false);
    aclresult = object_aclcheck(
        ForeignServerRelationId as Oid,
        (*server).serverid,
        ownerId,
        ACL_USAGE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_FOREIGN_SERVER, (*server).servername);
    }

    fdw = GetForeignDataWrapper((*server).fdwid);

    /*
     * Insert tuple into pg_foreign_table.
     */
    memset(
        values.as_mut_ptr().cast::<c_void>(),
        0,
        size_of::<[Datum; Natts_pg_foreign_table as usize]>(),
    );
    memset(
        nulls.as_mut_ptr().cast::<c_void>(),
        false as c_int,
        size_of::<[bool; Natts_pg_foreign_table as usize]>(),
    );

    values[(Anum_pg_foreign_table_ftrelid - 1) as usize] = ObjectIdGetDatum(relid);
    values[(Anum_pg_foreign_table_ftserver - 1) as usize] = ObjectIdGetDatum((*server).serverid);
    /* Add table generic options */
    ftoptions = transformGenericOptions(
        ForeignTableRelationId as Oid,
        PointerGetDatum(null_mut::<c_void>()),
        (*stmt).options,
        (*fdw).fdwvalidator,
    );

    if !DatumGetPointer(ftoptions).is_null() {
        values[(Anum_pg_foreign_table_ftoptions - 1) as usize] = ftoptions;
    } else {
        nulls[(Anum_pg_foreign_table_ftoptions - 1) as usize] = true;
    }

    tuple = heap_form_tuple((*ftrel).rd_att, values.as_ptr(), nulls.as_ptr());

    CatalogTupleInsert(ftrel, tuple);

    heap_freetuple(tuple);

    /* Add pg_class dependency on the server */
    myself.classId = RelationRelationId as Oid;
    myself.objectId = relid;
    myself.objectSubId = 0;

    referenced.classId = ForeignServerRelationId as Oid;
    referenced.objectId = (*server).serverid;
    referenced.objectSubId = 0;
    recordDependencyOn(&raw const myself, &raw const referenced, DEPENDENCY_NORMAL);

    table_close(ftrel, RowExclusiveLock);
}

/*
 * Import a foreign schema
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ImportForeignSchema(stmt: *mut ImportForeignSchemaStmt) {
    pg_func!(ImportForeignSchema);

    let server: *mut ForeignServer;
    let fdw: *mut ForeignDataWrapper;
    let fdw_routine: *mut FdwRoutine;
    let aclresult: AclResult;
    let cmd_list: *mut List;
    let mut lc: *mut ListCell;

    /* Check that the foreign server exists and that we have USAGE on it */
    server = GetForeignServerByName((*stmt).server_name, false);
    aclresult = object_aclcheck(
        ForeignServerRelationId as Oid,
        (*server).serverid,
        GetUserId(),
        ACL_USAGE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_FOREIGN_SERVER, (*server).servername);
    }

    /* Check that the schema exists and we have CREATE permissions on it */
    let _ = LookupCreationNamespace((*stmt).local_schema);

    /* Get the FDW and check it supports IMPORT */
    fdw = GetForeignDataWrapper((*server).fdwid);
    if !OidIsValid((*fdw).fdwhandler) {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("foreign-data wrapper \"%s\" has no handler", (*fdw).fdwname)
        );
    }
    fdw_routine = GetFdwRoutine((*fdw).fdwhandler);
    if (*fdw_routine).ImportForeignSchema.is_none() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FDW_NO_SCHEMAS),
            errmsg!(
                "foreign-data wrapper \"%s\" does not support IMPORT FOREIGN SCHEMA",
                (*fdw).fdwname
            )
        );
    }

    /* Call FDW to get a list of commands */
    cmd_list = (*fdw_routine).ImportForeignSchema.unwrap_unchecked()(stmt, (*server).serverid);

    /* Parse and execute each command */
    foreach!(lc, cmd_list, {
        let cmd: *mut c_char = *lfirst(lc) as *mut c_char;
        /* uninitialized in the C */
        let mut callback_arg: import_error_callback_arg = import_error_callback_arg {
            tablename: null_mut(),
            cmd: null_mut(),
        };
        /* uninitialized in the C */
        let mut sqlerrcontext: ErrorContextCallback = ErrorContextCallback {
            previous: null_mut(),
            callback: None,
            arg: null_mut(),
        };
        let raw_parsetree_list: *mut List;
        let mut lc2: *mut ListCell;

        /*
         * Setup error traceback support for ereport().  This is so that any
         * error in the generated SQL will be displayed nicely.
         */
        callback_arg.tablename = null_mut(); /* not known yet */
        callback_arg.cmd = cmd;
        sqlerrcontext.callback = Some(import_error_callback);
        sqlerrcontext.arg = &raw mut callback_arg as *mut c_void;
        sqlerrcontext.previous = error_context_stack;
        error_context_stack = &raw mut sqlerrcontext;

        /*
         * Parse the SQL string into a list of raw parse trees.
         */
        raw_parsetree_list = pg_parse_query(cmd);

        /*
         * Process each parse tree (we allow the FDW to put more than one
         * command per string, though this isn't really advised).
         */
        foreach!(lc2, raw_parsetree_list, {
            let rs: *mut RawStmt = lfirst_node::<RawStmt>(T_RawStmt, lc2);
            let cstmt: *mut CreateForeignTableStmt = (*rs).stmt as *mut CreateForeignTableStmt;
            let pstmt: *mut PlannedStmt;

            /*
             * Because we only allow CreateForeignTableStmt, we can skip parse
             * analysis, rewrite, and planning steps here.
             */
            if !IsA(cstmt, T_CreateForeignTableStmt) {
                elog!(
                    ERROR,
                    "foreign-data wrapper \"%s\" returned incorrect statement type %d",
                    (*fdw).fdwname,
                    nodeTag(cstmt) as c_int
                );
            }

            /* Ignore commands for tables excluded by filter options */
            if !IsImportableForeignTable((*(*cstmt).base.relation).relname, stmt) {
                continue;
            }

            /* Enable reporting of current table's name on error */
            callback_arg.tablename = (*(*cstmt).base.relation).relname;

            /* Ensure creation schema is the one given in IMPORT statement */
            (*(*cstmt).base.relation).schemaname = pstrdup((*stmt).local_schema);

            /* No planning needed, just make a wrapper PlannedStmt */
            pstmt = makeNode::<PlannedStmt>(T_PlannedStmt);
            (*pstmt).commandType = CMD_UTILITY;
            (*pstmt).canSetTag = false;
            (*pstmt).utilityStmt = cstmt as *mut Node;
            (*pstmt).stmt_location = (*rs).stmt_location;
            (*pstmt).stmt_len = (*rs).stmt_len;
            (*pstmt).planOrigin = PLAN_STMT_INTERNAL;

            /* Execute statement */
            ProcessUtility(
                pstmt,
                cmd,
                false,
                PROCESS_UTILITY_SUBCOMMAND,
                null_mut(),
                null_mut(),
                None_Receiver,
                null_mut(),
            );

            /* Be sure to advance the command counter between subcommands */
            CommandCounterIncrement();

            callback_arg.tablename = null_mut();
        });

        error_context_stack = sqlerrcontext.previous;
    });
}

/*
 * error context callback to let us supply the failing SQL statement's text
 */
unsafe extern "C" fn import_error_callback(arg: *mut c_void) {
    let callback_arg: *mut import_error_callback_arg = arg as *mut import_error_callback_arg;
    let syntaxerrposition: c_int;

    /* If it's a syntax error, convert to internal syntax error report */
    syntaxerrposition = geterrposition();
    if syntaxerrposition > 0 {
        errposition(0);
        internalerrposition(syntaxerrposition);
        internalerrquery((*callback_arg).cmd);
    }

    if !(*callback_arg).tablename.is_null() {
        errcontext!("importing foreign table \"%s\"", (*callback_arg).tablename);
    }
}
