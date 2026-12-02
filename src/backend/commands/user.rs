/*-------------------------------------------------------------------------
 *
 * user.rs
 *	  Commands for manipulating roles (formerly called users).
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/backend/commands/user.rs
 *
 * Ported from user.c.
 *
 * Port notes.
 *
 * The GRANT_ROLE_SPECIFIED_* macros are int constants; where the C mixes
 * them with the unsigned "specified" field the port writes the usual
 * arithmetic conversion to unsigned.  The hook variable is read by value
 * through a raw pointer, as the C's test and call each read it.  The C's
 * memlist->members[i] is read through the flexible array's pointer;
 * actions[i] through the palloc'd array's pointer.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::{null, null_mut};

use pg_sys::libc::{strcmp, strpbrk};
use pg_sys::*;

pg_check_decl!(CreateRole(_, _));
pg_check_decl!(AlterRole(_, _));
pg_check_decl!(AlterRoleSet(_));
pg_check_decl!(DropRole(_));
pg_check_decl!(RenameRole(_, _));
pg_check_decl!(GrantRole(_, _));
pg_check_decl!(DropOwnedObjects(_));
pg_check_decl!(ReassignOwnedObjects(_));
pg_check_decl!(roleSpecsToIds(_));
pg_check_decl!(check_createrole_self_grant(_, _, _));
pg_check_decl!(assign_createrole_self_grant(_, _));

/*
 * Removing a role grant - or the admin option on it - might recurse to
 * dependent grants. We use these values to reason about what would need to
 * be done in such cases.
 *
 * RRG_NOOP indicates a grant that would not need to be altered by the
 * operation.
 *
 * RRG_REMOVE_ADMIN_OPTION indicates a grant that would need to have
 * admin_option set to false by the operation.
 *
 * Similarly, RRG_REMOVE_INHERIT_OPTION and RRG_REMOVE_SET_OPTION indicate
 * grants that would need to have the corresponding options set to false.
 *
 * RRG_DELETE_GRANT indicates a grant that would need to be removed entirely
 * by the operation.
 *
 * An enum with no negative values: the C compiler gives it unsigned int.
 */
type RevokeRoleGrantAction = c_uint;
const RRG_NOOP: RevokeRoleGrantAction = 0;
const RRG_REMOVE_ADMIN_OPTION: RevokeRoleGrantAction = 1;
const RRG_REMOVE_INHERIT_OPTION: RevokeRoleGrantAction = 2;
const RRG_REMOVE_SET_OPTION: RevokeRoleGrantAction = 3;
const RRG_DELETE_GRANT: RevokeRoleGrantAction = 4;

/* Potentially set by pg_upgrade_support functions */
#[unsafe(no_mangle)]
pub static mut binary_upgrade_next_pg_authid_oid: Oid = InvalidOid;

#[repr(C)]
struct GrantRoleOptions {
    specified: c_uint,
    admin: bool,
    inherit: bool,
    set: bool,
}

/* The C's layout, from sizeof and offsetof on the C struct (arm64). */
const _: () = assert!(size_of::<GrantRoleOptions>() == 8);
const _: () = assert!(offset_of!(GrantRoleOptions, specified) == 0);
const _: () = assert!(offset_of!(GrantRoleOptions, admin) == 4);
const _: () = assert!(offset_of!(GrantRoleOptions, inherit) == 5);
const _: () = assert!(offset_of!(GrantRoleOptions, set) == 6);
const _: () = assert!(size_of::<RevokeRoleGrantAction>() == 4);

const GRANT_ROLE_SPECIFIED_ADMIN: c_int = 0x0001;
const GRANT_ROLE_SPECIFIED_INHERIT: c_int = 0x0002;
const GRANT_ROLE_SPECIFIED_SET: c_int = 0x0004;

/* GUC parameters */
#[unsafe(no_mangle)]
pub static mut Password_encryption: c_int = PASSWORD_TYPE_SCRAM_SHA_256 as c_int;
#[unsafe(no_mangle)]
pub static mut createrole_self_grant: *mut c_char = c"".as_ptr() as *mut c_char;
static mut createrole_self_grant_enabled: bool = false;
/* a file static: zero-initialized, as in C */
static mut createrole_self_grant_options: GrantRoleOptions = GrantRoleOptions {
    specified: 0,
    admin: false,
    inherit: false,
    set: false,
};

/* Hook to check passwords in CreateRole() and AlterRole() */
#[unsafe(no_mangle)]
pub static mut check_password_hook: check_password_hook_type = None;

/* the exported variables have the types the headers declare for them */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut Oid; 2] = [
            &raw mut pg_sys::binary_upgrade_next_pg_authid_oid,
            &raw mut binary_upgrade_next_pg_authid_oid,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::Password_encryption,
            &raw mut Password_encryption,
        ];
        let _: [*mut *mut c_char; 2] = [
            &raw mut pg_sys::createrole_self_grant,
            &raw mut createrole_self_grant,
        ];
        let _: [*mut check_password_hook_type; 2] = [
            &raw mut pg_sys::check_password_hook,
            &raw mut check_password_hook,
        ];
    }
};

/* Check if current user has createrole privileges */
unsafe fn have_createrole_privilege() -> bool {
    return has_createrole_privilege(GetUserId());
}

