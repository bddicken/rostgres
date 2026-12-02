/*-------------------------------------------------------------------------
 *
 * alter.rs
 *	  Drivers for generic alter commands
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/alter.rs
 *
 * Ported from alter.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

#[cfg(ENFORCE_REGRESSION_TEST_NAME_RESTRICTIONS)]
use pg_sys::libc::strncmp;
use pg_sys::*;

pg_check_decl!(ExecRenameStmt(_));
pg_check_decl!(ExecAlterObjectDependsStmt(_, _));
pg_check_decl!(ExecAlterObjectSchemaStmt(_, _));
pg_check_decl!(AlterObjectNamespace_oid(_, _, _, _));
pg_check_decl!(ExecAlterOwnerStmt(_));
pg_check_decl!(AlterObjectOwner_internal(_, _, _));

/*
 * Raise an error to the effect that an object of the given name is already
 * present in the given namespace.
 */
unsafe fn report_name_conflict(classId: Oid, name: *const c_char) {
    pg_func!(report_name_conflict);

    let msgfmt: *const c_char;

    match classId {
        c if c == EventTriggerRelationId as Oid => {
            msgfmt = c"event trigger \"%s\" already exists".as_ptr(); /* gettext_noop */
        }
        c if c == ForeignDataWrapperRelationId as Oid => {
            msgfmt = c"foreign-data wrapper \"%s\" already exists".as_ptr(); /* gettext_noop */
        }
        c if c == ForeignServerRelationId as Oid => {
            msgfmt = c"server \"%s\" already exists".as_ptr(); /* gettext_noop */
        }
        c if c == LanguageRelationId as Oid => {
            msgfmt = c"language \"%s\" already exists".as_ptr(); /* gettext_noop */
        }
        c if c == PublicationRelationId as Oid => {
            msgfmt = c"publication \"%s\" already exists".as_ptr(); /* gettext_noop */
        }
        c if c == SubscriptionRelationId as Oid => {
            msgfmt = c"subscription \"%s\" already exists".as_ptr(); /* gettext_noop */
        }
        _ => {
            elog!(ERROR, "unsupported object class: %u", classId);
        }
    }

    /*
     * The format comes from a variable, so errmsg() is called directly:
     * errmsg! takes only a literal.  Each of the formats above has one %s,
     * matching name.
     */
    ereport!(
        ERROR,
        errcode(ERRCODE_DUPLICATE_OBJECT),
        errmsg(msgfmt, name)
    );
}

unsafe fn report_namespace_conflict(classId: Oid, name: *const c_char, nspOid: Oid) {
    pg_func!(report_namespace_conflict);

    let msgfmt: *const c_char;

    Assert!(OidIsValid(nspOid));

    match classId {
        c if c == ConversionRelationId as Oid => {
            msgfmt = c"conversion \"%s\" already exists in schema \"%s\"".as_ptr(); /* gettext_noop */
        }
        c if c == StatisticExtRelationId as Oid => {
            msgfmt = c"statistics object \"%s\" already exists in schema \"%s\"".as_ptr(); /* gettext_noop */
        }
        c if c == TSParserRelationId as Oid => {
            msgfmt = c"text search parser \"%s\" already exists in schema \"%s\"".as_ptr(); /* gettext_noop */
        }
        c if c == TSDictionaryRelationId as Oid => {
            msgfmt = c"text search dictionary \"%s\" already exists in schema \"%s\"".as_ptr(); /* gettext_noop */
        }
        c if c == TSTemplateRelationId as Oid => {
            msgfmt = c"text search template \"%s\" already exists in schema \"%s\"".as_ptr(); /* gettext_noop */
        }
        c if c == TSConfigRelationId as Oid => {
            msgfmt = c"text search configuration \"%s\" already exists in schema \"%s\"".as_ptr(); /* gettext_noop */
        }
        _ => {
            elog!(ERROR, "unsupported object class: %u", classId);
        }
    }

    /*
     * The format comes from a variable, so errmsg() is called directly:
     * errmsg! takes only a literal.  Each of the formats above has two %s,
     * matching name and the namespace name.
     */
    ereport!(
        ERROR,
        errcode(ERRCODE_DUPLICATE_OBJECT),
        errmsg(msgfmt, name, get_namespace_name(nspOid))
    );
}

/*
 * AlterObjectRename_internal
 *
 * Generic function to rename the given object, for simple cases (won't
 * work for tables, nor other cases where we need to do more than change
 * the name column of a single catalog entry).
 *
 * rel: catalog relation containing object (RowExclusiveLock'd by caller)
 * objectId: OID of object to be renamed
 * new_name: CString representation of new name
 */
