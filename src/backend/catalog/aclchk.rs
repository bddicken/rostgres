/*-------------------------------------------------------------------------
 *
 * aclchk.rs
 *	  Routines to check access control permissions.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/catalog/aclchk.rs
 *
 * Ported from aclchk.c.
 *
 * NOTES
 *	  See acl.h.
 *
 *	  The xxx_aclmask() functions in this file are wrappers around
 *	  acl.c's aclmask() function; see that for basic usage information.
 *	  The wrapper functions add object-type-specific lookup capability.
 *	  Generally, they will throw error if the object doesn't exist.
 *
 *	  The xxx_aclmask_ext() functions add the ability to not throw
 *	  error if the object doesn't exist.  If their "is_missing" argument
 *	  isn't NULL, then when the object isn't found they will set
 *	  *is_missing = true and return zero (no privileges) instead of
 *	  throwing an error.  Caller must initialize *is_missing = false.
 *
 *	  The xxx_aclcheck() functions are simplified wrappers around the
 *	  corresponding xxx_aclmask() functions, simply returning ACLCHECK_OK
 *	  if any of the privileges specified in "mode" are held, and otherwise
 *	  a suitable error code (in practice, always ACLCHECK_NO_PRIV).
 *	  Again, they will throw error if the object doesn't exist.
 *
 *	  The xxx_aclcheck_ext() functions add the ability to not throw
 *	  error if the object doesn't exist.  Their "is_missing" argument
 *	  works similarly to the xxx_aclmask_ext() functions.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::strcmp;
use pg_sys::*;

pg_check_decl!(ExecuteGrantStmt(_));
pg_check_decl!(ExecAlterDefaultPrivilegesStmt(_, _));
pg_check_decl!(RemoveRoleFromObjectACL(_, _, _));
pg_check_decl!(aclcheck_error(_, _, _));
pg_check_decl!(aclcheck_error_col(_, _, _, _));
pg_check_decl!(aclcheck_error_type(_, _));
pg_check_decl!(pg_class_aclmask(_, _, _, _));
pg_check_decl!(object_aclcheck(_, _, _, _));
pg_check_decl!(object_aclcheck_ext(_, _, _, _, _));
pg_check_decl!(pg_attribute_aclcheck(_, _, _, _));
pg_check_decl!(pg_attribute_aclcheck_ext(_, _, _, _, _));
pg_check_decl!(pg_attribute_aclcheck_all(_, _, _, _));
pg_check_decl!(pg_attribute_aclcheck_all_ext(_, _, _, _, _));
pg_check_decl!(pg_class_aclcheck(_, _, _));
pg_check_decl!(pg_class_aclcheck_ext(_, _, _, _));
pg_check_decl!(pg_parameter_aclcheck(_, _, _));
pg_check_decl!(pg_largeobject_aclcheck_snapshot(_, _, _, _));
pg_check_decl!(object_ownercheck(_, _, _));
pg_check_decl!(has_createrole_privilege(_));
pg_check_decl!(has_bypassrls_privilege(_));
pg_check_decl!(get_user_default_acl(_, _, _));
pg_check_decl!(recordDependencyOnNewAcl(_, _, _, _, _));
pg_check_decl!(recordExtObjInitPriv(_, _));
pg_check_decl!(removeExtObjInitPriv(_, _));
pg_check_decl!(ReplaceRoleInInitPriv(_, _, _, _, _));
pg_check_decl!(RemoveRoleFromInitPriv(_, _, _, _));

/*
 * Internal format used by ALTER DEFAULT PRIVILEGES.
 */
#[repr(C)]
struct InternalDefaultACL {
    roleid: Oid, /* owning role */
    nspid: Oid,  /* namespace, or InvalidOid if none */
    /* remaining fields are same as in InternalGrant: */
    is_grant: bool,
    objtype: ObjectType,
    all_privs: bool,
    privileges: AclMode,
    grantees: *mut List,
    grant_option: bool,
    grantor: *mut RoleSpec,
    behavior: DropBehavior,
}

/* The C's layout (sizeof/offsetof from a C program built against the headers) */
const _: () = {
    assert!(size_of::<InternalDefaultACL>() == 64);
    assert!(offset_of!(InternalDefaultACL, roleid) == 0);
    assert!(offset_of!(InternalDefaultACL, nspid) == 4);
    assert!(offset_of!(InternalDefaultACL, is_grant) == 8);
    assert!(offset_of!(InternalDefaultACL, objtype) == 12);
    assert!(offset_of!(InternalDefaultACL, all_privs) == 16);
    assert!(offset_of!(InternalDefaultACL, privileges) == 24);
    assert!(offset_of!(InternalDefaultACL, grantees) == 32);
    assert!(offset_of!(InternalDefaultACL, grant_option) == 40);
    assert!(offset_of!(InternalDefaultACL, grantor) == 48);
    assert!(offset_of!(InternalDefaultACL, behavior) == 56);
};

/*
 * When performing a binary-upgrade, pg_dump will call a function to set
 * this variable to let us know that we need to populate the pg_init_privs
 * table for the GRANT/REVOKE commands while this variable is set to true.
 */
#[unsafe(no_mangle)]
pub static mut binary_upgrade_record_init_privs: bool = false;

/* binary_upgrade_record_init_privs has the type catalog/binary_upgrade.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::binary_upgrade_record_init_privs,
            &raw mut binary_upgrade_record_init_privs,
        ];
    }
};

/* The C's `void (*object_check) (InternalGrant *istmt, HeapTuple tuple)` */
type ObjectCheckFn = Option<unsafe fn(*mut InternalGrant, HeapTuple)>;

/*
 * If is_grant is true, adds the given privileges for the list of
 * grantees to the existing old_acl.  If is_grant is false, the
 * privileges for the given grantees are removed from old_acl.
 *
 * NB: the original old_acl is pfree'd.
 */
#[allow(clippy::too_many_arguments)] /* the C's signature */
unsafe fn merge_acl_with_grant(
    old_acl: *mut Acl,
    is_grant: bool,
    grant_option: bool,
    behavior: DropBehavior,
    grantees: *mut List,
    privileges: AclMode,
    grantorId: Oid,
    ownerId: Oid,
) -> *mut Acl {
    pg_func!(merge_acl_with_grant);
    let modechg: c_uint;
    let mut j: *mut ListCell;
    let mut new_acl: *mut Acl;

    modechg = (if is_grant {
        ACL_MODECHG_ADD
    } else {
        ACL_MODECHG_DEL
    }) as c_uint;

    new_acl = old_acl;

    foreach!(j, grantees, {
        /* uninitialized in the C */
        let mut aclitem: AclItem = core::mem::zeroed();
        let newer_acl: *mut Acl;

        aclitem.ai_grantee = lfirst_oid(j);

        /*
         * Grant options can only be granted to individual roles, not PUBLIC.
         * The reason is that if a user would re-grant a privilege that he
         * held through PUBLIC, and later the user is removed, the situation
         * is impossible to clean up.
         */
        if is_grant && grant_option && aclitem.ai_grantee == ACL_ID_PUBLIC as Oid {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_GRANT_OPERATION),
                errmsg!("grant options can only be granted to roles")
            );
        }

        aclitem.ai_grantor = grantorId;

        /*
         * The asymmetry in the conditions here comes from the spec.  In
         * GRANT, the grant_option flag signals WITH GRANT OPTION, which means
         * to grant both the basic privilege and its grant option. But in
         * REVOKE, plain revoke revokes both the basic privilege and its grant
         * option, while REVOKE GRANT OPTION revokes only the option.
         */
        ACLITEM_SET_PRIVS_GOPTIONS(
            &raw mut aclitem,
            if is_grant || !grant_option {
                privileges
            } else {
                ACL_NO_RIGHTS as AclMode
            },
            if !is_grant || grant_option {
                privileges
            } else {
                ACL_NO_RIGHTS as AclMode
            },
        );

        newer_acl = aclupdate(
            new_acl,
            &raw const aclitem,
            modechg as c_int,
            ownerId,
            behavior,
        );

        /* avoid memory leak when there are many grantees */
        pfree(new_acl.cast::<c_void>());
        new_acl = newer_acl;
    });

    new_acl
}

/*
 * Restrict the privileges to what we can actually grant, and emit
 * the standards-mandated warning and error messages.
 */
#[allow(clippy::too_many_arguments)] /* the C's signature */
unsafe fn restrict_and_check_grant(
    is_grant: bool,
    avail_goptions: AclMode,
    all_privs: bool,
    privileges: AclMode,
    objectId: Oid,
    grantorId: Oid,
    objtype: ObjectType,
    objname: *const c_char,
    att_number: AttrNumber,
    colname: *const c_char,
) -> AclMode {
    pg_func!(restrict_and_check_grant);
    let this_privileges: AclMode;
    let whole_mask: AclMode;

    match objtype {
        OBJECT_COLUMN => {
            whole_mask = ACL_ALL_RIGHTS_COLUMN as AclMode;
        }
        OBJECT_TABLE => {
            whole_mask = ACL_ALL_RIGHTS_RELATION as AclMode;
        }
        OBJECT_SEQUENCE => {
            whole_mask = ACL_ALL_RIGHTS_SEQUENCE as AclMode;
        }
        OBJECT_DATABASE => {
            whole_mask = ACL_ALL_RIGHTS_DATABASE as AclMode;
        }
        OBJECT_FUNCTION => {
            whole_mask = ACL_ALL_RIGHTS_FUNCTION as AclMode;
        }
        OBJECT_LANGUAGE => {
            whole_mask = ACL_ALL_RIGHTS_LANGUAGE as AclMode;
        }
        OBJECT_LARGEOBJECT => {
            whole_mask = ACL_ALL_RIGHTS_LARGEOBJECT as AclMode;
        }
        OBJECT_SCHEMA => {
            whole_mask = ACL_ALL_RIGHTS_SCHEMA as AclMode;
        }
        OBJECT_TABLESPACE => {
            whole_mask = ACL_ALL_RIGHTS_TABLESPACE as AclMode;
        }
        OBJECT_FDW => {
            whole_mask = ACL_ALL_RIGHTS_FDW as AclMode;
        }
        OBJECT_FOREIGN_SERVER => {
            whole_mask = ACL_ALL_RIGHTS_FOREIGN_SERVER as AclMode;
        }
        OBJECT_EVENT_TRIGGER => {
            elog!(ERROR, "grantable rights not supported for event triggers");
            /* not reached, but keep compiler quiet */
            /* return ACL_NO_RIGHTS; */
        }
        OBJECT_TYPE => {
            whole_mask = ACL_ALL_RIGHTS_TYPE as AclMode;
        }
        OBJECT_PARAMETER_ACL => {
            whole_mask = ACL_ALL_RIGHTS_PARAMETER_ACL as AclMode;
        }
        _ => {
            elog!(ERROR, "unrecognized object type: %d", objtype as c_int);
            /* not reached, but keep compiler quiet */
            /* return ACL_NO_RIGHTS; */
        }
    }

    /*
     * If we found no grant options, consider whether to issue a hard error.
     * Per spec, having any privilege at all on the object will get you by
     * here.
     */
    if avail_goptions == ACL_NO_RIGHTS as AclMode {
        if pg_aclmask(
            objtype,
            objectId,
            att_number,
            grantorId,
            whole_mask | ACL_GRANT_OPTION_FOR(whole_mask),
            ACLMASK_ANY,
        ) == ACL_NO_RIGHTS as AclMode
        {
            if objtype == OBJECT_COLUMN && !colname.is_null() {
                aclcheck_error_col(ACLCHECK_NO_PRIV, objtype, objname, colname);
            } else {
                aclcheck_error(ACLCHECK_NO_PRIV, objtype, objname);
            }
        }
    }

    /*
     * Restrict the operation to what we can actually grant or revoke, and
     * issue a warning if appropriate.  (For REVOKE this isn't quite what the
     * spec says to do: the spec seems to want a warning only if no privilege
     * bits actually change in the ACL. In practice that behavior seems much
     * too noisy, as well as inconsistent with the GRANT case.)
     */
    this_privileges = privileges & ACL_OPTION_TO_PRIVS(avail_goptions);
    if is_grant {
        if this_privileges == 0 {
            if objtype == OBJECT_COLUMN && !colname.is_null() {
                ereport!(
                    WARNING,
                    errcode(ERRCODE_WARNING_PRIVILEGE_NOT_GRANTED),
                    errmsg!(
                        "no privileges were granted for column \"%s\" of relation \"%s\"",
                        colname,
                        objname
                    )
                );
            } else {
                ereport!(
                    WARNING,
                    errcode(ERRCODE_WARNING_PRIVILEGE_NOT_GRANTED),
                    errmsg!("no privileges were granted for \"%s\"", objname)
                );
            }
        } else if !all_privs && this_privileges != privileges {
            if objtype == OBJECT_COLUMN && !colname.is_null() {
                ereport!(
                    WARNING,
                    errcode(ERRCODE_WARNING_PRIVILEGE_NOT_GRANTED),
                    errmsg!(
                        "not all privileges were granted for column \"%s\" of relation \"%s\"",
                        colname,
                        objname
                    )
                );
            } else {
                ereport!(
                    WARNING,
                    errcode(ERRCODE_WARNING_PRIVILEGE_NOT_GRANTED),
                    errmsg!("not all privileges were granted for \"%s\"", objname)
                );
            }
        }
    } else {
        if this_privileges == 0 {
            if objtype == OBJECT_COLUMN && !colname.is_null() {
                ereport!(
                    WARNING,
                    errcode(ERRCODE_WARNING_PRIVILEGE_NOT_REVOKED),
                    errmsg!(
                        "no privileges could be revoked for column \"%s\" of relation \"%s\"",
                        colname,
                        objname
                    )
                );
            } else {
                ereport!(
                    WARNING,
                    errcode(ERRCODE_WARNING_PRIVILEGE_NOT_REVOKED),
                    errmsg!("no privileges could be revoked for \"%s\"", objname)
                );
            }
        } else if !all_privs && this_privileges != privileges {
            if objtype == OBJECT_COLUMN && !colname.is_null() {
                ereport!(
                    WARNING,
                    errcode(ERRCODE_WARNING_PRIVILEGE_NOT_REVOKED),
                    errmsg!(
                        "not all privileges could be revoked for column \"%s\" of relation \"%s\"",
                        colname,
                        objname
                    )
                );
            } else {
                ereport!(
                    WARNING,
                    errcode(ERRCODE_WARNING_PRIVILEGE_NOT_REVOKED),
                    errmsg!("not all privileges could be revoked for \"%s\"", objname)
                );
            }
        }
    }

    this_privileges
}

/*
 * Called to execute the utility commands GRANT and REVOKE
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecuteGrantStmt(stmt: *mut GrantStmt) {
    pg_func!(ExecuteGrantStmt);
    /* uninitialized in the C */
    let mut istmt: InternalGrant = core::mem::zeroed();
    let mut cell: *mut ListCell;
    let errormsg: *const c_char;
    let all_privileges: AclMode;

    /*
     * Turn the regular GrantStmt into the InternalGrant form.
     */
    istmt.is_grant = (*stmt).is_grant;
    istmt.objtype = (*stmt).objtype;

    /* Collect the OIDs of the target objects */
    match (*stmt).targtype {
        ACL_TARGET_OBJECT => {
            istmt.objects = objectNamesToOids((*stmt).objtype, (*stmt).objects, (*stmt).is_grant);
        }
        ACL_TARGET_ALL_IN_SCHEMA => {
            istmt.objects = objectsInSchemaToOids((*stmt).objtype, (*stmt).objects);
        }
        /* ACL_TARGET_DEFAULTS should not be seen here */
        _ => {
            elog!(
                ERROR,
                "unrecognized GrantStmt.targtype: %d",
                (*stmt).targtype as c_int
            );
        }
    }

    /* all_privs to be filled below */
    /* privileges to be filled below */
    istmt.col_privs = NIL; /* may get filled below */
    istmt.grantees = NIL; /* filled below */
    istmt.grant_option = (*stmt).grant_option;
    istmt.grantor = (*stmt).grantor;
    istmt.behavior = (*stmt).behavior;

    /*
     * Convert the RoleSpec list into an Oid list.  Note that at this point we
     * insert an ACL_ID_PUBLIC into the list if appropriate, so downstream
     * there shouldn't be any additional work needed to support this case.
     */
    foreach!(cell, (*stmt).grantees, {
        let grantee: *mut RoleSpec = *lfirst(cell) as *mut RoleSpec;
        let grantee_uid: Oid;

        match (*grantee).roletype {
            ROLESPEC_PUBLIC => {
                grantee_uid = ACL_ID_PUBLIC as Oid;
            }
            _ => {
                grantee_uid = get_rolespec_oid(grantee, false);
            }
        }
        istmt.grantees = lappend_oid(istmt.grantees, grantee_uid);
    });

    /*
     * Convert stmt->privileges, a list of AccessPriv nodes, into an AclMode
     * bitmask.  Note: objtype can't be OBJECT_COLUMN.
     */
    match (*stmt).objtype {
        OBJECT_TABLE => {
            /*
             * Because this might be a sequence, we test both relation and
             * sequence bits, and later do a more limited test when we know
             * the object type.
             */
            all_privileges = (ACL_ALL_RIGHTS_RELATION | ACL_ALL_RIGHTS_SEQUENCE) as AclMode;
            errormsg = c"invalid privilege type %s for relation".as_ptr(); /* gettext_noop */
        }
        OBJECT_SEQUENCE => {
            all_privileges = ACL_ALL_RIGHTS_SEQUENCE as AclMode;
            errormsg = c"invalid privilege type %s for sequence".as_ptr(); /* gettext_noop */
        }
        OBJECT_DATABASE => {
            all_privileges = ACL_ALL_RIGHTS_DATABASE as AclMode;
            errormsg = c"invalid privilege type %s for database".as_ptr(); /* gettext_noop */
        }
        OBJECT_DOMAIN => {
            all_privileges = ACL_ALL_RIGHTS_TYPE as AclMode;
            errormsg = c"invalid privilege type %s for domain".as_ptr(); /* gettext_noop */
        }
        OBJECT_FUNCTION => {
            all_privileges = ACL_ALL_RIGHTS_FUNCTION as AclMode;
            errormsg = c"invalid privilege type %s for function".as_ptr(); /* gettext_noop */
        }
        OBJECT_LANGUAGE => {
            all_privileges = ACL_ALL_RIGHTS_LANGUAGE as AclMode;
            errormsg = c"invalid privilege type %s for language".as_ptr(); /* gettext_noop */
        }
        OBJECT_LARGEOBJECT => {
            all_privileges = ACL_ALL_RIGHTS_LARGEOBJECT as AclMode;
            errormsg = c"invalid privilege type %s for large object".as_ptr(); /* gettext_noop */
        }
        OBJECT_SCHEMA => {
            all_privileges = ACL_ALL_RIGHTS_SCHEMA as AclMode;
            errormsg = c"invalid privilege type %s for schema".as_ptr(); /* gettext_noop */
        }
        OBJECT_PROCEDURE => {
            all_privileges = ACL_ALL_RIGHTS_FUNCTION as AclMode;
            errormsg = c"invalid privilege type %s for procedure".as_ptr(); /* gettext_noop */
        }
        OBJECT_ROUTINE => {
            all_privileges = ACL_ALL_RIGHTS_FUNCTION as AclMode;
            errormsg = c"invalid privilege type %s for routine".as_ptr(); /* gettext_noop */
        }
        OBJECT_TABLESPACE => {
            all_privileges = ACL_ALL_RIGHTS_TABLESPACE as AclMode;
            errormsg = c"invalid privilege type %s for tablespace".as_ptr(); /* gettext_noop */
        }
        OBJECT_TYPE => {
            all_privileges = ACL_ALL_RIGHTS_TYPE as AclMode;
            errormsg = c"invalid privilege type %s for type".as_ptr(); /* gettext_noop */
        }
        OBJECT_FDW => {
            all_privileges = ACL_ALL_RIGHTS_FDW as AclMode;
            errormsg = c"invalid privilege type %s for foreign-data wrapper".as_ptr(); /* gettext_noop */
        }
        OBJECT_FOREIGN_SERVER => {
            all_privileges = ACL_ALL_RIGHTS_FOREIGN_SERVER as AclMode;
            errormsg = c"invalid privilege type %s for foreign server".as_ptr(); /* gettext_noop */
        }
        OBJECT_PARAMETER_ACL => {
            all_privileges = ACL_ALL_RIGHTS_PARAMETER_ACL as AclMode;
            errormsg = c"invalid privilege type %s for parameter".as_ptr(); /* gettext_noop */
        }
        _ => {
            elog!(
                ERROR,
                "unrecognized GrantStmt.objtype: %d",
                (*stmt).objtype as c_int
            );
            /* keep compiler quiet */
            /* all_privileges = ACL_NO_RIGHTS; */
            /* errormsg = NULL; */
        }
    }

    if (*stmt).privileges == NIL {
        istmt.all_privs = true;

        /*
         * will be turned into ACL_ALL_RIGHTS_* by the internal routines
         * depending on the object type
         */
        istmt.privileges = ACL_NO_RIGHTS as AclMode;
    } else {
        istmt.all_privs = false;
        istmt.privileges = ACL_NO_RIGHTS as AclMode;

        foreach!(cell, (*stmt).privileges, {
            let privnode: *mut AccessPriv = *lfirst(cell) as *mut AccessPriv;
            let priv_: AclMode;

            /*
             * If it's a column-level specification, we just set it aside in
             * col_privs for the moment; but insist it's for a relation.
             */
            if !(*privnode).cols.is_null() {
                if (*stmt).objtype != OBJECT_TABLE {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_GRANT_OPERATION),
                        errmsg!("column privileges are only valid for relations")
                    );
                }
                istmt.col_privs = lappend(istmt.col_privs, privnode.cast::<c_void>());
                continue;
            }

            if (*privnode).priv_name.is_null() {
                /* parser mistake? */
                elog!(ERROR, "AccessPriv node must specify privilege or columns");
            }
            priv_ = string_to_privilege((*privnode).priv_name);

            if (priv_ & !all_privileges) != 0 {
                /* the format is one of the table's above, with one %s */
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_GRANT_OPERATION),
                    errmsg(errormsg, privilege_to_string(priv_))
                );
            }

            istmt.privileges |= priv_;
        });
    }

    ExecGrantStmt_oids(&raw mut istmt);
}

/*
 * ExecGrantStmt_oids
 *
 * Internal entry point for granting and revoking privileges.
 */