/*
 * CREATE ROLE
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateRole(pstate: *mut ParseState, stmt: *mut CreateRoleStmt) -> Oid {
    pg_func!(CreateRole);
    let pg_authid_rel: Relation;
    let pg_authid_dsc: TupleDesc;
    let tuple: HeapTuple;
    let mut new_record: [Datum; Natts_pg_authid as usize] = [0; Natts_pg_authid as usize];
    let mut new_record_nulls: [bool; Natts_pg_authid as usize] = [false; Natts_pg_authid as usize];
    let currentUserId: Oid = GetUserId();
    let roleid: Oid;
    let mut item: *mut ListCell;
    let mut option: *mut ListCell;
    let mut password: *mut c_char = null_mut(); /* user password */
    let mut issuper: bool = false; /* Make the user a superuser? */
    let mut inherit: bool = true; /* Auto inherit privileges? */
    let mut createrole: bool = false; /* Can this user create roles? */
    let mut createdb: bool = false; /* Can the user create databases? */
    let mut canlogin: bool = false; /* Can this user login? */
    let mut isreplication: bool = false; /* Is this a replication role? */
    let mut bypassrls: bool = false; /* Is this a row security enabled role? */
    let mut connlimit: c_int = -1; /* maximum connections allowed */
    let mut addroleto: *mut List = NIL; /* roles to make this a member of */
    let mut rolemembers: *mut List = NIL; /* roles to be members of this role */
    let mut adminmembers: *mut List = NIL; /* roles to be admins of this role */
    let mut validUntil: *mut c_char = null_mut(); /* time the login is valid until */
    let validUntil_datum: Datum; /* same, as timestamptz Datum */
    let validUntil_null: bool;
    let mut dpassword: *mut DefElem = null_mut();
    let mut dissuper: *mut DefElem = null_mut();
    let mut dinherit: *mut DefElem = null_mut();
    let mut dcreaterole: *mut DefElem = null_mut();
    let mut dcreatedb: *mut DefElem = null_mut();
    let mut dcanlogin: *mut DefElem = null_mut();
    let mut disreplication: *mut DefElem = null_mut();
    let mut dconnlimit: *mut DefElem = null_mut();
    let mut daddroleto: *mut DefElem = null_mut();
    let mut drolemembers: *mut DefElem = null_mut();
    let mut dadminmembers: *mut DefElem = null_mut();
    let mut dvalidUntil: *mut DefElem = null_mut();
    let mut dbypassRLS: *mut DefElem = null_mut();
    /* uninitialized in the C */
    let mut popt: GrantRoleOptions = GrantRoleOptions {
        specified: 0,
        admin: false,
        inherit: false,
        set: false,
    };

    /* Report error if name has \n or \r character. */
    if !strpbrk((*stmt).role, c"\n\r".as_ptr()).is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "role name \"%s\" contains a newline or carriage return character",
                (*stmt).role
            )
        );
    }

    /* The defaults can vary depending on the original statement type */
    match (*stmt).stmt_type {
        ROLESTMT_ROLE => {}
        ROLESTMT_USER => {
            canlogin = true;
            /* may eventually want inherit to default to false here */
        }
        ROLESTMT_GROUP => {}
        /* the C's switch has no default */
        _ => {}
    }

    /* Extract options from the statement node tree */
    foreach!(option, (*stmt).options, {
        let defel: *mut DefElem = *lfirst(option) as *mut DefElem;

        if strcmp((*defel).defname, c"password".as_ptr()) == 0 {
            if !dpassword.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            dpassword = defel;
        } else if strcmp((*defel).defname, c"sysid".as_ptr()) == 0 {
            ereport!(NOTICE, errmsg!("SYSID can no longer be specified"));
        } else if strcmp((*defel).defname, c"superuser".as_ptr()) == 0 {
            if !dissuper.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            dissuper = defel;
        } else if strcmp((*defel).defname, c"inherit".as_ptr()) == 0 {
            if !dinherit.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            dinherit = defel;
        } else if strcmp((*defel).defname, c"createrole".as_ptr()) == 0 {
            if !dcreaterole.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            dcreaterole = defel;
        } else if strcmp((*defel).defname, c"createdb".as_ptr()) == 0 {
            if !dcreatedb.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            dcreatedb = defel;
        } else if strcmp((*defel).defname, c"canlogin".as_ptr()) == 0 {
            if !dcanlogin.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            dcanlogin = defel;
        } else if strcmp((*defel).defname, c"isreplication".as_ptr()) == 0 {
            if !disreplication.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            disreplication = defel;
        } else if strcmp((*defel).defname, c"connectionlimit".as_ptr()) == 0 {
            if !dconnlimit.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            dconnlimit = defel;
        } else if strcmp((*defel).defname, c"addroleto".as_ptr()) == 0 {
            if !daddroleto.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            daddroleto = defel;
        } else if strcmp((*defel).defname, c"rolemembers".as_ptr()) == 0 {
            if !drolemembers.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            drolemembers = defel;
        } else if strcmp((*defel).defname, c"adminmembers".as_ptr()) == 0 {
            if !dadminmembers.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            dadminmembers = defel;
        } else if strcmp((*defel).defname, c"validUntil".as_ptr()) == 0 {
            if !dvalidUntil.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            dvalidUntil = defel;
        } else if strcmp((*defel).defname, c"bypassrls".as_ptr()) == 0 {
            if !dbypassRLS.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            dbypassRLS = defel;
        } else {
            elog!(ERROR, "option \"%s\" not recognized", (*defel).defname);
        }
    });

    if !dpassword.is_null() && !(*dpassword).arg.is_null() {
        password = strVal((*dpassword).arg);
    }
    if !dissuper.is_null() {
        issuper = boolVal((*dissuper).arg);
    }
    if !dinherit.is_null() {
        inherit = boolVal((*dinherit).arg);
    }
    if !dcreaterole.is_null() {
        createrole = boolVal((*dcreaterole).arg);
    }
    if !dcreatedb.is_null() {
        createdb = boolVal((*dcreatedb).arg);
    }
    if !dcanlogin.is_null() {
        canlogin = boolVal((*dcanlogin).arg);
    }
    if !disreplication.is_null() {
        isreplication = boolVal((*disreplication).arg);
    }
    if !dconnlimit.is_null() {
        connlimit = intVal((*dconnlimit).arg);
        if connlimit < -1 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("invalid connection limit: %d", connlimit)
            );
        }
    }
    if !daddroleto.is_null() {
        addroleto = (*daddroleto).arg as *mut List;
    }
    if !drolemembers.is_null() {
        rolemembers = (*drolemembers).arg as *mut List;
    }
    if !dadminmembers.is_null() {
        adminmembers = (*dadminmembers).arg as *mut List;
    }
    if !dvalidUntil.is_null() {
        validUntil = strVal((*dvalidUntil).arg);
    }
    if !dbypassRLS.is_null() {
        bypassrls = boolVal((*dbypassRLS).arg);
    }

    /* Check some permissions first */
    if !superuser_arg(currentUserId) {
        if !has_createrole_privilege(currentUserId) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!("permission denied to create role"),
                errdetail!(
                    "Only roles with the %s attribute may create roles.",
                    c"CREATEROLE".as_ptr()
                )
            );
        }
        if issuper {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!("permission denied to create role"),
                errdetail!(
                    "Only roles with the %s attribute may create roles with the %s attribute.",
                    c"SUPERUSER".as_ptr(),
                    c"SUPERUSER".as_ptr()
                )
            );
        }
        if createdb && !have_createdb_privilege() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!("permission denied to create role"),
                errdetail!(
                    "Only roles with the %s attribute may create roles with the %s attribute.",
                    c"CREATEDB".as_ptr(),
                    c"CREATEDB".as_ptr()
                )
            );
        }
        if isreplication && !has_rolreplication(currentUserId) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!("permission denied to create role"),
                errdetail!(
                    "Only roles with the %s attribute may create roles with the %s attribute.",
                    c"REPLICATION".as_ptr(),
                    c"REPLICATION".as_ptr()
                )
            );
        }
        if bypassrls && !has_bypassrls_privilege(currentUserId) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!("permission denied to create role"),
                errdetail!(
                    "Only roles with the %s attribute may create roles with the %s attribute.",
                    c"BYPASSRLS".as_ptr(),
                    c"BYPASSRLS".as_ptr()
                )
            );
        }
    }

    /*
     * Check that the user is not trying to create a role in the reserved
     * "pg_" namespace.
     */
    if IsReservedName((*stmt).role) {
        ereport!(
            ERROR,
            errcode(ERRCODE_RESERVED_NAME),
            errmsg!("role name \"%s\" is reserved", (*stmt).role),
            errdetail!("Role names starting with \"pg_\" are reserved.")
        );
    }

    /*
     * If built with appropriate switch, whine when regression-testing
     * conventions for role names are violated.
     */
    #[cfg(ENFORCE_REGRESSION_TEST_NAME_RESTRICTIONS)]
    {
        if pg_sys::libc::strncmp((*stmt).role, c"regress_".as_ptr(), 8) != 0 {
            elog!(
                WARNING,
                "roles created by regression test cases should have names starting with \"regress_\""
            );
        }
    }

    /*
     * Check the pg_authid relation to be certain the role doesn't already
     * exist.
     */
    pg_authid_rel = table_open(AuthIdRelationId as Oid, RowExclusiveLock);
    pg_authid_dsc = RelationGetDescr(pg_authid_rel);

    if OidIsValid(get_role_oid((*stmt).role, true)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!("role \"%s\" already exists", (*stmt).role)
        );
    }

    /* Convert validuntil to internal form */
    if !validUntil.is_null() {
        validUntil_datum = DirectFunctionCall3(
            timestamptz_in,
            CStringGetDatum(validUntil),
            ObjectIdGetDatum(InvalidOid),
            Int32GetDatum(-1),
        );
        validUntil_null = false;
    } else {
        validUntil_datum = 0 as Datum;
        validUntil_null = true;
    }

    /*
     * Call the password checking hook if there is one defined
     */
    if (&raw const check_password_hook).read().is_some() && !password.is_null() {
        (&raw const check_password_hook).read().unwrap_unchecked()(
            (*stmt).role,
            password,
            get_password_type(password),
            validUntil_datum,
            validUntil_null,
        );
    }

    /*
     * Build a tuple to insert
     */
    new_record[(Anum_pg_authid_rolname - 1) as usize] =
        DirectFunctionCall1(namein, CStringGetDatum((*stmt).role));
    new_record[(Anum_pg_authid_rolsuper - 1) as usize] = BoolGetDatum(issuper);
    new_record[(Anum_pg_authid_rolinherit - 1) as usize] = BoolGetDatum(inherit);
    new_record[(Anum_pg_authid_rolcreaterole - 1) as usize] = BoolGetDatum(createrole);
    new_record[(Anum_pg_authid_rolcreatedb - 1) as usize] = BoolGetDatum(createdb);
    new_record[(Anum_pg_authid_rolcanlogin - 1) as usize] = BoolGetDatum(canlogin);
    new_record[(Anum_pg_authid_rolreplication - 1) as usize] = BoolGetDatum(isreplication);
    new_record[(Anum_pg_authid_rolconnlimit - 1) as usize] = Int32GetDatum(connlimit);

    if !password.is_null() {
        let shadow_pass: *mut c_char;
        let mut logdetail: *const c_char = null();

        /*
         * Don't allow an empty password. Libpq treats an empty password the
         * same as no password at all, and won't even try to authenticate. But
         * other clients might, so allowing it would be confusing. By clearing
         * the password when an empty string is specified, the account is
         * consistently locked for all clients.
         *
         * Note that this only covers passwords stored in the database itself.
         * There are also checks in the authentication code, to forbid an
         * empty password from being used with authentication methods that
         * fetch the password from an external system, like LDAP or PAM.
         */
        if *password == 0
            || plain_crypt_verify((*stmt).role, password, c"".as_ptr(), &raw mut logdetail)
                == STATUS_OK
        {
            ereport!(
                NOTICE,
                errmsg!("empty string is not a valid password, clearing password")
            );
            new_record_nulls[(Anum_pg_authid_rolpassword - 1) as usize] = true;
        } else {
            /* Encrypt the password to the requested format. */
            shadow_pass =
                encrypt_password(Password_encryption as PasswordType, (*stmt).role, password);
            new_record[(Anum_pg_authid_rolpassword - 1) as usize] =
                CStringGetTextDatum(shadow_pass);
        }
    } else {
        new_record_nulls[(Anum_pg_authid_rolpassword - 1) as usize] = true;
    }

    new_record[(Anum_pg_authid_rolvaliduntil - 1) as usize] = validUntil_datum;
    new_record_nulls[(Anum_pg_authid_rolvaliduntil - 1) as usize] = validUntil_null;

    new_record[(Anum_pg_authid_rolbypassrls - 1) as usize] = BoolGetDatum(bypassrls);

    /*
     * pg_largeobject_metadata contains pg_authid.oid's, so we use the
     * binary-upgrade override.
     */
    if IsBinaryUpgrade {
        if !OidIsValid(binary_upgrade_next_pg_authid_oid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("pg_authid OID value not set when in binary upgrade mode")
            );
        }

        roleid = binary_upgrade_next_pg_authid_oid;
        binary_upgrade_next_pg_authid_oid = InvalidOid;
    } else {
        roleid = GetNewOidWithIndex(
            pg_authid_rel,
            AuthIdOidIndexId as Oid,
            Anum_pg_authid_oid as AttrNumber,
        );
    }

    new_record[(Anum_pg_authid_oid - 1) as usize] = ObjectIdGetDatum(roleid);

    tuple = heap_form_tuple(
        pg_authid_dsc,
        new_record.as_ptr(),
        new_record_nulls.as_ptr(),
    );

    /*
     * Insert new record in the pg_authid table
     */
    CatalogTupleInsert(pg_authid_rel, tuple);

    /*
     * Advance command counter so we can see new record; else tests in
     * AddRoleMems may fail.
     */
    if !addroleto.is_null() || !adminmembers.is_null() || !rolemembers.is_null() {
        CommandCounterIncrement();
    }

    /* Default grant. */
    InitGrantRoleOptions(&raw mut popt);

    /*
     * Add the new role to the specified existing roles.
     */
    if !addroleto.is_null() {
        let thisrole: *mut RoleSpec = makeNode::<RoleSpec>(T_RoleSpec);
        let thisrole_list: *mut List = list_make1(thisrole);
        let thisrole_oidlist: *mut List = list_make1_oid(roleid);

        (*thisrole).roletype = ROLESPEC_CSTRING;
        (*thisrole).rolename = (*stmt).role;
        (*thisrole).location = -1;

        foreach!(item, addroleto, {
            let oldrole: *mut RoleSpec = *lfirst(item) as *mut RoleSpec;
            let oldroletup: HeapTuple = get_rolespec_tuple(oldrole);
            let oldroleform: Form_pg_authid = GETSTRUCT(oldroletup) as Form_pg_authid;
            let oldroleid: Oid = (*oldroleform).oid;
            let oldrolename: *mut c_char = NameStr(&raw const (*oldroleform).rolname);

            /* can only add this role to roles for which you have rights */
            check_role_membership_authorization(currentUserId, oldroleid, true);
            AddRoleMems(
                currentUserId,
                oldrolename,
                oldroleid,
                thisrole_list,
                thisrole_oidlist,
                InvalidOid,
                &raw mut popt,
            );

            ReleaseSysCache(oldroletup);
        });
    }

    /*
     * If the current user isn't a superuser, make them an admin of the new
     * role so that they can administer the new object they just created.
     * Superusers will be able to do that anyway.
     *
     * The grantor of record for this implicit grant is the bootstrap
     * superuser, which means that the CREATEROLE user cannot revoke the
     * grant. They can however grant the created role back to themselves with
     * different options, since they enjoy ADMIN OPTION on it.
     */
    if !superuser() {
        let current_role: *mut RoleSpec = makeNode::<RoleSpec>(T_RoleSpec);
        /* uninitialized in the C */
        let mut poptself: GrantRoleOptions = GrantRoleOptions {
            specified: 0,
            admin: false,
            inherit: false,
            set: false,
        };
        let memberSpecs: *mut List;
        let memberIds: *mut List = list_make1_oid(currentUserId);

        (*current_role).roletype = ROLESPEC_CURRENT_ROLE;
        (*current_role).location = -1;
        memberSpecs = list_make1(current_role);

        poptself.specified = (GRANT_ROLE_SPECIFIED_ADMIN
            | GRANT_ROLE_SPECIFIED_INHERIT
            | GRANT_ROLE_SPECIFIED_SET) as c_uint;
        poptself.admin = true;
        poptself.inherit = false;
        poptself.set = false;

        AddRoleMems(
            BOOTSTRAP_SUPERUSERID as Oid,
            (*stmt).role,
            roleid,
            memberSpecs,
            memberIds,
            BOOTSTRAP_SUPERUSERID as Oid,
            &raw mut poptself,
        );

        /*
         * We must make the implicit grant visible to the code below, else the
         * additional grants will fail.
         */
        CommandCounterIncrement();

        /*
         * Because of the implicit grant above, a CREATEROLE user who creates
         * a role has the ability to grant that role back to themselves with
         * the INHERIT or SET options, if they wish to inherit the role's
         * privileges or be able to SET ROLE to it. The createrole_self_grant
         * GUC can be used to make this happen automatically. This has no
         * security implications since the same user is able to make the same
         * grant using an explicit GRANT statement; it's just convenient.
         */
        if createrole_self_grant_enabled {
            AddRoleMems(
                currentUserId,
                (*stmt).role,
                roleid,
                memberSpecs,
                memberIds,
                currentUserId,
                &raw mut createrole_self_grant_options,
            );
        }
    }

    /*
     * Add the specified members to this new role. adminmembers get the admin
     * option, rolemembers don't.
     *
     * NB: No permissions check is required here. If you have enough rights to
     * create a role, you can add any members you like.
     */
    AddRoleMems(
        currentUserId,
        (*stmt).role,
        roleid,
        rolemembers,
        roleSpecsToIds(rolemembers),
        InvalidOid,
        &raw mut popt,
    );
    popt.specified |= GRANT_ROLE_SPECIFIED_ADMIN as c_uint;
    popt.admin = true;
    AddRoleMems(
        currentUserId,
        (*stmt).role,
        roleid,
        adminmembers,
        roleSpecsToIds(adminmembers),
        InvalidOid,
        &raw mut popt,
    );

    /* Post creation hook for new role */
    InvokeObjectPostCreateHook(AuthIdRelationId as Oid, roleid, 0);

    /*
     * Close pg_authid, but keep lock till commit.
     */
    table_close(pg_authid_rel, NoLock);

    return roleid;
}

