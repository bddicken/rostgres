/*-------------------------------------------------------------------------
 *
 * heap.rs
 *	  code to create and destroy POSTGRES heap relations
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/catalog/heap.rs
 *
 * Ported from heap.c.
 *
 *
 * INTERFACE ROUTINES
 *		heap_create()			- Create an uncataloged heap relation
 *		heap_create_with_catalog() - Create a cataloged relation
 *		heap_drop_with_catalog() - Removes named relation from catalogs
 *
 * NOTES
 *	  this code taken from access/heap/create.c, which contains
 *	  the old heap_create_with_catalog, amcreate, and amdestroy.
 *	  those routines will soon call these routines using the function
 *	  manager,
 *	  just like the poorly named "NewXXX" routines do.  The
 *	  "New" routines are all going to die soon, once and for all!
 *		-cim 1/13/91
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of, size_of_val};
use core::ptr::{null, null_mut};

use pg_sys::libc::{INT16_MAX, memset, strcmp};
use pg_sys::*;

pg_check_decl!(SystemAttributeDefinition(_));
pg_check_decl!(SystemAttributeByName(_));
pg_check_decl!(heap_create(_, _, _, _, _, _, _, _, _, _, _, _, _, _, _));
pg_check_decl!(CheckAttributeNamesTypes(_, _, _));
pg_check_decl!(CheckAttributeType(_, _, _, _, _));
pg_check_decl!(InsertPgAttributeTuples(_, _, _, _, _));
pg_check_decl!(GetNextAttributeVersion());
pg_check_decl!(SetAttributeVersionInTuple(_, _, _));
pg_check_decl!(SetAttributeVersions(_, _, _));
pg_check_decl!(CheckAttributeVersions(_, _, _));
pg_check_decl!(InsertPgClassTuple(_, _, _, _, _));
pg_check_decl!(heap_create_with_catalog(
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _
));
pg_check_decl!(DeleteRelationTuple(_));
pg_check_decl!(DeleteAttributeTuples(_));
pg_check_decl!(DeleteSystemAttributeTuples(_));
pg_check_decl!(RemoveAttributeById(_, _));
pg_check_decl!(heap_drop_with_catalog(_));
pg_check_decl!(RelationClearMissing(_));
pg_check_decl!(StoreAttrMissingVal(_, _, _));
pg_check_decl!(SetAttrMissing(_, _, _));
pg_check_decl!(AddRelationNewConstraints(_, _, _, _, _, _, _));
pg_check_decl!(AddRelationNotNullConstraints(_, _, _, _));
pg_check_decl!(cookDefault(_, _, _, _, _, _));
pg_check_decl!(CopyStatistics(_, _));
pg_check_decl!(RemoveStatistics(_, _));
pg_check_decl!(heap_truncate(_));
pg_check_decl!(heap_truncate_one_rel(_));
pg_check_decl!(heap_truncate_check_FKs(_, _));
pg_check_decl!(heap_truncate_find_FKs(_));
pg_check_decl!(StorePartitionKey(_, _, _, _, _, _, _));
pg_check_decl!(RemovePartitionKeyByRelId(_));
pg_check_decl!(StorePartitionBound(_, _, _));

/* Potentially set by pg_upgrade_support functions */
#[unsafe(no_mangle)]
pub static mut binary_upgrade_next_heap_pg_class_oid: Oid = InvalidOid;
#[unsafe(no_mangle)]
pub static mut binary_upgrade_next_toast_pg_class_oid: Oid = InvalidOid;
#[unsafe(no_mangle)]
pub static mut binary_upgrade_next_heap_pg_class_relfilenumber: RelFileNumber =
    InvalidRelFileNumber;
#[unsafe(no_mangle)]
pub static mut binary_upgrade_next_toast_pg_class_relfilenumber: RelFileNumber =
    InvalidRelFileNumber;
#[unsafe(no_mangle)]
pub static mut binary_upgrade_next_attribute_versions: *mut BinaryUpgradeAttributeVersions =
    null_mut();

/* the variables have the types catalog/binary_upgrade.h declares for them */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut Oid; 4] = [
            &raw mut pg_sys::binary_upgrade_next_heap_pg_class_oid,
            &raw mut binary_upgrade_next_heap_pg_class_oid,
            &raw mut pg_sys::binary_upgrade_next_toast_pg_class_oid,
            &raw mut binary_upgrade_next_toast_pg_class_oid,
        ];
        let _: [*mut RelFileNumber; 4] = [
            &raw mut pg_sys::binary_upgrade_next_heap_pg_class_relfilenumber,
            &raw mut binary_upgrade_next_heap_pg_class_relfilenumber,
            &raw mut pg_sys::binary_upgrade_next_toast_pg_class_relfilenumber,
            &raw mut binary_upgrade_next_toast_pg_class_relfilenumber,
        ];
        let _: [*mut *mut BinaryUpgradeAttributeVersions; 2] = [
            &raw mut pg_sys::binary_upgrade_next_attribute_versions,
            &raw mut binary_upgrade_next_attribute_versions,
        ];
    }
};

/* ----------------------------------------------------------------
 *				XXX UGLY HARD CODED BADNESS FOLLOWS XXX
 *
 *		these should all be moved to someplace in the lib/catalog
 *		module, if not obliterated first.
 * ----------------------------------------------------------------
 */

/*
 * Note:
 *		Should the system special case these attributes in the future?
 *		Advantage:	consume much less space in the ATTRIBUTE relation.
 *		Disadvantage:  special cases will be all over the place.
 */

/*
 * The initializers below do not include trailing variable length fields,
 * but that's OK - we're never going to reference anything beyond the
 * fixed-size portion of the structure anyway.  Fields that can default
 * to zeroes are also not mentioned.
 *
 * (In the port every field is written out; those the C leaves out are zero.
 * The C's `{"ctid"}` initializer of a NameData fills the rest of the array
 * with zeroes, which name_init() does too.)
 */

/* `{"name"}` as the initializer of a NameData: the bytes, then zeroes */
const fn name_init(s: &[u8]) -> NameData {
    let mut data: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];
    let mut i: usize = 0;
    while i < s.len() {
        data[i] = s[i] as c_char;
        i += 1;
    }
    NameData { data }
}

static a1: FormData_pg_attribute = FormData_pg_attribute {
    attrelid: 0,
    attname: name_init(b"ctid"),
    atttypid: TIDOID as Oid,
    attlen: size_of::<ItemPointerData>() as int16,
    attnum: SelfItemPointerAttributeNumber as int16,
    atttypmod: -1,
    attndims: 0,
    attbyval: false,
    attalign: TYPALIGN_SHORT as c_char,
    attstorage: TYPSTORAGE_PLAIN as c_char,
    attcompression: 0,
    attnotnull: true,
    atthasdef: false,
    atthasmissing: false,
    attidentity: 0,
    attgenerated: 0,
    attisdropped: false,
    attislocal: true,
    attinhcount: 0,
    attcollation: 0,
};

static a2: FormData_pg_attribute = FormData_pg_attribute {
    attrelid: 0,
    attname: name_init(b"xmin"),
    atttypid: XIDOID as Oid,
    attlen: size_of::<TransactionId>() as int16,
    attnum: MinTransactionIdAttributeNumber as int16,
    atttypmod: -1,
    attndims: 0,
    attbyval: true,
    attalign: TYPALIGN_INT as c_char,
    attstorage: TYPSTORAGE_PLAIN as c_char,
    attcompression: 0,
    attnotnull: true,
    atthasdef: false,
    atthasmissing: false,
    attidentity: 0,
    attgenerated: 0,
    attisdropped: false,
    attislocal: true,
    attinhcount: 0,
    attcollation: 0,
};

static a3: FormData_pg_attribute = FormData_pg_attribute {
    attrelid: 0,
    attname: name_init(b"cmin"),
    atttypid: CIDOID as Oid,
    attlen: size_of::<CommandId>() as int16,
    attnum: MinCommandIdAttributeNumber as int16,
    atttypmod: -1,
    attndims: 0,
    attbyval: true,
    attalign: TYPALIGN_INT as c_char,
    attstorage: TYPSTORAGE_PLAIN as c_char,
    attcompression: 0,
    attnotnull: true,
    atthasdef: false,
    atthasmissing: false,
    attidentity: 0,
    attgenerated: 0,
    attisdropped: false,
    attislocal: true,
    attinhcount: 0,
    attcollation: 0,
};

static a4: FormData_pg_attribute = FormData_pg_attribute {
    attrelid: 0,
    attname: name_init(b"xmax"),
    atttypid: XIDOID as Oid,
    attlen: size_of::<TransactionId>() as int16,
    attnum: MaxTransactionIdAttributeNumber as int16,
    atttypmod: -1,
    attndims: 0,
    attbyval: true,
    attalign: TYPALIGN_INT as c_char,
    attstorage: TYPSTORAGE_PLAIN as c_char,
    attcompression: 0,
    attnotnull: true,
    atthasdef: false,
    atthasmissing: false,
    attidentity: 0,
    attgenerated: 0,
    attisdropped: false,
    attislocal: true,
    attinhcount: 0,
    attcollation: 0,
};

static a5: FormData_pg_attribute = FormData_pg_attribute {
    attrelid: 0,
    attname: name_init(b"cmax"),
    atttypid: CIDOID as Oid,
    attlen: size_of::<CommandId>() as int16,
    attnum: MaxCommandIdAttributeNumber as int16,
    atttypmod: -1,
    attndims: 0,
    attbyval: true,
    attalign: TYPALIGN_INT as c_char,
    attstorage: TYPSTORAGE_PLAIN as c_char,
    attcompression: 0,
    attnotnull: true,
    atthasdef: false,
    atthasmissing: false,
    attidentity: 0,
    attgenerated: 0,
    attisdropped: false,
    attislocal: true,
    attinhcount: 0,
    attcollation: 0,
};

/*
 * We decided to call this attribute "tableoid" rather than say
 * "classoid" on the basis that in the future there may be more than one
 * table of a particular class/type. In any case table is still the word
 * used in SQL.
 */
static a6: FormData_pg_attribute = FormData_pg_attribute {
    attrelid: 0,
    attname: name_init(b"tableoid"),
    atttypid: OIDOID as Oid,
    attlen: size_of::<Oid>() as int16,
    attnum: TableOidAttributeNumber as int16,
    atttypmod: -1,
    attndims: 0,
    attbyval: true,
    attalign: TYPALIGN_INT as c_char,
    attstorage: TYPSTORAGE_PLAIN as c_char,
    attcompression: 0,
    attnotnull: true,
    atthasdef: false,
    atthasmissing: false,
    attidentity: 0,
    attgenerated: 0,
    attisdropped: false,
    attislocal: true,
    attinhcount: 0,
    attcollation: 0,
};

/*
 * `static const FormData_pg_attribute *const SysAtt[]`.  A shared reference
 * has the layout of a pointer, so the array is the C's array of pointers;
 * AddNewAttributeTuples() passes its address to CreateTupleDesc(), which only
 * reads through it.
 */
static SysAtt: [&FormData_pg_attribute; 6] = [&a1, &a2, &a3, &a4, &a5, &a6];

/*
 * This function returns a Form_pg_attribute pointer for a system attribute.
 * Note that we elog if the presented attno is invalid, which would only
 * happen if there's a problem upstream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SystemAttributeDefinition(
    attno: AttrNumber,
) -> *const FormData_pg_attribute {
    pg_func!(SystemAttributeDefinition);
    /* lengthof(SysAtt) */
    if attno >= 0 || (attno as c_int) < -(SysAtt.len() as c_int) {
        elog!(ERROR, "invalid system attribute number %d", attno as c_int);
    }
    /* the test above keeps -attno - 1 in 0 .. lengthof(SysAtt) - 1 */
    SysAtt[(-(attno as c_int) - 1) as usize]
}

/*
 * If the given name is a system attribute name, return a Form_pg_attribute
 * pointer for a prototype definition.  If not, return NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SystemAttributeByName(
    attname: *const c_char,
) -> *const FormData_pg_attribute {
    let mut j: c_int;

    j = 0;
    /* lengthof(SysAtt) */
    while j < SysAtt.len() as c_int {
        let att: *const FormData_pg_attribute = SysAtt[j as usize];

        if strcmp(NameStr(&raw const (*att).attname), attname) == 0 {
            return att;
        }
        j += 1;
    }

    null()
}

/* ----------------------------------------------------------------
 *				XXX END OF UGLY HARD CODED BADNESS XXX
 * ----------------------------------------------------------------
 */

/* ----------------------------------------------------------------
 *		heap_create		- Create an uncataloged heap relation
 *
 *		Note API change: the caller must now always provide the OID
 *		to use for the relation.  The relfilenumber may be (and in
 *		the simplest cases is) left unspecified.
 *
 *		create_storage indicates whether or not to create the storage.
 *		However, even if create_storage is true, no storage will be
 *		created if the relkind is one that doesn't have storage.
 *
 *		rel->rd_rel is initialized by RelationBuildLocalRelation,
 *		and is mostly zeroes at return.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_create(
    relname: *const c_char,
    relnamespace: Oid,
    mut reltablespace: Oid,
    relid: Oid,
    mut relfilenumber: RelFileNumber,
    accessmtd: Oid,
    tupDesc: TupleDesc,
    relkind: c_char,
    relpersistence: c_char,
    shared_relation: bool,
    mapped_relation: bool,
    allow_system_table_mods: bool,
    relfrozenxid: *mut TransactionId,
    relminmxid: *mut MultiXactId,
    mut create_storage: bool,
) -> Relation {
    pg_func!(heap_create);
    let rel: Relation;

    /* The caller must have provided an OID for the relation. */
    Assert!(OidIsValid(relid));

    /*
     * Don't allow creating relations in pg_catalog directly, even though it
     * is allowed to move user defined relations there. Semantics with search
     * paths including pg_catalog are too confusing for now.
     *
     * But allow creating indexes on relations in pg_catalog even if
     * allow_system_table_mods = off, upper layers already guarantee it's on a
     * user defined relation, not a system one.
     */
    if !allow_system_table_mods
        && ((IsCatalogNamespace(relnamespace) && relkind != RELKIND_INDEX as c_char)
            || IsToastNamespace(relnamespace))
        && IsNormalProcessingMode()
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!(
                "permission denied to create \"%s.%s\"",
                get_namespace_name(relnamespace),
                relname
            ),
            errdetail!("System catalog modifications are currently disallowed.")
        );
    }

    *relfrozenxid = InvalidTransactionId;
    *relminmxid = InvalidMultiXactId;

    /*
     * Force reltablespace to zero if the relation kind does not support
     * tablespaces.  This is mainly just for cleanliness' sake.
     */
    if !RELKIND_HAS_TABLESPACE(relkind) {
        reltablespace = InvalidOid;
    }

    /* Don't create storage for relkinds without physical storage. */
    if !RELKIND_HAS_STORAGE(relkind) {
        create_storage = false;
    } else {
        /*
         * If relfilenumber is unspecified by the caller then create storage
         * with oid same as relid.
         */
        if !RelFileNumberIsValid(relfilenumber) {
            relfilenumber = relid;
        }
    }

    /*
     * Never allow a pg_class entry to explicitly specify the database's
     * default tablespace in reltablespace; force it to zero instead. This
     * ensures that if the database is cloned with a different default
     * tablespace, the pg_class entry will still match where CREATE DATABASE
     * will put the physically copied relation.
     *
     * Yes, this is a bit of a hack.
     */
    if reltablespace == MyDatabaseTableSpace {
        reltablespace = InvalidOid;
    }

    /*
     * build the relcache entry.
     */
    rel = RelationBuildLocalRelation(
        relname,
        relnamespace,
        tupDesc,
        relid,
        accessmtd,
        relfilenumber,
        reltablespace,
        shared_relation,
        mapped_relation,
        relpersistence,
        relkind,
    );

    /*
     * Have the storage manager create the relation's disk file, if needed.
     *
     * For tables, the AM callback creates both the main and the init fork.
     * For others, only the main fork is created; the other forks will be
     * created on demand.
     */
    if create_storage {
        if RELKIND_HAS_TABLE_AM((*(*rel).rd_rel).relkind) {
            table_relation_set_new_filelocator(
                rel,
                &raw const (*rel).rd_locator,
                relpersistence,
                relfrozenxid,
                relminmxid,
            );
        } else if RELKIND_HAS_STORAGE((*(*rel).rd_rel).relkind) {
            RelationCreateStorage((*rel).rd_locator, relpersistence, true);
        } else {
            Assert!(false);
        }
    }

    /*
     * If a tablespace is specified, removal of that tablespace is normally
     * protected by the existence of a physical file; but for relations with
     * no files, add a pg_shdepend entry to account for that.
     */
    if !create_storage && reltablespace != InvalidOid {
        recordDependencyOnTablespace(RelationRelationId as Oid, relid, reltablespace);
    }

    /* ensure that stats are dropped if transaction aborts */
    pgstat_create_relation(rel);

    rel
}

/* ----------------------------------------------------------------
 *		heap_create_with_catalog		- Create a cataloged relation
 *
 *		this is done in multiple steps:
 *
 *		1) CheckAttributeNamesTypes() is used to make certain the tuple
 *		   descriptor contains a valid set of attribute names and types
 *
 *		2) pg_class is opened and get_relname_relid()
 *		   performs a scan to ensure that no relation with the
 *		   same name already exists.
 *
 *		3) heap_create() is called to create the new relation on disk.
 *
 *		4) TypeCreate() is called to define a new type corresponding
 *		   to the new relation.
 *
 *		5) AddNewRelationTuple() is called to register the
 *		   relation in pg_class.
 *
 *		6) AddNewAttributeTuples() is called to register the
 *		   new relation's schema in pg_attribute.
 *
 *		7) StoreConstraints() is called			- vadim 08/22/97
 *
 *		8) the relations are closed and the new relation's oid
 *		   is returned.
 *
 * ----------------------------------------------------------------
 */

/* --------------------------------
 *		CheckAttributeNamesTypes
 *
 *		this is used to make certain the tuple descriptor contains a
 *		valid set of attribute names and datatypes.  a problem simply
 *		generates ereport(ERROR) which aborts the current transaction.
 *
 *		relkind is the relkind of the relation to be created.
 *		flags controls which datatypes are allowed, cf CheckAttributeType.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckAttributeNamesTypes(
    tupdesc: TupleDesc,
    relkind: c_char,
    flags: c_int,
) {
    pg_func!(CheckAttributeNamesTypes);
    let mut i: c_int;
    let mut j: c_int;
    let natts: c_int = (*tupdesc).natts;

    /* Sanity check on column count */
    if natts < 0 || natts > MaxHeapAttributeNumber as c_int {
        ereport!(
            ERROR,
            errcode(ERRCODE_TOO_MANY_COLUMNS),
            errmsg!(
                "tables can have at most %d columns",
                MaxHeapAttributeNumber as c_int
            )
        );
    }

    /*
     * first check for collision with system attribute names
     *
     * Skip this for a view or type relation, since those don't have system
     * attributes.
     */
    if relkind != RELKIND_VIEW as c_char && relkind != RELKIND_COMPOSITE_TYPE as c_char {
        i = 0;
        while i < natts {
            let attr: Form_pg_attribute = TupleDescAttr(tupdesc, i);

            if !SystemAttributeByName(NameStr(&raw const (*attr).attname)).is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DUPLICATE_COLUMN),
                    errmsg!(
                        "column name \"%s\" conflicts with a system column name",
                        NameStr(&raw const (*attr).attname)
                    )
                );
            }
            i += 1;
        }
    }

    /*
     * next check for repeated attribute names
     */
    i = 1;
    while i < natts {
        j = 0;
        while j < i {
            if strcmp(
                NameStr(&raw const (*TupleDescAttr(tupdesc, j)).attname),
                NameStr(&raw const (*TupleDescAttr(tupdesc, i)).attname),
            ) == 0
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DUPLICATE_COLUMN),
                    errmsg!(
                        "column name \"%s\" specified more than once",
                        NameStr(&raw const (*TupleDescAttr(tupdesc, j)).attname)
                    )
                );
            }
            j += 1;
        }
        i += 1;
    }

    /*
     * next check the attribute types
     */
    i = 0;
    while i < natts {
        let attr: Form_pg_attribute = TupleDescAttr(tupdesc, i);

        if (*attr).attisdropped {
            i += 1;
            continue;
        }
        CheckAttributeType(
            NameStr(&raw const (*attr).attname),
            (*attr).atttypid,
            (*attr).attcollation,
            NIL, /* assume we're creating a new rowtype */
            flags
                | (if (*attr).attgenerated == ATTRIBUTE_GENERATED_VIRTUAL as c_char {
                    CHKATYPE_IS_VIRTUAL as c_int
                } else {
                    0
                }),
        );
        i += 1;
    }
}

