/*-------------------------------------------------------------------------
 *
 * acl.rs
 *	  Basic access control list data structures manipulation routines.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/acl.rs
 *
 * Ported from acl.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_uint, c_void};
use core::mem::size_of;
use core::ptr::{null, null_mut};

use pg_sys::libc::{isalnum, isalpha, isspace, memcmp, memcpy, memmove, strchr, strcmp, strlen};
use pg_sys::*;

pg_check_decl!(make_empty_acl());
pg_check_decl!(aclcopy(_));
pg_check_decl!(aclconcat(_, _));
pg_check_decl!(aclmerge(_, _, _));
pg_check_decl!(aclitemsort(_));
pg_check_decl!(aclequal(_, _));
pg_check_decl!(aclitemin(_));
pg_check_decl!(aclitemout(_));
pg_check_decl!(aclitem_eq(_));
pg_check_decl!(hash_aclitem(_));
pg_check_decl!(hash_aclitem_extended(_));
pg_check_decl!(acldefault(_, _));
pg_check_decl!(acldefault_sql(_));
pg_check_decl!(aclupdate(_, _, _, _, _));
pg_check_decl!(aclnewowner(_, _, _));
pg_check_decl!(aclmask(_, _, _, _, _));
pg_check_decl!(aclmembers(_, _));
pg_check_decl!(aclinsert(_));
pg_check_decl!(aclremove(_));
pg_check_decl!(aclcontains(_));
pg_check_decl!(makeaclitem(_));
pg_check_decl!(aclexplode(_));
pg_check_decl!(has_table_privilege_name_name(_));
pg_check_decl!(has_table_privilege_name(_));
pg_check_decl!(has_table_privilege_name_id(_));
pg_check_decl!(has_table_privilege_id(_));
pg_check_decl!(has_table_privilege_id_name(_));
pg_check_decl!(has_table_privilege_id_id(_));
pg_check_decl!(has_sequence_privilege_name_name(_));
pg_check_decl!(has_sequence_privilege_name(_));
pg_check_decl!(has_sequence_privilege_name_id(_));
pg_check_decl!(has_sequence_privilege_id(_));
pg_check_decl!(has_sequence_privilege_id_name(_));
pg_check_decl!(has_sequence_privilege_id_id(_));
pg_check_decl!(has_any_column_privilege_name_name(_));
pg_check_decl!(has_any_column_privilege_name(_));
pg_check_decl!(has_any_column_privilege_name_id(_));
pg_check_decl!(has_any_column_privilege_id(_));
pg_check_decl!(has_any_column_privilege_id_name(_));
pg_check_decl!(has_any_column_privilege_id_id(_));
pg_check_decl!(has_column_privilege_name_name_name(_));
pg_check_decl!(has_column_privilege_name_name_attnum(_));
pg_check_decl!(has_column_privilege_name_id_name(_));
pg_check_decl!(has_column_privilege_name_id_attnum(_));
pg_check_decl!(has_column_privilege_id_name_name(_));
pg_check_decl!(has_column_privilege_id_name_attnum(_));
pg_check_decl!(has_column_privilege_id_id_name(_));
pg_check_decl!(has_column_privilege_id_id_attnum(_));
pg_check_decl!(has_column_privilege_name_name(_));
pg_check_decl!(has_column_privilege_name_attnum(_));
pg_check_decl!(has_column_privilege_id_name(_));
pg_check_decl!(has_column_privilege_id_attnum(_));
pg_check_decl!(has_database_privilege_name_name(_));
pg_check_decl!(has_database_privilege_name(_));
pg_check_decl!(has_database_privilege_name_id(_));
pg_check_decl!(has_database_privilege_id(_));
pg_check_decl!(has_database_privilege_id_name(_));
pg_check_decl!(has_database_privilege_id_id(_));
pg_check_decl!(has_foreign_data_wrapper_privilege_name_name(_));
pg_check_decl!(has_foreign_data_wrapper_privilege_name(_));
pg_check_decl!(has_foreign_data_wrapper_privilege_name_id(_));
pg_check_decl!(has_foreign_data_wrapper_privilege_id(_));
pg_check_decl!(has_foreign_data_wrapper_privilege_id_name(_));
pg_check_decl!(has_foreign_data_wrapper_privilege_id_id(_));
pg_check_decl!(has_function_privilege_name_name(_));
pg_check_decl!(has_function_privilege_name(_));
pg_check_decl!(has_function_privilege_name_id(_));
pg_check_decl!(has_function_privilege_id(_));
pg_check_decl!(has_function_privilege_id_name(_));
pg_check_decl!(has_function_privilege_id_id(_));
pg_check_decl!(has_language_privilege_name_name(_));
pg_check_decl!(has_language_privilege_name(_));
pg_check_decl!(has_language_privilege_name_id(_));
pg_check_decl!(has_language_privilege_id(_));
pg_check_decl!(has_language_privilege_id_name(_));
pg_check_decl!(has_language_privilege_id_id(_));
pg_check_decl!(has_schema_privilege_name_name(_));
pg_check_decl!(has_schema_privilege_name(_));
pg_check_decl!(has_schema_privilege_name_id(_));
pg_check_decl!(has_schema_privilege_id(_));
pg_check_decl!(has_schema_privilege_id_name(_));
pg_check_decl!(has_schema_privilege_id_id(_));
pg_check_decl!(has_server_privilege_name_name(_));
pg_check_decl!(has_server_privilege_name(_));
pg_check_decl!(has_server_privilege_name_id(_));
pg_check_decl!(has_server_privilege_id(_));
pg_check_decl!(has_server_privilege_id_name(_));
pg_check_decl!(has_server_privilege_id_id(_));
pg_check_decl!(has_tablespace_privilege_name_name(_));
pg_check_decl!(has_tablespace_privilege_name(_));
pg_check_decl!(has_tablespace_privilege_name_id(_));
pg_check_decl!(has_tablespace_privilege_id(_));
pg_check_decl!(has_tablespace_privilege_id_name(_));
pg_check_decl!(has_tablespace_privilege_id_id(_));
pg_check_decl!(has_type_privilege_name_name(_));
pg_check_decl!(has_type_privilege_name(_));
pg_check_decl!(has_type_privilege_name_id(_));
pg_check_decl!(has_type_privilege_id(_));
pg_check_decl!(has_type_privilege_id_name(_));
pg_check_decl!(has_type_privilege_id_id(_));
pg_check_decl!(has_parameter_privilege_name_name(_));
pg_check_decl!(has_parameter_privilege_name(_));
pg_check_decl!(has_parameter_privilege_id_name(_));
pg_check_decl!(has_largeobject_privilege_name_id(_));
pg_check_decl!(has_largeobject_privilege_id(_));
pg_check_decl!(has_largeobject_privilege_id_id(_));
pg_check_decl!(pg_has_role_name_name(_));
pg_check_decl!(pg_has_role_name(_));
pg_check_decl!(pg_has_role_name_id(_));
pg_check_decl!(pg_has_role_id(_));
pg_check_decl!(pg_has_role_id_name(_));
pg_check_decl!(pg_has_role_id_id(_));
pg_check_decl!(initialize_acl());
pg_check_decl!(has_privs_of_role(_, _));
pg_check_decl!(member_can_set_role(_, _));
pg_check_decl!(check_can_set_role(_, _));
pg_check_decl!(is_member_of_role(_, _));
pg_check_decl!(is_member_of_role_nosuper(_, _));
pg_check_decl!(is_admin_of_role(_, _));
pg_check_decl!(has_admin_privs_of_role(_, _));
pg_check_decl!(select_best_admin(_, _));
pg_check_decl!(select_best_grantor(_, _, _, _, _, _));
pg_check_decl!(get_role_oid(_, _));
pg_check_decl!(get_role_oid_or_public(_));
pg_check_decl!(get_rolespec_oid(_, _));
pg_check_decl!(get_rolespec_tuple(_));
pg_check_decl!(get_rolespec_name(_));
pg_check_decl!(check_rolespec_name(_, _));

#[repr(C)]
#[allow(non_camel_case_types)] /* the C's name */
struct priv_map {
    name: *const c_char,
    value: AclMode,
}

/*
 * The priv_map tables are static consts in the C.  A Rust static must be
 * Sync, which a struct holding a raw pointer is not by default; every name
 * points to a string literal and nothing ever writes through it.
 */
unsafe impl Sync for priv_map {}

/*
 * We frequently need to test whether a given role is a member of some other
 * role.  In most of these tests the "given role" is the same, namely the
 * active current user.  So we can optimize it by keeping cached lists of all
 * the roles the "given role" is a member of, directly or indirectly.
 *
 * Possibly this mechanism should be generalized to allow caching membership
 * info for multiple roles?
 *
 * Each element of cached_roles is an OID list of constituent roles for the
 * corresponding element of cached_role (always including the cached_role
 * itself).  There's a separate cache for each RoleRecurseType, with the
 * corresponding semantics.
 */
/* enum RoleRecurseType: its values are non-negative, so its type is unsigned int */
#[allow(non_camel_case_types)] /* the C's name */
type RoleRecurseType = c_uint;
const ROLERECURSE_MEMBERS: RoleRecurseType = 0; /* recurse unconditionally */
const ROLERECURSE_PRIVS: RoleRecurseType = 1; /* recurse through inheritable grants */
const ROLERECURSE_SETROLE: RoleRecurseType = 2; /* recurse through grants with set_option */
static mut cached_role: [Oid; 3] = [InvalidOid, InvalidOid, InvalidOid];
static mut cached_roles: [*mut List; 3] = [NIL, NIL, NIL];
#[unsafe(no_mangle)]
pub static mut cached_db_hash: uint32 = 0;

/* cached_db_hash has the type utils/acl.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut uint32; 2] = [&raw mut pg_sys::cached_db_hash, &raw mut cached_db_hash];
    }
};

/*
 * If the list of roles gathered by roles_is_member_of() grows larger than the
 * below threshold, a Bloom filter is created to speed up list membership
 * checks.  This threshold is set arbitrarily high to avoid the overhead of
 * creating the Bloom filter until it seems likely to provide a net benefit.
 */
const ROLES_LIST_BLOOM_THRESHOLD: c_int = 1024;

/*
 * (The C forward-declares its static functions here: getid, putid, allocacl,
 * check_acl, aclparse, aclitem_match, aclitemComparator, check_circularity,
 * recursive_revoke, convert_any_priv_string, the convert_*_name and
 * convert_*_priv_string functions, pg_role_aclcheck and
 * RoleMembershipCacheCallback.  Rust needs no forward declarations.)
 */

/*
 * Test whether an identifier char can be left unquoted in ACLs.
 *
 * Formerly, we used isalnum() even on non-ASCII characters, resulting in
 * unportable behavior.  To ensure dump compatibility with old versions,
 * we now treat high-bit-set characters as always requiring quoting during
 * putid(), but getid() will always accept them without quotes.
 */
#[inline]
unsafe fn is_safe_acl_char(c: c_uchar, is_getid: bool) -> bool {
    if IS_HIGHBIT_SET(c as c_char) != 0 {
        return is_getid;
    }
    isalnum(c as c_int) != 0 || c == b'_'
}

/*
 * getid
 *		Consumes the first alphanumeric string (identifier) found in string
 *		's', ignoring any leading white space.  If it finds a double quote
 *		it returns the word inside the quotes.
 *
 * RETURNS:
 *		the string position in 's' that points to the next non-space character
 *		in 's', after any quotes.  Also:
 *		- loads the identifier into 'n'.  (If no identifier is found, 'n'
 *		  contains an empty string.)  'n' must be NAMEDATALEN bytes.
 *
 * Errors are reported via ereport, unless escontext is an ErrorSaveData node,
 * in which case we log the error there and return NULL.
 */
unsafe fn getid(mut s: *const c_char, n: *mut c_char, escontext: *mut Node) -> *const c_char {
    pg_func!(getid);
    let mut len: c_int = 0;
    let mut in_quotes: bool = false;

    Assert!(!s.is_null() && !n.is_null());

    while isspace(*s as c_uchar as c_int) != 0 {
        s = s.add(1);
    }
    while *s != 0 as c_char
        && (in_quotes || *s == b'"' as c_char || is_safe_acl_char(*s as c_uchar, true))
    {
        if *s == b'"' as c_char {
            if !in_quotes {
                in_quotes = true;
                s = s.add(1);
                continue;
            }
            /* safe to look at next char (could be '\0' though) */
            if *s.add(1) != b'"' as c_char {
                in_quotes = false;
                s = s.add(1);
                continue;
            }
            /* it's an escaped double quote; skip the escaping char */
            s = s.add(1);
        }

        /* Add the character to the string */
        if len >= NAMEDATALEN as c_int - 1 {
            ereturn!(
                escontext,
                null(),
                errcode(ERRCODE_NAME_TOO_LONG),
                errmsg!("identifier too long"),
                errdetail!(
                    "Identifier must be less than %d characters.",
                    NAMEDATALEN as c_int
                )
            );
        }

        *n.offset(len as isize) = *s;
        len += 1;
        s = s.add(1);
    }
    *n.offset(len as isize) = b'\0' as c_char;
    while isspace(*s as c_uchar as c_int) != 0 {
        s = s.add(1);
    }
    s
}

/*
 * Write a role name at *p, adding double quotes if needed.
 * There must be at least (2*NAMEDATALEN)+2 bytes available at *p.
 * This needs to be kept in sync with dequoteAclUserName in pg_dump/dumputils.c
 */
unsafe fn putid(mut p: *mut c_char, s: *const c_char) {
    let mut src: *const c_char;
    let mut safe: bool = true;

    /* Detect whether we need to use double quotes */
    src = s;
    while *src != 0 as c_char {
        if !is_safe_acl_char(*src as c_uchar, false) {
            safe = false;
            break;
        }
        src = src.add(1);
    }
    if !safe {
        *p = b'"' as c_char;
        p = p.add(1);
    }
    src = s;
    while *src != 0 as c_char {
        /* A double quote character in a username is encoded as "" */
        if *src == b'"' as c_char {
            *p = b'"' as c_char;
            p = p.add(1);
        }
        *p = *src;
        p = p.add(1);
        src = src.add(1);
    }
    if !safe {
        *p = b'"' as c_char;
        p = p.add(1);
    }
    *p = b'\0' as c_char;
}

/*
 * aclparse
 *		Consumes and parses an ACL specification of the form:
 *				[group|user] [A-Za-z0-9]*=[rwaR]*
 *		from string 's', ignoring any leading white space or white space
 *		between the optional id type keyword (group|user) and the actual
 *		ACL specification.
 *
 *		The group|user decoration is unnecessary in the roles world,
 *		but we still accept it for backward compatibility.
 *
 *		This routine is called by the parser as well as aclitemin(), hence
 *		the added generality.
 *
 *		In bootstrap mode, we consult a hard-wired list of role names
 *		(see bootstrap.c) rather than trying to access the catalogs.
 *
 * RETURNS:
 *		the string position in 's' immediately following the ACL
 *		specification.  Also:
 *		- loads the structure pointed to by 'aip' with the appropriate
 *		  UID/GID, id type identifier and mode type values.
 *
 * Errors are reported via ereport, unless escontext is an ErrorSaveData node,
 * in which case we log the error there and return NULL.
 */
unsafe fn aclparse(mut s: *const c_char, aip: *mut AclItem, escontext: *mut Node) -> *const c_char {
    pg_func!(aclparse);
    let mut privs: AclMode;
    let mut goption: AclMode;
    let mut read: AclMode;
    let mut name: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];
    let mut name2: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];

    Assert!(!s.is_null() && !aip.is_null());

    s = getid(s, name.as_mut_ptr(), escontext);
    if s.is_null() {
        return null();
    }
    if *s != b'=' as c_char {
        /* we just read a keyword, not a name */
        if strcmp(name.as_ptr(), c"group".as_ptr()) != 0
            && strcmp(name.as_ptr(), c"user".as_ptr()) != 0
        {
            ereturn!(
                escontext,
                null(),
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("unrecognized key word: \"%s\"", name.as_ptr()),
                errhint!("ACL key word must be \"group\" or \"user\".")
            );
        }
        /* move s to the name beyond the keyword */
        s = getid(s, name.as_mut_ptr(), escontext);
        if s.is_null() {
            return null();
        }
        if name[0] == b'\0' as c_char {
            ereturn!(
                escontext,
                null(),
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("missing name"),
                errhint!("A name must follow the \"group\" or \"user\" key word.")
            );
        }
    }

    if *s != b'=' as c_char {
        ereturn!(
            escontext,
            null(),
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("missing \"=\" sign")
        );
    }

    goption = ACL_NO_RIGHTS as AclMode;
    privs = goption;

    s = s.add(1);
    read = 0;
    while isalpha(*s as c_uchar as c_int) != 0 || *s == b'*' as c_char {
        /*
         * The C switches on the char promoted to int; every case label is an
         * ASCII character, so comparing the byte is the same test.
         */
        match *s as u8 {
            b'*' => {
                goption |= read;
            }
            ACL_INSERT_CHR => {
                read = ACL_INSERT as AclMode;
            }
            ACL_SELECT_CHR => {
                read = ACL_SELECT as AclMode;
            }
            ACL_UPDATE_CHR => {
                read = ACL_UPDATE as AclMode;
            }
            ACL_DELETE_CHR => {
                read = ACL_DELETE as AclMode;
            }
            ACL_TRUNCATE_CHR => {
                read = ACL_TRUNCATE as AclMode;
            }
            ACL_REFERENCES_CHR => {
                read = ACL_REFERENCES as AclMode;
            }
            ACL_TRIGGER_CHR => {
                read = ACL_TRIGGER as AclMode;
            }
            ACL_EXECUTE_CHR => {
                read = ACL_EXECUTE as AclMode;
            }
            ACL_USAGE_CHR => {
                read = ACL_USAGE as AclMode;
            }
            ACL_CREATE_CHR => {
                read = ACL_CREATE as AclMode;
            }
            ACL_CREATE_TEMP_CHR => {
                read = ACL_CREATE_TEMP as AclMode;
            }
            ACL_CONNECT_CHR => {
                read = ACL_CONNECT as AclMode;
            }
            ACL_SET_CHR => {
                read = ACL_SET as AclMode;
            }
            ACL_ALTER_SYSTEM_CHR => {
                read = ACL_ALTER_SYSTEM as AclMode;
            }
            ACL_MAINTAIN_CHR => {
                read = ACL_MAINTAIN as AclMode;
            }
            _ => {
                ereturn!(
                    escontext,
                    null(),
                    errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                    errmsg!(
                        "invalid mode character: must be one of \"%s\"",
                        ACL_ALL_RIGHTS_STR.as_ptr()
                    )
                );
            }
        }

        privs |= read;
        s = s.add(1);
    }

    if name[0] == b'\0' as c_char {
        (*aip).ai_grantee = ACL_ID_PUBLIC as Oid;
    } else {
        if IsBootstrapProcessingMode() {
            (*aip).ai_grantee = boot_get_role_oid(name.as_ptr());
        } else {
            (*aip).ai_grantee = get_role_oid(name.as_ptr(), true);
        }
        if !OidIsValid((*aip).ai_grantee) {
            ereturn!(
                escontext,
                null(),
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!("role \"%s\" does not exist", name.as_ptr())
            );
        }
    }

    /*
     * XXX Allow a degree of backward compatibility by defaulting the grantor
     * to the superuser.  We condone that practice in the catalog .dat files
     * (i.e., in bootstrap mode) for brevity; otherwise, issue a warning.
     */
    if *s == b'/' as c_char {
        s = getid(s.add(1), name2.as_mut_ptr(), escontext);
        if s.is_null() {
            return null();
        }
        if name2[0] == b'\0' as c_char {
            ereturn!(
                escontext,
                null(),
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("a name must follow the \"/\" sign")
            );
        }
        if IsBootstrapProcessingMode() {
            (*aip).ai_grantor = boot_get_role_oid(name2.as_ptr());
        } else {
            (*aip).ai_grantor = get_role_oid(name2.as_ptr(), true);
        }
        if !OidIsValid((*aip).ai_grantor) {
            ereturn!(
                escontext,
                null(),
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!("role \"%s\" does not exist", name2.as_ptr())
            );
        }
    } else {
        (*aip).ai_grantor = BOOTSTRAP_SUPERUSERID as Oid;
        if !IsBootstrapProcessingMode() {
            /* the int constant is passed for %u */
            ereport!(
                WARNING,
                errcode(ERRCODE_INVALID_GRANTOR),
                errmsg!(
                    "defaulting grantor to user ID %u",
                    BOOTSTRAP_SUPERUSERID as c_uint
                )
            );
        }
    }

    ACLITEM_SET_PRIVS_GOPTIONS(aip, privs, goption);

    s
}

/*
 * allocacl
 *		Allocates storage for a new Acl with 'n' entries.
 *
 * RETURNS:
 *		the new Acl
 */
unsafe fn allocacl(n: c_int) -> *mut Acl {
    pg_func!(allocacl);
    let new_acl: *mut Acl;
    let size: Size;

    if n < 0 {
        elog!(ERROR, "invalid size: %d", n);
    }
    size = ACL_N_SIZE(n);
    new_acl = palloc0(size) as *mut Acl;
    SET_VARSIZE(new_acl, size);
    (*new_acl).ndim = 1;
    (*new_acl).dataoffset = 0; /* we never put in any nulls */
    (*new_acl).elemtype = ACLITEMOID as Oid;
    *ARR_LBOUND(new_acl) = 1;
    *ARR_DIMS(new_acl) = n;
    new_acl
}

/*
 * Create a zero-entry ACL
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_empty_acl() -> *mut Acl {
    allocacl(0)
}

/*
 * Copy an ACL
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aclcopy(orig_acl: *const Acl) -> *mut Acl {
    let result_acl: *mut Acl;

    result_acl = allocacl(ACL_NUM(orig_acl));

    /* the int count is converted to size_t by the multiplication */
    memcpy(
        ACL_DAT(result_acl) as *mut c_void,
        ACL_DAT(orig_acl) as *const c_void,
        (ACL_NUM(orig_acl) as usize).wrapping_mul(size_of::<AclItem>()),
    );

    result_acl
}

