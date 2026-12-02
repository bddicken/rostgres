/*-------------------------------------------------------------------------
 *
 * policy.rs
 *	  Commands for manipulating policies.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/backend/commands/policy.rs
 *
 * Ported from policy.c.
 *
 * Port notes.
 *
 * RangeVarCallbackForPolicy is passed to RangeVarGetRelidExtended() as a
 * function pointer, so it is a private extern "C" function.  The values,
 * isnull and replaces arrays the C declares without initializer and then
 * memsets are zeroed at the declaration as well; the memset calls stay.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of, size_of_val};
use core::ptr::null_mut;

use pg_sys::libc::{memset, strcmp};
use pg_sys::*;

pg_check_decl!(RelationBuildRowSecurity(_));
pg_check_decl!(RemovePolicyById(_));
pg_check_decl!(RemoveRoleFromObjectPolicy(_, _, _));
pg_check_decl!(CreatePolicy(_));
pg_check_decl!(AlterPolicy(_));
pg_check_decl!(rename_policy(_));
pg_check_decl!(get_relation_policy_oid(_, _, _));
pg_check_decl!(relation_has_policies(_));

/*
 * Callback to RangeVarGetRelidExtended().
 *
 * Checks the following:
 *	- the relation specified is a table.
 *	- current user owns the table.
 *	- the table is not a system table.
 *
 * If any of these checks fails then an error is raised.
 */
#[allow(unused_variables)]
unsafe extern "C" fn RangeVarCallbackForPolicy(
    rv: *const RangeVar,
    relid: Oid,
    oldrelid: Oid,
    arg: *mut c_void,
) {
    pg_func!(RangeVarCallbackForPolicy);
    let tuple: HeapTuple;
    let classform: Form_pg_class;
    let relkind: c_char;

    tuple = SearchSysCache1(RELOID, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(tuple) {
        return;
    }

    classform = GETSTRUCT(tuple) as Form_pg_class;
    relkind = (*classform).relkind;

    /* Must own relation. */
    if !object_ownercheck(RelationRelationId as Oid, relid, GetUserId()) {
        aclcheck_error(
            ACLCHECK_NOT_OWNER,
            get_relkind_objtype(get_rel_relkind(relid)),
            (*rv).relname,
        );
    }

    /* No system table modifications unless explicitly allowed. */
    if !allowSystemTableMods && IsSystemClass(relid, classform) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!(
                "permission denied: \"%s\" is a system catalog",
                (*rv).relname
            )
        );
    }

    /* Relation type MUST be a table. */
    if relkind != RELKIND_RELATION as c_char && relkind != RELKIND_PARTITIONED_TABLE as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("\"%s\" is not a table", (*rv).relname)
        );
    }

    ReleaseSysCache(tuple);
}

/*
 * parse_policy_command -
 *	 helper function to convert full command strings to their char
 *	 representation.
 *
 * cmd_name - full string command name. Valid values are 'all', 'select',
 *			  'insert', 'update' and 'delete'.
 *
 */
unsafe fn parse_policy_command(cmd_name: *const c_char) -> c_char {
    pg_func!(parse_policy_command);
    let polcmd: c_char;

    if cmd_name.is_null() {
        elog!(ERROR, "unrecognized policy command");
    }

    if strcmp(cmd_name, c"all".as_ptr()) == 0 {
        polcmd = b'*' as c_char;
    } else if strcmp(cmd_name, c"select".as_ptr()) == 0 {
        polcmd = ACL_SELECT_CHR as c_char;
    } else if strcmp(cmd_name, c"insert".as_ptr()) == 0 {
        polcmd = ACL_INSERT_CHR as c_char;
    } else if strcmp(cmd_name, c"update".as_ptr()) == 0 {
        polcmd = ACL_UPDATE_CHR as c_char;
    } else if strcmp(cmd_name, c"delete".as_ptr()) == 0 {
        polcmd = ACL_DELETE_CHR as c_char;
    } else {
        elog!(ERROR, "unrecognized policy command");
    }

    polcmd
}

/*
 * policy_role_list_to_array
 *	 helper function to convert a list of RoleSpecs to an array of
 *	 role id Datums.
 */
unsafe fn policy_role_list_to_array(roles: *mut List, num_roles: *mut c_int) -> *mut Datum {
    pg_func!(policy_role_list_to_array);
    let role_oids: *mut Datum;
    let mut cell: *mut ListCell;
    let mut i: c_int = 0;

    /* Handle no roles being passed in as being for public */
    if roles.is_null() {
        *num_roles = 1;
        role_oids = palloc_array::<Datum>(*num_roles as Size);
        *role_oids.add(0) = ObjectIdGetDatum(ACL_ID_PUBLIC as Oid);

        return role_oids;
    }

    *num_roles = list_length(roles);
    role_oids = palloc((*num_roles as Size).wrapping_mul(size_of::<Datum>())) as *mut Datum;

    foreach!(cell, roles, {
        let spec: *mut RoleSpec = *lfirst(cell) as *mut RoleSpec;

        /*
         * PUBLIC covers all roles, so it only makes sense alone.
         */
        if (*spec).roletype == ROLESPEC_PUBLIC {
            if *num_roles != 1 {
                ereport!(
                    WARNING,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("ignoring specified roles other than PUBLIC"),
                    errhint!("All roles are members of the PUBLIC role.")
                );
                *num_roles = 1;
            }
            *role_oids.add(0) = ObjectIdGetDatum(ACL_ID_PUBLIC as Oid);

            return role_oids;
        } else {
            /* role_oids[i++] = ... */
            *role_oids.add(i as usize) = ObjectIdGetDatum(get_rolespec_oid(spec, false));
            i += 1;
        }
    });

    role_oids
}