/* --------------------------------
 *		CheckAttributeType
 *
 *		Verify that the proposed datatype of an attribute is legal.
 *		This is needed mainly because there are types (and pseudo-types)
 *		in the catalogs that we do not support as elements of real tuples.
 *		We also check some other properties required of a table column.
 *
 * If the attribute is being proposed for addition to an existing table or
 * composite type, pass a one-element list of the rowtype OID as
 * containing_rowtypes.  When checking a to-be-created rowtype, it's
 * sufficient to pass NIL, because there could not be any recursive reference
 * to a not-yet-existing rowtype.
 *
 * flags is a bitmask controlling which datatypes we allow.  For the most
 * part, pseudo-types are disallowed as attribute types, but there are some
 * exceptions: ANYARRAYOID, RECORDOID, and RECORDARRAYOID can be allowed
 * in some cases.  (This works because values of those type classes are
 * self-identifying to some extent.  However, RECORDOID and RECORDARRAYOID
 * are reliably identifiable only within a session, since the identity info
 * may use a typmod that is only locally assigned.  The caller is expected
 * to know whether these cases are safe.)
 *
 * flags can also control the phrasing of the error messages.  If
 * CHKATYPE_IS_PARTKEY is specified, "attname" should be a partition key
 * column number as text, not a real column name.
 *
 * attname can be NULL when checking an expression that has no column name,
 * such as an extended statistics expression. This can't be combined with
 * CHKATYPE_IS_PARTKEY or CHKATYPE_IS_VIRTUAL.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckAttributeType(
    attname: *const c_char,
    atttypid: Oid,
    attcollation: Oid,
    mut containing_rowtypes: *mut List,
    flags: c_int,
) {
    pg_func!(CheckAttributeType);
    let att_typtype: c_char = get_typtype(atttypid);
    let att_typelem: Oid;

    Assert!(
        !attname.is_null()
            || (flags & (CHKATYPE_IS_PARTKEY as c_int | CHKATYPE_IS_VIRTUAL as c_int)) == 0
    );

    /* since this function recurses, it could be driven to stack overflow */
    check_stack_depth();

    if att_typtype == TYPTYPE_PSEUDO as c_char {
        /*
         * We disallow pseudo-type columns, with the exception of ANYARRAY,
         * RECORD, and RECORD[] when the caller says that those are OK.
         *
         * We don't need to worry about recursive containment for RECORD and
         * RECORD[] because (a) no named composite type should be allowed to
         * contain those, and (b) two "anonymous" record types couldn't be
         * considered to be the same type, so infinite recursion isn't
         * possible.
         */
        if !((atttypid == ANYARRAYOID as Oid && (flags & CHKATYPE_ANYARRAY as c_int) != 0)
            || (atttypid == RECORDOID as Oid && (flags & CHKATYPE_ANYRECORD as c_int) != 0)
            || (atttypid == RECORDARRAYOID as Oid && (flags & CHKATYPE_ANYRECORD as c_int) != 0))
        {
            if (flags & CHKATYPE_IS_PARTKEY as c_int) != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                    /* translator: first %s is an integer not a name */
                    errmsg!(
                        "partition key column %s has pseudo-type %s",
                        attname,
                        format_type_be(atttypid)
                    )
                );
            } else if !attname.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                    errmsg!(
                        "column \"%s\" has pseudo-type %s",
                        attname,
                        format_type_be(atttypid)
                    )
                );
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                    errmsg!("expression has pseudo-type %s", format_type_be(atttypid))
                );
            }
        }
    } else if att_typtype == TYPTYPE_DOMAIN as c_char {
        /*
         * Prevent virtual generated columns from having a domain type.  We
         * would have to enforce domain constraints when columns underlying
         * the generated column change.  This could possibly be implemented,
         * but it's not.
         */
        if (flags & CHKATYPE_IS_VIRTUAL as c_int) != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "virtual generated column \"%s\" cannot have a domain type",
                    attname
                )
            );
        }

        /*
         * If it's a domain, recurse to check its base type.
         */
        CheckAttributeType(
            attname,
            getBaseType(atttypid),
            attcollation,
            containing_rowtypes,
            flags,
        );
    } else if att_typtype == TYPTYPE_COMPOSITE as c_char {
        /*
         * For a composite type, recurse into its attributes.
         */
        let relation: Relation;
        let tupdesc: TupleDesc;
        let mut i: c_int;

        /*
         * Check for self-containment.  Eventually we might be able to allow
         * this (just return without complaint, if so) but it's not clear how
         * many other places would require anti-recursion defenses before it
         * would be safe to allow tables to contain their own rowtype.
         */
        if list_member_oid(containing_rowtypes, atttypid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!(
                    "composite type %s cannot be made a member of itself",
                    format_type_be(atttypid)
                )
            );
        }

        containing_rowtypes = lappend_oid(containing_rowtypes, atttypid);

        /*
         * Lock the composite type relation to prevent its attributes from
         * being modified in an incompatible way until we record the
         * dependency to it and commit.
         */
        relation = relation_open(get_typ_typrelid(atttypid), AccessShareLock as LOCKMODE);

        tupdesc = RelationGetDescr(relation);

        i = 0;
        while i < (*tupdesc).natts {
            let attr: Form_pg_attribute = TupleDescAttr(tupdesc, i);

            if (*attr).attisdropped {
                i += 1;
                continue;
            }
            CheckAttributeType(
                NameStr(&raw const (*attr).attname),
                (*attr).atttypid,
                (*attr).attcollation,
                containing_rowtypes,
                flags & !(CHKATYPE_IS_PARTKEY as c_int),
            );
            i += 1;
        }

        relation_close(relation, NoLock as LOCKMODE);

        /* the C assigns the result and never reads it again */
        #[allow(unused_assignments)]
        {
            containing_rowtypes = list_delete_last(containing_rowtypes);
        }
    } else if att_typtype == TYPTYPE_RANGE as c_char {
        /*
         * If it's a range, recurse to check its subtype.
         */
        CheckAttributeType(
            attname,
            get_range_subtype(atttypid),
            get_range_collation(atttypid),
            containing_rowtypes,
            flags,
        );
    } else if att_typtype == TYPTYPE_MULTIRANGE as c_char {
        /*
         * If it's a multirange, recurse to check its plain range type.
         */
        CheckAttributeType(
            attname,
            get_multirange_range(atttypid),
            InvalidOid, /* range types are not collatable */
            containing_rowtypes,
            flags,
        );
    } else if OidIsValid({
        att_typelem = get_element_type(atttypid);
        att_typelem
    }) {
        /*
         * Must recurse into array types, too, in case they are composite.
         */
        CheckAttributeType(
            attname,
            att_typelem,
            attcollation,
            containing_rowtypes,
            flags,
        );
    }

    /*
     * For consistency with check_virtual_generated_security().
     */
    if (flags & CHKATYPE_IS_VIRTUAL as c_int) != 0 && atttypid >= FirstUnpinnedObjectId as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "virtual generated column \"%s\" cannot have a user-defined type",
                attname
            ),
            errdetail!(
                "Virtual generated columns that make use of user-defined types are not yet supported."
            )
        );
    }

    /*
     * This might not be strictly invalid per SQL standard, but it is pretty
     * useless, and it cannot be dumped, so we must disallow it.
     */
    if !OidIsValid(attcollation) && type_is_collatable(atttypid) {
        if (flags & CHKATYPE_IS_PARTKEY as c_int) != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                /* translator: first %s is an integer not a name */
                errmsg!(
                    "no collation was derived for partition key column %s with collatable type %s",
                    attname,
                    format_type_be(atttypid)
                ),
                errhint!("Use the COLLATE clause to set the collation explicitly.")
            );
        } else if !attname.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!(
                    "no collation was derived for column \"%s\" with collatable type %s",
                    attname,
                    format_type_be(atttypid)
                ),
                errhint!("Use the COLLATE clause to set the collation explicitly.")
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!(
                    "no collation was derived for expression with collatable type %s",
                    format_type_be(atttypid)
                ),
                errhint!("Use the COLLATE clause to set the collation explicitly.")
            );
        }
    }
}

/*
 * InsertPgAttributeTuples
 *		Construct and insert a set of tuples in pg_attribute.
 *
 * Caller has already opened and locked pg_attribute.  tupdesc contains the
 * attributes to insert.  tupdesc_extra supplies the values for certain
 * variable-length/nullable pg_attribute fields and must contain the same
 * number of elements as tupdesc or be NULL.  The other variable-length fields
 * of pg_attribute are always initialized to null values.
 *
 * indstate is the index state for CatalogTupleInsertWithInfo.  It can be
 * passed as NULL, in which case we'll fetch the necessary info.  (Don't do
 * this when inserting multiple attributes, because it's a tad more
 * expensive.)
 *
 * new_rel_oid is the relation OID assigned to the attributes inserted.
 * If set to InvalidOid, the relation OID from tupdesc is used instead.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InsertPgAttributeTuples(
    pg_attribute_rel: Relation,
    tupdesc: TupleDesc,
    new_rel_oid: Oid,
    tupdesc_extra: *const FormExtraData_pg_attribute,
    mut indstate: CatalogIndexState,
) {
    let slot: *mut *mut TupleTableSlot;
    let td: TupleDesc;
    let nslots: c_int;
    let mut natts: c_int = 0;
    let mut slotCount: c_int = 0;
    let mut close_index: bool = false;

    /* slot[slotCount]->tts_values[anum - 1], as a place */
    macro_rules! slot_value {
        ($anum:expr) => {
            *(**slot.offset(slotCount as isize))
                .tts_values
                .offset(($anum - 1) as isize)
        };
    }
    /* slot[slotCount]->tts_isnull[anum - 1], as a place */
    macro_rules! slot_isnull {
        ($anum:expr) => {
            *(**slot.offset(slotCount as isize))
                .tts_isnull
                .offset(($anum - 1) as isize)
        };
    }

    td = RelationGetDescr(pg_attribute_rel);

    /* Initialize the number of slots to use */
    /*
     * Min() of an int and a size_t: compared, and chosen, in size_t, then
     * assigned to the int.
     */
    nslots = Min(
        (*tupdesc).natts as usize,
        MAX_CATALOG_MULTI_INSERT_BYTES as usize / size_of::<FormData_pg_attribute>(),
    ) as c_int;
    slot = palloc_array::<*mut TupleTableSlot>(nslots as Size);
    {
        let mut i: c_int = 0;
        while i < nslots {
            *slot.offset(i as isize) = MakeSingleTupleTableSlot(td, &raw const TTSOpsHeapTuple);
            i += 1;
        }
    }

    while natts < (*tupdesc).natts {
        let attrs: Form_pg_attribute = TupleDescAttr(tupdesc, natts);
        let attrs_extra: *const FormExtraData_pg_attribute = if !tupdesc_extra.is_null() {
            tupdesc_extra.offset(natts as isize)
        } else {
            null()
        };

        ExecClearTuple(*slot.offset(slotCount as isize));

        memset(
            (**slot.offset(slotCount as isize))
                .tts_isnull
                .cast::<c_void>(),
            false as c_int,
            (*(**slot.offset(slotCount as isize)).tts_tupleDescriptor).natts as usize
                * size_of::<bool>(),
        );

        if new_rel_oid != InvalidOid {
            slot_value!(Anum_pg_attribute_attrelid) = ObjectIdGetDatum(new_rel_oid);
        } else {
            slot_value!(Anum_pg_attribute_attrelid) = ObjectIdGetDatum((*attrs).attrelid);
        }

        slot_value!(Anum_pg_attribute_attname) = NameGetDatum(&raw const (*attrs).attname);
        slot_value!(Anum_pg_attribute_atttypid) = ObjectIdGetDatum((*attrs).atttypid);
        slot_value!(Anum_pg_attribute_attlen) = Int16GetDatum((*attrs).attlen);
        slot_value!(Anum_pg_attribute_attnum) = Int16GetDatum((*attrs).attnum);
        slot_value!(Anum_pg_attribute_atttypmod) = Int32GetDatum((*attrs).atttypmod);
        slot_value!(Anum_pg_attribute_attndims) = Int16GetDatum((*attrs).attndims);
        slot_value!(Anum_pg_attribute_attbyval) = BoolGetDatum((*attrs).attbyval);
        slot_value!(Anum_pg_attribute_attalign) = CharGetDatum((*attrs).attalign);
        slot_value!(Anum_pg_attribute_attstorage) = CharGetDatum((*attrs).attstorage);
        slot_value!(Anum_pg_attribute_attcompression) = CharGetDatum((*attrs).attcompression);
        slot_value!(Anum_pg_attribute_attnotnull) = BoolGetDatum((*attrs).attnotnull);
        slot_value!(Anum_pg_attribute_atthasdef) = BoolGetDatum((*attrs).atthasdef);
        slot_value!(Anum_pg_attribute_atthasmissing) = BoolGetDatum((*attrs).atthasmissing);
        slot_value!(Anum_pg_attribute_attidentity) = CharGetDatum((*attrs).attidentity);
        slot_value!(Anum_pg_attribute_attgenerated) = CharGetDatum((*attrs).attgenerated);
        slot_value!(Anum_pg_attribute_attisdropped) = BoolGetDatum((*attrs).attisdropped);
        slot_value!(Anum_pg_attribute_attislocal) = BoolGetDatum((*attrs).attislocal);
        slot_value!(Anum_pg_attribute_attinhcount) = Int16GetDatum((*attrs).attinhcount);
        slot_value!(Anum_pg_attribute_attcollation) = ObjectIdGetDatum((*attrs).attcollation);
        if !attrs_extra.is_null() {
            slot_value!(Anum_pg_attribute_attstattarget) = (*attrs_extra).attstattarget.value;
            slot_isnull!(Anum_pg_attribute_attstattarget) = (*attrs_extra).attstattarget.isnull;

            slot_value!(Anum_pg_attribute_attoptions) = (*attrs_extra).attoptions.value;
            slot_isnull!(Anum_pg_attribute_attoptions) = (*attrs_extra).attoptions.isnull;
        } else {
            slot_isnull!(Anum_pg_attribute_attstattarget) = true;
            slot_isnull!(Anum_pg_attribute_attoptions) = true;
        }

        /*
         * The remaining fields are not set for new columns.
         */
        slot_isnull!(Anum_pg_attribute_attacl) = true;
        slot_isnull!(Anum_pg_attribute_attfdwoptions) = true;
        slot_isnull!(Anum_pg_attribute_attmissingval) = true;

        ExecStoreVirtualTuple(*slot.offset(slotCount as isize));
        slotCount += 1;

        /*
         * If slots are full or the end of processing has been reached, insert
         * a batch of tuples.
         */
        if slotCount == nslots || natts == (*tupdesc).natts - 1 {
            /* fetch index info only when we know we need it */
            if indstate.is_null() {
                indstate = CatalogOpenIndexes(pg_attribute_rel);
                close_index = true;
            }

            /* insert the new tuples and update the indexes */
            CatalogTuplesMultiInsertWithInfo(pg_attribute_rel, slot, slotCount, indstate);
            slotCount = 0;
        }

        natts += 1;
    }

    if close_index {
        CatalogCloseIndexes(indstate);
    }
    {
        let mut i: c_int = 0;
        while i < nslots {
            ExecDropSingleTupleTableSlot(*slot.offset(i as isize));
            i += 1;
        }
    }
    pfree(slot.cast::<c_void>());
}

/* --------------------------------
 *		AddNewAttributeTuples
 *
 *		this registers the new relation's schema by adding
 *		tuples to pg_attribute.
 * --------------------------------
 */
unsafe fn AddNewAttributeTuples(
    new_rel_oid: Oid,
    tupdesc: TupleDesc,
    relkind: c_char,
    attversion: XLogRecPtr,
) {
    let rel: Relation;
    let indstate: CatalogIndexState;
    let natts: c_int = (*tupdesc).natts;
    let mut myself = MaybeUninit::<ObjectAddress>::uninit();
    let mut referenced = MaybeUninit::<ObjectAddress>::uninit();
    let mut attrs_extra: *mut FormExtraData_pg_attribute = null_mut();

    /*
     * Attribute versions are passed down to InsertPgAttributeTuples() via its
     * tupdesc_extra argument, for which we need to allocate space.
     */
    if !XLogRecPtrIsInvalid(attversion) || IsBinaryUpgrade {
        attrs_extra = palloc0_array::<FormExtraData_pg_attribute>(natts as Size);
    }

    /*
     * If asked to, set the version of each new attribute to attversion.
     */
    if !XLogRecPtrIsInvalid(attversion) {
        let optval: Datum = attoptions_set_version(0 as Datum, true, attversion);

        Assert!(!IsBinaryUpgrade);

        let mut i: c_int = 0;
        while i < natts {
            (*attrs_extra.offset(i as isize)).attstattarget.isnull = true;
            (*attrs_extra.offset(i as isize)).attoptions.value = optval;
            (*attrs_extra.offset(i as isize)).attoptions.isnull = false;
            i += 1;
        }

        /*
         * Note that the relcache entry will not be consistent until the next
         * CommandCounterIncrement(). That's fine, nobody will form tuples
         * before that.
         */
    } else if IsBinaryUpgrade {
        /*
         * Binary upgrade supplies a version per attribute instead, already
         * set in the descriptor by SetBinaryUpgradeAttributeVersions().  A
         * relation whose attributes are not versioned, never had them set,
         * and ends up with the NULL attoptions it would have had anyway.
         */
        let mut i: c_int = 0;
        while i < natts {
            let version: XLogRecPtr = TupleDescGetAttrVersion(tupdesc, (i + 1) as AttrNumber);

            (*attrs_extra.offset(i as isize)).attstattarget.isnull = true;

            /* an unversioned attribute has no version to store */
            if XLogRecPtrIsInvalid(version) {
                (*attrs_extra.offset(i as isize)).attoptions.isnull = true;
            } else {
                (*attrs_extra.offset(i as isize)).attoptions.value =
                    attoptions_set_version(0 as Datum, true, version);
                (*attrs_extra.offset(i as isize)).attoptions.isnull = false;
            }
            i += 1;
        }
    }

    /*
     * open pg_attribute and its indexes.
     */
    rel = table_open(AttributeRelationId as Oid, RowExclusiveLock as LOCKMODE);

    indstate = CatalogOpenIndexes(rel);

    InsertPgAttributeTuples(rel, tupdesc, new_rel_oid, attrs_extra, indstate);

    /* add dependencies on their datatypes and collations */
    let mut i: c_int = 0;
    while i < natts {
        let attr: Form_pg_attribute = TupleDescAttr(tupdesc, i);

        if (*attr).attisdropped {
            i += 1;
            continue;
        }

        /* Add dependency info */
        ObjectAddressSubSet(
            myself.as_mut_ptr(),
            RelationRelationId as Oid,
            new_rel_oid,
            i + 1,
        );
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            TypeRelationId as Oid,
            (*attr).atttypid,
        );
        recordDependencyOn(myself.as_ptr(), referenced.as_ptr(), DEPENDENCY_NORMAL);

        /* The default collation is pinned, so don't bother recording it */
        if OidIsValid((*attr).attcollation) && (*attr).attcollation != DEFAULT_COLLATION_OID as Oid
        {
            ObjectAddressSet(
                referenced.as_mut_ptr(),
                CollationRelationId as Oid,
                (*attr).attcollation,
            );
            recordDependencyOn(myself.as_ptr(), referenced.as_ptr(), DEPENDENCY_NORMAL);
        }
        i += 1;
    }

    /*
     * Next we add the system attributes.  Skip all for a view or type
     * relation.  We don't bother with making datatype dependencies here,
     * since presumably all these types are pinned.
     */
    if relkind != RELKIND_VIEW as c_char && relkind != RELKIND_COMPOSITE_TYPE as c_char {
        let td: TupleDesc;

        /* lengthof(SysAtt), (FormData_pg_attribute **) &SysAtt */
        td = CreateTupleDesc(
            SysAtt.len() as c_int,
            (&raw const SysAtt)
                .cast::<*mut FormData_pg_attribute>()
                .cast_mut(),
        );

        InsertPgAttributeTuples(rel, td, new_rel_oid, null(), indstate);
        FreeTupleDesc(td);
    }

    /*
     * clean up
     */
    CatalogCloseIndexes(indstate);

    table_close(rel, RowExclusiveLock as LOCKMODE);
}

/*
 * Stamp the descriptor with the attribute versions pg_dump supplied for this
 * relation and consume them.
 *
 * The versions have to be in the descriptor before AddNewAttributeTuples()
 * writes the pg_attribute rows, because the same statement can go on to
 * parse-analyze an expression - a partition key expression, say - embedding a
 * composite constant of the row type being created.  Such a constant is
 * stamped with the version in effect at that moment, so a fixup afterwards
 * would strand the datum.
 */
unsafe fn SetBinaryUpgradeAttributeVersions(tupdesc: TupleDesc, relname: *const c_char) {
    pg_func!(SetBinaryUpgradeAttributeVersions);
    let pending: *mut BinaryUpgradeAttributeVersions = binary_upgrade_next_attribute_versions;

    if pending.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "attribute version values not set for \"%s\" when in binary upgrade mode",
                relname
            )
        );
    }
    if (*pending).natts != (*tupdesc).natts {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "expected %d attribute version values for \"%s\" when in binary upgrade mode, got %d",
                (*tupdesc).natts,
                relname,
                (*pending).natts
            )
        );
    }

    let mut i: c_int = 0;
    while i < (*tupdesc).natts {
        TupleDescSetAttrVersion(
            tupdesc,
            (i + 1) as AttrNumber,
            *(*pending).versions.as_ptr().offset(i as isize),
        );
        i += 1;
    }

    /* like RelationBuildTupleDesc(), the aggregate is the last attribute's */
    if (*tupdesc).natts > 0 {
        TupleDescSetVersion(
            tupdesc,
            TupleDescGetAttrVersion(tupdesc, (*tupdesc).natts as AttrNumber),
        );
    }

    /* otherwise we'd error out later, which would be harder to debug */
    CheckAttributeVersions(tupdesc, relname, ERROR as c_int);

    binary_upgrade_next_attribute_versions = null_mut();
    pfree(pending.cast::<c_void>());
}

