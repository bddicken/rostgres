/*-------------------------------------------------------------------------
 *
 * parse_utilcmd.rs
 *	  Perform parse analysis work for various utility commands
 *
 * Formerly we did this work during parse_analyze_*() in analyze.c.  However
 * that is fairly unsafe in the presence of querytree caching, since any
 * database state that we depend on in making the transformations might be
 * obsolete by the time the utility command is executed; and utility commands
 * have no infrastructure for holding locks or rechecking plan validity.
 * Hence these functions are now called at the start of execution of their
 * respective utility commands.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *	src/backend/parser/parse_utilcmd.rs
 *
 * Ported from parse_utilcmd.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, strcmp};
use pg_sys::*;

pg_check_decl!(transformCreateStmt(_, _));
pg_check_decl!(expandTableLikeClause(_, _));
pg_check_decl!(generateClonedIndexStmt(_, _, _, _));
pg_check_decl!(transformIndexStmt(_, _, _));
pg_check_decl!(transformStatsStmt(_, _, _));
pg_check_decl!(transformRuleStmt(_, _, _, _));
pg_check_decl!(transformAlterTableStmt(_, _, _, _, _));
pg_check_decl!(transformCreateSchemaStmtElements(_, _, _));
pg_check_decl!(transformPartitionBound(_, _, _));

/* State shared by transformCreateStmt and its subroutines */
/*
 * Private to this file: it never crosses to C, so its layout is not part of
 * any interface.
 */
#[repr(C)]
struct CreateStmtContext {
    pstate: *mut ParseState,  /* overall parser state */
    stmtType: *const c_char,  /* "CREATE [FOREIGN] TABLE" or "ALTER TABLE" */
    relation: *mut RangeVar,  /* relation to create */
    rel: Relation,            /* opened/locked rel, if ALTER */
    inhRelations: *mut List,  /* relations to inherit from */
    isforeign: bool,          /* true if CREATE/ALTER FOREIGN TABLE */
    isalter: bool,            /* true if altering existing table */
    columns: *mut List,       /* ColumnDef items */
    ckconstraints: *mut List, /* CHECK constraints */
    nnconstraints: *mut List, /* NOT NULL constraints */
    fkconstraints: *mut List, /* FOREIGN KEY constraints */
    ixconstraints: *mut List, /* index-creating constraints */
    likeclauses: *mut List,   /* LIKE clauses that need post-processing */
    blist: *mut List,         /* "before list" of things to do before
                               * creating the table */
    alist: *mut List,     /* "after list" of things to do after creating
                           * the table */
    pkey: *mut IndexStmt,               /* PRIMARY KEY index, if any */
    ispartitioned: bool,                /* true if table is partitioned */
    partbound: *mut PartitionBoundSpec, /* transformed FOR VALUES */
    ofType: bool,                       /* true if statement contains OF typename */
}

/* State shared by transformCreateSchemaStmtElements and its subroutines */
/* Private to this file, as CreateStmtContext. */
#[repr(C)]
struct CreateSchemaStmtContext {
    pstate: *mut ParseState,   /* overall parse state */
    schemaname: *const c_char, /* name of schema */
    sequences: *mut List,      /* CREATE SEQUENCE items */
    tables: *mut List,         /* CREATE TABLE items */
    views: *mut List,          /* CREATE VIEW items */
    indexes: *mut List,        /* CREATE INDEX items */
    triggers: *mut List,       /* CREATE TRIGGER items */
    grants: *mut List,         /* GRANT items */
    foreign_keys: *mut List,   /* generated ALTER ADD FOREIGN KEY items */
}

/*
 * The layouts of the two structs as the C compiles them (arm64 and x86-64,
 * LP64), checked although nothing outside this file sees them.
 */
const _: () = {
    assert!(size_of::<CreateStmtContext>() == 144);
    assert!(core::mem::offset_of!(CreateStmtContext, isforeign) == 40);
    assert!(core::mem::offset_of!(CreateStmtContext, isalter) == 41);
    assert!(core::mem::offset_of!(CreateStmtContext, columns) == 48);
    assert!(core::mem::offset_of!(CreateStmtContext, pkey) == 112);
    assert!(core::mem::offset_of!(CreateStmtContext, ispartitioned) == 120);
    assert!(core::mem::offset_of!(CreateStmtContext, partbound) == 128);
    assert!(core::mem::offset_of!(CreateStmtContext, ofType) == 136);
    assert!(size_of::<CreateSchemaStmtContext>() == 72);
    assert!(core::mem::offset_of!(CreateSchemaStmtContext, foreign_keys) == 64);
};

/*
 * transformCreateStmt -
 *	  parse analysis for CREATE TABLE
 *
 * Returns a List of utility commands to be done in sequence.  One of these
 * will be the transformed CreateStmt, but there may be additional actions
 * to be done before and after the actual DefineRelation() call.
 * In addition to normal utility commands such as AlterTableStmt and
 * IndexStmt, the result list may contain TableLikeClause(s), representing
 * the need to perform additional parse analysis after DefineRelation().
 *
 * SQL allows constraints to be scattered all over, so thumb through
 * the columns and collect all constraints into one place.
 * If there are any implied indices (e.g. UNIQUE or PRIMARY KEY)
 * then expand those into multiple IndexStmt blocks.
 *	  - thomas 1997-12-02
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn transformCreateStmt(
    stmt: *mut CreateStmt,
    queryString: *const c_char,
) -> *mut List {
    pg_func!(transformCreateStmt);
    let pstate: *mut ParseState;
    /* uninitialized in the C */
    let mut cxt: CreateStmtContext = core::mem::zeroed();
    let mut result: *mut List;
    let save_alist: *mut List;
    let mut elements: *mut ListCell;
    let namespaceid: Oid;
    let mut existing_relid: Oid = 0;
    let mut pcbstate: MaybeUninit<ParseCallbackState> = MaybeUninit::uninit();

    /* Set up pstate */
    pstate = make_parsestate(null_mut());
    (*pstate).p_sourcetext = queryString;

    /*
     * Look up the creation namespace.  This also checks permissions on the
     * target namespace, locks it against concurrent drops, checks for a
     * preexisting relation in that namespace with the same name, and updates
     * stmt->relation->relpersistence if the selected namespace is temporary.
     */
    setup_parser_errposition_callback(pcbstate.as_mut_ptr(), pstate, (*(*stmt).relation).location);
    namespaceid = RangeVarGetAndCheckCreationNamespace(
        (*stmt).relation,
        NoLock as LOCKMODE,
        &raw mut existing_relid,
    );
    cancel_parser_errposition_callback(pcbstate.as_mut_ptr());

    /*
     * If the relation already exists and the user specified "IF NOT EXISTS",
     * bail out with a NOTICE.
     */
    if (*stmt).if_not_exists && OidIsValid(existing_relid) {
        /*
         * If we are in an extension script, insist that the pre-existing
         * object be a member of the extension, to avoid security risks.
         */
        let mut address: MaybeUninit<ObjectAddress> = MaybeUninit::uninit();

        ObjectAddressSet(
            address.as_mut_ptr(),
            RelationRelationId as Oid,
            existing_relid,
        );
        checkMembershipInCurrentExtension(address.as_mut_ptr());

        /* OK to skip */
        ereport!(
            NOTICE,
            errcode(ERRCODE_DUPLICATE_TABLE),
            errmsg!(
                "relation \"%s\" already exists, skipping",
                (*(*stmt).relation).relname
            )
        );
        return NIL;
    }

    /*
     * If the target relation name isn't schema-qualified, make it so.  This
     * prevents some corner cases in which added-on rewritten commands might
     * think they should apply to other relations that have the same name and
     * are earlier in the search path.  But a local temp table is effectively
     * specified to be in pg_temp, so no need for anything extra in that case.
     */
    if (*(*stmt).relation).schemaname.is_null()
        && (*(*stmt).relation).relpersistence != RELPERSISTENCE_TEMP as c_char
    {
        (*(*stmt).relation).schemaname = get_namespace_name(namespaceid);
    }

    /* Set up CreateStmtContext */
    cxt.pstate = pstate;
    if IsA(stmt, T_CreateForeignTableStmt) {
        cxt.stmtType = c"CREATE FOREIGN TABLE".as_ptr();
        cxt.isforeign = true;
    } else {
        cxt.stmtType = c"CREATE TABLE".as_ptr();
        cxt.isforeign = false;
    }
    cxt.relation = (*stmt).relation;
    cxt.rel = null_mut();
    cxt.inhRelations = (*stmt).inhRelations;
    cxt.isalter = false;
    cxt.columns = NIL;
    cxt.ckconstraints = NIL;
    cxt.nnconstraints = NIL;
    cxt.fkconstraints = NIL;
    cxt.ixconstraints = NIL;
    cxt.likeclauses = NIL;
    cxt.blist = NIL;
    cxt.alist = NIL;
    cxt.pkey = null_mut();
    cxt.ispartitioned = !(*stmt).partspec.is_null();
    cxt.partbound = (*stmt).partbound;
    cxt.ofType = !(*stmt).ofTypename.is_null();

    Assert!((*stmt).ofTypename.is_null() || (*stmt).inhRelations.is_null()); /* grammar enforces */

    if !(*stmt).ofTypename.is_null() {
        transformOfType(&raw mut cxt, (*stmt).ofTypename);
    }

    if !(*stmt).partspec.is_null() {
        if !(*stmt).inhRelations.is_null() && (*stmt).partbound.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!("cannot create partitioned table as inheritance child")
            );
        }
    }

    /*
     * Run through each primary element in the table creation clause. Separate
     * column defs from constraints, and do preliminary analysis.
     */
    foreach!(elements, (*stmt).tableElts, {
        let element: *mut Node = *lfirst(elements) as *mut Node;

        match nodeTag(element) {
            T_ColumnDef => {
                transformColumnDefinition(&raw mut cxt, element as *mut ColumnDef);
            }

            T_Constraint => {
                transformTableConstraint(&raw mut cxt, element as *mut Constraint);
            }

            T_TableLikeClause => {
                transformTableLikeClause(&raw mut cxt, element as *mut TableLikeClause);
            }

            _ => {
                elog!(
                    ERROR,
                    "unrecognized node type: %d",
                    nodeTag(element) as c_int
                );
            }
        }
    });

    /*
     * Transfer anything we already have in cxt.alist into save_alist, to keep
     * it separate from the output of transformIndexConstraints.  (This may
     * not be necessary anymore, but we'll keep doing it to preserve the
     * historical order of execution of the alist commands.)
     */
    save_alist = cxt.alist;
    cxt.alist = NIL;

    Assert!((*stmt).constraints == NIL);

    /*
     * Before processing index constraints, which could include a primary key,
     * we must scan all not-null constraints to propagate the is_not_null flag
     * to each corresponding ColumnDef.  This is necessary because table-level
     * not-null constraints have not been marked in each ColumnDef, and the PK
     * processing code needs to know whether one constraint has already been
     * declared in order not to declare a redundant one.
     */
    foreach_node!(
        Constraint,
        T_Constraint,
        nn,
        nn__state,
        cxt.nnconstraints,
        {
            let colname: *mut c_char = strVal(*linitial((*nn).keys));

            foreach_node!(ColumnDef, T_ColumnDef, cd, cd__state, cxt.columns, {
                /* not our column? */
                if strcmp((*cd).colname, colname) != 0 {
                    continue;
                }
                /* Already marked not-null? Nothing to do */
                if (*cd).is_not_null {
                    break;
                }
                /* Bingo, we're done for this constraint */
                (*cd).is_not_null = true;
                break;
            });
        }
    );

    /*
     * Postprocess constraints that give rise to index definitions.
     */
    transformIndexConstraints(&raw mut cxt);

    /*
     * Re-consideration of LIKE clauses should happen after creation of
     * indexes, but before creation of foreign keys.  This order is critical
     * because a LIKE clause may attempt to create a primary key.  If there's
     * also a pkey in the main CREATE TABLE list, creation of that will not
     * check for a duplicate at runtime (since index_check_primary_key()
     * expects that we rejected dups here).  Creation of the LIKE-generated
     * pkey behaves like ALTER TABLE ADD, so it will check, but obviously that
     * only works if it happens second.  On the other hand, we want to make
     * pkeys before foreign key constraints, in case the user tries to make a
     * self-referential FK.
     */
    cxt.alist = list_concat(cxt.alist, cxt.likeclauses);

    /*
     * Postprocess foreign-key constraints.
     */
    transformFKConstraints(&raw mut cxt, true, false);

    /*
     * Postprocess check constraints.
     *
     * For regular tables all constraints can be marked valid immediately,
     * because the table is new therefore empty. Not so for foreign tables.
     */
    transformCheckConstraints(&raw mut cxt, !cxt.isforeign);

    /*
     * Output results.
     */
    (*stmt).tableElts = cxt.columns;
    (*stmt).constraints = cxt.ckconstraints;
    (*stmt).nnconstraints = cxt.nnconstraints;

    result = lappend(cxt.blist, stmt as *mut c_void);
    result = list_concat(result, cxt.alist);
    result = list_concat(result, save_alist);

    result
}

/*
 * generateSerialExtraStmts
 *		Generate CREATE SEQUENCE and ALTER SEQUENCE ... OWNED BY statements
 *		to create the sequence for a serial or identity column.
 *
 * This includes determining the name the sequence will have.  The caller
 * can ask to get back the name components by passing non-null pointers
 * for snamespace_p and sname_p.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn generateSerialExtraStmts(
    cxt: *mut CreateStmtContext,
    column: *mut ColumnDef,
    seqtypid: Oid,
    mut seqoptions: *mut List,
    for_identity: bool,
    col_exists: bool,
    snamespace_p: *mut *mut c_char,
    sname_p: *mut *mut c_char,
) {
    pg_func!(generateSerialExtraStmts);
    let mut option: *mut ListCell;
    let mut nameEl: *mut DefElem = null_mut();
    let mut loggedEl: *mut DefElem = null_mut();
    let snamespaceid: Oid;
    let mut snamespace: *mut c_char;
    let sname: *mut c_char;
    let mut seqpersistence: c_char;
    let seqstmt: *mut CreateSeqStmt;
    let altseqstmt: *mut AlterSeqStmt;
    let attnamelist: *mut List;

    /* Make a copy of this as we may end up modifying it in the code below */
    seqoptions = list_copy(seqoptions);

    /*
     * Check for non-SQL-standard options (not supported within CREATE
     * SEQUENCE, because they'd be redundant), and remove them from the
     * seqoptions list if found.
     */
    foreach!(option, seqoptions, option__state, {
        let defel: *mut DefElem = lfirst_node::<DefElem>(T_DefElem, option);

        if strcmp((*defel).defname, c"sequence_name".as_ptr()) == 0 {
            if !nameEl.is_null() {
                errorConflictingDefElem(defel, (*cxt).pstate);
            }
            nameEl = defel;
            seqoptions = foreach_delete_current!(seqoptions, option__state);
        } else if strcmp((*defel).defname, c"logged".as_ptr()) == 0
            || strcmp((*defel).defname, c"unlogged".as_ptr()) == 0
        {
            if !loggedEl.is_null() {
                errorConflictingDefElem(defel, (*cxt).pstate);
            }
            loggedEl = defel;
            seqoptions = foreach_delete_current!(seqoptions, option__state);
        }
    });

    /*
     * Determine namespace and name to use for the sequence.
     */
    if !nameEl.is_null() {
        /* Use specified name */
        let rv: *mut RangeVar =
            makeRangeVarFromNameList(castNode::<List, Node>(T_List, (*nameEl).arg));

        snamespace = (*rv).schemaname;
        if snamespace.is_null() {
            /* Given unqualified SEQUENCE NAME, select namespace */
            if !(*cxt).rel.is_null() {
                snamespaceid = RelationGetNamespace((*cxt).rel);
            } else {
                snamespaceid = RangeVarGetCreationNamespace((*cxt).relation);
            }
            snamespace = get_namespace_name(snamespaceid);
        }
        sname = (*rv).relname;
    } else {
        /*
         * Generate a name.
         *
         * Although we use ChooseRelationName, it's not guaranteed that the
         * selected sequence name won't conflict; given sufficiently long
         * field names, two different serial columns in the same table could
         * be assigned the same sequence name, and we'd not notice since we
         * aren't creating the sequence quite yet.  In practice this seems
         * quite unlikely to be a problem, especially since few people would
         * need two serial columns in one table.
         */
        if !(*cxt).rel.is_null() {
            snamespaceid = RelationGetNamespace((*cxt).rel);
        } else {
            snamespaceid = RangeVarGetCreationNamespace((*cxt).relation);
            RangeVarAdjustRelationPersistence((*cxt).relation, snamespaceid);
        }
        snamespace = get_namespace_name(snamespaceid);
        sname = ChooseRelationName(
            (*(*cxt).relation).relname,
            (*column).colname,
            c"seq".as_ptr(),
            snamespaceid,
            false,
        );
    }

    ereport!(
        DEBUG1,
        errmsg_internal!(
            "%s will create implicit sequence \"%s\" for serial column \"%s.%s\"",
            (*cxt).stmtType,
            sname,
            (*(*cxt).relation).relname,
            (*column).colname
        )
    );

    /*
     * Determine the persistence of the sequence.  By default we copy the
     * persistence of the table, but if LOGGED or UNLOGGED was specified, use
     * that (as long as the table isn't TEMP).
     *
     * For CREATE TABLE, we get the persistence from cxt->relation, which
     * comes from the CreateStmt in progress.  For ALTER TABLE, the parser
     * won't set cxt->relation->relpersistence, but we have cxt->rel as the
     * existing table, so we copy the persistence from there.
     */
    seqpersistence = if !(*cxt).rel.is_null() {
        (*(*(*cxt).rel).rd_rel).relpersistence
    } else {
        (*(*cxt).relation).relpersistence
    };
    if !loggedEl.is_null() {
        if seqpersistence == RELPERSISTENCE_TEMP as c_char {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!("cannot set logged status of a temporary sequence"),
                parser_errposition((*cxt).pstate, (*loggedEl).location)
            );
        } else if strcmp((*loggedEl).defname, c"logged".as_ptr()) == 0 {
            seqpersistence = RELPERSISTENCE_PERMANENT as c_char;
        } else {
            seqpersistence = RELPERSISTENCE_UNLOGGED as c_char;
        }
    }

    /*
     * Build a CREATE SEQUENCE command to create the sequence object, and add
     * it to the list of things to be done before this CREATE/ALTER TABLE.
     */
    seqstmt = makeNode::<CreateSeqStmt>(T_CreateSeqStmt);
    (*seqstmt).for_identity = for_identity;
    (*seqstmt).sequence = makeRangeVar(snamespace, sname, -1);
    (*(*seqstmt).sequence).relpersistence = seqpersistence;
    (*seqstmt).options = seqoptions;

    /*
     * If a sequence data type was specified, add it to the options.  Prepend
     * to the list rather than append; in case a user supplied their own AS
     * clause, the "redundant options" error will point to their occurrence,
     * not our synthetic one.
     */
    if seqtypid != 0 {
        (*seqstmt).options = lcons(
            makeDefElem(
                c"as".as_ptr() as *mut c_char,
                makeTypeNameFromOid(seqtypid, -1) as *mut Node,
                -1,
            ) as *mut c_void,
            (*seqstmt).options,
        );
    }

    /*
     * If this is ALTER ADD COLUMN, make sure the sequence will be owned by
     * the table's owner.  The current user might be someone else (perhaps a
     * superuser, or someone who's only a member of the owning role), but the
     * SEQUENCE OWNED BY mechanisms will bleat unless table and sequence have
     * exactly the same owning role.
     */
    if !(*cxt).rel.is_null() {
        (*seqstmt).ownerId = (*(*(*cxt).rel).rd_rel).relowner;
    } else {
        (*seqstmt).ownerId = InvalidOid;
    }

    (*cxt).blist = lappend((*cxt).blist, seqstmt as *mut c_void);

    /*
     * Store the identity sequence name that we decided on.  ALTER TABLE ...
     * ADD COLUMN ... IDENTITY needs this so that it can fill the new column
     * with values from the sequence, while the association of the sequence
     * with the table is not set until after the ALTER TABLE.
     */
    (*column).identitySequence = (*seqstmt).sequence;

    /*
     * Build an ALTER SEQUENCE ... OWNED BY command to mark the sequence as
     * owned by this column, and add it to the appropriate list of things to
     * be done along with this CREATE/ALTER TABLE.  In a CREATE or ALTER ADD
     * COLUMN, it must be done after the statement because we don't know the
     * column's attnum yet.  But if we do have the attnum (in AT_AddIdentity),
     * we can do the marking immediately, which improves some ALTER TABLE
     * behaviors.
     */
    altseqstmt = makeNode::<AlterSeqStmt>(T_AlterSeqStmt);
    (*altseqstmt).sequence = makeRangeVar(snamespace, sname, -1);
    attnamelist = list_make3(
        makeString(snamespace),
        makeString((*(*cxt).relation).relname),
        makeString((*column).colname),
    );
    (*altseqstmt).options = list_make1(makeDefElem(
        c"owned_by".as_ptr() as *mut c_char,
        attnamelist as *mut Node,
        -1,
    ));
    (*altseqstmt).for_identity = for_identity;

    if col_exists {
        (*cxt).blist = lappend((*cxt).blist, altseqstmt as *mut c_void);
    } else {
        (*cxt).alist = lappend((*cxt).alist, altseqstmt as *mut c_void);
    }

    if !snamespace_p.is_null() {
        *snamespace_p = snamespace;
    }
    if !sname_p.is_null() {
        *sname_p = sname;
    }
}

/*
 * transformColumnDefinition -
 *		transform a single ColumnDef within CREATE TABLE
 *		Also used in ALTER TABLE ADD COLUMN
 */