/*
 * Load row security policy from the catalog, and store it in
 * the relation's relcache entry.
 *
 * Note that caller should have verified that pg_class.relrowsecurity
 * is true for this relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RelationBuildRowSecurity(relation: Relation) {
    pg_func!(RelationBuildRowSecurity);
    let rscxt: MemoryContext;
    let oldcxt: MemoryContext = CurrentMemoryContext;
    let rsdesc: *mut RowSecurityDesc;
    let catalog: Relation;
    let mut skey = MaybeUninit::<ScanKeyData>::uninit();
    let sscan: SysScanDesc;
    let mut tuple: HeapTuple;

    /*
     * Create a memory context to hold everything associated with this
     * relation's row security policy.  This makes it easy to clean up during
     * a relcache flush.  However, to cover the possibility of an error
     * partway through, we don't make the context long-lived till we're done.
     */
    rscxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"row security descriptor",
        /* ALLOCSET_SMALL_SIZES */
        ALLOCSET_SMALL_MINSIZE as Size,
        ALLOCSET_SMALL_INITSIZE as Size,
        ALLOCSET_SMALL_MAXSIZE as Size,
    );
    MemoryContextCopyAndSetIdentifier(rscxt, RelationGetRelationName(relation));

    rsdesc = MemoryContextAllocZero(rscxt, size_of::<RowSecurityDesc>()) as *mut RowSecurityDesc;
    (*rsdesc).rscxt = rscxt;

    /*
     * Now scan pg_policy for RLS policies associated with this relation.
     * Because we use the index on (polrelid, polname), we should consistently
     * visit the rel's policies in name order, at least when system indexes
     * aren't disabled.  This simplifies equalRSDesc().
     */
    catalog = table_open(PolicyRelationId as Oid, AccessShareLock as LOCKMODE);

    ScanKeyInit(
        skey.as_mut_ptr(),
        Anum_pg_policy_polrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationGetRelid(relation)),
    );

    sscan = systable_beginscan(
        catalog,
        PolicyPolrelidPolnameIndexId as Oid,
        true,
        null_mut(),
        1,
        skey.as_mut_ptr(),
    );

    loop {
        tuple = systable_getnext(sscan);
        if !HeapTupleIsValid(tuple) {
            break;
        }
        let policy_form: Form_pg_policy = GETSTRUCT(tuple) as Form_pg_policy;
        let policy: *mut RowSecurityPolicy;
        let mut datum: Datum;
        let mut isnull: bool = false;
        let mut str_value: *mut c_char;

        policy =
            MemoryContextAllocZero(rscxt, size_of::<RowSecurityPolicy>()) as *mut RowSecurityPolicy;

        /*
         * Note: we must be sure that pass-by-reference data gets copied into
         * rscxt.  We avoid making that context current over wider spans than
         * we have to, though.
         */

        /* Get policy command */
        (*policy).polcmd = (*policy_form).polcmd;

        /* Get policy, permissive or restrictive */
        (*policy).permissive = (*policy_form).polpermissive;

        /* Get policy name */
        (*policy).policy_name =
            MemoryContextStrdup(rscxt, NameStr(&raw const (*policy_form).polname));

        /* Get policy roles */
        datum = heap_getattr(
            tuple,
            Anum_pg_policy_polroles as c_int,
            RelationGetDescr(catalog),
            &raw mut isnull,
        );
        /* shouldn't be null, but let's check for luck */
        if isnull {
            elog!(ERROR, "unexpected null value in pg_policy.polroles");
        }
        MemoryContextSwitchTo(rscxt);
        (*policy).roles = DatumGetArrayTypePCopy(datum);
        MemoryContextSwitchTo(oldcxt);

        /* Get policy qual */
        datum = heap_getattr(
            tuple,
            Anum_pg_policy_polqual as c_int,
            RelationGetDescr(catalog),
            &raw mut isnull,
        );
        if !isnull {
            str_value = TextDatumGetCString(datum);
            MemoryContextSwitchTo(rscxt);
            (*policy).qual = stringToNode(str_value) as *mut Expr;
            MemoryContextSwitchTo(oldcxt);
            pfree(str_value as *mut c_void);
        } else {
            (*policy).qual = null_mut();
        }

        /* Get WITH CHECK qual */
        datum = heap_getattr(
            tuple,
            Anum_pg_policy_polwithcheck as c_int,
            RelationGetDescr(catalog),
            &raw mut isnull,
        );
        if !isnull {
            str_value = TextDatumGetCString(datum);
            MemoryContextSwitchTo(rscxt);
            (*policy).with_check_qual = stringToNode(str_value) as *mut Expr;
            MemoryContextSwitchTo(oldcxt);
            pfree(str_value as *mut c_void);
        } else {
            (*policy).with_check_qual = null_mut();
        }

        /* We want to cache whether there are SubLinks in these expressions */
        (*policy).hassublinks = checkExprHasSubLink((*policy).qual as *mut Node)
            || checkExprHasSubLink((*policy).with_check_qual as *mut Node);

        /*
         * Add this object to list.  For historical reasons, the list is built
         * in reverse order.
         */
        MemoryContextSwitchTo(rscxt);
        (*rsdesc).policies = lcons(policy as *mut c_void, (*rsdesc).policies);
        MemoryContextSwitchTo(oldcxt);
    }

    systable_endscan(sscan);
    table_close(catalog, AccessShareLock as LOCKMODE);

    /*
     * Success.  Reparent the descriptor's memory context under
     * CacheMemoryContext so that it will live indefinitely, then attach the
     * policy descriptor to the relcache entry.
     */
    MemoryContextSetParent(rscxt, CacheMemoryContext);

    (*relation).rd_rsdesc = rsdesc;
}