unsafe fn ExecGrantStmt_oids(istmt: *mut InternalGrant) {
    pg_func!(ExecGrantStmt_oids);
    match (*istmt).objtype {
        OBJECT_TABLE | OBJECT_SEQUENCE => {
            ExecGrant_Relation(istmt);
        }
        OBJECT_DATABASE => {
            ExecGrant_common(
                istmt,
                DatabaseRelationId as Oid,
                ACL_ALL_RIGHTS_DATABASE as AclMode,
                None,
            );
        }
        OBJECT_DOMAIN | OBJECT_TYPE => {
            ExecGrant_common(
                istmt,
                TypeRelationId as Oid,
                ACL_ALL_RIGHTS_TYPE as AclMode,
                Some(ExecGrant_Type_check),
            );
        }
        OBJECT_FDW => {
            ExecGrant_common(
                istmt,
                ForeignDataWrapperRelationId as Oid,
                ACL_ALL_RIGHTS_FDW as AclMode,
                None,
            );
        }
        OBJECT_FOREIGN_SERVER => {
            ExecGrant_common(
                istmt,
                ForeignServerRelationId as Oid,
                ACL_ALL_RIGHTS_FOREIGN_SERVER as AclMode,
                None,
            );
        }
        OBJECT_FUNCTION | OBJECT_PROCEDURE | OBJECT_ROUTINE => {
            ExecGrant_common(
                istmt,
                ProcedureRelationId as Oid,
                ACL_ALL_RIGHTS_FUNCTION as AclMode,
                None,
            );
        }
        OBJECT_LANGUAGE => {
            ExecGrant_common(
                istmt,
                LanguageRelationId as Oid,
                ACL_ALL_RIGHTS_LANGUAGE as AclMode,
                Some(ExecGrant_Language_check),
            );
        }
        OBJECT_LARGEOBJECT => {
            ExecGrant_Largeobject(istmt);
        }
        OBJECT_SCHEMA => {
            ExecGrant_common(
                istmt,
                NamespaceRelationId as Oid,
                ACL_ALL_RIGHTS_SCHEMA as AclMode,
                None,
            );
        }
        OBJECT_TABLESPACE => {
            ExecGrant_common(
                istmt,
                TableSpaceRelationId as Oid,
                ACL_ALL_RIGHTS_TABLESPACE as AclMode,
                None,
            );
        }
        OBJECT_PARAMETER_ACL => {
            ExecGrant_Parameter(istmt);
        }
        _ => {
            elog!(
                ERROR,
                "unrecognized GrantStmt.objtype: %d",
                (*istmt).objtype as c_int
            );
        }
    }

    /*
     * Pass the info to event triggers about the just-executed GRANT.  Note
     * that we prefer to do it after actually executing it, because that gives
     * the functions a chance to adjust the istmt with privileges actually
     * granted.
     */
    if EventTriggerSupportsObjectType((*istmt).objtype) {
        EventTriggerCollectGrant(istmt);
    }
}

/*
 * objectNamesToOids
 *
 * Turn a list of object names of a given type into an Oid list.
 *
 * XXX This function intentionally takes only an AccessShareLock.  In the face
 * of concurrent DDL, we might easily latch onto an old version of an object,
 * causing the GRANT or REVOKE statement to fail.  But it does prevent the
 * object from disappearing altogether.  To do better, we would need to use a
 * self-exclusive lock, perhaps ShareUpdateExclusiveLock, here and before
 * *every* CatalogTupleUpdate() of a row that GRANT/REVOKE can affect.
 * Besides that additional work, this could have operational costs.  For
 * example, it would make GRANT ALL TABLES IN SCHEMA terminate every
 * autovacuum running in the schema and consume a shared lock table entry per
 * table in the schema.  The user-visible benefit of that additional work is
 * just changing "ERROR: tuple concurrently updated" to blocking.  That's not
 * nothing, but it might not outweigh autovacuum termination and lock table
 * consumption spikes.
 */
unsafe fn objectNamesToOids(objtype: ObjectType, objnames: *mut List, is_grant: bool) -> *mut List {
    let mut objects: *mut List = NIL;
    let mut cell: *mut ListCell;
    let lockmode: LOCKMODE = AccessShareLock as LOCKMODE;

    Assert!(objnames != NIL);

    match objtype {
        OBJECT_TABLE | OBJECT_SEQUENCE => {
            /*
             * Here, we don't use get_object_address().  It requires that the
             * specified object type match the actual type of the object, but
             * in GRANT/REVOKE, all table-like things are addressed as TABLE.
             */
            foreach!(cell, objnames, {
                let relvar: *mut RangeVar = *lfirst(cell) as *mut RangeVar;
                let relOid: Oid;

                relOid = RangeVarGetRelid(relvar, lockmode, false);
                objects = lappend_oid(objects, relOid);
            });
        }

        OBJECT_DOMAIN | OBJECT_TYPE => {
            /*
             * The parse representation of types and domains in privilege
             * targets is different from that expected by get_object_address()
             * (for parse conflict reasons), so we have to do a bit of
             * conversion here.
             */
            foreach!(cell, objnames, {
                let typname: *mut List = *lfirst(cell) as *mut List;
                let tn: *mut TypeName = makeTypeNameFromNameList(typname);
                let address: ObjectAddress;
                /* uninitialized in the C; get_object_address() sets it */
                let mut relation: Relation = null_mut();

                address = get_object_address(
                    objtype,
                    tn as *mut Node,
                    &raw mut relation,
                    lockmode,
                    false,
                );
                Assert!(relation.is_null());
                objects = lappend_oid(objects, address.objectId);
            });
        }

        OBJECT_PARAMETER_ACL => {
            /*
             * Parameters are handled completely differently.
             */
            foreach!(cell, objnames, {
                /*
                 * In this code we represent a GUC by the OID of its entry in
                 * pg_parameter_acl, which we have to manufacture here if it
                 * doesn't exist yet.  (That's a hack for sure, but it avoids
                 * messing with all the GRANT/REVOKE infrastructure that
                 * expects to use OIDs for object identities.)  However, if
                 * this is a REVOKE, we can instead just ignore any GUCs that
                 * don't have such an entry, as they must not have any
                 * privileges needing removal.
                 */
                let parameter: *mut c_char = strVal(*lfirst(cell));
                let mut parameterId: Oid = ParameterAclLookup(parameter, true);

                if !OidIsValid(parameterId) && is_grant {
                    parameterId = ParameterAclCreate(parameter);

                    /*
                     * Prevent error when processing duplicate objects, and
                     * make this new entry visible so that ExecGrant_Parameter
                     * can update it.
                     */
                    CommandCounterIncrement();
                }
                if OidIsValid(parameterId) {
                    objects = lappend_oid(objects, parameterId);
                }
            });
        }

        /* the C's "default:" label, which it writes first */
        _ => {
            /*
             * For most object types, we use get_object_address() directly.
             */
            foreach!(cell, objnames, {
                let address: ObjectAddress;

                address = get_object_address(
                    objtype,
                    *lfirst(cell) as *mut Node,
                    null_mut(),
                    lockmode,
                    false,
                );
                objects = lappend_oid(objects, address.objectId);
            });
        }
    }

    objects
}

/*
 * objectsInSchemaToOids
 *
 * Find all objects of a given type in specified schemas, and make a list
 * of their Oids.  We check USAGE privilege on the schemas, but there is
 * no privilege checking on the individual objects here.
 */
unsafe fn objectsInSchemaToOids(objtype: ObjectType, nspnames: *mut List) -> *mut List {
    pg_func!(objectsInSchemaToOids);
    let mut objects: *mut List = NIL;
    let mut cell: *mut ListCell;

    foreach!(cell, nspnames, {
        let nspname: *mut c_char = strVal(*lfirst(cell));
        let namespaceId: Oid;
        let mut objs: *mut List;

        namespaceId = LookupExplicitNamespace(nspname, false);

        match objtype {
            OBJECT_TABLE => {
                objs = getRelationsInNamespace(namespaceId, RELKIND_RELATION as c_char);
                objects = list_concat(objects, objs);
                objs = getRelationsInNamespace(namespaceId, RELKIND_VIEW as c_char);
                objects = list_concat(objects, objs);
                objs = getRelationsInNamespace(namespaceId, RELKIND_MATVIEW as c_char);
                objects = list_concat(objects, objs);
                objs = getRelationsInNamespace(namespaceId, RELKIND_FOREIGN_TABLE as c_char);
                objects = list_concat(objects, objs);
                objs = getRelationsInNamespace(namespaceId, RELKIND_PARTITIONED_TABLE as c_char);
                objects = list_concat(objects, objs);
            }
            OBJECT_SEQUENCE => {
                objs = getRelationsInNamespace(namespaceId, RELKIND_SEQUENCE as c_char);
                objects = list_concat(objects, objs);
            }
            OBJECT_FUNCTION | OBJECT_PROCEDURE | OBJECT_ROUTINE => {
                let mut key = MaybeUninit::<[ScanKeyData; 2]>::uninit();
                let mut keycount: c_int;
                let rel: Relation;
                let scan: TableScanDesc;
                let mut tuple: HeapTuple;

                keycount = 0;
                ScanKeyInit(
                    key.as_mut_ptr()
                        .cast::<ScanKeyData>()
                        .offset(keycount as isize),
                    Anum_pg_proc_pronamespace as AttrNumber,
                    BTEqualStrategyNumber as StrategyNumber,
                    F_OIDEQ as RegProcedure,
                    ObjectIdGetDatum(namespaceId),
                );
                keycount += 1;

                if objtype == OBJECT_FUNCTION {
                    /* includes aggregates and window functions */
                    ScanKeyInit(
                        key.as_mut_ptr()
                            .cast::<ScanKeyData>()
                            .offset(keycount as isize),
                        Anum_pg_proc_prokind as AttrNumber,
                        BTEqualStrategyNumber as StrategyNumber,
                        F_CHARNE as RegProcedure,
                        CharGetDatum(PROKIND_PROCEDURE as c_char),
                    );
                    keycount += 1;
                } else if objtype == OBJECT_PROCEDURE {
                    ScanKeyInit(
                        key.as_mut_ptr()
                            .cast::<ScanKeyData>()
                            .offset(keycount as isize),
                        Anum_pg_proc_prokind as AttrNumber,
                        BTEqualStrategyNumber as StrategyNumber,
                        F_CHAREQ as RegProcedure,
                        CharGetDatum(PROKIND_PROCEDURE as c_char),
                    );
                    keycount += 1;
                }

                rel = table_open(ProcedureRelationId as Oid, AccessShareLock as LOCKMODE);
                scan =
                    table_beginscan_catalog(rel, keycount, key.as_mut_ptr().cast::<ScanKeyData>());

                while {
                    tuple = heap_getnext(scan, ForwardScanDirection);
                    !tuple.is_null()
                } {
                    let oid: Oid = (*(GETSTRUCT(tuple) as Form_pg_proc)).oid;

                    objects = lappend_oid(objects, oid);
                }

                table_endscan(scan);
                table_close(rel, AccessShareLock as LOCKMODE);
            }
            _ => {
                /* should not happen */
                elog!(
                    ERROR,
                    "unrecognized GrantStmt.objtype: %d",
                    objtype as c_int
                );
            }
        }
    });

    objects
}

/*
 * getRelationsInNamespace
 *
 * Return Oid list of relations in given namespace filtered by relation kind
 */
unsafe fn getRelationsInNamespace(namespaceId: Oid, relkind: c_char) -> *mut List {
    let mut relations: *mut List = NIL;
    let mut key = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let rel: Relation;
    let scan: TableScanDesc;
    let mut tuple: HeapTuple;

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_class_relnamespace as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(namespaceId),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().add(1),
        Anum_pg_class_relkind as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_CHAREQ as RegProcedure,
        CharGetDatum(relkind),
    );

    rel = table_open(RelationRelationId as Oid, AccessShareLock as LOCKMODE);
    scan = table_beginscan_catalog(rel, 2, key.as_mut_ptr().cast::<ScanKeyData>());

    while {
        tuple = heap_getnext(scan, ForwardScanDirection);
        !tuple.is_null()
    } {
        let oid: Oid = (*(GETSTRUCT(tuple) as Form_pg_class)).oid;

        relations = lappend_oid(relations, oid);
    }

    table_endscan(scan);
    table_close(rel, AccessShareLock as LOCKMODE);

    relations
}

/*
 * ALTER DEFAULT PRIVILEGES statement
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecAlterDefaultPrivilegesStmt(
    pstate: *mut ParseState,
    stmt: *mut AlterDefaultPrivilegesStmt,
) {
    pg_func!(ExecAlterDefaultPrivilegesStmt);
    let action: *mut GrantStmt = (*stmt).action;
    /* uninitialized in the C */
    let mut iacls: InternalDefaultACL = core::mem::zeroed();
    let mut cell: *mut ListCell;
    let mut rolespecs: *mut List = NIL;
    let mut nspnames: *mut List = NIL;
    let mut drolespecs: *mut DefElem = null_mut();
    let mut dnspnames: *mut DefElem = null_mut();
    let all_privileges: AclMode;
    let errormsg: *const c_char;

    /* Deconstruct the "options" part of the statement */
    foreach!(cell, (*stmt).options, {
        let defel: *mut DefElem = *lfirst(cell) as *mut DefElem;

        if strcmp((*defel).defname, c"schemas".as_ptr()) == 0 {
            if !dnspnames.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            dnspnames = defel;
        } else if strcmp((*defel).defname, c"roles".as_ptr()) == 0 {
            if !drolespecs.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            drolespecs = defel;
        } else {
            elog!(ERROR, "option \"%s\" not recognized", (*defel).defname);
        }
    });

    if !dnspnames.is_null() {
        nspnames = (*dnspnames).arg as *mut List;
    }
    if !drolespecs.is_null() {
        rolespecs = (*drolespecs).arg as *mut List;
    }

    /* Prepare the InternalDefaultACL representation of the statement */
    /* roleid to be filled below */
    /* nspid to be filled in SetDefaultACLsInSchemas */
    iacls.is_grant = (*action).is_grant;
    iacls.objtype = (*action).objtype;
    /* all_privs to be filled below */
    /* privileges to be filled below */
    iacls.grantees = NIL; /* filled below */
    iacls.grant_option = (*action).grant_option;
    iacls.grantor = (*action).grantor;
    iacls.behavior = (*action).behavior;

    /*
     * Convert the RoleSpec list into an Oid list.  Note that at this point we
     * insert an ACL_ID_PUBLIC into the list if appropriate, so downstream
     * there shouldn't be any additional work needed to support this case.
     */
    foreach!(cell, (*action).grantees, {
        let grantee: *mut RoleSpec = *lfirst(cell) as *mut RoleSpec;
        let grantee_uid: Oid;

        match (*grantee).roletype {
            ROLESPEC_PUBLIC => {
                grantee_uid = ACL_ID_PUBLIC as Oid;
            }
            _ => {
                grantee_uid = get_rolespec_oid(grantee, false);
            }
        }
        iacls.grantees = lappend_oid(iacls.grantees, grantee_uid);
    });

    /*
     * Convert action->privileges, a list of privilege strings, into an
     * AclMode bitmask.
     */
    match (*action).objtype {
        OBJECT_TABLE => {
            all_privileges = ACL_ALL_RIGHTS_RELATION as AclMode;
            errormsg = c"invalid privilege type %s for relation".as_ptr(); /* gettext_noop */
        }
        OBJECT_SEQUENCE => {
            all_privileges = ACL_ALL_RIGHTS_SEQUENCE as AclMode;
            errormsg = c"invalid privilege type %s for sequence".as_ptr(); /* gettext_noop */
        }
        OBJECT_FUNCTION => {
            all_privileges = ACL_ALL_RIGHTS_FUNCTION as AclMode;
            errormsg = c"invalid privilege type %s for function".as_ptr(); /* gettext_noop */
        }
        OBJECT_PROCEDURE => {
            all_privileges = ACL_ALL_RIGHTS_FUNCTION as AclMode;
            errormsg = c"invalid privilege type %s for procedure".as_ptr(); /* gettext_noop */
        }
        OBJECT_ROUTINE => {
            all_privileges = ACL_ALL_RIGHTS_FUNCTION as AclMode;
            errormsg = c"invalid privilege type %s for routine".as_ptr(); /* gettext_noop */
        }
        OBJECT_TYPE => {
            all_privileges = ACL_ALL_RIGHTS_TYPE as AclMode;
            errormsg = c"invalid privilege type %s for type".as_ptr(); /* gettext_noop */
        }
        OBJECT_SCHEMA => {
            all_privileges = ACL_ALL_RIGHTS_SCHEMA as AclMode;
            errormsg = c"invalid privilege type %s for schema".as_ptr(); /* gettext_noop */
        }
        OBJECT_LARGEOBJECT => {
            all_privileges = ACL_ALL_RIGHTS_LARGEOBJECT as AclMode;
            errormsg = c"invalid privilege type %s for large object".as_ptr(); /* gettext_noop */
        }
        _ => {
            elog!(
                ERROR,
                "unrecognized GrantStmt.objtype: %d",
                (*action).objtype as c_int
            );
            /* keep compiler quiet */
            /* all_privileges = ACL_NO_RIGHTS; */
            /* errormsg = NULL; */
        }
    }

    if (*action).privileges == NIL {
        iacls.all_privs = true;

        /*
         * will be turned into ACL_ALL_RIGHTS_* by the internal routines
         * depending on the object type
         */
        iacls.privileges = ACL_NO_RIGHTS as AclMode;
    } else {
        iacls.all_privs = false;
        iacls.privileges = ACL_NO_RIGHTS as AclMode;

        foreach!(cell, (*action).privileges, {
            let privnode: *mut AccessPriv = *lfirst(cell) as *mut AccessPriv;
            let priv_: AclMode;

            if !(*privnode).cols.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_GRANT_OPERATION),
                    errmsg!("default privileges cannot be set for columns")
                );
            }

            if (*privnode).priv_name.is_null() {
                /* parser mistake? */
                elog!(ERROR, "AccessPriv node must specify privilege");
            }
            priv_ = string_to_privilege((*privnode).priv_name);

            if (priv_ & !all_privileges) != 0 {
                /* the format is one of the table's above, with one %s */
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_GRANT_OPERATION),
                    errmsg(errormsg, privilege_to_string(priv_))
                );
            }

            iacls.privileges |= priv_;
        });
    }

    if rolespecs == NIL {
        /* Set permissions for myself */
        iacls.roleid = GetUserId();

        SetDefaultACLsInSchemas(&raw mut iacls, nspnames);
    } else {
        /* Look up the role OIDs and do permissions checks */
        let mut rolecell: *mut ListCell;

        foreach!(rolecell, rolespecs, {
            let rolespec: *mut RoleSpec = *lfirst(rolecell) as *mut RoleSpec;

            iacls.roleid = get_rolespec_oid(rolespec, false);

            if !has_privs_of_role(GetUserId(), iacls.roleid) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                    errmsg!("permission denied to change default privileges")
                );
            }

            SetDefaultACLsInSchemas(&raw mut iacls, nspnames);
        });
    }
}

/*
 * Process ALTER DEFAULT PRIVILEGES for a list of target schemas
 *
 * All fields of *iacls except nspid were filled already
 */
unsafe fn SetDefaultACLsInSchemas(iacls: *mut InternalDefaultACL, nspnames: *mut List) {
    if nspnames == NIL {
        /* Set database-wide permissions if no schema was specified */
        (*iacls).nspid = InvalidOid;

        SetDefaultACL(iacls);
    } else {
        /* Look up the schema OIDs and set permissions for each one */
        let mut nspcell: *mut ListCell;

        foreach!(nspcell, nspnames, {
            let nspname: *mut c_char = strVal(*lfirst(nspcell));

            (*iacls).nspid = get_namespace_oid(nspname, false);

            /*
             * We used to insist that the target role have CREATE privileges
             * on the schema, since without that it wouldn't be able to create
             * an object for which these default privileges would apply.
             * However, this check proved to be more confusing than helpful,
             * and it also caused certain database states to not be
             * dumpable/restorable, since revoking CREATE doesn't cause
             * default privileges for the schema to go away.  So now, we just
             * allow the ALTER; if the user lacks CREATE he'll find out when
             * he tries to create an object.
             */

            SetDefaultACL(iacls);
        });
    }
}

/*
 * Create or update a pg_default_acl entry
 */