unsafe fn transformColumnDefinition(cxt: *mut CreateStmtContext, column: *mut ColumnDef) {
    pg_func!(transformColumnDefinition);
    let mut is_serial: bool;
    let mut saw_nullable: bool;
    let mut saw_default: bool;
    let mut saw_identity: bool;
    let mut saw_generated: bool;
    let mut need_notnull: bool = false;
    let mut disallow_noinherit_notnull: bool = false;
    let mut notnull_constraint: *mut Constraint = null_mut();

    (*cxt).columns = lappend((*cxt).columns, column as *mut c_void);

    /* Check for SERIAL pseudo-types */
    is_serial = false;
    if !(*column).typeName.is_null()
        && list_length((*(*column).typeName).names) == 1
        && !(*(*column).typeName).pct_type
    {
        let typname: *mut c_char = strVal(*linitial((*(*column).typeName).names));

        if strcmp(typname, c"smallserial".as_ptr()) == 0
            || strcmp(typname, c"serial2".as_ptr()) == 0
        {
            is_serial = true;
            (*(*column).typeName).names = NIL;
            (*(*column).typeName).typeOid = INT2OID as Oid;
        } else if strcmp(typname, c"serial".as_ptr()) == 0
            || strcmp(typname, c"serial4".as_ptr()) == 0
        {
            is_serial = true;
            (*(*column).typeName).names = NIL;
            (*(*column).typeName).typeOid = INT4OID as Oid;
        } else if strcmp(typname, c"bigserial".as_ptr()) == 0
            || strcmp(typname, c"serial8".as_ptr()) == 0
        {
            is_serial = true;
            (*(*column).typeName).names = NIL;
            (*(*column).typeName).typeOid = INT8OID as Oid;
        }

        /*
         * We have to reject "serial[]" explicitly, because once we've set
         * typeid, LookupTypeName won't notice arrayBounds.  We don't need any
         * special coding for serial(typmod) though.
         */
        if is_serial && (*(*column).typeName).arrayBounds != NIL {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("array of serial is not implemented"),
                parser_errposition((*cxt).pstate, (*(*column).typeName).location)
            );
        }
    }

    /* Do necessary work on the column type declaration */
    if !(*column).typeName.is_null() {
        transformColumnType(cxt, column);
    }

    /* Special actions for SERIAL pseudo-types */
    if is_serial {
        let mut snamespace: *mut c_char = null_mut();
        let mut sname: *mut c_char = null_mut();
        let qstring: *mut c_char;
        let snamenode: *mut A_Const;
        let castnode: *mut TypeCast;
        let funccallnode: *mut FuncCall;
        let constraint: *mut Constraint;

        generateSerialExtraStmts(
            cxt,
            column,
            (*(*column).typeName).typeOid,
            NIL,
            false,
            false,
            &raw mut snamespace,
            &raw mut sname,
        );

        /*
         * Create appropriate constraints for SERIAL.  We do this in full,
         * rather than shortcutting, so that we will detect any conflicting
         * constraints the user wrote (like a different DEFAULT).
         *
         * Create an expression tree representing the function call
         * nextval('sequencename').  We cannot reduce the raw tree to cooked
         * form until after the sequence is created, but there's no need to do
         * so.
         */
        qstring = quote_qualified_identifier(snamespace, sname);
        snamenode = makeNode::<A_Const>(T_A_Const);
        (*snamenode).val.node.type_ = T_String;
        (*snamenode).val.sval.sval = qstring;
        (*snamenode).location = -1;
        castnode = makeNode::<TypeCast>(T_TypeCast);
        (*castnode).typeName = SystemTypeName(c"regclass".as_ptr() as *mut c_char);
        (*castnode).arg = snamenode as *mut Node;
        (*castnode).location = -1;
        funccallnode = makeFuncCall(
            SystemFuncName(c"nextval".as_ptr() as *mut c_char),
            list_make1(castnode),
            COERCE_EXPLICIT_CALL,
            -1,
        );
        constraint = makeNode::<Constraint>(T_Constraint);
        (*constraint).contype = CONSTR_DEFAULT;
        (*constraint).location = -1;
        (*constraint).raw_expr = funccallnode as *mut Node;
        (*constraint).cooked_expr = null_mut();
        (*column).constraints = lappend((*column).constraints, constraint as *mut c_void);

        /* have a not-null constraint added later */
        need_notnull = true;
        disallow_noinherit_notnull = true;
    }

    /* Process column constraints, if any... */
    transformConstraintAttrs((*cxt).pstate, (*column).constraints);

    /*
     * First, scan the column's constraints to see if a not-null constraint
     * that we add must be prevented from being NO INHERIT.  This should be
     * enforced only for PRIMARY KEY, not IDENTITY or SERIAL.  However, if the
     * not-null constraint is specified as a table constraint rather than as a
     * column constraint, AddRelationNotNullConstraints would raise an error
     * if a NO INHERIT mismatch is found.  To avoid inconsistently disallowing
     * it in the table constraint case but not the column constraint case, we
     * disallow it here as well.  Maybe AddRelationNotNullConstraints can be
     * improved someday, so that it doesn't complain, and then we can remove
     * the restriction for SERIAL and IDENTITY here as well.
     */
    if !disallow_noinherit_notnull {
        foreach_node!(
            Constraint,
            T_Constraint,
            constraint,
            constraint__state,
            (*column).constraints,
            {
                match (*constraint).contype {
                    CONSTR_IDENTITY | CONSTR_PRIMARY => {
                        disallow_noinherit_notnull = true;
                    }
                    _ => {}
                }
            }
        );
    }

    /* Now scan them again to do full processing */
    saw_nullable = false;
    saw_default = false;
    saw_identity = false;
    saw_generated = false;

    foreach_node!(
        Constraint,
        T_Constraint,
        constraint,
        constraint__state,
        (*column).constraints,
        {
            match (*constraint).contype {
                CONSTR_NULL => {
                    if (saw_nullable && (*column).is_not_null) || need_notnull {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_SYNTAX_ERROR),
                            errmsg!(
                                "conflicting NULL/NOT NULL declarations for column \"%s\" of table \"%s\"",
                                (*column).colname,
                                (*(*cxt).relation).relname
                            ),
                            parser_errposition((*cxt).pstate, (*constraint).location)
                        );
                    }
                    (*column).is_not_null = false;
                    saw_nullable = true;
                }

                CONSTR_NOTNULL => {
                    if (*cxt).ispartitioned && (*constraint).is_no_inherit {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                            errmsg!(
                                "not-null constraints on partitioned tables cannot be NO INHERIT"
                            )
                        );
                    }

                    /* Disallow conflicting [NOT] NULL markings */
                    if saw_nullable && !(*column).is_not_null {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_SYNTAX_ERROR),
                            errmsg!(
                                "conflicting NULL/NOT NULL declarations for column \"%s\" of table \"%s\"",
                                (*column).colname,
                                (*(*cxt).relation).relname
                            ),
                            parser_errposition((*cxt).pstate, (*constraint).location)
                        );
                    }

                    if disallow_noinherit_notnull && (*constraint).is_no_inherit {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_SYNTAX_ERROR),
                            errmsg!(
                                "conflicting NO INHERIT declarations for not-null constraints on column \"%s\"",
                                (*column).colname
                            )
                        );
                    }

                    /*
                     * If this is the first time we see this column being marked
                     * not-null, add the constraint entry and keep track of it.
                     * Also, remove previous markings that we need one.
                     *
                     * If this is a redundant not-null specification, just check
                     * that it doesn't conflict with what was specified earlier.
                     *
                     * Any conflicts with table constraints will be further
                     * checked in AddRelationNotNullConstraints().
                     */
                    if !(*column).is_not_null {
                        (*column).is_not_null = true;
                        saw_nullable = true;
                        need_notnull = false;

                        (*constraint).keys = list_make1(makeString((*column).colname));
                        notnull_constraint = constraint;
                        (*cxt).nnconstraints =
                            lappend((*cxt).nnconstraints, constraint as *mut c_void);
                    } else if !notnull_constraint.is_null() {
                        if !(*constraint).conname.is_null()
                            && !(*notnull_constraint).conname.is_null()
                            && strcmp((*notnull_constraint).conname, (*constraint).conname) != 0
                        {
                            elog!(
                                ERROR,
                                "conflicting not-null constraint names \"%s\" and \"%s\"",
                                (*notnull_constraint).conname,
                                (*constraint).conname
                            );
                        }

                        if (*notnull_constraint).is_no_inherit != (*constraint).is_no_inherit {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_SYNTAX_ERROR),
                                errmsg!(
                                    "conflicting NO INHERIT declarations for not-null constraints on column \"%s\"",
                                    (*column).colname
                                )
                            );
                        }

                        if (*notnull_constraint).conname.is_null()
                            && !(*constraint).conname.is_null()
                        {
                            (*notnull_constraint).conname = (*constraint).conname;
                        }
                    }
                }

                CONSTR_DEFAULT => {
                    if saw_default {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_SYNTAX_ERROR),
                            errmsg!(
                                "multiple default values specified for column \"%s\" of table \"%s\"",
                                (*column).colname,
                                (*(*cxt).relation).relname
                            ),
                            parser_errposition((*cxt).pstate, (*constraint).location)
                        );
                    }
                    (*column).raw_default = (*constraint).raw_expr;
                    Assert!((*constraint).cooked_expr.is_null());
                    saw_default = true;
                }

                CONSTR_IDENTITY => {
                    let ctype: Type;
                    let typeOid: Oid;

                    if (*cxt).ofType {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                            errmsg!("identity columns are not supported on typed tables")
                        );
                    }
                    if !(*cxt).partbound.is_null() {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                            errmsg!("identity columns are not supported on partitions")
                        );
                    }

                    ctype = typenameType((*cxt).pstate, (*column).typeName, null_mut());
                    typeOid = (*(GETSTRUCT(ctype) as Form_pg_type)).oid;
                    ReleaseSysCache(ctype);

                    if saw_identity {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_SYNTAX_ERROR),
                            errmsg!(
                                "multiple identity specifications for column \"%s\" of table \"%s\"",
                                (*column).colname,
                                (*(*cxt).relation).relname
                            ),
                            parser_errposition((*cxt).pstate, (*constraint).location)
                        );
                    }

                    generateSerialExtraStmts(
                        cxt,
                        column,
                        typeOid,
                        (*constraint).options,
                        true,
                        false,
                        null_mut(),
                        null_mut(),
                    );

                    (*column).identity = (*constraint).generated_when;
                    saw_identity = true;

                    /*
                     * Identity columns are always NOT NULL, but we may have a
                     * constraint already.
                     */
                    if !saw_nullable {
                        need_notnull = true;
                    } else if !(*column).is_not_null {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_SYNTAX_ERROR),
                            errmsg!(
                                "conflicting NULL/NOT NULL declarations for column \"%s\" of table \"%s\"",
                                (*column).colname,
                                (*(*cxt).relation).relname
                            ),
                            parser_errposition((*cxt).pstate, (*constraint).location)
                        );
                    }
                }

                CONSTR_GENERATED => {
                    if (*cxt).ofType {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                            errmsg!("generated columns are not supported on typed tables")
                        );
                    }
                    if saw_generated {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_SYNTAX_ERROR),
                            errmsg!(
                                "multiple generation clauses specified for column \"%s\" of table \"%s\"",
                                (*column).colname,
                                (*(*cxt).relation).relname
                            ),
                            parser_errposition((*cxt).pstate, (*constraint).location)
                        );
                    }
                    (*column).generated = (*constraint).generated_kind;
                    (*column).raw_default = (*constraint).raw_expr;
                    Assert!((*constraint).cooked_expr.is_null());
                    saw_generated = true;
                }

                CONSTR_CHECK => {
                    (*cxt).ckconstraints = lappend((*cxt).ckconstraints, constraint as *mut c_void);
                }

                /* CONSTR_PRIMARY falls through to CONSTR_UNIQUE in the C */
                CONSTR_PRIMARY | CONSTR_UNIQUE => {
                    if (*constraint).contype == CONSTR_PRIMARY {
                        if saw_nullable && !(*column).is_not_null {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_SYNTAX_ERROR),
                                errmsg!(
                                    "conflicting NULL/NOT NULL declarations for column \"%s\" of table \"%s\"",
                                    (*column).colname,
                                    (*(*cxt).relation).relname
                                ),
                                parser_errposition((*cxt).pstate, (*constraint).location)
                            );
                        }
                        need_notnull = true;

                        if (*cxt).isforeign {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                                errmsg!(
                                    "primary key constraints are not supported on foreign tables"
                                ),
                                parser_errposition((*cxt).pstate, (*constraint).location)
                            );
                        }
                    }

                    if (*cxt).isforeign {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                            errmsg!("unique constraints are not supported on foreign tables"),
                            parser_errposition((*cxt).pstate, (*constraint).location)
                        );
                    }
                    if (*constraint).keys == NIL {
                        (*constraint).keys = list_make1(makeString((*column).colname));
                    }
                    (*cxt).ixconstraints = lappend((*cxt).ixconstraints, constraint as *mut c_void);
                }

                CONSTR_EXCLUSION => {
                    /* grammar does not allow EXCLUDE as a column constraint */
                    elog!(ERROR, "column exclusion constraints are not supported");
                }

                CONSTR_FOREIGN => {
                    if (*cxt).isforeign {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                            errmsg!("foreign key constraints are not supported on foreign tables"),
                            parser_errposition((*cxt).pstate, (*constraint).location)
                        );
                    }

                    /*
                     * Fill in the current attribute's name and throw it into the
                     * list of FK constraints to be processed later.
                     */
                    (*constraint).fk_attrs = list_make1(makeString((*column).colname));
                    (*cxt).fkconstraints = lappend((*cxt).fkconstraints, constraint as *mut c_void);
                }

                CONSTR_ATTR_DEFERRABLE
                | CONSTR_ATTR_NOT_DEFERRABLE
                | CONSTR_ATTR_DEFERRED
                | CONSTR_ATTR_IMMEDIATE
                | CONSTR_ATTR_ENFORCED
                | CONSTR_ATTR_NOT_ENFORCED => { /* transformConstraintAttrs took care of these */ }

                _ => {
                    elog!(
                        ERROR,
                        "unrecognized constraint type: %d",
                        (*constraint).contype as c_int
                    );
                }
            }

            if saw_default && saw_identity {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!(
                        "both default and identity specified for column \"%s\" of table \"%s\"",
                        (*column).colname,
                        (*(*cxt).relation).relname
                    ),
                    parser_errposition((*cxt).pstate, (*constraint).location)
                );
            }

            if saw_default && saw_generated {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!(
                        "both default and generation expression specified for column \"%s\" of table \"%s\"",
                        (*column).colname,
                        (*(*cxt).relation).relname
                    ),
                    parser_errposition((*cxt).pstate, (*constraint).location)
                );
            }

            if saw_identity && saw_generated {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!(
                        "both identity and generation expression specified for column \"%s\" of table \"%s\"",
                        (*column).colname,
                        (*(*cxt).relation).relname
                    ),
                    parser_errposition((*cxt).pstate, (*constraint).location)
                );
            }
        }
    );

    /*
     * If we need a not-null constraint for PRIMARY KEY, SERIAL or IDENTITY,
     * and one was not explicitly specified, add one now.
     */
    if need_notnull && !(saw_nullable && (*column).is_not_null) {
        (*column).is_not_null = true;
        notnull_constraint = makeNotNullConstraint(makeString((*column).colname));
        (*cxt).nnconstraints = lappend((*cxt).nnconstraints, notnull_constraint as *mut c_void);
    }

    /*
     * If needed, generate ALTER FOREIGN TABLE ALTER COLUMN statement to add
     * per-column foreign data wrapper options to this column after creation.
     */
    if (*column).fdwoptions != NIL {
        let stmt: *mut AlterTableStmt;
        let cmd: *mut AlterTableCmd;

        cmd = makeNode::<AlterTableCmd>(T_AlterTableCmd);
        (*cmd).subtype = AT_AlterColumnGenericOptions;
        (*cmd).name = (*column).colname;
        (*cmd).def = (*column).fdwoptions as *mut Node;
        (*cmd).behavior = DROP_RESTRICT;
        (*cmd).missing_ok = false;

        stmt = makeNode::<AlterTableStmt>(T_AlterTableStmt);
        (*stmt).relation = (*cxt).relation;
        (*stmt).cmds = NIL;
        (*stmt).objtype = OBJECT_FOREIGN_TABLE;
        (*stmt).cmds = lappend((*stmt).cmds, cmd as *mut c_void);

        (*cxt).alist = lappend((*cxt).alist, stmt as *mut c_void);
    }
}

/*
 * transformTableConstraint
 *		transform a Constraint node within CREATE TABLE or ALTER TABLE
 */
unsafe fn transformTableConstraint(cxt: *mut CreateStmtContext, constraint: *mut Constraint) {
    pg_func!(transformTableConstraint);
    match (*constraint).contype {
        CONSTR_PRIMARY => {
            if (*cxt).isforeign {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("primary key constraints are not supported on foreign tables"),
                    parser_errposition((*cxt).pstate, (*constraint).location)
                );
            }
            (*cxt).ixconstraints = lappend((*cxt).ixconstraints, constraint as *mut c_void);
        }

        CONSTR_UNIQUE => {
            if (*cxt).isforeign {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("unique constraints are not supported on foreign tables"),
                    parser_errposition((*cxt).pstate, (*constraint).location)
                );
            }
            (*cxt).ixconstraints = lappend((*cxt).ixconstraints, constraint as *mut c_void);
        }

        CONSTR_EXCLUSION => {
            if (*cxt).isforeign {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("exclusion constraints are not supported on foreign tables"),
                    parser_errposition((*cxt).pstate, (*constraint).location)
                );
            }
            (*cxt).ixconstraints = lappend((*cxt).ixconstraints, constraint as *mut c_void);
        }

        CONSTR_CHECK => {
            (*cxt).ckconstraints = lappend((*cxt).ckconstraints, constraint as *mut c_void);
        }

        CONSTR_NOTNULL => {
            if (*cxt).ispartitioned && (*constraint).is_no_inherit {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("not-null constraints on partitioned tables cannot be NO INHERIT")
                );
            }

            (*cxt).nnconstraints = lappend((*cxt).nnconstraints, constraint as *mut c_void);
        }

        CONSTR_FOREIGN => {
            if (*cxt).isforeign {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("foreign key constraints are not supported on foreign tables"),
                    parser_errposition((*cxt).pstate, (*constraint).location)
                );
            }
            (*cxt).fkconstraints = lappend((*cxt).fkconstraints, constraint as *mut c_void);
        }

        CONSTR_NULL
        | CONSTR_DEFAULT
        | CONSTR_ATTR_DEFERRABLE
        | CONSTR_ATTR_NOT_DEFERRABLE
        | CONSTR_ATTR_DEFERRED
        | CONSTR_ATTR_IMMEDIATE
        | CONSTR_ATTR_ENFORCED
        | CONSTR_ATTR_NOT_ENFORCED => {
            elog!(
                ERROR,
                "invalid context for constraint type %d",
                (*constraint).contype as c_int
            );
        }

        _ => {
            elog!(
                ERROR,
                "unrecognized constraint type: %d",
                (*constraint).contype as c_int
            );
        }
    }
}

/*
 * transformTableLikeClause
 *
 * Change the LIKE <srctable> portion of a CREATE TABLE statement into
 * column definitions that recreate the user defined column portions of
 * <srctable>.  Also, if there are any LIKE options that we can't fully
 * process at this point, add the TableLikeClause to cxt->likeclauses, which
 * will cause utility.c to call expandTableLikeClause() after the new
 * table has been created.
 *
 * Some options are ignored.  For example, as foreign tables have no storage,
 * these INCLUDING options have no effect: STORAGE, COMPRESSION, IDENTITY
 * and INDEXES.  Similarly, INCLUDING INDEXES is ignored from a view.
 */