/*
 * RemovePolicyById -
 *	 remove a policy by its OID.  If a policy does not exist with the provided
 *	 oid, then an error is raised.
 *
 * policy_id - the oid of the policy.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemovePolicyById(policy_id: Oid) {
    pg_func!(RemovePolicyById);
    let pg_policy_rel: Relation;
    let sscan: SysScanDesc;
    let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let tuple: HeapTuple;
    let relid: Oid;
    let rel: Relation;

    pg_policy_rel = table_open(PolicyRelationId as Oid, RowExclusiveLock as LOCKMODE);

    /*
     * Find the policy to delete.
     */
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_policy_oid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(policy_id),
    );

    sscan = systable_beginscan(
        pg_policy_rel,
        PolicyOidIndexId as Oid,
        true,
        null_mut(),
        1,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    tuple = systable_getnext(sscan);

    /* If the policy exists, then remove it, otherwise raise an error. */
    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "could not find tuple for policy %u", policy_id);
    }

    /*
     * Open and exclusive-lock the relation the policy belongs to.  (We need
     * exclusive lock to lock out queries that might otherwise depend on the
     * set of policies the rel has; furthermore we've got to hold the lock
     * till commit.)
     */
    relid = (*(GETSTRUCT(tuple) as Form_pg_policy)).polrelid;

    rel = table_open(relid, AccessExclusiveLock as LOCKMODE);
    if (*(*rel).rd_rel).relkind != RELKIND_RELATION as c_char
        && (*(*rel).rd_rel).relkind != RELKIND_PARTITIONED_TABLE as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("\"%s\" is not a table", RelationGetRelationName(rel))
        );
    }

    if !allowSystemTableMods && IsSystemRelation(rel) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!(
                "permission denied: \"%s\" is a system catalog",
                RelationGetRelationName(rel)
            )
        );
    }

    CatalogTupleDelete(pg_policy_rel, &raw mut (*tuple).t_self);

    systable_endscan(sscan);

    /*
     * Note that, unlike some of the other flags in pg_class, relrowsecurity
     * is not just an indication of if policies exist.  When relrowsecurity is
     * set by a user, then all access to the relation must be through a
     * policy.  If no policy is defined for the relation then a default-deny
     * policy is created and all records are filtered (except for queries from
     * the owner).
     */
    CacheInvalidateRelcache(rel);

    table_close(rel, NoLock as LOCKMODE);

    /* Clean up */
    table_close(pg_policy_rel, RowExclusiveLock as LOCKMODE);
}

/*
 * RemoveRoleFromObjectPolicy -
 *	 remove a role from a policy's applicable-roles list.
 *
 * Returns true if the role was successfully removed from the policy.
 * Returns false if the role was not removed because it would have left
 * polroles empty (which is disallowed, though perhaps it should not be).
 * On false return, the caller should instead drop the policy altogether.
 * Note that a warning is raised and true is returned if we don't own the
 * table, as the policy should be left alone in that case.
 *
 * roleid - the oid of the role to remove
 * classid - should always be PolicyRelationId
 * policy_id - the oid of the policy.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemoveRoleFromObjectPolicy(
    roleid: Oid,
    classid: Oid,
    policy_id: Oid,
) -> bool {
    pg_func!(RemoveRoleFromObjectPolicy);
    let pg_policy_rel: Relation;
    let sscan: SysScanDesc;
    let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let tuple: HeapTuple;
    let relid: Oid;
    let policy_roles: *mut ArrayType;
    let roles_datum: Datum;
    let roles: *mut Oid;
    let mut num_roles: c_int;
    let role_oids: *mut Datum;
    let mut attr_isnull: bool = false;
    let mut keep_policy: bool = true;
    let mut i: c_int;
    let mut j: c_int;

    Assert!(classid == PolicyRelationId as Oid);

    pg_policy_rel = table_open(PolicyRelationId as Oid, RowExclusiveLock as LOCKMODE);

    /*
     * Find the policy to update.
     */
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_policy_oid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(policy_id),
    );

    sscan = systable_beginscan(
        pg_policy_rel,
        PolicyOidIndexId as Oid,
        true,
        null_mut(),
        1,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    tuple = systable_getnext(sscan);

    /* Raise an error if we don't find the policy. */
    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "could not find tuple for policy %u", policy_id);
    }

    /* Identify rel the policy belongs to */
    relid = (*(GETSTRUCT(tuple) as Form_pg_policy)).polrelid;

    /*
     * Only the table owner can remove the role from the policy, so leave it
     * alone if we aren't the owner.
     */
    if !object_ownercheck(RelationRelationId as Oid, relid, GetUserId()) {
        ereport!(
            WARNING,
            errcode(ERRCODE_WARNING_PRIVILEGE_NOT_REVOKED),
            errmsg!(
                "role \"%s\" could not be removed from policy \"%s\" for table \"%s\"",
                GetUserNameFromId(roleid, false),
                NameStr(&raw const (*(GETSTRUCT(tuple) as Form_pg_policy)).polname),
                get_rel_name(relid)
            )
        );

        systable_endscan(sscan);
        table_close(pg_policy_rel, RowExclusiveLock as LOCKMODE);

        return true;
    }

    /* Get the current set of roles */
    roles_datum = heap_getattr(
        tuple,
        Anum_pg_policy_polroles as c_int,
        RelationGetDescr(pg_policy_rel),
        &raw mut attr_isnull,
    );

    Assert!(!attr_isnull);

    policy_roles = DatumGetArrayTypePCopy(roles_datum);
    roles = ARR_DATA_PTR(policy_roles) as *mut Oid;
    num_roles = *ARR_DIMS(policy_roles).add(0);

    /*
     * Rebuild the polroles array, without any mentions of the target role.
     * Ordinarily there'd be exactly one, but we must cope with duplicate
     * mentions, since CREATE/ALTER POLICY historically have allowed that.
     */
    role_oids = palloc_array::<Datum>(num_roles as Size);
    i = 0;
    j = 0;
    while i < num_roles {
        if *roles.add(i as usize) != roleid {
            /* role_oids[j++] = ... */
            *role_oids.add(j as usize) = ObjectIdGetDatum(*roles.add(i as usize));
            j += 1;
        }
        i += 1;
    }
    num_roles = j;

    /* If any roles remain, update the policy entry. */
    if num_roles > 0 {
        let role_ids: *mut ArrayType;
        /* uninitialized in the C */
        let mut values: [Datum; Natts_pg_policy as usize] = [0; Natts_pg_policy as usize];
        /* uninitialized in the C */
        let mut isnull: [bool; Natts_pg_policy as usize] = [false; Natts_pg_policy as usize];
        /* uninitialized in the C */
        let mut replaces: [bool; Natts_pg_policy as usize] = [false; Natts_pg_policy as usize];
        let new_tuple: HeapTuple;
        let reltup: HeapTuple;
        let mut target = MaybeUninit::<ObjectAddress>::uninit();
        let target = target.as_mut_ptr();
        let mut myself = MaybeUninit::<ObjectAddress>::uninit();
        let myself = myself.as_mut_ptr();

        /* zero-clear */
        memset(values.as_mut_ptr() as *mut c_void, 0, size_of_val(&values));
        memset(
            replaces.as_mut_ptr() as *mut c_void,
            0,
            size_of_val(&replaces),
        );
        memset(isnull.as_mut_ptr() as *mut c_void, 0, size_of_val(&isnull));

        /* This is the array for the new tuple */
        role_ids = construct_array_builtin(role_oids, num_roles, OIDOID as Oid);

        replaces[(Anum_pg_policy_polroles - 1) as usize] = true;
        values[(Anum_pg_policy_polroles - 1) as usize] = PointerGetDatum(role_ids);

        new_tuple = heap_modify_tuple(
            tuple,
            RelationGetDescr(pg_policy_rel),
            values.as_ptr(),
            isnull.as_ptr(),
            replaces.as_ptr(),
        );
        CatalogTupleUpdate(pg_policy_rel, &raw mut (*new_tuple).t_self, new_tuple);

        /* Remove all the old shared dependencies (roles) */
        deleteSharedDependencyRecordsFor(PolicyRelationId as Oid, policy_id, 0);

        /* Record the new shared dependencies (roles) */
        (*myself).classId = PolicyRelationId as Oid;
        (*myself).objectId = policy_id;
        (*myself).objectSubId = 0;

        (*target).classId = AuthIdRelationId as Oid;
        (*target).objectSubId = 0;
        i = 0;
        while i < num_roles {
            (*target).objectId = DatumGetObjectId(*role_oids.add(i as usize));
            /* no need for dependency on the public role */
            if (*target).objectId != ACL_ID_PUBLIC as Oid {
                recordSharedDependencyOn(myself, target, SHARED_DEPENDENCY_POLICY);
            }
            i += 1;
        }

        InvokeObjectPostAlterHook(PolicyRelationId as Oid, policy_id, 0);

        heap_freetuple(new_tuple);

        /* Make updates visible */
        CommandCounterIncrement();

        /*
         * Invalidate relcache entry for rel the policy belongs to, to force
         * redoing any dependent plans.  In case of a race condition where the
         * rel was just dropped, we need do nothing.
         */
        reltup = SearchSysCache1(RELOID, ObjectIdGetDatum(relid));
        if HeapTupleIsValid(reltup) {
            CacheInvalidateRelcacheByTuple(reltup);
            ReleaseSysCache(reltup);
        }
    } else {
        /* No roles would remain, so drop the policy instead. */
        keep_policy = false;
    }

    /* Clean up. */
    systable_endscan(sscan);

    table_close(pg_policy_rel, RowExclusiveLock as LOCKMODE);

    keep_policy
}