/*
 * Concatenate two ACLs
 *
 * This is a bit cheesy, since we may produce an ACL with redundant entries.
 * Be careful what the result is used for!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aclconcat(left_acl: *const Acl, right_acl: *const Acl) -> *mut Acl {
    let result_acl: *mut Acl;

    result_acl = allocacl(ACL_NUM(left_acl).wrapping_add(ACL_NUM(right_acl)));

    memcpy(
        ACL_DAT(result_acl) as *mut c_void,
        ACL_DAT(left_acl) as *const c_void,
        (ACL_NUM(left_acl) as usize).wrapping_mul(size_of::<AclItem>()),
    );

    memcpy(
        ACL_DAT(result_acl).offset(ACL_NUM(left_acl) as isize) as *mut c_void,
        ACL_DAT(right_acl) as *const c_void,
        (ACL_NUM(right_acl) as usize).wrapping_mul(size_of::<AclItem>()),
    );

    result_acl
}

/*
 * Merge two ACLs
 *
 * This produces a properly merged ACL with no redundant entries.
 * Returns NULL on NULL input.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aclmerge(
    left_acl: *const Acl,
    right_acl: *const Acl,
    ownerId: Oid,
) -> *mut Acl {
    let mut result_acl: *mut Acl;
    let mut aip: *mut AclItem;
    let mut i: c_int;
    let num: c_int;

    /* Check for cases where one or both are empty/null */
    if left_acl.is_null() || ACL_NUM(left_acl) == 0 {
        if right_acl.is_null() || ACL_NUM(right_acl) == 0 {
            return null_mut();
        } else {
            return aclcopy(right_acl);
        }
    } else if right_acl.is_null() || ACL_NUM(right_acl) == 0 {
        return aclcopy(left_acl);
    }

    /* Merge them the hard way, one item at a time */
    result_acl = aclcopy(left_acl);

    aip = ACL_DAT(right_acl);
    num = ACL_NUM(right_acl);

    i = 0;
    while i < num {
        let tmp_acl: *mut Acl;

        tmp_acl = aclupdate(result_acl, aip, ACL_MODECHG_ADD, ownerId, DROP_RESTRICT);
        pfree(result_acl as *mut c_void);
        result_acl = tmp_acl;
        i += 1;
        aip = aip.add(1);
    }

    result_acl
}

/*
 * Sort the items in an ACL (into an arbitrary but consistent order)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aclitemsort(acl: *mut Acl) {
    if !acl.is_null() && ACL_NUM(acl) > 1 {
        /* the int count is converted to size_t by the call */
        qsort(
            ACL_DAT(acl),
            ACL_NUM(acl) as usize,
            size_of::<AclItem>(),
            aclitemComparator,
        );
    }
}

/*
 * Check if two ACLs are exactly equal
 *
 * This will not detect equality if the two arrays contain the same items
 * in different orders.  To handle that case, sort both inputs first,
 * using aclitemsort().
 */
#[allow(clippy::needless_bool)] /* the C's shape */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aclequal(left_acl: *const Acl, right_acl: *const Acl) -> bool {
    /* Check for cases where one or both are empty/null */
    if left_acl.is_null() || ACL_NUM(left_acl) == 0 {
        if right_acl.is_null() || ACL_NUM(right_acl) == 0 {
            return true;
        } else {
            return false;
        }
    } else if right_acl.is_null() || ACL_NUM(right_acl) == 0 {
        return false;
    }

    if ACL_NUM(left_acl) != ACL_NUM(right_acl) {
        return false;
    }

    if memcmp(
        ACL_DAT(left_acl) as *const c_void,
        ACL_DAT(right_acl) as *const c_void,
        (ACL_NUM(left_acl) as usize).wrapping_mul(size_of::<AclItem>()),
    ) == 0
    {
        return true;
    }

    false
}

/*
 * Verify that an ACL array is acceptable (one-dimensional and has no nulls)
 */
unsafe fn check_acl(acl: *const Acl) {
    pg_func!(check_acl);
    if ARR_ELEMTYPE(acl) != ACLITEMOID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("ACL array contains wrong data type")
        );
    }
    if ARR_NDIM(acl) != 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("ACL arrays must be one-dimensional")
        );
    }
    if ARR_HASNULL(acl) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
            errmsg!("ACL arrays must not contain null values")
        );
    }
}

/*
 * aclitemin
 *		Allocates storage for, and fills in, a new AclItem given a string
 *		's' that contains an ACL specification.  See aclparse for details.
 *
 * RETURNS:
 *		the new AclItem
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aclitemin(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(aclitemin);
    let mut s: *const c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;
    let aip: *mut AclItem;

    aip = palloc_object::<AclItem>();

    s = aclparse(s, aip, escontext);
    if s.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    while isspace(*s as c_uchar as c_int) != 0 {
        s = s.add(1);
    }
    if *s != 0 as c_char {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("extra garbage at the end of the ACL specification")
        );
    }

    PointerGetDatum(aip)
}

/*
 * aclitemout
 *		Allocates storage for, and fills in, a new null-delimited string
 *		containing a formatted ACL specification.  See aclparse for details.
 *
 *		In bootstrap mode, this is called for debug printouts (initdb -d).
 *		We could ask bootstrap.c to provide an inverse of boot_get_role_oid(),
 *		but it seems at least as useful to just print numeric role OIDs.
 *
 * RETURNS:
 *		the new string
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aclitemout(fcinfo: FunctionCallInfo) -> Datum {
    let aip: *mut AclItem = PG_GETARG_ACLITEM_P(fcinfo, 0);
    let mut p: *mut c_char;
    let out: *mut c_char;
    let mut htup: HeapTuple;
    let mut i: c_uint;

    /* the int terms are converted to size_t by the addition */
    out = palloc(
        strlen(c"=/".as_ptr())
            + (2 * N_ACL_RIGHTS) as usize
            + (2 * (2 * NAMEDATALEN as c_int + 2)) as usize
            + 1,
    ) as *mut c_char;

    p = out;
    *p = b'\0' as c_char;

    if (*aip).ai_grantee != ACL_ID_PUBLIC as Oid {
        if !IsBootstrapProcessingMode() {
            htup = SearchSysCache1(AUTHOID, ObjectIdGetDatum((*aip).ai_grantee));
        } else {
            htup = null_mut();
        }
        if HeapTupleIsValid(htup) {
            putid(
                p,
                NameStr(&raw const (*(GETSTRUCT(htup) as Form_pg_authid)).rolname),
            );
            ReleaseSysCache(htup);
        } else {
            /* No such entry, or bootstrap mode: print numeric OID */
            sprintf!(p, "%u", (*aip).ai_grantee);
        }
    }
    while *p != 0 as c_char {
        p = p.add(1);
    }

    *p = b'=' as c_char;
    p = p.add(1);

    /* N_ACL_RIGHTS is converted to unsigned int for the comparison */
    i = 0;
    while i < N_ACL_RIGHTS as c_uint {
        if ACLITEM_GET_PRIVS(*aip) & ((1 as uint64) << i) != 0 {
            *p = *ACL_ALL_RIGHTS_STR.as_ptr().add(i as usize);
            p = p.add(1);
        }
        if ACLITEM_GET_GOPTIONS(*aip) & ((1 as uint64) << i) != 0 {
            *p = b'*' as c_char;
            p = p.add(1);
        }
        i += 1;
    }

    *p = b'/' as c_char;
    p = p.add(1);
    *p = b'\0' as c_char;

    if !IsBootstrapProcessingMode() {
        htup = SearchSysCache1(AUTHOID, ObjectIdGetDatum((*aip).ai_grantor));
    } else {
        htup = null_mut();
    }
    if HeapTupleIsValid(htup) {
        putid(
            p,
            NameStr(&raw const (*(GETSTRUCT(htup) as Form_pg_authid)).rolname),
        );
        ReleaseSysCache(htup);
    } else {
        /* No such entry, or bootstrap mode: print numeric OID */
        sprintf!(p, "%u", (*aip).ai_grantor);
    }

    CStringGetDatum(out)
}

/*
 * aclitem_match
 *		Two AclItems are considered to match iff they have the same
 *		grantee and grantor; the privileges are ignored.
 */
unsafe fn aclitem_match(a1: *const AclItem, a2: *const AclItem) -> bool {
    (*a1).ai_grantee == (*a2).ai_grantee && (*a1).ai_grantor == (*a2).ai_grantor
}

/*
 * aclitemComparator
 *		qsort comparison function for AclItems
 */
unsafe extern "C" fn aclitemComparator(arg1: *const c_void, arg2: *const c_void) -> c_int {
    let a1: *const AclItem = arg1 as *const AclItem;
    let a2: *const AclItem = arg2 as *const AclItem;

    if (*a1).ai_grantee > (*a2).ai_grantee {
        return 1;
    }
    if (*a1).ai_grantee < (*a2).ai_grantee {
        return -1;
    }
    if (*a1).ai_grantor > (*a2).ai_grantor {
        return 1;
    }
    if (*a1).ai_grantor < (*a2).ai_grantor {
        return -1;
    }
    if (*a1).ai_privs > (*a2).ai_privs {
        return 1;
    }
    if (*a1).ai_privs < (*a2).ai_privs {
        return -1;
    }
    0
}

/*
 * aclitem equality operator
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aclitem_eq(fcinfo: FunctionCallInfo) -> Datum {
    let a1: *mut AclItem = PG_GETARG_ACLITEM_P(fcinfo, 0);
    let a2: *mut AclItem = PG_GETARG_ACLITEM_P(fcinfo, 1);
    let result: bool;

    result = (*a1).ai_privs == (*a2).ai_privs
        && (*a1).ai_grantee == (*a2).ai_grantee
        && (*a1).ai_grantor == (*a2).ai_grantor;
    BoolGetDatum(result)
}

/*
 * aclitem hash function
 *
 * We make aclitems hashable not so much because anyone is likely to hash
 * them, as because we want array equality to work on aclitem arrays, and
 * with the typcache mechanism we must have a hash or btree opclass.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_aclitem(fcinfo: FunctionCallInfo) -> Datum {
    let a: *mut AclItem = PG_GETARG_ACLITEM_P(fcinfo, 0);

    /* not very bright, but avoids any issue of padding in struct */
    /* the Oids are converted to uint64 by the addition, which wraps */
    UInt32GetDatum(
        (*a).ai_privs
            .wrapping_add((*a).ai_grantee as uint64)
            .wrapping_add((*a).ai_grantor as uint64) as uint32,
    )
}

/*
 * 64-bit hash function for aclitem.
 *
 * Similar to hash_aclitem, but accepts a seed and returns a uint64 value.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_aclitem_extended(fcinfo: FunctionCallInfo) -> Datum {
    let a: *mut AclItem = PG_GETARG_ACLITEM_P(fcinfo, 0);
    let seed: uint64 = PG_GETARG_INT64(fcinfo, 1) as uint64;
    let sum: uint32 = (*a)
        .ai_privs
        .wrapping_add((*a).ai_grantee as uint64)
        .wrapping_add((*a).ai_grantor as uint64) as uint32;

    if seed == 0 {
        UInt64GetDatum(sum as uint64)
    } else {
        hash_uint32_extended(sum, seed)
    }
}

/*
 * acldefault()  --- create an ACL describing default access permissions
 *
 * Change this routine if you want to alter the default access policy for
 * newly-created objects (or any object with a NULL acl entry).  When
 * you make a change here, don't forget to update the GRANT man page,
 * which explains all the default permissions.
 *
 * Note that these are the hard-wired "defaults" that are used in the
 * absence of any pg_default_acl entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn acldefault(objtype: ObjectType, ownerId: Oid) -> *mut Acl {
    pg_func!(acldefault);
    let world_default: AclMode;
    let owner_default: AclMode;
    let mut nacl: c_int;
    let acl: *mut Acl;
    let mut aip: *mut AclItem;

    /* each int mask is converted to AclMode by the assignment */
    match objtype {
        OBJECT_COLUMN => {
            /* by default, columns have no extra privileges */
            world_default = ACL_NO_RIGHTS as AclMode;
            owner_default = ACL_NO_RIGHTS as AclMode;
        }
        OBJECT_TABLE => {
            world_default = ACL_NO_RIGHTS as AclMode;
            owner_default = ACL_ALL_RIGHTS_RELATION as AclMode;
        }
        OBJECT_SEQUENCE => {
            world_default = ACL_NO_RIGHTS as AclMode;
            owner_default = ACL_ALL_RIGHTS_SEQUENCE as AclMode;
        }
        OBJECT_DATABASE => {
            /* for backwards compatibility, grant some rights by default */
            world_default = (ACL_CREATE_TEMP | ACL_CONNECT) as AclMode;
            owner_default = ACL_ALL_RIGHTS_DATABASE as AclMode;
        }
        OBJECT_FUNCTION => {
            /* Grant EXECUTE by default, for now */
            world_default = ACL_EXECUTE as AclMode;
            owner_default = ACL_ALL_RIGHTS_FUNCTION as AclMode;
        }
        OBJECT_LANGUAGE => {
            /* Grant USAGE by default, for now */
            world_default = ACL_USAGE as AclMode;
            owner_default = ACL_ALL_RIGHTS_LANGUAGE as AclMode;
        }
        OBJECT_LARGEOBJECT => {
            world_default = ACL_NO_RIGHTS as AclMode;
            owner_default = ACL_ALL_RIGHTS_LARGEOBJECT as AclMode;
        }
        OBJECT_SCHEMA => {
            world_default = ACL_NO_RIGHTS as AclMode;
            owner_default = ACL_ALL_RIGHTS_SCHEMA as AclMode;
        }
        OBJECT_TABLESPACE => {
            world_default = ACL_NO_RIGHTS as AclMode;
            owner_default = ACL_ALL_RIGHTS_TABLESPACE as AclMode;
        }
        OBJECT_FDW => {
            world_default = ACL_NO_RIGHTS as AclMode;
            owner_default = ACL_ALL_RIGHTS_FDW as AclMode;
        }
        OBJECT_FOREIGN_SERVER => {
            world_default = ACL_NO_RIGHTS as AclMode;
            owner_default = ACL_ALL_RIGHTS_FOREIGN_SERVER as AclMode;
        }
        OBJECT_DOMAIN | OBJECT_TYPE => {
            world_default = ACL_USAGE as AclMode;
            owner_default = ACL_ALL_RIGHTS_TYPE as AclMode;
        }
        OBJECT_PARAMETER_ACL => {
            world_default = ACL_NO_RIGHTS as AclMode;
            owner_default = ACL_ALL_RIGHTS_PARAMETER_ACL as AclMode;
        }
        _ => {
            elog!(ERROR, "unrecognized object type: %d", objtype as c_int);
            /* world_default = ACL_NO_RIGHTS;	keep compiler quiet */
            /* owner_default = ACL_NO_RIGHTS; */
        }
    }

    nacl = 0;
    if world_default != ACL_NO_RIGHTS as AclMode {
        nacl += 1;
    }
    if owner_default != ACL_NO_RIGHTS as AclMode {
        nacl += 1;
    }

    acl = allocacl(nacl);
    aip = ACL_DAT(acl);

    if world_default != ACL_NO_RIGHTS as AclMode {
        (*aip).ai_grantee = ACL_ID_PUBLIC as Oid;
        (*aip).ai_grantor = ownerId;
        ACLITEM_SET_PRIVS_GOPTIONS(aip, world_default, ACL_NO_RIGHTS as AclMode);
        aip = aip.add(1);
    }

    /*
     * Note that the owner's entry shows all ordinary privileges but no grant
     * options.  This is because his grant options come "from the system" and
     * not from his own efforts.  (The SQL spec says that the owner's rights
     * come from a "_SYSTEM" authid.)  However, we do consider that the
     * owner's ordinary privileges are self-granted; this lets him revoke
     * them.  We implement the owner's grant options without any explicit
     * "_SYSTEM"-like ACL entry, by internally special-casing the owner
     * wherever we are testing grant options.
     */
    if owner_default != ACL_NO_RIGHTS as AclMode {
        (*aip).ai_grantee = ownerId;
        (*aip).ai_grantor = ownerId;
        ACLITEM_SET_PRIVS_GOPTIONS(aip, owner_default, ACL_NO_RIGHTS as AclMode);
    }

    acl
}

/*
 * SQL-accessible version of acldefault().  Hackish mapping from "char" type to
 * OBJECT_* values.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn acldefault_sql(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(acldefault_sql);
    let objtypec: c_char = PG_GETARG_CHAR(fcinfo, 0);
    let owner: Oid = PG_GETARG_OID(fcinfo, 1);
    #[allow(unused_assignments)] /* the C's initializer; every path below assigns or errors */
    let mut objtype: ObjectType = 0;

    /*
     * The C switches on the char promoted to int; every case label is an
     * ASCII character, so comparing the byte is the same test.
     */
    match objtypec as u8 {
        b'c' => {
            objtype = OBJECT_COLUMN;
        }
        b'r' => {
            objtype = OBJECT_TABLE;
        }
        b's' => {
            objtype = OBJECT_SEQUENCE;
        }
        b'd' => {
            objtype = OBJECT_DATABASE;
        }
        b'f' => {
            objtype = OBJECT_FUNCTION;
        }
        b'l' => {
            objtype = OBJECT_LANGUAGE;
        }
        b'L' => {
            objtype = OBJECT_LARGEOBJECT;
        }
        b'n' => {
            objtype = OBJECT_SCHEMA;
        }
        b'p' => {
            objtype = OBJECT_PARAMETER_ACL;
        }
        b't' => {
            objtype = OBJECT_TABLESPACE;
        }
        b'F' => {
            objtype = OBJECT_FDW;
        }
        b'S' => {
            objtype = OBJECT_FOREIGN_SERVER;
        }
        b'T' => {
            objtype = OBJECT_TYPE;
        }
        _ => {
            /* the char is promoted to int for %c */
            elog!(
                ERROR,
                "unrecognized object type abbreviation: %c",
                objtypec as c_int
            );
        }
    }

    PointerGetDatum(acldefault(objtype, owner))
}

/*
 * Update an ACL array to add or remove specified privileges.
 *
 *	old_acl: the input ACL array
 *	mod_aip: defines the privileges to be added, removed, or substituted
 *	modechg: ACL_MODECHG_ADD, ACL_MODECHG_DEL, or ACL_MODECHG_EQL
 *	ownerId: Oid of object owner
 *	behavior: RESTRICT or CASCADE behavior for recursive removal
 *
 * ownerid and behavior are only relevant when the update operation specifies
 * deletion of grant options.
 *
 * The result is a modified copy; the input object is not changed.
 *
 * NB: caller is responsible for having detoasted the input ACL, if needed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aclupdate(
    old_acl: *const Acl,
    mod_aip: *const AclItem,
    modechg: c_int,
    ownerId: Oid,
    behavior: DropBehavior,
) -> *mut Acl {
    let mut new_acl: *mut Acl = null_mut();
    let old_aip: *mut AclItem;
    let mut new_aip: *mut AclItem = null_mut();
    let old_rights: AclMode;
    let old_goptions: AclMode;
    let new_rights: AclMode;
    let new_goptions: AclMode;
    let mut dst: c_int;
    let mut num: c_int;

    /* Caller probably already checked old_acl, but be safe */
    check_acl(old_acl);

    /* If granting grant options, check for circularity */
    if modechg != ACL_MODECHG_DEL && ACLITEM_GET_GOPTIONS(*mod_aip) != ACL_NO_RIGHTS as AclMode {
        check_circularity(old_acl, mod_aip, ownerId);
    }

    num = ACL_NUM(old_acl);
    old_aip = ACL_DAT(old_acl);

    /*
     * Search the ACL for an existing entry for this grantee and grantor. If
     * one exists, just modify the entry in-place (well, in the same position,
     * since we actually return a copy); otherwise, insert the new entry at
     * the end.
     */

    dst = 0;
    while dst < num {
        if aclitem_match(mod_aip, old_aip.offset(dst as isize)) {
            /* found a match, so modify existing item */
            new_acl = allocacl(num);
            new_aip = ACL_DAT(new_acl);
            memcpy(
                new_acl as *mut c_void,
                old_acl as *const c_void,
                ACL_SIZE(old_acl),
            );
            break;
        }
        dst += 1;
    }

    if dst == num {
        /* need to append a new item */
        new_acl = allocacl(num.wrapping_add(1));
        new_aip = ACL_DAT(new_acl);
        memcpy(
            new_aip as *mut c_void,
            old_aip as *const c_void,
            (num as usize).wrapping_mul(size_of::<AclItem>()),
        );

        /* initialize the new entry with no permissions */
        (*new_aip.offset(dst as isize)).ai_grantee = (*mod_aip).ai_grantee;
        (*new_aip.offset(dst as isize)).ai_grantor = (*mod_aip).ai_grantor;
        ACLITEM_SET_PRIVS_GOPTIONS(
            new_aip.offset(dst as isize),
            ACL_NO_RIGHTS as AclMode,
            ACL_NO_RIGHTS as AclMode,
        );
        num += 1; /* set num to the size of new_acl */
    }

    old_rights = ACLITEM_GET_RIGHTS(*new_aip.offset(dst as isize));
    old_goptions = ACLITEM_GET_GOPTIONS(*new_aip.offset(dst as isize));

    /* apply the specified permissions change */
    match modechg {
        ACL_MODECHG_ADD => {
            ACLITEM_SET_RIGHTS(
                new_aip.offset(dst as isize),
                old_rights | ACLITEM_GET_RIGHTS(*mod_aip),
            );
        }
        ACL_MODECHG_DEL => {
            ACLITEM_SET_RIGHTS(
                new_aip.offset(dst as isize),
                old_rights & !ACLITEM_GET_RIGHTS(*mod_aip),
            );
        }
        ACL_MODECHG_EQL => {
            ACLITEM_SET_RIGHTS(new_aip.offset(dst as isize), ACLITEM_GET_RIGHTS(*mod_aip));
        }
        _ => {}
    }

    new_rights = ACLITEM_GET_RIGHTS(*new_aip.offset(dst as isize));
    new_goptions = ACLITEM_GET_GOPTIONS(*new_aip.offset(dst as isize));

    /*
     * If the adjusted entry has no permissions, delete it from the list.
     */
    if new_rights == ACL_NO_RIGHTS as AclMode {
        /* the int count is converted to size_t by the multiplication */
        memmove(
            new_aip.offset(dst as isize) as *mut c_void,
            new_aip.offset(dst as isize + 1) as *const c_void,
            ((num - dst - 1) as usize).wrapping_mul(size_of::<AclItem>()),
        );
        /* Adjust array size to be 'num - 1' items */
        *ARR_DIMS(new_acl) = num - 1;
        SET_VARSIZE(new_acl, ACL_N_SIZE(num - 1));
    }

    /*
     * Remove abandoned privileges (cascading revoke).  Currently we can only
     * handle this when the grantee is not PUBLIC.
     */
    if (old_goptions & !new_goptions) != 0 {
        Assert!((*mod_aip).ai_grantee != ACL_ID_PUBLIC as Oid);
        new_acl = recursive_revoke(
            new_acl,
            (*mod_aip).ai_grantee,
            old_goptions & !new_goptions,
            ownerId,
            behavior,
        );
    }

    new_acl
}