unsafe fn AlterObjectRename_internal(rel: Relation, objectId: Oid, new_name: *const c_char) {
    pg_func!(AlterObjectRename_internal);

    let classId: Oid = RelationGetRelid(rel);
    let oidCacheId: SysCacheIdentifier = get_object_catcache_oid(classId);
    let nameCacheId: SysCacheIdentifier = get_object_catcache_name(classId);
    let Anum_name: AttrNumber = get_object_attnum_name(classId);
    let Anum_namespace: AttrNumber = get_object_attnum_namespace(classId);
    let Anum_owner: AttrNumber = get_object_attnum_owner(classId);
    let oldtup: HeapTuple;
    let newtup: HeapTuple;
    let mut datum: Datum;
    let mut isnull: bool = false;
    let namespaceId: Oid;
    let ownerId: Oid;
    let old_name: *mut c_char;
    let mut aclresult: AclResult;
    let values: *mut Datum;
    let nulls: *mut bool;
    let replaces: *mut bool;
    /* uninitialized in the C */
    let mut nameattrdata: NameData = NameData {
        data: [0; NAMEDATALEN as usize],
    };

    oldtup = SearchSysCache1(oidCacheId, ObjectIdGetDatum(objectId));
    if !HeapTupleIsValid(oldtup) {
        elog!(
            ERROR,
            "cache lookup failed for object %u of catalog \"%s\"",
            objectId,
            RelationGetRelationName(rel)
        );
    }

    datum = heap_getattr(
        oldtup,
        Anum_name as c_int,
        RelationGetDescr(rel),
        &raw mut isnull,
    );
    Assert!(!isnull);
    old_name = NameStr(DatumGetName(datum));

    /* Get OID of namespace */
    if Anum_namespace > 0 {
        datum = heap_getattr(
            oldtup,
            Anum_namespace as c_int,
            RelationGetDescr(rel),
            &raw mut isnull,
        );
        Assert!(!isnull);
        namespaceId = DatumGetObjectId(datum);
    } else {
        namespaceId = InvalidOid;
    }

    /* Permission checks ... superusers can always do it */
    if !superuser() {
        /* Fail if object does not have an explicit owner */
        if Anum_owner <= 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!(
                    "must be superuser to rename %s",
                    getObjectDescriptionOids(classId, objectId)
                )
            );
        }

        /* Otherwise, must be owner of the existing object */
        datum = heap_getattr(
            oldtup,
            Anum_owner as c_int,
            RelationGetDescr(rel),
            &raw mut isnull,
        );
        Assert!(!isnull);
        ownerId = DatumGetObjectId(datum);

        if !has_privs_of_role(GetUserId(), ownerId) {
            aclcheck_error(
                ACLCHECK_NOT_OWNER,
                get_object_type(classId, objectId),
                old_name,
            );
        }

        /* User must have CREATE privilege on the namespace */
        if OidIsValid(namespaceId) {
            aclresult = object_aclcheck(
                NamespaceRelationId as Oid,
                namespaceId,
                GetUserId(),
                ACL_CREATE as AclMode,
            );
            if aclresult != ACLCHECK_OK {
                aclcheck_error(aclresult, OBJECT_SCHEMA, get_namespace_name(namespaceId));
            }
        }

        if classId == SubscriptionRelationId as Oid {
            let form: Form_pg_subscription;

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

            /*
             * Don't allow non-superuser modification of a subscription with
             * password_required=false.
             */
            form = GETSTRUCT(oldtup) as Form_pg_subscription;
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
        }
    }

    /*
     * Check for duplicate name (more friendly than unique-index failure).
     * Since this is just a friendliness check, we can just skip it in cases
     * where there isn't suitable support.
     */
    if classId == ProcedureRelationId as Oid {
        let proc_: Form_pg_proc = GETSTRUCT(oldtup) as Form_pg_proc;

        IsThereFunctionInNamespace(
            new_name,
            (*proc_).pronargs as c_int,
            &raw mut (*proc_).proargtypes,
            (*proc_).pronamespace,
        );
    } else if classId == CollationRelationId as Oid {
        let coll: Form_pg_collation = GETSTRUCT(oldtup) as Form_pg_collation;

        IsThereCollationInNamespace(new_name, (*coll).collnamespace);
    } else if classId == OperatorClassRelationId as Oid {
        let opc: Form_pg_opclass = GETSTRUCT(oldtup) as Form_pg_opclass;

        IsThereOpClassInNamespace(new_name, (*opc).opcmethod, (*opc).opcnamespace);
    } else if classId == OperatorFamilyRelationId as Oid {
        let opf: Form_pg_opfamily = GETSTRUCT(oldtup) as Form_pg_opfamily;

        IsThereOpFamilyInNamespace(new_name, (*opf).opfmethod, (*opf).opfnamespace);
    } else if classId == SubscriptionRelationId as Oid {
        if SearchSysCacheExists2(
            SUBSCRIPTIONNAME,
            ObjectIdGetDatum(MyDatabaseId),
            CStringGetDatum(new_name),
        ) {
            report_name_conflict(classId, new_name);
        }

        /* Also enforce regression testing naming rules, if enabled */
        #[cfg(ENFORCE_REGRESSION_TEST_NAME_RESTRICTIONS)]
        if strncmp(new_name, c"regress_".as_ptr(), 8) != 0 {
            elog!(
                WARNING,
                "subscriptions created by regression test cases should have names starting with \"regress_\""
            );
        }

        /* Wake up related replication workers to handle this change quickly */
        LogicalRepWorkersWakeupAtCommit(objectId);
    } else if nameCacheId >= 0 {
        if OidIsValid(namespaceId) {
            if SearchSysCacheExists2(
                nameCacheId,
                CStringGetDatum(new_name),
                ObjectIdGetDatum(namespaceId),
            ) {
                report_namespace_conflict(classId, new_name, namespaceId);
            }
        } else if SearchSysCacheExists1(nameCacheId, CStringGetDatum(new_name)) {
            report_name_conflict(classId, new_name);
        }
    }

    /* Build modified tuple */
    values = palloc0((RelationGetNumberOfAttributes(rel) as usize).wrapping_mul(size_of::<Datum>()))
        as *mut Datum;
    nulls = palloc0((RelationGetNumberOfAttributes(rel) as usize).wrapping_mul(size_of::<bool>()))
        as *mut bool;
    replaces =
        palloc0((RelationGetNumberOfAttributes(rel) as usize).wrapping_mul(size_of::<bool>()))
            as *mut bool;
    namestrcpy(&raw mut nameattrdata, new_name);
    *values.offset((Anum_name as c_int - 1) as isize) = NameGetDatum(&raw const nameattrdata);
    *replaces.offset((Anum_name as c_int - 1) as isize) = true;
    newtup = heap_modify_tuple(oldtup, RelationGetDescr(rel), values, nulls, replaces);

    /* Perform actual update */
    CatalogTupleUpdate(rel, &raw mut (*oldtup).t_self, newtup);

    InvokeObjectPostAlterHook(classId, objectId, 0);

    /* Do post catalog-update tasks */
    if classId == PublicationRelationId as Oid {
        let pub_: Form_pg_publication = GETSTRUCT(oldtup) as Form_pg_publication;

        /*
         * Invalidate relsynccache entries.
         *
         * Unlike ALTER PUBLICATION ADD/SET/DROP commands, renaming a
         * publication does not impact the publication status of tables. So,
         * we don't need to invalidate relcache to rebuild the rd_pubdesc.
         * Instead, we invalidate only the relsyncache.
         */
        InvalidatePubRelSyncCache((*pub_).oid, (*pub_).puballtables);
    }

    /* Release memory */
    pfree(values as *mut c_void);
    pfree(nulls as *mut c_void);
    pfree(replaces as *mut c_void);
    heap_freetuple(newtup);

    ReleaseSysCache(oldtup);
}