/*
 * ALTER ROLE
 *
 * Note: the rolemembers option accepted here is intended to support the
 * backwards-compatible ALTER GROUP syntax.  Although it will work to say
 * "ALTER ROLE role ROLE rolenames", we don't document it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterRole(pstate: *mut ParseState, stmt: *mut AlterRoleStmt) -> Oid {
    pg_func!(AlterRole);
    let mut new_record: [Datum; Natts_pg_authid as usize] = [0; Natts_pg_authid as usize];
    let mut new_record_nulls: [bool; Natts_pg_authid as usize] = [false; Natts_pg_authid as usize];
    let mut new_record_repl: [bool; Natts_pg_authid as usize] = [false; Natts_pg_authid as usize];
    let pg_authid_rel: Relation;
    let pg_authid_dsc: TupleDesc;
    let tuple: HeapTuple;
    let new_tuple: HeapTuple;
    let authform: Form_pg_authid;
    let mut option: *mut ListCell;
    let rolename: *mut c_char;
    let mut password: *mut c_char = null_mut(); /* user password */
    let mut connlimit: c_int = -1; /* maximum connections allowed */
    let mut validUntil: *mut c_char = null_mut(); /* time the login is valid until */
    let validUntil_datum: Datum; /* same, as timestamptz Datum */
    let mut validUntil_null: bool = false;
    let mut dpassword: *mut DefElem = null_mut();
    let mut dissuper: *mut DefElem = null_mut();
    let mut dinherit: *mut DefElem = null_mut();
    let mut dcreaterole: *mut DefElem = null_mut();
    let mut dcreatedb: *mut DefElem = null_mut();
    let mut dcanlogin: *mut DefElem = null_mut();
    let mut disreplication: *mut DefElem = null_mut();
    let mut dconnlimit: *mut DefElem = null_mut();
    let mut drolemembers: *mut DefElem = null_mut();
    let mut dvalidUntil: *mut DefElem = null_mut();
    let mut dbypassRLS: *mut DefElem = null_mut();
    let roleid: Oid;
    let currentUserId: Oid = GetUserId();
    /* uninitialized in the C */
    let mut popt: GrantRoleOptions = GrantRoleOptions {
        specified: 0,
        admin: false,
        inherit: false,
        set: false,
    };

    check_rolespec_name(
        (*stmt).role,
        gettext(c"Cannot alter reserved roles.".as_ptr()),
    );

    /* Extract options from the statement node tree */
    foreach!(option, (*stmt).options, {
        let defel: *mut DefElem = *lfirst(option) as *mut DefElem;

        if strcmp((*defel).defname, c"password".as_ptr()) == 0 {
            if !dpassword.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            dpassword = defel;
        } else if strcmp((*defel).defname, c"superuser".as_ptr()) == 0 {
            if !dissuper.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            dissuper = defel;
        } else if strcmp((*defel).defname, c"inherit".as_ptr()) == 0 {
            if !dinherit.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            dinherit = defel;
        } else if strcmp((*defel).defname, c"createrole".as_ptr()) == 0 {
            if !dcreaterole.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            dcreaterole = defel;
        } else if strcmp((*defel).defname, c"createdb".as_ptr()) == 0 {
            if !dcreatedb.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            dcreatedb = defel;
        } else if strcmp((*defel).defname, c"canlogin".as_ptr()) == 0 {
            if !dcanlogin.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            dcanlogin = defel;
        } else if strcmp((*defel).defname, c"isreplication".as_ptr()) == 0 {
            if !disreplication.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            disreplication = defel;
        } else if strcmp((*defel).defname, c"connectionlimit".as_ptr()) == 0 {
            if !dconnlimit.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            dconnlimit = defel;
        } else if strcmp((*defel).defname, c"rolemembers".as_ptr()) == 0 && (*stmt).action != 0 {
            if !drolemembers.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            drolemembers = defel;
        } else if strcmp((*defel).defname, c"validUntil".as_ptr()) == 0 {
            if !dvalidUntil.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            dvalidUntil = defel;
        } else if strcmp((*defel).defname, c"bypassrls".as_ptr()) == 0 {
            if !dbypassRLS.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            dbypassRLS = defel;
        } else {
            elog!(ERROR, "option \"%s\" not recognized", (*defel).defname);
        }
    });

    if !dpassword.is_null() && !(*dpassword).arg.is_null() {
        password = strVal((*dpassword).arg);
    }
    if !dconnlimit.is_null() {
        connlimit = intVal((*dconnlimit).arg);
        if connlimit < -1 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("invalid connection limit: %d", connlimit)
            );
        }
    }
    if !dvalidUntil.is_null() {
        validUntil = strVal((*dvalidUntil).arg);
    }

    /*
     * Scan the pg_authid relation to be certain the user exists.
     */
    pg_authid_rel = table_open(AuthIdRelationId as Oid, RowExclusiveLock);
    pg_authid_dsc = RelationGetDescr(pg_authid_rel);

    tuple = get_rolespec_tuple((*stmt).role);
    authform = GETSTRUCT(tuple) as Form_pg_authid;
    rolename = pstrdup(NameStr(&raw const (*authform).rolname));
    roleid = (*authform).oid;

    /* To mess with a superuser in any way you gotta be superuser. */
    if !superuser() && (*authform).rolsuper {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("permission denied to alter role"),
            errdetail!(
                "Only roles with the %s attribute may alter roles with the %s attribute.",
                c"SUPERUSER".as_ptr(),
                c"SUPERUSER".as_ptr()
            )
        );
    }
    if !superuser() && !dissuper.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("permission denied to alter role"),
            errdetail!(
                "Only roles with the %s attribute may change the %s attribute.",
                c"SUPERUSER".as_ptr(),
                c"SUPERUSER".as_ptr()
            )
        );
    }

    /*
     * Most changes to a role require that you both have CREATEROLE privileges
     * and also ADMIN OPTION on the role.
     */
    if !have_createrole_privilege() || !is_admin_of_role(GetUserId(), roleid) {
        /* things an unprivileged user certainly can't do */
        if !dinherit.is_null()
            || !dcreaterole.is_null()
            || !dcreatedb.is_null()
            || !dcanlogin.is_null()
            || !dconnlimit.is_null()
            || !dvalidUntil.is_null()
            || !disreplication.is_null()
            || !dbypassRLS.is_null()
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!("permission denied to alter role"),
                errdetail!(
                    "Only roles with the %s attribute and the %s option on role \"%s\" may alter this role.",
                    c"CREATEROLE".as_ptr(),
                    c"ADMIN".as_ptr(),
                    rolename
                )
            );
        }

        /* an unprivileged user can change their own password */
        if !dpassword.is_null() && roleid != currentUserId {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!("permission denied to alter role"),
                errdetail!(
                    "To change another role's password, the current user must have the %s attribute and the %s option on the role.",
                    c"CREATEROLE".as_ptr(),
                    c"ADMIN".as_ptr()
                )
            );
        }
    } else if !superuser() {
        /*
         * Even if you have both CREATEROLE and ADMIN OPTION on a role, you
         * can only change the CREATEDB, REPLICATION, or BYPASSRLS attributes
         * if they are set for your own role (or you are the superuser).
         */
        if !dcreatedb.is_null() && !have_createdb_privilege() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!("permission denied to alter role"),
                errdetail!(
                    "Only roles with the %s attribute may change the %s attribute.",
                    c"CREATEDB".as_ptr(),
                    c"CREATEDB".as_ptr()
                )
            );
        }
        if !disreplication.is_null() && !has_rolreplication(currentUserId) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!("permission denied to alter role"),
                errdetail!(
                    "Only roles with the %s attribute may change the %s attribute.",
                    c"REPLICATION".as_ptr(),
                    c"REPLICATION".as_ptr()
                )
            );
        }
        if !dbypassRLS.is_null() && !has_bypassrls_privilege(currentUserId) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!("permission denied to alter role"),
                errdetail!(
                    "Only roles with the %s attribute may change the %s attribute.",
                    c"BYPASSRLS".as_ptr(),
                    c"BYPASSRLS".as_ptr()
                )
            );
        }
    }

    /* To add or drop members, you need ADMIN OPTION. */
    if !drolemembers.is_null() && !has_admin_privs_of_role(currentUserId, roleid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("permission denied to alter role"),
            errdetail!(
                "Only roles with the %s option on role \"%s\" may add or drop members.",
                c"ADMIN".as_ptr(),
                rolename
            )
        );
    }

    /* Convert validuntil to internal form */
    if !dvalidUntil.is_null() {
        validUntil_datum = DirectFunctionCall3(
            timestamptz_in,
            CStringGetDatum(validUntil),
            ObjectIdGetDatum(InvalidOid),
            Int32GetDatum(-1),
        );
        validUntil_null = false;
    } else {
        /* fetch existing setting in case hook needs it */
        validUntil_datum = SysCacheGetAttr(
            AUTHNAME,
            tuple,
            Anum_pg_authid_rolvaliduntil as AttrNumber,
            &raw mut validUntil_null,
        );
    }

    /*
     * Call the password checking hook if there is one defined
     */
    if (&raw const check_password_hook).read().is_some() && !password.is_null() {
        (&raw const check_password_hook).read().unwrap_unchecked()(
            rolename,
            password,
            get_password_type(password),
            validUntil_datum,
            validUntil_null,
        );
    }

    /*
     * Build an updated tuple, perusing the information just obtained
     */

    /*
     * issuper/createrole/etc
     */
    if !dissuper.is_null() {
        let should_be_super: bool = boolVal((*dissuper).arg);

        if !should_be_super && roleid == BOOTSTRAP_SUPERUSERID as Oid {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("permission denied to alter role"),
                errdetail!(
                    "The bootstrap superuser must have the %s attribute.",
                    c"SUPERUSER".as_ptr()
                )
            );
        }

        new_record[(Anum_pg_authid_rolsuper - 1) as usize] = BoolGetDatum(should_be_super);
        new_record_repl[(Anum_pg_authid_rolsuper - 1) as usize] = true;
    }

    if !dinherit.is_null() {
        new_record[(Anum_pg_authid_rolinherit - 1) as usize] =
            BoolGetDatum(boolVal((*dinherit).arg));
        new_record_repl[(Anum_pg_authid_rolinherit - 1) as usize] = true;
    }

    if !dcreaterole.is_null() {
        new_record[(Anum_pg_authid_rolcreaterole - 1) as usize] =
            BoolGetDatum(boolVal((*dcreaterole).arg));
        new_record_repl[(Anum_pg_authid_rolcreaterole - 1) as usize] = true;
    }

    if !dcreatedb.is_null() {
        new_record[(Anum_pg_authid_rolcreatedb - 1) as usize] =
            BoolGetDatum(boolVal((*dcreatedb).arg));
        new_record_repl[(Anum_pg_authid_rolcreatedb - 1) as usize] = true;
    }

    if !dcanlogin.is_null() {
        new_record[(Anum_pg_authid_rolcanlogin - 1) as usize] =
            BoolGetDatum(boolVal((*dcanlogin).arg));
        new_record_repl[(Anum_pg_authid_rolcanlogin - 1) as usize] = true;
    }

    if !disreplication.is_null() {
        new_record[(Anum_pg_authid_rolreplication - 1) as usize] =
            BoolGetDatum(boolVal((*disreplication).arg));
        new_record_repl[(Anum_pg_authid_rolreplication - 1) as usize] = true;
    }

    if !dconnlimit.is_null() {
        new_record[(Anum_pg_authid_rolconnlimit - 1) as usize] = Int32GetDatum(connlimit);
        new_record_repl[(Anum_pg_authid_rolconnlimit - 1) as usize] = true;
    }

    /* password */
    if !password.is_null() {
        let shadow_pass: *mut c_char;
        let mut logdetail: *const c_char = null();

        /* Like in CREATE USER, don't allow an empty password. */
        if *password == 0
            || plain_crypt_verify(rolename, password, c"".as_ptr(), &raw mut logdetail) == STATUS_OK
        {
            ereport!(
                NOTICE,
                errmsg!("empty string is not a valid password, clearing password")
            );
            new_record_nulls[(Anum_pg_authid_rolpassword - 1) as usize] = true;
        } else {
            /* Encrypt the password to the requested format. */
            shadow_pass = encrypt_password(Password_encryption as PasswordType, rolename, password);
            new_record[(Anum_pg_authid_rolpassword - 1) as usize] =
                CStringGetTextDatum(shadow_pass);
        }
        new_record_repl[(Anum_pg_authid_rolpassword - 1) as usize] = true;
    }

    /* unset password */
    if !dpassword.is_null() && (*dpassword).arg.is_null() {
        new_record_repl[(Anum_pg_authid_rolpassword - 1) as usize] = true;
        new_record_nulls[(Anum_pg_authid_rolpassword - 1) as usize] = true;
    }

    /* valid until */
    new_record[(Anum_pg_authid_rolvaliduntil - 1) as usize] = validUntil_datum;
    new_record_nulls[(Anum_pg_authid_rolvaliduntil - 1) as usize] = validUntil_null;
    new_record_repl[(Anum_pg_authid_rolvaliduntil - 1) as usize] = true;

    if !dbypassRLS.is_null() {
        new_record[(Anum_pg_authid_rolbypassrls - 1) as usize] =
            BoolGetDatum(boolVal((*dbypassRLS).arg));
        new_record_repl[(Anum_pg_authid_rolbypassrls - 1) as usize] = true;
    }

    new_tuple = heap_modify_tuple(
        tuple,
        pg_authid_dsc,
        new_record.as_ptr(),
        new_record_nulls.as_ptr(),
        new_record_repl.as_ptr(),
    );
    CatalogTupleUpdate(pg_authid_rel, &raw mut (*tuple).t_self, new_tuple);

    InvokeObjectPostAlterHook(AuthIdRelationId as Oid, roleid, 0);

    ReleaseSysCache(tuple);
    heap_freetuple(new_tuple);

    InitGrantRoleOptions(&raw mut popt);

    /*
     * Advance command counter so we can see new record; else tests in
     * AddRoleMems may fail.
     */
    if !drolemembers.is_null() {
        let rolemembers: *mut List = (*drolemembers).arg as *mut List;

        CommandCounterIncrement();

        if (*stmt).action == 1 {
            /* add members to role */
            AddRoleMems(
                currentUserId,
                rolename,
                roleid,
                rolemembers,
                roleSpecsToIds(rolemembers),
                InvalidOid,
                &raw mut popt,
            );
        } else if (*stmt).action == -1 {
            /* drop members from role */
            DelRoleMems(
                currentUserId,
                rolename,
                roleid,
                rolemembers,
                roleSpecsToIds(rolemembers),
                InvalidOid,
                &raw mut popt,
                DROP_RESTRICT,
            );
        }
    }

    /*
     * Close pg_authid, but keep lock till commit.
     */
    table_close(pg_authid_rel, NoLock);

    return roleid;
}