/*
 * Update an ACL array to reflect a change of owner to the parent object
 *
 *	old_acl: the input ACL array (must not be NULL)
 *	oldOwnerId: Oid of the old object owner
 *	newOwnerId: Oid of the new object owner
 *
 * The result is a modified copy; the input object is not changed.
 *
 * NB: caller is responsible for having detoasted the input ACL, if needed.
 *
 * Note: the name of this function is a bit of a misnomer, since it will
 * happily make the specified role substitution whether the old role is
 * really the owner of the parent object or merely mentioned in its ACL.
 * But the vast majority of callers use it in connection with ALTER OWNER
 * operations, so we'll keep the name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aclnewowner(
    old_acl: *const Acl,
    oldOwnerId: Oid,
    newOwnerId: Oid,
) -> *mut Acl {
    let new_acl: *mut Acl;
    let new_aip: *mut AclItem;
    let old_aip: *mut AclItem;
    let mut dst_aip: *mut AclItem;
    let mut src_aip: *mut AclItem;
    let mut targ_aip: *mut AclItem;
    let mut newpresent: bool = false;
    let mut dst: c_int;
    let mut src: c_int;
    let mut targ: c_int;
    let num: c_int;

    check_acl(old_acl);

    /*
     * Make a copy of the given ACL, substituting new owner ID for old
     * wherever it appears as either grantor or grantee.  Also note if the new
     * owner ID is already present.
     */
    num = ACL_NUM(old_acl);
    old_aip = ACL_DAT(old_acl);
    new_acl = allocacl(num);
    new_aip = ACL_DAT(new_acl);
    memcpy(
        new_aip as *mut c_void,
        old_aip as *const c_void,
        (num as usize).wrapping_mul(size_of::<AclItem>()),
    );
    dst = 0;
    dst_aip = new_aip;
    while dst < num {
        if (*dst_aip).ai_grantor == oldOwnerId {
            (*dst_aip).ai_grantor = newOwnerId;
        } else if (*dst_aip).ai_grantor == newOwnerId {
            newpresent = true;
        }
        if (*dst_aip).ai_grantee == oldOwnerId {
            (*dst_aip).ai_grantee = newOwnerId;
        } else if (*dst_aip).ai_grantee == newOwnerId {
            newpresent = true;
        }
        dst += 1;
        dst_aip = dst_aip.add(1);
    }

    /*
     * If the old ACL contained any references to the new owner, then we may
     * now have generated an ACL containing duplicate entries.  Find them and
     * merge them so that there are not duplicates.  (This is relatively
     * expensive since we use a stupid O(N^2) algorithm, but it's unlikely to
     * be the normal case.)
     *
     * To simplify deletion of duplicate entries, we temporarily leave them in
     * the array but set their privilege masks to zero; when we reach such an
     * entry it's just skipped.  (Thus, a side effect of this code will be to
     * remove privilege-free entries, should there be any in the input.)  dst
     * is the next output slot, targ is the currently considered input slot
     * (always >= dst), and src scans entries to the right of targ looking for
     * duplicates.  Once an entry has been emitted to dst it is known
     * duplicate-free and need not be considered anymore.
     */
    if newpresent {
        dst = 0;
        targ = 0;
        targ_aip = new_aip;
        while targ < num {
            /* ignore if deleted in an earlier pass */
            if ACLITEM_GET_RIGHTS(*targ_aip) == ACL_NO_RIGHTS as AclMode {
                targ += 1;
                targ_aip = targ_aip.add(1);
                continue;
            }
            /* find and merge any duplicates */
            src = targ + 1;
            src_aip = targ_aip.add(1);
            while src < num {
                if ACLITEM_GET_RIGHTS(*src_aip) == ACL_NO_RIGHTS as AclMode {
                    src += 1;
                    src_aip = src_aip.add(1);
                    continue;
                }
                if aclitem_match(targ_aip, src_aip) {
                    ACLITEM_SET_RIGHTS(
                        targ_aip,
                        ACLITEM_GET_RIGHTS(*targ_aip) | ACLITEM_GET_RIGHTS(*src_aip),
                    );
                    /* mark the duplicate deleted */
                    ACLITEM_SET_RIGHTS(src_aip, ACL_NO_RIGHTS as AclMode);
                }
                src += 1;
                src_aip = src_aip.add(1);
            }
            /* and emit to output */
            *new_aip.offset(dst as isize) = *targ_aip;
            dst += 1;
            targ += 1;
            targ_aip = targ_aip.add(1);
        }
        /* Adjust array size to be 'dst' items */
        *ARR_DIMS(new_acl) = dst;
        SET_VARSIZE(new_acl, ACL_N_SIZE(dst));
    }

    new_acl
}

/*
 * When granting grant options, we must disallow attempts to set up circular
 * chains of grant options.  Suppose A (the object owner) grants B some
 * privileges with grant option, and B re-grants them to C.  If C could
 * grant the privileges to B as well, then A would be unable to effectively
 * revoke the privileges from B, since recursive_revoke would consider that
 * B still has 'em from C.
 *
 * We check for this by recursively deleting all grant options belonging to
 * the target grantee, and then seeing if the would-be grantor still has the
 * grant option or not.
 */
unsafe fn check_circularity(old_acl: *const Acl, mod_aip: *const AclItem, ownerId: Oid) {
    pg_func!(check_circularity);
    let mut acl: *mut Acl;
    let mut aip: *mut AclItem;
    let mut i: c_int;
    let mut num: c_int;
    let mut own_privs: AclMode;

    check_acl(old_acl);

    /*
     * For now, grant options can only be granted to roles, not PUBLIC.
     * Otherwise we'd have to work a bit harder here.
     */
    Assert!((*mod_aip).ai_grantee != ACL_ID_PUBLIC as Oid);

    /* The owner always has grant options, no need to check */
    if (*mod_aip).ai_grantor == ownerId {
        return;
    }

    /* Make a working copy */
    acl = allocacl(ACL_NUM(old_acl));
    memcpy(
        acl as *mut c_void,
        old_acl as *const c_void,
        ACL_SIZE(old_acl),
    );

    /* Zap all grant options of target grantee, plus what depends on 'em */
    'cc_restart: loop {
        num = ACL_NUM(acl);
        aip = ACL_DAT(acl);
        i = 0;
        while i < num {
            if (*aip.offset(i as isize)).ai_grantee == (*mod_aip).ai_grantee
                && ACLITEM_GET_GOPTIONS(*aip.offset(i as isize)) != ACL_NO_RIGHTS as AclMode
            {
                let new_acl: *mut Acl;

                /* We'll actually zap ordinary privs too, but no matter */
                new_acl = aclupdate(
                    acl,
                    aip.offset(i as isize),
                    ACL_MODECHG_DEL,
                    ownerId,
                    DROP_CASCADE,
                );

                pfree(acl as *mut c_void);
                acl = new_acl;

                continue 'cc_restart;
            }
            i += 1;
        }
        break;
    }

    /* Now we can compute grantor's independently-derived privileges */
    own_privs = aclmask(
        acl,
        (*mod_aip).ai_grantor,
        ownerId,
        ACL_GRANT_OPTION_FOR(ACLITEM_GET_GOPTIONS(*mod_aip)),
        ACLMASK_ALL,
    );
    own_privs = ACL_OPTION_TO_PRIVS(own_privs);

    if (ACLITEM_GET_GOPTIONS(*mod_aip) & !own_privs) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_GRANT_OPERATION),
            errmsg!("grant options cannot be granted back to your own grantor")
        );
    }

    pfree(acl as *mut c_void);
}

/*
 * Ensure that no privilege is "abandoned".  A privilege is abandoned
 * if the user that granted the privilege loses the grant option.  (So
 * the chain through which it was granted is broken.)  Either the
 * abandoned privileges are revoked as well, or an error message is
 * printed, depending on the drop behavior option.
 *
 *	acl: the input ACL list
 *	grantee: the user from whom some grant options have been revoked
 *	revoke_privs: the grant options being revoked
 *	ownerId: Oid of object owner
 *	behavior: RESTRICT or CASCADE behavior for recursive removal
 *
 * The input Acl object is pfree'd if replaced.
 */
unsafe fn recursive_revoke(
    mut acl: *mut Acl,
    grantee: Oid,
    mut revoke_privs: AclMode,
    ownerId: Oid,
    behavior: DropBehavior,
) -> *mut Acl {
    pg_func!(recursive_revoke);
    let still_has: AclMode;
    let mut aip: *mut AclItem;
    let mut i: c_int;
    let mut num: c_int;

    check_acl(acl);

    /* The owner can never truly lose grant options, so short-circuit */
    if grantee == ownerId {
        return acl;
    }

    /* The grantee might still have some grant options via another grantor */
    still_has = aclmask(
        acl,
        grantee,
        ownerId,
        ACL_GRANT_OPTION_FOR(revoke_privs),
        ACLMASK_ALL,
    );
    revoke_privs &= !ACL_OPTION_TO_PRIVS(still_has);
    if revoke_privs == ACL_NO_RIGHTS as AclMode {
        return acl;
    }

    'restart: loop {
        num = ACL_NUM(acl);
        aip = ACL_DAT(acl);
        i = 0;
        while i < num {
            if (*aip.offset(i as isize)).ai_grantor == grantee
                && (ACLITEM_GET_PRIVS(*aip.offset(i as isize)) & revoke_privs) != 0
            {
                /* the C leaves mod_acl uninitialized; every field is set below */
                let mut mod_acl: AclItem = AclItem {
                    ai_grantee: 0,
                    ai_grantor: 0,
                    ai_privs: 0,
                };
                let new_acl: *mut Acl;

                if behavior == DROP_RESTRICT {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DEPENDENT_OBJECTS_STILL_EXIST),
                        errmsg!("dependent privileges exist"),
                        errhint!("Use CASCADE to revoke them too.")
                    );
                }

                mod_acl.ai_grantor = grantee;
                mod_acl.ai_grantee = (*aip.offset(i as isize)).ai_grantee;
                ACLITEM_SET_PRIVS_GOPTIONS(&raw mut mod_acl, revoke_privs, revoke_privs);

                new_acl = aclupdate(acl, &raw const mod_acl, ACL_MODECHG_DEL, ownerId, behavior);

                pfree(acl as *mut c_void);
                acl = new_acl;

                continue 'restart;
            }
            i += 1;
        }
        break;
    }

    acl
}

/*
 * aclmask --- compute bitmask of all privileges held by roleid.
 *
 * When 'how' = ACLMASK_ALL, this simply returns the privilege bits
 * held by the given roleid according to the given ACL list, ANDed
 * with 'mask'.  (The point of passing 'mask' is to let the routine
 * exit early if all privileges of interest have been found.)
 *
 * When 'how' = ACLMASK_ANY, returns as soon as any bit in the mask
 * is known true.  (This lets us exit soonest in cases where the
 * caller is only going to test for zero or nonzero result.)
 *
 * Usage patterns:
 *
 * To see if any of a set of privileges are held:
 *		if (aclmask(acl, roleid, ownerId, privs, ACLMASK_ANY) != 0)
 *
 * To see if all of a set of privileges are held:
 *		if (aclmask(acl, roleid, ownerId, privs, ACLMASK_ALL) == privs)
 *
 * To determine exactly which of a set of privileges are held:
 *		heldprivs = aclmask(acl, roleid, ownerId, privs, ACLMASK_ALL);
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aclmask(
    acl: *const Acl,
    roleid: Oid,
    ownerId: Oid,
    mask: AclMode,
    how: AclMaskHow,
) -> AclMode {
    pg_func!(aclmask);
    let mut result: AclMode;
    let mut remaining: AclMode;
    let aidat: *mut AclItem;
    let mut i: c_int;
    let num: c_int;

    /*
     * Null ACL should not happen, since caller should have inserted
     * appropriate default
     */
    if acl.is_null() {
        elog!(ERROR, "null ACL");
    }

    check_acl(acl);

    /* Quick exit for mask == 0 */
    if mask == 0 {
        return 0;
    }

    result = 0;

    /* Owner always implicitly has all grant options */
    if (mask & ACLITEM_ALL_GOPTION_BITS) != 0 && has_privs_of_role(roleid, ownerId) {
        result = mask & ACLITEM_ALL_GOPTION_BITS;
        if if how == ACLMASK_ALL {
            result == mask
        } else {
            result != 0
        } {
            return result;
        }
    }

    num = ACL_NUM(acl);
    aidat = ACL_DAT(acl);

    /*
     * Check privileges granted directly to roleid or to public
     */
    i = 0;
    while i < num {
        let aidata: *mut AclItem = aidat.offset(i as isize);

        if (*aidata).ai_grantee == ACL_ID_PUBLIC as Oid || (*aidata).ai_grantee == roleid {
            result |= (*aidata).ai_privs & mask;
            if if how == ACLMASK_ALL {
                result == mask
            } else {
                result != 0
            } {
                return result;
            }
        }
        i += 1;
    }

    /*
     * Check privileges granted indirectly via role memberships. We do this in
     * a separate pass to minimize expensive indirect membership tests.  In
     * particular, it's worth testing whether a given ACL entry grants any
     * privileges still of interest before we perform the has_privs_of_role
     * test.
     */
    remaining = mask & !result;
    i = 0;
    while i < num {
        let aidata: *mut AclItem = aidat.offset(i as isize);

        if (*aidata).ai_grantee == ACL_ID_PUBLIC as Oid || (*aidata).ai_grantee == roleid {
            i += 1;
            continue; /* already checked it */
        }

        if ((*aidata).ai_privs & remaining) != 0 && has_privs_of_role(roleid, (*aidata).ai_grantee)
        {
            result |= (*aidata).ai_privs & mask;
            if if how == ACLMASK_ALL {
                result == mask
            } else {
                result != 0
            } {
                return result;
            }
            remaining = mask & !result;
        }
        i += 1;
    }

    result
}

/*
 * aclmask_direct --- compute bitmask of all privileges held by roleid.
 *
 * This is exactly like aclmask() except that we consider only privileges
 * held *directly* by roleid, not those inherited via role membership.
 */
unsafe fn aclmask_direct(
    acl: *const Acl,
    roleid: Oid,
    ownerId: Oid,
    mask: AclMode,
    how: AclMaskHow,
) -> AclMode {
    pg_func!(aclmask_direct);
    let mut result: AclMode;
    let aidat: *mut AclItem;
    let mut i: c_int;
    let num: c_int;

    /*
     * Null ACL should not happen, since caller should have inserted
     * appropriate default
     */
    if acl.is_null() {
        elog!(ERROR, "null ACL");
    }

    check_acl(acl);

    /* Quick exit for mask == 0 */
    if mask == 0 {
        return 0;
    }

    result = 0;

    /* Owner always implicitly has all grant options */
    if (mask & ACLITEM_ALL_GOPTION_BITS) != 0 && roleid == ownerId {
        result = mask & ACLITEM_ALL_GOPTION_BITS;
        if if how == ACLMASK_ALL {
            result == mask
        } else {
            result != 0
        } {
            return result;
        }
    }

    num = ACL_NUM(acl);
    aidat = ACL_DAT(acl);

    /*
     * Check privileges granted directly to roleid (and not to public)
     */
    i = 0;
    while i < num {
        let aidata: *mut AclItem = aidat.offset(i as isize);

        if (*aidata).ai_grantee == roleid {
            result |= (*aidata).ai_privs & mask;
            if if how == ACLMASK_ALL {
                result == mask
            } else {
                result != 0
            } {
                return result;
            }
        }
        i += 1;
    }

    result
}

/*
 * aclmembers
 *		Find out all the roleids mentioned in an Acl.
 *		Note that we do not distinguish grantors from grantees.
 *
 * *roleids is set to point to a palloc'd array containing distinct OIDs
 * in sorted order.  The length of the array is the function result.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aclmembers(acl: *const Acl, roleids: *mut *mut Oid) -> c_int {
    let list: *mut Oid;
    let acldat: *const AclItem;
    let mut i: c_int;
    let mut j: c_int;

    if acl.is_null() || ACL_NUM(acl) == 0 {
        *roleids = null_mut();
        return 0;
    }

    check_acl(acl);

    /* Allocate the worst-case space requirement */
    /* ACL_NUM(acl) * 2 is an int, converted to size_t by the multiplication */
    list =
        palloc((ACL_NUM(acl).wrapping_mul(2) as usize).wrapping_mul(size_of::<Oid>())) as *mut Oid;
    acldat = ACL_DAT(acl);

    /*
     * Walk the ACL collecting mentioned RoleIds.
     */
    j = 0;
    i = 0;
    while i < ACL_NUM(acl) {
        let ai: *const AclItem = acldat.offset(i as isize);

        if (*ai).ai_grantee != ACL_ID_PUBLIC as Oid {
            *list.offset(j as isize) = (*ai).ai_grantee;
            j += 1;
        }
        /* grantor is currently never PUBLIC, but let's check anyway */
        if (*ai).ai_grantor != ACL_ID_PUBLIC as Oid {
            *list.offset(j as isize) = (*ai).ai_grantor;
            j += 1;
        }
        i += 1;
    }

    /* Sort the array */
    /* the int count is converted to size_t by the call */
    qsort(list, j as usize, size_of::<Oid>(), oid_cmp);

    /*
     * We could repalloc the array down to minimum size, but it's hardly worth
     * it since it's only transient memory.
     */
    *roleids = list;

    /* Remove duplicates from the array */
    /* the size_t result is converted to the function's int */
    qunique(list, j as usize, size_of::<Oid>(), oid_cmp) as c_int
}