unsafe fn SetDefaultACL(iacls: *mut InternalDefaultACL) {
    pg_func!(SetDefaultACL);
    let mut this_privileges: AclMode = (*iacls).privileges;
    let objtype: c_char;
    let rel: Relation;
    let tuple: HeapTuple;
    let isNew: bool;
    let def_acl: *mut Acl;
    let mut old_acl: *mut Acl;
    let new_acl: *mut Acl;
    let newtuple: HeapTuple;
    let noldmembers: c_int;
    let nnewmembers: c_int;
    /* uninitialized in the C; aclmembers() sets them */
    let mut oldmembers: *mut Oid = null_mut();
    let mut newmembers: *mut Oid = null_mut();

    rel = table_open(DefaultAclRelationId as Oid, RowExclusiveLock as LOCKMODE);

    /*
     * The default for a global entry is the hard-wired default ACL for the
     * particular object type.  The default for non-global entries is an empty
     * ACL.  This must be so because global entries replace the hard-wired
     * defaults, while others are added on.
     */
    if !OidIsValid((*iacls).nspid) {
        def_acl = acldefault((*iacls).objtype, (*iacls).roleid);
    } else {
        def_acl = make_empty_acl();
    }

    /*
     * Convert ACL object type to pg_default_acl object type and handle
     * all_privs option
     */
    match (*iacls).objtype {
        OBJECT_TABLE => {
            objtype = DEFACLOBJ_RELATION as c_char;
            if (*iacls).all_privs && this_privileges == ACL_NO_RIGHTS as AclMode {
                this_privileges = ACL_ALL_RIGHTS_RELATION as AclMode;
            }
        }

        OBJECT_SEQUENCE => {
            objtype = DEFACLOBJ_SEQUENCE as c_char;
            if (*iacls).all_privs && this_privileges == ACL_NO_RIGHTS as AclMode {
                this_privileges = ACL_ALL_RIGHTS_SEQUENCE as AclMode;
            }
        }

        OBJECT_FUNCTION => {
            objtype = DEFACLOBJ_FUNCTION as c_char;
            if (*iacls).all_privs && this_privileges == ACL_NO_RIGHTS as AclMode {
                this_privileges = ACL_ALL_RIGHTS_FUNCTION as AclMode;
            }
        }

        OBJECT_TYPE => {
            objtype = DEFACLOBJ_TYPE as c_char;
            if (*iacls).all_privs && this_privileges == ACL_NO_RIGHTS as AclMode {
                this_privileges = ACL_ALL_RIGHTS_TYPE as AclMode;
            }
        }

        OBJECT_SCHEMA => {
            if OidIsValid((*iacls).nspid) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_GRANT_OPERATION),
                    errmsg!(
                        "cannot use IN SCHEMA clause when using %s",
                        c"GRANT/REVOKE ON SCHEMAS".as_ptr()
                    )
                );
            }
            objtype = DEFACLOBJ_NAMESPACE as c_char;
            if (*iacls).all_privs && this_privileges == ACL_NO_RIGHTS as AclMode {
                this_privileges = ACL_ALL_RIGHTS_SCHEMA as AclMode;
            }
        }

        OBJECT_LARGEOBJECT => {
            if OidIsValid((*iacls).nspid) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_GRANT_OPERATION),
                    errmsg!(
                        "cannot use IN SCHEMA clause when using %s",
                        c"GRANT/REVOKE ON LARGE OBJECTS".as_ptr()
                    )
                );
            }
            objtype = DEFACLOBJ_LARGEOBJECT as c_char;
            if (*iacls).all_privs && this_privileges == ACL_NO_RIGHTS as AclMode {
                this_privileges = ACL_ALL_RIGHTS_LARGEOBJECT as AclMode;
            }
        }

        _ => {
            elog!(
                ERROR,
                "unrecognized object type: %d",
                (*iacls).objtype as c_int
            );
            /* objtype = 0;		keep compiler quiet */
        }
    }

    /* Search for existing row for this object type in catalog */
    tuple = SearchSysCache3(
        DEFACLROLENSPOBJ,
        ObjectIdGetDatum((*iacls).roleid),
        ObjectIdGetDatum((*iacls).nspid),
        CharGetDatum(objtype),
    );

    if HeapTupleIsValid(tuple) {
        let aclDatum: Datum;
        /* uninitialized in the C; SysCacheGetAttr() sets it */
        let mut isNull: bool = false;

        aclDatum = SysCacheGetAttr(
            DEFACLROLENSPOBJ,
            tuple,
            Anum_pg_default_acl_defaclacl as AttrNumber,
            &raw mut isNull,
        );
        if !isNull {
            old_acl = DatumGetAclPCopy(aclDatum);
        } else {
            old_acl = null_mut(); /* this case shouldn't happen, probably */
        }
        isNew = false;
    } else {
        old_acl = null_mut();
        isNew = true;
    }

    if !old_acl.is_null() {
        /*
         * We need the members of both old and new ACLs so we can correct the
         * shared dependency information.  Collect data before
         * merge_acl_with_grant throws away old_acl.
         */
        noldmembers = aclmembers(old_acl, &raw mut oldmembers);
    } else {
        /* If no or null entry, start with the default ACL value */
        old_acl = aclcopy(def_acl);
        /* There are no old member roles according to the catalogs */
        noldmembers = 0;
        oldmembers = null_mut();
    }

    /*
     * Generate new ACL.  Grantor of rights is always the same as the target
     * role.
     */
    new_acl = merge_acl_with_grant(
        old_acl,
        (*iacls).is_grant,
        (*iacls).grant_option,
        (*iacls).behavior,
        (*iacls).grantees,
        this_privileges,
        (*iacls).roleid,
        (*iacls).roleid,
    );

    /*
     * If the result is the same as the default value, we do not need an
     * explicit pg_default_acl entry, and should in fact remove the entry if
     * it exists.  Must sort both arrays to compare properly.
     */
    aclitemsort(new_acl);
    aclitemsort(def_acl);
    if aclequal(new_acl, def_acl) {
        /* delete old entry, if indeed there is one */
        if !isNew {
            /* uninitialized in the C */
            let mut myself: ObjectAddress = core::mem::zeroed();

            /*
             * The dependency machinery will take care of removing all
             * associated dependency entries.  We use DROP_RESTRICT since
             * there shouldn't be anything depending on this entry.
             */
            myself.classId = DefaultAclRelationId as Oid;
            myself.objectId = (*(GETSTRUCT(tuple) as Form_pg_default_acl)).oid;
            myself.objectSubId = 0;

            performDeletion(&raw const myself, DROP_RESTRICT, 0);
        }
    } else {
        let mut values: [Datum; Natts_pg_default_acl as usize] =
            [0 as Datum; Natts_pg_default_acl as usize];
        let nulls: [bool; Natts_pg_default_acl as usize] = [false; Natts_pg_default_acl as usize];
        let mut replaces: [bool; Natts_pg_default_acl as usize] =
            [false; Natts_pg_default_acl as usize];
        let defAclOid: Oid;

        if isNew {
            /* insert new entry */
            defAclOid = GetNewOidWithIndex(
                rel,
                DefaultAclOidIndexId as Oid,
                Anum_pg_default_acl_oid as AttrNumber,
            );
            values[(Anum_pg_default_acl_oid - 1) as usize] = ObjectIdGetDatum(defAclOid);
            values[(Anum_pg_default_acl_defaclrole - 1) as usize] =
                ObjectIdGetDatum((*iacls).roleid);
            values[(Anum_pg_default_acl_defaclnamespace - 1) as usize] =
                ObjectIdGetDatum((*iacls).nspid);
            values[(Anum_pg_default_acl_defaclobjtype - 1) as usize] = CharGetDatum(objtype);
            values[(Anum_pg_default_acl_defaclacl - 1) as usize] = PointerGetDatum(new_acl);

            newtuple = heap_form_tuple(RelationGetDescr(rel), values.as_ptr(), nulls.as_ptr());
            CatalogTupleInsert(rel, newtuple);
        } else {
            defAclOid = (*(GETSTRUCT(tuple) as Form_pg_default_acl)).oid;

            /* update existing entry */
            values[(Anum_pg_default_acl_defaclacl - 1) as usize] = PointerGetDatum(new_acl);
            replaces[(Anum_pg_default_acl_defaclacl - 1) as usize] = true;

            newtuple = heap_modify_tuple(
                tuple,
                RelationGetDescr(rel),
                values.as_ptr(),
                nulls.as_ptr(),
                replaces.as_ptr(),
            );
            CatalogTupleUpdate(rel, &raw const (*newtuple).t_self, newtuple);
        }

        /* these dependencies don't change in an update */
        if isNew {
            /* dependency on role */
            recordDependencyOnOwner(DefaultAclRelationId as Oid, defAclOid, (*iacls).roleid);

            /* dependency on namespace */
            if OidIsValid((*iacls).nspid) {
                /* uninitialized in the C */
                let mut myself: ObjectAddress = core::mem::zeroed();
                let mut referenced: ObjectAddress = core::mem::zeroed();

                myself.classId = DefaultAclRelationId as Oid;
                myself.objectId = defAclOid;
                myself.objectSubId = 0;

                referenced.classId = NamespaceRelationId as Oid;
                referenced.objectId = (*iacls).nspid;
                referenced.objectSubId = 0;

                recordDependencyOn(&raw const myself, &raw const referenced, DEPENDENCY_AUTO);
            }
        }

        /*
         * Update the shared dependency ACL info
         */
        nnewmembers = aclmembers(new_acl, &raw mut newmembers);

        updateAclDependencies(
            DefaultAclRelationId as Oid,
            defAclOid,
            0,
            (*iacls).roleid,
            noldmembers,
            oldmembers,
            nnewmembers,
            newmembers,
        );

        if isNew {
            InvokeObjectPostCreateHook(DefaultAclRelationId as Oid, defAclOid, 0);
        } else {
            InvokeObjectPostAlterHook(DefaultAclRelationId as Oid, defAclOid, 0);
        }
    }

    if HeapTupleIsValid(tuple) {
        ReleaseSysCache(tuple);
    }

    table_close(rel, RowExclusiveLock as LOCKMODE);

    /* prevent error when processing duplicate objects */
    CommandCounterIncrement();
}

/*
 * RemoveRoleFromObjectACL
 *
 * Used by shdepDropOwned to remove mentions of a role in ACLs.
 *
 * Notice that this doesn't accept an objsubid parameter, which is a bit bogus
 * since the pg_shdepend record that caused us to call it certainly had one.
 * If, for example, pg_shdepend records the existence of a permission on
 * mytable.mycol, this function will effectively issue a REVOKE ALL ON TABLE
 * mytable.  That gets the job done because (per SQL spec) such a REVOKE also
 * revokes per-column permissions.  We could not recreate a situation where
 * the role has table-level but not column-level permissions; but it's okay
 * (for now anyway) because this is only used when we're dropping the role
 * and so all its permissions everywhere must go away.  At worst it's a bit
 * inefficient if the role has column permissions on several columns of the
 * same table.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemoveRoleFromObjectACL(roleid: Oid, classid: Oid, objid: Oid) {
    pg_func!(RemoveRoleFromObjectACL);
    if classid == DefaultAclRelationId as Oid {
        /* uninitialized in the C */
        let mut iacls: InternalDefaultACL = core::mem::zeroed();
        let pg_default_acl_tuple: Form_pg_default_acl;
        let rel: Relation;
        let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();
        let scan: SysScanDesc;
        let tuple: HeapTuple;

        /* first fetch info needed by SetDefaultACL */
        rel = table_open(DefaultAclRelationId as Oid, AccessShareLock as LOCKMODE);

        ScanKeyInit(
            skey.as_mut_ptr().cast::<ScanKeyData>(),
            Anum_pg_default_acl_oid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(objid),
        );

        scan = systable_beginscan(
            rel,
            DefaultAclOidIndexId as Oid,
            true,
            null_mut(),
            1,
            skey.as_mut_ptr().cast::<ScanKeyData>(),
        );

        tuple = systable_getnext(scan);

        if !HeapTupleIsValid(tuple) {
            elog!(ERROR, "could not find tuple for default ACL %u", objid);
        }

        pg_default_acl_tuple = GETSTRUCT(tuple) as Form_pg_default_acl;

        iacls.roleid = (*pg_default_acl_tuple).defaclrole;
        iacls.nspid = (*pg_default_acl_tuple).defaclnamespace;

        match (*pg_default_acl_tuple).defaclobjtype {
            t if t == DEFACLOBJ_RELATION as c_char => {
                iacls.objtype = OBJECT_TABLE;
            }
            t if t == DEFACLOBJ_SEQUENCE as c_char => {
                iacls.objtype = OBJECT_SEQUENCE;
            }
            t if t == DEFACLOBJ_FUNCTION as c_char => {
                iacls.objtype = OBJECT_FUNCTION;
            }
            t if t == DEFACLOBJ_TYPE as c_char => {
                iacls.objtype = OBJECT_TYPE;
            }
            t if t == DEFACLOBJ_NAMESPACE as c_char => {
                iacls.objtype = OBJECT_SCHEMA;
            }
            t if t == DEFACLOBJ_LARGEOBJECT as c_char => {
                iacls.objtype = OBJECT_LARGEOBJECT;
            }
            _ => {
                /* Shouldn't get here */
                elog!(
                    ERROR,
                    "unexpected default ACL type: %d",
                    (*pg_default_acl_tuple).defaclobjtype as c_int
                );
            }
        }

        systable_endscan(scan);
        table_close(rel, AccessShareLock as LOCKMODE);

        iacls.is_grant = false;
        iacls.all_privs = true;
        iacls.privileges = ACL_NO_RIGHTS as AclMode;
        iacls.grantees = list_make1_oid(roleid);
        iacls.grant_option = false;
        iacls.grantor = null_mut();
        iacls.behavior = DROP_CASCADE;

        /* Do it */
        SetDefaultACL(&raw mut iacls);
    } else {
        /* uninitialized in the C */
        let mut istmt: InternalGrant = core::mem::zeroed();

        match classid {
            c if c == RelationRelationId as Oid => {
                /* it's OK to use TABLE for a sequence */
                istmt.objtype = OBJECT_TABLE;
            }
            c if c == DatabaseRelationId as Oid => {
                istmt.objtype = OBJECT_DATABASE;
            }
            c if c == TypeRelationId as Oid => {
                istmt.objtype = OBJECT_TYPE;
            }
            c if c == ProcedureRelationId as Oid => {
                istmt.objtype = OBJECT_ROUTINE;
            }
            c if c == LanguageRelationId as Oid => {
                istmt.objtype = OBJECT_LANGUAGE;
            }
            c if c == LargeObjectRelationId as Oid => {
                istmt.objtype = OBJECT_LARGEOBJECT;
            }
            c if c == NamespaceRelationId as Oid => {
                istmt.objtype = OBJECT_SCHEMA;
            }
            c if c == TableSpaceRelationId as Oid => {
                istmt.objtype = OBJECT_TABLESPACE;
            }
            c if c == ForeignServerRelationId as Oid => {
                istmt.objtype = OBJECT_FOREIGN_SERVER;
            }
            c if c == ForeignDataWrapperRelationId as Oid => {
                istmt.objtype = OBJECT_FDW;
            }
            c if c == ParameterAclRelationId as Oid => {
                istmt.objtype = OBJECT_PARAMETER_ACL;
            }
            _ => {
                elog!(ERROR, "unexpected object class %u", classid);
            }
        }
        istmt.is_grant = false;
        istmt.objects = list_make1_oid(objid);
        istmt.all_privs = true;
        istmt.privileges = ACL_NO_RIGHTS as AclMode;
        istmt.col_privs = NIL;
        istmt.grantees = list_make1_oid(roleid);
        istmt.grant_option = false;
        istmt.grantor = null_mut();
        istmt.behavior = DROP_CASCADE;

        ExecGrantStmt_oids(&raw mut istmt);
    }
}

/*
 * expand_col_privileges
 *
 * OR the specified privilege(s) into per-column array entries for each
 * specified attribute.  The per-column array is indexed starting at
 * FirstLowInvalidHeapAttributeNumber, up to relation's last attribute.
 */
unsafe fn expand_col_privileges(
    colnames: *mut List,
    table_oid: Oid,
    this_privileges: AclMode,
    col_privileges: *mut AclMode,
    num_col_privileges: c_int,
) {
    pg_func!(expand_col_privileges);
    let mut cell: *mut ListCell;

    foreach!(cell, colnames, {
        let colname: *mut c_char = strVal(*lfirst(cell));
        let mut attnum: AttrNumber;

        attnum = get_attnum(table_oid, colname);
        if attnum == InvalidAttrNumber as AttrNumber {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                errmsg!(
                    "column \"%s\" of relation \"%s\" does not exist",
                    colname,
                    get_rel_name(table_oid)
                )
            );
        }
        /* computed in int, stored back into the int16 */
        attnum = (attnum as c_int - FirstLowInvalidHeapAttributeNumber) as AttrNumber;
        if attnum as c_int <= 0 || attnum as c_int >= num_col_privileges {
            elog!(ERROR, "column number out of range"); /* safety check */
        }
        *col_privileges.offset(attnum as isize) |= this_privileges;
    });
}

/*
 * expand_all_col_privileges
 *
 * OR the specified privilege(s) into per-column array entries for each valid
 * attribute of a relation.  The per-column array is indexed starting at
 * FirstLowInvalidHeapAttributeNumber, up to relation's last attribute.
 */
unsafe fn expand_all_col_privileges(
    table_oid: Oid,
    classForm: Form_pg_class,
    this_privileges: AclMode,
    col_privileges: *mut AclMode,
    num_col_privileges: c_int,
) {
    pg_func!(expand_all_col_privileges);
    let mut curr_att: AttrNumber;

    Assert!(
        (*classForm).relnatts as c_int - FirstLowInvalidHeapAttributeNumber < num_col_privileges
    );
    curr_att = (FirstLowInvalidHeapAttributeNumber + 1) as AttrNumber;
    while curr_att <= (*classForm).relnatts {
        let attTuple: HeapTuple;
        let isdropped: bool;

        if curr_att == InvalidAttrNumber as AttrNumber {
            curr_att += 1;
            continue;
        }

        /* Views don't have any system columns at all */
        if (*classForm).relkind == RELKIND_VIEW as c_char && curr_att < 0 {
            curr_att += 1;
            continue;
        }

        attTuple = SearchSysCache2(ATTNUM, ObjectIdGetDatum(table_oid), Int16GetDatum(curr_att));
        if !HeapTupleIsValid(attTuple) {
            elog!(
                ERROR,
                "cache lookup failed for attribute %d of relation %u",
                curr_att as c_int,
                table_oid
            );
        }

        isdropped = (*(GETSTRUCT(attTuple) as Form_pg_attribute)).attisdropped;

        ReleaseSysCache(attTuple);

        /* ignore dropped columns */
        if isdropped {
            curr_att += 1;
            continue;
        }

        *col_privileges
            .offset((curr_att as c_int - FirstLowInvalidHeapAttributeNumber) as isize) |=
            this_privileges;
        curr_att += 1;
    }
}

/*
 *	This processes attributes, but expects to be called from
 *	ExecGrant_Relation, not directly from ExecuteGrantStmt.
 */
#[allow(clippy::too_many_arguments)] /* the C's signature */
unsafe fn ExecGrant_Attribute(
    istmt: *mut InternalGrant,
    relOid: Oid,
    relname: *const c_char,
    attnum: AttrNumber,
    ownerId: Oid,
    mut col_privileges: AclMode,
    attRelation: Relation,
    old_rel_acl: *const Acl,
) {
    pg_func!(ExecGrant_Attribute);
    let attr_tuple: HeapTuple;
    let pg_attribute_tuple: Form_pg_attribute;
    let old_acl: *mut Acl;
    let new_acl: *mut Acl;
    let merged_acl: *mut Acl;
    let aclDatum: Datum;
    /* uninitialized in the C; SysCacheGetAttr() sets it */
    let mut isNull: bool = false;
    /* uninitialized in the C; select_best_grantor() sets them */
    let mut grantorId: Oid = InvalidOid;
    let mut avail_goptions: AclMode = 0;
    let need_update: bool;
    let newtuple: HeapTuple;
    let mut values: [Datum; Natts_pg_attribute as usize] =
        [0 as Datum; Natts_pg_attribute as usize];
    let mut nulls: [bool; Natts_pg_attribute as usize] = [false; Natts_pg_attribute as usize];
    let mut replaces: [bool; Natts_pg_attribute as usize] = [false; Natts_pg_attribute as usize];
    let noldmembers: c_int;
    let nnewmembers: c_int;
    /* uninitialized in the C; aclmembers() sets them */
    let mut oldmembers: *mut Oid = null_mut();
    let mut newmembers: *mut Oid = null_mut();

    attr_tuple = SearchSysCache2(ATTNUM, ObjectIdGetDatum(relOid), Int16GetDatum(attnum));
    if !HeapTupleIsValid(attr_tuple) {
        elog!(
            ERROR,
            "cache lookup failed for attribute %d of relation %u",
            attnum as c_int,
            relOid
        );
    }
    pg_attribute_tuple = GETSTRUCT(attr_tuple) as Form_pg_attribute;

    /*
     * Get working copy of existing ACL. If there's no ACL, substitute the
     * proper default.
     */
    aclDatum = SysCacheGetAttr(
        ATTNUM,
        attr_tuple,
        Anum_pg_attribute_attacl as AttrNumber,
        &raw mut isNull,
    );
    if isNull {
        old_acl = acldefault(OBJECT_COLUMN, ownerId);
        /* There are no old member roles according to the catalogs */
        noldmembers = 0;
        oldmembers = null_mut();
    } else {
        old_acl = DatumGetAclPCopy(aclDatum);
        /* Get the roles mentioned in the existing ACL */
        noldmembers = aclmembers(old_acl, &raw mut oldmembers);
    }

    /*
     * In select_best_grantor we should consider existing table-level ACL bits
     * as well as the per-column ACL.  Build a new ACL that is their
     * concatenation.  (This is a bit cheap and dirty compared to merging them
     * properly with no duplications, but it's all we need here.)
     */
    merged_acl = aclconcat(old_rel_acl, old_acl);

    /* Determine ID to do the grant as, and available grant options */
    select_best_grantor(
        (*istmt).grantor,
        col_privileges,
        merged_acl,
        ownerId,
        &raw mut grantorId,
        &raw mut avail_goptions,
    );

    pfree(merged_acl.cast::<c_void>());

    /*
     * Restrict the privileges to what we can actually grant, and emit the
     * standards-mandated warning and error messages.  Note: we don't track
     * whether the user actually used the ALL PRIVILEGES(columns) syntax for
     * each column; we just approximate it by whether all the possible
     * privileges are specified now.  Since the all_privs flag only determines
     * whether a warning is issued, this seems close enough.
     */
    col_privileges = restrict_and_check_grant(
        (*istmt).is_grant,
        avail_goptions,
        col_privileges == ACL_ALL_RIGHTS_COLUMN as AclMode,
        col_privileges,
        relOid,
        grantorId,
        OBJECT_COLUMN,
        relname,
        attnum,
        NameStr(&raw const (*pg_attribute_tuple).attname),
    );

    /*
     * Generate new ACL.
     */
    new_acl = merge_acl_with_grant(
        old_acl,
        (*istmt).is_grant,
        (*istmt).grant_option,
        (*istmt).behavior,
        (*istmt).grantees,
        col_privileges,
        grantorId,
        ownerId,
    );

    /*
     * We need the members of both old and new ACLs so we can correct the
     * shared dependency information.
     */
    nnewmembers = aclmembers(new_acl, &raw mut newmembers);

    /* finished building new ACL value, now insert it */

    /*
     * If the updated ACL is empty, we can set attacl to null, and maybe even
     * avoid an update of the pg_attribute row.  This is worth testing because
     * we'll come through here multiple times for any relation-level REVOKE,
     * even if there were never any column GRANTs.  Note we are assuming that
     * the "default" ACL state for columns is empty.
     */
    if ACL_NUM(new_acl) > 0 {
        values[(Anum_pg_attribute_attacl - 1) as usize] = PointerGetDatum(new_acl);
        need_update = true;
    } else {
        nulls[(Anum_pg_attribute_attacl - 1) as usize] = true;
        need_update = !isNull;
    }
    replaces[(Anum_pg_attribute_attacl - 1) as usize] = true;

    if need_update {
        newtuple = heap_modify_tuple(
            attr_tuple,
            RelationGetDescr(attRelation),
            values.as_ptr(),
            nulls.as_ptr(),
            replaces.as_ptr(),
        );

        CatalogTupleUpdate(attRelation, &raw const (*newtuple).t_self, newtuple);

        /* Update initial privileges for extensions */
        recordExtensionInitPriv(
            relOid,
            RelationRelationId as Oid,
            attnum as c_int,
            if ACL_NUM(new_acl) > 0 {
                new_acl
            } else {
                null_mut()
            },
        );

        /* Update the shared dependency ACL info */
        updateAclDependencies(
            RelationRelationId as Oid,
            relOid,
            attnum as int32,
            ownerId,
            noldmembers,
            oldmembers,
            nnewmembers,
            newmembers,
        );
    }

    pfree(new_acl.cast::<c_void>());

    ReleaseSysCache(attr_tuple);
}

/*
 *	This processes both sequences and non-sequences.
 */