/*
 * ALTER ROLE ... SET
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterRoleSet(stmt: *mut AlterRoleSetStmt) -> Oid {
    pg_func!(AlterRoleSet);
    let roletuple: HeapTuple;
    let roleform: Form_pg_authid;
    let mut databaseid: Oid = InvalidOid;
    let mut roleid: Oid = InvalidOid;

    if !(*stmt).role.is_null() {
        check_rolespec_name(
            (*stmt).role,
            gettext(c"Cannot alter reserved roles.".as_ptr()),
        );

        roletuple = get_rolespec_tuple((*stmt).role);
        roleform = GETSTRUCT(roletuple) as Form_pg_authid;
        roleid = (*roleform).oid;

        /*
         * Obtain a lock on the role and make sure it didn't go away in the
         * meantime.
         */
        shdepLockAndCheckObject(AuthIdRelationId as Oid, roleid);

        /*
         * To mess with a superuser you gotta be superuser; otherwise you need
         * CREATEROLE plus admin option on the target role; unless you're just
         * trying to change your own settings
         */
        if (*roleform).rolsuper {
            if !superuser() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                    errmsg!("permission denied to alter role"),
                    errdetail!(
                        "Only roles with the %s attribute may alter roles with the %s attribute.",
                        c"SUPERUSER".as_ptr(),
                        c"SUPERUSER".as_ptr()
                    )
                );
            }
        } else {
            if (!have_createrole_privilege() || !is_admin_of_role(GetUserId(), roleid))
                && roleid != GetUserId()
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                    errmsg!("permission denied to alter role"),
                    errdetail!(
                        "Only roles with the %s attribute and the %s option on role \"%s\" may alter this role.",
                        c"CREATEROLE".as_ptr(),
                        c"ADMIN".as_ptr(),
                        NameStr(&raw const (*roleform).rolname)
                    )
                );
            }
        }

        ReleaseSysCache(roletuple);
    }

    /* look up and lock the database, if specified */
    if !(*stmt).database.is_null() {
        databaseid = get_database_oid((*stmt).database, false);
        shdepLockAndCheckObject(DatabaseRelationId as Oid, databaseid);

        if (*stmt).role.is_null() {
            /*
             * If no role is specified, then this is effectively the same as
             * ALTER DATABASE ... SET, so use the same permission check.
             */
            if !object_ownercheck(DatabaseRelationId as Oid, databaseid, GetUserId()) {
                aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_DATABASE, (*stmt).database);
            }
        }
    }

    if (*stmt).role.is_null() && (*stmt).database.is_null() {
        /* Must be superuser to alter settings globally. */
        if !superuser() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!("permission denied to alter setting"),
                errdetail!(
                    "Only roles with the %s attribute may alter settings globally.",
                    c"SUPERUSER".as_ptr()
                )
            );
        }
    }

    AlterSetting(databaseid, roleid, (*stmt).setstmt);

    return roleid;
}

/*
 * DROP ROLE
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DropRole(stmt: *mut DropRoleStmt) {
    pg_func!(DropRole);
    let pg_authid_rel: Relation;
    let pg_auth_members_rel: Relation;
    let mut item: *mut ListCell;
    let mut role_oids: *mut List = NIL;

    if !have_createrole_privilege() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("permission denied to drop role"),
            errdetail!(
                "Only roles with the %s attribute and the %s option on the target roles may drop roles.",
                c"CREATEROLE".as_ptr(),
                c"ADMIN".as_ptr()
            )
        );
    }

    /*
     * Scan the pg_authid relation to find the Oid of the role(s) to be
     * deleted and perform preliminary permissions and sanity checks.
     */
    pg_authid_rel = table_open(AuthIdRelationId as Oid, RowExclusiveLock);
    pg_auth_members_rel = table_open(AuthMemRelationId as Oid, RowExclusiveLock);

    foreach!(item, (*stmt).roles, {
        let rolspec: *mut RoleSpec = *lfirst(item) as *mut RoleSpec;
        let role: *mut c_char;
        let tuple: HeapTuple;
        let mut tmp_tuple: HeapTuple;
        let roleform: Form_pg_authid;
        let mut scankey: MaybeUninit<ScanKeyData> = MaybeUninit::uninit();
        let mut sscan: SysScanDesc;
        let roleid: Oid;

        if (*rolspec).roletype != ROLESPEC_CSTRING {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("cannot use special role specifier in DROP ROLE")
            );
        }
        role = (*rolspec).rolename;

        tuple = SearchSysCache1(AUTHNAME, PointerGetDatum(role));
        if !HeapTupleIsValid(tuple) {
            if !(*stmt).missing_ok {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_OBJECT),
                    errmsg!("role \"%s\" does not exist", role)
                );
            } else {
                ereport!(
                    NOTICE,
                    errmsg!("role \"%s\" does not exist, skipping", role)
                );
            }

            continue;
        }

        roleform = GETSTRUCT(tuple) as Form_pg_authid;
        roleid = (*roleform).oid;

        if roleid == GetUserId() {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_IN_USE),
                errmsg!("current user cannot be dropped")
            );
        }
        if roleid == GetOuterUserId() {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_IN_USE),
                errmsg!("current user cannot be dropped")
            );
        }
        if roleid == GetSessionUserId() {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_IN_USE),
                errmsg!("session user cannot be dropped")
            );
        }

        /*
         * For safety's sake, we allow createrole holders to drop ordinary
         * roles but not superuser roles, and only if they also have ADMIN
         * OPTION.
         */
        if (*roleform).rolsuper && !superuser() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!("permission denied to drop role"),
                errdetail!(
                    "Only roles with the %s attribute may drop roles with the %s attribute.",
                    c"SUPERUSER".as_ptr(),
                    c"SUPERUSER".as_ptr()
                )
            );
        }
        if !is_admin_of_role(GetUserId(), roleid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!("permission denied to drop role"),
                errdetail!(
                    "Only roles with the %s attribute and the %s option on role \"%s\" may drop this role.",
                    c"CREATEROLE".as_ptr(),
                    c"ADMIN".as_ptr(),
                    NameStr(&raw const (*roleform).rolname)
                )
            );
        }

        /* DROP hook for the role being removed */
        InvokeObjectDropHook(AuthIdRelationId as Oid, roleid, 0);

        /* Don't leak the syscache tuple */
        ReleaseSysCache(tuple);

        /*
         * Lock the role, so nobody can add dependencies to her while we drop
         * her.  We keep the lock until the end of transaction.
         */
        LockSharedObject(AuthIdRelationId as Oid, roleid, 0, AccessExclusiveLock);

        /*
         * If there is a pg_auth_members entry that has one of the roles to be
         * dropped as the roleid or member, it should be silently removed, but
         * if there is a pg_auth_members entry that has one of the roles to be
         * dropped as the grantor, the operation should fail.
         *
         * It's possible, however, that a single pg_auth_members entry could
         * fall into multiple categories - e.g. the user could do "GRANT foo
         * TO bar GRANTED BY baz" and then "DROP ROLE baz, bar". We want such
         * an operation to succeed regardless of the order in which the
         * to-be-dropped roles are passed to DROP ROLE.
         *
         * To make that work, we remove all pg_auth_members entries that can
         * be silently removed in this loop, and then below we'll make a
         * second pass over the list of roles to be removed and check for any
         * remaining dependencies.
         */
        ScanKeyInit(
            scankey.as_mut_ptr(),
            Anum_pg_auth_members_roleid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(roleid),
        );

        sscan = systable_beginscan(
            pg_auth_members_rel,
            AuthMemRoleMemIndexId as Oid,
            true,
            null_mut(),
            1,
            scankey.as_mut_ptr(),
        );

        loop {
            tmp_tuple = systable_getnext(sscan);
            if !HeapTupleIsValid(tmp_tuple) {
                break;
            }
            let authmem_form: Form_pg_auth_members;

            authmem_form = GETSTRUCT(tmp_tuple) as Form_pg_auth_members;
            deleteSharedDependencyRecordsFor(AuthMemRelationId as Oid, (*authmem_form).oid, 0);
            CatalogTupleDelete(pg_auth_members_rel, &raw mut (*tmp_tuple).t_self);
        }

        systable_endscan(sscan);

        ScanKeyInit(
            scankey.as_mut_ptr(),
            Anum_pg_auth_members_member as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(roleid),
        );

        sscan = systable_beginscan(
            pg_auth_members_rel,
            AuthMemMemRoleIndexId as Oid,
            true,
            null_mut(),
            1,
            scankey.as_mut_ptr(),
        );

        loop {
            tmp_tuple = systable_getnext(sscan);
            if !HeapTupleIsValid(tmp_tuple) {
                break;
            }
            let authmem_form: Form_pg_auth_members;

            authmem_form = GETSTRUCT(tmp_tuple) as Form_pg_auth_members;
            deleteSharedDependencyRecordsFor(AuthMemRelationId as Oid, (*authmem_form).oid, 0);
            CatalogTupleDelete(pg_auth_members_rel, &raw mut (*tmp_tuple).t_self);
        }

        systable_endscan(sscan);

        /*
         * Advance command counter so that later iterations of this loop will
         * see the changes already made.  This is essential if, for example,
         * we are trying to drop both a role and one of its direct members ---
         * we'll get an error if we try to delete the linking pg_auth_members
         * tuple twice.  (We do not need a CCI between the two delete loops
         * above, because it's not allowed for a role to directly contain
         * itself.)
         */
        CommandCounterIncrement();

        /* Looks tentatively OK, add it to the list if not there yet. */
        role_oids = list_append_unique_oid(role_oids, roleid);
    });

    /*
     * Second pass over the roles to be removed.
     */
    foreach!(item, role_oids, {
        let roleid: Oid = lfirst_oid(item);
        let tuple: HeapTuple;
        let roleform: Form_pg_authid;
        let mut detail: *mut c_char = null_mut();
        let mut detail_log: *mut c_char = null_mut();

        /*
         * Re-find the pg_authid tuple.
         *
         * Since we've taken a lock on the role OID, it shouldn't be possible
         * for the tuple to have been deleted -- or for that matter updated --
         * unless the user is manually modifying the system catalogs.
         */
        tuple = SearchSysCache1(AUTHOID, ObjectIdGetDatum(roleid));
        if !HeapTupleIsValid(tuple) {
            elog!(ERROR, "could not find tuple for role %u", roleid);
        }
        roleform = GETSTRUCT(tuple) as Form_pg_authid;

        /*
         * Check for pg_shdepend entries depending on this role.
         *
         * This needs to happen after we've completed removing any
         * pg_auth_members entries that can be removed silently, in order to
         * avoid spurious failures. See notes above for more details.
         */
        if checkSharedDependencies(
            AuthIdRelationId as Oid,
            roleid,
            &raw mut detail,
            &raw mut detail_log,
        ) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DEPENDENT_OBJECTS_STILL_EXIST),
                errmsg!(
                    "role \"%s\" cannot be dropped because some objects depend on it",
                    NameStr(&raw const (*roleform).rolname)
                ),
                errdetail_internal!("%s", detail),
                errdetail_log!("%s", detail_log)
            );
        }

        /*
         * Remove the role from the pg_authid table
         */
        CatalogTupleDelete(pg_authid_rel, &raw mut (*tuple).t_self);

        ReleaseSysCache(tuple);

        /*
         * Remove any comments or security labels on this role.
         */
        DeleteSharedComments(roleid, AuthIdRelationId as Oid);
        DeleteSharedSecurityLabel(roleid, AuthIdRelationId as Oid);

        /*
         * Remove settings for this role.
         */
        DropSetting(InvalidOid, roleid);
    });

    /*
     * Now we can clean up; but keep locks until commit.
     */
    table_close(pg_auth_members_rel, NoLock);
    table_close(pg_authid_rel, NoLock);
}