/*
 * aclinsert (exported function)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aclinsert(_fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(aclinsert);
    ereport!(
        ERROR,
        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
        errmsg!("aclinsert is no longer supported")
    );

    /* PG_RETURN_NULL();	keep compiler quiet: unreachable here */
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aclremove(_fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(aclremove);
    ereport!(
        ERROR,
        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
        errmsg!("aclremove is no longer supported")
    );

    /* PG_RETURN_NULL();	keep compiler quiet: unreachable here */
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aclcontains(fcinfo: FunctionCallInfo) -> Datum {
    let acl: *mut Acl = PG_GETARG_ACL_P(fcinfo, 0);
    let aip: *mut AclItem = PG_GETARG_ACLITEM_P(fcinfo, 1);
    let aidat: *mut AclItem;
    let mut i: c_int;
    let num: c_int;

    check_acl(acl);
    num = ACL_NUM(acl);
    aidat = ACL_DAT(acl);
    i = 0;
    while i < num {
        if (*aip).ai_grantee == (*aidat.offset(i as isize)).ai_grantee
            && (*aip).ai_grantor == (*aidat.offset(i as isize)).ai_grantor
            && (ACLITEM_GET_RIGHTS(*aip) & ACLITEM_GET_RIGHTS(*aidat.offset(i as isize)))
                == ACLITEM_GET_RIGHTS(*aip)
        {
            return BoolGetDatum(true);
        }
        i += 1;
    }
    BoolGetDatum(false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn makeaclitem(fcinfo: FunctionCallInfo) -> Datum {
    let grantee: Oid = PG_GETARG_OID(fcinfo, 0);
    let grantor: Oid = PG_GETARG_OID(fcinfo, 1);
    let privtext: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let goption: bool = PG_GETARG_BOOL(fcinfo, 3);
    let result: *mut AclItem;
    let priv_: AclMode;
    /* each int bit is converted to AclMode by the initialization */
    static any_priv_map: [priv_map; 17] = [
        priv_map {
            name: c"SELECT".as_ptr(),
            value: ACL_SELECT as AclMode,
        },
        priv_map {
            name: c"INSERT".as_ptr(),
            value: ACL_INSERT as AclMode,
        },
        priv_map {
            name: c"UPDATE".as_ptr(),
            value: ACL_UPDATE as AclMode,
        },
        priv_map {
            name: c"DELETE".as_ptr(),
            value: ACL_DELETE as AclMode,
        },
        priv_map {
            name: c"TRUNCATE".as_ptr(),
            value: ACL_TRUNCATE as AclMode,
        },
        priv_map {
            name: c"REFERENCES".as_ptr(),
            value: ACL_REFERENCES as AclMode,
        },
        priv_map {
            name: c"TRIGGER".as_ptr(),
            value: ACL_TRIGGER as AclMode,
        },
        priv_map {
            name: c"EXECUTE".as_ptr(),
            value: ACL_EXECUTE as AclMode,
        },
        priv_map {
            name: c"USAGE".as_ptr(),
            value: ACL_USAGE as AclMode,
        },
        priv_map {
            name: c"CREATE".as_ptr(),
            value: ACL_CREATE as AclMode,
        },
        priv_map {
            name: c"TEMP".as_ptr(),
            value: ACL_CREATE_TEMP as AclMode,
        },
        priv_map {
            name: c"TEMPORARY".as_ptr(),
            value: ACL_CREATE_TEMP as AclMode,
        },
        priv_map {
            name: c"CONNECT".as_ptr(),
            value: ACL_CONNECT as AclMode,
        },
        priv_map {
            name: c"SET".as_ptr(),
            value: ACL_SET as AclMode,
        },
        priv_map {
            name: c"ALTER SYSTEM".as_ptr(),
            value: ACL_ALTER_SYSTEM as AclMode,
        },
        priv_map {
            name: c"MAINTAIN".as_ptr(),
            value: ACL_MAINTAIN as AclMode,
        },
        priv_map {
            name: null(),
            value: 0,
        },
    ];

    priv_ = convert_any_priv_string(privtext, any_priv_map.as_ptr());

    result = palloc_object::<AclItem>();

    (*result).ai_grantee = grantee;
    (*result).ai_grantor = grantor;

    ACLITEM_SET_PRIVS_GOPTIONS(
        result,
        priv_,
        if goption {
            priv_
        } else {
            ACL_NO_RIGHTS as AclMode
        },
    );

    PointerGetDatum(result)
}

/*
 * convert_any_priv_string: recognize privilege strings for has_foo_privilege
 *
 * We accept a comma-separated list of case-insensitive privilege names,
 * producing a bitmask of the OR'd privilege bits.  We are liberal about
 * whitespace between items, not so much about whitespace within items.
 * The allowed privilege names are given as an array of priv_map structs,
 * terminated by one with a NULL name pointer.
 */
unsafe fn convert_any_priv_string(
    priv_type_text: *mut text,
    privileges: *const priv_map,
) -> AclMode {
    pg_func!(convert_any_priv_string);
    let mut result: AclMode = 0;
    let priv_type: *mut c_char = text_to_cstring(priv_type_text);
    let mut chunk: *mut c_char;
    let mut next_chunk: *mut c_char;

    /* We rely on priv_type being a private, modifiable string */
    chunk = priv_type;
    while !chunk.is_null() {
        let mut chunk_len: c_int;
        let mut this_priv: *const priv_map;

        /* Split string at commas */
        next_chunk = strchr(chunk, b',' as c_int);
        if !next_chunk.is_null() {
            *next_chunk = b'\0' as c_char;
            next_chunk = next_chunk.add(1);
        }

        /* Drop leading/trailing whitespace in this chunk */
        while *chunk != 0 as c_char && isspace(*chunk as c_uchar as c_int) != 0 {
            chunk = chunk.add(1);
        }
        /* the size_t length is converted to int by the assignment */
        chunk_len = strlen(chunk) as c_int;
        while chunk_len > 0
            && isspace(*chunk.offset((chunk_len - 1) as isize) as c_uchar as c_int) != 0
        {
            chunk_len -= 1;
        }
        *chunk.offset(chunk_len as isize) = b'\0' as c_char;

        /* Match to the privileges list */
        this_priv = privileges;
        while !(*this_priv).name.is_null() {
            if pg_strcasecmp((*this_priv).name, chunk) == 0 {
                result |= (*this_priv).value;
                break;
            }
            this_priv = this_priv.add(1);
        }
        if (*this_priv).name.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("unrecognized privilege type: \"%s\"", chunk)
            );
        }
        chunk = next_chunk;
    }

    pfree(priv_type as *mut c_void);
    result
}

unsafe fn convert_aclright_to_string(aclright: c_int) -> *const c_char {
    pg_func!(convert_aclright_to_string);
    match aclright {
        ACL_INSERT => c"INSERT".as_ptr(),
        ACL_SELECT => c"SELECT".as_ptr(),
        ACL_UPDATE => c"UPDATE".as_ptr(),
        ACL_DELETE => c"DELETE".as_ptr(),
        ACL_TRUNCATE => c"TRUNCATE".as_ptr(),
        ACL_REFERENCES => c"REFERENCES".as_ptr(),
        ACL_TRIGGER => c"TRIGGER".as_ptr(),
        ACL_EXECUTE => c"EXECUTE".as_ptr(),
        ACL_USAGE => c"USAGE".as_ptr(),
        ACL_CREATE => c"CREATE".as_ptr(),
        ACL_CREATE_TEMP => c"TEMPORARY".as_ptr(),
        ACL_CONNECT => c"CONNECT".as_ptr(),
        ACL_SET => c"SET".as_ptr(),
        ACL_ALTER_SYSTEM => c"ALTER SYSTEM".as_ptr(),
        ACL_MAINTAIN => c"MAINTAIN".as_ptr(),
        _ => {
            elog!(ERROR, "unrecognized aclright: %d", aclright);
            /* return NULL;	unreachable here */
        }
    }
}

/*----------
 * Convert an aclitem[] to a table.
 *
 * Example:
 *
 * aclexplode('{=r/joe,foo=a*w/joe}'::aclitem[])
 *
 * returns the table
 *
 * {{ OID(joe), 0::OID,   'SELECT', false },
 *	{ OID(joe), OID(foo), 'INSERT', true },
 *	{ OID(joe), OID(foo), 'UPDATE', false }}
 *----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aclexplode(fcinfo: FunctionCallInfo) -> Datum {
    let acl: *mut Acl = PG_GETARG_ACL_P(fcinfo, 0);
    let mut funcctx: *mut FuncCallContext;
    let mut idx: *mut c_int;
    let aidat: *mut AclItem;

    if SRF_IS_FIRSTCALL(fcinfo) {
        let tupdesc: TupleDesc;
        let oldcontext: MemoryContext;

        check_acl(acl);

        funcctx = SRF_FIRSTCALL_INIT(fcinfo);
        oldcontext = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);

        /*
         * build tupdesc for result tuples (matches out parameters in pg_proc
         * entry)
         */
        tupdesc = CreateTemplateTupleDesc(4);
        TupleDescInitEntry(
            tupdesc,
            1 as AttrNumber,
            c"grantor".as_ptr(),
            OIDOID as Oid,
            -1,
            0,
        );
        TupleDescInitEntry(
            tupdesc,
            2 as AttrNumber,
            c"grantee".as_ptr(),
            OIDOID as Oid,
            -1,
            0,
        );
        TupleDescInitEntry(
            tupdesc,
            3 as AttrNumber,
            c"privilege_type".as_ptr(),
            TEXTOID as Oid,
            -1,
            0,
        );
        TupleDescInitEntry(
            tupdesc,
            4 as AttrNumber,
            c"is_grantable".as_ptr(),
            BOOLOID as Oid,
            -1,
            0,
        );

        TupleDescFinalize(tupdesc);
        (*funcctx).tuple_desc = BlessTupleDesc(tupdesc);

        /* allocate memory for user context */
        idx = palloc_array::<c_int>(2);
        *idx.add(0) = 0; /* ACL array item index */
        *idx.add(1) = -1; /* privilege type counter */
        (*funcctx).user_fctx = idx as *mut c_void;

        MemoryContextSwitchTo(oldcontext);
    }

    funcctx = SRF_PERCALL_SETUP(fcinfo);
    idx = (*funcctx).user_fctx as *mut c_int;
    aidat = ACL_DAT(acl);

    /* need test here in case acl has no items */
    while *idx.add(0) < ACL_NUM(acl) {
        let aidata: *mut AclItem;
        let priv_bit: AclMode;

        *idx.add(1) += 1;
        if *idx.add(1) == N_ACL_RIGHTS {
            *idx.add(1) = 0;
            *idx.add(0) += 1;
            if *idx.add(0) >= ACL_NUM(acl) {
                /* done */
                break;
            }
        }
        aidata = aidat.offset(*idx.add(0) as isize);
        priv_bit = (1 as uint64) << *idx.add(1);

        if ACLITEM_GET_PRIVS(*aidata) & priv_bit != 0 {
            let result: Datum;
            /* the C leaves values uninitialized; every element is set below */
            let mut values: [Datum; 4] = [0; 4];
            let nulls: [bool; 4] = [false; 4];
            let tuple: HeapTuple;

            values[0] = ObjectIdGetDatum((*aidata).ai_grantor);
            values[1] = ObjectIdGetDatum((*aidata).ai_grantee);
            /* the AclMode bit is converted to the parameter's int */
            values[2] = CStringGetTextDatum(convert_aclright_to_string(priv_bit as c_int));
            values[3] = BoolGetDatum((ACLITEM_GET_GOPTIONS(*aidata) & priv_bit) != 0);

            tuple = heap_form_tuple((*funcctx).tuple_desc, values.as_ptr(), nulls.as_ptr());
            result = HeapTupleGetDatum(tuple);

            SRF_RETURN_NEXT!(fcinfo, funcctx, result);
        }
    }

    SRF_RETURN_DONE!(fcinfo, funcctx);
}

/*
 * has_table_privilege variants
 *		These are all named "has_table_privilege" at the SQL level.
 *		They take various combinations of relation name, relation OID,
 *		user name, user OID, or implicit user = current_user.
 *
 *		The result is a boolean value: true if user has the indicated
 *		privilege, false if not.  The variants that take a relation OID
 *		return NULL if the OID doesn't exist (rather than failing, as
 *		they did before Postgres 8.4).
 */

/*
 * has_table_privilege_name_name
 *		Check user privileges on a table given
 *		name username, text tablename, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_table_privilege_name_name(fcinfo: FunctionCallInfo) -> Datum {
    let rolename: Name = PG_GETARG_NAME(fcinfo, 0);
    let tablename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let roleid: Oid;
    let tableoid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    roleid = get_role_oid_or_public(NameStr(rolename));
    tableoid = convert_table_name(tablename);
    mode = convert_table_priv_string(priv_type_text);

    aclresult = pg_class_aclcheck(tableoid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_table_privilege_name
 *		Check user privileges on a table given
 *		text tablename and text priv name.
 *		current_user is assumed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_table_privilege_name(fcinfo: FunctionCallInfo) -> Datum {
    let tablename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let roleid: Oid;
    let tableoid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    roleid = GetUserId();
    tableoid = convert_table_name(tablename);
    mode = convert_table_priv_string(priv_type_text);

    aclresult = pg_class_aclcheck(tableoid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_table_privilege_name_id
 *		Check user privileges on a table given
 *		name usename, table oid, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_table_privilege_name_id(fcinfo: FunctionCallInfo) -> Datum {
    let username: Name = PG_GETARG_NAME(fcinfo, 0);
    let tableoid: Oid = PG_GETARG_OID(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let roleid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;
    let mut is_missing: bool = false;

    roleid = get_role_oid_or_public(NameStr(username));
    mode = convert_table_priv_string(priv_type_text);

    aclresult = pg_class_aclcheck_ext(tableoid, roleid, mode, &raw mut is_missing);

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_table_privilege_id
 *		Check user privileges on a table given
 *		table oid, and text priv name.
 *		current_user is assumed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_table_privilege_id(fcinfo: FunctionCallInfo) -> Datum {
    let tableoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let roleid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;
    let mut is_missing: bool = false;

    roleid = GetUserId();
    mode = convert_table_priv_string(priv_type_text);

    aclresult = pg_class_aclcheck_ext(tableoid, roleid, mode, &raw mut is_missing);

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_table_privilege_id_name
 *		Check user privileges on a table given
 *		roleid, text tablename, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_table_privilege_id_name(fcinfo: FunctionCallInfo) -> Datum {
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let tablename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let tableoid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    tableoid = convert_table_name(tablename);
    mode = convert_table_priv_string(priv_type_text);

    aclresult = pg_class_aclcheck(tableoid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_table_privilege_id_id
 *		Check user privileges on a table given
 *		roleid, table oid, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_table_privilege_id_id(fcinfo: FunctionCallInfo) -> Datum {
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let tableoid: Oid = PG_GETARG_OID(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let mode: AclMode;
    let aclresult: AclResult;
    let mut is_missing: bool = false;

    mode = convert_table_priv_string(priv_type_text);

    aclresult = pg_class_aclcheck_ext(tableoid, roleid, mode, &raw mut is_missing);

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 *		Support routines for has_table_privilege family.
 */

/*
 * Given a table name expressed as a string, look it up and return Oid
 */
unsafe fn convert_table_name(tablename: *mut text) -> Oid {
    let relrv: *mut RangeVar;

    relrv = makeRangeVarFromNameList(textToQualifiedNameList(tablename));

    /* We might not even have permissions on this relation; don't lock it. */
    RangeVarGetRelid(relrv, NoLock as LOCKMODE, false)
}

/*
 * convert_table_priv_string
 *		Convert text string to AclMode value.
 */
unsafe fn convert_table_priv_string(priv_type_text: *mut text) -> AclMode {
    /* each int bit is converted to AclMode by the initialization */
    static table_priv_map: [priv_map; 17] = [
        priv_map {
            name: c"SELECT".as_ptr(),
            value: ACL_SELECT as AclMode,
        },
        priv_map {
            name: c"SELECT WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_SELECT as AclMode),
        },
        priv_map {
            name: c"INSERT".as_ptr(),
            value: ACL_INSERT as AclMode,
        },
        priv_map {
            name: c"INSERT WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_INSERT as AclMode),
        },
        priv_map {
            name: c"UPDATE".as_ptr(),
            value: ACL_UPDATE as AclMode,
        },
        priv_map {
            name: c"UPDATE WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_UPDATE as AclMode),
        },
        priv_map {
            name: c"DELETE".as_ptr(),
            value: ACL_DELETE as AclMode,
        },
        priv_map {
            name: c"DELETE WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_DELETE as AclMode),
        },
        priv_map {
            name: c"TRUNCATE".as_ptr(),
            value: ACL_TRUNCATE as AclMode,
        },
        priv_map {
            name: c"TRUNCATE WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_TRUNCATE as AclMode),
        },
        priv_map {
            name: c"REFERENCES".as_ptr(),
            value: ACL_REFERENCES as AclMode,
        },
        priv_map {
            name: c"REFERENCES WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_REFERENCES as AclMode),
        },
        priv_map {
            name: c"TRIGGER".as_ptr(),
            value: ACL_TRIGGER as AclMode,
        },
        priv_map {
            name: c"TRIGGER WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_TRIGGER as AclMode),
        },
        priv_map {
            name: c"MAINTAIN".as_ptr(),
            value: ACL_MAINTAIN as AclMode,
        },
        priv_map {
            name: c"MAINTAIN WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_MAINTAIN as AclMode),
        },
        priv_map {
            name: null(),
            value: 0,
        },
    ];

    convert_any_priv_string(priv_type_text, table_priv_map.as_ptr())
}

/*
 * has_sequence_privilege variants
 *		These are all named "has_sequence_privilege" at the SQL level.
 *		They take various combinations of relation name, relation OID,
 *		user name, user OID, or implicit user = current_user.
 *
 *		The result is a boolean value: true if user has the indicated
 *		privilege, false if not.  The variants that take a relation OID
 *		return NULL if the OID doesn't exist.
 */

/*
 * has_sequence_privilege_name_name
 *		Check user privileges on a sequence given
 *		name username, text sequencename, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_sequence_privilege_name_name(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(has_sequence_privilege_name_name);
    let rolename: Name = PG_GETARG_NAME(fcinfo, 0);
    let sequencename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let roleid: Oid;
    let sequenceoid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    roleid = get_role_oid_or_public(NameStr(rolename));
    mode = convert_sequence_priv_string(priv_type_text);
    sequenceoid = convert_table_name(sequencename);
    if get_rel_relkind(sequenceoid) != RELKIND_SEQUENCE as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("\"%s\" is not a sequence", text_to_cstring(sequencename))
        );
    }

    aclresult = pg_class_aclcheck(sequenceoid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_sequence_privilege_name
 *		Check user privileges on a sequence given
 *		text sequencename and text priv name.
 *		current_user is assumed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_sequence_privilege_name(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(has_sequence_privilege_name);
    let sequencename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let roleid: Oid;
    let sequenceoid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    roleid = GetUserId();
    mode = convert_sequence_priv_string(priv_type_text);
    sequenceoid = convert_table_name(sequencename);
    if get_rel_relkind(sequenceoid) != RELKIND_SEQUENCE as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("\"%s\" is not a sequence", text_to_cstring(sequencename))
        );
    }

    aclresult = pg_class_aclcheck(sequenceoid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_sequence_privilege_name_id
 *		Check user privileges on a sequence given
 *		name usename, sequence oid, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_sequence_privilege_name_id(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(has_sequence_privilege_name_id);
    let username: Name = PG_GETARG_NAME(fcinfo, 0);
    let sequenceoid: Oid = PG_GETARG_OID(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let roleid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;
    let relkind: c_char;
    let mut is_missing: bool = false;

    roleid = get_role_oid_or_public(NameStr(username));
    mode = convert_sequence_priv_string(priv_type_text);
    relkind = get_rel_relkind(sequenceoid);
    if relkind == b'\0' as c_char {
        PG_RETURN_NULL!(fcinfo);
    } else if relkind != RELKIND_SEQUENCE as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("\"%s\" is not a sequence", get_rel_name(sequenceoid))
        );
    }

    aclresult = pg_class_aclcheck_ext(sequenceoid, roleid, mode, &raw mut is_missing);

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_sequence_privilege_id
 *		Check user privileges on a sequence given
 *		sequence oid, and text priv name.
 *		current_user is assumed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_sequence_privilege_id(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(has_sequence_privilege_id);
    let sequenceoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let roleid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;
    let relkind: c_char;
    let mut is_missing: bool = false;

    roleid = GetUserId();
    mode = convert_sequence_priv_string(priv_type_text);
    relkind = get_rel_relkind(sequenceoid);
    if relkind == b'\0' as c_char {
        PG_RETURN_NULL!(fcinfo);
    } else if relkind != RELKIND_SEQUENCE as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("\"%s\" is not a sequence", get_rel_name(sequenceoid))
        );
    }

    aclresult = pg_class_aclcheck_ext(sequenceoid, roleid, mode, &raw mut is_missing);

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_sequence_privilege_id_name
 *		Check user privileges on a sequence given
 *		roleid, text sequencename, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_sequence_privilege_id_name(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(has_sequence_privilege_id_name);
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let sequencename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let sequenceoid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    mode = convert_sequence_priv_string(priv_type_text);
    sequenceoid = convert_table_name(sequencename);
    if get_rel_relkind(sequenceoid) != RELKIND_SEQUENCE as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("\"%s\" is not a sequence", text_to_cstring(sequencename))
        );
    }

    aclresult = pg_class_aclcheck(sequenceoid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_sequence_privilege_id_id
 *		Check user privileges on a sequence given
 *		roleid, sequence oid, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_sequence_privilege_id_id(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(has_sequence_privilege_id_id);
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let sequenceoid: Oid = PG_GETARG_OID(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let mode: AclMode;
    let aclresult: AclResult;
    let relkind: c_char;
    let mut is_missing: bool = false;

    mode = convert_sequence_priv_string(priv_type_text);
    relkind = get_rel_relkind(sequenceoid);
    if relkind == b'\0' as c_char {
        PG_RETURN_NULL!(fcinfo);
    } else if relkind != RELKIND_SEQUENCE as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("\"%s\" is not a sequence", get_rel_name(sequenceoid))
        );
    }

    aclresult = pg_class_aclcheck_ext(sequenceoid, roleid, mode, &raw mut is_missing);

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * convert_sequence_priv_string
 *		Convert text string to AclMode value.
 */
unsafe fn convert_sequence_priv_string(priv_type_text: *mut text) -> AclMode {
    /* each int bit is converted to AclMode by the initialization */
    static sequence_priv_map: [priv_map; 7] = [
        priv_map {
            name: c"USAGE".as_ptr(),
            value: ACL_USAGE as AclMode,
        },
        priv_map {
            name: c"USAGE WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_USAGE as AclMode),
        },
        priv_map {
            name: c"SELECT".as_ptr(),
            value: ACL_SELECT as AclMode,
        },
        priv_map {
            name: c"SELECT WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_SELECT as AclMode),
        },
        priv_map {
            name: c"UPDATE".as_ptr(),
            value: ACL_UPDATE as AclMode,
        },
        priv_map {
            name: c"UPDATE WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_UPDATE as AclMode),
        },
        priv_map {
            name: null(),
            value: 0,
        },
    ];

    convert_any_priv_string(priv_type_text, sequence_priv_map.as_ptr())
}

/*
 * has_any_column_privilege variants
 *		These are all named "has_any_column_privilege" at the SQL level.
 *		They take various combinations of relation name, relation OID,
 *		user name, user OID, or implicit user = current_user.
 *
 *		The result is a boolean value: true if user has the indicated
 *		privilege for any column of the table, false if not.  The variants
 *		that take a relation OID return NULL if the OID doesn't exist.
 */