/*
 * CreatePolicy -
 *	 handles the execution of the CREATE POLICY command.
 *
 * stmt - the CreatePolicyStmt that describes the policy to create.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreatePolicy(stmt: *mut CreatePolicyStmt) -> ObjectAddress {
    pg_func!(CreatePolicy);
    let pg_policy_rel: Relation;
    let policy_id: Oid;
    let target_table: Relation;
    let table_id: Oid;
    let polcmd: c_char;
    let role_oids: *mut Datum;
    let mut nitems: c_int = 0;
    let role_ids: *mut ArrayType;
    let qual_pstate: *mut ParseState;
    let with_check_pstate: *mut ParseState;
    let mut nsitem: *mut ParseNamespaceItem;
    let qual: *mut Node;
    let with_check_qual: *mut Node;
    let mut skey = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let sscan: SysScanDesc;
    let mut policy_tuple: HeapTuple;
    /* uninitialized in the C */
    let mut values: [Datum; Natts_pg_policy as usize] = [0; Natts_pg_policy as usize];
    /* uninitialized in the C */
    let mut isnull: [bool; Natts_pg_policy as usize] = [false; Natts_pg_policy as usize];
    let mut target = MaybeUninit::<ObjectAddress>::uninit();
    let target = target.as_mut_ptr();
    let mut myself = MaybeUninit::<ObjectAddress>::uninit();
    let myself = myself.as_mut_ptr();
    let mut i: c_int;

    /* Parse command */
    polcmd = parse_policy_command((*stmt).cmd_name);

    /*
     * If the command is SELECT or DELETE then WITH CHECK should be NULL.
     */
    if (polcmd == ACL_SELECT_CHR as c_char || polcmd == ACL_DELETE_CHR as c_char)
        && !(*stmt).with_check.is_null()
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("WITH CHECK cannot be applied to SELECT or DELETE")
        );
    }

    /*
     * If the command is INSERT then WITH CHECK should be the only expression
     * provided.
     */
    if polcmd == ACL_INSERT_CHR as c_char && !(*stmt).qual.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("only WITH CHECK expression allowed for INSERT")
        );
    }

    /* Collect role ids */
    role_oids = policy_role_list_to_array((*stmt).roles, &raw mut nitems);
    role_ids = construct_array_builtin(role_oids, nitems, OIDOID as Oid);

    /* Parse the supplied clause */
    qual_pstate = make_parsestate(null_mut());
    with_check_pstate = make_parsestate(null_mut());

    /* zero-clear */
    memset(values.as_mut_ptr() as *mut c_void, 0, size_of_val(&values));
    memset(isnull.as_mut_ptr() as *mut c_void, 0, size_of_val(&isnull));

    /* Get id of table.  Also handles permissions checks. */
    table_id = RangeVarGetRelidExtended(
        (*stmt).table,
        AccessExclusiveLock as LOCKMODE,
        0,
        Some(RangeVarCallbackForPolicy),
        stmt as *mut c_void,
    );

    /* Open target_table to build quals. No additional lock is necessary. */
    target_table = relation_open(table_id, NoLock as LOCKMODE);

    /* Add for the regular security quals */
    nsitem = addRangeTableEntryForRelation(
        qual_pstate,
        target_table,
        AccessShareLock as LOCKMODE,
        null_mut(),
        false,
        false,
    );
    addNSItemToQuery(qual_pstate, nsitem, false, true, true);

    /* Add for the with-check quals */
    nsitem = addRangeTableEntryForRelation(
        with_check_pstate,
        target_table,
        AccessShareLock as LOCKMODE,
        null_mut(),
        false,
        false,
    );
    addNSItemToQuery(with_check_pstate, nsitem, false, true, true);

    qual = transformWhereClause(
        qual_pstate,
        (*stmt).qual,
        EXPR_KIND_POLICY,
        c"POLICY".as_ptr(),
    );

    with_check_qual = transformWhereClause(
        with_check_pstate,
        (*stmt).with_check,
        EXPR_KIND_POLICY,
        c"POLICY".as_ptr(),
    );

    /* Fix up collation information */
    assign_expr_collations(qual_pstate, qual);
    assign_expr_collations(with_check_pstate, with_check_qual);

    /* Open pg_policy catalog */
    pg_policy_rel = table_open(PolicyRelationId as Oid, RowExclusiveLock as LOCKMODE);

    /* Set key - policy's relation id. */
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_policy_polrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(table_id),
    );

    /* Set key - policy's name. */
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_policy_polname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        CStringGetDatum((*stmt).policy_name),
    );

    sscan = systable_beginscan(
        pg_policy_rel,
        PolicyPolrelidPolnameIndexId as Oid,
        true,
        null_mut(),
        2,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    policy_tuple = systable_getnext(sscan);

    /* Complain if the policy name already exists for the table */
    if HeapTupleIsValid(policy_tuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!(
                "policy \"%s\" for table \"%s\" already exists",
                (*stmt).policy_name,
                RelationGetRelationName(target_table)
            )
        );
    }

    policy_id = GetNewOidWithIndex(
        pg_policy_rel,
        PolicyOidIndexId as Oid,
        Anum_pg_policy_oid as AttrNumber,
    );
    values[(Anum_pg_policy_oid - 1) as usize] = ObjectIdGetDatum(policy_id);
    values[(Anum_pg_policy_polrelid - 1) as usize] = ObjectIdGetDatum(table_id);
    values[(Anum_pg_policy_polname - 1) as usize] =
        DirectFunctionCall1(namein, CStringGetDatum((*stmt).policy_name));
    values[(Anum_pg_policy_polcmd - 1) as usize] = CharGetDatum(polcmd);
    values[(Anum_pg_policy_polpermissive - 1) as usize] = BoolGetDatum((*stmt).permissive);
    values[(Anum_pg_policy_polroles - 1) as usize] = PointerGetDatum(role_ids);

    /* Add qual if present. */
    if !qual.is_null() {
        values[(Anum_pg_policy_polqual - 1) as usize] =
            CStringGetTextDatum(nodeToString(qual as *const c_void));
    } else {
        isnull[(Anum_pg_policy_polqual - 1) as usize] = true;
    }

    /* Add WITH CHECK qual if present */
    if !with_check_qual.is_null() {
        values[(Anum_pg_policy_polwithcheck - 1) as usize] =
            CStringGetTextDatum(nodeToString(with_check_qual as *const c_void));
    } else {
        isnull[(Anum_pg_policy_polwithcheck - 1) as usize] = true;
    }

    policy_tuple = heap_form_tuple(
        RelationGetDescr(pg_policy_rel),
        values.as_ptr(),
        isnull.as_ptr(),
    );

    CatalogTupleInsert(pg_policy_rel, policy_tuple);

    /* Record Dependencies */
    (*target).classId = RelationRelationId as Oid;
    (*target).objectId = table_id;
    (*target).objectSubId = 0;

    (*myself).classId = PolicyRelationId as Oid;
    (*myself).objectId = policy_id;
    (*myself).objectSubId = 0;

    recordDependencyOn(myself, target, DEPENDENCY_AUTO);

    CheckUsageOnTypesInExpr(qual, (*qual_pstate).p_rtable, GetUserId());
    recordDependencyOnExpr(myself, qual, (*qual_pstate).p_rtable, DEPENDENCY_NORMAL);

    CheckUsageOnTypesInExpr(with_check_qual, (*with_check_pstate).p_rtable, GetUserId());
    recordDependencyOnExpr(
        myself,
        with_check_qual,
        (*with_check_pstate).p_rtable,
        DEPENDENCY_NORMAL,
    );

    /* Register role dependencies */
    (*target).classId = AuthIdRelationId as Oid;
    (*target).objectSubId = 0;
    i = 0;
    while i < nitems {
        (*target).objectId = DatumGetObjectId(*role_oids.add(i as usize));
        /* no dependency if public */
        if (*target).objectId != ACL_ID_PUBLIC as Oid {
            recordSharedDependencyOn(myself, target, SHARED_DEPENDENCY_POLICY);
        }
        i += 1;
    }

    InvokeObjectPostCreateHook(PolicyRelationId as Oid, policy_id, 0);

    /* Invalidate Relation Cache */
    CacheInvalidateRelcache(target_table);

    /* Clean up. */
    heap_freetuple(policy_tuple);
    free_parsestate(qual_pstate);
    free_parsestate(with_check_pstate);
    systable_endscan(sscan);
    relation_close(target_table, NoLock as LOCKMODE);
    table_close(pg_policy_rel, RowExclusiveLock as LOCKMODE);

    *myself
}