/*
 * Rename role
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RenameRole(
    oldname: *const c_char,
    newname: *const c_char,
) -> ObjectAddress {
    pg_func!(RenameRole);
    let oldtuple: HeapTuple;
    let newtuple: HeapTuple;
    let dsc: TupleDesc;
    let rel: Relation;
    let datum: Datum;
    let mut isnull: bool = false;
    /* uninitialized in the C */
    let mut repl_val: [Datum; Natts_pg_authid as usize] = [0; Natts_pg_authid as usize];
    /* uninitialized in the C */
    let mut repl_null: [bool; Natts_pg_authid as usize] = [false; Natts_pg_authid as usize];
    /* uninitialized in the C */
    let mut repl_repl: [bool; Natts_pg_authid as usize] = [false; Natts_pg_authid as usize];
    let mut i: c_int;
    let roleid: Oid;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let authform: Form_pg_authid;

    /* Report error if name has \n or \r character. */
    if !strpbrk(newname, c"\n\r".as_ptr()).is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "role name \"%s\" contains a newline or carriage return character",
                newname
            )
        );
    }

    rel = table_open(AuthIdRelationId as Oid, RowExclusiveLock);
    dsc = RelationGetDescr(rel);

    oldtuple = SearchSysCache1(AUTHNAME, CStringGetDatum(oldname));
    if !HeapTupleIsValid(oldtuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("role \"%s\" does not exist", oldname)
        );
    }

    /*
     * XXX Client applications probably store the session user somewhere, so
     * renaming it could cause confusion.  On the other hand, there may not be
     * an actual problem besides a little confusion, so think about this and
     * decide.  Same for SET ROLE ... we don't restrict renaming the current
     * effective userid, though.
     */

    authform = GETSTRUCT(oldtuple) as Form_pg_authid;
    roleid = (*authform).oid;

    if roleid == GetSessionUserId() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("session user cannot be renamed")
        );
    }
    if roleid == GetOuterUserId() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("current user cannot be renamed")
        );
    }

    /*
     * Check that the user is not trying to rename a system role and not
     * trying to rename a role into the reserved "pg_" namespace.
     */
    if IsReservedName(NameStr(&raw const (*authform).rolname)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_RESERVED_NAME),
            errmsg!(
                "role name \"%s\" is reserved",
                NameStr(&raw const (*authform).rolname)
            ),
            errdetail!("Role names starting with \"pg_\" are reserved.")
        );
    }

    if IsReservedName(newname) {
        ereport!(
            ERROR,
            errcode(ERRCODE_RESERVED_NAME),
            errmsg!("role name \"%s\" is reserved", newname),
            errdetail!("Role names starting with \"pg_\" are reserved.")
        );
    }

    /*
     * If built with appropriate switch, whine when regression-testing
     * conventions for role names are violated.
     */
    #[cfg(ENFORCE_REGRESSION_TEST_NAME_RESTRICTIONS)]
    {
        if pg_sys::libc::strncmp(newname, c"regress_".as_ptr(), 8) != 0 {
            elog!(
                WARNING,
                "roles created by regression test cases should have names starting with \"regress_\""
            );
        }
    }

    /* make sure the new name doesn't exist */
    if SearchSysCacheExists1(AUTHNAME, CStringGetDatum(newname)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!("role \"%s\" already exists", newname)
        );
    }

    /*
     * Only superusers can mess with superusers. Otherwise, a user with
     * CREATEROLE can rename a role for which they have ADMIN OPTION.
     */
    if (*authform).rolsuper {
        if !superuser() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!("permission denied to rename role"),
                errdetail!(
                    "Only roles with the %s attribute may rename roles with the %s attribute.",
                    c"SUPERUSER".as_ptr(),
                    c"SUPERUSER".as_ptr()
                )
            );
        }
    } else {
        if !have_createrole_privilege() || !is_admin_of_role(GetUserId(), roleid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!("permission denied to rename role"),
                errdetail!(
                    "Only roles with the %s attribute and the %s option on role \"%s\" may rename this role.",
                    c"CREATEROLE".as_ptr(),
                    c"ADMIN".as_ptr(),
                    NameStr(&raw const (*authform).rolname)
                )
            );
        }
    }

    /* OK, construct the modified tuple */
    i = 0;
    while i < Natts_pg_authid {
        /* i < Natts_pg_authid, the array's length */
        repl_repl[i as usize] = false;
        i += 1;
    }

    repl_repl[(Anum_pg_authid_rolname - 1) as usize] = true;
    repl_val[(Anum_pg_authid_rolname - 1) as usize] =
        DirectFunctionCall1(namein, CStringGetDatum(newname));
    repl_null[(Anum_pg_authid_rolname - 1) as usize] = false;

    datum = heap_getattr(oldtuple, Anum_pg_authid_rolpassword, dsc, &raw mut isnull);

    if !isnull && get_password_type(TextDatumGetCString(datum)) == PASSWORD_TYPE_MD5 {
        /* MD5 uses the username as salt, so just clear it on a rename */
        repl_repl[(Anum_pg_authid_rolpassword - 1) as usize] = true;
        repl_null[(Anum_pg_authid_rolpassword - 1) as usize] = true;

        ereport!(
            NOTICE,
            errmsg!("MD5 password cleared because of role rename")
        );
    }

    newtuple = heap_modify_tuple(
        oldtuple,
        dsc,
        repl_val.as_ptr(),
        repl_null.as_ptr(),
        repl_repl.as_ptr(),
    );
    CatalogTupleUpdate(rel, &raw mut (*oldtuple).t_self, newtuple);

    InvokeObjectPostAlterHook(AuthIdRelationId as Oid, roleid, 0);

    ObjectAddressSet(&raw mut address, AuthIdRelationId as Oid, roleid);

    ReleaseSysCache(oldtuple);

    /*
     * Close pg_authid, but keep lock till commit.
     */
    table_close(rel, NoLock);

    return address;
}

/*
 * GrantRoleStmt
 *
 * Grant/Revoke roles to/from roles
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GrantRole(pstate: *mut ParseState, stmt: *mut GrantRoleStmt) {
    pg_func!(GrantRole);
    let pg_authid_rel: Relation;
    let grantor: Oid;
    let grantee_ids: *mut List;
    let mut item: *mut ListCell;
    /* uninitialized in the C */
    let mut popt: GrantRoleOptions = GrantRoleOptions {
        specified: 0,
        admin: false,
        inherit: false,
        set: false,
    };
    let currentUserId: Oid = GetUserId();

    /* Parse options list. */
    InitGrantRoleOptions(&raw mut popt);
    foreach!(item, (*stmt).opt, {
        let opt: *mut DefElem = *lfirst(item) as *mut DefElem;
        let optval: *mut c_char = defGetString(opt);

        if strcmp((*opt).defname, c"admin".as_ptr()) == 0 {
            popt.specified |= GRANT_ROLE_SPECIFIED_ADMIN as c_uint;

            if parse_bool(optval, &raw mut popt.admin) {
                continue;
            }
        } else if strcmp((*opt).defname, c"inherit".as_ptr()) == 0 {
            popt.specified |= GRANT_ROLE_SPECIFIED_INHERIT as c_uint;
            if parse_bool(optval, &raw mut popt.inherit) {
                continue;
            }
        } else if strcmp((*opt).defname, c"set".as_ptr()) == 0 {
            popt.specified |= GRANT_ROLE_SPECIFIED_SET as c_uint;
            if parse_bool(optval, &raw mut popt.set) {
                continue;
            }
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("unrecognized role option \"%s\"", (*opt).defname),
                parser_errposition(pstate, (*opt).location)
            );
        }

        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "unrecognized value for role option \"%s\": \"%s\"",
                (*opt).defname,
                optval
            ),
            parser_errposition(pstate, (*opt).location)
        );
    });

    /* Lookup OID of grantor, if specified. */
    if !(*stmt).grantor.is_null() {
        grantor = get_rolespec_oid((*stmt).grantor, false);
    } else {
        grantor = InvalidOid;
    }

    grantee_ids = roleSpecsToIds((*stmt).grantee_roles);

    /* AccessShareLock is enough since we aren't modifying pg_authid */
    pg_authid_rel = table_open(AuthIdRelationId as Oid, AccessShareLock);

    /*
     * Step through all of the granted roles and add, update, or remove
     * entries in pg_auth_members as appropriate. If stmt->is_grant is true,
     * we are adding new grants or, if they already exist, updating options on
     * those grants. If stmt->is_grant is false, we are revoking grants or
     * removing options from them.
     */
    foreach!(item, (*stmt).granted_roles, {
        let priv_: *mut AccessPriv = *lfirst(item) as *mut AccessPriv;
        let rolename: *mut c_char = (*priv_).priv_name;
        let roleid: Oid;

        /* Must reject priv(columns) and ALL PRIVILEGES(columns) */
        if rolename.is_null() || (*priv_).cols != NIL {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_GRANT_OPERATION),
                errmsg!("column names cannot be included in GRANT/REVOKE ROLE")
            );
        }

        roleid = get_role_oid(rolename, false);
        check_role_membership_authorization(currentUserId, roleid, (*stmt).is_grant);
        if (*stmt).is_grant {
            AddRoleMems(
                currentUserId,
                rolename,
                roleid,
                (*stmt).grantee_roles,
                grantee_ids,
                grantor,
                &raw mut popt,
            );
        } else {
            DelRoleMems(
                currentUserId,
                rolename,
                roleid,
                (*stmt).grantee_roles,
                grantee_ids,
                grantor,
                &raw mut popt,
                (*stmt).behavior,
            );
        }
    });

    /*
     * Close pg_authid, but keep lock till commit.
     */
    table_close(pg_authid_rel, NoLock);
}

/*
 * DropOwnedObjects
 *
 * Drop the objects owned by a given list of roles.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DropOwnedObjects(stmt: *mut DropOwnedStmt) {
    pg_func!(DropOwnedObjects);
    let role_ids: *mut List = roleSpecsToIds((*stmt).roles);
    let mut cell: *mut ListCell;

    /* Check privileges */
    foreach!(cell, role_ids, {
        let roleid: Oid = lfirst_oid(cell);

        if !has_privs_of_role(GetUserId(), roleid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!("permission denied to drop objects"),
                errdetail!(
                    "Only roles with privileges of role \"%s\" may drop objects owned by it.",
                    GetUserNameFromId(roleid, false)
                )
            );
        }
    });

    /* Ok, do it */
    shdepDropOwned(role_ids, (*stmt).behavior);
}