/*
 * has_any_column_privilege_name_name
 *		Check user privileges on any column of a table given
 *		name username, text tablename, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_any_column_privilege_name_name(fcinfo: FunctionCallInfo) -> Datum {
    let rolename: Name = PG_GETARG_NAME(fcinfo, 0);
    let tablename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let roleid: Oid;
    let tableoid: Oid;
    let mode: AclMode;
    let mut aclresult: AclResult;

    roleid = get_role_oid_or_public(NameStr(rolename));
    tableoid = convert_table_name(tablename);
    mode = convert_column_priv_string(priv_type_text);

    /* First check at table level, then examine each column if needed */
    aclresult = pg_class_aclcheck(tableoid, roleid, mode);
    if aclresult != ACLCHECK_OK {
        aclresult = pg_attribute_aclcheck_all(tableoid, roleid, mode, ACLMASK_ANY);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_any_column_privilege_name
 *		Check user privileges on any column of a table given
 *		text tablename and text priv name.
 *		current_user is assumed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_any_column_privilege_name(fcinfo: FunctionCallInfo) -> Datum {
    let tablename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let roleid: Oid;
    let tableoid: Oid;
    let mode: AclMode;
    let mut aclresult: AclResult;

    roleid = GetUserId();
    tableoid = convert_table_name(tablename);
    mode = convert_column_priv_string(priv_type_text);

    /* First check at table level, then examine each column if needed */
    aclresult = pg_class_aclcheck(tableoid, roleid, mode);
    if aclresult != ACLCHECK_OK {
        aclresult = pg_attribute_aclcheck_all(tableoid, roleid, mode, ACLMASK_ANY);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_any_column_privilege_name_id
 *		Check user privileges on any column of a table given
 *		name usename, table oid, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_any_column_privilege_name_id(fcinfo: FunctionCallInfo) -> Datum {
    let username: Name = PG_GETARG_NAME(fcinfo, 0);
    let tableoid: Oid = PG_GETARG_OID(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let roleid: Oid;
    let mode: AclMode;
    let mut aclresult: AclResult;
    let mut is_missing: bool = false;

    roleid = get_role_oid_or_public(NameStr(username));
    mode = convert_column_priv_string(priv_type_text);

    /* First check at table level, then examine each column if needed */
    aclresult = pg_class_aclcheck_ext(tableoid, roleid, mode, &raw mut is_missing);
    if aclresult != ACLCHECK_OK {
        if is_missing {
            PG_RETURN_NULL!(fcinfo);
        }
        aclresult =
            pg_attribute_aclcheck_all_ext(tableoid, roleid, mode, ACLMASK_ANY, &raw mut is_missing);
        if is_missing {
            PG_RETURN_NULL!(fcinfo);
        }
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_any_column_privilege_id
 *		Check user privileges on any column of a table given
 *		table oid, and text priv name.
 *		current_user is assumed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_any_column_privilege_id(fcinfo: FunctionCallInfo) -> Datum {
    let tableoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let roleid: Oid;
    let mode: AclMode;
    let mut aclresult: AclResult;
    let mut is_missing: bool = false;

    roleid = GetUserId();
    mode = convert_column_priv_string(priv_type_text);

    /* First check at table level, then examine each column if needed */
    aclresult = pg_class_aclcheck_ext(tableoid, roleid, mode, &raw mut is_missing);
    if aclresult != ACLCHECK_OK {
        if is_missing {
            PG_RETURN_NULL!(fcinfo);
        }
        aclresult =
            pg_attribute_aclcheck_all_ext(tableoid, roleid, mode, ACLMASK_ANY, &raw mut is_missing);
        if is_missing {
            PG_RETURN_NULL!(fcinfo);
        }
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_any_column_privilege_id_name
 *		Check user privileges on any column of a table given
 *		roleid, text tablename, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_any_column_privilege_id_name(fcinfo: FunctionCallInfo) -> Datum {
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let tablename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let tableoid: Oid;
    let mode: AclMode;
    let mut aclresult: AclResult;

    tableoid = convert_table_name(tablename);
    mode = convert_column_priv_string(priv_type_text);

    /* First check at table level, then examine each column if needed */
    aclresult = pg_class_aclcheck(tableoid, roleid, mode);
    if aclresult != ACLCHECK_OK {
        aclresult = pg_attribute_aclcheck_all(tableoid, roleid, mode, ACLMASK_ANY);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_any_column_privilege_id_id
 *		Check user privileges on any column of a table given
 *		roleid, table oid, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_any_column_privilege_id_id(fcinfo: FunctionCallInfo) -> Datum {
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let tableoid: Oid = PG_GETARG_OID(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let mode: AclMode;
    let mut aclresult: AclResult;
    let mut is_missing: bool = false;

    mode = convert_column_priv_string(priv_type_text);

    /* First check at table level, then examine each column if needed */
    aclresult = pg_class_aclcheck_ext(tableoid, roleid, mode, &raw mut is_missing);
    if aclresult != ACLCHECK_OK {
        if is_missing {
            PG_RETURN_NULL!(fcinfo);
        }
        aclresult =
            pg_attribute_aclcheck_all_ext(tableoid, roleid, mode, ACLMASK_ANY, &raw mut is_missing);
        if is_missing {
            PG_RETURN_NULL!(fcinfo);
        }
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_column_privilege variants
 *		These are all named "has_column_privilege" at the SQL level.
 *		They take various combinations of relation name, relation OID,
 *		column name, column attnum, user name, user OID, or
 *		implicit user = current_user.
 *
 *		The result is a boolean value: true if user has the indicated
 *		privilege, false if not.  The variants that take a relation OID
 *		return NULL (rather than throwing an error) if that relation OID
 *		doesn't exist.  Likewise, the variants that take an integer attnum
 *		return NULL (rather than throwing an error) if there is no such
 *		pg_attribute entry.  All variants return NULL if an attisdropped
 *		column is selected.  These rules are meant to avoid unnecessary
 *		failures in queries that scan pg_attribute.
 */

/*
 * column_privilege_check: check column privileges, but don't throw an error
 *		for dropped column or table
 *
 * Returns 1 if have the privilege, 0 if not, -1 if dropped column/table.
 */
unsafe fn column_privilege_check(
    tableoid: Oid,
    attnum: AttrNumber,
    roleid: Oid,
    mode: AclMode,
) -> c_int {
    let mut aclresult: AclResult;
    let mut is_missing: bool = false;

    /*
     * If convert_column_name failed, we can just return -1 immediately.
     */
    if attnum as c_int == InvalidAttrNumber {
        return -1;
    }

    /*
     * Check for column-level privileges first. This serves in part as a check
     * on whether the column even exists, so we need to do it before checking
     * table-level privilege.
     */
    aclresult = pg_attribute_aclcheck_ext(tableoid, attnum, roleid, mode, &raw mut is_missing);
    if aclresult == ACLCHECK_OK {
        return 1;
    } else if is_missing {
        return -1;
    }

    /* Next check if we have the privilege at the table level */
    aclresult = pg_class_aclcheck_ext(tableoid, roleid, mode, &raw mut is_missing);
    if aclresult == ACLCHECK_OK {
        1
    } else if is_missing {
        -1
    } else {
        0
    }
}

/*
 * has_column_privilege_name_name_name
 *		Check user privileges on a column given
 *		name username, text tablename, text colname, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_column_privilege_name_name_name(fcinfo: FunctionCallInfo) -> Datum {
    let rolename: Name = PG_GETARG_NAME(fcinfo, 0);
    let tablename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let column: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 3);
    let roleid: Oid;
    let tableoid: Oid;
    let colattnum: AttrNumber;
    let mode: AclMode;
    let privresult: c_int;

    roleid = get_role_oid_or_public(NameStr(rolename));
    tableoid = convert_table_name(tablename);
    colattnum = convert_column_name(tableoid, column);
    mode = convert_column_priv_string(priv_type_text);

    privresult = column_privilege_check(tableoid, colattnum, roleid, mode);
    if privresult < 0 {
        PG_RETURN_NULL!(fcinfo);
    }
    /* the int is converted to bool by PG_RETURN_BOOL */
    BoolGetDatum(privresult != 0)
}

/*
 * has_column_privilege_name_name_attnum
 *		Check user privileges on a column given
 *		name username, text tablename, int attnum, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_column_privilege_name_name_attnum(fcinfo: FunctionCallInfo) -> Datum {
    let rolename: Name = PG_GETARG_NAME(fcinfo, 0);
    let tablename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let colattnum: AttrNumber = PG_GETARG_INT16(fcinfo, 2);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 3);
    let roleid: Oid;
    let tableoid: Oid;
    let mode: AclMode;
    let privresult: c_int;

    roleid = get_role_oid_or_public(NameStr(rolename));
    tableoid = convert_table_name(tablename);
    mode = convert_column_priv_string(priv_type_text);

    privresult = column_privilege_check(tableoid, colattnum, roleid, mode);
    if privresult < 0 {
        PG_RETURN_NULL!(fcinfo);
    }
    /* the int is converted to bool by PG_RETURN_BOOL */
    BoolGetDatum(privresult != 0)
}

/*
 * has_column_privilege_name_id_name
 *		Check user privileges on a column given
 *		name username, table oid, text colname, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_column_privilege_name_id_name(fcinfo: FunctionCallInfo) -> Datum {
    let username: Name = PG_GETARG_NAME(fcinfo, 0);
    let tableoid: Oid = PG_GETARG_OID(fcinfo, 1);
    let column: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 3);
    let roleid: Oid;
    let colattnum: AttrNumber;
    let mode: AclMode;
    let privresult: c_int;

    roleid = get_role_oid_or_public(NameStr(username));
    colattnum = convert_column_name(tableoid, column);
    mode = convert_column_priv_string(priv_type_text);

    privresult = column_privilege_check(tableoid, colattnum, roleid, mode);
    if privresult < 0 {
        PG_RETURN_NULL!(fcinfo);
    }
    /* the int is converted to bool by PG_RETURN_BOOL */
    BoolGetDatum(privresult != 0)
}

/*
 * has_column_privilege_name_id_attnum
 *		Check user privileges on a column given
 *		name username, table oid, int attnum, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_column_privilege_name_id_attnum(fcinfo: FunctionCallInfo) -> Datum {
    let username: Name = PG_GETARG_NAME(fcinfo, 0);
    let tableoid: Oid = PG_GETARG_OID(fcinfo, 1);
    let colattnum: AttrNumber = PG_GETARG_INT16(fcinfo, 2);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 3);
    let roleid: Oid;
    let mode: AclMode;
    let privresult: c_int;

    roleid = get_role_oid_or_public(NameStr(username));
    mode = convert_column_priv_string(priv_type_text);

    privresult = column_privilege_check(tableoid, colattnum, roleid, mode);
    if privresult < 0 {
        PG_RETURN_NULL!(fcinfo);
    }
    /* the int is converted to bool by PG_RETURN_BOOL */
    BoolGetDatum(privresult != 0)
}

/*
 * has_column_privilege_id_name_name
 *		Check user privileges on a column given
 *		oid roleid, text tablename, text colname, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_column_privilege_id_name_name(fcinfo: FunctionCallInfo) -> Datum {
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let tablename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let column: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 3);
    let tableoid: Oid;
    let colattnum: AttrNumber;
    let mode: AclMode;
    let privresult: c_int;

    tableoid = convert_table_name(tablename);
    colattnum = convert_column_name(tableoid, column);
    mode = convert_column_priv_string(priv_type_text);

    privresult = column_privilege_check(tableoid, colattnum, roleid, mode);
    if privresult < 0 {
        PG_RETURN_NULL!(fcinfo);
    }
    /* the int is converted to bool by PG_RETURN_BOOL */
    BoolGetDatum(privresult != 0)
}

/*
 * has_column_privilege_id_name_attnum
 *		Check user privileges on a column given
 *		oid roleid, text tablename, int attnum, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_column_privilege_id_name_attnum(fcinfo: FunctionCallInfo) -> Datum {
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let tablename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let colattnum: AttrNumber = PG_GETARG_INT16(fcinfo, 2);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 3);
    let tableoid: Oid;
    let mode: AclMode;
    let privresult: c_int;

    tableoid = convert_table_name(tablename);
    mode = convert_column_priv_string(priv_type_text);

    privresult = column_privilege_check(tableoid, colattnum, roleid, mode);
    if privresult < 0 {
        PG_RETURN_NULL!(fcinfo);
    }
    /* the int is converted to bool by PG_RETURN_BOOL */
    BoolGetDatum(privresult != 0)
}

/*
 * has_column_privilege_id_id_name
 *		Check user privileges on a column given
 *		oid roleid, table oid, text colname, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_column_privilege_id_id_name(fcinfo: FunctionCallInfo) -> Datum {
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let tableoid: Oid = PG_GETARG_OID(fcinfo, 1);
    let column: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 3);
    let colattnum: AttrNumber;
    let mode: AclMode;
    let privresult: c_int;

    colattnum = convert_column_name(tableoid, column);
    mode = convert_column_priv_string(priv_type_text);

    privresult = column_privilege_check(tableoid, colattnum, roleid, mode);
    if privresult < 0 {
        PG_RETURN_NULL!(fcinfo);
    }
    /* the int is converted to bool by PG_RETURN_BOOL */
    BoolGetDatum(privresult != 0)
}

/*
 * has_column_privilege_id_id_attnum
 *		Check user privileges on a column given
 *		oid roleid, table oid, int attnum, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_column_privilege_id_id_attnum(fcinfo: FunctionCallInfo) -> Datum {
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let tableoid: Oid = PG_GETARG_OID(fcinfo, 1);
    let colattnum: AttrNumber = PG_GETARG_INT16(fcinfo, 2);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 3);
    let mode: AclMode;
    let privresult: c_int;

    mode = convert_column_priv_string(priv_type_text);

    privresult = column_privilege_check(tableoid, colattnum, roleid, mode);
    if privresult < 0 {
        PG_RETURN_NULL!(fcinfo);
    }
    /* the int is converted to bool by PG_RETURN_BOOL */
    BoolGetDatum(privresult != 0)
}

/*
 * has_column_privilege_name_name
 *		Check user privileges on a column given
 *		text tablename, text colname, and text priv name.
 *		current_user is assumed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_column_privilege_name_name(fcinfo: FunctionCallInfo) -> Datum {
    let tablename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let column: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let roleid: Oid;
    let tableoid: Oid;
    let colattnum: AttrNumber;
    let mode: AclMode;
    let privresult: c_int;

    roleid = GetUserId();
    tableoid = convert_table_name(tablename);
    colattnum = convert_column_name(tableoid, column);
    mode = convert_column_priv_string(priv_type_text);

    privresult = column_privilege_check(tableoid, colattnum, roleid, mode);
    if privresult < 0 {
        PG_RETURN_NULL!(fcinfo);
    }
    /* the int is converted to bool by PG_RETURN_BOOL */
    BoolGetDatum(privresult != 0)
}

/*
 * has_column_privilege_name_attnum
 *		Check user privileges on a column given
 *		text tablename, int attnum, and text priv name.
 *		current_user is assumed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_column_privilege_name_attnum(fcinfo: FunctionCallInfo) -> Datum {
    let tablename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let colattnum: AttrNumber = PG_GETARG_INT16(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let roleid: Oid;
    let tableoid: Oid;
    let mode: AclMode;
    let privresult: c_int;

    roleid = GetUserId();
    tableoid = convert_table_name(tablename);
    mode = convert_column_priv_string(priv_type_text);

    privresult = column_privilege_check(tableoid, colattnum, roleid, mode);
    if privresult < 0 {
        PG_RETURN_NULL!(fcinfo);
    }
    /* the int is converted to bool by PG_RETURN_BOOL */
    BoolGetDatum(privresult != 0)
}

/*
 * has_column_privilege_id_name
 *		Check user privileges on a column given
 *		table oid, text colname, and text priv name.
 *		current_user is assumed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_column_privilege_id_name(fcinfo: FunctionCallInfo) -> Datum {
    let tableoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let column: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let roleid: Oid;
    let colattnum: AttrNumber;
    let mode: AclMode;
    let privresult: c_int;

    roleid = GetUserId();
    colattnum = convert_column_name(tableoid, column);
    mode = convert_column_priv_string(priv_type_text);

    privresult = column_privilege_check(tableoid, colattnum, roleid, mode);
    if privresult < 0 {
        PG_RETURN_NULL!(fcinfo);
    }
    /* the int is converted to bool by PG_RETURN_BOOL */
    BoolGetDatum(privresult != 0)
}

/*
 * has_column_privilege_id_attnum
 *		Check user privileges on a column given
 *		table oid, int attnum, and text priv name.
 *		current_user is assumed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_column_privilege_id_attnum(fcinfo: FunctionCallInfo) -> Datum {
    let tableoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let colattnum: AttrNumber = PG_GETARG_INT16(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let roleid: Oid;
    let mode: AclMode;
    let privresult: c_int;

    roleid = GetUserId();
    mode = convert_column_priv_string(priv_type_text);

    privresult = column_privilege_check(tableoid, colattnum, roleid, mode);
    if privresult < 0 {
        PG_RETURN_NULL!(fcinfo);
    }
    /* the int is converted to bool by PG_RETURN_BOOL */
    BoolGetDatum(privresult != 0)
}

/*
 *		Support routines for has_column_privilege family.
 */

/*
 * Given a table OID and a column name expressed as a string, look it up
 * and return the column number.  Returns InvalidAttrNumber in cases
 * where caller should return NULL instead of failing.
 */
unsafe fn convert_column_name(tableoid: Oid, column: *mut text) -> AttrNumber {
    pg_func!(convert_column_name);
    let colname: *mut c_char;
    let attTuple: HeapTuple;
    let attnum: AttrNumber;

    colname = text_to_cstring(column);

    /*
     * We don't use get_attnum() here because it will report that dropped
     * columns don't exist.  We need to treat dropped columns differently from
     * nonexistent columns.
     */
    attTuple = SearchSysCache2(
        ATTNAME,
        ObjectIdGetDatum(tableoid),
        CStringGetDatum(colname),
    );
    if HeapTupleIsValid(attTuple) {
        let attributeForm: Form_pg_attribute;

        attributeForm = GETSTRUCT(attTuple) as Form_pg_attribute;
        /* We want to return NULL for dropped columns */
        if (*attributeForm).attisdropped {
            attnum = InvalidAttrNumber as AttrNumber;
        } else {
            attnum = (*attributeForm).attnum;
        }
        ReleaseSysCache(attTuple);
    } else {
        let tablename: *mut c_char = get_rel_name(tableoid);

        /*
         * If the table OID is bogus, or it's just been dropped, we'll get
         * NULL back.  In such cases we want has_column_privilege to return
         * NULL too, so just return InvalidAttrNumber.
         */
        if !tablename.is_null() {
            /* tableoid exists, colname does not, so throw error */
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                errmsg!(
                    "column \"%s\" of relation \"%s\" does not exist",
                    colname,
                    tablename
                )
            );
        }
        /* tableoid doesn't exist, so act like attisdropped case */
        attnum = InvalidAttrNumber as AttrNumber;
    }

    pfree(colname as *mut c_void);
    attnum
}

/*
 * convert_column_priv_string
 *		Convert text string to AclMode value.
 */
unsafe fn convert_column_priv_string(priv_type_text: *mut text) -> AclMode {
    /* each int bit is converted to AclMode by the initialization */
    static column_priv_map: [priv_map; 9] = [
        priv_map {
            name: c"SELECT".as_ptr(),
            value: ACL_SELECT as AclMode,
        },
        priv_map {
            name: c"SELECT WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_SELECT as AclMode),
        },
        priv_map {
            name: c"INSERT".as_ptr(),
            value: ACL_INSERT as AclMode,
        },
        priv_map {
            name: c"INSERT WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_INSERT as AclMode),
        },
        priv_map {
            name: c"UPDATE".as_ptr(),
            value: ACL_UPDATE as AclMode,
        },
        priv_map {
            name: c"UPDATE WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_UPDATE as AclMode),
        },
        priv_map {
            name: c"REFERENCES".as_ptr(),
            value: ACL_REFERENCES as AclMode,
        },
        priv_map {
            name: c"REFERENCES WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_REFERENCES as AclMode),
        },
        priv_map {
            name: null(),
            value: 0,
        },
    ];

    convert_any_priv_string(priv_type_text, column_priv_map.as_ptr())
}

/*
 * has_database_privilege variants
 *		These are all named "has_database_privilege" at the SQL level.
 *		They take various combinations of database name, database OID,
 *		user name, user OID, or implicit user = current_user.
 *
 *		The result is a boolean value: true if user has the indicated
 *		privilege, false if not, or NULL if object doesn't exist.
 */

/*
 * has_database_privilege_name_name
 *		Check user privileges on a database given
 *		name username, text databasename, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_database_privilege_name_name(fcinfo: FunctionCallInfo) -> Datum {
    let username: Name = PG_GETARG_NAME(fcinfo, 0);
    let databasename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let roleid: Oid;
    let databaseoid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    roleid = get_role_oid_or_public(NameStr(username));
    databaseoid = convert_database_name(databasename);
    mode = convert_database_priv_string(priv_type_text);

    aclresult = object_aclcheck(DatabaseRelationId as Oid, databaseoid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_database_privilege_name
 *		Check user privileges on a database given
 *		text databasename and text priv name.
 *		current_user is assumed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_database_privilege_name(fcinfo: FunctionCallInfo) -> Datum {
    let databasename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let roleid: Oid;
    let databaseoid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    roleid = GetUserId();
    databaseoid = convert_database_name(databasename);
    mode = convert_database_priv_string(priv_type_text);

    aclresult = object_aclcheck(DatabaseRelationId as Oid, databaseoid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_database_privilege_name_id
 *		Check user privileges on a database given
 *		name usename, database oid, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_database_privilege_name_id(fcinfo: FunctionCallInfo) -> Datum {
    let username: Name = PG_GETARG_NAME(fcinfo, 0);
    let databaseoid: Oid = PG_GETARG_OID(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let roleid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;
    let mut is_missing: bool = false;

    roleid = get_role_oid_or_public(NameStr(username));
    mode = convert_database_priv_string(priv_type_text);

    aclresult = object_aclcheck_ext(
        DatabaseRelationId as Oid,
        databaseoid,
        roleid,
        mode,
        &raw mut is_missing,
    );

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_database_privilege_id
 *		Check user privileges on a database given
 *		database oid, and text priv name.
 *		current_user is assumed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_database_privilege_id(fcinfo: FunctionCallInfo) -> Datum {
    let databaseoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let roleid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;
    let mut is_missing: bool = false;

    roleid = GetUserId();
    mode = convert_database_priv_string(priv_type_text);

    aclresult = object_aclcheck_ext(
        DatabaseRelationId as Oid,
        databaseoid,
        roleid,
        mode,
        &raw mut is_missing,
    );

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_database_privilege_id_name
 *		Check user privileges on a database given
 *		roleid, text databasename, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_database_privilege_id_name(fcinfo: FunctionCallInfo) -> Datum {
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let databasename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let databaseoid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    databaseoid = convert_database_name(databasename);
    mode = convert_database_priv_string(priv_type_text);

    aclresult = object_aclcheck(DatabaseRelationId as Oid, databaseoid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_database_privilege_id_id
 *		Check user privileges on a database given
 *		roleid, database oid, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_database_privilege_id_id(fcinfo: FunctionCallInfo) -> Datum {
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let databaseoid: Oid = PG_GETARG_OID(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let mode: AclMode;
    let aclresult: AclResult;
    let mut is_missing: bool = false;

    mode = convert_database_priv_string(priv_type_text);

    aclresult = object_aclcheck_ext(
        DatabaseRelationId as Oid,
        databaseoid,
        roleid,
        mode,
        &raw mut is_missing,
    );

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 *		Support routines for has_database_privilege family.
 */

/*
 * Given a database name expressed as a string, look it up and return Oid
 */
unsafe fn convert_database_name(databasename: *mut text) -> Oid {
    let dbname: *mut c_char = text_to_cstring(databasename);

    get_database_oid(dbname, false)
}

/*
 * convert_database_priv_string
 *		Convert text string to AclMode value.
 */
unsafe fn convert_database_priv_string(priv_type_text: *mut text) -> AclMode {
    /* each int bit is converted to AclMode by the initialization */
    static database_priv_map: [priv_map; 9] = [
        priv_map {
            name: c"CREATE".as_ptr(),
            value: ACL_CREATE as AclMode,
        },
        priv_map {
            name: c"CREATE WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_CREATE as AclMode),
        },
        priv_map {
            name: c"TEMPORARY".as_ptr(),
            value: ACL_CREATE_TEMP as AclMode,
        },
        priv_map {
            name: c"TEMPORARY WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_CREATE_TEMP as AclMode),
        },
        priv_map {
            name: c"TEMP".as_ptr(),
            value: ACL_CREATE_TEMP as AclMode,
        },
        priv_map {
            name: c"TEMP WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_CREATE_TEMP as AclMode),
        },
        priv_map {
            name: c"CONNECT".as_ptr(),
            value: ACL_CONNECT as AclMode,
        },
        priv_map {
            name: c"CONNECT WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_CONNECT as AclMode),
        },
        priv_map {
            name: null(),
            value: 0,
        },
    ];

    convert_any_priv_string(priv_type_text, database_priv_map.as_ptr())
}

/*
 * has_foreign_data_wrapper_privilege variants
 *		These are all named "has_foreign_data_wrapper_privilege" at the SQL level.
 *		They take various combinations of foreign-data wrapper name,
 *		fdw OID, user name, user OID, or implicit user = current_user.
 *
 *		The result is a boolean value: true if user has the indicated
 *		privilege, false if not.
 */