unsafe fn ExecGrant_Relation(istmt: *mut InternalGrant) {
    pg_func!(ExecGrant_Relation);
    let relation: Relation;
    let attRelation: Relation;
    let mut cell: *mut ListCell;

    relation = table_open(RelationRelationId as Oid, RowExclusiveLock as LOCKMODE);
    attRelation = table_open(AttributeRelationId as Oid, RowExclusiveLock as LOCKMODE);

    foreach!(cell, (*istmt).objects, {
        let relOid: Oid = lfirst_oid(cell);
        let aclDatum: Datum;
        let pg_class_tuple: Form_pg_class;
        /* uninitialized in the C; SysCacheGetAttr() sets it */
        let mut isNull: bool = false;
        let mut this_privileges: AclMode;
        let col_privileges: *mut AclMode;
        let num_col_privileges: c_int;
        let mut have_col_privileges: bool;
        let old_acl: *mut Acl;
        let old_rel_acl: *mut Acl;
        let noldmembers: c_int;
        /* uninitialized in the C; aclmembers() sets it */
        let mut oldmembers: *mut Oid = null_mut();
        let ownerId: Oid;
        let tuple: HeapTuple;
        let mut cell_colprivs: *mut ListCell;

        tuple = SearchSysCacheLocked1(RELOID, ObjectIdGetDatum(relOid));
        if !HeapTupleIsValid(tuple) {
            elog!(ERROR, "cache lookup failed for relation %u", relOid);
        }
        pg_class_tuple = GETSTRUCT(tuple) as Form_pg_class;

        /* Not sensible to grant on an index */
        if (*pg_class_tuple).relkind == RELKIND_INDEX as c_char
            || (*pg_class_tuple).relkind == RELKIND_PARTITIONED_INDEX as c_char
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!(
                    "\"%s\" is an index",
                    NameStr(&raw const (*pg_class_tuple).relname)
                )
            );
        }

        /* Composite types aren't tables either */
        if (*pg_class_tuple).relkind == RELKIND_COMPOSITE_TYPE as c_char {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!(
                    "\"%s\" is a composite type",
                    NameStr(&raw const (*pg_class_tuple).relname)
                )
            );
        }

        /* Used GRANT SEQUENCE on a non-sequence? */
        if (*istmt).objtype == OBJECT_SEQUENCE
            && (*pg_class_tuple).relkind != RELKIND_SEQUENCE as c_char
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!(
                    "\"%s\" is not a sequence",
                    NameStr(&raw const (*pg_class_tuple).relname)
                )
            );
        }

        /* Adjust the default permissions based on object type */
        if (*istmt).all_privs && (*istmt).privileges == ACL_NO_RIGHTS as AclMode {
            if (*pg_class_tuple).relkind == RELKIND_SEQUENCE as c_char {
                this_privileges = ACL_ALL_RIGHTS_SEQUENCE as AclMode;
            } else {
                this_privileges = ACL_ALL_RIGHTS_RELATION as AclMode;
            }
        } else {
            this_privileges = (*istmt).privileges;
        }

        /*
         * The GRANT TABLE syntax can be used for sequences and non-sequences,
         * so we have to look at the relkind to determine the supported
         * permissions.  The OR of table and sequence permissions were already
         * checked.
         */
        if (*istmt).objtype == OBJECT_TABLE {
            if (*pg_class_tuple).relkind == RELKIND_SEQUENCE as c_char {
                /*
                 * For backward compatibility, just throw a warning for
                 * invalid sequence permissions when using the non-sequence
                 * GRANT syntax.
                 */
                if (this_privileges & !(ACL_ALL_RIGHTS_SEQUENCE as AclMode)) != 0 {
                    /*
                     * Mention the object name because the user needs to know
                     * which operations succeeded.  This is required because
                     * WARNING allows the command to continue.
                     */
                    ereport!(
                        WARNING,
                        errcode(ERRCODE_INVALID_GRANT_OPERATION),
                        errmsg!(
                            "sequence \"%s\" only supports USAGE, SELECT, and UPDATE privileges",
                            NameStr(&raw const (*pg_class_tuple).relname)
                        )
                    );
                    this_privileges &= ACL_ALL_RIGHTS_SEQUENCE as AclMode;
                }
            } else {
                if (this_privileges & !(ACL_ALL_RIGHTS_RELATION as AclMode)) != 0 {
                    /*
                     * USAGE is the only permission supported by sequences but
                     * not by non-sequences.  Don't mention the object name
                     * because we didn't in the combined TABLE | SEQUENCE
                     * check.
                     */
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_GRANT_OPERATION),
                        errmsg!("invalid privilege type %s for table", c"USAGE".as_ptr())
                    );
                }
            }
        }

        /*
         * Set up array in which we'll accumulate any column privilege bits
         * that need modification.  The array is indexed such that entry [0]
         * corresponds to FirstLowInvalidHeapAttributeNumber.
         */
        num_col_privileges =
            (*pg_class_tuple).relnatts as c_int - FirstLowInvalidHeapAttributeNumber + 1;
        col_privileges = palloc0((num_col_privileges as Size).wrapping_mul(size_of::<AclMode>()))
            as *mut AclMode;
        have_col_privileges = false;

        /*
         * If we are revoking relation privileges that are also column
         * privileges, we must implicitly revoke them from each column too,
         * per SQL spec.  (We don't need to implicitly add column privileges
         * during GRANT because the permissions-checking code always checks
         * both relation and per-column privileges.)
         */
        if !(*istmt).is_grant && (this_privileges & ACL_ALL_RIGHTS_COLUMN as AclMode) != 0 {
            expand_all_col_privileges(
                relOid,
                pg_class_tuple,
                this_privileges & ACL_ALL_RIGHTS_COLUMN as AclMode,
                col_privileges,
                num_col_privileges,
            );
            have_col_privileges = true;
        }

        /*
         * Get owner ID and working copy of existing ACL. If there's no ACL,
         * substitute the proper default.
         */
        ownerId = (*pg_class_tuple).relowner;
        aclDatum = SysCacheGetAttr(
            RELOID,
            tuple,
            Anum_pg_class_relacl as AttrNumber,
            &raw mut isNull,
        );
        if isNull {
            match (*pg_class_tuple).relkind {
                k if k == RELKIND_SEQUENCE as c_char => {
                    old_acl = acldefault(OBJECT_SEQUENCE, ownerId);
                }
                _ => {
                    old_acl = acldefault(OBJECT_TABLE, ownerId);
                }
            }
            /* There are no old member roles according to the catalogs */
            noldmembers = 0;
            oldmembers = null_mut();
        } else {
            old_acl = DatumGetAclPCopy(aclDatum);
            /* Get the roles mentioned in the existing ACL */
            noldmembers = aclmembers(old_acl, &raw mut oldmembers);
        }

        /* Need an extra copy of original rel ACL for column handling */
        old_rel_acl = aclcopy(old_acl);

        /*
         * Handle relation-level privileges, if any were specified
         */
        if this_privileges != ACL_NO_RIGHTS as AclMode {
            /* uninitialized in the C; select_best_grantor() sets them */
            let mut avail_goptions: AclMode = 0;
            let new_acl: *mut Acl;
            let mut grantorId: Oid = InvalidOid;
            let newtuple: HeapTuple;
            let mut values: [Datum; Natts_pg_class as usize] =
                [0 as Datum; Natts_pg_class as usize];
            let nulls: [bool; Natts_pg_class as usize] = [false; Natts_pg_class as usize];
            let mut replaces: [bool; Natts_pg_class as usize] = [false; Natts_pg_class as usize];
            let nnewmembers: c_int;
            /* uninitialized in the C; aclmembers() sets it */
            let mut newmembers: *mut Oid = null_mut();
            let objtype: ObjectType;

            /* Determine ID to do the grant as, and available grant options */
            select_best_grantor(
                (*istmt).grantor,
                this_privileges,
                old_acl,
                ownerId,
                &raw mut grantorId,
                &raw mut avail_goptions,
            );

            match (*pg_class_tuple).relkind {
                k if k == RELKIND_SEQUENCE as c_char => {
                    objtype = OBJECT_SEQUENCE;
                }
                _ => {
                    objtype = OBJECT_TABLE;
                }
            }

            /*
             * Restrict the privileges to what we can actually grant, and emit
             * the standards-mandated warning and error messages.
             */
            this_privileges = restrict_and_check_grant(
                (*istmt).is_grant,
                avail_goptions,
                (*istmt).all_privs,
                this_privileges,
                relOid,
                grantorId,
                objtype,
                NameStr(&raw const (*pg_class_tuple).relname),
                0,
                core::ptr::null(),
            );

            /*
             * Generate new ACL.
             */
            new_acl = merge_acl_with_grant(
                old_acl,
                (*istmt).is_grant,
                (*istmt).grant_option,
                (*istmt).behavior,
                (*istmt).grantees,
                this_privileges,
                grantorId,
                ownerId,
            );

            /*
             * We need the members of both old and new ACLs so we can correct
             * the shared dependency information.
             */
            nnewmembers = aclmembers(new_acl, &raw mut newmembers);

            /* finished building new ACL value, now insert it */
            replaces[(Anum_pg_class_relacl - 1) as usize] = true;
            values[(Anum_pg_class_relacl - 1) as usize] = PointerGetDatum(new_acl);

            newtuple = heap_modify_tuple(
                tuple,
                RelationGetDescr(relation),
                values.as_ptr(),
                nulls.as_ptr(),
                replaces.as_ptr(),
            );

            CatalogTupleUpdate(relation, &raw const (*newtuple).t_self, newtuple);
            UnlockTuple(
                relation,
                &raw const (*tuple).t_self,
                InplaceUpdateTupleLock as LOCKMODE,
            );

            /* Update initial privileges for extensions */
            recordExtensionInitPriv(relOid, RelationRelationId as Oid, 0, new_acl);

            /* Update the shared dependency ACL info */
            updateAclDependencies(
                RelationRelationId as Oid,
                relOid,
                0,
                ownerId,
                noldmembers,
                oldmembers,
                nnewmembers,
                newmembers,
            );

            pfree(new_acl.cast::<c_void>());
        } else {
            UnlockTuple(
                relation,
                &raw const (*tuple).t_self,
                InplaceUpdateTupleLock as LOCKMODE,
            );
        }

        /*
         * Handle column-level privileges, if any were specified or implied.
         * We first expand the user-specified column privileges into the
         * array, and then iterate over all nonempty array entries.
         */
        foreach!(cell_colprivs, (*istmt).col_privs, {
            let col_privs: *mut AccessPriv = *lfirst(cell_colprivs) as *mut AccessPriv;

            if (*col_privs).priv_name.is_null() {
                this_privileges = ACL_ALL_RIGHTS_COLUMN as AclMode;
            } else {
                this_privileges = string_to_privilege((*col_privs).priv_name);
            }

            if (this_privileges & !(ACL_ALL_RIGHTS_COLUMN as AclMode)) != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_GRANT_OPERATION),
                    errmsg!(
                        "invalid privilege type %s for column",
                        privilege_to_string(this_privileges)
                    )
                );
            }

            if (*pg_class_tuple).relkind == RELKIND_SEQUENCE as c_char
                && (this_privileges & !(ACL_SELECT as AclMode)) != 0
            {
                /*
                 * The only column privilege allowed on sequences is SELECT.
                 * This is a warning not error because we do it that way for
                 * relation-level privileges.
                 */
                ereport!(
                    WARNING,
                    errcode(ERRCODE_INVALID_GRANT_OPERATION),
                    errmsg!(
                        "sequence \"%s\" only supports SELECT column privileges",
                        NameStr(&raw const (*pg_class_tuple).relname)
                    )
                );

                this_privileges &= ACL_SELECT as AclMode;
            }

            expand_col_privileges(
                (*col_privs).cols,
                relOid,
                this_privileges,
                col_privileges,
                num_col_privileges,
            );
            have_col_privileges = true;
        });

        if have_col_privileges {
            let mut i: AttrNumber;

            i = 0;
            while (i as c_int) < num_col_privileges {
                if *col_privileges.offset(i as isize) == ACL_NO_RIGHTS as AclMode {
                    i += 1;
                    continue;
                }
                ExecGrant_Attribute(
                    istmt,
                    relOid,
                    NameStr(&raw const (*pg_class_tuple).relname),
                    (i as c_int + FirstLowInvalidHeapAttributeNumber) as AttrNumber,
                    ownerId,
                    *col_privileges.offset(i as isize),
                    attRelation,
                    old_rel_acl,
                );
                i += 1;
            }
        }

        pfree(old_rel_acl.cast::<c_void>());
        pfree(col_privileges.cast::<c_void>());

        ReleaseSysCache(tuple);

        /* prevent error when processing duplicate objects */
        CommandCounterIncrement();
    });

    table_close(attRelation, RowExclusiveLock as LOCKMODE);
    table_close(relation, RowExclusiveLock as LOCKMODE);
}

unsafe fn ExecGrant_common(
    istmt: *mut InternalGrant,
    classid: Oid,
    default_privs: AclMode,
    object_check: ObjectCheckFn,
) {
    pg_func!(ExecGrant_common);
    let cacheid: SysCacheIdentifier;
    let relation: Relation;
    let mut cell: *mut ListCell;

    if (*istmt).all_privs && (*istmt).privileges == ACL_NO_RIGHTS as AclMode {
        (*istmt).privileges = default_privs;
    }

    cacheid = get_object_catcache_oid(classid);

    relation = table_open(classid, RowExclusiveLock as LOCKMODE);

    foreach!(cell, (*istmt).objects, {
        let objectid: Oid = lfirst_oid(cell);
        let aclDatum: Datum;
        let nameDatum: Datum;
        /* uninitialized in the C; SysCacheGetAttr() sets it */
        let mut isNull: bool = false;
        /* uninitialized in the C; select_best_grantor() sets them */
        let mut avail_goptions: AclMode = 0;
        let this_privileges: AclMode;
        let old_acl: *mut Acl;
        let new_acl: *mut Acl;
        let mut grantorId: Oid = InvalidOid;
        let ownerId: Oid;
        let tuple: HeapTuple;
        let newtuple: HeapTuple;
        let values: *mut Datum =
            palloc0_array::<Datum>((*RelationGetDescr(relation)).natts as Size);
        let nulls: *mut bool = palloc0_array::<bool>((*RelationGetDescr(relation)).natts as Size);
        let replaces: *mut bool =
            palloc0_array::<bool>((*RelationGetDescr(relation)).natts as Size);
        let noldmembers: c_int;
        let nnewmembers: c_int;
        /* uninitialized in the C; aclmembers() sets them */
        let mut oldmembers: *mut Oid = null_mut();
        let mut newmembers: *mut Oid = null_mut();

        tuple = SearchSysCacheLocked1(cacheid, ObjectIdGetDatum(objectid));
        if !HeapTupleIsValid(tuple) {
            elog!(
                ERROR,
                "cache lookup failed for %s %u",
                get_object_class_descr(classid),
                objectid
            );
        }

        /*
         * Additional object-type-specific checks
         */
        if object_check.is_some() {
            object_check.unwrap_unchecked()(istmt, tuple);
        }

        /*
         * Get owner ID and working copy of existing ACL. If there's no ACL,
         * substitute the proper default.
         */
        ownerId = DatumGetObjectId(SysCacheGetAttrNotNull(
            cacheid,
            tuple,
            get_object_attnum_owner(classid),
        ));
        aclDatum = SysCacheGetAttr(
            cacheid,
            tuple,
            get_object_attnum_acl(classid),
            &raw mut isNull,
        );
        if isNull {
            old_acl = acldefault(get_object_type(classid, objectid), ownerId);
            /* There are no old member roles according to the catalogs */
            noldmembers = 0;
            oldmembers = null_mut();
        } else {
            old_acl = DatumGetAclPCopy(aclDatum);
            /* Get the roles mentioned in the existing ACL */
            noldmembers = aclmembers(old_acl, &raw mut oldmembers);
        }

        /* Determine ID to do the grant as, and available grant options */
        select_best_grantor(
            (*istmt).grantor,
            (*istmt).privileges,
            old_acl,
            ownerId,
            &raw mut grantorId,
            &raw mut avail_goptions,
        );

        nameDatum = SysCacheGetAttrNotNull(cacheid, tuple, get_object_attnum_name(classid));

        /*
         * Restrict the privileges to what we can actually grant, and emit the
         * standards-mandated warning and error messages.
         */
        this_privileges = restrict_and_check_grant(
            (*istmt).is_grant,
            avail_goptions,
            (*istmt).all_privs,
            (*istmt).privileges,
            objectid,
            grantorId,
            get_object_type(classid, objectid),
            NameStr(DatumGetName(nameDatum)),
            0,
            core::ptr::null(),
        );

        /*
         * Generate new ACL.
         */
        new_acl = merge_acl_with_grant(
            old_acl,
            (*istmt).is_grant,
            (*istmt).grant_option,
            (*istmt).behavior,
            (*istmt).grantees,
            this_privileges,
            grantorId,
            ownerId,
        );

        /*
         * We need the members of both old and new ACLs so we can correct the
         * shared dependency information.
         */
        nnewmembers = aclmembers(new_acl, &raw mut newmembers);

        /* finished building new ACL value, now insert it */
        *replaces.offset((get_object_attnum_acl(classid) as c_int - 1) as isize) = true;
        *values.offset((get_object_attnum_acl(classid) as c_int - 1) as isize) =
            PointerGetDatum(new_acl);

        newtuple = heap_modify_tuple(tuple, RelationGetDescr(relation), values, nulls, replaces);

        CatalogTupleUpdate(relation, &raw const (*newtuple).t_self, newtuple);
        UnlockTuple(
            relation,
            &raw const (*tuple).t_self,
            InplaceUpdateTupleLock as LOCKMODE,
        );

        /* Update initial privileges for extensions */
        recordExtensionInitPriv(objectid, classid, 0, new_acl);

        /* Update the shared dependency ACL info */
        updateAclDependencies(
            classid,
            objectid,
            0,
            ownerId,
            noldmembers,
            oldmembers,
            nnewmembers,
            newmembers,
        );

        ReleaseSysCache(tuple);

        pfree(new_acl.cast::<c_void>());

        /* prevent error when processing duplicate objects */
        CommandCounterIncrement();
    });

    table_close(relation, RowExclusiveLock as LOCKMODE);
}

#[allow(unused_variables)] /* istmt is unused, as in the C */
unsafe fn ExecGrant_Language_check(istmt: *mut InternalGrant, tuple: HeapTuple) {
    pg_func!(ExecGrant_Language_check);
    let pg_language_tuple: Form_pg_language;

    pg_language_tuple = GETSTRUCT(tuple) as Form_pg_language;

    if !(*pg_language_tuple).lanpltrusted {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "language \"%s\" is not trusted",
                NameStr(&raw const (*pg_language_tuple).lanname)
            ),
            errdetail!(
                "GRANT and REVOKE are not allowed on untrusted languages, because only superusers can use untrusted languages."
            )
        );
    }
}

unsafe fn ExecGrant_Largeobject(istmt: *mut InternalGrant) {
    pg_func!(ExecGrant_Largeobject);
    let relation: Relation;
    let mut cell: *mut ListCell;

    if (*istmt).all_privs && (*istmt).privileges == ACL_NO_RIGHTS as AclMode {
        (*istmt).privileges = ACL_ALL_RIGHTS_LARGEOBJECT as AclMode;
    }

    relation = table_open(
        LargeObjectMetadataRelationId as Oid,
        RowExclusiveLock as LOCKMODE,
    );

    foreach!(cell, (*istmt).objects, {
        let loid: Oid = lfirst_oid(cell);
        let form_lo_meta: Form_pg_largeobject_metadata;
        /* uninitialized in the C; snprintf() fills it */
        let mut loname: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];
        let aclDatum: Datum;
        /* uninitialized in the C; heap_getattr() sets it */
        let mut isNull: bool = false;
        /* uninitialized in the C; select_best_grantor() sets them */
        let mut avail_goptions: AclMode = 0;
        let this_privileges: AclMode;
        let old_acl: *mut Acl;
        let new_acl: *mut Acl;
        let mut grantorId: Oid = InvalidOid;
        let ownerId: Oid;
        let newtuple: HeapTuple;
        let mut values: [Datum; Natts_pg_largeobject_metadata as usize] =
            [0 as Datum; Natts_pg_largeobject_metadata as usize];
        let nulls: [bool; Natts_pg_largeobject_metadata as usize] =
            [false; Natts_pg_largeobject_metadata as usize];
        let mut replaces: [bool; Natts_pg_largeobject_metadata as usize] =
            [false; Natts_pg_largeobject_metadata as usize];
        let noldmembers: c_int;
        let nnewmembers: c_int;
        /* uninitialized in the C; aclmembers() sets them */
        let mut oldmembers: *mut Oid = null_mut();
        let mut newmembers: *mut Oid = null_mut();
        let mut entry = MaybeUninit::<[ScanKeyData; 1]>::uninit();
        let scan: SysScanDesc;
        let tuple: HeapTuple;

        /* There's no syscache for pg_largeobject_metadata */
        ScanKeyInit(
            entry.as_mut_ptr().cast::<ScanKeyData>(),
            Anum_pg_largeobject_metadata_oid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(loid),
        );

        scan = systable_beginscan(
            relation,
            LargeObjectMetadataOidIndexId as Oid,
            true,
            null_mut(),
            1,
            entry.as_mut_ptr().cast::<ScanKeyData>(),
        );

        tuple = systable_getnext(scan);
        if !HeapTupleIsValid(tuple) {
            elog!(ERROR, "could not find tuple for large object %u", loid);
        }

        form_lo_meta = GETSTRUCT(tuple) as Form_pg_largeobject_metadata;

        /*
         * Get owner ID and working copy of existing ACL. If there's no ACL,
         * substitute the proper default.
         */
        ownerId = (*form_lo_meta).lomowner;
        aclDatum = heap_getattr(
            tuple,
            Anum_pg_largeobject_metadata_lomacl,
            RelationGetDescr(relation),
            &raw mut isNull,
        );
        if isNull {
            old_acl = acldefault(OBJECT_LARGEOBJECT, ownerId);
            /* There are no old member roles according to the catalogs */
            noldmembers = 0;
            oldmembers = null_mut();
        } else {
            old_acl = DatumGetAclPCopy(aclDatum);
            /* Get the roles mentioned in the existing ACL */
            noldmembers = aclmembers(old_acl, &raw mut oldmembers);
        }

        /* Determine ID to do the grant as, and available grant options */
        select_best_grantor(
            (*istmt).grantor,
            (*istmt).privileges,
            old_acl,
            ownerId,
            &raw mut grantorId,
            &raw mut avail_goptions,
        );

        /*
         * Restrict the privileges to what we can actually grant, and emit the
         * standards-mandated warning and error messages.
         */
        snprintf!(
            loname.as_mut_ptr(),
            size_of::<[c_char; NAMEDATALEN as usize]>(),
            "large object %u",
            loid
        );
        this_privileges = restrict_and_check_grant(
            (*istmt).is_grant,
            avail_goptions,
            (*istmt).all_privs,
            (*istmt).privileges,
            loid,
            grantorId,
            OBJECT_LARGEOBJECT,
            loname.as_ptr(),
            0,
            core::ptr::null(),
        );

        /*
         * Generate new ACL.
         */
        new_acl = merge_acl_with_grant(
            old_acl,
            (*istmt).is_grant,
            (*istmt).grant_option,
            (*istmt).behavior,
            (*istmt).grantees,
            this_privileges,
            grantorId,
            ownerId,
        );

        /*
         * We need the members of both old and new ACLs so we can correct the
         * shared dependency information.
         */
        nnewmembers = aclmembers(new_acl, &raw mut newmembers);

        /* finished building new ACL value, now insert it */
        replaces[(Anum_pg_largeobject_metadata_lomacl - 1) as usize] = true;
        values[(Anum_pg_largeobject_metadata_lomacl - 1) as usize] = PointerGetDatum(new_acl);

        newtuple = heap_modify_tuple(
            tuple,
            RelationGetDescr(relation),
            values.as_ptr(),
            nulls.as_ptr(),
            replaces.as_ptr(),
        );

        CatalogTupleUpdate(relation, &raw const (*newtuple).t_self, newtuple);

        /* Update initial privileges for extensions */
        recordExtensionInitPriv(loid, LargeObjectRelationId as Oid, 0, new_acl);

        /* Update the shared dependency ACL info */
        updateAclDependencies(
            LargeObjectRelationId as Oid,
            (*form_lo_meta).oid,
            0,
            ownerId,
            noldmembers,
            oldmembers,
            nnewmembers,
            newmembers,
        );

        systable_endscan(scan);

        pfree(new_acl.cast::<c_void>());

        /* prevent error when processing duplicate objects */
        CommandCounterIncrement();
    });

    table_close(relation, RowExclusiveLock as LOCKMODE);
}