/*
 * Executes an ALTER OBJECT / RENAME TO statement.  Based on the object
 * type, the function appropriate to that type is executed.
 *
 * Return value is the address of the renamed object.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecRenameStmt(stmt: *mut RenameStmt) -> ObjectAddress {
    pg_func!(ExecRenameStmt);

    match (*stmt).renameType {
        OBJECT_TABCONSTRAINT | OBJECT_DOMCONSTRAINT => RenameConstraint(stmt),

        OBJECT_DATABASE => RenameDatabase((*stmt).subname, (*stmt).newname),

        OBJECT_ROLE => RenameRole((*stmt).subname, (*stmt).newname),

        OBJECT_SCHEMA => RenameSchema((*stmt).subname, (*stmt).newname),

        OBJECT_TABLESPACE => RenameTableSpace((*stmt).subname, (*stmt).newname),

        OBJECT_TABLE | OBJECT_SEQUENCE | OBJECT_VIEW | OBJECT_MATVIEW | OBJECT_INDEX
        | OBJECT_FOREIGN_TABLE => RenameRelation(stmt),

        OBJECT_COLUMN | OBJECT_ATTRIBUTE => renameatt(stmt),

        OBJECT_RULE => RenameRewriteRule((*stmt).relation, (*stmt).subname, (*stmt).newname),

        OBJECT_TRIGGER => renametrig(stmt),

        OBJECT_POLICY => rename_policy(stmt),

        OBJECT_DOMAIN | OBJECT_TYPE => RenameType(stmt),

        OBJECT_AGGREGATE
        | OBJECT_COLLATION
        | OBJECT_CONVERSION
        | OBJECT_EVENT_TRIGGER
        | OBJECT_FDW
        | OBJECT_FOREIGN_SERVER
        | OBJECT_FUNCTION
        | OBJECT_OPCLASS
        | OBJECT_OPFAMILY
        | OBJECT_LANGUAGE
        | OBJECT_PROCEDURE
        | OBJECT_ROUTINE
        | OBJECT_STATISTIC_EXT
        | OBJECT_TSCONFIGURATION
        | OBJECT_TSDICTIONARY
        | OBJECT_TSPARSER
        | OBJECT_TSTEMPLATE
        | OBJECT_PUBLICATION
        | OBJECT_SUBSCRIPTION => {
            let address: ObjectAddress;
            let catalog: Relation;

            address = get_object_address(
                (*stmt).renameType,
                (*stmt).object,
                null_mut(),
                AccessExclusiveLock as LOCKMODE,
                false,
            );

            catalog = table_open(address.classId, RowExclusiveLock as LOCKMODE);
            AlterObjectRename_internal(catalog, address.objectId, (*stmt).newname);
            table_close(catalog, RowExclusiveLock as LOCKMODE);

            address
        }

        _ => {
            elog!(
                ERROR,
                "unrecognized rename stmt type: %d",
                (*stmt).renameType as c_int
            );
            /* return InvalidObjectAddress;  keep compiler happy: unreachable */
        }
    }
}