unsafe fn transformTableLikeClause(
    cxt: *mut CreateStmtContext,
    table_like_clause: *mut TableLikeClause,
) {
    pg_func!(transformTableLikeClause);
    let mut parent_attno: AttrNumber;
    let relation: Relation;
    let tupleDesc: TupleDesc;
    let aclresult: AclResult;
    let mut comment: *mut c_char;
    let mut pcbstate: MaybeUninit<ParseCallbackState> = MaybeUninit::uninit();

    setup_parser_errposition_callback(
        pcbstate.as_mut_ptr(),
        (*cxt).pstate,
        (*(*table_like_clause).relation).location,
    );

    /* Open the relation referenced by the LIKE clause */
    relation = relation_openrv((*table_like_clause).relation, AccessShareLock);

    if (*(*relation).rd_rel).relkind != RELKIND_RELATION as c_char
        && (*(*relation).rd_rel).relkind != RELKIND_VIEW as c_char
        && (*(*relation).rd_rel).relkind != RELKIND_MATVIEW as c_char
        && (*(*relation).rd_rel).relkind != RELKIND_COMPOSITE_TYPE as c_char
        && (*(*relation).rd_rel).relkind != RELKIND_FOREIGN_TABLE as c_char
        && (*(*relation).rd_rel).relkind != RELKIND_PARTITIONED_TABLE as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "relation \"%s\" is invalid in LIKE clause",
                RelationGetRelationName(relation)
            ),
            errdetail_relkind_not_supported((*(*relation).rd_rel).relkind)
        );
    }

    cancel_parser_errposition_callback(pcbstate.as_mut_ptr());

    /*
     * Check for privileges
     */
    if (*(*relation).rd_rel).relkind == RELKIND_COMPOSITE_TYPE as c_char {
        aclresult = object_aclcheck(
            TypeRelationId as Oid,
            (*(*relation).rd_rel).reltype,
            GetUserId(),
            ACL_USAGE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error(aclresult, OBJECT_TYPE, RelationGetRelationName(relation));
        }
    } else {
        aclresult = pg_class_aclcheck(
            RelationGetRelid(relation),
            GetUserId(),
            ACL_SELECT as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error(
                aclresult,
                get_relkind_objtype((*(*relation).rd_rel).relkind),
                RelationGetRelationName(relation),
            );
        }
    }

    tupleDesc = RelationGetDescr(relation);

    /*
     * Insert the copied attributes into the cxt for the new table definition.
     * We must do this now so that they appear in the table in the relative
     * position where the LIKE clause is, as required by SQL99.
     */
    parent_attno = 1;
    while parent_attno as c_int <= (*tupleDesc).natts {
        let attribute: Form_pg_attribute = TupleDescAttr(tupleDesc, parent_attno as c_int - 1);
        let def: *mut ColumnDef;

        /*
         * Ignore dropped columns in the parent.
         */
        if (*attribute).attisdropped {
            parent_attno += 1;
            continue;
        }

        /*
         * Create a new column definition
         */
        def = makeColumnDef(
            NameStr(&raw const (*attribute).attname),
            (*attribute).atttypid,
            (*attribute).atttypmod,
            (*attribute).attcollation,
        );

        /*
         * Add to column list
         */
        (*cxt).columns = lappend((*cxt).columns, def as *mut c_void);

        /*
         * Although we don't transfer the column's default/generation
         * expression now, we need to mark it GENERATED if appropriate.
         */
        if (*attribute).atthasdef
            && (*attribute).attgenerated != 0
            && ((*table_like_clause).options & CREATE_TABLE_LIKE_GENERATED) != 0
        {
            (*def).generated = (*attribute).attgenerated;
        }

        /*
         * Copy identity if requested
         */
        if (*attribute).attidentity != 0
            && ((*table_like_clause).options & CREATE_TABLE_LIKE_IDENTITY) != 0
            && !(*cxt).isforeign
        {
            let seq_relid: Oid;
            let seq_options: *mut List;

            /*
             * find sequence owned by old column; extract sequence parameters;
             * build new create sequence command
             */
            seq_relid = getIdentitySequence(relation, (*attribute).attnum, false);
            seq_options = sequence_options(seq_relid);
            generateSerialExtraStmts(
                cxt,
                def,
                InvalidOid,
                seq_options,
                true,
                false,
                null_mut(),
                null_mut(),
            );
            (*def).identity = (*attribute).attidentity;
        }

        /* Likewise, copy storage if requested */
        if ((*table_like_clause).options & CREATE_TABLE_LIKE_STORAGE) != 0 && !(*cxt).isforeign {
            (*def).storage = (*attribute).attstorage;
        } else {
            (*def).storage = 0;
        }

        /* Likewise, copy compression if requested */
        if ((*table_like_clause).options & CREATE_TABLE_LIKE_COMPRESSION) != 0
            && CompressionMethodIsValid((*attribute).attcompression)
            && !(*cxt).isforeign
        {
            (*def).compression = pstrdup(GetCompressionMethodName((*attribute).attcompression));
        } else {
            (*def).compression = null_mut();
        }

        /* Likewise, copy comment if requested */
        if ((*table_like_clause).options & CREATE_TABLE_LIKE_COMMENTS) != 0 && {
            comment = GetComment(
                (*attribute).attrelid,
                RelationRelationId as Oid,
                (*attribute).attnum as int32,
            );
            !comment.is_null()
        } {
            let stmt: *mut CommentStmt = makeNode::<CommentStmt>(T_CommentStmt);

            (*stmt).objtype = OBJECT_COLUMN;
            (*stmt).object = list_make3(
                makeString((*(*cxt).relation).schemaname),
                makeString((*(*cxt).relation).relname),
                makeString((*def).colname),
            ) as *mut Node;
            (*stmt).comment = comment;

            (*cxt).alist = lappend((*cxt).alist, stmt as *mut c_void);
        }
        parent_attno += 1;
    }

    /*
     * Reproduce not-null constraints, if any, by copying them.  We do this
     * regardless of options given.
     */
    if !(*tupleDesc).constr.is_null() && (*(*tupleDesc).constr).has_not_null {
        let lst: *mut List;

        lst = RelationGetNotNullConstraints(RelationGetRelid(relation), false, true);
        (*cxt).nnconstraints = list_concat((*cxt).nnconstraints, lst);

        /* Copy comments on not-null constraints */
        if ((*table_like_clause).options & CREATE_TABLE_LIKE_COMMENTS) != 0 {
            foreach_node!(Constraint, T_Constraint, nnconstr, nnconstr__state, lst, {
                /* the C assigns comment inside the if condition */
                comment = GetComment(
                    get_relation_constraint_oid(
                        RelationGetRelid(relation),
                        (*nnconstr).conname,
                        false,
                    ),
                    ConstraintRelationId as Oid,
                    0,
                );
                if !comment.is_null() {
                    let stmt: *mut CommentStmt = makeNode::<CommentStmt>(T_CommentStmt);

                    (*stmt).objtype = OBJECT_TABCONSTRAINT;
                    (*stmt).object = list_make3(
                        makeString((*(*cxt).relation).schemaname),
                        makeString((*(*cxt).relation).relname),
                        makeString((*nnconstr).conname),
                    ) as *mut Node;
                    (*stmt).comment = comment;
                    (*cxt).alist = lappend((*cxt).alist, stmt as *mut c_void);
                }
            });
        }
    }

    /*
     * We cannot yet deal with defaults, CHECK constraints, indexes, or
     * statistics, since we don't yet know what column numbers the copied
     * columns will have in the finished table.  If any of those options are
     * specified, add the LIKE clause to cxt->likeclauses so that
     * expandTableLikeClause will be called after we do know that.
     *
     * In order for this to work, we remember the relation OID so that
     * expandTableLikeClause is certain to open the same table.
     */
    if ((*table_like_clause).options
        & (CREATE_TABLE_LIKE_DEFAULTS
            | CREATE_TABLE_LIKE_GENERATED
            | CREATE_TABLE_LIKE_CONSTRAINTS
            | CREATE_TABLE_LIKE_INDEXES
            | CREATE_TABLE_LIKE_STATISTICS))
        != 0
    {
        (*table_like_clause).relationOid = RelationGetRelid(relation);
        (*cxt).likeclauses = lappend((*cxt).likeclauses, table_like_clause as *mut c_void);
    }

    /*
     * Close the parent rel, but keep our AccessShareLock on it until xact
     * commit.  That will prevent someone else from deleting or ALTERing the
     * parent before we can run expandTableLikeClause.
     */
    table_close(relation, NoLock);
}

/*
 * expandTableLikeClause
 *
 * Process LIKE options that require knowing the final column numbers
 * assigned to the new table's columns.  This executes after we have
 * run DefineRelation for the new table.  It returns a list of utility
 * commands that should be run to generate indexes etc.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn expandTableLikeClause(
    heapRel: *mut RangeVar,
    table_like_clause: *mut TableLikeClause,
) -> *mut List {
    pg_func!(expandTableLikeClause);
    let mut result: *mut List = NIL;
    let mut atsubcmds: *mut List = NIL;
    let mut parent_attno: AttrNumber;
    let relation: Relation;
    let childrel: Relation;
    let tupleDesc: TupleDesc;
    let constr: *mut TupleConstr;
    let attmap: *mut AttrMap;
    let mut comment: *mut c_char;

    /*
     * Open the relation referenced by the LIKE clause.  We should still have
     * the table lock obtained by transformTableLikeClause (and this'll throw
     * an assertion failure if not).  Hence, no need to recheck privileges
     * etc.  We must open the rel by OID not name, to be sure we get the same
     * table.
     */
    if !OidIsValid((*table_like_clause).relationOid) {
        elog!(
            ERROR,
            "expandTableLikeClause called on untransformed LIKE clause"
        );
    }

    relation = relation_open((*table_like_clause).relationOid, NoLock);

    tupleDesc = RelationGetDescr(relation);
    constr = (*tupleDesc).constr;

    /*
     * Open the newly-created child relation; we have lock on that too.
     */
    childrel = relation_openrv(heapRel, NoLock);

    /*
     * Construct a map from the LIKE relation's attnos to the child rel's.
     * This re-checks type match etc, although it shouldn't be possible to
     * have a failure since both tables are locked.
     */
    attmap = build_attrmap_by_name(RelationGetDescr(childrel), tupleDesc, false);

    /*
     * Process defaults, if required.
     */
    if ((*table_like_clause).options & (CREATE_TABLE_LIKE_DEFAULTS | CREATE_TABLE_LIKE_GENERATED))
        != 0
        && !constr.is_null()
    {
        parent_attno = 1;
        while parent_attno as c_int <= (*tupleDesc).natts {
            let attribute: Form_pg_attribute = TupleDescAttr(tupleDesc, parent_attno as c_int - 1);

            /*
             * Ignore dropped columns in the parent.
             */
            if (*attribute).attisdropped {
                parent_attno += 1;
                continue;
            }

            /*
             * Copy default, if present and it should be copied.  We have
             * separate options for plain default expressions and GENERATED
             * defaults.
             */
            if (*attribute).atthasdef
                && (if (*attribute).attgenerated != 0 {
                    (*table_like_clause).options & CREATE_TABLE_LIKE_GENERATED
                } else {
                    (*table_like_clause).options & CREATE_TABLE_LIKE_DEFAULTS
                }) != 0
            {
                let this_default: *mut Node;
                let atsubcmd: *mut AlterTableCmd;
                let mut found_whole_row: bool = false;

                this_default = TupleDescGetDefault(tupleDesc, parent_attno);
                if this_default.is_null() {
                    elog!(
                        ERROR,
                        "default expression not found for attribute %d of relation \"%s\"",
                        parent_attno as c_int,
                        RelationGetRelationName(relation)
                    );
                }

                atsubcmd = makeNode::<AlterTableCmd>(T_AlterTableCmd);
                (*atsubcmd).subtype = AT_CookedColumnDefault;
                (*atsubcmd).num = *(*attmap)
                    .attnums
                    .offset((parent_attno as c_int - 1) as isize);
                (*atsubcmd).def = map_variable_attnos(
                    this_default,
                    1,
                    0,
                    attmap,
                    InvalidOid,
                    &raw mut found_whole_row,
                );

                /*
                 * Prevent this for the same reason as for constraints below.
                 * Note that defaults cannot contain any vars, so it's OK that
                 * the error message refers to generated columns.
                 */
                if found_whole_row {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!("cannot convert whole-row table reference"),
                        errdetail!(
                            "Generation expression for column \"%s\" contains a whole-row reference to table \"%s\".",
                            NameStr(&raw const (*attribute).attname),
                            RelationGetRelationName(relation)
                        )
                    );
                }

                atsubcmds = lappend(atsubcmds, atsubcmd as *mut c_void);
            }
            parent_attno += 1;
        }
    }

    /*
     * Copy CHECK constraints if requested, being careful to adjust attribute
     * numbers so they match the child.
     */
    if ((*table_like_clause).options & CREATE_TABLE_LIKE_CONSTRAINTS) != 0 && !constr.is_null() {
        let mut ccnum: c_int;

        ccnum = 0;
        while ccnum < (*constr).num_check as c_int {
            let ccname: *mut c_char = (*(*constr).check.offset(ccnum as isize)).ccname;
            let ccbin: *mut c_char = (*(*constr).check.offset(ccnum as isize)).ccbin;
            let ccenforced: bool = (*(*constr).check.offset(ccnum as isize)).ccenforced;
            let ccnoinherit: bool = (*(*constr).check.offset(ccnum as isize)).ccnoinherit;
            let ccbin_node: *mut Node;
            let mut found_whole_row: bool = false;
            let n: *mut Constraint;
            let atsubcmd: *mut AlterTableCmd;

            ccbin_node = map_variable_attnos(
                stringToNode(ccbin) as *mut Node,
                1,
                0,
                attmap,
                InvalidOid,
                &raw mut found_whole_row,
            );

            /*
             * We reject whole-row variables because the whole point of LIKE
             * is that the new table's rowtype might later diverge from the
             * parent's.  So, while translation might be possible right now,
             * it wouldn't be possible to guarantee it would work in future.
             */
            if found_whole_row {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("cannot convert whole-row table reference"),
                    errdetail!(
                        "Constraint \"%s\" contains a whole-row reference to table \"%s\".",
                        ccname,
                        RelationGetRelationName(relation)
                    )
                );
            }

            /*
             * Copying a CHECK constraint adds new references.  Since the
             * constraint arrives pre-cooked, it bypasses the checks in
             * AddRelationNewConstraints(), so we must check for USAGE on
             * types here.
             */
            CheckUsageOnTypesInSingleRelExpr(
                stringToNode(ccbin) as *mut Node,
                RelationGetRelid(relation),
                GetUserId(),
            );

            n = makeNode::<Constraint>(T_Constraint);
            (*n).contype = CONSTR_CHECK;
            (*n).conname = pstrdup(ccname);
            (*n).location = -1;
            (*n).is_enforced = ccenforced;
            (*n).initially_valid = ccenforced; /* sic */
            (*n).is_no_inherit = ccnoinherit;
            (*n).raw_expr = null_mut();
            (*n).cooked_expr = nodeToString(ccbin_node as *const c_void);

            /* We can skip validation, since the new table should be empty. */
            (*n).skip_validation = true;

            atsubcmd = makeNode::<AlterTableCmd>(T_AlterTableCmd);
            (*atsubcmd).subtype = AT_AddConstraint;
            (*atsubcmd).def = n as *mut Node;
            atsubcmds = lappend(atsubcmds, atsubcmd as *mut c_void);

            /* Copy comment on constraint */
            if ((*table_like_clause).options & CREATE_TABLE_LIKE_COMMENTS) != 0 && {
                comment = GetComment(
                    get_relation_constraint_oid(RelationGetRelid(relation), (*n).conname, false),
                    ConstraintRelationId as Oid,
                    0,
                );
                !comment.is_null()
            } {
                let stmt: *mut CommentStmt = makeNode::<CommentStmt>(T_CommentStmt);

                (*stmt).objtype = OBJECT_TABCONSTRAINT;
                (*stmt).object = list_make3(
                    makeString((*heapRel).schemaname),
                    makeString((*heapRel).relname),
                    makeString((*n).conname),
                ) as *mut Node;
                (*stmt).comment = comment;

                result = lappend(result, stmt as *mut c_void);
            }
            ccnum += 1;
        }
    }

    /*
     * If we generated any ALTER TABLE actions above, wrap them into a single
     * ALTER TABLE command.  Stick it at the front of the result, so it runs
     * before any CommentStmts we made above.
     */
    if !atsubcmds.is_null() {
        let atcmd: *mut AlterTableStmt = makeNode::<AlterTableStmt>(T_AlterTableStmt);

        (*atcmd).relation = copyObject(heapRel);
        (*atcmd).cmds = atsubcmds;
        (*atcmd).objtype = OBJECT_TABLE;
        (*atcmd).missing_ok = false;
        result = lcons(atcmd as *mut c_void, result);
    }

    /*
     * Process indexes if required.
     */
    if ((*table_like_clause).options & CREATE_TABLE_LIKE_INDEXES) != 0
        && (*(*relation).rd_rel).relhasindex
        && (*(*childrel).rd_rel).relkind != RELKIND_FOREIGN_TABLE as c_char
    {
        let parent_indexes: *mut List;
        let mut l: *mut ListCell;

        parent_indexes = RelationGetIndexList(relation);

        foreach!(l, parent_indexes, {
            let parent_index_oid: Oid = lfirst_oid(l);
            let parent_index: Relation;
            let index_stmt: *mut IndexStmt;

            parent_index = index_open(parent_index_oid, AccessShareLock);

            /* Build CREATE INDEX statement to recreate the parent_index */
            index_stmt = generateClonedIndexStmt(heapRel, parent_index, attmap, null_mut());

            /* Copy comment on index, if requested */
            if ((*table_like_clause).options & CREATE_TABLE_LIKE_COMMENTS) != 0 {
                comment = GetComment(parent_index_oid, RelationRelationId as Oid, 0);

                /*
                 * We make use of IndexStmt's idxcomment option, so as not to
                 * need to know now what name the index will have.
                 */
                (*index_stmt).idxcomment = comment;
            }

            result = lappend(result, index_stmt as *mut c_void);

            index_close(parent_index, AccessShareLock);
        });
    }

    /*
     * Process extended statistics if required.
     */
    if ((*table_like_clause).options & CREATE_TABLE_LIKE_STATISTICS) != 0 {
        let parent_extstats: *mut List;
        let mut l: *mut ListCell;

        parent_extstats = RelationGetStatExtList(relation);

        foreach!(l, parent_extstats, {
            let parent_stat_oid: Oid = lfirst_oid(l);
            let stats_stmt: *mut CreateStatsStmt;

            stats_stmt = generateClonedExtStatsStmt(
                heapRel,
                RelationGetRelid(childrel),
                parent_stat_oid,
                attmap,
            );

            /* Copy comment on statistics object, if requested */
            if ((*table_like_clause).options & CREATE_TABLE_LIKE_COMMENTS) != 0 {
                comment = GetComment(parent_stat_oid, StatisticExtRelationId as Oid, 0);

                /*
                 * We make use of CreateStatsStmt's stxcomment option, so as
                 * not to need to know now what name the statistics will have.
                 */
                (*stats_stmt).stxcomment = comment;
            }

            result = lappend(result, stats_stmt as *mut c_void);
        });

        list_free(parent_extstats);
    }

    /* Done with child rel */
    table_close(childrel, NoLock);

    /*
     * Close the parent rel, but keep our AccessShareLock on it until xact
     * commit.  That will prevent someone else from deleting or ALTERing the
     * parent before the child is committed.
     */
    table_close(relation, NoLock);

    result
}

unsafe fn transformOfType(cxt: *mut CreateStmtContext, ofTypename: *mut TypeName) {
    let tuple: HeapTuple;
    let tupdesc: TupleDesc;
    let mut i: c_int;
    let ofTypeId: Oid;

    Assert!(!ofTypename.is_null());

    tuple = typenameType((*cxt).pstate, ofTypename, null_mut());
    check_of_type(tuple);
    ofTypeId = (*(GETSTRUCT(tuple) as Form_pg_type)).oid;
    (*ofTypename).typeOid = ofTypeId; /* cached for later */

    tupdesc = lookup_rowtype_tupdesc(ofTypeId, -1);
    i = 0;
    while i < (*tupdesc).natts {
        let attr: Form_pg_attribute = TupleDescAttr(tupdesc, i);
        let n: *mut ColumnDef;

        if (*attr).attisdropped {
            i += 1;
            continue;
        }

        n = makeColumnDef(
            NameStr(&raw const (*attr).attname),
            (*attr).atttypid,
            (*attr).atttypmod,
            (*attr).attcollation,
        );
        (*n).is_from_type = true;

        (*cxt).columns = lappend((*cxt).columns, n as *mut c_void);
        i += 1;
    }
    ReleaseTupleDesc(tupdesc);

    ReleaseSysCache(tuple);
}