/*
 * Return the next attribute version.
 *
 * While it would be attractive to always use the LSN of a catalog
 * modification related to the DDL being run as the version of an attribute,
 * that is not always viable: E.g. when altering a column type, there
 * currently is no catalog update before the update of the pg_attribute row.
 *
 * To deal with that case, we use GetXLogInsertRecPtr(), which is guaranteed
 * to be bigger than any already used attribute version (being the LSN of a
 * future WAL insertion). Another concurrent ALTER could get the same version,
 * but due to the per-object locking, that would have to be on a different
 * object.
 *
 * We could sometimes use the LSN of a related WAL record and sometimes
 * GetXLogInsertRecPtr(), but that does not seem advantageous.
 *
 * XLogAssignLSN() would be the more direct way to obtain a distinct LSN, but
 * it isn't available in the back branches. GetXLogInsertRecPtr() suffices, as
 * the pg_attribute row storing a version is always WAL-logged, which advances
 * the insert position before the same attribute can be assigned its next
 * version.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetNextAttributeVersion() -> XLogRecPtr {
    GetXLogInsertRecPtr()
}

/*
 * Return a copy of the pg_attribute tuple with the attribute version updated
 * to version.
 *
 * This is used directly by outside code that needs to set the version of an
 * attribute as part of a larger catalog update, where we do not want to do a
 * CommandCounterIncrement() making an intermediary state visible.  It also is
 * used as an implementation detail of SetAttributeVersions().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetAttributeVersionInTuple(
    attrelation: Relation,
    tuple: HeapTuple,
    version: XLogRecPtr,
) -> HeapTuple {
    pg_func!(SetAttributeVersionInTuple);
    let mut isnull: bool = false;
    let mut attoptions: Datum;
    let mut valuesAtt: [Datum; Natts_pg_attribute as usize] = [0; Natts_pg_attribute as usize];
    let mut nullsAtt: [bool; Natts_pg_attribute as usize] = [false; Natts_pg_attribute as usize];
    let mut replacesAtt: [bool; Natts_pg_attribute as usize] = [false; Natts_pg_attribute as usize];
    let oldVersion: XLogRecPtr;
    let newtuple: HeapTuple;

    Assert!(version != InvalidXLogRecPtr as XLogRecPtr);

    attoptions = heap_getattr(
        tuple,
        Anum_pg_attribute_attoptions as c_int,
        (*attrelation).rd_att,
        &raw mut isnull,
    );
    oldVersion = attoptions_get_version(attoptions, isnull);

    /*
     * Crucial property, so it seems worth verifying this even in non-assert
     * builds.
     */
    if oldVersion >= version {
        elog!(ERROR, "version of attribute is not increasing");
    }

    attoptions = attoptions_set_version(attoptions, isnull, version);

    valuesAtt[(Anum_pg_attribute_attoptions - 1) as usize] = attoptions;
    replacesAtt[(Anum_pg_attribute_attoptions - 1) as usize] = true;
    nullsAtt[(Anum_pg_attribute_attoptions - 1) as usize] = false;

    newtuple = heap_modify_tuple(
        tuple,
        RelationGetDescr(attrelation),
        valuesAtt.as_mut_ptr(),
        nullsAtt.as_mut_ptr(),
        replacesAtt.as_mut_ptr(),
    );

    newtuple
}

/*
 * Update the attribute version for all attributes between fromAttnum and
 * rd_rel->relnatts (including dropped columns).
 *
 * This is used to maintain the invariant that attribute versions are
 * monotonic.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetAttributeVersions(
    rel: Relation,
    fromAttnum: AttrNumber,
    version: XLogRecPtr,
) {
    pg_func!(SetAttributeVersions);
    let attrelation: Relation;
    let relid: Oid = RelationGetRelid(rel);
    let natts: c_int = RelationGetNumberOfAttributes(rel) as c_int;

    /* the caller should still hold a lock */
    attrelation = table_open(AttributeRelationId as Oid, NoLock as LOCKMODE);
    Assert!(CheckRelationLockedByMe(
        attrelation,
        RowExclusiveLock as LOCKMODE,
        true
    ));

    /* the AttrNumber is promoted to int for the comparison */
    let mut attnum: AttrNumber = fromAttnum;
    while (attnum as c_int) <= natts {
        let tuple: HeapTuple;
        let newtuple: HeapTuple;

        tuple = SearchSysCache2(
            ATTNUM as SysCacheIdentifier,
            ObjectIdGetDatum(relid),
            Int16GetDatum(attnum),
        );
        if !HeapTupleIsValid(tuple) {
            elog!(
                ERROR,
                "could not find attribute %d of relation %u",
                attnum as c_int,
                relid
            );
        }

        newtuple = SetAttributeVersionInTuple(attrelation, tuple, version);

        ReleaseSysCache(tuple);

        CatalogTupleUpdate(attrelation, &raw const (*newtuple).t_self, newtuple);
        heap_freetuple(newtuple);
        attnum += 1;
    }

    table_close(attrelation, NoLock as LOCKMODE);
}

/*
 * Verify that the attribute versions are monotonic / non-decreasing.
 *
 * This checks, as much as reasonably possible, the assumptions documented in
 * src/backend/catalog/README.attver.md and warns / errors.
 *
 * This accepts a tuple descriptor + relname instead of a Relation, because we
 * may not yet have built a valid relcache entry when this is called.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckAttributeVersions(
    td: TupleDesc,
    relname: *const c_char,
    elevel: c_int,
) -> bool {
    pg_func!(CheckAttributeVersions);
    let mut prevAttVersion: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;

    let mut attnum: c_int = 1;
    while attnum <= (*td).natts {
        let attVersion: XLogRecPtr = TupleDescGetAttrVersion(td, attnum as AttrNumber);

        if attVersion >= prevAttVersion {
            prevAttVersion = attVersion;
            attnum += 1;
            continue;
        }

        ereport!(
            elevel,
            errmsg!(
                "attribute versions of relation \"%s\" are non-monotonic",
                relname
            ),
            errdetail!(
                "Version %X/%X of attribute \"%s\" at position %d is lower than version %X/%X of attribute \"%s\" at position %d.",
                /* LSN_FORMAT_ARGS(attVersion) */
                (attVersion >> 32) as uint32,
                attVersion as uint32,
                NameStr(&raw const (*TupleDescAttr(td, attnum - 1)).attname),
                attnum,
                /* LSN_FORMAT_ARGS(prevAttVersion) */
                (prevAttVersion >> 32) as uint32,
                prevAttVersion as uint32,
                NameStr(&raw const (*TupleDescAttr(td, attnum - 2)).attname),
                attnum - 1
            )
        );
        return false;
    }

    /* the descriptor's version is the last attribute's, see callers */
    Assert!(
        (*td).natts == 0
            || TupleDescGetVersion(td) == TupleDescGetAttrVersion(td, (*td).natts as AttrNumber)
    );

    true
}

/* --------------------------------
 *		InsertPgClassTuple
 *
 *		Construct and insert a new tuple in pg_class.
 *
 * Caller has already opened and locked pg_class.
 * Tuple data is taken from new_rel_desc->rd_rel, except for the
 * variable-width fields which are not present in a cached reldesc.
 * relacl and reloptions are passed in Datum form (to avoid having
 * to reference the data types in heap.h).  Pass (Datum) 0 to set them
 * to NULL.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InsertPgClassTuple(
    pg_class_desc: Relation,
    new_rel_desc: Relation,
    new_rel_oid: Oid,
    relacl: Datum,
    reloptions: Datum,
) {
    let rd_rel: Form_pg_class = (*new_rel_desc).rd_rel;
    /* uninitialized in the C, and memset below */
    let mut values: [Datum; Natts_pg_class as usize] = [0; Natts_pg_class as usize];
    let mut nulls: [bool; Natts_pg_class as usize] = [false; Natts_pg_class as usize];
    let tup: HeapTuple;

    /*
     * Sanity-check RELKIND_HAS_ROWTYPE, quite likely to detect any
     * mismatches.
     */
    Assert!(RELKIND_HAS_ROWTYPE((*rd_rel).relkind) == ((*rd_rel).reltype != InvalidOid));

    /* This is a tad tedious, but way cleaner than what we used to do... */
    memset(
        values.as_mut_ptr().cast::<c_void>(),
        0,
        size_of_val(&values),
    );
    memset(
        nulls.as_mut_ptr().cast::<c_void>(),
        false as c_int,
        size_of_val(&nulls),
    );

    values[(Anum_pg_class_oid - 1) as usize] = ObjectIdGetDatum(new_rel_oid);
    values[(Anum_pg_class_relname - 1) as usize] = NameGetDatum(&raw const (*rd_rel).relname);
    values[(Anum_pg_class_relnamespace - 1) as usize] = ObjectIdGetDatum((*rd_rel).relnamespace);
    values[(Anum_pg_class_reltype - 1) as usize] = ObjectIdGetDatum((*rd_rel).reltype);
    values[(Anum_pg_class_reloftype - 1) as usize] = ObjectIdGetDatum((*rd_rel).reloftype);
    values[(Anum_pg_class_relowner - 1) as usize] = ObjectIdGetDatum((*rd_rel).relowner);
    values[(Anum_pg_class_relam - 1) as usize] = ObjectIdGetDatum((*rd_rel).relam);
    values[(Anum_pg_class_relfilenode - 1) as usize] = ObjectIdGetDatum((*rd_rel).relfilenode);
    values[(Anum_pg_class_reltablespace - 1) as usize] = ObjectIdGetDatum((*rd_rel).reltablespace);
    values[(Anum_pg_class_relpages - 1) as usize] = Int32GetDatum((*rd_rel).relpages);
    values[(Anum_pg_class_reltuples - 1) as usize] = Float4GetDatum((*rd_rel).reltuples);
    values[(Anum_pg_class_relallvisible - 1) as usize] = Int32GetDatum((*rd_rel).relallvisible);
    values[(Anum_pg_class_relallfrozen - 1) as usize] = Int32GetDatum((*rd_rel).relallfrozen);
    values[(Anum_pg_class_reltoastrelid - 1) as usize] = ObjectIdGetDatum((*rd_rel).reltoastrelid);
    values[(Anum_pg_class_relhasindex - 1) as usize] = BoolGetDatum((*rd_rel).relhasindex);
    values[(Anum_pg_class_relisshared - 1) as usize] = BoolGetDatum((*rd_rel).relisshared);
    values[(Anum_pg_class_relpersistence - 1) as usize] = CharGetDatum((*rd_rel).relpersistence);
    values[(Anum_pg_class_relkind - 1) as usize] = CharGetDatum((*rd_rel).relkind);
    values[(Anum_pg_class_relnatts - 1) as usize] = Int16GetDatum((*rd_rel).relnatts);
    values[(Anum_pg_class_relchecks - 1) as usize] = Int16GetDatum((*rd_rel).relchecks);
    values[(Anum_pg_class_relhasrules - 1) as usize] = BoolGetDatum((*rd_rel).relhasrules);
    values[(Anum_pg_class_relhastriggers - 1) as usize] = BoolGetDatum((*rd_rel).relhastriggers);
    values[(Anum_pg_class_relrowsecurity - 1) as usize] = BoolGetDatum((*rd_rel).relrowsecurity);
    values[(Anum_pg_class_relforcerowsecurity - 1) as usize] =
        BoolGetDatum((*rd_rel).relforcerowsecurity);
    values[(Anum_pg_class_relhassubclass - 1) as usize] = BoolGetDatum((*rd_rel).relhassubclass);
    values[(Anum_pg_class_relispopulated - 1) as usize] = BoolGetDatum((*rd_rel).relispopulated);
    values[(Anum_pg_class_relreplident - 1) as usize] = CharGetDatum((*rd_rel).relreplident);
    values[(Anum_pg_class_relispartition - 1) as usize] = BoolGetDatum((*rd_rel).relispartition);
    values[(Anum_pg_class_relrewrite - 1) as usize] = ObjectIdGetDatum((*rd_rel).relrewrite);
    values[(Anum_pg_class_relfrozenxid - 1) as usize] =
        TransactionIdGetDatum((*rd_rel).relfrozenxid);
    values[(Anum_pg_class_relminmxid - 1) as usize] = MultiXactIdGetDatum((*rd_rel).relminmxid);
    if relacl != 0 as Datum {
        values[(Anum_pg_class_relacl - 1) as usize] = relacl;
    } else {
        nulls[(Anum_pg_class_relacl - 1) as usize] = true;
    }
    if reloptions != 0 as Datum {
        values[(Anum_pg_class_reloptions - 1) as usize] = reloptions;
    } else {
        nulls[(Anum_pg_class_reloptions - 1) as usize] = true;
    }

    /* relpartbound is set by updating this tuple, if necessary */
    nulls[(Anum_pg_class_relpartbound - 1) as usize] = true;

    tup = heap_form_tuple(
        RelationGetDescr(pg_class_desc),
        values.as_mut_ptr(),
        nulls.as_mut_ptr(),
    );

    /* finally insert the new tuple, update the indexes, and clean up */
    CatalogTupleInsert(pg_class_desc, tup);

    heap_freetuple(tup);
}

/* --------------------------------
 *		AddNewRelationTuple
 *
 *		this registers the new relation in the catalogs by
 *		adding a tuple to pg_class.
 * --------------------------------
 */
#[allow(clippy::too_many_arguments)]
unsafe fn AddNewRelationTuple(
    pg_class_desc: Relation,
    new_rel_desc: Relation,
    new_rel_oid: Oid,
    new_type_oid: Oid,
    reloftype: Oid,
    relowner: Oid,
    relkind: c_char,
    relfrozenxid: TransactionId,
    relminmxid: TransactionId,
    relacl: Datum,
    reloptions: Datum,
) {
    let new_rel_reltup: Form_pg_class;

    /*
     * first we update some of the information in our uncataloged relation's
     * relation descriptor.
     */
    new_rel_reltup = (*new_rel_desc).rd_rel;

    /* The relation is empty */
    (*new_rel_reltup).relpages = 0;
    (*new_rel_reltup).reltuples = -1 as float4;
    (*new_rel_reltup).relallvisible = 0;
    (*new_rel_reltup).relallfrozen = 0;

    /* Sequences always have a known size */
    if relkind == RELKIND_SEQUENCE as c_char {
        (*new_rel_reltup).relpages = 1;
        (*new_rel_reltup).reltuples = 1 as float4;
    }

    (*new_rel_reltup).relfrozenxid = relfrozenxid;
    (*new_rel_reltup).relminmxid = relminmxid;
    (*new_rel_reltup).relowner = relowner;
    (*new_rel_reltup).reltype = new_type_oid;
    (*new_rel_reltup).reloftype = reloftype;

    /* relispartition is always set by updating this tuple later */
    (*new_rel_reltup).relispartition = false;

    /* fill rd_att's type ID with something sane even if reltype is zero */
    (*(*new_rel_desc).rd_att).tdtypeid = if new_type_oid != 0 {
        new_type_oid
    } else {
        RECORDOID as Oid
    };
    (*(*new_rel_desc).rd_att).tdtypmod = -1;

    /* Now build and insert the tuple */
    InsertPgClassTuple(pg_class_desc, new_rel_desc, new_rel_oid, relacl, reloptions);
}

/* --------------------------------
 *		AddNewRelationType -
 *
 *		define a composite type corresponding to the new relation
 * --------------------------------
 */
unsafe fn AddNewRelationType(
    typeName: *const c_char,
    typeNamespace: Oid,
    new_rel_oid: Oid,
    new_rel_kind: c_char,
    ownerid: Oid,
    new_row_type: Oid,
    new_array_type: Oid,
) -> ObjectAddress {
    TypeCreate(
        new_row_type,                    /* optional predetermined OID */
        typeName,                        /* type name */
        typeNamespace,                   /* type namespace */
        new_rel_oid,                     /* relation oid */
        new_rel_kind,                    /* relation kind */
        ownerid,                         /* owner's ID */
        -1,                              /* internal size (varlena) */
        TYPTYPE_COMPOSITE as c_char,     /* type-type (composite) */
        TYPCATEGORY_COMPOSITE as c_char, /* type-category (ditto) */
        false,                           /* composite types are never preferred */
        DEFAULT_TYPDELIM as c_char,      /* default array delimiter */
        F_RECORD_IN as Oid,              /* input procedure */
        F_RECORD_OUT as Oid,             /* output procedure */
        F_RECORD_RECV as Oid,            /* receive procedure */
        F_RECORD_SEND as Oid,            /* send procedure */
        InvalidOid,                      /* typmodin procedure - none */
        InvalidOid,                      /* typmodout procedure - none */
        InvalidOid,                      /* analyze procedure - default */
        InvalidOid,                      /* subscript procedure - none */
        InvalidOid,                      /* array element type - irrelevant */
        false,                           /* this is not an array type */
        new_array_type,                  /* array type if any */
        InvalidOid,                      /* domain base type - irrelevant */
        null(),                          /* default value - none */
        null_mut(),                      /* default binary representation */
        false,                           /* passed by reference */
        TYPALIGN_DOUBLE as c_char,       /* alignment - must be the largest! */
        TYPSTORAGE_EXTENDED as c_char,   /* fully TOASTable */
        -1,                              /* typmod */
        0,                               /* array dimensions for typBaseType */
        false,                           /* Type NOT NULL */
        InvalidOid,                      /* rowtypes never have a collation */
    )
}