/*
 * Executes an ALTER OBJECT / [NO] DEPENDS ON EXTENSION statement.
 *
 * Return value is the address of the altered object.  refAddress is an output
 * argument which, if not null, receives the address of the object that the
 * altered object now depends on.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecAlterObjectDependsStmt(
    stmt: *mut AlterObjectDependsStmt,
    refAddress: *mut ObjectAddress,
) -> ObjectAddress {
    let address: ObjectAddress;
    let refAddr: ObjectAddress;
    let mut rel: Relation = null_mut();

    address = get_object_address_rv(
        (*stmt).objectType,
        (*stmt).relation,
        (*stmt).object as *mut List,
        &raw mut rel,
        AccessExclusiveLock as LOCKMODE,
        false,
    );

    /*
     * Verify that the user is entitled to run the command.
     *
     * We don't check any privileges on the extension, because that's not
     * needed.  The object owner is stipulating, by running this command, that
     * the extension owner can drop the object whenever they feel like it,
     * which is not considered a problem.
     */
    check_object_ownership(
        GetUserId(),
        (*stmt).objectType,
        address,
        (*stmt).object,
        rel,
    );

    /*
     * If a relation was involved, it would have been opened and locked. We
     * don't need the relation here, but we'll retain the lock until commit.
     */
    if !rel.is_null() {
        table_close(rel, NoLock as LOCKMODE);
    }

    refAddr = get_object_address(
        OBJECT_EXTENSION,
        (*stmt).extname as *mut Node,
        null_mut(),
        AccessExclusiveLock as LOCKMODE,
        false,
    );
    if !refAddress.is_null() {
        *refAddress = refAddr;
    }

    if (*stmt).remove {
        deleteDependencyRecordsForSpecific(
            address.classId,
            address.objectId,
            DEPENDENCY_AUTO_EXTENSION as c_char,
            refAddr.classId,
            refAddr.objectId,
        );
    } else {
        let currexts: *mut List;

        /* Avoid duplicates */
        currexts = getAutoExtensionsOfObject(address.classId, address.objectId);
        if !list_member_oid(currexts, refAddr.objectId) {
            recordDependencyOn(
                &raw const address,
                &raw const refAddr,
                DEPENDENCY_AUTO_EXTENSION,
            );
        }
    }

    address
}

/*
 * Executes an ALTER OBJECT / SET SCHEMA statement.  Based on the object
 * type, the function appropriate to that type is executed.
 *
 * Return value is that of the altered object.
 *
 * oldSchemaAddr is an output argument which, if not NULL, is set to the object
 * address of the original schema.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecAlterObjectSchemaStmt(
    stmt: *mut AlterObjectSchemaStmt,
    oldSchemaAddr: *mut ObjectAddress,
) -> ObjectAddress {
    pg_func!(ExecAlterObjectSchemaStmt);

    let address: ObjectAddress;
    /* uninitialized in the C */
    let mut oldNspOid: Oid = 0;

    match (*stmt).objectType {
        OBJECT_EXTENSION => {
            address = AlterExtensionNamespace(
                strVal((*stmt).object),
                (*stmt).newschema,
                if !oldSchemaAddr.is_null() {
                    &raw mut oldNspOid
                } else {
                    null_mut()
                },
            );
        }

        OBJECT_FOREIGN_TABLE | OBJECT_SEQUENCE | OBJECT_TABLE | OBJECT_VIEW | OBJECT_MATVIEW => {
            address = AlterTableNamespace(
                stmt,
                if !oldSchemaAddr.is_null() {
                    &raw mut oldNspOid
                } else {
                    null_mut()
                },
            );
        }

        OBJECT_DOMAIN | OBJECT_TYPE => {
            address = AlterTypeNamespace(
                castNode::<List, Node>(T_List, (*stmt).object),
                (*stmt).newschema,
                (*stmt).objectType,
                if !oldSchemaAddr.is_null() {
                    &raw mut oldNspOid
                } else {
                    null_mut()
                },
            );
        }

        /* generic code path */
        OBJECT_AGGREGATE
        | OBJECT_COLLATION
        | OBJECT_CONVERSION
        | OBJECT_FUNCTION
        | OBJECT_OPERATOR
        | OBJECT_OPCLASS
        | OBJECT_OPFAMILY
        | OBJECT_PROCEDURE
        | OBJECT_ROUTINE
        | OBJECT_STATISTIC_EXT
        | OBJECT_TSCONFIGURATION
        | OBJECT_TSDICTIONARY
        | OBJECT_TSPARSER
        | OBJECT_TSTEMPLATE => {
            let catalog: Relation;
            let classId: Oid;
            let nspOid: Oid;

            address = get_object_address(
                (*stmt).objectType,
                (*stmt).object,
                null_mut(),
                AccessExclusiveLock as LOCKMODE,
                false,
            );
            classId = address.classId;
            catalog = table_open(classId, RowExclusiveLock as LOCKMODE);
            nspOid = LookupCreationNamespace((*stmt).newschema);

            oldNspOid = AlterObjectNamespace_internal(catalog, address.objectId, nspOid);
            table_close(catalog, RowExclusiveLock as LOCKMODE);
        }

        _ => {
            elog!(
                ERROR,
                "unrecognized AlterObjectSchemaStmt type: %d",
                (*stmt).objectType as c_int
            );
            /* return InvalidObjectAddress;  keep compiler happy: unreachable */
        }
    }

    if !oldSchemaAddr.is_null() {
        ObjectAddressSet(oldSchemaAddr, NamespaceRelationId as Oid, oldNspOid);
    }

    address
}