/*
 * Generate an IndexStmt node using information from an already existing index
 * "source_idx".
 *
 * heapRel is stored into the IndexStmt's relation field, but we don't use it
 * otherwise; some callers pass NULL, if they don't need it to be valid.
 * (The target relation might not exist yet, so we mustn't try to access it.)
 *
 * Attribute numbers in expression Vars are adjusted according to attmap.
 *
 * If constraintOid isn't NULL, we store the OID of any constraint associated
 * with the index there.
 *
 * Unlike transformIndexConstraint, we don't make any effort to force primary
 * key columns to be not-null.  The larger cloning process this is part of
 * should have cloned their not-null status separately (and DefineIndex will
 * complain if that fails to happen).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn generateClonedIndexStmt(
    heapRel: *mut RangeVar,
    source_idx: Relation,
    attmap: *const AttrMap,
    constraintOid: *mut Oid,
) -> *mut IndexStmt {
    pg_func!(generateClonedIndexStmt);
    let source_relid: Oid = RelationGetRelid(source_idx);
    let ht_idxrel: HeapTuple;
    let ht_idx: HeapTuple;
    let ht_am: HeapTuple;
    let idxrelrec: Form_pg_class;
    let idxrec: Form_pg_index;
    let amrec: Form_pg_am;
    let indcollation: *mut oidvector;
    let indclass: *mut oidvector;
    let index: *mut IndexStmt;
    let indexprs: *mut List;
    let mut indexpr_item: *mut ListCell;
    let indrelid: Oid;
    let mut keyno: c_int;
    let mut keycoltype: Oid;
    let mut datum: Datum;
    let mut isnull: bool = false;

    if !constraintOid.is_null() {
        *constraintOid = InvalidOid;
    }

    /*
     * Fetch pg_class tuple of source index.  We can't use the copy in the
     * relcache entry because it doesn't include optional fields.
     */
    ht_idxrel = SearchSysCache1(RELOID, ObjectIdGetDatum(source_relid));
    if !HeapTupleIsValid(ht_idxrel) {
        elog!(ERROR, "cache lookup failed for relation %u", source_relid);
    }
    idxrelrec = GETSTRUCT(ht_idxrel) as Form_pg_class;

    /* Fetch pg_index tuple for source index from relcache entry */
    ht_idx = (*source_idx).rd_indextuple;
    idxrec = GETSTRUCT(ht_idx) as Form_pg_index;
    indrelid = (*idxrec).indrelid;

    /* Fetch the pg_am tuple of the index' access method */
    ht_am = SearchSysCache1(AMOID, ObjectIdGetDatum((*idxrelrec).relam));
    if !HeapTupleIsValid(ht_am) {
        elog!(
            ERROR,
            "cache lookup failed for access method %u",
            (*idxrelrec).relam
        );
    }
    amrec = GETSTRUCT(ht_am) as Form_pg_am;

    /* Extract indcollation from the pg_index tuple */
    datum = SysCacheGetAttrNotNull(INDEXRELID, ht_idx, Anum_pg_index_indcollation as AttrNumber);
    indcollation = DatumGetPointer(datum) as *mut oidvector;

    /* Extract indclass from the pg_index tuple */
    datum = SysCacheGetAttrNotNull(INDEXRELID, ht_idx, Anum_pg_index_indclass as AttrNumber);
    indclass = DatumGetPointer(datum) as *mut oidvector;

    /* Begin building the IndexStmt */
    index = makeNode::<IndexStmt>(T_IndexStmt);
    (*index).relation = heapRel;
    (*index).accessMethod = pstrdup(NameStr(&raw const (*amrec).amname));
    if OidIsValid((*idxrelrec).reltablespace) {
        (*index).tableSpace = get_tablespace_name((*idxrelrec).reltablespace);
    } else {
        (*index).tableSpace = null_mut();
    }
    (*index).excludeOpNames = NIL;
    (*index).idxcomment = null_mut();
    (*index).indexOid = InvalidOid;
    (*index).oldNumber = InvalidRelFileNumber;
    (*index).oldCreateSubid = InvalidSubTransactionId;
    (*index).oldFirstRelfilelocatorSubid = InvalidSubTransactionId;
    (*index).unique = (*idxrec).indisunique;
    (*index).nulls_not_distinct = (*idxrec).indnullsnotdistinct;
    (*index).primary = (*idxrec).indisprimary;
    (*index).iswithoutoverlaps =
        ((*idxrec).indisprimary || (*idxrec).indisunique) && (*idxrec).indisexclusion;
    (*index).transformed = true; /* don't need transformIndexStmt */
    (*index).concurrent = false;
    (*index).if_not_exists = false;
    (*index).reset_default_tblspc = false;

    /*
     * We don't try to preserve the name of the source index; instead, just
     * let DefineIndex() choose a reasonable name.  (If we tried to preserve
     * the name, we'd get duplicate-relation-name failures unless the source
     * table was in a different schema.)
     */
    (*index).idxname = null_mut();

    /*
     * If the index is marked PRIMARY or has an exclusion condition, it's
     * certainly from a constraint; else, if it's not marked UNIQUE, it
     * certainly isn't.  If it is or might be from a constraint, we have to
     * fetch the pg_constraint record.
     */
    if (*index).primary || (*index).unique || (*idxrec).indisexclusion {
        let constraintId: Oid = get_index_constraint(source_relid);

        if OidIsValid(constraintId) {
            let ht_constr: HeapTuple;
            let conrec: Form_pg_constraint;

            if !constraintOid.is_null() {
                *constraintOid = constraintId;
            }

            ht_constr = SearchSysCache1(CONSTROID, ObjectIdGetDatum(constraintId));
            if !HeapTupleIsValid(ht_constr) {
                elog!(ERROR, "cache lookup failed for constraint %u", constraintId);
            }
            conrec = GETSTRUCT(ht_constr) as Form_pg_constraint;

            (*index).isconstraint = true;
            (*index).deferrable = (*conrec).condeferrable;
            (*index).initdeferred = (*conrec).condeferred;

            /* If it's an exclusion constraint, we need the operator names */
            if (*idxrec).indisexclusion {
                let mut elems: *mut Datum = null_mut();
                let mut nElems: c_int = 0;
                let mut i: c_int;

                Assert!(
                    (*conrec).contype == CONSTRAINT_EXCLUSION as c_char
                        || ((*index).iswithoutoverlaps
                            && ((*conrec).contype == CONSTRAINT_PRIMARY as c_char
                                || (*conrec).contype == CONSTRAINT_UNIQUE as c_char))
                );
                /* Extract operator OIDs from the pg_constraint tuple */
                datum = SysCacheGetAttrNotNull(
                    CONSTROID,
                    ht_constr,
                    Anum_pg_constraint_conexclop as AttrNumber,
                );
                deconstruct_array_builtin(
                    DatumGetArrayTypeP(datum),
                    OIDOID as Oid,
                    &raw mut elems,
                    null_mut(),
                    &raw mut nElems,
                );

                i = 0;
                while i < nElems {
                    let operid: Oid = DatumGetObjectId(*elems.offset(i as isize));
                    let opertup: HeapTuple;
                    let operform: Form_pg_operator;
                    let oprname: *mut c_char;
                    let nspname: *mut c_char;
                    let namelist: *mut List;

                    opertup = SearchSysCache1(OPEROID, ObjectIdGetDatum(operid));
                    if !HeapTupleIsValid(opertup) {
                        elog!(ERROR, "cache lookup failed for operator %u", operid);
                    }
                    operform = GETSTRUCT(opertup) as Form_pg_operator;
                    oprname = pstrdup(NameStr(&raw const (*operform).oprname));
                    /* For simplicity we always schema-qualify the op name */
                    nspname = get_namespace_name((*operform).oprnamespace);
                    namelist = list_make2(makeString(nspname), makeString(oprname));
                    (*index).excludeOpNames =
                        lappend((*index).excludeOpNames, namelist as *mut c_void);
                    ReleaseSysCache(opertup);
                    i += 1;
                }
            }

            ReleaseSysCache(ht_constr);
        } else {
            (*index).isconstraint = false;
        }
    } else {
        (*index).isconstraint = false;
    }

    /* Get the index expressions, if any */
    datum = SysCacheGetAttr(
        INDEXRELID,
        ht_idx,
        Anum_pg_index_indexprs as AttrNumber,
        &raw mut isnull,
    );
    if !isnull {
        let exprsString: *mut c_char;

        exprsString = TextDatumGetCString(datum);
        indexprs = stringToNode(exprsString) as *mut List;
    } else {
        indexprs = NIL;
    }

    /* Build the list of IndexElem */
    (*index).indexParams = NIL;
    (*index).indexIncludingParams = NIL;

    indexpr_item = list_head(indexprs);
    keyno = 0;
    while keyno < (*idxrec).indnkeyatts as c_int {
        let iparam: *mut IndexElem;
        let attnum: AttrNumber = *(&raw const (*idxrec).indkey.values)
            .cast::<int16>()
            .offset(keyno as isize);
        let attr: Form_pg_attribute = TupleDescAttr(RelationGetDescr(source_idx), keyno);
        let opt: int16 = *(*source_idx).rd_indoption.offset(keyno as isize);

        iparam = makeNode::<IndexElem>(T_IndexElem);

        if AttributeNumberIsValid(attnum) {
            /* Simple index column */
            let attname: *mut c_char;

            attname = get_attname(indrelid, attnum, false);
            keycoltype = get_atttype(indrelid, attnum);

            (*iparam).name = attname;
            (*iparam).expr = null_mut();
        } else {
            /* Expressional index */
            let mut indexkey: *mut Node;
            let mut found_whole_row: bool = false;

            if indexpr_item.is_null() {
                elog!(ERROR, "too few entries in indexprs list");
            }
            indexkey = *lfirst(indexpr_item) as *mut Node;
            indexpr_item = lnext(indexprs, indexpr_item);

            /* Adjust Vars to match new table's column numbering */
            indexkey =
                map_variable_attnos(indexkey, 1, 0, attmap, InvalidOid, &raw mut found_whole_row);

            /* As in expandTableLikeClause, reject whole-row variables */
            if found_whole_row {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("cannot convert whole-row table reference"),
                    errdetail!(
                        "Index \"%s\" contains a whole-row table reference.",
                        RelationGetRelationName(source_idx)
                    )
                );
            }

            (*iparam).name = null_mut();
            (*iparam).expr = indexkey;

            keycoltype = exprType(indexkey);
        }

        /* Copy the original index column name */
        (*iparam).indexcolname = pstrdup(NameStr(&raw const (*attr).attname));

        /* Add the collation name, if non-default */
        (*iparam).collation = get_collation(
            *(&raw const (*indcollation).values)
                .cast::<Oid>()
                .offset(keyno as isize),
            keycoltype,
        );

        /* Add the operator class name, if non-default */
        (*iparam).opclass = get_opclass(
            *(&raw const (*indclass).values)
                .cast::<Oid>()
                .offset(keyno as isize),
            keycoltype,
        );
        (*iparam).opclassopts =
            untransformRelOptions(get_attoptions(source_relid, (keyno + 1) as int16));

        (*iparam).ordering = SORTBY_DEFAULT;
        (*iparam).nulls_ordering = SORTBY_NULLS_DEFAULT;

        /* Adjust options if necessary */
        if (*(*source_idx).rd_indam).amcanorder {
            /*
             * If it supports sort ordering, copy DESC and NULLS opts. Don't
             * set non-default settings unnecessarily, though, so as to
             * improve the chance of recognizing equivalence to constraint
             * indexes.
             */
            if (opt as c_int & INDOPTION_DESC) != 0 {
                (*iparam).ordering = SORTBY_DESC;
                if (opt as c_int & INDOPTION_NULLS_FIRST) == 0 {
                    (*iparam).nulls_ordering = SORTBY_NULLS_LAST;
                }
            } else {
                if (opt as c_int & INDOPTION_NULLS_FIRST) != 0 {
                    (*iparam).nulls_ordering = SORTBY_NULLS_FIRST;
                }
            }
        }

        (*iparam).location = -1;

        (*index).indexParams = lappend((*index).indexParams, iparam as *mut c_void);
        keyno += 1;
    }

    /* Handle included columns separately */
    keyno = (*idxrec).indnkeyatts as c_int;
    while keyno < (*idxrec).indnatts as c_int {
        let iparam: *mut IndexElem;
        let attnum: AttrNumber = *(&raw const (*idxrec).indkey.values)
            .cast::<int16>()
            .offset(keyno as isize);
        let attr: Form_pg_attribute = TupleDescAttr(RelationGetDescr(source_idx), keyno);

        iparam = makeNode::<IndexElem>(T_IndexElem);

        if AttributeNumberIsValid(attnum) {
            /* Simple index column */
            let attname: *mut c_char;

            attname = get_attname(indrelid, attnum, false);

            (*iparam).name = attname;
            (*iparam).expr = null_mut();
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("expressions are not supported in included columns")
            );
        }

        /* Copy the original index column name */
        (*iparam).indexcolname = pstrdup(NameStr(&raw const (*attr).attname));

        (*iparam).location = -1;

        (*index).indexIncludingParams =
            lappend((*index).indexIncludingParams, iparam as *mut c_void);
        keyno += 1;
    }
    /* Copy reloptions if any */
    datum = SysCacheGetAttr(
        RELOID,
        ht_idxrel,
        Anum_pg_class_reloptions as AttrNumber,
        &raw mut isnull,
    );
    if !isnull {
        (*index).options = untransformRelOptions(datum);
    }

    /* If it's a partial index, decompile and append the predicate */
    datum = SysCacheGetAttr(
        INDEXRELID,
        ht_idx,
        Anum_pg_index_indpred as AttrNumber,
        &raw mut isnull,
    );
    if !isnull {
        let pred_str: *mut c_char;
        let mut pred_tree: *mut Node;
        let mut found_whole_row: bool = false;

        /* Convert text string to node tree */
        pred_str = TextDatumGetCString(datum);
        pred_tree = stringToNode(pred_str) as *mut Node;

        /* Adjust Vars to match new table's column numbering */
        pred_tree = map_variable_attnos(
            pred_tree,
            1,
            0,
            attmap,
            InvalidOid,
            &raw mut found_whole_row,
        );

        /* As in expandTableLikeClause, reject whole-row variables */
        if found_whole_row {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("cannot convert whole-row table reference"),
                errdetail!(
                    "Index \"%s\" contains a whole-row table reference.",
                    RelationGetRelationName(source_idx)
                )
            );
        }

        (*index).whereClause = pred_tree;
    }

    /* Clean up */
    ReleaseSysCache(ht_idxrel);
    ReleaseSysCache(ht_am);

    index
}

/*
 * Generate a CreateStatsStmt node using information from an already existing
 * extended statistic "source_statsid", for the rel identified by heapRel and
 * heapRelid.
 *
 * stxkeys in the source statistic holds attribute numbers from the parent
 * relation.  Those attnums, along with the attribute numbers referenced by
 * Vars inside the expression tree, are remapped to the new relation's
 * numbering according to attmap.
 */
unsafe fn generateClonedExtStatsStmt(
    heapRel: *mut RangeVar,
    heapRelid: Oid,
    source_statsid: Oid,
    attmap: *const AttrMap,
) -> *mut CreateStatsStmt {
    pg_func!(generateClonedExtStatsStmt);
    let ht_stats: HeapTuple;
    let statsrec: Form_pg_statistic_ext;
    let stats: *mut CreateStatsStmt;
    let mut stat_types: *mut List = NIL;
    let mut def_names: *mut List = NIL;
    let mut isnull: bool = false;
    let mut datum: Datum;
    let arr: *mut ArrayType;
    let enabled: *mut c_char;
    let mut i: c_int;

    Assert!(OidIsValid(heapRelid));
    Assert!(!heapRel.is_null());

    /*
     * Fetch pg_statistic_ext tuple of source statistics object.
     */
    ht_stats = SearchSysCache1(STATEXTOID, ObjectIdGetDatum(source_statsid));
    if !HeapTupleIsValid(ht_stats) {
        elog!(
            ERROR,
            "cache lookup failed for statistics object %u",
            source_statsid
        );
    }
    statsrec = GETSTRUCT(ht_stats) as Form_pg_statistic_ext;

    /* Determine which statistics types exist */
    datum = SysCacheGetAttrNotNull(
        STATEXTOID,
        ht_stats,
        Anum_pg_statistic_ext_stxkind as AttrNumber,
    );
    arr = DatumGetArrayTypeP(datum);
    if ARR_NDIM(arr) != 1 || ARR_HASNULL(arr) || ARR_ELEMTYPE(arr) != CHAROID as Oid {
        elog!(ERROR, "stxkind is not a 1-D char array");
    }
    enabled = ARR_DATA_PTR(arr);
    i = 0;
    while i < *ARR_DIMS(arr).offset(0) {
        if *enabled.offset(i as isize) == STATS_EXT_NDISTINCT as c_char {
            stat_types = lappend(
                stat_types,
                makeString(c"ndistinct".as_ptr() as *mut c_char) as *mut c_void,
            );
        } else if *enabled.offset(i as isize) == STATS_EXT_DEPENDENCIES as c_char {
            stat_types = lappend(
                stat_types,
                makeString(c"dependencies".as_ptr() as *mut c_char) as *mut c_void,
            );
        } else if *enabled.offset(i as isize) == STATS_EXT_MCV as c_char {
            stat_types = lappend(
                stat_types,
                makeString(c"mcv".as_ptr() as *mut c_char) as *mut c_void,
            );
        } else if *enabled.offset(i as isize) == STATS_EXT_EXPRESSIONS as c_char {
            /* expression stats are not exposed to users */
            i += 1;
            continue;
        } else {
            elog!(
                ERROR,
                "unrecognized statistics kind %c",
                *enabled.offset(i as isize) as c_int
            );
        }
        i += 1;
    }

    /* Determine which columns the statistics are on */
    i = 0;
    while i < (*statsrec).stxkeys.dim1 {
        let selem: *mut StatsElem = makeNode::<StatsElem>(T_StatsElem);
        let attnum: AttrNumber = *(&raw const (*statsrec).stxkeys.values)
            .cast::<int16>()
            .offset(i as isize);

        (*selem).name = get_attname(
            heapRelid,
            *(*attmap).attnums.offset((attnum as c_int - 1) as isize),
            false,
        );
        (*selem).expr = null_mut();

        def_names = lappend(def_names, selem as *mut c_void);
        i += 1;
    }

    /*
     * Now handle expressions, if there are any. The order (with respect to
     * regular attributes) does not really matter for extended stats, so we
     * simply append them after simple column references.
     *
     * XXX Some places during build/estimation treat expressions as if they
     * are before attributes, but for the CREATE command that's entirely
     * irrelevant.
     */
    datum = SysCacheGetAttr(
        STATEXTOID,
        ht_stats,
        Anum_pg_statistic_ext_stxexprs as AttrNumber,
        &raw mut isnull,
    );

    if !isnull {
        let mut lc: *mut ListCell;
        #[allow(unused_assignments)]
        let mut exprs: *mut List = NIL;
        let exprsString: *mut c_char;

        exprsString = TextDatumGetCString(datum);
        exprs = stringToNode(exprsString) as *mut List;

        foreach!(lc, exprs, {
            let mut expr: *mut Node = *lfirst(lc) as *mut Node;
            let selem: *mut StatsElem = makeNode::<StatsElem>(T_StatsElem);
            let mut found_whole_row: bool = false;

            /* Adjust Vars to match new table's column numbering */
            expr = map_variable_attnos(expr, 1, 0, attmap, InvalidOid, &raw mut found_whole_row);

            (*selem).name = null_mut();
            (*selem).expr = expr;

            def_names = lappend(def_names, selem as *mut c_void);
        });

        pfree(exprsString as *mut c_void);
    }

    /* finally, build the output node */
    stats = makeNode::<CreateStatsStmt>(T_CreateStatsStmt);
    (*stats).defnames = null_mut();
    (*stats).stat_types = stat_types;
    (*stats).exprs = def_names;
    (*stats).relations = list_make1(heapRel);
    (*stats).stxcomment = null_mut();
    (*stats).transformed = true; /* don't need transformStatsStmt again */
    (*stats).if_not_exists = false;

    /* Clean up */
    ReleaseSysCache(ht_stats);

    stats
}

/*
 * get_collation		- fetch qualified name of a collation
 *
 * If collation is InvalidOid or is the default for the given actual_datatype,
 * then the return value is NIL.
 */
unsafe fn get_collation(collation: Oid, actual_datatype: Oid) -> *mut List {
    pg_func!(get_collation);
    let result: *mut List;
    let ht_coll: HeapTuple;
    let coll_rec: Form_pg_collation;
    let nsp_name: *mut c_char;
    let coll_name: *mut c_char;

    if !OidIsValid(collation) {
        return NIL; /* easy case */
    }
    if collation == get_typcollation(actual_datatype) {
        return NIL; /* just let it default */
    }

    ht_coll = SearchSysCache1(COLLOID, ObjectIdGetDatum(collation));
    if !HeapTupleIsValid(ht_coll) {
        elog!(ERROR, "cache lookup failed for collation %u", collation);
    }
    coll_rec = GETSTRUCT(ht_coll) as Form_pg_collation;

    /* For simplicity, we always schema-qualify the name */
    nsp_name = get_namespace_name((*coll_rec).collnamespace);
    coll_name = pstrdup(NameStr(&raw const (*coll_rec).collname));
    result = list_make2(makeString(nsp_name), makeString(coll_name));

    ReleaseSysCache(ht_coll);
    result
}

/*
 * get_opclass			- fetch qualified name of an index operator class
 *
 * If the opclass is the default for the given actual_datatype, then
 * the return value is NIL.
 */
unsafe fn get_opclass(opclass: Oid, actual_datatype: Oid) -> *mut List {
    pg_func!(get_opclass);
    let mut result: *mut List = NIL;
    let ht_opc: HeapTuple;
    let opc_rec: Form_pg_opclass;

    ht_opc = SearchSysCache1(CLAOID, ObjectIdGetDatum(opclass));
    if !HeapTupleIsValid(ht_opc) {
        elog!(ERROR, "cache lookup failed for opclass %u", opclass);
    }
    opc_rec = GETSTRUCT(ht_opc) as Form_pg_opclass;

    if GetDefaultOpClass(actual_datatype, (*opc_rec).opcmethod) != opclass {
        /* For simplicity, we always schema-qualify the name */
        let nsp_name: *mut c_char = get_namespace_name((*opc_rec).opcnamespace);
        let opc_name: *mut c_char = pstrdup(NameStr(&raw const (*opc_rec).opcname));

        result = list_make2(makeString(nsp_name), makeString(opc_name));
    }

    ReleaseSysCache(ht_opc);
    result
}

/*
 * transformIndexConstraints
 *		Handle UNIQUE, PRIMARY KEY, EXCLUDE constraints, which create indexes.
 *		We also merge in any index definitions arising from
 *		LIKE ... INCLUDING INDEXES.
 */
unsafe fn transformIndexConstraints(cxt: *mut CreateStmtContext) {
    let mut index: *mut IndexStmt;
    let mut indexlist: *mut List = NIL;
    let mut finalindexlist: *mut List = NIL;
    let mut lc: *mut ListCell;

    /*
     * Run through the constraints that need to generate an index, and do so.
     *
     * For PRIMARY KEY, this queues not-null constraints for each column, if
     * needed.
     */
    foreach!(lc, (*cxt).ixconstraints, {
        let constraint: *mut Constraint = lfirst_node::<Constraint>(T_Constraint, lc);

        Assert!(
            (*constraint).contype == CONSTR_PRIMARY
                || (*constraint).contype == CONSTR_UNIQUE
                || (*constraint).contype == CONSTR_EXCLUSION
        );

        index = transformIndexConstraint(constraint, cxt);

        indexlist = lappend(indexlist, index as *mut c_void);
    });

    /*
     * Scan the index list and remove any redundant index specifications. This
     * can happen if, for instance, the user writes UNIQUE PRIMARY KEY. A
     * strict reading of SQL would suggest raising an error instead, but that
     * strikes me as too anal-retentive. - tgl 2001-02-14
     *
     * XXX in ALTER TABLE case, it'd be nice to look for duplicate
     * pre-existing indexes, too.
     */
    if !(*cxt).pkey.is_null() {
        /* Make sure we keep the PKEY index in preference to others... */
        finalindexlist = list_make1((*cxt).pkey);
    }

    foreach!(lc, indexlist, {
        let mut keep: bool = true;
        let mut k: *mut ListCell;

        index = *lfirst(lc) as *mut IndexStmt;

        /* if it's pkey, it's already in finalindexlist */
        if index == (*cxt).pkey {
            continue;
        }

        foreach!(k, finalindexlist, {
            let priorindex: *mut IndexStmt = *lfirst(k) as *mut IndexStmt;

            if equal(
                (*index).indexParams as *const c_void,
                (*priorindex).indexParams as *const c_void,
            ) && equal(
                (*index).indexIncludingParams as *const c_void,
                (*priorindex).indexIncludingParams as *const c_void,
            ) && equal(
                (*index).whereClause as *const c_void,
                (*priorindex).whereClause as *const c_void,
            ) && equal(
                (*index).excludeOpNames as *const c_void,
                (*priorindex).excludeOpNames as *const c_void,
            ) && strcmp((*index).accessMethod, (*priorindex).accessMethod) == 0
                && (*index).nulls_not_distinct == (*priorindex).nulls_not_distinct
                && (*index).deferrable == (*priorindex).deferrable
                && (*index).initdeferred == (*priorindex).initdeferred
            {
                (*priorindex).unique |= (*index).unique;

                /*
                 * If the prior index is as yet unnamed, and this one is
                 * named, then transfer the name to the prior index. This
                 * ensures that if we have named and unnamed constraints,
                 * we'll use (at least one of) the names for the index.
                 */
                if (*priorindex).idxname.is_null() {
                    (*priorindex).idxname = (*index).idxname;
                }
                keep = false;
                break;
            }
        });

        if keep {
            finalindexlist = lappend(finalindexlist, index as *mut c_void);
        }
    });

    /*
     * Now append all the IndexStmts to cxt->alist.
     */
    (*cxt).alist = list_concat((*cxt).alist, finalindexlist);
}