#[allow(unused_variables)] /* istmt is unused, as in the C */
unsafe fn ExecGrant_Type_check(istmt: *mut InternalGrant, tuple: HeapTuple) {
    pg_func!(ExecGrant_Type_check);
    let pg_type_tuple: Form_pg_type;

    pg_type_tuple = GETSTRUCT(tuple) as Form_pg_type;

    /* Disallow GRANT on dependent types */
    if IsTrueArrayType(pg_type_tuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_GRANT_OPERATION),
            errmsg!("cannot set privileges of array types"),
            errhint!("Set the privileges of the element type instead.")
        );
    }
    if (*pg_type_tuple).typtype == TYPTYPE_MULTIRANGE as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_GRANT_OPERATION),
            errmsg!("cannot set privileges of multirange types"),
            errhint!("Set the privileges of the range type instead.")
        );
    }
}

unsafe fn ExecGrant_Parameter(istmt: *mut InternalGrant) {
    pg_func!(ExecGrant_Parameter);
    let relation: Relation;
    let mut cell: *mut ListCell;

    if (*istmt).all_privs && (*istmt).privileges == ACL_NO_RIGHTS as AclMode {
        (*istmt).privileges = ACL_ALL_RIGHTS_PARAMETER_ACL as AclMode;
    }

    relation = table_open(ParameterAclRelationId as Oid, RowExclusiveLock as LOCKMODE);

    foreach!(cell, (*istmt).objects, {
        let parameterId: Oid = lfirst_oid(cell);
        let nameDatum: Datum;
        let parname: *const c_char;
        let aclDatum: Datum;
        /* uninitialized in the C; SysCacheGetAttr() sets it */
        let mut isNull: bool = false;
        /* uninitialized in the C; select_best_grantor() sets them */
        let mut avail_goptions: AclMode = 0;
        let this_privileges: AclMode;
        let old_acl: *mut Acl;
        let new_acl: *mut Acl;
        let mut grantorId: Oid = InvalidOid;
        let ownerId: Oid;
        let tuple: HeapTuple;
        let noldmembers: c_int;
        let nnewmembers: c_int;
        /* uninitialized in the C; aclmembers() sets them */
        let mut oldmembers: *mut Oid = null_mut();
        let mut newmembers: *mut Oid = null_mut();

        tuple = SearchSysCache1(PARAMETERACLOID, ObjectIdGetDatum(parameterId));
        if !HeapTupleIsValid(tuple) {
            elog!(
                ERROR,
                "cache lookup failed for parameter ACL %u",
                parameterId
            );
        }

        /* We'll need the GUC's name */
        nameDatum = SysCacheGetAttrNotNull(
            PARAMETERACLOID,
            tuple,
            Anum_pg_parameter_acl_parname as AttrNumber,
        );
        parname = TextDatumGetCString(nameDatum);

        /* Treat all parameters as belonging to the bootstrap superuser. */
        ownerId = BOOTSTRAP_SUPERUSERID as Oid;

        /*
         * Get working copy of existing ACL. If there's no ACL, substitute the
         * proper default.
         */
        aclDatum = SysCacheGetAttr(
            PARAMETERACLOID,
            tuple,
            Anum_pg_parameter_acl_paracl as AttrNumber,
            &raw mut isNull,
        );

        if isNull {
            old_acl = acldefault((*istmt).objtype, ownerId);
            /* There are no old member roles according to the catalogs */
            noldmembers = 0;
            oldmembers = null_mut();
        } else {
            old_acl = DatumGetAclPCopy(aclDatum);
            /* Get the roles mentioned in the existing ACL */
            noldmembers = aclmembers(old_acl, &raw mut oldmembers);
        }

        /* Determine ID to do the grant as, and available grant options */
        select_best_grantor(
            (*istmt).grantor,
            (*istmt).privileges,
            old_acl,
            ownerId,
            &raw mut grantorId,
            &raw mut avail_goptions,
        );

        /*
         * Restrict the privileges to what we can actually grant, and emit the
         * standards-mandated warning and error messages.
         */
        this_privileges = restrict_and_check_grant(
            (*istmt).is_grant,
            avail_goptions,
            (*istmt).all_privs,
            (*istmt).privileges,
            parameterId,
            grantorId,
            OBJECT_PARAMETER_ACL,
            parname,
            0,
            core::ptr::null(),
        );

        /*
         * Generate new ACL.
         */
        new_acl = merge_acl_with_grant(
            old_acl,
            (*istmt).is_grant,
            (*istmt).grant_option,
            (*istmt).behavior,
            (*istmt).grantees,
            this_privileges,
            grantorId,
            ownerId,
        );

        /*
         * We need the members of both old and new ACLs so we can correct the
         * shared dependency information.
         */
        nnewmembers = aclmembers(new_acl, &raw mut newmembers);

        /*
         * If the new ACL is equal to the default, we don't need the catalog
         * entry any longer.  Delete it rather than updating it, to avoid
         * leaving a degenerate entry.
         */
        if aclequal(new_acl, acldefault((*istmt).objtype, ownerId)) {
            CatalogTupleDelete(relation, &raw const (*tuple).t_self);
        } else {
            /* finished building new ACL value, now insert it */
            let newtuple: HeapTuple;
            let mut values: [Datum; Natts_pg_parameter_acl as usize] =
                [0 as Datum; Natts_pg_parameter_acl as usize];
            let nulls: [bool; Natts_pg_parameter_acl as usize] =
                [false; Natts_pg_parameter_acl as usize];
            let mut replaces: [bool; Natts_pg_parameter_acl as usize] =
                [false; Natts_pg_parameter_acl as usize];

            replaces[(Anum_pg_parameter_acl_paracl - 1) as usize] = true;
            values[(Anum_pg_parameter_acl_paracl - 1) as usize] = PointerGetDatum(new_acl);

            newtuple = heap_modify_tuple(
                tuple,
                RelationGetDescr(relation),
                values.as_ptr(),
                nulls.as_ptr(),
                replaces.as_ptr(),
            );

            CatalogTupleUpdate(relation, &raw const (*newtuple).t_self, newtuple);
        }

        /* Update initial privileges for extensions */
        recordExtensionInitPriv(parameterId, ParameterAclRelationId as Oid, 0, new_acl);

        /* Update the shared dependency ACL info */
        updateAclDependencies(
            ParameterAclRelationId as Oid,
            parameterId,
            0,
            ownerId,
            noldmembers,
            oldmembers,
            nnewmembers,
            newmembers,
        );

        ReleaseSysCache(tuple);
        pfree(new_acl.cast::<c_void>());

        /* prevent error when processing duplicate objects */
        CommandCounterIncrement();
    });

    table_close(relation, RowExclusiveLock as LOCKMODE);
}

unsafe fn string_to_privilege(privname: *const c_char) -> AclMode {
    pg_func!(string_to_privilege);
    if strcmp(privname, c"insert".as_ptr()) == 0 {
        return ACL_INSERT as AclMode;
    }
    if strcmp(privname, c"select".as_ptr()) == 0 {
        return ACL_SELECT as AclMode;
    }
    if strcmp(privname, c"update".as_ptr()) == 0 {
        return ACL_UPDATE as AclMode;
    }
    if strcmp(privname, c"delete".as_ptr()) == 0 {
        return ACL_DELETE as AclMode;
    }
    if strcmp(privname, c"truncate".as_ptr()) == 0 {
        return ACL_TRUNCATE as AclMode;
    }
    if strcmp(privname, c"references".as_ptr()) == 0 {
        return ACL_REFERENCES as AclMode;
    }
    if strcmp(privname, c"trigger".as_ptr()) == 0 {
        return ACL_TRIGGER as AclMode;
    }
    if strcmp(privname, c"execute".as_ptr()) == 0 {
        return ACL_EXECUTE as AclMode;
    }
    if strcmp(privname, c"usage".as_ptr()) == 0 {
        return ACL_USAGE as AclMode;
    }
    if strcmp(privname, c"create".as_ptr()) == 0 {
        return ACL_CREATE as AclMode;
    }
    if strcmp(privname, c"temporary".as_ptr()) == 0 {
        return ACL_CREATE_TEMP as AclMode;
    }
    if strcmp(privname, c"temp".as_ptr()) == 0 {
        return ACL_CREATE_TEMP as AclMode;
    }
    if strcmp(privname, c"connect".as_ptr()) == 0 {
        return ACL_CONNECT as AclMode;
    }
    if strcmp(privname, c"set".as_ptr()) == 0 {
        return ACL_SET as AclMode;
    }
    if strcmp(privname, c"alter system".as_ptr()) == 0 {
        return ACL_ALTER_SYSTEM as AclMode;
    }
    if strcmp(privname, c"maintain".as_ptr()) == 0 {
        return ACL_MAINTAIN as AclMode;
    }
    ereport!(
        ERROR,
        errcode(ERRCODE_SYNTAX_ERROR),
        errmsg!("unrecognized privilege type \"%s\"", privname)
    );
    /* return 0;					appease compiler */
}

unsafe fn privilege_to_string(privilege: AclMode) -> *const c_char {
    pg_func!(privilege_to_string);
    match privilege {
        p if p == ACL_INSERT as AclMode => {
            return c"INSERT".as_ptr();
        }
        p if p == ACL_SELECT as AclMode => {
            return c"SELECT".as_ptr();
        }
        p if p == ACL_UPDATE as AclMode => {
            return c"UPDATE".as_ptr();
        }
        p if p == ACL_DELETE as AclMode => {
            return c"DELETE".as_ptr();
        }
        p if p == ACL_TRUNCATE as AclMode => {
            return c"TRUNCATE".as_ptr();
        }
        p if p == ACL_REFERENCES as AclMode => {
            return c"REFERENCES".as_ptr();
        }
        p if p == ACL_TRIGGER as AclMode => {
            return c"TRIGGER".as_ptr();
        }
        p if p == ACL_EXECUTE as AclMode => {
            return c"EXECUTE".as_ptr();
        }
        p if p == ACL_USAGE as AclMode => {
            return c"USAGE".as_ptr();
        }
        p if p == ACL_CREATE as AclMode => {
            return c"CREATE".as_ptr();
        }
        p if p == ACL_CREATE_TEMP as AclMode => {
            return c"TEMP".as_ptr();
        }
        p if p == ACL_CONNECT as AclMode => {
            return c"CONNECT".as_ptr();
        }
        p if p == ACL_SET as AclMode => {
            return c"SET".as_ptr();
        }
        p if p == ACL_ALTER_SYSTEM as AclMode => {
            return c"ALTER SYSTEM".as_ptr();
        }
        p if p == ACL_MAINTAIN as AclMode => {
            return c"MAINTAIN".as_ptr();
        }
        _ => {
            elog!(ERROR, "unrecognized privilege: %d", privilege as c_int);
        }
    }
    /* return NULL;				appease compiler */
}

/*
 * Standardized reporting of aclcheck permissions failures.
 *
 * Note: we do not double-quote the %s's below, because many callers
 * supply strings that might be already quoted.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aclcheck_error(
    aclerr: AclResult,
    objtype: ObjectType,
    objectname: *const c_char,
) {
    pg_func!(aclcheck_error);
    match aclerr {
        ACLCHECK_OK => { /* no error, so return to caller */ }
        ACLCHECK_NO_PRIV => {
            let mut msg: *const c_char = c"???".as_ptr();

            match objtype {
                OBJECT_AGGREGATE => {
                    msg = c"permission denied for aggregate %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_COLLATION => {
                    msg = c"permission denied for collation %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_COLUMN => {
                    msg = c"permission denied for column %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_CONVERSION => {
                    msg = c"permission denied for conversion %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_DATABASE => {
                    msg = c"permission denied for database %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_DOMAIN => {
                    msg = c"permission denied for domain %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_EVENT_TRIGGER => {
                    msg = c"permission denied for event trigger %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_EXTENSION => {
                    msg = c"permission denied for extension %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_FDW => {
                    msg = c"permission denied for foreign-data wrapper %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_FOREIGN_SERVER => {
                    msg = c"permission denied for foreign server %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_FOREIGN_TABLE => {
                    msg = c"permission denied for foreign table %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_FUNCTION => {
                    msg = c"permission denied for function %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_INDEX => {
                    msg = c"permission denied for index %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_LANGUAGE => {
                    msg = c"permission denied for language %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_LARGEOBJECT => {
                    msg = c"permission denied for large object %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_MATVIEW => {
                    msg = c"permission denied for materialized view %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_OPCLASS => {
                    msg = c"permission denied for operator class %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_OPERATOR => {
                    msg = c"permission denied for operator %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_OPFAMILY => {
                    msg = c"permission denied for operator family %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_PARAMETER_ACL => {
                    msg = c"permission denied for parameter %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_POLICY => {
                    msg = c"permission denied for policy %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_PROCEDURE => {
                    msg = c"permission denied for procedure %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_PUBLICATION => {
                    msg = c"permission denied for publication %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_ROUTINE => {
                    msg = c"permission denied for routine %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_SCHEMA => {
                    msg = c"permission denied for schema %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_SEQUENCE => {
                    msg = c"permission denied for sequence %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_STATISTIC_EXT => {
                    msg = c"permission denied for statistics object %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_SUBSCRIPTION => {
                    msg = c"permission denied for subscription %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_TABLE => {
                    msg = c"permission denied for table %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_TABLESPACE => {
                    msg = c"permission denied for tablespace %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_TSCONFIGURATION => {
                    msg = c"permission denied for text search configuration %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_TSDICTIONARY => {
                    msg = c"permission denied for text search dictionary %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_TYPE => {
                    msg = c"permission denied for type %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_VIEW => {
                    msg = c"permission denied for view %s".as_ptr(); /* gettext_noop */
                }
                /* these currently aren't used */
                OBJECT_ACCESS_METHOD
                | OBJECT_AMOP
                | OBJECT_AMPROC
                | OBJECT_ATTRIBUTE
                | OBJECT_CAST
                | OBJECT_DEFAULT
                | OBJECT_DEFACL
                | OBJECT_DOMCONSTRAINT
                | OBJECT_PUBLICATION_EXCLUDED_REL
                | OBJECT_PUBLICATION_NAMESPACE
                | OBJECT_PUBLICATION_REL
                | OBJECT_ROLE
                | OBJECT_RULE
                | OBJECT_TABCONSTRAINT
                | OBJECT_TRANSFORM
                | OBJECT_TRIGGER
                | OBJECT_TSPARSER
                | OBJECT_TSTEMPLATE
                | OBJECT_USER_MAPPING => {
                    elog!(ERROR, "unsupported object type: %d", objtype as c_int);
                }
                /* the C's switch has no default: msg stays "???" */
                _ => {}
            }

            /*
             * the format is one of the table's above, with one %s, or "???"
             * with none (an ObjectType outside the enum; the extra argument is
             * ignored, as in the C)
             */
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg(msg, objectname)
            );
        }
        ACLCHECK_NOT_OWNER => {
            let mut msg: *const c_char = c"???".as_ptr();

            match objtype {
                OBJECT_AGGREGATE => {
                    msg = c"must be owner of aggregate %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_COLLATION => {
                    msg = c"must be owner of collation %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_CONVERSION => {
                    msg = c"must be owner of conversion %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_DATABASE => {
                    msg = c"must be owner of database %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_DOMAIN => {
                    msg = c"must be owner of domain %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_EVENT_TRIGGER => {
                    msg = c"must be owner of event trigger %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_EXTENSION => {
                    msg = c"must be owner of extension %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_FDW => {
                    msg = c"must be owner of foreign-data wrapper %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_FOREIGN_SERVER => {
                    msg = c"must be owner of foreign server %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_FOREIGN_TABLE => {
                    msg = c"must be owner of foreign table %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_FUNCTION => {
                    msg = c"must be owner of function %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_INDEX => {
                    msg = c"must be owner of index %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_LANGUAGE => {
                    msg = c"must be owner of language %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_LARGEOBJECT => {
                    msg = c"must be owner of large object %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_MATVIEW => {
                    msg = c"must be owner of materialized view %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_OPCLASS => {
                    msg = c"must be owner of operator class %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_OPERATOR => {
                    msg = c"must be owner of operator %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_OPFAMILY => {
                    msg = c"must be owner of operator family %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_PROCEDURE => {
                    msg = c"must be owner of procedure %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_PUBLICATION => {
                    msg = c"must be owner of publication %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_ROUTINE => {
                    msg = c"must be owner of routine %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_SEQUENCE => {
                    msg = c"must be owner of sequence %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_SUBSCRIPTION => {
                    msg = c"must be owner of subscription %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_TABLE => {
                    msg = c"must be owner of table %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_TYPE => {
                    msg = c"must be owner of type %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_VIEW => {
                    msg = c"must be owner of view %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_SCHEMA => {
                    msg = c"must be owner of schema %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_STATISTIC_EXT => {
                    msg = c"must be owner of statistics object %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_TABLESPACE => {
                    msg = c"must be owner of tablespace %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_TSCONFIGURATION => {
                    msg = c"must be owner of text search configuration %s".as_ptr(); /* gettext_noop */
                }
                OBJECT_TSDICTIONARY => {
                    msg = c"must be owner of text search dictionary %s".as_ptr(); /* gettext_noop */
                }

                /*
                 * Special cases: For these, the error message talks
                 * about "relation", because that's where the
                 * ownership is attached.  See also
                 * check_object_ownership().
                 */
                OBJECT_COLUMN | OBJECT_POLICY | OBJECT_RULE | OBJECT_TABCONSTRAINT
                | OBJECT_TRIGGER => {
                    msg = c"must be owner of relation %s".as_ptr(); /* gettext_noop */
                }
                /* these currently aren't used */
                OBJECT_ACCESS_METHOD
                | OBJECT_AMOP
                | OBJECT_AMPROC
                | OBJECT_ATTRIBUTE
                | OBJECT_CAST
                | OBJECT_DEFAULT
                | OBJECT_DEFACL
                | OBJECT_DOMCONSTRAINT
                | OBJECT_PARAMETER_ACL
                | OBJECT_PUBLICATION_EXCLUDED_REL
                | OBJECT_PUBLICATION_NAMESPACE
                | OBJECT_PUBLICATION_REL
                | OBJECT_ROLE
                | OBJECT_TRANSFORM
                | OBJECT_TSPARSER
                | OBJECT_TSTEMPLATE
                | OBJECT_USER_MAPPING => {
                    elog!(ERROR, "unsupported object type: %d", objtype as c_int);
                }
                /* the C's switch has no default: msg stays "???" */
                _ => {}
            }

            /*
             * the format is one of the table's above, with one %s, or "???"
             * with none (an ObjectType outside the enum; the extra argument is
             * ignored, as in the C)
             */
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg(msg, objectname)
            );
        }
        _ => {
            elog!(ERROR, "unrecognized AclResult: %d", aclerr as c_int);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aclcheck_error_col(
    aclerr: AclResult,
    objtype: ObjectType,
    objectname: *const c_char,
    colname: *const c_char,
) {
    pg_func!(aclcheck_error_col);
    match aclerr {
        ACLCHECK_OK => { /* no error, so return to caller */ }
        ACLCHECK_NO_PRIV => {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!(
                    "permission denied for column \"%s\" of relation \"%s\"",
                    colname,
                    objectname
                )
            );
        }
        ACLCHECK_NOT_OWNER => {
            /* relation msg is OK since columns don't have separate owners */
            aclcheck_error(aclerr, objtype, objectname);
        }
        _ => {
            elog!(ERROR, "unrecognized AclResult: %d", aclerr as c_int);
        }
    }
}

/*
 * Special common handling for types: use element type instead of array type,
 * and format nicely
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aclcheck_error_type(aclerr: AclResult, typeOid: Oid) {
    let element_type: Oid = get_element_type(typeOid);

    aclcheck_error(
        aclerr,
        OBJECT_TYPE,
        format_type_be(if element_type != 0 {
            element_type
        } else {
            typeOid
        }),
    );
}

/*
 * Relay for the various pg_*_mask routines depending on object kind
 */
unsafe fn pg_aclmask(
    objtype: ObjectType,
    object_oid: Oid,
    attnum: AttrNumber,
    roleid: Oid,
    mask: AclMode,
    how: AclMaskHow,
) -> AclMode {
    pg_func!(pg_aclmask);
    match objtype {
        OBJECT_COLUMN => {
            return pg_class_aclmask(object_oid, roleid, mask, how)
                | pg_attribute_aclmask(object_oid, attnum, roleid, mask, how);
        }
        OBJECT_TABLE | OBJECT_SEQUENCE => {
            return pg_class_aclmask(object_oid, roleid, mask, how);
        }
        OBJECT_DATABASE => {
            return object_aclmask(DatabaseRelationId as Oid, object_oid, roleid, mask, how);
        }
        OBJECT_FUNCTION => {
            return object_aclmask(ProcedureRelationId as Oid, object_oid, roleid, mask, how);
        }
        OBJECT_LANGUAGE => {
            return object_aclmask(LanguageRelationId as Oid, object_oid, roleid, mask, how);
        }
        OBJECT_LARGEOBJECT => {
            return pg_largeobject_aclmask_snapshot(object_oid, roleid, mask, how, null_mut());
        }
        OBJECT_PARAMETER_ACL => {
            return pg_parameter_acl_aclmask(object_oid, roleid, mask, how);
        }
        OBJECT_SCHEMA => {
            return object_aclmask(NamespaceRelationId as Oid, object_oid, roleid, mask, how);
        }
        OBJECT_STATISTIC_EXT => {
            elog!(
                ERROR,
                "grantable rights not supported for statistics objects"
            );
            /* not reached, but keep compiler quiet */
            /* return ACL_NO_RIGHTS; */
        }
        OBJECT_TABLESPACE => {
            return object_aclmask(TableSpaceRelationId as Oid, object_oid, roleid, mask, how);
        }
        OBJECT_FDW => {
            return object_aclmask(
                ForeignDataWrapperRelationId as Oid,
                object_oid,
                roleid,
                mask,
                how,
            );
        }
        OBJECT_FOREIGN_SERVER => {
            return object_aclmask(
                ForeignServerRelationId as Oid,
                object_oid,
                roleid,
                mask,
                how,
            );
        }
        OBJECT_EVENT_TRIGGER => {
            elog!(ERROR, "grantable rights not supported for event triggers");
            /* not reached, but keep compiler quiet */
            /* return ACL_NO_RIGHTS; */
        }
        OBJECT_TYPE => {
            return object_aclmask(TypeRelationId as Oid, object_oid, roleid, mask, how);
        }
        _ => {
            elog!(ERROR, "unrecognized object type: %d", objtype as c_int);
            /* not reached, but keep compiler quiet */
            /* return ACL_NO_RIGHTS; */
        }
    }
}