/*
 * Change an object's namespace given its classOid and object Oid.
 *
 * Objects that don't have a namespace should be ignored, as should
 * dependent types such as array types.
 *
 * This function is currently used only by ALTER EXTENSION SET SCHEMA,
 * so it only needs to cover object kinds that can be members of an
 * extension, and it can silently ignore dependent types --- we assume
 * those will be moved when their parent object is moved.
 *
 * Returns the OID of the object's previous namespace, or InvalidOid if
 * object doesn't have a schema or was ignored due to being a dependent type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterObjectNamespace_oid(
    classId: Oid,
    objid: Oid,
    nspOid: Oid,
    objsMoved: *mut ObjectAddresses,
) -> Oid {
    let mut oldNspOid: Oid = InvalidOid;

    match classId {
        c if c == RelationRelationId as Oid => {
            let rel: Relation;

            rel = relation_open(objid, AccessExclusiveLock as LOCKMODE);
            oldNspOid = RelationGetNamespace(rel);

            AlterTableNamespaceInternal(rel, oldNspOid, nspOid, objsMoved);

            relation_close(rel, NoLock as LOCKMODE);
        }

        c if c == TypeRelationId as Oid => {
            oldNspOid = AlterTypeNamespace_oid(objid, nspOid, true, objsMoved);
        }

        c if c == ProcedureRelationId as Oid
            || c == CollationRelationId as Oid
            || c == ConversionRelationId as Oid
            || c == OperatorRelationId as Oid
            || c == OperatorClassRelationId as Oid
            || c == OperatorFamilyRelationId as Oid
            || c == StatisticExtRelationId as Oid
            || c == TSParserRelationId as Oid
            || c == TSDictionaryRelationId as Oid
            || c == TSTemplateRelationId as Oid
            || c == TSConfigRelationId as Oid =>
        {
            let catalog: Relation;

            catalog = table_open(classId, RowExclusiveLock as LOCKMODE);

            oldNspOid = AlterObjectNamespace_internal(catalog, objid, nspOid);

            table_close(catalog, RowExclusiveLock as LOCKMODE);
        }

        _ => {
            /* ignore object types that don't have schema-qualified names */
            Assert!(get_object_attnum_namespace(classId) as c_int == InvalidAttrNumber);
        }
    }

    oldNspOid
}

/*
 * Generic function to change the namespace of a given object, for simple
 * cases (won't work for tables, nor other cases where we need to do more
 * than change the namespace column of a single catalog entry).
 *
 * rel: catalog relation containing object (RowExclusiveLock'd by caller)
 * objid: OID of object to change the namespace of
 * nspOid: OID of new namespace
 *
 * Returns the OID of the object's previous namespace.
 */