/* --------------------------------
 *		heap_create_with_catalog
 *
 *		creates a new cataloged relation.  see comments above.
 *
 * Arguments:
 *	relname: name to give to new rel
 *	relnamespace: OID of namespace it goes in
 *	reltablespace: OID of tablespace it goes in
 *	relid: OID to assign to new rel, or InvalidOid to select a new OID
 *	reltypeid: OID to assign to rel's rowtype, or InvalidOid to select one
 *	reloftypeid: if a typed table, OID of underlying type; else InvalidOid
 *	ownerid: OID of new rel's owner
 *	accessmtd: OID of new rel's access method
 *	tupdesc: tuple descriptor (source of column definitions)
 *	cooked_constraints: list of precooked check constraints and defaults
 *	relkind: relkind for new rel
 *	relpersistence: rel's persistence status (permanent, temp, or unlogged)
 *	shared_relation: true if it's to be a shared relation
 *	mapped_relation: true if the relation will use the relfilenumber map
 *	oncommit: ON COMMIT marking (only relevant if it's a temp table)
 *	reloptions: reloptions in Datum form, or (Datum) 0 if none
 *	use_user_acl: true if should look for user-defined default permissions;
 *		if false, relacl is always set NULL
 *	allow_system_table_mods: true to allow creation in system namespaces
 *	is_internal: is this a system-generated catalog?
 *	relrewrite: link to original relation during a table rewrite
 *
 * Output parameters:
 *	typaddress: if not null, gets the object address of the new pg_type entry
 *	(this must be null if the relkind is one that doesn't get a pg_type entry)
 *
 * Returns the OID of the new relation
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_create_with_catalog(
    relname: *const c_char,
    relnamespace: Oid,
    reltablespace: Oid,
    mut relid: Oid,
    reltypeid: Oid,
    reloftypeid: Oid,
    ownerid: Oid,
    accessmtd: Oid,
    tupdesc: TupleDesc,
    cooked_constraints: *mut List,
    relkind: c_char,
    relpersistence: c_char,
    shared_relation: bool,
    mapped_relation: bool,
    oncommit: OnCommitAction,
    reloptions: Datum,
    use_user_acl: bool,
    allow_system_table_mods: bool,
    is_internal: bool,
    relrewrite: Oid,
    typaddress: *mut ObjectAddress,
) -> Oid {
    pg_func!(heap_create_with_catalog);
    let pg_class_desc: Relation;
    let new_rel_desc: Relation;
    let relacl: *mut Acl;
    let existing_relid: Oid;
    let old_type_oid: Oid;
    let new_type_oid: Oid;
    let mut attversion: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;

    /* By default set to InvalidOid unless overridden by binary-upgrade */
    let mut relfilenumber: RelFileNumber = InvalidRelFileNumber;
    let mut relfrozenxid: TransactionId = 0; /* set by heap_create() */
    let mut relminmxid: MultiXactId = 0; /* set by heap_create() */

    pg_class_desc = table_open(RelationRelationId as Oid, RowExclusiveLock as LOCKMODE);

    /*
     * sanity checks
     */
    Assert!(IsNormalProcessingMode() || IsBootstrapProcessingMode());

    /*
     * Validate proposed tupdesc for the desired relkind.  If
     * allow_system_table_mods is on, allow ANYARRAY to be used; this is a
     * hack to allow creating pg_statistic and cloning it during VACUUM FULL.
     */
    CheckAttributeNamesTypes(
        tupdesc,
        relkind,
        if allow_system_table_mods {
            CHKATYPE_ANYARRAY as c_int
        } else {
            0
        },
    );

    /*
     * This would fail later on anyway, if the relation already exists.  But
     * by catching it here we can emit a nicer error message.
     */
    existing_relid = get_relname_relid(relname, relnamespace);
    if existing_relid != InvalidOid {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_TABLE),
            errmsg!("relation \"%s\" already exists", relname)
        );
    }

    /*
     * Since we are going to create a rowtype as well, also check for
     * collision with an existing type name.  If there is one and it's an
     * autogenerated array, we can rename it out of the way; otherwise we can
     * at least give a good error message.
     */
    old_type_oid = GetSysCacheOid2(
        TYPENAMENSP as SysCacheIdentifier,
        Anum_pg_type_oid as AttrNumber,
        CStringGetDatum(relname),
        ObjectIdGetDatum(relnamespace),
    );
    if OidIsValid(old_type_oid) {
        if !moveArrayTypeName(old_type_oid, relname, relnamespace) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!("type \"%s\" already exists", relname),
                errhint!(
                    "A relation has an associated type of the same name, so you must use a name that doesn't conflict with any existing type."
                )
            );
        }
    }

    /*
     * Shared relations must be in pg_global (last-ditch check)
     */
    if shared_relation && reltablespace != GLOBALTABLESPACE_OID as Oid {
        elog!(
            ERROR,
            "shared relations must be placed in pg_global tablespace"
        );
    }

    /*
     * Allocate an OID for the relation, unless we were told what to use.
     *
     * The OID will be the relfilenumber as well, so make sure it doesn't
     * collide with either pg_class OIDs or existing physical files.
     */
    if !OidIsValid(relid) {
        /* Use binary-upgrade override for pg_class.oid and relfilenumber */
        if IsBinaryUpgrade {
            /*
             * Indexes are not supported here; they use
             * binary_upgrade_next_index_pg_class_oid.
             */
            Assert!(relkind != RELKIND_INDEX as c_char);
            Assert!(relkind != RELKIND_PARTITIONED_INDEX as c_char);

            if relkind == RELKIND_TOASTVALUE as c_char {
                /* There might be no TOAST table, so we have to test for it. */
                if OidIsValid(binary_upgrade_next_toast_pg_class_oid) {
                    relid = binary_upgrade_next_toast_pg_class_oid;
                    binary_upgrade_next_toast_pg_class_oid = InvalidOid;

                    if !RelFileNumberIsValid(binary_upgrade_next_toast_pg_class_relfilenumber) {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                            errmsg!(
                                "toast relfilenumber value not set when in binary upgrade mode"
                            )
                        );
                    }

                    relfilenumber = binary_upgrade_next_toast_pg_class_relfilenumber;
                    binary_upgrade_next_toast_pg_class_relfilenumber = InvalidRelFileNumber;
                }
            } else {
                if !OidIsValid(binary_upgrade_next_heap_pg_class_oid) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                        errmsg!("pg_class heap OID value not set when in binary upgrade mode")
                    );
                }

                relid = binary_upgrade_next_heap_pg_class_oid;
                binary_upgrade_next_heap_pg_class_oid = InvalidOid;

                if RELKIND_HAS_STORAGE(relkind) {
                    if !RelFileNumberIsValid(binary_upgrade_next_heap_pg_class_relfilenumber) {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                            errmsg!("relfilenumber value not set when in binary upgrade mode")
                        );
                    }

                    relfilenumber = binary_upgrade_next_heap_pg_class_relfilenumber;
                    binary_upgrade_next_heap_pg_class_relfilenumber = InvalidRelFileNumber;
                }
            }
        }

        if !OidIsValid(relid) {
            relid = GetNewRelFileNumber(reltablespace, pg_class_desc, relpersistence);
        }
    }

    /*
     * Other sessions' catalog scans can't find this until we commit.  Hence,
     * it doesn't hurt to hold AccessExclusiveLock.  Do it here so callers
     * can't accidentally vary in their lock mode or acquisition timing.
     */
    LockRelationOid(relid, AccessExclusiveLock as LOCKMODE);

    /*
     * Determine the relation's initial permissions.
     */
    if use_user_acl {
        match relkind as u8 {
            RELKIND_RELATION
            | RELKIND_VIEW
            | RELKIND_MATVIEW
            | RELKIND_FOREIGN_TABLE
            | RELKIND_PARTITIONED_TABLE => {
                relacl = get_user_default_acl(OBJECT_TABLE, ownerid, relnamespace);
            }
            RELKIND_SEQUENCE => {
                relacl = get_user_default_acl(OBJECT_SEQUENCE, ownerid, relnamespace);
            }
            _ => {
                relacl = null_mut();
            }
        }
    } else {
        relacl = null_mut();
    }

    /*
     * Create the relcache entry (mostly dummy at this point) and the physical
     * disk file.  (If we fail further down, it's the smgr's responsibility to
     * remove the disk file again.)
     *
     * NB: Note that passing create_storage = true is correct even for binary
     * upgrade.  The storage we create here will be replaced later, but we
     * need to have something on disk in the meanwhile.
     */
    new_rel_desc = heap_create(
        relname,
        relnamespace,
        reltablespace,
        relid,
        relfilenumber,
        accessmtd,
        tupdesc,
        relkind,
        relpersistence,
        shared_relation,
        mapped_relation,
        allow_system_table_mods,
        &raw mut relfrozenxid,
        &raw mut relminmxid,
        true,
    );

    Assert!(relid == RelationGetRelid(new_rel_desc));

    (*(*new_rel_desc).rd_rel).relrewrite = relrewrite;

    /*
     * Decide whether to create a pg_type entry for the relation's rowtype.
     * These types are made except where the use of a relation as such is an
     * implementation detail: toast tables, sequences and indexes.
     */
    if !(relkind == RELKIND_SEQUENCE as c_char
        || relkind == RELKIND_TOASTVALUE as c_char
        || relkind == RELKIND_INDEX as c_char
        || relkind == RELKIND_PARTITIONED_INDEX as c_char)
    {
        let new_array_oid: Oid;
        let new_type_addr: ObjectAddress;
        let relarrayname: *mut c_char;

        /*
         * We'll make an array over the composite type, too.  For largely
         * historical reasons, the array type's OID is assigned first.
         */
        new_array_oid = AssignTypeArrayOid();

        /*
         * Make the pg_type entry for the composite type.  The OID of the
         * composite type can be preselected by the caller, but if reltypeid
         * is InvalidOid, we'll generate a new OID for it.
         *
         * NOTE: we could get a unique-index failure here, in case someone
         * else is creating the same type name in parallel but hadn't
         * committed yet when we checked for a duplicate name above.
         */
        new_type_addr = AddNewRelationType(
            relname,
            relnamespace,
            relid,
            relkind,
            ownerid,
            reltypeid,
            new_array_oid,
        );
        new_type_oid = new_type_addr.objectId;
        if !typaddress.is_null() {
            *typaddress = new_type_addr;
        }

        /* Now create the array type. */
        relarrayname = makeArrayTypeName(relname, relnamespace);

        TypeCreate(
            new_array_oid,                    /* force the type's OID to this */
            relarrayname,                     /* Array type name */
            relnamespace,                     /* Same namespace as parent */
            InvalidOid,                       /* Not composite, no relationOid */
            0,                                /* relkind, also N/A here */
            ownerid,                          /* owner's ID */
            -1,                               /* Internal size (varlena) */
            TYPTYPE_BASE as c_char,           /* Not composite - typelem is */
            TYPCATEGORY_ARRAY as c_char,      /* type-category (array) */
            false,                            /* array types are never preferred */
            DEFAULT_TYPDELIM as c_char,       /* default array delimiter */
            F_ARRAY_IN as Oid,                /* array input proc */
            F_ARRAY_OUT as Oid,               /* array output proc */
            F_ARRAY_RECV as Oid,              /* array recv (bin) proc */
            F_ARRAY_SEND as Oid,              /* array send (bin) proc */
            InvalidOid,                       /* typmodin procedure - none */
            InvalidOid,                       /* typmodout procedure - none */
            F_ARRAY_TYPANALYZE as Oid,        /* array analyze procedure */
            F_ARRAY_SUBSCRIPT_HANDLER as Oid, /* array subscript procedure */
            new_type_oid,                     /* array element type - the rowtype */
            true,                             /* yes, this is an array type */
            InvalidOid,                       /* this has no array type */
            InvalidOid,                       /* domain base type - irrelevant */
            null(),                           /* default value - none */
            null_mut(),                       /* default binary representation */
            false,                            /* passed by reference */
            TYPALIGN_DOUBLE as c_char,        /* alignment - must be the largest! */
            TYPSTORAGE_EXTENDED as c_char,    /* fully TOASTable */
            -1,                               /* typmod */
            0,                                /* array dimensions for typBaseType */
            false,                            /* Type NOT NULL */
            InvalidOid,                       /* rowtypes never have a collation */
        );

        pfree(relarrayname.cast::<c_void>());
    } else {
        /* Caller should not be expecting a type to be created. */
        Assert!(reltypeid == InvalidOid);
        Assert!(typaddress.is_null());

        new_type_oid = InvalidOid;
    }

    /*
     * now create an entry in pg_class for the relation.
     *
     * NOTE: we could get a unique-index failure here, in case someone else is
     * creating the same relation name in parallel but hadn't committed yet
     * when we checked for a duplicate name above.
     */
    AddNewRelationTuple(
        pg_class_desc,
        new_rel_desc,
        relid,
        new_type_oid,
        reloftypeid,
        ownerid,
        relkind,
        relfrozenxid,
        relminmxid,
        PointerGetDatum(relacl),
        reloptions,
    );

    /*
     * If the relation has versioned attributes, determine that version.
     * During binary upgrade the versions have to come from the old cluster,
     * so pg_dump supplies them per attribute ahead of the CREATE; stamp them
     * into the descriptor instead.
     */
    if HasVersionedAttributes(new_rel_desc) {
        if IsBinaryUpgrade {
            SetBinaryUpgradeAttributeVersions((*new_rel_desc).rd_att, relname);
        } else {
            attversion = GetNextAttributeVersion();
        }
    }

    /*
     * now add tuples to pg_attribute for the attributes in our new relation.
     */
    AddNewAttributeTuples(relid, (*new_rel_desc).rd_att, relkind, attversion);

    /*
     * Make a dependency link to force the relation to be deleted if its
     * namespace is.  Also make a dependency link to its owner, as well as
     * dependencies for any roles mentioned in the default ACL.
     *
     * For composite types, these dependencies are tracked for the pg_type
     * entry, so we needn't record them here.  Likewise, TOAST tables don't
     * need a namespace dependency (they live in a pinned namespace) nor an
     * owner dependency (they depend indirectly through the parent table), nor
     * should they have any ACL entries.  The same applies for extension
     * dependencies.
     *
     * Also, skip this in bootstrap mode, since we don't make dependencies
     * while bootstrapping.
     */
    if relkind != RELKIND_COMPOSITE_TYPE as c_char
        && relkind != RELKIND_TOASTVALUE as c_char
        && !IsBootstrapProcessingMode()
    {
        let mut myself = MaybeUninit::<ObjectAddress>::uninit();
        let mut referenced = MaybeUninit::<ObjectAddress>::uninit();
        let addrs: *mut ObjectAddresses;

        ObjectAddressSet(myself.as_mut_ptr(), RelationRelationId as Oid, relid);

        recordDependencyOnOwner(RelationRelationId as Oid, relid, ownerid);

        recordDependencyOnNewAcl(RelationRelationId as Oid, relid, 0, ownerid, relacl);

        recordDependencyOnCurrentExtension(myself.as_ptr(), false);

        addrs = new_object_addresses();

        ObjectAddressSet(
            referenced.as_mut_ptr(),
            NamespaceRelationId as Oid,
            relnamespace,
        );
        add_exact_object_address(referenced.as_ptr(), addrs);

        if reloftypeid != 0 {
            ObjectAddressSet(referenced.as_mut_ptr(), TypeRelationId as Oid, reloftypeid);
            add_exact_object_address(referenced.as_ptr(), addrs);
        }

        /*
         * Make a dependency link to force the relation to be deleted if its
         * access method is.
         *
         * No need to add an explicit dependency for the toast table, as the
         * main table depends on it.  Partitioned tables may not have an
         * access method set.
         */
        if (RELKIND_HAS_TABLE_AM(relkind) && relkind != RELKIND_TOASTVALUE as c_char)
            || (relkind == RELKIND_PARTITIONED_TABLE as c_char && OidIsValid(accessmtd))
        {
            ObjectAddressSet(
                referenced.as_mut_ptr(),
                AccessMethodRelationId as Oid,
                accessmtd,
            );
            add_exact_object_address(referenced.as_ptr(), addrs);
        }

        record_object_address_dependencies(myself.as_ptr(), addrs, DEPENDENCY_NORMAL);
        free_object_addresses(addrs);
    }

    /* Post creation hook for new relation */
    InvokeObjectPostCreateHookArg(RelationRelationId as Oid, relid, 0, is_internal);

    /*
     * Store any supplied CHECK constraints and defaults.
     *
     * NB: this may do a CommandCounterIncrement and rebuild the relcache
     * entry, so the relation must be valid and self-consistent at this point.
     * In particular, there are not yet constraints and defaults anywhere.
     */
    StoreConstraints(new_rel_desc, cooked_constraints, is_internal);

    /*
     * If there's a special on-commit action, remember it
     */
    if oncommit != ONCOMMIT_NOOP {
        register_on_commit_action(relid, oncommit);
    }

    /*
     * ok, the relation has been cataloged, so close our relations and return
     * the OID of the newly created relation.
     */
    table_close(new_rel_desc, NoLock as LOCKMODE); /* do not unlock till end of xact */
    table_close(pg_class_desc, RowExclusiveLock as LOCKMODE);

    relid
}

/*
 *		RelationRemoveInheritance
 *
 * Formerly, this routine checked for child relations and aborted the
 * deletion if any were found.  Now we rely on the dependency mechanism
 * to check for or delete child relations.  By the time we get here,
 * there are no children and we need only remove any pg_inherits rows
 * linking this relation to its parent(s).
 */
unsafe fn RelationRemoveInheritance(relid: Oid) {
    let catalogRelation: Relation;
    let scan: SysScanDesc;
    let mut key = MaybeUninit::<ScanKeyData>::uninit();
    let mut tuple: HeapTuple;

    catalogRelation = table_open(InheritsRelationId as Oid, RowExclusiveLock as LOCKMODE);

    ScanKeyInit(
        key.as_mut_ptr(),
        Anum_pg_inherits_inhrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(relid),
    );

    scan = systable_beginscan(
        catalogRelation,
        InheritsRelidSeqnoIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr(),
    );

    while HeapTupleIsValid({
        tuple = systable_getnext(scan);
        tuple
    }) {
        CatalogTupleDelete(catalogRelation, &raw const (*tuple).t_self);
    }

    systable_endscan(scan);
    table_close(catalogRelation, RowExclusiveLock as LOCKMODE);
}

/*
 *		DeleteRelationTuple
 *
 * Remove pg_class row for the given relid.
 *
 * Note: this is shared by relation deletion and index deletion.  It's
 * not intended for use anyplace else.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DeleteRelationTuple(relid: Oid) {
    pg_func!(DeleteRelationTuple);
    let pg_class_desc: Relation;
    let tup: HeapTuple;

    /* Grab an appropriate lock on the pg_class relation */
    pg_class_desc = table_open(RelationRelationId as Oid, RowExclusiveLock as LOCKMODE);

    tup = SearchSysCache1(RELOID as SysCacheIdentifier, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for relation %u", relid);
    }

    /* delete the relation tuple from pg_class, and finish up */
    CatalogTupleDelete(pg_class_desc, &raw const (*tup).t_self);

    ReleaseSysCache(tup);

    table_close(pg_class_desc, RowExclusiveLock as LOCKMODE);
}

/*
 *		DeleteAttributeTuples
 *
 * Remove pg_attribute rows for the given relid.
 *
 * Note: this is shared by relation deletion and index deletion.  It's
 * not intended for use anyplace else.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DeleteAttributeTuples(relid: Oid) {
    let attrel: Relation;
    let scan: SysScanDesc;
    let mut key = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let mut atttup: HeapTuple;

    /* Grab an appropriate lock on the pg_attribute relation */
    attrel = table_open(AttributeRelationId as Oid, RowExclusiveLock as LOCKMODE);

    /* Use the index to scan only attributes of the target relation */
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_attribute_attrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(relid),
    );

    scan = systable_beginscan(
        attrel,
        AttributeRelidNumIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    /* Delete all the matching tuples */
    while {
        atttup = systable_getnext(scan);
        !atttup.is_null()
    } {
        CatalogTupleDelete(attrel, &raw const (*atttup).t_self);
    }

    /* Clean up after the scan */
    systable_endscan(scan);
    table_close(attrel, RowExclusiveLock as LOCKMODE);
}

/*
 *		DeleteSystemAttributeTuples
 *
 * Remove pg_attribute rows for system columns of the given relid.
 *
 * Note: this is only used when converting a table to a view.  Views don't
 * have system columns, so we should remove them from pg_attribute.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DeleteSystemAttributeTuples(relid: Oid) {
    let attrel: Relation;
    let scan: SysScanDesc;
    let mut key = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let mut atttup: HeapTuple;

    /* Grab an appropriate lock on the pg_attribute relation */
    attrel = table_open(AttributeRelationId as Oid, RowExclusiveLock as LOCKMODE);

    /* Use the index to scan only system attributes of the target relation */
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_attribute_attrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(relid),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().add(1),
        Anum_pg_attribute_attnum as AttrNumber,
        BTLessEqualStrategyNumber as StrategyNumber,
        F_INT2LE as RegProcedure,
        Int16GetDatum(0),
    );

    scan = systable_beginscan(
        attrel,
        AttributeRelidNumIndexId as Oid,
        true,
        null_mut(),
        2,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    /* Delete all the matching tuples */
    while {
        atttup = systable_getnext(scan);
        !atttup.is_null()
    } {
        CatalogTupleDelete(attrel, &raw const (*atttup).t_self);
    }

    /* Clean up after the scan */
    systable_endscan(scan);
    table_close(attrel, RowExclusiveLock as LOCKMODE);
}

/*
 *		RemoveAttributeById
 *
 * This is the guts of ALTER TABLE DROP COLUMN: actually mark the attribute
 * deleted in pg_attribute.  We also remove pg_statistic entries for it.
 * (Everything else needed, such as getting rid of any pg_attrdef entry,
 * is handled by dependency.c.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemoveAttributeById(relid: Oid, attnum: AttrNumber) {
    pg_func!(RemoveAttributeById);
    let rel: Relation;
    let attr_rel: Relation;
    let mut tuple: HeapTuple;
    let attStruct: Form_pg_attribute;
    let mut newattname: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];
    let mut valuesAtt: [Datum; Natts_pg_attribute as usize] = [0; Natts_pg_attribute as usize];
    let mut nullsAtt: [bool; Natts_pg_attribute as usize] = [false; Natts_pg_attribute as usize];
    let mut replacesAtt: [bool; Natts_pg_attribute as usize] = [false; Natts_pg_attribute as usize];

    /*
     * Grab an exclusive lock on the target table, which we will NOT release
     * until end of transaction.  (In the simple case where we are directly
     * dropping this column, ATExecDropColumn already did this ... but when
     * cascading from a drop of some other object, we may not have any lock.)
     */
    rel = relation_open(relid, AccessExclusiveLock as LOCKMODE);

    attr_rel = table_open(AttributeRelationId as Oid, RowExclusiveLock as LOCKMODE);

    tuple = SearchSysCacheCopy2(
        ATTNUM as SysCacheIdentifier,
        ObjectIdGetDatum(relid),
        Int16GetDatum(attnum),
    );
    if !HeapTupleIsValid(tuple) {
        /* shouldn't happen */
        elog!(
            ERROR,
            "cache lookup failed for attribute %d of relation %u",
            attnum as c_int,
            relid
        );
    }
    attStruct = GETSTRUCT(tuple) as Form_pg_attribute;

    /* Mark the attribute as dropped */
    (*attStruct).attisdropped = true;

    /*
     * Set the type OID to invalid.  A dropped attribute's type link cannot be
     * relied on (once the attribute is dropped, the type might be too).
     * Fortunately we do not need the type row --- the only really essential
     * information is the type's typlen and typalign, which are preserved in
     * the attribute's attlen and attalign.  We set atttypid to zero here as a
     * means of catching code that incorrectly expects it to be valid.
     */
    (*attStruct).atttypid = InvalidOid;

    /* Remove any not-null constraint the column may have */
    (*attStruct).attnotnull = false;

    /* Unset this so no one tries to look up the generation expression */
    (*attStruct).attgenerated = b'\0' as c_char;

    /*
     * Change the column name to something that isn't likely to conflict
     */
    snprintf!(
        newattname.as_mut_ptr(),
        size_of_val(&newattname),
        "........pg.dropped.%d........",
        attnum as c_int
    );
    namestrcpy(&raw mut (*attStruct).attname, newattname.as_ptr());

    /* Clear the missing value */
    (*attStruct).atthasmissing = false;
    nullsAtt[(Anum_pg_attribute_attmissingval - 1) as usize] = true;
    replacesAtt[(Anum_pg_attribute_attmissingval - 1) as usize] = true;

    /*
     * Clear the other nullable fields.  This saves some space in pg_attribute
     * and removes no longer useful information.
     */
    nullsAtt[(Anum_pg_attribute_attstattarget - 1) as usize] = true;
    replacesAtt[(Anum_pg_attribute_attstattarget - 1) as usize] = true;
    nullsAtt[(Anum_pg_attribute_attacl - 1) as usize] = true;
    replacesAtt[(Anum_pg_attribute_attacl - 1) as usize] = true;

    /*
     * Clear attoptions, but leave the per-attribute version in place: a
     * dropped column still occupies its slot (attlen/attalign are kept) and
     * still participates in the deform-time version check, so losing its
     * version would spuriously invalidate older datum tuples that contain the
     * column.
     */
    {
        let mut optisnull: bool = false;
        let optdatum: Datum;
        let version: XLogRecPtr;

        optdatum = SysCacheGetAttr(
            ATTNUM as SysCacheIdentifier,
            tuple,
            Anum_pg_attribute_attoptions as AttrNumber,
            &raw mut optisnull,
        );
        version = attoptions_get_version(optdatum, optisnull);

        if XLogRecPtrIsInvalid(version) {
            nullsAtt[(Anum_pg_attribute_attoptions - 1) as usize] = true;
        } else {
            valuesAtt[(Anum_pg_attribute_attoptions - 1) as usize] =
                attoptions_set_version(0 as Datum, true, version);
        }
        replacesAtt[(Anum_pg_attribute_attoptions - 1) as usize] = true;
    }

    nullsAtt[(Anum_pg_attribute_attfdwoptions - 1) as usize] = true;
    replacesAtt[(Anum_pg_attribute_attfdwoptions - 1) as usize] = true;

    tuple = heap_modify_tuple(
        tuple,
        RelationGetDescr(attr_rel),
        valuesAtt.as_mut_ptr(),
        nullsAtt.as_mut_ptr(),
        replacesAtt.as_mut_ptr(),
    );

    CatalogTupleUpdate(attr_rel, &raw const (*tuple).t_self, tuple);

    /*
     * Because updating the pg_attribute row will trigger a relcache flush for
     * the target relation, we need not do anything else to notify other
     * backends of the change.
     */

    table_close(attr_rel, RowExclusiveLock as LOCKMODE);

    RemoveStatistics(relid, attnum);

    relation_close(rel, NoLock as LOCKMODE);
}

