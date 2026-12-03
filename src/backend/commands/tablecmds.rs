/*-------------------------------------------------------------------------
 *
 * tablecmds.rs
 *	  Commands for creating and altering table structures and settings
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/tablecmds.rs
 *
 * Ported from tablecmds.c.
 *
 * Port notes.
 *
 * The C's forward declarations of the static functions have no
 * counterpart.  The RangeVarGetRelidExtended() callbacks are called through
 * a function pointer, so they are private extern "C" functions.
 * gettext_noop("...") is the bare literal, as the C macro expands to it;
 * _() is written gettext(), its expansion.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_ulong, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::{null, null_mut};

use pg_sys::libc::{memcpy, memset, strcmp, strlen, strncmp};
use pg_sys::*;

pg_check_decl!(DefineRelation(_, _, _, _, _));
pg_check_decl!(BuildDescForRelation(_));
pg_check_decl!(RemoveRelations(_));
pg_check_decl!(ExecuteTruncate(_));
pg_check_decl!(ExecuteTruncateGuts(_, _, _, _, _, _));
pg_check_decl!(SetRelationHasSubclass(_, _));
pg_check_decl!(CheckRelationTableSpaceMove(_, _));
pg_check_decl!(SetRelationTableSpace(_, _, _));
pg_check_decl!(renameatt(_));
pg_check_decl!(RenameConstraint(_));
pg_check_decl!(RenameRelation(_));
pg_check_decl!(RenameRelationInternal(_, _, _, _));
pg_check_decl!(ResetRelRewrite(_));
pg_check_decl!(CheckTableNotInUse(_, _));
pg_check_decl!(AlterTableLookupRelation(_, _));
pg_check_decl!(AlterTable(_, _, _));
pg_check_decl!(AlterTableInternal(_, _, _));
pg_check_decl!(AlterTableGetLockLevel(_));
pg_check_decl!(find_composite_type_dependencies(_, _, _));
pg_check_decl!(check_of_type(_));
pg_check_decl!(ATExecChangeOwner(_, _, _, _));
pg_check_decl!(AlterTableMoveAll(_));
pg_check_decl!(AlterTableNamespace(_, _));
pg_check_decl!(AlterTableNamespaceInternal(_, _, _, _));
pg_check_decl!(AlterRelationNamespaceInternal(_, _, _, _, _, _));
pg_check_decl!(register_on_commit_action(_, _));
pg_check_decl!(remove_on_commit_action(_));
pg_check_decl!(PreCommit_on_commit_actions());
pg_check_decl!(AtEOXact_on_commit_actions(_));
pg_check_decl!(AtEOSubXact_on_commit_actions(_, _, _));
pg_check_decl!(RangeVarCallbackMaintainsTable(_, _, _, _));
pg_check_decl!(RangeVarCallbackOwnsRelation(_, _, _, _));
pg_check_decl!(PartConstraintImpliedByRelConstraint(_, _));

/*
 * ON COMMIT action list
 */
#[repr(C)]
struct OnCommitItem {
    relid: Oid,               /* relid of relation */
    oncommit: OnCommitAction, /* what to do at end of xact */

    /*
     * If this entry was created during the current transaction,
     * creating_subid is the ID of the creating subxact; if created in a prior
     * transaction, creating_subid is zero.  If deleted during the current
     * transaction, deleting_subid is the ID of the deleting subxact; if no
     * deletion request is pending, deleting_subid is zero.
     */
    creating_subid: SubTransactionId,
    deleting_subid: SubTransactionId,
}

/* sizes and offsets from the C, compiled against the 19.0 headers */
const _: () = assert!(size_of::<OnCommitItem>() == 16);
const _: () = assert!(offset_of!(OnCommitItem, relid) == 0);
const _: () = assert!(offset_of!(OnCommitItem, oncommit) == 4);
const _: () = assert!(offset_of!(OnCommitItem, creating_subid) == 8);
const _: () = assert!(offset_of!(OnCommitItem, deleting_subid) == 12);

static mut on_commits: *mut List = NIL;

/*
 * State information for ALTER TABLE
 *
 * The pending-work queue for an ALTER TABLE is a List of AlteredTableInfo
 * structs, one for each table modified by the operation (the named table
 * plus any child tables that are affected).  We save lists of subcommands
 * to apply to this table (possibly modified by parse transformation steps);
 * these lists will be executed in Phase 2.  If a Phase 3 step is needed,
 * necessary information is stored in the constraints and newvals lists.
 *
 * Phase 2 is divided into multiple passes; subcommands are executed in
 * a pass determined by subcommand type.
 */

/* typedef enum AlterTablePass; it has a negative member, so its type is int */
type AlterTablePass = c_int;
const AT_PASS_UNSET: AlterTablePass = -1; /* UNSET will cause ERROR */
const AT_PASS_DROP: AlterTablePass = 0; /* DROP (all flavors) */
const AT_PASS_ALTER_TYPE: AlterTablePass = 1; /* ALTER COLUMN TYPE */
const AT_PASS_ADD_COL: AlterTablePass = 2; /* ADD COLUMN */
const AT_PASS_SET_EXPRESSION: AlterTablePass = 3; /* ALTER SET EXPRESSION */
const AT_PASS_OLD_INDEX: AlterTablePass = 4; /* re-add existing indexes */
const AT_PASS_OLD_CONSTR: AlterTablePass = 5; /* re-add existing constraints */
/* We could support a RENAME COLUMN pass here, but not currently used */
const AT_PASS_ADD_CONSTR: AlterTablePass = 6; /* ADD constraints (initial examination) */
const AT_PASS_COL_ATTRS: AlterTablePass = 7; /* set column attributes, eg NOT NULL */
const AT_PASS_ADD_INDEXCONSTR: AlterTablePass = 8; /* ADD index-based constraints */
const AT_PASS_ADD_INDEX: AlterTablePass = 9; /* ADD indexes */
const AT_PASS_ADD_OTHERCONSTR: AlterTablePass = 10; /* ADD other constraints, defaults */
const AT_PASS_MISC: AlterTablePass = 11; /* other stuff */

/* #define AT_NUM_PASSES (AT_PASS_MISC + 1); an int */
const AT_NUM_PASSES: c_int = AT_PASS_MISC + 1;

#[repr(C)]
struct AlteredTableInfo {
    /* Information saved before any work commences: */
    relid: Oid,         /* Relation to work on */
    relkind: c_char,    /* Its relkind */
    oldDesc: TupleDesc, /* Pre-modification tuple descriptor */

    /*
     * Transiently set during Phase 2, normally set to NULL.
     *
     * ATRewriteCatalogs sets this when it starts, and closes when ATExecCmd
     * returns control.  This can be exploited by ATExecCmd subroutines to
     * close/reopen across transaction boundaries.
     */
    rel: Relation,

    /* Information saved by Phase 1 for Phase 2: */
    subcmds: [*mut List; AT_NUM_PASSES as usize], /* Lists of AlterTableCmd */
    /* Information saved by Phases 1/2 for Phase 3: */
    constraints: *mut List,   /* List of NewConstraint */
    newvals: *mut List,       /* List of NewColumnValue */
    afterStmts: *mut List,    /* List of utility command parsetrees */
    verify_new_notnull: bool, /* T if we should recheck NOT NULL */
    rewrite: c_int,           /* Reason for forced rewrite, if any */
    chgAccessMethod: bool,    /* T if SET ACCESS METHOD is used */
    newAccessMethod: Oid,     /* new access method; 0 means no change,
                               * if above is true */
    newTableSpace: Oid,              /* new tablespace; 0 means no change */
    chgPersistence: bool,            /* T if SET LOGGED/UNLOGGED is used */
    newrelpersistence: c_char,       /* if above is true */
    partition_constraint: *mut Expr, /* for attach partition validation */
    /* true, if validating default due to some other attach/detach */
    validate_default: bool,
    /* Objects to rebuild after ALTER TYPE or SET EXPRESSION operations */
    changedConstraintOids: *mut List, /* OIDs of constraints to rebuild */
    changedConstraintDefs: *mut List, /* string definitions of same */
    changedIndexOids: *mut List,      /* OIDs of indexes to rebuild */
    changedIndexDefs: *mut List,      /* string definitions of same */
    replicaIdentityIndex: *mut c_char, /* index to reset as REPLICA IDENTITY */
    clusterOnIndex: *mut c_char,      /* index to use for CLUSTER */
    changedStatisticsOids: *mut List, /* OIDs of statistics to rebuild */
    changedStatisticsDefs: *mut List, /* string definitions of same */
    changedStatisticsOwners: *mut List, /* owners of same */
}

const _: () = assert!(size_of::<AlteredTableInfo>() == 256);
const _: () = assert!(offset_of!(AlteredTableInfo, relid) == 0);
const _: () = assert!(offset_of!(AlteredTableInfo, relkind) == 4);
const _: () = assert!(offset_of!(AlteredTableInfo, oldDesc) == 8);
const _: () = assert!(offset_of!(AlteredTableInfo, rel) == 16);
const _: () = assert!(offset_of!(AlteredTableInfo, subcmds) == 24);
const _: () = assert!(offset_of!(AlteredTableInfo, constraints) == 120);
const _: () = assert!(offset_of!(AlteredTableInfo, newvals) == 128);
const _: () = assert!(offset_of!(AlteredTableInfo, afterStmts) == 136);
const _: () = assert!(offset_of!(AlteredTableInfo, verify_new_notnull) == 144);
const _: () = assert!(offset_of!(AlteredTableInfo, rewrite) == 148);
const _: () = assert!(offset_of!(AlteredTableInfo, chgAccessMethod) == 152);
const _: () = assert!(offset_of!(AlteredTableInfo, newAccessMethod) == 156);
const _: () = assert!(offset_of!(AlteredTableInfo, newTableSpace) == 160);
const _: () = assert!(offset_of!(AlteredTableInfo, chgPersistence) == 164);
const _: () = assert!(offset_of!(AlteredTableInfo, newrelpersistence) == 165);
const _: () = assert!(offset_of!(AlteredTableInfo, partition_constraint) == 168);
const _: () = assert!(offset_of!(AlteredTableInfo, validate_default) == 176);
const _: () = assert!(offset_of!(AlteredTableInfo, changedConstraintOids) == 184);
const _: () = assert!(offset_of!(AlteredTableInfo, changedConstraintDefs) == 192);
const _: () = assert!(offset_of!(AlteredTableInfo, changedIndexOids) == 200);
const _: () = assert!(offset_of!(AlteredTableInfo, changedIndexDefs) == 208);
const _: () = assert!(offset_of!(AlteredTableInfo, replicaIdentityIndex) == 216);
const _: () = assert!(offset_of!(AlteredTableInfo, clusterOnIndex) == 224);
const _: () = assert!(offset_of!(AlteredTableInfo, changedStatisticsOids) == 232);
const _: () = assert!(offset_of!(AlteredTableInfo, changedStatisticsDefs) == 240);
const _: () = assert!(offset_of!(AlteredTableInfo, changedStatisticsOwners) == 248);

/* Struct describing one new constraint to check in Phase 3 scan */
/* Note: new not-null constraints are handled elsewhere */
#[repr(C)]
struct NewConstraint {
    name: *mut c_char,         /* Constraint name, or NULL if none */
    contype: ConstrType,       /* CHECK or FOREIGN */
    refrelid: Oid,             /* PK rel, if FOREIGN */
    refindid: Oid,             /* OID of PK's index, if FOREIGN */
    conwithperiod: bool,       /* Whether the new FOREIGN KEY uses PERIOD */
    conid: Oid,                /* OID of pg_constraint entry, if FOREIGN */
    qual: *mut Node,           /* Check expr or CONSTR_FOREIGN Constraint */
    qualstate: *mut ExprState, /* Execution state for CHECK expr */
}

const _: () = assert!(size_of::<NewConstraint>() == 48);
const _: () = assert!(offset_of!(NewConstraint, name) == 0);
const _: () = assert!(offset_of!(NewConstraint, contype) == 8);
const _: () = assert!(offset_of!(NewConstraint, refrelid) == 12);
const _: () = assert!(offset_of!(NewConstraint, refindid) == 16);
const _: () = assert!(offset_of!(NewConstraint, conwithperiod) == 20);
const _: () = assert!(offset_of!(NewConstraint, conid) == 24);
const _: () = assert!(offset_of!(NewConstraint, qual) == 32);
const _: () = assert!(offset_of!(NewConstraint, qualstate) == 40);

/*
 * Struct describing one new column value that needs to be computed during
 * Phase 3 copy (this could be either a new column with a non-null default, or
 * a column that we're changing the type of).  Columns without such an entry
 * are just copied from the old table during ATRewriteTable.  Note that the
 * expr is an expression over *old* table values, except when is_generated
 * is true; then it is an expression over columns of the *new* tuple.
 */
#[repr(C)]
struct NewColumnValue {
    attnum: AttrNumber,        /* which column */
    expr: *mut Expr,           /* expression to compute */
    exprstate: *mut ExprState, /* execution state */
    is_generated: bool,        /* is it a GENERATED expression? */
}

const _: () = assert!(size_of::<NewColumnValue>() == 32);
const _: () = assert!(offset_of!(NewColumnValue, attnum) == 0);
const _: () = assert!(offset_of!(NewColumnValue, expr) == 8);
const _: () = assert!(offset_of!(NewColumnValue, exprstate) == 16);
const _: () = assert!(offset_of!(NewColumnValue, is_generated) == 24);

/*
 * Error-reporting support for RemoveRelations
 */
#[repr(C)]
struct dropmsgstrings {
    kind: c_char,
    nonexistent_code: c_int,
    nonexistent_msg: *const c_char,
    skipping_msg: *const c_char,
    nota_msg: *const c_char,
    drophint_msg: *const c_char,
}

const _: () = assert!(size_of::<dropmsgstrings>() == 40);
const _: () = assert!(offset_of!(dropmsgstrings, kind) == 0);
const _: () = assert!(offset_of!(dropmsgstrings, nonexistent_code) == 4);
const _: () = assert!(offset_of!(dropmsgstrings, nonexistent_msg) == 8);
const _: () = assert!(offset_of!(dropmsgstrings, skipping_msg) == 16);
const _: () = assert!(offset_of!(dropmsgstrings, nota_msg) == 24);
const _: () = assert!(offset_of!(dropmsgstrings, drophint_msg) == 32);

/*
 * The table is a static const in the C.  A Rust static must be Sync, which a
 * struct holding raw pointers is not by default; every message points to a
 * string literal and nothing ever writes through it.
 */
unsafe impl Sync for dropmsgstrings {}

/*
 * Each message is marked gettext_noop() in the C, which expands to the bare
 * literal; the callers pass the formats to errmsg() and the hints through
 * _(), which translate them.
 */
static dropmsgstringarray: [dropmsgstrings; 10] = [
    dropmsgstrings {
        kind: RELKIND_RELATION as c_char,
        nonexistent_code: ERRCODE_UNDEFINED_TABLE,
        nonexistent_msg: c"table \"%s\" does not exist".as_ptr(), /* gettext_noop */
        skipping_msg: c"table \"%s\" does not exist, skipping".as_ptr(), /* gettext_noop */
        nota_msg: c"\"%s\" is not a table".as_ptr(),              /* gettext_noop */
        drophint_msg: c"Use DROP TABLE to remove a table.".as_ptr(), /* gettext_noop */
    },
    dropmsgstrings {
        kind: RELKIND_SEQUENCE as c_char,
        nonexistent_code: ERRCODE_UNDEFINED_TABLE,
        nonexistent_msg: c"sequence \"%s\" does not exist".as_ptr(), /* gettext_noop */
        skipping_msg: c"sequence \"%s\" does not exist, skipping".as_ptr(), /* gettext_noop */
        nota_msg: c"\"%s\" is not a sequence".as_ptr(),              /* gettext_noop */
        drophint_msg: c"Use DROP SEQUENCE to remove a sequence.".as_ptr(), /* gettext_noop */
    },
    dropmsgstrings {
        kind: RELKIND_VIEW as c_char,
        nonexistent_code: ERRCODE_UNDEFINED_TABLE,
        nonexistent_msg: c"view \"%s\" does not exist".as_ptr(), /* gettext_noop */
        skipping_msg: c"view \"%s\" does not exist, skipping".as_ptr(), /* gettext_noop */
        nota_msg: c"\"%s\" is not a view".as_ptr(),              /* gettext_noop */
        drophint_msg: c"Use DROP VIEW to remove a view.".as_ptr(), /* gettext_noop */
    },
    dropmsgstrings {
        kind: RELKIND_MATVIEW as c_char,
        nonexistent_code: ERRCODE_UNDEFINED_TABLE,
        nonexistent_msg: c"materialized view \"%s\" does not exist".as_ptr(), /* gettext_noop */
        skipping_msg: c"materialized view \"%s\" does not exist, skipping".as_ptr(), /* gettext_noop */
        nota_msg: c"\"%s\" is not a materialized view".as_ptr(), /* gettext_noop */
        drophint_msg: c"Use DROP MATERIALIZED VIEW to remove a materialized view.".as_ptr(), /* gettext_noop */
    },
    dropmsgstrings {
        kind: RELKIND_INDEX as c_char,
        nonexistent_code: ERRCODE_UNDEFINED_OBJECT,
        nonexistent_msg: c"index \"%s\" does not exist".as_ptr(), /* gettext_noop */
        skipping_msg: c"index \"%s\" does not exist, skipping".as_ptr(), /* gettext_noop */
        nota_msg: c"\"%s\" is not an index".as_ptr(),             /* gettext_noop */
        drophint_msg: c"Use DROP INDEX to remove an index.".as_ptr(), /* gettext_noop */
    },
    dropmsgstrings {
        kind: RELKIND_COMPOSITE_TYPE as c_char,
        nonexistent_code: ERRCODE_UNDEFINED_OBJECT,
        nonexistent_msg: c"type \"%s\" does not exist".as_ptr(), /* gettext_noop */
        skipping_msg: c"type \"%s\" does not exist, skipping".as_ptr(), /* gettext_noop */
        nota_msg: c"\"%s\" is not a type".as_ptr(),              /* gettext_noop */
        drophint_msg: c"Use DROP TYPE to remove a type.".as_ptr(), /* gettext_noop */
    },
    dropmsgstrings {
        kind: RELKIND_FOREIGN_TABLE as c_char,
        nonexistent_code: ERRCODE_UNDEFINED_OBJECT,
        nonexistent_msg: c"foreign table \"%s\" does not exist".as_ptr(), /* gettext_noop */
        skipping_msg: c"foreign table \"%s\" does not exist, skipping".as_ptr(), /* gettext_noop */
        nota_msg: c"\"%s\" is not a foreign table".as_ptr(),              /* gettext_noop */
        drophint_msg: c"Use DROP FOREIGN TABLE to remove a foreign table.".as_ptr(), /* gettext_noop */
    },
    dropmsgstrings {
        kind: RELKIND_PARTITIONED_TABLE as c_char,
        nonexistent_code: ERRCODE_UNDEFINED_TABLE,
        nonexistent_msg: c"table \"%s\" does not exist".as_ptr(), /* gettext_noop */
        skipping_msg: c"table \"%s\" does not exist, skipping".as_ptr(), /* gettext_noop */
        nota_msg: c"\"%s\" is not a table".as_ptr(),              /* gettext_noop */
        drophint_msg: c"Use DROP TABLE to remove a table.".as_ptr(), /* gettext_noop */
    },
    dropmsgstrings {
        kind: RELKIND_PARTITIONED_INDEX as c_char,
        nonexistent_code: ERRCODE_UNDEFINED_OBJECT,
        nonexistent_msg: c"index \"%s\" does not exist".as_ptr(), /* gettext_noop */
        skipping_msg: c"index \"%s\" does not exist, skipping".as_ptr(), /* gettext_noop */
        nota_msg: c"\"%s\" is not an index".as_ptr(),             /* gettext_noop */
        drophint_msg: c"Use DROP INDEX to remove an index.".as_ptr(), /* gettext_noop */
    },
    dropmsgstrings {
        kind: b'\0' as c_char,
        nonexistent_code: 0,
        nonexistent_msg: null(),
        skipping_msg: null(),
        nota_msg: null(),
        drophint_msg: null(),
    },
];

/* communication between RemoveRelations and RangeVarCallbackForDropRelation */
#[repr(C)]
struct DropRelationCallbackState {
    /* These fields are set by RemoveRelations: */
    expected_relkind: c_char,
    heap_lockmode: LOCKMODE,
    /* These fields are state to track which subsidiary locks are held: */
    heapOid: Oid,
    partParentOid: Oid,
    /* These fields are passed back by RangeVarCallbackForDropRelation: */
    actual_relkind: c_char,
    actual_relpersistence: c_char,
}

const _: () = assert!(size_of::<DropRelationCallbackState>() == 20);
const _: () = assert!(offset_of!(DropRelationCallbackState, expected_relkind) == 0);
const _: () = assert!(offset_of!(DropRelationCallbackState, heap_lockmode) == 4);
const _: () = assert!(offset_of!(DropRelationCallbackState, heapOid) == 8);
const _: () = assert!(offset_of!(DropRelationCallbackState, partParentOid) == 12);
const _: () = assert!(offset_of!(DropRelationCallbackState, actual_relkind) == 16);
const _: () = assert!(offset_of!(DropRelationCallbackState, actual_relpersistence) == 17);

/* Alter table target-type flags for ATSimplePermissions */
/* each #define is a plain int constant */
const ATT_TABLE: c_int = 0x0001;
const ATT_VIEW: c_int = 0x0002;
const ATT_MATVIEW: c_int = 0x0004;
const ATT_INDEX: c_int = 0x0008;
const ATT_COMPOSITE_TYPE: c_int = 0x0010;
const ATT_FOREIGN_TABLE: c_int = 0x0020;
const ATT_PARTITIONED_INDEX: c_int = 0x0040;
const ATT_SEQUENCE: c_int = 0x0080;
const ATT_PARTITIONED_TABLE: c_int = 0x0100;

/*
 * ForeignTruncateInfo
 *
 * Information related to truncation of foreign tables.  This is used for
 * the elements in a hash table. It uses the server OID as lookup key,
 * and includes a per-server list of all foreign tables involved in the
 * truncation.
 */
#[repr(C)]
struct ForeignTruncateInfo {
    serverid: Oid,
    rels: *mut List,
}

const _: () = assert!(size_of::<ForeignTruncateInfo>() == 16);
const _: () = assert!(offset_of!(ForeignTruncateInfo, serverid) == 0);
const _: () = assert!(offset_of!(ForeignTruncateInfo, rels) == 8);

/* Partial or complete FK creation in addFkConstraint() */
/*
 * typedef enum addFkConstraintSides
 *
 * The enumerators are written as constants of the enum's type, which is
 * unsigned int (no enumerator is negative), as bindgen writes C enums.
 */
type addFkConstraintSides = core::ffi::c_uint;
const addFkReferencedSide: addFkConstraintSides = 0;
const addFkReferencingSide: addFkConstraintSides = 1;
const addFkBothSides: addFkConstraintSides = 2;

/*
 * Partition tables are expected to be dropped when the parent partitioned
 * table gets dropped. Hence for partitioning we use AUTO dependency.
 * Otherwise, for regular inheritance use NORMAL dependency.
 */
/*
 * #define child_dependency_type(child_is_partition)	\
 *	((child_is_partition) ? DEPENDENCY_AUTO : DEPENDENCY_NORMAL)
 */
fn child_dependency_type(child_is_partition: bool) -> DependencyType {
    if child_is_partition {
        DEPENDENCY_AUTO
    } else {
        DEPENDENCY_NORMAL
    }
}

/* ----------------------------------------------------------------
 *		DefineRelation
 *				Creates a new relation.
 *
 * stmt carries parsetree information from an ordinary CREATE TABLE statement.
 * The other arguments are used to extend the behavior for other cases:
 * relkind: relkind to assign to the new relation
 * ownerId: if not InvalidOid, use this as the new relation's owner.
 * typaddress: if not null, it's set to the pg_type entry's address.
 * queryString: for error reporting
 *
 * Note that permissions checks are done against current user regardless of
 * ownerId.  A nonzero ownerId is used when someone is creating a relation
 * "on behalf of" someone else, so we still want to see that the current user
 * has permissions to do it.
 *
 * If successful, returns the address of the new relation.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DefineRelation(
    stmt: *mut CreateStmt,
    mut relkind: c_char,
    mut ownerId: Oid,
    typaddress: *mut ObjectAddress,
    queryString: *const c_char,
) -> ObjectAddress {
    pg_func!(DefineRelation);
    /* uninitialized in the C */
    let mut relname: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];
    let namespaceId: Oid;
    let relationId: Oid;
    let mut tablespaceId: Oid;
    let rel: Relation;
    let descriptor: TupleDesc;
    let mut inheritOids: *mut List;
    /* uninitialized in the C; set by MergeAttributes */
    let mut old_constraints: *mut List = NIL;
    /* uninitialized in the C; set by MergeAttributes */
    let mut old_notnulls: *mut List = NIL;
    let mut rawDefaults: *mut List;
    let mut cookedDefaults: *mut List;
    let nncols: *mut List;
    let mut connames: *mut List = NIL;
    let reloptions: Datum;
    let mut listptr: *mut ListCell;
    let mut attnum: AttrNumber;
    let partitioned: bool;
    /* HEAP_RELOPT_NAMESPACES */
    let validnsps: [*const c_char; 2] = [c"toast".as_ptr(), null()];
    let ofTypeId: Oid;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let parentLockmode: LOCKMODE;
    let mut accessMethodId: Oid = InvalidOid;

    /*
     * Truncate relname to appropriate length (probably a waste of time, as
     * parser should have done this already).
     */
    strlcpy(
        relname.as_mut_ptr(),
        (*(*stmt).relation).relname,
        NAMEDATALEN as _,
    );

    /*
     * Check consistency of arguments
     */
    if (*stmt).oncommit != ONCOMMIT_NOOP
        && (*(*stmt).relation).relpersistence != RELPERSISTENCE_TEMP as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TABLE_DEFINITION),
            errmsg!("ON COMMIT can only be used on temporary tables")
        );
    }

    if !(*stmt).partspec.is_null() {
        if relkind != RELKIND_RELATION as c_char {
            elog!(ERROR, "unexpected relkind: %d", relkind as c_int);
        }

        relkind = RELKIND_PARTITIONED_TABLE as c_char;
        partitioned = true;
    } else {
        partitioned = false;
    }

    if relkind == RELKIND_PARTITIONED_TABLE as c_char
        && (*(*stmt).relation).relpersistence == RELPERSISTENCE_UNLOGGED as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("partitioned tables cannot be unlogged")
        );
    }

    /*
     * Look up the namespace in which we are supposed to create the relation,
     * check we have permission to create there, lock it against concurrent
     * drop, and mark stmt->relation as RELPERSISTENCE_TEMP if a temporary
     * namespace is selected.
     */
    namespaceId = RangeVarGetAndCheckCreationNamespace((*stmt).relation, NoLock, null_mut());

    /*
     * Security check: disallow creating temp tables from security-restricted
     * code.  This is needed because calling code might not expect untrusted
     * tables to appear in pg_temp at the front of its search path.
     */
    if (*(*stmt).relation).relpersistence == RELPERSISTENCE_TEMP as c_char
        && InSecurityRestrictedOperation()
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("cannot create temporary table within security-restricted operation")
        );
    }

    /*
     * Determine the lockmode to use when scanning parents.  A self-exclusive
     * lock is needed here.
     *
     * For regular inheritance, if two backends attempt to add children to the
     * same parent simultaneously, and that parent has no pre-existing
     * children, then both will attempt to update the parent's relhassubclass
     * field, leading to a "tuple concurrently updated" error.  Also, this
     * interlocks against a concurrent ANALYZE on the parent table, which
     * might otherwise be attempting to clear the parent's relhassubclass
     * field, if its previous children were recently dropped.
     *
     * If the child table is a partition, then we instead grab an exclusive
     * lock on the parent because its partition descriptor will be changed by
     * addition of the new partition.
     */
    parentLockmode = if !(*stmt).partbound.is_null() {
        AccessExclusiveLock
    } else {
        ShareUpdateExclusiveLock
    };

    /* Determine the list of OIDs of the parents. */
    inheritOids = NIL;
    foreach!(listptr, (*stmt).inhRelations, {
        let rv: *mut RangeVar = *lfirst(listptr) as *mut RangeVar;
        let parentOid: Oid;

        parentOid = RangeVarGetRelid(rv, parentLockmode, false);

        /*
         * Reject duplications in the list of parents.
         */
        if list_member_oid(inheritOids, parentOid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_TABLE),
                errmsg!(
                    "relation \"%s\" would be inherited from more than once",
                    get_rel_name(parentOid)
                )
            );
        }

        inheritOids = lappend_oid(inheritOids, parentOid);
    });

    /*
     * Select tablespace to use: an explicitly indicated one, or (in the case
     * of a partitioned table) the parent's, if it has one.
     */
    if !(*stmt).tablespacename.is_null() {
        tablespaceId = get_tablespace_oid((*stmt).tablespacename, false);

        if partitioned && tablespaceId == MyDatabaseTableSpace {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("cannot specify default tablespace for partitioned relations")
            );
        }
    } else if !(*stmt).partbound.is_null() {
        Assert!(list_length(inheritOids) == 1);
        tablespaceId = get_rel_tablespace(linitial_oid(inheritOids));
    } else {
        tablespaceId = InvalidOid;
    }

    /* still nothing? use the default */
    if !OidIsValid(tablespaceId) {
        tablespaceId = GetDefaultTablespace((*(*stmt).relation).relpersistence, partitioned);
    }

    /* Check permissions except when using database's default */
    if OidIsValid(tablespaceId) && tablespaceId != MyDatabaseTableSpace {
        let aclresult: AclResult;

        aclresult = object_aclcheck(
            TableSpaceRelationId as Oid,
            tablespaceId,
            GetUserId(),
            ACL_CREATE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error(
                aclresult,
                OBJECT_TABLESPACE,
                get_tablespace_name(tablespaceId),
            );
        }
    }

    /* In all cases disallow placing user relations in pg_global */
    if tablespaceId == GLOBALTABLESPACE_OID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("only shared relations can be placed in pg_global tablespace")
        );
    }

    /* Identify user ID that will own the table */
    if !OidIsValid(ownerId) {
        ownerId = GetUserId();
    }

    /*
     * Parse and validate reloptions, if any.
     */
    reloptions = transformRelOptions(
        0 as Datum,
        (*stmt).options,
        null(),
        validnsps.as_ptr(),
        true,
        false,
    );

    match relkind as u8 {
        RELKIND_VIEW => {
            let _ = view_reloptions(reloptions, true);
        }
        RELKIND_PARTITIONED_TABLE => {
            let _ = partitioned_table_reloptions(reloptions, true);
        }
        _ => {
            let _ = heap_reloptions(relkind, reloptions, true);
        }
    }

    if !(*stmt).ofTypename.is_null() {
        let aclresult: AclResult;

        ofTypeId = typenameTypeId(null_mut(), (*stmt).ofTypename);

        aclresult = object_aclcheck(
            TypeRelationId as Oid,
            ofTypeId,
            GetUserId(),
            ACL_USAGE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error_type(aclresult, ofTypeId);
        }
    } else {
        ofTypeId = InvalidOid;
    }

    /*
     * Look up inheritance ancestors and generate relation schema, including
     * inherited attributes.  (Note that stmt->tableElts is destructively
     * modified by MergeAttributes.)
     */
    (*stmt).tableElts = MergeAttributes(
        (*stmt).tableElts,
        inheritOids,
        (*(*stmt).relation).relpersistence,
        !(*stmt).partbound.is_null(),
        &raw mut old_constraints,
        &raw mut old_notnulls,
    );

    /*
     * NB: The defaults and constraints we just inherited are already cooked,
     * so they don't get the USAGE checks that AddRelationNewConstraints()
     * applies to raw ones.  That's intentional: the parent's own catalog
     * entries already depend on those types, so copying them pins nothing
     * new, and creating a child requires owning the parent, anyway.
     */

    /*
     * Create a tuple descriptor from the relation schema.  Note that this
     * deals with column names, types, and in-descriptor NOT NULL flags, but
     * not default values, NOT NULL or CHECK constraints; we handle those
     * below.
     */
    descriptor = BuildDescForRelation((*stmt).tableElts);

    /*
     * Find columns with default values and prepare for insertion of the
     * defaults.  Pre-cooked (that is, inherited) defaults go into a list of
     * CookedConstraint structs that we'll pass to heap_create_with_catalog,
     * while raw defaults go into a list of RawColumnDefault structs that will
     * be processed by AddRelationNewConstraints.  (We can't deal with raw
     * expressions until we can do transformExpr.)
     */
    rawDefaults = NIL;
    cookedDefaults = NIL;
    attnum = 0;

    foreach!(listptr, (*stmt).tableElts, {
        let colDef: *mut ColumnDef = *lfirst(listptr) as *mut ColumnDef;

        /* an AttrNumber; ++ stores the int sum back, wrapping as in C */
        attnum = attnum.wrapping_add(1);
        if !(*colDef).raw_default.is_null() {
            let rawEnt: *mut RawColumnDefault;

            Assert!((*colDef).cooked_default.is_null());

            rawEnt = palloc_object::<RawColumnDefault>();
            (*rawEnt).attnum = attnum;
            (*rawEnt).raw_default = (*colDef).raw_default;
            (*rawEnt).generated = (*colDef).generated;
            rawDefaults = lappend(rawDefaults, rawEnt.cast());
        } else if !(*colDef).cooked_default.is_null() {
            let cooked: *mut CookedConstraint;

            cooked = palloc_object::<CookedConstraint>();
            (*cooked).contype = CONSTR_DEFAULT;
            (*cooked).conoid = InvalidOid; /* until created */
            (*cooked).name = null_mut();
            (*cooked).attnum = attnum;
            (*cooked).expr = (*colDef).cooked_default;
            (*cooked).is_enforced = true;
            (*cooked).skip_validation = false;
            (*cooked).is_local = true; /* not used for defaults */
            (*cooked).inhcount = 0; /* ditto */
            (*cooked).is_no_inherit = false;
            cookedDefaults = lappend(cookedDefaults, cooked.cast());
        }
    });

    TupleDescFinalize(descriptor);

    /*
     * For relations with table AM and partitioned tables, select access
     * method to use: an explicitly indicated one, or (in the case of a
     * partitioned table) the parent's, if it has one.
     */
    if !(*stmt).accessMethod.is_null() {
        Assert!(RELKIND_HAS_TABLE_AM(relkind) || relkind == RELKIND_PARTITIONED_TABLE as c_char);
        accessMethodId = get_table_am_oid((*stmt).accessMethod, false);
    } else if RELKIND_HAS_TABLE_AM(relkind) || relkind == RELKIND_PARTITIONED_TABLE as c_char {
        if !(*stmt).partbound.is_null() {
            Assert!(list_length(inheritOids) == 1);
            accessMethodId = get_rel_relam(linitial_oid(inheritOids));
        }

        if RELKIND_HAS_TABLE_AM(relkind) && !OidIsValid(accessMethodId) {
            accessMethodId = get_table_am_oid(default_table_access_method, false);
        }
    }

    /*
     * Create the relation.  Inherited defaults and CHECK constraints are
     * passed in for immediate handling --- since they don't need parsing,
     * they can be stored immediately.
     */
    relationId = heap_create_with_catalog(
        relname.as_ptr(),
        namespaceId,
        tablespaceId,
        InvalidOid,
        InvalidOid,
        ofTypeId,
        ownerId,
        accessMethodId,
        descriptor,
        list_concat(cookedDefaults, old_constraints),
        relkind,
        (*(*stmt).relation).relpersistence,
        false,
        false,
        (*stmt).oncommit,
        reloptions,
        true,
        allowSystemTableMods,
        false,
        InvalidOid,
        typaddress,
    );

    /*
     * We must bump the command counter to make the newly-created relation
     * tuple visible for opening.
     */
    CommandCounterIncrement();

    /*
     * Open the new relation and acquire exclusive lock on it.  This isn't
     * really necessary for locking out other backends (since they can't see
     * the new rel anyway until we commit), but it keeps the lock manager from
     * complaining about deadlock risks.
     */
    rel = relation_open(relationId, AccessExclusiveLock);

    /*
     * Now add any newly specified column default and generation expressions
     * to the new relation.  These are passed to us in the form of raw
     * parsetrees; we need to transform them to executable expression trees
     * before they can be added. The most convenient way to do that is to
     * apply the parser's transformExpr routine, but transformExpr doesn't
     * work unless we have a pre-existing relation. So, the transformation has
     * to be postponed to this final step of CREATE TABLE.
     *
     * This needs to be before processing the partitioning clauses because
     * those could refer to generated columns.
     */
    if !rawDefaults.is_null() {
        AddRelationNewConstraints(rel, rawDefaults, NIL, true, true, false, queryString);
    }

    /*
     * Make column generation expressions visible for use by partitioning.
     */
    CommandCounterIncrement();

    /* Process and store partition bound, if any. */
    if !(*stmt).partbound.is_null() {
        let bound: *mut PartitionBoundSpec;
        let pstate: *mut ParseState;
        let parentId: Oid = linitial_oid(inheritOids);
        let defaultPartOid: Oid;
        let parent: Relation;
        let mut defaultRel: Relation = null_mut();
        let nsitem: *mut ParseNamespaceItem;

        /* Already have strong enough lock on the parent */
        parent = table_open(parentId, NoLock);

        /*
         * We are going to try to validate the partition bound specification
         * against the partition key of parentRel, so it better have one.
         */
        if (*(*parent).rd_rel).relkind != RELKIND_PARTITIONED_TABLE as c_char {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!("\"%s\" is not partitioned", RelationGetRelationName(parent))
            );
        }

        /*
         * The partition constraint of the default partition depends on the
         * partition bounds of every other partition. It is possible that
         * another backend might be about to execute a query on the default
         * partition table, and that the query relies on previously cached
         * default partition constraints. We must therefore take a table lock
         * strong enough to prevent all queries on the default partition from
         * proceeding until we commit and send out a shared-cache-inval notice
         * that will make them update their index lists.
         *
         * Order of locking: The relation being added won't be visible to
         * other backends until it is committed, hence here in
         * DefineRelation() the order of locking the default partition and the
         * relation being added does not matter. But at all other places we
         * need to lock the default relation before we lock the relation being
         * added or removed i.e. we should take the lock in same order at all
         * the places such that lock parent, lock default partition and then
         * lock the partition so as to avoid a deadlock.
         */
        defaultPartOid = get_default_oid_from_partdesc(RelationGetPartitionDesc(parent, true));
        if OidIsValid(defaultPartOid) {
            defaultRel = table_open(defaultPartOid, AccessExclusiveLock);
        }

        /* Transform the bound values */
        pstate = make_parsestate(null_mut());
        (*pstate).p_sourcetext = queryString;

        /*
         * Add an nsitem containing this relation, so that transformExpr
         * called on partition bound expressions is able to report errors
         * using a proper context.
         */
        nsitem =
            addRangeTableEntryForRelation(pstate, rel, AccessShareLock, null_mut(), false, false);
        addNSItemToQuery(pstate, nsitem, false, true, true);

        bound = transformPartitionBound(pstate, parent, (*stmt).partbound);

        /*
         * Check first that the new partition's bound is valid and does not
         * overlap with any of existing partitions of the parent.
         */
        check_new_partition_bound(relname.as_mut_ptr(), parent, bound, pstate);

        /*
         * If the default partition exists, its partition constraints will
         * change after the addition of this new partition such that it won't
         * allow any row that qualifies for this new partition. So, check that
         * the existing data in the default partition satisfies the constraint
         * as it will exist after adding this partition.
         */
        if OidIsValid(defaultPartOid) {
            check_default_partition_contents(parent, defaultRel, bound);
            /* Keep the lock until commit. */
            table_close(defaultRel, NoLock);
        }

        /* Update the pg_class entry. */
        StorePartitionBound(rel, parent, bound);

        table_close(parent, NoLock);
    }

    /* Store inheritance information for new rel. */
    StoreCatalogInheritance(relationId, inheritOids, !(*stmt).partbound.is_null());

    /*
     * Process the partitioning specification (if any) and store the partition
     * key information into the catalog.
     */
    if partitioned {
        let pstate: *mut ParseState;
        let partnatts: c_int;
        /* uninitialized in the C */
        let mut partattrs: [AttrNumber; PARTITION_MAX_KEYS as usize] =
            [0; PARTITION_MAX_KEYS as usize];
        /* uninitialized in the C */
        let mut partopclass: [Oid; PARTITION_MAX_KEYS as usize] = [0; PARTITION_MAX_KEYS as usize];
        /* uninitialized in the C */
        let mut partcollation: [Oid; PARTITION_MAX_KEYS as usize] =
            [0; PARTITION_MAX_KEYS as usize];
        let mut partexprs: *mut List = NIL;

        pstate = make_parsestate(null_mut());
        (*pstate).p_sourcetext = queryString;

        partnatts = list_length((*(*stmt).partspec).partParams);

        /* Protect fixed-size arrays here and in executor */
        if partnatts > PARTITION_MAX_KEYS {
            ereport!(
                ERROR,
                errcode(ERRCODE_TOO_MANY_COLUMNS),
                errmsg!(
                    "cannot partition using more than %d columns",
                    PARTITION_MAX_KEYS
                )
            );
        }

        /*
         * We need to transform the raw parsetrees corresponding to partition
         * expressions into executable expression trees.  Like column defaults
         * and CHECK constraints, we could not have done the transformation
         * earlier.
         */
        (*stmt).partspec = transformPartitionSpec(rel, (*stmt).partspec);

        ComputePartitionAttrs(
            pstate,
            rel,
            (*(*stmt).partspec).partParams,
            partattrs.as_mut_ptr(),
            &raw mut partexprs,
            partopclass.as_mut_ptr(),
            partcollation.as_mut_ptr(),
            (*(*stmt).partspec).strategy,
        );

        /* the PartitionStrategy and the int are converted to the char and int16 parameters */
        StorePartitionKey(
            rel,
            (*(*stmt).partspec).strategy as c_char,
            partnatts as int16,
            partattrs.as_mut_ptr(),
            partexprs,
            partopclass.as_mut_ptr(),
            partcollation.as_mut_ptr(),
        );

        /* make it all visible */
        CommandCounterIncrement();
    }

    /*
     * If we're creating a partition, create now all the indexes, triggers,
     * FKs defined in the parent.
     *
     * We can't do it earlier, because DefineIndex wants to know the partition
     * key which we just stored.
     */
    if !(*stmt).partbound.is_null() {
        let parentId: Oid = linitial_oid(inheritOids);
        let parent: Relation;
        let idxlist: *mut List;
        let mut cell: *mut ListCell;

        /* Already have strong enough lock on the parent */
        parent = table_open(parentId, NoLock);
        idxlist = RelationGetIndexList(parent);

        /*
         * For each index in the parent table, create one in the partition
         */
        foreach!(cell, idxlist, {
            let idxRel: Relation = index_open(lfirst_oid(cell), AccessShareLock);
            let attmap: *mut AttrMap;
            let idxstmt: *mut IndexStmt;
            /* uninitialized in the C; set by generateClonedIndexStmt */
            let mut constraintOid: Oid = InvalidOid;

            if (*(*rel).rd_rel).relkind == RELKIND_FOREIGN_TABLE as c_char {
                if (*(*idxRel).rd_index).indisunique {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_WRONG_OBJECT_TYPE),
                        errmsg!(
                            "cannot create foreign partition of partitioned table \"%s\"",
                            RelationGetRelationName(parent)
                        ),
                        errdetail!(
                            "Table \"%s\" contains indexes that are unique.",
                            RelationGetRelationName(parent)
                        )
                    );
                } else {
                    index_close(idxRel, AccessShareLock);
                    continue;
                }
            }

            attmap = build_attrmap_by_name(RelationGetDescr(rel), RelationGetDescr(parent), false);
            idxstmt = generateClonedIndexStmt(null_mut(), idxRel, attmap, &raw mut constraintOid);
            DefineIndex(
                null_mut(),
                RelationGetRelid(rel),
                idxstmt,
                InvalidOid,
                RelationGetRelid(idxRel),
                constraintOid,
                -1,
                false,
                false,
                false,
                false,
                false,
            );

            index_close(idxRel, AccessShareLock);
        });

        list_free(idxlist);

        /*
         * If there are any row-level triggers, clone them to the new
         * partition.
         */
        if !(*parent).trigdesc.is_null() {
            CloneRowTriggersToPartition(parent, rel);
        }

        /*
         * And foreign keys too.  Note that because we're freshly creating the
         * table, there is no need to verify these new constraints.
         */
        CloneForeignKeyConstraints(null_mut(), parent, rel);

        table_close(parent, NoLock);
    }

    /*
     * Now add any newly specified CHECK constraints to the new relation. Same
     * as for defaults above, but these need to come after partitioning is set
     * up.  We save the constraint names that were used, to avoid dupes below.
     */
    if !(*stmt).constraints.is_null() {
        let conlist: *mut List;

        conlist = AddRelationNewConstraints(
            rel,
            NIL,
            (*stmt).constraints,
            true,
            true,
            false,
            queryString,
        );
        foreach_ptr!(CookedConstraint, cons, cons__state, conlist, {
            if !(*cons).name.is_null() {
                connames = lappend(connames, (*cons).name.cast());
            }
        });
    }

    /*
     * Finally, merge the not-null constraints that are declared directly with
     * those that come from parent relations (making sure to count inheritance
     * appropriately for each), create them, and set the attnotnull flag on
     * columns that don't yet have it.
     */
    nncols = AddRelationNotNullConstraints(rel, (*stmt).nnconstraints, old_notnulls, connames);
    foreach_int!(attrnum, attrnum__state, nncols, {
        /* the int is converted to the AttrNumber parameter */
        set_attnotnull(null_mut(), rel, attrnum as AttrNumber, false);
    });

    ObjectAddressSet(&raw mut address, RelationRelationId as Oid, relationId);

    /*
     * Clean up.  We keep lock on new relation (although it shouldn't be
     * visible to anyone else anyway, until commit).
     */
    relation_close(rel, NoLock);

    address
}

/*
 * BuildDescForRelation
 *
 * Given a list of ColumnDef nodes, build a TupleDesc.
 *
 * Note: This is only for the limited purpose of table and view creation.  Not
 * everything is filled in.  A real tuple descriptor should be obtained from
 * the relcache.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BuildDescForRelation(columns: *const List) -> TupleDesc {
    pg_func!(BuildDescForRelation);
    let natts: c_int;
    let mut attnum: AttrNumber;
    let mut l: *mut ListCell;
    let desc: TupleDesc;
    let mut attname: *mut c_char;
    /* uninitialized in the C; set by typenameTypeIdAndMod */
    let mut atttypid: Oid = InvalidOid;
    /* uninitialized in the C; set by typenameTypeIdAndMod */
    let mut atttypmod: int32 = 0;
    let mut attcollation: Oid;
    let mut attdim: c_int;

    /*
     * allocate a new tuple descriptor
     */
    natts = list_length(columns);
    desc = CreateTemplateTupleDesc(natts);

    attnum = 0;

    foreach!(l, columns.cast_mut(), {
        let entry: *mut ColumnDef = *lfirst(l) as *mut ColumnDef;
        let aclresult: AclResult;
        let att: Form_pg_attribute;

        /*
         * for each entry in the list, get the name and type information from
         * the list and have TupleDescInitEntry fill in the attribute
         * information we need.
         */
        /* an AttrNumber; ++ stores the int sum back, wrapping as in C */
        attnum = attnum.wrapping_add(1);

        attname = (*entry).colname;
        typenameTypeIdAndMod(
            null_mut(),
            (*entry).typeName,
            &raw mut atttypid,
            &raw mut atttypmod,
        );

        aclresult = object_aclcheck(
            TypeRelationId as Oid,
            atttypid,
            GetUserId(),
            ACL_USAGE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error_type(aclresult, atttypid);
        }

        attcollation = GetColumnDefCollation(null_mut(), entry, atttypid);
        attdim = list_length((*(*entry).typeName).arrayBounds);
        if attdim > PG_INT16_MAX {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!("too many array dimensions")
            );
        }

        if (*(*entry).typeName).setof {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!("column \"%s\" cannot be declared SETOF", attname)
            );
        }

        TupleDescInitEntry(desc, attnum, attname, atttypid, atttypmod, attdim);
        att = TupleDescAttr(desc, attnum as c_int - 1);

        /* Override TupleDescInitEntry's settings as requested */
        TupleDescInitEntryCollation(desc, attnum, attcollation);

        /* Fill in additional stuff not handled by TupleDescInitEntry */
        (*att).attnotnull = (*entry).is_not_null;
        (*att).attislocal = (*entry).is_local;
        (*att).attinhcount = (*entry).inhcount;
        (*att).attidentity = (*entry).identity;
        (*att).attgenerated = (*entry).generated;
        (*att).attcompression = GetAttributeCompression((*att).atttypid, (*entry).compression);
        if (*entry).storage != 0 {
            (*att).attstorage = (*entry).storage;
        } else if !(*entry).storage_name.is_null() {
            (*att).attstorage = GetAttributeStorage((*att).atttypid, (*entry).storage_name);
        }

        populate_compact_attribute(desc, attnum as c_int - 1);
    });

    TupleDescFinalize(desc);

    desc
}

/*
 * Emit the right error or warning message for a "DROP" command issued on a
 * non-existent relation
 */
unsafe fn DropErrorMsgNonExistent(rel: *mut RangeVar, rightkind: c_char, missing_ok: bool) {
    pg_func!(DropErrorMsgNonExistent);
    let mut rentry: *const dropmsgstrings;

    if !(*rel).schemaname.is_null() && !OidIsValid(LookupNamespaceNoError((*rel).schemaname)) {
        if !missing_ok {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_SCHEMA),
                errmsg!("schema \"%s\" does not exist", (*rel).schemaname)
            );
        } else {
            ereport!(
                NOTICE,
                errmsg!("schema \"%s\" does not exist, skipping", (*rel).schemaname)
            );
        }
        return;
    }

    /*
     * The formats come from dropmsgstringarray, so errmsg() is called
     * directly: errmsg! takes only a literal.  Every nonexistent_msg and
     * skipping_msg of the table has one %s, matching rel->relname.
     */
    rentry = dropmsgstringarray.as_ptr();
    while (*rentry).kind != b'\0' as c_char {
        if (*rentry).kind == rightkind {
            if !missing_ok {
                ereport!(
                    ERROR,
                    errcode((*rentry).nonexistent_code),
                    errmsg((*rentry).nonexistent_msg, (*rel).relname)
                );
            } else {
                ereport!(NOTICE, errmsg((*rentry).skipping_msg, (*rel).relname));
                break;
            }
        }
        /* the table ends with a '\0' kind, so this stays inside it */
        rentry = rentry.add(1);
    }

    Assert!((*rentry).kind != b'\0' as c_char); /* Should be impossible */
}

/*
 * Emit the right error message for a "DROP" command issued on a
 * relation of the wrong type
 */
unsafe fn DropErrorMsgWrongType(relname: *const c_char, wrongkind: c_char, rightkind: c_char) {
    pg_func!(DropErrorMsgWrongType);
    let mut rentry: *const dropmsgstrings;
    let mut wentry: *const dropmsgstrings;

    rentry = dropmsgstringarray.as_ptr();
    while (*rentry).kind != b'\0' as c_char {
        if (*rentry).kind == rightkind {
            break;
        }
        rentry = rentry.add(1);
    }
    Assert!((*rentry).kind != b'\0' as c_char);

    wentry = dropmsgstringarray.as_ptr();
    while (*wentry).kind != b'\0' as c_char {
        if (*wentry).kind == wrongkind {
            break;
        }
        wentry = wentry.add(1);
    }
    /* wrongkind could be something we don't have in our table... */

    /*
     * The format comes from dropmsgstringarray, so errmsg() is called
     * directly: errmsg! takes only a literal.  Every nota_msg of the table
     * has one %s, matching relname.
     */
    ereport!(
        ERROR,
        errcode(ERRCODE_WRONG_OBJECT_TYPE),
        errmsg((*rentry).nota_msg, relname),
        if (*wentry).kind != b'\0' as c_char {
            errhint!("%s", gettext((*wentry).drophint_msg))
        } else {
            0
        }
    );
}

/*
 * RemoveRelations
 *		Implements DROP TABLE, DROP INDEX, DROP SEQUENCE, DROP VIEW,
 *		DROP MATERIALIZED VIEW, DROP FOREIGN TABLE
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemoveRelations(drop: *mut DropStmt) {
    pg_func!(RemoveRelations);
    let objects: *mut ObjectAddresses;
    let relkind: c_char;
    let mut cell: *mut ListCell;
    let mut flags: c_int = 0;
    let mut lockmode: LOCKMODE = AccessExclusiveLock;

    /* DROP CONCURRENTLY uses a weaker lock, and has some restrictions */
    if (*drop).concurrent {
        /*
         * Note that for temporary relations this lock may get upgraded later
         * on, but as no other session can access a temporary relation, this
         * is actually fine.
         */
        lockmode = ShareUpdateExclusiveLock;
        Assert!((*drop).removeType == OBJECT_INDEX);
        if list_length((*drop).objects) != 1 {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("DROP INDEX CONCURRENTLY does not support dropping multiple objects")
            );
        }
        if (*drop).behavior == DROP_CASCADE {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("DROP INDEX CONCURRENTLY does not support CASCADE")
            );
        }
    }

    /*
     * First we identify all the relations, then we delete them in a single
     * performMultipleDeletions() call.  This is to avoid unwanted DROP
     * RESTRICT errors if one of the relations depends on another.
     */

    /* Determine required relkind */
    match (*drop).removeType {
        OBJECT_TABLE => {
            relkind = RELKIND_RELATION as c_char;
        }

        OBJECT_INDEX => {
            relkind = RELKIND_INDEX as c_char;
        }

        OBJECT_SEQUENCE => {
            relkind = RELKIND_SEQUENCE as c_char;
        }

        OBJECT_VIEW => {
            relkind = RELKIND_VIEW as c_char;
        }

        OBJECT_MATVIEW => {
            relkind = RELKIND_MATVIEW as c_char;
        }

        OBJECT_FOREIGN_TABLE => {
            relkind = RELKIND_FOREIGN_TABLE as c_char;
        }

        _ => {
            elog!(
                ERROR,
                "unrecognized drop object type: %d",
                (*drop).removeType as c_int
            );
            /* relkind = 0; keep compiler quiet: unreachable after elog(ERROR) */
        }
    }

    /* Lock and validate each relation; build a list of object addresses */
    objects = new_object_addresses();

    foreach!(cell, (*drop).objects, {
        let rel: *mut RangeVar = makeRangeVarFromNameList(*lfirst(cell) as *mut List);
        let relOid: Oid;
        /* uninitialized in the C */
        let mut obj: ObjectAddress = ObjectAddress {
            classId: 0,
            objectId: 0,
            objectSubId: 0,
        };
        /* uninitialized in the C */
        let mut state: DropRelationCallbackState = DropRelationCallbackState {
            expected_relkind: 0,
            heap_lockmode: 0,
            heapOid: 0,
            partParentOid: 0,
            actual_relkind: 0,
            actual_relpersistence: 0,
        };

        /*
         * These next few steps are a great deal like relation_openrv, but we
         * don't bother building a relcache entry since we don't need it.
         *
         * Check for shared-cache-inval messages before trying to access the
         * relation.  This is needed to cover the case where the name
         * identifies a rel that has been dropped and recreated since the
         * start of our transaction: if we don't flush the old syscache entry,
         * then we'll latch onto that entry and suffer an error later.
         */
        AcceptInvalidationMessages();

        /* Look up the appropriate relation using namespace search. */
        state.expected_relkind = relkind;
        state.heap_lockmode = if (*drop).concurrent {
            ShareUpdateExclusiveLock
        } else {
            AccessExclusiveLock
        };
        /* We must initialize these fields to show that no locks are held: */
        state.heapOid = InvalidOid;
        state.partParentOid = InvalidOid;

        relOid = RangeVarGetRelidExtended(
            rel,
            lockmode,
            RVR_MISSING_OK as uint32,
            Some(RangeVarCallbackForDropRelation),
            (&raw mut state).cast::<c_void>(),
        );

        /* Not there? */
        if !OidIsValid(relOid) {
            DropErrorMsgNonExistent(rel, relkind, (*drop).missing_ok);
            continue;
        }

        /*
         * Decide if concurrent mode needs to be used here or not.  The
         * callback retrieved the rel's persistence for us.
         */
        if (*drop).concurrent && state.actual_relpersistence != RELPERSISTENCE_TEMP as c_char {
            Assert!(list_length((*drop).objects) == 1 && (*drop).removeType == OBJECT_INDEX);
            flags |= PERFORM_DELETION_CONCURRENTLY;
        }

        /*
         * Concurrent index drop cannot be used with partitioned indexes,
         * either.
         */
        if (flags & PERFORM_DELETION_CONCURRENTLY) != 0
            && state.actual_relkind == RELKIND_PARTITIONED_INDEX as c_char
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "cannot drop partitioned index \"%s\" concurrently",
                    (*rel).relname
                )
            );
        }

        /*
         * If we're told to drop a partitioned index, we must acquire lock on
         * all the children of its parent partitioned table before proceeding.
         * Otherwise we'd try to lock the child index partitions before their
         * tables, leading to potential deadlock against other sessions that
         * will lock those objects in the other order.
         */
        if state.actual_relkind == RELKIND_PARTITIONED_INDEX as c_char {
            let _ = find_all_inheritors(state.heapOid, state.heap_lockmode, null_mut());
        }

        /* OK, we're ready to delete this one */
        obj.classId = RelationRelationId as Oid;
        obj.objectId = relOid;
        obj.objectSubId = 0;

        add_exact_object_address(&raw const obj, objects);
    });

    performMultipleDeletions(objects, (*drop).behavior, flags);

    free_object_addresses(objects);
}

/*
 * Before acquiring a table lock, check whether we have sufficient rights.
 * In the case of DROP INDEX, also try to lock the table before the index.
 * Also, if the table to be dropped is a partition, we try to lock the parent
 * first.
 */
unsafe extern "C" fn RangeVarCallbackForDropRelation(
    rel: *const RangeVar,
    relOid: Oid,
    oldRelOid: Oid,
    arg: *mut c_void,
) {
    pg_func!(RangeVarCallbackForDropRelation);
    let tuple: HeapTuple;
    let state: *mut DropRelationCallbackState;
    let expected_relkind: c_char;
    let is_partition: bool;
    let classform: Form_pg_class;
    let heap_lockmode: LOCKMODE;
    let mut invalid_system_index: bool = false;

    state = arg as *mut DropRelationCallbackState;
    heap_lockmode = (*state).heap_lockmode;

    /*
     * If we previously locked some other index's heap, and the name we're
     * looking up no longer refers to that relation, release the now-useless
     * lock.
     */
    if relOid != oldRelOid && OidIsValid((*state).heapOid) {
        UnlockRelationOid((*state).heapOid, heap_lockmode);
        (*state).heapOid = InvalidOid;
    }

    /*
     * Similarly, if we previously locked some other partition's heap, and the
     * name we're looking up no longer refers to that relation, release the
     * now-useless lock.
     */
    if relOid != oldRelOid && OidIsValid((*state).partParentOid) {
        UnlockRelationOid((*state).partParentOid, AccessExclusiveLock);
        (*state).partParentOid = InvalidOid;
    }

    /* Didn't find a relation, so no need for locking or permission checks. */
    if !OidIsValid(relOid) {
        return;
    }

    tuple = SearchSysCache1(RELOID, ObjectIdGetDatum(relOid));
    if !HeapTupleIsValid(tuple) {
        return; /* concurrently dropped, so nothing to do */
    }
    classform = GETSTRUCT(tuple) as Form_pg_class;
    is_partition = (*classform).relispartition;

    /* Pass back some data to save lookups in RemoveRelations */
    (*state).actual_relkind = (*classform).relkind;
    (*state).actual_relpersistence = (*classform).relpersistence;

    /*
     * Both RELKIND_RELATION and RELKIND_PARTITIONED_TABLE are OBJECT_TABLE,
     * but RemoveRelations() can only pass one relkind for a given relation.
     * It chooses RELKIND_RELATION for both regular and partitioned tables.
     * That means we must be careful before giving the wrong type error when
     * the relation is RELKIND_PARTITIONED_TABLE.  An equivalent problem
     * exists with indexes.
     */
    if (*classform).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        expected_relkind = RELKIND_RELATION as c_char;
    } else if (*classform).relkind == RELKIND_PARTITIONED_INDEX as c_char {
        expected_relkind = RELKIND_INDEX as c_char;
    } else {
        expected_relkind = (*classform).relkind;
    }

    if (*state).expected_relkind != expected_relkind {
        DropErrorMsgWrongType(
            (*rel).relname,
            (*classform).relkind,
            (*state).expected_relkind,
        );
    }

    /* Allow DROP to either table owner or schema owner */
    if !object_ownercheck(RelationRelationId as Oid, relOid, GetUserId())
        && !object_ownercheck(
            NamespaceRelationId as Oid,
            (*classform).relnamespace,
            GetUserId(),
        )
    {
        aclcheck_error(
            ACLCHECK_NOT_OWNER,
            get_relkind_objtype((*classform).relkind),
            (*rel).relname,
        );
    }

    /*
     * Check the case of a system index that might have been invalidated by a
     * failed concurrent process and allow its drop. For the time being, this
     * only concerns indexes of toast relations that became invalid during a
     * REINDEX CONCURRENTLY process.
     */
    if IsSystemClass(relOid, classform) && (*classform).relkind == RELKIND_INDEX as c_char {
        let locTuple: HeapTuple;
        let indexform: Form_pg_index;
        let indisvalid: bool;

        locTuple = SearchSysCache1(INDEXRELID, ObjectIdGetDatum(relOid));
        if !HeapTupleIsValid(locTuple) {
            ReleaseSysCache(tuple);
            return;
        }

        indexform = GETSTRUCT(locTuple) as Form_pg_index;
        indisvalid = (*indexform).indisvalid;
        ReleaseSysCache(locTuple);

        /* Mark object as being an invalid index of system catalogs */
        if !indisvalid {
            invalid_system_index = true;
        }
    }

    /* In the case of an invalid index, it is fine to bypass this check */
    if !invalid_system_index && !allowSystemTableMods && IsSystemClass(relOid, classform) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!(
                "permission denied: \"%s\" is a system catalog",
                (*rel).relname
            )
        );
    }

    ReleaseSysCache(tuple);

    /*
     * In DROP INDEX, attempt to acquire lock on the parent table before
     * locking the index.  index_drop() will need this anyway, and since
     * regular queries lock tables before their indexes, we risk deadlock if
     * we do it the other way around.  No error if we don't find a pg_index
     * entry, though --- the relation may have been dropped.  Note that this
     * code will execute for either plain or partitioned indexes.
     */
    if expected_relkind == RELKIND_INDEX as c_char && relOid != oldRelOid {
        (*state).heapOid = IndexGetRelation(relOid, true);
        if OidIsValid((*state).heapOid) {
            LockRelationOid((*state).heapOid, heap_lockmode);
        }
    }

    /*
     * Similarly, if the relation is a partition, we must acquire lock on its
     * parent before locking the partition.  That's because queries lock the
     * parent before its partitions, so we risk deadlock if we do it the other
     * way around.
     */
    if is_partition && relOid != oldRelOid {
        (*state).partParentOid = get_partition_parent(relOid, true);
        if OidIsValid((*state).partParentOid) {
            LockRelationOid((*state).partParentOid, AccessExclusiveLock);
        }
    }
}

/*
 * ExecuteTruncate
 *		Executes a TRUNCATE command.
 *
 * This is a multi-relation truncate.  We first open and grab exclusive
 * lock on all relations involved, checking permissions and otherwise
 * verifying that the relation is OK for truncation.  Note that if relations
 * are foreign tables, at this stage, we have not yet checked that their
 * foreign data in external data sources are OK for truncation.  These are
 * checked when foreign data are actually truncated later.  In CASCADE mode,
 * relations having FK references to the targeted relations are automatically
 * added to the group; in RESTRICT mode, we check that all FK references are
 * internal to the group that's being truncated.  Finally all the relations
 * are truncated and reindexed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecuteTruncate(stmt: *mut TruncateStmt) {
    pg_func!(ExecuteTruncate);
    let mut rels: *mut List = NIL;
    let mut relids: *mut List = NIL;
    let mut relids_logged: *mut List = NIL;
    let mut cell: *mut ListCell;

    /*
     * Open, exclusive-lock, and check all the explicitly-specified relations
     */
    foreach!(cell, (*stmt).relations, {
        let rv: *mut RangeVar = *lfirst(cell) as *mut RangeVar;
        let mut rel: Relation;
        let recurse: bool = (*rv).inh;
        let myrelid: Oid;
        let lockmode: LOCKMODE = AccessExclusiveLock;

        myrelid = RangeVarGetRelidExtended(
            rv,
            lockmode,
            0,
            Some(RangeVarCallbackForTruncate),
            null_mut(),
        );

        /* don't throw error for "TRUNCATE foo, foo" */
        if list_member_oid(relids, myrelid) {
            continue;
        }

        /* open the relation, we already hold a lock on it */
        rel = table_open(myrelid, NoLock);

        /*
         * RangeVarGetRelidExtended() has done most checks with its callback,
         * but other checks with the now-opened Relation remain.
         */
        truncate_check_activity(rel);

        rels = lappend(rels, rel.cast());
        relids = lappend_oid(relids, myrelid);

        /* Log this relation only if needed for logical decoding */
        if RelationIsLogicallyLogged(rel) {
            relids_logged = lappend_oid(relids_logged, myrelid);
        }

        if recurse {
            let mut child: *mut ListCell;
            let children: *mut List;

            children = find_all_inheritors(myrelid, lockmode, null_mut());

            foreach!(child, children, {
                let childrelid: Oid = lfirst_oid(child);

                if list_member_oid(relids, childrelid) {
                    continue;
                }

                /* find_all_inheritors already got lock */
                rel = table_open(childrelid, NoLock);

                /*
                 * It is possible that the parent table has children that are
                 * temp tables of other backends.  We cannot safely access
                 * such tables (because of buffering issues), and the best
                 * thing to do is to silently ignore them.  Note that this
                 * check is the same as one of the checks done in
                 * truncate_check_activity() called below, still it is kept
                 * here for simplicity.
                 */
                if RELATION_IS_OTHER_TEMP(rel) {
                    table_close(rel, lockmode);
                    continue;
                }

                /*
                 * Inherited TRUNCATE commands perform access permission
                 * checks on the parent table only. So we skip checking the
                 * children's permissions and don't call
                 * truncate_check_perms() here.
                 */
                truncate_check_rel(RelationGetRelid(rel), (*rel).rd_rel);
                truncate_check_activity(rel);

                rels = lappend(rels, rel.cast());
                relids = lappend_oid(relids, childrelid);

                /* Log this relation only if needed for logical decoding */
                if RelationIsLogicallyLogged(rel) {
                    relids_logged = lappend_oid(relids_logged, childrelid);
                }
            });
        } else if (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("cannot truncate only a partitioned table"),
                errhint!(
                    "Do not specify the ONLY keyword, or use TRUNCATE ONLY on the partitions directly."
                )
            );
        }
    });

    ExecuteTruncateGuts(
        rels,
        relids,
        relids_logged,
        (*stmt).behavior,
        (*stmt).restart_seqs,
        false,
    );

    /* And close the rels */
    foreach!(cell, rels, {
        let rel: Relation = *lfirst(cell) as Relation;

        table_close(rel, NoLock);
    });
}

/*
 * ExecuteTruncateGuts
 *
 * Internal implementation of TRUNCATE.  This is called by the actual TRUNCATE
 * command (see above) as well as replication subscribers that execute a
 * replicated TRUNCATE action.
 *
 * explicit_rels is the list of Relations to truncate that the command
 * specified.  relids is the list of Oids corresponding to explicit_rels.
 * relids_logged is the list of Oids (a subset of relids) that require
 * WAL-logging.  This is all a bit redundant, but the existing callers have
 * this information handy in this form.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecuteTruncateGuts(
    explicit_rels: *mut List,
    mut relids: *mut List,
    mut relids_logged: *mut List,
    behavior: DropBehavior,
    restart_seqs: bool,
    run_as_table_owner: bool,
) {
    pg_func!(ExecuteTruncateGuts);
    let mut rels: *mut List;
    let mut seq_relids: *mut List = NIL;
    let mut ft_htab: *mut HTAB = null_mut();
    let estate: *mut EState;
    let resultRelInfos: *mut ResultRelInfo;
    let mut resultRelInfo: *mut ResultRelInfo;
    let mySubid: SubTransactionId;
    let mut cell: *mut ListCell;
    let logrelids: *mut Oid;

    /*
     * Check the explicitly-specified relations.
     *
     * In CASCADE mode, suck in all referencing relations as well.  This
     * requires multiple iterations to find indirectly-dependent relations. At
     * each phase, we need to exclusive-lock new rels before looking for their
     * dependencies, else we might miss something.  Also, we check each rel as
     * soon as we open it, to avoid a faux pas such as holding lock for a long
     * time on a rel we have no permissions for.
     */
    rels = list_copy(explicit_rels);
    if behavior == DROP_CASCADE {
        loop {
            let newrelids: *mut List;

            newrelids = heap_truncate_find_FKs(relids);
            if newrelids == NIL {
                break; /* nothing else to add */
            }

            foreach!(cell, newrelids, {
                let relid: Oid = lfirst_oid(cell);
                let rel: Relation;

                rel = table_open(relid, AccessExclusiveLock);
                ereport!(
                    NOTICE,
                    errmsg!(
                        "truncate cascades to table \"%s\"",
                        RelationGetRelationName(rel)
                    )
                );
                truncate_check_rel(relid, (*rel).rd_rel);
                truncate_check_perms(relid, (*rel).rd_rel);
                truncate_check_activity(rel);
                rels = lappend(rels, rel.cast());
                relids = lappend_oid(relids, relid);

                /* Log this relation only if needed for logical decoding */
                if RelationIsLogicallyLogged(rel) {
                    relids_logged = lappend_oid(relids_logged, relid);
                }
            });
        }
    }

    /*
     * Check foreign key references.  In CASCADE mode, this should be
     * unnecessary since we just pulled in all the references; but as a
     * cross-check, do it anyway if in an Assert-enabled build.
     */
    if ASSERT_CHECKING {
        /* #ifdef USE_ASSERT_CHECKING */
        heap_truncate_check_FKs(rels, false);
    } else {
        /* #else */
        if behavior == DROP_RESTRICT {
            heap_truncate_check_FKs(rels, false);
        }
    }

    /*
     * If we are asked to restart sequences, find all the sequences, lock them
     * (we need AccessExclusiveLock for ResetSequence), and check permissions.
     * We want to do this early since it's pointless to do all the truncation
     * work only to fail on sequence permissions.
     */
    if restart_seqs {
        foreach!(cell, rels, {
            let rel: Relation = *lfirst(cell) as Relation;
            let seqlist: *mut List = getOwnedSequences(RelationGetRelid(rel));
            let mut seqcell: *mut ListCell;

            foreach!(seqcell, seqlist, {
                let seq_relid: Oid = lfirst_oid(seqcell);
                let seq_rel: Relation;

                seq_rel = relation_open(seq_relid, AccessExclusiveLock);

                /* This check must match AlterSequence! */
                if !object_ownercheck(RelationRelationId as Oid, seq_relid, GetUserId()) {
                    aclcheck_error(
                        ACLCHECK_NOT_OWNER,
                        OBJECT_SEQUENCE,
                        RelationGetRelationName(seq_rel),
                    );
                }

                seq_relids = lappend_oid(seq_relids, seq_relid);

                relation_close(seq_rel, NoLock);
            });
        });
    }

    /* Prepare to catch AFTER triggers. */
    AfterTriggerBeginQuery();

    /*
     * To fire triggers, we'll need an EState as well as a ResultRelInfo for
     * each relation.  We don't need to call ExecOpenIndices, though.
     *
     * We put the ResultRelInfos in the es_opened_result_relations list, even
     * though we don't have a range table and don't populate the
     * es_result_relations array.  That's a bit bogus, but it's enough to make
     * ExecGetTriggerResultRel() find them.
     */
    estate = CreateExecutorState();
    /* int * size_t, computed in size_t */
    resultRelInfos = palloc((list_length(rels) as Size).wrapping_mul(size_of::<ResultRelInfo>()))
        as *mut ResultRelInfo;
    resultRelInfo = resultRelInfos;
    foreach!(cell, rels, {
        let rel: Relation = *lfirst(cell) as Relation;

        InitResultRelInfo(
            resultRelInfo,
            rel,
            0, /* dummy rangetable index */
            null_mut(),
            0,
        );
        (*estate).es_opened_result_relations =
            lappend((*estate).es_opened_result_relations, resultRelInfo.cast());
        resultRelInfo = resultRelInfo.add(1);
    });

    /*
     * Process all BEFORE STATEMENT TRUNCATE triggers before we begin
     * truncating (this is because one of them might throw an error). Also, if
     * we were to allow them to prevent statement execution, that would need
     * to be handled here.
     */
    resultRelInfo = resultRelInfos;
    foreach!(cell, rels, {
        let mut ucxt: MaybeUninit<UserContext> = MaybeUninit::uninit();

        if run_as_table_owner {
            SwitchToUntrustedUser(
                (*(*(*resultRelInfo).ri_RelationDesc).rd_rel).relowner,
                ucxt.as_mut_ptr(),
            );
        }
        ExecBSTruncateTriggers(estate, resultRelInfo);
        if run_as_table_owner {
            RestoreUserContext(ucxt.as_mut_ptr());
        }
        resultRelInfo = resultRelInfo.add(1);
    });

    /*
     * OK, truncate each table.
     */
    mySubid = GetCurrentSubTransactionId();

    foreach!(cell, rels, {
        let rel: Relation = *lfirst(cell) as Relation;

        /* Skip partitioned tables as there is nothing to do */
        if (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
            continue;
        }

        /*
         * Build the lists of foreign tables belonging to each foreign server
         * and pass each list to the foreign data wrapper's callback function,
         * so that each server can truncate its all foreign tables in bulk.
         * Each list is saved as a single entry in a hash table that uses the
         * server OID as lookup key.
         */
        if (*(*rel).rd_rel).relkind == RELKIND_FOREIGN_TABLE as c_char {
            let serverid: Oid = GetForeignServerIdByRelId(RelationGetRelid(rel));
            /* uninitialized in the C; set by hash_search */
            let mut found: bool = false;
            let ft_info: *mut ForeignTruncateInfo;

            /* First time through, initialize hashtable for foreign tables */
            if ft_htab.is_null() {
                /* uninitialized in the C; zeroed by the memset below */
                let mut hctl: MaybeUninit<HASHCTL> = MaybeUninit::uninit();

                memset(hctl.as_mut_ptr().cast::<c_void>(), 0, size_of::<HASHCTL>());
                (*hctl.as_mut_ptr()).keysize = size_of::<Oid>();
                (*hctl.as_mut_ptr()).entrysize = size_of::<ForeignTruncateInfo>();
                (*hctl.as_mut_ptr()).hcxt = CurrentMemoryContext;

                ft_htab = hash_create(
                    c"TRUNCATE for Foreign Tables".as_ptr(),
                    32, /* start small and extend */
                    hctl.as_ptr(),
                    HASH_ELEM | HASH_BLOBS | HASH_CONTEXT,
                );
            }

            /* Find or create cached entry for the foreign table */
            ft_info = hash_search(
                ft_htab,
                (&raw const serverid).cast::<c_void>(),
                HASH_ENTER,
                &raw mut found,
            ) as *mut ForeignTruncateInfo;
            if !found {
                (*ft_info).rels = NIL;
            }

            /*
             * Save the foreign table in the entry of the server that the
             * foreign table belongs to.
             */
            (*ft_info).rels = lappend((*ft_info).rels, rel.cast());
            continue;
        }

        /*
         * Normally, we need a transaction-safe truncation here.  However, if
         * the table was either created in the current (sub)transaction or has
         * a new relfilenumber in the current (sub)transaction, then we can
         * just truncate it in-place, because a rollback would cause the whole
         * table or the current physical file to be thrown away anyway.
         */
        if (*rel).rd_createSubid == mySubid || (*rel).rd_newRelfilelocatorSubid == mySubid {
            /* Immediate, non-rollbackable truncation is OK */
            heap_truncate_one_rel(rel);
        } else {
            let heap_relid: Oid;
            let toast_relid: Oid;
            let reindex_params: ReindexParams = ReindexParams {
                options: 0,
                tablespaceOid: 0,
            };

            /*
             * This effectively deletes all rows in the table, and may be done
             * in a serializable transaction.  In that case we must record a
             * rw-conflict in to this transaction from each transaction
             * holding a predicate lock on the table.
             */
            CheckTableForSerializableConflictIn(rel);

            /*
             * Need the full transaction-safe pushups.
             *
             * Create a new empty storage file for the relation, and assign it
             * as the relfilenumber value. The old storage file is scheduled
             * for deletion at commit.
             */
            RelationSetNewRelfilenumber(rel, (*(*rel).rd_rel).relpersistence);

            heap_relid = RelationGetRelid(rel);

            /*
             * The same for the toast table, if any.
             */
            toast_relid = (*(*rel).rd_rel).reltoastrelid;
            if OidIsValid(toast_relid) {
                let toastrel: Relation = relation_open(toast_relid, AccessExclusiveLock);

                RelationSetNewRelfilenumber(toastrel, (*(*toastrel).rd_rel).relpersistence);
                table_close(toastrel, NoLock);
            }

            /*
             * Reconstruct the indexes to match, and we're done.
             */
            let _ = reindex_relation(
                null(),
                heap_relid,
                REINDEX_REL_PROCESS_TOAST,
                &raw const reindex_params,
            );
        }

        pgstat_count_truncate(rel);
    });

    /* Now go through the hash table, and truncate foreign tables */
    if !ft_htab.is_null() {
        /* uninitialized in the C; the body assigns it before reading it */
        let mut ft_info: *mut ForeignTruncateInfo = null_mut();
        /* uninitialized in the C; filled in by hash_seq_init */
        let mut seq: HASH_SEQ_STATUS = core::mem::zeroed();

        hash_seq_init(&raw mut seq, ft_htab);

        /*
         * The body writes ft_info, and seq through hash_seq_search(), which is
         * given a raw pointer; neither is read after the block.
         */
        let mut pg_try = PG_TRY(|| {
            loop {
                ft_info = hash_seq_search(&raw mut seq) as *mut ForeignTruncateInfo;
                if ft_info.is_null() {
                    break;
                }
                let routine: *mut FdwRoutine = GetFdwRoutineByServerId((*ft_info).serverid);

                /* truncate_check_rel() has checked that already */
                Assert!((*routine).ExecForeignTruncate.is_some());

                (*routine).ExecForeignTruncate.unwrap_unchecked()(
                    (*ft_info).rels,
                    behavior,
                    restart_seqs,
                );
            }
        });
        PG_FINALLY(&mut pg_try);
        {
            hash_destroy(ft_htab);
        }
        PG_END_TRY(pg_try);
    }

    /*
     * Restart owned sequences if we were asked to.
     */
    foreach!(cell, seq_relids, {
        let seq_relid: Oid = lfirst_oid(cell);

        ResetSequence(seq_relid);
    });

    /*
     * Write a WAL record to allow this set of actions to be logically
     * decoded.
     *
     * Assemble an array of relids so we can write a single WAL record for the
     * whole action.
     */
    if relids_logged != NIL {
        /* uninitialized in the C */
        let mut xlrec: xl_heap_truncate = core::mem::zeroed();
        let mut i: c_int = 0;

        /* should only get here if effective_wal_level is 'logical' */
        Assert!(XLogLogicalInfoActive());

        /* int * size_t, computed in size_t */
        logrelids =
            palloc((list_length(relids_logged) as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;
        foreach!(cell, relids_logged, {
            /* i counts the list's cells */
            *logrelids.add(i as usize) = lfirst_oid(cell);
            i += 1;
        });

        xlrec.dbId = MyDatabaseId;
        xlrec.nrelids = list_length(relids_logged) as uint32;
        xlrec.flags = 0;
        if behavior == DROP_CASCADE {
            xlrec.flags |= XLH_TRUNCATE_CASCADE as uint8;
        }
        if restart_seqs {
            xlrec.flags |= XLH_TRUNCATE_RESTART_SEQS as uint8;
        }

        XLogBeginInsert();
        XLogRegisterData(
            (&raw const xlrec).cast::<c_void>(),
            SizeOfHeapTruncate as uint32,
        );
        /* int * size_t, computed in size_t and converted to the uint32 parameter */
        XLogRegisterData(
            logrelids.cast::<c_void>(),
            (list_length(relids_logged) as Size).wrapping_mul(size_of::<Oid>()) as uint32,
        );

        XLogSetRecordFlags(XLOG_INCLUDE_ORIGIN as uint8);

        let _ = XLogInsert(RM_HEAP_ID as RmgrId, XLOG_HEAP_TRUNCATE as uint8);
    }

    /*
     * Process all AFTER STATEMENT TRUNCATE triggers.
     */
    resultRelInfo = resultRelInfos;
    foreach!(cell, rels, {
        let mut ucxt: MaybeUninit<UserContext> = MaybeUninit::uninit();

        if run_as_table_owner {
            SwitchToUntrustedUser(
                (*(*(*resultRelInfo).ri_RelationDesc).rd_rel).relowner,
                ucxt.as_mut_ptr(),
            );
        }
        ExecASTruncateTriggers(estate, resultRelInfo);
        if run_as_table_owner {
            RestoreUserContext(ucxt.as_mut_ptr());
        }
        resultRelInfo = resultRelInfo.add(1);
    });

    /* Handle queued AFTER triggers */
    AfterTriggerEndQuery(estate);

    /* We can clean up the EState now */
    FreeExecutorState(estate);

    /*
     * Close any rels opened by CASCADE (can't do this while EState still
     * holds refs)
     */
    rels = list_difference_ptr(rels, explicit_rels);
    foreach!(cell, rels, {
        let rel: Relation = *lfirst(cell) as Relation;

        table_close(rel, NoLock);
    });
}

/*
 * Check that a given relation is safe to truncate.  Subroutine for
 * ExecuteTruncate() and RangeVarCallbackForTruncate().
 */
unsafe fn truncate_check_rel(relid: Oid, reltuple: Form_pg_class) {
    pg_func!(truncate_check_rel);
    let relname: *mut c_char = NameStr(&raw const (*reltuple).relname);

    /*
     * Only allow truncate on regular tables, foreign tables using foreign
     * data wrappers supporting TRUNCATE and partitioned tables (although, the
     * latter are only being included here for the following checks; no
     * physical truncation will occur in their case.).
     */
    if (*reltuple).relkind == RELKIND_FOREIGN_TABLE as c_char {
        let serverid: Oid = GetForeignServerIdByRelId(relid);
        let fdwroutine: *mut FdwRoutine = GetFdwRoutineByServerId(serverid);

        if (*fdwroutine).ExecForeignTruncate.is_none() {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("cannot truncate foreign table \"%s\"", relname)
            );
        }
    } else if (*reltuple).relkind != RELKIND_RELATION as c_char
        && (*reltuple).relkind != RELKIND_PARTITIONED_TABLE as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("\"%s\" is not a table", relname)
        );
    }

    /*
     * Most system catalogs can't be truncated at all, or at least not unless
     * allow_system_table_mods=on. As an exception, however, we allow
     * pg_largeobject and pg_largeobject_metadata to be truncated as part of
     * pg_upgrade, because we need to change its relfilenode to match the old
     * cluster, and allowing a TRUNCATE command to be executed is the easiest
     * way of doing that.
     */
    if !allowSystemTableMods
        && IsSystemClass(relid, reltuple)
        && (!IsBinaryUpgrade
            || (relid != LargeObjectRelationId as Oid
                && relid != LargeObjectMetadataRelationId as Oid))
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("permission denied: \"%s\" is a system catalog", relname)
        );
    }

    InvokeObjectTruncateHook(relid);
}

/*
 * Check that current user has the permission to truncate given relation.
 */
unsafe fn truncate_check_perms(relid: Oid, reltuple: Form_pg_class) {
    let relname: *mut c_char = NameStr(&raw const (*reltuple).relname);
    let aclresult: AclResult;

    /* Permissions checks */
    aclresult = pg_class_aclcheck(relid, GetUserId(), ACL_TRUNCATE as AclMode);
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, get_relkind_objtype((*reltuple).relkind), relname);
    }
}

/*
 * Set of extra sanity checks to check if a given relation is safe to
 * truncate.  This is split with truncate_check_rel() as
 * RangeVarCallbackForTruncate() cannot open a Relation yet.
 */
unsafe fn truncate_check_activity(rel: Relation) {
    pg_func!(truncate_check_activity);
    /*
     * Don't allow truncate on temp tables of other backends ... their local
     * buffer manager is not going to cope.
     */
    if RELATION_IS_OTHER_TEMP(rel) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot truncate temporary tables of other sessions")
        );
    }

    /*
     * Also check for active uses of the relation in the current transaction,
     * including open scans and pending AFTER trigger events.
     */
    CheckTableNotInUse(rel, c"TRUNCATE".as_ptr());
}

/*
 * storage_name
 *	  returns the name corresponding to a typstorage/attstorage enum value
 */
unsafe fn storage_name(c: c_char) -> *const c_char {
    match c as u8 {
        TYPSTORAGE_PLAIN => c"PLAIN".as_ptr(),
        TYPSTORAGE_EXTERNAL => c"EXTERNAL".as_ptr(),
        TYPSTORAGE_EXTENDED => c"EXTENDED".as_ptr(),
        TYPSTORAGE_MAIN => c"MAIN".as_ptr(),
        _ => c"???".as_ptr(),
    }
}

/*----------
 * MergeAttributes
 *		Returns new schema given initial schema and superclasses.
 *
 * Input arguments:
 * 'columns' is the column/attribute definition for the table. (It's a list
 *		of ColumnDef's.) It is destructively changed.
 * 'supers' is a list of OIDs of parent relations, already locked by caller.
 * 'relpersistence' is the persistence type of the table.
 * 'is_partition' tells if the table is a partition.
 *
 * Output arguments:
 * 'supconstr' receives a list of CookedConstraint representing
 *		CHECK constraints belonging to parent relations, updated as
 *		necessary to be valid for the child.
 * 'supnotnulls' receives a list of CookedConstraint representing
 *		not-null constraints based on those from parent relations.
 *
 * Return value:
 * Completed schema list.
 *
 * Notes:
 *	  The order in which the attributes are inherited is very important.
 *	  Intuitively, the inherited attributes should come first. If a table
 *	  inherits from multiple parents, the order of those attributes are
 *	  according to the order of the parents specified in CREATE TABLE.
 *
 *	  Here's an example:
 *
 *		create table person (name text, age int4, location point);
 *		create table emp (salary int4, manager text) inherits(person);
 *		create table student (gpa float8) inherits (person);
 *		create table stud_emp (percent int4) inherits (emp, student);
 *
 *	  The order of the attributes of stud_emp is:
 *
 *							person {1:name, 2:age, 3:location}
 *							/	 \
 *			   {6:gpa}	student   emp {4:salary, 5:manager}
 *							\	 /
 *						   stud_emp {7:percent}
 *
 *	   If the same attribute name appears multiple times, then it appears
 *	   in the result table in the proper location for its first appearance.
 *
 *	   Constraints (including not-null constraints) for the child table
 *	   are the union of all relevant constraints, from both the child schema
 *	   and parent tables.  In addition, in legacy inheritance, each column that
 *	   appears in a primary key in any of the parents also gets a NOT NULL
 *	   constraint (partitioning doesn't need this, because the PK itself gets
 *	   inherited.)
 *
 *	   The default value for a child column is defined as:
 *		(1) If the child schema specifies a default, that value is used.
 *		(2) If neither the child nor any parent specifies a default, then
 *			the column will not have a default.
 *		(3) If conflicting defaults are inherited from different parents
 *			(and not overridden by the child), an error is raised.
 *		(4) Otherwise the inherited default is used.
 *
 *		Note that the default-value infrastructure is used for generated
 *		columns' expressions too, so most of the preceding paragraph applies
 *		to generation expressions too.  We insist that a child column be
 *		generated if and only if its parent(s) are, but it need not have
 *		the same generation expression.
 *----------
 */
unsafe fn MergeAttributes(
    mut columns: *mut List,
    supers: *const List,
    relpersistence: c_char,
    is_partition: bool,
    supconstr: *mut *mut List,
    supnotnulls: *mut *mut List,
) -> *mut List {
    pg_func!(MergeAttributes);
    let mut inh_columns: *mut List = NIL;
    let mut constraints: *mut List = NIL;
    let mut nnconstraints: *mut List = NIL;
    let mut have_bogus_defaults: bool = false;
    let mut child_attno: c_int;
    static mut bogus_marker: Node = Node { type_: 0 }; /* marks conflicting defaults */
    let mut saved_columns: *mut List = NIL;
    let mut lc: *mut ListCell;

    /*
     * Check for and reject tables with too many columns. We perform this
     * check relatively early for two reasons: (a) we don't run the risk of
     * overflowing an AttrNumber in subsequent code (b) an O(n^2) algorithm is
     * okay if we're processing <= 1600 columns, but could take minutes to
     * execute if the user attempts to create a table with hundreds of
     * thousands of columns.
     *
     * Note that we also need to check that we do not exceed this figure after
     * including columns from inherited relations.
     */
    if list_length(columns) > MaxHeapAttributeNumber {
        ereport!(
            ERROR,
            errcode(ERRCODE_TOO_MANY_COLUMNS),
            errmsg!("tables can have at most %d columns", MaxHeapAttributeNumber)
        );
    }

    /*
     * Check for duplicate names in the explicit list of attributes.
     *
     * Although we might consider merging such entries in the same way that we
     * handle name conflicts for inherited attributes, it seems to make more
     * sense to assume such conflicts are errors.
     *
     * We don't use foreach() here because we have two nested loops over the
     * columns list, with possible element deletions in the inner one.  If we
     * used foreach_delete_current() it could only fix up the state of one of
     * the loops, so it seems cleaner to use looping over list indexes for
     * both loops.  Note that any deletion will happen beyond where the outer
     * loop is, so its index never needs adjustment.
     */
    let mut coldefpos: c_int = 0;
    while coldefpos < list_length(columns) {
        let coldef: *mut ColumnDef = list_nth_node::<ColumnDef>(T_ColumnDef, columns, coldefpos);

        if !is_partition && (*coldef).typeName.is_null() {
            /*
             * Typed table column option that does not belong to a column from
             * the type.  This works because the columns from the type come
             * first in the list.  (We omit this check for partition column
             * lists; those are processed separately below.)
             */
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                errmsg!("column \"%s\" does not exist", (*coldef).colname)
            );
        }

        /* restpos scans all entries beyond coldef; incr is in loop body */
        let mut restpos: c_int = coldefpos + 1;
        while restpos < list_length(columns) {
            let restdef: *mut ColumnDef = list_nth_node::<ColumnDef>(T_ColumnDef, columns, restpos);

            if strcmp((*coldef).colname, (*restdef).colname) == 0 {
                if (*coldef).is_from_type {
                    /*
                     * merge the column options into the column from the type
                     */
                    (*coldef).is_not_null = (*restdef).is_not_null;
                    (*coldef).raw_default = (*restdef).raw_default;
                    (*coldef).cooked_default = (*restdef).cooked_default;
                    (*coldef).constraints = (*restdef).constraints;
                    (*coldef).is_from_type = false;
                    columns = list_delete_nth_cell(columns, restpos);
                } else {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DUPLICATE_COLUMN),
                        errmsg!("column \"%s\" specified more than once", (*coldef).colname)
                    );
                }
            } else {
                restpos += 1;
            }
        }
        coldefpos += 1;
    }

    /*
     * In case of a partition, there are no new column definitions, only dummy
     * ColumnDefs created for column constraints.  Set them aside for now and
     * process them at the end.
     */
    if is_partition {
        saved_columns = columns;
        columns = NIL;
    }

    /*
     * Scan the parents left-to-right, and merge their attributes to form a
     * list of inherited columns (inh_columns).
     */
    child_attno = 0;
    foreach!(lc, supers.cast_mut(), {
        let parent: Oid = lfirst_oid(lc);
        let relation: Relation;
        let tupleDesc: TupleDesc;
        let constr: *mut TupleConstr;
        let newattmap: *mut AttrMap;
        let mut inherited_defaults: *mut List;
        let mut cols_with_defaults: *mut List;
        let nnconstrs: *mut List;
        let mut lc1: *mut ListCell;
        let mut lc2: *mut ListCell;
        let mut nncols: *mut Bitmapset = null_mut();

        /* caller already got lock */
        relation = table_open(parent, NoLock);

        /*
         * Check for active uses of the parent partitioned table in the
         * current transaction, such as being used in some manner by an
         * enclosing command.
         */
        if is_partition {
            CheckTableNotInUse(relation, c"CREATE TABLE .. PARTITION OF".as_ptr());
        }

        /*
         * We do not allow partitioned tables and partitions to participate in
         * regular inheritance.
         */
        if (*(*relation).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char && !is_partition {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!(
                    "cannot inherit from partitioned table \"%s\"",
                    RelationGetRelationName(relation)
                )
            );
        }
        if (*(*relation).rd_rel).relispartition && !is_partition {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!(
                    "cannot inherit from partition \"%s\"",
                    RelationGetRelationName(relation)
                )
            );
        }

        if (*(*relation).rd_rel).relkind != RELKIND_RELATION as c_char
            && (*(*relation).rd_rel).relkind != RELKIND_FOREIGN_TABLE as c_char
            && (*(*relation).rd_rel).relkind != RELKIND_PARTITIONED_TABLE as c_char
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!(
                    "inherited relation \"%s\" is not a table or foreign table",
                    RelationGetRelationName(relation)
                )
            );
        }

        /*
         * If the parent is permanent, so must be all of its partitions.  Note
         * that inheritance allows that case.
         */
        if is_partition
            && (*(*relation).rd_rel).relpersistence != RELPERSISTENCE_TEMP as c_char
            && relpersistence == RELPERSISTENCE_TEMP as c_char
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!(
                    "cannot create a temporary relation as partition of permanent relation \"%s\"",
                    RelationGetRelationName(relation)
                )
            );
        }

        /* Permanent rels cannot inherit from temporary ones */
        if relpersistence != RELPERSISTENCE_TEMP as c_char
            && (*(*relation).rd_rel).relpersistence == RELPERSISTENCE_TEMP as c_char
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                if !is_partition {
                    errmsg!(
                        "cannot inherit from temporary relation \"%s\"",
                        RelationGetRelationName(relation)
                    )
                } else {
                    errmsg!(
                        "cannot create a permanent relation as partition of temporary relation \"%s\"",
                        RelationGetRelationName(relation)
                    )
                }
            );
        }

        /* If existing rel is temp, it must belong to this session */
        if RELATION_IS_OTHER_TEMP(relation) {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                if !is_partition {
                    errmsg!("cannot inherit from temporary relation of another session")
                } else {
                    errmsg!("cannot create as partition of temporary relation of another session")
                }
            );
        }

        /*
         * We should have an UNDER permission flag for this, but for now,
         * demand that creator of a child table own the parent.
         */
        if !object_ownercheck(
            RelationRelationId as Oid,
            RelationGetRelid(relation),
            GetUserId(),
        ) {
            aclcheck_error(
                ACLCHECK_NOT_OWNER,
                get_relkind_objtype((*(*relation).rd_rel).relkind),
                RelationGetRelationName(relation),
            );
        }

        tupleDesc = RelationGetDescr(relation);
        constr = (*tupleDesc).constr;

        /*
         * newattmap->attnums[] will contain the child-table attribute numbers
         * for the attributes of this parent table.  (They are not the same
         * for parents after the first one, nor if we have dropped columns.)
         */
        newattmap = make_attrmap((*tupleDesc).natts);

        /* We can't process inherited defaults until newattmap is complete. */
        cols_with_defaults = NIL;
        inherited_defaults = cols_with_defaults;

        /*
         * Request attnotnull on columns that have a not-null constraint
         * that's not marked NO INHERIT (even if not valid).
         */
        nnconstrs = RelationGetNotNullConstraints(RelationGetRelid(relation), true, false);
        foreach_ptr!(CookedConstraint, cc, cc__state, nnconstrs, {
            nncols = bms_add_member(nncols, (*cc).attnum as c_int);
        });

        let mut parent_attno: AttrNumber = 1;
        while parent_attno as c_int <= (*tupleDesc).natts {
            let attribute: Form_pg_attribute = TupleDescAttr(tupleDesc, parent_attno as c_int - 1);
            let attributeName: *mut c_char = NameStr(&raw const (*attribute).attname);
            let exist_attno: c_int;
            let newdef: *mut ColumnDef;
            let mergeddef: *mut ColumnDef;

            /*
             * Ignore dropped columns in the parent.
             */
            if (*attribute).attisdropped {
                /* the for statement's step; parent_attno is at most natts */
                parent_attno += 1;
                continue; /* leave newattmap->attnums entry as zero */
            }

            /*
             * Create new column definition
             */
            newdef = makeColumnDef(
                attributeName,
                (*attribute).atttypid,
                (*attribute).atttypmod,
                (*attribute).attcollation,
            );
            (*newdef).storage = (*attribute).attstorage;
            (*newdef).generated = (*attribute).attgenerated;
            if CompressionMethodIsValid((*attribute).attcompression) {
                (*newdef).compression =
                    pstrdup(GetCompressionMethodName((*attribute).attcompression));
            }

            /*
             * Regular inheritance children are independent enough not to
             * inherit identity columns.  But partitions are integral part of
             * a partitioned table and inherit identity column.
             */
            if is_partition {
                (*newdef).identity = (*attribute).attidentity;
            }

            /*
             * Does it match some previously considered column from another
             * parent?
             */
            exist_attno = findAttrByName(attributeName, inh_columns);
            if exist_attno > 0 {
                /*
                 * Yes, try to merge the two column definitions.
                 */
                mergeddef = MergeInheritedAttribute(inh_columns, exist_attno, newdef);

                /* the int is stored in the AttrNumber array element */
                *(*newattmap).attnums.add(parent_attno as usize - 1) = exist_attno as AttrNumber;

                /*
                 * Partitions have only one parent, so conflict should never
                 * occur.
                 */
                Assert!(!is_partition);
            } else {
                /*
                 * No, create a new inherited column
                 */
                (*newdef).inhcount = 1;
                (*newdef).is_local = false;
                inh_columns = lappend(inh_columns, newdef.cast());

                /* ++child_attno, an int, stored in the AttrNumber array element */
                child_attno = child_attno.wrapping_add(1);
                *(*newattmap).attnums.add(parent_attno as usize - 1) = child_attno as AttrNumber;
                mergeddef = newdef;
            }

            /*
             * mark attnotnull if parent has it
             */
            if bms_is_member(parent_attno as c_int, nncols) {
                (*mergeddef).is_not_null = true;
            }

            /*
             * Locate default/generation expression if any
             */
            if (*attribute).atthasdef {
                let this_default: *mut Node;

                this_default = TupleDescGetDefault(tupleDesc, parent_attno);
                if this_default.is_null() {
                    elog!(
                        ERROR,
                        "default expression not found for attribute %d of relation \"%s\"",
                        parent_attno as c_int,
                        RelationGetRelationName(relation)
                    );
                }

                /*
                 * If it's a GENERATED default, it might contain Vars that
                 * need to be mapped to the inherited column(s)' new numbers.
                 * We can't do that till newattmap is ready, so just remember
                 * all the inherited default expressions for the moment.
                 */
                inherited_defaults = lappend(inherited_defaults, this_default.cast());
                cols_with_defaults = lappend(cols_with_defaults, mergeddef.cast());
            }

            /* the for statement's step; parent_attno is at most natts */
            parent_attno += 1;
        }

        /*
         * Now process any inherited default expressions, adjusting attnos
         * using the completed newattmap map.
         */
        forboth!(lc1, inherited_defaults, lc2, cols_with_defaults, {
            let mut this_default: *mut Node = *lfirst(lc1) as *mut Node;
            let def: *mut ColumnDef = *lfirst(lc2) as *mut ColumnDef;
            /* uninitialized in the C; set by map_variable_attnos */
            let mut found_whole_row: bool = false;

            /* Adjust Vars to match new table's column numbering */
            this_default = map_variable_attnos(
                this_default,
                1,
                0,
                newattmap,
                InvalidOid,
                &raw mut found_whole_row,
            );

            /*
             * For the moment we have to reject whole-row variables.  We could
             * convert them, if we knew the new table's rowtype OID, but that
             * hasn't been assigned yet.  (A variable could only appear in a
             * generation expression, so the error message is correct.)
             */
            if found_whole_row {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("cannot convert whole-row table reference"),
                    errdetail!(
                        "Generation expression for column \"%s\" contains a whole-row reference to table \"%s\".",
                        (*def).colname,
                        RelationGetRelationName(relation)
                    )
                );
            }

            /*
             * If we already had a default from some prior parent, check to
             * see if they are the same.  If so, no problem; if not, mark the
             * column as having a bogus default.  Below, we will complain if
             * the bogus default isn't overridden by the child columns.
             */
            Assert!((*def).raw_default.is_null());
            if (*def).cooked_default.is_null() {
                (*def).cooked_default = this_default;
            } else if !equal(
                (*def).cooked_default.cast::<c_void>(),
                this_default.cast::<c_void>(),
            ) {
                (*def).cooked_default = &raw mut bogus_marker;
                have_bogus_defaults = true;
            }
        });

        /*
         * Now copy the CHECK constraints of this parent, adjusting attnos
         * using the completed newattmap map.  Identically named constraints
         * are merged if possible, else we throw error.
         */
        if !constr.is_null() && (*constr).num_check > 0 {
            let check: *mut ConstrCheck = (*constr).check;

            let mut i: c_int = 0;
            while i < (*constr).num_check as c_int {
                let name: *mut c_char = (*check.add(i as usize)).ccname;
                let expr: *mut Node;
                /* uninitialized in the C; set by map_variable_attnos */
                let mut found_whole_row: bool = false;

                /* ignore if the constraint is non-inheritable */
                if (*check.add(i as usize)).ccnoinherit {
                    /* the for statement's step; i is below num_check */
                    i += 1;
                    continue;
                }

                /* Adjust Vars to match new table's column numbering */
                expr = map_variable_attnos(
                    stringToNode((*check.add(i as usize)).ccbin) as *mut Node,
                    1,
                    0,
                    newattmap,
                    InvalidOid,
                    &raw mut found_whole_row,
                );

                /*
                 * For the moment we have to reject whole-row variables. We
                 * could convert them, if we knew the new table's rowtype OID,
                 * but that hasn't been assigned yet.
                 */
                if found_whole_row {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!("cannot convert whole-row table reference"),
                        errdetail!(
                            "Constraint \"%s\" contains a whole-row reference to table \"%s\".",
                            name,
                            RelationGetRelationName(relation)
                        )
                    );
                }

                constraints = MergeCheckConstraint(
                    constraints,
                    name,
                    expr,
                    (*check.add(i as usize)).ccenforced,
                );

                /* the for statement's step; i is below num_check */
                i += 1;
            }
        }

        /*
         * Also copy the not-null constraints from this parent.  The
         * attnotnull markings were already installed above.
         */
        foreach_ptr!(CookedConstraint, nn, nn__state, nnconstrs, {
            Assert!((*nn).contype == CONSTR_NOTNULL);

            (*nn).attnum = *(*newattmap)
                .attnums
                .offset(((*nn).attnum as c_int - 1) as isize);

            nnconstraints = lappend(nnconstraints, nn.cast());
        });

        free_attrmap(newattmap);

        /*
         * Close the parent rel, but keep our lock on it until xact commit.
         * That will prevent someone else from deleting or ALTERing the parent
         * before the child is committed.
         */
        table_close(relation, NoLock);
    });

    /*
     * If we had no inherited attributes, the result columns are just the
     * explicitly declared columns.  Otherwise, we need to merge the declared
     * columns into the inherited column list.  Although, we never have any
     * explicitly declared columns if the table is a partition.
     */
    if inh_columns != NIL {
        let mut newcol_attno: c_int = 0;

        foreach!(lc, columns, {
            let newdef: *mut ColumnDef = lfirst_node::<ColumnDef>(T_ColumnDef, lc);
            let attributeName: *mut c_char = (*newdef).colname;
            let exist_attno: c_int;

            /*
             * Partitions have only one parent and have no column definitions
             * of their own, so conflict should never occur.
             */
            Assert!(!is_partition);

            /* counts the cells of columns, at most MaxHeapAttributeNumber */
            newcol_attno += 1;

            /*
             * Does it match some inherited column?
             */
            exist_attno = findAttrByName(attributeName, inh_columns);
            if exist_attno > 0 {
                /*
                 * Yes, try to merge the two column definitions.
                 */
                MergeChildAttribute(inh_columns, exist_attno, newcol_attno, newdef);
            } else {
                /*
                 * No, attach new column unchanged to result columns.
                 */
                inh_columns = lappend(inh_columns, newdef.cast());
            }
        });

        columns = inh_columns;

        /*
         * Check that we haven't exceeded the legal # of columns after merging
         * in inherited columns.
         */
        if list_length(columns) > MaxHeapAttributeNumber {
            ereport!(
                ERROR,
                errcode(ERRCODE_TOO_MANY_COLUMNS),
                errmsg!("tables can have at most %d columns", MaxHeapAttributeNumber)
            );
        }
    }

    /*
     * Now that we have the column definition list for a partition, we can
     * check whether the columns referenced in the column constraint specs
     * actually exist.  Also, merge column defaults.
     */
    if is_partition {
        foreach!(lc, saved_columns, {
            let restdef: *mut ColumnDef = *lfirst(lc) as *mut ColumnDef;
            let mut found: bool = false;
            let mut l: *mut ListCell;

            foreach!(l, columns, {
                let coldef: *mut ColumnDef = *lfirst(l) as *mut ColumnDef;

                if strcmp((*coldef).colname, (*restdef).colname) == 0 {
                    found = true;

                    /*
                     * Check for conflicts related to generated columns.
                     *
                     * Same rules as above: generated-ness has to match the
                     * parent, but the contents of the generation expression
                     * can be different.
                     */
                    if (*coldef).generated != 0 {
                        if !(*restdef).raw_default.is_null() && (*restdef).generated == 0 {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_INVALID_COLUMN_DEFINITION),
                                errmsg!(
                                    "column \"%s\" inherits from generated column but specifies default",
                                    (*restdef).colname
                                )
                            );
                        }
                        if (*restdef).identity != 0 {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_INVALID_COLUMN_DEFINITION),
                                errmsg!(
                                    "column \"%s\" inherits from generated column but specifies identity",
                                    (*restdef).colname
                                )
                            );
                        }
                    } else if (*restdef).generated != 0 {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_COLUMN_DEFINITION),
                            errmsg!(
                                "child column \"%s\" specifies generation expression",
                                (*restdef).colname
                            ),
                            errhint!(
                                "A child table column cannot be generated unless its parent column is."
                            )
                        );
                    }

                    if (*coldef).generated != 0
                        && (*restdef).generated != 0
                        && (*coldef).generated != (*restdef).generated
                    {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_COLUMN_DEFINITION),
                            errmsg!(
                                "column \"%s\" inherits from generated column of different kind",
                                (*restdef).colname
                            ),
                            errdetail!(
                                "Parent column is %s, child column is %s.",
                                if (*coldef).generated == ATTRIBUTE_GENERATED_STORED as c_char {
                                    c"STORED".as_ptr()
                                } else {
                                    c"VIRTUAL".as_ptr()
                                },
                                if (*restdef).generated == ATTRIBUTE_GENERATED_STORED as c_char {
                                    c"STORED".as_ptr()
                                } else {
                                    c"VIRTUAL".as_ptr()
                                }
                            )
                        );
                    }

                    /*
                     * Override the parent's default value for this column
                     * (coldef->cooked_default) with the partition's local
                     * definition (restdef->raw_default), if there's one. It
                     * should be physically impossible to get a cooked default
                     * in the local definition or a raw default in the
                     * inherited definition, but make sure they're nulls, for
                     * future-proofing.
                     */
                    Assert!((*restdef).cooked_default.is_null());
                    Assert!((*coldef).raw_default.is_null());
                    if !(*restdef).raw_default.is_null() {
                        (*coldef).raw_default = (*restdef).raw_default;
                        (*coldef).cooked_default = null_mut();
                    }
                }
            });

            /* complain for constraints on columns not in parent */
            if !found {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_COLUMN),
                    errmsg!("column \"%s\" does not exist", (*restdef).colname)
                );
            }
        });
    }

    /*
     * If we found any conflicting parent default values, check to make sure
     * they were overridden by the child.
     */
    if have_bogus_defaults {
        foreach!(lc, columns, {
            let def: *mut ColumnDef = *lfirst(lc) as *mut ColumnDef;

            if (*def).cooked_default == &raw mut bogus_marker {
                if (*def).generated != 0 {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_COLUMN_DEFINITION),
                        errmsg!(
                            "column \"%s\" inherits conflicting generation expressions",
                            (*def).colname
                        ),
                        errhint!(
                            "To resolve the conflict, specify a generation expression explicitly."
                        )
                    );
                } else {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_COLUMN_DEFINITION),
                        errmsg!(
                            "column \"%s\" inherits conflicting default values",
                            (*def).colname
                        ),
                        errhint!("To resolve the conflict, specify a default explicitly.")
                    );
                }
            }
        });
    }

    *supconstr = constraints;
    *supnotnulls = nnconstraints;

    columns
}

/*
 * MergeCheckConstraint
 *		Try to merge an inherited CHECK constraint with previous ones
 *
 * If we inherit identically-named constraints from multiple parents, we must
 * merge them, or throw an error if they don't have identical definitions.
 *
 * constraints is a list of CookedConstraint structs for previous constraints.
 *
 * If the new constraint matches an existing one, then the existing
 * constraint's inheritance count is updated.  If there is a conflict (same
 * name but different expression), throw an error.  If the constraint neither
 * matches nor conflicts with an existing one, a new constraint is appended to
 * the list.
 */
unsafe fn MergeCheckConstraint(
    constraints: *mut List,
    name: *const c_char,
    expr: *mut Node,
    is_enforced: bool,
) -> *mut List {
    pg_func!(MergeCheckConstraint);
    let mut lc: *mut ListCell;
    let newcon: *mut CookedConstraint;

    foreach!(lc, constraints, {
        let ccon: *mut CookedConstraint = *lfirst(lc) as *mut CookedConstraint;

        Assert!((*ccon).contype == CONSTR_CHECK);

        /* Non-matching names never conflict */
        if strcmp((*ccon).name, name) != 0 {
            continue;
        }

        if equal(expr.cast::<c_void>(), (*ccon).expr.cast::<c_void>()) {
            /* OK to merge constraint with existing */
            if pg_add_s16_overflow((*ccon).inhcount, 1, &raw mut (*ccon).inhcount) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                    errmsg!("too many inheritance parents")
                );
            }

            /*
             * When enforceability differs, the merged constraint should be
             * marked as ENFORCED because one of the parents is ENFORCED.
             */
            if !(*ccon).is_enforced && is_enforced {
                (*ccon).is_enforced = true;
                (*ccon).skip_validation = false;
            }

            return constraints;
        }

        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!(
                "check constraint name \"%s\" appears multiple times but with different expressions",
                name
            )
        );
    });

    /*
     * Constraint couldn't be merged with an existing one and also didn't
     * conflict with an existing one, so add it as a new one to the list.
     */
    newcon = palloc0_object::<CookedConstraint>();
    (*newcon).contype = CONSTR_CHECK;
    (*newcon).name = pstrdup(name);
    (*newcon).expr = expr;
    (*newcon).inhcount = 1;
    (*newcon).is_enforced = is_enforced;
    (*newcon).skip_validation = !is_enforced;
    lappend(constraints, newcon.cast())
}

/*
 * MergeChildAttribute
 *		Merge given child attribute definition into given inherited attribute.
 *
 * Input arguments:
 * 'inh_columns' is the list of inherited ColumnDefs.
 * 'exist_attno' is the number of the inherited attribute in inh_columns
 * 'newcol_attno' is the attribute number in child table's schema definition
 * 'newdef' is the column/attribute definition from the child table.
 *
 * The ColumnDef in 'inh_columns' list is modified.  The child attribute's
 * ColumnDef remains unchanged.
 *
 * Notes:
 * - The attribute is merged according to the rules laid out in the prologue
 *   of MergeAttributes().
 * - If matching inherited attribute exists but the child attribute can not be
 *   merged into it, the function throws respective errors.
 * - A partition can not have its own column definitions. Hence this function
 *   is applicable only to a regular inheritance child.
 */
unsafe fn MergeChildAttribute(
    inh_columns: *mut List,
    exist_attno: c_int,
    newcol_attno: c_int,
    newdef: *const ColumnDef,
) {
    pg_func!(MergeChildAttribute);
    let attributeName: *mut c_char = (*newdef).colname;
    let inhdef: *mut ColumnDef;
    /* uninitialized in the C; set by typenameTypeIdAndMod */
    let mut inhtypeid: Oid = InvalidOid;
    let mut newtypeid: Oid = InvalidOid;
    /* uninitialized in the C; set by typenameTypeIdAndMod */
    let mut inhtypmod: int32 = 0;
    let mut newtypmod: int32 = 0;
    let inhcollid: Oid;
    let newcollid: Oid;

    if exist_attno == newcol_attno {
        ereport!(
            NOTICE,
            errmsg!(
                "merging column \"%s\" with inherited definition",
                attributeName
            )
        );
    } else {
        ereport!(
            NOTICE,
            errmsg!(
                "moving and merging column \"%s\" with inherited definition",
                attributeName
            ),
            errdetail!("User-specified column moved to the position of the inherited column.")
        );
    }

    /* exist_attno is at least 1: findAttrByName found the column */
    inhdef = list_nth_node::<ColumnDef>(T_ColumnDef, inh_columns, exist_attno - 1);

    /*
     * Must have the same type and typmod
     */
    typenameTypeIdAndMod(
        null_mut(),
        (*inhdef).typeName,
        &raw mut inhtypeid,
        &raw mut inhtypmod,
    );
    typenameTypeIdAndMod(
        null_mut(),
        (*newdef).typeName,
        &raw mut newtypeid,
        &raw mut newtypmod,
    );
    if inhtypeid != newtypeid || inhtypmod != newtypmod {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!("column \"%s\" has a type conflict", attributeName),
            errdetail!(
                "%s versus %s",
                format_type_with_typemod(inhtypeid, inhtypmod),
                format_type_with_typemod(newtypeid, newtypmod)
            )
        );
    }

    /*
     * Must have the same collation
     */
    inhcollid = GetColumnDefCollation(null_mut(), inhdef, inhtypeid);
    newcollid = GetColumnDefCollation(null_mut(), newdef, newtypeid);
    if inhcollid != newcollid {
        ereport!(
            ERROR,
            errcode(ERRCODE_COLLATION_MISMATCH),
            errmsg!("column \"%s\" has a collation conflict", attributeName),
            errdetail!(
                "\"%s\" versus \"%s\"",
                get_collation_name(inhcollid),
                get_collation_name(newcollid)
            )
        );
    }

    /*
     * Identity is never inherited by a regular inheritance child. Pick
     * child's identity definition if there's one.
     */
    (*inhdef).identity = (*newdef).identity;

    /*
     * Copy storage parameter
     */
    if (*inhdef).storage == 0 {
        (*inhdef).storage = (*newdef).storage;
    } else if (*newdef).storage != 0 && (*inhdef).storage != (*newdef).storage {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!(
                "column \"%s\" has a storage parameter conflict",
                attributeName
            ),
            errdetail!(
                "%s versus %s",
                storage_name((*inhdef).storage),
                storage_name((*newdef).storage)
            )
        );
    }

    /*
     * Copy compression parameter
     */
    if (*inhdef).compression.is_null() {
        (*inhdef).compression = (*newdef).compression;
    } else if !(*newdef).compression.is_null() {
        if strcmp((*inhdef).compression, (*newdef).compression) != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "column \"%s\" has a compression method conflict",
                    attributeName
                ),
                errdetail!("%s versus %s", (*inhdef).compression, (*newdef).compression)
            );
        }
    }

    /*
     * Merge of not-null constraints = OR 'em together
     */
    (*inhdef).is_not_null |= (*newdef).is_not_null;

    /*
     * Check for conflicts related to generated columns.
     *
     * If the parent column is generated, the child column will be made a
     * generated column if it isn't already.  If it is a generated column,
     * we'll take its generation expression in preference to the parent's.  We
     * must check that the child column doesn't specify a default value or
     * identity, which matches the rules for a single column in
     * parse_utilcmd.c.
     *
     * Conversely, if the parent column is not generated, the child column
     * can't be either.  (We used to allow that, but it results in being able
     * to override the generation expression via UPDATEs through the parent.)
     */
    if (*inhdef).generated != 0 {
        if !(*newdef).raw_default.is_null() && (*newdef).generated == 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_COLUMN_DEFINITION),
                errmsg!(
                    "column \"%s\" inherits from generated column but specifies default",
                    (*inhdef).colname
                )
            );
        }
        if (*newdef).identity != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_COLUMN_DEFINITION),
                errmsg!(
                    "column \"%s\" inherits from generated column but specifies identity",
                    (*inhdef).colname
                )
            );
        }
    } else if (*newdef).generated != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_COLUMN_DEFINITION),
            errmsg!(
                "child column \"%s\" specifies generation expression",
                (*inhdef).colname
            ),
            errhint!("A child table column cannot be generated unless its parent column is.")
        );
    }

    if (*inhdef).generated != 0
        && (*newdef).generated != 0
        && (*newdef).generated != (*inhdef).generated
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_COLUMN_DEFINITION),
            errmsg!(
                "column \"%s\" inherits from generated column of different kind",
                (*inhdef).colname
            ),
            errdetail!(
                "Parent column is %s, child column is %s.",
                if (*inhdef).generated == ATTRIBUTE_GENERATED_STORED as c_char {
                    c"STORED".as_ptr()
                } else {
                    c"VIRTUAL".as_ptr()
                },
                if (*newdef).generated == ATTRIBUTE_GENERATED_STORED as c_char {
                    c"STORED".as_ptr()
                } else {
                    c"VIRTUAL".as_ptr()
                }
            )
        );
    }

    /*
     * If new def has a default, override previous default
     */
    if !(*newdef).raw_default.is_null() {
        (*inhdef).raw_default = (*newdef).raw_default;
        (*inhdef).cooked_default = (*newdef).cooked_default;
    }

    /* Mark the column as locally defined */
    (*inhdef).is_local = true;
}

/*
 * MergeInheritedAttribute
 *		Merge given parent attribute definition into specified attribute
 *		inherited from the previous parents.
 *
 * Input arguments:
 * 'inh_columns' is the list of previously inherited ColumnDefs.
 * 'exist_attno' is the number the existing matching attribute in inh_columns.
 * 'newdef' is the new parent column/attribute definition to be merged.
 *
 * The matching ColumnDef in 'inh_columns' list is modified and returned.
 *
 * Notes:
 * - The attribute is merged according to the rules laid out in the prologue
 *   of MergeAttributes().
 * - If matching inherited attribute exists but the new attribute can not be
 *   merged into it, the function throws respective errors.
 * - A partition inherits from only a single parent. Hence this function is
 *   applicable only to a regular inheritance.
 */
unsafe fn MergeInheritedAttribute(
    inh_columns: *mut List,
    exist_attno: c_int,
    newdef: *const ColumnDef,
) -> *mut ColumnDef {
    pg_func!(MergeInheritedAttribute);
    let attributeName: *mut c_char = (*newdef).colname;
    let prevdef: *mut ColumnDef;
    /* uninitialized in the C; set by typenameTypeIdAndMod */
    let mut prevtypeid: Oid = InvalidOid;
    let mut newtypeid: Oid = InvalidOid;
    /* uninitialized in the C; set by typenameTypeIdAndMod */
    let mut prevtypmod: int32 = 0;
    let mut newtypmod: int32 = 0;
    let prevcollid: Oid;
    let newcollid: Oid;

    ereport!(
        NOTICE,
        errmsg!(
            "merging multiple inherited definitions of column \"%s\"",
            attributeName
        )
    );
    /* exist_attno is at least 1: findAttrByName found the column */
    prevdef = list_nth_node::<ColumnDef>(T_ColumnDef, inh_columns, exist_attno - 1);

    /*
     * Must have the same type and typmod
     */
    typenameTypeIdAndMod(
        null_mut(),
        (*prevdef).typeName,
        &raw mut prevtypeid,
        &raw mut prevtypmod,
    );
    typenameTypeIdAndMod(
        null_mut(),
        (*newdef).typeName,
        &raw mut newtypeid,
        &raw mut newtypmod,
    );
    if prevtypeid != newtypeid || prevtypmod != newtypmod {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!("inherited column \"%s\" has a type conflict", attributeName),
            errdetail!(
                "%s versus %s",
                format_type_with_typemod(prevtypeid, prevtypmod),
                format_type_with_typemod(newtypeid, newtypmod)
            )
        );
    }

    /*
     * Must have the same collation
     */
    prevcollid = GetColumnDefCollation(null_mut(), prevdef, prevtypeid);
    newcollid = GetColumnDefCollation(null_mut(), newdef, newtypeid);
    if prevcollid != newcollid {
        ereport!(
            ERROR,
            errcode(ERRCODE_COLLATION_MISMATCH),
            errmsg!(
                "inherited column \"%s\" has a collation conflict",
                attributeName
            ),
            errdetail!(
                "\"%s\" versus \"%s\"",
                get_collation_name(prevcollid),
                get_collation_name(newcollid)
            )
        );
    }

    /*
     * Copy/check storage parameter
     */
    if (*prevdef).storage == 0 {
        (*prevdef).storage = (*newdef).storage;
    } else if (*prevdef).storage != (*newdef).storage {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!(
                "inherited column \"%s\" has a storage parameter conflict",
                attributeName
            ),
            errdetail!(
                "%s versus %s",
                storage_name((*prevdef).storage),
                storage_name((*newdef).storage)
            )
        );
    }

    /*
     * Copy/check compression parameter
     */
    if (*prevdef).compression.is_null() {
        (*prevdef).compression = (*newdef).compression;
    } else if !(*newdef).compression.is_null() {
        if strcmp((*prevdef).compression, (*newdef).compression) != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "column \"%s\" has a compression method conflict",
                    attributeName
                ),
                errdetail!(
                    "%s versus %s",
                    (*prevdef).compression,
                    (*newdef).compression
                )
            );
        }
    }

    /*
     * Check for GENERATED conflicts
     */
    if (*prevdef).generated != (*newdef).generated {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!(
                "inherited column \"%s\" has a generation conflict",
                attributeName
            )
        );
    }

    /*
     * Default and other constraints are handled by the caller.
     */

    if pg_add_s16_overflow((*prevdef).inhcount, 1, &raw mut (*prevdef).inhcount) {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("too many inheritance parents")
        );
    }

    prevdef
}

/*
 * StoreCatalogInheritance
 *		Updates the system catalogs with proper inheritance information.
 *
 * supers is a list of the OIDs of the new relation's direct ancestors.
 */
unsafe fn StoreCatalogInheritance(relationId: Oid, supers: *mut List, child_is_partition: bool) {
    let relation: Relation;
    let mut seqNumber: int32;
    let mut entry: *mut ListCell;

    /*
     * sanity checks
     */
    Assert!(OidIsValid(relationId));

    if supers == NIL {
        return;
    }

    /*
     * Store INHERITS information in pg_inherits using direct ancestors only.
     * Also enter dependencies on the direct ancestors, and make sure they are
     * marked with relhassubclass = true.
     *
     * (Once upon a time, both direct and indirect ancestors were found here
     * and then entered into pg_ipl.  Since that catalog doesn't exist
     * anymore, there's no need to look for indirect ancestors.)
     */
    relation = table_open(InheritsRelationId as Oid, RowExclusiveLock);

    seqNumber = 1;
    foreach!(entry, supers, {
        let parentOid: Oid = lfirst_oid(entry);

        StoreCatalogInheritance1(
            relationId,
            parentOid,
            seqNumber,
            relation,
            child_is_partition,
        );
        /* counts the cells of supers */
        seqNumber += 1;
    });

    table_close(relation, RowExclusiveLock);
}

/*
 * Make catalog entries showing relationId as being an inheritance child
 * of parentOid.  inhRelation is the already-opened pg_inherits catalog.
 */
#[allow(unused_variables)] /* inhRelation is unused in the C too */
unsafe fn StoreCatalogInheritance1(
    relationId: Oid,
    parentOid: Oid,
    seqNumber: int32,
    inhRelation: Relation,
    child_is_partition: bool,
) {
    /* uninitialized in the C */
    let mut childobject: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    /* uninitialized in the C */
    let mut parentobject: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    /* store the pg_inherits row */
    StoreSingleInheritance(relationId, parentOid, seqNumber);

    /*
     * Store a dependency too
     */
    parentobject.classId = RelationRelationId as Oid;
    parentobject.objectId = parentOid;
    parentobject.objectSubId = 0;
    childobject.classId = RelationRelationId as Oid;
    childobject.objectId = relationId;
    childobject.objectSubId = 0;

    recordDependencyOn(
        &raw const childobject,
        &raw const parentobject,
        child_dependency_type(child_is_partition),
    );

    /*
     * Post creation hook of this inheritance. Since object_access_hook
     * doesn't take multiple object identifiers, we relay oid of parent
     * relation using auxiliary_id argument.
     */
    InvokeObjectPostAlterHookArg(InheritsRelationId as Oid, relationId, 0, parentOid, false);

    /*
     * Mark the parent as having subclasses.
     */
    SetRelationHasSubclass(parentOid, true);
}

/*
 * Look for an existing column entry with the given name.
 *
 * Returns the index (starting with 1) if attribute already exists in columns,
 * 0 if it doesn't.
 */
unsafe fn findAttrByName(attributeName: *const c_char, columns: *const List) -> c_int {
    let mut lc: *mut ListCell;
    let mut i: c_int = 1;

    foreach!(lc, columns.cast_mut(), {
        if strcmp(
            attributeName,
            (*lfirst_node::<ColumnDef>(T_ColumnDef, lc)).colname,
        ) == 0
        {
            return i;
        }

        /* counts the cells of columns */
        i += 1;
    });
    0
}

/*
 * SetRelationHasSubclass
 *		Set the value of the relation's relhassubclass field in pg_class.
 *
 * It's always safe to set this field to true, because all SQL commands are
 * ready to see true and then find no children.  On the other hand, commands
 * generally assume zero children if this is false.
 *
 * Caller must hold any self-exclusive lock until end of transaction.  If the
 * new value is false, caller must have acquired that lock before reading the
 * evidence that justified the false value.  That way, it properly waits if
 * another backend is simultaneously concluding no need to change the tuple
 * (new and old values are true).
 *
 * NOTE: an important side-effect of this operation is that an SI invalidation
 * message is sent out to all backends --- including me --- causing plans
 * referencing the relation to be rebuilt with the new list of children.
 * This must happen even if we find that no change is needed in the pg_class
 * row.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetRelationHasSubclass(relationId: Oid, relhassubclass: bool) {
    pg_func!(SetRelationHasSubclass);
    let relationRelation: Relation;
    let tuple: HeapTuple;
    let classtuple: Form_pg_class;

    Assert!(
        CheckRelationOidLockedByMe(relationId, ShareUpdateExclusiveLock, false)
            || CheckRelationOidLockedByMe(relationId, ShareRowExclusiveLock, true)
    );

    /*
     * Fetch a modifiable copy of the tuple, modify it, update pg_class.
     */
    relationRelation = table_open(RelationRelationId as Oid, RowExclusiveLock);
    tuple = SearchSysCacheCopy1(RELOID, ObjectIdGetDatum(relationId));
    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "cache lookup failed for relation %u", relationId);
    }
    classtuple = GETSTRUCT(tuple) as Form_pg_class;

    if (*classtuple).relhassubclass != relhassubclass {
        (*classtuple).relhassubclass = relhassubclass;
        CatalogTupleUpdate(relationRelation, &raw const (*tuple).t_self, tuple);
    } else {
        /* no need to change tuple, but force relcache rebuild anyway */
        CacheInvalidateRelcacheByTuple(tuple);
    }

    heap_freetuple(tuple);
    table_close(relationRelation, RowExclusiveLock);
}

/*
 * CheckRelationTableSpaceMove
 *		Check if relation can be moved to new tablespace.
 *
 * NOTE: The caller must hold AccessExclusiveLock on the relation.
 *
 * Returns true if the relation can be moved to the new tablespace; raises
 * an error if it is not possible to do the move; returns false if the move
 * would have no effect.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckRelationTableSpaceMove(rel: Relation, newTableSpaceId: Oid) -> bool {
    pg_func!(CheckRelationTableSpaceMove);
    let oldTableSpaceId: Oid;

    /*
     * No work if no change in tablespace.  Note that MyDatabaseTableSpace is
     * stored as 0.
     */
    oldTableSpaceId = (*(*rel).rd_rel).reltablespace;
    if newTableSpaceId == oldTableSpaceId
        || (newTableSpaceId == MyDatabaseTableSpace && oldTableSpaceId == 0)
    {
        return false;
    }

    /*
     * We cannot support moving mapped relations into different tablespaces.
     * (In particular this eliminates all shared catalogs.)
     */
    if RelationIsMapped(rel) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "cannot move system relation \"%s\"",
                RelationGetRelationName(rel)
            )
        );
    }

    /* Cannot move a non-shared relation into pg_global */
    if newTableSpaceId == GLOBALTABLESPACE_OID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("only shared relations can be placed in pg_global tablespace")
        );
    }

    /*
     * Do not allow moving temp tables of other backends ... their local
     * buffer manager is not going to cope.
     */
    if RELATION_IS_OTHER_TEMP(rel) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot move temporary tables of other sessions")
        );
    }

    true
}

/*
 * SetRelationTableSpace
 *		Set new reltablespace and relfilenumber in pg_class entry.
 *
 * newTableSpaceId is the new tablespace for the relation, and
 * newRelFilenumber its new filenumber.  If newRelFilenumber is
 * InvalidRelFileNumber, this field is not updated.
 *
 * NOTE: The caller must hold AccessExclusiveLock on the relation.
 *
 * The caller of this routine had better check if a relation can be
 * moved to this new tablespace by calling CheckRelationTableSpaceMove()
 * first, and is responsible for making the change visible with
 * CommandCounterIncrement().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetRelationTableSpace(
    rel: Relation,
    newTableSpaceId: Oid,
    newRelFilenumber: RelFileNumber,
) {
    pg_func!(SetRelationTableSpace);
    let pg_class: Relation;
    let tuple: HeapTuple;
    let otid: ItemPointerData;
    let rd_rel: Form_pg_class;
    let reloid: Oid = RelationGetRelid(rel);

    Assert!(CheckRelationTableSpaceMove(rel, newTableSpaceId));

    /* Get a modifiable copy of the relation's pg_class row. */
    pg_class = table_open(RelationRelationId as Oid, RowExclusiveLock);

    tuple = SearchSysCacheLockedCopy1(RELOID, ObjectIdGetDatum(reloid));
    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "cache lookup failed for relation %u", reloid);
    }
    otid = (*tuple).t_self;
    rd_rel = GETSTRUCT(tuple) as Form_pg_class;

    /* Update the pg_class row. */
    (*rd_rel).reltablespace = if newTableSpaceId == MyDatabaseTableSpace {
        InvalidOid
    } else {
        newTableSpaceId
    };
    if RelFileNumberIsValid(newRelFilenumber) {
        (*rd_rel).relfilenode = newRelFilenumber;
    }
    CatalogTupleUpdate(pg_class, &raw const otid, tuple);
    UnlockTuple(pg_class, &raw const otid, InplaceUpdateTupleLock);

    /*
     * Record dependency on tablespace.  This is only required for relations
     * that have no physical storage.
     */
    if !RELKIND_HAS_STORAGE((*(*rel).rd_rel).relkind) {
        changeDependencyOnTablespace(RelationRelationId as Oid, reloid, (*rd_rel).reltablespace);
    }

    heap_freetuple(tuple);
    table_close(pg_class, RowExclusiveLock);
}

/*
 *		renameatt_check			- basic sanity checks before attribute rename
 */
unsafe fn renameatt_check(myrelid: Oid, classform: Form_pg_class, recursing: bool) {
    pg_func!(renameatt_check);
    let relkind: c_char = (*classform).relkind;

    if (*classform).reloftype != 0 && !recursing {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("cannot rename column of typed table")
        );
    }

    /*
     * Renaming the columns of sequences or toast tables doesn't actually
     * break anything from the system's point of view, since internal
     * references are by attnum.  But it doesn't seem right to allow users to
     * change names that are hardcoded into the system, hence the following
     * restriction.
     */
    if relkind != RELKIND_RELATION as c_char
        && relkind != RELKIND_VIEW as c_char
        && relkind != RELKIND_MATVIEW as c_char
        && relkind != RELKIND_COMPOSITE_TYPE as c_char
        && relkind != RELKIND_INDEX as c_char
        && relkind != RELKIND_PARTITIONED_INDEX as c_char
        && relkind != RELKIND_FOREIGN_TABLE as c_char
        && relkind != RELKIND_PARTITIONED_TABLE as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "cannot rename columns of relation \"%s\"",
                NameStr(&raw const (*classform).relname)
            ),
            errdetail_relkind_not_supported(relkind)
        );
    }

    /*
     * permissions checking.  only the owner of a class can change its schema.
     */
    if !object_ownercheck(RelationRelationId as Oid, myrelid, GetUserId()) {
        aclcheck_error(
            ACLCHECK_NOT_OWNER,
            get_relkind_objtype(get_rel_relkind(myrelid)),
            NameStr(&raw const (*classform).relname),
        );
    }
    if !allowSystemTableMods && IsSystemClass(myrelid, classform) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!(
                "permission denied: \"%s\" is a system catalog",
                NameStr(&raw const (*classform).relname)
            )
        );
    }
}

/*
 *		renameatt_internal		- workhorse for renameatt
 *
 * Return value is the attribute number in the 'myrelid' relation.
 */
unsafe fn renameatt_internal(
    myrelid: Oid,
    oldattname: *const c_char,
    newattname: *const c_char,
    recurse: bool,
    recursing: bool,
    expected_parents: c_int,
    behavior: DropBehavior,
) -> AttrNumber {
    pg_func!(renameatt_internal);
    let targetrelation: Relation;
    let attrelation: Relation;
    let atttup: HeapTuple;
    let attform: Form_pg_attribute;
    let attnum: AttrNumber;

    /*
     * Grab an exclusive lock on the target table, which we will NOT release
     * until end of transaction.
     */
    targetrelation = relation_open(myrelid, AccessExclusiveLock);
    renameatt_check(myrelid, RelationGetForm(targetrelation), recursing);

    /*
     * if the 'recurse' flag is set then we are supposed to rename this
     * attribute in all classes that inherit from 'relname' (as well as in
     * 'relname').
     *
     * any permissions or problems with duplicate attributes will cause the
     * whole transaction to abort, which is what we want -- all or nothing.
     */
    if recurse {
        let child_oids: *mut List;
        /* uninitialized in the C; set by find_all_inheritors */
        let mut child_numparents: *mut List = NIL;
        let mut lo: *mut ListCell;
        let mut li: *mut ListCell;

        /*
         * we need the number of parents for each child so that the recursive
         * calls to renameatt() can determine whether there are any parents
         * outside the inheritance hierarchy being processed.
         */
        child_oids = find_all_inheritors(myrelid, AccessExclusiveLock, &raw mut child_numparents);

        /*
         * find_all_inheritors does the recursive search of the inheritance
         * hierarchy, so all we have to do is process all of the relids in the
         * list that it returns.
         */
        forboth!(lo, child_oids, li, child_numparents, {
            let childrelid: Oid = lfirst_oid(lo);
            let numparents: c_int = *lfirst_int(li);

            if childrelid == myrelid {
                continue;
            }
            /* note we need not recurse again */
            renameatt_internal(
                childrelid, oldattname, newattname, false, true, numparents, behavior,
            );
        });
    } else {
        /*
         * If we are told not to recurse, there had better not be any child
         * tables; else the rename would put them out of step.
         *
         * expected_parents will only be 0 if we are not already recursing.
         */
        if expected_parents == 0 && find_inheritance_children(myrelid, NoLock) != NIL {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!(
                    "inherited column \"%s\" must be renamed in child tables too",
                    oldattname
                )
            );
        }
    }

    /* rename attributes in typed tables of composite type */
    if (*(*targetrelation).rd_rel).relkind == RELKIND_COMPOSITE_TYPE as c_char {
        let child_oids: *mut List;
        let mut lo: *mut ListCell;

        child_oids = find_typed_table_dependencies(
            (*(*targetrelation).rd_rel).reltype,
            RelationGetRelationName(targetrelation),
            behavior,
        );

        foreach!(lo, child_oids, {
            renameatt_internal(
                lfirst_oid(lo),
                oldattname,
                newattname,
                true,
                true,
                0,
                behavior,
            );
        });
    }

    attrelation = table_open(AttributeRelationId as Oid, RowExclusiveLock);

    atttup = SearchSysCacheCopyAttName(myrelid, oldattname);
    if !HeapTupleIsValid(atttup) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_COLUMN),
            errmsg!("column \"%s\" does not exist", oldattname)
        );
    }
    attform = GETSTRUCT(atttup) as Form_pg_attribute;

    attnum = (*attform).attnum;
    if attnum <= 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot rename system column \"%s\"", oldattname)
        );
    }

    /*
     * if the attribute is inherited, forbid the renaming.  if this is a
     * top-level call to renameatt(), then expected_parents will be 0, so the
     * effect of this code will be to prohibit the renaming if the attribute
     * is inherited at all.  if this is a recursive call to renameatt(),
     * expected_parents will be the number of parents the current relation has
     * within the inheritance hierarchy being processed, so we'll prohibit the
     * renaming only if there are additional parents from elsewhere.
     */
    if (*attform).attinhcount as c_int > expected_parents {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TABLE_DEFINITION),
            errmsg!("cannot rename inherited column \"%s\"", oldattname)
        );
    }

    /* new name should not already exist */
    let _ = check_for_column_name_collision(targetrelation, newattname, false);

    /* apply the update */
    namestrcpy(&raw mut (*attform).attname, newattname);

    CatalogTupleUpdate(attrelation, &raw const (*atttup).t_self, atttup);

    InvokeObjectPostAlterHook(RelationRelationId as Oid, myrelid, attnum as c_int);

    heap_freetuple(atttup);

    table_close(attrelation, RowExclusiveLock);

    relation_close(targetrelation, NoLock); /* close rel but keep lock */

    attnum
}

/*
 * Perform permissions and integrity checks before acquiring a relation lock.
 */
#[allow(unused_variables)] /* rv, oldrelid and arg are unused in the C too */
unsafe extern "C" fn RangeVarCallbackForRenameAttribute(
    rv: *const RangeVar,
    relid: Oid,
    oldrelid: Oid,
    arg: *mut c_void,
) {
    let tuple: HeapTuple;
    let form: Form_pg_class;

    tuple = SearchSysCache1(RELOID, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(tuple) {
        return; /* concurrently dropped */
    }
    form = GETSTRUCT(tuple) as Form_pg_class;
    renameatt_check(relid, form, false);
    ReleaseSysCache(tuple);
}

/*
 *		renameatt		- changes the name of an attribute in a relation
 *
 * The returned ObjectAddress is that of the renamed column.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn renameatt(stmt: *mut RenameStmt) -> ObjectAddress {
    pg_func!(renameatt);
    let relid: Oid;
    let attnum: AttrNumber;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    /* lock level taken here should match renameatt_internal */
    relid = RangeVarGetRelidExtended(
        (*stmt).relation,
        AccessExclusiveLock,
        if (*stmt).missing_ok {
            RVR_MISSING_OK as uint32
        } else {
            0
        },
        Some(RangeVarCallbackForRenameAttribute),
        null_mut(),
    );

    if !OidIsValid(relid) {
        ereport!(
            NOTICE,
            errmsg!(
                "relation \"%s\" does not exist, skipping",
                (*(*stmt).relation).relname
            )
        );
        return InvalidObjectAddress;
    }

    attnum = renameatt_internal(
        relid,
        (*stmt).subname,         /* old att name */
        (*stmt).newname,         /* new att name */
        (*(*stmt).relation).inh, /* recursive? */
        false,                   /* recursing? */
        0,                       /* expected inhcount */
        (*stmt).behavior,
    );

    ObjectAddressSubSet(
        &raw mut address,
        RelationRelationId as Oid,
        relid,
        attnum as int32,
    );

    address
}

/*
 * same logic as renameatt_internal
 */
#[allow(unused_variables)] /* recursing is unused in the C too */
unsafe fn rename_constraint_internal(
    myrelid: Oid,
    mytypid: Oid,
    oldconname: *const c_char,
    newconname: *const c_char,
    recurse: bool,
    recursing: bool,
    expected_parents: c_int,
) -> ObjectAddress {
    pg_func!(rename_constraint_internal);
    let mut targetrelation: Relation = null_mut();
    let constraintOid: Oid;
    let tuple: HeapTuple;
    let con: Form_pg_constraint;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    Assert!(myrelid == 0 || mytypid == 0);

    if mytypid != 0 {
        constraintOid = get_domain_constraint_oid(mytypid, oldconname, false);
    } else {
        targetrelation = relation_open(myrelid, AccessExclusiveLock);

        /*
         * don't tell it whether we're recursing; we allow changing typed
         * tables here
         */
        renameatt_check(myrelid, RelationGetForm(targetrelation), false);

        constraintOid = get_relation_constraint_oid(myrelid, oldconname, false);
    }

    tuple = SearchSysCache1(CONSTROID, ObjectIdGetDatum(constraintOid));
    if !HeapTupleIsValid(tuple) {
        elog!(
            ERROR,
            "cache lookup failed for constraint %u",
            constraintOid
        );
    }
    con = GETSTRUCT(tuple) as Form_pg_constraint;

    if myrelid != 0
        && ((*con).contype == CONSTRAINT_CHECK as c_char
            || (*con).contype == CONSTRAINT_NOTNULL as c_char)
        && !(*con).connoinherit
    {
        if recurse {
            let child_oids: *mut List;
            /* uninitialized in the C; set by find_all_inheritors */
            let mut child_numparents: *mut List = NIL;
            let mut lo: *mut ListCell;
            let mut li: *mut ListCell;

            child_oids =
                find_all_inheritors(myrelid, AccessExclusiveLock, &raw mut child_numparents);

            forboth!(lo, child_oids, li, child_numparents, {
                let childrelid: Oid = lfirst_oid(lo);
                let numparents: c_int = *lfirst_int(li);

                if childrelid == myrelid {
                    continue;
                }

                rename_constraint_internal(
                    childrelid, InvalidOid, oldconname, newconname, false, true, numparents,
                );
            });
        } else if expected_parents == 0 && find_inheritance_children(myrelid, NoLock) != NIL {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!(
                    "inherited constraint \"%s\" must be renamed in child tables too",
                    oldconname
                )
            );
        }

        if (*con).coninhcount as c_int > expected_parents {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!("cannot rename inherited constraint \"%s\"", oldconname)
            );
        }
    }

    if (*con).conindid != 0
        && ((*con).contype == CONSTRAINT_PRIMARY as c_char
            || (*con).contype == CONSTRAINT_UNIQUE as c_char
            || (*con).contype == CONSTRAINT_EXCLUSION as c_char)
    {
        /* rename the index; this renames the constraint as well */
        RenameRelationInternal((*con).conindid, newconname, false, true);
    } else {
        RenameConstraintById(constraintOid, newconname);
    }

    ObjectAddressSet(&raw mut address, ConstraintRelationId as Oid, constraintOid);

    ReleaseSysCache(tuple);

    if !targetrelation.is_null() {
        /*
         * Invalidate relcache so as others can see the new constraint name.
         */
        CacheInvalidateRelcache(targetrelation);

        relation_close(targetrelation, NoLock); /* close rel but keep lock */
    }

    address
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn RenameConstraint(stmt: *mut RenameStmt) -> ObjectAddress {
    pg_func!(RenameConstraint);
    let mut relid: Oid = InvalidOid;
    let mut typid: Oid = InvalidOid;

    if (*stmt).renameType == OBJECT_DOMCONSTRAINT {
        let rel: Relation;
        let tup: HeapTuple;

        typid = typenameTypeId(
            null_mut(),
            makeTypeNameFromNameList(castNode::<List, Node>(T_List, (*stmt).object)),
        );
        rel = table_open(TypeRelationId as Oid, RowExclusiveLock);
        tup = SearchSysCache1(TYPEOID, ObjectIdGetDatum(typid));
        if !HeapTupleIsValid(tup) {
            elog!(ERROR, "cache lookup failed for type %u", typid);
        }
        checkDomainOwner(tup);
        ReleaseSysCache(tup);
        table_close(rel, NoLock);
    } else {
        /* lock level taken here should match rename_constraint_internal */
        relid = RangeVarGetRelidExtended(
            (*stmt).relation,
            AccessExclusiveLock,
            if (*stmt).missing_ok {
                RVR_MISSING_OK as uint32
            } else {
                0
            },
            Some(RangeVarCallbackForRenameAttribute),
            null_mut(),
        );
        if !OidIsValid(relid) {
            ereport!(
                NOTICE,
                errmsg!(
                    "relation \"%s\" does not exist, skipping",
                    (*(*stmt).relation).relname
                )
            );
            return InvalidObjectAddress;
        }
    }

    rename_constraint_internal(
        relid,
        typid,
        (*stmt).subname,
        (*stmt).newname,
        !(*stmt).relation.is_null() && (*(*stmt).relation).inh, /* recursive? */
        false,                                                  /* recursing? */
        0,                                                      /* expected inhcount */
    )
}

/*
 * Execute ALTER TABLE/INDEX/SEQUENCE/VIEW/MATERIALIZED VIEW/FOREIGN TABLE
 * RENAME
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RenameRelation(stmt: *mut RenameStmt) -> ObjectAddress {
    pg_func!(RenameRelation);
    let mut is_index_stmt: bool = (*stmt).renameType == OBJECT_INDEX;
    let mut relid: Oid;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    /*
     * Grab an exclusive lock on the target table, index, sequence, view,
     * materialized view, or foreign table, which we will NOT release until
     * end of transaction.
     *
     * Lock level used here should match RenameRelationInternal, to avoid lock
     * escalation.  However, because ALTER INDEX can be used with any relation
     * type, we mustn't believe without verification.
     */
    loop {
        let lockmode: LOCKMODE;
        let relkind: c_char;
        let obj_is_index: bool;

        lockmode = if is_index_stmt {
            ShareUpdateExclusiveLock
        } else {
            AccessExclusiveLock
        };

        relid = RangeVarGetRelidExtended(
            (*stmt).relation,
            lockmode,
            if (*stmt).missing_ok {
                RVR_MISSING_OK as uint32
            } else {
                0
            },
            Some(RangeVarCallbackForAlterRelation),
            stmt.cast::<c_void>(),
        );

        if !OidIsValid(relid) {
            ereport!(
                NOTICE,
                errmsg!(
                    "relation \"%s\" does not exist, skipping",
                    (*(*stmt).relation).relname
                )
            );
            return InvalidObjectAddress;
        }

        /*
         * We allow mismatched statement and object types (e.g., ALTER INDEX
         * to rename a table), but we might've used the wrong lock level.  If
         * that happens, retry with the correct lock level.  We don't bother
         * if we already acquired AccessExclusiveLock with an index, however.
         */
        relkind = get_rel_relkind(relid);
        obj_is_index =
            relkind == RELKIND_INDEX as c_char || relkind == RELKIND_PARTITIONED_INDEX as c_char;
        if obj_is_index || is_index_stmt == obj_is_index {
            break;
        }

        UnlockRelationOid(relid, lockmode);
        is_index_stmt = obj_is_index;
    }

    /* Do the work */
    RenameRelationInternal(relid, (*stmt).newname, false, is_index_stmt);

    ObjectAddressSet(&raw mut address, RelationRelationId as Oid, relid);

    address
}

/*
 *		RenameRelationInternal - change the name of a relation
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RenameRelationInternal(
    myrelid: Oid,
    newrelname: *const c_char,
    is_internal: bool,
    is_index: bool,
) {
    pg_func!(RenameRelationInternal);
    let targetrelation: Relation;
    let relrelation: Relation; /* for RELATION relation */
    let otid: ItemPointerData;
    let reltup: HeapTuple;
    let relform: Form_pg_class;
    let namespaceId: Oid;

    /*
     * Grab a lock on the target relation, which we will NOT release until end
     * of transaction.  We need at least a self-exclusive lock so that
     * concurrent DDL doesn't overwrite the rename if they start updating
     * while still seeing the old version.  The lock also guards against
     * triggering relcache reloads in concurrent sessions, which might not
     * handle this information changing under them.  For indexes, we can use a
     * reduced lock level because RelationReloadIndexInfo() handles indexes
     * specially.
     */
    targetrelation = relation_open(
        myrelid,
        if is_index {
            ShareUpdateExclusiveLock
        } else {
            AccessExclusiveLock
        },
    );
    namespaceId = RelationGetNamespace(targetrelation);

    /*
     * Find relation's pg_class tuple, and make sure newrelname isn't in use.
     */
    relrelation = table_open(RelationRelationId as Oid, RowExclusiveLock);

    reltup = SearchSysCacheLockedCopy1(RELOID, ObjectIdGetDatum(myrelid));
    if !HeapTupleIsValid(reltup) {
        /* shouldn't happen */
        elog!(ERROR, "cache lookup failed for relation %u", myrelid);
    }
    otid = (*reltup).t_self;
    relform = GETSTRUCT(reltup) as Form_pg_class;

    if get_relname_relid(newrelname, namespaceId) != InvalidOid {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_TABLE),
            errmsg!("relation \"%s\" already exists", newrelname)
        );
    }

    /*
     * RenameRelation is careful not to believe the caller's idea of the
     * relation kind being handled.  We don't have to worry about this, but
     * let's not be totally oblivious to it.  We can process an index as
     * not-an-index, but not the other way around.
     */
    Assert!(
        !is_index
            || is_index
                == ((*(*targetrelation).rd_rel).relkind == RELKIND_INDEX as c_char
                    || (*(*targetrelation).rd_rel).relkind == RELKIND_PARTITIONED_INDEX as c_char)
    );

    /*
     * Update pg_class tuple with new relname.  (Scribbling on reltup is OK
     * because it's a copy...)
     */
    namestrcpy(&raw mut (*relform).relname, newrelname);

    CatalogTupleUpdate(relrelation, &raw const otid, reltup);
    UnlockTuple(relrelation, &raw const otid, InplaceUpdateTupleLock);

    InvokeObjectPostAlterHookArg(
        RelationRelationId as Oid,
        myrelid,
        0,
        InvalidOid,
        is_internal,
    );

    heap_freetuple(reltup);
    table_close(relrelation, RowExclusiveLock);

    /*
     * Also rename the associated type, if any.
     */
    if OidIsValid((*(*targetrelation).rd_rel).reltype) {
        RenameTypeInternal((*(*targetrelation).rd_rel).reltype, newrelname, namespaceId);
    }

    /*
     * Also rename the associated constraint, if any.
     */
    if (*(*targetrelation).rd_rel).relkind == RELKIND_INDEX as c_char
        || (*(*targetrelation).rd_rel).relkind == RELKIND_PARTITIONED_INDEX as c_char
    {
        let constraintId: Oid = get_index_constraint(myrelid);

        if OidIsValid(constraintId) {
            RenameConstraintById(constraintId, newrelname);
        }
    }

    /*
     * Close rel, but keep lock!
     */
    relation_close(targetrelation, NoLock);
}

/*
 *		ResetRelRewrite - reset relrewrite
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResetRelRewrite(myrelid: Oid) {
    pg_func!(ResetRelRewrite);
    let relrelation: Relation; /* for RELATION relation */
    let reltup: HeapTuple;
    let relform: Form_pg_class;

    /*
     * Find relation's pg_class tuple.
     */
    relrelation = table_open(RelationRelationId as Oid, RowExclusiveLock);

    reltup = SearchSysCacheCopy1(RELOID, ObjectIdGetDatum(myrelid));
    if !HeapTupleIsValid(reltup) {
        /* shouldn't happen */
        elog!(ERROR, "cache lookup failed for relation %u", myrelid);
    }
    relform = GETSTRUCT(reltup) as Form_pg_class;

    /*
     * Update pg_class tuple.
     */
    (*relform).relrewrite = InvalidOid;

    CatalogTupleUpdate(relrelation, &raw const (*reltup).t_self, reltup);

    heap_freetuple(reltup);
    table_close(relrelation, RowExclusiveLock);
}

/*
 * Disallow ALTER TABLE (and similar commands) when the current backend has
 * any open reference to the target table besides the one just acquired by
 * the calling command; this implies there's an open cursor or active plan.
 * We need this check because our lock doesn't protect us against stomping
 * on our own foot, only other people's feet!
 *
 * For ALTER TABLE, the only case known to cause serious trouble is ALTER
 * COLUMN TYPE, and some changes are obviously pretty benign, so this could
 * possibly be relaxed to only error out for certain types of alterations.
 * But the use-case for allowing any of these things is not obvious, so we
 * won't work hard at it for now.
 *
 * We also reject these commands if there are any pending AFTER trigger events
 * for the rel.  This is certainly necessary for the rewriting variants of
 * ALTER TABLE, because they don't preserve tuple TIDs and so the pending
 * events would try to fetch the wrong tuples.  It might be overly cautious
 * in other cases, but again it seems better to err on the side of paranoia.
 *
 * REINDEX calls this with "rel" referencing the index to be rebuilt; here
 * we are worried about active indexscans on the index.  The trigger-event
 * check can be skipped, since we are doing no damage to the parent table.
 *
 * The statement name (eg, "ALTER TABLE") is passed for use in error messages.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckTableNotInUse(rel: Relation, stmt: *const c_char) {
    pg_func!(CheckTableNotInUse);
    let expected_refcnt: c_int;

    expected_refcnt = if (*rel).rd_isnailed { 2 } else { 1 };
    if (*rel).rd_refcnt != expected_refcnt {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_IN_USE),
            /* translator: first %s is a SQL command, eg ALTER TABLE */
            errmsg!(
                "cannot %s \"%s\" because it is being used by active queries in this session",
                stmt,
                RelationGetRelationName(rel)
            )
        );
    }

    if (*(*rel).rd_rel).relkind != RELKIND_INDEX as c_char
        && (*(*rel).rd_rel).relkind != RELKIND_PARTITIONED_INDEX as c_char
        && AfterTriggerPendingOnRel(RelationGetRelid(rel))
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_IN_USE),
            /* translator: first %s is a SQL command, eg ALTER TABLE */
            errmsg!(
                "cannot %s \"%s\" because it has pending trigger events",
                stmt,
                RelationGetRelationName(rel)
            )
        );
    }
}

/*
 * CheckAlterTableIsSafe
 *		Verify that it's safe to allow ALTER TABLE on this relation.
 *
 * This consists of CheckTableNotInUse() plus a check that the relation
 * isn't another session's temp table.  We must split out the temp-table
 * check because there are callers of CheckTableNotInUse() that don't want
 * that, notably DROP TABLE.  (We must allow DROP or we couldn't clean out
 * an orphaned temp schema.)  Compare truncate_check_activity().
 */
unsafe fn CheckAlterTableIsSafe(rel: Relation) {
    pg_func!(CheckAlterTableIsSafe);

    /*
     * Don't allow ALTER on temp tables of other backends.  Their local buffer
     * manager is not going to cope if we need to change the table's contents.
     * Even if we don't, there may be optimizations that assume temp tables
     * aren't subject to such interference.
     */
    if RELATION_IS_OTHER_TEMP(rel) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot alter temporary tables of other sessions")
        );
    }

    /*
     * Also check for active uses of the relation in the current transaction,
     * including open scans and pending AFTER trigger events.
     */
    CheckTableNotInUse(rel, c"ALTER TABLE".as_ptr());
}

/*
 * AlterTableLookupRelation
 *		Look up, and lock, the OID for the relation named by an alter table
 *		statement.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterTableLookupRelation(
    stmt: *mut AlterTableStmt,
    lockmode: LOCKMODE,
) -> Oid {
    RangeVarGetRelidExtended(
        (*stmt).relation,
        lockmode,
        if (*stmt).missing_ok {
            RVR_MISSING_OK as uint32
        } else {
            0
        },
        Some(RangeVarCallbackForAlterRelation),
        stmt.cast::<c_void>(),
    )
}

/*
 * AlterTable
 *		Execute ALTER TABLE, which can be a list of subcommands
 *
 * ALTER TABLE is performed in three phases:
 *		1. Examine subcommands and perform pre-transformation checking.
 *		2. Validate and transform subcommands, and update system catalogs.
 *		3. Scan table(s) to check new constraints, and optionally recopy
 *		   the data into new table(s).
 * Phase 3 is not performed unless one or more of the subcommands requires
 * it.  The intention of this design is to allow multiple independent
 * updates of the table schema to be performed with only one pass over the
 * data.
 *
 * ATPrepCmd performs phase 1.  A "work queue" entry is created for
 * each table to be affected (there may be multiple affected tables if the
 * commands traverse a table inheritance hierarchy).  Also we do preliminary
 * validation of the subcommands.  Because earlier subcommands may change
 * the catalog state seen by later commands, there are limits to what can
 * be done in this phase.  Generally, this phase acquires table locks,
 * checks permissions and relkind, and recurses to find child tables.
 *
 * ATRewriteCatalogs performs phase 2 for each affected table.
 * Certain subcommands need to be performed before others to avoid
 * unnecessary conflicts; for example, DROP COLUMN should come before
 * ADD COLUMN.  Therefore phase 1 divides the subcommands into multiple
 * lists, one for each logical "pass" of phase 2.
 *
 * ATRewriteTables performs phase 3 for those tables that need it.
 *
 * For most subcommand types, phases 2 and 3 do no explicit recursion,
 * since phase 1 already does it.  However, for certain subcommand types
 * it is only possible to determine how to recurse at phase 2 time; for
 * those cases, phase 1 sets the cmd->recurse flag.
 *
 * Thanks to the magic of MVCC, an error anywhere along the way rolls back
 * the whole operation; we don't have to do anything special to clean up.
 *
 * The caller must lock the relation, with an appropriate lock level
 * for the subcommands requested, using AlterTableGetLockLevel(stmt->cmds)
 * or higher. We pass the lock level down
 * so that we can apply it recursively to inherited tables. Note that the
 * lock level we want as we recurse might well be higher than required for
 * that specific subcommand. So we pass down the overall lock requirement,
 * rather than reassess it at lower levels.
 *
 * The caller also provides a "context" which is to be passed back to
 * utility.c when we need to execute a subcommand such as CREATE INDEX.
 * Some of the fields therein, such as the relid, are used here as well.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterTable(
    stmt: *mut AlterTableStmt,
    lockmode: LOCKMODE,
    context: *mut AlterTableUtilityContext,
) {
    let rel: Relation;

    /* Caller is required to provide an adequate lock. */
    rel = relation_open((*context).relid, NoLock);

    CheckAlterTableIsSafe(rel);

    ATController(
        stmt,
        rel,
        (*stmt).cmds,
        (*(*stmt).relation).inh,
        lockmode,
        context,
    );
}

/*
 * AlterTableInternal
 *
 * ALTER TABLE with target specified by OID
 *
 * We do not reject if the relation is already open, because it's quite
 * likely that one or more layers of caller have it open.  That means it
 * is unsafe to use this entry point for alterations that could break
 * existing query plans.  On the assumption it's not used for such, we
 * don't have to reject pending AFTER triggers, either.
 *
 * Also, since we don't have an AlterTableUtilityContext, this cannot be
 * used for any subcommand types that require parse transformation or
 * could generate subcommands that have to be passed to ProcessUtility.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterTableInternal(relid: Oid, cmds: *mut List, recurse: bool) {
    let rel: Relation;
    let lockmode: LOCKMODE = AlterTableGetLockLevel(cmds);

    rel = relation_open(relid, lockmode);

    EventTriggerAlterTableRelid(relid);

    ATController(null_mut(), rel, cmds, recurse, lockmode, null_mut());
}

/*
 * AlterTableGetLockLevel
 *
 * Sets the overall lock level required for the supplied list of subcommands.
 * Policy for doing this set according to needs of AlterTable(), see
 * comments there for overall explanation.
 *
 * Function is called before and after parsing, so it must give same
 * answer each time it is called. Some subcommands are transformed
 * into other subcommand types, so the transform must never be made to a
 * lower lock level than previously assigned. All transforms are noted below.
 *
 * Since this is called before we lock the table we cannot use table metadata
 * to influence the type of lock we acquire.
 *
 * There should be no lockmodes hardcoded into the subcommand functions. All
 * lockmode decisions for ALTER TABLE are made here only. The one exception is
 * ALTER TABLE RENAME which is treated as a different statement type T_RenameStmt
 * and does not travel through this section of code and cannot be combined with
 * any of the subcommands given here.
 *
 * Note that Hot Standby only knows about AccessExclusiveLocks on the primary
 * so any changes that might affect SELECTs running on standbys need to use
 * AccessExclusiveLocks even if you think a lesser lock would do, unless you
 * have a solution for that also.
 *
 * Also note that pg_dump uses only an AccessShareLock, meaning that anything
 * that takes a lock less than AccessExclusiveLock can change object definitions
 * while pg_dump is running. Be careful to check that the appropriate data is
 * derived by pg_dump using an MVCC snapshot, rather than syscache lookups,
 * otherwise we might end up with an inconsistent dump that can't restore.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterTableGetLockLevel(cmds: *mut List) -> LOCKMODE {
    pg_func!(AlterTableGetLockLevel);
    /*
     * This only works if we read catalog tables using MVCC snapshots.
     */
    let mut lcmd: *mut ListCell;
    let mut lockmode: LOCKMODE = ShareUpdateExclusiveLock;

    foreach!(lcmd, cmds, {
        let cmd: *mut AlterTableCmd = *lfirst(lcmd) as *mut AlterTableCmd;
        let mut cmd_lockmode: LOCKMODE = AccessExclusiveLock; /* default for compiler */

        match (*cmd).subtype {
            /*
             * These subcommands rewrite the heap, so require full locks.
             */
            AT_AddColumn /* may rewrite heap, in some cases and visible
                          * to SELECT */
            | AT_SetAccessMethod /* must rewrite heap */
            | AT_SetTableSpace /* must rewrite heap */
            | AT_AlterColumnType /* must rewrite heap */ => {
                cmd_lockmode = AccessExclusiveLock;
            }

            /*
             * These subcommands may require addition of toast tables. If
             * we add a toast table to a table currently being scanned, we
             * might miss data added to the new toast table by concurrent
             * insert transactions.
             */
            AT_SetStorage /* may add toast tables, see
                           * ATRewriteCatalogs() */ => {
                cmd_lockmode = AccessExclusiveLock;
            }

            /*
             * Removing constraints can affect SELECTs that have been
             * optimized assuming the constraint holds true. See also
             * CloneFkReferenced.
             */
            AT_DropConstraint /* as DROP INDEX */
            | AT_DropNotNull /* may change some SQL plans */ => {
                cmd_lockmode = AccessExclusiveLock;
            }

            /*
             * Subcommands that may be visible to concurrent SELECTs
             */
            AT_DropColumn /* change visible to SELECT */
            | AT_AddColumnToView /* CREATE VIEW */
            | AT_DropOids /* used to equiv to DropColumn */
            | AT_EnableAlwaysRule /* may change SELECT rules */
            | AT_EnableReplicaRule /* may change SELECT rules */
            | AT_EnableRule /* may change SELECT rules */
            | AT_DisableRule /* may change SELECT rules */ => {
                cmd_lockmode = AccessExclusiveLock;
            }

            /*
             * Changing owner may remove implicit SELECT privileges
             */
            AT_ChangeOwner /* change visible to SELECT */ => {
                cmd_lockmode = AccessExclusiveLock;
            }

            /*
             * Changing foreign table options may affect optimization.
             */
            AT_GenericOptions | AT_AlterColumnGenericOptions => {
                cmd_lockmode = AccessExclusiveLock;
            }

            /*
             * These subcommands affect write operations only.
             */
            AT_EnableTrig
            | AT_EnableAlwaysTrig
            | AT_EnableReplicaTrig
            | AT_EnableTrigAll
            | AT_EnableTrigUser
            | AT_DisableTrig
            | AT_DisableTrigAll
            | AT_DisableTrigUser => {
                cmd_lockmode = ShareRowExclusiveLock;
            }

            /*
             * These subcommands affect write operations only. XXX
             * Theoretically, these could be ShareRowExclusiveLock.
             */
            AT_ColumnDefault
            | AT_CookedColumnDefault
            | AT_AlterConstraint
            | AT_AddIndex /* from ADD CONSTRAINT */
            | AT_AddIndexConstraint
            | AT_ReplicaIdentity
            | AT_SetNotNull
            | AT_EnableRowSecurity
            | AT_DisableRowSecurity
            | AT_ForceRowSecurity
            | AT_NoForceRowSecurity
            | AT_AddIdentity
            | AT_DropIdentity
            | AT_SetIdentity
            | AT_SetExpression
            | AT_DropExpression
            | AT_SetCompression => {
                cmd_lockmode = AccessExclusiveLock;
            }

            AT_AddConstraint
            | AT_ReAddConstraint /* becomes AT_AddConstraint */
            | AT_ReAddDomainConstraint /* becomes AT_AddConstraint */ => {
                if IsA((*cmd).def, T_Constraint) {
                    let con: *mut Constraint = (*cmd).def as *mut Constraint;

                    match (*con).contype {
                        CONSTR_EXCLUSION | CONSTR_PRIMARY | CONSTR_UNIQUE => {
                            /*
                             * Cases essentially the same as CREATE INDEX. We
                             * could reduce the lock strength to ShareLock if
                             * we can work out how to allow concurrent catalog
                             * updates. XXX Might be set down to
                             * ShareRowExclusiveLock but requires further
                             * analysis.
                             */
                            cmd_lockmode = AccessExclusiveLock;
                        }
                        CONSTR_FOREIGN => {
                            /*
                             * We add triggers to both tables when we add a
                             * Foreign Key, so the lock level must be at least
                             * as strong as CREATE TRIGGER.
                             */
                            cmd_lockmode = ShareRowExclusiveLock;
                        }

                        _ => {
                            cmd_lockmode = AccessExclusiveLock;
                        }
                    }
                }
            }

            /*
             * These subcommands affect inheritance behaviour. Queries
             * started before us will continue to see the old inheritance
             * behaviour, while queries started after we commit will see
             * new behaviour. No need to prevent reads or writes to the
             * subtable while we hook it up though. Changing the TupDesc
             * may be a problem, so keep highest lock.
             */
            AT_AddInherit | AT_DropInherit => {
                cmd_lockmode = AccessExclusiveLock;
            }

            /*
             * These subcommands affect implicit row type conversion. They
             * have affects similar to CREATE/DROP CAST on queries. don't
             * provide for invalidating parse trees as a result of such
             * changes, so we keep these at AccessExclusiveLock.
             */
            AT_AddOf | AT_DropOf => {
                cmd_lockmode = AccessExclusiveLock;
            }

            /*
             * Only used by CREATE OR REPLACE VIEW which must conflict
             * with an SELECTs currently using the view.
             */
            AT_ReplaceRelOptions => {
                cmd_lockmode = AccessExclusiveLock;
            }

            /*
             * These subcommands affect general strategies for performance
             * and maintenance, though don't change the semantic results
             * from normal data reads and writes. Delaying an ALTER TABLE
             * behind currently active writes only delays the point where
             * the new strategy begins to take effect, so there is no
             * benefit in waiting. In this case the minimum restriction
             * applies: we don't currently allow concurrent catalog
             * updates.
             */
            AT_SetStatistics /* Uses MVCC in getTableAttrs() */
            | AT_ClusterOn /* Uses MVCC in getIndexes() */
            | AT_DropCluster /* Uses MVCC in getIndexes() */
            | AT_SetOptions /* Uses MVCC in getTableAttrs() */
            | AT_ResetOptions /* Uses MVCC in getTableAttrs() */ => {
                cmd_lockmode = ShareUpdateExclusiveLock;
            }

            AT_SetLogged | AT_SetUnLogged => {
                cmd_lockmode = AccessExclusiveLock;
            }

            AT_ValidateConstraint /* Uses MVCC in getConstraints() */ => {
                cmd_lockmode = ShareUpdateExclusiveLock;
            }

            /*
             * Rel options are more complex than first appears. Options
             * are set here for tables, views and indexes; for historical
             * reasons these can all be used with ALTER TABLE, so we can't
             * decide between them using the basic grammar.
             */
            AT_SetRelOptions /* Uses MVCC in getIndexes() and
                              * getTables() */
            | AT_ResetRelOptions /* Uses MVCC in getIndexes() and
                                  * getTables() */ => {
                cmd_lockmode = AlterTableGetRelOptionsLockLevel((*cmd).def as *mut List);
            }

            AT_AttachPartition => {
                cmd_lockmode = ShareUpdateExclusiveLock;
            }

            AT_DetachPartition => {
                if (*((*cmd).def as *mut PartitionCmd)).concurrent {
                    cmd_lockmode = ShareUpdateExclusiveLock;
                } else {
                    cmd_lockmode = AccessExclusiveLock;
                }
            }

            AT_DetachPartitionFinalize => {
                cmd_lockmode = ShareUpdateExclusiveLock;
            }

            _ => {
                /* oops */
                elog!(
                    ERROR,
                    "unrecognized alter table type: %d",
                    (*cmd).subtype as c_int
                );
            }
        }

        /*
         * Take the greatest lockmode from any subcommand
         */
        if cmd_lockmode > lockmode {
            lockmode = cmd_lockmode;
        }
    });

    lockmode
}

/*
 * ATController provides top level control over the phases.
 *
 * parsetree is passed in to allow it to be passed to event triggers
 * when requested.
 */
unsafe fn ATController(
    parsetree: *mut AlterTableStmt,
    rel: Relation,
    cmds: *mut List,
    recurse: bool,
    lockmode: LOCKMODE,
    context: *mut AlterTableUtilityContext,
) {
    let mut wqueue: *mut List = NIL;
    let mut lcmd: *mut ListCell;

    /* Phase 1: preliminary examination of commands, create work queue */
    foreach!(lcmd, cmds, {
        let cmd: *mut AlterTableCmd = *lfirst(lcmd) as *mut AlterTableCmd;

        ATPrepCmd(&raw mut wqueue, rel, cmd, recurse, false, lockmode, context);
    });

    /* Close the relation, but keep lock until commit */
    relation_close(rel, NoLock);

    /* Phase 2: update system catalogs */
    ATRewriteCatalogs(&raw mut wqueue, lockmode, context);

    /* Phase 3: scan/rewrite tables as needed, and run afterStmts */
    ATRewriteTables(parsetree, &raw mut wqueue, lockmode, context);
}

/*
 * ATPrepCmd
 *
 * Traffic cop for ALTER TABLE Phase 1 operations, including simple
 * recursion and permission checks.
 *
 * Caller must have acquired appropriate lock type on relation already.
 * This lock should be held until commit.
 */
unsafe fn ATPrepCmd(
    wqueue: *mut *mut List,
    rel: Relation,
    mut cmd: *mut AlterTableCmd,
    recurse: bool,
    recursing: bool,
    lockmode: LOCKMODE,
    context: *mut AlterTableUtilityContext,
) {
    pg_func!(ATPrepCmd);
    let tab: *mut AlteredTableInfo;
    #[allow(unused_assignments)] /* the C's initializer, never read */
    let mut pass: AlterTablePass = AT_PASS_UNSET;

    /* Find or create work queue entry for this table */
    tab = ATGetQueueEntry(wqueue, rel);

    /*
     * Disallow any ALTER TABLE other than ALTER TABLE DETACH FINALIZE on
     * partitions that are pending detach.
     */
    if (*(*rel).rd_rel).relispartition
        && (*cmd).subtype != AT_DetachPartitionFinalize
        && PartitionHasPendingDetach(RelationGetRelid(rel))
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "cannot alter partition \"%s\" with an incomplete detach",
                RelationGetRelationName(rel)
            ),
            errhint!(
                "Use ALTER TABLE ... DETACH PARTITION ... FINALIZE to complete the pending detach operation."
            )
        );
    }

    /*
     * Copy the original subcommand for each table, so we can scribble on it.
     * This avoids conflicts when different child tables need to make
     * different parse transformations (for example, the same column may have
     * different column numbers in different children).
     */
    cmd = copyObject(cmd);

    /*
     * Do permissions and relkind checking, recursion to child tables if
     * needed, and any additional phase-1 processing needed.  (But beware of
     * adding any processing that looks at table details that another
     * subcommand could change.  In some cases we reject multiple subcommands
     * that could try to change the same state in contrary ways.)
     */
    match (*cmd).subtype {
        AT_AddColumn => {
            /* ADD COLUMN */
            ATSimplePermissions(
                (*cmd).subtype,
                rel,
                ATT_TABLE | ATT_PARTITIONED_TABLE | ATT_COMPOSITE_TYPE | ATT_FOREIGN_TABLE,
            );
            ATPrepAddColumn(
                wqueue, rel, recurse, recursing, false, cmd, lockmode, context,
            );
            /* Recursion occurs during execution phase */
            pass = AT_PASS_ADD_COL;
        }
        AT_AddColumnToView => {
            /* add column via CREATE OR REPLACE VIEW */
            ATSimplePermissions((*cmd).subtype, rel, ATT_VIEW);
            ATPrepAddColumn(
                wqueue, rel, recurse, recursing, true, cmd, lockmode, context,
            );
            /* Recursion occurs during execution phase */
            pass = AT_PASS_ADD_COL;
        }
        AT_ColumnDefault => {
            /* ALTER COLUMN DEFAULT */

            /*
             * We allow defaults on views so that INSERT into a view can have
             * default-ish behavior.  This works because the rewriter
             * substitutes default values into INSERTs before it expands
             * rules.
             */
            ATSimplePermissions(
                (*cmd).subtype,
                rel,
                ATT_TABLE | ATT_PARTITIONED_TABLE | ATT_VIEW | ATT_FOREIGN_TABLE,
            );
            ATSimpleRecursion(wqueue, rel, cmd, recurse, lockmode, context);
            /* No command-specific prep needed */
            pass = if !(*cmd).def.is_null() {
                AT_PASS_ADD_OTHERCONSTR
            } else {
                AT_PASS_DROP
            };
        }
        AT_CookedColumnDefault => {
            /* add a pre-cooked default */
            /* This is currently used only in CREATE TABLE */
            /* (so the permission check really isn't necessary) */
            ATSimplePermissions(
                (*cmd).subtype,
                rel,
                ATT_TABLE | ATT_PARTITIONED_TABLE | ATT_FOREIGN_TABLE,
            );
            /* This command never recurses */
            pass = AT_PASS_ADD_OTHERCONSTR;
        }
        AT_AddIdentity => {
            ATSimplePermissions(
                (*cmd).subtype,
                rel,
                ATT_TABLE | ATT_PARTITIONED_TABLE | ATT_VIEW | ATT_FOREIGN_TABLE,
            );
            /* Set up recursion for phase 2; no other prep needed */
            if recurse {
                (*cmd).recurse = true;
            }
            pass = AT_PASS_ADD_OTHERCONSTR;
        }
        AT_SetIdentity => {
            ATSimplePermissions(
                (*cmd).subtype,
                rel,
                ATT_TABLE | ATT_PARTITIONED_TABLE | ATT_VIEW | ATT_FOREIGN_TABLE,
            );
            /* Set up recursion for phase 2; no other prep needed */
            if recurse {
                (*cmd).recurse = true;
            }
            /* This should run after AddIdentity, so do it in MISC pass */
            pass = AT_PASS_MISC;
        }
        AT_DropIdentity => {
            ATSimplePermissions(
                (*cmd).subtype,
                rel,
                ATT_TABLE | ATT_PARTITIONED_TABLE | ATT_VIEW | ATT_FOREIGN_TABLE,
            );
            /* Set up recursion for phase 2; no other prep needed */
            if recurse {
                (*cmd).recurse = true;
            }
            pass = AT_PASS_DROP;
        }
        AT_DropNotNull => {
            /* ALTER COLUMN DROP NOT NULL */
            ATSimplePermissions(
                (*cmd).subtype,
                rel,
                ATT_TABLE | ATT_PARTITIONED_TABLE | ATT_FOREIGN_TABLE,
            );
            /* Set up recursion for phase 2; no other prep needed */
            if recurse {
                (*cmd).recurse = true;
            }
            pass = AT_PASS_DROP;
        }
        AT_SetNotNull => {
            /* ALTER COLUMN SET NOT NULL */
            ATSimplePermissions(
                (*cmd).subtype,
                rel,
                ATT_TABLE | ATT_PARTITIONED_TABLE | ATT_FOREIGN_TABLE,
            );
            /* Set up recursion for phase 2; no other prep needed */
            if recurse {
                (*cmd).recurse = true;
            }
            pass = AT_PASS_COL_ATTRS;
        }
        AT_SetExpression => {
            /* ALTER COLUMN SET EXPRESSION */
            ATSimplePermissions(
                (*cmd).subtype,
                rel,
                ATT_TABLE | ATT_PARTITIONED_TABLE | ATT_FOREIGN_TABLE,
            );
            ATSimpleRecursion(wqueue, rel, cmd, recurse, lockmode, context);
            pass = AT_PASS_SET_EXPRESSION;
        }
        AT_DropExpression => {
            /* ALTER COLUMN DROP EXPRESSION */
            ATSimplePermissions(
                (*cmd).subtype,
                rel,
                ATT_TABLE | ATT_PARTITIONED_TABLE | ATT_FOREIGN_TABLE,
            );
            ATSimpleRecursion(wqueue, rel, cmd, recurse, lockmode, context);
            ATPrepDropExpression(rel, cmd, recurse, recursing, lockmode);
            pass = AT_PASS_DROP;
        }
        AT_SetStatistics => {
            /* ALTER COLUMN SET STATISTICS */
            ATSimplePermissions(
                (*cmd).subtype,
                rel,
                ATT_TABLE
                    | ATT_PARTITIONED_TABLE
                    | ATT_MATVIEW
                    | ATT_INDEX
                    | ATT_PARTITIONED_INDEX
                    | ATT_FOREIGN_TABLE,
            );
            ATSimpleRecursion(wqueue, rel, cmd, recurse, lockmode, context);
            /* No command-specific prep needed */
            pass = AT_PASS_MISC;
        }
        AT_SetOptions /* ALTER COLUMN SET ( options ) */
        | AT_ResetOptions /* ALTER COLUMN RESET ( options ) */ => {
            ATSimplePermissions(
                (*cmd).subtype,
                rel,
                ATT_TABLE | ATT_PARTITIONED_TABLE | ATT_MATVIEW | ATT_FOREIGN_TABLE,
            );
            /* This command never recurses */
            pass = AT_PASS_MISC;
        }
        AT_SetStorage => {
            /* ALTER COLUMN SET STORAGE */
            ATSimplePermissions(
                (*cmd).subtype,
                rel,
                ATT_TABLE | ATT_PARTITIONED_TABLE | ATT_MATVIEW | ATT_FOREIGN_TABLE,
            );
            ATSimpleRecursion(wqueue, rel, cmd, recurse, lockmode, context);
            /* No command-specific prep needed */
            pass = AT_PASS_MISC;
        }
        AT_SetCompression => {
            /* ALTER COLUMN SET COMPRESSION */
            ATSimplePermissions(
                (*cmd).subtype,
                rel,
                ATT_TABLE | ATT_PARTITIONED_TABLE | ATT_MATVIEW,
            );
            /* This command never recurses */
            /* No command-specific prep needed */
            pass = AT_PASS_MISC;
        }
        AT_DropColumn => {
            /* DROP COLUMN */
            ATSimplePermissions(
                (*cmd).subtype,
                rel,
                ATT_TABLE | ATT_PARTITIONED_TABLE | ATT_COMPOSITE_TYPE | ATT_FOREIGN_TABLE,
            );
            ATPrepDropColumn(wqueue, rel, recurse, recursing, cmd, lockmode, context);
            /* Recursion occurs during execution phase */
            pass = AT_PASS_DROP;
        }
        AT_AddIndex => {
            /* ADD INDEX */
            ATSimplePermissions((*cmd).subtype, rel, ATT_TABLE | ATT_PARTITIONED_TABLE);
            /* This command never recurses */
            /* No command-specific prep needed */
            pass = AT_PASS_ADD_INDEX;
        }
        AT_AddConstraint => {
            /* ADD CONSTRAINT */
            ATSimplePermissions(
                (*cmd).subtype,
                rel,
                ATT_TABLE | ATT_PARTITIONED_TABLE | ATT_FOREIGN_TABLE,
            );
            if recurse {
                /* recurses at exec time; lock descendants and set flag */
                let _ = find_all_inheritors(RelationGetRelid(rel), lockmode, null_mut());
                (*cmd).recurse = true;
            }
            pass = AT_PASS_ADD_CONSTR;
        }
        AT_AddIndexConstraint => {
            /* ADD CONSTRAINT USING INDEX */
            ATSimplePermissions((*cmd).subtype, rel, ATT_TABLE | ATT_PARTITIONED_TABLE);
            /* This command never recurses */
            /* No command-specific prep needed */
            pass = AT_PASS_ADD_INDEXCONSTR;
        }
        AT_DropConstraint => {
            /* DROP CONSTRAINT */
            ATSimplePermissions(
                (*cmd).subtype,
                rel,
                ATT_TABLE | ATT_PARTITIONED_TABLE | ATT_FOREIGN_TABLE,
            );
            ATCheckPartitionsNotInUse(rel, lockmode);
            /* Other recursion occurs during execution phase */
            /* No command-specific prep needed except saving recurse flag */
            if recurse {
                (*cmd).recurse = true;
            }
            pass = AT_PASS_DROP;
        }
        AT_AlterColumnType => {
            /* ALTER COLUMN TYPE */
            ATSimplePermissions(
                (*cmd).subtype,
                rel,
                ATT_TABLE | ATT_PARTITIONED_TABLE | ATT_COMPOSITE_TYPE | ATT_FOREIGN_TABLE,
            );
            /* See comments for ATPrepAlterColumnType */
            cmd = ATParseTransformCmd(
                wqueue,
                tab,
                rel,
                cmd,
                recurse,
                lockmode,
                AT_PASS_UNSET,
                context,
            );
            Assert!(!cmd.is_null());
            /* Performs own recursion */
            ATPrepAlterColumnType(
                wqueue, tab, rel, recurse, recursing, cmd, lockmode, context,
            );
            pass = AT_PASS_ALTER_TYPE;
        }
        AT_AlterColumnGenericOptions => {
            ATSimplePermissions((*cmd).subtype, rel, ATT_FOREIGN_TABLE);
            /* This command never recurses */
            /* No command-specific prep needed */
            pass = AT_PASS_MISC;
        }
        AT_ChangeOwner => {
            /* ALTER OWNER */
            /* This command never recurses */
            /* No command-specific prep needed */
            pass = AT_PASS_MISC;
        }
        AT_ClusterOn /* CLUSTER ON */ | AT_DropCluster /* SET WITHOUT CLUSTER */ => {
            ATSimplePermissions((*cmd).subtype, rel, ATT_TABLE | ATT_MATVIEW);
            /* These commands never recurse */
            /* No command-specific prep needed */
            pass = AT_PASS_MISC;
        }
        AT_SetLogged /* SET LOGGED */ | AT_SetUnLogged /* SET UNLOGGED */ => {
            ATSimplePermissions((*cmd).subtype, rel, ATT_TABLE | ATT_SEQUENCE);
            if (*tab).chgPersistence {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("cannot change persistence setting twice")
                );
            }
            ATPrepChangePersistence(tab, rel, (*cmd).subtype == AT_SetLogged);
            pass = AT_PASS_MISC;
        }
        AT_DropOids => {
            /* SET WITHOUT OIDS */
            ATSimplePermissions(
                (*cmd).subtype,
                rel,
                ATT_TABLE | ATT_PARTITIONED_TABLE | ATT_FOREIGN_TABLE,
            );
            pass = AT_PASS_DROP;
        }
        AT_SetAccessMethod => {
            /* SET ACCESS METHOD */
            ATSimplePermissions(
                (*cmd).subtype,
                rel,
                ATT_TABLE | ATT_PARTITIONED_TABLE | ATT_MATVIEW,
            );

            /* check if another access method change was already requested */
            if (*tab).chgAccessMethod {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("cannot have multiple SET ACCESS METHOD subcommands")
                );
            }

            ATPrepSetAccessMethod(tab, rel, (*cmd).name);
            pass = AT_PASS_MISC; /* does not matter; no work in Phase 2 */
        }
        AT_SetTableSpace => {
            /* SET TABLESPACE */
            ATSimplePermissions(
                (*cmd).subtype,
                rel,
                ATT_TABLE | ATT_PARTITIONED_TABLE | ATT_MATVIEW | ATT_INDEX | ATT_PARTITIONED_INDEX,
            );
            /* This command never recurses */
            ATPrepSetTableSpace(tab, rel, (*cmd).name, lockmode);
            pass = AT_PASS_MISC; /* doesn't actually matter */
        }
        AT_SetRelOptions /* SET (...) */
        | AT_ResetRelOptions /* RESET (...) */
        | AT_ReplaceRelOptions /* reset them all, then set just these */ => {
            ATSimplePermissions(
                (*cmd).subtype,
                rel,
                ATT_TABLE | ATT_PARTITIONED_TABLE | ATT_VIEW | ATT_MATVIEW | ATT_INDEX,
            );
            /* This command never recurses */
            /* No command-specific prep needed */
            pass = AT_PASS_MISC;
        }
        AT_AddInherit => {
            /* INHERIT */
            ATSimplePermissions((*cmd).subtype, rel, ATT_TABLE | ATT_FOREIGN_TABLE);
            /* This command never recurses */
            ATPrepChangeInherit(rel);
            pass = AT_PASS_MISC;
        }
        AT_DropInherit => {
            /* NO INHERIT */
            ATSimplePermissions((*cmd).subtype, rel, ATT_TABLE | ATT_FOREIGN_TABLE);
            /* This command never recurses */
            ATPrepChangeInherit(rel);
            pass = AT_PASS_MISC;
        }
        AT_AlterConstraint => {
            /* ALTER CONSTRAINT */
            ATSimplePermissions((*cmd).subtype, rel, ATT_TABLE | ATT_PARTITIONED_TABLE);
            /* Recursion occurs during execution phase */
            if recurse {
                (*cmd).recurse = true;
            }
            pass = AT_PASS_MISC;
        }
        AT_ValidateConstraint => {
            /* VALIDATE CONSTRAINT */
            ATSimplePermissions(
                (*cmd).subtype,
                rel,
                ATT_TABLE | ATT_PARTITIONED_TABLE | ATT_FOREIGN_TABLE,
            );
            /* Recursion occurs during execution phase */
            /* No command-specific prep needed except saving recurse flag */
            if recurse {
                (*cmd).recurse = true;
            }
            pass = AT_PASS_MISC;
        }
        AT_ReplicaIdentity => {
            /* REPLICA IDENTITY ... */
            ATSimplePermissions(
                (*cmd).subtype,
                rel,
                ATT_TABLE | ATT_PARTITIONED_TABLE | ATT_MATVIEW,
            );
            pass = AT_PASS_MISC;
            /* This command never recurses */
            /* No command-specific prep needed */
        }
        AT_EnableTrig /* ENABLE TRIGGER variants */
        | AT_EnableAlwaysTrig
        | AT_EnableReplicaTrig
        | AT_EnableTrigAll
        | AT_EnableTrigUser
        | AT_DisableTrig /* DISABLE TRIGGER variants */
        | AT_DisableTrigAll
        | AT_DisableTrigUser => {
            ATSimplePermissions(
                (*cmd).subtype,
                rel,
                ATT_TABLE | ATT_PARTITIONED_TABLE | ATT_FOREIGN_TABLE,
            );
            /* Set up recursion for phase 2; no other prep needed */
            if recurse {
                (*cmd).recurse = true;
            }
            pass = AT_PASS_MISC;
        }
        AT_EnableRule /* ENABLE/DISABLE RULE variants */
        | AT_EnableAlwaysRule
        | AT_EnableReplicaRule
        | AT_DisableRule
        | AT_AddOf /* OF */
        | AT_DropOf /* NOT OF */
        | AT_EnableRowSecurity
        | AT_DisableRowSecurity
        | AT_ForceRowSecurity
        | AT_NoForceRowSecurity => {
            ATSimplePermissions((*cmd).subtype, rel, ATT_TABLE | ATT_PARTITIONED_TABLE);
            /* These commands never recurse */
            /* No command-specific prep needed */
            pass = AT_PASS_MISC;
        }
        AT_GenericOptions => {
            ATSimplePermissions((*cmd).subtype, rel, ATT_FOREIGN_TABLE);
            /* No command-specific prep needed */
            pass = AT_PASS_MISC;
        }
        AT_AttachPartition => {
            ATSimplePermissions(
                (*cmd).subtype,
                rel,
                ATT_PARTITIONED_TABLE | ATT_PARTITIONED_INDEX,
            );
            /* No command-specific prep needed */
            pass = AT_PASS_MISC;
        }
        AT_DetachPartition => {
            ATSimplePermissions((*cmd).subtype, rel, ATT_PARTITIONED_TABLE);
            /* No command-specific prep needed */
            pass = AT_PASS_MISC;
        }
        AT_DetachPartitionFinalize => {
            ATSimplePermissions((*cmd).subtype, rel, ATT_PARTITIONED_TABLE);
            /* No command-specific prep needed */
            pass = AT_PASS_MISC;
        }
        _ => {
            /* oops */
            elog!(
                ERROR,
                "unrecognized alter table type: %d",
                (*cmd).subtype as c_int
            );
            /* pass = AT_PASS_UNSET; keep compiler quiet: unreachable, elog!(ERROR) has type ! */
        }
    }
    Assert!(pass > AT_PASS_UNSET);

    /* Add the subcommand to the appropriate list for phase 2 */
    /* tab->subcmds[pass], indexed through a pointer: see AlterTablePass */
    *(*tab).subcmds.as_mut_ptr().add(pass as usize) = lappend(
        *(*tab).subcmds.as_mut_ptr().add(pass as usize),
        cmd.cast::<c_void>(),
    );
}

/*
 * ATRewriteCatalogs
 *
 * Traffic cop for ALTER TABLE Phase 2 operations.  Subcommands are
 * dispatched in a "safe" execution order (designed to avoid unnecessary
 * conflicts).
 */
unsafe fn ATRewriteCatalogs(
    wqueue: *mut *mut List,
    lockmode: LOCKMODE,
    context: *mut AlterTableUtilityContext,
) {
    let mut ltab: *mut ListCell;

    /*
     * We process all the tables "in parallel", one pass at a time.  This is
     * needed because we may have to propagate work from one table to another
     * (specifically, ALTER TYPE on a foreign key's PK has to dispatch the
     * re-adding of the foreign key constraint to the other table).  Work can
     * only be propagated into later passes, however.
     */
    let mut pass: AlterTablePass = 0;
    while pass < AT_NUM_PASSES {
        /* Go through each table that needs to be processed */
        foreach!(ltab, *wqueue, {
            let tab: *mut AlteredTableInfo = *lfirst(ltab) as *mut AlteredTableInfo;
            let subcmds: *mut List = *(*tab).subcmds.as_mut_ptr().add(pass as usize);
            let mut lcmd: *mut ListCell;

            if subcmds == NIL {
                continue;
            }

            /*
             * Open the relation and store it in tab.  This allows subroutines
             * close and reopen, if necessary.  Appropriate lock was obtained
             * by phase 1, needn't get it again.
             */
            (*tab).rel = relation_open((*tab).relid, NoLock);

            foreach!(lcmd, subcmds, {
                ATExecCmd(
                    wqueue,
                    tab,
                    lfirst_node::<AlterTableCmd>(T_AlterTableCmd, lcmd),
                    lockmode,
                    pass,
                    context,
                );
            });

            /*
             * For ADD PRIMARY KEY without USING INDEX, queue any required NOT
             * NULL constraints after transforming all explicit constraints.
             * This lets a named NOT NULL constraint take precedence
             * regardless of subcommand order. USING INDEX is handled during
             * transformation.
             */
            if pass == AT_PASS_ADD_CONSTR {
                foreach_node!(AlterTableCmd, T_AlterTableCmd, cmd, cmd__state, subcmds, {
                    ATPrepAddPrimaryKey(tab, (*tab).rel, cmd, lockmode);
                });
            }

            /*
             * After the ALTER TYPE or SET EXPRESSION pass, do cleanup work
             * (this is not done in ATExecAlterColumnType since it should be
             * done only once if multiple columns of a table are altered).
             */
            if pass == AT_PASS_ALTER_TYPE || pass == AT_PASS_SET_EXPRESSION {
                ATPostAlterTypeCleanup(wqueue, tab, lockmode);
            }

            if !(*tab).rel.is_null() {
                relation_close((*tab).rel, NoLock);
                (*tab).rel = null_mut();
            }
        });
        pass += 1;
    }

    /* Check to see if a toast table must be added. */
    foreach!(ltab, *wqueue, {
        let tab: *mut AlteredTableInfo = *lfirst(ltab) as *mut AlteredTableInfo;

        /*
         * If the table is source table of ATTACH PARTITION command, we did
         * not modify anything about it that will change its toasting
         * requirement, so no need to check.
         */
        if (((*tab).relkind == RELKIND_RELATION as c_char
            || (*tab).relkind == RELKIND_PARTITIONED_TABLE as c_char)
            && (*tab).partition_constraint.is_null())
            || (*tab).relkind == RELKIND_MATVIEW as c_char
        {
            AlterTableCreateToastTable((*tab).relid, 0 as Datum, lockmode);
        }
    });
}

/*
 * ATExecCmd: dispatch a subcommand to appropriate execution routine
 */
unsafe fn ATExecCmd(
    wqueue: *mut *mut List,
    tab: *mut AlteredTableInfo,
    mut cmd: *mut AlterTableCmd,
    lockmode: LOCKMODE,
    cur_pass: AlterTablePass,
    context: *mut AlterTableUtilityContext,
) {
    pg_func!(ATExecCmd);
    let mut address: ObjectAddress = InvalidObjectAddress;
    let rel: Relation = (*tab).rel;

    match (*cmd).subtype {
        AT_AddColumn /* ADD COLUMN */
        | AT_AddColumnToView /* add column via CREATE OR REPLACE VIEW */ => {
            address = ATExecAddColumn(
                wqueue,
                tab,
                rel,
                &raw mut cmd,
                (*cmd).recurse,
                false,
                lockmode,
                cur_pass,
                context,
            );
        }
        AT_ColumnDefault => {
            /* ALTER COLUMN DEFAULT */
            address = ATExecColumnDefault(rel, (*cmd).name, (*cmd).def, lockmode);
        }
        AT_CookedColumnDefault => {
            /* add a pre-cooked default */
            address = ATExecCookedColumnDefault(rel, (*cmd).num, (*cmd).def);
        }
        AT_AddIdentity => {
            cmd = ATParseTransformCmd(wqueue, tab, rel, cmd, false, lockmode, cur_pass, context);
            Assert!(!cmd.is_null());
            address = ATExecAddIdentity(
                rel,
                (*cmd).name,
                (*cmd).def,
                lockmode,
                (*cmd).recurse,
                false,
            );
        }
        AT_SetIdentity => {
            cmd = ATParseTransformCmd(wqueue, tab, rel, cmd, false, lockmode, cur_pass, context);
            Assert!(!cmd.is_null());
            address = ATExecSetIdentity(
                rel,
                (*cmd).name,
                (*cmd).def,
                lockmode,
                (*cmd).recurse,
                false,
            );
        }
        AT_DropIdentity => {
            address = ATExecDropIdentity(
                rel,
                (*cmd).name,
                (*cmd).missing_ok,
                lockmode,
                (*cmd).recurse,
                false,
            );
        }
        AT_DropNotNull => {
            /* ALTER COLUMN DROP NOT NULL */
            address = ATExecDropNotNull(rel, (*cmd).name, (*cmd).recurse, lockmode);
        }
        AT_SetNotNull => {
            /* ALTER COLUMN SET NOT NULL */
            address = ATExecSetNotNull(
                wqueue,
                rel,
                null_mut(),
                (*cmd).name,
                (*cmd).recurse,
                false,
                lockmode,
            );
        }
        AT_SetExpression => {
            address = ATExecSetExpression(tab, rel, (*cmd).name, (*cmd).def, lockmode);
        }
        AT_DropExpression => {
            address = ATExecDropExpression(rel, (*cmd).name, (*cmd).missing_ok, lockmode);
        }
        AT_SetStatistics => {
            /* ALTER COLUMN SET STATISTICS */
            address = ATExecSetStatistics(rel, (*cmd).name, (*cmd).num, (*cmd).def, lockmode);
        }
        AT_SetOptions => {
            /* ALTER COLUMN SET ( options ) */
            address = ATExecSetOptions(rel, (*cmd).name, (*cmd).def, false, lockmode);
        }
        AT_ResetOptions => {
            /* ALTER COLUMN RESET ( options ) */
            address = ATExecSetOptions(rel, (*cmd).name, (*cmd).def, true, lockmode);
        }
        AT_SetStorage => {
            /* ALTER COLUMN SET STORAGE */
            address = ATExecSetStorage(rel, (*cmd).name, (*cmd).def, lockmode);
        }
        AT_SetCompression => {
            /* ALTER COLUMN SET COMPRESSION */
            address = ATExecSetCompression(rel, (*cmd).name, (*cmd).def, lockmode);
        }
        AT_DropColumn => {
            /* DROP COLUMN */
            address = ATExecDropColumn(
                wqueue,
                rel,
                (*cmd).name,
                (*cmd).behavior,
                (*cmd).recurse,
                false,
                (*cmd).missing_ok,
                lockmode,
                null_mut(),
            );
        }
        AT_AddIndex => {
            /* ADD INDEX */
            address = ATExecAddIndex(tab, rel, (*cmd).def as *mut IndexStmt, false, lockmode);
        }
        AT_ReAddIndex => {
            /* ADD INDEX */
            address = ATExecAddIndex(tab, rel, (*cmd).def as *mut IndexStmt, true, lockmode);
        }
        AT_ReAddStatistics => {
            /* ADD STATISTICS */
            address = ATExecAddStatistics(
                tab,
                rel,
                (*cmd).def as *mut CreateStatsStmt,
                true,
                lockmode,
            );
        }
        AT_AddConstraint => {
            /* ADD CONSTRAINT */
            /* Transform the command only during initial examination */
            if cur_pass == AT_PASS_ADD_CONSTR {
                cmd = ATParseTransformCmd(
                    wqueue,
                    tab,
                    rel,
                    cmd,
                    (*cmd).recurse,
                    lockmode,
                    cur_pass,
                    context,
                );
            }
            /* Depending on constraint type, might be no more work to do now */
            if !cmd.is_null() {
                address = ATExecAddConstraint(
                    wqueue,
                    tab,
                    rel,
                    (*cmd).def as *mut Constraint,
                    (*cmd).recurse,
                    false,
                    lockmode,
                );
            }
        }
        AT_ReAddConstraint => {
            /* Re-add pre-existing check constraint */
            address = ATExecAddConstraint(
                wqueue,
                tab,
                rel,
                (*cmd).def as *mut Constraint,
                true,
                true,
                lockmode,
            );
        }
        AT_ReAddDomainConstraint => {
            /* Re-add pre-existing domain check
             * constraint */
            address = AlterDomainAddConstraint(
                (*((*cmd).def as *mut AlterDomainStmt)).typeName,
                (*((*cmd).def as *mut AlterDomainStmt)).def,
                null_mut(),
                true,
            );
        }
        AT_ReAddComment => {
            /* Re-add existing comment */
            address = CommentObject((*cmd).def as *mut CommentStmt);
        }
        AT_AddIndexConstraint => {
            /* ADD CONSTRAINT USING INDEX */
            address = ATExecAddIndexConstraint(tab, rel, (*cmd).def as *mut IndexStmt, lockmode);
        }
        AT_AlterConstraint => {
            /* ALTER CONSTRAINT */
            address = ATExecAlterConstraint(
                wqueue,
                rel,
                castNode::<ATAlterConstraint, Node>(T_ATAlterConstraint, (*cmd).def),
                (*cmd).recurse,
                lockmode,
            );
        }
        AT_ValidateConstraint => {
            /* VALIDATE CONSTRAINT */
            address = ATExecValidateConstraint(
                wqueue,
                rel,
                (*cmd).name,
                (*cmd).recurse,
                false,
                lockmode,
            );
        }
        AT_DropConstraint => {
            /* DROP CONSTRAINT */
            ATExecDropConstraint(
                rel,
                (*cmd).name,
                (*cmd).behavior,
                (*cmd).recurse,
                (*cmd).missing_ok,
                lockmode,
            );
        }
        AT_AlterColumnType => {
            /* ALTER COLUMN TYPE */
            /* parse transformation was done earlier */
            address = ATExecAlterColumnType(tab, rel, cmd, lockmode);
        }
        AT_AlterColumnGenericOptions => {
            /* ALTER COLUMN OPTIONS */
            address = ATExecAlterColumnGenericOptions(
                rel,
                (*cmd).name,
                (*cmd).def as *mut List,
                lockmode,
            );
        }
        AT_ChangeOwner => {
            /* ALTER OWNER */
            ATExecChangeOwner(
                RelationGetRelid(rel),
                get_rolespec_oid((*cmd).newowner, false),
                false,
                lockmode,
            );
        }
        AT_ClusterOn => {
            /* CLUSTER ON */
            address = ATExecClusterOn(rel, (*cmd).name, lockmode);
        }
        AT_DropCluster => {
            /* SET WITHOUT CLUSTER */
            ATExecDropCluster(rel, lockmode);
        }
        AT_SetLogged /* SET LOGGED */ | AT_SetUnLogged /* SET UNLOGGED */ => {}
        AT_DropOids => {
            /* SET WITHOUT OIDS */
            /* nothing to do here, oid columns don't exist anymore */
        }
        AT_SetAccessMethod => {
            /* SET ACCESS METHOD */

            /*
             * Only do this for partitioned tables, for which this is just a
             * catalog change.  Tables with storage are handled by Phase 3.
             */
            if (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char
                && (*tab).chgAccessMethod
            {
                ATExecSetAccessMethodNoStorage(rel, (*tab).newAccessMethod);
            }
        }
        AT_SetTableSpace => {
            /* SET TABLESPACE */

            /*
             * Only do this for partitioned tables and indexes, for which this
             * is just a catalog change.  Other relation types which have
             * storage are handled by Phase 3.
             */
            if (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char
                || (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_INDEX as c_char
            {
                ATExecSetTableSpaceNoStorage(rel, (*tab).newTableSpace);
            }
        }
        AT_SetRelOptions /* SET (...) */
        | AT_ResetRelOptions /* RESET (...) */
        | AT_ReplaceRelOptions /* replace entire option list */ => {
            ATExecSetRelOptions(rel, (*cmd).def as *mut List, (*cmd).subtype, lockmode);
        }
        AT_EnableTrig => {
            /* ENABLE TRIGGER name */
            ATExecEnableDisableTrigger(
                rel,
                (*cmd).name,
                TRIGGER_FIRES_ON_ORIGIN as c_char,
                false,
                (*cmd).recurse,
                lockmode,
            );
        }
        AT_EnableAlwaysTrig => {
            /* ENABLE ALWAYS TRIGGER name */
            ATExecEnableDisableTrigger(
                rel,
                (*cmd).name,
                TRIGGER_FIRES_ALWAYS as c_char,
                false,
                (*cmd).recurse,
                lockmode,
            );
        }
        AT_EnableReplicaTrig => {
            /* ENABLE REPLICA TRIGGER name */
            ATExecEnableDisableTrigger(
                rel,
                (*cmd).name,
                TRIGGER_FIRES_ON_REPLICA as c_char,
                false,
                (*cmd).recurse,
                lockmode,
            );
        }
        AT_DisableTrig => {
            /* DISABLE TRIGGER name */
            ATExecEnableDisableTrigger(
                rel,
                (*cmd).name,
                TRIGGER_DISABLED as c_char,
                false,
                (*cmd).recurse,
                lockmode,
            );
        }
        AT_EnableTrigAll => {
            /* ENABLE TRIGGER ALL */
            ATExecEnableDisableTrigger(
                rel,
                null(),
                TRIGGER_FIRES_ON_ORIGIN as c_char,
                false,
                (*cmd).recurse,
                lockmode,
            );
        }
        AT_DisableTrigAll => {
            /* DISABLE TRIGGER ALL */
            ATExecEnableDisableTrigger(
                rel,
                null(),
                TRIGGER_DISABLED as c_char,
                false,
                (*cmd).recurse,
                lockmode,
            );
        }
        AT_EnableTrigUser => {
            /* ENABLE TRIGGER USER */
            ATExecEnableDisableTrigger(
                rel,
                null(),
                TRIGGER_FIRES_ON_ORIGIN as c_char,
                true,
                (*cmd).recurse,
                lockmode,
            );
        }
        AT_DisableTrigUser => {
            /* DISABLE TRIGGER USER */
            ATExecEnableDisableTrigger(
                rel,
                null(),
                TRIGGER_DISABLED as c_char,
                true,
                (*cmd).recurse,
                lockmode,
            );
        }

        AT_EnableRule => {
            /* ENABLE RULE name */
            ATExecEnableDisableRule(rel, (*cmd).name, RULE_FIRES_ON_ORIGIN as c_char, lockmode);
        }
        AT_EnableAlwaysRule => {
            /* ENABLE ALWAYS RULE name */
            ATExecEnableDisableRule(rel, (*cmd).name, RULE_FIRES_ALWAYS as c_char, lockmode);
        }
        AT_EnableReplicaRule => {
            /* ENABLE REPLICA RULE name */
            ATExecEnableDisableRule(rel, (*cmd).name, RULE_FIRES_ON_REPLICA as c_char, lockmode);
        }
        AT_DisableRule => {
            /* DISABLE RULE name */
            ATExecEnableDisableRule(rel, (*cmd).name, RULE_DISABLED as c_char, lockmode);
        }

        AT_AddInherit => {
            address = ATExecAddInherit(rel, (*cmd).def as *mut RangeVar, lockmode);
        }
        AT_DropInherit => {
            address = ATExecDropInherit(rel, (*cmd).def as *mut RangeVar, lockmode);
        }
        AT_AddOf => {
            address = ATExecAddOf(rel, (*cmd).def as *mut TypeName, lockmode);
        }
        AT_DropOf => {
            ATExecDropOf(rel, lockmode);
        }
        AT_ReplicaIdentity => {
            ATExecReplicaIdentity(rel, (*cmd).def as *mut ReplicaIdentityStmt, lockmode);
        }
        AT_EnableRowSecurity => {
            ATExecSetRowSecurity(rel, true);
        }
        AT_DisableRowSecurity => {
            ATExecSetRowSecurity(rel, false);
        }
        AT_ForceRowSecurity => {
            ATExecForceNoForceRowSecurity(rel, true);
        }
        AT_NoForceRowSecurity => {
            ATExecForceNoForceRowSecurity(rel, false);
        }
        AT_GenericOptions => {
            ATExecGenericOptions(rel, (*cmd).def as *mut List);
        }
        AT_AttachPartition => {
            cmd = ATParseTransformCmd(wqueue, tab, rel, cmd, false, lockmode, cur_pass, context);
            Assert!(!cmd.is_null());
            if (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
                address =
                    ATExecAttachPartition(wqueue, rel, (*cmd).def as *mut PartitionCmd, context);
            } else {
                address = ATExecAttachPartitionIdx(
                    wqueue,
                    rel,
                    (*((*cmd).def as *mut PartitionCmd)).name,
                );
            }
        }
        AT_DetachPartition => {
            cmd = ATParseTransformCmd(wqueue, tab, rel, cmd, false, lockmode, cur_pass, context);
            Assert!(!cmd.is_null());
            /* ATPrepCmd ensures it must be a table */
            Assert!((*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char);
            address = ATExecDetachPartition(
                wqueue,
                tab,
                rel,
                (*((*cmd).def as *mut PartitionCmd)).name,
                (*((*cmd).def as *mut PartitionCmd)).concurrent,
            );
        }
        AT_DetachPartitionFinalize => {
            address = ATExecDetachPartitionFinalize(rel, (*((*cmd).def as *mut PartitionCmd)).name);
        }
        _ => {
            /* oops */
            elog!(
                ERROR,
                "unrecognized alter table type: %d",
                (*cmd).subtype as c_int
            );
        }
    }

    /*
     * Report the subcommand to interested event triggers.
     */
    if !cmd.is_null() {
        EventTriggerCollectAlterTableSubcmd(cmd as *mut Node, address);
    }

    /*
     * Bump the command counter to ensure the next subcommand in the sequence
     * can see the changes so far
     */
    CommandCounterIncrement();
}

/*
 * ATParseTransformCmd: perform parse transformation for one subcommand
 *
 * Returns the transformed subcommand tree, if there is one, else NULL.
 *
 * The parser may hand back additional AlterTableCmd(s) and/or other
 * utility statements, either before or after the original subcommand.
 * Other AlterTableCmds are scheduled into the appropriate slot of the
 * AlteredTableInfo (they had better be for later passes than the current one).
 * Utility statements that are supposed to happen before the AlterTableCmd
 * are executed immediately.  Those that are supposed to happen afterwards
 * are added to the tab->afterStmts list to be done at the very end.
 */
#[allow(unused_variables)] /* wqueue and lockmode are unused in the C too */
#[allow(clippy::too_many_arguments)]
unsafe fn ATParseTransformCmd(
    wqueue: *mut *mut List,
    tab: *mut AlteredTableInfo,
    rel: Relation,
    cmd: *mut AlterTableCmd,
    recurse: bool,
    lockmode: LOCKMODE,
    cur_pass: AlterTablePass,
    context: *mut AlterTableUtilityContext,
) -> *mut AlterTableCmd {
    pg_func!(ATParseTransformCmd);
    let mut newcmd: *mut AlterTableCmd = null_mut();
    let mut atstmt: *mut AlterTableStmt = makeNode::<AlterTableStmt>(T_AlterTableStmt);
    /* uninitialized in the C; set by transformAlterTableStmt */
    let mut beforeStmts: *mut List = NIL;
    /* uninitialized in the C; set by transformAlterTableStmt */
    let mut afterStmts: *mut List = NIL;
    let mut lc: *mut ListCell;

    /* Gin up an AlterTableStmt with just this subcommand and this table */
    (*atstmt).relation = makeRangeVar(
        get_namespace_name(RelationGetNamespace(rel)),
        pstrdup(RelationGetRelationName(rel)),
        -1,
    );
    (*(*atstmt).relation).inh = recurse;
    (*atstmt).cmds = list_make1(cmd);
    (*atstmt).objtype = OBJECT_TABLE; /* needn't be picky here */
    (*atstmt).missing_ok = false;

    /* Transform the AlterTableStmt */
    atstmt = transformAlterTableStmt(
        RelationGetRelid(rel),
        atstmt,
        (*context).queryString,
        &raw mut beforeStmts,
        &raw mut afterStmts,
    );

    /* Execute any statements that should happen before these subcommand(s) */
    foreach!(lc, beforeStmts, {
        let stmt: *mut Node = *lfirst(lc) as *mut Node;

        ProcessUtilityForAlterTable(stmt, context);
        CommandCounterIncrement();
    });

    /* Examine the transformed subcommands and schedule them appropriately */
    foreach!(lc, (*atstmt).cmds, {
        let cmd2: *mut AlterTableCmd = lfirst_node::<AlterTableCmd>(T_AlterTableCmd, lc);
        let pass: AlterTablePass;

        /*
         * This switch need only cover the subcommand types that can be added
         * by parse_utilcmd.c; otherwise, we'll use the default strategy of
         * executing the subcommand immediately, as a substitute for the
         * original subcommand.  (Note, however, that this does cause
         * AT_AddConstraint subcommands to be rescheduled into later passes,
         * which is important for index and foreign key constraints.)
         *
         * We assume we needn't do any phase-1 checks for added subcommands.
         */
        match (*cmd2).subtype {
            AT_AddIndex => {
                pass = AT_PASS_ADD_INDEX;
            }
            AT_AddIndexConstraint => {
                pass = AT_PASS_ADD_INDEXCONSTR;
            }
            AT_AddConstraint => {
                /* Recursion occurs during execution phase */
                if recurse {
                    (*cmd2).recurse = true;
                }
                match (*castNode::<Constraint, Node>(T_Constraint, (*cmd2).def)).contype {
                    CONSTR_NOTNULL => {
                        pass = AT_PASS_COL_ATTRS;
                    }
                    CONSTR_PRIMARY | CONSTR_UNIQUE | CONSTR_EXCLUSION => {
                        pass = AT_PASS_ADD_INDEXCONSTR;
                    }
                    _ => {
                        pass = AT_PASS_ADD_OTHERCONSTR;
                    }
                }
            }
            AT_AlterColumnGenericOptions => {
                /* This command never recurses */
                /* No command-specific prep needed */
                pass = AT_PASS_MISC;
            }
            _ => {
                pass = cur_pass;
            }
        }

        if pass < cur_pass {
            /* Cannot schedule into a pass we already finished */
            elog!(
                ERROR,
                "ALTER TABLE scheduling failure: too late for pass %d",
                pass
            );
        } else if pass > cur_pass {
            /* OK, queue it up for later */
            /* tab->subcmds[pass]; pass > cur_pass >= AT_PASS_UNSET, so it is >= 0 */
            *(*tab).subcmds.as_mut_ptr().add(pass as usize) = lappend(
                *(*tab).subcmds.as_mut_ptr().add(pass as usize),
                cmd2.cast::<c_void>(),
            );
        } else {
            /*
             * We should see at most one subcommand for the current pass,
             * which is the transformed version of the original subcommand.
             */
            if newcmd.is_null() && (*cmd).subtype == (*cmd2).subtype {
                /* Found the transformed version of our subcommand */
                newcmd = cmd2;
            } else {
                elog!(
                    ERROR,
                    "ALTER TABLE scheduling failure: bogus item for pass %d",
                    pass
                );
            }
        }
    });

    /* Queue up any after-statements to happen at the end */
    (*tab).afterStmts = list_concat((*tab).afterStmts, afterStmts);

    newcmd
}

/*
 * ATRewriteTables: ALTER TABLE phase 3
 */
unsafe fn ATRewriteTables(
    parsetree: *mut AlterTableStmt,
    wqueue: *mut *mut List,
    lockmode: LOCKMODE,
    context: *mut AlterTableUtilityContext,
) {
    pg_func!(ATRewriteTables);
    let mut ltab: *mut ListCell;

    /* Go through each table that needs to be checked or rewritten */
    foreach!(ltab, *wqueue, {
        let tab: *mut AlteredTableInfo = *lfirst(ltab) as *mut AlteredTableInfo;

        /* Relations without storage may be ignored here */
        if !RELKIND_HAS_STORAGE((*tab).relkind) {
            continue;
        }

        /*
         * If we change column data types, the operation has to be propagated
         * to tables that use this table's rowtype as a column type.
         * tab->newvals will also be non-NULL in the case where we're adding a
         * column with a default.  We choose to forbid that case as well,
         * since composite types might eventually support defaults.
         *
         * (Eventually we'll probably need to check for composite type
         * dependencies even when we're just scanning the table without a
         * rewrite, but at the moment a composite type does not enforce any
         * constraints, so it's not necessary/appropriate to enforce them just
         * during ALTER.)
         */
        if (*tab).newvals != NIL
            || (((*tab).rewrite & (AT_REWRITE_DEFAULT_VAL | AT_REWRITE_COLUMN_REWRITE)) != 0
                && (*tab).relkind != RELKIND_SEQUENCE as c_char)
        {
            let rel: Relation;

            rel = table_open((*tab).relid, NoLock);
            find_composite_type_dependencies((*(*rel).rd_rel).reltype, rel, null());
            table_close(rel, NoLock);
        }

        /*
         * We only need to rewrite the table if at least one column needs to
         * be recomputed, or we are changing its persistence or access method.
         *
         * There are two reasons for requiring a rewrite when changing
         * persistence: on one hand, we need to ensure that the buffers
         * belonging to each of the two relations are marked with or without
         * BM_PERMANENT properly.  On the other hand, since rewriting creates
         * and assigns a new relfilenumber, we automatically create or drop an
         * init fork for the relation as appropriate.
         */
        if (*tab).rewrite > 0 && (*tab).relkind != RELKIND_SEQUENCE as c_char {
            /* Build a temporary relation and copy data */
            let OldHeap: Relation;
            let OIDNewHeap: Oid;
            let NewAccessMethod: Oid;
            let NewTableSpace: Oid;
            let persistence: c_char;

            OldHeap = table_open((*tab).relid, NoLock);

            /*
             * We don't support rewriting of system catalogs; there are too
             * many corner cases and too little benefit.  In particular this
             * is certainly not going to work for mapped catalogs.
             */
            if IsSystemRelation(OldHeap) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "cannot rewrite system relation \"%s\"",
                        RelationGetRelationName(OldHeap)
                    )
                );
            }

            if RelationIsUsedAsCatalogTable(OldHeap) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "cannot rewrite table \"%s\" used as a catalog table",
                        RelationGetRelationName(OldHeap)
                    )
                );
            }

            /*
             * Don't allow rewrite on temp tables of other backends ... their
             * local buffer manager is not going to cope.  (This is redundant
             * with the check in CheckAlterTableIsSafe, but for safety we'll
             * check here too.)
             */
            if RELATION_IS_OTHER_TEMP(OldHeap) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("cannot rewrite temporary tables of other sessions")
                );
            }

            /*
             * Select destination tablespace (same as original unless user
             * requested a change)
             */
            if (*tab).newTableSpace != 0 {
                NewTableSpace = (*tab).newTableSpace;
            } else {
                NewTableSpace = (*(*OldHeap).rd_rel).reltablespace;
            }

            /*
             * Select destination access method (same as original unless user
             * requested a change)
             */
            if (*tab).chgAccessMethod {
                NewAccessMethod = (*tab).newAccessMethod;
            } else {
                NewAccessMethod = (*(*OldHeap).rd_rel).relam;
            }

            /*
             * Select persistence of transient table (same as original unless
             * user requested a change)
             */
            persistence = if (*tab).chgPersistence {
                (*tab).newrelpersistence
            } else {
                (*(*OldHeap).rd_rel).relpersistence
            };

            table_close(OldHeap, NoLock);

            /*
             * Fire off an Event Trigger now, before actually rewriting the
             * table.
             *
             * We don't support Event Trigger for nested commands anywhere,
             * here included, and parsetree is given NULL when coming from
             * AlterTableInternal.
             *
             * And fire it only once.
             */
            if !parsetree.is_null() {
                EventTriggerTableRewrite(parsetree as *mut Node, (*tab).relid, (*tab).rewrite);
            }

            /*
             * Create transient table that will receive the modified data.
             *
             * Ensure it is marked correctly as logged or unlogged.  We have
             * to do this here so that buffers for the new relfilenumber will
             * have the right persistence set, and at the same time ensure
             * that the original filenumbers's buffers will get read in with
             * the correct setting (i.e. the original one).  Otherwise a
             * rollback after the rewrite would possibly result with buffers
             * for the original filenumbers having the wrong persistence
             * setting.
             *
             * NB: This relies on swap_relation_files() also swapping the
             * persistence. That wouldn't work for pg_class, but that can't be
             * unlogged anyway.
             */
            OIDNewHeap = make_new_heap(
                (*tab).relid,
                NewTableSpace,
                NewAccessMethod,
                persistence,
                lockmode,
            );

            /*
             * Copy the heap data into the new table with the desired
             * modifications, and test the current data within the table
             * against new constraints generated by ALTER TABLE commands.
             */
            ATRewriteTable(tab, OIDNewHeap);

            /*
             * Swap the physical files of the old and new heaps, then rebuild
             * indexes and discard the old heap.  We can use RecentXmin for
             * the table's new relfrozenxid because we rewrote all the tuples
             * in ATRewriteTable, so no older Xid remains in the table.  Also,
             * we never try to swap toast tables by content, since we have no
             * interest in letting this code work on system catalogs.
             */
            finish_heap_swap(
                (*tab).relid,
                OIDNewHeap,
                false,
                false,
                true,
                !OidIsValid((*tab).newTableSpace),
                true, /* reindex */
                RecentXmin,
                ReadNextMultiXactId(),
                persistence,
            );

            InvokeObjectPostAlterHook(RelationRelationId as Oid, (*tab).relid, 0);
        } else if (*tab).rewrite > 0 && (*tab).relkind == RELKIND_SEQUENCE as c_char {
            if (*tab).chgPersistence {
                SequenceChangePersistence((*tab).relid, (*tab).newrelpersistence);
            }
        } else {
            /*
             * If required, test the current data within the table against new
             * constraints generated by ALTER TABLE commands, but don't
             * rebuild data.
             */
            if (*tab).constraints != NIL
                || (*tab).verify_new_notnull
                || !(*tab).partition_constraint.is_null()
            {
                ATRewriteTable(tab, InvalidOid);
            }

            /*
             * If we had SET TABLESPACE but no reason to reconstruct tuples,
             * just do a block-by-block copy.
             */
            if (*tab).newTableSpace != 0 {
                ATExecSetTableSpace((*tab).relid, (*tab).newTableSpace, lockmode);
            }
        }

        /*
         * Also change persistence of owned sequences, so that it matches the
         * table persistence.
         */
        if (*tab).chgPersistence {
            let seqlist: *mut List = getOwnedSequences((*tab).relid);
            let mut lc: *mut ListCell;

            foreach!(lc, seqlist, {
                let seq_relid: Oid = lfirst_oid(lc);

                SequenceChangePersistence(seq_relid, (*tab).newrelpersistence);
            });
        }
    });

    /*
     * Foreign key constraints are checked in a final pass, since (a) it's
     * generally best to examine each one separately, and (b) it's at least
     * theoretically possible that we have changed both relations of the
     * foreign key, and we'd better have finished both rewrites before we try
     * to read the tables.
     */
    foreach!(ltab, *wqueue, {
        let tab: *mut AlteredTableInfo = *lfirst(ltab) as *mut AlteredTableInfo;
        let mut rel: Relation = null_mut();
        let mut lcon: *mut ListCell;

        /* Relations without storage may be ignored here too */
        if !RELKIND_HAS_STORAGE((*tab).relkind) {
            continue;
        }

        foreach!(lcon, (*tab).constraints, {
            let con: *mut NewConstraint = *lfirst(lcon) as *mut NewConstraint;

            if (*con).contype == CONSTR_FOREIGN {
                let fkconstraint: *mut Constraint = (*con).qual as *mut Constraint;
                let refrel: Relation;

                if rel.is_null() {
                    /* Long since locked, no need for another */
                    rel = table_open((*tab).relid, NoLock);
                }

                refrel = table_open((*con).refrelid, RowShareLock);

                validateForeignKeyConstraint(
                    (*fkconstraint).conname,
                    rel,
                    refrel,
                    (*con).refindid,
                    (*con).conid,
                    (*con).conwithperiod,
                );

                /*
                 * No need to mark the constraint row as validated, we did
                 * that when we inserted the row earlier.
                 */

                table_close(refrel, NoLock);
            }
        });

        if !rel.is_null() {
            table_close(rel, NoLock);
        }
    });

    /* Finally, run any afterStmts that were queued up */
    foreach!(ltab, *wqueue, {
        let tab: *mut AlteredTableInfo = *lfirst(ltab) as *mut AlteredTableInfo;
        let mut lc: *mut ListCell;

        foreach!(lc, (*tab).afterStmts, {
            let stmt: *mut Node = *lfirst(lc) as *mut Node;

            ProcessUtilityForAlterTable(stmt, context);
            CommandCounterIncrement();
        });
    });
}

/*
 * ATRewriteTable: scan or rewrite one table
 *
 * A rewrite is requested by passing a valid OIDNewHeap; in that case, caller
 * must already hold AccessExclusiveLock on it.
 */
unsafe fn ATRewriteTable(tab: *mut AlteredTableInfo, OIDNewHeap: Oid) {
    pg_func!(ATRewriteTable);
    let oldrel: Relation;
    let newrel: Relation;
    let oldTupDesc: TupleDesc;
    let newTupDesc: TupleDesc;
    let mut needscan: bool = false;
    let mut notnull_attrs: *mut List;
    let mut notnull_virtual_attrs: *mut List;
    let mut i: c_int;
    let mut l: *mut ListCell;
    let estate: *mut EState;
    let mycid: CommandId;
    let bistate: BulkInsertState;
    let ti_options: uint32;
    let mut partqualstate: *mut ExprState = null_mut();

    /*
     * Open the relation(s).  We have surely already locked the existing
     * table.
     */
    oldrel = table_open((*tab).relid, NoLock);
    oldTupDesc = (*tab).oldDesc;
    newTupDesc = RelationGetDescr(oldrel); /* includes all mods */

    if OidIsValid(OIDNewHeap) {
        Assert!(CheckRelationOidLockedByMe(
            OIDNewHeap,
            AccessExclusiveLock,
            false
        ));
        newrel = table_open(OIDNewHeap, NoLock);
    } else {
        newrel = null_mut();
    }

    /*
     * Prepare a BulkInsertState and options for table_tuple_insert.  The FSM
     * is empty, so don't bother using it.
     */
    if !newrel.is_null() {
        mycid = GetCurrentCommandId(true);
        bistate = GetBulkInsertState();
        ti_options = TABLE_INSERT_SKIP_FSM as uint32;
    } else {
        /* keep compiler quiet about using these uninitialized */
        mycid = 0;
        bistate = null_mut();
        ti_options = 0;
    }

    /*
     * Generate the constraint and default execution states
     */

    estate = CreateExecutorState();

    /* Build the needed expression execution states */
    foreach!(l, (*tab).constraints, {
        let con: *mut NewConstraint = *lfirst(l) as *mut NewConstraint;

        match (*con).contype {
            CONSTR_CHECK => {
                needscan = true;
                (*con).qualstate = ExecPrepareExpr(
                    expand_generated_columns_in_expr((*con).qual, oldrel, 1) as *mut Expr,
                    estate,
                );
            }
            CONSTR_FOREIGN => { /* Nothing to do here */ }
            _ => {
                elog!(
                    ERROR,
                    "unrecognized constraint type: %d",
                    (*con).contype as c_int
                );
            }
        }
    });

    /* Build expression execution states for partition check quals */
    if !(*tab).partition_constraint.is_null() {
        needscan = true;
        partqualstate = ExecPrepareExpr((*tab).partition_constraint, estate);
    }

    foreach!(l, (*tab).newvals, {
        let ex: *mut NewColumnValue = *lfirst(l) as *mut NewColumnValue;

        /* expr already planned */
        (*ex).exprstate = ExecInitExpr((*ex).expr, null_mut());
    });

    /* notnull_attrs = notnull_virtual_attrs = NIL; */
    notnull_virtual_attrs = NIL;
    notnull_attrs = notnull_virtual_attrs;
    if !newrel.is_null() || (*tab).verify_new_notnull {
        /*
         * If we are rebuilding the tuples OR if we added any new but not
         * verified not-null constraints, check all *valid* not-null
         * constraints. This is a bit of overkill but it minimizes risk of
         * bugs.
         *
         * notnull_attrs does *not* collect attribute numbers for valid
         * not-null constraints over virtual generated columns; instead, they
         * are collected in notnull_virtual_attrs for verification elsewhere.
         */
        i = 0;
        while i < (*newTupDesc).natts {
            let attr: *mut CompactAttribute = TupleDescCompactAttr(newTupDesc, i);

            if (*attr).attnullability == ATTNULLABLE_VALID as c_char
                && !CompactAttribute::attisdropped_raw(attr)
            {
                let wholeatt: Form_pg_attribute = TupleDescAttr(newTupDesc, i);

                if (*wholeatt).attgenerated != ATTRIBUTE_GENERATED_VIRTUAL as c_char {
                    notnull_attrs = lappend_int(notnull_attrs, (*wholeatt).attnum as c_int);
                } else {
                    notnull_virtual_attrs =
                        lappend_int(notnull_virtual_attrs, (*wholeatt).attnum as c_int);
                }
            }
            i += 1;
        }
        if !notnull_attrs.is_null() || !notnull_virtual_attrs.is_null() {
            needscan = true;
        }
    }

    if !newrel.is_null() || needscan {
        let econtext: *mut ExprContext;
        let oldslot: *mut TupleTableSlot;
        let newslot: *mut TupleTableSlot;
        let scan: TableScanDesc;
        let oldCxt: MemoryContext;
        let mut dropped_attrs: *mut List = NIL;
        let mut lc: *mut ListCell;
        let snapshot: Snapshot;
        let mut rInfo: *mut ResultRelInfo = null_mut();

        /*
         * When adding or changing a virtual generated column with a not-null
         * constraint, we need to evaluate whether the generation expression
         * is null.  For that, we borrow ExecRelGenVirtualNotNull().  Here, we
         * prepare a dummy ResultRelInfo.
         */
        if notnull_virtual_attrs != NIL {
            let oldcontext: MemoryContext;

            Assert!((*(*newTupDesc).constr).has_generated_virtual);
            Assert!((*(*newTupDesc).constr).has_not_null);
            oldcontext = MemoryContextSwitchTo((*estate).es_query_cxt);
            rInfo = makeNode::<ResultRelInfo>(T_ResultRelInfo);
            InitResultRelInfo(
                rInfo,
                oldrel,
                0, /* dummy rangetable index */
                null_mut(),
                (*estate).es_instrument,
            );
            MemoryContextSwitchTo(oldcontext);
        }

        if !newrel.is_null() {
            ereport!(
                DEBUG1,
                errmsg_internal!("rewriting table \"%s\"", RelationGetRelationName(oldrel))
            );
        } else {
            ereport!(
                DEBUG1,
                errmsg_internal!("verifying table \"%s\"", RelationGetRelationName(oldrel))
            );
        }

        if !newrel.is_null() {
            /*
             * All predicate locks on the tuples or pages are about to be made
             * invalid, because we move tuples around.  Promote them to
             * relation locks.
             */
            TransferPredicateLocksToHeapRelation(oldrel);
        }

        econtext = GetPerTupleExprContext(estate);

        /*
         * Create necessary tuple slots. When rewriting, two slots are needed,
         * otherwise one suffices. In the case where one slot suffices, we
         * need to use the new tuple descriptor, otherwise some constraints
         * can't be evaluated.  Note that even when the tuple layout is the
         * same and no rewrite is required, the tupDescs might not be
         * (consider ADD COLUMN without a default).
         */
        if (*tab).rewrite != 0 {
            Assert!(!newrel.is_null());
            oldslot = MakeSingleTupleTableSlot(oldTupDesc, table_slot_callbacks(oldrel));
            newslot = MakeSingleTupleTableSlot(newTupDesc, table_slot_callbacks(newrel));

            /*
             * Set all columns in the new slot to NULL initially, to ensure
             * columns added as part of the rewrite are initialized to NULL.
             * That is necessary as tab->newvals will not contain an
             * expression for columns with a NULL default, e.g. when adding a
             * column without a default together with a column with a default
             * requiring an actual rewrite.
             */
            ExecStoreAllNullTuple(newslot);
        } else {
            oldslot = MakeSingleTupleTableSlot(newTupDesc, table_slot_callbacks(oldrel));
            newslot = null_mut();
        }

        /*
         * Any attributes that are dropped according to the new tuple
         * descriptor can be set to NULL. We precompute the list of dropped
         * attributes to avoid needing to do so in the per-tuple loop.
         */
        i = 0;
        while i < (*newTupDesc).natts {
            if (*TupleDescAttr(newTupDesc, i)).attisdropped {
                dropped_attrs = lappend_int(dropped_attrs, i);
            }
            i += 1;
        }

        /*
         * Scan through the rows, generating a new row if needed and then
         * checking all the constraints.
         */
        snapshot = RegisterSnapshot(GetLatestSnapshot());
        scan = table_beginscan(oldrel, snapshot, 0, null_mut(), SO_NONE as uint32);

        /*
         * Switch to per-tuple memory context and reset it for each tuple
         * produced, so we don't leak memory.
         */
        oldCxt = MemoryContextSwitchTo(GetPerTupleMemoryContext(estate));

        while table_scan_getnextslot(scan, ForwardScanDirection, oldslot) {
            let insertslot: *mut TupleTableSlot;

            if (*tab).rewrite > 0 {
                /* Extract data from old tuple */
                slot_getallattrs(oldslot);
                ExecClearTuple(newslot);

                /* copy attributes */
                /* sizeof(Datum) * tts_nvalid: the int16 is converted to size_t */
                memcpy(
                    (*newslot).tts_values.cast::<c_void>(),
                    (*oldslot).tts_values.cast::<c_void>(),
                    size_of::<Datum>().wrapping_mul((*oldslot).tts_nvalid as usize),
                );
                memcpy(
                    (*newslot).tts_isnull.cast::<c_void>(),
                    (*oldslot).tts_isnull.cast::<c_void>(),
                    size_of::<bool>().wrapping_mul((*oldslot).tts_nvalid as usize),
                );

                /* Set dropped attributes to null in new tuple */
                foreach!(lc, dropped_attrs, {
                    *(*newslot).tts_isnull.offset(*lfirst_int(lc) as isize) = true;
                });

                /*
                 * Constraints and GENERATED expressions might reference the
                 * tableoid column, so fill tts_tableOid with the desired
                 * value.  (We must do this each time, because it gets
                 * overwritten with newrel's OID during storing.)
                 */
                (*newslot).tts_tableOid = RelationGetRelid(oldrel);

                /*
                 * Process supplied expressions to replace selected columns.
                 *
                 * First, evaluate expressions whose inputs come from the old
                 * tuple.
                 */
                (*econtext).ecxt_scantuple = oldslot;

                foreach!(l, (*tab).newvals, {
                    let ex: *mut NewColumnValue = *lfirst(l) as *mut NewColumnValue;

                    if (*ex).is_generated {
                        continue;
                    }

                    *(*newslot)
                        .tts_values
                        .offset(((*ex).attnum as c_int - 1) as isize) = ExecEvalExpr(
                        (*ex).exprstate,
                        econtext,
                        (*newslot)
                            .tts_isnull
                            .offset(((*ex).attnum as c_int - 1) as isize),
                    );
                });

                ExecStoreVirtualTuple(newslot);

                /*
                 * Now, evaluate any expressions whose inputs come from the
                 * new tuple.  We assume these columns won't reference each
                 * other, so that there's no ordering dependency.
                 */
                (*econtext).ecxt_scantuple = newslot;

                foreach!(l, (*tab).newvals, {
                    let ex: *mut NewColumnValue = *lfirst(l) as *mut NewColumnValue;

                    if !(*ex).is_generated {
                        continue;
                    }

                    *(*newslot)
                        .tts_values
                        .offset(((*ex).attnum as c_int - 1) as isize) = ExecEvalExpr(
                        (*ex).exprstate,
                        econtext,
                        (*newslot)
                            .tts_isnull
                            .offset(((*ex).attnum as c_int - 1) as isize),
                    );
                });

                insertslot = newslot;
            } else {
                /*
                 * If there's no rewrite, old and new table are guaranteed to
                 * have the same AM, so we can just use the old slot to verify
                 * new constraints etc.
                 */
                insertslot = oldslot;
            }

            /* Now check any constraints on the possibly-changed tuple */
            (*econtext).ecxt_scantuple = insertslot;

            foreach_int!(attn, attn__state, notnull_attrs, {
                if slot_attisnull(insertslot, attn) {
                    let attr: Form_pg_attribute = TupleDescAttr(newTupDesc, attn - 1);

                    ereport!(
                        ERROR,
                        errcode(ERRCODE_NOT_NULL_VIOLATION),
                        errmsg!(
                            "column \"%s\" of relation \"%s\" contains null values",
                            NameStr(&raw const (*attr).attname),
                            RelationGetRelationName(oldrel)
                        ),
                        errtablecol(oldrel, attn)
                    );
                }
            });

            if notnull_virtual_attrs != NIL {
                let attnum: AttrNumber;

                attnum = ExecRelGenVirtualNotNull(rInfo, insertslot, estate, notnull_virtual_attrs);
                if attnum != InvalidAttrNumber as AttrNumber {
                    let attr: Form_pg_attribute = TupleDescAttr(newTupDesc, attnum as c_int - 1);

                    ereport!(
                        ERROR,
                        errcode(ERRCODE_NOT_NULL_VIOLATION),
                        errmsg!(
                            "column \"%s\" of relation \"%s\" contains null values",
                            NameStr(&raw const (*attr).attname),
                            RelationGetRelationName(oldrel)
                        ),
                        errtablecol(oldrel, attnum as c_int)
                    );
                }
            }

            foreach!(l, (*tab).constraints, {
                let con: *mut NewConstraint = *lfirst(l) as *mut NewConstraint;

                match (*con).contype {
                    CONSTR_CHECK => {
                        if !ExecCheck((*con).qualstate, econtext) {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_CHECK_VIOLATION),
                                errmsg!(
                                    "check constraint \"%s\" of relation \"%s\" is violated by some row",
                                    (*con).name,
                                    RelationGetRelationName(oldrel)
                                ),
                                errtableconstraint(oldrel, (*con).name)
                            );
                        }
                    }
                    CONSTR_NOTNULL | CONSTR_FOREIGN => { /* Nothing to do here */ }
                    _ => {
                        elog!(
                            ERROR,
                            "unrecognized constraint type: %d",
                            (*con).contype as c_int
                        );
                    }
                }
            });

            if !partqualstate.is_null() && !ExecCheck(partqualstate, econtext) {
                if (*tab).validate_default {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_CHECK_VIOLATION),
                        errmsg!(
                            "updated partition constraint for default partition \"%s\" would be violated by some row",
                            RelationGetRelationName(oldrel)
                        ),
                        errtable(oldrel)
                    );
                } else {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_CHECK_VIOLATION),
                        errmsg!(
                            "partition constraint of relation \"%s\" is violated by some row",
                            RelationGetRelationName(oldrel)
                        ),
                        errtable(oldrel)
                    );
                }
            }

            /* Write the tuple out to the new relation */
            if !newrel.is_null() {
                table_tuple_insert(newrel, insertslot, mycid, ti_options, bistate);
            }

            ResetExprContext(econtext);

            CHECK_FOR_INTERRUPTS();
        }

        MemoryContextSwitchTo(oldCxt);
        table_endscan(scan);
        UnregisterSnapshot(snapshot);

        ExecDropSingleTupleTableSlot(oldslot);
        if !newslot.is_null() {
            ExecDropSingleTupleTableSlot(newslot);
        }
    }

    FreeExecutorState(estate);

    table_close(oldrel, NoLock);
    if !newrel.is_null() {
        FreeBulkInsertState(bistate);

        table_finish_bulk_insert(newrel, ti_options);

        table_close(newrel, NoLock);
    }
}

/*
 * ATGetQueueEntry: find or create an entry in the ALTER TABLE work queue
 */
unsafe fn ATGetQueueEntry(wqueue: *mut *mut List, rel: Relation) -> *mut AlteredTableInfo {
    let relid: Oid = RelationGetRelid(rel);
    let mut tab: *mut AlteredTableInfo;
    let mut ltab: *mut ListCell;

    foreach!(ltab, *wqueue, {
        tab = *lfirst(ltab) as *mut AlteredTableInfo;
        if (*tab).relid == relid {
            return tab;
        }
    });

    /*
     * Not there, so add it.  Note that we make a copy of the relation's
     * existing descriptor before anything interesting can happen to it.
     */
    tab = palloc0_object::<AlteredTableInfo>();
    (*tab).relid = relid;
    (*tab).rel = null_mut(); /* set later */
    (*tab).relkind = (*(*rel).rd_rel).relkind;
    (*tab).oldDesc = CreateTupleDescCopyConstr(RelationGetDescr(rel));
    (*tab).newAccessMethod = InvalidOid;
    (*tab).chgAccessMethod = false;
    (*tab).newTableSpace = InvalidOid;
    (*tab).newrelpersistence = RELPERSISTENCE_PERMANENT as c_char;
    (*tab).chgPersistence = false;

    *wqueue = lappend(*wqueue, tab.cast::<c_void>());

    tab
}

/*
 * The C's switch has no default: a value outside the enum falls out of it to
 * the final "return NULL", which the "_" arm does here.
 */
unsafe fn alter_table_type_to_string(cmdtype: AlterTableType) -> *const c_char {
    match cmdtype {
        AT_AddColumn | AT_AddColumnToView => return c"ADD COLUMN".as_ptr(),
        AT_ColumnDefault | AT_CookedColumnDefault => {
            return c"ALTER COLUMN ... SET DEFAULT".as_ptr();
        }
        AT_DropNotNull => return c"ALTER COLUMN ... DROP NOT NULL".as_ptr(),
        AT_SetNotNull => return c"ALTER COLUMN ... SET NOT NULL".as_ptr(),
        AT_SetExpression => return c"ALTER COLUMN ... SET EXPRESSION".as_ptr(),
        AT_DropExpression => return c"ALTER COLUMN ... DROP EXPRESSION".as_ptr(),
        AT_SetStatistics => return c"ALTER COLUMN ... SET STATISTICS".as_ptr(),
        AT_SetOptions => return c"ALTER COLUMN ... SET".as_ptr(),
        AT_ResetOptions => return c"ALTER COLUMN ... RESET".as_ptr(),
        AT_SetStorage => return c"ALTER COLUMN ... SET STORAGE".as_ptr(),
        AT_SetCompression => return c"ALTER COLUMN ... SET COMPRESSION".as_ptr(),
        AT_DropColumn => return c"DROP COLUMN".as_ptr(),
        AT_AddIndex | AT_ReAddIndex => return null(), /* not real grammar */
        AT_AddConstraint
        | AT_ReAddConstraint
        | AT_ReAddDomainConstraint
        | AT_AddIndexConstraint => {
            return c"ADD CONSTRAINT".as_ptr();
        }
        AT_AlterConstraint => return c"ALTER CONSTRAINT".as_ptr(),
        AT_ValidateConstraint => return c"VALIDATE CONSTRAINT".as_ptr(),
        AT_DropConstraint => return c"DROP CONSTRAINT".as_ptr(),
        AT_ReAddComment => return null(), /* not real grammar */
        AT_AlterColumnType => return c"ALTER COLUMN ... SET DATA TYPE".as_ptr(),
        AT_AlterColumnGenericOptions => return c"ALTER COLUMN ... OPTIONS".as_ptr(),
        AT_ChangeOwner => return c"OWNER TO".as_ptr(),
        AT_ClusterOn => return c"CLUSTER ON".as_ptr(),
        AT_DropCluster => return c"SET WITHOUT CLUSTER".as_ptr(),
        AT_SetAccessMethod => return c"SET ACCESS METHOD".as_ptr(),
        AT_SetLogged => return c"SET LOGGED".as_ptr(),
        AT_SetUnLogged => return c"SET UNLOGGED".as_ptr(),
        AT_DropOids => return c"SET WITHOUT OIDS".as_ptr(),
        AT_SetTableSpace => return c"SET TABLESPACE".as_ptr(),
        AT_SetRelOptions => return c"SET".as_ptr(),
        AT_ResetRelOptions => return c"RESET".as_ptr(),
        AT_ReplaceRelOptions => return null(), /* not real grammar */
        AT_EnableTrig => return c"ENABLE TRIGGER".as_ptr(),
        AT_EnableAlwaysTrig => return c"ENABLE ALWAYS TRIGGER".as_ptr(),
        AT_EnableReplicaTrig => return c"ENABLE REPLICA TRIGGER".as_ptr(),
        AT_DisableTrig => return c"DISABLE TRIGGER".as_ptr(),
        AT_EnableTrigAll => return c"ENABLE TRIGGER ALL".as_ptr(),
        AT_DisableTrigAll => return c"DISABLE TRIGGER ALL".as_ptr(),
        AT_EnableTrigUser => return c"ENABLE TRIGGER USER".as_ptr(),
        AT_DisableTrigUser => return c"DISABLE TRIGGER USER".as_ptr(),
        AT_EnableRule => return c"ENABLE RULE".as_ptr(),
        AT_EnableAlwaysRule => return c"ENABLE ALWAYS RULE".as_ptr(),
        AT_EnableReplicaRule => return c"ENABLE REPLICA RULE".as_ptr(),
        AT_DisableRule => return c"DISABLE RULE".as_ptr(),
        AT_AddInherit => return c"INHERIT".as_ptr(),
        AT_DropInherit => return c"NO INHERIT".as_ptr(),
        AT_AddOf => return c"OF".as_ptr(),
        AT_DropOf => return c"NOT OF".as_ptr(),
        AT_ReplicaIdentity => return c"REPLICA IDENTITY".as_ptr(),
        AT_EnableRowSecurity => return c"ENABLE ROW SECURITY".as_ptr(),
        AT_DisableRowSecurity => return c"DISABLE ROW SECURITY".as_ptr(),
        AT_ForceRowSecurity => return c"FORCE ROW SECURITY".as_ptr(),
        AT_NoForceRowSecurity => return c"NO FORCE ROW SECURITY".as_ptr(),
        AT_GenericOptions => return c"OPTIONS".as_ptr(),
        AT_AttachPartition => return c"ATTACH PARTITION".as_ptr(),
        AT_DetachPartition => return c"DETACH PARTITION".as_ptr(),
        AT_DetachPartitionFinalize => return c"DETACH PARTITION ... FINALIZE".as_ptr(),
        AT_AddIdentity => return c"ALTER COLUMN ... ADD IDENTITY".as_ptr(),
        AT_SetIdentity => return c"ALTER COLUMN ... SET".as_ptr(),
        AT_DropIdentity => return c"ALTER COLUMN ... DROP IDENTITY".as_ptr(),
        AT_ReAddStatistics => return null(), /* not real grammar */
        _ => {}
    }

    null()
}

/*
 * ATSimplePermissions
 *
 * - Ensure that it is a relation (or possibly a view)
 * - Ensure this user is the owner
 * - Ensure that it is not a system table
 */
unsafe fn ATSimplePermissions(cmdtype: AlterTableType, rel: Relation, allowed_targets: c_int) {
    pg_func!(ATSimplePermissions);
    let actual_target: c_int;

    match (*(*rel).rd_rel).relkind as u8 {
        RELKIND_RELATION => {
            actual_target = ATT_TABLE;
        }
        RELKIND_PARTITIONED_TABLE => {
            actual_target = ATT_PARTITIONED_TABLE;
        }
        RELKIND_VIEW => {
            actual_target = ATT_VIEW;
        }
        RELKIND_MATVIEW => {
            actual_target = ATT_MATVIEW;
        }
        RELKIND_INDEX => {
            actual_target = ATT_INDEX;
        }
        RELKIND_PARTITIONED_INDEX => {
            actual_target = ATT_PARTITIONED_INDEX;
        }
        RELKIND_COMPOSITE_TYPE => {
            actual_target = ATT_COMPOSITE_TYPE;
        }
        RELKIND_FOREIGN_TABLE => {
            actual_target = ATT_FOREIGN_TABLE;
        }
        RELKIND_SEQUENCE => {
            actual_target = ATT_SEQUENCE;
        }
        _ => {
            actual_target = 0;
        }
    }

    /* Wrong target type? */
    if (actual_target & allowed_targets) == 0 {
        let action_str: *const c_char = alter_table_type_to_string(cmdtype);

        if !action_str.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                /* translator: %s is a group of some SQL keywords */
                errmsg!(
                    "ALTER action %s cannot be performed on relation \"%s\"",
                    action_str,
                    RelationGetRelationName(rel)
                ),
                errdetail_relkind_not_supported((*(*rel).rd_rel).relkind)
            );
        } else {
            /* internal error? */
            elog!(
                ERROR,
                "invalid ALTER action attempted on relation \"%s\"",
                RelationGetRelationName(rel)
            );
        }
    }

    /* Permissions checks */
    if !object_ownercheck(
        RelationRelationId as Oid,
        RelationGetRelid(rel),
        GetUserId(),
    ) {
        aclcheck_error(
            ACLCHECK_NOT_OWNER,
            get_relkind_objtype((*(*rel).rd_rel).relkind),
            RelationGetRelationName(rel),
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
}

/*
 * ATSimpleRecursion
 *
 * Simple table recursion sufficient for most ALTER TABLE operations.
 * All direct and indirect children are processed in an unspecified order.
 * Note that if a child inherits from the original table via multiple
 * inheritance paths, it will be visited just once.
 */
unsafe fn ATSimpleRecursion(
    wqueue: *mut *mut List,
    rel: Relation,
    cmd: *mut AlterTableCmd,
    recurse: bool,
    lockmode: LOCKMODE,
    context: *mut AlterTableUtilityContext,
) {
    /*
     * Propagate to children, if desired and if there are (or might be) any
     * children.
     */
    if recurse && (*(*rel).rd_rel).relhassubclass {
        let relid: Oid = RelationGetRelid(rel);
        let mut child: *mut ListCell;
        let children: *mut List;

        children = find_all_inheritors(relid, lockmode, null_mut());

        /*
         * find_all_inheritors does the recursive search of the inheritance
         * hierarchy, so all we have to do is process all of the relids in the
         * list that it returns.
         */
        foreach!(child, children, {
            let childrelid: Oid = lfirst_oid(child);
            let childrel: Relation;

            if childrelid == relid {
                continue;
            }
            /* find_all_inheritors already got lock */
            childrel = relation_open(childrelid, NoLock);
            CheckAlterTableIsSafe(childrel);
            ATPrepCmd(wqueue, childrel, cmd, false, true, lockmode, context);
            relation_close(childrel, NoLock);
        });
    }
}

/*
 * Obtain list of partitions of the given table, locking them all at the given
 * lockmode and ensuring that they all pass CheckAlterTableIsSafe.
 *
 * This function is a no-op if the given relation is not a partitioned table;
 * in particular, nothing is done if it's a legacy inheritance parent.
 */
unsafe fn ATCheckPartitionsNotInUse(rel: Relation, lockmode: LOCKMODE) {
    if (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        let inh: *mut List;
        let mut cell: *mut ListCell;

        inh = find_all_inheritors(RelationGetRelid(rel), lockmode, null_mut());
        /* first element is the parent rel; must ignore it */
        for_each_from!(cell, inh, 1, {
            let childrel: Relation;

            /* find_all_inheritors already got lock */
            childrel = table_open(lfirst_oid(cell), NoLock);
            CheckAlterTableIsSafe(childrel);
            table_close(childrel, NoLock);
        });
        list_free(inh);
    }
}

/*
 * ATTypedTableRecursion
 *
 * Propagate ALTER TYPE operations to the typed tables of that type.
 * Also check the RESTRICT/CASCADE behavior.  Given CASCADE, also permit
 * recursion to inheritance children of the typed tables.
 */
unsafe fn ATTypedTableRecursion(
    wqueue: *mut *mut List,
    rel: Relation,
    cmd: *mut AlterTableCmd,
    lockmode: LOCKMODE,
    context: *mut AlterTableUtilityContext,
) {
    let mut child: *mut ListCell;
    let children: *mut List;

    Assert!((*(*rel).rd_rel).relkind == RELKIND_COMPOSITE_TYPE as c_char);

    children = find_typed_table_dependencies(
        (*(*rel).rd_rel).reltype,
        RelationGetRelationName(rel),
        (*cmd).behavior,
    );

    foreach!(child, children, {
        let childrelid: Oid = lfirst_oid(child);
        let childrel: Relation;

        childrel = relation_open(childrelid, lockmode);
        CheckAlterTableIsSafe(childrel);
        ATPrepCmd(wqueue, childrel, cmd, true, true, lockmode, context);
        relation_close(childrel, NoLock);
    });
}

/*
 * find_composite_type_dependencies
 *
 * Check to see if the type "typeOid" is being used in a way that prevents
 * ALTER COLUMN / ALTER ATTRIBUTE on it.  For example, if it's used as a
 * column in some table (possibly nested several levels deep in composite
 * types, arrays, etc!), we must not allow it.  Eventually, we'd like to
 * propagate the check or rewrite operation into such tables, but for now,
 * just error out if we find any.
 *
 * Caller should provide either the associated relation of a rowtype, or a
 * type name (not both) for use in the error message, if any.
 *
 * Note that "typeOid" is not necessarily a composite type; it could also be
 * another container type such as an array or range, or a domain over one of
 * these things.  The name of this function is therefore somewhat historical,
 * but it's not worth changing.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_composite_type_dependencies(
    typeOid: Oid,
    origRelation: Relation,
    origTypeName: *const c_char,
) {
    /* uninitialized in the C; zeroed by the memset below */
    let mut hctl: MaybeUninit<HASHCTL> = MaybeUninit::uninit();
    let visited: *mut HTAB;

    memset(hctl.as_mut_ptr().cast::<c_void>(), 0, size_of::<HASHCTL>());
    (*hctl.as_mut_ptr()).keysize = size_of::<Oid>();
    (*hctl.as_mut_ptr()).entrysize = size_of::<Oid>();
    (*hctl.as_mut_ptr()).hcxt = CurrentMemoryContext;

    visited = hash_create(
        c"visited types".as_ptr(),
        32, /* start small and extend */
        hctl.as_ptr(),
        HASH_ELEM | HASH_BLOBS | HASH_CONTEXT,
    );

    find_composite_type_dependencies_recurse(typeOid, origRelation, origTypeName, visited);

    /*
     * We used to not record pg_depend entries in some cases where we really
     * should have.  Scan the catalog tables for those, too.
     */
    find_missing_composite_type_dependencies(visited, origRelation, origTypeName);

    hash_destroy(visited);
}

/*
 * Recursive part of find_composite_type_dependencies.  'visited' keeps track
 * of types that have already been visited, to avoid duplicating work.
 */
unsafe fn find_composite_type_dependencies_recurse(
    typeOid: Oid,
    origRelation: Relation,
    origTypeName: *const c_char,
    visited: *mut HTAB,
) {
    let depRel: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let depScan: SysScanDesc;
    let mut depTup: HeapTuple;
    /* uninitialized in the C; set by hash_search */
    let mut visited_already: bool = false;

    Assert!(OidIsValid(typeOid));

    /* since this function recurses, it could be driven to stack overflow */
    check_stack_depth();

    /* skip if we visited this type already */
    hash_search(
        visited,
        (&raw const typeOid).cast::<c_void>(),
        HASH_ENTER,
        &raw mut visited_already,
    );
    if visited_already {
        return;
    }

    /*
     * We already hold a lock on the relation being ALTERed, but also lock its
     * rowtype (on first call), and its array type, domains, composite types
     * etc. that depend on the ALTERed type (as we recurse).  This ensures
     * that if a concurrent command is adding a new dependency to any of those
     * types, we will see it.
     */
    LockDatabaseObject(TypeRelationId as Oid, typeOid, 0, AccessExclusiveLock);

    /*
     * We scan pg_depend to find those things that depend on the given type.
     * (We assume we can ignore refobjsubid for a type.)
     */
    depRel = table_open(DependRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_depend_refclassid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(TypeRelationId as Oid),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_depend_refobjid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(typeOid),
    );

    depScan = systable_beginscan(
        depRel,
        DependReferenceIndexId as Oid,
        true,
        null_mut(),
        2,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    loop {
        depTup = systable_getnext(depScan);
        if !HeapTupleIsValid(depTup) {
            break;
        }
        let pg_depend: Form_pg_depend = GETSTRUCT(depTup) as Form_pg_depend;
        /* uninitialized in the C; filled in by ObjectAddressSubSet */
        let mut depobj: ObjectAddress = ObjectAddress {
            classId: 0,
            objectId: 0,
            objectSubId: 0,
        };

        ObjectAddressSubSet(
            &raw mut depobj,
            (*pg_depend).classid,
            (*pg_depend).objid,
            (*pg_depend).objsubid,
        );

        check_composite_type_dependency(
            &raw mut depobj,
            typeOid,
            origRelation,
            origTypeName,
            visited,
        );
    }

    systable_endscan(depScan);

    relation_close(depRel, AccessShareLock);
}

/*
 * check_composite_type_dependency
 *
 * Subroutine of find_composite_type_dependencies, to check whether a
 * dependency from "depobj" makes it unsafe to alter a column of "typeOid".
 * Some dependencies that would prevent dropping a composite type entirely
 * don't prevent ALTERing it.  This function is called after we have
 * established that there is a dependency, to look closer at whether the
 * dependency prevents ALTER or not.
 *
 * Caller should provide either the associated relation of a rowtype, or a
 * type name (not both) for use in the error message, if any.
 *
 * Note that "typeOid" is not necessarily a composite type; it could also be
 * another container type such as an array or range, or a domain over one of
 * these things.
 */
unsafe fn check_composite_type_dependency(
    depobj: *mut ObjectAddress,
    typeOid: Oid,
    origRelation: Relation,
    origTypeName: *const c_char,
    visited: *mut HTAB,
) {
    pg_func!(check_composite_type_dependency);
    let classid: Oid = (*depobj).classId;
    let objid: Oid = (*depobj).objectId;
    let objsubid: int32 = (*depobj).objectSubId;
    let catalog_tup: HeapTuple;
    let mut expr: *mut Node;
    let rel: Relation;
    let tupleDesc: TupleDesc;
    let mut att: Form_pg_attribute;
    let cform: Form_pg_constraint;

    /*
     * By default, a dependency on a type prevents ALTERing it.  But we make
     * many exceptions for cases that are safe:
     */
    match classid {
        c if c == OperatorRelationId as Oid => {
            /*
             * Operators are OK.  The function implementing the operator will
             * have a dependency of its own and will be checked separately.
             */
        }

        c if c == CastRelationId as Oid => {
            /*
             * Casts are also OK.  If the cast uses a function, the function
             * will have a dependency of its own.
             */
        }

        c if c == ProcedureRelationId as Oid => {
            /*
             * A function that uses the composite type as its return or
             * argument type doesn't prevent ALTERing it.  But if the type is
             * used in the DEFAULT expressions or in a new-style SQL
             * function's body, we need to reject, because the expression
             * might contain Consts or other things that would become invalid.
             *
             * Fetch the procedure definition to see which parts are using the
             * type.  Lock it to make sure that a DEFAULT expression is not
             * added to it concurrently with CREATE OR REPLACE FUNCTION.
             */
            LockDatabaseObject(ProcedureRelationId as Oid, objid, 0, AccessShareLock);
            catalog_tup = SearchSysCache1(PROCOID, ObjectIdGetDatum(objid));
            if !HeapTupleIsValid(catalog_tup) {
                elog!(ERROR, "cache lookup failed for function %u", objid);
            }

            /* Is it used in the argument DEFAULTs? */
            expr = get_node_tree_attr(
                PROCOID,
                catalog_tup,
                Anum_pg_proc_proargdefaults as AttrNumber,
            );
            if !expr.is_null() && CheckTypeDependencyInExpr(expr, NIL, typeOid) {
                report_type_used_in_expr(depobj, origRelation, origTypeName);
            }

            /* Is it used in the SQL body? */
            expr = get_node_tree_attr(PROCOID, catalog_tup, Anum_pg_proc_prosqlbody as AttrNumber);
            if !expr.is_null() && CheckTypeDependencyInExpr(expr, NIL, typeOid) {
                report_type_used_in_expr(depobj, origRelation, origTypeName);
            }

            /*
             * Otherwise, it must be used as a return or parameter type, which
             * is OK.
             */
            ReleaseSysCache(catalog_tup);
        }

        c if c == ConstraintRelationId as Oid => {
            /*
             * Constraints referencing the type usually forbid ALTERing it,
             * but there's one exception: a CHECK constraint on a domain
             * referencing the type itself is ignored, if the expression
             * doesn't refer to the type.  In other words, if the dependency
             * exists just because it's a CHECK constraint on the domain, that
             * doesn't prevent altering the underlying type.  (We assume that
             * the constraint cannot be reassigned to a different type, so no
             * need to hold the lock just to check 'contypid'.)
             */
            catalog_tup = SearchSysCache1(CONSTROID, ObjectIdGetDatum(objid));
            if !HeapTupleIsValid(catalog_tup) {
                elog!(ERROR, "cache lookup failed for constraint %u", objid);
            }
            cform = GETSTRUCT(catalog_tup) as Form_pg_constraint;
            if (*cform).contypid == typeOid {
                /*
                 * This is a CHECK constraint on the domain.  Look closer if
                 * the expression actually refers to the target type.
                 */
                LockDatabaseObject(ConstraintRelationId as Oid, objid, 0, AccessShareLock);
                expr = get_node_tree_attr(
                    CONSTROID,
                    catalog_tup,
                    Anum_pg_constraint_conbin as AttrNumber,
                );
                if !expr.is_null() && CheckTypeDependencyInExpr(expr, NIL, typeOid) {
                    report_type_used_in_expr(depobj, origRelation, origTypeName);
                }
            } else {
                /* This is some other constraint using the type */
                report_type_used_in_expr(depobj, origRelation, origTypeName);
            }
            ReleaseSysCache(catalog_tup);
        }

        c if c == TypeRelationId as Oid => {
            /*
             * An array, domain, or range containing the given type doesn't
             * prevent altering it.  But recursively check for uses of this
             * type.  Note that any error message will mention the original
             * type not the container; this is intentional.
             */
            find_composite_type_dependencies_recurse(objid, origRelation, origTypeName, visited);

            /*
             * A domain's default expression can embed a Const of the altered
             * type, however.  We must reject that.
             *
             * find_composite_type_dependencies_recurse() acquired a lock on
             * the type, so we don't need to acquire it here again to inspect
             * the default.
             */
            catalog_tup = SearchSysCache1(TYPEOID, ObjectIdGetDatum(objid));
            if !HeapTupleIsValid(catalog_tup) {
                elog!(ERROR, "cache lookup failed for type %u", objid);
            }

            expr = get_node_tree_attr(
                TYPEOID,
                catalog_tup,
                Anum_pg_type_typdefaultbin as AttrNumber,
            );
            if !expr.is_null() && CheckTypeDependencyInExpr(expr, NIL, typeOid) {
                report_type_used_in_expr(depobj, origRelation, origTypeName);
            }

            ReleaseSysCache(catalog_tup);
        }

        c if c == RelationRelationId as Oid => {
            rel = relation_open(objid, AccessShareLock);
            tupleDesc = RelationGetDescr(rel);

            /*
             * First check for a dependency from a specific column.  (We
             * assume system columns are never of interesting types.)
             */
            if objsubid > 0 && objsubid <= (*tupleDesc).natts {
                att = TupleDescAttr(tupleDesc, objsubid - 1);
            } else {
                /*
                 * We treat a whole-row dependency the same as a dependency
                 * from a specific column, if the relation also has a column
                 * of the given type.  This is because we used to have a gap
                 * in dependency tracking: expression indexes didn't store a
                 * dependency on the indexed type returned by the expression.
                 * That was a bug, but in many typical cases, the expression
                 * still had a dependency on the row type, so we can often
                 * still catch it here.  Treat it as if the dependency was on
                 * the column.  (It could also be that the target type is
                 * embedded in some container type that is stored in an index
                 * column, but the previous recursion should catch such
                 * cases.)
                 *
                 * Any cases of missing dependencies not caught here are
                 * handled by find_missing_composite_type_dependencies().
                 */
                att = null_mut();
                let mut attno: c_int = 1;
                while attno <= (*tupleDesc).natts {
                    att = TupleDescAttr(tupleDesc, attno - 1);
                    if (*att).atttypid == typeOid && !(*att).attisdropped {
                        break;
                    }
                    att = null_mut();
                    attno += 1;
                }
            }
            if !att.is_null() {
                /*
                 * A column uses the datatype.
                 *
                 * We definitely should reject if the relation has storage.
                 *
                 * If it's partitioned, then perhaps we wouldn't have to
                 * reject: if there are partitions then we'll fail when we
                 * find one, else there is no stored data to worry about.
                 * However, it's possible that the type change would affect
                 * conclusions about whether the type is sortable or hashable
                 * and thus (if it's a partitioning column) break the
                 * partitioning rule.  For now, reject for partitioned rels
                 * too.
                 *
                 * Foreign tables don't have storage as such, but they can
                 * have statistics stored in the pg_statistic table.  (It
                 * might be better to remove the statistics than fail the
                 * operation, but with the current code structure, it'd be
                 * inconvenient to memorize the need for removing the
                 * statistics.  Note that if we allowed partitioned tables
                 * here, they could also have statistics.)
                 */
                if RELKIND_HAS_STORAGE((*(*rel).rd_rel).relkind)
                    || RELKIND_HAS_PARTITIONS((*(*rel).rd_rel).relkind)
                    || (*(*rel).rd_rel).relkind == RELKIND_FOREIGN_TABLE as c_char
                {
                    report_type_used_in_column(
                        RelationGetRelationName(rel),
                        NameStr(&raw const (*att).attname),
                        origRelation,
                        origTypeName,
                    );
                }

                if OidIsValid((*(*rel).rd_rel).reltype) && (*(*rel).rd_rel).reltype != typeOid {
                    /*
                     * A view or composite type itself isn't a problem, but we
                     * must recursively check for indirect dependencies via
                     * its rowtype.
                     */
                    find_composite_type_dependencies_recurse(
                        (*(*rel).rd_rel).reltype,
                        origRelation,
                        origTypeName,
                        visited,
                    );
                }
            }

            /*
             * If it's a dependency on the type as whole, look closer what
             * exactly in the relation uses it.  Some uses don't prevent
             * ALTERing the rowtype, but others do.
             *
             * NOTE: We must not use the expressions cached in the relcache,
             * because they go through eval_const_expressions(), which could
             * fold away the thing that caused the dependency.
             */
            if objsubid == 0 {
                /*
                 * If the type is used in a PARTITION BY expression, must be
                 * rejected.
                 */
                if (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
                    let partexprs: *mut List;
                    let mut lc: *mut ListCell;

                    catalog_tup =
                        SearchSysCache1(PARTRELID, ObjectIdGetDatum(RelationGetRelid(rel)));
                    if !HeapTupleIsValid(catalog_tup) {
                        elog!(
                            ERROR,
                            "cache lookup failed for partition key of relation %u",
                            RelationGetRelid(rel)
                        );
                    }
                    partexprs = get_node_tree_attr(
                        PARTRELID,
                        catalog_tup,
                        Anum_pg_partitioned_table_partexprs as AttrNumber,
                    ) as *mut List;
                    foreach!(lc, partexprs, {
                        let partexpr: *mut Node = *lfirst(lc) as *mut Node;

                        /*
                         * Check if it's the PARTITION BY's return type.
                         *
                         * (This could be allowed as long as the table has no
                         * partitions.  The problem really only arises from
                         * the partition bounds stored in the 'relpartbound'
                         * of the partitions.  But it's not worth
                         * distinguishing that case.)
                         *
                         * We had a gap in our dependency tracking in the
                         * past, and didn't record a pg_depend entry for
                         * these.  Any missing dependencies not caught here
                         * are handled by
                         * find_missing_composite_type_dependencies().
                         */
                        if exprType(partexpr) == typeOid {
                            report_type_used_in_expr(depobj, origRelation, origTypeName);
                        }

                        /*
                         * Check if the expression uses the rowtype.  We must
                         * reject that case because otherwise we'd need to
                         * rewrite the expression stored in the catalog, as
                         * well as the partition bounds of all the partitions,
                         * and also because the data might no longer be in the
                         * correct partitions according to the new datatype's
                         * sort order.
                         */
                        if CheckTypeDependencyInSingleRelExpr(
                            partexpr,
                            RelationGetRelid(rel),
                            typeOid,
                        ) {
                            report_type_used_in_expr(depobj, origRelation, origTypeName);
                        }
                    });
                    ReleaseSysCache(catalog_tup);
                }

                /*
                 * If it's an expression or partial index, must reject if the
                 * expressions use the rowtype (it might include Consts).
                 *
                 * If an index uses the target type as a column, we will
                 * rebuild it, but RememberAllDependentForRebuilding() doesn't
                 * handle whole-row dependencies.
                 */
                if !(*rel).rd_indextuple.is_null() {
                    expr = get_node_tree_attr(
                        INDEXRELID,
                        (*rel).rd_indextuple,
                        Anum_pg_index_indexprs as AttrNumber,
                    );
                    if !expr.is_null() {
                        if CheckTypeDependencyInSingleRelExpr(expr, RelationGetRelid(rel), typeOid)
                        {
                            report_type_used_in_expr(depobj, origRelation, origTypeName);
                        }

                        /*
                         * If it's the *return type* of an index expression,
                         * it becomes a column type and we checked that above
                         * already.
                         */
                    }
                    expr = get_node_tree_attr(
                        INDEXRELID,
                        (*rel).rd_indextuple,
                        Anum_pg_index_indpred as AttrNumber,
                    );
                    if !expr.is_null() {
                        if CheckTypeDependencyInSingleRelExpr(expr, RelationGetRelid(rel), typeOid)
                        {
                            report_type_used_in_expr(depobj, origRelation, origTypeName);
                        }
                    }
                }

                /*
                 * We have now checked for all the known reasons that a
                 * relation might depend on a type that prevents ALTERing it.
                 * There are two reasons left that don't prevent ALTER: the
                 * type is the table's reltype, or its TYPE OF type.  (The
                 * TYPE OF case might still prevent the operation, but that's
                 * handled separately by find_typed_table_dependencies())
                 */
                if (*(*rel).rd_rel).reltype == typeOid || (*(*rel).rd_rel).reloftype == typeOid {
                    /* ok */
                } else {
                    /*
                     * We've covered all reasons for this dependency to exist,
                     * so why are we here?  Better play safe and reject it.
                     */
                    Assert!(false);
                    report_type_used_in_expr(depobj, origRelation, origTypeName);
                }
            }

            relation_close(rel, AccessShareLock);
        }

        c if c == PublicationRelRelationId as Oid => {
            /*
             * pg_publication_rel.prqual contains an expression.  It should
             * not contain user-defined types, but CREATE PUBLICATION's
             * definition of a user-defined type is different from a pinned
             * object, so we might see these.
             */
            report_type_used_in_expr(depobj, origRelation, origTypeName);
        }

        /*
         * case RewriteRelationId, AttrDefaultRelationId, TriggerRelationId,
         * PolicyRelationId and StatisticExtRelationId fall through to the
         * default: one arm for the labels, and the default with the same
         * code.
         */
        c if c == RewriteRelationId as Oid
            || c == AttrDefaultRelationId as Oid
            || c == TriggerRelationId as Oid
            || c == PolicyRelationId as Oid
            || c == StatisticExtRelationId as Oid =>
        {
            /* Forbid anything else */
            report_type_used_in_expr(depobj, origRelation, origTypeName);
        }
        _ => {
            /* Forbid anything else */
            report_type_used_in_expr(depobj, origRelation, origTypeName);
        }
    }
}

/*
 * report_type_used_in_column
 *
 * Complain that the ALTER can't proceed because a column uses the type being
 * altered.
 */
unsafe fn report_type_used_in_column(
    relname: *const c_char,
    attname: *const c_char,
    origRelation: Relation,
    origTypeName: *const c_char,
) {
    pg_func!(report_type_used_in_column);
    if !origTypeName.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "cannot alter type \"%s\" because column \"%s.%s\" uses it",
                origTypeName,
                relname,
                attname
            )
        );
    } else if (*(*origRelation).rd_rel).relkind == RELKIND_COMPOSITE_TYPE as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "cannot alter type \"%s\" because column \"%s.%s\" uses it",
                RelationGetRelationName(origRelation),
                relname,
                attname
            )
        );
    } else if (*(*origRelation).rd_rel).relkind == RELKIND_FOREIGN_TABLE as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "cannot alter foreign table \"%s\" because column \"%s.%s\" uses its row type",
                RelationGetRelationName(origRelation),
                relname,
                attname
            )
        );
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "cannot alter table \"%s\" because column \"%s.%s\" uses its row type",
                RelationGetRelationName(origRelation),
                relname,
                attname
            )
        );
    }
}

/*
 * report_type_used_in_expr
 *
 * Complain that the ALTER can't proceed because a stored expression holds a
 * value of the type being altered.
 */
unsafe fn report_type_used_in_expr(
    obj: *const ObjectAddress,
    origRelation: Relation,
    origTypeName: *const c_char,
) {
    pg_func!(report_type_used_in_expr);
    let objdesc: *mut c_char = getObjectDescription(obj, false);

    if !origTypeName.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "cannot alter type \"%s\" because %s uses it",
                origTypeName,
                objdesc
            )
        );
    }

    if (*(*origRelation).rd_rel).relkind == RELKIND_COMPOSITE_TYPE as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "cannot alter type \"%s\" because %s uses it",
                RelationGetRelationName(origRelation),
                objdesc
            )
        );
    }

    if (*(*origRelation).rd_rel).relkind == RELKIND_FOREIGN_TABLE as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "cannot alter foreign table \"%s\" because %s uses its row type",
                RelationGetRelationName(origRelation),
                objdesc
            )
        );
    }

    ereport!(
        ERROR,
        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
        errmsg!(
            "cannot alter table \"%s\" because %s uses its row type",
            RelationGetRelationName(origRelation),
            objdesc
        )
    );
}

/* Read a pg_node_tree column's value as a Node */
unsafe fn get_node_tree_attr(
    cacheId: SysCacheIdentifier,
    tup: HeapTuple,
    attnum: AttrNumber,
) -> *mut Node {
    let val: Datum;
    /* uninitialized in the C; set by SysCacheGetAttr */
    let mut isnull: bool = false;

    val = SysCacheGetAttr(cacheId, tup, attnum, &raw mut isnull);
    if isnull {
        return null_mut();
    }

    stringToNode(TextDatumGetCString(val)) as *mut Node
}

/*
 * find_missing_composite_type_dependencies
 *
 * In the past, we failed to record pg_depend entries for a few cases that
 * clearly form a dependency and should prevent you from ALTERing a rowtype.
 * This function scans the catalogs for the missing dependencies.
 * Unfortunately, these need to resort to sequential scans, which is slow.
 */
unsafe fn find_missing_composite_type_dependencies(
    types: *mut HTAB,
    origRelation: Relation,
    origTypeName: *const c_char,
) {
    let mut catalog_rel: Relation;
    let mut scan: SysScanDesc;
    let mut tup: HeapTuple;

    /*
     * A partition bound is stored as a Const of the PARTITION BY expression's
     * result type.  However, we used to not record a pg_depend entry for
     * that.  Often an expression depends on its result type for other
     * reasons, for example a Const does record a dependency on its type, but
     * as a counter-example, a function call records a dependency only on the
     * function, not on its return type.
     *
     * To find such missing dependencies, scan pg_partitioned_table directly
     * for a key expression that produces typeOid.
     *
     * The expression might return the target type directly, or wrapped in a
     * container such as an array or a range.  We only check for the direct
     * case here, containers are handled by the recursion from
     * find_composite_type_dependencies()
     */
    catalog_rel = table_open(PartitionedRelationId as Oid, AccessShareLock);
    scan = systable_beginscan(catalog_rel, InvalidOid, false, null_mut(), 0, null_mut());
    loop {
        tup = systable_getnext(scan);
        if !HeapTupleIsValid(tup) {
            break;
        }
        let exprs: *mut List;

        /* Is the *result* of the PARTITION BY expression a problem? */
        exprs = get_node_tree_attr(
            PARTRELID,
            tup,
            Anum_pg_partitioned_table_partexprs as AttrNumber,
        ) as *mut List;
        foreach_ptr!(Node, expr, expr__state, exprs, {
            let resultType: Oid = exprType(expr);

            if !hash_search(
                types,
                (&raw const resultType).cast::<c_void>(),
                HASH_FIND,
                null_mut(),
            )
            .is_null()
            {
                let form: Form_pg_partitioned_table = GETSTRUCT(tup) as Form_pg_partitioned_table;
                /* uninitialized in the C; filled in by ObjectAddressSet */
                let mut obj: ObjectAddress = ObjectAddress {
                    classId: 0,
                    objectId: 0,
                    objectSubId: 0,
                };

                ObjectAddressSet(&raw mut obj, RelationRelationId as Oid, (*form).partrelid);
                report_type_used_in_expr(&raw const obj, origRelation, origTypeName);
            }
        });
    }
    systable_endscan(scan);
    table_close(catalog_rel, AccessShareLock);

    /*
     * Similarly, an expression index whose expression returns the target type
     * stores datums of that type in the index, but we used to not record a
     * pg_depend entry for that.  Scan pg_index for those.
     *
     * The predicate of a partial index always returns a boolean, so we don't
     * need to worry about that here.
     */
    catalog_rel = table_open(IndexRelationId as Oid, AccessShareLock);
    scan = systable_beginscan(catalog_rel, InvalidOid, false, null_mut(), 0, null_mut());
    loop {
        tup = systable_getnext(scan);
        if !HeapTupleIsValid(tup) {
            break;
        }
        let exprs: *mut List;

        exprs =
            get_node_tree_attr(INDEXRELID, tup, Anum_pg_index_indexprs as AttrNumber) as *mut List;
        foreach_ptr!(Node, expr, expr__state, exprs, {
            let resultType: Oid = exprType(expr);

            if !hash_search(
                types,
                (&raw const resultType).cast::<c_void>(),
                HASH_FIND,
                null_mut(),
            )
            .is_null()
            {
                let index: Form_pg_index = GETSTRUCT(tup) as Form_pg_index;
                /* uninitialized in the C; filled in by ObjectAddressSet */
                let mut obj: ObjectAddress = ObjectAddress {
                    classId: 0,
                    objectId: 0,
                    objectSubId: 0,
                };

                ObjectAddressSet(&raw mut obj, RelationRelationId as Oid, (*index).indexrelid);
                report_type_used_in_expr(&raw const obj, origRelation, origTypeName);
            }
        });
    }
    systable_endscan(scan);
    table_close(catalog_rel, AccessShareLock);

    /*
     * Similarly, extended statistics on an expression that returns the target
     * type stores a datum of the type into pg_statistic_ext_data at ANALYZE
     * time, and we used to not record a pg_depend entry for that either. Scan
     * pg_statistic_ext for those.
     */
    catalog_rel = table_open(StatisticExtRelationId as Oid, AccessShareLock);
    scan = systable_beginscan(catalog_rel, InvalidOid, false, null_mut(), 0, null_mut());
    loop {
        tup = systable_getnext(scan);
        if !HeapTupleIsValid(tup) {
            break;
        }
        let exprs: *mut List;

        exprs = get_node_tree_attr(
            STATEXTOID,
            tup,
            Anum_pg_statistic_ext_stxexprs as AttrNumber,
        ) as *mut List;
        foreach_ptr!(Node, expr, expr__state, exprs, {
            let resultType: Oid = exprType(expr);

            if !hash_search(
                types,
                (&raw const resultType).cast::<c_void>(),
                HASH_FIND,
                null_mut(),
            )
            .is_null()
            {
                let form: Form_pg_statistic_ext = GETSTRUCT(tup) as Form_pg_statistic_ext;
                /* uninitialized in the C; filled in by ObjectAddressSet */
                let mut obj: ObjectAddress = ObjectAddress {
                    classId: 0,
                    objectId: 0,
                    objectSubId: 0,
                };

                ObjectAddressSet(&raw mut obj, StatisticExtRelationId as Oid, (*form).oid);
                report_type_used_in_expr(&raw const obj, origRelation, origTypeName);
            }
        });
    }
    systable_endscan(scan);
    table_close(catalog_rel, AccessShareLock);
}

/*
 * find_typed_table_dependencies
 *
 * Check to see if a composite type is being used as the type of a
 * typed table.  Abort if any are found and behavior is RESTRICT.
 * Else return the list of tables.
 */
unsafe fn find_typed_table_dependencies(
    typeOid: Oid,
    typeName: *const c_char,
    behavior: DropBehavior,
) -> *mut List {
    pg_func!(find_typed_table_dependencies);
    let classRel: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let scan: TableScanDesc;
    let mut tuple: HeapTuple;
    let mut result: *mut List = NIL;

    classRel = table_open(RelationRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_class_reloftype as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(typeOid),
    );

    scan = table_beginscan_catalog(classRel, 1, key.as_mut_ptr().cast::<ScanKeyData>());

    loop {
        tuple = heap_getnext(scan, ForwardScanDirection);
        if tuple.is_null() {
            break;
        }
        let classform: Form_pg_class = GETSTRUCT(tuple) as Form_pg_class;

        if behavior == DROP_RESTRICT {
            ereport!(
                ERROR,
                errcode(ERRCODE_DEPENDENT_OBJECTS_STILL_EXIST),
                errmsg!(
                    "cannot alter type \"%s\" because it is the type of a typed table",
                    typeName
                ),
                errhint!("Use ALTER ... CASCADE to alter the typed tables too.")
            );
        } else {
            result = lappend_oid(result, (*classform).oid);
        }
    }

    table_endscan(scan);
    table_close(classRel, AccessShareLock);

    result
}

/*
 * check_of_type
 *
 * Check whether a type is suitable for CREATE TABLE OF/ALTER TABLE OF.  If it
 * isn't suitable, throw an error.  Currently, we require that the type
 * originated with CREATE TYPE AS.  We could support any row type, but doing so
 * would require handling a number of extra corner cases in the DDL commands.
 * (Also, allowing domain-over-composite would open up a can of worms about
 * whether and how the domain's constraints should apply to derived tables.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_of_type(typetuple: HeapTuple) {
    pg_func!(check_of_type);
    let typ: Form_pg_type = GETSTRUCT(typetuple) as Form_pg_type;
    #[allow(unused_assignments)] /* the C's initializer, never read */ let mut typeOk: bool = false;

    if (*typ).typtype == TYPTYPE_COMPOSITE as c_char {
        let typeRelation: Relation;

        Assert!(OidIsValid((*typ).typrelid));
        typeRelation = relation_open((*typ).typrelid, AccessShareLock);
        typeOk = (*(*typeRelation).rd_rel).relkind == RELKIND_COMPOSITE_TYPE as c_char;

        /*
         * Close the parent rel, but keep our AccessShareLock on it until xact
         * commit.  That will prevent someone else from deleting or ALTERing
         * the type before the typed table creation/conversion commits.
         */
        relation_close(typeRelation, NoLock);

        if !typeOk {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!(
                    "type %s is the row type of another table",
                    format_type_be((*typ).oid)
                ),
                errdetail!(
                    "A typed table must use a stand-alone composite type created with CREATE TYPE."
                )
            );
        }
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "type %s is not a composite type",
                format_type_be((*typ).oid)
            )
        );
    }
}

/*
 * ALTER TABLE ADD COLUMN
 *
 * Adds an additional attribute to a relation making the assumption that
 * CHECK, NOT NULL, and FOREIGN KEY constraints will be removed from the
 * AT_AddColumn AlterTableCmd by parse_utilcmd.c and added as independent
 * AlterTableCmd's.
 *
 * ADD COLUMN cannot use the normal ALTER TABLE recursion mechanism, because we
 * have to decide at runtime whether to recurse or not depending on whether we
 * actually add a column or merely merge with an existing column.  (We can't
 * check this in a static pre-pass because it won't handle multiple inheritance
 * situations correctly.)
 */
#[allow(clippy::too_many_arguments)]
unsafe fn ATPrepAddColumn(
    wqueue: *mut *mut List,
    rel: Relation,
    recurse: bool,
    recursing: bool,
    is_view: bool,
    cmd: *mut AlterTableCmd,
    lockmode: LOCKMODE,
    context: *mut AlterTableUtilityContext,
) {
    pg_func!(ATPrepAddColumn);
    if (*(*rel).rd_rel).reloftype != InvalidOid && !recursing {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("cannot add column to typed table")
        );
    }

    if (*(*rel).rd_rel).relkind == RELKIND_COMPOSITE_TYPE as c_char {
        ATTypedTableRecursion(wqueue, rel, cmd, lockmode, context);
    }

    if recurse && !is_view {
        (*cmd).recurse = true;
    }
}

/*
 * Add a column to a table.  The return value is the address of the
 * new column in the parent relation.
 *
 * cmd is pass-by-ref so that we can replace it with the parse-transformed
 * copy (but that happens only after we check for IF NOT EXISTS).
 */
#[allow(clippy::too_many_arguments)]
unsafe fn ATExecAddColumn(
    wqueue: *mut *mut List,
    tab: *mut AlteredTableInfo,
    rel: Relation,
    cmd: *mut *mut AlterTableCmd,
    recurse: bool,
    recursing: bool,
    lockmode: LOCKMODE,
    cur_pass: AlterTablePass,
    context: *mut AlterTableUtilityContext,
) -> ObjectAddress {
    pg_func!(ATExecAddColumn);
    let myrelid: Oid = RelationGetRelid(rel);
    let mut colDef: *mut ColumnDef = castNode::<ColumnDef, Node>(T_ColumnDef, (**cmd).def);
    let if_not_exists: bool = (**cmd).missing_ok;
    let pgclass: Relation;
    let attrdesc: Relation;
    let reltup: HeapTuple;
    let relform: Form_pg_class;
    let attribute: Form_pg_attribute;
    let newattnum: c_int;
    let relkind: c_char;
    let mut defval: *mut Expr;
    let children: *mut List;
    let mut child: *mut ListCell;
    let mut childcmd: *mut AlterTableCmd;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let tupdesc: TupleDesc;
    /* uninitialized in the C */
    let mut attextra: FormExtraData_pg_attribute = core::mem::zeroed();
    let mut attextrap: *mut FormExtraData_pg_attribute = null_mut();

    /* since this function recurses, it could be driven to stack overflow */
    check_stack_depth();

    /* At top level, permission check was done in ATPrepCmd, else do it */
    if recursing {
        ATSimplePermissions(
            (**cmd).subtype,
            rel,
            ATT_TABLE | ATT_PARTITIONED_TABLE | ATT_FOREIGN_TABLE,
        );
    }

    if (*(*rel).rd_rel).relispartition && !recursing {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("cannot add column to a partition")
        );
    }

    attrdesc = table_open(AttributeRelationId as Oid, RowExclusiveLock);

    /*
     * Are we adding the column to a recursion child?  If so, check whether to
     * merge with an existing definition for the column.  If we do merge, we
     * must not recurse.  Children will already have the column, and recursing
     * into them would mess up attinhcount.
     */
    if (*colDef).inhcount > 0 {
        let tuple: HeapTuple;

        /* Does child already have a column by this name? */
        tuple = SearchSysCacheCopyAttName(myrelid, (*colDef).colname);
        if HeapTupleIsValid(tuple) {
            let childatt: Form_pg_attribute = GETSTRUCT(tuple) as Form_pg_attribute;
            /* uninitialized in the C; set by typenameTypeIdAndMod */
            let mut ctypeId: Oid = InvalidOid;
            /* uninitialized in the C; set by typenameTypeIdAndMod */
            let mut ctypmod: int32 = 0;
            let ccollid: Oid;

            /* Child column must match on type, typmod, and collation */
            typenameTypeIdAndMod(
                null_mut(),
                (*colDef).typeName,
                &raw mut ctypeId,
                &raw mut ctypmod,
            );
            if ctypeId != (*childatt).atttypid || ctypmod != (*childatt).atttypmod {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg!(
                        "child table \"%s\" has different type for column \"%s\"",
                        RelationGetRelationName(rel),
                        (*colDef).colname
                    )
                );
            }
            ccollid = GetColumnDefCollation(null_mut(), colDef, ctypeId);
            if ccollid != (*childatt).attcollation {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_COLLATION_MISMATCH),
                    errmsg!(
                        "child table \"%s\" has different collation for column \"%s\"",
                        RelationGetRelationName(rel),
                        (*colDef).colname
                    ),
                    errdetail!(
                        "\"%s\" versus \"%s\"",
                        get_collation_name(ccollid),
                        get_collation_name((*childatt).attcollation)
                    )
                );
            }

            /* Bump the existing child att's inhcount */
            if pg_add_s16_overflow((*childatt).attinhcount, 1, &raw mut (*childatt).attinhcount) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                    errmsg!("too many inheritance parents")
                );
            }
            CatalogTupleUpdate(attrdesc, &raw const (*tuple).t_self, tuple);

            heap_freetuple(tuple);

            /* Inform the user about the merge */
            ereport!(
                NOTICE,
                errmsg!(
                    "merging definition of column \"%s\" for child \"%s\"",
                    (*colDef).colname,
                    RelationGetRelationName(rel)
                )
            );

            table_close(attrdesc, RowExclusiveLock);

            /* Make the child column change visible */
            CommandCounterIncrement();

            return InvalidObjectAddress;
        }
    }

    /* skip if the name already exists and if_not_exists is true */
    if !check_for_column_name_collision(rel, (*colDef).colname, if_not_exists) {
        table_close(attrdesc, RowExclusiveLock);
        return InvalidObjectAddress;
    }

    /*
     * Okay, we need to add the column, so go ahead and do parse
     * transformation.  This can result in queueing up, or even immediately
     * executing, subsidiary operations (such as creation of unique indexes);
     * so we mustn't do it until we have made the if_not_exists check.
     *
     * When recursing, the command was already transformed and we needn't do
     * so again.  Also, if context isn't given we can't transform.  (That
     * currently happens only for AT_AddColumnToView; we expect that view.c
     * passed us a ColumnDef that doesn't need work.)
     */
    if !context.is_null() && !recursing {
        *cmd = ATParseTransformCmd(wqueue, tab, rel, *cmd, recurse, lockmode, cur_pass, context);
        Assert!(!(*cmd).is_null());
        colDef = castNode::<ColumnDef, Node>(T_ColumnDef, (**cmd).def);
    }

    /*
     * Regular inheritance children are independent enough not to inherit the
     * identity column from parent hence cannot recursively add identity
     * column if the table has inheritance children.
     *
     * Partitions, on the other hand, are integral part of a partitioned table
     * and inherit identity column.  Hence propagate identity column down the
     * partition hierarchy.
     */
    if (*colDef).identity != 0
        && recurse
        && (*(*rel).rd_rel).relkind != RELKIND_PARTITIONED_TABLE as c_char
        && find_inheritance_children(myrelid, NoLock) != NIL
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TABLE_DEFINITION),
            errmsg!("cannot recursively add identity column to table that has child tables")
        );
    }

    pgclass = table_open(RelationRelationId as Oid, RowExclusiveLock);

    reltup = SearchSysCacheCopy1(RELOID, ObjectIdGetDatum(myrelid));
    if !HeapTupleIsValid(reltup) {
        elog!(ERROR, "cache lookup failed for relation %u", myrelid);
    }
    relform = GETSTRUCT(reltup) as Form_pg_class;
    relkind = (*relform).relkind;

    /* Determine the new attribute's number */
    newattnum = (*relform).relnatts as c_int + 1;
    if newattnum > MaxHeapAttributeNumber {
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
     * Construct new attribute's pg_attribute entry.
     */
    tupdesc = BuildDescForRelation(list_make1(colDef));

    attribute = TupleDescAttr(tupdesc, 0);

    /* Fix up attribute number */
    (*attribute).attnum = newattnum as AttrNumber;

    /* make sure datatype is legal for a column */
    CheckAttributeType(
        NameStr(&raw const (*attribute).attname),
        (*attribute).atttypid,
        (*attribute).attcollation,
        list_make1_oid((*(*rel).rd_rel).reltype),
        if (*attribute).attgenerated == ATTRIBUTE_GENERATED_VIRTUAL as c_char {
            CHKATYPE_IS_VIRTUAL as c_int
        } else {
            0
        },
    );

    /*
     * Set up information to set the new attribute's version, if needed (the
     * relation has a versioned rowtype).
     */
    Assert!(HasVersionedAttributes(rel) || allowSystemTableMods);
    if HasVersionedAttributes(rel) {
        let attversion: XLogRecPtr = GetNextAttributeVersion();

        /*
         * We rely on the version to be monotonic, so make sure that's true,
         * like SetAttributeVersionInTuple() does.
         */
        if attversion <= TupleDescGetVersion((*rel).rd_att) {
            elog!(ERROR, "version of attribute is not increasing");
        }

        attextra.attstattarget.isnull = true;
        attextra.attoptions.value = attoptions_set_version(0 as Datum, true, attversion);
        attextra.attoptions.isnull = false;
        attextrap = &raw mut attextra;
    }

    InsertPgAttributeTuples(attrdesc, tupdesc, myrelid, attextrap, null_mut());

    table_close(attrdesc, RowExclusiveLock);

    /*
     * Update pg_class tuple as appropriate
     */
    (*relform).relnatts = newattnum as int16;

    CatalogTupleUpdate(pgclass, &raw const (*reltup).t_self, reltup);

    heap_freetuple(reltup);

    /* Post creation hook for new attribute */
    InvokeObjectPostCreateHook(RelationRelationId as Oid, myrelid, newattnum);

    table_close(pgclass, RowExclusiveLock);

    /* Make the attribute's catalog entry visible */
    CommandCounterIncrement();

    /*
     * Store the DEFAULT, if any, in the catalogs
     */
    if !(*colDef).raw_default.is_null() {
        let rawEnt: *mut RawColumnDefault;

        rawEnt = palloc_object::<RawColumnDefault>();
        (*rawEnt).attnum = (*attribute).attnum;
        (*rawEnt).raw_default = copyObject((*colDef).raw_default);
        (*rawEnt).generated = (*colDef).generated;

        /*
         * This function is intended for CREATE TABLE, so it processes a
         * _list_ of defaults, but we just do one.
         */
        AddRelationNewConstraints(rel, list_make1(rawEnt), NIL, false, true, false, null());

        /* Make the additional catalog changes visible */
        CommandCounterIncrement();
    }

    /*
     * Tell Phase 3 to fill in the default expression, if there is one.
     *
     * If there is no default, Phase 3 doesn't have to do anything, because
     * that effectively means that the default is NULL.  The heap tuple access
     * routines always check for attnum > # of attributes in tuple, and return
     * NULL if so, so without any modification of the tuple data we will get
     * the effect of NULL values in the new column.
     *
     * An exception occurs when the new column is of a domain type: the domain
     * might have a not-null constraint, or a check constraint that indirectly
     * rejects nulls.  If there are any domain constraints then we construct
     * an explicit NULL default value that will be passed through
     * CoerceToDomain processing.  (This is a tad inefficient, since it causes
     * rewriting the table which we really wouldn't have to do; but we do it
     * to preserve the historical behavior that such a failure will be raised
     * only if the table currently contains some rows.)
     *
     * Note: we use build_column_default, and not just the cooked default
     * returned by AddRelationNewConstraints, so that the right thing happens
     * when a datatype's default applies.
     *
     * Note: it might seem that this should happen at the end of Phase 2, so
     * that the effects of subsequent subcommands can be taken into account.
     * It's intentional that we do it now, though.  The new column should be
     * filled according to what is said in the ADD COLUMN subcommand, so that
     * the effects are the same as if this subcommand had been run by itself
     * and the later subcommands had been issued in new ALTER TABLE commands.
     *
     * We can skip this entirely for relations without storage, since Phase 3
     * is certainly not going to touch them.
     */
    if RELKIND_HAS_STORAGE(relkind) {
        let has_domain_constraints: bool;
        let mut has_missing: bool = false;

        /*
         * For an identity column, we can't use build_column_default(),
         * because the sequence ownership isn't set yet.  So do it manually.
         */
        if (*colDef).identity != 0 {
            let nve: *mut NextValueExpr = makeNode::<NextValueExpr>(T_NextValueExpr);

            (*nve).seqid = RangeVarGetRelid((*colDef).identitySequence, NoLock, false);
            (*nve).typeId = (*attribute).atttypid;

            defval = nve as *mut Expr;
        } else {
            defval = build_column_default(rel, (*attribute).attnum as c_int) as *mut Expr;
        }

        /* Build CoerceToDomain(NULL) expression if needed */
        has_domain_constraints = DomainHasConstraints((*attribute).atttypid, null_mut());
        if defval.is_null() && has_domain_constraints {
            let baseTypeId: Oid;
            let mut baseTypeMod: int32;
            let baseTypeColl: Oid;

            baseTypeMod = (*attribute).atttypmod;
            baseTypeId = getBaseTypeAndTypmod((*attribute).atttypid, &raw mut baseTypeMod);
            baseTypeColl = get_typcollation(baseTypeId);
            defval = makeNullConst(baseTypeId, baseTypeMod, baseTypeColl) as *mut Expr;
            defval = coerce_to_target_type(
                null_mut(),
                defval as *mut Node,
                baseTypeId,
                (*attribute).atttypid,
                (*attribute).atttypmod,
                COERCION_ASSIGNMENT,
                COERCE_IMPLICIT_CAST,
                -1,
            ) as *mut Expr;
            if defval.is_null() {
                /* should not happen */
                elog!(ERROR, "failed to coerce base type to domain");
            }
        }

        if !defval.is_null() {
            let newval: *mut NewColumnValue;

            /* Prepare defval for execution, either here or in Phase 3 */
            defval = expression_planner(defval);

            /* Add the new default to the newvals list */
            newval = palloc0_object::<NewColumnValue>();
            (*newval).attnum = (*attribute).attnum;
            (*newval).expr = defval;
            (*newval).is_generated = (*colDef).generated != b'\0' as c_char;

            (*tab).newvals = lappend((*tab).newvals, newval.cast());

            /*
             * Attempt to skip a complete table rewrite by storing the
             * specified DEFAULT value outside of the heap.  This is only
             * allowed for plain relations and non-generated columns, and the
             * default expression can't be volatile (stable is OK).  Note that
             * contain_volatile_functions deems CoerceToDomain immutable, but
             * here we consider that coercion to a domain with constraints is
             * volatile; else it might fail even when the table is empty.
             */
            if (*(*rel).rd_rel).relkind == RELKIND_RELATION as c_char
                && (*colDef).generated == 0
                && !has_domain_constraints
                && !contain_volatile_functions(defval as *mut Node)
            {
                let estate: *mut EState;
                let exprState: *mut ExprState;
                let missingval: Datum;
                /* uninitialized in the C; set by ExecEvalExpr */
                let mut missingIsNull: bool = false;

                /* Evaluate the default expression */
                estate = CreateExecutorState();
                exprState = ExecPrepareExpr(defval, estate);
                missingval = ExecEvalExpr(
                    exprState,
                    GetPerTupleExprContext(estate),
                    &raw mut missingIsNull,
                );
                /* If it turns out NULL, nothing to do; else store it */
                if !missingIsNull {
                    StoreAttrMissingVal(rel, (*attribute).attnum, missingval);
                    /* Make the additional catalog change visible */
                    CommandCounterIncrement();
                    has_missing = true;
                }
                FreeExecutorState(estate);
            } else {
                /*
                 * Failed to use missing mode.  We have to do a table rewrite
                 * to install the value --- unless it's a virtual generated
                 * column.
                 */
                if (*colDef).generated != ATTRIBUTE_GENERATED_VIRTUAL as c_char {
                    (*tab).rewrite |= AT_REWRITE_DEFAULT_VAL as c_int;
                }
            }
        }

        if !has_missing {
            /*
             * If the new column is NOT NULL, and there is no missing value,
             * tell Phase 3 it needs to check for NULLs.
             */
            (*tab).verify_new_notnull |= (*colDef).is_not_null;
        }
    }

    /*
     * Add needed dependency entries for the new column.
     */
    add_column_datatype_dependency(myrelid, newattnum, (*attribute).atttypid);
    add_column_collation_dependency(myrelid, newattnum, (*attribute).attcollation);

    /*
     * Propagate to children as appropriate.  Unlike most other ALTER
     * routines, we have to do this one level of recursion at a time; we can't
     * use find_all_inheritors to do it in one pass.
     */
    children = find_inheritance_children(RelationGetRelid(rel), lockmode);

    /*
     * If we are told not to recurse, there had better not be any child
     * tables; else the addition would put them out of step.
     */
    if !children.is_null() && !recurse {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TABLE_DEFINITION),
            errmsg!("column must be added to child tables too")
        );
    }

    /* Children should see column as singly inherited */
    if !recursing {
        childcmd = copyObject(*cmd);
        colDef = castNode::<ColumnDef, Node>(T_ColumnDef, (*childcmd).def);
        (*colDef).inhcount = 1;
        (*colDef).is_local = false;
    } else {
        childcmd = *cmd; /* no need to copy again */
    }

    foreach!(child, children, {
        let childrelid: Oid = lfirst_oid(child);
        let childrel: Relation;
        let childtab: *mut AlteredTableInfo;

        /* find_inheritance_children already got lock */
        childrel = table_open(childrelid, NoLock);
        CheckAlterTableIsSafe(childrel);

        /* Find or create work queue entry for this table */
        childtab = ATGetQueueEntry(wqueue, childrel);

        /* Recurse to child; return value is ignored */
        ATExecAddColumn(
            wqueue,
            childtab,
            childrel,
            &raw mut childcmd,
            recurse,
            true,
            lockmode,
            cur_pass,
            context,
        );

        table_close(childrel, NoLock);
    });

    ObjectAddressSubSet(
        &raw mut address,
        RelationRelationId as Oid,
        myrelid,
        newattnum,
    );
    address
}

/*
 * If a new or renamed column will collide with the name of an existing
 * column and if_not_exists is false then error out, else do nothing.
 */
unsafe fn check_for_column_name_collision(
    rel: Relation,
    colname: *const c_char,
    if_not_exists: bool,
) -> bool {
    pg_func!(check_for_column_name_collision);
    let attTuple: HeapTuple;
    let attnum: c_int;

    /*
     * this test is deliberately not attisdropped-aware, since if one tries to
     * add a column matching a dropped column name, it's gonna fail anyway.
     */
    attTuple = SearchSysCache2(
        ATTNAME,
        ObjectIdGetDatum(RelationGetRelid(rel)),
        PointerGetDatum(colname),
    );
    if !HeapTupleIsValid(attTuple) {
        return true;
    }

    attnum = (*(GETSTRUCT(attTuple) as Form_pg_attribute)).attnum as c_int;
    ReleaseSysCache(attTuple);

    /*
     * We throw a different error message for conflicts with system column
     * names, since they are normally not shown and the user might otherwise
     * be confused about the reason for the conflict.
     */
    if attnum <= 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_COLUMN),
            errmsg!(
                "column name \"%s\" conflicts with a system column name",
                colname
            )
        );
    } else {
        if if_not_exists {
            ereport!(
                NOTICE,
                errcode(ERRCODE_DUPLICATE_COLUMN),
                errmsg!(
                    "column \"%s\" of relation \"%s\" already exists, skipping",
                    colname,
                    RelationGetRelationName(rel)
                )
            );
            return false;
        }

        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_COLUMN),
            errmsg!(
                "column \"%s\" of relation \"%s\" already exists",
                colname,
                RelationGetRelationName(rel)
            )
        );
    }

    #[allow(unreachable_code)] /* both branches above end in ereport(ERROR) */ true
}

/*
 * Install a column's dependency on its datatype.
 */
unsafe fn add_column_datatype_dependency(relid: Oid, attnum: int32, typid: Oid) {
    /* uninitialized in the C; every field is set below */
    let mut myself: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    /* uninitialized in the C; every field is set below */
    let mut referenced: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    myself.classId = RelationRelationId as Oid;
    myself.objectId = relid;
    myself.objectSubId = attnum;
    referenced.classId = TypeRelationId as Oid;
    referenced.objectId = typid;
    referenced.objectSubId = 0;
    recordDependencyOn(&raw const myself, &raw const referenced, DEPENDENCY_NORMAL);
}

/*
 * Install a column's dependency on its collation.
 */
unsafe fn add_column_collation_dependency(relid: Oid, attnum: int32, collid: Oid) {
    /* uninitialized in the C; every field is set below */
    let mut myself: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    /* uninitialized in the C; every field is set below */
    let mut referenced: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    /* We know the default collation is pinned, so don't bother recording it */
    if OidIsValid(collid) && collid != DEFAULT_COLLATION_OID as Oid {
        myself.classId = RelationRelationId as Oid;
        myself.objectId = relid;
        myself.objectSubId = attnum;
        referenced.classId = CollationRelationId as Oid;
        referenced.objectId = collid;
        referenced.objectSubId = 0;
        recordDependencyOn(&raw const myself, &raw const referenced, DEPENDENCY_NORMAL);
    }
}

/*
 * ALTER TABLE ALTER COLUMN DROP NOT NULL
 *
 * Return the address of the modified column.  If the column was already
 * nullable, InvalidObjectAddress is returned.
 */
unsafe fn ATExecDropNotNull(
    rel: Relation,
    colName: *const c_char,
    recurse: bool,
    lockmode: LOCKMODE,
) -> ObjectAddress {
    pg_func!(ATExecDropNotNull);
    let tuple: HeapTuple;
    let conTup: HeapTuple;
    let attTup: Form_pg_attribute;
    let attnum: AttrNumber;
    let attr_rel: Relation;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    /*
     * lookup the attribute
     */
    attr_rel = table_open(AttributeRelationId as Oid, RowExclusiveLock);

    tuple = SearchSysCacheCopyAttName(RelationGetRelid(rel), colName);
    if !HeapTupleIsValid(tuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_COLUMN),
            errmsg!(
                "column \"%s\" of relation \"%s\" does not exist",
                colName,
                RelationGetRelationName(rel)
            )
        );
    }
    attTup = GETSTRUCT(tuple) as Form_pg_attribute;
    attnum = (*attTup).attnum;
    ObjectAddressSubSet(
        &raw mut address,
        RelationRelationId as Oid,
        RelationGetRelid(rel),
        attnum as int32,
    );

    /* If the column is already nullable there's nothing to do. */
    if !(*attTup).attnotnull {
        table_close(attr_rel, RowExclusiveLock);
        return InvalidObjectAddress;
    }

    /* Prevent them from altering a system attribute */
    if attnum <= 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot alter system column \"%s\"", colName)
        );
    }

    if (*attTup).attidentity != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!(
                "column \"%s\" of relation \"%s\" is an identity column",
                colName,
                RelationGetRelationName(rel)
            )
        );
    }

    /*
     * If rel is partition, shouldn't drop NOT NULL if parent has the same.
     */
    if (*(*rel).rd_rel).relispartition {
        let parentId: Oid = get_partition_parent(RelationGetRelid(rel), false);
        let parent: Relation = table_open(parentId, AccessShareLock);
        let tupDesc: TupleDesc = RelationGetDescr(parent);
        let parent_attnum: AttrNumber;

        parent_attnum = get_attnum(parentId, colName);
        if (*TupleDescAttr(tupDesc, parent_attnum as c_int - 1)).attnotnull {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!("column \"%s\" is marked NOT NULL in parent table", colName)
            );
        }
        table_close(parent, AccessShareLock);
    }

    /*
     * Find the constraint that makes this column NOT NULL, and drop it.
     * dropconstraint_internal() resets attnotnull.
     */
    conTup = findNotNullConstraintAttnum(RelationGetRelid(rel), attnum);
    if conTup.is_null() {
        elog!(
            ERROR,
            "cache lookup failed for not-null constraint on column \"%s\" of relation \"%s\"",
            colName,
            RelationGetRelationName(rel)
        );
    }

    /* The normal case: we have a pg_constraint row, remove it */
    dropconstraint_internal(rel, conTup, DROP_RESTRICT, recurse, false, false, lockmode);
    heap_freetuple(conTup);

    InvokeObjectPostAlterHook(
        RelationRelationId as Oid,
        RelationGetRelid(rel),
        attnum as c_int,
    );

    table_close(attr_rel, RowExclusiveLock);

    address
}

/*
 * set_attnotnull
 *		Helper to update/validate the pg_attribute status of a not-null
 *		constraint
 *
 * pg_attribute.attnotnull is set true, if it isn't already.
 * If queue_validation is true, also set up wqueue to validate the constraint.
 * wqueue may be given as NULL when validation is not needed (e.g., on table
 * creation).
 */
unsafe fn set_attnotnull(
    wqueue: *mut *mut List,
    rel: Relation,
    attnum: AttrNumber,
    queue_validation: bool,
) {
    pg_func!(set_attnotnull);
    let mut attr: Form_pg_attribute;

    Assert!(!queue_validation || !wqueue.is_null());

    CheckAlterTableIsSafe(rel);

    /*
     * Exit quickly by testing attnotnull from the tupledesc's copy of the
     * attribute.
     */
    attr = TupleDescAttr(RelationGetDescr(rel), attnum as c_int - 1);
    if (*attr).attisdropped {
        return;
    }

    if !(*attr).attnotnull {
        let attr_rel: Relation;
        let tuple: HeapTuple;

        attr_rel = table_open(AttributeRelationId as Oid, RowExclusiveLock);

        tuple = SearchSysCacheCopyAttNum(RelationGetRelid(rel), attnum);
        if !HeapTupleIsValid(tuple) {
            elog!(
                ERROR,
                "cache lookup failed for attribute %d of relation %u",
                attnum as c_int,
                RelationGetRelid(rel)
            );
        }

        attr = GETSTRUCT(tuple) as Form_pg_attribute;

        (*attr).attnotnull = true;
        CatalogTupleUpdate(attr_rel, &raw const (*tuple).t_self, tuple);

        /*
         * If the nullness isn't already proven by validated constraints, have
         * ALTER TABLE phase 3 test for it.
         */
        if queue_validation && !wqueue.is_null() && !NotNullImpliedByRelConstraints(rel, attr) {
            let tab: *mut AlteredTableInfo;

            tab = ATGetQueueEntry(wqueue, rel);
            (*tab).verify_new_notnull = true;
        }

        CommandCounterIncrement();

        table_close(attr_rel, RowExclusiveLock);
        heap_freetuple(tuple);
    } else {
        CacheInvalidateRelcache(rel);
    }
}

/*
 * ALTER TABLE ALTER COLUMN SET NOT NULL
 *
 * Add a not-null constraint to a single table and its children.  Returns
 * the address of the constraint added to the parent relation, if one gets
 * added, or InvalidObjectAddress otherwise.
 *
 * We must recurse to child tables during execution, rather than using
 * ALTER TABLE's normal prep-time recursion.
 */
unsafe fn ATExecSetNotNull(
    wqueue: *mut *mut List,
    rel: Relation,
    mut conName: *mut c_char,
    colName: *mut c_char,
    recurse: bool,
    recursing: bool,
    lockmode: LOCKMODE,
) -> ObjectAddress {
    pg_func!(ATExecSetNotNull);
    let tuple: HeapTuple;
    let attnum: AttrNumber;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let constraint: *mut Constraint;
    let ccon: *mut CookedConstraint;
    let cooked: *mut List;
    let mut is_no_inherit: bool = false;

    /* Guard against stack overflow due to overly deep inheritance tree. */
    check_stack_depth();

    /* At top level, permission check was done in ATPrepCmd, else do it */
    if recursing {
        ATSimplePermissions(
            AT_AddConstraint,
            rel,
            ATT_PARTITIONED_TABLE | ATT_TABLE | ATT_FOREIGN_TABLE,
        );
        Assert!(!conName.is_null());
    }

    attnum = get_attnum(RelationGetRelid(rel), colName);
    if attnum as c_int == InvalidAttrNumber {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_COLUMN),
            errmsg!(
                "column \"%s\" of relation \"%s\" does not exist",
                colName,
                RelationGetRelationName(rel)
            )
        );
    }

    /* Prevent them from altering a system attribute */
    if attnum <= 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot alter system column \"%s\"", colName)
        );
    }

    /* See if there's already a constraint */
    tuple = findNotNullConstraintAttnum(RelationGetRelid(rel), attnum);
    if HeapTupleIsValid(tuple) {
        let conForm: Form_pg_constraint = GETSTRUCT(tuple) as Form_pg_constraint;
        let mut changed: bool = false;

        /*
         * Don't let a NO INHERIT constraint be changed into inherit.
         */
        if (*conForm).connoinherit && recurse {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "cannot change NO INHERIT status of NOT NULL constraint \"%s\" on relation \"%s\"",
                    NameStr(&raw const (*conForm).conname),
                    RelationGetRelationName(rel)
                )
            );
        }

        /*
         * If we find an appropriate constraint, we're almost done, but just
         * need to change some properties on it: if we're recursing, increment
         * coninhcount; if not, set conislocal if not already set.
         */
        if recursing {
            if pg_add_s16_overflow((*conForm).coninhcount, 1, &raw mut (*conForm).coninhcount) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                    errmsg!("too many inheritance parents")
                );
            }
            changed = true;
        } else if !(*conForm).conislocal {
            (*conForm).conislocal = true;
            changed = true;
        } else if !(*conForm).convalidated {
            /*
             * Flip attnotnull and convalidated, and also validate the
             * constraint.
             */
            return ATExecValidateConstraint(
                wqueue,
                rel,
                NameStr(&raw const (*conForm).conname),
                recurse,
                recursing,
                lockmode,
            );
        }

        if changed {
            let constr_rel: Relation;

            constr_rel = table_open(ConstraintRelationId as Oid, RowExclusiveLock);

            CatalogTupleUpdate(constr_rel, &raw const (*tuple).t_self, tuple);
            ObjectAddressSet(
                &raw mut address,
                ConstraintRelationId as Oid,
                (*conForm).oid,
            );
            table_close(constr_rel, RowExclusiveLock);
        }

        if changed {
            return address;
        } else {
            return InvalidObjectAddress;
        }
    }

    /*
     * If we're asked not to recurse, and children exist, raise an error for
     * partitioned tables.  For inheritance, we act as if NO INHERIT had been
     * specified.
     */
    if !recurse && find_inheritance_children(RelationGetRelid(rel), NoLock) != NIL {
        if (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!("constraint must be added to child tables too"),
                errhint!("Do not specify the ONLY keyword.")
            );
        } else {
            is_no_inherit = true;
        }
    }

    /*
     * No constraint exists; we must add one.  First determine a name to use,
     * if we haven't already.
     */
    if !recursing {
        Assert!(conName.is_null());
        conName = ChooseConstraintName(
            RelationGetRelationName(rel),
            colName,
            c"not_null".as_ptr(),
            RelationGetNamespace(rel),
            NIL,
        );
    }

    constraint = makeNotNullConstraint(makeString(colName));
    (*constraint).is_no_inherit = is_no_inherit;
    (*constraint).conname = conName;

    /* and do it */
    cooked = AddRelationNewConstraints(
        rel,
        NIL,
        list_make1(constraint),
        false,
        !recursing,
        false,
        null(),
    );
    ccon = (*linitial(cooked)).cast::<CookedConstraint>();
    ObjectAddressSet(
        &raw mut address,
        ConstraintRelationId as Oid,
        (*ccon).conoid,
    );

    /* Mark pg_attribute.attnotnull for the column and queue validation */
    set_attnotnull(wqueue, rel, attnum, true);

    InvokeObjectPostAlterHook(
        RelationRelationId as Oid,
        RelationGetRelid(rel),
        attnum as c_int,
    );

    /*
     * Recurse to propagate the constraint to children that don't have one.
     */
    if recurse {
        let children: *mut List;

        children = find_inheritance_children(RelationGetRelid(rel), lockmode);

        foreach_oid!(childoid, childoid__state, children, {
            let childrel: Relation = table_open(childoid, NoLock);

            CommandCounterIncrement();

            ATExecSetNotNull(wqueue, childrel, conName, colName, recurse, true, lockmode);
            table_close(childrel, NoLock);
        });
    }

    address
}

/*
 * NotNullImpliedByRelConstraints
 *		Does rel's existing constraints imply NOT NULL for the given attribute?
 */
unsafe fn NotNullImpliedByRelConstraints(rel: Relation, attr: Form_pg_attribute) -> bool {
    pg_func!(NotNullImpliedByRelConstraints);
    let nnulltest: *mut NullTest = makeNode::<NullTest>(T_NullTest);

    (*nnulltest).arg = makeVar(
        1,
        (*attr).attnum,
        (*attr).atttypid,
        (*attr).atttypmod,
        (*attr).attcollation,
        0,
    ) as *mut Expr;
    (*nnulltest).nulltesttype = IS_NOT_NULL;

    /*
     * argisrow = false is correct even for a composite column, because
     * attnotnull does not represent a SQL-spec IS NOT NULL test in such a
     * case, just IS DISTINCT FROM NULL.
     */
    (*nnulltest).argisrow = false;
    (*nnulltest).location = -1;

    if ConstraintImpliedByRelConstraint(rel, list_make1(nnulltest), NIL) {
        ereport!(
            DEBUG1,
            errmsg_internal!(
                "existing constraints on column \"%s.%s\" are sufficient to prove that it does not contain nulls",
                RelationGetRelationName(rel),
                NameStr(&raw const (*attr).attname)
            )
        );
        return true;
    }

    false
}

/*
 * ALTER TABLE ALTER COLUMN SET/DROP DEFAULT
 *
 * Return the address of the affected column.
 */
#[allow(unused_variables)] /* lockmode is unused in the C too */
unsafe fn ATExecColumnDefault(
    rel: Relation,
    colName: *const c_char,
    newDefault: *mut Node,
    lockmode: LOCKMODE,
) -> ObjectAddress {
    pg_func!(ATExecColumnDefault);
    let tupdesc: TupleDesc = RelationGetDescr(rel);
    let attnum: AttrNumber;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    /*
     * get the number of the attribute
     */
    attnum = get_attnum(RelationGetRelid(rel), colName);
    if attnum as c_int == InvalidAttrNumber {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_COLUMN),
            errmsg!(
                "column \"%s\" of relation \"%s\" does not exist",
                colName,
                RelationGetRelationName(rel)
            )
        );
    }

    /* Prevent them from altering a system attribute */
    if attnum <= 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot alter system column \"%s\"", colName)
        );
    }

    if (*TupleDescAttr(tupdesc, attnum as c_int - 1)).attidentity != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!(
                "column \"%s\" of relation \"%s\" is an identity column",
                colName,
                RelationGetRelationName(rel)
            ),
            /* translator: %s is an SQL ALTER command */
            if !newDefault.is_null() {
                0
            } else {
                errhint!(
                    "Use %s instead.",
                    c"ALTER TABLE ... ALTER COLUMN ... DROP IDENTITY".as_ptr()
                )
            }
        );
    }

    if (*TupleDescAttr(tupdesc, attnum as c_int - 1)).attgenerated != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!(
                "column \"%s\" of relation \"%s\" is a generated column",
                colName,
                RelationGetRelationName(rel)
            ),
            if !newDefault.is_null() {
                /* translator: %s is an SQL ALTER command */
                errhint!(
                    "Use %s instead.",
                    c"ALTER TABLE ... ALTER COLUMN ... SET EXPRESSION".as_ptr()
                )
            } else if (*TupleDescAttr(tupdesc, attnum as c_int - 1)).attgenerated
                == ATTRIBUTE_GENERATED_STORED as c_char
            {
                errhint!(
                    "Use %s instead.",
                    c"ALTER TABLE ... ALTER COLUMN ... DROP EXPRESSION".as_ptr()
                )
            } else {
                0
            }
        );
    }

    /*
     * Remove any old default for the column.  We use RESTRICT here for
     * safety, but at present we do not expect anything to depend on the
     * default.
     *
     * We treat removing the existing default as an internal operation when it
     * is preparatory to adding a new default, but as a user-initiated
     * operation when the user asked for a drop.
     */
    RemoveAttrDefault(
        RelationGetRelid(rel),
        attnum,
        DROP_RESTRICT,
        false,
        !newDefault.is_null(),
    );

    if !newDefault.is_null() {
        /* SET DEFAULT */
        let rawEnt: *mut RawColumnDefault;

        rawEnt = palloc_object::<RawColumnDefault>();
        (*rawEnt).attnum = attnum;
        (*rawEnt).raw_default = newDefault;
        (*rawEnt).generated = b'\0' as c_char;

        /*
         * This function is intended for CREATE TABLE, so it processes a
         * _list_ of defaults, but we just do one.
         */
        AddRelationNewConstraints(rel, list_make1(rawEnt), NIL, false, true, false, null());
    }

    ObjectAddressSubSet(
        &raw mut address,
        RelationRelationId as Oid,
        RelationGetRelid(rel),
        attnum as int32,
    );
    address
}

/*
 * Add a pre-cooked default expression.
 *
 * Return the address of the affected column.
 */
unsafe fn ATExecCookedColumnDefault(
    rel: Relation,
    attnum: AttrNumber,
    newDefault: *mut Node,
) -> ObjectAddress {
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    /*
     * This is used for a cooked default copied by CREATE TABLE ... LIKE,
     * which adds new type dependencies.  Such a default doesn't go through
     * AddRelationNewConstraints(), and StoreAttrDefault() leaves the
     * privilege checks to its caller, so we must check for USAGE on the types
     * here.
     */
    CheckUsageOnTypesInSingleRelExpr(newDefault, RelationGetRelid(rel), GetUserId());

    /*
     * Remove any old default for the column.  We use RESTRICT here for
     * safety, but at present we do not expect anything to depend on the
     * default.  (In ordinary cases, there could not be a default in place
     * anyway, but it's possible when combining LIKE with inheritance.)
     */
    RemoveAttrDefault(RelationGetRelid(rel), attnum, DROP_RESTRICT, false, true);

    let _ = StoreAttrDefault(rel, attnum, newDefault, true);

    ObjectAddressSubSet(
        &raw mut address,
        RelationRelationId as Oid,
        RelationGetRelid(rel),
        attnum as int32,
    );
    address
}

/*
 * ALTER TABLE ALTER COLUMN ADD IDENTITY
 *
 * Return the address of the affected column.
 */
unsafe fn ATExecAddIdentity(
    rel: Relation,
    colName: *const c_char,
    def: *mut Node,
    lockmode: LOCKMODE,
    recurse: bool,
    recursing: bool,
) -> ObjectAddress {
    pg_func!(ATExecAddIdentity);
    let attrelation: Relation;
    let tuple: HeapTuple;
    let attTup: Form_pg_attribute;
    let attnum: AttrNumber;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let cdef: *mut ColumnDef = castNode::<ColumnDef, Node>(T_ColumnDef, def);
    let ispartitioned: bool;

    ispartitioned = (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char;
    if ispartitioned && !recurse {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TABLE_DEFINITION),
            errmsg!("cannot add identity to a column of only the partitioned table"),
            errhint!("Do not specify the ONLY keyword.")
        );
    }

    if (*(*rel).rd_rel).relispartition && !recursing {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TABLE_DEFINITION),
            errmsg!("cannot add identity to a column of a partition")
        );
    }

    attrelation = table_open(AttributeRelationId as Oid, RowExclusiveLock);

    tuple = SearchSysCacheCopyAttName(RelationGetRelid(rel), colName);
    if !HeapTupleIsValid(tuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_COLUMN),
            errmsg!(
                "column \"%s\" of relation \"%s\" does not exist",
                colName,
                RelationGetRelationName(rel)
            )
        );
    }
    attTup = GETSTRUCT(tuple) as Form_pg_attribute;
    attnum = (*attTup).attnum;

    /* Can't alter a system attribute */
    if attnum <= 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot alter system column \"%s\"", colName)
        );
    }

    /*
     * Creating a column as identity implies NOT NULL, so adding the identity
     * to an existing column that is not NOT NULL would create a state that
     * cannot be reproduced without contortions.
     */
    if !(*attTup).attnotnull {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "column \"%s\" of relation \"%s\" must be declared NOT NULL before identity can be added",
                colName,
                RelationGetRelationName(rel)
            )
        );
    }

    /*
     * On the other hand, if a not-null constraint exists, then verify that
     * it's compatible.
     */
    if (*attTup).attnotnull {
        let contup: HeapTuple;
        let conForm: Form_pg_constraint;

        contup = findNotNullConstraintAttnum(RelationGetRelid(rel), attnum);
        if !HeapTupleIsValid(contup) {
            elog!(
                ERROR,
                "cache lookup failed for not-null constraint on column \"%s\" of relation \"%s\"",
                colName,
                RelationGetRelationName(rel)
            );
        }

        conForm = GETSTRUCT(contup) as Form_pg_constraint;
        if !(*conForm).convalidated {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "incompatible NOT VALID constraint \"%s\" on relation \"%s\"",
                    NameStr(&raw const (*conForm).conname),
                    RelationGetRelationName(rel)
                ),
                errhint!(
                    "You might need to validate it using %s.",
                    c"ALTER TABLE ... VALIDATE CONSTRAINT".as_ptr()
                )
            );
        }
    }

    if (*attTup).attidentity != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "column \"%s\" of relation \"%s\" is already an identity column",
                colName,
                RelationGetRelationName(rel)
            )
        );
    }

    if (*attTup).atthasdef {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "column \"%s\" of relation \"%s\" already has a default value",
                colName,
                RelationGetRelationName(rel)
            )
        );
    }

    (*attTup).attidentity = (*cdef).identity;
    CatalogTupleUpdate(attrelation, &raw const (*tuple).t_self, tuple);

    InvokeObjectPostAlterHook(
        RelationRelationId as Oid,
        RelationGetRelid(rel),
        (*attTup).attnum as c_int,
    );
    ObjectAddressSubSet(
        &raw mut address,
        RelationRelationId as Oid,
        RelationGetRelid(rel),
        attnum as int32,
    );
    heap_freetuple(tuple);

    table_close(attrelation, RowExclusiveLock);

    /*
     * Recurse to propagate the identity column to partitions.  Identity is
     * not inherited in regular inheritance children.
     */
    if recurse && ispartitioned {
        let children: *mut List;
        let mut lc: *mut ListCell;

        children = find_inheritance_children(RelationGetRelid(rel), lockmode);

        foreach!(lc, children, {
            let childrel: Relation;

            childrel = table_open(lfirst_oid(lc), NoLock);
            ATExecAddIdentity(childrel, colName, def, lockmode, recurse, true);
            table_close(childrel, NoLock);
        });
    }

    address
}

/*
 * ALTER TABLE ALTER COLUMN SET { GENERATED or sequence options }
 *
 * Return the address of the affected column.
 */
unsafe fn ATExecSetIdentity(
    rel: Relation,
    colName: *const c_char,
    def: *mut Node,
    lockmode: LOCKMODE,
    recurse: bool,
    recursing: bool,
) -> ObjectAddress {
    pg_func!(ATExecSetIdentity);
    let mut option: *mut ListCell;
    let mut generatedEl: *mut DefElem = null_mut();
    let tuple: HeapTuple;
    let attTup: Form_pg_attribute;
    let attnum: AttrNumber;
    let attrelation: Relation;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let ispartitioned: bool;

    ispartitioned = (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char;
    if ispartitioned && !recurse {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TABLE_DEFINITION),
            errmsg!("cannot change identity column of only the partitioned table"),
            errhint!("Do not specify the ONLY keyword.")
        );
    }

    if (*(*rel).rd_rel).relispartition && !recursing {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TABLE_DEFINITION),
            errmsg!("cannot change identity column of a partition")
        );
    }

    foreach!(option, castNode::<List, Node>(T_List, def), {
        let defel: *mut DefElem = lfirst_node::<DefElem>(T_DefElem, option);

        if strcmp((*defel).defname, c"generated".as_ptr()) == 0 {
            if !generatedEl.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("conflicting or redundant options")
                );
            }
            generatedEl = defel;
        } else {
            elog!(ERROR, "option \"%s\" not recognized", (*defel).defname);
        }
    });

    /*
     * Even if there is nothing to change here, we run all the checks.  There
     * will be a subsequent ALTER SEQUENCE that relies on everything being
     * there.
     */

    attrelation = table_open(AttributeRelationId as Oid, RowExclusiveLock);
    tuple = SearchSysCacheCopyAttName(RelationGetRelid(rel), colName);
    if !HeapTupleIsValid(tuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_COLUMN),
            errmsg!(
                "column \"%s\" of relation \"%s\" does not exist",
                colName,
                RelationGetRelationName(rel)
            )
        );
    }

    attTup = GETSTRUCT(tuple) as Form_pg_attribute;
    attnum = (*attTup).attnum;

    if attnum <= 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot alter system column \"%s\"", colName)
        );
    }

    if (*attTup).attidentity == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "column \"%s\" of relation \"%s\" is not an identity column",
                colName,
                RelationGetRelationName(rel)
            )
        );
    }

    if !generatedEl.is_null() {
        (*attTup).attidentity = defGetInt32(generatedEl) as c_char;
        CatalogTupleUpdate(attrelation, &raw const (*tuple).t_self, tuple);

        InvokeObjectPostAlterHook(
            RelationRelationId as Oid,
            RelationGetRelid(rel),
            (*attTup).attnum as c_int,
        );
        ObjectAddressSubSet(
            &raw mut address,
            RelationRelationId as Oid,
            RelationGetRelid(rel),
            attnum as int32,
        );
    } else {
        address = InvalidObjectAddress;
    }

    heap_freetuple(tuple);
    table_close(attrelation, RowExclusiveLock);

    /*
     * Recurse to propagate the identity change to partitions. Identity is not
     * inherited in regular inheritance children.
     */
    if !generatedEl.is_null() && recurse && ispartitioned {
        let children: *mut List;
        let mut lc: *mut ListCell;

        children = find_inheritance_children(RelationGetRelid(rel), lockmode);

        foreach!(lc, children, {
            let childrel: Relation;

            childrel = table_open(lfirst_oid(lc), NoLock);
            ATExecSetIdentity(childrel, colName, def, lockmode, recurse, true);
            table_close(childrel, NoLock);
        });
    }

    address
}

/*
 * ALTER TABLE ALTER COLUMN DROP IDENTITY
 *
 * Return the address of the affected column.
 */
unsafe fn ATExecDropIdentity(
    rel: Relation,
    colName: *const c_char,
    missing_ok: bool,
    lockmode: LOCKMODE,
    recurse: bool,
    recursing: bool,
) -> ObjectAddress {
    pg_func!(ATExecDropIdentity);
    let tuple: HeapTuple;
    let attTup: Form_pg_attribute;
    let attnum: AttrNumber;
    let attrelation: Relation;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let seqid: Oid;
    /* uninitialized in the C; every field is set below */
    let mut seqaddress: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let ispartitioned: bool;

    ispartitioned = (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char;
    if ispartitioned && !recurse {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TABLE_DEFINITION),
            errmsg!("cannot drop identity from a column of only the partitioned table"),
            errhint!("Do not specify the ONLY keyword.")
        );
    }

    if (*(*rel).rd_rel).relispartition && !recursing {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TABLE_DEFINITION),
            errmsg!("cannot drop identity from a column of a partition")
        );
    }

    attrelation = table_open(AttributeRelationId as Oid, RowExclusiveLock);
    tuple = SearchSysCacheCopyAttName(RelationGetRelid(rel), colName);
    if !HeapTupleIsValid(tuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_COLUMN),
            errmsg!(
                "column \"%s\" of relation \"%s\" does not exist",
                colName,
                RelationGetRelationName(rel)
            )
        );
    }

    attTup = GETSTRUCT(tuple) as Form_pg_attribute;
    attnum = (*attTup).attnum;

    if attnum <= 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot alter system column \"%s\"", colName)
        );
    }

    if (*attTup).attidentity == 0 {
        if !missing_ok {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "column \"%s\" of relation \"%s\" is not an identity column",
                    colName,
                    RelationGetRelationName(rel)
                )
            );
        } else {
            ereport!(
                NOTICE,
                errmsg!(
                    "column \"%s\" of relation \"%s\" is not an identity column, skipping",
                    colName,
                    RelationGetRelationName(rel)
                )
            );
            heap_freetuple(tuple);
            table_close(attrelation, RowExclusiveLock);
            return InvalidObjectAddress;
        }
    }

    (*attTup).attidentity = b'\0' as c_char;
    CatalogTupleUpdate(attrelation, &raw const (*tuple).t_self, tuple);

    InvokeObjectPostAlterHook(
        RelationRelationId as Oid,
        RelationGetRelid(rel),
        (*attTup).attnum as c_int,
    );
    ObjectAddressSubSet(
        &raw mut address,
        RelationRelationId as Oid,
        RelationGetRelid(rel),
        attnum as int32,
    );
    heap_freetuple(tuple);

    table_close(attrelation, RowExclusiveLock);

    /*
     * Recurse to drop the identity from column in partitions.  Identity is
     * not inherited in regular inheritance children so ignore them.
     */
    if recurse && ispartitioned {
        let children: *mut List;
        let mut lc: *mut ListCell;

        children = find_inheritance_children(RelationGetRelid(rel), lockmode);

        foreach!(lc, children, {
            let childrel: Relation;

            childrel = table_open(lfirst_oid(lc), NoLock);
            ATExecDropIdentity(childrel, colName, false, lockmode, recurse, true);
            table_close(childrel, NoLock);
        });
    }

    if !recursing {
        /* drop the internal sequence */
        seqid = getIdentitySequence(rel, attnum, false);
        deleteDependencyRecordsForClass(
            RelationRelationId as Oid,
            seqid,
            RelationRelationId as Oid,
            DEPENDENCY_INTERNAL as c_char,
        );
        CommandCounterIncrement();
        seqaddress.classId = RelationRelationId as Oid;
        seqaddress.objectId = seqid;
        seqaddress.objectSubId = 0;
        performDeletion(
            &raw const seqaddress,
            DROP_RESTRICT,
            PERFORM_DELETION_INTERNAL as c_int,
        );
    }

    address
}

/*
 * ALTER TABLE ALTER COLUMN SET EXPRESSION
 *
 * Return the address of the affected column.
 */
#[allow(unused_variables)] /* lockmode is unused in the C too */
unsafe fn ATExecSetExpression(
    tab: *mut AlteredTableInfo,
    rel: Relation,
    colName: *const c_char,
    newExpr: *mut Node,
    lockmode: LOCKMODE,
) -> ObjectAddress {
    pg_func!(ATExecSetExpression);
    let tuple: HeapTuple;
    let attTup: Form_pg_attribute;
    let attnum: AttrNumber;
    let attgenerated: c_char;
    let rewrite: bool;
    let attrdefoid: Oid;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let defval: *mut Expr;
    let newval: *mut NewColumnValue;
    let rawEnt: *mut RawColumnDefault;

    tuple = SearchSysCacheAttName(RelationGetRelid(rel), colName);
    if !HeapTupleIsValid(tuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_COLUMN),
            errmsg!(
                "column \"%s\" of relation \"%s\" does not exist",
                colName,
                RelationGetRelationName(rel)
            )
        );
    }

    attTup = GETSTRUCT(tuple) as Form_pg_attribute;

    attnum = (*attTup).attnum;
    if attnum <= 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot alter system column \"%s\"", colName)
        );
    }

    attgenerated = (*attTup).attgenerated;
    if attgenerated == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "column \"%s\" of relation \"%s\" is not a generated column",
                colName,
                RelationGetRelationName(rel)
            )
        );
    }

    if attgenerated == ATTRIBUTE_GENERATED_VIRTUAL as c_char && (*attTup).attnotnull {
        (*tab).verify_new_notnull = true;
    }

    /*
     * We need to prevent this because a change of expression could affect a
     * row filter and inject expressions that are not permitted in a row
     * filter.  XXX We could try to have a more precise check to catch only
     * publications with row filters, or even re-verify the row filter
     * expressions.
     */
    if attgenerated == ATTRIBUTE_GENERATED_VIRTUAL as c_char
        && GetRelationIncludedPublications(RelationGetRelid(rel)) != NIL
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "ALTER TABLE / SET EXPRESSION is not supported for virtual generated columns in tables that are part of a publication"
            ),
            errdetail!(
                "Column \"%s\" of relation \"%s\" is a virtual generated column.",
                colName,
                RelationGetRelationName(rel)
            )
        );
    }

    rewrite = attgenerated == ATTRIBUTE_GENERATED_STORED as c_char;

    ReleaseSysCache(tuple);

    if rewrite {
        /*
         * Clear all the missing values if we're rewriting the table, since
         * this renders them pointless.
         */
        RelationClearMissing(rel);

        /* make sure we don't conflict with later attribute modifications */
        CommandCounterIncrement();
    }

    /*
     * Find everything that depends on the column (constraints, indexes, etc),
     * and record enough information to let us recreate the objects.
     */
    RememberAllDependentForRebuilding(tab, AT_SetExpression, rel, attnum, colName);

    /*
     * Find whole-row referenced objects that depend on the column
     * (constraints, indexes, etc.), and record enough information to let us
     * recreate the objects.
     */
    RememberWholeRowDependentForRebuilding(tab, AT_SetExpression, rel);

    /*
     * Drop the dependency records of the GENERATED expression, in particular
     * its INTERNAL dependency on the column, which would otherwise cause
     * dependency.c to refuse to perform the deletion.
     */
    attrdefoid = GetAttrDefaultOid(RelationGetRelid(rel), attnum);
    if !OidIsValid(attrdefoid) {
        elog!(
            ERROR,
            "could not find attrdef tuple for relation %u attnum %d",
            RelationGetRelid(rel),
            attnum as c_int
        );
    }
    let _ = deleteDependencyRecordsFor(AttrDefaultRelationId as Oid, attrdefoid, false);

    /* Make above changes visible */
    CommandCounterIncrement();

    /*
     * Get rid of the GENERATED expression itself.  We use RESTRICT here for
     * safety, but at present we do not expect anything to depend on the
     * expression.
     */
    RemoveAttrDefault(RelationGetRelid(rel), attnum, DROP_RESTRICT, false, false);

    /* Prepare to store the new expression, in the catalogs */
    rawEnt = palloc_object::<RawColumnDefault>();
    (*rawEnt).attnum = attnum;
    (*rawEnt).raw_default = newExpr;
    (*rawEnt).generated = attgenerated;

    /* Store the generated expression */
    AddRelationNewConstraints(rel, list_make1(rawEnt), NIL, false, true, false, null());

    /* Make above new expression visible */
    CommandCounterIncrement();

    if rewrite {
        /* Prepare for table rewrite */
        defval = build_column_default(rel, attnum as c_int) as *mut Expr;

        newval = palloc0_object::<NewColumnValue>();
        (*newval).attnum = attnum;
        (*newval).expr = expression_planner(defval);
        (*newval).is_generated = true;

        (*tab).newvals = lappend((*tab).newvals, newval.cast());
        (*tab).rewrite |= AT_REWRITE_DEFAULT_VAL as c_int;
    }

    /* Drop any pg_statistic entry for the column */
    RemoveStatistics(RelationGetRelid(rel), attnum);

    InvokeObjectPostAlterHook(
        RelationRelationId as Oid,
        RelationGetRelid(rel),
        attnum as c_int,
    );

    ObjectAddressSubSet(
        &raw mut address,
        RelationRelationId as Oid,
        RelationGetRelid(rel),
        attnum as int32,
    );
    address
}

/*
 * ALTER TABLE ALTER COLUMN DROP EXPRESSION
 */
#[allow(unused_variables)] /* lockmode is unused in the C too */
unsafe fn ATPrepDropExpression(
    rel: Relation,
    cmd: *mut AlterTableCmd,
    recurse: bool,
    recursing: bool,
    lockmode: LOCKMODE,
) {
    pg_func!(ATPrepDropExpression);
    /*
     * Reject ONLY if there are child tables -- but only, of course, at the
     * top of the tree, otherwise it'd be impossible to run this command with
     * trees deeper than two levels.  Caller already got lock.
     */
    if !recurse && !recursing && !find_inheritance_children(RelationGetRelid(rel), NoLock).is_null()
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("ALTER TABLE / DROP EXPRESSION must be applied to child tables too")
        );
    }

    /*
     * Cannot drop generation expression from inherited columns.
     */
    if !recursing {
        let tuple: HeapTuple;
        let attTup: Form_pg_attribute;

        tuple = SearchSysCacheCopyAttName(RelationGetRelid(rel), (*cmd).name);
        if !HeapTupleIsValid(tuple) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                errmsg!(
                    "column \"%s\" of relation \"%s\" does not exist",
                    (*cmd).name,
                    RelationGetRelationName(rel)
                )
            );
        }

        attTup = GETSTRUCT(tuple) as Form_pg_attribute;

        if (*attTup).attinhcount > 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!("cannot drop generation expression from inherited column")
            );
        }
    }
}

/*
 * Return the address of the affected column.
 */
#[allow(unused_variables)] /* lockmode is unused in the C too */
unsafe fn ATExecDropExpression(
    rel: Relation,
    colName: *const c_char,
    missing_ok: bool,
    lockmode: LOCKMODE,
) -> ObjectAddress {
    pg_func!(ATExecDropExpression);
    let tuple: HeapTuple;
    let attTup: Form_pg_attribute;
    let attnum: AttrNumber;
    let attrelation: Relation;
    let attrdefoid: Oid;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    attrelation = table_open(AttributeRelationId as Oid, RowExclusiveLock);
    tuple = SearchSysCacheCopyAttName(RelationGetRelid(rel), colName);
    if !HeapTupleIsValid(tuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_COLUMN),
            errmsg!(
                "column \"%s\" of relation \"%s\" does not exist",
                colName,
                RelationGetRelationName(rel)
            )
        );
    }

    attTup = GETSTRUCT(tuple) as Form_pg_attribute;
    attnum = (*attTup).attnum;

    if attnum <= 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot alter system column \"%s\"", colName)
        );
    }

    /*
     * TODO: This could be done, but it would need a table rewrite to
     * materialize the generated values.  Note that for the time being, we
     * still error with missing_ok, so that we don't silently leave the column
     * as generated.
     */
    if (*attTup).attgenerated == ATTRIBUTE_GENERATED_VIRTUAL as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("ALTER TABLE / DROP EXPRESSION is not supported for virtual generated columns"),
            errdetail!(
                "Column \"%s\" of relation \"%s\" is a virtual generated column.",
                colName,
                RelationGetRelationName(rel)
            )
        );
    }

    if (*attTup).attgenerated == 0 {
        if !missing_ok {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "column \"%s\" of relation \"%s\" is not a generated column",
                    colName,
                    RelationGetRelationName(rel)
                )
            );
        } else {
            ereport!(
                NOTICE,
                errmsg!(
                    "column \"%s\" of relation \"%s\" is not a generated column, skipping",
                    colName,
                    RelationGetRelationName(rel)
                )
            );
            heap_freetuple(tuple);
            table_close(attrelation, RowExclusiveLock);
            return InvalidObjectAddress;
        }
    }

    /*
     * Mark the column as no longer generated.  (The atthasdef flag needs to
     * get cleared too, but RemoveAttrDefault will handle that.)
     */
    (*attTup).attgenerated = b'\0' as c_char;
    CatalogTupleUpdate(attrelation, &raw const (*tuple).t_self, tuple);

    InvokeObjectPostAlterHook(
        RelationRelationId as Oid,
        RelationGetRelid(rel),
        attnum as c_int,
    );
    heap_freetuple(tuple);

    table_close(attrelation, RowExclusiveLock);

    /*
     * Drop the dependency records of the GENERATED expression, in particular
     * its INTERNAL dependency on the column, which would otherwise cause
     * dependency.c to refuse to perform the deletion.
     */
    attrdefoid = GetAttrDefaultOid(RelationGetRelid(rel), attnum);
    if !OidIsValid(attrdefoid) {
        elog!(
            ERROR,
            "could not find attrdef tuple for relation %u attnum %d",
            RelationGetRelid(rel),
            attnum as c_int
        );
    }
    let _ = deleteDependencyRecordsFor(AttrDefaultRelationId as Oid, attrdefoid, false);

    /* Make above changes visible */
    CommandCounterIncrement();

    /*
     * Get rid of the GENERATED expression itself.  We use RESTRICT here for
     * safety, but at present we do not expect anything to depend on the
     * default.
     */
    RemoveAttrDefault(RelationGetRelid(rel), attnum, DROP_RESTRICT, false, false);

    ObjectAddressSubSet(
        &raw mut address,
        RelationRelationId as Oid,
        RelationGetRelid(rel),
        attnum as int32,
    );
    address
}

/*
 * ALTER TABLE ALTER COLUMN SET STATISTICS
 *
 * Return value is the address of the modified column
 */
#[allow(unused_variables)] /* lockmode is unused in the C too */
unsafe fn ATExecSetStatistics(
    rel: Relation,
    colName: *const c_char,
    colNum: int16,
    newValue: *mut Node,
    lockmode: LOCKMODE,
) -> ObjectAddress {
    pg_func!(ATExecSetStatistics);
    let mut newtarget: c_int = 0;
    let newtarget_default: bool;
    let attrelation: Relation;
    let tuple: HeapTuple;
    let newtuple: HeapTuple;
    let attrtuple: Form_pg_attribute;
    let attnum: AttrNumber;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    /* uninitialized in the C */
    let mut repl_val: [Datum; Natts_pg_attribute as usize] =
        [0 as Datum; Natts_pg_attribute as usize];
    let mut repl_null: [bool; Natts_pg_attribute as usize];
    let mut repl_repl: [bool; Natts_pg_attribute as usize];

    /*
     * We allow referencing columns by numbers only for indexes, since table
     * column numbers could contain gaps if columns are later dropped.
     */
    if (*(*rel).rd_rel).relkind != RELKIND_INDEX as c_char
        && (*(*rel).rd_rel).relkind != RELKIND_PARTITIONED_INDEX as c_char
        && colName.is_null()
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot refer to non-index column by number")
        );
    }

    /* -1 was used in previous versions for the default setting */
    if !newValue.is_null() && intVal(newValue) != -1 {
        newtarget = intVal(newValue);
        newtarget_default = false;
    } else {
        newtarget_default = true;
    }

    if !newtarget_default {
        /*
         * Limit target to a sane range
         */
        if newtarget < 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("statistics target %d is too low", newtarget)
            );
        } else if newtarget > MAX_STATISTICS_TARGET {
            newtarget = MAX_STATISTICS_TARGET;
            ereport!(
                WARNING,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("lowering statistics target to %d", newtarget)
            );
        }
    }

    attrelation = table_open(AttributeRelationId as Oid, RowExclusiveLock);

    if !colName.is_null() {
        tuple = SearchSysCacheAttName(RelationGetRelid(rel), colName);

        if !HeapTupleIsValid(tuple) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                errmsg!(
                    "column \"%s\" of relation \"%s\" does not exist",
                    colName,
                    RelationGetRelationName(rel)
                )
            );
        }
    } else {
        tuple = SearchSysCacheAttNum(RelationGetRelid(rel), colNum);

        if !HeapTupleIsValid(tuple) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                errmsg!(
                    "column number %d of relation \"%s\" does not exist",
                    colNum as c_int,
                    RelationGetRelationName(rel)
                )
            );
        }
    }

    attrtuple = GETSTRUCT(tuple) as Form_pg_attribute;

    attnum = (*attrtuple).attnum;
    if attnum <= 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot alter system column \"%s\"", colName)
        );
    }

    /*
     * Prevent this as long as the ANALYZE code skips virtual generated
     * columns.
     */
    if (*attrtuple).attgenerated == ATTRIBUTE_GENERATED_VIRTUAL as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "cannot alter statistics on virtual generated column \"%s\"",
                colName
            )
        );
    }

    if (*(*rel).rd_rel).relkind == RELKIND_INDEX as c_char
        || (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_INDEX as c_char
    {
        if attnum > (*(*rel).rd_index).indnkeyatts {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "cannot alter statistics on included column \"%s\" of index \"%s\"",
                    NameStr(&raw const (*attrtuple).attname),
                    RelationGetRelationName(rel)
                )
            );
        } else if *(&raw const (*(*rel).rd_index).indkey.values)
            .cast::<int16>()
            .offset((attnum as c_int - 1) as isize)
            != 0
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "cannot alter statistics on non-expression column \"%s\" of index \"%s\"",
                    NameStr(&raw const (*attrtuple).attname),
                    RelationGetRelationName(rel)
                ),
                errhint!("Alter statistics on table column instead.")
            );
        }
    }

    /* Build new tuple. */
    /* memset(repl_null, false, sizeof(repl_null)); */
    repl_null = [false; Natts_pg_attribute as usize];
    /* memset(repl_repl, false, sizeof(repl_repl)); */
    repl_repl = [false; Natts_pg_attribute as usize];
    if !newtarget_default {
        repl_val[(Anum_pg_attribute_attstattarget - 1) as usize] =
            Int16GetDatum(newtarget as int16);
    } else {
        repl_null[(Anum_pg_attribute_attstattarget - 1) as usize] = true;
    }
    repl_repl[(Anum_pg_attribute_attstattarget - 1) as usize] = true;
    newtuple = heap_modify_tuple(
        tuple,
        RelationGetDescr(attrelation),
        repl_val.as_ptr(),
        repl_null.as_ptr(),
        repl_repl.as_ptr(),
    );
    CatalogTupleUpdate(attrelation, &raw const (*tuple).t_self, newtuple);

    InvokeObjectPostAlterHook(
        RelationRelationId as Oid,
        RelationGetRelid(rel),
        (*attrtuple).attnum as c_int,
    );
    ObjectAddressSubSet(
        &raw mut address,
        RelationRelationId as Oid,
        RelationGetRelid(rel),
        attnum as int32,
    );

    heap_freetuple(newtuple);

    ReleaseSysCache(tuple);

    table_close(attrelation, RowExclusiveLock);

    address
}

/*
 * Return value is the address of the modified column
 */
#[allow(unused_variables)] /* lockmode is unused in the C too */
unsafe fn ATExecSetOptions(
    rel: Relation,
    colName: *const c_char,
    mut options: *mut Node,
    isReset: bool,
    lockmode: LOCKMODE,
) -> ObjectAddress {
    pg_func!(ATExecSetOptions);
    let attrelation: Relation;
    let tuple: HeapTuple;
    let newtuple: HeapTuple;
    let attrtuple: Form_pg_attribute;
    let attnum: AttrNumber;
    let datum: Datum;
    let newOptions: Datum;
    /* uninitialized in the C; set by SysCacheGetAttr */
    let mut isnull: bool = false;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    /* uninitialized in the C */
    let mut repl_val: [Datum; Natts_pg_attribute as usize] =
        [0 as Datum; Natts_pg_attribute as usize];
    let mut repl_null: [bool; Natts_pg_attribute as usize];
    let mut repl_repl: [bool; Natts_pg_attribute as usize];

    attrelation = table_open(AttributeRelationId as Oid, RowExclusiveLock);

    tuple = SearchSysCacheAttName(RelationGetRelid(rel), colName);

    if !HeapTupleIsValid(tuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_COLUMN),
            errmsg!(
                "column \"%s\" of relation \"%s\" does not exist",
                colName,
                RelationGetRelationName(rel)
            )
        );
    }
    attrtuple = GETSTRUCT(tuple) as Form_pg_attribute;

    attnum = (*attrtuple).attnum;
    if attnum <= 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot alter system column \"%s\"", colName)
        );
    }

    /*
     * Build the list of column options, ignoring spuriously passed attribute
     * versions.
     *
     * See src/backend/catalog/README.attver.md's "Version storage in the
     * catalog" section.
     */
    {
        let mut filtered: *mut List = NIL;
        let mut lc: *mut ListCell;
        let mut found: bool = false;

        foreach!(lc, castNode::<List, Node>(T_List, options), {
            let def: *mut DefElem = lfirst_node::<DefElem>(T_DefElem, lc);

            if (*def).defnamespace.is_null()
                && strcmp((*def).defname, ATTRIBUTE_VERSION_ATTOPTION.as_ptr()) == 0
            {
                found = true;
            } else {
                filtered = lappend(filtered, def.cast());
            }
        });

        if found {
            /*
             * It'd be too verbose to warn every time an option is ignored,
             * therefore just use DEBUG1 for now.
             */
            ereport!(
                DEBUG1,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "ignoring reserved attribute option \"%s\"",
                    ATTRIBUTE_VERSION_ATTOPTION.as_ptr()
                )
            );
            options = filtered as *mut Node;
        }
    }

    /* Generate new proposed attoptions (text array) */
    datum = SysCacheGetAttr(
        ATTNAME,
        tuple,
        Anum_pg_attribute_attoptions as AttrNumber,
        &raw mut isnull,
    );
    newOptions = transformRelOptions(
        if isnull { 0 as Datum } else { datum },
        castNode::<List, Node>(T_List, options),
        null(),
        null(),
        false,
        isReset,
    );
    /* Validate new options */
    let _ = attribute_reloptions(newOptions, true);

    /* Build new tuple. */
    /* memset(repl_null, false, sizeof(repl_null)); */
    repl_null = [false; Natts_pg_attribute as usize];
    /* memset(repl_repl, false, sizeof(repl_repl)); */
    repl_repl = [false; Natts_pg_attribute as usize];
    if newOptions != 0 as Datum {
        repl_val[(Anum_pg_attribute_attoptions - 1) as usize] = newOptions;
    } else {
        repl_null[(Anum_pg_attribute_attoptions - 1) as usize] = true;
    }
    repl_repl[(Anum_pg_attribute_attoptions - 1) as usize] = true;
    newtuple = heap_modify_tuple(
        tuple,
        RelationGetDescr(attrelation),
        repl_val.as_ptr(),
        repl_null.as_ptr(),
        repl_repl.as_ptr(),
    );

    /* Update system catalog. */
    CatalogTupleUpdate(attrelation, &raw const (*newtuple).t_self, newtuple);

    InvokeObjectPostAlterHook(
        RelationRelationId as Oid,
        RelationGetRelid(rel),
        (*attrtuple).attnum as c_int,
    );
    ObjectAddressSubSet(
        &raw mut address,
        RelationRelationId as Oid,
        RelationGetRelid(rel),
        attnum as int32,
    );

    heap_freetuple(newtuple);

    ReleaseSysCache(tuple);

    table_close(attrelation, RowExclusiveLock);

    address
}

/*
 * Helper function for ATExecSetStorage and ATExecSetCompression
 *
 * Set the attstorage and/or attcompression fields for index columns
 * associated with the specified table column.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn SetIndexStorageProperties(
    rel: Relation,
    attrelation: Relation,
    attnum: AttrNumber,
    setstorage: bool,
    newstorage: c_char,
    setcompression: bool,
    newcompression: c_char,
    lockmode: LOCKMODE,
) {
    let mut lc: *mut ListCell;

    foreach!(lc, RelationGetIndexList(rel), {
        let indexoid: Oid = lfirst_oid(lc);
        let indrel: Relation;
        let mut indattnum: AttrNumber = 0;
        let tuple: HeapTuple;

        indrel = index_open(indexoid, lockmode);

        let mut i: c_int = 0;
        while i < (*(*indrel).rd_index).indnatts as c_int {
            if *(&raw const (*(*indrel).rd_index).indkey.values)
                .cast::<int16>()
                .offset(i as isize)
                == attnum
            {
                indattnum = (i + 1) as AttrNumber;
                break;
            }
            i += 1;
        }

        if indattnum == 0 {
            index_close(indrel, lockmode);
            continue;
        }

        tuple = SearchSysCacheCopyAttNum(RelationGetRelid(indrel), indattnum);

        if HeapTupleIsValid(tuple) {
            let attrtuple: Form_pg_attribute = GETSTRUCT(tuple) as Form_pg_attribute;

            if setstorage {
                (*attrtuple).attstorage = newstorage;
            }

            if setcompression {
                (*attrtuple).attcompression = newcompression;
            }

            CatalogTupleUpdate(attrelation, &raw const (*tuple).t_self, tuple);

            InvokeObjectPostAlterHook(
                RelationRelationId as Oid,
                RelationGetRelid(rel),
                (*attrtuple).attnum as c_int,
            );

            heap_freetuple(tuple);
        }

        index_close(indrel, lockmode);
    });
}

/*
 * ALTER TABLE ALTER COLUMN SET STORAGE
 *
 * Return value is the address of the modified column
 */
unsafe fn ATExecSetStorage(
    rel: Relation,
    colName: *const c_char,
    newValue: *mut Node,
    lockmode: LOCKMODE,
) -> ObjectAddress {
    pg_func!(ATExecSetStorage);
    let attrelation: Relation;
    let tuple: HeapTuple;
    let attrtuple: Form_pg_attribute;
    let attnum: AttrNumber;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    attrelation = table_open(AttributeRelationId as Oid, RowExclusiveLock);

    tuple = SearchSysCacheCopyAttName(RelationGetRelid(rel), colName);

    if !HeapTupleIsValid(tuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_COLUMN),
            errmsg!(
                "column \"%s\" of relation \"%s\" does not exist",
                colName,
                RelationGetRelationName(rel)
            )
        );
    }
    attrtuple = GETSTRUCT(tuple) as Form_pg_attribute;

    attnum = (*attrtuple).attnum;
    if attnum <= 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot alter system column \"%s\"", colName)
        );
    }

    (*attrtuple).attstorage = GetAttributeStorage((*attrtuple).atttypid, strVal(newValue));

    CatalogTupleUpdate(attrelation, &raw const (*tuple).t_self, tuple);

    InvokeObjectPostAlterHook(
        RelationRelationId as Oid,
        RelationGetRelid(rel),
        (*attrtuple).attnum as c_int,
    );

    /*
     * Apply the change to indexes as well (only for simple index columns,
     * matching behavior of index.c ConstructTupleDescriptor()).
     */
    SetIndexStorageProperties(
        rel,
        attrelation,
        attnum,
        true,
        (*attrtuple).attstorage,
        false,
        0,
        lockmode,
    );

    heap_freetuple(tuple);

    table_close(attrelation, RowExclusiveLock);

    ObjectAddressSubSet(
        &raw mut address,
        RelationRelationId as Oid,
        RelationGetRelid(rel),
        attnum as int32,
    );
    address
}

/*
 * ALTER TABLE DROP COLUMN
 *
 * DROP COLUMN cannot use the normal ALTER TABLE recursion mechanism,
 * because we have to decide at runtime whether to recurse or not depending
 * on whether attinhcount goes to zero or not.  (We can't check this in a
 * static pre-pass because it won't handle multiple inheritance situations
 * correctly.)
 */
unsafe fn ATPrepDropColumn(
    wqueue: *mut *mut List,
    rel: Relation,
    recurse: bool,
    recursing: bool,
    cmd: *mut AlterTableCmd,
    lockmode: LOCKMODE,
    context: *mut AlterTableUtilityContext,
) {
    pg_func!(ATPrepDropColumn);
    if (*(*rel).rd_rel).reloftype != InvalidOid && !recursing {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("cannot drop column from typed table")
        );
    }

    if (*(*rel).rd_rel).relkind == RELKIND_COMPOSITE_TYPE as c_char {
        ATTypedTableRecursion(wqueue, rel, cmd, lockmode, context);
    }

    if recurse {
        (*cmd).recurse = true;
    }
}

/*
 * Drops column 'colName' from relation 'rel' and returns the address of the
 * dropped column.  The column is also dropped (or marked as no longer
 * inherited from relation) from the relation's inheritance children, if any.
 *
 * In the recursive invocations for inheritance child relations, instead of
 * dropping the column directly (if to be dropped at all), its object address
 * is added to 'addrs', which must be non-NULL in such invocations.  All
 * columns are dropped at the same time after all the children have been
 * checked recursively.
 */
#[allow(clippy::too_many_arguments)]
#[allow(clippy::only_used_in_recursion)] /* wqueue, as in the C */
unsafe fn ATExecDropColumn(
    wqueue: *mut *mut List,
    rel: Relation,
    colName: *const c_char,
    behavior: DropBehavior,
    recurse: bool,
    recursing: bool,
    missing_ok: bool,
    lockmode: LOCKMODE,
    mut addrs: *mut ObjectAddresses,
) -> ObjectAddress {
    pg_func!(ATExecDropColumn);
    let mut tuple: HeapTuple;
    let targetatt: Form_pg_attribute;
    let attnum: AttrNumber;
    let children: *mut List;
    /* uninitialized in the C; every field is set below */
    let mut object: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    /* uninitialized in the C; set by has_partition_attrs */
    let mut is_expr: bool = false;

    /* At top level, permission check was done in ATPrepCmd, else do it */
    if recursing {
        ATSimplePermissions(
            AT_DropColumn,
            rel,
            ATT_TABLE | ATT_PARTITIONED_TABLE | ATT_FOREIGN_TABLE,
        );
    }

    /* Initialize addrs on the first invocation */
    Assert!(!recursing || !addrs.is_null());

    /* since this function recurses, it could be driven to stack overflow */
    check_stack_depth();

    if !recursing {
        addrs = new_object_addresses();
    }

    /*
     * get the number of the attribute
     */
    tuple = SearchSysCacheAttName(RelationGetRelid(rel), colName);
    if !HeapTupleIsValid(tuple) {
        if !missing_ok {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                errmsg!(
                    "column \"%s\" of relation \"%s\" does not exist",
                    colName,
                    RelationGetRelationName(rel)
                )
            );
        } else {
            ereport!(
                NOTICE,
                errmsg!(
                    "column \"%s\" of relation \"%s\" does not exist, skipping",
                    colName,
                    RelationGetRelationName(rel)
                )
            );
            return InvalidObjectAddress;
        }
    }
    targetatt = GETSTRUCT(tuple) as Form_pg_attribute;

    attnum = (*targetatt).attnum;

    /* Can't drop a system attribute */
    if attnum <= 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot drop system column \"%s\"", colName)
        );
    }

    /*
     * Don't drop inherited columns, unless recursing (presumably from a drop
     * of the parent column)
     */
    if (*targetatt).attinhcount > 0 && !recursing {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TABLE_DEFINITION),
            errmsg!("cannot drop inherited column \"%s\"", colName)
        );
    }

    /*
     * Don't drop columns used in the partition key, either.  (If we let this
     * go through, the key column's dependencies would cause a cascaded drop
     * of the whole table, which is surely not what the user expected.)
     */
    if has_partition_attrs(
        rel,
        bms_make_singleton(attnum as c_int - FirstLowInvalidHeapAttributeNumber),
        &raw mut is_expr,
    ) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TABLE_DEFINITION),
            errmsg!(
                "cannot drop column \"%s\" because it is part of the partition key of relation \"%s\"",
                colName,
                RelationGetRelationName(rel)
            )
        );
    }

    ReleaseSysCache(tuple);

    /*
     * Propagate to children as appropriate.  Unlike most other ALTER
     * routines, we have to do this one level of recursion at a time; we can't
     * use find_all_inheritors to do it in one pass.
     */
    children = find_inheritance_children(RelationGetRelid(rel), lockmode);

    if !children.is_null() {
        let attr_rel: Relation;
        let mut child: *mut ListCell;

        /*
         * In case of a partitioned table, the column must be dropped from the
         * partitions as well.
         */
        if (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char && !recurse {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!("cannot drop column from only the partitioned table when partitions exist"),
                errhint!("Do not specify the ONLY keyword.")
            );
        }

        attr_rel = table_open(AttributeRelationId as Oid, RowExclusiveLock);
        foreach!(child, children, {
            let childrelid: Oid = lfirst_oid(child);
            let childrel: Relation;
            let childatt: Form_pg_attribute;

            /* find_inheritance_children already got lock */
            childrel = table_open(childrelid, NoLock);
            CheckAlterTableIsSafe(childrel);

            tuple = SearchSysCacheCopyAttName(childrelid, colName);
            if !HeapTupleIsValid(tuple) {
                /* shouldn't happen */
                elog!(
                    ERROR,
                    "cache lookup failed for attribute \"%s\" of relation %u",
                    colName,
                    childrelid
                );
            }
            childatt = GETSTRUCT(tuple) as Form_pg_attribute;

            if (*childatt).attinhcount <= 0 {
                /* shouldn't happen */
                elog!(
                    ERROR,
                    "relation %u has non-inherited attribute \"%s\"",
                    childrelid,
                    colName
                );
            }

            if recurse {
                /*
                 * If the child column has other definition sources, just
                 * decrement its inheritance count; if not, recurse to delete
                 * it.
                 */
                if (*childatt).attinhcount == 1 && !(*childatt).attislocal {
                    /* Time to delete this child column, too */
                    ATExecDropColumn(
                        wqueue, childrel, colName, behavior, true, true, false, lockmode, addrs,
                    );
                } else {
                    /* Child column must survive my deletion */
                    (*childatt).attinhcount -= 1;

                    CatalogTupleUpdate(attr_rel, &raw const (*tuple).t_self, tuple);

                    /* Make update visible */
                    CommandCounterIncrement();
                }
            } else {
                /*
                 * If we were told to drop ONLY in this table (no recursion),
                 * we need to mark the inheritors' attributes as locally
                 * defined rather than inherited.
                 */
                (*childatt).attinhcount -= 1;
                (*childatt).attislocal = true;

                CatalogTupleUpdate(attr_rel, &raw const (*tuple).t_self, tuple);

                /* Make update visible */
                CommandCounterIncrement();
            }

            heap_freetuple(tuple);

            table_close(childrel, NoLock);
        });
        table_close(attr_rel, RowExclusiveLock);
    }

    /* Add object to delete */
    object.classId = RelationRelationId as Oid;
    object.objectId = RelationGetRelid(rel);
    object.objectSubId = attnum as int32;
    add_exact_object_address(&raw const object, addrs);

    if !recursing {
        /* Recursion has ended, drop everything that was collected */
        performMultipleDeletions(addrs, behavior, 0);
        free_object_addresses(addrs);
    }

    object
}

/*
 * Prepare to add a primary key on a table, by adding not-null constraints
 * on all columns.
 *
 * The not-null constraints for a primary key must cover the whole inheritance
 * hierarchy (failing to ensure that leads to funny corner cases).  For the
 * normal case where we're asked to recurse, this routine checks if the
 * not-null constraints exist already, and if not queues a requirement for
 * them to be created in the AT_PASS_COL_ATTRS pass.
 *
 * For the case where we're asked not to recurse, we verify that a not-null
 * constraint exists on each column of each (direct) child table, throwing an
 * error if not.  Not throwing an error would also work, because a not-null
 * constraint would be created anyway, but it'd cause a silent scan of the
 * child table to verify absence of nulls.  We prefer to let the user know so
 * that they can add the constraint manually without having to hold
 * AccessExclusiveLock while at it.
 *
 * However, it's also important that we do not acquire locks on children if
 * the not-null constraints already exist on the parent, to avoid risking
 * deadlocks during parallel pg_restore of PKs on partitioned tables.
 */
unsafe fn ATPrepAddPrimaryKey(
    tab: *mut AlteredTableInfo,
    rel: Relation,
    cmd: *mut AlterTableCmd,
    lockmode: LOCKMODE,
) {
    pg_func!(ATPrepAddPrimaryKey);
    let pkconstr: *mut Constraint;
    let mut children: *mut List = NIL;
    let mut got_children: bool = false;

    pkconstr = castNode::<Constraint, Node>(T_Constraint, (*cmd).def);

    /* USING INDEX queues its own NOT NULL constraints during transformation */
    if (*pkconstr).contype != CONSTR_PRIMARY || !(*pkconstr).indexname.is_null() {
        return;
    }

    /* Verify that columns are not-null, or request that they be made so */
    foreach_node!(String, T_String, column, column__state, (*pkconstr).keys, {
        let newcmd: *mut AlterTableCmd;
        let nnconstr: *mut Constraint;
        let tuple: HeapTuple;

        /*
         * First check if a suitable constraint exists.  If it does, we don't
         * need to request another one.  We do need to bail out if it's not
         * valid, though.
         */
        tuple = findNotNullConstraint(RelationGetRelid(rel), strVal(column));
        if !tuple.is_null() {
            verifyNotNullPKCompatible(tuple, strVal(column));

            /* All good with this one; don't request another */
            heap_freetuple(tuple);
            continue;
        } else if !(*cmd).recurse {
            /*
             * No constraint on this column.  Asked not to recurse, we won't
             * create one here, but verify that all children have one.
             */
            if !got_children {
                children = find_inheritance_children(RelationGetRelid(rel), lockmode);
                /* only search for children on the first time through */
                got_children = true;
            }

            foreach_oid!(childrelid, childrelid__state, children, {
                let tup: HeapTuple;

                tup = findNotNullConstraint(childrelid, strVal(column));
                if tup.is_null() {
                    ereport!(
                        ERROR,
                        errmsg!(
                            "column \"%s\" of table \"%s\" is not marked NOT NULL",
                            strVal(column),
                            get_rel_name(childrelid)
                        )
                    );
                }
                /* verify it's good enough */
                verifyNotNullPKCompatible(tup, strVal(column));
            });
        }

        /* This column is not already not-null, so add it to the queue */
        nnconstr = makeNotNullConstraint(column);

        newcmd = makeNode::<AlterTableCmd>(T_AlterTableCmd);
        (*newcmd).subtype = AT_AddConstraint;
        /* note we force recurse=true here; see above */
        (*newcmd).recurse = true;
        (*newcmd).def = nnconstr as *mut Node;

        *(*tab).subcmds.as_mut_ptr().add(AT_PASS_COL_ATTRS as usize) = lappend(
            *(*tab).subcmds.as_mut_ptr().add(AT_PASS_COL_ATTRS as usize),
            newcmd.cast(),
        );
    });
}

/*
 * Verify whether the given not-null constraint is compatible with a
 * primary key.  If not, an error is thrown.
 */
unsafe fn verifyNotNullPKCompatible(tuple: HeapTuple, colname: *const c_char) {
    pg_func!(verifyNotNullPKCompatible);
    let conForm: Form_pg_constraint = GETSTRUCT(tuple) as Form_pg_constraint;

    if (*conForm).contype != CONSTRAINT_NOTNULL as c_char {
        elog!(
            ERROR,
            "constraint %u is not a not-null constraint",
            (*conForm).oid
        );
    }

    /* a NO INHERIT constraint is no good */
    if (*conForm).connoinherit {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("cannot create primary key on column \"%s\"", colname),
            /*- translator: fourth %s is a constraint characteristic such as NOT VALID */
            errdetail!(
                "The constraint \"%s\" on column \"%s\" of table \"%s\", marked %s, is incompatible with a primary key.",
                NameStr(&raw const (*conForm).conname),
                colname,
                get_rel_name((*conForm).conrelid),
                c"NO INHERIT".as_ptr()
            ),
            errhint!(
                "You might need to make the existing constraint inheritable using %s.",
                c"ALTER TABLE ... ALTER CONSTRAINT ... INHERIT".as_ptr()
            )
        );
    }

    /* an unvalidated constraint is no good */
    if !(*conForm).convalidated {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("cannot create primary key on column \"%s\"", colname),
            /*- translator: fourth %s is a constraint characteristic such as NOT VALID */
            errdetail!(
                "The constraint \"%s\" on column \"%s\" of table \"%s\", marked %s, is incompatible with a primary key.",
                NameStr(&raw const (*conForm).conname),
                colname,
                get_rel_name((*conForm).conrelid),
                c"NOT VALID".as_ptr()
            ),
            errhint!(
                "You might need to validate it using %s.",
                c"ALTER TABLE ... VALIDATE CONSTRAINT".as_ptr()
            )
        );
    }
}

/*
 * ALTER TABLE ADD INDEX
 *
 * There is no such command in the grammar, but parse_utilcmd.c converts
 * UNIQUE and PRIMARY KEY constraints into AT_AddIndex subcommands.  This lets
 * us schedule creation of the index at the appropriate time during ALTER.
 *
 * Return value is the address of the new index.
 */
#[allow(unused_variables)] /* lockmode is unused in the C too */
unsafe fn ATExecAddIndex(
    tab: *mut AlteredTableInfo,
    rel: Relation,
    stmt: *mut IndexStmt,
    is_rebuild: bool,
    lockmode: LOCKMODE,
) -> ObjectAddress {
    let check_rights: bool;
    let skip_build: bool;
    let quiet: bool;
    let address: ObjectAddress;

    Assert!(IsA(stmt, T_IndexStmt));
    Assert!(!(*stmt).concurrent);

    /* The IndexStmt has already been through transformIndexStmt */
    Assert!((*stmt).transformed);

    /* suppress schema rights check when rebuilding existing index */
    check_rights = !is_rebuild;
    /* skip index build if phase 3 will do it or we're reusing an old one */
    skip_build = (*tab).rewrite > 0 || RelFileNumberIsValid((*stmt).oldNumber);
    /* suppress notices when rebuilding existing index */
    quiet = is_rebuild;

    address = DefineIndex(
        null_mut(),
        RelationGetRelid(rel),
        stmt,
        InvalidOid, /* no predefined OID */
        InvalidOid, /* no parent index */
        InvalidOid, /* no parent constraint */
        -1,         /* total_parts unknown */
        true,       /* is_alter_table */
        check_rights,
        false, /* check_not_in_use - we did it already */
        skip_build,
        quiet,
    );

    /*
     * If TryReuseIndex() stashed a relfilenumber for us, we used it for the
     * new index instead of building from scratch.  Restore associated fields.
     * This may store InvalidSubTransactionId in both fields, in which case
     * relcache.c will assume it can rebuild the relcache entry.  Hence, do
     * this after the CCI that made catalog rows visible to any rebuild.  The
     * DROP of the old edition of this index will have scheduled the storage
     * for deletion at commit, so cancel that pending deletion.
     */
    if RelFileNumberIsValid((*stmt).oldNumber) {
        let irel: Relation = index_open(address.objectId, NoLock);

        (*irel).rd_createSubid = (*stmt).oldCreateSubid;
        (*irel).rd_firstRelfilelocatorSubid = (*stmt).oldFirstRelfilelocatorSubid;
        RelationPreserveStorage((*irel).rd_locator, true);
        index_close(irel, NoLock);
    }

    address
}

/*
 * ALTER TABLE ADD STATISTICS
 *
 * This is no such command in the grammar, but we use this internally to add
 * AT_ReAddStatistics subcommands to rebuild extended statistics after a table
 * column type change.
 */
#[allow(unused_variables)] /* tab and lockmode are unused in the C too */
unsafe fn ATExecAddStatistics(
    tab: *mut AlteredTableInfo,
    rel: Relation,
    stmt: *mut CreateStatsStmt,
    is_rebuild: bool,
    lockmode: LOCKMODE,
) -> ObjectAddress {
    let address: ObjectAddress;

    Assert!(IsA(stmt, T_CreateStatsStmt));

    /* The CreateStatsStmt has already been through transformStatsStmt */
    Assert!((*stmt).transformed);

    /* The owner must be set to the original statistics owner */
    Assert!(OidIsValid((*stmt).owner));

    address = CreateStatistics(list_make1_oid(RelationGetRelid(rel)), stmt, !is_rebuild);

    address
}

/*
 * ALTER TABLE ADD CONSTRAINT USING INDEX
 *
 * Returns the address of the new constraint.
 */
#[allow(unused_variables)] /* tab and lockmode are unused in the C too */
unsafe fn ATExecAddIndexConstraint(
    tab: *mut AlteredTableInfo,
    rel: Relation,
    stmt: *mut IndexStmt,
    lockmode: LOCKMODE,
) -> ObjectAddress {
    pg_func!(ATExecAddIndexConstraint);
    let index_oid: Oid = (*stmt).indexOid;
    let indexRel: Relation;
    let indexName: *mut c_char;
    let indexInfo: *mut IndexInfo;
    let mut constraintName: *mut c_char;
    let constraintType: c_char;
    let address: ObjectAddress;
    let flags: uint16;

    Assert!(IsA(stmt, T_IndexStmt));
    Assert!(OidIsValid(index_oid));
    Assert!((*stmt).isconstraint);

    /*
     * Doing this on partitioned tables is not a simple feature to implement,
     * so let's punt for now.
     */
    if (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "ALTER TABLE / ADD CONSTRAINT USING INDEX is not supported on partitioned tables"
            )
        );
    }

    indexRel = index_open(index_oid, AccessShareLock);

    indexName = pstrdup(RelationGetRelationName(indexRel));

    indexInfo = BuildIndexInfo(indexRel);

    /* this should have been checked at parse time */
    if !(*indexInfo).ii_Unique {
        elog!(ERROR, "index \"%s\" is not unique", indexName);
    }

    /*
     * Determine name to assign to constraint.  We require a constraint to
     * have the same name as the underlying index; therefore, use the index's
     * existing name as the default constraint name, and if the user
     * explicitly gives some other name for the constraint, rename the index
     * to match.
     */
    constraintName = (*stmt).idxname;
    if constraintName.is_null() {
        constraintName = indexName;
    } else if strcmp(constraintName, indexName) != 0 {
        ereport!(
            NOTICE,
            errmsg!(
                "ALTER TABLE / ADD CONSTRAINT USING INDEX will rename index \"%s\" to \"%s\"",
                indexName,
                constraintName
            )
        );
        RenameRelationInternal(index_oid, constraintName, false, true);
    }

    /* Extra checks needed if making primary key */
    if (*stmt).primary {
        index_check_primary_key(rel, indexInfo, true, stmt);
    }

    /* Note we currently don't support EXCLUSION constraints here */
    if (*stmt).primary {
        constraintType = CONSTRAINT_PRIMARY as c_char;
    } else {
        constraintType = CONSTRAINT_UNIQUE as c_char;
    }

    /* Create the catalog entries for the constraint */
    flags = (INDEX_CONSTR_CREATE_UPDATE_INDEX
        | INDEX_CONSTR_CREATE_REMOVE_OLD_DEPS
        | (if (*stmt).initdeferred {
            INDEX_CONSTR_CREATE_INIT_DEFERRED
        } else {
            0
        })
        | (if (*stmt).deferrable {
            INDEX_CONSTR_CREATE_DEFERRABLE
        } else {
            0
        })
        | (if (*stmt).primary {
            INDEX_CONSTR_CREATE_MARK_AS_PRIMARY
        } else {
            0
        })) as uint16;

    address = index_constraint_create(
        rel,
        index_oid,
        InvalidOid,
        indexInfo,
        constraintName,
        constraintType,
        flags,
        allowSystemTableMods,
        false, /* is_internal */
    );

    index_close(indexRel, NoLock);

    address
}

/*
 * ALTER TABLE ADD CONSTRAINT
 *
 * Return value is the address of the new constraint; if no constraint was
 * added, InvalidObjectAddress is returned.
 */
unsafe fn ATExecAddConstraint(
    wqueue: *mut *mut List,
    tab: *mut AlteredTableInfo,
    rel: Relation,
    newConstraint: *mut Constraint,
    recurse: bool,
    is_readd: bool,
    lockmode: LOCKMODE,
) -> ObjectAddress {
    pg_func!(ATExecAddConstraint);
    #[allow(unused_assignments)] /* the C's initializer, never read */
    let mut address: ObjectAddress = InvalidObjectAddress;

    Assert!(IsA(newConstraint, T_Constraint));

    /*
     * Currently, we only expect to see CONSTR_CHECK, CONSTR_NOTNULL and
     * CONSTR_FOREIGN nodes arriving here (see the preprocessing done in
     * parse_utilcmd.c).
     */
    match (*newConstraint).contype {
        CONSTR_CHECK | CONSTR_NOTNULL => {
            address = ATAddCheckNNConstraint(
                wqueue,
                tab,
                rel,
                newConstraint,
                recurse,
                false,
                is_readd,
                lockmode,
            );
        }

        CONSTR_FOREIGN => {
            /*
             * Assign or validate constraint name
             */
            if !(*newConstraint).conname.is_null() {
                if ConstraintNameIsUsed(
                    CONSTRAINT_RELATION,
                    RelationGetRelid(rel),
                    (*newConstraint).conname,
                ) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DUPLICATE_OBJECT),
                        errmsg!(
                            "constraint \"%s\" for relation \"%s\" already exists",
                            (*newConstraint).conname,
                            RelationGetRelationName(rel)
                        )
                    );
                }
            } else {
                (*newConstraint).conname = ChooseConstraintName(
                    RelationGetRelationName(rel),
                    ChooseForeignKeyConstraintNameAddition((*newConstraint).fk_attrs),
                    c"fkey".as_ptr(),
                    RelationGetNamespace(rel),
                    NIL,
                );
            }

            address = ATAddForeignKeyConstraint(
                wqueue,
                tab,
                rel,
                newConstraint,
                recurse,
                false,
                lockmode,
            );
        }

        _ => {
            elog!(
                ERROR,
                "unrecognized constraint type: %d",
                (*newConstraint).contype as c_int
            );
        }
    }

    address
}

/*
 * Generate the column-name portion of the constraint name for a new foreign
 * key given the list of column names that reference the referenced
 * table.  This will be passed to ChooseConstraintName along with the parent
 * table name and the "fkey" suffix.
 *
 * We know that less than NAMEDATALEN characters will actually be used, so we
 * can truncate the result once we've generated that many.
 *
 * XXX see also ChooseExtendedStatisticNameAddition and
 * ChooseIndexNameAddition.
 */
unsafe fn ChooseForeignKeyConstraintNameAddition(colnames: *mut List) -> *mut c_char {
    /* uninitialized in the C */
    let mut buf: [c_char; (NAMEDATALEN * 2) as usize] = [0; (NAMEDATALEN * 2) as usize];
    let mut buflen: c_int = 0;
    let mut lc: *mut ListCell;

    *buf.as_mut_ptr() = b'\0' as c_char;
    foreach!(lc, colnames, {
        let name: *const c_char = strVal(*lfirst(lc));

        if buflen > 0 {
            /* insert _ between names */
            *buf.as_mut_ptr().add(buflen as usize) = b'_' as c_char;
            buflen += 1;
        }

        /*
         * At this point we have buflen <= NAMEDATALEN.  name should be less
         * than NAMEDATALEN already, but use strlcpy for paranoia.
         */
        strlcpy(
            buf.as_mut_ptr().add(buflen as usize),
            name,
            NAMEDATALEN as _,
        );
        buflen = (buflen as usize + strlen(buf.as_ptr().add(buflen as usize))) as c_int;
        if buflen >= NAMEDATALEN {
            break;
        }
    });
    pstrdup(buf.as_ptr())
}

/*
 * Add a check or not-null constraint to a single table and its children.
 * Returns the address of the constraint added to the parent relation,
 * if one gets added, or InvalidObjectAddress otherwise.
 *
 * Subroutine for ATExecAddConstraint.
 *
 * We must recurse to child tables during execution, rather than using
 * ALTER TABLE's normal prep-time recursion.  The reason is that all the
 * constraints *must* be given the same name, else they won't be seen as
 * related later.  If the user didn't explicitly specify a name, then
 * AddRelationNewConstraints would normally assign different names to the
 * child constraints.  To fix that, we must capture the name assigned at
 * the parent table and pass that down.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn ATAddCheckNNConstraint(
    wqueue: *mut *mut List,
    tab: *mut AlteredTableInfo,
    rel: Relation,
    constr: *mut Constraint,
    recurse: bool,
    recursing: bool,
    is_readd: bool,
    lockmode: LOCKMODE,
) -> ObjectAddress {
    pg_func!(ATAddCheckNNConstraint);
    let newcons: *mut List;
    let mut lcon: *mut ListCell;
    let children: *mut List;
    let mut child: *mut ListCell;
    let mut address: ObjectAddress = InvalidObjectAddress;

    /* Guard against stack overflow due to overly deep inheritance tree. */
    check_stack_depth();

    /* At top level, permission check was done in ATPrepCmd, else do it */
    if recursing {
        ATSimplePermissions(
            AT_AddConstraint,
            rel,
            ATT_TABLE | ATT_PARTITIONED_TABLE | ATT_FOREIGN_TABLE,
        );
    }

    /*
     * Call AddRelationNewConstraints to do the work, making sure it works on
     * a copy of the Constraint so transformExpr can't modify the original. It
     * returns a list of cooked constraints.
     *
     * If the constraint ends up getting merged with a pre-existing one, it's
     * omitted from the returned list, which is what we want: we do not need
     * to do any validation work.  That can only happen at child tables,
     * though, since we disallow merging at the top level.
     */
    newcons = AddRelationNewConstraints(
        rel,
        NIL,
        list_make1(copyObject(constr)),
        recursing || is_readd, /* allow_merge */
        !recursing,            /* is_local */
        is_readd,              /* is_internal */
        null(),                /* queryString not available
                                * here */
    );

    /* we don't expect more than one constraint here */
    Assert!(list_length(newcons) <= 1);

    /* Add each to-be-validated constraint to Phase 3's queue */
    foreach!(lcon, newcons, {
        let ccon: *mut CookedConstraint = (*lfirst(lcon)).cast::<CookedConstraint>();

        if !(*ccon).skip_validation && (*ccon).contype != CONSTR_NOTNULL {
            let newcon: *mut NewConstraint;

            newcon = palloc0_object::<NewConstraint>();
            (*newcon).name = (*ccon).name;
            (*newcon).contype = (*ccon).contype;
            (*newcon).qual = (*ccon).expr;

            (*tab).constraints = lappend((*tab).constraints, newcon.cast());
        }

        /* Save the actually assigned name if it was defaulted */
        if (*constr).conname.is_null() {
            (*constr).conname = (*ccon).name;
        }

        /*
         * If adding a valid not-null constraint, set the pg_attribute flag
         * and tell phase 3 to verify existing rows, if needed.  For an
         * invalid constraint, just set attnotnull, without queueing
         * verification.
         */
        if (*constr).contype == CONSTR_NOTNULL {
            set_attnotnull(wqueue, rel, (*ccon).attnum, !(*constr).skip_validation);
        }

        ObjectAddressSet(
            &raw mut address,
            ConstraintRelationId as Oid,
            (*ccon).conoid,
        );
    });

    /* At this point we must have a locked-down name to use */
    Assert!(newcons == NIL || !(*constr).conname.is_null());

    /* Advance command counter in case same table is visited multiple times */
    CommandCounterIncrement();

    /*
     * If the constraint got merged with an existing constraint, we're done.
     * We mustn't recurse to child tables in this case, because they've
     * already got the constraint, and visiting them again would lead to an
     * incorrect value for coninhcount.
     */
    if newcons == NIL {
        return address;
    }

    /*
     * If adding a NO INHERIT constraint, no need to find our children.
     */
    if (*constr).is_no_inherit {
        return address;
    }

    /*
     * Propagate to children as appropriate.  Unlike most other ALTER
     * routines, we have to do this one level of recursion at a time; we can't
     * use find_all_inheritors to do it in one pass.
     */
    children = find_inheritance_children(RelationGetRelid(rel), lockmode);

    /*
     * Check if ONLY was specified with ALTER TABLE.  If so, allow the
     * constraint creation only if there are no children currently. Error out
     * otherwise.
     */
    if !recurse && children != NIL {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TABLE_DEFINITION),
            errmsg!("constraint must be added to child tables too")
        );
    }

    /*
     * Recurse to create the constraint on each child.
     */
    foreach!(child, children, {
        let childrelid: Oid = lfirst_oid(child);
        let childrel: Relation;
        let childtab: *mut AlteredTableInfo;

        /* find_inheritance_children already got lock */
        childrel = table_open(childrelid, NoLock);
        CheckAlterTableIsSafe(childrel);

        /* Find or create work queue entry for this table */
        childtab = ATGetQueueEntry(wqueue, childrel);

        /* Recurse to this child */
        ATAddCheckNNConstraint(
            wqueue, childtab, childrel, constr, recurse, true, is_readd, lockmode,
        );

        table_close(childrel, NoLock);
    });

    address
}

/*
 * Add a foreign-key constraint to a single table; return the new constraint's
 * address.
 *
 * Subroutine for ATExecAddConstraint.  Must already hold exclusive
 * lock on the rel, and have done appropriate validity checks for it.
 * We do permissions checks here, however.
 *
 * When the referenced or referencing tables (or both) are partitioned,
 * multiple pg_constraint rows are required -- one for each partitioned table
 * and each partition on each side (fortunately, not one for every combination
 * thereof).  We also need action triggers on each leaf partition on the
 * referenced side, and check triggers on each leaf partition on the
 * referencing side.
 */
#[allow(unused_variables)] /* recursing is unused in the C too */
unsafe fn ATAddForeignKeyConstraint(
    wqueue: *mut *mut List,
    tab: *mut AlteredTableInfo,
    rel: Relation,
    fkconstraint: *mut Constraint,
    recurse: bool,
    recursing: bool,
    lockmode: LOCKMODE,
) -> ObjectAddress {
    pg_func!(ATAddForeignKeyConstraint);
    let pkrel: Relation;
    let mut pkattnum: [int16; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
    let mut fkattnum: [int16; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
    let mut pktypoid: [Oid; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
    let mut fktypoid: [Oid; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
    let mut pkcolloid: [Oid; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
    let mut fkcolloid: [Oid; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
    let mut opclasses: [Oid; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
    let mut pfeqoperators: [Oid; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
    let mut ppeqoperators: [Oid; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
    let mut ffeqoperators: [Oid; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
    let mut fkdelsetcols: [int16; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
    let with_period: bool;
    /* uninitialized in the C; set by transformFkeyGetPrimaryKey or transformFkeyCheckAttrs */
    let mut pk_has_without_overlaps: bool = false;
    let mut i: c_int;
    let numfks: c_int;
    let numpks: c_int;
    let mut numfkdelsetcols: c_int;
    /* uninitialized in the C; set by transformFkeyGetPrimaryKey or transformFkeyCheckAttrs */
    let mut indexOid: Oid = InvalidOid;
    let mut old_check_ok: bool;
    let address: ObjectAddress;
    let mut old_pfeqop_item: *mut ListCell = list_head((*fkconstraint).old_conpfeqop);

    /*
     * Grab ShareRowExclusiveLock on the pk table, so that someone doesn't
     * delete rows out from under us.
     */
    if OidIsValid((*fkconstraint).old_pktable_oid) {
        pkrel = table_open((*fkconstraint).old_pktable_oid, ShareRowExclusiveLock);
    } else {
        pkrel = table_openrv((*fkconstraint).pktable, ShareRowExclusiveLock);
    }

    /*
     * Validity checks (permission checks wait till we have the column
     * numbers)
     */
    if !recurse && (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "cannot use ONLY for foreign key on partitioned table \"%s\" referencing relation \"%s\"",
                RelationGetRelationName(rel),
                RelationGetRelationName(pkrel)
            )
        );
    }

    if (*(*pkrel).rd_rel).relkind != RELKIND_RELATION as c_char
        && (*(*pkrel).rd_rel).relkind != RELKIND_PARTITIONED_TABLE as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "referenced relation \"%s\" is not a table",
                RelationGetRelationName(pkrel)
            )
        );
    }

    if !allowSystemTableMods && IsSystemRelation(pkrel) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!(
                "permission denied: \"%s\" is a system catalog",
                RelationGetRelationName(pkrel)
            )
        );
    }

    /*
     * References from permanent or unlogged tables to temp tables, and from
     * permanent tables to unlogged tables, are disallowed because the
     * referenced data can vanish out from under us.  References from temp
     * tables to any other table type are also disallowed, because other
     * backends might need to run the RI triggers on the perm table, but they
     * can't reliably see tuples in the local buffers of other backends.
     */
    match (*(*rel).rd_rel).relpersistence as u8 {
        RELPERSISTENCE_PERMANENT => {
            if !RelationIsPermanent(pkrel) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                    errmsg!("constraints on permanent tables may reference only permanent tables")
                );
            }
        }
        RELPERSISTENCE_UNLOGGED => {
            if !RelationIsPermanent(pkrel)
                && (*(*pkrel).rd_rel).relpersistence != RELPERSISTENCE_UNLOGGED as c_char
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                    errmsg!(
                        "constraints on unlogged tables may reference only permanent or unlogged tables"
                    )
                );
            }
        }
        RELPERSISTENCE_TEMP => {
            if (*(*pkrel).rd_rel).relpersistence != RELPERSISTENCE_TEMP as c_char {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                    errmsg!("constraints on temporary tables may reference only temporary tables")
                );
            }
            if !(*pkrel).rd_islocaltemp || !(*rel).rd_islocaltemp {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                    errmsg!(
                        "constraints on temporary tables must involve temporary tables of this session"
                    )
                );
            }
        }
        /* the C's switch has no default */
        _ => {}
    }

    /*
     * Look up the referencing attributes to make sure they exist, and record
     * their attnums and type and collation OIDs.
     */
    numfks = transformColumnNameList(
        RelationGetRelid(rel),
        (*fkconstraint).fk_attrs,
        fkattnum.as_mut_ptr(),
        fktypoid.as_mut_ptr(),
        fkcolloid.as_mut_ptr(),
    );
    with_period = (*fkconstraint).fk_with_period || (*fkconstraint).pk_with_period;
    if with_period && !(*fkconstraint).fk_with_period {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_FOREIGN_KEY),
            errmsg!(
                "foreign key uses PERIOD on the referenced table but not the referencing table"
            )
        );
    }

    numfkdelsetcols = transformColumnNameList(
        RelationGetRelid(rel),
        (*fkconstraint).fk_del_set_cols,
        fkdelsetcols.as_mut_ptr(),
        null_mut(),
        null_mut(),
    );
    numfkdelsetcols = validateFkOnDeleteSetColumns(
        numfks,
        fkattnum.as_ptr(),
        numfkdelsetcols,
        fkdelsetcols.as_mut_ptr(),
        (*fkconstraint).fk_del_set_cols,
    );

    /*
     * If the attribute list for the referenced table was omitted, lookup the
     * definition of the primary key and use it.  Otherwise, validate the
     * supplied attribute list.  In either case, discover the index OID and
     * index opclasses, and the attnums and type and collation OIDs of the
     * attributes.
     */
    if (*fkconstraint).pk_attrs == NIL {
        numpks = transformFkeyGetPrimaryKey(
            pkrel,
            &raw mut indexOid,
            &raw mut (*fkconstraint).pk_attrs,
            pkattnum.as_mut_ptr(),
            pktypoid.as_mut_ptr(),
            pkcolloid.as_mut_ptr(),
            opclasses.as_mut_ptr(),
            &raw mut pk_has_without_overlaps,
        );

        /* If the primary key uses WITHOUT OVERLAPS, the fk must use PERIOD */
        if pk_has_without_overlaps && !(*fkconstraint).fk_with_period {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FOREIGN_KEY),
                errmsg!(
                    "foreign key uses PERIOD on the referenced table but not the referencing table"
                )
            );
        }
    } else {
        numpks = transformColumnNameList(
            RelationGetRelid(pkrel),
            (*fkconstraint).pk_attrs,
            pkattnum.as_mut_ptr(),
            pktypoid.as_mut_ptr(),
            pkcolloid.as_mut_ptr(),
        );

        /* Since we got pk_attrs, one should be a period. */
        if with_period && !(*fkconstraint).pk_with_period {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FOREIGN_KEY),
                errmsg!(
                    "foreign key uses PERIOD on the referencing table but not the referenced table"
                )
            );
        }

        /* Look for an index matching the column list */
        indexOid = transformFkeyCheckAttrs(
            pkrel,
            numpks,
            pkattnum.as_mut_ptr(),
            with_period,
            opclasses.as_mut_ptr(),
            &raw mut pk_has_without_overlaps,
        );
    }

    /*
     * If the referenced primary key has WITHOUT OVERLAPS, the foreign key
     * must use PERIOD.
     */
    if pk_has_without_overlaps && !with_period {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_FOREIGN_KEY),
            errmsg!(
                "foreign key must use PERIOD when referencing a primary key using WITHOUT OVERLAPS"
            )
        );
    }

    /*
     * Now we can check permissions.
     */
    checkFkeyPermissions(pkrel, pkattnum.as_mut_ptr(), numpks);

    /*
     * Check some things for generated columns.
     */
    i = 0;
    while i < numfks {
        /* fkattnum[i] - 1: an int16 widened to int */
        let attgenerated: c_char = (*TupleDescAttr(
            RelationGetDescr(rel),
            *fkattnum.as_ptr().add(i as usize) as c_int - 1,
        ))
        .attgenerated;

        if attgenerated != 0 {
            /*
             * Check restrictions on UPDATE/DELETE actions, per SQL standard
             */
            if (*fkconstraint).fk_upd_action == FKCONSTR_ACTION_SETNULL as c_char
                || (*fkconstraint).fk_upd_action == FKCONSTR_ACTION_SETDEFAULT as c_char
                || (*fkconstraint).fk_upd_action == FKCONSTR_ACTION_CASCADE as c_char
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!(
                        "invalid %s action for foreign key constraint containing generated column",
                        c"ON UPDATE".as_ptr()
                    )
                );
            }
            if (*fkconstraint).fk_del_action == FKCONSTR_ACTION_SETNULL as c_char
                || (*fkconstraint).fk_del_action == FKCONSTR_ACTION_SETDEFAULT as c_char
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!(
                        "invalid %s action for foreign key constraint containing generated column",
                        c"ON DELETE".as_ptr()
                    )
                );
            }
        }

        /*
         * FKs on virtual columns are not supported.  This would require
         * various additional support in ri_triggers.c, including special
         * handling in ri_NullCheck(), ri_KeysEqual(),
         * RI_FKey_fk_upd_check_required() (since all virtual columns appear
         * as NULL there).  Also not really practical as long as you can't
         * index virtual columns.
         */
        if attgenerated == ATTRIBUTE_GENERATED_VIRTUAL as c_char {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("foreign key constraints on virtual generated columns are not supported")
            );
        }
        i += 1;
    }

    /*
     * Some actions are currently unsupported for foreign keys using PERIOD.
     */
    if (*fkconstraint).fk_with_period {
        if (*fkconstraint).fk_upd_action == FKCONSTR_ACTION_RESTRICT as c_char
            || (*fkconstraint).fk_upd_action == FKCONSTR_ACTION_CASCADE as c_char
            || (*fkconstraint).fk_upd_action == FKCONSTR_ACTION_SETNULL as c_char
            || (*fkconstraint).fk_upd_action == FKCONSTR_ACTION_SETDEFAULT as c_char
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "unsupported %s action for foreign key constraint using PERIOD",
                    c"ON UPDATE".as_ptr()
                )
            );
        }

        if (*fkconstraint).fk_del_action == FKCONSTR_ACTION_RESTRICT as c_char
            || (*fkconstraint).fk_del_action == FKCONSTR_ACTION_CASCADE as c_char
            || (*fkconstraint).fk_del_action == FKCONSTR_ACTION_SETNULL as c_char
            || (*fkconstraint).fk_del_action == FKCONSTR_ACTION_SETDEFAULT as c_char
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "unsupported %s action for foreign key constraint using PERIOD",
                    c"ON DELETE".as_ptr()
                )
            );
        }
    }

    /*
     * Look up the equality operators to use in the constraint.
     *
     * Note that we have to be careful about the difference between the actual
     * PK column type and the opclass' declared input type, which might be
     * only binary-compatible with it.  The declared opcintype is the right
     * thing to probe pg_amop with.
     */
    if numfks != numpks {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_FOREIGN_KEY),
            errmsg!("number of referencing and referenced columns for foreign key disagree")
        );
    }

    /*
     * On the strength of a previous constraint, we might avoid scanning
     * tables to validate this one.  See below.
     */
    old_check_ok = (*fkconstraint).old_conpfeqop != NIL;
    Assert!(!old_check_ok || numfks == list_length((*fkconstraint).old_conpfeqop));

    i = 0;
    while i < numpks {
        let pktype: Oid = *pktypoid.as_ptr().add(i as usize);
        let fktype: Oid = *fktypoid.as_ptr().add(i as usize);
        let fktyped: Oid;
        let pkcoll: Oid = *pkcolloid.as_ptr().add(i as usize);
        let fkcoll: Oid = *fkcolloid.as_ptr().add(i as usize);
        let cla_ht: HeapTuple;
        let cla_tup: Form_pg_opclass;
        let amid: Oid;
        let opfamily: Oid;
        let opcintype: Oid;
        let for_overlaps: bool;
        let cmptype: CompareType;
        let mut pfeqop: Oid;
        let ppeqop: Oid;
        let mut ffeqop: Oid;
        let eqstrategy: int16;
        let mut pfeqop_right: Oid;

        /* We need several fields out of the pg_opclass entry */
        cla_ht = SearchSysCache1(
            CLAOID as c_int,
            ObjectIdGetDatum(*opclasses.as_ptr().add(i as usize)),
        );
        if !HeapTupleIsValid(cla_ht) {
            elog!(
                ERROR,
                "cache lookup failed for opclass %u",
                *opclasses.as_ptr().add(i as usize)
            );
        }
        cla_tup = GETSTRUCT(cla_ht) as Form_pg_opclass;
        amid = (*cla_tup).opcmethod;
        opfamily = (*cla_tup).opcfamily;
        opcintype = (*cla_tup).opcintype;
        ReleaseSysCache(cla_ht);

        /*
         * Get strategy number from index AM.
         *
         * For a normal foreign-key constraint, this should not fail, since we
         * already checked that the index is unique and should therefore have
         * appropriate equal operators.  For a period foreign key, this could
         * fail if we selected a non-matching exclusion constraint earlier.
         * (XXX Maybe we should do these lookups earlier so we don't end up
         * doing that.)
         */
        for_overlaps = with_period && i == numpks - 1;
        cmptype = if for_overlaps {
            COMPARE_OVERLAP
        } else {
            COMPARE_EQ
        };
        /* the StrategyNumber (uint16) is converted to int16 */
        eqstrategy = IndexAmTranslateCompareType(cmptype, amid, opfamily, true) as int16;
        if eqstrategy as c_int == InvalidStrategy as c_int {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                if for_overlaps {
                    errmsg!("could not identify an overlaps operator for foreign key")
                } else {
                    errmsg!("could not identify an equality operator for foreign key")
                },
                errdetail!(
                    "Could not translate compare type %d for operator family \"%s\" of access method \"%s\".",
                    cmptype as c_int,
                    get_opfamily_name(opfamily, false),
                    get_am_name(amid)
                )
            );
        }

        /*
         * There had better be a primary equality operator for the index.
         * We'll use it for PK = PK comparisons.
         */
        ppeqop = get_opfamily_member(opfamily, opcintype, opcintype, eqstrategy);

        if !OidIsValid(ppeqop) {
            elog!(
                ERROR,
                "missing operator %d(%u,%u) in opfamily %u",
                eqstrategy as c_int,
                opcintype,
                opcintype,
                opfamily
            );
        }

        /*
         * Are there equality operators that take exactly the FK type? Assume
         * we should look through any domain here.
         */
        fktyped = getBaseType(fktype);

        pfeqop = get_opfamily_member(opfamily, opcintype, fktyped, eqstrategy);
        if OidIsValid(pfeqop) {
            pfeqop_right = fktyped;
            ffeqop = get_opfamily_member(opfamily, fktyped, fktyped, eqstrategy);
        } else {
            /* keep compiler quiet */
            pfeqop_right = InvalidOid;
            ffeqop = InvalidOid;
        }

        if !(OidIsValid(pfeqop) && OidIsValid(ffeqop)) {
            /*
             * Otherwise, look for an implicit cast from the FK type to the
             * opcintype, and if found, use the primary equality operator.
             * This is a bit tricky because opcintype might be a polymorphic
             * type such as ANYARRAY or ANYENUM; so what we have to test is
             * whether the two actual column types can be concurrently cast to
             * that type.  (Otherwise, we'd fail to reject combinations such
             * as int[] and point[].)
             */
            /* uninitialized in the C */
            let mut input_typeids: [Oid; 2] = [InvalidOid; 2];
            /* uninitialized in the C */
            let mut target_typeids: [Oid; 2] = [InvalidOid; 2];

            input_typeids[0] = pktype;
            input_typeids[1] = fktype;
            target_typeids[0] = opcintype;
            target_typeids[1] = opcintype;
            if can_coerce_type(
                2,
                input_typeids.as_ptr(),
                target_typeids.as_ptr(),
                COERCION_IMPLICIT,
            ) {
                ffeqop = ppeqop;
                pfeqop = ffeqop;
                pfeqop_right = opcintype;
            }
        }

        if !(OidIsValid(pfeqop) && OidIsValid(ffeqop)) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "foreign key constraint \"%s\" cannot be implemented",
                    (*fkconstraint).conname
                ),
                errdetail!(
                    "Key columns \"%s\" of the referencing table and \"%s\" of the referenced table are of incompatible types: %s and %s.",
                    strVal(list_nth((*fkconstraint).fk_attrs, i)),
                    strVal(list_nth((*fkconstraint).pk_attrs, i)),
                    format_type_be(fktype),
                    format_type_be(pktype)
                )
            );
        }

        /*
         * This shouldn't be possible, but better check to make sure we have a
         * consistent state for the check below.
         */
        if (OidIsValid(pkcoll) && !OidIsValid(fkcoll))
            || (!OidIsValid(pkcoll) && OidIsValid(fkcoll))
        {
            elog!(ERROR, "key columns are not both collatable");
        }

        if OidIsValid(pkcoll) && OidIsValid(fkcoll) {
            let pkcolldet: bool;
            let fkcolldet: bool;

            pkcolldet = get_collation_isdeterministic(pkcoll);
            fkcolldet = get_collation_isdeterministic(fkcoll);

            /*
             * SQL requires that both collations are the same.  This is
             * because we need a consistent notion of equality on both
             * columns.  We relax this by allowing different collations if
             * they are both deterministic.  (This is also for backward
             * compatibility, because PostgreSQL has always allowed this.)
             */
            if (!pkcolldet || !fkcolldet) && pkcoll != fkcoll {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_COLLATION_MISMATCH),
                    errmsg!(
                        "foreign key constraint \"%s\" cannot be implemented",
                        (*fkconstraint).conname
                    ),
                    errdetail!(
                        "Key columns \"%s\" of the referencing table and \"%s\" of the referenced table have incompatible collations: \"%s\" and \"%s\".  If either collation is nondeterministic, then both collations have to be the same.",
                        strVal(list_nth((*fkconstraint).fk_attrs, i)),
                        strVal(list_nth((*fkconstraint).pk_attrs, i)),
                        get_collation_name(fkcoll),
                        get_collation_name(pkcoll)
                    )
                );
            }
        }

        if old_check_ok {
            /*
             * When a pfeqop changes, revalidate the constraint.  We could
             * permit intra-opfamily changes, but that adds subtle complexity
             * without any concrete benefit for core types.  We need not
             * assess ppeqop or ffeqop, which RI_Initial_Check() does not use.
             */
            old_check_ok = pfeqop == lfirst_oid(old_pfeqop_item);
            old_pfeqop_item = lnext((*fkconstraint).old_conpfeqop, old_pfeqop_item);
        }
        if old_check_ok {
            let old_fktype: Oid;
            let new_fktype: Oid;
            let old_pathtype: CoercionPathType;
            let new_pathtype: CoercionPathType;
            /* uninitialized in the C; set by findFkeyCast */
            let mut old_castfunc: Oid = InvalidOid;
            /* uninitialized in the C; set by findFkeyCast */
            let mut new_castfunc: Oid = InvalidOid;
            let old_fkcoll: Oid;
            let new_fkcoll: Oid;
            /* fkattnum[i] - 1: an int16 widened to int */
            let attr: Form_pg_attribute = TupleDescAttr(
                (*tab).oldDesc,
                *fkattnum.as_ptr().add(i as usize) as c_int - 1,
            );

            /*
             * Identify coercion pathways from each of the old and new FK-side
             * column types to the right (foreign) operand type of the pfeqop.
             * We may assume that pg_constraint.conkey is not changing.
             */
            old_fktype = (*attr).atttypid;
            new_fktype = fktype;
            old_pathtype = findFkeyCast(pfeqop_right, old_fktype, &raw mut old_castfunc);
            new_pathtype = findFkeyCast(pfeqop_right, new_fktype, &raw mut new_castfunc);

            old_fkcoll = (*attr).attcollation;
            new_fkcoll = fkcoll;

            /*
             * Upon a change to the cast from the FK column to its pfeqop
             * operand, revalidate the constraint.  For this evaluation, a
             * binary coercion cast is equivalent to no cast at all.  While
             * type implementors should design implicit casts with an eye
             * toward consistency of operations like equality, we cannot
             * assume here that they have done so.
             *
             * A function with a polymorphic argument could change behavior
             * arbitrarily in response to get_fn_expr_argtype().  Therefore,
             * when the cast destination is polymorphic, we only avoid
             * revalidation if the input type has not changed at all.  Given
             * just the core data types and operator classes, this requirement
             * prevents no would-be optimizations.
             *
             * If the cast converts from a base type to a domain thereon, then
             * that domain type must be the opcintype of the unique index.
             * Necessarily, the primary key column must then be of the domain
             * type.  Since the constraint was previously valid, all values on
             * the foreign side necessarily exist on the primary side and in
             * turn conform to the domain.  Consequently, we need not treat
             * domains specially here.
             *
             * If the collation changes, revalidation is required, unless both
             * collations are deterministic, because those share the same
             * notion of equality (because texteq reduces to bitwise
             * equality).
             *
             * We need not directly consider the PK type.  It's necessarily
             * binary coercible to the opcintype of the unique index column,
             * and ri_triggers.c will only deal with PK datums in terms of
             * that opcintype.  Changing the opcintype also changes pfeqop.
             */
            old_check_ok = new_pathtype == old_pathtype
                && new_castfunc == old_castfunc
                && (!IsPolymorphicType(pfeqop_right) || new_fktype == old_fktype)
                && (new_fkcoll == old_fkcoll
                    || (get_collation_isdeterministic(old_fkcoll)
                        && get_collation_isdeterministic(new_fkcoll)));
        }

        *pfeqoperators.as_mut_ptr().add(i as usize) = pfeqop;
        *ppeqoperators.as_mut_ptr().add(i as usize) = ppeqop;
        *ffeqoperators.as_mut_ptr().add(i as usize) = ffeqop;
        i += 1;
    }

    /*
     * For FKs with PERIOD we need additional operators to check whether the
     * referencing row's range is contained by the aggregated ranges of the
     * referenced row(s). For rangetypes and multirangetypes this is
     * fk.periodatt <@ range_agg(pk.periodatt). Those are the only types we
     * support for now. FKs will look these up at "runtime", but we should
     * make sure the lookup works here, even if we don't use the values.
     */
    if with_period {
        /* uninitialized in the C; set by FindFKPeriodOpers */
        let mut periodoperoid: Oid = InvalidOid;
        /* uninitialized in the C; set by FindFKPeriodOpers */
        let mut aggedperiodoperoid: Oid = InvalidOid;
        /* uninitialized in the C; set by FindFKPeriodOpers */
        let mut intersectoperoid: Oid = InvalidOid;

        /* numpks - 1: numpks equals numfks, at least 1 here (with_period) */
        FindFKPeriodOpers(
            *opclasses.as_ptr().add((numpks - 1) as usize),
            &raw mut periodoperoid,
            &raw mut aggedperiodoperoid,
            &raw mut intersectoperoid,
        );
    }

    /* First, create the constraint catalog entry itself. */
    address = addFkConstraint(
        addFkBothSides,
        (*fkconstraint).conname,
        fkconstraint,
        rel,
        pkrel,
        indexOid,
        InvalidOid, /* no parent constraint */
        numfks,
        pkattnum.as_mut_ptr(),
        fkattnum.as_mut_ptr(),
        pfeqoperators.as_mut_ptr(),
        ppeqoperators.as_mut_ptr(),
        ffeqoperators.as_mut_ptr(),
        numfkdelsetcols,
        fkdelsetcols.as_mut_ptr(),
        false,
        with_period,
    );

    /* Next process the action triggers at the referenced side and recurse */
    addFkRecurseReferenced(
        fkconstraint,
        rel,
        pkrel,
        indexOid,
        address.objectId,
        numfks,
        pkattnum.as_mut_ptr(),
        fkattnum.as_mut_ptr(),
        pfeqoperators.as_mut_ptr(),
        ppeqoperators.as_mut_ptr(),
        ffeqoperators.as_mut_ptr(),
        numfkdelsetcols,
        fkdelsetcols.as_mut_ptr(),
        old_check_ok,
        InvalidOid,
        InvalidOid,
        with_period,
    );

    /* Lastly create the check triggers at the referencing side and recurse */
    addFkRecurseReferencing(
        wqueue,
        fkconstraint,
        rel,
        pkrel,
        indexOid,
        address.objectId,
        numfks,
        pkattnum.as_mut_ptr(),
        fkattnum.as_mut_ptr(),
        pfeqoperators.as_mut_ptr(),
        ppeqoperators.as_mut_ptr(),
        ffeqoperators.as_mut_ptr(),
        numfkdelsetcols,
        fkdelsetcols.as_mut_ptr(),
        old_check_ok,
        lockmode,
        InvalidOid,
        InvalidOid,
        with_period,
    );

    /*
     * Done.  Close pk table, but keep lock until we've committed.
     */
    table_close(pkrel, NoLock);

    address
}

/*
 * validateFkOnDeleteSetColumns
 *		Verifies that columns used in ON DELETE SET NULL/DEFAULT (...)
 *		column lists are valid.
 *
 * If there are duplicates in the fksetcolsattnums[] array, this silently
 * removes the dups.  The new count of numfksetcols is returned.
 */
unsafe fn validateFkOnDeleteSetColumns(
    numfks: c_int,
    fkattnums: *const int16,
    numfksetcols: c_int,
    fksetcolsattnums: *mut int16,
    fksetcols: *mut List,
) -> c_int {
    pg_func!(validateFkOnDeleteSetColumns);
    let mut numcolsout: c_int = 0;

    let mut i: c_int = 0;
    while i < numfksetcols {
        let setcol_attnum: int16 = *fksetcolsattnums.add(i as usize);
        let mut seen: bool = false;

        /* Make sure it's in fkattnums[] */
        let mut j: c_int = 0;
        while j < numfks {
            if *fkattnums.add(j as usize) == setcol_attnum {
                seen = true;
                break;
            }
            j += 1;
        }

        if !seen {
            let col: *mut c_char = strVal(list_nth(fksetcols, i));

            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
                errmsg!(
                    "column \"%s\" referenced in ON DELETE SET action must be part of foreign key",
                    col
                )
            );
        }

        /* Now check for dups */
        seen = false;
        let mut j: c_int = 0;
        while j < numcolsout {
            if *fksetcolsattnums.add(j as usize) == setcol_attnum {
                seen = true;
                break;
            }
            j += 1;
        }
        if !seen {
            /* numcolsout <= i < numfksetcols */
            *fksetcolsattnums.add(numcolsout as usize) = setcol_attnum;
            numcolsout += 1;
        }
        i += 1;
    }
    numcolsout
}

/*
 * addFkConstraint
 *		Install pg_constraint entries to implement a foreign key constraint.
 *		Caller must separately invoke addFkRecurseReferenced and
 *		addFkRecurseReferencing, as appropriate, to install pg_trigger entries
 *		and (for partitioned tables) recurse to partitions.
 *
 * fkside: the side of the FK (or both) to create.  Caller should
 *      call addFkRecurseReferenced if this is addFkReferencedSide,
 *      addFkRecurseReferencing if it's addFkReferencingSide, or both if it's
 *      addFkBothSides.
 * constraintname: the base name for the constraint being added,
 *      copied to fkconstraint->conname if the latter is not set
 * fkconstraint: the constraint being added
 * rel: the root referencing relation
 * pkrel: the referenced relation; might be a partition, if recursing
 * indexOid: the OID of the index (on pkrel) implementing this constraint
 * parentConstr: the OID of a parent constraint; InvalidOid if this is a
 *      top-level constraint
 * numfks: the number of columns in the foreign key
 * pkattnum: the attnum array of referenced attributes
 * fkattnum: the attnum array of referencing attributes
 * pf/pp/ffeqoperators: OID array of operators between columns
 * numfkdelsetcols: the number of columns in the ON DELETE SET NULL/DEFAULT
 *      (...) clause
 * fkdelsetcols: the attnum array of the columns in the ON DELETE SET
 *      NULL/DEFAULT clause
 * with_period: true if this is a temporal FK
 */
#[allow(clippy::too_many_arguments)]
unsafe fn addFkConstraint(
    fkside: addFkConstraintSides,
    constraintname: *mut c_char,
    fkconstraint: *mut Constraint,
    rel: Relation,
    pkrel: Relation,
    indexOid: Oid,
    parentConstr: Oid,
    numfks: c_int,
    pkattnum: *mut int16,
    fkattnum: *mut int16,
    pfeqoperators: *mut Oid,
    ppeqoperators: *mut Oid,
    ffeqoperators: *mut Oid,
    numfkdelsetcols: c_int,
    fkdelsetcols: *mut int16,
    is_internal: bool,
    with_period: bool,
) -> ObjectAddress {
    pg_func!(addFkConstraint);
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let constrOid: Oid;
    let conname: *mut c_char;
    let conislocal: bool;
    let coninhcount: int16;
    let connoinherit: bool;

    /*
     * Verify relkind for each referenced partition.  At the top level, this
     * is redundant with a previous check, but we need it when recursing.
     */
    if (*(*pkrel).rd_rel).relkind != RELKIND_RELATION as c_char
        && (*(*pkrel).rd_rel).relkind != RELKIND_PARTITIONED_TABLE as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "referenced relation \"%s\" is not a table",
                RelationGetRelationName(pkrel)
            )
        );
    }

    /*
     * Caller supplies us with a constraint name; however, it may be used in
     * this partition, so come up with a different one in that case.  Unless
     * truncation to NAMEDATALEN dictates otherwise, the new name will be the
     * supplied name with an underscore and digit(s) appended.
     */
    if ConstraintNameIsUsed(CONSTRAINT_RELATION, RelationGetRelid(rel), constraintname) {
        conname = ChooseConstraintName(
            constraintname,
            null(),
            c"".as_ptr(),
            RelationGetNamespace(rel),
            NIL,
        );
    } else {
        conname = constraintname;
    }

    if (*fkconstraint).conname.is_null() {
        (*fkconstraint).conname = pstrdup(conname);
    }

    if OidIsValid(parentConstr) {
        conislocal = false;
        coninhcount = 1;
        connoinherit = false;
    } else {
        conislocal = true;
        coninhcount = 0;

        /*
         * always inherit for partitioned tables, never for legacy inheritance
         */
        connoinherit = (*(*rel).rd_rel).relkind != RELKIND_PARTITIONED_TABLE as c_char;
    }

    /*
     * Record the FK constraint in pg_constraint.
     */
    constrOid = CreateConstraintEntry(
        conname,
        RelationGetNamespace(rel),
        CONSTRAINT_FOREIGN as c_char,
        (*fkconstraint).deferrable,
        (*fkconstraint).initdeferred,
        (*fkconstraint).is_enforced,
        (*fkconstraint).initially_valid,
        parentConstr,
        RelationGetRelid(rel),
        fkattnum,
        numfks,
        numfks,
        InvalidOid, /* not a domain constraint */
        indexOid,
        RelationGetRelid(pkrel),
        pkattnum,
        pfeqoperators,
        ppeqoperators,
        ffeqoperators,
        numfks,
        (*fkconstraint).fk_upd_action,
        (*fkconstraint).fk_del_action,
        fkdelsetcols,
        numfkdelsetcols,
        (*fkconstraint).fk_matchtype,
        null(),     /* no exclusion constraint */
        null_mut(), /* no check constraint */
        null(),
        conislocal,   /* islocal */
        coninhcount,  /* inhcount */
        connoinherit, /* conNoInherit */
        with_period,  /* conPeriod */
        is_internal,  /* is_internal */
    );

    ObjectAddressSet(&raw mut address, ConstraintRelationId as Oid, constrOid);

    /*
     * In partitioning cases, create the dependency entries for this
     * constraint.  (For non-partitioned cases, relevant entries were created
     * by CreateConstraintEntry.)
     *
     * On the referenced side, we need the constraint to have an internal
     * dependency on its parent constraint; this means that this constraint
     * cannot be dropped on its own -- only through the parent constraint. It
     * also means the containing partition cannot be dropped on its own, but
     * it can be detached, at which point this dependency is removed (after
     * verifying that no rows are referenced via this FK.)
     *
     * When processing the referencing side, we link the constraint via the
     * special partitioning dependencies: the parent constraint is the primary
     * dependent, and the partition on which the foreign key exists is the
     * secondary dependency.  That way, this constraint is dropped if either
     * of these objects is.
     *
     * Note that this is only necessary for the subsidiary pg_constraint rows
     * in partitions; the topmost row doesn't need any of this.
     */
    if OidIsValid(parentConstr) {
        /* uninitialized in the C */
        let mut referenced: ObjectAddress = ObjectAddress {
            classId: 0,
            objectId: 0,
            objectSubId: 0,
        };

        ObjectAddressSet(
            &raw mut referenced,
            ConstraintRelationId as Oid,
            parentConstr,
        );

        Assert!(fkside != addFkBothSides);
        if fkside == addFkReferencedSide {
            recordDependencyOn(
                &raw const address,
                &raw const referenced,
                DEPENDENCY_INTERNAL,
            );
        } else {
            recordDependencyOn(
                &raw const address,
                &raw const referenced,
                DEPENDENCY_PARTITION_PRI,
            );
            ObjectAddressSet(
                &raw mut referenced,
                RelationRelationId as Oid,
                RelationGetRelid(rel),
            );
            recordDependencyOn(
                &raw const address,
                &raw const referenced,
                DEPENDENCY_PARTITION_SEC,
            );
        }
    }

    /* make new constraint visible, in case we add more */
    CommandCounterIncrement();

    address
}

/*
 * addFkRecurseReferenced
 *		Recursive helper for the referenced side of foreign key creation,
 *		which creates the action triggers and recurses
 *
 * If the referenced relation is a plain relation, create the necessary action
 * triggers that implement the constraint.  If the referenced relation is a
 * partitioned table, then we create a pg_constraint row referencing the parent
 * of the referencing side for it and recurse on this routine for each
 * partition.
 *
 * fkconstraint: the constraint being added
 * rel: the root referencing relation
 * pkrel: the referenced relation; might be a partition, if recursing
 * indexOid: the OID of the index (on pkrel) implementing this constraint
 * parentConstr: the OID of a parent constraint; InvalidOid if this is a
 *      top-level constraint
 * numfks: the number of columns in the foreign key
 * pkattnum: the attnum array of referenced attributes
 * fkattnum: the attnum array of referencing attributes
 * numfkdelsetcols: the number of columns in the ON DELETE SET
 *      NULL/DEFAULT (...) clause
 * fkdelsetcols: the attnum array of the columns in the ON DELETE SET
 *      NULL/DEFAULT clause
 * pf/pp/ffeqoperators: OID array of operators between columns
 * old_check_ok: true if this constraint replaces an existing one that
 *      was already validated (thus this one doesn't need validation)
 * parentDelTrigger and parentUpdTrigger: when recursively called on a
 *      partition, the OIDs of the parent action triggers for DELETE and
 *      UPDATE respectively.
 * with_period: true if this is a temporal FK
 */
#[allow(clippy::too_many_arguments)]
#[allow(clippy::only_used_in_recursion)] /* old_check_ok, as in the C */
unsafe fn addFkRecurseReferenced(
    fkconstraint: *mut Constraint,
    rel: Relation,
    pkrel: Relation,
    indexOid: Oid,
    parentConstr: Oid,
    numfks: c_int,
    pkattnum: *mut int16,
    fkattnum: *mut int16,
    pfeqoperators: *mut Oid,
    ppeqoperators: *mut Oid,
    ffeqoperators: *mut Oid,
    numfkdelsetcols: c_int,
    fkdelsetcols: *mut int16,
    old_check_ok: bool,
    parentDelTrigger: Oid,
    parentUpdTrigger: Oid,
    with_period: bool,
) {
    pg_func!(addFkRecurseReferenced);
    let mut deleteTriggerOid: Oid = InvalidOid;
    let mut updateTriggerOid: Oid = InvalidOid;

    Assert!(CheckRelationLockedByMe(pkrel, ShareRowExclusiveLock, true));
    Assert!(CheckRelationLockedByMe(rel, ShareRowExclusiveLock, true));

    /*
     * Create action triggers to enforce the constraint, or skip them if the
     * constraint is NOT ENFORCED.
     */
    if (*fkconstraint).is_enforced {
        createForeignKeyActionTriggers(
            RelationGetRelid(rel),
            RelationGetRelid(pkrel),
            fkconstraint,
            parentConstr,
            indexOid,
            parentDelTrigger,
            parentUpdTrigger,
            &raw mut deleteTriggerOid,
            &raw mut updateTriggerOid,
        );
    }

    /*
     * If the referenced table is partitioned, recurse on ourselves to handle
     * each partition.  We need one pg_constraint row created for each
     * partition in addition to the pg_constraint row for the parent table.
     */
    if (*(*pkrel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        let pd: PartitionDesc = RelationGetPartitionDesc(pkrel, true);

        let mut i: c_int = 0;
        while i < (*pd).nparts {
            let partRel: Relation;
            let map: *mut AttrMap;
            let mapped_pkattnum: *mut AttrNumber;
            let partIndexId: Oid;
            let address: ObjectAddress;

            /* XXX would it be better to acquire these locks beforehand? */
            partRel = table_open(*(*pd).oids.add(i as usize), ShareRowExclusiveLock);

            /*
             * Map the attribute numbers in the referenced side of the FK
             * definition to match the partition's column layout.
             */
            map = build_attrmap_by_name_if_req(
                RelationGetDescr(partRel),
                RelationGetDescr(pkrel),
                false,
            );
            if !map.is_null() {
                mapped_pkattnum = palloc_array::<AttrNumber>(numfks as Size);
                let mut j: c_int = 0;
                while j < numfks {
                    /* pkattnum[j] - 1: an int16 widened to int */
                    *mapped_pkattnum.add(j as usize) = *(*map)
                        .attnums
                        .offset((*pkattnum.add(j as usize) as c_int - 1) as isize);
                    j += 1;
                }
            } else {
                mapped_pkattnum = pkattnum;
            }

            /* Determine the index to use at this level */
            partIndexId = index_get_partition(partRel, indexOid);
            if !OidIsValid(partIndexId) {
                elog!(
                    ERROR,
                    "index for %u not found in partition %s",
                    indexOid,
                    RelationGetRelationName(partRel)
                );
            }

            /* Create entry at this level ... */
            address = addFkConstraint(
                addFkReferencedSide,
                (*fkconstraint).conname,
                fkconstraint,
                rel,
                partRel,
                partIndexId,
                parentConstr,
                numfks,
                mapped_pkattnum,
                fkattnum,
                pfeqoperators,
                ppeqoperators,
                ffeqoperators,
                numfkdelsetcols,
                fkdelsetcols,
                true,
                with_period,
            );
            /* ... and recurse to our children */
            addFkRecurseReferenced(
                fkconstraint,
                rel,
                partRel,
                partIndexId,
                address.objectId,
                numfks,
                mapped_pkattnum,
                fkattnum,
                pfeqoperators,
                ppeqoperators,
                ffeqoperators,
                numfkdelsetcols,
                fkdelsetcols,
                old_check_ok,
                deleteTriggerOid,
                updateTriggerOid,
                with_period,
            );

            /* Done -- clean up (but keep the lock) */
            table_close(partRel, NoLock);
            if !map.is_null() {
                pfree(mapped_pkattnum.cast());
                free_attrmap(map);
            }
            i += 1;
        }
    }
}

/*
 * addFkRecurseReferencing
 *		Recursive helper for the referencing side of foreign key creation,
 *		which creates the check triggers and recurses
 *
 * If the referencing relation is a plain relation, create the necessary check
 * triggers that implement the constraint, and set up for Phase 3 constraint
 * verification.  If the referencing relation is a partitioned table, then
 * we create a pg_constraint row for it and recurse on this routine for each
 * partition.
 *
 * We assume that the referenced relation is locked against concurrent
 * deletions.  If it's a partitioned relation, every partition must be so
 * locked.
 *
 * wqueue: the ALTER TABLE work queue; NULL when not running as part
 *      of an ALTER TABLE sequence.
 * fkconstraint: the constraint being added
 * rel: the referencing relation; might be a partition, if recursing
 * pkrel: the root referenced relation
 * indexOid: the OID of the index (on pkrel) implementing this constraint
 * parentConstr: the OID of the parent constraint (there is always one)
 * numfks: the number of columns in the foreign key
 * pkattnum: the attnum array of referenced attributes
 * fkattnum: the attnum array of referencing attributes
 * pf/pp/ffeqoperators: OID array of operators between columns
 * numfkdelsetcols: the number of columns in the ON DELETE SET NULL/DEFAULT
 *      (...) clause
 * fkdelsetcols: the attnum array of the columns in the ON DELETE SET
 *      NULL/DEFAULT clause
 * old_check_ok: true if this constraint replaces an existing one that
 *      was already validated (thus this one doesn't need validation)
 * lockmode: the lockmode to acquire on partitions when recursing
 * parentInsTrigger and parentUpdTrigger: when being recursively called on
 *      a partition, the OIDs of the parent check triggers for INSERT and
 *      UPDATE respectively.
 * with_period: true if this is a temporal FK
 */
#[allow(clippy::too_many_arguments)]
unsafe fn addFkRecurseReferencing(
    wqueue: *mut *mut List,
    fkconstraint: *mut Constraint,
    rel: Relation,
    pkrel: Relation,
    indexOid: Oid,
    parentConstr: Oid,
    numfks: c_int,
    pkattnum: *mut int16,
    fkattnum: *mut int16,
    pfeqoperators: *mut Oid,
    ppeqoperators: *mut Oid,
    ffeqoperators: *mut Oid,
    numfkdelsetcols: c_int,
    fkdelsetcols: *mut int16,
    old_check_ok: bool,
    lockmode: LOCKMODE,
    parentInsTrigger: Oid,
    parentUpdTrigger: Oid,
    with_period: bool,
) {
    pg_func!(addFkRecurseReferencing);
    let mut insertTriggerOid: Oid = InvalidOid;
    let mut updateTriggerOid: Oid = InvalidOid;

    Assert!(OidIsValid(parentConstr));
    Assert!(CheckRelationLockedByMe(rel, ShareRowExclusiveLock, true));
    Assert!(CheckRelationLockedByMe(pkrel, ShareRowExclusiveLock, true));

    if (*(*rel).rd_rel).relkind == RELKIND_FOREIGN_TABLE as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("foreign key constraints are not supported on foreign tables")
        );
    }

    /*
     * Add check triggers if the constraint is ENFORCED, and if needed,
     * schedule them to be checked in Phase 3.
     *
     * If the relation is partitioned, drill down to do it to its partitions.
     */
    if (*fkconstraint).is_enforced {
        createForeignKeyCheckTriggers(
            RelationGetRelid(rel),
            RelationGetRelid(pkrel),
            fkconstraint,
            parentConstr,
            indexOid,
            parentInsTrigger,
            parentUpdTrigger,
            &raw mut insertTriggerOid,
            &raw mut updateTriggerOid,
        );
    }

    if (*(*rel).rd_rel).relkind == RELKIND_RELATION as c_char {
        /*
         * Tell Phase 3 to check that the constraint is satisfied by existing
         * rows. We can skip this during table creation, when constraint is
         * specified as NOT ENFORCED, or when requested explicitly by
         * specifying NOT VALID in an ADD FOREIGN KEY command, and when we're
         * recreating a constraint following a SET DATA TYPE operation that
         * did not impugn its validity.
         */
        if !wqueue.is_null()
            && !old_check_ok
            && !(*fkconstraint).skip_validation
            && (*fkconstraint).is_enforced
        {
            let newcon: *mut NewConstraint;
            let tab: *mut AlteredTableInfo;

            tab = ATGetQueueEntry(wqueue, rel);

            newcon = palloc0_object::<NewConstraint>();
            (*newcon).name = get_constraint_name(parentConstr);
            (*newcon).contype = CONSTR_FOREIGN;
            (*newcon).refrelid = RelationGetRelid(pkrel);
            (*newcon).refindid = indexOid;
            (*newcon).conid = parentConstr;
            (*newcon).conwithperiod = (*fkconstraint).fk_with_period;
            (*newcon).qual = fkconstraint as *mut Node;

            (*tab).constraints = lappend((*tab).constraints, newcon.cast());
        }
    } else if (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        let pd: PartitionDesc = RelationGetPartitionDesc(rel, true);
        let trigrel: Relation;

        /*
         * Triggers of the foreign keys will be manipulated a bunch of times
         * in the loop below.  To avoid repeatedly opening/closing the trigger
         * catalog relation, we open it here and pass it to the subroutines
         * called below.
         */
        trigrel = table_open(TriggerRelationId as Oid, RowExclusiveLock);

        /*
         * Recurse to take appropriate action on each partition; either we
         * find an existing constraint to reparent to ours, or we create a new
         * one.
         */
        let mut i: c_int = 0;
        while i < (*pd).nparts {
            let partition: Relation = table_open(*(*pd).oids.add(i as usize), lockmode);
            let partFKs: *mut List;
            let attmap: *mut AttrMap;
            /* uninitialized in the C */
            let mut mapped_fkattnum: [AttrNumber; INDEX_MAX_KEYS as usize] =
                [0; INDEX_MAX_KEYS as usize];
            let mut attached: bool;
            let address: ObjectAddress;

            CheckAlterTableIsSafe(partition);

            attmap =
                build_attrmap_by_name(RelationGetDescr(partition), RelationGetDescr(rel), false);
            let mut j: c_int = 0;
            while j < numfks {
                /* fkattnum[j] - 1: an int16 widened to int */
                *mapped_fkattnum.as_mut_ptr().add(j as usize) = *(*attmap)
                    .attnums
                    .offset((*fkattnum.add(j as usize) as c_int - 1) as isize);
                j += 1;
            }

            /* Check whether an existing constraint can be repurposed */
            partFKs = copyObject(RelationGetFKeyList(partition));
            attached = false;
            foreach_node!(
                ForeignKeyCacheInfo,
                T_ForeignKeyCacheInfo,
                fk,
                fk__state,
                partFKs,
                {
                    if tryAttachPartitionForeignKey(
                        wqueue,
                        fk,
                        partition,
                        parentConstr,
                        numfks,
                        mapped_fkattnum.as_mut_ptr(),
                        pkattnum,
                        pfeqoperators,
                        insertTriggerOid,
                        updateTriggerOid,
                        trigrel,
                    ) {
                        attached = true;
                        break;
                    }
                }
            );
            if attached {
                table_close(partition, NoLock);
                i += 1;
                continue;
            }

            /*
             * No luck finding a good constraint to reuse; create our own.
             */
            address = addFkConstraint(
                addFkReferencingSide,
                (*fkconstraint).conname,
                fkconstraint,
                partition,
                pkrel,
                indexOid,
                parentConstr,
                numfks,
                pkattnum,
                mapped_fkattnum.as_mut_ptr(),
                pfeqoperators,
                ppeqoperators,
                ffeqoperators,
                numfkdelsetcols,
                fkdelsetcols,
                true,
                with_period,
            );

            /* call ourselves to finalize the creation and we're done */
            addFkRecurseReferencing(
                wqueue,
                fkconstraint,
                partition,
                pkrel,
                indexOid,
                address.objectId,
                numfks,
                pkattnum,
                mapped_fkattnum.as_mut_ptr(),
                pfeqoperators,
                ppeqoperators,
                ffeqoperators,
                numfkdelsetcols,
                fkdelsetcols,
                old_check_ok,
                lockmode,
                insertTriggerOid,
                updateTriggerOid,
                with_period,
            );

            table_close(partition, NoLock);
            i += 1;
        }

        table_close(trigrel, RowExclusiveLock);
    }
}

/*
 * CloneForeignKeyConstraints
 *		Clone foreign keys from a partitioned table to a newly acquired
 *		partition.
 *
 * partitionRel is a partition of parentRel, so we can be certain that it has
 * the same columns with the same datatypes.  The columns may be in different
 * order, though.
 *
 * wqueue must be passed to set up phase 3 constraint checking, unless the
 * referencing-side partition is known to be empty (such as in CREATE TABLE /
 * PARTITION OF).
 */
unsafe fn CloneForeignKeyConstraints(
    wqueue: *mut *mut List,
    parentRel: Relation,
    partitionRel: Relation,
) {
    /* This only works for declarative partitioning */
    Assert!((*(*parentRel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char);

    /*
     * First, clone constraints where the parent is on the referencing side.
     */
    CloneFkReferencing(wqueue, parentRel, partitionRel);

    /*
     * Clone constraints for which the parent is on the referenced side.
     */
    CloneFkReferenced(parentRel, partitionRel);
}

/*
 * CloneFkReferenced
 *		Subroutine for CloneForeignKeyConstraints
 *
 * Find all the FKs that have the parent relation on the referenced side;
 * clone those constraints to the given partition.  This is to be called
 * when the partition is being created or attached.
 *
 * This recurses to partitions, if the relation being attached is partitioned.
 * Recursion is done by calling addFkRecurseReferenced.
 */
unsafe fn CloneFkReferenced(parentRel: Relation, partitionRel: Relation) {
    pg_func!(CloneFkReferenced);
    let pg_constraint: Relation;
    let attmap: *mut AttrMap;
    let mut cell: *mut ListCell;
    let scan: SysScanDesc;
    let mut key = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let mut tuple: HeapTuple;
    let mut clone: *mut List = NIL;
    let trigrel: Relation;

    /*
     * Search for any constraints where this partition's parent is in the
     * referenced side.  However, we must not clone any constraint whose
     * parent constraint is also going to be cloned, to avoid duplicates.  So
     * do it in two steps: first construct the list of constraints to clone,
     * then go over that list cloning those whose parents are not in the list.
     * (We must not rely on the parent being seen first, since the catalog
     * scan could return children first.)
     */
    pg_constraint = table_open(ConstraintRelationId as Oid, RowShareLock);
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_constraint_confrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationGetRelid(parentRel)),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_constraint_contype as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_CHAREQ as RegProcedure,
        CharGetDatum(CONSTRAINT_FOREIGN as c_char),
    );
    /* This is a seqscan, as we don't have a usable index ... */
    scan = systable_beginscan(
        pg_constraint,
        InvalidOid,
        true,
        null_mut(),
        2,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );
    loop {
        tuple = systable_getnext(scan);
        if tuple.is_null() {
            break;
        }
        let constrForm: Form_pg_constraint = GETSTRUCT(tuple) as Form_pg_constraint;

        clone = lappend_oid(clone, (*constrForm).oid);
    }
    systable_endscan(scan);
    table_close(pg_constraint, RowShareLock);

    /*
     * Triggers of the foreign keys will be manipulated a bunch of times in
     * the loop below.  To avoid repeatedly opening/closing the trigger
     * catalog relation, we open it here and pass it to the subroutines called
     * below.
     */
    trigrel = table_open(TriggerRelationId as Oid, RowExclusiveLock);

    attmap = build_attrmap_by_name(
        RelationGetDescr(partitionRel),
        RelationGetDescr(parentRel),
        false,
    );
    foreach!(cell, clone, {
        let constrOid: Oid = lfirst_oid(cell);
        let constrForm: Form_pg_constraint;
        let fkRel: Relation;
        let indexOid: Oid;
        let partIndexId: Oid;
        /* uninitialized in the C; set by DeconstructFkConstraintRow */
        let mut numfks: c_int = 0;
        /* uninitialized in the C; filled in by DeconstructFkConstraintRow */
        let mut conkey: [AttrNumber; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
        /* uninitialized in the C */
        let mut mapped_confkey: [AttrNumber; INDEX_MAX_KEYS as usize] =
            [0; INDEX_MAX_KEYS as usize];
        /* uninitialized in the C; filled in by DeconstructFkConstraintRow */
        let mut confkey: [AttrNumber; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
        /* uninitialized in the C; filled in by DeconstructFkConstraintRow */
        let mut conpfeqop: [Oid; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
        /* uninitialized in the C; filled in by DeconstructFkConstraintRow */
        let mut conppeqop: [Oid; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
        /* uninitialized in the C; filled in by DeconstructFkConstraintRow */
        let mut conffeqop: [Oid; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
        /* uninitialized in the C; set by DeconstructFkConstraintRow */
        let mut numfkdelsetcols: c_int = 0;
        /* uninitialized in the C; filled in by DeconstructFkConstraintRow */
        let mut confdelsetcols: [AttrNumber; INDEX_MAX_KEYS as usize] =
            [0; INDEX_MAX_KEYS as usize];
        let fkconstraint: *mut Constraint;
        let address: ObjectAddress;
        let mut deleteTriggerOid: Oid = InvalidOid;
        let mut updateTriggerOid: Oid = InvalidOid;

        tuple = SearchSysCache1(CONSTROID, ObjectIdGetDatum(constrOid));
        if !HeapTupleIsValid(tuple) {
            elog!(ERROR, "cache lookup failed for constraint %u", constrOid);
        }
        constrForm = GETSTRUCT(tuple) as Form_pg_constraint;

        /*
         * As explained above: don't try to clone a constraint for which we're
         * going to clone the parent.
         */
        if list_member_oid(clone, (*constrForm).conparentid) {
            ReleaseSysCache(tuple);
            continue;
        }

        /* We need the same lock level that CreateTrigger will acquire */
        fkRel = table_open((*constrForm).conrelid, ShareRowExclusiveLock);

        indexOid = (*constrForm).conindid;
        DeconstructFkConstraintRow(
            tuple,
            &raw mut numfks,
            conkey.as_mut_ptr(),
            confkey.as_mut_ptr(),
            conpfeqop.as_mut_ptr(),
            conppeqop.as_mut_ptr(),
            conffeqop.as_mut_ptr(),
            &raw mut numfkdelsetcols,
            confdelsetcols.as_mut_ptr(),
        );

        let mut i: c_int = 0;
        while i < numfks {
            /* confkey[i] - 1: an int16 widened to int */
            *mapped_confkey.as_mut_ptr().add(i as usize) = *(*attmap)
                .attnums
                .offset((*confkey.as_ptr().add(i as usize) as c_int - 1) as isize);
            i += 1;
        }

        fkconstraint = makeNode::<Constraint>(T_Constraint);
        /* the C assigns the pg_constraint code 'f' to the ConstrType field */
        (*fkconstraint).contype = CONSTRAINT_FOREIGN as ConstrType;
        (*fkconstraint).conname = NameStr(&raw const (*constrForm).conname);
        (*fkconstraint).deferrable = (*constrForm).condeferrable;
        (*fkconstraint).initdeferred = (*constrForm).condeferred;
        (*fkconstraint).location = -1;
        (*fkconstraint).pktable = null_mut();
        /* ->fk_attrs determined below */
        (*fkconstraint).pk_attrs = NIL;
        (*fkconstraint).fk_matchtype = (*constrForm).confmatchtype;
        (*fkconstraint).fk_upd_action = (*constrForm).confupdtype;
        (*fkconstraint).fk_del_action = (*constrForm).confdeltype;
        (*fkconstraint).fk_del_set_cols = NIL;
        (*fkconstraint).old_conpfeqop = NIL;
        (*fkconstraint).old_pktable_oid = InvalidOid;
        (*fkconstraint).is_enforced = (*constrForm).conenforced;
        (*fkconstraint).skip_validation = false;
        (*fkconstraint).initially_valid = (*constrForm).convalidated;

        /* set up colnames that are used to generate the constraint name */
        let mut i: c_int = 0;
        while i < numfks {
            let att: Form_pg_attribute;

            /* conkey[i] - 1: an int16 widened to int */
            att = TupleDescAttr(
                RelationGetDescr(fkRel),
                *conkey.as_ptr().add(i as usize) as c_int - 1,
            );
            (*fkconstraint).fk_attrs = lappend(
                (*fkconstraint).fk_attrs,
                makeString(NameStr(&raw const (*att).attname)).cast(),
            );
            i += 1;
        }

        /*
         * Add the new foreign key constraint pointing to the new partition.
         * Because this new partition appears in the referenced side of the
         * constraint, we don't need to set up for Phase 3 check.
         */
        partIndexId = index_get_partition(partitionRel, indexOid);
        if !OidIsValid(partIndexId) {
            elog!(
                ERROR,
                "index for %u not found in partition %s",
                indexOid,
                RelationGetRelationName(partitionRel)
            );
        }

        /*
         * Get the "action" triggers belonging to the constraint to pass as
         * parent OIDs for similar triggers that will be created on the
         * partition in addFkRecurseReferenced().
         */
        if (*constrForm).conenforced {
            GetForeignKeyActionTriggers(
                trigrel,
                constrOid,
                (*constrForm).confrelid,
                (*constrForm).conrelid,
                &raw mut deleteTriggerOid,
                &raw mut updateTriggerOid,
            );
        }

        /* Add this constraint ... */
        address = addFkConstraint(
            addFkReferencedSide,
            (*fkconstraint).conname,
            fkconstraint,
            fkRel,
            partitionRel,
            partIndexId,
            constrOid,
            numfks,
            mapped_confkey.as_mut_ptr(),
            conkey.as_mut_ptr(),
            conpfeqop.as_mut_ptr(),
            conppeqop.as_mut_ptr(),
            conffeqop.as_mut_ptr(),
            numfkdelsetcols,
            confdelsetcols.as_mut_ptr(),
            false,
            (*constrForm).conperiod,
        );
        /* ... and recurse */
        addFkRecurseReferenced(
            fkconstraint,
            fkRel,
            partitionRel,
            partIndexId,
            address.objectId,
            numfks,
            mapped_confkey.as_mut_ptr(),
            conkey.as_mut_ptr(),
            conpfeqop.as_mut_ptr(),
            conppeqop.as_mut_ptr(),
            conffeqop.as_mut_ptr(),
            numfkdelsetcols,
            confdelsetcols.as_mut_ptr(),
            true,
            deleteTriggerOid,
            updateTriggerOid,
            (*constrForm).conperiod,
        );

        table_close(fkRel, NoLock);
        ReleaseSysCache(tuple);
    });

    table_close(trigrel, RowExclusiveLock);
}

/*
 * CloneFkReferencing
 *		Subroutine for CloneForeignKeyConstraints
 *
 * For each FK constraint of the parent relation in the given list, find an
 * equivalent constraint in its partition relation that can be reparented;
 * if one cannot be found, create a new constraint in the partition as its
 * child.
 *
 * If wqueue is given, it is used to set up phase-3 verification for each
 * cloned constraint; omit it if such verification is not needed
 * (example: the partition is being created anew).
 */
unsafe fn CloneFkReferencing(wqueue: *mut *mut List, parentRel: Relation, partRel: Relation) {
    pg_func!(CloneFkReferencing);
    let attmap: *mut AttrMap;
    let partFKs: *mut List;
    let mut clone: *mut List = NIL;
    let mut cell: *mut ListCell;
    let trigrel: Relation;

    /* obtain a list of constraints that we need to clone */
    foreach!(cell, RelationGetFKeyList(parentRel), {
        let fk: *mut ForeignKeyCacheInfo = (*lfirst(cell)).cast();

        /*
         * Refuse to attach a table as partition that this partitioned table
         * already has a foreign key to.  This isn't useful schema, which is
         * proven by the fact that there have been no user complaints that
         * it's already impossible to achieve this in the opposite direction,
         * i.e., creating a foreign key that references a partition.  This
         * restriction allows us to dodge some complexities around
         * pg_constraint and pg_trigger row creations that would be needed
         * during ATTACH/DETACH for this kind of relationship.
         */
        if (*fk).confrelid == RelationGetRelid(partRel) {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "cannot attach table \"%s\" as a partition because it is referenced by foreign key \"%s\"",
                    RelationGetRelationName(partRel),
                    get_constraint_name((*fk).conoid)
                )
            );
        }

        clone = lappend_oid(clone, (*fk).conoid);
    });

    /*
     * Silently do nothing if there's nothing to do.  In particular, this
     * avoids throwing a spurious error for foreign tables.
     */
    if clone == NIL {
        return;
    }

    if (*(*partRel).rd_rel).relkind == RELKIND_FOREIGN_TABLE as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("foreign key constraints are not supported on foreign tables")
        );
    }

    /*
     * Triggers of the foreign keys will be manipulated a bunch of times in
     * the loop below.  To avoid repeatedly opening/closing the trigger
     * catalog relation, we open it here and pass it to the subroutines called
     * below.
     */
    trigrel = table_open(TriggerRelationId as Oid, RowExclusiveLock);

    /*
     * The constraint key may differ, if the columns in the partition are
     * different.  This map is used to convert them.
     */
    attmap = build_attrmap_by_name(
        RelationGetDescr(partRel),
        RelationGetDescr(parentRel),
        false,
    );

    partFKs = copyObject(RelationGetFKeyList(partRel));

    foreach!(cell, clone, {
        let parentConstrOid: Oid = lfirst_oid(cell);
        let constrForm: Form_pg_constraint;
        let pkrel: Relation;
        let tuple: HeapTuple;
        /* uninitialized in the C; set by DeconstructFkConstraintRow */
        let mut numfks: c_int = 0;
        /* uninitialized in the C; filled in by DeconstructFkConstraintRow */
        let mut conkey: [AttrNumber; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
        /* uninitialized in the C */
        let mut mapped_conkey: [AttrNumber; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
        /* uninitialized in the C; filled in by DeconstructFkConstraintRow */
        let mut confkey: [AttrNumber; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
        /* uninitialized in the C; filled in by DeconstructFkConstraintRow */
        let mut conpfeqop: [Oid; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
        /* uninitialized in the C; filled in by DeconstructFkConstraintRow */
        let mut conppeqop: [Oid; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
        /* uninitialized in the C; filled in by DeconstructFkConstraintRow */
        let mut conffeqop: [Oid; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
        /* uninitialized in the C; set by DeconstructFkConstraintRow */
        let mut numfkdelsetcols: c_int = 0;
        /* uninitialized in the C; filled in by DeconstructFkConstraintRow */
        let mut confdelsetcols: [AttrNumber; INDEX_MAX_KEYS as usize] =
            [0; INDEX_MAX_KEYS as usize];
        let fkconstraint: *mut Constraint;
        let mut attached: bool;
        let indexOid: Oid;
        let address: ObjectAddress;
        let mut lc: *mut ListCell;
        let mut insertTriggerOid: Oid = InvalidOid;
        let mut updateTriggerOid: Oid = InvalidOid;
        let with_period: bool;

        tuple = SearchSysCache1(CONSTROID, ObjectIdGetDatum(parentConstrOid));
        if !HeapTupleIsValid(tuple) {
            elog!(
                ERROR,
                "cache lookup failed for constraint %u",
                parentConstrOid
            );
        }
        constrForm = GETSTRUCT(tuple) as Form_pg_constraint;

        /* Don't clone constraints whose parents are being cloned */
        if list_member_oid(clone, (*constrForm).conparentid) {
            ReleaseSysCache(tuple);
            continue;
        }

        /*
         * Need to prevent concurrent deletions.  If pkrel is a partitioned
         * relation, that means to lock all partitions.
         */
        pkrel = table_open((*constrForm).confrelid, ShareRowExclusiveLock);
        if (*(*pkrel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
            let _ = find_all_inheritors(RelationGetRelid(pkrel), ShareRowExclusiveLock, null_mut());
        }

        DeconstructFkConstraintRow(
            tuple,
            &raw mut numfks,
            conkey.as_mut_ptr(),
            confkey.as_mut_ptr(),
            conpfeqop.as_mut_ptr(),
            conppeqop.as_mut_ptr(),
            conffeqop.as_mut_ptr(),
            &raw mut numfkdelsetcols,
            confdelsetcols.as_mut_ptr(),
        );
        let mut i: c_int = 0;
        while i < numfks {
            /* conkey[i] - 1: an int16 widened to int */
            *mapped_conkey.as_mut_ptr().add(i as usize) = *(*attmap)
                .attnums
                .offset((*conkey.as_ptr().add(i as usize) as c_int - 1) as isize);
            i += 1;
        }

        /*
         * Get the "check" triggers belonging to the constraint, if it is
         * ENFORCED, to pass as parent OIDs for similar triggers that will be
         * created on the partition in addFkRecurseReferencing().  They are
         * also passed to tryAttachPartitionForeignKey() below to simply
         * assign as parents to the partition's existing "check" triggers,
         * that is, if the corresponding constraints is deemed attachable to
         * the parent constraint.
         */
        if (*constrForm).conenforced {
            GetForeignKeyCheckTriggers(
                trigrel,
                (*constrForm).oid,
                (*constrForm).confrelid,
                (*constrForm).conrelid,
                &raw mut insertTriggerOid,
                &raw mut updateTriggerOid,
            );
        }

        /*
         * Before creating a new constraint, see whether any existing FKs are
         * fit for the purpose.  If one is, attach the parent constraint to
         * it, and don't clone anything.  This way we avoid the expensive
         * verification step and don't end up with a duplicate FK, and we
         * don't need to recurse to partitions for this constraint.
         */
        attached = false;
        foreach!(lc, partFKs, {
            let fk: *mut ForeignKeyCacheInfo =
                lfirst_node::<ForeignKeyCacheInfo>(T_ForeignKeyCacheInfo, lc);

            if tryAttachPartitionForeignKey(
                wqueue,
                fk,
                partRel,
                parentConstrOid,
                numfks,
                mapped_conkey.as_mut_ptr(),
                confkey.as_mut_ptr(),
                conpfeqop.as_mut_ptr(),
                insertTriggerOid,
                updateTriggerOid,
                trigrel,
            ) {
                attached = true;
                table_close(pkrel, NoLock);
                break;
            }
        });
        if attached {
            ReleaseSysCache(tuple);
            continue;
        }

        /* No dice.  Set up to create our own constraint */
        fkconstraint = makeNode::<Constraint>(T_Constraint);
        /* the C assigns the pg_constraint code 'f' to the ConstrType field */
        (*fkconstraint).contype = CONSTRAINT_FOREIGN as ConstrType;
        /* ->conname determined below */
        (*fkconstraint).deferrable = (*constrForm).condeferrable;
        (*fkconstraint).initdeferred = (*constrForm).condeferred;
        (*fkconstraint).location = -1;
        (*fkconstraint).pktable = null_mut();
        /* ->fk_attrs determined below */
        (*fkconstraint).pk_attrs = NIL;
        (*fkconstraint).fk_matchtype = (*constrForm).confmatchtype;
        (*fkconstraint).fk_upd_action = (*constrForm).confupdtype;
        (*fkconstraint).fk_del_action = (*constrForm).confdeltype;
        (*fkconstraint).fk_del_set_cols = NIL;
        (*fkconstraint).old_conpfeqop = NIL;
        (*fkconstraint).old_pktable_oid = InvalidOid;
        (*fkconstraint).is_enforced = (*constrForm).conenforced;
        (*fkconstraint).skip_validation = false;
        (*fkconstraint).initially_valid = (*constrForm).convalidated;
        let mut i: c_int = 0;
        while i < numfks {
            let att: Form_pg_attribute;

            /* mapped_conkey[i] - 1: an int16 widened to int */
            att = TupleDescAttr(
                RelationGetDescr(partRel),
                *mapped_conkey.as_ptr().add(i as usize) as c_int - 1,
            );
            (*fkconstraint).fk_attrs = lappend(
                (*fkconstraint).fk_attrs,
                makeString(NameStr(&raw const (*att).attname)).cast(),
            );
            i += 1;
        }

        indexOid = (*constrForm).conindid;
        with_period = (*constrForm).conperiod;

        /* Create the pg_constraint entry at this level */
        address = addFkConstraint(
            addFkReferencingSide,
            NameStr(&raw const (*constrForm).conname),
            fkconstraint,
            partRel,
            pkrel,
            indexOid,
            parentConstrOid,
            numfks,
            confkey.as_mut_ptr(),
            mapped_conkey.as_mut_ptr(),
            conpfeqop.as_mut_ptr(),
            conppeqop.as_mut_ptr(),
            conffeqop.as_mut_ptr(),
            numfkdelsetcols,
            confdelsetcols.as_mut_ptr(),
            false,
            with_period,
        );

        /* Done with the cloned constraint's tuple */
        ReleaseSysCache(tuple);

        /* Create the check triggers, and recurse to partitions, if any */
        addFkRecurseReferencing(
            wqueue,
            fkconstraint,
            partRel,
            pkrel,
            indexOid,
            address.objectId,
            numfks,
            confkey.as_mut_ptr(),
            mapped_conkey.as_mut_ptr(),
            conpfeqop.as_mut_ptr(),
            conppeqop.as_mut_ptr(),
            conffeqop.as_mut_ptr(),
            numfkdelsetcols,
            confdelsetcols.as_mut_ptr(),
            false, /* no old check exists */
            AccessExclusiveLock,
            insertTriggerOid,
            updateTriggerOid,
            with_period,
        );
        table_close(pkrel, NoLock);
    });

    table_close(trigrel, RowExclusiveLock);
}

/*
 * When the parent of a partition receives [the referencing side of] a foreign
 * key, we must propagate that foreign key to the partition.  However, the
 * partition might already have an equivalent foreign key; this routine
 * compares the given ForeignKeyCacheInfo (in the partition) to the FK defined
 * by the other parameters.  If they are equivalent, create the link between
 * the two constraints and return true.
 *
 * If the given FK does not match the one defined by rest of the params,
 * return false.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn tryAttachPartitionForeignKey(
    wqueue: *mut *mut List,
    fk: *mut ForeignKeyCacheInfo,
    partition: Relation,
    parentConstrOid: Oid,
    numfks: c_int,
    mapped_conkey: *mut AttrNumber,
    confkey: *mut AttrNumber,
    conpfeqop: *mut Oid,
    parentInsTrigger: Oid,
    parentUpdTrigger: Oid,
    trigrel: Relation,
) -> bool {
    pg_func!(tryAttachPartitionForeignKey);
    let parentConstrTup: HeapTuple;
    let parentConstr: Form_pg_constraint;
    let partcontup: HeapTuple;
    let partConstr: Form_pg_constraint;

    parentConstrTup = SearchSysCache1(CONSTROID, ObjectIdGetDatum(parentConstrOid));
    if !HeapTupleIsValid(parentConstrTup) {
        elog!(
            ERROR,
            "cache lookup failed for constraint %u",
            parentConstrOid
        );
    }
    parentConstr = GETSTRUCT(parentConstrTup) as Form_pg_constraint;

    /*
     * Do some quick & easy initial checks.  If any of these fail, we cannot
     * use this constraint.
     */
    if (*fk).confrelid != (*parentConstr).confrelid || (*fk).nkeys != numfks {
        ReleaseSysCache(parentConstrTup);
        return false;
    }
    let mut i: c_int = 0;
    while i < numfks {
        /* fk->conkey and friends are arrays of INDEX_MAX_KEYS; i < numfks == fk->nkeys */
        if *(*fk).conkey.as_ptr().add(i as usize) != *mapped_conkey.add(i as usize)
            || *(*fk).confkey.as_ptr().add(i as usize) != *confkey.add(i as usize)
            || *(*fk).conpfeqop.as_ptr().add(i as usize) != *conpfeqop.add(i as usize)
        {
            ReleaseSysCache(parentConstrTup);
            return false;
        }
        i += 1;
    }

    /* Looks good so far; perform more extensive checks. */
    partcontup = SearchSysCache1(CONSTROID, ObjectIdGetDatum((*fk).conoid));
    if !HeapTupleIsValid(partcontup) {
        elog!(ERROR, "cache lookup failed for constraint %u", (*fk).conoid);
    }
    partConstr = GETSTRUCT(partcontup) as Form_pg_constraint;

    /*
     * An error should be raised if the constraint enforceability is
     * different. Returning false without raising an error, as we do for other
     * attributes, could lead to a duplicate constraint with the same
     * enforceability as the parent. While this may be acceptable, it may not
     * be ideal. Therefore, it's better to raise an error and allow the user
     * to correct the enforceability before proceeding.
     */
    if (*partConstr).conenforced != (*parentConstr).conenforced {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "constraint \"%s\" enforceability conflicts with constraint \"%s\" on relation \"%s\"",
                NameStr(&raw const (*parentConstr).conname),
                NameStr(&raw const (*partConstr).conname),
                RelationGetRelationName(partition)
            )
        );
    }

    if OidIsValid((*partConstr).conparentid)
        || (*partConstr).condeferrable != (*parentConstr).condeferrable
        || (*partConstr).condeferred != (*parentConstr).condeferred
        || (*partConstr).confupdtype != (*parentConstr).confupdtype
        || (*partConstr).confdeltype != (*parentConstr).confdeltype
        || (*partConstr).confmatchtype != (*parentConstr).confmatchtype
    {
        ReleaseSysCache(parentConstrTup);
        ReleaseSysCache(partcontup);
        return false;
    }

    ReleaseSysCache(parentConstrTup);
    ReleaseSysCache(partcontup);

    /* Looks good!  Attach this constraint. */
    AttachPartitionForeignKey(
        wqueue,
        partition,
        (*fk).conoid,
        parentConstrOid,
        parentInsTrigger,
        parentUpdTrigger,
        trigrel,
    );

    true
}

/*
 * AttachPartitionForeignKey
 *
 * The subroutine for tryAttachPartitionForeignKey performs the final tasks of
 * attaching the constraint, removing redundant triggers and entries from
 * pg_constraint, and setting the constraint's parent.
 */
unsafe fn AttachPartitionForeignKey(
    wqueue: *mut *mut List,
    partition: Relation,
    partConstrOid: Oid,
    parentConstrOid: Oid,
    parentInsTrigger: Oid,
    parentUpdTrigger: Oid,
    trigrel: Relation,
) {
    pg_func!(AttachPartitionForeignKey);
    let parentConstrTup: HeapTuple;
    let parentConstr: Form_pg_constraint;
    let mut partcontup: HeapTuple;
    let partConstr: Form_pg_constraint;
    let queueValidation: bool;
    let partConstrFrelid: Oid;
    let partConstrRelid: Oid;
    let parentConstrIsEnforced: bool;

    /* Fetch the parent constraint tuple */
    parentConstrTup = SearchSysCache1(CONSTROID, ObjectIdGetDatum(parentConstrOid));
    if !HeapTupleIsValid(parentConstrTup) {
        elog!(
            ERROR,
            "cache lookup failed for constraint %u",
            parentConstrOid
        );
    }
    parentConstr = GETSTRUCT(parentConstrTup) as Form_pg_constraint;
    parentConstrIsEnforced = (*parentConstr).conenforced;

    /* Fetch the child constraint tuple */
    partcontup = SearchSysCache1(CONSTROID, ObjectIdGetDatum(partConstrOid));
    if !HeapTupleIsValid(partcontup) {
        elog!(
            ERROR,
            "cache lookup failed for constraint %u",
            partConstrOid
        );
    }
    partConstr = GETSTRUCT(partcontup) as Form_pg_constraint;
    partConstrFrelid = (*partConstr).confrelid;
    partConstrRelid = (*partConstr).conrelid;

    /*
     * If the referenced table is partitioned, then the partition we're
     * attaching now has extra pg_constraint rows and action triggers that are
     * no longer needed.  Remove those.
     */
    if get_rel_relkind(partConstrFrelid) == RELKIND_PARTITIONED_TABLE as c_char {
        let pg_constraint: Relation = table_open(ConstraintRelationId as Oid, RowShareLock);

        RemoveInheritedConstraint(pg_constraint, trigrel, partConstrOid, partConstrRelid);

        table_close(pg_constraint, RowShareLock);
    }

    /*
     * Will we need to validate this constraint?   A valid parent constraint
     * implies that all child constraints have been validated, so if this one
     * isn't, we must trigger phase 3 validation.
     */
    queueValidation = (*parentConstr).convalidated && !(*partConstr).convalidated;

    ReleaseSysCache(partcontup);
    ReleaseSysCache(parentConstrTup);

    /*
     * The action triggers in the new partition become redundant -- the parent
     * table already has equivalent ones, and those will be able to reach the
     * partition.  Remove the ones in the partition.  We identify them because
     * they have our constraint OID, as well as being on the referenced rel.
     */
    DropForeignKeyConstraintTriggers(trigrel, partConstrOid, partConstrFrelid, partConstrRelid);

    ConstraintSetParentConstraint(partConstrOid, parentConstrOid, RelationGetRelid(partition));

    /*
     * Like the constraint, attach partition's "check" triggers to the
     * corresponding parent triggers if the constraint is ENFORCED. NOT
     * ENFORCED constraints do not have these triggers.
     */
    if parentConstrIsEnforced {
        /* uninitialized in the C; set by GetForeignKeyCheckTriggers */
        let mut insertTriggerOid: Oid = InvalidOid;
        /* uninitialized in the C; set by GetForeignKeyCheckTriggers */
        let mut updateTriggerOid: Oid = InvalidOid;

        GetForeignKeyCheckTriggers(
            trigrel,
            partConstrOid,
            partConstrFrelid,
            partConstrRelid,
            &raw mut insertTriggerOid,
            &raw mut updateTriggerOid,
        );
        Assert!(OidIsValid(insertTriggerOid) && OidIsValid(parentInsTrigger));
        TriggerSetParentTrigger(
            trigrel,
            insertTriggerOid,
            parentInsTrigger,
            RelationGetRelid(partition),
        );
        Assert!(OidIsValid(updateTriggerOid) && OidIsValid(parentUpdTrigger));
        TriggerSetParentTrigger(
            trigrel,
            updateTriggerOid,
            parentUpdTrigger,
            RelationGetRelid(partition),
        );
    }

    /*
     * We updated this pg_constraint row above to set its parent; validating
     * it will cause its convalidated flag to change, so we need CCI here.  In
     * addition, we need it unconditionally for the rare case where the parent
     * table has *two* identical constraints; when reaching this function for
     * the second one, we must have made our changes visible, otherwise we
     * would try to attach both to this one.
     */
    CommandCounterIncrement();

    /* If validation is needed, put it in the queue now. */
    if queueValidation {
        let conrel: Relation;
        let confrelid: Oid;

        conrel = table_open(ConstraintRelationId as Oid, RowExclusiveLock);

        partcontup = SearchSysCache1(CONSTROID, ObjectIdGetDatum(partConstrOid));
        if !HeapTupleIsValid(partcontup) {
            elog!(
                ERROR,
                "cache lookup failed for constraint %u",
                partConstrOid
            );
        }

        confrelid = (*(GETSTRUCT(partcontup) as Form_pg_constraint)).confrelid;

        /* Use the same lock as for AT_ValidateConstraint */
        QueueFKConstraintValidation(
            wqueue,
            conrel,
            partition,
            confrelid,
            partcontup,
            ShareUpdateExclusiveLock,
        );
        ReleaseSysCache(partcontup);
        table_close(conrel, RowExclusiveLock);
    }
}

/*
 * RemoveInheritedConstraint
 *
 * Removes the constraint and its associated trigger from the specified
 * relation, which inherited the given constraint.
 */
unsafe fn RemoveInheritedConstraint(
    conrel: Relation,
    trigrel: Relation,
    conoid: Oid,
    conrelid: Oid,
) {
    let objs: *mut ObjectAddresses;
    let mut consttup: HeapTuple;
    let mut key = MaybeUninit::<ScanKeyData>::uninit();
    let scan: SysScanDesc;
    let mut trigtup: HeapTuple;

    ScanKeyInit(
        key.as_mut_ptr(),
        Anum_pg_constraint_conrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(conrelid),
    );

    scan = systable_beginscan(
        conrel,
        ConstraintRelidTypidNameIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr(),
    );
    objs = new_object_addresses();
    loop {
        consttup = systable_getnext(scan);
        if consttup.is_null() {
            break;
        }
        let conform: Form_pg_constraint = GETSTRUCT(consttup) as Form_pg_constraint;

        if (*conform).conparentid != conoid {
            continue;
        } else {
            /* uninitialized in the C; set by ObjectAddressSet */
            let mut addr: ObjectAddress = ObjectAddress {
                classId: 0,
                objectId: 0,
                objectSubId: 0,
            };
            let scan2: SysScanDesc;
            let mut key2 = MaybeUninit::<ScanKeyData>::uninit();
            let n: c_int; /* PG_USED_FOR_ASSERTS_ONLY */

            ObjectAddressSet(&raw mut addr, ConstraintRelationId as Oid, (*conform).oid);
            add_exact_object_address(&raw const addr, objs);

            /*
             * First we must delete the dependency record that binds the
             * constraint records together.
             */
            /* the long result is converted to int; the DependencyType to char */
            n = deleteDependencyRecordsForSpecific(
                ConstraintRelationId as Oid,
                (*conform).oid,
                DEPENDENCY_INTERNAL as c_char,
                ConstraintRelationId as Oid,
                conoid,
            ) as c_int;
            Assert!(n == 1); /* actually only one is expected */

            /*
             * Now search for the triggers for this constraint and set them up
             * for deletion too
             */
            ScanKeyInit(
                key2.as_mut_ptr(),
                Anum_pg_trigger_tgconstraint as AttrNumber,
                BTEqualStrategyNumber as StrategyNumber,
                F_OIDEQ as RegProcedure,
                ObjectIdGetDatum((*conform).oid),
            );
            scan2 = systable_beginscan(
                trigrel,
                TriggerConstraintIndexId as Oid,
                true,
                null_mut(),
                1,
                key2.as_mut_ptr(),
            );
            loop {
                trigtup = systable_getnext(scan2);
                if trigtup.is_null() {
                    break;
                }
                ObjectAddressSet(
                    &raw mut addr,
                    TriggerRelationId as Oid,
                    (*(GETSTRUCT(trigtup) as Form_pg_trigger)).oid,
                );
                add_exact_object_address(&raw const addr, objs);
            }
            systable_endscan(scan2);
        }
    }
    /* make the dependency deletions visible */
    CommandCounterIncrement();
    performMultipleDeletions(objs, DROP_RESTRICT, PERFORM_DELETION_INTERNAL);
    systable_endscan(scan);
}

/*
 * DropForeignKeyConstraintTriggers
 *
 * The subroutine for tryAttachPartitionForeignKey handles the deletion of
 * action triggers for the foreign key constraint.
 *
 * If valid confrelid and conrelid values are not provided, the respective
 * trigger check will be skipped, and the trigger will be considered for
 * removal.
 */
unsafe fn DropForeignKeyConstraintTriggers(
    trigrel: Relation,
    conoid: Oid,
    confrelid: Oid,
    conrelid: Oid,
) {
    let mut key = MaybeUninit::<ScanKeyData>::uninit();
    let scan: SysScanDesc;
    let mut trigtup: HeapTuple;

    ScanKeyInit(
        key.as_mut_ptr(),
        Anum_pg_trigger_tgconstraint as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(conoid),
    );
    scan = systable_beginscan(
        trigrel,
        TriggerConstraintIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr(),
    );
    loop {
        trigtup = systable_getnext(scan);
        if trigtup.is_null() {
            break;
        }
        let trgform: Form_pg_trigger = GETSTRUCT(trigtup) as Form_pg_trigger;
        /* uninitialized in the C; set by ObjectAddressSet */
        let mut trigger: ObjectAddress = ObjectAddress {
            classId: 0,
            objectId: 0,
            objectSubId: 0,
        };

        /* Invalid if trigger is not for a referential integrity constraint */
        if !OidIsValid((*trgform).tgconstrrelid) {
            continue;
        }
        if OidIsValid(conrelid) && (*trgform).tgconstrrelid != conrelid {
            continue;
        }
        if OidIsValid(confrelid) && (*trgform).tgrelid != confrelid {
            continue;
        }

        /* We should be dropping trigger related to foreign key constraint */
        Assert!(
            (*trgform).tgfoid == F_RI_FKEY_CHECK_INS as Oid
                || (*trgform).tgfoid == F_RI_FKEY_CHECK_UPD as Oid
                || (*trgform).tgfoid == F_RI_FKEY_CASCADE_DEL as Oid
                || (*trgform).tgfoid == F_RI_FKEY_CASCADE_UPD as Oid
                || (*trgform).tgfoid == F_RI_FKEY_RESTRICT_DEL as Oid
                || (*trgform).tgfoid == F_RI_FKEY_RESTRICT_UPD as Oid
                || (*trgform).tgfoid == F_RI_FKEY_SETNULL_DEL as Oid
                || (*trgform).tgfoid == F_RI_FKEY_SETNULL_UPD as Oid
                || (*trgform).tgfoid == F_RI_FKEY_SETDEFAULT_DEL as Oid
                || (*trgform).tgfoid == F_RI_FKEY_SETDEFAULT_UPD as Oid
                || (*trgform).tgfoid == F_RI_FKEY_NOACTION_DEL as Oid
                || (*trgform).tgfoid == F_RI_FKEY_NOACTION_UPD as Oid
        );

        /*
         * The constraint is originally set up to contain this trigger as an
         * implementation object, so there's a dependency record that links
         * the two; however, since the trigger is no longer needed, we remove
         * the dependency link in order to be able to drop the trigger while
         * keeping the constraint intact.
         */
        deleteDependencyRecordsFor(TriggerRelationId as Oid, (*trgform).oid, false);
        /* make dependency deletion visible to performDeletion */
        CommandCounterIncrement();
        ObjectAddressSet(&raw mut trigger, TriggerRelationId as Oid, (*trgform).oid);
        performDeletion(&raw const trigger, DROP_RESTRICT, 0);
        /* make trigger drop visible, in case the loop iterates */
        CommandCounterIncrement();
    }

    systable_endscan(scan);
}

/*
 * GetForeignKeyActionTriggers
 * 		Returns delete and update "action" triggers of the given relation
 * 		belonging to the given constraint
 */
unsafe fn GetForeignKeyActionTriggers(
    trigrel: Relation,
    conoid: Oid,
    confrelid: Oid,
    conrelid: Oid,
    deleteTriggerOid: *mut Oid,
    updateTriggerOid: *mut Oid,
) {
    pg_func!(GetForeignKeyActionTriggers);
    let mut key = MaybeUninit::<ScanKeyData>::uninit();
    let scan: SysScanDesc;
    let mut trigtup: HeapTuple;

    *updateTriggerOid = InvalidOid;
    *deleteTriggerOid = *updateTriggerOid;
    ScanKeyInit(
        key.as_mut_ptr(),
        Anum_pg_trigger_tgconstraint as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(conoid),
    );

    scan = systable_beginscan(
        trigrel,
        TriggerConstraintIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr(),
    );
    loop {
        trigtup = systable_getnext(scan);
        if trigtup.is_null() {
            break;
        }
        let trgform: Form_pg_trigger = GETSTRUCT(trigtup) as Form_pg_trigger;

        if (*trgform).tgconstrrelid != conrelid {
            continue;
        }
        if (*trgform).tgrelid != confrelid {
            continue;
        }
        /* Only ever look at "action" triggers on the PK side. */
        if RI_FKey_trigger_type((*trgform).tgfoid) != RI_TRIGGER_PK {
            continue;
        }
        if TRIGGER_FOR_DELETE((*trgform).tgtype as c_int) != 0 {
            Assert!(*deleteTriggerOid == InvalidOid);
            *deleteTriggerOid = (*trgform).oid;
        } else if TRIGGER_FOR_UPDATE((*trgform).tgtype as c_int) != 0 {
            Assert!(*updateTriggerOid == InvalidOid);
            *updateTriggerOid = (*trgform).oid;
        }
        /* #ifndef USE_ASSERT_CHECKING */
        if !ASSERT_CHECKING {
            /* In an assert-enabled build, continue looking to find duplicates */
            if OidIsValid(*deleteTriggerOid) && OidIsValid(*updateTriggerOid) {
                break;
            }
        }
    }

    if !OidIsValid(*deleteTriggerOid) {
        elog!(
            ERROR,
            "could not find ON DELETE action trigger of foreign key constraint %u",
            conoid
        );
    }
    if !OidIsValid(*updateTriggerOid) {
        elog!(
            ERROR,
            "could not find ON UPDATE action trigger of foreign key constraint %u",
            conoid
        );
    }

    systable_endscan(scan);
}

/*
 * GetForeignKeyCheckTriggers
 * 		Returns insert and update "check" triggers of the given relation
 * 		belonging to the given constraint
 */
unsafe fn GetForeignKeyCheckTriggers(
    trigrel: Relation,
    conoid: Oid,
    confrelid: Oid,
    conrelid: Oid,
    insertTriggerOid: *mut Oid,
    updateTriggerOid: *mut Oid,
) {
    pg_func!(GetForeignKeyCheckTriggers);
    let mut key = MaybeUninit::<ScanKeyData>::uninit();
    let scan: SysScanDesc;
    let mut trigtup: HeapTuple;

    *updateTriggerOid = InvalidOid;
    *insertTriggerOid = *updateTriggerOid;
    ScanKeyInit(
        key.as_mut_ptr(),
        Anum_pg_trigger_tgconstraint as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(conoid),
    );

    scan = systable_beginscan(
        trigrel,
        TriggerConstraintIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr(),
    );
    loop {
        trigtup = systable_getnext(scan);
        if trigtup.is_null() {
            break;
        }
        let trgform: Form_pg_trigger = GETSTRUCT(trigtup) as Form_pg_trigger;

        if (*trgform).tgconstrrelid != confrelid {
            continue;
        }
        if (*trgform).tgrelid != conrelid {
            continue;
        }
        /* Only ever look at "check" triggers on the FK side. */
        if RI_FKey_trigger_type((*trgform).tgfoid) != RI_TRIGGER_FK {
            continue;
        }
        if TRIGGER_FOR_INSERT((*trgform).tgtype as c_int) != 0 {
            Assert!(*insertTriggerOid == InvalidOid);
            *insertTriggerOid = (*trgform).oid;
        } else if TRIGGER_FOR_UPDATE((*trgform).tgtype as c_int) != 0 {
            Assert!(*updateTriggerOid == InvalidOid);
            *updateTriggerOid = (*trgform).oid;
        }
        /* #ifndef USE_ASSERT_CHECKING */
        if !ASSERT_CHECKING {
            /* In an assert-enabled build, continue looking to find duplicates. */
            if OidIsValid(*insertTriggerOid) && OidIsValid(*updateTriggerOid) {
                break;
            }
        }
    }

    if !OidIsValid(*insertTriggerOid) {
        elog!(
            ERROR,
            "could not find ON INSERT check triggers of foreign key constraint %u",
            conoid
        );
    }
    if !OidIsValid(*updateTriggerOid) {
        elog!(
            ERROR,
            "could not find ON UPDATE check triggers of foreign key constraint %u",
            conoid
        );
    }

    systable_endscan(scan);
}

/*
 * ALTER TABLE ALTER CONSTRAINT
 *
 * Update the attributes of a constraint.
 *
 * Currently works for Foreign Key, Check, and not null constraints.
 *
 * If the constraint is modified, returns its address; otherwise, return
 * InvalidObjectAddress.
 */
unsafe fn ATExecAlterConstraint(
    wqueue: *mut *mut List,
    rel: Relation,
    cmdcon: *mut ATAlterConstraint,
    recurse: bool,
    lockmode: LOCKMODE,
) -> ObjectAddress {
    pg_func!(ATExecAlterConstraint);
    let conrel: Relation;
    let tgrel: Relation;
    let scan: SysScanDesc;
    let mut skey = MaybeUninit::<[ScanKeyData; 3]>::uninit();
    let contuple: HeapTuple;
    let currcon: Form_pg_constraint;
    let mut address: ObjectAddress;

    /*
     * Disallow altering ONLY a partitioned table, as it would make no sense.
     * This is okay for legacy inheritance.
     */
    if (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char && !recurse {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TABLE_DEFINITION),
            errmsg!("constraint must be altered in child tables too"),
            errhint!("Do not specify the ONLY keyword.")
        );
    }

    conrel = table_open(ConstraintRelationId as Oid, RowExclusiveLock);
    tgrel = table_open(TriggerRelationId as Oid, RowExclusiveLock);

    /*
     * Find and check the target constraint
     */
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_constraint_conrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationGetRelid(rel)),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_constraint_contypid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(InvalidOid),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(2),
        Anum_pg_constraint_conname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        CStringGetDatum((*cmdcon).conname),
    );
    scan = systable_beginscan(
        conrel,
        ConstraintRelidTypidNameIndexId as Oid,
        true,
        null_mut(),
        3,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    /* There can be at most one matching row */
    contuple = systable_getnext(scan);
    if !HeapTupleIsValid(contuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "constraint \"%s\" of relation \"%s\" does not exist",
                (*cmdcon).conname,
                RelationGetRelationName(rel)
            )
        );
    }

    currcon = GETSTRUCT(contuple) as Form_pg_constraint;
    if (*cmdcon).alterDeferrability && (*currcon).contype != CONSTRAINT_FOREIGN as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "constraint \"%s\" of relation \"%s\" is not a foreign key constraint",
                (*cmdcon).conname,
                RelationGetRelationName(rel)
            )
        );
    }
    if (*cmdcon).alterEnforceability
        && ((*currcon).contype != CONSTRAINT_FOREIGN as c_char
            && (*currcon).contype != CONSTRAINT_CHECK as c_char)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "cannot alter enforceability of constraint \"%s\" of relation \"%s\"",
                (*cmdcon).conname,
                RelationGetRelationName(rel)
            ),
            errhint!("Only foreign key and check constraints can change enforceability.")
        );
    }
    if (*cmdcon).alterInheritability && (*currcon).contype != CONSTRAINT_NOTNULL as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "constraint \"%s\" of relation \"%s\" is not a not-null constraint",
                (*cmdcon).conname,
                RelationGetRelationName(rel)
            )
        );
    }
    if (*cmdcon).alterInheritability
        && (*cmdcon).noinherit
        && (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "not-null constraint \"%s\" on partitioned table \"%s\" cannot be NO INHERIT",
                (*cmdcon).conname,
                RelationGetRelationName(rel)
            )
        );
    }

    /* Refuse to modify inheritability of inherited constraints */
    if (*cmdcon).alterInheritability && (*cmdcon).noinherit && (*currcon).coninhcount > 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "cannot alter inherited constraint \"%s\" on relation \"%s\"",
                NameStr(&raw const (*currcon).conname),
                RelationGetRelationName(rel)
            )
        );
    }

    /*
     * If it's not the topmost constraint, raise an error.
     *
     * Altering a non-topmost constraint leaves some triggers untouched, since
     * they are not directly connected to this constraint; also, pg_dump would
     * ignore the deferrability status of the individual constraint, since it
     * only dumps topmost constraints.  Avoid these problems by refusing this
     * operation and telling the user to alter the parent constraint instead.
     */
    if OidIsValid((*currcon).conparentid) {
        let mut tp: HeapTuple;
        let mut parent: Oid = (*currcon).conparentid;
        let mut ancestorname: *mut c_char = null_mut();
        let mut ancestortable: *mut c_char = null_mut();

        /* Loop to find the topmost constraint */
        loop {
            tp = SearchSysCache1(CONSTROID, ObjectIdGetDatum(parent));
            if !HeapTupleIsValid(tp) {
                break;
            }
            let contup: Form_pg_constraint = GETSTRUCT(tp) as Form_pg_constraint;

            /* If no parent, this is the constraint we want */
            if !OidIsValid((*contup).conparentid) {
                ancestorname = pstrdup(NameStr(&raw const (*contup).conname));
                ancestortable = get_rel_name((*contup).conrelid);
                ReleaseSysCache(tp);
                break;
            }

            parent = (*contup).conparentid;
            ReleaseSysCache(tp);
        }

        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "cannot alter constraint \"%s\" on relation \"%s\"",
                (*cmdcon).conname,
                RelationGetRelationName(rel)
            ),
            if !ancestorname.is_null() && !ancestortable.is_null() {
                errdetail!(
                    "Constraint \"%s\" is derived from constraint \"%s\" of relation \"%s\".",
                    (*cmdcon).conname,
                    ancestorname,
                    ancestortable
                )
            } else {
                0
            },
            errhint!("You may alter the constraint it derives from instead.")
        );
    }

    address = InvalidObjectAddress;

    /*
     * Do the actual catalog work, and recurse if necessary.
     */
    if ATExecAlterConstraintInternal(
        wqueue, cmdcon, conrel, tgrel, rel, contuple, recurse, lockmode,
    ) {
        ObjectAddressSet(
            &raw mut address,
            ConstraintRelationId as Oid,
            (*currcon).oid,
        );
    }

    systable_endscan(scan);

    table_close(tgrel, RowExclusiveLock);
    table_close(conrel, RowExclusiveLock);

    address
}

/*
 * A subroutine of ATExecAlterConstraint that calls the respective routines for
 * altering constraint's enforceability, deferrability or inheritability.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn ATExecAlterConstraintInternal(
    wqueue: *mut *mut List,
    cmdcon: *mut ATAlterConstraint,
    conrel: Relation,
    tgrel: Relation,
    rel: Relation,
    contuple: HeapTuple,
    recurse: bool,
    lockmode: LOCKMODE,
) -> bool {
    let currcon: Form_pg_constraint;
    let mut changed: bool = false;
    let mut otherrelids: *mut List = NIL;

    currcon = GETSTRUCT(contuple) as Form_pg_constraint;

    /*
     * Do the catalog work for the enforceability or deferrability change,
     * recurse if necessary.
     *
     * Note that even if deferrability is requested to be altered along with
     * enforceability, we don't need to explicitly update multiple entries in
     * pg_trigger related to deferrability.
     *
     * Modifying foreign key enforceability involves either creating or
     * dropping the trigger, during which the deferrability setting will be
     * adjusted automatically.
     */
    if (*cmdcon).alterEnforceability {
        if (*currcon).contype == CONSTRAINT_FOREIGN as c_char {
            changed = ATExecAlterFKConstrEnforceability(
                wqueue,
                cmdcon,
                conrel,
                tgrel,
                (*currcon).conrelid,
                (*currcon).confrelid,
                contuple,
                lockmode,
                InvalidOid,
                InvalidOid,
                InvalidOid,
                InvalidOid,
            );
        } else if (*currcon).contype == CONSTRAINT_CHECK as c_char {
            changed = ATExecAlterCheckConstrEnforceability(
                wqueue, cmdcon, conrel, contuple, recurse, false, NIL, lockmode,
            );
        }
    } else if (*cmdcon).alterDeferrability
        && ATExecAlterConstrDeferrability(
            wqueue,
            cmdcon,
            conrel,
            tgrel,
            rel,
            contuple,
            recurse,
            &raw mut otherrelids,
            lockmode,
        )
    {
        /*
         * AlterConstrUpdateConstraintEntry already invalidated relcache for
         * the relations having the constraint itself; here we also invalidate
         * for relations that have any triggers that are part of the
         * constraint.
         */
        foreach_oid!(relid, relid__state, otherrelids, {
            CacheInvalidateRelcacheByRelid(relid);
        });

        changed = true;
    }

    /*
     * Do the catalog work for the inheritability change.
     */
    if (*cmdcon).alterInheritability
        && ATExecAlterConstrInheritability(wqueue, cmdcon, conrel, rel, contuple, lockmode)
    {
        changed = true;
    }

    changed
}

/*
 * Returns true if the foreign key constraint's enforceability is altered.
 *
 * Depending on whether the constraint is being set to ENFORCED or NOT
 * ENFORCED, it creates or drops the trigger accordingly.
 *
 * Note that we must recurse even when trying to change a constraint to not
 * enforced if it is already not enforced, in case descendant constraints
 * might be enforced and need to be changed to not enforced. Conversely, we
 * should do nothing if a constraint is being set to enforced and is already
 * enforced, as descendant constraints cannot be different in that case.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn ATExecAlterFKConstrEnforceability(
    wqueue: *mut *mut List,
    cmdcon: *mut ATAlterConstraint,
    conrel: Relation,
    tgrel: Relation,
    fkrelid: Oid,
    pkrelid: Oid,
    contuple: HeapTuple,
    lockmode: LOCKMODE,
    ReferencedParentDelTrigger: Oid,
    ReferencedParentUpdTrigger: Oid,
    ReferencingParentInsTrigger: Oid,
    ReferencingParentUpdTrigger: Oid,
) -> bool {
    let currcon: Form_pg_constraint;
    let conoid: Oid;
    let rel: Relation;
    let mut changed: bool = false;

    /* Since this function recurses, it could be driven to stack overflow */
    check_stack_depth();

    Assert!((*cmdcon).alterEnforceability);

    currcon = GETSTRUCT(contuple) as Form_pg_constraint;
    conoid = (*currcon).oid;

    /* Should be foreign key constraint */
    Assert!((*currcon).contype == CONSTRAINT_FOREIGN as c_char);

    rel = table_open((*currcon).conrelid, lockmode);

    if (*currcon).conenforced != (*cmdcon).is_enforced {
        AlterConstrUpdateConstraintEntry(cmdcon, conrel, contuple);
        changed = true;
    }

    /* Drop triggers */
    if !(*cmdcon).is_enforced {
        /*
         * When setting a constraint to NOT ENFORCED, the constraint triggers
         * need to be dropped. Therefore, we must process the child relations
         * first, followed by the parent, to account for dependencies.
         */
        if (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char
            || get_rel_relkind((*currcon).confrelid) == RELKIND_PARTITIONED_TABLE as c_char
        {
            AlterFKConstrEnforceabilityRecurse(
                wqueue, cmdcon, conrel, tgrel, fkrelid, pkrelid, contuple, lockmode, InvalidOid,
                InvalidOid, InvalidOid, InvalidOid,
            );
        }

        /* Drop all the triggers */
        DropForeignKeyConstraintTriggers(tgrel, conoid, InvalidOid, InvalidOid);
    } else if changed {
        /* Create triggers */
        let mut ReferencedDelTriggerOid: Oid = InvalidOid;
        let mut ReferencedUpdTriggerOid: Oid = InvalidOid;
        let mut ReferencingInsTriggerOid: Oid = InvalidOid;
        let mut ReferencingUpdTriggerOid: Oid = InvalidOid;

        /* Prepare the minimal information required for trigger creation. */
        let fkconstraint: *mut Constraint = makeNode::<Constraint>(T_Constraint);

        (*fkconstraint).conname = pstrdup(NameStr(&raw const (*currcon).conname));
        (*fkconstraint).fk_matchtype = (*currcon).confmatchtype;
        (*fkconstraint).fk_upd_action = (*currcon).confupdtype;
        (*fkconstraint).fk_del_action = (*currcon).confdeltype;
        (*fkconstraint).deferrable = (*currcon).condeferrable;
        (*fkconstraint).initdeferred = (*currcon).condeferred;

        /* Create referenced triggers */
        if (*currcon).conrelid == fkrelid {
            createForeignKeyActionTriggers(
                (*currcon).conrelid,
                (*currcon).confrelid,
                fkconstraint,
                conoid,
                (*currcon).conindid,
                ReferencedParentDelTrigger,
                ReferencedParentUpdTrigger,
                &raw mut ReferencedDelTriggerOid,
                &raw mut ReferencedUpdTriggerOid,
            );
        }

        /* Create referencing triggers */
        if (*currcon).confrelid == pkrelid {
            createForeignKeyCheckTriggers(
                (*currcon).conrelid,
                pkrelid,
                fkconstraint,
                conoid,
                (*currcon).conindid,
                ReferencingParentInsTrigger,
                ReferencingParentUpdTrigger,
                &raw mut ReferencingInsTriggerOid,
                &raw mut ReferencingUpdTriggerOid,
            );
        }

        /*
         * Tell Phase 3 to check that the constraint is satisfied by existing
         * rows.  Only applies to leaf partitions, and (for constraints that
         * reference a partitioned table) only if this is not one of the
         * pg_constraint rows that exist solely to support action triggers.
         */
        if (*(*rel).rd_rel).relkind == RELKIND_RELATION as c_char && (*currcon).confrelid == pkrelid
        {
            let tab: *mut AlteredTableInfo;
            let newcon: *mut NewConstraint;

            newcon = palloc0_object::<NewConstraint>();
            (*newcon).name = (*fkconstraint).conname;
            (*newcon).contype = CONSTR_FOREIGN;
            (*newcon).refrelid = (*currcon).confrelid;
            (*newcon).refindid = (*currcon).conindid;
            (*newcon).conid = (*currcon).oid;
            (*newcon).qual = fkconstraint as *mut Node;

            /* Find or create work queue entry for this table */
            tab = ATGetQueueEntry(wqueue, rel);
            (*tab).constraints = lappend((*tab).constraints, newcon.cast());
        }

        /*
         * If the table at either end of the constraint is partitioned, we
         * need to recurse and create triggers for each constraint that is a
         * child of this one.
         */
        if (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char
            || get_rel_relkind((*currcon).confrelid) == RELKIND_PARTITIONED_TABLE as c_char
        {
            AlterFKConstrEnforceabilityRecurse(
                wqueue,
                cmdcon,
                conrel,
                tgrel,
                fkrelid,
                pkrelid,
                contuple,
                lockmode,
                ReferencedDelTriggerOid,
                ReferencedUpdTriggerOid,
                ReferencingInsTriggerOid,
                ReferencingUpdTriggerOid,
            );
        }
    }

    table_close(rel, NoLock);

    changed
}

/*
 * Returns true if the CHECK constraint's enforceability is altered.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn ATExecAlterCheckConstrEnforceability(
    wqueue: *mut *mut List,
    cmdcon: *mut ATAlterConstraint,
    conrel: Relation,
    contuple: HeapTuple,
    recurse: bool,
    recursing: bool,
    mut changing_conids: *mut List,
    lockmode: LOCKMODE,
) -> bool {
    pg_func!(ATExecAlterCheckConstrEnforceability);
    let currcon: Form_pg_constraint;
    let rel: Relation;
    let mut changed: bool = false;
    let mut children: *mut List = NIL;
    let mut target_enforced: bool = (*cmdcon).is_enforced;
    let mut enforced_parentoid: Oid = InvalidOid;

    /* Since this function recurses, it could be driven to stack overflow */
    check_stack_depth();

    Assert!((*cmdcon).alterEnforceability);

    currcon = GETSTRUCT(contuple) as Form_pg_constraint;

    Assert!((*currcon).contype == CONSTRAINT_CHECK as c_char);

    /*
     * Parent relation already locked by caller, children will be locked by
     * find_all_inheritors. So NoLock is fine here.
     */
    rel = table_open((*currcon).conrelid, NoLock);

    /*
     * When setting a constraint to NOT ENFORCED, check whether any matching
     * parent constraint remains ENFORCED and is not part of this ALTER.
     *
     * For a direct ALTER of an inherited constraint, reject the command,
     * because the child cannot be weakened while its parent remains enforced.
     *
     * During recursion, another parent outside this ALTER may still enforce
     * the same constraint in a regular inheritance hierarchy. In that case,
     * keep the child constraint ENFORCED so that its merged enforceability
     * still reflects the remaining enforced parent. Partitions do not need
     * this recursive parent check because a partition can have only one
     * direct parent.
     */
    if !(*cmdcon).is_enforced
        && (!recursing || !(*(*rel).rd_rel).relispartition)
        && ATCheckCheckConstrHasEnforcedParent(
            conrel,
            rel,
            contuple,
            changing_conids,
            &raw mut enforced_parentoid,
        )
    {
        if !recursing {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "cannot mark inherited constraint \"%s\" as %s",
                    NameStr(&raw const (*currcon).conname),
                    c"NOT ENFORCED".as_ptr()
                ),
                errdetail!(
                    "The matching constraint on parent table \"%s\" is %s.",
                    get_rel_name(enforced_parentoid),
                    c"ENFORCED".as_ptr()
                )
            );
        }

        target_enforced = true;
    }

    /*
     * The constraint is about to be marked validated, so a descendant that is
     * enforced but not yet valid conflicts with it, as in ALTER TABLE ...
     * INHERIT.
     */
    if recursing && (*cmdcon).is_enforced && (*currcon).conenforced && !(*currcon).convalidated {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "constraint \"%s\" conflicts with NOT VALID constraint on child table \"%s\"",
                NameStr(&raw const (*currcon).conname),
                RelationGetRelationName(rel)
            ),
            errhint!(
                "You may need to use %s on table \"%s\" first.",
                c"ALTER TABLE ... VALIDATE CONSTRAINT".as_ptr(),
                RelationGetRelationName(rel)
            )
        );
    }

    /*
     * Update to the merged enforceability if needed. This may differ from the
     * requested enforceability when another matching parent constraint
     * remains enforced.
     */
    if (*currcon).conenforced != target_enforced {
        let mut updatecon: ATAlterConstraint = *cmdcon;

        updatecon.is_enforced = target_enforced;
        AlterConstrUpdateConstraintEntry(&raw mut updatecon, conrel, contuple);
        changed = true;
    }

    /*
     * Note that we must recurse even when trying to change a check constraint
     * to not enforced if it is already not enforced, in case descendant
     * constraints might be enforced and need to be changed to not enforced,
     * unless they still inherit an enforced constraint from another parent.
     * Conversely, we should do nothing if a constraint is being set to
     * enforced and is already enforced, as descendant constraints cannot be
     * different in that case.
     */
    if !(*cmdcon).is_enforced || changed {
        /*
         * If we're recursing, the parent has already done this, so skip it.
         * Also, if the constraint is a NO INHERIT constraint, we shouldn't
         * try to look for it in the children.
         */
        if !recursing && !(*currcon).connoinherit {
            Assert!(changing_conids == NIL);

            children = find_all_inheritors(RelationGetRelid(rel), lockmode, null_mut());

            /*
             * When setting NOT ENFORCED, build the set of equivalent CHECK
             * constraints that this command will attempt to change before
             * visiting descendants. The root itself has already been checked
             * above.
             */
            if !(*cmdcon).is_enforced {
                changing_conids = list_make1_oid((*currcon).oid);
            }

            foreach_oid!(childoid, childoid__state, children, {
                if childoid == RelationGetRelid(rel) {
                    continue;
                }

                /*
                 * If we are told not to recurse, there had better not be any
                 * child tables, because we can't change constraint
                 * enforceability on the parent unless we have changed
                 * enforceability for all child.
                 */
                if !recurse {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                        errmsg!("constraint must be altered on child tables too"),
                        errhint!("Do not specify the ONLY keyword.")
                    );
                }

                /*
                 * It is sufficient to look up the constraint by name here.
                 * Supported DDL ensures that inheritable CHECK constraints
                 * with the same name have equivalent definitions when they
                 * are propagated to children or when inheritance is
                 * established.  All descendants returned by
                 * find_all_inheritors must have this constraint: inherited
                 * CHECK constraints propagate to all children at
                 * inheritance-link creation time and cannot be dropped
                 * independently on child tables.
                 */
                if !(*cmdcon).is_enforced {
                    changing_conids = list_append_unique_oid(
                        changing_conids,
                        get_relation_constraint_oid(childoid, (*cmdcon).conname, false),
                    );
                }
            });
        }

        foreach_oid!(childoid, childoid__state, children, {
            if childoid == RelationGetRelid(rel) {
                continue;
            }

            AlterCheckConstrEnforceabilityRecurse(
                wqueue,
                cmdcon,
                conrel,
                childoid,
                false,
                true,
                changing_conids,
                lockmode,
            );
        });
    }

    /*
     * Tell Phase 3 to check that the constraint is satisfied by existing
     * rows. We only need do this when altering the constraint from NOT
     * ENFORCED to ENFORCED.
     */
    if (*(*rel).rd_rel).relkind == RELKIND_RELATION as c_char
        && !(*currcon).conenforced
        && target_enforced
    {
        let tab: *mut AlteredTableInfo;
        let newcon: *mut NewConstraint;
        let val: Datum;
        let conbin: *mut c_char;

        newcon = palloc0_object::<NewConstraint>();
        (*newcon).name = pstrdup(NameStr(&raw const (*currcon).conname));
        (*newcon).contype = CONSTR_CHECK;

        val = SysCacheGetAttrNotNull(CONSTROID, contuple, Anum_pg_constraint_conbin as AttrNumber);
        conbin = TextDatumGetCString(val);
        (*newcon).qual = expand_generated_columns_in_expr(stringToNode(conbin).cast(), rel, 1);

        /* Find or create work queue entry for this table */
        tab = ATGetQueueEntry(wqueue, rel);
        (*tab).constraints = lappend((*tab).constraints, newcon.cast());
    }

    table_close(rel, NoLock);

    changed
}

/*
 * Invokes ATExecAlterCheckConstrEnforceability for each CHECK constraint that
 * is a child of the specified constraint.
 *
 * We rely on the parent and child tables having identical CHECK constraint
 * names to retrieve the child's pg_constraint tuple.
 *
 * The arguments to this function have the same meaning as the arguments to
 * ATExecAlterCheckConstrEnforceability.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn AlterCheckConstrEnforceabilityRecurse(
    wqueue: *mut *mut List,
    cmdcon: *mut ATAlterConstraint,
    conrel: Relation,
    conrelid: Oid,
    recurse: bool,
    recursing: bool,
    changing_conids: *mut List,
    lockmode: LOCKMODE,
) {
    pg_func!(AlterCheckConstrEnforceabilityRecurse);
    let pscan: SysScanDesc;
    let childtup: HeapTuple;
    let mut skey = MaybeUninit::<[ScanKeyData; 3]>::uninit();

    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_constraint_conrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(conrelid),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_constraint_contypid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(InvalidOid),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(2),
        Anum_pg_constraint_conname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        CStringGetDatum((*cmdcon).conname),
    );

    pscan = systable_beginscan(
        conrel,
        ConstraintRelidTypidNameIndexId as Oid,
        true,
        null_mut(),
        3,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    childtup = systable_getnext(pscan);
    if !HeapTupleIsValid(childtup) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "constraint \"%s\" of relation \"%s\" does not exist",
                (*cmdcon).conname,
                get_rel_name(conrelid)
            )
        );
    }

    ATExecAlterCheckConstrEnforceability(
        wqueue,
        cmdcon,
        conrel,
        childtup,
        recurse,
        recursing,
        changing_conids,
        lockmode,
    );

    systable_endscan(pscan);
}

/*
 * When setting an inherited CHECK constraint to NOT ENFORCED, look for a
 * matching parent constraint that remains ENFORCED and is not part of the same
 * ALTER.
 */
unsafe fn ATCheckCheckConstrHasEnforcedParent(
    conrel: Relation,
    rel: Relation,
    contuple: HeapTuple,
    changing_conids: *mut List,
    enforced_parentoid: *mut Oid,
) -> bool {
    pg_func!(ATCheckCheckConstrHasEnforcedParent);
    let currcon: Form_pg_constraint;
    let inhrel: Relation;
    let scan: SysScanDesc;
    let mut skey = MaybeUninit::<ScanKeyData>::uninit();
    let mut inheritsTuple: HeapTuple;

    /* Since this function recurses, it could be driven to stack overflow */
    check_stack_depth();

    currcon = GETSTRUCT(contuple) as Form_pg_constraint;
    Assert!((*currcon).contype == CONSTRAINT_CHECK as c_char);

    if (*currcon).coninhcount <= 0 {
        return false;
    }

    inhrel = table_open(InheritsRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        skey.as_mut_ptr(),
        Anum_pg_inherits_inhrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationGetRelid(rel)),
    );
    scan = systable_beginscan(
        inhrel,
        InheritsRelidSeqnoIndexId as Oid,
        true,
        null_mut(),
        1,
        skey.as_mut_ptr(),
    );

    loop {
        inheritsTuple = systable_getnext(scan);
        if !HeapTupleIsValid(inheritsTuple) {
            break;
        }
        let parentoid: Oid;
        let mut parentrel: Relation = null_mut();
        let pscan: SysScanDesc;
        let mut pkey = MaybeUninit::<[ScanKeyData; 3]>::uninit();
        let mut parenttup: HeapTuple;

        parentoid = (*(GETSTRUCT(inheritsTuple) as Form_pg_inherits)).inhparent;

        ScanKeyInit(
            pkey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
            Anum_pg_constraint_conrelid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(parentoid),
        );
        ScanKeyInit(
            pkey.as_mut_ptr().cast::<ScanKeyData>().offset(1),
            Anum_pg_constraint_contypid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(InvalidOid),
        );
        ScanKeyInit(
            pkey.as_mut_ptr().cast::<ScanKeyData>().offset(2),
            Anum_pg_constraint_conname as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_NAMEEQ as RegProcedure,
            NameGetDatum(&raw const (*currcon).conname),
        );

        pscan = systable_beginscan(
            conrel,
            ConstraintRelidTypidNameIndexId as Oid,
            true,
            null_mut(),
            3,
            pkey.as_mut_ptr().cast::<ScanKeyData>(),
        );

        /*
         * ConstraintRelidTypidNameIndexId is unique on (conrelid, contypid,
         * conname), so this loop body executes at most once per parent.
         */
        loop {
            parenttup = systable_getnext(pscan);
            if !HeapTupleIsValid(parenttup) {
                break;
            }
            let parentcon: Form_pg_constraint;

            parentcon = GETSTRUCT(parenttup) as Form_pg_constraint;

            if (*parentcon).contype != CONSTRAINT_CHECK as c_char
                || (*parentcon).connoinherit
                || !(*parentcon).conenforced
            {
                continue;
            }

            if !constraints_equivalent(parenttup, contuple, RelationGetDescr(conrel)) {
                elog!(
                    ERROR,
                    "child table \"%s\" has different definition for check constraint \"%s\"",
                    RelationGetRelationName(rel),
                    NameStr(&raw const (*parentcon).conname)
                );
            }

            /*
             * A parent listed in changing_conids is being changed by the same
             * ALTER, but it may not have been updated yet.  For regular
             * inheritance, recurse upward to check whether an equivalent
             * enforced parent outside the ALTER will make it remain enforced.
             * Partitions cannot have multiple parents, so they do not need
             * this check.
             */
            if !(*(*rel).rd_rel).relispartition
                && list_member_oid(changing_conids, (*parentcon).oid)
            {
                let mut parent_enforced_parentoid: Oid = InvalidOid;

                if parentrel.is_null() {
                    parentrel = table_open(parentoid, NoLock);
                }

                if !ATCheckCheckConstrHasEnforcedParent(
                    conrel,
                    parentrel,
                    parenttup,
                    changing_conids,
                    &raw mut parent_enforced_parentoid,
                ) {
                    continue;
                }
            }

            *enforced_parentoid = parentoid;
            if !parentrel.is_null() {
                table_close(parentrel, NoLock);
            }
            systable_endscan(pscan);
            systable_endscan(scan);
            table_close(inhrel, AccessShareLock);
            return true;
        }

        if !parentrel.is_null() {
            table_close(parentrel, NoLock);
        }
        systable_endscan(pscan);
    }

    systable_endscan(scan);
    table_close(inhrel, AccessShareLock);

    false
}

/*
 * Returns true if the constraint's deferrability is altered.
 *
 * *otherrelids is appended OIDs of relations containing affected triggers.
 *
 * Note that we must recurse even when the values are correct, in case
 * indirect descendants have had their constraints altered locally.
 * (This could be avoided if we forbade altering constraints in partitions
 * but existing releases don't do that.)
 */
#[allow(clippy::too_many_arguments)]
unsafe fn ATExecAlterConstrDeferrability(
    wqueue: *mut *mut List,
    cmdcon: *mut ATAlterConstraint,
    conrel: Relation,
    tgrel: Relation,
    rel: Relation,
    contuple: HeapTuple,
    recurse: bool,
    otherrelids: *mut *mut List,
    lockmode: LOCKMODE,
) -> bool {
    let currcon: Form_pg_constraint;
    let refrelid: Oid;
    let mut changed: bool = false;

    /* since this function recurses, it could be driven to stack overflow */
    check_stack_depth();

    Assert!((*cmdcon).alterDeferrability);

    currcon = GETSTRUCT(contuple) as Form_pg_constraint;
    refrelid = (*currcon).confrelid;

    /* Should be foreign key constraint */
    Assert!((*currcon).contype == CONSTRAINT_FOREIGN as c_char);

    /*
     * If called to modify a constraint that's already in the desired state,
     * silently do nothing.
     */
    if (*currcon).condeferrable != (*cmdcon).deferrable
        || (*currcon).condeferred != (*cmdcon).initdeferred
    {
        AlterConstrUpdateConstraintEntry(cmdcon, conrel, contuple);
        changed = true;

        /*
         * Now we need to update the multiple entries in pg_trigger that
         * implement the constraint.
         */
        AlterConstrTriggerDeferrability(
            (*currcon).oid,
            tgrel,
            rel,
            (*cmdcon).deferrable,
            (*cmdcon).initdeferred,
            otherrelids,
        );
    }

    /*
     * If the table at either end of the constraint is partitioned, we need to
     * handle every constraint that is a child of this one.
     */
    if recurse
        && changed
        && ((*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char
            || get_rel_relkind(refrelid) == RELKIND_PARTITIONED_TABLE as c_char)
    {
        AlterConstrDeferrabilityRecurse(
            wqueue,
            cmdcon,
            conrel,
            tgrel,
            rel,
            contuple,
            recurse,
            otherrelids,
            lockmode,
        );
    }

    changed
}

/*
 * Returns true if the constraint's inheritability is altered.
 */
unsafe fn ATExecAlterConstrInheritability(
    wqueue: *mut *mut List,
    cmdcon: *mut ATAlterConstraint,
    conrel: Relation,
    rel: Relation,
    contuple: HeapTuple,
    lockmode: LOCKMODE,
) -> bool {
    pg_func!(ATExecAlterConstrInheritability);
    let currcon: Form_pg_constraint;
    let colNum: AttrNumber;
    let colName: *mut c_char;
    let children: *mut List;

    Assert!((*cmdcon).alterInheritability);

    currcon = GETSTRUCT(contuple) as Form_pg_constraint;

    /* The current implementation only works for NOT NULL constraints */
    Assert!((*currcon).contype == CONSTRAINT_NOTNULL as c_char);

    /*
     * If called to modify a constraint that's already in the desired state,
     * silently do nothing.
     */
    if (*cmdcon).noinherit == (*currcon).connoinherit {
        return false;
    }

    AlterConstrUpdateConstraintEntry(cmdcon, conrel, contuple);
    CommandCounterIncrement();

    /* Fetch the column number and name */
    colNum = extractNotNullColumn(contuple);
    colName = get_attname((*currcon).conrelid, colNum, false);

    /*
     * Propagate the change to children.  For this subcommand type we don't
     * recursively affect children, just the immediate level.
     */
    children = find_inheritance_children(RelationGetRelid(rel), lockmode);
    foreach_oid!(childoid, childoid__state, children, {
        let addr: ObjectAddress;

        if (*cmdcon).noinherit {
            let childtup: HeapTuple;
            let childcon: Form_pg_constraint;

            childtup = findNotNullConstraint(childoid, colName);
            if childtup.is_null() {
                elog!(
                    ERROR,
                    "cache lookup failed for not-null constraint on column \"%s\" of relation %u",
                    colName,
                    childoid
                );
            }
            childcon = GETSTRUCT(childtup) as Form_pg_constraint;
            Assert!((*childcon).coninhcount > 0);
            /* int16 data; the Assert above holds only in assert-enabled builds */
            (*childcon).coninhcount = (*childcon).coninhcount.wrapping_sub(1);
            (*childcon).conislocal = true;
            CatalogTupleUpdate(conrel, &raw const (*childtup).t_self, childtup);
            heap_freetuple(childtup);
        } else {
            let childrel: Relation = table_open(childoid, NoLock);

            addr = ATExecSetNotNull(
                wqueue,
                childrel,
                NameStr(&raw const (*currcon).conname),
                colName,
                true,
                true,
                lockmode,
            );
            if OidIsValid(addr.objectId) {
                CommandCounterIncrement();
            }
            table_close(childrel, NoLock);
        }
    });

    true
}

/*
 * A subroutine of ATExecAlterConstrDeferrability that updated constraint
 * trigger's deferrability.
 *
 * The arguments to this function have the same meaning as the arguments to
 * ATExecAlterConstrDeferrability.
 */
unsafe fn AlterConstrTriggerDeferrability(
    conoid: Oid,
    tgrel: Relation,
    rel: Relation,
    deferrable: bool,
    initdeferred: bool,
    otherrelids: *mut *mut List,
) {
    let mut tgtuple: HeapTuple;
    let mut tgkey = MaybeUninit::<ScanKeyData>::uninit();
    let tgscan: SysScanDesc;

    ScanKeyInit(
        tgkey.as_mut_ptr(),
        Anum_pg_trigger_tgconstraint as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(conoid),
    );
    tgscan = systable_beginscan(
        tgrel,
        TriggerConstraintIndexId as Oid,
        true,
        null_mut(),
        1,
        tgkey.as_mut_ptr(),
    );
    loop {
        tgtuple = systable_getnext(tgscan);
        if !HeapTupleIsValid(tgtuple) {
            break;
        }
        let tgform: Form_pg_trigger = GETSTRUCT(tgtuple) as Form_pg_trigger;
        let copy_tg: Form_pg_trigger;
        let tgCopyTuple: HeapTuple;

        /*
         * Remember OIDs of other relation(s) involved in FK constraint.
         * (Note: it's likely that we could skip forcing a relcache inval for
         * other rels that don't have a trigger whose properties change, but
         * let's be conservative.)
         */
        if (*tgform).tgrelid != RelationGetRelid(rel) {
            *otherrelids = list_append_unique_oid(*otherrelids, (*tgform).tgrelid);
        }

        /*
         * Update enable status and deferrability of RI_FKey_noaction_del,
         * RI_FKey_noaction_upd, RI_FKey_check_ins and RI_FKey_check_upd
         * triggers, but not others; see createForeignKeyActionTriggers and
         * CreateFKCheckTrigger.
         */
        if (*tgform).tgfoid != F_RI_FKEY_NOACTION_DEL as Oid
            && (*tgform).tgfoid != F_RI_FKEY_NOACTION_UPD as Oid
            && (*tgform).tgfoid != F_RI_FKEY_CHECK_INS as Oid
            && (*tgform).tgfoid != F_RI_FKEY_CHECK_UPD as Oid
        {
            continue;
        }

        tgCopyTuple = heap_copytuple(tgtuple);
        copy_tg = GETSTRUCT(tgCopyTuple) as Form_pg_trigger;

        (*copy_tg).tgdeferrable = deferrable;
        (*copy_tg).tginitdeferred = initdeferred;
        CatalogTupleUpdate(tgrel, &raw const (*tgCopyTuple).t_self, tgCopyTuple);

        InvokeObjectPostAlterHook(TriggerRelationId as Oid, (*tgform).oid, 0);

        heap_freetuple(tgCopyTuple);
    }

    systable_endscan(tgscan);
}

/*
 * Invokes ATExecAlterFKConstrEnforceability for each foreign key constraint
 * that is a child of the specified constraint.
 *
 * Note that this doesn't handle recursion the normal way, viz. by scanning the
 * list of child relations and recursing; instead it uses the conparentid
 * relationships.  This may need to be reconsidered.
 *
 * The arguments to this function have the same meaning as the arguments to
 * ATExecAlterFKConstrEnforceability.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn AlterFKConstrEnforceabilityRecurse(
    wqueue: *mut *mut List,
    cmdcon: *mut ATAlterConstraint,
    conrel: Relation,
    tgrel: Relation,
    fkrelid: Oid,
    pkrelid: Oid,
    contuple: HeapTuple,
    lockmode: LOCKMODE,
    ReferencedParentDelTrigger: Oid,
    ReferencedParentUpdTrigger: Oid,
    ReferencingParentInsTrigger: Oid,
    ReferencingParentUpdTrigger: Oid,
) {
    let currcon: Form_pg_constraint;
    let conoid: Oid;
    let mut pkey = MaybeUninit::<ScanKeyData>::uninit();
    let pscan: SysScanDesc;
    let mut childtup: HeapTuple;

    currcon = GETSTRUCT(contuple) as Form_pg_constraint;
    conoid = (*currcon).oid;

    ScanKeyInit(
        pkey.as_mut_ptr(),
        Anum_pg_constraint_conparentid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(conoid),
    );

    pscan = systable_beginscan(
        conrel,
        ConstraintParentIndexId as Oid,
        true,
        null_mut(),
        1,
        pkey.as_mut_ptr(),
    );

    loop {
        childtup = systable_getnext(pscan);
        if !HeapTupleIsValid(childtup) {
            break;
        }
        ATExecAlterFKConstrEnforceability(
            wqueue,
            cmdcon,
            conrel,
            tgrel,
            fkrelid,
            pkrelid,
            childtup,
            lockmode,
            ReferencedParentDelTrigger,
            ReferencedParentUpdTrigger,
            ReferencingParentInsTrigger,
            ReferencingParentUpdTrigger,
        );
    }

    systable_endscan(pscan);
}

/*
 * Invokes ATExecAlterConstrDeferrability for each constraint that is a child of
 * the specified constraint.
 *
 * Note that this doesn't handle recursion the normal way, viz. by scanning the
 * list of child relations and recursing; instead it uses the conparentid
 * relationships.  This may need to be reconsidered.
 *
 * The arguments to this function have the same meaning as the arguments to
 * ATExecAlterConstrDeferrability.
 */
#[allow(clippy::too_many_arguments)]
#[allow(unused_variables)] /* rel is unused in the C too */
unsafe fn AlterConstrDeferrabilityRecurse(
    wqueue: *mut *mut List,
    cmdcon: *mut ATAlterConstraint,
    conrel: Relation,
    tgrel: Relation,
    rel: Relation,
    contuple: HeapTuple,
    recurse: bool,
    otherrelids: *mut *mut List,
    lockmode: LOCKMODE,
) {
    let currcon: Form_pg_constraint;
    let conoid: Oid;
    let mut pkey = MaybeUninit::<ScanKeyData>::uninit();
    let pscan: SysScanDesc;
    let mut childtup: HeapTuple;

    currcon = GETSTRUCT(contuple) as Form_pg_constraint;
    conoid = (*currcon).oid;

    ScanKeyInit(
        pkey.as_mut_ptr(),
        Anum_pg_constraint_conparentid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(conoid),
    );

    pscan = systable_beginscan(
        conrel,
        ConstraintParentIndexId as Oid,
        true,
        null_mut(),
        1,
        pkey.as_mut_ptr(),
    );

    loop {
        childtup = systable_getnext(pscan);
        if !HeapTupleIsValid(childtup) {
            break;
        }
        let childcon: Form_pg_constraint = GETSTRUCT(childtup) as Form_pg_constraint;
        let childrel: Relation;

        childrel = table_open((*childcon).conrelid, lockmode);

        ATExecAlterConstrDeferrability(
            wqueue,
            cmdcon,
            conrel,
            tgrel,
            childrel,
            childtup,
            recurse,
            otherrelids,
            lockmode,
        );
        table_close(childrel, NoLock);
    }

    systable_endscan(pscan);
}

/*
 * Update the constraint entry for the given ATAlterConstraint command, and
 * invoke the appropriate hooks.
 */
unsafe fn AlterConstrUpdateConstraintEntry(
    cmdcon: *mut ATAlterConstraint,
    conrel: Relation,
    contuple: HeapTuple,
) {
    let copyTuple: HeapTuple;
    let copy_con: Form_pg_constraint;

    Assert!(
        (*cmdcon).alterEnforceability
            || (*cmdcon).alterDeferrability
            || (*cmdcon).alterInheritability
    );

    copyTuple = heap_copytuple(contuple);
    copy_con = GETSTRUCT(copyTuple) as Form_pg_constraint;

    if (*cmdcon).alterEnforceability {
        (*copy_con).conenforced = (*cmdcon).is_enforced;

        /*
         * NB: The convalidated status is irrelevant when the constraint is
         * set to NOT ENFORCED, but for consistency, it should still be set
         * appropriately. Similarly, if the constraint is later changed to
         * ENFORCED, validation will be performed during phase 3, so it makes
         * sense to mark it as valid in that case.
         */
        (*copy_con).convalidated = (*cmdcon).is_enforced;
    }
    if (*cmdcon).alterDeferrability {
        (*copy_con).condeferrable = (*cmdcon).deferrable;
        (*copy_con).condeferred = (*cmdcon).initdeferred;
    }
    if (*cmdcon).alterInheritability {
        (*copy_con).connoinherit = (*cmdcon).noinherit;
    }

    CatalogTupleUpdate(conrel, &raw const (*copyTuple).t_self, copyTuple);
    InvokeObjectPostAlterHook(ConstraintRelationId as Oid, (*copy_con).oid, 0);

    /* Make new constraint flags visible to others */
    CacheInvalidateRelcacheByRelid((*copy_con).conrelid);

    heap_freetuple(copyTuple);
}

/*
 * ALTER TABLE VALIDATE CONSTRAINT
 *
 * XXX The reason we handle recursion here rather than at Phase 1 is because
 * there's no good way to skip recursing when handling foreign keys: there is
 * no need to lock children in that case, yet we wouldn't be able to avoid
 * doing so at that level.
 *
 * Return value is the address of the validated constraint.  If the constraint
 * was already validated, InvalidObjectAddress is returned.
 */
unsafe fn ATExecValidateConstraint(
    wqueue: *mut *mut List,
    rel: Relation,
    constrName: *mut c_char,
    recurse: bool,
    recursing: bool,
    lockmode: LOCKMODE,
) -> ObjectAddress {
    pg_func!(ATExecValidateConstraint);
    let conrel: Relation;
    let scan: SysScanDesc;
    let mut skey = MaybeUninit::<[ScanKeyData; 3]>::uninit();
    let tuple: HeapTuple;
    let con: Form_pg_constraint;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    conrel = table_open(ConstraintRelationId as Oid, RowExclusiveLock);

    /*
     * Find and check the target constraint
     */
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_constraint_conrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationGetRelid(rel)),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_constraint_contypid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(InvalidOid),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(2),
        Anum_pg_constraint_conname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        CStringGetDatum(constrName),
    );
    scan = systable_beginscan(
        conrel,
        ConstraintRelidTypidNameIndexId as Oid,
        true,
        null_mut(),
        3,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    /* There can be at most one matching row */
    tuple = systable_getnext(scan);
    if !HeapTupleIsValid(tuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "constraint \"%s\" of relation \"%s\" does not exist",
                constrName,
                RelationGetRelationName(rel)
            )
        );
    }

    con = GETSTRUCT(tuple) as Form_pg_constraint;
    if (*con).contype != CONSTRAINT_FOREIGN as c_char
        && (*con).contype != CONSTRAINT_CHECK as c_char
        && (*con).contype != CONSTRAINT_NOTNULL as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "cannot validate constraint \"%s\" of relation \"%s\"",
                constrName,
                RelationGetRelationName(rel)
            ),
            errdetail!("This operation is not supported for this type of constraint.")
        );
    }

    if !(*con).conenforced {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("cannot validate NOT ENFORCED constraint")
        );
    }

    if !(*con).convalidated {
        if (*con).contype == CONSTRAINT_FOREIGN as c_char {
            QueueFKConstraintValidation(wqueue, conrel, rel, (*con).confrelid, tuple, lockmode);
        } else if (*con).contype == CONSTRAINT_CHECK as c_char {
            QueueCheckConstraintValidation(
                wqueue, conrel, rel, constrName, tuple, recurse, recursing, lockmode,
            );
        } else if (*con).contype == CONSTRAINT_NOTNULL as c_char {
            QueueNNConstraintValidation(wqueue, conrel, rel, tuple, recurse, recursing, lockmode);
        }

        ObjectAddressSet(&raw mut address, ConstraintRelationId as Oid, (*con).oid);
    } else {
        address = InvalidObjectAddress; /* already validated */
    }

    systable_endscan(scan);

    table_close(conrel, RowExclusiveLock);

    address
}

/*
 * QueueFKConstraintValidation
 *
 * Add an entry to the wqueue to validate the given foreign key constraint in
 * Phase 3 and update the convalidated field in the pg_constraint catalog
 * for the specified relation and all its children.
 */
unsafe fn QueueFKConstraintValidation(
    wqueue: *mut *mut List,
    conrel: Relation,
    fkrel: Relation,
    pkrelid: Oid,
    contuple: HeapTuple,
    lockmode: LOCKMODE,
) {
    let con: Form_pg_constraint;
    let tab: *mut AlteredTableInfo;
    let copyTuple: HeapTuple;
    let copy_con: Form_pg_constraint;

    /* since this function recurses, it could be driven to stack overflow */
    check_stack_depth();

    con = GETSTRUCT(contuple) as Form_pg_constraint;
    Assert!((*con).contype == CONSTRAINT_FOREIGN as c_char);
    Assert!(!(*con).convalidated);

    /*
     * Add the validation to phase 3's queue; not needed for partitioned
     * tables themselves, only for their partitions.
     *
     * When the referenced table (pkrelid) is partitioned, the referencing
     * table (fkrel) has one pg_constraint row pointing to each partition
     * thereof.  These rows are there only to support action triggers and no
     * table scan is needed, therefore skip this for them as well.
     */
    if (*(*fkrel).rd_rel).relkind == RELKIND_RELATION as c_char && (*con).confrelid == pkrelid {
        let newcon: *mut NewConstraint;
        let fkconstraint: *mut Constraint;

        /* Queue validation for phase 3 */
        fkconstraint = makeNode::<Constraint>(T_Constraint);
        /* for now this is all we need */
        (*fkconstraint).conname = pstrdup(NameStr(&raw const (*con).conname));

        newcon = palloc0_object::<NewConstraint>();
        (*newcon).name = (*fkconstraint).conname;
        (*newcon).contype = CONSTR_FOREIGN;
        (*newcon).refrelid = (*con).confrelid;
        (*newcon).refindid = (*con).conindid;
        (*newcon).conid = (*con).oid;
        (*newcon).qual = fkconstraint as *mut Node;

        /* Find or create work queue entry for this table */
        tab = ATGetQueueEntry(wqueue, fkrel);
        (*tab).constraints = lappend((*tab).constraints, newcon.cast());
    }

    /*
     * If the table at either end of the constraint is partitioned, we need to
     * recurse and handle every unvalidated constraint that is a child of this
     * constraint.
     */
    if (*(*fkrel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char
        || get_rel_relkind((*con).confrelid) == RELKIND_PARTITIONED_TABLE as c_char
    {
        let mut pkey = MaybeUninit::<ScanKeyData>::uninit();
        let pscan: SysScanDesc;
        let mut childtup: HeapTuple;

        ScanKeyInit(
            pkey.as_mut_ptr(),
            Anum_pg_constraint_conparentid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum((*con).oid),
        );

        pscan = systable_beginscan(
            conrel,
            ConstraintParentIndexId as Oid,
            true,
            null_mut(),
            1,
            pkey.as_mut_ptr(),
        );

        loop {
            childtup = systable_getnext(pscan);
            if !HeapTupleIsValid(childtup) {
                break;
            }
            let childcon: Form_pg_constraint;
            let childrel: Relation;

            childcon = GETSTRUCT(childtup) as Form_pg_constraint;

            /*
             * If the child constraint has already been validated, no further
             * action is required for it or its descendants, as they are all
             * valid.
             */
            if (*childcon).convalidated {
                continue;
            }

            childrel = table_open((*childcon).conrelid, lockmode);

            /*
             * NB: Note that pkrelid should be passed as-is during recursion,
             * as it is required to identify the root referenced table.
             */
            QueueFKConstraintValidation(wqueue, conrel, childrel, pkrelid, childtup, lockmode);
            table_close(childrel, NoLock);
        }

        systable_endscan(pscan);
    }

    /*
     * Now mark the pg_constraint row as validated (even if we didn't check,
     * notably the ones for partitions on the referenced side).
     *
     * We rely on transaction abort to roll back this change if phase 3
     * ultimately finds violating rows.  This is a bit ugly.
     */
    copyTuple = heap_copytuple(contuple);
    copy_con = GETSTRUCT(copyTuple) as Form_pg_constraint;
    (*copy_con).convalidated = true;
    CatalogTupleUpdate(conrel, &raw const (*copyTuple).t_self, copyTuple);

    InvokeObjectPostAlterHook(ConstraintRelationId as Oid, (*con).oid, 0);

    heap_freetuple(copyTuple);
}

/*
 * QueueCheckConstraintValidation
 *
 * Add an entry to the wqueue to validate the given check constraint in Phase 3
 * and update the convalidated field in the pg_constraint catalog for the
 * specified relation and all its inheriting children.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn QueueCheckConstraintValidation(
    wqueue: *mut *mut List,
    conrel: Relation,
    rel: Relation,
    constrName: *mut c_char,
    contuple: HeapTuple,
    recurse: bool,
    recursing: bool,
    lockmode: LOCKMODE,
) {
    pg_func!(QueueCheckConstraintValidation);
    let con: Form_pg_constraint;
    let tab: *mut AlteredTableInfo;
    let copyTuple: HeapTuple;
    let copy_con: Form_pg_constraint;

    let mut children: *mut List = NIL;
    let mut child: *mut ListCell;
    let newcon: *mut NewConstraint;
    let val: Datum;
    let conbin: *mut c_char;

    con = GETSTRUCT(contuple) as Form_pg_constraint;
    Assert!((*con).contype == CONSTRAINT_CHECK as c_char);

    /*
     * If we're recursing, the parent has already done this, so skip it. Also,
     * if the constraint is a NO INHERIT constraint, we shouldn't try to look
     * for it in the children.
     */
    if !recursing && !(*con).connoinherit {
        children = find_all_inheritors(RelationGetRelid(rel), lockmode, null_mut());
    }

    /*
     * For CHECK constraints, we must ensure that we only mark the constraint
     * as validated on the parent if it's already validated on the children.
     *
     * We recurse before validating on the parent, to reduce risk of
     * deadlocks.
     */
    foreach!(child, children, {
        let childoid: Oid = lfirst_oid(child);
        let childrel: Relation;

        if childoid == RelationGetRelid(rel) {
            continue;
        }

        /*
         * If we are told not to recurse, there had better not be any child
         * tables, because we can't mark the constraint on the parent valid
         * unless it is valid for all child tables.
         */
        if !recurse {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!("constraint must be validated on child tables too")
            );
        }

        /* find_all_inheritors already got lock */
        childrel = table_open(childoid, NoLock);

        ATExecValidateConstraint(wqueue, childrel, constrName, false, true, lockmode);
        table_close(childrel, NoLock);
    });

    /* Queue validation for phase 3 */
    newcon = palloc0_object::<NewConstraint>();
    (*newcon).name = constrName;
    (*newcon).contype = CONSTR_CHECK;
    (*newcon).refrelid = InvalidOid;
    (*newcon).refindid = InvalidOid;
    (*newcon).conid = (*con).oid;

    val = SysCacheGetAttrNotNull(CONSTROID, contuple, Anum_pg_constraint_conbin as AttrNumber);
    conbin = TextDatumGetCString(val);
    (*newcon).qual = expand_generated_columns_in_expr(stringToNode(conbin).cast(), rel, 1);

    /* Find or create work queue entry for this table */
    tab = ATGetQueueEntry(wqueue, rel);
    (*tab).constraints = lappend((*tab).constraints, newcon.cast());

    /*
     * Invalidate relcache so that others see the new validated constraint.
     */
    CacheInvalidateRelcache(rel);

    /*
     * Now update the catalog, while we have the door open.
     */
    copyTuple = heap_copytuple(contuple);
    copy_con = GETSTRUCT(copyTuple) as Form_pg_constraint;
    (*copy_con).convalidated = true;
    CatalogTupleUpdate(conrel, &raw const (*copyTuple).t_self, copyTuple);

    InvokeObjectPostAlterHook(ConstraintRelationId as Oid, (*con).oid, 0);

    heap_freetuple(copyTuple);
}

/*
 * QueueNNConstraintValidation
 *
 * Add an entry to the wqueue to validate the given not-null constraint in
 * Phase 3 and update the convalidated field in the pg_constraint catalog for
 * the specified relation and all its inheriting children.
 */
unsafe fn QueueNNConstraintValidation(
    wqueue: *mut *mut List,
    conrel: Relation,
    rel: Relation,
    contuple: HeapTuple,
    recurse: bool,
    recursing: bool,
    lockmode: LOCKMODE,
) {
    pg_func!(QueueNNConstraintValidation);
    let con: Form_pg_constraint;
    let tab: *mut AlteredTableInfo;
    let copyTuple: HeapTuple;
    let copy_con: Form_pg_constraint;
    let mut children: *mut List = NIL;
    let attnum: AttrNumber;
    let colname: *mut c_char;

    con = GETSTRUCT(contuple) as Form_pg_constraint;
    Assert!((*con).contype == CONSTRAINT_NOTNULL as c_char);

    attnum = extractNotNullColumn(contuple);

    /*
     * If we're recursing, we've already done this for parent, so skip it.
     * Also, if the constraint is a NO INHERIT constraint, we shouldn't try to
     * look for it in the children.
     *
     * We recurse before validating on the parent, to reduce risk of
     * deadlocks.
     */
    if !recursing && !(*con).connoinherit {
        children = find_all_inheritors(RelationGetRelid(rel), lockmode, null_mut());
    }

    colname = get_attname(RelationGetRelid(rel), attnum, false);
    foreach_oid!(childoid, childoid__state, children, {
        let childrel: Relation;
        let contup: HeapTuple;
        let childcon: Form_pg_constraint;
        let conname: *mut c_char;

        if childoid == RelationGetRelid(rel) {
            continue;
        }

        /*
         * If we are told not to recurse, there had better not be any child
         * tables, because we can't mark the constraint on the parent valid
         * unless it is valid for all child tables.
         */
        if !recurse {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!("constraint must be validated on child tables too")
            );
        }

        /*
         * The column on child might have a different attnum, so search by
         * column name.
         */
        contup = findNotNullConstraint(childoid, colname);
        if contup.is_null() {
            elog!(
                ERROR,
                "cache lookup failed for not-null constraint on column \"%s\" of relation \"%s\"",
                colname,
                get_rel_name(childoid)
            );
        }
        childcon = GETSTRUCT(contup) as Form_pg_constraint;
        if (*childcon).convalidated {
            continue;
        }

        /* find_all_inheritors already got lock */
        childrel = table_open(childoid, NoLock);
        conname = pstrdup(NameStr(&raw const (*childcon).conname));

        /* XXX improve ATExecValidateConstraint API to avoid double search */
        ATExecValidateConstraint(wqueue, childrel, conname, false, true, lockmode);
        table_close(childrel, NoLock);
    });

    /* Set attnotnull appropriately without queueing another validation */
    set_attnotnull(null_mut(), rel, attnum, false);

    tab = ATGetQueueEntry(wqueue, rel);
    (*tab).verify_new_notnull = true;

    /*
     * Invalidate relcache so that others see the new validated constraint.
     */
    CacheInvalidateRelcache(rel);

    /*
     * Now update the catalogs, while we have the door open.
     */
    copyTuple = heap_copytuple(contuple);
    copy_con = GETSTRUCT(copyTuple) as Form_pg_constraint;
    (*copy_con).convalidated = true;
    CatalogTupleUpdate(conrel, &raw const (*copyTuple).t_self, copyTuple);

    InvokeObjectPostAlterHook(ConstraintRelationId as Oid, (*con).oid, 0);

    heap_freetuple(copyTuple);
}

/*
 * transformColumnNameList - transform list of column names
 *
 * Lookup each name and return its attnum and, optionally, type and collation
 * OIDs
 *
 * Note: the name of this function suggests that it's general-purpose,
 * but actually it's only used to look up names appearing in foreign-key
 * clauses.  The error messages would need work to use it in other cases,
 * and perhaps the validity checks as well.
 */
unsafe fn transformColumnNameList(
    relId: Oid,
    colList: *mut List,
    attnums: *mut int16,
    atttypids: *mut Oid,
    attcollids: *mut Oid,
) -> c_int {
    pg_func!(transformColumnNameList);
    let mut l: *mut ListCell;
    let mut attnum: c_int;

    attnum = 0;
    foreach!(l, colList, {
        let attname: *mut c_char = strVal(*lfirst(l));
        let atttuple: HeapTuple;
        let attform: Form_pg_attribute;

        atttuple = SearchSysCacheAttName(relId, attname);
        if !HeapTupleIsValid(atttuple) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                errmsg!(
                    "column \"%s\" referenced in foreign key constraint does not exist",
                    attname
                )
            );
        }
        attform = GETSTRUCT(atttuple) as Form_pg_attribute;
        if (*attform).attnum < 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("system columns cannot be used in foreign keys")
            );
        }
        if attnum >= INDEX_MAX_KEYS {
            ereport!(
                ERROR,
                errcode(ERRCODE_TOO_MANY_COLUMNS),
                errmsg!(
                    "cannot have more than %d keys in a foreign key",
                    INDEX_MAX_KEYS
                )
            );
        }
        *attnums.add(attnum as usize) = (*attform).attnum;
        if !atttypids.is_null() {
            *atttypids.add(attnum as usize) = (*attform).atttypid;
        }
        if !attcollids.is_null() {
            *attcollids.add(attnum as usize) = (*attform).attcollation;
        }
        ReleaseSysCache(atttuple);
        /* bounded by the INDEX_MAX_KEYS test above */
        attnum += 1;
    });

    attnum
}

/*
 * transformFkeyGetPrimaryKey -
 *
 *	Look up the names, attnums, types, and collations of the primary key attributes
 *	for the pkrel.  Also return the index OID and index opclasses of the
 *	index supporting the primary key.  Also return whether the index has
 *	WITHOUT OVERLAPS.
 *
 *	All parameters except pkrel are output parameters.  Also, the function
 *	return value is the number of attributes in the primary key.
 *
 *	Used when the column list in the REFERENCES specification is omitted.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn transformFkeyGetPrimaryKey(
    pkrel: Relation,
    indexOid: *mut Oid,
    attnamelist: *mut *mut List,
    attnums: *mut int16,
    atttypids: *mut Oid,
    attcollids: *mut Oid,
    opclasses: *mut Oid,
    pk_has_without_overlaps: *mut bool,
) -> c_int {
    pg_func!(transformFkeyGetPrimaryKey);
    let indexoidlist: *mut List;
    let mut indexoidscan: *mut ListCell;
    let mut indexTuple: HeapTuple = null_mut();
    let mut indexStruct: Form_pg_index = null_mut();
    let indclassDatum: Datum;
    let indclass: *mut oidvector;
    let mut i: c_int;

    /*
     * Get the list of index OIDs for the table from the relcache, and look up
     * each one in the pg_index syscache until we find one marked primary key
     * (hopefully there isn't more than one such).  Insist it's valid, too.
     */
    *indexOid = InvalidOid;

    indexoidlist = RelationGetIndexList(pkrel);

    foreach!(indexoidscan, indexoidlist, {
        let indexoid: Oid = lfirst_oid(indexoidscan);

        indexTuple = SearchSysCache1(INDEXRELID, ObjectIdGetDatum(indexoid));
        if !HeapTupleIsValid(indexTuple) {
            elog!(ERROR, "cache lookup failed for index %u", indexoid);
        }
        indexStruct = GETSTRUCT(indexTuple) as Form_pg_index;
        if (*indexStruct).indisprimary && (*indexStruct).indisvalid {
            /*
             * Refuse to use a deferrable primary key.  This is per SQL spec,
             * and there would be a lot of interesting semantic problems if we
             * tried to allow it.
             */
            if !(*indexStruct).indimmediate {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                    errmsg!(
                        "cannot use a deferrable primary key for referenced table \"%s\"",
                        RelationGetRelationName(pkrel)
                    )
                );
            }

            *indexOid = indexoid;
            break;
        }
        ReleaseSysCache(indexTuple);
    });

    list_free(indexoidlist);

    /*
     * Check that we found it
     */
    if !OidIsValid(*indexOid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "there is no primary key for referenced table \"%s\"",
                RelationGetRelationName(pkrel)
            )
        );
    }

    /* Must get indclass the hard way */
    indclassDatum =
        SysCacheGetAttrNotNull(INDEXRELID, indexTuple, Anum_pg_index_indclass as AttrNumber);
    indclass = DatumGetPointer(indclassDatum) as *mut oidvector;

    /*
     * Now build the list of PK attributes from the indkey definition (we
     * assume a primary key cannot have expressional elements)
     */
    *attnamelist = NIL;
    i = 0;
    while i < (*indexStruct).indnkeyatts as c_int {
        let pkattno: c_int = *(&raw const (*indexStruct).indkey.values)
            .cast::<int16>()
            .add(i as usize) as c_int;

        *attnums.add(i as usize) = pkattno as int16;
        *atttypids.add(i as usize) = attnumTypeId(pkrel, pkattno);
        *attcollids.add(i as usize) = attnumCollationId(pkrel, pkattno);
        *opclasses.add(i as usize) = *(&raw const (*indclass).values)
            .cast::<Oid>()
            .add(i as usize);
        *attnamelist = lappend(
            *attnamelist,
            makeString(pstrdup(NameStr(attnumAttName(pkrel, pkattno)))).cast(),
        );
        i += 1;
    }

    *pk_has_without_overlaps = (*indexStruct).indisexclusion;

    ReleaseSysCache(indexTuple);

    i
}

/*
 * transformFkeyCheckAttrs -
 *
 *	Validate that the 'attnums' columns in the 'pkrel' relation are valid to
 *	reference as part of a foreign key constraint.
 *
 *	Returns the OID of the unique index supporting the constraint and
 *	populates the caller-provided 'opclasses' array with the opclasses
 *	associated with the index columns.  Also sets whether the index
 *	uses WITHOUT OVERLAPS.
 *
 *	Raises an ERROR on validation failure.
 */
unsafe fn transformFkeyCheckAttrs(
    pkrel: Relation,
    numattrs: c_int,
    attnums: *mut int16,
    with_period: bool,
    opclasses: *mut Oid,
    pk_has_without_overlaps: *mut bool,
) -> Oid {
    pg_func!(transformFkeyCheckAttrs);
    let mut indexoid: Oid = InvalidOid;
    let mut found: bool = false;
    let mut found_deferrable: bool = false;
    let indexoidlist: *mut List;
    let mut indexoidscan: *mut ListCell;
    let mut i: c_int;
    let mut j: c_int;

    /*
     * Reject duplicate appearances of columns in the referenced-columns list.
     * Such a case is forbidden by the SQL standard, and even if we thought it
     * useful to allow it, there would be ambiguity about how to match the
     * list to unique indexes (in particular, it'd be unclear which index
     * opclass goes with which FK column).
     */
    i = 0;
    while i < numattrs {
        j = i + 1;
        while j < numattrs {
            if *attnums.add(i as usize) == *attnums.add(j as usize) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_FOREIGN_KEY),
                    errmsg!("foreign key referenced-columns list must not contain duplicates")
                );
            }
            j += 1;
        }
        i += 1;
    }

    /*
     * Get the list of index OIDs for the table from the relcache, and look up
     * each one in the pg_index syscache, and match unique indexes to the list
     * of attnums we are given.
     */
    indexoidlist = RelationGetIndexList(pkrel);

    foreach!(indexoidscan, indexoidlist, {
        let indexTuple: HeapTuple;
        let indexStruct: Form_pg_index;

        indexoid = lfirst_oid(indexoidscan);
        indexTuple = SearchSysCache1(INDEXRELID, ObjectIdGetDatum(indexoid));
        if !HeapTupleIsValid(indexTuple) {
            elog!(ERROR, "cache lookup failed for index %u", indexoid);
        }
        indexStruct = GETSTRUCT(indexTuple) as Form_pg_index;

        /*
         * Must have the right number of columns; must be unique (or if
         * temporal then exclusion instead) and not a partial index; forget it
         * if there are any expressions, too. Invalid indexes are out as well.
         */
        if (*indexStruct).indnkeyatts as c_int == numattrs
            && (if with_period {
                (*indexStruct).indisexclusion
            } else {
                (*indexStruct).indisunique
            })
            && (*indexStruct).indisvalid
            && heap_attisnull(indexTuple, Anum_pg_index_indpred as c_int, null_mut())
            && heap_attisnull(indexTuple, Anum_pg_index_indexprs as c_int, null_mut())
        {
            let indclassDatum: Datum;
            let indclass: *mut oidvector;

            /* Must get indclass the hard way */
            indclassDatum = SysCacheGetAttrNotNull(
                INDEXRELID,
                indexTuple,
                Anum_pg_index_indclass as AttrNumber,
            );
            indclass = DatumGetPointer(indclassDatum) as *mut oidvector;

            /*
             * The given attnum list may match the index columns in any order.
             * Check for a match, and extract the appropriate opclasses while
             * we're at it.
             *
             * We know that attnums[] is duplicate-free per the test at the
             * start of this function, and we checked above that the number of
             * index columns agrees, so if we find a match for each attnums[]
             * entry then we must have a one-to-one match in some order.
             */
            i = 0;
            while i < numattrs {
                found = false;
                j = 0;
                while j < numattrs {
                    if *attnums.add(i as usize)
                        == *(&raw const (*indexStruct).indkey.values)
                            .cast::<int16>()
                            .add(j as usize)
                    {
                        *opclasses.add(i as usize) = *(&raw const (*indclass).values)
                            .cast::<Oid>()
                            .add(j as usize);
                        found = true;
                        break;
                    }
                    j += 1;
                }
                if !found {
                    break;
                }
                i += 1;
            }
            /* The last attribute in the index must be the PERIOD FK part */
            if found && with_period {
                /* numattrs is at least 1 here: found is set only inside the loop */
                let periodattnum: int16 = *attnums.add((numattrs - 1) as usize);

                found = periodattnum
                    == *(&raw const (*indexStruct).indkey.values)
                        .cast::<int16>()
                        .add((numattrs - 1) as usize);
            }

            /*
             * Refuse to use a deferrable unique/primary key.  This is per SQL
             * spec, and there would be a lot of interesting semantic problems
             * if we tried to allow it.
             */
            if found && !(*indexStruct).indimmediate {
                /*
                 * Remember that we found an otherwise matching index, so that
                 * we can generate a more appropriate error message.
                 */
                found_deferrable = true;
                found = false;
            }

            /* We need to know whether the index has WITHOUT OVERLAPS */
            if found {
                *pk_has_without_overlaps = (*indexStruct).indisexclusion;
            }
        }
        ReleaseSysCache(indexTuple);
        if found {
            break;
        }
    });

    if !found {
        if found_deferrable {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "cannot use a deferrable unique constraint for referenced table \"%s\"",
                    RelationGetRelationName(pkrel)
                )
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FOREIGN_KEY),
                errmsg!(
                    "there is no unique constraint matching given keys for referenced table \"%s\"",
                    RelationGetRelationName(pkrel)
                )
            );
        }
    }

    list_free(indexoidlist);

    indexoid
}

/*
 * findFkeyCast -
 *
 *	Wrapper around find_coercion_pathway() for ATAddForeignKeyConstraint().
 *	Caller has equal regard for binary coercibility and for an exact match.
 */
unsafe fn findFkeyCast(targetTypeId: Oid, sourceTypeId: Oid, funcid: *mut Oid) -> CoercionPathType {
    pg_func!(findFkeyCast);
    let ret: CoercionPathType;

    if targetTypeId == sourceTypeId {
        ret = COERCION_PATH_RELABELTYPE;
        *funcid = InvalidOid;
    } else {
        ret = find_coercion_pathway(targetTypeId, sourceTypeId, COERCION_IMPLICIT, funcid);
        if ret == COERCION_PATH_NONE {
            /* A previously-relied-upon cast is now gone. */
            elog!(
                ERROR,
                "could not find cast from %u to %u",
                sourceTypeId,
                targetTypeId
            );
        }
    }

    ret
}

/*
 * Permissions checks on the referenced table for ADD FOREIGN KEY
 *
 * Note: we have already checked that the user owns the referencing table,
 * else we'd have failed much earlier; no additional checks are needed for it.
 */
unsafe fn checkFkeyPermissions(rel: Relation, attnums: *mut int16, natts: c_int) {
    let roleid: Oid = GetUserId();
    let mut aclresult: AclResult;
    let mut i: c_int;

    /* Okay if we have relation-level REFERENCES permission */
    aclresult = pg_class_aclcheck(RelationGetRelid(rel), roleid, ACL_REFERENCES as AclMode);
    if aclresult == ACLCHECK_OK {
        return;
    }
    /* Else we must have REFERENCES on each column */
    i = 0;
    while i < natts {
        aclresult = pg_attribute_aclcheck(
            RelationGetRelid(rel),
            *attnums.add(i as usize),
            roleid,
            ACL_REFERENCES as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error(
                aclresult,
                get_relkind_objtype((*(*rel).rd_rel).relkind),
                RelationGetRelationName(rel),
            );
        }
        i += 1;
    }
}

/*
 * Scan the existing rows in a table to verify they meet a proposed FK
 * constraint.
 *
 * Caller must have opened and locked both relations appropriately.
 */
unsafe fn validateForeignKeyConstraint(
    conname: *mut c_char,
    rel: Relation,
    pkrel: Relation,
    pkindOid: Oid,
    constraintOid: Oid,
    hasperiod: bool,
) {
    pg_func!(validateForeignKeyConstraint);
    let slot: *mut TupleTableSlot;
    let scan: TableScanDesc;
    /* Trigger trig = {0}; */
    let mut trig: Trigger = core::mem::zeroed();
    let snapshot: Snapshot;
    let oldcxt: MemoryContext;
    let perTupCxt: MemoryContext;

    ereport!(
        DEBUG1,
        errmsg_internal!("validating foreign key constraint \"%s\"", conname)
    );

    /*
     * Build a trigger call structure; we'll need it either way.
     */
    trig.tgoid = InvalidOid;
    trig.tgname = conname;
    trig.tgenabled = TRIGGER_FIRES_ON_ORIGIN as c_char;
    trig.tgisinternal = true;
    trig.tgconstrrelid = RelationGetRelid(pkrel);
    trig.tgconstrindid = pkindOid;
    trig.tgconstraint = constraintOid;
    trig.tgdeferrable = false;
    trig.tginitdeferred = false;
    /* we needn't fill in remaining fields */

    /*
     * See if we can do it with a single LEFT JOIN query.  A false result
     * indicates we must proceed with the fire-the-trigger method. We can't do
     * a LEFT JOIN for temporal FKs yet, but we can once we support temporal
     * left joins.
     */
    if !hasperiod && RI_Initial_Check(&raw mut trig, rel, pkrel) {
        return;
    }

    /*
     * Scan through each tuple, calling RI_FKey_check_ins (insert trigger) as
     * if that tuple had just been inserted.  If any of those fail, it should
     * ereport(ERROR) and that's that.
     */
    snapshot = RegisterSnapshot(GetLatestSnapshot());
    slot = table_slot_create(rel, null_mut());
    scan = table_beginscan(rel, snapshot, 0, null_mut(), SO_NONE as uint32);
    perTupCxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"validateForeignKeyConstraint",
        /* ALLOCSET_SMALL_SIZES */
        ALLOCSET_SMALL_MINSIZE as Size,
        ALLOCSET_SMALL_INITSIZE as Size,
        ALLOCSET_SMALL_MAXSIZE as Size,
    );
    oldcxt = MemoryContextSwitchTo(perTupCxt);

    while table_scan_getnextslot(scan, ForwardScanDirection, slot) {
        LOCAL_FCINFO!(fcinfo, 0);
        /* TriggerData trigdata = {0}; */
        let mut trigdata: TriggerData = core::mem::zeroed();

        CHECK_FOR_INTERRUPTS();

        /*
         * Make a call to the trigger function
         *
         * No parameters are passed, but we do set a context
         */
        /* MemSet(fcinfo, 0, SizeForFunctionCallInfo(0)); */
        memset(fcinfo.cast::<c_void>(), 0, SizeForFunctionCallInfo(0));

        /*
         * We assume RI_FKey_check_ins won't look at flinfo...
         */
        trigdata.type_ = T_TriggerData;
        trigdata.tg_event = (TRIGGER_EVENT_INSERT | TRIGGER_EVENT_ROW) as TriggerEvent;
        trigdata.tg_relation = rel;
        trigdata.tg_trigtuple = ExecFetchSlotHeapTuple(slot, false, null_mut());
        trigdata.tg_trigslot = slot;
        trigdata.tg_trigger = &raw mut trig;

        (*fcinfo).context = (&raw mut trigdata).cast::<Node>();

        RI_FKey_check_ins(fcinfo);

        MemoryContextReset(perTupCxt);
    }

    MemoryContextSwitchTo(oldcxt);
    MemoryContextDelete(perTupCxt);
    table_endscan(scan);
    UnregisterSnapshot(snapshot);
    ExecDropSingleTupleTableSlot(slot);
}

/*
 * CreateFKCheckTrigger
 *		Creates the insert (on_insert=true) or update "check" trigger that
 *		implements a given foreign key
 *
 * Returns the OID of the so created trigger.
 */
unsafe fn CreateFKCheckTrigger(
    myRelOid: Oid,
    refRelOid: Oid,
    fkconstraint: *mut Constraint,
    constraintOid: Oid,
    indexOid: Oid,
    parentTrigOid: Oid,
    on_insert: bool,
) -> Oid {
    let trigAddress: ObjectAddress;
    let fk_trigger: *mut CreateTrigStmt;

    /*
     * Note: for a self-referential FK (referencing and referenced tables are
     * the same), it is important that the ON UPDATE action fires before the
     * CHECK action, since both triggers will fire on the same row during an
     * UPDATE event; otherwise the CHECK trigger will be checking a non-final
     * state of the row.  Triggers fire in name order, so we ensure this by
     * using names like "RI_ConstraintTrigger_a_NNNN" for the action triggers
     * and "RI_ConstraintTrigger_c_NNNN" for the check triggers.
     */
    fk_trigger = makeNode::<CreateTrigStmt>(T_CreateTrigStmt);
    (*fk_trigger).replace = false;
    (*fk_trigger).isconstraint = true;
    (*fk_trigger).trigname = c"RI_ConstraintTrigger_c".as_ptr().cast_mut();
    (*fk_trigger).relation = null_mut();

    /* Either ON INSERT or ON UPDATE */
    if on_insert {
        (*fk_trigger).funcname = SystemFuncName(c"RI_FKey_check_ins".as_ptr().cast_mut());
        (*fk_trigger).events = TRIGGER_TYPE_INSERT as int16;
    } else {
        (*fk_trigger).funcname = SystemFuncName(c"RI_FKey_check_upd".as_ptr().cast_mut());
        (*fk_trigger).events = TRIGGER_TYPE_UPDATE as int16;
    }

    (*fk_trigger).args = NIL;
    (*fk_trigger).row = true;
    (*fk_trigger).timing = TRIGGER_TYPE_AFTER as int16;
    (*fk_trigger).columns = NIL;
    (*fk_trigger).whenClause = null_mut();
    (*fk_trigger).transitionRels = NIL;
    (*fk_trigger).deferrable = (*fkconstraint).deferrable;
    (*fk_trigger).initdeferred = (*fkconstraint).initdeferred;
    (*fk_trigger).constrrel = null_mut();

    trigAddress = CreateTrigger(
        fk_trigger,
        null(),
        myRelOid,
        refRelOid,
        constraintOid,
        indexOid,
        InvalidOid,
        parentTrigOid,
        null_mut(),
        true,
        false,
    );

    /* Make changes-so-far visible */
    CommandCounterIncrement();

    trigAddress.objectId
}

/*
 * createForeignKeyActionTriggers
 *		Create the referenced-side "action" triggers that implement a foreign
 *		key.
 *
 * Returns the OIDs of the so created triggers in *deleteTrigOid and
 * *updateTrigOid.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn createForeignKeyActionTriggers(
    myRelOid: Oid,
    refRelOid: Oid,
    fkconstraint: *mut Constraint,
    constraintOid: Oid,
    indexOid: Oid,
    parentDelTrigger: Oid,
    parentUpdTrigger: Oid,
    deleteTrigOid: *mut Oid,
    updateTrigOid: *mut Oid,
) {
    pg_func!(createForeignKeyActionTriggers);
    let mut fk_trigger: *mut CreateTrigStmt;
    let mut trigAddress: ObjectAddress;

    /*
     * Build and execute a CREATE CONSTRAINT TRIGGER statement for the ON
     * DELETE action on the referenced table.
     */
    fk_trigger = makeNode::<CreateTrigStmt>(T_CreateTrigStmt);
    (*fk_trigger).replace = false;
    (*fk_trigger).isconstraint = true;
    (*fk_trigger).trigname = c"RI_ConstraintTrigger_a".as_ptr().cast_mut();
    (*fk_trigger).relation = null_mut();
    (*fk_trigger).args = NIL;
    (*fk_trigger).row = true;
    (*fk_trigger).timing = TRIGGER_TYPE_AFTER as int16;
    (*fk_trigger).events = TRIGGER_TYPE_DELETE as int16;
    (*fk_trigger).columns = NIL;
    (*fk_trigger).whenClause = null_mut();
    (*fk_trigger).transitionRels = NIL;
    (*fk_trigger).constrrel = null_mut();

    match (*fkconstraint).fk_del_action as u8 {
        FKCONSTR_ACTION_NOACTION => {
            (*fk_trigger).deferrable = (*fkconstraint).deferrable;
            (*fk_trigger).initdeferred = (*fkconstraint).initdeferred;
            (*fk_trigger).funcname = SystemFuncName(c"RI_FKey_noaction_del".as_ptr().cast_mut());
        }
        FKCONSTR_ACTION_RESTRICT => {
            (*fk_trigger).deferrable = false;
            (*fk_trigger).initdeferred = false;
            (*fk_trigger).funcname = SystemFuncName(c"RI_FKey_restrict_del".as_ptr().cast_mut());
        }
        FKCONSTR_ACTION_CASCADE => {
            (*fk_trigger).deferrable = false;
            (*fk_trigger).initdeferred = false;
            (*fk_trigger).funcname = SystemFuncName(c"RI_FKey_cascade_del".as_ptr().cast_mut());
        }
        FKCONSTR_ACTION_SETNULL => {
            (*fk_trigger).deferrable = false;
            (*fk_trigger).initdeferred = false;
            (*fk_trigger).funcname = SystemFuncName(c"RI_FKey_setnull_del".as_ptr().cast_mut());
        }
        FKCONSTR_ACTION_SETDEFAULT => {
            (*fk_trigger).deferrable = false;
            (*fk_trigger).initdeferred = false;
            (*fk_trigger).funcname = SystemFuncName(c"RI_FKey_setdefault_del".as_ptr().cast_mut());
        }
        _ => {
            elog!(
                ERROR,
                "unrecognized FK action type: %d",
                (*fkconstraint).fk_del_action as c_int
            );
        }
    }

    trigAddress = CreateTrigger(
        fk_trigger,
        null(),
        refRelOid,
        myRelOid,
        constraintOid,
        indexOid,
        InvalidOid,
        parentDelTrigger,
        null_mut(),
        true,
        false,
    );
    if !deleteTrigOid.is_null() {
        *deleteTrigOid = trigAddress.objectId;
    }

    /* Make changes-so-far visible */
    CommandCounterIncrement();

    /*
     * Build and execute a CREATE CONSTRAINT TRIGGER statement for the ON
     * UPDATE action on the referenced table.
     */
    fk_trigger = makeNode::<CreateTrigStmt>(T_CreateTrigStmt);
    (*fk_trigger).replace = false;
    (*fk_trigger).isconstraint = true;
    (*fk_trigger).trigname = c"RI_ConstraintTrigger_a".as_ptr().cast_mut();
    (*fk_trigger).relation = null_mut();
    (*fk_trigger).args = NIL;
    (*fk_trigger).row = true;
    (*fk_trigger).timing = TRIGGER_TYPE_AFTER as int16;
    (*fk_trigger).events = TRIGGER_TYPE_UPDATE as int16;
    (*fk_trigger).columns = NIL;
    (*fk_trigger).whenClause = null_mut();
    (*fk_trigger).transitionRels = NIL;
    (*fk_trigger).constrrel = null_mut();

    match (*fkconstraint).fk_upd_action as u8 {
        FKCONSTR_ACTION_NOACTION => {
            (*fk_trigger).deferrable = (*fkconstraint).deferrable;
            (*fk_trigger).initdeferred = (*fkconstraint).initdeferred;
            (*fk_trigger).funcname = SystemFuncName(c"RI_FKey_noaction_upd".as_ptr().cast_mut());
        }
        FKCONSTR_ACTION_RESTRICT => {
            (*fk_trigger).deferrable = false;
            (*fk_trigger).initdeferred = false;
            (*fk_trigger).funcname = SystemFuncName(c"RI_FKey_restrict_upd".as_ptr().cast_mut());
        }
        FKCONSTR_ACTION_CASCADE => {
            (*fk_trigger).deferrable = false;
            (*fk_trigger).initdeferred = false;
            (*fk_trigger).funcname = SystemFuncName(c"RI_FKey_cascade_upd".as_ptr().cast_mut());
        }
        FKCONSTR_ACTION_SETNULL => {
            (*fk_trigger).deferrable = false;
            (*fk_trigger).initdeferred = false;
            (*fk_trigger).funcname = SystemFuncName(c"RI_FKey_setnull_upd".as_ptr().cast_mut());
        }
        FKCONSTR_ACTION_SETDEFAULT => {
            (*fk_trigger).deferrable = false;
            (*fk_trigger).initdeferred = false;
            (*fk_trigger).funcname = SystemFuncName(c"RI_FKey_setdefault_upd".as_ptr().cast_mut());
        }
        _ => {
            elog!(
                ERROR,
                "unrecognized FK action type: %d",
                (*fkconstraint).fk_upd_action as c_int
            );
        }
    }

    trigAddress = CreateTrigger(
        fk_trigger,
        null(),
        refRelOid,
        myRelOid,
        constraintOid,
        indexOid,
        InvalidOid,
        parentUpdTrigger,
        null_mut(),
        true,
        false,
    );
    if !updateTrigOid.is_null() {
        *updateTrigOid = trigAddress.objectId;
    }
}

/*
 * createForeignKeyCheckTriggers
 *		Create the referencing-side "check" triggers that implement a foreign
 *		key.
 *
 * Returns the OIDs of the so created triggers in *insertTrigOid and
 * *updateTrigOid.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn createForeignKeyCheckTriggers(
    myRelOid: Oid,
    refRelOid: Oid,
    fkconstraint: *mut Constraint,
    constraintOid: Oid,
    indexOid: Oid,
    parentInsTrigger: Oid,
    parentUpdTrigger: Oid,
    insertTrigOid: *mut Oid,
    updateTrigOid: *mut Oid,
) {
    *insertTrigOid = CreateFKCheckTrigger(
        myRelOid,
        refRelOid,
        fkconstraint,
        constraintOid,
        indexOid,
        parentInsTrigger,
        true,
    );
    *updateTrigOid = CreateFKCheckTrigger(
        myRelOid,
        refRelOid,
        fkconstraint,
        constraintOid,
        indexOid,
        parentUpdTrigger,
        false,
    );
}

/*
 * ALTER TABLE DROP CONSTRAINT
 *
 * Like DROP COLUMN, we can't use the normal ALTER TABLE recursion mechanism.
 */
unsafe fn ATExecDropConstraint(
    rel: Relation,
    constrName: *const c_char,
    behavior: DropBehavior,
    recurse: bool,
    missing_ok: bool,
    lockmode: LOCKMODE,
) {
    pg_func!(ATExecDropConstraint);
    let conrel: Relation;
    let scan: SysScanDesc;
    let mut skey = MaybeUninit::<[ScanKeyData; 3]>::uninit();
    let tuple: HeapTuple;
    let mut found: bool = false;

    conrel = table_open(ConstraintRelationId as Oid, RowExclusiveLock);

    /*
     * Find and drop the target constraint
     */
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_constraint_conrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationGetRelid(rel)),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_constraint_contypid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(InvalidOid),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(2),
        Anum_pg_constraint_conname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        CStringGetDatum(constrName),
    );
    scan = systable_beginscan(
        conrel,
        ConstraintRelidTypidNameIndexId as Oid,
        true,
        null_mut(),
        3,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    /* There can be at most one matching row */
    tuple = systable_getnext(scan);
    if HeapTupleIsValid(tuple) {
        dropconstraint_internal(rel, tuple, behavior, recurse, false, missing_ok, lockmode);
        found = true;
    }

    systable_endscan(scan);

    if !found {
        if !missing_ok {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!(
                    "constraint \"%s\" of relation \"%s\" does not exist",
                    constrName,
                    RelationGetRelationName(rel)
                )
            );
        } else {
            ereport!(
                NOTICE,
                errmsg!(
                    "constraint \"%s\" of relation \"%s\" does not exist, skipping",
                    constrName,
                    RelationGetRelationName(rel)
                )
            );
        }
    }

    table_close(conrel, RowExclusiveLock);
}

/*
 * Remove a constraint, using its pg_constraint tuple
 *
 * Implementation for ALTER TABLE DROP CONSTRAINT and ALTER TABLE ALTER COLUMN
 * DROP NOT NULL.
 *
 * Returns the address of the constraint being removed.
 */
#[allow(clippy::only_used_in_recursion)] /* missing_ok, as in the C */
unsafe fn dropconstraint_internal(
    rel: Relation,
    constraintTup: HeapTuple,
    behavior: DropBehavior,
    recurse: bool,
    recursing: bool,
    missing_ok: bool,
    lockmode: LOCKMODE,
) -> ObjectAddress {
    pg_func!(dropconstraint_internal);
    let conrel: Relation;
    let con: Form_pg_constraint;
    /* uninitialized in the C; set by ObjectAddressSet */
    let mut conobj: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let children: *mut List;
    #[allow(unused_assignments)] /* the C's initializer, never read */
    let mut is_no_inherit_constraint: bool = false;
    let constrName: *mut c_char;
    let mut colname: *mut c_char = null_mut();

    /* Guard against stack overflow due to overly deep inheritance tree. */
    check_stack_depth();

    /* At top level, permission check was done in ATPrepCmd, else do it */
    if recursing {
        ATSimplePermissions(
            AT_DropConstraint,
            rel,
            ATT_TABLE | ATT_PARTITIONED_TABLE | ATT_FOREIGN_TABLE,
        );
    }

    conrel = table_open(ConstraintRelationId as Oid, RowExclusiveLock);

    con = GETSTRUCT(constraintTup) as Form_pg_constraint;
    constrName = NameStr(&raw const (*con).conname);

    /* Don't allow drop of inherited constraints */
    if (*con).coninhcount > 0 && !recursing {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TABLE_DEFINITION),
            errmsg!(
                "cannot drop inherited constraint \"%s\" of relation \"%s\"",
                constrName,
                RelationGetRelationName(rel)
            )
        );
    }

    /*
     * Reset pg_constraint.attnotnull, if this is a not-null constraint.
     *
     * While doing that, we're in a good position to disallow dropping a not-
     * null constraint underneath a primary key, a replica identity index, or
     * a generated identity column.
     */
    if (*con).contype == CONSTRAINT_NOTNULL as c_char {
        let attrel: Relation = table_open(AttributeRelationId as Oid, RowExclusiveLock);
        let attnum: AttrNumber = extractNotNullColumn(constraintTup);
        let mut pkattrs: *mut Bitmapset;
        let irattrs: *mut Bitmapset;
        let atttup: HeapTuple;
        let attForm: Form_pg_attribute;

        /* save column name for recursion step */
        colname = get_attname(RelationGetRelid(rel), attnum, false);

        /*
         * Disallow if it's in the primary key.  For partitioned tables we
         * cannot rely solely on RelationGetIndexAttrBitmap, because it'll
         * return NULL if the primary key is invalid; but we still need to
         * protect not-null constraints under such a constraint, so check the
         * slow way.
         */
        pkattrs = RelationGetIndexAttrBitmap(rel, INDEX_ATTR_BITMAP_PRIMARY_KEY);

        if pkattrs.is_null() && (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
            let pkindex: Oid = RelationGetPrimaryKeyIndex(rel, true);

            if OidIsValid(pkindex) {
                let pk: Relation = relation_open(pkindex, AccessShareLock);

                pkattrs = null_mut();
                let mut i: c_int = 0;
                while i < (*(*pk).rd_index).indnkeyatts as c_int {
                    pkattrs = bms_add_member(
                        pkattrs,
                        *(&raw const (*(*pk).rd_index).indkey.values)
                            .cast::<int16>()
                            .add(i as usize) as c_int,
                    );
                    i += 1;
                }

                relation_close(pk, AccessShareLock);
            }
        }

        /* attnum - FirstLowInvalidHeapAttributeNumber: an int16 plus 7, in int */
        if !pkattrs.is_null()
            && bms_is_member(
                attnum as c_int - FirstLowInvalidHeapAttributeNumber,
                pkattrs,
            )
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!(
                    "column \"%s\" is in a primary key",
                    get_attname(RelationGetRelid(rel), attnum, false)
                )
            );
        }

        /* Disallow if it's in the replica identity */
        irattrs = RelationGetIndexAttrBitmap(rel, INDEX_ATTR_BITMAP_IDENTITY_KEY);
        if bms_is_member(
            attnum as c_int - FirstLowInvalidHeapAttributeNumber,
            irattrs,
        ) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!(
                    "column \"%s\" is in index used as replica identity",
                    get_attname(RelationGetRelid(rel), attnum, false)
                )
            );
        }

        /* Disallow if it's a GENERATED AS IDENTITY column */
        atttup = SearchSysCacheCopyAttNum(RelationGetRelid(rel), attnum);
        if !HeapTupleIsValid(atttup) {
            elog!(
                ERROR,
                "cache lookup failed for attribute %d of relation %u",
                attnum as c_int,
                RelationGetRelid(rel)
            );
        }
        attForm = GETSTRUCT(atttup) as Form_pg_attribute;
        if (*attForm).attidentity != b'\0' as c_char {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "column \"%s\" of relation \"%s\" is an identity column",
                    get_attname(RelationGetRelid(rel), attnum, false),
                    RelationGetRelationName(rel)
                )
            );
        }

        /* All good -- reset attnotnull if needed */
        if (*attForm).attnotnull {
            (*attForm).attnotnull = false;
            CatalogTupleUpdate(attrel, &raw const (*atttup).t_self, atttup);
        }

        table_close(attrel, RowExclusiveLock);
    }

    is_no_inherit_constraint = (*con).connoinherit;

    /*
     * If it's a foreign-key constraint, we'd better lock the referenced table
     * and check that that's not in use, just as we've already done for the
     * constrained table (else we might, eg, be dropping a trigger that has
     * unfired events).  But we can/must skip that in the self-referential
     * case.
     */
    if (*con).contype == CONSTRAINT_FOREIGN as c_char && (*con).confrelid != RelationGetRelid(rel) {
        let frel: Relation;

        /* Must match lock taken by RemoveTriggerById: */
        frel = table_open((*con).confrelid, AccessExclusiveLock);
        CheckAlterTableIsSafe(frel);
        table_close(frel, NoLock);
    }

    /*
     * Perform the actual constraint deletion
     */
    ObjectAddressSet(&raw mut conobj, ConstraintRelationId as Oid, (*con).oid);
    performDeletion(&raw const conobj, behavior, 0);

    /*
     * For partitioned tables, non-CHECK, non-NOT-NULL inherited constraints
     * are dropped via the dependency mechanism, so we're done here.
     */
    if (*con).contype != CONSTRAINT_CHECK as c_char
        && (*con).contype != CONSTRAINT_NOTNULL as c_char
        && (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char
    {
        table_close(conrel, RowExclusiveLock);
        return conobj;
    }

    /*
     * Propagate to children as appropriate.  Unlike most other ALTER
     * routines, we have to do this one level of recursion at a time; we can't
     * use find_all_inheritors to do it in one pass.
     */
    if !is_no_inherit_constraint {
        children = find_inheritance_children(RelationGetRelid(rel), lockmode);
    } else {
        children = NIL;
    }

    foreach_oid!(childrelid, childrelid__state, children, {
        let childrel: Relation;
        let mut tuple: HeapTuple;
        let childcon: Form_pg_constraint;

        /* find_inheritance_children already got lock */
        childrel = table_open(childrelid, NoLock);
        CheckAlterTableIsSafe(childrel);

        /*
         * We search for not-null constraints by column name, and others by
         * constraint name.
         */
        if (*con).contype == CONSTRAINT_NOTNULL as c_char {
            tuple = findNotNullConstraint(childrelid, colname);
            if !HeapTupleIsValid(tuple) {
                elog!(
                    ERROR,
                    "cache lookup failed for not-null constraint on column \"%s\" of relation %u",
                    colname,
                    RelationGetRelid(childrel)
                );
            }
        } else {
            let scan: SysScanDesc;
            let mut skey = MaybeUninit::<[ScanKeyData; 3]>::uninit();

            ScanKeyInit(
                skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
                Anum_pg_constraint_conrelid as AttrNumber,
                BTEqualStrategyNumber as StrategyNumber,
                F_OIDEQ as RegProcedure,
                ObjectIdGetDatum(childrelid),
            );
            ScanKeyInit(
                skey.as_mut_ptr().cast::<ScanKeyData>().offset(1),
                Anum_pg_constraint_contypid as AttrNumber,
                BTEqualStrategyNumber as StrategyNumber,
                F_OIDEQ as RegProcedure,
                ObjectIdGetDatum(InvalidOid),
            );
            ScanKeyInit(
                skey.as_mut_ptr().cast::<ScanKeyData>().offset(2),
                Anum_pg_constraint_conname as AttrNumber,
                BTEqualStrategyNumber as StrategyNumber,
                F_NAMEEQ as RegProcedure,
                CStringGetDatum(constrName),
            );
            scan = systable_beginscan(
                conrel,
                ConstraintRelidTypidNameIndexId as Oid,
                true,
                null_mut(),
                3,
                skey.as_mut_ptr().cast::<ScanKeyData>(),
            );
            /* There can only be one, so no need to loop */
            tuple = systable_getnext(scan);
            if !HeapTupleIsValid(tuple) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_OBJECT),
                    errmsg!(
                        "constraint \"%s\" of relation \"%s\" does not exist",
                        constrName,
                        RelationGetRelationName(childrel)
                    )
                );
            }
            tuple = heap_copytuple(tuple);
            systable_endscan(scan);
        }

        childcon = GETSTRUCT(tuple) as Form_pg_constraint;

        /* Right now only CHECK and not-null constraints can be inherited */
        if (*childcon).contype != CONSTRAINT_CHECK as c_char
            && (*childcon).contype != CONSTRAINT_NOTNULL as c_char
        {
            elog!(
                ERROR,
                "inherited constraint is not a CHECK or not-null constraint"
            );
        }

        if (*childcon).coninhcount <= 0 {
            /* shouldn't happen */
            elog!(
                ERROR,
                "relation %u has non-inherited constraint \"%s\"",
                childrelid,
                NameStr(&raw const (*childcon).conname)
            );
        }

        if recurse {
            /*
             * If the child constraint has other definition sources, just
             * decrement its inheritance count; if not, recurse to delete it.
             */
            if (*childcon).coninhcount == 1 && !(*childcon).conislocal {
                /* Time to delete this child constraint, too */
                dropconstraint_internal(
                    childrel, tuple, behavior, recurse, true, missing_ok, lockmode,
                );
            } else {
                /* Child constraint must survive my deletion */
                (*childcon).coninhcount = (*childcon).coninhcount.wrapping_sub(1);
                CatalogTupleUpdate(conrel, &raw const (*tuple).t_self, tuple);

                /* Make update visible */
                CommandCounterIncrement();
            }
        } else {
            /*
             * If we were told to drop ONLY in this table (no recursion) and
             * there are no further parents for this constraint, we need to
             * mark the inheritors' constraints as locally defined rather than
             * inherited.
             */
            (*childcon).coninhcount = (*childcon).coninhcount.wrapping_sub(1);
            if (*childcon).coninhcount == 0 {
                (*childcon).conislocal = true;
            }

            CatalogTupleUpdate(conrel, &raw const (*tuple).t_self, tuple);

            /* Make update visible */
            CommandCounterIncrement();
        }

        heap_freetuple(tuple);

        table_close(childrel, NoLock);
    });

    table_close(conrel, RowExclusiveLock);

    conobj
}

/*
 * ALTER COLUMN TYPE
 *
 * Unlike other subcommand types, we do parse transformation for ALTER COLUMN
 * TYPE during phase 1 --- the AlterTableCmd passed in here is already
 * transformed (and must be, because we rely on some transformed fields).
 *
 * The point of this is that the execution of all ALTER COLUMN TYPEs for a
 * table will be done "in parallel" during phase 3, so all the USING
 * expressions should be parsed assuming the original column types.  Also,
 * this allows a USING expression to refer to a field that will be dropped.
 *
 * To make this work safely, AT_PASS_DROP then AT_PASS_ALTER_TYPE must be
 * the first two execution steps in phase 2; they must not see the effects
 * of any other subcommand types, since the USING expressions are parsed
 * against the unmodified table's state.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn ATPrepAlterColumnType(
    wqueue: *mut *mut List,
    tab: *mut AlteredTableInfo,
    rel: Relation,
    recurse: bool,
    recursing: bool,
    mut cmd: *mut AlterTableCmd,
    lockmode: LOCKMODE,
    context: *mut AlterTableUtilityContext,
) {
    pg_func!(ATPrepAlterColumnType);
    let colName: *mut c_char = (*cmd).name;
    let def: *mut ColumnDef = (*cmd).def as *mut ColumnDef;
    let typeName: *mut TypeName = (*def).typeName;
    let mut transform: *mut Node = (*def).cooked_default;
    let tuple: HeapTuple;
    let attTup: Form_pg_attribute;
    let attnum: AttrNumber;
    /* uninitialized in the C; set by typenameTypeIdAndMod */
    let mut targettype: Oid = InvalidOid;
    /* uninitialized in the C; set by typenameTypeIdAndMod */
    let mut targettypmod: int32 = 0;
    let targetcollid: Oid;
    let newval: *mut NewColumnValue;
    let pstate: *mut ParseState = make_parsestate(null_mut());
    let aclresult: AclResult;
    /* uninitialized in the C; set by has_partition_attrs */
    let mut is_expr: bool = false;

    (*pstate).p_sourcetext = (*context).queryString;

    if (*(*rel).rd_rel).reloftype != InvalidOid && !recursing {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("cannot alter column type of typed table"),
            parser_errposition(pstate, (*def).location)
        );
    }

    /* lookup the attribute so we can check inheritance status */
    tuple = SearchSysCacheAttName(RelationGetRelid(rel), colName);
    if !HeapTupleIsValid(tuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_COLUMN),
            errmsg!(
                "column \"%s\" of relation \"%s\" does not exist",
                colName,
                RelationGetRelationName(rel)
            ),
            parser_errposition(pstate, (*def).location)
        );
    }
    attTup = GETSTRUCT(tuple) as Form_pg_attribute;
    attnum = (*attTup).attnum;

    /* Can't alter a system attribute */
    if attnum <= 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot alter system column \"%s\"", colName),
            parser_errposition(pstate, (*def).location)
        );
    }

    /*
     * Cannot specify USING when altering type of a generated column, because
     * that would violate the generation expression.
     */
    if (*attTup).attgenerated != 0 && !(*def).cooked_default.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_COLUMN_DEFINITION),
            errmsg!("cannot specify USING when altering type of generated column"),
            errdetail!("Column \"%s\" is a generated column.", colName),
            parser_errposition(pstate, (*def).location)
        );
    }

    /*
     * Don't alter inherited columns.  At outer level, there had better not be
     * any inherited definition; when recursing, we assume this was checked at
     * the parent level (see below).
     */
    if (*attTup).attinhcount > 0 && !recursing {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TABLE_DEFINITION),
            errmsg!("cannot alter inherited column \"%s\"", colName),
            parser_errposition(pstate, (*def).location)
        );
    }

    /* Don't alter columns used in the partition key */
    /* attnum - FirstLowInvalidHeapAttributeNumber: an int16 plus 7, in int */
    if has_partition_attrs(
        rel,
        bms_make_singleton(attnum as c_int - FirstLowInvalidHeapAttributeNumber),
        &raw mut is_expr,
    ) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TABLE_DEFINITION),
            errmsg!(
                "cannot alter column \"%s\" because it is part of the partition key of relation \"%s\"",
                colName,
                RelationGetRelationName(rel)
            ),
            parser_errposition(pstate, (*def).location)
        );
    }

    /* Look up the target type */
    typenameTypeIdAndMod(pstate, typeName, &raw mut targettype, &raw mut targettypmod);

    aclresult = object_aclcheck(
        TypeRelationId as Oid,
        targettype,
        GetUserId(),
        ACL_USAGE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error_type(aclresult, targettype);
    }

    /* And the collation */
    targetcollid = GetColumnDefCollation(pstate, def, targettype);

    /* make sure datatype is legal for a column */
    CheckAttributeType(
        colName,
        targettype,
        targetcollid,
        list_make1_oid((*(*rel).rd_rel).reltype),
        if (*attTup).attgenerated == ATTRIBUTE_GENERATED_VIRTUAL as c_char {
            CHKATYPE_IS_VIRTUAL
        } else {
            0
        },
    );

    if (*attTup).attgenerated == ATTRIBUTE_GENERATED_VIRTUAL as c_char {
        /* do nothing */
    } else if (*tab).relkind == RELKIND_RELATION as c_char
        || (*tab).relkind == RELKIND_PARTITIONED_TABLE as c_char
    {
        /*
         * Set up an expression to transform the old data value to the new
         * type. If a USING option was given, use the expression as
         * transformed by transformAlterTableStmt, else just take the old
         * value and try to coerce it.  We do this first so that type
         * incompatibility can be detected before we waste effort, and because
         * we need the expression to be parsed against the original table row
         * type.
         */
        if transform.is_null() {
            transform = makeVar(
                1,
                attnum,
                (*attTup).atttypid,
                (*attTup).atttypmod,
                (*attTup).attcollation,
                0,
            ) as *mut Node;
        }

        transform = coerce_to_target_type(
            pstate,
            transform,
            exprType(transform),
            targettype,
            targettypmod,
            COERCION_ASSIGNMENT,
            COERCE_IMPLICIT_CAST,
            -1,
        );
        if transform.is_null() {
            /* error text depends on whether USING was specified or not */
            if !(*def).cooked_default.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg!(
                        "result of USING clause for column \"%s\" cannot be cast automatically to type %s",
                        colName,
                        format_type_be(targettype)
                    ),
                    errhint!("You might need to add an explicit cast.")
                );
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg!(
                        "column \"%s\" cannot be cast automatically to type %s",
                        colName,
                        format_type_be(targettype)
                    ),
                    if (*attTup).attgenerated == 0 {
                        /* translator: USING is SQL, don't translate it */
                        errhint!(
                            "You might need to specify \"USING %s::%s\".",
                            quote_identifier(colName),
                            format_type_with_typemod(targettype, targettypmod)
                        )
                    } else {
                        0
                    }
                );
            }
        }

        /* Fix collations after all else */
        assign_expr_collations(pstate, transform);

        /* Expand virtual generated columns in the expr. */
        transform = expand_generated_columns_in_expr(transform, rel, 1);

        /* Plan the expr now so we can accurately assess the need to rewrite. */
        transform = expression_planner(transform as *mut Expr) as *mut Node;

        /*
         * Add a work queue item to make ATRewriteTable update the column
         * contents.
         */
        newval = palloc0_object::<NewColumnValue>();
        (*newval).attnum = attnum;
        (*newval).expr = transform as *mut Expr;
        (*newval).is_generated = false;

        (*tab).newvals = lappend((*tab).newvals, newval.cast());
        if ATColumnChangeRequiresRewrite(transform, attnum) {
            (*tab).rewrite |= AT_REWRITE_COLUMN_REWRITE;
        }
    } else if !transform.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("\"%s\" is not a table", RelationGetRelationName(rel))
        );
    }

    if !RELKIND_HAS_STORAGE((*tab).relkind)
        || (*attTup).attgenerated == ATTRIBUTE_GENERATED_VIRTUAL as c_char
    {
        /*
         * For relations or columns without storage, do this check now.
         * Regular tables will check it later when the table is being
         * rewritten.
         */
        find_composite_type_dependencies((*(*rel).rd_rel).reltype, rel, null());
    }

    ReleaseSysCache(tuple);

    /*
     * Recurse manually by queueing a new command for each child, if
     * necessary. We cannot apply ATSimpleRecursion here because we need to
     * remap attribute numbers in the USING expression, if any.
     *
     * If we are told not to recurse, there had better not be any child
     * tables; else the alter would put them out of step.
     */
    if recurse {
        let relid: Oid = RelationGetRelid(rel);
        let child_oids: *mut List;
        /* uninitialized in the C; set by find_all_inheritors */
        let mut child_numparents: *mut List = NIL;
        let mut lo: *mut ListCell;
        let mut li: *mut ListCell;

        child_oids = find_all_inheritors(relid, lockmode, &raw mut child_numparents);

        /*
         * find_all_inheritors does the recursive search of the inheritance
         * hierarchy, so all we have to do is process all of the relids in the
         * list that it returns.
         */
        forboth!(lo, child_oids, li, child_numparents, {
            let childrelid: Oid = lfirst_oid(lo);
            let numparents: c_int = *lfirst_int(li);
            let childrel: Relation;
            let childtuple: HeapTuple;
            let childattTup: Form_pg_attribute;

            if childrelid == relid {
                continue;
            }

            /* find_all_inheritors already got lock */
            childrel = relation_open(childrelid, NoLock);
            CheckAlterTableIsSafe(childrel);

            /*
             * Verify that the child doesn't have any inherited definitions of
             * this column that came from outside this inheritance hierarchy.
             * (renameatt makes a similar test, though in a different way
             * because of its different recursion mechanism.)
             */
            childtuple = SearchSysCacheAttName(RelationGetRelid(childrel), colName);
            if !HeapTupleIsValid(childtuple) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_COLUMN),
                    errmsg!(
                        "column \"%s\" of relation \"%s\" does not exist",
                        colName,
                        RelationGetRelationName(childrel)
                    )
                );
            }
            childattTup = GETSTRUCT(childtuple) as Form_pg_attribute;

            if (*childattTup).attinhcount as c_int > numparents {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                    errmsg!(
                        "cannot alter inherited column \"%s\" of relation \"%s\"",
                        colName,
                        RelationGetRelationName(childrel)
                    )
                );
            }

            ReleaseSysCache(childtuple);

            /*
             * Remap the attribute numbers.  If no USING expression was
             * specified, there is no need for this step.
             */
            if !(*def).cooked_default.is_null() {
                let attmap: *mut AttrMap;
                /* uninitialized in the C; set by map_variable_attnos */
                let mut found_whole_row: bool = false;

                /* create a copy to scribble on */
                cmd = copyObject(cmd);

                attmap =
                    build_attrmap_by_name(RelationGetDescr(childrel), RelationGetDescr(rel), false);
                (*((*cmd).def as *mut ColumnDef)).cooked_default = map_variable_attnos(
                    (*def).cooked_default,
                    1,
                    0,
                    attmap,
                    InvalidOid,
                    &raw mut found_whole_row,
                );
                if found_whole_row {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!("cannot convert whole-row table reference"),
                        errdetail!("USING expression contains a whole-row table reference.")
                    );
                }
                pfree(attmap.cast());
            }
            ATPrepCmd(wqueue, childrel, cmd, false, true, lockmode, context);
            relation_close(childrel, NoLock);
        });
    } else if !recursing && find_inheritance_children(RelationGetRelid(rel), NoLock) != NIL {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TABLE_DEFINITION),
            errmsg!(
                "type of inherited column \"%s\" must be changed in child tables too",
                colName
            )
        );
    }

    if (*tab).relkind == RELKIND_COMPOSITE_TYPE as c_char {
        ATTypedTableRecursion(wqueue, rel, cmd, lockmode, context);
    }
}

/*
 * When the data type of a column is changed, a rewrite might not be required
 * if the new type is sufficiently identical to the old one, and the USING
 * clause isn't trying to insert some other value.  It's safe to skip the
 * rewrite in these cases:
 *
 * - the old type is binary coercible to the new type
 * - the new type is an unconstrained domain over the old type
 * - {NEW,OLD} or {OLD,NEW} is {timestamptz,timestamp} and the timezone is UTC
 *
 * In the case of a constrained domain, we could get by with scanning the
 * table and checking the constraint rather than actually rewriting it, but we
 * don't currently try to do that.
 */
unsafe fn ATColumnChangeRequiresRewrite(mut expr: *mut Node, varattno: AttrNumber) -> bool {
    Assert!(!expr.is_null());

    loop {
        /* only one varno, so no need to check that */
        if IsA(expr, T_Var) && (*(expr as *mut Var)).varattno == varattno {
            return false;
        } else if IsA(expr, T_RelabelType) {
            expr = (*(expr as *mut RelabelType)).arg as *mut Node;
        } else if IsA(expr, T_CoerceToDomain) {
            let d: *mut CoerceToDomain = expr as *mut CoerceToDomain;

            if DomainHasConstraints((*d).resulttype, null_mut()) {
                return true;
            }
            expr = (*d).arg as *mut Node;
        } else if IsA(expr, T_FuncExpr) {
            let f: *mut FuncExpr = expr as *mut FuncExpr;

            /*
             * (The F_ case labels are int constants, both positive; comparing
             * the Oid in int matches exactly what the C's unsigned switch
             * matches.)
             */
            match (*f).funcid as c_int {
                F_TIMESTAMPTZ_TIMESTAMP | F_TIMESTAMP_TIMESTAMPTZ => {
                    if TimestampTimestampTzRequiresRewrite() {
                        return true;
                    } else {
                        expr = *linitial((*f).args) as *mut Node;
                    }
                }
                _ => {
                    return true;
                }
            }
        } else {
            return true;
        }
    }
}

/*
 * ALTER COLUMN .. SET DATA TYPE
 *
 * Return the address of the modified column.
 */
#[allow(unused_variables)] /* lockmode is unused in the C too */
#[allow(clippy::int_plus_one)] /* attnum + 1 <= natts, the C's test as written */
unsafe fn ATExecAlterColumnType(
    tab: *mut AlteredTableInfo,
    rel: Relation,
    cmd: *mut AlterTableCmd,
    lockmode: LOCKMODE,
) -> ObjectAddress {
    pg_func!(ATExecAlterColumnType);
    let colName: *mut c_char = (*cmd).name;
    let def: *mut ColumnDef = (*cmd).def as *mut ColumnDef;
    let typeName: *mut TypeName = (*def).typeName;
    let mut heapTup: HeapTuple;
    let mut attTup: Form_pg_attribute;
    let attOldTup: Form_pg_attribute;
    let attnum: AttrNumber;
    let typeTuple: HeapTuple;
    let tform: Form_pg_type;
    let targettype: Oid;
    /* uninitialized in the C; set by typenameType */
    let mut targettypmod: int32 = 0;
    let targetcollid: Oid;
    let mut defaultexpr: *mut Node;
    let attrelation: Relation;
    let depRel: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 3]>::uninit();
    let scan: SysScanDesc;
    let mut depTup: HeapTuple;
    /* uninitialized in the C; set by ObjectAddressSubSet */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let mut attversion: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;

    /*
     * Clear all the missing values if we're rewriting the table, since this
     * renders them pointless.
     */
    if (*tab).rewrite != 0 {
        let newrel: Relation;

        newrel = table_open(RelationGetRelid(rel), NoLock);
        RelationClearMissing(newrel);
        relation_close(newrel, NoLock);
        /* make sure we don't conflict with later attribute modifications */
        CommandCounterIncrement();
    }

    attrelation = table_open(AttributeRelationId as Oid, RowExclusiveLock);

    /* Look up the target column */
    heapTup = SearchSysCacheCopyAttName(RelationGetRelid(rel), colName);
    if !HeapTupleIsValid(heapTup) {
        /* shouldn't happen */
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_COLUMN),
            errmsg!(
                "column \"%s\" of relation \"%s\" does not exist",
                colName,
                RelationGetRelationName(rel)
            )
        );
    }
    attTup = GETSTRUCT(heapTup) as Form_pg_attribute;
    attnum = (*attTup).attnum;
    /* attnum - 1: an int16 less one, in int */
    attOldTup = TupleDescAttr((*tab).oldDesc, attnum as c_int - 1);

    /* Check for multiple ALTER TYPE on same column --- can't cope */
    if (*attTup).atttypid != (*attOldTup).atttypid || (*attTup).atttypmod != (*attOldTup).atttypmod
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot alter type of column \"%s\" twice", colName)
        );
    }

    /* Look up the target type (should not fail, since prep found it) */
    typeTuple = typenameType(null_mut(), typeName, &raw mut targettypmod);
    tform = GETSTRUCT(typeTuple) as Form_pg_type;
    targettype = (*tform).oid;
    /* And the collation */
    targetcollid = GetColumnDefCollation(null_mut(), def, targettype);

    /*
     * If there is a default expression for the column, get it and ensure we
     * can coerce it to the new datatype.  (We must do this before changing
     * the column type, because build_column_default itself will try to
     * coerce, and will not issue the error message we want if it fails.)
     *
     * We remove any implicit coercion steps at the top level of the old
     * default expression; this has been agreed to satisfy the principle of
     * least surprise.  (The conversion to the new column type should act like
     * it started from what the user sees as the stored expression, and the
     * implicit coercions aren't going to be shown.)
     */
    if (*attTup).atthasdef {
        defaultexpr = build_column_default(rel, attnum as c_int);
        Assert!(!defaultexpr.is_null());
        defaultexpr = strip_implicit_coercions(defaultexpr);
        defaultexpr = coerce_to_target_type(
            null_mut(), /* no UNKNOWN params */
            defaultexpr,
            exprType(defaultexpr),
            targettype,
            targettypmod,
            COERCION_ASSIGNMENT,
            COERCE_IMPLICIT_CAST,
            -1,
        );
        if defaultexpr.is_null() {
            if (*attTup).attgenerated != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg!(
                        "generation expression for column \"%s\" cannot be cast automatically to type %s",
                        colName,
                        format_type_be(targettype)
                    )
                );
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg!(
                        "default for column \"%s\" cannot be cast automatically to type %s",
                        colName,
                        format_type_be(targettype)
                    )
                );
            }
        }
    } else {
        defaultexpr = null_mut();
    }

    /*
     * Find everything that depends on the column (constraints, indexes, etc),
     * and record enough information to let us recreate the objects.
     *
     * The actual recreation does not happen here, but only after we have
     * performed all the individual ALTER TYPE operations.  We have to save
     * the info before executing ALTER TYPE, though, else the deparser will
     * get confused.
     */
    RememberAllDependentForRebuilding(tab, AT_AlterColumnType, rel, attnum, colName);

    /*
     * Now scan for dependencies of this column on other things.  The only
     * things we should find are the dependency on the column datatype and
     * possibly a collation dependency.  Those can be removed.
     */
    depRel = table_open(DependRelationId as Oid, RowExclusiveLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_depend_classid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationRelationId as Oid),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_depend_objid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationGetRelid(rel)),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(2),
        Anum_pg_depend_objsubid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_INT4EQ as RegProcedure,
        Int32GetDatum(attnum as int32),
    );

    scan = systable_beginscan(
        depRel,
        DependDependerIndexId as Oid,
        true,
        null_mut(),
        3,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    loop {
        depTup = systable_getnext(scan);
        if !HeapTupleIsValid(depTup) {
            break;
        }
        let foundDep: Form_pg_depend = GETSTRUCT(depTup) as Form_pg_depend;
        /* uninitialized in the C; every field is set below */
        let mut foundObject: ObjectAddress = ObjectAddress {
            classId: 0,
            objectId: 0,
            objectSubId: 0,
        };

        foundObject.classId = (*foundDep).refclassid;
        foundObject.objectId = (*foundDep).refobjid;
        foundObject.objectSubId = (*foundDep).refobjsubid;

        if (*foundDep).deptype != DEPENDENCY_NORMAL as c_char {
            elog!(
                ERROR,
                "found unexpected dependency type '%c'",
                (*foundDep).deptype as c_int
            );
        }
        if !((*foundDep).refclassid == TypeRelationId as Oid
            && (*foundDep).refobjid == (*attTup).atttypid)
            && !((*foundDep).refclassid == CollationRelationId as Oid
                && (*foundDep).refobjid == (*attTup).attcollation)
        {
            elog!(
                ERROR,
                "found unexpected dependency for column: %s",
                getObjectDescription(&raw const foundObject, false)
            );
        }

        CatalogTupleDelete(depRel, &raw const (*depTup).t_self);
    }

    systable_endscan(scan);

    table_close(depRel, RowExclusiveLock);

    /*
     * Here we go --- change the recorded column type and collation.  (Note
     * heapTup is a copy of the syscache entry, so okay to scribble on.) First
     * fix up the missing value if any.
     */
    if (*attTup).atthasmissing {
        let mut missingval: Datum;
        /* uninitialized in the C; set by heap_getattr */
        let mut missingNull: bool = false;

        /* if rewrite is true the missing value should already be cleared */
        Assert!((*tab).rewrite == 0);

        /* Get the missing value datum */
        missingval = heap_getattr(
            heapTup,
            Anum_pg_attribute_attmissingval as c_int,
            (*attrelation).rd_att,
            &raw mut missingNull,
        );

        /* if it's a null array there is nothing to do */

        if !missingNull {
            /*
             * Get the datum out of the array and repack it in a new array
             * built with the new type data. We assume that since the table
             * doesn't need rewriting, the actual Datum doesn't need to be
             * changed, only the array metadata.
             */

            let mut one: c_int = 1;
            /* uninitialized in the C; set by array_get_element */
            let mut isNull: bool = false;
            let mut valuesAtt: [Datum; Natts_pg_attribute as usize] =
                [0 as Datum; Natts_pg_attribute as usize];
            let mut nullsAtt: [bool; Natts_pg_attribute as usize] =
                [false; Natts_pg_attribute as usize];
            let mut replacesAtt: [bool; Natts_pg_attribute as usize] =
                [false; Natts_pg_attribute as usize];
            let newTup: HeapTuple;

            missingval = array_get_element(
                missingval,
                1,
                &raw mut one,
                0,
                (*attTup).attlen as c_int,
                (*attTup).attbyval,
                (*attTup).attalign,
                &raw mut isNull,
            );
            missingval = PointerGetDatum(construct_array(
                &raw mut missingval,
                1,
                targettype,
                (*tform).typlen as c_int,
                (*tform).typbyval,
                (*tform).typalign,
            ));

            valuesAtt[(Anum_pg_attribute_attmissingval - 1) as usize] = missingval;
            replacesAtt[(Anum_pg_attribute_attmissingval - 1) as usize] = true;
            nullsAtt[(Anum_pg_attribute_attmissingval - 1) as usize] = false;

            newTup = heap_modify_tuple(
                heapTup,
                RelationGetDescr(attrelation),
                valuesAtt.as_ptr(),
                nullsAtt.as_ptr(),
                replacesAtt.as_ptr(),
            );
            heap_freetuple(heapTup);
            heapTup = newTup;
            attTup = GETSTRUCT(heapTup) as Form_pg_attribute;
        }
    }

    (*attTup).atttypid = targettype;
    (*attTup).atttypmod = targettypmod;
    (*attTup).attcollation = targetcollid;
    if list_length((*typeName).arrayBounds) > PG_INT16_MAX {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("too many array dimensions")
        );
    }
    (*attTup).attndims = list_length((*typeName).arrayBounds) as int16;
    (*attTup).attlen = (*tform).typlen;
    (*attTup).attbyval = (*tform).typbyval;
    (*attTup).attalign = (*tform).typalign;
    (*attTup).attstorage = (*tform).typstorage;
    (*attTup).attcompression = InvalidCompressionMethod as c_char;

    /*
     * Update the version of this attribute. Together with the update of the
     * version of following attributes (see SetAttributeVersions() call
     * below), this prevents old datums containing this, or a following
     * attribute, from being decoded - that would be unsafe.  See
     * src/backend/catalog/README.attver.md for details.
     *
     * This has to be done as part of the same command as the
     * CatalogTupleUpdate() for the type change, the row is not going to be
     * visible for a separate update before a CommandCounterIncrement(), and
     * we don't want to do the CommandCounterIncrement() before having updated
     * the versions of the subsequent columns, as that would be an
     * inconsistent view of the catalog.  It also would trigger unnecessarily
     * many cache entry rebuilds.
     *
     * NB: We could potentially skip increasing the version in a few cases,
     * e.g. changes with the same (or a binary coercible) source & target
     * type. But at the moment we don't allow such changes if there are
     * existing composite datums in the catalog, so avoiding the version bump
     * to protect non-catalog datums doesn't really seem worthwhile (note that
     * we can't rely on ATColumnChangeRequiresRewrite() having run).
     *
     * XXX: This would look a lot better if we made surrounding code also use
     * heap_modify_tuple(), given that we have very similar code above for
     * atthasmissing.
     */
    Assert!(HasVersionedAttributes(rel) || allowSystemTableMods);
    if HasVersionedAttributes(rel) {
        let newTup: HeapTuple;

        attversion = GetNextAttributeVersion();

        newTup = SetAttributeVersionInTuple(attrelation, heapTup, attversion);
        heap_freetuple(heapTup);
        heapTup = newTup;
        attTup = GETSTRUCT(heapTup) as Form_pg_attribute;
    }

    ReleaseSysCache(typeTuple);

    CatalogTupleUpdate(attrelation, &raw const (*heapTup).t_self, heapTup);

    /*
     * Update version of all following columns (if any). See comment above
     * SetAttributeVersionInTuple() call for details.
     */
    /* attnum + 1: a user column's attnum (at most MaxHeapAttributeNumber) plus one, in int */
    if HasVersionedAttributes(rel)
        && attnum as c_int + 1 <= RelationGetNumberOfAttributes(rel) as c_int
    {
        SetAttributeVersions(rel, (attnum as c_int + 1) as AttrNumber, attversion);
    }

    table_close(attrelation, RowExclusiveLock);

    /* Install dependencies on new datatype and collation */
    add_column_datatype_dependency(RelationGetRelid(rel), attnum as int32, targettype);
    add_column_collation_dependency(RelationGetRelid(rel), attnum as int32, targetcollid);

    /*
     * Drop any pg_statistic entry for the column, since it's now wrong type
     */
    RemoveStatistics(RelationGetRelid(rel), attnum);

    InvokeObjectPostAlterHook(
        RelationRelationId as Oid,
        RelationGetRelid(rel),
        attnum as c_int,
    );

    /*
     * Update the default, if present, by brute force --- remove and re-add
     * the default.  Probably unsafe to take shortcuts, since the new version
     * may well have additional dependencies.  (It's okay to do this now,
     * rather than after other ALTER TYPE commands, since the default won't
     * depend on other column types.)
     */
    if !defaultexpr.is_null() {
        /*
         * If it's a GENERATED default, drop its dependency records, in
         * particular its INTERNAL dependency on the column, which would
         * otherwise cause dependency.c to refuse to perform the deletion.
         */
        if (*attTup).attgenerated != 0 {
            let attrdefoid: Oid = GetAttrDefaultOid(RelationGetRelid(rel), attnum);

            if !OidIsValid(attrdefoid) {
                elog!(
                    ERROR,
                    "could not find attrdef tuple for relation %u attnum %d",
                    RelationGetRelid(rel),
                    attnum as c_int
                );
            }
            let _ = deleteDependencyRecordsFor(AttrDefaultRelationId as Oid, attrdefoid, false);
        }

        /*
         * Make updates-so-far visible, particularly the new pg_attribute row
         * which will be updated again.
         */
        CommandCounterIncrement();

        /*
         * We use RESTRICT here for safety, but at present we do not expect
         * anything to depend on the default.
         */
        RemoveAttrDefault(RelationGetRelid(rel), attnum, DROP_RESTRICT, true, true);

        let _ = StoreAttrDefault(rel, attnum, defaultexpr, true);
    }

    ObjectAddressSubSet(
        &raw mut address,
        RelationRelationId as Oid,
        RelationGetRelid(rel),
        attnum as int32,
    );

    /* Cleanup */
    heap_freetuple(heapTup);

    address
}

/*
 * Subroutine for ATExecAlterColumnType and ATExecSetExpression: Find everything
 * that depends on the column (constraints, indexes, etc), and record enough
 * information to let us recreate the objects.
 */
unsafe fn RememberAllDependentForRebuilding(
    tab: *mut AlteredTableInfo,
    subtype: AlterTableType,
    rel: Relation,
    attnum: AttrNumber,
    colName: *const c_char,
) {
    pg_func!(RememberAllDependentForRebuilding);
    let depRel: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 3]>::uninit();
    let scan: SysScanDesc;
    let mut depTup: HeapTuple;

    Assert!(subtype == AT_AlterColumnType || subtype == AT_SetExpression);

    depRel = table_open(DependRelationId as Oid, RowExclusiveLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_depend_refclassid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationRelationId as Oid),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_depend_refobjid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationGetRelid(rel)),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(2),
        Anum_pg_depend_refobjsubid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_INT4EQ as RegProcedure,
        Int32GetDatum(attnum as int32),
    );

    scan = systable_beginscan(
        depRel,
        DependReferenceIndexId as Oid,
        true,
        null_mut(),
        3,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    loop {
        depTup = systable_getnext(scan);
        if !HeapTupleIsValid(depTup) {
            break;
        }
        let foundDep: Form_pg_depend = GETSTRUCT(depTup) as Form_pg_depend;
        /* uninitialized in the C; every field is set below */
        let mut foundObject: ObjectAddress = ObjectAddress {
            classId: 0,
            objectId: 0,
            objectSubId: 0,
        };

        foundObject.classId = (*foundDep).classid;
        foundObject.objectId = (*foundDep).objid;
        foundObject.objectSubId = (*foundDep).objsubid;

        /*
         * (The case labels are int constants, all positive; comparing the Oid
         * in int matches exactly what the C's unsigned switch matches.)
         */
        match foundObject.classId as c_int {
            RelationRelationId => {
                let relKind: c_char = get_rel_relkind(foundObject.objectId);

                if relKind == RELKIND_INDEX as c_char
                    || relKind == RELKIND_PARTITIONED_INDEX as c_char
                {
                    Assert!(foundObject.objectSubId == 0);
                    RememberIndexForRebuilding(foundObject.objectId, tab);
                } else if relKind == RELKIND_SEQUENCE as c_char {
                    /*
                     * This must be a SERIAL column's sequence.  We need
                     * not do anything to it.
                     */
                    Assert!(foundObject.objectSubId == 0);
                } else {
                    /* Not expecting any other direct dependencies... */
                    elog!(
                        ERROR,
                        "unexpected object depending on column: %s",
                        getObjectDescription(&raw const foundObject, false)
                    );
                }
            }

            ConstraintRelationId => {
                Assert!(foundObject.objectSubId == 0);
                RememberConstraintForRebuilding(foundObject.objectId, tab);
            }

            ProcedureRelationId => {
                /*
                 * A new-style SQL function can depend on a column, if that
                 * column is referenced in the parsed function body.  Ideally
                 * we'd automatically update the function by deparsing and
                 * reparsing it, but that's risky and might well fail anyhow.
                 * FIXME someday.
                 *
                 * This is only a problem for AT_AlterColumnType, not
                 * AT_SetExpression.
                 */
                if subtype == AT_AlterColumnType {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!("cannot alter type of a column used by a function or procedure"),
                        errdetail!(
                            "%s depends on column \"%s\".",
                            getObjectDescription(&raw const foundObject, false),
                            colName
                        )
                    );
                }
            }

            RewriteRelationId => {
                /*
                 * View/rule bodies have pretty much the same issues as
                 * function bodies.  FIXME someday.
                 */
                if subtype == AT_AlterColumnType {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!("cannot alter type of a column used by a view or rule"),
                        errdetail!(
                            "%s depends on column \"%s\".",
                            getObjectDescription(&raw const foundObject, false),
                            colName
                        )
                    );
                }
            }

            TriggerRelationId => {
                /*
                 * A trigger can depend on a column because the column is
                 * specified as an update target, or because the column is
                 * used in the trigger's WHEN condition.  The first case would
                 * not require any extra work, but the second case would
                 * require updating the WHEN expression, which has the same
                 * issues as above.  Since we can't easily tell which case
                 * applies, we punt for both.  FIXME someday.
                 */
                if subtype == AT_AlterColumnType {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!("cannot alter type of a column used in a trigger definition"),
                        errdetail!(
                            "%s depends on column \"%s\".",
                            getObjectDescription(&raw const foundObject, false),
                            colName
                        )
                    );
                }
            }

            PolicyRelationId => {
                /*
                 * A policy can depend on a column because the column is
                 * specified in the policy's USING or WITH CHECK qual
                 * expressions.  It might be possible to rewrite and recheck
                 * the policy expression, but punt for now.  It's certainly
                 * easy enough to remove and recreate the policy; still, FIXME
                 * someday.
                 */
                if subtype == AT_AlterColumnType {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!("cannot alter type of a column used in a policy definition"),
                        errdetail!(
                            "%s depends on column \"%s\".",
                            getObjectDescription(&raw const foundObject, false),
                            colName
                        )
                    );
                }
            }

            AttrDefaultRelationId => {
                let col: ObjectAddress = GetAttrDefaultColumnAddress(foundObject.objectId);

                if col.objectId == RelationGetRelid(rel) && col.objectSubId == attnum as int32 {
                    /*
                     * Ignore the column's own default expression.  The
                     * caller deals with it.
                     */
                } else {
                    /*
                     * This must be a reference from the expression of a
                     * generated column elsewhere in the same table.
                     * Changing the type/generated expression of a column
                     * that is used by a generated column is not allowed
                     * by SQL standard, so just punt for now.  It might be
                     * doable with some thinking and effort.
                     */
                    if subtype == AT_AlterColumnType {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                            errmsg!("cannot alter type of a column used by a generated column"),
                            errdetail!(
                                "Column \"%s\" is used by generated column \"%s\".",
                                colName,
                                get_attname(col.objectId, col.objectSubId as AttrNumber, false)
                            )
                        );
                    }
                }
            }

            StatisticExtRelationId => {
                /*
                 * Give the extended-stats machinery a chance to fix anything
                 * that this column type change would break.
                 */
                RememberStatisticsForRebuilding(foundObject.objectId, tab);
            }

            PublicationRelRelationId => {
                /*
                 * Column reference in a PUBLICATION ... FOR TABLE ... WHERE
                 * clause.  Same issues as above.  FIXME someday.
                 */
                if subtype == AT_AlterColumnType {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!("cannot alter type of a column used by a publication WHERE clause"),
                        errdetail!(
                            "%s depends on column \"%s\".",
                            getObjectDescription(&raw const foundObject, false),
                            colName
                        )
                    );
                }
            }

            _ => {
                /*
                 * We don't expect any other sorts of objects to depend on a
                 * column.
                 */
                elog!(
                    ERROR,
                    "unexpected object depending on column: %s",
                    getObjectDescription(&raw const foundObject, false)
                );
            }
        }
    }

    systable_endscan(scan);
    table_close(depRel, NoLock);
}

/*
 * Record information about dependencies between objects with whole-row Var
 * references (indexes, check constraints, etc.) and the relation.
 *
 * See also RememberAllDependentForRebuilding, which handles non-whole-row Var
 * references.
 *
 * This function currently applies only to ALTER COLUMN SET EXPRESSION.
 */
unsafe fn RememberWholeRowDependentForRebuilding(
    tab: *mut AlteredTableInfo,
    subtype: AlterTableType,
    rel: Relation,
) {
    pg_func!(RememberWholeRowDependentForRebuilding);
    let mut skey = MaybeUninit::<ScanKeyData>::uninit();
    let pg_constraint: Relation;
    let pg_index: Relation;
    let conscan: SysScanDesc;
    let indscan: SysScanDesc;
    let mut constrTuple: HeapTuple;
    let mut indexTuple: HeapTuple;
    /* uninitialized in the C; set by heap_getattr */
    let mut isnull: bool = false;

    Assert!(subtype == AT_SetExpression);

    /*
     * Check CHECK constraints with whole-row references first.
     */
    if !(*RelationGetDescr(rel)).constr.is_null()
        && (*(*RelationGetDescr(rel)).constr).num_check > 0
    {
        pg_constraint = table_open(ConstraintRelationId as Oid, AccessShareLock);

        ScanKeyInit(
            skey.as_mut_ptr(),
            Anum_pg_constraint_conrelid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(RelationGetRelid(rel)),
        );

        conscan = systable_beginscan(
            pg_constraint,
            ConstraintRelidTypidNameIndexId as Oid,
            true,
            null_mut(),
            1,
            skey.as_mut_ptr(),
        );

        loop {
            constrTuple = systable_getnext(conscan);
            if !HeapTupleIsValid(constrTuple) {
                break;
            }
            let conform: Form_pg_constraint = GETSTRUCT(constrTuple) as Form_pg_constraint;
            let exprDatum: Datum;

            if (*conform).contype != CONSTRAINT_CHECK as c_char {
                continue;
            }

            exprDatum = heap_getattr(
                constrTuple,
                Anum_pg_constraint_conbin as c_int,
                RelationGetDescr(pg_constraint),
                &raw mut isnull,
            );
            if isnull {
                elog!(
                    ERROR,
                    "null conbin for relation \"%s\"",
                    RelationGetRelationName(rel)
                );
            } else {
                let exprString: *mut c_char;
                let expr: *mut Node;
                let mut expr_attrs: *mut Bitmapset = null_mut();

                exprString = TextDatumGetCString(exprDatum);
                expr = stringToNode(exprString) as *mut Node;
                pfree(exprString.cast());

                /* Find all attributes referenced */
                pull_varattnos(expr, 1, &raw mut expr_attrs);

                /*
                 * If the CHECK constraint contains whole-row reference then
                 * remember it.
                 */
                if bms_is_member(
                    InvalidAttrNumber - FirstLowInvalidHeapAttributeNumber,
                    expr_attrs,
                ) {
                    RememberConstraintForRebuilding((*conform).oid, tab);
                }
            }
        }
        systable_endscan(conscan);
        table_close(pg_constraint, AccessShareLock);
    }

    /*
     * Now check indexes with whole-row references. Prepare to scan pg_index
     * for entries having indrelid matching this relation.
     */
    ScanKeyInit(
        skey.as_mut_ptr(),
        Anum_pg_index_indrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationGetRelid(rel)),
    );

    pg_index = table_open(IndexRelationId as Oid, AccessShareLock);

    indscan = systable_beginscan(
        pg_index,
        IndexIndrelidIndexId as Oid,
        true,
        null_mut(),
        1,
        skey.as_mut_ptr(),
    );

    loop {
        indexTuple = systable_getnext(indscan);
        if !HeapTupleIsValid(indexTuple) {
            break;
        }
        let index: Form_pg_index = GETSTRUCT(indexTuple) as Form_pg_index;
        let mut exprDatum: Datum;

        exprDatum = heap_getattr(
            indexTuple,
            Anum_pg_index_indexprs as c_int,
            RelationGetDescr(pg_index),
            &raw mut isnull,
        );
        if !isnull {
            let exprString: *mut c_char;
            let expr: *mut Node;
            let mut expr_attrs: *mut Bitmapset = null_mut();

            exprString = TextDatumGetCString(exprDatum);
            expr = stringToNode(exprString) as *mut Node;
            pfree(exprString.cast());

            /* Find all attributes referenced */
            pull_varattnos(expr, 1, &raw mut expr_attrs);

            /*
             * If the index expression contains a whole-row reference then
             * remember it.
             */
            if bms_is_member(
                InvalidAttrNumber - FirstLowInvalidHeapAttributeNumber,
                expr_attrs,
            ) {
                RememberIndexForRebuilding((*index).indexrelid, tab);
                continue;
            }
        }

        exprDatum = heap_getattr(
            indexTuple,
            Anum_pg_index_indpred as c_int,
            RelationGetDescr(pg_index),
            &raw mut isnull,
        );
        if !isnull {
            let exprString: *mut c_char;
            let expr: *mut Node;
            let mut expr_attrs: *mut Bitmapset = null_mut();

            exprString = TextDatumGetCString(exprDatum);
            expr = stringToNode(exprString) as *mut Node;
            pfree(exprString.cast());

            /* Find all attributes referenced */
            pull_varattnos(expr, 1, &raw mut expr_attrs);

            /*
             * If the index predicate expression contains a whole-row
             * reference then remember it.
             */
            if bms_is_member(
                InvalidAttrNumber - FirstLowInvalidHeapAttributeNumber,
                expr_attrs,
            ) {
                RememberIndexForRebuilding((*index).indexrelid, tab);
            }
        }
    }

    systable_endscan(indscan);
    table_close(pg_index, AccessShareLock);
}

/*
 * Subroutine for ATExecAlterColumnType: remember that a replica identity
 * needs to be reset.
 */
unsafe fn RememberReplicaIdentityForRebuilding(indoid: Oid, tab: *mut AlteredTableInfo) {
    pg_func!(RememberReplicaIdentityForRebuilding);

    if !get_index_isreplident(indoid) {
        return;
    }

    if !(*tab).replicaIdentityIndex.is_null() {
        elog!(
            ERROR,
            "relation %u has multiple indexes marked as replica identity",
            (*tab).relid
        );
    }

    (*tab).replicaIdentityIndex = get_rel_name(indoid);
}

/*
 * Subroutine for ATExecAlterColumnType: remember any clustered index.
 */
unsafe fn RememberClusterOnForRebuilding(indoid: Oid, tab: *mut AlteredTableInfo) {
    pg_func!(RememberClusterOnForRebuilding);

    if !get_index_isclustered(indoid) {
        return;
    }

    if !(*tab).clusterOnIndex.is_null() {
        elog!(
            ERROR,
            "relation %u has multiple clustered indexes",
            (*tab).relid
        );
    }

    (*tab).clusterOnIndex = get_rel_name(indoid);
}

/*
 * Subroutine for ATExecAlterColumnType: remember that a constraint needs
 * to be rebuilt (which we might already know).
 */
unsafe fn RememberConstraintForRebuilding(conoid: Oid, tab: *mut AlteredTableInfo) {
    /*
     * This de-duplication check is critical for two independent reasons: we
     * mustn't try to recreate the same constraint twice, and if a constraint
     * depends on more than one column whose type is to be altered, we must
     * capture its definition string before applying any of the column type
     * changes.  ruleutils.c will get confused if we ask again later.
     */
    if !list_member_oid((*tab).changedConstraintOids, conoid) {
        /* OK, capture the constraint's existing definition string */
        let defstring: *mut c_char = pg_get_constraintdef_command(conoid);
        let indoid: Oid;

        /*
         * It is critical to create not-null constraints ahead of primary key
         * indexes; otherwise, the not-null constraint would be created by the
         * primary key, and the constraint name would be wrong.
         */
        if get_constraint_type(conoid) == CONSTRAINT_NOTNULL as c_char {
            (*tab).changedConstraintOids = lcons_oid(conoid, (*tab).changedConstraintOids);
            (*tab).changedConstraintDefs = lcons(defstring.cast(), (*tab).changedConstraintDefs);
        } else {
            (*tab).changedConstraintOids = lappend_oid((*tab).changedConstraintOids, conoid);
            (*tab).changedConstraintDefs = lappend((*tab).changedConstraintDefs, defstring.cast());
        }

        /*
         * For the index of a constraint, if any, remember if it is used for
         * the table's replica identity or if it is a clustered index, so that
         * ATPostAlterTypeCleanup() can queue up commands necessary to restore
         * those properties.
         */
        indoid = get_constraint_index(conoid);
        if OidIsValid(indoid) {
            RememberReplicaIdentityForRebuilding(indoid, tab);
            RememberClusterOnForRebuilding(indoid, tab);
        }
    }
}

/*
 * Subroutine for ATExecAlterColumnType: remember that an index needs
 * to be rebuilt (which we might already know).
 */
unsafe fn RememberIndexForRebuilding(indoid: Oid, tab: *mut AlteredTableInfo) {
    /*
     * This de-duplication check is critical for two independent reasons: we
     * mustn't try to recreate the same index twice, and if an index depends
     * on more than one column whose type is to be altered, we must capture
     * its definition string before applying any of the column type changes.
     * ruleutils.c will get confused if we ask again later.
     */
    if !list_member_oid((*tab).changedIndexOids, indoid) {
        /*
         * Before adding it as an index-to-rebuild, we'd better see if it
         * belongs to a constraint, and if so rebuild the constraint instead.
         * Typically this check fails, because constraint indexes normally
         * have only dependencies on their constraint.  But it's possible for
         * such an index to also have direct dependencies on table columns,
         * for example with a partial exclusion constraint.
         */
        let conoid: Oid = get_index_constraint(indoid);

        if OidIsValid(conoid) {
            RememberConstraintForRebuilding(conoid, tab);
        } else {
            /* OK, capture the index's existing definition string */
            let defstring: *mut c_char = pg_get_indexdef_string(indoid);

            (*tab).changedIndexOids = lappend_oid((*tab).changedIndexOids, indoid);
            (*tab).changedIndexDefs = lappend((*tab).changedIndexDefs, defstring.cast());

            /*
             * Remember if this index is used for the table's replica identity
             * or if it is a clustered index, so that ATPostAlterTypeCleanup()
             * can queue up commands necessary to restore those properties.
             */
            RememberReplicaIdentityForRebuilding(indoid, tab);
            RememberClusterOnForRebuilding(indoid, tab);
        }
    }
}

/*
 * Subroutine for ATExecAlterColumnType: remember that a statistics object
 * needs to be rebuilt (which we might already know).
 */
unsafe fn RememberStatisticsForRebuilding(stxoid: Oid, tab: *mut AlteredTableInfo) {
    pg_func!(RememberStatisticsForRebuilding);

    /*
     * This de-duplication check is critical for two independent reasons: we
     * mustn't try to recreate the same statistics object twice, and if the
     * statistics object depends on more than one column whose type is to be
     * altered, we must capture its definition string before applying any of
     * the type changes. ruleutils.c will get confused if we ask again later.
     */
    if !list_member_oid((*tab).changedStatisticsOids, stxoid) {
        /* OK, capture the statistics object's existing definition string */
        let defstring: *mut c_char = pg_get_statisticsobjdef_string(stxoid);
        let tup: HeapTuple;
        let statext: Form_pg_statistic_ext;

        tup = SearchSysCache1(STATEXTOID, ObjectIdGetDatum(stxoid));

        if !HeapTupleIsValid(tup) {
            /* should not happen */
            elog!(
                ERROR,
                "cache lookup failed for statistics object %u",
                stxoid
            );
        }

        statext = GETSTRUCT(tup) as Form_pg_statistic_ext;

        (*tab).changedStatisticsOids = lappend_oid((*tab).changedStatisticsOids, stxoid);
        (*tab).changedStatisticsDefs = lappend((*tab).changedStatisticsDefs, defstring.cast());

        (*tab).changedStatisticsOwners =
            lappend_oid((*tab).changedStatisticsOwners, (*statext).stxowner);

        ReleaseSysCache(tup);
    }
}

/*
 * Cleanup after we've finished all the ALTER TYPE or SET EXPRESSION
 * operations for a particular relation.  We have to drop and recreate all the
 * indexes and constraints that depend on the altered columns.  We do the
 * actual dropping here, but re-creation is managed by adding work queue
 * entries to do those steps later.
 */
unsafe fn ATPostAlterTypeCleanup(
    wqueue: *mut *mut List,
    tab: *mut AlteredTableInfo,
    lockmode: LOCKMODE,
) {
    pg_func!(ATPostAlterTypeCleanup);
    /* uninitialized in the C; set by ObjectAddressSet */
    let mut obj: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let objects: *mut ObjectAddresses;
    let mut def_item: *mut ListCell;
    let mut oid_item: *mut ListCell;
    let mut owner_item: *mut ListCell;

    /*
     * Collect all the constraints and indexes to drop so we can process them
     * in a single call.  That way we don't have to worry about dependencies
     * among them.
     */
    objects = new_object_addresses();

    /*
     * Re-parse the index and constraint definitions, and attach them to the
     * appropriate work queue entries.  We do this before dropping because in
     * the case of a constraint on another table, we might not yet have
     * exclusive lock on the table the constraint is attached to, and we need
     * to get that before reparsing/dropping.  (That's possible at least for
     * FOREIGN KEY, CHECK, and EXCLUSION constraints; in non-FK cases it
     * requires a dependency on the target table's composite type in the other
     * table's constraint expressions.)
     *
     * We can't rely on the output of deparsing to tell us which relation to
     * operate on, because concurrent activity might have made the name
     * resolve differently.  Instead, we've got to use the OID of the
     * constraint or index we're processing to figure out which relation to
     * operate on.
     */
    forboth!(
        oid_item,
        (*tab).changedConstraintOids,
        def_item,
        (*tab).changedConstraintDefs,
        {
            let oldId: Oid = lfirst_oid(oid_item);
            let tup: HeapTuple;
            let con: Form_pg_constraint;
            let relid: Oid;
            let confrelid: Oid;
            let conislocal: bool;

            tup = SearchSysCache1(CONSTROID, ObjectIdGetDatum(oldId));
            if !HeapTupleIsValid(tup) {
                /* should not happen */
                elog!(ERROR, "cache lookup failed for constraint %u", oldId);
            }
            con = GETSTRUCT(tup) as Form_pg_constraint;
            if OidIsValid((*con).conrelid) {
                relid = (*con).conrelid;
            } else {
                /* must be a domain constraint */
                relid = get_typ_typrelid(getBaseType((*con).contypid));
                if !OidIsValid(relid) {
                    elog!(
                        ERROR,
                        "could not identify relation associated with constraint %u",
                        oldId
                    );
                }
            }
            confrelid = (*con).confrelid;
            conislocal = (*con).conislocal;
            ReleaseSysCache(tup);

            ObjectAddressSet(&raw mut obj, ConstraintRelationId as Oid, oldId);
            add_exact_object_address(&raw const obj, objects);

            /*
             * If the constraint is inherited (only), we don't want to inject a
             * new definition here; it'll get recreated when
             * ATAddCheckNNConstraint recurses from adding the parent table's
             * constraint.  But we had to carry the info this far so that we can
             * drop the constraint below.
             */
            if !conislocal {
                continue;
            }

            /*
             * When rebuilding another table's constraint that references the
             * table we're modifying, we might not yet have any lock on the other
             * table, so get one now.  We'll need AccessExclusiveLock for the DROP
             * CONSTRAINT step, so there's no value in asking for anything weaker.
             */
            if relid != (*tab).relid {
                LockRelationOid(relid, AccessExclusiveLock);
            }

            /* tab->rewrite, an int, is converted to bool */
            ATPostAlterTypeParse(
                oldId,
                relid,
                confrelid,
                InvalidOid,
                *lfirst(def_item) as *mut c_char,
                wqueue,
                lockmode,
                (*tab).rewrite != 0,
            );
        }
    );
    forboth!(
        oid_item,
        (*tab).changedIndexOids,
        def_item,
        (*tab).changedIndexDefs,
        {
            let oldId: Oid = lfirst_oid(oid_item);
            let relid: Oid;

            relid = IndexGetRelation(oldId, false);

            /*
             * As above, make sure we have lock on the index's table if it's not
             * the same table.
             */
            if relid != (*tab).relid {
                LockRelationOid(relid, AccessExclusiveLock);
            }

            /* tab->rewrite, an int, is converted to bool */
            ATPostAlterTypeParse(
                oldId,
                relid,
                InvalidOid,
                InvalidOid,
                *lfirst(def_item) as *mut c_char,
                wqueue,
                lockmode,
                (*tab).rewrite != 0,
            );

            ObjectAddressSet(&raw mut obj, RelationRelationId as Oid, oldId);
            add_exact_object_address(&raw const obj, objects);
        }
    );

    /* add dependencies for new statistics */
    forthree!(
        oid_item,
        (*tab).changedStatisticsOids,
        def_item,
        (*tab).changedStatisticsDefs,
        owner_item,
        (*tab).changedStatisticsOwners,
        {
            let oldId: Oid = lfirst_oid(oid_item);
            let relid: Oid;

            relid = StatisticsGetRelation(oldId, false);

            /*
             * As above, make sure we have lock on the statistics object's table
             * if it's not the same table.  However, we take
             * ShareUpdateExclusiveLock here, aligning with the lock level used in
             * CreateStatistics and RemoveStatisticsById.
             *
             * CAUTION: this should be done after all cases that grab
             * AccessExclusiveLock, else we risk causing deadlock due to needing
             * to promote our table lock.
             */
            if relid != (*tab).relid {
                LockRelationOid(relid, ShareUpdateExclusiveLock);
            }

            /* tab->rewrite, an int, is converted to bool */
            ATPostAlterTypeParse(
                oldId,
                relid,
                InvalidOid,
                lfirst_oid(owner_item),
                *lfirst(def_item) as *mut c_char,
                wqueue,
                lockmode,
                (*tab).rewrite != 0,
            );

            ObjectAddressSet(&raw mut obj, StatisticExtRelationId as Oid, oldId);
            add_exact_object_address(&raw const obj, objects);
        }
    );

    /*
     * Queue up command to restore replica identity index marking
     */
    if !(*tab).replicaIdentityIndex.is_null() {
        let cmd: *mut AlterTableCmd = makeNode::<AlterTableCmd>(T_AlterTableCmd);
        let subcmd: *mut ReplicaIdentityStmt =
            makeNode::<ReplicaIdentityStmt>(T_ReplicaIdentityStmt);

        (*subcmd).identity_type = REPLICA_IDENTITY_INDEX as c_char;
        (*subcmd).name = (*tab).replicaIdentityIndex;
        (*cmd).subtype = AT_ReplicaIdentity;
        (*cmd).def = subcmd as *mut Node;

        /* do it after indexes and constraints */
        /* tab->subcmds[AT_PASS_OLD_CONSTR], indexed through a pointer: see AlterTablePass */
        *(*tab).subcmds.as_mut_ptr().add(AT_PASS_OLD_CONSTR as usize) = lappend(
            *(*tab).subcmds.as_mut_ptr().add(AT_PASS_OLD_CONSTR as usize),
            cmd.cast::<c_void>(),
        );
    }

    /*
     * Queue up command to restore marking of index used for cluster.
     */
    if !(*tab).clusterOnIndex.is_null() {
        let cmd: *mut AlterTableCmd = makeNode::<AlterTableCmd>(T_AlterTableCmd);

        (*cmd).subtype = AT_ClusterOn;
        (*cmd).name = (*tab).clusterOnIndex;

        /* do it after indexes and constraints */
        /* tab->subcmds[AT_PASS_OLD_CONSTR], indexed through a pointer: see AlterTablePass */
        *(*tab).subcmds.as_mut_ptr().add(AT_PASS_OLD_CONSTR as usize) = lappend(
            *(*tab).subcmds.as_mut_ptr().add(AT_PASS_OLD_CONSTR as usize),
            cmd.cast::<c_void>(),
        );
    }

    /*
     * It should be okay to use DROP_RESTRICT here, since nothing else should
     * be depending on these objects.
     */
    performMultipleDeletions(objects, DROP_RESTRICT, PERFORM_DELETION_INTERNAL);

    free_object_addresses(objects);

    /*
     * The objects will get recreated during subsequent passes over the work
     * queue.
     */
}

/*
 * Parse the previously-saved definition string for a constraint, index or
 * statistics object against the newly-established column data type(s), and
 * queue up the resulting command parsetrees for execution.
 *
 * This might fail if, for example, you have a WHERE clause that uses an
 * operator that's not available for the new column type.
 */
#[allow(clippy::too_many_arguments)]
#[allow(unused_variables)] /* lockmode is unused in the C too */
unsafe fn ATPostAlterTypeParse(
    oldId: Oid,
    oldRelId: Oid,
    refRelId: Oid,
    ownerId: Oid,
    cmd: *mut c_char,
    wqueue: *mut *mut List,
    lockmode: LOCKMODE,
    rewrite: bool,
) {
    pg_func!(ATPostAlterTypeParse);
    let raw_parsetree_list: *mut List;
    let mut querytree_list: *mut List;
    let mut list_item: *mut ListCell;
    let rel: Relation;

    /*
     * We expect that we will get only ALTER TABLE and CREATE INDEX
     * statements. Hence, there is no need to pass them through
     * parse_analyze_*() or the rewriter, but instead we need to pass them
     * through parse_utilcmd.c to make them ready for execution.
     */
    raw_parsetree_list = raw_parser(cmd, RAW_PARSE_DEFAULT);
    querytree_list = NIL;
    foreach!(list_item, raw_parsetree_list, {
        let rs: *mut RawStmt = lfirst_node::<RawStmt>(T_RawStmt, list_item);
        let mut stmt: *mut Node = (*rs).stmt;

        if IsA(stmt, T_IndexStmt) {
            querytree_list = lappend(
                querytree_list,
                transformIndexStmt(oldRelId, stmt as *mut IndexStmt, cmd).cast(),
            );
        } else if IsA(stmt, T_AlterTableStmt) {
            /* uninitialized in the C; set by transformAlterTableStmt */
            let mut beforeStmts: *mut List = NIL;
            /* uninitialized in the C; set by transformAlterTableStmt */
            let mut afterStmts: *mut List = NIL;

            stmt = transformAlterTableStmt(
                oldRelId,
                stmt as *mut AlterTableStmt,
                cmd,
                &raw mut beforeStmts,
                &raw mut afterStmts,
            ) as *mut Node;
            querytree_list = list_concat(querytree_list, beforeStmts);
            querytree_list = lappend(querytree_list, stmt.cast());
            querytree_list = list_concat(querytree_list, afterStmts);
        } else if IsA(stmt, T_CreateStatsStmt) {
            let csstmt: *mut CreateStatsStmt;

            csstmt = transformStatsStmt(oldRelId, stmt as *mut CreateStatsStmt, cmd);
            (*csstmt).owner = ownerId;

            querytree_list = lappend(querytree_list, csstmt.cast());
        } else {
            querytree_list = lappend(querytree_list, stmt.cast());
        }
    });

    /* Caller should already have acquired whatever lock we need. */
    rel = relation_open(oldRelId, NoLock);

    /*
     * Attach each generated command to the proper place in the work queue.
     * Note this could result in creation of entirely new work-queue entries.
     *
     * Also note that we have to tweak the command subtypes, because it turns
     * out that re-creation of indexes and constraints has to act a bit
     * differently from initial creation.
     */
    foreach!(list_item, querytree_list, {
        let stm: *mut Node = *lfirst(list_item) as *mut Node;
        let tab: *mut AlteredTableInfo;

        tab = ATGetQueueEntry(wqueue, rel);

        if IsA(stm, T_IndexStmt) {
            let stmt: *mut IndexStmt = stm as *mut IndexStmt;
            let newcmd: *mut AlterTableCmd;

            if !rewrite {
                TryReuseIndex(oldId, stmt);
            }
            (*stmt).reset_default_tblspc = true;
            /* keep the index's comment */
            (*stmt).idxcomment = GetComment(oldId, RelationRelationId as Oid, 0);

            newcmd = makeNode::<AlterTableCmd>(T_AlterTableCmd);
            (*newcmd).subtype = AT_ReAddIndex;
            (*newcmd).def = stmt as *mut Node;
            /* tab->subcmds[AT_PASS_OLD_INDEX], indexed through a pointer: see AlterTablePass */
            *(*tab).subcmds.as_mut_ptr().add(AT_PASS_OLD_INDEX as usize) = lappend(
                *(*tab).subcmds.as_mut_ptr().add(AT_PASS_OLD_INDEX as usize),
                newcmd.cast::<c_void>(),
            );
        } else if IsA(stm, T_AlterTableStmt) {
            let stmt: *mut AlterTableStmt = stm as *mut AlterTableStmt;
            let mut lcmd: *mut ListCell;

            foreach!(lcmd, (*stmt).cmds, {
                let cmd: *mut AlterTableCmd = lfirst_node::<AlterTableCmd>(T_AlterTableCmd, lcmd);

                if (*cmd).subtype == AT_AddIndex {
                    let indstmt: *mut IndexStmt;
                    let indoid: Oid;

                    indstmt = castNode::<IndexStmt, Node>(T_IndexStmt, (*cmd).def);
                    indoid = get_constraint_index(oldId);

                    if !rewrite {
                        TryReuseIndex(indoid, indstmt);
                    }
                    /* keep any comment on the index */
                    (*indstmt).idxcomment = GetComment(indoid, RelationRelationId as Oid, 0);
                    (*indstmt).reset_default_tblspc = true;

                    (*cmd).subtype = AT_ReAddIndex;
                    /* tab->subcmds[AT_PASS_OLD_INDEX], indexed through a pointer: see AlterTablePass */
                    *(*tab).subcmds.as_mut_ptr().add(AT_PASS_OLD_INDEX as usize) = lappend(
                        *(*tab).subcmds.as_mut_ptr().add(AT_PASS_OLD_INDEX as usize),
                        cmd.cast::<c_void>(),
                    );

                    /* recreate any comment on the constraint */
                    RebuildConstraintComment(
                        tab,
                        AT_PASS_OLD_INDEX,
                        oldId,
                        rel,
                        NIL,
                        (*indstmt).idxname,
                    );
                } else if (*cmd).subtype == AT_AddConstraint {
                    let con: *mut Constraint =
                        castNode::<Constraint, Node>(T_Constraint, (*cmd).def);

                    (*con).old_pktable_oid = refRelId;
                    /* rewriting neither side of a FK */
                    if (*con).contype == CONSTR_FOREIGN && !rewrite && (*tab).rewrite == 0 {
                        TryReuseForeignKey(oldId, con);
                    }
                    (*con).reset_default_tblspc = true;
                    (*cmd).subtype = AT_ReAddConstraint;
                    /* tab->subcmds[AT_PASS_OLD_CONSTR], indexed through a pointer: see AlterTablePass */
                    *(*tab).subcmds.as_mut_ptr().add(AT_PASS_OLD_CONSTR as usize) = lappend(
                        *(*tab).subcmds.as_mut_ptr().add(AT_PASS_OLD_CONSTR as usize),
                        cmd.cast::<c_void>(),
                    );

                    /*
                     * Recreate any comment on the constraint.  If we have
                     * recreated a primary key, then transformTableConstraint
                     * has added an unnamed not-null constraint here; skip
                     * this in that case.
                     */
                    if !(*con).conname.is_null() {
                        RebuildConstraintComment(
                            tab,
                            AT_PASS_OLD_CONSTR,
                            oldId,
                            rel,
                            NIL,
                            (*con).conname,
                        );
                    } else {
                        Assert!((*con).contype == CONSTR_NOTNULL);
                    }
                } else {
                    elog!(
                        ERROR,
                        "unexpected statement subtype: %d",
                        (*cmd).subtype as c_int
                    );
                }
            });
        } else if IsA(stm, T_AlterDomainStmt) {
            let stmt: *mut AlterDomainStmt = stm as *mut AlterDomainStmt;

            if (*stmt).subtype == AD_AddConstraint {
                let con: *mut Constraint = castNode::<Constraint, Node>(T_Constraint, (*stmt).def);
                let cmd: *mut AlterTableCmd = makeNode::<AlterTableCmd>(T_AlterTableCmd);

                (*cmd).subtype = AT_ReAddDomainConstraint;
                (*cmd).def = stmt as *mut Node;
                /* tab->subcmds[AT_PASS_OLD_CONSTR], indexed through a pointer: see AlterTablePass */
                *(*tab).subcmds.as_mut_ptr().add(AT_PASS_OLD_CONSTR as usize) = lappend(
                    *(*tab).subcmds.as_mut_ptr().add(AT_PASS_OLD_CONSTR as usize),
                    cmd.cast::<c_void>(),
                );

                /* recreate any comment on the constraint */
                RebuildConstraintComment(
                    tab,
                    AT_PASS_OLD_CONSTR,
                    oldId,
                    null_mut(),
                    (*stmt).typeName,
                    (*con).conname,
                );
            } else {
                elog!(
                    ERROR,
                    "unexpected statement subtype: %d",
                    (*stmt).subtype as c_int
                );
            }
        } else if IsA(stm, T_CreateStatsStmt) {
            let stmt: *mut CreateStatsStmt = stm as *mut CreateStatsStmt;
            let newcmd: *mut AlterTableCmd;

            /* keep the statistics object's comment */
            (*stmt).stxcomment = GetComment(oldId, StatisticExtRelationId as Oid, 0);

            newcmd = makeNode::<AlterTableCmd>(T_AlterTableCmd);
            (*newcmd).subtype = AT_ReAddStatistics;
            (*newcmd).def = stmt as *mut Node;
            /* tab->subcmds[AT_PASS_MISC], indexed through a pointer: see AlterTablePass */
            *(*tab).subcmds.as_mut_ptr().add(AT_PASS_MISC as usize) = lappend(
                *(*tab).subcmds.as_mut_ptr().add(AT_PASS_MISC as usize),
                newcmd.cast::<c_void>(),
            );
        } else {
            elog!(
                ERROR,
                "unexpected statement type: %d",
                nodeTag(stm) as c_int
            );
        }
    });

    relation_close(rel, NoLock);
}

/*
 * Subroutine for ATPostAlterTypeParse() to recreate any existing comment
 * for a table or domain constraint that is being rebuilt.
 *
 * objid is the OID of the constraint.
 * Pass "rel" for a table constraint, or "domname" (domain's qualified name
 * as a string list) for a domain constraint.
 * (We could dig that info, as well as the conname, out of the pg_constraint
 * entry; but callers already have them so might as well pass them.)
 */
unsafe fn RebuildConstraintComment(
    tab: *mut AlteredTableInfo,
    pass: AlterTablePass,
    objid: Oid,
    rel: Relation,
    domname: *mut List,
    conname: *const c_char,
) {
    let cmd: *mut CommentStmt;
    let comment_str: *mut c_char;
    let newcmd: *mut AlterTableCmd;

    /* Look for comment for object wanted, and leave if none */
    comment_str = GetComment(objid, ConstraintRelationId as Oid, 0);
    if comment_str.is_null() {
        return;
    }

    /* Build CommentStmt node, copying all input data for safety */
    cmd = makeNode::<CommentStmt>(T_CommentStmt);
    if !rel.is_null() {
        (*cmd).objtype = OBJECT_TABCONSTRAINT;
        (*cmd).object = list_make3(
            makeString(get_namespace_name(RelationGetNamespace(rel))),
            makeString(pstrdup(RelationGetRelationName(rel))),
            makeString(pstrdup(conname)),
        ) as *mut Node;
    } else {
        (*cmd).objtype = OBJECT_DOMCONSTRAINT;
        (*cmd).object = list_make2(
            makeTypeNameFromNameList(copyObject(domname)),
            makeString(pstrdup(conname)),
        ) as *mut Node;
    }
    (*cmd).comment = comment_str;

    /* Append it to list of commands */
    newcmd = makeNode::<AlterTableCmd>(T_AlterTableCmd);
    (*newcmd).subtype = AT_ReAddComment;
    (*newcmd).def = cmd as *mut Node;
    /*
     * tab->subcmds[pass], indexed through a pointer: see AlterTablePass; the
     * callers pass AT_PASS_OLD_INDEX or AT_PASS_OLD_CONSTR
     */
    *(*tab).subcmds.as_mut_ptr().add(pass as usize) = lappend(
        *(*tab).subcmds.as_mut_ptr().add(pass as usize),
        newcmd.cast::<c_void>(),
    );
}

/*
 * Subroutine for ATPostAlterTypeParse().  Calls out to CheckIndexCompatible()
 * for the real analysis, then mutates the IndexStmt based on that verdict.
 */
unsafe fn TryReuseIndex(oldId: Oid, stmt: *mut IndexStmt) {
    if CheckIndexCompatible(
        oldId,
        (*stmt).accessMethod,
        (*stmt).indexParams,
        (*stmt).excludeOpNames,
        (*stmt).iswithoutoverlaps,
    ) {
        let irel: Relation = index_open(oldId, NoLock);

        /* If it's a partitioned index, there is no storage to share. */
        if (*(*irel).rd_rel).relkind != RELKIND_PARTITIONED_INDEX as c_char {
            (*stmt).oldNumber = (*irel).rd_locator.relNumber;
            (*stmt).oldCreateSubid = (*irel).rd_createSubid;
            (*stmt).oldFirstRelfilelocatorSubid = (*irel).rd_firstRelfilelocatorSubid;
        }
        index_close(irel, NoLock);
    }
}

/*
 * Subroutine for ATPostAlterTypeParse().
 *
 * Stash the old P-F equality operator into the Constraint node, for possible
 * use by ATAddForeignKeyConstraint() in determining whether revalidation of
 * this constraint can be skipped.
 */
unsafe fn TryReuseForeignKey(oldId: Oid, con: *mut Constraint) {
    pg_func!(TryReuseForeignKey);
    let tup: HeapTuple;
    let adatum: Datum;
    let arr: *mut ArrayType;
    let rawarr: *mut Oid;
    let numkeys: c_int;
    let mut i: c_int;

    Assert!((*con).contype == CONSTR_FOREIGN);
    Assert!((*con).old_conpfeqop == NIL); /* already prepared this node */

    tup = SearchSysCache1(CONSTROID, ObjectIdGetDatum(oldId));
    if !HeapTupleIsValid(tup) {
        /* should not happen */
        elog!(ERROR, "cache lookup failed for constraint %u", oldId);
    }

    adatum = SysCacheGetAttrNotNull(CONSTROID, tup, Anum_pg_constraint_conpfeqop as AttrNumber);
    arr = DatumGetArrayTypeP(adatum); /* ensure not toasted */
    numkeys = *ARR_DIMS(arr);
    /* test follows the one in ri_FetchConstraintInfo() */
    if ARR_NDIM(arr) != 1 || ARR_HASNULL(arr) || ARR_ELEMTYPE(arr) != OIDOID as Oid {
        elog!(ERROR, "conpfeqop is not a 1-D Oid array");
    }
    rawarr = ARR_DATA_PTR(arr) as *mut Oid;

    /* stash a List of the operator Oids in our Constraint node */
    i = 0;
    while i < numkeys {
        (*con).old_conpfeqop = lappend_oid((*con).old_conpfeqop, *rawarr.add(i as usize));
        i += 1;
    }

    ReleaseSysCache(tup);
}

/*
 * ALTER COLUMN .. OPTIONS ( ... )
 *
 * Returns the address of the modified column
 */
#[allow(unused_variables)] /* lockmode is unused in the C too */
unsafe fn ATExecAlterColumnGenericOptions(
    rel: Relation,
    colName: *const c_char,
    options: *mut List,
    lockmode: LOCKMODE,
) -> ObjectAddress {
    pg_func!(ATExecAlterColumnGenericOptions);
    let ftrel: Relation;
    let attrel: Relation;
    let server: *mut ForeignServer;
    let fdw: *mut ForeignDataWrapper;
    let mut tuple: HeapTuple;
    let newtuple: HeapTuple;
    /* uninitialized in the C; set by SysCacheGetAttr */
    let mut isnull: bool = false;
    /* uninitialized in the C; zeroed by the memsets below */
    let mut repl_val: [Datum; Natts_pg_attribute as usize];
    let mut repl_null: [bool; Natts_pg_attribute as usize];
    let mut repl_repl: [bool; Natts_pg_attribute as usize];
    let mut datum: Datum;
    let fttableform: Form_pg_foreign_table;
    let atttableform: Form_pg_attribute;
    let attnum: AttrNumber;
    /* uninitialized in the C; set by ObjectAddressSubSet */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    if options == NIL {
        return InvalidObjectAddress;
    }

    /* First, determine FDW validator associated to the foreign table. */
    ftrel = table_open(ForeignTableRelationId as Oid, AccessShareLock);
    tuple = SearchSysCache1(FOREIGNTABLEREL, ObjectIdGetDatum((*rel).rd_id));
    if !HeapTupleIsValid(tuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "foreign table \"%s\" does not exist",
                RelationGetRelationName(rel)
            )
        );
    }
    fttableform = GETSTRUCT(tuple) as Form_pg_foreign_table;
    server = GetForeignServer((*fttableform).ftserver);
    fdw = GetForeignDataWrapper((*server).fdwid);

    table_close(ftrel, AccessShareLock);
    ReleaseSysCache(tuple);

    attrel = table_open(AttributeRelationId as Oid, RowExclusiveLock);
    tuple = SearchSysCacheAttName(RelationGetRelid(rel), colName);
    if !HeapTupleIsValid(tuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_COLUMN),
            errmsg!(
                "column \"%s\" of relation \"%s\" does not exist",
                colName,
                RelationGetRelationName(rel)
            )
        );
    }

    /* Prevent them from altering a system attribute */
    atttableform = GETSTRUCT(tuple) as Form_pg_attribute;
    attnum = (*atttableform).attnum;
    if attnum <= 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot alter system column \"%s\"", colName)
        );
    }

    /* Initialize buffers for new tuple values */
    /* memset(repl_val, 0, sizeof(repl_val)); */
    repl_val = [0 as Datum; Natts_pg_attribute as usize];
    /* memset(repl_null, false, sizeof(repl_null)); */
    repl_null = [false; Natts_pg_attribute as usize];
    /* memset(repl_repl, false, sizeof(repl_repl)); */
    repl_repl = [false; Natts_pg_attribute as usize];

    /* Extract the current options */
    datum = SysCacheGetAttr(
        ATTNAME,
        tuple,
        Anum_pg_attribute_attfdwoptions as AttrNumber,
        &raw mut isnull,
    );
    if isnull {
        datum = PointerGetDatum(null::<c_void>());
    }

    /* Transform the options */
    datum = transformGenericOptions(
        AttributeRelationId as Oid,
        datum,
        options,
        (*fdw).fdwvalidator,
    );

    if !DatumGetPointer(datum).is_null() {
        repl_val[(Anum_pg_attribute_attfdwoptions - 1) as usize] = datum;
    } else {
        repl_null[(Anum_pg_attribute_attfdwoptions - 1) as usize] = true;
    }

    repl_repl[(Anum_pg_attribute_attfdwoptions - 1) as usize] = true;

    /* Everything looks good - update the tuple */

    newtuple = heap_modify_tuple(
        tuple,
        RelationGetDescr(attrel),
        repl_val.as_ptr(),
        repl_null.as_ptr(),
        repl_repl.as_ptr(),
    );

    CatalogTupleUpdate(attrel, &raw const (*newtuple).t_self, newtuple);

    InvokeObjectPostAlterHook(
        RelationRelationId as Oid,
        RelationGetRelid(rel),
        (*atttableform).attnum as c_int,
    );
    ObjectAddressSubSet(
        &raw mut address,
        RelationRelationId as Oid,
        RelationGetRelid(rel),
        attnum as int32,
    );

    ReleaseSysCache(tuple);

    table_close(attrel, RowExclusiveLock);

    heap_freetuple(newtuple);

    address
}

/*
 * ALTER TABLE OWNER
 *
 * recursing is true if we are recursing from a table to its indexes,
 * sequences, or toast table.  We don't allow the ownership of those things to
 * be changed separately from the parent table.  Also, we can skip permission
 * checks (this is necessary not just an optimization, else we'd fail to
 * handle toast tables properly).
 *
 * recursing is also true if ALTER TYPE OWNER is calling us to fix up a
 * free-standing composite type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ATExecChangeOwner(
    relationOid: Oid,
    mut newOwnerId: Oid,
    recursing: bool,
    lockmode: LOCKMODE,
) {
    pg_func!(ATExecChangeOwner);
    let target_rel: Relation;
    let class_rel: Relation;
    let tuple: HeapTuple;
    let tuple_class: Form_pg_class;

    /*
     * Get exclusive lock till end of transaction on the target table. Use
     * relation_open so that we can work on indexes and sequences.
     */
    target_rel = relation_open(relationOid, lockmode);

    /* Get its pg_class tuple, too */
    class_rel = table_open(RelationRelationId as Oid, RowExclusiveLock);

    tuple = SearchSysCache1(RELOID, ObjectIdGetDatum(relationOid));
    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "cache lookup failed for relation %u", relationOid);
    }
    tuple_class = GETSTRUCT(tuple) as Form_pg_class;

    /* Can we change the ownership of this tuple? */
    match (*tuple_class).relkind as u8 {
        RELKIND_RELATION
        | RELKIND_VIEW
        | RELKIND_MATVIEW
        | RELKIND_FOREIGN_TABLE
        | RELKIND_PARTITIONED_TABLE => { /* ok to change owner */ }
        RELKIND_INDEX => {
            if !recursing {
                /*
                 * Because ALTER INDEX OWNER used to be allowed, and in fact
                 * is generated by old versions of pg_dump, we give a warning
                 * and do nothing rather than erroring out.  Also, to avoid
                 * unnecessary chatter while restoring those old dumps, say
                 * nothing at all if the command would be a no-op anyway.
                 */
                if (*tuple_class).relowner != newOwnerId {
                    ereport!(
                        WARNING,
                        errcode(ERRCODE_WRONG_OBJECT_TYPE),
                        errmsg!(
                            "cannot change owner of index \"%s\"",
                            NameStr(&raw const (*tuple_class).relname)
                        ),
                        errhint!("Change the ownership of the index's table instead.")
                    );
                }
                /* quick hack to exit via the no-op path */
                newOwnerId = (*tuple_class).relowner;
            }
        }
        RELKIND_PARTITIONED_INDEX => {
            /* if (recursing) break; */
            if !recursing {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_WRONG_OBJECT_TYPE),
                    errmsg!(
                        "cannot change owner of index \"%s\"",
                        NameStr(&raw const (*tuple_class).relname)
                    ),
                    errhint!("Change the ownership of the index's table instead.")
                );
            }
        }
        RELKIND_SEQUENCE => {
            if !recursing && (*tuple_class).relowner != newOwnerId {
                /* if it's an owned sequence, disallow changing it by itself */
                /* uninitialized in the C; set by sequenceIsOwned */
                let mut tableId: Oid = InvalidOid;
                /* uninitialized in the C; set by sequenceIsOwned */
                let mut colId: int32 = 0;

                if sequenceIsOwned(
                    relationOid,
                    DEPENDENCY_AUTO as c_char,
                    &raw mut tableId,
                    &raw mut colId,
                ) || sequenceIsOwned(
                    relationOid,
                    DEPENDENCY_INTERNAL as c_char,
                    &raw mut tableId,
                    &raw mut colId,
                ) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "cannot change owner of sequence \"%s\"",
                            NameStr(&raw const (*tuple_class).relname)
                        ),
                        errdetail!(
                            "Sequence \"%s\" is linked to table \"%s\".",
                            NameStr(&raw const (*tuple_class).relname),
                            get_rel_name(tableId)
                        )
                    );
                }
            }
        }
        RELKIND_COMPOSITE_TYPE => {
            /* if (recursing) break; */
            if !recursing {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_WRONG_OBJECT_TYPE),
                    errmsg!(
                        "\"%s\" is a composite type",
                        NameStr(&raw const (*tuple_class).relname)
                    ),
                    /* translator: %s is an SQL ALTER command */
                    errhint!("Use %s instead.", c"ALTER TYPE".as_ptr())
                );
            }
        }
        RELKIND_TOASTVALUE if recursing => { /* break */ }
        /* RELKIND_TOASTVALUE when not recursing falls through to the default */
        _ => {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!(
                    "cannot change owner of relation \"%s\"",
                    NameStr(&raw const (*tuple_class).relname)
                ),
                errdetail_relkind_not_supported((*tuple_class).relkind)
            );
        }
    }

    /*
     * If the new owner is the same as the existing owner, consider the
     * command to have succeeded.  This is for dump restoration purposes.
     */
    if (*tuple_class).relowner != newOwnerId {
        /* uninitialized in the C; only the entries marked in repl_repl are read */
        let mut repl_val: [Datum; Natts_pg_class as usize] = [0 as Datum; Natts_pg_class as usize];
        /* uninitialized in the C; zeroed by the memsets below */
        let repl_null: [bool; Natts_pg_class as usize];
        let mut repl_repl: [bool; Natts_pg_class as usize];
        let newAcl: *mut Acl;
        let aclDatum: Datum;
        /* uninitialized in the C; set by SysCacheGetAttr */
        let mut isNull: bool = false;
        let newtuple: HeapTuple;

        /* skip permission checks when recursing to index or toast table */
        if !recursing {
            /* Superusers can always do it */
            if !superuser() {
                let namespaceOid: Oid = (*tuple_class).relnamespace;
                let aclresult: AclResult;

                /* Otherwise, must be owner of the existing object */
                if !object_ownercheck(RelationRelationId as Oid, relationOid, GetUserId()) {
                    aclcheck_error(
                        ACLCHECK_NOT_OWNER,
                        get_relkind_objtype(get_rel_relkind(relationOid)),
                        RelationGetRelationName(target_rel),
                    );
                }

                /* Must be able to become new owner */
                check_can_set_role(GetUserId(), newOwnerId);

                /* New owner must have CREATE privilege on namespace */
                aclresult = object_aclcheck(
                    NamespaceRelationId as Oid,
                    namespaceOid,
                    newOwnerId,
                    ACL_CREATE as AclMode,
                );
                if aclresult != ACLCHECK_OK {
                    aclcheck_error(aclresult, OBJECT_SCHEMA, get_namespace_name(namespaceOid));
                }
            }
        }

        /* memset(repl_null, false, sizeof(repl_null)); */
        repl_null = [false; Natts_pg_class as usize];
        /* memset(repl_repl, false, sizeof(repl_repl)); */
        repl_repl = [false; Natts_pg_class as usize];

        repl_repl[(Anum_pg_class_relowner - 1) as usize] = true;
        repl_val[(Anum_pg_class_relowner - 1) as usize] = ObjectIdGetDatum(newOwnerId);

        /*
         * Determine the modified ACL for the new owner.  This is only
         * necessary when the ACL is non-null.
         */
        aclDatum = SysCacheGetAttr(
            RELOID,
            tuple,
            Anum_pg_class_relacl as AttrNumber,
            &raw mut isNull,
        );
        if !isNull {
            newAcl = aclnewowner(DatumGetAclP(aclDatum), (*tuple_class).relowner, newOwnerId);
            repl_repl[(Anum_pg_class_relacl - 1) as usize] = true;
            repl_val[(Anum_pg_class_relacl - 1) as usize] = PointerGetDatum(newAcl);
        }

        newtuple = heap_modify_tuple(
            tuple,
            RelationGetDescr(class_rel),
            repl_val.as_ptr(),
            repl_null.as_ptr(),
            repl_repl.as_ptr(),
        );

        CatalogTupleUpdate(class_rel, &raw const (*newtuple).t_self, newtuple);

        heap_freetuple(newtuple);

        /*
         * We must similarly update any per-column ACLs to reflect the new
         * owner; for neatness reasons that's split out as a subroutine.
         */
        change_owner_fix_column_acls(relationOid, (*tuple_class).relowner, newOwnerId);

        /*
         * Update owner dependency reference, if any.  A composite type has
         * none, because it's tracked for the pg_type entry instead of here;
         * indexes and TOAST tables don't have their own entries either.
         */
        if (*tuple_class).relkind != RELKIND_COMPOSITE_TYPE as c_char
            && (*tuple_class).relkind != RELKIND_INDEX as c_char
            && (*tuple_class).relkind != RELKIND_PARTITIONED_INDEX as c_char
            && (*tuple_class).relkind != RELKIND_TOASTVALUE as c_char
        {
            changeDependencyOnOwner(RelationRelationId as Oid, relationOid, newOwnerId);
        }

        /*
         * Also change the ownership of the table's row type, if it has one
         */
        if OidIsValid((*tuple_class).reltype) {
            AlterTypeOwnerInternal((*tuple_class).reltype, newOwnerId);
        }

        /*
         * If we are operating on a table or materialized view, also change
         * the ownership of any indexes and sequences that belong to the
         * relation, as well as its toast table (if it has one).
         */
        if (*tuple_class).relkind == RELKIND_RELATION as c_char
            || (*tuple_class).relkind == RELKIND_PARTITIONED_TABLE as c_char
            || (*tuple_class).relkind == RELKIND_MATVIEW as c_char
            || (*tuple_class).relkind == RELKIND_TOASTVALUE as c_char
        {
            let index_oid_list: *mut List;
            let mut i: *mut ListCell;

            /* Find all the indexes belonging to this relation */
            index_oid_list = RelationGetIndexList(target_rel);

            /* For each index, recursively change its ownership */
            foreach!(i, index_oid_list, {
                ATExecChangeOwner(lfirst_oid(i), newOwnerId, true, lockmode);
            });

            list_free(index_oid_list);
        }

        /* If it has a toast table, recurse to change its ownership */
        if (*tuple_class).reltoastrelid != InvalidOid {
            ATExecChangeOwner((*tuple_class).reltoastrelid, newOwnerId, true, lockmode);
        }

        /* If it has dependent sequences, recurse to change them too */
        change_owner_recurse_to_sequences(relationOid, newOwnerId, lockmode);
    }

    InvokeObjectPostAlterHook(RelationRelationId as Oid, relationOid, 0);

    ReleaseSysCache(tuple);
    table_close(class_rel, RowExclusiveLock);
    relation_close(target_rel, NoLock);
}

/*
 * change_owner_fix_column_acls
 *
 * Helper function for ATExecChangeOwner.  Scan the columns of the table
 * and fix any non-null column ACLs to reflect the new owner.
 */
unsafe fn change_owner_fix_column_acls(relationOid: Oid, oldOwnerId: Oid, newOwnerId: Oid) {
    let attRelation: Relation;
    let scan: SysScanDesc;
    let mut key = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let mut attributeTuple: HeapTuple;

    attRelation = table_open(AttributeRelationId as Oid, RowExclusiveLock);
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_attribute_attrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(relationOid),
    );
    scan = systable_beginscan(
        attRelation,
        AttributeRelidNumIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );
    loop {
        attributeTuple = systable_getnext(scan);
        if !HeapTupleIsValid(attributeTuple) {
            break;
        }
        let att: Form_pg_attribute = GETSTRUCT(attributeTuple) as Form_pg_attribute;
        /* uninitialized in the C; only the entries marked in repl_repl are read */
        let mut repl_val: [Datum; Natts_pg_attribute as usize] =
            [0 as Datum; Natts_pg_attribute as usize];
        /* uninitialized in the C; zeroed by the memsets below */
        let repl_null: [bool; Natts_pg_attribute as usize];
        let mut repl_repl: [bool; Natts_pg_attribute as usize];
        let newAcl: *mut Acl;
        let aclDatum: Datum;
        /* uninitialized in the C; set by heap_getattr */
        let mut isNull: bool = false;
        let newtuple: HeapTuple;

        /* Ignore dropped columns */
        if (*att).attisdropped {
            continue;
        }

        aclDatum = heap_getattr(
            attributeTuple,
            Anum_pg_attribute_attacl as c_int,
            RelationGetDescr(attRelation),
            &raw mut isNull,
        );
        /* Null ACLs do not require changes */
        if isNull {
            continue;
        }

        /* memset(repl_null, false, sizeof(repl_null)); */
        repl_null = [false; Natts_pg_attribute as usize];
        /* memset(repl_repl, false, sizeof(repl_repl)); */
        repl_repl = [false; Natts_pg_attribute as usize];

        newAcl = aclnewowner(DatumGetAclP(aclDatum), oldOwnerId, newOwnerId);
        repl_repl[(Anum_pg_attribute_attacl - 1) as usize] = true;
        repl_val[(Anum_pg_attribute_attacl - 1) as usize] = PointerGetDatum(newAcl);

        newtuple = heap_modify_tuple(
            attributeTuple,
            RelationGetDescr(attRelation),
            repl_val.as_ptr(),
            repl_null.as_ptr(),
            repl_repl.as_ptr(),
        );

        CatalogTupleUpdate(attRelation, &raw const (*newtuple).t_self, newtuple);

        heap_freetuple(newtuple);
    }
    systable_endscan(scan);
    table_close(attRelation, RowExclusiveLock);
}

/*
 * change_owner_recurse_to_sequences
 *
 * Helper function for ATExecChangeOwner.  Examines pg_depend searching
 * for sequences that are dependent on serial columns, and changes their
 * ownership.
 */
unsafe fn change_owner_recurse_to_sequences(relationOid: Oid, newOwnerId: Oid, lockmode: LOCKMODE) {
    let depRel: Relation;
    let scan: SysScanDesc;
    let mut key = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let mut tup: HeapTuple;

    /*
     * SERIAL sequences are those having an auto dependency on one of the
     * table's columns (we don't care *which* column, exactly).
     */
    depRel = table_open(DependRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_depend_refclassid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationRelationId as Oid),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_depend_refobjid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(relationOid),
    );
    /* we leave refobjsubid unspecified */

    scan = systable_beginscan(
        depRel,
        DependReferenceIndexId as Oid,
        true,
        null_mut(),
        2,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    loop {
        tup = systable_getnext(scan);
        if !HeapTupleIsValid(tup) {
            break;
        }
        let depForm: Form_pg_depend = GETSTRUCT(tup) as Form_pg_depend;
        let seqRel: Relation;

        /* skip dependencies other than auto dependencies on columns */
        if (*depForm).refobjsubid == 0
            || (*depForm).classid != RelationRelationId as Oid
            || (*depForm).objsubid != 0
            || !((*depForm).deptype == DEPENDENCY_AUTO as c_char
                || (*depForm).deptype == DEPENDENCY_INTERNAL as c_char)
        {
            continue;
        }

        /* Use relation_open just in case it's an index */
        seqRel = relation_open((*depForm).objid, lockmode);

        /* skip non-sequence relations */
        if (*RelationGetForm(seqRel)).relkind != RELKIND_SEQUENCE as c_char {
            /* No need to keep the lock */
            relation_close(seqRel, lockmode);
            continue;
        }

        /* We don't need to close the sequence while we alter it. */
        ATExecChangeOwner((*depForm).objid, newOwnerId, true, lockmode);

        /* Now we can close it.  Keep the lock till end of transaction. */
        relation_close(seqRel, NoLock);
    }

    systable_endscan(scan);

    relation_close(depRel, AccessShareLock);
}

/*
 * ALTER TABLE CLUSTER ON
 *
 * The only thing we have to do is to change the indisclustered bits.
 *
 * Return the address of the new clustering index.
 */
unsafe fn ATExecClusterOn(
    rel: Relation,
    indexName: *const c_char,
    lockmode: LOCKMODE,
) -> ObjectAddress {
    pg_func!(ATExecClusterOn);
    let indexOid: Oid;
    /* uninitialized in the C; set by ObjectAddressSet */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    indexOid = get_relname_relid(indexName, (*(*rel).rd_rel).relnamespace);

    if !OidIsValid(indexOid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "index \"%s\" for table \"%s\" does not exist",
                indexName,
                RelationGetRelationName(rel)
            )
        );
    }

    /* Check index is valid to cluster on */
    check_index_is_clusterable(rel, indexOid, lockmode);

    /* And do the work */
    mark_index_clustered(rel, indexOid, false);

    ObjectAddressSet(&raw mut address, RelationRelationId as Oid, indexOid);

    address
}

/*
 * ALTER TABLE SET WITHOUT CLUSTER
 *
 * We have to find any indexes on the table that have indisclustered bit
 * set and turn it off.
 */
#[allow(unused_variables)] /* lockmode is unused in the C too */
unsafe fn ATExecDropCluster(rel: Relation, lockmode: LOCKMODE) {
    mark_index_clustered(rel, InvalidOid, false);
}

/*
 * Preparation phase for SET ACCESS METHOD
 *
 * Check that the access method exists and determine whether a change is
 * actually needed.
 */
unsafe fn ATPrepSetAccessMethod(tab: *mut AlteredTableInfo, rel: Relation, amname: *const c_char) {
    let amoid: Oid;

    /*
     * Look up the access method name and check that it differs from the
     * table's current AM.  If DEFAULT was specified for a partitioned table
     * (amname is NULL), set it to InvalidOid to reset the catalogued AM.
     */
    if !amname.is_null() {
        amoid = get_table_am_oid(amname, false);
    } else if (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        amoid = InvalidOid;
    } else {
        amoid = get_table_am_oid(default_table_access_method, false);
    }

    /* if it's a match, phase 3 doesn't need to do anything */
    if (*(*rel).rd_rel).relam == amoid {
        return;
    }

    /* Save info for Phase 3 to do the real work */
    (*tab).rewrite |= AT_REWRITE_ACCESS_METHOD as c_int;
    (*tab).newAccessMethod = amoid;
    (*tab).chgAccessMethod = true;
}

/*
 * Special handling of ALTER TABLE SET ACCESS METHOD for relations with no
 * storage that have an interest in preserving AM.
 *
 * Since these have no storage, setting the access method is a catalog only
 * operation.
 */
unsafe fn ATExecSetAccessMethodNoStorage(rel: Relation, newAccessMethodId: Oid) {
    pg_func!(ATExecSetAccessMethodNoStorage);
    let pg_class: Relation;
    let oldAccessMethodId: Oid;
    let tuple: HeapTuple;
    let rd_rel: Form_pg_class;
    let reloid: Oid = RelationGetRelid(rel);

    /*
     * Shouldn't be called on relations having storage; these are processed in
     * phase 3.
     */
    Assert!(!RELKIND_HAS_STORAGE((*(*rel).rd_rel).relkind));

    /* Get a modifiable copy of the relation's pg_class row. */
    pg_class = table_open(RelationRelationId as Oid, RowExclusiveLock);

    tuple = SearchSysCacheCopy1(RELOID, ObjectIdGetDatum(reloid));
    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "cache lookup failed for relation %u", reloid);
    }
    rd_rel = GETSTRUCT(tuple) as Form_pg_class;

    /* Update the pg_class row. */
    oldAccessMethodId = (*rd_rel).relam;
    (*rd_rel).relam = newAccessMethodId;

    /* Leave if no update required */
    if (*rd_rel).relam == oldAccessMethodId {
        heap_freetuple(tuple);
        table_close(pg_class, RowExclusiveLock);
        return;
    }

    CatalogTupleUpdate(pg_class, &raw const (*tuple).t_self, tuple);

    /*
     * Update the dependency on the new access method.  No dependency is added
     * if the new access method is InvalidOid (default case).  Be very careful
     * that this has to compare the previous value stored in pg_class with the
     * new one.
     */
    if !OidIsValid(oldAccessMethodId) && OidIsValid((*rd_rel).relam) {
        /* uninitialized in the C; set by ObjectAddressSet */
        let mut relobj: ObjectAddress = ObjectAddress {
            classId: 0,
            objectId: 0,
            objectSubId: 0,
        };
        /* uninitialized in the C; set by ObjectAddressSet */
        let mut referenced: ObjectAddress = ObjectAddress {
            classId: 0,
            objectId: 0,
            objectSubId: 0,
        };

        /*
         * New access method is defined and there was no dependency
         * previously, so record a new one.
         */
        ObjectAddressSet(&raw mut relobj, RelationRelationId as Oid, reloid);
        ObjectAddressSet(
            &raw mut referenced,
            AccessMethodRelationId as Oid,
            (*rd_rel).relam,
        );
        recordDependencyOn(&raw const relobj, &raw const referenced, DEPENDENCY_NORMAL);
    } else if OidIsValid(oldAccessMethodId) && !OidIsValid((*rd_rel).relam) {
        /*
         * There was an access method defined, and no new one, so just remove
         * the existing dependency.
         */
        deleteDependencyRecordsForClass(
            RelationRelationId as Oid,
            reloid,
            AccessMethodRelationId as Oid,
            DEPENDENCY_NORMAL as c_char,
        );
    } else {
        Assert!(OidIsValid(oldAccessMethodId) && OidIsValid((*rd_rel).relam));

        /* Both are valid, so update the dependency */
        changeDependencyFor(
            RelationRelationId as Oid,
            reloid,
            AccessMethodRelationId as Oid,
            oldAccessMethodId,
            (*rd_rel).relam,
        );
    }

    /* make the relam and dependency changes visible */
    CommandCounterIncrement();

    InvokeObjectPostAlterHook(RelationRelationId as Oid, RelationGetRelid(rel), 0);

    heap_freetuple(tuple);
    table_close(pg_class, RowExclusiveLock);
}

/*
 * ALTER TABLE SET TABLESPACE
 */
#[allow(unused_variables)] /* lockmode is unused in the C too */
unsafe fn ATPrepSetTableSpace(
    tab: *mut AlteredTableInfo,
    rel: Relation,
    tablespacename: *const c_char,
    lockmode: LOCKMODE,
) {
    pg_func!(ATPrepSetTableSpace);
    let tablespaceId: Oid;

    /* Check that the tablespace exists */
    tablespaceId = get_tablespace_oid(tablespacename, false);

    /* Check permissions except when moving to database's default */
    if OidIsValid(tablespaceId) && tablespaceId != MyDatabaseTableSpace {
        let aclresult: AclResult;

        aclresult = object_aclcheck(
            TableSpaceRelationId as Oid,
            tablespaceId,
            GetUserId(),
            ACL_CREATE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error(aclresult, OBJECT_TABLESPACE, tablespacename);
        }
    }

    /* Save info for Phase 3 to do the real work */
    if OidIsValid((*tab).newTableSpace) {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("cannot have multiple SET TABLESPACE subcommands")
        );
    }

    (*tab).newTableSpace = tablespaceId;
}

/*
 * Set, reset, or replace reloptions.
 */
unsafe fn ATExecSetRelOptions(
    rel: Relation,
    defList: *mut List,
    operation: AlterTableType,
    lockmode: LOCKMODE,
) {
    pg_func!(ATExecSetRelOptions);
    let relid: Oid;
    let pgclass: Relation;
    let mut tuple: HeapTuple;
    let mut newtuple: HeapTuple;
    let mut datum: Datum;
    let mut newOptions: Datum;
    /* uninitialized in the C; zeroed by the memsets below */
    let mut repl_val: [Datum; Natts_pg_class as usize];
    let mut repl_null: [bool; Natts_pg_class as usize];
    let mut repl_repl: [bool; Natts_pg_class as usize];
    /* HEAP_RELOPT_NAMESPACES */
    let validnsps: [*const c_char; 2] = [c"toast".as_ptr(), null()];

    if defList == NIL && operation != AT_ReplaceRelOptions {
        return; /* nothing to do */
    }

    pgclass = table_open(RelationRelationId as Oid, RowExclusiveLock);

    /* Fetch heap tuple */
    relid = RelationGetRelid(rel);
    tuple = SearchSysCacheLocked1(RELOID, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "cache lookup failed for relation %u", relid);
    }

    if operation == AT_ReplaceRelOptions {
        /*
         * If we're supposed to replace the reloptions list, we just pretend
         * there were none before.
         */
        datum = 0 as Datum;
    } else {
        /* uninitialized in the C; set by SysCacheGetAttr */
        let mut isnull: bool = false;

        /* Get the old reloptions */
        datum = SysCacheGetAttr(
            RELOID,
            tuple,
            Anum_pg_class_reloptions as AttrNumber,
            &raw mut isnull,
        );
        if isnull {
            datum = 0 as Datum;
        }
    }

    /* Generate new proposed reloptions (text array) */
    newOptions = transformRelOptions(
        datum,
        defList,
        null(),
        validnsps.as_ptr(),
        false,
        operation == AT_ResetRelOptions,
    );

    /* Validate */
    match (*(*rel).rd_rel).relkind as u8 {
        RELKIND_RELATION | RELKIND_MATVIEW => {
            let _ = heap_reloptions((*(*rel).rd_rel).relkind, newOptions, true);
        }
        RELKIND_PARTITIONED_TABLE => {
            let _ = partitioned_table_reloptions(newOptions, true);
        }
        RELKIND_VIEW => {
            let _ = view_reloptions(newOptions, true);
        }
        RELKIND_INDEX | RELKIND_PARTITIONED_INDEX => {
            let _ = index_reloptions((*(*rel).rd_indam).amoptions, newOptions, true);
        }
        /* RELKIND_TOASTVALUE: fall through to error -- shouldn't ever get here */
        _ => {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!(
                    "cannot set options for relation \"%s\"",
                    RelationGetRelationName(rel)
                ),
                errdetail_relkind_not_supported((*(*rel).rd_rel).relkind)
            );
        }
    }

    /* Special-case validation of view options */
    if (*(*rel).rd_rel).relkind == RELKIND_VIEW as c_char {
        let view_query: *mut Query = get_view_query(rel);
        let view_options: *mut List = untransformRelOptions(newOptions);
        let mut cell: *mut ListCell;
        let mut check_option: bool = false;

        foreach!(cell, view_options, {
            let defel: *mut DefElem = *lfirst(cell) as *mut DefElem;

            if strcmp((*defel).defname, c"check_option".as_ptr()) == 0 {
                check_option = true;
            }
        });

        /*
         * If the check option is specified, look to see if the view is
         * actually auto-updatable or not.
         */
        if check_option {
            let view_updatable_error: *const c_char =
                view_query_is_auto_updatable(view_query, true);

            if !view_updatable_error.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("WITH CHECK OPTION is supported only on automatically updatable views"),
                    errhint!("%s", gettext(view_updatable_error))
                );
            }
        }
    }

    /*
     * All we need do here is update the pg_class row; the new options will be
     * propagated into relcaches during post-commit cache inval.
     */
    /* memset(repl_val, 0, sizeof(repl_val)); */
    repl_val = [0 as Datum; Natts_pg_class as usize];
    /* memset(repl_null, false, sizeof(repl_null)); */
    repl_null = [false; Natts_pg_class as usize];
    /* memset(repl_repl, false, sizeof(repl_repl)); */
    repl_repl = [false; Natts_pg_class as usize];

    if newOptions != 0 as Datum {
        repl_val[(Anum_pg_class_reloptions - 1) as usize] = newOptions;
    } else {
        repl_null[(Anum_pg_class_reloptions - 1) as usize] = true;
    }

    repl_repl[(Anum_pg_class_reloptions - 1) as usize] = true;

    newtuple = heap_modify_tuple(
        tuple,
        RelationGetDescr(pgclass),
        repl_val.as_ptr(),
        repl_null.as_ptr(),
        repl_repl.as_ptr(),
    );

    CatalogTupleUpdate(pgclass, &raw const (*newtuple).t_self, newtuple);
    UnlockTuple(pgclass, &raw const (*tuple).t_self, InplaceUpdateTupleLock);

    InvokeObjectPostAlterHook(RelationRelationId as Oid, RelationGetRelid(rel), 0);

    heap_freetuple(newtuple);

    ReleaseSysCache(tuple);

    /* repeat the whole exercise for the toast table, if there's one */
    if OidIsValid((*(*rel).rd_rel).reltoastrelid) {
        let toastrel: Relation;
        let toastid: Oid = (*(*rel).rd_rel).reltoastrelid;

        toastrel = table_open(toastid, lockmode);

        /* Fetch heap tuple */
        tuple = SearchSysCache1(RELOID, ObjectIdGetDatum(toastid));
        if !HeapTupleIsValid(tuple) {
            elog!(ERROR, "cache lookup failed for relation %u", toastid);
        }

        if operation == AT_ReplaceRelOptions {
            /*
             * If we're supposed to replace the reloptions list, we just
             * pretend there were none before.
             */
            datum = 0 as Datum;
        } else {
            /* uninitialized in the C; set by SysCacheGetAttr */
            let mut isnull: bool = false;

            /* Get the old reloptions */
            datum = SysCacheGetAttr(
                RELOID,
                tuple,
                Anum_pg_class_reloptions as AttrNumber,
                &raw mut isnull,
            );
            if isnull {
                datum = 0 as Datum;
            }
        }

        newOptions = transformRelOptions(
            datum,
            defList,
            c"toast".as_ptr(),
            validnsps.as_ptr(),
            false,
            operation == AT_ResetRelOptions,
        );

        let _ = heap_reloptions(RELKIND_TOASTVALUE as c_char, newOptions, true);

        /* memset(repl_val, 0, sizeof(repl_val)); */
        repl_val = [0 as Datum; Natts_pg_class as usize];
        /* memset(repl_null, false, sizeof(repl_null)); */
        repl_null = [false; Natts_pg_class as usize];
        /* memset(repl_repl, false, sizeof(repl_repl)); */
        repl_repl = [false; Natts_pg_class as usize];

        if newOptions != 0 as Datum {
            repl_val[(Anum_pg_class_reloptions - 1) as usize] = newOptions;
        } else {
            repl_null[(Anum_pg_class_reloptions - 1) as usize] = true;
        }

        repl_repl[(Anum_pg_class_reloptions - 1) as usize] = true;

        newtuple = heap_modify_tuple(
            tuple,
            RelationGetDescr(pgclass),
            repl_val.as_ptr(),
            repl_null.as_ptr(),
            repl_repl.as_ptr(),
        );

        CatalogTupleUpdate(pgclass, &raw const (*newtuple).t_self, newtuple);

        InvokeObjectPostAlterHookArg(
            RelationRelationId as Oid,
            RelationGetRelid(toastrel),
            0,
            InvalidOid,
            true,
        );

        heap_freetuple(newtuple);

        ReleaseSysCache(tuple);

        table_close(toastrel, NoLock);
    }

    table_close(pgclass, RowExclusiveLock);
}

/*
 * Execute ALTER TABLE SET TABLESPACE for cases where there is no tuple
 * rewriting to be done, so we just want to copy the data as fast as possible.
 */
unsafe fn ATExecSetTableSpace(tableOid: Oid, newTableSpace: Oid, lockmode: LOCKMODE) {
    let rel: Relation;
    let reltoastrelid: Oid;
    let newrelfilenumber: RelFileNumber;
    let mut newrlocator: RelFileLocator;
    let mut reltoastidxids: *mut List = NIL;
    let mut lc: *mut ListCell;

    /*
     * Need lock here in case we are recursing to toast table or index
     */
    rel = relation_open(tableOid, lockmode);

    /* Check first if relation can be moved to new tablespace */
    if !CheckRelationTableSpaceMove(rel, newTableSpace) {
        InvokeObjectPostAlterHook(RelationRelationId as Oid, RelationGetRelid(rel), 0);
        relation_close(rel, NoLock);
        return;
    }

    reltoastrelid = (*(*rel).rd_rel).reltoastrelid;
    /* Fetch the list of indexes on toast relation if necessary */
    if OidIsValid(reltoastrelid) {
        let toastRel: Relation = relation_open(reltoastrelid, lockmode);

        reltoastidxids = RelationGetIndexList(toastRel);
        relation_close(toastRel, lockmode);
    }

    /*
     * Relfilenumbers are not unique in databases across tablespaces, so we
     * need to allocate a new one in the new tablespace.
     */
    newrelfilenumber =
        GetNewRelFileNumber(newTableSpace, null_mut(), (*(*rel).rd_rel).relpersistence);

    /* Open old and new relation */
    newrlocator = (*rel).rd_locator;
    newrlocator.relNumber = newrelfilenumber;
    newrlocator.spcOid = newTableSpace;

    /* hand off to AM to actually create new rel storage and copy the data */
    if (*(*rel).rd_rel).relkind == RELKIND_INDEX as c_char {
        index_copy_data(rel, newrlocator);
    } else {
        Assert!(RELKIND_HAS_TABLE_AM((*(*rel).rd_rel).relkind));
        table_relation_copy_data(rel, &raw const newrlocator);
    }

    /*
     * Update the pg_class row.
     *
     * NB: This wouldn't work if ATExecSetTableSpace() were allowed to be
     * executed on pg_class or its indexes (the above copy wouldn't contain
     * the updated pg_class entry), but that's forbidden with
     * CheckRelationTableSpaceMove().
     */
    SetRelationTableSpace(rel, newTableSpace, newrelfilenumber);

    InvokeObjectPostAlterHook(RelationRelationId as Oid, RelationGetRelid(rel), 0);

    RelationAssumeNewRelfilelocator(rel);

    relation_close(rel, NoLock);

    /* Make sure the reltablespace change is visible */
    CommandCounterIncrement();

    /* Move associated toast relation and/or indexes, too */
    if OidIsValid(reltoastrelid) {
        ATExecSetTableSpace(reltoastrelid, newTableSpace, lockmode);
    }
    foreach!(lc, reltoastidxids, {
        ATExecSetTableSpace(lfirst_oid(lc), newTableSpace, lockmode);
    });

    /* Clean up */
    list_free(reltoastidxids);
}

/*
 * Special handling of ALTER TABLE SET TABLESPACE for relations with no
 * storage that have an interest in preserving tablespace.
 *
 * Since these have no storage the tablespace can be updated with a simple
 * metadata only operation to update the tablespace.
 */
unsafe fn ATExecSetTableSpaceNoStorage(rel: Relation, newTableSpace: Oid) {
    /*
     * Shouldn't be called on relations having storage; these are processed in
     * phase 3.
     */
    Assert!(!RELKIND_HAS_STORAGE((*(*rel).rd_rel).relkind));

    /* check if relation can be moved to its new tablespace */
    if !CheckRelationTableSpaceMove(rel, newTableSpace) {
        InvokeObjectPostAlterHook(RelationRelationId as Oid, RelationGetRelid(rel), 0);
        return;
    }

    /* Update can be done, so change reltablespace */
    SetRelationTableSpace(rel, newTableSpace, InvalidOid);

    InvokeObjectPostAlterHook(RelationRelationId as Oid, RelationGetRelid(rel), 0);

    /* Make sure the reltablespace change is visible */
    CommandCounterIncrement();
}

/*
 * Alter Table ALL ... SET TABLESPACE
 *
 * Allows a user to move all objects of some type in a given tablespace in the
 * current database to another tablespace.  Objects can be chosen based on the
 * owner of the object also, to allow users to move only their objects.
 * The user must have CREATE rights on the new tablespace, as usual.   The main
 * permissions handling is done by the lower-level table move function.
 *
 * All to-be-moved objects are locked first. If NOWAIT is specified and the
 * lock can't be acquired then we ereport(ERROR).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterTableMoveAll(stmt: *mut AlterTableMoveAllStmt) -> Oid {
    pg_func!(AlterTableMoveAll);
    let mut relations: *mut List = NIL;
    let mut l: *mut ListCell;
    let mut key = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let rel: Relation;
    let scan: TableScanDesc;
    let mut tuple: HeapTuple;
    let mut orig_tablespaceoid: Oid;
    let mut new_tablespaceoid: Oid;
    let role_oids: *mut List = roleSpecsToIds((*stmt).roles);

    /* Ensure we were not asked to move something we can't */
    if (*stmt).objtype != OBJECT_TABLE
        && (*stmt).objtype != OBJECT_INDEX
        && (*stmt).objtype != OBJECT_MATVIEW
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("only tables, indexes, and materialized views exist in tablespaces")
        );
    }

    /* Get the orig and new tablespace OIDs */
    orig_tablespaceoid = get_tablespace_oid((*stmt).orig_tablespacename, false);
    new_tablespaceoid = get_tablespace_oid((*stmt).new_tablespacename, false);

    /* Can't move shared relations in to or out of pg_global */
    /* This is also checked by ATExecSetTableSpace, but nice to stop earlier */
    if orig_tablespaceoid == GLOBALTABLESPACE_OID as Oid
        || new_tablespaceoid == GLOBALTABLESPACE_OID as Oid
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot move relations in to or out of pg_global tablespace")
        );
    }

    /*
     * Must have CREATE rights on the new tablespace, unless it is the
     * database default tablespace (which all users implicitly have CREATE
     * rights on).
     */
    if OidIsValid(new_tablespaceoid) && new_tablespaceoid != MyDatabaseTableSpace {
        let aclresult: AclResult;

        aclresult = object_aclcheck(
            TableSpaceRelationId as Oid,
            new_tablespaceoid,
            GetUserId(),
            ACL_CREATE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error(
                aclresult,
                OBJECT_TABLESPACE,
                get_tablespace_name(new_tablespaceoid),
            );
        }
    }

    /*
     * Now that the checks are done, check if we should set either to
     * InvalidOid because it is our database's default tablespace.
     */
    if orig_tablespaceoid == MyDatabaseTableSpace {
        orig_tablespaceoid = InvalidOid;
    }

    if new_tablespaceoid == MyDatabaseTableSpace {
        new_tablespaceoid = InvalidOid;
    }

    /* no-op */
    if orig_tablespaceoid == new_tablespaceoid {
        return new_tablespaceoid;
    }

    /*
     * Walk the list of objects in the tablespace and move them. This will
     * only find objects in our database, of course.
     */
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_class_reltablespace as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(orig_tablespaceoid),
    );

    rel = table_open(RelationRelationId as Oid, AccessShareLock);
    scan = table_beginscan_catalog(rel, 1, key.as_mut_ptr().cast::<ScanKeyData>());
    loop {
        tuple = heap_getnext(scan, ForwardScanDirection);
        if tuple.is_null() {
            break;
        }
        let relForm: Form_pg_class = GETSTRUCT(tuple) as Form_pg_class;
        let relOid: Oid = (*relForm).oid;

        /*
         * Do not move objects in pg_catalog as part of this, if an admin
         * really wishes to do so, they can issue the individual ALTER
         * commands directly.
         *
         * Also, explicitly avoid any shared tables, temp tables, or TOAST
         * (TOAST will be moved with the main table).
         */
        if IsCatalogNamespace((*relForm).relnamespace)
            || (*relForm).relisshared
            || isAnyTempNamespace((*relForm).relnamespace)
            || IsToastNamespace((*relForm).relnamespace)
        {
            continue;
        }

        /* Only move the object type requested */
        if ((*stmt).objtype == OBJECT_TABLE
            && (*relForm).relkind != RELKIND_RELATION as c_char
            && (*relForm).relkind != RELKIND_PARTITIONED_TABLE as c_char)
            || ((*stmt).objtype == OBJECT_INDEX
                && (*relForm).relkind != RELKIND_INDEX as c_char
                && (*relForm).relkind != RELKIND_PARTITIONED_INDEX as c_char)
            || ((*stmt).objtype == OBJECT_MATVIEW
                && (*relForm).relkind != RELKIND_MATVIEW as c_char)
        {
            continue;
        }

        /* Check if we are only moving objects owned by certain roles */
        if role_oids != NIL && !list_member_oid(role_oids, (*relForm).relowner) {
            continue;
        }

        /*
         * Handle permissions-checking here since we are locking the tables
         * and also to avoid doing a bunch of work only to fail part-way. Note
         * that permissions will also be checked by AlterTableInternal().
         *
         * Caller must be considered an owner on the table to move it.
         */
        if !object_ownercheck(RelationRelationId as Oid, relOid, GetUserId()) {
            aclcheck_error(
                ACLCHECK_NOT_OWNER,
                get_relkind_objtype(get_rel_relkind(relOid)),
                NameStr(&raw const (*relForm).relname),
            );
        }

        if (*stmt).nowait && !ConditionalLockRelationOid(relOid, AccessExclusiveLock) {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_IN_USE),
                errmsg!(
                    "aborting because lock on relation \"%s.%s\" is not available",
                    get_namespace_name((*relForm).relnamespace),
                    NameStr(&raw const (*relForm).relname)
                )
            );
        } else {
            LockRelationOid(relOid, AccessExclusiveLock);
        }

        /* Add to our list of objects to move */
        relations = lappend_oid(relations, relOid);
    }

    table_endscan(scan);
    table_close(rel, AccessShareLock);

    if relations == NIL {
        ereport!(
            NOTICE,
            errcode(ERRCODE_NO_DATA_FOUND),
            errmsg!(
                "no matching relations in tablespace \"%s\" found",
                if orig_tablespaceoid == InvalidOid {
                    c"(database default)".as_ptr()
                } else {
                    get_tablespace_name(orig_tablespaceoid) as *const c_char
                }
            )
        );
    }

    /* Everything is locked, loop through and move all of the relations. */
    foreach!(l, relations, {
        let mut cmds: *mut List = NIL;
        let cmd: *mut AlterTableCmd = makeNode::<AlterTableCmd>(T_AlterTableCmd);

        (*cmd).subtype = AT_SetTableSpace;
        (*cmd).name = (*stmt).new_tablespacename;

        cmds = lappend(cmds, cmd.cast());

        EventTriggerAlterTableStart(stmt as *const Node);
        /* OID is set by AlterTableInternal */
        AlterTableInternal(lfirst_oid(l), cmds, false);
        EventTriggerAlterTableEnd();
    });

    new_tablespaceoid
}

unsafe fn index_copy_data(rel: Relation, newrlocator: RelFileLocator) {
    let dstrel: SMgrRelation;

    /*
     * Since we copy the file directly without looking at the shared buffers,
     * we'd better first flush out any pages of the source relation that are
     * in shared buffers.  We assume no new changes will be made while we are
     * holding exclusive lock on the rel.
     */
    FlushRelationBuffers(rel);

    /*
     * Create and copy all forks of the relation, and schedule unlinking of
     * old physical files.
     *
     * NOTE: any conflict in relfilenumber value will be caught in
     * RelationCreateStorage().
     */
    dstrel = RelationCreateStorage(newrlocator, (*(*rel).rd_rel).relpersistence, true);

    /* copy main fork */
    RelationCopyStorage(
        RelationGetSmgr(rel),
        dstrel,
        MAIN_FORKNUM,
        (*(*rel).rd_rel).relpersistence,
    );

    /* copy those extra forks that exist */
    /* for (ForkNumber forkNum = MAIN_FORKNUM + 1; forkNum <= MAX_FORKNUM; forkNum++) */
    let mut forkNum: ForkNumber = MAIN_FORKNUM + 1;
    while forkNum <= MAX_FORKNUM {
        if smgrexists(RelationGetSmgr(rel), forkNum) {
            smgrcreate(dstrel, forkNum, false);

            /*
             * WAL log creation if the relation is persistent, or this is the
             * init fork of an unlogged relation.
             */
            if RelationIsPermanent(rel)
                || ((*(*rel).rd_rel).relpersistence == RELPERSISTENCE_UNLOGGED as c_char
                    && forkNum == INIT_FORKNUM)
            {
                log_smgrcreate(&raw const newrlocator, forkNum);
            }
            RelationCopyStorage(
                RelationGetSmgr(rel),
                dstrel,
                forkNum,
                (*(*rel).rd_rel).relpersistence,
            );
        }
        forkNum += 1;
    }

    /* drop old relation, and close new one */
    RelationDropStorage(rel);
    smgrclose(dstrel);
}

/*
 * ALTER TABLE ENABLE/DISABLE TRIGGER
 *
 * We just pass this off to trigger.c.
 */
unsafe fn ATExecEnableDisableTrigger(
    rel: Relation,
    trigname: *const c_char,
    fires_when: c_char,
    skip_system: bool,
    recurse: bool,
    lockmode: LOCKMODE,
) {
    EnableDisableTrigger(
        rel,
        trigname,
        InvalidOid,
        fires_when,
        skip_system,
        recurse,
        lockmode,
    );

    InvokeObjectPostAlterHook(RelationRelationId as Oid, RelationGetRelid(rel), 0);
}

/*
 * ALTER TABLE ENABLE/DISABLE RULE
 *
 * We just pass this off to rewriteDefine.c.
 */
#[allow(unused_variables)] /* lockmode is unused in the C too */
unsafe fn ATExecEnableDisableRule(
    rel: Relation,
    rulename: *const c_char,
    fires_when: c_char,
    lockmode: LOCKMODE,
) {
    EnableDisableRule(rel, rulename, fires_when);

    InvokeObjectPostAlterHook(RelationRelationId as Oid, RelationGetRelid(rel), 0);
}

/*
 * Preparation phase of [NO] INHERIT
 *
 * Check the relation defined as a child.
 */
unsafe fn ATPrepChangeInherit(child_rel: Relation) {
    pg_func!(ATPrepChangeInherit);
    if (*(*child_rel).rd_rel).reloftype != InvalidOid {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("cannot change inheritance of typed table")
        );
    }

    if (*(*child_rel).rd_rel).relispartition {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("cannot change inheritance of a partition")
        );
    }
}

/*
 * ALTER TABLE INHERIT
 *
 * Return the address of the new parent relation.
 */
#[allow(unused_variables)] /* lockmode is unused in the C too */
unsafe fn ATExecAddInherit(
    child_rel: Relation,
    parent: *mut RangeVar,
    lockmode: LOCKMODE,
) -> ObjectAddress {
    pg_func!(ATExecAddInherit);
    let parent_rel: Relation;
    let children: *mut List;
    /* uninitialized in the C; set by ObjectAddressSet */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let trigger_name: *const c_char;

    /*
     * A self-exclusive lock is needed here.  See the similar case in
     * MergeAttributes() for a full explanation.
     */
    parent_rel = table_openrv(parent, ShareUpdateExclusiveLock);

    /*
     * Must be owner of both parent and child -- child was checked by
     * ATSimplePermissions call in ATPrepCmd
     */
    ATSimplePermissions(
        AT_AddInherit,
        parent_rel,
        ATT_TABLE | ATT_PARTITIONED_TABLE | ATT_FOREIGN_TABLE,
    );

    /* Permanent rels cannot inherit from temporary ones */
    if (*(*parent_rel).rd_rel).relpersistence == RELPERSISTENCE_TEMP as c_char
        && (*(*child_rel).rd_rel).relpersistence != RELPERSISTENCE_TEMP as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "cannot inherit from temporary relation \"%s\"",
                RelationGetRelationName(parent_rel)
            )
        );
    }

    /* If parent rel is temp, it must belong to this session */
    if RELATION_IS_OTHER_TEMP(parent_rel) {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("cannot inherit from temporary relation of another session")
        );
    }

    /* Ditto for the child */
    if RELATION_IS_OTHER_TEMP(child_rel) {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("cannot inherit to temporary relation of another session")
        );
    }

    /* Prevent partitioned tables from becoming inheritance parents */
    if (*(*parent_rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "cannot inherit from partitioned table \"%s\"",
                (*parent).relname
            )
        );
    }

    /* Likewise for partitions */
    if (*(*parent_rel).rd_rel).relispartition {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("cannot inherit from a partition")
        );
    }

    /*
     * Prevent circularity by seeing if proposed parent inherits from child.
     * (In particular, this disallows making a rel inherit from itself.)
     *
     * This is not completely bulletproof because of race conditions: in
     * multi-level inheritance trees, someone else could concurrently be
     * making another inheritance link that closes the loop but does not join
     * either of the rels we have locked.  Preventing that seems to require
     * exclusive locks on the entire inheritance tree, which is a cure worse
     * than the disease.  find_all_inheritors() will cope with circularity
     * anyway, so don't sweat it too much.
     *
     * We use weakest lock we can on child's children, namely AccessShareLock.
     */
    children = find_all_inheritors(RelationGetRelid(child_rel), AccessShareLock, null_mut());

    if list_member_oid(children, RelationGetRelid(parent_rel)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_TABLE),
            errmsg!("circular inheritance not allowed"),
            errdetail!(
                "\"%s\" is already a child of \"%s\".",
                (*parent).relname,
                RelationGetRelationName(child_rel)
            )
        );
    }

    /*
     * If child_rel has row-level triggers with transition tables, we
     * currently don't allow it to become an inheritance child.  See also
     * prohibitions in ATExecAttachPartition() and CreateTrigger().
     */
    trigger_name = FindTriggerIncompatibleWithInheritance((*child_rel).trigdesc);
    if !trigger_name.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "trigger \"%s\" prevents table \"%s\" from becoming an inheritance child",
                trigger_name,
                RelationGetRelationName(child_rel)
            ),
            errdetail!(
                "ROW triggers with transition tables are not supported in inheritance hierarchies."
            )
        );
    }

    /* OK to create inheritance */
    CreateInheritance(child_rel, parent_rel, false);

    ObjectAddressSet(
        &raw mut address,
        RelationRelationId as Oid,
        RelationGetRelid(parent_rel),
    );

    /* keep our lock on the parent relation until commit */
    table_close(parent_rel, NoLock);

    address
}

/*
 * CreateInheritance
 *		Catalog manipulation portion of creating inheritance between a child
 *		table and a parent table.
 *
 * This verifies that all the columns and check constraints of the parent
 * appear in the child and that they have the same data types and expressions.
 *
 * Common to ATExecAddInherit() and ATExecAttachPartition().
 */
unsafe fn CreateInheritance(child_rel: Relation, parent_rel: Relation, ispartition: bool) {
    pg_func!(CreateInheritance);
    let catalogRelation: Relation;
    let scan: SysScanDesc;
    let mut key = MaybeUninit::<ScanKeyData>::uninit();
    let mut inheritsTuple: HeapTuple;
    let mut inhseqno: int32;

    /* Note: get RowExclusiveLock because we will write pg_inherits below. */
    catalogRelation = table_open(InheritsRelationId as Oid, RowExclusiveLock);

    /*
     * Check for duplicates in the list of parents, and determine the highest
     * inhseqno already present; we'll use the next one for the new parent.
     * Also, if proposed child is a partition, it cannot already be
     * inheriting.
     *
     * Note: we do not reject the case where the child already inherits from
     * the parent indirectly; CREATE TABLE doesn't reject comparable cases.
     */
    ScanKeyInit(
        key.as_mut_ptr(),
        Anum_pg_inherits_inhrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationGetRelid(child_rel)),
    );
    scan = systable_beginscan(
        catalogRelation,
        InheritsRelidSeqnoIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr(),
    );

    /* inhseqno sequences start at 1 */
    inhseqno = 0;
    loop {
        inheritsTuple = systable_getnext(scan);
        if !HeapTupleIsValid(inheritsTuple) {
            break;
        }
        let inh: Form_pg_inherits = GETSTRUCT(inheritsTuple) as Form_pg_inherits;

        if (*inh).inhparent == RelationGetRelid(parent_rel) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_TABLE),
                errmsg!(
                    "relation \"%s\" would be inherited from more than once",
                    RelationGetRelationName(parent_rel)
                )
            );
        }

        if (*inh).inhseqno > inhseqno {
            inhseqno = (*inh).inhseqno;
        }
    }
    systable_endscan(scan);

    /* Match up the columns and bump attinhcount as needed */
    MergeAttributesIntoExisting(child_rel, parent_rel, ispartition);

    /* Match up the constraints and bump coninhcount as needed */
    MergeConstraintsIntoExisting(child_rel, parent_rel);

    /*
     * OK, it looks valid.  Make the catalog entries that show inheritance.
     */
    StoreCatalogInheritance1(
        RelationGetRelid(child_rel),
        RelationGetRelid(parent_rel),
        inhseqno.wrapping_add(1),
        catalogRelation,
        (*(*parent_rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char,
    );

    /* Now we're done with pg_inherits */
    table_close(catalogRelation, RowExclusiveLock);
}

/*
 * Obtain the source-text form of the constraint expression for a check
 * constraint, given its pg_constraint tuple
 */
unsafe fn decompile_conbin(contup: HeapTuple, tupdesc: TupleDesc) -> *mut c_char {
    pg_func!(decompile_conbin);
    let con: Form_pg_constraint;
    /* uninitialized in the C; set by heap_getattr */
    let mut isnull: bool = false;
    let attr: Datum;
    let expr: Datum;

    con = GETSTRUCT(contup) as Form_pg_constraint;
    attr = heap_getattr(
        contup,
        Anum_pg_constraint_conbin as c_int,
        tupdesc,
        &raw mut isnull,
    );
    if isnull {
        elog!(ERROR, "null conbin for constraint %u", (*con).oid);
    }

    expr = DirectFunctionCall2(pg_get_expr, attr, ObjectIdGetDatum((*con).conrelid));
    TextDatumGetCString(expr)
}

/*
 * Determine whether two check constraints are functionally equivalent
 *
 * The test we apply is to see whether they reverse-compile to the same
 * source string.  This insulates us from issues like whether attributes
 * have the same physical column numbers in parent and child relations.
 *
 * Note that we ignore enforceability as there are cases where constraints
 * with differing enforceability are allowed.
 */
#[allow(clippy::needless_bool)] /* the C's if/else, kept */
unsafe fn constraints_equivalent(a: HeapTuple, b: HeapTuple, tupleDesc: TupleDesc) -> bool {
    let acon: Form_pg_constraint = GETSTRUCT(a) as Form_pg_constraint;
    let bcon: Form_pg_constraint = GETSTRUCT(b) as Form_pg_constraint;

    if (*acon).condeferrable != (*bcon).condeferrable
        || (*acon).condeferred != (*bcon).condeferred
        || strcmp(
            decompile_conbin(a, tupleDesc),
            decompile_conbin(b, tupleDesc),
        ) != 0
    {
        false
    } else {
        true
    }
}

/*
 * Check columns in child table match up with columns in parent, and increment
 * their attinhcount.
 *
 * Called by CreateInheritance
 *
 * Currently all parent columns must be found in child. Missing columns are an
 * error.  One day we might consider creating new columns like CREATE TABLE
 * does.  However, that is widely unpopular --- in the common use case of
 * partitioned tables it's a foot-gun.
 *
 * The data type must match exactly. If the parent column is NOT NULL then
 * the child must be as well. Defaults are not compared, however.
 */
unsafe fn MergeAttributesIntoExisting(
    child_rel: Relation,
    parent_rel: Relation,
    ispartition: bool,
) {
    pg_func!(MergeAttributesIntoExisting);
    let attrrel: Relation;
    let parent_desc: TupleDesc;

    attrrel = table_open(AttributeRelationId as Oid, RowExclusiveLock);
    parent_desc = RelationGetDescr(parent_rel);

    /* for (AttrNumber parent_attno = 1; parent_attno <= parent_desc->natts; parent_attno++) */
    let mut parent_attno: AttrNumber = 1;
    while (parent_attno as c_int) <= (*parent_desc).natts {
        let parent_att: Form_pg_attribute = TupleDescAttr(parent_desc, parent_attno as c_int - 1);
        let parent_attname: *mut c_char = NameStr(&raw const (*parent_att).attname);
        let tuple: HeapTuple;

        /* Ignore dropped columns in the parent. */
        if (*parent_att).attisdropped {
            parent_attno += 1;
            continue;
        }

        /* Find same column in child (matching on column name). */
        tuple = SearchSysCacheCopyAttName(RelationGetRelid(child_rel), parent_attname);
        if HeapTupleIsValid(tuple) {
            let child_att: Form_pg_attribute = GETSTRUCT(tuple) as Form_pg_attribute;

            if (*parent_att).atttypid != (*child_att).atttypid
                || (*parent_att).atttypmod != (*child_att).atttypmod
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg!(
                        "child table \"%s\" has different type for column \"%s\"",
                        RelationGetRelationName(child_rel),
                        parent_attname
                    )
                );
            }

            if (*parent_att).attcollation != (*child_att).attcollation {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_COLLATION_MISMATCH),
                    errmsg!(
                        "child table \"%s\" has different collation for column \"%s\"",
                        RelationGetRelationName(child_rel),
                        parent_attname
                    )
                );
            }

            /*
             * If the parent has a not-null constraint that's not NO INHERIT,
             * make sure the child has one too.
             *
             * Other constraints are checked elsewhere.
             */
            if (*parent_att).attnotnull && !(*child_att).attnotnull {
                let contup: HeapTuple;

                contup =
                    findNotNullConstraintAttnum(RelationGetRelid(parent_rel), (*parent_att).attnum);
                if HeapTupleIsValid(contup)
                    && !(*(GETSTRUCT(contup) as Form_pg_constraint)).connoinherit
                {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DATATYPE_MISMATCH),
                        errmsg!(
                            "column \"%s\" in child table \"%s\" must be marked NOT NULL",
                            parent_attname,
                            RelationGetRelationName(child_rel)
                        )
                    );
                }
            }

            /*
             * Child column must be generated if and only if parent column is.
             */
            if (*parent_att).attgenerated != 0 && (*child_att).attgenerated == 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg!(
                        "column \"%s\" in child table must be a generated column",
                        parent_attname
                    )
                );
            }
            if (*child_att).attgenerated != 0 && (*parent_att).attgenerated == 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg!(
                        "column \"%s\" in child table must not be a generated column",
                        parent_attname
                    )
                );
            }

            if (*parent_att).attgenerated != 0
                && (*child_att).attgenerated != 0
                && (*child_att).attgenerated != (*parent_att).attgenerated
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg!(
                        "column \"%s\" inherits from generated column of different kind",
                        parent_attname
                    ),
                    errdetail!(
                        "Parent column is %s, child column is %s.",
                        if (*parent_att).attgenerated == ATTRIBUTE_GENERATED_STORED as c_char {
                            c"STORED".as_ptr()
                        } else {
                            c"VIRTUAL".as_ptr()
                        },
                        if (*child_att).attgenerated == ATTRIBUTE_GENERATED_STORED as c_char {
                            c"STORED".as_ptr()
                        } else {
                            c"VIRTUAL".as_ptr()
                        }
                    )
                );
            }

            /*
             * Regular inheritance children are independent enough not to
             * inherit identity columns.  But partitions are integral part of
             * a partitioned table and inherit identity column.
             */
            if ispartition {
                (*child_att).attidentity = (*parent_att).attidentity;
            }

            /*
             * OK, bump the child column's inheritance count.  (If we fail
             * later on, this change will just roll back.)
             */
            if pg_add_s16_overflow(
                (*child_att).attinhcount,
                1,
                &raw mut (*child_att).attinhcount,
            ) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                    errmsg!("too many inheritance parents")
                );
            }

            /*
             * In case of partitions, we must enforce that value of attislocal
             * is same in all partitions. (Note: there are only inherited
             * attributes in partitions)
             */
            if (*(*parent_rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
                Assert!((*child_att).attinhcount == 1);
                (*child_att).attislocal = false;
            }

            CatalogTupleUpdate(attrrel, &raw const (*tuple).t_self, tuple);
            heap_freetuple(tuple);
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!("child table is missing column \"%s\"", parent_attname)
            );
        }
        parent_attno += 1;
    }

    table_close(attrrel, RowExclusiveLock);
}

/*
 * Check constraints in child table match up with constraints in parent,
 * and increment their coninhcount.
 *
 * Constraints that are marked ONLY in the parent are ignored.
 *
 * Called by CreateInheritance
 *
 * Currently all constraints in parent must be present in the child. One day we
 * may consider adding new constraints like CREATE TABLE does.
 *
 * XXX This is O(N^2) which may be an issue with tables with hundreds of
 * constraints. As long as tables have more like 10 constraints it shouldn't be
 * a problem though. Even 100 constraints ought not be the end of the world.
 *
 * XXX See MergeWithExistingConstraint too if you change this code.
 */
unsafe fn MergeConstraintsIntoExisting(child_rel: Relation, parent_rel: Relation) {
    pg_func!(MergeConstraintsIntoExisting);
    let constraintrel: Relation;
    let parent_scan: SysScanDesc;
    let mut parent_key = MaybeUninit::<ScanKeyData>::uninit();
    let mut parent_tuple: HeapTuple;
    let parent_relid: Oid = RelationGetRelid(parent_rel);
    let attmap: *mut AttrMap;

    constraintrel = table_open(ConstraintRelationId as Oid, RowExclusiveLock);

    /* Outer loop scans through the parent's constraint definitions */
    ScanKeyInit(
        parent_key.as_mut_ptr(),
        Anum_pg_constraint_conrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(parent_relid),
    );
    parent_scan = systable_beginscan(
        constraintrel,
        ConstraintRelidTypidNameIndexId as Oid,
        true,
        null_mut(),
        1,
        parent_key.as_mut_ptr(),
    );

    attmap = build_attrmap_by_name(
        RelationGetDescr(parent_rel),
        RelationGetDescr(child_rel),
        true,
    );

    loop {
        parent_tuple = systable_getnext(parent_scan);
        if !HeapTupleIsValid(parent_tuple) {
            break;
        }
        let parent_con: Form_pg_constraint = GETSTRUCT(parent_tuple) as Form_pg_constraint;
        let child_scan: SysScanDesc;
        let mut child_key = MaybeUninit::<ScanKeyData>::uninit();
        let mut child_tuple: HeapTuple;
        let parent_attno: AttrNumber;
        let mut found: bool = false;

        if (*parent_con).contype != CONSTRAINT_CHECK as c_char
            && (*parent_con).contype != CONSTRAINT_NOTNULL as c_char
        {
            continue;
        }

        /* if the parent's constraint is marked NO INHERIT, it's not inherited */
        if (*parent_con).connoinherit {
            continue;
        }

        if (*parent_con).contype == CONSTRAINT_NOTNULL as c_char {
            parent_attno = extractNotNullColumn(parent_tuple);
        } else {
            parent_attno = InvalidAttrNumber as AttrNumber;
        }

        /* Search for a child constraint matching this one */
        ScanKeyInit(
            child_key.as_mut_ptr(),
            Anum_pg_constraint_conrelid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(RelationGetRelid(child_rel)),
        );
        child_scan = systable_beginscan(
            constraintrel,
            ConstraintRelidTypidNameIndexId as Oid,
            true,
            null_mut(),
            1,
            child_key.as_mut_ptr(),
        );

        loop {
            child_tuple = systable_getnext(child_scan);
            if !HeapTupleIsValid(child_tuple) {
                break;
            }
            let mut child_con: Form_pg_constraint = GETSTRUCT(child_tuple) as Form_pg_constraint;
            let child_copy: HeapTuple;

            if (*child_con).contype != (*parent_con).contype {
                continue;
            }

            /*
             * CHECK constraint are matched by constraint name, NOT NULL ones
             * by attribute number.
             */
            if (*child_con).contype == CONSTRAINT_CHECK as c_char {
                if strcmp(
                    NameStr(&raw const (*parent_con).conname),
                    NameStr(&raw const (*child_con).conname),
                ) != 0
                {
                    continue;
                }
            } else if (*child_con).contype == CONSTRAINT_NOTNULL as c_char {
                let parent_attr: Form_pg_attribute;
                let child_attr: Form_pg_attribute;
                let child_attno: AttrNumber;

                parent_attr = TupleDescAttr((*parent_rel).rd_att, parent_attno as c_int - 1);
                child_attno = extractNotNullColumn(child_tuple);
                if parent_attno
                    != *(*attmap)
                        .attnums
                        .offset((child_attno as c_int - 1) as isize)
                {
                    continue;
                }

                child_attr = TupleDescAttr((*child_rel).rd_att, child_attno as c_int - 1);
                /* there shouldn't be constraints on dropped columns */
                if (*parent_attr).attisdropped || (*child_attr).attisdropped {
                    elog!(ERROR, "found not-null constraint on dropped columns");
                }
            }

            if (*child_con).contype == CONSTRAINT_CHECK as c_char
                && !constraints_equivalent(
                    parent_tuple,
                    child_tuple,
                    RelationGetDescr(constraintrel),
                )
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg!(
                        "child table \"%s\" has different definition for check constraint \"%s\"",
                        RelationGetRelationName(child_rel),
                        NameStr(&raw const (*parent_con).conname)
                    )
                );
            }

            /*
             * If the child constraint is "no inherit" then cannot merge
             */
            if (*child_con).connoinherit {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!(
                        "constraint \"%s\" conflicts with non-inherited constraint on child table \"%s\"",
                        NameStr(&raw const (*child_con).conname),
                        RelationGetRelationName(child_rel)
                    )
                );
            }

            /*
             * If the child constraint is "not valid" then cannot merge with a
             * valid parent constraint
             */
            if (*parent_con).convalidated && (*child_con).conenforced && !(*child_con).convalidated
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!(
                        "constraint \"%s\" conflicts with NOT VALID constraint on child table \"%s\"",
                        NameStr(&raw const (*child_con).conname),
                        RelationGetRelationName(child_rel)
                    )
                );
            }

            /*
             * A NOT ENFORCED child constraint cannot be merged with an
             * ENFORCED parent constraint. However, the reverse is allowed,
             * where the child constraint is ENFORCED.
             */
            if (*parent_con).conenforced && !(*child_con).conenforced {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!(
                        "constraint \"%s\" conflicts with NOT ENFORCED constraint on child table \"%s\"",
                        NameStr(&raw const (*child_con).conname),
                        RelationGetRelationName(child_rel)
                    )
                );
            }

            /*
             * OK, bump the child constraint's inheritance count.  (If we fail
             * later on, this change will just roll back.)
             */
            child_copy = heap_copytuple(child_tuple);
            child_con = GETSTRUCT(child_copy) as Form_pg_constraint;

            if pg_add_s16_overflow(
                (*child_con).coninhcount,
                1,
                &raw mut (*child_con).coninhcount,
            ) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                    errmsg!("too many inheritance parents")
                );
            }

            /*
             * In case of partitions, an inherited constraint must be
             * inherited only once since it cannot have multiple parents and
             * it is never considered local.
             */
            if (*(*parent_rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
                Assert!((*child_con).coninhcount == 1);
                (*child_con).conislocal = false;
            }

            CatalogTupleUpdate(constraintrel, &raw const (*child_copy).t_self, child_copy);
            heap_freetuple(child_copy);

            found = true;
            break;
        }

        systable_endscan(child_scan);

        if !found {
            if (*parent_con).contype == CONSTRAINT_NOTNULL as c_char {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg!(
                        "column \"%s\" in child table \"%s\" must be marked NOT NULL",
                        get_attname(parent_relid, extractNotNullColumn(parent_tuple), false),
                        RelationGetRelationName(child_rel)
                    )
                );
            }

            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "child table is missing constraint \"%s\"",
                    NameStr(&raw const (*parent_con).conname)
                )
            );
        }
    }

    systable_endscan(parent_scan);
    table_close(constraintrel, RowExclusiveLock);
}

/*
 * ALTER TABLE NO INHERIT
 *
 * Return value is the address of the relation that is no longer parent.
 */
#[allow(unused_variables)] /* lockmode is unused in the C too */
unsafe fn ATExecDropInherit(
    rel: Relation,
    parent: *mut RangeVar,
    lockmode: LOCKMODE,
) -> ObjectAddress {
    /* uninitialized in the C; set by ObjectAddressSet */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let parent_rel: Relation;

    /*
     * AccessShareLock on the parent is probably enough, seeing that DROP
     * TABLE doesn't lock parent tables at all.  We need some lock since we'll
     * be inspecting the parent's schema.
     */
    parent_rel = table_openrv(parent, AccessShareLock);

    /*
     * We don't bother to check ownership of the parent table --- ownership of
     * the child is presumed enough rights.
     */

    /* Off to RemoveInheritance() where most of the work happens */
    RemoveInheritance(rel, parent_rel, false);

    ObjectAddressSet(
        &raw mut address,
        RelationRelationId as Oid,
        RelationGetRelid(parent_rel),
    );

    /* keep our lock on the parent relation until commit */
    table_close(parent_rel, NoLock);

    address
}

/*
 * MarkInheritDetached
 *
 * Set inhdetachpending for a partition, for ATExecDetachPartition
 * in concurrent mode.  While at it, verify that no other partition is
 * already pending detach.
 */
unsafe fn MarkInheritDetached(child_rel: Relation, parent_rel: Relation) {
    pg_func!(MarkInheritDetached);
    let catalogRelation: Relation;
    let scan: SysScanDesc;
    let mut key = MaybeUninit::<ScanKeyData>::uninit();
    let mut inheritsTuple: HeapTuple;
    let mut found: bool = false;

    Assert!((*(*parent_rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char);

    /*
     * Find pg_inherits entries by inhparent.  (We need to scan them all in
     * order to verify that no other partition is pending detach.)
     */
    catalogRelation = table_open(InheritsRelationId as Oid, RowExclusiveLock);
    ScanKeyInit(
        key.as_mut_ptr(),
        Anum_pg_inherits_inhparent as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationGetRelid(parent_rel)),
    );
    scan = systable_beginscan(
        catalogRelation,
        InheritsParentIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr(),
    );

    loop {
        inheritsTuple = systable_getnext(scan);
        if !HeapTupleIsValid(inheritsTuple) {
            break;
        }
        let inhForm: Form_pg_inherits;

        inhForm = GETSTRUCT(inheritsTuple) as Form_pg_inherits;
        if (*inhForm).inhdetachpending {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "partition \"%s\" already pending detach in partitioned table \"%s.%s\"",
                    get_rel_name((*inhForm).inhrelid),
                    get_namespace_name((*(*parent_rel).rd_rel).relnamespace),
                    RelationGetRelationName(parent_rel)
                ),
                errhint!(
                    "Use ALTER TABLE ... DETACH PARTITION ... FINALIZE to complete the pending detach operation."
                )
            );
        }

        if (*inhForm).inhrelid == RelationGetRelid(child_rel) {
            let newtup: HeapTuple;

            newtup = heap_copytuple(inheritsTuple);
            (*(GETSTRUCT(newtup) as Form_pg_inherits)).inhdetachpending = true;

            CatalogTupleUpdate(catalogRelation, &raw const (*inheritsTuple).t_self, newtup);
            found = true;
            heap_freetuple(newtup);
            /* keep looking, to ensure we catch others pending detach */
        }
    }

    /* Done */
    systable_endscan(scan);
    table_close(catalogRelation, RowExclusiveLock);

    if !found {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_TABLE),
            errmsg!(
                "relation \"%s\" is not a partition of relation \"%s\"",
                RelationGetRelationName(child_rel),
                RelationGetRelationName(parent_rel)
            )
        );
    }
}

/*
 * RemoveInheritance
 *
 * Drop a parent from the child's parents. This just adjusts the attinhcount
 * and attislocal of the columns and removes the pg_inherit and pg_depend
 * entries.  expect_detached is passed down to DeleteInheritsTuple, q.v..
 *
 * If attinhcount goes to 0 then attislocal gets set to true. If it goes back
 * up attislocal stays true, which means if a child is ever removed from a
 * parent then its columns will never be automatically dropped which may
 * surprise. But at least we'll never surprise by dropping columns someone
 * isn't expecting to be dropped which would actually mean data loss.
 *
 * coninhcount and conislocal for inherited constraints are adjusted in
 * exactly the same way.
 *
 * Common to ATExecDropInherit() and ATExecDetachPartition().
 */
unsafe fn RemoveInheritance(child_rel: Relation, parent_rel: Relation, expect_detached: bool) {
    pg_func!(RemoveInheritance);
    let mut catalogRelation: Relation;
    let mut scan: SysScanDesc;
    let mut key = MaybeUninit::<[ScanKeyData; 3]>::uninit();
    let mut attributeTuple: HeapTuple;
    let mut constraintTuple: HeapTuple;
    let attmap: *mut AttrMap;
    let mut connames: *mut List;
    let mut nncolumns: *mut List;
    let found: bool;
    let is_partitioning: bool;

    is_partitioning = (*(*parent_rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char;

    found = DeleteInheritsTuple(
        RelationGetRelid(child_rel),
        RelationGetRelid(parent_rel),
        expect_detached,
        RelationGetRelationName(child_rel),
    );
    if !found {
        if is_partitioning {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_TABLE),
                errmsg!(
                    "relation \"%s\" is not a partition of relation \"%s\"",
                    RelationGetRelationName(child_rel),
                    RelationGetRelationName(parent_rel)
                )
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_TABLE),
                errmsg!(
                    "relation \"%s\" is not a parent of relation \"%s\"",
                    RelationGetRelationName(parent_rel),
                    RelationGetRelationName(child_rel)
                )
            );
        }
    }

    /*
     * Search through child columns looking for ones matching parent rel
     */
    catalogRelation = table_open(AttributeRelationId as Oid, RowExclusiveLock);
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_attribute_attrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationGetRelid(child_rel)),
    );
    scan = systable_beginscan(
        catalogRelation,
        AttributeRelidNumIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );
    loop {
        attributeTuple = systable_getnext(scan);
        if !HeapTupleIsValid(attributeTuple) {
            break;
        }
        let att: Form_pg_attribute = GETSTRUCT(attributeTuple) as Form_pg_attribute;

        /* Ignore if dropped or not inherited */
        if (*att).attisdropped {
            continue;
        }
        if (*att).attinhcount <= 0 {
            continue;
        }

        if SearchSysCacheExistsAttName(
            RelationGetRelid(parent_rel),
            NameStr(&raw const (*att).attname),
        ) {
            /* Decrement inhcount and possibly set islocal to true */
            let copyTuple: HeapTuple = heap_copytuple(attributeTuple);
            let copy_att: Form_pg_attribute = GETSTRUCT(copyTuple) as Form_pg_attribute;

            (*copy_att).attinhcount = (*copy_att).attinhcount.wrapping_sub(1);
            if (*copy_att).attinhcount == 0 {
                (*copy_att).attislocal = true;
            }

            CatalogTupleUpdate(catalogRelation, &raw const (*copyTuple).t_self, copyTuple);
            heap_freetuple(copyTuple);
        }
    }
    systable_endscan(scan);
    table_close(catalogRelation, RowExclusiveLock);

    /*
     * Likewise, find inherited check and not-null constraints and disinherit
     * them. To do this, we first need a list of the names of the parent's
     * check constraints.  (We cheat a bit by only checking for name matches,
     * assuming that the expressions will match.)
     *
     * For NOT NULL columns, we store column numbers to match, mapping them in
     * to the child rel's attribute numbers.
     */
    attmap = build_attrmap_by_name(
        RelationGetDescr(child_rel),
        RelationGetDescr(parent_rel),
        false,
    );

    catalogRelation = table_open(ConstraintRelationId as Oid, RowExclusiveLock);
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_constraint_conrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationGetRelid(parent_rel)),
    );
    scan = systable_beginscan(
        catalogRelation,
        ConstraintRelidTypidNameIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    connames = NIL;
    nncolumns = NIL;

    loop {
        constraintTuple = systable_getnext(scan);
        if !HeapTupleIsValid(constraintTuple) {
            break;
        }
        let con: Form_pg_constraint = GETSTRUCT(constraintTuple) as Form_pg_constraint;

        if (*con).connoinherit {
            continue;
        }

        if (*con).contype == CONSTRAINT_CHECK as c_char {
            connames = lappend(connames, pstrdup(NameStr(&raw const (*con).conname)).cast());
        }
        if (*con).contype == CONSTRAINT_NOTNULL as c_char {
            let parent_attno: AttrNumber = extractNotNullColumn(constraintTuple);

            nncolumns = lappend_int(
                nncolumns,
                *(*attmap)
                    .attnums
                    .offset((parent_attno as c_int - 1) as isize) as c_int,
            );
        }
    }

    systable_endscan(scan);

    /* Now scan the child's constraints to find matches */
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_constraint_conrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationGetRelid(child_rel)),
    );
    scan = systable_beginscan(
        catalogRelation,
        ConstraintRelidTypidNameIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    loop {
        constraintTuple = systable_getnext(scan);
        if !HeapTupleIsValid(constraintTuple) {
            break;
        }
        let con: Form_pg_constraint = GETSTRUCT(constraintTuple) as Form_pg_constraint;
        let mut match_: bool = false;

        /*
         * Match CHECK constraints by name, not-null constraints by column
         * number, and ignore all others.
         */
        if (*con).contype == CONSTRAINT_CHECK as c_char {
            foreach_ptr!(c_char, chkname, chkname__state, connames, {
                if (*con).contype == CONSTRAINT_CHECK as c_char
                    && strcmp(NameStr(&raw const (*con).conname), chkname) == 0
                {
                    match_ = true;
                    connames = foreach_delete_current!(connames, chkname__state);
                    break;
                }
            });
        } else if (*con).contype == CONSTRAINT_NOTNULL as c_char {
            let child_attno: AttrNumber = extractNotNullColumn(constraintTuple);

            foreach_int!(prevattno, prevattno__state, nncolumns, {
                if prevattno == child_attno as c_int {
                    match_ = true;
                    nncolumns = foreach_delete_current!(nncolumns, prevattno__state);
                    break;
                }
            });
        } else {
            continue;
        }

        if match_ {
            /* Decrement inhcount and possibly set islocal to true */
            let copyTuple: HeapTuple = heap_copytuple(constraintTuple);
            let copy_con: Form_pg_constraint = GETSTRUCT(copyTuple) as Form_pg_constraint;

            if (*copy_con).coninhcount <= 0 {
                /* shouldn't happen */
                elog!(
                    ERROR,
                    "relation %u has non-inherited constraint \"%s\"",
                    RelationGetRelid(child_rel),
                    NameStr(&raw const (*copy_con).conname)
                );
            }

            (*copy_con).coninhcount = (*copy_con).coninhcount.wrapping_sub(1);
            if (*copy_con).coninhcount == 0 {
                (*copy_con).conislocal = true;
            }

            CatalogTupleUpdate(catalogRelation, &raw const (*copyTuple).t_self, copyTuple);
            heap_freetuple(copyTuple);
        }
    }

    /* We should have matched all constraints */
    if connames != NIL || nncolumns != NIL {
        elog!(
            ERROR,
            "%d unmatched constraints while removing inheritance from \"%s\" to \"%s\"",
            list_length(connames).wrapping_add(list_length(nncolumns)),
            RelationGetRelationName(child_rel),
            RelationGetRelationName(parent_rel)
        );
    }

    systable_endscan(scan);
    table_close(catalogRelation, RowExclusiveLock);

    drop_parent_dependency(
        RelationGetRelid(child_rel),
        RelationRelationId as Oid,
        RelationGetRelid(parent_rel),
        child_dependency_type(is_partitioning),
    );

    /*
     * Post alter hook of this inherits. Since object_access_hook doesn't take
     * multiple object identifiers, we relay oid of parent relation using
     * auxiliary_id argument.
     */
    InvokeObjectPostAlterHookArg(
        InheritsRelationId as Oid,
        RelationGetRelid(child_rel),
        0,
        RelationGetRelid(parent_rel),
        false,
    );
}

/*
 * Drop the dependency created by StoreCatalogInheritance1 (CREATE TABLE
 * INHERITS/ALTER TABLE INHERIT -- refclassid will be RelationRelationId) or
 * heap_create_with_catalog (CREATE TABLE OF/ALTER TABLE OF -- refclassid will
 * be TypeRelationId).  There's no convenient way to do this, so go trawling
 * through pg_depend.
 */
unsafe fn drop_parent_dependency(
    relid: Oid,
    refclassid: Oid,
    refobjid: Oid,
    deptype: DependencyType,
) {
    let catalogRelation: Relation;
    let scan: SysScanDesc;
    let mut key = MaybeUninit::<[ScanKeyData; 3]>::uninit();
    let mut depTuple: HeapTuple;

    catalogRelation = table_open(DependRelationId as Oid, RowExclusiveLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_depend_classid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationRelationId as Oid),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_depend_objid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(relid),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(2),
        Anum_pg_depend_objsubid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_INT4EQ as RegProcedure,
        Int32GetDatum(0),
    );

    scan = systable_beginscan(
        catalogRelation,
        DependDependerIndexId as Oid,
        true,
        null_mut(),
        3,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    loop {
        depTuple = systable_getnext(scan);
        if !HeapTupleIsValid(depTuple) {
            break;
        }
        let dep: Form_pg_depend = GETSTRUCT(depTuple) as Form_pg_depend;

        /* the char deptype is converted as the C compares it with the enum */
        if (*dep).refclassid == refclassid
            && (*dep).refobjid == refobjid
            && (*dep).refobjsubid == 0
            && (*dep).deptype as DependencyType == deptype
        {
            CatalogTupleDelete(catalogRelation, &raw const (*depTuple).t_self);
        }
    }

    systable_endscan(scan);
    table_close(catalogRelation, RowExclusiveLock);
}

/*
 * ALTER TABLE OF
 *
 * Attach a table to a composite type, as though it had been created with CREATE
 * TABLE OF.  All attname, atttypid, atttypmod and attcollation must match.  The
 * subject table must not have inheritance parents.  These restrictions ensure
 * that you cannot create a configuration impossible with CREATE TABLE OF alone.
 *
 * The address of the type is returned.
 */
#[allow(unused_variables)] /* lockmode is unused in the C too */
unsafe fn ATExecAddOf(
    rel: Relation,
    ofTypename: *const TypeName,
    lockmode: LOCKMODE,
) -> ObjectAddress {
    pg_func!(ATExecAddOf);
    let relid: Oid = RelationGetRelid(rel);
    let typetuple: Type;
    let typeform: Form_pg_type;
    let typeid: Oid;
    let inheritsRelation: Relation;
    let relationRelation: Relation;
    let scan: SysScanDesc;
    let mut key = MaybeUninit::<ScanKeyData>::uninit();
    let mut table_attno: AttrNumber;
    let mut type_attno: AttrNumber;
    let typeTupleDesc: TupleDesc;
    let tableTupleDesc: TupleDesc;
    /* uninitialized in the C; every field is set below */
    let mut tableobj: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    /* uninitialized in the C; every field is set below */
    let mut typeobj: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let classtuple: HeapTuple;
    let aclresult: AclResult;

    /* Validate the type. */
    typetuple = typenameType(null_mut(), ofTypename, null_mut());
    check_of_type(typetuple);
    typeform = GETSTRUCT(typetuple) as Form_pg_type;
    typeid = (*typeform).oid;

    aclresult = object_aclcheck(
        TypeRelationId as Oid,
        typeid,
        GetUserId(),
        ACL_USAGE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error_type(aclresult, typeid);
    }

    /* Fail if the table has any inheritance parents. */
    inheritsRelation = table_open(InheritsRelationId as Oid, AccessShareLock);
    ScanKeyInit(
        key.as_mut_ptr(),
        Anum_pg_inherits_inhrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(relid),
    );
    scan = systable_beginscan(
        inheritsRelation,
        InheritsRelidSeqnoIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr(),
    );
    if HeapTupleIsValid(systable_getnext(scan)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("typed tables cannot inherit")
        );
    }
    systable_endscan(scan);
    table_close(inheritsRelation, AccessShareLock);

    /*
     * Check the tuple descriptors for compatibility.  Unlike inheritance, we
     * require that the order also match.  However, attnotnull need not match.
     */
    typeTupleDesc = lookup_rowtype_tupdesc(typeid, -1);
    tableTupleDesc = RelationGetDescr(rel);
    table_attno = 1;
    /* for (type_attno = 1; type_attno <= typeTupleDesc->natts; type_attno++) */
    type_attno = 1;
    while (type_attno as c_int) <= (*typeTupleDesc).natts {
        let type_attr: Form_pg_attribute;
        let mut table_attr: Form_pg_attribute;
        let type_attname: *const c_char;
        let table_attname: *const c_char;

        /* Get the next non-dropped type attribute. */
        type_attr = TupleDescAttr(typeTupleDesc, type_attno as c_int - 1);
        if (*type_attr).attisdropped {
            type_attno += 1;
            continue;
        }
        type_attname = NameStr(&raw const (*type_attr).attname);

        /* Get the next non-dropped table attribute. */
        /* do { ... } while (table_attr->attisdropped); */
        loop {
            if (table_attno as c_int) > (*tableTupleDesc).natts {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg!("table is missing column \"%s\"", type_attname)
                );
            }
            table_attr = TupleDescAttr(tableTupleDesc, table_attno as c_int - 1);
            table_attno += 1;
            if !(*table_attr).attisdropped {
                break;
            }
        }
        table_attname = NameStr(&raw const (*table_attr).attname);

        /* Compare name. */
        if strncmp(table_attname, type_attname, NAMEDATALEN as usize) != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "table has column \"%s\" where type requires \"%s\"",
                    table_attname,
                    type_attname
                )
            );
        }

        /* Compare type. */
        if (*table_attr).atttypid != (*type_attr).atttypid
            || (*table_attr).atttypmod != (*type_attr).atttypmod
            || (*table_attr).attcollation != (*type_attr).attcollation
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "table \"%s\" has different type for column \"%s\"",
                    RelationGetRelationName(rel),
                    type_attname
                )
            );
        }
        type_attno += 1;
    }
    ReleaseTupleDesc(typeTupleDesc);

    /* Any remaining columns at the end of the table had better be dropped. */
    /* for (; table_attno <= tableTupleDesc->natts; table_attno++) */
    while (table_attno as c_int) <= (*tableTupleDesc).natts {
        let table_attr: Form_pg_attribute = TupleDescAttr(tableTupleDesc, table_attno as c_int - 1);

        if !(*table_attr).attisdropped {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "table has extra column \"%s\"",
                    NameStr(&raw const (*table_attr).attname)
                )
            );
        }
        table_attno += 1;
    }

    /* If the table was already typed, drop the existing dependency. */
    if (*(*rel).rd_rel).reloftype != InvalidOid {
        drop_parent_dependency(
            relid,
            TypeRelationId as Oid,
            (*(*rel).rd_rel).reloftype,
            DEPENDENCY_NORMAL,
        );
    }

    /* Record a dependency on the new type. */
    tableobj.classId = RelationRelationId as Oid;
    tableobj.objectId = relid;
    tableobj.objectSubId = 0;
    typeobj.classId = TypeRelationId as Oid;
    typeobj.objectId = typeid;
    typeobj.objectSubId = 0;
    recordDependencyOn(&raw const tableobj, &raw const typeobj, DEPENDENCY_NORMAL);

    /* Update pg_class.reloftype */
    relationRelation = table_open(RelationRelationId as Oid, RowExclusiveLock);
    classtuple = SearchSysCacheCopy1(RELOID, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(classtuple) {
        elog!(ERROR, "cache lookup failed for relation %u", relid);
    }
    (*(GETSTRUCT(classtuple) as Form_pg_class)).reloftype = typeid;
    CatalogTupleUpdate(
        relationRelation,
        &raw const (*classtuple).t_self,
        classtuple,
    );

    InvokeObjectPostAlterHook(RelationRelationId as Oid, relid, 0);

    heap_freetuple(classtuple);
    table_close(relationRelation, RowExclusiveLock);

    ReleaseSysCache(typetuple);

    typeobj
}

/*
 * ALTER TABLE NOT OF
 *
 * Detach a typed table from its originating type.  Just clear reloftype and
 * remove the dependency.
 */
#[allow(unused_variables)] /* lockmode is unused in the C too */
unsafe fn ATExecDropOf(rel: Relation, lockmode: LOCKMODE) {
    pg_func!(ATExecDropOf);
    let relid: Oid = RelationGetRelid(rel);
    let relationRelation: Relation;
    let tuple: HeapTuple;

    if !OidIsValid((*(*rel).rd_rel).reloftype) {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("\"%s\" is not a typed table", RelationGetRelationName(rel))
        );
    }

    /*
     * We don't bother to check ownership of the type --- ownership of the
     * table is presumed enough rights.  No lock required on the type, either.
     */

    drop_parent_dependency(
        relid,
        TypeRelationId as Oid,
        (*(*rel).rd_rel).reloftype,
        DEPENDENCY_NORMAL,
    );

    /* Clear pg_class.reloftype */
    relationRelation = table_open(RelationRelationId as Oid, RowExclusiveLock);
    tuple = SearchSysCacheCopy1(RELOID, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "cache lookup failed for relation %u", relid);
    }
    (*(GETSTRUCT(tuple) as Form_pg_class)).reloftype = InvalidOid;
    CatalogTupleUpdate(relationRelation, &raw const (*tuple).t_self, tuple);

    InvokeObjectPostAlterHook(RelationRelationId as Oid, relid, 0);

    heap_freetuple(tuple);
    table_close(relationRelation, RowExclusiveLock);
}

/*
 * relation_mark_replica_identity: Update a table's replica identity
 *
 * Iff ri_type = REPLICA_IDENTITY_INDEX, indexOid must be the Oid of a suitable
 * index. Otherwise, it must be InvalidOid.
 *
 * Caller had better hold an exclusive lock on the relation, as the results
 * of running two of these concurrently wouldn't be pretty.
 */
unsafe fn relation_mark_replica_identity(
    rel: Relation,
    ri_type: c_char,
    indexOid: Oid,
    is_internal: bool,
) {
    pg_func!(relation_mark_replica_identity);
    let pg_index: Relation;
    let pg_class: Relation;
    let pg_class_tuple: HeapTuple;
    let mut pg_index_tuple: HeapTuple;
    let pg_class_form: Form_pg_class;
    let mut pg_index_form: Form_pg_index;
    let mut index: *mut ListCell;

    /*
     * Check whether relreplident has changed, and update it if so.
     */
    pg_class = table_open(RelationRelationId as Oid, RowExclusiveLock);
    pg_class_tuple = SearchSysCacheCopy1(RELOID, ObjectIdGetDatum(RelationGetRelid(rel)));
    if !HeapTupleIsValid(pg_class_tuple) {
        elog!(
            ERROR,
            "cache lookup failed for relation \"%s\"",
            RelationGetRelationName(rel)
        );
    }
    pg_class_form = GETSTRUCT(pg_class_tuple) as Form_pg_class;
    if (*pg_class_form).relreplident != ri_type {
        (*pg_class_form).relreplident = ri_type;
        CatalogTupleUpdate(
            pg_class,
            &raw const (*pg_class_tuple).t_self,
            pg_class_tuple,
        );
    }
    table_close(pg_class, RowExclusiveLock);
    heap_freetuple(pg_class_tuple);

    /*
     * Update the per-index indisreplident flags correctly.
     */
    pg_index = table_open(IndexRelationId as Oid, RowExclusiveLock);
    foreach!(index, RelationGetIndexList(rel), {
        let thisIndexOid: Oid = lfirst_oid(index);
        let mut dirty: bool = false;

        pg_index_tuple = SearchSysCacheCopy1(INDEXRELID, ObjectIdGetDatum(thisIndexOid));
        if !HeapTupleIsValid(pg_index_tuple) {
            elog!(ERROR, "cache lookup failed for index %u", thisIndexOid);
        }
        pg_index_form = GETSTRUCT(pg_index_tuple) as Form_pg_index;

        if thisIndexOid == indexOid {
            /* Set the bit if not already set. */
            if !(*pg_index_form).indisreplident {
                dirty = true;
                (*pg_index_form).indisreplident = true;
            }
        } else {
            /* Unset the bit if set. */
            if (*pg_index_form).indisreplident {
                dirty = true;
                (*pg_index_form).indisreplident = false;
            }
        }

        if dirty {
            CatalogTupleUpdate(
                pg_index,
                &raw const (*pg_index_tuple).t_self,
                pg_index_tuple,
            );
            InvokeObjectPostAlterHookArg(
                IndexRelationId as Oid,
                thisIndexOid,
                0,
                InvalidOid,
                is_internal,
            );

            /*
             * Invalidate the relcache for the table, so that after we commit
             * all sessions will refresh the table's replica identity index
             * before attempting any UPDATE or DELETE on the table.  (If we
             * changed the table's pg_class row above, then a relcache inval
             * is already queued due to that; but we might not have.)
             */
            CacheInvalidateRelcache(rel);
        }
        heap_freetuple(pg_index_tuple);
    });

    table_close(pg_index, RowExclusiveLock);
}

/*
 * ALTER TABLE <name> REPLICA IDENTITY ...
 */
#[allow(unused_variables)] /* lockmode is unused in the C too */
#[allow(clippy::if_same_then_else)] /* the C's three identical branches, kept */
unsafe fn ATExecReplicaIdentity(rel: Relation, stmt: *mut ReplicaIdentityStmt, lockmode: LOCKMODE) {
    pg_func!(ATExecReplicaIdentity);
    let indexOid: Oid;
    let indexRel: Relation;
    let mut key: c_int;

    if (*stmt).identity_type == REPLICA_IDENTITY_DEFAULT as c_char {
        relation_mark_replica_identity(rel, (*stmt).identity_type, InvalidOid, true);
        return;
    } else if (*stmt).identity_type == REPLICA_IDENTITY_FULL as c_char {
        relation_mark_replica_identity(rel, (*stmt).identity_type, InvalidOid, true);
        return;
    } else if (*stmt).identity_type == REPLICA_IDENTITY_NOTHING as c_char {
        relation_mark_replica_identity(rel, (*stmt).identity_type, InvalidOid, true);
        return;
    } else if (*stmt).identity_type == REPLICA_IDENTITY_INDEX as c_char {
        /* fallthrough */
    } else {
        /* the char is promoted to int and printed as unsigned, as in the C */
        elog!(
            ERROR,
            "unexpected identity type %u",
            (*stmt).identity_type as c_int as c_uint
        );
    }

    /* Check that the index exists */
    indexOid = get_relname_relid((*stmt).name, (*(*rel).rd_rel).relnamespace);
    if !OidIsValid(indexOid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "index \"%s\" for table \"%s\" does not exist",
                (*stmt).name,
                RelationGetRelationName(rel)
            )
        );
    }

    indexRel = index_open(indexOid, ShareLock);

    /* Check that the index is on the relation we're altering. */
    if (*indexRel).rd_index.is_null() || (*(*indexRel).rd_index).indrelid != RelationGetRelid(rel) {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "\"%s\" is not an index for table \"%s\"",
                RelationGetRelationName(indexRel),
                RelationGetRelationName(rel)
            )
        );
    }

    /*
     * The AM must support uniqueness, and the index must in fact be unique.
     * If we have a WITHOUT OVERLAPS constraint (identified by uniqueness +
     * exclusion), we can use that too.
     */
    if (!(*(*indexRel).rd_indam).amcanunique || !(*(*indexRel).rd_index).indisunique)
        && !((*(*indexRel).rd_index).indisunique && (*(*indexRel).rd_index).indisexclusion)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "cannot use non-unique index \"%s\" as replica identity",
                RelationGetRelationName(indexRel)
            )
        );
    }
    /* Deferred indexes are not guaranteed to be always unique. */
    if !(*(*indexRel).rd_index).indimmediate {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "cannot use non-immediate index \"%s\" as replica identity",
                RelationGetRelationName(indexRel)
            )
        );
    }
    /* Expression indexes aren't supported. */
    if RelationGetIndexExpressions(indexRel) != NIL {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "cannot use expression index \"%s\" as replica identity",
                RelationGetRelationName(indexRel)
            )
        );
    }
    /* Predicate indexes aren't supported. */
    if RelationGetIndexPredicate(indexRel) != NIL {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "cannot use partial index \"%s\" as replica identity",
                RelationGetRelationName(indexRel)
            )
        );
    }

    /* Check index for nullable columns. */
    /* for (key = 0; key < IndexRelationGetNumberOfKeyAttributes(indexRel); key++) */
    key = 0;
    while key < IndexRelationGetNumberOfKeyAttributes(indexRel) as c_int {
        let attno: int16 = *(&raw const (*(*indexRel).rd_index).indkey.values)
            .cast::<int16>()
            .add(key as usize);
        let attr: Form_pg_attribute;
        let contup: HeapTuple;
        let conForm: Form_pg_constraint;

        /*
         * Reject any other system columns.  (Going forward, we'll disallow
         * indexes containing such columns in the first place, but they might
         * exist in older branches.)
         */
        if attno <= 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
                errmsg!(
                    "index \"%s\" cannot be used as replica identity because column %d is a system column",
                    RelationGetRelationName(indexRel),
                    attno as c_int
                )
            );
        }

        attr = TupleDescAttr((*rel).rd_att, attno as c_int - 1);
        if !(*attr).attnotnull {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!(
                    "index \"%s\" cannot be used as replica identity because column \"%s\" is nullable",
                    RelationGetRelationName(indexRel),
                    NameStr(&raw const (*attr).attname)
                )
            );
        }

        /*
         * Verify that the not-null constraint for the column is valid.
         */
        contup = findNotNullConstraintAttnum(RelationGetRelid(rel), attno);
        if !HeapTupleIsValid(contup) {
            elog!(
                ERROR,
                "cache lookup failed for not-null constraint on column \"%s\" of relation \"%s\"",
                NameStr(&raw const (*attr).attname),
                RelationGetRelationName(rel)
            );
        }
        conForm = GETSTRUCT(contup) as Form_pg_constraint;
        if !(*conForm).convalidated {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "cannot use index \"%s\" as replica identity",
                    RelationGetRelationName(indexRel)
                ),
                /*- translator: third %s is a constraint characteristic such as NOT VALID */
                errdetail!(
                    "The constraint \"%s\" on column \"%s\" is marked %s.",
                    NameStr(&raw const (*conForm).conname),
                    NameStr(&raw const (*attr).attname),
                    c"NOT VALID".as_ptr()
                ),
                errhint!(
                    "You might need to validate it using %s.",
                    c"ALTER TABLE ... VALIDATE CONSTRAINT".as_ptr()
                )
            );
        }
        heap_freetuple(contup);
        key += 1;
    }

    /* This index is suitable for use as a replica identity. Mark it. */
    relation_mark_replica_identity(rel, (*stmt).identity_type, indexOid, true);

    index_close(indexRel, NoLock);
}

/*
 * ALTER TABLE ENABLE/DISABLE ROW LEVEL SECURITY
 */
unsafe fn ATExecSetRowSecurity(rel: Relation, rls: bool) {
    pg_func!(ATExecSetRowSecurity);
    let pg_class: Relation;
    let relid: Oid;
    let tuple: HeapTuple;

    relid = RelationGetRelid(rel);

    /* Pull the record for this relation and update it */
    pg_class = table_open(RelationRelationId as Oid, RowExclusiveLock);

    tuple = SearchSysCacheCopy1(RELOID, ObjectIdGetDatum(relid));

    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "cache lookup failed for relation %u", relid);
    }

    (*(GETSTRUCT(tuple) as Form_pg_class)).relrowsecurity = rls;
    CatalogTupleUpdate(pg_class, &raw const (*tuple).t_self, tuple);

    InvokeObjectPostAlterHook(RelationRelationId as Oid, RelationGetRelid(rel), 0);

    table_close(pg_class, RowExclusiveLock);
    heap_freetuple(tuple);
}

/*
 * ALTER TABLE FORCE/NO FORCE ROW LEVEL SECURITY
 */
unsafe fn ATExecForceNoForceRowSecurity(rel: Relation, force_rls: bool) {
    pg_func!(ATExecForceNoForceRowSecurity);
    let pg_class: Relation;
    let relid: Oid;
    let tuple: HeapTuple;

    relid = RelationGetRelid(rel);

    pg_class = table_open(RelationRelationId as Oid, RowExclusiveLock);

    tuple = SearchSysCacheCopy1(RELOID, ObjectIdGetDatum(relid));

    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "cache lookup failed for relation %u", relid);
    }

    (*(GETSTRUCT(tuple) as Form_pg_class)).relforcerowsecurity = force_rls;
    CatalogTupleUpdate(pg_class, &raw const (*tuple).t_self, tuple);

    InvokeObjectPostAlterHook(RelationRelationId as Oid, RelationGetRelid(rel), 0);

    table_close(pg_class, RowExclusiveLock);
    heap_freetuple(tuple);
}

/*
 * ALTER FOREIGN TABLE <name> OPTIONS (...)
 */
unsafe fn ATExecGenericOptions(rel: Relation, options: *mut List) {
    pg_func!(ATExecGenericOptions);
    let ftrel: Relation;
    let server: *mut ForeignServer;
    let fdw: *mut ForeignDataWrapper;
    let mut tuple: HeapTuple;
    /* uninitialized in the C; set by SysCacheGetAttr */
    let mut isnull: bool = false;
    /* uninitialized in the C; zeroed by the memsets below */
    let mut repl_val: [Datum; Natts_pg_foreign_table as usize];
    let mut repl_null: [bool; Natts_pg_foreign_table as usize];
    let mut repl_repl: [bool; Natts_pg_foreign_table as usize];
    let mut datum: Datum;
    let tableform: Form_pg_foreign_table;

    if options == NIL {
        return;
    }

    ftrel = table_open(ForeignTableRelationId as Oid, RowExclusiveLock);

    tuple = SearchSysCacheCopy1(FOREIGNTABLEREL, ObjectIdGetDatum((*rel).rd_id));
    if !HeapTupleIsValid(tuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "foreign table \"%s\" does not exist",
                RelationGetRelationName(rel)
            )
        );
    }
    tableform = GETSTRUCT(tuple) as Form_pg_foreign_table;
    server = GetForeignServer((*tableform).ftserver);
    fdw = GetForeignDataWrapper((*server).fdwid);

    /* memset(repl_val, 0, sizeof(repl_val)); */
    repl_val = [0 as Datum; Natts_pg_foreign_table as usize];
    /* memset(repl_null, false, sizeof(repl_null)); */
    repl_null = [false; Natts_pg_foreign_table as usize];
    /* memset(repl_repl, false, sizeof(repl_repl)); */
    repl_repl = [false; Natts_pg_foreign_table as usize];

    /* Extract the current options */
    datum = SysCacheGetAttr(
        FOREIGNTABLEREL,
        tuple,
        Anum_pg_foreign_table_ftoptions as AttrNumber,
        &raw mut isnull,
    );
    if isnull {
        datum = PointerGetDatum(null::<c_void>());
    }

    /* Transform the options */
    datum = transformGenericOptions(
        ForeignTableRelationId as Oid,
        datum,
        options,
        (*fdw).fdwvalidator,
    );

    if !DatumGetPointer(datum).is_null() {
        repl_val[(Anum_pg_foreign_table_ftoptions - 1) as usize] = datum;
    } else {
        repl_null[(Anum_pg_foreign_table_ftoptions - 1) as usize] = true;
    }

    repl_repl[(Anum_pg_foreign_table_ftoptions - 1) as usize] = true;

    /* Everything looks good - update the tuple */

    tuple = heap_modify_tuple(
        tuple,
        RelationGetDescr(ftrel),
        repl_val.as_ptr(),
        repl_null.as_ptr(),
        repl_repl.as_ptr(),
    );

    CatalogTupleUpdate(ftrel, &raw const (*tuple).t_self, tuple);

    /*
     * Invalidate relcache so that all sessions will refresh any cached plans
     * that might depend on the old options.
     */
    CacheInvalidateRelcache(rel);

    InvokeObjectPostAlterHook(ForeignTableRelationId as Oid, RelationGetRelid(rel), 0);

    table_close(ftrel, RowExclusiveLock);

    heap_freetuple(tuple);
}

/*
 * ALTER TABLE ALTER COLUMN SET COMPRESSION
 *
 * Return value is the address of the modified column
 */
unsafe fn ATExecSetCompression(
    rel: Relation,
    column: *const c_char,
    newValue: *mut Node,
    lockmode: LOCKMODE,
) -> ObjectAddress {
    pg_func!(ATExecSetCompression);
    let attrel: Relation;
    let tuple: HeapTuple;
    let atttableform: Form_pg_attribute;
    let attnum: AttrNumber;
    let compression: *mut c_char;
    let cmethod: c_char;
    /* uninitialized in the C; set by ObjectAddressSubSet */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    compression = strVal(newValue);

    attrel = table_open(AttributeRelationId as Oid, RowExclusiveLock);

    /* copy the cache entry so we can scribble on it below */
    tuple = SearchSysCacheCopyAttName(RelationGetRelid(rel), column);
    if !HeapTupleIsValid(tuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_COLUMN),
            errmsg!(
                "column \"%s\" of relation \"%s\" does not exist",
                column,
                RelationGetRelationName(rel)
            )
        );
    }

    /* prevent them from altering a system attribute */
    atttableform = GETSTRUCT(tuple) as Form_pg_attribute;
    attnum = (*atttableform).attnum;
    if attnum <= 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot alter system column \"%s\"", column)
        );
    }

    /*
     * Check that column type is compressible, then get the attribute
     * compression method code
     */
    cmethod = GetAttributeCompression((*atttableform).atttypid, compression);

    /* update pg_attribute entry */
    (*atttableform).attcompression = cmethod;
    CatalogTupleUpdate(attrel, &raw const (*tuple).t_self, tuple);

    InvokeObjectPostAlterHook(
        RelationRelationId as Oid,
        RelationGetRelid(rel),
        attnum as c_int,
    );

    /*
     * Apply the change to indexes as well (only for simple index columns,
     * matching behavior of index.c ConstructTupleDescriptor()).
     */
    SetIndexStorageProperties(rel, attrel, attnum, false, 0, true, cmethod, lockmode);

    heap_freetuple(tuple);

    table_close(attrel, RowExclusiveLock);

    /* make changes visible */
    CommandCounterIncrement();

    ObjectAddressSubSet(
        &raw mut address,
        RelationRelationId as Oid,
        RelationGetRelid(rel),
        attnum as int32,
    );
    address
}

/*
 * Preparation phase for SET LOGGED/UNLOGGED
 *
 * This verifies that we're not trying to change a temp table.  Also,
 * existing foreign key constraints are checked to avoid ending up with
 * permanent tables referencing unlogged tables.
 */
unsafe fn ATPrepChangePersistence(tab: *mut AlteredTableInfo, rel: Relation, toLogged: bool) {
    pg_func!(ATPrepChangePersistence);
    let pg_constraint: Relation;
    let mut tuple: HeapTuple;
    let scan: SysScanDesc;
    let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();

    /*
     * Disallow changing status for a temp table.  Also verify whether we can
     * get away with doing nothing; in such cases we don't need to run the
     * checks below, either.
     */
    match (*(*rel).rd_rel).relpersistence as u8 {
        RELPERSISTENCE_TEMP => {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!(
                    "cannot change logged status of table \"%s\" because it is temporary",
                    RelationGetRelationName(rel)
                ),
                errtable(rel)
            );
        }
        RELPERSISTENCE_PERMANENT => {
            if toLogged {
                /* nothing to do */
                return;
            }
        }
        RELPERSISTENCE_UNLOGGED => {
            if !toLogged {
                /* nothing to do */
                return;
            }
        }
        _ => { /* the C's switch has no default */ }
    }

    /*
     * UNLOGGED tables can neither be published nor be named in a
     * publication's EXCEPT clause, so reject the change if the table is
     * referenced by any publication.
     */
    if !toLogged && RelationHasPublication(RelationGetRelid(rel)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "cannot change table \"%s\" to unlogged because it is referenced by a publication",
                RelationGetRelationName(rel)
            ),
            errdetail!("Unlogged relations cannot be published or excluded via an EXCEPT clause."),
            errhint!(
                "Drop the table from the publication, or remove it from the publication's EXCEPT clause, first."
            )
        );
    }

    /*
     * Check existing foreign key constraints to preserve the invariant that
     * permanent tables cannot reference unlogged ones.  Self-referencing
     * foreign keys can safely be ignored.
     */
    pg_constraint = table_open(ConstraintRelationId as Oid, AccessShareLock);

    /*
     * Scan conrelid if changing to permanent, else confrelid.  This also
     * determines whether a useful index exists.
     */
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        (if toLogged {
            Anum_pg_constraint_conrelid
        } else {
            Anum_pg_constraint_confrelid
        }) as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationGetRelid(rel)),
    );
    scan = systable_beginscan(
        pg_constraint,
        if toLogged {
            ConstraintRelidTypidNameIndexId as Oid
        } else {
            InvalidOid
        },
        true,
        null_mut(),
        1,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    loop {
        tuple = systable_getnext(scan);
        if !HeapTupleIsValid(tuple) {
            break;
        }
        let con: Form_pg_constraint = GETSTRUCT(tuple) as Form_pg_constraint;

        if (*con).contype == CONSTRAINT_FOREIGN as c_char {
            let foreignrelid: Oid;
            let foreignrel: Relation;

            /* the opposite end of what we used as scankey */
            foreignrelid = if toLogged {
                (*con).confrelid
            } else {
                (*con).conrelid
            };

            /* ignore if self-referencing */
            if RelationGetRelid(rel) == foreignrelid {
                continue;
            }

            foreignrel = relation_open(foreignrelid, AccessShareLock);

            if toLogged {
                if !RelationIsPermanent(foreignrel) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                        errmsg!(
                            "could not change table \"%s\" to logged because it references unlogged table \"%s\"",
                            RelationGetRelationName(rel),
                            RelationGetRelationName(foreignrel)
                        ),
                        errtableconstraint(rel, NameStr(&raw const (*con).conname))
                    );
                }
            } else {
                if RelationIsPermanent(foreignrel) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                        errmsg!(
                            "could not change table \"%s\" to unlogged because it references logged table \"%s\"",
                            RelationGetRelationName(rel),
                            RelationGetRelationName(foreignrel)
                        ),
                        errtableconstraint(rel, NameStr(&raw const (*con).conname))
                    );
                }
            }

            relation_close(foreignrel, AccessShareLock);
        }
    }

    systable_endscan(scan);

    table_close(pg_constraint, AccessShareLock);

    /* force rewrite if necessary; see comment in ATRewriteTables */
    (*tab).rewrite |= AT_REWRITE_ALTER_PERSISTENCE as c_int;
    if toLogged {
        (*tab).newrelpersistence = RELPERSISTENCE_PERMANENT as c_char;
    } else {
        (*tab).newrelpersistence = RELPERSISTENCE_UNLOGGED as c_char;
    }
    (*tab).chgPersistence = true;
}

/*
 * Execute ALTER TABLE SET SCHEMA
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterTableNamespace(
    stmt: *mut AlterObjectSchemaStmt,
    oldschema: *mut Oid,
) -> ObjectAddress {
    pg_func!(AlterTableNamespace);
    let rel: Relation;
    let relid: Oid;
    let oldNspOid: Oid;
    let nspOid: Oid;
    let newrv: *mut RangeVar;
    let objsMoved: *mut ObjectAddresses;
    /* uninitialized in the C; set by ObjectAddressSet */
    let mut myself: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    relid = RangeVarGetRelidExtended(
        (*stmt).relation,
        AccessExclusiveLock,
        if (*stmt).missing_ok {
            RVR_MISSING_OK as uint32
        } else {
            0
        },
        Some(RangeVarCallbackForAlterRelation),
        stmt.cast::<c_void>(),
    );

    if !OidIsValid(relid) {
        ereport!(
            NOTICE,
            errmsg!(
                "relation \"%s\" does not exist, skipping",
                (*(*stmt).relation).relname
            )
        );
        return InvalidObjectAddress;
    }

    rel = relation_open(relid, NoLock);

    oldNspOid = RelationGetNamespace(rel);

    /* If it's an owned sequence, disallow moving it by itself. */
    if (*(*rel).rd_rel).relkind == RELKIND_SEQUENCE as c_char {
        /* uninitialized in the C; set by sequenceIsOwned */
        let mut tableId: Oid = InvalidOid;
        /* uninitialized in the C; set by sequenceIsOwned */
        let mut colId: int32 = 0;

        if sequenceIsOwned(
            relid,
            DEPENDENCY_AUTO as c_char,
            &raw mut tableId,
            &raw mut colId,
        ) || sequenceIsOwned(
            relid,
            DEPENDENCY_INTERNAL as c_char,
            &raw mut tableId,
            &raw mut colId,
        ) {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("cannot move an owned sequence into another schema"),
                errdetail!(
                    "Sequence \"%s\" is linked to table \"%s\".",
                    RelationGetRelationName(rel),
                    get_rel_name(tableId)
                )
            );
        }
    }

    /* Get and lock schema OID and check its permissions. */
    newrv = makeRangeVar((*stmt).newschema, RelationGetRelationName(rel), -1);
    nspOid = RangeVarGetAndCheckCreationNamespace(newrv, NoLock, null_mut());

    /* common checks on switching namespaces */
    CheckSetNamespace(oldNspOid, nspOid);

    objsMoved = new_object_addresses();
    AlterTableNamespaceInternal(rel, oldNspOid, nspOid, objsMoved);
    free_object_addresses(objsMoved);

    ObjectAddressSet(&raw mut myself, RelationRelationId as Oid, relid);

    if !oldschema.is_null() {
        *oldschema = oldNspOid;
    }

    /* close rel, but keep lock until commit */
    relation_close(rel, NoLock);

    myself
}

/*
 * The guts of relocating a table or materialized view to another namespace:
 * besides moving the relation itself, its dependent objects are relocated to
 * the new schema.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterTableNamespaceInternal(
    rel: Relation,
    oldNspOid: Oid,
    nspOid: Oid,
    objsMoved: *mut ObjectAddresses,
) {
    let classRel: Relation;

    Assert!(!objsMoved.is_null());

    /* OK, modify the pg_class row and pg_depend entry */
    classRel = table_open(RelationRelationId as Oid, RowExclusiveLock);

    AlterRelationNamespaceInternal(
        classRel,
        RelationGetRelid(rel),
        oldNspOid,
        nspOid,
        true,
        objsMoved,
    );

    /* Fix the table's row type too, if it has one */
    if OidIsValid((*(*rel).rd_rel).reltype) {
        AlterTypeNamespaceInternal(
            (*(*rel).rd_rel).reltype,
            nspOid,
            false, /* isImplicitArray */
            false, /* ignoreDependent */
            false, /* errorOnTableType */
            objsMoved,
        );
    }

    /* Fix other dependent stuff */
    AlterIndexNamespaces(classRel, rel, oldNspOid, nspOid, objsMoved);
    AlterSeqNamespaces(
        classRel,
        rel,
        oldNspOid,
        nspOid,
        objsMoved,
        AccessExclusiveLock,
    );
    AlterConstraintNamespaces(RelationGetRelid(rel), oldNspOid, nspOid, false, objsMoved);

    table_close(classRel, RowExclusiveLock);
}

/*
 * The guts of relocating a relation to another namespace: fix the pg_class
 * entry, and the pg_depend entry if any.  Caller must already have
 * opened and write-locked pg_class.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterRelationNamespaceInternal(
    classRel: Relation,
    relOid: Oid,
    oldNspOid: Oid,
    newNspOid: Oid,
    hasDependEntry: bool,
    objsMoved: *mut ObjectAddresses,
) {
    pg_func!(AlterRelationNamespaceInternal);
    let classTup: HeapTuple;
    let classForm: Form_pg_class;
    /* uninitialized in the C; every field is set below */
    let mut thisobj: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    #[allow(unused_assignments)] /* the C's initializer, never read */ let mut already_done: bool =
        false;

    /* no rel lock for relkind=c so use LOCKTAG_TUPLE */
    classTup = SearchSysCacheLockedCopy1(RELOID, ObjectIdGetDatum(relOid));
    if !HeapTupleIsValid(classTup) {
        elog!(ERROR, "cache lookup failed for relation %u", relOid);
    }
    classForm = GETSTRUCT(classTup) as Form_pg_class;

    Assert!((*classForm).relnamespace == oldNspOid);

    thisobj.classId = RelationRelationId as Oid;
    thisobj.objectId = relOid;
    thisobj.objectSubId = 0;

    /*
     * If the object has already been moved, don't move it again.  If it's
     * already in the right place, don't move it, but still fire the object
     * access hook.
     */
    already_done = object_address_present(&raw const thisobj, objsMoved);
    if !already_done && oldNspOid != newNspOid {
        let otid: ItemPointerData = (*classTup).t_self;

        /* check for duplicate name (more friendly than unique-index failure) */
        if get_relname_relid(NameStr(&raw const (*classForm).relname), newNspOid) != InvalidOid {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_TABLE),
                errmsg!(
                    "relation \"%s\" already exists in schema \"%s\"",
                    NameStr(&raw const (*classForm).relname),
                    get_namespace_name(newNspOid)
                )
            );
        }

        /* classTup is a copy, so OK to scribble on */
        (*classForm).relnamespace = newNspOid;

        CatalogTupleUpdate(classRel, &raw const otid, classTup);
        UnlockTuple(classRel, &raw const otid, InplaceUpdateTupleLock);

        /* Update dependency on schema if caller said so */
        if hasDependEntry
            && changeDependencyFor(
                RelationRelationId as Oid,
                relOid,
                NamespaceRelationId as Oid,
                oldNspOid,
                newNspOid,
            ) != 1
        {
            elog!(
                ERROR,
                "could not change schema dependency for relation \"%s\"",
                NameStr(&raw const (*classForm).relname)
            );
        }
    } else {
        UnlockTuple(
            classRel,
            &raw const (*classTup).t_self,
            InplaceUpdateTupleLock,
        );
    }
    if !already_done {
        add_exact_object_address(&raw const thisobj, objsMoved);

        InvokeObjectPostAlterHook(RelationRelationId as Oid, relOid, 0);
    }

    heap_freetuple(classTup);
}

/*
 * Move all indexes for the specified relation to another namespace.
 *
 * Note: we assume adequate permission checking was done by the caller,
 * and that the caller has a suitable lock on the owning relation.
 */
unsafe fn AlterIndexNamespaces(
    classRel: Relation,
    rel: Relation,
    oldNspOid: Oid,
    newNspOid: Oid,
    objsMoved: *mut ObjectAddresses,
) {
    let indexList: *mut List;
    let mut l: *mut ListCell;

    indexList = RelationGetIndexList(rel);

    foreach!(l, indexList, {
        let indexOid: Oid = lfirst_oid(l);
        /* uninitialized in the C; every field is set below */
        let mut thisobj: ObjectAddress = ObjectAddress {
            classId: 0,
            objectId: 0,
            objectSubId: 0,
        };

        thisobj.classId = RelationRelationId as Oid;
        thisobj.objectId = indexOid;
        thisobj.objectSubId = 0;

        /*
         * Note: currently, the index will not have its own dependency on the
         * namespace, so we don't need to do changeDependencyFor(). There's no
         * row type in pg_type, either.
         *
         * XXX this objsMoved test may be pointless -- surely we have a single
         * dependency link from a relation to each index?
         */
        if !object_address_present(&raw const thisobj, objsMoved) {
            AlterRelationNamespaceInternal(
                classRel, indexOid, oldNspOid, newNspOid, false, objsMoved,
            );
            add_exact_object_address(&raw const thisobj, objsMoved);
        }
    });

    list_free(indexList);
}

/*
 * Move all identity and SERIAL-column sequences of the specified relation to another
 * namespace.
 *
 * Note: we assume adequate permission checking was done by the caller,
 * and that the caller has a suitable lock on the owning relation.
 */
unsafe fn AlterSeqNamespaces(
    classRel: Relation,
    rel: Relation,
    oldNspOid: Oid,
    newNspOid: Oid,
    objsMoved: *mut ObjectAddresses,
    lockmode: LOCKMODE,
) {
    let depRel: Relation;
    let scan: SysScanDesc;
    let mut key = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let mut tup: HeapTuple;

    /*
     * SERIAL sequences are those having an auto dependency on one of the
     * table's columns (we don't care *which* column, exactly).
     */
    depRel = table_open(DependRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_depend_refclassid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationRelationId as Oid),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_depend_refobjid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationGetRelid(rel)),
    );
    /* we leave refobjsubid unspecified */

    scan = systable_beginscan(
        depRel,
        DependReferenceIndexId as Oid,
        true,
        null_mut(),
        2,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    loop {
        tup = systable_getnext(scan);
        if !HeapTupleIsValid(tup) {
            break;
        }
        let depForm: Form_pg_depend = GETSTRUCT(tup) as Form_pg_depend;
        let seqRel: Relation;

        /* skip dependencies other than auto dependencies on columns */
        if (*depForm).refobjsubid == 0
            || (*depForm).classid != RelationRelationId as Oid
            || (*depForm).objsubid != 0
            || !((*depForm).deptype == DEPENDENCY_AUTO as c_char
                || (*depForm).deptype == DEPENDENCY_INTERNAL as c_char)
        {
            continue;
        }

        /* Use relation_open just in case it's an index */
        seqRel = relation_open((*depForm).objid, lockmode);

        /* skip non-sequence relations */
        if (*RelationGetForm(seqRel)).relkind != RELKIND_SEQUENCE as c_char {
            /* No need to keep the lock */
            relation_close(seqRel, lockmode);
            continue;
        }

        /* Fix the pg_class and pg_depend entries */
        AlterRelationNamespaceInternal(
            classRel,
            (*depForm).objid,
            oldNspOid,
            newNspOid,
            true,
            objsMoved,
        );

        /*
         * Sequences used to have entries in pg_type, but no longer do.  If we
         * ever re-instate that, we'll need to move the pg_type entry to the
         * new namespace, too (using AlterTypeNamespaceInternal).
         */
        Assert!((*RelationGetForm(seqRel)).reltype == InvalidOid);

        /* Now we can close it.  Keep the lock till end of transaction. */
        relation_close(seqRel, NoLock);
    }

    systable_endscan(scan);

    relation_close(depRel, AccessShareLock);
}

/*
 * This code supports
 *	CREATE TEMP TABLE ... ON COMMIT { DROP | PRESERVE ROWS | DELETE ROWS }
 *
 * Because we only support this for TEMP tables, it's sufficient to remember
 * the state in a backend-local data structure.
 */

/*
 * Register a newly-created relation's ON COMMIT action.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn register_on_commit_action(relid: Oid, action: OnCommitAction) {
    let oc: *mut OnCommitItem;
    let oldcxt: MemoryContext;

    /*
     * We needn't bother registering the relation unless there is an ON COMMIT
     * action we need to take.
     */
    if action == ONCOMMIT_NOOP || action == ONCOMMIT_PRESERVE_ROWS {
        return;
    }

    oldcxt = MemoryContextSwitchTo(CacheMemoryContext);

    oc = palloc_object::<OnCommitItem>();
    (*oc).relid = relid;
    (*oc).oncommit = action;
    (*oc).creating_subid = GetCurrentSubTransactionId();
    (*oc).deleting_subid = InvalidSubTransactionId;

    /*
     * We use lcons() here so that ON COMMIT actions are processed in reverse
     * order of registration.  That might not be essential but it seems
     * reasonable.
     */
    on_commits = lcons(oc.cast(), on_commits);

    MemoryContextSwitchTo(oldcxt);
}

/*
 * Unregister any ON COMMIT action when a relation is deleted.
 *
 * Actually, we only mark the OnCommitItem entry as to be deleted after commit.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn remove_on_commit_action(relid: Oid) {
    let mut l: *mut ListCell;

    foreach!(l, on_commits, {
        let oc: *mut OnCommitItem = *lfirst(l) as *mut OnCommitItem;

        if (*oc).relid == relid {
            (*oc).deleting_subid = GetCurrentSubTransactionId();
            break;
        }
    });
}

/*
 * Perform ON COMMIT actions.
 *
 * This is invoked just before actually committing, since it's possible
 * to encounter errors.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PreCommit_on_commit_actions() {
    let mut l: *mut ListCell;
    let mut oids_to_truncate: *mut List = NIL;
    let mut oids_to_drop: *mut List = NIL;

    foreach!(l, on_commits, {
        let oc: *mut OnCommitItem = *lfirst(l) as *mut OnCommitItem;

        /* Ignore entry if already dropped in this xact */
        if (*oc).deleting_subid != InvalidSubTransactionId {
            continue;
        }

        match (*oc).oncommit {
            ONCOMMIT_NOOP | ONCOMMIT_PRESERVE_ROWS => {
                /* Do nothing (there shouldn't be such entries, actually) */
            }
            ONCOMMIT_DELETE_ROWS => {
                /*
                 * If this transaction hasn't accessed any temporary
                 * relations, we can skip truncating ON COMMIT DELETE ROWS
                 * tables, as they must still be empty.
                 */
                /* int & unsigned int is computed in unsigned int */
                if (MyXactFlags as c_uint & XACT_FLAGS_ACCESSEDTEMPNAMESPACE) != 0 {
                    oids_to_truncate = lappend_oid(oids_to_truncate, (*oc).relid);
                }
            }
            ONCOMMIT_DROP => {
                oids_to_drop = lappend_oid(oids_to_drop, (*oc).relid);
            }
            _ => { /* no default in the C */ }
        }
    });

    /*
     * Truncate relations before dropping so that all dependencies between
     * relations are removed after they are worked on.  Doing it like this
     * might be a waste as it is possible that a relation being truncated will
     * be dropped anyway due to its parent being dropped, but this makes the
     * code more robust because of not having to re-check that the relation
     * exists at truncation time.
     */
    if oids_to_truncate != NIL {
        heap_truncate(oids_to_truncate);
    }

    if oids_to_drop != NIL {
        let targetObjects: *mut ObjectAddresses = new_object_addresses();

        foreach!(l, oids_to_drop, {
            /* uninitialized in the C */
            let mut object: ObjectAddress = ObjectAddress {
                classId: 0,
                objectId: 0,
                objectSubId: 0,
            };

            object.classId = RelationRelationId as Oid;
            object.objectId = lfirst_oid(l);
            object.objectSubId = 0;

            Assert!(!object_address_present(&raw const object, targetObjects));

            add_exact_object_address(&raw const object, targetObjects);
        });

        /*
         * Object deletion might involve toast table access (to clean up
         * toasted catalog entries), so ensure we have a valid snapshot.
         */
        PushActiveSnapshot(GetTransactionSnapshot());

        /*
         * Since this is an automatic drop, rather than one directly initiated
         * by the user, we pass the PERFORM_DELETION_INTERNAL flag.
         */
        performMultipleDeletions(
            targetObjects,
            DROP_CASCADE,
            PERFORM_DELETION_INTERNAL as c_int | PERFORM_DELETION_QUIETLY as c_int,
        );

        PopActiveSnapshot();

        /* #ifdef USE_ASSERT_CHECKING */
        if ASSERT_CHECKING {
            /*
             * Note that table deletion will call remove_on_commit_action, so the
             * entry should get marked as deleted.
             */
            foreach!(l, on_commits, {
                let oc: *mut OnCommitItem = *lfirst(l) as *mut OnCommitItem;

                if (*oc).oncommit != ONCOMMIT_DROP {
                    continue;
                }

                Assert!((*oc).deleting_subid != InvalidSubTransactionId);
            });
        }
        /* #endif */
    }
}

/*
 * Post-commit or post-abort cleanup for ON COMMIT management.
 *
 * All we do here is remove no-longer-needed OnCommitItem entries.
 *
 * During commit, remove entries that were deleted during this transaction;
 * during abort, remove those created during this transaction.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOXact_on_commit_actions(isCommit: bool) {
    let mut cur_item: *mut ListCell;

    foreach!(cur_item, on_commits, cur_item__state, {
        let oc: *mut OnCommitItem = *lfirst(cur_item) as *mut OnCommitItem;

        if if isCommit {
            (*oc).deleting_subid != InvalidSubTransactionId
        } else {
            (*oc).creating_subid != InvalidSubTransactionId
        } {
            /* cur_item must be removed */
            on_commits = foreach_delete_current!(on_commits, cur_item__state);
            pfree(oc.cast());
        } else {
            /* cur_item must be preserved */
            (*oc).creating_subid = InvalidSubTransactionId;
            (*oc).deleting_subid = InvalidSubTransactionId;
        }
    });
}

/*
 * Post-subcommit or post-subabort cleanup for ON COMMIT management.
 *
 * During subabort, we can immediately remove entries created during this
 * subtransaction.  During subcommit, just relabel entries marked during
 * this subtransaction as being the parent's responsibility.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOSubXact_on_commit_actions(
    isCommit: bool,
    mySubid: SubTransactionId,
    parentSubid: SubTransactionId,
) {
    let mut cur_item: *mut ListCell;

    foreach!(cur_item, on_commits, cur_item__state, {
        let oc: *mut OnCommitItem = *lfirst(cur_item) as *mut OnCommitItem;

        if !isCommit && (*oc).creating_subid == mySubid {
            /* cur_item must be removed */
            on_commits = foreach_delete_current!(on_commits, cur_item__state);
            pfree(oc.cast());
        } else {
            /* cur_item must be preserved */
            if (*oc).creating_subid == mySubid {
                (*oc).creating_subid = parentSubid;
            }
            if (*oc).deleting_subid == mySubid {
                (*oc).deleting_subid = if isCommit {
                    parentSubid
                } else {
                    InvalidSubTransactionId
                };
            }
        }
    });
}

/*
 * This is intended as a callback for RangeVarGetRelidExtended().  It allows
 * the relation to be locked only if (1) it's a plain or partitioned table,
 * materialized view, or TOAST table and (2) the current user is the owner (or
 * the superuser) or has been granted MAINTAIN.  This meets the
 * permission-checking needs of CLUSTER, REPACK, REINDEX TABLE, and REFRESH
 * MATERIALIZED VIEW; we expose it here so that it can be used by all.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* oldRelId and arg are unused in the C too */
pub unsafe extern "C" fn RangeVarCallbackMaintainsTable(
    relation: *const RangeVar,
    relId: Oid,
    oldRelId: Oid,
    arg: *mut c_void,
) {
    pg_func!(RangeVarCallbackMaintainsTable);
    let relkind: c_char;
    let aclresult: AclResult;

    /* Nothing to do if the relation was not found. */
    if !OidIsValid(relId) {
        return;
    }

    /*
     * If the relation does exist, check whether it's an index.  But note that
     * the relation might have been dropped between the time we did the name
     * lookup and now.  In that case, there's nothing to do.
     */
    relkind = get_rel_relkind(relId);
    if relkind == 0 {
        return;
    }
    if relkind != RELKIND_RELATION as c_char
        && relkind != RELKIND_TOASTVALUE as c_char
        && relkind != RELKIND_MATVIEW as c_char
        && relkind != RELKIND_PARTITIONED_TABLE as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "\"%s\" is not a table or materialized view",
                (*relation).relname
            )
        );
    }

    /* Check permissions */
    aclresult = pg_class_aclcheck(relId, GetUserId(), ACL_MAINTAIN as AclMode);
    if aclresult != ACLCHECK_OK {
        aclcheck_error(
            aclresult,
            get_relkind_objtype(get_rel_relkind(relId)),
            (*relation).relname,
        );
    }
}

/*
 * Callback to RangeVarGetRelidExtended() for TRUNCATE processing.
 */
#[allow(unused_variables)] /* oldRelId and arg are unused in the C too */
unsafe extern "C" fn RangeVarCallbackForTruncate(
    relation: *const RangeVar,
    relId: Oid,
    oldRelId: Oid,
    arg: *mut c_void,
) {
    pg_func!(RangeVarCallbackForTruncate);
    let tuple: HeapTuple;

    /* Nothing to do if the relation was not found. */
    if !OidIsValid(relId) {
        return;
    }

    tuple = SearchSysCache1(RELOID, ObjectIdGetDatum(relId));
    if !HeapTupleIsValid(tuple) {
        /* should not happen */
        elog!(ERROR, "cache lookup failed for relation %u", relId);
    }

    truncate_check_rel(relId, GETSTRUCT(tuple) as Form_pg_class);
    truncate_check_perms(relId, GETSTRUCT(tuple) as Form_pg_class);

    ReleaseSysCache(tuple);
}

/*
 * Callback for RangeVarGetRelidExtended().  Checks that the current user is
 * the owner of the relation, or superuser.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* oldRelId and arg are unused in the C too */
pub unsafe extern "C" fn RangeVarCallbackOwnsRelation(
    relation: *const RangeVar,
    relId: Oid,
    oldRelId: Oid,
    arg: *mut c_void,
) {
    pg_func!(RangeVarCallbackOwnsRelation);
    let tuple: HeapTuple;

    /* Nothing to do if the relation was not found. */
    if !OidIsValid(relId) {
        return;
    }

    tuple = SearchSysCache1(RELOID, ObjectIdGetDatum(relId));
    if !HeapTupleIsValid(tuple) {
        /* should not happen */
        elog!(ERROR, "cache lookup failed for relation %u", relId);
    }

    if !object_ownercheck(RelationRelationId as Oid, relId, GetUserId()) {
        aclcheck_error(
            ACLCHECK_NOT_OWNER,
            get_relkind_objtype(get_rel_relkind(relId)),
            (*relation).relname,
        );
    }

    if !allowSystemTableMods && IsSystemClass(relId, GETSTRUCT(tuple) as Form_pg_class) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!(
                "permission denied: \"%s\" is a system catalog",
                (*relation).relname
            )
        );
    }

    ReleaseSysCache(tuple);
}

/*
 * Common RangeVarGetRelid callback for rename, set schema, and alter table
 * processing.
 */
#[allow(unused_variables)] /* oldrelid is unused in the C too */
unsafe extern "C" fn RangeVarCallbackForAlterRelation(
    rv: *const RangeVar,
    relid: Oid,
    oldrelid: Oid,
    arg: *mut c_void,
) {
    pg_func!(RangeVarCallbackForAlterRelation);
    let stmt: *mut Node = arg as *mut Node;
    let reltype: ObjectType;
    let tuple: HeapTuple;
    let classform: Form_pg_class;
    let aclresult: AclResult;
    let relkind: c_char;

    tuple = SearchSysCache1(RELOID, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(tuple) {
        return; /* concurrently dropped */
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

    /*
     * Extract the specified relation type from the statement parse tree.
     *
     * Also, for ALTER .. RENAME, check permissions: the user must (still)
     * have CREATE rights on the containing namespace.
     */
    if IsA(stmt, T_RenameStmt) {
        aclresult = object_aclcheck(
            NamespaceRelationId as Oid,
            (*classform).relnamespace,
            GetUserId(),
            ACL_CREATE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error(
                aclresult,
                OBJECT_SCHEMA,
                get_namespace_name((*classform).relnamespace),
            );
        }
        reltype = (*(stmt as *mut RenameStmt)).renameType;
    } else if IsA(stmt, T_AlterObjectSchemaStmt) {
        reltype = (*(stmt as *mut AlterObjectSchemaStmt)).objectType;
    } else if IsA(stmt, T_AlterTableStmt) {
        reltype = (*(stmt as *mut AlterTableStmt)).objtype;
    } else {
        elog!(ERROR, "unrecognized node type: %d", nodeTag(stmt) as c_int);
        /* reltype = OBJECT_TABLE; placate compiler: unreachable, elog!(ERROR) has type ! */
    }

    /*
     * For compatibility with prior releases, we allow ALTER TABLE to be used
     * with most other types of relations (but not composite types). We allow
     * similar flexibility for ALTER INDEX in the case of RENAME, but not
     * otherwise.  Otherwise, the user must select the correct form of the
     * command for the relation at issue.
     */
    if reltype == OBJECT_SEQUENCE && relkind != RELKIND_SEQUENCE as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("\"%s\" is not a sequence", (*rv).relname)
        );
    }

    if reltype == OBJECT_VIEW && relkind != RELKIND_VIEW as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("\"%s\" is not a view", (*rv).relname)
        );
    }

    if reltype == OBJECT_MATVIEW && relkind != RELKIND_MATVIEW as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("\"%s\" is not a materialized view", (*rv).relname)
        );
    }

    if reltype == OBJECT_FOREIGN_TABLE && relkind != RELKIND_FOREIGN_TABLE as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("\"%s\" is not a foreign table", (*rv).relname)
        );
    }

    if reltype == OBJECT_TYPE && relkind != RELKIND_COMPOSITE_TYPE as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("\"%s\" is not a composite type", (*rv).relname)
        );
    }

    if reltype == OBJECT_INDEX
        && relkind != RELKIND_INDEX as c_char
        && relkind != RELKIND_PARTITIONED_INDEX as c_char
        && !IsA(stmt, T_RenameStmt)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("\"%s\" is not an index", (*rv).relname)
        );
    }

    /*
     * Don't allow ALTER TABLE on composite types. We want people to use ALTER
     * TYPE for that.
     */
    if reltype != OBJECT_TYPE && relkind == RELKIND_COMPOSITE_TYPE as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("\"%s\" is a composite type", (*rv).relname),
            /* translator: %s is an SQL ALTER command */
            errhint!("Use %s instead.", c"ALTER TYPE".as_ptr())
        );
    }

    /*
     * Don't allow ALTER TABLE .. SET SCHEMA on relations that can't be moved
     * to a different schema, such as indexes and TOAST tables.
     */
    if IsA(stmt, T_AlterObjectSchemaStmt) {
        if relkind == RELKIND_INDEX as c_char || relkind == RELKIND_PARTITIONED_INDEX as c_char {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("cannot change schema of index \"%s\"", (*rv).relname),
                errhint!("Change the schema of the table instead.")
            );
        } else if relkind == RELKIND_COMPOSITE_TYPE as c_char {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!(
                    "cannot change schema of composite type \"%s\"",
                    (*rv).relname
                ),
                /* translator: %s is an SQL ALTER command */
                errhint!("Use %s instead.", c"ALTER TYPE".as_ptr())
            );
        } else if relkind == RELKIND_TOASTVALUE as c_char {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("cannot change schema of TOAST table \"%s\"", (*rv).relname),
                errhint!("Change the schema of the table instead.")
            );
        }
    }

    ReleaseSysCache(tuple);
}

/*
 * Transform any expressions present in the partition key
 *
 * Returns a transformed PartitionSpec.
 */
unsafe fn transformPartitionSpec(
    rel: Relation,
    partspec: *mut PartitionSpec,
) -> *mut PartitionSpec {
    pg_func!(transformPartitionSpec);
    let newspec: *mut PartitionSpec;
    let pstate: *mut ParseState;
    let nsitem: *mut ParseNamespaceItem;
    let mut l: *mut ListCell;

    newspec = makeNode::<PartitionSpec>(T_PartitionSpec);

    (*newspec).strategy = (*partspec).strategy;
    (*newspec).partParams = NIL;
    (*newspec).location = (*partspec).location;

    /* Check valid number of columns for strategy */
    if (*partspec).strategy == PARTITION_STRATEGY_LIST && list_length((*partspec).partParams) != 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!("cannot use \"list\" partition strategy with more than one column")
        );
    }

    /*
     * Create a dummy ParseState and insert the target relation as its sole
     * rangetable entry.  We need a ParseState for transformExpr.
     */
    pstate = make_parsestate(null_mut());
    nsitem = addRangeTableEntryForRelation(pstate, rel, AccessShareLock, null_mut(), false, true);
    addNSItemToQuery(pstate, nsitem, true, true, true);

    /* take care of any partition expressions */
    foreach!(l, (*partspec).partParams, {
        let mut pelem: *mut PartitionElem = lfirst_node::<PartitionElem>(T_PartitionElem, l);

        if !(*pelem).expr.is_null() {
            /* Copy, to avoid scribbling on the input */
            pelem = copyObject(pelem);

            /* Now do parse transformation of the expression */
            (*pelem).expr = transformExpr(pstate, (*pelem).expr, EXPR_KIND_PARTITION_EXPRESSION);

            /* we have to fix its collations too */
            assign_expr_collations(pstate, (*pelem).expr);
        }

        (*newspec).partParams = lappend((*newspec).partParams, pelem.cast());
    });

    newspec
}

/*
 * Compute per-partition-column information from a list of PartitionElems.
 * Expressions in the PartitionElems must be parse-analyzed already.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn ComputePartitionAttrs(
    pstate: *mut ParseState,
    rel: Relation,
    partParams: *mut List,
    partattrs: *mut AttrNumber,
    partexprs: *mut *mut List,
    partopclass: *mut Oid,
    partcollation: *mut Oid,
    strategy: PartitionStrategy,
) {
    pg_func!(ComputePartitionAttrs);
    let mut attn: c_int;
    let mut lc: *mut ListCell;
    let mut am_oid: Oid;

    attn = 0;
    foreach!(lc, partParams, {
        let pelem: *mut PartitionElem = lfirst_node::<PartitionElem>(T_PartitionElem, lc);
        let atttype: Oid;
        let mut attcollation: Oid;

        if !(*pelem).name.is_null() {
            /* Simple attribute reference */
            let atttuple: HeapTuple;
            let attform: Form_pg_attribute;

            atttuple = SearchSysCacheAttName(RelationGetRelid(rel), (*pelem).name);
            if !HeapTupleIsValid(atttuple) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_COLUMN),
                    errmsg!(
                        "column \"%s\" named in partition key does not exist",
                        (*pelem).name
                    ),
                    parser_errposition(pstate, (*pelem).location)
                );
            }
            attform = GETSTRUCT(atttuple) as Form_pg_attribute;

            if (*attform).attnum <= 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!(
                        "cannot use system column \"%s\" in partition key",
                        (*pelem).name
                    ),
                    parser_errposition(pstate, (*pelem).location)
                );
            }

            /*
             * Stored generated columns cannot work: They are computed after
             * BEFORE triggers, but partition routing is done before all
             * triggers.  Maybe virtual generated columns could be made to
             * work, but then they would need to be handled as an expression
             * below.
             */
            if (*attform).attgenerated != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("cannot use generated column in partition key"),
                    errdetail!("Column \"%s\" is a generated column.", (*pelem).name),
                    parser_errposition(pstate, (*pelem).location)
                );
            }

            *partattrs.offset(attn as isize) = (*attform).attnum;
            atttype = (*attform).atttypid;
            attcollation = (*attform).attcollation;
            ReleaseSysCache(atttuple);
        } else {
            /* Expression */
            let mut expr: *mut Node = (*pelem).expr;
            /* uninitialized in the C */
            let mut partattname: [c_char; 16] = [0; 16];
            let mut expr_attrs: *mut Bitmapset = null_mut();
            let mut i: c_int;

            Assert!(!expr.is_null());
            atttype = exprType(expr);
            attcollation = exprCollation(expr);

            /*
             * The expression must be of a storable type (e.g., not RECORD).
             * The test is the same as for whether a table column is of a safe
             * type (which is why we needn't check for the non-expression
             * case).
             */
            /* attn + 1: attn counts the partition key's columns */
            snprintf!(
                partattname.as_mut_ptr(),
                size_of::<[c_char; 16]>(),
                "%d",
                attn + 1
            );
            CheckAttributeType(
                partattname.as_ptr(),
                atttype,
                attcollation,
                NIL,
                CHKATYPE_IS_PARTKEY as c_int,
            );

            /*
             * Strip any top-level COLLATE clause.  This ensures that we treat
             * "x COLLATE y" and "(x COLLATE y)" alike.
             */
            while IsA(expr, T_CollateExpr) {
                expr = (*(expr as *mut CollateExpr)).arg as *mut Node;
            }

            /*
             * Examine all the columns in the partition key expression. When
             * the whole-row reference is present, examine all the columns of
             * the partitioned table.
             */
            pull_varattnos(expr, 1, &raw mut expr_attrs);
            if bms_is_member(0 - FirstLowInvalidHeapAttributeNumber, expr_attrs) {
                /* relnatts (an int16) and constants, in int */
                expr_attrs = bms_add_range(
                    expr_attrs,
                    1 - FirstLowInvalidHeapAttributeNumber,
                    RelationGetNumberOfAttributes(rel) as c_int
                        - FirstLowInvalidHeapAttributeNumber,
                );
                expr_attrs = bms_del_member(expr_attrs, 0 - FirstLowInvalidHeapAttributeNumber);
            }

            i = -1;
            loop {
                i = bms_next_member(expr_attrs, i);
                if i < 0 {
                    break;
                }
                /* a member of the set, bounded by relnatts - FirstLowInvalidHeapAttributeNumber */
                let attno: AttrNumber = (i + FirstLowInvalidHeapAttributeNumber) as AttrNumber;

                Assert!(attno != 0);

                /*
                 * Cannot allow system column references, since that would
                 * make partition routing impossible: their values won't be
                 * known yet when we need to do that.
                 */
                if attno < 0 {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                        errmsg!(
                            "partition key expressions cannot contain system column references"
                        )
                    );
                }

                /*
                 * Stored generated columns cannot work: They are computed
                 * after BEFORE triggers, but partition routing is done before
                 * all triggers.  Virtual generated columns could probably
                 * work, but it would require more work elsewhere (for example
                 * SET EXPRESSION would need to check whether the column is
                 * used in partition keys).  Seems safer to prohibit for now.
                 */
                if (*TupleDescAttr(RelationGetDescr(rel), attno as c_int - 1)).attgenerated != 0 {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                        errmsg!("cannot use generated column in partition key"),
                        errdetail!(
                            "Column \"%s\" is a generated column.",
                            get_attname(RelationGetRelid(rel), attno, false)
                        ),
                        parser_errposition(pstate, (*pelem).location)
                    );
                }
            }

            if IsA(expr, T_Var) && (*(expr as *mut Var)).varattno > 0 {
                /*
                 * User wrote "(column)" or "(column COLLATE something)".
                 * Treat it like simple attribute anyway.
                 */
                *partattrs.offset(attn as isize) = (*(expr as *mut Var)).varattno;
            } else {
                *partattrs.offset(attn as isize) = 0; /* marks the column as expression */
                *partexprs = lappend(*partexprs, expr.cast());

                /*
                 * transformPartitionSpec() should have already rejected
                 * subqueries, aggregates, window functions, and SRFs, based
                 * on the EXPR_KIND_ for partition expressions.
                 */

                /*
                 * Preprocess the expression before checking for mutability.
                 * This is essential for the reasons described in
                 * contain_mutable_functions_after_planning.  However, we call
                 * expression_planner for ourselves rather than using that
                 * function, because if constant-folding reduces the
                 * expression to a constant, we'd like to know that so we can
                 * complain below.
                 *
                 * Like contain_mutable_functions_after_planning, assume that
                 * expression_planner won't scribble on its input, so this
                 * won't affect the partexprs entry we saved above.
                 */
                expr = expression_planner(expr as *mut Expr) as *mut Node;

                /*
                 * Partition expressions cannot contain mutable functions,
                 * because a given row must always map to the same partition
                 * as long as there is no change in the partition boundary
                 * structure.
                 */
                if contain_mutable_functions(expr) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                        errmsg!("functions in partition key expression must be marked IMMUTABLE")
                    );
                }

                /*
                 * While it is not exactly *wrong* for a partition expression
                 * to be a constant, it seems better to reject such keys.
                 */
                if IsA(expr, T_Const) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                        errmsg!("cannot use constant expression as partition key")
                    );
                }
            }
        }

        /*
         * Apply collation override if any
         */
        if !(*pelem).collation.is_null() {
            attcollation = get_collation_oid((*pelem).collation, false);
        }

        /*
         * Check we have a collation iff it's a collatable type.  The only
         * expected failures here are (1) COLLATE applied to a noncollatable
         * type, or (2) partition expression had an unresolved collation. But
         * we might as well code this to be a complete consistency check.
         */
        if type_is_collatable(atttype) {
            if !OidIsValid(attcollation) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INDETERMINATE_COLLATION),
                    errmsg!("could not determine which collation to use for partition expression"),
                    errhint!("Use the COLLATE clause to set the collation explicitly.")
                );
            }
        } else if OidIsValid(attcollation) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "collations are not supported by type %s",
                    format_type_be(atttype)
                )
            );
        }

        *partcollation.offset(attn as isize) = attcollation;

        /*
         * Identify the appropriate operator class.  For list and range
         * partitioning, we use a btree operator class; hash partitioning uses
         * a hash operator class.
         */
        if strategy == PARTITION_STRATEGY_HASH {
            am_oid = HASH_AM_OID as Oid;
        } else {
            am_oid = BTREE_AM_OID as Oid;
        }

        if (*pelem).opclass.is_null() {
            *partopclass.offset(attn as isize) = GetDefaultOpClass(atttype, am_oid);

            if !OidIsValid(*partopclass.offset(attn as isize)) {
                if strategy == PARTITION_STRATEGY_HASH {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_UNDEFINED_OBJECT),
                        errmsg!(
                            "data type %s has no default operator class for access method \"%s\"",
                            format_type_be(atttype),
                            c"hash".as_ptr()
                        ),
                        errhint!(
                            "You must specify a hash operator class or define a default hash operator class for the data type."
                        )
                    );
                } else {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_UNDEFINED_OBJECT),
                        errmsg!(
                            "data type %s has no default operator class for access method \"%s\"",
                            format_type_be(atttype),
                            c"btree".as_ptr()
                        ),
                        errhint!(
                            "You must specify a btree operator class or define a default btree operator class for the data type."
                        )
                    );
                }
            }
        } else {
            *partopclass.offset(attn as isize) = ResolveOpClass(
                (*pelem).opclass,
                atttype,
                if am_oid == HASH_AM_OID as Oid {
                    c"hash".as_ptr()
                } else {
                    c"btree".as_ptr()
                },
                am_oid,
            );
        }

        attn += 1;
    });
}

/*
 * PartConstraintImpliedByRelConstraint
 *		Do scanrel's existing constraints imply the partition constraint?
 *
 * "Existing constraints" include its check constraints and column-level
 * not-null constraints.  partConstraint describes the partition constraint,
 * in implicit-AND form.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PartConstraintImpliedByRelConstraint(
    scanrel: Relation,
    partConstraint: *mut List,
) -> bool {
    let mut existConstraint: *mut List = NIL;
    let constr: *mut TupleConstr = (*RelationGetDescr(scanrel)).constr;
    let mut i: c_int;

    if !constr.is_null() && (*constr).has_not_null {
        let natts: c_int = (*(*scanrel).rd_att).natts;

        i = 1;
        while i <= natts {
            let att: *mut CompactAttribute = TupleDescCompactAttr((*scanrel).rd_att, i - 1);

            /* invalid not-null constraint must be ignored here */
            if (*att).attnullability == ATTNULLABLE_VALID as c_char
                && !CompactAttribute::attisdropped_raw(att)
            {
                let wholeatt: Form_pg_attribute = TupleDescAttr((*scanrel).rd_att, i - 1);
                let ntest: *mut NullTest = makeNode::<NullTest>(T_NullTest);

                (*ntest).arg = makeVar(
                    1,
                    i as AttrNumber,
                    (*wholeatt).atttypid,
                    (*wholeatt).atttypmod,
                    (*wholeatt).attcollation,
                    0,
                ) as *mut Expr;
                (*ntest).nulltesttype = IS_NOT_NULL;

                /*
                 * argisrow=false is correct even for a composite column,
                 * because attnotnull does not represent a SQL-spec IS NOT
                 * NULL test in such a case, just IS DISTINCT FROM NULL.
                 */
                (*ntest).argisrow = false;
                (*ntest).location = -1;
                existConstraint = lappend(existConstraint, ntest.cast());
            }
            i += 1;
        }
    }

    ConstraintImpliedByRelConstraint(scanrel, partConstraint, existConstraint)
}

/*
 * ConstraintImpliedByRelConstraint
 *		Do scanrel's existing constraints imply the given constraint?
 *
 * testConstraint is the constraint to validate. provenConstraint is a
 * caller-provided list of conditions which this function may assume
 * to be true. Both provenConstraint and testConstraint must be in
 * implicit-AND form, must only contain immutable clauses, and must
 * contain only Vars with varno = 1.
 */
unsafe fn ConstraintImpliedByRelConstraint(
    scanrel: Relation,
    testConstraint: *mut List,
    provenConstraint: *mut List,
) -> bool {
    let mut existConstraint: *mut List = list_copy(provenConstraint);
    let constr: *mut TupleConstr = (*RelationGetDescr(scanrel)).constr;
    let num_check: c_int;
    let mut i: c_int;

    num_check = if !constr.is_null() {
        (*constr).num_check as c_int
    } else {
        0
    };
    i = 0;
    while i < num_check {
        let mut cexpr: *mut Node;

        /*
         * If this constraint hasn't been fully validated yet, we must ignore
         * it here.
         */
        if !(*(*constr).check.offset(i as isize)).ccvalid {
            i += 1;
            continue;
        }

        /*
         * NOT ENFORCED constraints are always marked as invalid, which should
         * have been ignored.
         */
        Assert!((*(*constr).check.offset(i as isize)).ccenforced);

        cexpr = stringToNode((*(*constr).check.offset(i as isize)).ccbin) as *mut Node;

        /*
         * Run each expression through const-simplification and
         * canonicalization.  It is necessary, because we will be comparing it
         * to similarly-processed partition constraint expressions, and may
         * fail to detect valid matches without this.
         */
        cexpr = eval_const_expressions(null_mut(), cexpr);
        cexpr = canonicalize_qual(cexpr as *mut Expr, true) as *mut Node;

        existConstraint = list_concat(existConstraint, make_ands_implicit(cexpr as *mut Expr));
        i += 1;
    }

    /*
     * Try to make the proof.  Since we are comparing CHECK constraints, we
     * need to use weak implication, i.e., we assume existConstraint is
     * not-false and try to prove the same for testConstraint.
     *
     * Note that predicate_implied_by assumes its first argument is known
     * immutable.  That should always be true for both NOT NULL and partition
     * constraints, so we don't test it here.
     */
    predicate_implied_by(testConstraint, existConstraint, true)
}

/*
 * QueuePartitionConstraintValidation
 *
 * Add an entry to wqueue to have the given partition constraint validated by
 * Phase 3, for the given relation, and all its children.
 *
 * We first verify whether the given constraint is implied by pre-existing
 * relation constraints; if it is, there's no need to scan the table to
 * validate, so don't queue in that case.
 */
unsafe fn QueuePartitionConstraintValidation(
    wqueue: *mut *mut List,
    scanrel: Relation,
    partConstraint: *mut List,
    validate_default: bool,
) {
    pg_func!(QueuePartitionConstraintValidation);

    /*
     * Based on the table's existing constraints, determine whether or not we
     * may skip scanning the table.
     */
    if PartConstraintImpliedByRelConstraint(scanrel, partConstraint) {
        if !validate_default {
            ereport!(
                DEBUG1,
                errmsg_internal!(
                    "partition constraint for table \"%s\" is implied by existing constraints",
                    RelationGetRelationName(scanrel)
                )
            );
        } else {
            ereport!(
                DEBUG1,
                errmsg_internal!(
                    "updated partition constraint for default partition \"%s\" is implied by existing constraints",
                    RelationGetRelationName(scanrel)
                )
            );
        }
        return;
    }

    /*
     * Constraints proved insufficient. For plain relations, queue a
     * validation item now; for partitioned tables, recurse to process each
     * partition.
     */
    if (*(*scanrel).rd_rel).relkind == RELKIND_RELATION as c_char {
        let tab: *mut AlteredTableInfo;

        /* Grab a work queue entry. */
        tab = ATGetQueueEntry(wqueue, scanrel);
        Assert!((*tab).partition_constraint.is_null());
        (*tab).partition_constraint = *linitial(partConstraint) as *mut Expr;
        (*tab).validate_default = validate_default;
    } else if (*(*scanrel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        let partdesc: PartitionDesc = RelationGetPartitionDesc(scanrel, true);
        let mut i: c_int;

        i = 0;
        while i < (*partdesc).nparts {
            let part_rel: Relation;
            let thisPartConstraint: *mut List;

            /*
             * This is the minimum lock we need to prevent deadlocks.
             */
            part_rel = table_open(*(*partdesc).oids.offset(i as isize), AccessExclusiveLock);

            /*
             * Adjust the constraint for scanrel so that it matches this
             * partition's attribute numbers.
             */
            thisPartConstraint = map_partition_varattnos(partConstraint, 1, part_rel, scanrel);

            QueuePartitionConstraintValidation(
                wqueue,
                part_rel,
                thisPartConstraint,
                validate_default,
            );
            table_close(part_rel, NoLock); /* keep lock till commit */
            i += 1;
        }
    }
}

/*
 * ALTER TABLE <name> ATTACH PARTITION <partition-name> FOR VALUES
 *
 * Return the address of the newly attached partition.
 */
unsafe fn ATExecAttachPartition(
    wqueue: *mut *mut List,
    rel: Relation,
    cmd: *mut PartitionCmd,
    context: *mut AlterTableUtilityContext,
) -> ObjectAddress {
    pg_func!(ATExecAttachPartition);
    let attachrel: Relation;
    let catalog: Relation;
    let attachrel_children: *mut List;
    let mut partConstraint: *mut List;
    let mut scan: SysScanDesc;
    let mut skey = MaybeUninit::<ScanKeyData>::uninit();
    let mut attno: AttrNumber;
    let natts: c_int;
    let tupleDesc: TupleDesc;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let trigger_name: *const c_char;
    let defaultPartOid: Oid;
    let partBoundConstraint: *mut List;
    #[allow(unused_assignments)] /* the C's initializer, never read */
    let mut exceptpuboids: *mut List = NIL;
    let pstate: *mut ParseState = make_parsestate(null_mut());

    (*pstate).p_sourcetext = (*context).queryString;

    /*
     * We must lock the default partition if one exists, because attaching a
     * new partition will change its partition constraint.
     */
    defaultPartOid = get_default_oid_from_partdesc(RelationGetPartitionDesc(rel, true));
    if OidIsValid(defaultPartOid) {
        LockRelationOid(defaultPartOid, AccessExclusiveLock);
    }

    attachrel = table_openrv((*cmd).name, AccessExclusiveLock);

    /*
     * XXX I think it'd be a good idea to grab locks on all tables referenced
     * by FKs at this point also.
     */

    /*
     * Must be owner of both parent and source table -- parent was checked by
     * ATSimplePermissions call in ATPrepCmd
     */
    ATSimplePermissions(
        AT_AttachPartition,
        attachrel,
        ATT_TABLE | ATT_PARTITIONED_TABLE | ATT_FOREIGN_TABLE,
    );

    /* A partition can only have one parent */
    if (*(*attachrel).rd_rel).relispartition {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "\"%s\" is already a partition",
                RelationGetRelationName(attachrel)
            )
        );
    }

    if OidIsValid((*(*attachrel).rd_rel).reloftype) {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("cannot attach a typed table as partition")
        );
    }

    /*
     * Disallow attaching a partition if the table is referenced in a
     * publication EXCEPT clause. Changing the partition hierarchy could alter
     * the effective publication membership.
     */
    exceptpuboids = GetRelationExcludedPublications(RelationGetRelid(attachrel));
    if exceptpuboids != NIL {
        let mut first: bool = true;
        let mut pubnames = MaybeUninit::<StringInfoData>::uninit();

        initStringInfo(pubnames.as_mut_ptr());

        foreach_oid!(pubid, pubid__state, exceptpuboids, {
            let pubname: *mut c_char = get_publication_name(pubid, false);

            if first {
                appendStringInfo!(pubnames.as_mut_ptr(), _("\"%s\""), pubname);
            } else {
                appendStringInfo!(pubnames.as_mut_ptr(), _(", \"%s\""), pubname);
            }
            first = false;
        });

        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg_plural!(
                "cannot attach table \"%s\" as partition because it is referenced in publication %s EXCEPT clause",
                "cannot attach table \"%s\" as partition because it is referenced in publications %s EXCEPT clause",
                list_length(exceptpuboids) as c_ulong,
                RelationGetRelationName(attachrel),
                (*pubnames.as_ptr()).data
            ),
            errdetail!("The publication EXCEPT clause cannot contain tables that are partitions."),
            errhint!(
                "Change the publication's EXCEPT clause using ALTER PUBLICATION ... SET ALL TABLES."
            )
        );
    }

    list_free(exceptpuboids);

    /*
     * Table being attached should not already be part of inheritance; either
     * as a child table...
     */
    catalog = table_open(InheritsRelationId as Oid, AccessShareLock);
    ScanKeyInit(
        skey.as_mut_ptr(),
        Anum_pg_inherits_inhrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationGetRelid(attachrel)),
    );
    scan = systable_beginscan(
        catalog,
        InheritsRelidSeqnoIndexId as Oid,
        true,
        null_mut(),
        1,
        skey.as_mut_ptr(),
    );
    if HeapTupleIsValid(systable_getnext(scan)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("cannot attach inheritance child as partition")
        );
    }
    systable_endscan(scan);

    /* ...or as a parent table (except the case when it is partitioned) */
    ScanKeyInit(
        skey.as_mut_ptr(),
        Anum_pg_inherits_inhparent as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationGetRelid(attachrel)),
    );
    scan = systable_beginscan(
        catalog,
        InheritsParentIndexId as Oid,
        true,
        null_mut(),
        1,
        skey.as_mut_ptr(),
    );
    if HeapTupleIsValid(systable_getnext(scan))
        && (*(*attachrel).rd_rel).relkind == RELKIND_RELATION as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("cannot attach inheritance parent as partition")
        );
    }
    systable_endscan(scan);
    table_close(catalog, AccessShareLock);

    /*
     * Prevent circularity by seeing if rel is a partition of attachrel. (In
     * particular, this disallows making a rel a partition of itself.)
     *
     * We do that by checking if rel is a member of the list of attachrel's
     * partitions provided the latter is partitioned at all.  We want to avoid
     * having to construct this list again, so we request the strongest lock
     * on all partitions.  We need the strongest lock, because we may decide
     * to scan them if we find out that the table being attached (or its leaf
     * partitions) may contain rows that violate the partition constraint. If
     * the table has a constraint that would prevent such rows, which by
     * definition is present in all the partitions, we need not scan the
     * table, nor its partitions.  But we cannot risk a deadlock by taking a
     * weaker lock now and the stronger one only when needed.
     */
    attachrel_children =
        find_all_inheritors(RelationGetRelid(attachrel), AccessExclusiveLock, null_mut());
    if list_member_oid(attachrel_children, RelationGetRelid(rel)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_TABLE),
            errmsg!("circular inheritance not allowed"),
            errdetail!(
                "\"%s\" is already a child of \"%s\".",
                RelationGetRelationName(rel),
                RelationGetRelationName(attachrel)
            )
        );
    }

    /* If the parent is permanent, so must be all of its partitions. */
    if (*(*rel).rd_rel).relpersistence != RELPERSISTENCE_TEMP as c_char
        && (*(*attachrel).rd_rel).relpersistence == RELPERSISTENCE_TEMP as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "cannot attach a temporary relation as partition of permanent relation \"%s\"",
                RelationGetRelationName(rel)
            )
        );
    }

    /* Temp parent cannot have a partition that is itself not a temp */
    if (*(*rel).rd_rel).relpersistence == RELPERSISTENCE_TEMP as c_char
        && (*(*attachrel).rd_rel).relpersistence != RELPERSISTENCE_TEMP as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "cannot attach a permanent relation as partition of temporary relation \"%s\"",
                RelationGetRelationName(rel)
            )
        );
    }

    /* If the parent is temp, it must belong to this session */
    if RELATION_IS_OTHER_TEMP(rel) {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("cannot attach as partition of temporary relation of another session")
        );
    }

    /* Ditto for the partition */
    if RELATION_IS_OTHER_TEMP(attachrel) {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("cannot attach temporary relation of another session as partition")
        );
    }

    /*
     * Check if attachrel has any identity columns or any columns that aren't
     * in the parent.
     */
    tupleDesc = RelationGetDescr(attachrel);
    natts = (*tupleDesc).natts;
    attno = 1;
    /* attno is an int16 compared with an int: in int */
    while attno as c_int <= natts {
        let attribute: Form_pg_attribute = TupleDescAttr(tupleDesc, attno as c_int - 1);
        let attributeName: *mut c_char = NameStr(&raw mut (*attribute).attname);

        /* Ignore dropped */
        if (*attribute).attisdropped {
            attno += 1;
            continue;
        }

        if (*attribute).attidentity != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "table \"%s\" being attached contains an identity column \"%s\"",
                    RelationGetRelationName(attachrel),
                    attributeName
                ),
                errdetail!("The new partition may not contain an identity column.")
            );
        }

        /* Try to find the column in parent (matching on column name) */
        if !SearchSysCacheExists2(
            ATTNAME,
            ObjectIdGetDatum(RelationGetRelid(rel)),
            CStringGetDatum(attributeName),
        ) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "table \"%s\" contains column \"%s\" not found in parent \"%s\"",
                    RelationGetRelationName(attachrel),
                    attributeName,
                    RelationGetRelationName(rel)
                ),
                errdetail!("The new partition may contain only the columns present in parent.")
            );
        }
        attno += 1;
    }

    /*
     * If child_rel has row-level triggers with transition tables, we
     * currently don't allow it to become a partition.  See also prohibitions
     * in ATExecAddInherit() and CreateTrigger().
     */
    trigger_name = FindTriggerIncompatibleWithInheritance((*attachrel).trigdesc);
    if !trigger_name.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "trigger \"%s\" prevents table \"%s\" from becoming a partition",
                trigger_name,
                RelationGetRelationName(attachrel)
            ),
            errdetail!("ROW triggers with transition tables are not supported on partitions.")
        );
    }

    /*
     * Check that the new partition's bound is valid and does not overlap any
     * of existing partitions of the parent - note that it does not return on
     * error.
     */
    check_new_partition_bound(
        RelationGetRelationName(attachrel),
        rel,
        (*cmd).bound,
        pstate,
    );

    /* OK to create inheritance.  Rest of the checks performed there */
    CreateInheritance(attachrel, rel, true);

    /* Update the pg_class entry. */
    StorePartitionBound(attachrel, rel, (*cmd).bound);

    /* Ensure there exists a correct set of indexes in the partition. */
    AttachPartitionEnsureIndexes(wqueue, rel, attachrel);

    /* and triggers */
    CloneRowTriggersToPartition(rel, attachrel);

    /*
     * Clone foreign key constraints.  Callee is responsible for setting up
     * for phase 3 constraint verification.
     */
    CloneForeignKeyConstraints(wqueue, rel, attachrel);

    /*
     * Generate partition constraint from the partition bound specification.
     * If the parent itself is a partition, make sure to include its
     * constraint as well.
     */
    partBoundConstraint = get_qual_from_partbound(rel, (*cmd).bound);

    /*
     * Use list_concat_copy() to avoid modifying partBoundConstraint in place,
     * since it's needed later to construct the constraint expression for
     * validating against the default partition, if any.
     */
    partConstraint = list_concat_copy(partBoundConstraint, RelationGetPartitionQual(rel));

    /* Skip validation if there are no constraints to validate. */
    if !partConstraint.is_null() {
        /*
         * Run the partition quals through const-simplification similar to
         * check constraints.  We skip canonicalize_qual, though, because
         * partition quals should be in canonical form already.
         */
        partConstraint =
            eval_const_expressions(null_mut(), partConstraint as *mut Node) as *mut List;

        /* XXX this sure looks wrong */
        partConstraint = list_make1(make_ands_explicit(partConstraint));

        /*
         * Adjust the generated constraint to match this partition's attribute
         * numbers.
         */
        partConstraint = map_partition_varattnos(partConstraint, 1, attachrel, rel);

        /* Validate partition constraints against the table being attached. */
        QueuePartitionConstraintValidation(wqueue, attachrel, partConstraint, false);
    }

    /*
     * If we're attaching a partition other than the default partition and a
     * default one exists, then that partition's partition constraint changes,
     * so add an entry to the work queue to validate it, too.  (We must not do
     * this when the partition being attached is the default one; we already
     * did it above!)
     */
    if OidIsValid(defaultPartOid) {
        let defaultrel: Relation;
        let mut defPartConstraint: *mut List;

        Assert!(!(*(*cmd).bound).is_default);

        /* we already hold a lock on the default partition */
        defaultrel = table_open(defaultPartOid, NoLock);
        defPartConstraint = get_proposed_default_constraint(partBoundConstraint);

        /*
         * Map the Vars in the constraint expression from rel's attnos to
         * defaultrel's.
         */
        defPartConstraint = map_partition_varattnos(defPartConstraint, 1, defaultrel, rel);
        QueuePartitionConstraintValidation(wqueue, defaultrel, defPartConstraint, true);

        /* keep our lock until commit. */
        table_close(defaultrel, NoLock);
    }

    ObjectAddressSet(
        &raw mut address,
        RelationRelationId as Oid,
        RelationGetRelid(attachrel),
    );

    /*
     * If the partition we just attached is partitioned itself, invalidate
     * relcache for all descendent partitions too to ensure that their
     * rd_partcheck expression trees are rebuilt; partitions already locked at
     * the beginning of this function.
     */
    if (*(*attachrel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        let mut l: *mut ListCell;

        foreach!(l, attachrel_children, {
            CacheInvalidateRelcacheByRelid(lfirst_oid(l));
        });
    }

    /* keep our lock until commit */
    table_close(attachrel, NoLock);

    address
}

/*
 * AttachPartitionEnsureIndexes
 *		subroutine for ATExecAttachPartition to create/match indexes
 *
 * Enforce the indexing rule for partitioned tables during ALTER TABLE / ATTACH
 * PARTITION: every partition must have an index attached to each index on the
 * partitioned table.
 */
#[allow(unused_variables)] /* wqueue is unused in the C too */
unsafe fn AttachPartitionEnsureIndexes(wqueue: *mut *mut List, rel: Relation, attachrel: Relation) {
    pg_func!(AttachPartitionEnsureIndexes);
    let idxes: *mut List;
    let attachRelIdxs: *mut List;
    let attachrelIdxRels: *mut Relation;
    let attachInfos: *mut *mut IndexInfo;
    let mut cell: *mut ListCell;
    let cxt: MemoryContext;
    let oldcxt: MemoryContext;

    cxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"AttachPartitionEnsureIndexes",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    oldcxt = MemoryContextSwitchTo(cxt);

    idxes = RelationGetIndexList(rel);
    attachRelIdxs = RelationGetIndexList(attachrel);
    attachrelIdxRels = palloc_array::<Relation>(list_length(attachRelIdxs) as Size);
    attachInfos = palloc_array::<*mut IndexInfo>(list_length(attachRelIdxs) as Size);

    /* Build arrays of all existing indexes and their IndexInfos */
    foreach_oid!(cldIdxId, cldIdxId__state, attachRelIdxs, {
        let i: c_int = foreach_current_index!(cldIdxId__state);

        *attachrelIdxRels.offset(i as isize) = index_open(cldIdxId, AccessShareLock);
        *attachInfos.offset(i as isize) = BuildIndexInfo(*attachrelIdxRels.offset(i as isize));
    });

    'out: {
        /*
         * If we're attaching a foreign table, we must fail if any of the indexes
         * is a constraint index; otherwise, there's nothing to do here.  Do this
         * before starting work, to avoid wasting the effort of building a few
         * non-unique indexes before coming across a unique one.
         */
        if (*(*attachrel).rd_rel).relkind == RELKIND_FOREIGN_TABLE as c_char {
            foreach!(cell, idxes, {
                let idx: Oid = lfirst_oid(cell);
                let idxRel: Relation = index_open(idx, AccessShareLock);

                if (*(*idxRel).rd_index).indisunique || (*(*idxRel).rd_index).indisprimary {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_WRONG_OBJECT_TYPE),
                        errmsg!(
                            "cannot attach foreign table \"%s\" as partition of partitioned table \"%s\"",
                            RelationGetRelationName(attachrel),
                            RelationGetRelationName(rel)
                        ),
                        errdetail!(
                            "Partitioned table \"%s\" contains unique indexes.",
                            RelationGetRelationName(rel)
                        )
                    );
                }
                index_close(idxRel, AccessShareLock);
            });

            break 'out; /* goto out */
        }

        /*
         * For each index on the partitioned table, find a matching one in the
         * partition-to-be; if one is not found, create one.
         */
        foreach!(cell, idxes, {
            let idx: Oid = lfirst_oid(cell);
            let idxRel: Relation = index_open(idx, AccessShareLock);
            let info: *mut IndexInfo;
            let attmap: *mut AttrMap;
            let mut found: bool = false;
            let constraintOid: Oid;

            /*
             * Ignore indexes in the partitioned table other than partitioned
             * indexes.
             */
            if (*(*idxRel).rd_rel).relkind != RELKIND_PARTITIONED_INDEX as c_char {
                index_close(idxRel, AccessShareLock);
                continue;
            }

            /* construct an indexinfo to compare existing indexes against */
            info = BuildIndexInfo(idxRel);
            attmap =
                build_attrmap_by_name(RelationGetDescr(attachrel), RelationGetDescr(rel), false);
            constraintOid = get_relation_idx_constraint_oid(RelationGetRelid(rel), idx);

            /*
             * Scan the list of existing indexes in the partition-to-be, and mark
             * the first matching, valid, unattached one we find, if any, as
             * partition of the parent index.  If we find one, we're done.
             */
            let mut i: c_int = 0;
            while i < list_length(attachRelIdxs) {
                let cldIdxId: Oid = RelationGetRelid(*attachrelIdxRels.offset(i as isize));
                let mut cldConstrOid: Oid = InvalidOid;

                /* does this index have a parent?  if so, can't use it */
                if (*(**attachrelIdxRels.offset(i as isize)).rd_rel).relispartition {
                    i += 1;
                    continue;
                }

                /* If this index is invalid, can't use it */
                if !(*(**attachrelIdxRels.offset(i as isize)).rd_index).indisvalid {
                    i += 1;
                    continue;
                }

                if CompareIndexInfo(
                    *attachInfos.offset(i as isize),
                    info,
                    (**attachrelIdxRels.offset(i as isize)).rd_indcollation,
                    (*idxRel).rd_indcollation,
                    (**attachrelIdxRels.offset(i as isize)).rd_opfamily,
                    (*idxRel).rd_opfamily,
                    attmap,
                ) {
                    /*
                     * If this index is being created in the parent because of a
                     * constraint, then the child needs to have a constraint also,
                     * so look for one.  If there is no such constraint, this
                     * index is no good, so keep looking.
                     */
                    if OidIsValid(constraintOid) {
                        cldConstrOid =
                            get_relation_idx_constraint_oid(RelationGetRelid(attachrel), cldIdxId);
                        /* no dice */
                        if !OidIsValid(cldConstrOid) {
                            i += 1;
                            continue;
                        }

                        /* Ensure they're both the same type of constraint */
                        if get_constraint_type(constraintOid) != get_constraint_type(cldConstrOid) {
                            i += 1;
                            continue;
                        }
                    }

                    /* bingo. */
                    IndexSetParentIndex(*attachrelIdxRels.offset(i as isize), idx);
                    if OidIsValid(constraintOid) {
                        ConstraintSetParentConstraint(
                            cldConstrOid,
                            constraintOid,
                            RelationGetRelid(attachrel),
                        );
                    }
                    found = true;

                    CommandCounterIncrement();
                    break;
                }
                i += 1;
            }

            /*
             * If no suitable index was found in the partition-to-be, create one
             * now.  Note that if this is a PK, not-null constraints must already
             * exist.
             */
            if !found {
                let stmt: *mut IndexStmt;
                /* uninitialized in the C; set by generateClonedIndexStmt */
                let mut conOid: Oid = InvalidOid;

                stmt = generateClonedIndexStmt(null_mut(), idxRel, attmap, &raw mut conOid);
                DefineIndex(
                    null_mut(),
                    RelationGetRelid(attachrel),
                    stmt,
                    InvalidOid,
                    RelationGetRelid(idxRel),
                    conOid,
                    -1,
                    true,
                    false,
                    false,
                    false,
                    false,
                );
            }

            index_close(idxRel, AccessShareLock);
        });
    }

    /* out: */
    /* Clean up. */
    let mut i: c_int = 0;
    while i < list_length(attachRelIdxs) {
        index_close(*attachrelIdxRels.offset(i as isize), AccessShareLock);
        i += 1;
    }
    MemoryContextSwitchTo(oldcxt);
    MemoryContextDelete(cxt);
}

/*
 * CloneRowTriggersToPartition
 *		subroutine for ATExecAttachPartition/DefineRelation to create row
 *		triggers on partitions
 */
unsafe fn CloneRowTriggersToPartition(parent: Relation, partition: Relation) {
    pg_func!(CloneRowTriggersToPartition);
    let pg_trigger: Relation;
    let mut key = MaybeUninit::<ScanKeyData>::uninit();
    let scan: SysScanDesc;
    let mut tuple: HeapTuple;
    let perTupCxt: MemoryContext;

    ScanKeyInit(
        key.as_mut_ptr(),
        Anum_pg_trigger_tgrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationGetRelid(parent)),
    );
    pg_trigger = table_open(TriggerRelationId as Oid, RowExclusiveLock);
    scan = systable_beginscan(
        pg_trigger,
        TriggerRelidNameIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr(),
    );

    perTupCxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"clone trig",
        /* ALLOCSET_SMALL_SIZES */
        ALLOCSET_SMALL_MINSIZE as Size,
        ALLOCSET_SMALL_INITSIZE as Size,
        ALLOCSET_SMALL_MAXSIZE as Size,
    );

    loop {
        tuple = systable_getnext(scan);
        if !HeapTupleIsValid(tuple) {
            break;
        }
        let trigForm: Form_pg_trigger = GETSTRUCT(tuple) as Form_pg_trigger;
        let trigStmt: *mut CreateTrigStmt;
        let mut qual: *mut Node = null_mut();
        let mut value: Datum;
        /* uninitialized in the C; set by heap_getattr */
        let mut isnull: bool = false;
        let mut cols: *mut List = NIL;
        let mut trigargs: *mut List = NIL;
        let oldcxt: MemoryContext;

        /*
         * Ignore statement-level triggers; those are not cloned.
         */
        if TRIGGER_FOR_ROW((*trigForm).tgtype as c_int) == 0 {
            continue;
        }

        /*
         * Don't clone internal triggers, because the constraint cloning code
         * will.
         */
        if (*trigForm).tgisinternal {
            continue;
        }

        /*
         * Complain if we find an unexpected trigger type.
         */
        if !TRIGGER_FOR_BEFORE((*trigForm).tgtype as c_int)
            && !TRIGGER_FOR_AFTER((*trigForm).tgtype as c_int)
        {
            elog!(
                ERROR,
                "unexpected trigger \"%s\" found",
                NameStr(&raw const (*trigForm).tgname)
            );
        }

        /* Use short-lived context for CREATE TRIGGER */
        oldcxt = MemoryContextSwitchTo(perTupCxt);

        /*
         * If there is a WHEN clause, generate a 'cooked' version of it that's
         * appropriate for the partition.
         */
        value = heap_getattr(
            tuple,
            Anum_pg_trigger_tgqual as c_int,
            RelationGetDescr(pg_trigger),
            &raw mut isnull,
        );
        if !isnull {
            qual = stringToNode(TextDatumGetCString(value)) as *mut Node;
            qual = map_partition_varattnos(
                qual as *mut List,
                PRS2_OLD_VARNO as c_int,
                partition,
                parent,
            ) as *mut Node;
            qual = map_partition_varattnos(
                qual as *mut List,
                PRS2_NEW_VARNO as c_int,
                partition,
                parent,
            ) as *mut Node;
        }

        /*
         * If there is a column list, transform it to a list of column names.
         * Note we don't need to map this list in any way ...
         */
        if (*trigForm).tgattr.dim1 > 0 {
            let mut i: c_int;

            i = 0;
            while i < (*trigForm).tgattr.dim1 {
                let col: Form_pg_attribute;

                col = TupleDescAttr(
                    (*parent).rd_att,
                    *(*trigForm).tgattr.values.as_ptr().offset(i as isize) as c_int - 1,
                );
                cols = lappend(
                    cols,
                    makeString(pstrdup(NameStr(&raw const (*col).attname))).cast(),
                );
                i += 1;
            }
        }

        /* Reconstruct trigger arguments list. */
        if (*trigForm).tgnargs > 0 {
            let mut p: *mut c_char;

            value = heap_getattr(
                tuple,
                Anum_pg_trigger_tgargs as c_int,
                RelationGetDescr(pg_trigger),
                &raw mut isnull,
            );
            if isnull {
                elog!(
                    ERROR,
                    "tgargs is null for trigger \"%s\" in partition \"%s\"",
                    NameStr(&raw const (*trigForm).tgname),
                    RelationGetRelationName(partition)
                );
            }

            p = VARDATA_ANY(DatumGetByteaPP(value));

            let mut i: c_int = 0;
            while i < (*trigForm).tgnargs as c_int {
                trigargs = lappend(trigargs, makeString(pstrdup(p)).cast());
                /* strlen(p) + 1 stays inside the tgargs datum */
                p = p.add(strlen(p) + 1);
                i += 1;
            }
        }

        trigStmt = makeNode::<CreateTrigStmt>(T_CreateTrigStmt);
        (*trigStmt).replace = false;
        (*trigStmt).isconstraint = OidIsValid((*trigForm).tgconstraint);
        (*trigStmt).trigname = NameStr(&raw mut (*trigForm).tgname);
        (*trigStmt).relation = null_mut();
        (*trigStmt).funcname = null_mut(); /* passed separately */
        (*trigStmt).args = trigargs;
        (*trigStmt).row = true;
        /* int16 & int, in int, stored in an int16 */
        (*trigStmt).timing =
            ((*trigForm).tgtype as c_int & TRIGGER_TYPE_TIMING_MASK as c_int) as int16;
        (*trigStmt).events =
            ((*trigForm).tgtype as c_int & TRIGGER_TYPE_EVENT_MASK as c_int) as int16;
        (*trigStmt).columns = cols;
        (*trigStmt).whenClause = null_mut(); /* passed separately */
        (*trigStmt).transitionRels = NIL; /* not supported at present */
        (*trigStmt).deferrable = (*trigForm).tgdeferrable;
        (*trigStmt).initdeferred = (*trigForm).tginitdeferred;
        (*trigStmt).constrrel = null_mut(); /* passed separately */

        CreateTriggerFiringOn(
            trigStmt,
            null(),
            RelationGetRelid(partition),
            (*trigForm).tgconstrrelid,
            InvalidOid,
            InvalidOid,
            (*trigForm).tgfoid,
            (*trigForm).oid,
            qual,
            false,
            true,
            (*trigForm).tgenabled,
        );

        MemoryContextSwitchTo(oldcxt);
        MemoryContextReset(perTupCxt);
    }

    MemoryContextDelete(perTupCxt);

    systable_endscan(scan);
    table_close(pg_trigger, RowExclusiveLock);
}

/*
 * ALTER TABLE DETACH PARTITION
 *
 * Return the address of the relation that is no longer a partition of rel.
 *
 * If concurrent mode is requested, we run in two transactions.  A side-
 * effect is that this command cannot run in a multi-part ALTER TABLE.
 * Currently, that's enforced by the grammar.
 *
 * The strategy for concurrency is to first modify the partition's
 * pg_inherit catalog row to make it visible to everyone that the
 * partition is detached, lock the partition against writes, and commit
 * the transaction; anyone who requests the partition descriptor from
 * that point onwards has to ignore such a partition.  In a second
 * transaction, we wait until all transactions that could have seen the
 * partition as attached are gone, then we remove the rest of partition
 * metadata (pg_inherits and pg_class.relpartbounds).
 */
#[allow(unused_variables)] /* wqueue is unused in the C too */
unsafe fn ATExecDetachPartition(
    wqueue: *mut *mut List,
    tab: *mut AlteredTableInfo,
    mut rel: Relation,
    name: *mut RangeVar,
    concurrent: bool,
) -> ObjectAddress {
    pg_func!(ATExecDetachPartition);
    let mut partRel: Relation;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let defaultPartOid: Oid;

    /*
     * We must lock the default partition, because detaching this partition
     * will change its partition constraint.
     */
    defaultPartOid = get_default_oid_from_partdesc(RelationGetPartitionDesc(rel, true));
    if OidIsValid(defaultPartOid) {
        /*
         * Concurrent detaching when a default partition exists is not
         * supported. The main problem is that the default partition
         * constraint would change.  And there's a definitional problem: what
         * should happen to the tuples that are being inserted that belong to
         * the partition being detached?  Putting them on the partition being
         * detached would be wrong, since they'd become "lost" after the
         * detaching completes but we cannot put them in the default partition
         * either until we alter its partition constraint.
         *
         * I think we could solve this problem if we effected the constraint
         * change before committing the first transaction.  But the lock would
         * have to remain AEL and it would cause concurrent query planning to
         * be blocked, so changing it that way would be even worse.
         */
        if concurrent {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!("cannot detach partitions concurrently when a default partition exists")
            );
        }
        LockRelationOid(defaultPartOid, AccessExclusiveLock);
    }

    /*
     * In concurrent mode, the partition is locked with share-update-exclusive
     * in the first transaction.  This allows concurrent transactions to be
     * doing DML to the partition.
     */
    partRel = table_openrv(
        name,
        if concurrent {
            ShareUpdateExclusiveLock
        } else {
            AccessExclusiveLock
        },
    );

    /*
     * Check inheritance conditions and either delete the pg_inherits row (in
     * non-concurrent mode) or just set the inhdetachpending flag.
     */
    if !concurrent {
        RemoveInheritance(partRel, rel, false);
    } else {
        MarkInheritDetached(partRel, rel);
    }

    /*
     * Ensure that foreign keys still hold after this detach.  This keeps
     * locks on the referencing tables, which prevents concurrent transactions
     * from adding rows that we wouldn't see.  For this to work in concurrent
     * mode, it is critical that the partition appears as no longer attached
     * for the RI queries as soon as the first transaction commits.
     */
    ATDetachCheckNoForeignKeyRefs(partRel);

    /*
     * Concurrent mode has to work harder; first we add a new constraint to
     * the partition that matches the partition constraint.  Then we close our
     * existing transaction, and in a new one wait for all processes to catch
     * up on the catalog updates we've done so far; at that point we can
     * complete the operation.
     */
    if concurrent {
        let partrelid: Oid;
        let parentrelid: Oid;
        let mut tag = MaybeUninit::<LOCKTAG>::uninit();
        let parentrelname: *mut c_char;
        let partrelname: *mut c_char;

        /*
         * We're almost done now; the only traces that remain are the
         * pg_inherits tuple and the partition's relpartbounds.  Before we can
         * remove those, we need to wait until all transactions that know that
         * this is a partition are gone.
         */

        /*
         * Remember relation OIDs to re-acquire them later; and relation names
         * too, for error messages if something is dropped in between.
         */
        partrelid = RelationGetRelid(partRel);
        parentrelid = RelationGetRelid(rel);
        parentrelname = MemoryContextStrdup(PortalContext, RelationGetRelationName(rel));
        partrelname = MemoryContextStrdup(PortalContext, RelationGetRelationName(partRel));

        /* Invalidate relcache entries for the parent -- must be before close */
        CacheInvalidateRelcache(rel);

        table_close(partRel, NoLock);
        table_close(rel, NoLock);
        (*tab).rel = null_mut();

        /* Make updated catalog entry visible */
        PopActiveSnapshot();
        CommitTransactionCommand();

        StartTransactionCommand();

        /*
         * Now wait.  This ensures that all queries that were planned
         * including the partition are finished before we remove the rest of
         * catalog entries.  We don't need or indeed want to acquire this
         * lock, though -- that would block later queries.
         *
         * We don't need to concern ourselves with waiting for a lock on the
         * partition itself, since we will acquire AccessExclusiveLock below.
         */
        SET_LOCKTAG_RELATION(tag.as_mut_ptr(), MyDatabaseId, parentrelid);
        WaitForLockersMultiple(list_make1(tag.as_mut_ptr()), AccessExclusiveLock, false);

        /*
         * Now acquire locks in both relations again.  Note they may have been
         * removed in the meantime, so care is required.
         */
        rel = try_relation_open(parentrelid, ShareUpdateExclusiveLock);
        partRel = try_relation_open(partrelid, AccessExclusiveLock);

        /* If the relations aren't there, something bad happened; bail out */
        if rel.is_null() {
            if !partRel.is_null() {
                /* shouldn't happen */
                elog!(
                    WARNING,
                    "dangling partition \"%s\" remains, can't fix",
                    partrelname
                );
            }
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "partitioned table \"%s\" was removed concurrently",
                    parentrelname
                )
            );
        }
        if partRel.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!("partition \"%s\" was removed concurrently", partrelname)
            );
        }

        (*tab).rel = rel;
    }

    /*
     * Detaching the partition might involve TOAST table access, so ensure we
     * have a valid snapshot.
     */
    PushActiveSnapshot(GetTransactionSnapshot());

    /* Do the final part of detaching */
    DetachPartitionFinalize(rel, partRel, concurrent, defaultPartOid);

    PopActiveSnapshot();

    ObjectAddressSet(
        &raw mut address,
        RelationRelationId as Oid,
        RelationGetRelid(partRel),
    );

    /* keep our lock until commit */
    table_close(partRel, NoLock);

    address
}

/*
 * Second part of ALTER TABLE .. DETACH.
 *
 * This is separate so that it can be run independently when the second
 * transaction of the concurrent algorithm fails (crash or abort).
 */
unsafe fn DetachPartitionFinalize(
    rel: Relation,
    partRel: Relation,
    concurrent: bool,
    defaultPartOid: Oid,
) {
    pg_func!(DetachPartitionFinalize);
    let classRel: Relation;
    let fks: *mut List;
    let mut cell: *mut ListCell;
    let indexes: *mut List;
    /* uninitialized in the C; zeroed by the memset below */
    let mut new_val: [Datum; Natts_pg_class as usize];
    /* uninitialized in the C; zeroed by the memsets below */
    let mut new_null: [bool; Natts_pg_class as usize];
    let mut new_repl: [bool; Natts_pg_class as usize];
    let tuple: HeapTuple;
    let newtuple: HeapTuple;
    let mut trigrel: Relation = null_mut();
    let mut fkoids: *mut List = NIL;

    if concurrent {
        /*
         * We can remove the pg_inherits row now. (In the non-concurrent case,
         * this was already done).
         */
        RemoveInheritance(partRel, rel, true);
    }

    /* Drop any triggers that were cloned on creation/attach. */
    DropClonedTriggersFromPartition(RelationGetRelid(partRel));

    /*
     * Detach any foreign keys that are inherited.  This includes creating
     * additional action triggers.
     */
    fks = copyObject(RelationGetFKeyList(partRel));
    if fks != NIL {
        trigrel = table_open(TriggerRelationId as Oid, RowExclusiveLock);
    }

    /*
     * It's possible that the partition being detached has a foreign key that
     * references a partitioned table.  When that happens, there are multiple
     * pg_constraint rows for the partition: one points to the partitioned
     * table itself, while the others point to each of its partitions.  Only
     * the topmost one is to be considered here; the child constraints must be
     * left alone, because conceptually those aren't coming from our parent
     * partitioned table, but from this partition itself.
     *
     * We implement this by collecting all the constraint OIDs in a first scan
     * of the FK array, and skipping in the loop below those constraints whose
     * parents are listed here.
     */
    foreach_node!(
        ForeignKeyCacheInfo,
        T_ForeignKeyCacheInfo,
        fk,
        fk__state,
        fks,
        {
            fkoids = lappend_oid(fkoids, (*fk).conoid);
        }
    );

    foreach!(cell, fks, {
        let fk: *mut ForeignKeyCacheInfo = *lfirst(cell) as *mut ForeignKeyCacheInfo;
        let contup: HeapTuple;
        let conform: Form_pg_constraint;

        contup = SearchSysCache1(CONSTROID, ObjectIdGetDatum((*fk).conoid));
        if !HeapTupleIsValid(contup) {
            elog!(ERROR, "cache lookup failed for constraint %u", (*fk).conoid);
        }
        conform = GETSTRUCT(contup) as Form_pg_constraint;

        /*
         * Consider only inherited foreign keys, and only if their parents
         * aren't in the list.
         */
        if (*conform).contype != CONSTRAINT_FOREIGN as c_char
            || !OidIsValid((*conform).conparentid)
            || list_member_oid(fkoids, (*conform).conparentid)
        {
            ReleaseSysCache(contup);
            continue;
        }

        /*
         * The constraint on this table must be marked no longer a child of
         * the parent's constraint, as do its check triggers.
         */
        ConstraintSetParentConstraint((*fk).conoid, InvalidOid, InvalidOid);

        /*
         * Also, look up the partition's "check" triggers corresponding to the
         * ENFORCED constraint being detached and detach them from the parent
         * triggers. NOT ENFORCED constraints do not have these triggers;
         * therefore, this step is not needed.
         */
        if (*fk).conenforced {
            /* uninitialized in the C; set by GetForeignKeyCheckTriggers */
            let mut insertTriggerOid: Oid = InvalidOid;
            let mut updateTriggerOid: Oid = InvalidOid;

            GetForeignKeyCheckTriggers(
                trigrel,
                (*fk).conoid,
                (*fk).confrelid,
                (*fk).conrelid,
                &raw mut insertTriggerOid,
                &raw mut updateTriggerOid,
            );
            Assert!(OidIsValid(insertTriggerOid));
            TriggerSetParentTrigger(
                trigrel,
                insertTriggerOid,
                InvalidOid,
                RelationGetRelid(partRel),
            );
            Assert!(OidIsValid(updateTriggerOid));
            TriggerSetParentTrigger(
                trigrel,
                updateTriggerOid,
                InvalidOid,
                RelationGetRelid(partRel),
            );
        }

        /*
         * Lastly, create the action triggers on the referenced table, using
         * addFkRecurseReferenced, which requires some elaborate setup (so put
         * it in a separate block).  While at it, if the table is partitioned,
         * that function will recurse to create the pg_constraint rows and
         * action triggers for each partition.
         *
         * Note there's no need to do addFkConstraint() here, because the
         * pg_constraint row already exists.
         */
        {
            let fkconstraint: *mut Constraint;
            /* uninitialized in the C; set by DeconstructFkConstraintRow */
            let mut numfks: c_int = 0;
            /* uninitialized in the C; filled in by DeconstructFkConstraintRow */
            let mut conkey: [AttrNumber; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
            /* uninitialized in the C; filled in by DeconstructFkConstraintRow */
            let mut confkey: [AttrNumber; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
            /* uninitialized in the C; filled in by DeconstructFkConstraintRow */
            let mut conpfeqop: [Oid; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
            /* uninitialized in the C; filled in by DeconstructFkConstraintRow */
            let mut conppeqop: [Oid; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
            /* uninitialized in the C; filled in by DeconstructFkConstraintRow */
            let mut conffeqop: [Oid; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
            /* uninitialized in the C; set by DeconstructFkConstraintRow */
            let mut numfkdelsetcols: c_int = 0;
            /* uninitialized in the C; filled in by DeconstructFkConstraintRow */
            let mut confdelsetcols: [AttrNumber; INDEX_MAX_KEYS as usize] =
                [0; INDEX_MAX_KEYS as usize];
            let refdRel: Relation;

            DeconstructFkConstraintRow(
                contup,
                &raw mut numfks,
                conkey.as_mut_ptr(),
                confkey.as_mut_ptr(),
                conpfeqop.as_mut_ptr(),
                conppeqop.as_mut_ptr(),
                conffeqop.as_mut_ptr(),
                &raw mut numfkdelsetcols,
                confdelsetcols.as_mut_ptr(),
            );

            /* Create a synthetic node we'll use throughout */
            fkconstraint = makeNode::<Constraint>(T_Constraint);
            /* the C assigns the pg_constraint code 'f' to the ConstrType field */
            (*fkconstraint).contype = CONSTRAINT_FOREIGN as ConstrType;
            (*fkconstraint).conname = pstrdup(NameStr(&raw const (*conform).conname));
            (*fkconstraint).deferrable = (*conform).condeferrable;
            (*fkconstraint).initdeferred = (*conform).condeferred;
            (*fkconstraint).is_enforced = (*conform).conenforced;
            (*fkconstraint).skip_validation = true;
            (*fkconstraint).initially_valid = (*conform).convalidated;
            /* a few irrelevant fields omitted here */
            (*fkconstraint).pktable = null_mut();
            (*fkconstraint).fk_attrs = NIL;
            (*fkconstraint).pk_attrs = NIL;
            (*fkconstraint).fk_matchtype = (*conform).confmatchtype;
            (*fkconstraint).fk_upd_action = (*conform).confupdtype;
            (*fkconstraint).fk_del_action = (*conform).confdeltype;
            (*fkconstraint).fk_del_set_cols = NIL;
            (*fkconstraint).old_conpfeqop = NIL;
            (*fkconstraint).old_pktable_oid = InvalidOid;
            (*fkconstraint).location = -1;

            /* set up colnames, used to generate the constraint name */
            let mut i: c_int = 0;
            while i < numfks {
                let att: Form_pg_attribute;

                /* conkey[i] - 1: an int16 widened to int */
                att = TupleDescAttr(
                    RelationGetDescr(partRel),
                    *conkey.as_ptr().add(i as usize) as c_int - 1,
                );

                (*fkconstraint).fk_attrs = lappend(
                    (*fkconstraint).fk_attrs,
                    makeString(NameStr(&raw mut (*att).attname)).cast(),
                );
                i += 1;
            }

            refdRel = table_open((*fk).confrelid, ShareRowExclusiveLock);

            addFkRecurseReferenced(
                fkconstraint,
                partRel,
                refdRel,
                (*conform).conindid,
                (*fk).conoid,
                numfks,
                confkey.as_mut_ptr(),
                conkey.as_mut_ptr(),
                conpfeqop.as_mut_ptr(),
                conppeqop.as_mut_ptr(),
                conffeqop.as_mut_ptr(),
                numfkdelsetcols,
                confdelsetcols.as_mut_ptr(),
                true,
                InvalidOid,
                InvalidOid,
                (*conform).conperiod,
            );
            table_close(refdRel, NoLock); /* keep lock till end of xact */
        }

        ReleaseSysCache(contup);
    });
    list_free_deep(fks);
    if !trigrel.is_null() {
        table_close(trigrel, RowExclusiveLock);
    }

    /*
     * Any sub-constraints that are in the referenced-side of a larger
     * constraint have to be removed.  This partition is no longer part of the
     * key space of the constraint.
     */
    foreach!(cell, GetParentedForeignKeyRefs(partRel), {
        let constrOid: Oid = lfirst_oid(cell);
        /* uninitialized in the C; set by ObjectAddressSet */
        let mut constraint: ObjectAddress = ObjectAddress {
            classId: 0,
            objectId: 0,
            objectSubId: 0,
        };

        ConstraintSetParentConstraint(constrOid, InvalidOid, InvalidOid);
        deleteDependencyRecordsForClass(
            ConstraintRelationId as Oid,
            constrOid,
            ConstraintRelationId as Oid,
            DEPENDENCY_INTERNAL as c_char,
        );
        CommandCounterIncrement();

        ObjectAddressSet(&raw mut constraint, ConstraintRelationId as Oid, constrOid);
        performDeletion(&raw const constraint, DROP_RESTRICT, 0);
    });

    /* Now we can detach indexes */
    indexes = RelationGetIndexList(partRel);
    foreach!(cell, indexes, {
        let idxid: Oid = lfirst_oid(cell);
        let parentidx: Oid;
        let idx: Relation;
        let constrOid: Oid;
        let parentConstrOid: Oid;

        if !has_superclass(idxid) {
            continue;
        }

        parentidx = get_partition_parent(idxid, false);
        Assert!(IndexGetRelation(parentidx, false) == RelationGetRelid(rel));

        idx = index_open(idxid, AccessExclusiveLock);
        IndexSetParentIndex(idx, InvalidOid);

        /*
         * If there's a constraint associated with the index, detach it too.
         * Careful: it is possible for a constraint index in a partition to be
         * the child of a non-constraint index, so verify whether the parent
         * index does actually have a constraint.
         */
        constrOid = get_relation_idx_constraint_oid(RelationGetRelid(partRel), idxid);
        parentConstrOid = get_relation_idx_constraint_oid(RelationGetRelid(rel), parentidx);
        if OidIsValid(parentConstrOid) && OidIsValid(constrOid) {
            ConstraintSetParentConstraint(constrOid, InvalidOid, InvalidOid);
        }

        index_close(idx, NoLock);
    });

    /* Update pg_class tuple */
    classRel = table_open(RelationRelationId as Oid, RowExclusiveLock);
    tuple = SearchSysCacheCopy1(RELOID, ObjectIdGetDatum(RelationGetRelid(partRel)));
    if !HeapTupleIsValid(tuple) {
        elog!(
            ERROR,
            "cache lookup failed for relation %u",
            RelationGetRelid(partRel)
        );
    }
    Assert!((*(GETSTRUCT(tuple) as Form_pg_class)).relispartition);

    /* Clear relpartbound and reset relispartition */
    /* memset(new_val, 0, sizeof(new_val)); */
    new_val = [0 as Datum; Natts_pg_class as usize];
    /* memset(new_null, false, sizeof(new_null)); */
    new_null = [false; Natts_pg_class as usize];
    /* memset(new_repl, false, sizeof(new_repl)); */
    new_repl = [false; Natts_pg_class as usize];
    new_val[(Anum_pg_class_relpartbound - 1) as usize] = 0 as Datum;
    new_null[(Anum_pg_class_relpartbound - 1) as usize] = true;
    new_repl[(Anum_pg_class_relpartbound - 1) as usize] = true;
    newtuple = heap_modify_tuple(
        tuple,
        RelationGetDescr(classRel),
        new_val.as_ptr(),
        new_null.as_ptr(),
        new_repl.as_ptr(),
    );

    (*(GETSTRUCT(newtuple) as Form_pg_class)).relispartition = false;
    CatalogTupleUpdate(classRel, &raw const (*newtuple).t_self, newtuple);
    heap_freetuple(newtuple);
    table_close(classRel, RowExclusiveLock);

    /*
     * Drop identity property from all identity columns of partition.
     */
    let mut attno: c_int = 0;
    /* relnatts, an int16, compared in int */
    while attno < RelationGetNumberOfAttributes(partRel) as c_int {
        let attr: Form_pg_attribute = TupleDescAttr((*partRel).rd_att, attno);

        if !(*attr).attisdropped && (*attr).attidentity != 0 {
            ATExecDropIdentity(
                partRel,
                NameStr(&raw const (*attr).attname),
                false,
                AccessExclusiveLock,
                true,
                true,
            );
        }
        attno += 1;
    }

    if OidIsValid(defaultPartOid) {
        /*
         * If the relation being detached is the default partition itself,
         * remove it from the parent's pg_partitioned_table entry.
         *
         * If not, we must invalidate default partition's relcache entry, as
         * in StorePartitionBound: its partition constraint depends on every
         * other partition's partition constraint.
         */
        if RelationGetRelid(partRel) == defaultPartOid {
            update_default_partition_oid(RelationGetRelid(rel), InvalidOid);
        } else {
            CacheInvalidateRelcacheByRelid(defaultPartOid);
        }
    }

    /*
     * Invalidate the parent's relcache so that the partition is no longer
     * included in its partition descriptor.
     */
    CacheInvalidateRelcache(rel);

    /*
     * If the partition we just detached is partitioned itself, invalidate
     * relcache for all descendent partitions too to ensure that their
     * rd_partcheck expression trees are rebuilt; must lock partitions before
     * doing so, using the same lockmode as what partRel has been locked with
     * by the caller.
     */
    if (*(*partRel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        let children: *mut List;

        children = find_all_inheritors(RelationGetRelid(partRel), AccessExclusiveLock, null_mut());
        foreach!(cell, children, {
            CacheInvalidateRelcacheByRelid(lfirst_oid(cell));
        });
    }
}

/*
 * ALTER TABLE ... DETACH PARTITION ... FINALIZE
 *
 * To use when a DETACH PARTITION command previously did not run to
 * completion; this completes the detaching process.
 */
unsafe fn ATExecDetachPartitionFinalize(rel: Relation, name: *mut RangeVar) -> ObjectAddress {
    let partRel: Relation;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let snap: Snapshot = GetActiveSnapshot();

    partRel = table_openrv(name, AccessExclusiveLock);

    /*
     * Wait until existing snapshots are gone.  This is important if the
     * second transaction of DETACH PARTITION CONCURRENTLY is canceled: the
     * user could immediately run DETACH FINALIZE without actually waiting for
     * existing transactions.  We must not complete the detach action until
     * all such queries are complete (otherwise we would present them with an
     * inconsistent view of catalogs).
     */
    WaitForOlderSnapshots((*snap).xmin, false);

    DetachPartitionFinalize(rel, partRel, true, InvalidOid);

    ObjectAddressSet(
        &raw mut address,
        RelationRelationId as Oid,
        RelationGetRelid(partRel),
    );

    table_close(partRel, NoLock);

    address
}

/*
 * DropClonedTriggersFromPartition
 *		subroutine for ATExecDetachPartition to remove any triggers that were
 *		cloned to the partition when it was created-as-partition or attached.
 *		This undoes what CloneRowTriggersToPartition did.
 */
unsafe fn DropClonedTriggersFromPartition(partitionId: Oid) {
    let mut skey = MaybeUninit::<ScanKeyData>::uninit();
    let scan: SysScanDesc;
    let mut trigtup: HeapTuple;
    let tgrel: Relation;
    let objects: *mut ObjectAddresses;

    objects = new_object_addresses();

    /*
     * Scan pg_trigger to search for all triggers on this rel.
     */
    ScanKeyInit(
        skey.as_mut_ptr(),
        Anum_pg_trigger_tgrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(partitionId),
    );
    tgrel = table_open(TriggerRelationId as Oid, RowExclusiveLock);
    scan = systable_beginscan(
        tgrel,
        TriggerRelidNameIndexId as Oid,
        true,
        null_mut(),
        1,
        skey.as_mut_ptr(),
    );
    loop {
        trigtup = systable_getnext(scan);
        if !HeapTupleIsValid(trigtup) {
            break;
        }
        let pg_trigger: Form_pg_trigger = GETSTRUCT(trigtup) as Form_pg_trigger;
        /* uninitialized in the C; set by ObjectAddressSet */
        let mut trig: ObjectAddress = ObjectAddress {
            classId: 0,
            objectId: 0,
            objectSubId: 0,
        };

        /* Ignore triggers that weren't cloned */
        if !OidIsValid((*pg_trigger).tgparentid) {
            continue;
        }

        /*
         * Ignore internal triggers that are implementation objects of foreign
         * keys, because these will be detached when the foreign keys
         * themselves are.
         */
        if OidIsValid((*pg_trigger).tgconstrrelid) {
            continue;
        }

        /*
         * This is ugly, but necessary: remove the dependency markings on the
         * trigger so that it can be removed.
         */
        deleteDependencyRecordsForClass(
            TriggerRelationId as Oid,
            (*pg_trigger).oid,
            TriggerRelationId as Oid,
            DEPENDENCY_PARTITION_PRI as c_char,
        );
        deleteDependencyRecordsForClass(
            TriggerRelationId as Oid,
            (*pg_trigger).oid,
            RelationRelationId as Oid,
            DEPENDENCY_PARTITION_SEC as c_char,
        );

        /* remember this trigger to remove it below */
        ObjectAddressSet(&raw mut trig, TriggerRelationId as Oid, (*pg_trigger).oid);
        add_exact_object_address(&raw const trig, objects);
    }

    /* make the dependency removal visible to the deletion below */
    CommandCounterIncrement();
    performMultipleDeletions(objects, DROP_RESTRICT, PERFORM_DELETION_INTERNAL as c_int);

    /* done */
    free_object_addresses(objects);
    systable_endscan(scan);
    table_close(tgrel, RowExclusiveLock);
}

/*
 * Before acquiring lock on an index, acquire the same lock on the owning
 * table.
 */
#[repr(C)]
struct AttachIndexCallbackState {
    partitionOid: Oid,
    parentTblOid: Oid,
    lockedParentTbl: bool,
}

/* sizes and offsets from the C, compiled against the 19.0 headers */
const _: () = assert!(size_of::<AttachIndexCallbackState>() == 12);
const _: () = assert!(offset_of!(AttachIndexCallbackState, partitionOid) == 0);
const _: () = assert!(offset_of!(AttachIndexCallbackState, parentTblOid) == 4);
const _: () = assert!(offset_of!(AttachIndexCallbackState, lockedParentTbl) == 8);

unsafe extern "C" fn RangeVarCallbackForAttachIndex(
    rv: *const RangeVar,
    relOid: Oid,
    oldRelOid: Oid,
    arg: *mut c_void,
) {
    pg_func!(RangeVarCallbackForAttachIndex);
    let state: *mut AttachIndexCallbackState;
    let classform: Form_pg_class;
    let tuple: HeapTuple;

    state = arg as *mut AttachIndexCallbackState;

    if !(*state).lockedParentTbl {
        LockRelationOid((*state).parentTblOid, AccessShareLock);
        (*state).lockedParentTbl = true;
    }

    /*
     * If we previously locked some other heap, and the name we're looking up
     * no longer refers to an index on that relation, release the now-useless
     * lock.  XXX maybe we should do *after* we verify whether the index does
     * not actually belong to the same relation ...
     */
    if relOid != oldRelOid && OidIsValid((*state).partitionOid) {
        UnlockRelationOid((*state).partitionOid, AccessShareLock);
        (*state).partitionOid = InvalidOid;
    }

    /* Didn't find a relation, so no need for locking or permission checks. */
    if !OidIsValid(relOid) {
        return;
    }

    tuple = SearchSysCache1(RELOID, ObjectIdGetDatum(relOid));
    if !HeapTupleIsValid(tuple) {
        return; /* concurrently dropped, so nothing to do */
    }
    classform = GETSTRUCT(tuple) as Form_pg_class;
    if (*classform).relkind != RELKIND_PARTITIONED_INDEX as c_char
        && (*classform).relkind != RELKIND_INDEX as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!("\"%s\" is not an index", (*rv).relname)
        );
    }
    ReleaseSysCache(tuple);

    /*
     * Since we need only examine the heap's tupledesc, an access share lock
     * on it (preventing any DDL) is sufficient.
     */
    (*state).partitionOid = IndexGetRelation(relOid, false);
    LockRelationOid((*state).partitionOid, AccessShareLock);
}

/*
 * ALTER INDEX i1 ATTACH PARTITION i2
 */
#[allow(unused_variables)] /* wqueue is unused in the C too */
unsafe fn ATExecAttachPartitionIdx(
    wqueue: *mut *mut List,
    parentIdx: Relation,
    name: *mut RangeVar,
) -> ObjectAddress {
    pg_func!(ATExecAttachPartitionIdx);
    let partIdx: Relation;
    let partTbl: Relation;
    let parentTbl: Relation;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let partIdxId: Oid;
    let currParent: Oid;
    /* uninitialized in the C; every field is set below */
    let mut state: AttachIndexCallbackState = AttachIndexCallbackState {
        partitionOid: 0,
        parentTblOid: 0,
        lockedParentTbl: false,
    };

    /*
     * We need to obtain lock on the index 'name' to modify it, but we also
     * need to read its owning table's tuple descriptor -- so we need to lock
     * both.  To avoid deadlocks, obtain lock on the table before doing so on
     * the index.  Furthermore, we need to examine the parent table of the
     * partition, so lock that one too.
     */
    state.partitionOid = InvalidOid;
    state.parentTblOid = (*(*parentIdx).rd_index).indrelid;
    state.lockedParentTbl = false;
    partIdxId = RangeVarGetRelidExtended(
        name,
        AccessExclusiveLock,
        0,
        Some(RangeVarCallbackForAttachIndex),
        (&raw mut state).cast(),
    );
    /* Not there? */
    if !OidIsValid(partIdxId) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("index \"%s\" does not exist", (*name).relname)
        );
    }

    /* no deadlock risk: RangeVarGetRelidExtended already acquired the lock */
    partIdx = relation_open(partIdxId, AccessExclusiveLock);

    /* we already hold locks on both tables, so this is safe: */
    parentTbl = relation_open((*(*parentIdx).rd_index).indrelid, AccessShareLock);
    partTbl = relation_open((*(*partIdx).rd_index).indrelid, NoLock);

    ObjectAddressSet(
        &raw mut address,
        RelationRelationId as Oid,
        RelationGetRelid(partIdx),
    );

    /*
     * Check if the index is already attached to the correct parent,
     * ultimately attempting one round of validation if already the case.
     */
    currParent = if (*(*partIdx).rd_rel).relispartition {
        get_partition_parent(partIdxId, false)
    } else {
        InvalidOid
    };
    if currParent != RelationGetRelid(parentIdx) {
        let childInfo: *mut IndexInfo;
        let parentInfo: *mut IndexInfo;
        let attmap: *mut AttrMap;
        let mut found: bool;
        let mut i: c_int;
        let partDesc: PartitionDesc;
        let constraintOid: Oid;
        let mut cldConstrId: Oid = InvalidOid;

        /*
         * If this partition already has an index attached, refuse the
         * operation.
         */
        refuseDupeIndexAttach(parentIdx, partIdx, partTbl);

        if OidIsValid(currParent) {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "cannot attach index \"%s\" as a partition of index \"%s\"",
                    RelationGetRelationName(partIdx),
                    RelationGetRelationName(parentIdx)
                ),
                errdetail!(
                    "Index \"%s\" is already attached to another index.",
                    RelationGetRelationName(partIdx)
                )
            );
        }

        /* Make sure it indexes a partition of the other index's table */
        partDesc = RelationGetPartitionDesc(parentTbl, true);
        found = false;
        i = 0;
        while i < (*partDesc).nparts {
            if *(*partDesc).oids.offset(i as isize) == state.partitionOid {
                found = true;
                break;
            }
            i += 1;
        }
        if !found {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "cannot attach index \"%s\" as a partition of index \"%s\"",
                    RelationGetRelationName(partIdx),
                    RelationGetRelationName(parentIdx)
                ),
                errdetail!(
                    "Index \"%s\" is not an index on any partition of table \"%s\".",
                    RelationGetRelationName(partIdx),
                    RelationGetRelationName(parentTbl)
                )
            );
        }

        /* Ensure the indexes are compatible */
        childInfo = BuildIndexInfo(partIdx);
        parentInfo = BuildIndexInfo(parentIdx);
        attmap = build_attrmap_by_name(
            RelationGetDescr(partTbl),
            RelationGetDescr(parentTbl),
            false,
        );
        if !CompareIndexInfo(
            childInfo,
            parentInfo,
            (*partIdx).rd_indcollation,
            (*parentIdx).rd_indcollation,
            (*partIdx).rd_opfamily,
            (*parentIdx).rd_opfamily,
            attmap,
        ) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "cannot attach index \"%s\" as a partition of index \"%s\"",
                    RelationGetRelationName(partIdx),
                    RelationGetRelationName(parentIdx)
                ),
                errdetail!("The index definitions do not match.")
            );
        }

        /*
         * If there is a constraint in the parent, make sure there is one in
         * the child too.
         */
        constraintOid = get_relation_idx_constraint_oid(
            RelationGetRelid(parentTbl),
            RelationGetRelid(parentIdx),
        );

        if OidIsValid(constraintOid) {
            cldConstrId = get_relation_idx_constraint_oid(RelationGetRelid(partTbl), partIdxId);
            if !OidIsValid(cldConstrId) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!(
                        "cannot attach index \"%s\" as a partition of index \"%s\"",
                        RelationGetRelationName(partIdx),
                        RelationGetRelationName(parentIdx)
                    ),
                    errdetail!(
                        "The index \"%s\" belongs to a constraint in table \"%s\" but no constraint exists for index \"%s\".",
                        RelationGetRelationName(parentIdx),
                        RelationGetRelationName(parentTbl),
                        RelationGetRelationName(partIdx)
                    )
                );
            }
        }

        /*
         * If it's a primary key, make sure the columns in the partition are
         * NOT NULL.
         */
        if (*(*parentIdx).rd_index).indisprimary {
            verifyPartitionIndexNotNull(childInfo, partTbl);
        }

        /* All good -- do it */
        IndexSetParentIndex(partIdx, RelationGetRelid(parentIdx));
        if OidIsValid(constraintOid) {
            ConstraintSetParentConstraint(cldConstrId, constraintOid, RelationGetRelid(partTbl));
        }

        free_attrmap(attmap);

        validatePartitionedIndex(parentIdx, parentTbl);
    } else if !(*(*parentIdx).rd_index).indisvalid {
        /*
         * The index is attached, but the parent is still invalid; see if it
         * can be validated now.
         */
        validatePartitionedIndex(parentIdx, parentTbl);
    }

    relation_close(parentTbl, AccessShareLock);
    /* keep these locks till commit */
    relation_close(partTbl, NoLock);
    relation_close(partIdx, NoLock);

    address
}

/*
 * Verify whether the given partition already contains an index attached
 * to the given partitioned index.  If so, raise an error.
 */
unsafe fn refuseDupeIndexAttach(parentIdx: Relation, partIdx: Relation, partitionTbl: Relation) {
    pg_func!(refuseDupeIndexAttach);
    let existingIdx: Oid;

    existingIdx = index_get_partition(partitionTbl, RelationGetRelid(parentIdx));
    if OidIsValid(existingIdx) {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "cannot attach index \"%s\" as a partition of index \"%s\"",
                RelationGetRelationName(partIdx),
                RelationGetRelationName(parentIdx)
            ),
            errdetail!(
                "Another index \"%s\" is already attached for partition \"%s\".",
                get_rel_name(existingIdx),
                RelationGetRelationName(partitionTbl)
            )
        );
    }
}

/*
 * Verify whether the set of attached partition indexes to a parent index on
 * a partitioned table is complete.  If it is, mark the parent index valid.
 *
 * This should be called each time a partition index is attached.
 */
unsafe fn validatePartitionedIndex(partedIdx: Relation, partedTbl: Relation) {
    pg_func!(validatePartitionedIndex);
    let inheritsRel: Relation;
    let scan: SysScanDesc;
    let mut key = MaybeUninit::<ScanKeyData>::uninit();
    let mut tuples: c_int = 0;
    let mut inhTup: HeapTuple;
    let mut updated: bool = false;

    Assert!((*(*partedIdx).rd_rel).relkind == RELKIND_PARTITIONED_INDEX as c_char);

    /*
     * Scan pg_inherits for this parent index.  Count each valid index we find
     * (verifying the pg_index entry for each), and if we reach the total
     * amount we expect, we can mark this parent index as valid.
     */
    inheritsRel = table_open(InheritsRelationId as Oid, AccessShareLock);
    ScanKeyInit(
        key.as_mut_ptr(),
        Anum_pg_inherits_inhparent as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationGetRelid(partedIdx)),
    );
    scan = systable_beginscan(
        inheritsRel,
        InheritsParentIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr(),
    );
    loop {
        inhTup = systable_getnext(scan);
        if inhTup.is_null() {
            break;
        }
        let inhForm: Form_pg_inherits = GETSTRUCT(inhTup) as Form_pg_inherits;
        let indTup: HeapTuple;
        let indexForm: Form_pg_index;

        indTup = SearchSysCache1(INDEXRELID, ObjectIdGetDatum((*inhForm).inhrelid));
        if !HeapTupleIsValid(indTup) {
            elog!(
                ERROR,
                "cache lookup failed for index %u",
                (*inhForm).inhrelid
            );
        }
        indexForm = GETSTRUCT(indTup) as Form_pg_index;
        if (*indexForm).indisvalid {
            /* bounded by the number of pg_inherits rows of one index */
            tuples += 1;
        }
        ReleaseSysCache(indTup);
    }

    /* Done with pg_inherits */
    systable_endscan(scan);
    table_close(inheritsRel, AccessShareLock);

    /*
     * If we found as many inherited indexes as the partitioned table has
     * partitions, we're good; update pg_index to set indisvalid.
     */
    if tuples == (*RelationGetPartitionDesc(partedTbl, true)).nparts {
        let idxRel: Relation;
        let indTup: HeapTuple;
        let indexForm: Form_pg_index;

        idxRel = table_open(IndexRelationId as Oid, RowExclusiveLock);
        indTup = SearchSysCacheCopy1(INDEXRELID, ObjectIdGetDatum(RelationGetRelid(partedIdx)));
        if !HeapTupleIsValid(indTup) {
            elog!(
                ERROR,
                "cache lookup failed for index %u",
                RelationGetRelid(partedIdx)
            );
        }
        indexForm = GETSTRUCT(indTup) as Form_pg_index;

        (*indexForm).indisvalid = true;
        updated = true;

        CatalogTupleUpdate(idxRel, &raw const (*indTup).t_self, indTup);

        table_close(idxRel, RowExclusiveLock);
        heap_freetuple(indTup);
    }

    /*
     * If this index is in turn a partition of a larger index, validating it
     * might cause the parent to become valid also.  Try that.
     */
    if updated && (*(*partedIdx).rd_rel).relispartition {
        let parentIdxId: Oid;
        let parentTblId: Oid;
        let parentIdx: Relation;
        let parentTbl: Relation;

        /* make sure we see the validation we just did */
        CommandCounterIncrement();

        parentIdxId = get_partition_parent(RelationGetRelid(partedIdx), false);
        parentTblId = get_partition_parent(RelationGetRelid(partedTbl), false);
        parentIdx = relation_open(parentIdxId, AccessExclusiveLock);
        parentTbl = relation_open(parentTblId, AccessExclusiveLock);
        Assert!(!(*(*parentIdx).rd_index).indisvalid);

        validatePartitionedIndex(parentIdx, parentTbl);

        /*
         * Keep these locks until commit so that the concurrent validator of
         * another index partition cannot miss our uncommitted changes, which
         * would leave the parent index invalid.
         */
        relation_close(parentIdx, NoLock);
        relation_close(parentTbl, NoLock);
    }
}

/*
 * When attaching an index as a partition of a partitioned index which is a
 * primary key, verify that all the columns in the partition are marked NOT
 * NULL.
 */
unsafe fn verifyPartitionIndexNotNull(iinfo: *mut IndexInfo, partition: Relation) {
    pg_func!(verifyPartitionIndexNotNull);
    let mut i: c_int = 0;
    while i < (*iinfo).ii_NumIndexKeyAttrs {
        /* ii_IndexAttrNumbers[i] - 1: an int16 widened to int */
        let att: Form_pg_attribute = TupleDescAttr(
            RelationGetDescr(partition),
            *(*iinfo).ii_IndexAttrNumbers.as_ptr().offset(i as isize) as c_int - 1,
        );

        if !(*att).attnotnull {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!("invalid primary key definition"),
                errdetail!(
                    "Column \"%s\" of relation \"%s\" is not marked NOT NULL.",
                    NameStr(&raw const (*att).attname),
                    RelationGetRelationName(partition)
                )
            );
        }
        i += 1;
    }
}

/*
 * Return an OID list of constraints that reference the given relation
 * that are marked as having a parent constraints.
 */
unsafe fn GetParentedForeignKeyRefs(partition: Relation) -> *mut List {
    let pg_constraint: Relation;
    let mut tuple: HeapTuple;
    let scan: SysScanDesc;
    let mut key = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let mut constraints: *mut List = NIL;

    /*
     * If no indexes, or no columns are referenceable by FKs, we can avoid the
     * scan.
     */
    if RelationGetIndexList(partition) == NIL
        || bms_is_empty(RelationGetIndexAttrBitmap(partition, INDEX_ATTR_BITMAP_KEY))
    {
        return NIL;
    }

    /* Search for constraints referencing this table */
    pg_constraint = table_open(ConstraintRelationId as Oid, AccessShareLock);
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_constraint_confrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationGetRelid(partition)),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_constraint_contype as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_CHAREQ as RegProcedure,
        CharGetDatum(CONSTRAINT_FOREIGN as c_char),
    );

    /* XXX This is a seqscan, as we don't have a usable index */
    scan = systable_beginscan(
        pg_constraint,
        InvalidOid,
        true,
        null_mut(),
        2,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );
    loop {
        tuple = systable_getnext(scan);
        if tuple.is_null() {
            break;
        }
        let constrForm: Form_pg_constraint = GETSTRUCT(tuple) as Form_pg_constraint;

        /*
         * We only need to process constraints that are part of larger ones.
         */
        if !OidIsValid((*constrForm).conparentid) {
            continue;
        }

        constraints = lappend_oid(constraints, (*constrForm).oid);
    }

    systable_endscan(scan);
    table_close(pg_constraint, AccessShareLock);

    constraints
}

/*
 * During DETACH PARTITION, verify that any foreign keys pointing to the
 * partitioned table would not become invalid.  An error is raised if any
 * referenced values exist.
 */
unsafe fn ATDetachCheckNoForeignKeyRefs(partition: Relation) {
    pg_func!(ATDetachCheckNoForeignKeyRefs);
    let constraints: *mut List;
    let mut cell: *mut ListCell;

    constraints = GetParentedForeignKeyRefs(partition);

    foreach!(cell, constraints, {
        let constrOid: Oid = lfirst_oid(cell);
        let tuple: HeapTuple;
        let constrForm: Form_pg_constraint;
        let rel: Relation;
        /* Trigger trig = {0}; */
        let mut trig: Trigger = core::mem::zeroed();

        tuple = SearchSysCache1(CONSTROID, ObjectIdGetDatum(constrOid));
        if !HeapTupleIsValid(tuple) {
            elog!(ERROR, "cache lookup failed for constraint %u", constrOid);
        }
        constrForm = GETSTRUCT(tuple) as Form_pg_constraint;

        Assert!(OidIsValid((*constrForm).conparentid));
        Assert!((*constrForm).confrelid == RelationGetRelid(partition));

        /* prevent data changes into the referencing table until commit */
        rel = table_open((*constrForm).conrelid, ShareLock);

        trig.tgoid = InvalidOid;
        trig.tgname = NameStr(&raw mut (*constrForm).conname);
        trig.tgenabled = TRIGGER_FIRES_ON_ORIGIN as c_char;
        trig.tgisinternal = true;
        trig.tgconstrrelid = RelationGetRelid(partition);
        trig.tgconstrindid = (*constrForm).conindid;
        trig.tgconstraint = (*constrForm).oid;
        trig.tgdeferrable = false;
        trig.tginitdeferred = false;
        /* we needn't fill in remaining fields */

        RI_PartitionRemove_Check(&raw mut trig, rel, partition);

        ReleaseSysCache(tuple);

        table_close(rel, NoLock);
    });
}

/*
 * resolve column compression specification to compression method.
 */
unsafe fn GetAttributeCompression(atttypid: Oid, compression: *const c_char) -> c_char {
    pg_func!(GetAttributeCompression);
    let cmethod: c_char;

    if compression.is_null() || strcmp(compression, c"default".as_ptr()) == 0 {
        return InvalidCompressionMethod as c_char;
    }

    /*
     * To specify a nondefault method, the column data type must be toastable.
     * Note this says nothing about whether the column's attstorage setting
     * permits compression; we intentionally allow attstorage and
     * attcompression to be independent.  But with a non-toastable type,
     * attstorage could not be set to a value that would permit compression.
     *
     * We don't actually need to enforce this, since nothing bad would happen
     * if attcompression were non-default; it would never be consulted.  But
     * it seems more user-friendly to complain about a certainly-useless
     * attempt to set the property.
     */
    if !TypeIsToastable(atttypid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "column data type %s does not support compression",
                format_type_be(atttypid)
            )
        );
    }

    cmethod = CompressionNameToMethod(compression);
    if !CompressionMethodIsValid(cmethod) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid compression method \"%s\"", compression)
        );
    }

    cmethod
}

/*
 * resolve column storage specification
 */
unsafe fn GetAttributeStorage(atttypid: Oid, storagemode: *const c_char) -> c_char {
    pg_func!(GetAttributeStorage);
    #[allow(unused_assignments)] /* the C's initializer, never read */ let mut cstorage: c_char = 0;

    if pg_strcasecmp(storagemode, c"plain".as_ptr()) == 0 {
        cstorage = TYPSTORAGE_PLAIN as c_char;
    } else if pg_strcasecmp(storagemode, c"external".as_ptr()) == 0 {
        cstorage = TYPSTORAGE_EXTERNAL as c_char;
    } else if pg_strcasecmp(storagemode, c"extended".as_ptr()) == 0 {
        cstorage = TYPSTORAGE_EXTENDED as c_char;
    } else if pg_strcasecmp(storagemode, c"main".as_ptr()) == 0 {
        cstorage = TYPSTORAGE_MAIN as c_char;
    } else if pg_strcasecmp(storagemode, c"default".as_ptr()) == 0 {
        cstorage = get_typstorage(atttypid);
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid storage type \"%s\"", storagemode)
        );
    }

    /*
     * safety check: do not allow toasted storage modes unless column datatype
     * is TOAST-aware.
     */
    if !(cstorage == TYPSTORAGE_PLAIN as c_char || TypeIsToastable(atttypid)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "column data type %s can only have storage PLAIN",
                format_type_be(atttypid)
            )
        );
    }

    cstorage
}