/*
 * transformIndexConstraint
 *		Transform one UNIQUE, PRIMARY KEY, or EXCLUDE constraint for
 *		transformIndexConstraints. An IndexStmt is returned.
 *
 * For a PRIMARY KEY constraint, we additionally create not-null constraints
 * for columns that don't already have them.
 */
unsafe fn transformIndexConstraint(
    constraint: *mut Constraint,
    cxt: *mut CreateStmtContext,
) -> *mut IndexStmt {
    pg_func!(transformIndexConstraint);
    let index: *mut IndexStmt;
    let mut lc: *mut ListCell;

    index = makeNode::<IndexStmt>(T_IndexStmt);

    (*index).unique = (*constraint).contype != CONSTR_EXCLUSION;
    (*index).primary = (*constraint).contype == CONSTR_PRIMARY;
    if (*index).primary {
        if !(*cxt).pkey.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!(
                    "multiple primary keys for table \"%s\" are not allowed",
                    (*(*cxt).relation).relname
                ),
                parser_errposition((*cxt).pstate, (*constraint).location)
            );
        }
        (*cxt).pkey = index;

        /*
         * In ALTER TABLE case, a primary index might already exist, but
         * DefineIndex will check for it.
         */
    }
    (*index).nulls_not_distinct = (*constraint).nulls_not_distinct;
    (*index).isconstraint = true;
    (*index).iswithoutoverlaps = (*constraint).without_overlaps;
    (*index).deferrable = (*constraint).deferrable;
    (*index).initdeferred = (*constraint).initdeferred;

    if !(*constraint).conname.is_null() {
        (*index).idxname = pstrdup((*constraint).conname);
    } else {
        (*index).idxname = null_mut(); /* DefineIndex will choose name */
    }

    (*index).relation = (*cxt).relation;
    (*index).accessMethod = if !(*constraint).access_method.is_null() {
        (*constraint).access_method
    } else {
        DEFAULT_INDEX_TYPE.as_ptr() as *mut c_char
    };
    (*index).options = (*constraint).options;
    (*index).tableSpace = (*constraint).indexspace;
    (*index).whereClause = (*constraint).where_clause;
    (*index).indexParams = NIL;
    (*index).indexIncludingParams = NIL;
    (*index).excludeOpNames = NIL;
    (*index).idxcomment = null_mut();
    (*index).indexOid = InvalidOid;
    (*index).oldNumber = InvalidRelFileNumber;
    (*index).oldCreateSubid = InvalidSubTransactionId;
    (*index).oldFirstRelfilelocatorSubid = InvalidSubTransactionId;
    (*index).transformed = false;
    (*index).concurrent = false;
    (*index).if_not_exists = false;
    (*index).reset_default_tblspc = (*constraint).reset_default_tblspc;

    /*
     * If it's ALTER TABLE ADD CONSTRAINT USING INDEX, look up the index and
     * verify it's usable, then extract the implied column name list.  (We
     * will not actually need the column name list at runtime, but we need it
     * now to check for duplicate column entries below.)
     */
    if !(*constraint).indexname.is_null() {
        let index_name: *mut c_char = (*constraint).indexname;
        let heap_rel: Relation = (*cxt).rel;
        let index_oid: Oid;
        let index_rel: Relation;
        let index_form: Form_pg_index;
        let indclass: *mut oidvector;
        let indclassDatum: Datum;
        let mut i: c_int;

        /* Grammar should not allow this with explicit column list */
        Assert!((*constraint).keys == NIL);

        /* Grammar should only allow PRIMARY and UNIQUE constraints */
        Assert!((*constraint).contype == CONSTR_PRIMARY || (*constraint).contype == CONSTR_UNIQUE);

        /* Must be ALTER, not CREATE, but grammar doesn't enforce that */
        if !(*cxt).isalter {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("cannot use an existing index in CREATE TABLE"),
                parser_errposition((*cxt).pstate, (*constraint).location)
            );
        }

        /* Look for the index in the same schema as the table */
        index_oid = get_relname_relid(index_name, RelationGetNamespace(heap_rel));

        if !OidIsValid(index_oid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!("index \"%s\" does not exist", index_name),
                parser_errposition((*cxt).pstate, (*constraint).location)
            );
        }

        /* Open the index (this will throw an error if it is not an index) */
        index_rel = index_open(index_oid, AccessShareLock);
        index_form = (*index_rel).rd_index;

        /* Check that it does not have an associated constraint already */
        if OidIsValid(get_index_constraint(index_oid)) {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "index \"%s\" is already associated with a constraint",
                    index_name
                ),
                parser_errposition((*cxt).pstate, (*constraint).location)
            );
        }

        /* Perform validity checks on the index */
        if (*index_form).indrelid != RelationGetRelid(heap_rel) {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "index \"%s\" does not belong to table \"%s\"",
                    index_name,
                    RelationGetRelationName(heap_rel)
                ),
                parser_errposition((*cxt).pstate, (*constraint).location)
            );
        }

        if !(*index_form).indisvalid {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!("index \"%s\" is not valid", index_name),
                parser_errposition((*cxt).pstate, (*constraint).location)
            );
        }

        /*
         * Today we forbid non-unique indexes, but we could permit GiST
         * indexes whose last entry is a range type and use that to create a
         * WITHOUT OVERLAPS constraint (i.e. a temporal constraint).
         */
        if !(*index_form).indisunique {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("\"%s\" is not a unique index", index_name),
                errdetail!("Cannot create a primary key or unique constraint using such an index."),
                parser_errposition((*cxt).pstate, (*constraint).location)
            );
        }

        if RelationGetIndexExpressions(index_rel) != NIL {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("index \"%s\" contains expressions", index_name),
                errdetail!("Cannot create a primary key or unique constraint using such an index."),
                parser_errposition((*cxt).pstate, (*constraint).location)
            );
        }

        if RelationGetIndexPredicate(index_rel) != NIL {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("\"%s\" is a partial index", index_name),
                errdetail!("Cannot create a primary key or unique constraint using such an index."),
                parser_errposition((*cxt).pstate, (*constraint).location)
            );
        }

        /*
         * It's probably unsafe to change a deferred index to non-deferred. (A
         * non-constraint index couldn't be deferred anyway, so this case
         * should never occur; no need to sweat, but let's check it.)
         */
        if !(*index_form).indimmediate && !(*constraint).deferrable {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("\"%s\" is a deferrable index", index_name),
                errdetail!("Cannot create a non-deferrable constraint using a deferrable index."),
                parser_errposition((*cxt).pstate, (*constraint).location)
            );
        }

        /*
         * Insist on it being a btree.  We must have an index that exactly
         * matches what you'd get from plain ADD CONSTRAINT syntax, else dump
         * and reload will produce a different index (breaking pg_upgrade in
         * particular).
         */
        if (*(*index_rel).rd_rel).relam
            != get_index_am_oid(DEFAULT_INDEX_TYPE.as_ptr() as *const c_char, false)
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("index \"%s\" is not a btree", index_name),
                parser_errposition((*cxt).pstate, (*constraint).location)
            );
        }

        /* Must get indclass the hard way */
        indclassDatum = SysCacheGetAttrNotNull(
            INDEXRELID,
            (*index_rel).rd_indextuple,
            Anum_pg_index_indclass as AttrNumber,
        );
        indclass = DatumGetPointer(indclassDatum) as *mut oidvector;

        i = 0;
        while i < (*index_form).indnatts as c_int {
            let attnum: int16 = *(&raw const (*index_form).indkey.values)
                .cast::<int16>()
                .offset(i as isize);
            let attform: *const FormData_pg_attribute;
            let attname: *mut c_char;
            let defopclass: Oid;

            /*
             * We shouldn't see attnum == 0 here, since we already rejected
             * expression indexes.  If we do, SystemAttributeDefinition will
             * throw an error.
             */
            if attnum > 0 {
                Assert!(attnum as c_int <= (*(*heap_rel).rd_att).natts);
                attform = TupleDescAttr((*heap_rel).rd_att, attnum as c_int - 1);
            } else {
                attform = SystemAttributeDefinition(attnum);
            }
            attname = pstrdup(NameStr(&raw const (*attform).attname));

            if i < (*index_form).indnkeyatts as c_int {
                /*
                 * Insist on default opclass, collation, and sort options.
                 * While the index would still work as a constraint with
                 * non-default settings, it might not provide exactly the same
                 * uniqueness semantics as you'd get from a normally-created
                 * constraint; and there's also the dump/reload problem
                 * mentioned above.
                 */
                let attoptions: Datum =
                    get_attoptions(RelationGetRelid(index_rel), (i + 1) as int16);

                defopclass = GetDefaultOpClass((*attform).atttypid, (*(*index_rel).rd_rel).relam);
                if *(&raw const (*indclass).values)
                    .cast::<Oid>()
                    .offset(i as isize)
                    != defopclass
                    || (*attform).attcollation != *(*index_rel).rd_indcollation.offset(i as isize)
                    || attoptions != 0 as Datum
                    || *(*index_rel).rd_indoption.offset(i as isize) != 0
                {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_WRONG_OBJECT_TYPE),
                        errmsg!(
                            "index \"%s\" column number %d does not have default sorting behavior",
                            index_name,
                            i + 1
                        ),
                        errdetail!(
                            "Cannot create a primary key or unique constraint using such an index."
                        ),
                        parser_errposition((*cxt).pstate, (*constraint).location)
                    );
                }

                /* If a PK, ensure the columns get not null constraints */
                if (*constraint).contype == CONSTR_PRIMARY {
                    (*cxt).nnconstraints = lappend(
                        (*cxt).nnconstraints,
                        makeNotNullConstraint(makeString(attname)) as *mut c_void,
                    );
                }

                (*constraint).keys =
                    lappend((*constraint).keys, makeString(attname) as *mut c_void);
            } else {
                (*constraint).including =
                    lappend((*constraint).including, makeString(attname) as *mut c_void);
            }
            i += 1;
        }

        /* Close the index relation but keep the lock */
        index_close(index_rel, NoLock);

        (*index).indexOid = index_oid;
    }

    /*
     * If it's an EXCLUDE constraint, the grammar returns a list of pairs of
     * IndexElems and operator names.  We have to break that apart into
     * separate lists.
     */
    if (*constraint).contype == CONSTR_EXCLUSION {
        foreach!(lc, (*constraint).exclusions, {
            let pair: *mut List = *lfirst(lc) as *mut List;
            let elem: *mut IndexElem;
            let opname: *mut List;

            Assert!(list_length(pair) == 2);
            elem = linitial_node::<IndexElem>(T_IndexElem, pair);
            opname = lsecond_node::<List>(T_List, pair);

            (*index).indexParams = lappend((*index).indexParams, elem as *mut c_void);
            (*index).excludeOpNames = lappend((*index).excludeOpNames, opname as *mut c_void);
        });
    }
    /*
     * For UNIQUE and PRIMARY KEY, we just have a list of column names.
     *
     * Make sure referenced keys exist.  If we are making a PRIMARY KEY index,
     * also make sure they are not-null.  For WITHOUT OVERLAPS constraints, we
     * make sure the last part is a range or multirange.
     */
    else {
        foreach!(lc, (*constraint).keys, {
            let key: *mut c_char = strVal(*lfirst(lc));
            let mut found: bool = false;
            let mut column: *mut ColumnDef = null_mut();
            let mut columns: *mut ListCell;
            let mut iparam: *mut IndexElem;
            let mut typid: Oid = InvalidOid;

            /* Make sure referenced column exists. */
            foreach!(columns, (*cxt).columns, {
                column = lfirst_node::<ColumnDef>(T_ColumnDef, columns);
                if strcmp((*column).colname, key) == 0 {
                    found = true;
                    break;
                }
            });
            if !found {
                column = null_mut();
            }

            if found {
                /*
                 * column is defined in the new table.  For CREATE TABLE with
                 * a PRIMARY KEY, we can apply the not-null constraint cheaply
                 * here.  If the not-null constraint already exists, we can
                 * (albeit not so cheaply) verify that it's not a NO INHERIT
                 * constraint.
                 *
                 * Note that ALTER TABLE never needs either check, because
                 * those constraints have already been added by
                 * ATPrepAddPrimaryKey.
                 */
                if (*constraint).contype == CONSTR_PRIMARY && !(*cxt).isalter {
                    if (*column).is_not_null {
                        foreach_node!(
                            Constraint,
                            T_Constraint,
                            nn,
                            nn__state,
                            (*cxt).nnconstraints,
                            {
                                if strcmp(strVal(*linitial((*nn).keys)), key) == 0 {
                                    if (*nn).is_no_inherit {
                                        ereport!(
                                            ERROR,
                                            errcode(ERRCODE_SYNTAX_ERROR),
                                            errmsg!(
                                                "conflicting NO INHERIT declaration for not-null constraint on column \"%s\"",
                                                key
                                            )
                                        );
                                    }
                                    break;
                                }
                            }
                        );
                    } else {
                        (*column).is_not_null = true;
                        (*cxt).nnconstraints = lappend(
                            (*cxt).nnconstraints,
                            makeNotNullConstraint(makeString(key)) as *mut c_void,
                        );
                    }
                } else if (*constraint).contype == CONSTR_PRIMARY {
                    Assert!((*column).is_not_null);
                }
            } else if !SystemAttributeByName(key).is_null() {
                /*
                 * column will be a system column in the new table, so accept
                 * it. System columns can't ever be null, so no need to worry
                 * about PRIMARY/NOT NULL constraint.
                 */
                found = true;
            } else if !(*cxt).inhRelations.is_null() {
                /* try inherited tables */
                let mut inher: *mut ListCell;

                foreach!(inher, (*cxt).inhRelations, {
                    let inh: *mut RangeVar = lfirst_node::<RangeVar>(T_RangeVar, inher);
                    let rel: Relation;
                    let mut count: c_int;

                    rel = table_openrv(inh, AccessShareLock);
                    /* check user requested inheritance from valid relkind */
                    if (*(*rel).rd_rel).relkind != RELKIND_RELATION as c_char
                        && (*(*rel).rd_rel).relkind != RELKIND_FOREIGN_TABLE as c_char
                        && (*(*rel).rd_rel).relkind != RELKIND_PARTITIONED_TABLE as c_char
                    {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_WRONG_OBJECT_TYPE),
                            errmsg!(
                                "inherited relation \"%s\" is not a table or foreign table",
                                (*inh).relname
                            )
                        );
                    }
                    count = 0;
                    while count < (*(*rel).rd_att).natts {
                        let inhattr: Form_pg_attribute = TupleDescAttr((*rel).rd_att, count);
                        let inhname: *mut c_char = NameStr(&raw const (*inhattr).attname);

                        if (*inhattr).attisdropped {
                            count += 1;
                            continue;
                        }
                        if strcmp(key, inhname) == 0 {
                            found = true;
                            typid = (*inhattr).atttypid;

                            if (*constraint).contype == CONSTR_PRIMARY {
                                (*cxt).nnconstraints = lappend(
                                    (*cxt).nnconstraints,
                                    makeNotNullConstraint(makeString(pstrdup(inhname)))
                                        as *mut c_void,
                                );
                            }
                            break;
                        }
                        count += 1;
                    }
                    table_close(rel, NoLock);
                    if found {
                        break;
                    }
                });
            }

            /*
             * In the ALTER TABLE case, don't complain about index keys not
             * created in the command; they may well exist already.
             * DefineIndex will complain about them if not.
             */
            if !found && !(*cxt).isalter {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_COLUMN),
                    errmsg!("column \"%s\" named in key does not exist", key),
                    parser_errposition((*cxt).pstate, (*constraint).location)
                );
            }

            /* Check for PRIMARY KEY(foo, foo) */
            foreach!(columns, (*index).indexParams, {
                iparam = *lfirst(columns) as *mut IndexElem;
                if !(*iparam).name.is_null() && strcmp(key, (*iparam).name) == 0 {
                    if (*index).primary {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_DUPLICATE_COLUMN),
                            errmsg!("column \"%s\" appears twice in primary key constraint", key),
                            parser_errposition((*cxt).pstate, (*constraint).location)
                        );
                    } else {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_DUPLICATE_COLUMN),
                            errmsg!("column \"%s\" appears twice in unique constraint", key),
                            parser_errposition((*cxt).pstate, (*constraint).location)
                        );
                    }
                }
            });

            /*
             * The WITHOUT OVERLAPS part (if any) must be a range or
             * multirange type, or a domain over such a type.
             */
            if (*constraint).without_overlaps && lc == list_last_cell((*constraint).keys) {
                if !found && (*cxt).isalter {
                    /*
                     * Look up the column type on existing table. If we can't
                     * find it, let things fail in DefineIndex.
                     */
                    let rel: Relation = (*cxt).rel;

                    let mut i: c_int = 0;
                    while i < (*(*rel).rd_att).natts {
                        let attr: Form_pg_attribute = TupleDescAttr((*rel).rd_att, i);
                        let attname: *const c_char;

                        if (*attr).attisdropped {
                            i += 1;
                            continue;
                        }
                        attname = NameStr(&raw const (*attr).attname);
                        if strcmp(attname, key) == 0 {
                            found = true;
                            typid = (*attr).atttypid;
                            break;
                        }
                        i += 1;
                    }
                }
                if found {
                    /* Look up column type if we didn't already */
                    if !OidIsValid(typid) && !column.is_null() {
                        typid = typenameTypeId((*cxt).pstate, (*column).typeName);
                    }
                    /* Look through any domain */
                    if OidIsValid(typid) {
                        typid = getBaseType(typid);
                    }
                    /* Complain if not range/multirange */
                    if !OidIsValid(typid) || !(type_is_range(typid) || type_is_multirange(typid)) {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_DATATYPE_MISMATCH),
                            errmsg!(
                                "column \"%s\" in WITHOUT OVERLAPS is not a range or multirange type",
                                key
                            ),
                            parser_errposition((*cxt).pstate, (*constraint).location)
                        );
                    }
                }
            }

            /* OK, add it to the index definition */
            iparam = makeNode::<IndexElem>(T_IndexElem);
            (*iparam).name = pstrdup(key);
            (*iparam).expr = null_mut();
            (*iparam).indexcolname = null_mut();
            (*iparam).collation = NIL;
            (*iparam).opclass = NIL;
            (*iparam).opclassopts = NIL;
            (*iparam).ordering = SORTBY_DEFAULT;
            (*iparam).nulls_ordering = SORTBY_NULLS_DEFAULT;
            (*iparam).location = -1;
            (*index).indexParams = lappend((*index).indexParams, iparam as *mut c_void);
        });

        if (*constraint).without_overlaps {
            /*
             * This enforces that there is at least one equality column
             * besides the WITHOUT OVERLAPS columns.  This is per SQL
             * standard.  XXX Do we need this?
             */
            if list_length((*constraint).keys) < 2 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("constraint using WITHOUT OVERLAPS needs at least two columns")
                );
            }

            /* WITHOUT OVERLAPS requires a GiST index */
            (*index).accessMethod = c"gist".as_ptr() as *mut c_char;
        }
    }

    /*
     * Add included columns to index definition.  This is much like the
     * simple-column-name-list code above, except that we don't worry about
     * NOT NULL marking; included columns in a primary key should not be
     * forced NOT NULL.  We don't complain about duplicate columns, either,
     * though maybe we should?
     */
    foreach!(lc, (*constraint).including, {
        let key: *mut c_char = strVal(*lfirst(lc));
        let mut found: bool = false;
        #[allow(unused_assignments)]
        let mut column: *mut ColumnDef = null_mut();
        let mut columns: *mut ListCell;
        let iparam: *mut IndexElem;

        foreach!(columns, (*cxt).columns, {
            column = lfirst_node::<ColumnDef>(T_ColumnDef, columns);
            if strcmp((*column).colname, key) == 0 {
                found = true;
                break;
            }
        });

        if !found {
            if !SystemAttributeByName(key).is_null() {
                /*
                 * column will be a system column in the new table, so accept
                 * it.
                 */
                found = true;
            } else if !(*cxt).inhRelations.is_null() {
                /* try inherited tables */
                let mut inher: *mut ListCell;

                foreach!(inher, (*cxt).inhRelations, {
                    let inh: *mut RangeVar = lfirst_node::<RangeVar>(T_RangeVar, inher);
                    let rel: Relation;
                    let mut count: c_int;

                    rel = table_openrv(inh, AccessShareLock);
                    /* check user requested inheritance from valid relkind */
                    if (*(*rel).rd_rel).relkind != RELKIND_RELATION as c_char
                        && (*(*rel).rd_rel).relkind != RELKIND_FOREIGN_TABLE as c_char
                        && (*(*rel).rd_rel).relkind != RELKIND_PARTITIONED_TABLE as c_char
                    {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_WRONG_OBJECT_TYPE),
                            errmsg!(
                                "inherited relation \"%s\" is not a table or foreign table",
                                (*inh).relname
                            )
                        );
                    }
                    count = 0;
                    while count < (*(*rel).rd_att).natts {
                        let inhattr: Form_pg_attribute = TupleDescAttr((*rel).rd_att, count);
                        let inhname: *mut c_char = NameStr(&raw const (*inhattr).attname);

                        if (*inhattr).attisdropped {
                            count += 1;
                            continue;
                        }
                        if strcmp(key, inhname) == 0 {
                            found = true;
                            break;
                        }
                        count += 1;
                    }
                    table_close(rel, NoLock);
                    if found {
                        break;
                    }
                });
            }
        }

        /*
         * In the ALTER TABLE case, don't complain about index keys not
         * created in the command; they may well exist already. DefineIndex
         * will complain about them if not.
         */
        if !found && !(*cxt).isalter {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                errmsg!("column \"%s\" named in key does not exist", key),
                parser_errposition((*cxt).pstate, (*constraint).location)
            );
        }

        /* OK, add it to the index definition */
        iparam = makeNode::<IndexElem>(T_IndexElem);
        (*iparam).name = pstrdup(key);
        (*iparam).expr = null_mut();
        (*iparam).indexcolname = null_mut();
        (*iparam).collation = NIL;
        (*iparam).opclass = NIL;
        (*iparam).opclassopts = NIL;
        (*iparam).location = -1;
        (*index).indexIncludingParams =
            lappend((*index).indexIncludingParams, iparam as *mut c_void);
    });

    index
}

