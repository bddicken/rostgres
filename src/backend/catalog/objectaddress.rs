/*-------------------------------------------------------------------------
 *
 * objectaddress.rs
 *	  functions for working with ObjectAddresses
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/catalog/objectaddress.rs
 *
 * Ported from objectaddress.c.
 *
 * Port notes.
 *
 * The C's forward declarations of its static functions have no
 * counterpart.  ObjectType is an enum whose values are all non-negative,
 * so its C type (and bindgen's) is unsigned int: the -1 that the C stores
 * in the objtype of ObjectProperty[] and the tm_type of ObjectTypeMap[] is
 * 0xFFFFFFFF there, written `-1i32 as ObjectType`, and becomes -1 again
 * where read_objtype_from_string() returns it as an int.  A char compared
 * in a switch (relkind, contype, defaclobjtype, polcmd...) holds an ASCII
 * letter and is matched as u8.  `_("...")` is written `_("...")` inside
 * appendStringInfo!, which checks the format as written and translates it,
 * and gettext() elsewhere.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, zeroed};
use core::ptr::{null, null_mut};

use pg_sys::libc::{atoi, strcmp};
use pg_sys::*;

pg_check_decl!(get_object_address(_, _, _, _, _));
pg_check_decl!(get_object_address_rv(_, _, _, _, _, _));
pg_check_decl!(pg_get_object_address(_));
pg_check_decl!(check_object_ownership(_, _, _, _, _));
pg_check_decl!(get_object_namespace(_));
pg_check_decl!(read_objtype_from_string(_));
pg_check_decl!(get_object_class_descr(_));
pg_check_decl!(get_object_oid_index(_));
pg_check_decl!(get_object_catcache_oid(_));
pg_check_decl!(get_object_catcache_name(_));
pg_check_decl!(get_object_attnum_oid(_));
pg_check_decl!(get_object_attnum_name(_));
pg_check_decl!(get_object_attnum_namespace(_));
pg_check_decl!(get_object_attnum_owner(_));
pg_check_decl!(get_object_attnum_acl(_));
pg_check_decl!(get_object_type(_, _));
pg_check_decl!(get_object_namensp_unique(_));
pg_check_decl!(is_objectclass_supported(_));
pg_check_decl!(get_catalog_object_by_oid(_, _, _));
pg_check_decl!(get_catalog_object_by_oid_extended(_, _, _, _));
pg_check_decl!(getObjectDescription(_, _));
pg_check_decl!(getObjectDescriptionOids(_, _));
pg_check_decl!(pg_describe_object(_));
pg_check_decl!(pg_identify_object(_));
pg_check_decl!(pg_identify_object_as_address(_));
pg_check_decl!(getObjectTypeDescription(_, _));
pg_check_decl!(getObjectIdentity(_, _));
pg_check_decl!(getObjectIdentityParts(_, _, _, _));
pg_check_decl!(strlist_to_textarray(_));
pg_check_decl!(get_relkind_objtype(_));
pg_check_decl!(pg_get_acl(_));

/*
 * ObjectProperty
 *
 * This array provides a common part of system object structure; to help
 * consolidate routines to handle various kind of object classes.
 */
#[repr(C)]
struct ObjectPropertyType {
    class_descr: *const c_char, /* string describing the catalog, for internal
                                 * error messages */
    class_oid: Oid,                      /* oid of catalog */
    oid_index_oid: Oid,                  /* oid of index on system oid column */
    oid_catcache_id: SysCacheIdentifier, /* id of catcache on system oid column	*/
    name_catcache_id: SysCacheIdentifier, /* id of catcache on
                                          * (name,namespace), or (name) if
                                          * the object does not live in a
                                          * namespace */
    attnum_oid: AttrNumber,       /* attribute number of oid column */
    attnum_name: AttrNumber,      /* attnum of name field */
    attnum_namespace: AttrNumber, /* attnum of namespace field */
    attnum_owner: AttrNumber,     /* attnum of owner field */
    attnum_acl: AttrNumber,       /* attnum of acl field */
    objtype: ObjectType,          /* OBJECT_* of this object type */
    is_nsp_name_unique: bool,     /* can the nsp/name combination (or name
                                   * alone, if there's no namespace) be
                                   * considered a unique identifier for an
                                   * object of this class? */
}

/* Layout of the C's typedef, from a C program built against the headers. */
const _: () = assert!(size_of::<ObjectPropertyType>() == 48);
const _: () = assert!(offset_of!(ObjectPropertyType, class_descr) == 0);
const _: () = assert!(offset_of!(ObjectPropertyType, class_oid) == 8);
const _: () = assert!(offset_of!(ObjectPropertyType, oid_index_oid) == 12);
const _: () = assert!(offset_of!(ObjectPropertyType, oid_catcache_id) == 16);
const _: () = assert!(offset_of!(ObjectPropertyType, name_catcache_id) == 20);
const _: () = assert!(offset_of!(ObjectPropertyType, attnum_oid) == 24);
const _: () = assert!(offset_of!(ObjectPropertyType, attnum_name) == 26);
const _: () = assert!(offset_of!(ObjectPropertyType, attnum_namespace) == 28);
const _: () = assert!(offset_of!(ObjectPropertyType, attnum_owner) == 30);
const _: () = assert!(offset_of!(ObjectPropertyType, attnum_acl) == 32);
const _: () = assert!(offset_of!(ObjectPropertyType, objtype) == 36);
const _: () = assert!(offset_of!(ObjectPropertyType, is_nsp_name_unique) == 40);

/*
 * The tables are static const in the C.  A Rust static must be Sync, which a
 * struct holding a raw pointer is not by default; every name points to a
 * string literal and nothing ever writes through it.
 */
unsafe impl Sync for ObjectPropertyType {}

static ObjectProperty: [ObjectPropertyType; 37] = [
    ObjectPropertyType {
        class_descr: c"access method".as_ptr(),
        class_oid: AccessMethodRelationId as Oid,
        oid_index_oid: AmOidIndexId as Oid,
        oid_catcache_id: AMOID,
        name_catcache_id: AMNAME,
        attnum_oid: Anum_pg_am_oid as AttrNumber,
        attnum_name: Anum_pg_am_amname as AttrNumber,
        attnum_namespace: InvalidAttrNumber as AttrNumber,
        attnum_owner: InvalidAttrNumber as AttrNumber,
        attnum_acl: InvalidAttrNumber as AttrNumber,
        objtype: OBJECT_ACCESS_METHOD,
        is_nsp_name_unique: true,
    },
    ObjectPropertyType {
        class_descr: c"access method operator".as_ptr(),
        class_oid: AccessMethodOperatorRelationId as Oid,
        oid_index_oid: AccessMethodOperatorOidIndexId as Oid,
        oid_catcache_id: SYSCACHEID_INVALID,
        name_catcache_id: SYSCACHEID_INVALID,
        attnum_oid: Anum_pg_amop_oid as AttrNumber,
        attnum_name: InvalidAttrNumber as AttrNumber,
        attnum_namespace: InvalidAttrNumber as AttrNumber,
        attnum_owner: InvalidAttrNumber as AttrNumber,
        attnum_acl: InvalidAttrNumber as AttrNumber,
        objtype: OBJECT_AMOP,
        is_nsp_name_unique: false,
    },
    ObjectPropertyType {
        class_descr: c"access method procedure".as_ptr(),
        class_oid: AccessMethodProcedureRelationId as Oid,
        oid_index_oid: AccessMethodProcedureOidIndexId as Oid,
        oid_catcache_id: SYSCACHEID_INVALID,
        name_catcache_id: SYSCACHEID_INVALID,
        attnum_oid: Anum_pg_amproc_oid as AttrNumber,
        attnum_name: InvalidAttrNumber as AttrNumber,
        attnum_namespace: InvalidAttrNumber as AttrNumber,
        attnum_owner: InvalidAttrNumber as AttrNumber,
        attnum_acl: InvalidAttrNumber as AttrNumber,
        objtype: OBJECT_AMPROC,
        is_nsp_name_unique: false,
    },
    ObjectPropertyType {
        class_descr: c"cast".as_ptr(),
        class_oid: CastRelationId as Oid,
        oid_index_oid: CastOidIndexId as Oid,
        oid_catcache_id: SYSCACHEID_INVALID,
        name_catcache_id: SYSCACHEID_INVALID,
        attnum_oid: Anum_pg_cast_oid as AttrNumber,
        attnum_name: InvalidAttrNumber as AttrNumber,
        attnum_namespace: InvalidAttrNumber as AttrNumber,
        attnum_owner: InvalidAttrNumber as AttrNumber,
        attnum_acl: InvalidAttrNumber as AttrNumber,
        objtype: OBJECT_CAST,
        is_nsp_name_unique: false,
    },
    ObjectPropertyType {
        class_descr: c"collation".as_ptr(),
        class_oid: CollationRelationId as Oid,
        oid_index_oid: CollationOidIndexId as Oid,
        oid_catcache_id: COLLOID,
        name_catcache_id: SYSCACHEID_INVALID, /* COLLNAMEENCNSP also takes encoding */
        attnum_oid: Anum_pg_collation_oid as AttrNumber,
        attnum_name: Anum_pg_collation_collname as AttrNumber,
        attnum_namespace: Anum_pg_collation_collnamespace as AttrNumber,
        attnum_owner: Anum_pg_collation_collowner as AttrNumber,
        attnum_acl: InvalidAttrNumber as AttrNumber,
        objtype: OBJECT_COLLATION,
        is_nsp_name_unique: true,
    },
    ObjectPropertyType {
        class_descr: c"constraint".as_ptr(),
        class_oid: ConstraintRelationId as Oid,
        oid_index_oid: ConstraintOidIndexId as Oid,
        oid_catcache_id: CONSTROID,
        name_catcache_id: SYSCACHEID_INVALID,
        attnum_oid: Anum_pg_constraint_oid as AttrNumber,
        attnum_name: Anum_pg_constraint_conname as AttrNumber,
        attnum_namespace: Anum_pg_constraint_connamespace as AttrNumber,
        attnum_owner: InvalidAttrNumber as AttrNumber,
        attnum_acl: InvalidAttrNumber as AttrNumber,
        objtype: -1i32 as ObjectType,
        is_nsp_name_unique: false,
    },
    ObjectPropertyType {
        class_descr: c"conversion".as_ptr(),
        class_oid: ConversionRelationId as Oid,
        oid_index_oid: ConversionOidIndexId as Oid,
        oid_catcache_id: CONVOID,
        name_catcache_id: CONNAMENSP,
        attnum_oid: Anum_pg_conversion_oid as AttrNumber,
        attnum_name: Anum_pg_conversion_conname as AttrNumber,
        attnum_namespace: Anum_pg_conversion_connamespace as AttrNumber,
        attnum_owner: Anum_pg_conversion_conowner as AttrNumber,
        attnum_acl: InvalidAttrNumber as AttrNumber,
        objtype: OBJECT_CONVERSION,
        is_nsp_name_unique: true,
    },
    ObjectPropertyType {
        class_descr: c"database".as_ptr(),
        class_oid: DatabaseRelationId as Oid,
        oid_index_oid: DatabaseOidIndexId as Oid,
        oid_catcache_id: DATABASEOID,
        name_catcache_id: SYSCACHEID_INVALID,
        attnum_oid: Anum_pg_database_oid as AttrNumber,
        attnum_name: Anum_pg_database_datname as AttrNumber,
        attnum_namespace: InvalidAttrNumber as AttrNumber,
        attnum_owner: Anum_pg_database_datdba as AttrNumber,
        attnum_acl: Anum_pg_database_datacl as AttrNumber,
        objtype: OBJECT_DATABASE,
        is_nsp_name_unique: true,
    },
    ObjectPropertyType {
        class_descr: c"default ACL".as_ptr(),
        class_oid: DefaultAclRelationId as Oid,
        oid_index_oid: DefaultAclOidIndexId as Oid,
        oid_catcache_id: SYSCACHEID_INVALID,
        name_catcache_id: SYSCACHEID_INVALID,
        attnum_oid: Anum_pg_default_acl_oid as AttrNumber,
        attnum_name: InvalidAttrNumber as AttrNumber,
        attnum_namespace: InvalidAttrNumber as AttrNumber,
        attnum_owner: InvalidAttrNumber as AttrNumber,
        attnum_acl: InvalidAttrNumber as AttrNumber,
        objtype: OBJECT_DEFACL,
        is_nsp_name_unique: false,
    },
    ObjectPropertyType {
        class_descr: c"extension".as_ptr(),
        class_oid: ExtensionRelationId as Oid,
        oid_index_oid: ExtensionOidIndexId as Oid,
        oid_catcache_id: SYSCACHEID_INVALID,
        name_catcache_id: SYSCACHEID_INVALID,
        attnum_oid: Anum_pg_extension_oid as AttrNumber,
        attnum_name: Anum_pg_extension_extname as AttrNumber,
        attnum_namespace: InvalidAttrNumber as AttrNumber, /* extension doesn't belong to extnamespace */
        attnum_owner: Anum_pg_extension_extowner as AttrNumber,
        attnum_acl: InvalidAttrNumber as AttrNumber,
        objtype: OBJECT_EXTENSION,
        is_nsp_name_unique: true,
    },
    ObjectPropertyType {
        class_descr: c"foreign-data wrapper".as_ptr(),
        class_oid: ForeignDataWrapperRelationId as Oid,
        oid_index_oid: ForeignDataWrapperOidIndexId as Oid,
        oid_catcache_id: FOREIGNDATAWRAPPEROID,
        name_catcache_id: FOREIGNDATAWRAPPERNAME,
        attnum_oid: Anum_pg_foreign_data_wrapper_oid as AttrNumber,
        attnum_name: Anum_pg_foreign_data_wrapper_fdwname as AttrNumber,
        attnum_namespace: InvalidAttrNumber as AttrNumber,
        attnum_owner: Anum_pg_foreign_data_wrapper_fdwowner as AttrNumber,
        attnum_acl: Anum_pg_foreign_data_wrapper_fdwacl as AttrNumber,
        objtype: OBJECT_FDW,
        is_nsp_name_unique: true,
    },
    ObjectPropertyType {
        class_descr: c"foreign server".as_ptr(),
        class_oid: ForeignServerRelationId as Oid,
        oid_index_oid: ForeignServerOidIndexId as Oid,
        oid_catcache_id: FOREIGNSERVEROID,
        name_catcache_id: FOREIGNSERVERNAME,
        attnum_oid: Anum_pg_foreign_server_oid as AttrNumber,
        attnum_name: Anum_pg_foreign_server_srvname as AttrNumber,
        attnum_namespace: InvalidAttrNumber as AttrNumber,
        attnum_owner: Anum_pg_foreign_server_srvowner as AttrNumber,
        attnum_acl: Anum_pg_foreign_server_srvacl as AttrNumber,
        objtype: OBJECT_FOREIGN_SERVER,
        is_nsp_name_unique: true,
    },
    ObjectPropertyType {
        class_descr: c"function".as_ptr(),
        class_oid: ProcedureRelationId as Oid,
        oid_index_oid: ProcedureOidIndexId as Oid,
        oid_catcache_id: PROCOID,
        name_catcache_id: SYSCACHEID_INVALID, /* PROCNAMEARGSNSP also takes argument types */
        attnum_oid: Anum_pg_proc_oid as AttrNumber,
        attnum_name: Anum_pg_proc_proname as AttrNumber,
        attnum_namespace: Anum_pg_proc_pronamespace as AttrNumber,
        attnum_owner: Anum_pg_proc_proowner as AttrNumber,
        attnum_acl: Anum_pg_proc_proacl as AttrNumber,
        objtype: OBJECT_FUNCTION,
        is_nsp_name_unique: false,
    },
    ObjectPropertyType {
        class_descr: c"language".as_ptr(),
        class_oid: LanguageRelationId as Oid,
        oid_index_oid: LanguageOidIndexId as Oid,
        oid_catcache_id: LANGOID,
        name_catcache_id: LANGNAME,
        attnum_oid: Anum_pg_language_oid as AttrNumber,
        attnum_name: Anum_pg_language_lanname as AttrNumber,
        attnum_namespace: InvalidAttrNumber as AttrNumber,
        attnum_owner: Anum_pg_language_lanowner as AttrNumber,
        attnum_acl: Anum_pg_language_lanacl as AttrNumber,
        objtype: OBJECT_LANGUAGE,
        is_nsp_name_unique: true,
    },
    ObjectPropertyType {
        class_descr: c"large object metadata".as_ptr(),
        class_oid: LargeObjectMetadataRelationId as Oid,
        oid_index_oid: LargeObjectMetadataOidIndexId as Oid,
        oid_catcache_id: SYSCACHEID_INVALID,
        name_catcache_id: SYSCACHEID_INVALID,
        attnum_oid: Anum_pg_largeobject_metadata_oid as AttrNumber,
        attnum_name: InvalidAttrNumber as AttrNumber,
        attnum_namespace: InvalidAttrNumber as AttrNumber,
        attnum_owner: Anum_pg_largeobject_metadata_lomowner as AttrNumber,
        attnum_acl: Anum_pg_largeobject_metadata_lomacl as AttrNumber,
        objtype: OBJECT_LARGEOBJECT,
        is_nsp_name_unique: false,
    },
    ObjectPropertyType {
        class_descr: c"operator class".as_ptr(),
        class_oid: OperatorClassRelationId as Oid,
        oid_index_oid: OpclassOidIndexId as Oid,
        oid_catcache_id: CLAOID,
        name_catcache_id: SYSCACHEID_INVALID, /* CLAAMNAMENSP also takes opcmethod */
        attnum_oid: Anum_pg_opclass_oid as AttrNumber,
        attnum_name: Anum_pg_opclass_opcname as AttrNumber,
        attnum_namespace: Anum_pg_opclass_opcnamespace as AttrNumber,
        attnum_owner: Anum_pg_opclass_opcowner as AttrNumber,
        attnum_acl: InvalidAttrNumber as AttrNumber,
        objtype: OBJECT_OPCLASS,
        is_nsp_name_unique: true,
    },
    ObjectPropertyType {
        class_descr: c"operator".as_ptr(),
        class_oid: OperatorRelationId as Oid,
        oid_index_oid: OperatorOidIndexId as Oid,
        oid_catcache_id: OPEROID,
        name_catcache_id: SYSCACHEID_INVALID, /* OPERNAMENSP also takes left and right type */
        attnum_oid: Anum_pg_operator_oid as AttrNumber,
        attnum_name: Anum_pg_operator_oprname as AttrNumber,
        attnum_namespace: Anum_pg_operator_oprnamespace as AttrNumber,
        attnum_owner: Anum_pg_operator_oprowner as AttrNumber,
        attnum_acl: InvalidAttrNumber as AttrNumber,
        objtype: OBJECT_OPERATOR,
        is_nsp_name_unique: false,
    },
    ObjectPropertyType {
        class_descr: c"operator family".as_ptr(),
        class_oid: OperatorFamilyRelationId as Oid,
        oid_index_oid: OpfamilyOidIndexId as Oid,
        oid_catcache_id: OPFAMILYOID,
        name_catcache_id: SYSCACHEID_INVALID, /* OPFAMILYAMNAMENSP also takes opfmethod */
        attnum_oid: Anum_pg_opfamily_oid as AttrNumber,
        attnum_name: Anum_pg_opfamily_opfname as AttrNumber,
        attnum_namespace: Anum_pg_opfamily_opfnamespace as AttrNumber,
        attnum_owner: Anum_pg_opfamily_opfowner as AttrNumber,
        attnum_acl: InvalidAttrNumber as AttrNumber,
        objtype: OBJECT_OPFAMILY,
        is_nsp_name_unique: true,
    },
    ObjectPropertyType {
        class_descr: c"role".as_ptr(),
        class_oid: AuthIdRelationId as Oid,
        oid_index_oid: AuthIdOidIndexId as Oid,
        oid_catcache_id: AUTHOID,
        name_catcache_id: AUTHNAME,
        attnum_oid: Anum_pg_authid_oid as AttrNumber,
        attnum_name: Anum_pg_authid_rolname as AttrNumber,
        attnum_namespace: InvalidAttrNumber as AttrNumber,
        attnum_owner: InvalidAttrNumber as AttrNumber,
        attnum_acl: InvalidAttrNumber as AttrNumber,
        objtype: OBJECT_ROLE,
        is_nsp_name_unique: true,
    },
    ObjectPropertyType {
        class_descr: c"role membership".as_ptr(),
        class_oid: AuthMemRelationId as Oid,
        oid_index_oid: AuthMemOidIndexId as Oid,
        oid_catcache_id: SYSCACHEID_INVALID,
        name_catcache_id: SYSCACHEID_INVALID,
        attnum_oid: Anum_pg_auth_members_oid as AttrNumber,
        attnum_name: InvalidAttrNumber as AttrNumber,
        attnum_namespace: InvalidAttrNumber as AttrNumber,
        attnum_owner: Anum_pg_auth_members_grantor as AttrNumber,
        attnum_acl: InvalidAttrNumber as AttrNumber,
        objtype: -1i32 as ObjectType,
        is_nsp_name_unique: true,
    },
    ObjectPropertyType {
        class_descr: c"rule".as_ptr(),
        class_oid: RewriteRelationId as Oid,
        oid_index_oid: RewriteOidIndexId as Oid,
        oid_catcache_id: SYSCACHEID_INVALID,
        name_catcache_id: SYSCACHEID_INVALID,
        attnum_oid: Anum_pg_rewrite_oid as AttrNumber,
        attnum_name: Anum_pg_rewrite_rulename as AttrNumber,
        attnum_namespace: InvalidAttrNumber as AttrNumber,
        attnum_owner: InvalidAttrNumber as AttrNumber,
        attnum_acl: InvalidAttrNumber as AttrNumber,
        objtype: OBJECT_RULE,
        is_nsp_name_unique: false,
    },
    ObjectPropertyType {
        class_descr: c"schema".as_ptr(),
        class_oid: NamespaceRelationId as Oid,
        oid_index_oid: NamespaceOidIndexId as Oid,
        oid_catcache_id: NAMESPACEOID,
        name_catcache_id: NAMESPACENAME,
        attnum_oid: Anum_pg_namespace_oid as AttrNumber,
        attnum_name: Anum_pg_namespace_nspname as AttrNumber,
        attnum_namespace: InvalidAttrNumber as AttrNumber,
        attnum_owner: Anum_pg_namespace_nspowner as AttrNumber,
        attnum_acl: Anum_pg_namespace_nspacl as AttrNumber,
        objtype: OBJECT_SCHEMA,
        is_nsp_name_unique: true,
    },
    ObjectPropertyType {
        class_descr: c"relation".as_ptr(),
        class_oid: RelationRelationId as Oid,
        oid_index_oid: ClassOidIndexId as Oid,
        oid_catcache_id: RELOID,
        name_catcache_id: RELNAMENSP,
        attnum_oid: Anum_pg_class_oid as AttrNumber,
        attnum_name: Anum_pg_class_relname as AttrNumber,
        attnum_namespace: Anum_pg_class_relnamespace as AttrNumber,
        attnum_owner: Anum_pg_class_relowner as AttrNumber,
        attnum_acl: Anum_pg_class_relacl as AttrNumber,
        objtype: OBJECT_TABLE,
        is_nsp_name_unique: true,
    },
    ObjectPropertyType {
        class_descr: c"tablespace".as_ptr(),
        class_oid: TableSpaceRelationId as Oid,
        oid_index_oid: TablespaceOidIndexId as Oid,
        oid_catcache_id: TABLESPACEOID,
        name_catcache_id: SYSCACHEID_INVALID,
        attnum_oid: Anum_pg_tablespace_oid as AttrNumber,
        attnum_name: Anum_pg_tablespace_spcname as AttrNumber,
        attnum_namespace: InvalidAttrNumber as AttrNumber,
        attnum_owner: Anum_pg_tablespace_spcowner as AttrNumber,
        attnum_acl: Anum_pg_tablespace_spcacl as AttrNumber,
        objtype: OBJECT_TABLESPACE,
        is_nsp_name_unique: true,
    },
    ObjectPropertyType {
        class_descr: c"transform".as_ptr(),
        class_oid: TransformRelationId as Oid,
        oid_index_oid: TransformOidIndexId as Oid,
        oid_catcache_id: TRFOID,
        name_catcache_id: SYSCACHEID_INVALID,
        attnum_oid: Anum_pg_transform_oid as AttrNumber,
        attnum_name: InvalidAttrNumber as AttrNumber,
        attnum_namespace: InvalidAttrNumber as AttrNumber,
        attnum_owner: InvalidAttrNumber as AttrNumber,
        attnum_acl: InvalidAttrNumber as AttrNumber,
        objtype: OBJECT_TRANSFORM,
        is_nsp_name_unique: false,
    },
    ObjectPropertyType {
        class_descr: c"trigger".as_ptr(),
        class_oid: TriggerRelationId as Oid,
        oid_index_oid: TriggerOidIndexId as Oid,
        oid_catcache_id: SYSCACHEID_INVALID,
        name_catcache_id: SYSCACHEID_INVALID,
        attnum_oid: Anum_pg_trigger_oid as AttrNumber,
        attnum_name: Anum_pg_trigger_tgname as AttrNumber,
        attnum_namespace: InvalidAttrNumber as AttrNumber,
        attnum_owner: InvalidAttrNumber as AttrNumber,
        attnum_acl: InvalidAttrNumber as AttrNumber,
        objtype: OBJECT_TRIGGER,
        is_nsp_name_unique: false,
    },
    ObjectPropertyType {
        class_descr: c"policy".as_ptr(),
        class_oid: PolicyRelationId as Oid,
        oid_index_oid: PolicyOidIndexId as Oid,
        oid_catcache_id: SYSCACHEID_INVALID,
        name_catcache_id: SYSCACHEID_INVALID,
        attnum_oid: Anum_pg_policy_oid as AttrNumber,
        attnum_name: Anum_pg_policy_polname as AttrNumber,
        attnum_namespace: InvalidAttrNumber as AttrNumber,
        attnum_owner: InvalidAttrNumber as AttrNumber,
        attnum_acl: InvalidAttrNumber as AttrNumber,
        objtype: OBJECT_POLICY,
        is_nsp_name_unique: false,
    },
    ObjectPropertyType {
        class_descr: c"event trigger".as_ptr(),
        class_oid: EventTriggerRelationId as Oid,
        oid_index_oid: EventTriggerOidIndexId as Oid,
        oid_catcache_id: EVENTTRIGGEROID,
        name_catcache_id: EVENTTRIGGERNAME,
        attnum_oid: Anum_pg_event_trigger_oid as AttrNumber,
        attnum_name: Anum_pg_event_trigger_evtname as AttrNumber,
        attnum_namespace: InvalidAttrNumber as AttrNumber,
        attnum_owner: Anum_pg_event_trigger_evtowner as AttrNumber,
        attnum_acl: InvalidAttrNumber as AttrNumber,
        objtype: OBJECT_EVENT_TRIGGER,
        is_nsp_name_unique: true,
    },
    ObjectPropertyType {
        class_descr: c"text search configuration".as_ptr(),
        class_oid: TSConfigRelationId as Oid,
        oid_index_oid: TSConfigOidIndexId as Oid,
        oid_catcache_id: TSCONFIGOID,
        name_catcache_id: TSCONFIGNAMENSP,
        attnum_oid: Anum_pg_ts_config_oid as AttrNumber,
        attnum_name: Anum_pg_ts_config_cfgname as AttrNumber,
        attnum_namespace: Anum_pg_ts_config_cfgnamespace as AttrNumber,
        attnum_owner: Anum_pg_ts_config_cfgowner as AttrNumber,
        attnum_acl: InvalidAttrNumber as AttrNumber,
        objtype: OBJECT_TSCONFIGURATION,
        is_nsp_name_unique: true,
    },
    ObjectPropertyType {
        class_descr: c"text search dictionary".as_ptr(),
        class_oid: TSDictionaryRelationId as Oid,
        oid_index_oid: TSDictionaryOidIndexId as Oid,
        oid_catcache_id: TSDICTOID,
        name_catcache_id: TSDICTNAMENSP,
        attnum_oid: Anum_pg_ts_dict_oid as AttrNumber,
        attnum_name: Anum_pg_ts_dict_dictname as AttrNumber,
        attnum_namespace: Anum_pg_ts_dict_dictnamespace as AttrNumber,
        attnum_owner: Anum_pg_ts_dict_dictowner as AttrNumber,
        attnum_acl: InvalidAttrNumber as AttrNumber,
        objtype: OBJECT_TSDICTIONARY,
        is_nsp_name_unique: true,
    },
    ObjectPropertyType {
        class_descr: c"text search parser".as_ptr(),
        class_oid: TSParserRelationId as Oid,
        oid_index_oid: TSParserOidIndexId as Oid,
        oid_catcache_id: TSPARSEROID,
        name_catcache_id: TSPARSERNAMENSP,
        attnum_oid: Anum_pg_ts_parser_oid as AttrNumber,
        attnum_name: Anum_pg_ts_parser_prsname as AttrNumber,
        attnum_namespace: Anum_pg_ts_parser_prsnamespace as AttrNumber,
        attnum_owner: InvalidAttrNumber as AttrNumber,
        attnum_acl: InvalidAttrNumber as AttrNumber,
        objtype: OBJECT_TSPARSER,
        is_nsp_name_unique: true,
    },
    ObjectPropertyType {
        class_descr: c"text search template".as_ptr(),
        class_oid: TSTemplateRelationId as Oid,
        oid_index_oid: TSTemplateOidIndexId as Oid,
        oid_catcache_id: TSTEMPLATEOID,
        name_catcache_id: TSTEMPLATENAMENSP,
        attnum_oid: Anum_pg_ts_template_oid as AttrNumber,
        attnum_name: Anum_pg_ts_template_tmplname as AttrNumber,
        attnum_namespace: Anum_pg_ts_template_tmplnamespace as AttrNumber,
        attnum_owner: InvalidAttrNumber as AttrNumber,
        attnum_acl: InvalidAttrNumber as AttrNumber,
        objtype: OBJECT_TSTEMPLATE,
        is_nsp_name_unique: true,
    },
    ObjectPropertyType {
        class_descr: c"type".as_ptr(),
        class_oid: TypeRelationId as Oid,
        oid_index_oid: TypeOidIndexId as Oid,
        oid_catcache_id: TYPEOID,
        name_catcache_id: TYPENAMENSP,
        attnum_oid: Anum_pg_type_oid as AttrNumber,
        attnum_name: Anum_pg_type_typname as AttrNumber,
        attnum_namespace: Anum_pg_type_typnamespace as AttrNumber,
        attnum_owner: Anum_pg_type_typowner as AttrNumber,
        attnum_acl: Anum_pg_type_typacl as AttrNumber,
        objtype: OBJECT_TYPE,
        is_nsp_name_unique: true,
    },
    ObjectPropertyType {
        class_descr: c"publication".as_ptr(),
        class_oid: PublicationRelationId as Oid,
        oid_index_oid: PublicationObjectIndexId as Oid,
        oid_catcache_id: PUBLICATIONOID,
        name_catcache_id: PUBLICATIONNAME,
        attnum_oid: Anum_pg_publication_oid as AttrNumber,
        attnum_name: Anum_pg_publication_pubname as AttrNumber,
        attnum_namespace: InvalidAttrNumber as AttrNumber,
        attnum_owner: Anum_pg_publication_pubowner as AttrNumber,
        attnum_acl: InvalidAttrNumber as AttrNumber,
        objtype: OBJECT_PUBLICATION,
        is_nsp_name_unique: true,
    },
    ObjectPropertyType {
        class_descr: c"subscription".as_ptr(),
        class_oid: SubscriptionRelationId as Oid,
        oid_index_oid: SubscriptionObjectIndexId as Oid,
        oid_catcache_id: SUBSCRIPTIONOID,
        name_catcache_id: SUBSCRIPTIONNAME,
        attnum_oid: Anum_pg_subscription_oid as AttrNumber,
        attnum_name: Anum_pg_subscription_subname as AttrNumber,
        attnum_namespace: InvalidAttrNumber as AttrNumber,
        attnum_owner: Anum_pg_subscription_subowner as AttrNumber,
        attnum_acl: InvalidAttrNumber as AttrNumber,
        objtype: OBJECT_SUBSCRIPTION,
        is_nsp_name_unique: true,
    },
    ObjectPropertyType {
        class_descr: c"extended statistics".as_ptr(),
        class_oid: StatisticExtRelationId as Oid,
        oid_index_oid: StatisticExtOidIndexId as Oid,
        oid_catcache_id: STATEXTOID,
        name_catcache_id: STATEXTNAMENSP,
        attnum_oid: Anum_pg_statistic_ext_oid as AttrNumber,
        attnum_name: Anum_pg_statistic_ext_stxname as AttrNumber,
        attnum_namespace: Anum_pg_statistic_ext_stxnamespace as AttrNumber,
        attnum_owner: Anum_pg_statistic_ext_stxowner as AttrNumber,
        attnum_acl: InvalidAttrNumber as AttrNumber, /* no ACL (same as relation) */
        objtype: OBJECT_STATISTIC_EXT,
        is_nsp_name_unique: true,
    },
    ObjectPropertyType {
        class_descr: c"user mapping".as_ptr(),
        class_oid: UserMappingRelationId as Oid,
        oid_index_oid: UserMappingOidIndexId as Oid,
        oid_catcache_id: USERMAPPINGOID,
        name_catcache_id: SYSCACHEID_INVALID,
        attnum_oid: Anum_pg_user_mapping_oid as AttrNumber,
        attnum_name: InvalidAttrNumber as AttrNumber,
        attnum_namespace: InvalidAttrNumber as AttrNumber,
        attnum_owner: InvalidAttrNumber as AttrNumber,
        attnum_acl: InvalidAttrNumber as AttrNumber,
        objtype: OBJECT_USER_MAPPING,
        is_nsp_name_unique: false,
    },
];