unsafe fn AlterObjectNamespace_internal(rel: Relation, objid: Oid, nspOid: Oid) -> Oid {
    pg_func!(AlterObjectNamespace_internal);

    let classId: Oid = RelationGetRelid(rel);
    let oidCacheId: SysCacheIdentifier = get_object_catcache_oid(classId);
    let nameCacheId: SysCacheIdentifier = get_object_catcache_name(classId);
    let Anum_name: AttrNumber = get_object_attnum_name(classId);
    let Anum_namespace: AttrNumber = get_object_attnum_namespace(classId);
    let Anum_owner: AttrNumber = get_object_attnum_owner(classId);
    let oldNspOid: Oid;
    let name: Datum;
    let namespace: Datum;
    let mut isnull: bool = false;
    let tup: HeapTuple;
    let newtup: HeapTuple;
    let values: *mut Datum;
    let nulls: *mut bool;
    let replaces: *mut bool;

    tup = SearchSysCacheCopy1(oidCacheId, ObjectIdGetDatum(objid));
    if !HeapTupleIsValid(tup) {
        /* should not happen */
        elog!(
            ERROR,
            "cache lookup failed for object %u of catalog \"%s\"",
            objid,
            RelationGetRelationName(rel)
        );
    }

    name = heap_getattr(
        tup,
        Anum_name as c_int,
        RelationGetDescr(rel),
        &raw mut isnull,
    );
    Assert!(!isnull);
    namespace = heap_getattr(
        tup,
        Anum_namespace as c_int,
        RelationGetDescr(rel),
        &raw mut isnull,
    );
    Assert!(!isnull);
    oldNspOid = DatumGetObjectId(namespace);

    /*
     * If the object is already in the correct namespace, we don't need to do
     * anything except fire the object access hook.
     */
    if oldNspOid == nspOid {
        InvokeObjectPostAlterHook(classId, objid, 0);
        return oldNspOid;
    }

    /* Check basic namespace related issues */
    CheckSetNamespace(oldNspOid, nspOid);

    /* Permission checks ... superusers can always do it */
    if !superuser() {
        let owner: Datum;
        let ownerId: Oid;
        let aclresult: AclResult;

        /* Fail if object does not have an explicit owner */
        if Anum_owner <= 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!(
                    "must be superuser to set schema of %s",
                    getObjectDescriptionOids(classId, objid)
                )
            );
        }

        /* Otherwise, must be owner of the existing object */
        owner = heap_getattr(
            tup,
            Anum_owner as c_int,
            RelationGetDescr(rel),
            &raw mut isnull,
        );
        Assert!(!isnull);
        ownerId = DatumGetObjectId(owner);

        if !has_privs_of_role(GetUserId(), ownerId) {
            aclcheck_error(
                ACLCHECK_NOT_OWNER,
                get_object_type(classId, objid),
                NameStr(DatumGetName(name)),
            );
        }

        /* User must have CREATE privilege on new namespace */
        aclresult = object_aclcheck(
            NamespaceRelationId as Oid,
            nspOid,
            GetUserId(),
            ACL_CREATE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error(aclresult, OBJECT_SCHEMA, get_namespace_name(nspOid));
        }
    }

    /*
     * Check for duplicate name (more friendly than unique-index failure).
     * Since this is just a friendliness check, we can just skip it in cases
     * where there isn't suitable support.
     */
    if classId == ProcedureRelationId as Oid {
        let proc_: Form_pg_proc = GETSTRUCT(tup) as Form_pg_proc;

        IsThereFunctionInNamespace(
            NameStr(&raw const (*proc_).proname),
            (*proc_).pronargs as c_int,
            &raw mut (*proc_).proargtypes,
            nspOid,
        );
    } else if classId == CollationRelationId as Oid {
        let coll: Form_pg_collation = GETSTRUCT(tup) as Form_pg_collation;

        IsThereCollationInNamespace(NameStr(&raw const (*coll).collname), nspOid);
    } else if classId == OperatorClassRelationId as Oid {
        let opc: Form_pg_opclass = GETSTRUCT(tup) as Form_pg_opclass;

        IsThereOpClassInNamespace(NameStr(&raw const (*opc).opcname), (*opc).opcmethod, nspOid);
    } else if classId == OperatorFamilyRelationId as Oid {
        let opf: Form_pg_opfamily = GETSTRUCT(tup) as Form_pg_opfamily;

        IsThereOpFamilyInNamespace(NameStr(&raw const (*opf).opfname), (*opf).opfmethod, nspOid);
    } else if nameCacheId >= 0 && SearchSysCacheExists2(nameCacheId, name, ObjectIdGetDatum(nspOid))
    {
        report_namespace_conflict(classId, NameStr(DatumGetName(name)), nspOid);
    }

    /* Build modified tuple */
    values = palloc0((RelationGetNumberOfAttributes(rel) as usize).wrapping_mul(size_of::<Datum>()))
        as *mut Datum;
    nulls = palloc0((RelationGetNumberOfAttributes(rel) as usize).wrapping_mul(size_of::<bool>()))
        as *mut bool;
    replaces =
        palloc0((RelationGetNumberOfAttributes(rel) as usize).wrapping_mul(size_of::<bool>()))
            as *mut bool;
    *values.offset((Anum_namespace as c_int - 1) as isize) = ObjectIdGetDatum(nspOid);
    *replaces.offset((Anum_namespace as c_int - 1) as isize) = true;
    newtup = heap_modify_tuple(tup, RelationGetDescr(rel), values, nulls, replaces);

    /* Perform actual update */
    CatalogTupleUpdate(rel, &raw mut (*tup).t_self, newtup);

    /* Release memory */
    pfree(values as *mut c_void);
    pfree(nulls as *mut c_void);
    pfree(replaces as *mut c_void);

    /* update dependency to point to the new schema */
    if changeDependencyFor(
        classId,
        objid,
        NamespaceRelationId as Oid,
        oldNspOid,
        nspOid,
    ) != 1
    {
        elog!(
            ERROR,
            "could not change schema dependency for object %u",
            objid
        );
    }

    InvokeObjectPostAlterHook(classId, objid, 0);

    oldNspOid
}

