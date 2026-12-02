/*-------------------------------------------------------------------------
 *
 * schemacmds.rs
 *	  schema creation/manipulation commands
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/schemacmds.rs
 *
 * Ported from schemacmds.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::mem::MaybeUninit;
use core::ptr::null_mut;

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(CreateSchemaCommand(_, _, _, _));
pg_check_decl!(RenameSchema(_, _));
pg_check_decl!(AlterSchemaOwner_oid(_, _));
pg_check_decl!(AlterSchemaOwner(_, _));

/*
 * CREATE SCHEMA
 *
 * Note: caller should pass in location information for the whole
 * CREATE SCHEMA statement, which in turn we pass down as the location
 * of the component commands.  This comports with our general plan of
 * reporting location/len for the whole command even when executing
 * a subquery.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateSchemaCommand(
    pstate: *mut ParseState,
    stmt: *mut CreateSchemaStmt,
    stmt_location: c_int,
    stmt_len: c_int,
) -> Oid {
    pg_func!(CreateSchemaCommand);

    let mut schemaName: *const c_char = (*stmt).schemaname;
    let mut namespaceId: Oid;
    let parsetree_list: *mut List;
    let mut parsetree_item: *mut ListCell;
    let owner_uid: Oid;
    /* uninitialized in the C; filled in by the callee */
    let mut saved_uid: Oid = 0;
    /* uninitialized in the C; filled in by the callee */
    let mut save_sec_context: c_int = 0;
    let save_nestlevel: c_int;
    let mut nsp: *mut c_char = namespace_search_path;
    let aclresult: AclResult;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let mut pathbuf = MaybeUninit::<StringInfoData>::uninit();

    GetUserIdAndSecContext(&raw mut saved_uid, &raw mut save_sec_context);

    /*
     * Who is supposed to own the new schema?
     */
    if !(*stmt).authrole.is_null() {
        owner_uid = get_rolespec_oid((*stmt).authrole, false);
    } else {
        owner_uid = saved_uid;
    }

    /* fill schema name with the user name if not specified */
    if schemaName.is_null() {
        let tuple: HeapTuple;

        tuple = SearchSysCache1(AUTHOID, ObjectIdGetDatum(owner_uid));
        if !HeapTupleIsValid(tuple) {
            elog!(ERROR, "cache lookup failed for role %u", owner_uid);
        }
        schemaName = pstrdup(NameStr(
            &raw const (*(GETSTRUCT(tuple) as Form_pg_authid)).rolname,
        ));
        ReleaseSysCache(tuple);
    }

    /*
     * To create a schema, must have schema-create privilege on the current
     * database and must be able to become the target role (this does not
     * imply that the target role itself must have create-schema privilege).
     * The latter provision guards against "giveaway" attacks.  Note that a
     * superuser will always have both of these privileges a fortiori.
     */
    aclresult = object_aclcheck(
        DatabaseRelationId as Oid,
        MyDatabaseId,
        saved_uid,
        ACL_CREATE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_DATABASE, get_database_name(MyDatabaseId));
    }

    check_can_set_role(saved_uid, owner_uid);

    /* Additional check to protect reserved schema names */
    if !allowSystemTableMods && IsReservedName(schemaName) {
        ereport!(
            ERROR,
            errcode(ERRCODE_RESERVED_NAME),
            errmsg!("unacceptable schema name \"%s\"", schemaName),
            errdetail!("The prefix \"pg_\" is reserved for system schemas.")
        );
    }

    /*
     * If if_not_exists was given and the schema already exists, bail out.
     * (Note: we needn't check this when not if_not_exists, because
     * NamespaceCreate will complain anyway.)  We could do this before making
     * the permissions checks, but since CREATE TABLE IF NOT EXISTS makes its
     * creation-permission check first, we do likewise.
     */
    if (*stmt).if_not_exists {
        namespaceId = get_namespace_oid(schemaName, true);
        if OidIsValid(namespaceId) {
            /*
             * If we are in an extension script, insist that the pre-existing
             * object be a member of the extension, to avoid security risks.
             */
            ObjectAddressSet(&raw mut address, NamespaceRelationId as Oid, namespaceId);
            checkMembershipInCurrentExtension(&raw const address);

            /* OK to skip */
            ereport!(
                NOTICE,
                errcode(ERRCODE_DUPLICATE_SCHEMA),
                errmsg!("schema \"%s\" already exists, skipping", schemaName)
            );
            return InvalidOid;
        }
    }

    /*
     * If the requested authorization is different from the current user,
     * temporarily set the current user so that the object(s) will be created
     * with the correct ownership.
     *
     * (The setting will be restored at the end of this routine, or in case of
     * error, transaction abort will clean things up.)
     */
    if saved_uid != owner_uid {
        SetUserIdAndSecContext(owner_uid, save_sec_context | SECURITY_LOCAL_USERID_CHANGE);
    }

    /* Create the schema's namespace */
    namespaceId = NamespaceCreate(schemaName, owner_uid, false);

    /* Advance cmd counter to make the namespace visible */
    CommandCounterIncrement();

    /*
     * Prepend the new schema to the current search path.
     *
     * We use the equivalent of a function SET option to allow the setting to
     * persist for exactly the duration of the schema creation.  guc.c also
     * takes care of undoing the setting on error.
     */
    save_nestlevel = NewGUCNestLevel();

    initStringInfo(pathbuf.as_mut_ptr());
    appendStringInfoString(pathbuf.as_mut_ptr(), quote_identifier(schemaName));

    while scanner_isspace(*nsp) {
        nsp = nsp.add(1);
    }

    if *nsp != b'\0' as c_char {
        appendStringInfo!(pathbuf.as_mut_ptr(), ", %s", nsp);
    }

    let _ = set_config_option(
        c"search_path".as_ptr(),
        (*pathbuf.as_ptr()).data,
        PGC_USERSET,
        PGC_S_SESSION,
        GUC_ACTION_SAVE,
        true,
        0,
        false,
    );

    /*
     * Report the new schema to possibly interested event triggers.  Note we
     * must do this here and not in ProcessUtilitySlow because otherwise the
     * objects created below are reported before the schema, which would be
     * wrong.
     */
    ObjectAddressSet(&raw mut address, NamespaceRelationId as Oid, namespaceId);
    EventTriggerCollectSimpleCommand(address, InvalidObjectAddress, stmt as *mut Node);

    /*
     * Examine the list of commands embedded in the CREATE SCHEMA command, and
     * reorganize them into a sequentially executable order with no forward
     * references.  Note that the result is still a list of raw parsetrees ---
     * we cannot, in general, run parse analysis on one statement until we
     * have actually executed the prior ones.
     */
    parsetree_list = transformCreateSchemaStmtElements(pstate, (*stmt).schemaElts, schemaName);

    /*
     * Execute each command contained in the CREATE SCHEMA.  Since the grammar
     * allows only utility commands in CREATE SCHEMA, there is no need to pass
     * them through parse_analyze_*() or the rewriter; we can just hand them
     * straight to ProcessUtility.
     */
    foreach!(parsetree_item, parsetree_list, {
        let stmt: *mut Node = *lfirst(parsetree_item) as *mut Node;
        let wrapper: *mut PlannedStmt;

        /* need to make a wrapper PlannedStmt */
        wrapper = makeNode::<PlannedStmt>(T_PlannedStmt);
        (*wrapper).commandType = CMD_UTILITY;
        (*wrapper).canSetTag = false;
        (*wrapper).utilityStmt = stmt;
        (*wrapper).stmt_location = stmt_location as ParseLoc;
        (*wrapper).stmt_len = stmt_len as ParseLoc;
        (*wrapper).planOrigin = PLAN_STMT_INTERNAL;

        /* do this step */
        ProcessUtility(
            wrapper,
            (*pstate).p_sourcetext,
            false,
            PROCESS_UTILITY_SUBCOMMAND,
            null_mut(),
            null_mut(),
            None_Receiver,
            null_mut(),
        );

        /* make sure later steps can see the object created here */
        CommandCounterIncrement();
    });

    /*
     * Restore the GUC variable search_path we set above.
     */
    AtEOXact_GUC(true, save_nestlevel);

    /* Reset current user and security context */
    SetUserIdAndSecContext(saved_uid, save_sec_context);

    namespaceId
}