/*
 * transformCheckConstraints
 *		handle CHECK constraints
 *
 * Right now, there's nothing to do here when called from ALTER TABLE,
 * but the other constraint-transformation functions are called in both
 * the CREATE TABLE and ALTER TABLE paths, so do the same here, and just
 * don't do anything if we're not authorized to skip validation.
 */
unsafe fn transformCheckConstraints(cxt: *mut CreateStmtContext, skipValidation: bool) {
    let mut ckclist: *mut ListCell;

    if (*cxt).ckconstraints == NIL {
        return;
    }

    /*
     * When creating a new table (but not a foreign table), we can safely skip
     * the validation of check constraints and mark them as valid based on the
     * constraint enforcement flag, since NOT ENFORCED constraints must always
     * be marked as NOT VALID. (This will override any user-supplied NOT VALID
     * flag.)
     */
    if skipValidation {
        foreach!(ckclist, (*cxt).ckconstraints, {
            let constraint: *mut Constraint = *lfirst(ckclist) as *mut Constraint;

            (*constraint).skip_validation = true;
            (*constraint).initially_valid = (*constraint).is_enforced;
        });
    }
}

/*
 * transformFKConstraints
 *		handle FOREIGN KEY constraints
 */
unsafe fn transformFKConstraints(
    cxt: *mut CreateStmtContext,
    skipValidation: bool,
    isAddConstraint: bool,
) {
    let mut fkclist: *mut ListCell;

    if (*cxt).fkconstraints == NIL {
        return;
    }

    /*
     * If CREATE TABLE or adding a column with NULL default, we can safely
     * skip validation of FK constraints, and mark them as valid based on the
     * constraint enforcement flag, since NOT ENFORCED constraints must always
     * be marked as NOT VALID. (This will override any user-supplied NOT VALID
     * flag.)
     */
    if skipValidation {
        foreach!(fkclist, (*cxt).fkconstraints, {
            let constraint: *mut Constraint = *lfirst(fkclist) as *mut Constraint;

            (*constraint).skip_validation = true;
            (*constraint).initially_valid = (*constraint).is_enforced;
        });
    }

    /*
     * For CREATE TABLE or ALTER TABLE ADD COLUMN, gin up an ALTER TABLE ADD
     * CONSTRAINT command to execute after the basic command is complete. (If
     * called from ADD CONSTRAINT, that routine will add the FK constraints to
     * its own subcommand list.)
     *
     * Note: the ADD CONSTRAINT command must also execute after any index
     * creation commands.  Thus, this should run after
     * transformIndexConstraints, so that the CREATE INDEX commands are
     * already in cxt->alist.  See also the handling of cxt->likeclauses.
     */
    if !isAddConstraint {
        let alterstmt: *mut AlterTableStmt = makeNode::<AlterTableStmt>(T_AlterTableStmt);

        (*alterstmt).relation = (*cxt).relation;
        (*alterstmt).cmds = NIL;
        (*alterstmt).objtype = OBJECT_TABLE;

        foreach!(fkclist, (*cxt).fkconstraints, {
            let constraint: *mut Constraint = *lfirst(fkclist) as *mut Constraint;
            let altercmd: *mut AlterTableCmd = makeNode::<AlterTableCmd>(T_AlterTableCmd);

            (*altercmd).subtype = AT_AddConstraint;
            (*altercmd).name = null_mut();
            (*altercmd).def = constraint as *mut Node;
            (*alterstmt).cmds = lappend((*alterstmt).cmds, altercmd as *mut c_void);
        });

        (*cxt).alist = lappend((*cxt).alist, alterstmt as *mut c_void);
    }
}

/*
 * transformIndexStmt - parse analysis for CREATE INDEX and ALTER TABLE
 *
 * Note: this is a no-op for an index not using either index expressions or
 * a predicate expression.  There are several code paths that create indexes
 * without bothering to call this, because they know they don't have any
 * such expressions to deal with.
 *
 * To avoid race conditions, it's important that this function rely only on
 * the passed-in relid (and not on stmt->relation) to determine the target
 * relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn transformIndexStmt(
    relid: Oid,
    stmt: *mut IndexStmt,
    queryString: *const c_char,
) -> *mut IndexStmt {
    pg_func!(transformIndexStmt);
    let pstate: *mut ParseState;
    let nsitem: *mut ParseNamespaceItem;
    let mut l: *mut ListCell;
    let rel: Relation;

    /* Nothing to do if statement already transformed. */
    if (*stmt).transformed {
        return stmt;
    }

    /* Set up pstate */
    pstate = make_parsestate(null_mut());
    (*pstate).p_sourcetext = queryString;

    /*
     * Put the parent table into the rtable so that the expressions can refer
     * to its fields without qualification.  Caller is responsible for locking
     * relation, but we still need to open it.
     */
    rel = relation_open(relid, NoLock);
    nsitem = addRangeTableEntryForRelation(pstate, rel, AccessShareLock, null_mut(), false, true);

    /* no to join list, yes to namespaces */
    addNSItemToQuery(pstate, nsitem, false, true, true);

    /* take care of the where clause */
    if !(*stmt).whereClause.is_null() {
        (*stmt).whereClause = transformWhereClause(
            pstate,
            (*stmt).whereClause,
            EXPR_KIND_INDEX_PREDICATE,
            c"WHERE".as_ptr(),
        );
        /* we have to fix its collations too */
        assign_expr_collations(pstate, (*stmt).whereClause);
    }

    /* take care of any index expressions */
    foreach!(l, (*stmt).indexParams, {
        let ielem: *mut IndexElem = *lfirst(l) as *mut IndexElem;

        if !(*ielem).expr.is_null() {
            /* Extract preliminary index col name before transforming expr */
            if (*ielem).indexcolname.is_null() {
                (*ielem).indexcolname = FigureIndexColname((*ielem).expr);
            }

            /* Now do parse transformation of the expression */
            (*ielem).expr = transformExpr(pstate, (*ielem).expr, EXPR_KIND_INDEX_EXPRESSION);

            /* We have to fix its collations too */
            assign_expr_collations(pstate, (*ielem).expr);

            /*
             * transformExpr() should have already rejected subqueries,
             * aggregates, window functions, and SRFs, based on the EXPR_KIND_
             * for an index expression.
             *
             * DefineIndex() will make more checks.
             */
        }
    });

    /*
     * Check that only the base rel is mentioned.  (This should be dead code
     * now that add_missing_from is history.)
     */
    if list_length((*pstate).p_rtable) != 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
            errmsg!("index expressions and predicates can refer only to the table being indexed")
        );
    }

    free_parsestate(pstate);

    /* Close relation */
    table_close(rel, NoLock);

    /* Mark statement as successfully transformed */
    (*stmt).transformed = true;

    stmt
}

/*
 * transformStatsStmt - parse analysis for CREATE STATISTICS
 *
 * To avoid race conditions, it's important that this function relies only on
 * the passed-in relid (and not on stmt->relation) to determine the target
 * relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn transformStatsStmt(
    relid: Oid,
    stmt: *mut CreateStatsStmt,
    queryString: *const c_char,
) -> *mut CreateStatsStmt {
    pg_func!(transformStatsStmt);
    let pstate: *mut ParseState;
    let nsitem: *mut ParseNamespaceItem;
    let mut l: *mut ListCell;
    let rel: Relation;

    /* Nothing to do if statement already transformed. */
    if (*stmt).transformed {
        return stmt;
    }

    /* Set up pstate */
    pstate = make_parsestate(null_mut());
    (*pstate).p_sourcetext = queryString;

    /*
     * Put the parent table into the rtable so that the expressions can refer
     * to its fields without qualification.  Caller is responsible for locking
     * relation, but we still need to open it.
     */
    rel = relation_open(relid, NoLock);
    nsitem = addRangeTableEntryForRelation(pstate, rel, AccessShareLock, null_mut(), false, true);

    /* no to join list, yes to namespaces */
    addNSItemToQuery(pstate, nsitem, false, true, true);

    /* take care of any expressions */
    foreach!(l, (*stmt).exprs, {
        let selem: *mut StatsElem = *lfirst(l) as *mut StatsElem;

        if !(*selem).expr.is_null() {
            /* Now do parse transformation of the expression */
            (*selem).expr = transformExpr(pstate, (*selem).expr, EXPR_KIND_STATS_EXPRESSION);

            /* We have to fix its collations too */
            assign_expr_collations(pstate, (*selem).expr);
        }
    });

    /*
     * Check that only the base rel is mentioned.  (This should be dead code
     * now that add_missing_from is history.)
     */
    if list_length((*pstate).p_rtable) != 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
            errmsg!("statistics expressions can refer only to the table being referenced")
        );
    }

    free_parsestate(pstate);

    /* Close relation */
    table_close(rel, NoLock);

    /* Mark statement as successfully transformed */
    (*stmt).transformed = true;

    stmt
}

/*
 * transformRuleStmt -
 *	  transform a CREATE RULE Statement. The action is a list of parse
 *	  trees which is transformed into a list of query trees, and we also
 *	  transform the WHERE clause if any.
 *
 * actions and whereClause are output parameters that receive the
 * transformed results.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn transformRuleStmt(
    stmt: *mut RuleStmt,
    queryString: *const c_char,
    actions: *mut *mut List,
    whereClause: *mut *mut Node,
) {
    pg_func!(transformRuleStmt);
    let rel: Relation;
    let pstate: *mut ParseState;
    let mut oldnsitem: *mut ParseNamespaceItem;
    let mut newnsitem: *mut ParseNamespaceItem;

    /*
     * To avoid deadlock, make sure the first thing we do is grab
     * AccessExclusiveLock on the target relation.  This will be needed by
     * DefineQueryRewrite(), and we don't want to grab a lesser lock
     * beforehand.
     */
    rel = table_openrv((*stmt).relation, AccessExclusiveLock);

    if (*(*rel).rd_rel).relkind == RELKIND_MATVIEW as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("rules on materialized views are not supported")
        );
    }

    /* Set up pstate */
    pstate = make_parsestate(null_mut());
    (*pstate).p_sourcetext = queryString;

    /*
     * NOTE: 'OLD' must always have a varno equal to 1 and 'NEW' equal to 2.
     * Set up their ParseNamespaceItems in the main pstate for use in parsing
     * the rule qualification.
     */
    oldnsitem = addRangeTableEntryForRelation(
        pstate,
        rel,
        AccessShareLock,
        makeAlias(c"old".as_ptr(), NIL),
        false,
        false,
    );
    newnsitem = addRangeTableEntryForRelation(
        pstate,
        rel,
        AccessShareLock,
        makeAlias(c"new".as_ptr(), NIL),
        false,
        false,
    );

    /*
     * They must be in the namespace too for lookup purposes, but only add the
     * one(s) that are relevant for the current kind of rule.  In an UPDATE
     * rule, quals must refer to OLD.field or NEW.field to be unambiguous, but
     * there's no need to be so picky for INSERT & DELETE.  We do not add them
     * to the joinlist.
     */
    match (*stmt).event {
        CMD_SELECT => {
            addNSItemToQuery(pstate, oldnsitem, false, true, true);
        }
        CMD_UPDATE => {
            addNSItemToQuery(pstate, oldnsitem, false, true, true);
            addNSItemToQuery(pstate, newnsitem, false, true, true);
        }
        CMD_INSERT => {
            addNSItemToQuery(pstate, newnsitem, false, true, true);
        }
        CMD_DELETE => {
            addNSItemToQuery(pstate, oldnsitem, false, true, true);
        }
        _ => {
            elog!(ERROR, "unrecognized event type: %d", (*stmt).event as c_int);
        }
    }

    /* take care of the where clause */
    *whereClause = transformWhereClause(
        pstate,
        (*stmt).whereClause,
        EXPR_KIND_WHERE,
        c"WHERE".as_ptr(),
    );
    /* we have to fix its collations too */
    assign_expr_collations(pstate, *whereClause);

    /* this is probably dead code without add_missing_from: */
    if list_length((*pstate).p_rtable) != 2 {
        /* naughty, naughty... */
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!("rule WHERE condition cannot contain references to other relations")
        );
    }

    /*
     * 'instead nothing' rules with a qualification need a query rangetable so
     * the rewrite handler can add the negated rule qualification to the
     * original query. We create a query with the new command type CMD_NOTHING
     * here that is treated specially by the rewrite system.
     */
    if (*stmt).actions == NIL {
        let nothing_qry: *mut Query = makeNode::<Query>(T_Query);

        (*nothing_qry).commandType = CMD_NOTHING;
        (*nothing_qry).rtable = (*pstate).p_rtable;
        (*nothing_qry).rteperminfos = (*pstate).p_rteperminfos;
        (*nothing_qry).jointree = makeFromExpr(NIL, null_mut()); /* no join wanted */

        *actions = list_make1(nothing_qry);
    } else {
        let mut l: *mut ListCell;
        let mut newactions: *mut List = NIL;

        /*
         * transform each statement, like parse_sub_analyze()
         */
        foreach!(l, (*stmt).actions, {
            let action: *mut Node = *lfirst(l) as *mut Node;
            let sub_pstate: *mut ParseState = make_parsestate(null_mut());
            let sub_qry: *mut Query;
            let top_subqry: *mut Query;
            let has_old: bool;
            let has_new: bool;

            /*
             * Since outer ParseState isn't parent of inner, have to pass down
             * the query text by hand.
             */
            (*sub_pstate).p_sourcetext = queryString;

            /*
             * Set up OLD/NEW in the rtable for this statement.  The entries
             * are added only to relnamespace, not varnamespace, because we
             * don't want them to be referred to by unqualified field names
             * nor "*" in the rule actions.  We decide later whether to put
             * them in the joinlist.
             */
            oldnsitem = addRangeTableEntryForRelation(
                sub_pstate,
                rel,
                AccessShareLock,
                makeAlias(c"old".as_ptr(), NIL),
                false,
                false,
            );
            newnsitem = addRangeTableEntryForRelation(
                sub_pstate,
                rel,
                AccessShareLock,
                makeAlias(c"new".as_ptr(), NIL),
                false,
                false,
            );
            addNSItemToQuery(sub_pstate, oldnsitem, false, true, false);
            addNSItemToQuery(sub_pstate, newnsitem, false, true, false);

            /* Transform the rule action statement */
            top_subqry = transformStmt(sub_pstate, action);

            /*
             * We cannot support utility-statement actions (eg NOTIFY) with
             * nonempty rule WHERE conditions, because there's no way to make
             * the utility action execute conditionally.
             */
            if (*top_subqry).commandType == CMD_UTILITY && !(*whereClause).is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!(
                        "rules with WHERE conditions can only have SELECT, INSERT, UPDATE, or DELETE actions"
                    )
                );
            }

            /*
             * If the action is INSERT...SELECT, OLD/NEW have been pushed down
             * into the SELECT, and that's what we need to look at. (Ugly
             * kluge ... try to fix this when we redesign querytrees.)
             */
            sub_qry = getInsertSelectQuery(top_subqry, null_mut());

            /*
             * If the sub_qry is a setop, we cannot attach any qualifications
             * to it, because the planner won't notice them.  This could
             * perhaps be relaxed someday, but for now, we may as well reject
             * such a rule immediately.
             */
            if !(*sub_qry).setOperations.is_null() && !(*whereClause).is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("conditional UNION/INTERSECT/EXCEPT statements are not implemented")
                );
            }

            /*
             * Validate action's use of OLD/NEW, qual too
             */
            has_old = rangeTableEntry_used(sub_qry as *mut Node, PRS2_OLD_VARNO as c_int, 0)
                || rangeTableEntry_used(*whereClause, PRS2_OLD_VARNO as c_int, 0);
            has_new = rangeTableEntry_used(sub_qry as *mut Node, PRS2_NEW_VARNO as c_int, 0)
                || rangeTableEntry_used(*whereClause, PRS2_NEW_VARNO as c_int, 0);

            match (*stmt).event {
                CMD_SELECT => {
                    if has_old {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                            errmsg!("ON SELECT rule cannot use OLD")
                        );
                    }
                    if has_new {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                            errmsg!("ON SELECT rule cannot use NEW")
                        );
                    }
                }
                CMD_UPDATE => { /* both are OK */ }
                CMD_INSERT => {
                    if has_old {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                            errmsg!("ON INSERT rule cannot use OLD")
                        );
                    }
                }
                CMD_DELETE => {
                    if has_new {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                            errmsg!("ON DELETE rule cannot use NEW")
                        );
                    }
                }
                _ => {
                    elog!(ERROR, "unrecognized event type: %d", (*stmt).event as c_int);
                }
            }

            /*
             * OLD/NEW are not allowed in WITH queries, because they would
             * amount to outer references for the WITH, which we disallow.
             * However, they were already in the outer rangetable when we
             * analyzed the query, so we have to check.
             *
             * Note that in the INSERT...SELECT case, we need to examine the
             * CTE lists of both top_subqry and sub_qry.
             *
             * Note that we aren't digging into the body of the query looking
             * for WITHs in nested sub-SELECTs.  A WITH down there can
             * legitimately refer to OLD/NEW, because it'd be an
             * indirect-correlated outer reference.
             */
            if rangeTableEntry_used(
                (*top_subqry).cteList as *mut Node,
                PRS2_OLD_VARNO as c_int,
                0,
            ) || rangeTableEntry_used(
                (*sub_qry).cteList as *mut Node,
                PRS2_OLD_VARNO as c_int,
                0,
            ) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("cannot refer to OLD within WITH query")
                );
            }
            if rangeTableEntry_used(
                (*top_subqry).cteList as *mut Node,
                PRS2_NEW_VARNO as c_int,
                0,
            ) || rangeTableEntry_used(
                (*sub_qry).cteList as *mut Node,
                PRS2_NEW_VARNO as c_int,
                0,
            ) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("cannot refer to NEW within WITH query")
                );
            }

            /*
             * For efficiency's sake, add OLD to the rule action's jointree
             * only if it was actually referenced in the statement or qual.
             *
             * For INSERT, NEW is not really a relation (only a reference to
             * the to-be-inserted tuple) and should never be added to the
             * jointree.
             *
             * For UPDATE, we treat NEW as being another kind of reference to
             * OLD, because it represents references to *transformed* tuples
             * of the existing relation.  It would be wrong to enter NEW
             * separately in the jointree, since that would cause a double
             * join of the updated relation.  It's also wrong to fail to make
             * a jointree entry if only NEW and not OLD is mentioned.
             */
            if has_old || (has_new && (*stmt).event == CMD_UPDATE) {
                let rtr: *mut RangeTblRef;

                /*
                 * If sub_qry is a setop, manipulating its jointree will do no
                 * good at all, because the jointree is dummy. (This should be
                 * a can't-happen case because of prior tests.)
                 */
                if !(*sub_qry).setOperations.is_null() {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "conditional UNION/INTERSECT/EXCEPT statements are not implemented"
                        )
                    );
                }
                /* hackishly add OLD to the already-built FROM clause */
                rtr = makeNode::<RangeTblRef>(T_RangeTblRef);
                (*rtr).rtindex = (*oldnsitem).p_rtindex;
                (*(*sub_qry).jointree).fromlist =
                    lappend((*(*sub_qry).jointree).fromlist, rtr as *mut c_void);
            }

            newactions = lappend(newactions, top_subqry as *mut c_void);

            free_parsestate(sub_pstate);
        });

        *actions = newactions;
    }

    free_parsestate(pstate);

    /* Close relation, but keep the exclusive lock */
    table_close(rel, NoLock);
}