/*
 * ReassignOwnedObjects
 *
 * Give the objects owned by a given list of roles away to another user.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReassignOwnedObjects(stmt: *mut ReassignOwnedStmt) {
    pg_func!(ReassignOwnedObjects);
    let role_ids: *mut List = roleSpecsToIds((*stmt).roles);
    let mut cell: *mut ListCell;
    let newrole: Oid;

    /* Check privileges */
    foreach!(cell, role_ids, {
        let roleid: Oid = lfirst_oid(cell);

        if !has_privs_of_role(GetUserId(), roleid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!("permission denied to reassign objects"),
                errdetail!(
                    "Only roles with privileges of role \"%s\" may reassign objects owned by it.",
                    GetUserNameFromId(roleid, false)
                )
            );
        }
    });

    /* Must be able to become the new owner, as for ALTER ... OWNER TO */
    newrole = get_rolespec_oid((*stmt).newrole, false);
    check_can_set_role(GetUserId(), newrole);

    /* Ok, do it */
    shdepReassignOwned(role_ids, newrole);
}

/*
 * roleSpecsToIds
 *
 * Given a list of RoleSpecs, generate a list of role OIDs in the same order.
 *
 * ROLESPEC_PUBLIC is not allowed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn roleSpecsToIds(memberNames: *mut List) -> *mut List {
    let mut result: *mut List = NIL;
    let mut l: *mut ListCell;

    foreach!(l, memberNames, {
        let rolespec: *mut RoleSpec = lfirst_node(T_RoleSpec, l);
        let roleid: Oid;

        roleid = get_rolespec_oid(rolespec, false);
        result = lappend_oid(result, roleid);
    });
    return result;
}

/*
 * AddRoleMems -- Add given members to the specified role
 *
 * currentUserId: OID of role performing the operation
 * rolename: name of role to add to (used only for error messages)
 * roleid: OID of role to add to
 * memberSpecs: list of RoleSpec of roles to add (used only for error messages)
 * memberIds: OIDs of roles to add
 * grantorId: OID that should be recorded as having granted the membership
 * (InvalidOid if not set explicitly)
 * popt: information about grant options
 */
unsafe fn AddRoleMems(
    currentUserId: Oid,
    rolename: *const c_char,
    roleid: Oid,
    memberSpecs: *mut List,
    memberIds: *mut List,
    mut grantorId: Oid,
    popt: *mut GrantRoleOptions,
) {
    pg_func!(AddRoleMems);
    let pg_authmem_rel: Relation;
    let pg_authmem_dsc: TupleDesc;
    let mut specitem: *mut ListCell;
    let mut iditem: *mut ListCell;

    Assert!(list_length(memberSpecs) == list_length(memberIds));

    /* Validate grantor (and resolve implicit grantor if not specified). */
    grantorId = check_role_grantor(currentUserId, roleid, grantorId, true);

    pg_authmem_rel = table_open(AuthMemRelationId as Oid, RowExclusiveLock);
    pg_authmem_dsc = RelationGetDescr(pg_authmem_rel);

    /*
     * Only allow changes to this role by one backend at a time, so that we
     * can check integrity constraints like the lack of circular ADMIN OPTION
     * grants without fear of race conditions.
     */
    LockSharedObject(AuthIdRelationId as Oid, roleid, 0, ShareUpdateExclusiveLock);

    /* Preliminary sanity checks. */
    forboth!(specitem, memberSpecs, iditem, memberIds, {
        let memberRole: *mut RoleSpec = lfirst_node(T_RoleSpec, specitem);
        let memberid: Oid = lfirst_oid(iditem);

        /*
         * pg_database_owner is never a role member.  Lifting this restriction
         * would require a policy decision about membership loops.  One could
         * prevent loops, which would include making "ALTER DATABASE x OWNER
         * TO proposed_datdba" fail if is_member_of_role(pg_database_owner,
         * proposed_datdba).  Hence, gaining a membership could reduce what a
         * role could do.  Alternately, one could allow these memberships to
         * complete loops.  A role could then have actual WITH ADMIN OPTION on
         * itself, prompting a decision about is_admin_of_role() treatment of
         * the case.
         *
         * Lifting this restriction also has policy implications for ownership
         * of shared objects (databases and tablespaces).  We allow such
         * ownership, but we might find cause to ban it in the future.
         * Designing such a ban would more troublesome if the design had to
         * address pg_database_owner being a member of role FOO that owns a
         * shared object.  (The effect of such ownership is that any owner of
         * another database can act as the owner of affected shared objects.)
         */
        if memberid == ROLE_PG_DATABASE_OWNER as Oid {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "role \"%s\" cannot be a member of any role",
                    get_rolespec_name(memberRole)
                )
            );
        }

        /*
         * Refuse creation of membership loops, including the trivial case
         * where a role is made a member of itself.  We do this by checking to
         * see if the target role is already a member of the proposed member
         * role.  We have to ignore possible superuserness, however, else we
         * could never grant membership in a superuser-privileged role.
         */
        if is_member_of_role_nosuper(roleid, memberid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_GRANT_OPERATION),
                errmsg!(
                    "role \"%s\" is a member of role \"%s\"",
                    rolename,
                    get_rolespec_name(memberRole)
                )
            );
        }
    });

    /*
     * Disallow attempts to grant ADMIN OPTION back to a user who granted it
     * to you, similar to what check_circularity does for ACLs. We want the
     * chains of grants to remain acyclic, so that it's always possible to use
     * REVOKE .. CASCADE to clean up all grants that depend on the one being
     * revoked.
     *
     * NB: This check might look redundant with the check for membership loops
     * above, but it isn't. That's checking for role-member loop (e.g. A is a
     * member of B and B is a member of A) while this is checking for a
     * member-grantor loop (e.g. A gave ADMIN OPTION on X to B and now B, who
     * has no other source of ADMIN OPTION on X, tries to give ADMIN OPTION on
     * X back to A).
     */
    if (*popt).admin && grantorId != BOOTSTRAP_SUPERUSERID as Oid {
        let memlist: *mut CatCList;
        let actions: *mut RevokeRoleGrantAction;
        let mut i: c_int;

        /* Get the list of members for this role. */
        memlist = SearchSysCacheList1(AUTHMEMROLEMEM, ObjectIdGetDatum(roleid));

        /*
         * Figure out what would happen if we removed all existing grants to
         * every role to which we've been asked to make a new grant.
         */
        actions = initialize_revoke_actions(memlist);
        foreach!(iditem, memberIds, {
            let memberid: Oid = lfirst_oid(iditem);

            if memberid == BOOTSTRAP_SUPERUSERID as Oid {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_GRANT_OPERATION),
                    errmsg!(
                        "%s option cannot be granted back to your own grantor",
                        c"ADMIN".as_ptr()
                    )
                );
            }
            plan_member_revoke(memlist, actions, memberid);
        });

        /*
         * If the result would be that the grantor role would no longer have
         * the ability to perform the grant, then the proposed grant would
         * create a circularity.
         */
        i = 0;
        while i < (*memlist).n_members {
            let authmem_tuple: HeapTuple;
            let authmem_form: Form_pg_auth_members;

            /* &memlist->members[i]->tuple */
            authmem_tuple = &raw mut (**(*memlist).members.as_ptr().add(i as usize)).tuple;
            authmem_form = GETSTRUCT(authmem_tuple) as Form_pg_auth_members;

            if *actions.add(i as usize) == RRG_NOOP
                && (*authmem_form).member == grantorId
                && (*authmem_form).admin_option
            {
                break;
            }
            i += 1;
        }
        if i >= (*memlist).n_members {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_GRANT_OPERATION),
                errmsg!(
                    "%s option cannot be granted back to your own grantor",
                    c"ADMIN".as_ptr()
                )
            );
        }

        ReleaseSysCacheList(memlist);
    }

    /* Now perform the catalog updates. */
    forboth!(specitem, memberSpecs, iditem, memberIds, {
        let memberRole: *mut RoleSpec = lfirst_node(T_RoleSpec, specitem);
        let memberid: Oid = lfirst_oid(iditem);
        let authmem_tuple: HeapTuple;
        let tuple: HeapTuple;
        let mut new_record: [Datum; Natts_pg_auth_members as usize] =
            [0; Natts_pg_auth_members as usize];
        let new_record_nulls: [bool; Natts_pg_auth_members as usize] =
            [false; Natts_pg_auth_members as usize];
        let mut new_record_repl: [bool; Natts_pg_auth_members as usize] =
            [false; Natts_pg_auth_members as usize];

        /* Common initialization for possible insert or update */
        new_record[(Anum_pg_auth_members_roleid - 1) as usize] = ObjectIdGetDatum(roleid);
        new_record[(Anum_pg_auth_members_member - 1) as usize] = ObjectIdGetDatum(memberid);
        new_record[(Anum_pg_auth_members_grantor - 1) as usize] = ObjectIdGetDatum(grantorId);

        /* Find any existing tuple */
        authmem_tuple = SearchSysCache3(
            AUTHMEMROLEMEM,
            ObjectIdGetDatum(roleid),
            ObjectIdGetDatum(memberid),
            ObjectIdGetDatum(grantorId),
        );

        /*
         * If we found a tuple, update it with new option values, unless there
         * are no changes, in which case issue a WARNING.
         *
         * If we didn't find a tuple, just insert one.
         */
        if HeapTupleIsValid(authmem_tuple) {
            let authmem_form: Form_pg_auth_members;
            let mut at_least_one_change: bool = false;

            authmem_form = GETSTRUCT(authmem_tuple) as Form_pg_auth_members;

            if ((*popt).specified & GRANT_ROLE_SPECIFIED_ADMIN as c_uint) != 0
                && (*authmem_form).admin_option != (*popt).admin
            {
                new_record[(Anum_pg_auth_members_admin_option - 1) as usize] =
                    BoolGetDatum((*popt).admin);
                new_record_repl[(Anum_pg_auth_members_admin_option - 1) as usize] = true;
                at_least_one_change = true;
            }

            if ((*popt).specified & GRANT_ROLE_SPECIFIED_INHERIT as c_uint) != 0
                && (*authmem_form).inherit_option != (*popt).inherit
            {
                new_record[(Anum_pg_auth_members_inherit_option - 1) as usize] =
                    BoolGetDatum((*popt).inherit);
                new_record_repl[(Anum_pg_auth_members_inherit_option - 1) as usize] = true;
                at_least_one_change = true;
            }

            if ((*popt).specified & GRANT_ROLE_SPECIFIED_SET as c_uint) != 0
                && (*authmem_form).set_option != (*popt).set
            {
                new_record[(Anum_pg_auth_members_set_option - 1) as usize] =
                    BoolGetDatum((*popt).set);
                new_record_repl[(Anum_pg_auth_members_set_option - 1) as usize] = true;
                at_least_one_change = true;
            }

            if !at_least_one_change {
                ereport!(
                    NOTICE,
                    errmsg!(
                        "role \"%s\" has already been granted membership in role \"%s\" by role \"%s\"",
                        get_rolespec_name(memberRole),
                        rolename,
                        GetUserNameFromId(grantorId, false)
                    )
                );
                ReleaseSysCache(authmem_tuple);
                continue;
            }

            tuple = heap_modify_tuple(
                authmem_tuple,
                pg_authmem_dsc,
                new_record.as_ptr(),
                new_record_nulls.as_ptr(),
                new_record_repl.as_ptr(),
            );
            CatalogTupleUpdate(pg_authmem_rel, &raw mut (*tuple).t_self, tuple);

            ReleaseSysCache(authmem_tuple);
        } else {
            let objectId: Oid;
            let newmembers: *mut Oid = palloc_object::<Oid>();

            /*
             * The values for these options can be taken directly from 'popt'.
             * Either they were specified, or the defaults as set by
             * InitGrantRoleOptions are correct.
             */
            new_record[(Anum_pg_auth_members_admin_option - 1) as usize] =
                BoolGetDatum((*popt).admin);
            new_record[(Anum_pg_auth_members_set_option - 1) as usize] = BoolGetDatum((*popt).set);

            /*
             * If the user specified a value for the inherit option, use
             * whatever was specified. Otherwise, set the default value based
             * on the role-level property.
             */
            if ((*popt).specified & GRANT_ROLE_SPECIFIED_INHERIT as c_uint) != 0 {
                new_record[(Anum_pg_auth_members_inherit_option - 1) as usize] =
                    BoolGetDatum((*popt).inherit);
            } else {
                let mrtup: HeapTuple;
                let mrform: Form_pg_authid;

                mrtup = SearchSysCache1(AUTHOID, ObjectIdGetDatum(memberid));
                if !HeapTupleIsValid(mrtup) {
                    elog!(ERROR, "cache lookup failed for role %u", memberid);
                }
                mrform = GETSTRUCT(mrtup) as Form_pg_authid;
                new_record[(Anum_pg_auth_members_inherit_option - 1) as usize] =
                    BoolGetDatum((*mrform).rolinherit);
                ReleaseSysCache(mrtup);
            }

            /* get an OID for the new row and insert it */
            objectId = GetNewOidWithIndex(
                pg_authmem_rel,
                AuthMemOidIndexId as Oid,
                Anum_pg_auth_members_oid as AttrNumber,
            );
            new_record[(Anum_pg_auth_members_oid - 1) as usize] = ObjectIdGetDatum(objectId);
            tuple = heap_form_tuple(
                pg_authmem_dsc,
                new_record.as_ptr(),
                new_record_nulls.as_ptr(),
            );
            CatalogTupleInsert(pg_authmem_rel, tuple);

            /* updateAclDependencies wants to pfree array inputs */
            *newmembers.add(0) = grantorId;
            updateAclDependencies(
                AuthMemRelationId as Oid,
                objectId,
                0,
                InvalidOid,
                0,
                null_mut(),
                1,
                newmembers,
            );
        }

        /* CCI after each change, in case there are duplicates in list */
        CommandCounterIncrement();
    });

    /*
     * Close pg_authmem, but keep lock till commit.
     */
    table_close(pg_authmem_rel, NoLock);
}