/*
 * This struct maps the string object types as returned by
 * getObjectTypeDescription into ObjectType enum values.  Note that some enum
 * values can be obtained by different names, and that some string object types
 * do not have corresponding values in the output enum.  The user of this map
 * must be careful to test for invalid values being returned.
 *
 * To ease maintenance, this follows the order of getObjectTypeDescription.
 */
#[repr(C)]
#[allow(non_camel_case_types)] /* the C's name */
struct object_type_map {
    tm_name: *const c_char,
    tm_type: ObjectType,
}

/* Layout of the C's struct, from a C program built against the headers. */
const _: () = assert!(size_of::<object_type_map>() == 16);
const _: () = assert!(offset_of!(object_type_map, tm_name) == 0);
const _: () = assert!(offset_of!(object_type_map, tm_type) == 8);

/* As for ObjectPropertyType: every name is a string literal. */
unsafe impl Sync for object_type_map {}

static ObjectTypeMap: [object_type_map; 60] = [
    object_type_map {
        tm_name: c"table".as_ptr(),
        tm_type: OBJECT_TABLE,
    },
    object_type_map {
        tm_name: c"index".as_ptr(),
        tm_type: OBJECT_INDEX,
    },
    object_type_map {
        tm_name: c"sequence".as_ptr(),
        tm_type: OBJECT_SEQUENCE,
    },
    object_type_map {
        tm_name: c"toast table".as_ptr(),
        tm_type: -1i32 as ObjectType,
    }, /* unmapped */
    object_type_map {
        tm_name: c"view".as_ptr(),
        tm_type: OBJECT_VIEW,
    },
    object_type_map {
        tm_name: c"materialized view".as_ptr(),
        tm_type: OBJECT_MATVIEW,
    },
    object_type_map {
        tm_name: c"composite type".as_ptr(),
        tm_type: -1i32 as ObjectType,
    }, /* unmapped */
    object_type_map {
        tm_name: c"foreign table".as_ptr(),
        tm_type: OBJECT_FOREIGN_TABLE,
    },
    object_type_map {
        tm_name: c"table column".as_ptr(),
        tm_type: OBJECT_COLUMN,
    },
    object_type_map {
        tm_name: c"index column".as_ptr(),
        tm_type: -1i32 as ObjectType,
    }, /* unmapped */
    object_type_map {
        tm_name: c"sequence column".as_ptr(),
        tm_type: -1i32 as ObjectType,
    }, /* unmapped */
    object_type_map {
        tm_name: c"toast table column".as_ptr(),
        tm_type: -1i32 as ObjectType,
    }, /* unmapped */
    object_type_map {
        tm_name: c"view column".as_ptr(),
        tm_type: -1i32 as ObjectType,
    }, /* unmapped */
    object_type_map {
        tm_name: c"materialized view column".as_ptr(),
        tm_type: -1i32 as ObjectType,
    }, /* unmapped */
    object_type_map {
        tm_name: c"composite type column".as_ptr(),
        tm_type: -1i32 as ObjectType,
    }, /* unmapped */
    object_type_map {
        tm_name: c"foreign table column".as_ptr(),
        tm_type: OBJECT_COLUMN,
    },
    object_type_map {
        tm_name: c"aggregate".as_ptr(),
        tm_type: OBJECT_AGGREGATE,
    },
    object_type_map {
        tm_name: c"function".as_ptr(),
        tm_type: OBJECT_FUNCTION,
    },
    object_type_map {
        tm_name: c"procedure".as_ptr(),
        tm_type: OBJECT_PROCEDURE,
    },
    object_type_map {
        tm_name: c"type".as_ptr(),
        tm_type: OBJECT_TYPE,
    },
    object_type_map {
        tm_name: c"cast".as_ptr(),
        tm_type: OBJECT_CAST,
    },
    object_type_map {
        tm_name: c"collation".as_ptr(),
        tm_type: OBJECT_COLLATION,
    },
    object_type_map {
        tm_name: c"table constraint".as_ptr(),
        tm_type: OBJECT_TABCONSTRAINT,
    },
    object_type_map {
        tm_name: c"domain constraint".as_ptr(),
        tm_type: OBJECT_DOMCONSTRAINT,
    },
    object_type_map {
        tm_name: c"conversion".as_ptr(),
        tm_type: OBJECT_CONVERSION,
    },
    object_type_map {
        tm_name: c"default value".as_ptr(),
        tm_type: OBJECT_DEFAULT,
    },
    object_type_map {
        tm_name: c"language".as_ptr(),
        tm_type: OBJECT_LANGUAGE,
    },
    object_type_map {
        tm_name: c"large object".as_ptr(),
        tm_type: OBJECT_LARGEOBJECT,
    },
    object_type_map {
        tm_name: c"operator".as_ptr(),
        tm_type: OBJECT_OPERATOR,
    },
    object_type_map {
        tm_name: c"operator class".as_ptr(),
        tm_type: OBJECT_OPCLASS,
    },
    object_type_map {
        tm_name: c"operator family".as_ptr(),
        tm_type: OBJECT_OPFAMILY,
    },
    object_type_map {
        tm_name: c"access method".as_ptr(),
        tm_type: OBJECT_ACCESS_METHOD,
    },
    object_type_map {
        tm_name: c"operator of access method".as_ptr(),
        tm_type: OBJECT_AMOP,
    },
    object_type_map {
        tm_name: c"function of access method".as_ptr(),
        tm_type: OBJECT_AMPROC,
    },
    object_type_map {
        tm_name: c"rule".as_ptr(),
        tm_type: OBJECT_RULE,
    },
    object_type_map {
        tm_name: c"trigger".as_ptr(),
        tm_type: OBJECT_TRIGGER,
    },
    object_type_map {
        tm_name: c"schema".as_ptr(),
        tm_type: OBJECT_SCHEMA,
    },
    object_type_map {
        tm_name: c"text search parser".as_ptr(),
        tm_type: OBJECT_TSPARSER,
    },
    object_type_map {
        tm_name: c"text search dictionary".as_ptr(),
        tm_type: OBJECT_TSDICTIONARY,
    },
    object_type_map {
        tm_name: c"text search template".as_ptr(),
        tm_type: OBJECT_TSTEMPLATE,
    },
    object_type_map {
        tm_name: c"text search configuration".as_ptr(),
        tm_type: OBJECT_TSCONFIGURATION,
    },
    object_type_map {
        tm_name: c"role".as_ptr(),
        tm_type: OBJECT_ROLE,
    },
    object_type_map {
        tm_name: c"role membership".as_ptr(),
        tm_type: -1i32 as ObjectType,
    }, /* unmapped */
    object_type_map {
        tm_name: c"database".as_ptr(),
        tm_type: OBJECT_DATABASE,
    },
    object_type_map {
        tm_name: c"tablespace".as_ptr(),
        tm_type: OBJECT_TABLESPACE,
    },
    object_type_map {
        tm_name: c"foreign-data wrapper".as_ptr(),
        tm_type: OBJECT_FDW,
    },
    object_type_map {
        tm_name: c"server".as_ptr(),
        tm_type: OBJECT_FOREIGN_SERVER,
    },
    object_type_map {
        tm_name: c"user mapping".as_ptr(),
        tm_type: OBJECT_USER_MAPPING,
    },
    object_type_map {
        tm_name: c"default acl".as_ptr(),
        tm_type: OBJECT_DEFACL,
    },
    object_type_map {
        tm_name: c"extension".as_ptr(),
        tm_type: OBJECT_EXTENSION,
    },
    object_type_map {
        tm_name: c"event trigger".as_ptr(),
        tm_type: OBJECT_EVENT_TRIGGER,
    },
    object_type_map {
        tm_name: c"parameter ACL".as_ptr(),
        tm_type: OBJECT_PARAMETER_ACL,
    },
    object_type_map {
        tm_name: c"policy".as_ptr(),
        tm_type: OBJECT_POLICY,
    },
    object_type_map {
        tm_name: c"publication".as_ptr(),
        tm_type: OBJECT_PUBLICATION,
    },
    object_type_map {
        tm_name: c"publication namespace".as_ptr(),
        tm_type: OBJECT_PUBLICATION_NAMESPACE,
    },
    object_type_map {
        tm_name: c"publication relation".as_ptr(),
        tm_type: OBJECT_PUBLICATION_REL,
    },
    object_type_map {
        tm_name: c"publication excluded relation".as_ptr(),
        tm_type: OBJECT_PUBLICATION_EXCLUDED_REL,
    },
    object_type_map {
        tm_name: c"subscription".as_ptr(),
        tm_type: OBJECT_SUBSCRIPTION,
    },
    object_type_map {
        tm_name: c"transform".as_ptr(),
        tm_type: OBJECT_TRANSFORM,
    },
    object_type_map {
        tm_name: c"statistics object".as_ptr(),
        tm_type: OBJECT_STATISTIC_EXT,
    },
];

#[unsafe(no_mangle)]
pub static InvalidObjectAddress: ObjectAddress = ObjectAddress {
    classId: InvalidOid,
    objectId: InvalidOid,
    objectSubId: 0,
};

/*
 * Translate an object name and arguments (as passed by the parser) to an
 * ObjectAddress.
 *
 * The returned object will be locked using the specified lockmode.  If a
 * sub-object is looked up, the parent object will be locked instead.
 *
 * If the object is a relation or a child object of a relation (e.g. an
 * attribute or constraint), the relation is also opened and *relp receives
 * the open relcache entry pointer; otherwise, *relp is set to NULL.
 * (relp can be NULL if the caller never passes a relation-related object.)  This
 * is a bit grotty but it makes life simpler, since the caller will
 * typically need the relcache entry too.  Caller must close the relcache
 * entry when done with it.  The relation is locked with the specified lockmode
 * if the target object is the relation itself or an attribute, but for other
 * child objects, only AccessShareLock is acquired on the relation.
 *
 * If the object is not found, an error is thrown, unless missing_ok is
 * true.  In this case, no lock is acquired, relp is set to NULL, and the
 * returned address has objectId set to InvalidOid.
 *
 * We don't currently provide a function to release the locks acquired here;
 * typically, the lock must be held until commit to guard against a concurrent
 * drop operation.
 *
 * Note: If the object is not found, we don't give any indication of the
 * reason.  (It might have been a missing schema if the name was qualified, or
 * a nonexistent type name in case of a cast, function or operator; etc).
 * Currently there is only one caller that might be interested in such info, so
 * we don't spend much effort here.  If more callers start to care, it might be
 * better to add some support for that in this function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_object_address(
    objtype: ObjectType,
    object: *mut Node,
    relp: *mut Relation,
    lockmode: LOCKMODE,
    missing_ok: bool,
) -> ObjectAddress {
    pg_func!(get_object_address);
    let mut address: ObjectAddress = ObjectAddress {
        classId: InvalidOid,
        objectId: InvalidOid,
        objectSubId: 0,
    };
    let mut old_address: ObjectAddress = ObjectAddress {
        classId: InvalidOid,
        objectId: InvalidOid,
        objectSubId: 0,
    };
    let mut relation: Relation = null_mut();
    let mut inval_count: uint64;

    /* Some kind of lock must be taken. */
    Assert!(lockmode != NoLock as LOCKMODE);

    loop {
        /*
         * Remember this value, so that, after looking up the object name and
         * locking it, we can check whether any invalidation messages have
         * been processed that might require a do-over.
         */
        inval_count = SharedInvalidMessageCounter;

        /* Look up object address. */
        match objtype {
            OBJECT_INDEX | OBJECT_SEQUENCE | OBJECT_TABLE | OBJECT_VIEW | OBJECT_MATVIEW
            | OBJECT_FOREIGN_TABLE => {
                address = get_relation_by_qualified_name(
                    objtype,
                    castNode::<List, Node>(T_List, object),
                    &raw mut relation,
                    lockmode,
                    missing_ok,
                );
            }
            OBJECT_ATTRIBUTE | OBJECT_COLUMN => {
                address = get_object_address_attribute(
                    objtype,
                    castNode::<List, Node>(T_List, object),
                    &raw mut relation,
                    lockmode,
                    missing_ok,
                );
            }
            OBJECT_DEFAULT => {
                address = get_object_address_attrdef(
                    objtype,
                    castNode::<List, Node>(T_List, object),
                    &raw mut relation,
                    lockmode,
                    missing_ok,
                );
            }
            OBJECT_RULE | OBJECT_TRIGGER | OBJECT_TABCONSTRAINT | OBJECT_POLICY => {
                address = get_object_address_relobject(
                    objtype,
                    castNode::<List, Node>(T_List, object),
                    &raw mut relation,
                    missing_ok,
                );
            }
            OBJECT_DOMCONSTRAINT => {
                let objlist: *mut List;
                let domaddr: ObjectAddress;
                let constrname: *mut c_char;

                objlist = castNode::<List, Node>(T_List, object);
                domaddr = get_object_address_type(
                    OBJECT_DOMAIN,
                    linitial_node::<TypeName>(T_TypeName, objlist),
                    missing_ok,
                );
                constrname = strVal(*lsecond(objlist));

                address.classId = ConstraintRelationId as Oid;
                address.objectId =
                    get_domain_constraint_oid(domaddr.objectId, constrname, missing_ok);
                address.objectSubId = 0;
            }
            OBJECT_DATABASE
            | OBJECT_EXTENSION
            | OBJECT_TABLESPACE
            | OBJECT_ROLE
            | OBJECT_SCHEMA
            | OBJECT_LANGUAGE
            | OBJECT_FDW
            | OBJECT_FOREIGN_SERVER
            | OBJECT_EVENT_TRIGGER
            | OBJECT_PARAMETER_ACL
            | OBJECT_ACCESS_METHOD
            | OBJECT_PUBLICATION
            | OBJECT_SUBSCRIPTION => {
                address = get_object_address_unqualified(
                    objtype,
                    castNode::<String, Node>(T_String, object),
                    missing_ok,
                );
            }
            OBJECT_TYPE | OBJECT_DOMAIN => {
                address = get_object_address_type(
                    objtype,
                    castNode::<TypeName, Node>(T_TypeName, object),
                    missing_ok,
                );
            }
            OBJECT_AGGREGATE | OBJECT_FUNCTION | OBJECT_PROCEDURE | OBJECT_ROUTINE => {
                address.classId = ProcedureRelationId as Oid;
                address.objectId = LookupFuncWithArgs(
                    objtype,
                    castNode::<ObjectWithArgs, Node>(T_ObjectWithArgs, object),
                    missing_ok,
                );
                address.objectSubId = 0;
            }
            OBJECT_OPERATOR => {
                address.classId = OperatorRelationId as Oid;
                address.objectId = LookupOperWithArgs(
                    castNode::<ObjectWithArgs, Node>(T_ObjectWithArgs, object),
                    missing_ok,
                );
                address.objectSubId = 0;
            }
            OBJECT_COLLATION => {
                address.classId = CollationRelationId as Oid;
                address.objectId =
                    get_collation_oid(castNode::<List, Node>(T_List, object), missing_ok);
                address.objectSubId = 0;
            }
            OBJECT_CONVERSION => {
                address.classId = ConversionRelationId as Oid;
                address.objectId =
                    get_conversion_oid(castNode::<List, Node>(T_List, object), missing_ok);
                address.objectSubId = 0;
            }
            OBJECT_OPCLASS | OBJECT_OPFAMILY => {
                address = get_object_address_opcf(
                    objtype,
                    castNode::<List, Node>(T_List, object),
                    missing_ok,
                );
            }
            OBJECT_AMOP | OBJECT_AMPROC => {
                address = get_object_address_opf_member(
                    objtype,
                    castNode::<List, Node>(T_List, object),
                    missing_ok,
                );
            }
            OBJECT_LARGEOBJECT => {
                address.classId = LargeObjectRelationId as Oid;
                address.objectId = oidparse(object);
                address.objectSubId = 0;
                if !LargeObjectExists(address.objectId) {
                    if !missing_ok {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_UNDEFINED_OBJECT),
                            errmsg!("large object %u does not exist", address.objectId)
                        );
                    }
                }
            }
            OBJECT_CAST => {
                let sourcetype: *mut TypeName =
                    linitial_node::<TypeName>(T_TypeName, castNode::<List, Node>(T_List, object));
                let targettype: *mut TypeName =
                    lsecond_node::<TypeName>(T_TypeName, castNode::<List, Node>(T_List, object));
                let sourcetypeid: Oid;
                let targettypeid: Oid;

                sourcetypeid = LookupTypeNameOid(null_mut(), sourcetype, missing_ok);
                targettypeid = LookupTypeNameOid(null_mut(), targettype, missing_ok);
                address.classId = CastRelationId as Oid;
                address.objectId = get_cast_oid(sourcetypeid, targettypeid, missing_ok);
                address.objectSubId = 0;
            }
            OBJECT_TRANSFORM => {
                let typename: *mut TypeName =
                    linitial_node::<TypeName>(T_TypeName, castNode::<List, Node>(T_List, object));
                let langname: *mut c_char =
                    strVal(*lsecond(castNode::<List, Node>(T_List, object)));
                let type_id: Oid = LookupTypeNameOid(null_mut(), typename, missing_ok);
                let lang_id: Oid = get_language_oid(langname, missing_ok);

                address.classId = TransformRelationId as Oid;
                address.objectId = get_transform_oid(type_id, lang_id, missing_ok);
                address.objectSubId = 0;
            }
            OBJECT_TSPARSER => {
                address.classId = TSParserRelationId as Oid;
                address.objectId =
                    get_ts_parser_oid(castNode::<List, Node>(T_List, object), missing_ok);
                address.objectSubId = 0;
            }
            OBJECT_TSDICTIONARY => {
                address.classId = TSDictionaryRelationId as Oid;
                address.objectId =
                    get_ts_dict_oid(castNode::<List, Node>(T_List, object), missing_ok);
                address.objectSubId = 0;
            }
            OBJECT_TSTEMPLATE => {
                address.classId = TSTemplateRelationId as Oid;
                address.objectId =
                    get_ts_template_oid(castNode::<List, Node>(T_List, object), missing_ok);
                address.objectSubId = 0;
            }
            OBJECT_TSCONFIGURATION => {
                address.classId = TSConfigRelationId as Oid;
                address.objectId =
                    get_ts_config_oid(castNode::<List, Node>(T_List, object), missing_ok);
                address.objectSubId = 0;
            }
            OBJECT_USER_MAPPING => {
                address = get_object_address_usermapping(
                    castNode::<List, Node>(T_List, object),
                    missing_ok,
                );
            }
            OBJECT_PUBLICATION_NAMESPACE => {
                address = get_object_address_publication_schema(
                    castNode::<List, Node>(T_List, object),
                    missing_ok,
                );
            }
            OBJECT_PUBLICATION_EXCLUDED_REL | OBJECT_PUBLICATION_REL => {
                address = get_object_address_publication_rel(
                    objtype,
                    castNode::<List, Node>(T_List, object),
                    &raw mut relation,
                    missing_ok,
                );
            }
            OBJECT_DEFACL => {
                address =
                    get_object_address_defacl(castNode::<List, Node>(T_List, object), missing_ok);
            }
            OBJECT_STATISTIC_EXT => {
                address.classId = StatisticExtRelationId as Oid;
                address.objectId =
                    get_statistics_object_oid(castNode::<List, Node>(T_List, object), missing_ok);
                address.objectSubId = 0;
            }
            /* no default, to let compiler warn about missing case */
            _ => {}
        }

        if address.classId == 0 {
            elog!(ERROR, "unrecognized object type: %d", objtype as c_int);
        }

        /*
         * If we could not find the supplied object, return without locking.
         */
        if !OidIsValid(address.objectId) {
            Assert!(missing_ok);
            return address;
        }

        /*
         * If we're retrying, see if we got the same answer as last time.  If
         * so, we're done; if not, we locked the wrong thing, so give up our
         * lock.
         */
        if OidIsValid(old_address.classId) {
            if old_address.classId == address.classId
                && old_address.objectId == address.objectId
                && old_address.objectSubId == address.objectSubId
            {
                break;
            }
            if old_address.classId != RelationRelationId as Oid {
                if IsSharedRelation(old_address.classId) {
                    UnlockSharedObject(old_address.classId, old_address.objectId, 0, lockmode);
                } else {
                    UnlockDatabaseObject(old_address.classId, old_address.objectId, 0, lockmode);
                }
            }
        }

        /*
         * If we're dealing with a relation or attribute, then the relation is
         * already locked.  Otherwise, we lock it now.
         */
        if address.classId != RelationRelationId as Oid {
            if IsSharedRelation(address.classId) {
                LockSharedObject(address.classId, address.objectId, 0, lockmode);
            } else {
                LockDatabaseObject(address.classId, address.objectId, 0, lockmode);
            }
        }

        /*
         * At this point, we've resolved the name to an OID and locked the
         * corresponding database object.  However, it's possible that by the
         * time we acquire the lock on the object, concurrent DDL has modified
         * the database in such a way that the name we originally looked up no
         * longer resolves to that OID.
         *
         * We can be certain that this isn't an issue if (a) no shared
         * invalidation messages have been processed or (b) we've locked a
         * relation somewhere along the line.  All the relation name lookups
         * in this module ultimately use RangeVarGetRelid() to acquire a
         * relation lock, and that function protects against the same kinds of
         * races we're worried about here.  Even when operating on a
         * constraint, rule, or trigger, we still acquire AccessShareLock on
         * the relation, which is enough to freeze out any concurrent DDL.
         *
         * In all other cases, however, it's possible that the name we looked
         * up no longer refers to the object we locked, so we retry the lookup
         * and see whether we get the same answer.
         */
        if inval_count == SharedInvalidMessageCounter || !relation.is_null() {
            break;
        }
        old_address = address;
    }

    /* relp must be given if it's a relation */
    Assert!(relation.is_null() || !relp.is_null());

    /* Return the object address and the relation. */
    if !relp.is_null() {
        *relp = relation;
    }
    address
}