/*
 * ****************************************************************
 * Exported routines for examining a user's privileges for various objects
 *
 * See aclmask() for a description of the common API for these functions.
 * ****************************************************************
 */

/*
 * Generic routine for examining a user's privileges for an object
 */
unsafe fn object_aclmask(
    classid: Oid,
    objectid: Oid,
    roleid: Oid,
    mask: AclMode,
    how: AclMaskHow,
) -> AclMode {
    object_aclmask_ext(classid, objectid, roleid, mask, how, null_mut())
}

/*
 * Generic routine for examining a user's privileges for an object,
 * with is_missing
 */
unsafe fn object_aclmask_ext(
    classid: Oid,
    objectid: Oid,
    roleid: Oid,
    mask: AclMode,
    how: AclMaskHow,
    is_missing: *mut bool,
) -> AclMode {
    pg_func!(object_aclmask_ext);
    let cacheid: SysCacheIdentifier;
    let result: AclMode;
    let tuple: HeapTuple;
    let mut aclDatum: Datum;
    /* uninitialized in the C; SysCacheGetAttr() sets it */
    let mut isNull: bool = false;
    let acl: *mut Acl;
    let ownerId: Oid;

    /* Special cases */
    match classid {
        c if c == NamespaceRelationId as Oid => {
            return pg_namespace_aclmask_ext(objectid, roleid, mask, how, is_missing);
        }
        c if c == TypeRelationId as Oid => {
            return pg_type_aclmask_ext(objectid, roleid, mask, how, is_missing);
        }
        _ => {}
    }

    /* Even more special cases */
    Assert!(classid != RelationRelationId as Oid); /* should use pg_class_acl* */
    Assert!(classid != LargeObjectMetadataRelationId as Oid); /* should use
     * pg_largeobject_acl* */

    /* Superusers bypass all permission checking. */
    if superuser_arg(roleid) {
        return mask;
    }

    /*
     * Get the object's ACL from its catalog
     */

    cacheid = get_object_catcache_oid(classid);

    tuple = SearchSysCache1(cacheid, ObjectIdGetDatum(objectid));
    if !HeapTupleIsValid(tuple) {
        if !is_missing.is_null() {
            /* return "no privileges" instead of throwing an error */
            *is_missing = true;
            return 0;
        } else {
            elog!(
                ERROR,
                "cache lookup failed for %s %u",
                get_object_class_descr(classid),
                objectid
            );
        }
    }

    ownerId = DatumGetObjectId(SysCacheGetAttrNotNull(
        cacheid,
        tuple,
        get_object_attnum_owner(classid),
    ));

    aclDatum = SysCacheGetAttr(
        cacheid,
        tuple,
        get_object_attnum_acl(classid),
        &raw mut isNull,
    );
    if isNull {
        /* No ACL, so build default ACL */
        acl = acldefault(get_object_type(classid, objectid), ownerId);
        aclDatum = 0 as Datum;
    } else {
        /* detoast ACL if necessary */
        acl = DatumGetAclP(aclDatum);
    }

    result = aclmask(acl, roleid, ownerId, mask, how);

    /* if we have a detoasted copy, free it */
    if !acl.is_null() && acl.cast::<c_void>() != DatumGetPointer(aclDatum) {
        pfree(acl.cast::<c_void>());
    }

    ReleaseSysCache(tuple);

    result
}

/*
 * Routine for examining a user's privileges for a column
 *
 * Note: this considers only privileges granted specifically on the column.
 * It is caller's responsibility to take relation-level privileges into account
 * as appropriate.  (For the same reason, we have no special case for
 * superuser-ness here.)
 */
unsafe fn pg_attribute_aclmask(
    table_oid: Oid,
    attnum: AttrNumber,
    roleid: Oid,
    mask: AclMode,
    how: AclMaskHow,
) -> AclMode {
    pg_attribute_aclmask_ext(table_oid, attnum, roleid, mask, how, null_mut())
}

/*
 * Routine for examining a user's privileges for a column, with is_missing
 */
unsafe fn pg_attribute_aclmask_ext(
    table_oid: Oid,
    attnum: AttrNumber,
    roleid: Oid,
    mask: AclMode,
    how: AclMaskHow,
    is_missing: *mut bool,
) -> AclMode {
    pg_func!(pg_attribute_aclmask_ext);
    let result: AclMode;
    let classTuple: HeapTuple;
    let attTuple: HeapTuple;
    let classForm: Form_pg_class;
    let attributeForm: Form_pg_attribute;
    let aclDatum: Datum;
    /* uninitialized in the C; SysCacheGetAttr() sets it */
    let mut isNull: bool = false;
    let acl: *mut Acl;
    let ownerId: Oid;

    /*
     * First, get the column's ACL from its pg_attribute entry
     */
    attTuple = SearchSysCache2(ATTNUM, ObjectIdGetDatum(table_oid), Int16GetDatum(attnum));
    if !HeapTupleIsValid(attTuple) {
        if !is_missing.is_null() {
            /* return "no privileges" instead of throwing an error */
            *is_missing = true;
            return 0;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                errmsg!(
                    "attribute %d of relation with OID %u does not exist",
                    attnum as c_int,
                    table_oid
                )
            );
        }
    }

    attributeForm = GETSTRUCT(attTuple) as Form_pg_attribute;

    /* Check dropped columns, too */
    if (*attributeForm).attisdropped {
        if !is_missing.is_null() {
            /* return "no privileges" instead of throwing an error */
            *is_missing = true;
            ReleaseSysCache(attTuple);
            return 0;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                errmsg!(
                    "attribute %d of relation with OID %u does not exist",
                    attnum as c_int,
                    table_oid
                )
            );
        }
    }

    aclDatum = SysCacheGetAttr(
        ATTNUM,
        attTuple,
        Anum_pg_attribute_attacl as AttrNumber,
        &raw mut isNull,
    );

    /*
     * Here we hard-wire knowledge that the default ACL for a column grants no
     * privileges, so that we can fall out quickly in the very common case
     * where attacl is null.
     */
    if isNull {
        ReleaseSysCache(attTuple);
        return 0;
    }

    /*
     * Must get the relation's ownerId from pg_class.  Since we already found
     * a pg_attribute entry, the only likely reason for this to fail is that a
     * concurrent DROP of the relation committed since then (which could only
     * happen if we don't have lock on the relation).  Treat that similarly to
     * not finding the attribute entry.
     */
    classTuple = SearchSysCache1(RELOID, ObjectIdGetDatum(table_oid));
    if !HeapTupleIsValid(classTuple) {
        ReleaseSysCache(attTuple);
        if !is_missing.is_null() {
            /* return "no privileges" instead of throwing an error */
            *is_missing = true;
            return 0;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_TABLE),
                errmsg!("relation with OID %u does not exist", table_oid)
            );
        }
    }
    classForm = GETSTRUCT(classTuple) as Form_pg_class;

    ownerId = (*classForm).relowner;

    ReleaseSysCache(classTuple);

    /* detoast column's ACL if necessary */
    acl = DatumGetAclP(aclDatum);

    result = aclmask(acl, roleid, ownerId, mask, how);

    /* if we have a detoasted copy, free it */
    if !acl.is_null() && acl.cast::<c_void>() != DatumGetPointer(aclDatum) {
        pfree(acl.cast::<c_void>());
    }

    ReleaseSysCache(attTuple);

    result
}

/*
 * Exported routine for examining a user's privileges for a table
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_class_aclmask(
    table_oid: Oid,
    roleid: Oid,
    mask: AclMode,
    how: AclMaskHow,
) -> AclMode {
    pg_class_aclmask_ext(table_oid, roleid, mask, how, null_mut())
}

/*
 * Routine for examining a user's privileges for a table, with is_missing
 */
unsafe fn pg_class_aclmask_ext(
    table_oid: Oid,
    roleid: Oid,
    mut mask: AclMode,
    how: AclMaskHow,
    is_missing: *mut bool,
) -> AclMode {
    pg_func!(pg_class_aclmask_ext);
    let mut result: AclMode;
    let tuple: HeapTuple;
    let classForm: Form_pg_class;
    let mut aclDatum: Datum;
    /* uninitialized in the C; SysCacheGetAttr() sets it */
    let mut isNull: bool = false;
    let acl: *mut Acl;
    let ownerId: Oid;

    /*
     * Must get the relation's tuple from pg_class
     */
    tuple = SearchSysCache1(RELOID, ObjectIdGetDatum(table_oid));
    if !HeapTupleIsValid(tuple) {
        if !is_missing.is_null() {
            /* return "no privileges" instead of throwing an error */
            *is_missing = true;
            return 0;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_TABLE),
                errmsg!("relation with OID %u does not exist", table_oid)
            );
        }
    }

    classForm = GETSTRUCT(tuple) as Form_pg_class;

    /*
     * Deny anyone permission to update a system catalog unless
     * pg_authid.rolsuper is set.
     *
     * As of 7.4 we have some updatable system views; those shouldn't be
     * protected in this way.  Assume the view rules can take care of
     * themselves.  ACL_USAGE is if we ever have system sequences.
     */
    if (mask & (ACL_INSERT | ACL_UPDATE | ACL_DELETE | ACL_TRUNCATE | ACL_USAGE) as AclMode) != 0
        && IsSystemClass(table_oid, classForm)
        && (*classForm).relkind != RELKIND_VIEW as c_char
        && !superuser_arg(roleid)
    {
        /* ~ of the int, sign-extended to AclMode by the &= */
        mask &= (!(ACL_INSERT | ACL_UPDATE | ACL_DELETE | ACL_TRUNCATE | ACL_USAGE)) as AclMode;
    }

    /*
     * Otherwise, superusers bypass all permission-checking.
     */
    if superuser_arg(roleid) {
        ReleaseSysCache(tuple);
        return mask;
    }

    /*
     * Normal case: get the relation's ACL from pg_class
     */
    ownerId = (*classForm).relowner;

    aclDatum = SysCacheGetAttr(
        RELOID,
        tuple,
        Anum_pg_class_relacl as AttrNumber,
        &raw mut isNull,
    );
    if isNull {
        /* No ACL, so build default ACL */
        match (*classForm).relkind {
            k if k == RELKIND_SEQUENCE as c_char => {
                acl = acldefault(OBJECT_SEQUENCE, ownerId);
            }
            _ => {
                acl = acldefault(OBJECT_TABLE, ownerId);
            }
        }
        aclDatum = 0 as Datum;
    } else {
        /* detoast rel's ACL if necessary */
        acl = DatumGetAclP(aclDatum);
    }

    result = aclmask(acl, roleid, ownerId, mask, how);

    /* if we have a detoasted copy, free it */
    if !acl.is_null() && acl.cast::<c_void>() != DatumGetPointer(aclDatum) {
        pfree(acl.cast::<c_void>());
    }

    ReleaseSysCache(tuple);

    /*
     * Check if ACL_SELECT is being checked and, if so, and not set already as
     * part of the result, then check if the user is a member of the
     * pg_read_all_data role, which allows read access to all relations.
     */
    if (mask & ACL_SELECT as AclMode) != 0
        && (result & ACL_SELECT as AclMode) == 0
        && has_privs_of_role(roleid, ROLE_PG_READ_ALL_DATA as Oid)
    {
        result |= ACL_SELECT as AclMode;
    }

    /*
     * Check if ACL_INSERT, ACL_UPDATE, or ACL_DELETE is being checked and, if
     * so, and not set already as part of the result, then check if the user
     * is a member of the pg_write_all_data role, which allows
     * INSERT/UPDATE/DELETE access to all relations (except system catalogs,
     * which requires superuser, see above).
     */
    if (mask & (ACL_INSERT | ACL_UPDATE | ACL_DELETE) as AclMode) != 0
        && (result & (ACL_INSERT | ACL_UPDATE | ACL_DELETE) as AclMode) == 0
        && has_privs_of_role(roleid, ROLE_PG_WRITE_ALL_DATA as Oid)
    {
        result |= mask & (ACL_INSERT | ACL_UPDATE | ACL_DELETE) as AclMode;
    }

    /*
     * Check if ACL_MAINTAIN is being checked and, if so, and not already set
     * as part of the result, then check if the user is a member of the
     * pg_maintain role, which allows VACUUM, ANALYZE, CLUSTER, REPACK,
     * REFRESH MATERIALIZED VIEW, REINDEX, and LOCK TABLE on all relations.
     */
    if (mask & ACL_MAINTAIN as AclMode) != 0
        && (result & ACL_MAINTAIN as AclMode) == 0
        && has_privs_of_role(roleid, ROLE_PG_MAINTAIN as Oid)
    {
        result |= ACL_MAINTAIN as AclMode;
    }

    result
}

/*
 * Routine for examining a user's privileges for a configuration
 * parameter (GUC), identified by GUC name.
 */
unsafe fn pg_parameter_aclmask(
    name: *const c_char,
    roleid: Oid,
    mask: AclMode,
    how: AclMaskHow,
) -> AclMode {
    let result: AclMode;
    let parname: *mut c_char;
    let partext: *mut text;
    let tuple: HeapTuple;

    /* Superusers bypass all permission checking. */
    if superuser_arg(roleid) {
        return mask;
    }

    /* Convert name to the form it should have in pg_parameter_acl... */
    parname = convert_GUC_name_for_parameter_acl(name);
    partext = cstring_to_text(parname);

    /* ... and look it up */
    tuple = SearchSysCache1(PARAMETERACLNAME, PointerGetDatum(partext));

    if !HeapTupleIsValid(tuple) {
        /* If no entry, GUC has no permissions for non-superusers */
        result = ACL_NO_RIGHTS as AclMode;
    } else {
        let mut aclDatum: Datum;
        /* uninitialized in the C; SysCacheGetAttr() sets it */
        let mut isNull: bool = false;
        let acl: *mut Acl;

        aclDatum = SysCacheGetAttr(
            PARAMETERACLNAME,
            tuple,
            Anum_pg_parameter_acl_paracl as AttrNumber,
            &raw mut isNull,
        );
        if isNull {
            /* No ACL, so build default ACL */
            acl = acldefault(OBJECT_PARAMETER_ACL, BOOTSTRAP_SUPERUSERID as Oid);
            aclDatum = 0 as Datum;
        } else {
            /* detoast ACL if necessary */
            acl = DatumGetAclP(aclDatum);
        }

        result = aclmask(acl, roleid, BOOTSTRAP_SUPERUSERID as Oid, mask, how);

        /* if we have a detoasted copy, free it */
        if !acl.is_null() && acl.cast::<c_void>() != DatumGetPointer(aclDatum) {
            pfree(acl.cast::<c_void>());
        }

        ReleaseSysCache(tuple);
    }

    pfree(parname.cast::<c_void>());
    pfree(partext.cast::<c_void>());

    result
}

/*
 * Routine for examining a user's privileges for a configuration
 * parameter (GUC), identified by the OID of its pg_parameter_acl entry.
 */
unsafe fn pg_parameter_acl_aclmask(
    acl_oid: Oid,
    roleid: Oid,
    mask: AclMode,
    how: AclMaskHow,
) -> AclMode {
    pg_func!(pg_parameter_acl_aclmask);
    let result: AclMode;
    let tuple: HeapTuple;
    let mut aclDatum: Datum;
    /* uninitialized in the C; SysCacheGetAttr() sets it */
    let mut isNull: bool = false;
    let acl: *mut Acl;

    /* Superusers bypass all permission checking. */
    if superuser_arg(roleid) {
        return mask;
    }

    /* Get the ACL from pg_parameter_acl */
    tuple = SearchSysCache1(PARAMETERACLOID, ObjectIdGetDatum(acl_oid));
    if !HeapTupleIsValid(tuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("parameter ACL with OID %u does not exist", acl_oid)
        );
    }

    aclDatum = SysCacheGetAttr(
        PARAMETERACLOID,
        tuple,
        Anum_pg_parameter_acl_paracl as AttrNumber,
        &raw mut isNull,
    );
    if isNull {
        /* No ACL, so build default ACL */
        acl = acldefault(OBJECT_PARAMETER_ACL, BOOTSTRAP_SUPERUSERID as Oid);
        aclDatum = 0 as Datum;
    } else {
        /* detoast ACL if necessary */
        acl = DatumGetAclP(aclDatum);
    }

    result = aclmask(acl, roleid, BOOTSTRAP_SUPERUSERID as Oid, mask, how);

    /* if we have a detoasted copy, free it */
    if !acl.is_null() && acl.cast::<c_void>() != DatumGetPointer(aclDatum) {
        pfree(acl.cast::<c_void>());
    }

    ReleaseSysCache(tuple);

    result
}

/*
 * Routine for examining a user's privileges for a largeobject
 *
 * When a large object is opened for reading, it is opened relative to the
 * caller's snapshot, but when it is opened for writing, a current
 * MVCC snapshot will be used.  See doc/src/sgml/lobj.sgml.  This function
 * takes a snapshot argument so that the permissions check can be made
 * relative to the same snapshot that will be used to read the underlying
 * data.  The caller will actually pass NULL for an instantaneous MVCC
 * snapshot, since all we do with the snapshot argument is pass it through
 * to systable_beginscan().
 */
unsafe fn pg_largeobject_aclmask_snapshot(
    lobj_oid: Oid,
    roleid: Oid,
    mask: AclMode,
    how: AclMaskHow,
    snapshot: Snapshot,
) -> AclMode {
    pg_func!(pg_largeobject_aclmask_snapshot);
    let mut result: AclMode;
    let pg_lo_meta: Relation;
    let mut entry = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let scan: SysScanDesc;
    let tuple: HeapTuple;
    let mut aclDatum: Datum;
    /* uninitialized in the C; heap_getattr() sets it */
    let mut isNull: bool = false;
    let acl: *mut Acl;
    let ownerId: Oid;

    /* Superusers bypass all permission checking. */
    if superuser_arg(roleid) {
        return mask;
    }

    /*
     * Get the largeobject's ACL from pg_largeobject_metadata
     */
    pg_lo_meta = table_open(
        LargeObjectMetadataRelationId as Oid,
        AccessShareLock as LOCKMODE,
    );

    ScanKeyInit(
        entry.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_largeobject_metadata_oid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(lobj_oid),
    );

    scan = systable_beginscan(
        pg_lo_meta,
        LargeObjectMetadataOidIndexId as Oid,
        true,
        snapshot,
        1,
        entry.as_mut_ptr().cast::<ScanKeyData>(),
    );

    tuple = systable_getnext(scan);
    if !HeapTupleIsValid(tuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("large object %u does not exist", lobj_oid)
        );
    }

    ownerId = (*(GETSTRUCT(tuple) as Form_pg_largeobject_metadata)).lomowner;

    aclDatum = heap_getattr(
        tuple,
        Anum_pg_largeobject_metadata_lomacl,
        RelationGetDescr(pg_lo_meta),
        &raw mut isNull,
    );

    if isNull {
        /* No ACL, so build default ACL */
        acl = acldefault(OBJECT_LARGEOBJECT, ownerId);
        aclDatum = 0 as Datum;
    } else {
        /* detoast ACL if necessary */
        acl = DatumGetAclP(aclDatum);
    }

    result = aclmask(acl, roleid, ownerId, mask, how);

    /* if we have a detoasted copy, free it */
    if !acl.is_null() && acl.cast::<c_void>() != DatumGetPointer(aclDatum) {
        pfree(acl.cast::<c_void>());
    }

    systable_endscan(scan);

    table_close(pg_lo_meta, AccessShareLock as LOCKMODE);

    /*
     * Check if ACL_SELECT is being checked and, if so, and not set already as
     * part of the result, then check if the user has privileges of the
     * pg_read_all_data role, which allows read access to all large objects.
     */
    if (mask & ACL_SELECT as AclMode) != 0
        && (result & ACL_SELECT as AclMode) == 0
        && has_privs_of_role(roleid, ROLE_PG_READ_ALL_DATA as Oid)
    {
        result |= ACL_SELECT as AclMode;
    }

    /*
     * Check if ACL_UPDATE is being checked and, if so, and not set already as
     * part of the result, then check if the user has privileges of the
     * pg_write_all_data role, which allows write access to all large objects.
     */
    if (mask & ACL_UPDATE as AclMode) != 0
        && (result & ACL_UPDATE as AclMode) == 0
        && has_privs_of_role(roleid, ROLE_PG_WRITE_ALL_DATA as Oid)
    {
        result |= ACL_UPDATE as AclMode;
    }

    result
}

/*
 * Routine for examining a user's privileges for a namespace, with is_missing
 */
unsafe fn pg_namespace_aclmask_ext(
    nsp_oid: Oid,
    roleid: Oid,
    mask: AclMode,
    how: AclMaskHow,
    is_missing: *mut bool,
) -> AclMode {
    pg_func!(pg_namespace_aclmask_ext);
    let mut result: AclMode;
    let tuple: HeapTuple;
    let mut aclDatum: Datum;
    /* uninitialized in the C; SysCacheGetAttr() sets it */
    let mut isNull: bool = false;
    let acl: *mut Acl;
    let ownerId: Oid;

    /* Superusers bypass all permission checking. */
    if superuser_arg(roleid) {
        return mask;
    }

    /*
     * If we have been assigned this namespace as a temp namespace, check to
     * make sure we have CREATE TEMP permission on the database, and if so act
     * as though we have all standard (but not GRANT OPTION) permissions on
     * the namespace.  If we don't have CREATE TEMP, act as though we have
     * only USAGE (and not CREATE) rights.
     *
     * This may seem redundant given the check in InitTempTableNamespace, but
     * it really isn't since current user ID may have changed since then. The
     * upshot of this behavior is that a SECURITY DEFINER function can create
     * temp tables that can then be accessed (if permission is granted) by
     * code in the same session that doesn't have permissions to create temp
     * tables.
     *
     * XXX Would it be safe to ereport a special error message as
     * InitTempTableNamespace does?  Returning zero here means we'll get a
     * generic "permission denied for schema pg_temp_N" message, which is not
     * remarkably user-friendly.
     */
    if isTempNamespace(nsp_oid) {
        if object_aclcheck_ext(
            DatabaseRelationId as Oid,
            MyDatabaseId,
            roleid,
            ACL_CREATE_TEMP as AclMode,
            is_missing,
        ) == ACLCHECK_OK
        {
            return mask & ACL_ALL_RIGHTS_SCHEMA as AclMode;
        } else {
            return mask & ACL_USAGE as AclMode;
        }
    }

    /*
     * Get the schema's ACL from pg_namespace
     */
    tuple = SearchSysCache1(NAMESPACEOID, ObjectIdGetDatum(nsp_oid));
    if !HeapTupleIsValid(tuple) {
        if !is_missing.is_null() {
            /* return "no privileges" instead of throwing an error */
            *is_missing = true;
            return 0;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_SCHEMA),
                errmsg!("schema with OID %u does not exist", nsp_oid)
            );
        }
    }

    ownerId = (*(GETSTRUCT(tuple) as Form_pg_namespace)).nspowner;

    aclDatum = SysCacheGetAttr(
        NAMESPACEOID,
        tuple,
        Anum_pg_namespace_nspacl as AttrNumber,
        &raw mut isNull,
    );
    if isNull {
        /* No ACL, so build default ACL */
        acl = acldefault(OBJECT_SCHEMA, ownerId);
        aclDatum = 0 as Datum;
    } else {
        /* detoast ACL if necessary */
        acl = DatumGetAclP(aclDatum);
    }

    result = aclmask(acl, roleid, ownerId, mask, how);

    /* if we have a detoasted copy, free it */
    if !acl.is_null() && acl.cast::<c_void>() != DatumGetPointer(aclDatum) {
        pfree(acl.cast::<c_void>());
    }

    ReleaseSysCache(tuple);

    /*
     * Check if ACL_USAGE is being checked and, if so, and not set already as
     * part of the result, then check if the user is a member of the
     * pg_read_all_data or pg_write_all_data roles, which allow usage access
     * to all schemas.
     */
    if (mask & ACL_USAGE as AclMode) != 0
        && (result & ACL_USAGE as AclMode) == 0
        && (has_privs_of_role(roleid, ROLE_PG_READ_ALL_DATA as Oid)
            || has_privs_of_role(roleid, ROLE_PG_WRITE_ALL_DATA as Oid))
    {
        result |= ACL_USAGE as AclMode;
    }
    result
}