/*
 * heap_drop_with_catalog	- removes specified relation from catalogs
 *
 * Note that this routine is not responsible for dropping objects that are
 * linked to the pg_class entry via dependencies (for example, indexes and
 * constraints).  Those are deleted by the dependency-tracing logic in
 * dependency.c before control gets here.  In general, therefore, this routine
 * should never be called directly; go through performDeletion() instead.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_drop_with_catalog(relid: Oid) {
    pg_func!(heap_drop_with_catalog);
    let rel: Relation;
    let tuple: HeapTuple;
    let mut parentOid: Oid = InvalidOid;
    let mut defaultPartOid: Oid = InvalidOid;

    /*
     * To drop a partition safely, we must grab exclusive lock on its parent,
     * because another backend might be about to execute a query on the parent
     * table.  If it relies on previously cached partition descriptor, then it
     * could attempt to access the just-dropped relation as its partition. We
     * must therefore take a table lock strong enough to prevent all queries
     * on the table from proceeding until we commit and send out a
     * shared-cache-inval notice that will make them update their partition
     * descriptors.
     */
    tuple = SearchSysCache1(RELOID as SysCacheIdentifier, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "cache lookup failed for relation %u", relid);
    }
    if (*(GETSTRUCT(tuple) as Form_pg_class)).relispartition {
        /*
         * We have to lock the parent if the partition is being detached,
         * because it's possible that some query still has a partition
         * descriptor that includes this partition.
         */
        parentOid = get_partition_parent(relid, true);
        LockRelationOid(parentOid, AccessExclusiveLock as LOCKMODE);

        /*
         * If this is not the default partition, dropping it will change the
         * default partition's partition constraint, so we must lock it.
         */
        defaultPartOid = get_default_partition_oid(parentOid);
        if OidIsValid(defaultPartOid) && relid != defaultPartOid {
            LockRelationOid(defaultPartOid, AccessExclusiveLock as LOCKMODE);
        }
    }

    ReleaseSysCache(tuple);

    /*
     * Open and lock the relation.
     */
    rel = relation_open(relid, AccessExclusiveLock as LOCKMODE);

    /*
     * There can no longer be anyone *else* touching the relation, but we
     * might still have open queries or cursors, or pending trigger events, in
     * our own session.
     */
    CheckTableNotInUse(rel, c"DROP TABLE".as_ptr());

    /*
     * This effectively deletes all rows in the table, and may be done in a
     * serializable transaction.  In that case we must record a rw-conflict in
     * to this transaction from each transaction holding a predicate lock on
     * the table.
     */
    CheckTableForSerializableConflictIn(rel);

    /*
     * Delete pg_foreign_table tuple first.
     */
    if (*(*rel).rd_rel).relkind == RELKIND_FOREIGN_TABLE as c_char {
        let ftrel: Relation;
        let fttuple: HeapTuple;

        ftrel = table_open(ForeignTableRelationId as Oid, RowExclusiveLock as LOCKMODE);

        fttuple = SearchSysCache1(
            FOREIGNTABLEREL as SysCacheIdentifier,
            ObjectIdGetDatum(relid),
        );
        if !HeapTupleIsValid(fttuple) {
            elog!(ERROR, "cache lookup failed for foreign table %u", relid);
        }

        CatalogTupleDelete(ftrel, &raw const (*fttuple).t_self);

        ReleaseSysCache(fttuple);
        table_close(ftrel, RowExclusiveLock as LOCKMODE);
    }

    /*
     * If a partitioned table, delete the pg_partitioned_table tuple.
     */
    if (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        RemovePartitionKeyByRelId(relid);
    }

    /*
     * If the relation being dropped is the default partition itself,
     * invalidate its entry in pg_partitioned_table.
     */
    if relid == defaultPartOid {
        update_default_partition_oid(parentOid, InvalidOid);
    }

    /*
     * Schedule unlinking of the relation's physical files at commit.
     */
    if RELKIND_HAS_STORAGE((*(*rel).rd_rel).relkind) {
        RelationDropStorage(rel);
    }

    /* ensure that stats are dropped if transaction commits */
    pgstat_drop_relation(rel);

    /*
     * Close relcache entry, but *keep* AccessExclusiveLock on the relation
     * until transaction commit.  This ensures no one else will try to do
     * something with the doomed relation.
     */
    relation_close(rel, NoLock as LOCKMODE);

    /*
     * Remove any associated relation synchronization states.
     */
    RemoveSubscriptionRel(InvalidOid, relid);

    /*
     * Forget any ON COMMIT action for the rel
     */
    remove_on_commit_action(relid);

    /*
     * Flush the relation from the relcache.  We want to do this before
     * starting to remove catalog entries, just to be certain that no relcache
     * entry rebuild will happen partway through.  (That should not really
     * matter, since we don't do CommandCounterIncrement here, but let's be
     * safe.)
     */
    RelationForgetRelation(relid);

    /*
     * remove inheritance information
     */
    RelationRemoveInheritance(relid);

    /*
     * delete statistics
     */
    RemoveStatistics(relid, 0);

    /*
     * delete attribute tuples
     */
    DeleteAttributeTuples(relid);

    /*
     * delete relation tuple
     */
    DeleteRelationTuple(relid);

    if OidIsValid(parentOid) {
        /*
         * If this is not the default partition, the partition constraint of
         * the default partition has changed to include the portion of the key
         * space previously covered by the dropped partition.
         */
        if OidIsValid(defaultPartOid) && relid != defaultPartOid {
            CacheInvalidateRelcacheByRelid(defaultPartOid);
        }

        /*
         * Invalidate the parent's relcache so that the partition is no longer
         * included in its partition descriptor.
         */
        CacheInvalidateRelcacheByRelid(parentOid);
        /* keep the lock */
    }
}

/*
 * RelationClearMissing
 *
 * Set atthasmissing and attmissingval to false/null for all attributes
 * where they are currently set. This can be safely and usefully done if
 * the table is rewritten (e.g. by VACUUM FULL or CLUSTER) where we know there
 * are no rows left with less than a full complement of attributes.
 *
 * The caller must have an AccessExclusive lock on the relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RelationClearMissing(rel: Relation) {
    pg_func!(RelationClearMissing);
    let attr_rel: Relation;
    let relid: Oid = RelationGetRelid(rel);
    let natts: c_int = RelationGetNumberOfAttributes(rel) as c_int;
    let mut attnum: c_int;
    /* uninitialized in the C, and memset below */
    let mut repl_val: [Datum; Natts_pg_attribute as usize] = [0; Natts_pg_attribute as usize];
    let mut repl_null: [bool; Natts_pg_attribute as usize] = [false; Natts_pg_attribute as usize];
    let mut repl_repl: [bool; Natts_pg_attribute as usize] = [false; Natts_pg_attribute as usize];
    let mut attrtuple: Form_pg_attribute;
    let mut tuple: HeapTuple;
    let mut newtuple: HeapTuple;

    memset(
        repl_val.as_mut_ptr().cast::<c_void>(),
        0,
        size_of_val(&repl_val),
    );
    memset(
        repl_null.as_mut_ptr().cast::<c_void>(),
        false as c_int,
        size_of_val(&repl_null),
    );
    memset(
        repl_repl.as_mut_ptr().cast::<c_void>(),
        false as c_int,
        size_of_val(&repl_repl),
    );

    repl_val[(Anum_pg_attribute_atthasmissing - 1) as usize] = BoolGetDatum(false);
    repl_null[(Anum_pg_attribute_attmissingval - 1) as usize] = true;

    repl_repl[(Anum_pg_attribute_atthasmissing - 1) as usize] = true;
    repl_repl[(Anum_pg_attribute_attmissingval - 1) as usize] = true;

    /* Get a lock on pg_attribute */
    attr_rel = table_open(AttributeRelationId as Oid, RowExclusiveLock as LOCKMODE);

    /* process each non-system attribute, including any dropped columns */
    attnum = 1;
    while attnum <= natts {
        tuple = SearchSysCache2(
            ATTNUM as SysCacheIdentifier,
            ObjectIdGetDatum(relid),
            Int16GetDatum(attnum as int16),
        );
        if !HeapTupleIsValid(tuple) {
            /* shouldn't happen */
            elog!(
                ERROR,
                "cache lookup failed for attribute %d of relation %u",
                attnum,
                relid
            );
        }

        attrtuple = GETSTRUCT(tuple) as Form_pg_attribute;

        /* ignore any where atthasmissing is not true */
        if (*attrtuple).atthasmissing {
            newtuple = heap_modify_tuple(
                tuple,
                RelationGetDescr(attr_rel),
                repl_val.as_mut_ptr(),
                repl_null.as_mut_ptr(),
                repl_repl.as_mut_ptr(),
            );

            CatalogTupleUpdate(attr_rel, &raw const (*newtuple).t_self, newtuple);

            heap_freetuple(newtuple);
        }

        ReleaseSysCache(tuple);
        attnum += 1;
    }

    /*
     * Our update of the pg_attribute rows will force a relcache rebuild, so
     * there's nothing else to do here.
     */
    table_close(attr_rel, RowExclusiveLock as LOCKMODE);
}

/*
 * StoreAttrMissingVal
 *
 * Set the missing value of a single attribute.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StoreAttrMissingVal(
    rel: Relation,
    attnum: AttrNumber,
    mut missingval: Datum,
) {
    pg_func!(StoreAttrMissingVal);
    let mut valuesAtt: [Datum; Natts_pg_attribute as usize] = [0; Natts_pg_attribute as usize];
    let mut nullsAtt: [bool; Natts_pg_attribute as usize] = [false; Natts_pg_attribute as usize];
    let mut replacesAtt: [bool; Natts_pg_attribute as usize] = [false; Natts_pg_attribute as usize];
    let attrrel: Relation;
    let attStruct: Form_pg_attribute;
    let atttup: HeapTuple;
    let newtup: HeapTuple;

    /* This is only supported for plain tables */
    Assert!((*(*rel).rd_rel).relkind == RELKIND_RELATION as c_char);

    /* Fetch the pg_attribute row */
    attrrel = table_open(AttributeRelationId as Oid, RowExclusiveLock as LOCKMODE);

    atttup = SearchSysCache2(
        ATTNUM as SysCacheIdentifier,
        ObjectIdGetDatum(RelationGetRelid(rel)),
        Int16GetDatum(attnum),
    );
    if !HeapTupleIsValid(atttup) {
        /* shouldn't happen */
        elog!(
            ERROR,
            "cache lookup failed for attribute %d of relation %u",
            attnum as c_int,
            RelationGetRelid(rel)
        );
    }
    attStruct = GETSTRUCT(atttup) as Form_pg_attribute;

    /* Make a one-element array containing the value */
    missingval = PointerGetDatum(construct_array(
        &raw mut missingval,
        1,
        (*attStruct).atttypid,
        (*attStruct).attlen as c_int,
        (*attStruct).attbyval,
        (*attStruct).attalign,
    ));

    /* Update the pg_attribute row */
    valuesAtt[(Anum_pg_attribute_atthasmissing - 1) as usize] = BoolGetDatum(true);
    replacesAtt[(Anum_pg_attribute_atthasmissing - 1) as usize] = true;

    valuesAtt[(Anum_pg_attribute_attmissingval - 1) as usize] = missingval;
    replacesAtt[(Anum_pg_attribute_attmissingval - 1) as usize] = true;

    newtup = heap_modify_tuple(
        atttup,
        RelationGetDescr(attrrel),
        valuesAtt.as_mut_ptr(),
        nullsAtt.as_mut_ptr(),
        replacesAtt.as_mut_ptr(),
    );
    CatalogTupleUpdate(attrrel, &raw const (*newtup).t_self, newtup);

    /* clean up */
    ReleaseSysCache(atttup);
    table_close(attrrel, RowExclusiveLock as LOCKMODE);
}

/*
 * SetAttrMissing
 *
 * Set the missing value of a single attribute. This should only be used by
 * binary upgrade. Takes an AccessExclusive lock on the relation owning the
 * attribute.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetAttrMissing(relid: Oid, attname: *mut c_char, value: *mut c_char) {
    pg_func!(SetAttrMissing);
    let mut valuesAtt: [Datum; Natts_pg_attribute as usize] = [0; Natts_pg_attribute as usize];
    let mut nullsAtt: [bool; Natts_pg_attribute as usize] = [false; Natts_pg_attribute as usize];
    let mut replacesAtt: [bool; Natts_pg_attribute as usize] = [false; Natts_pg_attribute as usize];
    let missingval: Datum;
    let attStruct: Form_pg_attribute;
    let attrrel: Relation;
    let tablerel: Relation;
    let atttup: HeapTuple;
    let newtup: HeapTuple;

    /* lock the table the attribute belongs to */
    tablerel = table_open(relid, AccessExclusiveLock as LOCKMODE);

    /* Don't do anything unless it's a plain table */
    if (*(*tablerel).rd_rel).relkind != RELKIND_RELATION as c_char {
        table_close(tablerel, AccessExclusiveLock as LOCKMODE);
        return;
    }

    /* Lock the attribute row and get the data */
    attrrel = table_open(AttributeRelationId as Oid, RowExclusiveLock as LOCKMODE);
    atttup = SearchSysCacheAttName(relid, attname);
    if !HeapTupleIsValid(atttup) {
        elog!(
            ERROR,
            "cache lookup failed for attribute %s of relation %u",
            attname,
            relid
        );
    }
    attStruct = GETSTRUCT(atttup) as Form_pg_attribute;

    /* get an array value from the value string */
    missingval = OidFunctionCall3(
        F_ARRAY_IN as Oid,
        CStringGetDatum(value),
        ObjectIdGetDatum((*attStruct).atttypid),
        Int32GetDatum((*attStruct).atttypmod),
    );

    /* update the tuple - set atthasmissing and attmissingval */
    valuesAtt[(Anum_pg_attribute_atthasmissing - 1) as usize] = BoolGetDatum(true);
    replacesAtt[(Anum_pg_attribute_atthasmissing - 1) as usize] = true;
    valuesAtt[(Anum_pg_attribute_attmissingval - 1) as usize] = missingval;
    replacesAtt[(Anum_pg_attribute_attmissingval - 1) as usize] = true;

    newtup = heap_modify_tuple(
        atttup,
        RelationGetDescr(attrrel),
        valuesAtt.as_mut_ptr(),
        nullsAtt.as_mut_ptr(),
        replacesAtt.as_mut_ptr(),
    );
    CatalogTupleUpdate(attrrel, &raw const (*newtup).t_self, newtup);

    /* clean up */
    ReleaseSysCache(atttup);
    table_close(attrrel, RowExclusiveLock as LOCKMODE);
    table_close(tablerel, AccessExclusiveLock as LOCKMODE);
}

/*
 * Store a check-constraint expression for the given relation.
 *
 * Caller is responsible for updating the count of constraints
 * in the pg_class entry for the relation.
 *
 * The OID of the new constraint is returned.
 *
 * NB: Caller is responsible for ensuring the user has USAGE on all types expr
 * depends on.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn StoreRelCheck(
    rel: Relation,
    ccname: *const c_char,
    expr: *mut Node,
    is_enforced: bool,
    is_validated: bool,
    is_local: bool,
    inhcount: int16,
    is_no_inherit: bool,
    is_internal: bool,
) -> Oid {
    pg_func!(StoreRelCheck);
    let ccbin: *mut c_char;
    let varList: *mut List;
    let mut keycount: c_int;
    let attNos: *mut int16;
    let constrOid: Oid;

    /*
     * Flatten expression to string form for storage.
     */
    ccbin = nodeToString(expr.cast::<c_void>());

    /*
     * Find columns of rel that are used in expr
     *
     * NB: pull_var_clause is okay here only because we don't allow subselects
     * in check constraints; it would fail to examine the contents of
     * subselects.
     */
    varList = pull_var_clause(expr, 0);
    keycount = list_length(varList);

    if keycount > 0 {
        let mut vl: *mut ListCell;
        let mut i: c_int = 0;

        /* keycount * sizeof(int16): int times size_t, in size_t */
        attNos = palloc(keycount as usize * size_of::<int16>()) as *mut int16;
        foreach!(vl, varList, {
            let var: *mut Var = *lfirst(vl) as *mut Var;
            let mut j: c_int;

            j = 0;
            while j < i {
                if *attNos.offset(j as isize) == (*var).varattno {
                    break;
                }
                j += 1;
            }
            if j == i {
                *attNos.offset(i as isize) = (*var).varattno;
                i += 1;
            }
        });
        keycount = i;
    } else {
        attNos = null_mut();
    }

    /*
     * Partitioned tables do not contain any rows themselves, so a NO INHERIT
     * constraint makes no sense.
     */
    if is_no_inherit && (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TABLE_DEFINITION),
            errmsg!(
                "cannot add NO INHERIT constraint to partitioned table \"%s\"",
                RelationGetRelationName(rel)
            )
        );
    }

    /*
     * Create the Check Constraint
     */
    constrOid = CreateConstraintEntry(
        ccname,                     /* Constraint Name */
        RelationGetNamespace(rel),  /* namespace */
        CONSTRAINT_CHECK as c_char, /* Constraint Type */
        false,                      /* Is Deferrable */
        false,                      /* Is Deferred */
        is_enforced,                /* Is Enforced */
        is_validated,
        InvalidOid,            /* no parent constraint */
        RelationGetRelid(rel), /* relation */
        attNos,                /* attrs in the constraint */
        keycount,              /* # key attrs in the constraint */
        keycount,              /* # total attrs in the constraint */
        InvalidOid,            /* not a domain constraint */
        InvalidOid,            /* no associated index */
        InvalidOid,            /* Foreign key fields */
        null(),
        null(),
        null(),
        null(),
        0,
        b' ' as c_char,
        b' ' as c_char,
        null(),
        0,
        b' ' as c_char,
        null(),        /* not an exclusion constraint */
        expr,          /* Tree form of check constraint */
        ccbin,         /* Binary form of check constraint */
        is_local,      /* conislocal */
        inhcount,      /* coninhcount */
        is_no_inherit, /* connoinherit */
        false,         /* conperiod */
        is_internal,   /* internally constructed? */
    );

    pfree(ccbin.cast::<c_void>());

    constrOid
}

/*
 * Store a not-null constraint for the given relation
 *
 * The OID of the new constraint is returned.
 */
unsafe fn StoreRelNotNull(
    rel: Relation,
    nnname: *const c_char,
    attnum: AttrNumber,
    is_validated: bool,
    is_local: bool,
    inhcount: c_int,
    is_no_inherit: bool,
) -> Oid {
    pg_func!(StoreRelNotNull);
    let constrOid: Oid;

    Assert!(attnum > InvalidAttrNumber as AttrNumber);

    /*
     * Partitioned tables do not contain any rows themselves, so a NO INHERIT
     * constraint makes no sense.
     */
    if is_no_inherit && (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("not-null constraints on partitioned tables cannot be NO INHERIT")
        );
    }

    constrOid = CreateConstraintEntry(
        nnname,
        RelationGetNamespace(rel),
        CONSTRAINT_NOTNULL as c_char,
        false,
        false,
        true, /* Is Enforced */
        is_validated,
        InvalidOid,
        RelationGetRelid(rel),
        &raw const attnum,
        1,
        1,
        InvalidOid, /* not a domain constraint */
        InvalidOid, /* no associated index */
        InvalidOid, /* Foreign key fields */
        null(),
        null(),
        null(),
        null(),
        0,
        b' ' as c_char,
        b' ' as c_char,
        null(),
        0,
        b' ' as c_char,
        null(), /* not an exclusion constraint */
        null_mut(),
        null(),
        is_local,
        inhcount as int16,
        is_no_inherit,
        false,
        false,
    );
    constrOid
}

/*
 * Store defaults and CHECK constraints (passed as a list of CookedConstraint).
 *
 * Each CookedConstraint struct is modified to store the new catalog tuple OID.
 *
 * NOTE: only pre-cooked expressions will be passed this way, which is to
 * say expressions inherited from an existing relation.  Newly parsed
 * expressions can be added later, by direct calls to StoreAttrDefault
 * and StoreRelCheck (see AddRelationNewConstraints()).
 */