/*
 * Return an ObjectAddress based on a RangeVar and an object name. The
 * name of the relation identified by the RangeVar is prepended to the
 * (possibly empty) list passed in as object. This is useful to find
 * the ObjectAddress of objects that depend on a relation. All other
 * considerations are exactly as for get_object_address above.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_object_address_rv(
    objtype: ObjectType,
    rel: *mut RangeVar,
    mut object: *mut List,
    relp: *mut Relation,
    lockmode: LOCKMODE,
    missing_ok: bool,
) -> ObjectAddress {
    if !rel.is_null() {
        object = lcons(makeString((*rel).relname) as *mut c_void, object);
        if !(*rel).schemaname.is_null() {
            object = lcons(makeString((*rel).schemaname) as *mut c_void, object);
        }
        if !(*rel).catalogname.is_null() {
            object = lcons(makeString((*rel).catalogname) as *mut c_void, object);
        }
    }

    get_object_address(objtype, object as *mut Node, relp, lockmode, missing_ok)
}

/*
 * Find an ObjectAddress for a type of object that is identified by an
 * unqualified name.
 */
unsafe fn get_object_address_unqualified(
    objtype: ObjectType,
    strval: *mut String,
    missing_ok: bool,
) -> ObjectAddress {
    pg_func!(get_object_address_unqualified);
    let name: *const c_char;
    let mut address: ObjectAddress = zeroed(); /* uninitialized in the C */

    name = strVal(strval);

    /* Translate name to OID. */
    match objtype {
        OBJECT_ACCESS_METHOD => {
            address.classId = AccessMethodRelationId as Oid;
            address.objectId = get_am_oid(name, missing_ok);
            address.objectSubId = 0;
        }
        OBJECT_DATABASE => {
            address.classId = DatabaseRelationId as Oid;
            address.objectId = get_database_oid(name, missing_ok);
            address.objectSubId = 0;
        }
        OBJECT_EXTENSION => {
            address.classId = ExtensionRelationId as Oid;
            address.objectId = get_extension_oid(name, missing_ok);
            address.objectSubId = 0;
        }
        OBJECT_TABLESPACE => {
            address.classId = TableSpaceRelationId as Oid;
            address.objectId = get_tablespace_oid(name, missing_ok);
            address.objectSubId = 0;
        }
        OBJECT_ROLE => {
            address.classId = AuthIdRelationId as Oid;
            address.objectId = get_role_oid(name, missing_ok);
            address.objectSubId = 0;
        }
        OBJECT_SCHEMA => {
            address.classId = NamespaceRelationId as Oid;
            address.objectId = get_namespace_oid(name, missing_ok);
            address.objectSubId = 0;
        }
        OBJECT_LANGUAGE => {
            address.classId = LanguageRelationId as Oid;
            address.objectId = get_language_oid(name, missing_ok);
            address.objectSubId = 0;
        }
        OBJECT_FDW => {
            address.classId = ForeignDataWrapperRelationId as Oid;
            address.objectId = get_foreign_data_wrapper_oid(name, missing_ok);
            address.objectSubId = 0;
        }
        OBJECT_FOREIGN_SERVER => {
            address.classId = ForeignServerRelationId as Oid;
            address.objectId = get_foreign_server_oid(name, missing_ok);
            address.objectSubId = 0;
        }
        OBJECT_EVENT_TRIGGER => {
            address.classId = EventTriggerRelationId as Oid;
            address.objectId = get_event_trigger_oid(name, missing_ok);
            address.objectSubId = 0;
        }
        OBJECT_PARAMETER_ACL => {
            address.classId = ParameterAclRelationId as Oid;
            address.objectId = ParameterAclLookup(name, missing_ok);
            address.objectSubId = 0;
        }
        OBJECT_PUBLICATION => {
            address.classId = PublicationRelationId as Oid;
            address.objectId = get_publication_oid(name, missing_ok);
            address.objectSubId = 0;
        }
        OBJECT_SUBSCRIPTION => {
            address.classId = SubscriptionRelationId as Oid;
            address.objectId = get_subscription_oid(name, missing_ok);
            address.objectSubId = 0;
        }
        _ => {
            elog!(ERROR, "unrecognized object type: %d", objtype as c_int);
            /* placate compiler, which doesn't know elog won't return */
            #[allow(unreachable_code)]
            {
                address.classId = InvalidOid;
                address.objectId = InvalidOid;
                address.objectSubId = 0;
            }
        }
    }

    address
}

/*
 * Locate a relation by qualified name.
 */
unsafe fn get_relation_by_qualified_name(
    objtype: ObjectType,
    object: *mut List,
    relp: *mut Relation,
    lockmode: LOCKMODE,
    missing_ok: bool,
) -> ObjectAddress {
    pg_func!(get_relation_by_qualified_name);
    let relation: Relation;
    let mut address: ObjectAddress = zeroed(); /* uninitialized in the C */

    address.classId = RelationRelationId as Oid;
    address.objectId = InvalidOid;
    address.objectSubId = 0;

    relation = relation_openrv_extended(makeRangeVarFromNameList(object), lockmode, missing_ok);
    if relation.is_null() {
        return address;
    }

    match objtype {
        OBJECT_INDEX => {
            if (*(*relation).rd_rel).relkind != RELKIND_INDEX as c_char
                && (*(*relation).rd_rel).relkind != RELKIND_PARTITIONED_INDEX as c_char
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_WRONG_OBJECT_TYPE),
                    errmsg!("\"%s\" is not an index", RelationGetRelationName(relation))
                );
            }
        }
        OBJECT_SEQUENCE => {
            if (*(*relation).rd_rel).relkind != RELKIND_SEQUENCE as c_char {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_WRONG_OBJECT_TYPE),
                    errmsg!(
                        "\"%s\" is not a sequence",
                        RelationGetRelationName(relation)
                    )
                );
            }
        }
        OBJECT_TABLE => {
            if (*(*relation).rd_rel).relkind != RELKIND_RELATION as c_char
                && (*(*relation).rd_rel).relkind != RELKIND_PARTITIONED_TABLE as c_char
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_WRONG_OBJECT_TYPE),
                    errmsg!("\"%s\" is not a table", RelationGetRelationName(relation))
                );
            }
        }
        OBJECT_VIEW => {
            if (*(*relation).rd_rel).relkind != RELKIND_VIEW as c_char {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_WRONG_OBJECT_TYPE),
                    errmsg!("\"%s\" is not a view", RelationGetRelationName(relation))
                );
            }
        }
        OBJECT_MATVIEW => {
            if (*(*relation).rd_rel).relkind != RELKIND_MATVIEW as c_char {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_WRONG_OBJECT_TYPE),
                    errmsg!(
                        "\"%s\" is not a materialized view",
                        RelationGetRelationName(relation)
                    )
                );
            }
        }
        OBJECT_FOREIGN_TABLE => {
            if (*(*relation).rd_rel).relkind != RELKIND_FOREIGN_TABLE as c_char {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_WRONG_OBJECT_TYPE),
                    errmsg!(
                        "\"%s\" is not a foreign table",
                        RelationGetRelationName(relation)
                    )
                );
            }
        }
        _ => {
            elog!(ERROR, "unrecognized object type: %d", objtype as c_int);
        }
    }

    /* Done. */
    address.objectId = RelationGetRelid(relation);
    *relp = relation;

    address
}

/*
 * Find object address for an object that is attached to a relation.
 *
 * Note that we take only an AccessShareLock on the relation.  We need not
 * pass down the LOCKMODE from get_object_address(), because that is the lock
 * mode for the object itself, not the relation to which it is attached.
 */
#[allow(unused_assignments)] /* the C's "department of accident prevention" store */
unsafe fn get_object_address_relobject(
    objtype: ObjectType,
    object: *mut List,
    relp: *mut Relation,
    missing_ok: bool,
) -> ObjectAddress {
    pg_func!(get_object_address_relobject);
    let mut address: ObjectAddress = zeroed(); /* uninitialized in the C */
    let mut relation: Relation;
    let nnames: c_int;
    let depname: *const c_char;
    let relname: *mut List;
    let reloid: Oid;

    /* Extract name of dependent object. */
    depname = strVal(*llast(object));

    /* Separate relation name from dependent object name. */
    nnames = list_length(object);
    if nnames < 2 {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("must specify relation and object name")
        );
    }

    /* Extract relation name and open relation. */
    relname = list_copy_head(object, nnames - 1);
    relation = table_openrv_extended(
        makeRangeVarFromNameList(relname),
        AccessShareLock as LOCKMODE,
        missing_ok,
    );

    reloid = if !relation.is_null() {
        RelationGetRelid(relation)
    } else {
        InvalidOid
    };

    match objtype {
        OBJECT_RULE => {
            address.classId = RewriteRelationId as Oid;
            address.objectId = if !relation.is_null() {
                get_rewrite_oid(reloid, depname, missing_ok)
            } else {
                InvalidOid
            };
            address.objectSubId = 0;
        }
        OBJECT_TRIGGER => {
            address.classId = TriggerRelationId as Oid;
            address.objectId = if !relation.is_null() {
                get_trigger_oid(reloid, depname, missing_ok)
            } else {
                InvalidOid
            };
            address.objectSubId = 0;
        }
        OBJECT_TABCONSTRAINT => {
            address.classId = ConstraintRelationId as Oid;
            address.objectId = if !relation.is_null() {
                get_relation_constraint_oid(reloid, depname, missing_ok)
            } else {
                InvalidOid
            };
            address.objectSubId = 0;
        }
        OBJECT_POLICY => {
            address.classId = PolicyRelationId as Oid;
            address.objectId = if !relation.is_null() {
                get_relation_policy_oid(reloid, depname, missing_ok)
            } else {
                InvalidOid
            };
            address.objectSubId = 0;
        }
        _ => {
            elog!(ERROR, "unrecognized object type: %d", objtype as c_int);
        }
    }

    /* Avoid relcache leak when object not found. */
    if !OidIsValid(address.objectId) {
        if !relation.is_null() {
            table_close(relation, AccessShareLock as LOCKMODE);
        }

        relation = null_mut(); /* department of accident prevention */
        return address;
    }

    /* Done. */
    *relp = relation;
    address
}

/*
 * Find the ObjectAddress for an attribute.
 */
#[allow(unused_variables)] /* objtype is unused, as in the C */
unsafe fn get_object_address_attribute(
    objtype: ObjectType,
    object: *mut List,
    relp: *mut Relation,
    lockmode: LOCKMODE,
    missing_ok: bool,
) -> ObjectAddress {
    pg_func!(get_object_address_attribute);
    let mut address: ObjectAddress = zeroed(); /* uninitialized in the C */
    let relname: *mut List;
    let reloid: Oid;
    let relation: Relation;
    let attname: *const c_char;
    let attnum: AttrNumber;

    /* Extract relation name and open relation. */
    if list_length(object) < 2 {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("column name must be qualified")
        );
    }
    attname = strVal(*llast(object));
    relname = list_copy_head(object, list_length(object) - 1);
    /* XXX no missing_ok support here */
    relation = relation_openrv(makeRangeVarFromNameList(relname), lockmode);
    reloid = RelationGetRelid(relation);

    /* Look up attribute and construct return value. */
    attnum = get_attnum(reloid, attname);
    if attnum == InvalidAttrNumber as AttrNumber {
        if !missing_ok {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                errmsg!(
                    "column \"%s\" of relation \"%s\" does not exist",
                    attname,
                    NameListToString(relname)
                )
            );
        }

        address.classId = RelationRelationId as Oid;
        address.objectId = InvalidOid;
        address.objectSubId = InvalidAttrNumber as int32;
        relation_close(relation, lockmode);
        return address;
    }

    address.classId = RelationRelationId as Oid;
    address.objectId = reloid;
    address.objectSubId = attnum as int32;

    *relp = relation;
    address
}

/*
 * Find the ObjectAddress for an attribute's default value.
 */
#[allow(unused_variables)] /* objtype is unused, as in the C */
unsafe fn get_object_address_attrdef(
    objtype: ObjectType,
    object: *mut List,
    relp: *mut Relation,
    lockmode: LOCKMODE,
    missing_ok: bool,
) -> ObjectAddress {
    pg_func!(get_object_address_attrdef);
    let mut address: ObjectAddress = zeroed(); /* uninitialized in the C */
    let relname: *mut List;
    let reloid: Oid;
    let relation: Relation;
    let attname: *const c_char;
    let attnum: AttrNumber;
    let tupdesc: TupleDesc;
    let mut defoid: Oid;

    /* Extract relation name and open relation. */
    if list_length(object) < 2 {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("column name must be qualified")
        );
    }
    attname = strVal(*llast(object));
    relname = list_copy_head(object, list_length(object) - 1);
    /* XXX no missing_ok support here */
    relation = relation_openrv(makeRangeVarFromNameList(relname), lockmode);
    reloid = RelationGetRelid(relation);

    tupdesc = RelationGetDescr(relation);

    /* Look up attribute number and fetch the pg_attrdef OID */
    attnum = get_attnum(reloid, attname);
    defoid = InvalidOid;
    if attnum != InvalidAttrNumber as AttrNumber && !(*tupdesc).constr.is_null() {
        defoid = GetAttrDefaultOid(reloid, attnum);
    }
    if !OidIsValid(defoid) {
        if !missing_ok {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                errmsg!(
                    "default value for column \"%s\" of relation \"%s\" does not exist",
                    attname,
                    NameListToString(relname)
                )
            );
        }

        address.classId = AttrDefaultRelationId as Oid;
        address.objectId = InvalidOid;
        address.objectSubId = InvalidAttrNumber as int32;
        relation_close(relation, lockmode);
        return address;
    }

    address.classId = AttrDefaultRelationId as Oid;
    address.objectId = defoid;
    address.objectSubId = 0;

    *relp = relation;
    address
}

/*
 * Find the ObjectAddress for a type or domain
 */
unsafe fn get_object_address_type(
    objtype: ObjectType,
    typename: *mut TypeName,
    missing_ok: bool,
) -> ObjectAddress {
    pg_func!(get_object_address_type);
    let mut address: ObjectAddress = zeroed(); /* uninitialized in the C */
    let tup: Type;

    address.classId = TypeRelationId as Oid;
    address.objectId = InvalidOid;
    address.objectSubId = 0;

    tup = LookupTypeName(null_mut(), typename, null_mut(), missing_ok);
    if !HeapTupleIsValid(tup) {
        if !missing_ok {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!("type \"%s\" does not exist", TypeNameToString(typename))
            );
        }
        return address;
    }
    address.objectId = typeTypeId(tup);

    if objtype == OBJECT_DOMAIN {
        if (*(GETSTRUCT(tup) as Form_pg_type)).typtype != TYPTYPE_DOMAIN as c_char {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("\"%s\" is not a domain", TypeNameToString(typename))
            );
        }
    }

    ReleaseSysCache(tup);

    address
}

/*
 * Find the ObjectAddress for an opclass or opfamily.
 */
unsafe fn get_object_address_opcf(
    objtype: ObjectType,
    mut object: *mut List,
    missing_ok: bool,
) -> ObjectAddress {
    pg_func!(get_object_address_opcf);
    let amoid: Oid;
    let mut address: ObjectAddress = zeroed(); /* uninitialized in the C */

    /* XXX no missing_ok support here */
    amoid = get_index_am_oid(strVal(*linitial(object)), false);
    object = list_copy_tail(object, 1);

    match objtype {
        OBJECT_OPCLASS => {
            address.classId = OperatorClassRelationId as Oid;
            address.objectId = get_opclass_oid(amoid, object, missing_ok);
            address.objectSubId = 0;
        }
        OBJECT_OPFAMILY => {
            address.classId = OperatorFamilyRelationId as Oid;
            address.objectId = get_opfamily_oid(amoid, object, missing_ok);
            address.objectSubId = 0;
        }
        _ => {
            elog!(ERROR, "unrecognized object type: %d", objtype as c_int);
            /* placate compiler, which doesn't know elog won't return */
            #[allow(unreachable_code)]
            {
                address.classId = InvalidOid;
                address.objectId = InvalidOid;
                address.objectSubId = 0;
            }
        }
    }

    address
}

/*
 * Find the ObjectAddress for an opclass/opfamily member.
 *
 * (The returned address corresponds to a pg_amop/pg_amproc object).
 */
unsafe fn get_object_address_opf_member(
    objtype: ObjectType,
    object: *mut List,
    missing_ok: bool,
) -> ObjectAddress {
    pg_func!(get_object_address_opf_member);
    let famaddr: ObjectAddress;
    let mut address: ObjectAddress = zeroed(); /* uninitialized in the C */
    let mut cell: *mut ListCell;
    let copy: *mut List;
    let mut typenames: [*mut TypeName; 2] = [null_mut(); 2];
    let mut typeoids: [Oid; 2] = [InvalidOid; 2];
    let membernum: c_int;
    let mut i: c_int;

    /*
     * The last element of the object list contains the strategy or procedure
     * number.  We need to strip that out before getting the opclass/family
     * address.  The rest can be used directly by get_object_address_opcf().
     */
    membernum = atoi(strVal(*llast(*linitial(object) as *mut List)));
    copy = list_copy_head(
        *linitial(object) as *mut List,
        list_length(*linitial(object) as *mut List) - 1,
    );

    /* no missing_ok support here */
    famaddr = get_object_address_opcf(OBJECT_OPFAMILY, copy, false);

    /* find out left/right type names and OIDs */
    typenames[1] = null_mut();
    typenames[0] = typenames[1];
    typeoids[1] = InvalidOid;
    typeoids[0] = typeoids[1];
    i = 0;
    foreach!(cell, *lsecond(object) as *mut List, {
        let typaddr: ObjectAddress;

        typenames[i as usize] = lfirst_node::<TypeName>(T_TypeName, cell);
        typaddr = get_object_address_type(OBJECT_TYPE, typenames[i as usize], missing_ok);
        typeoids[i as usize] = typaddr.objectId;
        i += 1;
        if i >= 2 {
            break;
        }
    });

    match objtype {
        OBJECT_AMOP => {
            let tp: HeapTuple;

            ObjectAddressSet(
                &raw mut address,
                AccessMethodOperatorRelationId as Oid,
                InvalidOid,
            );

            tp = SearchSysCache4(
                AMOPSTRATEGY,
                ObjectIdGetDatum(famaddr.objectId),
                ObjectIdGetDatum(typeoids[0]),
                ObjectIdGetDatum(typeoids[1]),
                Int16GetDatum(membernum as int16),
            );
            if !HeapTupleIsValid(tp) {
                if !missing_ok {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_UNDEFINED_OBJECT),
                        errmsg!(
                            "operator %d (%s, %s) of %s does not exist",
                            membernum,
                            TypeNameToString(typenames[0]),
                            TypeNameToString(typenames[1]),
                            getObjectDescription(&raw const famaddr, false)
                        )
                    );
                }
            } else {
                address.objectId = (*(GETSTRUCT(tp) as Form_pg_amop)).oid;
                ReleaseSysCache(tp);
            }
        }

        OBJECT_AMPROC => {
            let tp: HeapTuple;

            ObjectAddressSet(
                &raw mut address,
                AccessMethodProcedureRelationId as Oid,
                InvalidOid,
            );

            tp = SearchSysCache4(
                AMPROCNUM,
                ObjectIdGetDatum(famaddr.objectId),
                ObjectIdGetDatum(typeoids[0]),
                ObjectIdGetDatum(typeoids[1]),
                Int16GetDatum(membernum as int16),
            );
            if !HeapTupleIsValid(tp) {
                if !missing_ok {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_UNDEFINED_OBJECT),
                        errmsg!(
                            "function %d (%s, %s) of %s does not exist",
                            membernum,
                            TypeNameToString(typenames[0]),
                            TypeNameToString(typenames[1]),
                            getObjectDescription(&raw const famaddr, false)
                        )
                    );
                }
            } else {
                address.objectId = (*(GETSTRUCT(tp) as Form_pg_amproc)).oid;
                ReleaseSysCache(tp);
            }
        }
        _ => {
            elog!(ERROR, "unrecognized object type: %d", objtype as c_int);
        }
    }

    address
}

/*
 * Find the ObjectAddress for a user mapping.
 */
unsafe fn get_object_address_usermapping(object: *mut List, missing_ok: bool) -> ObjectAddress {
    pg_func!(get_object_address_usermapping);
    let mut address: ObjectAddress = zeroed(); /* uninitialized in the C */
    let userid: Oid;
    let username: *mut c_char;
    let servername: *mut c_char;
    let server: *mut ForeignServer;
    let mut tp: HeapTuple;

    ObjectAddressSet(&raw mut address, UserMappingRelationId as Oid, InvalidOid);

    /* fetch string names from input lists, for error messages */
    username = strVal(*linitial(object));
    servername = strVal(*lsecond(object));

    /* look up pg_authid OID of mapped user; InvalidOid if PUBLIC */
    if strcmp(username, c"public".as_ptr()) == 0 {
        userid = InvalidOid;
    } else {
        tp = SearchSysCache1(AUTHNAME, CStringGetDatum(username));
        if !HeapTupleIsValid(tp) {
            if !missing_ok {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_OBJECT),
                    errmsg!(
                        "user mapping for user \"%s\" on server \"%s\" does not exist",
                        username,
                        servername
                    )
                );
            }
            return address;
        }
        userid = (*(GETSTRUCT(tp) as Form_pg_authid)).oid;
        ReleaseSysCache(tp);
    }

    /* Now look up the pg_user_mapping tuple */
    server = GetForeignServerByName(servername, true);
    if server.is_null() {
        if !missing_ok {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!("server \"%s\" does not exist", servername)
            );
        }
        return address;
    }
    tp = SearchSysCache2(
        USERMAPPINGUSERSERVER,
        ObjectIdGetDatum(userid),
        ObjectIdGetDatum((*server).serverid),
    );
    if !HeapTupleIsValid(tp) {
        if !missing_ok {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!(
                    "user mapping for user \"%s\" on server \"%s\" does not exist",
                    username,
                    servername
                )
            );
        }
        return address;
    }

    address.objectId = (*(GETSTRUCT(tp) as Form_pg_user_mapping)).oid;

    ReleaseSysCache(tp);

    address
}

/*
 * Find the ObjectAddress for a published or excluded publication relation.
 * The first element of the object parameter is the relation name, the second
 * is the publication name.
 */
unsafe fn get_object_address_publication_rel(
    objtype: ObjectType,
    object: *mut List,
    relp: *mut Relation,
    missing_ok: bool,
) -> ObjectAddress {
    pg_func!(get_object_address_publication_rel);
    let mut address: ObjectAddress = zeroed(); /* uninitialized in the C */
    let relation: Relation;
    let relname: *mut List;
    let pubname: *mut c_char;
    let pub_: *mut Publication;
    let prform: Form_pg_publication_rel;
    let tup: HeapTuple;
    let isexcept: bool;

    Assert!(objtype == OBJECT_PUBLICATION_REL || objtype == OBJECT_PUBLICATION_EXCLUDED_REL);

    ObjectAddressSet(
        &raw mut address,
        PublicationRelRelationId as Oid,
        InvalidOid,
    );

    relname = *linitial(object) as *mut List;
    relation = relation_openrv_extended(
        makeRangeVarFromNameList(relname),
        AccessShareLock as LOCKMODE,
        missing_ok,
    );
    if relation.is_null() {
        return address;
    }

    /* fetch publication name from input list */
    pubname = strVal(*lsecond(object));

    /* Now look up the pg_publication tuple */
    pub_ = GetPublicationByName(pubname, missing_ok);
    if pub_.is_null() {
        relation_close(relation, AccessShareLock as LOCKMODE);
        return address;
    }

    /*
     * Find the publication relation mapping in syscache.  Fetch the tuple
     * rather than just its OID, so that prexcept can be checked without a
     * second lookup.
     */
    tup = SearchSysCache2(
        PUBLICATIONRELMAP,
        ObjectIdGetDatum(RelationGetRelid(relation)),
        ObjectIdGetDatum((*pub_).oid),
    );
    if !HeapTupleIsValid(tup) {
        if !missing_ok {
            if objtype == OBJECT_PUBLICATION_EXCLUDED_REL {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_OBJECT),
                    errmsg!(
                        "publication excluded relation \"%s\" in publication \"%s\" does not exist",
                        RelationGetRelationName(relation),
                        pubname
                    )
                );
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_OBJECT),
                    errmsg!(
                        "publication relation \"%s\" in publication \"%s\" does not exist",
                        RelationGetRelationName(relation),
                        pubname
                    )
                );
            }
        }
        relation_close(relation, AccessShareLock as LOCKMODE);
        return address;
    }

    prform = GETSTRUCT(tup) as Form_pg_publication_rel;
    address.objectId = (*prform).oid;
    isexcept = (*prform).prexcept;
    ReleaseSysCache(tup);

    /*
     * The same relation and publication pair identifies either a published or
     * an excluded relation, so reject an entry of the kind that was not asked
     * for.
     */
    if objtype == OBJECT_PUBLICATION_EXCLUDED_REL && !isexcept {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "\"%s\" is not an excluded relation of publication \"%s\"",
                RelationGetRelationName(relation),
                pubname
            )
        );
    } else if objtype == OBJECT_PUBLICATION_REL && isexcept {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "\"%s\" is not a published relation of publication \"%s\"",
                RelationGetRelationName(relation),
                pubname
            )
        );
    }

    *relp = relation;
    address
}