/*
 * Executes an ALTER OBJECT / OWNER TO statement.  Based on the object
 * type, the function appropriate to that type is executed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecAlterOwnerStmt(stmt: *mut AlterOwnerStmt) -> ObjectAddress {
    pg_func!(ExecAlterOwnerStmt);

    let newowner: Oid = get_rolespec_oid((*stmt).newowner, false);

    match (*stmt).objectType {
        OBJECT_DATABASE => AlterDatabaseOwner(strVal((*stmt).object), newowner),

        OBJECT_SCHEMA => AlterSchemaOwner(strVal((*stmt).object), newowner),

        /* OBJECT_DOMAIN: same as TYPE */
        OBJECT_TYPE | OBJECT_DOMAIN => AlterTypeOwner(
            castNode::<List, Node>(T_List, (*stmt).object),
            newowner,
            (*stmt).objectType,
        ),
        /* break; (unreachable) */
        OBJECT_FDW => AlterForeignDataWrapperOwner(strVal((*stmt).object), newowner),

        OBJECT_FOREIGN_SERVER => AlterForeignServerOwner(strVal((*stmt).object), newowner),

        OBJECT_EVENT_TRIGGER => AlterEventTriggerOwner(strVal((*stmt).object), newowner),

        OBJECT_PUBLICATION => AlterPublicationOwner(strVal((*stmt).object), newowner),

        OBJECT_SUBSCRIPTION => AlterSubscriptionOwner(strVal((*stmt).object), newowner),

        /* Generic cases */
        OBJECT_AGGREGATE
        | OBJECT_COLLATION
        | OBJECT_CONVERSION
        | OBJECT_FUNCTION
        | OBJECT_LANGUAGE
        | OBJECT_LARGEOBJECT
        | OBJECT_OPERATOR
        | OBJECT_OPCLASS
        | OBJECT_OPFAMILY
        | OBJECT_PROCEDURE
        | OBJECT_ROUTINE
        | OBJECT_STATISTIC_EXT
        | OBJECT_TABLESPACE
        | OBJECT_TSDICTIONARY
        | OBJECT_TSCONFIGURATION => {
            let address: ObjectAddress;

            address = get_object_address(
                (*stmt).objectType,
                (*stmt).object,
                null_mut(),
                AccessExclusiveLock as LOCKMODE,
                false,
            );

            AlterObjectOwner_internal(address.classId, address.objectId, newowner);

            address
            /* break; (unreachable) */
        }

        _ => {
            elog!(
                ERROR,
                "unrecognized AlterOwnerStmt type: %d",
                (*stmt).objectType as c_int
            );
            /* return InvalidObjectAddress;  keep compiler happy: unreachable */
        }
    }
}