/*
 * Rename schema
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RenameSchema(
    oldname: *const c_char,
    newname: *const c_char,
) -> ObjectAddress {
    pg_func!(RenameSchema);

    let address: ObjectAddress;
    let nspOid: Oid;
    let tup: HeapTuple;
    let rel: Relation;
    let aclresult: AclResult;
    let nspform: Form_pg_namespace;

    /* Locking before priv checks is bad, but DROP SCHEMA does the same. */
    address = get_object_address(
        OBJECT_SCHEMA,
        makeString(pstrdup(oldname)) as *mut Node,
        null_mut(),
        AccessExclusiveLock,
        false,
    );
    nspOid = address.objectId;

    rel = table_open(NamespaceRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCacheCopy1(NAMESPACEOID, ObjectIdGetDatum(nspOid));
    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for schema %u", nspOid);
    }

    nspform = GETSTRUCT(tup) as Form_pg_namespace;

    /* make sure the new name doesn't exist */
    if OidIsValid(get_namespace_oid(newname, true)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_SCHEMA),
            errmsg!("schema \"%s\" already exists", newname)
        );
    }

    /* must be owner */
    if !object_ownercheck(NamespaceRelationId as Oid, nspOid, GetUserId()) {
        aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_SCHEMA, oldname);
    }

    /* must have CREATE privilege on database */
    aclresult = object_aclcheck(
        DatabaseRelationId as Oid,
        MyDatabaseId,
        GetUserId(),
        ACL_CREATE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_DATABASE, get_database_name(MyDatabaseId));
    }

    if !allowSystemTableMods && IsReservedName(newname) {
        ereport!(
            ERROR,
            errcode(ERRCODE_RESERVED_NAME),
            errmsg!("unacceptable schema name \"%s\"", newname),
            errdetail!("The prefix \"pg_\" is reserved for system schemas.")
        );
    }

    /* rename */
    namestrcpy(&raw mut (*nspform).nspname, newname);
    CatalogTupleUpdate(rel, &raw const (*tup).t_self, tup);

    InvokeObjectPostAlterHook(NamespaceRelationId as Oid, nspOid, 0);

    table_close(rel, NoLock);
    heap_freetuple(tup);

    address
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterSchemaOwner_oid(schemaoid: Oid, newOwnerId: Oid) {
    pg_func!(AlterSchemaOwner_oid);

    let tup: HeapTuple;
    let rel: Relation;

    rel = table_open(NamespaceRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCache1(NAMESPACEOID, ObjectIdGetDatum(schemaoid));
    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for schema %u", schemaoid);
    }

    AlterSchemaOwner_internal(tup, rel, newOwnerId);

    ReleaseSysCache(tup);

    table_close(rel, RowExclusiveLock);
}