unsafe fn StoreConstraints(rel: Relation, cooked_constraints: *mut List, is_internal: bool) {
    pg_func!(StoreConstraints);
    let mut numchecks: int16 = 0;
    let mut lc: *mut ListCell;

    if cooked_constraints == NIL {
        return; /* nothing to do */
    }

    /*
     * Deparsing of constraint expressions will fail unless the just-created
     * pg_attribute tuples for this relation are made visible.  So, bump the
     * command counter.  CAUTION: this will cause a relcache entry rebuild.
     */
    CommandCounterIncrement();

    foreach!(lc, cooked_constraints, {
        let con: *mut CookedConstraint = *lfirst(lc) as *mut CookedConstraint;

        match (*con).contype {
            CONSTR_DEFAULT => {
                (*con).conoid = StoreAttrDefault(rel, (*con).attnum, (*con).expr, is_internal);
            }
            CONSTR_CHECK => {
                if pg_add_s16_overflow(numchecks, 1, &raw mut numchecks) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                        errmsg!(
                            "too many check constraints on relation \"%s\"",
                            RelationGetRelationName(rel)
                        )
                    );
                }

                (*con).conoid = StoreRelCheck(
                    rel,
                    (*con).name,
                    (*con).expr,
                    (*con).is_enforced,
                    !(*con).skip_validation,
                    (*con).is_local,
                    (*con).inhcount,
                    (*con).is_no_inherit,
                    is_internal,
                );
            }

            _ => {
                elog!(
                    ERROR,
                    "unrecognized constraint type: %d",
                    (*con).contype as c_int
                );
            }
        }
    });

    if numchecks > 0 {
        SetRelationNumChecks(rel, numchecks as c_int);
    }
}

/*
 * AddRelationNewConstraints
 *
 * Add new column default expressions and/or constraint check expressions
 * to an existing relation.  This is defined to do both for efficiency in
 * DefineRelation, but of course you can do just one or the other by passing
 * empty lists.
 *
 * rel: relation to be modified
 * newColDefaults: list of RawColumnDefault structures
 * newConstraints: list of Constraint nodes
 * allow_merge: true if check constraints may be merged with existing ones
 * is_local: true if definition is local, false if it's inherited
 * is_internal: true if result of some internal process, not a user request
 * queryString: used during expression transformation of default values and
 *		cooked CHECK constraints
 *
 * All entries in newColDefaults will be processed.  Entries in newConstraints
 * will be processed only if they are CONSTR_CHECK or CONSTR_NOTNULL types.
 *
 * Returns a list of CookedConstraint nodes that shows the cooked form of
 * the default and constraint expressions added to the relation.
 *
 * NB: caller should have opened rel with some self-conflicting lock mode,
 * and should hold that lock till end of transaction; for normal cases that'll
 * be AccessExclusiveLock, but if caller knows that the constraint is already
 * enforced by some other means, it can be ShareUpdateExclusiveLock.  Also, we
 * assume the caller has done a CommandCounterIncrement if necessary to make
 * the relation's catalog tuples visible.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AddRelationNewConstraints(
    rel: Relation,
    newColDefaults: *mut List,
    newConstraints: *mut List,
    allow_merge: bool,
    is_local: bool,
    is_internal: bool,
    queryString: *const c_char,
) -> *mut List {
    pg_func!(AddRelationNewConstraints);
    let mut cookedConstraints: *mut List = NIL;
    let tupleDesc: TupleDesc;
    let oldconstr: *mut TupleConstr;
    let numoldchecks: c_int;
    let pstate: *mut ParseState;
    let nsitem: *mut ParseNamespaceItem;
    let mut numchecks: int16;
    let mut checknames: *mut List;
    let mut nnnames: *mut List;
    let mut expr: *mut Node;
    let mut cooked: *mut CookedConstraint;

    /*
     * Get info about existing constraints.
     */
    tupleDesc = RelationGetDescr(rel);
    oldconstr = (*tupleDesc).constr;
    if !oldconstr.is_null() {
        numoldchecks = (*oldconstr).num_check as c_int;
    } else {
        numoldchecks = 0;
    }

    /*
     * Create a dummy ParseState and insert the target relation as its sole
     * rangetable entry.  We need a ParseState for transformExpr.
     */
    pstate = make_parsestate(null_mut());
    (*pstate).p_sourcetext = queryString;
    nsitem = addRangeTableEntryForRelation(
        pstate,
        rel,
        AccessShareLock as c_int,
        null_mut(),
        false,
        true,
    );
    addNSItemToQuery(pstate, nsitem, true, true, true);

    /*
     * Process column default expressions.
     */
    foreach_ptr!(RawColumnDefault, colDef, colDef__state, newColDefaults, {
        let atp: Form_pg_attribute = TupleDescAttr((*rel).rd_att, (*colDef).attnum as c_int - 1);
        let defOid: Oid;

        expr = cookDefault(
            pstate,
            (*colDef).raw_default,
            (*atp).atttypid,
            (*atp).atttypmod,
            NameStr(&raw const (*atp).attname),
            (*atp).attgenerated,
        );

        /*
         * If the expression is just a NULL constant, we do not bother to make
         * an explicit pg_attrdef entry, since the default behavior is
         * equivalent.  This applies to column defaults, but not for
         * generation expressions.
         *
         * Note a nonobvious property of this test: if the column is of a
         * domain type, what we'll get is not a bare null Const but a
         * CoerceToDomain expr, so we will not discard the default.  This is
         * critical because the column default needs to be retained to
         * override any default that the domain might have.
         */
        if expr.is_null()
            || ((*colDef).generated == 0
                && IsA(expr, T_Const)
                && (*castNode::<Const, Node>(T_Const, expr)).constisnull)
        {
            continue;
        }

        /*
         * The below call to StoreAttrDefault() adds the dependencies on
         * types.  We are responsible for checking USAGE.
         */
        if !is_internal {
            CheckUsageOnTypesInSingleRelExpr(expr, RelationGetRelid(rel), GetUserId());
        }

        defOid = StoreAttrDefault(rel, (*colDef).attnum, expr, is_internal);

        cooked = palloc_object::<CookedConstraint>();
        (*cooked).contype = CONSTR_DEFAULT;
        (*cooked).conoid = defOid;
        (*cooked).name = null_mut();
        (*cooked).attnum = (*colDef).attnum;
        (*cooked).expr = expr;
        (*cooked).is_enforced = true;
        (*cooked).skip_validation = false;
        (*cooked).is_local = is_local;
        (*cooked).inhcount = if is_local { 0 } else { 1 };
        (*cooked).is_no_inherit = false;
        cookedConstraints = lappend(cookedConstraints, cooked.cast::<c_void>());
    });

    /*
     * Process constraint expressions.
     */
    numchecks = numoldchecks as int16;
    checknames = NIL;
    nnnames = NIL;
    foreach_node!(
        Constraint,
        T_Constraint,
        cdef,
        cdef__state,
        newConstraints,
        {
            let constrOid: Oid;

            if (*cdef).contype == CONSTR_CHECK {
                let ccname: *mut c_char;

                if !(*cdef).raw_expr.is_null() {
                    Assert!((*cdef).cooked_expr.is_null());

                    /*
                     * Transform raw parsetree to executable expression, and
                     * verify it's valid as a CHECK constraint.
                     */
                    expr = cookConstraint(pstate, (*cdef).raw_expr, RelationGetRelationName(rel));

                    /*
                     * The below call to StoreRelCheck() calls
                     * CreateConstraintEntry(), which adds the dependencies on
                     * types.  We are responsible for checking USAGE.
                     */
                    if !is_internal {
                        CheckUsageOnTypesInSingleRelExpr(expr, RelationGetRelid(rel), GetUserId());
                    }
                } else {
                    Assert!(!(*cdef).cooked_expr.is_null());

                    /*
                     * Here, we assume the parser will only pass us valid CHECK
                     * expressions, so we do no particular checking.
                     */
                    expr = stringToNode((*cdef).cooked_expr) as *mut Node;
                }

                /*
                 * Check name uniqueness, or generate a name if none was given.
                 */
                if !(*cdef).conname.is_null() {
                    ccname = (*cdef).conname;
                    /* Check against other new constraints */
                    /* Needed because we don't do CommandCounterIncrement in loop */
                    foreach_ptr!(c_char, chkname, chkname__state, checknames, {
                        if strcmp(chkname, ccname) == 0 {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_DUPLICATE_OBJECT),
                                errmsg!("check constraint \"%s\" already exists", ccname)
                            );
                        }
                    });

                    /* save name for future checks */
                    checknames = lappend(checknames, ccname.cast::<c_void>());

                    /*
                     * Check against pre-existing constraints.  If we are allowed
                     * to merge with an existing constraint, there's no more to do
                     * here. (We omit the duplicate constraint from the result,
                     * which is what ATAddCheckNNConstraint wants.)
                     */
                    if MergeWithExistingConstraint(
                        rel,
                        ccname,
                        expr,
                        allow_merge,
                        is_local,
                        (*cdef).is_enforced,
                        (*cdef).initially_valid,
                        (*cdef).is_no_inherit,
                    ) {
                        continue;
                    }
                } else {
                    /*
                     * When generating a name, we want to create "tab_col_check"
                     * for a column constraint and "tab_check" for a table
                     * constraint.  We no longer have any info about the syntactic
                     * positioning of the constraint phrase, so we approximate
                     * this by seeing whether the expression references more than
                     * one column.  (If the user played by the rules, the result
                     * is the same...)
                     *
                     * Note: pull_var_clause() doesn't descend into sublinks, but
                     * we eliminated those above; and anyway this only needs to be
                     * an approximate answer.
                     */
                    let mut vars: *mut List;
                    let colname: *mut c_char;

                    vars = pull_var_clause(expr, 0);

                    /* eliminate duplicates */
                    vars = list_union(NIL, vars);

                    if list_length(vars) == 1 {
                        colname = get_attname(
                            RelationGetRelid(rel),
                            (*(*linitial(vars) as *mut Var)).varattno,
                            true,
                        );
                    } else {
                        colname = null_mut();
                    }

                    ccname = ChooseConstraintName(
                        RelationGetRelationName(rel),
                        colname,
                        c"check".as_ptr(),
                        RelationGetNamespace(rel),
                        checknames,
                    );

                    /* save name for future checks */
                    checknames = lappend(checknames, ccname.cast::<c_void>());
                }

                /*
                 * pg_class.relchecks stores this count in an int16, so we should
                 * avoid overflowing that field
                 */
                if pg_add_s16_overflow(numchecks, 1, &raw mut numchecks) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                        errmsg!(
                            "too many check constraints on relation \"%s\"",
                            RelationGetRelationName(rel)
                        )
                    );
                }

                /*
                 * OK, store it.
                 */
                constrOid = StoreRelCheck(
                    rel,
                    ccname,
                    expr,
                    (*cdef).is_enforced,
                    (*cdef).initially_valid,
                    is_local,
                    if is_local { 0 } else { 1 },
                    (*cdef).is_no_inherit,
                    is_internal,
                );

                cooked = palloc_object::<CookedConstraint>();
                (*cooked).contype = CONSTR_CHECK;
                (*cooked).conoid = constrOid;
                (*cooked).name = ccname;
                (*cooked).attnum = 0;
                (*cooked).expr = expr;
                (*cooked).is_enforced = (*cdef).is_enforced;
                (*cooked).skip_validation = (*cdef).skip_validation;
                (*cooked).is_local = is_local;
                (*cooked).inhcount = if is_local { 0 } else { 1 };
                (*cooked).is_no_inherit = (*cdef).is_no_inherit;
                cookedConstraints = lappend(cookedConstraints, cooked.cast::<c_void>());
            } else if (*cdef).contype == CONSTR_NOTNULL {
                let nncooked: *mut CookedConstraint;
                let colnum: AttrNumber;
                let inhcount: int16 = if is_local { 0 } else { 1 };
                let nnname: *mut c_char;

                /* Determine which column to modify */
                colnum = get_attnum(RelationGetRelid(rel), strVal(*linitial((*cdef).keys)));
                if colnum == InvalidAttrNumber as AttrNumber {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_UNDEFINED_COLUMN),
                        errmsg!(
                            "column \"%s\" of relation \"%s\" does not exist",
                            strVal(*linitial((*cdef).keys)),
                            RelationGetRelationName(rel)
                        )
                    );
                }
                if colnum < InvalidAttrNumber as AttrNumber {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "cannot add not-null constraint on system column \"%s\"",
                            strVal(*linitial((*cdef).keys))
                        )
                    );
                }

                Assert!((*cdef).initially_valid != (*cdef).skip_validation);

                /*
                 * If the column already has a not-null constraint, we don't want
                 * to add another one; adjust inheritance status as needed.  This
                 * also checks whether the existing constraint matches the
                 * requested validity.
                 */
                if AdjustNotNullInheritance(
                    RelationGetRelid(rel),
                    colnum,
                    (*cdef).conname,
                    is_local,
                    (*cdef).is_no_inherit,
                    (*cdef).skip_validation,
                ) {
                    continue;
                }

                /*
                 * If a constraint name is specified, check that it isn't already
                 * used.  Otherwise, choose a non-conflicting one ourselves.
                 */
                if !(*cdef).conname.is_null() {
                    if ConstraintNameIsUsed(
                        CONSTRAINT_RELATION,
                        RelationGetRelid(rel),
                        (*cdef).conname,
                    ) {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_DUPLICATE_OBJECT),
                            errmsg!(
                                "constraint \"%s\" for relation \"%s\" already exists",
                                (*cdef).conname,
                                RelationGetRelationName(rel)
                            )
                        );
                    }
                    nnname = (*cdef).conname;
                } else {
                    nnname = ChooseConstraintName(
                        RelationGetRelationName(rel),
                        strVal(*linitial((*cdef).keys)),
                        c"not_null".as_ptr(),
                        RelationGetNamespace(rel),
                        nnnames,
                    );
                }
                nnnames = lappend(nnnames, nnname.cast::<c_void>());

                constrOid = StoreRelNotNull(
                    rel,
                    nnname,
                    colnum,
                    (*cdef).initially_valid,
                    is_local,
                    inhcount as c_int,
                    (*cdef).is_no_inherit,
                );

                nncooked = palloc_object::<CookedConstraint>();
                (*nncooked).contype = CONSTR_NOTNULL;
                (*nncooked).conoid = constrOid;
                (*nncooked).name = nnname;
                (*nncooked).attnum = colnum;
                (*nncooked).expr = null_mut();
                (*nncooked).is_enforced = true;
                (*nncooked).skip_validation = (*cdef).skip_validation;
                (*nncooked).is_local = is_local;
                (*nncooked).inhcount = inhcount;
                (*nncooked).is_no_inherit = (*cdef).is_no_inherit;

                cookedConstraints = lappend(cookedConstraints, nncooked.cast::<c_void>());
            }
        }
    );

    /*
     * Update the count of constraints in the relation's pg_class tuple. We do
     * this even if there was no change, in order to ensure that an SI update
     * message is sent out for the pg_class tuple, which will force other
     * backends to rebuild their relcache entries for the rel. (This is
     * critical if we added defaults but not constraints.)
     */
    SetRelationNumChecks(rel, numchecks as c_int);

    cookedConstraints
}

/*
 * Check for a pre-existing check constraint that conflicts with a proposed
 * new one, and either adjust its conislocal/coninhcount settings or throw
 * error as needed.
 *
 * Returns true if merged (constraint is a duplicate), or false if it's
 * got a so-far-unique name, or throws error if conflict.
 *
 * XXX See MergeConstraintsIntoExisting too if you change this code.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn MergeWithExistingConstraint(
    rel: Relation,
    ccname: *const c_char,
    expr: *mut Node,
    mut allow_merge: bool,
    is_local: bool,
    is_enforced: bool,
    is_initially_valid: bool,
    is_no_inherit: bool,
) -> bool {
    pg_func!(MergeWithExistingConstraint);
    let mut found: bool;
    let conDesc: Relation;
    let conscan: SysScanDesc;
    let mut skey = MaybeUninit::<[ScanKeyData; 3]>::uninit();
    let mut tup: HeapTuple;

    /* Search for a pg_constraint entry with same name and relation */
    conDesc = table_open(ConstraintRelationId as Oid, RowExclusiveLock as LOCKMODE);

    found = false;

    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_constraint_conrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationGetRelid(rel)),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().add(1),
        Anum_pg_constraint_contypid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(InvalidOid),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().add(2),
        Anum_pg_constraint_conname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        CStringGetDatum(ccname),
    );

    conscan = systable_beginscan(
        conDesc,
        ConstraintRelidTypidNameIndexId as Oid,
        true,
        null_mut(),
        3,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    /* There can be at most one matching row */
    if HeapTupleIsValid({
        tup = systable_getnext(conscan);
        tup
    }) {
        let mut con: Form_pg_constraint = GETSTRUCT(tup) as Form_pg_constraint;

        /* Found it.  Conflicts if not identical check constraint */
        if (*con).contype == CONSTRAINT_CHECK as c_char {
            let val: Datum;
            let mut isnull: bool = false;

            val = fastgetattr(
                tup,
                Anum_pg_constraint_conbin as c_int,
                (*conDesc).rd_att,
                &raw mut isnull,
            );
            if isnull {
                elog!(
                    ERROR,
                    "null conbin for rel %s",
                    RelationGetRelationName(rel)
                );
            }
            if equal(
                expr.cast::<c_void>(),
                stringToNode(TextDatumGetCString(val)),
            ) {
                found = true;
            }
        }

        /*
         * If the existing constraint is purely inherited (no local
         * definition) then interpret addition of a local constraint as a
         * legal merge.  This allows ALTER ADD CONSTRAINT on parent and child
         * tables to be given in either order with same end state.  However if
         * the relation is a partition, all inherited constraints are always
         * non-local, including those that were merged.
         */
        if is_local && !(*con).conislocal && !(*(*rel).rd_rel).relispartition {
            allow_merge = true;
        }

        if !found || !allow_merge {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!(
                    "constraint \"%s\" for relation \"%s\" already exists",
                    ccname,
                    RelationGetRelationName(rel)
                )
            );
        }

        /* If the child constraint is "no inherit" then cannot merge */
        if (*con).connoinherit {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "constraint \"%s\" conflicts with non-inherited constraint on relation \"%s\"",
                    ccname,
                    RelationGetRelationName(rel)
                )
            );
        }

        /*
         * Must not change an existing inherited constraint to "no inherit"
         * status.  That's because inherited constraints should be able to
         * propagate to lower-level children.
         */
        if (*con).coninhcount > 0 && is_no_inherit {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "constraint \"%s\" conflicts with inherited constraint on relation \"%s\"",
                    ccname,
                    RelationGetRelationName(rel)
                )
            );
        }

        /*
         * If the child constraint is "not valid" then cannot merge with a
         * valid parent constraint.
         */
        if is_initially_valid && (*con).conenforced && !(*con).convalidated {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "constraint \"%s\" conflicts with NOT VALID constraint on relation \"%s\"",
                    ccname,
                    RelationGetRelationName(rel)
                )
            );
        }

        /*
         * A non-enforced child constraint cannot be merged with an enforced
         * parent constraint. However, the reverse is allowed, where the child
         * constraint is enforced.
         */
        if (!is_local && is_enforced && !(*con).conenforced)
            || (is_local && !is_enforced && (*con).conenforced)
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "constraint \"%s\" conflicts with NOT ENFORCED constraint on relation \"%s\"",
                    ccname,
                    RelationGetRelationName(rel)
                )
            );
        }

        /* OK to update the tuple */
        ereport!(
            NOTICE,
            errmsg!(
                "merging constraint \"%s\" with inherited definition",
                ccname
            )
        );

        tup = heap_copytuple(tup);
        con = GETSTRUCT(tup) as Form_pg_constraint;

        /*
         * In case of partitions, an inherited constraint must be inherited
         * only once since it cannot have multiple parents and it is never
         * considered local.
         */
        if (*(*rel).rd_rel).relispartition {
            (*con).coninhcount = 1;
            (*con).conislocal = false;
        } else {
            if is_local {
                (*con).conislocal = true;
            } else if pg_add_s16_overflow((*con).coninhcount, 1, &raw mut (*con).coninhcount) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                    errmsg!("too many inheritance parents")
                );
            }
        }

        if is_no_inherit {
            Assert!(is_local);
            (*con).connoinherit = true;
        }

        /*
         * If the child constraint is required to be enforced while the parent
         * constraint is not, this should be allowed by marking the child
         * constraint as enforced. In the reverse case, an error would have
         * already been thrown before reaching this point.
         */
        if is_enforced && !(*con).conenforced {
            Assert!(is_local);
            (*con).conenforced = true;
            (*con).convalidated = true;
        }

        CatalogTupleUpdate(conDesc, &raw const (*tup).t_self, tup);
    }

    systable_endscan(conscan);
    table_close(conDesc, RowExclusiveLock as LOCKMODE);

    found
}