/*
 * AlterPolicy -
 *	 handles the execution of the ALTER POLICY command.
 *
 * stmt - the AlterPolicyStmt that describes the policy and how to alter it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterPolicy(stmt: *mut AlterPolicyStmt) -> ObjectAddress {
    pg_func!(AlterPolicy);
    let pg_policy_rel: Relation;
    let policy_id: Oid;
    let target_table: Relation;
    let table_id: Oid;
    let mut role_oids: *mut Datum = null_mut();
    let mut nitems: c_int = 0;
    let mut role_ids: *mut ArrayType = null_mut();
    let mut qual_parse_rtable: *mut List = NIL;
    let mut with_check_parse_rtable: *mut List = NIL;
    let mut qual: *mut Node = null_mut();
    let mut with_check_qual: *mut Node = null_mut();
    let mut skey = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let sscan: SysScanDesc;
    let policy_tuple: HeapTuple;
    let new_tuple: HeapTuple;
    /* uninitialized in the C */
    let mut values: [Datum; Natts_pg_policy as usize] = [0; Natts_pg_policy as usize];
    /* uninitialized in the C */
    let mut isnull: [bool; Natts_pg_policy as usize] = [false; Natts_pg_policy as usize];
    /* uninitialized in the C */
    let mut replaces: [bool; Natts_pg_policy as usize] = [false; Natts_pg_policy as usize];
    let mut target = MaybeUninit::<ObjectAddress>::uninit();
    let target = target.as_mut_ptr();
    let mut myself = MaybeUninit::<ObjectAddress>::uninit();
    let myself = myself.as_mut_ptr();
    let polcmd_datum: Datum;
    let polcmd: c_char;
    let mut polcmd_isnull: bool = false;
    let mut i: c_int;

    /* Parse role_ids */
    if !(*stmt).roles.is_null() {
        role_oids = policy_role_list_to_array((*stmt).roles, &raw mut nitems);
        role_ids = construct_array_builtin(role_oids, nitems, OIDOID as Oid);
    }

    /* Get id of table.  Also handles permissions checks. */
    table_id = RangeVarGetRelidExtended(
        (*stmt).table,
        AccessExclusiveLock as LOCKMODE,
        0,
        Some(RangeVarCallbackForPolicy),
        stmt as *mut c_void,
    );

    target_table = relation_open(table_id, NoLock as LOCKMODE);

    /* Parse the using policy clause */
    if !(*stmt).qual.is_null() {
        let nsitem: *mut ParseNamespaceItem;
        let qual_pstate: *mut ParseState = make_parsestate(null_mut());

        nsitem = addRangeTableEntryForRelation(
            qual_pstate,
            target_table,
            AccessShareLock as LOCKMODE,
            null_mut(),
            false,
            false,
        );

        addNSItemToQuery(qual_pstate, nsitem, false, true, true);

        qual = transformWhereClause(
            qual_pstate,
            (*stmt).qual,
            EXPR_KIND_POLICY,
            c"POLICY".as_ptr(),
        );

        /* Fix up collation information */
        assign_expr_collations(qual_pstate, qual);

        qual_parse_rtable = (*qual_pstate).p_rtable;
        free_parsestate(qual_pstate);
    }

    /* Parse the with-check policy clause */
    if !(*stmt).with_check.is_null() {
        let nsitem: *mut ParseNamespaceItem;
        let with_check_pstate: *mut ParseState = make_parsestate(null_mut());

        nsitem = addRangeTableEntryForRelation(
            with_check_pstate,
            target_table,
            AccessShareLock as LOCKMODE,
            null_mut(),
            false,
            false,
        );

        addNSItemToQuery(with_check_pstate, nsitem, false, true, true);

        with_check_qual = transformWhereClause(
            with_check_pstate,
            (*stmt).with_check,
            EXPR_KIND_POLICY,
            c"POLICY".as_ptr(),
        );

        /* Fix up collation information */
        assign_expr_collations(with_check_pstate, with_check_qual);

        with_check_parse_rtable = (*with_check_pstate).p_rtable;
        free_parsestate(with_check_pstate);
    }

    /* zero-clear */
    memset(values.as_mut_ptr() as *mut c_void, 0, size_of_val(&values));
    memset(
        replaces.as_mut_ptr() as *mut c_void,
        0,
        size_of_val(&replaces),
    );
    memset(isnull.as_mut_ptr() as *mut c_void, 0, size_of_val(&isnull));

    /* Find policy to update. */
    pg_policy_rel = table_open(PolicyRelationId as Oid, RowExclusiveLock as LOCKMODE);

    /* Set key - policy's relation id. */
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_policy_polrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(table_id),
    );

    /* Set key - policy's name. */
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_policy_polname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        CStringGetDatum((*stmt).policy_name),
    );

    sscan = systable_beginscan(
        pg_policy_rel,
        PolicyPolrelidPolnameIndexId as Oid,
        true,
        null_mut(),
        2,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    policy_tuple = systable_getnext(sscan);

    /* Check that the policy is found, raise an error if not. */
    if !HeapTupleIsValid(policy_tuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "policy \"%s\" for table \"%s\" does not exist",
                (*stmt).policy_name,
                RelationGetRelationName(target_table)
            )
        );
    }

    /* Get policy command */
    polcmd_datum = heap_getattr(
        policy_tuple,
        Anum_pg_policy_polcmd as c_int,
        RelationGetDescr(pg_policy_rel),
        &raw mut polcmd_isnull,
    );
    Assert!(!polcmd_isnull);
    polcmd = DatumGetChar(polcmd_datum);

    /*
     * If the command is SELECT or DELETE then WITH CHECK should be NULL.
     */
    if (polcmd == ACL_SELECT_CHR as c_char || polcmd == ACL_DELETE_CHR as c_char)
        && !(*stmt).with_check.is_null()
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("only USING expression allowed for SELECT, DELETE")
        );
    }

    /*
     * If the command is INSERT then WITH CHECK should be the only expression
     * provided.
     */
    if (polcmd == ACL_INSERT_CHR as c_char) && !(*stmt).qual.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("only WITH CHECK expression allowed for INSERT")
        );
    }

    policy_id = (*(GETSTRUCT(policy_tuple) as Form_pg_policy)).oid;

    if !role_ids.is_null() {
        replaces[(Anum_pg_policy_polroles - 1) as usize] = true;
        values[(Anum_pg_policy_polroles - 1) as usize] = PointerGetDatum(role_ids);
    } else {
        let roles: *mut Oid;
        let roles_datum: Datum;
        let mut attr_isnull: bool = false;
        let policy_roles: *mut ArrayType;

        /*
         * We need to pull the set of roles this policy applies to from what's
         * in the catalog, so that we can recreate the dependencies correctly
         * for the policy.
         */

        roles_datum = heap_getattr(
            policy_tuple,
            Anum_pg_policy_polroles as c_int,
            RelationGetDescr(pg_policy_rel),
            &raw mut attr_isnull,
        );
        Assert!(!attr_isnull);

        policy_roles = DatumGetArrayTypePCopy(roles_datum);

        roles = ARR_DATA_PTR(policy_roles) as *mut Oid;

        nitems = *ARR_DIMS(policy_roles).add(0);

        role_oids = palloc_array::<Datum>(nitems as Size);

        i = 0;
        while i < nitems {
            *role_oids.add(i as usize) = ObjectIdGetDatum(*roles.add(i as usize));
            i += 1;
        }
    }

    if !qual.is_null() {
        replaces[(Anum_pg_policy_polqual - 1) as usize] = true;
        values[(Anum_pg_policy_polqual - 1) as usize] =
            CStringGetTextDatum(nodeToString(qual as *const c_void));
    } else {
        let value_datum: Datum;
        let mut attr_isnull: bool = false;

        /*
         * We need to pull the USING expression and build the range table for
         * the policy from what's in the catalog, so that we can recreate the
         * dependencies correctly for the policy.
         */

        /* Check if the policy has a USING expr */
        value_datum = heap_getattr(
            policy_tuple,
            Anum_pg_policy_polqual as c_int,
            RelationGetDescr(pg_policy_rel),
            &raw mut attr_isnull,
        );
        if !attr_isnull {
            let qual_value: *mut c_char;
            let qual_pstate: *mut ParseState;

            /* parsestate is built just to build the range table */
            qual_pstate = make_parsestate(null_mut());

            qual_value = TextDatumGetCString(value_datum);
            qual = stringToNode(qual_value) as *mut Node;

            /* Add this rel to the parsestate's rangetable, for dependencies */
            let _ = addRangeTableEntryForRelation(
                qual_pstate,
                target_table,
                AccessShareLock as LOCKMODE,
                null_mut(),
                false,
                false,
            );

            qual_parse_rtable = (*qual_pstate).p_rtable;
            free_parsestate(qual_pstate);
        }
    }

    if !with_check_qual.is_null() {
        replaces[(Anum_pg_policy_polwithcheck - 1) as usize] = true;
        values[(Anum_pg_policy_polwithcheck - 1) as usize] =
            CStringGetTextDatum(nodeToString(with_check_qual as *const c_void));
    } else {
        let value_datum: Datum;
        let mut attr_isnull: bool = false;

        /*
         * We need to pull the WITH CHECK expression and build the range table
         * for the policy from what's in the catalog, so that we can recreate
         * the dependencies correctly for the policy.
         */

        /* Check if the policy has a WITH CHECK expr */
        value_datum = heap_getattr(
            policy_tuple,
            Anum_pg_policy_polwithcheck as c_int,
            RelationGetDescr(pg_policy_rel),
            &raw mut attr_isnull,
        );
        if !attr_isnull {
            let with_check_value: *mut c_char;
            let with_check_pstate: *mut ParseState;

            /* parsestate is built just to build the range table */
            with_check_pstate = make_parsestate(null_mut());

            with_check_value = TextDatumGetCString(value_datum);
            with_check_qual = stringToNode(with_check_value) as *mut Node;

            /* Add this rel to the parsestate's rangetable, for dependencies */
            let _ = addRangeTableEntryForRelation(
                with_check_pstate,
                target_table,
                AccessShareLock as LOCKMODE,
                null_mut(),
                false,
                false,
            );

            with_check_parse_rtable = (*with_check_pstate).p_rtable;
            free_parsestate(with_check_pstate);
        }
    }

    new_tuple = heap_modify_tuple(
        policy_tuple,
        RelationGetDescr(pg_policy_rel),
        values.as_ptr(),
        isnull.as_ptr(),
        replaces.as_ptr(),
    );
    CatalogTupleUpdate(pg_policy_rel, &raw mut (*new_tuple).t_self, new_tuple);

    /* Update Dependencies. */
    deleteDependencyRecordsFor(PolicyRelationId as Oid, policy_id, false);

    /* Record Dependencies */
    (*target).classId = RelationRelationId as Oid;
    (*target).objectId = table_id;
    (*target).objectSubId = 0;

    (*myself).classId = PolicyRelationId as Oid;
    (*myself).objectId = policy_id;
    (*myself).objectSubId = 0;

    recordDependencyOn(myself, target, DEPENDENCY_AUTO);

    if !(*stmt).qual.is_null() {
        CheckUsageOnTypesInExpr(qual, qual_parse_rtable, GetUserId());
    }
    recordDependencyOnExpr(myself, qual, qual_parse_rtable, DEPENDENCY_NORMAL);

    if !(*stmt).with_check.is_null() {
        CheckUsageOnTypesInExpr(with_check_qual, with_check_parse_rtable, GetUserId());
    }
    recordDependencyOnExpr(
        myself,
        with_check_qual,
        with_check_parse_rtable,
        DEPENDENCY_NORMAL,
    );

    /* Register role dependencies */
    deleteSharedDependencyRecordsFor(PolicyRelationId as Oid, policy_id, 0);
    (*target).classId = AuthIdRelationId as Oid;
    (*target).objectSubId = 0;
    i = 0;
    while i < nitems {
        (*target).objectId = DatumGetObjectId(*role_oids.add(i as usize));
        /* no dependency if public */
        if (*target).objectId != ACL_ID_PUBLIC as Oid {
            recordSharedDependencyOn(myself, target, SHARED_DEPENDENCY_POLICY);
        }
        i += 1;
    }

    InvokeObjectPostAlterHook(PolicyRelationId as Oid, policy_id, 0);

    heap_freetuple(new_tuple);

    /* Invalidate Relation Cache */
    CacheInvalidateRelcache(target_table);

    /* Clean up. */
    systable_endscan(sscan);
    relation_close(target_table, NoLock as LOCKMODE);
    table_close(pg_policy_rel, RowExclusiveLock as LOCKMODE);

    *myself
}