/*
 * Routine for examining a user's privileges for a type, with is_missing
 */
unsafe fn pg_type_aclmask_ext(
    type_oid: Oid,
    roleid: Oid,
    mask: AclMode,
    how: AclMaskHow,
    is_missing: *mut bool,
) -> AclMode {
    pg_func!(pg_type_aclmask_ext);
    let result: AclMode;
    let mut tuple: HeapTuple;
    let mut typeForm: Form_pg_type;
    let mut aclDatum: Datum;
    /* uninitialized in the C; SysCacheGetAttr() sets it */
    let mut isNull: bool = false;
    let acl: *mut Acl;
    let ownerId: Oid;

    /* Bypass permission checks for superusers */
    if superuser_arg(roleid) {
        return mask;
    }

    /*
     * Must get the type's tuple from pg_type
     */
    tuple = SearchSysCache1(TYPEOID, ObjectIdGetDatum(type_oid));
    if !HeapTupleIsValid(tuple) {
        if !is_missing.is_null() {
            /* return "no privileges" instead of throwing an error */
            *is_missing = true;
            return 0;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!("type with OID %u does not exist", type_oid)
            );
        }
    }
    typeForm = GETSTRUCT(tuple) as Form_pg_type;

    /*
     * "True" array types don't manage permissions of their own; consult the
     * element type instead.
     */
    if IsTrueArrayType(typeForm) {
        let elttype_oid: Oid = (*typeForm).typelem;

        ReleaseSysCache(tuple);

        tuple = SearchSysCache1(TYPEOID, ObjectIdGetDatum(elttype_oid));
        if !HeapTupleIsValid(tuple) {
            if !is_missing.is_null() {
                /* return "no privileges" instead of throwing an error */
                *is_missing = true;
                return 0;
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_OBJECT),
                    errmsg!("type with OID %u does not exist", elttype_oid)
                );
            }
        }
        typeForm = GETSTRUCT(tuple) as Form_pg_type;
    }

    /*
     * Likewise, multirange types don't manage their own permissions; consult
     * the associated range type.  (Note we must do this after the array step
     * to get the right answer for arrays of multiranges.)
     */
    if (*typeForm).typtype == TYPTYPE_MULTIRANGE as c_char {
        let rangetype: Oid = get_multirange_range((*typeForm).oid);

        ReleaseSysCache(tuple);

        tuple = SearchSysCache1(TYPEOID, ObjectIdGetDatum(rangetype));
        if !HeapTupleIsValid(tuple) {
            if !is_missing.is_null() {
                /* return "no privileges" instead of throwing an error */
                *is_missing = true;
                return 0;
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_OBJECT),
                    errmsg!("type with OID %u does not exist", rangetype)
                );
            }
        }
        typeForm = GETSTRUCT(tuple) as Form_pg_type;
    }

    /*
     * Now get the type's owner and ACL from the tuple
     */
    ownerId = (*typeForm).typowner;

    aclDatum = SysCacheGetAttr(
        TYPEOID,
        tuple,
        Anum_pg_type_typacl as AttrNumber,
        &raw mut isNull,
    );
    if isNull {
        /* No ACL, so build default ACL */
        acl = acldefault(OBJECT_TYPE, ownerId);
        aclDatum = 0 as Datum;
    } else {
        /* detoast rel's ACL if necessary */
        acl = DatumGetAclP(aclDatum);
    }

    result = aclmask(acl, roleid, ownerId, mask, how);

    /* if we have a detoasted copy, free it */
    if !acl.is_null() && acl.cast::<c_void>() != DatumGetPointer(aclDatum) {
        pfree(acl.cast::<c_void>());
    }

    ReleaseSysCache(tuple);

    result
}

/*
 * Exported generic routine for checking a user's access privileges to an object
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn object_aclcheck(
    classid: Oid,
    objectid: Oid,
    roleid: Oid,
    mode: AclMode,
) -> AclResult {
    object_aclcheck_ext(classid, objectid, roleid, mode, null_mut())
}

/*
 * Exported generic routine for checking a user's access privileges to an
 * object, with is_missing
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn object_aclcheck_ext(
    classid: Oid,
    objectid: Oid,
    roleid: Oid,
    mode: AclMode,
    is_missing: *mut bool,
) -> AclResult {
    if object_aclmask_ext(classid, objectid, roleid, mode, ACLMASK_ANY, is_missing) != 0 {
        ACLCHECK_OK
    } else {
        ACLCHECK_NO_PRIV
    }
}

/*
 * Exported routine for checking a user's access privileges to a column
 *
 * Returns ACLCHECK_OK if the user has any of the privileges identified by
 * 'mode'; otherwise returns a suitable error code (in practice, always
 * ACLCHECK_NO_PRIV).
 *
 * As with pg_attribute_aclmask, only privileges granted directly on the
 * column are considered here.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_attribute_aclcheck(
    table_oid: Oid,
    attnum: AttrNumber,
    roleid: Oid,
    mode: AclMode,
) -> AclResult {
    pg_attribute_aclcheck_ext(table_oid, attnum, roleid, mode, null_mut())
}

/*
 * Exported routine for checking a user's access privileges to a column,
 * with is_missing
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_attribute_aclcheck_ext(
    table_oid: Oid,
    attnum: AttrNumber,
    roleid: Oid,
    mode: AclMode,
    is_missing: *mut bool,
) -> AclResult {
    if pg_attribute_aclmask_ext(table_oid, attnum, roleid, mode, ACLMASK_ANY, is_missing) != 0 {
        ACLCHECK_OK
    } else {
        ACLCHECK_NO_PRIV
    }
}

/*
 * Exported routine for checking a user's access privileges to any/all columns
 *
 * If 'how' is ACLMASK_ANY, then returns ACLCHECK_OK if user has any of the
 * privileges identified by 'mode' on any non-dropped column in the relation;
 * otherwise returns a suitable error code (in practice, always
 * ACLCHECK_NO_PRIV).
 *
 * If 'how' is ACLMASK_ALL, then returns ACLCHECK_OK if user has any of the
 * privileges identified by 'mode' on each non-dropped column in the relation
 * (and there must be at least one such column); otherwise returns a suitable
 * error code (in practice, always ACLCHECK_NO_PRIV).
 *
 * As with pg_attribute_aclmask, only privileges granted directly on the
 * column(s) are considered here.
 *
 * Note: system columns are not considered here; there are cases where that
 * might be appropriate but there are also cases where it wouldn't.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_attribute_aclcheck_all(
    table_oid: Oid,
    roleid: Oid,
    mode: AclMode,
    how: AclMaskHow,
) -> AclResult {
    pg_attribute_aclcheck_all_ext(table_oid, roleid, mode, how, null_mut())
}

/*
 * Exported routine for checking a user's access privileges to any/all columns,
 * with is_missing
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_attribute_aclcheck_all_ext(
    table_oid: Oid,
    roleid: Oid,
    mode: AclMode,
    how: AclMaskHow,
    is_missing: *mut bool,
) -> AclResult {
    pg_func!(pg_attribute_aclcheck_all_ext);
    let mut result: AclResult;
    let classTuple: HeapTuple;
    let classForm: Form_pg_class;
    let ownerId: Oid;
    let nattrs: AttrNumber;
    let mut curr_att: AttrNumber;

    /*
     * Must fetch pg_class row to get owner ID and number of attributes.
     */
    classTuple = SearchSysCache1(RELOID, ObjectIdGetDatum(table_oid));
    if !HeapTupleIsValid(classTuple) {
        if !is_missing.is_null() {
            /* return "no privileges" instead of throwing an error */
            *is_missing = true;
            return ACLCHECK_NO_PRIV;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_TABLE),
                errmsg!("relation with OID %u does not exist", table_oid)
            );
        }
    }
    classForm = GETSTRUCT(classTuple) as Form_pg_class;

    ownerId = (*classForm).relowner;
    nattrs = (*classForm).relnatts;

    ReleaseSysCache(classTuple);

    /*
     * Initialize result in case there are no non-dropped columns.  We want to
     * report failure in such cases for either value of 'how'.
     */
    result = ACLCHECK_NO_PRIV;

    curr_att = 1;
    while curr_att <= nattrs {
        let attTuple: HeapTuple;
        let aclDatum: Datum;
        /* uninitialized in the C; SysCacheGetAttr() sets it */
        let mut isNull: bool = false;
        let acl: *mut Acl;
        let attmask: AclMode;

        attTuple = SearchSysCache2(ATTNUM, ObjectIdGetDatum(table_oid), Int16GetDatum(curr_att));

        /*
         * Lookup failure probably indicates that the table was just dropped,
         * but we'll treat it the same as a dropped column rather than
         * throwing error.
         */
        if !HeapTupleIsValid(attTuple) {
            curr_att += 1;
            continue;
        }

        /* ignore dropped columns */
        if (*(GETSTRUCT(attTuple) as Form_pg_attribute)).attisdropped {
            ReleaseSysCache(attTuple);
            curr_att += 1;
            continue;
        }

        aclDatum = SysCacheGetAttr(
            ATTNUM,
            attTuple,
            Anum_pg_attribute_attacl as AttrNumber,
            &raw mut isNull,
        );

        /*
         * Here we hard-wire knowledge that the default ACL for a column
         * grants no privileges, so that we can fall out quickly in the very
         * common case where attacl is null.
         */
        if isNull {
            attmask = 0;
        } else {
            /* detoast column's ACL if necessary */
            acl = DatumGetAclP(aclDatum);

            attmask = aclmask(acl, roleid, ownerId, mode, ACLMASK_ANY);

            /* if we have a detoasted copy, free it */
            if acl.cast::<c_void>() != DatumGetPointer(aclDatum) {
                pfree(acl.cast::<c_void>());
            }
        }

        ReleaseSysCache(attTuple);

        if attmask != 0 {
            result = ACLCHECK_OK;
            if how == ACLMASK_ANY {
                break; /* succeed on any success */
            }
        } else {
            result = ACLCHECK_NO_PRIV;
            if how == ACLMASK_ALL {
                break; /* fail on any failure */
            }
        }
        curr_att += 1;
    }

    result
}

/*
 * Exported routine for checking a user's access privileges to a table
 *
 * Returns ACLCHECK_OK if the user has any of the privileges identified by
 * 'mode'; otherwise returns a suitable error code (in practice, always
 * ACLCHECK_NO_PRIV).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_class_aclcheck(
    table_oid: Oid,
    roleid: Oid,
    mode: AclMode,
) -> AclResult {
    pg_class_aclcheck_ext(table_oid, roleid, mode, null_mut())
}

/*
 * Exported routine for checking a user's access privileges to a table,
 * with is_missing
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_class_aclcheck_ext(
    table_oid: Oid,
    roleid: Oid,
    mode: AclMode,
    is_missing: *mut bool,
) -> AclResult {
    if pg_class_aclmask_ext(table_oid, roleid, mode, ACLMASK_ANY, is_missing) != 0 {
        ACLCHECK_OK
    } else {
        ACLCHECK_NO_PRIV
    }
}

/*
 * Exported routine for checking a user's access privileges to a configuration
 * parameter (GUC), identified by GUC name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_parameter_aclcheck(
    name: *const c_char,
    roleid: Oid,
    mode: AclMode,
) -> AclResult {
    if pg_parameter_aclmask(name, roleid, mode, ACLMASK_ANY) != 0 {
        ACLCHECK_OK
    } else {
        ACLCHECK_NO_PRIV
    }
}

/*
 * Exported routine for checking a user's access privileges to a largeobject
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_largeobject_aclcheck_snapshot(
    lobj_oid: Oid,
    roleid: Oid,
    mode: AclMode,
    snapshot: Snapshot,
) -> AclResult {
    if pg_largeobject_aclmask_snapshot(lobj_oid, roleid, mode, ACLMASK_ANY, snapshot) != 0 {
        ACLCHECK_OK
    } else {
        ACLCHECK_NO_PRIV
    }
}

/*
 * Generic ownership check for an object
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn object_ownercheck(mut classid: Oid, objectid: Oid, roleid: Oid) -> bool {
    pg_func!(object_ownercheck);
    let cacheid: SysCacheIdentifier;
    let ownerId: Oid;

    /* Superusers bypass all permission checking. */
    if superuser_arg(roleid) {
        return true;
    }

    /* For large objects, the catalog to consult is pg_largeobject_metadata */
    if classid == LargeObjectRelationId as Oid {
        classid = LargeObjectMetadataRelationId as Oid;
    }

    cacheid = get_object_catcache_oid(classid);
    if cacheid != SYSCACHEID_INVALID {
        /* we can get the object's tuple from the syscache */
        let tuple: HeapTuple;

        tuple = SearchSysCache1(cacheid, ObjectIdGetDatum(objectid));
        if !HeapTupleIsValid(tuple) {
            elog!(
                ERROR,
                "cache lookup failed for %s %u",
                get_object_class_descr(classid),
                objectid
            );
        }

        ownerId = DatumGetObjectId(SysCacheGetAttrNotNull(
            cacheid,
            tuple,
            get_object_attnum_owner(classid),
        ));
        ReleaseSysCache(tuple);
    } else {
        /* for catalogs without an appropriate syscache */
        let rel: Relation;
        let mut entry = MaybeUninit::<[ScanKeyData; 1]>::uninit();
        let scan: SysScanDesc;
        let tuple: HeapTuple;
        /* uninitialized in the C; heap_getattr() sets it */
        let mut isnull: bool = false;

        rel = table_open(classid, AccessShareLock as LOCKMODE);

        ScanKeyInit(
            entry.as_mut_ptr().cast::<ScanKeyData>(),
            get_object_attnum_oid(classid),
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(objectid),
        );

        scan = systable_beginscan(
            rel,
            get_object_oid_index(classid),
            true,
            null_mut(),
            1,
            entry.as_mut_ptr().cast::<ScanKeyData>(),
        );

        tuple = systable_getnext(scan);
        if !HeapTupleIsValid(tuple) {
            elog!(
                ERROR,
                "could not find tuple for %s %u",
                get_object_class_descr(classid),
                objectid
            );
        }

        ownerId = DatumGetObjectId(heap_getattr(
            tuple,
            get_object_attnum_owner(classid) as c_int,
            RelationGetDescr(rel),
            &raw mut isnull,
        ));
        Assert!(!isnull);

        systable_endscan(scan);
        table_close(rel, AccessShareLock as LOCKMODE);
    }

    has_privs_of_role(roleid, ownerId)
}

/*
 * Check whether specified role has CREATEROLE privilege (or is a superuser)
 *
 * Note: roles do not have owners per se; instead we use this test in
 * places where an ownership-like permissions test is needed for a role.
 * Be sure to apply it to the role trying to do the operation, not the
 * role being operated on!	Also note that this generally should not be
 * considered enough privilege if the target role is a superuser.
 * (We don't handle that consideration here because we want to give a
 * separate error message for such cases, so the caller has to deal with it.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_createrole_privilege(roleid: Oid) -> bool {
    let mut result: bool = false;
    let utup: HeapTuple;

    /* Superusers bypass all permission checking. */
    if superuser_arg(roleid) {
        return true;
    }

    utup = SearchSysCache1(AUTHOID, ObjectIdGetDatum(roleid));
    if HeapTupleIsValid(utup) {
        result = (*(GETSTRUCT(utup) as Form_pg_authid)).rolcreaterole;
        ReleaseSysCache(utup);
    }
    result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_bypassrls_privilege(roleid: Oid) -> bool {
    let mut result: bool = false;
    let utup: HeapTuple;

    /* Superusers bypass all permission checking. */
    if superuser_arg(roleid) {
        return true;
    }

    utup = SearchSysCache1(AUTHOID, ObjectIdGetDatum(roleid));
    if HeapTupleIsValid(utup) {
        result = (*(GETSTRUCT(utup) as Form_pg_authid)).rolbypassrls;
        ReleaseSysCache(utup);
    }
    result
}

/*
 * Fetch pg_default_acl entry for given role, namespace and object type
 * (object type must be given in pg_default_acl's encoding).
 * Returns NULL if no such entry.
 */
unsafe fn get_default_acl_internal(roleId: Oid, nsp_oid: Oid, objtype: c_char) -> *mut Acl {
    let mut result: *mut Acl = null_mut();
    let tuple: HeapTuple;

    tuple = SearchSysCache3(
        DEFACLROLENSPOBJ,
        ObjectIdGetDatum(roleId),
        ObjectIdGetDatum(nsp_oid),
        CharGetDatum(objtype),
    );

    if HeapTupleIsValid(tuple) {
        let aclDatum: Datum;
        /* uninitialized in the C; SysCacheGetAttr() sets it */
        let mut isNull: bool = false;

        aclDatum = SysCacheGetAttr(
            DEFACLROLENSPOBJ,
            tuple,
            Anum_pg_default_acl_defaclacl as AttrNumber,
            &raw mut isNull,
        );
        if !isNull {
            result = DatumGetAclPCopy(aclDatum);
        }
        ReleaseSysCache(tuple);
    }

    result
}

/*
 * Get default permissions for newly created object within given schema
 *
 * Returns NULL if built-in system defaults should be used.
 *
 * If the result is not NULL, caller must call recordDependencyOnNewAcl
 * once the OID of the new object is known.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_user_default_acl(
    objtype: ObjectType,
    ownerId: Oid,
    nsp_oid: Oid,
) -> *mut Acl {
    let mut result: *mut Acl;
    let mut glob_acl: *mut Acl;
    let schema_acl: *mut Acl;
    let def_acl: *mut Acl;
    let defaclobjtype: c_char;

    /*
     * Use NULL during bootstrap, since pg_default_acl probably isn't there
     * yet.
     */
    if IsBootstrapProcessingMode() {
        return null_mut();
    }

    /* Check if object type is supported in pg_default_acl */
    match objtype {
        OBJECT_TABLE => {
            defaclobjtype = DEFACLOBJ_RELATION as c_char;
        }

        OBJECT_SEQUENCE => {
            defaclobjtype = DEFACLOBJ_SEQUENCE as c_char;
        }

        OBJECT_FUNCTION => {
            defaclobjtype = DEFACLOBJ_FUNCTION as c_char;
        }

        OBJECT_TYPE => {
            defaclobjtype = DEFACLOBJ_TYPE as c_char;
        }

        OBJECT_SCHEMA => {
            defaclobjtype = DEFACLOBJ_NAMESPACE as c_char;
        }

        OBJECT_LARGEOBJECT => {
            defaclobjtype = DEFACLOBJ_LARGEOBJECT as c_char;
        }

        _ => {
            return null_mut();
        }
    }

    /* Look up the relevant pg_default_acl entries */
    glob_acl = get_default_acl_internal(ownerId, InvalidOid, defaclobjtype);
    schema_acl = get_default_acl_internal(ownerId, nsp_oid, defaclobjtype);

    /* Quick out if neither entry exists */
    if glob_acl.is_null() && schema_acl.is_null() {
        return null_mut();
    }

    /* We need to know the hard-wired default value, too */
    def_acl = acldefault(objtype, ownerId);

    /* If there's no global entry, substitute the hard-wired default */
    if glob_acl.is_null() {
        glob_acl = def_acl;
    }

    /* Merge in any per-schema privileges */
    result = aclmerge(glob_acl, schema_acl, ownerId);

    /*
     * For efficiency, we want to return NULL if the result equals default.
     * This requires sorting both arrays to get an accurate comparison.
     */
    aclitemsort(result);
    aclitemsort(def_acl);
    if aclequal(result, def_acl) {
        result = null_mut();
    }

    result
}

/*
 * Record dependencies on roles mentioned in a new object's ACL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn recordDependencyOnNewAcl(
    classId: Oid,
    objectId: Oid,
    objsubId: int32,
    ownerId: Oid,
    acl: *mut Acl,
) {
    let nmembers: c_int;
    /* uninitialized in the C; aclmembers() sets it */
    let mut members: *mut Oid = null_mut();

    /* Nothing to do if ACL is defaulted */
    if acl.is_null() {
        return;
    }

    /* Extract roles mentioned in ACL */
    nmembers = aclmembers(acl, &raw mut members);

    /* Update the shared dependency ACL info */
    updateAclDependencies(
        classId,
        objectId,
        objsubId,
        ownerId,
        0,
        null_mut(),
        nmembers,
        members,
    );
}