/*
 * Create the not-null constraints when creating a new relation
 *
 * These come from two sources: the 'constraints' list (of Constraint) is
 * specified directly by the user; the 'old_notnulls' list (of
 * CookedConstraint) comes from inheritance.  We create one constraint
 * for each column, giving priority to user-specified ones, and setting
 * inhcount according to how many parents cause each column to get a
 * not-null constraint.  If a user-specified name clashes with another
 * user-specified name, an error is raised.  'existing_constraints'
 * is a list of already defined constraint names, which should be avoided
 * when generating further ones.
 *
 * Returns a list of AttrNumber for columns that need to have the attnotnull
 * flag set.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AddRelationNotNullConstraints(
    rel: Relation,
    mut constraints: *mut List,
    mut old_notnulls: *mut List,
    existing_constraints: *mut List,
) -> *mut List {
    pg_func!(AddRelationNotNullConstraints);
    let mut givennames: *mut List;
    let mut nnnames: *mut List;
    let mut nncols: *mut List = NIL;

    /*
     * We track two lists of names: nnnames keeps all the constraint names,
     * givennames tracks user-generated names.  The distinction is important,
     * because we must raise error for user-generated name conflicts, but for
     * system-generated name conflicts we just generate another.
     */
    nnnames = list_copy(existing_constraints); /* don't scribble on input */
    givennames = NIL;

    /*
     * First, create all not-null constraints that are directly specified by
     * the user.  Note that inheritance might have given us another source for
     * each, so we must scan the old_notnulls list and increment inhcount for
     * each element with identical attnum.  We delete from there any element
     * that we process.
     *
     * We don't use foreach() here because we have two nested loops over the
     * constraint list, with possible element deletions in the inner one. If
     * we used foreach_delete_current() it could only fix up the state of one
     * of the loops, so it seems cleaner to use looping over list indexes for
     * both loops.  Note that any deletion will happen beyond where the outer
     * loop is, so its index never needs adjustment.
     */
    let mut outerpos: c_int = 0;
    while outerpos < list_length(constraints) {
        let constr: *mut Constraint;
        let attnum: AttrNumber;
        let conname: *mut c_char;
        let mut inhcount: c_int = 0;

        constr = list_nth_node::<Constraint>(T_Constraint, constraints, outerpos);

        Assert!((*constr).contype == CONSTR_NOTNULL);

        attnum = get_attnum(RelationGetRelid(rel), strVal(*linitial((*constr).keys)));
        if attnum == InvalidAttrNumber as AttrNumber {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                errmsg!(
                    "column \"%s\" of relation \"%s\" does not exist",
                    strVal(*linitial((*constr).keys)),
                    RelationGetRelationName(rel)
                )
            );
        }
        if attnum < InvalidAttrNumber as AttrNumber {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "cannot add not-null constraint on system column \"%s\"",
                    strVal(*linitial((*constr).keys))
                )
            );
        }

        /*
         * A column can only have one not-null constraint, so discard any
         * additional ones that appear for columns we already saw; but check
         * that the NO INHERIT flags match.
         */
        let mut restpos: c_int = outerpos + 1;
        while restpos < list_length(constraints) {
            let other: *mut Constraint;

            other = list_nth_node::<Constraint>(T_Constraint, constraints, restpos);
            if strcmp(
                strVal(*linitial((*constr).keys)),
                strVal(*linitial((*other).keys)),
            ) == 0
            {
                if (*other).is_no_inherit != (*constr).is_no_inherit {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!(
                            "conflicting NO INHERIT declaration for not-null constraint on column \"%s\"",
                            strVal(*linitial((*constr).keys))
                        )
                    );
                }

                /*
                 * Preserve constraint name if one is specified, but raise an
                 * error if conflicting ones are specified.
                 */
                if !(*other).conname.is_null() {
                    if (*constr).conname.is_null() {
                        (*constr).conname = pstrdup((*other).conname);
                    } else if strcmp((*constr).conname, (*other).conname) != 0 {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_SYNTAX_ERROR),
                            errmsg!(
                                "conflicting not-null constraint names \"%s\" and \"%s\"",
                                (*constr).conname,
                                (*other).conname
                            )
                        );
                    }
                }

                /* XXX do we need to verify any other fields? */
                constraints = list_delete_nth_cell(constraints, restpos);
            } else {
                restpos += 1;
            }
        }

        /*
         * Search in the list of inherited constraints for any entries on the
         * same column; determine an inheritance count from that.  Also, if at
         * least one parent has a constraint for this column, then we must not
         * accept a user specification for a NO INHERIT one.  Any constraint
         * from parents that we process here is deleted from the list: we no
         * longer need to process it in the loop below.
         */
        foreach_ptr!(CookedConstraint, old, old__state, old_notnulls, {
            if (*old).attnum == attnum {
                /*
                 * If we get a constraint from the parent, having a local NO
                 * INHERIT one doesn't work.
                 */
                if (*constr).is_no_inherit {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DATATYPE_MISMATCH),
                        errmsg!(
                            "cannot define not-null constraint with NO INHERIT on column \"%s\"",
                            strVal(*linitial((*constr).keys))
                        ),
                        errdetail!("The column has an inherited not-null constraint.")
                    );
                }

                inhcount += 1;
                old_notnulls = foreach_delete_current!(old_notnulls, old__state);
            }
        });

        /*
         * Determine a constraint name, which may have been specified by the
         * user, or raise an error if a conflict exists with another
         * user-specified name.
         */
        if !(*constr).conname.is_null() {
            foreach_ptr!(c_char, thisname, thisname__state, givennames, {
                if strcmp(thisname, (*constr).conname) == 0 {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DUPLICATE_OBJECT),
                        errmsg!(
                            "constraint \"%s\" for relation \"%s\" already exists",
                            (*constr).conname,
                            RelationGetRelationName(rel)
                        )
                    );
                }
            });

            conname = (*constr).conname;
            givennames = lappend(givennames, conname.cast::<c_void>());
        } else {
            conname = ChooseConstraintName(
                RelationGetRelationName(rel),
                get_attname(RelationGetRelid(rel), attnum, false),
                c"not_null".as_ptr(),
                RelationGetNamespace(rel),
                nnnames,
            );
        }
        nnnames = lappend(nnnames, conname.cast::<c_void>());

        StoreRelNotNull(
            rel,
            conname,
            attnum,
            true,
            true,
            inhcount,
            (*constr).is_no_inherit,
        );

        nncols = lappend_int(nncols, attnum as c_int);
        outerpos += 1;
    }

    /*
     * If any column remains in the old_notnulls list, we must create a not-
     * null constraint marked not-local for that column.  Because multiple
     * parents could specify a not-null constraint for the same column, we
     * must count how many there are and set an appropriate inhcount
     * accordingly, deleting elements we've already processed.
     *
     * We don't use foreach() here because we have two nested loops over the
     * constraint list, with possible element deletions in the inner one. If
     * we used foreach_delete_current() it could only fix up the state of one
     * of the loops, so it seems cleaner to use looping over list indexes for
     * both loops.  Note that any deletion will happen beyond where the outer
     * loop is, so its index never needs adjustment.
     */
    let mut outerpos: c_int = 0;
    while outerpos < list_length(old_notnulls) {
        let cooked: *mut CookedConstraint;
        let mut conname: *mut c_char = null_mut();
        let mut inhcount: c_int = 1;

        cooked = list_nth(old_notnulls, outerpos) as *mut CookedConstraint;
        Assert!((*cooked).contype == CONSTR_NOTNULL);
        Assert!(!(*cooked).name.is_null());

        /*
         * Preserve the first non-conflicting constraint name we come across.
         */
        if conname.is_null() {
            conname = (*cooked).name;
        }

        let mut restpos: c_int = outerpos + 1;
        while restpos < list_length(old_notnulls) {
            let other: *mut CookedConstraint;

            other = list_nth(old_notnulls, restpos) as *mut CookedConstraint;
            Assert!(!(*other).name.is_null());
            if (*other).attnum == (*cooked).attnum {
                if conname.is_null() {
                    conname = (*other).name;
                }

                inhcount += 1;
                old_notnulls = list_delete_nth_cell(old_notnulls, restpos);
            } else {
                restpos += 1;
            }
        }

        /* If we got a name, make sure it isn't one we've already used */
        if !conname.is_null() {
            foreach_ptr!(c_char, thisname, thisname__state, nnnames, {
                if strcmp(thisname, conname) == 0 {
                    conname = null_mut();
                    break;
                }
            });
        }

        /* and choose a name, if needed */
        if conname.is_null() {
            conname = ChooseConstraintName(
                RelationGetRelationName(rel),
                get_attname(RelationGetRelid(rel), (*cooked).attnum, false),
                c"not_null".as_ptr(),
                RelationGetNamespace(rel),
                nnnames,
            );
        }
        nnnames = lappend(nnnames, conname.cast::<c_void>());

        /* ignore the origin constraint's is_local and inhcount */
        StoreRelNotNull(rel, conname, (*cooked).attnum, true, false, inhcount, false);

        nncols = lappend_int(nncols, (*cooked).attnum as c_int);
        outerpos += 1;
    }

    nncols
}

/*
 * Update the count of constraints in the relation's pg_class tuple.
 *
 * Caller had better hold exclusive lock on the relation.
 *
 * An important side effect is that a SI update message will be sent out for
 * the pg_class tuple, which will force other backends to rebuild their
 * relcache entries for the rel.  Also, this backend will rebuild its
 * own relcache entry at the next CommandCounterIncrement.
 */
unsafe fn SetRelationNumChecks(rel: Relation, numchecks: c_int) {
    pg_func!(SetRelationNumChecks);
    let relrel: Relation;
    let reltup: HeapTuple;
    let relStruct: Form_pg_class;

    relrel = table_open(RelationRelationId as Oid, RowExclusiveLock as LOCKMODE);
    reltup = SearchSysCacheCopy1(
        RELOID as SysCacheIdentifier,
        ObjectIdGetDatum(RelationGetRelid(rel)),
    );
    if !HeapTupleIsValid(reltup) {
        elog!(
            ERROR,
            "cache lookup failed for relation %u",
            RelationGetRelid(rel)
        );
    }
    relStruct = GETSTRUCT(reltup) as Form_pg_class;

    if (*relStruct).relchecks as c_int != numchecks {
        if numchecks > INT16_MAX || numchecks < 0 {
            elog!(
                ERROR,
                "invalid new relchecks %d for relation %u",
                numchecks,
                RelationGetRelid(rel)
            );
        }

        (*relStruct).relchecks = numchecks as int16;

        CatalogTupleUpdate(relrel, &raw const (*reltup).t_self, reltup);
    } else {
        /* Skip the disk update, but force relcache inval anyway */
        CacheInvalidateRelcache(rel);
    }

    heap_freetuple(reltup);
    table_close(relrel, RowExclusiveLock as LOCKMODE);
}

/*
 * Check for references to generated columns
 */
/* extern "C": expression_tree_walker calls it through a function pointer */
unsafe extern "C" fn check_nested_generated_walker(node: *mut Node, context: *mut c_void) -> bool {
    pg_func!(check_nested_generated_walker);
    let pstate: *mut ParseState = context as *mut ParseState;

    if node.is_null() {
        return false;
    } else if IsA(node, T_Var) {
        let var: *mut Var = node as *mut Var;
        let relid: Oid;
        let attnum: AttrNumber;

        relid = (*rt_fetch((*var).varno, (*pstate).p_rtable)).relid;
        if !OidIsValid(relid) {
            return false; /* XXX shouldn't we raise an error? */
        }

        attnum = (*var).varattno;

        if attnum > 0 && get_attgenerated(relid, attnum) != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "cannot use generated column \"%s\" in column generation expression",
                    get_attname(relid, attnum, false)
                ),
                errdetail!("A generated column cannot reference another generated column."),
                parser_errposition(pstate, (*var).location)
            );
        }
        /* A whole-row Var is necessarily self-referential, so forbid it */
        if attnum == 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!("cannot use whole-row variable in column generation expression"),
                errdetail!("This would cause the generated column to depend on its own value."),
                parser_errposition(pstate, (*var).location)
            );
        }
        /* System columns were already checked in the parser */

        return false;
    } else {
        return expression_tree_walker(node, check_nested_generated_walker, context);
    }
}

unsafe fn check_nested_generated(pstate: *mut ParseState, node: *mut Node) {
    check_nested_generated_walker(node, pstate.cast::<c_void>());
}

/*
 * Check security of virtual generated column expression.
 *
 * Just like selecting from a view is exploitable (CVE-2024-7348), selecting
 * from a table with virtual generated columns is exploitable.  Users who are
 * concerned about this can avoid selecting from views, but telling them to
 * avoid selecting from tables is less practical.
 *
 * To address this, this restricts generation expressions for virtual
 * generated columns are restricted to using built-in functions and types.  We
 * assume that built-in functions and types cannot be exploited for this
 * purpose.  Note the overall security also requires that all functions in use
 * a immutable.  (For example, there are some built-in non-immutable functions
 * that can run arbitrary SQL.)  The immutability is checked elsewhere, since
 * that is a property that needs to hold independent of security
 * considerations.
 *
 * In the future, this could be expanded by some new mechanism to declare
 * other functions and types as safe or trusted for this purpose, but that is
 * to be designed.
 */

/*
 * Callback for check_functions_in_node() that determines whether a function
 * is user-defined.
 */
/* extern "C": check_functions_in_node calls it through a function pointer */
#[allow(unused_variables)]
unsafe extern "C" fn contains_user_functions_checker(func_id: Oid, context: *mut c_void) -> bool {
    func_id >= FirstUnpinnedObjectId as Oid
}

/*
 * Checks for all the things we don't want in the generation expressions of
 * virtual generated columns for security reasons.  Errors out if it finds
 * one.
 */
/* extern "C": expression_tree_walker calls it through a function pointer */
unsafe extern "C" fn check_virtual_generated_security_walker(
    node: *mut Node,
    context: *mut c_void,
) -> bool {
    pg_func!(check_virtual_generated_security_walker);
    let pstate: *mut ParseState = context as *mut ParseState;

    if node.is_null() {
        return false;
    }

    if !IsA(node, T_List) {
        if check_functions_in_node(node, Some(contains_user_functions_checker), null_mut()) {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("generation expression uses user-defined function"),
                errdetail!(
                    "Virtual generated columns that make use of user-defined functions are not yet supported."
                ),
                parser_errposition(pstate, exprLocation(node))
            );
        }

        /*
         * check_functions_in_node() doesn't check some node types (see
         * comment there).  We handle CoerceToDomain and MinMaxExpr by
         * checking for built-in types.  The other listed node types cannot
         * call user-definable SQL-visible functions.
         *
         * We furthermore need this type check to handle built-in, immutable
         * polymorphic functions such as array_eq().
         */
        if exprType(node) >= FirstUnpinnedObjectId as Oid {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("generation expression uses user-defined type"),
                errdetail!(
                    "Virtual generated columns that make use of user-defined types are not yet supported."
                ),
                parser_errposition(pstate, exprLocation(node))
            );
        }
    }

    expression_tree_walker(node, check_virtual_generated_security_walker, context)
}

unsafe fn check_virtual_generated_security(pstate: *mut ParseState, node: *mut Node) {
    check_virtual_generated_security_walker(node, pstate.cast::<c_void>());
}

/*
 * Take a raw default and convert it to a cooked format ready for
 * storage.
 *
 * Parse state should be set up to recognize any vars that might appear
 * in the expression.  (Even though we plan to reject vars, it's more
 * user-friendly to give the correct error message than "unknown var".)
 *
 * If atttypid is not InvalidOid, coerce the expression to the specified
 * type (and typmod atttypmod).   attname is only needed in this case:
 * it is used in the error message, if any.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cookDefault(
    pstate: *mut ParseState,
    raw_default: *mut Node,
    atttypid: Oid,
    atttypmod: int32,
    attname: *const c_char,
    attgenerated: c_char,
) -> *mut Node {
    pg_func!(cookDefault);
    let mut expr: *mut Node;

    Assert!(!raw_default.is_null());

    /*
     * Transform raw parsetree to executable expression.
     */
    expr = transformExpr(
        pstate,
        raw_default,
        if attgenerated != 0 {
            EXPR_KIND_GENERATED_COLUMN
        } else {
            EXPR_KIND_COLUMN_DEFAULT
        },
    );

    if attgenerated != 0 {
        /* Disallow refs to other generated columns */
        check_nested_generated(pstate, expr);

        /* Disallow mutable functions */
        if contain_mutable_functions_after_planning(expr as *mut Expr) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!("generation expression is not immutable")
            );
        }

        /* Check security of expressions for virtual generated column */
        if attgenerated == ATTRIBUTE_GENERATED_VIRTUAL as c_char {
            check_virtual_generated_security(pstate, expr);
        }
    } else {
        /*
         * For a default expression, transformExpr() should have rejected
         * column references.
         */
        Assert!(!contain_var_clause(expr));
    }

    /*
     * Coerce the expression to the correct type and typmod, if given. This
     * should match the parser's processing of non-defaulted expressions ---
     * see transformAssignedExpr().
     */
    if OidIsValid(atttypid) {
        let type_id: Oid = exprType(expr);

        expr = coerce_to_target_type(
            pstate,
            expr,
            type_id,
            atttypid,
            atttypmod,
            COERCION_ASSIGNMENT,
            COERCE_IMPLICIT_CAST,
            -1,
        );
        if expr.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "column \"%s\" is of type %s but default expression is of type %s",
                    attname,
                    format_type_be(atttypid),
                    format_type_be(type_id)
                ),
                errhint!("You will need to rewrite or cast the expression.")
            );
        }
    }

    /*
     * Finally, take care of collations in the finished expression.
     */
    assign_expr_collations(pstate, expr);

    expr
}

/*
 * Take a raw CHECK constraint expression and convert it to a cooked format
 * ready for storage.
 *
 * Parse state must be set up to recognize any vars that might appear
 * in the expression.
 */
unsafe fn cookConstraint(
    pstate: *mut ParseState,
    raw_constraint: *mut Node,
    relname: *mut c_char,
) -> *mut Node {
    pg_func!(cookConstraint);
    let mut expr: *mut Node;

    /*
     * Transform raw parsetree to executable expression.
     */
    expr = transformExpr(pstate, raw_constraint, EXPR_KIND_CHECK_CONSTRAINT);

    /*
     * Make sure it yields a boolean result.
     */
    expr = coerce_to_boolean(pstate, expr, c"CHECK".as_ptr());

    /*
     * Take care of collations.
     */
    assign_expr_collations(pstate, expr);

    /*
     * Make sure no outside relations are referred to (this is probably dead
     * code now that add_missing_from is history).
     */
    if list_length((*pstate).p_rtable) != 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
            errmsg!(
                "only table \"%s\" can be referenced in check constraint",
                relname
            )
        );
    }

    expr
}

/*
 * CopyStatistics --- copy entries in pg_statistic from one rel to another
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CopyStatistics(fromrelid: Oid, torelid: Oid) {
    let mut tup: HeapTuple;
    let scan: SysScanDesc;
    let mut key = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let statrel: Relation;
    let mut indstate: CatalogIndexState = null_mut();

    statrel = table_open(StatisticRelationId as Oid, RowExclusiveLock as LOCKMODE);

    /* Now search for stat records */
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_statistic_starelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(fromrelid),
    );

    scan = systable_beginscan(
        statrel,
        StatisticRelidAttnumInhIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    while HeapTupleIsValid({
        tup = systable_getnext(scan);
        tup
    }) {
        let statform: Form_pg_statistic;

        /* make a modifiable copy */
        tup = heap_copytuple(tup);
        statform = GETSTRUCT(tup) as Form_pg_statistic;

        /* update the copy of the tuple and insert it */
        (*statform).starelid = torelid;

        /* fetch index information when we know we need it */
        if indstate.is_null() {
            indstate = CatalogOpenIndexes(statrel);
        }

        CatalogTupleInsertWithInfo(statrel, tup, indstate);

        heap_freetuple(tup);
    }

    systable_endscan(scan);

    if !indstate.is_null() {
        CatalogCloseIndexes(indstate);
    }
    table_close(statrel, RowExclusiveLock as LOCKMODE);
}

/*
 * RemoveStatistics --- remove entries in pg_statistic for a rel or column
 *
 * If attnum is zero, remove all entries for rel; else remove only the one(s)
 * for that column.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemoveStatistics(relid: Oid, attnum: AttrNumber) {
    let pgstatistic: Relation;
    let scan: SysScanDesc;
    let mut key = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let nkeys: c_int;
    let mut tuple: HeapTuple;

    pgstatistic = table_open(StatisticRelationId as Oid, RowExclusiveLock as LOCKMODE);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_statistic_starelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(relid),
    );

    if attnum == 0 {
        nkeys = 1;
    } else {
        ScanKeyInit(
            key.as_mut_ptr().cast::<ScanKeyData>().add(1),
            Anum_pg_statistic_staattnum as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_INT2EQ as RegProcedure,
            Int16GetDatum(attnum),
        );
        nkeys = 2;
    }

    scan = systable_beginscan(
        pgstatistic,
        StatisticRelidAttnumInhIndexId as Oid,
        true,
        null_mut(),
        nkeys,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    /* we must loop even when attnum != 0, in case of inherited stats */
    while HeapTupleIsValid({
        tuple = systable_getnext(scan);
        tuple
    }) {
        CatalogTupleDelete(pgstatistic, &raw const (*tuple).t_self);
    }

    systable_endscan(scan);

    table_close(pgstatistic, RowExclusiveLock as LOCKMODE);
}

/*
 * RelationTruncateIndexes - truncate all indexes associated
 * with the heap relation to zero tuples.
 *
 * The routine will truncate and then reconstruct the indexes on
 * the specified relation.  Caller must hold exclusive lock on rel.
 */
unsafe fn RelationTruncateIndexes(heapRelation: Relation) {
    let mut indlist: *mut ListCell;

    /* Ask the relcache to produce a list of the indexes of the rel */
    foreach!(indlist, RelationGetIndexList(heapRelation), {
        let indexId: Oid = lfirst_oid(indlist);
        let currentIndex: Relation;
        let indexInfo: *mut IndexInfo;

        /* Open the index relation; use exclusive lock, just to be sure */
        currentIndex = index_open(indexId, AccessExclusiveLock as LOCKMODE);

        /*
         * Fetch info needed for index_build.  Since we know there are no
         * tuples that actually need indexing, we can use a dummy IndexInfo.
         * This is slightly cheaper to build, but the real point is to avoid
         * possibly running user-defined code in index expressions or
         * predicates.  We might be getting invoked during ON COMMIT
         * processing, and we don't want to run any such code then.
         */
        indexInfo = BuildDummyIndexInfo(currentIndex);

        /*
         * Now truncate the actual file (and discard buffers).
         */
        RelationTruncate(currentIndex, 0);

        /* Initialize the index and rebuild */
        /* Note: we do not need to re-establish pkey setting */
        index_build(heapRelation, currentIndex, indexInfo, true, false, true);

        /* We're done with this index */
        index_close(currentIndex, NoLock as LOCKMODE);
    });
}