/*
 * Find the ObjectAddress for a publication schema. The first element of the
 * object parameter is the schema name, the second is the publication name.
 */
unsafe fn get_object_address_publication_schema(
    object: *mut List,
    missing_ok: bool,
) -> ObjectAddress {
    pg_func!(get_object_address_publication_schema);
    let mut address: ObjectAddress = zeroed(); /* uninitialized in the C */
    let pub_: *mut Publication;
    let pubname: *mut c_char;
    let schemaname: *mut c_char;
    let schemaid: Oid;

    ObjectAddressSet(
        &raw mut address,
        PublicationNamespaceRelationId as Oid,
        InvalidOid,
    );

    /* Fetch schema name and publication name from input list */
    schemaname = strVal(*linitial(object));
    pubname = strVal(*lsecond(object));

    schemaid = get_namespace_oid(schemaname, missing_ok);
    if !OidIsValid(schemaid) {
        return address;
    }

    /* Now look up the pg_publication tuple */
    pub_ = GetPublicationByName(pubname, missing_ok);
    if pub_.is_null() {
        return address;
    }

    /* Find the publication schema mapping in syscache */
    address.objectId = GetSysCacheOid2(
        PUBLICATIONNAMESPACEMAP,
        Anum_pg_publication_namespace_oid as AttrNumber,
        ObjectIdGetDatum(schemaid),
        ObjectIdGetDatum((*pub_).oid),
    );
    if !OidIsValid(address.objectId) && !missing_ok {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "publication schema \"%s\" in publication \"%s\" does not exist",
                schemaname,
                pubname
            )
        );
    }

    address
}

/*
 * Find the ObjectAddress for a default ACL.
 */
unsafe fn get_object_address_defacl(object: *mut List, missing_ok: bool) -> ObjectAddress {
    pg_func!(get_object_address_defacl);
    let mut tp: HeapTuple;
    let userid: Oid;
    let schemaid: Oid;
    let username: *mut c_char;
    let schema: *mut c_char;
    let objtype: c_char;
    let objtype_str: *const c_char;
    let mut address: ObjectAddress = zeroed(); /* uninitialized in the C */

    ObjectAddressSet(&raw mut address, DefaultAclRelationId as Oid, InvalidOid);

    /*
     * First figure out the textual attributes so that they can be used for
     * error reporting.
     */
    username = strVal(*lsecond(object));
    if list_length(object) >= 3 {
        schema = strVal(*lthird(object)) as *mut c_char;
    } else {
        schema = null_mut();
    }

    /*
     * Decode defaclobjtype.  Only first char is considered; the rest of the
     * string, if any, is blissfully ignored.
     */
    objtype = *(strVal(*linitial(object)) as *mut c_char);
    match objtype as u8 {
        DEFACLOBJ_RELATION => {
            objtype_str = c"tables".as_ptr();
        }
        DEFACLOBJ_SEQUENCE => {
            objtype_str = c"sequences".as_ptr();
        }
        DEFACLOBJ_FUNCTION => {
            objtype_str = c"functions".as_ptr();
        }
        DEFACLOBJ_TYPE => {
            objtype_str = c"types".as_ptr();
        }
        DEFACLOBJ_NAMESPACE => {
            objtype_str = c"schemas".as_ptr();
        }
        DEFACLOBJ_LARGEOBJECT => {
            objtype_str = c"large objects".as_ptr();
        }
        _ => {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "unrecognized default ACL object type \"%c\"",
                    objtype as c_int
                ),
                errhint!(
                    "Valid object types are \"%c\", \"%c\", \"%c\", \"%c\", \"%c\", \"%c\".",
                    DEFACLOBJ_RELATION as c_int,
                    DEFACLOBJ_SEQUENCE as c_int,
                    DEFACLOBJ_FUNCTION as c_int,
                    DEFACLOBJ_TYPE as c_int,
                    DEFACLOBJ_NAMESPACE as c_int,
                    DEFACLOBJ_LARGEOBJECT as c_int
                )
            );
        }
    }

    /* The C's "goto not_found" leaves this block. */
    'found: {
        /*
         * Look up user ID.  Behave as "default ACL not found" if the user doesn't
         * exist.
         */
        tp = SearchSysCache1(AUTHNAME, CStringGetDatum(username));
        if !HeapTupleIsValid(tp) {
            break 'found;
        }
        userid = (*(GETSTRUCT(tp) as Form_pg_authid)).oid;
        ReleaseSysCache(tp);

        /*
         * If a schema name was given, look up its OID.  If it doesn't exist,
         * behave as "default ACL not found".
         */
        if !schema.is_null() {
            schemaid = get_namespace_oid(schema, true);
            if schemaid == InvalidOid {
                break 'found;
            }
        } else {
            schemaid = InvalidOid;
        }

        /* Finally, look up the pg_default_acl object */
        tp = SearchSysCache3(
            DEFACLROLENSPOBJ,
            ObjectIdGetDatum(userid),
            ObjectIdGetDatum(schemaid),
            CharGetDatum(objtype),
        );
        if !HeapTupleIsValid(tp) {
            break 'found;
        }

        address.objectId = (*(GETSTRUCT(tp) as Form_pg_default_acl)).oid;
        ReleaseSysCache(tp);

        return address;
    }

    /* not_found: */
    if !missing_ok {
        if !schema.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!(
                    "default ACL for user \"%s\" in schema \"%s\" on %s does not exist",
                    username,
                    schema,
                    objtype_str
                )
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!(
                    "default ACL for user \"%s\" on %s does not exist",
                    username,
                    objtype_str
                )
            );
        }
    }
    address
}

/*
 * Convert an array of TEXT into a List of string Values, as emitted by the
 * parser, which is what get_object_address uses as input.
 */
unsafe fn textarray_to_strvaluelist(arr: *mut ArrayType) -> *mut List {
    pg_func!(textarray_to_strvaluelist);
    let mut elems: *mut Datum = null_mut();
    let mut nulls: *mut bool = null_mut();
    let mut nelems: c_int = 0;
    let mut list: *mut List = NIL;
    let mut i: c_int;

    deconstruct_array_builtin(
        arr,
        TEXTOID as Oid,
        &raw mut elems,
        &raw mut nulls,
        &raw mut nelems,
    );

    i = 0;
    while i < nelems {
        if *nulls.add(i as usize) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("name or argument lists may not contain nulls")
            );
        }
        list = lappend(
            list,
            makeString(TextDatumGetCString(*elems.add(i as usize))) as *mut c_void,
        );
        i += 1;
    }

    list
}

/*
 * SQL-callable version of get_object_address
 */
#[unsafe(no_mangle)]
#[allow(unused_assignments)] /* the C initializes args to NIL, then assigns it on every path */
pub unsafe extern "C" fn pg_get_object_address(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_get_object_address);
    let ttype: *mut c_char = TextDatumGetCString(PG_GETARG_DATUM(fcinfo, 0));
    let namearr: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 1);
    let argsarr: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 2);
    let itype: c_int;
    let type_: ObjectType;
    let mut name: *mut List = NIL;
    let mut typename: *mut TypeName = null_mut();
    let mut args: *mut List = NIL;
    let mut objnode: *mut Node = null_mut();
    let addr: ObjectAddress;
    let mut tupdesc: TupleDesc = null_mut();
    let mut values: [Datum; 3] = [0; 3];
    let mut nulls: [bool; 3] = [false; 3];
    let htup: HeapTuple;
    let mut relation: Relation = null_mut();

    /* Decode object type, raise error if unknown */
    itype = read_objtype_from_string(ttype);
    if itype < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("unsupported object type \"%s\"", ttype)
        );
    }
    type_ = itype as ObjectType;

    /*
     * Convert the text array to the representation appropriate for the given
     * object type.  Most use a simple string Values list, but there are some
     * exceptions.
     */
    if type_ == OBJECT_TYPE
        || type_ == OBJECT_DOMAIN
        || type_ == OBJECT_CAST
        || type_ == OBJECT_TRANSFORM
        || type_ == OBJECT_DOMCONSTRAINT
    {
        let mut elems: *mut Datum = null_mut();
        let mut nulls: *mut bool = null_mut();
        let mut nelems: c_int = 0;

        deconstruct_array_builtin(
            namearr,
            TEXTOID as Oid,
            &raw mut elems,
            &raw mut nulls,
            &raw mut nelems,
        );
        if nelems != 1 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("name list length must be exactly %d", 1)
            );
        }
        if *nulls.add(0) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("name or argument lists may not contain nulls")
            );
        }
        typename = typeStringToTypeName(TextDatumGetCString(*elems.add(0)), null_mut());
    } else if type_ == OBJECT_LARGEOBJECT {
        let mut elems: *mut Datum = null_mut();
        let mut nulls: *mut bool = null_mut();
        let mut nelems: c_int = 0;

        deconstruct_array_builtin(
            namearr,
            TEXTOID as Oid,
            &raw mut elems,
            &raw mut nulls,
            &raw mut nelems,
        );
        if nelems != 1 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("name list length must be exactly %d", 1)
            );
        }
        if *nulls.add(0) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("large object OID may not be null")
            );
        }
        objnode = makeFloat(TextDatumGetCString(*elems.add(0))) as *mut Node;
    } else {
        name = textarray_to_strvaluelist(namearr);
        if name == NIL {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("name list length must be at least %d", 1)
            );
        }
    }

    /*
     * If args are given, decode them according to the object type.
     */
    if type_ == OBJECT_AGGREGATE
        || type_ == OBJECT_FUNCTION
        || type_ == OBJECT_PROCEDURE
        || type_ == OBJECT_ROUTINE
        || type_ == OBJECT_OPERATOR
        || type_ == OBJECT_CAST
        || type_ == OBJECT_AMOP
        || type_ == OBJECT_AMPROC
    {
        /* in these cases, the args list must be of TypeName */
        let mut elems: *mut Datum = null_mut();
        let mut nulls: *mut bool = null_mut();
        let mut nelems: c_int = 0;
        let mut i: c_int;

        deconstruct_array_builtin(
            argsarr,
            TEXTOID as Oid,
            &raw mut elems,
            &raw mut nulls,
            &raw mut nelems,
        );

        args = NIL;
        i = 0;
        while i < nelems {
            if *nulls.add(i as usize) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("name or argument lists may not contain nulls")
                );
            }
            args = lappend(
                args,
                typeStringToTypeName(TextDatumGetCString(*elems.add(i as usize)), null_mut())
                    as *mut c_void,
            );
            i += 1;
        }
    } else {
        /* For all other object types, use string Values */
        args = textarray_to_strvaluelist(argsarr);
    }

    /*
     * get_object_address is pretty sensitive to the length of its input
     * lists; check that they're what it wants.
     */
    match type_ {
        OBJECT_PUBLICATION_NAMESPACE | OBJECT_USER_MAPPING => {
            if list_length(name) != 1 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("name list length must be exactly %d", 1)
                );
            }
            /* fall through to check args length */
            /* (the next case's body, duplicated) */
            if list_length(args) != 1 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("argument list length must be exactly %d", 1)
                );
            }
        }
        OBJECT_DOMCONSTRAINT
        | OBJECT_CAST
        | OBJECT_PUBLICATION_EXCLUDED_REL
        | OBJECT_PUBLICATION_REL
        | OBJECT_DEFACL
        | OBJECT_TRANSFORM => {
            if list_length(args) != 1 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("argument list length must be exactly %d", 1)
                );
            }
        }
        OBJECT_OPFAMILY | OBJECT_OPCLASS => {
            if list_length(name) < 2 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("name list length must be at least %d", 2)
                );
            }
        }
        OBJECT_AMOP | OBJECT_AMPROC => {
            if list_length(name) < 3 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("name list length must be at least %d", 3)
                );
            }
            /* fall through to check args length */
            /* (the next case's body, duplicated) */
            if list_length(args) != 2 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("argument list length must be exactly %d", 2)
                );
            }
        }
        OBJECT_OPERATOR => {
            if list_length(args) != 2 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("argument list length must be exactly %d", 2)
                );
            }
        }
        _ => {}
    }

    /*
     * Now build the Node type that get_object_address() expects for the given
     * type.
     */
    match type_ {
        OBJECT_TABLE
        | OBJECT_SEQUENCE
        | OBJECT_VIEW
        | OBJECT_MATVIEW
        | OBJECT_INDEX
        | OBJECT_FOREIGN_TABLE
        | OBJECT_COLUMN
        | OBJECT_ATTRIBUTE
        | OBJECT_COLLATION
        | OBJECT_CONVERSION
        | OBJECT_STATISTIC_EXT
        | OBJECT_TSPARSER
        | OBJECT_TSDICTIONARY
        | OBJECT_TSTEMPLATE
        | OBJECT_TSCONFIGURATION
        | OBJECT_DEFAULT
        | OBJECT_POLICY
        | OBJECT_RULE
        | OBJECT_TRIGGER
        | OBJECT_TABCONSTRAINT
        | OBJECT_OPCLASS
        | OBJECT_OPFAMILY => {
            objnode = name as *mut Node;
        }
        OBJECT_ACCESS_METHOD
        | OBJECT_DATABASE
        | OBJECT_EVENT_TRIGGER
        | OBJECT_EXTENSION
        | OBJECT_FDW
        | OBJECT_FOREIGN_SERVER
        | OBJECT_LANGUAGE
        | OBJECT_PARAMETER_ACL
        | OBJECT_PUBLICATION
        | OBJECT_ROLE
        | OBJECT_SCHEMA
        | OBJECT_SUBSCRIPTION
        | OBJECT_TABLESPACE => {
            if list_length(name) != 1 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("name list length must be exactly %d", 1)
                );
            }
            objnode = *linitial(name) as *mut Node;
        }
        OBJECT_TYPE | OBJECT_DOMAIN => {
            objnode = typename as *mut Node;
        }
        OBJECT_CAST | OBJECT_DOMCONSTRAINT | OBJECT_TRANSFORM => {
            objnode = list_make2(typename, *linitial(args)) as *mut Node;
        }
        OBJECT_PUBLICATION_EXCLUDED_REL | OBJECT_PUBLICATION_REL => {
            objnode = list_make2(name, *linitial(args)) as *mut Node;
        }
        OBJECT_PUBLICATION_NAMESPACE | OBJECT_USER_MAPPING => {
            objnode = list_make2(*linitial(name), *linitial(args)) as *mut Node;
        }
        OBJECT_DEFACL => {
            objnode = lcons(*linitial(args), name) as *mut Node;
        }
        OBJECT_AMOP | OBJECT_AMPROC => {
            objnode = list_make2(name, args) as *mut Node;
        }
        OBJECT_FUNCTION | OBJECT_PROCEDURE | OBJECT_ROUTINE | OBJECT_AGGREGATE
        | OBJECT_OPERATOR => {
            let owa: *mut ObjectWithArgs = makeNode::<ObjectWithArgs>(T_ObjectWithArgs);

            (*owa).objname = name;
            (*owa).objargs = args;
            objnode = owa as *mut Node;
        }
        OBJECT_LARGEOBJECT => { /* already handled above */ }
        /* no default, to let compiler warn about missing case */
        _ => {}
    }

    if objnode.is_null() {
        elog!(ERROR, "unrecognized object type: %d", type_ as c_int);
    }

    addr = get_object_address(
        type_,
        objnode,
        &raw mut relation,
        AccessShareLock as LOCKMODE,
        false,
    );

    /* We don't need the relcache entry, thank you very much */
    if !relation.is_null() {
        relation_close(relation, AccessShareLock as LOCKMODE);
    }

    if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
        elog!(ERROR, "return type must be a row type");
    }

    values[0] = ObjectIdGetDatum(addr.classId);
    values[1] = ObjectIdGetDatum(addr.objectId);
    values[2] = Int32GetDatum(addr.objectSubId);
    nulls[0] = false;
    nulls[1] = false;
    nulls[2] = false;

    htup = heap_form_tuple(tupdesc, values.as_mut_ptr(), nulls.as_mut_ptr());

    HeapTupleGetDatum(htup)
}

/*
 * Check ownership of an object previously identified by get_object_address.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_object_ownership(
    roleid: Oid,
    objtype: ObjectType,
    address: ObjectAddress,
    object: *mut Node,
    relation: Relation,
) {
    pg_func!(check_object_ownership);
    match objtype {
        OBJECT_INDEX | OBJECT_SEQUENCE | OBJECT_TABLE | OBJECT_VIEW | OBJECT_MATVIEW
        | OBJECT_FOREIGN_TABLE | OBJECT_COLUMN | OBJECT_RULE | OBJECT_TRIGGER | OBJECT_POLICY
        | OBJECT_TABCONSTRAINT => {
            if !object_ownercheck(
                RelationRelationId as Oid,
                RelationGetRelid(relation),
                roleid,
            ) {
                aclcheck_error(
                    ACLCHECK_NOT_OWNER,
                    objtype,
                    RelationGetRelationName(relation),
                );
            }
        }
        OBJECT_TYPE | OBJECT_DOMAIN | OBJECT_ATTRIBUTE => {
            if !object_ownercheck(address.classId, address.objectId, roleid) {
                aclcheck_error_type(ACLCHECK_NOT_OWNER, address.objectId);
            }
        }
        OBJECT_DOMCONSTRAINT => {
            let tuple: HeapTuple;
            let contypid: Oid;

            tuple = SearchSysCache1(CONSTROID, ObjectIdGetDatum(address.objectId));
            if !HeapTupleIsValid(tuple) {
                elog!(
                    ERROR,
                    "constraint with OID %u does not exist",
                    address.objectId
                );
            }

            contypid = (*(GETSTRUCT(tuple) as Form_pg_constraint)).contypid;

            ReleaseSysCache(tuple);

            /*
             * Fallback to type ownership check in this case as this is
             * what domain constraints rely on.
             */
            if !object_ownercheck(TypeRelationId as Oid, contypid, roleid) {
                aclcheck_error_type(ACLCHECK_NOT_OWNER, contypid);
            }
        }
        OBJECT_AGGREGATE | OBJECT_FUNCTION | OBJECT_PROCEDURE | OBJECT_ROUTINE
        | OBJECT_OPERATOR => {
            if !object_ownercheck(address.classId, address.objectId, roleid) {
                aclcheck_error(
                    ACLCHECK_NOT_OWNER,
                    objtype,
                    NameListToString(
                        (*castNode::<ObjectWithArgs, Node>(T_ObjectWithArgs, object)).objname,
                    ),
                );
            }
        }
        OBJECT_DATABASE
        | OBJECT_EVENT_TRIGGER
        | OBJECT_EXTENSION
        | OBJECT_FDW
        | OBJECT_FOREIGN_SERVER
        | OBJECT_LANGUAGE
        | OBJECT_PUBLICATION
        | OBJECT_SCHEMA
        | OBJECT_SUBSCRIPTION
        | OBJECT_TABLESPACE => {
            if !object_ownercheck(address.classId, address.objectId, roleid) {
                aclcheck_error(ACLCHECK_NOT_OWNER, objtype, strVal(object));
            }
        }
        OBJECT_COLLATION
        | OBJECT_CONVERSION
        | OBJECT_OPCLASS
        | OBJECT_OPFAMILY
        | OBJECT_STATISTIC_EXT
        | OBJECT_TSDICTIONARY
        | OBJECT_TSCONFIGURATION => {
            if !object_ownercheck(address.classId, address.objectId, roleid) {
                aclcheck_error(
                    ACLCHECK_NOT_OWNER,
                    objtype,
                    NameListToString(castNode::<List, Node>(T_List, object)),
                );
            }
        }
        OBJECT_LARGEOBJECT => {
            if !lo_compat_privileges
                && !object_ownercheck(address.classId, address.objectId, roleid)
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                    errmsg!("must be owner of large object %u", address.objectId)
                );
            }
        }
        OBJECT_CAST => {
            /* We can only check permissions on the source/target types */
            let sourcetype: *mut TypeName =
                linitial_node::<TypeName>(T_TypeName, castNode::<List, Node>(T_List, object));
            let targettype: *mut TypeName =
                lsecond_node::<TypeName>(T_TypeName, castNode::<List, Node>(T_List, object));
            let sourcetypeid: Oid = typenameTypeId(null_mut(), sourcetype);
            let targettypeid: Oid = typenameTypeId(null_mut(), targettype);

            if !object_ownercheck(TypeRelationId as Oid, sourcetypeid, roleid)
                && !object_ownercheck(TypeRelationId as Oid, targettypeid, roleid)
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                    errmsg!(
                        "must be owner of type %s or type %s",
                        format_type_be(sourcetypeid),
                        format_type_be(targettypeid)
                    )
                );
            }
        }
        OBJECT_TRANSFORM => {
            let typename: *mut TypeName =
                linitial_node::<TypeName>(T_TypeName, castNode::<List, Node>(T_List, object));
            let typeid: Oid = typenameTypeId(null_mut(), typename);

            if !object_ownercheck(TypeRelationId as Oid, typeid, roleid) {
                aclcheck_error_type(ACLCHECK_NOT_OWNER, typeid);
            }
        }
        OBJECT_ROLE => {
            /*
             * We treat roles as being "owned" by those with CREATEROLE priv,
             * provided that they also have admin option on the role.
             *
             * However, superusers are only owned by superusers.
             */
            if superuser_arg(address.objectId) {
                if !superuser_arg(roleid) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                        errmsg!("permission denied"),
                        errdetail!(
                            "The current user must have the %s attribute.",
                            c"SUPERUSER".as_ptr()
                        )
                    );
                }
            } else {
                if !has_createrole_privilege(roleid) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                        errmsg!("permission denied"),
                        errdetail!(
                            "The current user must have the %s attribute.",
                            c"CREATEROLE".as_ptr()
                        )
                    );
                }
                if !is_admin_of_role(roleid, address.objectId) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                        errmsg!("permission denied"),
                        errdetail!(
                            "The current user must have the %s option on role \"%s\".",
                            c"ADMIN".as_ptr(),
                            GetUserNameFromId(address.objectId, true)
                        )
                    );
                }
            }
        }
        OBJECT_TSPARSER | OBJECT_TSTEMPLATE | OBJECT_ACCESS_METHOD | OBJECT_PARAMETER_ACL => {
            /* We treat these object types as being owned by superusers */
            if !superuser_arg(roleid) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                    errmsg!("must be superuser")
                );
            }
        }
        OBJECT_AMOP
        | OBJECT_AMPROC
        | OBJECT_DEFAULT
        | OBJECT_DEFACL
        | OBJECT_PUBLICATION_EXCLUDED_REL
        | OBJECT_PUBLICATION_NAMESPACE
        | OBJECT_PUBLICATION_REL
        | OBJECT_USER_MAPPING => {
            /* These are currently not supported or don't make sense here. */
            elog!(ERROR, "unsupported object type: %d", objtype as c_int);
        }
        _ => {}
    }
}

/*
 * get_object_namespace
 *
 * Find the schema containing the specified object.  For non-schema objects,
 * this function returns InvalidOid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_object_namespace(address: *const ObjectAddress) -> Oid {
    pg_func!(get_object_namespace);
    let cache: SysCacheIdentifier;
    let tuple: HeapTuple;
    let oid: Oid;
    let property: *const ObjectPropertyType;

    /* If not owned by a namespace, just return InvalidOid. */
    property = get_object_property_data((*address).classId);
    if (*property).attnum_namespace == InvalidAttrNumber as AttrNumber {
        return InvalidOid;
    }

    /* Currently, we can only handle object types with system caches. */
    cache = (*property).oid_catcache_id;
    Assert!(cache != SYSCACHEID_INVALID);

    /* Fetch tuple from syscache and extract namespace attribute. */
    tuple = SearchSysCache1(cache, ObjectIdGetDatum((*address).objectId));
    if !HeapTupleIsValid(tuple) {
        elog!(
            ERROR,
            "cache lookup failed for cache %d oid %u",
            cache,
            (*address).objectId
        );
    }
    oid = DatumGetObjectId(SysCacheGetAttrNotNull(
        cache,
        tuple,
        (*property).attnum_namespace,
    ));
    ReleaseSysCache(tuple);

    oid
}

/*
 * Return ObjectType for the given object type as given by
 * getObjectTypeDescription; if no valid ObjectType code exists, but it's a
 * possible output type from getObjectTypeDescription, return -1.
 * Otherwise, an error is thrown.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn read_objtype_from_string(objtype: *const c_char) -> c_int {
    pg_func!(read_objtype_from_string);
    let mut i: c_int;

    i = 0;
    while (i as usize) < ObjectTypeMap.len() {
        if strcmp(ObjectTypeMap[i as usize].tm_name, objtype) == 0 {
            return ObjectTypeMap[i as usize].tm_type as c_int;
        }
        i += 1;
    }
    ereport!(
        ERROR,
        errcode(ERRCODE_INVALID_PARAMETER_VALUE),
        errmsg!("unrecognized object type \"%s\"", objtype)
    );

    /* return -1; keep compiler quiet (ereport(ERROR) does not return) */
}