/*
 * rename_policy -
 *	 change the name of a policy on a relation
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rename_policy(stmt: *mut RenameStmt) -> ObjectAddress {
    pg_func!(rename_policy);
    let pg_policy_rel: Relation;
    let target_table: Relation;
    let table_id: Oid;
    let opoloid: Oid;
    let mut skey = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let mut sscan: SysScanDesc;
    let mut policy_tuple: HeapTuple;
    let mut address = MaybeUninit::<ObjectAddress>::uninit();
    let address = address.as_mut_ptr();

    /* Get id of table.  Also handles permissions checks. */
    table_id = RangeVarGetRelidExtended(
        (*stmt).relation,
        AccessExclusiveLock as LOCKMODE,
        0,
        Some(RangeVarCallbackForPolicy),
        stmt as *mut c_void,
    );

    target_table = relation_open(table_id, NoLock as LOCKMODE);

    pg_policy_rel = table_open(PolicyRelationId as Oid, RowExclusiveLock as LOCKMODE);

    /* First pass -- check for conflict */

    /* Add key - policy's relation id. */
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_policy_polrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(table_id),
    );

    /* Add key - policy's name. */
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_policy_polname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        CStringGetDatum((*stmt).newname),
    );

    sscan = systable_beginscan(
        pg_policy_rel,
        PolicyPolrelidPolnameIndexId as Oid,
        true,
        null_mut(),
        2,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    if HeapTupleIsValid(systable_getnext(sscan)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!(
                "policy \"%s\" for table \"%s\" already exists",
                (*stmt).newname,
                RelationGetRelationName(target_table)
            )
        );
    }

    systable_endscan(sscan);

    /* Second pass -- find existing policy and update */
    /* Add key - policy's relation id. */
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_policy_polrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(table_id),
    );

    /* Add key - policy's name. */
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_policy_polname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        CStringGetDatum((*stmt).subname),
    );

    sscan = systable_beginscan(
        pg_policy_rel,
        PolicyPolrelidPolnameIndexId as Oid,
        true,
        null_mut(),
        2,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    policy_tuple = systable_getnext(sscan);

    /* Complain if we did not find the policy */
    if !HeapTupleIsValid(policy_tuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "policy \"%s\" for table \"%s\" does not exist",
                (*stmt).subname,
                RelationGetRelationName(target_table)
            )
        );
    }

    opoloid = (*(GETSTRUCT(policy_tuple) as Form_pg_policy)).oid;

    policy_tuple = heap_copytuple(policy_tuple);

    namestrcpy(
        &raw mut (*(GETSTRUCT(policy_tuple) as Form_pg_policy)).polname,
        (*stmt).newname,
    );

    CatalogTupleUpdate(pg_policy_rel, &raw mut (*policy_tuple).t_self, policy_tuple);

    InvokeObjectPostAlterHook(PolicyRelationId as Oid, opoloid, 0);

    ObjectAddressSet(address, PolicyRelationId as Oid, opoloid);

    /*
     * Invalidate relation's relcache entry so that other backends (and this
     * one too!) are sent SI message to make them rebuild relcache entries.
     * (Ideally this should happen automatically...)
     */
    CacheInvalidateRelcache(target_table);

    /* Clean up. */
    systable_endscan(sscan);
    table_close(pg_policy_rel, RowExclusiveLock as LOCKMODE);
    relation_close(target_table, NoLock as LOCKMODE);

    *address
}