/*
 * transformAlterTableStmt -
 *		parse analysis for ALTER TABLE
 *
 * Returns the transformed AlterTableStmt.  There may be additional actions
 * to be done before and after the transformed statement, which are returned
 * in *beforeStmts and *afterStmts as lists of utility command parsetrees.
 *
 * To avoid race conditions, it's important that this function rely only on
 * the passed-in relid (and not on stmt->relation) to determine the target
 * relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn transformAlterTableStmt(
    relid: Oid,
    stmt: *mut AlterTableStmt,
    queryString: *const c_char,
    beforeStmts: *mut *mut List,
    afterStmts: *mut *mut List,
) -> *mut AlterTableStmt {
    pg_func!(transformAlterTableStmt);
    let rel: Relation;
    let tupdesc: TupleDesc;
    let pstate: *mut ParseState;
    /* uninitialized in the C */
    let mut cxt: CreateStmtContext = core::mem::zeroed();
    let save_alist: *mut List;
    let mut lcmd: *mut ListCell;
    let mut l: *mut ListCell;
    let mut newcmds: *mut List = NIL;
    let mut skipValidation: bool = true;
    let mut newcmd: *mut AlterTableCmd;
    let nsitem: *mut ParseNamespaceItem;

    /* Caller is responsible for locking the relation */
    rel = relation_open(relid, NoLock);
    tupdesc = RelationGetDescr(rel);

    /* Set up pstate */
    pstate = make_parsestate(null_mut());
    (*pstate).p_sourcetext = queryString;
    nsitem = addRangeTableEntryForRelation(pstate, rel, AccessShareLock, null_mut(), false, true);
    addNSItemToQuery(pstate, nsitem, false, true, true);

    /* Set up CreateStmtContext */
    cxt.pstate = pstate;
    if (*(*rel).rd_rel).relkind == RELKIND_FOREIGN_TABLE as c_char {
        cxt.stmtType = c"ALTER FOREIGN TABLE".as_ptr();
        cxt.isforeign = true;
    } else {
        cxt.stmtType = c"ALTER TABLE".as_ptr();
        cxt.isforeign = false;
    }
    cxt.relation = (*stmt).relation;
    cxt.rel = rel;
    cxt.inhRelations = NIL;
    cxt.isalter = true;
    cxt.columns = NIL;
    cxt.ckconstraints = NIL;
    cxt.nnconstraints = NIL;
    cxt.fkconstraints = NIL;
    cxt.ixconstraints = NIL;
    cxt.likeclauses = NIL;
    cxt.blist = NIL;
    cxt.alist = NIL;
    cxt.pkey = null_mut();
    cxt.ispartitioned = (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char;
    cxt.partbound = null_mut();
    cxt.ofType = false;

    /*
     * Transform ALTER subcommands that need it (most don't).  These largely
     * re-use code from CREATE TABLE.
     */
    foreach!(lcmd, (*stmt).cmds, {
        let cmd: *mut AlterTableCmd = *lfirst(lcmd) as *mut AlterTableCmd;

        match (*cmd).subtype {
            AT_AddColumn => {
                let def: *mut ColumnDef = castNode::<ColumnDef, Node>(T_ColumnDef, (*cmd).def);

                transformColumnDefinition(&raw mut cxt, def);

                /*
                 * If the column has a non-null default, we can't skip
                 * validation of foreign keys.
                 */
                if !(*def).raw_default.is_null() {
                    skipValidation = false;
                }

                /*
                 * All constraints are processed in other ways. Remove the
                 * original list
                 */
                (*def).constraints = NIL;

                newcmds = lappend(newcmds, cmd as *mut c_void);
            }

            AT_AddConstraint => {
                /*
                 * The original AddConstraint cmd node doesn't go to newcmds
                 */
                if IsA((*cmd).def, T_Constraint) {
                    transformTableConstraint(&raw mut cxt, (*cmd).def as *mut Constraint);
                    if (*((*cmd).def as *mut Constraint)).contype == CONSTR_FOREIGN {
                        skipValidation = false;
                    }
                } else {
                    elog!(
                        ERROR,
                        "unrecognized node type: %d",
                        nodeTag((*cmd).def) as c_int
                    );
                }
            }

            AT_AlterColumnType => {
                let def: *mut ColumnDef = castNode::<ColumnDef, Node>(T_ColumnDef, (*cmd).def);
                let attnum: AttrNumber;

                /*
                 * For ALTER COLUMN TYPE, transform the USING clause if
                 * one was specified.
                 */
                if !(*def).raw_default.is_null() {
                    (*def).cooked_default =
                        transformExpr(pstate, (*def).raw_default, EXPR_KIND_ALTER_COL_TRANSFORM);
                }

                /*
                 * For identity column, create ALTER SEQUENCE command to
                 * change the data type of the sequence. Identity sequence
                 * is associated with the top level partitioned table.
                 * Hence ignore partitions.
                 */
                if !(*RelationGetForm(rel)).relispartition {
                    attnum = get_attnum(relid, (*cmd).name);
                    if attnum as c_int == InvalidAttrNumber as c_int {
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

                    if attnum > 0 && (*TupleDescAttr(tupdesc, attnum as c_int - 1)).attidentity != 0
                    {
                        let seq_relid: Oid = getIdentitySequence(rel, attnum, false);
                        let typeOid: Oid = typenameTypeId(pstate, (*def).typeName);
                        let altseqstmt: *mut AlterSeqStmt =
                            makeNode::<AlterSeqStmt>(T_AlterSeqStmt);

                        (*altseqstmt).sequence = makeRangeVar(
                            get_namespace_name(get_rel_namespace(seq_relid)),
                            get_rel_name(seq_relid),
                            -1,
                        );
                        (*altseqstmt).options = list_make1(makeDefElem(
                            c"as".as_ptr() as *mut c_char,
                            makeTypeNameFromOid(typeOid, -1) as *mut Node,
                            -1,
                        ));
                        (*altseqstmt).for_identity = true;
                        cxt.blist = lappend(cxt.blist, altseqstmt as *mut c_void);
                    }
                }

                newcmds = lappend(newcmds, cmd as *mut c_void);
            }

            AT_AddIdentity => {
                let def: *mut Constraint = castNode::<Constraint, Node>(T_Constraint, (*cmd).def);
                let newdef: *mut ColumnDef = makeNode::<ColumnDef>(T_ColumnDef);
                let attnum: AttrNumber;

                (*newdef).colname = (*cmd).name;
                (*newdef).identity = (*def).generated_when;
                (*cmd).def = newdef as *mut Node;

                attnum = get_attnum(relid, (*cmd).name);
                if attnum as c_int == InvalidAttrNumber as c_int {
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

                generateSerialExtraStmts(
                    &raw mut cxt,
                    newdef,
                    get_atttype(relid, attnum),
                    (*def).options,
                    true,
                    true,
                    null_mut(),
                    null_mut(),
                );

                newcmds = lappend(newcmds, cmd as *mut c_void);
            }

            AT_SetIdentity => {
                /*
                 * Create an ALTER SEQUENCE statement for the internal
                 * sequence of the identity column.
                 */
                let mut lc: *mut ListCell;
                let mut newseqopts: *mut List = NIL;
                let mut newdef: *mut List = NIL;
                let attnum: AttrNumber;
                let seq_relid: Oid;

                /*
                 * Split options into those handled by ALTER SEQUENCE and
                 * those for ALTER TABLE proper.
                 */
                foreach!(lc, castNode::<List, Node>(T_List, (*cmd).def), {
                    let def: *mut DefElem = lfirst_node::<DefElem>(T_DefElem, lc);

                    if strcmp((*def).defname, c"generated".as_ptr()) == 0 {
                        newdef = lappend(newdef, def as *mut c_void);
                    } else {
                        newseqopts = lappend(newseqopts, def as *mut c_void);
                    }
                });

                attnum = get_attnum(relid, (*cmd).name);
                if attnum as c_int == InvalidAttrNumber as c_int {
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

                seq_relid = getIdentitySequence(rel, attnum, true);

                if seq_relid != 0 {
                    let seqstmt: *mut AlterSeqStmt;

                    seqstmt = makeNode::<AlterSeqStmt>(T_AlterSeqStmt);
                    (*seqstmt).sequence = makeRangeVar(
                        get_namespace_name(get_rel_namespace(seq_relid)),
                        get_rel_name(seq_relid),
                        -1,
                    );
                    (*seqstmt).options = newseqopts;
                    (*seqstmt).for_identity = true;
                    (*seqstmt).missing_ok = false;

                    cxt.blist = lappend(cxt.blist, seqstmt as *mut c_void);
                }

                /*
                 * If column was not an identity column, we just let the
                 * ALTER TABLE command error out later.  (There are cases
                 * this fails to cover, but we'll need to restructure
                 * where creation of the sequence dependency linkage
                 * happens before we can fix it.)
                 */

                (*cmd).def = newdef as *mut Node;
                newcmds = lappend(newcmds, cmd as *mut c_void);
            }

            AT_AttachPartition | AT_DetachPartition => {
                {
                    let partcmd: *mut PartitionCmd = (*cmd).def as *mut PartitionCmd;

                    transformPartitionCmd(&raw mut cxt, partcmd);
                    /* assign transformed value of the partition bound */
                    (*partcmd).bound = cxt.partbound;
                }

                newcmds = lappend(newcmds, cmd as *mut c_void);
            }

            _ => {
                /*
                 * Currently, we shouldn't actually get here for subcommand
                 * types that don't require transformation; but if we do, just
                 * emit them unchanged.
                 */
                newcmds = lappend(newcmds, cmd as *mut c_void);
            }
        }
    });

    /*
     * Transfer anything we already have in cxt.alist into save_alist, to keep
     * it separate from the output of transformIndexConstraints.
     */
    save_alist = cxt.alist;
    cxt.alist = NIL;

    /* Postprocess constraints */
    transformIndexConstraints(&raw mut cxt);
    transformFKConstraints(&raw mut cxt, skipValidation, true);
    transformCheckConstraints(&raw mut cxt, false);

    /*
     * Push any index-creation commands into the ALTER, so that they can be
     * scheduled nicely by tablecmds.c.  Note that tablecmds.c assumes that
     * the IndexStmt attached to an AT_AddIndex or AT_AddIndexConstraint
     * subcommand has already been through transformIndexStmt.
     */
    foreach!(l, cxt.alist, {
        let istmt: *mut Node = *lfirst(l) as *mut Node;

        /*
         * We assume here that cxt.alist contains only IndexStmts generated
         * from primary key constraints.
         */
        if IsA(istmt, T_IndexStmt) {
            let mut idxstmt: *mut IndexStmt = istmt as *mut IndexStmt;

            idxstmt = transformIndexStmt(relid, idxstmt, queryString);
            newcmd = makeNode::<AlterTableCmd>(T_AlterTableCmd);
            (*newcmd).subtype = if OidIsValid((*idxstmt).indexOid) {
                AT_AddIndexConstraint
            } else {
                AT_AddIndex
            };
            (*newcmd).def = idxstmt as *mut Node;
            newcmds = lappend(newcmds, newcmd as *mut c_void);
        } else {
            elog!(ERROR, "unexpected stmt type %d", nodeTag(istmt) as c_int);
        }
    });
    cxt.alist = NIL;

    /* Append any CHECK, NOT NULL or FK constraints to the commands list */
    foreach_node!(
        Constraint,
        T_Constraint,
        def,
        def__state,
        cxt.ckconstraints,
        {
            newcmd = makeNode::<AlterTableCmd>(T_AlterTableCmd);
            (*newcmd).subtype = AT_AddConstraint;
            (*newcmd).def = def as *mut Node;
            newcmds = lappend(newcmds, newcmd as *mut c_void);
        }
    );
    foreach_node!(
        Constraint,
        T_Constraint,
        def,
        def__state,
        cxt.nnconstraints,
        {
            newcmd = makeNode::<AlterTableCmd>(T_AlterTableCmd);
            (*newcmd).subtype = AT_AddConstraint;
            (*newcmd).def = def as *mut Node;
            newcmds = lappend(newcmds, newcmd as *mut c_void);
        }
    );
    foreach_node!(
        Constraint,
        T_Constraint,
        def,
        def__state,
        cxt.fkconstraints,
        {
            newcmd = makeNode::<AlterTableCmd>(T_AlterTableCmd);
            (*newcmd).subtype = AT_AddConstraint;
            (*newcmd).def = def as *mut Node;
            newcmds = lappend(newcmds, newcmd as *mut c_void);
        }
    );

    /* Close rel */
    relation_close(rel, NoLock);

    /*
     * Output results.
     */
    (*stmt).cmds = newcmds;

    *beforeStmts = cxt.blist;
    *afterStmts = list_concat(cxt.alist, save_alist);

    stmt
}

/*
 * Preprocess a list of column constraint clauses
 * to attach constraint attributes to their primary constraint nodes
 * and detect inconsistent/misplaced constraint attributes.
 *
 * NOTE: currently, attributes are only supported for FOREIGN KEY, UNIQUE,
 * EXCLUSION, and PRIMARY KEY constraints, but someday they ought to be
 * supported for other constraint types.
 *
 * NOTE: this must be idempotent in non-error cases; see
 * transformCreateSchemaCreateTable.
 */
unsafe fn transformConstraintAttrs(pstate: *mut ParseState, constraintList: *mut List) {
    pg_func!(transformConstraintAttrs);
    let mut lastprimarycon: *mut Constraint = null_mut();
    let mut saw_deferrability: bool = false;
    let mut saw_initially: bool = false;
    let mut saw_enforced: bool = false;
    let mut clist: *mut ListCell;

    /*
     * #define SUPPORTS_ATTRS(node)				\
     *	((node) != NULL &&						\
     *	 ((node)->contype == CONSTR_PRIMARY ||	\
     *	  (node)->contype == CONSTR_UNIQUE ||	\
     *	  (node)->contype == CONSTR_EXCLUSION || \
     *	  (node)->contype == CONSTR_FOREIGN))
     */
    unsafe fn SUPPORTS_ATTRS(node: *mut Constraint) -> bool {
        !node.is_null()
            && ((*node).contype == CONSTR_PRIMARY
                || (*node).contype == CONSTR_UNIQUE
                || (*node).contype == CONSTR_EXCLUSION
                || (*node).contype == CONSTR_FOREIGN)
    }

    foreach!(clist, constraintList, {
        let con: *mut Constraint = *lfirst(clist) as *mut Constraint;

        if !IsA(con, T_Constraint) {
            elog!(ERROR, "unrecognized node type: %d", nodeTag(con) as c_int);
        }
        match (*con).contype {
            CONSTR_ATTR_DEFERRABLE => {
                if !SUPPORTS_ATTRS(lastprimarycon) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!("misplaced DEFERRABLE clause"),
                        parser_errposition(pstate, (*con).location)
                    );
                }
                if saw_deferrability {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!("multiple DEFERRABLE/NOT DEFERRABLE clauses not allowed"),
                        parser_errposition(pstate, (*con).location)
                    );
                }
                saw_deferrability = true;
                (*lastprimarycon).deferrable = true;
            }

            CONSTR_ATTR_NOT_DEFERRABLE => {
                if !SUPPORTS_ATTRS(lastprimarycon) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!("misplaced NOT DEFERRABLE clause"),
                        parser_errposition(pstate, (*con).location)
                    );
                }
                if saw_deferrability {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!("multiple DEFERRABLE/NOT DEFERRABLE clauses not allowed"),
                        parser_errposition(pstate, (*con).location)
                    );
                }
                saw_deferrability = true;
                (*lastprimarycon).deferrable = false;
                if saw_initially && (*lastprimarycon).initdeferred {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!("constraint declared INITIALLY DEFERRED must be DEFERRABLE"),
                        parser_errposition(pstate, (*con).location)
                    );
                }
            }

            CONSTR_ATTR_DEFERRED => {
                if !SUPPORTS_ATTRS(lastprimarycon) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!("misplaced INITIALLY DEFERRED clause"),
                        parser_errposition(pstate, (*con).location)
                    );
                }
                if saw_initially {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!("multiple INITIALLY IMMEDIATE/DEFERRED clauses not allowed"),
                        parser_errposition(pstate, (*con).location)
                    );
                }
                saw_initially = true;
                (*lastprimarycon).initdeferred = true;

                /*
                 * If only INITIALLY DEFERRED appears, assume DEFERRABLE
                 */
                if !saw_deferrability {
                    (*lastprimarycon).deferrable = true;
                } else if !(*lastprimarycon).deferrable {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!("constraint declared INITIALLY DEFERRED must be DEFERRABLE"),
                        parser_errposition(pstate, (*con).location)
                    );
                }
            }

            CONSTR_ATTR_IMMEDIATE => {
                if !SUPPORTS_ATTRS(lastprimarycon) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!("misplaced INITIALLY IMMEDIATE clause"),
                        parser_errposition(pstate, (*con).location)
                    );
                }
                if saw_initially {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!("multiple INITIALLY IMMEDIATE/DEFERRED clauses not allowed"),
                        parser_errposition(pstate, (*con).location)
                    );
                }
                saw_initially = true;
                (*lastprimarycon).initdeferred = false;
            }

            CONSTR_ATTR_ENFORCED => {
                if lastprimarycon.is_null()
                    || ((*lastprimarycon).contype != CONSTR_CHECK
                        && (*lastprimarycon).contype != CONSTR_FOREIGN)
                {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!("misplaced ENFORCED clause"),
                        parser_errposition(pstate, (*con).location)
                    );
                }
                if saw_enforced {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!("multiple ENFORCED/NOT ENFORCED clauses not allowed"),
                        parser_errposition(pstate, (*con).location)
                    );
                }
                saw_enforced = true;
                (*lastprimarycon).is_enforced = true;
            }

            CONSTR_ATTR_NOT_ENFORCED => {
                if lastprimarycon.is_null()
                    || ((*lastprimarycon).contype != CONSTR_CHECK
                        && (*lastprimarycon).contype != CONSTR_FOREIGN)
                {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!("misplaced NOT ENFORCED clause"),
                        parser_errposition(pstate, (*con).location)
                    );
                }
                if saw_enforced {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!("multiple ENFORCED/NOT ENFORCED clauses not allowed"),
                        parser_errposition(pstate, (*con).location)
                    );
                }
                saw_enforced = true;
                (*lastprimarycon).is_enforced = false;

                /* A NOT ENFORCED constraint must be marked as invalid. */
                (*lastprimarycon).skip_validation = true;
                (*lastprimarycon).initially_valid = false;
            }

            _ => {
                /* Otherwise it's not an attribute */
                lastprimarycon = con;
                /* reset flags for new primary node */
                saw_deferrability = false;
                saw_initially = false;
                saw_enforced = false;
            }
        }
    });
}

/*
 * Special handling of type definition for a column
 */
unsafe fn transformColumnType(cxt: *mut CreateStmtContext, column: *mut ColumnDef) {
    pg_func!(transformColumnType);
    /*
     * All we really need to do here is verify that the type is valid,
     * including any collation spec that might be present.
     */
    let ctype: Type = typenameType((*cxt).pstate, (*column).typeName, null_mut());

    if !(*column).collClause.is_null() {
        let typtup: Form_pg_type = GETSTRUCT(ctype) as Form_pg_type;

        LookupCollation(
            (*cxt).pstate,
            (*(*column).collClause).collname,
            (*(*column).collClause).location,
        );
        /* Complain if COLLATE is applied to an uncollatable type */
        if !OidIsValid((*typtup).typcollation) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "collations are not supported by type %s",
                    format_type_be((*typtup).oid)
                ),
                parser_errposition((*cxt).pstate, (*(*column).collClause).location)
            );
        }
    }

    ReleaseSysCache(ctype);
}

/*
 * transformCreateSchemaStmtElements -
 *	  analyzes the elements of a CREATE SCHEMA statement
 *
 * This presently has two responsibilities.  We ensure that no subcommands
 * are trying to create objects outside the new schema.  We also attempt to
 * re-order the subcommands such that there are no forward references
 * (e.g. GRANT to a table created later in the list).  Note that the logic
 * we use for determining forward references is presently quite incomplete,
 * and it's unlikely that we can do significantly better while working with
 * non-parse-analyzed commands.  The only case that the SQL standard calls
 * out as required is to support forward references in foreign-key constraint
 * clauses in CREATE TABLE subcommands.  We do handle that, by pulling out
 * such clauses and converting them to ALTER TABLE ADD CONSTRAINT commands
 * appended to the list.
 *
 * "schemaName" is the name of the schema that will be used for the creation
 * of the objects listed.  It may be obtained from the schema name defined
 * in the statement or a role specification.
 *
 * The result is a list of parse nodes that still need to be analyzed ---
 * but we can't analyze the later commands until we've executed the earlier
 * ones, because of possible inter-object references.
 *
 * Note it's important that we not modify the input data structure.  We create
 * a new result List, and we copy any CREATE TABLE subcommands that we might
 * modify.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn transformCreateSchemaStmtElements(
    pstate: *mut ParseState,
    mut schemaElts: *mut List,
    schemaName: *const c_char,
) -> *mut List {
    pg_func!(transformCreateSchemaStmtElements);
    /* uninitialized in the C */
    let mut cxt: CreateSchemaStmtContext = core::mem::zeroed();
    let mut result: *mut List;
    let mut elements: *mut ListCell;

    /* We fill in schema names below, so work on a copy */
    schemaElts = copyObject(schemaElts);

    cxt.pstate = pstate;
    cxt.schemaname = schemaName;
    cxt.sequences = NIL;
    cxt.tables = NIL;
    cxt.views = NIL;
    cxt.indexes = NIL;
    cxt.triggers = NIL;
    cxt.grants = NIL;
    cxt.foreign_keys = NIL;

    /*
     * Run through each schema element in the schema element list.  Set target
     * schema names, separate statements by type, and do preliminary analysis.
     */
    foreach!(elements, schemaElts, {
        let element: *mut Node = *lfirst(elements) as *mut Node;

        match nodeTag(element) {
            T_CreateSeqStmt => {
                let elp: *mut CreateSeqStmt = element as *mut CreateSeqStmt;

                setSchemaNameRV(&raw mut cxt, (*elp).sequence);
                cxt.sequences = lappend(cxt.sequences, element as *mut c_void);
            }

            T_CreateStmt => {
                let mut elp: *mut CreateStmt = element as *mut CreateStmt;

                setSchemaNameRV(&raw mut cxt, (*elp).relation);
                /* Pull out any foreign key clauses, add to fk_elements */
                elp = transformCreateSchemaCreateTable(pstate, elp, &raw mut cxt.foreign_keys);

                /*
                 * XXX todo: deal with other constraints
                 */
                cxt.tables = lappend(cxt.tables, elp as *mut c_void);
            }

            T_ViewStmt => {
                let elp: *mut ViewStmt = element as *mut ViewStmt;

                setSchemaNameRV(&raw mut cxt, (*elp).view);

                /*
                 * XXX todo: deal with references between views
                 */
                cxt.views = lappend(cxt.views, element as *mut c_void);
            }

            T_IndexStmt => {
                let elp: *mut IndexStmt = element as *mut IndexStmt;

                setSchemaNameRV(&raw mut cxt, (*elp).relation);
                cxt.indexes = lappend(cxt.indexes, element as *mut c_void);
            }

            T_CreateTrigStmt => {
                let elp: *mut CreateTrigStmt = element as *mut CreateTrigStmt;

                setSchemaNameRV(&raw mut cxt, (*elp).relation);
                cxt.triggers = lappend(cxt.triggers, element as *mut c_void);
            }

            T_GrantStmt => {
                cxt.grants = lappend(cxt.grants, element as *mut c_void);
            }

            _ => {
                elog!(
                    ERROR,
                    "unrecognized node type: %d",
                    nodeTag(element) as c_int
                );
            }
        }
    });

    result = NIL;
    result = list_concat(result, cxt.sequences);
    result = list_concat(result, cxt.tables);
    result = list_concat(result, cxt.views);
    result = list_concat(result, cxt.indexes);
    result = list_concat(result, cxt.triggers);
    result = list_concat(result, cxt.grants);
    result = list_concat(result, cxt.foreign_keys);

    result
}