/*
 * Change schema owner
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterSchemaOwner(name: *const c_char, newOwnerId: Oid) -> ObjectAddress {
    pg_func!(AlterSchemaOwner);

    let nspOid: Oid;
    let tup: HeapTuple;
    let rel: Relation;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let nspform: Form_pg_namespace;

    rel = table_open(NamespaceRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCache1(NAMESPACENAME, CStringGetDatum(name));
    if !HeapTupleIsValid(tup) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_SCHEMA),
            errmsg!("schema \"%s\" does not exist", name)
        );
    }

    nspform = GETSTRUCT(tup) as Form_pg_namespace;
    nspOid = (*nspform).oid;

    AlterSchemaOwner_internal(tup, rel, newOwnerId);

    ObjectAddressSet(&raw mut address, NamespaceRelationId as Oid, nspOid);

    ReleaseSysCache(tup);

    table_close(rel, RowExclusiveLock);

    address
}

unsafe fn AlterSchemaOwner_internal(tup: HeapTuple, rel: Relation, newOwnerId: Oid) {
    let nspForm: Form_pg_namespace;

    Assert!((*tup).t_tableOid == NamespaceRelationId as Oid);
    Assert!(RelationGetRelid(rel) == NamespaceRelationId as Oid);

    nspForm = GETSTRUCT(tup) as Form_pg_namespace;

    /*
     * If the new owner is the same as the existing owner, consider the
     * command to have succeeded.  This is for dump restoration purposes.
     */
    if (*nspForm).nspowner != newOwnerId {
        /* uninitialized in the C */
        let mut repl_val: [Datum; Natts_pg_namespace as usize] = [0; Natts_pg_namespace as usize];
        let mut repl_null: [bool; Natts_pg_namespace as usize] =
            [false; Natts_pg_namespace as usize];
        let mut repl_repl: [bool; Natts_pg_namespace as usize] =
            [false; Natts_pg_namespace as usize];
        let newAcl: *mut Acl;
        let aclDatum: Datum;
        /* uninitialized in the C; filled in by the callee */
        let mut isNull: bool = false;
        let newtuple: HeapTuple;
        let aclresult: AclResult;

        /* Otherwise, must be owner of the existing object */
        if !object_ownercheck(NamespaceRelationId as Oid, (*nspForm).oid, GetUserId()) {
            aclcheck_error(
                ACLCHECK_NOT_OWNER,
                OBJECT_SCHEMA,
                NameStr(&raw const (*nspForm).nspname),
            );
        }

        /* Must be able to become new owner */
        check_can_set_role(GetUserId(), newOwnerId);

        /*
         * must have create-schema rights
         *
         * NOTE: This is different from other alter-owner checks in that the
         * current user is checked for create privileges instead of the
         * destination owner.  This is consistent with the CREATE case for
         * schemas.  Because superusers will always have this right, we need
         * no special case for them.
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

        memset(
            repl_null.as_mut_ptr().cast(),
            false as c_int,
            size_of_val(&repl_null),
        );
        memset(
            repl_repl.as_mut_ptr().cast(),
            false as c_int,
            size_of_val(&repl_repl),
        );

        repl_repl[(Anum_pg_namespace_nspowner - 1) as usize] = true;
        repl_val[(Anum_pg_namespace_nspowner - 1) as usize] = ObjectIdGetDatum(newOwnerId);

        /*
         * Determine the modified ACL for the new owner.  This is only
         * necessary when the ACL is non-null.
         */
        aclDatum = SysCacheGetAttr(
            NAMESPACENAME,
            tup,
            Anum_pg_namespace_nspacl as AttrNumber,
            &raw mut isNull,
        );
        if !isNull {
            newAcl = aclnewowner(DatumGetAclP(aclDatum), (*nspForm).nspowner, newOwnerId);
            repl_repl[(Anum_pg_namespace_nspacl - 1) as usize] = true;
            repl_val[(Anum_pg_namespace_nspacl - 1) as usize] = PointerGetDatum(newAcl);
        }

        newtuple = heap_modify_tuple(
            tup,
            RelationGetDescr(rel),
            repl_val.as_ptr(),
            repl_null.as_ptr(),
            repl_repl.as_ptr(),
        );

        CatalogTupleUpdate(rel, &raw const (*newtuple).t_self, newtuple);

        heap_freetuple(newtuple);

        /* Update owner dependency reference */
        changeDependencyOnOwner(NamespaceRelationId as Oid, (*nspForm).oid, newOwnerId);
    }

    InvokeObjectPostAlterHook(NamespaceRelationId as Oid, (*nspForm).oid, 0);
}