/*
 * has_foreign_data_wrapper_privilege_name_name
 *		Check user privileges on a foreign-data wrapper given
 *		name username, text fdwname, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_foreign_data_wrapper_privilege_name_name(
    fcinfo: FunctionCallInfo,
) -> Datum {
    let username: Name = PG_GETARG_NAME(fcinfo, 0);
    let fdwname: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let roleid: Oid;
    let fdwid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    roleid = get_role_oid_or_public(NameStr(username));
    fdwid = convert_foreign_data_wrapper_name(fdwname);
    mode = convert_foreign_data_wrapper_priv_string(priv_type_text);

    aclresult = object_aclcheck(ForeignDataWrapperRelationId as Oid, fdwid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_foreign_data_wrapper_privilege_name
 *		Check user privileges on a foreign-data wrapper given
 *		text fdwname and text priv name.
 *		current_user is assumed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_foreign_data_wrapper_privilege_name(
    fcinfo: FunctionCallInfo,
) -> Datum {
    let fdwname: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let roleid: Oid;
    let fdwid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    roleid = GetUserId();
    fdwid = convert_foreign_data_wrapper_name(fdwname);
    mode = convert_foreign_data_wrapper_priv_string(priv_type_text);

    aclresult = object_aclcheck(ForeignDataWrapperRelationId as Oid, fdwid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_foreign_data_wrapper_privilege_name_id
 *		Check user privileges on a foreign-data wrapper given
 *		name usename, foreign-data wrapper oid, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_foreign_data_wrapper_privilege_name_id(
    fcinfo: FunctionCallInfo,
) -> Datum {
    let username: Name = PG_GETARG_NAME(fcinfo, 0);
    let fdwid: Oid = PG_GETARG_OID(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let roleid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;
    let mut is_missing: bool = false;

    roleid = get_role_oid_or_public(NameStr(username));
    mode = convert_foreign_data_wrapper_priv_string(priv_type_text);

    aclresult = object_aclcheck_ext(
        ForeignDataWrapperRelationId as Oid,
        fdwid,
        roleid,
        mode,
        &raw mut is_missing,
    );

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_foreign_data_wrapper_privilege_id
 *		Check user privileges on a foreign-data wrapper given
 *		foreign-data wrapper oid, and text priv name.
 *		current_user is assumed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_foreign_data_wrapper_privilege_id(fcinfo: FunctionCallInfo) -> Datum {
    let fdwid: Oid = PG_GETARG_OID(fcinfo, 0);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let roleid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;
    let mut is_missing: bool = false;

    roleid = GetUserId();
    mode = convert_foreign_data_wrapper_priv_string(priv_type_text);

    aclresult = object_aclcheck_ext(
        ForeignDataWrapperRelationId as Oid,
        fdwid,
        roleid,
        mode,
        &raw mut is_missing,
    );

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_foreign_data_wrapper_privilege_id_name
 *		Check user privileges on a foreign-data wrapper given
 *		roleid, text fdwname, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_foreign_data_wrapper_privilege_id_name(
    fcinfo: FunctionCallInfo,
) -> Datum {
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let fdwname: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let fdwid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    fdwid = convert_foreign_data_wrapper_name(fdwname);
    mode = convert_foreign_data_wrapper_priv_string(priv_type_text);

    aclresult = object_aclcheck(ForeignDataWrapperRelationId as Oid, fdwid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_foreign_data_wrapper_privilege_id_id
 *		Check user privileges on a foreign-data wrapper given
 *		roleid, fdw oid, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_foreign_data_wrapper_privilege_id_id(
    fcinfo: FunctionCallInfo,
) -> Datum {
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let fdwid: Oid = PG_GETARG_OID(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let mode: AclMode;
    let aclresult: AclResult;
    let mut is_missing: bool = false;

    mode = convert_foreign_data_wrapper_priv_string(priv_type_text);

    aclresult = object_aclcheck_ext(
        ForeignDataWrapperRelationId as Oid,
        fdwid,
        roleid,
        mode,
        &raw mut is_missing,
    );

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 *		Support routines for has_foreign_data_wrapper_privilege family.
 */

/*
 * Given a FDW name expressed as a string, look it up and return Oid
 */
unsafe fn convert_foreign_data_wrapper_name(fdwname: *mut text) -> Oid {
    let fdwstr: *mut c_char = text_to_cstring(fdwname);

    get_foreign_data_wrapper_oid(fdwstr, false)
}

/*
 * convert_foreign_data_wrapper_priv_string
 *		Convert text string to AclMode value.
 */
unsafe fn convert_foreign_data_wrapper_priv_string(priv_type_text: *mut text) -> AclMode {
    /* each int bit is converted to AclMode by the initialization */
    static foreign_data_wrapper_priv_map: [priv_map; 3] = [
        priv_map {
            name: c"USAGE".as_ptr(),
            value: ACL_USAGE as AclMode,
        },
        priv_map {
            name: c"USAGE WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_USAGE as AclMode),
        },
        priv_map {
            name: null(),
            value: 0,
        },
    ];

    convert_any_priv_string(priv_type_text, foreign_data_wrapper_priv_map.as_ptr())
}

/*
 * has_function_privilege variants
 *		These are all named "has_function_privilege" at the SQL level.
 *		They take various combinations of function name, function OID,
 *		user name, user OID, or implicit user = current_user.
 *
 *		The result is a boolean value: true if user has the indicated
 *		privilege, false if not, or NULL if object doesn't exist.
 */

/*
 * has_function_privilege_name_name
 *		Check user privileges on a function given
 *		name username, text functionname, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_function_privilege_name_name(fcinfo: FunctionCallInfo) -> Datum {
    let username: Name = PG_GETARG_NAME(fcinfo, 0);
    let functionname: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let roleid: Oid;
    let functionoid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    roleid = get_role_oid_or_public(NameStr(username));
    functionoid = convert_function_name(functionname);
    mode = convert_function_priv_string(priv_type_text);

    aclresult = object_aclcheck(ProcedureRelationId as Oid, functionoid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_function_privilege_name
 *		Check user privileges on a function given
 *		text functionname and text priv name.
 *		current_user is assumed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_function_privilege_name(fcinfo: FunctionCallInfo) -> Datum {
    let functionname: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let roleid: Oid;
    let functionoid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    roleid = GetUserId();
    functionoid = convert_function_name(functionname);
    mode = convert_function_priv_string(priv_type_text);

    aclresult = object_aclcheck(ProcedureRelationId as Oid, functionoid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_function_privilege_name_id
 *		Check user privileges on a function given
 *		name usename, function oid, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_function_privilege_name_id(fcinfo: FunctionCallInfo) -> Datum {
    let username: Name = PG_GETARG_NAME(fcinfo, 0);
    let functionoid: Oid = PG_GETARG_OID(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let roleid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;
    let mut is_missing: bool = false;

    roleid = get_role_oid_or_public(NameStr(username));
    mode = convert_function_priv_string(priv_type_text);

    aclresult = object_aclcheck_ext(
        ProcedureRelationId as Oid,
        functionoid,
        roleid,
        mode,
        &raw mut is_missing,
    );

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_function_privilege_id
 *		Check user privileges on a function given
 *		function oid, and text priv name.
 *		current_user is assumed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_function_privilege_id(fcinfo: FunctionCallInfo) -> Datum {
    let functionoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let roleid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;
    let mut is_missing: bool = false;

    roleid = GetUserId();
    mode = convert_function_priv_string(priv_type_text);

    aclresult = object_aclcheck_ext(
        ProcedureRelationId as Oid,
        functionoid,
        roleid,
        mode,
        &raw mut is_missing,
    );

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_function_privilege_id_name
 *		Check user privileges on a function given
 *		roleid, text functionname, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_function_privilege_id_name(fcinfo: FunctionCallInfo) -> Datum {
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let functionname: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let functionoid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    functionoid = convert_function_name(functionname);
    mode = convert_function_priv_string(priv_type_text);

    aclresult = object_aclcheck(ProcedureRelationId as Oid, functionoid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_function_privilege_id_id
 *		Check user privileges on a function given
 *		roleid, function oid, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_function_privilege_id_id(fcinfo: FunctionCallInfo) -> Datum {
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let functionoid: Oid = PG_GETARG_OID(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let mode: AclMode;
    let aclresult: AclResult;
    let mut is_missing: bool = false;

    mode = convert_function_priv_string(priv_type_text);

    aclresult = object_aclcheck_ext(
        ProcedureRelationId as Oid,
        functionoid,
        roleid,
        mode,
        &raw mut is_missing,
    );

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 *		Support routines for has_function_privilege family.
 */

/*
 * Given a function name expressed as a string, look it up and return Oid
 */
unsafe fn convert_function_name(functionname: *mut text) -> Oid {
    pg_func!(convert_function_name);
    let funcname: *mut c_char = text_to_cstring(functionname);
    let oid: Oid;

    oid = DatumGetObjectId(DirectFunctionCall1(
        regprocedurein,
        CStringGetDatum(funcname),
    ));

    if !OidIsValid(oid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!("function \"%s\" does not exist", funcname)
        );
    }

    oid
}

/*
 * convert_function_priv_string
 *		Convert text string to AclMode value.
 */
unsafe fn convert_function_priv_string(priv_type_text: *mut text) -> AclMode {
    /* each int bit is converted to AclMode by the initialization */
    static function_priv_map: [priv_map; 3] = [
        priv_map {
            name: c"EXECUTE".as_ptr(),
            value: ACL_EXECUTE as AclMode,
        },
        priv_map {
            name: c"EXECUTE WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_EXECUTE as AclMode),
        },
        priv_map {
            name: null(),
            value: 0,
        },
    ];

    convert_any_priv_string(priv_type_text, function_priv_map.as_ptr())
}

/*
 * has_language_privilege variants
 *		These are all named "has_language_privilege" at the SQL level.
 *		They take various combinations of language name, language OID,
 *		user name, user OID, or implicit user = current_user.
 *
 *		The result is a boolean value: true if user has the indicated
 *		privilege, false if not, or NULL if object doesn't exist.
 */

/*
 * has_language_privilege_name_name
 *		Check user privileges on a language given
 *		name username, text languagename, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_language_privilege_name_name(fcinfo: FunctionCallInfo) -> Datum {
    let username: Name = PG_GETARG_NAME(fcinfo, 0);
    let languagename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let roleid: Oid;
    let languageoid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    roleid = get_role_oid_or_public(NameStr(username));
    languageoid = convert_language_name(languagename);
    mode = convert_language_priv_string(priv_type_text);

    aclresult = object_aclcheck(LanguageRelationId as Oid, languageoid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_language_privilege_name
 *		Check user privileges on a language given
 *		text languagename and text priv name.
 *		current_user is assumed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_language_privilege_name(fcinfo: FunctionCallInfo) -> Datum {
    let languagename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let roleid: Oid;
    let languageoid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    roleid = GetUserId();
    languageoid = convert_language_name(languagename);
    mode = convert_language_priv_string(priv_type_text);

    aclresult = object_aclcheck(LanguageRelationId as Oid, languageoid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_language_privilege_name_id
 *		Check user privileges on a language given
 *		name usename, language oid, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_language_privilege_name_id(fcinfo: FunctionCallInfo) -> Datum {
    let username: Name = PG_GETARG_NAME(fcinfo, 0);
    let languageoid: Oid = PG_GETARG_OID(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let roleid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;
    let mut is_missing: bool = false;

    roleid = get_role_oid_or_public(NameStr(username));
    mode = convert_language_priv_string(priv_type_text);

    aclresult = object_aclcheck_ext(
        LanguageRelationId as Oid,
        languageoid,
        roleid,
        mode,
        &raw mut is_missing,
    );

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_language_privilege_id
 *		Check user privileges on a language given
 *		language oid, and text priv name.
 *		current_user is assumed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_language_privilege_id(fcinfo: FunctionCallInfo) -> Datum {
    let languageoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let roleid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;
    let mut is_missing: bool = false;

    roleid = GetUserId();
    mode = convert_language_priv_string(priv_type_text);

    aclresult = object_aclcheck_ext(
        LanguageRelationId as Oid,
        languageoid,
        roleid,
        mode,
        &raw mut is_missing,
    );

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_language_privilege_id_name
 *		Check user privileges on a language given
 *		roleid, text languagename, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_language_privilege_id_name(fcinfo: FunctionCallInfo) -> Datum {
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let languagename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let languageoid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    languageoid = convert_language_name(languagename);
    mode = convert_language_priv_string(priv_type_text);

    aclresult = object_aclcheck(LanguageRelationId as Oid, languageoid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_language_privilege_id_id
 *		Check user privileges on a language given
 *		roleid, language oid, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_language_privilege_id_id(fcinfo: FunctionCallInfo) -> Datum {
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let languageoid: Oid = PG_GETARG_OID(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let mode: AclMode;
    let aclresult: AclResult;
    let mut is_missing: bool = false;

    mode = convert_language_priv_string(priv_type_text);

    aclresult = object_aclcheck_ext(
        LanguageRelationId as Oid,
        languageoid,
        roleid,
        mode,
        &raw mut is_missing,
    );

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 *		Support routines for has_language_privilege family.
 */

/*
 * Given a language name expressed as a string, look it up and return Oid
 */
unsafe fn convert_language_name(languagename: *mut text) -> Oid {
    let langname: *mut c_char = text_to_cstring(languagename);

    get_language_oid(langname, false)
}

/*
 * convert_language_priv_string
 *		Convert text string to AclMode value.
 */
unsafe fn convert_language_priv_string(priv_type_text: *mut text) -> AclMode {
    /* each int bit is converted to AclMode by the initialization */
    static language_priv_map: [priv_map; 3] = [
        priv_map {
            name: c"USAGE".as_ptr(),
            value: ACL_USAGE as AclMode,
        },
        priv_map {
            name: c"USAGE WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_USAGE as AclMode),
        },
        priv_map {
            name: null(),
            value: 0,
        },
    ];

    convert_any_priv_string(priv_type_text, language_priv_map.as_ptr())
}

/*
 * has_schema_privilege variants
 *		These are all named "has_schema_privilege" at the SQL level.
 *		They take various combinations of schema name, schema OID,
 *		user name, user OID, or implicit user = current_user.
 *
 *		The result is a boolean value: true if user has the indicated
 *		privilege, false if not, or NULL if object doesn't exist.
 */

/*
 * has_schema_privilege_name_name
 *		Check user privileges on a schema given
 *		name username, text schemaname, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_schema_privilege_name_name(fcinfo: FunctionCallInfo) -> Datum {
    let username: Name = PG_GETARG_NAME(fcinfo, 0);
    let schemaname: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let roleid: Oid;
    let schemaoid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    roleid = get_role_oid_or_public(NameStr(username));
    schemaoid = convert_schema_name(schemaname);
    mode = convert_schema_priv_string(priv_type_text);

    aclresult = object_aclcheck(NamespaceRelationId as Oid, schemaoid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_schema_privilege_name
 *		Check user privileges on a schema given
 *		text schemaname and text priv name.
 *		current_user is assumed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_schema_privilege_name(fcinfo: FunctionCallInfo) -> Datum {
    let schemaname: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let roleid: Oid;
    let schemaoid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    roleid = GetUserId();
    schemaoid = convert_schema_name(schemaname);
    mode = convert_schema_priv_string(priv_type_text);

    aclresult = object_aclcheck(NamespaceRelationId as Oid, schemaoid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_schema_privilege_name_id
 *		Check user privileges on a schema given
 *		name usename, schema oid, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_schema_privilege_name_id(fcinfo: FunctionCallInfo) -> Datum {
    let username: Name = PG_GETARG_NAME(fcinfo, 0);
    let schemaoid: Oid = PG_GETARG_OID(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let roleid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;
    let mut is_missing: bool = false;

    roleid = get_role_oid_or_public(NameStr(username));
    mode = convert_schema_priv_string(priv_type_text);

    aclresult = object_aclcheck_ext(
        NamespaceRelationId as Oid,
        schemaoid,
        roleid,
        mode,
        &raw mut is_missing,
    );

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_schema_privilege_id
 *		Check user privileges on a schema given
 *		schema oid, and text priv name.
 *		current_user is assumed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_schema_privilege_id(fcinfo: FunctionCallInfo) -> Datum {
    let schemaoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let roleid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;
    let mut is_missing: bool = false;

    roleid = GetUserId();
    mode = convert_schema_priv_string(priv_type_text);

    aclresult = object_aclcheck_ext(
        NamespaceRelationId as Oid,
        schemaoid,
        roleid,
        mode,
        &raw mut is_missing,
    );

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_schema_privilege_id_name
 *		Check user privileges on a schema given
 *		roleid, text schemaname, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_schema_privilege_id_name(fcinfo: FunctionCallInfo) -> Datum {
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let schemaname: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let schemaoid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    schemaoid = convert_schema_name(schemaname);
    mode = convert_schema_priv_string(priv_type_text);

    aclresult = object_aclcheck(NamespaceRelationId as Oid, schemaoid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_schema_privilege_id_id
 *		Check user privileges on a schema given
 *		roleid, schema oid, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_schema_privilege_id_id(fcinfo: FunctionCallInfo) -> Datum {
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let schemaoid: Oid = PG_GETARG_OID(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let mode: AclMode;
    let aclresult: AclResult;
    let mut is_missing: bool = false;

    mode = convert_schema_priv_string(priv_type_text);

    aclresult = object_aclcheck_ext(
        NamespaceRelationId as Oid,
        schemaoid,
        roleid,
        mode,
        &raw mut is_missing,
    );

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 *		Support routines for has_schema_privilege family.
 */

/*
 * Given a schema name expressed as a string, look it up and return Oid
 */
unsafe fn convert_schema_name(schemaname: *mut text) -> Oid {
    let nspname: *mut c_char = text_to_cstring(schemaname);

    get_namespace_oid(nspname, false)
}

/*
 * convert_schema_priv_string
 *		Convert text string to AclMode value.
 */
unsafe fn convert_schema_priv_string(priv_type_text: *mut text) -> AclMode {
    /* each int bit is converted to AclMode by the initialization */
    static schema_priv_map: [priv_map; 5] = [
        priv_map {
            name: c"CREATE".as_ptr(),
            value: ACL_CREATE as AclMode,
        },
        priv_map {
            name: c"CREATE WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_CREATE as AclMode),
        },
        priv_map {
            name: c"USAGE".as_ptr(),
            value: ACL_USAGE as AclMode,
        },
        priv_map {
            name: c"USAGE WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_USAGE as AclMode),
        },
        priv_map {
            name: null(),
            value: 0,
        },
    ];

    convert_any_priv_string(priv_type_text, schema_priv_map.as_ptr())
}

/*
 * has_server_privilege variants
 *		These are all named "has_server_privilege" at the SQL level.
 *		They take various combinations of foreign server name,
 *		server OID, user name, user OID, or implicit user = current_user.
 *
 *		The result is a boolean value: true if user has the indicated
 *		privilege, false if not.
 */

/*
 * has_server_privilege_name_name
 *		Check user privileges on a foreign server given
 *		name username, text servername, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_server_privilege_name_name(fcinfo: FunctionCallInfo) -> Datum {
    let username: Name = PG_GETARG_NAME(fcinfo, 0);
    let servername: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let roleid: Oid;
    let serverid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    roleid = get_role_oid_or_public(NameStr(username));
    serverid = convert_server_name(servername);
    mode = convert_server_priv_string(priv_type_text);

    aclresult = object_aclcheck(ForeignServerRelationId as Oid, serverid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_server_privilege_name
 *		Check user privileges on a foreign server given
 *		text servername and text priv name.
 *		current_user is assumed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_server_privilege_name(fcinfo: FunctionCallInfo) -> Datum {
    let servername: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let roleid: Oid;
    let serverid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    roleid = GetUserId();
    serverid = convert_server_name(servername);
    mode = convert_server_priv_string(priv_type_text);

    aclresult = object_aclcheck(ForeignServerRelationId as Oid, serverid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_server_privilege_name_id
 *		Check user privileges on a foreign server given
 *		name usename, foreign server oid, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_server_privilege_name_id(fcinfo: FunctionCallInfo) -> Datum {
    let username: Name = PG_GETARG_NAME(fcinfo, 0);
    let serverid: Oid = PG_GETARG_OID(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let roleid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;
    let mut is_missing: bool = false;

    roleid = get_role_oid_or_public(NameStr(username));
    mode = convert_server_priv_string(priv_type_text);

    aclresult = object_aclcheck_ext(
        ForeignServerRelationId as Oid,
        serverid,
        roleid,
        mode,
        &raw mut is_missing,
    );

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_server_privilege_id
 *		Check user privileges on a foreign server given
 *		server oid, and text priv name.
 *		current_user is assumed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_server_privilege_id(fcinfo: FunctionCallInfo) -> Datum {
    let serverid: Oid = PG_GETARG_OID(fcinfo, 0);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let roleid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;
    let mut is_missing: bool = false;

    roleid = GetUserId();
    mode = convert_server_priv_string(priv_type_text);

    aclresult = object_aclcheck_ext(
        ForeignServerRelationId as Oid,
        serverid,
        roleid,
        mode,
        &raw mut is_missing,
    );

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_server_privilege_id_name
 *		Check user privileges on a foreign server given
 *		roleid, text servername, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_server_privilege_id_name(fcinfo: FunctionCallInfo) -> Datum {
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let servername: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let serverid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    serverid = convert_server_name(servername);
    mode = convert_server_priv_string(priv_type_text);

    aclresult = object_aclcheck(ForeignServerRelationId as Oid, serverid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_server_privilege_id_id
 *		Check user privileges on a foreign server given
 *		roleid, server oid, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_server_privilege_id_id(fcinfo: FunctionCallInfo) -> Datum {
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let serverid: Oid = PG_GETARG_OID(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let mode: AclMode;
    let aclresult: AclResult;
    let mut is_missing: bool = false;

    mode = convert_server_priv_string(priv_type_text);

    aclresult = object_aclcheck_ext(
        ForeignServerRelationId as Oid,
        serverid,
        roleid,
        mode,
        &raw mut is_missing,
    );

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 *		Support routines for has_server_privilege family.
 */

/*
 * Given a server name expressed as a string, look it up and return Oid
 */
unsafe fn convert_server_name(servername: *mut text) -> Oid {
    let serverstr: *mut c_char = text_to_cstring(servername);

    get_foreign_server_oid(serverstr, false)
}

/*
 * convert_server_priv_string
 *		Convert text string to AclMode value.
 */
unsafe fn convert_server_priv_string(priv_type_text: *mut text) -> AclMode {
    /* each int bit is converted to AclMode by the initialization */
    static server_priv_map: [priv_map; 3] = [
        priv_map {
            name: c"USAGE".as_ptr(),
            value: ACL_USAGE as AclMode,
        },
        priv_map {
            name: c"USAGE WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_USAGE as AclMode),
        },
        priv_map {
            name: null(),
            value: 0,
        },
    ];

    convert_any_priv_string(priv_type_text, server_priv_map.as_ptr())
}

/*
 * has_tablespace_privilege variants
 *		These are all named "has_tablespace_privilege" at the SQL level.
 *		They take various combinations of tablespace name, tablespace OID,
 *		user name, user OID, or implicit user = current_user.
 *
 *		The result is a boolean value: true if user has the indicated
 *		privilege, false if not.
 */