/*
 * Interfaces to reference fields of ObjectPropertyType
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_object_class_descr(class_id: Oid) -> *const c_char {
    let prop: *const ObjectPropertyType = get_object_property_data(class_id);

    (*prop).class_descr
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_object_oid_index(class_id: Oid) -> Oid {
    let prop: *const ObjectPropertyType = get_object_property_data(class_id);

    (*prop).oid_index_oid
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_object_catcache_oid(class_id: Oid) -> SysCacheIdentifier {
    let prop: *const ObjectPropertyType = get_object_property_data(class_id);

    (*prop).oid_catcache_id
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_object_catcache_name(class_id: Oid) -> SysCacheIdentifier {
    let prop: *const ObjectPropertyType = get_object_property_data(class_id);

    (*prop).name_catcache_id
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_object_attnum_oid(class_id: Oid) -> AttrNumber {
    let prop: *const ObjectPropertyType = get_object_property_data(class_id);

    (*prop).attnum_oid
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_object_attnum_name(class_id: Oid) -> AttrNumber {
    let prop: *const ObjectPropertyType = get_object_property_data(class_id);

    (*prop).attnum_name
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_object_attnum_namespace(class_id: Oid) -> AttrNumber {
    let prop: *const ObjectPropertyType = get_object_property_data(class_id);

    (*prop).attnum_namespace
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_object_attnum_owner(class_id: Oid) -> AttrNumber {
    let prop: *const ObjectPropertyType = get_object_property_data(class_id);

    (*prop).attnum_owner
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_object_attnum_acl(class_id: Oid) -> AttrNumber {
    let prop: *const ObjectPropertyType = get_object_property_data(class_id);

    (*prop).attnum_acl
}

/*
 * get_object_type
 *
 * Return the object type associated with a given object.  This routine
 * is primarily used to determine the object type to mention in ACL check
 * error messages, so it's desirable for it to avoid failing.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_object_type(class_id: Oid, object_id: Oid) -> ObjectType {
    let prop: *const ObjectPropertyType = get_object_property_data(class_id);

    if (*prop).objtype == OBJECT_TABLE {
        /*
         * If the property data says it's a table, dig a little deeper to get
         * the real relation kind, so that callers can produce more precise
         * error messages.
         */
        get_relkind_objtype(get_rel_relkind(object_id))
    } else {
        (*prop).objtype
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_object_namensp_unique(class_id: Oid) -> bool {
    let prop: *const ObjectPropertyType = get_object_property_data(class_id);

    (*prop).is_nsp_name_unique
}

/*
 * Return whether we have useful data for the given object class in the
 * ObjectProperty table.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn is_objectclass_supported(class_id: Oid) -> bool {
    let mut index: c_int;

    index = 0;
    while (index as usize) < ObjectProperty.len() {
        if ObjectProperty[index as usize].class_oid == class_id {
            return true;
        }
        index += 1;
    }

    false
}

/*
 * Find ObjectProperty structure by class_id.
 */
unsafe fn get_object_property_data(class_id: Oid) -> *const ObjectPropertyType {
    pg_func!(get_object_property_data);
    static mut prop_last: *const ObjectPropertyType = null();
    let mut index: c_int;

    /*
     * A shortcut to speed up multiple consecutive lookups of a particular
     * object class.
     */
    if !prop_last.is_null() && (*prop_last).class_oid == class_id {
        return prop_last;
    }

    index = 0;
    while (index as usize) < ObjectProperty.len() {
        if ObjectProperty[index as usize].class_oid == class_id {
            prop_last = &raw const ObjectProperty[index as usize];
            return &raw const ObjectProperty[index as usize];
        }
        index += 1;
    }

    ereport!(
        ERROR,
        errmsg_internal!("unrecognized class ID: %u", class_id)
    );

    /* return NULL; keep MSC compiler happy (ereport(ERROR) does not return) */
}

/*
 * Return a copy of the tuple for the object with the given object OID, from
 * the given catalog (which must have been opened by the caller and suitably
 * locked).  NULL is returned if the OID is not found.
 *
 * We try a syscache first, if available.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_catalog_object_by_oid(
    catalog: Relation,
    oidcol: AttrNumber,
    objectId: Oid,
) -> HeapTuple {
    get_catalog_object_by_oid_extended(catalog, oidcol, objectId, false)
}

/*
 * Same as get_catalog_object_by_oid(), but with an additional "locktup"
 * argument controlling whether to acquire a LOCKTAG_TUPLE at mode
 * InplaceUpdateTupleLock.  See README.tuplock section "Locking to write
 * inplace-updated tables".
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_catalog_object_by_oid_extended(
    catalog: Relation,
    oidcol: AttrNumber,
    objectId: Oid,
    locktup: bool,
) -> HeapTuple {
    let mut tuple: HeapTuple;
    let classId: Oid = RelationGetRelid(catalog);
    let oidCacheId: SysCacheIdentifier = get_object_catcache_oid(classId);

    if oidCacheId >= 0 {
        if locktup {
            tuple = SearchSysCacheLockedCopy1(oidCacheId, ObjectIdGetDatum(objectId));
        } else {
            tuple = SearchSysCacheCopy1(oidCacheId, ObjectIdGetDatum(objectId));
        }
        if !HeapTupleIsValid(tuple) {
            /* should not happen */
            return null_mut();
        }
    } else {
        let oidIndexId: Oid = get_object_oid_index(classId);
        let scan: SysScanDesc;
        let mut skey: MaybeUninit<ScanKeyData> = MaybeUninit::uninit();

        Assert!(OidIsValid(oidIndexId));

        ScanKeyInit(
            skey.as_mut_ptr(),
            oidcol,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(objectId),
        );

        scan = systable_beginscan(catalog, oidIndexId, true, null_mut(), 1, skey.as_mut_ptr());
        tuple = systable_getnext(scan);
        if !HeapTupleIsValid(tuple) {
            systable_endscan(scan);
            return null_mut();
        }

        if locktup {
            LockTuple(
                catalog,
                &raw const (*tuple).t_self,
                InplaceUpdateTupleLock as LOCKMODE,
            );
        }

        tuple = heap_copytuple(tuple);

        systable_endscan(scan);
    }

    tuple
}

/*
 * getPublicationSchemaInfo
 *
 * Get publication name and schema name from the object address into pubname and
 * nspname. Both pubname and nspname are palloc'd strings which will be freed by
 * the caller.
 */
unsafe fn getPublicationSchemaInfo(
    object: *const ObjectAddress,
    missing_ok: bool,
    pubname: *mut *mut c_char,
    nspname: *mut *mut c_char,
) -> bool {
    pg_func!(getPublicationSchemaInfo);
    let tup: HeapTuple;
    let pnform: Form_pg_publication_namespace;

    tup = SearchSysCache1(PUBLICATIONNAMESPACE, ObjectIdGetDatum((*object).objectId));
    if !HeapTupleIsValid(tup) {
        if !missing_ok {
            elog!(
                ERROR,
                "cache lookup failed for publication schema %u",
                (*object).objectId
            );
        }
        return false;
    }

    pnform = GETSTRUCT(tup) as Form_pg_publication_namespace;
    *pubname = get_publication_name((*pnform).pnpubid, missing_ok);
    if (*pubname).is_null() {
        ReleaseSysCache(tup);
        return false;
    }

    *nspname = get_namespace_name((*pnform).pnnspid);
    if (*nspname).is_null() {
        let schemaid: Oid = (*pnform).pnnspid;

        pfree(*pubname as *mut c_void);
        ReleaseSysCache(tup);
        if !missing_ok {
            elog!(ERROR, "cache lookup failed for schema %u", schemaid);
        }
        return false;
    }

    ReleaseSysCache(tup);
    true
}

/*
 * getObjectDescription: build an object description for messages
 *
 * The result is a palloc'd string.  NULL is returned for an undefined
 * object if missing_ok is true, else an error is generated.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getObjectDescription(
    object: *const ObjectAddress,
    missing_ok: bool,
) -> *mut c_char {
    pg_func!(getObjectDescription);
    let mut buffer = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(buffer.as_mut_ptr());

    /* A "break" out of the C's switch leaves this block. */
    'switch: {
        match (*object).classId as c_int {
            RelationRelationId => {
                if (*object).objectSubId == 0 {
                    getRelationDescription(buffer.as_mut_ptr(), (*object).objectId, missing_ok);
                } else {
                    /* column, not whole relation */
                    let mut rel = MaybeUninit::<StringInfoData>::uninit();
                    let attname: *mut c_char = get_attname(
                        (*object).objectId,
                        (*object).objectSubId as AttrNumber,
                        missing_ok,
                    );

                    if attname.is_null() {
                        break 'switch;
                    }

                    initStringInfo(rel.as_mut_ptr());
                    getRelationDescription(rel.as_mut_ptr(), (*object).objectId, missing_ok);
                    /* translator: second %s is, e.g., "table %s" */
                    appendStringInfo!(
                        buffer.as_mut_ptr(),
                        _("column %s of %s"),
                        attname,
                        (*rel.as_ptr()).data
                    );
                    pfree((*rel.as_ptr()).data as *mut c_void);
                }
            }

            ProcedureRelationId => {
                let flags: uint16 = FORMAT_PROC_INVALID_AS_NULL as uint16;
                let proname: *mut c_char = format_procedure_extended((*object).objectId, flags);

                if proname.is_null() {
                    break 'switch;
                }

                appendStringInfo!(buffer.as_mut_ptr(), _("function %s"), proname);
            }

            TypeRelationId => {
                let flags: uint16 = FORMAT_TYPE_INVALID_AS_NULL as uint16;
                let typname: *mut c_char = format_type_extended((*object).objectId, -1, flags);

                if typname.is_null() {
                    break 'switch;
                }

                appendStringInfo!(buffer.as_mut_ptr(), _("type %s"), typname);
            }

            CastRelationId => {
                let castDesc: Relation;
                let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();
                let rcscan: SysScanDesc;
                let tup: HeapTuple;
                let castForm: Form_pg_cast;

                castDesc = table_open(CastRelationId as Oid, AccessShareLock);

                ScanKeyInit(
                    skey.as_mut_ptr().cast::<ScanKeyData>(),
                    Anum_pg_cast_oid as AttrNumber,
                    BTEqualStrategyNumber as StrategyNumber,
                    F_OIDEQ as RegProcedure,
                    ObjectIdGetDatum((*object).objectId),
                );

                rcscan = systable_beginscan(
                    castDesc,
                    CastOidIndexId as Oid,
                    true,
                    null_mut(),
                    1,
                    skey.as_mut_ptr().cast::<ScanKeyData>(),
                );

                tup = systable_getnext(rcscan);

                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "could not find tuple for cast %u",
                            (*object).objectId
                        );
                    }

                    systable_endscan(rcscan);
                    table_close(castDesc, AccessShareLock);
                    break 'switch;
                }

                castForm = GETSTRUCT(tup) as Form_pg_cast;

                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    _("cast from %s to %s"),
                    format_type_be((*castForm).castsource),
                    format_type_be((*castForm).casttarget)
                );

                systable_endscan(rcscan);
                table_close(castDesc, AccessShareLock);
            }

            CollationRelationId => {
                let collTup: HeapTuple;
                let coll: Form_pg_collation;
                let nspname: *mut c_char;

                collTup = SearchSysCache1(COLLOID, ObjectIdGetDatum((*object).objectId));
                if !HeapTupleIsValid(collTup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for collation %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }

                coll = GETSTRUCT(collTup) as Form_pg_collation;

                /* Qualify the name if not visible in search path */
                if CollationIsVisible((*object).objectId) {
                    nspname = null_mut();
                } else {
                    nspname = get_namespace_name((*coll).collnamespace);
                }

                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    _("collation %s"),
                    quote_qualified_identifier(nspname, NameStr(&raw const (*coll).collname))
                );
                ReleaseSysCache(collTup);
            }

            ConstraintRelationId => {
                let conTup: HeapTuple;
                let con: Form_pg_constraint;

                conTup = SearchSysCache1(CONSTROID, ObjectIdGetDatum((*object).objectId));
                if !HeapTupleIsValid(conTup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for constraint %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }

                con = GETSTRUCT(conTup) as Form_pg_constraint;

                if OidIsValid((*con).conrelid) {
                    let mut rel = MaybeUninit::<StringInfoData>::uninit();

                    initStringInfo(rel.as_mut_ptr());
                    getRelationDescription(rel.as_mut_ptr(), (*con).conrelid, false);
                    /* translator: second %s is, e.g., "table %s" */
                    appendStringInfo!(
                        buffer.as_mut_ptr(),
                        _("constraint %s on %s"),
                        NameStr(&raw const (*con).conname),
                        (*rel.as_ptr()).data
                    );
                    pfree((*rel.as_ptr()).data as *mut c_void);
                } else {
                    appendStringInfo!(
                        buffer.as_mut_ptr(),
                        _("constraint %s"),
                        NameStr(&raw const (*con).conname)
                    );
                }

                ReleaseSysCache(conTup);
            }

            ConversionRelationId => {
                let conTup: HeapTuple;
                let conv: Form_pg_conversion;
                let nspname: *mut c_char;

                conTup = SearchSysCache1(CONVOID, ObjectIdGetDatum((*object).objectId));
                if !HeapTupleIsValid(conTup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for conversion %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }

                conv = GETSTRUCT(conTup) as Form_pg_conversion;

                /* Qualify the name if not visible in search path */
                if ConversionIsVisible((*object).objectId) {
                    nspname = null_mut();
                } else {
                    nspname = get_namespace_name((*conv).connamespace);
                }

                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    _("conversion %s"),
                    quote_qualified_identifier(nspname, NameStr(&raw const (*conv).conname))
                );
                ReleaseSysCache(conTup);
            }

            AttrDefaultRelationId => {
                let colobject: ObjectAddress;

                colobject = GetAttrDefaultColumnAddress((*object).objectId);

                if !OidIsValid(colobject.objectId) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "could not find tuple for attrdef %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }

                /* translator: %s is typically "column %s of table %s" */
                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    _("default value for %s"),
                    getObjectDescription(&raw const colobject, false)
                );
            }

            LanguageRelationId => {
                let langname: *mut c_char = get_language_name((*object).objectId, missing_ok);

                if !langname.is_null() {
                    appendStringInfo!(
                        buffer.as_mut_ptr(),
                        _("language %s"),
                        get_language_name((*object).objectId, false)
                    );
                }
            }

            LargeObjectRelationId => {
                if !LargeObjectExists((*object).objectId) {
                    break 'switch;
                }
                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    _("large object %u"),
                    (*object).objectId
                );
            }

            OperatorRelationId => {
                let flags: uint16 = FORMAT_OPERATOR_INVALID_AS_NULL as uint16;
                let oprname: *mut c_char = format_operator_extended((*object).objectId, flags);

                if oprname.is_null() {
                    break 'switch;
                }

                appendStringInfo!(buffer.as_mut_ptr(), _("operator %s"), oprname);
            }

            OperatorClassRelationId => {
                let opcTup: HeapTuple;
                let opcForm: Form_pg_opclass;
                let amTup: HeapTuple;
                let amForm: Form_pg_am;
                let nspname: *mut c_char;

                opcTup = SearchSysCache1(CLAOID, ObjectIdGetDatum((*object).objectId));
                if !HeapTupleIsValid(opcTup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for opclass %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }

                opcForm = GETSTRUCT(opcTup) as Form_pg_opclass;

                amTup = SearchSysCache1(AMOID, ObjectIdGetDatum((*opcForm).opcmethod));
                if !HeapTupleIsValid(amTup) {
                    elog!(
                        ERROR,
                        "cache lookup failed for access method %u",
                        (*opcForm).opcmethod
                    );
                }
                amForm = GETSTRUCT(amTup) as Form_pg_am;

                /* Qualify the name if not visible in search path */
                if OpclassIsVisible((*object).objectId) {
                    nspname = null_mut();
                } else {
                    nspname = get_namespace_name((*opcForm).opcnamespace);
                }

                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    _("operator class %s for access method %s"),
                    quote_qualified_identifier(nspname, NameStr(&raw const (*opcForm).opcname)),
                    NameStr(&raw const (*amForm).amname)
                );

                ReleaseSysCache(amTup);
                ReleaseSysCache(opcTup);
            }

            OperatorFamilyRelationId => {
                getOpFamilyDescription(buffer.as_mut_ptr(), (*object).objectId, missing_ok);
            }

            AccessMethodRelationId => {
                let tup: HeapTuple;

                tup = SearchSysCache1(AMOID, ObjectIdGetDatum((*object).objectId));
                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for access method %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }

                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    _("access method %s"),
                    NameStr(&raw const (*(GETSTRUCT(tup) as Form_pg_am)).amname)
                );
                ReleaseSysCache(tup);
            }

            AccessMethodOperatorRelationId => {
                let amopDesc: Relation;
                let tup: HeapTuple;
                let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();
                let amscan: SysScanDesc;
                let amopForm: Form_pg_amop;
                let mut opfam = MaybeUninit::<StringInfoData>::uninit();

                amopDesc = table_open(AccessMethodOperatorRelationId as Oid, AccessShareLock);

                ScanKeyInit(
                    skey.as_mut_ptr().cast::<ScanKeyData>(),
                    Anum_pg_amop_oid as AttrNumber,
                    BTEqualStrategyNumber as StrategyNumber,
                    F_OIDEQ as RegProcedure,
                    ObjectIdGetDatum((*object).objectId),
                );

                amscan = systable_beginscan(
                    amopDesc,
                    AccessMethodOperatorOidIndexId as Oid,
                    true,
                    null_mut(),
                    1,
                    skey.as_mut_ptr().cast::<ScanKeyData>(),
                );

                tup = systable_getnext(amscan);

                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "could not find tuple for amop entry %u",
                            (*object).objectId
                        );
                    }

                    systable_endscan(amscan);
                    table_close(amopDesc, AccessShareLock);
                    break 'switch;
                }

                amopForm = GETSTRUCT(tup) as Form_pg_amop;

                initStringInfo(opfam.as_mut_ptr());
                getOpFamilyDescription(opfam.as_mut_ptr(), (*amopForm).amopfamily, false);

                /*
                 * We use FORMAT_TYPE_ALLOW_INVALID here so as not to fail
                 * completely if the type links are dangling, which is a form
                 * of catalog corruption that could occur due to old bugs.
                 */

                /*------
                translator: %d is the operator strategy (a number), the
                first two %s's are data type names, the third %s is the
                description of the operator family, and the last %s is the
                textual form of the operator with arguments.  */
                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    _("operator %d (%s, %s) of %s: %s"),
                    (*amopForm).amopstrategy as c_int,
                    format_type_extended(
                        (*amopForm).amoplefttype,
                        -1,
                        FORMAT_TYPE_ALLOW_INVALID as uint16
                    ),
                    format_type_extended(
                        (*amopForm).amoprighttype,
                        -1,
                        FORMAT_TYPE_ALLOW_INVALID as uint16
                    ),
                    (*opfam.as_ptr()).data,
                    format_operator((*amopForm).amopopr)
                );

                pfree((*opfam.as_ptr()).data as *mut c_void);

                systable_endscan(amscan);
                table_close(amopDesc, AccessShareLock);
            }

            AccessMethodProcedureRelationId => {
                let amprocDesc: Relation;
                let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();
                let amscan: SysScanDesc;
                let tup: HeapTuple;
                let amprocForm: Form_pg_amproc;
                let mut opfam = MaybeUninit::<StringInfoData>::uninit();

                amprocDesc = table_open(AccessMethodProcedureRelationId as Oid, AccessShareLock);

                ScanKeyInit(
                    skey.as_mut_ptr().cast::<ScanKeyData>(),
                    Anum_pg_amproc_oid as AttrNumber,
                    BTEqualStrategyNumber as StrategyNumber,
                    F_OIDEQ as RegProcedure,
                    ObjectIdGetDatum((*object).objectId),
                );

                amscan = systable_beginscan(
                    amprocDesc,
                    AccessMethodProcedureOidIndexId as Oid,
                    true,
                    null_mut(),
                    1,
                    skey.as_mut_ptr().cast::<ScanKeyData>(),
                );

                tup = systable_getnext(amscan);

                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "could not find tuple for amproc entry %u",
                            (*object).objectId
                        );
                    }

                    systable_endscan(amscan);
                    table_close(amprocDesc, AccessShareLock);
                    break 'switch;
                }

                amprocForm = GETSTRUCT(tup) as Form_pg_amproc;

                initStringInfo(opfam.as_mut_ptr());
                getOpFamilyDescription(opfam.as_mut_ptr(), (*amprocForm).amprocfamily, false);

                /*
                 * We use FORMAT_TYPE_ALLOW_INVALID here so as not to fail
                 * completely if the type links are dangling, which is a form
                 * of catalog corruption that could occur due to old bugs.
                 */

                /*------
                translator: %d is the function number, the first two %s's
                are data type names, the third %s is the description of the
                operator family, and the last %s is the textual form of the
                function with arguments.  */
                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    _("function %d (%s, %s) of %s: %s"),
                    (*amprocForm).amprocnum as c_int,
                    format_type_extended(
                        (*amprocForm).amproclefttype,
                        -1,
                        FORMAT_TYPE_ALLOW_INVALID as uint16
                    ),
                    format_type_extended(
                        (*amprocForm).amprocrighttype,
                        -1,
                        FORMAT_TYPE_ALLOW_INVALID as uint16
                    ),
                    (*opfam.as_ptr()).data,
                    format_procedure((*amprocForm).amproc)
                );

                pfree((*opfam.as_ptr()).data as *mut c_void);

                systable_endscan(amscan);
                table_close(amprocDesc, AccessShareLock);
            }

            RewriteRelationId => {
                let ruleDesc: Relation;
                let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();
                let rcscan: SysScanDesc;
                let tup: HeapTuple;
                let rule: Form_pg_rewrite;
                let mut rel = MaybeUninit::<StringInfoData>::uninit();

                ruleDesc = table_open(RewriteRelationId as Oid, AccessShareLock);

                ScanKeyInit(
                    skey.as_mut_ptr().cast::<ScanKeyData>(),
                    Anum_pg_rewrite_oid as AttrNumber,
                    BTEqualStrategyNumber as StrategyNumber,
                    F_OIDEQ as RegProcedure,
                    ObjectIdGetDatum((*object).objectId),
                );

                rcscan = systable_beginscan(
                    ruleDesc,
                    RewriteOidIndexId as Oid,
                    true,
                    null_mut(),
                    1,
                    skey.as_mut_ptr().cast::<ScanKeyData>(),
                );

                tup = systable_getnext(rcscan);

                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "could not find tuple for rule %u",
                            (*object).objectId
                        );
                    }

                    systable_endscan(rcscan);
                    table_close(ruleDesc, AccessShareLock);
                    break 'switch;
                }

                rule = GETSTRUCT(tup) as Form_pg_rewrite;

                initStringInfo(rel.as_mut_ptr());
                getRelationDescription(rel.as_mut_ptr(), (*rule).ev_class, false);

                /* translator: second %s is, e.g., "table %s" */
                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    _("rule %s on %s"),
                    NameStr(&raw const (*rule).rulename),
                    (*rel.as_ptr()).data
                );
                pfree((*rel.as_ptr()).data as *mut c_void);
                systable_endscan(rcscan);
                table_close(ruleDesc, AccessShareLock);
            }

            TriggerRelationId => {
                let trigDesc: Relation;
                let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();
                let tgscan: SysScanDesc;
                let tup: HeapTuple;
                let trig: Form_pg_trigger;
                let mut rel = MaybeUninit::<StringInfoData>::uninit();

                trigDesc = table_open(TriggerRelationId as Oid, AccessShareLock);

                ScanKeyInit(
                    skey.as_mut_ptr().cast::<ScanKeyData>(),
                    Anum_pg_trigger_oid as AttrNumber,
                    BTEqualStrategyNumber as StrategyNumber,
                    F_OIDEQ as RegProcedure,
                    ObjectIdGetDatum((*object).objectId),
                );

                tgscan = systable_beginscan(
                    trigDesc,
                    TriggerOidIndexId as Oid,
                    true,
                    null_mut(),
                    1,
                    skey.as_mut_ptr().cast::<ScanKeyData>(),
                );

                tup = systable_getnext(tgscan);

                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "could not find tuple for trigger %u",
                            (*object).objectId
                        );
                    }

                    systable_endscan(tgscan);
                    table_close(trigDesc, AccessShareLock);
                    break 'switch;
                }

                trig = GETSTRUCT(tup) as Form_pg_trigger;

                initStringInfo(rel.as_mut_ptr());
                getRelationDescription(rel.as_mut_ptr(), (*trig).tgrelid, false);

                /* translator: second %s is, e.g., "table %s" */
                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    _("trigger %s on %s"),
                    NameStr(&raw const (*trig).tgname),
                    (*rel.as_ptr()).data
                );
                pfree((*rel.as_ptr()).data as *mut c_void);
                systable_endscan(tgscan);
                table_close(trigDesc, AccessShareLock);
            }

            NamespaceRelationId => {
                let nspname: *mut c_char;

                nspname = get_namespace_name((*object).objectId);
                if nspname.is_null() {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for namespace %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }
                appendStringInfo!(buffer.as_mut_ptr(), _("schema %s"), nspname);
            }

            StatisticExtRelationId => {
                let stxTup: HeapTuple;
                let stxForm: Form_pg_statistic_ext;
                let nspname: *mut c_char;

                stxTup = SearchSysCache1(STATEXTOID, ObjectIdGetDatum((*object).objectId));
                if !HeapTupleIsValid(stxTup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "could not find tuple for statistics object %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }

                stxForm = GETSTRUCT(stxTup) as Form_pg_statistic_ext;

                /* Qualify the name if not visible in search path */
                if StatisticsObjIsVisible((*object).objectId) {
                    nspname = null_mut();
                } else {
                    nspname = get_namespace_name((*stxForm).stxnamespace);
                }

                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    _("statistics object %s"),
                    quote_qualified_identifier(nspname, NameStr(&raw const (*stxForm).stxname))
                );

                ReleaseSysCache(stxTup);
            }

            TSParserRelationId => {
                let tup: HeapTuple;
                let prsForm: Form_pg_ts_parser;
                let nspname: *mut c_char;

                tup = SearchSysCache1(TSPARSEROID, ObjectIdGetDatum((*object).objectId));
                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for text search parser %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }
                prsForm = GETSTRUCT(tup) as Form_pg_ts_parser;

                /* Qualify the name if not visible in search path */
                if TSParserIsVisible((*object).objectId) {
                    nspname = null_mut();
                } else {
                    nspname = get_namespace_name((*prsForm).prsnamespace);
                }

                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    _("text search parser %s"),
                    quote_qualified_identifier(nspname, NameStr(&raw const (*prsForm).prsname))
                );
                ReleaseSysCache(tup);
            }

            TSDictionaryRelationId => {
                let tup: HeapTuple;
                let dictForm: Form_pg_ts_dict;
                let nspname: *mut c_char;

                tup = SearchSysCache1(TSDICTOID, ObjectIdGetDatum((*object).objectId));
                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for text search dictionary %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }

                dictForm = GETSTRUCT(tup) as Form_pg_ts_dict;

                /* Qualify the name if not visible in search path */
                if TSDictionaryIsVisible((*object).objectId) {
                    nspname = null_mut();
                } else {
                    nspname = get_namespace_name((*dictForm).dictnamespace);
                }

                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    _("text search dictionary %s"),
                    quote_qualified_identifier(nspname, NameStr(&raw const (*dictForm).dictname))
                );
                ReleaseSysCache(tup);
            }

            TSTemplateRelationId => {
                let tup: HeapTuple;
                let tmplForm: Form_pg_ts_template;
                let nspname: *mut c_char;

                tup = SearchSysCache1(TSTEMPLATEOID, ObjectIdGetDatum((*object).objectId));
                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for text search template %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }

                tmplForm = GETSTRUCT(tup) as Form_pg_ts_template;

                /* Qualify the name if not visible in search path */
                if TSTemplateIsVisible((*object).objectId) {
                    nspname = null_mut();
                } else {
                    nspname = get_namespace_name((*tmplForm).tmplnamespace);
                }

                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    _("text search template %s"),
                    quote_qualified_identifier(nspname, NameStr(&raw const (*tmplForm).tmplname))
                );
                ReleaseSysCache(tup);
            }

            TSConfigRelationId => {
                let tup: HeapTuple;
                let cfgForm: Form_pg_ts_config;
                let nspname: *mut c_char;

                tup = SearchSysCache1(TSCONFIGOID, ObjectIdGetDatum((*object).objectId));
                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for text search configuration %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }

                cfgForm = GETSTRUCT(tup) as Form_pg_ts_config;

                /* Qualify the name if not visible in search path */
                if TSConfigIsVisible((*object).objectId) {
                    nspname = null_mut();
                } else {
                    nspname = get_namespace_name((*cfgForm).cfgnamespace);
                }

                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    _("text search configuration %s"),
                    quote_qualified_identifier(nspname, NameStr(&raw const (*cfgForm).cfgname))
                );
                ReleaseSysCache(tup);
            }

            AuthIdRelationId => {
                let username: *mut c_char = GetUserNameFromId((*object).objectId, missing_ok);

                if !username.is_null() {
                    appendStringInfo!(buffer.as_mut_ptr(), _("role %s"), username);
                }
            }

            AuthMemRelationId => {
                let amDesc: Relation;
                let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();
                let rcscan: SysScanDesc;
                let tup: HeapTuple;
                let amForm: Form_pg_auth_members;

                amDesc = table_open(AuthMemRelationId as Oid, AccessShareLock);

                ScanKeyInit(
                    skey.as_mut_ptr().cast::<ScanKeyData>(),
                    Anum_pg_auth_members_oid as AttrNumber,
                    BTEqualStrategyNumber as StrategyNumber,
                    F_OIDEQ as RegProcedure,
                    ObjectIdGetDatum((*object).objectId),
                );

                rcscan = systable_beginscan(
                    amDesc,
                    AuthMemOidIndexId as Oid,
                    true,
                    null_mut(),
                    1,
                    skey.as_mut_ptr().cast::<ScanKeyData>(),
                );

                tup = systable_getnext(rcscan);

                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "could not find tuple for role membership %u",
                            (*object).objectId
                        );
                    }

                    systable_endscan(rcscan);
                    table_close(amDesc, AccessShareLock);
                    break 'switch;
                }

                amForm = GETSTRUCT(tup) as Form_pg_auth_members;

                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    _("membership of role %s in role %s"),
                    GetUserNameFromId((*amForm).member, false),
                    GetUserNameFromId((*amForm).roleid, false)
                );

                systable_endscan(rcscan);
                table_close(amDesc, AccessShareLock);
            }

            DatabaseRelationId => {
                let datname: *mut c_char;

                datname = get_database_name((*object).objectId);
                if datname.is_null() {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for database %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }
                appendStringInfo!(buffer.as_mut_ptr(), _("database %s"), datname);
            }

            TableSpaceRelationId => {
                let tblspace: *mut c_char;

                tblspace = get_tablespace_name((*object).objectId);
                if tblspace.is_null() {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for tablespace %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }
                appendStringInfo!(buffer.as_mut_ptr(), _("tablespace %s"), tblspace);
            }

            ForeignDataWrapperRelationId => {
                let fdw: *mut ForeignDataWrapper;

                fdw = GetForeignDataWrapperExtended((*object).objectId, missing_ok as uint16);
                if !fdw.is_null() {
                    appendStringInfo!(
                        buffer.as_mut_ptr(),
                        _("foreign-data wrapper %s"),
                        (*fdw).fdwname
                    );
                }
            }

            ForeignServerRelationId => {
                let srv: *mut ForeignServer;

                srv = GetForeignServerExtended((*object).objectId, missing_ok as uint16);
                if !srv.is_null() {
                    appendStringInfo!(buffer.as_mut_ptr(), _("server %s"), (*srv).servername);
                }
            }

            UserMappingRelationId => {
                let tup: HeapTuple;
                let useid: Oid;
                let usename: *mut c_char;
                let umform: Form_pg_user_mapping;
                let srv: *mut ForeignServer;

                tup = SearchSysCache1(USERMAPPINGOID, ObjectIdGetDatum((*object).objectId));
                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for user mapping %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }

                umform = GETSTRUCT(tup) as Form_pg_user_mapping;
                useid = (*umform).umuser;
                srv = GetForeignServer((*umform).umserver);

                ReleaseSysCache(tup);

                if OidIsValid(useid) {
                    usename = GetUserNameFromId(useid, false);
                } else {
                    usename = c"public".as_ptr() as *mut c_char;
                }

                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    _("user mapping for %s on server %s"),
                    usename,
                    (*srv).servername
                );
            }

            DefaultAclRelationId => {
                let defaclrel: Relation;
                let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();
                let rcscan: SysScanDesc;
                let tup: HeapTuple;
                let defacl: Form_pg_default_acl;
                let rolename: *mut c_char;
                let nspname: *mut c_char;

                defaclrel = table_open(DefaultAclRelationId as Oid, AccessShareLock);

                ScanKeyInit(
                    skey.as_mut_ptr().cast::<ScanKeyData>(),
                    Anum_pg_default_acl_oid as AttrNumber,
                    BTEqualStrategyNumber as StrategyNumber,
                    F_OIDEQ as RegProcedure,
                    ObjectIdGetDatum((*object).objectId),
                );

                rcscan = systable_beginscan(
                    defaclrel,
                    DefaultAclOidIndexId as Oid,
                    true,
                    null_mut(),
                    1,
                    skey.as_mut_ptr().cast::<ScanKeyData>(),
                );

                tup = systable_getnext(rcscan);

                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "could not find tuple for default ACL %u",
                            (*object).objectId
                        );
                    }

                    systable_endscan(rcscan);
                    table_close(defaclrel, AccessShareLock);
                    break 'switch;
                }

                defacl = GETSTRUCT(tup) as Form_pg_default_acl;

                rolename = GetUserNameFromId((*defacl).defaclrole, false);

                if OidIsValid((*defacl).defaclnamespace) {
                    nspname = get_namespace_name((*defacl).defaclnamespace);
                } else {
                    nspname = null_mut();
                }

                match (*defacl).defaclobjtype as u8 {
                    DEFACLOBJ_RELATION => {
                        if !nspname.is_null() {
                            appendStringInfo!(
                                buffer.as_mut_ptr(),
                                _(
                                    "default privileges on new relations belonging to role %s in schema %s"
                                ),
                                rolename,
                                nspname
                            );
                        } else {
                            appendStringInfo!(
                                buffer.as_mut_ptr(),
                                _("default privileges on new relations belonging to role %s"),
                                rolename
                            );
                        }
                    }
                    DEFACLOBJ_SEQUENCE => {
                        if !nspname.is_null() {
                            appendStringInfo!(
                                buffer.as_mut_ptr(),
                                _(
                                    "default privileges on new sequences belonging to role %s in schema %s"
                                ),
                                rolename,
                                nspname
                            );
                        } else {
                            appendStringInfo!(
                                buffer.as_mut_ptr(),
                                _("default privileges on new sequences belonging to role %s"),
                                rolename
                            );
                        }
                    }
                    DEFACLOBJ_FUNCTION => {
                        if !nspname.is_null() {
                            appendStringInfo!(
                                buffer.as_mut_ptr(),
                                _(
                                    "default privileges on new functions belonging to role %s in schema %s"
                                ),
                                rolename,
                                nspname
                            );
                        } else {
                            appendStringInfo!(
                                buffer.as_mut_ptr(),
                                _("default privileges on new functions belonging to role %s"),
                                rolename
                            );
                        }
                    }
                    DEFACLOBJ_TYPE => {
                        if !nspname.is_null() {
                            appendStringInfo!(
                                buffer.as_mut_ptr(),
                                _(
                                    "default privileges on new types belonging to role %s in schema %s"
                                ),
                                rolename,
                                nspname
                            );
                        } else {
                            appendStringInfo!(
                                buffer.as_mut_ptr(),
                                _("default privileges on new types belonging to role %s"),
                                rolename
                            );
                        }
                    }
                    DEFACLOBJ_NAMESPACE => {
                        Assert!(nspname.is_null());
                        appendStringInfo!(
                            buffer.as_mut_ptr(),
                            _("default privileges on new schemas belonging to role %s"),
                            rolename
                        );
                    }
                    DEFACLOBJ_LARGEOBJECT => {
                        Assert!(nspname.is_null());
                        appendStringInfo!(
                            buffer.as_mut_ptr(),
                            _("default privileges on new large objects belonging to role %s"),
                            rolename
                        );
                    }
                    _ => {
                        /* shouldn't get here */
                        if !nspname.is_null() {
                            appendStringInfo!(
                                buffer.as_mut_ptr(),
                                _("default privileges belonging to role %s in schema %s"),
                                rolename,
                                nspname
                            );
                        } else {
                            appendStringInfo!(
                                buffer.as_mut_ptr(),
                                _("default privileges belonging to role %s"),
                                rolename
                            );
                        }
                    }
                }

                systable_endscan(rcscan);
                table_close(defaclrel, AccessShareLock);
            }

            ExtensionRelationId => {
                let extname: *mut c_char;

                extname = get_extension_name((*object).objectId);
                if extname.is_null() {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for extension %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }
                appendStringInfo!(buffer.as_mut_ptr(), _("extension %s"), extname);
            }

            EventTriggerRelationId => {
                let tup: HeapTuple;

                tup = SearchSysCache1(EVENTTRIGGEROID, ObjectIdGetDatum((*object).objectId));
                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for event trigger %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }
                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    _("event trigger %s"),
                    NameStr(&raw const (*(GETSTRUCT(tup) as Form_pg_event_trigger)).evtname)
                );
                ReleaseSysCache(tup);
            }

            ParameterAclRelationId => {
                let tup: HeapTuple;
                let nameDatum: Datum;
                let parname: *mut c_char;

                tup = SearchSysCache1(PARAMETERACLOID, ObjectIdGetDatum((*object).objectId));
                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for parameter ACL %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }
                nameDatum = SysCacheGetAttrNotNull(
                    PARAMETERACLOID,
                    tup,
                    Anum_pg_parameter_acl_parname as AttrNumber,
                );
                parname = TextDatumGetCString(nameDatum);
                appendStringInfo!(buffer.as_mut_ptr(), _("parameter %s"), parname);
                ReleaseSysCache(tup);
            }

            PolicyRelationId => {
                let policy_rel: Relation;
                let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();
                let sscan: SysScanDesc;
                let tuple: HeapTuple;
                let form_policy: Form_pg_policy;
                let mut rel = MaybeUninit::<StringInfoData>::uninit();

                policy_rel = table_open(PolicyRelationId as Oid, AccessShareLock);

                ScanKeyInit(
                    skey.as_mut_ptr().cast::<ScanKeyData>(),
                    Anum_pg_policy_oid as AttrNumber,
                    BTEqualStrategyNumber as StrategyNumber,
                    F_OIDEQ as RegProcedure,
                    ObjectIdGetDatum((*object).objectId),
                );

                sscan = systable_beginscan(
                    policy_rel,
                    PolicyOidIndexId as Oid,
                    true,
                    null_mut(),
                    1,
                    skey.as_mut_ptr().cast::<ScanKeyData>(),
                );

                tuple = systable_getnext(sscan);

                if !HeapTupleIsValid(tuple) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "could not find tuple for policy %u",
                            (*object).objectId
                        );
                    }

                    systable_endscan(sscan);
                    table_close(policy_rel, AccessShareLock);
                    break 'switch;
                }

                form_policy = GETSTRUCT(tuple) as Form_pg_policy;

                initStringInfo(rel.as_mut_ptr());
                getRelationDescription(rel.as_mut_ptr(), (*form_policy).polrelid, false);

                /* translator: second %s is, e.g., "table %s" */
                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    _("policy %s on %s"),
                    NameStr(&raw const (*form_policy).polname),
                    (*rel.as_ptr()).data
                );
                pfree((*rel.as_ptr()).data as *mut c_void);
                systable_endscan(sscan);
                table_close(policy_rel, AccessShareLock);
            }

            PublicationRelationId => {
                let pubname: *mut c_char = get_publication_name((*object).objectId, missing_ok);

                if !pubname.is_null() {
                    appendStringInfo!(buffer.as_mut_ptr(), _("publication %s"), pubname);
                }
            }

            PublicationNamespaceRelationId => {
                let mut pubname: *mut c_char = null_mut();
                let mut nspname: *mut c_char = null_mut();

                if !getPublicationSchemaInfo(object, missing_ok, &raw mut pubname, &raw mut nspname)
                {
                    break 'switch;
                }

                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    _("publication of schema %s in publication %s"),
                    nspname,
                    pubname
                );
                pfree(pubname as *mut c_void);
                pfree(nspname as *mut c_void);
            }

            PublicationRelRelationId => {
                let tup: HeapTuple;
                let pubname: *mut c_char;
                let prform: Form_pg_publication_rel;
                let mut rel = MaybeUninit::<StringInfoData>::uninit();

                tup = SearchSysCache1(PUBLICATIONREL, ObjectIdGetDatum((*object).objectId));
                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for publication table %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }

                prform = GETSTRUCT(tup) as Form_pg_publication_rel;
                pubname = get_publication_name((*prform).prpubid, false);

                initStringInfo(rel.as_mut_ptr());
                getRelationDescription(rel.as_mut_ptr(), (*prform).prrelid, false);

                if (*prform).prexcept {
                    /* translator: first %s is, e.g., "table %s" */
                    appendStringInfo!(
                        buffer.as_mut_ptr(),
                        _("exclusion of %s from publication %s"),
                        (*rel.as_ptr()).data,
                        pubname
                    );
                } else {
                    /* translator: first %s is, e.g., "table %s" */
                    appendStringInfo!(
                        buffer.as_mut_ptr(),
                        _("publication of %s in publication %s"),
                        (*rel.as_ptr()).data,
                        pubname
                    );
                }
                pfree((*rel.as_ptr()).data as *mut c_void);
                ReleaseSysCache(tup);
            }

            SubscriptionRelationId => {
                let subname: *mut c_char = get_subscription_name((*object).objectId, missing_ok);

                if !subname.is_null() {
                    appendStringInfo!(buffer.as_mut_ptr(), _("subscription %s"), subname);
                }
            }

            TransformRelationId => {
                let trfTup: HeapTuple;
                let trfForm: Form_pg_transform;

                trfTup = SearchSysCache1(TRFOID, ObjectIdGetDatum((*object).objectId));
                if !HeapTupleIsValid(trfTup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "could not find tuple for transform %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }

                trfForm = GETSTRUCT(trfTup) as Form_pg_transform;

                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    _("transform for %s language %s"),
                    format_type_be((*trfForm).trftype),
                    get_language_name((*trfForm).trflang, false)
                );

                ReleaseSysCache(trfTup);
            }

            _ => {
                elog!(ERROR, "unsupported object class: %u", (*object).classId);
            }
        }
    }

    /* an empty buffer is equivalent to no object found */
    if (*buffer.as_ptr()).len == 0 {
        return null_mut();
    }

    (*buffer.as_ptr()).data
}