/*
 * Generic function to change the ownership of a given object, for simple
 * cases (won't work for tables, nor other cases where we need to do more than
 * change the ownership column of a single catalog entry).
 *
 * classId: OID of catalog containing object
 * objectId: OID of object to change the ownership of
 * new_ownerId: OID of new object owner
 *
 * This will work on large objects, but we have to beware of the fact that
 * classId isn't the OID of the catalog to modify in that case.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterObjectOwner_internal(classId: Oid, objectId: Oid, new_ownerId: Oid) {
    pg_func!(AlterObjectOwner_internal);

    /* For large objects, the catalog to modify is pg_largeobject_metadata */
    let catalogId: Oid = if classId == LargeObjectRelationId as Oid {
        LargeObjectMetadataRelationId as Oid
    } else {
        classId
    };
    let Anum_oid: AttrNumber = get_object_attnum_oid(catalogId);
    let Anum_owner: AttrNumber = get_object_attnum_owner(catalogId);
    let Anum_namespace: AttrNumber = get_object_attnum_namespace(catalogId);
    let Anum_acl: AttrNumber = get_object_attnum_acl(catalogId);
    let Anum_name: AttrNumber = get_object_attnum_name(catalogId);
    let rel: Relation;
    let oldtup: HeapTuple;
    let mut datum: Datum;
    let mut isnull: bool = false;
    let old_ownerId: Oid;
    let mut namespaceId: Oid = InvalidOid;

    rel = table_open(catalogId, RowExclusiveLock as LOCKMODE);

    /* Search tuple and lock it. */
    oldtup = get_catalog_object_by_oid_extended(rel, Anum_oid, objectId, true);
    if oldtup.is_null() {
        elog!(
            ERROR,
            "cache lookup failed for object %u of catalog \"%s\"",
            objectId,
            RelationGetRelationName(rel)
        );
    }

    datum = heap_getattr(
        oldtup,
        Anum_owner as c_int,
        RelationGetDescr(rel),
        &raw mut isnull,
    );
    Assert!(!isnull);
    old_ownerId = DatumGetObjectId(datum);

    if Anum_namespace as c_int != InvalidAttrNumber {
        datum = heap_getattr(
            oldtup,
            Anum_namespace as c_int,
            RelationGetDescr(rel),
            &raw mut isnull,
        );
        Assert!(!isnull);
        namespaceId = DatumGetObjectId(datum);
    }

    if old_ownerId != new_ownerId {
        let nattrs: AttrNumber;
        let newtup: HeapTuple;
        let values: *mut Datum;
        let nulls: *mut bool;
        let replaces: *mut bool;

        /* Superusers can bypass permission checks */
        if !superuser() {
            /* must be owner */
            if !has_privs_of_role(GetUserId(), old_ownerId) {
                let objname: *mut c_char;
                let mut namebuf: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];

                if Anum_name as c_int != InvalidAttrNumber {
                    datum = heap_getattr(
                        oldtup,
                        Anum_name as c_int,
                        RelationGetDescr(rel),
                        &raw mut isnull,
                    );
                    Assert!(!isnull);
                    objname = NameStr(DatumGetName(datum));
                } else {
                    snprintf!(
                        namebuf.as_mut_ptr(),
                        size_of::<[c_char; NAMEDATALEN as usize]>(),
                        "%u",
                        objectId
                    );
                    objname = namebuf.as_mut_ptr();
                }
                aclcheck_error(
                    ACLCHECK_NOT_OWNER,
                    get_object_type(catalogId, objectId),
                    objname,
                );
            }
            /* Must be able to become new owner */
            check_can_set_role(GetUserId(), new_ownerId);

            /* New owner must have CREATE privilege on namespace */
            if OidIsValid(namespaceId) {
                let aclresult: AclResult;

                aclresult = object_aclcheck(
                    NamespaceRelationId as Oid,
                    namespaceId,
                    new_ownerId,
                    ACL_CREATE as AclMode,
                );
                if aclresult != ACLCHECK_OK {
                    aclcheck_error(aclresult, OBJECT_SCHEMA, get_namespace_name(namespaceId));
                }
            }
        }

        /* Build a modified tuple */
        nattrs = RelationGetNumberOfAttributes(rel) as AttrNumber;
        values = palloc0((nattrs as usize).wrapping_mul(size_of::<Datum>())) as *mut Datum;
        nulls = palloc0((nattrs as usize).wrapping_mul(size_of::<bool>())) as *mut bool;
        replaces = palloc0((nattrs as usize).wrapping_mul(size_of::<bool>())) as *mut bool;
        *values.offset((Anum_owner as c_int - 1) as isize) = ObjectIdGetDatum(new_ownerId);
        *replaces.offset((Anum_owner as c_int - 1) as isize) = true;

        /*
         * Determine the modified ACL for the new owner.  This is only
         * necessary when the ACL is non-null.
         */
        if Anum_acl as c_int != InvalidAttrNumber {
            datum = heap_getattr(
                oldtup,
                Anum_acl as c_int,
                RelationGetDescr(rel),
                &raw mut isnull,
            );
            if !isnull {
                let newAcl: *mut Acl;

                newAcl = aclnewowner(DatumGetAclP(datum), old_ownerId, new_ownerId);
                *values.offset((Anum_acl as c_int - 1) as isize) = PointerGetDatum(newAcl);
                *replaces.offset((Anum_acl as c_int - 1) as isize) = true;
            }
        }

        newtup = heap_modify_tuple(oldtup, RelationGetDescr(rel), values, nulls, replaces);

        /* Perform actual update */
        CatalogTupleUpdate(rel, &raw mut (*newtup).t_self, newtup);

        UnlockTuple(
            rel,
            &raw const (*oldtup).t_self,
            InplaceUpdateTupleLock as LOCKMODE,
        );

        /* Update owner dependency reference */
        changeDependencyOnOwner(classId, objectId, new_ownerId);

        /* Release memory */
        pfree(values as *mut c_void);
        pfree(nulls as *mut c_void);
        pfree(replaces as *mut c_void);
    } else {
        UnlockTuple(
            rel,
            &raw const (*oldtup).t_self,
            InplaceUpdateTupleLock as LOCKMODE,
        );
    }

    /* Note the post-alter hook gets classId not catalogId */
    InvokeObjectPostAlterHook(classId, objectId, 0);

    table_close(rel, RowExclusiveLock as LOCKMODE);
}