/*
 * has_tablespace_privilege_name_name
 *		Check user privileges on a tablespace given
 *		name username, text tablespacename, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_tablespace_privilege_name_name(fcinfo: FunctionCallInfo) -> Datum {
    let username: Name = PG_GETARG_NAME(fcinfo, 0);
    let tablespacename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let roleid: Oid;
    let tablespaceoid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    roleid = get_role_oid_or_public(NameStr(username));
    tablespaceoid = convert_tablespace_name(tablespacename);
    mode = convert_tablespace_priv_string(priv_type_text);

    aclresult = object_aclcheck(TableSpaceRelationId as Oid, tablespaceoid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_tablespace_privilege_name
 *		Check user privileges on a tablespace given
 *		text tablespacename and text priv name.
 *		current_user is assumed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_tablespace_privilege_name(fcinfo: FunctionCallInfo) -> Datum {
    let tablespacename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let roleid: Oid;
    let tablespaceoid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    roleid = GetUserId();
    tablespaceoid = convert_tablespace_name(tablespacename);
    mode = convert_tablespace_priv_string(priv_type_text);

    aclresult = object_aclcheck(TableSpaceRelationId as Oid, tablespaceoid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_tablespace_privilege_name_id
 *		Check user privileges on a tablespace given
 *		name usename, tablespace oid, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_tablespace_privilege_name_id(fcinfo: FunctionCallInfo) -> Datum {
    let username: Name = PG_GETARG_NAME(fcinfo, 0);
    let tablespaceoid: Oid = PG_GETARG_OID(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let roleid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;
    let mut is_missing: bool = false;

    roleid = get_role_oid_or_public(NameStr(username));
    mode = convert_tablespace_priv_string(priv_type_text);

    aclresult = object_aclcheck_ext(
        TableSpaceRelationId as Oid,
        tablespaceoid,
        roleid,
        mode,
        &raw mut is_missing,
    );

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_tablespace_privilege_id
 *		Check user privileges on a tablespace given
 *		tablespace oid, and text priv name.
 *		current_user is assumed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_tablespace_privilege_id(fcinfo: FunctionCallInfo) -> Datum {
    let tablespaceoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let roleid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;
    let mut is_missing: bool = false;

    roleid = GetUserId();
    mode = convert_tablespace_priv_string(priv_type_text);

    aclresult = object_aclcheck_ext(
        TableSpaceRelationId as Oid,
        tablespaceoid,
        roleid,
        mode,
        &raw mut is_missing,
    );

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_tablespace_privilege_id_name
 *		Check user privileges on a tablespace given
 *		roleid, text tablespacename, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_tablespace_privilege_id_name(fcinfo: FunctionCallInfo) -> Datum {
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let tablespacename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let tablespaceoid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    tablespaceoid = convert_tablespace_name(tablespacename);
    mode = convert_tablespace_priv_string(priv_type_text);

    aclresult = object_aclcheck(TableSpaceRelationId as Oid, tablespaceoid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_tablespace_privilege_id_id
 *		Check user privileges on a tablespace given
 *		roleid, tablespace oid, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_tablespace_privilege_id_id(fcinfo: FunctionCallInfo) -> Datum {
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let tablespaceoid: Oid = PG_GETARG_OID(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let mode: AclMode;
    let aclresult: AclResult;
    let mut is_missing: bool = false;

    mode = convert_tablespace_priv_string(priv_type_text);

    aclresult = object_aclcheck_ext(
        TableSpaceRelationId as Oid,
        tablespaceoid,
        roleid,
        mode,
        &raw mut is_missing,
    );

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 *		Support routines for has_tablespace_privilege family.
 */

/*
 * Given a tablespace name expressed as a string, look it up and return Oid
 */
unsafe fn convert_tablespace_name(tablespacename: *mut text) -> Oid {
    let spcname: *mut c_char = text_to_cstring(tablespacename);

    get_tablespace_oid(spcname, false)
}

/*
 * convert_tablespace_priv_string
 *		Convert text string to AclMode value.
 */
unsafe fn convert_tablespace_priv_string(priv_type_text: *mut text) -> AclMode {
    /* each int bit is converted to AclMode by the initialization */
    static tablespace_priv_map: [priv_map; 3] = [
        priv_map {
            name: c"CREATE".as_ptr(),
            value: ACL_CREATE as AclMode,
        },
        priv_map {
            name: c"CREATE WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_CREATE as AclMode),
        },
        priv_map {
            name: null(),
            value: 0,
        },
    ];

    convert_any_priv_string(priv_type_text, tablespace_priv_map.as_ptr())
}

/*
 * has_type_privilege variants
 *		These are all named "has_type_privilege" at the SQL level.
 *		They take various combinations of type name, type OID,
 *		user name, user OID, or implicit user = current_user.
 *
 *		The result is a boolean value: true if user has the indicated
 *		privilege, false if not, or NULL if object doesn't exist.
 */

/*
 * has_type_privilege_name_name
 *		Check user privileges on a type given
 *		name username, text typename, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_type_privilege_name_name(fcinfo: FunctionCallInfo) -> Datum {
    let username: Name = PG_GETARG_NAME(fcinfo, 0);
    let typename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let roleid: Oid;
    let typeoid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    roleid = get_role_oid_or_public(NameStr(username));
    typeoid = convert_type_name(typename);
    mode = convert_type_priv_string(priv_type_text);

    aclresult = object_aclcheck(TypeRelationId as Oid, typeoid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_type_privilege_name
 *		Check user privileges on a type given
 *		text typename and text priv name.
 *		current_user is assumed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_type_privilege_name(fcinfo: FunctionCallInfo) -> Datum {
    let typename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let roleid: Oid;
    let typeoid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    roleid = GetUserId();
    typeoid = convert_type_name(typename);
    mode = convert_type_priv_string(priv_type_text);

    aclresult = object_aclcheck(TypeRelationId as Oid, typeoid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_type_privilege_name_id
 *		Check user privileges on a type given
 *		name usename, type oid, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_type_privilege_name_id(fcinfo: FunctionCallInfo) -> Datum {
    let username: Name = PG_GETARG_NAME(fcinfo, 0);
    let typeoid: Oid = PG_GETARG_OID(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let roleid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;
    let mut is_missing: bool = false;

    roleid = get_role_oid_or_public(NameStr(username));
    mode = convert_type_priv_string(priv_type_text);

    aclresult = object_aclcheck_ext(
        TypeRelationId as Oid,
        typeoid,
        roleid,
        mode,
        &raw mut is_missing,
    );

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_type_privilege_id
 *		Check user privileges on a type given
 *		type oid, and text priv name.
 *		current_user is assumed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_type_privilege_id(fcinfo: FunctionCallInfo) -> Datum {
    let typeoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let roleid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;
    let mut is_missing: bool = false;

    roleid = GetUserId();
    mode = convert_type_priv_string(priv_type_text);

    aclresult = object_aclcheck_ext(
        TypeRelationId as Oid,
        typeoid,
        roleid,
        mode,
        &raw mut is_missing,
    );

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_type_privilege_id_name
 *		Check user privileges on a type given
 *		roleid, text typename, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_type_privilege_id_name(fcinfo: FunctionCallInfo) -> Datum {
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let typename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let typeoid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    typeoid = convert_type_name(typename);
    mode = convert_type_priv_string(priv_type_text);

    aclresult = object_aclcheck(TypeRelationId as Oid, typeoid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * has_type_privilege_id_id
 *		Check user privileges on a type given
 *		roleid, type oid, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_type_privilege_id_id(fcinfo: FunctionCallInfo) -> Datum {
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let typeoid: Oid = PG_GETARG_OID(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let mode: AclMode;
    let aclresult: AclResult;
    let mut is_missing: bool = false;

    mode = convert_type_priv_string(priv_type_text);

    aclresult = object_aclcheck_ext(
        TypeRelationId as Oid,
        typeoid,
        roleid,
        mode,
        &raw mut is_missing,
    );

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 *		Support routines for has_type_privilege family.
 */

/*
 * Given a type name expressed as a string, look it up and return Oid
 */
unsafe fn convert_type_name(typename: *mut text) -> Oid {
    pg_func!(convert_type_name);
    let typname: *mut c_char = text_to_cstring(typename);
    let oid: Oid;

    oid = DatumGetObjectId(DirectFunctionCall1(regtypein, CStringGetDatum(typname)));

    if !OidIsValid(oid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("type \"%s\" does not exist", typname)
        );
    }

    oid
}

/*
 * convert_type_priv_string
 *		Convert text string to AclMode value.
 */
unsafe fn convert_type_priv_string(priv_type_text: *mut text) -> AclMode {
    /* each int bit is converted to AclMode by the initialization */
    static type_priv_map: [priv_map; 3] = [
        priv_map {
            name: c"USAGE".as_ptr(),
            value: ACL_USAGE as AclMode,
        },
        priv_map {
            name: c"USAGE WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_USAGE as AclMode),
        },
        priv_map {
            name: null(),
            value: 0,
        },
    ];

    convert_any_priv_string(priv_type_text, type_priv_map.as_ptr())
}

/*
 * has_parameter_privilege variants
 *		These are all named "has_parameter_privilege" at the SQL level.
 *		They take various combinations of parameter name with
 *		user name, user OID, or implicit user = current_user.
 *
 *		The result is a boolean value: true if user has been granted
 *		the indicated privilege or false if not.
 */

/*
 * has_param_priv_byname
 *
 *		Helper function to check user privileges on a parameter given the
 *		role by Oid, parameter by text name, and privileges as AclMode.
 */
unsafe fn has_param_priv_byname(roleid: Oid, parameter: *const text, priv_: AclMode) -> bool {
    let paramstr: *mut c_char = text_to_cstring(parameter);

    pg_parameter_aclcheck(paramstr, roleid, priv_) == ACLCHECK_OK
}

/*
 * has_parameter_privilege_name_name
 *		Check user privileges on a parameter given name username, text
 *		parameter, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_parameter_privilege_name_name(fcinfo: FunctionCallInfo) -> Datum {
    let username: Name = PG_GETARG_NAME(fcinfo, 0);
    let parameter: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let priv_: AclMode = convert_parameter_priv_string(PG_GETARG_TEXT_PP(fcinfo, 2));
    let roleid: Oid = get_role_oid_or_public(NameStr(username));

    BoolGetDatum(has_param_priv_byname(roleid, parameter, priv_))
}

/*
 * has_parameter_privilege_name
 *		Check user privileges on a parameter given text parameter and text priv
 *		name.  current_user is assumed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_parameter_privilege_name(fcinfo: FunctionCallInfo) -> Datum {
    let parameter: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let priv_: AclMode = convert_parameter_priv_string(PG_GETARG_TEXT_PP(fcinfo, 1));

    BoolGetDatum(has_param_priv_byname(GetUserId(), parameter, priv_))
}

/*
 * has_parameter_privilege_id_name
 *		Check user privileges on a parameter given roleid, text parameter, and
 *		text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_parameter_privilege_id_name(fcinfo: FunctionCallInfo) -> Datum {
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let parameter: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let priv_: AclMode = convert_parameter_priv_string(PG_GETARG_TEXT_PP(fcinfo, 2));

    BoolGetDatum(has_param_priv_byname(roleid, parameter, priv_))
}

/*
 *		Support routines for has_parameter_privilege family.
 */

/*
 * convert_parameter_priv_string
 *		Convert text string to AclMode value.
 */
unsafe fn convert_parameter_priv_string(priv_text: *mut text) -> AclMode {
    /* each int bit is converted to AclMode by the initialization */
    static parameter_priv_map: [priv_map; 5] = [
        priv_map {
            name: c"SET".as_ptr(),
            value: ACL_SET as AclMode,
        },
        priv_map {
            name: c"SET WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_SET as AclMode),
        },
        priv_map {
            name: c"ALTER SYSTEM".as_ptr(),
            value: ACL_ALTER_SYSTEM as AclMode,
        },
        priv_map {
            name: c"ALTER SYSTEM WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_ALTER_SYSTEM as AclMode),
        },
        priv_map {
            name: null(),
            value: 0,
        },
    ];

    convert_any_priv_string(priv_text, parameter_priv_map.as_ptr())
}

/*
 * has_largeobject_privilege variants
 *		These are all named "has_largeobject_privilege" at the SQL level.
 *		They take various combinations of large object OID with
 *		user name, user OID, or implicit user = current_user.
 *
 *		The result is a boolean value: true if user has the indicated
 *		privilege, false if not, or NULL if object doesn't exist.
 */

/*
 * has_lo_priv_byid
 *
 *		Helper function to check user privileges on a large object given the
 *		role by Oid, large object by Oid, and privileges as AclMode.
 */
unsafe fn has_lo_priv_byid(
    roleid: Oid,
    lobjId: Oid,
    priv_: AclMode,
    is_missing: *mut bool,
) -> bool {
    #[allow(unused_assignments)] /* the C initializes it and then assigns it on both paths */
    let mut snapshot: Snapshot = null_mut();
    let aclresult: AclResult;

    if (priv_ & ACL_UPDATE as AclMode) != 0 {
        snapshot = null_mut();
    } else {
        snapshot = GetActiveSnapshot();
    }

    if !LargeObjectExistsWithSnapshot(lobjId, snapshot) {
        Assert!(!is_missing.is_null());
        *is_missing = true;
        return false;
    }

    if lo_compat_privileges {
        return true;
    }

    aclresult = pg_largeobject_aclcheck_snapshot(lobjId, roleid, priv_, snapshot);
    aclresult == ACLCHECK_OK
}

/*
 * has_largeobject_privilege_name_id
 *		Check user privileges on a large object given
 *		name username, large object oid, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_largeobject_privilege_name_id(fcinfo: FunctionCallInfo) -> Datum {
    let username: Name = PG_GETARG_NAME(fcinfo, 0);
    let roleid: Oid = get_role_oid_or_public(NameStr(username));
    let lobjId: Oid = PG_GETARG_OID(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let mode: AclMode;
    let mut is_missing: bool = false;
    let result: bool;

    mode = convert_largeobject_priv_string(priv_type_text);
    result = has_lo_priv_byid(roleid, lobjId, mode, &raw mut is_missing);

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(result)
}

/*
 * has_largeobject_privilege_id
 *		Check user privileges on a large object given
 *		large object oid, and text priv name.
 *		current_user is assumed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_largeobject_privilege_id(fcinfo: FunctionCallInfo) -> Datum {
    let lobjId: Oid = PG_GETARG_OID(fcinfo, 0);
    let roleid: Oid = GetUserId();
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let mode: AclMode;
    let mut is_missing: bool = false;
    let result: bool;

    mode = convert_largeobject_priv_string(priv_type_text);
    result = has_lo_priv_byid(roleid, lobjId, mode, &raw mut is_missing);

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(result)
}

/*
 * has_largeobject_privilege_id_id
 *		Check user privileges on a large object given
 *		roleid, large object oid, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_largeobject_privilege_id_id(fcinfo: FunctionCallInfo) -> Datum {
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let lobjId: Oid = PG_GETARG_OID(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let mode: AclMode;
    let mut is_missing: bool = false;
    let result: bool;

    mode = convert_largeobject_priv_string(priv_type_text);
    result = has_lo_priv_byid(roleid, lobjId, mode, &raw mut is_missing);

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(result)
}

/*
 * convert_largeobject_priv_string
 *		Convert text string to AclMode value.
 */
unsafe fn convert_largeobject_priv_string(priv_type_text: *mut text) -> AclMode {
    /* each int bit is converted to AclMode by the initialization */
    static largeobject_priv_map: [priv_map; 5] = [
        priv_map {
            name: c"SELECT".as_ptr(),
            value: ACL_SELECT as AclMode,
        },
        priv_map {
            name: c"SELECT WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_SELECT as AclMode),
        },
        priv_map {
            name: c"UPDATE".as_ptr(),
            value: ACL_UPDATE as AclMode,
        },
        priv_map {
            name: c"UPDATE WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_UPDATE as AclMode),
        },
        priv_map {
            name: null(),
            value: 0,
        },
    ];

    convert_any_priv_string(priv_type_text, largeobject_priv_map.as_ptr())
}

/*
 * pg_has_role variants
 *		These are all named "pg_has_role" at the SQL level.
 *		They take various combinations of role name, role OID,
 *		user name, user OID, or implicit user = current_user.
 *
 *		The result is a boolean value: true if user has the indicated
 *		privilege, false if not.
 */

/*
 * pg_has_role_name_name
 *		Check user privileges on a role given
 *		name username, name rolename, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_has_role_name_name(fcinfo: FunctionCallInfo) -> Datum {
    let username: Name = PG_GETARG_NAME(fcinfo, 0);
    let rolename: Name = PG_GETARG_NAME(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let roleid: Oid;
    let roleoid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    roleid = get_role_oid(NameStr(username), false);
    roleoid = get_role_oid(NameStr(rolename), false);
    mode = convert_role_priv_string(priv_type_text);

    aclresult = pg_role_aclcheck(roleoid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * pg_has_role_name
 *		Check user privileges on a role given
 *		name rolename and text priv name.
 *		current_user is assumed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_has_role_name(fcinfo: FunctionCallInfo) -> Datum {
    let rolename: Name = PG_GETARG_NAME(fcinfo, 0);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let roleid: Oid;
    let roleoid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    roleid = GetUserId();
    roleoid = get_role_oid(NameStr(rolename), false);
    mode = convert_role_priv_string(priv_type_text);

    aclresult = pg_role_aclcheck(roleoid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * pg_has_role_name_id
 *		Check user privileges on a role given
 *		name usename, role oid, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_has_role_name_id(fcinfo: FunctionCallInfo) -> Datum {
    let username: Name = PG_GETARG_NAME(fcinfo, 0);
    let roleoid: Oid = PG_GETARG_OID(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let roleid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    roleid = get_role_oid(NameStr(username), false);
    mode = convert_role_priv_string(priv_type_text);

    aclresult = pg_role_aclcheck(roleoid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * pg_has_role_id
 *		Check user privileges on a role given
 *		role oid, and text priv name.
 *		current_user is assumed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_has_role_id(fcinfo: FunctionCallInfo) -> Datum {
    let roleoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let roleid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    roleid = GetUserId();
    mode = convert_role_priv_string(priv_type_text);

    aclresult = pg_role_aclcheck(roleoid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * pg_has_role_id_name
 *		Check user privileges on a role given
 *		roleid, name rolename, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_has_role_id_name(fcinfo: FunctionCallInfo) -> Datum {
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let rolename: Name = PG_GETARG_NAME(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let roleoid: Oid;
    let mode: AclMode;
    let aclresult: AclResult;

    roleoid = get_role_oid(NameStr(rolename), false);
    mode = convert_role_priv_string(priv_type_text);

    aclresult = pg_role_aclcheck(roleoid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 * pg_has_role_id_id
 *		Check user privileges on a role given
 *		roleid, role oid, and text priv name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_has_role_id_id(fcinfo: FunctionCallInfo) -> Datum {
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let roleoid: Oid = PG_GETARG_OID(fcinfo, 1);
    let priv_type_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let mode: AclMode;
    let aclresult: AclResult;

    mode = convert_role_priv_string(priv_type_text);

    aclresult = pg_role_aclcheck(roleoid, roleid, mode);

    BoolGetDatum(aclresult == ACLCHECK_OK)
}

/*
 *		Support routines for pg_has_role family.
 */

/*
 * convert_role_priv_string
 *		Convert text string to AclMode value.
 *
 * We use USAGE to denote whether the privileges of the role are accessible
 * (has_privs_of_role), MEMBER to denote is_member, and MEMBER WITH GRANT
 * (or ADMIN) OPTION to denote is_admin.  There is no ACL bit corresponding
 * to MEMBER so we cheat and use ACL_CREATE for that.  This convention
 * is shared only with pg_role_aclcheck, below.
 */
unsafe fn convert_role_priv_string(priv_type_text: *mut text) -> AclMode {
    /* each int bit is converted to AclMode by the initialization */
    static role_priv_map: [priv_map; 10] = [
        priv_map {
            name: c"USAGE".as_ptr(),
            value: ACL_USAGE as AclMode,
        },
        priv_map {
            name: c"MEMBER".as_ptr(),
            value: ACL_CREATE as AclMode,
        },
        priv_map {
            name: c"SET".as_ptr(),
            value: ACL_SET as AclMode,
        },
        priv_map {
            name: c"USAGE WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_CREATE as AclMode),
        },
        priv_map {
            name: c"USAGE WITH ADMIN OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_CREATE as AclMode),
        },
        priv_map {
            name: c"MEMBER WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_CREATE as AclMode),
        },
        priv_map {
            name: c"MEMBER WITH ADMIN OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_CREATE as AclMode),
        },
        priv_map {
            name: c"SET WITH GRANT OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_CREATE as AclMode),
        },
        priv_map {
            name: c"SET WITH ADMIN OPTION".as_ptr(),
            value: ACL_GRANT_OPTION_FOR(ACL_CREATE as AclMode),
        },
        priv_map {
            name: null(),
            value: 0,
        },
    ];

    convert_any_priv_string(priv_type_text, role_priv_map.as_ptr())
}

/*
 * pg_role_aclcheck
 *		Quick-and-dirty support for pg_has_role
 */
unsafe fn pg_role_aclcheck(role_oid: Oid, roleid: Oid, mode: AclMode) -> AclResult {
    if (mode & ACL_GRANT_OPTION_FOR(ACL_CREATE as AclMode)) != 0 {
        if is_admin_of_role(roleid, role_oid) {
            return ACLCHECK_OK;
        }
    }
    if (mode & ACL_CREATE as AclMode) != 0 {
        if is_member_of_role(roleid, role_oid) {
            return ACLCHECK_OK;
        }
    }
    if (mode & ACL_USAGE as AclMode) != 0 {
        if has_privs_of_role(roleid, role_oid) {
            return ACLCHECK_OK;
        }
    }
    if (mode & ACL_SET as AclMode) != 0 {
        if member_can_set_role(roleid, role_oid) {
            return ACLCHECK_OK;
        }
    }
    ACLCHECK_NO_PRIV
}

/*
 * initialization function (called by InitPostgres)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn initialize_acl() {
    if !IsBootstrapProcessingMode() {
        cached_db_hash = GetSysCacheHashValue1(DATABASEOID, ObjectIdGetDatum(MyDatabaseId));

        /*
         * In normal mode, set a callback on any syscache invalidation of rows
         * of pg_auth_members (for roles_is_member_of()) pg_database (for
         * roles_is_member_of())
         */
        CacheRegisterSyscacheCallback(
            AUTHMEMROLEMEM,
            Some(RoleMembershipCacheCallback),
            0 as Datum,
        );
        CacheRegisterSyscacheCallback(AUTHOID, Some(RoleMembershipCacheCallback), 0 as Datum);
        CacheRegisterSyscacheCallback(DATABASEOID, Some(RoleMembershipCacheCallback), 0 as Datum);
    }
}

/*
 * RoleMembershipCacheCallback
 *		Syscache inval callback function
 *
 * A static function, but registered with CacheRegisterSyscacheCallback() as
 * a C function pointer (SyscacheCallbackFunction), so it has the C ABI.
 */
#[allow(unused_variables)] /* arg is unused, as in the C */
unsafe extern "C" fn RoleMembershipCacheCallback(
    arg: Datum,
    cacheid: SysCacheIdentifier,
    hashvalue: uint32,
) {
    if cacheid == DATABASEOID && hashvalue != cached_db_hash && hashvalue != 0 {
        return; /* ignore pg_database changes for other DBs */
    }

    /* Force membership caches to be recomputed on next use */
    cached_role[ROLERECURSE_MEMBERS as usize] = InvalidOid;
    cached_role[ROLERECURSE_PRIVS as usize] = InvalidOid;
    cached_role[ROLERECURSE_SETROLE as usize] = InvalidOid;
}