/*
 * getObjectDescriptionOids: as above, except the object is specified by Oids
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getObjectDescriptionOids(classid: Oid, objid: Oid) -> *mut c_char {
    let mut address: ObjectAddress = zeroed(); /* uninitialized in the C */

    address.classId = classid;
    address.objectId = objid;
    address.objectSubId = 0;

    getObjectDescription(&raw const address, false)
}

/*
 * subroutine for getObjectDescription: describe a relation
 *
 * The result is appended to "buffer".
 */
unsafe fn getRelationDescription(buffer: StringInfo, relid: Oid, missing_ok: bool) {
    pg_func!(getRelationDescription);
    let relTup: HeapTuple;
    let relForm: Form_pg_class;
    let nspname: *mut c_char;
    let relname: *mut c_char;

    relTup = SearchSysCache1(RELOID, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(relTup) {
        if !missing_ok {
            elog!(ERROR, "cache lookup failed for relation %u", relid);
        }
        return;
    }
    relForm = GETSTRUCT(relTup) as Form_pg_class;

    /* Qualify the name if not visible in search path */
    if RelationIsVisible(relid) {
        nspname = null_mut();
    } else {
        nspname = get_namespace_name((*relForm).relnamespace);
    }

    relname = quote_qualified_identifier(nspname, NameStr(&raw const (*relForm).relname));

    match (*relForm).relkind as u8 {
        RELKIND_RELATION | RELKIND_PARTITIONED_TABLE => {
            appendStringInfo!(buffer, _("table %s"), relname);
        }
        RELKIND_INDEX | RELKIND_PARTITIONED_INDEX => {
            appendStringInfo!(buffer, _("index %s"), relname);
        }
        RELKIND_SEQUENCE => {
            appendStringInfo!(buffer, _("sequence %s"), relname);
        }
        RELKIND_TOASTVALUE => {
            appendStringInfo!(buffer, _("toast table %s"), relname);
        }
        RELKIND_VIEW => {
            appendStringInfo!(buffer, _("view %s"), relname);
        }
        RELKIND_MATVIEW => {
            appendStringInfo!(buffer, _("materialized view %s"), relname);
        }
        RELKIND_COMPOSITE_TYPE => {
            appendStringInfo!(buffer, _("composite type %s"), relname);
        }
        RELKIND_FOREIGN_TABLE => {
            appendStringInfo!(buffer, _("foreign table %s"), relname);
        }
        _ => {
            /* shouldn't get here */
            appendStringInfo!(buffer, _("relation %s"), relname);
        }
    }

    ReleaseSysCache(relTup);
}

/*
 * subroutine for getObjectDescription: describe an operator family
 */
unsafe fn getOpFamilyDescription(buffer: StringInfo, opfid: Oid, missing_ok: bool) {
    pg_func!(getOpFamilyDescription);
    let opfTup: HeapTuple;
    let opfForm: Form_pg_opfamily;
    let amTup: HeapTuple;
    let amForm: Form_pg_am;
    let nspname: *mut c_char;

    opfTup = SearchSysCache1(OPFAMILYOID, ObjectIdGetDatum(opfid));
    if !HeapTupleIsValid(opfTup) {
        if !missing_ok {
            elog!(ERROR, "cache lookup failed for opfamily %u", opfid);
        }
        return;
    }
    opfForm = GETSTRUCT(opfTup) as Form_pg_opfamily;

    amTup = SearchSysCache1(AMOID, ObjectIdGetDatum((*opfForm).opfmethod));
    if !HeapTupleIsValid(amTup) {
        elog!(
            ERROR,
            "cache lookup failed for access method %u",
            (*opfForm).opfmethod
        );
    }
    amForm = GETSTRUCT(amTup) as Form_pg_am;

    /* Qualify the name if not visible in search path */
    if OpfamilyIsVisible(opfid) {
        nspname = null_mut();
    } else {
        nspname = get_namespace_name((*opfForm).opfnamespace);
    }

    appendStringInfo!(
        buffer,
        _("operator family %s for access method %s"),
        quote_qualified_identifier(nspname, NameStr(&raw const (*opfForm).opfname)),
        NameStr(&raw const (*amForm).amname)
    );

    ReleaseSysCache(amTup);
    ReleaseSysCache(opfTup);
}

/*
 * SQL-level callable version of getObjectDescription
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_describe_object(fcinfo: FunctionCallInfo) -> Datum {
    let classid: Oid = PG_GETARG_OID(fcinfo, 0);
    let objid: Oid = PG_GETARG_OID(fcinfo, 1);
    let objsubid: int32 = PG_GETARG_INT32(fcinfo, 2);
    let description: *mut c_char;
    let mut address: ObjectAddress = zeroed(); /* uninitialized in the C */

    /* for "pinned" items in pg_depend, return null */
    if !OidIsValid(classid) && !OidIsValid(objid) {
        PG_RETURN_NULL!(fcinfo);
    }

    address.classId = classid;
    address.objectId = objid;
    address.objectSubId = objsubid;

    description = getObjectDescription(&raw const address, true);

    if description.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    PointerGetDatum(cstring_to_text(description))
}

/*
 * SQL-level callable function to obtain object type + identity
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_identify_object(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_identify_object);
    let classid: Oid = PG_GETARG_OID(fcinfo, 0);
    let objid: Oid = PG_GETARG_OID(fcinfo, 1);
    let objsubid: int32 = PG_GETARG_INT32(fcinfo, 2);
    let mut schema_oid: Oid = InvalidOid;
    let mut objname: *const c_char = null();
    let objidentity: *mut c_char;
    let mut address: ObjectAddress = zeroed(); /* uninitialized in the C */
    let mut values: [Datum; 4] = [0; 4];
    let mut nulls: [bool; 4] = [false; 4];
    let mut tupdesc: TupleDesc = null_mut();
    let htup: HeapTuple;

    address.classId = classid;
    address.objectId = objid;
    address.objectSubId = objsubid;

    if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
        elog!(ERROR, "return type must be a row type");
    }

    if is_objectclass_supported(address.classId) {
        let objtup: HeapTuple;
        let catalog: Relation = table_open(address.classId, AccessShareLock);

        objtup = get_catalog_object_by_oid(
            catalog,
            get_object_attnum_oid(address.classId),
            address.objectId,
        );
        if !objtup.is_null() {
            let mut isnull: bool = false;
            let nspAttnum: AttrNumber;
            let nameAttnum: AttrNumber;

            nspAttnum = get_object_attnum_namespace(address.classId);
            if nspAttnum != InvalidAttrNumber as AttrNumber {
                schema_oid = DatumGetObjectId(heap_getattr(
                    objtup,
                    nspAttnum as c_int,
                    RelationGetDescr(catalog),
                    &raw mut isnull,
                ));
                if isnull {
                    elog!(
                        ERROR,
                        "invalid null namespace in object %u/%u/%d",
                        address.classId,
                        address.objectId,
                        address.objectSubId
                    );
                }
            }

            /*
             * We only return the object name if it can be used (together with
             * the schema name, if any) as a unique identifier.
             */
            if get_object_namensp_unique(address.classId) {
                nameAttnum = get_object_attnum_name(address.classId);
                if nameAttnum != InvalidAttrNumber as AttrNumber {
                    let nameDatum: Datum;

                    nameDatum = heap_getattr(
                        objtup,
                        nameAttnum as c_int,
                        RelationGetDescr(catalog),
                        &raw mut isnull,
                    );
                    if isnull {
                        elog!(
                            ERROR,
                            "invalid null name in object %u/%u/%d",
                            address.classId,
                            address.objectId,
                            address.objectSubId
                        );
                    }
                    objname = quote_identifier(NameStr(DatumGetName(nameDatum)));
                }
            }
        }

        table_close(catalog, AccessShareLock);
    }

    /* object type, which can never be NULL */
    values[0] = CStringGetTextDatum(getObjectTypeDescription(&raw const address, true));
    nulls[0] = false;

    /*
     * Before doing anything, extract the object identity.  If the identity
     * could not be found, set all the fields except the object type to NULL.
     */
    objidentity = getObjectIdentity(&raw const address, true);

    /* schema name */
    nulls[1] = true;
    if OidIsValid(schema_oid) && !objidentity.is_null() {
        let nspname: *mut c_char = get_namespace_name(schema_oid);

        /* The schema may have been dropped concurrently; report it as NULL */
        if !nspname.is_null() {
            values[1] = CStringGetTextDatum(quote_identifier(nspname));
            nulls[1] = false;
        }
    }

    /* object name */
    if !objname.is_null() && !objidentity.is_null() {
        values[2] = CStringGetTextDatum(objname);
        nulls[2] = false;
    } else {
        nulls[2] = true;
    }

    /* object identity */
    if !objidentity.is_null() {
        values[3] = CStringGetTextDatum(objidentity);
        nulls[3] = false;
    } else {
        nulls[3] = true;
    }

    htup = heap_form_tuple(tupdesc, values.as_mut_ptr(), nulls.as_mut_ptr());

    HeapTupleGetDatum(htup)
}

/*
 * SQL-level callable function to obtain object type + identity
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_identify_object_as_address(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_identify_object_as_address);
    let classid: Oid = PG_GETARG_OID(fcinfo, 0);
    let objid: Oid = PG_GETARG_OID(fcinfo, 1);
    let objsubid: int32 = PG_GETARG_INT32(fcinfo, 2);
    let mut address: ObjectAddress = zeroed(); /* uninitialized in the C */
    let identity: *mut c_char;
    let mut names: *mut List = NIL;
    let mut args: *mut List = NIL;
    let mut values: [Datum; 3] = [0; 3];
    let mut nulls: [bool; 3] = [false; 3];
    let mut tupdesc: TupleDesc = null_mut();
    let htup: HeapTuple;

    address.classId = classid;
    address.objectId = objid;
    address.objectSubId = objsubid;

    if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
        elog!(ERROR, "return type must be a row type");
    }

    /* object type, which can never be NULL */
    values[0] = CStringGetTextDatum(getObjectTypeDescription(&raw const address, true));
    nulls[0] = false;

    /* object identity */
    identity = getObjectIdentityParts(&raw const address, &raw mut names, &raw mut args, true);
    if identity.is_null() {
        nulls[1] = true;
        nulls[2] = true;
    } else {
        pfree(identity as *mut c_void);

        /* object_names */
        if names != NIL {
            values[1] = PointerGetDatum(strlist_to_textarray(names));
        } else {
            values[1] = PointerGetDatum(construct_empty_array(TEXTOID as Oid));
        }
        nulls[1] = false;

        /* object_args */
        if !args.is_null() {
            values[2] = PointerGetDatum(strlist_to_textarray(args));
        } else {
            values[2] = PointerGetDatum(construct_empty_array(TEXTOID as Oid));
        }
        nulls[2] = false;
    }

    htup = heap_form_tuple(tupdesc, values.as_mut_ptr(), nulls.as_mut_ptr());

    HeapTupleGetDatum(htup)
}