/*
 * Record initial privileges for the top-level object passed in.
 *
 * For the object passed in, this will record its ACL (if any) and the ACLs of
 * any sub-objects (eg: columns) into pg_init_privs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn recordExtObjInitPriv(objoid: Oid, classoid: Oid) {
    pg_func!(recordExtObjInitPriv);
    /*
     * pg_class / pg_attribute
     *
     * If this is a relation then we need to see if there are any sub-objects
     * (eg: columns) for it and, if so, be sure to call
     * recordExtensionInitPrivWorker() for each one.
     */
    if classoid == RelationRelationId as Oid {
        let pg_class_tuple: Form_pg_class;
        let aclDatum: Datum;
        /* uninitialized in the C; SysCacheGetAttr() sets it */
        let mut isNull: bool = false;
        let tuple: HeapTuple;

        tuple = SearchSysCache1(RELOID, ObjectIdGetDatum(objoid));
        if !HeapTupleIsValid(tuple) {
            elog!(ERROR, "cache lookup failed for relation %u", objoid);
        }
        pg_class_tuple = GETSTRUCT(tuple) as Form_pg_class;

        /*
         * Indexes don't have permissions, neither do the pg_class rows for
         * composite types.  (These cases are unreachable given the
         * restrictions in ALTER EXTENSION ADD, but let's check anyway.)
         */
        if (*pg_class_tuple).relkind == RELKIND_INDEX as c_char
            || (*pg_class_tuple).relkind == RELKIND_PARTITIONED_INDEX as c_char
            || (*pg_class_tuple).relkind == RELKIND_COMPOSITE_TYPE as c_char
        {
            ReleaseSysCache(tuple);
            return;
        }

        /*
         * If this isn't a sequence then it's possibly going to have
         * column-level ACLs associated with it.
         */
        if (*pg_class_tuple).relkind != RELKIND_SEQUENCE as c_char {
            let mut curr_att: AttrNumber;
            let nattrs: AttrNumber = (*pg_class_tuple).relnatts;

            curr_att = 1;
            while curr_att <= nattrs {
                let attTuple: HeapTuple;
                let attaclDatum: Datum;

                attTuple =
                    SearchSysCache2(ATTNUM, ObjectIdGetDatum(objoid), Int16GetDatum(curr_att));

                if !HeapTupleIsValid(attTuple) {
                    curr_att += 1;
                    continue;
                }

                /* ignore dropped columns */
                if (*(GETSTRUCT(attTuple) as Form_pg_attribute)).attisdropped {
                    ReleaseSysCache(attTuple);
                    curr_att += 1;
                    continue;
                }

                attaclDatum = SysCacheGetAttr(
                    ATTNUM,
                    attTuple,
                    Anum_pg_attribute_attacl as AttrNumber,
                    &raw mut isNull,
                );

                /* no need to do anything for a NULL ACL */
                if isNull {
                    ReleaseSysCache(attTuple);
                    curr_att += 1;
                    continue;
                }

                recordExtensionInitPrivWorker(
                    objoid,
                    classoid,
                    curr_att as c_int,
                    DatumGetAclP(attaclDatum),
                );

                ReleaseSysCache(attTuple);
                curr_att += 1;
            }
        }

        aclDatum = SysCacheGetAttr(
            RELOID,
            tuple,
            Anum_pg_class_relacl as AttrNumber,
            &raw mut isNull,
        );

        /* Add the record, if any, for the top-level object */
        if !isNull {
            recordExtensionInitPrivWorker(objoid, classoid, 0, DatumGetAclP(aclDatum));
        }

        ReleaseSysCache(tuple);
    } else if classoid == LargeObjectRelationId as Oid {
        /* For large objects, we must consult pg_largeobject_metadata */
        let aclDatum: Datum;
        /* uninitialized in the C; heap_getattr() sets it */
        let mut isNull: bool = false;
        let tuple: HeapTuple;
        let mut entry = MaybeUninit::<[ScanKeyData; 1]>::uninit();
        let scan: SysScanDesc;
        let relation: Relation;

        /*
         * Note: this is dead code, given that we don't allow large objects to
         * be made extension members.  But it seems worth carrying in case
         * some future caller of this function has need for it.
         */
        relation = table_open(
            LargeObjectMetadataRelationId as Oid,
            RowExclusiveLock as LOCKMODE,
        );

        /* There's no syscache for pg_largeobject_metadata */
        ScanKeyInit(
            entry.as_mut_ptr().cast::<ScanKeyData>(),
            Anum_pg_largeobject_metadata_oid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(objoid),
        );

        scan = systable_beginscan(
            relation,
            LargeObjectMetadataOidIndexId as Oid,
            true,
            null_mut(),
            1,
            entry.as_mut_ptr().cast::<ScanKeyData>(),
        );

        tuple = systable_getnext(scan);
        if !HeapTupleIsValid(tuple) {
            elog!(ERROR, "could not find tuple for large object %u", objoid);
        }

        aclDatum = heap_getattr(
            tuple,
            Anum_pg_largeobject_metadata_lomacl,
            RelationGetDescr(relation),
            &raw mut isNull,
        );

        /* Add the record, if any, for the top-level object */
        if !isNull {
            recordExtensionInitPrivWorker(objoid, classoid, 0, DatumGetAclP(aclDatum));
        }

        systable_endscan(scan);
        /* the C does not close relation here */
    }
    /* This will error on unsupported classoid. */
    else if get_object_attnum_acl(classoid) != InvalidAttrNumber as AttrNumber {
        let cacheid: SysCacheIdentifier;
        let aclDatum: Datum;
        /* uninitialized in the C; SysCacheGetAttr() sets it */
        let mut isNull: bool = false;
        let tuple: HeapTuple;

        cacheid = get_object_catcache_oid(classoid);
        tuple = SearchSysCache1(cacheid, ObjectIdGetDatum(objoid));
        if !HeapTupleIsValid(tuple) {
            elog!(
                ERROR,
                "cache lookup failed for %s %u",
                get_object_class_descr(classoid),
                objoid
            );
        }

        aclDatum = SysCacheGetAttr(
            cacheid,
            tuple,
            get_object_attnum_acl(classoid),
            &raw mut isNull,
        );

        /* Add the record, if any, for the top-level object */
        if !isNull {
            recordExtensionInitPrivWorker(objoid, classoid, 0, DatumGetAclP(aclDatum));
        }

        ReleaseSysCache(tuple);
    }
}

/*
 * For the object passed in, remove its ACL and the ACLs of any object subIds
 * from pg_init_privs (via recordExtensionInitPrivWorker()).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn removeExtObjInitPriv(objoid: Oid, classoid: Oid) {
    pg_func!(removeExtObjInitPriv);
    /*
     * If this is a relation then we need to see if there are any sub-objects
     * (eg: columns) for it and, if so, be sure to call
     * recordExtensionInitPrivWorker() for each one.
     */
    if classoid == RelationRelationId as Oid {
        let pg_class_tuple: Form_pg_class;
        let tuple: HeapTuple;

        tuple = SearchSysCache1(RELOID, ObjectIdGetDatum(objoid));
        if !HeapTupleIsValid(tuple) {
            elog!(ERROR, "cache lookup failed for relation %u", objoid);
        }
        pg_class_tuple = GETSTRUCT(tuple) as Form_pg_class;

        /*
         * Indexes don't have permissions, neither do the pg_class rows for
         * composite types.  (These cases are unreachable given the
         * restrictions in ALTER EXTENSION DROP, but let's check anyway.)
         */
        if (*pg_class_tuple).relkind == RELKIND_INDEX as c_char
            || (*pg_class_tuple).relkind == RELKIND_PARTITIONED_INDEX as c_char
            || (*pg_class_tuple).relkind == RELKIND_COMPOSITE_TYPE as c_char
        {
            ReleaseSysCache(tuple);
            return;
        }

        /*
         * If this isn't a sequence then it's possibly going to have
         * column-level ACLs associated with it.
         */
        if (*pg_class_tuple).relkind != RELKIND_SEQUENCE as c_char {
            let mut curr_att: AttrNumber;
            let nattrs: AttrNumber = (*pg_class_tuple).relnatts;

            curr_att = 1;
            while curr_att <= nattrs {
                let attTuple: HeapTuple;

                attTuple =
                    SearchSysCache2(ATTNUM, ObjectIdGetDatum(objoid), Int16GetDatum(curr_att));

                if !HeapTupleIsValid(attTuple) {
                    curr_att += 1;
                    continue;
                }

                /* when removing, remove all entries, even dropped columns */

                recordExtensionInitPrivWorker(objoid, classoid, curr_att as c_int, null_mut());

                ReleaseSysCache(attTuple);
                curr_att += 1;
            }
        }

        ReleaseSysCache(tuple);
    }

    /* Remove the record, if any, for the top-level object */
    recordExtensionInitPrivWorker(objoid, classoid, 0, null_mut());
}

/*
 * Record initial ACL for an extension object
 *
 * Can be called at any time, we check if 'creating_extension' is set and, if
 * not, exit immediately.
 *
 * Pass in the object OID, the OID of the class (the OID of the table which
 * the object is defined in) and the 'sub' id of the object (objsubid), if
 * any.  If there is no 'sub' id (they are currently only used for columns of
 * tables) then pass in '0'.  Finally, pass in the complete ACL to store.
 *
 * If an ACL already exists for this object/sub-object then we will replace
 * it with what is passed in.
 *
 * Passing in NULL for 'new_acl' will result in the entry for the object being
 * removed, if one is found.
 */
unsafe fn recordExtensionInitPriv(objoid: Oid, classoid: Oid, objsubid: c_int, new_acl: *mut Acl) {
    /*
     * Generally, we only record the initial privileges when an extension is
     * being created, but because we don't actually use CREATE EXTENSION
     * during binary upgrades with pg_upgrade, there is a variable to let us
     * know that the GRANT and REVOKE statements being issued, while this
     * variable is true, are for the initial privileges of the extension
     * object and therefore we need to record them.
     */
    if !creating_extension && !binary_upgrade_record_init_privs {
        return;
    }

    recordExtensionInitPrivWorker(objoid, classoid, objsubid, new_acl);
}

/*
 * Record initial ACL for an extension object, worker.
 *
 * This will perform a wholesale replacement of the entire ACL for the object
 * passed in, therefore be sure to pass in the complete new ACL to use.
 *
 * Generally speaking, do *not* use this function directly but instead use
 * recordExtensionInitPriv(), which checks if 'creating_extension' is set.
 * This function does *not* check if 'creating_extension' is set as it is also
 * used when an object is added to or removed from an extension via ALTER
 * EXTENSION ... ADD/DROP.
 */
unsafe fn recordExtensionInitPrivWorker(
    objoid: Oid,
    classoid: Oid,
    objsubid: c_int,
    new_acl: *mut Acl,
) {
    let relation: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 3]>::uninit();
    let scan: SysScanDesc;
    let tuple: HeapTuple;
    let mut oldtuple: HeapTuple;
    let noldmembers: c_int;
    let nnewmembers: c_int;
    /* uninitialized in the C; aclmembers() sets them */
    let mut oldmembers: *mut Oid = null_mut();
    let mut newmembers: *mut Oid = null_mut();

    /* We'll need the role membership of the new ACL. */
    nnewmembers = aclmembers(new_acl, &raw mut newmembers);

    /* Search pg_init_privs for an existing entry. */
    relation = table_open(InitPrivsRelationId as Oid, RowExclusiveLock as LOCKMODE);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_init_privs_objoid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(objoid),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().add(1),
        Anum_pg_init_privs_classoid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(classoid),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().add(2),
        Anum_pg_init_privs_objsubid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_INT4EQ as RegProcedure,
        Int32GetDatum(objsubid),
    );

    scan = systable_beginscan(
        relation,
        InitPrivsObjIndexId as Oid,
        true,
        null_mut(),
        3,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    /* There should exist only one entry or none. */
    oldtuple = systable_getnext(scan);

    /* If we find an entry, update it with the latest ACL. */
    if HeapTupleIsValid(oldtuple) {
        let mut values: [Datum; Natts_pg_init_privs as usize] =
            [0 as Datum; Natts_pg_init_privs as usize];
        let nulls: [bool; Natts_pg_init_privs as usize] = [false; Natts_pg_init_privs as usize];
        let mut replace: [bool; Natts_pg_init_privs as usize] =
            [false; Natts_pg_init_privs as usize];
        let oldAclDatum: Datum;
        /* uninitialized in the C; heap_getattr() sets it */
        let mut isNull: bool = false;
        let old_acl: *mut Acl;

        /* Update pg_shdepend for roles mentioned in the old/new ACLs. */
        oldAclDatum = heap_getattr(
            oldtuple,
            Anum_pg_init_privs_initprivs,
            RelationGetDescr(relation),
            &raw mut isNull,
        );
        Assert!(!isNull);
        old_acl = DatumGetAclP(oldAclDatum);
        noldmembers = aclmembers(old_acl, &raw mut oldmembers);

        updateInitAclDependencies(
            classoid,
            objoid,
            objsubid,
            noldmembers,
            oldmembers,
            nnewmembers,
            newmembers,
        );

        /* If we have a new ACL to set, then update the row with it. */
        if !new_acl.is_null() && ACL_NUM(new_acl) != 0 {
            values[(Anum_pg_init_privs_initprivs - 1) as usize] = PointerGetDatum(new_acl);
            replace[(Anum_pg_init_privs_initprivs - 1) as usize] = true;

            oldtuple = heap_modify_tuple(
                oldtuple,
                RelationGetDescr(relation),
                values.as_ptr(),
                nulls.as_ptr(),
                replace.as_ptr(),
            );

            CatalogTupleUpdate(relation, &raw const (*oldtuple).t_self, oldtuple);
        } else {
            /* new_acl is NULL/empty, so delete the entry we found. */
            CatalogTupleDelete(relation, &raw const (*oldtuple).t_self);
        }
    } else {
        let mut values: [Datum; Natts_pg_init_privs as usize] =
            [0 as Datum; Natts_pg_init_privs as usize];
        let nulls: [bool; Natts_pg_init_privs as usize] = [false; Natts_pg_init_privs as usize];

        /*
         * Only add a new entry if the new ACL is non-NULL.
         *
         * If we are passed in a NULL ACL and no entry exists, we can just
         * fall through and do nothing.
         */
        if !new_acl.is_null() && ACL_NUM(new_acl) != 0 {
            /* No entry found, so add it. */
            values[(Anum_pg_init_privs_objoid - 1) as usize] = ObjectIdGetDatum(objoid);
            values[(Anum_pg_init_privs_classoid - 1) as usize] = ObjectIdGetDatum(classoid);
            values[(Anum_pg_init_privs_objsubid - 1) as usize] = Int32GetDatum(objsubid);

            /* This function only handles initial privileges of extensions */
            values[(Anum_pg_init_privs_privtype - 1) as usize] =
                CharGetDatum(INITPRIVS_EXTENSION as c_char);

            values[(Anum_pg_init_privs_initprivs - 1) as usize] = PointerGetDatum(new_acl);

            tuple = heap_form_tuple(RelationGetDescr(relation), values.as_ptr(), nulls.as_ptr());

            CatalogTupleInsert(relation, tuple);

            /* Update pg_shdepend, too. */
            noldmembers = 0;
            oldmembers = null_mut();

            updateInitAclDependencies(
                classoid,
                objoid,
                objsubid,
                noldmembers,
                oldmembers,
                nnewmembers,
                newmembers,
            );
        }
    }

    systable_endscan(scan);

    /* prevent error when processing objects multiple times */
    CommandCounterIncrement();

    table_close(relation, RowExclusiveLock as LOCKMODE);
}

/*
 * ReplaceRoleInInitPriv
 *
 * Used by shdepReassignOwned to replace mentions of a role in pg_init_privs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReplaceRoleInInitPriv(
    oldroleid: Oid,
    newroleid: Oid,
    classid: Oid,
    objid: Oid,
    objsubid: int32,
) {
    let rel: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 3]>::uninit();
    let scan: SysScanDesc;
    let oldtuple: HeapTuple;
    let oldAclDatum: Datum;
    /* uninitialized in the C; heap_getattr() sets it */
    let mut isNull: bool = false;
    let old_acl: *mut Acl;
    let new_acl: *mut Acl;
    let newtuple: HeapTuple;
    let noldmembers: c_int;
    let nnewmembers: c_int;
    /* uninitialized in the C; aclmembers() sets them */
    let mut oldmembers: *mut Oid = null_mut();
    let mut newmembers: *mut Oid = null_mut();

    /* Search for existing pg_init_privs entry for the target object. */
    rel = table_open(InitPrivsRelationId as Oid, RowExclusiveLock as LOCKMODE);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_init_privs_objoid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(objid),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().add(1),
        Anum_pg_init_privs_classoid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(classid),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().add(2),
        Anum_pg_init_privs_objsubid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_INT4EQ as RegProcedure,
        Int32GetDatum(objsubid),
    );

    scan = systable_beginscan(
        rel,
        InitPrivsObjIndexId as Oid,
        true,
        null_mut(),
        3,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    /* There should exist only one entry or none. */
    oldtuple = systable_getnext(scan);

    if !HeapTupleIsValid(oldtuple) {
        /*
         * Hmm, why are we here if there's no entry?  But pack up and go away
         * quietly.
         */
        systable_endscan(scan);
        table_close(rel, RowExclusiveLock as LOCKMODE);
        return;
    }

    /* Get a writable copy of the existing ACL. */
    oldAclDatum = heap_getattr(
        oldtuple,
        Anum_pg_init_privs_initprivs,
        RelationGetDescr(rel),
        &raw mut isNull,
    );
    Assert!(!isNull);
    old_acl = DatumGetAclPCopy(oldAclDatum);

    /*
     * Generate new ACL.  This usage of aclnewowner is a bit off-label when
     * oldroleid isn't the owner; but it does the job fine.
     */
    new_acl = aclnewowner(old_acl, oldroleid, newroleid);

    /*
     * If we end with an empty ACL, delete the pg_init_privs entry.  (That
     * probably can't happen here, but we may as well cover the case.)
     */
    if new_acl.is_null() || ACL_NUM(new_acl) == 0 {
        CatalogTupleDelete(rel, &raw const (*oldtuple).t_self);
    } else {
        let mut values: [Datum; Natts_pg_init_privs as usize] =
            [0 as Datum; Natts_pg_init_privs as usize];
        let nulls: [bool; Natts_pg_init_privs as usize] = [false; Natts_pg_init_privs as usize];
        let mut replaces: [bool; Natts_pg_init_privs as usize] =
            [false; Natts_pg_init_privs as usize];

        /* Update existing entry. */
        values[(Anum_pg_init_privs_initprivs - 1) as usize] = PointerGetDatum(new_acl);
        replaces[(Anum_pg_init_privs_initprivs - 1) as usize] = true;

        newtuple = heap_modify_tuple(
            oldtuple,
            RelationGetDescr(rel),
            values.as_ptr(),
            nulls.as_ptr(),
            replaces.as_ptr(),
        );
        CatalogTupleUpdate(rel, &raw const (*newtuple).t_self, newtuple);
    }

    /*
     * Update the shared dependency ACL info.
     */
    noldmembers = aclmembers(old_acl, &raw mut oldmembers);
    nnewmembers = aclmembers(new_acl, &raw mut newmembers);

    updateInitAclDependencies(
        classid,
        objid,
        objsubid,
        noldmembers,
        oldmembers,
        nnewmembers,
        newmembers,
    );

    systable_endscan(scan);

    /* prevent error when processing objects multiple times */
    CommandCounterIncrement();

    table_close(rel, RowExclusiveLock as LOCKMODE);
}

/*
 * RemoveRoleFromInitPriv
 *
 * Used by shdepDropOwned to remove mentions of a role in pg_init_privs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemoveRoleFromInitPriv(
    roleid: Oid,
    classid: Oid,
    objid: Oid,
    objsubid: int32,
) {
    pg_func!(RemoveRoleFromInitPriv);
    let rel: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 3]>::uninit();
    let scan: SysScanDesc;
    let oldtuple: HeapTuple;
    let cacheid: SysCacheIdentifier;
    let objtuple: HeapTuple;
    let ownerId: Oid;
    let oldAclDatum: Datum;
    /* uninitialized in the C; heap_getattr() sets it */
    let mut isNull: bool = false;
    let old_acl: *mut Acl;
    let new_acl: *mut Acl;
    let newtuple: HeapTuple;
    let noldmembers: c_int;
    let nnewmembers: c_int;
    /* uninitialized in the C; aclmembers() sets them */
    let mut oldmembers: *mut Oid = null_mut();
    let mut newmembers: *mut Oid = null_mut();

    /* Search for existing pg_init_privs entry for the target object. */
    rel = table_open(InitPrivsRelationId as Oid, RowExclusiveLock as LOCKMODE);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_init_privs_objoid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(objid),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().add(1),
        Anum_pg_init_privs_classoid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(classid),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().add(2),
        Anum_pg_init_privs_objsubid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_INT4EQ as RegProcedure,
        Int32GetDatum(objsubid),
    );

    scan = systable_beginscan(
        rel,
        InitPrivsObjIndexId as Oid,
        true,
        null_mut(),
        3,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    /* There should exist only one entry or none. */
    oldtuple = systable_getnext(scan);

    if !HeapTupleIsValid(oldtuple) {
        /*
         * Hmm, why are we here if there's no entry?  But pack up and go away
         * quietly.
         */
        systable_endscan(scan);
        table_close(rel, RowExclusiveLock as LOCKMODE);
        return;
    }

    /* Get a writable copy of the existing ACL. */
    oldAclDatum = heap_getattr(
        oldtuple,
        Anum_pg_init_privs_initprivs,
        RelationGetDescr(rel),
        &raw mut isNull,
    );
    Assert!(!isNull);
    old_acl = DatumGetAclPCopy(oldAclDatum);

    /*
     * We need the members of both old and new ACLs so we can correct the
     * shared dependency information.  Collect data before
     * merge_acl_with_grant throws away old_acl.
     */
    noldmembers = aclmembers(old_acl, &raw mut oldmembers);

    /* Must find out the owner's OID the hard way. */
    cacheid = get_object_catcache_oid(classid);
    objtuple = SearchSysCache1(cacheid, ObjectIdGetDatum(objid));
    if !HeapTupleIsValid(objtuple) {
        elog!(
            ERROR,
            "cache lookup failed for %s %u",
            get_object_class_descr(classid),
            objid
        );
    }

    ownerId = DatumGetObjectId(SysCacheGetAttrNotNull(
        cacheid,
        objtuple,
        get_object_attnum_owner(classid),
    ));
    ReleaseSysCache(objtuple);

    /*
     * Generate new ACL.  Grantor of rights is always the same as the owner.
     */
    if !old_acl.is_null() {
        new_acl = merge_acl_with_grant(
            old_acl,
            false, /* is_grant */
            false, /* grant_option */
            DROP_RESTRICT,
            list_make1_oid(roleid),
            ACLITEM_ALL_PRIV_BITS,
            ownerId,
            ownerId,
        );
    } else {
        new_acl = null_mut(); /* this case shouldn't happen, probably */
    }

    /* If we end with an empty ACL, delete the pg_init_privs entry. */
    if new_acl.is_null() || ACL_NUM(new_acl) == 0 {
        CatalogTupleDelete(rel, &raw const (*oldtuple).t_self);
    } else {
        let mut values: [Datum; Natts_pg_init_privs as usize] =
            [0 as Datum; Natts_pg_init_privs as usize];
        let nulls: [bool; Natts_pg_init_privs as usize] = [false; Natts_pg_init_privs as usize];
        let mut replaces: [bool; Natts_pg_init_privs as usize] =
            [false; Natts_pg_init_privs as usize];

        /* Update existing entry. */
        values[(Anum_pg_init_privs_initprivs - 1) as usize] = PointerGetDatum(new_acl);
        replaces[(Anum_pg_init_privs_initprivs - 1) as usize] = true;

        newtuple = heap_modify_tuple(
            oldtuple,
            RelationGetDescr(rel),
            values.as_ptr(),
            nulls.as_ptr(),
            replaces.as_ptr(),
        );
        CatalogTupleUpdate(rel, &raw const (*newtuple).t_self, newtuple);
    }

    /*
     * Update the shared dependency ACL info.
     */
    nnewmembers = aclmembers(new_acl, &raw mut newmembers);

    updateInitAclDependencies(
        classid,
        objid,
        objsubid,
        noldmembers,
        oldmembers,
        nnewmembers,
        newmembers,
    );

    systable_endscan(scan);

    /* prevent error when processing objects multiple times */
    CommandCounterIncrement();

    table_close(rel, RowExclusiveLock as LOCKMODE);
}