/*
 * DelRoleMems -- Remove given members from the specified role
 *
 * rolename: name of role to del from (used only for error messages)
 * roleid: OID of role to del from
 * memberSpecs: list of RoleSpec of roles to del (used only for error messages)
 * memberIds: OIDs of roles to del
 * grantorId: who is revoking the membership
 * popt: information about grant options
 * behavior: RESTRICT or CASCADE behavior for recursive removal
 */
#[allow(clippy::too_many_arguments)] /* the C's signature */
unsafe fn DelRoleMems(
    currentUserId: Oid,
    rolename: *const c_char,
    roleid: Oid,
    memberSpecs: *mut List,
    memberIds: *mut List,
    mut grantorId: Oid,
    popt: *mut GrantRoleOptions,
    behavior: DropBehavior,
) {
    pg_func!(DelRoleMems);
    let pg_authmem_rel: Relation;
    let pg_authmem_dsc: TupleDesc;
    let mut specitem: *mut ListCell;
    let mut iditem: *mut ListCell;
    let memlist: *mut CatCList;
    let actions: *mut RevokeRoleGrantAction;
    let mut i: c_int;

    Assert!(list_length(memberSpecs) == list_length(memberIds));

    /* Validate grantor (and resolve implicit grantor if not specified). */
    grantorId = check_role_grantor(currentUserId, roleid, grantorId, false);

    pg_authmem_rel = table_open(AuthMemRelationId as Oid, RowExclusiveLock);
    pg_authmem_dsc = RelationGetDescr(pg_authmem_rel);

    /*
     * Only allow changes to this role by one backend at a time, so that we
     * can check for things like dependent privileges without fear of race
     * conditions.
     */
    LockSharedObject(AuthIdRelationId as Oid, roleid, 0, ShareUpdateExclusiveLock);

    memlist = SearchSysCacheList1(AUTHMEMROLEMEM, ObjectIdGetDatum(roleid));
    actions = initialize_revoke_actions(memlist);

    /*
     * We may need to recurse to dependent privileges if DROP_CASCADE was
     * specified, or refuse to perform the operation if dependent privileges
     * exist and DROP_RESTRICT was specified. plan_single_revoke() will figure
     * out what to do with each catalog tuple.
     */
    forboth!(specitem, memberSpecs, iditem, memberIds, {
        let memberRole: *mut RoleSpec = *lfirst(specitem) as *mut RoleSpec;
        let memberid: Oid = lfirst_oid(iditem);

        if !plan_single_revoke(memlist, actions, memberid, grantorId, popt, behavior) {
            ereport!(
                WARNING,
                errmsg!(
                    "role \"%s\" has not been granted membership in role \"%s\" by role \"%s\"",
                    get_rolespec_name(memberRole),
                    rolename,
                    GetUserNameFromId(grantorId, false)
                )
            );
            continue;
        }
    });

    /*
     * We now know what to do with each catalog tuple: it should either be
     * left alone, deleted, or just have the admin_option flag cleared.
     * Perform the appropriate action in each case.
     */
    i = 0;
    while i < (*memlist).n_members {
        let authmem_tuple: HeapTuple;
        let authmem_form: Form_pg_auth_members;

        if *actions.add(i as usize) == RRG_NOOP {
            i += 1;
            continue;
        }

        /* &memlist->members[i]->tuple */
        authmem_tuple = &raw mut (**(*memlist).members.as_ptr().add(i as usize)).tuple;
        authmem_form = GETSTRUCT(authmem_tuple) as Form_pg_auth_members;

        if *actions.add(i as usize) == RRG_DELETE_GRANT {
            /*
             * Remove the entry altogether, after first removing its
             * dependencies
             */
            deleteSharedDependencyRecordsFor(AuthMemRelationId as Oid, (*authmem_form).oid, 0);
            CatalogTupleDelete(pg_authmem_rel, &raw mut (*authmem_tuple).t_self);
        } else {
            /* Just turn off the specified option */
            let tuple: HeapTuple;
            let mut new_record: [Datum; Natts_pg_auth_members as usize] =
                [0; Natts_pg_auth_members as usize];
            let new_record_nulls: [bool; Natts_pg_auth_members as usize] =
                [false; Natts_pg_auth_members as usize];
            let mut new_record_repl: [bool; Natts_pg_auth_members as usize] =
                [false; Natts_pg_auth_members as usize];

            /* Build a tuple to update with */
            if *actions.add(i as usize) == RRG_REMOVE_ADMIN_OPTION {
                new_record[(Anum_pg_auth_members_admin_option - 1) as usize] = BoolGetDatum(false);
                new_record_repl[(Anum_pg_auth_members_admin_option - 1) as usize] = true;
            } else if *actions.add(i as usize) == RRG_REMOVE_INHERIT_OPTION {
                new_record[(Anum_pg_auth_members_inherit_option - 1) as usize] =
                    BoolGetDatum(false);
                new_record_repl[(Anum_pg_auth_members_inherit_option - 1) as usize] = true;
            } else if *actions.add(i as usize) == RRG_REMOVE_SET_OPTION {
                new_record[(Anum_pg_auth_members_set_option - 1) as usize] = BoolGetDatum(false);
                new_record_repl[(Anum_pg_auth_members_set_option - 1) as usize] = true;
            } else {
                elog!(ERROR, "unknown role revoke action");
            }

            tuple = heap_modify_tuple(
                authmem_tuple,
                pg_authmem_dsc,
                new_record.as_ptr(),
                new_record_nulls.as_ptr(),
                new_record_repl.as_ptr(),
            );
            CatalogTupleUpdate(pg_authmem_rel, &raw mut (*tuple).t_self, tuple);
        }
        i += 1;
    }

    ReleaseSysCacheList(memlist);

    /*
     * Close pg_authmem, but keep lock till commit.
     */
    table_close(pg_authmem_rel, NoLock);
}

/*
 * Check that currentUserId has permission to modify the membership list for
 * roleid. Throw an error if not.
 */
unsafe fn check_role_membership_authorization(currentUserId: Oid, roleid: Oid, is_grant: bool) {
    pg_func!(check_role_membership_authorization);
    /*
     * The charter of pg_database_owner is to have exactly one, implicit,
     * situation-dependent member.  There's no technical need for this
     * restriction.  (One could lift it and take the further step of making
     * object_ownercheck(DatabaseRelationId, ...) equivalent to
     * has_privs_of_role(roleid, ROLE_PG_DATABASE_OWNER), in which case
     * explicit, situation-independent members could act as the owner of any
     * database.)
     */
    if is_grant && roleid == ROLE_PG_DATABASE_OWNER as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "role \"%s\" cannot have explicit members",
                GetUserNameFromId(roleid, false)
            )
        );
    }

    /* To mess with a superuser role, you gotta be superuser. */
    if superuser_arg(roleid) {
        if !superuser_arg(currentUserId) {
            if is_grant {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                    errmsg!(
                        "permission denied to grant role \"%s\"",
                        GetUserNameFromId(roleid, false)
                    ),
                    errdetail!(
                        "Only roles with the %s attribute may grant roles with the %s attribute.",
                        c"SUPERUSER".as_ptr(),
                        c"SUPERUSER".as_ptr()
                    )
                );
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                    errmsg!(
                        "permission denied to revoke role \"%s\"",
                        GetUserNameFromId(roleid, false)
                    ),
                    errdetail!(
                        "Only roles with the %s attribute may revoke roles with the %s attribute.",
                        c"SUPERUSER".as_ptr(),
                        c"SUPERUSER".as_ptr()
                    )
                );
            }
        }
    } else {
        /*
         * Otherwise, must have admin option on the role to be changed.
         */
        if !has_admin_privs_of_role(currentUserId, roleid) {
            if is_grant {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                    errmsg!(
                        "permission denied to grant role \"%s\"",
                        GetUserNameFromId(roleid, false)
                    ),
                    errdetail!(
                        "Only roles with the %s option on role \"%s\" may grant this role.",
                        c"ADMIN".as_ptr(),
                        GetUserNameFromId(roleid, false)
                    )
                );
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                    errmsg!(
                        "permission denied to revoke role \"%s\"",
                        GetUserNameFromId(roleid, false)
                    ),
                    errdetail!(
                        "Only roles with the %s option on role \"%s\" may revoke this role.",
                        c"ADMIN".as_ptr(),
                        GetUserNameFromId(roleid, false)
                    )
                );
            }
        }
    }
}

/*
 * Sanity-check, or infer, the grantor for a GRANT or REVOKE statement
 * targeting a role.
 *
 * The grantor must always be either a role with ADMIN OPTION on the role in
 * which membership is being granted, or the bootstrap superuser. This is
 * similar to the restriction enforced by select_best_grantor, except that
 * roles don't have owners, so we regard the bootstrap superuser as the
 * implicit owner.
 *
 * If the grantor was not explicitly specified by the user, grantorId should
 * be passed as InvalidOid, and this function will infer the user to be
 * recorded as the grantor. In many cases, this will be the current user, but
 * things get more complicated when the current user doesn't possess ADMIN
 * OPTION on the role but rather relies on having SUPERUSER privileges, or
 * on inheriting the privileges of a role which does have ADMIN OPTION. See
 * below for details.
 *
 * If the grantor was specified by the user, then it must be a user that
 * can legally be recorded as the grantor, as per the rule stated above.
 * This is an integrity constraint, not a permissions check, and thus even
 * superusers are subject to this restriction. However, there is also a
 * permissions check: to specify a role as the grantor, the current user
 * must possess the privileges of that role. Superusers will always pass
 * this check, but for non-superusers it may lead to an error.
 *
 * The return value is the OID to be regarded as the grantor when executing
 * the operation.
 */