/*
 * get_relation_policy_oid - Look up a policy by name to find its OID
 *
 * If missing_ok is false, throw an error if policy not found.  If
 * true, just return InvalidOid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_relation_policy_oid(
    relid: Oid,
    policy_name: *const c_char,
    missing_ok: bool,
) -> Oid {
    pg_func!(get_relation_policy_oid);
    let pg_policy_rel: Relation;
    let mut skey = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let sscan: SysScanDesc;
    let policy_tuple: HeapTuple;
    let policy_oid: Oid;

    pg_policy_rel = table_open(PolicyRelationId as Oid, AccessShareLock as LOCKMODE);

    /* Add key - policy's relation id. */
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_policy_polrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(relid),
    );

    /* Add key - policy's name. */
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_policy_polname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        CStringGetDatum(policy_name),
    );

    sscan = systable_beginscan(
        pg_policy_rel,
        PolicyPolrelidPolnameIndexId as Oid,
        true,
        null_mut(),
        2,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    policy_tuple = systable_getnext(sscan);

    if !HeapTupleIsValid(policy_tuple) {
        if !missing_ok {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!(
                    "policy \"%s\" for table \"%s\" does not exist",
                    policy_name,
                    get_rel_name(relid)
                )
            );
        }

        policy_oid = InvalidOid;
    } else {
        policy_oid = (*(GETSTRUCT(policy_tuple) as Form_pg_policy)).oid;
    }

    /* Clean up. */
    systable_endscan(sscan);
    table_close(pg_policy_rel, AccessShareLock as LOCKMODE);

    policy_oid
}

/*
 * relation_has_policies - Determine if relation has any policies
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn relation_has_policies(rel: Relation) -> bool {
    let catalog: Relation;
    let mut skey = MaybeUninit::<ScanKeyData>::uninit();
    let sscan: SysScanDesc;
    let policy_tuple: HeapTuple;
    let mut ret: bool = false;

    catalog = table_open(PolicyRelationId as Oid, AccessShareLock as LOCKMODE);
    ScanKeyInit(
        skey.as_mut_ptr(),
        Anum_pg_policy_polrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationGetRelid(rel)),
    );
    sscan = systable_beginscan(
        catalog,
        PolicyPolrelidPolnameIndexId as Oid,
        true,
        null_mut(),
        1,
        skey.as_mut_ptr(),
    );
    policy_tuple = systable_getnext(sscan);
    if HeapTupleIsValid(policy_tuple) {
        ret = true;
    }

    systable_endscan(sscan);
    table_close(catalog, AccessShareLock as LOCKMODE);

    ret
}