/*
 * SQL-level callable function to obtain the ACL of a specified object, given
 * its catalog OID, object OID and sub-object ID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_acl(fcinfo: FunctionCallInfo) -> Datum {
    let classId: Oid = PG_GETARG_OID(fcinfo, 0);
    let objectId: Oid = PG_GETARG_OID(fcinfo, 1);
    let objsubid: int32 = PG_GETARG_INT32(fcinfo, 2);
    let catalogId: Oid;
    let Anum_acl: AttrNumber;
    let datum: Datum;
    let mut isnull: bool = false;
    let tup: HeapTuple;

    /* for "pinned" items in pg_depend, return null */
    if !OidIsValid(classId) && !OidIsValid(objectId) {
        PG_RETURN_NULL!(fcinfo);
    }

    /* for large objects, the catalog to look at is pg_largeobject_metadata */
    catalogId = if classId == LargeObjectRelationId as Oid {
        LargeObjectMetadataRelationId as Oid
    } else {
        classId
    };
    Anum_acl = get_object_attnum_acl(catalogId);

    /* return NULL if no ACL field for this catalog */
    if Anum_acl == InvalidAttrNumber as AttrNumber {
        PG_RETURN_NULL!(fcinfo);
    }

    /*
     * If dealing with a relation's attribute (objsubid is set), the ACL is
     * retrieved from pg_attribute.
     */
    if classId == RelationRelationId as Oid && objsubid != 0 {
        let attnum: AttrNumber = objsubid as AttrNumber;

        tup = SearchSysCacheCopyAttNum(objectId, attnum);

        if !HeapTupleIsValid(tup) {
            PG_RETURN_NULL!(fcinfo);
        }

        datum = SysCacheGetAttr(
            ATTNUM,
            tup,
            Anum_pg_attribute_attacl as AttrNumber,
            &raw mut isnull,
        );
    } else {
        let rel: Relation;

        rel = table_open(catalogId, AccessShareLock);

        tup = get_catalog_object_by_oid(rel, get_object_attnum_oid(catalogId), objectId);
        if !HeapTupleIsValid(tup) {
            table_close(rel, AccessShareLock);
            PG_RETURN_NULL!(fcinfo);
        }

        datum = heap_getattr(
            tup,
            Anum_acl as c_int,
            RelationGetDescr(rel),
            &raw mut isnull,
        );
        table_close(rel, AccessShareLock);
    }

    if isnull {
        PG_RETURN_NULL!(fcinfo);
    }

    datum
}

/*
 * Return a palloc'ed string that describes the type of object that the
 * passed address is for.
 *
 * Keep ObjectTypeMap in sync with this.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getObjectTypeDescription(
    object: *const ObjectAddress,
    missing_ok: bool,
) -> *mut c_char {
    pg_func!(getObjectTypeDescription);
    let mut buffer = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(buffer.as_mut_ptr());

    match (*object).classId as c_int {
        RelationRelationId => {
            getRelationTypeDescription(
                buffer.as_mut_ptr(),
                (*object).objectId,
                (*object).objectSubId,
                missing_ok,
            );
        }

        ProcedureRelationId => {
            getProcedureTypeDescription(buffer.as_mut_ptr(), (*object).objectId, missing_ok);
        }

        TypeRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"type".as_ptr());
        }

        CastRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"cast".as_ptr());
        }

        CollationRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"collation".as_ptr());
        }

        ConstraintRelationId => {
            getConstraintTypeDescription(buffer.as_mut_ptr(), (*object).objectId, missing_ok);
        }

        ConversionRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"conversion".as_ptr());
        }

        AttrDefaultRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"default value".as_ptr());
        }

        LanguageRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"language".as_ptr());
        }

        LargeObjectRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"large object".as_ptr());
        }

        OperatorRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"operator".as_ptr());
        }

        OperatorClassRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"operator class".as_ptr());
        }

        OperatorFamilyRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"operator family".as_ptr());
        }

        AccessMethodRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"access method".as_ptr());
        }

        AccessMethodOperatorRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"operator of access method".as_ptr());
        }

        AccessMethodProcedureRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"function of access method".as_ptr());
        }

        RewriteRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"rule".as_ptr());
        }

        TriggerRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"trigger".as_ptr());
        }

        NamespaceRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"schema".as_ptr());
        }

        StatisticExtRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"statistics object".as_ptr());
        }

        TSParserRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"text search parser".as_ptr());
        }

        TSDictionaryRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"text search dictionary".as_ptr());
        }

        TSTemplateRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"text search template".as_ptr());
        }

        TSConfigRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"text search configuration".as_ptr());
        }

        AuthIdRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"role".as_ptr());
        }

        AuthMemRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"role membership".as_ptr());
        }

        DatabaseRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"database".as_ptr());
        }

        TableSpaceRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"tablespace".as_ptr());
        }

        ForeignDataWrapperRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"foreign-data wrapper".as_ptr());
        }

        ForeignServerRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"server".as_ptr());
        }

        UserMappingRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"user mapping".as_ptr());
        }

        DefaultAclRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"default acl".as_ptr());
        }

        ExtensionRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"extension".as_ptr());
        }

        EventTriggerRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"event trigger".as_ptr());
        }

        ParameterAclRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"parameter ACL".as_ptr());
        }

        PolicyRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"policy".as_ptr());
        }

        PublicationRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"publication".as_ptr());
        }

        PublicationNamespaceRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"publication namespace".as_ptr());
        }

        PublicationRelRelationId => {
            getPublicationRelationTypeDescription(
                buffer.as_mut_ptr(),
                (*object).objectId,
                missing_ok,
            );
        }

        SubscriptionRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"subscription".as_ptr());
        }

        TransformRelationId => {
            appendStringInfoString(buffer.as_mut_ptr(), c"transform".as_ptr());
        }

        _ => {
            elog!(ERROR, "unsupported object class: %u", (*object).classId);
        }
    }

    /* the result can never be empty */
    Assert!((*buffer.as_ptr()).len > 0);

    (*buffer.as_ptr()).data
}

/*
 * subroutine for getObjectTypeDescription: describe a relation type
 */