unsafe fn check_role_grantor(
    currentUserId: Oid,
    roleid: Oid,
    mut grantorId: Oid,
    is_grant: bool,
) -> Oid {
    pg_func!(check_role_grantor);
    /* If the grantor ID was not specified, pick one to use. */
    if !OidIsValid(grantorId) {
        /*
         * Grants where the grantor is recorded as the bootstrap superuser do
         * not depend on any other existing grants, so always default to this
         * interpretation when possible.
         */
        if superuser_arg(currentUserId) {
            return BOOTSTRAP_SUPERUSERID as Oid;
        }

        /*
         * Otherwise, the grantor must either have ADMIN OPTION on the role or
         * inherit the privileges of a role which does. In the former case,
         * record the grantor as the current user; in the latter, pick one of
         * the roles that is "most directly" inherited by the current role
         * (i.e. fewest "hops").
         *
         * (We shouldn't fail to find a best grantor, because we've already
         * established that the current user has permission to perform the
         * operation.)
         */
        grantorId = select_best_admin(currentUserId, roleid);
        if !OidIsValid(grantorId) {
            elog!(ERROR, "no possible grantors");
        }
        return grantorId;
    }

    /*
     * If an explicit grantor is specified, it must be a role whose privileges
     * the current user possesses.
     *
     * It should also be a role that has ADMIN OPTION on the target role, but
     * we check this condition only in case of GRANT. For REVOKE, no matching
     * grant should exist anyway, but if it somehow does, let the user get rid
     * of it.
     */
    if is_grant {
        if !has_privs_of_role(currentUserId, grantorId) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!(
                    "permission denied to grant privileges as role \"%s\"",
                    GetUserNameFromId(grantorId, false)
                ),
                errdetail!(
                    "Only roles with privileges of role \"%s\" may grant privileges as this role.",
                    GetUserNameFromId(grantorId, false)
                )
            );
        }

        if grantorId != BOOTSTRAP_SUPERUSERID as Oid
            && select_best_admin(grantorId, roleid) != grantorId
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!(
                    "permission denied to grant privileges as role \"%s\"",
                    GetUserNameFromId(grantorId, false)
                ),
                errdetail!(
                    "The grantor must have the %s option on role \"%s\".",
                    c"ADMIN".as_ptr(),
                    GetUserNameFromId(roleid, false)
                )
            );
        }
    } else {
        if !has_privs_of_role(currentUserId, grantorId) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!(
                    "permission denied to revoke privileges granted by role \"%s\"",
                    GetUserNameFromId(grantorId, false)
                ),
                errdetail!(
                    "Only roles with privileges of role \"%s\" may revoke privileges granted by this role.",
                    GetUserNameFromId(grantorId, false)
                )
            );
        }
    }

    /*
     * If a grantor was specified explicitly, always attribute the grant to
     * that role (unless we error out above).
     */
    return grantorId;
}

/*
 * Initialize an array of RevokeRoleGrantAction objects.
 *
 * 'memlist' should be a list of all grants for the target role.
 *
 * This constructs an array indicating that no actions are to be performed;
 * that is, every element is initially RRG_NOOP.
 */
unsafe fn initialize_revoke_actions(memlist: *mut CatCList) -> *mut RevokeRoleGrantAction {
    let result: *mut RevokeRoleGrantAction;
    let mut i: c_int;

    if (*memlist).n_members == 0 {
        return null_mut();
    }

    result = palloc_array::<RevokeRoleGrantAction>((*memlist).n_members as Size);
    i = 0;
    while i < (*memlist).n_members {
        *result.add(i as usize) = RRG_NOOP;
        i += 1;
    }
    return result;
}

/*
 * Figure out what we would need to do in order to revoke a grant, or just the
 * admin option on a grant, given that there might be dependent privileges.
 *
 * 'memlist' should be a list of all grants for the target role.
 *
 * Whatever actions prove to be necessary will be signalled by updating
 * 'actions'.
 *
 * If behavior is DROP_RESTRICT, an error will occur if there are dependent
 * role membership grants; if DROP_CASCADE, those grants will be scheduled
 * for deletion.
 *
 * The return value is true if the matching grant was found in the list,
 * and false if not.
 */
unsafe fn plan_single_revoke(
    memlist: *mut CatCList,
    actions: *mut RevokeRoleGrantAction,
    member: Oid,
    grantor: Oid,
    popt: *mut GrantRoleOptions,
    behavior: DropBehavior,
) -> bool {
    pg_func!(plan_single_revoke);
    let mut i: c_int;

    /*
     * If popt.specified == 0, we're revoking the grant entirely; otherwise,
     * we expect just one bit to be set, and we're revoking the corresponding
     * option. As of this writing, there's no syntax that would allow for an
     * attempt to revoke multiple options at once, and the logic below
     * wouldn't work properly if such syntax were added, so assert that our
     * caller isn't trying to do that.
     */
    Assert!(pg_popcount32((*popt).specified) <= 1);

    i = 0;
    while i < (*memlist).n_members {
        let authmem_tuple: HeapTuple;
        let authmem_form: Form_pg_auth_members;

        /* &memlist->members[i]->tuple */
        authmem_tuple = &raw mut (**(*memlist).members.as_ptr().add(i as usize)).tuple;
        authmem_form = GETSTRUCT(authmem_tuple) as Form_pg_auth_members;

        if (*authmem_form).member == member && (*authmem_form).grantor == grantor {
            if ((*popt).specified & GRANT_ROLE_SPECIFIED_INHERIT as c_uint) != 0 {
                /*
                 * Revoking the INHERIT option doesn't change anything for
                 * dependent privileges, so we don't need to recurse.
                 */
                *actions.add(i as usize) = RRG_REMOVE_INHERIT_OPTION;
            } else if ((*popt).specified & GRANT_ROLE_SPECIFIED_SET as c_uint) != 0 {
                /* Here too, no need to recurse. */
                *actions.add(i as usize) = RRG_REMOVE_SET_OPTION;
            } else {
                let revoke_admin_option_only: bool;

                /*
                 * Revoking the grant entirely, or ADMIN option on a grant,
                 * implicates dependent privileges, so we may need to recurse.
                 */
                revoke_admin_option_only =
                    ((*popt).specified & GRANT_ROLE_SPECIFIED_ADMIN as c_uint) != 0;
                plan_recursive_revoke(memlist, actions, i, revoke_admin_option_only, behavior);
            }
            return true;
        }
        i += 1;
    }

    return false;
}

/*
 * Figure out what we would need to do in order to revoke all grants to
 * a given member, given that there might be dependent privileges.
 *
 * 'memlist' should be a list of all grants for the target role.
 *
 * Whatever actions prove to be necessary will be signalled by updating
 * 'actions'.
 */
unsafe fn plan_member_revoke(
    memlist: *mut CatCList,
    actions: *mut RevokeRoleGrantAction,
    member: Oid,
) {
    let mut i: c_int;

    i = 0;
    while i < (*memlist).n_members {
        let authmem_tuple: HeapTuple;
        let authmem_form: Form_pg_auth_members;

        /* &memlist->members[i]->tuple */
        authmem_tuple = &raw mut (**(*memlist).members.as_ptr().add(i as usize)).tuple;
        authmem_form = GETSTRUCT(authmem_tuple) as Form_pg_auth_members;

        if (*authmem_form).member == member {
            plan_recursive_revoke(memlist, actions, i, false, DROP_CASCADE);
        }
        i += 1;
    }
}

/*
 * Workhorse for figuring out recursive revocation of role grants.
 *
 * This is similar to what recursive_revoke() does for ACLs.
 */
unsafe fn plan_recursive_revoke(
    memlist: *mut CatCList,
    actions: *mut RevokeRoleGrantAction,
    index: c_int,
    revoke_admin_option_only: bool,
    behavior: DropBehavior,
) {
    pg_func!(plan_recursive_revoke);
    let mut would_still_have_admin_option: bool = false;
    let authmem_tuple: HeapTuple;
    let authmem_form: Form_pg_auth_members;
    let mut i: c_int;

    /* If it's already been done, we can just return. */
    if *actions.add(index as usize) == RRG_DELETE_GRANT {
        return;
    }
    if *actions.add(index as usize) == RRG_REMOVE_ADMIN_OPTION && revoke_admin_option_only {
        return;
    }

    /* Locate tuple data. */
    /* &memlist->members[index]->tuple */
    authmem_tuple = &raw mut (**(*memlist).members.as_ptr().add(index as usize)).tuple;
    authmem_form = GETSTRUCT(authmem_tuple) as Form_pg_auth_members;

    /*
     * If the existing tuple does not have admin_option set, then we do not
     * need to recurse. If we're just supposed to clear that bit we don't need
     * to do anything at all; if we're supposed to remove the grant, we need
     * to do something, but only to the tuple, and not any others.
     */
    if !revoke_admin_option_only {
        *actions.add(index as usize) = RRG_DELETE_GRANT;
        if !(*authmem_form).admin_option {
            return;
        }
    } else {
        if !(*authmem_form).admin_option {
            return;
        }
        *actions.add(index as usize) = RRG_REMOVE_ADMIN_OPTION;
    }

    /* Determine whether the member would still have ADMIN OPTION. */
    i = 0;
    while i < (*memlist).n_members {
        let am_cascade_tuple: HeapTuple;
        let am_cascade_form: Form_pg_auth_members;

        /* &memlist->members[i]->tuple */
        am_cascade_tuple = &raw mut (**(*memlist).members.as_ptr().add(i as usize)).tuple;
        am_cascade_form = GETSTRUCT(am_cascade_tuple) as Form_pg_auth_members;

        if (*am_cascade_form).member == (*authmem_form).member
            && (*am_cascade_form).admin_option
            && *actions.add(i as usize) == RRG_NOOP
        {
            would_still_have_admin_option = true;
            break;
        }
        i += 1;
    }

    /* If the member would still have ADMIN OPTION, we need not recurse. */
    if would_still_have_admin_option {
        return;
    }

    /*
     * Recurse to grants that are not yet slated for deletion which have this
     * member as the grantor.
     */
    i = 0;
    while i < (*memlist).n_members {
        let am_cascade_tuple: HeapTuple;
        let am_cascade_form: Form_pg_auth_members;

        /* &memlist->members[i]->tuple */
        am_cascade_tuple = &raw mut (**(*memlist).members.as_ptr().add(i as usize)).tuple;
        am_cascade_form = GETSTRUCT(am_cascade_tuple) as Form_pg_auth_members;

        if (*am_cascade_form).grantor == (*authmem_form).member
            && *actions.add(i as usize) != RRG_DELETE_GRANT
        {
            if behavior == DROP_RESTRICT {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DEPENDENT_OBJECTS_STILL_EXIST),
                    errmsg!("dependent privileges exist"),
                    errhint!("Use CASCADE to revoke them too.")
                );
            }

            plan_recursive_revoke(memlist, actions, i, false, behavior);
        }
        i += 1;
    }
}

/*
 * Initialize a GrantRoleOptions object with default values.
 */
unsafe fn InitGrantRoleOptions(popt: *mut GrantRoleOptions) {
    (*popt).specified = 0;
    (*popt).admin = false;
    (*popt).inherit = false;
    (*popt).set = true;
}

/*
 * GUC check_hook for createrole_self_grant
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_createrole_self_grant(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    let rawstring: *mut c_char;
    /* uninitialized in the C; SplitIdentifierString sets it */
    let mut elemlist: *mut List = NIL;
    let mut l: *mut ListCell;
    let mut options: c_uint = 0;
    let result: *mut c_uint;

    /* Need a modifiable copy of string */
    rawstring = pstrdup(*newval);

    if !SplitIdentifierString(rawstring, b',' as c_char, &raw mut elemlist) {
        /* syntax error in list */
        GUC_check_errdetail!("List syntax is invalid.");
        pfree(rawstring as *mut c_void);
        list_free(elemlist);
        return false;
    }

    foreach!(l, elemlist, {
        let tok: *mut c_char = *lfirst(l) as *mut c_char;

        if pg_strcasecmp(tok, c"SET".as_ptr()) == 0 {
            options |= GRANT_ROLE_SPECIFIED_SET as c_uint;
        } else if pg_strcasecmp(tok, c"INHERIT".as_ptr()) == 0 {
            options |= GRANT_ROLE_SPECIFIED_INHERIT as c_uint;
        } else {
            GUC_check_errdetail!("Unrecognized key word: \"%s\".", tok);
            pfree(rawstring as *mut c_void);
            list_free(elemlist);
            return false;
        }
    });

    pfree(rawstring as *mut c_void);
    list_free(elemlist);

    result = guc_malloc(LOG, size_of::<c_uint>()) as *mut c_uint;
    if result.is_null() {
        return false;
    }
    *result = options;
    *extra = result as *mut c_void;

    return true;
}

/*
 * GUC assign_hook for createrole_self_grant
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn assign_createrole_self_grant(newval: *const c_char, extra: *mut c_void) {
    let options: c_uint = *(extra as *mut c_uint);

    createrole_self_grant_enabled = options != 0;
    createrole_self_grant_options.specified = (GRANT_ROLE_SPECIFIED_ADMIN
        | GRANT_ROLE_SPECIFIED_INHERIT
        | GRANT_ROLE_SPECIFIED_SET) as c_uint;
    createrole_self_grant_options.admin = false;
    createrole_self_grant_options.inherit = (options & GRANT_ROLE_SPECIFIED_INHERIT as c_uint) != 0;
    createrole_self_grant_options.set = (options & GRANT_ROLE_SPECIFIED_SET as c_uint) != 0;
}