/*
 * setSchemaNameRV
 *		Set or check schema name in an element of a CREATE SCHEMA command,
 *		where the element's name is given by a RangeVar
 *
 * If the command doesn't specify a target schema name, fill in the new
 * schema's name.  But if a target schema name is given, it had better match.
 * We also have to check that the command doesn't say CREATE TEMP, since
 * that would likewise put the object into the wrong schema.
 */
unsafe fn setSchemaNameRV(cxt: *mut CreateSchemaStmtContext, relation: *mut RangeVar) {
    pg_func!(setSchemaNameRV);
    if (*relation).schemaname.is_null() {
        (*relation).schemaname = pstrdup((*cxt).schemaname);
    } else if strcmp((*cxt).schemaname, (*relation).schemaname) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_SCHEMA_DEFINITION),
            errmsg!(
                "CREATE specifies a schema (%s) different from the one being created (%s)",
                (*relation).schemaname,
                (*cxt).schemaname
            ),
            parser_errposition((*cxt).pstate, (*relation).location)
        );
    }

    if (*relation).relpersistence == RELPERSISTENCE_TEMP as c_char {
        /* spell this error the same as in RangeVarAdjustRelationPersistence */
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TABLE_DEFINITION),
            errmsg!("cannot create temporary relation in non-temporary schema"),
            parser_errposition((*cxt).pstate, (*relation).location)
        );
    }
}

/*
 * transformCreateSchemaCreateTable
 *		Process one CreateStmt for transformCreateSchemaStmtElements.
 *
 * We remove any foreign-key clauses in the statement and convert them into
 * ALTER TABLE commands, which we append to *fk_elements.
 */
unsafe fn transformCreateSchemaCreateTable(
    pstate: *mut ParseState,
    stmt: *mut CreateStmt,
    fk_elements: *mut *mut List,
) -> *mut CreateStmt {
    let newstmt: *mut CreateStmt;
    let mut newElts: *mut List = NIL;
    let mut lc: *mut ListCell;

    /*
     * Flat-copy the CreateStmt node, allowing us to replace its tableElts
     * list without damaging the input data structure.  Most sub-nodes will be
     * shared with the input, though.
     */
    newstmt = makeNode::<CreateStmt>(T_CreateStmt);
    memcpy(
        newstmt as *mut c_void,
        stmt as *const c_void,
        size_of::<CreateStmt>() as _,
    );

    /* Scan for foreign-key constraints */
    foreach!(lc, (*stmt).tableElts, {
        let element: *mut Node = *lfirst(lc) as *mut Node;
        let mut alterstmt: *mut AlterTableStmt;
        let mut altercmd: *mut AlterTableCmd;

        if IsA(element, T_Constraint) {
            let constr: *mut Constraint = element as *mut Constraint;

            if (*constr).contype != CONSTR_FOREIGN {
                /* Other constraint types pass through unchanged */
                newElts = lappend(newElts, constr as *mut c_void);
                continue;
            }

            /* Make it into an ALTER TABLE ADD CONSTRAINT command */
            altercmd = makeNode::<AlterTableCmd>(T_AlterTableCmd);
            (*altercmd).subtype = AT_AddConstraint;
            (*altercmd).name = null_mut();
            (*altercmd).def = copyObject(constr) as *mut Node;

            alterstmt = makeNode::<AlterTableStmt>(T_AlterTableStmt);
            (*alterstmt).relation = copyObject((*stmt).relation);
            (*alterstmt).cmds = list_make1(altercmd);
            (*alterstmt).objtype = OBJECT_TABLE;

            *fk_elements = lappend(*fk_elements, alterstmt as *mut c_void);
        } else if IsA(element, T_ColumnDef) {
            let entry: *mut ColumnDef = element as *mut ColumnDef;
            let newentry: *mut ColumnDef;
            let mut entryconstraints: *mut List;
            let mut afterFK: bool = false;

            /*
             * We must preprocess the list of column constraints to attach
             * attributes such as DEFERRED to the appropriate constraint node.
             * Do this on a copy.  (But execution of the CreateStmt will run
             * transformConstraintAttrs on the copy, so we are nonetheless
             * relying on transformConstraintAttrs to be idempotent.)
             */
            entryconstraints = copyObject((*entry).constraints);
            transformConstraintAttrs(pstate, entryconstraints);

            /* Scan the column constraints ... */
            foreach_node!(
                Constraint,
                T_Constraint,
                colconstr,
                colconstr__state,
                entryconstraints,
                {
                    match (*colconstr).contype {
                        CONSTR_FOREIGN => {
                            /* colconstr is already a copy, OK to modify */
                            (*colconstr).fk_attrs = list_make1(makeString((*entry).colname));

                            /* Make it into an ALTER TABLE ADD CONSTRAINT command */
                            altercmd = makeNode::<AlterTableCmd>(T_AlterTableCmd);
                            (*altercmd).subtype = AT_AddConstraint;
                            (*altercmd).name = null_mut();
                            (*altercmd).def = colconstr as *mut Node;

                            alterstmt = makeNode::<AlterTableStmt>(T_AlterTableStmt);
                            (*alterstmt).relation = copyObject((*stmt).relation);
                            (*alterstmt).cmds = list_make1(altercmd);
                            (*alterstmt).objtype = OBJECT_TABLE;

                            *fk_elements = lappend(*fk_elements, alterstmt as *mut c_void);

                            /* Remove the Constraint node from entryconstraints */
                            entryconstraints =
                                foreach_delete_current!(entryconstraints, colconstr__state);

                            /*
                             * Immediately-following attribute constraints should
                             * be dropped, too.
                             */
                            afterFK = true;
                        }

                        /*
                         * Column constraint lists separate a Constraint node
                         * from its attributes (e.g. NOT ENFORCED); so a
                         * column-level foreign key constraint may be
                         * represented by multiple Constraint nodes.  After
                         * transformConstraintAttrs, the foreign key
                         * Constraint node contains all required information,
                         * making it okay to put into *fk_elements as a
                         * stand-alone Constraint.  But since we removed the
                         * foreign key Constraint node from entryconstraints,
                         * we must remove any dependent attribute nodes too,
                         * else the later re-execution of
                         * transformConstraintAttrs will misbehave.
                         */
                        CONSTR_ATTR_DEFERRABLE
                        | CONSTR_ATTR_NOT_DEFERRABLE
                        | CONSTR_ATTR_DEFERRED
                        | CONSTR_ATTR_IMMEDIATE
                        | CONSTR_ATTR_ENFORCED
                        | CONSTR_ATTR_NOT_ENFORCED => {
                            if afterFK {
                                entryconstraints =
                                    foreach_delete_current!(entryconstraints, colconstr__state);
                            }
                        }

                        _ => {
                            /* Any following constraint attributes are unrelated */
                            afterFK = false;
                        }
                    }
                }
            );

            /* Now make a modified ColumnDef to put into newElts */
            newentry = makeNode::<ColumnDef>(T_ColumnDef);
            memcpy(
                newentry as *mut c_void,
                entry as *const c_void,
                size_of::<ColumnDef>() as _,
            );
            (*newentry).constraints = entryconstraints;
            newElts = lappend(newElts, newentry as *mut c_void);
        } else {
            /* Other node types pass through unchanged */
            newElts = lappend(newElts, element as *mut c_void);
        }
    });

    (*newstmt).tableElts = newElts;
    newstmt
}

/*
 * transformPartitionCmd
 *		Analyze the ATTACH/DETACH PARTITION command
 *
 * In case of the ATTACH PARTITION command, cxt->partbound is set to the
 * transformed value of cmd->bound.
 */
unsafe fn transformPartitionCmd(cxt: *mut CreateStmtContext, cmd: *mut PartitionCmd) {
    pg_func!(transformPartitionCmd);
    let parentRel: Relation = (*cxt).rel;

    /* relkind is a char holding an ASCII letter; matched as u8 */
    match (*(*parentRel).rd_rel).relkind as u8 {
        RELKIND_PARTITIONED_TABLE => {
            /* transform the partition bound, if any */
            Assert!(!RelationGetPartitionKey(parentRel).is_null());
            if !(*cmd).bound.is_null() {
                (*cxt).partbound = transformPartitionBound((*cxt).pstate, parentRel, (*cmd).bound);
            }
        }
        RELKIND_PARTITIONED_INDEX => {
            /*
             * A partitioned index cannot have a partition bound set.  ALTER
             * INDEX prevents that with its grammar, but not ALTER TABLE.
             */
            if !(*cmd).bound.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!(
                        "\"%s\" is not a partitioned table",
                        RelationGetRelationName(parentRel)
                    )
                );
            }
        }
        RELKIND_RELATION => {
            /* the table must be partitioned */
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "table \"%s\" is not partitioned",
                    RelationGetRelationName(parentRel)
                )
            );
        }
        RELKIND_INDEX => {
            /* the index must be partitioned */
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "index \"%s\" is not partitioned",
                    RelationGetRelationName(parentRel)
                )
            );
        }
        _ => {
            /* parser shouldn't let this case through */
            elog!(
                ERROR,
                "\"%s\" is not a partitioned table or index",
                RelationGetRelationName(parentRel)
            );
        }
    }
}

/*
 * transformPartitionBound
 *
 * Transform a partition bound specification
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn transformPartitionBound(
    pstate: *mut ParseState,
    parent: Relation,
    spec: *mut PartitionBoundSpec,
) -> *mut PartitionBoundSpec {
    pg_func!(transformPartitionBound);
    let result_spec: *mut PartitionBoundSpec;
    let key: PartitionKey = RelationGetPartitionKey(parent);
    let strategy: c_char = get_partition_strategy(key) as c_char;
    let partnatts: c_int = get_partition_natts(key);
    let partexprs: *mut List = get_partition_exprs(key);

    /* Avoid scribbling on input */
    result_spec = copyObject(spec);

    if (*spec).is_default {
        /*
         * Hash partitioning does not support a default partition; there's no
         * use case for it (since the set of partitions to create is perfectly
         * defined), and if users do get into it accidentally, it's hard to
         * back out from it afterwards.
         */
        if strategy as c_int == PARTITION_STRATEGY_HASH as c_int {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!("a hash-partitioned table may not have a default partition")
            );
        }

        /*
         * In case of the default partition, parser had no way to identify the
         * partition strategy. Assign the parent's strategy to the default
         * partition bound spec.
         */
        (*result_spec).strategy = strategy;

        return result_spec;
    }

    if strategy as c_int == PARTITION_STRATEGY_HASH as c_int {
        if (*spec).strategy as c_int != PARTITION_STRATEGY_HASH as c_int {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!("invalid bound specification for a hash partition"),
                parser_errposition(pstate, exprLocation(spec as *const Node))
            );
        }

        if (*spec).modulus <= 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!("modulus for hash partition must be an integer value greater than zero")
            );
        }

        Assert!((*spec).remainder >= 0);

        if (*spec).remainder >= (*spec).modulus {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!("remainder for hash partition must be less than modulus")
            );
        }
    } else if strategy as c_int == PARTITION_STRATEGY_LIST as c_int {
        let mut cell: *mut ListCell;
        let colname: *mut c_char;
        let coltype: Oid;
        let coltypmod: int32;
        let partcollation: Oid;

        if (*spec).strategy as c_int != PARTITION_STRATEGY_LIST as c_int {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!("invalid bound specification for a list partition"),
                parser_errposition(pstate, exprLocation(spec as *const Node))
            );
        }

        /* Get the only column's name in case we need to output an error */
        if *(*key).partattrs.offset(0) != 0 {
            colname = get_attname(RelationGetRelid(parent), *(*key).partattrs.offset(0), false);
        } else {
            colname = deparse_expression(
                *linitial(partexprs) as *mut Node,
                deparse_context_for(RelationGetRelationName(parent), RelationGetRelid(parent)),
                false,
                false,
            );
        }
        /* Need its type data too */
        coltype = get_partition_col_typid(key, 0);
        coltypmod = get_partition_col_typmod(key, 0);
        partcollation = get_partition_col_collation(key, 0);

        (*result_spec).listdatums = NIL;
        foreach!(cell, (*spec).listdatums, {
            let expr: *mut Node = *lfirst(cell) as *mut Node;
            let value: *mut Const;
            let mut cell2: *mut ListCell;
            let mut duplicate: bool;

            value = transformPartitionBoundValue(
                pstate,
                expr,
                colname,
                coltype,
                coltypmod,
                partcollation,
            );

            /* Don't add to the result if the value is a duplicate */
            duplicate = false;
            foreach!(cell2, (*result_spec).listdatums, {
                let value2: *mut Const = lfirst_node::<Const>(T_Const, cell2);

                if equal(value as *const c_void, value2 as *const c_void) {
                    duplicate = true;
                    break;
                }
            });
            if duplicate {
                continue;
            }

            (*result_spec).listdatums = lappend((*result_spec).listdatums, value as *mut c_void);
        });
    } else if strategy as c_int == PARTITION_STRATEGY_RANGE as c_int {
        if (*spec).strategy as c_int != PARTITION_STRATEGY_RANGE as c_int {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!("invalid bound specification for a range partition"),
                parser_errposition(pstate, exprLocation(spec as *const Node))
            );
        }

        if list_length((*spec).lowerdatums) != partnatts {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!("FROM must specify exactly one value per partitioning column")
            );
        }
        if list_length((*spec).upperdatums) != partnatts {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!("TO must specify exactly one value per partitioning column")
            );
        }

        /*
         * Convert raw parse nodes into PartitionRangeDatum nodes and perform
         * any necessary validation.
         */
        (*result_spec).lowerdatums =
            transformPartitionRangeBounds(pstate, (*spec).lowerdatums, parent);
        (*result_spec).upperdatums =
            transformPartitionRangeBounds(pstate, (*spec).upperdatums, parent);
    } else {
        elog!(
            ERROR,
            "unexpected partition strategy: %d",
            strategy as c_int
        );
    }

    result_spec
}

/*
 * transformPartitionRangeBounds
 *		This converts the expressions for range partition bounds from the raw
 *		grammar representation to PartitionRangeDatum structs
 */
unsafe fn transformPartitionRangeBounds(
    pstate: *mut ParseState,
    blist: *mut List,
    parent: Relation,
) -> *mut List {
    pg_func!(transformPartitionRangeBounds);
    let mut result: *mut List = NIL;
    let key: PartitionKey = RelationGetPartitionKey(parent);
    let partexprs: *mut List = get_partition_exprs(key);
    let mut lc: *mut ListCell;
    let mut i: c_int;
    let mut j: c_int;

    j = 0;
    foreach!(lc, blist, lc__state, {
        let expr: *mut Node = *lfirst(lc) as *mut Node;
        let mut prd: *mut PartitionRangeDatum = null_mut();

        i = foreach_current_index!(lc__state);

        /*
         * Infinite range bounds -- "minvalue" and "maxvalue" -- get passed in
         * as ColumnRefs.
         */
        if IsA(expr, T_ColumnRef) {
            let cref: *mut ColumnRef = expr as *mut ColumnRef;
            let mut cname: *mut c_char = null_mut();

            /*
             * There should be a single field named either "minvalue" or
             * "maxvalue".
             */
            if list_length((*cref).fields) == 1 && IsA(*linitial((*cref).fields), T_String) {
                cname = strVal(*linitial((*cref).fields));
            }

            if cname.is_null() {
                /*
                 * ColumnRef is not in the desired single-field-name form. For
                 * consistency between all partition strategies, let the
                 * expression transformation report any errors rather than
                 * doing it ourselves.
                 */
            } else if strcmp(c"minvalue".as_ptr(), cname) == 0 {
                prd = makeNode::<PartitionRangeDatum>(T_PartitionRangeDatum);
                (*prd).kind = PARTITION_RANGE_DATUM_MINVALUE;
                (*prd).value = null_mut();
            } else if strcmp(c"maxvalue".as_ptr(), cname) == 0 {
                prd = makeNode::<PartitionRangeDatum>(T_PartitionRangeDatum);
                (*prd).kind = PARTITION_RANGE_DATUM_MAXVALUE;
                (*prd).value = null_mut();
            }
        }

        if prd.is_null() {
            let colname: *mut c_char;
            let coltype: Oid;
            let coltypmod: int32;
            let partcollation: Oid;
            let value: *mut Const;

            /* Get the column's name in case we need to output an error */
            if *(*key).partattrs.offset(i as isize) != 0 {
                colname = get_attname(
                    RelationGetRelid(parent),
                    *(*key).partattrs.offset(i as isize),
                    false,
                );
            } else {
                colname = deparse_expression(
                    list_nth(partexprs, j) as *mut Node,
                    deparse_context_for(RelationGetRelationName(parent), RelationGetRelid(parent)),
                    false,
                    false,
                );
                j += 1;
            }

            /* Need its type data too */
            coltype = get_partition_col_typid(key, i);
            coltypmod = get_partition_col_typmod(key, i);
            partcollation = get_partition_col_collation(key, i);

            value = transformPartitionBoundValue(
                pstate,
                expr,
                colname,
                coltype,
                coltypmod,
                partcollation,
            );
            if (*value).constisnull {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("cannot specify NULL in range bound")
                );
            }
            prd = makeNode::<PartitionRangeDatum>(T_PartitionRangeDatum);
            (*prd).kind = PARTITION_RANGE_DATUM_VALUE;
            (*prd).value = value as *mut Node;
        }

        (*prd).location = exprLocation(expr);

        result = lappend(result, prd as *mut c_void);
    });

    /*
     * Once we see MINVALUE or MAXVALUE for one column, the remaining columns
     * must be the same.
     */
    validateInfiniteBounds(pstate, result);

    result
}

/*
 * validateInfiniteBounds
 *
 * Check that a MAXVALUE or MINVALUE specification in a partition bound is
 * followed only by more of the same.
 */
unsafe fn validateInfiniteBounds(pstate: *mut ParseState, blist: *mut List) {
    pg_func!(validateInfiniteBounds);
    let mut lc: *mut ListCell;
    let mut kind: PartitionRangeDatumKind = PARTITION_RANGE_DATUM_VALUE;

    foreach!(lc, blist, {
        let prd: *mut PartitionRangeDatum =
            lfirst_node::<PartitionRangeDatum>(T_PartitionRangeDatum, lc);

        if kind == (*prd).kind {
            continue;
        }

        match kind {
            PARTITION_RANGE_DATUM_VALUE => {
                kind = (*prd).kind;
            }

            PARTITION_RANGE_DATUM_MAXVALUE => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg!("every bound following MAXVALUE must also be MAXVALUE"),
                    parser_errposition(pstate, exprLocation(prd as *const Node))
                );
            }

            PARTITION_RANGE_DATUM_MINVALUE => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg!("every bound following MINVALUE must also be MINVALUE"),
                    parser_errposition(pstate, exprLocation(prd as *const Node))
                );
            }

            /* the C's switch has no default */
            _ => {}
        }
    });
}

/*
 * Transform one entry in a partition bound spec, producing a constant.
 */
unsafe fn transformPartitionBoundValue(
    pstate: *mut ParseState,
    val: *mut Node,
    colName: *const c_char,
    colType: Oid,
    colTypmod: int32,
    partCollation: Oid,
) -> *mut Const {
    pg_func!(transformPartitionBoundValue);
    let mut value: *mut Node;

    /* Transform raw parsetree */
    value = transformExpr(pstate, val, EXPR_KIND_PARTITION_BOUND);

    /*
     * transformExpr() should have already rejected column references,
     * subqueries, aggregates, window functions, and SRFs, based on the
     * EXPR_KIND_ of a partition bound expression.
     */
    Assert!(!contain_var_clause(value));

    /*
     * Coerce to the correct type.  This might cause an explicit coercion step
     * to be added on top of the expression, which must be evaluated before
     * returning the result to the caller.
     */
    value = coerce_to_target_type(
        pstate,
        value,
        exprType(value),
        colType,
        colTypmod,
        COERCION_ASSIGNMENT,
        COERCE_IMPLICIT_CAST,
        -1,
    );

    if value.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!(
                "specified value cannot be cast to type %s for column \"%s\"",
                format_type_be(colType),
                colName
            ),
            parser_errposition(pstate, exprLocation(val))
        );
    }

    /*
     * Evaluate the expression, if needed, assigning the partition key's data
     * type and collation to the resulting Const node.
     */
    if !IsA(value, T_Const) {
        assign_expr_collations(pstate, value);
        value = expression_planner(value as *mut Expr) as *mut Node;
        value = evaluate_expr(value as *mut Expr, colType, colTypmod, partCollation) as *mut Node;
        if !IsA(value, T_Const) {
            elog!(ERROR, "could not evaluate partition bound expression");
        }
    } else {
        /*
         * If the expression is already a Const, as is often the case, we can
         * skip the rather expensive steps above.  But we still have to insert
         * the right collation, since coerce_to_target_type doesn't handle
         * that.
         */
        (*(value as *mut Const)).constcollid = partCollation;
    }

    /*
     * Attach original expression's parse location to the Const, so that
     * that's what will be reported for any later errors related to this
     * partition bound.
     */
    (*(value as *mut Const)).location = exprLocation(val);

    value as *mut Const
}