/*
 * A helper function for roles_is_member_of() that provides an optimized
 * implementation of list_append_unique_oid() via a Bloom filter.  The caller
 * (i.e., roles_is_member_of()) is responsible for freeing bf once it is done
 * using this function.
 */
#[inline]
unsafe fn roles_list_append(
    mut roles_list: *mut List,
    bf: *mut *mut bloom_filter,
    mut role: Oid,
) -> *mut List {
    let roleptr: *mut c_uchar = &raw mut role as *mut c_uchar;

    /*
     * If there is a previously-created Bloom filter, use it to try to
     * determine whether the role is missing from the list.  If it says yes,
     * that's a hard fact and we can go ahead and add the role.  If it says
     * no, that's only probabilistic and we'd better search the list.  Without
     * a filter, we must always do an ordinary linear search through the
     * existing list.
     */
    if (!(*bf).is_null() && bloom_lacks_element(*bf, roleptr, size_of::<Oid>()))
        || !list_member_oid(roles_list, role)
    {
        /*
         * If the list is large, we take on the overhead of creating and
         * populating a Bloom filter to speed up future calls to this
         * function.
         */
        if (*bf).is_null() && list_length(roles_list) > ROLES_LIST_BLOOM_THRESHOLD {
            /* the int product is converted to int64 by argument passing */
            *bf = bloom_create((ROLES_LIST_BLOOM_THRESHOLD * 10) as int64, work_mem, 0);
            foreach_oid!(roleid, roleid__state, roles_list, {
                bloom_add_element(*bf, &raw mut roleid as *mut c_uchar, size_of::<Oid>());
            });
        }

        /*
         * Finally, add the role to the list and the Bloom filter, if it
         * exists.
         */
        roles_list = lappend_oid(roles_list, role);
        if !(*bf).is_null() {
            bloom_add_element(*bf, roleptr, size_of::<Oid>());
        }
    }

    roles_list
}

/*
 * Get a list of roles that the specified roleid is a member of
 *
 * Type ROLERECURSE_MEMBERS recurses through all grants; ROLERECURSE_PRIVS
 * recurses only through inheritable grants; and ROLERECURSE_SETROLE recurses
 * only through grants with set_option.
 *
 * Since indirect membership testing is relatively expensive, we cache
 * a list of memberships.  Hence, the result is only guaranteed good until
 * the next call of roles_is_member_of()!
 *
 * For the benefit of select_best_grantor, the result is defined to be
 * in breadth-first order, ie, closer relationships earlier.
 *
 * If admin_of is not InvalidOid, this function sets *admin_role, either
 * to the OID of the first role in the result list that directly possesses
 * ADMIN OPTION on the role corresponding to admin_of, or to InvalidOid if
 * there is no such role.
 *
 * (type_ is the C's "type", a Rust keyword.  Every caller passes one of the
 * three RoleRecurseType constants, so it is in range as an index of
 * cached_role and cached_roles.)
 */
unsafe fn roles_is_member_of(
    roleid: Oid,
    type_: RoleRecurseType,
    admin_of: Oid,
    admin_role: *mut Oid,
) -> *mut List {
    pg_func!(roles_is_member_of);
    let dba: Oid;
    let mut roles_list: *mut List;
    let mut l: *mut ListCell;
    let new_cached_roles: *mut List;
    let oldctx: MemoryContext;
    let mut bf: *mut bloom_filter = null_mut();

    Assert!(OidIsValid(admin_of) == !admin_role.is_null());
    if !admin_role.is_null() {
        *admin_role = InvalidOid;
    }

    /* If cache is valid and ADMIN OPTION not sought, just return the list */
    if cached_role[type_ as usize] == roleid
        && !OidIsValid(admin_of)
        && OidIsValid(cached_role[type_ as usize])
    {
        return cached_roles[type_ as usize];
    }

    /*
     * Role expansion happens in a non-database backend when guc.c checks
     * ROLE_PG_READ_ALL_SETTINGS for a physical walsender SHOW command.  In
     * that case, no role gets pg_database_owner.
     */
    if !OidIsValid(MyDatabaseId) {
        dba = InvalidOid;
    } else {
        let dbtup: HeapTuple;

        dbtup = SearchSysCache1(DATABASEOID, ObjectIdGetDatum(MyDatabaseId));
        if !HeapTupleIsValid(dbtup) {
            elog!(ERROR, "cache lookup failed for database %u", MyDatabaseId);
        }
        dba = (*(GETSTRUCT(dbtup) as Form_pg_database)).datdba;
        ReleaseSysCache(dbtup);
    }

    /*
     * Find all the roles that roleid is a member of, including multi-level
     * recursion.  The role itself will always be the first element of the
     * resulting list.
     *
     * Each element of the list is scanned to see if it adds any indirect
     * memberships.  We can use a single list as both the record of
     * already-found memberships and the agenda of roles yet to be scanned.
     * This is a bit tricky but works because the foreach() macro doesn't
     * fetch the next list element until the bottom of the loop.
     */
    roles_list = list_make1_oid(roleid);

    foreach!(l, roles_list, {
        let memberid: Oid = lfirst_oid(l);
        let memlist: *mut CatCList;
        let mut i: c_int;

        /* Find roles that memberid is directly a member of */
        memlist = SearchSysCacheList1(AUTHMEMMEMROLE, ObjectIdGetDatum(memberid));
        i = 0;
        while i < (*memlist).n_members {
            let tup: HeapTuple = &raw mut (**(&raw mut (*memlist).members)
                .cast::<*mut CatCTup>()
                .offset(i as isize))
            .tuple;
            let form: Form_pg_auth_members = GETSTRUCT(tup) as Form_pg_auth_members;
            let otherid: Oid = (*form).roleid;

            /*
             * While otherid==InvalidOid shouldn't appear in the catalog, the
             * OidIsValid() avoids crashing if that arises.
             */
            if otherid == admin_of
                && (*form).admin_option
                && OidIsValid(admin_of)
                && !OidIsValid(*admin_role)
            {
                *admin_role = memberid;
            }

            /* If we're supposed to ignore non-heritable grants, do so. */
            if type_ == ROLERECURSE_PRIVS && !(*form).inherit_option {
                i += 1;
                continue;
            }

            /* If we're supposed to ignore non-SET grants, do so. */
            if type_ == ROLERECURSE_SETROLE && !(*form).set_option {
                i += 1;
                continue;
            }

            /*
             * Even though there shouldn't be any loops in the membership
             * graph, we must test for having already seen this role. It is
             * legal for instance to have both A->B and A->C->B.
             */
            roles_list = roles_list_append(roles_list, &raw mut bf, otherid);
            i += 1;
        }
        ReleaseSysCacheList(memlist);

        /* implement pg_database_owner implicit membership */
        if memberid == dba && OidIsValid(dba) {
            roles_list = roles_list_append(roles_list, &raw mut bf, ROLE_PG_DATABASE_OWNER as Oid);
        }
    });

    /*
     * Free the Bloom filter created by roles_list_append(), if there is one.
     */
    if !bf.is_null() {
        bloom_free(bf);
    }

    /*
     * Copy the completed list into TopMemoryContext so it will persist.
     */
    oldctx = MemoryContextSwitchTo(TopMemoryContext);
    new_cached_roles = list_copy(roles_list);
    MemoryContextSwitchTo(oldctx);
    list_free(roles_list);

    /*
     * Now safe to assign to state variable
     */
    cached_role[type_ as usize] = InvalidOid; /* just paranoia */
    list_free(cached_roles[type_ as usize]);
    cached_roles[type_ as usize] = new_cached_roles;
    cached_role[type_ as usize] = roleid;

    /* And now we can return the answer */
    cached_roles[type_ as usize]
}

/*
 * Does member have the privileges of role (directly or indirectly)?
 *
 * This is defined not to recurse through grants that are not inherited,
 * and only inherited grants confer the associated privileges automatically.
 *
 * See also member_can_set_role, below.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_privs_of_role(member: Oid, role: Oid) -> bool {
    /* Fast path for simple case */
    if member == role {
        return true;
    }

    /* Superusers have every privilege, so are part of every role */
    if superuser_arg(member) {
        return true;
    }

    /*
     * Find all the roles that member has the privileges of, including
     * multi-level recursion, then see if target role is any one of them.
     */
    list_member_oid(
        roles_is_member_of(member, ROLERECURSE_PRIVS, InvalidOid, null_mut()),
        role,
    )
}

/*
 * Can member use SET ROLE to this role?
 *
 * There must be a chain of grants from 'member' to 'role' each of which
 * permits SET ROLE; that is, each of which has set_option = true.
 *
 * It doesn't matter whether the grants are inheritable. That's a separate
 * question; see has_privs_of_role.
 *
 * This function should be used to determine whether the session user can
 * use SET ROLE to become the target user. We also use it to determine whether
 * the session user can change an existing object to be owned by the target
 * user, or create new objects owned by the target user.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn member_can_set_role(member: Oid, role: Oid) -> bool {
    /* Fast path for simple case */
    if member == role {
        return true;
    }

    /* Superusers have every privilege, so can always SET ROLE */
    if superuser_arg(member) {
        return true;
    }

    /*
     * Find all the roles that member can access via SET ROLE, including
     * multi-level recursion, then see if target role is any one of them.
     */
    list_member_oid(
        roles_is_member_of(member, ROLERECURSE_SETROLE, InvalidOid, null_mut()),
        role,
    )
}

/*
 * Permission violation error unless able to SET ROLE to target role.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_can_set_role(member: Oid, role: Oid) {
    pg_func!(check_can_set_role);
    if !member_can_set_role(member, role) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!(
                "must be able to SET ROLE \"%s\"",
                GetUserNameFromId(role, false)
            )
        );
    }
}

/*
 * Is member a member of role (directly or indirectly)?
 *
 * This is defined to recurse through grants whether they are inherited or not.
 *
 * Do not use this for privilege checking, instead use has_privs_of_role().
 * Don't use it for determining whether it's possible to SET ROLE to some
 * other role; for that, use member_can_set_role(). And don't use it for
 * determining whether it's OK to create an object owned by some other role:
 * use member_can_set_role() for that, too.
 *
 * In short, calling this function is the wrong thing to do nearly everywhere.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn is_member_of_role(member: Oid, role: Oid) -> bool {
    /* Fast path for simple case */
    if member == role {
        return true;
    }

    /* Superusers have every privilege, so are part of every role */
    if superuser_arg(member) {
        return true;
    }

    /*
     * Find all the roles that member is a member of, including multi-level
     * recursion, then see if target role is any one of them.
     */
    list_member_oid(
        roles_is_member_of(member, ROLERECURSE_MEMBERS, InvalidOid, null_mut()),
        role,
    )
}

/*
 * Is member a member of role, not considering superuserness?
 *
 * This is identical to is_member_of_role except we ignore superuser
 * status.
 *
 * Do not use this for privilege checking, instead use has_privs_of_role()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn is_member_of_role_nosuper(member: Oid, role: Oid) -> bool {
    /* Fast path for simple case */
    if member == role {
        return true;
    }

    /*
     * Find all the roles that member is a member of, including multi-level
     * recursion, then see if target role is any one of them.
     */
    list_member_oid(
        roles_is_member_of(member, ROLERECURSE_MEMBERS, InvalidOid, null_mut()),
        role,
    )
}

/*
 * Is member an admin of role?	That is, is member the role itself (subject to
 * restrictions below), a member (directly or indirectly) WITH ADMIN OPTION,
 * or a superuser?
 *
 * See also has_admin_privs_of_role() below.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn is_admin_of_role(member: Oid, role: Oid) -> bool {
    /* filled in by roles_is_member_of(); zero only because Rust insists */
    let mut admin_role: Oid = InvalidOid;

    if superuser_arg(member) {
        return true;
    }

    /* By policy, a role cannot have WITH ADMIN OPTION on itself. */
    if member == role {
        return false;
    }

    let _ = roles_is_member_of(member, ROLERECURSE_MEMBERS, role, &raw mut admin_role);
    OidIsValid(admin_role)
}

/*
 * Does member hold ADMIN OPTION on role, either directly or through a role
 * whose privileges member inherits?
 *
 * Unlike is_admin_of_role(), this does not recurse through grants that are not
 * inherited.  Callers that must go on to record a grantor for the operation
 * should use this rather than is_admin_of_role(), since select_best_admin()
 * searches the same way.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_admin_privs_of_role(member: Oid, role: Oid) -> bool {
    /* filled in by roles_is_member_of(); zero only because Rust insists */
    let mut admin_role: Oid = InvalidOid;

    if superuser_arg(member) {
        return true;
    }

    /* By policy, a role cannot have WITH ADMIN OPTION on itself. */
    if member == role {
        return false;
    }

    let _ = roles_is_member_of(member, ROLERECURSE_PRIVS, role, &raw mut admin_role);
    OidIsValid(admin_role)
}

/*
 * Find a role whose privileges "member" inherits which has ADMIN OPTION
 * on "role", ignoring super-userness.
 *
 * There might be more than one such role; prefer one which involves fewer
 * hops. That is, if member has ADMIN OPTION, prefer that over all other
 * options; if not, prefer a role from which member inherits more directly
 * over more indirect inheritance.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn select_best_admin(member: Oid, role: Oid) -> Oid {
    /* filled in by roles_is_member_of(); zero only because Rust insists */
    let mut admin_role: Oid = InvalidOid;

    /* By policy, a role cannot have WITH ADMIN OPTION on itself. */
    if member == role {
        return InvalidOid;
    }

    let _ = roles_is_member_of(member, ROLERECURSE_PRIVS, role, &raw mut admin_role);
    admin_role
}

/*
 * Select the effective grantor ID for a GRANT or REVOKE operation.
 *
 * If the GRANT/REVOKE has an explicit GRANTED BY clause, we always use
 * exactly that role (which may result in granting/revoking no privileges).
 * Otherwise, we seek a "best" grantor, starting with the current user.
 *
 * The grantor must always be either the object owner or some role that has
 * been explicitly granted grant options.  This ensures that all granted
 * privileges appear to flow from the object owner, and there are never
 * multiple "original sources" of a privilege.  Therefore, if the would-be
 * grantor is a member of a role that has the needed grant options, we have
 * to do the grant as that role instead.
 *
 * It is possible that the would-be grantor is a member of several roles
 * that have different subsets of the desired grant options, but no one
 * role has 'em all.  In this case we pick a role with the largest number
 * of desired options.  Ties are broken in favor of closer ancestors.
 *
 * grantedBy: the GRANTED BY clause of GRANT/REVOKE, or NULL if none
 * privileges: the privileges to be granted/revoked
 * acl: the ACL of the object in question
 * ownerId: the role owning the object in question
 * *grantorId: receives the OID of the role to do the grant as
 * *grantOptions: receives grant options actually held by grantorId (maybe 0)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn select_best_grantor(
    grantedBy: *const RoleSpec,
    privileges: AclMode,
    acl: *const Acl,
    ownerId: Oid,
    grantorId: *mut Oid,
    grantOptions: *mut AclMode,
) {
    pg_func!(select_best_grantor);
    let roleId: Oid = GetUserId();
    let needed_goptions: AclMode = ACL_GRANT_OPTION_FOR(privileges);
    let roles_list: *mut List;
    let mut nrights: c_int;
    let mut l: *mut ListCell;

    /*
     * If we have GRANTED BY, resolve it and verify current user is allowed to
     * specify that role.
     */
    if !grantedBy.is_null() {
        let grantor: Oid = get_rolespec_oid(grantedBy, false);

        if !has_privs_of_role(roleId, grantor) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!(
                    "must inherit privileges of role \"%s\"",
                    GetUserNameFromId(grantor, false)
                )
            );
        }
        /* Use exactly that grantor, whether it has privileges or not */
        *grantorId = grantor;
        *grantOptions = aclmask_direct(acl, grantor, ownerId, needed_goptions, ACLMASK_ALL);
        return;
    }

    /*
     * The object owner is always treated as having all grant options, so if
     * roleId is the owner it's easy.  Also, if roleId is a superuser it's
     * easy: superusers are implicitly members of every role, so they act as
     * the object owner.
     */
    if roleId == ownerId || superuser_arg(roleId) {
        *grantorId = ownerId;
        *grantOptions = needed_goptions;
        return;
    }

    /*
     * Otherwise we have to do a careful search to see if roleId has the
     * privileges of any suitable role.  Note: we can hang onto the result of
     * roles_is_member_of() throughout this loop, because aclmask_direct()
     * doesn't query any role memberships.
     */
    roles_list = roles_is_member_of(roleId, ROLERECURSE_PRIVS, InvalidOid, null_mut());

    /* initialize candidate result as default */
    *grantorId = roleId;
    *grantOptions = ACL_NO_RIGHTS as AclMode;
    nrights = 0;

    foreach!(l, roles_list, {
        let otherrole: Oid = lfirst_oid(l);
        let otherprivs: AclMode;

        otherprivs = aclmask_direct(acl, otherrole, ownerId, needed_goptions, ACLMASK_ALL);
        if otherprivs == needed_goptions {
            /* Found a suitable grantor */
            *grantorId = otherrole;
            *grantOptions = otherprivs;
            return;
        }

        /*
         * If it has just some of the needed privileges, remember best
         * candidate.
         */
        if otherprivs != ACL_NO_RIGHTS as AclMode {
            let nnewrights: c_int = pg_popcount64(otherprivs);

            if nnewrights > nrights {
                *grantorId = otherrole;
                *grantOptions = otherprivs;
                nrights = nnewrights;
            }
        }
    });
}

/*
 * get_role_oid - Given a role name, look up the role's OID.
 *
 * If missing_ok is false, throw an error if role name not found.  If
 * true, just return InvalidOid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_role_oid(rolname: *const c_char, missing_ok: bool) -> Oid {
    pg_func!(get_role_oid);
    let oid: Oid;

    oid = GetSysCacheOid1(
        AUTHNAME,
        Anum_pg_authid_oid as AttrNumber,
        CStringGetDatum(rolname),
    );
    if !OidIsValid(oid) && !missing_ok {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("role \"%s\" does not exist", rolname)
        );
    }
    oid
}

/*
 * get_role_oid_or_public - As above, but return ACL_ID_PUBLIC if the
 *		role name is "public".
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_role_oid_or_public(rolname: *const c_char) -> Oid {
    if strcmp(rolname, c"public".as_ptr()) == 0 {
        return ACL_ID_PUBLIC as Oid;
    }

    get_role_oid(rolname, false)
}

/*
 * Given a RoleSpec node, return the OID it corresponds to.  If missing_ok is
 * true, return InvalidOid if the role does not exist.
 *
 * PUBLIC is always disallowed here.  Routines wanting to handle the PUBLIC
 * case must check the case separately.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_rolespec_oid(role: *const RoleSpec, missing_ok: bool) -> Oid {
    pg_func!(get_rolespec_oid);
    let oid: Oid;

    match (*role).roletype {
        ROLESPEC_CSTRING => {
            Assert!(!(*role).rolename.is_null());
            oid = get_role_oid((*role).rolename, missing_ok);
        }

        ROLESPEC_CURRENT_ROLE | ROLESPEC_CURRENT_USER => {
            oid = GetUserId();
        }

        ROLESPEC_SESSION_USER => {
            oid = GetSessionUserId();
        }

        ROLESPEC_PUBLIC => {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!("role \"%s\" does not exist", c"public".as_ptr())
            );
            /* oid = InvalidOid;	make compiler happy: ereport(ERROR) does not return */
        }

        _ => {
            elog!(ERROR, "unexpected role type %d", (*role).roletype as c_int);
        }
    }

    oid
}

/*
 * Given a RoleSpec node, return the pg_authid HeapTuple it corresponds to.
 * Caller must ReleaseSysCache when done with the result tuple.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_rolespec_tuple(role: *const RoleSpec) -> HeapTuple {
    pg_func!(get_rolespec_tuple);
    let tuple: HeapTuple;

    match (*role).roletype {
        ROLESPEC_CSTRING => {
            Assert!(!(*role).rolename.is_null());
            tuple = SearchSysCache1(AUTHNAME, CStringGetDatum((*role).rolename));
            if !HeapTupleIsValid(tuple) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_OBJECT),
                    errmsg!("role \"%s\" does not exist", (*role).rolename)
                );
            }
        }

        ROLESPEC_CURRENT_ROLE | ROLESPEC_CURRENT_USER => {
            tuple = SearchSysCache1(AUTHOID, ObjectIdGetDatum(GetUserId()));
            if !HeapTupleIsValid(tuple) {
                elog!(ERROR, "cache lookup failed for role %u", GetUserId());
            }
        }

        ROLESPEC_SESSION_USER => {
            tuple = SearchSysCache1(AUTHOID, ObjectIdGetDatum(GetSessionUserId()));
            if !HeapTupleIsValid(tuple) {
                elog!(ERROR, "cache lookup failed for role %u", GetSessionUserId());
            }
        }

        ROLESPEC_PUBLIC => {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!("role \"%s\" does not exist", c"public".as_ptr())
            );
            /* tuple = NULL;	make compiler happy: ereport(ERROR) does not return */
        }

        _ => {
            elog!(ERROR, "unexpected role type %d", (*role).roletype as c_int);
        }
    }

    tuple
}

/*
 * Given a RoleSpec, returns a palloc'ed copy of the corresponding role's name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_rolespec_name(role: *const RoleSpec) -> *mut c_char {
    let tp: HeapTuple;
    let authForm: Form_pg_authid;
    let rolename: *mut c_char;

    tp = get_rolespec_tuple(role);
    authForm = GETSTRUCT(tp) as Form_pg_authid;
    rolename = pstrdup(NameStr(&raw const (*authForm).rolname));
    ReleaseSysCache(tp);

    rolename
}

/*
 * Given a RoleSpec, throw an error if the name is reserved, using detail_msg,
 * if provided (which must be already translated).
 *
 * If node is NULL, no error is thrown.  If detail_msg is NULL then no detail
 * message is provided.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_rolespec_name(role: *const RoleSpec, detail_msg: *const c_char) {
    pg_func!(check_rolespec_name);
    if role.is_null() {
        return;
    }

    if (*role).roletype != ROLESPEC_CSTRING {
        return;
    }

    if IsReservedName((*role).rolename) {
        if !detail_msg.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_RESERVED_NAME),
                errmsg!("role name \"%s\" is reserved", (*role).rolename),
                errdetail_internal!("%s", detail_msg)
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_RESERVED_NAME),
                errmsg!("role name \"%s\" is reserved", (*role).rolename)
            );
        }
    }
}