/*
 *	 heap_truncate
 *
 *	 This routine deletes all data within all the specified relations.
 *
 * This is not transaction-safe!  There is another, transaction-safe
 * implementation in commands/tablecmds.c.  We now use this only for
 * ON COMMIT truncation of temporary tables, where it doesn't matter.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_truncate(relids: *mut List) {
    let mut relations: *mut List = NIL;
    let mut cell: *mut ListCell;

    /* Open relations for processing, and grab exclusive access on each */
    foreach!(cell, relids, {
        let rid: Oid = lfirst_oid(cell);
        let rel: Relation;

        rel = table_open(rid, AccessExclusiveLock as LOCKMODE);
        relations = lappend(relations, rel.cast::<c_void>());
    });

    /* Don't allow truncate on tables that are referenced by foreign keys */
    heap_truncate_check_FKs(relations, true);

    /* OK to do it */
    foreach!(cell, relations, {
        let rel: Relation = *lfirst(cell) as Relation;

        /* Truncate the relation */
        heap_truncate_one_rel(rel);

        /* Close the relation, but keep exclusive lock on it until commit */
        table_close(rel, NoLock as LOCKMODE);
    });
}

/*
 *	 heap_truncate_one_rel
 *
 *	 This routine deletes all data within the specified relation.
 *
 * This is not transaction-safe, because the truncation is done immediately
 * and cannot be rolled back later.  Caller is responsible for having
 * checked permissions etc, and must have obtained AccessExclusiveLock.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_truncate_one_rel(rel: Relation) {
    let toastrelid: Oid;

    /*
     * Truncate the relation.  Partitioned tables have no storage, so there is
     * nothing to do for them here.
     */
    if (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        return;
    }

    /* Truncate the underlying relation */
    table_relation_nontransactional_truncate(rel);

    /* If the relation has indexes, truncate the indexes too */
    RelationTruncateIndexes(rel);

    /* If there is a toast table, truncate that too */
    toastrelid = (*(*rel).rd_rel).reltoastrelid;
    if OidIsValid(toastrelid) {
        let toastrel: Relation = table_open(toastrelid, AccessExclusiveLock as LOCKMODE);

        table_relation_nontransactional_truncate(toastrel);
        RelationTruncateIndexes(toastrel);
        /* keep the lock... */
        table_close(toastrel, NoLock as LOCKMODE);
    }
}

/*
 * heap_truncate_check_FKs
 *		Check for foreign keys referencing a list of relations that
 *		are to be truncated, and raise error if there are any
 *
 * We disallow such FKs (except self-referential ones) since the whole point
 * of TRUNCATE is to not scan the individual rows to be thrown away.
 *
 * This is split out so it can be shared by both implementations of truncate.
 * Caller should already hold a suitable lock on the relations.
 *
 * tempTables is only used to select an appropriate error message.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_truncate_check_FKs(relations: *mut List, tempTables: bool) {
    pg_func!(heap_truncate_check_FKs);
    let mut oids: *mut List = NIL;
    let mut dependents: *mut List;
    let mut cell: *mut ListCell;

    /*
     * Build a list of OIDs of the interesting relations.
     *
     * If a relation has no triggers, then it can neither have FKs nor be
     * referenced by a FK from another table, so we can ignore it.  For
     * partitioned tables, FKs have no triggers, so we must include them
     * anyway.
     */
    foreach!(cell, relations, {
        let rel: Relation = *lfirst(cell) as Relation;

        if (*(*rel).rd_rel).relhastriggers
            || (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char
        {
            oids = lappend_oid(oids, RelationGetRelid(rel));
        }
    });

    /*
     * Fast path: if no relation has triggers, none has FKs either.
     */
    if oids == NIL {
        return;
    }

    /*
     * Otherwise, must scan pg_constraint.  We make one pass with all the
     * relations considered; if this finds nothing, then all is well.
     */
    dependents = heap_truncate_find_FKs(oids);
    if dependents == NIL {
        return;
    }

    /*
     * Otherwise we repeat the scan once per relation to identify a particular
     * pair of relations to complain about.  This is pretty slow, but
     * performance shouldn't matter much in a failure path.  The reason for
     * doing things this way is to ensure that the message produced is not
     * dependent on chance row locations within pg_constraint.
     */
    foreach!(cell, oids, {
        let relid: Oid = lfirst_oid(cell);
        let mut cell2: *mut ListCell;

        dependents = heap_truncate_find_FKs(list_make1_oid(relid));

        foreach!(cell2, dependents, {
            let relid2: Oid = lfirst_oid(cell2);

            if !list_member_oid(oids, relid2) {
                let relname: *mut c_char = get_rel_name(relid);
                let relname2: *mut c_char = get_rel_name(relid2);

                if tempTables {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!("unsupported ON COMMIT and foreign key combination"),
                        errdetail!(
                            "Table \"%s\" references \"%s\", but they do not have the same ON COMMIT setting.",
                            relname2,
                            relname
                        )
                    );
                } else {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!("cannot truncate a table referenced in a foreign key constraint"),
                        errdetail!("Table \"%s\" references \"%s\".", relname2, relname),
                        errhint!(
                            "Truncate table \"%s\" at the same time, or use TRUNCATE ... CASCADE.",
                            relname2
                        )
                    );
                }
            }
        });
    });
}

/*
 * heap_truncate_find_FKs
 *		Find relations having foreign keys referencing any of the given rels
 *
 * Input and result are both lists of relation OIDs.  The result contains
 * no duplicates, does *not* include any rels that were already in the input
 * list, and is sorted in OID order.  (The last property is enforced mainly
 * to guarantee consistent behavior in the regression tests; we don't want
 * behavior to change depending on chance locations of rows in pg_constraint.)
 *
 * Note: caller should already have appropriate lock on all rels mentioned
 * in relationIds.  Since adding or dropping an FK requires exclusive lock
 * on both rels, this ensures that the answer will be stable.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_truncate_find_FKs(relationIds: *mut List) -> *mut List {
    let mut result: *mut List = NIL;
    let mut oids: *mut List;
    let mut parent_cons: *mut List;
    let mut cell: *mut ListCell;
    let mut key = MaybeUninit::<ScanKeyData>::uninit();
    let fkeyRel: Relation;
    let mut fkeyScan: SysScanDesc;
    let mut tuple: HeapTuple;
    let mut restart: bool;

    oids = list_copy(relationIds);

    /*
     * Must scan pg_constraint.  Right now, it is a seqscan because there is
     * no available index on confrelid.
     */
    fkeyRel = table_open(ConstraintRelationId as Oid, AccessShareLock as LOCKMODE);

    /* restart: (the C's goto, a labelled loop here) */
    'restart: loop {
        restart = false;
        parent_cons = NIL;

        fkeyScan = systable_beginscan(fkeyRel, InvalidOid, false, null_mut(), 0, null_mut());

        while HeapTupleIsValid({
            tuple = systable_getnext(fkeyScan);
            tuple
        }) {
            let con: Form_pg_constraint = GETSTRUCT(tuple) as Form_pg_constraint;

            /* Not a foreign key */
            if (*con).contype != CONSTRAINT_FOREIGN as c_char {
                continue;
            }

            /* Not referencing one of our list of tables */
            if !list_member_oid(oids, (*con).confrelid) {
                continue;
            }

            /*
             * If this constraint has a parent constraint which we have not seen
             * yet, keep track of it for the second loop, below.  Tracking parent
             * constraints allows us to climb up to the top-level constraint and
             * look for all possible relations referencing the partitioned table.
             */
            if OidIsValid((*con).conparentid) && !list_member_oid(parent_cons, (*con).conparentid) {
                parent_cons = lappend_oid(parent_cons, (*con).conparentid);
            }

            /*
             * Add referencer to result, unless present in input list.  (Don't
             * worry about dupes: we'll fix that below).
             */
            if !list_member_oid(relationIds, (*con).conrelid) {
                result = lappend_oid(result, (*con).conrelid);
            }
        }

        systable_endscan(fkeyScan);

        /*
         * Process each parent constraint we found to add the list of referenced
         * relations by them to the oids list.  If we do add any new such
         * relations, redo the first loop above.  Also, if we see that the parent
         * constraint in turn has a parent, add that so that we process all
         * relations in a single additional pass.
         */
        foreach!(cell, parent_cons, {
            let parent: Oid = lfirst_oid(cell);

            ScanKeyInit(
                key.as_mut_ptr(),
                Anum_pg_constraint_oid as AttrNumber,
                BTEqualStrategyNumber as StrategyNumber,
                F_OIDEQ as RegProcedure,
                ObjectIdGetDatum(parent),
            );

            fkeyScan = systable_beginscan(
                fkeyRel,
                ConstraintOidIndexId as Oid,
                true,
                null_mut(),
                1,
                key.as_mut_ptr(),
            );

            tuple = systable_getnext(fkeyScan);
            if HeapTupleIsValid(tuple) {
                let con: Form_pg_constraint = GETSTRUCT(tuple) as Form_pg_constraint;

                /*
                 * pg_constraint rows always appear for partitioned hierarchies
                 * this way: on the each side of the constraint, one row appears
                 * for each partition that points to the top-most table on the
                 * other side.
                 *
                 * Because of this arrangement, we can correctly catch all
                 * relevant relations by adding to 'parent_cons' all rows with
                 * valid conparentid, and to the 'oids' list all rows with a zero
                 * conparentid.  If any oids are added to 'oids', redo the first
                 * loop above by setting 'restart'.
                 */
                if OidIsValid((*con).conparentid) {
                    parent_cons = list_append_unique_oid(parent_cons, (*con).conparentid);
                } else if !list_member_oid(oids, (*con).confrelid) {
                    oids = lappend_oid(oids, (*con).confrelid);
                    restart = true;
                }
            }

            systable_endscan(fkeyScan);
        });

        list_free(parent_cons);
        if restart {
            continue 'restart;
        }
        break;
    }

    table_close(fkeyRel, AccessShareLock as LOCKMODE);
    list_free(oids);

    /* Now sort and de-duplicate the result list */
    list_sort(result, Some(list_oid_cmp));
    list_deduplicate_oid(result);

    result
}

/*
 * StorePartitionKey
 *		Store information about the partition key rel into the catalog
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StorePartitionKey(
    rel: Relation,
    strategy: c_char,
    partnatts: int16,
    partattrs: *mut AttrNumber,
    partexprs: *mut List,
    partopclass: *mut Oid,
    partcollation: *mut Oid,
) {
    let mut i: c_int;
    let partattrs_vec: *mut int2vector;
    let partopclass_vec: *mut oidvector;
    let partcollation_vec: *mut oidvector;
    let partexprDatum: Datum;
    let pg_partitioned_table: Relation;
    let tuple: HeapTuple;
    /* uninitialized in the C; every element is assigned below */
    let mut values: [Datum; Natts_pg_partitioned_table as usize] =
        [0; Natts_pg_partitioned_table as usize];
    let mut nulls: [bool; Natts_pg_partitioned_table as usize] =
        [false; Natts_pg_partitioned_table as usize];
    let mut myself = MaybeUninit::<ObjectAddress>::uninit();
    let mut referenced = MaybeUninit::<ObjectAddress>::uninit();
    let addrs: *mut ObjectAddresses;

    Assert!((*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char);

    /* Copy the partition attribute numbers, opclass OIDs into arrays */
    partattrs_vec = buildint2vector(partattrs, partnatts as c_int);
    partopclass_vec = buildoidvector(partopclass, partnatts as c_int);
    partcollation_vec = buildoidvector(partcollation, partnatts as c_int);

    /* Convert the expressions (if any) to a text datum */
    if !partexprs.is_null() {
        let exprString: *mut c_char;

        exprString = nodeToString(partexprs.cast::<c_void>());
        partexprDatum = CStringGetTextDatum(exprString);
        pfree(exprString.cast::<c_void>());
    } else {
        partexprDatum = 0 as Datum;
    }

    pg_partitioned_table = table_open(PartitionedRelationId as Oid, RowExclusiveLock as LOCKMODE);

    /* Only this can ever be NULL */
    if partexprDatum == 0 {
        nulls[(Anum_pg_partitioned_table_partexprs - 1) as usize] = true;
    }

    values[(Anum_pg_partitioned_table_partrelid - 1) as usize] =
        ObjectIdGetDatum(RelationGetRelid(rel));
    values[(Anum_pg_partitioned_table_partstrat - 1) as usize] = CharGetDatum(strategy);
    values[(Anum_pg_partitioned_table_partnatts - 1) as usize] = Int16GetDatum(partnatts);
    values[(Anum_pg_partitioned_table_partdefid - 1) as usize] = ObjectIdGetDatum(InvalidOid);
    values[(Anum_pg_partitioned_table_partattrs - 1) as usize] = PointerGetDatum(partattrs_vec);
    values[(Anum_pg_partitioned_table_partclass - 1) as usize] = PointerGetDatum(partopclass_vec);
    values[(Anum_pg_partitioned_table_partcollation - 1) as usize] =
        PointerGetDatum(partcollation_vec);
    values[(Anum_pg_partitioned_table_partexprs - 1) as usize] = partexprDatum;

    tuple = heap_form_tuple(
        RelationGetDescr(pg_partitioned_table),
        values.as_mut_ptr(),
        nulls.as_mut_ptr(),
    );

    CatalogTupleInsert(pg_partitioned_table, tuple);
    table_close(pg_partitioned_table, RowExclusiveLock as LOCKMODE);

    /* Mark this relation as dependent on a few things as follows */
    addrs = new_object_addresses();
    ObjectAddressSet(
        myself.as_mut_ptr(),
        RelationRelationId as Oid,
        RelationGetRelid(rel),
    );

    /* Operator class and collation per key column */
    i = 0;
    while i < partnatts as c_int {
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            OperatorClassRelationId as Oid,
            *partopclass.offset(i as isize),
        );
        add_exact_object_address(referenced.as_ptr(), addrs);

        /* The default collation is pinned, so don't bother recording it */
        if OidIsValid(*partcollation.offset(i as isize))
            && *partcollation.offset(i as isize) != DEFAULT_COLLATION_OID as Oid
        {
            ObjectAddressSet(
                referenced.as_mut_ptr(),
                CollationRelationId as Oid,
                *partcollation.offset(i as isize),
            );
            add_exact_object_address(referenced.as_ptr(), addrs);
        }
        i += 1;
    }

    record_object_address_dependencies(myself.as_ptr(), addrs, DEPENDENCY_NORMAL);
    free_object_addresses(addrs);

    /*
     * The partitioning columns are made internally dependent on the table,
     * because we cannot drop any of them without dropping the whole table.
     * (ATExecDropColumn independently enforces that, but it's not bulletproof
     * so we need the dependencies too.)
     */
    i = 0;
    while i < partnatts as c_int {
        if *partattrs.offset(i as isize) == 0 {
            i += 1;
            continue; /* ignore expressions here */
        }

        ObjectAddressSubSet(
            referenced.as_mut_ptr(),
            RelationRelationId as Oid,
            RelationGetRelid(rel),
            *partattrs.offset(i as isize) as int32,
        );
        recordDependencyOn(referenced.as_ptr(), myself.as_ptr(), DEPENDENCY_INTERNAL);
        i += 1;
    }

    /*
     * Also consider anything mentioned in partition expressions.  External
     * references (e.g. functions) get NORMAL dependencies.  Table columns
     * mentioned in the expressions are handled the same as plain partitioning
     * columns, i.e. they become internally dependent on the whole table.
     */
    if !partexprs.is_null() {
        CheckUsageOnTypesInSingleRelExpr(
            partexprs as *mut Node,
            RelationGetRelid(rel),
            GetUserId(),
        );
        recordDependencyOnSingleRelExpr(
            myself.as_ptr(),
            partexprs as *mut Node,
            RelationGetRelid(rel),
            DEPENDENCY_NORMAL,
            DEPENDENCY_INTERNAL,
            true, /* reverse the self-deps */
        );
    }

    /*
     * We must invalidate the relcache so that the next
     * CommandCounterIncrement() will cause the same to be rebuilt using the
     * information in just created catalog entry.
     */
    CacheInvalidateRelcache(rel);
}

/*
 *	RemovePartitionKeyByRelId
 *		Remove pg_partitioned_table entry for a relation
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemovePartitionKeyByRelId(relid: Oid) {
    pg_func!(RemovePartitionKeyByRelId);
    let rel: Relation;
    let tuple: HeapTuple;

    rel = table_open(PartitionedRelationId as Oid, RowExclusiveLock as LOCKMODE);

    tuple = SearchSysCache1(PARTRELID as SysCacheIdentifier, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(tuple) {
        elog!(
            ERROR,
            "cache lookup failed for partition key of relation %u",
            relid
        );
    }

    CatalogTupleDelete(rel, &raw const (*tuple).t_self);

    ReleaseSysCache(tuple);
    table_close(rel, RowExclusiveLock as LOCKMODE);
}

/*
 * StorePartitionBound
 *		Update pg_class tuple of rel to store the partition bound and set
 *		relispartition to true
 *
 * If this is the default partition, also update the default partition OID in
 * pg_partitioned_table.
 *
 * Also, invalidate the parent's relcache, so that the next rebuild will load
 * the new partition's info into its partition descriptor.  If there is a
 * default partition, we must invalidate its relcache entry as well.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StorePartitionBound(
    rel: Relation,
    parent: Relation,
    bound: *mut PartitionBoundSpec,
) {
    pg_func!(StorePartitionBound);
    let classRel: Relation;
    let tuple: HeapTuple;
    let newtuple: HeapTuple;
    /* uninitialized in the C, and memset below */
    let mut new_val: [Datum; Natts_pg_class as usize] = [0; Natts_pg_class as usize];
    let mut new_null: [bool; Natts_pg_class as usize] = [false; Natts_pg_class as usize];
    let mut new_repl: [bool; Natts_pg_class as usize] = [false; Natts_pg_class as usize];
    let defaultPartOid: Oid;

    /* Update pg_class tuple */
    classRel = table_open(RelationRelationId as Oid, RowExclusiveLock as LOCKMODE);
    tuple = SearchSysCacheCopy1(
        RELOID as SysCacheIdentifier,
        ObjectIdGetDatum(RelationGetRelid(rel)),
    );
    if !HeapTupleIsValid(tuple) {
        elog!(
            ERROR,
            "cache lookup failed for relation %u",
            RelationGetRelid(rel)
        );
    }

    /* #ifdef USE_ASSERT_CHECKING */
    if ASSERT_CHECKING {
        let classForm: Form_pg_class;
        let mut isnull: bool = false;

        classForm = GETSTRUCT(tuple) as Form_pg_class;
        Assert!(!(*classForm).relispartition);
        let _ = SysCacheGetAttr(
            RELOID as SysCacheIdentifier,
            tuple,
            Anum_pg_class_relpartbound as AttrNumber,
            &raw mut isnull,
        );
        Assert!(isnull);
    }

    /* Fill in relpartbound value */
    memset(
        new_val.as_mut_ptr().cast::<c_void>(),
        0,
        size_of_val(&new_val),
    );
    memset(
        new_null.as_mut_ptr().cast::<c_void>(),
        false as c_int,
        size_of_val(&new_null),
    );
    memset(
        new_repl.as_mut_ptr().cast::<c_void>(),
        false as c_int,
        size_of_val(&new_repl),
    );
    new_val[(Anum_pg_class_relpartbound - 1) as usize] =
        CStringGetTextDatum(nodeToString(bound.cast::<c_void>()));
    new_null[(Anum_pg_class_relpartbound - 1) as usize] = false;
    new_repl[(Anum_pg_class_relpartbound - 1) as usize] = true;
    newtuple = heap_modify_tuple(
        tuple,
        RelationGetDescr(classRel),
        new_val.as_mut_ptr(),
        new_null.as_mut_ptr(),
        new_repl.as_mut_ptr(),
    );
    /* Also set the flag */
    (*(GETSTRUCT(newtuple) as Form_pg_class)).relispartition = true;

    /*
     * We already checked for no inheritance children, but reset
     * relhassubclass in case it was left over.
     */
    if (*(*rel).rd_rel).relkind == RELKIND_RELATION as c_char && (*(*rel).rd_rel).relhassubclass {
        (*(GETSTRUCT(newtuple) as Form_pg_class)).relhassubclass = false;
    }

    CatalogTupleUpdate(classRel, &raw const (*newtuple).t_self, newtuple);
    heap_freetuple(newtuple);
    table_close(classRel, RowExclusiveLock as LOCKMODE);

    /*
     * If we're storing bounds for the default partition, update
     * pg_partitioned_table too.
     */
    if (*bound).is_default {
        update_default_partition_oid(RelationGetRelid(parent), RelationGetRelid(rel));
    }

    /* Make these updates visible */
    CommandCounterIncrement();

    /*
     * The partition constraint for the default partition depends on the
     * partition bounds of every other partition, so we must invalidate the
     * relcache entry for that partition every time a partition is added or
     * removed.
     */
    defaultPartOid = get_default_oid_from_partdesc(RelationGetPartitionDesc(parent, true));
    if OidIsValid(defaultPartOid) {
        CacheInvalidateRelcacheByRelid(defaultPartOid);
    }

    CacheInvalidateRelcache(parent);
}