unsafe fn getRelationTypeDescription(
    buffer: StringInfo,
    relid: Oid,
    objectSubId: int32,
    missing_ok: bool,
) {
    pg_func!(getRelationTypeDescription);
    let relTup: HeapTuple;
    let relForm: Form_pg_class;

    relTup = SearchSysCache1(RELOID, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(relTup) {
        if !missing_ok {
            elog!(ERROR, "cache lookup failed for relation %u", relid);
        }

        /* fallback to "relation" for an undefined object */
        appendStringInfoString(buffer, c"relation".as_ptr());
        return;
    }
    relForm = GETSTRUCT(relTup) as Form_pg_class;

    match (*relForm).relkind as u8 {
        RELKIND_RELATION | RELKIND_PARTITIONED_TABLE => {
            appendStringInfoString(buffer, c"table".as_ptr());
        }
        RELKIND_INDEX | RELKIND_PARTITIONED_INDEX => {
            appendStringInfoString(buffer, c"index".as_ptr());
        }
        RELKIND_SEQUENCE => {
            appendStringInfoString(buffer, c"sequence".as_ptr());
        }
        RELKIND_TOASTVALUE => {
            appendStringInfoString(buffer, c"toast table".as_ptr());
        }
        RELKIND_VIEW => {
            appendStringInfoString(buffer, c"view".as_ptr());
        }
        RELKIND_MATVIEW => {
            appendStringInfoString(buffer, c"materialized view".as_ptr());
        }
        RELKIND_COMPOSITE_TYPE => {
            appendStringInfoString(buffer, c"composite type".as_ptr());
        }
        RELKIND_FOREIGN_TABLE => {
            appendStringInfoString(buffer, c"foreign table".as_ptr());
        }
        _ => {
            /* shouldn't get here */
            appendStringInfoString(buffer, c"relation".as_ptr());
        }
    }

    if objectSubId != 0 {
        appendStringInfoString(buffer, c" column".as_ptr());
    }

    ReleaseSysCache(relTup);
}

/*
 * subroutine for getObjectTypeDescription: describe a constraint type
 */
unsafe fn getConstraintTypeDescription(buffer: StringInfo, constroid: Oid, missing_ok: bool) {
    pg_func!(getConstraintTypeDescription);
    let constrRel: Relation;
    let constrTup: HeapTuple;
    let constrForm: Form_pg_constraint;

    constrRel = table_open(ConstraintRelationId as Oid, AccessShareLock);
    constrTup =
        get_catalog_object_by_oid(constrRel, Anum_pg_constraint_oid as AttrNumber, constroid);
    if !HeapTupleIsValid(constrTup) {
        if !missing_ok {
            elog!(ERROR, "cache lookup failed for constraint %u", constroid);
        }

        table_close(constrRel, AccessShareLock);

        /* fallback to "constraint" for an undefined object */
        appendStringInfoString(buffer, c"constraint".as_ptr());
        return;
    }

    constrForm = GETSTRUCT(constrTup) as Form_pg_constraint;

    if OidIsValid((*constrForm).conrelid) {
        appendStringInfoString(buffer, c"table constraint".as_ptr());
    } else if OidIsValid((*constrForm).contypid) {
        appendStringInfoString(buffer, c"domain constraint".as_ptr());
    } else {
        elog!(ERROR, "invalid constraint %u", (*constrForm).oid);
    }

    table_close(constrRel, AccessShareLock);
}

/*
 * subroutine for getObjectTypeDescription: describe a procedure type
 */
unsafe fn getProcedureTypeDescription(buffer: StringInfo, procid: Oid, missing_ok: bool) {
    pg_func!(getProcedureTypeDescription);
    let procTup: HeapTuple;
    let procForm: Form_pg_proc;

    procTup = SearchSysCache1(PROCOID, ObjectIdGetDatum(procid));
    if !HeapTupleIsValid(procTup) {
        if !missing_ok {
            elog!(ERROR, "cache lookup failed for procedure %u", procid);
        }

        /* fallback to "procedure" for an undefined object */
        appendStringInfoString(buffer, c"routine".as_ptr());
        return;
    }
    procForm = GETSTRUCT(procTup) as Form_pg_proc;

    if (*procForm).prokind == PROKIND_AGGREGATE as c_char {
        appendStringInfoString(buffer, c"aggregate".as_ptr());
    } else if (*procForm).prokind == PROKIND_PROCEDURE as c_char {
        appendStringInfoString(buffer, c"procedure".as_ptr());
    } else {
        /* function or window function */
        appendStringInfoString(buffer, c"function".as_ptr());
    }

    ReleaseSysCache(procTup);
}

/*
 * subroutine for getObjectTypeDescription: describe a publication relation
 *
 * Appends "publication excluded relation" for EXCEPT entries, or
 * "publication relation" for published relations, to buffer.
 */
unsafe fn getPublicationRelationTypeDescription(
    buffer: StringInfo,
    pubreloid: Oid,
    missing_ok: bool,
) {
    pg_func!(getPublicationRelationTypeDescription);
    let tup: HeapTuple;
    let prform: Form_pg_publication_rel;

    tup = SearchSysCache1(PUBLICATIONREL, ObjectIdGetDatum(pubreloid));
    if !HeapTupleIsValid(tup) {
        if !missing_ok {
            elog!(
                ERROR,
                "cache lookup failed for publication table %u",
                pubreloid
            );
        }

        /* fallback to "publication relation" for an undefined object */
        appendStringInfoString(buffer, c"publication relation".as_ptr());
        return;
    }

    prform = GETSTRUCT(tup) as Form_pg_publication_rel;

    if (*prform).prexcept {
        appendStringInfoString(buffer, c"publication excluded relation".as_ptr());
    } else {
        appendStringInfoString(buffer, c"publication relation".as_ptr());
    }

    ReleaseSysCache(tup);
}

/*
 * Obtain a given object's identity, as a palloc'ed string.
 *
 * This is for machine consumption, so it's not translated.  All elements are
 * schema-qualified when appropriate.  Returns NULL if the object could not
 * be found.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getObjectIdentity(
    object: *const ObjectAddress,
    missing_ok: bool,
) -> *mut c_char {
    getObjectIdentityParts(object, null_mut(), null_mut(), missing_ok)
}

/*
 * As above, but more detailed.
 *
 * There are two sets of return values: the identity itself as a palloc'd
 * string is returned.  objname and objargs, if not NULL, are output parameters
 * that receive lists of C-strings that are useful to give back to
 * get_object_address() to reconstruct the ObjectAddress.  Returns NULL if
 * the object could not be found.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getObjectIdentityParts(
    object: *const ObjectAddress,
    objname: *mut *mut List,
    objargs: *mut *mut List,
    missing_ok: bool,
) -> *mut c_char {
    pg_func!(getObjectIdentityParts);
    let mut buffer = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(buffer.as_mut_ptr());

    /*
     * Make sure that both objname and objargs were passed, or none was; and
     * initialize them to empty lists.  For objname this is useless because it
     * will be initialized in all cases inside the switch; but we do it anyway
     * so that we can test below that no branch leaves it unset.
     */
    Assert!((!objname.is_null()) == (!objargs.is_null()));
    if !objname.is_null() {
        *objname = NIL;
        *objargs = NIL;
    }

    /* A "break" out of the C's switch leaves this block. */
    'switch: {
        match (*object).classId as c_int {
            RelationRelationId => {
                let mut attr: *mut c_char = null_mut();

                /*
                 * Check for the attribute first, so as if it is missing we
                 * can skip the entire relation description.
                 */
                if (*object).objectSubId != 0 {
                    attr = get_attname(
                        (*object).objectId,
                        (*object).objectSubId as AttrNumber,
                        missing_ok,
                    );

                    if missing_ok && attr.is_null() {
                        break 'switch;
                    }
                }

                getRelationIdentity(buffer.as_mut_ptr(), (*object).objectId, objname, missing_ok);
                if !objname.is_null() && *objname == NIL {
                    break 'switch;
                }

                if !attr.is_null() {
                    appendStringInfo!(buffer.as_mut_ptr(), ".%s", quote_identifier(attr));
                    if !objname.is_null() {
                        *objname = lappend(*objname, attr as *mut c_void);
                    }
                }
            }

            ProcedureRelationId => {
                let flags: uint16 =
                    (FORMAT_PROC_FORCE_QUALIFY | FORMAT_PROC_INVALID_AS_NULL) as uint16;
                let proname: *mut c_char = format_procedure_extended((*object).objectId, flags);

                if proname.is_null() {
                    break 'switch;
                }

                appendStringInfoString(buffer.as_mut_ptr(), proname);
                if !objname.is_null() {
                    format_procedure_parts((*object).objectId, objname, objargs, missing_ok);
                }
            }

            TypeRelationId => {
                let flags: uint16 =
                    (FORMAT_TYPE_INVALID_AS_NULL | FORMAT_TYPE_FORCE_QUALIFY) as uint16;
                let typeout: *mut c_char;

                typeout = format_type_extended((*object).objectId, -1, flags);

                if typeout.is_null() {
                    break 'switch;
                }

                appendStringInfoString(buffer.as_mut_ptr(), typeout);
                if !objname.is_null() {
                    *objname = list_make1(typeout);
                }
            }

            CastRelationId => {
                let castRel: Relation;
                let tup: HeapTuple;
                let castForm: Form_pg_cast;

                castRel = table_open(CastRelationId as Oid, AccessShareLock);

                tup = get_catalog_object_by_oid(
                    castRel,
                    Anum_pg_cast_oid as AttrNumber,
                    (*object).objectId,
                );

                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "could not find tuple for cast %u",
                            (*object).objectId
                        );
                    }

                    table_close(castRel, AccessShareLock);
                    break 'switch;
                }

                castForm = GETSTRUCT(tup) as Form_pg_cast;

                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    "(%s AS %s)",
                    format_type_be_qualified((*castForm).castsource),
                    format_type_be_qualified((*castForm).casttarget)
                );

                if !objname.is_null() {
                    *objname = list_make1(format_type_be_qualified((*castForm).castsource));
                    *objargs = list_make1(format_type_be_qualified((*castForm).casttarget));
                }

                table_close(castRel, AccessShareLock);
            }

            CollationRelationId => {
                let collTup: HeapTuple;
                let coll: Form_pg_collation;
                let schema: *mut c_char;

                collTup = SearchSysCache1(COLLOID, ObjectIdGetDatum((*object).objectId));
                if !HeapTupleIsValid(collTup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for collation %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }
                coll = GETSTRUCT(collTup) as Form_pg_collation;
                schema = get_namespace_name_or_temp((*coll).collnamespace);
                appendStringInfoString(
                    buffer.as_mut_ptr(),
                    quote_qualified_identifier(schema, NameStr(&raw const (*coll).collname)),
                );
                if !objname.is_null() {
                    *objname = list_make2(schema, pstrdup(NameStr(&raw const (*coll).collname)));
                }
                ReleaseSysCache(collTup);
            }

            ConstraintRelationId => {
                let conTup: HeapTuple;
                let con: Form_pg_constraint;

                conTup = SearchSysCache1(CONSTROID, ObjectIdGetDatum((*object).objectId));
                if !HeapTupleIsValid(conTup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for constraint %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }
                con = GETSTRUCT(conTup) as Form_pg_constraint;

                if OidIsValid((*con).conrelid) {
                    appendStringInfo!(
                        buffer.as_mut_ptr(),
                        "%s on ",
                        quote_identifier(NameStr(&raw const (*con).conname))
                    );
                    getRelationIdentity(buffer.as_mut_ptr(), (*con).conrelid, objname, false);
                    if !objname.is_null() {
                        *objname = lappend(
                            *objname,
                            pstrdup(NameStr(&raw const (*con).conname)) as *mut c_void,
                        );
                    }
                } else {
                    let mut domain: ObjectAddress = zeroed(); /* uninitialized in the C */

                    Assert!(OidIsValid((*con).contypid));
                    domain.classId = TypeRelationId as Oid;
                    domain.objectId = (*con).contypid;
                    domain.objectSubId = 0;

                    appendStringInfo!(
                        buffer.as_mut_ptr(),
                        "%s on %s",
                        quote_identifier(NameStr(&raw const (*con).conname)),
                        getObjectIdentityParts(&raw const domain, objname, objargs, false)
                    );

                    if !objname.is_null() {
                        *objargs = lappend(
                            *objargs,
                            pstrdup(NameStr(&raw const (*con).conname)) as *mut c_void,
                        );
                    }
                }

                ReleaseSysCache(conTup);
            }

            ConversionRelationId => {
                let conTup: HeapTuple;
                let conForm: Form_pg_conversion;
                let schema: *mut c_char;

                conTup = SearchSysCache1(CONVOID, ObjectIdGetDatum((*object).objectId));
                if !HeapTupleIsValid(conTup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for conversion %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }
                conForm = GETSTRUCT(conTup) as Form_pg_conversion;
                schema = get_namespace_name_or_temp((*conForm).connamespace);
                appendStringInfoString(
                    buffer.as_mut_ptr(),
                    quote_qualified_identifier(schema, NameStr(&raw const (*conForm).conname)),
                );
                if !objname.is_null() {
                    *objname = list_make2(schema, pstrdup(NameStr(&raw const (*conForm).conname)));
                }
                ReleaseSysCache(conTup);
            }

            AttrDefaultRelationId => {
                let colobject: ObjectAddress;

                colobject = GetAttrDefaultColumnAddress((*object).objectId);

                if !OidIsValid(colobject.objectId) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "could not find tuple for attrdef %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }

                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    "for %s",
                    getObjectIdentityParts(&raw const colobject, objname, objargs, false)
                );
            }

            LanguageRelationId => {
                let langTup: HeapTuple;
                let langForm: Form_pg_language;

                langTup = SearchSysCache1(LANGOID, ObjectIdGetDatum((*object).objectId));
                if !HeapTupleIsValid(langTup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for language %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }
                langForm = GETSTRUCT(langTup) as Form_pg_language;
                appendStringInfoString(
                    buffer.as_mut_ptr(),
                    quote_identifier(NameStr(&raw const (*langForm).lanname)),
                );
                if !objname.is_null() {
                    *objname = list_make1(pstrdup(NameStr(&raw const (*langForm).lanname)));
                }
                ReleaseSysCache(langTup);
            }

            LargeObjectRelationId => {
                if !LargeObjectExists((*object).objectId) {
                    break 'switch;
                }
                appendStringInfo!(buffer.as_mut_ptr(), "%u", (*object).objectId);
                if !objname.is_null() {
                    *objname = list_make1(psprintf!("%u", (*object).objectId));
                }
            }

            OperatorRelationId => {
                let flags: uint16 =
                    (FORMAT_OPERATOR_FORCE_QUALIFY | FORMAT_OPERATOR_INVALID_AS_NULL) as uint16;
                let oprname: *mut c_char = format_operator_extended((*object).objectId, flags);

                if oprname.is_null() {
                    break 'switch;
                }

                appendStringInfoString(buffer.as_mut_ptr(), oprname);
                if !objname.is_null() {
                    format_operator_parts((*object).objectId, objname, objargs, missing_ok);
                }
            }

            OperatorClassRelationId => {
                let opcTup: HeapTuple;
                let opcForm: Form_pg_opclass;
                let amTup: HeapTuple;
                let amForm: Form_pg_am;
                let schema: *mut c_char;

                opcTup = SearchSysCache1(CLAOID, ObjectIdGetDatum((*object).objectId));
                if !HeapTupleIsValid(opcTup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for opclass %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }
                opcForm = GETSTRUCT(opcTup) as Form_pg_opclass;
                schema = get_namespace_name_or_temp((*opcForm).opcnamespace);

                amTup = SearchSysCache1(AMOID, ObjectIdGetDatum((*opcForm).opcmethod));
                if !HeapTupleIsValid(amTup) {
                    elog!(
                        ERROR,
                        "cache lookup failed for access method %u",
                        (*opcForm).opcmethod
                    );
                }
                amForm = GETSTRUCT(amTup) as Form_pg_am;

                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    "%s USING %s",
                    quote_qualified_identifier(schema, NameStr(&raw const (*opcForm).opcname)),
                    quote_identifier(NameStr(&raw const (*amForm).amname))
                );
                if !objname.is_null() {
                    *objname = list_make3(
                        pstrdup(NameStr(&raw const (*amForm).amname)),
                        schema,
                        pstrdup(NameStr(&raw const (*opcForm).opcname)),
                    );
                }

                ReleaseSysCache(amTup);
                ReleaseSysCache(opcTup);
            }

            OperatorFamilyRelationId => {
                getOpFamilyIdentity(buffer.as_mut_ptr(), (*object).objectId, objname, missing_ok);
            }

            AccessMethodRelationId => {
                let amname: *mut c_char;

                amname = get_am_name((*object).objectId);
                if amname.is_null() {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for access method %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }
                appendStringInfoString(buffer.as_mut_ptr(), quote_identifier(amname));
                if !objname.is_null() {
                    *objname = list_make1(amname);
                }
            }

            AccessMethodOperatorRelationId => {
                let amopDesc: Relation;
                let tup: HeapTuple;
                let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();
                let amscan: SysScanDesc;
                let amopForm: Form_pg_amop;
                let mut opfam = MaybeUninit::<StringInfoData>::uninit();
                let ltype: *mut c_char;
                let rtype: *mut c_char;

                amopDesc = table_open(AccessMethodOperatorRelationId as Oid, AccessShareLock);

                ScanKeyInit(
                    skey.as_mut_ptr().cast::<ScanKeyData>(),
                    Anum_pg_amop_oid as AttrNumber,
                    BTEqualStrategyNumber as StrategyNumber,
                    F_OIDEQ as RegProcedure,
                    ObjectIdGetDatum((*object).objectId),
                );

                amscan = systable_beginscan(
                    amopDesc,
                    AccessMethodOperatorOidIndexId as Oid,
                    true,
                    null_mut(),
                    1,
                    skey.as_mut_ptr().cast::<ScanKeyData>(),
                );

                tup = systable_getnext(amscan);

                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "could not find tuple for amop entry %u",
                            (*object).objectId
                        );
                    }

                    systable_endscan(amscan);
                    table_close(amopDesc, AccessShareLock);
                    break 'switch;
                }

                amopForm = GETSTRUCT(tup) as Form_pg_amop;

                initStringInfo(opfam.as_mut_ptr());
                getOpFamilyIdentity(opfam.as_mut_ptr(), (*amopForm).amopfamily, objname, false);

                ltype = format_type_be_qualified((*amopForm).amoplefttype);
                rtype = format_type_be_qualified((*amopForm).amoprighttype);

                if !objname.is_null() {
                    *objname = lappend(
                        *objname,
                        psprintf!("%d", (*amopForm).amopstrategy as c_int) as *mut c_void,
                    );
                    *objargs = list_make2(ltype, rtype);
                }

                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    "operator %d (%s, %s) of %s",
                    (*amopForm).amopstrategy as c_int,
                    ltype,
                    rtype,
                    (*opfam.as_ptr()).data
                );

                pfree((*opfam.as_ptr()).data as *mut c_void);

                systable_endscan(amscan);
                table_close(amopDesc, AccessShareLock);
            }

            AccessMethodProcedureRelationId => {
                let amprocDesc: Relation;
                let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();
                let amscan: SysScanDesc;
                let tup: HeapTuple;
                let amprocForm: Form_pg_amproc;
                let mut opfam = MaybeUninit::<StringInfoData>::uninit();
                let ltype: *mut c_char;
                let rtype: *mut c_char;

                amprocDesc = table_open(AccessMethodProcedureRelationId as Oid, AccessShareLock);

                ScanKeyInit(
                    skey.as_mut_ptr().cast::<ScanKeyData>(),
                    Anum_pg_amproc_oid as AttrNumber,
                    BTEqualStrategyNumber as StrategyNumber,
                    F_OIDEQ as RegProcedure,
                    ObjectIdGetDatum((*object).objectId),
                );

                amscan = systable_beginscan(
                    amprocDesc,
                    AccessMethodProcedureOidIndexId as Oid,
                    true,
                    null_mut(),
                    1,
                    skey.as_mut_ptr().cast::<ScanKeyData>(),
                );

                tup = systable_getnext(amscan);

                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "could not find tuple for amproc entry %u",
                            (*object).objectId
                        );
                    }

                    systable_endscan(amscan);
                    table_close(amprocDesc, AccessShareLock);
                    break 'switch;
                }

                amprocForm = GETSTRUCT(tup) as Form_pg_amproc;

                initStringInfo(opfam.as_mut_ptr());
                getOpFamilyIdentity(
                    opfam.as_mut_ptr(),
                    (*amprocForm).amprocfamily,
                    objname,
                    false,
                );

                ltype = format_type_be_qualified((*amprocForm).amproclefttype);
                rtype = format_type_be_qualified((*amprocForm).amprocrighttype);

                if !objname.is_null() {
                    *objname = lappend(
                        *objname,
                        psprintf!("%d", (*amprocForm).amprocnum as c_int) as *mut c_void,
                    );
                    *objargs = list_make2(ltype, rtype);
                }

                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    "function %d (%s, %s) of %s",
                    (*amprocForm).amprocnum as c_int,
                    ltype,
                    rtype,
                    (*opfam.as_ptr()).data
                );

                pfree((*opfam.as_ptr()).data as *mut c_void);

                systable_endscan(amscan);
                table_close(amprocDesc, AccessShareLock);
            }

            RewriteRelationId => {
                let ruleDesc: Relation;
                let tup: HeapTuple;
                let rule: Form_pg_rewrite;

                ruleDesc = table_open(RewriteRelationId as Oid, AccessShareLock);

                tup = get_catalog_object_by_oid(
                    ruleDesc,
                    Anum_pg_rewrite_oid as AttrNumber,
                    (*object).objectId,
                );

                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "could not find tuple for rule %u",
                            (*object).objectId
                        );
                    }

                    table_close(ruleDesc, AccessShareLock);
                    break 'switch;
                }

                rule = GETSTRUCT(tup) as Form_pg_rewrite;

                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    "%s on ",
                    quote_identifier(NameStr(&raw const (*rule).rulename))
                );
                getRelationIdentity(buffer.as_mut_ptr(), (*rule).ev_class, objname, false);
                if !objname.is_null() {
                    *objname = lappend(
                        *objname,
                        pstrdup(NameStr(&raw const (*rule).rulename)) as *mut c_void,
                    );
                }

                table_close(ruleDesc, AccessShareLock);
            }

            TriggerRelationId => {
                let trigDesc: Relation;
                let tup: HeapTuple;
                let trig: Form_pg_trigger;

                trigDesc = table_open(TriggerRelationId as Oid, AccessShareLock);

                tup = get_catalog_object_by_oid(
                    trigDesc,
                    Anum_pg_trigger_oid as AttrNumber,
                    (*object).objectId,
                );

                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "could not find tuple for trigger %u",
                            (*object).objectId
                        );
                    }

                    table_close(trigDesc, AccessShareLock);
                    break 'switch;
                }

                trig = GETSTRUCT(tup) as Form_pg_trigger;

                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    "%s on ",
                    quote_identifier(NameStr(&raw const (*trig).tgname))
                );
                getRelationIdentity(buffer.as_mut_ptr(), (*trig).tgrelid, objname, false);
                if !objname.is_null() {
                    *objname = lappend(
                        *objname,
                        pstrdup(NameStr(&raw const (*trig).tgname)) as *mut c_void,
                    );
                }

                table_close(trigDesc, AccessShareLock);
            }

            NamespaceRelationId => {
                let nspname: *mut c_char;

                nspname = get_namespace_name_or_temp((*object).objectId);
                if nspname.is_null() {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for namespace %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }
                appendStringInfoString(buffer.as_mut_ptr(), quote_identifier(nspname));
                if !objname.is_null() {
                    *objname = list_make1(nspname);
                }
            }

            StatisticExtRelationId => {
                let tup: HeapTuple;
                let formStatistic: Form_pg_statistic_ext;
                let schema: *mut c_char;

                tup = SearchSysCache1(STATEXTOID, ObjectIdGetDatum((*object).objectId));
                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for statistics object %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }
                formStatistic = GETSTRUCT(tup) as Form_pg_statistic_ext;
                schema = get_namespace_name_or_temp((*formStatistic).stxnamespace);
                appendStringInfoString(
                    buffer.as_mut_ptr(),
                    quote_qualified_identifier(
                        schema,
                        NameStr(&raw const (*formStatistic).stxname),
                    ),
                );
                if !objname.is_null() {
                    *objname = list_make2(
                        schema,
                        pstrdup(NameStr(&raw const (*formStatistic).stxname)),
                    );
                }
                ReleaseSysCache(tup);
            }

            TSParserRelationId => {
                let tup: HeapTuple;
                let formParser: Form_pg_ts_parser;
                let schema: *mut c_char;

                tup = SearchSysCache1(TSPARSEROID, ObjectIdGetDatum((*object).objectId));
                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for text search parser %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }
                formParser = GETSTRUCT(tup) as Form_pg_ts_parser;
                schema = get_namespace_name_or_temp((*formParser).prsnamespace);
                appendStringInfoString(
                    buffer.as_mut_ptr(),
                    quote_qualified_identifier(schema, NameStr(&raw const (*formParser).prsname)),
                );
                if !objname.is_null() {
                    *objname =
                        list_make2(schema, pstrdup(NameStr(&raw const (*formParser).prsname)));
                }
                ReleaseSysCache(tup);
            }

            TSDictionaryRelationId => {
                let tup: HeapTuple;
                let formDict: Form_pg_ts_dict;
                let schema: *mut c_char;

                tup = SearchSysCache1(TSDICTOID, ObjectIdGetDatum((*object).objectId));
                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for text search dictionary %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }
                formDict = GETSTRUCT(tup) as Form_pg_ts_dict;
                schema = get_namespace_name_or_temp((*formDict).dictnamespace);
                appendStringInfoString(
                    buffer.as_mut_ptr(),
                    quote_qualified_identifier(schema, NameStr(&raw const (*formDict).dictname)),
                );
                if !objname.is_null() {
                    *objname =
                        list_make2(schema, pstrdup(NameStr(&raw const (*formDict).dictname)));
                }
                ReleaseSysCache(tup);
            }

            TSTemplateRelationId => {
                let tup: HeapTuple;
                let formTmpl: Form_pg_ts_template;
                let schema: *mut c_char;

                tup = SearchSysCache1(TSTEMPLATEOID, ObjectIdGetDatum((*object).objectId));
                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for text search template %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }
                formTmpl = GETSTRUCT(tup) as Form_pg_ts_template;
                schema = get_namespace_name_or_temp((*formTmpl).tmplnamespace);
                appendStringInfoString(
                    buffer.as_mut_ptr(),
                    quote_qualified_identifier(schema, NameStr(&raw const (*formTmpl).tmplname)),
                );
                if !objname.is_null() {
                    *objname =
                        list_make2(schema, pstrdup(NameStr(&raw const (*formTmpl).tmplname)));
                }
                ReleaseSysCache(tup);
            }

            TSConfigRelationId => {
                let tup: HeapTuple;
                let formCfg: Form_pg_ts_config;
                let schema: *mut c_char;

                tup = SearchSysCache1(TSCONFIGOID, ObjectIdGetDatum((*object).objectId));
                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for text search configuration %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }
                formCfg = GETSTRUCT(tup) as Form_pg_ts_config;
                schema = get_namespace_name_or_temp((*formCfg).cfgnamespace);
                appendStringInfoString(
                    buffer.as_mut_ptr(),
                    quote_qualified_identifier(schema, NameStr(&raw const (*formCfg).cfgname)),
                );
                if !objname.is_null() {
                    *objname = list_make2(schema, pstrdup(NameStr(&raw const (*formCfg).cfgname)));
                }
                ReleaseSysCache(tup);
            }

            AuthIdRelationId => {
                let username: *mut c_char;

                username = GetUserNameFromId((*object).objectId, missing_ok);
                if username.is_null() {
                    break 'switch;
                }
                if !objname.is_null() {
                    *objname = list_make1(username);
                }
                appendStringInfoString(buffer.as_mut_ptr(), quote_identifier(username));
            }

            AuthMemRelationId => {
                let authMemDesc: Relation;
                let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();
                let amscan: SysScanDesc;
                let tup: HeapTuple;
                let amForm: Form_pg_auth_members;

                authMemDesc = table_open(AuthMemRelationId as Oid, AccessShareLock);

                ScanKeyInit(
                    skey.as_mut_ptr().cast::<ScanKeyData>(),
                    Anum_pg_auth_members_oid as AttrNumber,
                    BTEqualStrategyNumber as StrategyNumber,
                    F_OIDEQ as RegProcedure,
                    ObjectIdGetDatum((*object).objectId),
                );

                amscan = systable_beginscan(
                    authMemDesc,
                    AuthMemOidIndexId as Oid,
                    true,
                    null_mut(),
                    1,
                    skey.as_mut_ptr().cast::<ScanKeyData>(),
                );

                tup = systable_getnext(amscan);

                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "could not find tuple for pg_auth_members entry %u",
                            (*object).objectId
                        );
                    }

                    systable_endscan(amscan);
                    table_close(authMemDesc, AccessShareLock);
                    break 'switch;
                }

                amForm = GETSTRUCT(tup) as Form_pg_auth_members;

                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    "membership of role %s in role %s",
                    GetUserNameFromId((*amForm).member, false),
                    GetUserNameFromId((*amForm).roleid, false)
                );

                systable_endscan(amscan);
                table_close(authMemDesc, AccessShareLock);
            }

            DatabaseRelationId => {
                let datname: *mut c_char;

                datname = get_database_name((*object).objectId);
                if datname.is_null() {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for database %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }
                if !objname.is_null() {
                    *objname = list_make1(datname);
                }
                appendStringInfoString(buffer.as_mut_ptr(), quote_identifier(datname));
            }

            TableSpaceRelationId => {
                let tblspace: *mut c_char;

                tblspace = get_tablespace_name((*object).objectId);
                if tblspace.is_null() {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for tablespace %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }
                if !objname.is_null() {
                    *objname = list_make1(tblspace);
                }
                appendStringInfoString(buffer.as_mut_ptr(), quote_identifier(tblspace));
            }

            ForeignDataWrapperRelationId => {
                let fdw: *mut ForeignDataWrapper;

                fdw = GetForeignDataWrapperExtended((*object).objectId, missing_ok as uint16);
                if !fdw.is_null() {
                    appendStringInfoString(buffer.as_mut_ptr(), quote_identifier((*fdw).fdwname));
                    if !objname.is_null() {
                        *objname = list_make1(pstrdup((*fdw).fdwname));
                    }
                }
            }

            ForeignServerRelationId => {
                let srv: *mut ForeignServer;

                srv = GetForeignServerExtended((*object).objectId, missing_ok as uint16);
                if !srv.is_null() {
                    appendStringInfoString(
                        buffer.as_mut_ptr(),
                        quote_identifier((*srv).servername),
                    );
                    if !objname.is_null() {
                        *objname = list_make1(pstrdup((*srv).servername));
                    }
                }
            }

            UserMappingRelationId => {
                let tup: HeapTuple;
                let useid: Oid;
                let umform: Form_pg_user_mapping;
                let srv: *mut ForeignServer;
                let usename: *const c_char;

                tup = SearchSysCache1(USERMAPPINGOID, ObjectIdGetDatum((*object).objectId));
                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for user mapping %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }
                umform = GETSTRUCT(tup) as Form_pg_user_mapping;
                useid = (*umform).umuser;
                srv = GetForeignServer((*umform).umserver);

                ReleaseSysCache(tup);

                if OidIsValid(useid) {
                    usename = GetUserNameFromId(useid, false);
                } else {
                    usename = c"public".as_ptr();
                }

                if !objname.is_null() {
                    *objname = list_make1(pstrdup(usename));
                    *objargs = list_make1(pstrdup((*srv).servername));
                }

                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    "%s on server %s",
                    quote_identifier(usename),
                    (*srv).servername
                );
            }

            DefaultAclRelationId => {
                let defaclrel: Relation;
                let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();
                let rcscan: SysScanDesc;
                let tup: HeapTuple;
                let defacl: Form_pg_default_acl;
                let schema: *mut c_char;
                let username: *mut c_char;

                defaclrel = table_open(DefaultAclRelationId as Oid, AccessShareLock);

                ScanKeyInit(
                    skey.as_mut_ptr().cast::<ScanKeyData>(),
                    Anum_pg_default_acl_oid as AttrNumber,
                    BTEqualStrategyNumber as StrategyNumber,
                    F_OIDEQ as RegProcedure,
                    ObjectIdGetDatum((*object).objectId),
                );

                rcscan = systable_beginscan(
                    defaclrel,
                    DefaultAclOidIndexId as Oid,
                    true,
                    null_mut(),
                    1,
                    skey.as_mut_ptr().cast::<ScanKeyData>(),
                );

                tup = systable_getnext(rcscan);

                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "could not find tuple for default ACL %u",
                            (*object).objectId
                        );
                    }

                    systable_endscan(rcscan);
                    table_close(defaclrel, AccessShareLock);
                    break 'switch;
                }

                defacl = GETSTRUCT(tup) as Form_pg_default_acl;

                username = GetUserNameFromId((*defacl).defaclrole, false);
                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    "for role %s",
                    quote_identifier(username)
                );

                if OidIsValid((*defacl).defaclnamespace) {
                    schema = get_namespace_name_or_temp((*defacl).defaclnamespace);
                    appendStringInfo!(
                        buffer.as_mut_ptr(),
                        " in schema %s",
                        quote_identifier(schema)
                    );
                } else {
                    schema = null_mut();
                }

                match (*defacl).defaclobjtype as u8 {
                    DEFACLOBJ_RELATION => {
                        appendStringInfoString(buffer.as_mut_ptr(), c" on tables".as_ptr());
                    }
                    DEFACLOBJ_SEQUENCE => {
                        appendStringInfoString(buffer.as_mut_ptr(), c" on sequences".as_ptr());
                    }
                    DEFACLOBJ_FUNCTION => {
                        appendStringInfoString(buffer.as_mut_ptr(), c" on functions".as_ptr());
                    }
                    DEFACLOBJ_TYPE => {
                        appendStringInfoString(buffer.as_mut_ptr(), c" on types".as_ptr());
                    }
                    DEFACLOBJ_NAMESPACE => {
                        appendStringInfoString(buffer.as_mut_ptr(), c" on schemas".as_ptr());
                    }
                    DEFACLOBJ_LARGEOBJECT => {
                        appendStringInfoString(buffer.as_mut_ptr(), c" on large objects".as_ptr());
                    }
                    _ => {}
                }

                if !objname.is_null() {
                    *objname = list_make1(username);
                    if !schema.is_null() {
                        *objname = lappend(*objname, schema as *mut c_void);
                    }
                    *objargs = list_make1(psprintf!("%c", (*defacl).defaclobjtype as c_int));
                }

                systable_endscan(rcscan);
                table_close(defaclrel, AccessShareLock);
            }

            ExtensionRelationId => {
                let extname: *mut c_char;

                extname = get_extension_name((*object).objectId);
                if extname.is_null() {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for extension %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }
                appendStringInfoString(buffer.as_mut_ptr(), quote_identifier(extname));
                if !objname.is_null() {
                    *objname = list_make1(extname);
                }
            }

            EventTriggerRelationId => {
                let tup: HeapTuple;
                let trigForm: Form_pg_event_trigger;
                let evtname: *mut c_char;

                tup = SearchSysCache1(EVENTTRIGGEROID, ObjectIdGetDatum((*object).objectId));
                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for event trigger %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }
                trigForm = GETSTRUCT(tup) as Form_pg_event_trigger;
                evtname = pstrdup(NameStr(&raw const (*trigForm).evtname));
                appendStringInfoString(buffer.as_mut_ptr(), quote_identifier(evtname));
                if !objname.is_null() {
                    *objname = list_make1(evtname);
                }
                ReleaseSysCache(tup);
            }

            ParameterAclRelationId => {
                let tup: HeapTuple;
                let nameDatum: Datum;
                let parname: *mut c_char;

                tup = SearchSysCache1(PARAMETERACLOID, ObjectIdGetDatum((*object).objectId));
                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for parameter ACL %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }
                nameDatum = SysCacheGetAttrNotNull(
                    PARAMETERACLOID,
                    tup,
                    Anum_pg_parameter_acl_parname as AttrNumber,
                );
                parname = TextDatumGetCString(nameDatum);
                appendStringInfoString(buffer.as_mut_ptr(), parname);
                if !objname.is_null() {
                    *objname = list_make1(parname);
                }
                ReleaseSysCache(tup);
            }

            PolicyRelationId => {
                let polDesc: Relation;
                let tup: HeapTuple;
                let policy: Form_pg_policy;

                polDesc = table_open(PolicyRelationId as Oid, AccessShareLock);

                tup = get_catalog_object_by_oid(
                    polDesc,
                    Anum_pg_policy_oid as AttrNumber,
                    (*object).objectId,
                );

                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "could not find tuple for policy %u",
                            (*object).objectId
                        );
                    }

                    table_close(polDesc, AccessShareLock);
                    break 'switch;
                }

                policy = GETSTRUCT(tup) as Form_pg_policy;

                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    "%s on ",
                    quote_identifier(NameStr(&raw const (*policy).polname))
                );
                getRelationIdentity(buffer.as_mut_ptr(), (*policy).polrelid, objname, false);
                if !objname.is_null() {
                    *objname = lappend(
                        *objname,
                        pstrdup(NameStr(&raw const (*policy).polname)) as *mut c_void,
                    );
                }

                table_close(polDesc, AccessShareLock);
            }

            PublicationRelationId => {
                let pubname: *mut c_char;

                pubname = get_publication_name((*object).objectId, missing_ok);
                if !pubname.is_null() {
                    appendStringInfoString(buffer.as_mut_ptr(), quote_identifier(pubname));
                    if !objname.is_null() {
                        *objname = list_make1(pubname);
                    }
                }
            }

            PublicationNamespaceRelationId => {
                let mut pubname: *mut c_char = null_mut();
                let mut nspname: *mut c_char = null_mut();

                if !getPublicationSchemaInfo(object, missing_ok, &raw mut pubname, &raw mut nspname)
                {
                    break 'switch;
                }
                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    "%s in publication %s",
                    nspname,
                    pubname
                );

                if !objargs.is_null() {
                    *objargs = list_make1(pubname);
                } else {
                    pfree(pubname as *mut c_void);
                }

                if !objname.is_null() {
                    *objname = list_make1(nspname);
                } else {
                    pfree(nspname as *mut c_void);
                }
            }

            PublicationRelRelationId => {
                let tup: HeapTuple;
                let pubname: *mut c_char;
                let prform: Form_pg_publication_rel;

                tup = SearchSysCache1(PUBLICATIONREL, ObjectIdGetDatum((*object).objectId));
                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "cache lookup failed for publication table %u",
                            (*object).objectId
                        );
                    }
                    break 'switch;
                }

                prform = GETSTRUCT(tup) as Form_pg_publication_rel;
                pubname = get_publication_name((*prform).prpubid, false);

                getRelationIdentity(buffer.as_mut_ptr(), (*prform).prrelid, objname, false);
                if (*prform).prexcept {
                    appendStringInfo!(
                        buffer.as_mut_ptr(),
                        " excluded from publication %s",
                        pubname
                    );
                } else {
                    appendStringInfo!(buffer.as_mut_ptr(), " in publication %s", pubname);
                }

                if !objargs.is_null() {
                    *objargs = list_make1(pubname);
                }

                ReleaseSysCache(tup);
            }

            SubscriptionRelationId => {
                let subname: *mut c_char;

                subname = get_subscription_name((*object).objectId, missing_ok);
                if !subname.is_null() {
                    appendStringInfoString(buffer.as_mut_ptr(), quote_identifier(subname));
                    if !objname.is_null() {
                        *objname = list_make1(subname);
                    }
                }
            }

            TransformRelationId => {
                let transformDesc: Relation;
                let tup: HeapTuple;
                let transform: Form_pg_transform;
                let transformLang: *mut c_char;
                let transformType: *mut c_char;

                transformDesc = table_open(TransformRelationId as Oid, AccessShareLock);

                tup = get_catalog_object_by_oid(
                    transformDesc,
                    Anum_pg_transform_oid as AttrNumber,
                    (*object).objectId,
                );

                if !HeapTupleIsValid(tup) {
                    if !missing_ok {
                        elog!(
                            ERROR,
                            "could not find tuple for transform %u",
                            (*object).objectId
                        );
                    }

                    table_close(transformDesc, AccessShareLock);
                    break 'switch;
                }

                transform = GETSTRUCT(tup) as Form_pg_transform;

                transformType = format_type_be_qualified((*transform).trftype);
                transformLang = get_language_name((*transform).trflang, false);

                appendStringInfo!(
                    buffer.as_mut_ptr(),
                    "for %s language %s",
                    transformType,
                    transformLang
                );
                if !objname.is_null() {
                    *objname = list_make1(transformType);
                    *objargs = list_make1(pstrdup(transformLang));
                }

                table_close(transformDesc, AccessShareLock);
            }

            _ => {
                elog!(ERROR, "unsupported object class: %u", (*object).classId);
            }
        }
    }

    if !missing_ok {
        /*
         * If a get_object_address() representation was requested, make sure
         * we are providing one.  We don't check objargs, because many of the
         * cases above leave it as NIL.
         */
        if !objname.is_null() && *objname == NIL {
            elog!(
                ERROR,
                "requested object address for unsupported object class %u: text result \"%s\"",
                (*object).classId,
                (*buffer.as_ptr()).data
            );
        }
    } else {
        /* an empty buffer is equivalent to no object found */
        if (*buffer.as_ptr()).len == 0 {
            Assert!(
                (objname.is_null() || *objname == NIL) && (objargs.is_null() || *objargs == NIL)
            );
            return null_mut();
        }
    }

    (*buffer.as_ptr()).data
}

unsafe fn getOpFamilyIdentity(
    buffer: StringInfo,
    opfid: Oid,
    object: *mut *mut List,
    missing_ok: bool,
) {
    pg_func!(getOpFamilyIdentity);
    let opfTup: HeapTuple;
    let opfForm: Form_pg_opfamily;
    let amTup: HeapTuple;
    let amForm: Form_pg_am;
    let schema: *mut c_char;

    opfTup = SearchSysCache1(OPFAMILYOID, ObjectIdGetDatum(opfid));
    if !HeapTupleIsValid(opfTup) {
        if !missing_ok {
            elog!(ERROR, "cache lookup failed for opfamily %u", opfid);
        }
        return;
    }
    opfForm = GETSTRUCT(opfTup) as Form_pg_opfamily;

    amTup = SearchSysCache1(AMOID, ObjectIdGetDatum((*opfForm).opfmethod));
    if !HeapTupleIsValid(amTup) {
        elog!(
            ERROR,
            "cache lookup failed for access method %u",
            (*opfForm).opfmethod
        );
    }
    amForm = GETSTRUCT(amTup) as Form_pg_am;

    schema = get_namespace_name_or_temp((*opfForm).opfnamespace);
    appendStringInfo!(
        buffer,
        "%s USING %s",
        quote_qualified_identifier(schema, NameStr(&raw const (*opfForm).opfname)),
        NameStr(&raw const (*amForm).amname)
    );

    if !object.is_null() {
        *object = list_make3(
            pstrdup(NameStr(&raw const (*amForm).amname)),
            pstrdup(schema),
            pstrdup(NameStr(&raw const (*opfForm).opfname)),
        );
    }

    ReleaseSysCache(amTup);
    ReleaseSysCache(opfTup);
}

/*
 * Append the relation identity (quoted qualified name) to the given
 * StringInfo.
 */
unsafe fn getRelationIdentity(
    buffer: StringInfo,
    relid: Oid,
    object: *mut *mut List,
    missing_ok: bool,
) {
    pg_func!(getRelationIdentity);
    let relTup: HeapTuple;
    let relForm: Form_pg_class;
    let schema: *mut c_char;

    relTup = SearchSysCache1(RELOID, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(relTup) {
        if !missing_ok {
            elog!(ERROR, "cache lookup failed for relation %u", relid);
        }

        if !object.is_null() {
            *object = NIL;
        }
        return;
    }
    relForm = GETSTRUCT(relTup) as Form_pg_class;

    schema = get_namespace_name_or_temp((*relForm).relnamespace);
    appendStringInfoString(
        buffer,
        quote_qualified_identifier(schema, NameStr(&raw const (*relForm).relname)),
    );
    if !object.is_null() {
        *object = list_make2(schema, pstrdup(NameStr(&raw const (*relForm).relname)));
    }

    ReleaseSysCache(relTup);
}

/*
 * Auxiliary function to build a TEXT array out of a list of C-strings.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn strlist_to_textarray(list: *mut List) -> *mut ArrayType {
    let arr: *mut ArrayType;
    let datums: *mut Datum;
    let nulls: *mut bool;
    let mut j: c_int = 0;
    let mut cell: *mut ListCell;
    let memcxt: MemoryContext;
    let oldcxt: MemoryContext;
    let mut lb: [c_int; 1] = [0; 1];

    /* Work in a temp context; easier than individually pfree'ing the Datums */
    memcxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"strlist to array",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    oldcxt = MemoryContextSwitchTo(memcxt);

    datums = palloc_array::<Datum>(list_length(list) as Size);
    nulls = palloc_array::<bool>(list_length(list) as Size);

    foreach!(cell, list, {
        let name: *mut c_char = *lfirst(cell) as *mut c_char;

        if !name.is_null() {
            *nulls.add(j as usize) = false;
            *datums.add(j as usize) = CStringGetTextDatum(name);
            j += 1;
        } else {
            *nulls.add(j as usize) = true;
        }
    });

    MemoryContextSwitchTo(oldcxt);

    lb[0] = 1;
    arr = construct_md_array(
        datums,
        nulls,
        1,
        &raw mut j,
        lb.as_mut_ptr(),
        TEXTOID as Oid,
        -1,
        false,
        TYPALIGN_INT as c_char,
    );

    MemoryContextDelete(memcxt);

    arr
}

/*
 * get_relkind_objtype
 *
 * Return the object type for the relkind given by the caller.
 *
 * If an unexpected relkind is passed, we say OBJECT_TABLE rather than
 * failing.  That's because this is mostly used for generating error messages
 * for failed ACL checks on relations, and we'd rather produce a generic
 * message saying "table" than fail entirely.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_relkind_objtype(relkind: c_char) -> ObjectType {
    match relkind as u8 {
        RELKIND_RELATION | RELKIND_PARTITIONED_TABLE => OBJECT_TABLE,
        RELKIND_INDEX | RELKIND_PARTITIONED_INDEX => OBJECT_INDEX,
        RELKIND_SEQUENCE => OBJECT_SEQUENCE,
        RELKIND_VIEW => OBJECT_VIEW,
        RELKIND_MATVIEW => OBJECT_MATVIEW,
        RELKIND_FOREIGN_TABLE => OBJECT_FOREIGN_TABLE,
        RELKIND_TOASTVALUE => OBJECT_TABLE,
        _ => {
            /* Per above, don't raise an error */
            OBJECT_TABLE
        }
    }
}
